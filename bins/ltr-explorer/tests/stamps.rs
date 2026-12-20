//! File stamps in the explorer (docs/EXPLORER.md, "File stamps"): a stamp is found by its digest
//! while it waits in the mempool and once mined, follows a reorganisation like the transaction
//! that carries it, matches a fresh rebuild, is filled in for an index made before stamps were
//! indexed, and is served at `/api/stamp/<digest>`.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_explorer::index::Index;
use ltr_explorer::node::NodeClient;
use ltr_explorer::sync::sync_once;
use ltr_explorer::{Explorer, ExplorerError, api};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Amount, COIN, Network, OutPoint, Transaction, TxOut, Txid, stamp};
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

    fn mine(&self, n: u32, key: &TestKey) {
        self.node.generate(n, &key.lock(), 1_000_000).unwrap();
    }

    fn coinbase(&self, height: u32) -> Txid {
        let st = self.node.state();
        let hash = st.chain.block_hash(height).unwrap();
        st.chain.read_block(&hash).unwrap().unwrap().txs[0].txid()
    }
}

fn sync(ex: &Explorer) {
    sync_once(ex, &AtomicBool::new(false)).unwrap();
}

/// A transaction from `from`'s coinbase at `height` paying `outputs`, signed and submitted.
fn pay(s: &Server, from: &TestKey, height: u32, outputs: Vec<TxOut>) -> Transaction {
    let prev = TxOut {
        value: Amount::from_units(50 * COIN),
        lock: from.lock(),
    };
    let mut tx = spend(&[OutPoint::new(s.coinbase(height), 0)], outputs);
    sign_p2pqh(&mut tx, 0, from, &[prev], s.node.params().genesis_hash);
    s.node
        .submit_tx(tx.clone())
        .expect("a stamp is a standard transaction");
    tx
}

fn carrier(digest: &stamp::Hash256) -> TxOut {
    TxOut {
        value: Amount::ZERO,
        lock: stamp::lock(digest),
    }
}

#[test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one scenario, step by step
fn stamps_are_found_by_digest_through_the_mempool_blocks_and_a_reorganisation() {
    let s = Server::start();
    let (a, b) = (TestKey::new(1), TestKey::new(2));
    s.mine(101, &a);
    let ex = s.explorer("main");
    sync(&ex);

    let file = b"minutes of the meeting, 20 December";
    let digest = stamp::digest(file);
    let hex = digest.to_string();
    // Nothing yet.
    let none = ex.stamp(&hex).unwrap();
    assert_eq!(none["found"], false);
    assert_eq!(none["digest"], json!(hex));
    assert_eq!(none["stamps"], json!([]));
    // Not a digest: refused.
    assert!(matches!(ex.stamp("abc"), Err(ExplorerError::BadRequest(_))));
    assert!(matches!(
        ex.stamp(&"zz".repeat(32)),
        Err(ExplorerError::BadRequest(_))
    ));
    // Upper case is the same digest.
    assert_eq!(ex.stamp(&hex.to_uppercase()).unwrap()["digest"], json!(hex));

    // Stamped: the stamp after the change output, waiting in the mempool.
    let tx = pay(&s, &a, 1, vec![a.out(50 * COIN - 20_000), carrier(&digest)]);
    let txid = tx.txid().to_string();
    sync(&ex);
    let pending = ex.stamp(&hex).unwrap();
    assert_eq!(pending["found"], true, "{pending}");
    let p = &pending["stamps"][0];
    assert_eq!(
        (&p["txid"], &p["vout"], &p["confirmed"], &p["confirmations"]),
        (&json!(txid), &json!(1), &json!(false), &json!(0))
    );
    assert!(p["first_seen"].is_u64());
    // The transaction page shows the stamp's data carrier as it is.
    let t = ex.tx(&txid).unwrap();
    assert_eq!(t["vout"][1]["lock"]["type"], "data");
    assert_eq!(
        t["vout"][1]["lock"]["program"],
        json!(::hex::encode(stamp::payload(&digest)))
    );

    // Mined in block 102: confirmed, with its block.
    s.mine(1, &b);
    sync(&ex);
    let mined = ex.stamp(&hex).unwrap();
    let m = &mined["stamps"][0];
    let h102 = s.node.state().chain.block_hash(102).unwrap();
    assert_eq!(mined["stamps"].as_array().unwrap().len(), 1, "{mined}");
    assert_eq!(m["confirmed"], true);
    assert_eq!(m["block_height"], 102);
    assert_eq!(m["block_hash"], json!(h102.to_string()));
    assert_eq!(
        m["block_time"],
        json!(s.node.state().chain.entry(&h102).unwrap().header.time)
    );
    assert_eq!(m["confirmations"], 1);
    assert_eq!(mined["tip_height"], 102);

    // A second stamp of the same file later, and one of another file in the same block: the
    // first is listed first; the other file's digest finds only its own.
    let other = stamp::digest(b"another file");
    pay(&s, &a, 2, vec![carrier(&digest), a.out(50 * COIN - 20_000)]);
    pay(&s, &a, 3, vec![a.out(50 * COIN - 20_000), carrier(&other)]);
    s.mine(1, &b);
    sync(&ex);
    let two = ex.stamp(&hex).unwrap();
    let list = two["stamps"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{two}");
    assert_eq!(list[0]["txid"], json!(txid));
    assert_eq!(list[0]["confirmations"], 2);
    assert_eq!(
        (&list[1]["block_height"], &list[1]["vout"]),
        (&json!(103), &json!(0))
    );
    let o = ex.stamp(&other.to_string()).unwrap();
    assert_eq!(o["stamps"].as_array().unwrap().len(), 1);
    // A changed file is not found.
    let changed = stamp::digest(b"minutes of the meeting, 21 December");
    assert_eq!(ex.stamp(&changed.to_string()).unwrap()["found"], false);

    // Reorganisation: blocks 102 and 103 are undone; both stamps go back to the mempool.
    s.node.invalidate_block(h102).unwrap();
    sync(&ex);
    let back = ex.stamp(&hex).unwrap();
    let list = back["stamps"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{back}");
    assert!(list.iter().all(|x| x["confirmed"] == false), "{back}");
    // Mined again on the other branch; the stamps match a fresh rebuild.
    s.mine(3, &b);
    sync(&ex);
    let fresh = s.explorer("fresh");
    sync(&fresh);
    let ours = ex.stamp(&hex).unwrap();
    assert_eq!(ours["stamps"].as_array().unwrap().len(), 2);
    assert!(
        ours["stamps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["confirmed"] == true)
    );
    assert_eq!(ours, fresh.stamp(&hex).unwrap());
    assert_eq!(
        ex.stamp(&other.to_string()).unwrap(),
        fresh.stamp(&other.to_string()).unwrap()
    );

    // Over HTTP: the route, and a bad digest is a 400.
    let app = api::router(Arc::clone(&ex), None, None);
    let listener =
        s.rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    s.rt.spawn(async move { axum::serve(listener, app).await });
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut r = agent
        .get(&format!("{base}/api/stamp/{hex}"))
        .call()
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
    assert_eq!(v, ours);
    let r = agent
        .get(&format!("{base}/api/stamp/nothex"))
        .call()
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
}

#[test]
fn an_index_from_before_stamps_fills_them_in_when_opened() {
    let s = Server::start();
    let a = TestKey::new(1);
    s.mine(101, &a);
    let digest = stamp::digest(b"a file stamped before the explorer indexed stamps");
    pay(&s, &a, 1, vec![a.out(50 * COIN - 20_000), carrier(&digest)]);
    s.mine(1, &a);
    let path = s.dir.path().join("old.redb");
    {
        let ex = s.explorer("old");
        sync(&ex);
        assert_eq!(ex.stamp(&digest.to_string()).unwrap()["found"], true);
    }
    // Make it an index of the format before: no stamp table, no mark that it is complete.
    {
        let db = redb::Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let t: redb::TableDefinition<'_, &[u8], &[u8]> = redb::TableDefinition::new("stamps");
            txn.delete_table(t).unwrap();
            let meta: redb::TableDefinition<'_, &str, &[u8]> = redb::TableDefinition::new("meta");
            txn.open_table(meta).unwrap().remove("stamps").unwrap();
        }
        txn.commit().unwrap();
    }
    let ex = s.explorer("old");
    let v = ex.stamp(&digest.to_string()).unwrap();
    assert_eq!(v["found"], true, "{v}");
    assert_eq!(v["stamps"][0]["block_height"], 102);
    assert_eq!(v["stamps"][0]["vout"], 1);
}

/// The raw `stamps` table and its mark in `meta`, as an explorer binary from before stamps were
/// indexed leaves them: it applies and undoes blocks without touching either.
mod older_binary {
    use redb::{ReadableDatabase, ReadableTable};

    pub(super) const STAMPS: redb::TableDefinition<'_, &[u8], &[u8]> =
        redb::TableDefinition::new("stamps");
    pub(super) const META: redb::TableDefinition<'_, &str, &[u8]> =
        redb::TableDefinition::new("meta");

    pub(super) fn read(path: &std::path::Path) -> (Vec<Vec<u8>>, Option<Vec<u8>>) {
        let db = redb::Database::create(path).unwrap();
        let txn = db.begin_read().unwrap();
        let rows = txn
            .open_table(STAMPS)
            .unwrap()
            .iter()
            .unwrap()
            .map(|r| r.unwrap().0.value().to_vec())
            .collect();
        let mark = txn
            .open_table(META)
            .unwrap()
            .get("stamps")
            .unwrap()
            .map(|v| v.value().to_vec());
        (rows, mark)
    }

    pub(super) fn write(path: &std::path::Path, rows: &[Vec<u8>], mark: Option<&[u8]>) {
        let db = redb::Database::create(path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            txn.delete_table(STAMPS).unwrap();
            let mut t = txn.open_table(STAMPS).unwrap();
            for k in rows {
                t.insert(k.as_slice(), [].as_slice()).unwrap();
            }
            let mut meta = txn.open_table(META).unwrap();
            match mark {
                Some(m) => meta.insert("stamps", m).unwrap(),
                None => meta.remove("stamps").unwrap(),
            };
        }
        txn.commit().unwrap();
    }
}

#[test]
fn stamps_are_rebuilt_after_an_older_explorer_ran_on_the_index() {
    let s = Server::start();
    let a = TestKey::new(1);
    s.mine(101, &a);
    let params = ltr_consensus::params(Network::Regtest);
    let path = s.dir.path().join("down.redb");
    let first = stamp::digest(b"stamped while the current explorer ran");
    let second = stamp::digest(b"stamped while an older explorer ran");
    pay(&s, &a, 1, vec![a.out(50 * COIN - 20_000), carrier(&first)]);
    s.mine(1, &a);
    sync(&s.explorer("down"));
    let (rows_at_102, mark_at_102) = older_binary::read(&path);
    assert_eq!(rows_at_102.len(), 1);

    // Block 103 with a second stamp, applied by an older binary: no row, the mark as it was.
    pay(&s, &a, 2, vec![a.out(50 * COIN - 20_000), carrier(&second)]);
    s.mine(1, &a);
    sync(&s.explorer("down"));
    let (rows_at_103, _) = older_binary::read(&path);
    assert_eq!(rows_at_103.len(), 2);
    older_binary::write(&path, &rows_at_102, mark_at_102.as_deref());
    // The current binary opens it again: the hole is filled.
    {
        let index = Index::open(&path, params).unwrap();
        let (found, more) = index.stamps(&second, 20).unwrap();
        assert!(!more);
        assert_eq!(found.len(), 1, "the stamp in block 103 is indexed again");
        assert_eq!((found[0].height, found[0].vout), (103, 1));
        assert_eq!(index.stamps(&first, 20).unwrap().0.len(), 1);
    }

    // Block 103 undone by an older binary: its stamp row stays behind, with the mark as it was.
    let (rows_now, mark_now) = older_binary::read(&path);
    assert_eq!(rows_now, rows_at_103);
    let h103 = s.node.state().chain.block_hash(103).unwrap();
    s.node.invalidate_block(h103).unwrap();
    sync(&s.explorer("down"));
    assert_eq!(older_binary::read(&path).0.len(), 1);
    older_binary::write(&path, &rows_at_103, mark_now.as_deref());
    // The current binary opens it again: the row of the undone block is gone.
    let index = Index::open(&path, params).unwrap();
    assert_eq!(index.stamps(&second, 20).unwrap().0, Vec::new());
    assert_eq!(index.stamps(&first, 20).unwrap().0.len(), 1);
}
