//! RandomX keys for the header tree ([POW-2]): the key of a block is the id of its own ancestor at
//! [`ltr_consensus::Params::seed_height`], and the chain tells the proof-of-work engine which keys the active chain
//! needs next, so their caches stay.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use ltr_consensus::validation::check_pow;
use ltr_consensus::{ConsensusError, Params, pow};
use ltr_primitives::{BlockHash, BlockHeader};

use super::{Chainstate, HeaderWalker, PowCheck};
use crate::error::ChainError;
use crate::index::BlockEntry;

/// Most entries kept in [`SeedMemo`]: far more than the headers of one `headers` message, so a header chain being
/// extended always finds its parent's key.
const MEMO_CAP: usize = 8_192;

/// For recently seen entries: the seed height of their children and the key at it. A child of `P` has the same key
/// as `P` itself whenever the two seed heights are equal (the ancestor at that height is shared), so a chain being
/// extended finds each key in constant time, even far ahead of the active chain (headers first, [P2P-4]).
#[derive(Debug, Default)]
pub(crate) struct SeedMemo {
    keys: HashMap<BlockHash, (u32, BlockHash)>,
    order: VecDeque<BlockHash>,
}

impl SeedMemo {
    fn get(&self, hash: &BlockHash) -> Option<(u32, BlockHash)> {
        self.keys.get(hash).copied()
    }

    fn put(&mut self, hash: BlockHash, value: (u32, BlockHash)) {
        if self.keys.insert(hash, value).is_none() {
            self.order.push_back(hash);
            if self.order.len() > MEMO_CAP
                && let Some(old) = self.order.pop_front()
            {
                self.keys.remove(&old);
            }
        }
    }
}

/// The memo behind a lock, so the chainstate's `&self` methods can use it.
#[derive(Debug, Default)]
pub(crate) struct SeedCache(Mutex<SeedMemo>);

impl Chainstate {
    /// [POW-2]: the key of a block whose parent is `parent` (the id of the parent's ancestor at the child's seed
    /// height). `None` only if the index lacks an ancestor, which a stored header never does.
    pub fn seed_for_child(&self, parent: &BlockEntry) -> Option<BlockHash> {
        let height = parent.height.checked_add(1)?;
        let s = self.params.seed_height(height);
        if s == 0 {
            return Some(self.params.genesis_hash);
        }
        if self.is_active(&parent.hash) {
            return self.block_hash(s);
        }
        let mut memo = self.seeds.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((ps, key)) = memo.get(&parent.header.prev_hash)
            && ps == s
        {
            memo.put(parent.hash, (s, key));
            return Some(key);
        }
        // Walk down to the seed height, or to the active chain, which answers by height.
        let mut e = parent;
        while e.height > s {
            if self.is_active(&e.hash) {
                let key = self.block_hash(s)?;
                memo.put(parent.hash, (s, key));
                return Some(key);
            }
            e = self.index.get(&e.header.prev_hash)?;
        }
        let key = e.hash;
        memo.put(parent.hash, (s, key));
        Some(key)
    }

    /// [POW-1]–[POW-3] for a header whose parent is `parent`.
    pub(super) fn check_header_pow(
        &self,
        header: &BlockHeader,
        parent: &BlockEntry,
    ) -> Result<(), ConsensusError> {
        let seed = self
            .seed_for_child(parent)
            .ok_or(ConsensusError::PowUnavailable(pow::PowError::Unavailable(
                "an ancestor of the header is missing from the index",
            )))?;
        check_pow(header, &seed, self.params)
    }

    /// Tell the engine which keys this node's own chain needs: the key of the next block on the active tip and, once
    /// its block exists, the next epoch's; and the key of the next header on the best header, the frontier of
    /// headers-first sync, which runs ahead of the tip across epochs during initial sync.
    pub(super) fn pin_tip_keys(&mut self) {
        let tip = self.tip().clone();
        let mut keys = Vec::with_capacity(3);
        if let Some(k) = self.seed_for_child(&tip) {
            keys.push(k);
        }
        if let Some(h) = self.params.next_seed_height(tip.height)
            && let Some(k) = self.block_hash(h)
        {
            keys.push(k);
        }
        let best = self.best_header().clone();
        if best.hash != tip.hash
            && let Some(k) = self.seed_for_child(&best)
            && !keys.contains(&k)
        {
            keys.push(k);
        }
        if keys != self.pinned {
            if let Some(engine) = pow::engine() {
                engine.pin(&keys);
            }
            self.pinned = keys;
        }
    }

    /// The part of `headers` that can be checked now, for doing the proof of work before the
    /// chainstate's lock is taken ([`verify_pow_batch`]): how many of them to give to
    /// [`Chainstate::process_headers`] next, and those of them whose proof of work it will ask
    /// for, each with its key ([POW-2]).
    ///
    /// The cheap checks come first ([POW-1], [BLK-6]-[BLK-8]): a header that fails one ends the
    /// part, and is among those to hash only if it would be stored as invalid. The part also ends
    /// before the first header whose key is the id of a header of the same part: a key is used
    /// once its header is stored, so once its own proof of work was checked. As the engine is
    /// told of the keys of the stored chain only ([`Self::pin_tip_keys`]), a batch that crosses an
    /// epoch is checked in one part for each key, under a key it holds.
    pub fn next_header_part(
        &self,
        headers: &[BlockHeader],
        now: u64,
    ) -> (usize, Vec<(BlockHeader, BlockHash)>) {
        let mut items = Vec::new();
        // The walk through the new headers, and the height of the first of them.
        let mut walk: Option<(HeaderWalker, u32)> = None;
        let mut prev: Option<BlockHash> = None;
        for (h, n) in headers.iter().zip(1_usize..) {
            // A break in the chain: what `process_headers` makes of it needs no hash.
            if prev.is_some_and(|p| p != h.prev_hash) {
                return (n, items);
            }
            let hash = h.hash();
            prev = Some(hash);
            if walk.is_none() {
                if self.index.contains_key(&hash) {
                    continue;
                }
                let Some(w) = self.header_walker(&h.prev_hash) else {
                    return (n, items);
                };
                let first = w.height().saturating_add(1);
                walk = Some((w, first));
            }
            let Some((w, first)) = walk.as_mut() else {
                return (n, items);
            };
            let height = w.height().saturating_add(1);
            if self.params.seed_height(height) >= *first {
                return (n.saturating_sub(1), items);
            }
            let Some(key) = w.next_key() else {
                return (n, items);
            };
            // Only the first new header after an invalid one is stored.
            let last = self
                .index
                .get(&h.prev_hash)
                .is_some_and(BlockEntry::is_failed);
            match w.step_with(h, now, PowCheck::Skip) {
                Ok(()) => items.push((*h, key)),
                Err(ChainError::Invalid(e)) => {
                    let no_target = matches!(
                        e,
                        ConsensusError::BadBits(_) | ConsensusError::TargetAboveLimit
                    );
                    if e.is_permanent() && !no_target {
                        items.push((*h, key));
                    }
                    return (n, items);
                }
                Err(_) => return (n, items),
            }
            if last {
                return (n, items);
            }
        }
        (headers.len(), items)
    }

    /// The new headers of a batch that connects to a stored header, each with its key ([POW-2]). Stops at a break in
    /// the chain; headers already stored are left out (they passed when stored). See also
    /// [`Self::next_header_part`].
    pub fn batch_keys(&self, headers: &[BlockHeader]) -> Vec<(BlockHeader, BlockHash)> {
        let mut out = Vec::new();
        let Some(parent) = headers.first().and_then(|f| self.index.get(&f.prev_hash)) else {
            return out;
        };
        let Some(h0) = parent.height.checked_add(1) else {
            return out;
        };
        let first_seed = self.params.seed_height(h0);
        let mut prev = parent.hash;
        let mut ids: Vec<BlockHash> = Vec::with_capacity(headers.len());
        for (height, h) in (h0..).zip(headers) {
            if h.prev_hash != prev {
                break;
            }
            let id = h.hash();
            let s = self.params.seed_height(height);
            let key = if s >= h0 {
                ids.get((s - h0) as usize).copied()
            } else if s == first_seed {
                self.seed_for_child(parent)
            } else {
                self.ancestor(&parent.hash, s).map(|e| e.hash)
            };
            ids.push(id);
            prev = id;
            if self.index.contains_key(&id) {
                continue;
            }
            if let Some(k) = key {
                out.push((*h, k));
            }
        }
        out
    }

    /// The keys last given to the engine ([`Self::pin_tip_keys`]).
    pub fn pinned_keys(&self) -> &[BlockHash] {
        &self.pinned
    }
}

/// Check the proof of work of `items` (from [`Chainstate::next_header_part`]) on every core, a few at a time, stopping at
/// the first group with a failure: an invalid batch costs at most one group of hashes more than checking it one by
/// one would. Passes land in the engine's memo ([`pow::already_verified`]), so the chainstate does not hash them
/// again; failures are found again, and decided, by the chainstate.
pub fn verify_pow_batch(items: &[(BlockHeader, BlockHash)], params: &Params) {
    use rayon::prelude::*;
    let group = rayon::current_num_threads().max(1);
    for chunk in items.chunks(group) {
        let ok = chunk
            .par_iter()
            .map(|(h, k)| check_pow(h, k, params).is_ok())
            .reduce(|| true, |a, b| a && b);
        if !ok {
            break;
        }
    }
}
