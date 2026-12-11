//! A minimal Bitcoin transaction: the segwit serialization (BIP144), txid and wtxid, weight.

use ltr_crypto::hash::sha256d;

use crate::error::{Result, SwapError};

/// Most inputs, outputs or witness items accepted when parsing (far above anything a swap uses).
const MAX_ITEMS: u64 = 100_000;
/// Longest script or witness item accepted when parsing.
const MAX_ITEM_LEN: u64 = 4_000_000;

/// A transaction output being spent: txid in internal byte order (as serialized) and index.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct OutPoint {
    /// The txid, internal byte order.
    pub txid: [u8; 32],
    /// The output index.
    pub vout: u32,
}

impl OutPoint {
    /// The txid as block explorers and RPCs show it (byte-reversed hex).
    pub fn txid_hex(&self) -> String {
        txid_to_hex(&self.txid)
    }
}

/// A txid in display order (byte-reversed hex).
pub fn txid_to_hex(txid: &[u8; 32]) -> String {
    let mut r = *txid;
    r.reverse();
    hex::encode(r)
}

/// A txid from display order hex.
pub fn txid_from_hex(s: &str) -> Result<[u8; 32]> {
    let mut out = [0u8; 32];
    hex::decode_to_slice(s, &mut out).map_err(|_| SwapError::Decode(format!("txid {s}")))?;
    out.reverse();
    Ok(out)
}

/// An input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxIn {
    /// The output spent.
    pub prevout: OutPoint,
    /// The legacy script (empty for every input this crate builds).
    pub script_sig: Vec<u8>,
    /// `nSequence`.
    pub sequence: u32,
    /// The witness stack.
    pub witness: Vec<Vec<u8>>,
}

/// An output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxOut {
    /// Value in satoshis.
    pub value: u64,
    /// The locking script.
    pub script_pubkey: Vec<u8>,
}

/// A transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tx {
    /// `nVersion`.
    pub version: u32,
    /// Inputs.
    pub inputs: Vec<TxIn>,
    /// Outputs.
    pub outputs: Vec<TxOut>,
    /// `nLockTime`.
    pub lock_time: u32,
}

/// Append a `CompactSize`.
pub fn write_compact(out: &mut Vec<u8>, n: u64) {
    if let Ok(b) = u8::try_from(n)
        && b < 0xFD
    {
        out.push(b);
    } else if let Ok(v) = u16::try_from(n) {
        out.push(0xFD);
        out.extend_from_slice(&v.to_le_bytes());
    } else if let Ok(v) = u32::try_from(n) {
        out.push(0xFE);
        out.extend_from_slice(&v.to_le_bytes());
    } else {
        out.push(0xFF);
        out.extend_from_slice(&n.to_le_bytes());
    }
}

fn take<'a>(bytes: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(n)
        .ok_or_else(|| SwapError::Decode("length".into()))?;
    let s = bytes
        .get(*pos..end)
        .ok_or_else(|| SwapError::Decode("truncated transaction".into()))?;
    *pos = end;
    Ok(s)
}

fn take_array<const N: usize>(bytes: &[u8], pos: &mut usize) -> Result<[u8; N]> {
    let s = take(bytes, pos, N)?;
    <[u8; N]>::try_from(s).map_err(|_| SwapError::Decode("truncated transaction".into()))
}

/// Read a `CompactSize` at `*pos` (canonical encodings only).
pub fn read_compact(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    let first = take_array::<1>(bytes, pos)?[0];
    let (n, min) = match first {
        0xFD => (u64::from(u16::from_le_bytes(take_array(bytes, pos)?)), 0xFD),
        0xFE => (
            u64::from(u32::from_le_bytes(take_array(bytes, pos)?)),
            0x1_0000,
        ),
        0xFF => (u64::from_le_bytes(take_array(bytes, pos)?), 0x1_0000_0000),
        b => return Ok(u64::from(b)),
    };
    if n < min {
        return Err(SwapError::Decode("non-canonical CompactSize".into()));
    }
    Ok(n)
}

fn read_bytes(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>> {
    let n = read_compact(bytes, pos)?;
    if n > MAX_ITEM_LEN {
        return Err(SwapError::Decode("item too long".into()));
    }
    let n = usize::try_from(n).map_err(|_| SwapError::Decode("length".into()))?;
    Ok(take(bytes, pos, n)?.to_vec())
}

fn read_count(bytes: &[u8], pos: &mut usize) -> Result<usize> {
    let n = read_compact(bytes, pos)?;
    if n > MAX_ITEMS {
        return Err(SwapError::Decode("too many items".into()));
    }
    usize::try_from(n).map_err(|_| SwapError::Decode("count".into()))
}

fn write_bytes(out: &mut Vec<u8>, b: &[u8]) {
    write_compact(out, u64::try_from(b.len()).unwrap_or(u64::MAX));
    out.extend_from_slice(b);
}

impl Tx {
    fn has_witness(&self) -> bool {
        self.inputs.iter().any(|i| !i.witness.is_empty())
    }

    fn encode(&self, with_witness: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.version.to_le_bytes());
        if with_witness {
            out.extend_from_slice(&[0x00, 0x01]);
        }
        write_compact(
            &mut out,
            u64::try_from(self.inputs.len()).unwrap_or(u64::MAX),
        );
        for i in &self.inputs {
            out.extend_from_slice(&i.prevout.txid);
            out.extend_from_slice(&i.prevout.vout.to_le_bytes());
            write_bytes(&mut out, &i.script_sig);
            out.extend_from_slice(&i.sequence.to_le_bytes());
        }
        write_compact(
            &mut out,
            u64::try_from(self.outputs.len()).unwrap_or(u64::MAX),
        );
        for o in &self.outputs {
            out.extend_from_slice(&o.value.to_le_bytes());
            write_bytes(&mut out, &o.script_pubkey);
        }
        if with_witness {
            for i in &self.inputs {
                write_compact(&mut out, u64::try_from(i.witness.len()).unwrap_or(u64::MAX));
                for item in &i.witness {
                    write_bytes(&mut out, item);
                }
            }
        }
        out.extend_from_slice(&self.lock_time.to_le_bytes());
        out
    }

    /// The full serialization (with witnesses when any input has one).
    pub fn serialize(&self) -> Vec<u8> {
        self.encode(self.has_witness())
    }

    /// The serialization without witnesses (what the txid hashes).
    pub fn serialize_base(&self) -> Vec<u8> {
        self.encode(false)
    }

    /// Parse a serialized transaction (with or without witnesses); every byte must be used.
    pub fn deserialize(bytes: &[u8]) -> Result<Self> {
        let (tx, used) = Self::deserialize_prefix(bytes)?;
        if used != bytes.len() {
            return Err(SwapError::Decode("bytes after the transaction".into()));
        }
        Ok(tx)
    }

    /// Parse the transaction at the start of `bytes` (in a block): it and the bytes it used.
    pub fn deserialize_prefix(bytes: &[u8]) -> Result<(Self, usize)> {
        let mut pos = 0usize;
        let version = u32::from_le_bytes(take_array(bytes, &mut pos)?);
        let mut segwit = false;
        if bytes.get(pos) == Some(&0x00) && bytes.get(pos.saturating_add(1)) == Some(&0x01) {
            segwit = true;
            pos = pos.saturating_add(2);
        }
        let n_in = read_count(bytes, &mut pos)?;
        let mut inputs = Vec::with_capacity(n_in.min(1_000));
        for _ in 0..n_in {
            let txid = take_array::<32>(bytes, &mut pos)?;
            let vout = u32::from_le_bytes(take_array(bytes, &mut pos)?);
            let script_sig = read_bytes(bytes, &mut pos)?;
            let sequence = u32::from_le_bytes(take_array(bytes, &mut pos)?);
            inputs.push(TxIn {
                prevout: OutPoint { txid, vout },
                script_sig,
                sequence,
                witness: Vec::new(),
            });
        }
        let n_out = read_count(bytes, &mut pos)?;
        let mut outputs = Vec::with_capacity(n_out.min(1_000));
        for _ in 0..n_out {
            let value = u64::from_le_bytes(take_array(bytes, &mut pos)?);
            let script_pubkey = read_bytes(bytes, &mut pos)?;
            outputs.push(TxOut {
                value,
                script_pubkey,
            });
        }
        if segwit {
            for i in &mut inputs {
                let n = read_count(bytes, &mut pos)?;
                for _ in 0..n {
                    i.witness.push(read_bytes(bytes, &mut pos)?);
                }
            }
            if inputs.iter().all(|i| i.witness.is_empty()) {
                return Err(SwapError::Decode("a segwit marker with no witness".into()));
            }
        }
        let lock_time = u32::from_le_bytes(take_array(bytes, &mut pos)?);
        Ok((
            Self {
                version,
                inputs,
                outputs,
                lock_time,
            },
            pos,
        ))
    }

    /// The txid, internal byte order.
    pub fn txid(&self) -> [u8; 32] {
        sha256d(&self.serialize_base()).to_bytes()
    }

    /// The txid in display order.
    pub fn txid_hex(&self) -> String {
        txid_to_hex(&self.txid())
    }

    /// The wtxid, internal byte order.
    pub fn wtxid(&self) -> [u8; 32] {
        sha256d(&self.serialize()).to_bytes()
    }

    /// Weight units (BIP141).
    pub fn weight(&self) -> u64 {
        let base = u64::try_from(self.serialize_base().len()).unwrap_or(u64::MAX);
        let total = u64::try_from(self.serialize().len()).unwrap_or(u64::MAX);
        base.saturating_mul(3).saturating_add(total)
    }

    /// Virtual size: weight / 4, rounded up.
    pub fn vsize(&self) -> u64 {
        self.weight().div_ceil(4)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn sample() -> Tx {
        Tx {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [7; 32],
                    vout: 1,
                },
                script_sig: Vec::new(),
                sequence: 0xFFFF_FFFD,
                witness: vec![vec![1; 72], vec![], vec![0x51]],
            }],
            outputs: vec![
                TxOut {
                    value: 50_000,
                    script_pubkey: vec![
                        0x00, 0x14, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9,
                    ],
                },
                TxOut {
                    value: 0,
                    script_pubkey: vec![0x6a; 300],
                },
            ],
            lock_time: 1_800_000_000,
        }
    }

    #[test]
    fn round_trip_with_and_without_witness() {
        let tx = sample();
        let bytes = tx.serialize();
        assert_eq!(&bytes[4..6], &[0x00, 0x01], "segwit marker and flag");
        assert_eq!(Tx::deserialize(&bytes).unwrap(), tx);
        let mut bare = tx.clone();
        bare.inputs[0].witness.clear();
        assert_eq!(bare.serialize(), bare.serialize_base());
        assert_eq!(Tx::deserialize(&bare.serialize()).unwrap(), bare);
        assert_eq!(bare.txid(), tx.txid(), "the txid ignores witnesses");
        assert_ne!(bare.wtxid(), tx.wtxid());
    }

    #[test]
    fn trailing_or_truncated_bytes_are_refused() {
        let bytes = sample().serialize();
        let mut long = bytes.clone();
        long.push(0);
        assert!(Tx::deserialize(&long).is_err());
        assert!(Tx::deserialize(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn compact_sizes() {
        for (n, len) in [
            (0u64, 1),
            (252, 1),
            (253, 3),
            (0xFFFF, 3),
            (0x1_0000, 5),
            (0x1_0000_0000, 9),
        ] {
            let mut v = Vec::new();
            write_compact(&mut v, n);
            assert_eq!(v.len(), len, "{n}");
            let mut pos = 0;
            assert_eq!(read_compact(&v, &mut pos).unwrap(), n);
            assert_eq!(pos, len);
        }
        // Non-canonical: 253 written in 3 bytes for a value below 253.
        let mut pos = 0;
        assert!(read_compact(&[0xFD, 0x10, 0x00], &mut pos).is_err());
    }

    #[test]
    fn weight_counts_witness_at_one_quarter() {
        let tx = sample();
        let base = u64::try_from(tx.serialize_base().len()).unwrap();
        let total = u64::try_from(tx.serialize().len()).unwrap();
        assert_eq!(tx.weight(), base * 3 + total);
        assert_eq!(tx.vsize(), (base * 3 + total).div_ceil(4));
    }

    #[test]
    fn txid_hex_is_reversed() {
        let mut id = [0u8; 32];
        id[0] = 0xAB;
        assert!(txid_to_hex(&id).ends_with("ab"));
        assert_eq!(txid_from_hex(&txid_to_hex(&id)).unwrap(), id);
    }
}
