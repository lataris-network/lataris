//! The mempool next to the height that activates savings outputs ([POL-2], [POL-4], [POL-9]): it goes by
//! the rules of the next block, through a reorganisation across the height and a restart next to it.

use ltr_consensus::Params;
use ltr_consensus::testkit::{TestSlhKey, private_network, sign_p2hyb, sign_p2slh};
use ltr_primitives::lock::VERSION_P2SLH;
use ltr_primitives::{COIN, OutputLock};

use super::*;

/// The activation height of these tests.
const A: u32 = 110;
const FEE: u64 = 20_000;

fn open_on(dir: &Path, params: &'static Params) -> Node {
    Node::open_private(NodeConfig::new(dir, params.network), params).expect("open")
}

/// The testnet's genesis, with savings outputs active from height `a`.
fn network(a: u32) -> &'static Params {
    private_network(Network::Devnet, Some(a))
}

fn mine_to(node: &Node, height: u32) {
    let tip = node.state().chain.height();
    node.generate(height - tip, &TestKey::new(1).lock(), 1_000_000)
        .expect("generate");
}

/// Mine one block with `txs`, which the mempool may refuse.
fn mine_with(node: &Node, txs: Vec<Transaction>) {
    let (parent, height) = {
        let st = node.state();
        (st.chain.tip().header, st.chain.height() + 1)
    };
    let time = parent.time + 1;
    let payee = TestKey::new(1).lock();
    let fees = ltr_primitives::Amount::ZERO;
    let b = ltr_consensus::testkit::build_block(
        node.params(),
        &parent,
        height,
        time,
        &payee,
        fees,
        txs,
    );
    assert_eq!(node.submit_block(&b).expect("block"), BlockOutcome::NewTip);
}

fn tip(node: &Node) -> (u32, BlockHash) {
    let st = node.state();
    (st.chain.height(), st.chain.tip().hash)
}

/// The keys of the savings locks here.
fn keys() -> (TestKey, TestSlhKey) {
    (TestKey::new(2), TestSlhKey::new(3))
}

/// The two savings locks: P2SLH and hybrid.
fn locks() -> [OutputLock; 2] {
    let (ml, slh) = keys();
    [slh.lock(), slh.hybrid_lock(&ml)]
}

/// A payment from the coinbase of block `height` (the key is `TestKey(1)`) to `lock`.
fn to_lock(node: &Node, height: u32, lock: &OutputLock) -> Transaction {
    let (op, prev) = coinbase_out(node, height);
    let key = TestKey::new(1);
    let paid = TxOut {
        value: ltr_primitives::Amount::from_units(COIN),
        lock: lock.clone(),
    };
    let change = key.out(prev.value.units() - COIN - FEE);
    let mut tx = spend(&[op], vec![paid, change]);
    sign_p2pqh(&mut tx, 0, &key, &[prev], node.params().genesis_hash);
    tx
}

/// A spend of the savings output 0 of `fund`, signed or with an empty witness.
fn spend_savings(node: &Node, fund: &Transaction, signed: bool) -> Transaction {
    let out = vec![TestKey::new(9).out(COIN - FEE)];
    let mut tx = spend(&[OutPoint::new(fund.txid(), 0)], out);
    let (ml, slh) = keys();
    let spent = &fund.outputs[..1];
    let genesis = node.params().genesis_hash;
    if !signed {
    } else if spent[0].lock.version == VERSION_P2SLH {
        sign_p2slh(&mut tx, 0, &slh, spent, genesis);
    } else {
        sign_p2hyb(&mut tx, 0, &ml, &slh, spent, genesis);
    }
    tx
}

/// Refused for being nonstandard ([POL-2]).
fn nonstandard(r: &Result<Accepted, MempoolError>) {
    assert!(
        matches!(r, Err(MempoolError::Policy { rule: "POL-2", .. })),
        "{r:?}"
    );
}

/// A chain at height `A − 2` on `params` whose block 103 made one output of each savings lock, by the
/// transactions returned.
fn with_savings_outputs(dir: &Path, params: &'static Params) -> (Node, [Transaction; 2]) {
    let node = open_on(dir, params);
    mine_to(&node, 102);
    let locks = locks();
    let fund = [1, 2].map(|h| to_lock(&node, h, &locks[h as usize - 1]));
    mine_with(&node, fund.to_vec());
    mine_to(&node, A - 2);
    (node, fund)
}

#[test]
fn the_mempool_takes_savings_transactions_once_the_next_block_is_at_the_height() {
    // covers: [POL-2] [POL-4] [LOCK-6] [LOCK-7]
    let dir = tempfile::tempdir().expect("tmp");
    let (node, fund) = with_savings_outputs(dir.path(), network(A));
    // The next block is A − 1: nothing that makes or spends a savings output, signed or not.
    for lock in &locks() {
        nonstandard(&node.submit_tx(to_lock(&node, 3, lock)));
    }
    for f in &fund {
        nonstandard(&node.submit_tx(spend_savings(&node, f, true)));
        nonstandard(&node.submit_tx(spend_savings(&node, f, false)));
    }
    // The next block is A: both, if signed.
    mine_to(&node, A - 1);
    for f in &fund {
        let r = node.submit_tx(spend_savings(&node, f, false));
        assert!(
            matches!(&r, Err(MempoolError::Consensus(e)) if e.is_witness_failure()),
            "{r:?}"
        );
        node.submit_tx(spend_savings(&node, f, true))
            .expect("signed");
    }
    for (h, lock) in [3, 4].into_iter().zip(&locks()) {
        node.submit_tx(to_lock(&node, h, lock)).expect("standard");
    }
    // The block at A carries all four.
    mine_to(&node, A);
    assert!(node.state().mempool.is_empty());
    let st = node.state();
    let block = st.chain.read_block(&st.chain.tip().hash).expect("read");
    assert_eq!(block.expect("block").txs.len(), 5);
}

#[test]
fn a_reorganisation_below_the_height_takes_savings_transactions_out_of_the_mempool() {
    // covers: [POL-9] [POL-2] [CHAIN-1]
    let dir = tempfile::tempdir().expect("tmp");
    let (node, fund) = with_savings_outputs(dir.path(), network(A));
    mine_to(&node, A - 1);
    let below = tip(&node).1;
    let ordinary = pay(&node, &TestKey::new(1), coinbase_out(&node, 5), FEE);
    let savings = [
        spend_savings(&node, &fund[0], true),
        spend_savings(&node, &fund[1], true),
        to_lock(&node, 3, &locks()[1]),
    ];
    let submit = |n: &Node| {
        n.submit_tx(ordinary.clone()).expect("ordinary");
        for tx in &savings {
            n.submit_tx(tx.clone()).expect("savings");
        }
    };
    let holds = |n: &Node, tx: &Transaction| n.state().mempool.get(&tx.txid()).is_some();
    submit(&node);
    // The tip falls to A − 2, so the next block is below the height: only the ordinary payment stays.
    node.invalidate_block(below).expect("invalidate");
    assert_eq!(tip(&node).0, A - 2);
    assert!(holds(&node, &ordinary));
    assert!(savings.iter().all(|tx| !holds(&node, tx)));

    // Mined at A, then both blocks undone: the same.
    node.reconsider_block(below).expect("reconsider");
    for tx in &savings {
        node.submit_tx(tx.clone()).expect("savings again");
    }
    mine_to(&node, A);
    assert!(node.state().mempool.is_empty());
    let at = tip(&node).1;
    node.invalidate_block(at).expect("invalidate");
    assert_eq!(
        node.state().mempool.len(),
        4,
        "back for the next block at A"
    );
    node.invalidate_block(below).expect("invalidate");
    assert!(holds(&node, &ordinary));
    assert_eq!(node.state().mempool.len(), 1);
}

#[test]
fn a_savings_transaction_checked_at_the_height_is_judged_again_if_the_tip_falls_meanwhile() {
    // covers: [POL-4] [POL-10] [LOCK-7]
    let dir = tempfile::tempdir().expect("tmp");
    let (node, fund) = with_savings_outputs(dir.path(), network(A));
    mine_to(&node, A - 1);
    let below = tip(&node).1;
    let tx = spend_savings(&node, &fund[1], true);
    nonstandard(&submit_racing(&node, &tx, move |n| {
        n.invalidate_block(below).expect("invalidate");
    }));
    assert!(node.state().mempool.is_empty());
}

#[test]
fn a_restart_next_to_the_height_keeps_the_mempool_only_by_the_next_blocks_rules() {
    // covers: [POL-2] [POL-9] [CHAIN-1]
    let dir = tempfile::tempdir().expect("tmp");
    let (node, fund) = with_savings_outputs(dir.path(), network(A));
    mine_to(&node, A - 1);
    let spends = [0, 1].map(|i| spend_savings(&node, &fund[i], true));
    for tx in &spends {
        node.submit_tx(tx.clone()).expect("savings");
    }
    let restart = |node: Node, params| {
        node.shutdown().expect("shutdown");
        drop(node);
        open_on(dir.path(), params)
    };
    // The next block is still A: both transactions are there, and the block at A takes them.
    let node = restart(node, network(A));
    assert_eq!((tip(&node).0, node.state().mempool.len()), (A - 1, 2));
    // With a release whose height is later (or that has none), the next block is below it: neither.
    let node = restart(node, network(A + 1));
    assert!(node.state().mempool.is_empty());
    nonstandard(&node.submit_tx(spends[0].clone()));
    let node = restart(node, network(A));
    for tx in &spends {
        node.submit_tx(tx.clone()).expect("savings");
    }
    mine_to(&node, A);
    assert!(node.state().mempool.is_empty());
    let node = restart(node, network(A));
    assert_eq!(tip(&node).0, A);
}
