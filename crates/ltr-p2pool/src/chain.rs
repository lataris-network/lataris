//! A store of shares that validates each against the share chain and the main header tree (§5.4–§5.7, §7.1), keeps
//! the windows (§6.1) and picks the best share (§5.5).
//!
//! What a node learns from the network is Stage 2's: this store takes decoded shares one at a time and says whether
//! each is accepted, invalid, or must wait (for a parent, an uncle, a main parent, the clock or the proof-of-work
//! engine). The main header tree is reached through [`MainView`], so a full node, a light client and a test each
//! give their own.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ltr_consensus::pow::{
    PowError, PowHasher, U256, U512, hash_meets_target, target_from_compact, widen,
};
use ltr_crypto::{Hash256, merkle_root};
use ltr_primitives::{Block, BlockHash, BlockHeader, Encode, Transaction};

use crate::ShareId;
use crate::coinbase;
use crate::params::{ChainParams, MAX_TXS};
use crate::share::{Form, PayoutLock, Share, ShareData, item_commits_to, witness_item};
use crate::split::{self, SplitError, SplitInput, Window, k_eff, share_credits};
use crate::target::{self, Ancestry, TargetError};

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
    /// The time is not after the main parent's median time past ([BLK-7]).
    #[error("time {time} is not after the main parent's median time past {mtp}")]
    TimeBeforeMainMtp {
        /// The header's time.
        time: u64,
        /// The main parent's median time past.
        mtp: u64,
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
    /// A target or a height ASERT cannot take.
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
    /// A full share whose branches are not `ceil(log2 n)` long or whose wtxids do not make `witness_root`.
    #[error("full form")]
    FullForm,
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
    /// Whether it is now the best share.
    pub best: bool,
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
    /// `skip[i]` is the ancestor at `height − 2^i` (the chain id at height 0).
    skip: Vec<ShareId>,
}

/// A window and the number of its main-line shares that are blocks.
#[derive(Debug, Clone, Default)]
struct WindowState {
    window: Window,
    blocks: u64,
}

/// How many windows the store keeps computed.
const WINDOW_CACHE: usize = 256;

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
    seq: u64,
    windows: HashMap<ShareId, Arc<WindowState>>,
    window_order: VecDeque<ShareId>,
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
        Self {
            params,
            chain_id,
            entries: HashMap::new(),
            invalid_headers: RecentIds::default(),
            invalid_work: RecentIds::default(),
            best: chain_id,
            best_work: U512::ZERO,
            seq: 0,
            windows: HashMap::new(),
            window_order: VecDeque::new(),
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

    fn remember_window(&mut self, id: ShareId, ws: Arc<WindowState>) {
        if self.windows.insert(id, ws).is_none() {
            self.window_order.push_back(id);
            if self.window_order.len() > WINDOW_CACHE
                && let Some(old) = self.window_order.pop_front()
            {
                self.windows.remove(&old);
            }
        }
    }

    /// The window of a stored share: its main line from height `max(1, h − window + 1)` to `h`, each share with
    /// the uncles it names (§6.1). Kept incrementally from the parent's when that is at hand.
    fn window_state(&mut self, id: &ShareId) -> Result<Arc<WindowState>, SplitError> {
        if let Some(ws) = self.windows.get(id) {
            return Ok(Arc::clone(ws));
        }
        let e = self.entries.get(id).ok_or(SplitError::Underflow)?;
        let w = u64::from(self.params.window);
        let parent_ws = if e.parent == self.chain_id {
            Some(Arc::new(WindowState::default()))
        } else {
            self.windows.get(&e.parent).cloned()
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
            let mut ws = WindowState::default();
            let lowest = e.height.saturating_sub(w.saturating_sub(1)).max(1);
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
            ws
        };
        let ws = Arc::new(ws);
        self.remember_window(*id, Arc::clone(&ws));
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
        Some(k_eff(self.params.k, ws.blocks, p.mh, mh_o))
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
        let keff = self.k_eff_after(parent).ok_or(SplitError::Underflow)?;
        let ws = if *parent == self.chain_id {
            None
        } else {
            Some(self.window_state(parent)?)
        };
        let chain_id = self.chain_id;
        split::split(&SplitInput {
            chain_id: &chain_id,
            parent,
            window: ws.as_ref().map(|w| &w.window),
            finder,
            finder_weight,
            value,
            k_eff: keff,
            pot_floor: self.params.pot_floor,
        })
    }

    /// The `share_bits` a child of `parent` must carry under a header with `header_bits` (§5.3).
    pub fn share_bits_after(&self, parent: &ShareId, header_bits: u32) -> Result<u32, Invalid> {
        let ancestry = if *parent == self.chain_id {
            None
        } else {
            let p = self.entries.get(parent).ok_or(Invalid::Height)?;
            let anchor = self
                .ancestor(parent, 1)
                .and_then(|a| self.entries.get(&a))
                .ok_or(Invalid::Height)?;
            Some(Ancestry {
                anchor_time: anchor.share.header.time,
                parent_height: p.height,
                parent_time: p.time,
            })
        };
        Ok(target::share_bits(&self.params, ancestry, header_bits)?)
    }

    /// The median of the times of `parent` and its up to 10 ancestors of height 1 or more (§5.6); `None` for the
    /// genesis (the first share has no lower bound).
    pub fn median_time_after(&self, parent: &ShareId) -> Option<u64> {
        let mut times = Vec::with_capacity(11);
        let mut cur = *parent;
        while times.len() < 11 {
            let Some(e) = self.entries.get(&cur) else {
                break;
            };
            times.push(e.time);
            cur = e.parent;
        }
        if times.is_empty() {
            return None;
        }
        // Oldest first, as [BLK-7]'s median: element n / 2 of the sorted values.
        times.reverse();
        Some(ltr_consensus::validation::median_time_past(&times))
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

    /// Build the share and the block a miner hashes for `t` (unmined: nonce 0, the full form). The split, the
    /// targets and the commitment follow from the chain.
    pub fn build(&mut self, t: &Template) -> Result<(Share, Block), Invalid> {
        let share_bits = self.share_bits_after(&t.parent, t.main.child_bits)?;
        let height = self.height_of(&t.parent).ok_or(Invalid::Height)? + 1;
        let data = ShareData {
            parent: t.parent,
            height,
            uncles: t.uncles.clone(),
            payout: t.payout,
            coinbase_value: t.coinbase_value,
            share_bits,
        };
        let w_s = target::weight(share_bits)?;
        let outs = self.payouts(&t.parent, t.payout, w_s, t.coinbase_value)?;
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
            form: Form::Full(wtxids.get(1..).unwrap_or_default().to_vec()),
        };
        Ok((share, Block { header, txs }))
    }

    /// Validate `share` in the order of §7.1 and store it if it is valid. `now` is the node's adjusted clock.
    #[allow(clippy::too_many_lines)] // the checks of §7.1, in their order, in one place
    pub fn accept(
        &mut self,
        share: Share,
        main: &dyn MainView,
        pow: &dyn PowHasher,
        now: u64,
    ) -> Result<Accepted, Rejection> {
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
        let header_invalid = |reason: Invalid| Rejection::Invalid {
            reason,
            remembered: true,
        };
        if share.header.bits != mp.child_bits {
            self.invalid_headers.insert(id);
            return Err(header_invalid(Invalid::MainBits {
                expected: mp.child_bits,
                found: share.header.bits,
            }));
        }
        if share.header.time <= mp.mtp {
            self.invalid_headers.insert(id);
            return Err(header_invalid(Invalid::TimeBeforeMainMtp {
                time: share.header.time,
                mtp: mp.mtp,
            }));
        }
        let mh = mp
            .height
            .checked_add(1)
            .ok_or_else(|| invalid(Invalid::Height))?;
        let expected = self
            .share_bits_after(&d.parent, share.header.bits)
            .map_err(invalid)?;
        if d.share_bits != expected {
            return Err(invalid(Invalid::ShareBits {
                expected,
                found: d.share_bits,
            }));
        }
        if let Some(median) = self.median_time_after(&d.parent)
            && share.header.time <= median
        {
            return Err(invalid(Invalid::TimeTooOld {
                time: share.header.time,
                median,
            }));
        }
        if h >= 2 {
            let parent_mh = self.entries.get(&d.parent).map_or(0, |p| p.mh);
            if u64::from(mh) + u64::from(self.params.main_parent_depth) < u64::from(parent_mh) {
                return Err(invalid(Invalid::MainParentTooOld { mh, parent_mh }));
            }
        }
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
        let outs = self
            .payouts(&d.parent, d.payout, weight, d.coinbase_value)
            .map_err(|e| invalid(e.into()))?;
        if !item_commits_to(&share.cb_witness, &self.chain_id, d) {
            return Err(invalid(Invalid::WitnessItem));
        }
        let cb = coinbase::build(&outs, &share.cb_witness, mh);
        let wtxid = cb.wtxid().0;
        if coinbase::fold(&cb.txid().0, &share.txid_branch) != share.header.merkle_root {
            return Err(invalid(Invalid::MerkleRoot));
        }
        if coinbase::fold(&wtxid, &share.wtxid_branch) != share.header.witness_root {
            return Err(invalid(Invalid::WitnessRoot));
        }
        if let Form::Full(wtxids) = &share.form {
            let n = wtxids.len() + 1;
            let mut leaves = Vec::with_capacity(n);
            leaves.push(wtxid);
            leaves.extend_from_slice(wtxids);
            if n > MAX_TXS
                || share.wtxid_branch.len() != coinbase::branch_len(n)
                || merkle_root(&leaves) != Some(share.header.witness_root)
            {
                return Err(invalid(Invalid::FullForm));
            }
        }
        // Step 7: the proof of work (budgets are Stage 2's). From here a failure is the header's own.
        let share_target = target_from_compact(d.share_bits)
            .map_err(|_| invalid(Invalid::Target(TargetError::Bits(d.share_bits))))?;
        let bytes = share.header.to_bytes();
        let fast = pow
            .hash(&mp.child_seed, &bytes)
            .map_err(|e| Rejection::Wait(Wait::Pow(e)))?;
        let hash = if hash_meets_target(&fast, share_target) {
            fast
        } else {
            let reference = pow
                .hash_reference(&mp.child_seed, &bytes)
                .map_err(|e| Rejection::Wait(Wait::Pow(e)))?;
            if reference != fast {
                pow.report_mismatch(&mp.child_seed, &bytes);
            }
            if !hash_meets_target(&reference, share_target) {
                self.invalid_work.insert(id);
                return Err(header_invalid(Invalid::Pow));
            }
            reference
        };
        // Step 8: a block too.
        let is_block =
            target_from_compact(share.header.bits).is_ok_and(|t| hash_meets_target(&hash, t));
        // Store it.
        let parent = d.parent;
        let payout = d.payout;
        let uncle_work = uncle_info
            .iter()
            .fold(U512::ZERO, |a, (_, w)| a.saturating_add(widen(*w)));
        let parent_work = self.cumulative_work(&parent).unwrap_or(U512::ZERO);
        let cum_work = parent_work
            .saturating_add(widen(weight))
            .saturating_add(uncle_work);
        let credits = share_credits(payout, weight, &uncle_info, self.params.penalty_divisor);
        let mut skip = vec![parent];
        while let Some(prev) = skip.last().copied() {
            let i = skip.len() - 1;
            let Some(next) = self.entries.get(&prev).and_then(|e| e.skip.get(i)).copied() else {
                break;
            };
            skip.push(next);
        }
        self.seq += 1;
        let entry = Entry {
            height: h,
            parent,
            time: share.header.time,
            mh,
            weight,
            cum_work,
            is_block,
            seq: self.seq,
            credits,
            skip,
            share,
        };
        self.entries.insert(id, entry);
        // §5.5: the most cumulative work; among equals, the one received first (the current best stays).
        let best = cum_work > self.best_work;
        if best {
            self.best = id;
            self.best_work = cum_work;
        }
        Ok(Accepted { id, is_block, best })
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
