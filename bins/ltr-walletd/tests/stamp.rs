//! File stamps end to end on regtest (docs/WALLET.md, "File stamps"): `ltr-wallet-cli stamp`
//! through a real ltr-walletd, mined by a real node, then `verify-stamp` against the node and
//! against an explorer's API; a changed file is not found.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Network};
use ltr_rpc::client::{Client, ClientError};
use serde_json::{Value, json};

const PW: &str = "correct horse battery staple";
const WAIT: Duration = Duration::from_secs(60);

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A regtest node in this process, served over HTTP with the real router and cookie.
struct TestNode {
    node: Arc<Node>,
    datadir: PathBuf,
    url: String,
    rt: tokio::runtime::Runtime,
}

impl TestNode {
    fn start(datadir: &Path) -> Self {
        let node =
            Arc::new(Node::open(NodeConfig::new(datadir.to_owned(), Network::Regtest)).unwrap());
        let auth = Arc::new(ltr_rpc::Auth::create_cookie(node.dir()).unwrap());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let app = ltr_rpc::router(
            Arc::clone(&node),
            None,
            auth,
            Arc::new(tokio::sync::Notify::new()),
        );
        rt.spawn(axum::serve(listener, app).into_future());
        Self {
            node,
            datadir: datadir.to_owned(),
            url,
            rt,
        }
    }

    fn mine(&self, n: u32, to: &str) {
        let lock = Address::parse_for(to, Network::Regtest).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }

    fn cookie(&self) -> PathBuf {
        self.node.dir().join(ltr_rpc::auth::COOKIE_FILE)
    }
}

/// ltr-walletd as a process.
struct Walletd {
    dir: PathBuf,
    port: u16,
    child: Child,
    log: PathBuf,
}

impl Walletd {
    fn start(node: &TestNode, dir: &Path) -> Self {
        let port = free_port();
        std::fs::create_dir_all(dir).unwrap();
        let log = dir.with_extension("log");
        let child = Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
            .args(["--network", "regtest", "--datadir"])
            .arg(&node.datadir)
            .arg("--walletdir")
            .arg(dir)
            .args(["--rpcport", &port.to_string(), "--node-url", &node.url])
            .args(["--poll-ms", "100"])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let w = Self {
            dir: dir.to_owned(),
            port,
            child,
            log,
        };
        let start = Instant::now();
        while w.call("getwalletinfo", &json!([])).is_err() {
            assert!(
                start.elapsed() < WAIT,
                "ltr-walletd did not start:\n{}",
                w.log_text()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        w
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn call(&self, method: &str, params: &Value) -> Result<Value, ClientError> {
        Client::with_cookie(
            &format!("http://127.0.0.1:{}/", self.port),
            &self.dir.join(".cookie"),
            Duration::from_secs(120),
        )
        .request(method, params)
    }

    fn ok(&self, method: &str, params: &Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}\nlog:\n{}", self.log_text()))
    }

    fn wait_synced(&self, height: u32) {
        let start = Instant::now();
        loop {
            let info = self.ok("getwalletinfo", &json!([]));
            if info["synced_height"] == json!(height) {
                return;
            }
            assert!(start.elapsed() < WAIT, "sync to {height}: {info}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Walletd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"))
        .args(["--network", "regtest"])
        .args(args)
        .env_remove("LTR_WALLET_PASSWORD")
        .env_remove("LTR_NODE_URL")
        .env_remove("LTR_NODE_COOKIE")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

fn ok_json(o: &Output) -> Value {
    assert!(
        o.status.success(),
        "failed: {}\n{}",
        text(o),
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_str(&text(o)).unwrap_or_else(|_| panic!("not JSON: {}", text(o)))
}

/// A stand-in explorer serving `/api/stamp/<digest>` and `/api/tx/<txid>` in the format of
/// docs/EXPLORER.md, from the node's own view: what the command line reads, checked here;
/// the explorer's side of the same answers is checked in bins/ltr-explorer/tests/stamps.rs.
fn fake_explorer(node: &TestNode, txid: String, vout: u32) -> String {
    use axum::extract::{Path as P, State};
    use axum::routing::get;
    type St = State<(Arc<Node>, String, u32)>;
    async fn stamp_route(State((node, txid, vout)): St, P(digest): P<String>) -> axum::Json<Value> {
        let st = node.state();
        let tip = st.chain.height();
        let mut stamps = Vec::new();
        for h in 0..=tip {
            let hash = st.chain.block_hash(h).unwrap();
            let block = st.chain.read_block(&hash).unwrap().unwrap();
            for tx in &block.txs {
                if let Some((n, d)) = ltr_primitives::stamp::first_in(tx)
                    && d.to_string() == digest
                {
                    assert_eq!((tx.txid().to_string(), n), (txid.clone(), vout));
                    stamps.push(json!({
                        "txid": tx.txid().to_string(), "vout": n, "confirmed": true,
                        "block_height": h, "block_hash": hash.to_string(),
                        "block_time": block.header.time, "confirmations": tip - h + 1,
                    }));
                }
            }
        }
        axum::Json(json!({ "digest": digest, "found": !stamps.is_empty(), "stamps": stamps }))
    }
    async fn tx_route(State((node, _, _)): St, P(txid): P<String>) -> axum::response::Response {
        use axum::response::IntoResponse;
        let st = node.state();
        let tip = st.chain.height();
        for h in 0..=tip {
            let hash = st.chain.block_hash(h).unwrap();
            let block = st.chain.read_block(&hash).unwrap().unwrap();
            if let Some(tx) = block.txs.iter().find(|t| t.txid().to_string() == txid) {
                let vout: Vec<Value> = tx
                    .outputs
                    .iter()
                    .enumerate()
                    .map(|(n, o)| json!({ "n": n, "value": o.value.units(),
                        "lock": { "version": o.lock.version, "program": hex::encode(&o.lock.program) } }))
                    .collect();
                return axum::Json(json!({
                    "txid": txid, "vout": vout,
                    "status": { "confirmed": true, "block_hash": hash.to_string(), "block_height": h,
                                "block_time": block.header.time, "confirmations": tip - h + 1 },
                }))
                .into_response();
            }
        }
        (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": "no transaction" })),
        )
            .into_response()
    }
    let app = axum::Router::new()
        .route("/api/stamp/{digest}", get(stamp_route))
        .route("/api/tx/{txid}", get(tx_route))
        .with_state((Arc::clone(&node.node), txid, vout));
    let listener = node
        .rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    node.rt.spawn(axum::serve(listener, app).into_future());
    url
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn a_file_is_stamped_mined_and_verified_and_a_changed_file_is_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let wdir = tmp.path().join("wallet");
    let w = Walletd::start(&node, &wdir);
    w.ok("createwallet", &json!({ "password": PW }));
    let addr = w
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(110, &addr);
    w.wait_synced(110);

    let file = tmp.path().join("contract.pdf");
    std::fs::write(&file, b"%PDF-1.7 the signed contract, page 1 of 1").unwrap();
    let file_s = file.to_str().unwrap();
    let port = w.port.to_string();
    let wdir_s = wdir.to_str().unwrap();
    let stamp = |extra: &[&str]| {
        let mut a = vec!["--walletdir", wdir_s, "stamp", file_s, "--rpcport", &port];
        a.extend_from_slice(extra);
        cli(&a)
    };

    // Locked: refused, nothing sent (the unlock rules of a payment).
    let locked = stamp(&["--fee-rate", "2"]);
    assert!(!locked.status.success());
    assert!(
        String::from_utf8_lossy(&locked.stderr).contains("locked"),
        "{}",
        String::from_utf8_lossy(&locked.stderr)
    );
    w.ok("unlock", &json!([PW, 600]));

    // Stamped: the txid and the fee.
    let sent = ok_json(&stamp(&["--fee-rate", "2"]));
    let txid = sent["txid"].as_str().unwrap().to_owned();
    let digest = ltr_primitives::stamp::digest(&std::fs::read(&file).unwrap()).to_string();
    assert_eq!(sent["digest"], json!(digest));
    assert_eq!(sent["fee_rate"], 2);
    let fee = sent["fee_units"].as_u64().unwrap();
    assert!(
        fee > 0 && fee >= sent["vsize"].as_u64().unwrap() * 2,
        "{sent}"
    );
    let vout = u32::try_from(sent["vout"].as_u64().unwrap()).unwrap();
    // In the node's mempool, as a standard transaction carrying the 37-byte stamp.
    let pool = node.node.state();
    let tx = &pool
        .mempool
        .get(&txid.parse().unwrap())
        .expect("in the mempool")
        .tx;
    let carrier = &tx.outputs[usize::try_from(vout).unwrap()];
    assert_eq!(carrier.value.units(), 0);
    assert_eq!(carrier.lock.version, 0);
    assert_eq!(
        hex::encode(&carrier.lock.program),
        sent["payload"].as_str().unwrap()
    );
    assert_eq!(carrier.lock.program.len(), 37);
    assert_eq!(
        tx.outputs
            .iter()
            .filter(|o| o.lock.is_unspendable())
            .count(),
        1
    );
    drop(pool);

    // The same file again: the same request, nothing new sent.
    let again = ok_json(&stamp(&["--fee-rate", "2"]));
    assert_eq!(again["txid"], json!(txid));
    assert_eq!(again["repeated"], true);
    assert_eq!(node.node.state().mempool.len(), 1);

    // On the node before it is mined: found, 0 confirmations.
    let cookie = node.cookie();
    let cookie_s = cookie.to_str().unwrap();
    let verify_node = |f: &str, extra: &[&str]| {
        let mut a = vec![
            "verify-stamp",
            f,
            "--node-url",
            &node.url,
            "--node-cookie",
            cookie_s,
            "--txid",
            &txid,
        ];
        a.extend_from_slice(extra);
        cli(&a)
    };
    let pending = verify_node(file_s, &[]);
    assert!(
        pending.status.success(),
        "{}",
        String::from_utf8_lossy(&pending.stderr)
    );
    assert!(
        text(&pending).starts_with("found, 0 confirmations"),
        "{}",
        text(&pending)
    );
    // Not yet in a block is not yet proof of a time: --min-confirmations 1 says so (exit 1).
    let too_few = verify_node(file_s, &["--min-confirmations", "1"]);
    assert_eq!(too_few.status.code(), Some(1));
    assert!(text(&too_few).starts_with("found, 0 confirmations"));
    assert!(
        text(&too_few).contains("fewer than 1"),
        "{}",
        text(&too_few)
    );

    // Mined: found, with the block, its time and the confirmations.
    node.mine(1, &addr);
    w.wait_synced(111);
    let hash = node.node.state().chain.block_hash(111).unwrap().to_string();
    let found = ok_json(&verify_node(file_s, &["--blockhash", &hash, "--json"]));
    assert_eq!(found["found"], true);
    assert_eq!(found["confirmations"], 1);
    assert_eq!(found["stamp"]["block_height"], 111);
    assert_eq!(found["stamp"]["block_hash"], json!(hash));
    assert_eq!(found["stamp"]["vout"], vout);
    node.mine(2, &addr);
    w.wait_synced(113);
    let three = verify_node(file_s, &["--blockhash", &hash]);
    assert!(three.status.success());
    let shown = text(&three);
    assert!(shown.starts_with("found, 3 confirmations"), "{shown}");
    assert!(shown.contains("block   111"), "{shown}");
    let enough = verify_node(file_s, &["--blockhash", &hash, "--min-confirmations", "3"]);
    assert!(enough.status.success(), "{}", text(&enough));
    let short = verify_node(file_s, &["--blockhash", &hash, "--min-confirmations", "4"]);
    assert_eq!(short.status.code(), Some(1));
    assert!(text(&short).starts_with("found, 3 confirmations"));
    let short_json = verify_node(
        file_s,
        &["--blockhash", &hash, "--min-confirmations", "4", "--json"],
    );
    assert_eq!(short_json.status.code(), Some(1));
    let j: Value = serde_json::from_str(&text(&short_json)).unwrap();
    assert_eq!(
        (j["found"].clone(), j["enough"].clone()),
        (json!(true), json!(false))
    );
    // Without the block hash a node without --txindex cannot look a mined transaction up: it
    // says so rather than "not found", with exit status 2 (the check could not be done).
    let no_index = verify_node(file_s, &[]);
    assert_eq!(no_index.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&no_index.stderr).contains("--txindex"),
        "{}",
        String::from_utf8_lossy(&no_index.stderr)
    );

    // A changed file is not found (exit status 1).
    let changed = tmp.path().join("changed.pdf");
    std::fs::write(&changed, b"%PDF-1.7 the signed contract, page 1 of 2").unwrap();
    let changed_s = changed.to_str().unwrap();
    let miss = verify_node(changed_s, &["--blockhash", &hash]);
    assert_eq!(miss.status.code(), Some(1));
    assert!(text(&miss).starts_with("not found"), "{}", text(&miss));

    // Through an explorer's API: by digest and by txid; the changed file is not found there either.
    let explorer = fake_explorer(&node, txid.clone(), vout);
    let by_digest = ok_json(&cli(&[
        "verify-stamp",
        file_s,
        "--explorer",
        &explorer,
        "--json",
    ]));
    assert_eq!(by_digest["found"], true);
    assert_eq!(by_digest["stamp"]["txid"], json!(txid));
    assert_eq!(by_digest["confirmations"], 3);
    let by_txid = ok_json(&cli(&[
        "verify-stamp",
        file_s,
        "--explorer",
        &explorer,
        "--txid",
        &txid,
        "--json",
    ]));
    assert_eq!(by_txid["stamp"]["block_height"], 111);
    let miss = cli(&["verify-stamp", changed_s, "--explorer", &explorer]);
    assert_eq!(miss.status.code(), Some(1));
    assert!(text(&miss).starts_with("not found"));
    let miss = cli(&[
        "verify-stamp",
        changed_s,
        "--explorer",
        &explorer,
        "--txid",
        &txid,
    ]);
    assert_eq!(miss.status.code(), Some(1));
    // An explorer on another machine over plain HTTP is refused (HTTPS only, except loopback).
    let far = cli(&["verify-stamp", file_s, "--explorer", "http://192.0.2.1"]);
    assert_eq!(far.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&far.stderr).contains("https"));
    // A file that cannot be read: the check could not be done (2), not "not found".
    let gone = tmp.path().join("missing.pdf");
    let unread = verify_node(gone.to_str().unwrap(), &["--blockhash", &hash]);
    assert_eq!(unread.status.code(), Some(2));

    // The wallet's own record: confirmed, and it paid only the fee.
    let hist = w.ok("gettransaction", &json!([txid]));
    assert_eq!(hist["confirmations"], 3, "{hist}");
    assert_eq!(hist["fee_units"].as_u64(), Some(fee), "{hist}");

    // A stamp whose transaction was cancelled (replaced by a payment to the wallet itself):
    // stamping the file again does not claim it is stamped. The node refuses the old
    // transaction, and the command says so, names --request-id and fails.
    let draft = tmp.path().join("draft.txt");
    std::fs::write(&draft, b"a draft stamped and then cancelled").unwrap();
    let draft_s = draft.to_str().unwrap();
    let stamp_draft = |extra: &[&str]| {
        let mut a = vec!["--walletdir", wdir_s, "stamp", draft_s, "--rpcport", &port];
        a.extend_from_slice(extra);
        cli(&a)
    };
    let first = ok_json(&stamp_draft(&["--fee-rate", "2"]));
    let draft_txid = first["txid"].as_str().unwrap().to_owned();
    w.ok("cancelpayment", &json!([draft_txid, 20]));
    let again = stamp_draft(&["--fee-rate", "2"]);
    let err = String::from_utf8_lossy(&again.stderr).into_owned();
    assert!(!again.status.success(), "{err}\n{}", text(&again));
    assert!(err.contains(&draft_txid), "{err}");
    assert!(err.contains("could not be sent again"), "{err}");
    assert!(err.contains("--request-id"), "{err}");
    assert!(!err.contains("already stamped"), "{err}");
    // The same file with other options: the automatic request_id is taken, and the message
    // says how to stamp it again.
    let other = stamp_draft(&["--fee-rate", "3"]);
    let err = String::from_utf8_lossy(&other.stderr).into_owned();
    assert!(!other.status.success());
    assert!(err.contains("other options"), "{err}");
    assert!(err.contains("--request-id"), "{err}");
    // A new request_id stamps it again.
    let restamp = ok_json(&stamp_draft(&[
        "--fee-rate",
        "2",
        "--request-id",
        "draft-2",
    ]));
    assert_ne!(restamp["txid"], json!(draft_txid));
    assert!(restamp.get("repeated").is_none(), "{restamp}");

    // A reorganisation takes the stamp's block off the active chain: asked with that block's
    // hash, the node still has the transaction there, but the command does not call it found
    // (exit 2, the block is not on the active chain). Without the hash, the node finds it back
    // in its mempool: found, 0 confirmations.
    let stale = node.node.state().chain.block_hash(111).unwrap();
    node.node.invalidate_block(stale).unwrap();
    let reorged = verify_node(file_s, &["--blockhash", &hash]);
    let err = String::from_utf8_lossy(&reorged.stderr).into_owned();
    assert_eq!(reorged.status.code(), Some(2), "{err}\n{}", text(&reorged));
    assert!(err.contains("not on the active chain"), "{err}");
    assert!(!text(&reorged).starts_with("found"), "{}", text(&reorged));
    let back = verify_node(file_s, &[]);
    assert!(
        back.status.success(),
        "{}",
        String::from_utf8_lossy(&back.stderr)
    );
    assert!(
        text(&back).starts_with("found, 0 confirmations"),
        "{}",
        text(&back)
    );
}
