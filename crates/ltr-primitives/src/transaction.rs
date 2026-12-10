//! Transactions (SPEC §3).

use ltr_crypto::{Tag, TaggedHasher};

use crate::amount::Amount;
use crate::encode::{
    Decode, DecodeError, Encode, Reader, compact_size_len, write_compact_size, write_var_bytes,
    write_vec,
};
use crate::ids::{Txid, Wtxid};
use crate::lock::OutputLock;

/// Maximum inputs or outputs in one transaction (decode cap).
pub const MAX_TX_IO: usize = 100_000;
/// Maximum items in one witness (decode cap).
pub const MAX_WITNESS_ITEMS: usize = 20;
/// Maximum size of one witness item (decode cap).
pub const MAX_WITNESS_ITEM_LEN: usize = 40_000;
/// Maximum size of the coinbase witness item ([TX-6]).
pub const MAX_COINBASE_DATA_LEN: usize = 100;
/// The sequence value that disables lock time and relative lock time for an input.
pub const SEQUENCE_FINAL: u32 = 0xFFFF_FFFF;
/// Lock-time values at or above this are Unix times; below are heights ([TX-8]).
pub const LOCKTIME_THRESHOLD: u64 = 500_000_000;

/// A reference to an output of a previous transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OutPoint {
    /// The transaction that created the output.
    pub txid: Txid,
    /// Index of the output in that transaction.
    pub vout: u32,
}

impl OutPoint {
    /// The coinbase's null prevout ([TX-6]).
    pub const NULL: Self = Self {
        txid: Txid::ZERO,
        vout: u32::MAX,
    };

    /// A new outpoint.
    pub const fn new(txid: Txid, vout: u32) -> Self {
        Self { txid, vout }
    }

    /// True for the null prevout.
    pub fn is_null(&self) -> bool {
        *self == Self::NULL
    }
}

impl Encode for OutPoint {
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.txid.encode_to(out);
        out.extend_from_slice(&self.vout.to_le_bytes());
    }
}

impl Decode for OutPoint {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            txid: Txid::decode_from(r)?,
            vout: r.u32()?,
        })
    }
}

/// The witness of one input: a stack of byte strings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Witness(pub Vec<Vec<u8>>);

impl Witness {
    /// Items, bottom first.
    pub fn items(&self) -> &[Vec<u8>] {
        &self.0
    }

    /// Encoded size in bytes.
    pub fn encoded_len(&self) -> usize {
        compact_size_len(self.0.len() as u64)
            + self
                .0
                .iter()
                .map(|i| compact_size_len(i.len() as u64) + i.len())
                .sum::<usize>()
    }
}

impl Encode for Witness {
    fn encode_to(&self, out: &mut Vec<u8>) {
        write_compact_size(out, self.0.len() as u64);
        for item in &self.0 {
            write_var_bytes(out, item);
        }
    }
}

impl Decode for Witness {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = r.length("witness items", MAX_WITNESS_ITEMS)?;
        // Each item takes at least one byte (its length): a count beyond the bytes left
        // preallocates nothing the input could not fill. What decodes is unchanged.
        let mut items = Vec::with_capacity(count.min(r.remaining()));
        for _ in 0..count {
            items.push(r.var_bytes("witness item", MAX_WITNESS_ITEM_LEN)?);
        }
        Ok(Self(items))
    }
}

/// A transaction input. Its witness is part of the struct but is encoded after all outputs
/// and is excluded from the txid ([TX-1]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TxIn {
    /// The output being spent.
    pub prevout: OutPoint,
    /// Sequence number (relative lock time, [TX-9]).
    pub sequence: u32,
    /// Spend authorisation (keys and signatures).
    pub witness: Witness,
}

/// A transaction output.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TxOut {
    /// Value in base units.
    pub value: Amount,
    /// Spending condition.
    pub lock: OutputLock,
}

impl Encode for TxOut {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.value.units().to_le_bytes());
        self.lock.encode_to(out);
    }
}

impl Decode for TxOut {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            value: Amount::from_units(r.u64()?),
            lock: OutputLock::decode_from(r)?,
        })
    }
}

/// An input's base (witness-free) fields. Private so that nothing can decode a `TxIn` without its
/// witness by accident: witnesses are only ever filled in by [`Transaction`]'s decoder.
struct BaseTxIn(TxIn);

impl BaseTxIn {
    fn encode(input: &TxIn, out: &mut Vec<u8>) {
        input.prevout.encode_to(out);
        out.extend_from_slice(&input.sequence.to_le_bytes());
    }
}

impl Decode for BaseTxIn {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(TxIn {
            prevout: OutPoint::decode_from(r)?,
            sequence: r.u32()?,
            witness: Witness::default(),
        }))
    }
}

/// A transaction.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Transaction {
    /// Version (1 or 2 are standard; 2 enables relative lock time).
    pub version: u32,
    /// Inputs, each with its witness.
    pub inputs: Vec<TxIn>,
    /// Outputs.
    pub outputs: Vec<TxOut>,
    /// Absolute lock time: a height below 500,000,000, else a Unix time ([TX-8]).
    pub lock_time: u64,
}

impl Transaction {
    /// Append the base encoding (no witnesses).
    pub fn encode_base_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.version.to_le_bytes());
        write_compact_size(out, self.inputs.len() as u64);
        for input in &self.inputs {
            BaseTxIn::encode(input, out);
        }
        write_vec(out, &self.outputs);
        out.extend_from_slice(&self.lock_time.to_le_bytes());
    }

    /// The base encoding (no witnesses).
    pub fn encode_base(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_base_to(&mut out);
        out
    }

    /// Transaction id ([TX-1]).
    pub fn txid(&self) -> Txid {
        let mut h = TaggedHasher::new(Tag::Txid);
        h.update(&self.encode_base());
        Txid(h.finalize())
    }

    /// Witness transaction id ([TX-1]).
    pub fn wtxid(&self) -> Wtxid {
        let mut h = TaggedHasher::new(Tag::Wtxid);
        h.update(&self.encode());
        Wtxid(h.finalize())
    }

    /// Size of the base encoding.
    pub fn base_size(&self) -> usize {
        4 + compact_size_len(self.inputs.len() as u64)
            + self.inputs.len() * 40
            + compact_size_len(self.outputs.len() as u64)
            + self
                .outputs
                .iter()
                .map(|o| 9 + compact_size_len(o.lock.program.len() as u64) + o.lock.program.len())
                .sum::<usize>()
            + 8
    }

    /// Size of the full wire encoding.
    pub fn total_size(&self) -> usize {
        self.base_size() + self.witness_size()
    }

    /// Size of all witnesses.
    pub fn witness_size(&self) -> usize {
        self.inputs.iter().map(|i| i.witness.encoded_len()).sum()
    }

    /// Weight: `4 × base + witness` ([TX-2]).
    pub fn weight(&self) -> u64 {
        4 * self.base_size() as u64 + self.witness_size() as u64
    }

    /// Virtual size: weight / 4, rounded up. Fee rates are quoted per vbyte.
    pub fn vsize(&self) -> u64 {
        self.weight().div_ceil(4)
    }

    /// True for a coinbase: exactly one input, spending the null prevout ([TX-6]).
    pub fn is_coinbase(&self) -> bool {
        matches!(self.inputs.as_slice(), [only] if only.prevout.is_null())
    }
}

impl Encode for Transaction {
    /// The full wire encoding ([TX-1]): base fields, then one witness per input.
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.encode_base_to(out);
        for input in &self.inputs {
            input.witness.encode_to(out);
        }
    }
}

impl Decode for Transaction {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let version = r.u32()?;
        let mut inputs: Vec<TxIn> = r
            .vec::<BaseTxIn>("inputs", MAX_TX_IO, 40)?
            .into_iter()
            .map(|b| b.0)
            .collect();
        let outputs: Vec<TxOut> = r.vec("outputs", MAX_TX_IO, 10)?;
        let lock_time = r.u64()?;
        for input in &mut inputs {
            input.witness = Witness::decode_from(r)?;
        }
        Ok(Self {
            version,
            inputs,
            outputs,
            lock_time,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::decode;
    use crate::testutil::arb_transaction;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        #[test]
        fn round_trip_and_sizes(tx in arb_transaction()) {
            // covers: [SER-6]
            let wire = tx.encode();
            prop_assert_eq!(decode::<Transaction>(&wire), Ok(tx.clone()));
            prop_assert_eq!(wire.len(), tx.total_size());
            prop_assert_eq!(tx.encode_base().len(), tx.base_size());
            prop_assert_eq!(tx.weight(), 4 * tx.base_size() as u64 + (wire.len() - tx.base_size()) as u64);
        }

        #[test]
        fn witness_never_changes_txid(tx in arb_transaction(), item in proptest::collection::vec(any::<u8>(), 0..64)) {
            // covers: [TX-1]
            let mut other = tx.clone();
            if let Some(first) = other.inputs.first_mut() {
                first.witness.0.push(item);
            }
            prop_assert_eq!(tx.txid(), other.txid());
            prop_assert_ne!(tx.wtxid(), other.wtxid());
        }

        #[test]
        fn decoder_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = decode::<Transaction>(&bytes);
        }

        #[test]
        fn truncation_always_errors(tx in arb_transaction(), cut in any::<prop::sample::Index>()) {
            let wire = tx.encode();
            let n = cut.index(wire.len());
            prop_assert!(decode::<Transaction>(&wire[..n]).is_err());
            let mut extended = wire.clone();
            extended.push(0);
            prop_assert_eq!(decode::<Transaction>(&extended), Err(DecodeError::TrailingBytes(1)));
        }
    }

    #[test]
    fn coinbase_detection() {
        let cb = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint::NULL,
                sequence: SEQUENCE_FINAL,
                witness: Witness::default(),
            }],
            outputs: vec![],
            lock_time: 0,
        };
        assert!(cb.is_coinbase());
        let mut two = cb.clone();
        two.inputs.push(two.inputs[0].clone());
        assert!(!two.is_coinbase());
    }
}
