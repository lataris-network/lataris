//! `--reindex` ([CHAIN-7]): the chain database is rebuilt from the block files alone, every block
//! validated again, and put in place only once it is complete.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::{self, OpenOptions};
use std::path::Path;

use ltr_chain::{
    BlockOutcome, ChainConfig, ChainError, Chainstate, REINDEX_DIR, ReindexError, ReindexReport,
    UtxoSetInfo, reindex,
};
use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_consensus::{Params, params};
use ltr_primitives::{Amount, Block, BlockHash, BlockHeader, Network, OutPoint, Txid};
use ltr_storage::META_BEST_BLOCK;

const NOW: u64 = 4_000_000_000;

fn p() -> &'static Params {
    params(Network::Regtest)
}

fn open(dir: &Path) -> Result<Chainstate, ChainError> {
    Chainstate::open(dir, p(), ChainConfig::default())
}

fn block_on(
    parent: &BlockHeader,
    height: u32,
    fees: u64,
    txs: Vec<ltr_primitives::Transaction>,
) -> Block {
    build_block(
        p(),
        parent,
        height,
        parent.time + 1,
        &TestKey::new(1).lock(),
        Amount::from_units(fees),
        txs,
    )
}

/// The main chain of `len` blocks: from height 101 on, each spends the coinbase of height h-100
/// to two outputs with a fee, so the UTXO set changes in every way.
fn main_chain(len: u32) -> Vec<Block> {
    let miner = TestKey::new(1);
    let other = TestKey::new(9);
    let mut chain: Vec<Block> = Vec::new();
    let mut parent = p().genesis.header;
    for height in 1..=len {
        let mut txs = Vec::new();
        let mut fees = 0;
        if height > 100 {
            let cb = &chain[(height - 101) as usize].txs[0];
            let value = cb.outputs[0].value.units();
            let mut tx = spend(
                &[OutPoint::new(cb.txid(), 0)],
                vec![other.out(value / 2), miner.out(value / 2 - 1_000)],
            );
            sign_p2pqh(
                &mut tx,
                0,
                &miner,
                &[cb.outputs[0].clone()],
                p().genesis_hash,
            );
            txs.push(tx);
            fees = 1_000;
        }
        let b = block_on(&parent, height, fees, txs);
        parent = b.header;
        chain.push(b);
    }
    chain
}

/// A block on `parent` that passes every context-free check and fails when connected: it
/// spends a coin that does not exist.
fn invalid_on(parent: &Block, height: u32) -> Block {
    let key = TestKey::new(3);
    let fake = key.out(50_000);
    let mut tx = spend(&[OutPoint::new(Txid::ZERO, 7)], vec![key.out(40_000)]);
    sign_p2pqh(&mut tx, 0, &key, &[fake], p().genesis_hash);
    block_on(&parent.header, height, 0, vec![tx])
}

struct Built {
    tip: BlockHash,
    info: UtxoSetInfo,
    side: BlockHash,
    invalid: BlockHash,
}

/// A data directory with the main chain (130 blocks, its first 120 given out of order: each
/// pair swapped, the headers known first, as a parallel download stores them), a side branch of
/// 2 blocks from height 118 and a stored block that failed when connected.
fn build(dir: &Path) -> Built {
    let chain = main_chain(130);
    let mut cs = open(dir).expect("open");
    let headers: Vec<BlockHeader> = chain[..120].iter().map(|b| b.header).collect();
    cs.process_headers(&headers, NOW).expect("headers");
    for pair in chain[..120].chunks(2) {
        for b in pair.iter().rev() {
            cs.process_block(b, NOW).expect("accept");
        }
    }
    assert_eq!(cs.height(), 120);
    let side1 = block_on(&chain[116].header, 118, 0, vec![]);
    let side2 = block_on(&side1.header, 119, 0, vec![]);
    assert_ne!(side1.hash(), chain[117].hash(), "the branch differs");
    for b in [&side1, &side2] {
        assert_eq!(
            cs.process_block(b, NOW).expect("side"),
            BlockOutcome::Stored
        );
    }
    let bad = invalid_on(&chain[119], 121);
    assert!(cs.process_block(&bad, NOW).is_err(), "fails when connected");
    for b in &chain[120..] {
        assert_eq!(
            cs.process_block(b, NOW).expect("accept"),
            BlockOutcome::NewTip
        );
    }
    let _ = cs.take_events();
    let info = cs.utxo_set_info().expect("info");
    let tip = cs.tip().hash;
    cs.flush().expect("flush");
    Built {
        tip,
        info,
        side: side2.hash(),
        invalid: bad.hash(),
    }
}

/// Damage `chain.redb`: its best-block marker loses its checksum.
fn damage_db(dir: &Path) {
    ltr_storage::testing::put_raw_meta(
        &dir.join("chain.redb"),
        "meta",
        META_BEST_BLOCK,
        b"damaged",
    )
    .expect("damage");
}

fn refused(dir: &Path) -> String {
    match open(dir) {
        Err(e) => e.to_string(),
        Ok(cs) => panic!("opened damaged data at height {}", cs.height()),
    }
}

fn run(dir: &Path) -> Result<ReindexReport, ReindexError> {
    reindex(dir, p(), ChainConfig::default(), NOW, &mut |_| Ok(()))
}

#[test]
fn a_reindex_rebuilds_the_same_chain_and_utxo_set_from_the_block_files() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let built = build(dir.path());
    damage_db(dir.path());
    let m = refused(dir.path());
    assert!(
        m.contains("reindex needed") && m.contains("start once with --reindex"),
        "{m}"
    );

    let mut seen = Vec::new();
    let report = reindex(dir.path(), p(), ChainConfig::default(), NOW, &mut |p| {
        seen.push(*p);
        Ok(())
    })
    .expect("reindex");
    assert_eq!((report.height, report.tip), (130, built.tip));
    assert_eq!(
        report.invalid, 1,
        "the stored invalid block, validated again: {report:?}"
    );
    assert_eq!((report.damaged, report.unconnected), (0, 0), "{report:?}");
    // Progress after every record, ending with every byte read.
    let last = seen.last().expect("progress");
    assert_eq!(u64::try_from(seen.len()).unwrap(), report.records);
    assert_eq!(last.permille(), 1_000);
    assert!(!dir.path().join(REINDEX_DIR).exists());
    assert!(!dir.path().join("reindex.done").exists());

    // The node starts on it: the same tip and UTXO set, the side branch stored, the invalid
    // block known as invalid (found so again, not copied from the old index).
    let mut cs = open(dir.path()).expect("open after reindex");
    assert_eq!(cs.tip().hash, built.tip);
    assert_eq!(cs.utxo_set_info().expect("info"), built.info);
    let side = cs.entry(&built.side).expect("side branch");
    assert!(side.has_data() && !side.is_failed());
    assert!(cs.read_block(&built.side).expect("read").is_some());
    assert!(cs.entry(&built.invalid).expect("invalid").is_failed());
    // Every active block has its data and new undo data.
    for h in 1..=cs.height() {
        let hash = cs.block_hash(h).expect("active");
        assert!(cs.read_block(&hash).expect("block").is_some(), "block {h}");
        assert!(cs.read_undo(&hash).expect("undo").is_some(), "undo {h}");
    }
    // And it goes on: a reorganisation to the side branch would need its undo data too.
    let next = block_on(&cs.tip().header, 131, 0, vec![]);
    assert_eq!(
        cs.process_block(&next, NOW).expect("extend"),
        BlockOutcome::NewTip
    );
}

#[test]
fn a_torn_last_block_record_keeps_the_chain_up_to_the_block_before_it() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let chain = main_chain(25);
    {
        let mut cs = open(dir.path()).expect("open");
        for b in &chain[..20] {
            cs.process_block(b, NOW).expect("accept");
        }
        cs.flush().expect("flush");
    }
    // A crash in the middle of the tip's append: its record is cut short.
    let blk = dir.path().join("blocks/blk00000.dat");
    let len = fs::metadata(&blk).expect("meta").len();
    OpenOptions::new()
        .write(true)
        .open(&blk)
        .expect("open")
        .set_len(len - 9)
        .expect("cut");
    let m = refused(dir.path());
    assert!(
        m.contains("start-up check") && m.contains("--reindex"),
        "{m}"
    );

    // The old database validated height 20; the block files give 19: the shorter chain is not
    // put in place on its own (without the check it silently replaced the longer one).
    let old_db = fs::read(dir.path().join("chain.redb")).expect("db");
    match run(dir.path()) {
        Err(ReindexError::LessWork(m)) => {
            assert!(m.contains("height 19") && m.contains("height 20"), "{m}");
            assert!(
                !m.contains("start once without --reindex first"),
                "no rule has a later height: {m}"
            );
            assert!(
                m.contains("1 damaged") && m.contains("move chain.redb out"),
                "{m}"
            );
        }
        other => panic!("expected less work, got {other:?}"),
    }
    assert_eq!(fs::read(dir.path().join("chain.redb")).expect("db"), old_db);
    assert!(
        !dir.path().join(REINDEX_DIR).exists(),
        "the rebuild is deleted"
    );
    // The operator accepts it: chain.redb moved out, the block files decide alone.
    let kept = tempfile::tempdir().expect("tmp");
    fs::rename(
        dir.path().join("chain.redb"),
        kept.path().join("chain.redb"),
    )
    .expect("mv");
    let report = run(dir.path()).expect("reindex");
    assert_eq!((report.height, report.tip), (19, chain[18].hash()));
    assert_eq!(report.damaged, 1, "{report:?}");
    let mut cs = open(dir.path()).expect("open after reindex");
    assert_eq!(cs.tip().hash, chain[18].hash());
    assert!(
        cs.entry(&chain[19].hash()).is_none(),
        "the torn block is not known"
    );
    // The block comes again (from a peer) and is stored after the torn bytes, and so are the
    // blocks after it.
    for b in &chain[19..] {
        assert_eq!(
            cs.process_block(b, NOW).expect("again"),
            BlockOutcome::NewTip
        );
    }
    cs.flush().expect("flush");
    drop(cs);
    assert_eq!(
        open(dir.path()).expect("reopen").tip().hash,
        chain[24].hash()
    );

    // A later reindex reads past the torn bytes to the records appended after them (before, the
    // scan stopped there and lost blocks 20 to 25).
    damage_db(dir.path());
    let report = run(dir.path()).expect("reindex again");
    assert_eq!((report.height, report.tip), (25, chain[24].hash()));
    assert_eq!((report.damaged, report.unconnected), (1, 0), "{report:?}");
}

#[cfg(unix)]
#[test]
fn a_reindex_is_refused_when_blocks_is_a_symbolic_link() {
    // covers: [CHAIN-7]
    // Before, the swap replaced the link by a directory on the data directory's disk and left
    // the linked files behind.
    let dir = tempfile::tempdir().expect("tmp");
    {
        let mut cs = open(dir.path()).expect("open");
        for b in &main_chain(5) {
            cs.process_block(b, NOW).expect("accept");
        }
        cs.flush().expect("flush");
    }
    let elsewhere = tempfile::tempdir().expect("tmp");
    let target = elsewhere.path().join("blocks");
    fs::rename(dir.path().join("blocks"), &target).expect("mv");
    std::os::unix::fs::symlink(&target, dir.path().join("blocks")).expect("link");
    damage_db(dir.path());
    match run(dir.path()) {
        Err(ReindexError::Refused(m)) => {
            assert!(
                m.contains("symbolic link") && m.contains("sync from peers"),
                "{m}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    let link = fs::symlink_metadata(dir.path().join("blocks")).expect("blocks");
    assert!(link.file_type().is_symlink(), "the link is kept");
    assert!(
        !dir.path().join(REINDEX_DIR).exists(),
        "refused before anything is written"
    );
}

#[test]
fn a_reindex_stopped_halfway_leaves_the_old_state_and_the_next_one_finishes() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let built = build(dir.path());
    damage_db(dir.path());
    let old_db = fs::read(dir.path().join("chain.redb")).expect("db");

    // An error injected after 70 records: the new database is half built (blocks connected,
    // index entries and undo data written) when the reindex stops.
    let err = reindex(dir.path(), p(), ChainConfig::default(), NOW, &mut |p| {
        if p.records >= 70 {
            return Err("injected failure".into());
        }
        Ok(())
    })
    .expect_err("stopped");
    assert!(matches!(err, ReindexError::Stopped(_)), "{err}");
    assert!(err.to_string().contains("injected failure"), "{err}");
    let work = dir.path().join(REINDEX_DIR);
    assert!(
        work.join("chain.redb").exists(),
        "the half-built database is left"
    );
    assert!(!work.join("complete").exists());
    // The old state is untouched: same file, still refused, and a plain start does not use the
    // unfinished rebuild.
    assert_eq!(fs::read(dir.path().join("chain.redb")).expect("db"), old_db);
    let m = refused(dir.path());
    assert!(m.contains("start once with --reindex"), "{m}");
    assert!(work.exists());

    // The next reindex starts again and finishes.
    let report = run(dir.path()).expect("reindex");
    assert_eq!((report.height, report.tip), (130, built.tip));
    assert!(!work.exists());
    let mut cs = open(dir.path()).expect("open after reindex");
    assert_eq!(cs.utxo_set_info().expect("info"), built.info);
}

#[test]
fn a_reindex_is_refused_with_pruning_and_on_an_unvalidated_snapshot() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    {
        let mut cs = open(dir.path()).expect("open");
        for b in &main_chain(5) {
            cs.process_block(b, NOW).expect("accept");
        }
        cs.flush().expect("flush");
    }
    let config = ChainConfig {
        prune_target: 1 << 30,
        ..ChainConfig::default()
    };
    match reindex(dir.path(), p(), config, NOW, &mut |_| Ok(())) {
        Err(ReindexError::Refused(m)) => {
            assert!(
                m.contains("--prune") && m.contains("sync from peers"),
                "{m}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // A snapshot not yet validated: its block files lack the blocks below the base.
    ltr_storage::testing::put_raw_meta(&dir.path().join("chain.redb"), "meta", "snapshot", b"x")
        .expect("meta");
    match run(dir.path()) {
        Err(ReindexError::Refused(m)) => {
            assert!(
                m.contains("UTXO snapshot") && m.contains("sync from peers"),
                "{m}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(
        !dir.path().join(REINDEX_DIR).exists(),
        "refused before anything is written"
    );
}
