//! The signature message (SPEC §5).

use ltr_crypto::{Hash256, Sha256Writer, Tag, TaggedHasher};

use crate::encode::Encode;
use crate::ids::BlockHash;
use crate::transaction::{Transaction, TxOut};

/// `SIGHASH_ALL`, the only sighash type defined ([SIG-3]).
pub const SIGHASH_ALL: u8 = 0x01;

/// Errors computing a sighash.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SighashError {
    /// One spent output must be given per input.
    #[error("{inputs} inputs but {spent} spent outputs")]
    SpentCountMismatch {
        /// Number of inputs.
        inputs: usize,
        /// Number of spent outputs supplied.
        spent: usize,
    },
    /// The input index is out of range.
    #[error("input index {0} out of range")]
    IndexOutOfRange(usize),
}

/// Precomputed transaction-wide hashes, so signing or verifying n inputs costs O(n) rather than
/// O(n²).
#[derive(Clone, Debug)]
pub struct SighashCache {
    genesis: BlockHash,
    version: u32,
    lock_time: u64,
    inputs: usize,
    prevouts: Hash256,
    amounts: Hash256,
    locks: Hash256,
    sequences: Hash256,
    outputs: Hash256,
}

impl SighashCache {
    /// Precompute for `tx`, spending `spent` (one per input, in input order), on the network
    /// whose genesis block is `genesis`.
    pub fn new(
        tx: &Transaction,
        spent: &[TxOut],
        genesis: BlockHash,
    ) -> Result<Self, SighashError> {
        if spent.len() != tx.inputs.len() {
            return Err(SighashError::SpentCountMismatch {
                inputs: tx.inputs.len(),
                spent: spent.len(),
            });
        }
        let mut prevouts = Sha256Writer::new();
        let mut sequences = Sha256Writer::new();
        let mut buf = Vec::new();
        for input in &tx.inputs {
            buf.clear();
            input.prevout.encode_to(&mut buf);
            prevouts.update(&buf);
            sequences.update(&input.sequence.to_le_bytes());
        }
        let mut amounts = Sha256Writer::new();
        let mut locks = Sha256Writer::new();
        for out in spent {
            amounts.update(&out.value.units().to_le_bytes());
            buf.clear();
            out.lock.encode_to(&mut buf);
            locks.update(&buf);
        }
        let mut outputs = Sha256Writer::new();
        for out in &tx.outputs {
            buf.clear();
            out.encode_to(&mut buf);
            outputs.update(&buf);
        }
        Ok(Self {
            genesis,
            version: tx.version,
            lock_time: tx.lock_time,
            inputs: tx.inputs.len(),
            prevouts: prevouts.finalize(),
            amounts: amounts.finalize(),
            locks: locks.finalize(),
            sequences: sequences.finalize(),
            outputs: outputs.finalize(),
        })
    }

    /// The message signed for input `index` ([SIG-1]).
    pub fn sighash(&self, index: usize) -> Result<Hash256, SighashError> {
        if index >= self.inputs {
            return Err(SighashError::IndexOutOfRange(index));
        }
        let index32 = u32::try_from(index).map_err(|_| SighashError::IndexOutOfRange(index))?;
        let mut h = TaggedHasher::new(Tag::Sighash);
        h.update(self.genesis.as_bytes());
        h.update(&[SIGHASH_ALL]);
        h.update(&self.version.to_le_bytes());
        h.update(&self.lock_time.to_le_bytes());
        h.update(self.prevouts.as_bytes());
        h.update(self.amounts.as_bytes());
        h.update(self.locks.as_bytes());
        h.update(self.sequences.as_bytes());
        h.update(self.outputs.as_bytes());
        h.update(&index32.to_le_bytes());
        Ok(h.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amount::Amount;
    use crate::lock::OutputLock;
    use crate::testutil::arb_transaction;
    use proptest::prelude::*;

    fn spent_for(tx: &Transaction) -> Vec<TxOut> {
        (0..tx.inputs.len())
            .map(|i| TxOut {
                value: Amount::from_units(1000 + i as u64),
                lock: OutputLock {
                    version: 1,
                    program: vec![u8::try_from(i % 256).expect("byte"); 32],
                },
            })
            .collect()
    }

    #[test]
    fn rejects_mismatched_spent() {
        let tx = Transaction {
            version: 1,
            inputs: vec![],
            outputs: vec![],
            lock_time: 0,
        };
        let spent = vec![TxOut {
            value: Amount::ZERO,
            lock: OutputLock {
                version: 0,
                program: vec![],
            },
        }];
        assert!(matches!(
            SighashCache::new(&tx, &spent, BlockHash::ZERO),
            Err(SighashError::SpentCountMismatch { .. })
        ));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Every committed field changes the message; the witness does not.
        #[test]
        fn commits_to_everything_but_witness(tx in arb_transaction(), delta in 1u64..1000) {
            let spent = spent_for(&tx);
            let base = SighashCache::new(&tx, &spent, BlockHash::ZERO).expect("cache").sighash(0).expect("idx");

            // Genesis (network replay protection).
            let other_net = BlockHash(ltr_crypto::sha256(b"other"));
            prop_assert_ne!(base, SighashCache::new(&tx, &spent, other_net).expect("c").sighash(0).expect("i"));

            // Spent amount.
            let mut s2 = spent.clone();
            s2[0].value = Amount::from_units(s2[0].value.units() + delta);
            prop_assert_ne!(base, SighashCache::new(&tx, &s2, BlockHash::ZERO).expect("c").sighash(0).expect("i"));

            // Spent lock.
            let mut s3 = spent.clone();
            s3[0].lock.program[0] ^= 1;
            prop_assert_ne!(base, SighashCache::new(&tx, &s3, BlockHash::ZERO).expect("c").sighash(0).expect("i"));

            // Lock time and version.
            let mut t2 = tx.clone();
            t2.lock_time ^= delta;
            prop_assert_ne!(base, SighashCache::new(&t2, &spent, BlockHash::ZERO).expect("c").sighash(0).expect("i"));
            let mut t3 = tx.clone();
            t3.version ^= 1;
            prop_assert_ne!(base, SighashCache::new(&t3, &spent, BlockHash::ZERO).expect("c").sighash(0).expect("i"));

            // Sequence.
            let mut t4 = tx.clone();
            t4.inputs[0].sequence ^= 1;
            prop_assert_ne!(base, SighashCache::new(&t4, &spent, BlockHash::ZERO).expect("c").sighash(0).expect("i"));

            // Witness: no change.
            let mut t5 = tx.clone();
            t5.inputs[0].witness.0.push(vec![1, 2, 3]);
            prop_assert_eq!(base, SighashCache::new(&t5, &spent, BlockHash::ZERO).expect("c").sighash(0).expect("i"));

            // Index.
            if tx.inputs.len() > 1 {
                prop_assert_ne!(base, SighashCache::new(&tx, &spent, BlockHash::ZERO).expect("c").sighash(1).expect("i"));
            }
        }
    }
}
