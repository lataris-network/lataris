//! Block headers and blocks (SPEC §6).

use ltr_crypto::{merkle_root, sha256d};

use crate::encode::{Decode, DecodeError, Encode, Reader, compact_size_len, write_vec};
use crate::ids::BlockHash;
use crate::transaction::Transaction;

/// Encoded header size in bytes.
pub const HEADER_SIZE: usize = 120;
/// Maximum transactions in one block (decode cap).
pub const MAX_BLOCK_TXS: usize = 100_000;
/// Smallest possible encoded transaction, used to bound pre-allocation.
const MIN_TX_SIZE: usize = 4 + 1 + 1 + 8;

/// A block header (120 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockHeader {
    /// Block version.
    pub version: u32,
    /// Hash of the previous block's header.
    pub prev_hash: BlockHash,
    /// Merkle root of the txids ([BLK-3]).
    pub merkle_root: ltr_crypto::Hash256,
    /// Merkle root of the wtxids ([BLK-3]).
    pub witness_root: ltr_crypto::Hash256,
    /// Unix time in seconds.
    pub time: u64,
    /// Compact proof-of-work target ([BLK-1]).
    pub bits: u32,
    /// Proof-of-work nonce.
    pub nonce: u64,
}

impl BlockHeader {
    /// The 120-byte encoding.
    pub fn to_bytes(&self) -> [u8; HEADER_SIZE] {
        let mut out = [0u8; HEADER_SIZE];
        let mut v = Vec::with_capacity(HEADER_SIZE);
        self.encode_to(&mut v);
        out.copy_from_slice(&v);
        out
    }

    /// Block hash: `SHA256d(header)` ([HASH-3]).
    pub fn hash(&self) -> BlockHash {
        BlockHash(sha256d(&self.to_bytes()))
    }
}

impl Encode for BlockHeader {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.version.to_le_bytes());
        self.prev_hash.encode_to(out);
        self.merkle_root.encode_to(out);
        self.witness_root.encode_to(out);
        out.extend_from_slice(&self.time.to_le_bytes());
        out.extend_from_slice(&self.bits.to_le_bytes());
        out.extend_from_slice(&self.nonce.to_le_bytes());
    }
}

impl Decode for BlockHeader {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            version: r.u32()?,
            prev_hash: BlockHash::decode_from(r)?,
            merkle_root: r.hash()?,
            witness_root: r.hash()?,
            time: r.u64()?,
            bits: r.u32()?,
            nonce: r.u64()?,
        })
    }
}

/// A block: header and transactions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The header.
    pub header: BlockHeader,
    /// Transactions; the first is the coinbase ([BLK-2]).
    pub txs: Vec<Transaction>,
}

impl Block {
    /// The block hash.
    pub fn hash(&self) -> BlockHash {
        self.header.hash()
    }

    /// Merkle root of the txids, `None` with no transactions.
    pub fn compute_merkle_root(&self) -> Option<ltr_crypto::Hash256> {
        let ids: Vec<_> = self.txs.iter().map(|t| t.txid().0).collect();
        merkle_root(&ids)
    }

    /// Merkle root of the wtxids, `None` with no transactions.
    pub fn compute_witness_root(&self) -> Option<ltr_crypto::Hash256> {
        let ids: Vec<_> = self.txs.iter().map(|t| t.wtxid().0).collect();
        merkle_root(&ids)
    }

    /// Block weight ([BLK-4]): transaction weights plus 4 × (header + tx count).
    pub fn weight(&self) -> u64 {
        let overhead = (HEADER_SIZE + compact_size_len(self.txs.len() as u64)) as u64;
        4 * overhead + self.txs.iter().map(Transaction::weight).sum::<u64>()
    }
}

impl Encode for Block {
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.header.encode_to(out);
        write_vec(out, &self.txs);
    }
}

impl Decode for Block {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let header = BlockHeader::decode_from(r)?;
        let txs = r.vec("block transactions", MAX_BLOCK_TXS, MIN_TX_SIZE)?;
        Ok(Self { header, txs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::decode;
    use crate::testutil::arb_transaction;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn block_round_trip(txs in proptest::collection::vec(arb_transaction(), 1..4),
                            time in any::<u64>(), nonce in any::<u64>(), bits in any::<u32>()) {
            let mut block = Block {
                header: BlockHeader {
                    version: 1, prev_hash: BlockHash::ZERO,
                    merkle_root: ltr_crypto::Hash256::ZERO, witness_root: ltr_crypto::Hash256::ZERO,
                    time, bits, nonce,
                },
                txs,
            };
            block.header.merkle_root = block.compute_merkle_root().expect("non-empty");
            block.header.witness_root = block.compute_witness_root().expect("non-empty");
            let wire = block.encode();
            prop_assert_eq!(decode::<Block>(&wire), Ok(block.clone()));
            prop_assert_eq!(block.header.to_bytes().len(), HEADER_SIZE);
            prop_assert_eq!(decode::<BlockHeader>(&block.header.to_bytes()), Ok(block.header));
        }
    }

    #[test]
    fn header_layout() {
        let h = BlockHeader {
            version: 1,
            prev_hash: BlockHash::ZERO,
            merkle_root: ltr_crypto::Hash256::ZERO,
            witness_root: ltr_crypto::Hash256::ZERO,
            time: 0x0102_0304_0506_0708,
            bits: 0x207F_FFFF,
            nonce: 9,
        };
        let b = h.to_bytes();
        assert_eq!(&b[0..4], &[1, 0, 0, 0]);
        assert_eq!(&b[100..108], &0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(&b[108..112], &0x207F_FFFFu32.to_le_bytes());
        assert_eq!(&b[112..120], &9u64.to_le_bytes());
    }
}
