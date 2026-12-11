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
use ltr_swap::chain::ChainTip;
use ltr_swap::lataris::node::{LatarisNode, LatarisWallet};
use ltr_swap::lataris::{MEMO_LEN, RawLtrTx};
use ltr_swap::{Result, SwapError};
use ltr_wallet::{Wallet, WalletError};

use crate::host::Host;
use crate::methods::lock;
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
}

impl LatarisNode for HostNode {
    fn tip(&self) -> Result<ChainTip> {
        let h = host(&self.host)?;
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
            host(&self.host)?.node().tip_height().map_err(node_err)?,
        ))
    }

    fn block_hash(&self, height: u64) -> Result<Option<[u8; 32]>> {
        let Ok(height) = u32::try_from(height) else {
            return Ok(None);
        };
        Ok(host(&self.host)?
            .node()
            .block_hash(height)
            .map_err(node_err)?
            .map(|b| *b.as_bytes()))
    }

    fn block(&self, hash: &[u8; 32]) -> Result<Block> {
        host(&self.host)?
            .node()
            .block(&BlockHash(Hash256::from_bytes(*hash)))
            .map_err(node_err)
    }

    fn mempool(&self) -> Result<Vec<[u8; 32]>> {
        Ok(host(&self.host)?
            .node()
            .mempool_txids()
            .map_err(node_err)?
            .iter()
            .map(|t| *t.as_bytes())
            .collect())
    }

    fn mempool_tx(&self, txid: &[u8; 32]) -> Result<Option<Transaction>> {
        host(&self.host)?
            .node()
            .mempool_tx(&Txid(Hash256::from_bytes(*txid)))
            .map_err(node_err)
    }

    fn broadcast(&self, tx: &RawLtrTx) -> Result<()> {
        let t: Transaction = decode(&tx.bytes).map_err(|e| SwapError::Decode(e.to_string()))?;
        match host(&self.host)?.node().broadcast(&t) {
            Ok(_) => Ok(()),
            Err(ClientError::Rpc { message, .. }) if message.contains("already") => Ok(()),
            Err(ClientError::Rpc { code, message }) => Err(SwapError::Refused(format!(
                "the node refused it: {code} {message}"
            ))),
            Err(e) => Err(node_err(e)),
        }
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
}
