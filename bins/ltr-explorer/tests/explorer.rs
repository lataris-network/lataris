//! The explorer against a real node and RPC server (regtest, in-process): indexing payments,
//! the mempool, a reorganisation checked against a fresh rebuild, and the HTTP layer.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_explorer::index::{AddrCursor, Index};
use ltr_explorer::node::NodeClient;
use ltr_explorer::serve::{ConnLimits, serve};
use ltr_explorer::sync::{accept_block, sync_once, unix_now, verify_block};
use ltr_explorer::{Explorer, ExplorerError, api};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, COIN, Network, OutPoint, Transaction, TxOut, Txid};
use ltr_rpc::Auth;
use ltr_rpc::client::Client;
use serde_json::{Value, json};
use tokio::sync::Notify;

struct Server {
    rt: tokio::runtime::Runtime,
    url: String,
    node: Arc<Node>,
    dir: tempfile::TempDir,
}

impl Server {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("tmp");
        let node = Arc::new(
            Node::open(NodeConfig::new(dir.path().join("node"), Network::Regtest)).expect("node"),
        );
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let auth = Arc::new(Auth::user_password("u", "p"));
        let app = ltr_rpc::router(Arc::clone(&node), None, auth, Arc::new(Notify::new()));
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("bind");
        let url = format!("http://{}/", listener.local_addr().expect("addr"));
        rt.spawn(async move { axum::serve(listener, app).await });
        Self { rt, url, node, dir }
    }

    fn new_explorer(&self, name: &str) -> Explorer {
        let index = Index::open(
            &self.dir.path().join(format!("{name}.redb")),
            ltr_consensus::params(Network::Regtest),
        )
        .expect("index");
        let client = Client::with_user(&self.url, "u", "p", Duration::from_secs(30));
        Explorer::new(
            ltr_consensus::params(Network::Regtest),
            index,
            NodeClient::new(client),
        )
    }

    fn explorer(&self, name: &str) -> Arc<Explorer> {
        Arc::new(self.new_explorer(name))
    }

    fn mine(&self, n: u32, key: &TestKey) {
        self.node.generate(n, &key.lock(), 1_000_000).expect("mine");
    }

    fn coinbase(&self, height: u32) -> Txid {
        let st = self.node.state();
        let hash = st.chain.block_hash(height).expect("height");
        st.chain
            .read_block(&hash)
            .expect("read")
            .expect("block")
            .txs[0]
            .txid()
    }
}

fn sync(ex: &Explorer) -> ltr_explorer::sync::Round {
    sync_once(ex, &AtomicBool::new(false)).expect("sync")
}

fn addr(key: &TestKey) -> String {
    Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string()
}

fn pay(s: &Server, from: &TestKey, coinbase_height: u32, outputs: Vec<TxOut>) -> Transaction {
    let prev = TxOut {
        value: ltr_primitives::Amount::from_units(50 * COIN),
        lock: from.lock(),
    };
    let mut tx = spend(&[OutPoint::new(s.coinbase(coinbase_height), 0)], outputs);
    sign_p2pqh(&mut tx, 0, from, &[prev], s.node.params().genesis_hash);
    s.node.submit_tx(tx.clone()).expect("accepted");
    tx
}

/// What two indexes must agree on.
fn fingerprint(ex: &Explorer, keys: &[&TestKey]) -> Value {
    let summary = ex.summary().unwrap();
    let addrs: Vec<Value> = keys
        .iter()
        .map(|k| {
            let mut a = ex.address(&addr(k), None).unwrap();
            a["pending"] = json!(null);
            a
        })
        .collect();
    json!({
        "tip": summary["tip"],
        "supply": summary["supply"],
        "blocks": ex.blocks(None, 100).unwrap(),
        "addresses": addrs,
    })
}

#[test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one scenario, step by step
fn indexes_payments_and_survives_a_reorg() {
    let s = Server::start();
    let (a, b, c) = (TestKey::new(1), TestKey::new(2), TestKey::new(3));
    s.mine(101, &a);
    let ex = s.explorer("main");
    let round = sync(&ex);
    assert_eq!(round.connected, 102, "genesis and 101 blocks");
    assert!(ex.is_synced());
    assert_eq!(ex.index.tip().unwrap().unwrap().0, 101);

    // A payment from a's first coinbase to b, with change: first in the mempool.
    let tx = pay(&s, &a, 1, vec![b.out(30 * COIN), a.out(20 * COIN - 10_000)]);
    let txid = tx.txid().to_string();
    sync(&ex);
    let t = ex.tx(&txid).unwrap();
    assert_eq!(t["status"]["confirmed"], false);
    assert_eq!(t["fee"], 10_000);
    assert_eq!(t["vin"][0]["value"], 50 * COIN);
    assert_eq!(t["vin"][0]["lock"]["address"], addr(&a));
    assert_eq!(t["vout"][0]["lock"]["address"], addr(&b));
    let pending = ex.address(&addr(&b), None).unwrap();
    assert_eq!(pending["balance"], 0);
    assert_eq!(pending["pending"][0]["received"], 30 * COIN);
    let pool = ex.mempool_json();
    assert_eq!(pool["count"], 1);
    assert_eq!(pool["txs"][0]["txid"], txid);
    // The coinbase it spends shows the pending spend.
    let cb = ex.tx(&s.coinbase(1).to_string()).unwrap();
    assert_eq!(cb["vout"][0]["spent_by"]["txid"], txid);
    assert_eq!(cb["vout"][0]["spent_by"]["confirmed"], false);

    // Mined in block 102.
    s.mine(1, &a);
    sync(&ex);
    let t = ex.tx(&txid).unwrap();
    assert_eq!(t["status"]["confirmed"], true);
    assert_eq!(t["status"]["block_height"], 102);
    assert_eq!(t["status"]["confirmations"], 1);
    let block = ex.block("102", 0).unwrap();
    assert_eq!(block["tx_count"], 2);
    assert_eq!(block["fees"], 10_000);
    assert_eq!(block["reward"], 50 * COIN + 10_000);
    assert_eq!(block["txs"][1]["txid"], txid);
    assert_eq!(block["txs"][1]["fee"], 10_000);
    assert_eq!(block["txs"][0]["coinbase"], true);
    assert_eq!(
        ex.block(block["hash"].as_str().unwrap(), 0).unwrap()["height"],
        102
    );
    let bs = ex.address(&addr(&b), None).unwrap();
    assert_eq!(
        (&bs["balance"], &bs["tx_count"], &bs["utxo_count"]),
        (&json!(30 * COIN), &json!(1), &json!(1))
    );
    assert_eq!(bs["txs"][0]["txid"], txid);
    assert_eq!(bs["utxos"][0]["value"], 30 * COIN);
    let as_ = ex.address(&addr(&a), None).unwrap();
    let a_received = 102 * 50 * COIN + 10_000 + 20 * COIN - 10_000;
    assert_eq!(as_["received"], a_received);
    assert_eq!(as_["sent"], 50 * COIN);
    assert_eq!(as_["balance"], a_received - 50 * COIN);
    assert_eq!(as_["tx_count"], 103, "102 coinbases and the payment");
    assert_eq!(as_["pages"], 5);
    // Keyed paging (review finding M11): older cursors walk the whole history once, newest
    // first, at the cost of a page however deep; newer cursors walk back to the same pages.
    let cursor = |v: &Value, side: &str| -> Option<(u32, u32)> {
        let (h, p) = v[side].as_str()?.split_once('.')?;
        Some((h.parse().ok()?, p.parse().ok()?))
    };
    let mut pages = vec![as_.clone()];
    while let Some((h, p)) = cursor(pages.last().unwrap(), "older") {
        pages.push(
            ex.address(&addr(&a), Some(AddrCursor::Older(h, p)))
                .unwrap(),
        );
    }
    assert_eq!(pages.len(), 5);
    let all: Vec<(u64, String)> = pages
        .iter()
        .flat_map(|p| p["txs"].as_array().unwrap().clone())
        .map(|t| {
            (
                t["height"].as_u64().unwrap(),
                t["txid"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(all.len(), 103);
    assert!(all.windows(2).all(|w| w[0].0 >= w[1].0), "newest first");
    assert_eq!(
        all.iter()
            .map(|t| &t.1)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        103,
        "each transaction once"
    );
    assert!(as_["newer"].is_null(), "nothing newer than the first page");
    assert!(pages[4]["older"].is_null(), "nothing older than the last");
    let (h, p) = cursor(&pages[4], "newer").unwrap();
    let back = ex
        .address(&addr(&a), Some(AddrCursor::Newer(h, p)))
        .unwrap();
    for side in ["txs", "older", "newer"] {
        assert_eq!(back[side], pages[3][side], "{side}");
    }
    assert_eq!(ex.summary().unwrap()["supply"], 102 * 50 * COIN);

    // Search.
    assert_eq!(ex.search("102").unwrap()["type"], "block");
    assert_eq!(
        ex.search(&txid).unwrap(),
        json!({ "type": "tx", "id": txid })
    );
    assert_eq!(
        ex.search(&txid.to_uppercase()).unwrap()["id"],
        json!(txid),
        "hex is case-insensitive"
    );
    assert_eq!(ex.search(&addr(&b)).unwrap()["type"], "address");
    assert!(matches!(ex.search("999"), Err(ExplorerError::NotFound(_))));
    assert!(matches!(
        ex.search("hello"),
        Err(ExplorerError::NotFound(_))
    ));
    assert!(matches!(
        ex.address("tlt1qqqq", None),
        Err(ExplorerError::BadRequest(_))
    ));

    // Reorganisation: block 102 is invalidated; the payment goes back to the mempool.
    let h102 = s.node.state().chain.block_hash(102).unwrap();
    s.node.invalidate_block(h102).unwrap();
    let round = sync(&ex);
    assert_eq!(round.disconnected, 1);
    assert_eq!(ex.index.tip().unwrap().unwrap().0, 101);
    assert_eq!(ex.tx(&txid).unwrap()["status"]["confirmed"], false);
    let bs = ex.address(&addr(&b), None).unwrap();
    assert_eq!((&bs["balance"], &bs["tx_count"]), (&json!(0), &json!(0)));
    assert_eq!(ex.summary().unwrap()["supply"], 101 * 50 * COIN);
    assert!(matches!(
        ex.block("102", 0),
        Err(ExplorerError::NotFound(_))
    ));

    // A different block 102 and 103 confirm it again; the index matches a fresh rebuild.
    s.mine(2, &c);
    let round = sync(&ex);
    assert_eq!(round.connected, 2);
    assert_eq!(ex.tx(&txid).unwrap()["status"]["block_height"], 102);
    let fresh = s.explorer("fresh");
    sync(&fresh);
    assert_eq!(
        fingerprint(&ex, &[&a, &b, &c]),
        fingerprint(&fresh, &[&a, &b, &c])
    );
    let cs = fresh.address(&addr(&c), None).unwrap();
    assert_eq!(cs["balance"], 2 * 50 * COIN + 10_000);
}

struct Http {
    base: String,
    agent: ureq::Agent,
}

impl Http {
    fn get(&self, path: &str) -> (u16, Vec<(String, String)>, String) {
        let mut r = self
            .agent
            .get(&format!("{}{path}", self.base))
            .call()
            .expect("http");
        let headers = r
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
            .collect();
        (
            r.status().as_u16(),
            headers,
            r.body_mut().read_to_string().unwrap_or_default(),
        )
    }
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> &'a str {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v.as_str())
}

fn web_dir(root: &Path) -> std::path::PathBuf {
    let dir = root.join("web");
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html><title>app</title>").unwrap();
    std::fs::write(dir.join("assets/app-1234.js"), "console.log(1)").unwrap();
    std::fs::write(dir.join(".secret"), "no").unwrap();
    dir
}

#[test]
fn serves_the_api_the_app_and_events() {
    let s = Server::start();
    s.mine(3, &TestKey::new(1));
    let ex = s.explorer("http");
    sync(&ex);
    let app = api::router(Arc::clone(&ex), Some(web_dir(s.dir.path())), None);
    let listener =
        s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    s.rt.spawn(async move { axum::serve(listener, app).await });
    let http = Http {
        base: base.clone(),
        agent: ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into(),
    };

    let (status, h, body) = http.get("/api/summary");
    assert_eq!(status, 200);
    assert_eq!(header(&h, "content-type"), "application/json");
    assert_eq!(header(&h, "content-security-policy"), api::CSP);
    assert_eq!(header(&h, "x-content-type-options"), "nosniff");
    assert_eq!(header(&h, "referrer-policy"), "no-referrer");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["tip"]["height"], 3);
    assert_eq!(v["network"], "regtest");

    let (status, _, body) = http.get("/api/block/2");
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["height"], 2);
    let (status, _, body) = http.get("/api/block/zz");
    assert_eq!(status, 400, "{body}");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["error"].is_string());
    assert_eq!(http.get("/api/block/9").0, 404);
    assert_eq!(http.get("/api/blocks?limit=x").0, 400);
    let miner = addr(&TestKey::new(1));
    let (status, _, body) = http.get(&format!("/api/address/{miner}"));
    assert_eq!(status, 200, "{body}");
    let page: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (page["txs"].as_array().unwrap().len(), &page["newer"]),
        (3, &Value::Null)
    );
    assert_eq!(http.get(&format!("/api/address/{miner}?older=3.0")).0, 200);
    for bad in ["older=3", "older=x.0", "newer=1.-1", "older=3.0&newer=1.0"] {
        assert_eq!(
            http.get(&format!("/api/address/{miner}?{bad}")).0,
            400,
            "{bad}"
        );
    }
    assert_eq!(http.get("/api/nothing").0, 404);
    let (status, _, body) = http.get("/api/blocks?limit=2");
    assert_eq!(status, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["blocks"][0]["height"], 3);
    assert_eq!(v["next"], 2);
    // The insight routes.
    for path in [
        "/api/supply",
        "/api/mining",
        "/api/mining?window=30",
        "/api/reorgs?limit=5",
        "/api/outputs",
    ] {
        let (status, _, body) = http.get(path);
        assert_eq!(status, 200, "{path}: {body}");
    }
    // 30 asked; blocks 2 and 3 measured (from block 1).
    let (_, _, body) = http.get("/api/mining?window=30");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["window"], 2);
    assert_eq!(http.get("/api/mining?window=-1").0, 400);
    // Only the windows the page offers.
    assert_eq!(http.get("/api/mining?window=2").0, 400);
    assert_eq!(http.get("/api/reorgs?limit=x").0, 400);

    // The app: files, client routes, cache headers, nothing outside the directory.
    let (status, h, body) = http.get("/");
    assert_eq!((status, body.contains("<title>app")), (200, true));
    assert_eq!(header(&h, "cache-control"), "no-cache");
    let (status, _, body) = http.get("/block/abc");
    assert_eq!((status, body.contains("<title>app")), (200, true));
    let (status, h, _) = http.get("/assets/app-1234.js");
    assert_eq!(status, 200);
    assert!(header(&h, "content-type").starts_with("text/javascript"));
    assert!(header(&h, "cache-control").contains("immutable"));
    assert_eq!(http.get("/assets/missing.js").0, 404);
    assert_eq!(http.get("/.secret").0, 404);
    assert_eq!(http.get("/%2e%2e/Cargo.toml").0, 404);

    // Server-sent events: a block appears once it is indexed.
    let url = format!("{base}/api/events");
    let reader = std::thread::spawn(move || {
        let r = ureq::get(&url).call().expect("events");
        let mut lines = BufReader::new(r.into_body().into_reader()).lines();
        loop {
            let line = lines.next().expect("stream open").expect("line");
            if line == "event: block" {
                return lines.next().expect("data").expect("line");
            }
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    s.mine(1, &TestKey::new(1));
    sync(&ex);
    let data = reader.join().unwrap();
    let v: Value = serde_json::from_str(data.trim_start_matches("data: ")).unwrap();
    assert_eq!(v["height"], 4);
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, check by check
fn refuses_blocks_that_fail_its_checks_and_says_what_it_trusts() {
    // Review finding R-16: the explorer checks each block before indexing it, and every page
    // carries a notice of what it checked and who runs it.
    let s = Server::start();
    let key = TestKey::new(9);
    s.mine(3, &key);
    let ex = Arc::new(
        Explorer::new(
            ltr_consensus::params(Network::Regtest),
            Index::open(
                &s.dir.path().join("trust.redb"),
                ltr_consensus::params(Network::Regtest),
            )
            .expect("index"),
            NodeClient::new(Client::with_user(&s.url, "u", "p", Duration::from_secs(30))),
        )
        .with_operator("Example operator <ops@example.invalid>"),
    );
    // Index up to block 2 only, then check block 3 by hand.
    let (b2, b3) = {
        let st = s.node.state();
        (
            st.chain.block_hash(2).unwrap(),
            st.chain.block_hash(3).unwrap(),
        )
    };
    let block3 = s.node.state().chain.read_block(&b3).unwrap().unwrap();
    for h in 0..=2u32 {
        let hash = s.node.state().chain.block_hash(h).unwrap();
        let block = s.node.state().chain.read_block(&hash).unwrap().unwrap();
        let parent = ex.index.tip().unwrap();
        verify_block(&ex, &block, &hash, h, parent, unix_now()).expect("a real block passes");
        ex.index.connect(&block, h).unwrap();
    }
    let parent = Some((2, b2));
    let now = unix_now();
    verify_block(&ex, &block3, &b3, 3, parent, now).expect("the real block 3 passes");
    let refused_at = |block: &ltr_primitives::Block, hash, now| match verify_block(
        &ex, block, hash, 3, parent, now,
    ) {
        Err(ExplorerError::Rejected(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let refused = |block: &ltr_primitives::Block, hash| refused_at(block, hash, now);
    // The genesis header with other transactions: the header hash is right, but the header
    // does not cover them.
    let genesis = &ex.params.genesis;
    let mut forged_genesis = genesis.clone();
    forged_genesis.txs[0].outputs[0].value = ltr_primitives::Amount::from_units(21_000_000 * COIN);
    forged_genesis.txs[0].outputs[0].lock = key.lock();
    assert_eq!(forged_genesis.hash(), ex.params.genesis_hash);
    match verify_block(&ex, &forged_genesis, &ex.params.genesis_hash, 0, None, now) {
        Err(ExplorerError::Rejected(why)) => assert!(why.contains("genesis"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    // A time not after its parent's median time past ([BLK-7]).
    let mut old = block3.clone();
    let times: Vec<u64> = (0..=2)
        .map(|h| {
            let hash = s.node.state().chain.block_hash(h).unwrap();
            s.node
                .state()
                .chain
                .read_block(&hash)
                .unwrap()
                .unwrap()
                .header
                .time
        })
        .collect();
    old.header.time = ltr_consensus::validation::median_time_past(&times);
    ltr_consensus::testkit::mine(&mut old);
    let h = old.header.hash();
    assert!(refused(&old, &h).contains("BLK-7"), "{}", refused(&old, &h));
    // A time more than two hours ahead of the explorer's clock ([BLK-8]); it passes once the
    // clock has caught up.
    let mut future = block3.clone();
    future.header.time = now + 2 * 60 * 60 + 1;
    ltr_consensus::testkit::mine(&mut future);
    let h = future.header.hash();
    assert!(
        refused(&future, &h).contains("BLK-8"),
        "{}",
        refused(&future, &h)
    );
    verify_block(&ex, &future, &h, 3, parent, now + 1).expect("one second later it passes");
    // Not the block asked for.
    assert!(refused(&block3, &b2).contains("hashes to"));
    // Its transactions are not the ones the header commits to.
    let mut swapped = block3.clone();
    swapped.txs[0].outputs[0].value = ltr_primitives::Amount::from_units(1);
    assert!(
        refused(&swapped, &b3).contains("merkle"),
        "{}",
        refused(&swapped, &b3)
    );
    // A harder target than the chain requires, met by its hash: it passes the proof-of-work
    // check and fails the bits check ([DIFF-1]).
    let mut harder = block3.clone();
    harder.header.bits = 0x2000_ffff;
    ltr_consensus::testkit::mine(&mut harder);
    let h = harder.header.hash();
    let key = ex.params.genesis_hash; // [POW-2]: every block below E + G is keyed by genesis
    assert!(ltr_consensus::validation::check_pow(&harder.header, &key, ex.params).is_ok());
    assert!(
        refused(&harder, &h).contains("BLK-6"),
        "{}",
        refused(&harder, &h)
    );
    // The same target not met by its hash: the proof-of-work check ([POW-3]).
    let mut unmet = harder.clone();
    while ltr_consensus::validation::check_pow(&unmet.header, &key, ex.params).is_ok() {
        unmet.header.nonce += 1;
    }
    let h = unmet.header.hash();
    assert!(
        refused(&unmet, &h).contains("does not meet the target"),
        "{}",
        refused(&unmet, &h)
    );

    // The summary carries the notice and the operator.
    let summary = ex.summary().unwrap();
    assert_eq!(
        summary["trust"]["operator"],
        "Example operator <ops@example.invalid>"
    );
    assert!(
        summary["trust"]["notice"]
            .as_str()
            .unwrap()
            .contains("one node’s view")
    );
    assert!(summary["trust"]["rejected"].is_null());
    assert_eq!(ex.health().unwrap()["ok"], json!(false), "not synced yet");
    sync(&ex);
    assert_eq!(ex.health().unwrap()["ok"], json!(true));

    // Through sync: an explorer for another network refuses this node's genesis block, indexes
    // nothing, and the summary and health say why.
    let other = Explorer::new(
        ltr_consensus::params(Network::Devnet),
        Index::open(
            &s.dir.path().join("other.redb"),
            ltr_consensus::params(Network::Devnet),
        )
        .expect("index"),
        NodeClient::new(Client::with_user(&s.url, "u", "p", Duration::from_secs(30))),
    );
    assert!(matches!(
        sync_once(&other, &AtomicBool::new(false)),
        Err(ExplorerError::Rejected(_))
    ));
    assert!(other.index.tip().unwrap().is_none());
    let why = other.summary().unwrap()["trust"]["rejected"].clone();
    assert!(why.as_str().unwrap().contains("genesis"), "{why}");
    assert!(other.summary().unwrap()["trust"]["operator"].is_null());
    let health = other.health().unwrap();
    assert_eq!(health["ok"], json!(false));
    assert_eq!(health["rejected"], why);
}

#[test]
fn refuses_deep_reorganisations_and_keeps_the_mempool_current() {
    // Review finding R-16: a node cannot undo more of the index than `--max-reorg` allows (or it
    // could undo everything and serve a cheaply mined chain from block 1), and while the
    // explorer refuses, its mempool view still follows the node.
    let s = Server::start();
    let (a, b) = (TestKey::new(1), TestKey::new(2));
    s.mine(105, &a);
    let strict = s.new_explorer("strict").with_max_reorg(2);
    let lenient = s.new_explorer("lenient").with_max_reorg(3);
    sync(&strict);
    sync(&lenient);
    // Blocks 103 to 105 leave the node's chain: three to undo.
    let h103 = s.node.state().chain.block_hash(103).unwrap();
    s.node.invalidate_block(h103).unwrap();
    let round = sync(&lenient);
    assert_eq!(round.disconnected, 3);
    assert_eq!(lenient.index.tip().unwrap().unwrap().0, 102);
    match sync_once(&strict, &AtomicBool::new(false)) {
        Err(ExplorerError::Rejected(why)) => assert!(why.contains("more than 2 blocks"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        strict.index.tip().unwrap().unwrap().0,
        105,
        "nothing undone"
    );
    let why = strict.summary().unwrap()["trust"]["rejected"].clone();
    assert!(why.as_str().unwrap().contains("--max-reorg"), "{why}");
    assert_eq!(strict.health().unwrap()["ok"], json!(false));
    assert!(
        strict.summary().unwrap()["trust"]["notice"]
            .as_str()
            .unwrap()
            .contains("at most 2 blocks")
    );

    // A payment reaches the node's mempool while the refusal lasts: the view shows it.
    let tx = pay(&s, &a, 1, vec![b.out(30 * COIN), a.out(20 * COIN - 10_000)]);
    assert!(matches!(
        sync_once(&strict, &AtomicBool::new(false)),
        Err(ExplorerError::Rejected(_))
    ));
    assert!(strict.mempool().txs.contains_key(&tx.txid()));
    assert_eq!(strict.mempool_json()["count"], 1);
}

#[test]
fn refuses_a_block_whose_spends_do_not_apply() {
    // Review finding R-16: a block that passes the explorer's own checks but spends an output the
    // index does not hold is refused with its reason, like any other refusal, and changes
    // nothing.
    let s = Server::start();
    let key = TestKey::new(4);
    s.mine(2, &key);
    let ex = s.explorer("spends");
    sync(&ex);
    let (height, tip) = ex.index.tip().unwrap().unwrap();
    let parent = ex.index.block(&tip).unwrap().unwrap().header;
    let bogus = spend(&[OutPoint::new(Txid::ZERO, 0)], vec![key.out(COIN)]);
    let block = ltr_consensus::testkit::build_block(
        ex.params,
        &parent,
        height + 1,
        parent.time + 1,
        &key.lock(),
        ltr_primitives::Amount::ZERO,
        vec![bogus],
    );
    let hash = block.hash();
    verify_block(
        &ex,
        &block,
        &hash,
        height + 1,
        Some((height, tip)),
        unix_now(),
    )
    .expect("it passes the block checks");
    match accept_block(
        &ex,
        &block,
        &hash,
        height + 1,
        Some((height, tip)),
        unix_now(),
    ) {
        Err(ExplorerError::Rejected(why)) => assert!(why.contains("unknown output"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        ex.index.tip().unwrap(),
        Some((height, tip)),
        "nothing applied"
    );
}

/// A TCP connection to `to` from the local address `from` (any 127.0.0.x works on Linux).
fn connect_from(rt: &tokio::runtime::Runtime, from: [u8; 4], to: SocketAddr) -> TcpStream {
    let stream = rt.block_on(async {
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        sock.bind(SocketAddr::from((from, 0))).unwrap();
        sock.connect(to).await.unwrap().into_std().unwrap()
    });
    stream.set_nonblocking(false).unwrap();
    stream
}

fn send_get(stream: &mut TcpStream, path: &str) {
    // The server may already have closed the connection: then the read below says so.
    let _ = write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    );
}

/// Everything the server sends until it closes the connection (empty if it sent nothing), or
/// `None` if it is still open, silent, after `wait`.
fn read_until_closed(stream: &mut TcpStream, wait: Duration) -> Option<String> {
    // macOS refuses setsockopt (EINVAL) on a socket whose peer has already closed it, which is what
    // a refused connection looks like; the read below then ends at once, so the error is not fatal.
    let _ = stream.set_read_timeout(Some(wait));
    let mut buf = Vec::new();
    match stream.read_to_end(&mut buf) {
        Err(e)
            if buf.is_empty()
                && matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
        {
            None
        }
        _ => Some(String::from_utf8_lossy(&buf).into_owned()),
    }
}

fn raw_get(rt: &tokio::runtime::Runtime, from: [u8; 4], to: SocketAddr, path: &str) -> String {
    let mut stream = connect_from(rt, from, to);
    send_get(&mut stream, path);
    read_until_closed(&mut stream, Duration::from_secs(10)).expect("answered")
}

fn status(response: &str) -> u16 {
    response
        .strip_prefix("HTTP/1.1 ")
        .and_then(|r| r.get(..3))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

#[test]
fn limits_requests_and_connections_per_address() {
    // Review finding R-16, as served (`ltr_explorer::serve::serve`, which `ltr-explorer` uses):
    // the API's rate limit counts each peer address, and open connections are capped per
    // address and in total, and closed when idle.
    let s = Server::start();
    s.mine(1, &TestKey::new(1));
    let ex = s.explorer("limits");
    sync(&ex);
    let start = |rate: Option<api::RateLimit>, limits: ConnLimits| -> SocketAddr {
        let app = api::router(Arc::clone(&ex), Some(web_dir(s.dir.path())), rate);
        let listener =
            s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
                .unwrap();
        let addr = listener.local_addr().unwrap();
        s.rt.spawn(serve(listener, app, limits, std::future::pending::<()>()));
        addr
    };
    let one = [127, 0, 0, 1];

    // Requests: a burst of 2, then 429 with Retry-After: 1.
    let limited = start(Some(api::RateLimit::new(1, 2)), ConnLimits::default());
    assert_eq!(status(&raw_get(&s.rt, one, limited, "/api/health")), 200);
    assert_eq!(status(&raw_get(&s.rt, one, limited, "/api/health")), 200);
    let over = (0..10)
        .map(|_| raw_get(&s.rt, one, limited, "/api/health"))
        .find(|r| status(r) == 429)
        .expect("the limit applies");
    assert!(
        over.to_ascii_lowercase().contains("\r\nretry-after: 1\r\n"),
        "{over}"
    );
    // Another address has a bucket of its own: the limit counts the peer, not one shared key.
    assert_eq!(
        status(&raw_get(&s.rt, [127, 0, 0, 2], limited, "/api/health")),
        200
    );
    // The web app's files are not limited.
    assert_eq!(status(&raw_get(&s.rt, one, limited, "/")), 200);

    // Connections: at most 2 per address and 3 in all.
    let capped = start(
        None,
        ConnLimits {
            total: 3,
            per_address: 2,
            idle: Duration::from_secs(60),
            ..ConnLimits::default()
        },
    );
    let held: Vec<TcpStream> = (0..2).map(|_| connect_from(&s.rt, one, capped)).collect();
    std::thread::sleep(Duration::from_millis(300)); // accepted
    let mut third = connect_from(&s.rt, one, capped);
    send_get(&mut third, "/api/health");
    assert_eq!(
        read_until_closed(&mut third, Duration::from_secs(10)).as_deref(),
        Some(""),
        "a third connection from one address is closed unanswered"
    );
    let mut other = connect_from(&s.rt, [127, 0, 0, 2], capped);
    std::thread::sleep(Duration::from_millis(300)); // accepted: all 3 slots in use
    let mut waiting = connect_from(&s.rt, [127, 0, 0, 3], capped);
    send_get(&mut waiting, "/api/health");
    assert_eq!(
        read_until_closed(&mut waiting, Duration::from_millis(500)),
        None,
        "past the total, a connection waits"
    );
    drop(held);
    let answer = read_until_closed(&mut waiting, Duration::from_secs(10)).expect("answered");
    assert_eq!(status(&answer), 200, "served once a slot is free");
    send_get(&mut other, "/api/health");
    let answer = read_until_closed(&mut other, Duration::from_secs(10)).expect("answered");
    assert_eq!(status(&answer), 200);

    // A connection that sends nothing is closed after the idle time.
    let quiet = start(
        None,
        ConnLimits {
            idle: Duration::from_millis(300),
            ..ConnLimits::default()
        },
    );
    let mut silent = connect_from(&s.rt, one, quiet);
    let t = Instant::now();
    assert!(
        read_until_closed(&mut silent, Duration::from_secs(10)).is_some(),
        "closed when idle"
    );
    assert!(t.elapsed() >= Duration::from_millis(250));
}

/// The head of the answer on `stream`, lower-cased, without waiting for the body (a live stream
/// never ends).
fn read_head(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(stream.read(&mut byte).unwrap(), 1, "closed before the head");
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).to_ascii_lowercase()
}

#[test]
fn a_visitor_holds_at_most_four_live_streams() {
    // As `ltr-explorer` serves by default: a fifth /api/events from one visitor is refused with
    // 429 and Retry-After, another visitor's is not, and a stream gives its slot back when its
    // visitor goes away.
    let s = Server::start();
    s.mine(1, &TestKey::new(1));
    let ex = s.explorer("streams");
    sync(&ex);
    let app = api::router(Arc::clone(&ex), None, None);
    let listener =
        s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
    let addr = listener.local_addr().unwrap();
    s.rt.spawn(serve(
        listener,
        app,
        ConnLimits::default(),
        std::future::pending::<()>(),
    ));
    let open = |from: [u8; 4]| {
        let mut stream = connect_from(&s.rt, from, addr);
        let _ = write!(
            stream,
            "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        let head = read_head(&mut stream);
        (stream, head)
    };
    let one = [127, 0, 0, 1];
    let mut held: Vec<TcpStream> = (0..api::DEFAULT_STREAMS_PER_VISITOR)
        .map(|_| {
            let (stream, head) = open(one);
            assert!(head.starts_with("http/1.1 200"), "{head}");
            stream
        })
        .collect();
    let (_, head) = open(one);
    assert!(head.starts_with("http/1.1 429"), "{head}");
    assert!(head.contains("\r\nretry-after: 5\r\n"), "{head}");
    let (_theirs, head) = open([127, 0, 0, 2]);
    assert!(head.starts_with("http/1.1 200"), "another visitor: {head}");
    // Requests are counted apart from streams.
    assert_eq!(status(&raw_get(&s.rt, one, addr, "/api/health")), 200);
    // One visitor's stream closed: the server sees it at the next keep-alive write (15 s at
    // most), then a new one is accepted.
    drop(held.pop());
    let start = Instant::now();
    loop {
        let (stream, head) = open(one);
        if head.starts_with("http/1.1 200") {
            held.push(stream);
            break;
        }
        assert!(head.starts_with("http/1.1 429"), "{head}");
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "the closed stream's slot came back"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// [`raw_get`] with an `X-Forwarded-For` header, as a reverse proxy sends it.
fn raw_get_forwarded(
    rt: &tokio::runtime::Runtime,
    from: [u8; 4],
    to: SocketAddr,
    path: &str,
    forwarded: &str,
) -> String {
    let mut stream = connect_from(rt, from, to);
    let _ = write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: {forwarded}\r\n\
         Connection: close\r\n\r\n"
    );
    read_until_closed(&mut stream, Duration::from_secs(10)).expect("answered")
}

#[test]
fn behind_a_trusted_proxy_the_rate_limit_counts_each_forwarded_visitor() {
    // `--real-ip-header`, as served (`ltr_explorer::serve::serve`, which `ltr-explorer` uses,
    // with the per-address connection cap off as behind a proxy): from a trusted proxy, the
    // rate limit counts the address the proxy forwards; without the header configured, a
    // forwarded header changes nothing.
    let s = Server::start();
    let ex = s.explorer("forwarded");
    let start = |client_ip: api::ClientIp| -> SocketAddr {
        let app = api::router_with(
            Arc::clone(&ex),
            None,
            Some(api::RateLimit::new(1, 1)),
            api::SiteOrigins::default(),
            client_ip,
            api::VisitorCaps::default(),
        );
        let listener =
            s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
                .unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = ConnLimits {
            per_address: 0,
            ..ConnLimits::default()
        };
        s.rt.spawn(serve(listener, app, limits, std::future::pending::<()>()));
        addr
    };
    let proxy = [127, 0, 0, 1];
    let (a, b) = ("203.0.113.9", "198.51.100.4");

    // Configured, the proxy on loopback: A's burst of 1 is A's alone.
    let behind = start(api::ClientIp {
        header: Some("X-Forwarded-For".into()),
        trusted: vec![IpAddr::from(proxy)],
    });
    assert_eq!(
        status(&raw_get_forwarded(&s.rt, proxy, behind, "/api/health", a)),
        200
    );
    let over = (0..10)
        .map(|_| raw_get_forwarded(&s.rt, proxy, behind, "/api/health", a))
        .find(|r| status(r) == 429)
        .expect("A is limited");
    assert!(
        over.to_ascii_lowercase().contains("\r\nretry-after: 1\r\n"),
        "{over}"
    );
    assert_eq!(
        status(&raw_get_forwarded(&s.rt, proxy, behind, "/api/health", b)),
        200,
        "B, through the same proxy, has a bucket of its own"
    );
    assert_eq!(
        status(&raw_get_forwarded(
            &s.rt,
            [127, 0, 0, 2],
            behind,
            "/api/health",
            a
        )),
        200,
        "not from the trusted proxy: the header is ignored and the peer counts, not A"
    );

    // Not configured: the header changes nothing, and A and B share loopback's bucket.
    let plain = start(api::ClientIp::default());
    assert_eq!(
        status(&raw_get_forwarded(&s.rt, proxy, plain, "/api/health", a)),
        200
    );
    assert_eq!(
        status(&raw_get_forwarded(&s.rt, proxy, plain, "/api/health", b)),
        429,
        "B counts as the proxy, whose burst A used"
    );
}

/// Regtest block times of the hand-built chain: 600 s apart from genesis, except block 50 (60 s
/// after block 49), block 51 (back on the grid: 1,140 s), block 60 (100 s *before* block 59,
/// which [BLK-7] allows) and block 61 (back on the grid: 1,300 s).
fn insight_time(height: u32) -> u64 {
    let g = ltr_consensus::params::TEST_GENESIS_TIME;
    let grid = |h: u32| g + 600 * u64::from(h);
    match height {
        50 => grid(49) + 60,
        60 => grid(59) - 100,
        h => grid(h),
    }
}

/// Mine a block on the node's tip at `time`, paying `payee` the subsidy plus `fees`, with `txs`;
/// `edit` may change its coinbase before it is finalised and mined.
fn build_on(
    s: &Server,
    time: u64,
    payee: &TestKey,
    fees: u64,
    txs: Vec<Transaction>,
    edit: impl FnOnce(&mut ltr_primitives::Block),
) -> ltr_primitives::Block {
    let (height, parent) = {
        let st = s.node.state();
        let tip = st.chain.tip();
        let block = st.chain.read_block(&tip.hash).unwrap().unwrap();
        (tip.height, block.header)
    };
    let mut block = ltr_consensus::testkit::build_block(
        s.node.params(),
        &parent,
        height + 1,
        time,
        &payee.lock(),
        ltr_primitives::Amount::from_units(fees),
        txs,
    );
    edit(&mut block);
    ltr_consensus::testkit::finalize(&mut block);
    ltr_consensus::testkit::mine(&mut block);
    s.node.submit_block(&block).expect("the node accepts it");
    block
}

fn units(v: u64) -> ltr_primitives::Amount {
    ltr_primitives::Amount::from_units(v)
}

/// The insight answers that two indexes of the same chain must agree on.
fn insights(ex: &Explorer) -> Value {
    let supply = ex.supply_json().unwrap();
    json!({
        "supply": [supply["height"].clone(), supply["schedule"].clone(), supply["index"].clone(),
                   supply["check"].clone(), supply["unclaimed"].clone()],
        "mining": ex.mining_json(None).unwrap(),
        "outputs": ex.outputs_json().unwrap(),
        "work": [ex.work_behind(0).unwrap(), ex.work_behind(100).unwrap()],
    })
}

#[test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one chain, every figure checked
fn insight_pages_add_up_on_a_chain_built_by_hand() {
    // Review finding R-02: the supply check, the mining and security panel, the
    // reorganisation log and the output statistics, against exact values worked out by hand.
    let s = Server::start();
    let (a, b, c) = (TestKey::new(1), TestKey::new(2), TestKey::new(3));
    let p = s.node.params();
    // Every regtest block has bits 0x207fffff: target 0x7fffff·2^232, so its work,
    // floor(2^256 / (target + 1)) = floor(2^24 / (2^23 − 1 + 2^−232)), is 2 hashes ([CHAIN-1]).
    let regtest_work = ltr_consensus::pow::block_work(
        ltr_consensus::pow::target_from_compact(p.genesis.header.bits).unwrap(),
    );
    assert_eq!(regtest_work, ltr_consensus::pow::U256::from(2u8));
    let policy = ltr_primitives::MultisigPolicy::new(1, vec![b.pk.clone(), c.pk.clone()]).unwrap();
    let reserved = ltr_primitives::OutputLock {
        version: 0x05,
        program: vec![1, 2],
    };
    for h in 1..=101u32 {
        build_on(&s, insight_time(h), &a, 0, vec![], |block| {
            let cb = &mut block.txs[0];
            match h {
                // Claims 1,000 units less than it may.
                5 => cb.outputs[0].value = units(50 * COIN - 1_000),
                // A data carrier beside the payout (value 0, [LOCK-1]).
                7 => cb.outputs.push(TxOut {
                    value: units(0),
                    lock: ltr_primitives::OutputLock::data(b"insight").unwrap(),
                }),
                // 1 coin to a version-5 output: a policy tree on regtest, where [PT-TREE] is active from
                // genesis, so the explorer names it p2pt (it was reserved, [LOCK-5], before ADR 0019).
                9 => {
                    cb.outputs[0].value = units(49 * COIN);
                    cb.outputs.push(TxOut {
                        value: units(COIN),
                        lock: reserved.clone(),
                    });
                }
                // 2 coins to a 1-of-2 multisig.
                11 => {
                    cb.outputs[0].value = units(48 * COIN);
                    cb.outputs.push(TxOut {
                        value: units(2 * COIN),
                        lock: ltr_primitives::OutputLock::p2pqms(&policy),
                    });
                }
                _ => {}
            }
        });
    }
    // Block 102: a payment from block 1's coinbase (one signature, fee 10,000), and a coinbase
    // that leaves 2,500 of the fee unclaimed.
    let prev = TxOut {
        value: units(50 * COIN),
        lock: a.lock(),
    };
    let mut payment = spend(
        &[OutPoint::new(s.coinbase(1), 0)],
        vec![b.out(30 * COIN), a.out(20 * COIN - 10_000)],
    );
    sign_p2pqh(&mut payment, 0, &a, &[prev], p.genesis_hash);
    build_on(
        &s,
        insight_time(102),
        &a,
        10_000,
        vec![payment.clone()],
        |block| {
            block.txs[0].outputs[0].value = units(50 * COIN + 7_500);
        },
    );
    let ex = Arc::new(
        s.new_explorer("main")
            .with_node_utxo_check(Some(Duration::ZERO)),
    );
    sync(&ex);
    assert_eq!(ex.index.tip().unwrap().unwrap().0, 102);

    // Supply: the schedule allows 102 × 50 coins (block 0 pays nothing); 3,500 were left
    // unclaimed; data carriers hold nothing; so the UTXO set holds 5,100 coins less 3,500 units,
    // in 102 coinbase payouts + the reserved and multisig outputs + the payment's two, less the
    // one it spent = 105 outputs. The node says the same.
    let supply = ex.supply_json().unwrap();
    assert_eq!(supply["height"], 102);
    assert_eq!(supply["schedule"]["issued"], 102 * 50 * COIN);
    assert_eq!(supply["schedule"]["next_subsidy"], 50 * COIN);
    // The countdown: regtest halves at 210,000, with no free period; the date is the tip's time
    // plus 600 s for each block to come, labelled an estimate.
    let tip_time = ex.block("102", 0).unwrap()["time"].as_u64().unwrap();
    assert_eq!(
        supply["halving"],
        json!({
            "tip_height": 102, "tip_time": tip_time, "target_spacing": 600,
            "next_halving": {
                "height": 210_000, "blocks_left": 209_898, "number": 1,
                "subsidy_before": 50 * COIN, "subsidy_after": 25 * COIN,
                "estimated_time": tip_time + 209_898 * 600, "estimate": true,
            },
            "launch_period": null,
        })
    );
    assert_eq!(
        supply["schedule"]["most_ever"], 2_099_994_997_690_000u64,
        "[SUBSIDY-1]"
    );
    assert_eq!(
        supply["index"],
        json!({
            "claimed": 102 * 50 * COIN - 1_000 + 7_500,
            "fees": 10_000,
            "unclaimed": 3_500,
            "unclaimed_blocks": 2,
            "data_carrier_value": 0,
            "utxo_value": 102 * 50 * COIN - 3_500,
            "utxo_count": 105,
        })
    );
    assert_eq!(
        supply["check"],
        json!({ "expected_utxo_value": 102 * 50 * COIN - 3_500, "difference": 0, "ok": true })
    );
    assert_eq!(
        supply["unclaimed"],
        json!([{ "height": 102, "unclaimed": 2_500 }, { "height": 5, "unclaimed": 1_000 }])
    );
    let node = &supply["node"];
    assert_eq!(node["compared"], true, "{node}");
    assert_eq!(
        (&node["utxo_value"], &node["utxo_count"]),
        (&json!(102 * 50 * COIN - 3_500), &json!(105))
    );
    assert_eq!(
        (&node["difference"], &node["count_difference"]),
        (&json!(0), &json!(0))
    );
    assert_eq!(ex.summary().unwrap()["supply"], 102 * 50 * COIN - 3_500);

    // Outputs by type.
    let outputs = ex.outputs_json().unwrap();
    let class = |t: &str| {
        outputs["classes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == t)
            .cloned()
            .unwrap()
    };
    let pair = |count: u64, value: u64| json!({ "count": count, "value": value });
    // P2PQH: 102 coinbase payouts (5,100 coins, less 1,000 at block 5, 1 and 2 coins moved to
    // other outputs at blocks 9 and 11, plus 7,500 at block 102) and the payment's two outputs.
    let p2pqh_created = 5_100 * COIN - 1_000 - 3 * COIN + 7_500 + 50 * COIN - 10_000;
    assert_eq!(class("p2pqh")["version"], 1);
    assert_eq!(class("p2pqh")["created"], pair(104, p2pqh_created));
    assert_eq!(
        class("p2pqh")["unspent"],
        pair(103, p2pqh_created - 50 * COIN)
    );
    assert_eq!(class("p2pqh")["spent"], pair(1, 50 * COIN));
    assert_eq!(class("p2pqms")["created"], pair(1, 2 * COIN));
    assert_eq!(class("p2pqms")["unspent"], pair(1, 2 * COIN));
    // The genesis block's message and block 7's: never in the UTXO set, never spent.
    assert_eq!(class("data")["created"], pair(2, 0));
    assert_eq!(class("data")["unspent"], pair(0, 0));
    assert_eq!(class("data")["spent"], pair(0, 0));
    assert_eq!(class("p2pt")["version"], 5);
    assert_eq!(class("p2pt")["unspent"], pair(1, COIN));
    assert_eq!(
        outputs["total"]["unspent"],
        pair(105, 102 * 50 * COIN - 3_500)
    );
    assert_eq!(
        (&outputs["txs"], &outputs["inputs"], &outputs["signatures"]),
        (&json!(104), &json!(1), &json!(1))
    );

    // Mining: over the last 101 blocks (all there are after block 1, which the rate is measured
    // from; 120 asked) the chain did 202 hashes in 60,600 s; one day bucket (144 regtest blocks)
    // holds blocks 1 to 102.
    let g = ltr_consensus::params::TEST_GENESIS_TIME;
    let mining = ex.mining_json(None).unwrap();
    assert_eq!(
        (&mining["requested"], &mining["window"]),
        (&json!(120), &json!(101))
    );
    assert_eq!(
        mining["hashrate"],
        json!({ "blocks": 101, "work": "202", "seconds": 60_600,
                "hashes_per_second": "0.003", "estimate": true })
    );
    assert_eq!(mining["chain_work"], "206");
    assert_eq!(mining["difficulty"], "1.000");
    let recent = mining["recent"].as_array().unwrap();
    assert_eq!(recent.len(), 101);
    assert_eq!(recent[0]["height"], 2, "oldest first, from block 1's child");
    assert_eq!(
        recent
            .iter()
            .filter(|r| r["interval"] != 600)
            .map(|r| (
                r["height"].as_u64().unwrap(),
                r["interval"].as_i64().unwrap()
            ))
            .collect::<Vec<_>>(),
        vec![(50, 60), (51, 1_140), (60, -100), (61, 1_300)]
    );
    assert_eq!(
        (&recent[100]["sigs"], &recent[100]["tx_count"]),
        (&json!(1), &json!(2))
    );
    let iv = &mining["intervals"];
    assert_eq!(
        (
            &iv["count"],
            &iv["mean"],
            &iv["median"],
            &iv["min"],
            &iv["max"]
        ),
        (
            &json!(101),
            &json!(600),
            &json!(600),
            &json!(-100),
            &json!(1_300)
        )
    );
    let counts: Vec<u64> = iv["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["count"].as_u64().unwrap())
        .collect();
    assert_eq!(counts, vec![1, 1, 0, 97, 1, 1, 0]);
    // Bucket 0 is measured from block 1: 101 blocks' work (block 1's left out) in 60,600 s.
    assert_eq!(
        mining["history"],
        json!({ "bucket_blocks": 144, "days": 1, "buckets": [{
            "index": 0, "from_height": 1, "to_height": 102, "blocks": 102,
            "first_time": g + 600, "last_time": g + 61_200, "seconds": 60_600,
            "work": "202", "hashes_per_second": "0.003", "difficulty": "1.000",
            "txs": 103, "sigs": 1,
        }] })
    );
    // A shorter window: the last 30 blocks, 73 to 102, all 600 s apart.
    let short = ex.mining_json(Some(30)).unwrap();
    assert_eq!(short["hashrate"]["work"], "60");
    assert_eq!(short["hashrate"]["seconds"], 18_000);
    assert_eq!(short["recent"].as_array().unwrap().len(), 30);

    // The work behind a confirmation: block 100 has blocks 100–102 on it, 6 hashes, which the
    // network does in 6 × 60,600 / 202 = 1,800 s.
    assert_eq!(
        ex.work_behind(100).unwrap(),
        json!({ "hashes": "6", "blocks": 3, "estimate": true,
                "at_current_rate": { "seconds": 1_800, "hours": "0.500", "window": 101 } })
    );
    assert_eq!(ex.work_behind(0).unwrap()["hashes"], "206");
    assert!(ex.work_behind(103).unwrap().is_null());
    let block = ex.block("100", 0).unwrap();
    assert_eq!(block["work_behind"]["hashes"], "6");
    assert_eq!(ex.block("5", 0).unwrap()["unclaimed"], 1_000);
    let tx = ex.tx(&payment.txid().to_string()).unwrap();
    assert_eq!(
        tx["status"]["work_behind"],
        json!({ "hashes": "2", "blocks": 1, "estimate": true,
                "at_current_rate": { "seconds": 600, "hours": "0.166", "window": 101 } })
    );

    // A reorganisation: block 102 leaves the chain. The log records it (depth 1, from block
    // 102, the fork at 101) and every total goes back.
    let h102 = s.node.state().chain.block_hash(102).unwrap();
    s.node.invalidate_block(h102).unwrap();
    assert_eq!(sync(&ex).disconnected, 1);
    let reorgs = ex.reorgs_json(None).unwrap();
    assert_eq!(reorgs["recorded"], 1);
    let r = &reorgs["reorgs"][0];
    assert_eq!((&r["fork_height"], &r["depth"]), (&json!(101), &json!(1)));
    assert_eq!(reorgs["histogram"]["entries"], 1);
    assert_eq!(
        reorgs["histogram"]["buckets"][0],
        json!({ "min": 1, "max": 1, "count": 1 })
    );
    assert_eq!(
        r["blocks"],
        json!([{ "height": 102, "hash": h102.to_string(), "time": g + 61_200 }])
    );
    let supply = ex.supply_json().unwrap();
    assert_eq!(supply["index"]["utxo_value"], 101 * 50 * COIN - 1_000);
    assert_eq!(supply["check"]["difference"], 0);
    assert_eq!(supply["node"]["compared"], true);
    assert_eq!(supply["node"]["difference"], 0);
    assert_eq!(ex.outputs_json().unwrap()["signatures"], 0);
    assert_eq!(
        ex.mining_json(None).unwrap()["history"]["buckets"][0]["last_time"],
        g + 60_600
    );

    // Another block 102 (to c) and a 103 with the payment again; the index then matches a fresh
    // rebuild of the same chain in every insight figure.
    build_on(&s, insight_time(102) + 1, &c, 0, vec![], |_| {});
    build_on(&s, insight_time(103), &c, 10_000, vec![payment], |_| {});
    sync(&ex);
    let fresh = s.explorer("fresh");
    sync(&fresh);
    assert_eq!(insights(&ex), insights(&fresh));
    assert_eq!(fresh.reorgs_json(None).unwrap()["recorded"], 0);

    // The log is on disk: it survives a restart.
    drop(ex);
    let again = s.explorer("main");
    let reorgs = again.reorgs_json(None).unwrap();
    assert_eq!(reorgs["recorded"], 1);
    assert_eq!(reorgs["reorgs"][0]["blocks"][0]["hash"], h102.to_string());

    // The node's UTXO set is asked for at most every interval: with the default (10 minutes) a
    // second explorer compares once, then says its answer is for an older block.
    let slow = s.explorer("slow");
    sync(&slow);
    assert_eq!(slow.supply_json().unwrap()["node"]["compared"], true);
    build_on(&s, insight_time(104), &c, 0, vec![], |_| {});
    sync(&slow);
    let node = slow.supply_json().unwrap()["node"].clone();
    assert_eq!(node["compared"], false);
    assert_eq!(node["height"], 103);
    assert!(node["reason"].as_str().unwrap().contains("600 s"), "{node}");
    let off = s.new_explorer("off").with_node_utxo_check(None);
    sync(&off);
    let node = off.supply_json().unwrap()["node"].clone();
    assert_eq!(node["compared"], false);
    assert!(
        node["reason"].as_str().unwrap().contains("turned off"),
        "{node}"
    );
}

#[test]
fn refuses_a_coinbase_that_claims_more_than_subsidy_and_fees() {
    // The supply check rests on [BLK-11]: the explorer refuses a coinbase that pays more than the
    // subsidy plus the block's fees, though the block passes every other check.
    let s = Server::start();
    let key = TestKey::new(6);
    s.mine(2, &key);
    let ex = s.explorer("greedy");
    sync(&ex);
    let (height, tip) = ex.index.tip().unwrap().unwrap();
    let parent = ex.index.block(&tip).unwrap().unwrap().header;
    let mut block = ltr_consensus::testkit::build_block(
        ex.params,
        &parent,
        height + 1,
        parent.time + 1,
        &key.lock(),
        ltr_primitives::Amount::ZERO,
        vec![],
    );
    block.txs[0].outputs[0].value = units(50 * COIN + 1);
    ltr_consensus::testkit::finalize(&mut block);
    ltr_consensus::testkit::mine(&mut block);
    let hash = block.hash();
    let parent = Some((height, tip));
    verify_block(&ex, &block, &hash, height + 1, parent, unix_now()).expect("passes the checks");
    match accept_block(&ex, &block, &hash, height + 1, parent, unix_now()) {
        Err(ExplorerError::Rejected(why)) => assert!(why.contains("BLK-11"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        ex.index.tip().unwrap(),
        Some((height, tip)),
        "nothing applied"
    );
    assert_eq!(ex.supply_json().unwrap()["check"]["ok"], true);
}

#[test]
#[allow(clippy::too_many_lines)] // one chain, every figure checked
fn mining_figures_start_at_block_1_and_read_one_snapshot() {
    // The genesis block's time is a constant set before launch: here block 1 comes 20,000 s
    // after it, then a block every 10 s. Hash rates, intervals and day buckets are measured from
    // block 1, so that wait counts nowhere.
    let s = Server::start();
    let a = TestKey::new(1);
    let g = ltr_consensus::params::TEST_GENESIS_TIME;
    let time = |h: u32| g + 20_000 + 10 * u64::from(h - 1);
    for h in 1..=150u32 {
        build_on(&s, time(h), &a, 0, vec![], |_| {});
    }
    let ex = s.explorer("gap");
    sync(&ex);
    // Every regtest block is 2 hashes of work.
    let mining = ex.mining_json(Some(1_000)).unwrap();
    assert_eq!(mining["window"], 149);
    assert_eq!(
        mining["hashrate"],
        json!({ "blocks": 149, "work": "298", "seconds": 1_490,
                "hashes_per_second": "0.200", "estimate": true })
    );
    let recent = mining["recent"].as_array().unwrap();
    assert_eq!(recent[0]["height"], 2);
    assert_eq!(mining["intervals"]["max"], 10);
    // Bucket 0 (blocks 1–143) from block 1's time, bucket 1 (144–150) from block 143's.
    let days = &mining["history"];
    assert_eq!(days["days"], 2);
    let b = days["buckets"].as_array().unwrap();
    assert_eq!(
        (&b[0]["seconds"], &b[0]["work"], &b[0]["hashes_per_second"]),
        (&json!(1_420), &json!("284"), &json!("0.200"))
    );
    assert_eq!(
        (&b[1]["seconds"], &b[1]["work"], &b[1]["hashes_per_second"]),
        (&json!(70), &json!("14"), &json!("0.200"))
    );
    // The work behind a confirmation uses the same measure. On a chain of 3 blocks, blocks 2
    // and 3 (4 hashes) stand on block 2, done at 4 hashes per 20 s (blocks 2 and 3 after block
    // 1) in 20 s, not in the hours since the genesis time.
    let fresh = Server::start();
    for h in 1..=3u32 {
        build_on(&fresh, time(h), &a, 0, vec![], |_| {});
    }
    let young = fresh.explorer("young");
    sync(&young);
    assert_eq!(
        young.work_behind(2).unwrap()["at_current_rate"],
        json!({ "seconds": 20, "hours": "0.005", "window": 2 })
    );

    // Only the windows the page offers: other values would each miss the cache.
    assert!(matches!(
        ex.mining_json(Some(10)),
        Err(ExplorerError::BadRequest(_))
    ));
    // The history is bounded: the newest buckets only.
    let newest = ex.index.buckets(1).unwrap();
    assert_eq!(newest.iter().map(|b| b.index).collect::<Vec<_>>(), vec![1]);

    // One snapshot: figures read through it stay those of block 150 while block 151 is indexed.
    let snap = ex.index.snapshot().unwrap();
    build_on(&s, time(151), &a, 0, vec![], |_| {});
    assert_eq!(sync(&ex).connected, 1);
    let then = ex.supply_from(&snap).unwrap();
    assert_eq!(then["height"], 150);
    assert_eq!(then["schedule"]["issued"], 150 * 50 * COIN);
    assert_eq!(then["index"]["utxo_value"], 150 * 50 * COIN);
    assert_eq!(then["check"]["difference"], 0);
    assert_eq!(ex.outputs_from(&snap).unwrap()["height"], 150);
    drop(snap);
    let now = ex.supply_json().unwrap();
    assert_eq!(
        (&now["height"], &now["check"]["difference"]),
        (&json!(151), &json!(0))
    );
}

#[test]
fn a_reorganisation_cut_short_by_a_crash_is_logged_whole() {
    // The log entry is written in the transaction of each undo: an explorer killed after undoing
    // 105 and 104 of a 3-block reorganisation logs it as 3 blocks after its restart, not 1.
    let s = Server::start();
    let (a, b) = (TestKey::new(1), TestKey::new(2));
    s.mine(105, &a);
    let ex = s.explorer("crash");
    sync(&ex);
    let block = |h: u32| {
        let st = s.node.state();
        let hash = st.chain.block_hash(h).unwrap();
        (hash, st.chain.read_block(&hash).unwrap().unwrap())
    };
    let (h105, b105) = block(105);
    let (h104, b104) = block(104);
    let (h103, _) = block(103);
    s.node.invalidate_block(h103).unwrap();
    ex.index.disconnect(&b105, 105, 1_000).unwrap();
    ex.index.disconnect(&b104, 104, 1_000).unwrap();
    drop(ex); // killed here
    let ex = s.explorer("crash");
    assert_eq!(sync(&ex).disconnected, 1);
    let reorgs = ex.reorgs_json(None).unwrap();
    assert_eq!(reorgs["recorded"], 1);
    let r = &reorgs["reorgs"][0];
    assert_eq!(
        (&r["fork_height"], &r["depth"], &r["time"]),
        (&json!(102), &json!(3), &json!(1_000))
    );
    let hashes: Vec<&Value> = r["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| &b["hash"])
        .collect();
    assert_eq!(
        hashes,
        vec![
            &json!(h105.to_string()),
            &json!(h104.to_string()),
            &json!(h103.to_string())
        ]
    );
    assert_eq!(reorgs["deepest_listed"], 3);
    // A block applied closes the entry: the next reorganisation is another one.
    s.mine(1, &b);
    sync(&ex);
    let (new103, _) = block(103);
    s.node.invalidate_block(new103).unwrap();
    assert_eq!(sync(&ex).disconnected, 1);
    let reorgs = ex.reorgs_json(None).unwrap();
    assert_eq!(reorgs["recorded"], 2);
    assert_eq!(
        (&reorgs["reorgs"][0]["depth"], &reorgs["reorgs"][1]["depth"]),
        (&json!(1), &json!(3))
    );
    // The histogram: one of depth 1, one of depth 3, the rest empty, ranges up to an open end.
    let hist = &reorgs["histogram"];
    assert_eq!(hist["entries"], 2);
    let counts: Vec<&Value> = hist["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| &b["count"])
        .collect();
    let want = [1, 0, 1, 0, 0, 0, 0, 0, 0].map(|c| json!(c));
    assert_eq!(counts, want.iter().collect::<Vec<_>>());
    assert_eq!(
        hist["buckets"][8],
        json!({ "min": 101, "max": null, "count": 0 })
    );
}

#[test]
fn slh_dsa_and_hybrid_outputs_are_named_and_their_signatures_counted() {
    // ADR 0016 is active on regtest from genesis: versions 0x03 and 0x04 are P2SLH and hybrid
    // outputs ([LOCK-6], [LOCK-7]), not reserved ones, and their spends carry one SLH-DSA
    // signature, or an ML-DSA-65 and an SLH-DSA signature.
    use ltr_consensus::testkit::{TestSlhKey, sign_p2hyb, sign_p2slh};
    let s = Server::start();
    let p = s.node.params();
    assert!(p.slh_dsa_active(0));
    let (a, ml) = (TestKey::new(1), TestKey::new(2));
    let slh = TestSlhKey::new(3);
    let (slh_lock, hyb_lock) = (slh.lock(), slh.hybrid_lock(&ml));
    for h in 1..=102u32 {
        build_on(&s, insight_time(h), &a, 0, vec![], |block| match h {
            1 => block.txs[0].outputs[0].lock = slh_lock.clone(),
            2 => block.txs[0].outputs[0].lock = hyb_lock.clone(),
            _ => {}
        });
    }
    let prev = |lock: &ltr_primitives::OutputLock| TxOut {
        value: units(50 * COIN),
        lock: lock.clone(),
    };
    let mut by_slh = spend(
        &[OutPoint::new(s.coinbase(1), 0)],
        vec![a.out(50 * COIN - 10_000)],
    );
    sign_p2slh(&mut by_slh, 0, &slh, &[prev(&slh_lock)], p.genesis_hash);
    let mut by_hyb = spend(
        &[OutPoint::new(s.coinbase(2), 0)],
        vec![a.out(50 * COIN - 10_000)],
    );
    sign_p2hyb(
        &mut by_hyb,
        0,
        &ml,
        &slh,
        &[prev(&hyb_lock)],
        p.genesis_hash,
    );
    build_on(
        &s,
        insight_time(103),
        &a,
        20_000,
        vec![by_slh, by_hyb],
        |_| {},
    );
    let ex = s.explorer("slh");
    sync(&ex);
    let outputs = ex.outputs_json().unwrap();
    assert_eq!(outputs["slh_dsa_active"], true);
    let classes = outputs["classes"].as_array().unwrap();
    let types: Vec<&Value> = classes.iter().map(|c| &c["type"]).collect();
    assert_eq!(
        types,
        vec![
            &json!("p2pqh"),
            &json!("p2pqms"),
            &json!("p2slh"),
            &json!("p2hyb"),
            &json!("data")
        ]
    );
    let pair = |count: u64, value: u64| json!({ "count": count, "value": value });
    for (i, version) in [(2, 3), (3, 4)] {
        let c = &classes[i];
        assert_eq!(c["version"], version);
        assert_eq!(c["created"], pair(1, 50 * COIN));
        assert_eq!(c["spent"], pair(1, 50 * COIN));
        assert_eq!(c["unspent"], pair(0, 0));
    }
    assert_eq!(
        (&outputs["inputs"], &outputs["signatures"]),
        (&json!(2), &json!(3))
    );
    assert_eq!(ex.block("103", 0).unwrap()["sigs"], 3);
}

#[test]
fn a_node_that_fails_gettxoutsetinfo_is_not_asked_again_at_once() {
    // gettxoutsetinfo scans the node's whole UTXO set under its state lock: after a failure (or
    // a timeout) the explorer waits the refresh interval before asking again, rather than
    // letting every visitor of the supply page start another scan.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counter.fetch_add(1, Ordering::SeqCst);
            drop(stream); // closed at once: the call fails
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let p = ltr_consensus::params(Network::Regtest);
    let index = Index::open(&dir.path().join("x.redb"), p).unwrap();
    let client = Client::with_user(&url, "u", "p", Duration::from_secs(5));
    let ex = Explorer::new(p, index, NodeClient::new(client)); // the default interval, 10 minutes
    let first = ex.supply_json().unwrap();
    assert_eq!(first["node"]["compared"], false);
    let after_first = asked.load(Ordering::SeqCst);
    assert!(after_first >= 1, "the first request asks");
    for _ in 0..5 {
        assert_eq!(ex.supply_json().unwrap()["node"]["compared"], false);
    }
    assert_eq!(asked.load(Ordering::SeqCst), after_first, "and no other");
}

impl Http {
    /// A GET sent with an `Origin` header, as a browser on another site sends it.
    fn get_from(&self, path: &str, origin: &str) -> (u16, Vec<(String, String)>, String) {
        let mut r = self
            .agent
            .get(&format!("{}{path}", self.base))
            .header("Origin", origin)
            .call()
            .expect("http");
        let headers = r
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
            .collect();
        (
            r.status().as_u16(),
            headers,
            r.body_mut().read_to_string().unwrap_or_default(),
        )
    }
}

fn http_on(s: &Server, app: axum::Router) -> Http {
    let listener =
        s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    s.rt.spawn(async move { axum::serve(listener, app).await });
    Http {
        base,
        agent: ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into(),
    }
}

#[test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one chain, every figure checked
fn live_stats_come_from_the_node_and_say_why_a_figure_is_missing() {
    // B1's live stats (docs/EXPLORER.md, "Live stats"): block 1 comes 20,000 s after the genesis
    // time, then a block every 10 s, each 2 hashes of work on regtest.
    let s = Server::start();
    let a = TestKey::new(1);
    let p = s.node.params();
    let g = ltr_consensus::params::TEST_GENESIS_TIME;
    let time = |h: u32| g + 20_000 + 10 * u64::from(h - 1);

    // Nothing indexed: every figure is null, with its reason; nothing is made up.
    let ex = s.explorer("stats");
    let empty = ex.stats_json().unwrap();
    assert_eq!(empty["schema"], 1);
    assert_eq!(empty["network"], "regtest");
    assert!(empty["as_of"].as_u64().unwrap() > 0);
    for key in [
        "tip",
        "supply",
        "difficulty",
        "hashrate",
        "intervals",
        "mempool",
        "utxo_set",
    ] {
        assert!(empty[key].is_null(), "{key}: {}", empty[key]);
        assert!(empty["missing"][key].is_string(), "{key} has no reason");
    }

    // One block after genesis: a tip, a supply and a difficulty, but nothing to measure yet.
    build_on(&s, time(1), &a, 0, vec![], |_| {});
    sync(&ex);
    let one = ex.stats_json().unwrap();
    assert_eq!(one["tip"]["height"], 1);
    assert_eq!(one["supply"], json!({ "issued": 50 * COIN, "height": 1 }));
    assert!(one["hashrate"].is_null() && one["intervals"].is_null());
    assert!(
        one["missing"]["hashrate"]
            .as_str()
            .unwrap()
            .contains("block 1")
    );
    assert!(one["missing"]["intervals"].is_string());
    assert_eq!(one["mempool"]["count"], 0, "read by the sync round");
    assert!(one["missing"].get("mempool").is_none());

    for h in 2..=150u32 {
        build_on(&s, time(h), &a, 0, vec![], |_| {});
    }
    // A fresh explorer: the node's UTXO totals are asked for at most every 10 minutes, and the
    // first one already holds block 1's.
    assert_eq!(ex.stats_json().unwrap()["utxo_set"]["height"], 1);
    let ex = s.explorer("full");
    sync(&ex);
    let v = ex.stats_json().unwrap();
    let (tip_hash, bits) = {
        let st = s.node.state();
        let hash = st.chain.tip().hash;
        (
            hash,
            st.chain.read_block(&hash).unwrap().unwrap().header.bits,
        )
    };
    assert_eq!(
        v["tip"],
        json!({ "height": 150, "hash": tip_hash.to_string(), "time": time(150) })
    );
    assert_eq!(
        (&v["synced"], &v["node_height"]),
        (&json!(true), &json!(150))
    );
    assert!(v["rejected"].is_null());
    assert_eq!(
        v["supply"],
        json!({ "issued": 150 * 50 * COIN, "height": 150 })
    );
    assert_eq!(v["difficulty"]["value"], ex.difficulty(bits));
    assert_eq!(v["difficulty"]["bits"], format!("{bits:08x}"));
    assert_eq!(v["difficulty"]["hashes_per_block"], "2");
    // The newest 120 blocks: 120 intervals of 10 s, 240 hashes in 1,200 s.
    assert_eq!(
        v["hashrate"],
        json!({ "hashes_per_second": "0.200", "blocks": 120, "seconds": 1_200,
                "work": "240", "estimate": true })
    );
    assert_eq!(
        v["intervals"],
        json!({ "blocks": 120, "target_spacing": p.target_spacing,
                "mean": 10, "median": 10, "min": 10, "max": 10 })
    );
    assert_eq!(v["mempool"]["vsize"], 0);
    // The node's own UTXO set totals, for the same tip.
    assert_eq!(v["utxo_set"]["height"], 150);
    assert_eq!(v["utxo_set"]["hash"], tip_hash.to_string());
    assert_eq!(v["utxo_set"]["total"], 150 * 50 * COIN);
    assert_eq!(v["missing"], json!({}));

    // Asking the node turned off: said so, not guessed.
    let off = s.new_explorer("off").with_node_utxo_check(None);
    sync(&off);
    let v = off.stats_json().unwrap();
    assert!(v["utxo_set"].is_null());
    assert!(
        v["missing"]["utxo_set"]
            .as_str()
            .unwrap()
            .contains("--node-utxo-check-secs 0")
    );
    assert_eq!(v["supply"]["issued"], 150 * 50 * COIN);

    // Over HTTP: CORS for the configured site only, on /api/stats only, refusals included.
    let site = "https://site.example";
    let origins = api::SiteOrigins::parse(&[site.to_owned()]).unwrap();
    let ex = Arc::new(off);
    let http = http_on(
        &s,
        api::router_with(
            Arc::clone(&ex),
            None,
            Some(api::RateLimit::new(1, 3)),
            origins,
            api::ClientIp::default(),
            api::VisitorCaps::default(),
        ),
    );
    let (status, h, body) = http.get_from("/api/stats", site);
    assert_eq!(status, 200, "{body}");
    assert_eq!(header(&h, "access-control-allow-origin"), site);
    assert!(header(&h, "vary").contains("origin"));
    assert_eq!(header(&h, "content-type"), "application/json");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["tip"]["height"],
        150
    );
    let (status, h, _) = http.get_from("/api/stats", "https://other.example");
    assert_eq!(status, 200);
    assert_eq!(header(&h, "access-control-allow-origin"), "");
    assert!(header(&h, "vary").contains("origin"));
    let (status, h, _) = http.get_from("/api/summary", site);
    assert_eq!(status, 200);
    assert_eq!(
        header(&h, "access-control-allow-origin"),
        "",
        "only /api/stats"
    );
    let (status, h, _) = http.get_from("/api/stats", site);
    assert_eq!(status, 429, "rate-limited like the other routes");
    assert_eq!(header(&h, "access-control-allow-origin"), site);

    // Off by default.
    let plain = http_on(&s, api::router(ex, None, None));
    let (status, h, _) = plain.get_from("/api/stats", site);
    assert_eq!(status, 200);
    assert_eq!(header(&h, "access-control-allow-origin"), "");
}
