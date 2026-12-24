//! Mempool tests against a real regtest chainstate.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use ltr_chain::{ChainConfig, Chainstate};
use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_consensus::{Params, params};
use ltr_primitives::{COIN, MultisigPolicy, Network, OutputLock, Witness};

const NOW: u64 = 4_000_000_000;

struct H {
    _dir: tempfile::TempDir,
    cs: Chainstate,
    p: &'static Params,
    key: TestKey,
    /// `coinbases[i]` is the coinbase of height `i + 1`.
    coinbases: Vec<Transaction>,
    tip: Block,
    pool: Mempool,
}

fn harness(blocks: u32) -> H {
    harness_with(blocks, MempoolConfig::default())
}

fn harness_with(blocks: u32, config: MempoolConfig) -> H {
    let dir = tempfile::tempdir().expect("tmp");
    let p = params(Network::Regtest);
    let cs = Chainstate::open(dir.path(), p, ChainConfig::default()).expect("open");
    let mut h = H {
        _dir: dir,
        cs,
        p,
        key: TestKey::new(1),
        coinbases: Vec::new(),
        tip: p.genesis.clone(),
        pool: Mempool::new(config),
    };
    for _ in 0..blocks {
        mine(&mut h, vec![], 0);
    }
    h
}

/// Mine a block with `txs` paying `fees` on the tip.
fn mine(h: &mut H, txs: Vec<Transaction>, fees: u64) -> Block {
    let height = h.cs.height() + 1;
    let b = build_block(
        h.p,
        &h.tip.header,
        height,
        h.tip.header.time + 1,
        &h.key.lock(),
        Amount::from_units(fees),
        txs,
    );
    h.cs.process_block(&b, NOW).expect("block");
    h.coinbases.push(b.txs[0].clone());
    h.tip = b.clone();
    b
}

fn coin(tx: &Transaction, vout: u32) -> (OutPoint, TxOut) {
    (
        OutPoint::new(tx.txid(), vout),
        tx.outputs[vout as usize].clone(),
    )
}

/// The mature coinbase output of height `height`.
fn cb(h: &H, height: u32) -> (OutPoint, TxOut) {
    coin(&h.coinbases[height as usize - 1], 0)
}

/// Spend `inputs` (all owned by the harness key) to `outs`, signed.
fn signed(h: &H, inputs: &[(OutPoint, TxOut)], outs: Vec<TxOut>) -> Transaction {
    let ops: Vec<_> = inputs.iter().map(|i| i.0).collect();
    let spent: Vec<_> = inputs.iter().map(|i| i.1.clone()).collect();
    let mut tx = spend(&ops, outs);
    for i in 0..ops.len() {
        sign_p2pqh(&mut tx, i, &h.key, &spent, h.p.genesis_hash);
    }
    tx
}

/// Spend `input` to one output, paying exactly `rate` units/vB.
fn at_rate(h: &H, input: (OutPoint, TxOut), rate: u64) -> Transaction {
    let value = input.1.value.units();
    let probe = signed(h, std::slice::from_ref(&input), vec![h.key.out(value)]);
    signed(h, &[input], vec![h.key.out(value - rate * probe.vsize())])
}

/// Spend `input` to one output, paying `fee`.
fn with_fee(h: &H, input: (OutPoint, TxOut), fee: u64) -> Transaction {
    let value = input.1.value.units();
    signed(h, &[input], vec![h.key.out(value - fee)])
}

fn accept(h: &mut H, tx: &Transaction) -> Result<Accepted, MempoolError> {
    h.pool.accept(tx.clone(), &h.cs, NOW)
}

fn rule(r: Result<Accepted, MempoolError>) -> &'static str {
    match r {
        Err(MempoolError::Policy { rule, .. }) => rule,
        other => panic!("expected a policy error, got {other:?}"),
    }
}

#[test]
fn accepts_valid_and_enforces_min_relay_fee() {
    // covers: [POL-1]
    let mut h = harness(110);
    let low = at_rate(&h, cb(&h, 1), 0);
    assert_eq!(rule(accept(&mut h, &low)), "POL-1");
    let ok = at_rate(&h, cb(&h, 1), 1);
    let a = accept(&mut h, &ok).expect("accept");
    assert_eq!(a.txid, ok.txid());
    assert_eq!(a.fee.units(), ok.vsize());
    assert_eq!(accept(&mut h, &ok), Err(MempoolError::AlreadyInMempool));
    assert_eq!(h.pool.len(), 1);
    assert_eq!(h.pool.info().vsize, ok.vsize());
    assert_eq!(h.pool.spender(&cb(&h, 1).0), Some(ok.txid()));
}

#[test]
fn standardness() {
    // covers: [POL-2] [POL-3]
    let mut h = harness(110);
    let mut v3 = with_fee(&h, cb(&h, 1), 10_000);
    v3.version = 3;
    assert_eq!(rule(accept(&mut h, &v3)), "POL-2");

    let total = 50 * COIN;
    let dust = signed(
        &h,
        &[cb(&h, 1)],
        vec![h.key.out(4_999), h.key.out(total - 4_999 - 10_000)],
    );
    assert_eq!(rule(accept(&mut h, &dust)), "POL-3");
    let at_limit = signed(
        &h,
        &[cb(&h, 1)],
        vec![
            h.key.out(DUST_LIMIT),
            h.key.out(total - DUST_LIMIT - 10_000),
        ],
    );
    accept(&mut h, &at_limit).expect("5,000 units is not dust");

    let data = |d: &[u8]| TxOut {
        value: Amount::ZERO,
        lock: OutputLock::data(d).expect("data"),
    };
    let two_data = signed(
        &h,
        &[cb(&h, 2)],
        vec![data(b"a"), data(b"b"), h.key.out(total - 10_000)],
    );
    assert_eq!(rule(accept(&mut h, &two_data)), "POL-2");
    let one_data = signed(
        &h,
        &[cb(&h, 2)],
        vec![data(b"a"), h.key.out(total - 10_000)],
    );
    accept(&mut h, &one_data).expect("one data carrier is standard");

    let reserved = TxOut {
        value: Amount::from_units(COIN),
        lock: OutputLock {
            version: 7,
            program: vec![1; 32],
        },
    };
    let to_reserved = signed(
        &h,
        &[cb(&h, 3)],
        vec![reserved, h.key.out(total - COIN - 10_000)],
    );
    assert_eq!(rule(accept(&mut h, &to_reserved)), "POL-2");
}

#[test]
fn next_block_validity() {
    // covers: [POL-4]
    let mut h = harness(110);
    // Tip 110, next block 111: coinbases up to height 11 are mature, 12 is not.
    let mature = with_fee(&h, cb(&h, 11), 10_000);
    accept(&mut h, &mature).expect("mature");
    let immature = with_fee(&h, cb(&h, 12), 10_000);
    assert!(matches!(
        accept(&mut h, &immature),
        Err(MempoolError::Consensus(ConsensusError::ImmatureCoinbase(_)))
    ));

    // Absolute lock time: final only from height 111.
    let mut locked = with_fee(&h, cb(&h, 1), 10_000);
    locked.lock_time = 112;
    locked.inputs[0].sequence = 0xFFFF_FFFE;
    let locked = signed_again(&h, locked, &[cb(&h, 1)]);
    assert!(matches!(
        accept(&mut h, &locked),
        Err(MempoolError::Consensus(ConsensusError::NonFinal(_)))
    ));

    // Missing inputs.
    let ghost = (
        OutPoint::new(Txid(ltr_crypto::Hash256::from_bytes([9; 32])), 0),
        h.key.out(COIN),
    );
    let ghost_spend = with_fee(&h, ghost, 10_000);
    assert!(matches!(
        accept(&mut h, &ghost_spend),
        Err(MempoolError::MissingInputs(_))
    ));

    // Bad signature.
    let mut forged = with_fee(&h, cb(&h, 2), 10_000);
    forged.inputs[0].witness.0[1][7] ^= 1;
    assert!(matches!(
        accept(&mut h, &forged),
        Err(MempoolError::Consensus(ConsensusError::BadSignature { .. }))
    ));

    // Unconfirmed parent: the child is accepted and linked.
    let parent = with_fee(&h, cb(&h, 3), 10_000);
    accept(&mut h, &parent).expect("parent");
    let child = with_fee(&h, coin(&parent, 0), 10_000);
    accept(&mut h, &child).expect("child");
    assert!(
        h.pool
            .get(&child.txid())
            .unwrap()
            .parents()
            .contains(&parent.txid())
    );
    assert!(
        h.pool
            .get(&parent.txid())
            .unwrap()
            .children()
            .contains(&child.txid())
    );
}

/// Re-sign `tx` after changing fields the signature commits to.
fn signed_again(h: &H, mut tx: Transaction, inputs: &[(OutPoint, TxOut)]) -> Transaction {
    let spent: Vec<_> = inputs.iter().map(|i| i.1.clone()).collect();
    for i in 0..tx.inputs.len() {
        sign_p2pqh(&mut tx, i, &h.key, &spent, h.p.genesis_hash);
    }
    tx
}

#[test]
fn ancestor_and_descendant_limits() {
    // covers: [POL-5]
    let mut h = harness(110);
    let mut prev = cb(&h, 1);
    for i in 0..25 {
        let tx = with_fee(&h, prev, 10_000);
        accept(&mut h, &tx).unwrap_or_else(|e| panic!("chain tx {i}: {e}"));
        prev = coin(&tx, 0);
    }
    let too_deep = with_fee(&h, prev, 10_000);
    assert_eq!(rule(accept(&mut h, &too_deep)), "POL-5");

    // One parent with 25 outputs: 24 children fit (parent + 24 = 25), the 25th does not.
    let value = 2 * COIN - 10_000;
    let fan = signed(
        &h,
        &[cb(&h, 2)],
        (0..25).map(|_| h.key.out(value)).collect(),
    );
    accept(&mut h, &fan).expect("fan");
    for vout in 0..24 {
        let t = with_fee(&h, coin(&fan, vout), 10_000);
        accept(&mut h, &t).expect("child");
    }
    let t = with_fee(&h, coin(&fan, 24), 10_000);
    assert_eq!(rule(accept(&mut h, &t)), "POL-5");
    h.pool.assert_scores();
}

#[test]
fn replace_by_fee() {
    // covers: [POL-6]
    let mut h = harness(110);
    let original = with_fee(&h, cb(&h, 1), 10_000);
    accept(&mut h, &original).expect("original");
    let child = with_fee(&h, coin(&original, 0), 10_000);
    accept(&mut h, &child).expect("child");

    // Same fee: rejected (fee rate not higher).
    let same = signed(
        &h,
        &[cb(&h, 1)],
        vec![h.key.out(50 * COIN - 10_000), h.key.out(DUST_LIMIT)],
    );
    assert_eq!(rule(accept(&mut h, &same)), "POL-6");
    // Higher rate but not paying for everything evicted (original + child) plus its own size.
    let short = with_fee(&h, cb(&h, 1), 20_000 + original.vsize() - 1);
    assert_eq!(rule(accept(&mut h, &short)), "POL-6");
    // Enough: replaces the original and its child.
    let good = with_fee(&h, cb(&h, 1), 20_000 + original.vsize());
    let a = accept(&mut h, &good).expect("replacement");
    let mut replaced = a.replaced.clone();
    replaced.sort();
    let mut expect = vec![original.txid(), child.txid()];
    expect.sort();
    assert_eq!(replaced, expect);
    assert_eq!(h.pool.len(), 1);
    assert!(h.pool.get(&child.txid()).is_none());

    // (d) a replacement may not add a new unconfirmed input.
    let other = with_fee(&h, cb(&h, 2), 10_000);
    accept(&mut h, &other).expect("other");
    let sneaky = signed(
        &h,
        &[cb(&h, 1), coin(&other, 0)],
        vec![h.key.out(99 * COIN)],
    );
    assert_eq!(rule(accept(&mut h, &sneaky)), "POL-6");

    // (c) at most `max_replacements` evictions.
    let mut small = harness_with(
        110,
        MempoolConfig {
            max_replacements: 1,
            ..MempoolConfig::default()
        },
    );
    let o = with_fee(&small, cb(&small, 1), 10_000);
    accept(&mut small, &o).expect("o");
    let t = with_fee(&small, coin(&o, 0), 10_000);
    accept(&mut small, &t).expect("child");
    let t = with_fee(&small, cb(&small, 1), COIN);
    assert_eq!(rule(accept(&mut small, &t)), "POL-6");
    h.pool.assert_scores();
}

/// What the pool holds: entries in order, their package scores, and the fee history's bytes.
fn contents(pool: &Mempool) -> Vec<(Txid, u64, u64, usize)> {
    pool.assert_scores();
    pool.entries()
        .iter()
        .map(|e| (e.txid, e.seq, e.vsize, e.children.len()))
        .collect()
}

#[test]
fn a_replacement_that_does_not_stay_replaces_nothing() {
    // covers: [POL-6] [POL-7]
    let mut h = harness(120);
    // A low-rate parent with a child that pays for both, a third transaction, and a full pool.
    let parent = at_rate(&h, cb(&h, 1), 1);
    accept(&mut h, &parent).expect("parent");
    let child = at_rate(&h, coin(&parent, 0), 40);
    accept(&mut h, &child).expect("child");
    let other = at_rate(&h, cb(&h, 2), 60);
    accept(&mut h, &other).expect("other");
    let small = h.pool.info().vsize;
    // It pays more than both and has a higher rate than both together, but it is larger and its
    // rate is the lowest in the pool: there is no room for it.
    let inputs: Vec<_> = [1, 3, 4, 5, 6].map(|i| cb(&h, i)).to_vec();
    let total: u64 = inputs.iter().map(|i| i.1.value.units()).sum();
    let probe = signed(&h, &inputs, vec![h.key.out(total)]);
    let big = signed(&h, &inputs, vec![h.key.out(total - 25 * probe.vsize())]);
    assert!(big.vsize() > parent.vsize() + child.vsize());
    h.pool.config.max_vsize = small;
    let before = contents(&h.pool);
    assert_eq!(rule(accept(&mut h, &big)), "POL-7");
    assert_eq!(contents(&h.pool), before, "everything is still there");
    assert_eq!(h.pool.spender(&cb(&h, 1).0), Some(parent.txid()));
    assert_eq!(h.pool.spender(&cb(&h, 3).0), None);
    // With room, the same one replaces them.
    h.pool.config.max_vsize = 10 * small;
    let a = accept(&mut h, &big).expect("there is room");
    assert_eq!(a.replaced.len(), 2);
    h.pool.assert_scores();
}

#[test]
fn a_transaction_that_does_not_stay_evicts_nothing() {
    // covers: [POL-7]
    let mut h = harness(120);
    let low = at_rate(&h, cb(&h, 1), 2);
    accept(&mut h, &low).expect("low");
    for i in 2..=4 {
        let tx = at_rate(&h, cb(&h, i), 30);
        accept(&mut h, &tx).expect("fits");
    }
    h.pool.config.max_vsize = h.pool.info().vsize;
    // Above the lowest rate, but so large that evicting that one is not enough.
    let inputs: Vec<_> = (5..=8).map(|i| cb(&h, i)).collect();
    let total: u64 = inputs.iter().map(|i| i.1.value.units()).sum();
    let probe = signed(&h, &inputs, vec![h.key.out(total)]);
    let big = signed(&h, &inputs, vec![h.key.out(total - 5 * probe.vsize())]);
    let before = contents(&h.pool);
    assert_eq!(rule(accept(&mut h, &big)), "POL-7");
    assert_eq!(contents(&h.pool), before);
}

#[test]
fn a_replacement_pays_a_higher_rate_than_all_it_replaces_together() {
    // covers: [POL-6]
    let mut h = harness(120);
    let parent = at_rate(&h, cb(&h, 1), 1);
    accept(&mut h, &parent).expect("parent");
    let child = at_rate(&h, coin(&parent, 0), 99);
    accept(&mut h, &child).expect("child");
    let package = (fee_at(&parent, 1) + fee_at(&child, 99)) / (parent.vsize() + child.vsize());
    assert!((49..=50).contains(&package));
    let inputs: Vec<_> = (1..=6).map(|i| cb(&h, i)).collect();
    let total: u64 = inputs.iter().map(|i| i.1.value.units()).sum();
    let probe = signed(&h, &inputs, vec![h.key.out(total)]);
    let at = |rate: u64| signed(&h, &inputs, vec![h.key.out(total - rate * probe.vsize())]);
    // Pays more in all than the two, and a higher rate than the one it conflicts with.
    let lower = at(40);
    let higher = at(52);
    assert!(40 * probe.vsize() > fee_at(&parent, 1) + fee_at(&child, 99) + probe.vsize());
    assert_eq!(rule(accept(&mut h, &lower)), "POL-6");
    assert_eq!(h.pool.len(), 2);
    accept(&mut h, &higher).expect("a higher rate");
    assert_eq!(h.pool.len(), 1);
    h.pool.assert_scores();
}

fn fee_at(tx: &Transaction, rate: u64) -> u64 {
    rate * tx.vsize()
}

#[test]
fn trims_lowest_package_fee_rate_when_full() {
    // covers: [POL-7]
    let mut h = harness(110);
    let sample = at_rate(&h, cb(&h, 1), 1);
    let size = sample.vsize();
    h.pool = Mempool::new(MempoolConfig {
        max_vsize: 3 * size,
        ..MempoolConfig::default()
    });
    let t2 = at_rate(&h, cb(&h, 1), 2);
    let t5 = at_rate(&h, cb(&h, 2), 5);
    let t9 = at_rate(&h, cb(&h, 3), 9);
    for t in [&t2, &t5, &t9] {
        accept(&mut h, t).expect("fits");
    }
    // A fourth, better-paying transaction evicts the 2 units/vB one.
    let t7 = at_rate(&h, cb(&h, 4), 7);
    accept(&mut h, &t7).expect("t7");
    assert!(h.pool.get(&t2.txid()).is_none());
    assert_eq!(h.pool.len(), 3);
    // A worse-paying one is not kept.
    let t1 = at_rate(&h, cb(&h, 5), 1);
    assert_eq!(rule(accept(&mut h, &t1)), "POL-7");
    assert_eq!(h.pool.len(), 3);
    assert!(h.pool.info().vsize <= 3 * size);
}

#[test]
fn block_template_uses_ancestor_fee_rate() {
    // covers: [POL-8]
    let mut h = harness(110);
    let parent = at_rate(&h, cb(&h, 1), 1);
    let child = at_rate(&h, coin(&parent, 0), 50);
    let middle = at_rate(&h, cb(&h, 2), 10);
    for t in [&parent, &child, &middle] {
        accept(&mut h, t).expect("accept");
    }
    // Room for two: the parent+child package (≈25 units/vB) beats the 10 units/vB transaction.
    let room = parent.weight() + child.weight();
    let picked: Vec<Txid> = h
        .pool
        .select_for_block(room)
        .iter()
        .map(|(t, _)| t.txid())
        .collect();
    assert_eq!(picked, vec![parent.txid(), child.txid()]);
    // With room for everything, all three, parents before children.
    let all: Vec<Txid> = h
        .pool
        .select_for_block(u64::MAX)
        .iter()
        .map(|(t, _)| t.txid())
        .collect();
    assert_eq!(all.len(), 3);
    let pos = |t: Txid| all.iter().position(|x| *x == t).unwrap();
    assert!(pos(parent.txid()) < pos(child.txid()));
    // The selection forms a valid block.
    let fees: u64 = h
        .pool
        .select_for_block(u64::MAX)
        .iter()
        .map(|(_, f)| f.units())
        .sum();
    let txs = h
        .pool
        .select_for_block(u64::MAX)
        .into_iter()
        .map(|(t, _)| (*t).clone())
        .collect();
    mine(&mut h, txs, fees);
    assert_eq!(h.cs.height(), 111);
}

#[test]
fn block_connect_and_reorg() {
    // covers: [POL-9]
    let mut h = harness(110);
    let a = with_fee(&h, cb(&h, 1), 10_000);
    let a_child = with_fee(&h, coin(&a, 0), 10_000);
    let conflicted = with_fee(&h, cb(&h, 2), 10_000);
    let conflicted_child = with_fee(&h, coin(&conflicted, 0), 10_000);
    for t in [&a, &a_child, &conflicted, &conflicted_child] {
        accept(&mut h, t).expect("accept");
    }
    // A block confirms `a` and a different spend of the coin `conflicted` spends.
    let rival = with_fee(&h, cb(&h, 2), 20_000);
    let block = mine(&mut h, vec![a.clone(), rival.clone()], 30_000);
    let mut removed = h.pool.remove_for_block(&block, h.cs.height());
    removed.sort();
    let mut expect = vec![a.txid(), conflicted.txid(), conflicted_child.txid()];
    expect.sort();
    assert_eq!(removed, expect);
    assert_eq!(h.pool.len(), 1);
    assert!(
        h.pool.get(&a_child.txid()).unwrap().parents().is_empty(),
        "parent is confirmed now"
    );

    // Reorg the block away: its transactions come back, before the child that depends on them.
    h.cs.invalidate_block(block.hash()).expect("invalidate");
    let disconnected = block.txs.clone();
    let r = h.pool.resubmit_after_reorg(disconnected, &h.cs, NOW);
    let restored: Vec<_> = r.restored.iter().map(|a| a.txid).collect();
    assert_eq!(
        restored,
        vec![a.txid(), rival.txid()],
        "the block's transactions, in order"
    );
    assert_eq!(r.kept, 1, "a_child");
    assert!(h.pool.get(&a.txid()).is_some());
    assert!(h.pool.get(&rival.txid()).is_some());
    assert!(
        h.pool
            .get(&a_child.txid())
            .unwrap()
            .parents()
            .contains(&a.txid())
    );
    h.pool.assert_scores();
}

#[test]
fn a_confirmed_transaction_whose_first_output_is_spent_is_still_already_confirmed() {
    // A payer that sends the same transaction again must hear "already confirmed", not "missing
    // inputs", even after the payee of output 0 has spent it: a refusal reads as "never sent".
    let mut h = harness(110);
    let total = cb(&h, 1).1.value.units();
    let payout = signed(
        &h,
        &[cb(&h, 1)],
        vec![h.key.out(COIN), h.key.out(total - COIN - 10_000)],
    );
    mine(&mut h, vec![payout.clone()], 10_000);
    let spend_first = with_fee(&h, coin(&payout, 0), 10_000);
    mine(&mut h, vec![spend_first], 10_000);
    assert_eq!(accept(&mut h, &payout), Err(MempoolError::AlreadyConfirmed));
}

#[test]
fn dump_and_reload() {
    let mut h = harness(110);
    let p = with_fee(&h, cb(&h, 1), 10_000);
    let c = with_fee(&h, coin(&p, 0), 10_000);
    accept(&mut h, &p).expect("p");
    accept(&mut h, &c).expect("c");
    let bytes = h.pool.dump();
    let parsed = Mempool::parse_dump(&bytes).expect("parse");
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].0, p, "arrival order kept");
    let mut fresh = Mempool::new(MempoolConfig::default());
    for (tx, time) in parsed {
        fresh.accept(tx, &h.cs, time).expect("re-admit");
    }
    assert_eq!(fresh.len(), 2);
    assert!(Mempool::parse_dump(&bytes[..bytes.len() - 1]).is_err());
    assert!(Mempool::parse_dump(b"XXXX\x00").is_err());
}

#[test]
fn fee_estimate() {
    let mut h = harness(110);
    assert_eq!(
        h.pool.estimate_fee_rate(1, 16_000_000),
        1,
        "empty: minimum relay fee"
    );
    let t = at_rate(&h, cb(&h, 1), 30);
    accept(&mut h, &t).expect("t");
    // One tiny "block" smaller than the transaction: must outbid it.
    assert_eq!(h.pool.estimate_fee_rate(1, 4), 31);
    assert_eq!(h.pool.estimate_fee_rate(1, 16_000_000), 1);
}

/// Found in review: no vector at the 400,000 WU standard weight limit.
#[test]
fn standard_weight_limit_boundary() {
    // covers: [POL-2]
    let h = harness(101);
    let base = signed(&h, &[cb(&h, 1)], vec![h.key.out(COIN)]);
    let per_output = 4 * u64::try_from(h.key.out(COIN).encode().len()).unwrap();
    // The most outputs that stay within the limit, then one more.
    let mut n = usize::try_from((MAX_STANDARD_TX_WEIGHT - base.weight()) / per_output).unwrap();
    let with = |n: usize| {
        let mut tx = base.clone();
        tx.outputs = (0..=n).map(|_| h.key.out(10_000)).collect();
        tx
    };
    while with(n).weight() > MAX_STANDARD_TX_WEIGHT {
        n -= 1;
    }
    let heaviest = with(n);
    let over = with(n + 1);
    assert!(heaviest.weight() <= 400_000 && over.weight() > 400_000);
    assert!(check_standard_tx(&heaviest).is_ok());
    assert!(matches!(
        check_standard_tx(&over),
        Err(MempoolError::Policy { rule: "POL-2", .. })
    ));
}

/// Found in review: the ancestor-size limit of [POL-5] was untested (only the counts).
#[test]
fn ancestor_size_limit_boundary() {
    // covers: [POL-5]
    assert_eq!(MempoolConfig::default().max_package_vsize, 101_000);
    let h = harness(101);
    let parent = with_fee(&h, cb(&h, 1), 10_000);
    let child = with_fee(&h, coin(&parent, 0), 10_000);
    let exact = parent.vsize() + child.vsize();
    for (limit, fits) in [(exact, true), (exact - 1, false)] {
        let mut h = harness_with(
            101,
            MempoolConfig {
                max_package_vsize: limit,
                ..MempoolConfig::default()
            },
        );
        accept(&mut h, &parent).expect("parent");
        let r = accept(&mut h, &child);
        if fits {
            r.expect("exactly at the limit");
        } else {
            assert_eq!(rule(r), "POL-5");
        }
    }
}

#[test]
fn expired_transactions_leave_with_their_descendants() {
    // covers: [POL-11]
    let mut h = harness(110);
    let expiry = h.pool.config().expiry_secs;
    assert_eq!(expiry, 14 * 24 * 60 * 60);
    let old = at_rate(&h, cb(&h, 1), 2);
    let child = at_rate(&h, coin(&old, 0), 2);
    let fresh = at_rate(&h, cb(&h, 2), 2);
    h.pool.accept(old.clone(), &h.cs, NOW - expiry - 1).unwrap();
    h.pool.accept(child.clone(), &h.cs, NOW).unwrap();
    h.pool.accept(fresh.clone(), &h.cs, NOW - expiry).unwrap();
    assert!(
        h.pool.expire(NOW - 2).is_empty(),
        "nothing is past the expiry yet"
    );
    let mut gone = h.pool.expire(NOW);
    gone.sort();
    let mut want = vec![old.txid(), child.txid()];
    want.sort();
    assert_eq!(gone, want, "the old one and the child that needs it");
    assert!(
        h.pool.get(&fresh.txid()).is_some(),
        "exactly at the expiry it stays"
    );
    assert_eq!(h.pool.len(), 1);
    h.pool.assert_scores();
}

/// A pool of chains (1–4 long) with pseudo-random fee rates, for comparing the heap-based
/// eviction and selection with the plain algorithms they replaced.
fn random_pool(seed: u64) -> H {
    let mut h = harness(140);
    let mut x = seed;
    let mut next = move |n: u64| {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (x >> 33) % n
    };
    for height in 1..=30 {
        let mut input = cb(&h, height);
        for _ in 0..=next(4) {
            let tx = at_rate(&h, input, 1 + next(60));
            accept(&mut h, &tx).unwrap();
            input = coin(&tx, 0);
        }
    }
    h
}

/// [POL-7] as first written: rescan every entry for each eviction.
fn plain_trim(pool: &mut Mempool) {
    while pool.total_vsize > pool.config.max_vsize {
        let worst = pool
            .entries
            .values()
            .map(|e| (pool.descendant_rate(e), Reverse(e.seq), e.txid))
            .min()
            .map(|w| w.2);
        match worst {
            Some(t) => {
                pool.remove_with_descendants(t);
            }
            None => break,
        }
    }
}

/// [POL-8] as first written (ties to the earlier arrival): rescan every candidate each pick.
fn plain_select(pool: &Mempool, max_weight: u64) -> Vec<Txid> {
    let mut included: HashSet<Txid> = HashSet::new();
    let mut skipped: HashSet<Txid> = HashSet::new();
    let mut used = 0u64;
    let mut out: Vec<&MempoolEntry> = Vec::new();
    loop {
        let best = pool
            .entries
            .values()
            .filter(|e| !included.contains(&e.txid) && !skipped.contains(&e.txid))
            .map(|e| (pool.package(e, &included).1, Reverse(e.seq), e.txid))
            .max();
        let Some((_, _, txid)) = best else { break };
        let (mut package, _) = pool.package(&pool.entries[&txid], &included);
        let w: u64 = package.iter().map(|p| p.weight).sum();
        if used + w > max_weight {
            skipped.insert(txid);
            continue;
        }
        package.sort_by_key(|p| p.seq);
        for p in package {
            included.insert(p.txid);
            used += p.weight;
            out.push(p);
        }
    }
    out.sort_by_key(|e| e.seq);
    out.into_iter().map(|e| e.txid).collect()
}

#[test]
fn heap_eviction_and_selection_match_the_plain_algorithms() {
    // covers: [POL-7] [POL-8]
    for seed in 1..=3 {
        let h = random_pool(seed);
        let total = h.pool.info().vsize;
        assert!(h.pool.len() >= 30);
        h.pool.assert_scores();
        for fraction in [2, 3, 5] {
            let mut fast = h.pool.clone();
            let mut plain = h.pool.clone();
            fast.config.max_vsize = total / fraction;
            plain.config.max_vsize = total / fraction;
            fast.trim_to_size();
            fast.assert_scores();
            plain_trim(&mut plain);
            let ids = |p: &Mempool| p.entries().iter().map(|e| e.txid).collect::<Vec<_>>();
            assert_eq!(ids(&fast), ids(&plain), "seed {seed}, 1/{fraction}");
            assert!(fast.info().vsize <= total / fraction);
        }
        let weight: u64 = h.pool.entries().iter().map(|e| e.weight).sum();
        for room in [weight / 7, weight / 3, weight / 2, weight] {
            let fast: Vec<Txid> = h
                .pool
                .select_for_block(room)
                .iter()
                .map(|(t, _)| t.txid())
                .collect();
            assert_eq!(
                fast,
                plain_select(&h.pool, room),
                "seed {seed}, room {room}"
            );
        }
    }
}

#[test]
fn the_fee_history_learns_from_mined_and_evicted_transactions() {
    // covers: [POL-12]
    let mut h = harness(130);
    assert_eq!(h.pool.estimate_from_history(1, h.cs.height()), None);
    // Twelve blocks, each mining one 30 units/vB transaction that arrived a block earlier.
    for i in 1..=12 {
        let tx = at_rate(&h, cb(&h, i), 30);
        accept(&mut h, &tx).unwrap();
        let block = mine(&mut h, vec![tx.clone()], tx.vsize() * 30);
        let height = h.cs.height();
        // In the mempool since the tip before this block: it waited one block.
        assert_eq!(h.pool.remove_for_block(&block, height), vec![tx.txid()]);
    }
    let est = h.pool.estimate_from_history(1, h.cs.height()).unwrap();
    assert!((30..=37).contains(&est), "{est}");
    // A 2 units/vB transaction waiting for longer than the target is counted against its rate:
    // the estimate does not drop to it.
    let slow = at_rate(&h, cb(&h, 13), 2);
    accept(&mut h, &slow).unwrap();
    assert!(h.pool.estimate_from_history(1, h.cs.height() + 5).unwrap() >= 30);
    // History survives a reorg's mempool rebuild.
    let before = h.pool.estimator().encode();
    let _ = h.pool.resubmit_after_reorg(Vec::new(), &h.cs, NOW);
    assert_eq!(h.pool.estimator().encode(), before);
    // Evicted for size: recorded as a failure.
    h.pool.config.max_vsize = 1;
    h.pool.trim_to_size();
    assert!(h.pool.is_empty());
    assert_ne!(h.pool.estimator().encode(), before);
    h.pool.assert_scores();
}

impl Mempool {
    /// Insert without any checks (benchmark only): `tx` spends `parents`' first outputs.
    fn insert_unchecked(&mut self, tx: Transaction, fee: u64, parents: &[Txid]) {
        let weight = tx.weight();
        self.next_seq += 1;
        self.insert_entry(MempoolEntry {
            txid: tx.txid(),
            wtxid: tx.wtxid(),
            tx: Arc::new(tx),
            fee: Amount::from_units(fee),
            weight,
            vsize: weight.div_ceil(4),
            time: NOW,
            height: 100,
            seq: self.next_seq,
            parents: parents.iter().copied().collect(),
            children: BTreeSet::new(),
            anc: Rate::default(),
            desc: Rate::default(),
        });
    }

    /// A transaction's fee and size with all its descendants', counted afresh.
    fn descendant_rate(&self, e: &MempoolEntry) -> Rate {
        self.descendants_of(e.txid)
            .iter()
            .filter_map(|d| self.entries.get(d))
            .fold(Rate::of(e), Rate::add)
    }

    /// Every entry's kept package scores equal a fresh count, and the indexes hold exactly the
    /// entries.
    fn assert_scores(&self) {
        self.check_invariants().unwrap();
        for e in self.entries.values() {
            let anc = self
                .ancestors_of(&e.parents)
                .iter()
                .filter_map(|a| self.entries.get(a))
                .fold(Rate::of(e), Rate::add);
            assert!(e.anc.same(anc), "ancestor score of {}", e.txid);
            assert!(
                e.desc.same(self.descendant_rate(e)),
                "descendant score of {}",
                e.txid
            );
            assert!(self.by_anc.contains(&Self::anc_key(e)));
            assert!(self.by_desc.contains(&Self::desc_key(e)));
        }
        assert_eq!(self.by_anc.len(), self.entries.len());
        assert_eq!(self.by_desc.len(), self.entries.len());
    }
}

/// An adversarial mempool of `n` one-input payments with real-size ML-DSA-65 witnesses, in chains
/// of 25 (the [POL-5] limit) whose low-fee parents carry high-fee children, so that eviction and
/// templates rescore as much as the limits allow.
fn adversarial_pool(n: usize) -> Mempool {
    let mut pool = Mempool::new(MempoolConfig {
        max_vsize: u64::MAX,
        ..MempoolConfig::default()
    });
    let witness = Witness(vec![vec![7; 1_952], vec![9; 3_309]]);
    let key = TestKey::new(1);
    let mut x: u64 = 0x5EED;
    let mut prev: Option<Txid> = None;
    for i in 0..n {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let depth = i % 25;
        let prevout = match (depth, prev) {
            (d, Some(p)) if d > 0 => OutPoint::new(p, 0),
            _ => OutPoint::new(Txid::ZERO, u32::try_from(i).unwrap()),
        };
        let mut tx = spend(&[prevout], vec![key.out(1_000_000 + (x >> 40))]);
        tx.inputs[0].witness = witness.clone();
        let vsize = tx.weight().div_ceil(4);
        // Parents pay 1–3 units/vB, children 10–200: every package is worth mining whole.
        let rate = if depth == 0 {
            1 + (x >> 62)
        } else {
            10 + (x >> 33) % 190
        };
        let parents: Vec<Txid> = prev.filter(|_| depth > 0).into_iter().collect();
        let txid = tx.txid();
        pool.insert_unchecked(tx, rate * vsize, &parents);
        prev = Some(txid);
    }
    pool
}

/// R-10's acceptance benchmark. Run in release:
/// `cargo test --release -p ltr-mempool full_mempool -- --ignored --nocapture`
#[test]
#[ignore = "benchmark: run in release with --ignored"]
fn full_mempool_benchmark() {
    use std::time::Instant;
    let main_weight = params(Network::Main).max_block_weight;
    // The heap algorithms against the plain ones they replaced, on a pool small enough for both.
    let small = adversarial_pool(5_000);
    let t = Instant::now();
    let fast = small.select_for_block(main_weight);
    let heap_select = t.elapsed();
    let t = Instant::now();
    let plain = plain_select(&small, main_weight);
    let plain_select_time = t.elapsed();
    assert_eq!(
        fast.iter().map(|(t, _)| t.txid()).collect::<Vec<_>>(),
        plain
    );
    let (mut a, mut b) = (small.clone(), small.clone());
    a.config.max_vsize = small.total_vsize * 9 / 10;
    b.config.max_vsize = a.config.max_vsize;
    let t = Instant::now();
    a.trim_to_size();
    let heap_trim = t.elapsed();
    let t = Instant::now();
    plain_trim(&mut b);
    let plain_trim_time = t.elapsed();
    println!(
        "5,000 transactions: template heap {heap_select:?} / plain {plain_select_time:?}; \
         trim 10% heap {heap_trim:?} / plain {plain_trim_time:?}"
    );

    // A full mempool at a stress size of 300,000,000 vB (three times the default).
    let per_tx = small.total_vsize / 5_000;
    let n = usize::try_from(300_000_000 / per_tx).unwrap();
    let t = Instant::now();
    let mut full = adversarial_pool(n);
    let built = t.elapsed();
    let bytes: usize = full.entries.values().map(|e| e.tx.encode().len()).sum();
    let t = Instant::now();
    let picked = full.select_for_block(main_weight);
    let template = t.elapsed();
    // One transaction arriving at a full mempool: trim back under the limit.
    full.config.max_vsize = full.total_vsize - per_tx;
    let t = Instant::now();
    full.trim_to_size();
    let one = t.elapsed();
    let t = Instant::now();
    let _ = full.estimate_from_history(6, 100);
    let estimate = t.elapsed();
    println!(
        "{n} transactions, {} vB, {} MiB of transactions (built in {built:?}): template of {} \
         in {template:?}; trim after one arrival {one:?}; history estimate {estimate:?}",
        full.total_vsize,
        bytes / 1_048_576,
        picked.len(),
    );
    assert!(template.as_secs() < 5 && one.as_secs() < 5, "CPU bound");
}

/// Spend a P2PQMS `input` of `policy` to one output paying `fee`, signed by `keys` in the
/// policy's slots `slots`.
fn multisig_spend(
    h: &H,
    input: (OutPoint, TxOut),
    policy: &MultisigPolicy,
    keys: &[(&TestKey, usize)],
    fee: u64,
) -> Transaction {
    let value = input.1.value.units();
    let mut tx = spend(&[input.0], vec![h.key.out(value - fee)]);
    let spent = vec![input.1];
    let cache = ltr_primitives::SighashCache::new(&tx, &spent, h.p.genesis_hash).unwrap();
    let msg = cache.sighash(0).unwrap();
    let mut items = vec![Vec::new(); policy.keys().len() + 1];
    items[0] = policy.to_bytes();
    for (k, slot) in keys {
        items[slot + 1] =
            k.sk.sign(msg.as_bytes(), ltr_crypto::mldsa::TX_SIGNING_CONTEXT)
                .unwrap()
                .as_bytes()
                .to_vec();
    }
    tx.inputs[0].witness = Witness(items);
    tx
}

#[test]
fn a_multisig_policy_with_a_repeated_key_is_not_relayed() {
    // covers: [POL-13]
    use ltr_crypto::hash::{Tag, tagged_hash};
    let mut h = harness(101);
    let k2 = TestKey::new(2);
    // [LOCK-3] forbids a repeated key, so `MultisigPolicy::new` cannot build this policy: it is
    // encoded by hand, and the funding output commits to its hash.
    let mut dup_bytes = vec![2u8, 2u8];
    dup_bytes.extend_from_slice(h.key.pk.as_bytes());
    dup_bytes.extend_from_slice(h.key.pk.as_bytes());
    let dup_lock = OutputLock {
        version: 2,
        program: tagged_hash(Tag::P2pqms, &dup_bytes).as_bytes().to_vec(),
    };
    let fair = MultisigPolicy::new(2, vec![h.key.pk.clone(), k2.pk.clone()]).unwrap();
    let fund = signed(
        &h,
        &[cb(&h, 1)],
        vec![
            TxOut {
                value: Amount::from_units(COIN),
                lock: dup_lock,
            },
            TxOut {
                value: Amount::from_units(COIN),
                lock: OutputLock::p2pqms(&fair),
            },
        ],
    );
    mine(&mut h, vec![fund.clone()], 0);
    let (dup_point, dup_out) = coin(&fund, 0);
    let mut one_key_twice = spend(&[dup_point], vec![h.key.out(COIN - 20_000)]);
    let cache =
        ltr_primitives::SighashCache::new(&one_key_twice, &[dup_out], h.p.genesis_hash).unwrap();
    let msg = cache.sighash(0).unwrap();
    let sig = h
        .key
        .sk
        .sign(msg.as_bytes(), ltr_crypto::mldsa::TX_SIGNING_CONTEXT)
        .unwrap()
        .as_bytes()
        .to_vec();
    one_key_twice.inputs[0].witness = Witness(vec![dup_bytes, sig.clone(), sig]);
    assert_eq!(rule(accept(&mut h, &one_key_twice)), "POL-13");
    let two_keys = multisig_spend(&h, coin(&fund, 1), &fair, &[(&h.key, 0), (&k2, 1)], 20_000);
    accept(&mut h, &two_keys).expect("a 2-of-2 of two keys");
    // Consensus refuses it too ([LOCK-3]): see ltr-consensus's lock3_policy_keys_must_be_distinct.
}

#[test]
fn a_reorg_verifies_no_unchanged_transaction_again() {
    // covers: [POL-9] [POL-10]
    // Review finding M-1: after a one-block reorganisation the mempool offers every transaction
    // again; those it verified before, under the same rules, are taken from the signature cache.
    let mut h = harness(110);
    let waiting: Vec<_> = (1..=3).map(|i| with_fee(&h, cb(&h, i), 10_000)).collect();
    for t in &waiting {
        accept(&mut h, t).expect("accept");
    }
    let other = with_fee(&h, cb(&h, 4), 10_000);
    let block = mine(&mut h, vec![other], 10_000);
    let _ = h.pool.remove_for_block(&block, h.cs.height());
    assert_eq!(h.pool.len(), 3);
    h.cs.invalidate_block(block.hash()).expect("invalidate");
    let hits = h.cs.sig_cache().hits();
    let r = h.pool.resubmit_after_reorg(block.txs.clone(), &h.cs, NOW);
    assert_eq!(r.kept, 3);
    assert_eq!(
        h.cs.sig_cache().hits() - hits,
        3,
        "the three waiting transactions came from the cache"
    );
    for t in &waiting {
        assert!(h.pool.get(&t.txid()).is_some());
    }
}

#[test]
fn a_signature_check_counts_only_for_what_it_was_made_for() {
    // covers: [POL-10]
    let h = harness(110);
    let tx = with_fee(&h, cb(&h, 1), 10_000);
    let mut forged = tx.clone();
    forged.inputs[0].witness.0[1][7] ^= 1;
    let checked = h.pool.check(&forged, &h.cs).expect("all but the signature");
    let same = || Verified {
        wtxid: forged.wtxid(),
        spent: checked.spent.clone(),
        rules: checked.rules,
    };
    let accept = |verified: &Verified| {
        Mempool::new(MempoolConfig::default()).accept_verified(
            forged.clone(),
            &h.cs,
            NOW,
            Some(verified),
        )
    };
    accept(&same()).expect("the comparison is what decides");
    let mut other_output = same();
    other_output.spent[0].value = Amount::from_units(1);
    let mut other_rules = same();
    other_rules.rules.slh_dsa = !other_rules.rules.slh_dsa;
    let other_witness = Verified {
        wtxid: tx.wtxid(),
        ..same()
    };
    for (what, verified) in [
        ("output", other_output),
        ("rules", other_rules),
        ("witness", other_witness),
    ] {
        assert!(
            matches!(accept(&verified), Err(MempoolError::Consensus(e)) if e.is_witness_failure()),
            "another {what}"
        );
    }
}
