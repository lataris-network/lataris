//! Headers ahead of blocks ([P2P-4], [P2P-5]): validating and storing headers, the best header,
//! block locators, serving headers, and which blocks are still missing.

use ltr_consensus::ConsensusError;
use ltr_consensus::pow::{U256, block_work, target_from_compact};
use ltr_consensus::validation::{HeaderContext, check_bits, check_header_contextual};
use ltr_primitives::{BlockHash, BlockHeader};

use super::{Chainstate, Result};
use crate::error::ChainError;
use crate::index::{BlockEntry, FAILED, FAILED_CHILD, HAVE_DATA, PRUNED};

/// Most hashes in a block locator.
pub const MAX_LOCATOR: usize = 101;

/// What [`Chainstate::process_headers`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeadersOutcome {
    /// Headers that were new.
    pub new: usize,
    /// The last header of the batch (new or already known).
    pub last: Option<BlockHash>,
}

impl Chainstate {
    /// Validate and store `headers` ahead of their blocks. They must form a chain: each one's
    /// parent is the one before it, or (for the first) already known. Stops at the first
    /// failure; headers before it stay stored.
    ///
    /// The new headers of a batch are written to disk in one transaction, not one each: a
    /// transaction waits for the disk to confirm it, and a `headers` message holds up to 2,000.
    /// If that write fails, the headers it held leave memory too: the index in memory never runs
    /// ahead of the one on disk, and the same headers sent again are new.
    pub fn process_headers(&mut self, headers: &[BlockHeader], now: u64) -> Result<HeadersOutcome> {
        let mut pending = Vec::new();
        let result = self.process_headers_into(headers, now, &mut pending);
        // Whatever stopped the batch, the headers before it are stored.
        if let Err(e) = self.persist_batch(&mut pending) {
            self.forget_unwritten(&pending);
            self.pin_tip_keys();
            return Err(e);
        }
        // The best header may have moved: the keys of the sync frontier change with it.
        self.pin_tip_keys();
        result
    }

    /// Take the entries of a batch whose write failed out of memory (the index, the children,
    /// the anchors), and find the best header again.
    fn forget_unwritten(&mut self, pending: &[BlockEntry]) {
        for e in pending {
            self.index.remove(&e.hash);
            if let Some(kids) = self.children.get_mut(&e.header.prev_hash) {
                kids.retain(|k| *k != e.hash);
                if kids.is_empty() {
                    self.children.remove(&e.header.prev_hash);
                }
            }
            self.anchors.remove(&e.hash);
        }
        self.recompute_best_header();
    }

    /// Write the entries in `pending` in one transaction, and empty it.
    fn persist_batch(&self, pending: &mut Vec<BlockEntry>) -> Result<()> {
        self.persist_all(pending)?;
        pending.clear();
        Ok(())
    }

    /// [`Chainstate::process_headers`]: the entries of the new headers are left in `pending`, not
    /// yet written.
    fn process_headers_into(
        &mut self,
        headers: &[BlockHeader],
        now: u64,
        pending: &mut Vec<BlockEntry>,
    ) -> Result<HeadersOutcome> {
        let mut out = HeadersOutcome::default();
        let mut prev: Option<BlockHash> = None;
        // A known-invalid header does not end the batch: the header after it is stored as its
        // failed child, as when it comes alone, so a node learns of a chain built on a block it
        // rejected however the sender batched the headers.
        let mut known_invalid = None;
        for h in headers {
            let hash = h.hash();
            if let Some(p) = prev
                && h.prev_hash != p
            {
                return Err(ChainError::NotAChain(hash));
            }
            prev = Some(hash);
            if let Some(e) = self.index.get(&hash) {
                if e.is_failed() {
                    known_invalid.get_or_insert(hash);
                    continue;
                }
                out.last = Some(hash);
                continue;
            }
            let Some(parent) = self.index.get(&h.prev_hash).cloned() else {
                return Err(ChainError::Orphan {
                    block: hash,
                    parent: h.prev_hash,
                });
            };
            // The cheap checks first ([POW-1], [BLK-6]–[BLK-8]), then RandomX ([POW-3]). A header is stored, even
            // as invalid, only once its proof of work has passed: one without it is not worth keeping.
            let ctx = HeaderContext {
                height: parent.height + 1,
                expected_bits: self.bits_after(&parent),
                parent_mtp: self.median_time_past(&parent.hash),
            };
            let cheap =
                check_bits(h, self.params).and_then(|_| check_header_contextual(h, &ctx, now));
            match &cheap {
                // Not yet acceptable ([BLK-8]), or bits that cannot carry proof of work at all: no hash.
                Err(e) if !e.is_permanent() => return Err(ChainError::Invalid(e.clone())),
                Err(e @ (ConsensusError::BadBits(_) | ConsensusError::TargetAboveLimit)) => {
                    return Err(ChainError::Invalid(e.clone()));
                }
                _ => {}
            }
            self.check_header_pow(h, &parent)
                .map_err(ChainError::Invalid)?;
            // Its own failure before its parent's: it stays invalid if the parent is reconsidered.
            if let Err(e) = cheap {
                self.persist_batch(pending)?;
                self.store_failed(h, &parent, FAILED)?;
                return Err(ChainError::Invalid(e));
            }
            if parent.is_failed() {
                self.persist_batch(pending)?;
                self.store_failed(h, &parent, FAILED_CHILD)?;
                return Err(ChainError::InvalidAncestor(hash));
            }
            let target = target_from_compact(h.bits)
                .map_err(|e| ChainError::Invalid(ConsensusError::BadBits(e)))?;
            let entry = BlockEntry {
                hash,
                header: *h,
                height: parent.height + 1,
                chainwork: parent.chainwork + block_work(target),
                status: 0,
                seq: self.take_seq(),
                tx_count: 0,
                data_pos: None,
                undo_pos: None,
            };
            pending.push(entry.clone());
            self.children.entry(parent.hash).or_default().push(hash);
            self.note_header(&entry);
            self.insert_entry(entry);
            out.new += 1;
            out.last = Some(hash);
        }
        match known_invalid {
            Some(h) => Err(ChainError::KnownInvalid(h)),
            None => Ok(out),
        }
    }

    /// `e`, a child of `parent`, with what the index derives from the two set right: its chain work
    /// ([CHAIN-1]), [`FAILED_CHILD`] exactly when `parent` is failed, and [`FAILED`] if it is a
    /// header alone that breaks a rule of its own for good ([POW-1], [BLK-6], [BLK-7]). A stored
    /// block passed those rules when it was stored.
    pub(super) fn rederived(&self, e: &BlockEntry, parent: &BlockEntry) -> BlockEntry {
        let mut e = e.clone();
        let work = target_from_compact(e.header.bits).map_or(U256::ZERO, block_work);
        e.chainwork = parent.chainwork.saturating_add(work);
        if parent.is_failed() {
            e.status |= FAILED_CHILD;
        } else {
            e.status &= !FAILED_CHILD;
        }
        if e.status & (FAILED | HAVE_DATA | PRUNED) == 0 {
            let ctx = HeaderContext {
                height: e.height,
                expected_bits: self.bits_after(parent),
                parent_mtp: self.median_time_past(&parent.hash),
            };
            // No time is too far ahead here: that is never for good ([BLK-8]).
            let own = check_bits(&e.header, self.params)
                .and_then(|_| check_header_contextual(&e.header, &ctx, u64::MAX));
            if own.is_err_and(|e| e.is_permanent()) {
                e.status |= FAILED;
            }
        }
        e
    }

    /// Make `e` the best header if it has more work.
    pub(super) fn note_header(&mut self, e: &BlockEntry) {
        if e.is_failed() {
            return;
        }
        let best = self.best_header();
        if e.chainwork > best.chainwork {
            self.best_header = e.hash;
        }
    }

    /// Find the best header again (after something was marked invalid or reconsidered).
    pub(super) fn recompute_best_header(&mut self) {
        let tip = self.tip().hash;
        self.best_header = self
            .index
            .values()
            .filter(|e| !e.is_failed())
            // Most work; among equals the tip, then the first seen.
            .max_by(|a, b| {
                a.chainwork
                    .cmp(&b.chainwork)
                    .then_with(|| (a.hash == tip).cmp(&(b.hash == tip)))
                    .then_with(|| b.seq.cmp(&a.seq))
            })
            .map_or(tip, |e| e.hash);
    }

    /// The valid header with the most work. Its block may not be stored yet.
    pub fn best_header(&self) -> &BlockEntry {
        self.index
            .get(&self.best_header)
            .unwrap_or_else(|| self.tip())
    }

    /// The ancestor of `hash` at `height` (itself if at that height).
    pub fn ancestor(&self, hash: &BlockHash, height: u32) -> Option<&BlockEntry> {
        let mut e = self.index.get(hash)?;
        if e.height < height {
            return None;
        }
        if self.is_active(hash) {
            return self.block_hash(height).and_then(|h| self.index.get(&h));
        }
        while e.height > height {
            #[cfg(test)]
            super::tests::ANCESTOR_STEPS.with(|n| n.set(n.get() + 1));
            e = self.index.get(&e.header.prev_hash)?;
        }
        Some(e)
    }

    /// True if `ancestor` is `hash` or one of its ancestors.
    pub fn is_ancestor(&self, ancestor: &BlockHash, hash: &BlockHash) -> bool {
        self.index.get(ancestor).is_some_and(|a| {
            self.ancestor(hash, a.height)
                .is_some_and(|e| e.hash == *ancestor)
        })
    }

    /// A block locator for `hash` ([P2P-4]): heights h … h−9, then doubling steps, then genesis.
    pub fn locator(&self, hash: &BlockHash) -> Vec<BlockHash> {
        let Some(start) = self.index.get(hash) else {
            return vec![self.params.genesis_hash];
        };
        let mut out = Vec::with_capacity(32);
        let mut height = start.height;
        let mut step = 1u32;
        loop {
            if let Some(e) = self.ancestor(hash, height) {
                out.push(e.hash);
            }
            if height == 0 || out.len() >= MAX_LOCATOR - 1 {
                break;
            }
            if out.len() >= 10 {
                step = step.saturating_mul(2);
            }
            height = height.saturating_sub(step);
        }
        if out.last() != Some(&self.params.genesis_hash) {
            out.push(self.params.genesis_hash);
        }
        out
    }

    /// Height of the first `locator` hash on the active chain (0 if none is).
    pub fn find_fork(&self, locator: &[BlockHash]) -> u32 {
        locator
            .iter()
            .find(|h| self.is_active(h))
            .and_then(|h| self.index.get(h))
            .map_or(0, |e| e.height)
    }

    /// Active-chain headers after height `after`, up to and including `stop` (if it is on the
    /// active chain), at most `max`.
    pub fn active_headers(
        &self,
        after: u32,
        stop: Option<&BlockHash>,
        max: usize,
    ) -> Vec<BlockHeader> {
        let mut out = Vec::new();
        let mut height = after.saturating_add(1);
        while out.len() < max {
            let Some(h) = self.block_hash(height) else {
                break;
            };
            let Some(e) = self.index.get(&h) else {
                break;
            };
            out.push(e.header);
            if stop == Some(&h) {
                break;
            }
            height += 1;
        }
        out
    }

    /// Blocks to download to reach `target`: its ancestors (and itself) whose data is missing,
    /// lowest first, at most `max`. Empty if `target` is unknown or invalid. While a UTXO
    /// snapshot is validated ([CHAIN-6]), the walk stops at its base (linked without its
    /// ancestors' data), and the base's ancestors that background validation needs follow.
    pub fn missing_blocks(&self, target: &BlockHash, max: usize) -> Vec<BlockHash> {
        let mut missing = Vec::new();
        let mut cursor = self.index.get(target);
        if cursor.is_some_and(BlockEntry::is_failed) {
            return missing;
        }
        // Walk down to the first block whose whole ancestry is stored.
        while let Some(e) = cursor {
            if self.linked.contains(&e.hash) {
                break;
            }
            if !e.has_data() {
                missing.push(e.hash);
            }
            if e.height == 0 {
                break;
            }
            cursor = self.index.get(&e.header.prev_hash);
        }
        missing.reverse();
        missing.truncate(max);
        // [CHAIN-6]: then the blocks below a snapshot's base that background validation needs.
        let room = max.saturating_sub(missing.len());
        if room > 0 {
            missing.extend(self.background_missing(target, room));
        }
        missing
    }
}
