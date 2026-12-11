//! [`ChainSource`] over the light client, so a wallet built for a full node runs on it.
//!
//! The chain it shows ends at the last height the client has *decided*: every height up to there
//! has had its filter checked against every lock the wallet watches. A height whose filter matched
//! comes as its verified block; any other as its header with no transactions, which is all the
//! wallet needs of a block that holds nothing of its own. Before deciding a height the source asks
//! the wallet for its locks again (through the provider it was given) whenever the wallet may
//! have learned new ones, so a payment to an address the window just reached is seen.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ltr_primitives::{Block, BlockHash, Encode, OutputLock, Transaction, Txid};
use ltr_wallet::ChainSource;

use crate::driver::Light;
use crate::error::LightError;

/// The wallet's locks ([`ltr_wallet::Wallet::watched_locks`]), asked for whenever they may have
/// changed; `None` when they cannot be read just now (the wallet is busy): they are asked for
/// again at the next height. A height decided without them is caught by the re-check.
pub type LockProvider = Arc<dyn Fn() -> Option<Vec<OutputLock>> + Send + Sync>;

/// How often the locks are asked for at least.
const REFRESH: Duration = Duration::from_secs(2);
/// Hashes remembered with their heights, for [`ChainSource::block`].
const REMEMBERED: usize = 64;
/// A tip within this of now counts as caught up ([OPS-1]).
const MAX_TIP_AGE: u64 = 24 * 60 * 60;

#[derive(Default)]
struct State {
    refreshed: Option<Instant>,
    stale: bool,
    hashes: VecDeque<(BlockHash, u32)>,
}

/// A [`ChainSource`] backed by a [`Light`] client.
pub struct LightSource {
    light: Arc<Light>,
    locks: LockProvider,
    state: Mutex<State>,
    wait: Duration,
}

impl LightSource {
    /// A source over `light`, watching the locks `locks` returns.
    pub fn new(light: Arc<Light>, locks: LockProvider) -> Self {
        Self {
            light,
            locks,
            state: Mutex::new(State {
                stale: true,
                ..State::default()
            }),
            wait: Duration::from_secs(60),
        }
    }

    /// How long a call waits for the client to decide a height (default 60 s).
    #[must_use]
    pub const fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// The client.
    pub fn light(&self) -> &Arc<Light> {
        &self.light
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ask the wallet for its locks now and watch any new ones; then wait until the client has
    /// checked them against every height it had already scanned.
    pub fn refresh(&self) -> Result<(), LightError> {
        let Some(locks) = (self.locks)() else {
            return Ok(());
        };
        let locks: Vec<Vec<u8>> = locks.iter().map(Encode::encode).collect();
        self.light.watch(locks)?;
        {
            let mut s = self.state();
            s.refreshed = Some(Instant::now());
            s.stale = false;
        }
        let end = Instant::now() + self.wait;
        while self.light.rechecking()? {
            if Instant::now() >= end {
                return Err(LightError::Timeout("a re-check of new locks".into()));
            }
            let _ = self
                .light
                .wait_for("progress", Duration::from_millis(100), |_| false);
        }
        Ok(())
    }

    fn refresh_if_due(&self) -> Result<(), LightError> {
        let due = {
            let s = self.state();
            s.stale || s.refreshed.is_none_or(|t| t.elapsed() >= REFRESH)
        };
        if due { self.refresh() } else { Ok(()) }
    }

    /// Wait until every height up to `height` is decided.
    fn wait_decided(&self, height: u32) -> Result<(), LightError> {
        self.light
            .wait_for(&format!("height {height} to be scanned"), self.wait, |s| {
                s.decided.is_some_and(|d| d >= height)
            })
            .map(|_| ())
    }

    fn remember(&self, hash: BlockHash, height: u32) {
        let mut s = self.state();
        if s.hashes.len() >= REMEMBERED {
            s.hashes.pop_front();
        }
        s.hashes.push_back((hash, height));
    }

    fn height_of(&self, hash: &BlockHash) -> Result<Option<u32>, LightError> {
        let known = self
            .state()
            .hashes
            .iter()
            .rev()
            .find(|(h, _)| h == hash)
            .map(|(_, n)| *n);
        match known {
            Some(n) => Ok(Some(n)),
            None => self.light.height_of(*hash),
        }
    }
}

impl ChainSource for LightSource {
    fn tip_height(&self) -> Result<u32, String> {
        self.refresh_if_due().map_err(|e| e.to_string())?;
        let start = self.light.config().scan_start;
        let s = self
            .light
            .wait_for("the first scanned height", self.wait, |s| {
                s.decided.is_some()
            })
            .map_err(|e| e.to_string())?;
        Ok(s.decided.unwrap_or_else(|| start.saturating_sub(1)))
    }

    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        let hash = self.light.hash_at(height).map_err(|e| e.to_string())?;
        if let Some(h) = hash {
            self.remember(h, height);
        }
        Ok(hash)
    }

    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        self.refresh_if_due().map_err(|e| e.to_string())?;
        let height = self
            .height_of(hash)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("block {hash} is not on the light client's chain"))?;
        self.wait_decided(height).map_err(|e| e.to_string())?;
        let header = self
            .light
            .header_at(height)
            .map_err(|e| e.to_string())?
            .filter(|h| h.hash() == *hash)
            .ok_or_else(|| format!("block {hash} left the light client's chain"))?;
        if self.light.is_matched(height).map_err(|e| e.to_string())? {
            let block = self
                .light
                .block_at(height, self.wait)
                .map_err(|e| e.to_string())?;
            // The wallet may find a payment in it and widen its window: ask again before the
            // next height is decided for it.
            self.state().stale = true;
            return Ok((*block).clone());
        }
        Ok(Block {
            header,
            txs: Vec::new(),
        })
    }

    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(self
            .light
            .unmined()
            .map_err(|e| e.to_string())?
            .iter()
            .map(Transaction::txid)
            .collect())
    }

    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok(self
            .light
            .unmined()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|t| t.txid() == *txid))
    }

    /// The lowest height a re-check of grown locks matched: a block served without the wallet's
    /// transactions that holds some.
    fn rescan_from(&self) -> Result<Option<u32>, String> {
        self.refresh_if_due().map_err(|e| e.to_string())?;
        self.light.take_late().map_err(|e| e.to_string())
    }

    fn caught_up(&self) -> Result<bool, String> {
        let s = self.light.status();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Ok(s.tip.is_some_and(|t| {
            s.decided == Some(t.height)
                && s.filter_headers == Some(t.height)
                && now.saturating_sub(t.time) <= MAX_TIP_AGE
        }) && s.conflict.is_none()
            && s.filter_peers >= self.light.config().min_filter_peers)
    }
}
