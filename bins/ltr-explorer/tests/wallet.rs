//! The wallet service (`/api/wallet/v1/…`) against a real node and RPC server (regtest,
//! in-process): each route, and each limit.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_explorer::broadcast::Broadcaster;
use ltr_explorer::index::{Index, addr_key};
use ltr_explorer::node::NodeClient;
use ltr_explorer::sync::sync_once;
use ltr_explorer::wallet::{WalletConfig, WalletService};
use ltr_explorer::{Explorer, api};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, COIN, Network, OutPoint, Transaction, TxOut, Txid};
use ltr_rpc::Auth;
use ltr_rpc::auth::{Role, RpcAuthEntry};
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
    /// A node with three users: `r` (role read), `w` (role wallet).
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
        let auth = Auth::user_password("u", "p")
            .with_users(vec![
                RpcAuthEntry::new("r", Role::Read, "rp").unwrap(),
                RpcAuthEntry::new("w", Role::Wallet, "wp").unwrap(),
            ])
            .unwrap();
        let app = ltr_rpc::router(
            Arc::clone(&node),
            None,
            Arc::new(auth),
            Arc::new(Notify::new()),
        );
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("bind");
        let url = format!("http://{}/", listener.local_addr().expect("addr"));
        rt.spawn(async move { axum::serve(listener, app).await });
        Self { rt, url, node, dir }
    }

    fn client(&self, user: &str, password: &str) -> Client {
        Client::with_user(&self.url, user, password, Duration::from_secs(30))
    }

    /// An explorer reading with the role `read`, serving the wallet service with `cfg`; it
    /// broadcasts with `credential` (user, password) when given.
    fn explorer(
        &self,
        name: &str,
        cfg: WalletConfig,
        credential: Option<(&str, &str)>,
    ) -> Arc<Explorer> {
        let index = Index::open(
            &self.dir.path().join(format!("{name}.redb")),
            ltr_consensus::params(Network::Regtest),
        )
        .expect("index");
        let broadcaster = credential.map(|(u, p)| Broadcaster::new(self.client(u, p)));
        Arc::new(
            Explorer::new(
                ltr_consensus::params(Network::Regtest),
                index,
                NodeClient::new(self.client("r", "rp")),
            )
            .with_wallet_api(WalletService::new(cfg, broadcaster)),
        )
    }

    fn mine(&self, n: u32, key: &TestKey) {
        self.node.generate(n, &key.lock(), 1_000_000).expect("mine");
    }

    fn coinbase(&self, height: u32) -> Txid {
        let st = self.node.state();
        let hash = st.chain.block_hash(height).expect("height");
        st.chain.read_block(&hash).unwrap().unwrap().txs[0].txid()
    }

    fn serve(&self, ex: &Arc<Explorer>) -> Http {
        let app = api::router(Arc::clone(ex), None, None);
        let listener = self
            .rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        self.rt.spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        });
        Http {
            base,
            // A fresh connection per request: the server may close one after a refused request
            // whose body it did not read, and a pooled connection picked in that moment fails.
            agent: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .max_idle_connections(0)
                .build()
                .into(),
        }
    }
}

type Reply = (u16, Vec<(String, String)>, Value);

struct Http {
    base: String,
    agent: ureq::Agent,
}

impl Http {
    fn finish(r: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Reply {
        let mut r = r.expect("http");
        let headers = r
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
            .collect();
        let status = r.status().as_u16();
        let text = r.body_mut().read_to_string().unwrap_or_default();
        (
            status,
            headers,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    fn get(&self, path: &str) -> Reply {
        Self::finish(self.agent.get(&format!("{}{path}", self.base)).call())
    }

    fn post(&self, path: &str, body: &Value) -> Reply {
        Self::finish(
            self.agent
                .post(&format!("{}{path}", self.base))
                .header("content-type", "application/json")
                .send(body.to_string()),
        )
    }
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> &'a str {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v.as_str())
}

fn sync(ex: &Explorer) {
    sync_once(ex, &AtomicBool::new(false)).expect("sync");
}

fn key_hex(key: &TestKey) -> String {
    hex::encode(addr_key(&key.lock()))
}

fn address(key: &TestKey) -> String {
    Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string()
}

/// A signed payment of the coinbase at `height` (of `from`), not yet sent anywhere.
fn payment(s: &Server, from: &TestKey, height: u32, outputs: Vec<TxOut>) -> Transaction {
    let prev = TxOut {
        value: ltr_primitives::Amount::from_units(50 * COIN),
        lock: from.lock(),
    };
    let mut tx = spend(&[OutPoint::new(s.coinbase(height), 0)], outputs);
    sign_p2pqh(&mut tx, 0, from, &[prev], s.node.params().genesis_hash);
    tx
}

fn tx_hex(tx: &Transaction) -> String {
    use ltr_primitives::encode::Encode;
    hex::encode(tx.encode())
}

const TIP: &str = "/api/wallet/v1/tip";
const HISTORY: &str = "/api/wallet/v1/history";
const TXS: &str = "/api/wallet/v1/txs";
const FEES: &str = "/api/wallet/v1/fees";
const BROADCAST: &str = "/api/wallet/v1/broadcast";

/// A chain of 101 blocks paying `a`, one payment a to b (30 coins) mined in block 102, and one
/// more still in the mempool (a to c).
fn chain() -> (Server, TestKey, TestKey, TestKey, Transaction, Transaction) {
    let s = Server::start();
    let (a, b, c) = (TestKey::new(1), TestKey::new(2), TestKey::new(3));
    s.mine(101, &a);
    let confirmed = payment(&s, &a, 1, vec![b.out(30 * COIN), a.out(20 * COIN - 10_000)]);
    s.node.submit_tx(confirmed.clone()).expect("accepted");
    s.mine(1, &a);
    let pending = payment(&s, &a, 2, vec![c.out(10 * COIN), a.out(40 * COIN - 10_000)]);
    s.node.submit_tx(pending.clone()).expect("accepted");
    (s, a, b, c, confirmed, pending)
}

#[test]
fn the_tip_names_the_chain() {
    let (s, ..) = chain();
    let ex = s.explorer("tip", WalletConfig::default(), None);
    let http = s.serve(&ex);
    let (status, _, _) = http.get(TIP);
    assert_eq!(status, 503, "nothing indexed yet");
    sync(&ex);
    let (status, h, v) = http.get(TIP);
    assert_eq!(status, 200, "{v}");
    assert_eq!(header(&h, "cache-control"), "no-store");
    assert_eq!(v["network"], "regtest");
    assert_eq!(v["genesis"], s.node.params().genesis_hash.to_string());
    assert_eq!(v["height"], 102);
    assert_eq!(v["caught_up"], true);
    assert_eq!(
        v["hash"],
        ex.index.tip().unwrap().unwrap().1.to_string(),
        "the hash of the indexed tip"
    );
}

#[test]
fn history_lists_confirmed_and_pending_for_a_batch_of_keys() {
    let (s, a, b, c, confirmed, pending) = chain();
    let ex = s.explorer("hist", WalletConfig::default(), None);
    sync(&ex);
    let http = s.serve(&ex);

    // One key: its confirmed transactions, oldest first, with where they are.
    let (status, h, v) = http.post(HISTORY, &json!({ "keys": [key_hex(&b)] }));
    assert_eq!(status, 200, "{v}");
    assert_eq!(header(&h, "cache-control"), "no-store");
    assert_eq!(v["reorg"], Value::Null);
    assert_eq!(v["next"], Value::Null);
    assert_eq!(v["caught_up"], true);
    assert_eq!(v["tip"]["height"], 102);
    assert_eq!(v["history"].as_array().unwrap().len(), 1);
    assert_eq!(v["history"][0]["txid"], confirmed.txid().to_string());
    assert_eq!(v["history"][0]["height"], 102);
    assert_eq!(v["history"][0]["pos"], 1);
    assert!(v["history"][0]["time"].is_u64());
    assert_eq!(v["pending"], json!([]));

    // The mempool payment shows for its receiver, as pending only.
    let (_, _, v) = http.post(HISTORY, &json!({ "keys": [key_hex(&c)] }));
    assert_eq!(v["history"], json!([]));
    assert_eq!(v["pending"].as_array().unwrap().len(), 1);
    assert_eq!(v["pending"][0]["txid"], pending.txid().to_string());

    // A batch: the transaction two keys share is listed once, the order is the chain's, and a
    // repeated key counts once.
    let (_, _, v) = http.post(
        HISTORY,
        &json!({ "keys": [key_hex(&a), key_hex(&b), key_hex(&a)] }),
    );
    let rows = v["history"].as_array().unwrap();
    assert_eq!(
        rows.len(),
        102 + 1,
        "a: 102 coinbases and a payment's change; b: the same payment"
    );
    let places: Vec<(u64, u64)> = rows
        .iter()
        .map(|r| (r["height"].as_u64().unwrap(), r["pos"].as_u64().unwrap()))
        .collect();
    assert!(
        places.windows(2).all(|w| w[0] < w[1]),
        "oldest first, no repeats"
    );
    assert_eq!(
        v["pending"].as_array().unwrap().len(),
        1,
        "a sent it, so it is pending for a"
    );

    // `since`: only what comes after that height.
    let (_, _, v) = http.post(HISTORY, &json!({ "keys": [key_hex(&a)], "since": 101 }));
    let heights: Vec<u64> = v["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["height"].as_u64().unwrap())
        .collect();
    assert_eq!(heights, [102, 102], "block 102's coinbase and the payment");
    let (_, _, v) = http.post(HISTORY, &json!({ "keys": [key_hex(&a)], "since": 102 }));
    assert_eq!(v["history"], json!([]));
    // A key that never appeared on the chain: nothing, and no error.
    let (status, _, v) = http.post(HISTORY, &json!({ "keys": ["ab".repeat(32)] }));
    assert_eq!(
        (status, &v["history"], &v["pending"]),
        (200, &json!([]), &json!([]))
    );
    // Routes that carry keys take POST only: a key never rides in a URL.
    assert_eq!(http.get(HISTORY).0, 405);
    assert_eq!(http.get(&format!("{HISTORY}?keys={}", key_hex(&a))).0, 405);
    let _ = address(&a);
}

#[test]
fn history_is_cut_at_the_entry_limit_and_next_continues_it() {
    let (s, a, ..) = chain();
    let cfg = WalletConfig {
        max_entries: 40,
        ..WalletConfig::default()
    };
    let ex = s.explorer("cut", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);
    let mut all: Vec<Value> = Vec::new();
    let mut after = Value::Null;
    for round in 0..5 {
        let (status, _, v) = http.post(HISTORY, &json!({ "keys": [key_hex(&a)], "after": after }));
        assert_eq!(status, 200, "{v}");
        let rows = v["history"].as_array().unwrap();
        assert!(rows.len() <= 40, "round {round}");
        all.extend(rows.iter().cloned());
        if v["next"].is_null() {
            break;
        }
        assert_eq!(rows.len(), 40, "a cut answer is a full one");
        after = v["next"].clone();
    }
    assert_eq!(
        all.len(),
        103,
        "every transaction of a, once: 102 coinbases and the payment"
    );
    let (_, _, whole) = http.post(HISTORY, &json!({ "keys": [key_hex(&a)] }));
    assert_eq!(
        whole["next"],
        json!({ "height": 40, "pos": 0 }),
        "the first cut"
    );
    assert_eq!(
        whole["history"].as_array().unwrap()[..],
        all[..40],
        "the pages join up in order"
    );
}

#[test]
fn history_names_the_lowest_anchor_that_left_the_chain() {
    let (s, a, ..) = chain();
    let ex = s.explorer("reorg", WalletConfig::default(), None);
    sync(&ex);
    let http = s.serve(&ex);
    let real = |h: u32| ex.index.hash_at(h).unwrap().unwrap().to_string();
    let fake = "11".repeat(32);
    let ask = |anchors: Value| {
        http.post(
            HISTORY,
            &json!({ "keys": [key_hex(&a)], "since": 0, "anchors": anchors }),
        )
    };
    let (_, _, v) =
        ask(json!([{ "height": 50, "hash": real(50) }, { "height": 100, "hash": real(100) }]));
    assert_eq!(v["reorg"], Value::Null, "anchors on the chain");
    assert_ne!(v["history"].as_array().unwrap().len(), 0);
    let (_, _, v) = ask(json!([
        { "height": 90, "hash": fake },
        { "height": 50, "hash": real(50) },
        { "height": 60, "hash": fake },
    ]));
    assert_eq!(v["reorg"], 60, "the lowest of those that left");
    assert_eq!(
        v["history"],
        json!([]),
        "the wallet rolls back and asks again"
    );
    assert_eq!(v["pending"], json!([]));
    assert_eq!(v["tip"]["height"], 102);
    // An anchor above the tip is not on the chain either.
    let (_, _, v) = ask(json!([{ "height": 500, "hash": fake }]));
    assert_eq!(v["reorg"], 500);
    // A wallet whose anchor is the tip itself is in step.
    let (_, _, v) = ask(json!([{ "height": 102, "hash": real(102) }]));
    assert_eq!(v["reorg"], Value::Null);
}

#[test]
fn history_refuses_what_is_not_a_request() {
    let (s, a, ..) = chain();
    let ex = s.explorer("bad", WalletConfig::default(), None);
    sync(&ex);
    let http = s.serve(&ex);
    let key = key_hex(&a);
    let bad = |body: Value| {
        let (status, h, v) = http.post(HISTORY, &body);
        assert_eq!(status, 400, "{body}: {v}");
        assert_eq!(v["code"], "bad_request", "{v}");
        assert_eq!(header(&h, "cache-control"), "no-store");
        v
    };
    bad(json!({}));
    bad(json!([]));
    bad(json!({ "keys": [] }));
    bad(json!({ "keys": key }));
    bad(json!({ "keys": [5] }));
    bad(json!({ "keys": ["zz".repeat(32)] }));
    bad(json!({ "keys": ["ab".repeat(31)] }));
    bad(json!({ "keys": [key.clone()], "since": -1 }));
    bad(json!({ "keys": [key.clone()], "since": "x" }));
    bad(json!({ "keys": [key.clone()], "after": { "height": 1 } }));
    bad(json!({ "keys": [key.clone()], "anchors": [{ "height": 1, "hash": "nothex" }] }));
    bad(json!({ "keys": [key.clone()], "anchors": "x" }));
    let many: Vec<Value> = (0..51)
        .map(|i| json!({ "height": i, "hash": "00".repeat(32) }))
        .collect();
    bad(json!({ "keys": [key.clone()], "anchors": many }));
    let (status, _, v) = http.post(
        HISTORY,
        &json!({ "keys": (0..201).map(|i| format!("{i:064x}")).collect::<Vec<_>>() }),
    );
    assert_eq!((status, &v["code"]), (400, &json!("too_many_keys")), "{v}");
    let two_hundred: Vec<String> = (0..200).map(|i| format!("{i:064x}")).collect();
    assert_eq!(
        http.post(HISTORY, &json!({ "keys": two_hundred })).0,
        200,
        "200 keys are fine"
    );
    // Not JSON at all.
    let (status, _, _) = Http::finish(
        http.agent
            .post(&format!("{}{HISTORY}", http.base))
            .send("keys=1"),
    );
    assert_eq!(status, 400);
}

#[test]
fn a_visitor_may_ask_about_only_so_many_keys_in_a_while() {
    let (s, a, ..) = chain();
    let cfg = WalletConfig {
        key_budget: 5,
        ..WalletConfig::default()
    };
    let ex = s.explorer("budget", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);
    let keys = |n: usize| (0..n).map(|i| format!("{i:064x}")).collect::<Vec<_>>();
    assert_eq!(http.post(HISTORY, &json!({ "keys": keys(3) })).0, 200);
    // A repeated key is one key.
    assert_eq!(
        http.post(HISTORY, &json!({ "keys": [key_hex(&a), key_hex(&a)] }))
            .0,
        200
    );
    let (status, h, v) = http.post(HISTORY, &json!({ "keys": keys(2) }));
    assert_eq!(status, 429, "{v}");
    assert_eq!(v["code"], "key_budget");
    assert!(header(&h, "retry-after").parse::<u64>().unwrap() >= 1);
}

#[test]
fn txs_gives_raw_transactions_that_decode_to_their_txid() {
    let (s, _, _, _, confirmed, pending) = chain();
    let ex = s.explorer("txs", WalletConfig::default(), None);
    sync(&ex);
    let http = s.serve(&ex);
    let unknown = "cd".repeat(32);
    let cb = s.coinbase(7);
    let (status, h, v) = http.post(
        TXS,
        &json!({ "txids": [confirmed.txid().to_string(), pending.txid().to_string(), unknown, cb.to_string(), confirmed.txid().to_string()] }),
    );
    assert_eq!(status, 200, "{v}");
    assert_eq!(header(&h, "cache-control"), "no-store");
    assert_eq!(v["truncated"], false);
    let rows = v["txs"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "a txid asked twice is answered once");
    assert_eq!(rows[0]["status"], "confirmed");
    assert_eq!(
        (&rows[0]["height"], &rows[0]["pos"]),
        (&json!(102), &json!(1))
    );
    assert_eq!(rows[1]["status"], "mempool");
    assert!(rows[1]["height"].is_null());
    assert_eq!(rows[2]["status"], "unknown");
    assert!(rows[2]["hex"].is_null());
    assert_eq!(
        (&rows[3]["status"], &rows[3]["height"], &rows[3]["pos"]),
        (&json!("confirmed"), &json!(7), &json!(0))
    );
    for (row, txid) in [
        (&rows[0], confirmed.txid()),
        (&rows[1], pending.txid()),
        (&rows[3], cb),
    ] {
        let bytes = hex::decode(row["hex"].as_str().unwrap()).unwrap();
        let tx: Transaction = ltr_primitives::decode(&bytes).unwrap();
        assert_eq!(tx.txid(), txid);
        assert_eq!(row["txid"], txid.to_string());
    }
}

#[test]
fn txs_refuses_what_is_not_a_request() {
    let (s, ..) = chain();
    let ex = s.explorer("txsbad", WalletConfig::default(), None);
    sync(&ex);
    let http = s.serve(&ex);
    let (status, _, v) = http.post(
        TXS,
        &json!({ "txids": (0..51).map(|i| format!("{i:064x}")).collect::<Vec<_>>() }),
    );
    assert_eq!((status, &v["code"]), (400, &json!("too_many_txids")), "{v}");
    assert_eq!(
        http.post(
            TXS,
            &json!({ "txids": (0..50).map(|i| format!("{i:064x}")).collect::<Vec<_>>() })
        )
        .0,
        200
    );
    for body in [
        json!({}),
        json!({ "txids": [] }),
        json!({ "txids": ["nothex"] }),
        json!({ "txids": [1] }),
        json!({ "txids": "x" }),
    ] {
        assert_eq!(http.post(TXS, &body).0, 400, "{body}");
    }
    assert_eq!(http.get(TXS).0, 405);
}

#[test]
fn txs_stops_at_its_response_cap_and_at_a_visitors_byte_budget() {
    let (s, ..) = chain();
    let one = {
        let st = s.node.state();
        let hash = st.chain.block_hash(3).unwrap();
        tx_hex(&st.chain.read_block(&hash).unwrap().unwrap().txs[0]).len()
    };
    let ids = |range: std::ops::Range<u32>| -> Vec<String> {
        range.map(|h| s.coinbase(h).to_string()).collect()
    };
    // The cap: room for two and a bit; the rest is `truncated`, never a half transaction.
    let cfg = WalletConfig {
        response_cap: one * 2 + one / 2,
        ..WalletConfig::default()
    };
    let ex = s.explorer("cap", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);
    let (status, _, v) = http.post(TXS, &json!({ "txids": ids(1..6) }));
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["txs"].as_array().unwrap().len(), 2);
    assert_eq!(v["truncated"], true);
    assert_eq!(
        v["txs"][0]["txid"],
        s.coinbase(1).to_string(),
        "in the order asked"
    );

    // The budget: three transactions' worth a minute; what does not fit is cut, and a visitor
    // with nothing left is told to wait.
    let cfg = WalletConfig {
        byte_budget: (one * 3) as u64,
        ..WalletConfig::default()
    };
    let ex = s.explorer("bytes", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);
    let (_, _, v) = http.post(TXS, &json!({ "txids": ids(1..3) }));
    assert_eq!(
        (v["txs"].as_array().unwrap().len(), &v["truncated"]),
        (2, &json!(false))
    );
    let (status, _, v) = http.post(TXS, &json!({ "txids": ids(3..8) }));
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["txs"].as_array().unwrap().len(), 1, "one more fits");
    assert_eq!(v["truncated"], true);
    let (status, h, v) = http.post(TXS, &json!({ "txids": ids(3..4) }));
    assert_eq!(status, 429, "{v}");
    assert_eq!(v["code"], "byte_budget");
    assert!(header(&h, "retry-after").parse::<u64>().unwrap() >= 1);
}

#[test]
fn txs_reads_blocks_through_a_short_queue_and_then_says_busy() {
    let (s, _, _, _, confirmed, pending) = chain();
    let cfg = WalletConfig {
        node_reads: 0,
        node_wait: Duration::from_millis(50),
        ..WalletConfig::default()
    };
    let ex = s.explorer("busy", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);
    let (status, h, v) = http.post(TXS, &json!({ "txids": [confirmed.txid().to_string()] }));
    assert_eq!(status, 503, "{v}");
    assert_eq!(v["code"], "busy");
    assert!(header(&h, "retry-after").parse::<u64>().unwrap() >= 1);
    // The mempool needs no read of a block.
    let (status, _, v) = http.post(TXS, &json!({ "txids": [pending.txid().to_string()] }));
    assert_eq!((status, &v["txs"][0]["status"]), (200, &json!("mempool")));
}

#[test]
fn fees_are_the_floor_while_the_mempool_is_empty() {
    let s = Server::start();
    s.mine(3, &TestKey::new(1));
    let ex = s.explorer("fees", WalletConfig::default(), None);
    sync(&ex);
    let http = s.serve(&ex);
    let (status, h, v) = http.get(FEES);
    assert_eq!(status, 200, "{v}");
    assert_eq!(header(&h, "cache-control"), "no-store");
    let floor = v["floor"].as_u64().unwrap();
    assert!(floor >= 1);
    assert_eq!(v["estimated"], false, "no confirmation history yet");
    for k in ["fast", "normal", "slow"] {
        assert_eq!(v[k], floor, "{k}");
    }
    assert_eq!(http.post(FEES, &json!({})).0, 405);
    // Asked again, the same answer (kept for 30 seconds).
    assert_eq!(http.get(FEES).2, v);
}

#[test]
fn broadcast_sends_through_the_wallet_credential_only() {
    let s = Server::start();
    let (a, b) = (TestKey::new(1), TestKey::new(2));
    s.mine(103, &a);
    let ex = s.explorer("send", WalletConfig::default(), Some(("w", "wp")));
    sync(&ex);
    let http = s.serve(&ex);
    let tx = payment(&s, &a, 1, vec![b.out(30 * COIN), a.out(20 * COIN - 10_000)]);
    let (status, h, v) = http.post(BROADCAST, &json!({ "hex": tx_hex(&tx) }));
    assert_eq!(status, 200, "{v}");
    assert_eq!(header(&h, "cache-control"), "no-store");
    assert_eq!(v["txid"], tx.txid().to_string());
    assert!(
        s.node.state().mempool.get(&tx.txid()).is_some(),
        "the node holds it"
    );
    // Again: the same answer, not an error.
    let (status, _, v) = http.post(BROADCAST, &json!({ "hex": tx_hex(&tx) }));
    assert_eq!((status, &v["txid"]), (200, &json!(tx.txid().to_string())));
    // One the node refuses (it spends what the first spent): the node's word, with its code.
    // A lower fee than the first one pays: the node will not replace it.
    let double = payment(&s, &a, 1, vec![b.out(30 * COIN), a.out(20 * COIN - 5_000)]);
    let (status, _, v) = http.post(BROADCAST, &json!({ "hex": tx_hex(&double) }));
    assert_eq!(status, 422, "{v}");
    assert!(
        ["rejected", "missing_inputs"].contains(&v["code"].as_str().unwrap()),
        "{v}"
    );
    assert!(v["node_code"].is_i64(), "{v}");
    assert!(v["error"].is_string());
}

#[test]
fn broadcast_decodes_first_and_is_limited_per_visitor() {
    let s = Server::start();
    let (a, b) = (TestKey::new(1), TestKey::new(2));
    s.mine(110, &a);
    let ex = s.explorer("limit", WalletConfig::default(), Some(("w", "wp")));
    sync(&ex);
    let http = s.serve(&ex);
    // What is not a transaction costs nothing from the limit.
    for body in [
        json!({}),
        json!({ "hex": 5 }),
        json!({ "hex": "zz" }),
        json!({ "hex": "00" }),
        json!({ "hex": "" }),
    ] {
        let (status, _, v) = http.post(BROADCAST, &body);
        assert_eq!(
            (status, &v["code"]),
            (400, &json!("bad_request")),
            "{body}: {v}"
        );
    }
    // Over 1 MiB: refused before it is decoded.
    let (status, _, v) = http.post(BROADCAST, &json!({ "hex": "00".repeat((1 << 20) + 1) }));
    assert_eq!((status, &v["code"]), (400, &json!("too_large")), "{v}");
    // Burst of three, then wait.
    for n in 1..=3 {
        let tx = payment(&s, &a, n, vec![b.out(10 * COIN), a.out(40 * COIN - 10_000)]);
        let (status, _, v) = http.post(BROADCAST, &json!({ "hex": tx_hex(&tx) }));
        assert_eq!(status, 200, "broadcast {n}: {v}");
    }
    let tx = payment(&s, &a, 4, vec![b.out(10 * COIN), a.out(40 * COIN - 10_000)]);
    let (status, h, v) = http.post(BROADCAST, &json!({ "hex": tx_hex(&tx) }));
    assert_eq!((status, &v["code"]), (429, &json!("rate_limited")), "{v}");
    let wait: u64 = header(&h, "retry-after").parse().unwrap();
    assert!(
        (1..=10).contains(&wait),
        "one comes back in 10 seconds: {wait}"
    );
}

#[test]
fn broadcast_without_a_usable_credential_is_unavailable() {
    let s = Server::start();
    let (a, b) = (TestKey::new(1), TestKey::new(2));
    s.mine(103, &a);
    let tx = payment(&s, &a, 1, vec![b.out(30 * COIN), a.out(20 * COIN - 10_000)]);
    // No credential, and the explorer's own (role read): the node would refuse to send.
    for (name, credential) in [("none", None), ("read", Some(("r", "rp")))] {
        let ex = s.explorer(name, WalletConfig::default(), credential);
        sync(&ex);
        let http = s.serve(&ex);
        let (status, _, v) = http.post(BROADCAST, &json!({ "hex": tx_hex(&tx) }));
        assert_eq!(
            (status, &v["code"]),
            (503, &json!("unavailable")),
            "{name}: {v}"
        );
    }
    assert!(s.node.state().mempool.get(&tx.txid()).is_none());
}

#[test]
fn the_wallet_routes_have_a_visitor_rate_of_their_own() {
    let (s, ..) = chain();
    let cfg = WalletConfig {
        rate_per_second: 1,
        rate_burst: 2,
        ..WalletConfig::default()
    };
    let ex = s.explorer("rate", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);
    assert_eq!(http.get(TIP).0, 200);
    assert_eq!(http.get(TIP).0, 200);
    let (status, h, _) = http.get(TIP);
    assert_eq!(status, 429);
    assert_eq!(header(&h, "retry-after"), "1");
    // The explorer's own API has its own bucket (none here).
    assert_eq!(http.get("/api/summary").0, 200);
}

#[test]
fn the_service_is_off_unless_asked_for() {
    let s = Server::start();
    s.mine(2, &TestKey::new(1));
    let index = Index::open(
        &s.dir.path().join("off.redb"),
        ltr_consensus::params(Network::Regtest),
    )
    .unwrap();
    let ex = Arc::new(Explorer::new(
        ltr_consensus::params(Network::Regtest),
        index,
        NodeClient::new(s.client("r", "rp")),
    ));
    let http = s.serve(&ex);
    assert_eq!(http.get(TIP).0, 404);
    assert_eq!(http.post(HISTORY, &json!({ "keys": [] })).0, 404);
}

/// Everything the explorer logs, at every level.
static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct LogWriter;

impl std::io::Write for LogWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn nothing_a_wallet_asks_is_logged() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("ltr_explorer=trace"))
            .with_writer(|| LogWriter)
            .with_ansi(false)
            .init();
    });
    let (s, a, b, _, confirmed, _) = chain();
    let cfg = WalletConfig {
        key_budget: 4,
        rate_per_second: 1,
        rate_burst: 30,
        ..WalletConfig::default()
    };
    let ex = s.explorer("log", cfg, Some(("r", "rp")));
    sync(&ex);
    let http = s.serve(&ex);
    let key = key_hex(&a);
    let txid = confirmed.txid().to_string();
    let tx = payment(&s, &a, 5, vec![b.out(10 * COIN), a.out(40 * COIN - 10_000)]);
    // Successes, refusals, a broken credential and the limits: every way a request can end.
    http.post(
        HISTORY,
        &json!({ "keys": [key.clone(), key_hex(&b)], "since": 3 }),
    );
    http.post(
        HISTORY,
        &json!({ "keys": [key.clone(), key_hex(&b), "ab".repeat(32)] }),
    );
    http.post(HISTORY, &json!({ "keys": ["nothex"] }));
    http.post(TXS, &json!({ "txids": [txid.clone()] }));
    http.post(TXS, &json!({ "txids": ["nothex"] }));
    http.post(BROADCAST, &json!({ "hex": tx_hex(&tx) }));
    http.get(FEES);
    http.get(TIP);
    for _ in 0..40 {
        http.get(TIP);
    }
    let log = String::from_utf8(LOG.lock().unwrap().clone()).unwrap();
    for secret in [
        key,
        key_hex(&b),
        txid,
        tx.txid().to_string(),
        address(&a),
        address(&b),
        tx_hex(&tx)[..40].to_owned(),
        "127.0.0.1".to_owned(),
    ] {
        assert!(!log.contains(&secret), "the log holds {secret}: {log}");
    }
}

#[test]
fn the_browser_wallet_asks_by_the_same_key_and_reads_every_answer() {
    // The index key is the wallet's (ltr_wallet::addrsync::index_key), and the browser wallet's core
    // (crates/ltr-wallet-web) reads /tip, /history (with its continuation), /txs and /fees as served.
    let (s, a, b, c, confirmed, pending) = chain();
    for k in [&a, &b, &c] {
        assert_eq!(
            addr_key(&k.lock()),
            ltr_wallet::addrsync::index_key(&k.lock())
        );
    }
    let cfg = WalletConfig {
        max_entries: 40,
        ..WalletConfig::default()
    };
    let ex = s.explorer("browser", cfg, None);
    sync(&ex);
    let http = s.serve(&ex);

    let (_, _, tip) = http.get(TIP);
    let tip = ltr_wallet_web::service::Tip::from_json(&tip).unwrap();
    assert_eq!(tip.height, 102);
    assert_eq!(tip.genesis, ltr_wallet::genesis_hash(Network::Regtest));

    let (_, _, v) = http.post(HISTORY, &json!({ "keys": [key_hex(&a)] }));
    let first = ltr_wallet_web::service::history_reply(&v).unwrap();
    assert_eq!(first.history.len(), 40);
    let after = first.next.clone().expect("cut, with a continuation");
    let req = ltr_wallet::addrsync::SyncRequest {
        keys: vec![addr_key(&a.lock())],
        since: None,
        anchors: vec![(tip.height, tip.hash)],
        after: Some(after),
    };
    let (status, _, v) = http.post(HISTORY, &ltr_wallet_web::service::history_request(&req));
    assert_eq!(status, 200, "{v}");
    let second = ltr_wallet_web::service::history_reply(&v).unwrap();
    assert_eq!(
        second.reorg, None,
        "the wallet's anchor is read as the same block"
    );
    let place = |e: &ltr_wallet::addrsync::HistoryEntry| (e.height, e.pos);
    assert!(
        place(&second.history[0]) > place(&first.history[39]),
        "it continues after the cut"
    );
    assert_eq!(second.pending, vec![pending.txid()]);

    let (_, _, v) = http.post(
        TXS,
        &json!({ "txids": [confirmed.txid().to_string(), pending.txid().to_string(), "ab".repeat(32)] }),
    );
    let txs = ltr_wallet_web::service::fetched_txs(&v).unwrap();
    assert_eq!(txs.len(), 2, "unknown is left out");
    assert_eq!(
        txs[0].status,
        ltr_wallet::addrsync::FetchedStatus::Confirmed {
            height: 102,
            pos: 1
        }
    );
    assert_eq!(txs[1].status, ltr_wallet::addrsync::FetchedStatus::Pending);

    let (_, _, v) = http.get(FEES);
    let fees = ltr_wallet_web::service::Fees::from_json(&v).unwrap();
    assert!(fees.floor >= 1 && fees.normal >= fees.floor);
}
