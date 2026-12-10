//! Storage integrity ([CHAIN-7]): damaged stored data is found, at start or on read, reported to
//! the data directory's damage record, and never served or used as if it were intact.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::{self, OpenOptions};
use std::path::Path;

use ltr_chain::{BlockOutcome, ChainConfig, ChainError, Chainstate, STARTUP_CHECK_BLOCKS};
use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_consensus::{ConsensusError, params};
use ltr_primitives::encode::Encode;
use ltr_primitives::{Amount, Block, BlockHash, Network, OutPoint, Transaction};

const NOW: u64 = 4_000_000_000;

fn open(dir: &Path) -> Result<Chainstate, ChainError> {
    Chainstate::open(dir, params(Network::Regtest), ChainConfig::default())
}

/// `n` blocks on genesis; returns them (block 1 first).
fn mine(dir: &Path, n: u32) -> Vec<Block> {
    let p = params(Network::Regtest);
    let mut cs = open(dir).expect("open");
    let mut parent = p.genesis.clone();
    let mut out = Vec::new();
    for height in 1..=n {
        let b = build_block(
            p,
            &parent.header,
            height,
            parent.header.time + 1,
            &TestKey::new(1).lock(),
            Amount::ZERO,
            vec![],
        );
        assert_eq!(
            cs.process_block(&b, NOW).expect("accept"),
            BlockOutcome::NewTip
        );
        parent = b.clone();
        out.push(b);
    }
    cs.flush().expect("flush");
    out
}

fn cut(path: &Path, bytes: u64) {
    let len = fs::metadata(path).expect("meta").len();
    OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open")
        .set_len(len - bytes)
        .expect("cut");
}

fn flip(path: &Path, at: u64) {
    let mut bytes = fs::read(path).expect("read");
    bytes[usize::try_from(at).unwrap()] ^= 0x20;
    fs::write(path, bytes).expect("write");
}

fn refused(dir: &Path) -> String {
    match open(dir) {
        Err(e) => {
            let m = e.to_string();
            assert!(m.contains("reindex needed"), "{m}");
            m
        }
        Ok(cs) => panic!("opened damaged data at height {}", cs.height()),
    }
}

#[test]
fn a_torn_tip_block_refuses_the_start() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let blocks = mine(dir.path(), 12);
    // The last record of the block file is the tip's; cut it short (a torn append).
    cut(&dir.path().join("blocks/blk00000.dat"), 20);
    let m = refused(dir.path());
    assert!(m.contains("start-up check"), "{m}");
    assert!(m.contains(&blocks[11].hash().to_string()), "{m}");
    assert!(m.contains("cut short"), "{m}");
}

#[test]
fn a_torn_undo_record_refuses_the_start() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    mine(dir.path(), 12);
    cut(&dir.path().join("blocks/rev00000.dat"), 1);
    let m = refused(dir.path());
    assert!(m.contains("start-up check"), "{m}");
}

#[test]
fn recent_blocks_are_checked_at_start_older_ones_when_read() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let blocks = mine(dir.path(), 12);
    let (old, recent) = {
        let cs = open(dir.path()).expect("open");
        let pos = |b: &Block| cs.entry(&b.hash()).expect("entry").data_pos.expect("pos");
        (pos(&blocks[1]), pos(&blocks[12 - STARTUP_CHECK_BLOCKS]))
    };
    let blk = dir.path().join("blocks/blk00000.dat");

    // Block 2 is older than the check reaches: the node starts, and reading it fails, as damage.
    flip(&blk, old.offset + u64::from(old.len) - 3);
    let cs = open(dir.path()).expect("starts: block 2 is not checked");
    assert_eq!(cs.damage().get(), None);
    assert!(cs.read_block(&blocks[2].hash()).expect("intact").is_some());
    let err = cs.read_block(&blocks[1].hash()).expect_err("damaged");
    assert!(err.to_string().contains("corrupt storage"), "{err}");
    assert!(cs.damage().get().is_some(), "reported");
    drop(cs);

    // The oldest block the check reads refuses the start.
    flip(&blk, recent.offset + u64::from(recent.len) - 3);
    let m = refused(dir.path());
    assert!(
        m.contains(&blocks[12 - STARTUP_CHECK_BLOCKS].hash().to_string()),
        "{m}"
    );
}

#[test]
fn the_newest_record_is_checked_even_off_the_active_chain() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let p = params(Network::Regtest);
    let blocks = mine(dir.path(), 12);
    // A side branch on block 10: stored after the tip, never connected.
    let side = {
        let mut cs = open(dir.path()).expect("open");
        let parent = &blocks[9];
        let b = build_block(
            p,
            &parent.header,
            11,
            parent.header.time + 2,
            &TestKey::new(2).lock(),
            Amount::ZERO,
            vec![],
        );
        assert_eq!(
            cs.process_block(&b, NOW).expect("side"),
            BlockOutcome::Stored
        );
        b
    };
    cut(&dir.path().join("blocks/blk00000.dat"), 5);
    let m = refused(dir.path());
    assert!(m.contains(&side.hash().to_string()), "{m}");
}

#[test]
fn a_flipped_coin_in_chain_redb_refuses_the_start() {
    // covers: [CHAIN-7]
    // The chaos devnet's finding: one flipped byte inside a coin's lock gave a node another UTXO
    // set at the same tip, silently. redb's page checksums, verified when the database opens,
    // now find it before anything reads the coin.
    let dir = tempfile::tempdir().expect("tmp");
    mine(dir.path(), 12);
    let coin = {
        let mut cs = open(dir.path()).expect("open");
        let coins = cs.utxo_snapshot().expect("coins");
        let (_, coin) = coins
            .into_iter()
            .find(|(_, c)| c.height == 1)
            .expect("block 1's coin");
        coin.encode()
    };
    let db = dir.path().join("chain.redb");
    let mut bytes = fs::read(&db).expect("read");
    let mut found = 0;
    let mut at = 0;
    while let Some(i) = bytes[at..].windows(coin.len()).position(|w| w == coin) {
        bytes[at + i + coin.len() / 2] ^= 0x01;
        found += 1;
        at += i + coin.len();
    }
    assert!(found > 0, "the coin is in the file");
    fs::write(&db, bytes).expect("write");
    let m = refused(dir.path());
    assert!(m.contains("damaged"), "{m}");
}

#[test]
fn intact_data_passes_the_check_and_the_index_keys_match() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let blocks = mine(dir.path(), 3);
    let cs = open(dir.path()).expect("open");
    assert_eq!(cs.height(), 3);
    assert_eq!(cs.damage().get(), None);
    let tip: BlockHash = blocks[2].hash();
    assert_eq!(cs.tip().hash, tip);
}

/// Copy a data directory (chain.redb and blocks/).
fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to.join("blocks")).expect("mkdir");
    fs::copy(from.join("chain.redb"), to.join("chain.redb")).expect("copy db");
    for entry in fs::read_dir(from.join("blocks")).expect("blocks") {
        let entry = entry.expect("entry");
        fs::copy(entry.path(), to.join("blocks").join(entry.file_name())).expect("copy file");
    }
}

/// A block on `parent` at `height` with `txs`, paying its coinbase to key 1.
fn block_with(parent: &Block, height: u32, txs: Vec<Transaction>) -> Block {
    build_block(
        params(Network::Regtest),
        &parent.header,
        height,
        parent.header.time + 1,
        &TestKey::new(1).lock(),
        Amount::ZERO,
        txs,
    )
}

/// `spender` spends `prev` (output 0 of a coinbase paid to key 1), signed.
fn spend_coinbase(prev: &Block) -> Transaction {
    let key = TestKey::new(1);
    let cb = &prev.txs[0];
    let out = cb.outputs[0].clone();
    let mut tx = spend(
        &[OutPoint::new(cb.txid(), 0)],
        vec![key.out(out.value.units())],
    );
    sign_p2pqh(
        &mut tx,
        0,
        &key,
        &[out],
        params(Network::Regtest).genesis_hash,
    );
    tx
}

#[test]
fn a_coin_whose_key_moved_is_damage_not_an_invalid_block() {
    // covers: [CHAIN-7]
    // redb checks its page checksums only at open. A key byte flipped later (in memory, or on
    // disk and then rewritten by redb with a fresh checksum) moves a coin: a lookup of its real
    // key finds nothing, so a valid block spending it looked like a missing input and was marked
    // failed for good, with the chain the network follows. It must be found as damage instead.
    let maturity = params(Network::Regtest).coinbase_maturity;
    let dir = tempfile::tempdir().expect("tmp");
    let blocks = mine(dir.path(), maturity);
    let spender = block_with(
        &blocks[blocks.len() - 1],
        maturity + 1,
        vec![spend_coinbase(&blocks[0])],
    );

    // On an intact copy the block is valid.
    let intact = tempfile::tempdir().expect("tmp");
    copy_dir(dir.path(), intact.path());
    let mut cs = open(intact.path()).expect("open");
    assert_eq!(
        cs.process_block(&spender, NOW).expect("valid"),
        BlockOutcome::NewTip
    );
    drop(cs);

    // Move block 1's coin to another key, keeping redb's checksums valid.
    let key = OutPoint::new(blocks[0].txs[0].txid(), 0).encode();
    let mut moved = key.clone();
    moved[0] ^= 0x01;
    ltr_storage::testing::move_raw(&dir.path().join("chain.redb"), "coins", &key, &moved)
        .expect("move");
    let mut cs = open(dir.path()).expect("redb's pages are intact: it opens");
    assert_eq!(
        cs.coin(&OutPoint::new(blocks[0].txs[0].txid(), 0))
            .expect("lookup"),
        None
    );
    match cs.process_block(&spender, NOW) {
        Err(ChainError::Storage(e)) => assert!(e.is_damage(), "{e}"),
        other => panic!("expected damage, got {other:?}"),
    }
    assert!(
        cs.damage().get().is_some(),
        "reported: the node stops on it"
    );
    let entry = cs.entry(&spender.hash()).expect("stored");
    assert!(!entry.is_failed(), "a valid block is not marked failed");
    assert_eq!(cs.height(), maturity);
}

#[test]
fn a_really_missing_input_still_marks_the_block_failed() {
    // covers: [CHAIN-7]
    // The check before the verdict finds intact data intact: the block is invalid as before.
    let dir = tempfile::tempdir().expect("tmp");
    let blocks = mine(dir.path(), 3);
    let key = TestKey::new(1);
    let nowhere = OutPoint::new(blocks[1].txs[0].txid(), 7);
    let mut tx = spend(&[nowhere], vec![key.out(1_000)]);
    sign_p2pqh(
        &mut tx,
        0,
        &key,
        &[key.out(1_000)],
        params(Network::Regtest).genesis_hash,
    );
    let bad = block_with(&blocks[2], 4, vec![tx]);
    let mut cs = open(dir.path()).expect("open");
    match cs.process_block(&bad, NOW) {
        Err(ChainError::Invalid(ConsensusError::MissingInput(op))) => assert_eq!(op, nowhere),
        other => panic!("expected MissingInput, got {other:?}"),
    }
    assert!(cs.entry(&bad.hash()).expect("entry").is_failed());
    assert_eq!(cs.damage().get(), None);
}

#[test]
fn an_index_that_points_into_deleted_files_refuses_the_start() {
    // covers: [CHAIN-7]
    // A pruning writes the index (entries marked pruned), then deletes the files. If redb's
    // repair at the next start falls back to the commit before that index write, the index
    // says the deleted blocks are stored. Here the older chain.redb is put back by hand.
    let p = params(Network::Regtest);
    let keep_all = ChainConfig {
        max_file_size: 1024,
        ..ChainConfig::default()
    };
    let prune = ChainConfig {
        prune_target: 6 * 1024,
        prune_keep: 10,
        ..keep_all.clone()
    };
    let dir = tempfile::tempdir().expect("tmp");
    {
        let mut cs = Chainstate::open(dir.path(), p, keep_all).expect("open");
        let mut parent = p.genesis.clone();
        for height in 1..=120 {
            let b = block_with(&parent, height, vec![]);
            cs.process_block(&b, NOW).expect("accept");
            parent = b;
        }
        cs.flush().expect("flush");
    }
    let db = dir.path().join("chain.redb");
    let before = dir.path().join("chain.redb.before-prune");
    fs::copy(&db, &before).expect("keep the commit before the pruning");
    {
        let mut cs = Chainstate::open(dir.path(), p, prune.clone()).expect("open");
        cs.flush().expect("prunes");
        assert!(cs.has_pruned());
    }
    assert!(!dir.path().join("blocks/blk00000.dat").exists());
    fs::rename(&before, &db).expect("roll back");
    match Chainstate::open(dir.path(), p, prune) {
        Err(e) => {
            let m = e.to_string();
            assert!(m.contains("blk00000.dat"), "{m}");
            assert!(m.contains("not in blocks/"), "{m}");
            assert!(m.contains("reindex needed"), "{m}");
        }
        Ok(cs) => panic!(
            "started on an index that points into deleted files (pruned: {})",
            cs.has_pruned()
        ),
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_block_file_is_an_error_naming_it_not_damage() {
    // covers: [CHAIN-7]
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tmp");
    mine(dir.path(), 3);
    let rev = dir.path().join("blocks/rev00000.dat");
    fs::set_permissions(&rev, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::File::open(&rev).is_ok() {
        // Run as root: permissions do not stop reads, nothing to check here.
        return;
    }
    let result = open(dir.path());
    fs::set_permissions(&rev, fs::Permissions::from_mode(0o600)).expect("chmod back");
    match result {
        Err(e) => {
            let m = e.to_string();
            assert!(m.contains("rev00000.dat"), "{m}");
            assert!(m.contains("cannot read"), "{m}");
            assert!(
                !m.contains("reindex needed"),
                "not damage, no destructive remedy: {m}"
            );
        }
        Ok(_) => panic!("opened without reading its undo data"),
    }
    // Readable again: it starts.
    open(dir.path()).expect("open");
}
