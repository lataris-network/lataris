//! What a share-chain node asks of the main chain, whoever answers: a full node over its RPC ([`crate::main_rpc`]) or,
//! later, a light client with the headers alone (§8, §10). The share chain's rules need only `MainView`; this is the
//! rest: the tip, a template to mine on, the blocks of shares (§7.3) and handing a found block in.

use ltr_primitives::{Block, BlockHash, BlockHeader, Transaction};

use crate::chain::MainParent;
use crate::share::WITNESS_TAG;

/// The main chain cannot be asked now (the node is off, its answer makes no sense). Never a verdict about a share.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("main chain: {0}")]
pub struct MainError(pub String);

/// The best main block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainTip {
    /// Its id.
    pub hash: BlockHash,
    /// Its height.
    pub height: u32,
    /// Its time, by which a node knows whether its main chain is behind.
    pub time: u64,
}

/// How far the main chain's node is, for whoever builds on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainState {
    /// The height of its best block.
    pub blocks: u32,
    /// The height of its best header.
    pub headers: u32,
    /// Its best block's time.
    pub time: u64,
    /// The nodes it is connected to.
    pub peers: u32,
    /// Whether it says that it is in its initial block download.
    pub first_download: bool,
}

/// The main chain is behind while its best block is older than this.
pub(crate) const BEHIND: u64 = 3_600;

impl MainTip {
    /// Whether it shows that this computer's clock, which says `now`, is right. A clock that is behind sees the newest block
    /// in the future, by more than the `limit` a share's time may be ahead; and one that is far ahead sees an old one.
    pub(crate) fn confirms(&self, now: u64, limit: u32) -> bool {
        self.time <= now.saturating_add(limit.into()) && !self.is_old(now)
    }

    /// Whether it is so old at `now` that it says nothing about the clock: the main chain stands still, or its node has not
    /// caught up, or the clock is ahead.
    pub const fn is_old(&self, now: u64) -> bool {
        self.time.saturating_add(BEHIND) < now
    }
}

/// What is known of the main chain's newest block when shares on the disk are ahead of this computer's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Newest<'a> {
    /// Nothing yet.
    Unknown,
    /// It is this one, which may show that the clock is right.
    Is(&'a MainTip),
    /// It is an old one, and there was no other for a while: nothing is going to show whether the clock is right.
    StandsStill,
}

/// What a miner needs of the main chain for its next share ([`crate::chain::Template`] takes the rest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainTemplate {
    /// The main parent.
    pub parent: BlockHash,
    /// What the share chain needs to know about it.
    pub main: MainParent,
    /// The earliest valid time.
    pub min_time: u64,
    /// The subsidy and the fees of `txs`.
    pub coinbase_value: u64,
    /// The most a block may weigh ([BLK-4]).
    pub max_weight: u64,
    /// The transactions after the coinbase, a parent before its child, each with its fee.
    pub txs: Vec<(Transaction, u64)>,
    /// Names this template: [`MainChain::template`] given it waits for another one.
    pub id: String,
}

/// What became of a block handed in ([`MainChain::submit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submitted {
    /// It is the new tip.
    Tip,
    /// It is stored, but not the tip (another block of its height came first, or its branch has less work).
    Stored,
    /// It was there already.
    Known,
    /// It, or its parent, is invalid for good. That says nothing about its share (§7.3).
    Refused(String),
    /// Nothing is decided: its parent is not there yet.
    NoParent,
    /// Nor here: its time is too far ahead ([BLK-8]), or its proof of work cannot be checked now.
    NotYet(String),
}

/// The main chain of a share-chain node. The calls may block for as long as a node takes to answer, so the network
/// code makes them apart from its own work.
pub trait MainChain: Send + Sync {
    /// The best block.
    fn tip(&self) -> Result<MainTip, MainError>;

    /// How far the node is.
    fn state(&self) -> Result<MainState, MainError>;

    /// The ids of the best chain's blocks from height `from` up, `most` at most.
    fn active(&self, from: u32, most: u32) -> Result<Vec<BlockHash>, MainError>;

    /// The header `id`, on any branch, if it is there with valid proof of work (§5.7, rule 1).
    fn main_parent(&self, id: &BlockHash) -> Result<Option<MainParent>, MainError>;

    /// The header `id` and its nearest ancestors, `most` in all, the oldest first; empty if it is not there.
    fn headers(&self, id: &BlockHash, most: usize) -> Result<Vec<BlockHeader>, MainError>;

    /// What a branch that the main chain does not have asks of its blocks: `headers` follow one another, and the first
    /// one's parent is a header it does have (otherwise `None`). The first answer is for the child of that parent, then
    /// one for the child of each header, which is taken as valid here: whoever asks checks each against the answer
    /// before it.
    fn branch(&self, headers: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError>;

    /// The whole block `id`, on any branch; `None` if there is no such block or only its header.
    fn block(&self, id: &BlockHash) -> Result<Option<Block>, MainError>;

    /// A template on the tip. `after`: wait for one that is newer than the template of this id, as long as the
    /// implementation allows.
    fn template(&self, after: Option<&str>) -> Result<MainTemplate, MainError>;

    /// Hand in a block.
    fn submit(&self, block: &Block) -> Result<Submitted, MainError>;
}

/// Whether `block` carries a share commitment: its coinbase witness item begins with `"LTRP" ‖ 0x01` (§5.2). It may
/// be another share chain's, whose id the commitment does not show (§7.3).
pub fn commits_to_a_share(block: &Block) -> bool {
    block
        .txs
        .first()
        .and_then(|cb| cb.inputs.first())
        .and_then(|i| i.witness.0.first())
        .is_some_and(|item| item.starts_with(&WITNESS_TAG))
}
