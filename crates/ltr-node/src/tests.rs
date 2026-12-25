#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_primitives::{OutPoint, TxOut};

mod savings_height;

fn open(dir: &Path) -> Node {
    Node::open(NodeConfig::new(dir, Network::Regtest)).expect("open")
}

/// Something that happens to the node between two holds of its lock.
type Race = Box<dyn FnOnce(&Node)>;

thread_local! {
    /// Runs once in the next [`Node::submit_tx`] of this thread, after the signatures were verified
    /// and before the transaction is accepted.
    pub(super) static BEFORE_ACCEPT: std::cell::RefCell<Option<Race>> =
        const { std::cell::RefCell::new(None) };
    /// The OS error the next [`read_changed_block`] of this thread fails with, once.
    pub(super) static READ_FAILS_WITH: std::cell::Cell<Option<i32>> =
        const { std::cell::Cell::new(None) };
}

fn pay(node: &Node, key: &TestKey, prev: (OutPoint, TxOut), fee: u64) -> Transaction {
    let value = prev.1.value.units();
    let mut tx = spend(&[prev.0], vec![key.out(value - fee)]);
    sign_p2pqh(&mut tx, 0, key, &[prev.1], node.params().genesis_hash);
    tx
}

fn pay_to(
    node: &Node,
    key: &TestKey,
    to: &TestKey,
    prev: (OutPoint, TxOut),
    fee: u64,
) -> Transaction {
    let value = prev.1.value.units();
    let mut tx = spend(&[prev.0], vec![to.out(value - fee)]);
    sign_p2pqh(&mut tx, 0, key, &[prev.1], node.params().genesis_hash);
    tx
}

fn coinbase_out(node: &Node, height: u32) -> (OutPoint, TxOut) {
    let st = node.state();
    let hash = st.chain.block_hash(height).expect("height");
    let block = st.chain.read_block(&hash).expect("read").expect("block");
    let cb = &block.txs[0];
    (OutPoint::new(cb.txid(), 0), cb.outputs[0].clone())
}

#[test]
fn generate_spend_mine_restart_reorg() {
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    let mut events = node.subscribe();
    let hashes = node
        .generate(101, &key.lock(), 1_000_000)
        .expect("generate");
    assert_eq!(hashes.len(), 101);
    assert_eq!(node.state().chain.height(), 101);
    assert_eq!(
        events.try_recv().expect("event"),
        NodeEvent::BlockConnected {
            hash: hashes[0],
            height: 1
        }
    );

    // Spend the first coinbase; the template carries it with its fee.
    let tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    node.submit_tx(tx.clone()).expect("accept");
    let t = mining::template(&node.state(), now());
    assert_eq!(t.txs.len(), 1);
    assert_eq!(t.fees.units(), 10_000);

    // A second transaction stays in the mempool across a restart.
    let pending = pay(&node, &key, coinbase_out(&node, 2), 10_000);
    node.generate(1, &key.lock(), 1_000_000).expect("mine tx");
    assert!(
        node.state().mempool.is_empty(),
        "mined transaction left the mempool"
    );
    node.submit_tx(pending.clone()).expect("pending");
    node.shutdown().expect("shutdown");
    drop(node);

    let node = open(dir.path());
    assert_eq!(node.state().chain.height(), 102);
    assert!(
        node.state().mempool.get(&pending.txid()).is_some(),
        "mempool survived restart"
    );

    // Reorg the block holding `tx` away: it returns to the mempool.
    let block_102 = node.state().chain.block_hash(102).expect("102");
    node.invalidate_block(block_102).expect("invalidate");
    assert_eq!(node.state().chain.height(), 101);
    assert!(
        node.state().mempool.get(&tx.txid()).is_some(),
        "re-admitted after reorg"
    );
    assert!(node.state().mempool.get(&pending.txid()).is_some());
}

#[test]
fn a_transaction_verified_in_the_mempool_is_not_verified_again_in_its_block() {
    // covers: [POL-10]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    node.generate(101, &key.lock(), 1_000_000)
        .expect("generate");
    let tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    node.submit_tx(tx.clone()).expect("accept");
    assert_eq!(node.state().chain.sig_cache().len(), 1);
    node.generate(1, &key.lock(), 1_000_000).expect("mine");
    let st = node.state();
    assert_eq!(st.chain.height(), 102);
    assert_eq!(
        st.chain.sig_cache().hits(),
        1,
        "the block used the mempool's verification"
    );
    assert!(st.chain.sig_cache().is_empty(), "and the entry was dropped");
    // A transaction the mempool never saw is verified in full (no entry to hit).
    drop(st);
    let other = pay(&node, &key, coinbase_out(&node, 2), 10_000);
    let tip = node.state().chain.tip().header;
    let b = ltr_consensus::testkit::build_block(
        node.params(),
        &tip,
        103,
        tip.time + 1,
        &key.lock(),
        ltr_primitives::Amount::from_units(10_000),
        vec![other],
    );
    node.submit_block(&b).expect("unseen block connects");
    assert_eq!(node.state().chain.height(), 103);
    assert_eq!(node.state().chain.sig_cache().hits(), 1);
}

#[test]
fn data_directory_is_exclusive() {
    let dir = tempfile::tempdir().expect("tmp");
    let _first = open(dir.path());
    match Node::open(NodeConfig::new(dir.path(), Network::Regtest)) {
        Err(NodeError::Locked(_)) => {}
        other => panic!("expected Locked, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn shutdown_wakes_long_polls() {
    let dir = tempfile::tempdir().unwrap();
    let node = Arc::new(open(dir.path()));
    let seen = node.change_count();
    let n = Arc::clone(&node);
    let start = Instant::now();
    let waiter = std::thread::spawn(move || {
        n.wait_for_change(seen, Duration::from_secs(5), Duration::from_secs(60));
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(!waiter.is_finished(), "nothing changed yet");
    node.begin_shutdown();
    waiter.join().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    // Later long-polls do not wait at all.
    let again = Instant::now();
    node.wait_for_change(seen, Duration::from_secs(5), Duration::from_secs(60));
    assert!(again.elapsed() < Duration::from_secs(1));
}

fn open_indexed(dir: &Path) -> Node {
    let mut c = NodeConfig::new(dir, Network::Regtest);
    c.txindex = true;
    Node::open(c).expect("open")
}

fn sync_index(node: &Node) {
    let index = node.txindex().expect("index");
    for _ in 0..10_000 {
        if index.sync_step(node).expect("sync") {
            return;
        }
    }
    panic!("txindex never caught up");
}

#[test]
fn txindex_follows_the_chain_through_reorgs_and_restarts() {
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open_indexed(dir.path());
    // 250 blocks: more than one commit batch.
    node.generate(250, &key.lock(), 1_000_000)
        .expect("generate");
    let tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    node.submit_tx(tx.clone()).expect("accept");
    let b251 = node.generate(1, &key.lock(), 1_000_000).expect("mine")[0];
    sync_index(&node);
    let index = node.txindex().expect("index");
    assert_eq!(index.lookup(&tx.txid()).unwrap(), Some(b251));
    let (cb100, _) = coinbase_out(&node, 100);
    assert_eq!(
        index.lookup(&cb100.txid).unwrap(),
        node.state().chain.block_hash(100)
    );
    let (cb0, _) = coinbase_out(&node, 0);
    assert_eq!(
        index.lookup(&cb0.txid).unwrap(),
        node.state().chain.block_hash(0),
        "genesis too"
    );
    assert_eq!(index.info(&node).best_height, Some(251));
    assert!(index.info(&node).synced);
    assert_eq!(index.lookup(&Txid::ZERO).unwrap(), None);

    // Reorganisation: 251 and 250 leave; their transactions leave the index.
    let b250 = node.state().chain.block_hash(250).unwrap();
    let (cb250, _) = coinbase_out(&node, 250);
    node.invalidate_block(b250).expect("invalidate");
    assert!(!index.info(&node).synced);
    sync_index(&node);
    assert_eq!(
        index.lookup(&tx.txid()).unwrap(),
        None,
        "back in the mempool, not in a block"
    );
    assert_eq!(index.lookup(&cb250.txid).unwrap(), None);
    assert_eq!(index.info(&node).best_height, Some(249));
    // The payment confirms again in a block of the new branch.
    let new = node.generate(3, &key.lock(), 1_000_000).expect("mine");
    sync_index(&node);
    assert_eq!(index.lookup(&tx.txid()).unwrap(), Some(new[0]));
    assert_eq!(index.info(&node).best_height, Some(252));

    // Restart: it continues from its marker; a reorganisation while it was closed is undone.
    node.shutdown().expect("shutdown");
    drop(node);
    let plain = open(dir.path());
    assert!(plain.txindex().is_none(), "no index unless asked");
    plain.invalidate_block(new[1]).expect("invalidate");
    // Another key: a coinbase at the same height to the same key would have the same txid.
    plain
        .generate(2, &TestKey::new(2).lock(), 1_000_000)
        .expect("mine");
    plain.shutdown().expect("shutdown");
    drop(plain);
    let node = open_indexed(dir.path());
    sync_index(&node);
    let index = node.txindex().expect("index");
    let st_tip = node.state().chain.tip().hash;
    let (cb_tip, _) = coinbase_out(&node, 252);
    assert_eq!(index.lookup(&cb_tip.txid).unwrap(), Some(st_tip));
    assert_eq!(
        index.lookup(&tx.txid()).unwrap(),
        Some(new[0]),
        "still in the block that stayed"
    );
    let gone = {
        let st = node.state();
        let b = st.chain.read_block(&new[2]).unwrap().unwrap();
        b.txs[0].txid()
    };
    assert_eq!(
        index.lookup(&gone).unwrap(),
        None,
        "the block that left while closed is removed"
    );
}

#[test]
fn the_fee_estimate_comes_from_history_and_survives_a_restart() {
    // covers: [POL-12]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    node.generate(115, &key.lock(), 1_000_000)
        .expect("generate");
    assert_eq!(node.estimate_fee(1).1, "mempool", "no history yet");
    // Each block mines one transaction paying 20 units/vB that waited one block.
    for h in 1..=12 {
        let probe = pay(&node, &key, coinbase_out(&node, h), 0);
        let tx = pay(&node, &key, coinbase_out(&node, h), probe.vsize() * 20);
        node.submit_tx(tx).expect("accept");
        node.generate(1, &key.lock(), 1_000_000).expect("mine");
    }
    let (rate, source) = node.estimate_fee(1);
    assert_eq!(source, "history");
    assert!((20..=25).contains(&rate), "{rate}");
    node.shutdown().expect("shutdown");
    drop(node);

    let node = open(dir.path());
    assert_eq!(
        node.estimate_fee(1),
        (rate, "history"),
        "the history was saved"
    );
}

#[test]
fn prune_settings_are_checked() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let mut c = NodeConfig::new(dir.path(), Network::Main);
    c.set_prune_mib(3_071);
    let err = c.check().expect_err("below the minimum").to_string();
    assert!(err.contains("3072 MiB"), "{err}");
    c.set_prune_mib(3_072);
    assert_eq!(c.chain.prune_target, MIN_PRUNE_TARGET);
    c.check().expect("the minimum");
    c.network = Network::Devnet;
    c.set_prune_mib(1);
    assert!(c.check().is_err());
    c.network = Network::Regtest;
    c.check().expect("any size on regtest");
    for (txindex, blockfilterindex, flag) in [
        (true, false, "--txindex"),
        (false, true, "--blockfilterindex"),
    ] {
        let mut c = NodeConfig::new(dir.path(), Network::Regtest);
        c.set_prune_mib(10);
        (c.txindex, c.blockfilterindex) = (txindex, blockfilterindex);
        let err = Node::open(c).err().expect("refused").to_string();
        assert!(err.contains(flag) && err.contains("--prune"), "{err}");
    }
    let mut c = NodeConfig::new(dir.path(), Network::Regtest);
    c.txindex = true;
    c.check().expect("no pruning");
}

fn pruned_config(dir: &Path) -> NodeConfig {
    let mut c = NodeConfig::new(dir, Network::Regtest);
    c.chain = ChainConfig {
        max_file_size: 1024,
        prune_target: 6 * 1024,
        prune_keep: 10,
        ..ChainConfig::default()
    };
    c
}

#[test]
fn a_pruned_node_reports_every_block_and_stops_on_a_chain_it_cannot_follow() {
    // covers: [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = Node::open(pruned_config(dir.path())).expect("open");
    let mut events = node.subscribe();
    let hashes = node
        .generate(120, &key.lock(), 1_000_000)
        .expect("generate");
    // Every connected block was read for the mempool update, although its file may be gone now.
    for (i, h) in hashes.iter().enumerate() {
        assert_eq!(
            events.try_recv().expect("event"),
            NodeEvent::BlockConnected {
                hash: *h,
                height: u32::try_from(i).unwrap() + 1
            }
        );
    }
    let first = node.state().chain.prune_height().expect("pruned");
    assert!(first > 6);
    drop(node);

    // The indexes need every block: refused on this data directory, even with pruning off.
    let mut c = NodeConfig::new(dir.path(), Network::Regtest);
    c.txindex = true;
    let err = Node::open(c).err().expect("refused");
    assert!(matches!(err, NodeError::Config(_)), "{err}");
    assert!(err.to_string().contains("was pruned"), "{err}");
    let node = Node::open(pruned_config(dir.path())).expect("reopen");

    // `invalidateblock` below the pruned height is refused and the node goes on.
    let err = node.invalidate_block(hashes[0]).expect_err("refused");
    assert!(matches!(err, ChainError::Pruned(_)));
    assert!(node.fatal_error().is_none() && !node.is_stopping());

    // A branch from height 5 that overtakes the chain: refused, and the node stops.
    let (p, tip) = (node.params(), node.state().chain.tip().hash);
    let mut parent = node.state().chain.entry(&hashes[4]).expect("entry").header;
    let mut last: Result<BlockOutcome, ChainError> = Ok(BlockOutcome::Stored);
    for height in 6..=121 {
        let b = ltr_consensus::testkit::build_block(
            p,
            &parent,
            height,
            parent.time + 1,
            &TestKey::new(2).lock(),
            ltr_primitives::Amount::ZERO,
            vec![],
        );
        parent = b.header;
        last = node.submit_block(&b);
        if height < 121 {
            assert!(
                matches!(last, Ok(BlockOutcome::Stored)),
                "height {height}: {last:?}"
            );
        }
    }
    assert!(matches!(last, Err(ChainError::Pruned(_))), "{last:?}");
    assert_eq!(node.state().chain.tip().hash, tip);
    let msg = node.fatal_error().expect("fatal");
    assert!(
        msg.contains("pruned") && msg.contains("shutting down"),
        "{msg}"
    );
    assert!(node.is_stopping());
    drop(node);

    // The data directory keeps saying so at the next start.
    let err = Node::open(pruned_config(dir.path()))
        .err()
        .expect("refused");
    assert!(
        matches!(err, NodeError::Chain(ChainError::Pruned(_))),
        "{err}"
    );
}

#[test]
fn a_reindex_is_refused_with_prune_and_on_a_pruned_data_directory() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let node = Node::open(pruned_config(dir.path())).expect("open");
    node.generate(120, &TestKey::new(1).lock(), 1_000_000)
        .expect("generate");
    assert!(node.state().chain.has_pruned());
    let tip = node.state().chain.tip().hash;
    node.shutdown().expect("shutdown");
    drop(node);
    let db = fs::read(dir.path().join("regtest/chain.redb")).expect("db");

    // With --prune: refused before anything is read or written, saying what to do instead.
    let mut c = pruned_config(dir.path());
    c.reindex = true;
    let err = Node::open(c).err().expect("refused");
    assert!(
        matches!(err, NodeError::Reindex(ltr_chain::ReindexError::Refused(_))),
        "{err}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("--prune") && msg.contains("sync from peers"),
        "{msg}"
    );

    // Without --prune: the block files show the pruning (blk00000.dat is gone).
    let mut c = NodeConfig::new(dir.path(), Network::Regtest);
    c.reindex = true;
    let msg = Node::open(c).err().expect("refused").to_string();
    assert!(msg.contains("lacks blk00000.dat"), "{msg}");
    assert!(msg.contains("sync from peers"), "{msg}");

    // Nothing changed: no rebuild left behind, the same database, the same chain.
    assert!(!dir.path().join("regtest/reindex").exists());
    assert_eq!(
        fs::read(dir.path().join("regtest/chain.redb")).expect("db"),
        db
    );
    let node = Node::open(pruned_config(dir.path())).expect("reopen");
    assert_eq!(node.state().chain.tip().hash, tip);
}

/// A node of `n` generated blocks, its UTXO set dumped at `base` ([CHAIN-6]); returns the
/// blocks, the file and the trusted entry for it.
fn snapshot_source(
    dir: &Path,
    n: u32,
    base: u32,
) -> (Vec<Block>, PathBuf, ltr_consensus::params::AssumeUtxo) {
    let node = open(&dir.join("source"));
    let key = TestKey::new(1);
    node.generate(base, &key.lock(), 1_000_000)
        .expect("generate");
    let file = dir.join("utxo.dat");
    let dump = node.dump_tx_out_set(&file).expect("dump");
    assert_eq!(
        dump.utxo_hash,
        node.state().chain.utxo_set_info().expect("info").hash
    );
    // Spends above the base, so the snapshot chainstate has real work to do.
    let tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    node.submit_tx(tx).expect("accept");
    node.generate(n - base, &key.lock(), 1_000_000)
        .expect("generate");
    let st = node.state();
    let blocks = (1..=n)
        .map(|h| {
            let hash = st.chain.block_hash(h).expect("height");
            st.chain.read_block(&hash).expect("read").expect("block")
        })
        .collect();
    let entry = ltr_consensus::params::AssumeUtxo {
        height: base,
        block_hash: dump.base,
        utxo_hash: dump.utxo_hash,
        coin_count: dump.coin_count,
    };
    (blocks, file, entry)
}

fn snapshot_config(dir: &Path, entry: ltr_consensus::params::AssumeUtxo) -> NodeConfig {
    let mut c = NodeConfig::new(dir, Network::Regtest);
    c.chain.assume_utxo = Some(vec![entry]);
    c
}

#[test]
fn a_node_runs_on_a_snapshot_and_switches_after_background_validation() {
    // covers: [CHAIN-6]
    let dir = tempfile::tempdir().expect("tmp");
    let (blocks, file, entry) = snapshot_source(dir.path(), 130, 110);
    let headers: Vec<BlockHeader> = blocks.iter().map(|b| b.header).collect();

    // Replacing the trusted table is for regtest only.
    let mut main = snapshot_config(&dir.path().join("main"), entry);
    main.network = Network::Main;
    assert!(matches!(main.check(), Err(NodeError::Config(_))));
    // A node keeping indexes cannot load a snapshot.
    let mut indexed = snapshot_config(&dir.path().join("indexed"), entry);
    indexed.txindex = true;
    let node = Node::open(indexed).expect("open");
    node.submit_headers(&headers).expect("headers");
    assert!(matches!(
        node.load_tx_out_set(&file),
        Err(NodeError::Config(_))
    ));
    drop(node);

    let target = dir.path().join("target");
    let node = Arc::new(Node::open(snapshot_config(&target, entry)).expect("open"));
    node.submit_headers(&headers).expect("headers");
    let status = node.load_tx_out_set(&file).expect("load");
    assert_eq!((status.base, status.base_height), (entry.block_hash, 110));
    assert_eq!(node.state().chain.tip().hash, entry.block_hash);
    let mut events = node.subscribe();
    for b in &blocks[110..] {
        assert_eq!(node.submit_block(b).expect("accept"), BlockOutcome::NewTip);
    }
    assert_eq!(node.state().chain.height(), 130);
    assert!(matches!(
        events.try_recv(),
        Ok(NodeEvent::BlockConnected { height: 111, .. })
    ));

    // While the snapshot is unvalidated the indexes are refused at start too.
    drop(events);
    let node = Arc::into_inner(node).expect("sole owner");
    node.shutdown().expect("shutdown");
    drop(node);
    let mut c = snapshot_config(&target, entry);
    c.blockfilterindex = true;
    let err = Node::open(c).err().expect("refused").to_string();
    assert!(err.contains("being validated in the background"), "{err}");

    // The background thread validates the blocks below the base as they arrive, then switches.
    let node = Arc::new(Node::open(snapshot_config(&target, entry)).expect("reopen"));
    assert!(node.state().chain.snapshot().is_some());
    let worker = {
        let n = Arc::clone(&node);
        std::thread::spawn(move || n.run_background_validation())
    };
    for b in &blocks[..110] {
        assert_eq!(node.submit_block(b).expect("accept"), BlockOutcome::Stored);
    }
    let start = Instant::now();
    while node.state().chain.snapshot().is_some() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "background validation stalled"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        node.state().chain.validated_snapshot(),
        Some(entry.block_hash)
    );
    assert!(node.fatal_error().is_none());
    node.begin_shutdown();
    worker.join().expect("worker");
    let source = open(&dir.path().join("source"));
    let want = source.state().chain.utxo_set_info().expect("info").hash;
    assert_eq!(node.state().chain.utxo_set_info().expect("info").hash, want);
}

#[test]
fn a_snapshot_that_fails_background_validation_stops_the_node() {
    // covers: [CHAIN-6]
    let dir = tempfile::tempdir().expect("tmp");
    let (blocks, file, entry) = snapshot_source(dir.path(), 115, 110);
    // The trusted table holds a wrong hash, and the file was made to match it: one coin worth
    // one unit more. It loads; only background validation can tell.
    let mut bytes = fs::read(&file).expect("read");
    let first_value = ltr_chain::snapshot::HEADER_LEN + ltr_chain::snapshot::OUTPOINT_LEN + 5;
    bytes[first_value] = bytes[first_value].wrapping_add(1);
    let body = ltr_chain::snapshot::HEADER_LEN..bytes.len() - 32;
    let mut h = ltr_crypto::hash::Sha256Writer::new();
    h.update(&bytes[body.clone()]);
    let lie = h.finalize();
    let end = body.end;
    bytes[end..].copy_from_slice(lie.as_bytes());
    let path = dir.path().join("lie.dat");
    fs::write(&path, bytes).expect("write");
    let entry = ltr_consensus::params::AssumeUtxo {
        utxo_hash: lie,
        ..entry
    };

    let target = dir.path().join("target");
    let node = Node::open(snapshot_config(&target, entry)).expect("open");
    let headers: Vec<BlockHeader> = blocks.iter().map(|b| b.header).collect();
    node.submit_headers(&headers).expect("headers");
    node.load_tx_out_set(&path).expect("load");
    for b in &blocks[110..] {
        node.submit_block(b).expect("accept");
    }
    for b in &blocks[..110] {
        node.submit_block(b).expect("accept");
    }
    let out = node.background_validation_step(u32::MAX).expect("step");
    assert!(matches!(out, BackgroundOutcome::Rejected(_)), "{out:?}");
    let msg = node.fatal_error().expect("fatal");
    assert!(msg.contains("FAILED background validation"), "{msg}");
    assert!(node.is_stopping());
    drop(node);

    // The next start runs on the chainstate validated from genesis, and never loads it again.
    let node = Node::open(snapshot_config(&target, entry)).expect("reopen");
    assert!(node.state().chain.snapshot().is_none());
    assert_eq!(node.state().chain.height(), 115);
    let err = node.load_tx_out_set(&path).expect_err("refused");
    assert!(
        matches!(err, NodeError::Snapshot(SnapshotError::Rejected(_))),
        "{err}"
    );
}

#[test]
fn a_shifted_clock_is_refused_outside_regtest() {
    // covers: [OPS-4]
    for network in [Network::Main, Network::Devnet] {
        let mut c = NodeConfig::new("/nonexistent", network);
        c.clock_offset = 3_600;
        let err = c.check().expect_err("refused");
        assert!(err.to_string().contains("--mocktime-offset"), "{err}");
    }
    let mut c = NodeConfig::new("/nonexistent", Network::Regtest);
    c.clock_offset = -3_600;
    assert!(c.check().is_ok());
}

#[test]
fn initial_block_download_ends_with_a_recent_tip_and_does_not_come_back() {
    // covers: [OPS-1]
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    // Regtest's genesis is years old.
    assert!(node.is_initial_block_download());
    node.generate(1, &TestKey::new(1).lock(), 1_000_000)
        .expect("mine");
    assert!(!node.is_initial_block_download());
    // Back to genesis: the tip is old again, but a node that left IBD stays out.
    let tip = node.state().chain.tip().hash;
    node.invalidate_block(tip).expect("invalidate");
    assert_eq!(node.state().chain.height(), 0);
    assert!(!node.is_initial_block_download());
    let usage = node.disk_usage();
    assert!(usage.data_bytes > 0, "{usage:?}");
}

#[test]
fn initial_block_download_is_left_when_the_tip_is_recent_even_if_nobody_asked() {
    // covers: [OPS-1]
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    // A recent block, and nothing asks whether the node is in IBD while it is the tip.
    node.generate(1, &TestKey::new(1).lock(), 1_000_000)
        .expect("mine");
    // The tip becomes old again (as after a long stall); the node left IBD all the same.
    let tip = node.state().chain.tip().hash;
    node.invalidate_block(tip).expect("invalidate");
    assert!(!node.is_initial_block_download());
}

#[test]
fn damage_found_by_any_read_stops_the_node_without_writing_the_chainstate() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    let key = TestKey::new(1);
    node.generate(20, &key.lock(), 1_000_000).expect("generate");
    let (hash, pos) = {
        let st = node.state();
        let hash = st.chain.block_hash(3).expect("height 3");
        (
            hash,
            st.chain
                .entry(&hash)
                .expect("entry")
                .data_pos
                .expect("stored"),
        )
    };
    assert!(node.fatal_error().is_none());
    // A byte of an old block flips on disk while the node runs.
    let blk = node.dir().join("blocks/blk00000.dat");
    let mut bytes = fs::read(&blk).expect("read");
    bytes[usize::try_from(pos.offset).expect("offset") + 5] ^= 0x01;
    fs::write(&blk, bytes).expect("write");

    // Whoever reads it (here what `getblock` or a peer's `getdata` would do) gets an error, and the
    // node stops: it does not go on serving and relaying from damaged storage.
    assert!(node.state().chain.read_block(&hash).is_err());
    let msg = node.fatal_error().expect("fatal");
    assert!(msg.contains("stored data is damaged"), "{msg}");
    assert!(msg.contains("reindex needed"), "{msg}");
    assert!(node.is_stopping());
    // A later failure keeps the first message.
    node.stop_on_fatal("something else".into());
    assert_eq!(node.fatal_error().as_deref(), Some(msg.as_str()));
    // Until the daemon has stopped every thread, blocks may still come in (a peer, `generate`):
    // nothing more is written to the damaged data directory.
    assert!(node.generate(1, &key.lock(), 1_000_000).is_err());
    assert_eq!(node.state().chain.height(), 20);
    node.shutdown().expect("shutdown without a flush");
    drop(node);
    let again = open(dir.path());
    assert_eq!(again.state().chain.height(), 20, "nothing was written");
    drop(again);

    // The next start reads the same block only when asked; a torn tip refuses the start.
    let len = fs::metadata(&blk).expect("meta").len();
    File::options()
        .write(true)
        .open(&blk)
        .expect("open")
        .set_len(len - 10)
        .expect("cut");
    match Node::open(NodeConfig::new(dir.path(), Network::Regtest)) {
        Err(e) => {
            let m = e.to_string();
            assert!(m.contains("start-up check"), "{m}");
            assert!(m.contains("reindex needed"), "{m}");
        }
        Ok(_) => panic!("a torn tip block was not found at start"),
    }
}

#[test]
fn after_a_fatal_error_shutdown_leaves_the_chainstate_as_last_written() {
    // covers: [CHAIN-7]
    let stored_best = |dir: &Path| {
        let db = ltr_storage::ChainDb::open(&dir.join("regtest/chain.redb")).expect("open");
        db.meta(ltr_storage::META_BEST_BLOCK)
            .expect("meta")
            .expect("marker")
    };
    let key = TestKey::new(1);
    for fatal in [true, false] {
        let dir = tempfile::tempdir().expect("tmp");
        let mut config = NodeConfig::new(dir.path(), Network::Regtest);
        // Written on the way out only.
        config.chain.flush_every_blocks = 1_000;
        let node = Node::open(config.clone()).expect("open");
        node.generate(5, &key.lock(), 1_000_000).expect("generate");
        if fatal {
            node.stop_on_fatal("a write failed".into());
        }
        let tip = node.state().chain.tip().hash;
        let height = node.state().chain.height();
        node.shutdown().expect("shutdown");
        assert_eq!(node.dir(), dir.path().join("regtest"));
        drop(node);
        let want = if fatal {
            ltr_consensus::params(Network::Regtest).genesis_hash
        } else {
            tip
        };
        assert_eq!(stored_best(dir.path()), want.as_bytes(), "fatal: {fatal}");
        // Either way the next start is at the same tip.
        let node = Node::open(config).expect("reopen");
        assert_eq!(node.state().chain.tip().hash, tip);
        assert_eq!(node.state().chain.height(), height);
    }
}

#[test]
fn a_mempool_update_that_cannot_read_its_block_is_made_later() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    node.generate(101, &key.lock(), 1_000_000)
        .expect("generate");
    let tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    node.submit_tx(tx.clone()).expect("accept");
    let mut events = node.subscribe();
    READ_FAILS_WITH.with(|f| f.set(Some(out_of_file_handles_codes()[0])));
    let hash = node.generate(1, &key.lock(), 1_000_000).expect("mine")[0];
    assert!(node.fatal_error().is_none());
    assert!(events.try_recv().is_err(), "not announced yet");
    // The next call, here an idle round of background validation, catches up.
    node.background_validation_step(1).expect("step");
    assert!(node.state().mempool.is_empty(), "the block has it");
    assert_eq!(
        events.try_recv().expect("event"),
        NodeEvent::BlockConnected { hash, height: 102 }
    );
}

/// The transactions of up to [`MAX_REOFFERED_BLOCKS`] blocks that left the chain go back into the mempool;
/// after a deeper reorganisation none does, and what the mempool held itself is judged again as ever. Every
/// block is announced either way.
#[test]
fn a_deep_reorganisation_offers_no_abandoned_transaction_again() {
    // covers: [POL-9]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    node.generate(150, &key.lock(), 1_000_000)
        .expect("generate");
    let mined = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    node.submit_tx(mined.clone()).expect("accept");
    node.generate(1, &key.lock(), 1_000_000).expect("mine"); // in block 151
    let blocks = u32::try_from(MAX_REOFFERED_BLOCKS).expect("small");
    node.generate(blocks - 1, &key.lock(), 1_000_000)
        .expect("generate");
    let waiting = pay(&node, &key, coinbase_out(&node, 2), 10_000);
    node.submit_tx(waiting.clone()).expect("accept");
    let held = |txs: &[&Transaction]| {
        let st = node.state();
        assert_eq!(st.mempool.len(), txs.len());
        txs.iter().all(|t| st.mempool.get(&t.txid()).is_some())
    };
    let at_limit = node.state().chain.block_hash(151).expect("height");
    node.invalidate_block(at_limit).expect("invalidate");
    assert!(held(&[&mined, &waiting]), "100 blocks: both are offered");
    node.reconsider_block(at_limit).expect("reconsider");
    assert!(held(&[&waiting]), "mined again");

    node.generate(1, &key.lock(), 1_000_000).expect("generate"); // with `waiting`
    let held_now = pay(&node, &key, coinbase_out(&node, 3), 10_000);
    node.submit_tx(held_now.clone()).expect("accept");
    let one_more = node.state().chain.block_hash(151).expect("height");
    let mut events = node.subscribe();
    node.invalidate_block(one_more).expect("invalidate");
    assert!(held(&[&held_now]), "101 blocks: only what the mempool held");
    let mut announced = 0;
    while let Ok(e) = events.try_recv() {
        announced += usize::from(matches!(e, NodeEvent::BlockDisconnected { .. }));
    }
    assert_eq!(announced, MAX_REOFFERED_BLOCKS + 1);
}

/// The abandoned blocks are read one at a time, oldest first. Where no file handle is left for one, those
/// from it on wait for the next call, announced and offered then; a block that can never be read costs its
/// own transactions only.
#[test]
fn an_abandoned_block_that_cannot_be_read_is_offered_later() {
    // covers: [POL-9] [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    node.generate(110, &key.lock(), 1_000_000)
        .expect("generate");
    let txs: Vec<Transaction> = (1..=2)
        .map(|h| {
            let tx = pay(&node, &key, coinbase_out(&node, h), 10_000);
            node.submit_tx(tx.clone()).expect("accept");
            node.generate(1, &key.lock(), 1_000_000).expect("mine");
            tx
        })
        .collect();
    let first = node.state().chain.block_hash(111).expect("height");
    for (code, held) in [(out_of_file_handles_codes()[0], 0), (5, 1)] {
        let mut events = node.subscribe();
        let mut announced = || {
            let mut heights = Vec::new();
            while let Ok(e) = events.try_recv() {
                if let NodeEvent::BlockDisconnected { height, .. } = e {
                    heights.push(height);
                }
            }
            heights
        };
        READ_FAILS_WITH.with(|f| f.set(Some(code)));
        node.invalidate_block(first).expect("invalidate");
        assert_eq!(node.state().mempool.len(), held, "error {code}");
        if held == 0 {
            assert_eq!(announced(), Vec::<u32>::new());
            node.background_validation_step(1).expect("step");
            assert_eq!(node.state().mempool.len(), 2);
        } else {
            assert!(node.state().mempool.get(&txs[1].txid()).is_some());
        }
        assert_eq!(announced(), [112, 111]);
        node.reconsider_block(first).expect("reconsider");
        assert!(node.state().mempool.is_empty(), "both are mined again");
    }
}

/// Submit `tx`, with `race` happening once its signatures are verified.
fn submit_racing(
    node: &Node,
    tx: &Transaction,
    race: impl FnOnce(&Node) + 'static,
) -> Result<Accepted, MempoolError> {
    BEFORE_ACCEPT.with(|b| *b.borrow_mut() = Some(Box::new(race)));
    let r = node.submit_tx(tx.clone());
    assert!(BEFORE_ACCEPT.with(|b| b.borrow().is_none()), "it happened");
    r
}

#[test]
fn a_transaction_whose_signature_is_wrong_does_not_wait_for_the_node() {
    // covers: [POL-10]
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    let node = open(dir.path());
    node.generate(110, &key.lock(), 1_000_000)
        .expect("generate");
    let mut tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    tx.inputs[0].witness.0[1][7] ^= 1;
    BEFORE_ACCEPT.with(|b| *b.borrow_mut() = Some(Box::new(|_: &Node| ())));
    assert!(
        matches!(node.submit_tx(tx), Err(MempoolError::Consensus(e)) if e.is_witness_failure())
    );
    let kept = BEFORE_ACCEPT.with(std::cell::RefCell::take);
    assert!(
        kept.is_some(),
        "it is refused before the node's lock is taken to add it"
    );
}

#[test]
fn a_transaction_is_judged_by_the_chain_and_mempool_at_the_moment_it_is_added() {
    // covers: [POL-4] [POL-6] [POL-10]
    let dir = tempfile::tempdir().expect("tmp");
    let (key, other) = (TestKey::new(1), TestKey::new(2));
    let node = open(dir.path());
    node.generate(110, &key.lock(), 1_000_000)
        .expect("generate");

    // Nothing happens in between: accepted, the success remembered for the block.
    let tx = pay(&node, &key, coinbase_out(&node, 1), 10_000);
    submit_racing(&node, &tx, |_| ()).expect("accept");
    assert_eq!(node.state().chain.sig_cache().len(), 1);

    // A block with the same transaction arrives in between.
    let tx = pay(&node, &key, coinbase_out(&node, 2), 10_000);
    let same = tx.clone();
    let r = submit_racing(&node, &tx, move |n| {
        n.submit_tx(same).expect("accept");
        n.generate(1, &TestKey::new(3).lock(), 1_000_000)
            .expect("mine");
    });
    assert_eq!(r, Err(MempoolError::AlreadyConfirmed));

    // A block spends its coin in another way.
    let tx = pay(&node, &key, coinbase_out(&node, 3), 10_000);
    let spent = coinbase_out(&node, 3);
    let double = pay_to(&node, &key, &other, spent.clone(), 20_000);
    let r = submit_racing(&node, &tx, move |n| {
        n.submit_tx(double).expect("accept");
        n.generate(1, &TestKey::new(3).lock(), 1_000_000)
            .expect("mine");
    });
    assert_eq!(r, Err(MempoolError::MissingInputs(vec![spent.0])));

    // Another spend of its coin enters the mempool, paying more.
    let tx = pay(&node, &key, coinbase_out(&node, 4), 10_000);
    let double = pay_to(&node, &key, &other, coinbase_out(&node, 4), 20_000);
    let winner = double.txid();
    let r = submit_racing(&node, &tx, move |n| {
        n.submit_tx(double).expect("accept");
    });
    assert!(
        matches!(&r, Err(MempoolError::Policy { rule: "POL-6", .. })),
        "{r:?}"
    );
    assert!(node.state().mempool.get(&winner).is_some());
    assert!(node.state().mempool.get(&tx.txid()).is_none());

    // Its unconfirmed parent leaves the mempool: the tip goes, and the coinbase the parent spends
    // is one block too young again.
    let (tip, height) = {
        let st = node.state();
        (st.chain.tip().hash, st.chain.height())
    };
    let parent = pay(&node, &key, coinbase_out(&node, height + 1 - 100), 10_000);
    node.submit_tx(parent.clone()).expect("just mature");
    let output = OutPoint::new(parent.txid(), 0);
    let child = pay(&node, &key, (output, parent.outputs[0].clone()), 10_000);
    let r = submit_racing(&node, &child, move |n| {
        n.invalidate_block(tip).expect("invalidate");
    });
    assert_eq!(r, Err(MempoolError::MissingInputs(vec![output])));

    // An invalid signature is refused, and remembered nowhere.
    let mut bad = pay(&node, &key, coinbase_out(&node, 5), 10_000);
    bad.outputs[0].value = ltr_primitives::Amount::from_units(1_000_000);
    let entries = node.state().chain.sig_cache().len();
    assert!(matches!(
        node.submit_tx(bad.clone()),
        Err(MempoolError::Consensus(e)) if e.is_witness_failure()
    ));
    assert_eq!(node.state().chain.sig_cache().len(), entries);
    assert!(node.state().mempool.get(&bad.txid()).is_none());
}

#[test]
fn a_fatal_error_reported_from_outside_stops_the_node() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    node.stop_on_fatal("the P2P message handler failed".into());
    assert_eq!(
        node.fatal_error().as_deref(),
        Some("the P2P message handler failed")
    );
    assert!(node.is_stopping());
}

fn sync_filters(node: &Node) {
    let index = node.blockfilterindex().expect("index");
    for _ in 0..10_000 {
        if index.sync_step(node).expect("sync") {
            return;
        }
    }
    panic!("blockfilterindex never caught up");
}

#[test]
fn indexes_left_next_to_a_new_chain_are_built_again() {
    // covers: [CHAIN-7]
    // The remedy for damage deletes chain.redb and blocks/; indexes/ may be left. The indexes
    // are then at a block the new chain does not know: they start again from genesis, instead
    // of stopping the node a few seconds after every start.
    let dir = tempfile::tempdir().expect("tmp");
    let config = || {
        let mut c = NodeConfig::new(dir.path(), Network::Regtest);
        c.txindex = true;
        c.blockfilterindex = true;
        c
    };
    let node = Node::open(config()).expect("open");
    let old = node
        .generate(5, &TestKey::new(1).lock(), 1_000_000)
        .expect("generate");
    sync_index(&node);
    sync_filters(&node);
    let old_cb = {
        let st = node.state();
        st.chain.read_block(&old[4]).unwrap().unwrap().txs[0].txid()
    };
    node.shutdown().expect("shutdown");
    let net = node.dir().to_path_buf();
    drop(node);
    fs::remove_file(net.join("chain.redb")).expect("rm chain.redb");
    fs::remove_dir_all(net.join("blocks")).expect("rm blocks");
    assert!(net.join("indexes/txindex.redb").exists());

    let node = Node::open(config()).expect("open on a new chain");
    sync_index(&node);
    sync_filters(&node);
    let index = node.txindex().expect("index");
    assert_eq!(
        index.lookup(&old_cb).unwrap(),
        None,
        "the old chain's entries are gone"
    );
    let (cb0, _) = coinbase_out(&node, 0);
    assert_eq!(
        index.lookup(&cb0.txid).unwrap(),
        node.state().chain.block_hash(0)
    );
    let new = node
        .generate(2, &TestKey::new(2).lock(), 1_000_000)
        .expect("generate");
    sync_index(&node);
    sync_filters(&node);
    let (cb2, _) = coinbase_out(&node, 2);
    assert_eq!(index.lookup(&cb2.txid).unwrap(), Some(new[1]));
    let filters = node.blockfilterindex().expect("filters");
    assert_eq!(filters.best(), Some((new[1], 2)));
    assert!(filters.get(&new[1]).unwrap().is_some());
    assert!(filters.get(&old[4]).unwrap().is_none());
    assert!(node.fatal_error().is_none());
}

#[test]
fn a_damaged_index_names_its_own_file_not_the_chain() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().expect("tmp");
    let node = open_indexed(dir.path());
    node.generate(3, &TestKey::new(1).lock(), 1_000_000)
        .expect("generate");
    sync_index(&node);
    node.shutdown().expect("shutdown");
    let path = node.dir().join("indexes/txindex.redb");
    drop(node);
    // The index's marker is not a block hash.
    ltr_storage::testing::put_raw_meta(&path, "meta", "best_block", b"bad").expect("damage");
    let node = open_indexed(dir.path());
    node.run_txindex();
    let msg = node.fatal_error().expect("the index stopped the node");
    assert!(msg.contains("indexes/txindex.redb"), "{msg}");
    assert!(msg.contains("not affected"), "{msg}");
    assert!(!msg.contains("reindex needed"), "{msg}");
    assert!(!msg.contains("Free disk space"), "{msg}");
    assert!(node.is_stopping());
}

#[test]
fn a_coin_moved_by_damage_does_not_reject_a_snapshot() {
    // covers: [CHAIN-7]
    use ltr_primitives::encode::Encode;
    // Background validation rejects a snapshot for good when a block below its base is invalid.
    // A coin of the validated set whose key damage moved looks absent to a lookup: that must be
    // found as damage, not taken as an invalid block that rejects a good snapshot.
    let dir = tempfile::tempdir().expect("tmp");
    let key = TestKey::new(1);
    // The source: block 102 spends block 1's coinbase, below the base 110.
    let source = open(&dir.path().join("source"));
    source
        .generate(101, &key.lock(), 1_000_000)
        .expect("generate");
    let spent = coinbase_out(&source, 1);
    source
        .submit_tx(pay(&source, &key, spent.clone(), 10_000))
        .expect("accept");
    source
        .generate(9, &key.lock(), 1_000_000)
        .expect("generate");
    let file = dir.path().join("utxo.dat");
    let dump = source.dump_tx_out_set(&file).expect("dump");
    source
        .generate(5, &key.lock(), 1_000_000)
        .expect("generate");
    let blocks: Vec<Block> = {
        let st = source.state();
        (1..=115)
            .map(|h| {
                let hash = st.chain.block_hash(h).expect("height");
                st.chain.read_block(&hash).expect("read").expect("block")
            })
            .collect()
    };
    let entry = ltr_consensus::params::AssumeUtxo {
        height: 110,
        block_hash: dump.base,
        utxo_hash: dump.utxo_hash,
        coin_count: dump.coin_count,
    };

    // The target validates blocks 1 to 101 in the background, then stops.
    let target = dir.path().join("target");
    let node = Node::open(snapshot_config(&target, entry)).expect("open");
    let headers: Vec<BlockHeader> = blocks.iter().map(|b| b.header).collect();
    node.submit_headers(&headers).expect("headers");
    node.load_tx_out_set(&file).expect("load");
    for b in blocks[110..].iter().chain(&blocks[..101]) {
        node.submit_block(b).expect("accept");
    }
    node.background_validation_step(u32::MAX).expect("step");
    assert_eq!(
        node.state()
            .chain
            .snapshot()
            .expect("loaded")
            .validated_height,
        101
    );
    node.shutdown().expect("shutdown");
    let db = node.dir().join("chain.redb");
    drop(node);

    // Block 1's coin, in the validated set, moves to another key.
    let from = spent.0.encode();
    let mut to = from.clone();
    to[0] ^= 0x01;
    ltr_storage::testing::move_raw(&db, "coins", &from, &to).expect("move");
    let node = Node::open(snapshot_config(&target, entry)).expect("reopen");
    for b in &blocks[101..110] {
        node.submit_block(b).expect("accept");
    }
    let err = node
        .background_validation_step(u32::MAX)
        .expect_err("damage, not a verdict");
    assert!(
        matches!(&err, ChainError::Storage(e) if e.is_damage()),
        "{err}"
    );
    let msg = node.fatal_error().expect("fatal");
    assert!(msg.contains("stored data is damaged"), "{msg}");
    assert!(
        node.state().chain.snapshot().is_some(),
        "the snapshot is not rejected"
    );
}

fn storage_io(e: io::Error) -> ChainError {
    ChainError::Storage(ltr_storage::StorageError::Io(e))
}

/// The out-of-file-handles codes of this platform.
fn out_of_file_handles_codes() -> Vec<i32> {
    if cfg!(windows) {
        vec![4] // ERROR_TOO_MANY_OPEN_FILES
    } else {
        vec![24, 23] // EMFILE, ENFILE
    }
}

#[test]
fn running_out_of_file_handles_does_not_stop_the_node() {
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    for code in out_of_file_handles_codes() {
        assert!(is_out_of_file_handles(&io::Error::from_raw_os_error(code)));
        // A block file that cannot be opened: the error goes back to the caller, which tries
        // again later; the node runs on.
        let r = node.check_fatal::<()>(Err(storage_io(io::Error::from_raw_os_error(code))));
        assert!(
            matches!(&r, Err(e) if chain_out_of_file_handles(e)),
            "{r:?}"
        );
        assert_eq!(node.fatal_error(), None, "code {code}");
        assert!(!node.is_stopping(), "code {code}");
    }
    // Other errors are not taken for it: an I/O error (5), a full disk (28), one without a code.
    for other in [
        io::Error::from_raw_os_error(5),
        io::Error::from_raw_os_error(28),
        io::Error::other("too many open files"),
    ] {
        assert!(!is_out_of_file_handles(&other), "{other}");
    }
    // Any other storage I/O error still stops the node, as before.
    let _ = node.check_fatal::<()>(Err(storage_io(io::Error::from(io::ErrorKind::StorageFull))));
    let msg = node.fatal_error().expect("fatal");
    assert!(msg.contains("cannot write the chainstate"), "{msg}");
    assert!(node.is_stopping());
}

#[test]
fn an_index_out_of_file_handles_tries_again_instead_of_stopping() {
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    let code = out_of_file_handles_codes()[0];
    let steps = std::cell::Cell::new(0_u32);
    node.follow("txindex", ltr_storage::Store::TxIndex, |n| {
        steps.set(steps.get() + 1);
        if steps.get() == 1 {
            Err(storage_io(io::Error::from_raw_os_error(code)))
        } else {
            n.begin_shutdown(); // ends the loop after this step
            Ok(false)
        }
    });
    assert_eq!(steps.get(), 2, "the index tried again");
    assert_eq!(node.fatal_error(), None);
}

#[test]
fn disk_usage_walks_the_data_directory_at_most_once_per_ttl() {
    // covers: [OPS-1]
    let dir = tempfile::tempdir().expect("tmp");
    let node = open(dir.path());
    // Through the public call: a file written just after a walk is not counted yet.
    let first = node.disk_usage();
    fs::write(node.dir().join("filler"), vec![0_u8; 100_000]).expect("write");
    assert_eq!(node.disk_usage(), first, "walked again within the TTL");

    // With the clock and the walk in hand.
    let walks = std::cell::Cell::new(0_u64);
    let walk = || {
        walks.set(walks.get() + 1);
        ops::DiskUsage {
            free_bytes: None,
            data_bytes: walks.get(),
        }
    };
    let t0 = Instant::now();
    assert_eq!(node.disk_usage_at(t0, walk), first);
    assert_eq!(walks.get(), 0, "the first walk is still fresh");
    let t1 = t0 + DISK_USAGE_TTL;
    assert_eq!(node.disk_usage_at(t1, walk).data_bytes, 1);
    let just_before = t1 + DISK_USAGE_TTL.saturating_sub(Duration::from_millis(1));
    assert_eq!(node.disk_usage_at(just_before, walk).data_bytes, 1);
    assert_eq!(walks.get(), 1, "one walk per TTL");
    assert_eq!(node.disk_usage_at(t1 + DISK_USAGE_TTL, walk).data_bytes, 2);
    assert_eq!(walks.get(), 2, "a new walk once the TTL is up");
    // The real walk then sees the file.
    let real = node.disk_usage_at(t1 + DISK_USAGE_TTL * 2, || ops::disk_usage(node.dir()));
    assert!(real.data_bytes >= first.data_bytes + 100_000, "{real:?}");
}

#[test]
fn a_block_that_can_never_be_read_for_the_mempool_update_does_not_hold_back_the_later_ones() {
    // covers: [CHAIN-5]
    for (code, what) in [(5, "EIO"), (13, "EACCES"), (2, "ENOENT")] {
        let dir = tempfile::tempdir().expect("tmp");
        let key = TestKey::new(1);
        let node = open(dir.path());
        node.generate(3, &key.lock(), 1_000_000).expect("generate");
        let mut events = node.subscribe();
        for n in 0..5 {
            // The first of the five blocks can never be read; the others can.
            let waits = {
                let mut st = node.state();
                let left = st.chain.take_events();
                let waits = !left.is_empty();
                st.chain.return_events(left);
                waits
            };
            if n == 0 || waits {
                READ_FAILS_WITH.with(|f| f.set(Some(code)));
            }
            node.generate(1, &key.lock(), 1_000_000).expect("mine");
        }
        READ_FAILS_WITH.with(|f| f.set(None));
        let mut seen = 0;
        while events.try_recv().is_ok() {
            seen += 1;
        }
        assert!(
            node.fatal_error().is_some() || seen >= 4,
            "{what}: the node runs on at height {}, and told of {seen} of its 5 new blocks",
            node.state().chain.height()
        );
    }
}
