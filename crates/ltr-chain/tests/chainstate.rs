//! Chainstate behaviour: block acceptance, spending, invalid blocks, reorgs, crash recovery.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_chain::ChainEvent::{Connected, Disconnected};
use ltr_chain::{BlockOutcome, ChainConfig, ChainError, Chainstate};
use ltr_consensus::testkit::{TestKey, build_block, finalize, mine, sign_p2pqh, spend};
use ltr_consensus::{ConsensusError, Params, params};
use ltr_primitives::encode::Encode;
use ltr_primitives::{Amount, Block, COIN, Network, OutPoint, OutputLock, Transaction};

const NOW: u64 = 4_000_000_000;

struct H {
    _dir: tempfile::TempDir,
    cs: Chainstate,
    p: &'static Params,
}

fn harness(flush_every_blocks: u32) -> H {
    let dir = tempfile::tempdir().expect("tmp");
    let p = params(Network::Regtest);
    let cs = Chainstate::open(
        dir.path(),
        p,
        ChainConfig {
            flush_every_blocks,
            ..ChainConfig::default()
        },
    )
    .expect("open");
    H { _dir: dir, cs, p }
}

/// A block on `parent` paying `payee`, with `txs` and their `fees`.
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

/// Mine `n` blocks on the active tip.
fn extend(h: &mut H, n: u32, payee: &OutputLock) -> Vec<Block> {
    let mut out = Vec::new();
    for _ in 0..n {
        let tip =
            h.cs.read_block(&h.cs.tip().hash)
                .expect("read")
                .expect("tip");
        let height = h.cs.height() + 1;
        let b = block_on(h.p, &tip, height, payee, 0, vec![]);
        assert_eq!(
            h.cs.process_block(&b, NOW).expect("accept"),
            BlockOutcome::NewTip
        );
        out.push(b);
    }
    out
}

/// A signed spend of output 0 of `prev` (owned by `from`) paying `outs`.
fn pay(
    p: &Params,
    from: &TestKey,
    prev: &Transaction,
    outs: Vec<ltr_primitives::TxOut>,
) -> Transaction {
    let spent = vec![prev.outputs[0].clone()];
    let mut tx = spend(&[OutPoint::new(prev.txid(), 0)], outs);
    sign_p2pqh(&mut tx, 0, from, &spent, p.genesis_hash);
    tx
}

#[test]
fn genesis_and_extension() {
    let mut h = harness(1);
    assert_eq!(h.cs.height(), 0);
    assert_eq!(h.cs.tip().hash, h.p.genesis_hash);
    let k = TestKey::new(1);
    let blocks = extend(&mut h, 5, &k.lock());
    assert_eq!(h.cs.height(), 5);
    assert_eq!(h.cs.block_hash(3), Some(blocks[2].hash()));
    assert_eq!(
        h.cs.process_block(&blocks[4], NOW).expect("dup"),
        BlockOutcome::AlreadyHave
    );
    let coin =
        h.cs.coin(&OutPoint::new(blocks[0].txs[0].txid(), 0))
            .expect("read")
            .expect("coin");
    assert!(coin.is_coinbase);
    assert_eq!(coin.height, 1);
    assert_eq!(coin.output.value.units(), 50 * COIN);
}

#[test]
fn spend_after_maturity_and_fees() {
    // covers: [BLK-10] [BLK-11] [BLK-12]
    let mut h = harness(1);
    let a = TestKey::new(1);
    let b = TestKey::new(2);
    let blocks = extend(&mut h, 100, &a.lock());
    let cb1 = blocks[0].txs[0].clone();
    let tip = blocks.last().unwrap().clone();

    // At height 101 the height-1 coinbase is mature.
    let tx = pay(
        h.p,
        &a,
        &cb1,
        vec![b.out(30 * COIN), a.out(20 * COIN - 5_000)],
    );
    let good = block_on(h.p, &tip, 101, &a.lock(), 5_000, vec![tx.clone()]);
    assert_eq!(
        h.cs.process_block(&good, NOW).expect("accept"),
        BlockOutcome::NewTip
    );
    assert!(
        h.cs.coin(&OutPoint::new(cb1.txid(), 0)).unwrap().is_none(),
        "spent"
    );
    assert_eq!(
        h.cs.coin(&OutPoint::new(tx.txid(), 0))
            .unwrap()
            .unwrap()
            .output
            .value
            .units(),
        30 * COIN
    );

    // Double spend in the next block: invalid, marked failed.
    let double = pay(h.p, &a, &cb1, vec![b.out(10 * COIN)]);
    let bad = block_on(h.p, &good, 102, &a.lock(), 40 * COIN, vec![double]);
    match h.cs.process_block(&bad, NOW) {
        Err(ChainError::Invalid(ConsensusError::MissingInput(_))) => {}
        other => panic!("{other:?}"),
    }
    assert!(h.cs.entry(&bad.hash()).unwrap().is_failed());
    assert!(matches!(
        h.cs.process_block(&bad, NOW),
        Err(ChainError::KnownInvalid(_))
    ));
    assert_eq!(h.cs.height(), 101);

    // Coinbase claiming more than subsidy + fees.
    let greedy = block_on(h.p, &good, 102, &a.lock(), 1, vec![]);
    assert!(matches!(
        h.cs.process_block(&greedy, NOW),
        Err(ChainError::Invalid(ConsensusError::CoinbaseTooLarge { .. }))
    ));

    // A bad signature.
    let cb2 = blocks[1].txs[0].clone();
    let mut forged = pay(h.p, &a, &cb2, vec![b.out(COIN)]);
    forged.inputs[0].witness.0[1][100] ^= 1;
    let forged_block = block_on(h.p, &good, 102, &a.lock(), 49 * COIN, vec![forged]);
    assert!(matches!(
        h.cs.process_block(&forged_block, NOW),
        Err(ChainError::Invalid(ConsensusError::BadSignature { .. }))
    ));

    // Immature: the height-2 coinbase can't be spent at height 101.
    let mut h2 = harness(1);
    let blocks2 = extend(&mut h2, 100, &a.lock());
    let early = pay(h2.p, &a, &blocks2[1].txs[0], vec![b.out(COIN)]);
    let early_block = block_on(
        h2.p,
        blocks2.last().unwrap(),
        101,
        &a.lock(),
        49 * COIN,
        vec![early],
    );
    assert!(matches!(
        h2.cs.process_block(&early_block, NOW),
        Err(ChainError::Invalid(ConsensusError::ImmatureCoinbase(_)))
    ));
}

#[test]
fn mutated_block_does_not_poison_the_header() {
    let mut h = harness(1);
    let a = TestKey::new(1);
    let blocks = extend(&mut h, 100, &a.lock());
    let tx = pay(h.p, &a, &blocks[0].txs[0], vec![a.out(49 * COIN)]);
    let good = block_on(h.p, blocks.last().unwrap(), 101, &a.lock(), COIN, vec![tx]);
    let mut mutated = good.clone();
    mutated.txs.swap(0, 1); // same header, reordered transactions
    assert!(matches!(
        h.cs.process_block(&mutated, NOW),
        Err(ChainError::Invalid(ConsensusError::BadMerkleRoot))
    ));
    // The genuine block is still accepted.
    assert_eq!(
        h.cs.process_block(&good, NOW).expect("accept"),
        BlockOutcome::NewTip
    );
}

#[test]
fn orphans_and_future_blocks() {
    let mut h = harness(1);
    let a = TestKey::new(1);
    let g = h.p.genesis.clone();
    let b1 = block_on(h.p, &g, 1, &a.lock(), 0, vec![]);
    let b2 = block_on(h.p, &b1, 2, &a.lock(), 0, vec![]);
    assert!(matches!(
        h.cs.process_block(&b2, NOW),
        Err(ChainError::Orphan { .. })
    ));
    h.cs.process_block(&b1, NOW).expect("b1");
    h.cs.process_block(&b2, NOW).expect("b2 after parent");
    assert_eq!(h.cs.height(), 2);

    // [BLK-8] too far in the future: rejected now, accepted later, never marked invalid.
    let mut future = build_block(
        h.p,
        &b2.header,
        3,
        NOW + 3 * 3600,
        &a.lock(),
        Amount::ZERO,
        vec![],
    );
    finalize(&mut future);
    mine(&mut future);
    assert!(matches!(
        h.cs.process_block(&future, NOW),
        Err(ChainError::Invalid(ConsensusError::TimeTooNew { .. }))
    ));
    assert!(h.cs.entry(&future.hash()).is_none());
    assert_eq!(
        h.cs.process_block(&future, NOW + 3 * 3600).expect("later"),
        BlockOutcome::NewTip
    );
}

/// A chain of `len` blocks from genesis, paying `miner`; from height 101 on, every block spends
/// the coinbase of height h-100 to two outputs with a fee.
fn build_chain(p: &Params, miner: &TestKey, other: &TestKey, len: u32) -> Vec<Block> {
    let mut chain: Vec<Block> = Vec::new();
    let mut parent = p.genesis.clone();
    for height in 1..=len {
        let mut txs = Vec::new();
        let mut fees = 0;
        if height > 100 {
            let cb = &chain[(height - 101) as usize].txs[0];
            let value = cb.outputs[0].value.units();
            txs.push(pay(
                p,
                miner,
                cb,
                vec![other.out(value / 2), miner.out(value / 2 - 1_000)],
            ));
            fees = 1_000;
        }
        let b = block_on(p, &parent, height, &miner.lock(), fees, txs);
        parent = b.clone();
        chain.push(b);
    }
    chain
}

fn replay(blocks: &[Block]) -> Vec<(OutPoint, ltr_consensus::Coin)> {
    let mut h = harness(1);
    for b in blocks {
        h.cs.process_block(b, NOW).expect("replay");
    }
    h.cs.utxo_snapshot().expect("snapshot")
}

#[test]
fn deep_reorg_matches_fresh_replay() {
    // covers: [CHAIN-1]
    let p = params(Network::Regtest);
    let (ka, kb, kx) = (TestKey::new(1), TestKey::new(2), TestKey::new(3));
    let chain_a = build_chain(p, &ka, &kx, 1000);
    let chain_b = build_chain(p, &kb, &kx, 1001);

    let mut h = harness(50);
    for b in &chain_a {
        h.cs.process_block(b, NOW).expect("a");
    }
    assert_eq!(h.cs.tip().hash, chain_a.last().unwrap().hash());
    // B overtakes A only at its last block: a 1,000-block reorg.
    for (i, b) in chain_b.iter().enumerate() {
        let outcome = h.cs.process_block(b, NOW).expect("b");
        let expect = if i == chain_b.len() - 1 {
            BlockOutcome::NewTip
        } else {
            BlockOutcome::Stored
        };
        assert_eq!(outcome, expect, "block {i}");
    }
    assert_eq!(h.cs.tip().hash, chain_b.last().unwrap().hash());
    assert_eq!(
        h.cs.utxo_snapshot().unwrap(),
        replay(&chain_b),
        "after reorg == fresh replay of B"
    );

    // Extend A past B: reorg back.
    let mut a_ext = chain_a.clone();
    for height in 1001..=1002 {
        let next = block_on(p, a_ext.last().unwrap(), height, &ka.lock(), 0, vec![]);
        a_ext.push(next);
    }
    for b in &a_ext[1000..] {
        h.cs.process_block(b, NOW).expect("a ext");
    }
    assert_eq!(h.cs.tip().hash, a_ext.last().unwrap().hash());
    assert_eq!(
        h.cs.utxo_snapshot().unwrap(),
        replay(&a_ext),
        "after reorg back == fresh replay of A"
    );
}

#[test]
fn invalid_block_in_heavier_branch_keeps_old_chain() {
    let p = params(Network::Regtest);
    let mut h = harness(1);
    let (ka, kb) = (TestKey::new(1), TestKey::new(2));
    let a = extend(&mut h, 3, &ka.lock());
    let a_tip = a.last().unwrap().hash();

    // Branch B from genesis: b3 overpays its coinbase by 1 unit. Its contextual checks pass, so it
    // is stored; it fails only when connected, once b4 gives branch B more work than A.
    let g = p.genesis.clone();
    let b1 = block_on(p, &g, 1, &kb.lock(), 0, vec![]);
    let b2 = block_on(p, &b1, 2, &kb.lock(), 0, vec![]);
    let b3 = block_on(p, &b2, 3, &kb.lock(), 1, vec![]);
    let b4 = block_on(p, &b3, 4, &kb.lock(), 0, vec![]);
    let b5 = block_on(p, &b4, 5, &kb.lock(), 0, vec![]);
    for b in [&b1, &b2, &b3] {
        assert_eq!(
            h.cs.process_block(b, NOW).expect("stored"),
            BlockOutcome::Stored
        );
    }
    // b4 makes B heavier; connecting b3 fails, and b4 is reported as having an invalid ancestor.
    assert!(matches!(
        h.cs.process_block(&b4, NOW),
        Err(ChainError::InvalidAncestor(_))
    ));
    assert_eq!(h.cs.tip().hash, a_tip);
    assert!(h.cs.entry(&b3.hash()).unwrap().is_failed());
    assert!(h.cs.entry(&b4.hash()).unwrap().is_failed());
    assert!(matches!(
        h.cs.process_block(&b5, NOW),
        Err(ChainError::InvalidAncestor(_))
    ));
    assert_eq!(h.cs.utxo_snapshot().unwrap(), replay(&a));
}

/// [CHAIN-1] after a failed reorg: when the block that made a branch heavier fails to connect, the
/// branch's valid part has the same work as the old tip but arrived later, so the old tip stays
/// the tip ("ties go to the chain seen first"). Found by the differential walk against the
/// Python reference (`examples/diff_vectors.rs`).
#[test]
fn a_failed_reorg_returns_to_the_first_seen_tip_on_equal_work() {
    // covers: [CHAIN-1]
    let p = params(Network::Regtest);
    let mut h = harness(1);
    let (ka, kb) = (TestKey::new(1), TestKey::new(2));
    let a = extend(&mut h, 3, &ka.lock());
    let a_tip = a.last().unwrap().hash();
    let g = p.genesis.clone();
    let b1 = block_on(p, &g, 1, &kb.lock(), 0, vec![]);
    let b2 = block_on(p, &b1, 2, &kb.lock(), 0, vec![]);
    let b3 = block_on(p, &b2, 3, &kb.lock(), 0, vec![]);
    // b4 overpays its coinbase by 1 unit: found only when connected.
    let b4 = block_on(p, &b3, 4, &kb.lock(), 1, vec![]);
    for b in [&b1, &b2, &b3] {
        assert_eq!(
            h.cs.process_block(b, NOW).expect("stored"),
            BlockOutcome::Stored
        );
    }
    assert!(matches!(
        h.cs.process_block(&b4, NOW),
        Err(ChainError::Invalid(ConsensusError::CoinbaseTooLarge { .. }))
    ));
    assert_eq!(h.cs.connect_failures().len(), 1);
    assert_eq!(h.cs.tip().hash, a_tip, "b3 has a3's work but arrived later");
    assert_eq!(h.cs.utxo_snapshot().unwrap(), replay(&a));
}

#[test]
fn operator_invalidation_is_told_apart_from_consensus_failure() {
    let p = params(Network::Regtest);
    let mut h = harness(1);
    let k = TestKey::new(1);
    let blocks = extend(&mut h, 4, &k.lock());
    let (b2, b3) = (blocks[1].hash(), blocks[3].hash());
    h.cs.invalidate_block(b2).expect("invalidate");
    assert!(h.cs.invalidated_by_operator(&b2));
    assert!(h.cs.invalidated_by_operator(&b3), "a descendant");
    assert!(
        !h.cs.invalidated_by_operator(&blocks[0].hash()),
        "still valid"
    );
    // A new block on the invalidated chain is refused, and traced back to the operator.
    let next = block_on(p, &blocks[3], 5, &k.lock(), 0, vec![]);
    assert!(matches!(
        h.cs.process_block(&next, NOW),
        Err(ChainError::InvalidAncestor(_))
    ));
    assert!(h.cs.invalidated_by_operator(&next.hash()));
    // A block that breaks a rule is not the operator's doing, even after invalidateblock.
    let bad = block_on(p, &blocks[0], 2, &k.lock(), 1, vec![]);
    let bad_child = block_on(p, &bad, 3, &k.lock(), 0, vec![]);
    let bad_grandchild = block_on(p, &bad_child, 4, &k.lock(), 0, vec![]);
    for b in [&bad, &bad_child] {
        let _ = h.cs.process_block(b, NOW);
    }
    let _ = h.cs.process_block(&bad_grandchild, NOW);
    assert!(h.cs.entry(&bad.hash()).unwrap().is_failed());
    assert!(!h.cs.invalidated_by_operator(&bad.hash()));
    assert!(!h.cs.invalidated_by_operator(&bad_child.hash()));
    h.cs.invalidate_block(bad.hash()).expect("invalidate again");
    assert!(!h.cs.invalidated_by_operator(&bad.hash()));
    // Reconsidering clears the mark.
    h.cs.reconsider_block(b2).expect("reconsider");
    assert!(!h.cs.invalidated_by_operator(&b2));
    assert!(!h.cs.entry(&b3).unwrap().is_failed());
}

#[test]
fn crash_before_flush_recovers_to_same_state() {
    let p = params(Network::Regtest);
    let (ka, kx) = (TestKey::new(1), TestKey::new(3));
    let chain = build_chain(p, &ka, &kx, 130);
    let dir = tempfile::tempdir().expect("tmp");
    {
        // Never flushes on its own: everything after genesis lives only in the cache.
        let config = ChainConfig {
            flush_every_blocks: u32::MAX,
            ..Default::default()
        };
        let mut cs = Chainstate::open(dir.path(), p, config).expect("open");
        for b in &chain[..120] {
            cs.process_block(b, NOW).expect("accept");
        }
        assert_eq!(cs.height(), 120);
        // Dropped without flush: simulates a crash.
    }
    let mut cs = Chainstate::open(dir.path(), p, ChainConfig::default()).expect("reopen");
    assert_eq!(cs.height(), 120, "stored blocks are re-connected on open");
    for b in &chain[120..] {
        cs.process_block(b, NOW).expect("continue");
    }
    assert_eq!(cs.utxo_snapshot().unwrap(), replay(&chain));
}

#[test]
fn invalidate_and_reconsider() {
    let mut h = harness(1);
    let k = TestKey::new(1);
    let blocks = extend(&mut h, 6, &k.lock());
    let before = h.cs.utxo_snapshot().unwrap();
    let _ = h.cs.take_events();
    h.cs.invalidate_block(blocks[3].hash()).expect("invalidate");
    assert_eq!(h.cs.height(), 3);
    assert_eq!(
        h.cs.take_events(),
        vec![
            Disconnected(blocks[5].hash()),
            Disconnected(blocks[4].hash()),
            Disconnected(blocks[3].hash())
        ]
    );
    assert_eq!(h.cs.utxo_snapshot().unwrap(), replay(&blocks[..3]));
    h.cs.reconsider_block(blocks[3].hash()).expect("reconsider");
    assert_eq!(h.cs.height(), 6);
    assert_eq!(
        h.cs.take_events(),
        vec![
            Connected(blocks[3].hash()),
            Connected(blocks[4].hash()),
            Connected(blocks[5].hash())
        ]
    );
    assert_eq!(h.cs.utxo_snapshot().unwrap(), before);
}

/// `gettxoutsetinfo`: the summary follows the set through a disconnect and back, and its hash is
/// SHA-256 over every coin's key and value in key order.
#[test]
fn utxo_set_info_follows_the_set() {
    let mut h = harness(1);
    let k = TestKey::new(1);
    let blocks = extend(&mut h, 6, &k.lock());
    let at_six = h.cs.utxo_set_info().unwrap();
    assert_eq!((at_six.height, at_six.best_block), (6, blocks[5].hash()));
    let snapshot = h.cs.utxo_snapshot().unwrap();
    assert_eq!(at_six.txouts, snapshot.len() as u64);
    let total: u128 = snapshot
        .iter()
        .map(|(_, c)| u128::from(c.output.value.units()))
        .sum();
    assert_eq!(at_six.total_units, total);
    let mut all = Vec::new();
    for (op, coin) in &snapshot {
        all.extend(op.encode());
        all.extend(coin.encode());
    }
    assert_eq!(at_six.hash, ltr_crypto::hash::sha256(&all));

    h.cs.invalidate_block(blocks[3].hash()).expect("invalidate");
    let at_three = h.cs.utxo_set_info().unwrap();
    assert_eq!(at_three.height, 3);
    assert_ne!(at_three.hash, at_six.hash);
    h.cs.reconsider_block(blocks[3].hash()).expect("reconsider");
    assert_eq!(h.cs.utxo_set_info().unwrap(), at_six);
}

/// Found in review: [BLK-9] had no block-level vectors (only `is_final` and
/// `sequence_lock` were called directly), and nothing showed that transactions apply in block
/// order ([BLK-10]).
#[test]
#[allow(clippy::too_many_lines)] // one scenario, step by step
fn block_level_lock_times_and_in_block_spends() {
    // covers: [BLK-9] [TX-8] [TX-9] [BLK-10]
    let mut h = harness(1);
    let a = TestKey::new(1);
    let b = TestKey::new(2);
    let blocks = extend(&mut h, 101, &a.lock());
    let cb = |i: usize| blocks[i - 1].txs[0].clone();
    let tip = blocks.last().unwrap().clone();
    let rejects = |h: &mut H, block: &Block, want: fn(&ConsensusError) -> bool| match h
        .cs
        .process_block(block, NOW)
    {
        Err(ChainError::Invalid(e)) if want(&e) => {}
        other => panic!("{other:?}"),
    };

    // [TX-8]: lock_time 102 (a height), sequence not final: invalid at 102, valid at 103.
    let mut absolute = spend(&[OutPoint::new(cb(1).txid(), 0)], vec![b.out(50 * COIN)]);
    absolute.inputs[0].sequence = 0xFFFF_FFFE;
    absolute.lock_time = 102;
    sign_p2pqh(&mut absolute, 0, &a, &cb(1).outputs, h.p.genesis_hash);
    let early = block_on(h.p, &tip, 102, &a.lock(), 0, vec![absolute.clone()]);
    rejects(&mut h, &early, |e| matches!(e, ConsensusError::NonFinal(_)));

    // [TX-9]: relative height lock of 101 on the height-2 coin: spendable from height 103.
    let mut relative = spend(&[OutPoint::new(cb(2).txid(), 0)], vec![b.out(50 * COIN)]);
    relative.inputs[0].sequence = 101;
    sign_p2pqh(&mut relative, 0, &a, &cb(2).outputs, h.p.genesis_hash);
    let early = block_on(h.p, &tip, 102, &a.lock(), 0, vec![relative.clone()]);
    rejects(&mut h, &early, |e| {
        matches!(e, ConsensusError::SequenceLocked(_))
    });

    let b102 = extend(&mut h, 1, &a.lock()).remove(0);
    let b103 = block_on(h.p, &b102, 103, &a.lock(), 0, vec![absolute, relative]);
    assert_eq!(
        h.cs.process_block(&b103, NOW).unwrap(),
        BlockOutcome::NewTip
    );

    // [BLK-10]: a transaction may spend an output created earlier in the same block, not later.
    let parent = pay(h.p, &a, &cb(3), vec![a.out(50 * COIN)]);
    let child = pay(h.p, &a, &parent, vec![b.out(50 * COIN)]);
    let backwards = block_on(
        h.p,
        &b103,
        104,
        &a.lock(),
        0,
        vec![child.clone(), parent.clone()],
    );
    rejects(&mut h, &backwards, |e| {
        matches!(e, ConsensusError::MissingInput(_))
    });
    let forwards = block_on(
        h.p,
        &b103,
        104,
        &a.lock(),
        0,
        vec![parent.clone(), child.clone()],
    );
    assert_eq!(
        h.cs.process_block(&forwards, NOW).unwrap(),
        BlockOutcome::NewTip
    );
    assert!(
        h.cs.coin(&OutPoint::new(parent.txid(), 0))
            .unwrap()
            .is_none(),
        "spent in its own block"
    );
    assert!(
        h.cs.coin(&OutPoint::new(child.txid(), 0))
            .unwrap()
            .is_some()
    );

    // [TX-9] by time: 1 × 512 s after the MTP before the coin's block. Blocks 1 s apart: locked.
    let mut timed = spend(&[OutPoint::new(cb(4).txid(), 0)], vec![b.out(50 * COIN)]);
    timed.inputs[0].sequence = (1 << 22) | 1;
    sign_p2pqh(&mut timed, 0, &a, &cb(4).outputs, h.p.genesis_hash);
    let early = block_on(h.p, &forwards, 105, &a.lock(), 0, vec![timed.clone()]);
    rejects(&mut h, &early, |e| {
        matches!(e, ConsensusError::SequenceLocked(_))
    });
    // Eleven blocks 600 s apart move the MTP past the lock.
    let mut parent_block = forwards;
    for height in 105..116 {
        let next = build_block(
            h.p,
            &parent_block.header,
            height,
            parent_block.header.time + 600,
            &a.lock(),
            Amount::ZERO,
            vec![],
        );
        assert_eq!(
            h.cs.process_block(&next, NOW).unwrap(),
            BlockOutcome::NewTip
        );
        parent_block = next;
    }
    let late = build_block(
        h.p,
        &parent_block.header,
        116,
        parent_block.header.time + 600,
        &a.lock(),
        Amount::ZERO,
        vec![timed],
    );
    assert_eq!(
        h.cs.process_block(&late, NOW).unwrap(),
        BlockOutcome::NewTip
    );
}

#[test]
fn the_header_walker_checks_what_process_headers_checks_and_stores_nothing() {
    // covers: [P2P-19]
    let mut h = harness(1_000);
    let key = TestKey::new(1);
    let blocks = extend(&mut h, 20, &key.lock());
    let tip = h.cs.tip().clone();

    // From genesis and from the middle, a walker follows the stored chain to the same work.
    for start in [h.p.genesis_hash, blocks[9].hash()] {
        let mut w = h.cs.header_walker(&start).unwrap();
        let from = h.cs.entry(&start).unwrap().height as usize;
        for b in &blocks[from..] {
            w.step(&b.header, NOW).unwrap();
        }
        assert_eq!(
            (w.hash(), w.height(), w.work()),
            (tip.hash, 20, tip.chainwork)
        );
    }

    // The same refusals as process_headers, for the same headers.
    let last = blocks.last().unwrap();
    let mtp = h.cs.median_time_past(&tip.hash);
    let at_mtp = build_block(
        h.p,
        &last.header,
        21,
        mtp,
        &key.lock(),
        Amount::ZERO,
        vec![],
    );
    let future = build_block(
        h.p,
        &last.header,
        21,
        NOW + 7_201,
        &key.lock(),
        Amount::ZERO,
        vec![],
    );
    let detached = build_block(
        h.p,
        &blocks[3].header,
        5,
        NOW,
        &key.lock(),
        Amount::ZERO,
        vec![],
    );
    for bad in [&at_mtp, &future, &detached] {
        let mut w = h.cs.header_walker(&tip.hash).unwrap();
        let walked = w.step(&bad.header, NOW).unwrap_err();
        assert_eq!(w.hash(), tip.hash, "a refused header is not walked");
        if bad.header.prev_hash == tip.hash {
            let stored = h.cs.process_headers(&[bad.header], NOW).unwrap_err();
            assert_eq!(format!("{walked:?}"), format!("{stored:?}"));
        } else {
            assert!(matches!(walked, ChainError::NotAChain(_)), "{walked:?}");
        }
    }

    // The threshold is the tip's work less six blocks like it.
    let one = tip.chainwork - h.cs.entry(&blocks[18].hash()).unwrap().chainwork;
    assert_eq!(
        h.cs.presync_threshold(),
        tip.chainwork - one * ltr_consensus::pow::u256(6)
    );
    assert_eq!(h.cs.height(), 20);
}

#[test]
fn an_unrequested_block_is_wanted_only_with_more_work_than_the_tip_and_the_minimum() {
    // covers: [P2P-5] [P2P-19]
    // Review H2: unrequested low-work blocks were written to disk, so a cheap minimum-difficulty
    // fork could fill it.
    let mut h = harness(1_000);
    let key = TestKey::new(1);
    let blocks = extend(&mut h, 10, &key.lock());
    let tip = blocks.last().unwrap();
    let next = block_on(h.p, tip, 11, &key.lock(), 0, vec![]);
    assert_eq!(h.cs.unrequested_block_wanted(&next.header), Some(true));
    // A fork from height 5: less work than the tip.
    let fork = block_on(h.p, &blocks[4], 6, &TestKey::new(2).lock(), 0, vec![]);
    assert_eq!(h.cs.unrequested_block_wanted(&fork.header), Some(false));
    // An equal-work sibling of the tip is not more work.
    let sibling = block_on(h.p, &blocks[8], 10, &TestKey::new(2).lock(), 0, vec![]);
    assert_eq!(h.cs.unrequested_block_wanted(&sibling.header), Some(false));
    // A block whose parent is unknown cannot be judged.
    let orphan = block_on(h.p, &next, 12, &key.lock(), 0, vec![]);
    assert_eq!(h.cs.unrequested_block_wanted(&orphan.header), None);
    assert_eq!(h.cs.minimum_chain_work(), h.p.minimum_chain_work);

    // With a minimum chain work above the tip (as main gets once the chain exists), even a block
    // with more work than the tip is not wanted, and headers below it are pre-synced.
    let dir = tempfile::tempdir().expect("tmp");
    let minimum = h.cs.tip().chainwork * ltr_consensus::pow::u256(1_000);
    let high = Chainstate::open(
        dir.path(),
        h.p,
        ChainConfig {
            minimum_chain_work: Some(minimum),
            ..ChainConfig::default()
        },
    )
    .expect("open");
    assert_eq!(high.minimum_chain_work(), minimum);
    assert_eq!(high.presync_threshold(), minimum);
    let first = block_on(h.p, &h.p.genesis, 1, &key.lock(), 0, vec![]);
    assert_eq!(high.unrequested_block_wanted(&first.header), Some(false));
}
