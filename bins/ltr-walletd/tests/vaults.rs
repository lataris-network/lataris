//! Vaults through `ltr-walletd`'s JSON-RPC API ([WAL-15], docs/WALLET.md "Vaults"): the services
//! of an owner and of a recovery key's holder as real processes over a regtest node; a recovery
//! vault's sheet carried from one to the other as text and claimed after the delay; a locked vault
//! spent from its height; a shared wallet beside a wallet with a vault; and the one switch that
//! refuses every vault method on main.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{
    Address, Amount, Network, OutPoint, OutputLock, Transaction, TxIn, TxOut, Witness,
};
use ltr_rpc::client::{Client, ClientError};
use ltr_wallet::pslt::{OutputRole, Pslt, TreeInput};
use ltr_wallet::treevault::{self, VaultSheet};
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

/// How the node answers the wallet service ([`TestNode::answers`]).
#[repr(u8)]
#[derive(Clone, Copy)]
enum Answers {
    /// As a node does.
    All,
    /// The node takes a transaction sent to it, but its answer never arrives.
    SendLost,
    /// The node refuses a transaction sent to it.
    SendRefused,
    /// The node no longer has the data of any block (it is pruned).
    BlocksGone,
    /// The node is still in its initial block download.
    CatchingUp,
    /// Nothing reaches the node.
    None,
}

/// The node's answers as [`Answers`] says.
async fn answer_as(State(mode): State<Arc<AtomicU8>>, req: Request, next: Next) -> Response {
    let mode = mode.load(Ordering::SeqCst);
    if mode == Answers::None as u8 {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let (parts, body) = req.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let method = b"sendrawtransaction";
    let sends = body.windows(method.len()).any(|w| w == method);
    if sends && mode == Answers::SendRefused as u8 {
        let error = json!({ "code": -26, "message": "refused by the test node" });
        return axum::Json(json!({ "jsonrpc": "2.0", "id": 1, "error": error })).into_response();
    }
    let calls = |method: &[u8]| body.windows(method.len()).any(|w| w == method);
    if mode == Answers::BlocksGone as u8 && calls(b"\"getblock\"") {
        let error = json!({ "code": -1, "message": "block not available (pruned data)" });
        return axum::Json(json!({ "jsonrpc": "2.0", "id": 1, "error": error })).into_response();
    }
    if mode == Answers::CatchingUp as u8 && calls(b"\"getblockchaininfo\"") {
        let info = json!({ "chain": "regtest", "initialblockdownload": true });
        return axum::Json(json!({ "jsonrpc": "2.0", "id": 1, "result": info })).into_response();
    }
    let answer = next.run(Request::from_parts(parts, Body::from(body))).await;
    if sends && mode == Answers::SendLost as u8 {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    answer
}

/// A node in this process, served over HTTP with the real router and cookie.
struct TestNode {
    node: Arc<Node>,
    mode: Arc<AtomicU8>,
    datadir: PathBuf,
    url: String,
    net: Network,
    _rt: tokio::runtime::Runtime,
}

impl TestNode {
    fn start_on(datadir: &Path, net: Network) -> Self {
        let node = Arc::new(Node::open(NodeConfig::new(datadir.to_owned(), net)).unwrap());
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
        let mode = Arc::new(AtomicU8::new(Answers::All as u8));
        let app = app.layer(from_fn_with_state(Arc::clone(&mode), answer_as));
        rt.spawn(axum::serve(listener, app).into_future());
        Self {
            node,
            mode,
            datadir: datadir.to_owned(),
            url,
            net,
            _rt: rt,
        }
    }

    /// From now on the node answers the wallet service like this.
    fn answers(&self, how: Answers) {
        self.mode.store(how as u8, Ordering::SeqCst);
    }

    fn mine(&self, n: u32, to: &str) {
        let lock = Address::parse_for(to, self.net).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }

    fn height(&self) -> u32 {
        self.node.state().chain.height()
    }
}

struct Walletd {
    dir: PathBuf,
    port: u16,
    child: Option<Child>,
    log: PathBuf,
}

impl Walletd {
    fn start(node: &TestNode, dir: &Path) -> Self {
        let port = free_port();
        std::fs::create_dir_all(dir).unwrap();
        let log = dir.with_extension("log");
        let file = std::fs::File::create(&log).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
            .args([
                "--network",
                node.net.name(),
                "--datadir",
                &node.datadir.display().to_string(),
                "--walletdir",
                &dir.display().to_string(),
                "--rpcport",
                &port.to_string(),
                "--node-url",
                &node.url,
                "--poll-ms",
                "100",
            ])
            .stdout(Stdio::null())
            .stderr(file)
            .spawn()
            .unwrap();
        let w = Self {
            dir: dir.to_owned(),
            port,
            child: Some(child),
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

    fn refused(&self, method: &str, params: &Value) -> String {
        match self.call(method, params) {
            Err(ClientError::Rpc { message, .. }) => message,
            other => panic!("{method}: expected a refusal, got {other:?}"),
        }
    }

    fn wait_for(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let info = self.ok("getwalletinfo", &json!([]));
            if f(&info) {
                return info;
            }
            assert!(
                start.elapsed() < WAIT,
                "timed out waiting for {what}: {info}\nlog:\n{}",
                self.log_text()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_synced(&self, height: u32) {
        self.wait_for(&format!("sync to {height}"), |i| {
            i["synced_height"] == json!(height)
                && i["restore_scanning"] != json!(true)
                && i["rescanning"] != json!(true)
        });
    }

    fn vault(&self, id: &str) -> Value {
        let info = self.ok("getvaultinfo", &json!([]));
        info["vaults"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == json!(id))
            .cloned()
            .unwrap_or_else(|| panic!("no vault {id} in {info}"))
    }

    fn address(&self) -> String {
        self.ok("getnewaddress", &json!([]))
            .as_str()
            .unwrap()
            .to_owned()
    }
}

impl Drop for Walletd {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn units(v: &Value, key: &str) -> u64 {
    v[format!("{key}_units")]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} in {v}"))
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn vaults_through_the_service() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start_on(&tmp.path().join("node"), Network::Regtest);
    let owner = Walletd::start(&node, &tmp.path().join("owner"));
    owner.ok("createwallet", &json!({ "password": PW }));
    let heir = Walletd::start(&node, &tmp.path().join("heir"));
    heir.ok("createwallet", &json!({ "password": PW }));
    let miner = owner.address();
    node.mine(102, &miner);
    owner.wait_synced(102);
    heir.wait_synced(102);
    owner.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    heir.ok("unlock", &json!({ "password": PW, "timeout": 600 }));

    let info = owner.ok("getvaultinfo", &json!([]));
    assert_eq!(info["available"], json!(true), "{info}");
    assert_eq!(info["vaults"], json!([]));
    assert_eq!(info["main_switch"], json!(false));
    assert_eq!(info["max_delay_blocks"], json!(65_535));
    // What a person is told before a vault is made, in every answer that leads to one.
    assert_eq!(info["notice"], json!(treevault::VAULT_NOTICE));
    assert_eq!(info["notice_code"], json!("vault_keys_not_rescuable"));
    // Regtest never waits for the switch: no one-time vault scan.
    assert_eq!(
        owner.ok("getwalletinfo", &json!([]))["vault_scan"],
        json!(null)
    );
    assert!(info["block_seconds"].as_u64().unwrap() > 0);

    // The recovery key's holder gives its key; the owner makes a recovery vault with it.
    let rk = heir.ok("getvaultrecoverykey", &json!({}));
    assert_eq!(rk["notice_code"], json!("vault_keys_not_rescuable"));
    let key = rk["key"].as_str().unwrap().to_owned();
    assert!(key.starts_with("ltrkey1.regtest.0."), "{rk}");
    assert_eq!(rk["path"], json!("m/204'/1'/5'/1'/0'"));
    assert_eq!(
        heir.ok("getvaultrecoverykey", &json!({}))["key"],
        json!(key),
        "the same until new"
    );
    let delay = 6;
    let params = json!({
        "kind": "recovery", "amount": "3", "delay_blocks": delay, "recovery_key": key,
        "fee_rate": 2, "label": "For my sister",
    });
    let plan = owner.ok("createvault", &params);
    assert_eq!(plan["dry_run"], json!(true), "{plan}");
    assert!(units(&plan, "fee") > 0);
    assert_eq!(plan["recovery_fingerprint"], rk["fingerprint"]);
    let mut run = params.clone();
    run["dry_run"] = json!(false);
    let made = owner.ok("createvault", &run);
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["vault"]["label"], json!("For my sister"));
    assert!(
        made["address"].as_str().unwrap().starts_with("rlt1"),
        "{made}"
    );
    let sheet_text = made["sheet"]["text"].as_str().unwrap().to_owned();
    let file_name = made["sheet"]["file_name"].as_str().unwrap();
    // The whole vault id (its root, 64 hex digits): two vaults never share a file name.
    assert_eq!(file_name, format!("lataris-vault-regtest-{id}.json"));
    assert_eq!(made["sheet"]["recovery_fingerprint"], rk["fingerprint"]);
    // The service wrote the sheet into the wallet directory before it sent the funding.
    let written = Path::new(made["sheet"]["file"].as_str().expect("the sheet's file"));
    assert!(written.starts_with(&owner.dir), "{}", written.display());
    assert_eq!(written.file_name().unwrap().to_str(), Some(file_name));
    assert_eq!(std::fs::read_to_string(written).unwrap(), sheet_text);
    node.mine(1, &miner);
    owner.wait_synced(103);
    let v = owner.vault(&id);
    assert_eq!(
        (v["kind"].as_str(), v["role"].as_str()),
        (Some("recovery"), Some("owner")),
        "{v}"
    );
    assert_eq!(v["state"], json!("active"));
    assert_eq!(units(&v, "confirmed"), 300_000_000);
    assert_eq!(v["delay_blocks"], json!(delay));
    assert_eq!(v["claimable_from"], json!(103 + delay - 1));
    assert_eq!(
        owner.ok("getvaultsheet", &json!([id]))["text"],
        json!(sheet_text)
    );

    // The heir imports the sheet's text and finds the coin; it cannot claim before the delay. The
    // sheet is as an earlier version wrote it, with the first 16 digits of the check code only: that
    // is said, and the heir's own sheet has all 40 again.
    let check = made["sheet"]["checksum"].as_str().unwrap();
    assert_eq!(check.len(), 40, "{check}");
    let mut old = made["sheet"]["sheet"].clone();
    old["checksum"] = json!(check[..16]);
    let old = old.to_string();
    for (text, short) in [(&old, true), (&sheet_text, false)] {
        let plan = heir.ok(
            "importvaultsheet",
            &json!({ "sheet": text, "dry_run": true }),
        );
        assert_eq!(plan["checksum"], json!(check), "{plan}");
        assert_eq!(plan["short_checksum"], json!(short), "{plan}");
    }
    let imported = heir.ok("importvaultsheet", &json!({ "sheet": old }));
    assert_eq!(imported["vault"]["role"], json!("recovery"), "{imported}");
    assert_eq!(imported["short_checksum"], json!(true), "{imported}");
    assert_eq!(
        heir.ok("getvaultsheet", &json!([id]))["text"],
        json!(sheet_text)
    );
    assert!(imported["rescan_from"].as_u64().is_some());
    heir.wait_synced(103);
    heir.wait_for("the vault's coin", |_| {
        heir.vault(&id)["coin_count"] == json!(1)
    });
    assert_eq!(heir.vault(&id)["state"], json!("waiting"));
    let msg = heir.refused("spendvault", &json!({ "vault": id, "action": "claim" }));
    assert!(
        msg.contains(&format!("from block {}", 103 + delay - 1)),
        "{msg}"
    );
    let msg = owner.refused("spendvault", &json!({ "vault": id, "action": "claim" }));
    assert!(msg.contains("recovery key"), "{msg}");
    // A stranger's wallet refuses the sheet.
    let stranger = Walletd::start(&node, &tmp.path().join("stranger"));
    stranger.ok("createwallet", &json!({ "password": PW }));
    stranger.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    let msg = stranger.refused("importvaultsheet", &json!([sheet_text]));
    assert!(msg.contains("neither key"), "{msg}");

    // After the delay: the claim's dry run, then the claim.
    node.mine(delay - 1, &miner);
    let tip = node.height();
    heir.wait_synced(tip);
    assert_eq!(heir.vault(&id)["state"], json!("claimable"));
    let dry = heir.ok(
        "spendvault",
        &json!({ "vault": id, "action": "claim", "fee_rate": 2 }),
    );
    assert_eq!(
        (dry["dry_run"].as_bool(), dry["coins"].as_u64()),
        (Some(true), Some(1)),
        "{dry}"
    );
    assert_eq!(units(&dry, "amount") + units(&dry, "fee"), 300_000_000);
    assert_eq!(
        (dry["coins_left"].as_u64(), dry["coins_uneconomic"].as_u64()),
        (Some(0), Some(0)),
        "{dry}"
    );
    let claimed = heir.ok(
        "spendvault",
        &json!({ "vault": id, "action": "claim", "fee_rate": 2, "dry_run": false }),
    );
    assert_eq!(claimed["complete"], json!(true), "{claimed}");
    node.mine(1, &miner);
    heir.wait_synced(tip + 1);
    owner.wait_synced(tip + 1);
    let b = heir.ok("getbalances", &json!([]));
    assert_eq!(units(&b, "confirmed"), units(&dry, "amount"), "{b}");
    assert_eq!(owner.vault(&id)["state"], json!("closed"));
    assert_eq!(heir.vault(&id)["state"], json!("closed"));

    // A locked vault: refused before its height, spent at it.
    let tip = node.height();
    let made = owner.ok(
        "createvault",
        &json!({ "kind": "locked", "amount": "1", "unlock_height": tip + 3, "fee_rate": 2, "dry_run": false }),
    );
    assert!(
        made.get("sheet").is_none(),
        "a locked vault needs no sheet to be found: {made}"
    );
    let locked = made["vault"]["id"].as_str().unwrap().to_owned();
    node.mine(1, &miner);
    owner.wait_synced(tip + 1);
    assert_eq!(owner.vault(&locked)["state"], json!("locked"));
    let msg = owner.refused("spendvault", &json!({ "vault": locked, "action": "close" }));
    assert!(
        msg.contains(&format!("locked until block {}", tip + 3)),
        "{msg}"
    );
    let msg = owner.refused("spendvault", &json!({ "vault": locked, "action": "renew" }));
    assert!(msg.contains("only a recovery vault"), "{msg}");
    node.mine(2, &miner);
    owner.wait_synced(tip + 3);
    assert_eq!(owner.vault(&locked)["state"], json!("spendable"));
    let closed = owner.ok(
        "spendvault",
        &json!({ "vault": locked, "action": "close", "fee_rate": 2, "dry_run": false }),
    );
    assert_eq!(closed["complete"], json!(true), "{closed}");
    node.mine(1, &miner);
    owner.wait_synced(tip + 4);
    assert_eq!(owner.vault(&locked)["state"], json!("closed"));
    // A recovery vault needs a recovery key; the delay has 16 bits.
    let msg = owner.refused(
        "createvault",
        &json!({ "kind": "recovery", "amount": "1", "delay_blocks": 10 }),
    );
    assert!(msg.contains("recovery key"), "{msg}");
    let msg = owner.refused(
        "createvault",
        &json!({ "kind": "recovery", "amount": "1", "delay_blocks": 70_000, "recovery_key": key }),
    );
    assert!(msg.contains("65535"), "{msg}");
    // A name is checked as setvaultlabel checks it; an amount too small to spend is refused.
    let tip = node.height();
    let msg = owner.refused(
        "createvault",
        &json!({ "kind": "locked", "amount": "1", "unlock_height": tip + 10, "label": "x".repeat(300) }),
    );
    assert!(msg.contains("label"), "{msg}");
    let msg = owner.refused(
        "createvault",
        &json!({ "kind": "locked", "amount": "0.00006", "unlock_height": tip + 10 }),
    );
    assert!(msg.contains("could never be spent"), "{msg}");
}

#[test]
fn a_recovery_sheet_that_cannot_be_written_sends_nothing_and_the_vault_is_forgotten() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start_on(&tmp.path().join("node"), Network::Regtest);
    let owner = Walletd::start(&node, &tmp.path().join("owner"));
    owner.ok("createwallet", &json!({ "password": PW }));
    let miner = owner.address();
    node.mine(102, &miner);
    owner.wait_synced(102);
    owner.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    let key = a_recovery_key(9);
    // A file where the sheets' folder should be: the folder cannot be made.
    std::fs::write(owner.dir.join("vault-sheets"), "in the way").unwrap();
    let before = owner.ok("getbalances", &json!([]));
    let msg = owner.refused(
        "createvault",
        &json!({
            "kind": "recovery", "amount": "3", "delay_blocks": 6, "recovery_key": key,
            "fee_rate": 2, "dry_run": false,
        }),
    );
    assert!(
        msg.contains("could not be written") && msg.contains("nothing was sent"),
        "{msg}"
    );
    // Nothing was broadcast, and the vault is not kept.
    assert!(
        node.node.state().mempool.entries().is_empty(),
        "a transaction reached the node"
    );
    assert_eq!(owner.ok("getvaultinfo", &json!([]))["vaults"], json!([]));
    assert_eq!(owner.ok("getbalances", &json!([])), before);
    assert_eq!(
        std::fs::read_to_string(owner.dir.join("vault-sheets")).unwrap(),
        "in the way"
    );
}

/// The recovery key of someone else: a wallet that is not part of the test.
fn a_recovery_key(seed: u8) -> String {
    let key = treevault::recovery_key(&[seed; 64], Network::Regtest, 0).public_key();
    treevault::encode_recovery_key(Network::Regtest, 0, &key)
}

/// A node and an unlocked wallet with spendable coins, and its address (the miner's).
fn an_owner(tmp: &Path) -> (TestNode, Walletd, String) {
    let node = TestNode::start_on(&tmp.join("node"), Network::Regtest);
    let owner = Walletd::start(&node, &tmp.join("owner"));
    owner.ok("createwallet", &json!({ "password": PW }));
    let miner = owner.address();
    node.mine(102, &miner);
    owner.wait_synced(102);
    owner.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    (node, owner, miner)
}

/// The call that makes a recovery vault for `key`.
fn a_recovery_vault(key: &str) -> Value {
    json!({
        "kind": "recovery", "amount": "3", "delay_blocks": 6, "recovery_key": key,
        "fee_rate": 2, "dry_run": false,
    })
}

#[test]
fn no_vault_is_kept_when_its_funding_was_not_sent() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let run = a_recovery_vault(&a_recovery_key(9));
    let none = |w: &Walletd| w.ok("getvaultinfo", &json!([]))["vaults"] == json!([]);

    // The node is not there: nothing is made and nothing is sent.
    node.answers(Answers::None);
    let msg = owner.refused("createvault", &run);
    assert!(msg.contains("node unreachable"), "{msg}");
    assert!(none(&owner), "a vault was kept that was never sent");
    assert!(!owner.dir.join("vault-sheets").exists());

    // The node refuses the funding: the vault holds nothing and never will, so it goes.
    node.answers(Answers::SendRefused);
    let msg = owner.refused("createvault", &run);
    assert!(msg.contains("refused by the test node"), "{msg}");
    assert!(none(&owner), "a vault was kept whose funding was refused");
}

#[test]
fn a_vault_is_kept_when_the_node_does_not_say_whether_it_took_the_funding() {
    // covers: [WAL-15]
    // The node takes the funding and its answer is lost: the vault exists, so the wallet keeps it,
    // with its sheet, and says what it does not know.
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, miner) = an_owner(tmp.path());
    let run = a_recovery_vault(&a_recovery_key(9));
    node.answers(Answers::SendLost);
    let msg = owner.refused("createvault", &run);
    assert_eq!(node.node.state().mempool.entries().len(), 1);
    node.answers(Answers::All);
    let info = owner.ok("getvaultinfo", &json!([]));
    let id = info["vaults"][0]["id"].as_str().expect("the vault is kept");
    assert_eq!(info["vaults"][0]["sheet_available"], json!(true), "{info}");
    node.mine(1, &miner);
    owner.wait_synced(103);
    let v = owner.vault(id);
    assert_eq!(
        (v["state"].as_str(), units(&v, "confirmed")),
        (Some("active"), 300_000_000)
    );
    owner.ok("getvaultsheet", &json!([id]));
    assert!(msg.contains("may or may not have been sent"), "{msg}");
}

#[test]
fn a_renewal_sent_at_too_low_a_fee_can_be_replaced_by_the_owner_only() {
    // covers: [WAL-15] [POL-6]
    // A renewal that waits for a block does not restart the recovery key's delay. Its coin counts as
    // spent, so another renewal finds nothing to renew, and a payment's speed-up does not know it.
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let heir = Walletd::start(&node, &tmp.path().join("heir"));
    heir.ok("createwallet", &json!({ "password": PW }));
    heir.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    // Blocks pay someone else: the holder's balance is what the vault gives it, or nothing.
    let other = treevault::recovery_key(&[0xEE; 64], Network::Regtest, 0).public_key();
    let miner = Address::from_lock(&OutputLock::p2pqh(&other), Network::Regtest)
        .unwrap()
        .to_string();
    let key = heir.ok("getvaultrecoverykey", &json!({}))["key"].clone();
    let made = owner.ok("createvault", &a_recovery_vault(key.as_str().unwrap()));
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    node.mine(6, &miner);
    heir.ok("importvaultsheet", &json!([made["sheet"]["text"]]));
    let both_at = |height: u32| {
        owner.wait_synced(height);
        heir.wait_synced(height);
    };
    both_at(108);
    heir.wait_for("the claim to open", |_| {
        heir.vault(&id)["state"] == json!("claimable")
    });
    let mempool = || -> Vec<String> {
        let state = node.node.state();
        state
            .mempool
            .entries()
            .iter()
            .map(|e| e.txid.to_string())
            .collect()
    };
    let spend = |w: &Walletd, action: &str, rate: u64, replace: bool, dry: bool| {
        let mut p = json!({ "vault": id, "action": action, "fee_rate": rate, "dry_run": dry });
        if replace {
            p["replace"] = json!(true);
        }
        w.call("spendvault", &p)
    };
    let refusal = |r: Result<Value, ClientError>| match r {
        Err(ClientError::Rpc { message, .. }) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };

    // The owner renews at the lowest fee; it waits in the mempool, and the delay is over.
    let low = spend(&owner, "renew", 1, false, false).unwrap();
    let low_id = low["txid"].as_str().unwrap().to_owned();
    assert_eq!(mempool(), [low_id.as_str()]);
    heir.wait_for("the renewal in the mempool", |_| {
        heir.vault(&id)["txids"]
            .as_array()
            .unwrap()
            .contains(&json!(low_id))
    });
    // Asked for again without a word about replacing, it is refused as before.
    let msg = refusal(spend(&owner, "renew", 8, false, false));
    assert!(msg.contains("not confirmed yet"), "{msg}");
    owner.refused("bumpfee", &json!({ "txid": low_id, "fee_rate": 8 }));

    // The owner replaces it: the plan names what it replaces, at a higher fee even when a lower
    // rate is asked for.
    let plan = spend(&owner, "renew", 1, true, true).expect("a renewal can be replaced");
    assert_eq!(plan["replaces"], json!([low_id]), "{plan}");
    assert!(units(&plan, "fee") > units(&low, "fee"), "{plan}");
    assert!(plan["fee_rate"].as_u64() > Some(1), "{plan}");
    // The holder of the recovery key does not replace the owner's renewal.
    let msg = refusal(spend(&heir, "claim", 8, true, false));
    assert!(msg.contains("waiting for a block"), "{msg}");
    let high = spend(&owner, "renew", 8, true, false).unwrap();
    assert_eq!(mempool(), [high["txid"].as_str().unwrap().to_owned()]);
    node.mine(1, &miner);
    both_at(109);
    let v = owner.vault(&id);
    assert_eq!(
        (v["state"].as_str(), v["claimable_from"].as_u64()),
        (Some("active"), Some(114))
    );
    assert_eq!(v["pending_spends"], json!([]));
    let msg = refusal(spend(&owner, "renew", 8, true, false));
    assert!(msg.contains("waiting for a block"), "{msg}");

    // A claim on its way can still be answered by the owner, who may spend until it is confirmed.
    node.mine(5, &miner);
    both_at(114);
    let claim = spend(&heir, "claim", 2, false, false).unwrap();
    let claim_id = claim["txid"].clone();
    owner.wait_for("the claim in the mempool", |_| {
        owner.vault(&id)["pending_spends"] == json!([claim_id])
    });
    // Its own claim the holder may replace.
    let again = spend(&heir, "claim", 3, true, true).unwrap();
    assert_eq!(again["replaces"], json!([claim_id]));
    let close = spend(&owner, "close", 8, true, false).unwrap();
    assert_eq!(close["replaces"], json!([claim_id]));
    assert_eq!(mempool(), [close["txid"].as_str().unwrap().to_owned()]);
    // Nothing is closed until a block has it.
    assert_eq!(owner.vault(&id)["state"], json!("pending"));
    node.mine(1, &miner);
    both_at(115);
    assert_eq!(owner.vault(&id)["state"], json!("closed"));
    assert_eq!(units(&heir.ok("getbalances", &json!([])), "confirmed"), 0);
}

/// A wallet for the recovery key's holder, unlocked, and an address of nobody here for the miner.
fn a_holder(tmp: &Path, node: &TestNode) -> (Walletd, String) {
    let heir = Walletd::start(node, &tmp.join("heir"));
    heir.ok("createwallet", &json!({ "password": PW }));
    heir.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    let other = treevault::recovery_key(&[0xEE; 64], Network::Regtest, 0).public_key();
    let miner = Address::from_lock(&OutputLock::p2pqh(&other), Network::Regtest).unwrap();
    (heir, miner.to_string())
}

/// The reason the service names for refusing the call (docs/RPC.md, "Error reasons"), and the
/// refusal's data.
fn refusal(w: &Walletd, method: &str, params: &Value) -> (String, Value) {
    let auth = ltr_rpc::auth::Auth::header_from_cookie(&w.dir.join(".cookie")).unwrap();
    let mut answer = ureq::post(format!("http://127.0.0.1:{}/", w.port))
        .header("Authorization", auth)
        .send_json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .unwrap();
    let answer: Value = answer.body_mut().read_json().unwrap();
    let data = answer["error"]["data"].clone();
    let reason = data["reason"]
        .as_str()
        .unwrap_or_else(|| panic!("{method}: expected a refusal with a reason, got {answer}"));
    (reason.to_owned(), data)
}

#[test]
fn a_sheet_is_refused_when_the_node_no_longer_has_the_blocks_to_look_in() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let (heir, miner) = a_holder(tmp.path(), &node);
    let key = heir.ok("getvaultrecoverykey", &json!({}))["key"].clone();
    let made = owner.ok("createvault", &a_recovery_vault(key.as_str().unwrap()));
    node.mine(1, &miner);
    heir.wait_synced(103);
    // A dry run says how far it reads, and does nothing.
    let sheet = made["sheet"]["text"].clone();
    let import = |more: Value| {
        let mut p = json!({ "sheet": sheet });
        for (k, x) in more.as_object().unwrap() {
            p[k] = x.clone();
        }
        p
    };
    let plan = heir.ok("importvaultsheet", &import(json!({ "dry_run": true })));
    assert_eq!(
        plan,
        json!({
            "dry_run": true, "vault_id": made["vault"]["id"], "known": false,
            "rescan_from": 0, "rescan_blocks": 104, "confirm": false,
            "checksum": made["sheet"]["checksum"], "short_checksum": false,
        })
    );
    // Confirmed from a block on, it reads from no lower one.
    let (reason, data) = refusal(
        &heir,
        "importvaultsheet",
        &import(json!({ "confirmed_from": 5 })),
    );
    assert_eq!(
        (reason.as_str(), &data["height"], &data["blocks"]),
        ("vault_sheet_reads_far", &json!(0), &json!(104))
    );
    node.answers(Answers::BlocksGone);
    let (reason, data) = refusal(&heir, "importvaultsheet", &json!([made["sheet"]["text"]]));
    assert_eq!(
        (reason.as_str(), &data["height"]),
        ("blocks_missing", &json!(0))
    );
    // The wallet stays as it was.
    let info = heir.ok("getwalletinfo", &json!([]));
    assert_eq!(
        (&info["synced_height"], &info["rescanning"]),
        (&json!(103), &json!(false))
    );
    assert_eq!(heir.ok("getvaultinfo", &json!([]))["vaults"], json!([]));
    // With the blocks there again, the same sheet is taken in.
    node.answers(Answers::All);
    heir.ok("importvaultsheet", &json!([made["sheet"]["text"]]));
    heir.wait_for("the vault's coins", |_| {
        heir.ok("getvaultinfo", &json!([]))["vaults"][0]["state"] == json!("waiting")
    });
}

#[test]
fn a_rescan_is_refused_when_the_node_no_longer_has_the_first_block() {
    // covers: [WAL-5]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let balances = owner.ok("getbalances", &json!([]));
    node.answers(Answers::BlocksGone);
    for params in [json!({}), json!({ "gap": 100 })] {
        let (reason, data) = refusal(&owner, "rescan", &params);
        assert_eq!(
            (reason.as_str(), &data["height"]),
            ("blocks_missing", &json!(0)),
            "{params}"
        );
        // Nothing was undone: the wallet stays at its height, with its coins.
        let info = owner.ok("getwalletinfo", &json!([]));
        assert_eq!(
            (&info["synced_height"], &info["rescanning"]),
            (&json!(102), &json!(false)),
            "{params}"
        );
        assert_eq!(owner.ok("getbalances", &json!([])), balances, "{params}");
    }
    // With the blocks there again, the chain is read again to the same balances.
    node.answers(Answers::All);
    assert_eq!(owner.ok("rescan", &json!({}))["rescanning_from"], json!(0));
    owner.wait_synced(102);
    assert_eq!(owner.ok("getbalances", &json!([])), balances);
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn the_owner_is_told_of_a_claim_and_can_always_outbid_it() {
    // covers: [WAL-15] [POL-6]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let (heir, miner) = a_holder(tmp.path(), &node);
    let key = heir.ok("getvaultrecoverykey", &json!({}))["key"].clone();
    let made = owner.ok("createvault", &a_recovery_vault(key.as_str().unwrap()));
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    assert_eq!(owner.vault(&id)["funded"], json!(false));
    node.mine(7, &miner);
    owner.wait_synced(109);
    heir.wait_synced(109);
    heir.ok("importvaultsheet", &json!([made["sheet"]["text"]]));
    heir.wait_synced(109);
    heir.wait_for("the claim to open", |_| {
        heir.vault(&id)["state"] == json!("claimable")
    });
    let v = owner.vault(&id);
    assert_eq!(v["funded"], json!(true));
    assert_eq!(
        (&v["claim_pending"], &v["spend_pending"]),
        (&json!(false), &json!(false))
    );

    let spend = |action: &str, more: &Value| {
        let mut p = json!({ "vault": id, "action": action, "fee_rate": 2, "dry_run": false });
        for (k, x) in more.as_object().unwrap() {
            p[k] = x.clone();
        }
        p
    };
    // The claim, at the highest rate there is, with a child on it.
    let high = json!({ "fee_rate": 1000 });
    assert_eq!(
        refusal(&heir, "spendvault", &spend("claim", &high)).0,
        "fee_too_high"
    );
    // Lifting the limit takes a highest fee in its place.
    let mut high = json!({ "fee_rate": 1000, "allow_high_fee": true });
    let msg = heir.refused("spendvault", &spend("claim", &high));
    assert!(msg.contains("confirmed_fee"), "{msg}");
    high["confirmed_fee"] = json!("1");
    let claim = heir.ok("spendvault", &spend("claim", &high));
    let child = heir.ok(
        "cpfp",
        &json!({ "txid": claim["txid"], "fee_rate": 1000, "allow_high_fee": true }),
    );
    let mempool = || node.node.state().mempool.entries().len();
    assert_eq!(mempool(), 2);
    owner.wait_for("the claim", |_| {
        owner.vault(&id)["claim_pending"] == json!(true)
    });
    let v = owner.vault(&id);
    assert_eq!(v["state"], json!("pending"));
    assert_eq!(v["pending_spends"], json!([claim["txid"]]));
    let entries = owner.ok("listtransactions", &json!([]));
    let entry = entries
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["txid"] == claim["txid"])
        .expect("the claim is in the owner's history");
    assert_eq!(units(entry, "vault_claim"), 300_000_000);

    // The plan holds the fee to the wallet's limit, and once that is lifted names the one the node
    // asks for: what the claim and its child pay, and its own size.
    let plan = |more: &Value| {
        let mut p = spend("renew", more);
        p["dry_run"] = json!(true);
        p["replace"] = json!(true);
        p
    };
    assert_eq!(
        refusal(&owner, "spendvault", &plan(&json!({}))).0,
        "fee_too_high"
    );
    let shown = owner.ok("spendvault", &plan(&json!({ "allow_high_fee": true })));
    assert!(units(&shown, "fee") > units(&claim, "fee") + units(&child, "fee"));
    assert_eq!(
        (
            &shown["asked_fee_rate"],
            &shown["replace"],
            &shown["claims_left"]
        ),
        (&json!(2), &json!(true), &json!(0))
    );
    // A fee above the one that was agreed to is not paid.
    let run = |fee: u64| {
        spend(
            "renew",
            &json!({
                "replace": true, "allow_high_fee": true, "fee_rate": 2,
                "confirmed_fee": Amount::from_units(fee).to_string(),
            }),
        )
    };
    let (reason, data) = refusal(&owner, "spendvault", &run(units(&shown, "fee") - 1));
    assert_eq!(reason, "vault_fee_rose");
    assert_eq!(data["fee_units"], shown["fee_units"]);
    assert_eq!(mempool(), 2);
    let renewal = owner.ok("spendvault", &run(units(&shown, "fee")));
    assert_eq!(renewal["replaces"], json!([claim["txid"]]));
    assert_eq!(mempool(), 1);
    node.mine(1, &miner);
    owner.wait_synced(110);
    let v = owner.vault(&id);
    assert_eq!(
        (v["state"].as_str(), &v["claimed_by_recovery_key"]),
        (Some("active"), &json!(false))
    );

    // Unanswered, a claim is confirmed, and the owner's wallet says who took the coins.
    node.mine(5, &miner);
    heir.wait_synced(115);
    heir.ok("spendvault", &spend("claim", &json!({})));
    node.mine(1, &miner);
    owner.wait_synced(116);
    let v = owner.vault(&id);
    assert_eq!(
        (v["state"].as_str(), &v["claimed_by_recovery_key"]),
        (Some("closed"), &json!(true))
    );
    assert_eq!(
        (units(&v, "claimed"), &v["closed_by_owner"]),
        (units(&renewal, "amount"), &json!(false))
    );
}

/// `inputs` spent to an address of nobody here, less `fee`: with a `sheet`, coins of its vault, by
/// the recovery key of seed 0x77; without one, outputs of a transaction made here before.
fn by_hand(sheet: Option<&VaultSheet>, inputs: &[(OutPoint, TxOut)], fee: u64) -> Transaction {
    let out = treevault::recovery_key(&[0x55; 64], Network::Regtest, 0);
    let total: u64 = inputs.iter().map(|(_, o)| o.value.units()).sum();
    let tx = Transaction {
        version: 2,
        inputs: inputs
            .iter()
            .map(|(prevout, _)| TxIn {
                prevout: *prevout,
                sequence: sheet.map_or(0xFFFF_FFFE, |s| s.lock),
                witness: Witness(Vec::new()),
            })
            .collect(),
        outputs: vec![TxOut {
            value: Amount::from_units(total - fee),
            lock: OutputLock::p2pqh(&out.public_key()),
        }],
        lock_time: 0,
    };
    let spent = inputs.iter().map(|(_, o)| o.clone()).collect();
    let n = inputs.len();
    let genesis = ltr_wallet::genesis_hash(Network::Regtest);
    let mut p = Pslt::new(genesis, tx, spent, vec![None; n], vec![OutputRole::Payment]).unwrap();
    for i in 0..n {
        let Some(sheet) = sheet else {
            p.sign_input(i, &out).unwrap();
            continue;
        };
        let by = TreeInput {
            leaf: sheet.recovery_leaf.clone().unwrap(),
            path: vec![sheet.owner_leaf.hash()],
        };
        p.set_tree_input(i, by).unwrap();
        let key = treevault::recovery_key(&[0x77; 64], Network::Regtest, 0);
        let rules = ltr_consensus::params(Network::Regtest).witness_rules(1_000);
        p.sign_tree_input(i, &key, rules).unwrap();
    }
    p.finalize().unwrap()
}

#[test]
fn a_transaction_built_on_several_claims_is_paid_for_once() {
    // covers: [WAL-15] [POL-6]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let (_heir, miner) = a_holder(tmp.path(), &node);
    let made = owner.ok("createvault", &a_recovery_vault(&a_recovery_key(0x77)));
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    node.mine(1, &miner);
    owner.wait_synced(103);
    // Three block rewards are mined to the vault's address, and mature.
    let sheet = VaultSheet::from_json(&made["sheet"]["sheet"], Network::Regtest).unwrap();
    let lock = treevault::lock_of(&sheet.root());
    node.node.generate(3, &lock, 10_000_000).unwrap();
    node.mine(100, &miner);
    owner.wait_synced(206);
    let v = owner.vault(&id);
    assert_eq!(units(&v, "total"), units(&v, "claimable_now"));
    let coins = v["coins"].as_array().unwrap();
    let largest = coins.iter().map(|c| units(c, "value")).max().unwrap();
    let claims: Vec<Transaction> = coins
        .iter()
        .map(|c| {
            let (txid, vout) = c["outpoint"].as_str().unwrap().split_once(':').unwrap();
            let at = OutPoint::new(txid.parse().unwrap(), vout.parse().unwrap());
            let value = Amount::from_units(units(c, "value"));
            let lock = lock.clone();
            let claim = by_hand(Some(&sheet), &[(at, TxOut { value, lock })], 3_000);
            node.node.submit_tx(claim.clone()).unwrap();
            claim
        })
        .collect();
    assert_eq!(claims.len(), 4);
    owner.wait_for("the claims", |_| {
        owner.vault(&id)["pending_spends"].as_array().unwrap().len() == 4
    });
    // One transaction spends all four: for less than the largest coin, then for more than it holds.
    let taken: Vec<(OutPoint, TxOut)> = claims
        .iter()
        .map(|c| (OutPoint::new(c.txid(), 0), c.outputs[0].clone()))
        .collect();
    for fee in [largest / 2, largest + 10_000_000] {
        node.node.submit_tx(by_hand(None, &taken, fee)).unwrap();
        for action in ["renew", "close"] {
            let p = json!({
                "vault": id, "action": action, "fee_rate": 2, "replace": true,
                "allow_high_fee": true,
            });
            let plan = owner.ok("spendvault", &p);
            assert_eq!(plan["coins"], json!(4), "{action} {fee}");
            assert_eq!(plan["claims_too_dear"], json!(0));
            let pays = units(&plan, "fee");
            assert!(pays > fee && pays < fee + 100_000, "{action} {fee}: {pays}");
        }
    }
    let run = json!({
        "vault": id, "action": "renew", "fee_rate": 2, "replace": true, "allow_high_fee": true,
        "confirmed_fee": Amount::from_units(largest + 10_100_000).to_string(), "dry_run": false,
    });
    owner.ok("spendvault", &run);
    assert_eq!(node.node.state().mempool.entries().len(), 1);
}

#[test]
fn a_spend_is_refused_when_the_coins_are_not_those_that_were_shown() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let (heir, miner) = a_holder(tmp.path(), &node);
    let key = heir.ok("getvaultrecoverykey", &json!({}))["key"].clone();
    let made = owner.ok("createvault", &a_recovery_vault(key.as_str().unwrap()));
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    node.mine(1, &miner);
    owner.wait_synced(103);
    // A second coin, a block reward. When it can be spent the first one has just been renewed, so
    // the recovery key can claim the one and not yet the other.
    let sheet = &made["sheet"]["sheet"];
    let sheet = VaultSheet::from_json(sheet, Network::Regtest).unwrap();
    let to = treevault::lock_of(&sheet.root());
    node.node.generate(1, &to, 10_000_000).unwrap();
    node.mine(98, &miner);
    owner.wait_synced(202);
    let renewed = owner.ok(
        "spendvault",
        &json!({ "vault": id, "action": "renew", "fee_rate": 2, "dry_run": false }),
    );
    assert_eq!(renewed["coins_immature"], json!(1));
    let rest = units(&renewed, "amount");
    node.mine(1, &miner);
    owner.wait_synced(203);
    heir.ok("importvaultsheet", &json!([made["sheet"]["text"]]));
    heir.wait_synced(203);
    heir.wait_for("the claim to open", |_| {
        heir.vault(&id)["state"] == json!("claimable")
    });
    let plan = |replace: bool| {
        let p = json!({ "vault": id, "action": "renew", "fee_rate": 2, "replace": replace });
        owner.ok("spendvault", &p)
    };
    // As the page sends what a plan showed.
    let run = |plan: &Value| {
        json!({
            "vault": id, "action": "renew", "dry_run": false,
            "fee_rate": plan["asked_fee_rate"], "replace": plan["replace"],
            "confirmed_fee": plan["fee"], "confirmed_total": plan["total"],
        })
    };
    let shown = plan(false);
    assert_eq!(shown["coins"], json!(2));
    let both = units(&shown, "total");
    // Before it is sent, the reward is claimed. A renewal of the other coin is not what was shown.
    let claim = heir.ok(
        "spendvault",
        &json!({ "vault": id, "action": "claim", "fee_rate": 2, "dry_run": false }),
    );
    assert_eq!(units(&claim, "total"), both - rest);
    owner.wait_for("the claim", |_| {
        owner.vault(&id)["claim_pending"] == json!(true)
    });
    let (reason, data) = refusal(&owner, "spendvault", &run(&shown));
    assert_eq!(
        (reason.as_str(), &data["total_units"]),
        ("vault_spend_changed", &json!(rest))
    );
    // A spend that waits is a change by itself, however little the run is to take.
    let mut little = run(&shown);
    little["confirmed_total"] = json!(1);
    let (reason, data) = refusal(&owner, "spendvault", &little);
    assert_eq!(
        (reason.as_str(), &data["total_units"]),
        ("vault_spend_changed", &json!(rest))
    );
    let mempool = || node.node.state().mempool.entries().len();
    assert_eq!(mempool(), 1);
    // Planned again it takes the claim's place, and is sent as shown.
    let shown = plan(true);
    assert_eq!(units(&shown, "total"), both);
    let sent = owner.ok("spendvault", &run(&shown));
    assert_eq!(sent["replaces"], json!([claim["txid"]]));
    assert_eq!(sent["fee_units"], shown["fee_units"]);
    assert_eq!(mempool(), 1);
    node.mine(1, &miner);
    owner.wait_synced(204);
    // What it was to replace is in a block by now: that is a change as well.
    let (reason, _) = refusal(&owner, "spendvault", &run(&shown));
    assert_eq!(reason, "vault_spend_changed");
    // So are fewer coins by themselves, with nothing that waits: here, by the renewal's fee.
    let mut more = run(&shown);
    more["replace"] = json!(false);
    let (reason, data) = refusal(&owner, "spendvault", &more);
    assert_eq!(
        (reason.as_str(), &data["total_units"]),
        ("vault_spend_changed", &json!(units(&sent, "amount")))
    );
    // And so is a vault with nothing left.
    let shown = plan(false);
    owner.ok(
        "spendvault",
        &json!({ "vault": id, "action": "close", "fee_rate": 2, "dry_run": false }),
    );
    node.mine(1, &miner);
    owner.wait_synced(205);
    let v = owner.vault(&id);
    assert_eq!(
        (units(&v, "claimed"), &v["closed_by_owner"]),
        (0, &json!(true))
    );
    let (reason, data) = refusal(&owner, "spendvault", &run(&shown));
    assert_eq!(
        (reason.as_str(), &data["total_units"]),
        ("vault_spend_changed", &json!(0))
    );
}

#[test]
fn a_repeat_of_createvault_never_makes_a_second_vault() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, miner) = an_owner(tmp.path());
    let mut run = a_recovery_vault(&a_recovery_key(9));
    run["request_id"] = json!("vault-1");
    let vaults = || {
        owner.ok("getvaultinfo", &json!([]))["vaults"]
            .as_array()
            .unwrap()
            .len()
    };
    // The node takes the funding and its answer is lost.
    node.answers(Answers::SendLost);
    let (reason, data) = refusal(&owner, "createvault", &run);
    assert_eq!(reason, "vault_funding_unknown");
    // Every answer and every error names the request, as `send` does.
    assert_eq!(data["request_id"], json!("vault-1"));
    node.answers(Answers::All);
    owner.ok("lock", &json!([]));
    let again = owner.ok("createvault", &run);
    assert_eq!(again["request_id"], json!("vault-1"));
    assert_eq!(
        (&again["repeated"], &again["txid"]),
        (&json!(true), &data["txid"])
    );
    assert_eq!(again["vault"]["id"], data["vault"]);
    assert_eq!(again["sheet"]["sheet"]["root"], data["vault"]);
    assert_eq!(
        (vaults(), node.node.state().mempool.entries().len()),
        (1, 1)
    );
    owner.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    // The id names this vault and no other.
    let mut other = run.clone();
    other["amount"] = json!("4");
    assert_eq!(
        refusal(&owner, "createvault", &other).0,
        "request_id_reused"
    );
    node.mine(1, &miner);
    owner.wait_synced(103);
    assert_eq!(owner.ok("createvault", &run)["status"], json!("confirmed"));
    assert_eq!(vaults(), 1);

    // A refused funding was never sent: the vault goes, and its id is free for another attempt.
    run["request_id"] = json!("vault-2");
    node.answers(Answers::SendRefused);
    let msg = owner.refused("createvault", &run);
    assert!(msg.contains("refused by the test node"), "{msg}");
    assert_eq!(vaults(), 1);
    node.answers(Answers::All);
    let made = owner.ok("createvault", &run);
    assert_eq!(
        (&made["repeated"], &made["request_id"]),
        (&json!(null), &json!("vault-2"))
    );
    assert_eq!(vaults(), 2);
}

#[test]
fn no_vault_is_made_before_the_wallet_has_caught_up() {
    // covers: [WAL-15]
    // A date becomes a height counted from the tip the wallet knows: far behind the chain, that
    // height would be close, or already past.
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let catching_up = || owner.ok("getvaultinfo", &json!([]))["catching_up"].clone();
    assert_eq!(catching_up(), json!(false));
    node.answers(Answers::CatchingUp);
    assert_eq!(catching_up(), json!(true));
    for dry_run in [true, false] {
        let mut p = a_recovery_vault(&a_recovery_key(9));
        p["dry_run"] = json!(dry_run);
        assert_eq!(refusal(&owner, "createvault", &p).0, "wallet_not_synced");
    }
    assert_eq!(owner.ok("getvaultinfo", &json!([]))["vaults"], json!([]));
    assert_eq!(node.node.state().mempool.entries().len(), 0);
    node.answers(Answers::All);
    owner.ok("createvault", &a_recovery_vault(&a_recovery_key(9)));
}

#[test]
fn a_vault_is_renewed_and_not_closed_to_an_own_address_while_blocks_are_read_again() {
    // covers: [WAL-15] [WAL-5]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, address) = an_owner(tmp.path());
    let (_heir, miner) = a_holder(tmp.path(), &node);
    let made = owner.ok("createvault", &a_recovery_vault(&a_recovery_key(9)));
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    node.mine(1, &miner);
    owner.wait_synced(103);
    // The rescan does not end before the node has caught up.
    node.answers(Answers::CatchingUp);
    let info = || owner.ok("getvaultinfo", &json!([]));
    let now = info();
    assert_eq!(
        (&now["catching_up"], &now["rescanning"]),
        (&json!(true), &json!(false))
    );
    owner.ok("rescan", &json!({}));
    owner.wait_for("the blocks to be read again", |i| {
        i["synced_height"] == json!(103)
    });
    let now = info();
    assert_eq!(
        (&now["catching_up"], &now["rescanning"]),
        (&json!(true), &json!(true))
    );
    let plan = |more: Value| {
        let mut p = json!({ "vault": id, "fee_rate": 2 });
        for (k, x) in more.as_object().unwrap() {
            p[k] = x.clone();
        }
        p
    };
    owner.ok("spendvault", &plan(json!({ "action": "renew" })));
    let close = json!({ "action": "close", "address": address });
    owner.ok("spendvault", &plan(close));
    let own = plan(json!({ "action": "close" }));
    owner.refused("spendvault", &own);
    node.answers(Answers::All);
    owner.wait_for("the end of the rescan", |_| {
        info()["rescanning"] == json!(false)
    });
    owner.ok("spendvault", &own);
}

#[test]
fn terms_of_the_other_kind_are_refused() {
    // covers: [WAL-15]
    // A recovery key given with "locked" would be left out, and the coins locked with nobody but
    // the owner able to take them.
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start_on(&tmp.path().join("node"), Network::Regtest);
    let owner = Walletd::start(&node, &tmp.path().join("owner"));
    owner.ok("createwallet", &json!({ "password": PW }));
    node.mine(102, &owner.address());
    owner.wait_synced(102);
    let key = a_recovery_key(9);
    for (params, name) in [
        (
            json!({ "kind": "locked", "amount": "1", "unlock_height": 200, "recovery_key": key }),
            "recovery_key",
        ),
        (
            json!({ "kind": "locked", "amount": "1", "unlock_height": 200, "delay_blocks": 10 }),
            "delay_blocks",
        ),
        (
            json!({
                "kind": "recovery", "amount": "1", "delay_blocks": 10, "recovery_key": key,
                "unlock_height": 200,
            }),
            "unlock_height",
        ),
    ] {
        let msg = owner.refused("createvault", &params);
        assert!(msg.contains(name), "{name}: {msg}");
    }
}

#[test]
fn every_vault_method_is_refused_on_main_by_the_one_switch() {
    // covers: [WAL-15]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start_on(&tmp.path().join("node"), Network::Main);
    let w = Walletd::start(&node, &tmp.path().join("main"));
    w.ok("createwallet", &json!({ "password": PW }));
    let info = w.ok("getvaultinfo", &json!([]));
    assert_eq!(info["available"], json!(false), "{info}");
    assert_eq!(info["reason_code"], json!("vaults_unavailable"));
    // The notice is there before the switch too, for a screen that explains vaults.
    assert_eq!(info["notice"], json!(treevault::VAULT_NOTICE));
    assert_eq!(info["notice_code"], json!("vault_keys_not_rescuable"));
    // With the switch off a wallet on main records no vault scan.
    assert_eq!(w.ok("getwalletinfo", &json!([]))["vault_scan"], json!(null));
    let reason = info["reason"].as_str().unwrap().to_owned();
    assert!(
        reason.contains("not available on the main network"),
        "{reason}"
    );
    for (method, params) in [
        (
            "createvault",
            json!({ "kind": "locked", "amount": "1", "unlock_height": 10 }),
        ),
        (
            "createvault",
            json!({ "kind": "locked", "amount": "1", "unlock_height": 10, "dry_run": false }),
        ),
        (
            "spendvault",
            json!({ "vault": "00".repeat(32), "action": "close" }),
        ),
        ("getvaultsheet", json!({ "vault": "00".repeat(32) })),
        ("getvaultrecoverykey", json!({})),
    ] {
        assert_eq!(w.refused(method, &params), reason, "{method}");
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one list of calls for each side
fn a_shared_wallet_and_a_wallet_with_a_vault_refuse_each_others_calls() {
    // covers: [WAL-15] [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let (node, owner, _) = an_owner(tmp.path());
    let nobody = treevault::recovery_key(&[0xEE; 64], Network::Regtest, 0).public_key();
    let miner = Address::from_lock(&OutputLock::p2pqh(&nobody), Network::Regtest)
        .unwrap()
        .to_string();
    let made = owner.ok("createvault", &a_recovery_vault(&a_recovery_key(9)));
    let id = made["vault"]["id"].as_str().unwrap().to_owned();
    let sheet = made["sheet"]["text"].clone();
    node.mine(1, &miner);
    owner.wait_synced(103);

    let shared = Walletd::start(&node, &tmp.path().join("shared"));
    let own = shared.ok(
        "createmultisigkeys",
        &json!({ "password": PW, "count": 25 }),
    );
    let other = |start| {
        let seed = ltr_wallet::Mnemonic::from_entropy(&[7; 32]).to_seed("");
        let keys = ltr_wallet::multisig::multisig_keys(&seed, Network::Regtest, start, 25);
        ltr_wallet::watch_bundle_json(Network::Regtest, &keys)
    };
    let cosigners = json!([own["bundle"], other(0)]);
    let setup = json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true, "password": PW });
    let setup_id = shared.ok("createmultisig", &setup)["setup_id"].clone();
    shared.ok("unlock", &json!({ "password": PW, "timeout": 600 }));
    shared.wait_synced(103);

    // In the shared wallet: every vault call, and before the node is asked for a block of it.
    let info = shared.ok("getvaultinfo", &json!([]));
    for (key, value) in [
        ("available", json!(false)),
        ("reason_code", json!("vaults_not_multisig")),
        ("wallet_kind", json!("multisig")),
        ("vaults", json!([])),
        ("scan", Value::Null),
        ("total_units", Value::Null),
    ] {
        assert_eq!(info[key], value, "{key}: {info}");
    }
    let mut run = a_recovery_vault(&a_recovery_key(9));
    let mut calls = vec![("createvault", run.clone())];
    run["dry_run"] = json!(true);
    calls.push(("createvault", run));
    let locked = json!({ "kind": "locked", "amount": "1", "unlock_height": 200 });
    calls.push(("createvault", locked));
    for action in ["renew", "close", "claim"] {
        for dry_run in [true, false] {
            let p = json!({ "vault": id, "action": action, "dry_run": dry_run });
            calls.push(("spendvault", p));
        }
    }
    calls.push(("getvaultsheet", json!({ "vault": id })));
    calls.push(("getvaultrecoverykey", json!({})));
    calls.push(("getvaultrecoverykey", json!({ "new": true })));
    for dry_run in [true, false] {
        let p = json!({ "sheet": sheet, "dry_run": dry_run });
        calls.push(("importvaultsheet", p));
    }
    node.answers(Answers::BlocksGone);
    for (method, params) in &calls {
        let (reason, _) = refusal(&shared, method, params);
        assert_eq!(reason, "vaults_not_multisig", "{method} {params}");
    }
    node.answers(Answers::All);
    let info = shared.ok("getwalletinfo", &json!([]));
    assert_eq!(
        (
            &info["synced_height"],
            &info["rescanning"],
            &info["vault_scan"],
            &info["multisig"]["setup_id"]
        ),
        (&json!(103), &json!(false), &Value::Null, &setup_id)
    );
    assert!(!shared.dir.join("vault-sheets").exists());

    // In the wallet with the vault: every call of a shared wallet.
    let before = owner.vault(&id);
    let later = json!([other(25), other(25)]);
    for (method, params, reason) in [
        (
            "importmultisigkeys",
            json!({ "cosigners": later, "dry_run": true }),
            "not_multisig",
        ),
        (
            "importmultisigkeys",
            json!({ "cosigners": later }),
            "not_multisig",
        ),
        ("exportmultisigsetup", json!({}), "not_multisig"),
        ("recordsetupsaved", json!({}), "not_multisig"),
        (
            "discardmultisigwallet",
            json!({ "password": PW, "setup_id": setup_id }),
            "not_multisig",
        ),
        ("createmultisig", setup, "wallet_exists"),
        (
            "createmultisigkeys",
            json!({ "password": PW }),
            "wallet_exists",
        ),
        ("discardmultisigkeys", json!({}), "wallet_exists"),
    ] {
        assert_eq!(refusal(&owner, method, &params).0, reason, "{method}");
    }
    // Its keys for a shared wallet it gives, and nothing about its vault changes.
    let given = owner.ok("exportmultisigkeys", &json!({ "count": 25 }));
    assert!(given["key_id"].is_string(), "{given}");
    let info = owner.ok("getwalletinfo", &json!([]));
    assert_eq!(
        (&info["synced_height"], &info["rescanning"]),
        (&json!(103), &json!(false))
    );
    assert_eq!(owner.vault(&id), before);

    // The vault's coins go to the shared wallet's address as to any other.
    let to = shared.ok("getreceiveaddress", &json!([]));
    let sent = owner.ok(
        "spendvault",
        &json!({ "vault": id, "action": "close", "address": to, "dry_run": false }),
    );
    node.mine(1, &miner);
    shared.wait_synced(104);
    let balances = shared.ok("getbalances", &json!([]));
    assert_eq!(units(&balances, "confirmed"), units(&sent, "amount"));
}
