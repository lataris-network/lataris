//! Block-index entries and their persistent encoding.

use ltr_consensus::pow::U256;
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader};
use ltr_primitives::{BlockHash, BlockHeader};
use ltr_storage::FilePos;

/// The block's transactions are stored.
pub const HAVE_DATA: u8 = 1;
/// The block has been connected successfully at least once.
pub const VALID: u8 = 2;
/// The block itself is invalid.
pub const FAILED: u8 = 4;
/// An ancestor is invalid.
pub const FAILED_CHILD: u8 = 8;
/// Invalid because the operator said so (RPC `invalidateblock`), not by a consensus rule; set
/// together with [`FAILED`].
pub const MANUAL: u8 = 16;
/// The block was stored and connected, and its data or undo data has since been deleted by
/// pruning ([CHAIN-5]). [`HAVE_DATA`] stays set, so the chain above it stays linked.
pub const PRUNED: u8 = 32;
/// The block's witnesses were judged, when it was connected or since, by a release that records the
/// heights of the rules it judges by ([CHAIN-8]). Set only at or above such a height; a release from
/// before the record connects blocks without it.
pub const JUDGED: u8 = 64;

/// What the node knows about one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntry {
    /// Block hash.
    pub hash: BlockHash,
    /// Header.
    pub header: BlockHeader,
    /// Height (genesis = 0).
    pub height: u32,
    /// Cumulative work up to and including this block ([CHAIN-1]).
    pub chainwork: U256,
    /// Status bits ([`HAVE_DATA`], [`VALID`], [`FAILED`], [`FAILED_CHILD`], [`MANUAL`],
    /// [`PRUNED`], [`JUDGED`]).
    pub status: u8,
    /// Arrival order; earlier wins ties in chain selection.
    pub seq: u64,
    /// Number of transactions (0 when unknown).
    pub tx_count: u32,
    /// Where the block is stored.
    pub data_pos: Option<FilePos>,
    /// Where its undo data is stored (once connected).
    pub undo_pos: Option<FilePos>,
}

impl BlockEntry {
    /// The block data is stored.
    pub const fn has_data(&self) -> bool {
        self.status & HAVE_DATA != 0
    }

    /// Pruning deleted its data or undo data ([CHAIN-5]).
    pub const fn is_pruned(&self) -> bool {
        self.status & PRUNED != 0
    }

    /// The block or an ancestor is invalid.
    pub const fn is_failed(&self) -> bool {
        self.status & (FAILED | FAILED_CHILD) != 0
    }
}

fn write_pos(out: &mut Vec<u8>, pos: Option<FilePos>) {
    match pos {
        Some(p) => {
            out.push(1);
            out.extend_from_slice(&p.to_bytes());
        }
        None => out.push(0),
    }
}

fn read_pos(r: &mut Reader<'_>) -> Result<Option<FilePos>, DecodeError> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(FilePos::from_bytes(&r.array()?))),
        _ => Err(DecodeError::Invalid("file position flag")),
    }
}

impl Encode for BlockEntry {
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.header.encode_to(out);
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.chainwork.to_be_bytes::<32>());
        out.push(self.status);
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.tx_count.to_le_bytes());
        write_pos(out, self.data_pos);
        write_pos(out, self.undo_pos);
    }
}

impl Decode for BlockEntry {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let header = BlockHeader::decode_from(r)?;
        Ok(Self {
            hash: header.hash(),
            header,
            height: r.u32()?,
            chainwork: U256::from_be_bytes(r.array::<32>()?),
            status: r.u8()?,
            seq: r.u64()?,
            tx_count: r.u32()?,
            data_pos: read_pos(r)?,
            undo_pos: read_pos(r)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_primitives::decode;

    #[test]
    fn round_trip() {
        let p = ltr_consensus::params(ltr_primitives::Network::Regtest);
        let e = BlockEntry {
            hash: p.genesis_hash,
            header: p.genesis.header,
            height: 0,
            chainwork: U256::from_limbs([5, 6, 7, 8]),
            status: HAVE_DATA | VALID,
            seq: 9,
            tx_count: 1,
            data_pos: Some(FilePos {
                file: 1,
                offset: 2,
                len: 3,
            }),
            undo_pos: None,
        };
        assert_eq!(decode::<BlockEntry>(&e.encode()), Ok(e));
    }
}
