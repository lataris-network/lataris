//! UTXO snapshot files ([CHAIN-6]): `dumptxoutset` writes them, `loadtxoutset` reads them.
//!
//! Layout, integers little-endian:
//!
//! ```text
//! magic "LTRUTXO\0" (8) ‖ version u16 (= 1) ‖ network magic (4) ‖ base block hash (32)
//!   ‖ base height u32 ‖ coin count u64
//! ‖ coin count × (outpoint (36) ‖ coin), in strictly increasing order of the outpoint bytes
//! ‖ SHA-256 of the coin records (32)
//! ```
//!
//! A coin record is exactly the key and value the UTXO set stores (`txid ‖ vout u32`, then
//! `height u32 ‖ is_coinbase u8 ‖ value u64 ‖ lock version u8 ‖ program length ‖ program`), so the
//! trailer is the hash `gettxoutsetinfo` reports as `hash_serialized` for the base block. Given
//! a UTXO set there is exactly one file: the order is fixed, every record must re-encode to the
//! same bytes, and nothing may follow the trailer.

use std::io::{self, Read};

use ltr_consensus::Coin;
use ltr_crypto::Hash256;
use ltr_primitives::encode::Encode;
use ltr_primitives::lock::MAX_PROGRAM_LEN;
use ltr_primitives::{BlockHash, decode};

use crate::error::ChainError;

/// First bytes of every snapshot file.
pub const SNAPSHOT_MAGIC: [u8; 8] = *b"LTRUTXO\0";
/// The format version this build writes and reads.
pub const SNAPSHOT_VERSION: u16 = 1;
/// Bytes before the first coin record.
pub const HEADER_LEN: usize = 8 + 2 + 4 + 32 + 4 + 8;
/// Bytes of an outpoint (the record key).
pub const OUTPOINT_LEN: usize = 36;
/// Bytes of a coin before its program: height, coinbase flag, value, lock version, program length.
const COIN_FIXED_LEN: usize = 4 + 1 + 8 + 1 + 1;

/// Why a snapshot cannot be dumped or loaded.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// Reading or writing the file failed.
    #[error("snapshot file: {0}")]
    Io(#[from] io::Error),
    /// The file is not a snapshot in this format, or is damaged.
    #[error("not a valid UTXO snapshot file: {0}")]
    Malformed(String),
    /// The file belongs to another network.
    #[error("the snapshot is for another network")]
    WrongNetwork,
    /// The base block, height or coin count is not a snapshot this release trusts.
    #[error(
        "snapshot of block {0} at height {1} is not in this release's table of trusted snapshots"
    )]
    Untrusted(BlockHash, u32),
    /// The coins do not hash to the trusted value.
    #[error("the snapshot's coins hash to {computed}, not the trusted {expected}: refused")]
    HashMismatch {
        /// What the file's coins hash to.
        computed: Hash256,
        /// What the trusted table says.
        expected: Hash256,
    },
    /// This data directory saw the snapshot fail background validation before.
    #[error(
        "the snapshot of block {0} failed background validation in this data directory before: \
         refused"
    )]
    Rejected(BlockHash),
    /// The node is in a state where a snapshot cannot be loaded.
    #[error("{0}")]
    Refused(String),
    /// The chainstate failed.
    #[error(transparent)]
    Chain(#[from] ChainError),
}

impl From<ltr_storage::StorageError> for SnapshotError {
    fn from(e: ltr_storage::StorageError) -> Self {
        Self::Chain(ChainError::Storage(e))
    }
}

/// The fixed part at the start of a snapshot file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotHeader {
    /// The network's message magic.
    pub network_magic: [u8; 4],
    /// The block whose UTXO set this is.
    pub base: BlockHash,
    /// Its height.
    pub height: u32,
    /// Coins in the file.
    pub coin_count: u64,
}

impl SnapshotHeader {
    /// The header's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN);
        out.extend_from_slice(&SNAPSHOT_MAGIC);
        out.extend_from_slice(&SNAPSHOT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.network_magic);
        out.extend_from_slice(self.base.as_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.coin_count.to_le_bytes());
        out
    }

    /// Read the header from the start of `r`.
    pub fn read(r: &mut impl Read) -> Result<Self, SnapshotError> {
        let mut b = [0u8; HEADER_LEN];
        read_exact(r, &mut b, "header")?;
        let mut r = ltr_primitives::encode::Reader::new(&b);
        let bad = |e: ltr_primitives::encode::DecodeError| SnapshotError::Malformed(e.to_string());
        if r.array::<8>().map_err(bad)? != SNAPSHOT_MAGIC {
            return Err(SnapshotError::Malformed("wrong magic".into()));
        }
        let version = r.u16().map_err(bad)?;
        if version != SNAPSHOT_VERSION {
            return Err(SnapshotError::Malformed(format!(
                "format version {version}, this build reads {SNAPSHOT_VERSION}"
            )));
        }
        Ok(Self {
            network_magic: r.array::<4>().map_err(bad)?,
            base: BlockHash(r.hash().map_err(bad)?),
            height: r.u32().map_err(bad)?,
            coin_count: r.u64().map_err(bad)?,
        })
    }
}

fn read_exact(r: &mut impl Read, buf: &mut [u8], what: &str) -> Result<(), SnapshotError> {
    r.read_exact(buf).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            SnapshotError::Malformed(format!("file ends inside the {what}"))
        } else {
            SnapshotError::Io(e)
        }
    })
}

/// One coin as the UTXO set stores it: the outpoint's bytes, then the coin's.
pub type CoinRecord = (Vec<u8>, Vec<u8>);

/// Reads the coin records of a snapshot one by one, checking order and encoding, and hashing
/// them as it goes.
pub struct CoinReader<R> {
    inner: R,
    remaining: u64,
    base_height: u32,
    last: Option<[u8; OUTPOINT_LEN]>,
    hasher: ltr_crypto::hash::Sha256Writer,
}

impl<R: Read> CoinReader<R> {
    /// Read the records that follow `header` in `inner`.
    pub fn new(inner: R, header: &SnapshotHeader) -> Self {
        Self {
            inner,
            remaining: header.coin_count,
            base_height: header.height,
            last: None,
            hasher: ltr_crypto::hash::Sha256Writer::new(),
        }
    }

    /// The next record as stored bytes (key, value), or `None` after the last one.
    pub fn next_coin(&mut self) -> Result<Option<CoinRecord>, SnapshotError> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let mut key = [0u8; OUTPOINT_LEN];
        read_exact(&mut self.inner, &mut key, "coin records")?;
        if self.last.is_some_and(|l| l >= key) {
            return Err(SnapshotError::Malformed(
                "coins are not in strictly increasing outpoint order".into(),
            ));
        }
        let mut value = vec![0u8; COIN_FIXED_LEN];
        read_exact(&mut self.inner, &mut value, "coin records")?;
        let program_len = value.last().copied().map_or(0, usize::from);
        if program_len > MAX_PROGRAM_LEN {
            return Err(SnapshotError::Malformed("coin program too long".into()));
        }
        let mut program = vec![0u8; program_len];
        read_exact(&mut self.inner, &mut program, "coin records")?;
        value.extend_from_slice(&program);
        let coin =
            decode::<Coin>(&value).map_err(|e| SnapshotError::Malformed(format!("coin: {e}")))?;
        if coin.encode() != value {
            return Err(SnapshotError::Malformed(
                "coin not canonically encoded".into(),
            ));
        }
        if coin.height > self.base_height {
            return Err(SnapshotError::Malformed(
                "coin created above the base block".into(),
            ));
        }
        if coin.output.lock.is_unspendable() {
            return Err(SnapshotError::Malformed(
                "unspendable output in the set".into(),
            ));
        }
        self.hasher.update(&key);
        self.hasher.update(&value);
        self.last = Some(key);
        self.remaining -= 1;
        Ok(Some((key.to_vec(), value)))
    }

    /// After the last record: read the trailer, check that nothing follows it, and return the
    /// hash of the records read (which the caller compares with the trusted value).
    pub fn finish(mut self) -> Result<Hash256, SnapshotError> {
        if self.remaining != 0 {
            return Err(SnapshotError::Malformed(
                "finished before the last coin".into(),
            ));
        }
        let computed = self.hasher.finalize();
        let mut trailer = [0u8; 32];
        read_exact(&mut self.inner, &mut trailer, "trailer")?;
        let mut extra = [0u8; 1];
        if self.inner.read(&mut extra)? != 0 {
            return Err(SnapshotError::Malformed("data after the trailer".into()));
        }
        if trailer != computed.to_bytes() {
            return Err(SnapshotError::Malformed(
                "the trailer does not match the coins".into(),
            ));
        }
        Ok(computed)
    }
}
