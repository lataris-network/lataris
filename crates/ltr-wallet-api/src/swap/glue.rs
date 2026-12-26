//! The swap engine's Lataris side, made of the wallet service's own parts:
//!
//! - [`HostNode`]: the node the wallet follows ([`NodeApi`]: blocks, mempool, headers for the
//!   median time past, broadcast), so the apps need no second connection and the Android app's
//!   in-process service brings its own;
//! - [`WalletFunds`]: the wallet itself. A swap's lock is funded by a PSLT the wallet builds
//!   ([`Wallet::create_tree_funding_pslt`]: the tree output and the memo), signs and finalizes,
//!   held under the service's send lock and recorded as sent at once, so no other payment takes
//!   the same coins; claims and refunds pay one of its receive addresses.

use std::fmt::Display;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use ltr_crypto::Hash256;
use ltr_json::ClientError;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Amount, Block, BlockHash, Transaction, Txid, decode};
use ltr_swap::allowance::request;
use ltr_swap::chain::ChainTip;
use ltr_swap::lataris::bump::LockChild;
use ltr_swap::lataris::node::{LatarisNode, LatarisWallet};
use ltr_swap::lataris::{MEMO_LEN, RawLtrTx};
use ltr_swap::{Result, SwapError};
use ltr_wallet::{FeeLimits, Wallet, WalletError};

use crate::host::Host;
use crate::methods::lock;
use crate::methods::lock as lock_wallet;
use crate::node::DEFAULT_CONF_TARGET;

/// Headers whose times the median time past is taken over.
const MTP_SPAN: usize = 11;

/// The host, while the service runs.
pub(crate) fn host(h: &Weak<dyn Host>) -> Result<Arc<dyn Host>> {
    h.upgrade()
        .ok_or_else(|| SwapError::Config("the wallet service has stopped".into()))
}

fn node_err(e: impl Display) -> SwapError {
    SwapError::Source {
        source_name: "the wallet's node".into(),
        detail: e.to_string(),
    }
}

/// A wallet error as the engine treats it: a locked wallet waits for its unlock; anything else
/// is a refusal noted on the swap.
pub(crate) fn wallet_err(e: WalletError) -> SwapError {
    match e {
        WalletError::Locked | WalletError::DbLocked => SwapError::Locked(e.to_string()),
        other => SwapError::Refused(other.to_string()),
    }
}

/// The wallet service's node, as the swap index reads it.
pub struct HostNode {
    host: Weak<dyn Host>,
    /// The last tip read, by hash (its median time past takes eleven header reads).
    last: Mutex<Option<ChainTip>>,
}

impl HostNode {
    /// The node of `host`.
    pub fn new(host: Weak<dyn Host>) -> Self {
        Self {
            host,
            last: Mutex::new(None),
        }
    }

    /// The host, for one more request of a swap's step ([`ltr_swap::allowance`]).
    fn asked(&self) -> Result<Arc<dyn Host>> {
        request()?;
        host(&self.host)
    }
}

impl LatarisNode for HostNode {
    fn tip(&self) -> Result<ChainTip> {
        let h = self.asked()?;
        let node = h.node();
        let best = node.best_block_hash().map_err(node_err)?;
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = *last
            && t.hash == *best.as_bytes()
        {
            return Ok(t);
        }
        let head = node.header(&best).map_err(node_err)?;
        let mut times = vec![head.time];
        let mut prev = head.prev;
        while times.len() < MTP_SPAN {
            let Some(p) = prev else { break };
            request()?;
            let hi = node.header(&p).map_err(node_err)?;
            times.push(hi.time);
            prev = hi.prev;
        }
        times.sort_unstable();
        let mtp = times.get(times.len() / 2).copied().unwrap_or(head.time);
        let tip = ChainTip {
            height: u64::from(head.height),
            hash: *best.as_bytes(),
            time: head.time,
            mtp,
        };
        *last = Some(tip);
        Ok(tip)
    }

    fn height(&self) -> Result<u64> {
        Ok(u64::from(
            self.asked()?.node().tip_height().map_err(node_err)?,
        ))
    }

    fn block_hash(&self, height: u64) -> Result<Option<[u8; 32]>> {
        let Ok(height) = u32::try_from(height) else {
            return Ok(None);
        };
        Ok(self
            .asked()?
            .node()
            .block_hash(height)
            .map_err(node_err)?
            .map(|b| *b.as_bytes()))
    }

    fn block(&self, hash: &[u8; 32]) -> Result<Block> {
        self.asked()?
            .node()
            .block(&BlockHash(Hash256::from_bytes(*hash)))
            .map_err(node_err)
    }

    fn mempool(&self) -> Result<Vec<[u8; 32]>> {
        Ok(self
            .asked()?
            .node()
            .mempool_txids()
            .map_err(node_err)?
            .iter()
            .map(|t| *t.as_bytes())
            .collect())
    }

    fn mempool_tx(&self, txid: &[u8; 32]) -> Result<Option<Transaction>> {
        self.asked()?
            .node()
            .mempool_tx(&Txid(Hash256::from_bytes(*txid)))
            .map_err(node_err)
    }

    fn broadcast(&self, tx: &RawLtrTx) -> Result<()> {
        let t: Transaction = decode(&tx.bytes).map_err(|e| SwapError::Decode(e.to_string()))?;
        match self.asked()?.node().broadcast_or_unsent(&t) {
            Ok(_) => Ok(()),
            Err((e, true)) => sent(Err(e)),
            Err((e, false)) => sent(Err(e)).map_err(SwapError::never_left),
        }
    }

    fn rebroadcast(&self, tx: &RawLtrTx) -> Result<()> {
        let t: Transaction = decode(&tx.bytes).map_err(|e| SwapError::Decode(e.to_string()))?;
        sent(self.asked()?.node().rebroadcast(&t))
    }
}

/// A send's answer as the engine reads it: one the node already holds is sent.
fn sent(r: std::result::Result<Txid, ClientError>) -> Result<()> {
    match r {
        Ok(_) => Ok(()),
        Err(ClientError::Rpc { message, .. }) if message.contains("already") => Ok(()),
        Err(ClientError::Rpc { code, message }) => Err(SwapError::Refused(format!(
            "the node refused it: {code} {message}"
        ))),
        Err(e) => Err(node_err(e)),
    }
}

/// The loaded wallet, as the swap engine's funds.
pub struct WalletFunds {
    host: Weak<dyn Host>,
    wallet: Arc<Mutex<Wallet>>,
}

impl WalletFunds {
    /// `wallet`, loaded in `host`.
    pub fn new(host: Weak<dyn Host>, wallet: Arc<Mutex<Wallet>>) -> Self {
        Self { host, wallet }
    }
}

impl LatarisWallet for WalletFunds {
    fn fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
        let memo = memo.ok_or_else(|| {
            SwapError::Refused("the wallet funds a swap's lock with its memo".into())
        })?;
        let fee_rate = self.fee_rate();
        let h = host(&self.host)?;
        // Held from building to recording, as every send is: no other payment picks these
        // coins in between.
        let _send = h.send_lock().lock().unwrap_or_else(PoisonError::into_inner);
        let mut w = lock(&self.wallet);
        let mut pslt = w
            .create_tree_funding_pslt(root, Amount::from_units(amount), memo, fee_rate)
            .map_err(wallet_err)?;
        w.sign_pslt(&mut pslt).map_err(wallet_err)?;
        let tx = pslt.finalize().map_err(wallet_err)?;
        w.record_sent(&tx).map_err(wallet_err)?;
        Ok(RawLtrTx {
            txid: *tx.txid().as_bytes(),
            bytes: tx.encode(),
        })
    }

    fn payout_address(&self) -> Result<String> {
        lock(&self.wallet)
            .receive_address()
            .map(|a| a.to_string())
            .map_err(wallet_err)
    }

    fn transactions(&self) -> Result<Vec<Transaction>> {
        Ok(lock(&self.wallet).swap_memo_transactions())
    }

    fn fee_rate(&self) -> u64 {
        self.host
            .upgrade()
            .and_then(|h| h.node().fee_rate(DEFAULT_CONF_TARGET))
            .unwrap_or(1)
            .max(1)
    }

    /// The wallet's own CPFP child ([`Wallet::create_cpfp_pslt_with`]) of its pending lock,
    /// spending the lock's change to a change address of the wallet, under the wallet's fee cap and
    /// `budget`: the rate is lowered until the child's fee fits. Its fee is what the wallet paid for
    /// the lock (it funded all of it), so no node mempool is asked: this works on the light client.
    fn lock_child(&self, lock: &RawLtrTx, rate: u64, budget: u64) -> Result<Option<LockChild>> {
        let parent: Transaction =
            decode(&lock.bytes).map_err(|e| SwapError::Decode(e.to_string()))?;
        let txid = parent.txid();
        let h = host(&self.host)?;
        let _send = h.send_lock().lock().unwrap_or_else(PoisonError::into_inner);
        let mut w = lock_wallet(&self.wallet);
        if w.is_locked() {
            return Err(SwapError::Locked("the wallet is locked".into()));
        }
        let Some(parent_fee) = w
            .history()
            .into_iter()
            .find(|s| s.txid == txid)
            .and_then(|s| s.fee)
            .map(Amount::units)
        else {
            return Ok(None);
        };
        let mut r = rate.max(1);
        for _ in 0..4 {
            let mut f = match w.create_cpfp_pslt_with(
                &txid,
                parent_fee,
                parent.vsize(),
                r,
                Some(FeeLimits::default()),
            ) {
                Ok(f) => f,
                // No change of the wallet's, too little in it, or over the cap: no child.
                Err(WalletError::InsufficientFunds { .. } | WalletError::Invalid(_)) => {
                    return Ok(None);
                }
                Err(e) => return Err(wallet_err(e)),
            };
            let fee = f.fee().map_or(0, Amount::units);
            if fee > budget {
                let lower = u64::try_from(u128::from(r) * u128::from(budget) / u128::from(fee))
                    .unwrap_or(0);
                if lower == 0 || lower >= r {
                    return Ok(None);
                }
                r = lower;
                continue;
            }
            w.sign_pslt(&mut f).map_err(wallet_err)?;
            let tx = f.finalize().map_err(wallet_err)?;
            w.record_sent(&tx).map_err(wallet_err)?;
            return Ok(Some(LockChild {
                tx: RawLtrTx {
                    txid: *tx.txid().as_bytes(),
                    bytes: tx.encode(),
                },
                fee,
                parent_fee,
            }));
        }
        Ok(None)
    }
}
