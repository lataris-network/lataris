//! RandomX keys for the header tree ([POW-2]): the key of a block is the id of its own ancestor at
//! [`ltr_consensus::Params::seed_height`], and the chain tells the proof-of-work engine which keys the active chain
//! needs next, so their caches stay.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use ltr_consensus::validation::check_pow;
use ltr_consensus::{ConsensusError, Params, pow};
use ltr_primitives::{BlockHash, BlockHeader};

use super::Chainstate;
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

    /// The new headers of a batch that connects to a stored header, each with its key ([POW-2]), for checking their
    /// proof of work before the chainstate's lock is taken ([`verify_pow_batch`]). Stops at a break in the chain;
    /// headers already stored are left out (they passed when stored).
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
        // A batch that extends this node's best header is its own chain's work: its keys are pinned too, so caches
        // for them are not held to the limit on keys the chain did not ask for.
        let extends_best = headers
            .first()
            .is_some_and(|f| f.prev_hash == self.best_header().hash);
        if extends_best && let Some(engine) = pow::engine() {
            let mut keys = self.pinned.clone();
            for (_, k) in &out {
                if !keys.contains(k) {
                    keys.push(*k);
                }
            }
            if keys != self.pinned {
                engine.pin(&keys);
            }
        }
        out
    }

    /// The keys last given to the engine ([`Self::pin_tip_keys`]).
    pub fn pinned_keys(&self) -> &[BlockHash] {
        &self.pinned
    }
}

/// Check the proof of work of `items` (from [`Chainstate::batch_keys`]) on every core, a few at a time, stopping at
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
