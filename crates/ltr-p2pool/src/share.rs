//! A share and its share data: encodings, limits, the commitment and the coinbase witness item (§5.1, §5.2).
//!
//! Decoding consumes its input exactly ([SER-5]) and refuses every field outside the ranges of §5.1, so a share that
//! decodes needs no further range check.

use ltr_crypto::Hash256;
use ltr_primitives::encode::{write_compact_size, write_var_bytes};
use ltr_primitives::{
    BlockHeader, Decode, DecodeError, Encode, HEADER_SIZE, OutputLock, Reader, decode,
};

use crate::ShareId;
use crate::hash;
use crate::params::{
    LOCK_VERSIONS, MAX_BRANCH, MAX_SHARE_MESSAGE, MAX_UNCLES, MAX_WITNESS_ITEM, MIN_WITNESS_ITEM,
};
use crate::target::Schedule;

/// The witness item's first bytes: `"LTRP"` and the version 1 (§5.2).
pub const WITNESS_TAG: [u8; 5] = *b"LTRP\x01";
/// The longest extranonce: 100 − 37 bytes (§5.2).
pub const MAX_EXTRANONCE: usize = MAX_WITNESS_ITEM - MIN_WITNESS_ITEM;
/// The share data's version.
pub const SHARE_DATA_VERSION: u8 = 1;

/// A payout lock: a version of §5.1 and a 32-byte program. Ordered as its 34-byte encoding
/// (`version ‖ 0x20 ‖ program`), as bytes (§6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PayoutLock {
    /// 0x01, 0x02 or 0x05.
    version: u8,
    /// The 32-byte program.
    program: [u8; 32],
}

impl PayoutLock {
    /// A payout lock, if `version` is one of §5.1's.
    pub fn new(version: u8, program: [u8; 32]) -> Option<Self> {
        LOCK_VERSIONS
            .contains(&version)
            .then_some(Self { version, program })
    }

    /// The payout lock of an output lock, if it is one (a version of §5.1 and a 32-byte program).
    pub fn from_output_lock(lock: &OutputLock) -> Option<Self> {
        Self::new(lock.version, lock.program.as_slice().try_into().ok()?)
    }

    /// The version.
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The program.
    pub const fn program(&self) -> &[u8; 32] {
        &self.program
    }

    /// The output lock it is.
    pub fn to_output_lock(&self) -> OutputLock {
        OutputLock {
            version: self.version,
            program: self.program.to_vec(),
        }
    }

    /// The 34-byte encoding.
    pub fn to_bytes(&self) -> [u8; 34] {
        let mut out = [0u8; 34];
        let (head, tail) = out.split_at_mut(2);
        head.copy_from_slice(&[self.version, 32]);
        tail.copy_from_slice(&self.program);
        out
    }
}

impl Encode for PayoutLock {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_bytes());
    }
}

impl Decode for PayoutLock {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let version = r.u8()?;
        if !LOCK_VERSIONS.contains(&version) {
            return Err(DecodeError::Invalid("payout lock version"));
        }
        if r.compact_size()? != 32 {
            return Err(DecodeError::Invalid("payout program length"));
        }
        Ok(Self {
            version,
            program: r.array()?,
        })
    }
}

/// The share data a share's coinbase commits to (§5.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareData {
    /// The parent share's id; for the first share, the chain id.
    pub parent: ShareId,
    /// The parent's height + 1.
    pub height: u64,
    /// 0 to 4 share ids, strictly ascending.
    pub uncles: Vec<ShareId>,
    /// Where the share's own work is paid.
    pub payout: PayoutLock,
    /// What the coinbase pays in total, in units: at least 1.
    pub coinbase_value: u64,
    /// The share target, compact.
    pub share_bits: u32,
    /// How many seconds the chain is behind §5.3's schedule before this share, negative when it is ahead. It alone gives the
    /// share's target, so a chain whose beginning nobody keeps can still be checked.
    pub behind: i32,
    /// The latest header time of all shares before this one; for the first share, its own header's.
    pub latest_time: u64,
}

impl ShareData {
    /// The encoding's length: 100 bytes and 32 for each uncle.
    pub fn encoded_len(&self) -> usize {
        100 + 32 * self.uncles.len()
    }

    /// What its target is computed from, and its child's.
    pub fn schedule(&self) -> Schedule {
        Schedule {
            behind: self.behind,
            latest_time: self.latest_time,
        }
    }
}

impl Encode for ShareData {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.push(SHARE_DATA_VERSION);
        out.extend_from_slice(self.parent.as_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        write_compact_size(out, self.uncles.len() as u64);
        for u in &self.uncles {
            out.extend_from_slice(u.as_bytes());
        }
        self.payout.encode_to(out);
        out.extend_from_slice(&self.coinbase_value.to_le_bytes());
        out.extend_from_slice(&self.share_bits.to_le_bytes());
        out.extend_from_slice(&self.behind.to_le_bytes());
        out.extend_from_slice(&self.latest_time.to_le_bytes());
    }
}

impl Decode for ShareData {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        if r.u8()? != SHARE_DATA_VERSION {
            return Err(DecodeError::Invalid("share data version"));
        }
        let parent = r.hash()?;
        let height = r.u64()?;
        let n = r.length("uncles", MAX_UNCLES)?;
        let mut uncles: Vec<Hash256> = Vec::with_capacity(n);
        for _ in 0..n {
            let u = r.hash()?;
            if uncles
                .last()
                .is_some_and(|prev| prev.as_bytes() >= u.as_bytes())
            {
                return Err(DecodeError::Invalid("uncles not strictly ascending"));
            }
            uncles.push(u);
        }
        let payout = PayoutLock::decode_from(r)?;
        let coinbase_value = r.u64()?;
        if coinbase_value == 0 {
            return Err(DecodeError::Invalid("coinbase value 0"));
        }
        Ok(Self {
            parent,
            height,
            uncles,
            payout,
            coinbase_value,
            share_bits: r.u32()?,
            behind: i32::from_le_bytes(r.array()?),
            latest_time: r.u64()?,
        })
    }
}

/// A share as sent (§5.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Share {
    /// A Lataris header.
    pub header: BlockHeader,
    /// The share data.
    pub data: ShareData,
    /// The coinbase's witness item, 37 to 100 bytes.
    pub cb_witness: Vec<u8>,
    /// The coinbase txid's merkle path to `merkle_root`, leaf end first.
    pub txid_branch: Vec<Hash256>,
    /// The coinbase wtxid's merkle path to `witness_root`, leaf end first.
    pub wtxid_branch: Vec<Hash256>,
}

impl Share {
    /// The share id: the header's block id ([HASH-3]).
    pub fn id(&self) -> ShareId {
        self.header.hash().0
    }

    /// The encoding's length.
    pub fn encoded_len(&self) -> usize {
        let branches = 2 + 32 * (self.txid_branch.len() + self.wtxid_branch.len());
        HEADER_SIZE + self.data.encoded_len() + 1 + self.cb_witness.len() + branches
    }
}

impl Encode for Share {
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.header.encode_to(out);
        self.data.encode_to(out);
        write_var_bytes(out, &self.cb_witness);
        for branch in [&self.txid_branch, &self.wtxid_branch] {
            write_compact_size(out, branch.len() as u64);
            for h in branch {
                out.extend_from_slice(h.as_bytes());
            }
        }
    }
}

fn hashes(r: &mut Reader<'_>, what: &'static str, cap: usize) -> Result<Vec<Hash256>, DecodeError> {
    let n = r.length(what, cap)?;
    let mut out = Vec::with_capacity(n.min(r.remaining() / 32));
    for _ in 0..n {
        out.push(r.hash()?);
    }
    Ok(out)
}

impl Decode for Share {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let header = BlockHeader::decode_from(r)?;
        let data = ShareData::decode_from(r)?;
        let cb_witness = r.var_bytes("coinbase witness item", MAX_WITNESS_ITEM)?;
        if cb_witness.len() < MIN_WITNESS_ITEM {
            return Err(DecodeError::Invalid(
                "coinbase witness item shorter than 37 bytes",
            ));
        }
        let txid_branch = hashes(r, "txid branch", MAX_BRANCH)?;
        let wtxid_branch = hashes(r, "wtxid branch", MAX_BRANCH)?;
        if txid_branch.len() != wtxid_branch.len() {
            return Err(DecodeError::Invalid("branches of different lengths"));
        }
        Ok(Self {
            header,
            data,
            cb_witness,
            txid_branch,
            wtxid_branch,
        })
    }
}

/// Decode a share message: one over [`MAX_SHARE_MESSAGE`] bytes is refused before anything is read, and the rest
/// is decoded exactly ([SER-5]).
pub fn decode_message(bytes: &[u8]) -> Result<Share, DecodeError> {
    if bytes.len() > MAX_SHARE_MESSAGE {
        return Err(DecodeError::OverCap {
            what: "share message",
            len: bytes.len() as u64,
            cap: MAX_SHARE_MESSAGE as u64,
        });
    }
    decode(bytes)
}

/// `c = TaggedHash("LTR/p2pshare", chain id ‖ ShareData)` (§5.2).
pub fn commitment(chain_id: &Hash256, data: &ShareData) -> Hash256 {
    hash::tagged(hash::SHARE, &[chain_id.as_bytes(), &data.encode()])
}

/// The coinbase witness item `"LTRP" ‖ 0x01 ‖ c ‖ extranonce` (§5.2); `None` for an extranonce over 63 bytes.
pub fn witness_item(chain_id: &Hash256, data: &ShareData, extranonce: &[u8]) -> Option<Vec<u8>> {
    if extranonce.len() > MAX_EXTRANONCE {
        return None;
    }
    let mut out = Vec::with_capacity(MIN_WITNESS_ITEM + extranonce.len());
    out.extend_from_slice(&WITNESS_TAG);
    out.extend_from_slice(commitment(chain_id, data).as_bytes());
    out.extend_from_slice(extranonce);
    Some(out)
}

/// Whether a witness item begins with `"LTRP" ‖ 0x01 ‖ c` for this share data.
pub fn item_commits_to(item: &[u8], chain_id: &Hash256, data: &ShareData) -> bool {
    item.get(..5) == Some(&WITNESS_TAG[..])
        && item.get(5..37) == Some(&commitment(chain_id, data).as_bytes()[..])
}
