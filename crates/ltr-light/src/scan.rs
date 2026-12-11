//! Matching filters against the locks a wallet watches ([P2P-20]), in height order, while that set
//! grows.
//!
//! A wallet learns of new locks as it finds its payments: the next addresses of its window. A
//! payment to such a lock may sit in a block already scanned, so every growth queues a re-check of
//! the heights scanned so far for the new locks alone. A match found by a re-check is *late*: the
//! wallet must go back to it. Filters are kept in a cache bounded in bytes, so a re-check rarely
//! downloads them again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ltr_primitives::BlockHash;
use ltr_primitives::filter::matches_any;

/// Most filters asked for at once ([P2P-20] 4).
pub const MAX_FILTER_BATCH: u32 = 1_000;

/// A pending re-check of `next..=to` for `elements`.
#[derive(Clone, Debug)]
struct Recheck {
    elements: Vec<Vec<u8>>,
    next: u32,
    to: u32,
}

/// Filters by height, the oldest dropped first past a byte budget.
#[derive(Debug, Default)]
pub struct FilterCache {
    map: BTreeMap<u32, (BlockHash, Vec<u8>)>,
    order: VecDeque<u32>,
    bytes: usize,
    budget: usize,
}

impl FilterCache {
    /// A cache of at most `budget` bytes of filters (the latest one is always kept).
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    /// Keep the filter of `height`.
    pub fn put(&mut self, height: u32, hash: BlockHash, filter: Vec<u8>) {
        if let Some((_, old)) = self.map.remove(&height) {
            self.bytes = self.bytes.saturating_sub(old.len());
            self.order.retain(|h| *h != height);
        }
        self.bytes = self.bytes.saturating_add(filter.len());
        self.map.insert(height, (hash, filter));
        self.order.push_back(height);
        while self.bytes > self.budget && self.order.len() > 1 {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some((_, f)) = self.map.remove(&old) {
                self.bytes = self.bytes.saturating_sub(f.len());
            }
        }
    }

    /// The filter of `height`, if kept.
    pub fn get(&self, height: u32) -> Option<&(BlockHash, Vec<u8>)> {
        self.map.get(&height)
    }

    /// Forget every filter above `height`.
    pub fn forget_above(&mut self, height: u32) {
        let gone = self.map.split_off(&height.saturating_add(1));
        for (_, f) in gone.values() {
            self.bytes = self.bytes.saturating_sub(f.len());
        }
        self.order.retain(|h| *h <= height);
    }

    /// Bytes of filters kept.
    pub const fn bytes(&self) -> usize {
        self.bytes
    }
}

/// The scan of one wallet's locks.
#[derive(Debug)]
pub struct Scanner {
    start: u32,
    watch: BTreeSet<Vec<u8>>,
    all: Vec<Vec<u8>>,
    scanned: Option<u32>,
    rechecks: VecDeque<Recheck>,
    matched: BTreeSet<u32>,
    late: BTreeSet<u32>,
    cache: FilterCache,
}

/// Whether the cached filter `f` holds any of `elements`.
fn hit(f: &(BlockHash, Vec<u8>), elements: &[Vec<u8>]) -> bool {
    // A malformed filter cannot have been verified against its header; treat it as a match so
    // the block itself is looked at.
    matches_any(&f.1, &f.0, elements).unwrap_or(true)
}

impl Scanner {
    /// A scan from height `start`, keeping up to `cache_bytes` of filters.
    pub fn new(start: u32, cache_bytes: usize) -> Self {
        Self {
            start,
            watch: BTreeSet::new(),
            all: Vec::new(),
            scanned: None,
            rechecks: VecDeque::new(),
            matched: BTreeSet::new(),
            late: BTreeSet::new(),
            cache: FilterCache::new(cache_bytes),
        }
    }

    /// The first height scanned.
    pub const fn start(&self) -> u32 {
        self.start
    }

    /// Locks watched.
    pub fn watched(&self) -> usize {
        self.watch.len()
    }

    /// Watch `locks` (encoded `OutputLock`s) as well; returns how many were new. New locks are
    /// checked against every height already scanned.
    pub fn watch(&mut self, locks: impl IntoIterator<Item = Vec<u8>>) -> usize {
        let new: Vec<Vec<u8>> = locks
            .into_iter()
            .filter(|l| self.watch.insert(l.clone()))
            .collect();
        if new.is_empty() {
            return 0;
        }
        self.all.extend(new.iter().cloned());
        if let Some(to) = self.scanned.filter(|s| *s >= self.start) {
            self.rechecks.push_back(Recheck {
                elements: new.clone(),
                next: self.start,
                to,
            });
        }
        new.len()
    }

    /// The first run of uncached heights in `from..=to`, at most [`MAX_FILTER_BATCH`] long.
    fn missing(&self, from: u32, to: u32) -> Option<(u32, u32)> {
        let first = (from..=to).find(|h| self.cache.get(*h).is_none())?;
        let mut last = first;
        while last < to
            && last.saturating_sub(first) < MAX_FILTER_BATCH.saturating_sub(1)
            && self.cache.get(last.saturating_add(1)).is_none()
        {
            last = last.saturating_add(1);
        }
        Some((first, last))
    }

    /// The next heights whose filters are needed and not cached, at most [`MAX_FILTER_BATCH`]:
    /// re-checks first, then the forward scan up to `verified` (the last height with a verified
    /// filter header).
    pub fn want(&self, verified: Option<u32>) -> Option<(u32, u32)> {
        for r in &self.rechecks {
            if let Some(range) = self.missing(r.next, r.to) {
                return Some(range);
            }
        }
        let verified = verified?;
        let from = self
            .scanned
            .map_or(self.start, |s| s.saturating_add(1))
            .max(self.start);
        if from > verified {
            return None;
        }
        let to = verified.min(from.saturating_add(MAX_FILTER_BATCH - 1));
        self.missing(from, to)
    }

    /// A filter, already checked against its verified filter header.
    pub fn put(&mut self, height: u32, hash: BlockHash, filter: Vec<u8>) {
        self.cache.put(height, hash, filter);
    }

    /// Match every cached filter that is next in line; returns the heights newly matched.
    pub fn advance(&mut self, verified: Option<u32>) -> Vec<u32> {
        let mut found = Vec::new();
        for r in &mut self.rechecks {
            while r.next <= r.to {
                let Some(f) = self.cache.get(r.next) else {
                    break;
                };
                if hit(f, &r.elements) && self.matched.insert(r.next) {
                    self.late.insert(r.next);
                    found.push(r.next);
                }
                if r.next == u32::MAX {
                    break;
                }
                r.next = r.next.saturating_add(1);
            }
        }
        self.rechecks.retain(|r| r.next <= r.to);
        if let Some(verified) = verified {
            loop {
                let next = self
                    .scanned
                    .map_or(self.start, |s| s.saturating_add(1))
                    .max(self.start);
                if next > verified {
                    break;
                }
                let Some(f) = self.cache.get(next) else {
                    break;
                };
                if hit(f, &self.all) && self.matched.insert(next) {
                    found.push(next);
                }
                self.scanned = Some(next);
            }
        }
        found.sort_unstable();
        found
    }

    /// The forward scan's last height.
    pub const fn scanned(&self) -> Option<u32> {
        self.scanned
    }

    /// The last height up to which every height is decided for every watched lock: the forward
    /// scan, held below the first height a re-check has not reached.
    pub fn decided(&self) -> Option<u32> {
        let mut d = self.scanned?;
        for r in &self.rechecks {
            d = d.min(r.next.checked_sub(1)?);
        }
        Some(d)
    }

    /// Whether `height`'s filter matched.
    pub fn is_matched(&self, height: u32) -> bool {
        self.matched.contains(&height)
    }

    /// Matched heights from `from` on.
    pub fn matched_from(&self, from: u32) -> Vec<u32> {
        self.matched.range(from..).copied().collect()
    }

    /// The lowest height a re-check matched since the last call.
    pub fn take_late(&mut self) -> Option<u32> {
        let first = self.late.first().copied();
        self.late.clear();
        first
    }

    /// Whether a re-check is pending.
    pub fn rechecking(&self) -> bool {
        !self.rechecks.is_empty()
    }

    /// The chain lost every block above `fork`.
    pub fn rewind(&mut self, fork: u32) {
        self.scanned = self
            .scanned
            .map(|s| s.min(fork))
            .filter(|s| *s >= self.start);
        if fork < self.start {
            self.scanned = None;
        }
        self.matched.retain(|h| *h <= fork);
        self.late.retain(|h| *h <= fork);
        for r in &mut self.rechecks {
            r.to = r.to.min(fork);
        }
        self.rechecks.retain(|r| r.next <= r.to);
        self.cache.forget_above(fork);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_crypto::Hash256;
    use ltr_primitives::filter::build;

    fn hash(h: u32, fork: u8) -> BlockHash {
        let mut b = [fork; 32];
        b[..4].copy_from_slice(&h.to_le_bytes());
        BlockHash(Hash256::from_bytes(b))
    }

    fn el(n: u8) -> Vec<u8> {
        vec![1, 32, n, n, n]
    }

    /// The filter of height `h` holding `els`.
    fn filter(h: u32, fork: u8, els: &[Vec<u8>]) -> Vec<u8> {
        let mut e = els.to_vec();
        e.sort_unstable();
        e.dedup();
        build(&hash(h, fork), &e)
    }

    /// Heights 0..=5: A at 3 and 5, B at 1 and 4, C nowhere; noise everywhere.
    fn contents(h: u32) -> Vec<Vec<u8>> {
        let mut e = vec![el(100 + u8::try_from(h).unwrap())];
        match h {
            3 | 5 => e.push(el(1)),
            1 | 4 => e.push(el(2)),
            _ => {}
        }
        e
    }

    fn feed(s: &mut Scanner, heights: std::ops::RangeInclusive<u32>, verified: u32) -> Vec<u32> {
        let mut found = Vec::new();
        for h in heights {
            s.put(h, hash(h, 0), filter(h, 0, &contents(h)));
            found.extend(s.advance(Some(verified)));
        }
        found
    }

    #[test]
    fn forward_scan_matches() {
        let mut s = Scanner::new(0, 1 << 20);
        assert_eq!(s.watch([el(1)]), 1);
        assert_eq!(s.watch([el(1)]), 0);
        assert_eq!(s.want(None), None);
        assert_eq!(s.want(Some(5)), Some((0, 5)));
        assert_eq!(feed(&mut s, 0..=5, 5), vec![3, 5]);
        assert_eq!(s.decided(), Some(5));
        assert!(s.is_matched(3) && !s.is_matched(4));
        assert_eq!(s.want(Some(5)), None);
        assert_eq!(s.want(Some(1_500)), Some((6, 1_005)));
        assert_eq!(s.take_late(), None);
    }

    #[test]
    fn growth_rechecks_only_new_locks_below() {
        let mut s = Scanner::new(0, 1 << 20);
        s.watch([el(1)]);
        feed(&mut s, 0..=5, 5);
        assert_eq!(s.watch([el(1), el(2), el(3)]), 2);
        assert!(s.rechecking());
        // Every filter is cached: the re-check needs no download.
        assert_eq!(s.want(Some(5)), None);
        assert_eq!(s.advance(Some(5)), vec![1, 4]);
        assert!(!s.rechecking());
        assert_eq!(s.take_late(), Some(1));
        assert_eq!(s.take_late(), None);
        assert_eq!(s.matched_from(0), vec![1, 3, 4, 5]);
    }

    #[test]
    fn decided_waits_for_rechecks_and_evicted_filters_are_asked_again() {
        // A budget of one byte keeps only the latest filter.
        let mut s = Scanner::new(0, 1);
        s.watch([el(1)]);
        feed(&mut s, 0..=5, 5);
        assert_eq!(s.decided(), Some(5));
        s.watch([el(2)]);
        assert_eq!(s.decided(), None, "height 0 is not re-checked yet");
        assert_eq!(s.want(Some(5)), Some((0, 4)), "re-checks come first");
        let mut found = Vec::new();
        for h in 0..=2 {
            s.put(h, hash(h, 0), filter(h, 0, &contents(h)));
            found.extend(s.advance(Some(5)));
        }
        assert_eq!(found, vec![1]);
        assert_eq!(s.decided(), Some(2));
        for h in 3..=4 {
            s.put(h, hash(h, 0), filter(h, 0, &contents(h)));
            found.extend(s.advance(Some(5)));
        }
        assert_eq!(found, vec![1, 4]);
        // Height 5's filter went to make room: the re-check asks for it again.
        assert_eq!(s.decided(), Some(4));
        assert_eq!(s.want(Some(5)), Some((5, 5)));
        s.put(5, hash(5, 0), filter(5, 0, &contents(5)));
        assert_eq!(s.advance(Some(5)), Vec::<u32>::new());
        assert_eq!(s.decided(), Some(5));
    }

    #[test]
    fn a_scan_starting_later_decides_nothing_below_its_start() {
        let mut s = Scanner::new(3, 1 << 20);
        s.watch([el(2)]);
        assert_eq!(s.want(Some(5)), Some((3, 5)));
        for h in 3..=5 {
            s.put(h, hash(h, 0), filter(h, 0, &contents(h)));
        }
        assert_eq!(s.advance(Some(5)), vec![4]);
        assert_eq!(s.decided(), Some(5));
        s.watch([el(1)]);
        assert_eq!(s.decided(), Some(2), "nothing from the start on is decided");
        assert_eq!(s.advance(Some(5)), vec![3, 5]);
        assert_eq!(s.decided(), Some(5));
    }

    #[test]
    fn rewind_forgets_above_the_fork() {
        let mut s = Scanner::new(0, 1 << 20);
        s.watch([el(1)]);
        feed(&mut s, 0..=5, 5);
        s.rewind(4);
        assert_eq!(s.scanned(), Some(4));
        assert_eq!(s.matched_from(0), vec![3]);
        // The new block 5 does not hold A.
        assert_eq!(s.want(Some(5)), Some((5, 5)));
        s.put(5, hash(5, 9), filter(5, 9, &[el(7)]));
        assert_eq!(s.advance(Some(5)), Vec::<u32>::new());
        assert_eq!(s.decided(), Some(5));
        // A rewind below a pending re-check's range shortens it.
        s.watch([el(2)]);
        s.rewind(2);
        assert_eq!(s.advance(Some(2)), vec![1]);
        assert!(!s.rechecking());
        assert_eq!(s.decided(), Some(2));
    }

    #[test]
    fn cache_evicts_oldest_past_its_budget() {
        let mut c = FilterCache::new(25);
        c.put(1, hash(1, 0), vec![0; 10]);
        c.put(2, hash(2, 0), vec![0; 10]);
        assert_eq!(c.bytes(), 20);
        c.put(3, hash(3, 0), vec![0; 10]);
        assert!(c.get(1).is_none());
        assert!(c.get(3).is_some());
        assert_eq!(c.bytes(), 20);
        c.put(4, hash(4, 0), vec![0; 100]);
        assert!(c.get(4).is_some(), "the latest stays whatever its size");
        assert!(c.get(3).is_none());
        c.forget_above(3);
        assert!(c.get(4).is_none());
        assert_eq!(c.bytes(), 0);
        // Putting a height again replaces it.
        c.put(2, hash(2, 0), vec![0; 5]);
        c.put(2, hash(2, 1), vec![0; 6]);
        assert_eq!(c.bytes(), 6);
        assert_eq!(c.get(2).unwrap().0, hash(2, 1));
    }
}
