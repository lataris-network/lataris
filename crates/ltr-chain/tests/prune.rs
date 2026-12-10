//! Block pruning ([CHAIN-5]): old block and undo files are deleted, the chain and the UTXO set
//! stay, and a reorganisation that needs deleted data is refused before anything changes.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use ltr_chain::{BlockOutcome, ChainConfig, ChainError, Chainstate};
use ltr_consensus::testkit::{TestKey, build_block};
use ltr_consensus::{Params, params};
use ltr_primitives::{Amount, Block, BlockHash, Network, OutputLock};

const NOW: u64 = 4_000_000_000;
const KEEP: u32 = 10;
const TARGET: u64 = 6 * 1024;

fn pruned_config() -> ChainConfig {
    ChainConfig {
        flush_every_blocks: 1,
        max_file_size: 1024,
        prune_target: TARGET,
        prune_keep: KEEP,
        ..ChainConfig::default()
    }
}

fn open(dir: &Path) -> Chainstate {
    Chainstate::open(dir, params(Network::Regtest), pruned_config()).expect("open")
}

fn child(p: &Params, parent: &Block, height: u32, payee: &OutputLock) -> Block {
    build_block(
        p,
        &parent.header,
        height,
        parent.header.time + 1,
        payee,
        Amount::ZERO,
        vec![],
    )
}

/// Mine `n` blocks on the tip, taking the chain events after each as the node does.
fn extend(cs: &mut Chainstate, n: u32, payee: &OutputLock) -> Vec<Block> {
    let p = cs.params();
    let mut out = Vec::new();
    for _ in 0..n {
        let tip = cs.read_block(&cs.tip().hash).expect("read").expect("tip");
        let b = child(p, &tip, cs.height() + 1, payee);
        assert_eq!(
            cs.process_block(&b, NOW).expect("accept"),
            BlockOutcome::NewTip
        );
        let _ = cs.take_events();
        out.push(b);
    }
    out
}

/// A branch of `n` blocks on `parent`.
fn branch(
    p: &Params,
    parent: &Block,
    parent_height: u32,
    n: u32,
    payee: &OutputLock,
) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for i in 1..=n {
        let prev = out.last().unwrap_or(parent);
        out.push(child(p, prev, parent_height + i, payee));
    }
    out
}

fn files_on_disk(dir: &Path) -> u64 {
    std::fs::read_dir(dir.join("blocks"))
        .expect("blocks dir")
        .map(|e| e.expect("entry").metadata().expect("metadata").len())
        .sum()
}

fn active_chain(cs: &Chainstate) -> Vec<BlockHash> {
    (0..=cs.height())
        .map(|h| cs.block_hash(h).unwrap())
        .collect()
}

#[test]
fn old_files_go_and_the_recent_window_stays() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    assert!(cs.is_pruning());
    let k = TestKey::new(1);
    let blocks = extend(&mut cs, 300, &k.lock());
    let tip = cs.height();

    // Files were deleted and what is left fits the target.
    assert!(!dir.path().join("blocks/blk00000.dat").exists());
    assert!(!dir.path().join("blocks/rev00000.dat").exists());
    let size = cs.block_files_size().expect("size");
    assert_eq!(size, files_on_disk(dir.path()));
    assert!(size <= TARGET, "{size} bytes > target {TARGET}");

    // Every block within `prune_keep` of the tip is stored with its undo data.
    for h in tip - KEEP..=tip {
        let hash = cs.block_hash(h).unwrap();
        assert!(!cs.entry(&hash).unwrap().is_pruned(), "height {h}");
        assert!(cs.read_block(&hash).expect("read").is_some(), "block {h}");
        assert!(cs.read_undo(&hash).expect("read").is_some(), "undo {h}");
    }

    // Older blocks read as None once their data is gone, and are marked pruned; HAVE_DATA stays,
    // so the chain stays linked and the block is not fetched again.
    assert!(cs.has_pruned());
    assert_eq!(cs.prune_target(), TARGET);
    let first = cs.prune_height().expect("something was pruned");
    assert!(first > 0 && first <= tip - KEEP, "prune height {first}");
    for h in 0..first {
        let e = cs.entry(&cs.block_hash(h).unwrap()).unwrap().clone();
        assert_eq!(
            e.is_pruned(),
            e.data_pos.is_none() || (h > 0 && e.undo_pos.is_none()),
            "height {h}"
        );
        assert!(e.has_data());
        assert_eq!(
            cs.read_block(&e.hash).expect("read").is_none(),
            e.data_pos.is_none()
        );
    }
    let genesis = cs.block_hash(0).unwrap();
    assert!(cs.entry(&genesis).unwrap().is_pruned());
    assert!(cs.read_block(&genesis).expect("read").is_none());
    assert!(
        cs.entry(&cs.block_hash(first - 1).unwrap())
            .unwrap()
            .is_pruned()
    );
    for h in first..=tip {
        assert!(
            !cs.entry(&cs.block_hash(h).unwrap()).unwrap().is_pruned(),
            "height {h}"
        );
    }
    assert_eq!(
        cs.process_block(&blocks[0], NOW).expect("again"),
        BlockOutcome::AlreadyHave
    );

    // A node that does not prune keeps everything.
    let full_dir = tempfile::tempdir().expect("tmp");
    let mut full = Chainstate::open(
        full_dir.path(),
        params(Network::Regtest),
        ChainConfig {
            max_file_size: 1024,
            ..ChainConfig::default()
        },
    )
    .expect("open");
    extend(&mut full, 30, &k.lock());
    assert!(!full.is_pruning() && !full.has_pruned());
    assert_eq!(full.prune_target(), 0);
    assert_eq!(full.prune_height(), None);
    assert!(full_dir.path().join("blocks/blk00000.dat").exists());
}

#[test]
fn blocks_in_events_not_yet_taken_are_kept() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let p = cs.params();
    let k = TestKey::new(1);
    let mut parent = p.genesis.clone();
    for height in 1..=60 {
        let b = child(p, &parent, height, &k.lock());
        cs.process_block(&b, NOW).expect("accept");
        parent = b;
    }
    // The caller has not read the connected blocks yet (the node does, for the mempool).
    assert_eq!(cs.prune_height(), None);
    for h in 1..=60 {
        assert!(
            cs.read_block(&cs.block_hash(h).unwrap())
                .expect("read")
                .is_some()
        );
    }
    assert_eq!(cs.take_events().len(), 60);
    extend(&mut cs, 1, &k.lock());
    assert!(cs.prune_height().expect("pruned") > 1);
    assert!(cs.block_files_size().expect("size") <= TARGET);
}

#[test]
fn a_pruned_chainstate_reopens_with_the_same_chain_and_coins() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let k = TestKey::new(1);
    let (tip, chain, coins, first) = {
        let mut cs = open(dir.path());
        extend(&mut cs, 200, &k.lock());
        let coins = cs.utxo_snapshot().expect("snapshot");
        (cs.tip().hash, active_chain(&cs), coins, cs.prune_height())
    };
    assert!(first.is_some());

    let mut cs = open(dir.path());
    assert!(cs.has_pruned());
    assert_eq!(cs.tip().hash, tip);
    assert_eq!(active_chain(&cs), chain);
    assert_eq!(cs.prune_height(), first);
    assert_eq!(cs.utxo_snapshot().expect("snapshot"), coins);

    // Mining goes on: the restored tip is linked and new files follow the last one.
    extend(&mut cs, 40, &k.lock());
    assert_eq!(cs.height(), 240);
    assert!(cs.prune_height() > first);
    assert!(cs.block_files_size().expect("size") <= TARGET);
    let (tip, coins) = (cs.tip().hash, cs.utxo_snapshot().expect("snapshot"));
    let first = cs.prune_height();
    drop(cs);
    // With pruning turned off the deleted blocks stay deleted, and the chainstate says so.
    let config = ChainConfig {
        prune_target: 0,
        ..pruned_config()
    };
    let mut cs = Chainstate::open(dir.path(), params(Network::Regtest), config).expect("open");
    assert!(!cs.is_pruning() && cs.has_pruned());
    assert_eq!(cs.prune_height(), first);
    assert_eq!(cs.tip().hash, tip);
    assert_eq!(cs.utxo_snapshot().expect("snapshot"), coins);
    extend(&mut cs, 5, &k.lock());
    assert_eq!(cs.prune_height(), first, "nothing more is deleted");
}

#[test]
fn a_reorg_within_the_kept_window_works() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let p = cs.params();
    let (ka, kb) = (TestKey::new(1), TestKey::new(2));
    let mut chain = vec![p.genesis.clone()];
    chain.extend(extend(&mut cs, 150, &ka.lock()));
    assert!(cs.prune_height().is_some());

    // A heavier branch from KEEP - 2 blocks below the tip.
    let fork = 150 - (KEEP - 2);
    let other = branch(p, &chain[fork as usize], fork, KEEP, &kb.lock());
    for b in &other {
        cs.process_block(b, NOW).expect("branch");
    }
    assert_eq!(cs.tip().hash, other.last().unwrap().hash());
    assert_eq!(cs.height(), fork + KEEP);

    // Same coins as a node that never pruned and saw only the new chain.
    let full_dir = tempfile::tempdir().expect("tmp");
    let mut full = Chainstate::open(full_dir.path(), p, ChainConfig::default()).expect("open full");
    for b in chain[1..=fork as usize].iter().chain(&other) {
        full.process_block(b, NOW).expect("replay");
    }
    assert_eq!(
        cs.utxo_snapshot().expect("snapshot"),
        full.utxo_snapshot().expect("snapshot")
    );
}

#[test]
fn a_reorg_below_the_pruned_height_is_refused_and_changes_nothing() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let p = params(Network::Regtest);
    let (ka, kb) = (TestKey::new(1), TestKey::new(2));
    let mut cs = open(dir.path());
    let mut chain = vec![p.genesis.clone()];
    chain.extend(extend(&mut cs, 120, &ka.lock()));
    let first = cs.prune_height().expect("pruned");
    assert!(first > 5);
    let (tip, active, coins) = (
        cs.tip().hash,
        active_chain(&cs),
        cs.utxo_snapshot().expect("snapshot"),
    );

    // A branch from height 5 (pruned) that overtakes the chain at its last block.
    let other = branch(p, &chain[5], 5, 120 - 5 + 1, &kb.lock());
    let (last, rest) = other.split_last().unwrap();
    for b in rest {
        assert_eq!(
            cs.process_block(b, NOW).expect("stored"),
            BlockOutcome::Stored
        );
    }
    match cs.process_block(last, NOW) {
        Err(ChainError::Pruned(h)) => {
            assert!(cs.entry(&h).unwrap().is_pruned());
            assert!(cs.entry(&h).unwrap().height > 5);
        }
        other => panic!("expected Pruned, got {other:?}"),
    }
    assert_eq!(cs.tip().hash, tip);
    assert_eq!(active_chain(&cs), active);
    assert!(cs.take_events().is_empty(), "nothing was disconnected");
    assert_eq!(cs.utxo_snapshot().expect("snapshot"), coins);

    // `invalidateblock` below the pruned height is refused the same way.
    let deep = cs.block_hash(first - 1).unwrap();
    assert!(matches!(
        cs.invalidate_block(deep),
        Err(ChainError::Pruned(_))
    ));
    assert_eq!(active_chain(&cs), active);

    // The refused chain left the candidates: the node's own chain goes on.
    let more = extend(&mut cs, 2, &ka.lock());
    assert_eq!(cs.tip().hash, more[1].hash());
    let (tip, coins) = (cs.tip().hash, cs.utxo_snapshot().expect("snapshot"));
    drop(cs);
    let mut cs = open(dir.path());
    assert_eq!(cs.tip().hash, tip);
    assert_eq!(cs.utxo_snapshot().expect("snapshot"), coins);

    // Once the refused branch has more work than the active chain, a restart refuses too:
    // the node stops instead of running on a chain it cannot leave.
    let tip_block = other.last().unwrap();
    let longer = branch(p, tip_block, 121, 3, &kb.lock());
    // Equal work: the active chain, seen first, stays.
    assert_eq!(
        cs.process_block(&longer[0], NOW).expect("stored"),
        BlockOutcome::Stored
    );
    for b in &longer[1..] {
        assert!(matches!(
            cs.process_block(b, NOW),
            Err(ChainError::Pruned(_))
        ));
    }
    assert_eq!(cs.tip().hash, tip);
    drop(cs);
    match Chainstate::open(dir.path(), p, pruned_config()) {
        Err(ChainError::Pruned(_)) => {}
        Err(e) => panic!("expected Pruned, got {e}"),
        Ok(_) => panic!("expected Pruned, got a chainstate"),
    }
}

#[test]
fn a_crash_between_the_index_write_and_the_file_deletion_is_harmless() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let k = TestKey::new(1);
    let (tip, coins) = {
        let mut cs = open(dir.path());
        extend(&mut cs, 120, &k.lock());
        (cs.tip().hash, cs.utxo_snapshot().expect("snapshot"))
    };
    // The index says blk00000 and blk00001 are pruned; a crash before the deletion leaves the
    // files behind.
    let leftovers = ["blocks/blk00000.dat", "blocks/blk00001.dat"];
    for f in leftovers {
        assert!(!dir.path().join(f).exists());
        std::fs::write(dir.path().join(f), vec![0xAB; 900]).expect("leave a file");
    }
    let mut cs = open(dir.path());
    assert_eq!(cs.tip().hash, tip);
    // Nothing points into the left-over files: pruned blocks still read as None.
    assert!(
        cs.read_block(&cs.block_hash(0).unwrap())
            .expect("read")
            .is_none()
    );
    assert!(cs.entry(&cs.block_hash(1).unwrap()).unwrap().is_pruned());
    assert_eq!(cs.utxo_snapshot().expect("snapshot"), coins);
    // The next prune deletes them.
    extend(&mut cs, 1, &k.lock());
    for f in leftovers {
        assert!(!dir.path().join(f).exists(), "{f}");
    }
    assert!(cs.block_files_size().expect("size") <= TARGET);
}

#[test]
fn a_file_that_cannot_be_deleted_does_not_stop_the_node() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let k = TestKey::new(1);
    let mut cs = open(dir.path());
    extend(&mut cs, 120, &k.lock());
    // blk00000 is already pruned. A directory in its place cannot be removed as a file, as a
    // file held open by another program on Windows cannot. A left-over blk00001 puts the files
    // over the target, so the next prune picks both.
    let stuck = dir.path().join("blocks/blk00000.dat");
    let leftover = dir.path().join("blocks/blk00001.dat");
    assert!(!stuck.exists() && !leftover.exists());
    std::fs::create_dir(&stuck).expect("dir");
    std::fs::write(stuck.join("held"), b"x").expect("file in dir");
    std::fs::write(&leftover, vec![0xAB; 2 * usize::try_from(TARGET).unwrap()])
        .expect("leave a file");

    // The block is accepted; the file that can go is deleted, the other one stays.
    let more = extend(&mut cs, 2, &k.lock());
    assert_eq!(cs.tip().hash, more[1].hash());
    assert!(stuck.is_dir());
    assert!(!leftover.exists());
    let tip = cs.tip().hash;
    drop(cs);
    let mut cs = open(dir.path());
    assert_eq!(cs.tip().hash, tip);
    extend(&mut cs, 1, &k.lock());
    assert!(stuck.is_dir());
}
