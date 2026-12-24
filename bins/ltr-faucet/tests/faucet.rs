//! The faucet end to end, all in this process except where noted: a regtest node served over HTTP
//! by the real RPC router, a wallet service (`ltr-walletd`'s library and router) holding the
//! faucet's wallet, and the faucet's API and payer. A visitor asks for a challenge, solves the
//! stamp and claims; the limits refuse a second claim; one transaction pays several claims, which
//! count as paid once a block holds it; a restart keeps the limits and settles a batch recorded
//! before it without paying twice; a batch the node refuses is replaced by one that spends the
//! same coins. Claims from another site's page are refused; a claim body that arrives too slowly is
//! cut off, one visitor holds only a few requests open, and the framework's own errors reach
//! visitors in the API's words. The `ltr-faucet` binary itself is run to check that it refuses
//! main and an amount above the hourly budget.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_explorer::serve::{ConnLimits, serve};
use ltr_faucet::payer::{Outcome, Payer};
use ltr_faucet::stamp::{Stamps, leading_zero_bits, solve, stamp_hash};
use ltr_faucet::store::{ClaimStatus, Limits, Store};
use ltr_faucet::wallet::{PayWallet, RpcWallet, TxState};
use ltr_faucet::{Faucet, api};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Network, OutputLock, Txid};
use ltr_rpc::client::Client;
use serde_json::{Value, json};
use zeroize::Zeroizing;

const NET: Network = Network::Regtest;
const PW: &str = "faucet wallet password";
const COIN: u64 = 100_000_000;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// A node served over HTTP with the real router and cookie.
struct TestNode {
    node: Arc<Node>,
    url: String,
    _rt: tokio::runtime::Runtime,
}

impl TestNode {
    fn start(datadir: &Path) -> Self {
        Self::start_with(datadir, 1)
    }

    /// A node that refuses transactions paying less than `min_relay_fee_rate` units/vB.
    fn start_with(datadir: &Path, min_relay_fee_rate: u64) -> Self {
        let mut config = NodeConfig::new(datadir.to_owned(), NET);
        config.mempool.min_relay_fee_rate = min_relay_fee_rate;
        let node = Arc::new(Node::open(config).unwrap());
        let auth = Arc::new(ltr_rpc::Auth::create_cookie(node.dir()).unwrap());
        let rt = runtime();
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
        Self { node, url, _rt: rt }
    }

    fn mine(&self, n: u32, to: &str) {
        let lock = Address::parse_for(to, NET).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }

    fn height(&self) -> u32 {
        self.node.state().chain.height()
    }

    fn in_mempool(&self, txid: &str) -> bool {
        let txid: Txid = txid.parse().unwrap();
        self.node.state().mempool.get(&txid).is_some()
    }

    fn cookie(&self) -> PathBuf {
        self.node.dir().join(ltr_rpc::auth::COOKIE_FILE)
    }
}

/// `ltr-walletd`'s service and router, in this process.
struct TestWalletd {
    service: Arc<ltr_walletd::service::Service>,
    url: String,
    cookie: PathBuf,
    _rt: tokio::runtime::Runtime,
}

impl TestWalletd {
    fn start(node: &TestNode, dir: &Path) -> Self {
        let client = Client::with_cookie(&node.url, &node.cookie(), Duration::from_secs(60));
        let config = ltr_walletd::service::ServiceConfig {
            network: NET,
            dir: dir.to_owned(),
            options: ltr_wallet::WalletOptions::default(),
            poll: Duration::from_millis(100),
        };
        let service = Arc::new(
            ltr_walletd::service::Service::open(config, ltr_walletd::node::NodeClient::new(client))
                .unwrap(),
        );
        let auth = Arc::new(ltr_rpc::Auth::create_cookie(service.dir()).unwrap());
        let rt = runtime();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let web = ltr_walletd::web::WebConfig {
            dir: None,
            extra_hosts: Vec::new(),
            port,
        };
        rt.spawn(
            axum::serve(
                listener,
                ltr_walletd::router(Arc::clone(&service), auth, web),
            )
            .into_future(),
        );
        {
            let s = Arc::clone(&service);
            std::thread::spawn(move || s.run_sync_loop());
        }
        Self {
            service,
            url: format!("http://127.0.0.1:{port}/"),
            cookie: dir.join(ltr_rpc::auth::COOKIE_FILE),
            _rt: rt,
        }
    }

    fn client(&self) -> Client {
        Client::with_cookie(&self.url, &self.cookie, Duration::from_secs(120))
    }

    fn call(&self, method: &str, params: &Value) -> Value {
        self.client()
            .request(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    fn rpc_wallet(&self) -> RpcWallet {
        RpcWallet::new(self.client(), Zeroizing::new(PW.to_owned()))
    }

    fn wait_synced(&self, height: u32) {
        let start = Instant::now();
        while self.call("getwalletinfo", &json!([]))["synced_height"] != json!(height) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "wallet sync to {height}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for TestWalletd {
    fn drop(&mut self) {
        self.service.stop();
    }
}

/// The faucet's API on a free loopback port.
struct TestFaucet {
    base: String,
    _rt: tokio::runtime::Runtime,
}

fn limits() -> Limits {
    Limits {
        amount: 2 * COIN,
        per_address: 1,
        per_ip: 3,
        per_ip48: 12,
        window: 86_400,
        hourly_budget: 100 * COIN,
        // Every test visitor is 127.0.0.1: no share cap of its /24 here.
        share_v4_24: 100,
        share_v6_40: 100,
        share_v6_32: 100,
    }
}

impl TestFaucet {
    fn start(
        store: &Arc<Store>,
        payer_status: Arc<std::sync::Mutex<ltr_faucet::payer::PayerStatus>>,
    ) -> Self {
        Self::start_with(store, payer_status, Stamps::new(10, 600).unwrap(), limits())
    }

    fn start_with(
        store: &Arc<Store>,
        payer_status: Arc<std::sync::Mutex<ltr_faucet::payer::PayerStatus>>,
        stamps: Stamps,
        limits: Limits,
    ) -> Self {
        Self::start_configured(store, payer_status, stamps, limits, |_| {})
    }

    fn start_configured(
        store: &Arc<Store>,
        payer_status: Arc<std::sync::Mutex<ltr_faucet::payer::PayerStatus>>,
        stamps: Stamps,
        limits: Limits,
        configure: impl FnOnce(&mut Faucet),
    ) -> Self {
        let mut faucet = Faucet::new(NET, stamps, Arc::clone(store), limits, payer_status).unwrap();
        configure(&mut faucet);
        let faucet = Arc::new(faucet);
        let rt = runtime();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let app = api::router(faucet, None, None);
        rt.spawn(serve(
            listener,
            app,
            ConnLimits::default(),
            std::future::pending(),
        ));
        Self {
            base: format!("http://{addr}"),
            _rt: rt,
        }
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into()
    }

    fn addr(&self) -> &str {
        self.base.trim_start_matches("http://")
    }

    /// Send `request` as written and read the whole answer (the request should ask for
    /// `Connection: close`).
    fn raw(&self, request: &str) -> String {
        let mut s = TcpStream::connect(self.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    fn get(&self, path: &str) -> (u16, Value) {
        let mut r = Self::agent()
            .get(&format!("{}{path}", self.base))
            .call()
            .unwrap();
        let status = r.status().as_u16();
        (status, r.body_mut().read_json().unwrap())
    }

    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let mut r = Self::agent()
            .post(&format!("{}{path}", self.base))
            .send_json(body)
            .unwrap();
        let status = r.status().as_u16();
        (status, r.body_mut().read_json().unwrap())
    }

    /// Ask for a challenge and solve it for `address`, as the web app does.
    fn stamp(&self, address: &str) -> (String, u64) {
        let (status, c) = self.get("/api/challenge");
        assert_eq!(status, 200, "{c}");
        let hex = c["challenge"].as_str().unwrap().to_owned();
        let bits = u8::try_from(c["bits"].as_u64().unwrap()).unwrap();
        let nonce = solve(&hex::decode(&hex).unwrap(), address, bits);
        (hex, nonce)
    }

    fn claim(&self, address: &str) -> (u16, Value) {
        let (challenge, nonce) = self.stamp(address);
        self.post(
            "/api/claim",
            &json!({ "address": address, "challenge": challenge, "nonce": nonce.to_string() }),
        )
    }
}

fn new_address(w: &TestWalletd) -> String {
    w.call("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn claims_are_stamped_limited_batched_and_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));

    // The faucet's wallet, funded by mining.
    let faucet_w = TestWalletd::start(&node, &tmp.path().join("faucet-wallet"));
    faucet_w.call("createwallet", &json!([PW]));
    let funding = new_address(&faucet_w);
    node.mine(110, &funding);
    faucet_w.wait_synced(110);
    faucet_w.rpc_wallet().check(NET).unwrap();

    // Visitors' addresses, from another wallet.
    let visitors = TestWalletd::start(&node, &tmp.path().join("visitors"));
    visitors.call("createwallet", &json!([PW]));
    let (alice, bob, carol) = (
        new_address(&visitors),
        new_address(&visitors),
        new_address(&visitors),
    );

    let db = tmp.path().join("faucet.redb");
    let store = Arc::new(Store::open(&db).unwrap());
    let payer = Payer::new(Arc::clone(&store), faucet_w.rpc_wallet(), 50, None);
    let api = TestFaucet::start(&store, payer.status());

    let (status, st) = api.get("/api/status");
    assert_eq!(status, 200);
    assert_eq!(st["network"], "regtest");
    assert_eq!(st["hrp"], "rlt");
    assert_eq!(st["amount"], "2.00000000");
    assert_eq!(st["pow_bits"], 10);

    // A bad stamp and a bad address are refused.
    let (challenge, nonce) = api.stamp(&alice);
    // A stamp is bound to its address: a nonce that solves it for alice but not for bob.
    let bytes = hex::decode(&challenge).unwrap();
    let wrong = (0..u64::MAX)
        .find(|n| leading_zero_bits(&stamp_hash(&bytes, &bob, *n)) < 10)
        .unwrap();
    let (status, e) = api.post(
        "/api/claim",
        &json!({ "address": bob, "challenge": challenge, "nonce": wrong }),
    );
    assert_eq!(
        (status, e["reason"].as_str()),
        (400, Some("stamp_difficulty")),
        "{e}"
    );
    let (status, e) = api.post(
        "/api/claim",
        &json!({ "address": "tlt1qqqq", "challenge": challenge, "nonce": nonce }),
    );
    assert_eq!(
        (status, e["reason"].as_str()),
        (400, Some("address")),
        "{e}"
    );

    // Alice claims, with an uppercase address (the stamp is over its lowercase form).
    let (status, a) = api.post(
        "/api/claim",
        &json!({ "address": alice.to_uppercase(), "challenge": challenge, "nonce": nonce }),
    );
    assert_eq!(status, 202, "{a}");
    assert_eq!(a["status"], "queued");
    assert_eq!(a["address"], json!(alice));
    let alice_id = a["id"].as_u64().unwrap();
    // The same challenge cannot be used twice.
    let (status, e) = api.post(
        "/api/claim",
        &json!({ "address": alice, "challenge": challenge, "nonce": nonce }),
    );
    assert_eq!(
        (status, e["reason"].as_str()),
        (400, Some("stamp_reused")),
        "{e}"
    );
    // A fresh stamp, but the address has had its coins.
    let (status, e) = api.claim(&alice);
    assert_eq!(
        (status, e["reason"].as_str()),
        (429, Some("limit_address")),
        "{e}"
    );
    assert!(e["retry_after"].as_u64().unwrap() > 86_000);

    // Bob and carol claim too; all three are paid by one transaction.
    assert_eq!(api.claim(&bob).0, 202);
    let (status, c) = api.claim(&carol);
    assert_eq!(status, 202);
    let carol_id = c["id"].as_u64().unwrap();
    // A fourth claim from the same client network (127.0.0.1) is over its limit of three.
    let dave = new_address(&visitors);
    let (status, e) = api.claim(&dave);
    assert_eq!(
        (status, e["reason"].as_str()),
        (429, Some("limit_network")),
        "{e}"
    );

    let out = payer.round(ltr_faucet::now()).unwrap();
    let Outcome::Sent { txid } = out else {
        panic!("expected a payout sent, got {out:?}");
    };
    assert!(node.in_mempool(&txid), "the node has the payout");
    let (_, sent) = api.get(&format!("/api/claim/{alice_id}"));
    assert_eq!(
        sent["status"], "sending",
        "not paid before a block holds it"
    );
    assert_eq!(sent["txid"], json!(txid));
    assert_eq!(
        payer.round(ltr_faucet::now()).unwrap(),
        Outcome::Sent { txid: txid.clone() },
        "waiting for a block"
    );

    // A block takes it: the three claims are paid by it.
    node.mine(1, &funding);
    faucet_w.wait_synced(111);
    let out = payer.round(ltr_faucet::now()).unwrap();
    let Outcome::Paid {
        txid: paid_by,
        claims,
    } = out
    else {
        panic!("expected a payment, got {out:?}");
    };
    assert_eq!((paid_by.as_str(), claims.len()), (txid.as_str(), 3));
    let (_, paid) = api.get(&format!("/api/claim/{alice_id}"));
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["txid"], json!(txid));
    assert_eq!(payer.round(ltr_faucet::now()).unwrap(), Outcome::Idle);

    // The visitors' wallet sees 2 LTR for each of its three addresses.
    visitors.wait_synced(111);
    let bal = visitors.call("getbalances", &json!([]));
    assert_eq!(bal["confirmed_units"], json!(6 * COIN), "{bal}");
    let (_, st) = api.get("/api/status");
    assert_eq!(st["limits"]["claimed_last_hour_units"], json!(6 * COIN));
    assert_eq!(st["queue"]["unpaid"], 0);

    // A batch signed and recorded, then a crash before it was broadcast: the restart broadcasts
    // the same transaction, and the claim is paid once.
    let erin = new_address(&visitors);
    {
        let (status, e) = api.claim(&erin);
        // The client network is still over its limit: count erin's claim from another network.
        assert_eq!(status, 429, "{e}");
    }
    let erin_claim = store
        .claim(
            &erin,
            "198.51.100.20".parse().unwrap(),
            &limits(),
            ltr_faucet::now(),
        )
        .unwrap()
        .unwrap();
    let wallet = faucet_w.rpc_wallet();
    wallet.prepare().unwrap();
    let signed = wallet
        .create_signed(
            &std::collections::BTreeMap::from([(erin.clone(), 2 * COIN)]),
            None,
            &[],
        )
        .unwrap();
    store
        .begin_batch(&ltr_faucet::store::Batch {
            txid: signed.txid.clone(),
            pslt: signed.pslt,
            claims: vec![erin_claim.id],
            created: ltr_faucet::now(),
            sent: ltr_faucet::now(),
            ..Default::default()
        })
        .unwrap();
    drop(payer);
    drop(api);
    drop(store);

    let store = Arc::new(Store::open(&db).unwrap());
    assert_eq!(
        store.get(erin_claim.id).unwrap().unwrap().status,
        ClaimStatus::Sending
    );
    // The limits outlived the restart.
    assert!(
        store
            .claim(
                &alice,
                "203.0.113.1".parse().unwrap(),
                &limits(),
                ltr_faucet::now()
            )
            .unwrap()
            .is_err()
    );
    let payer = Payer::new(Arc::clone(&store), faucet_w.rpc_wallet(), 50, None);
    let out = payer.round(ltr_faucet::now()).unwrap();
    assert_eq!(
        out,
        Outcome::Sent {
            txid: signed.txid.clone()
        }
    );
    assert!(node.in_mempool(&signed.txid));
    node.mine(1, &funding);
    faucet_w.wait_synced(112);
    assert_eq!(
        payer.round(ltr_faucet::now()).unwrap(),
        Outcome::Paid {
            txid: signed.txid.clone(),
            claims: vec![erin_claim.id]
        }
    );
    visitors.wait_synced(112);
    let bal = visitors.call("getbalances", &json!([]));
    assert_eq!(
        bal["confirmed_units"],
        json!(8 * COIN),
        "erin was paid once: {bal}"
    );
    assert_eq!(node.height(), 112);
    assert_eq!(carol_id, alice_id + 2);
}

#[test]
fn a_refused_batch_is_replaced_by_one_spending_the_same_coins() {
    // The node refuses anything under 5 units/vB. A batch signed at 1 unit/vB is refused twice;
    // its replacement (at the payer's 10 units/vB) spends every coin it spent, so the two can
    // never both confirm, and the claim is not put back in the queue.
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start_with(&tmp.path().join("node"), 5);
    let faucet_w = TestWalletd::start(&node, &tmp.path().join("faucet-wallet"));
    faucet_w.call("createwallet", &json!([PW]));
    let funding = new_address(&faucet_w);
    node.mine(110, &funding);
    faucet_w.wait_synced(110);
    let visitors = TestWalletd::start(&node, &tmp.path().join("visitors"));
    visitors.call("createwallet", &json!([PW]));
    let alice = new_address(&visitors);

    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let claim = store
        .claim(
            &alice,
            "198.51.100.7".parse().unwrap(),
            &limits(),
            ltr_faucet::now(),
        )
        .unwrap()
        .unwrap();
    let wallet = faucet_w.rpc_wallet();
    wallet.prepare().unwrap();
    let cheap = wallet
        .create_signed(
            &std::collections::BTreeMap::from([(alice.clone(), 2 * COIN)]),
            Some(1),
            &[],
        )
        .unwrap();
    let cheap_inputs = wallet.inputs(&cheap.pslt).unwrap();
    assert_ne!(cheap_inputs.len(), 0);
    store
        .begin_batch(&ltr_faucet::store::Batch {
            txid: cheap.txid.clone(),
            pslt: cheap.pslt.clone(),
            claims: vec![claim.id],
            created: ltr_faucet::now(),
            sent: ltr_faucet::now(),
            fee_rate: Some(1),
            ..Default::default()
        })
        .unwrap();

    let payer = Payer::new(Arc::clone(&store), faucet_w.rpc_wallet(), 50, Some(10));
    let out = payer.round(ltr_faucet::now()).unwrap();
    assert!(
        matches!(&out, Outcome::Pending { reason, .. } if reason.contains("-26") || reason.contains("-25")),
        "refused: {out:?}"
    );
    let out = payer.round(ltr_faucet::now()).unwrap();
    let Outcome::Sent { txid } = out else {
        panic!("expected the replacement sent, got {out:?}");
    };
    assert_ne!(txid, cheap.txid);
    assert!(node.in_mempool(&txid));
    let batch = store.pending_batch().unwrap().unwrap();
    assert_eq!(batch.replaced, std::slice::from_ref(&cheap.txid));
    let replacement_inputs = wallet.inputs(&batch.pslt).unwrap();
    for coin in &cheap_inputs {
        assert!(
            replacement_inputs.contains(coin),
            "the replacement spends {coin}, as the refused one did"
        );
    }
    let c = store.get(claim.id).unwrap().unwrap();
    assert_eq!(
        (c.status, c.txid.as_deref()),
        (ClaimStatus::Sending, Some(txid.as_str()))
    );
    assert!(store.queued(10).unwrap().is_empty(), "never requeued");
    assert_eq!(wallet.tx_state(&cheap.txid).unwrap(), TxState::Unknown);
    assert_eq!(wallet.tx_state(&txid).unwrap(), TxState::Mempool);

    node.mine(1, &funding);
    faucet_w.wait_synced(111);
    assert_eq!(
        payer.round(ltr_faucet::now()).unwrap(),
        Outcome::Paid {
            txid,
            claims: vec![claim.id]
        }
    );
    visitors.wait_synced(111);
    let bal = visitors.call("getbalances", &json!([]));
    assert_eq!(bal["confirmed_units"], json!(2 * COIN), "paid once: {bal}");
}

/// A regtest address nobody holds a key for (the claim is refused or accepted before any payout).
fn some_address() -> String {
    let lock = OutputLock {
        version: ltr_primitives::lock::VERSION_P2PQH,
        program: vec![7; 32],
    };
    Address::from_lock(&lock, NET).unwrap().to_string()
}

#[test]
fn claims_from_another_sites_page_are_refused() {
    // A page on another site can make its visitors' browsers POST a plain-text body or a form
    // without a CORS preflight, with a stamp its server solved: the faucet would charge each
    // visitor's network for the attacker's address.
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let api = TestFaucet::start(&store, Arc::default());
    let address = some_address();
    let post_raw = |content_type: &str, site: Option<&str>| {
        let (challenge, nonce) = api.stamp(&address);
        let body =
            json!({ "address": address, "challenge": challenge, "nonce": nonce.to_string() })
                .to_string();
        let mut req = TestFaucet::agent()
            .post(&format!("{}/api/claim", api.base))
            .header("Content-Type", content_type);
        if let Some(site) = site {
            req = req.header("Sec-Fetch-Site", site);
        }
        let mut r = req.send(body.as_str()).unwrap();
        let status = r.status().as_u16();
        let v: Value = r.body_mut().read_json().unwrap();
        (status, v["reason"].as_str().map(str::to_owned))
    };
    assert_eq!(
        post_raw("text/plain;charset=UTF-8", Some("cross-site")),
        (403, Some("cross_site".into()))
    );
    assert_eq!(
        post_raw("text/plain;charset=UTF-8", None),
        (415, Some("content_type".into())),
        "a no-cors fetch from a browser without Sec-Fetch-Site"
    );
    assert_eq!(
        post_raw("application/x-www-form-urlencoded", None),
        (415, Some("content_type".into()))
    );
    assert_eq!(
        post_raw("application/json", Some("same-site")),
        (403, Some("cross_site".into()))
    );
    assert_eq!(
        store.counts(ltr_faucet::now()).unwrap().unpaid,
        0,
        "nothing recorded"
    );
    // The faucet's own page, and a script.
    assert_eq!(post_raw("application/json", Some("same-origin")).0, 202);
    let (status, _) = api.claim(&some_address());
    assert_eq!(
        status, 429,
        "the same address again: the limit, so the request got through"
    );
}

#[test]
fn the_binary_refuses_an_amount_above_the_hourly_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let pw = tmp.path().join("pw");
    std::fs::write(&pw, "x").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ltr-faucet"))
        .args(["--network", "regtest", "--datadir"])
        .arg(tmp.path())
        .arg("--wallet-password-file")
        .arg(&pw)
        .env("LTR_FAUCET_AMOUNT", "50")
        .env("LTR_FAUCET_HOURLY_BUDGET", "30")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("more than --hourly-budget"), "{err}");
    assert!(!tmp.path().join("regtest").exists(), "nothing was created");
}

#[test]
fn the_deployments_behind_a_proxy_lift_the_per_address_connection_cap() {
    // Behind a reverse proxy every connection comes from the proxy's address: a cap per address
    // would close the 17th request in flight (the explorer's: the 33rd) for every visitor.
    let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contrib/deploy");
    let compose = std::fs::read_to_string(deploy.join("docker-compose.yml")).unwrap();
    for service in ["ltr-faucet", "ltr-explorer"] {
        let line = compose
            .lines()
            .find(|l| l.contains(&format!("command: [{service},")))
            .unwrap_or_else(|| panic!("{service} in compose"));
        let start = compose.find(line).unwrap();
        let command: String = compose[start..].chars().take_while(|c| *c != ']').collect();
        assert!(
            command.contains("--max-connections-per-address=0"),
            "compose {service}: {command}"
        );
    }
    for unit in ["lataris-faucet.service", "lataris-explorer.service"] {
        let text = std::fs::read_to_string(deploy.join("systemd").join(unit)).unwrap();
        let exec = text.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
        assert!(
            exec.contains("--max-connections-per-address=0"),
            "{unit}: {exec}"
        );
    }
}

/// The lines of one service of the compose file (from `  name:` to the next service).
fn compose_service<'a>(compose: &'a str, name: &str) -> Vec<&'a str> {
    let head = format!("  {name}:");
    compose
        .lines()
        .skip_while(|l| *l != head)
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with("   "))
        .collect()
}

/// The named volumes a compose service mounts.
fn compose_volumes(compose: &str, name: &str) -> Vec<String> {
    // `volumes: [a:/x, "b:/y:ro"]` or `volumes:` and then `- a:/x` lines.
    let lines = compose_service(compose, name);
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with("volumes:"))
        .unwrap_or_else(|| panic!("{name} mounts volumes"));
    let mut text = lines[start]
        .trim_start()
        .trim_start_matches("volumes:")
        .to_owned();
    for l in &lines[start + 1..] {
        let Some(item) = l.trim_start().strip_prefix("- ") else {
            break;
        };
        text.push(',');
        text.push_str(item);
    }
    text.split(['[', ']', ',', '"'])
        .map(str::trim)
        .filter_map(|m| m.split_once(':').map(|(v, _)| v.to_owned()))
        .filter(|v| !v.is_empty() && !v.starts_with('$'))
        .collect()
}

#[test]
fn the_compose_faucet_never_mounts_the_recovery_words_and_links_no_local_explorer() {
    let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contrib/deploy");
    let compose = std::fs::read_to_string(deploy.join("docker-compose.yml")).unwrap();
    let init = std::fs::read_to_string(deploy.join("faucet-init.sh")).unwrap();
    // Where faucet-init writes the 24 words: `WORDS=/<dir>/...`.
    let words = init
        .lines()
        .find_map(|l| l.strip_prefix("WORDS="))
        .expect("faucet-init names the file of the words");
    let dir = words.trim_start_matches('/').split('/').next().unwrap();
    let init_lines = compose_service(&compose, "faucet-init");
    let volume = init_lines
        .iter()
        .find(|l| l.trim_start().starts_with("volumes:"))
        .and_then(|l| {
            l.split(['[', ']', ',', '"'])
                .map(str::trim)
                .find(|m| m.ends_with(&format!(":/{dir}")))
        })
        .and_then(|m| m.split_once(':'))
        .map(|(v, _)| v.to_owned())
        .expect("faucet-init mounts a volume where it writes the words");
    for service in ["faucet", "walletd", "node", "explorer", "miner"] {
        assert!(
            !compose_volumes(&compose, service).contains(&volume),
            "{service} mounts the volume holding the words ({volume})"
        );
    }
    assert!(
        compose_volumes(&compose, "faucet").contains(&"secrets".to_owned()),
        "the faucet still reads its password"
    );
    // A public visitor's link must never point at their own machine.
    let url = compose
        .lines()
        .find(|l| l.contains("LTR_FAUCET_EXPLORER_URL:"))
        .unwrap();
    assert!(
        url.contains("${LTR_EXPLORER_PUBLIC_URL:-}"),
        "no default explorer address: {url}"
    );
}

#[test]
fn the_systemd_units_keep_the_wallet_away_from_the_explorer() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contrib/deploy/systemd");
    let setting = |unit: &str, key: &str| -> Vec<String> {
        std::fs::read_to_string(dir.join(unit))
            .unwrap()
            .lines()
            .filter_map(|l| l.strip_prefix(&format!("{key}=")).map(str::to_owned))
            .collect()
    };
    let user = |unit: &str| setting(unit, "User").concat();
    let state = |unit: &str| setting(unit, "StateDirectory").concat();
    let wallet = user("lataris-walletd.service");
    assert_eq!(user("lataris-faucet.service"), wallet);
    for public in ["lataris-explorer.service", "lataris-node.service"] {
        assert_ne!(user(public), wallet, "{public} runs as the wallet's user");
        assert_ne!(
            state(public),
            state("lataris-walletd.service"),
            "{public} shares the wallet's state directory"
        );
    }
    assert_eq!(
        state("lataris-faucet.service"),
        state("lataris-walletd.service")
    );
    let sysusers = std::fs::read_to_string(dir.join("lataris.sysusers.conf")).unwrap();
    for u in [user("lataris-node.service"), wallet] {
        assert!(
            sysusers.lines().any(|l| l.starts_with(&format!("u {u} "))),
            "sysusers creates {u}"
        );
    }
    // The wallet service reaches the node without its cookie, which only the node's user reads:
    // each client has an RPC user of its own (a role the node limits), passed in by systemd from
    // a root-only file that the other clients never see.
    let mut credentials = Vec::new();
    for unit in ["lataris-walletd.service", "lataris-explorer.service"] {
        let given = setting(unit, "LoadCredential");
        let own = given
            .iter()
            .find_map(|c| c.strip_prefix("node-rpc:"))
            .unwrap_or_else(|| panic!("{unit} has no RPC credential of its own: {given:?}"));
        assert!(own.starts_with("/etc/lataris/"), "{unit}: {own}");
        credentials.push(own.to_owned());
    }
    assert_ne!(
        credentials[0], credentials[1],
        "the wallet service and the explorer share one RPC user"
    );
    assert!(
        setting("lataris-node.service", "EnvironmentFile")
            .iter()
            .any(|f| f == "/etc/lataris/node-rpc.env")
    );
    // After the wallet exists, the password file is root's alone; LoadCredential still reads it.
    let doc = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/TESTNET.md"),
    )
    .unwrap();
    let create = doc
        .find("--password-file /etc/lataris/faucet-wallet.password create")
        .expect("the docs create the faucet wallet offline");
    let after = &doc[create..];
    assert!(
        after.contains("sudo chmod 0600 /etc/lataris/faucet-wallet.password")
            && after.contains("sudo chgrp root /etc/lataris/faucet-wallet.password"),
        "the docs tighten the password file after creating the wallet"
    );
}

#[test]
fn the_printed_wallet_steps_never_put_a_password_on_the_command_line() {
    // `call createwallet <password>` puts it in shell history and the process list, and a tester
    // who pastes a printed placeholder gets the placeholder as their password.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "scripts/join-testnet.sh",
        "docs/TESTNET.md",
        "contrib/deploy/faucet-init.sh",
    ] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let mut seen = 0;
        for line in text.lines() {
            if let Some((before, rest)) = line.split_once("createwallet") {
                let arg = rest.split_whitespace().next().unwrap_or("");
                if before.ends_with('`') || arg.is_empty() {
                    continue; // prose, not a command
                }
                seen += 1;
                assert!(
                    arg == "-" || arg == "-)",
                    "{file}: the password is read from standard input, not given as {arg:?}: {line}"
                );
            }
        }
        assert!(seen > 0, "{file} shows how to create a wallet");
    }
}

#[test]
fn the_difficulty_rises_with_the_hours_claims_and_an_older_challenge_is_refused() {
    // The API alone (claims queue in the store; nothing is paid): a budget of 8 claims an hour,
    // so each claim is an eighth of it and every second one crosses a quarter.
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let limits = Limits {
        hourly_budget: 16 * COIN,
        per_ip: 100,
        per_ip48: 100,
        ..limits()
    };
    let stamps = Stamps::new(10, 600).unwrap().with_max_bits(14);
    let api = TestFaucet::start_with(&store, Arc::default(), stamps, limits);
    let address = |i: u8| {
        let lock = OutputLock {
            version: ltr_primitives::lock::VERSION_P2PQH,
            program: vec![i; 32],
        };
        Address::from_lock(&lock, NET).unwrap().to_string()
    };
    let (_, st) = api.get("/api/status");
    assert_eq!(
        (&st["pow_bits"], &st["pow_bits_base"], &st["pow_bits_max"]),
        (&json!(10), &json!(10), &json!(14))
    );
    assert_eq!(st["limits"]["per_ipv6_48"], 100);

    // A challenge taken while the faucet is quiet, kept for later.
    let early = address(9);
    let (kept, kept_nonce) = api.stamp(&early);
    // Two claims: a quarter of the budget.
    for i in 0..2 {
        let (status, c) = api.claim(&address(i));
        assert_eq!(status, 202, "{c}");
    }
    let (_, c) = api.get("/api/challenge");
    assert_eq!(c["bits"], 12, "2 bits more");
    let (_, st) = api.get("/api/status");
    assert_eq!(st["pow_bits"], 12);
    // The kept challenge asked for 10 bits: refused, with a reason the page acts on.
    let (status, e) = api.post(
        "/api/claim",
        &json!({ "address": early, "challenge": kept, "nonce": kept_nonce.to_string() }),
    );
    assert_eq!(
        (status, e["reason"].as_str()),
        (400, Some("stamp_raised")),
        "{e}"
    );
    // Solved at the difficulty in force, it is accepted (and the third claim is under half).
    let (status, c) = api.claim(&early);
    assert_eq!(status, 202, "{c}");
    let (_, c) = api.get("/api/challenge");
    assert_eq!(c["bits"], 12);
    let (status, c) = api.claim(&address(3));
    assert_eq!(status, 202, "{c}");
    let (_, c) = api.get("/api/challenge");
    assert_eq!(c["bits"], 14, "half of the budget");
}

#[test]
fn the_binary_refuses_main() {
    let tmp = tempfile::tempdir().unwrap();
    let pw = tmp.path().join("pw");
    std::fs::write(&pw, "x").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ltr-faucet"))
        .args(["--network", "main", "--datadir"])
        .arg(tmp.path())
        .arg("--wallet-password-file")
        .arg(&pw)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("never main"), "{err}");
    // Nothing was created.
    assert!(!tmp.path().join("main").exists());
}

/// A claim whose headers arrive at once and whose body never finishes: what a client holding
/// connections open sends.
fn slow_claim(addr: &str) -> TcpStream {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(
        b"POST /api/claim HTTP/1.1\r\nHost: faucet\r\nContent-Type: application/json\r\n\
          Content-Length: 100\r\n\r\n{",
    )
    .unwrap();
    s
}

#[test]
fn a_claim_body_that_arrives_too_slowly_is_cut_off() {
    // Finding M8: a client sending a claim's body a byte at a time held the connection for as
    // long as it kept sending (each byte restarted the idle clock). The body now has a deadline.
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let api = TestFaucet::start_configured(
        &store,
        Arc::default(),
        Stamps::new(10, 600).unwrap(),
        limits(),
        |f| f.body_deadline = Duration::from_secs(1),
    );
    let mut s = slow_claim(api.addr());
    let mut writer = s.try_clone().unwrap();
    let trickle = std::thread::spawn(move || {
        for _ in 0..90 {
            std::thread::sleep(Duration::from_millis(250));
            if writer.write_all(b" ").is_err() {
                return;
            }
        }
    });
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    let started = Instant::now();
    let mut answer = vec![0u8; 1024];
    let n = s.read(&mut answer).unwrap();
    let answer = String::from_utf8_lossy(&answer[..n]).into_owned();
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert!(answer.contains("\"reason\":\"timeout\""), "{answer}");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "answered at the deadline, not when the body ended: {:?}",
        started.elapsed()
    );
    drop(s);
    trickle.join().unwrap();
    assert_eq!(store.counts(ltr_faucet::now()).unwrap().unpaid, 0);
}

#[test]
fn one_visitor_holds_only_a_few_requests_open() {
    // Finding M8: slow requests from one visitor could hold every connection the faucet serves.
    // Each visitor now has a few open API requests at most; the rest are refused at once.
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let api = TestFaucet::start_configured(
        &store,
        Arc::default(),
        Stamps::new(10, 600).unwrap(),
        limits(),
        |f| {
            f.body_deadline = Duration::from_secs(60);
            f.max_open_per_visitor = 2;
        },
    );
    assert_eq!(api.get("/api/health").0, 200);
    let first = slow_claim(api.addr());
    let mut others = vec![slow_claim(api.addr())];
    let deadline = Instant::now() + Duration::from_secs(10);
    let (status, v) = loop {
        let (status, v) = api.get("/api/health");
        if status != 200 || Instant::now() > deadline {
            break (status, v);
        }
        std::thread::sleep(Duration::from_millis(50));
        // This question holds a place too while it is answered: a slow request that came in just
        // then was refused and holds nothing, so another one is sent.
        others.push(slow_claim(api.addr()));
    };
    assert_eq!((status, v["reason"].as_str()), (429, Some("rate")), "{v}");
    // One of them gives up: its slot is free again.
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, v) = api.get("/api/health");
        if status == 200 {
            break;
        }
        assert!(Instant::now() < deadline, "still refused: {v}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_frameworks_own_errors_reach_visitors_in_the_apis_words() {
    // Finding L26: answers the framework made itself (a path it cannot decode, a method a route
    // does not take, a body over the limit) carried its own wording to visitors.
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let api = TestFaucet::start(&store, Arc::default());
    let body_of = |answer: &str| -> Value {
        let (_, body) = answer.split_once("\r\n\r\n").unwrap();
        serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {answer}"))
    };
    let cases = [
        (
            "GET /api/claim/%FF%FE HTTP/1.1\r\nHost: faucet\r\nConnection: close\r\n\r\n".to_owned(),
            "400",
            "bad_request",
        ),
        (
            "PUT /api/status HTTP/1.1\r\nHost: faucet\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned(),
            "405",
            "method",
        ),
        (
            // Refused on its declared length, before any of it is sent.
            "POST /api/claim HTTP/1.1\r\nHost: faucet\r\nContent-Type: application/json\r\n\
             Content-Length: 10000\r\nConnection: close\r\n\r\n"
                .to_owned(),
            "413",
            "too_large",
        ),
    ];
    for (request, status, reason) in cases {
        let answer = api.raw(&request);
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}")),
            "{request}: {answer}"
        );
        let lower = answer.to_ascii_lowercase();
        assert!(lower.contains("content-type: application/json"), "{answer}");
        let v = body_of(&answer);
        assert_eq!(v["reason"], reason, "{answer}");
        for internal in [
            "utf-8",
            "utf8",
            "invalid url",
            "deserialize",
            "failed to",
            "extension",
        ] {
            assert!(
                !v["error"]
                    .as_str()
                    .unwrap()
                    .to_ascii_lowercase()
                    .contains(internal),
                "{answer}"
            );
        }
    }
}

#[test]
fn the_status_shows_the_share_caps_and_keeps_the_budget_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let limits = Limits {
        per_ip: 100,
        per_ip48: 100,
        share_v4_24: 10,
        share_v6_40: 10,
        share_v6_32: 25,
        ..limits()
    };
    let api = TestFaucet::start_with(
        &store,
        Arc::default(),
        Stamps::new(10, 600).unwrap(),
        limits,
    );
    let (status, st) = api.get("/api/status");
    assert_eq!(status, 200);
    let l = &st["limits"];
    // A budget of 100 coins and claims of 2: 5 claims per /24 and /40, 12 per /32.
    assert_eq!(
        (
            &l["per_ipv4_24_hour"],
            &l["per_ipv6_40_hour"],
            &l["per_ipv6_32_hour"]
        ),
        (&json!(5), &json!(5), &json!(12))
    );
    assert_eq!(l["hourly_budget_units"], json!(100 * COIN));
    assert_eq!(l["claimed_last_hour_units"], json!(0));
    // Every test visitor is 127.0.0.1: the sixth claim of the hour from its /24 is refused.
    for i in 0..5u8 {
        let (status, v) = api.claim(&share_address(i));
        assert_eq!(status, 202, "{v}");
    }
    let (status, v) = api.claim(&share_address(5));
    assert_eq!(
        (status, v["reason"].as_str()),
        (429, Some("limit_share")),
        "{v}"
    );
}

fn share_address(i: u8) -> String {
    let lock = OutputLock {
        version: ltr_primitives::lock::VERSION_P2PQH,
        program: vec![100 + i; 32],
    };
    Address::from_lock(&lock, NET).unwrap().to_string()
}

// Finding Fa-1: a claim refused by a limit used up one of the faucet's used-challenge slots, and
// only paid claims raised the difficulty, so one fast solver could keep everybody at "busy".

/// A faucet whose visitors name themselves (`X-Forwarded-For` from loopback, as from a proxy).
fn forwarded_faucet(store: &Arc<Store>, stamps: Stamps, limits: Limits) -> TestFaucet {
    TestFaucet::start_configured(store, Arc::default(), stamps, limits, |f| {
        f.client_ip = api::ClientIp {
            header: Some("x-forwarded-for".into()),
            trusted: vec![std::net::Ipv4Addr::LOCALHOST.into()],
        };
    })
}

impl TestFaucet {
    /// Claim for `address` as the visitor `ip`, with a freshly solved stamp.
    fn claim_as(&self, address: &str, ip: &str) -> (u16, Value) {
        let (challenge, nonce) = self.stamp(address);
        self.claim_stamped(address, ip, &challenge, nonce)
    }

    fn claim_stamped(&self, address: &str, ip: &str, challenge: &str, nonce: u64) -> (u16, Value) {
        let mut r = Self::agent()
            .post(&format!("{}/api/claim", self.base))
            .header("x-forwarded-for", ip)
            .send_json(
                json!({ "address": address, "challenge": challenge, "nonce": nonce.to_string() }),
            )
            .unwrap();
        let status = r.status().as_u16();
        (status, r.body_mut().read_json().unwrap())
    }
}

fn flood_address(i: u16) -> String {
    let mut program = vec![0x77; 32];
    program[..2].copy_from_slice(&i.to_le_bytes());
    let lock = OutputLock {
        version: ltr_primitives::lock::VERSION_P2PQH,
        program,
    };
    Address::from_lock(&lock, NET).unwrap().to_string()
}

#[test]
fn claims_refused_by_a_limit_leave_the_challenge_slots_to_other_networks() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let limits = Limits {
        per_ip: 1,
        ..limits()
    };
    // Room for 10 used challenges only.
    let stamps = Stamps::new(8, 600).unwrap().with_max_used(10);
    let api = forwarded_faucet(&store, stamps, limits);
    let (status, v) = api.claim_as(&flood_address(0), "10.0.0.1");
    assert_eq!(status, 202, "{v}");
    // 20 more from the same network, each with a solved stamp: its limit refuses them all.
    for i in 1..=20 {
        let (status, v) = api.claim_as(&flood_address(i), "10.0.0.1");
        assert_eq!(
            (status, v["reason"].as_str()),
            (429, Some("limit_network")),
            "claim {i}: {v}"
        );
    }
    // Another network is still served.
    let (status, v) = api.claim_as(&flood_address(100), "10.9.9.1");
    assert_eq!(status, 202, "{v}");
}

#[test]
fn a_flood_from_one_network_does_not_make_the_others_busy() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let limits = Limits {
        hourly_budget: 1_000 * COIN,
        ..limits()
    };
    // 30 used challenges in all, 5 per IPv4 /24 (IPv6 /48).
    let stamps = Stamps::new(8, 600)
        .unwrap()
        .with_max_used(30)
        .with_max_used_per_network(5);
    let api = forwarded_faucet(&store, stamps, limits);
    // One /24's addresses each claim once, within their limits, until its slots are taken.
    let mut accepted = 0;
    for i in 0..30u16 {
        let (status, v) = api.claim_as(&flood_address(i), &format!("10.0.0.{}", i + 1));
        match status {
            202 => accepted += 1,
            503 => assert_eq!(v["reason"], "busy", "{v}"),
            _ => panic!("claim {i}: {v}"),
        }
    }
    assert_eq!(accepted, 5, "the /24's share of the slots");
    // Other networks are served: IPv4 and IPv6.
    let (status, v) = api.claim_as(&flood_address(200), "10.1.0.1");
    assert_eq!(status, 202, "{v}");
    let (status, v) = api.claim_as(&flood_address(201), "2001:db8:1::1");
    assert_eq!(status, 202, "{v}");
}

#[test]
fn the_difficulty_rises_with_the_stamps_checked_not_only_the_claims_paid() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    // A budget of 8 claims an hour: two checked stamps are a quarter of it.
    let limits = Limits {
        hourly_budget: 16 * COIN,
        per_ip: 1,
        ..limits()
    };
    let stamps = Stamps::new(10, 600).unwrap().with_max_bits(14);
    let api = forwarded_faucet(&store, stamps, limits);
    let (status, v) = api.claim_as(&flood_address(0), "10.0.0.1");
    assert_eq!(status, 202, "{v}");
    let (_, c) = api.get("/api/challenge");
    assert_eq!(c["bits"], 10, "one claim: under a quarter");
    // A second solved stamp, refused by the network's limit, still counts.
    let (status, v) = api.claim_as(&flood_address(1), "10.0.0.1");
    assert_eq!(status, 429, "{v}");
    let (_, c) = api.get("/api/challenge");
    assert_eq!(c["bits"], 12, "two stamps checked: a quarter");
    // The same stamp offered again is not counted twice.
    let (challenge, nonce) = api.stamp(&flood_address(2));
    for _ in 0..3 {
        let (status, v) = api.claim_stamped(&flood_address(2), "10.0.0.1", &challenge, nonce);
        assert_eq!(status, 429, "{v}");
    }
    let (_, st) = api.get("/api/status");
    assert_eq!(st["pow_bits"], 12, "three stamps: still under half");
}

#[test]
fn the_same_stamp_sent_twice_at_once_is_paid_once() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("faucet.redb")).unwrap());
    let limits = Limits {
        per_address: 100,
        per_ip: 1_000,
        per_ip48: 1_000,
        hourly_budget: 1_000 * COIN,
        ..limits()
    };
    let api = Arc::new(forwarded_faucet(
        &store,
        Stamps::new(8, 600).unwrap(),
        limits,
    ));
    for round in 0..20u16 {
        let address = flood_address(round);
        let (challenge, nonce) = api.stamp(&address);
        let start = Arc::new(std::sync::Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|n| {
                let (api, start) = (Arc::clone(&api), Arc::clone(&start));
                let (address, challenge) = (address.clone(), challenge.clone());
                std::thread::spawn(move || {
                    start.wait();
                    api.claim_stamped(
                        &address,
                        &format!("10.0.{round}.{}", n + 1),
                        &challenge,
                        nonce,
                    )
                })
            })
            .collect();
        let replies: Vec<(u16, Value)> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        let paid = replies.iter().filter(|(s, _)| *s == 202).count();
        assert_eq!(paid, 1, "round {round}: {replies:?}");
        let other = replies.iter().find(|(s, _)| *s != 202).unwrap();
        assert_eq!(
            (other.0, other.1["reason"].as_str()),
            (400, Some("stamp_reused")),
            "round {round}"
        );
    }
    assert_eq!(store.counts(ltr_faucet::now()).unwrap().unpaid, 20);
}
