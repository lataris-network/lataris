//! Main headers that came from peers (§8.2, `mainhdrs`): this node's own main chain may never have them, and other
//! peers, or this node after a restart, may need them. They are kept on disk beside the shares, and checked again after
//! every start: until then they are neither used nor given away.

use std::collections::{HashMap, HashSet, VecDeque};

use ltr_crypto::sha256d;
use ltr_primitives::encode::Reader;
use ltr_primitives::{BlockHash, BlockHeader, Decode, DecodeError, Encode, HEADER_SIZE};

use crate::ShareId;

/// Headers kept, the oldest given up first, but those last that a share in the store needs: where the main chain's targets
/// are easy, anybody can make as many others as they like.
const KEPT: usize = 4_096;
/// So many more may come before some are given up, since finding out which are needed takes a look at every share.
const SPARE: usize = 256;
/// More than this are not kept in any case: what only side branches of the share chain need goes before the rest.
const MOST: usize = 4 * KEPT;
/// The file: its tag, with the format's version.
const TAG: [u8; 8] = *b"LTRPHDR1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Its rules and its proof of work hold.
    Checked,
    /// From the disk, and not checked yet.
    New,
    /// From the disk, and the main chain could not say what it asks of it: tried again when somebody needs it.
    Aside,
}

/// The headers, in the order they came.
#[derive(Debug)]
pub struct SideHeaders {
    headers: HashMap<BlockHash, (BlockHeader, State)>,
    order: VecDeque<BlockHash>,
    /// How many there may be before some are given up.
    room: usize,
    changed: bool,
}

impl Default for SideHeaders {
    fn default() -> Self {
        Self {
            headers: HashMap::new(),
            order: VecDeque::new(),
            room: KEPT + SPARE,
            changed: false,
        }
    }
}

impl SideHeaders {
    /// A header whose rules and proof of work hold. `parents`: the main parents of the shares in the store, each with
    /// whether the best share chain needs it.
    pub(crate) fn insert<I: Iterator<Item = (BlockHash, bool)>>(
        &mut self,
        id: BlockHash,
        header: BlockHeader,
        parents: impl FnOnce() -> I,
    ) {
        if self.headers.insert(id, (header, State::Checked)).is_none() {
            self.changed = true;
            self.order.push_back(id);
            if self.order.len() > self.room {
                self.make_room(parents());
            }
        }
    }

    /// Give up the oldest that none of `parents` is or comes after; and if too many are left, the oldest that the best
    /// share chain does not need, and at last the oldest.
    fn make_room(&mut self, parents: impl Iterator<Item = (BlockHash, bool)>) {
        let (mut best, mut all) = (HashSet::new(), HashSet::new());
        for (id, of_the_best) in parents {
            self.lineage(id, &mut all);
            if of_the_best {
                self.lineage(id, &mut best);
            }
        }
        self.give_up(KEPT, |id| !all.contains(id));
        self.give_up(MOST, |id| !best.contains(id));
        self.give_up(MOST, |_| true);
        self.room = self.order.len() + SPARE;
    }

    /// Add `id` and its ancestors here to `to`, up to the first that is in it already.
    fn lineage(&self, mut id: BlockHash, to: &mut HashSet<BlockHash>) {
        while let Some((h, _)) = self.headers.get(&id)
            && to.insert(id)
        {
            id = h.prev_hash;
        }
    }

    /// Drop the oldest that `may` go until `most` are left.
    fn give_up(&mut self, most: usize, may: impl Fn(&BlockHash) -> bool) {
        let mut more = self.order.len().saturating_sub(most);
        let headers = &mut self.headers;
        self.order.retain(|id| {
            let goes = more > 0 && may(id);
            if goes {
                headers.remove(id);
                more -= 1;
            }
            !goes
        });
    }

    /// A checked header.
    pub(crate) fn get(&self, id: &BlockHash) -> Option<&BlockHeader> {
        let (h, state) = self.headers.get(id)?;
        (*state == State::Checked).then_some(h)
    }

    /// Whether `id` came from the disk and is still to be checked.
    pub(crate) fn is_new(&self, id: &BlockHash) -> bool {
        matches!(self.headers.get(id), Some((_, State::New)))
    }

    /// The first such one that `skip` does not name.
    pub(crate) fn next_new(&self, skip: impl Fn(&BlockHash) -> bool) -> Option<BlockHash> {
        self.order
            .iter()
            .find(|id| self.is_new(id) && !skip(id))
            .copied()
    }

    /// It cannot be checked now.
    pub(crate) fn set_aside(&mut self, id: &BlockHash) {
        if let Some((_, state @ State::New)) = self.headers.get_mut(id) {
            *state = State::Aside;
        }
    }

    /// The header `id`, if it came from the disk and is not checked yet, after its nearest ancestors here, `most` in all.
    pub(crate) fn unchecked(&self, id: &BlockHash, most: usize) -> Vec<BlockHeader> {
        let mut out = Vec::new();
        if self.headers.contains_key(id) && self.get(id).is_none() {
            let mut next = *id;
            while out.len() < most
                && let Some((h, _)) = self.headers.get(&next)
            {
                out.push(*h);
                next = h.prev_hash;
            }
            out.reverse();
        }
        out
    }

    /// `id` came from the disk and does not hold.
    pub(crate) fn forget(&mut self, id: &BlockHash) {
        self.headers.remove(id);
        self.order.retain(|i| i != id);
        self.changed = true;
    }

    /// Whether there is something to write.
    pub(crate) const fn is_changed(&self) -> bool {
        self.changed
    }

    /// It is written.
    pub(crate) const fn saved(&mut self) {
        self.changed = false;
    }

    /// For the disk, with the share chain's id.
    pub fn serialize(&self, chain_id: &ShareId) -> Vec<u8> {
        let mut out = TAG.to_vec();
        out.extend_from_slice(chain_id.as_bytes());
        for (h, _) in self.order.iter().filter_map(|id| self.headers.get(id)) {
            h.encode_to(&mut out);
        }
        out.extend_from_slice(sha256d(&out).as_bytes());
        out
    }

    /// What [`SideHeaders::serialize`] wrote for this share chain. None of them counts as checked.
    pub fn deserialize(bytes: &[u8], chain_id: &ShareId) -> Option<Self> {
        let (told, check) = bytes.split_last_chunk::<32>()?;
        if sha256d(told).as_bytes() != check {
            return None;
        }
        let read = || -> Result<Vec<BlockHeader>, DecodeError> {
            let mut r = Reader::new(told);
            if r.array::<8>()? != TAG || r.array::<32>()? != *chain_id.as_bytes() {
                return Err(DecodeError::Invalid("tag"));
            }
            let mut out = Vec::new();
            while r.remaining() >= HEADER_SIZE && out.len() < MOST + SPARE {
                out.push(BlockHeader::decode_from(&mut r)?);
            }
            r.finish()?;
            Ok(out)
        };
        let mut side = Self::default();
        for h in read().ok()? {
            let id = h.hash();
            if side.headers.insert(id, (h, State::New)).is_none() {
                side.order.push_back(id);
            }
        }
        Some(side)
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;
    use ltr_crypto::Hash256;
    use std::cell::Cell;

    fn no_shares() -> std::iter::Empty<(BlockHash, bool)> {
        std::iter::empty()
    }

    fn chain(n: u32) -> Vec<BlockHeader> {
        branch(1, n)
    }

    fn branch(version: u32, n: u32) -> Vec<BlockHeader> {
        let mut prev = BlockHash::ZERO;
        (0..n)
            .map(|i| {
                let h = BlockHeader {
                    version,
                    prev_hash: prev,
                    merkle_root: Hash256::ZERO,
                    witness_root: Hash256::ZERO,
                    time: u64::from(i),
                    bits: 1,
                    nonce: 0,
                };
                prev = h.hash();
                h
            })
            .collect()
    }

    #[test]
    fn headers_come_back_from_the_disk_to_be_checked_again() {
        let mut side = SideHeaders::default();
        let c = chain(4);
        for h in &c {
            side.insert(h.hash(), *h, no_shares);
        }
        assert!(side.is_changed());
        side.saved();
        let bytes = side.serialize(&Hash256::ZERO);
        assert_eq!(bytes.len(), 40 + 4 * HEADER_SIZE + 32);
        let mut back = SideHeaders::deserialize(&bytes, &Hash256::ZERO).unwrap();
        let last = c[3].hash();
        assert_eq!(back.get(&last), None);
        assert_eq!(back.unchecked(&last, 9), c);
        assert_eq!(back.unchecked(&last, 2), c[2..]);
        assert_eq!(back.next_new(|_| false), Some(c[0].hash()));
        for h in &c[..3] {
            back.insert(h.hash(), *h, no_shares);
        }
        assert_eq!(back.get(&c[1].hash()), Some(&c[1]));
        assert_eq!(back.next_new(|_| false), Some(last));
        assert_eq!(back.next_new(|id| *id == last), None);
        assert!(!back.is_changed(), "nothing new");
        assert_eq!(back.serialize(&Hash256::ZERO), bytes);
        back.set_aside(&last);
        assert_eq!(back.next_new(|_| false), None);
        assert_eq!(back.unchecked(&last, 9), c, "it can still be tried");
        back.forget(&last);
        assert!(back.is_changed() && back.unchecked(&last, 9).is_empty());
    }

    #[test]
    fn a_damaged_file_or_another_chains_is_not_read() {
        let mut side = SideHeaders::default();
        for h in chain(2) {
            side.insert(h.hash(), h, no_shares);
        }
        let bytes = side.serialize(&Hash256::ZERO);
        for i in 0..bytes.len() {
            let mut bad = bytes.clone();
            bad[i] ^= 1;
            assert!(SideHeaders::deserialize(&bad, &Hash256::ZERO).is_none());
        }
        assert!(SideHeaders::deserialize(&bytes[..50], &Hash256::ZERO).is_none());
        assert!(SideHeaders::deserialize(&bytes, &Hash256::from_bytes([1; 32])).is_none());
    }

    #[test]
    fn only_so_many_headers_are_kept() {
        let mut side = SideHeaders::default();
        let c = chain(6_000);
        for h in &c {
            side.insert(h.hash(), *h, no_shares);
            assert!(side.order.len() <= KEPT + SPARE);
        }
        assert_eq!(side.headers.len(), side.order.len());
        assert!(side.order.len() >= KEPT);
        assert_eq!(side.get(&c[1].hash()), None);
        assert_eq!(side.get(&c[2_000].hash()), Some(&c[2_000]));
        assert!(side.serialize(&Hash256::ZERO).len() < 530_000);
    }

    #[test]
    fn a_header_that_a_share_needs_is_not_pushed_out() {
        // Shares name the third header of one branch and the last of a very long one.
        let mut side = SideHeaders::default();
        let (short, long) = (branch(1, 4), branch(2, 20_000));
        let looks = Cell::new(0);
        let needs = || {
            looks.set(looks.get() + 1);
            [(short[2].hash(), true), (long[19_999].hash(), true)].into_iter()
        };
        for h in short.iter().chain(&branch(3, 9_000)) {
            side.insert(h.hash(), *h, needs);
        }
        assert!(side.order.len() <= KEPT + SPARE);
        for (h, there) in short.iter().zip([true, true, true, false]) {
            assert_eq!(side.get(&h.hash()).is_some(), there);
        }
        // Whatever is needed, there is a limit, and what is kept comes back from the disk.
        for h in long.iter().rev() {
            side.insert(h.hash(), *h, needs);
            assert!(side.order.len() <= MOST + SPARE);
        }
        assert!(looks.get() <= 29_000 / SPARE, "{} looks", looks.get());
        let bytes = side.serialize(&Hash256::ZERO);
        let back = SideHeaders::deserialize(&bytes, &Hash256::ZERO).unwrap();
        assert_eq!(back.order, side.order);
    }

    #[test]
    fn what_only_side_branches_need_goes_before_what_the_best_chain_needs() {
        // The best chain stands on a branch that came first; a side branch follows one longer than there may be.
        let mut side = SideHeaders::default();
        let (best, other) = (branch(1, 3_000), branch(2, 20_000));
        let best_id = best[2_999].hash();
        let needed = |h: &BlockHeader, of_the_best| {
            let id = h.hash();
            move || [(best_id, true), (id, of_the_best)].into_iter()
        };
        for h in &best {
            side.insert(h.hash(), *h, needed(h, true));
        }
        for h in &other {
            side.insert(h.hash(), *h, needed(h, false));
            assert!(side.order.len() <= MOST + SPARE);
        }
        assert!(side.order.len() >= MOST);
        assert!(best.iter().all(|h| side.get(&h.hash()).is_some()));
    }
}
