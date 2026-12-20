//! The network page's figures (docs/EXPLORER.md, "Insights"): how the blocks of a window and of each
//! day were spread over payout addresses, worked out by hand on a chain built to known addresses;
//! the same after a reorganisation as on a fresh rebuild; the payout table filled in for an index
//! made before it existed; and what the node says about the addresses it knows.

// The three payout keys of the chain are a, b and c, as in the doc comments' arithmetic.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names
)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::post;
use ltr_consensus::testkit::TestKey;
use ltr_explorer::index::Index;
use ltr_explorer::node::NodeClient;
use ltr_explorer::sync::sync_once;
use ltr_explorer::{Explorer, ExplorerError, api};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Amount, COIN, Network, OutputLock, TxOut};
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
        let dir = tempfile::tempdir().unwrap();
        let node = Arc::new(
            Node::open(NodeConfig::new(dir.path().join("node"), Network::Regtest)).unwrap(),
        );
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let auth = Arc::new(Auth::user_password("u", "p"));
        let app = ltr_rpc::router(Arc::clone(&node), None, auth, Arc::new(Notify::new()));
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        rt.spawn(async move { axum::serve(listener, app).await });
        Self { rt, url, node, dir }
    }

    fn explorer(&self, name: &str) -> Arc<Explorer> {
        let index = Index::open(
            &self.dir.path().join(format!("{name}.redb")),
            ltr_consensus::params(Network::Regtest),
        )
        .unwrap();
        let client = Client::with_user(&self.url, "u", "p", Duration::from_secs(30));
        Arc::new(Explorer::new(
            ltr_consensus::params(Network::Regtest),
            index,
            NodeClient::new(client),
        ))
    }

    /// Mine a block on the node's tip at `time`, paying `payee` the subsidy; `edit` may change its
    /// coinbase before it is finalised and mined.
    fn build(&self, time: u64, payee: &TestKey, edit: impl FnOnce(&mut ltr_primitives::Block)) {
        let (height, parent) = {
            let st = self.node.state();
            let tip = st.chain.tip();
            let block = st.chain.read_block(&tip.hash).unwrap().unwrap();
            (tip.height, block.header)
        };
        let mut block = ltr_consensus::testkit::build_block(
            self.node.params(),
            &parent,
            height + 1,
            time,
            &payee.lock(),
            Amount::ZERO,
            vec![],
        );
        edit(&mut block);
        ltr_consensus::testkit::finalize(&mut block);
        ltr_consensus::testkit::mine(&mut block);
        self.node.submit_block(&block).expect("the node accepts it");
    }
}

fn sync(ex: &Explorer) {
    sync_once(ex, &AtomicBool::new(false)).unwrap();
}

/// A block's time: 600 s apart from genesis, as regtest's target spacing has it.
fn time(height: u32) -> u64 {
    ltr_consensus::params::TEST_GENESIS_TIME + 600 * u64::from(height)
}

fn units(v: u64) -> Amount {
    Amount::from_units(v)
}

fn addr(key: &TestKey) -> String {
    Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string()
}

fn carrier() -> TxOut {
    TxOut {
        value: Amount::ZERO,
        lock: OutputLock::data(b"network").unwrap(),
    }
}

/// 150 blocks to three keys, with the awkward cases in the first few. Block 1 to 70 pay `a`,
/// 71 to 110 pay `b`, 111 to 150 pay `c`, except:
/// - 5 pays `a` and `b` 25 coins each: equal, so the first, `a`;
/// - 6 pays `a` 10 coins and `b` 40: the larger, `b`;
/// - 7 has a data carrier (0 units) before its payout to `a`: the carrier is no address;
/// - 8 pays nothing spendable (a data carrier only): no payout.
///
/// So over blocks 1 to 150: `a` 68, `b` 41, `c` 40, no payout 1.
fn chain_by_hand(s: &Server, [a, b, c]: [&TestKey; 3]) {
    for h in 1..=150u32 {
        let payee = match h {
            1..=70 => a,
            71..=110 => b,
            _ => c,
        };
        s.build(time(h), payee, |block| {
            let cb = &mut block.txs[0];
            match h {
                5 => {
                    cb.outputs[0].value = units(25 * COIN);
                    cb.outputs.push(b.out(25 * COIN));
                }
                6 => {
                    cb.outputs[0].value = units(10 * COIN);
                    cb.outputs.push(b.out(40 * COIN));
                }
                7 => cb.outputs.insert(0, carrier()),
                8 => cb.outputs = vec![carrier()],
                _ => {}
            }
        });
    }
}

fn keys() -> [TestKey; 3] {
    [TestKey::new(1), TestKey::new(2), TestKey::new(3)]
}

/// The addresses of a `top` list, in order, with their block counts.
fn top(v: &Value) -> Vec<(String, u64)> {
    v["top"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["address"].as_str().unwrap().to_owned(),
                e["blocks"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
#[allow(clippy::too_many_lines)] // one chain, every figure worked out by hand
fn blocks_are_counted_for_the_address_that_received_the_most_in_a_window_and_each_day() {
    let s = Server::start();
    let [a, b, c] = keys();
    chain_by_hand(&s, [&a, &b, &c]);
    let ex = s.explorer("hand");
    sync(&ex);

    // The window of 120: blocks 31 to 150, 40 each to `a`, `b` and `c`. Equal counts are listed by
    // their lock's bytes, so the list is the same on every explorer and every request.
    let n = ex.network_json(Some(120)).unwrap();
    assert_eq!((&n["requested"], &n["window"]), (&json!(120), &json!(120)));
    assert_eq!(n["tip"]["height"], 150);
    let m = &n["miners"];
    assert_eq!(
        (&m["from_height"], &m["to_height"]),
        (&json!(31), &json!(150))
    );
    assert_eq!(m["blocks"], 120);
    assert_eq!(m["unattributed"], 0);
    assert_eq!(m["addresses"], 3);
    assert_eq!(m["largest_share"], "0.333");
    assert_eq!(
        m["half_count"], 2,
        "one address has a third; two have two thirds, which is more than half"
    );
    let mut by_lock = [&a, &b, &c];
    by_lock.sort_by_key(|k| k.lock().encode());
    assert_eq!(
        top(m),
        by_lock.map(|k| (addr(k), 40)).to_vec(),
        "equal counts, in the order of their locks"
    );
    let first = &m["top"][0];
    assert_eq!(first["share"], "0.333");
    assert_eq!(first["type"], "p2pqh");
    assert_eq!(first["version"], by_lock[0].lock().version);
    assert_eq!(first["program"], hex::encode(&by_lock[0].lock().program));

    // The window of 30: only `c` found blocks 121 to 150. One address found all of them.
    let m30 = ex.network_json(Some(30)).unwrap()["miners"].clone();
    assert_eq!(
        (&m30["from_height"], &m30["blocks"]),
        (&json!(121), &json!(30))
    );
    assert_eq!(m30["addresses"], 1);
    assert_eq!(m30["largest_share"], "1.000");
    assert_eq!(m30["half_count"], 1);
    assert_eq!(top(&m30), vec![(addr(&c), 30)]);

    // The windows of 500 and 1,000 are longer than the chain: all 150 blocks (the genesis block is
    // nobody's). Block 5 is `a`'s (equal outputs: the first), block 6 is `b`'s (the larger), block
    // 7 is `a`'s (a data carrier is no address), block 8 is nobody's.
    for requested in [500, 1_000] {
        let n = ex.network_json(Some(requested)).unwrap();
        assert_eq!(
            (&n["requested"], &n["window"]),
            (&json!(requested), &json!(150))
        );
        let m = &n["miners"];
        assert_eq!(
            (&m["from_height"], &m["to_height"]),
            (&json!(1), &json!(150))
        );
        assert_eq!(
            (&m["blocks"], &m["unattributed"], &m["addresses"]),
            (&json!(150), &json!(1), &json!(3))
        );
        assert_eq!(top(m), vec![(addr(&a), 68), (addr(&b), 41), (addr(&c), 40)]);
        // Shares are of all 150 blocks, rounded down to three places: 68/150, 41/150, 40/150.
        let shares: Vec<&str> = m["top"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["share"].as_str().unwrap())
            .collect();
        assert_eq!(shares, ["0.453", "0.273", "0.266"]);
        assert_eq!(m["largest_share"], "0.453");
        // 68 of 150 is not more than half; 68 + 41 = 109 is.
        assert_eq!(m["half_count"], 2);
    }

    // By day: 144 blocks of regtest to a day; day 0 is blocks 1 to 143 (block 0 is nobody's), day 1
    // is 144 to 150.
    let h = &n["history"];
    assert_eq!((&h["bucket_blocks"], &h["days"]), (&json!(144), &json!(2)));
    let days = h["buckets"].as_array().unwrap();
    assert_eq!(days.len(), 2);
    let d0 = &days[0];
    assert_eq!(
        (
            &d0["index"],
            &d0["from_height"],
            &d0["to_height"],
            &d0["blocks"]
        ),
        (&json!(0), &json!(1), &json!(143), &json!(143))
    );
    assert_eq!(
        (&d0["first_time"], &d0["last_time"]),
        (&json!(time(1)), &json!(time(143)))
    );
    // Blocks 1 to 143: `a` 68, `b` 41 (71 to 110 and block 6), `c` 33 (111 to 143), none 1.
    assert_eq!(
        (&d0["unattributed"], &d0["addresses"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(d0["largest_share"], "0.475", "68 of 143");
    assert_eq!(
        d0["half_count"], 2,
        "68 is under half of 143, 68 and 41 are over it"
    );
    let d1 = &days[1];
    assert_eq!(
        (
            &d1["index"],
            &d1["from_height"],
            &d1["to_height"],
            &d1["blocks"]
        ),
        (&json!(1), &json!(144), &json!(150), &json!(7))
    );
    // A day carries its figures, not its list of addresses: the page never shows one, and a long
    // chain has ninety of them. The window's own list is the one with addresses.
    for d in days {
        let keys: BTreeSet<&str> = d.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "addresses",
                "blocks",
                "first_time",
                "from_height",
                "half_count",
                "index",
                "largest_share",
                "last_time",
                "to_height",
                "unattributed",
            ]),
            "{d}"
        );
    }
    assert!(
        m.get("top")
            .is_some_and(|t| t.as_array().unwrap().len() == 3)
    );
    assert_eq!(
        (
            &d1["addresses"],
            &d1["largest_share"],
            &d1["half_count"],
            &d1["unattributed"]
        ),
        (&json!(1), &json!("1.000"), &json!(1), &json!(0))
    );

    // Only the windows the page offers.
    assert!(matches!(
        ex.network_json(Some(10)),
        Err(ExplorerError::BadRequest(_))
    ));
    // The default is the mining page's 120.
    assert_eq!(
        ex.network_json(None).unwrap()["miners"],
        ex.network_json(Some(120)).unwrap()["miners"]
    );
}

#[test]
fn exactly_half_is_not_more_than_half_and_a_short_chain_is_counted_whole() {
    let s = Server::start();
    let [a, b, _] = keys();
    // 20 blocks each to `a` and `b`: a window of 120 is longer than the chain.
    for h in 1..=40u32 {
        s.build(time(h), if h <= 20 { &a } else { &b }, |_| {});
    }
    let ex = s.explorer("short");
    sync(&ex);
    let n = ex.network_json(Some(120)).unwrap();
    assert_eq!((&n["requested"], &n["window"]), (&json!(120), &json!(40)));
    let m = &n["miners"];
    assert_eq!(m["blocks"], 40);
    assert_eq!(m["largest_share"], "0.500");
    assert_eq!(
        m["half_count"], 2,
        "20 of 40 is half, which is not more than half"
    );
    // The last 30: 10 to `a`, 20 to `b`; `b` alone has more than half.
    let m = &ex.network_json(Some(30)).unwrap()["miners"];
    assert_eq!(top(m), vec![(addr(&b), 20), (addr(&a), 10)]);
    assert_eq!(
        (&m["largest_share"], &m["half_count"]),
        (&json!("0.666"), &json!(1))
    );
    // One day only.
    let h = &ex.network_json(Some(30)).unwrap()["history"];
    assert_eq!(h["days"], 1);
    assert_eq!(h["buckets"][0]["blocks"], 40);
}

#[test]
fn nothing_is_counted_before_there_is_a_block_to_count() {
    let s = Server::start();
    // An index that has not synced: no tip.
    let ex = s.explorer("empty");
    let n = ex.network_json(Some(120)).unwrap();
    assert_eq!(n["tip"], Value::Null);
    assert_eq!(n["window"], 0);
    // Only the genesis block, which nobody mined.
    sync(&ex);
    let n = ex.network_json(Some(120)).unwrap();
    assert_eq!(n["tip"]["height"], 0);
    assert_eq!(n["window"], 0);
    let m = &n["miners"];
    assert_eq!(
        (&m["blocks"], &m["addresses"], &m["unattributed"]),
        (&json!(0), &json!(0), &json!(0))
    );
    assert_eq!(m["largest_share"], "0.000");
    assert_eq!(
        m["half_count"],
        Value::Null,
        "no blocks, so no number of addresses"
    );
    assert_eq!(m["top"], json!([]));
    assert_eq!(n["history"]["buckets"], json!([]));
}

/// What two indexes of the same chain must agree on.
fn spread(ex: &Explorer) -> Value {
    json!([
        ex.network_json(Some(30)).unwrap()["miners"].clone(),
        ex.network_json(Some(120)).unwrap()["miners"].clone(),
        ex.network_json(Some(1_000)).unwrap()["miners"].clone(),
        ex.network_json(Some(1_000)).unwrap()["history"].clone(),
    ])
}

#[test]
fn a_reorganisation_moves_the_payouts_and_the_index_matches_a_fresh_rebuild() {
    let s = Server::start();
    let [a, b, c] = keys();
    chain_by_hand(&s, [&a, &b, &c]);
    let ex = s.explorer("reorg");
    sync(&ex);
    let before = spread(&ex);
    assert_eq!(
        ex.network_json(Some(30)).unwrap()["miners"]["addresses"],
        1,
        "only `c` in the last 30"
    );

    // Blocks 141 to 150 are undone, and ten blocks to `a` come instead (at other times, so they
    // are other blocks).
    let h141 = s.node.state().chain.block_hash(141).unwrap();
    s.node.invalidate_block(h141).unwrap();
    for h in 141..=150u32 {
        s.build(time(h) + 7, &a, |_| {});
    }
    sync(&ex);
    let after = spread(&ex);
    assert_ne!(before, after);
    let m30 = ex.network_json(Some(30)).unwrap()["miners"].clone();
    assert_eq!(top(&m30), vec![(addr(&c), 20), (addr(&a), 10)]);
    let fresh = s.explorer("fresh");
    sync(&fresh);
    assert_eq!(spread(&ex), spread(&fresh));
    // The reorganisation shows in the log of the explorer that followed it, and only there.
    assert_eq!(ex.network_json(Some(30)).unwrap()["reorgs"]["recorded"], 1);
    assert_eq!(
        fresh.network_json(Some(30)).unwrap()["reorgs"]["recorded"],
        0
    );
    assert_eq!(
        ex.network_json(Some(30)).unwrap()["reorgs"]["histogram"]["entries"],
        1
    );
    assert_eq!(
        ex.network_json(Some(30)).unwrap()["reorgs"]["reorgs"][0]["depth"],
        10
    );
}

#[test]
fn a_tip_seen_again_after_reorganisations_shows_them_all() {
    // The figures of a tip are kept for that tip, but the reorganisation log is this explorer's
    // history, not the chain's: when the chain comes back to a tip it had before, the log has grown.
    let s = Server::start();
    let [a, b, _] = keys();
    for h in 1..=5u32 {
        s.build(time(h), &a, |_| {});
    }
    let ex = s.explorer("again");
    sync(&ex);
    let first = s.node.state().chain.tip().hash;
    assert_eq!(ex.network_json(Some(30)).unwrap()["reorgs"]["recorded"], 0);

    // Block 5 is replaced by one to `b`, then that one is given up and block 5 is back.
    s.node.invalidate_block(first).unwrap();
    s.build(time(5) + 7, &b, |_| {});
    let second = s.node.state().chain.tip().hash;
    assert_ne!(first, second);
    sync(&ex);
    assert_eq!(ex.network_json(Some(30)).unwrap()["reorgs"]["recorded"], 1);
    s.node.invalidate_block(second).unwrap();
    s.node.reconsider_block(first).unwrap();
    assert_eq!(s.node.state().chain.tip().hash, first);
    sync(&ex);

    let n = ex.network_json(Some(30)).unwrap();
    assert_eq!(n["tip"]["hash"], first.to_string());
    assert_eq!(n["reorgs"]["recorded"], 2, "{}", n["reorgs"]);
    assert_eq!(n["reorgs"], ex.reorgs_json(Some(5)).unwrap());
}

/// The raw `payouts` table and its mark in `meta`, as an index from before payouts were kept, or
/// one an older explorer applied blocks to, has them.
mod raw {
    use redb::{ReadableDatabase, ReadableTable};

    const PAYOUTS: redb::TableDefinition<'_, u32, &[u8]> = redb::TableDefinition::new("payouts");
    const META: redb::TableDefinition<'_, &str, &[u8]> = redb::TableDefinition::new("meta");

    pub(super) fn rows(path: &std::path::Path) -> Vec<(u32, Vec<u8>)> {
        let db = redb::Database::create(path).unwrap();
        let txn = db.begin_read().unwrap();
        let table = txn.open_table(PAYOUTS).unwrap();
        table
            .iter()
            .unwrap()
            .map(|r| {
                let (k, v) = r.unwrap();
                (k.value(), v.value().to_vec())
            })
            .collect()
    }

    /// Drop the table, and the mark unless `keep_mark`.
    pub(super) fn drop_table(path: &std::path::Path, keep_mark: bool) {
        let db = redb::Database::create(path).unwrap();
        let txn = db.begin_write().unwrap();
        txn.delete_table(PAYOUTS).unwrap();
        if !keep_mark {
            txn.open_table(META).unwrap().remove("payouts").unwrap();
        }
        txn.commit().unwrap();
    }

    /// Take the row of `height` out, leaving the mark as it is: what an older explorer leaves
    /// after it undid that block.
    pub(super) fn forget_row(path: &std::path::Path, height: u32) {
        let db = redb::Database::create(path).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(PAYOUTS).unwrap().remove(height).unwrap();
        // An older explorer never wrote the mark: set it to something that is not the tip.
        txn.open_table(META)
            .unwrap()
            .insert("payouts", [0u8; 3].as_slice())
            .unwrap();
        txn.commit().unwrap();
    }
}

#[test]
fn the_payout_table_is_filled_in_for_an_index_made_before_it_and_after_an_older_explorer() {
    let s = Server::start();
    let [a, b, c] = keys();
    chain_by_hand(&s, [&a, &b, &c]);
    let path = s.dir.path().join("old.redb");
    let params = ltr_consensus::params(Network::Regtest);
    let want = {
        let ex = s.explorer("old");
        sync(&ex);
        spread(&ex)
    };
    let rows = raw::rows(&path);
    // 150 blocks, none for block 8 (no spendable output): 149 rows, and the genesis block has none.
    assert_eq!(rows.len(), 149);
    assert!(rows.iter().all(|(h, _)| (1..=150).contains(h) && *h != 8));

    // An index from before the table: neither it nor its mark.
    raw::drop_table(&path, false);
    {
        let index = Index::open(&path, params).unwrap();
        drop(index);
    }
    assert_eq!(raw::rows(&path), rows, "the same rows, from the outputs");
    assert_eq!(spread(&s.explorer("old")), want);

    // The table is there but one of its rows is not (an older explorer applied a block, or undid
    // one, and never knew the table): the mark is not the tip, and the table is rebuilt.
    raw::forget_row(&path, 150);
    assert_eq!(raw::rows(&path).len(), 148);
    drop(Index::open(&path, params).unwrap());
    assert_eq!(raw::rows(&path), rows);
    assert_eq!(spread(&s.explorer("old")), want);

    // An index that is already right is left alone: opening it again changes no row.
    drop(Index::open(&path, params).unwrap());
    assert_eq!(raw::rows(&path), rows);
}

/// A node that answers `gethealth` with `result` (a fixed JSON-RPC answer), and how often it was
/// asked; any other method is an error.
fn fake_node(s: &Server, result: Value) -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let app = Router::new().route(
        "/",
        post(move |Json(body): Json<Value>| {
            let counter = Arc::clone(&counter);
            let result = result.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                if body["method"] == "gethealth" {
                    Json(json!({ "jsonrpc": "2.0", "id": 1, "result": result, "error": null }))
                } else {
                    Json(json!({ "jsonrpc": "2.0", "id": 1, "result": null,
                                 "error": { "code": -32601, "message": "no such method" } }))
                }
            }
        }),
    );
    let listener =
        s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    s.rt.spawn(async move { axum::serve(listener, app).await });
    (url, asked)
}

/// An explorer with no blocks, whose node is at `url`.
fn explorer_at(s: &Server, name: &str, url: &str) -> Explorer {
    let index = Index::open(
        &s.dir.path().join(format!("{name}.redb")),
        ltr_consensus::params(Network::Regtest),
    )
    .unwrap();
    let client = Client::with_user(url, "u", "p", Duration::from_secs(5));
    Explorer::new(
        ltr_consensus::params(Network::Regtest),
        index,
        NodeClient::new(client),
    )
}

#[test]
fn the_node_counts_of_addresses_are_passed_on_exactly_and_asked_for_rarely() {
    let s = Server::start();
    let health = json!({
        "status": "ok",
        "peers": {
            "connections": 3, "connections_in": 1, "connections_out": 2, "handshaken": 3,
            "networks": { "ipv4": 3, "ipv6": 0, "onion": 0, "i2p": 0 },
            "networkactive": true,
            "known_addresses": 14,
            "tried_addresses": 5,
            "address_networks": {
                "ipv4": { "known": 9, "tried": 3 },
                "ipv6": { "known": 2, "tried": 1 },
                "onion": { "known": 2, "tried": 1 },
                "i2p": { "known": 1, "tried": 0 },
            },
        },
    });
    let (url, asked) = fake_node(&s, health);
    let ex = explorer_at(&s, "nodes", &url);
    let nodes = ex.network_json(Some(120)).unwrap()["nodes"].clone();
    assert_eq!(nodes["available"], true);
    assert_eq!((&nodes["known"], &nodes["tried"]), (&json!(14), &json!(5)));
    assert_eq!(
        nodes["networks"],
        json!({
            "ipv4": { "known": 9, "tried": 3 },
            "ipv6": { "known": 2, "tried": 1 },
            "onion": { "known": 2, "tried": 1 },
            "i2p": { "known": 1, "tried": 0 },
        })
    );
    let at = nodes["fetched_at"].as_u64().unwrap();
    assert!(at > 1_700_000_000, "the explorer's clock: {at}");
    // Every visitor within the minute gets the same answer, from one request to the node.
    for _ in 0..5 {
        assert_eq!(ex.network_json(Some(30)).unwrap()["nodes"], nodes);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // Counts only: nothing that looks like an address of the node's peers.
    assert!(!nodes.to_string().contains("addr"), "{nodes}");
}

#[test]
fn counts_the_operator_hides_are_never_asked_for_and_the_answer_says_so() {
    let s = Server::start();
    let health = json!({
        "status": "ok",
        "peers": {
            "connections": 3, "networks": { "ipv4": 3 },
            "known_addresses": 14, "tried_addresses": 5,
            "address_networks": {
                "ipv4": { "known": 14, "tried": 5 },
                "ipv6": { "known": 0, "tried": 0 },
                "onion": { "known": 0, "tried": 0 },
                "i2p": { "known": 0, "tried": 0 },
            },
        },
    });
    let hidden = json!({ "available": false, "reason": "hidden" });

    // The default asks, as before: the same node, the same figures, one request to it.
    let (url, asked) = fake_node(&s, health.clone());
    let shown = explorer_at(&s, "shown", &url);
    assert_eq!(shown.network_json(Some(30)).unwrap()["nodes"]["known"], 14);
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // With the counts hidden the node is not asked at all, on any request, and the answer is the
    // same for every window; nothing but the word is said.
    let (url, asked) = fake_node(&s, health);
    let ex = explorer_at(&s, "hidden", &url).with_node_counts(false);
    for window in [30, 120, 500, 1_000, 30] {
        assert_eq!(ex.network_json(Some(window)).unwrap()["nodes"], hidden);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0, "the node was asked");

    // The chain's own figures are all there as before.
    let [a, ..] = keys();
    for h in 1..=3u32 {
        s.build(time(h), &a, |_| {});
    }
    let index = Index::open(
        &s.dir.path().join("hiddenchain.redb"),
        ltr_consensus::params(Network::Regtest),
    )
    .unwrap();
    let client = Client::with_user(&s.url, "u", "p", Duration::from_secs(30));
    let ex = Explorer::new(
        ltr_consensus::params(Network::Regtest),
        index,
        NodeClient::new(client),
    )
    .with_node_counts(false);
    sync(&ex);
    let n = ex.network_json(Some(30)).unwrap();
    assert_eq!(n["nodes"], hidden);
    assert_eq!(n["miners"]["blocks"], 3);
}

#[test]
fn a_node_without_counts_is_said_to_have_none_and_is_not_pestered() {
    let s = Server::start();
    // No P2P service: `peers` is null.
    let (url, asked) = fake_node(&s, json!({ "status": "ok", "peers": null }));
    let ex = explorer_at(&s, "nop2p", &url);
    let nodes = ex.network_json(Some(120)).unwrap()["nodes"].clone();
    assert_eq!(nodes["available"], false);
    assert!(nodes["reason"].as_str().unwrap().contains("P2P"), "{nodes}");
    assert!(nodes.get("known").is_none());
    for _ in 0..3 {
        ex.network_json(Some(120)).unwrap();
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // A node older than the counts: `peers` without them.
    let (url, _) = fake_node(
        &s,
        json!({ "peers": { "connections": 1, "networks": { "ipv4": 1 } } }),
    );
    let ex = explorer_at(&s, "oldnode", &url);
    let nodes = ex.network_json(Some(120)).unwrap()["nodes"].clone();
    assert_eq!(nodes["available"], false);
    assert!(
        nodes["reason"].as_str().unwrap().contains("address counts"),
        "{nodes}"
    );

    // A node that does not answer, which is what the real one does through a closed port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let dead = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&dead);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counter.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    let ex = explorer_at(&s, "dead", &url);
    let nodes = ex.network_json(Some(120)).unwrap()["nodes"].clone();
    assert_eq!(nodes["available"], false);
    let after_first = dead.load(Ordering::SeqCst);
    assert!(after_first >= 1);
    for _ in 0..3 {
        assert_eq!(ex.network_json(Some(120)).unwrap()["nodes"], nodes);
    }
    assert_eq!(
        dead.load(Ordering::SeqCst),
        after_first,
        "not asked again at once"
    );

    // The real node here runs no P2P service: said so, with the chain's figures all the same.
    let s2 = Server::start();
    let [a, ..] = keys();
    for h in 1..=3u32 {
        s2.build(time(h), &a, |_| {});
    }
    let ex = s2.explorer("real");
    sync(&ex);
    let n = ex.network_json(Some(30)).unwrap();
    assert_eq!(n["nodes"]["available"], false);
    assert_eq!(n["miners"]["blocks"], 3);
}

#[test]
fn the_route_answers_with_the_same_figures_and_refuses_other_windows() {
    let s = Server::start();
    let [a, b, c] = keys();
    chain_by_hand(&s, [&a, &b, &c]);
    let ex = s.explorer("http");
    sync(&ex);
    let app = api::router(Arc::clone(&ex), None, None);
    let listener =
        s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    s.rt.spawn(async move { axum::serve(listener, app).await });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let get = |path: &str| {
        let mut r = agent.get(&format!("{base}{path}")).call().unwrap();
        let status = r.status().as_u16();
        let body: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        (status, body)
    };
    let (status, v) = get("/api/network?window=500");
    assert_eq!(status, 200);
    assert_eq!(v, ex.network_json(Some(500)).unwrap());
    assert_eq!(v["miners"]["blocks"], 150);
    let (status, v) = get("/api/network");
    assert_eq!(status, 200);
    assert_eq!(v["requested"], 120);
    for bad in ["/api/network?window=10", "/api/network?window=x"] {
        let (status, v) = get(bad);
        assert_eq!(status, 400, "{bad}");
        assert!(v["error"].as_str().unwrap().len() > 5);
    }
    // Every address of a top list is one the address page knows.
    let (_, v) = get("/api/network?window=1000");
    let addresses: BTreeSet<String> = top(&v["miners"]).into_iter().map(|(a, _)| a).collect();
    assert_eq!(addresses, [&a, &b, &c].map(addr).into_iter().collect());
    for address in addresses {
        assert_eq!(get(&format!("/api/address/{address}")).0, 200);
    }
}
