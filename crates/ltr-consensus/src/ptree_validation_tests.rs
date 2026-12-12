//! Valid and invalid policy-tree spends ([PT-TREE], [PT-LEAF], [PT-HASH], [PT-TIME], [PT-SIG],
//! ADR 0019): on regtest, active from genesis, and on main and devnet, where version 0x05 stays
//! reserved ([LOCK-5]).

use ltr_crypto::hash::{Hash256, sha256};
use ltr_crypto::{TREE_SIGNING_CONTEXT, TX_SIGNING_CONTEXT};
use ltr_primitives::ptree::{PolicyLeaf, branch_hash};
use ltr_primitives::{
    Amount, BlockHash, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxOut, Txid,
    Witness,
};

use crate::error::ConsensusError as E;
use crate::params::{WitnessRules, params};
use crate::sigcache::SigCache;
use crate::testkit::{TestKey, spend, tree_signature, tree_witness};
use crate::validation::{check_tree_locks, verify_tx_witnesses, verify_tx_witnesses_with};

/// The refund time of the swap tree: a Unix time.
const T: u64 = 1_800_000_000;
/// The swap secret.
const X: [u8; 32] = [0x42; 32];

fn op(i: u8) -> OutPoint {
    OutPoint::new(Txid(sha256(&[i])), 0)
}

fn regtest() -> BlockHash {
    params(Network::Regtest).genesis_hash
}

fn active() -> WitnessRules {
    params(Network::Regtest).witness_rules(0)
}

fn verify(tx: &Transaction, spent: &[TxOut]) -> Result<(), E> {
    verify_tx_witnesses_with(tx, spent, regtest(), active())
}

fn key(i: u8) -> TestKey {
    TestKey::new(i)
}

fn tree_out(root: &Hash256) -> TxOut {
    TxOut {
        value: Amount::from_units(100_000),
        lock: OutputLock::policy_tree(root),
    }
}

fn hashes(h: &[Hash256]) -> Vec<u8> {
    h.iter().flat_map(|x| x.to_bytes()).collect()
}

/// The swap tree of the design: `B(refund[T], B(claim[H], joint))`. Key 2 is the claimer, key 3
/// the refunder; the joint leaf is 2-of-2 with no lock.
struct Swap {
    claim: PolicyLeaf,
    refund: PolicyLeaf,
    joint: PolicyLeaf,
    root: Hash256,
}

impl Swap {
    fn new(t: u64) -> Self {
        let claim = PolicyLeaf::new(1, vec![key(2).pk], 0, 0, Some(sha256(&X))).unwrap();
        let refund = PolicyLeaf::new(1, vec![key(3).pk], 0, t, None).unwrap();
        let joint = PolicyLeaf::new(2, vec![key(2).pk, key(3).pk], 0, 0, None).unwrap();
        let root = branch_hash(&refund.hash(), &branch_hash(&claim.hash(), &joint.hash()));
        Self {
            claim,
            refund,
            joint,
            root,
        }
    }

    fn claim_path(&self) -> Vec<Hash256> {
        vec![self.joint.hash(), self.refund.hash()]
    }

    fn joint_path(&self) -> Vec<Hash256> {
        vec![self.claim.hash(), self.refund.hash()]
    }

    fn refund_path(&self) -> Vec<Hash256> {
        vec![branch_hash(&self.claim.hash(), &self.joint.hash())]
    }

    fn out(&self) -> TxOut {
        tree_out(&self.root)
    }
}

/// Fill input `i`'s witness for `leaf` along `path`, with `preimage` (version 1) and a signature
/// by each `(slot, key)` of `signers`.
fn fill(
    tx: &mut Transaction,
    i: usize,
    spent: &[TxOut],
    leaf: &PolicyLeaf,
    path: &[Hash256],
    preimage: Option<&[u8]>,
    signers: &[(usize, u8)],
) {
    let lh = leaf.hash();
    let mut slots = vec![Vec::new(); leaf.keys().len()];
    for &(slot, k) in signers {
        slots[slot] = tree_signature(tx, i, &key(k), &lh, spent, regtest(), TREE_SIGNING_CONTEXT);
    }
    tx.inputs[i].witness = tree_witness(leaf, path, preimage, slots);
}

/// A one-input spend of `spent` (version 2, the given lock time and sequence).
fn spend_one(spent: &TxOut, lock_time: u64, sequence: u32) -> Transaction {
    let mut tx = spend(&[op(1)], vec![key(9).out(spent.value.units() - 1_000)]);
    tx.lock_time = lock_time;
    tx.inputs[0].sequence = sequence;
    tx
}

#[test]
fn claim_refund_and_joint_spends() {
    // covers: [PT-TREE] [PT-HASH] [PT-SIG] [PT-TIME] [BLK-12]
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let mut claim = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(
        &mut claim,
        0,
        &spent,
        &s.claim,
        &s.claim_path(),
        Some(&X),
        &[(0, 2)],
    );
    assert_eq!(verify(&claim, &spent), Ok(()));
    let mut refund = spend_one(&spent[0], T, SEQUENCE_FINAL - 1);
    fill(
        &mut refund,
        0,
        &spent,
        &s.refund,
        &s.refund_path(),
        None,
        &[(0, 3)],
    );
    assert_eq!(verify(&refund, &spent), Ok(()));
    let mut joint = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(
        &mut joint,
        0,
        &spent,
        &s.joint,
        &s.joint_path(),
        None,
        &[(0, 2), (1, 3)],
    );
    assert_eq!(verify(&joint, &spent), Ok(()));
    // A claim after the refund time is still valid: consensus has no "before" condition, the
    // protocol's margins handle the race (design §3.3).
    let mut late = spend_one(&spent[0], T + 600, SEQUENCE_FINAL - 1);
    fill(
        &mut late,
        0,
        &spent,
        &s.claim,
        &s.claim_path(),
        Some(&X),
        &[(0, 2)],
    );
    assert_eq!(verify(&late, &spent), Ok(()));
}

#[test]
fn one_leaf_tree_depth_eight_and_sixteen_keys() {
    // covers: [PT-TREE] [PT-LEAF] [PT-SIG]
    // One leaf: an empty path, the root is the leaf hash. 2-of-3 with the middle slot empty.
    let leaf = PolicyLeaf::new(2, vec![key(4).pk, key(5).pk, key(6).pk], 0, 0, None).unwrap();
    let spent = vec![tree_out(&leaf.hash())];
    let mut tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(&mut tx, 0, &spent, &leaf, &[], None, &[(0, 4), (2, 6)]);
    assert_eq!(verify(&tx, &spent), Ok(()));
    // Depth 8: siblings need not be real leaves.
    let path: Vec<Hash256> = (0..8u8).map(|i| sha256(&[i])).collect();
    let root = path.iter().fold(leaf.hash(), |h, s| branch_hash(&h, s));
    let spent = vec![tree_out(&root)];
    let mut tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(&mut tx, 0, &spent, &leaf, &path, None, &[(1, 5), (2, 6)]);
    assert_eq!(verify(&tx, &spent), Ok(()));
    // 16 keys, all signing, with a hash lock: 19 witness items, a 31,295-byte leaf.
    let keys: Vec<_> = (10..26u8).map(|i| key(i).pk).collect();
    let big = PolicyLeaf::new(16, keys, 0, 0, Some(sha256(&X))).unwrap();
    let spent = vec![tree_out(&big.hash())];
    let mut tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    let signers: Vec<(usize, u8)> = (0..16)
        .map(|j| (j, 10 + u8::try_from(j).unwrap()))
        .collect();
    fill(&mut tx, 0, &spent, &big, &[], Some(&X), &signers);
    assert_eq!(tx.inputs[0].witness.items().len(), 19);
    assert_eq!(tx.inputs[0].witness.items()[0].len(), 31_295);
    assert_eq!(verify(&tx, &spent), Ok(()));
}

/// A spend of a one-leaf tree whose leaf is the raw `leaf` bytes, with the given further items.
fn raw_spend(leaf: &[u8], rest: Vec<Vec<u8>>) -> (Transaction, Vec<TxOut>) {
    let spent = vec![tree_out(&ltr_primitives::ptree::leaf_hash(leaf))];
    let mut tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    let mut items = vec![leaf.to_vec(), Vec::new()];
    items.extend(rest);
    tx.inputs[0].witness = Witness(items);
    (tx, spent)
}

#[test]
fn malformed_leaves_are_pt_leaf() {
    // covers: [PT-LEAF]
    let good = PolicyLeaf::new(1, vec![key(4).pk, key(5).pk], 0, 0, None)
        .unwrap()
        .to_bytes();
    let pt_leaf = |r: Result<(), E>| matches!(r, Err(E::BadTreeLeaf { input: 0, .. }));
    let mut cases: Vec<Vec<u8>> = Vec::new();
    for (i, v) in [(0, 2u8), (1, 0), (1, 3), (2, 0), (2, 17), (2, 3), (3, 0x02)] {
        let mut b = good.clone();
        b[i] = v;
        cases.push(b);
    }
    cases.push([good.clone(), vec![0]].concat());
    cases.push(good[..good.len() - 1].to_vec());
    // A repeated key, and relative locks with stray bits or bit 22 and a zero value.
    let dup = {
        let mut b = good.clone();
        let second = 3 + 1953;
        let first = good[3..3 + 1953].to_vec();
        b[second..second + 1953].copy_from_slice(&first);
        b
    };
    cases.push(dup);
    for rel in [0x0040_0000u32, 1 << 16, 1 << 31] {
        let mut b = good.clone();
        let at = good.len() - 12;
        b[at..at + 4].copy_from_slice(&rel.to_le_bytes());
        cases.push(b);
    }
    for leaf in cases {
        let (tx, spent) = raw_spend(&leaf, vec![vec![]; 2]);
        assert!(pt_leaf(verify(&tx, &spent)), "{:?}", verify(&tx, &spent));
    }
    // No item at all: there is no leaf.
    let (mut tx, spent) = raw_spend(&good, vec![]);
    tx.inputs[0].witness = Witness(vec![]);
    assert!(pt_leaf(verify(&tx, &spent)));
}

#[test]
fn bad_paths_are_pt_tree() {
    // covers: [PT-TREE]
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let mut tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(
        &mut tx,
        0,
        &spent,
        &s.claim,
        &s.claim_path(),
        Some(&X),
        &[(0, 2)],
    );
    assert_eq!(verify(&tx, &spent), Ok(()));
    let with_path = |path: Vec<u8>| {
        let mut t = tx.clone();
        t.inputs[0].witness.0[1] = path;
        verify(&t, &spent)
    };
    let full = hashes(&s.claim_path());
    let mut flipped = full.clone();
    flipped[40] ^= 1;
    let nine: Vec<u8> = (0..9u8).flat_map(|i| sha256(&[i]).to_bytes()).collect();
    for (path, why) in [
        (flipped, "one bit flipped"),
        (full[..32].to_vec(), "one hash missing"),
        (full[..31].to_vec(), "31 bytes"),
        ([full.clone(), vec![0]].concat(), "65 bytes"),
        (nine, "9 hashes"),
        (Vec::new(), "empty (the claim leaf is not the root)"),
    ] {
        assert!(
            matches!(with_path(path), Err(E::BadTreePath { input: 0, .. })),
            "{why}"
        );
    }
    // A witness with a leaf and nothing else: no path.
    let mut t = tx.clone();
    t.inputs[0].witness = Witness(vec![s.claim.to_bytes()]);
    assert!(matches!(
        verify(&t, &spent),
        Err(E::BadTreePath { input: 0, .. })
    ));
    // Another leaf of the same tree with the claim's path: the fold misses the root.
    let mut t = tx.clone();
    t.inputs[0].witness.0[0] = s.joint.to_bytes();
    assert!(matches!(
        verify(&t, &spent),
        Err(E::BadTreePath { input: 0, .. })
    ));
}

#[test]
fn preimages_are_pt_hash() {
    // covers: [PT-HASH]
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let mut tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(
        &mut tx,
        0,
        &spent,
        &s.claim,
        &s.claim_path(),
        Some(&X),
        &[(0, 2)],
    );
    let with_preimage = |p: Vec<u8>| {
        let mut t = tx.clone();
        t.inputs[0].witness.0[2] = p;
        verify(&t, &spent)
    };
    let pt_hash = |r: Result<(), E>| matches!(r, Err(E::BadHashLock { input: 0, .. }));
    assert!(pt_hash(with_preimage([0x43; 32].to_vec())), "wrong");
    assert!(pt_hash(with_preimage(X[..31].to_vec())), "31 bytes");
    assert!(
        pt_hash(with_preimage([X.as_slice(), &[0]].concat())),
        "33 bytes"
    );
    assert!(pt_hash(with_preimage(Vec::new())), "empty");
    // A leaf whose lock is the hash of 31 bytes can never be opened: length first.
    let short = PolicyLeaf::new(1, vec![key(2).pk], 0, 0, Some(sha256(&X[..31]))).unwrap();
    let spent31 = vec![tree_out(&short.hash())];
    let mut t = spend_one(&spent31[0], 0, SEQUENCE_FINAL);
    fill(&mut t, 0, &spent31, &short, &[], Some(&X[..31]), &[(0, 2)]);
    assert!(pt_hash(verify(&t, &spent31)));
    // Absent: the witness ends after the path.
    let mut t = tx.clone();
    t.inputs[0].witness.0.truncate(2);
    assert!(pt_hash(verify(&t, &spent)));
    // Absent but the signature is there: it sits where the preimage goes.
    let mut t = tx.clone();
    t.inputs[0].witness.0.remove(2);
    assert!(pt_hash(verify(&t, &spent)));
    // A plain SHA-256, not a tagged hash.
    assert_eq!(s.claim.hash_lock(), Some(sha256(&X)));
}

#[test]
fn slots_are_pt_leaf() {
    // covers: [PT-LEAF]
    let leaf = PolicyLeaf::new(2, vec![key(4).pk, key(5).pk, key(6).pk], 0, 0, None).unwrap();
    let spent = vec![tree_out(&leaf.hash())];
    let base = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    let pt_leaf = |r: Result<(), E>| matches!(r, Err(E::BadTreeLeaf { input: 0, .. }));
    let mut one = base.clone();
    fill(&mut one, 0, &spent, &leaf, &[], None, &[(0, 4)]);
    assert!(pt_leaf(verify(&one, &spent)), "m - 1 signatures");
    let mut three = base.clone();
    fill(
        &mut three,
        0,
        &spent,
        &leaf,
        &[],
        None,
        &[(0, 4), (1, 5), (2, 6)],
    );
    assert!(pt_leaf(verify(&three, &spent)), "m + 1 signatures");
    let mut two = base.clone();
    fill(&mut two, 0, &spent, &leaf, &[], None, &[(0, 4), (1, 5)]);
    assert_eq!(verify(&two, &spent), Ok(()));
    let mut long = two.clone();
    long.inputs[0].witness.0[2].push(0);
    assert!(pt_leaf(verify(&long, &spent)), "a 3,310-byte signature");
    let mut fewer = two.clone();
    fewer.inputs[0].witness.0.pop();
    assert!(pt_leaf(verify(&fewer, &spent)), "n - 1 slots");
    let mut more = two.clone();
    more.inputs[0].witness.0.push(Vec::new());
    assert!(pt_leaf(verify(&more, &spent)), "n + 1 slots");
    // A version 0 leaf given a preimage: one item too many.
    let mut pre = two.clone();
    pre.inputs[0].witness.0.insert(2, X.to_vec());
    assert!(pt_leaf(verify(&pre, &spent)));
}

#[test]
fn signatures_are_bound_to_their_leaf() {
    // covers: [PT-SIG]
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let g = regtest();
    let mut joint = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    fill(
        &mut joint,
        0,
        &spent,
        &s.joint,
        &s.joint_path(),
        None,
        &[(0, 2), (1, 3)],
    );
    assert_eq!(verify(&joint, &spent), Ok(()));
    let with_slot0 = |sig: Vec<u8>| {
        let mut t = joint.clone();
        t.inputs[0].witness.0[2] = sig;
        verify(&t, &spent)
    };
    let pt_sig = |r: Result<(), E>| r == Err(E::BadTreeSignature { input: 0 });
    // Key 2's signature for the claim leaf, reused in the joint leaf.
    let claim_sig = tree_signature(
        &joint,
        0,
        &key(2),
        &s.claim.hash(),
        &spent,
        g,
        TREE_SIGNING_CONTEXT,
    );
    assert!(pt_sig(with_slot0(claim_sig)), "another leaf's hash");
    // Over the bare sighash, under the tree context.
    let msg = ltr_primitives::SighashCache::new(&joint, &spent, g)
        .unwrap()
        .sighash(0)
        .unwrap();
    let bare = key(2)
        .sk
        .sign_deterministic(msg.as_bytes(), TREE_SIGNING_CONTEXT)
        .unwrap();
    assert!(pt_sig(with_slot0(bare.as_bytes().to_vec())), "bare sighash");
    // Over the right message, under the transaction context.
    let tx_ctx = tree_signature(
        &joint,
        0,
        &key(2),
        &s.joint.hash(),
        &spent,
        g,
        TX_SIGNING_CONTEXT,
    );
    assert!(pt_sig(with_slot0(tx_ctx)), "LATARIS/tx/v1");
    // A signature for another input (index 1) of the same transaction.
    let mut two = spend(&[op(1), op(2)], vec![key(9).out(1)]);
    two.inputs[0].sequence = SEQUENCE_FINAL;
    let spent2 = vec![s.out(), s.out()];
    let other = tree_signature(
        &two,
        1,
        &key(2),
        &s.joint.hash(),
        &spent2,
        g,
        TREE_SIGNING_CONTEXT,
    );
    fill(
        &mut two,
        0,
        &spent2,
        &s.joint,
        &s.joint_path(),
        None,
        &[(0, 2), (1, 3)],
    );
    fill(
        &mut two,
        1,
        &spent2,
        &s.joint,
        &s.joint_path(),
        None,
        &[(0, 2), (1, 3)],
    );
    assert_eq!(verify_tx_witnesses_with(&two, &spent2, g, active()), Ok(()));
    two.inputs[0].witness.0[2] = other;
    assert_eq!(
        verify_tx_witnesses_with(&two, &spent2, g, active()),
        Err(E::BadTreeSignature { input: 0 })
    );
    // Swapped slots: each signature under the other key.
    let mut swapped = joint.clone();
    swapped.inputs[0].witness.0.swap(2, 3);
    assert!(pt_sig(verify(&swapped, &spent)));
}

#[test]
fn time_conditions_are_pt_time() {
    // covers: [PT-TIME] [TX-8] [TX-9]
    let leaf_with = |relative: u32, absolute: u64| {
        PolicyLeaf::new(1, vec![key(4).pk], relative, absolute, None).unwrap()
    };
    let tx = |version: u32, lock_time: u64, sequence: u32| {
        let mut t = spend(&[op(1)], vec![key(9).out(1)]);
        t.version = version;
        t.lock_time = lock_time;
        t.inputs[0].sequence = sequence;
        t
    };
    let ok = |t: &Transaction, l: &PolicyLeaf| check_tree_locks(t, 0, l).is_ok();
    // Zero means no lock: any version, lock time and sequence.
    let none = leaf_with(0, 0);
    for t in [tx(1, 0, SEQUENCE_FINAL), tx(2, 7, 0), tx(0, T, 1 << 31)] {
        assert!(ok(&t, &none));
    }
    // A relative height lock of 10 blocks.
    let rel = leaf_with(10, 0);
    assert!(ok(&tx(2, 0, 10), &rel), "at the threshold");
    assert!(ok(&tx(2, 0, 11), &rel));
    assert!(!ok(&tx(2, 0, 9), &rel), "low 16 bits below");
    assert!(!ok(&tx(1, 0, 10), &rel), "version 1");
    assert!(!ok(&tx(2, 0, 0xA | (1 << 31)), &rel), "bit 31 set");
    assert!(
        !ok(&tx(2, 0, 0xA | (1 << 22)), &rel),
        "time kind for a height lock"
    );
    // A relative time lock of 3 × 512 s.
    let relt = leaf_with(0x0040_0003, 0);
    assert!(ok(&tx(2, 0, 0x0040_0003), &relt));
    assert!(!ok(&tx(2, 0, 3), &relt), "height kind for a time lock");
    assert!(!ok(&tx(2, 0, 0x0040_0002), &relt));
    // An absolute time lock T.
    let abs = leaf_with(0, T);
    assert!(
        ok(&tx(1, T, 0), &abs),
        "lock time at the lock; version 1 is fine"
    );
    assert!(ok(&tx(2, T + 1, SEQUENCE_FINAL - 1), &abs));
    assert!(!ok(&tx(2, T - 1, 0), &abs), "below");
    assert!(!ok(&tx(2, 1_000, 0), &abs), "a height for a time lock");
    assert!(!ok(&tx(2, 0, 0), &abs), "no lock time");
    assert!(!ok(&tx(2, T, SEQUENCE_FINAL), &abs), "a final sequence");
    // An absolute height lock, at the 500,000,000 boundary.
    let abs_h = leaf_with(0, 499_999_999);
    assert!(ok(&tx(2, 499_999_999, 0), &abs_h));
    assert!(
        !ok(&tx(2, 500_000_000, 0), &abs_h),
        "a time for a height lock"
    );
    let abs_t = leaf_with(0, 500_000_000);
    assert!(ok(&tx(2, 500_000_000, 0), &abs_t));
    assert!(!ok(&tx(2, 499_999_999, 0), &abs_t));
    // Both locks.
    let both = leaf_with(5, 100);
    assert!(ok(&tx(2, 100, 5), &both));
    assert!(!ok(&tx(2, 100, 4), &both));
    assert!(!ok(&tx(2, 99, 5), &both));
    // Through the whole check: the refund leaf with a lock time below T is [PT-TIME].
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let mut early = spend_one(&spent[0], T - 1, SEQUENCE_FINAL - 1);
    fill(
        &mut early,
        0,
        &spent,
        &s.refund,
        &s.refund_path(),
        None,
        &[(0, 3)],
    );
    assert!(matches!(
        verify(&early, &spent),
        Err(E::TreeLockNotMet { input: 0, .. })
    ));
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario: each way several inputs share a lock time
fn one_lock_time_for_every_tree_input() {
    // covers: [PT-TIME]
    let (a, b) = (Swap::new(T), Swap::new(T + 3_600));
    let spent = vec![a.out(), b.out()];
    let two = |lock_time: u64| {
        let mut t = spend(&[op(1), op(2)], vec![key(9).out(1)]);
        t.lock_time = lock_time;
        t.inputs[0].sequence = SEQUENCE_FINAL - 1;
        t.inputs[1].sequence = SEQUENCE_FINAL - 1;
        t
    };
    // Two refunds with different absolutes: valid at the larger one, not below it.
    let refunds = |lock_time: u64| {
        let mut t = two(lock_time);
        fill(
            &mut t,
            0,
            &spent,
            &a.refund,
            &a.refund_path(),
            None,
            &[(0, 3)],
        );
        fill(
            &mut t,
            1,
            &spent,
            &b.refund,
            &b.refund_path(),
            None,
            &[(0, 3)],
        );
        verify(&t, &spent)
    };
    assert_eq!(refunds(T + 3_600), Ok(()));
    assert!(matches!(
        refunds(T),
        Err(E::TreeLockNotMet { input: 1, .. })
    ));
    // A claim and a refund (different leaves) at one lock time.
    let mut t = two(T + 3_600);
    fill(
        &mut t,
        0,
        &spent,
        &a.claim,
        &a.claim_path(),
        Some(&X),
        &[(0, 2)],
    );
    fill(
        &mut t,
        1,
        &spent,
        &b.refund,
        &b.refund_path(),
        None,
        &[(0, 3)],
    );
    assert_eq!(verify(&t, &spent), Ok(()));
    // One input with no absolute (the joint leaf) constrains nothing.
    let mut t = two(T);
    fill(
        &mut t,
        0,
        &spent,
        &a.refund,
        &a.refund_path(),
        None,
        &[(0, 3)],
    );
    fill(
        &mut t,
        1,
        &spent,
        &b.joint,
        &b.joint_path(),
        None,
        &[(0, 2), (1, 3)],
    );
    assert_eq!(verify(&t, &spent), Ok(()));
    // A height absolute and a time absolute: no lock time satisfies both.
    let h = Swap::new(1_000);
    let mixed_spent = vec![a.out(), h.out()];
    for lock_time in [1_000, T, u64::MAX] {
        let mut t = two(lock_time);
        fill(
            &mut t,
            0,
            &mixed_spent,
            &a.refund,
            &a.refund_path(),
            None,
            &[(0, 3)],
        );
        fill(
            &mut t,
            1,
            &mixed_spent,
            &h.refund,
            &h.refund_path(),
            None,
            &[(0, 3)],
        );
        assert!(
            matches!(verify(&t, &mixed_spent), Err(E::TreeLockNotMet { .. })),
            "{lock_time}"
        );
    }
}

#[test]
fn version_5_is_reserved_only_under_the_base_rules() {
    // covers: [LOCK-5] [PT-TREE]
    // An empty witness, and a claim with the wrong preimage: invalid on every network, where the
    // policy tree is active from genesis (SPEC §6.1), and valid (anyone can spend) only under the base
    // rules, which no network uses from genesis on.
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let empty = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    let mut wrong = empty.clone();
    fill(
        &mut wrong,
        0,
        &spent,
        &s.claim,
        &s.claim_path(),
        Some(&[0; 32]),
        &[(0, 2)],
    );
    for tx in [&empty, &wrong] {
        assert!(verify(tx, &spent).is_err());
        assert_eq!(
            verify_tx_witnesses_with(tx, &spent, regtest(), WitnessRules::BASE),
            Ok(())
        );
        for n in [Network::Main, Network::Devnet] {
            let p = params(n);
            assert!(
                verify_tx_witnesses(tx, &spent, p.genesis_hash).is_err(),
                "{n}"
            );
            for height in [0, 1, u32::MAX] {
                assert!(
                    verify_tx_witnesses_with(tx, &spent, p.genesis_hash, p.witness_rules(height))
                        .is_err(),
                    "{n} at {height}"
                );
            }
        }
    }
    // A version 0x05 output whose program is not 32 bytes stays [LOCK-5] where active too.
    for len in [0usize, 31, 33, 80] {
        let odd = vec![TxOut {
            value: Amount::from_units(10_000),
            lock: OutputLock {
                version: 5,
                program: vec![7; len],
            },
        }];
        let tx = spend_one(&odd[0], 0, SEQUENCE_FINAL);
        assert_eq!(verify(&tx, &odd), Ok(()), "{len}-byte program");
    }
}

#[test]
fn the_signature_cache_commits_to_the_policy_tree_rules() {
    // covers: [POL-10] [PT-TREE]
    let s = Swap::new(T);
    let spent = vec![s.out()];
    let tx = spend_one(&spent[0], 0, SEQUENCE_FINAL);
    let g = regtest();
    let cache = SigCache::default();
    cache
        .verify_and_store(&tx, &spent, g, WitnessRules::BASE)
        .unwrap();
    assert!(matches!(
        cache.verify_for_block(&tx, &spent, g, active()),
        Err(E::BadTreeLeaf { .. })
    ));
    assert_eq!(cache.hits(), 0);
}

#[test]
fn policy_tree_error_ids_match_messages() {
    // covers: [PT-TREE] [PT-LEAF] [PT-HASH] [PT-TIME] [PT-SIG]
    for (e, rule) in [
        (
            E::BadTreeLeaf {
                input: 0,
                reason: "x",
            },
            "PT-LEAF",
        ),
        (
            E::BadTreePath {
                input: 0,
                reason: "x",
            },
            "PT-TREE",
        ),
        (
            E::TreeLockNotMet {
                input: 0,
                reason: "x",
            },
            "PT-TIME",
        ),
        (
            E::BadHashLock {
                input: 0,
                reason: "x",
            },
            "PT-HASH",
        ),
        (E::BadTreeSignature { input: 0 }, "PT-SIG"),
    ] {
        assert_eq!(e.rule(), rule);
        assert!(e.to_string().starts_with(&format!("[{rule}] ")), "{e}");
        assert!(
            e.is_witness_failure(),
            "{e}: another witness may spend the same txid"
        );
        assert!(
            !e.depends_on_tip() && e.is_permanent() && !e.is_mutation(),
            "{e}"
        );
    }
}
