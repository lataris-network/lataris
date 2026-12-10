//! Transaction inclusion proofs ([RPC-1]): a block header and a BIP37-style partial merkle tree over
//! the block's txids, shaped as the [HASH-4] tree is (an odd last node is carried up, never
//! duplicated).
//!
//! Encoding: `header (120 bytes) ‖ tx_count: u32 ‖ Vec<Hash256> ‖ flags: Bytes`, the flag bits
//! packed least significant bit first, unused bits of the last byte zero.

use ltr_crypto::{Hash256, merkle_node};
use ltr_primitives::BlockHeader;
use ltr_primitives::block::MAX_BLOCK_TXS;
use ltr_primitives::encode::{
    Decode, DecodeError, Encode, Reader, write_compact_size, write_var_bytes,
};

/// Why a proof does not prove anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofError {
    /// The tree claims no transactions, or more than a block may hold.
    Count(u32),
    /// More hashes than transactions.
    TooManyHashes,
    /// The traversal needed a flag bit that is not there.
    OutOfBits,
    /// The traversal needed a hash that is not there.
    OutOfHashes,
    /// Two sibling subtrees with the same hash: a duplicated subtree (the CVE-2012-2459 shape).
    DuplicateSibling,
    /// Hashes left over after the traversal.
    UnusedHashes,
    /// Flag bytes, or set padding bits, left over after the traversal.
    UnusedBits,
    /// An inner node with flag bit 1 and no proven txid below it: the writer gives such a
    /// node bit 0 and its hash, so a proof has one encoding.
    NonCanonical,
}

impl std::fmt::Display for ProofError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Count(n) => write!(f, "the proof claims {n} transactions"),
            Self::TooManyHashes => f.write_str("more hashes than transactions"),
            Self::OutOfBits => f.write_str("the proof ran out of flag bits"),
            Self::OutOfHashes => f.write_str("the proof ran out of hashes"),
            Self::DuplicateSibling => f.write_str(
                "two sibling hashes are equal (a duplicated subtree, as in CVE-2012-2459)",
            ),
            Self::UnusedHashes => f.write_str("the proof has hashes it does not use"),
            Self::UnusedBits => f.write_str("the proof has flag bits it does not use"),
            Self::NonCanonical => {
                f.write_str("the proof descends into a subtree that proves no transaction")
            }
        }
    }
}

impl std::error::Error for ProofError {}

/// A partial merkle tree: the hashes and flag bits of a depth-first walk ([RPC-1]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialTree {
    /// Transactions in the block.
    pub total: u32,
    /// The hashes the walk needs, in walk order.
    pub hashes: Vec<Hash256>,
    /// The flag bits, packed.
    pub flags: Vec<u8>,
}

/// Nodes at `height` above the leaves of a tree of `total` leaves.
fn width(total: u32, height: u32) -> u64 {
    if height >= 63 {
        return u64::from(total > 0);
    }
    (u64::from(total) + (1u64 << height) - 1) >> height
}

fn tree_height(total: u32) -> u32 {
    let mut h = 0;
    while width(total, h) > 1 {
        h += 1;
    }
    h
}

/// The hash of the node at (`height`, `pos`): [HASH-4], an odd last node carried up.
fn node_hash(leaves: &[Hash256], total: u32, height: u32, pos: u64) -> Hash256 {
    if height == 0 {
        return usize::try_from(pos)
            .ok()
            .and_then(|i| leaves.get(i))
            .copied()
            .unwrap_or(Hash256::ZERO);
    }
    let left = node_hash(leaves, total, height - 1, pos * 2);
    if pos * 2 + 1 < width(total, height - 1) {
        merkle_node(&left, &node_hash(leaves, total, height - 1, pos * 2 + 1))
    } else {
        left
    }
}

struct Builder<'a> {
    leaves: &'a [Hash256],
    matched: &'a [bool],
    total: u32,
    hashes: Vec<Hash256>,
    bits: Vec<bool>,
}

impl Builder<'_> {
    fn walk(&mut self, height: u32, pos: u64) {
        let first = pos << height;
        let end = ((pos + 1) << height).min(u64::from(self.total));
        let any = (first..end).any(|i| {
            usize::try_from(i)
                .ok()
                .and_then(|i| self.matched.get(i))
                .copied()
                .unwrap_or(false)
        });
        self.bits.push(any);
        if height == 0 || !any {
            self.hashes
                .push(node_hash(self.leaves, self.total, height, pos));
        } else {
            self.walk(height - 1, pos * 2);
            if pos * 2 + 1 < width(self.total, height - 1) {
                self.walk(height - 1, pos * 2 + 1);
            }
        }
    }
}

struct Walker<'a> {
    tree: &'a PartialTree,
    bit: usize,
    hash: usize,
    matches: Vec<(u32, Hash256)>,
}

impl Walker<'_> {
    fn next_bit(&mut self) -> Result<bool, ProofError> {
        let byte = self
            .tree
            .flags
            .get(self.bit / 8)
            .ok_or(ProofError::OutOfBits)?;
        let b = byte >> (self.bit % 8) & 1 == 1;
        self.bit += 1;
        Ok(b)
    }

    fn next_hash(&mut self) -> Result<Hash256, ProofError> {
        let h = *self
            .tree
            .hashes
            .get(self.hash)
            .ok_or(ProofError::OutOfHashes)?;
        self.hash += 1;
        Ok(h)
    }

    fn walk(&mut self, height: u32, pos: u64) -> Result<Hash256, ProofError> {
        let parent_of_match = self.next_bit()?;
        if height == 0 || !parent_of_match {
            let h = self.next_hash()?;
            if height == 0 && parent_of_match {
                let index = u32::try_from(pos).map_err(|_| ProofError::OutOfHashes)?;
                self.matches.push((index, h));
            }
            return Ok(h);
        }
        let matched_before = self.matches.len();
        let left = self.walk(height - 1, pos * 2)?;
        let hash = if pos * 2 + 1 < width(self.tree.total, height - 1) {
            let right = self.walk(height - 1, pos * 2 + 1)?;
            if right == left {
                return Err(ProofError::DuplicateSibling);
            }
            merkle_node(&left, &right)
        } else {
            left
        };
        if self.matches.len() == matched_before {
            return Err(ProofError::NonCanonical);
        }
        Ok(hash)
    }
}

impl PartialTree {
    /// The tree over `txids` that proves those with `matched` set. `matched` is as long as
    /// `txids`; a missing flag counts as not matched.
    pub fn build(txids: &[Hash256], matched: &[bool]) -> Self {
        let total = u32::try_from(txids.len()).unwrap_or(u32::MAX);
        let mut b = Builder {
            leaves: txids,
            matched,
            total,
            hashes: Vec::new(),
            bits: Vec::new(),
        };
        if total > 0 {
            b.walk(tree_height(total), 0);
        }
        let mut flags = vec![0u8; b.bits.len().div_ceil(8)];
        for (i, bit) in b.bits.iter().enumerate() {
            if *bit && let Some(byte) = flags.get_mut(i / 8) {
                *byte |= 1 << (i % 8);
            }
        }
        Self {
            total,
            hashes: b.hashes,
            flags,
        }
    }

    /// Walk the tree: its merkle root and the matched txids with their positions in the block.
    pub fn extract(&self) -> Result<(Hash256, Vec<(u32, Hash256)>), ProofError> {
        if self.total == 0 || usize::try_from(self.total).map_or(true, |t| t > MAX_BLOCK_TXS) {
            return Err(ProofError::Count(self.total));
        }
        if self.hashes.len() > usize::try_from(self.total).unwrap_or(usize::MAX) {
            return Err(ProofError::TooManyHashes);
        }
        let mut w = Walker {
            tree: self,
            bit: 0,
            hash: 0,
            matches: Vec::new(),
        };
        let root = w.walk(tree_height(self.total), 0)?;
        if w.hash != self.hashes.len() {
            return Err(ProofError::UnusedHashes);
        }
        if w.bit.div_ceil(8) != self.flags.len() {
            return Err(ProofError::UnusedBits);
        }
        // Padding bits of the last byte are zero, so a proof has one encoding.
        if let Some(last) = self.flags.last()
            && !w.bit.is_multiple_of(8)
            && last >> (w.bit % 8) != 0
        {
            return Err(ProofError::UnusedBits);
        }
        Ok((root, w.matches))
    }
}

/// A block header with a partial merkle tree of its txids ([RPC-1]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxOutProof {
    /// The block's header.
    pub header: BlockHeader,
    /// The tree.
    pub tree: PartialTree,
}

impl Encode for TxOutProof {
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.header.encode_to(out);
        out.extend_from_slice(&self.tree.total.to_le_bytes());
        write_compact_size(out, self.tree.hashes.len() as u64);
        for h in &self.tree.hashes {
            h.encode_to(out);
        }
        write_var_bytes(out, &self.tree.flags);
    }
}

impl Decode for TxOutProof {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let header = BlockHeader::decode_from(r)?;
        let total = r.u32()?;
        let n = r.length("proof hashes", MAX_BLOCK_TXS)?;
        let hashes = (0..n).map(|_| r.hash()).collect::<Result<Vec<_>, _>>()?;
        // A tree of MAX_BLOCK_TXS leaves has fewer than 2 × MAX_BLOCK_TXS nodes, one bit each.
        let flags = r.var_bytes("proof flags", MAX_BLOCK_TXS / 4 + 1)?;
        Ok(Self {
            header,
            tree: PartialTree {
                total,
                hashes,
                flags,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_crypto::{merkle_root, sha256};

    fn leaves(n: u8) -> Vec<Hash256> {
        (0..n).map(|i| sha256(&[i])).collect()
    }

    #[test]
    fn every_subset_of_small_trees_round_trips_to_the_merkle_root() {
        // covers: [RPC-1] [HASH-4]
        for n in 1..=13u8 {
            let l = leaves(n);
            let root = merkle_root(&l).unwrap();
            for mask in 0..(1u32 << n) {
                let matched: Vec<bool> = (0..n).map(|i| mask >> i & 1 == 1).collect();
                let tree = PartialTree::build(&l, &matched);
                let (got, matches) = tree.extract().unwrap();
                assert_eq!(got, root, "n={n} mask={mask:b}");
                let want: Vec<(u32, Hash256)> = (0..n)
                    .filter(|i| matched[usize::from(*i)])
                    .map(|i| (u32::from(i), l[usize::from(i)]))
                    .collect();
                assert_eq!(matches, want);
                // And through the encoding.
                let proof = TxOutProof {
                    header: BlockHeader {
                        version: 1,
                        prev_hash: ltr_primitives::BlockHash::ZERO,
                        merkle_root: root,
                        witness_root: Hash256::ZERO,
                        time: 0,
                        bits: 0,
                        nonce: 0,
                    },
                    tree,
                };
                let back = ltr_primitives::decode::<TxOutProof>(&proof.encode()).unwrap();
                assert_eq!(back, proof);
            }
        }
    }

    #[test]
    fn a_duplicated_last_subtree_is_refused() {
        // covers: [RPC-1]
        // CVE-2012-2459, the duplicated-last-leaf ambiguity: in a tree that duplicates the last
        // leaf, [a, b, c] and [a, b, c, c] share a root. Here a proof that walks two equal
        // siblings is refused whatever root it reaches.
        let l = leaves(3);
        let c = l[2];
        let mut dup = l.clone();
        dup.push(c);
        let tree = PartialTree::build(&dup, &[false, false, true, true]);
        assert_eq!(tree.extract(), Err(ProofError::DuplicateSibling));
        // The honest three-leaf proof of c is fine, and its root is the block's.
        let honest = PartialTree::build(&l, &[false, false, true]);
        assert_eq!(honest.extract().unwrap().0, merkle_root(&l).unwrap());
        assert_ne!(merkle_root(&dup), merkle_root(&l));
    }

    #[test]
    fn malformed_trees_are_refused() {
        // covers: [RPC-1]
        let l = leaves(5);
        let good = PartialTree::build(&l, &[false, true, false, false, true]);
        assert!(good.extract().is_ok());
        let with = |f: &dyn Fn(&mut PartialTree)| {
            let mut t = good.clone();
            f(&mut t);
            t.extract()
        };
        assert_eq!(with(&|t| t.total = 0), Err(ProofError::Count(0)));
        assert_eq!(
            with(&|t| t.total = u32::MAX),
            Err(ProofError::Count(u32::MAX))
        );
        assert_eq!(with(&|t| t.total = 1), Err(ProofError::TooManyHashes));
        assert_eq!(
            with(&|t| t.hashes.push(Hash256::ZERO)),
            Err(ProofError::UnusedHashes)
        );
        assert_eq!(
            with(&|t| {
                t.hashes.pop();
            }),
            Err(ProofError::OutOfHashes)
        );
        assert_eq!(with(&|t| t.flags.push(0)), Err(ProofError::UnusedBits));
        assert_eq!(with(&|t| t.flags.clear()), Err(ProofError::OutOfBits));
        assert_eq!(
            with(&|t| {
                if let Some(b) = t.flags.last_mut() {
                    *b |= 0x80;
                }
            }),
            Err(ProofError::UnusedBits)
        );
        // Found by the node-ops review: bit 1 on an inner node with nothing proven below it was
        // accepted, so one (block, txids) had many encodings. Two leaves, nothing proven:
        let two = leaves(2);
        let (a, b) = (two[0], two[1]);
        let canonical = PartialTree::build(&two, &[false, false]);
        assert_eq!(canonical.hashes, vec![merkle_root(&two).unwrap()]);
        assert_eq!(
            canonical.extract(),
            Ok((merkle_root(&two).unwrap(), vec![]))
        );
        let expanded = PartialTree {
            total: 2,
            hashes: vec![a, b],
            flags: vec![0b001],
        };
        assert_eq!(expanded.extract(), Err(ProofError::NonCanonical));
        // The same expansion of an unproven subtree inside a real proof.
        let four = leaves(4);
        let proof = PartialTree::build(&four, &[true, false, false, false]);
        assert_eq!(proof.flags, vec![0b0111]);
        let mut hashes = proof.hashes.clone();
        let right = hashes.pop().unwrap();
        assert_eq!(right, merkle_node(&four[2], &four[3]));
        hashes.extend([four[2], four[3]]);
        let padded = PartialTree {
            total: 4,
            hashes,
            flags: vec![0b10111],
        };
        assert_eq!(padded.extract(), Err(ProofError::NonCanonical));
        // A different count reshapes the tree: the root no longer matches the block's.
        let reshaped = with(&|t| t.total = 6);
        assert!(reshaped.map_or(true, |(r, _)| r != merkle_root(&l).unwrap()));
    }
}
