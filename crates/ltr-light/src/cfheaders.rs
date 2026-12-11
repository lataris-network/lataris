//! Filter headers ([P2P-20] 3): the verified chain, kept per height, and the pure checks the
//! cross-check between peers rests on.
//!
//! A peer cannot be caught lying about a filter header by itself: the chain is only as good as the
//! peers that agree on it. Two checks need no trust at all and settle a disagreement when one side
//! lies about what a block creates: a filter must hold the lock of every output the block creates
//! (data carriers excepted), and it can hold no more distinct locks than the block creates plus one
//! per input it spends ([`plausible`]).

use std::collections::BTreeSet;
use std::path::Path;

use ltr_crypto::Hash256;
use ltr_primitives::filter::{filter_header, matches_any};
use ltr_primitives::{Block, BlockHash, Encode, Network, Reader};

use crate::error::StoreError;
use crate::store::RecordFile;

const FILE: &str = "cfheaders.dat";
const TAG: [u8; 8] = *b"LTRLCFH1";

/// The filter headers the client has verified, from height 0 up, each with the block it belongs to.
#[derive(Debug)]
pub struct FilterHeaders {
    file: RecordFile,
}

fn decode_entry(bytes: &[u8]) -> Result<(BlockHash, Hash256), StoreError> {
    let bad = || StoreError::Io(std::io::Error::other("a damaged filter header record"));
    let (b, h) = bytes.split_at_checked(32).ok_or_else(bad)?;
    Ok((
        BlockHash(Hash256::from_slice(b).ok_or_else(bad)?),
        Hash256::from_slice(h).ok_or_else(bad)?,
    ))
}

impl FilterHeaders {
    /// Open the file in `dir`.
    pub fn open(dir: &Path, network: Network) -> Result<Self, StoreError> {
        Ok(Self {
            file: RecordFile::open(&dir.join(FILE), TAG, network.magic(), 64)?,
        })
    }

    /// Heights verified: `0..len()`.
    pub const fn len(&self) -> u32 {
        self.file.len()
    }

    /// None verified yet.
    pub const fn is_empty(&self) -> bool {
        self.file.is_empty()
    }

    /// The highest verified height.
    pub fn last(&self) -> Option<u32> {
        self.len().checked_sub(1)
    }

    fn entry(&mut self, height: u32) -> Result<Option<(BlockHash, Hash256)>, StoreError> {
        if height >= self.len() {
            return Ok(None);
        }
        decode_entry(&self.file.read(height)?).map(Some)
    }

    /// The filter header at `height`, if verified.
    pub fn get(&mut self, height: u32) -> Result<Option<Hash256>, StoreError> {
        Ok(self.entry(height)?.map(|(_, h)| h))
    }

    /// The block the filter header at `height` belongs to.
    pub fn block_of(&mut self, height: u32) -> Result<Option<BlockHash>, StoreError> {
        Ok(self.entry(height)?.map(|(b, _)| b))
    }

    /// Append the filter headers of the next heights, each with its block.
    pub fn append(&mut self, entries: &[(BlockHash, Hash256)]) -> Result<(), StoreError> {
        let records: Vec<Vec<u8>> = entries
            .iter()
            .map(|(b, h)| [b.as_bytes().as_slice(), h.as_bytes().as_slice()].concat())
            .collect();
        let refs: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
        self.file.append(&refs)
    }

    /// Keep heights `0..len`.
    pub fn truncate(&mut self, len: u32) -> Result<(), StoreError> {
        self.file.truncate(len)
    }

    /// Drop the entries at the top whose block is no longer the chain's at their height
    /// (`chain_hash`): what a reorganisation cut short by a crash leaves behind.
    pub fn keep_matching(
        &mut self,
        mut chain_hash: impl FnMut(u32) -> Result<Option<BlockHash>, StoreError>,
    ) -> Result<(), StoreError> {
        let mut keep = self.len();
        while let Some(top) = keep.checked_sub(1) {
            let ours = self.block_of(top)?;
            if ours.is_some() && chain_hash(top)? == ours {
                break;
            }
            keep = top;
        }
        if keep != self.len() {
            tracing::info!(
                from = keep,
                "dropping filter headers of blocks off the chain"
            );
            self.file.truncate(keep)?;
        }
        Ok(())
    }
}

/// The filter headers that follow `previous` for `hashes` (filter hashes in height order).
pub fn chain(previous: Hash256, hashes: &[Hash256]) -> Vec<Hash256> {
    let mut prev = previous;
    hashes
        .iter()
        .map(|h| {
            prev = filter_header(h, &prev);
            prev
        })
        .collect()
}

/// The first position where `a` and `b` differ (a missing entry counts as a difference).
pub fn first_difference<T: PartialEq>(a: &[T], b: &[T]) -> Option<usize> {
    let n = a.len().max(b.len());
    (0..n).find(|i| a.get(*i) != b.get(*i))
}

/// Why a filter cannot be the filter of a block.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Implausible {
    /// Its element count or body does not decode.
    #[error("a malformed filter")]
    Malformed,
    /// It lacks the lock of an output the block creates.
    #[error("the filter lacks a lock the block creates")]
    MissingLock,
    /// It holds fewer or more elements than the block can account for.
    #[error("the filter holds {n} elements; the block accounts for {min} to {max}")]
    Count {
        /// Elements in the filter.
        n: u64,
        /// Distinct locks the block creates.
        min: u64,
        /// Those plus one per spending input.
        max: u64,
    },
}

/// Whether `filter` can be `block`'s basic filter ([P2P-20] 1), judged from the block alone.
pub fn plausible(block: &Block, filter: &[u8]) -> Result<(), Implausible> {
    let n = Reader::new(filter)
        .compact_size()
        .map_err(|_| Implausible::Malformed)?;
    let created: BTreeSet<Vec<u8>> = block
        .txs
        .iter()
        .flat_map(|t| t.outputs.iter())
        .filter(|o| o.lock.version != 0)
        .map(|o| o.lock.encode())
        .collect();
    let inputs: usize = block
        .txs
        .iter()
        .filter(|t| !t.is_coinbase())
        .map(|t| t.inputs.len())
        .sum();
    let min = u64::try_from(created.len()).unwrap_or(u64::MAX);
    let max = min.saturating_add(u64::try_from(inputs).unwrap_or(u64::MAX));
    if n < min || n > max {
        return Err(Implausible::Count { n, min, max });
    }
    let hash = block.hash();
    for lock in created {
        match matches_any(filter, &hash, std::slice::from_ref(&lock)) {
            Some(true) => {}
            Some(false) => return Err(Implausible::MissingLock),
            None => return Err(Implausible::Malformed),
        }
    }
    Ok(())
}

/// The group that holds a strict majority: more members than all the others together.
pub fn majority(sizes: &[usize]) -> Option<usize> {
    let total: usize = sizes.iter().sum();
    sizes.iter().position(|s| s.saturating_mul(2) > total)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_consensus::testkit::{TestKey, build_block, spend};
    use ltr_primitives::filter::{build, elements, filter_hash};
    use ltr_primitives::{Amount, OutPoint, OutputLock, Txid};

    fn block() -> (Block, Vec<OutputLock>) {
        let p = ltr_consensus::params(Network::Regtest);
        let pay = spend(
            &[OutPoint::new(Txid(Hash256::from_bytes([7; 32])), 0)],
            vec![
                TestKey::new(2).out(1_000),
                TestKey::new(4).out(2_000),
                ltr_primitives::TxOut {
                    value: Amount::ZERO,
                    lock: OutputLock::data(b"memo").unwrap(),
                },
            ],
        );
        let b = build_block(
            p,
            &p.genesis.header,
            1,
            p.genesis.header.time + 600,
            &TestKey::new(1).lock(),
            Amount::ZERO,
            vec![pay],
        );
        (b, vec![TestKey::new(3).lock()])
    }

    #[test]
    fn chain_matches_the_spec_formula() {
        let prev = Hash256::from_bytes([1; 32]);
        let (a, b) = (filter_hash(b"a"), filter_hash(b"b"));
        let first = filter_header(&a, &prev);
        assert_eq!(chain(prev, &[a, b]), vec![first, filter_header(&b, &first)]);
        assert_eq!(chain(prev, &[]), Vec::<Hash256>::new());
    }

    #[test]
    fn first_difference_finds_the_position() {
        assert_eq!(first_difference(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(first_difference(&[1, 2, 3], &[1, 5, 3]), Some(1));
        assert_eq!(first_difference(&[1, 2], &[1, 2, 3]), Some(2));
    }

    #[test]
    fn the_real_filter_is_plausible() {
        let (b, spent) = block();
        let f = build(&b.hash(), &elements(&b, &spent));
        assert_eq!(plausible(&b, &f), Ok(()));
        // Without the spent lock it is still plausible: what a block spends is not in it.
        let f = build(&b.hash(), &elements(&b, &[]));
        assert_eq!(plausible(&b, &f), Ok(()));
    }

    #[test]
    fn a_filter_without_a_created_lock_is_implausible() {
        let (b, spent) = block();
        let mut els = elements(&b, &spent);
        let gone = TestKey::new(4).lock().encode();
        els.retain(|e| *e != gone);
        // Another element in its place keeps the count right.
        els.push(TestKey::new(9).lock().encode());
        els.sort_unstable();
        let f = build(&b.hash(), &els);
        assert_eq!(plausible(&b, &f), Err(Implausible::MissingLock));
    }

    #[test]
    fn a_filter_with_too_many_elements_is_implausible() {
        let (b, spent) = block();
        let mut els = elements(&b, &spent);
        els.push(TestKey::new(8).lock().encode());
        els.push(TestKey::new(9).lock().encode());
        els.sort_unstable();
        let f = build(&b.hash(), &els);
        assert_eq!(
            plausible(&b, &f),
            Err(Implausible::Count {
                n: 6,
                min: 3,
                max: 4
            })
        );
        assert_eq!(plausible(&b, &[0xFD]), Err(Implausible::Malformed));
    }

    #[test]
    fn majority_needs_strictly_more_than_the_rest() {
        assert_eq!(majority(&[2, 1]), Some(0));
        assert_eq!(majority(&[1, 3]), Some(1));
        assert_eq!(majority(&[1, 1]), None);
        assert_eq!(majority(&[2, 1, 1]), None);
        assert_eq!(majority(&[3, 1, 1]), Some(0));
        assert_eq!(majority(&[1]), Some(0));
        assert_eq!(majority(&[]), None);
    }

    #[test]
    fn store_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = FilterHeaders::open(dir.path(), Network::Regtest).unwrap();
        assert_eq!(f.last(), None);
        let hs = chain(Hash256::ZERO, &[filter_hash(b"x"), filter_hash(b"y")]);
        let blocks = [
            BlockHash(Hash256::from_bytes([1; 32])),
            BlockHash(Hash256::from_bytes([2; 32])),
        ];
        f.append(&[(blocks[0], hs[0]), (blocks[1], hs[1])]).unwrap();
        drop(f);
        let mut f = FilterHeaders::open(dir.path(), Network::Regtest).unwrap();
        assert_eq!(f.last(), Some(1));
        assert_eq!(f.get(1).unwrap(), Some(hs[1]));
        assert_eq!(f.block_of(1).unwrap(), Some(blocks[1]));
        assert_eq!(f.get(2).unwrap(), None);
        // Kept only while each entry's block is still the chain's at that height.
        f.keep_matching(|h| Ok(if h == 0 { Some(blocks[0]) } else { None }))
            .unwrap();
        assert_eq!(f.last(), Some(0));
        assert!(FilterHeaders::open(dir.path(), Network::Devnet).is_err());
    }
}
