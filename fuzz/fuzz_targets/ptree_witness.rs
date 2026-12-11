//! Policy-tree spends ([PT-TREE]–[PT-SIG]) from untrusted bytes, through the consensus input
//! check.
//!
//! The input is a whole `Transaction`. Each input spends a version 0x05 output whose program is
//! the root its own witness gives (the hash of item 0 folded with item 1, when item 1 is a valid
//! path), so a well-formed witness reaches the lock, hash-lock and signature checks; the first
//! byte of the input, if odd, breaks that root instead.
//!
//! Properties: the check never panics; on regtest a refusal is a witness failure named by a
//! [PT-*] rule, and a success means every input's leaf decodes and holds exactly `m`
//! signatures; on main and devnet, and under the base rules, version 0x05 is anyone-can-spend
//! ([LOCK-5]): always `Ok`, whatever the witness.
#![no_main]
use libfuzzer_sys::fuzz_target;
use ltr_consensus::validation::{verify_tx_witnesses, verify_tx_witnesses_with};
use ltr_consensus::{WitnessRules, params};
use ltr_primitives::encode::decode;
use ltr_primitives::ptree::{PolicyLeaf, fold_path, leaf_hash};
use ltr_primitives::{Amount, Network, OutputLock, Transaction, TxOut};

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let Ok(tx) = decode::<Transaction>(rest) else {
        return;
    };
    if tx.inputs.is_empty() || tx.inputs.len() > 16 {
        return;
    }
    let spent: Vec<TxOut> = tx
        .inputs
        .iter()
        .map(|input| {
            let items = input.witness.items();
            let root = match (items.first(), items.get(1)) {
                (Some(leaf), Some(path)) if mode & 1 == 0 => fold_path(leaf_hash(leaf), path),
                _ => None,
            };
            TxOut {
                value: Amount::from_units(1_000),
                lock: OutputLock {
                    version: 5,
                    program: root.map_or_else(|| vec![0x5A; 32], |r| r.as_bytes().to_vec()),
                },
            }
        })
        .collect();
    let regtest = params(Network::Regtest);
    match verify_tx_witnesses_with(&tx, &spent, regtest.genesis_hash, regtest.witness_rules(0)) {
        Ok(()) => {
            for input in &tx.inputs {
                let items = input.witness.items();
                let leaf = PolicyLeaf::from_bytes(&items[0]).expect("an accepted leaf decodes");
                let from = if leaf.hash_lock().is_some() { 3 } else { 2 };
                let signed = items.iter().skip(from).filter(|s| !s.is_empty()).count();
                assert_eq!(signed, usize::from(leaf.threshold()));
            }
        }
        Err(e) => {
            assert!(e.is_witness_failure(), "{e}");
            assert!(e.rule().starts_with("PT-"), "{e}");
        }
    }
    for net in [Network::Main, Network::Devnet] {
        assert_eq!(
            verify_tx_witnesses(&tx, &spent, params(net).genesis_hash),
            Ok(()),
            "{net}"
        );
    }
    assert_eq!(
        verify_tx_witnesses_with(&tx, &spent, regtest.genesis_hash, WitnessRules::BASE),
        Ok(())
    );
});
