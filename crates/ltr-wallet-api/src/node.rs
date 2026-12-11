//! What the wallet needs of a node: [`NodeApi`]. `ltr-walletd` reaches latarisd over JSON-RPC;
//! the Android app's light client answers from the peer-to-peer network; the browser wallet from
//! the wallet service.

use ltr_json::ClientError;
use ltr_primitives::{BlockHash, Network, Transaction, Txid};
use ltr_wallet::ChainSource;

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
    /// A mempool transaction's fee (units), virtual size, and whether it has unconfirmed
    /// parents; `None` if the node does not hold it.
    fn mempool_entry(&self, txid: &Txid) -> Option<(u64, u64, bool)>;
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
