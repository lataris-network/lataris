//! A minimal Bitcoin transaction: the segwit serialization (BIP144), txid and wtxid, weight.
//!
//! Whatever a block may hold is read: no count and no length has a limit of its own, for a transaction that
//! could not be read would hide the others of its block, the claim that shows x among them. What bounds the
//! memory is the length of the input, which the client bounds ([`crate::http::Request::max_body`]): each input,
//! output and item takes its bytes there, and a witness is kept as those bytes ([`Witness`]).

use ltr_crypto::hash::sha256d;

use crate::error::{Result, SwapError};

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

/// The witness stack of an input, kept as it is serialized. A block can hold millions of empty items: a vector
/// of vectors would take 24 times their bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Witness {
    len: usize,
    /// Each item after its length.
    bytes: Vec<u8>,
}

impl Witness {
    /// How many items there are.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether there is none.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The items, the first one first.
    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        let mut pos = 0usize;
        (0..self.len).map_while(move |_| read_item(&self.bytes, &mut pos).ok())
    }

    /// Item `n`.
    pub fn get(&self, n: usize) -> Option<&[u8]> {
        self.iter().nth(n)
    }
}

impl<T: AsRef<[u8]>> FromIterator<T> for Witness {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        let mut w = Self::default();
        for item in items {
            write_bytes(&mut w.bytes, item.as_ref());
            w.len = w.len.saturating_add(1);
        }
        w
    }
}

impl From<Vec<Vec<u8>>> for Witness {
    fn from(items: Vec<Vec<u8>>) -> Self {
        items.into_iter().collect()
    }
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
    pub witness: Witness,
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

/// A script or a witness item: its length, then its bytes.
fn read_item<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let n = read_count(bytes, pos)?;
    take(bytes, pos, n)
}

/// A count or a length. It may say anything: what it counts is read from the bytes that are there.
fn read_count(bytes: &[u8], pos: &mut usize) -> Result<usize> {
    let n = read_compact(bytes, pos)?;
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
                write_compact(&mut out, u64::try_from(i.witness.len).unwrap_or(u64::MAX));
                out.extend_from_slice(&i.witness.bytes);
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
        let (tx, used) = Self::read(bytes, true)?;
        if used != bytes.len() {
            return Err(SwapError::Decode("bytes after the transaction".into()));
        }
        Ok(tx)
    }

    /// The transaction at the start of `bytes`, in a block, without its witnesses, and the bytes it used.
    pub fn in_block(bytes: &[u8]) -> Result<(Self, usize)> {
        Self::read(bytes, false)
    }

    /// The transaction at the start of `bytes`, its witnesses only if `keep` is set, and the bytes it used.
    fn read(bytes: &[u8], keep: bool) -> Result<(Self, usize)> {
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
            let script_sig = read_item(bytes, &mut pos)?.to_vec();
            let sequence = u32::from_le_bytes(take_array(bytes, &mut pos)?);
            inputs.push(TxIn {
                prevout: OutPoint { txid, vout },
                script_sig,
                sequence,
                witness: Witness::default(),
            });
        }
        let n_out = read_count(bytes, &mut pos)?;
        let mut outputs = Vec::with_capacity(n_out.min(1_000));
        for _ in 0..n_out {
            let value = u64::from_le_bytes(take_array(bytes, &mut pos)?);
            let script_pubkey = read_item(bytes, &mut pos)?.to_vec();
            outputs.push(TxOut {
                value,
                script_pubkey,
            });
        }
        if segwit {
            let mut any = false;
            for i in &mut inputs {
                let len = read_count(bytes, &mut pos)?;
                let start = pos;
                for _ in 0..len {
                    read_item(bytes, &mut pos)?;
                }
                any |= len > 0;
                if keep {
                    let items = bytes.get(start..pos).unwrap_or_default().to_vec();
                    i.witness = Witness { len, bytes: items };
                }
            }
            if !any {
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
                witness: vec![vec![1; 72], vec![], vec![0x51]].into(),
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
        bare.inputs[0].witness = Witness::default();
        assert_eq!(bare.serialize(), bare.serialize_base());
        assert_eq!(Tx::deserialize(&bare.serialize()).unwrap(), bare);
        assert_eq!(bare.txid(), tx.txid(), "the txid ignores witnesses");
        assert_ne!(bare.wtxid(), tx.wtxid());
    }

    #[test]
    fn a_witness_gives_its_items() {
        let items = vec![vec![1; 72], vec![], vec![0x51; 70_000]];
        let w = Witness::from(items.clone());
        assert_eq!((w.len(), w.is_empty()), (3, false));
        assert_eq!(w.iter().map(<[u8]>::to_vec).collect::<Vec<_>>(), items);
        assert_eq!((w.get(1), w.get(3)), (Some(&[][..]), None));
        assert!(Witness::default().is_empty());
    }

    /// Whatever a valid block can hold is read, each limit at its most: 4,000,000 weight units for inputs,
    /// outputs, scripts and items. No more memory is taken than the bytes there.
    #[test]
    fn the_largest_transactions_of_a_block_are_read() {
        const WEIGHT: usize = 4_000_000;
        let of = |witness: Vec<Vec<u8>>| {
            let mut tx = sample();
            tx.inputs[0].witness = witness.into();
            tx
        };
        let mut inputs = sample();
        inputs.inputs = vec![inputs.inputs[0].clone(); WEIGHT / 4 / 41];
        let mut outputs = sample();
        let least = TxOut {
            value: 0,
            script_pubkey: vec![],
        };
        outputs.outputs = vec![least; WEIGHT / 4 / 9];
        let mut script = sample();
        script.inputs[0].script_sig = vec![0x61; WEIGHT / 8];
        script.outputs[0].script_pubkey = vec![0x61; WEIGHT / 8];
        let all = [
            ("100,001 empty items", of(vec![vec![]; 100_001])),
            ("nothing but empty items", of(vec![vec![]; WEIGHT])),
            ("one item", of(vec![vec![7; WEIGHT]])),
            ("inputs", inputs),
            ("outputs", outputs),
            ("scripts", script),
        ];
        for (what, tx) in all {
            let bytes = tx.serialize();
            let read = Tx::deserialize(&bytes).unwrap();
            assert!(read == tx, "{what}");
            let held: usize = read.inputs.iter().map(|i| i.witness.bytes.capacity()).sum();
            assert!(
                held <= bytes.len(),
                "{what}: {held} bytes for the witnesses"
            );
            // In a block: the same without them, and what follows is found.
            let mut two = bytes.clone();
            two.extend_from_slice(&sample().serialize());
            let (first, used) = Tx::in_block(&two).unwrap();
            assert_eq!((first.txid(), used), (tx.txid(), bytes.len()), "{what}");
            assert!(first.inputs.iter().all(|i| i.witness.is_empty()), "{what}");
            assert_eq!(
                Tx::in_block(&two[used..]).unwrap().0.txid(),
                sample().txid()
            );
        }
    }

    /// A count that the bytes do not bear out takes no memory.
    #[test]
    fn a_count_without_its_bytes_is_refused() {
        let bytes = sample().serialize();
        // The version, marker and flag; then the count of the inputs.
        for count in [
            vec![0xFE, 0, 0, 0, 0x80],
            [vec![0xFF], vec![0xFF; 8]].concat(),
        ] {
            let made_up = [bytes[..6].to_vec(), count, bytes[7..].to_vec()].concat();
            assert!(Tx::deserialize(&made_up).is_err());
            assert!(Tx::in_block(&made_up).is_err());
        }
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
