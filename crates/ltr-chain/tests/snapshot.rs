//! UTXO snapshots ([CHAIN-6]): `dumptxoutset`'s file, loading a trusted snapshot as the active
//! chainstate, background validation from genesis, the switch, rejection, restarts and reorgs.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use ltr_chain::snapshot::{HEADER_LEN, OUTPOINT_LEN};
use ltr_chain::{
    BackgroundOutcome, BlockOutcome, ChainConfig, ChainError, Chainstate, SnapshotError,
};
use ltr_consensus::params::AssumeUtxo;
use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_consensus::{Params, params};
use ltr_crypto::hash::Sha256Writer;
use ltr_primitives::{Amount, Block, BlockHeader, Network, OutPoint, OutputLock, Transaction};

const NOW: u64 = 4_000_000_000;
/// Height of the snapshot's base.
const BASE: u32 = 150;
/// Height of the source chain's tip.
const TIP: u32 = 200;

fn p() -> &'static Params {
    params(Network::Regtest)
}

fn block_on(
    parent: &Block,
    height: u32,
    payee: &OutputLock,
    fees: u64,
    txs: Vec<Transaction>,
) -> Block {
    build_block(
        p(),
        &parent.header,
        height,
        parent.header.time + 1,
        payee,
        Amount::from_units(fees),
        txs,
    )
}

/// A chain of `len` blocks from genesis paying `miner`; from height 101 on, every block spends
/// the coinbase of height h-100 to two outputs with a fee, so the UTXO set changes in every way.
fn build_chain(miner: &TestKey, len: u32) -> Vec<Block> {
    let other = TestKey::new(9);
    let mut chain: Vec<Block> = Vec::new();
    let mut parent = p().genesis.clone();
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
                miner,
                &[cb.outputs[0].clone()],
                p().genesis_hash,
            );
            txs.push(tx);
            fees = 1_000;
        }
        let b = block_on(&parent, height, &miner.lock(), fees, txs);
        parent = b.clone();
        chain.push(b);
    }
    chain
}

/// `chain[h - 1]` is the block at height `h`.
fn at(chain: &[Block], height: u32) -> &Block {
    &chain[(height - 1) as usize]
}

fn headers(chain: &[Block]) -> Vec<BlockHeader> {
    chain.iter().map(|b| b.header).collect()
}

fn config(table: Option<Vec<AssumeUtxo>>, flush_every_blocks: u32) -> ChainConfig {
    ChainConfig {
        flush_every_blocks,
        assume_utxo: table,
        ..ChainConfig::default()
    }
}

/// The source node: the whole chain validated from genesis, with a dump at `BASE` and the
/// trusted entry for it.
struct Source {
    _dir: tempfile::TempDir,
    chain: Vec<Block>,
    file: PathBuf,
    entry: AssumeUtxo,
    /// `gettxoutsetinfo`'s hash at the tip.
    tip_hash: ltr_crypto::Hash256,
    tip_file: PathBuf,
}

fn source() -> Source {
    let dir = tempfile::tempdir().expect("tmp");
    let chain = build_chain(&TestKey::new(1), TIP);
    let mut cs =
        Chainstate::open(&dir.path().join("node"), p(), ChainConfig::default()).expect("open");
    for b in &chain[..BASE as usize] {
        cs.process_block(b, NOW).expect("accept");
    }
    let info = cs.utxo_set_info().expect("info");
    let file = dir.path().join("utxo-150.dat");
    let dump = cs.dump_utxo_set(&file).expect("dump");
    // The file's hash is gettxoutsetinfo's hash_serialized at that block.
    assert_eq!(dump.utxo_hash, info.hash);
    assert_eq!(dump.coin_count, info.txouts);
    assert_eq!((dump.base, dump.height), (info.best_block, BASE));
    let raw = std::fs::read(&file).expect("read");
    let (body, trailer) = raw.split_at(raw.len() - 32);
    let mut h = Sha256Writer::new();
    h.update(&body[HEADER_LEN..]);
    assert_eq!(h.finalize().as_bytes(), trailer);
    // Never overwritten.
    assert!(matches!(
        cs.dump_utxo_set(&file),
        Err(SnapshotError::Refused(_))
    ));
    for b in &chain[BASE as usize..] {
        cs.process_block(b, NOW).expect("accept");
    }
    let tip_hash = cs.utxo_set_info().expect("info").hash;
    let tip_file = dir.path().join("utxo-200.dat");
    cs.dump_utxo_set(&tip_file).expect("dump at tip");
    Source {
        entry: AssumeUtxo {
            height: BASE,
            block_hash: at(&chain, BASE).hash(),
            utxo_hash: dump.utxo_hash,
            coin_count: dump.coin_count,
        },
        _dir: dir,
        chain,
        file,
        tip_hash,
        tip_file,
    }
}

/// A fresh node trusting `table`, with every header of the source chain.
fn fresh(dir: &Path, table: Option<Vec<AssumeUtxo>>, src: &Source) -> Chainstate {
    let mut cs = Chainstate::open(dir, p(), config(table, 1)).expect("open");
    cs.process_headers(&headers(&src.chain), NOW)
        .expect("headers");
    cs
}

fn feed(cs: &mut Chainstate, blocks: &[Block], expect: BlockOutcome) {
    for b in blocks {
        assert_eq!(cs.process_block(b, NOW).expect("accept"), expect);
        let _ = cs.take_events();
    }
}

#[test]
fn dump_load_background_validation_and_switch() {
    // covers: [CHAIN-6]
    let src = source();
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = fresh(dir.path(), Some(vec![src.entry]), &src);
    assert!(!cs.has_pruned());

    let status = cs.load_snapshot(&src.file).expect("load");
    assert_eq!(status.base, src.entry.block_hash);
    assert_eq!((status.base_height, status.validated_height), (BASE, 0));
    // The snapshot chainstate is the active chain, at the base, with the source's UTXO set.
    assert_eq!(cs.tip().hash, src.entry.block_hash);
    let info = cs.utxo_set_info().expect("info");
    assert_eq!(
        (info.hash, info.txouts),
        (src.entry.utxo_hash, src.entry.coin_count)
    );
    // It cannot serve the blocks below the base ([P2P-25] tells peers so).
    assert!(cs.has_pruned());
    assert_eq!(cs.prune_height(), Some(BASE + 1));

    // Downloads: the blocks above the base first, then those background validation needs.
    let tip_hash = at(&src.chain, TIP).hash();
    let missing = cs.missing_blocks(&tip_hash, 1_024);
    assert_eq!(missing.len(), (TIP - BASE + BASE) as usize);
    assert_eq!(missing[0], at(&src.chain, BASE + 1).hash());
    assert_eq!(missing[(TIP - BASE) as usize], at(&src.chain, 1).hash());
    assert_eq!(cs.missing_blocks(&tip_hash, 3).len(), 3);

    // Blocks above the base connect on the snapshot chainstate.
    feed(&mut cs, &src.chain[BASE as usize..], BlockOutcome::NewTip);
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
    assert_eq!(
        cs.background_step(10).expect("step"),
        BackgroundOutcome::Waiting
    );

    // Blocks below it are stored, not connected; background validation connects them.
    feed(&mut cs, &src.chain[..100], BlockOutcome::Stored);
    assert_eq!(
        cs.background_step(30).expect("step"),
        BackgroundOutcome::Progress(30)
    );
    assert_eq!(
        cs.background_step(1_000).expect("step"),
        BackgroundOutcome::Progress(70)
    );
    assert_eq!(cs.snapshot().expect("loaded").validated_height, 100);
    assert_eq!(
        cs.background_step(1_000).expect("step"),
        BackgroundOutcome::Waiting
    );
    feed(
        &mut cs,
        &src.chain[100..BASE as usize],
        BlockOutcome::Stored,
    );
    assert_eq!(
        cs.background_step(1_000).expect("step"),
        BackgroundOutcome::Validated(src.entry.block_hash)
    );

    // One chainstate again: validated, every block stored, same UTXO set as the source.
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.validated_snapshot(), Some(src.entry.block_hash));
    assert!(!cs.has_pruned());
    assert_eq!(cs.prune_height(), None);
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
    assert_eq!(
        cs.background_step(10).expect("step"),
        BackgroundOutcome::Idle
    );
    for h in 1..=TIP {
        let hash = cs.block_hash(h).expect("active");
        assert!(cs.read_block(&hash).expect("read").is_some(), "block {h}");
        assert!(cs.read_undo(&hash).expect("read").is_some(), "undo {h}");
    }
    // The node's own dump at the tip is byte for byte the source's: the format is canonical.
    let again = dir.path().join("again.dat");
    cs.dump_utxo_set(&again).expect("dump");
    assert_eq!(
        std::fs::read(&again).expect("read"),
        std::fs::read(&src.tip_file).expect("read")
    );
    // A second load is refused: the chain is past the base.
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::Refused(_))
    ));

    // A restart finds the same single chainstate.
    drop(cs);
    let mut cs =
        Chainstate::open(dir.path(), p(), config(Some(vec![src.entry]), 1)).expect("reopen");
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.validated_snapshot(), Some(src.entry.block_hash));
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
}

#[test]
fn below_base_blocks_stay_wanted_after_the_snapshot_chain_catches_up() {
    // covers: [CHAIN-6]
    let src = source();
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = fresh(dir.path(), Some(vec![src.entry]), &src);
    assert_eq!(
        cs.background_blocks_wanted(10),
        Vec::new(),
        "no snapshot yet"
    );
    cs.load_snapshot(&src.file).expect("load");

    // The snapshot chainstate reaches the peers' best block: no peer has more work than the tip,
    // so a downloader that only follows better chains would ask for nothing more.
    feed(&mut cs, &src.chain[BASE as usize..], BlockOutcome::NewTip);
    let tip = at(&src.chain, TIP).hash();
    assert_eq!(cs.tip().hash, tip);
    assert!(cs.best_header().chainwork <= cs.tip().chainwork);

    // The blocks background validation needs are still listed, lowest first, without a target.
    let wanted = cs.background_blocks_wanted(1_024);
    let below: Vec<_> = (1..=BASE).map(|h| at(&src.chain, h).hash()).collect();
    assert_eq!(wanted, below);
    assert_eq!(cs.background_blocks_wanted(16), below[..16].to_vec());

    // Downloading only those, in batches of 16, finishes background validation.
    let mut rounds = 0;
    loop {
        let batch = cs.background_blocks_wanted(16);
        if batch.is_empty() {
            break;
        }
        for h in &batch {
            let b = src.chain.iter().find(|b| b.hash() == *h).expect("known");
            assert_eq!(
                cs.process_block(b, NOW).expect("accept"),
                BlockOutcome::Stored
            );
        }
        let _ = cs.take_events();
        rounds += 1;
        assert!(rounds <= BASE, "no progress");
    }
    assert_eq!(
        cs.background_step(1_000).expect("step"),
        BackgroundOutcome::Validated(src.entry.block_hash)
    );
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.background_blocks_wanted(10), Vec::new());
}

/// `bytes` with the coin records rewritten by `f`, the trailer recomputed or not.
fn rewrite(
    bytes: &[u8],
    f: impl FnOnce(&mut Vec<(Vec<u8>, Vec<u8>)>),
    fix_trailer: bool,
) -> (Vec<u8>, ltr_crypto::Hash256, u64) {
    let mut records = Vec::new();
    let mut at = HEADER_LEN;
    let end = bytes.len() - 32;
    while at < end {
        let key = bytes[at..at + OUTPOINT_LEN].to_vec();
        at += OUTPOINT_LEN;
        let len = 15 + bytes[at + 14] as usize;
        records.push((key, bytes[at..at + len].to_vec()));
        at += len;
    }
    f(&mut records);
    let mut out = bytes[..HEADER_LEN].to_vec();
    let count = records.len() as u64;
    out[HEADER_LEN - 8..].copy_from_slice(&count.to_le_bytes());
    let mut h = Sha256Writer::new();
    for (k, v) in &records {
        out.extend_from_slice(k);
        out.extend_from_slice(v);
        h.update(k);
        h.update(v);
    }
    let hash = h.finalize();
    if fix_trailer {
        out.extend_from_slice(hash.as_bytes());
    } else {
        out.extend_from_slice(&bytes[end..]);
    }
    (out, hash, count)
}

#[test]
fn a_tampered_or_damaged_file_is_refused_and_changes_nothing() {
    // covers: [CHAIN-6]
    let src = source();
    let good = std::fs::read(&src.file).expect("read");
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = fresh(&dir.path().join("node"), Some(vec![src.entry]), &src);
    let tip = cs.tip().hash;

    let one_more_unit = |r: &mut Vec<(Vec<u8>, Vec<u8>)>| {
        let v = &mut r[3].1;
        v[5] = v[5].wrapping_add(1); // the value's lowest byte
    };
    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        // A coin's value changed, trailer recomputed: only the trusted hash catches it.
        ("value", rewrite(&good, one_more_unit, true).0),
        // The same with the old trailer: the trailer catches it.
        ("trailer", rewrite(&good, one_more_unit, false).0),
        // Two coins swapped: not canonical.
        ("order", rewrite(&good, |r| r.swap(1, 2), true).0),
        // A coin left out, header and trailer fixed: count mismatch with the table.
        (
            "missing",
            rewrite(
                &good,
                |r| {
                    r.remove(0);
                },
                true,
            )
            .0,
        ),
        ("truncated", good[..good.len() - 40].to_vec()),
        ("extra", [good.as_slice(), &[0]].concat()),
        ("header", good[..HEADER_LEN - 1].to_vec()),
    ];
    let mut magic = good.clone();
    magic[0] ^= 1;
    cases.push(("magic", magic));
    let mut version = good.clone();
    version[8] = 2;
    cases.push(("version", version));
    for (name, bytes) in cases {
        let path = dir.path().join(format!("{name}.dat"));
        std::fs::write(&path, &bytes).expect("write");
        let err = cs.load_snapshot(&path).expect_err(name);
        assert!(
            matches!(
                err,
                SnapshotError::HashMismatch { .. }
                    | SnapshotError::Malformed(_)
                    | SnapshotError::Untrusted(..)
            ),
            "{name}: {err}"
        );
        assert_eq!(cs.snapshot(), None, "{name}");
        assert_eq!(cs.tip().hash, tip, "{name}");
    }
    // Nothing was left half loaded, now or after a restart; the good file still loads.
    drop(cs);
    let mut cs = Chainstate::open(
        &dir.path().join("node"),
        p(),
        config(Some(vec![src.entry]), 1),
    )
    .expect("reopen");
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.height(), 0);
    cs.load_snapshot(&src.file).expect("load");
    assert_eq!(cs.tip().hash, src.entry.block_hash);
}

#[test]
fn a_snapshot_not_in_the_table_or_at_the_wrong_moment_is_refused() {
    // covers: [CHAIN-6]
    let src = source();
    let dir = tempfile::tempdir().expect("tmp");
    // Regtest's own table is empty, as are main's and devnet's.
    let mut cs = fresh(&dir.path().join("a"), None, &src);
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::Untrusted(h, BASE)) if h == src.entry.block_hash
    ));
    // A table entry with another hash, height or count does not cover the file either.
    let wrong_hash = AssumeUtxo {
        utxo_hash: ltr_crypto::Hash256::from_bytes([7; 32]),
        ..src.entry
    };
    let mut cs = fresh(&dir.path().join("b"), Some(vec![wrong_hash]), &src);
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::HashMismatch { .. })
    ));
    let wrong_count = AssumeUtxo {
        coin_count: src.entry.coin_count + 1,
        ..src.entry
    };
    let mut cs = fresh(&dir.path().join("c"), Some(vec![wrong_count]), &src);
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::Untrusted(..))
    ));
    assert_eq!(cs.snapshot(), None);

    // Another network's file.
    let mut other = std::fs::read(&src.file).expect("read");
    other[10..14].copy_from_slice(&Network::Main.magic());
    let path = dir.path().join("main.dat");
    std::fs::write(&path, other).expect("write");
    let mut cs = fresh(&dir.path().join("d"), Some(vec![src.entry]), &src);
    assert!(matches!(
        cs.load_snapshot(&path),
        Err(SnapshotError::WrongNetwork)
    ));

    // The base's header must be known first.
    let mut cs = Chainstate::open(&dir.path().join("e"), p(), config(Some(vec![src.entry]), 1))
        .expect("open");
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::Refused(_))
    ));
    // A node already at or past the base gains nothing from it.
    feed(&mut cs, &src.chain[..BASE as usize], BlockOutcome::NewTip);
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::Refused(_))
    ));
    // Loading twice.
    let mut cs = fresh(&dir.path().join("f"), Some(vec![src.entry]), &src);
    cs.load_snapshot(&src.file).expect("load");
    assert!(matches!(
        cs.load_snapshot(&src.file),
        Err(SnapshotError::Refused(_))
    ));
}

#[test]
fn a_wrong_trusted_hash_is_caught_by_background_validation() {
    // covers: [CHAIN-6]
    // The table trusts a UTXO set in which one coin is worth one unit more than the chain says:
    // the file matches the table, so it loads, and only background validation can tell.
    let src = source();
    let base_coinbase = OutPoint::new(at(&src.chain, BASE).txs[0].txid(), 0);
    let key = {
        use ltr_primitives::encode::Encode;
        base_coinbase.encode()
    };
    let (bytes, hash, count) = rewrite(
        &std::fs::read(&src.file).expect("read"),
        |r| {
            let v = &mut r.iter_mut().find(|(k, _)| *k == key).expect("coin").1;
            v[5] = v[5].wrapping_add(1);
        },
        true,
    );
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("lie.dat");
    std::fs::write(&path, bytes).expect("write");
    let lie = AssumeUtxo {
        utxo_hash: hash,
        coin_count: count,
        ..src.entry
    };
    let node = dir.path().join("node");
    let mut cs = fresh(&node, Some(vec![lie]), &src);
    cs.load_snapshot(&path).expect("matches the (wrong) table");
    feed(&mut cs, &src.chain[BASE as usize..], BlockOutcome::NewTip);
    assert_ne!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
    feed(&mut cs, &src.chain[..BASE as usize], BlockOutcome::Stored);
    let BackgroundOutcome::Rejected(msg) = cs.background_step(u32::MAX).expect("step") else {
        panic!("expected the snapshot to be rejected");
    };
    assert!(msg.contains("FAILED background validation"), "{msg}");

    // The validated chainstate is the only one, and it has reconnected the blocks above the
    // old base with the right coins.
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.validated_snapshot(), None);
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
    // That snapshot is refused from now on, also after a restart.
    assert!(matches!(
        cs.load_snapshot(&path),
        Err(SnapshotError::Rejected(_))
    ));
    drop(cs);
    let mut cs = Chainstate::open(&node, p(), config(Some(vec![lie]), 1)).expect("reopen");
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
    assert!(matches!(
        cs.load_snapshot(&path),
        Err(SnapshotError::Rejected(_))
    ));
}

#[test]
fn a_rejected_snapshot_leaves_no_block_marked_failed_for_a_coin_it_lacked() {
    // covers: [CHAIN-6]
    // The table trusts a UTXO set without the coin the block above the base spends: that valid
    // block fails against the snapshot set, and only background validation shows the set was
    // wrong. After the rejection, the validated chainstate must connect it.
    let src = source();
    let spent = OutPoint::new(at(&src.chain, BASE + 1 - 100).txs[0].txid(), 0);
    let key = {
        use ltr_primitives::encode::Encode;
        spent.encode()
    };
    let (bytes, hash, count) = rewrite(
        &std::fs::read(&src.file).expect("read"),
        |r| {
            let before = r.len();
            r.retain(|(k, _)| *k != key);
            assert_eq!(r.len(), before - 1, "the coin was in the set");
        },
        true,
    );
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("short.dat");
    std::fs::write(&path, bytes).expect("write");
    let lie = AssumeUtxo {
        utxo_hash: hash,
        coin_count: count,
        ..src.entry
    };
    let mut cs = fresh(&dir.path().join("node"), Some(vec![lie]), &src);
    cs.load_snapshot(&path).expect("matches the (wrong) table");
    for b in &src.chain[BASE as usize..] {
        let _ = cs.process_block(b, NOW);
        let _ = cs.take_events();
    }
    assert_eq!(
        cs.height(),
        BASE,
        "the next block spends a coin the snapshot set lacks"
    );
    // The blocks below the base, for background validation (the base itself is the tip here).
    feed(
        &mut cs,
        &src.chain[..BASE as usize - 1],
        BlockOutcome::Stored,
    );
    cs.process_block(at(&src.chain, BASE), NOW)
        .expect("the base");
    let BackgroundOutcome::Rejected(_) = cs.background_step(u32::MAX).expect("step") else {
        panic!("expected the snapshot to be rejected");
    };
    assert_eq!(cs.snapshot(), None);
    assert_eq!(
        cs.height(),
        BASE + 1,
        "the block judged against the wrong set is connected"
    );
    // The blocks above it were refused as children of a failed block and not kept: peers offer
    // them again, and none is refused for the old mark.
    for b in &src.chain[BASE as usize + 1..] {
        let _ = cs.process_block(b, NOW);
        let _ = cs.take_events();
    }
    assert_eq!(
        cs.height(),
        TIP,
        "the blocks above the old base are connected"
    );
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
}

#[test]
fn a_restart_in_every_phase_recovers() {
    // covers: [CHAIN-6]
    let src = source();
    let dir = tempfile::tempdir().expect("tmp");
    let node = dir.path().join("node");
    let table = Some(vec![src.entry]);
    // Flushing rarely, so restarts lose unflushed work and must redo it.
    let open = || Chainstate::open(&node, p(), config(table.clone(), 1_000)).expect("open");

    // A load that crashed after staging coins, before activating them: the coins are removed.
    {
        let mut cs = open();
        cs.process_headers(&headers(&src.chain), NOW)
            .expect("headers");
    }
    {
        let db = ltr_storage::ChainDb::open(&node.join("chain.redb")).expect("db");
        db.stage_snapshot_coins(&[(vec![1; 36], vec![2; 20])])
            .expect("stage");
        assert_eq!(
            db.coin_count_in(ltr_storage::Coins::Snapshot)
                .expect("count"),
            1
        );
    }
    {
        let cs = open();
        assert_eq!(cs.snapshot(), None);
        assert_eq!(cs.height(), 0);
    }
    {
        let db = ltr_storage::ChainDb::open(&node.join("chain.redb")).expect("db");
        assert_eq!(
            db.coin_count_in(ltr_storage::Coins::Snapshot)
                .expect("count"),
            0
        );
    }

    // Loaded, nothing else yet.
    {
        let mut cs = open();
        cs.load_snapshot(&src.file).expect("load");
    }
    let mut cs = open();
    assert_eq!(cs.snapshot().expect("loaded").validated_height, 0);
    assert_eq!(cs.tip().hash, src.entry.block_hash);

    // Blocks above the base connected but not flushed: reconnected from the stored blocks.
    feed(&mut cs, &src.chain[BASE as usize..], BlockOutcome::NewTip);
    drop(cs);
    let mut cs = open();
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);

    // Background validation half way, unflushed: it resumes from the last flush.
    feed(&mut cs, &src.chain[..BASE as usize], BlockOutcome::Stored);
    assert_eq!(
        cs.background_step(60).expect("step"),
        BackgroundOutcome::Progress(60)
    );
    drop(cs);
    let mut cs = open();
    assert_eq!(cs.snapshot().expect("loaded").validated_height, 0);
    assert_eq!(
        cs.background_step(60).expect("step"),
        BackgroundOutcome::Progress(60)
    );
    cs.flush().expect("flush");
    drop(cs);
    let mut cs = open();
    assert_eq!(cs.snapshot().expect("loaded").validated_height, 60);

    // At the base, flushed, before the comparison: the next step compares and switches.
    assert_eq!(
        cs.background_step(BASE - 60).expect("step"),
        BackgroundOutcome::Progress(BASE - 60)
    );
    cs.flush().expect("flush");
    drop(cs);
    let mut cs = open();
    assert_eq!(cs.snapshot().expect("loaded").validated_height, BASE);
    assert_eq!(
        cs.background_step(0).expect("step"),
        BackgroundOutcome::Validated(src.entry.block_hash)
    );
    drop(cs);
    let mut cs = open();
    assert_eq!(cs.snapshot(), None);
    assert_eq!(cs.height(), TIP);
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
}

#[test]
fn a_reorg_above_the_base_works_and_one_below_it_is_refused() {
    // covers: [CHAIN-6]
    let src = source();
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = fresh(dir.path(), Some(vec![src.entry]), &src);
    cs.load_snapshot(&src.file).expect("load");
    feed(&mut cs, &src.chain[BASE as usize..], BlockOutcome::NewTip);

    // A heavier branch from height BASE + 5 replaces the tip, as on any node.
    let other = TestKey::new(2);
    let mut branch: Vec<Block> = Vec::new();
    for h in BASE + 6..=TIP + 2 {
        let parent = branch.last().unwrap_or_else(|| at(&src.chain, BASE + 5));
        branch.push(block_on(parent, h, &other.lock(), 0, vec![]));
    }
    for b in &branch {
        let _ = cs.process_block(b, NOW).expect("accept");
    }
    assert_eq!(cs.tip().hash, branch.last().expect("tip").hash());
    // The same chain replayed on a node validating from genesis has the same UTXO set.
    let mut replay =
        Chainstate::open(&dir.path().join("replay"), p(), ChainConfig::default()).expect("open");
    feed(
        &mut replay,
        &src.chain[..(BASE + 5) as usize],
        BlockOutcome::NewTip,
    );
    feed(&mut replay, &branch, BlockOutcome::NewTip);
    assert_eq!(
        cs.utxo_set_info().expect("info").hash,
        replay.utxo_set_info().expect("info").hash
    );

    // A heavier branch forking below the base would need blocks the snapshot chainstate never
    // connected: refused, and the chain stays.
    let tip = cs.tip().hash;
    let mut deep: Vec<Block> = Vec::new();
    for h in BASE - 4..=TIP + 10 {
        let parent = deep.last().unwrap_or_else(|| at(&src.chain, BASE - 5));
        deep.push(block_on(parent, h, &other.lock(), 0, vec![]));
    }
    // The fork's own ancestors below the base must be stored before it can be a candidate.
    feed(
        &mut cs,
        &src.chain[..(BASE - 5) as usize],
        BlockOutcome::Stored,
    );
    let mut refused = None;
    for b in &deep {
        match cs.process_block(b, NOW) {
            Ok(_) => {}
            Err(ChainError::Pruned(h)) => refused = Some(h),
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(refused, Some(src.entry.block_hash));
    assert_eq!(cs.tip().hash, tip);
    // invalidateblock at or below the base is refused too.
    for h in [BASE, BASE - 10] {
        let hash = at(&src.chain, h).hash();
        assert!(matches!(
            cs.invalidate_block(hash),
            Err(ChainError::Pruned(b)) if b == src.entry.block_hash
        ));
    }
    assert_eq!(cs.tip().hash, tip);
}

#[test]
fn pruning_keeps_the_blocks_background_validation_needs() {
    // covers: [CHAIN-6]
    let src = source();
    let dir = tempfile::tempdir().expect("tmp");
    let config = ChainConfig {
        flush_every_blocks: 1,
        max_file_size: 1024,
        prune_target: 6 * 1024,
        prune_keep: 10,
        assume_utxo: Some(vec![src.entry]),
        ..ChainConfig::default()
    };
    let mut cs = Chainstate::open(dir.path(), p(), config).expect("open");
    cs.process_headers(&headers(&src.chain), NOW)
        .expect("headers");
    cs.load_snapshot(&src.file).expect("load");
    feed(&mut cs, &src.chain[BASE as usize..], BlockOutcome::NewTip);
    // Blocks below the base arrive in two halves; pruning runs at every flush in between.
    feed(&mut cs, &src.chain[..75], BlockOutcome::Stored);
    cs.flush().expect("flush");
    assert!(
        !cs.background_step(1_000)
            .expect("step")
            .eq(&BackgroundOutcome::Waiting)
    );
    feed(&mut cs, &src.chain[75..BASE as usize], BlockOutcome::Stored);
    cs.flush().expect("flush");
    assert_eq!(
        cs.background_step(u32::MAX).expect("step"),
        BackgroundOutcome::Validated(src.entry.block_hash)
    );
    assert_eq!(cs.utxo_set_info().expect("info").hash, src.tip_hash);
    // Once validated, the old blocks are pruned like on any pruning node.
    cs.flush().expect("flush");
    assert!(cs.prune_height().is_some_and(|h| h > 1));
}
