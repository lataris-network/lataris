//! A store of shares that validates each against the share chain and the main header tree (§5.4–§5.7, §7.1), keeps
//! the windows (§6.1) and picks the best share (§5.5).
//!
//! What a node learns from the network is Stage 2's: this store takes decoded shares one at a time and says whether
//! each is accepted, invalid, or must wait (for a parent, an uncle, a main parent, the clock or the proof-of-work
//! engine). The main header tree is reached through [`MainView`], so a full node, a light client and a test each
//! give their own.

mod figures;
pub(crate) mod join;

pub use figures::{Figures, RATE_OVER};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ltr_consensus::pow::{
    PowError, PowHasher, U256, U512, hash_meets_target, target_from_compact, widen,
};
use ltr_consensus::validation::{HeaderContext, check_block, check_block_contextual};
use ltr_consensus::{ConsensusError, Params};
use ltr_crypto::{Hash256, merkle_root};
use ltr_primitives::encode::Reader;
use ltr_primitives::{
    Block, BlockHash, BlockHeader, Decode, DecodeError, Encode, HEADER_SIZE, Transaction,
};

use crate::ShareId;
use crate::coinbase;
use crate::fork::{ActiveMain, WorkByMain};
use crate::params::ChainParams;
use crate::share::{PayoutLock, Share, ShareData, item_commits_to, witness_item};
use crate::split::{Draw, Outputs, SplitError, Window, k_eff, k_effs, share_credits, split_from};
use crate::target::{self, Schedule, TargetError};

/// What a share needs to know about its main parent, a main header the verifier has with valid proof of work
/// (§5.7, rule 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainParent {
    /// Its height; the share's `mh` is this + 1.
    pub height: u32,
    /// Its median time past ([BLK-7]).
    pub mtp: u64,
    /// The `bits` [DIFF-1] gives its child ([BLK-6]).
    pub child_bits: u32,
    /// The RandomX key [POW-2] gives its child.
    pub child_seed: BlockHash,
    /// The subsidy of its child ([SUBSIDY-1]), in units: the least a share's block pays (§5.7, rule 5).
    pub child_subsidy: u64,
    /// Whether it is the main block the share chain starts at or descends from it (§5.7, rule 4). True where the parameters
    /// name no such block.
    pub after_start: bool,
}

/// The verifier's main header tree, on any branch.
pub trait MainView {
    /// The main header `id`, if the verifier has it with valid proof of work.
    fn main_parent(&self, id: &BlockHash) -> Option<MainParent>;
}

/// Why a share waits: nothing is wrong with it yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Its parent is unknown.
    Parent(ShareId),
    /// An uncle it names is unknown.
    Uncle(ShareId),
    /// Its main parent is unknown.
    MainParent(BlockHash),
    /// Its time is beyond the clock + the future limit (§5.6); it is tried again later.
    Clock {
        /// The header's time.
        time: u64,
        /// The latest time accepted now.
        limit: u64,
    },
    /// The proof-of-work engine could not hash now.
    Pow(PowError),
}

/// Why a share is invalid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    /// `height` is 0, or not its parent's + 1.
    #[error("wrong height")]
    Height,
    /// The parent is the chain id at a height other than 1, or another id at height 1.
    #[error("the parent is the chain id exactly when the height is 1")]
    Parent,
    /// Its parent is invalid.
    #[error("invalid ancestor")]
    InvalidAncestor,
    /// An uncle it names is invalid.
    #[error("invalid uncle")]
    InvalidUncle,
    /// `header.bits` is not what [DIFF-1] gives the main parent's child (§5.7, rule 2).
    #[error("main bits {found:#010x}, expected {expected:#010x}")]
    MainBits {
        /// The main parent's child's bits.
        expected: u32,
        /// The header's.
        found: u32,
    },
    /// The main parent is not the block the share chain starts at, and does not descend from it (§5.7, rule 4).
    #[error("the main parent is not one from after the share chain's start")]
    BeforeStart,
    /// The block pays less than the subsidy at its height (§5.7, rule 5): what it leaves would be nobody's for good.
    #[error("the block pays {found} units, and the subsidy is {least}")]
    Value {
        /// The subsidy.
        least: u64,
        /// The share's `coinbase_value`.
        found: u64,
    },
    /// The time is not after the main parent's median time past ([BLK-7]).
    #[error("time {time} is not after the main parent's median time past {mtp}")]
    TimeBeforeMainMtp {
        /// The header's time.
        time: u64,
        /// The main parent's median time past.
        mtp: u64,
    },
    /// `behind` is not what follows from its parent, or not `T` for the first share, or none there can be (§5.3).
    #[error("{found} s behind the schedule, expected {expected} s")]
    Behind {
        /// What follows from the parent, or the nearest there can be.
        expected: i32,
        /// The share's.
        found: i32,
    },
    /// `latest_time` is not the latest of the shares before, or not its own header's for the first share (§5.3).
    #[error("latest time {found}, expected {expected}")]
    LatestTime {
        /// What follows from the parent, or the header's.
        expected: u64,
        /// The share's.
        found: u64,
    },
    /// `share_bits` is not what §5.3 computes.
    #[error("share bits {found:#010x}, expected {expected:#010x}")]
    ShareBits {
        /// What §5.3 gives.
        expected: u32,
        /// The share's.
        found: u32,
    },
    /// The time is not after the median of the parent and its up to 10 ancestors (§5.6).
    #[error("time {time} is not after the share chain's median {median}")]
    TimeTooOld {
        /// The header's time.
        time: u64,
        /// The median.
        median: u64,
    },
    /// `mh(S) < mh(P) − 10` (§5.7, rule 3).
    #[error("main parent height {mh} is too far below the parent's {parent_mh}")]
    MainParentTooOld {
        /// The share's `mh`.
        mh: u32,
        /// The parent's `mh`.
        parent_mh: u32,
    },
    /// More uncles than the chain allows.
    #[error("too many uncles")]
    TooManyUncles,
    /// An uncle outside heights `h − 3` to `h − 1` (§5.4, rule 2).
    #[error("uncle height")]
    UncleHeight,
    /// An uncle that is not the child of an ancestor (§5.4, rule 3).
    #[error("uncle is not the child of an ancestor")]
    UncleNotChildOfAncestor,
    /// An uncle that is an ancestor (§5.4, rule 4).
    #[error("uncle is an ancestor")]
    UncleIsAncestor,
    /// An uncle the ancestors at `h − 1` or `h − 2` already named (§5.4, rule 5).
    #[error("uncle already named")]
    UncleAlreadyNamed,
    /// A compact value that is no target.
    #[error("target: {0}")]
    Target(#[from] TargetError),
    /// The split could not be made.
    #[error("split: {0}")]
    Split(#[from] SplitError),
    /// The witness item does not begin with `"LTRP" ‖ 0x01 ‖ c` for this share data (§5.2).
    #[error("the witness item does not commit to the share data")]
    WitnessItem,
    /// The rebuilt coinbase's txid folded with `txid_branch` is not `merkle_root`.
    #[error("merkle root")]
    MerkleRoot,
    /// The rebuilt coinbase's wtxid folded with `wtxid_branch` is not `witness_root`.
    #[error("witness root")]
    WitnessRoot,
    /// The proof-of-work hash is above the share target.
    #[error("insufficient work")]
    Pow,
}

/// Why a share was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    /// Already stored.
    Duplicate,
    /// Its id is remembered as invalid.
    KnownInvalid,
    /// It waits; nothing is wrong with it yet.
    Wait(Wait),
    /// Its parent's window reaches below what the store keeps ([`ShareChain::prune`]), so it cannot be checked any more,
    /// nor could it change anything short of a reorganisation deeper than the store (§5.5).
    TooOld,
    /// It is invalid. `remembered`: its id is now known invalid (one of the last [`MAX_INVALID`] of its kind). Only a
    /// failure that depends on the header alone, or that comes after the coinbase has been rebuilt and matched to the
    /// header (which binds the share data, the witness item and the branches to the id), is remembered: anything else
    /// could be a copy of a valid share with other share data or branches, and remembering it would let a peer get
    /// the valid share refused.
    Invalid {
        /// What failed.
        reason: Invalid,
        /// Whether the id is now known invalid.
        remembered: bool,
    },
}

/// A share the store accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted {
    /// Its id.
    pub id: ShareId,
    /// Whether its proof-of-work hash also met its header's main target (it is a main block).
    pub is_block: bool,
    /// Whether there is a new best share: this one, or its parent if it came late (§5.7).
    pub best: bool,
}

/// A share that passed steps 1 to 6 of §7.1 ([`ShareChain::check`]): only its proof of work is unknown.
#[derive(Debug, Clone)]
pub struct Checked {
    id: ShareId,
    share: Box<Share>,
    mh: u32,
    weight: U256,
    uncle_work: U512,
    credits: Vec<(PayoutLock, U256)>,
    main: MainParent,
}

impl Checked {
    /// Its id.
    pub const fn id(&self) -> ShareId {
        self.id
    }

    /// The share.
    pub fn share(&self) -> &Share {
        &self.share
    }

    /// The share again.
    pub fn into_share(self) -> Box<Share> {
        self.share
    }
}

/// A share whose proof of work was checked too ([`ShareChain::prove`]).
#[derive(Debug, Clone)]
pub struct Proved {
    checked: Checked,
    is_block: bool,
}

impl Proved {
    /// Its id.
    pub const fn id(&self) -> ShareId {
        self.checked.id
    }

    /// The share.
    pub fn share(&self) -> &Share {
        &self.checked.share
    }

    /// Whether it also meets its header's main target: a main block (§7.3).
    pub const fn is_block(&self) -> bool {
        self.is_block
    }

    /// Whether `block` is this share's, and keeps every rule of the main chain (whose `network` this is) that the block
    /// and its header's ancestors decide alone. So every node gives the same answer whatever its main chain's tip is;
    /// that the transactions' inputs exist and are signed only the main chain can tell (§7.3).
    pub fn check_block(&self, block: &Block, network: &Params) -> Result<(), BlockFault> {
        let (mh, mtp) = (self.checked.mh, self.checked.main.mtp);
        check_share_block(&self.share().header, mh, mtp, block, network)
    }
}

/// Whether the transactions of `block` are the ones its header commits to.
pub(crate) fn is_whole(block: &Block) -> bool {
    let txids: Vec<_> = block.txs.iter().map(|t| t.txid().0).collect();
    merkle_root(&txids) == Some(block.header.merkle_root)
        && block.compute_witness_root() == Some(block.header.witness_root)
}

/// [`Proved::check_block`] for a share with this header, whose main parent has the median time `mtp`.
fn check_share_block(
    header: &BlockHeader,
    mh: u32,
    mtp: u64,
    block: &Block,
    network: &Params,
) -> Result<(), BlockFault> {
    if block.header != *header || !is_whole(block) {
        return Err(BlockFault::Another);
    }
    // Its bits and its time were checked with the share (§5.6, §5.7).
    let context = HeaderContext {
        height: mh,
        expected_bits: block.header.bits,
        parent_mtp: mtp,
    };
    check_block(block, network)
        .and_then(|()| check_block_contextual(block, &context))
        .map_err(BlockFault::Invalid)
}

/// Whether the coinbase that pays `outs`, at main height `mh`, is the one that the share's header was hashed with.
fn is_in_header(share: &Share, outs: &Outputs, mh: u32) -> Result<(), Invalid> {
    let cb = coinbase::build(outs, &share.cb_witness, mh);
    if coinbase::fold(&cb.txid().0, &share.txid_branch) != share.header.merkle_root {
        return Err(Invalid::MerkleRoot);
    }
    if coinbase::fold(&cb.wtxid().0, &share.wtxid_branch) != share.header.witness_root {
        return Err(Invalid::WitnessRoot);
    }
    Ok(())
}

/// §5.3 for a share above height 1 whose parent is gone, and with it what its `behind` follows from: it is one there can
/// be, and its target is the one it gives.
fn check_oldest(params: &ChainParams, share: &Share) -> Result<(), Invalid> {
    let d = &share.data;
    let limits = target::limits(params);
    let expected = d.behind.clamp(*limits.start(), *limits.end());
    if d.behind != expected {
        return Err(Invalid::Behind {
            expected,
            found: d.behind,
        });
    }
    let expected = target::share_bits(params, Some(d.behind), share.header.bits)?;
    if d.share_bits != expected {
        return Err(Invalid::ShareBits {
            expected,
            found: d.share_bits,
        });
    }
    Ok(())
}

/// §5.7, rules 2 and 4, and [BLK-7]: what a share's main parent asks of its header.
fn check_main(share: &Share, main: &MainParent) -> Result<(), Invalid> {
    if !main.after_start {
        return Err(Invalid::BeforeStart);
    }
    let header = &share.header;
    if header.bits != main.child_bits {
        return Err(Invalid::MainBits {
            expected: main.child_bits,
            found: header.bits,
        });
    }
    if header.time <= main.mtp {
        return Err(Invalid::TimeBeforeMainMtp {
            time: header.time,
            mtp: main.mtp,
        });
    }
    Ok(())
}

/// §5.7, rule 5: a share whose block pays `value` leaves none of the subsidy unclaimed.
const fn check_value(value: u64, main: &MainParent) -> Result<(), Invalid> {
    if value < main.child_subsidy {
        return Err(Invalid::Value {
            least: main.child_subsidy,
            found: value,
        });
    }
    Ok(())
}

/// The proof-of-work hash of a header if it meets `target`, `None` if it does not by the reference path either, which
/// has the last word; and how many hashes by that path it took.
pub(crate) fn meets(
    pow: &dyn PowHasher,
    seed: &BlockHash,
    header: &[u8; HEADER_SIZE],
    target: U256,
) -> (Result<Option<Hash256>, PowError>, u64) {
    let fast = match pow.hash(seed, header) {
        Ok(h) => h,
        Err(e) => return (Err(e), 0),
    };
    if hash_meets_target(&fast, target) {
        return (Ok(Some(fast)), 0);
    }
    let reference = match pow.hash_reference(seed, header) {
        Ok(h) => h,
        Err(e) => return (Err(e), 1),
    };
    if reference != fast {
        pow.report_mismatch(seed, header);
    }
    (
        Ok(Some(reference).filter(|h| hash_meets_target(h, target))),
        1,
    )
}

/// What is wrong with the block of a share that is one ([`Proved::check_block`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlockFault {
    /// It is not the share's block; that may still come.
    #[error("another block")]
    Another,
    /// It is, and it breaks a rule: so the share is invalid.
    #[error("{0}")]
    Invalid(ConsensusError),
}

/// What a node does with a share that arrives, as policy (§5.7): relay it and mine on it, or only keep it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// Its main parent is at most 10 below the node's best main header: relay and mine on it.
    RelayAndMine,
    /// Its main parent is older: keep it, valid, and count it once others build on it.
    Keep,
}

/// The arrival policy of §5.7. It never makes a share invalid.
pub fn arrival_policy(main_parent_height: u32, best_main_height: u32, depth: u8) -> Arrival {
    if u64::from(main_parent_height) + u64::from(depth) >= u64::from(best_main_height) {
        Arrival::RelayAndMine
    } else {
        Arrival::Keep
    }
}

/// A stored share and what the store derived from it.
#[derive(Debug, Clone)]
struct Entry {
    share: Share,
    height: u64,
    parent: ShareId,
    time: u64,
    mh: u32,
    weight: U256,
    cum_work: U512,
    is_block: bool,
    seq: u64,
    credits: Vec<(PayoutLock, U256)>,
    /// It arrived with a main parent too old for the policy of §5.7: it is not mined on until another is built on it.
    late: bool,
    /// `skip[i]` is the ancestor at `height − 2^i` (the chain id at height 0).
    skip: Vec<ShareId>,
}

impl Entry {
    /// What its children carry.
    fn schedule(&self, params: &ChainParams) -> Result<Schedule, TargetError> {
        let own = self.share.data.schedule();
        own.after(params, self.height, self.time, self.share.header.bits)
    }

    /// The latest time its children carry.
    fn latest(&self) -> u64 {
        self.time.max(self.share.data.latest_time)
    }
}

/// What a node's own chain knows of a share of another one ([`ShareChain::knows`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Known {
    Nothing,
    /// The share under this header is here, was checked in full, and is another one: a header commits to one share.
    Refuted,
    /// Its proof of work was computed. `checked`: so was everything else, its block included if it is one.
    Proved {
        is_block: bool,
        checked: bool,
    },
}

/// A window and the number of its main-line shares that are blocks.
#[derive(Debug, Clone, Default)]
struct WindowState {
    window: Window,
    blocks: u64,
}

/// How many windows the store keeps computed: enough for the next share on the best share or on one beside it to find
/// its parent's. Any other is added up again from its shares.
const WINDOW_CACHE: usize = 4;

/// How many windows of shares are kept (§10): the two that chains are compared by (§5.5), and the one before them, which
/// their first shares pay.
pub const KEPT_WINDOWS: u64 = 3;

/// How many heights are kept: [`KEPT_WINDOWS`], and the few more that whoever loads them cannot use.
const fn kept(params: &ChainParams) -> u64 {
    KEPT_WINDOWS
        .saturating_mul(params.window as u64)
        .saturating_add(params.uncle_depth as u64)
        .saturating_add(2)
}

/// How many parents' draws the store keeps ([`Draw`]): each at most `2 × K_eff` locks, so many cost little. A share on
/// a parent whose draw is kept costs step 6 no window and no sorting.
const DRAW_CACHE: usize = 64;

/// The last `cap` values computed, by share; the oldest goes first.
#[derive(Debug)]
struct Recent<T> {
    values: HashMap<ShareId, Arc<T>>,
    order: VecDeque<ShareId>,
    cap: usize,
}

impl<T> Recent<T> {
    fn new(cap: usize) -> Self {
        Self {
            values: HashMap::new(),
            order: VecDeque::new(),
            cap,
        }
    }

    fn get(&self, id: &ShareId) -> Option<Arc<T>> {
        self.values.get(id).cloned()
    }

    fn insert(&mut self, id: ShareId, value: Arc<T>) {
        if self.values.insert(id, value).is_some() {
            return;
        }
        self.order.push_back(id);
        if self.order.len() > self.cap
            && let Some(old) = self.order.pop_front()
        {
            self.values.remove(&old);
        }
    }
}

/// How many ids of each kind the store remembers as invalid (§7.1): headers wrong in themselves, and failed proofs
/// of work.
pub const MAX_INVALID: usize = 4_096;

/// The last [`MAX_INVALID`] ids put in; the oldest is forgotten first. Forgetting one never makes its share valid: it
/// is checked and refused again when it is offered again.
#[derive(Debug, Default)]
struct RecentIds {
    ids: HashSet<ShareId>,
    order: VecDeque<ShareId>,
}

impl RecentIds {
    fn insert(&mut self, id: ShareId) {
        if !self.ids.insert(id) {
            return;
        }
        self.order.push_back(id);
        if self.order.len() > MAX_INVALID
            && let Some(old) = self.order.pop_front()
        {
            self.ids.remove(&old);
        }
    }

    fn contains(&self, id: &ShareId) -> bool {
        self.ids.contains(id)
    }

    fn len(&self) -> usize {
        self.ids.len()
    }
}

/// The share chain: every valid share received, on every branch, with the best one.
#[derive(Debug)]
pub struct ShareChain {
    params: ChainParams,
    chain_id: Hash256,
    entries: HashMap<ShareId, Entry>,
    /// Ids whose header is wrong against its main parent. Anyone makes such headers for nothing, so they have a
    /// memory of their own: they push out only each other, and forgetting one costs one comparison.
    invalid_headers: RecentIds,
    /// Ids whose proof of work failed. Forgetting one costs a proof-of-work check, and only as many other checks
    /// push it out.
    invalid_work: RecentIds,
    best: ShareId,
    best_work: U512,
    /// The height of the main chain's tip, once known, for the policy of §5.7.
    main_tip: Option<u32>,
    seq: u64,
    /// The lowest height kept: 1 until [`ShareChain::prune`] has dropped something.
    base: u64,
    /// Stored since [`ShareChain::take_unsaved`].
    unsaved: Vec<ShareId>,
    /// It took the place of another chain, of which the file knows nothing yet.
    replaced: bool,
    windows: Recent<WindowState>,
    draws: Recent<Draw>,
    draws_computed: u64,
}

/// What a miner chooses for a new share; the rest follows from the chain ([`ShareChain::build`]).
#[derive(Debug, Clone)]
pub struct Template {
    /// The parent share (the chain id for the first share).
    pub parent: ShareId,
    /// The main parent's id.
    pub main_parent: BlockHash,
    /// What the store's [`MainView`] says about it.
    pub main: MainParent,
    /// The payout lock.
    pub payout: PayoutLock,
    /// The uncles, strictly ascending.
    pub uncles: Vec<ShareId>,
    /// The header time.
    pub time: u64,
    /// `V`.
    pub coinbase_value: u64,
    /// 0 to 63 bytes.
    pub extranonce: Vec<u8>,
    /// The block's other transactions, in order, already trimmed.
    pub txs: Vec<Transaction>,
}

impl ShareChain {
    /// An empty share chain: only the genesis, whose id is the chain id.
    pub fn new(params: ChainParams, network_genesis: &BlockHash) -> Self {
        let chain_id = params.chain_id(network_genesis);
        Self::with_id(params, chain_id)
    }

    /// An empty chain of the same parameters.
    fn empty(&self) -> Self {
        Self::with_id(self.params.clone(), self.chain_id)
    }

    fn with_id(params: ChainParams, chain_id: Hash256) -> Self {
        Self {
            params,
            chain_id,
            entries: HashMap::new(),
            invalid_headers: RecentIds::default(),
            invalid_work: RecentIds::default(),
            best: chain_id,
            best_work: U512::ZERO,
            main_tip: None,
            seq: 0,
            base: 1,
            unsaved: Vec::new(),
            replaced: false,
            windows: Recent::new(WINDOW_CACHE),
            draws: Recent::new(DRAW_CACHE),
            draws_computed: 0,
        }
    }

    /// The parameters.
    pub fn params(&self) -> &ChainParams {
        &self.params
    }

    /// The chain id.
    pub fn chain_id(&self) -> &Hash256 {
        &self.chain_id
    }

    /// The best share's id (the chain id while there is none).
    pub fn best(&self) -> ShareId {
        self.best
    }

    /// Whether a share is stored.
    pub fn contains(&self, id: &ShareId) -> bool {
        self.entries.contains_key(id)
    }

    /// The height of the main chain's best block now: what the policy of §5.7 measures an arriving share by.
    pub const fn set_main_tip(&mut self, height: u32) {
        self.main_tip = Some(height);
    }

    /// Whether a stored share arrived too late for §5.7's policy.
    pub fn is_late(&self, id: &ShareId) -> bool {
        self.entries.get(id).is_some_and(|e| e.late)
    }

    /// Whether an id is known invalid: one of the last [`MAX_INVALID`] of its kind.
    pub fn is_known_invalid(&self, id: &ShareId) -> bool {
        self.invalid_work.contains(id) || self.invalid_headers.contains(id)
    }

    /// How many ids are known invalid: at most twice [`MAX_INVALID`].
    pub fn known_invalid_len(&self) -> usize {
        self.invalid_work.len() + self.invalid_headers.len()
    }

    /// A stored share.
    pub fn share(&self, id: &ShareId) -> Option<&Share> {
        self.entries.get(id).map(|e| &e.share)
    }

    /// The main parents of all shares in the store, each with whether the best chain needs it: one of its shares, or an
    /// uncle that one of them names, stands on it. One may come more than once.
    pub fn main_parents(&self) -> impl Iterator<Item = (BlockHash, bool)> {
        let mut best = HashSet::new();
        let mut at = self.best;
        while let Some(e) = self.entries.get(&at) {
            best.insert(at);
            best.extend(&e.share.data.uncles);
            at = e.parent;
        }
        let shares = self.entries.iter();
        shares.map(move |(id, e)| (e.share.header.prev_hash, best.contains(id)))
    }

    /// A stored share's height (0 for the chain id).
    pub fn height(&self, id: &ShareId) -> Option<u64> {
        if *id == self.chain_id {
            return Some(0);
        }
        self.entries.get(id).map(|e| e.height)
    }

    /// A stored share's cumulative work (§5.5); 0 for the genesis.
    pub fn cumulative_work(&self, id: &ShareId) -> Option<U512> {
        if *id == self.chain_id {
            return Some(U512::ZERO);
        }
        self.entries.get(id).map(|e| e.cum_work)
    }

    /// A stored share's weight.
    pub fn weight(&self, id: &ShareId) -> Option<U256> {
        self.entries.get(id).map(|e| e.weight)
    }

    /// The number of stored shares.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no share is stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn height_of(&self, id: &ShareId) -> Option<u64> {
        self.height(id)
    }

    /// The ancestor of `id` (itself included) at `height`, if `id` is stored at that height or above.
    pub fn ancestor(&self, id: &ShareId, height: u64) -> Option<ShareId> {
        let mut cur = *id;
        let mut h = self.height_of(&cur)?;
        if height > h {
            return None;
        }
        while h > height {
            let e = self.entries.get(&cur)?;
            let diff = h - height;
            let top = usize::try_from(diff.ilog2()).unwrap_or(0);
            let i = top.min(e.skip.len().checked_sub(1)?);
            cur = *e.skip.get(i)?;
            h -= 1u64 << i;
        }
        Some(cur)
    }

    /// The window of a stored share: its main line from height `max(1, h − window + 1)` to `h`, each share with
    /// the uncles it names (§6.1). Kept incrementally from the parent's when that is at hand.
    fn window_state(&mut self, id: &ShareId) -> Result<Arc<WindowState>, SplitError> {
        if let Some(ws) = self.windows.get(id) {
            return Ok(ws);
        }
        let e = self.entries.get(id).ok_or(SplitError::Underflow)?;
        let w = u64::from(self.params.window);
        let parent_ws = if e.parent == self.chain_id {
            Some(Arc::new(WindowState::default()))
        } else {
            self.windows.get(&e.parent)
        };
        let ws = if let Some(pws) = parent_ws {
            let mut ws = (*pws).clone();
            ws.window.add(&e.credits);
            ws.blocks += u64::from(e.is_block);
            if e.height > w {
                let leaving = self
                    .ancestor(id, e.height - w)
                    .and_then(|l| self.entries.get(&l))
                    .ok_or(SplitError::Underflow)?;
                ws.window.remove(&leaving.credits)?;
                ws.blocks = ws.blocks.saturating_sub(u64::from(leaving.is_block));
            }
            ws
        } else {
            self.add_window_up(id)?
        };
        let ws = Arc::new(ws);
        self.windows.insert(*id, Arc::clone(&ws));
        Ok(ws)
    }

    /// The window of a stored share, from each of its shares.
    fn add_window_up(&self, id: &ShareId) -> Result<WindowState, SplitError> {
        let mut ws = WindowState::default();
        let e = self.entries.get(id).ok_or(SplitError::Underflow)?;
        let before = u64::from(self.params.window).saturating_sub(1);
        let lowest = e.height.saturating_sub(before).max(1);
        let mut cur = *id;
        loop {
            let c = self.entries.get(&cur).ok_or(SplitError::Underflow)?;
            ws.window.add(&c.credits);
            ws.blocks += u64::from(c.is_block);
            if c.height <= lowest {
                break;
            }
            cur = c.parent;
        }
        Ok(ws)
    }

    /// The window of a stored share (§6.1).
    pub fn window(&mut self, id: &ShareId) -> Option<Window> {
        self.window_state(id).ok().map(|ws| ws.window.clone())
    }

    /// `K_eff` for a share whose parent is `parent` (§6.2); `K` for the genesis' child.
    pub fn k_eff_after(&mut self, parent: &ShareId) -> Option<u16> {
        if *parent == self.chain_id {
            return Some(self.params.k);
        }
        let ws = self.window_state(parent).ok()?;
        let p = self.entries.get(parent)?;
        let oldest_height = p
            .height
            .saturating_sub(u64::from(self.params.window).saturating_sub(1))
            .max(1);
        let o = self.ancestor(parent, oldest_height)?;
        let mh_o = self.entries.get(&o)?.mh;
        let (k, steps) = (self.params.k, self.params.k_steps);
        Some(k_eff(k, steps, ws.blocks, p.mh, mh_o))
    }

    /// What `parent` fixes for its children's splits (§6.2, §6.4), computed once per parent; `None` for the genesis.
    fn draw_after(&mut self, parent: &ShareId) -> Result<Option<Arc<Draw>>, SplitError> {
        if *parent == self.chain_id {
            return Ok(None);
        }
        if let Some(d) = self.draws.get(parent) {
            return Ok(Some(d));
        }
        let keff = self.k_eff_after(parent).ok_or(SplitError::Underflow)?;
        let ws = self.window_state(parent)?;
        let d = Arc::new(Draw::new(&self.chain_id, parent, &ws.window, keff));
        self.draws.insert(*parent, Arc::clone(&d));
        self.draws_computed = self.draws_computed.saturating_add(1);
        Ok(Some(d))
    }

    /// How often the pot was put in seed order (§6.4), the dearest part of step 6 of §7.1: once per parent, not once
    /// per share. For metrics.
    pub const fn draws_computed(&self) -> u64 {
        self.draws_computed
    }

    /// The coinbase outputs of a share with parent `parent`, payout `finder`, weight `finder_weight` and value
    /// `value` (§6.2).
    pub fn payouts(
        &mut self,
        parent: &ShareId,
        finder: PayoutLock,
        finder_weight: U256,
        value: u64,
    ) -> Result<Vec<(PayoutLock, u64)>, SplitError> {
        let draw = self.draw_after(parent)?;
        let (outs, _) = split_from(
            draw.as_deref(),
            finder,
            finder_weight,
            value,
            self.params.pot_floor,
        )?;
        Ok(outs)
    }

    /// What a child of `parent` must carry of the schedule (§5.3); the first share's is of its own header's `time`.
    fn schedule_after(&self, parent: &ShareId, time: u64) -> Result<Schedule, TargetError> {
        self.entries.get(parent).map_or_else(
            || Ok(Schedule::first(&self.params, time)),
            |p| p.schedule(&self.params),
        )
    }

    /// The `share_bits` a child of `parent` must carry under a header with `header_bits` (§5.3).
    pub fn share_bits_after(&self, parent: &ShareId, header_bits: u32) -> Result<u32, Invalid> {
        let behind = if *parent == self.chain_id {
            None
        } else {
            let p = self.entries.get(parent).ok_or(Invalid::Height)?;
            Some(p.schedule(&self.params)?.behind)
        };
        Ok(target::share_bits(&self.params, behind, header_bits)?)
    }

    /// The median of the times of `parent` and its up to 10 ancestors of height 1 or more (§5.6); `None` for the
    /// genesis (the first share has no lower bound).
    pub fn median_time_after(&self, parent: &ShareId) -> Option<u64> {
        let most = usize::from(self.params.median_shares);
        let mut times = Vec::with_capacity(most);
        let mut cur = *parent;
        while times.len() < most {
            let Some(e) = self.entries.get(&cur) else {
                break;
            };
            times.push(e.time);
            cur = e.parent;
        }
        // As [BLK-7]'s median: element n / 2 of the sorted values.
        times.sort_unstable();
        times.get(times.len() / 2).copied()
    }

    /// The uncles a miner on `parent` may name, the 4 oldest (lowest height, then lowest id), ascending by id
    /// (§5.4; the choice is not checked).
    pub fn eligible_uncles(&self, parent: &ShareId) -> Vec<ShareId> {
        let Some(hp) = self.height_of(parent) else {
            return Vec::new();
        };
        let h = hp + 1;
        let mut found: Vec<(u64, ShareId)> = self
            .entries
            .iter()
            .filter(|(id, e)| self.uncle_check(parent, h, id, e).is_ok())
            .map(|(id, e)| (e.height, *id))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.as_bytes().cmp(b.1.as_bytes())));
        let mut out: Vec<ShareId> = found
            .into_iter()
            .take(usize::from(self.params.max_uncles))
            .map(|(_, id)| id)
            .collect();
        out.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        out
    }

    /// §5.4's rules 2–5 for an uncle `u` of a share at height `h` with parent `parent`.
    fn uncle_check(
        &self,
        parent: &ShareId,
        h: u64,
        uid: &ShareId,
        u: &Entry,
    ) -> Result<(), Invalid> {
        let depth = u64::from(self.params.uncle_depth);
        if u.height + depth < h || u.height >= h {
            return Err(Invalid::UncleHeight);
        }
        if self.ancestor(parent, u.height - 1) != Some(u.parent) {
            return Err(Invalid::UncleNotChildOfAncestor);
        }
        if self.ancestor(parent, u.height) == Some(*uid) {
            return Err(Invalid::UncleIsAncestor);
        }
        for back in 1..depth {
            let Some(at) = h.checked_sub(back).filter(|x| *x >= 1) else {
                break;
            };
            let named = self
                .ancestor(parent, at)
                .and_then(|a| self.entries.get(&a))
                .is_some_and(|a| a.share.data.uncles.contains(uid));
            if named {
                return Err(Invalid::UncleAlreadyNamed);
            }
        }
        Ok(())
    }

    /// What the chain decides for a new share on `parent` with the main parent `main`: its share data, and the outputs of
    /// its coinbase (§6.2). `time` is its header's, which only the first share's data name (§5.3). An error if no share on
    /// that parent and that main parent can be valid.
    pub fn next_share(
        &mut self,
        parent: ShareId,
        main: &MainParent,
        payout: PayoutLock,
        uncles: Vec<ShareId>,
        time: u64,
        coinbase_value: u64,
    ) -> Result<(ShareData, Vec<(PayoutLock, u64)>), Invalid> {
        if !main.after_start {
            return Err(Invalid::BeforeStart);
        }
        check_value(coinbase_value, main)?;
        let mh = main.height.checked_add(1).ok_or(Invalid::Height)?;
        self.check_depth(&parent, mh)?;
        let share_bits = self.share_bits_after(&parent, main.child_bits)?;
        let height = self.height_of(&parent).ok_or(Invalid::Height)? + 1;
        let schedule = self.schedule_after(&parent, time)?;
        let outs = self.payouts(&parent, payout, target::weight(share_bits)?, coinbase_value)?;
        let data = ShareData {
            parent,
            height,
            uncles,
            payout,
            coinbase_value,
            share_bits,
            behind: schedule.behind,
            latest_time: schedule.latest_time,
        };
        Ok((data, outs))
    }

    /// Build the share and the block a miner hashes for `t` (unmined: nonce 0). The split, the targets and the
    /// commitment follow from the chain.
    pub fn build(&mut self, t: &Template) -> Result<(Share, Block), Invalid> {
        let (data, outs) = self.next_share(
            t.parent,
            &t.main,
            t.payout,
            t.uncles.clone(),
            t.time,
            t.coinbase_value,
        )?;
        let item =
            witness_item(&self.chain_id, &data, &t.extranonce).ok_or(Invalid::WitnessItem)?;
        let mh = t.main.height.checked_add(1).ok_or(Invalid::Height)?;
        let cb = coinbase::build(&outs, &item, mh);
        let mut txs = vec![cb];
        txs.extend(t.txs.iter().cloned());
        let txids: Vec<Hash256> = txs.iter().map(|x| x.txid().0).collect();
        let wtxids: Vec<Hash256> = txs.iter().map(|x| x.wtxid().0).collect();
        let header = BlockHeader {
            version: 1,
            prev_hash: t.main_parent,
            merkle_root: merkle_root(&txids).unwrap_or(Hash256::ZERO),
            witness_root: merkle_root(&wtxids).unwrap_or(Hash256::ZERO),
            time: t.time,
            bits: t.main.child_bits,
            nonce: 0,
        };
        let share = Share {
            header,
            data,
            cb_witness: item,
            txid_branch: coinbase::branch(&txids),
            wtxid_branch: coinbase::branch(&wtxids),
        };
        Ok((share, Block { header, txs }))
    }

    /// Validate `share` in the order of §7.1 and store it if it is valid. `now` is the node's adjusted clock. The three
    /// parts in one: a node of the share network has its budgets (§7.2) before [`ShareChain::prove`] and the full-block
    /// rule (§7.3) before [`ShareChain::store`].
    pub fn accept(
        &mut self,
        share: Share,
        main: &dyn MainView,
        pow: &dyn PowHasher,
        now: u64,
    ) -> Result<Accepted, Rejection> {
        let checked = self.check(Box::new(share), main, now).map_err(|(r, _)| r)?;
        let proved = self.prove(checked, pow).0.map_err(|(r, _)| r)?;
        self.store(proved)
    }

    /// Steps 1 to 6 of §7.1, everything but the proof of work, in their order. A share that is not passed on comes
    /// back with the reason.
    pub fn check(
        &mut self,
        share: Box<Share>,
        main: &dyn MainView,
        now: u64,
    ) -> Result<Checked, (Rejection, Box<Share>)> {
        match self.check_steps(&share, main, now) {
            Ok((mh, weight, uncles, main)) => Ok(Checked {
                id: share.id(),
                mh,
                weight,
                uncle_work: uncles
                    .iter()
                    .fold(U512::ZERO, |a, (_, w)| a.saturating_add(widen(*w))),
                credits: share_credits(
                    share.data.payout,
                    weight,
                    &uncles,
                    self.params.penalty_divisor,
                ),
                main,
                share,
            }),
            Err(r) => Err((r, share)),
        }
    }

    /// The checks of [`ShareChain::check`]: the share's `mh`, its weight, its uncles' payout locks and weights, and the
    /// key of its proof of work.
    #[allow(clippy::type_complexity)]
    fn check_steps(
        &mut self,
        share: &Share,
        main: &dyn MainView,
        now: u64,
    ) -> Result<(u32, U256, Vec<(PayoutLock, U256)>, MainParent), Rejection> {
        let id = share.id();
        if self.entries.contains_key(&id) {
            return Err(Rejection::Duplicate);
        }
        if self.is_known_invalid(&id) {
            return Err(Rejection::KnownInvalid);
        }
        let invalid = |reason: Invalid| Rejection::Invalid {
            reason,
            remembered: false,
        };
        let d = &share.data;
        let h = d.height;
        // Step 3: the chain id, the parent, the main parent and the uncles known; the height.
        if h == 0 {
            return Err(invalid(Invalid::Height));
        }
        if (h == 1) != (d.parent == self.chain_id) {
            return Err(invalid(Invalid::Parent));
        }
        if self.base > 1 && h <= self.base.saturating_add(u64::from(self.params.window)) {
            return Err(Rejection::TooOld);
        }
        if h >= 2 {
            if self.is_known_invalid(&d.parent) {
                return Err(invalid(Invalid::InvalidAncestor));
            }
            if !self.entries.contains_key(&d.parent) {
                return Err(Rejection::Wait(Wait::Parent(d.parent)));
            }
        }
        let Some(mp) = main.main_parent(&share.header.prev_hash) else {
            return Err(Rejection::Wait(Wait::MainParent(share.header.prev_hash)));
        };
        if d.uncles.len() > usize::from(self.params.max_uncles) {
            return Err(invalid(Invalid::TooManyUncles));
        }
        for u in &d.uncles {
            if self.is_known_invalid(u) {
                return Err(invalid(Invalid::InvalidUncle));
            }
            if !self.entries.contains_key(u) {
                return Err(Rejection::Wait(Wait::Uncle(*u)));
            }
        }
        if self.height_of(&d.parent) != Some(h - 1) {
            return Err(invalid(Invalid::Height));
        }
        // Step 4: the main parent's rules that depend on the header alone (remembered), then share_bits, the time
        // rules and the main parent's depth.
        if let Err(reason) = check_main(share, &mp) {
            self.invalid_headers.insert(id);
            return Err(Rejection::Invalid {
                reason,
                remembered: true,
            });
        }
        let mh = mp
            .height
            .checked_add(1)
            .ok_or_else(|| invalid(Invalid::Height))?;
        check_value(d.coinbase_value, &mp).map_err(invalid)?;
        self.check_schedule(share).map_err(invalid)?;
        self.check_median(share).map_err(invalid)?;
        self.check_depth(&share.data.parent, mh).map_err(invalid)?;
        // Step 5: the uncles.
        let mut uncle_info = Vec::with_capacity(d.uncles.len());
        for uid in &d.uncles {
            let u = self
                .entries
                .get(uid)
                .ok_or(Rejection::Wait(Wait::Uncle(*uid)))?;
            self.uncle_check(&d.parent, h, uid, u).map_err(invalid)?;
            uncle_info.push((u.share.data.payout, u.weight));
        }
        // The clock (§5.6): temporary, checked once nothing else is wrong.
        let limit = now.saturating_add(u64::from(self.params.future_limit));
        if share.header.time > limit {
            return Err(Rejection::Wait(Wait::Clock {
                time: share.header.time,
                limit,
            }));
        }
        // Step 6: the coinbase rebuilt from the parent's window, checked against the header.
        let weight = target::weight(d.share_bits).map_err(|e| invalid(e.into()))?;
        self.check_coinbase(share, weight, mh).map_err(invalid)?;
        Ok((mh, weight, uncle_info, mp))
    }

    /// §5.3: how far it is behind the schedule, the latest time, and the share target.
    fn check_schedule(&self, share: &Share) -> Result<(), Invalid> {
        let d = &share.data;
        let Schedule {
            behind,
            latest_time,
        } = self.schedule_after(&d.parent, share.header.time)?;
        if d.behind != behind {
            return Err(Invalid::Behind {
                expected: behind,
                found: d.behind,
            });
        }
        if d.latest_time != latest_time {
            return Err(Invalid::LatestTime {
                expected: latest_time,
                found: d.latest_time,
            });
        }
        let expected = self.share_bits_after(&d.parent, share.header.bits)?;
        if d.share_bits != expected {
            return Err(Invalid::ShareBits {
                expected,
                found: d.share_bits,
            });
        }
        Ok(())
    }

    /// §5.6: after the median of the shares before it.
    fn check_median(&self, share: &Share) -> Result<(), Invalid> {
        match self.median_time_after(&share.data.parent) {
            Some(median) if share.header.time <= median => Err(Invalid::TimeTooOld {
                time: share.header.time,
                median,
            }),
            _ => Ok(()),
        }
    }

    /// §5.7, rule 3: a main parent not too far below that of the parent, whose child has the main height `mh`.
    fn check_depth(&self, parent: &ShareId, mh: u32) -> Result<(), Invalid> {
        let parent_mh = self.entries.get(parent).map_or(0, |p| p.mh);
        if u64::from(mh) + u64::from(self.params.main_parent_depth) < u64::from(parent_mh) {
            return Err(Invalid::MainParentTooOld { mh, parent_mh });
        }
        Ok(())
    }

    /// Step 6 of §7.1: the coinbase that the window before the share gives is the one its header was hashed with.
    fn check_coinbase(&mut self, share: &Share, weight: U256, mh: u32) -> Result<(), Invalid> {
        let d = &share.data;
        let outs = self.payouts(&d.parent, d.payout, weight, d.coinbase_value)?;
        if !item_commits_to(&share.cb_witness, &self.chain_id, d) {
            return Err(Invalid::WitnessItem);
        }
        is_in_header(share, &outs, mh)
    }

    /// Step 6 for the stored share `id` while it is not known yet which shares before it are main blocks: whether its
    /// coinbase is the one its header was hashed with for any `K_eff` there can be. Nothing of it is kept.
    fn check_coinbase_early(&self, id: &ShareId) -> Result<(), Invalid> {
        let e = self.entries.get(id).ok_or(Invalid::Parent)?;
        let d = &e.share.data;
        let fits = |draw: Option<&Draw>| {
            let floor = self.params.pot_floor;
            let (outs, _) = split_from(draw, d.payout, e.weight, d.coinbase_value, floor)?;
            is_in_header(&e.share, &outs, e.mh)
        };
        if d.parent == self.chain_id {
            return fits(None);
        }
        let window = self.add_window_up(&d.parent)?.window;
        let mut found = Err(Invalid::MerkleRoot);
        for k in k_effs(self.params.k) {
            found = fits(Some(&Draw::new(&self.chain_id, &d.parent, &window, k)));
            if found.is_ok() {
                break;
            }
        }
        found
    }

    /// Step 7 of §7.1, the proof of work, and whether the share is a main block (step 8); with it, how many hashes by
    /// the reference path that took (each costs about eleven more of the fast path's, §7.2). A failure is remembered.
    /// An engine that cannot hash now makes the share wait and gives it back.
    #[allow(clippy::type_complexity)]
    pub fn prove(
        &mut self,
        checked: Checked,
        pow: &dyn PowHasher,
    ) -> (Result<Proved, (Rejection, Box<Share>)>, u64) {
        let header = checked.share.header;
        let bits = checked.share.data.share_bits;
        // Step 6 has computed the weight from the same bits, so they are a target.
        let Ok(target) = target_from_compact(bits) else {
            let reason = Invalid::Target(TargetError::Bits(bits));
            let refused = Rejection::Invalid {
                reason,
                remembered: false,
            };
            return (Err((refused, checked.share)), 0);
        };
        let (met, slow) = meets(pow, &checked.main.child_seed, &header.to_bytes(), target);
        let hash = match met {
            Ok(Some(h)) => h,
            Ok(None) => {
                self.invalid_work.insert(checked.id);
                let refused = Rejection::Invalid {
                    reason: Invalid::Pow,
                    remembered: true,
                };
                return (Err((refused, checked.share)), slow);
            }
            Err(e) => return (Err((Rejection::Wait(Wait::Pow(e)), checked.share)), slow),
        };
        let is_block = target_from_compact(header.bits).is_ok_and(|t| hash_meets_target(&hash, t));
        (Ok(Proved { checked, is_block }), slow)
    }

    /// Remember a proved share as invalid after all: its main block breaks a rule (§7.3).
    pub fn refuse(&mut self, id: ShareId) {
        self.invalid_work.insert(id);
    }

    /// Store a share whose proof of work holds. Its parent and uncles were there when it was checked; if one is not
    /// any more, the share waits for it.
    pub fn store(&mut self, proved: Proved) -> Result<Accepted, Rejection> {
        let Proved { checked, is_block } = proved;
        let Checked {
            id,
            share,
            mh,
            weight,
            uncle_work,
            credits,
            ..
        } = checked;
        if self.entries.contains_key(&id) {
            return Err(Rejection::Duplicate);
        }
        let parent = share.data.parent;
        let Some(parent_work) = self.cumulative_work(&parent) else {
            return Err(Rejection::Wait(Wait::Parent(parent)));
        };
        if let Some(u) = share.data.uncles.iter().find(|u| !self.contains(u)) {
            return Err(Rejection::Wait(Wait::Uncle(*u)));
        }
        let cum_work = parent_work
            .saturating_add(widen(weight))
            .saturating_add(uncle_work);
        // Judged once, by the tip at its arrival: a verdict that moved with the tip would take the best share away
        // from everybody whenever the pool found nothing for ten main blocks.
        let late = self.main_tip.is_some_and(|tip| {
            arrival_policy(mh.saturating_sub(1), tip, self.params.main_parent_depth)
                == Arrival::Keep
        });
        let best = self.insert(
            id,
            Entry {
                height: share.data.height,
                parent,
                time: share.header.time,
                mh,
                weight,
                cum_work,
                is_block,
                seq: 0,
                credits,
                late,
                skip: Vec::new(),
                share: *share,
            },
        );
        self.unsaved.push(id);
        Ok(Accepted { id, is_block, best })
    }

    /// Put an entry in, in the order of arrival, with its links to its ancestors. Whether there is a new best share.
    fn insert(&mut self, id: ShareId, mut entry: Entry) -> bool {
        let mut skip = vec![entry.parent];
        while let Some(prev) = skip.last().copied() {
            let i = skip.len() - 1;
            let Some(next) = self.entries.get(&prev).and_then(|e| e.skip.get(i)).copied() else {
                break;
            };
            skip.push(next);
        }
        self.seq += 1;
        entry.skip = skip;
        entry.seq = self.seq;
        // §5.5: the most cumulative work; among equals, the one received first (the current best stays). A late share
        // stands back, but its parent has been built on now, whether that was late itself or not.
        let (leaf, work) = if entry.late {
            (entry.parent, self.cumulative_work(&entry.parent))
        } else {
            (id, Some(entry.cum_work))
        };
        let best = work.is_some_and(|w| w > self.best_work);
        if let Some(work) = work.filter(|_| best) {
            self.best = leaf;
            self.best_work = work;
        }
        self.entries.insert(id, entry);
        best
    }

    // ----- three windows, and the disk (§10) -----

    /// Drop every share below the last [`KEPT_WINDOWS`] windows of the best chain, on every branch; how many that
    /// were. What is left is enough to check any share whose parent is in the last two windows but one share.
    pub fn prune(&mut self) -> usize {
        let top = self.height(&self.best).unwrap_or(0);
        let base = top.saturating_sub(kept(&self.params)).saturating_add(1);
        if base <= self.base {
            return 0;
        }
        self.base = base;
        let before = self.entries.len();
        self.entries.retain(|_, e| e.height >= base);
        before - self.entries.len()
    }

    /// The lowest height kept: 1 while nothing has been dropped.
    pub const fn base(&self) -> u64 {
        self.base
    }

    /// An empty chain that is to be filled from its record on disk, whose lowest height is `base`.
    pub(crate) fn begin_at(&mut self, base: u64) {
        self.base = base.max(1);
    }

    /// Whether a child of the best share can be checked with what is here.
    pub(crate) fn can_go_on(&self) -> bool {
        let top = self.height(&self.best).unwrap_or(0);
        self.base == 1 || top >= self.base.saturating_add(u64::from(self.params.window))
    }

    /// The lowest height whose shares can be checked in full with what is here.
    fn checked_from(&self) -> u64 {
        if self.base == 1 {
            return 1;
        }
        self.base
            .saturating_add(u64::from(self.params.window))
            .saturating_add(1)
    }

    /// What this chain knows of `share`, which came as a part of another one (§5.5).
    pub(crate) fn knows(&self, id: &ShareId, share: &Share) -> Known {
        let Some(own) = self.entries.get(id) else {
            return Known::Nothing;
        };
        let checked = own.height >= self.checked_from();
        if checked && own.share != *share {
            return Known::Refuted;
        }
        // The same header, and the same target it had to meet.
        if own.share.data.share_bits != share.data.share_bits {
            return Known::Nothing;
        }
        Known::Proved {
            is_block: own.is_block,
            checked,
        }
    }

    /// The work that the best share's chain can show for itself (§5.5), each share and each uncle it names at the height
    /// of its main parent if that is on the active main chain; and the main height from which on it is complete. What
    /// counts is the last two windows of shares, as far as they can be checked in full.
    pub(crate) fn work_by_main(&self, active: &ActiveMain) -> (WorkByMain, u32) {
        let mut work = WorkByMain::new();
        let top = self.height(&self.best).unwrap_or(0);
        let two = u64::from(self.params.window).saturating_mul(2);
        let from = top
            .saturating_sub(two)
            .saturating_add(1)
            .max(self.checked_from());
        let mut count = |e: &Entry| {
            if let Some(h) = active.height(&e.share.header.prev_hash) {
                let w = work.entry(h).or_insert(U512::ZERO);
                *w = w.saturating_add(widen(e.weight));
            }
        };
        let mut lowest = 0;
        let mut cur = self.best;
        while let Some(e) = self.entries.get(&cur).filter(|e| e.height >= from) {
            count(e);
            for u in e
                .share
                .data
                .uncles
                .iter()
                .filter_map(|u| self.entries.get(u))
            {
                count(u);
            }
            if from > 1 {
                // A share below may still name a main parent a little later than this one's.
                lowest =
                    e.mh.saturating_add(u32::from(self.params.main_parent_depth));
            }
            cur = e.parent;
        }
        (work, lowest)
    }

    /// Whether this chain took another's place since the last call: the file is to be written anew.
    pub(crate) fn take_replaced(&mut self) -> bool {
        std::mem::take(&mut self.replaced)
    }

    /// The shares stored since the last call, in order.
    pub(crate) fn take_unsaved(&mut self) -> Vec<ShareId> {
        std::mem::take(&mut self.unsaved)
    }

    /// Every share in the order it was stored, so each after its parent and its uncles.
    pub(crate) fn in_order(&self) -> Vec<ShareId> {
        let mut out: Vec<(u64, ShareId)> =
            self.entries.iter().map(|(id, e)| (e.seq, *id)).collect();
        out.sort_unstable_by_key(|(seq, _)| *seq);
        out.into_iter().map(|(_, id)| id).collect()
    }

    /// A stored share as `disk.rs` keeps it: whether it is a main block (1) and arrived late (2), `mh`, the cumulative
    /// work, the credits, and the share itself. The derived values are there because what they were derived from may
    /// have been dropped.
    pub(crate) fn record(&self, id: &ShareId) -> Option<Vec<u8>> {
        let e = self.entries.get(id)?;
        let mut out = vec![u8::from(e.is_block) | u8::from(e.late) << 1];
        out.extend_from_slice(&e.mh.to_le_bytes());
        out.extend_from_slice(&e.cum_work.to_le_bytes::<64>());
        out.push(u8::try_from(e.credits.len()).ok()?);
        for (lock, weight) in &e.credits {
            lock.encode_to(&mut out);
            out.extend_from_slice(&weight.to_le_bytes::<32>());
        }
        e.share.encode_to(&mut out);
        Some(out)
    }

    /// Take back a [`ShareChain::record`] of this chain, in the order of [`ShareChain::in_order`]. What can be checked
    /// against the shares already here is; the proof of work was checked when the share was stored.
    pub(crate) fn restore(&mut self, record: &[u8]) -> Result<(), DecodeError> {
        let mut r = Reader::new(record);
        let flags = r.u8()?;
        if flags > 3 {
            return Err(DecodeError::Invalid("share flags"));
        }
        let (is_block, late) = (flags & 1 != 0, flags & 2 != 0);
        let mh = r.u32()?;
        let cum_work = U512::from_le_bytes(r.array::<64>()?);
        let mut credits = Vec::new();
        for _ in 0..r.u8()? {
            let lock = PayoutLock::decode_from(&mut r)?;
            credits.push((lock, U256::from_le_bytes(r.array::<32>()?)));
        }
        let share = Share::decode_from(&mut r)?;
        r.finish()?;
        let id = share.id();
        let (parent, height) = (share.data.parent, share.data.height);
        let weight = target::weight(share.data.share_bits)
            .map_err(|_| DecodeError::Invalid("share target"))?;
        let follows = match self.entries.get(&parent) {
            Some(p) => {
                height == p.height + 1
                    && cum_work > p.cum_work
                    && Ok(share.data.schedule()) == p.schedule(&self.params)
            }
            // Its parent is the genesis, or was dropped.
            None if height == 1 => self.base == 1 && parent == self.chain_id,
            None => height == self.base && check_oldest(&self.params, &share).is_ok(),
        };
        if !follows || self.entries.contains_key(&id) {
            return Err(DecodeError::Invalid("share out of order"));
        }
        let entry = Entry {
            height,
            parent,
            time: share.header.time,
            mh,
            weight,
            cum_work,
            is_block,
            seq: 0,
            credits,
            late,
            skip: Vec::new(),
            share,
        };
        self.insert(id, entry);
        Ok(())
    }

    /// How far the latest time of any share here is beyond what the clock `now` allows. In a chain that was stored while
    /// the clock was wrong, the schedule stands still until that time has come.
    pub(crate) fn is_ahead_by(&self, now: u64) -> u64 {
        let last = self.entries.values().map(Entry::latest).max();
        (last.unwrap_or(0)).saturating_sub(self.clock_allows(now))
    }

    /// The latest time that a share may have by the clock `now` (§5.6).
    fn clock_allows(&self, now: u64) -> u64 {
        now.saturating_add(u64::from(self.params.future_limit))
    }

    /// Leave out every share that is ahead of the clock `now` ([`ShareChain::is_ahead_by`]) and all that is built on one or
    /// names one as an uncle; how many.
    pub(crate) fn leave_out_ahead(&mut self, now: u64) -> usize {
        let limit = self.clock_allows(now);
        let mut left = self.empty();
        left.begin_at(self.base);
        let mut out = HashSet::new();
        for id in self.in_order() {
            let Some(e) = self.entries.remove(&id) else {
                continue;
            };
            let d = &e.share.data;
            if e.latest() > limit
                || out.contains(&d.parent)
                || d.uncles.iter().any(|u| out.contains(u))
            {
                out.insert(id);
            } else {
                left.insert(id, e);
            }
        }
        *self = left;
        out.len()
    }

    /// Ids of the best share's chain for `getshares` (§8.2), as [P2P-4]: its last ten shares, then with the step
    /// doubling each time, and always ending with the chain id.
    pub fn locator(&self) -> Vec<ShareId> {
        let mut out = Vec::new();
        let mut height = self.height(&self.best).unwrap_or(0);
        let mut step = 1;
        while height > 0 {
            let Some(id) = self.ancestor(&self.best, height) else {
                break;
            };
            out.push(id);
            if out.len() >= 10 {
                step *= 2;
            }
            height = height.saturating_sub(step);
        }
        out.push(self.chain_id);
        out
    }

    /// The answer to `getshares` (§8.2): the shares after the first id of `locator` on the chain that ends at `stop`,
    /// up to and including `stop`, each after the uncles it names, at most `most` in all and never a share without
    /// its uncles. `stop` may be on any branch; the chain id, or a share that is not here, stands for the best share.
    /// If this chain has none of them but the chain id, and its beginning is gone, the answer begins with the lowest share
    /// that is still kept (§10), without its uncles and those of the next few that hang on shares below it.
    pub fn answer(&self, locator: &[ShareId], stop: &ShareId, most: usize) -> Vec<ShareId> {
        let end = if self.entries.contains_key(stop) {
            *stop
        } else {
            self.best
        };
        let top = self.height(&end).unwrap_or(0);
        let common = locator
            .iter()
            .filter_map(|id| self.height(id).map(|h| (id, h)))
            .find(|(id, h)| *h == 0 || self.ancestor(&end, *h).as_ref() == Some(*id))
            .map_or(0, |(_, h)| h);
        let lowest = top.saturating_sub(kept(&self.params)).saturating_add(1);
        let lowest = lowest.max(self.base);
        let cut = common == 0 && lowest > 1;
        let common = if cut { lowest - 1 } else { common };
        let links = |u: &&ShareId| {
            self.entries
                .get(*u)
                .is_some_and(|u| !cut || u.height > lowest)
        };
        // At most `most` shares of the main line can be in it: walk back from the last of them.
        let last = top.min(common.saturating_add(most as u64));
        let mut line = Vec::new();
        let mut cur = self.ancestor(&end, last);
        while let Some((id, e)) = cur.and_then(|id| self.entries.get(&id).map(|e| (id, e))) {
            if e.height <= common {
                break;
            }
            line.push((id, e));
            cur = Some(e.parent);
        }
        let mut out = Vec::new();
        for (id, e) in line.into_iter().rev() {
            if out.len() + e.share.data.uncles.len() + 1 > most {
                break;
            }
            out.extend(e.share.data.uncles.iter().filter(links));
            out.push(id);
        }
        out
    }

    /// Whether a stored share is a main block.
    pub fn is_block(&self, id: &ShareId) -> Option<bool> {
        self.entries.get(id).map(|e| e.is_block)
    }

    /// A stored share's `mh`, the height it has as a main block.
    pub fn main_height(&self, id: &ShareId) -> Option<u32> {
        self.entries.get(id).map(|e| e.mh)
    }

    /// The order in which two stored shares were received (for tests and diagnostics).
    pub fn received_before(&self, a: &ShareId, b: &ShareId) -> Option<bool> {
        Some(self.entries.get(a)?.seq < self.entries.get(b)?.seq)
    }

    /// The share's encoding length as stored, for size checks.
    pub fn encoded_len(&self, id: &ShareId) -> Option<usize> {
        self.entries.get(id).map(|e| e.share.encode().len())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn id(i: u8) -> ShareId {
        ltr_crypto::sha256(&[i])
    }

    #[test]
    fn the_last_values_are_kept_and_the_oldest_goes_first() {
        let mut r: Recent<u8> = Recent::new(2);
        for i in 0..3 {
            r.insert(id(i), Arc::new(i));
            r.insert(id(i), Arc::new(i));
        }
        assert_eq!((r.values.len(), r.order.len()), (2, 2));
        assert!(r.get(&id(0)).is_none());
        assert_eq!(r.get(&id(2)).as_deref(), Some(&2));
    }

    /// A main chain of one block.
    struct One(MainParent);

    impl MainView for One {
        fn main_parent(&self, _: &BlockHash) -> Option<MainParent> {
            Some(self.0)
        }
    }

    /// An empty chain with the easiest targets, and a main block to build on.
    fn easy() -> (ShareChain, MainParent) {
        let mut params = ChainParams::testnet();
        params.floor_bits = 0x207F_FFFF;
        params.genesis_bits = 0x207F_FFFF;
        let main = MainParent {
            height: 9,
            mtp: 1_000,
            child_bits: 0x1D00_FFFF,
            child_seed: BlockHash::ZERO,
            child_subsidy: 0,
            after_start: true,
        };
        (ShareChain::new(params, &BlockHash::ZERO), main)
    }

    /// The next share, at `time`.
    fn add(chain: &mut ShareChain, main: MainParent, time: u64) -> Share {
        let template = Template {
            parent: chain.best,
            main_parent: BlockHash::ZERO,
            main,
            payout: PayoutLock::new(1, [1; 32]).expect("a lock"),
            uncles: Vec::new(),
            time,
            coinbase_value: 1,
            extranonce: Vec::new(),
            txs: Vec::new(),
        };
        let (mut share, _) = chain.build(&template).expect("a share");
        let pow = ltr_consensus::testkit::Sha256dPow;
        while chain.accept(share.clone(), &One(main), &pow, time).is_err() {
            share.header.nonce += 1;
        }
        share
    }

    #[test]
    fn a_stored_share_with_another_schedule_than_its_parent_gives_is_not_taken_back() {
        let (mut chain, main) = easy();
        let shares: Vec<Share> = (0..3)
            .map(|i| add(&mut chain, main, 100_000 + 10 * i))
            .collect();
        // The id is that of the header alone, so only the schedule itself shows it.
        let mut back = |from: u8, change: fn(&mut ShareData)| {
            let second = shares[1].id();
            let mut to = chain.empty();
            to.begin_at(from.into());
            let mut taken = Vec::new();
            for share in &shares[usize::from(from) - 1..] {
                let mut other = share.clone();
                if share.id() == second {
                    change(&mut other.data);
                }
                let entry = chain.entries.get_mut(&share.id()).expect("an entry");
                entry.share = other;
                let record = chain.record(&share.id()).expect("a record");
                taken.push(to.restore(&record).is_ok());
            }
            taken
        };
        assert_eq!(back(1, |_| {}), [true; 3]);
        assert_eq!(back(1, |d| d.latest_time += 1), [true, false, false]);
        assert_eq!(back(1, |d| d.behind -= 1), [true, false, false]);
        // Without its parent, what it says must be possible and its target the one that follows. Its latest time shows in
        // its child.
        assert_eq!(back(2, |_| {}), [true; 2]);
        assert_eq!(back(2, |d| d.latest_time += 1), [true, false]);
        assert_eq!(back(2, |d| d.behind += 1), [false; 2]);
        assert_eq!(back(2, |d| d.share_bits -= 1), [false; 2]);
    }

    #[test]
    fn a_stored_chain_does_not_begin_further_ahead_of_its_schedule_than_the_limit() {
        let (mut chain, main) = easy();
        for i in 0..3 {
            add(&mut chain, main, 100_000 + 10 * i);
        }
        let third = chain.best;
        let mut back = |ahead: i32| {
            let entry = chain.entries.get_mut(&third).expect("an entry");
            let d = &mut entry.share.data;
            d.behind = -ahead;
            let bits = target::share_bits(&chain.params, Some(d.behind), main.child_bits);
            d.share_bits = bits.expect("a target");
            let record = chain.record(&third).expect("a record");
            let mut to = chain.empty();
            to.params.ahead_limit = 5;
            to.begin_at(3);
            to.restore(&record).is_ok()
        };
        assert_eq!([0, 5, 6, 10].map(&mut back), [true, true, false, false]);
    }

    /// Who joins does not take a chain whose heights are ahead of the clock (§8.6). Who has it goes on, over a restart too.
    #[test]
    fn a_stored_chain_is_taken_back_whatever_its_heights_are() {
        let (mut chain, main) = easy();
        let ids: Vec<ShareId> = (0..3)
            .map(|i| add(&mut chain, main, 100_000 + 10 * i).id())
            .collect();
        let mut to = chain.empty();
        to.begin_at(1 << 40);
        for (id, height) in ids[1..].iter().zip(1 << 40..) {
            let entry = chain.entries.get_mut(id).expect("an entry");
            (entry.height, entry.share.data.height) = (height, height);
            let record = chain.record(id).expect("a record");
            assert_eq!(to.restore(&record), Ok(()));
        }
        assert_eq!(
            (to.best(), to.height(&to.best())),
            (ids[2], Some((1 << 40) + 1))
        );
    }

    #[test]
    fn a_header_stands_for_one_share_where_the_own_chain_was_checked() {
        let (mut chain, main) = easy();
        let share = add(&mut chain, main, 100_000);
        let at = share.id();
        let mut other = share.clone();
        other.data.coinbase_value = 2;
        let mut lighter = share.clone();
        lighter.data.share_bits = 0x1F00_FFFF;
        let same = |checked| Known::Proved {
            is_block: false,
            checked,
        };
        assert_eq!(chain.knows(&id(1), &share), Known::Nothing);
        assert_eq!(chain.knows(&at, &share), same(true));
        assert_eq!(chain.knows(&at, &other), Known::Refuted);
        // Below what was checked in full, the header alone is sure, and that its hash meets this target.
        chain.base = 2;
        assert_eq!(chain.knows(&at, &share), same(false));
        assert_eq!(chain.knows(&at, &other), same(false));
        assert_eq!(chain.knows(&at, &lighter), Known::Nothing);
    }
}
