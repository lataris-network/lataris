//! A transaction from untrusted bytes (P2P `tx`, `sendrawtransaction`, mempool.dat).
#![no_main]
use ltr_consensus::validation::check_transaction;
use ltr_primitives::Transaction;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(tx) = ltr_fuzz::round_trip::<Transaction>(data) {
        let _ = (tx.txid(), tx.wtxid(), tx.weight(), tx.vsize());
        let _ = check_transaction(&tx, ltr_consensus::params::MAX_BLOCK_WEIGHT);
    }
});
