//! Damaged storage with real processes ([CHAIN-7]): the daemon refuses a damaged data directory
//! at start with a clear error (never a panic), a running daemon that reads damaged data stops as
//! a whole, RPC included, and `--reindex` rebuilds the chain database from the block files.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use ltr_consensus::Coin;
use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_functional_tests::Daemon;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Amount, Network, OutPoint, TxOut, Txid};
use serde_json::json;

const BIN: &str = env!("CARGO_BIN_EXE_latarisd");

fn address() -> String {
    Address::from_lock(&TestKey::new(9).lock(), Network::Regtest)
        .unwrap()
        .to_string()
}

/// Mine `n` blocks in a fresh data directory and stop cleanly.
fn chain(dir: &Path, n: u32) {
    let mut node = Daemon::start(Path::new(BIN), dir, &[]);
    node.call("generatetoaddress", json!([n, address()]));
    assert!(node.stop().success());
}

/// Run the daemon on `dir` (with `extra` arguments) until it exits by itself (or 60 s); its exit
/// code and output.
fn run_to_exit(dir: &Path, extra: &[&str]) -> (Option<i32>, String) {
    let port = ltr_functional_tests::free_port().to_string();
    let p2p = ltr_functional_tests::free_port().to_string();
    let mut child = Command::new(BIN)
        .args(["--network", "regtest", "--log", "info", "--datadir"])
        .arg(dir)
        .args(["--rpcport", &port, "--p2pport", &p2p])
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if start.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &dest);
        } else if e.file_name() != ".lock" && e.file_name() != "latarisd.log" {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

#[test]
fn a_torn_tip_block_is_refused_at_start_with_a_clear_error() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().unwrap();
    chain(dir.path(), 10);
    let blk = dir.path().join("regtest/blocks/blk00000.dat");
    let len = std::fs::metadata(&blk).unwrap().len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&blk)
        .unwrap()
        .set_len(len - 7)
        .unwrap();
    let (code, out) = run_to_exit(dir.path(), &[]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("start-up check"), "{out}");
    assert!(out.contains("reindex needed"), "{out}");
    assert!(!out.contains("panicked"), "{out}");
}

/// Flipped bytes in `chain.redb`, as `scripts/chaos.py`'s corrupt fault makes them: whatever they
/// hit, the daemon either refuses to start with an error status and no panic, or starts with the
/// same UTXO set as before. Before [CHAIN-7] some seeds gave a different UTXO set at the same tip,
/// others a panic in redb.
#[test]
fn flipped_bytes_in_chain_redb_are_refused_or_harmless() {
    // covers: [CHAIN-7]
    let pristine = tempfile::tempdir().unwrap();
    let (utxo, tip) = {
        let mut node = Daemon::start(Path::new(BIN), pristine.path(), &[]);
        node.call("generatetoaddress", json!([30, address()]));
        let info = node.call("gettxoutsetinfo", json!([]));
        let tip = node.call("getbestblockhash", json!([]));
        assert!(node.stop().success());
        (info["hash_serialized"].clone(), tip)
    };
    let (mut refused, mut intact) = (0, 0);
    for seed in 1..=12_u64 {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(pristine.path(), dir.path());
        let db = dir.path().join("regtest/chain.redb");
        let mut bytes = std::fs::read(&db).unwrap();
        // A small deterministic generator (splitmix64): 1 to 8 bytes at offsets over the file.
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let flips = 1 + next() % 8;
        for _ in 0..flips {
            let at = usize::try_from(next() % bytes.len() as u64).unwrap();
            bytes[at] ^= u8::try_from(1 + next() % 255).unwrap();
        }
        std::fs::write(&db, bytes).unwrap();

        // `Daemon::start` panics when the daemon exits during startup, naming its exit status.
        let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Daemon::start(Path::new(BIN), dir.path(), &[])
        }));
        let log = std::fs::read_to_string(dir.path().join("latarisd.log")).unwrap_or_default();
        assert!(!log.contains("panicked"), "seed {seed}: {log}");
        match started {
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_default();
                // Rust prints exit code 1 as "exit status: 1" on Unix and "exit code: 1" on Windows.
                assert!(
                    msg.contains("exit status: 1") || msg.contains("exit code: 1"),
                    "seed {seed}: {msg}"
                );
                refused += 1;
            }
            Ok(mut node) => {
                // It started: it holds exactly the UTXO set it had, or stops on what it finds.
                match node.rpc("gettxoutsetinfo", json!([])) {
                    Ok(info) => {
                        assert_eq!(info["hash_serialized"], utxo, "seed {seed}");
                        assert_eq!(node.call("getbestblockhash", json!([])), tip);
                        intact += 1;
                        assert!(node.stop().success(), "seed {seed}");
                    }
                    Err(e) => {
                        assert!(!node.wait_exit().success(), "seed {seed}: {e:?}");
                        refused += 1;
                    }
                }
                assert!(!node.log_text().contains("panicked"), "seed {seed}");
            }
        }
    }
    assert_eq!(refused + intact, 12);
}

#[test]
fn a_running_node_that_reads_damaged_data_stops_rpc_included() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().unwrap();
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    node.call("generatetoaddress", json!([12, address()]));
    let hash = node.call("getblockhash", json!([2]));
    let raw = hex::decode(node.call("getblock", json!([hash, 0])).as_str().unwrap()).unwrap();
    // The same bytes in the block file, one of them flipped while the node runs.
    let blk = dir.path().join("regtest/blocks/blk00000.dat");
    let mut bytes = std::fs::read(&blk).unwrap();
    let at = bytes
        .windows(raw.len())
        .position(|w| w == raw.as_slice())
        .expect("block 2 in blk00000.dat");
    bytes[at + raw.len() / 2] ^= 0x04;
    std::fs::write(&blk, bytes).unwrap();

    let err = node
        .rpc("getblock", json!([hash, 0]))
        .expect_err("damaged block served");
    assert!(format!("{err:?}").contains("corrupt"), "{err:?}");
    let status = node.wait_exit();
    assert!(!status.success(), "stopped with an error: {status}");
    let log = node.log_text();
    assert!(log.contains("stored data is damaged"), "{log}");
    assert!(log.contains("reindex needed"), "{log}");
    assert!(!log.contains("panicked"), "{log}");
    assert!(
        node.rpc("getblockcount", json!([])).is_err(),
        "RPC answers after the stop"
    );
}

/// The coin of output 0 of block `height`'s coinbase (paid to [`address`]) as `chain.redb`
/// stores it, and that coinbase's txid.
fn coinbase_coin(node: &Daemon, height: u32) -> (Txid, Vec<u8>) {
    let hash = node.call("getblockhash", json!([height]));
    let block = node.call("getblock", json!([hash, 1]));
    let txid: Txid = block["tx"][0].as_str().unwrap().parse().unwrap();
    let o = node.call("gettxout", json!([txid.to_string(), 0, false]));
    let coin = Coin {
        output: TxOut {
            value: Amount::from_units(o["value_units"].as_u64().unwrap()),
            lock: TestKey::new(9).lock(),
        },
        height,
        is_coinbase: true,
    };
    (txid, coin.encode())
}

/// Flip a byte in every copy of `needle` in `path`; returns how many there were. Every copy, so
/// that redb cannot repair the file back to an older commit that still holds it intact.
fn flip_all(path: &Path, needle: &[u8]) -> usize {
    let mut bytes = std::fs::read(path).unwrap();
    let (mut found, mut at) = (0, 0);
    while let Some(i) = bytes[at..].windows(needle.len()).position(|w| w == needle) {
        bytes[at + i + needle.len() / 2] ^= 0x01;
        found += 1;
        at += i + needle.len();
    }
    std::fs::write(path, bytes).unwrap();
    found
}

/// What the test compares before and after the reindex.
#[derive(Debug, PartialEq)]
struct Seen {
    tip: serde_json::Value,
    height: serde_json::Value,
    utxo: serde_json::Value,
    txouts: serde_json::Value,
    /// `getrawtransaction <txid> true`'s block and height for the spend and two coinbases.
    found: Vec<(serde_json::Value, serde_json::Value)>,
}

fn seen(node: &Daemon, txids: &[Txid]) -> Seen {
    ltr_functional_tests::wait_until("the transaction index to catch up", 60, || {
        node.call("getindexinfo", json!([]))["txindex"]["synced"] == json!(true)
    });
    let info = node.call("gettxoutsetinfo", json!([]));
    Seen {
        tip: node.call("getbestblockhash", json!([])),
        height: node.call("getblockcount", json!([])),
        utxo: info["hash_serialized"].clone(),
        txouts: info["txouts"].clone(),
        found: txids
            .iter()
            .map(|t| {
                let f = node.call("getrawtransaction", json!([t.to_string(), true]));
                (f["blockhash"].clone(), f["blockheight"].clone())
            })
            .collect(),
    }
}

#[test]
fn reindex_rebuilds_a_damaged_chain_redb_with_the_same_chain_utxo_set_and_txindex() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().unwrap();
    let key = TestKey::new(9);
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &["--txindex"]);
    node.call("generatetoaddress", json!([101, address()]));
    // A spend of block 1's coinbase, confirmed, so the UTXO set and the index hold more than
    // coinbases.
    let (cb1, _) = coinbase_coin(&node, 1);
    let prev = node.call("gettxout", json!([cb1.to_string(), 0, false]));
    let value = prev["value_units"].as_u64().unwrap();
    let spent = TxOut {
        value: Amount::from_units(value),
        lock: key.lock(),
    };
    let mut tx = spend(
        &[OutPoint::new(cb1, 0)],
        vec![key.out(value / 2), key.out(value / 2 - 10_000)],
    );
    sign_p2pqh(
        &mut tx,
        0,
        &key,
        &[spent],
        ltr_consensus::params(Network::Regtest).genesis_hash,
    );
    node.call("sendrawtransaction", json!([hex::encode(tx.encode())]));
    node.call("generatetoaddress", json!([3, address()]));
    let (cb50, _) = coinbase_coin(&node, 50);
    let (_, coin) = coinbase_coin(&node, 2);
    let txids = [tx.txid(), cb1, cb50];
    let before = seen(&node, &txids);
    assert_eq!(before.height, json!(104));
    assert!(node.stop().success());

    // Damage chain.redb: block 2's coin flipped wherever the file holds it.
    let db = dir.path().join("regtest/chain.redb");
    assert!(flip_all(&db, &coin) > 0, "the coin is in chain.redb");
    let (code, out) = run_to_exit(dir.path(), &["--txindex"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("reindex needed"), "{out}");
    assert!(out.contains("start once with --reindex"), "{out}");

    // Start once with --reindex: the same chain, UTXO set and index answers.
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &["--txindex", "--reindex"]);
    assert_eq!(seen(&node, &txids), before);
    let log = node.log_text();
    assert!(
        log.contains("reindexing") && log.contains("percent"),
        "{log}"
    );
    assert!(log.contains("reindex finished"), "{log}");
    assert!(!log.contains("panicked"), "{log}");
    assert!(!dir.path().join("regtest/reindex").exists());
    // It goes on as any node: a new block, and a restart without the flag.
    node.call("generatetoaddress", json!([1, address()]));
    assert!(node.stop().success());
    node.restart(&["--txindex"]);
    assert_eq!(node.call("getblockcount", json!([])), json!(105));
    assert!(node.stop().success());
}

#[test]
fn reindex_is_refused_with_prune() {
    // covers: [CHAIN-7]
    let dir = tempfile::tempdir().unwrap();
    chain(dir.path(), 5);
    let (code, out) = run_to_exit(dir.path(), &["--reindex", "--prune=1"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("cannot reindex"), "{out}");
    assert!(out.contains("--prune"), "{out}");
    assert!(out.contains("sync from peers"), "{out}");
    assert!(!out.contains("panicked"), "{out}");
    // Nothing changed: the node starts as before.
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    assert_eq!(node.call("getblockcount", json!([])), json!(5));
    assert!(node.stop().success());
}
