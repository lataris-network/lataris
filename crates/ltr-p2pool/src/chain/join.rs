//! Another share chain, loaded from one peer beside the node's own (§5.5): for a node that joins, or whose chain parts
//! from the peers' below what it keeps.
//!
//! Nobody keeps the beginning of a long chain, so what can be checked grows with the height:
//!
//! - The first few shares only lead in: their uncles are not there, so their credits are not known. They are dropped.
//! - The next window shows weights and payout locks. Whether its data is what its headers were hashed for cannot be
//!   told, since the coinbase that ties them together pays the window before, which nobody has. It is there to rebuild
//!   the coinbases of the shares after it, and it counts for nothing.
//! - The two windows after it are checked in full, and they alone are compared ([`crate::fork`]).
//!
//! What costs nothing is checked first, as each share comes. Then a few coinbases, chosen where the peer cannot foresee it:
//! headers that were hashed for something else, as those of the main chain or of the pool itself under other data, are
//! found out here, before any hash. Then every proof of work is computed, again in an order the peer cannot foresee: with a
//! part `f` of them forged, the first one is met after `1 / f` hashes on average. Then come the blocks of the shares that
//! are main blocks, and all the coinbases.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use ltr_consensus::params;
use ltr_consensus::pow::{PowHasher, U512, hash_meets_target, target_from_compact, widen};
use ltr_crypto::Hash256;
use ltr_p2p::powbudget::REFERENCE_EXTRA;
use ltr_p2p::util::Rng;
use ltr_primitives::{Block, BlockHash, Network};

use super::{
    BlockFault, Entry, Invalid, Known, MainParent, ShareChain, check_main, check_oldest,
    check_share_block, check_value, meets,
};
use crate::ShareId;
use crate::params::ChainParams;
use crate::share::{Share, item_commits_to};
use crate::split::share_credits;
use crate::target;

/// So many coinbases are rebuilt before the first hash. With a part `f` of them wrong a chain gets past them with a
/// chance of `(1 - f)^16`, however long it is, and 3 % at a fifth: where every share names four uncles, that is the part of
/// the shares on the line itself. One wrong payout lock or weight in a window makes every coinbase after it wrong.
const SAMPLE: usize = 16;

/// The bytes of a share with four uncles in a block with no other transactions, and some more.
const USUAL_SHARE: usize = 500;

/// More shares than this no peer keeps: every share of the heights kept with all the uncles it can name, and what is found
/// meanwhile. How many uncles a chain has is not the pool's choice alone: one costs the work of its own target, and on a
/// main parent whose time is ahead that is little (§9). So a chain with all of them is the pool's as well.
fn most_shares(params: &ChainParams) -> usize {
    usize::try_from(super::kept(params))
        .unwrap_or(usize::MAX)
        .saturating_mul(1 + usize::from(params.max_uncles))
        .saturating_add(1_024)
}

/// So many shares under each RandomX key are proved before the rest of any: of a chain with one share in twenty forged,
/// wherever they are, they find one with 24 chances in 25.
const FIRST_OF_A_KEY: usize = 64;

/// The order in which shuffled shares are proved, the first one last: one key after the other, since a key's cache takes
/// as long to make as some hundred hashes and there is room for one or two (§8.6).
fn by_key(shuffled: impl Iterator<Item = (Option<BlockHash>, ShareId)>) -> Vec<ShareId> {
    let mut keys: Vec<(Option<BlockHash>, Vec<ShareId>)> = Vec::new();
    for (key, id) in shuffled {
        match keys.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => ids.push(id),
            None => keys.push((key, vec![id])),
        }
    }
    let samples = keys
        .iter()
        .flat_map(|(_, ids)| ids.iter().take(FIRST_OF_A_KEY));
    // The key of the last sample goes on.
    let rest = keys.iter().rev();
    let rest = rest.flat_map(|(_, ids)| ids.iter().skip(FIRST_OF_A_KEY));
    rest.chain(samples).copied().collect()
}

/// Why a loaded chain is no use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Not the next share of the chain, or more shares than anybody keeps. An honest peer whose best share has changed
    /// meanwhile can do that.
    Order,
    /// A share beyond this node's clock, or the first one's schedule or height is: the chain ends before it. That may be the
    /// fault of this node's clock, so nothing is held against anybody.
    Early,
    /// No honest peer has this share.
    Invalid(Invalid),
}

/// What became of the next piece of work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// It holds; there may be more.
    Done,
    /// There is no more.
    End,
    /// The proof-of-work engine cannot hash now.
    Later,
    Failed(Invalid),
}

/// The proof-of-work hashes of the shares of loaded chains, for longer than the chains: a header has one hash, whoever
/// shows it again and whatever data is under it. A whole chain's worth of the newest stays, and twice that at most.
#[derive(Debug)]
pub(crate) struct Hashes {
    /// So many are new before they take the place of the old ones.
    most: usize,
    new: HashMap<ShareId, Hash256>,
    old: HashMap<ShareId, Hash256>,
}

impl Hashes {
    /// Room for as many shares as a chain with these parameters can have.
    pub(crate) fn new(params: &ChainParams) -> Self {
        Self {
            most: most_shares(params),
            new: HashMap::new(),
            old: HashMap::new(),
        }
    }

    fn get(&self, id: &ShareId) -> Option<&Hash256> {
        self.new.get(id).or_else(|| self.old.get(id))
    }

    fn insert(&mut self, id: ShareId, hash: Hash256) {
        if self.new.len() >= self.most {
            self.old = std::mem::take(&mut self.new);
        }
        self.new.insert(id, hash);
    }

    pub(crate) fn clear(&mut self) {
        self.new = HashMap::new();
        self.old = HashMap::new();
    }
}

#[derive(Debug)]
pub(crate) struct Loader {
    chain: ShareChain,
    /// The main parents of its shares, apart from the node's own memory of them.
    main: HashMap<BlockHash, MainParent>,
    /// The height it begins at (0: nothing has come), and its last share.
    first: u64,
    tip: ShareId,
    /// The bytes of all shares that came.
    size: usize,
    /// Uncles the next share must name.
    uncles: Vec<ShareId>,
    /// Uncles that name shares which did not come: nothing can be built on them.
    partial: Vec<ShareId>,
    /// The shares whose proof of work this node has computed before, and those of them whose block it has seen.
    proved: HashSet<ShareId>,
    seen: HashSet<ShareId>,
    /// The shares whose proof of work, or whose coinbase, is still to be checked.
    left: Vec<ShareId>,
    /// Those whose coinbase is to be checked before any proof of work.
    sample: Vec<ShareId>,
}

impl Loader {
    /// To load a chain of the same share chain parameters as `own`.
    pub(crate) fn new(own: &ShareChain) -> Self {
        let chain = own.empty();
        Self {
            tip: *chain.chain_id(),
            chain,
            main: HashMap::new(),
            first: 0,
            size: 0,
            uncles: Vec::new(),
            partial: Vec::new(),
            proved: HashSet::new(),
            seen: HashSet::new(),
            left: Vec::new(),
            sample: Vec::new(),
        }
    }

    /// The bytes of all shares that came.
    pub(crate) const fn size(&self) -> usize {
        self.size
    }

    /// The chain as loaded so far.
    pub(crate) const fn chain(&self) -> &ShareChain {
        &self.chain
    }

    /// For the next `getshares`: what comes after its last share.
    pub(crate) fn locator(&self) -> Vec<ShareId> {
        let mut out = vec![self.tip];
        if self.first > 0 {
            out.push(*self.chain.chain_id());
        }
        out
    }

    pub(crate) fn knows_main(&self, id: &BlockHash) -> bool {
        self.main.contains_key(id)
    }

    pub(crate) fn learn_main(&mut self, id: BlockHash, main: MainParent) {
        self.main.insert(id, main);
    }

    /// Another connection goes on after its last share, whose uncles come again before the next one.
    pub(crate) fn go_on(&mut self) {
        for id in self.uncles.drain(..) {
            self.partial.retain(|p| *p != id);
            self.chain.entries.remove(&id);
        }
    }

    /// Whether it has more bytes than as many shares as there can be usually have. A chain of larger ones than that is
    /// loaded from a peer this node chose, and from no other.
    pub(crate) fn is_oversized(&self) -> bool {
        self.size > most_shares(&self.chain.params).saturating_mul(USUAL_SHARE)
    }

    /// Take the next share, in the order of §8.2: each after the uncles it names. Its main parent is known
    /// ([`Loader::knows_main`]). Everything about it that costs no proof of work and needs no window is checked, and `known`
    /// is what the node's own chain knows of it.
    pub(crate) fn admit(&mut self, share: Share, known: Known, now: u64) -> Result<(), Fault> {
        let id = share.id();
        let Some(main) = self.main.get(&share.header.prev_hash).copied() else {
            return Err(Fault::Order);
        };
        let d = &share.data;
        let h = d.height;
        let start = self.first == 0;
        let first = if start { h } else { self.first };
        if self.chain.entries.contains_key(&id)
            || self.chain.entries.len() >= most_shares(&self.chain.params)
        {
            return Err(Fault::Order);
        }
        if h == 0 || (h == 1) != (d.parent == self.chain.chain_id) {
            return Err(Fault::Invalid(Invalid::Parent));
        }
        let attached = h > first || first == 1;
        if !(start || attached && self.chain.height(&d.parent) == Some(h - 1)) {
            return Err(Fault::Order);
        }
        // Either the next share of the line, which names the uncles that came before it, or one of the next's.
        let next = start || d.parent == self.tip;
        if next && !self.uncles.iter().all(|u| d.uncles.contains(u))
            || !next && self.uncles.len() >= usize::from(self.chain.params.max_uncles)
        {
            return Err(Fault::Order);
        }
        let limit = now.saturating_add(u64::from(self.chain.params.future_limit));
        // No share follows from the first one's own time, but the schedule of all of them follows from the latest time it
        // carries: were that far ahead, the clock would stand still, and the target become harder with every share.
        if share.header.time > limit || start && d.latest_time > limit {
            return Err(Fault::Early);
        }
        // Nothing shows whether the first one's height is true, and nothing depends on it but that there is a next one. So
        // it is one that a chain can have reached with a share a second since the year 1970. A limit that stood still would
        // be reached by a chain that begins just below it, and nobody could join that any more. This one runs away from
        // every chain but for a while (§8.6), and until then it is too early.
        if start && h > limit {
            return Err(Fault::Early);
        }
        let mh = self
            .check_header(&share, &main, first)
            .map_err(Fault::Invalid)?;
        let weight =
            target::weight(d.share_bits).map_err(|e| Fault::Invalid(Invalid::Target(e)))?;
        let (uncles, whole) = self.uncles_of(&share, first, next)?;
        let size = share.encoded_len();
        let uncle_work = uncles
            .iter()
            .fold(U512::ZERO, |a, (_, w)| a.saturating_add(widen(*w)));
        let entry = Entry {
            height: h,
            parent: d.parent,
            time: share.header.time,
            mh,
            weight,
            cum_work: self
                .chain
                .cumulative_work(&d.parent)
                .unwrap_or(U512::ZERO)
                .saturating_add(widen(weight))
                .saturating_add(uncle_work),
            is_block: matches!(known, Known::Proved { is_block: true, .. }),
            seq: 0,
            credits: share_credits(d.payout, weight, &uncles, self.chain.params.penalty_divisor),
            late: false,
            skip: Vec::new(),
            share,
        };
        self.chain.insert(id, entry);
        self.size = self.size.saturating_add(size);
        if let Known::Proved { checked, .. } = known {
            self.proved.insert(id);
            if checked {
                self.seen.insert(id);
            }
        }
        self.first = first;
        if next {
            self.tip = id;
            self.uncles.clear();
        } else {
            self.uncles.push(id);
            if !whole {
                self.partial.push(id);
            }
        }
        Ok(())
    }

    /// Its commitment and the rules of §7.1's step 4, as far as the shares before it are there; its `mh`.
    fn check_header(&self, share: &Share, main: &MainParent, first: u64) -> Result<u32, Invalid> {
        let d = &share.data;
        if !item_commits_to(&share.cb_witness, &self.chain.chain_id, d) {
            return Err(Invalid::WitnessItem);
        }
        let mh = main.height.checked_add(1).ok_or(Invalid::Height)?;
        check_main(share, main)?;
        check_value(d.coinbase_value, main)?;
        if d.height == first && first > 1 {
            check_oldest(&self.chain.params, share)?;
            return Ok(mh);
        }
        self.chain.check_schedule(share)?;
        // The median is of so many shares, or of all there are.
        let of = u64::from(self.chain.params.median_shares);
        if first == 1 || d.height >= first + of {
            self.chain.check_median(share)?;
        }
        self.chain.check_depth(&d.parent, mh)?;
        Ok(mh)
    }

    /// The payout locks and weights of the uncles it names, and whether all of them are there.
    #[allow(clippy::type_complexity)]
    fn uncles_of(
        &self,
        share: &Share,
        first: u64,
        next: bool,
    ) -> Result<(Vec<(crate::PayoutLock, ltr_consensus::pow::U256)>, bool), Fault> {
        let d = &share.data;
        let depth = u64::from(self.chain.params.uncle_depth);
        // The first shares' uncles hang on shares that did not come.
        let complete = first == 1 || d.height > first + depth;
        let mut out = Vec::with_capacity(d.uncles.len());
        for id in &d.uncles {
            match self.chain.entries.get(id) {
                Some(u) => {
                    if complete {
                        self.chain
                            .uncle_check(&d.parent, d.height, id, u)
                            .map_err(Fault::Invalid)?;
                    }
                    out.push((u.share.data.payout, u.weight));
                }
                None if next && complete => return Err(Fault::Order),
                None => {}
            }
        }
        let whole = out.len() == d.uncles.len();
        Ok((out, whole))
    }

    /// Nothing more comes: drop what only led in, and put the rest in an order of `rng`'s for [`Loader::prove`], with a
    /// few of them for [`Loader::check_early`]. False if there is too little to compare.
    pub(crate) fn end(&mut self, rng: &mut Rng) -> bool {
        for id in self.uncles.drain(..).chain(self.partial.drain(..)) {
            self.chain.entries.remove(&id);
        }
        if self.first == 0 {
            return false;
        }
        if self.first > 1 {
            let base = self.first + u64::from(self.chain.params.uncle_depth) + 1;
            self.chain.base = base;
            self.chain.entries.retain(|_, e| e.height >= base);
        }
        let Some(work) = self.chain.entries.get(&self.tip).map(|e| e.cum_work) else {
            return false;
        };
        (self.chain.best, self.chain.best_work) = (self.tip, work);
        self.left = self.chain.in_order();
        self.left.retain(|id| !self.proved.contains(id));
        for i in (1..self.left.len()).rev() {
            self.left.swap(i, rng.below(i + 1));
        }
        // Among all whose window is there, but for those this node has checked in full.
        let from = self.checked_from();
        let entries = self.chain.entries.iter();
        self.sample = entries
            .filter(|(id, e)| e.height >= from && !self.seen.contains(*id))
            .map(|(id, _)| *id)
            .collect();
        // The order of a map is not the same in every run, and that of `rng` is.
        self.sample.sort_unstable();
        let n = self.sample.len();
        for i in 0..n.min(SAMPLE) {
            self.sample.swap(i, i + rng.below(n - i));
        }
        self.sample.truncate(SAMPLE);
        let left = std::mem::take(&mut self.left);
        self.left = by_key(left.into_iter().map(|id| (self.key(&id), id)));
        self.chain.can_go_on()
    }

    /// Rebuild the next coinbase of a few, before any proof of work is computed: `K_eff` may be any it can be.
    pub(crate) fn check_early(&mut self) -> Step {
        match self.sample.pop() {
            None => Step::End,
            Some(id) => match self.chain.check_coinbase_early(&id) {
                Ok(()) => Step::Done,
                Err(e) => Step::Failed(e),
            },
        }
    }

    /// The RandomX key of one of its shares.
    fn key(&self, id: &ShareId) -> Option<BlockHash> {
        let share = &self.chain.entries.get(id)?.share;
        Some(self.main.get(&share.header.prev_hash)?.child_seed)
    }

    /// The key under which the next proof of work is computed.
    pub(crate) fn next_key(&self) -> Option<BlockHash> {
        self.key(self.left.last()?)
    }

    /// Check the next proof of work, computing the hash unless `hashes` has it; with the outcome, how many hashes that
    /// took, one by the reference path counted as what it costs.
    pub(crate) fn prove(&mut self, pow: &dyn PowHasher, hashes: &mut Hashes) -> (Step, u64) {
        let Some(id) = self.left.pop() else {
            return (Step::End, 0);
        };
        let Some(e) = self.chain.entries.get_mut(&id) else {
            return (Step::Done, 0);
        };
        let header = &e.share.header;
        let (Some(main), Ok(target)) = (
            self.main.get(&header.prev_hash),
            target_from_compact(e.share.data.share_bits),
        ) else {
            return (Step::Failed(Invalid::Pow), 0);
        };
        let is_block =
            |hash| target_from_compact(header.bits).is_ok_and(|t| hash_meets_target(hash, t));
        // Under a harder target than before it is computed again: the reference path has the last word.
        if let Some(hash) = hashes.get(&id).filter(|h| hash_meets_target(h, target)) {
            e.is_block = is_block(hash);
            return (Step::Done, 0);
        }
        let (met, slow) = meets(pow, &main.child_seed, &header.to_bytes(), target);
        let step = match met {
            Ok(Some(hash)) => {
                e.is_block = is_block(&hash);
                hashes.insert(id, hash);
                Step::Done
            }
            Ok(None) => Step::Failed(Invalid::Pow),
            Err(_) => {
                self.left.push(id);
                Step::Later
            }
        };
        (step, slow.saturating_mul(REFERENCE_EXTRA).saturating_add(1))
    }

    /// The lowest height whose shares can be checked in full.
    fn checked_from(&self) -> u64 {
        self.chain.checked_from()
    }

    /// The shares that are main blocks, among those checked in full, but for those whose block this node has seen: their
    /// blocks must be there and valid (§7.3). The oldest comes last, and is the first to be asked for: the main chain takes
    /// a block after its parent.
    pub(crate) fn blocks(&self) -> Vec<ShareId> {
        let from = self.checked_from();
        let mut out: Vec<(u64, ShareId)> = self
            .chain
            .entries
            .iter()
            .filter(|(id, e)| e.is_block && e.height >= from && !self.seen.contains(*id))
            .map(|(id, e)| (e.seq, *id))
            .collect();
        out.sort_unstable_by_key(|(seq, _)| Reverse(*seq));
        out.into_iter().map(|(_, id)| id).collect()
    }

    /// Whether `block` is the share `id`'s and valid by itself, as [`super::Proved::check_block`].
    pub(crate) fn check_block(
        &self,
        id: &ShareId,
        block: &Block,
        network: Network,
    ) -> Result<(), BlockFault> {
        let entry = self.chain.entries.get(id).ok_or(BlockFault::Another)?;
        let main = self.main.get(&entry.share.header.prev_hash);
        let mtp = main.ok_or(BlockFault::Another)?.mtp;
        check_share_block(&entry.share.header, entry.mh, mtp, block, params(network))
    }

    /// Go on to the coinbases, [`Loader::check`]. They need to know which shares are main blocks, so every proof of work
    /// comes before.
    pub(crate) fn begin_checks(&mut self) {
        let from = self.checked_from();
        self.left = self.chain.in_order();
        let entries = &self.chain.entries;
        self.left
            .retain(|id| entries.get(id).is_some_and(|e| e.height >= from));
        self.left.reverse();
    }

    /// Rebuild the next coinbase from the window before it (§7.1, step 6).
    pub(crate) fn check(&mut self) -> Step {
        let Some(id) = self.left.pop() else {
            return Step::End;
        };
        let Some((share, weight, mh)) = self
            .chain
            .entries
            .get(&id)
            .map(|e| (e.share.clone(), e.weight, e.mh))
        else {
            return Step::Done;
        };
        match self.chain.check_coinbase(&share, weight, mh) {
            Ok(()) => Step::Done,
            Err(e) => Step::Failed(e),
        }
    }

    /// The chain, to go on from as if it had always been this node's.
    pub(crate) fn finish(self) -> ShareChain {
        let mut chain = self.chain;
        chain.replaced = true;
        chain
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use ltr_consensus::params as main_params;
    use ltr_consensus::pow::PowError;
    use ltr_primitives::HEADER_SIZE;

    use super::*;
    use crate::chain::Template;
    use crate::share::{PayoutLock, ShareData, witness_item};
    use crate::target::Schedule;

    #[test]
    fn a_loaded_chain_can_have_every_uncle_there_can_be() {
        let mut params = ChainParams::testnet();
        // Three windows and five shares, each with four uncles, and 1,024 more.
        assert_eq!(most_shares(&params), 12_965 * 5 + 1_024);
        params.max_uncles = 2;
        assert_eq!(most_shares(&params), 12_965 * 3 + 1_024);
    }

    const MAIN: MainParent = MainParent {
        height: 9,
        mtp: 1_000,
        child_bits: 0x1D00_FFFF,
        child_seed: BlockHash::ZERO,
        child_subsidy: 0,
        after_start: true,
    };

    fn empty() -> ShareChain {
        let mut params = ChainParams::testnet();
        params.genesis_bits = 0x1E00_FFFF;
        ShareChain::new(params, &main_params(Network::Main).genesis_hash)
    }

    /// A share with a commitment that fits, and a coinbase and a proof of work that do not. `with` changes its data.
    fn share(payout: u8, with: impl FnOnce(&mut ShareData)) -> Share {
        let mut chain = empty();
        let template = Template {
            parent: chain.chain_id,
            main_parent: BlockHash::ZERO,
            main: MAIN,
            payout: PayoutLock::new(1, [payout; 32]).expect("a lock"),
            uncles: Vec::new(),
            time: 100_000,
            coinbase_value: 1,
            extranonce: Vec::new(),
            txs: Vec::new(),
        };
        let (mut share, _) = chain.build(&template).expect("a share");
        with(&mut share.data);
        share.cb_witness = witness_item(&chain.chain_id, &share.data, &[]).expect("a witness item");
        share
    }

    fn loader() -> Loader {
        let mut loader = Loader::new(&empty());
        loader.learn_main(BlockHash::ZERO, MAIN);
        loader
    }

    /// What a loader says to a chain that begins with a share at height 50 which carries this schedule and this target.
    fn begins_with(schedule: Schedule, share_bits: u32) -> Result<(), Fault> {
        begins_at(50, schedule, share_bits)
    }

    fn begins_at(height: u64, schedule: Schedule, share_bits: u32) -> Result<(), Fault> {
        let share = share(1, |d| {
            d.parent = Hash256::from_bytes([7; 32]);
            d.height = height;
            d.behind = schedule.behind;
            d.latest_time = schedule.latest_time;
            d.share_bits = share_bits;
        });
        loader().admit(share, Known::Nothing, 100_000)
    }

    #[test]
    fn a_whole_chain_of_the_newest_hashes_is_remembered_and_twice_that_at_most() {
        let id = |i: usize| ltr_crypto::sha256(&i.to_le_bytes());
        let mut params = ChainParams::testnet();
        params.window = 100;
        let mut hashes = Hashes::new(&params);
        // Whatever uncles it names.
        let most = most_shares(&params);
        for i in 0..5 * most {
            hashes.insert(id(i), id(i + 1));
            assert!(hashes.new.len() + hashes.old.len() <= 2 * most);
            assert_eq!(
                hashes.get(&id(i.saturating_sub(most))),
                Some(&id(i.saturating_sub(most) + 1))
            );
        }
        assert_eq!(hashes.get(&id(0)), None);
    }

    /// Every header has the hash it says.
    struct Always(Hash256);

    impl PowHasher for Always {
        fn name(&self) -> &'static str {
            "test"
        }

        fn hash(&self, _: &BlockHash, _: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
            Ok(self.0)
        }
    }

    /// The same header can come again under data that asks for more work, and it is then that what is remembered of it is too
    /// little.
    #[test]
    fn a_remembered_hash_has_to_meet_the_target_that_the_share_claims_now() {
        let hash = |zeros: usize| {
            let mut h = [0xFF; 32];
            h[..zeros].fill(0);
            h[zeros] = 0x7F;
            Hash256::from_bytes(h)
        };
        // 0x1E00FFFF asks for three bytes of zeros and main's 0x1D00FFFF for four.
        for (zeros, step, blocks) in [
            (2, Step::Failed(Invalid::Pow), 0),
            (3, Step::Done, 0),
            (4, Step::Done, 1),
        ] {
            let share = share(1, |d| d.share_bits = 0x1E00_FFFF);
            let id = share.id();
            let mut loader = loader();
            assert_eq!(loader.admit(share, Known::Nothing, 100_000), Ok(()));
            assert!(loader.end(&mut Rng::from_seed(1)));
            let mut hashes = Hashes::new(&ChainParams::testnet());
            hashes.insert(id, hash(zeros));
            let (got, cost) = loader.prove(&Always(hash(0)), &mut hashes);
            assert_eq!((&got, cost > 0), (&step, zeros < 3), "{zeros} zeros");
            assert_eq!(loader.blocks().len(), blocks, "{zeros} zeros");
        }
    }

    #[test]
    fn a_chain_whose_schedule_is_ahead_of_the_clock_is_not_taken_and_not_invalid() {
        // On time; the clock says 100,000, and 60 s more is what a share's own time may say.
        let ahead = |latest_time| Schedule {
            behind: 0,
            latest_time,
        };
        assert_eq!(begins_with(ahead(100_060), 0x1E00_FFFF), Ok(()));
        for latest_time in [100_061, 100_000 + 10 * 31_536_000, u64::MAX] {
            assert_eq!(
                begins_with(ahead(latest_time), 0x1E00_FFFF),
                Err(Fault::Early)
            );
        }
    }

    /// The limit on the height moves with the clock, and is asked of the oldest share alone. A chain that began at it and
    /// grew faster than the clock goes on being taken whole.
    #[test]
    fn the_limit_on_the_height_is_for_the_oldest_share_alone() {
        let mut loader = loader();
        let mut parent = Hash256::from_bytes([7; 32]);
        for (i, height) in (100_060..100_070).enumerate() {
            let mut s = share(1, |d| {
                (d.parent, d.height) = (parent, height);
                d.behind = -10 * i32::try_from(i).expect("a small number");
                d.share_bits = target::share_bits(&empty().params, Some(d.behind), MAIN.child_bits)
                    .expect("a target");
            });
            s.header.nonce = height;
            s.cb_witness = witness_item(&empty().chain_id, &s.data, &[]).expect("a witness item");
            parent = s.id();
            assert_eq!(
                loader.admit(s, Known::Nothing, 100_000),
                Ok(()),
                "height {height}"
            );
        }
        // Were it the oldest, it would be too early.
        let late = Schedule {
            behind: 0,
            latest_time: 100_000,
        };
        assert_eq!(begins_at(100_061, late, 0x1E00_FFFF), Err(Fault::Early));
    }

    /// Its first shares are gone, so every share has to be asked, not only the first.
    #[test]
    fn a_loaded_chain_from_before_the_start_is_invalid_though_its_beginning_is_gone() {
        let mut loader = Loader::new(&empty());
        let before = MainParent {
            after_start: false,
            ..MAIN
        };
        loader.learn_main(BlockHash::ZERO, before);
        let share = share(1, |d| {
            d.parent = Hash256::from_bytes([7; 32]);
            (d.height, d.behind, d.latest_time) = (50, 0, 5_480);
        });
        assert_eq!(
            loader.admit(share, Known::Nothing, 100_000),
            Err(Fault::Invalid(Invalid::BeforeStart))
        );
    }

    /// As above: every share is asked, whether or not the one before it is there.
    #[test]
    fn a_loaded_share_that_claims_less_than_the_subsidy_is_invalid() {
        for (subsidy, taken) in [(1, true), (2, false)] {
            let mut loader = Loader::new(&empty());
            let main = MainParent {
                child_subsidy: subsidy,
                ..MAIN
            };
            loader.learn_main(BlockHash::ZERO, main);
            let share = share(1, |d| {
                d.parent = Hash256::from_bytes([7; 32]);
                (d.height, d.behind, d.latest_time) = (50, 0, 5_480);
            });
            let why = Fault::Invalid(Invalid::Value { least: 2, found: 1 });
            let answer = loader.admit(share, Known::Nothing, 100_000);
            assert_eq!(answer, if taken { Ok(()) } else { Err(why) });
        }
    }

    #[test]
    fn a_load_goes_on_over_another_connection_with_the_uncles_of_the_next_share() {
        let mut loader = loader();
        let mut admit = |s: &Share| loader.admit(s.clone(), Known::Nothing, 100_000);
        let child = |payout, parent: ShareId, height, uncles: Vec<ShareId>| {
            let mut s = share(payout, |d| {
                (d.parent, d.height, d.uncles) = (parent, height, uncles);
                // Every share says the same time, so each one is ten seconds further ahead.
                d.behind = -10 * i32::try_from(height - 50).expect("a small height");
                d.share_bits = target::share_bits(&empty().params, Some(d.behind), MAIN.child_bits)
                    .expect("a target");
            });
            s.header.nonce = height;
            s.cb_witness = witness_item(&empty().chain_id, &s.data, &[]).expect("a witness item");
            s
        };
        let first = child(1, Hash256::from_bytes([7; 32]), 50, vec![]);
        let second = child(1, first.id(), 51, vec![]);
        let uncle = child(2, first.id(), 51, vec![]);
        let third = child(1, second.id(), 52, vec![uncle.id()]);
        for s in [&first, &second, &uncle] {
            assert_eq!(admit(s), Ok(()));
        }
        // The answer to the new question begins after the second share, with the uncle.
        assert_eq!(admit(&uncle), Err(Fault::Order));
        loader.go_on();
        assert_eq!(loader.locator().first(), Some(&second.id()));
        for s in [&uncle, &third] {
            assert_eq!(loader.admit(s.clone(), Known::Nothing, 100_000), Ok(()));
        }
    }

    /// Its parent is gone, so what it says of the schedule is on trust, within the limits; and its target follows from that.
    #[test]
    fn the_first_share_of_a_loaded_chain_is_within_the_limits_of_the_schedule_and_has_the_target_that_follows()
     {
        let begins = |behind, share_bits| {
            let schedule = Schedule {
                behind,
                latest_time: 100_000,
            };
            begins_with(schedule, share_bits)
        };
        let no = |expected, found| Err(Fault::Invalid(Invalid::Behind { expected, found }));
        // On time it has the first share's target. One half-life later it is twice as easy.
        assert_eq!(begins(0, 0x1E00_FFFF), Ok(()));
        assert_eq!(begins(1_800, 0x1E01_FFFE), Ok(()));
        assert_eq!(
            begins(0, 0x1E01_FFFE),
            Err(Fault::Invalid(Invalid::ShareBits {
                expected: 0x1E00_FFFF,
                found: 0x1E01_FFFE
            }))
        );
        // Eight half-lives from the floor: a chain that is further behind than that would owe shares at the floor.
        assert_eq!(begins(14_400, 0x1F00_FFFF), Ok(()));
        assert_eq!(begins(14_401, 0x1F00_FFFF), no(14_400, 14_401));
        assert_eq!(begins(i32::MAX, 0x1F00_FFFF), no(14_400, i32::MAX));
        // Far ahead the schedule asks for more than main does, so the target is main's.
        assert_eq!(begins(-86_400, MAIN.child_bits), Ok(()));
        assert_eq!(begins(-86_401, MAIN.child_bits), no(-86_400, -86_401));
        assert_eq!(begins(i32::MIN, MAIN.child_bits), no(-86_400, i32::MIN));
    }

    /// The first share of all is ten seconds behind, itself the one that is due. Where the floor is the first target that is
    /// further than any other share can be.
    #[test]
    fn a_loaded_chain_from_the_very_first_share_on_is_not_measured_by_the_limits_of_the_others() {
        let params = ChainParams::testnet();
        assert_eq!(target::limits(&params), -86_400..=0);
        let own = ShareChain::new(params, &BlockHash::ZERO);
        let begins = |height, behind| {
            let mut s = share(1, |_| ());
            let d = &mut s.data;
            (d.height, d.behind, d.share_bits) = (height, behind, 0x1F00_FFFF);
            d.parent = own.chain_id;
            if height > 1 {
                d.parent = Hash256::from_bytes([7; 32]);
            }
            s.cb_witness = witness_item(&own.chain_id, &s.data, &[]).expect("a witness item");
            let mut loader = Loader::new(&own);
            loader.learn_main(BlockHash::ZERO, MAIN);
            loader.admit(s, Known::Nothing, 100_000)
        };
        let no = |expected, found| Err(Fault::Invalid(Invalid::Behind { expected, found }));
        assert_eq!(begins(1, 10), Ok(()));
        assert_eq!(begins(1, 0), no(10, 0));
        assert_eq!(begins(2, 10), no(0, 10));
        assert_eq!(begins(2, 0), Ok(()));
        assert_eq!(begins(12_345, 10), no(0, 10));
    }

    /// Nothing shows whether its height is true. One just below the largest number there is would end the chain for good.
    #[test]
    fn a_loaded_chain_that_begins_higher_than_a_share_a_second_reaches_is_too_early_and_not_invalid()
     {
        let on_time = Schedule {
            behind: 0,
            latest_time: 100_000,
        };
        for height in [2, 50, 100_000, 100_060] {
            assert_eq!(begins_at(height, on_time, 0x1E00_FFFF), Ok(()), "{height}");
        }
        for height in [100_061, u64::from(u32::MAX) + 1, u64::MAX - 1, u64::MAX] {
            let got = begins_at(height, on_time, 0x1E00_FFFF);
            assert_eq!(got, Err(Fault::Early), "{height}");
        }
    }

    /// A chain of 60 shares, every `wrong`th of which has another coinbase than its window gives (0: none).
    fn chain_of_60(wrong: usize) -> Vec<Share> {
        let mut loader = loader();
        (0..60)
            .map(|i| {
                let template = Template {
                    parent: loader.tip,
                    main_parent: BlockHash::ZERO,
                    main: MAIN,
                    payout: PayoutLock::new(1, [1; 32]).expect("a lock"),
                    uncles: Vec::new(),
                    time: 90_000 + 10 * i as u64,
                    coinbase_value: 1_000_000,
                    extranonce: Vec::new(),
                    txs: Vec::new(),
                };
                let (mut share, _) = loader.chain.build(&template).expect("a share");
                if wrong > 0 && i % wrong == 0 {
                    share.header.merkle_root = Hash256::ZERO;
                }
                assert_eq!(loader.admit(share.clone(), Known::Nothing, 100_000), Ok(()));
                share
            })
            .collect()
    }

    /// With one coinbase in five wrong, 98 of 100 chains are found out before a proof of work is computed; with a single
    /// question it would be 20.
    #[test]
    fn so_many_coinbases_are_rebuilt_first_that_a_fifth_of_wrong_ones_is_nearly_always_found() {
        let found = |wrong| {
            let shares = chain_of_60(wrong);
            let is_found = |seed: &u64| {
                let mut loader = loader();
                for s in &shares {
                    assert_eq!(loader.admit(s.clone(), Known::Nothing, 100_000), Ok(()));
                }
                assert!(loader.end(&mut Rng::from_seed(*seed)));
                loop {
                    match loader.check_early() {
                        Step::Done => {}
                        step => return step != Step::End,
                    }
                }
            };
            (0..100).filter(is_found).count()
        };
        assert_eq!(found(0), 0);
        let of_a_fifth = found(5);
        assert!(of_a_fifth >= 90, "{of_a_fifth} of 100");
    }
}
