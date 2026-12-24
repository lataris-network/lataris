//! An offline phone as signer, end to end on regtest (docs/SIGNER.md, "A phone as offline signer";
//! docs/ANDROID.md, "Offline signer"): every step as the pages make it, each frame passed as a camera would read it.
//!
//! - The phone: the app in the offline signer mode ([`App`] over [`node::start_offline_with`]), its page's calls
//!   through the app's own bridge, its export through the app's own command ([`App::export`]).
//! - The computer: a wallet service over a regtest node in this process, its page's calls through a bridge of
//!   the same kind (a browser session, so walletd's allowlist for browsers applies).
//!
//! The phone shows its public keys; the computer makes a watch-only wallet of them, receives, builds a payment
//! and shows it; the phone reviews and signs it; the computer reads the signed payment back and sends it; the
//! node accepts it and mines it. Then what the phone refuses: a "change" output that is not its own, and a fee
//! above the limit unless the person overrides it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    unreachable_pub
)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lataris_mobile_lib::App;
use lataris_mobile_lib::bridge::{ApiRequest, Bridge};
use lataris_mobile_lib::mode::Mode;
use lataris_mobile_lib::node::{self, Target};
use lataris_mobile_lib::signer::ExportRequest;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Network, Txid};
use ltr_rpc::client::Client;
use ltr_wallet::file::KdfParams;
use ltr_wallet::{OutputRole, Pslt, WalletOptions};
use ltr_walletd::node::NodeClient;
use ltr_walletd::service::{Service, ServiceConfig};
use ltr_walletd::web::WebConfig;
use serde_json::{Value, json};

const NET: Network = Network::Regtest;
const PHONE_PASSWORD: &str = "the phone's wallet password";
/// The phone's key pool in this test (the app keeps `node::SIGNER_KEYS`; a smaller pool keeps the test quick).
const PHONE_KEYS: u32 = 60;

fn quick(lookahead: u32) -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead,
        ..WalletOptions::default()
    }
}

/// This test process's proof of work: SHA256d, as the testkit's stand-in (`ltr_consensus::testkit`), so the
/// regtest node mines at once. The phone checks no header; the computer's wallet service trusts its node.
struct TestPow;

impl ltr_consensus::pow::PowHasher for TestPow {
    fn name(&self) -> &'static str {
        "SHA256d (tests only)"
    }
    fn hash(
        &self,
        _seed: &ltr_primitives::BlockHash,
        header: &[u8; ltr_primitives::HEADER_SIZE],
    ) -> Result<ltr_crypto::Hash256, ltr_consensus::pow::PowError> {
        Ok(ltr_crypto::sha256d(header))
    }
}

/// A regtest node in this process, its JSON-RPC API on loopback.
struct TestNode {
    node: Arc<Node>,
    url: String,
    rt: tokio::runtime::Runtime,
}

impl TestNode {
    fn start(dir: &Path) -> Self {
        ltr_consensus::pow::set_engine(Arc::new(TestPow)).unwrap();
        let node = Arc::new(Node::open(NodeConfig::new(dir.to_owned(), NET)).unwrap());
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
        Self { node, url, rt }
    }

    fn mine(&self, n: u32, to: &str) {
        let lock = Address::parse_for(to, NET).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }

    fn in_mempool(&self, txid: &Txid) -> bool {
        self.node.state().mempool.get(txid).is_some()
    }
}

/// A page's call to `/api/rpc`, its JSON-RPC answer.
fn rpc_request(method: &str, params: &Value) -> ApiRequest {
    ApiRequest {
        method: "POST".into(),
        path: "/api/rpc".into(),
        headers: HashMap::from([("content-type".into(), "application/json".into())]),
        body: Some(
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string(),
        ),
    }
}

fn answer(status: u16, body: &str) -> Value {
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(body).unwrap()
}

/// The phone's page.
struct Phone {
    app: App,
    rt: tokio::runtime::Runtime,
}

impl Phone {
    fn call(&self, method: &str, params: Value) -> Value {
        let r = self
            .rt
            .block_on(self.app.api(rpc_request(method, &params)))
            .unwrap();
        answer(r.status, &r.body)
    }
    fn ok(&self, method: &str, params: Value) -> Value {
        let v = self.call(method, params);
        assert!(v["error"].is_null(), "{method}: {v}");
        v["result"].clone()
    }
    fn err(&self, method: &str, params: Value) -> Value {
        let v = self.call(method, params);
        assert!(!v["error"].is_null(), "{method}: {v}");
        v["error"].clone()
    }
}

/// The computer's page.
struct Computer {
    bridge: Bridge,
    service: Arc<Service>,
    rt: tokio::runtime::Runtime,
}

impl Computer {
    fn start(dir: &Path, node: &TestNode) -> Self {
        let client = Client::with_cookie(
            &node.url,
            &node.node.dir().join(ltr_rpc::auth::COOKIE_FILE),
            Duration::from_secs(10),
        );
        let config = ServiceConfig {
            network: NET,
            dir: dir.to_owned(),
            options: quick(20),
            poll: Duration::from_secs(60),
        };
        let service = Arc::new(Service::open(config, NodeClient::new(client)).unwrap());
        let auth = Arc::new(ltr_rpc::Auth::user_password("app", "a computer password"));
        let router = ltr_walletd::router(
            Arc::clone(&service),
            auth,
            WebConfig {
                dir: None,
                extra_hosts: Vec::new(),
                port: 0,
            },
        );
        let bridge = Bridge::new(
            router,
            ltr_rpc::Auth::header_for("app", "a computer password"),
        );
        Self {
            bridge,
            service,
            rt: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        }
    }
    fn call(&self, method: &str, params: Value) -> Value {
        let r = self
            .rt
            .block_on(self.bridge.call(rpc_request(method, &params)));
        answer(r.status, &r.body)
    }
    fn ok(&self, method: &str, params: Value) -> Value {
        let v = self.call(method, params);
        assert!(v["error"].is_null(), "{method}: {v}");
        v["result"].clone()
    }
    fn sync(&self) {
        self.service.sync_once().unwrap();
    }
}

/// `frames` in the order a camera might read them: from the middle, each twice.
fn as_read(frames: &Value) -> Value {
    let list = frames.as_array().unwrap();
    let mid = list.len() / 2;
    let mut read: Vec<Value> = list[mid..].iter().chain(&list[..mid]).cloned().collect();
    read.extend(list.iter().cloned());
    Value::Array(read)
}

#[test]
fn a_payment_built_on_the_computer_is_signed_on_the_offline_phone_and_accepted_by_the_node() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));

    // The phone: the offline signer, a new wallet, its keys shown as frames (the wallet stays locked).
    let phone = Phone {
        app: App::new(
            tmp.path().join("phone"),
            &Target::on(NET),
            Mode::Signer,
            Box::new(|files: &Path, target: &Target, mode| {
                assert_eq!(mode, Mode::Signer, "this test never takes the phone online");
                node::start_offline_with(files, target.network, quick(PHONE_KEYS))
            }),
        ),
        rt: tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap(),
    };
    assert!(phone.app.light().is_none());
    let made = phone.ok("createwallet", json!([PHONE_PASSWORD]));
    assert!(made["mnemonic"].is_string(), "{made}");
    phone.ok("lock", json!([]));
    let export = phone
        .app
        .export(ExportRequest {
            start: 0,
            count: 20,
            frame_bytes: 1_000,
        })
        .unwrap();
    assert_eq!(export["keys"], 40);
    let watch_frames = &export["frames"];
    assert!(
        watch_frames.as_array().unwrap().len() > 1,
        "an animated code"
    );

    // The computer: reads them, checks what they hold, makes the watch-only wallet.
    let computer = Computer::start(&tmp.path().join("computer"), &node);
    let seen = computer.ok(
        "decodewatchframes",
        json!({ "frames": as_read(watch_frames) }),
    );
    assert_eq!(seen["network"], "regtest");
    assert_eq!(seen["receive"]["count"], 20);
    assert_eq!(seen["first_address"], export["first_address"]);
    let made = computer.ok("createwatchonly", json!({ "keys": as_read(watch_frames) }));
    assert_eq!(made["keys"], 40, "{made}");
    assert_eq!(computer.ok("getwalletinfo", json!([]))["kind"], "watchonly");
    let elsewhere = {
        let mut w = ltr_wallet::Wallet::create(
            &tmp.path().join("elsewhere"),
            NET,
            "a password elsewhere",
            &ltr_wallet::Mnemonic::from_entropy(&[3; 32]),
            "",
            0,
            quick(20),
        )
        .unwrap();
        w.addresses(ltr_wallet::KeyChain::Receive, 0, 1).unwrap()[0]
            .1
            .to_string()
    };
    // It scans the chain before it hands out its first address.
    let refused = computer.call("getreceiveaddress", json!([]));
    assert_eq!(
        refused["error"]["data"]["reason"], "wallet_not_synced",
        "{refused}"
    );
    node.mine(1, &elsewhere);
    computer.sync();
    let receive = computer.ok("getreceiveaddress", json!([]));
    assert_eq!(receive, export["first_address"]);

    // Coins arrive at the watch-only wallet (a coinbase, then its maturity).
    node.mine(1, receive.as_str().unwrap());
    node.mine(101, &elsewhere);
    computer.sync();
    let coins = computer.ok("listunspent", json!([]));
    assert_eq!(coins.as_array().unwrap().len(), 1, "{coins}");

    // The computer builds the payment and shows it.
    let created = computer.ok(
        "createpslt",
        json!({ "outputs": { elsewhere.clone(): "1.5" }, "fee_rate": 2 }),
    );
    let unsigned =
        computer.ok("encodepsltframes", json!({ "pslt": created["pslt"] }))["frames"].clone();

    // The phone reads it, reviews it, signs it after an unlock, shows the signed one.
    let pslt =
        phone.ok("decodepsltframes", json!({ "frames": as_read(&unsigned) }))["pslt"].clone();
    let review = phone.ok("decodepslt", json!({ "pslt": pslt }));
    assert_eq!(review["network_matches"], true, "{review}");
    assert_eq!(review["refusal"], Value::Null, "{review}");
    assert_eq!(review["warnings"], json!([]), "{review}");
    let outputs = review["outputs"].as_array().unwrap();
    let paid = outputs
        .iter()
        .find(|o| o["address"] == json!(elsewhere))
        .unwrap();
    assert_eq!(paid["amount"], "1.50000000");
    assert_eq!(paid["mine"], Value::Null);
    let change: Vec<_> = outputs.iter().filter(|o| o["role"] == "change").collect();
    assert_eq!(change.len(), 1, "{review}");
    assert_eq!(
        change[0]["mine"], "change",
        "the phone recognises the computer's change as its own"
    );
    // With the key it pays, so the review can show its index (docs/SIGNER.md, section 11).
    let index = change[0]["key_index"].as_u64().unwrap();
    assert!(index < u64::from(PHONE_KEYS), "{review}");
    assert!(
        change[0]["path"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/1'/{index}'")),
        "{review}"
    );
    assert_eq!(paid.get("key_index"), None, "only own outputs have one");
    assert!(
        review["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["mine"] == true)
    );
    assert!(review["fee"].is_string());
    let locked = phone.err("signpslt", json!({ "pslt": pslt }));
    assert_eq!(locked["data"]["reason"], "wallet_locked", "{locked}");
    phone.ok("unlock", json!([PHONE_PASSWORD, 60]));
    let signed = phone.ok("signpslt", json!({ "pslt": pslt }));
    assert_eq!(signed["complete"], true, "{signed}");
    let signed_frames =
        phone.ok("encodepsltframes", json!({ "pslt": signed["pslt"] }))["frames"].clone();
    phone.ok("lock", json!([]));

    // The computer reads it back and sends it; the node accepts it and mines it.
    let back = computer.ok(
        "decodepsltframes",
        json!({ "frames": as_read(&signed_frames) }),
    )["pslt"]
        .clone();
    let sent = computer.ok("finalizepslt", json!({ "pslt": back, "broadcast": true }));
    let txid: Txid = sent["txid"].as_str().unwrap().parse().unwrap();
    assert!(node.in_mempool(&txid), "the node accepted it");
    node.mine(1, &elsewhere);
    assert!(!node.in_mempool(&txid), "and mined it");
    computer.sync();
    let tx = computer.ok("gettransaction", json!([txid.to_string()]));
    assert_eq!(tx["confirmations"], 1, "{tx}");

    // What the phone refuses. A payment whose "change" pays someone else: refused, whatever the override.
    let created = computer.ok(
        "createpslt",
        json!({ "outputs": { elsewhere.clone(): "1" }, "fee_rate": 2 }),
    );
    let mut forged = Pslt::from_base64(created["pslt"].as_str().unwrap()).unwrap();
    let paid = forged
        .tx
        .outputs
        .iter()
        .position(|o| o.lock == Address::parse_for(&elsewhere, NET).unwrap().lock())
        .unwrap();
    forged.roles[paid] = OutputRole::Change;
    let forged = forged.to_base64();
    let review = phone.ok("decodepslt", json!({ "pslt": forged }));
    assert_eq!(review["refusal"]["reason"], "false_change", "{review}");
    assert_eq!(review["refusal"]["overridable"], false);
    assert_eq!(review["refusal"]["output"], paid);
    phone.ok("unlock", json!([PHONE_PASSWORD, 60]));
    for allow in [false, true] {
        let e = phone.err(
            "signpslt",
            json!({ "pslt": forged, "allow_high_fee": allow }),
        );
        assert_eq!(e["data"]["reason"], "invalid_pslt", "{e}");
    }
    // A fee above the limit (the computer's own wallet builds none: a computer that is not to be trusted takes
    // 0.5 LTR off the change): refused until the person overrides it, then signed.
    let created = computer.ok(
        "createpslt",
        json!({ "outputs": { elsewhere.clone(): "1" }, "fee_rate": 2 }),
    );
    let mut f = Pslt::from_base64(created["pslt"].as_str().unwrap()).unwrap();
    let change = f
        .roles
        .iter()
        .position(|r| *r == OutputRole::Change)
        .unwrap();
    let less = f.tx.outputs[change].value.units() - 50_000_000;
    f.tx.outputs[change].value = ltr_primitives::Amount::from_units(less);
    let costly = json!({ "pslt": f.to_base64() });
    let review = phone.ok("decodepslt", json!({ "pslt": costly["pslt"] }));
    assert_eq!(
        review["refusal"]["reason"], "fee_rate_above_limit",
        "{review}"
    );
    assert_eq!(review["refusal"]["overridable"], true);
    assert!(!phone.err("signpslt", json!({ "pslt": costly["pslt"] }))["data"].is_null());
    let signed = phone.ok(
        "signpslt",
        json!({ "pslt": costly["pslt"], "allow_high_fee": true }),
    );
    assert_eq!(signed["complete"], true);
    phone.ok("lock", json!([]));

    phone.app.stop();
    drop(node.rt);
}
