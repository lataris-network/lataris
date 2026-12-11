//! Replays `testdata/consensus/ptree.json`, written by `scripts/vectors/ptree_ref.py` from the SPEC
//! alone ([PT-TREE], [PT-LEAF], [PT-HASH], [PT-TIME], [PT-SIG]): every leaf verdict and hash,
//! branch, path fold, signature message, lock condition and hash lock must agree with this crate.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_consensus::validation::{check_tree_locks, verify_tx_witnesses_with};
use ltr_consensus::{ConsensusError, params};
use ltr_crypto::hash::{Hash256, sha256};
use ltr_crypto::{PublicKey, SecretKey};
use ltr_primitives::ptree::{PolicyLeaf, branch_hash, fold_path, leaf_hash, tree_message};
use ltr_primitives::{
    Amount, Network, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
};
use serde_json::Value;

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/consensus/ptree.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("ptree.json")).expect("json")
}

fn bytes(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().expect("hex string")).expect("hex")
}

fn hash(v: &Value) -> Hash256 {
    Hash256::from_slice(&bytes(v)).expect("32 bytes")
}

fn section<'a>(v: &'a Value, name: &str) -> &'a Vec<Value> {
    let list = v[name]
        .as_array()
        .unwrap_or_else(|| panic!("no section {name}"));
    assert!(!list.is_empty(), "{name} is empty");
    list
}

#[test]
fn leaves_agree_with_the_reference() {
    // covers: [PT-LEAF] [PT-TREE]
    let v = vectors();
    let (mut valid, mut invalid) = (0, 0);
    for case in section(&v, "leaves") {
        let at = case["comment"].as_str().unwrap();
        let leaf = bytes(&case["leaf"]);
        assert_eq!(leaf_hash(&leaf), hash(&case["leaf_hash"]), "{at}");
        let got = PolicyLeaf::from_bytes(&leaf);
        if case["valid"].as_bool().unwrap() {
            valid += 1;
            let l = got.unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(l.to_bytes(), leaf, "{at}: canonical");
            assert_eq!(l.hash(), hash(&case["leaf_hash"]), "{at}");
            assert_eq!(
                u64::from(l.version()),
                case["version"].as_u64().unwrap(),
                "{at}"
            );
            assert_eq!(
                u64::from(l.threshold()),
                case["m"].as_u64().unwrap(),
                "{at}"
            );
            assert_eq!(l.keys().len() as u64, case["n"].as_u64().unwrap(), "{at}");
            assert_eq!(
                u64::from(l.relative()),
                case["relative"].as_u64().unwrap(),
                "{at}"
            );
            assert_eq!(l.absolute(), case["absolute"].as_u64().unwrap(), "{at}");
            match &case["hash_lock"] {
                Value::Null => assert_eq!(l.hash_lock(), None, "{at}"),
                h => assert_eq!(l.hash_lock(), Some(hash(h)), "{at}"),
            }
        } else {
            invalid += 1;
            assert!(got.is_err(), "{at}: decoded as {got:?}");
        }
    }
    assert!(valid > 0 && invalid > 0);
}

#[test]
fn branches_paths_and_messages_agree_with_the_reference() {
    // covers: [PT-TREE] [PT-SIG]
    let v = vectors();
    for case in section(&v, "branches") {
        let (a, b) = (hash(&case["a"]), hash(&case["b"]));
        assert_eq!(branch_hash(&a, &b), hash(&case["hash"]), "{case}");
    }
    for case in section(&v, "paths") {
        let at = case["comment"].as_str().unwrap();
        let got = fold_path(hash(&case["leaf_hash"]), &bytes(&case["path"]));
        match &case["root"] {
            Value::Null => assert_eq!(got, None, "{at}"),
            root => assert_eq!(got, Some(hash(root)), "{at}"),
        }
    }
    for case in section(&v, "messages") {
        assert_eq!(
            tree_message(&hash(&case["sighash"]), &hash(&case["leaf_hash"])),
            hash(&case["message"]),
            "{case}"
        );
    }
}

#[test]
fn lock_conditions_agree_with_the_reference() {
    // covers: [PT-TIME]
    let v = vectors();
    let key: PublicKey = SecretKey::from_seed(&[1; 32]).public_key();
    for case in section(&v, "time") {
        let at = case["comment"].as_str().unwrap();
        let relative = u32::try_from(case["relative"].as_u64().unwrap()).unwrap();
        let leaf = PolicyLeaf::new(
            1,
            vec![key.clone()],
            relative,
            case["absolute"].as_u64().unwrap(),
            None,
        )
        .unwrap_or_else(|e| panic!("{at}: {e}"));
        let tx = Transaction {
            version: u32::try_from(case["tx_version"].as_u64().unwrap()).unwrap(),
            inputs: vec![TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: u32::try_from(case["sequence"].as_u64().unwrap()).unwrap(),
                witness: Witness::default(),
            }],
            outputs: vec![],
            lock_time: case["lock_time"].as_u64().unwrap(),
        };
        assert_eq!(
            check_tree_locks(&tx, 0, &leaf).is_ok(),
            case["ok"].as_bool().unwrap(),
            "{at}: {:?}",
            check_tree_locks(&tx, 0, &leaf)
        );
    }
}

#[test]
fn hash_locks_agree_with_the_reference() {
    // covers: [PT-HASH]
    // Through the consensus check: a one-leaf tree whose version 1 leaf has the case's hash lock,
    // spent with the case's preimage and no signature. It fails [PT-HASH] exactly when the
    // reference says the preimage does not open the lock; otherwise it gets as far as the
    // signature slots ([PT-LEAF]).
    let v = vectors();
    let p = params(Network::Regtest);
    let key = SecretKey::from_seed(&[1; 32]).public_key();
    for case in section(&v, "hash_locks") {
        let at = case["comment"].as_str().unwrap();
        let leaf =
            PolicyLeaf::new(1, vec![key.clone()], 0, 0, Some(hash(&case["hash_lock"]))).unwrap();
        let spent = vec![TxOut {
            value: Amount::from_units(1_000),
            lock: OutputLock::policy_tree(&leaf.hash()),
        }];
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: u32::MAX,
                witness: Witness(vec![leaf.to_bytes(), Vec::new(), bytes(&case["preimage"])]),
            }],
            outputs: vec![TxOut {
                value: Amount::from_units(900),
                lock: OutputLock::policy_tree(&sha256(b"anywhere")),
            }],
            lock_time: 0,
        };
        let got = verify_tx_witnesses_with(&tx, &spent, p.genesis_hash, p.witness_rules(0));
        let opened = !matches!(got, Err(ConsensusError::BadHashLock { .. }));
        assert_eq!(opened, case["ok"].as_bool().unwrap(), "{at}: {got:?}");
        if opened {
            assert!(
                matches!(got, Err(ConsensusError::BadTreeLeaf { .. })),
                "{at}: {got:?}"
            );
        }
    }
}
