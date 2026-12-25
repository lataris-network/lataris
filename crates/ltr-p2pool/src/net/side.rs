//! Main headers that came from peers (§8.2, `mainhdrs`): this node's own main chain may never have them, and other
//! peers, or this node after a restart, may need them. They are kept on disk beside the shares, and checked again after
//! every start: until then they are neither used nor given away.

use std::collections::{HashMap, VecDeque};

use ltr_crypto::sha256d;
use ltr_primitives::encode::Reader;
use ltr_primitives::{BlockHash, BlockHeader, Decode, DecodeError, Encode, HEADER_SIZE};

use crate::ShareId;

/// Headers kept, the oldest given up first. Each has a main block's work, so nobody pushes the others out cheaply.
const KEPT: usize = 4_096;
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
#[derive(Debug, Default)]
pub struct SideHeaders {
    headers: HashMap<BlockHash, (BlockHeader, State)>,
    order: VecDeque<BlockHash>,
    changed: bool,
}

impl SideHeaders {
    /// A header whose rules and proof of work hold.
    pub(crate) fn insert(&mut self, id: BlockHash, header: BlockHeader) {
        if self.headers.insert(id, (header, State::Checked)).is_none() {
            self.changed = true;
            self.order.push_back(id);
            if self.order.len() > KEPT
                && let Some(old) = self.order.pop_front()
            {
                self.headers.remove(&old);
            }
        }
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
            while r.remaining() >= HEADER_SIZE && out.len() < KEPT {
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

    fn chain(n: u32) -> Vec<BlockHeader> {
        let mut prev = BlockHash::ZERO;
        (0..n)
            .map(|i| {
                let h = BlockHeader {
                    version: 1,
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
            side.insert(h.hash(), *h);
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
            back.insert(h.hash(), *h);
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
            side.insert(h.hash(), h);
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
        let c = chain(KEPT as u32 + 2);
        for h in &c {
            side.insert(h.hash(), *h);
        }
        assert_eq!((side.headers.len(), side.order.len()), (KEPT, KEPT));
        assert_eq!(side.get(&c[1].hash()), None);
        assert_eq!(side.get(&c[2].hash()), Some(&c[2]));
        assert!(side.serialize(&Hash256::ZERO).len() < 500_000);
    }
}
