//! Proptest strategies for primitives, shared with other crates' tests (feature `test-strategies`).

use proptest::prelude::*;

use crate::amount::Amount;
use crate::ids::Txid;
use crate::lock::OutputLock;
use crate::transaction::{OutPoint, Transaction, TxIn, TxOut, Witness};

/// Any output lock with a program within the decode cap.
pub fn arb_lock() -> impl Strategy<Value = OutputLock> {
    (any::<u8>(), proptest::collection::vec(any::<u8>(), 0..=80))
        .prop_map(|(version, program)| OutputLock { version, program })
}

/// Any transaction within modest size bounds (at least one input).
pub fn arb_transaction() -> impl Strategy<Value = Transaction> {
    let input = (
        any::<[u8; 32]>(),
        any::<u32>(),
        any::<u32>(),
        proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..100), 0..4),
    )
        .prop_map(|(txid, vout, sequence, items)| TxIn {
            prevout: OutPoint::new(Txid(ltr_crypto::Hash256::from_bytes(txid)), vout),
            sequence,
            witness: Witness(items),
        });
    let output = (any::<u64>(), arb_lock()).prop_map(|(value, lock)| TxOut {
        value: Amount::from_units(value),
        lock,
    });
    (
        any::<u32>(),
        proptest::collection::vec(input, 1..5),
        proptest::collection::vec(output, 0..5),
        any::<u64>(),
    )
        .prop_map(|(version, inputs, outputs, lock_time)| Transaction {
            version,
            inputs,
            outputs,
            lock_time,
        })
}
