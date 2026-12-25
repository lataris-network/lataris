//! Stored blocks judged again after an upgrade past a rule's height ([CHAIN-8]): which blocks, how
//! often, and what a failure on the way, pruning and a UTXO snapshot change.
//!
//! The networks are regtest with heights of the tests' own; an old release is one without the height.

use std::cell::Cell;
use std::path::Path;

use ltr_consensus::params::AssumeUtxo;
use ltr_consensus::testkit::{TestKey, TestSlhKey, build_block, sign_p2pqh, spend};
use ltr_primitives::Network;
use ltr_storage::META_RULE_HEIGHTS;

use super::fault::{self, MODES, Mode};
use super::*;
use crate::index::JUDGED;

const NOW: u64 = 4_000_000_000;

thread_local! {
    /// Blocks judged again by this thread.
    pub(super) static JUDGED_AGAIN: Cell<u32> = const { Cell::new(0) };
}

/// Regtest with savings outputs from `slh` and policy trees from `tree`, whose coinbases can be spent
/// by the next block.
fn net(slh: Option<u32>, tree: Option<u32>) -> &'static Params {
    let mut p = ltr_consensus::params(Network::Regtest).clone();
    p.slh_dsa_activation = slh;
    p.policy_tree_activation = tree;
    p.coinbase_maturity = 1;
    Box::leak(Box::new(p))
}

/// A release with savings outputs from `from`; `None`: one from before.
fn release(from: Option<u32>) -> &'static Params {
    net(from, Some(0))
}

/// A block on `parent`. Block 1 pays a savings output. From block 3 on each spends its parent's
/// coinbase, signed; with `theft`, it takes block 1's output with an empty witness instead.
fn block_on(parent: &Block, height: u32, theft: bool, salt: u64) -> Block {
    let (p, key) = (release(None), TestKey::new(1));
    let payee = if height == 1 {
        TestSlhKey::new(3).hybrid_lock(&TestKey::new(2))
    } else {
        key.lock()
    };
    let mut txs = Vec::new();
    if theft {
        let first = block_on(&p.genesis, 1, false, 0);
        let from = OutPoint::new(first.txs[0].txid(), 0);
        txs.push(spend(&[from], vec![key.out(1_000)]));
    } else if height >= 3 {
        let coinbase = &parent.txs[0];
        let mut tx = spend(
            &[OutPoint::new(coinbase.txid(), 0)],
            vec![key.out(1_000 + salt)],
        );
        sign_p2pqh(&mut tx, 0, &key, &coinbase.outputs, p.genesis_hash);
        txs.push(tx);
    }
    let time = parent.header.time + 1;
    build_block(p, &parent.header, height, time, &payee, Amount::ZERO, txs)
}

/// Blocks 1 to `n`; the one at `theft` breaks the rules of savings outputs.
fn chain(n: u32, theft: Option<u32>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for height in 1..=n {
        let parent = out.last().unwrap_or(&release(None).genesis);
        let next = block_on(parent, height, theft == Some(height), 0);
        out.push(next);
    }
    out
}

/// One start of a node: the release, how many blocks it judges again when it opens, its height then, and
/// the height up to which it is given blocks.
type Start = (&'static Params, u32, u32, u32);

fn open(dir: &Path, p: &'static Params) -> Chainstate {
    Chainstate::open(dir, p, ChainConfig::default()).expect("open")
}

/// Open `dir` and return how many blocks were judged again.
fn counted(dir: &Path, p: &'static Params, config: &ChainConfig) -> (Chainstate, u32) {
    JUDGED_AGAIN.with(|n| n.set(0));
    let cs = Chainstate::open(dir, p, config.clone()).expect("open");
    (cs, JUDGED_AGAIN.with(Cell::get))
}

fn feed(cs: &mut Chainstate, blocks: &[Block]) {
    for b in blocks {
        cs.process_block(b, NOW).expect("accept");
    }
}

/// A data directory in which `p` connected `blocks`.
fn prepared(p: &'static Params, blocks: &[Block]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tmp");
    feed(&mut open(dir.path(), p), blocks);
    dir
}

fn recorded(cs: &Chainstate) -> Option<Vec<u8>> {
    cs.db.meta(META_RULE_HEIGHTS).expect("meta")
}

/// The heights of the active blocks that carry [`JUDGED`].
fn marked(cs: &Chainstate) -> Vec<u32> {
    let entries = cs.active.iter().map(|h| &cs.index[h]);
    entries
        .filter(|e| e.status & JUDGED != 0)
        .map(|e| e.height)
        .collect()
}

#[test]
fn an_upgrade_after_the_height_judges_the_blocks_from_it_on_once() {
    // covers: [CHAIN-8]
    let a = chain(9, None);
    let dir = prepared(release(None), &a[..8]);
    let (new, config) = (release(Some(4)), ChainConfig::default());
    let (cs, judged) = counted(dir.path(), new, &config);
    assert_eq!((judged, cs.tip().hash), (5, a[7].hash()));
    assert_eq!(marked(&cs), [4, 5, 6, 7, 8]);
    assert_eq!(recorded(&cs), Some(vec![1, 4, 0, 0, 0]));
    drop(cs);
    let (mut cs, judged) = counted(dir.path(), new, &config);
    assert_eq!(judged, 0, "recorded");
    // A block connected by this release needs no second look either.
    feed(&mut cs, &a[8..]);
    assert_eq!(marked(&cs), [4, 5, 6, 7, 8, 9]);
    drop(cs);
    assert_eq!(counted(dir.path(), new, &config).1, 0);
    // A node upgraded in time marks the same blocks, none below the height.
    let in_time = prepared(new, &a);
    assert_eq!(marked(&open(in_time.path(), new)), [4, 5, 6, 7, 8, 9]);
}

#[test]
fn a_stored_block_that_breaks_the_rule_is_left_for_its_parent_or_a_better_branch() {
    // covers: [CHAIN-8] [CHAIN-1]
    let a = chain(8, Some(6));
    let side = block_on(&a[4], 6, false, 7);
    let (old, new) = (release(None), release(Some(4)));
    for with_side in [false, true] {
        let dir = prepared(old, &a);
        // What the chain left behind is, in the UTXO set, what a node upgraded in time has.
        let mut never = a[..5].to_vec();
        if with_side {
            feed(&mut open(dir.path(), old), std::slice::from_ref(&side));
            never.push(side.clone());
        }
        let in_time = prepared(new, &never);
        let (mut cs, judged) = counted(dir.path(), new, &ChainConfig::default());
        assert_eq!(judged, 3, "4 and 5, and 6, which ends it");
        let mut other = open(in_time.path(), new);
        assert_eq!(
            cs.utxo_set_info().expect("info"),
            other.utxo_set_info().expect("info")
        );
        let status = |b: &Block| cs.entry(&b.hash()).expect("entry").status;
        assert_eq!(status(&a[5]) & (FAILED | FAILED_CHILD | MANUAL), FAILED);
        for b in &a[6..] {
            assert_eq!(status(b) & (FAILED | FAILED_CHILD | MANUAL), FAILED_CHILD);
        }
        assert!(matches!(
            cs.process_block(&a[5], NOW),
            Err(ChainError::KnownInvalid(_))
        ));
        let tip = cs.tip().hash;
        drop(cs);
        let (cs, judged) = counted(dir.path(), new, &ChainConfig::default());
        assert_eq!((judged, cs.tip().hash), (0, tip));
    }
}

#[test]
fn a_start_that_fails_on_the_way_begins_again_and_ends_the_same() {
    // covers: [CHAIN-8] [CHAIN-7]
    let a = chain(8, Some(6));
    let side = block_on(&a[4], 6, false, 7);
    let (old, new) = (release(None), release(Some(4)));
    let stored = [a.as_slice(), std::slice::from_ref(&side)].concat();
    let in_time = prepared(new, &[&a[..5], std::slice::from_ref(&side)].concat());
    let want = open(in_time.path(), new).utxo_set_info().expect("info");
    let mut failures = 0;
    for mode in MODES {
        for n in 1.. {
            let what = format!("{mode:?} at call {n}");
            let dir = prepared(old, &stored);
            fault::arm(mode, n);
            let first = Chainstate::open(dir.path(), new, ChainConfig::default());
            if fault::disarm() {
                first.expect("no failure");
                break;
            }
            failures += 1;
            assert!(first.is_err(), "{what}: it is reported");
            drop(first);
            // The heights are recorded only once the block is left.
            let db = ChainDb::open(&dir.path().join("chain.redb")).expect("open");
            if db.meta(META_RULE_HEIGHTS).expect("meta").is_some() {
                let best = db.meta(META_BEST_BLOCK).expect("meta").expect("marker");
                assert_ne!(best, a[7].hash().as_bytes(), "{what}");
            }
            drop(db);
            let mut cs = open(dir.path(), new);
            assert_eq!(cs.tip().hash, side.hash(), "{what}");
            assert_eq!(recorded(&cs), Some(vec![1, 4, 0, 0, 0]), "{what}");
            assert_eq!(marked(&cs), [4, 5, 6], "{what}");
            assert_eq!(cs.utxo_set_info().expect("info"), want, "{what}");
        }
    }
    assert!(failures > 10, "{failures}");
}

#[test]
fn every_release_judges_what_another_connected_without_its_rules() {
    // covers: [CHAIN-8]
    let (good, bad) = (chain(10, None), chain(10, Some(6)));
    let tree = |slh, from| net(Some(slh), Some(from));
    let cases: [(&str, &[Block], &[Start]); 6] = [
        (
            "upgraded in time, back before the height, and upgraded again",
            &bad,
            &[
                (release(Some(5)), 0, 0, 3),
                (release(None), 0, 3, 8),
                (release(Some(5)), 2, 5, 5),
                (release(Some(5)), 0, 5, 5),
            ],
        ),
        (
            "back after the height",
            &bad,
            &[
                (release(Some(4)), 0, 0, 5),
                (release(None), 0, 5, 8),
                (release(Some(4)), 1, 5, 5),
            ],
        ),
        (
            "the height moved down",
            &bad,
            &[
                (release(Some(9)), 0, 0, 8),
                (release(Some(5)), 2, 5, 5),
                (release(Some(5)), 0, 5, 5),
            ],
        ),
        (
            "the height moved up, and down again",
            &good,
            &[
                (release(Some(4)), 0, 0, 8),
                (release(Some(7)), 0, 8, 8),
                (release(Some(4)), 5, 8, 8),
            ],
        ),
        (
            "a second rule",
            &good,
            &[
                (release(Some(4)), 0, 0, 8),
                (tree(4, 7), 2, 8, 9),
                (tree(4, 7), 0, 9, 9),
            ],
        ),
        (
            "a height above the tip",
            &good,
            &[(release(None), 0, 0, 8), (release(Some(9)), 0, 8, 10)],
        ),
    ];
    for (what, blocks, starts) in cases {
        let dir = tempfile::tempdir().expect("tmp");
        for (i, &(p, judged, tip, to)) in starts.iter().enumerate() {
            let (mut cs, n) = counted(dir.path(), p, &ChainConfig::default());
            assert_eq!((n, cs.height()), (judged, tip), "{what}, start {i}");
            feed(&mut cs, &blocks[tip as usize..to as usize]);
            assert_eq!(cs.height(), to, "{what}, start {i}");
        }
    }
}

#[test]
fn a_pruned_node_that_lacks_a_block_to_judge_is_refused_and_told_the_way_out() {
    // covers: [CHAIN-8] [CHAIN-5]
    let a = chain(14, None);
    // Every block in a file of its own; those more than two below the tip go.
    let config = ChainConfig {
        max_file_size: 1,
        prune_target: 1,
        prune_keep: 2,
        ..ChainConfig::default()
    };
    let dir = tempfile::tempdir().expect("tmp");
    let start = |p| Chainstate::open(dir.path(), p, config.clone());
    let extend = |cs: &mut Chainstate, blocks: &[Block]| {
        for b in blocks {
            cs.process_block(b, NOW).expect("accept");
            let _ = cs.take_events();
        }
    };
    let old = release(None);
    extend(&mut start(old).expect("open"), &a[..8]);
    let Err(e) = start(release(Some(4))) else {
        panic!("blocks 4 and 5 are gone");
    };
    let refused = ChainError::Unjudged {
        from: 4,
        block: a[3].hash(),
        height: 4,
    };
    assert_eq!(e.to_string(), refused.to_string());
    assert!(e.to_string().contains("sync from peers"), "{e}");
    assert!(!e.to_string().contains(REINDEX_NEEDED), "{e}");
    // Nothing was changed: the old release goes on.
    let cs = start(old).expect("open");
    assert_eq!((cs.height(), recorded(&cs)), (8, None));
    assert_eq!(marked(&cs), Vec::<u32>::new());
    drop(cs);
    // The blocks from 6 on are all there.
    let new = release(Some(6));
    let (mut cs, judged) = counted(dir.path(), new, &config);
    assert_eq!((judged, cs.height()), (3, 8));
    // Once judged, a block may be pruned.
    extend(&mut cs, &a[8..]);
    assert!(cs.prune_height() > Some(8));
    drop(cs);
    assert_eq!(counted(dir.path(), new, &config).1, 0);
}

/// A node of an old release on a snapshot of `a` at `base`, with the blocks above it, and those up to
/// `below` validated in the background.
fn on_snapshot(a: &[Block], base: usize, below: usize) -> (tempfile::TempDir, ChainConfig) {
    let old = release(None);
    let source = prepared(old, &a[..base]);
    let dir = tempfile::tempdir().expect("tmp");
    let file = dir.path().join("utxo.dat");
    let info = open(source.path(), old).dump_utxo_set(&file).expect("dump");
    let config = ChainConfig {
        assume_utxo: Some(vec![AssumeUtxo {
            height: info.height,
            block_hash: info.base,
            utxo_hash: info.utxo_hash,
            coin_count: info.coin_count,
        }]),
        ..ChainConfig::default()
    };
    let mut cs = Chainstate::open(dir.path(), old, config.clone()).expect("open");
    let headers: Vec<_> = a.iter().map(|b| b.header).collect();
    cs.process_headers(&headers, NOW).expect("headers");
    cs.load_snapshot(&file).expect("trusted");
    feed(&mut cs, &a[base..]);
    feed(&mut cs, &a[..below]);
    cs.background_step(100).expect("validate");
    let s = cs.snapshot().expect("still validating");
    assert_eq!(s.validated_height as usize, below);
    (dir, config)
}

#[test]
fn blocks_under_a_snapshot_are_judged_by_the_background_validation_that_connects_them() {
    // covers: [CHAIN-8] [CHAIN-6]
    let new = release(Some(3));
    // The snapshot's base is block 5 and the old release validated up to 3. Above the base: judged
    // when the node opens, and left there.
    let a = chain(8, Some(7));
    let (dir, config) = on_snapshot(&a, 5, 3);
    let (mut cs, judged) = counted(dir.path(), new, &config);
    assert_eq!((judged, cs.height()), (3, 6), "3, 6 and 7");
    assert_eq!(marked(&cs), [3, 6]);
    feed(&mut cs, &a[3..5]);
    let done = cs.background_step(100).expect("validate");
    let end = cs.background_step(100).expect("validate");
    assert!(
        [&done, &end]
            .iter()
            .any(|o| matches!(o, BackgroundOutcome::Validated(_))),
        "{done:?} {end:?}"
    );
    assert_eq!(marked(&cs), [3, 4, 5, 6]);
    drop(cs);
    assert_eq!(counted(dir.path(), new, &config).1, 0);

    // Below the base, not validated yet (4) or validated by the old release (3): background validation
    // rejects the snapshot, and the chain ends below the block.
    for (theft, judged_at_start) in [(4, 4), (3, 1)] {
        let a = chain(8, Some(theft));
        let (dir, config) = on_snapshot(&a, 5, 3);
        let (mut cs, judged) = counted(dir.path(), new, &config);
        assert_eq!((judged, cs.height()), (judged_at_start, 8), "{theft}");
        if theft == 4 {
            feed(&mut cs, &a[3..5]);
        }
        let end = cs.background_step(100).expect("validate");
        assert!(matches!(end, BackgroundOutcome::Rejected(_)), "{end:?}");
        assert_eq!(cs.height(), theft - 1);
        // What was judged on the rejected set is to be judged afresh.
        let above = |b: &Block| cs.entry(&b.hash()).expect("entry").status;
        assert!(a[5..].iter().all(|b| above(b) & (VALID | JUDGED) == 0));
        drop(cs);
        let (cs, judged) = counted(dir.path(), new, &config);
        assert_eq!((judged, cs.height()), (0, theft - 1));
    }
}

/// The mark on a block below a snapshot's base is only half of it: background validation, a step later,
/// rejects the snapshot. A node stopped in between, or by a storage call that fails on the way, ends where one
/// that ran on does.
#[test]
fn a_restart_between_the_mark_and_the_rejection_of_the_snapshot_ends_the_same() {
    // covers: [CHAIN-8] [CHAIN-6] [CHAIN-7]
    let new = release(Some(3));
    let a = chain(8, Some(3));
    let in_time = prepared(new, &a[..2]);
    let want = open(in_time.path(), new).utxo_set_info().expect("info");
    let ends = |dir: &Path, config: &ChainConfig, heights: &[u32], what: &str| {
        let (mut cs, judged) = counted(dir, new, config);
        assert_eq!(judged, 1, "{what}: block 3, valid under no start");
        assert!(heights.contains(&cs.height()), "{what}: {}", cs.height());
        let entry = cs.entry(&a[2].hash()).expect("entry");
        assert!(entry.is_failed(), "{what}");
        let end = cs.background_step(100).expect("validate");
        assert!(
            matches!(end, BackgroundOutcome::Rejected(_)),
            "{what}: {end:?}"
        );
        assert_eq!(cs.height(), 2, "{what}");
        assert_eq!(cs.utxo_set_info().expect("info"), want, "{what}");
    };
    let (dir, config) = on_snapshot(&a, 5, 3);
    let (cs, judged) = counted(dir.path(), new, &config);
    assert_eq!((judged, cs.height()), (1, 8), "marked");
    drop(cs);
    // The next start moves back to the snapshot's base, block 5, and no further by itself.
    ends(dir.path(), &config, &[5], "a restart");
    let mut failures = 0;
    for mode in MODES {
        for n in 1.. {
            let what = format!("{mode:?} at call {n}");
            let (dir, config) = on_snapshot(&a, 5, 3);
            fault::arm(mode, n);
            let first = Chainstate::open(dir.path(), new, config.clone());
            if fault::disarm() {
                first.expect("no failure");
                break;
            }
            failures += 1;
            assert!(first.is_err(), "{what}: it is reported");
            drop(first);
            ends(dir.path(), &config, &[5, 8], &what);
        }
    }
    assert!(failures > 3, "{failures}");
}

/// A stored block is judged against the outputs in its undo data, one for each input: with one missing or
/// one too many nothing is judged, and it is not the block that is at fault.
#[test]
fn undo_data_that_does_not_fit_its_block_is_damage_not_an_invalid_block() {
    // covers: [CHAIN-8] [CHAIN-7]
    let a = chain(5, None);
    let dir = prepared(release(None), &a);
    let mut cs = open(dir.path(), release(None));
    let entry = |cs: &Chainstate, b: &Block| cs.entry(&b.hash()).expect("entry").clone();
    // Block 2 spends nothing, block 4 one coin: each with the undo data of the other.
    let (none, one) = (entry(&cs, &a[1]), entry(&cs, &a[3]));
    cs.judge_stored(&one).expect("valid as it is");
    for (e, undo_pos, why) in [
        (&none, one.undo_pos, "undo data too long"),
        (&one, none.undo_pos, "undo data too short"),
    ] {
        cs.index.get_mut(&e.hash).expect("entry").undo_pos = undo_pos;
        match cs.judge_stored(e) {
            Err(ChainError::Corrupt(m)) => assert_eq!(m, why),
            other => panic!("{why}: {other:?}"),
        }
    }
}

/// A record of another form says nothing: the blocks are judged again, and it is written anew.
#[test]
fn a_malformed_record_of_the_heights_counts_as_none() {
    // covers: [CHAIN-8]
    let new = release(Some(4));
    let dir = prepared(new, &chain(6, None));
    let good = vec![1, 4, 0, 0, 0];
    for (record, judged) in [
        (good.clone(), 0),
        (vec![], 3),
        (vec![1, 4, 0, 0], 3),
        (vec![1, 4, 0, 0, 0, 1], 3),
        (vec![9, 4, 0, 0, 0], 3),
    ] {
        let cs = open(dir.path(), new);
        cs.commit(|db| db.put_meta(META_RULE_HEIGHTS, &record))
            .expect("write");
        drop(cs);
        let (cs, again) = counted(dir.path(), new, &ChainConfig::default());
        assert_eq!(again, judged, "{record:?}");
        assert_eq!(recorded(&cs), Some(good.clone()), "{record:?}");
    }
}

#[test]
fn a_node_without_a_scheduled_height_reads_and_writes_nothing_of_this() {
    // covers: [CHAIN-8]
    // Every network of this release, and an old node whose chain has a block other rules refuse.
    let old = (release(None), chain(8, Some(6)));
    let regtest = (ltr_consensus::params(Network::Regtest), Vec::new());
    let others = [Network::Main, Network::Devnet].map(|n| (ltr_consensus::params(n), Vec::new()));
    for (p, blocks) in [old, regtest].into_iter().chain(others) {
        let dir = prepared(p, &blocks);
        JUDGED_AGAIN.with(|n| n.set(0));
        fault::arm(Mode::DiskFull, 1);
        let cs = open(dir.path(), p);
        assert!(fault::disarm(), "no write");
        assert_eq!(JUDGED_AGAIN.with(Cell::get), 0);
        assert_eq!(cs.height() as usize, blocks.len());
        assert_eq!(recorded(&cs), None);
        assert_eq!(marked(&cs), Vec::<u32>::new());
    }
}
