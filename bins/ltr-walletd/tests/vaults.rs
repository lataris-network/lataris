//! Vaults through `ltr-walletd`'s JSON-RPC API ([WAL-15], docs/WALLET.md "Vaults"): the services
//! of an owner and of a recovery key's holder as real processes over a regtest node; a recovery
//! vault's sheet carried from one to the other as text and claimed after the delay; a locked vault
//! spent from its height; and the one switch that refuses every vault method on main.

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

/// A node in this process, served over HTTP with the real router and cookie.
struct TestNode {
    node: Arc<Node>,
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
        rt.spawn(axum::serve(listener, app).into_future());
        Self {
            node,
            datadir: datadir.to_owned(),
            url,
            net,
            _rt: rt,
        }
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
    assert!(info["block_seconds"].as_u64().unwrap() > 0);

    // The recovery key's holder gives its key; the owner makes a recovery vault with it.
    let rk = heir.ok("getvaultrecoverykey", &json!({}));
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

    // The heir imports the sheet's text and finds the coin; it cannot claim before the delay.
    let imported = heir.ok("importvaultsheet", &json!({ "sheet": sheet_text }));
    assert_eq!(imported["vault"]["role"], json!("recovery"), "{imported}");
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
    // The wallet's own recovery key will do: what matters is that the sheet cannot be written.
    let key = owner.ok("getvaultrecoverykey", &json!({}))["key"]
        .as_str()
        .unwrap()
        .to_owned();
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
