//! What the wallet needs of a node: [`NodeApi`]. `ltr-walletd` reaches latarisd over JSON-RPC;
//! the Android app's light client answers from the peer-to-peer network; the browser wallet from
//! the wallet service.

use ltr_json::ClientError;
use ltr_primitives::{BlockHash, Network, Transaction, Txid};
use ltr_wallet::{ChainSource, Evicted, Unconfirmed};

/// Confirmation target used when a caller gives no fee rate.
pub const DEFAULT_CONF_TARGET: u32 = 6;

/// What the wallet service needs of a node. Implementations answer from wherever they get the
/// chain; the method bodies never assume JSON-RPC.
pub trait NodeApi: ChainSource + Send + Sync {
    /// Where the node is, for logs.
    fn url(&self) -> &str;
    /// The node's network.
    fn network(&self) -> Result<Network, String>;
    /// Submit `tx`. The node's refusals (policy, conflicts) come back with its code.
    fn broadcast(&self, tx: &Transaction) -> Result<Txid, ClientError>;
    /// [`Self::broadcast`], for a transaction that shows a secret (a swap's first claim). A failure also says whether
    /// `tx` may have left this device: `false` only if it is certain that it did not. The default never says that, for
    /// a node that cannot tell (the light client keeps a transaction, and may send it later).
    fn broadcast_or_unsent(&self, tx: &Transaction) -> Result<Txid, (ClientError, bool)> {
        self.broadcast(tx).map_err(|e| (e, true))
    }
    /// Submit `tx` again, to as many peers as the node reaches: a swap's stuck claim or refund. A
    /// full node relays what it accepts itself; the light client sends it to every peer.
    fn rebroadcast(&self, tx: &Transaction) -> Result<Txid, ClientError> {
        self.broadcast(tx)
    }
    /// A mempool transaction's fee (units), virtual size, and whether it has unconfirmed
    /// parents; `None` if the node does not hold it.
    fn mempool_entry(&self, txid: &Txid) -> Option<(u64, u64, bool)>;
    /// What a replacement of the unconfirmed transaction `txid` evicts ([POL-6]): the transaction and
    /// everything built on it, each with its fee and size. `None` if the node does not hold it or
    /// cannot say (a light client). The default knows no children, for a node that does not name
    /// them.
    fn evicted(&self, txid: &Txid) -> Option<Evicted> {
        let (fee, vsize, _) = self.mempool_entry(txid)?;
        Some(Evicted::from([(*txid, Unconfirmed { fee, vsize })]))
    }
    /// Whether the node can still give the block at `height` of its chain: a pruned node keeps only
    /// the newest blocks. An error means that the node did not answer. The default says yes, for a
    /// node that fetches blocks from others (a light client).
    fn has_block(&self, height: u32) -> Result<bool, String> {
        let _ = height;
        Ok(true)
    }
    /// The chain's height as far as the node knows it now, answered at once: a new wallet's birth
    /// height (`createwallet`). It is never above the network chain's real height (a wallet born
    /// above it would skip blocks that may pay it); a lower answer, or `None` (birth 0), only makes
    /// the wallet scan more. The default is [`ChainSource::tip_height`], for a node that answers it
    /// at once; the light client answers without waiting for its scan.
    fn known_height(&self) -> Option<u32> {
        self.tip_height().ok()
    }
    /// `Ok` when the node stands at the network's tip now, so that the wallet sees a payment made
    /// now; else why it does not, or cannot say, for the log. The pay page of `ltr-walletd` asks
    /// nobody for money while it does not. The default is [`ChainSource::caught_up`], which ends a
    /// restored wallet's first scan and may allow a tip up to a day old; a node that can say more
    /// answers more strictly.
    fn at_network_tip(&self) -> Result<(), String> {
        match self.caught_up() {
            Ok(true) => Ok(()),
            Ok(false) => Err("the node is still catching up with the network".into()),
            Err(e) => Err(format!(
                "the node did not say whether it has caught up with the network: {e}"
            )),
        }
    }
    /// The fee-rate estimate for confirmation within `target` blocks (units/vB).
    fn fee_rate(&self, target: u32) -> Option<u64>;
    /// The hash of the active tip.
    fn best_block_hash(&self) -> Result<BlockHash, String>;
    /// What the work figures need of the header of `hash`, as the node says it.
    fn header(&self, hash: &BlockHash) -> Result<HeaderInfo, String>;
    /// Follow the node's event stream, calling `on_event` with each event's name (empty for a
    /// keep-alive) until it returns false or the stream ends. A node without one returns an
    /// error at once, and the service polls.
    fn follow_events(&self, on_event: &mut dyn FnMut(&str) -> bool) -> Result<(), String>;
}

/// A block header as the node describes it, for the work on top of a payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeaderInfo {
    /// Its height.
    pub height: u32,
    /// Its time.
    pub time: u64,
    /// The chain's cumulative work up to and including it.
    pub chainwork: ltr_consensus::pow::U256,
    /// In the node's active chain.
    pub active: bool,
    /// Its parent (`None` for the genesis block).
    pub prev: Option<BlockHash>,
}

impl HeaderInfo {
    /// The part the arithmetic uses.
    pub fn work(&self) -> ltr_wallet::work::HeaderWork {
        ltr_wallet::work::HeaderWork {
            height: self.height,
            time: self.time,
            chainwork: self.chainwork,
        }
    }
}
