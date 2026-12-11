//! Policy-tree outputs end to end on regtest, where [PT-TREE] is active from genesis (ADR 0019):
//! a real `latarisd` accepts a swap tree's hash-lock output, refuses every wrong way to spend it,
//! and mines the claim by the preimage and, once its lock time has passed, the refund.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names // swaps a, b and c, height r: the scenario's names
)]

use std::path::Path;

use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend, tree_signature, tree_witness};
use ltr_crypto::hash::{Hash256, sha256};
use ltr_crypto::{TREE_SIGNING_CONTEXT, TX_SIGNING_CONTEXT};
use ltr_functional_tests::Daemon;
use ltr_primitives::encode::Encode;
use ltr_primitives::ptree::{PolicyLeaf, branch_hash};
use ltr_primitives::{
    Address, Amount, COIN, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxOut, Txid,
};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_latarisd");
/// The swap secret; the claim leaf locks to its SHA-256.
const X: [u8; 32] = [0x5A; 32];
/// Every spend pays this fee (well above 1 unit/vB for a 2,000-byte leaf and a signature).
const FEE: u64 = 20_000;

fn genesis() -> ltr_primitives::BlockHash {
    ltr_consensus::params(Network::Regtest).genesis_hash
}

fn send(node: &Daemon, tx: &Transaction) -> Result<Value, ltr_functional_tests::RpcError> {
    node.rpc("sendrawtransaction", json!([hex::encode(tx.encode())]))
}

/// Refused with an error that names `rule`.
fn refused(node: &Daemon, tx: &Transaction, rule: &str) {
    let err = send(node, tx).expect_err(rule);
    assert!(
        err.message.contains(&format!("[{rule}]")),
        "expected [{rule}], got {err:?}"
    );
}

fn coinbase_txid(node: &Daemon, height: u32) -> Txid {
    let hash = node.call("getblockhash", json!([height]));
    let block = node.call("getblock", json!([hash, 1]));
    block["tx"][0].as_str().unwrap().parse().unwrap()
}

fn height(node: &Daemon) -> u64 {
    node.call("getblockcount", json!([])).as_u64().unwrap()
}

/// The swap tree `B(refund[absolute], B(claim[SHA256(X)], joint))`: key 2 claims, key 3 refunds,
/// the joint leaf is 2-of-2 with no lock.
struct Swap {
    claim: PolicyLeaf,
    refund: PolicyLeaf,
    joint: PolicyLeaf,
}

impl Swap {
    fn new(absolute: u64) -> Self {
        let (k2, k3) = (TestKey::new(2).pk, TestKey::new(3).pk);
        Self {
            claim: PolicyLeaf::new(1, vec![k2.clone()], 0, 0, Some(sha256(&X))).unwrap(),
            refund: PolicyLeaf::new(1, vec![k3.clone()], 0, absolute, None).unwrap(),
            joint: PolicyLeaf::new(2, vec![k2, k3], 0, 0, None).unwrap(),
        }
    }

    fn root(&self) -> Hash256 {
        branch_hash(
            &self.refund.hash(),
            &branch_hash(&self.claim.hash(), &self.joint.hash()),
        )
    }

    fn lock(&self) -> OutputLock {
        OutputLock::policy_tree(&self.root())
    }
}

/// A spend of the tree output `coin` to key 9, with `lock_time` and `sequence`, whose witness
/// is `leaf` along `path` with `preimage` and the signatures of `signers` (slot, key).
#[allow(clippy::too_many_arguments)] // a test builder: every part of the spend is a parameter
fn tree_spend(
    coin: &(OutPoint, TxOut),
    lock_time: u64,
    sequence: u32,
    leaf: &PolicyLeaf,
    path: &[Hash256],
    preimage: Option<&[u8]>,
    signers: &[(usize, u8)],
    signed_leaf: Option<&PolicyLeaf>,
) -> Transaction {
    let spent = vec![coin.1.clone()];
    let mut tx = spend(
        &[coin.0],
        vec![TestKey::new(9).out(coin.1.value.units() - FEE)],
    );
    tx.lock_time = lock_time;
    tx.inputs[0].sequence = sequence;
    let mut slots = vec![Vec::new(); leaf.keys().len()];
    for &(slot, k) in signers {
        // `signed_leaf` lets a test sign for one leaf and present the signature in another.
        let for_leaf = signed_leaf.unwrap_or(leaf).hash();
        slots[slot] = tree_signature(
            &tx,
            0,
            &TestKey::new(k),
            &for_leaf,
            &spent,
            genesis(),
            TREE_SIGNING_CONTEXT,
        );
    }
    tx.inputs[0].witness = tree_witness(leaf, path, preimage, slots);
    tx
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, step by step
fn a_hash_lock_output_is_claimed_and_refunded() {
    let dir = tempfile::tempdir().unwrap();
    let node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    let key = TestKey::new(1);
    let addr = Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string();
    node.call("generatetoaddress", json!([101, addr]));

    // Three swap trees: A is claimed; B is refunded once height R has passed; C is claimed after
    // R, which consensus allows (it has no "before" condition; the swap's margins handle that).
    let r = height(&node) + 8;
    let (a, b, c) = (Swap::new(1_900_000_000), Swap::new(r), Swap::new(r));
    let cb = coinbase_txid(&node, 1);
    let cb_out = TxOut {
        value: Amount::from_units(50 * COIN),
        lock: key.lock(),
    };
    let tree = |s: &Swap| TxOut {
        value: Amount::from_units(COIN),
        lock: s.lock(),
    };
    let mut fund = spend(
        &[OutPoint::new(cb, 0)],
        vec![tree(&a), tree(&b), tree(&c), key.out(47 * COIN - FEE)],
    );
    sign_p2pqh(&mut fund, 0, &key, &[cb_out], genesis());
    send(&node, &fund).expect("a policy-tree output is standard on regtest");
    node.call("generatetoaddress", json!([1, addr]));
    let coin = |vout: u32, s: &Swap| {
        let o = node.call("gettxout", json!([fund.txid().to_string(), vout, false]));
        assert_eq!(o["lock"]["version"], 5, "{o}");
        assert_eq!(o["lock"]["program"].as_str().unwrap(), s.root().to_string());
        (OutPoint::new(fund.txid(), vout), tree(s))
    };
    let (coin_a, coin_b, coin_c) = (coin(0, &a), coin(1, &b), coin(2, &c));
    let claim_path = |s: &Swap| vec![s.joint.hash(), s.refund.hash()];
    let joint_path = |s: &Swap| vec![s.claim.hash(), s.refund.hash()];
    let refund_path = |s: &Swap| vec![branch_hash(&s.claim.hash(), &s.joint.hash())];

    // --- Wrong ways to claim A.
    let claim_with = |preimage: &[u8]| {
        tree_spend(
            &coin_a,
            0,
            SEQUENCE_FINAL,
            &a.claim,
            &claim_path(&a),
            Some(preimage),
            &[(0, 2)],
            None,
        )
    };
    refused(&node, &claim_with(&[0x5B; 32]), "PT-HASH");
    refused(&node, &claim_with(&X[..31]), "PT-HASH");
    refused(
        &node,
        &claim_with(&[X.as_slice(), &[0]].concat()),
        "PT-HASH",
    );
    // Key 2's signature for the claim leaf, used in the joint leaf (with key 3's real one).
    let mut reuse = tree_spend(
        &coin_a,
        0,
        SEQUENCE_FINAL,
        &a.joint,
        &joint_path(&a),
        None,
        &[(0, 2)],
        Some(&a.claim),
    );
    let honest = tree_spend(
        &coin_a,
        0,
        SEQUENCE_FINAL,
        &a.joint,
        &joint_path(&a),
        None,
        &[(1, 3)],
        None,
    );
    reuse.inputs[0].witness.0[3] = honest.inputs[0].witness.0[3].clone();
    refused(&node, &reuse, "PT-SIG");
    // The claim signed under the transaction context instead of the tree context.
    let mut tx_context = claim_with(&X);
    let spent_a = vec![coin_a.1.clone()];
    tx_context.inputs[0].witness.0[3] = tree_signature(
        &tx_context,
        0,
        &TestKey::new(2),
        &a.claim.hash(),
        &spent_a,
        genesis(),
        TX_SIGNING_CONTEXT,
    );
    refused(&node, &tx_context, "PT-SIG");
    // The refund leaf of A long before its time: [TX-8] (not final yet).
    let early_a = tree_spend(
        &coin_a,
        1_900_000_000,
        SEQUENCE_FINAL - 1,
        &a.refund,
        &refund_path(&a),
        None,
        &[(0, 3)],
        None,
    );
    refused(&node, &early_a, "TX-8");
    assert_eq!(node.call("getrawmempool", json!([])), json!([]));

    // --- The claim of A, by the preimage: accepted and mined.
    let claim = claim_with(&X);
    send(&node, &claim).expect("the claim");
    let mined = node.call("generatetoaddress", json!([1, addr]));
    let block = node.call("getblock", json!([mined[0], 1]));
    assert!(
        block["tx"]
            .as_array()
            .unwrap()
            .contains(&json!(claim.txid().to_string())),
        "{block}"
    );
    assert!(
        node.call("gettxout", json!([fund.txid().to_string(), 0, false]))
            .is_null()
    );

    // --- The refund of B before height R: not final ([TX-8]), whatever the witness.
    let refund_b = |lock_time: u64| {
        tree_spend(
            &coin_b,
            lock_time,
            SEQUENCE_FINAL - 1,
            &b.refund,
            &refund_path(&b),
            None,
            &[(0, 3)],
            None,
        )
    };
    assert!(height(&node) < r);
    refused(&node, &refund_b(r), "TX-8");
    // A final sequence would make the transaction final at once: [PT-TIME] refuses it.
    let final_seq = tree_spend(
        &coin_b,
        r,
        SEQUENCE_FINAL,
        &b.refund,
        &refund_path(&b),
        None,
        &[(0, 3)],
        None,
    );
    refused(&node, &final_seq, "PT-TIME");

    // --- Past R: a lock time below the leaf's is [PT-TIME]; at R the refund is mined.
    let blocks = r - height(&node);
    node.call("generatetoaddress", json!([blocks, addr]));
    assert_eq!(height(&node), r);
    refused(&node, &refund_b(r - 1), "PT-TIME");
    let refund = refund_b(r);
    send(&node, &refund).expect("the refund, at its lock time");
    // C: the claim after R is still valid.
    let late_claim = tree_spend(
        &coin_c,
        0,
        SEQUENCE_FINAL,
        &c.claim,
        &claim_path(&c),
        Some(&X),
        &[(0, 2)],
        None,
    );
    send(&node, &late_claim).expect("a claim after the refund height");
    let mined = node.call("generatetoaddress", json!([1, addr]));
    let block = node.call("getblock", json!([mined[0], 1]));
    for t in [&refund, &late_claim] {
        assert!(
            block["tx"]
                .as_array()
                .unwrap()
                .contains(&json!(t.txid().to_string())),
            "{block}"
        );
    }
    for vout in [1, 2] {
        assert!(
            node.call("gettxout", json!([fund.txid().to_string(), vout, false]))
                .is_null(),
            "output {vout} is spent"
        );
    }
}
