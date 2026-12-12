//! End-to-end on regtest with real processes: mine, spend, RBF, CPFP, restart with the mempool
//! kept, hard kill with the chain kept, data-directory locking, and the CLI.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::process::Command;

use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_functional_tests::Daemon;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Amount, COIN, Network, OutPoint, Transaction, TxOut, Txid};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_latarisd");
const CLI: &str = env!("CARGO_BIN_EXE_lataris-cli");

fn genesis() -> ltr_primitives::BlockHash {
    ltr_consensus::params(Network::Regtest).genesis_hash
}

/// The (outpoint, output) of output `vout` of transaction `txid` as the node reports it.
fn utxo(node: &Daemon, txid: Txid, vout: u32) -> (OutPoint, TxOut) {
    let o = node.call("gettxout", json!([txid.to_string(), vout, false]));
    assert!(!o.is_null(), "no such unspent output {txid}:{vout}");
    let value = Amount::from_units(o["value_units"].as_u64().unwrap());
    let program = hex::decode(o["lock"]["program"].as_str().unwrap()).unwrap();
    let lock = ltr_primitives::OutputLock {
        version: u8::try_from(o["lock"]["version"].as_u64().unwrap()).unwrap(),
        program,
    };
    (OutPoint::new(txid, vout), TxOut { value, lock })
}

fn coinbase_txid(node: &Daemon, height: u32) -> Txid {
    let hash = node.call("getblockhash", json!([height]));
    let block = node.call("getblock", json!([hash, 1]));
    block["tx"][0].as_str().unwrap().parse().unwrap()
}

/// Spend `inputs` (owned by `key`) to `outs`.
fn sign(key: &TestKey, inputs: &[(OutPoint, TxOut)], outs: Vec<TxOut>) -> Transaction {
    let ops: Vec<_> = inputs.iter().map(|i| i.0).collect();
    let spent: Vec<_> = inputs.iter().map(|i| i.1.clone()).collect();
    let mut tx = spend(&ops, outs);
    for i in 0..ops.len() {
        sign_p2pqh(&mut tx, i, key, &spent, genesis());
    }
    tx
}

fn send(node: &Daemon, tx: &Transaction) -> Result<Value, ltr_functional_tests::RpcError> {
    node.rpc("sendrawtransaction", json!([hex::encode(tx.encode())]))
}

fn mempool(node: &Daemon) -> Vec<String> {
    let mut v: Vec<String> = node
        .call("getrawmempool", json!([]))
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect();
    v.sort();
    v
}

fn cli(node: &Daemon, args: &[&str]) -> (i32, String) {
    let out = Command::new(CLI)
        .args([
            "--network",
            "regtest",
            "--rpcport",
            &node.rpc_port().to_string(),
        ])
        .arg("--datadir")
        .arg(node.datadir())
        .args(args)
        .output()
        .expect("run cli");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    )
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, step by step
fn regtest_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    let key = TestKey::new(1);
    let addr = Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string();

    // The program checks proof of work with RandomX-LTR, not a stand-in ([POW-4], ADR 0022).
    let info = node.call("getblockchaininfo", json!([]));
    assert_eq!(info["pow"], "RandomX-LTR", "{info}");
    assert_eq!(
        info["pow_key"],
        json!(genesis().to_string()),
        "blocks 1 to 72 are keyed by genesis"
    );

    // Mine 101 blocks: the first coinbase becomes spendable. Past height 72 the key is block 64's id.
    node.call("generatetoaddress", json!([101, addr]));
    assert_eq!(node.call("getblockcount", json!([])), 101);
    let block64 = node.call("getblockhash", json!([64]));
    assert_eq!(
        node.call("getblockchaininfo", json!([]))["pow_key"],
        block64
    );

    // --- A plain spend at the minimum fee rate.
    let cb1 = utxo(&node, coinbase_txid(&node, 1), 0);
    let probe = sign(&key, std::slice::from_ref(&cb1), vec![key.out(50 * COIN)]);
    let vsize = probe.vsize();
    let original = sign(
        &key,
        std::slice::from_ref(&cb1),
        vec![key.out(50 * COIN - vsize)],
    );
    send(&node, &original).expect("original");

    // --- RBF: a replacement must pay more than everything it evicts, plus its own relay fee.
    let too_cheap = sign(
        &key,
        std::slice::from_ref(&cb1),
        vec![key.out(50 * COIN - vsize - 1)],
    );
    let err = send(&node, &too_cheap).unwrap_err();
    assert_eq!(err.code, -26, "{err:?}");
    assert!(err.message.contains("POL-6"), "{err:?}");
    let replacement = sign(
        &key,
        std::slice::from_ref(&cb1),
        vec![key.out(50 * COIN - 3 * vsize)],
    );
    send(&node, &replacement).expect("replacement");
    assert_eq!(mempool(&node), vec![replacement.txid().to_string()]);

    // --- CPFP: a low-fee parent and a high-fee child are mined together.
    let cb2 = utxo(&node, coinbase_txid(&node, 2), 0);
    // 2 units/vB parent, 1 unit/vB minimum, so it is accepted; the child pays 100 units/vB.
    let parent = sign(
        &key,
        std::slice::from_ref(&cb2),
        vec![key.out(50 * COIN - 2 * vsize)],
    );
    send(&node, &parent).expect("parent");
    let parent_out = (OutPoint::new(parent.txid(), 0), parent.outputs[0].clone());
    let child = sign(
        &key,
        std::slice::from_ref(&parent_out),
        vec![key.out(parent_out.1.value.units() - 100 * vsize)],
    );
    send(&node, &child).expect("child");
    let template = node.call("getblocktemplate", json!([]));
    let in_template: Vec<&str> = template["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["txid"].as_str().unwrap())
        .collect();
    let pos = |t: Txid| {
        in_template
            .iter()
            .position(|x| *x == t.to_string())
            .expect("in template")
    };
    assert!(
        pos(parent.txid()) < pos(child.txid()),
        "parent before child"
    );

    let mined = node.call("generatetoaddress", json!([1, addr]));
    let tip = mined[0].as_str().unwrap().to_owned();
    for t in [&replacement, &parent, &child] {
        let r = node.call(
            "getrawtransaction",
            json!([t.txid().to_string(), true, tip]),
        );
        assert_eq!(r["confirmations"], 1);
    }
    assert_eq!(mempool(&node), Vec::<String>::new());
    let block = node.call("getblock", json!([tip, 1]));
    assert_eq!(block["tx"].as_array().unwrap().len(), 4);

    // --- Graceful restart keeps the mempool.
    let cb3 = utxo(&node, coinbase_txid(&node, 3), 0);
    let pending = sign(&key, &[cb3], vec![key.out(50 * COIN - 10_000)]);
    send(&node, &pending).expect("pending");
    assert!(node.stop().success());
    assert!(
        !dir.path().join("regtest/.cookie").exists(),
        "cookie removed on exit"
    );
    node.restart(&[]);
    assert_eq!(node.call("getblockcount", json!([])), 102);
    assert_eq!(mempool(&node), vec![pending.txid().to_string()]);

    // --- Hard kill: the chain survives exactly.
    node.call("generatetoaddress", json!([20, addr]));
    let best = node.call("getbestblockhash", json!([]));
    node.kill9();
    node.restart(&[]);
    assert_eq!(node.call("getbestblockhash", json!([])), best);
    assert_eq!(node.call("getblockcount", json!([])), 122);
    // The UTXO set agrees: the spent coinbase is gone, an unspent one is there.
    assert!(
        node.call("gettxout", json!([coinbase_txid(&node, 1).to_string(), 0]))
            .is_null()
    );
    assert!(
        !node
            .call("gettxout", json!([coinbase_txid(&node, 10).to_string(), 0]))
            .is_null()
    );
    node.call("generatetoaddress", json!([1, addr]));

    // --- A forced reorg returns transactions to the mempool, and reconsider restores the chain.
    let cb4 = utxo(&node, coinbase_txid(&node, 4), 0);
    let reorged = sign(&key, &[cb4], vec![key.out(50 * COIN - 10_000)]);
    send(&node, &reorged).expect("reorged");
    let b = node.call("generatetoaddress", json!([1, addr]))[0].clone();
    assert_eq!(mempool(&node), Vec::<String>::new());
    node.call("invalidateblock", json!([b]));
    assert_eq!(mempool(&node), vec![reorged.txid().to_string()]);
    node.call("reconsiderblock", json!([b]));
    assert_eq!(node.call("getbestblockhash", json!([])), b);

    // --- A second node cannot open the same data directory.
    let second = Command::new(BIN)
        .args([
            "--network",
            "regtest",
            "--rpcport",
            &ltr_functional_tests::free_port().to_string(),
        ])
        .arg("--datadir")
        .arg(dir.path())
        .output()
        .expect("second");
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("in use by another process"));

    // --- The CLI.
    assert_eq!(cli(&node, &["getblockcount"]), (0, "124".to_owned()));
    assert_eq!(cli(&node, &["getblockhash", "0"]).1, genesis().to_string());
    let (code, _) = cli(&node, &["getblockhash", "100000"]);
    assert_eq!(code, 1, "RPC error exits 1");
    assert_eq!(cli(&node, &["stop"]).0, 0);
}

#[test]
fn prometheus_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let port = ltr_functional_tests::free_port();
    let node = Daemon::start(
        Path::new(BIN),
        dir.path(),
        &["--metricsport", &port.to_string()],
    );
    let addr = Address::from_lock(&TestKey::new(7).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    node.call("generatetoaddress", json!([3, addr]));
    let url = format!("http://127.0.0.1:{port}/metrics");
    let mut resp = ureq::get(&url).call().unwrap();
    let ctype = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(ctype.starts_with("text/plain; version=0.0.4"), "{ctype}");
    let body = resp.body_mut().read_to_string().unwrap();
    let value = |name: &str| -> String {
        body.lines()
            .find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(' ')))
            .unwrap_or_else(|| panic!("no {name} in\n{body}"))
            .to_owned()
    };
    assert_eq!(value("ltr_chain_height"), "3");
    assert_eq!(value("ltr_chain_headers"), "3");
    assert_eq!(value("ltr_chain_changes_total"), "3");
    assert_eq!(value("ltr_mempool_transactions"), "0");
    // Regtest blocks are at the pow limit: difficulty 1, three exact decimals as in the explorer.
    assert_eq!(value("ltr_chain_difficulty"), "1.000");
    assert_eq!(value("ltr_peers{direction=\"inbound\"}"), "0");
    assert!(
        body.contains("ltr_info{network=\"regtest\",version="),
        "{body}"
    );
    // Every sample's family has HELP and TYPE, and every value is a number.
    for line in body.lines().filter(|l| !l.starts_with('#')) {
        let (name, v) = line.rsplit_once(' ').unwrap();
        let family = name.split('{').next().unwrap();
        assert!(body.contains(&format!("# TYPE {family} ")), "{family}");
        assert!(v.parse::<f64>().is_ok(), "{line}");
    }
    // Only /metrics is served there.
    assert!(
        ureq::get(&format!("http://127.0.0.1:{port}/"))
            .call()
            .is_err()
    );
}

/// A write that fails, as on a full disk, stops the node with an error instead of retrying the
/// same block forever, and the data directory opens intact afterwards. Found by the chaos devnet
/// (`scripts/chaos.py`), where a capped node logged about 4,000 failed writes a second.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_stops_the_node_and_the_chain_survives() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let addr = Address::from_lock(&TestKey::new(9).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    node.call("generatetoaddress", json!([20, addr]));
    assert!(node.stop().success());
    let biggest = walk(&dir.path().join("regtest"))
        .into_iter()
        .map(|f| f.metadata().unwrap().len())
        .max()
        .unwrap();
    // Writes past the cap fail with EFBIG (SIGXFSZ ignored), as chaos.py's disk-full fault does.
    let wrapper = dir.path().join("capped.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ntrap '' XFSZ\nulimit -f {}\nexec '{BIN}' \"$@\"\n",
            (biggest + 8192) / 512 + 1
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut capped = Daemon::start(&wrapper, dir.path(), &[]);
    let mut mined = 0;
    while capped.rpc("generatetoaddress", json!([1, addr])).is_ok() {
        mined += 1;
        assert!(mined < 2_000, "the cap was never reached");
    }
    let status = capped.wait_exit();
    assert!(
        !status.success(),
        "a storage failure is an error exit: {status}"
    );
    let log = capped.log_text();
    assert!(log.contains("cannot write the chainstate"), "{log}");
    assert_eq!(
        log.matches("cannot write the chainstate").count(),
        1,
        "said once"
    );
    drop(capped);

    let node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    let height = node.call("getblockcount", json!([])).as_u64().unwrap();
    assert!(height >= 20, "the chain survived: {height}");
    node.call("generatetoaddress", json!([1, addr]));
    assert_eq!(
        node.call("getblockcount", json!([])).as_u64().unwrap(),
        height + 1
    );
}

/// Every file under `dir`.
#[cfg(target_os = "linux")]
fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[test]
fn sigterm_during_a_long_poll_exits_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = Daemon::start(Path::new(BIN), dir.path(), &[]);
    let addr = Address::from_lock(&TestKey::new(9).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    node.call("generatetoaddress", json!([1, addr]));
    let id = node.call("getblocktemplate", json!([]))["longpollid"]
        .as_str()
        .unwrap()
        .to_owned();
    // A miner's long-poll: it would wait up to 60 s for a change.
    let port = node.rpc_port();
    let cookie = dir.path().join("regtest/.cookie");
    let poll = std::thread::spawn(move || {
        let client = ltr_rpc::client::Client::with_cookie(
            &format!("http://127.0.0.1:{port}/"),
            &cookie,
            std::time::Duration::from_secs(120),
        );
        let _ = client.call("getblocktemplate", &[json!({ "longpollid": id })]);
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!poll.is_finished(), "the long-poll is waiting");
    let start = std::time::Instant::now();
    let status = node.terminate();
    assert!(status.success(), "{status}");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "exit took {:?}",
        start.elapsed()
    );
    poll.join().unwrap();
}

/// `--txindex`: `getrawtransaction` finds any confirmed transaction without a block hash, the index
/// survives a restart, and a node without it says how to get it.
#[test]
fn txindex_finds_any_confirmed_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let datadir = dir.path().join("n");
    let key = TestKey::new(1);
    let addr = Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let mut node = Daemon::start(Path::new(BIN), &datadir, &["--txindex"]);
    node.call("generatetoaddress", json!([101, addr]));
    let prev = utxo(&node, coinbase_txid(&node, 1), 0);
    let tx = sign(
        &key,
        std::slice::from_ref(&prev),
        vec![key.out(prev.1.value.units() - 10_000)],
    );
    send(&node, &tx).unwrap();
    let block = node.call("generatetoaddress", json!([1, addr]))[0].clone();
    let synced = || node.call("getindexinfo", json!([]))["txindex"]["synced"] == json!(true);
    ltr_functional_tests::wait_until("the index to catch up", 30, synced);
    assert_eq!(
        node.call("getindexinfo", json!([]))["txindex"]["best_block_height"],
        json!(102)
    );
    let found = node.call("getrawtransaction", json!([tx.txid().to_string(), true]));
    assert_eq!(found["blockhash"], block);
    assert_eq!(found["confirmations"], json!(1));
    let raw = node.call("getrawtransaction", json!([tx.txid().to_string()]));
    assert_eq!(raw, json!(hex::encode(tx.encode())));
    let cb = coinbase_txid(&node, 50);
    let found = node.call("getrawtransaction", json!([cb.to_string(), true]));
    assert_eq!(found["blockheight"], json!(50));
    let missing = node
        .rpc("getrawtransaction", json!([Txid::ZERO.to_string()]))
        .unwrap_err();
    assert!(
        missing
            .message
            .contains("no such mempool or blockchain transaction"),
        "{missing:?}"
    );

    // Without the flag: no index, and the error says how to get one.
    assert!(node.stop().success());
    node.restart(&[]);
    assert_eq!(node.call("getindexinfo", json!([])), json!({}));
    let e = node
        .rpc("getrawtransaction", json!([tx.txid().to_string()]))
        .unwrap_err();
    assert!(e.message.contains("--txindex"), "{e:?}");
    node.call("generatetoaddress", json!([2, addr]));

    // With it again: the saved index is used and catches up with the two new blocks.
    assert!(node.stop().success());
    node.restart(&["--txindex"]);
    ltr_functional_tests::wait_until("the index to catch up again", 30, || {
        node.call("getindexinfo", json!([]))["txindex"]["best_block_height"] == json!(104)
    });
    let found = node.call("getrawtransaction", json!([tx.txid().to_string(), true]));
    assert_eq!(found["confirmations"], json!(3));
}

/// Every filter header on the active chain from 0 to `height`, recomputed from the filters the
/// node serves, must equal the headers it serves ([P2P-20] 3).
fn check_filter_headers(node: &Daemon, height: u32) {
    use ltr_crypto::Hash256;
    use ltr_primitives::filter::{filter_hash, filter_header};
    let mut previous = Hash256::ZERO;
    for h in 0..=height {
        let hash = node.call("getblockhash", json!([h]));
        let f = node.call("getblockfilter", json!([hash]));
        let filter = hex::decode(f["filter"].as_str().unwrap()).unwrap();
        previous = filter_header(&filter_hash(&filter), &previous);
        assert_eq!(f["header"], json!(previous.to_string()), "height {h}");
    }
}

/// `--blockfilterindex` ([P2P-20]): a filter for every block holding the locks it creates and
/// spends, a header chain that follows the active chain through a reorganisation, and an index that
/// survives a restart.
#[test]
fn blockfilterindex_serves_a_filter_for_every_block() {
    use ltr_primitives::filter::{build, matches_any};
    let dir = tempfile::tempdir().unwrap();
    let datadir = dir.path().join("n");
    let keys = [TestKey::new(1), TestKey::new(2), TestKey::new(3)];
    let addr = |k: &TestKey| {
        Address::from_lock(&k.lock(), Network::Regtest)
            .unwrap()
            .to_string()
    };
    let mut node = Daemon::start(Path::new(BIN), &datadir, &["--blockfilterindex"]);
    node.call("generatetoaddress", json!([101, addr(&keys[0])]));
    // Block 102: a coinbase to key 3, and a payment from key 0 to key 1. Key 0's lock appears
    // only as a spent output.
    let prev = utxo(&node, coinbase_txid(&node, 1), 0);
    let tx = sign(
        &keys[0],
        std::slice::from_ref(&prev),
        vec![keys[1].out(prev.1.value.units() - 10_000)],
    );
    send(&node, &tx).unwrap();
    let block = node.call("generatetoaddress", json!([1, addr(&keys[2])]))[0].clone();
    let info = |n: &Daemon| n.call("getindexinfo", json!([]))["basic block filter index"].clone();
    ltr_functional_tests::wait_until("the filter index to catch up", 60, || {
        info(&node)["synced"] == json!(true)
    });
    assert_eq!(info(&node)["best_block_height"], json!(102));

    let f = node.call("getblockfilter", json!([block, "basic"]));
    let filter = hex::decode(f["filter"].as_str().unwrap()).unwrap();
    let hash: ltr_primitives::BlockHash = block.as_str().unwrap().parse().unwrap();
    let mut locks: Vec<Vec<u8>> = keys.iter().map(|k| k.lock().encode()).collect();
    locks.sort_unstable();
    assert_eq!(
        filter,
        build(&hash, &locks),
        "the three locks, nothing else"
    );
    for l in &locks {
        assert_eq!(
            matches_any(&filter, &hash, std::slice::from_ref(l)),
            Some(true)
        );
    }
    let stranger = TestKey::new(9).lock().encode();
    assert_eq!(matches_any(&filter, &hash, &[stranger]), Some(false));
    check_filter_headers(&node, 102);
    let e = node
        .rpc("getblockfilter", json!([block, "extended"]))
        .unwrap_err();
    assert!(e.message.contains("unknown filtertype"), "{e:?}");

    // A reorganisation: block 102 leaves the active chain, two others replace it.
    node.call("invalidateblock", json!([block]));
    let new = node.call("generatetoaddress", json!([2, addr(&keys[1])]));
    ltr_functional_tests::wait_until("the index to follow the reorganisation", 60, || {
        info(&node)["synced"] == json!(true) && info(&node)["best_block_height"] == json!(103)
    });
    check_filter_headers(&node, 103);
    // The old block's filter stays: it depends only on the block.
    assert_eq!(
        node.call("getblockfilter", json!([block]))["filter"],
        f["filter"]
    );
    assert_ne!(new[0], block);

    // Without the flag the RPC says so; with it again the saved index catches up.
    assert!(node.stop().success());
    node.restart(&[]);
    let e = node.rpc("getblockfilter", json!([block])).unwrap_err();
    assert!(e.message.contains("not enabled"), "{e:?}");
    node.call("generatetoaddress", json!([2, addr(&keys[0])]));
    assert!(node.stop().success());
    node.restart(&["--blockfilterindex"]);
    ltr_functional_tests::wait_until("the index to catch up after a restart", 60, || {
        info(&node)["best_block_height"] == json!(105)
    });
    check_filter_headers(&node, 105);
}

/// `--proxy` ([P2P-21]): shown by `getnetworkinfo`, and the node does not listen unless `--listen`.
#[test]
fn a_proxy_turns_listening_off_unless_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = Daemon::start(
        Path::new(BIN),
        &dir.path().join("n"),
        &["--proxy", "127.0.0.1:9"],
    );
    let info = node.call("getnetworkinfo", json!([]));
    assert_eq!(info["proxy"], json!("127.0.0.1:9"));
    assert_eq!(info["localaddress"], Value::Null, "{info}");
    assert!(node.stop().success());
    node.restart(&["--proxy", "127.0.0.1:9", "--listen"]);
    let info = node.call("getnetworkinfo", json!([]));
    assert!(info["localaddress"].is_string(), "{info}");
    assert!(node.stop().success());
    node.restart(&[]);
    assert_eq!(node.call("getnetworkinfo", json!([]))["proxy"], Value::Null);
}

/// Onion and I2P names ([P2P-22]): accepted by `--addnode` and the `addnode` RPC and shown by
/// name; a bad `--externalip` stops the node at start.
#[test]
fn onion_names_are_accepted_and_shown_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let onion = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
    let i2p = format!("{}.b32.i2p", "a".repeat(52));
    let node = Daemon::start(
        Path::new(BIN),
        &dir.path().join("n"),
        &[
            "--addnode",
            &format!("{onion}:47333"),
            "--externalip",
            onion,
        ],
    );
    node.call("addnode", json!([i2p, "add"]));
    let added: Vec<String> = node
        .call("getaddednodeinfo", json!([]))
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["addednode"].as_str().unwrap().to_owned())
        .collect();
    let port = Network::Regtest.default_p2p_port();
    assert!(added.contains(&format!("{onion}:47333")), "{added:?}");
    assert!(added.contains(&format!("{i2p}:{port}")), "{added:?}");
    let e = node
        .rpc("addnode", json!(["nosuch.onion", "add"]))
        .unwrap_err();
    assert!(e.message.contains("not an ip:port"), "{e:?}");
    drop(node);

    let out = Command::new(BIN)
        .args(["--network", "regtest", "--datadir"])
        .arg(dir.path().join("m"))
        .args(["--externalip", "1.2.3.4"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not an onion or I2P name"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The configuration file: `<datadir>/lataris.toml` is read by default, a `[regtest]` table applies on
/// regtest, the environment and the command line win over it, and a mistake stops the node at start.
#[test]
fn configuration_file() {
    let dir = tempfile::tempdir().unwrap();
    let datadir = dir.path().join("n");
    std::fs::create_dir_all(&datadir).unwrap();
    std::fs::write(
        datadir.join("lataris.toml"),
        "maxconnections = 5\nmempool-save-interval = 0\n[regtest]\ntxindex = true\n[devnet]\nmaxconnections = 99\n",
    )
    .unwrap();
    let mut node = Daemon::start(Path::new(BIN), &datadir, &[]);
    assert!(
        node.call("getindexinfo", json!([]))["txindex"]["synced"].is_boolean(),
        "txindex comes from the [regtest] table"
    );
    assert!(node.stop().success());

    // The environment wins over the file.
    let mut node =
        Daemon::start_with_env(Path::new(BIN), &datadir, &[], &[("LTR_TXINDEX", "false")]);
    assert_eq!(node.call("getindexinfo", json!([])), json!({}));
    assert!(node.stop().success());

    // A typo stops the node with a message naming the key.
    std::fs::write(datadir.join("lataris.toml"), "maxconections = 5\n").unwrap();
    let out = Command::new(BIN)
        .args(["--network", "regtest", "--datadir"])
        .arg(&datadir)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("unknown setting `maxconections`"), "{err}");
    // An explicit --conf that is missing is an error too.
    let out = Command::new(BIN)
        .args([
            "--network",
            "regtest",
            "--conf",
            "/nonexistent/lataris.toml",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn dumptxoutset_and_an_untrusted_snapshot_is_refused() {
    // covers: [CHAIN-6]
    let dir = tempfile::tempdir().unwrap();
    let addr = Address::from_lock(&TestKey::new(1).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let mut a = Daemon::start(Path::new(BIN), &dir.path().join("a"), &[]);
    a.call("generatetoaddress", json!([20, addr]));
    let info = a.call("gettxoutsetinfo", json!([]));
    // Written only inside the node's data directory: a path elsewhere is refused.
    let outside = dir.path().join("utxo.dat");
    let e = a
        .rpc("dumptxoutset", json!([outside.to_str().unwrap()]))
        .unwrap_err();
    assert_eq!(e.code, -8, "{e:?}");
    assert!(!outside.exists());
    let d = a.call("dumptxoutset", json!(["utxo.dat"]));
    let file = dir.path().join("a").join("regtest").join("utxo.dat");
    assert_eq!(d["txoutset_hash"], info["hash_serialized"]);
    assert_eq!(d["base_height"], json!(20));
    assert!(file.exists());
    let states = a.call("getchainstates", json!([]));
    assert_eq!(states["chainstates"].as_array().unwrap().len(), 1);
    assert!(a.stop().success());

    // Regtest's table of trusted snapshots is empty, as main's and devnet's are.
    let mut b = Daemon::start(Path::new(BIN), &dir.path().join("b"), &[]);
    let e = b
        .rpc("loadtxoutset", json!([file.to_str().unwrap()]))
        .unwrap_err();
    assert!(e.message.contains("not in this release's table"), "{e:?}");
    assert_eq!(b.call("getblockcount", json!([])), json!(0));
    assert!(b.stop().success());
}

/// `lataris-cli rpcauth <name> <role>`: `(password, --rpcauth option)`.
fn new_rpc_user(name: &str, role: &str) -> (String, String) {
    let out = Command::new(CLI)
        .args(["rpcauth", name, role])
        .output()
        .expect("run cli");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let label = lines
        .iter()
        .position(|l| l.starts_with("# Password"))
        .unwrap();
    let option = lines
        .iter()
        .find(|l| l.starts_with("--rpcauth="))
        .unwrap()
        .to_string();
    (lines[label + 1].to_owned(), option)
}

/// `lataris-cli` as `user` against `node`: `(exit code, stdout, stderr)`.
fn cli_as(node: &Daemon, user: &str, password: &str, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(CLI)
        .args([
            "--network",
            "regtest",
            "--rpcport",
            &node.rpc_port().to_string(),
        ])
        .args(["--rpcuser", user, "--rpcpassword", password])
        .args(args)
        .output()
        .expect("run cli");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    )
}

#[test]
fn rpc_users_made_by_the_cli_call_only_their_roles_methods() {
    let dir = tempfile::tempdir().unwrap();
    let (explorer_pw, explorer) = new_rpc_user("explorer", "read");
    let (pool_pw, pool) = new_rpc_user("pool", "mining");
    // Both in the configuration file, as a deployment writes them; the command line is tested
    // in `config_file`.
    let conf = dir.path().join("lataris.toml");
    let [e, p] = [&explorer, &pool].map(|o| o.strip_prefix("--rpcauth=").unwrap());
    std::fs::write(&conf, format!("[regtest]\nrpcauth = [\"{e}\", \"{p}\"]\n")).unwrap();
    let conf_arg = format!("--conf={}", conf.display());
    let node = Daemon::start(Path::new(BIN), &dir.path().join("n"), &[&conf_arg]);
    let addr = Address::from_lock(&TestKey::new(1).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    // The cookie keeps every method.
    node.call("generatetoaddress", json!([3, addr]));

    let (code, out, _) = cli_as(&node, "explorer", &explorer_pw, &["getblockcount"]);
    assert_eq!((code, out.as_str()), (0, "3"));
    let (code, _, err) = cli_as(
        &node,
        "explorer",
        &explorer_pw,
        &["generatetoaddress", "1", &addr],
    );
    assert_eq!(code, 1);
    assert!(
        err.contains("-32001") && err.contains("method not allowed for this user"),
        "{err}"
    );
    let (code, _, err) = cli_as(&node, "explorer", &explorer_pw, &["stop"]);
    assert!(code == 1 && err.contains("-32001"), "{err}");
    let (code, out, _) = cli_as(&node, "pool", &pool_pw, &["getblocktemplate"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("\"height\": 4"), "{out}");
    let (code, _, err) = cli_as(&node, "pool", &pool_pw, &["sendrawtransaction", "00"]);
    assert!(code == 1 && err.contains("-32001"), "{err}");
    // Wrong or swapped passwords are refused.
    assert_ne!(cli_as(&node, "explorer", &pool_pw, &["getblockcount"]).0, 0);
    assert_ne!(cli_as(&node, "pool", "wrong", &["getblockcount"]).0, 0);
    assert_eq!(
        node.call("getblockcount", json!([])),
        json!(3),
        "nothing mined"
    );
    let log = node.log_text();
    assert!(
        log.contains("method not allowed for this user"),
        "the refusal is logged"
    );
    assert!(!log.contains(&explorer_pw) && !log.contains(&pool_pw));
}

#[test]
fn bad_rpcauth_users_stop_the_node_before_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (_, user) = new_rpc_user("explorer", "read");
    let value = user.strip_prefix("--rpcauth=").unwrap();
    let (_, other) = new_rpc_user("explorer", "mining");
    for (args, needle) in [
        (vec![user.clone(), other.clone()], "given more than once"),
        (
            vec![format!("--rpcauth={}", value.replace(":read:", ":root:"))],
            "unknown role",
        ),
        (
            vec![format!("--rpcauth={}", value.split('$').next().unwrap())],
            "'$'",
        ),
        (
            vec![
                user.clone(),
                "--rpcuser=explorer".into(),
                "--rpcpassword=x".into(),
            ],
            "already --rpcuser",
        ),
    ] {
        let d = dir.path().join(needle.replace(['\'', ' ', '$'], "_"));
        std::fs::create_dir_all(&d).unwrap();
        let out = Command::new(BIN)
            .args(["--network", "regtest", "--rpcport", "1", "--p2pport", "1"])
            .arg("--datadir")
            .arg(&d)
            .args(&args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?} started");
        assert!(err.contains(needle), "{args:?}: {err}");
        assert!(!d.join("regtest").join(".cookie").exists());
    }
}
