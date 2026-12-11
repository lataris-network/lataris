//! [PT-TREE] activating at a later height, end to end: block connection applies the rules of each
//! block's own height, a block at A−1 and a block at A are judged differently, and a
//! reorganisation across A judges each block again by its new height. Regtest activates at
//! genesis; these tests set the activation height as a parameter.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_chain::{BlockOutcome, ChainConfig, Chainstate};
use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_consensus::{Params, params};
use ltr_crypto::Hash256;
use ltr_primitives::{Amount, Block, COIN, Network, OutPoint, OutputLock, Transaction, TxOut};

const NOW: u64 = 4_000_000_000;
/// The activation height of these tests.
const A: u32 = 110;

/// Regtest's parameters with policy trees active from height `a`.
fn activating_at(a: u32) -> &'static Params {
    let mut p = params(Network::Regtest).clone();
    p.policy_tree_activation = Some(a);
    Box::leak(Box::new(p))
}

struct H {
    _dir: tempfile::TempDir,
    cs: Chainstate,
    p: &'static Params,
}

fn harness() -> H {
    let dir = tempfile::tempdir().expect("tmp");
    let p = activating_at(A);
    let cs = Chainstate::open(dir.path(), p, ChainConfig::default()).expect("open");
    H { _dir: dir, cs, p }
}

fn block_on(
    p: &Params,
    parent: &Block,
    height: u32,
    payee: &OutputLock,
    fees: u64,
    txs: Vec<Transaction>,
) -> Block {
    build_block(
        p,
        &parent.header,
        height,
        parent.header.time + 1,
        payee,
        Amount::from_units(fees),
        txs,
    )
}

/// Connect `b` as the new tip.
fn connect(h: &mut H, b: &Block) {
    assert_eq!(
        h.cs.process_block(b, NOW).expect("accept"),
        BlockOutcome::NewTip
    );
}

/// Mine empty blocks on `tip` up to `height`.
fn extend_to(h: &mut H, tip: &Block, height: u32, payee: &OutputLock) -> Vec<Block> {
    let mut out = Vec::new();
    let mut parent = tip.clone();
    for n in (h.cs.height() + 1)..=height {
        let b = block_on(h.p, &parent, n, payee, 0, vec![]);
        connect(h, &b);
        parent = b.clone();
        out.push(b);
    }
    out
}

/// A spend of output `vout` of `prev` with an empty witness: anyone may spend a version 0x05
/// output so while trees are not active ([LOCK-5]); once they are, it is not a tree spend.
fn take(prev: &Transaction, vout: u32, to: &TestKey) -> Transaction {
    let value = prev.outputs[vout as usize].value.units();
    spend(
        &[OutPoint::new(prev.txid(), vout)],
        vec![to.out(value - 1_000)],
    )
}

/// The chain up to A − 2 with two tree outputs (any root: no tree rule applies yet) confirmed.
fn setup() -> (H, TestKey, Transaction, Block) {
    let mut h = harness();
    let a = TestKey::new(1);
    let g = h.p.genesis.clone();
    let blocks = extend_to(&mut h, &g, 101, &a.lock());
    let cb1 = blocks[0].txs[0].clone();
    let tree = OutputLock::policy_tree(&Hash256::from_bytes([7; 32]));
    let mut fund = spend(
        &[OutPoint::new(cb1.txid(), 0)],
        vec![
            TxOut {
                value: Amount::from_units(10 * COIN),
                lock: tree.clone(),
            },
            TxOut {
                value: Amount::from_units(10 * COIN),
                lock: tree,
            },
            a.out(30 * COIN - 5_000),
        ],
    );
    sign_p2pqh(
        &mut fund,
        0,
        &a,
        &[cb1.outputs[0].clone()],
        h.p.genesis_hash,
    );
    let b102 = block_on(
        h.p,
        blocks.last().unwrap(),
        102,
        &a.lock(),
        5_000,
        vec![fund.clone()],
    );
    connect(&mut h, &b102);
    let rest = extend_to(&mut h, &b102, A - 2, &a.lock());
    let tip = rest.last().unwrap().clone();
    (h, a, fund, tip)
}

#[test]
fn a_block_at_a_minus_one_and_a_block_at_a_are_judged_by_their_heights() {
    // covers: [PT-TREE]
    let (mut h, a, fund, tip) = setup();
    assert!(!h.p.policy_tree_active(A - 1) && h.p.policy_tree_active(A));
    // At A − 1 the tree output is still anyone-can-spend.
    let at_a_minus_1 = block_on(h.p, &tip, A - 1, &a.lock(), 1_000, vec![take(&fund, 0, &a)]);
    connect(&mut h, &at_a_minus_1);
    // At A the same kind of spend breaks [PT-TREE]: the block is refused, the tip stays.
    let at_a = block_on(
        h.p,
        &at_a_minus_1,
        A,
        &a.lock(),
        1_000,
        vec![take(&fund, 1, &a)],
    );
    assert!(h.cs.process_block(&at_a, NOW).is_err());
    assert_eq!(h.cs.tip().hash, at_a_minus_1.hash());
    // An empty block at A is fine.
    let empty = block_on(h.p, &at_a_minus_1, A, &a.lock(), 0, vec![]);
    connect(&mut h, &empty);
}

#[test]
fn a_reorganisation_across_a_judges_each_block_by_its_new_height() {
    // covers: [PT-TREE] [CHAIN-1]
    let (mut h, a, fund, tip) = setup();
    let x = block_on(h.p, &tip, A - 1, &a.lock(), 1_000, vec![take(&fund, 0, &a)]);
    connect(&mut h, &x);
    // A heavier branch from A − 2 that carries the same spend one block later, at A.
    let b = TestKey::new(2);
    let y1 = block_on(h.p, &tip, A - 1, &b.lock(), 0, vec![]);
    let y2 = block_on(h.p, &y1, A, &b.lock(), 1_000, vec![take(&fund, 0, &a)]);
    let y3 = block_on(h.p, &y2, A + 1, &b.lock(), 0, vec![]);
    assert_eq!(
        h.cs.process_block(&y1, NOW).expect("stored"),
        BlockOutcome::Stored
    );
    assert!(
        h.cs.process_block(&y2, NOW).is_err(),
        "the spend is invalid at A"
    );
    assert!(
        h.cs.process_block(&y3, NOW).is_err(),
        "nor can a child of it connect"
    );
    assert_eq!(
        h.cs.tip().hash,
        x.hash(),
        "the chain stays where the spend was valid"
    );
    // The same branch without the spend reorganises across A, undoing the spend at A − 1.
    let z2 = block_on(h.p, &y1, A, &b.lock(), 0, vec![]);
    let z3 = block_on(h.p, &z2, A + 1, &b.lock(), 0, vec![]);
    let _ = h.cs.process_block(&z2, NOW).expect("stored or connected");
    assert_eq!(
        h.cs.process_block(&z3, NOW).expect("reorg"),
        BlockOutcome::NewTip
    );
    assert_eq!(h.cs.tip().hash, z3.hash());
    let unspent = h.cs.coin(&OutPoint::new(fund.txid(), 0)).expect("read");
    assert!(unspent.is_some(), "the tree output is unspent again");
    // Above A an empty-witness spend of it is no longer valid.
    let late = block_on(h.p, &z3, A + 2, &b.lock(), 1_000, vec![take(&fund, 0, &a)]);
    assert!(h.cs.process_block(&late, NOW).is_err());
}
