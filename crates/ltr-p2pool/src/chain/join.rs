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
//! What costs nothing is checked first, as each share comes. Then every proof of work is computed, in an order the peer
//! cannot foresee: with a part `f` of them forged, the first one is met after `1 / f` hashes on average. Then come the
//! blocks of the shares that are main blocks, and the coinbases.

use std::collections::HashMap;

use ltr_consensus::params;
use ltr_consensus::pow::{PowHasher, U512, hash_meets_target, target_from_compact, widen};
use ltr_p2p::util::Rng;
use ltr_primitives::{Block, BlockHash, Network};

use super::{
    BlockFault, Entry, Invalid, MainParent, ShareChain, check_main, check_share_block, meets,
};
use crate::ShareId;
use crate::share::{Share, item_commits_to};
use crate::split::share_credits;
use crate::target;

/// Why a loaded chain is no use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Not the next share of the chain, or more shares than anybody keeps. An honest peer whose best share has changed
    /// meanwhile can do that.
    Order,
    /// A share beyond this node's clock: the chain ends before it.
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

#[derive(Debug)]
pub(crate) struct Loader {
    chain: ShareChain,
    /// The main parents of its shares, apart from the node's own memory of them.
    main: HashMap<BlockHash, MainParent>,
    /// The height it begins at (0: nothing has come), and its last share.
    first: u64,
    tip: ShareId,
    /// Uncles the next share must name.
    uncles: Vec<ShareId>,
    /// Uncles that name shares which did not come: nothing can be built on them.
    partial: Vec<ShareId>,
    /// The shares whose proof of work, or whose coinbase, is still to be checked.
    left: Vec<ShareId>,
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
            uncles: Vec::new(),
            partial: Vec::new(),
            left: Vec::new(),
        }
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

    /// More shares than this no peer keeps: three windows, an uncle for every share in them, and what is found meanwhile.
    /// A chain has that many uncles only if half of the pool's rate makes nothing else.
    fn most(&self) -> usize {
        let kept = usize::try_from(super::kept(&self.chain.params)).unwrap_or(usize::MAX);
        kept.saturating_mul(2).saturating_add(1_024)
    }

    /// Take the next share, in the order of §8.2: each after the uncles it names. Its main parent is known
    /// ([`Loader::knows_main`]). Everything about it that costs no proof of work and needs no window is checked.
    pub(crate) fn admit(&mut self, share: Share, now: u64) -> Result<(), Fault> {
        let id = share.id();
        let Some(main) = self.main.get(&share.header.prev_hash).copied() else {
            return Err(Fault::Order);
        };
        let d = &share.data;
        let h = d.height;
        let start = self.first == 0;
        let first = if start { h } else { self.first };
        if self.chain.entries.contains_key(&id) || self.chain.entries.len() >= self.most() {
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
        if share.header.time > limit {
            return Err(Fault::Early);
        }
        let mh = self
            .check_header(&share, &main, first)
            .map_err(Fault::Invalid)?;
        let weight =
            target::weight(d.share_bits).map_err(|e| Fault::Invalid(Invalid::Target(e)))?;
        let (uncles, whole) = self.uncles_of(&share, first, next)?;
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
            is_block: false,
            seq: 0,
            credits: share_credits(d.payout, weight, &uncles, self.chain.params.penalty_divisor),
            late: false,
            skip: Vec::new(),
            share,
        };
        self.chain.insert(id, entry);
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
        let (d, header) = (&share.data, &share.header);
        if !item_commits_to(&share.cb_witness, &self.chain.chain_id, d) {
            return Err(Invalid::WitnessItem);
        }
        let mh = main.height.checked_add(1).ok_or(Invalid::Height)?;
        check_main(share, main)?;
        if d.height == first && first > 1 {
            // Its parent is gone, and what follows from it.
            return if d.anchor_time <= header.time {
                Ok(mh)
            } else {
                Err(Invalid::AnchorTime {
                    expected: header.time,
                    found: d.anchor_time,
                })
            };
        }
        self.chain.check_schedule(share)?;
        // The median is of eleven shares, or of all there are.
        if first == 1 || d.height >= first + 11 {
            self.chain.check_median(share)?;
        }
        self.chain.check_depth(share, mh)?;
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

    /// Nothing more comes: drop what only led in, and put the rest in an order of `rng`'s for [`Loader::prove`]. False
    /// if there is too little to compare.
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
        for i in (1..self.left.len()).rev() {
            self.left.swap(i, rng.below(i + 1));
        }
        self.chain.can_go_on()
    }

    /// Compute the next proof of work; with it, how many hashes by the reference path that took.
    pub(crate) fn prove(&mut self, pow: &dyn PowHasher) -> (Step, u64) {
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
        let (met, slow) = meets(pow, &main.child_seed, &header.to_bytes(), target);
        let step = match met {
            Ok(Some(hash)) => {
                e.is_block =
                    target_from_compact(header.bits).is_ok_and(|t| hash_meets_target(&hash, t));
                Step::Done
            }
            Ok(None) => Step::Failed(Invalid::Pow),
            Err(_) => {
                self.left.push(id);
                Step::Later
            }
        };
        (step, slow)
    }

    /// The lowest height whose shares can be checked in full.
    fn checked_from(&self) -> u64 {
        self.chain.checked_from()
    }

    /// The shares that are main blocks, among those checked in full: their blocks must be there and valid (§7.3).
    pub(crate) fn blocks(&self) -> Vec<ShareId> {
        let from = self.checked_from();
        let mut out: Vec<(u64, ShareId)> = self
            .chain
            .entries
            .iter()
            .filter(|(_, e)| e.is_block && e.height >= from)
            .map(|(id, e)| (e.seq, *id))
            .collect();
        out.sort_unstable_by_key(|(seq, _)| *seq);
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
mod tests {
    use super::*;
    use crate::params::ChainParams;

    #[test]
    fn a_chain_whose_every_share_names_an_uncle_can_be_loaded() {
        let main = params(Network::Main).genesis_hash;
        let params = ChainParams::testnet();
        let kept = usize::try_from(super::super::kept(&params)).unwrap_or(0);
        let loader = Loader::new(&ShareChain::new(params, &main));
        assert!(kept > 12_960 && loader.most() >= 2 * kept);
    }
}
