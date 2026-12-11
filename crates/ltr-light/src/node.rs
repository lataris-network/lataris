//! [`NodeApi`] over the light client: the wallet service (`ltr-walletd`'s `Service` and every
//! `ltr-wallet-api` method) runs on it unchanged, as the Android app does.
//!
//! What a light client cannot know, it says so:
//! - **Fees.** It sees no mempool to estimate from: [`NodeApi::fee_rate`] is the relay policy
//!   minimum. A payment that waits too long is sped up with `bumpfee` (replace-by-fee), which
//!   needs nothing from the node; `cpfp` needs a parent's fee, which a light client never learns
//!   (it does not see the coins a transaction spends), so it is refused here.
//! - **Headers** of blocks older than the hash index ([`crate::headers::RECENT`] blocks) are not
//!   found by hash: the work figure of so old a payment is not given.

use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use ltr_json::ClientError;
use ltr_primitives::{Block, BlockHash, Network, OutputLock, Transaction, Txid};
use ltr_wallet::{ChainSource, Wallet};
use ltr_wallet_api::{HeaderInfo, NodeApi};

use crate::block::PaymentState;
use crate::driver::Light;
use crate::error::LightError;
use crate::source::{LightSource, LockProvider};

/// The fee rate a light client offers (units/vB): the relay policy minimum, `ltr-mempool`'s
/// default `min_relay_fee_rate`.
pub const POLICY_MIN_FEE_RATE: u64 = 1;
/// How long [`NodeApi::broadcast`] waits for a peer to take the transaction.
const BROADCAST_WAIT: Duration = Duration::from_secs(10);
/// How long [`NodeApi::follow_events`] waits before a keep-alive.
const KEEP_ALIVE: Duration = Duration::from_secs(30);

type WalletFn = Arc<dyn Fn() -> Option<Arc<Mutex<Wallet>>> + Send + Sync>;

struct Inner {
    light: Arc<Light>,
    source: LightSource,
    wallet: Arc<Mutex<Option<WalletFn>>>,
    url: String,
}

/// The light client as the wallet service's node. Clones share one client.
#[derive(Clone)]
pub struct LightNode {
    inner: Arc<Inner>,
}

/// The locks of `w`, unless another thread holds it just now.
fn locks_of(w: &Mutex<Wallet>) -> Option<Vec<OutputLock>> {
    match w.try_lock() {
        Ok(g) => Some(g.watched_locks()),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner().watched_locks()),
        Err(TryLockError::WouldBlock) => None,
    }
}

impl LightNode {
    /// A node over `light`. It watches no lock until [`LightNode::follow_wallet`] says whose.
    pub fn new(light: Arc<Light>) -> Self {
        let wallet: Arc<Mutex<Option<WalletFn>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&wallet);
        let locks: LockProvider = Arc::new(move || -> Option<Vec<OutputLock>> {
            let f = slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()?;
            let w = f()?;
            locks_of(&w)
        });
        let url = format!(
            "light client ({} peer-to-peer)",
            light.config().network.name()
        );
        Self {
            inner: Arc::new(Inner {
                source: LightSource::new(Arc::clone(&light), locks),
                light,
                wallet,
                url,
            }),
        }
    }

    /// Watch the locks of the wallet `wallet` returns: the service's loaded wallet, which a
    /// create or restore replaces (`move || weak_service.upgrade()?.wallet()`).
    pub fn follow_wallet(
        &self,
        wallet: impl Fn() -> Option<Arc<Mutex<Wallet>>> + Send + Sync + 'static,
    ) {
        *self
            .inner
            .wallet
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(wallet));
    }

    /// The client.
    pub fn light(&self) -> &Arc<Light> {
        &self.inner.light
    }

    /// The chain source the sync uses.
    pub fn source(&self) -> &LightSource {
        &self.inner.source
    }

    /// Where a payment in the block at `tx_height` stands now: shown from 1 confirmation,
    /// confirmed from [`crate::LightConfig::confirmed_at`] (3).
    pub fn payment_state(&self, tx_height: u32) -> PaymentState {
        let tip = self.inner.light.status().decided.unwrap_or(0);
        PaymentState::of(tx_height, tip, self.inner.light.config().confirmed_at)
    }
}

impl ChainSource for LightNode {
    fn tip_height(&self) -> Result<u32, String> {
        self.inner.source.tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        self.inner.source.block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        self.inner.source.block(hash)
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        self.inner.source.mempool_txids()
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        self.inner.source.mempool_tx(txid)
    }
    fn caught_up(&self) -> Result<bool, String> {
        self.inner.source.caught_up()
    }
    fn rescan_from(&self) -> Result<Option<u32>, String> {
        self.inner.source.rescan_from()
    }
}

fn connection(e: &LightError) -> ClientError {
    ClientError::Connection(e.to_string())
}

impl NodeApi for LightNode {
    fn url(&self) -> &str {
        &self.inner.url
    }

    fn network(&self) -> Result<Network, String> {
        Ok(self.inner.light.config().network)
    }

    /// Queue `tx` for two peers (one when only two are connected) and wait until one has it.
    /// That a peer it was not sent to has it too shows in [`Light::broadcast_state`]. A light
    /// client hears of no refusal: a transaction no peer shows back leaves the mempool view after
    /// [`crate::engine::UNCONFIRMED_GRACE_SECS`].
    fn broadcast(&self, tx: &Transaction) -> Result<Txid, ClientError> {
        let light = &self.inner.light;
        let wtxid = light.broadcast(tx.clone()).map_err(|e| connection(&e))?;
        let end = Instant::now() + BROADCAST_WAIT;
        loop {
            let sent = light
                .broadcast_state(&wtxid)
                .map_err(|e| connection(&e))?
                .is_some_and(|s| s.sent_to > 0);
            if sent {
                return Ok(tx.txid());
            }
            if Instant::now() >= end {
                return Err(ClientError::Connection(
                    "no peer took the transaction: the light client has no connection".into(),
                ));
            }
            let _ = light.wait_for("a peer", Duration::from_millis(100), |_| false);
        }
    }

    /// A light client never sees the coins a transaction spends, so never its fee.
    fn mempool_entry(&self, _txid: &Txid) -> Option<(u64, u64, bool)> {
        None
    }

    fn fee_rate(&self, _target: u32) -> Option<u64> {
        Some(POLICY_MIN_FEE_RATE)
    }

    fn best_block_hash(&self) -> Result<BlockHash, String> {
        self.inner
            .light
            .status()
            .tip
            .map(|t| t.hash)
            .ok_or_else(|| "the light client has no headers yet".into())
    }

    fn header(&self, hash: &BlockHash) -> Result<HeaderInfo, String> {
        let (height, header, chainwork) = self
            .inner
            .light
            .header_info(*hash)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!(
                    "block {hash} is not among the light client's last {} blocks",
                    crate::headers::RECENT
                )
            })?;
        Ok(HeaderInfo {
            height,
            time: header.time,
            chainwork,
            active: true,
            prev: (height > 0).then_some(header.prev_hash),
        })
    }

    /// `block` whenever the header tip or the scanned height moves; a keep-alive (empty name)
    /// every 30 s of quiet.
    fn follow_events(&self, on_event: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
        let light = &self.inner.light;
        let key = |s: &crate::Status| (s.tip.map(|t| t.hash), s.decided);
        let mut last = key(&light.status());
        loop {
            match light.wait_for("an event", KEEP_ALIVE, |s| key(s) != last) {
                Ok(s) => {
                    last = key(&s);
                    if !on_event("block") {
                        return Ok(());
                    }
                }
                Err(LightError::Timeout(_)) => {
                    if !on_event("") {
                        return Ok(());
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}
