//! A shared 2-of-3 wallet end to end on regtest ([WAL-7], docs/WALLET.md, "Shared wallets"):
//! three ltr-walletd processes, each driven only through a browser session (`/api/session`,
//! `/api/rpc`) and its rules, make their keys, compare one fingerprint, receive a mined payment,
//! and pay from it with two signatures passed between them; and the refusals a page meets.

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
use ltr_primitives::{Address, MultisigPolicy, Network, OutputLock, TxOut, Witness};
use ltr_rpc::client::Client;
use ltr_wallet::{Mnemonic, OutputRole, Pslt};
use serde_json::{Value, json};

const NET: Network = Network::Regtest;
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
    _rt: tokio::runtime::Runtime,
}

impl TestNode {
    fn start(datadir: &Path) -> Self {
        let node = Arc::new(Node::open(NodeConfig::new(datadir.to_owned(), NET)).unwrap());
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
            _rt: rt,
        }
    }

    fn mine(&self, n: u32, to: &str) {
        let lock = Address::parse_for(to, NET).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }

    /// A block that pays nobody in the test: a chain of the genesis block alone has no tip a first
    /// scan could end at.
    fn mine_elsewhere(&self) {
        let key = ltr_consensus::testkit::TestKey::new(51).pk;
        let lock = OutputLock::p2pqh(&key);
        self.node.generate(1, &lock, 10_000_000).unwrap();
    }

    fn height(&self) -> u32 {
        self.node.state().chain.height()
    }
}

/// ltr-walletd as a process, and one browser session signed in to it.
struct Device {
    port: u16,
    child: Child,
    log: PathBuf,
    cookie: String,
    csrf: String,
}

impl Device {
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
        // The sign-in link's one-time token, as `ltr-wallet-cli weburl` asks for it.
        let client = Client::with_cookie(
            &format!("http://127.0.0.1:{port}/"),
            &dir.join(".cookie"),
            Duration::from_secs(30),
        );
        let start = Instant::now();
        let token = loop {
            if let Ok(v) = client.request("websignin", &json!([])) {
                break v["token"].as_str().unwrap().to_owned();
            }
            assert!(start.elapsed() < WAIT, "ltr-walletd did not start");
            std::thread::sleep(Duration::from_millis(100));
        };
        let origin = format!("http://127.0.0.1:{port}");
        let (st, head, body) = http(
            port,
            "/api/session",
            &[("Origin", &origin), ("Content-Type", "application/json")],
            &json!({ "token": token }).to_string(),
        );
        assert_eq!(st, 200, "{body}");
        let name = format!("ltr_wallet_session_{port}=");
        let sid = head.split(&name).nth(1).unwrap().split(';').next().unwrap();
        let session: Value = serde_json::from_str(&body).unwrap();
        Self {
            port,
            child,
            log,
            cookie: format!("{name}{sid}"),
            csrf: session["csrf"].as_str().unwrap().to_owned(),
        }
    }

    /// One call through the browser's endpoint: the whole JSON-RPC answer.
    fn web(&self, method: &str, params: &Value) -> Value {
        let origin = format!("http://127.0.0.1:{}", self.port);
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let (st, _, out) = http(
            self.port,
            "/api/rpc",
            &[
                ("Origin", &origin),
                ("Content-Type", "application/json"),
                ("Cookie", &self.cookie),
                ("X-CSRF-Token", &self.csrf),
                // As the page sends it: a call of key bundles may be larger than 1 MiB.
                ("X-Ltr-Method", method),
            ],
            &body.to_string(),
        );
        assert_eq!(st, 200, "{method}: {out}");
        serde_json::from_str(&out).unwrap()
    }

    /// A call that must succeed: its result.
    fn ok(&self, method: &str, params: &Value) -> Value {
        let v = self.web(method, params);
        assert!(
            v["error"].is_null(),
            "{method}: {v}\nlog:\n{}",
            std::fs::read_to_string(&self.log).unwrap_or_default()
        );
        v["result"].clone()
    }

    /// A call that must be refused: its reason.
    fn refused(&self, method: &str, params: &Value) -> Value {
        let v = self.web(method, params);
        assert!(v["error"].is_object(), "{method} was not refused: {v}");
        v["error"]["data"]["reason"].clone()
    }

    /// Wait for the wallet to be at `height` with its scan ended, from when it hands out addresses.
    fn wait_synced(&self, height: u32) {
        let start = Instant::now();
        loop {
            let info = self.ok("getwalletinfo", &json!([]));
            if info["synced_height"] == json!(height)
                && info["rescanning"] == json!(false)
                && info["restore_scanning"] == json!(false)
            {
                return;
            }
            assert!(start.elapsed() < WAIT, "sync to {height}: {info}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One HTTP/1.1 POST over a fresh connection: `(status, headers lower-cased, body)`.
fn http(port: u16, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, String) {
    use std::fmt::Write as _;
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_ascii_lowercase(), body.to_owned())
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn a_shared_wallet_made_and_spent_from_three_browser_sessions() {
    // covers: [WAL-7], [WAL-4]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let devices: Vec<Device> = ["a", "b", "c"]
        .iter()
        .map(|n| Device::start(&node, &tmp.path().join(n)))
        .collect();
    let (a, b, c) = (&devices[0], &devices[1], &devices[2]);

    // (a) Each device makes its own keys and hands out its bundle.
    let (words, bundles): (Vec<String>, Vec<Value>) = devices
        .iter()
        .map(|d| {
            let made = d.ok(
                "createmultisigkeys",
                &json!({ "password": PW, "count": 30 }),
            );
            let words = made["mnemonic"].as_str().unwrap().to_owned();
            assert_eq!(words.split(' ').count(), 24);
            (words, made["bundle"].clone())
        })
        .unzip();
    let cosigners = json!(bundles);
    // Every device, from the same bundles in the same order, shows the same fingerprint before
    // anything is written, and its own place in the setup.
    let previews: Vec<Value> = devices
        .iter()
        .map(|d| {
            d.ok(
                "createmultisig",
                &json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true,
                         "password": PW, "dry_run": true }),
            )
        })
        .collect();
    let fingerprint = previews[0]["setup_id"].clone();
    for (slot, p) in previews.iter().enumerate() {
        assert_eq!(p["setup_id"], fingerprint, "{p}");
        assert_eq!(p["own_slot"], json!(slot));
        assert_eq!(p["first_address"], previews[0]["first_address"]);
    }
    // Another bundle in B's place: the fingerprint differs from the one A and B read out, and with
    // theirs given, the setup is refused.
    let stranger = {
        let seed = Mnemonic::from_entropy(&[99; 32]).to_seed("");
        ltr_wallet::watch_bundle_json(NET, &ltr_wallet::multisig::multisig_keys(&seed, NET, 0, 30))
    };
    let replaced = json!([bundles[0], stranger, bundles[2]]);
    let p = c.ok(
        "createmultisig",
        &json!({ "threshold": 2, "cosigners": replaced, "own_keys": true,
                 "password": PW, "dry_run": true }),
    );
    assert_ne!(p["setup_id"], fingerprint);
    assert_eq!(
        c.refused(
            "createmultisig",
            &json!({ "threshold": 2, "cosigners": replaced, "own_keys": true,
                     "password": PW, "setup_id": fingerprint }),
        ),
        json!("setup_id_mismatch")
    );
    // The fingerprint is compared whole: its first 16 digits are not enough.
    let first_16 = &fingerprint.as_str().unwrap()[..16];
    assert_eq!(
        c.refused(
            "createmultisig",
            &json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true,
                     "password": PW, "setup_id": first_16 }),
        ),
        json!("setup_id_length")
    );
    // Never a coordinator from a page.
    assert_eq!(
        c.refused(
            "createmultisig",
            &json!({ "threshold": 2, "cosigners": cosigners }),
        ),
        json!("cosigner_keys_needed")
    );
    for d in &devices {
        let made = d.ok(
            "createmultisig",
            &json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true,
                     "password": PW, "setup_id": fingerprint }),
        );
        assert_eq!(made["setup_id"], fingerprint);
        let info = d.ok("getwalletinfo", &json!([]));
        assert_eq!(info["multisig"]["setup_id"], fingerprint);
        assert_eq!(info["multisig"]["keys"]["receive"], json!(30));
    }
    // The setup backup names the same fingerprint.
    let backup = b.ok("exportmultisigsetup", &json!([]));
    assert_eq!(backup["setup_id"], fingerprint);

    // (b) Receive: no address before the first scan, which ends at the chain's first block; then every
    // device hands out the same one, and a mined payment arrives.
    for d in &devices {
        let info = d.ok("getwalletinfo", &json!([]));
        assert_eq!(info["rescanning"], json!(true), "{info}");
        let reason = d.refused("getreceiveaddress", &json!([]));
        assert_eq!(reason, json!("wallet_not_synced"));
    }
    let reason = a.refused("getnewaddress", &json!([]));
    assert_eq!(reason, json!("wallet_not_synced"));
    node.mine_elsewhere();
    for d in &devices {
        d.wait_synced(1);
    }
    let addr = a.ok("getreceiveaddress", &json!([]));
    assert_eq!(addr, previews[0]["first_address"]);
    for d in [b, c] {
        assert_eq!(d.ok("getreceiveaddress", &json!([])), addr);
    }
    node.mine(101, addr.as_str().unwrap());
    for d in &devices {
        d.wait_synced(102);
    }
    let before = a.ok("getbalances", &json!([]))["total_units"]
        .as_u64()
        .unwrap();
    assert!(before > 0);

    // (c) Pay: A builds the payment and signs its part.
    let dest = Address::from_lock(
        &OutputLock::p2pqh(&ltr_consensus::testkit::TestKey::new(50).pk),
        NET,
    )
    .unwrap()
    .to_string();
    let unsigned = a.ok("createpslt", &json!([{ dest.as_str(): "3" }, 2]))["pslt"].clone();
    let shown = a.ok("decodepslt", &json!([unsigned]));
    let inputs = shown["inputs"].as_array().unwrap().len();
    assert_eq!(shown["signatures_missing"], json!(2 * inputs), "{shown}");
    for i in shown["inputs"].as_array().unwrap() {
        assert_eq!(i["multisig"]["threshold"], json!(2), "{shown}");
        assert_eq!(i["multisig"]["cosigners"], json!(3));
        assert_eq!(i["multisig"]["signed_by"], json!([]));
        assert_eq!(i["signatures_needed"], json!(2));
    }
    // One signature is not enough: signing needs this session's own unlock first.
    assert_eq!(
        a.refused("signpslt", &json!([unsigned])),
        json!("wallet_locked")
    );
    a.ok("unlock", &json!([PW, 60]));
    let half = a.ok("signpslt", &json!([unsigned]));
    assert_eq!(half["signed"], json!(inputs));
    assert_eq!(half["complete"], json!(false));
    let half = half["pslt"].clone();
    assert_eq!(
        a.refused("finalizepslt", &json!([half])),
        json!("invalid_pslt"),
        "one signature of two"
    );

    // B opens it: the service's own reading of what it pays, and who has signed.
    let seen = b.ok("decodepslt", &json!([half]));
    assert_eq!(seen["signatures_missing"], json!(inputs), "{seen}");
    for i in seen["inputs"].as_array().unwrap() {
        assert_eq!(i["multisig"]["signed_by"], json!([0]), "{seen}");
        assert_eq!(i["signatures"], json!(1));
    }
    assert_eq!(seen["refusal"], Value::Null, "{seen}");
    let outputs = seen["outputs"].as_array().unwrap();
    let paid: Vec<&Value> = outputs.iter().filter(|o| o["mine"].is_null()).collect();
    assert_eq!(paid.len(), 1, "{seen}");
    assert_eq!(paid[0]["address"], json!(dest));
    assert_eq!(paid[0]["amount_units"], json!(300_000_000u64));
    assert!(
        outputs.iter().any(|o| o["mine"] == json!("change")),
        "the change is the shared wallet's own: {seen}"
    );
    assert_eq!(seen["sent_units"], json!(300_000_000u64));

    // A "signature" in another cosigner's place counts only if it verifies there: A's own copied
    // into B's place, and a blob of the right size in C's, leave one signature of two, and the
    // payment cannot be sent.
    let mut padded = Pslt::from_base64(half.as_str().unwrap()).unwrap();
    for input in &mut padded.tx.inputs {
        let mut items = input.witness.0.clone();
        assert_eq!(items.len(), 4, "[policy, s_1, s_2, s_3]");
        items[2] = items[1].clone();
        items[3] = vec![7; items[1].len()];
        input.witness = Witness(items);
    }
    let padded = padded.to_base64();
    let seen_padded = b.ok("decodepslt", &json!([padded]));
    assert_eq!(
        seen_padded["signatures_missing"],
        json!(inputs),
        "{seen_padded}"
    );
    assert_eq!(seen_padded["complete"], json!(false), "{seen_padded}");
    for i in seen_padded["inputs"].as_array().unwrap() {
        assert_eq!(i["multisig"]["signed_by"], json!([0]), "{seen_padded}");
        assert_eq!(i["signatures"], json!(1));
        assert_eq!(i["signed"], json!(false), "{seen_padded}");
    }
    assert_eq!(
        b.refused("finalizepslt", &json!([padded])),
        json!("invalid_pslt"),
        "one valid signature and two that do not verify"
    );

    // A PSLT whose change goes elsewhere (still labelled change) shows that output as paying out,
    // and is not signed.
    let mut forged = Pslt::from_base64(unsigned.as_str().unwrap()).unwrap();
    let change = forged
        .roles
        .iter()
        .position(|r| *r == OutputRole::Change)
        .unwrap();
    let thief = MultisigPolicy::new(
        2,
        vec![
            ltr_consensus::testkit::TestKey::new(51).pk,
            ltr_consensus::testkit::TestKey::new(52).pk,
        ],
    )
    .unwrap();
    forged.tx.outputs[change] = TxOut {
        value: forged.tx.outputs[change].value,
        lock: OutputLock::p2pqms(&thief),
    };
    let forged = forged.to_base64();
    let seen_forged = b.ok("decodepslt", &json!([forged]));
    assert_eq!(seen_forged["outputs"][change]["mine"], Value::Null);
    assert_eq!(seen_forged["refusal"]["reason"], json!("false_change"));
    assert_eq!(seen_forged["refusal"]["output"], json!(change));
    assert!(seen_forged["sent_units"].as_u64().unwrap() > 300_000_000);

    // B signs the second signature only with its own unlock; the payment is sent.
    b.ok("unlock", &json!([PW, 60]));
    assert_eq!(
        b.refused("signpslt", &json!([forged])),
        json!("invalid_pslt")
    );
    let full = b.ok("signpslt", &json!([half]));
    assert_eq!(full["complete"], json!(true));
    // Signed separately, C's copy merges with A's into a complete one too.
    c.ok("unlock", &json!([PW, 60]));
    let c_half = c.ok("signpslt", &json!([unsigned]))["pslt"].clone();
    let merged = c.ok("combinepslt", &json!([[half, c_half]]));
    assert_eq!(merged["complete"], json!(true));
    let merged_seen = c.ok("decodepslt", &json!([merged["pslt"]]));
    for i in merged_seen["inputs"].as_array().unwrap() {
        assert_eq!(i["multisig"]["signed_by"], json!([0, 2]), "{merged_seen}");
    }
    assert_eq!(merged_seen["signatures_missing"], json!(0));
    // A blob in B's place keeps out no valid signature: merged with C's copy, or with B's
    // own, the two that verify are the ones kept, and the payment can be sent.
    let mut junk_b = Pslt::from_base64(half.as_str().unwrap()).unwrap();
    for input in &mut junk_b.tx.inputs {
        let len = input.witness.0[1].len();
        input.witness.0[2] = vec![7; len];
    }
    let junk_b = junk_b.to_base64();
    for other in [c_half.clone(), full["pslt"].clone()] {
        let merged = c.ok("combinepslt", &json!([[junk_b, other]]));
        assert_eq!(merged["complete"], json!(true), "{merged}");
        let ready = c.ok("finalizepslt", &json!([merged["pslt"], false]));
        assert_eq!(ready["broadcast"], json!(false), "{ready}");
    }
    let sent = b.ok("finalizepslt", &json!([full["pslt"]]));
    assert_eq!(sent["broadcast"], json!(true));
    let txid = sent["txid"].clone();
    node.mine(1, &dest);
    let tip = node.height();
    for d in &devices {
        d.wait_synced(tip);
    }
    let tx = a.ok("gettransaction", &json!([txid]));
    assert_eq!(tx["status"], json!("confirmed"), "{tx}");
    let after = a.ok("getbalances", &json!([]))["total_units"]
        .as_u64()
        .unwrap();
    let fee = shown["fee_units"].as_u64().unwrap();
    assert_eq!(
        after,
        before - 300_000_000 - fee,
        "only the payment and its fee left"
    );

    // (d) The window: a session without its own unlock cannot extend it.
    a.ok("lock", &json!([]));
    let later = json!([bundles[0], bundles[1], bundles[2]]);
    assert_eq!(
        a.refused(
            "importmultisigkeys",
            &json!({ "cosigners": later, "dry_run": true })
        ),
        json!("wallet_locked")
    );
    let info = a.ok("getwalletinfo", &json!([]));
    assert!(info["multisig"]["keys_left"]["receive"].as_u64().unwrap() < 30);

    // (e) C's device is lost. Its words and the setup file bring its wallet back: from the page,
    // and from the command line; both scan, find every coin, and hand out no address already used.
    let page = Device::start(&node, &tmp.path().join("restored"));
    let restore = |dry: bool| {
        json!({ "threshold": backup["threshold"], "cosigners": backup["cosigners"],
                "mnemonic": words[2], "password": PW, "setup_id": backup["setup_id"],
                "dry_run": dry })
    };
    assert_eq!(
        page.ok("createmultisig", &restore(true))["own_slot"],
        json!(2)
    );
    let made = page.ok("createmultisig", &restore(false));
    assert_eq!(made["restored"], json!(true), "{made}");

    let dir = tmp.path().join("restored-cli");
    let file = tmp.path().join("setup.json");
    std::fs::write(&file, backup.to_string()).unwrap();
    let said = restore_with_cli(&dir, &file, &words[2]);
    assert!(said.contains(fingerprint.as_str().unwrap()), "{said}");
    assert!(said.contains("cosigner 3 of a 2-of-3"), "{said}");
    let cli = Device::start(&node, &dir);

    for d in [&page, &cli] {
        d.wait_synced(tip);
        let info = d.ok("getwalletinfo", &json!([]));
        assert_eq!(info["multisig"]["setup_id"], fingerprint);
        assert_eq!(info["multisig"]["setup_saved"], json!(true));
        assert_eq!(info["restore_scanning"], json!(false), "{info}");
        let total = d.ok("getbalances", &json!([]))["total_units"].clone();
        assert_eq!(total, json!(after));
        let next = d.ok("getnewaddress", &json!([]));
        assert_ne!(next, addr, "the paid address is not handed out again");
        d.ok("unlock", &json!([PW, 60]));
        let unsigned = d.ok("createpslt", &json!([{ dest.as_str(): "1" }, 2]));
        let signed = d.ok("signpslt", &json!([unsigned["pslt"]]));
        assert!(signed["signed"].as_u64().unwrap() > 0, "{signed}");
    }
}

/// One device hands out many addresses that nobody pays, and then the last one is paid: the other
/// device sees the coin too, and can sign for it.
#[test]
fn a_coin_on_an_address_far_ahead_is_seen_and_signed_by_the_other_device() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    node.mine_elsewhere();
    let a = Device::start(&node, &tmp.path().join("a"));
    let b = Device::start(&node, &tmp.path().join("b"));
    let made = json!({ "password": PW, "count": 200 });
    let files = [&a, &b].map(|d| d.ok("createmultisigkeys", &made)["bundle"].clone());
    let ask = |dry: bool, id: &Value| {
        json!({ "threshold": 2, "cosigners": files, "own_keys": true, "password": PW,
                "by_key_id": true, "dry_run": dry, "setup_id": id })
    };
    let id = a.ok("createmultisig", &ask(true, &Value::Null))["setup_id"].clone();
    for d in [&a, &b] {
        d.ok("createmultisig", &ask(false, &id));
        d.ok("unlock", &json!([PW, 300]));
        d.wait_synced(1);
    }
    let first = b.ok("getreceiveaddress", &json!([]));
    node.mine(101, first.as_str().unwrap());
    for d in [&a, &b] {
        d.wait_synced(102);
    }
    let mut far = Value::Null;
    for _ in 0..150 {
        far = b.ok("getnewaddress", &json!([]));
    }
    let outside = Address::from_lock(
        &OutputLock::p2pqh(&ltr_consensus::testkit::TestKey::new(50).pk),
        NET,
    )
    .unwrap()
    .to_string();
    let pay = |to: &str, amount: &str| {
        let made = b.ok("createpslt", &json!([{ to: amount }, 2]));
        let one = b.ok("signpslt", &json!([made["pslt"]]));
        a.ok("signpslt", &json!([one["pslt"]]))
    };
    let done = pay(far.as_str().unwrap(), "1");
    b.ok("finalizepslt", &json!([done["pslt"]]));
    node.mine(1, first.as_str().unwrap());
    for d in [&a, &b] {
        d.wait_synced(103);
    }
    let total = |d: &Device| d.ok("getbalances", &json!([]))["total_units"].clone();
    assert_eq!(total(&a), total(&b), "both devices count the same coins");
    // Every mature coin, the one far ahead among them.
    let all = pay(&outside, "149.9");
    assert_eq!(all["complete"], json!(true), "{}", all["signed"]);
}

/// A shared wallet made from a wrong setup is taken away from the browser and the right one made from
/// the same keys; one that was paid stays, and so does one whose node does not answer.
#[test]
fn a_shared_wallet_made_from_a_wrong_setup_is_taken_away_and_made_again() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let elsewhere = Address::from_lock(
        &OutputLock::p2pqh(&ltr_consensus::testkit::TestKey::new(51).pk),
        NET,
    )
    .unwrap()
    .to_string();
    node.mine(3, &elsewhere);
    let devices = ["a", "b", "c"].map(|name| Device::start(&node, &tmp.path().join(name)));
    let made = json!({ "password": PW, "count": 25 });
    let files = [0, 1, 2].map(|i: usize| devices[i].ok("createmultisigkeys", &made));
    let [a, b, c] = &devices;
    let ask = |with: [usize; 2], dry: bool, id: &Value| {
        json!({ "threshold": 2, "cosigners": with.map(|i| files[i]["bundle"].clone()),
                "own_keys": true, "password": PW, "by_key_id": true, "dry_run": dry,
                "setup_id": id })
    };
    let create = |d: &Device, with: [usize; 2]| {
        let id = d.ok("createmultisig", &ask(with, true, &Value::Null))["setup_id"].clone();
        d.ok("createmultisig", &ask(with, false, &id));
        d.wait_synced(3);
        id
    };
    // The third device's file in place of the second's.
    let wrong = create(a, [0, 2]);
    let discard = |d: &Device, password: &str, id: &Value| {
        d.web("discardmultisigwallet", &json!([password, id]))
    };
    let reason = |v: &Value| v["error"]["data"]["reason"].clone();
    let other = json!("0".repeat(40));
    let short = json!(wrong.as_str().unwrap()[..16]);
    assert_eq!(reason(&discard(a, PW, &other)), json!("setup_id_mismatch"));
    assert_eq!(reason(&discard(a, PW, &short)), json!("setup_id_length"));
    let r = discard(a, "another password", &wrong);
    assert_eq!(reason(&r), json!("wrong_password"), "{r}");
    assert_eq!(a.ok("getwalletinfo", &json!([]))["loaded"], json!(true));

    let kept = discard(a, PW, &wrong);
    let kept = kept["result"]["kept_as"].as_str().unwrap().to_owned();
    let dir = tmp.path().join("a");
    assert!(dir.join(&kept).exists() && dir.join(&kept).with_extension("ltw").exists());
    let info = a.ok("getwalletinfo", &json!([]));
    assert_eq!(info["loaded"], json!(false), "{info}");
    assert_eq!(info["multisig_keys_pending"], json!(true));
    assert_eq!(info["multisig_keys_count"], json!(25));
    assert_eq!(info["multisig_keys_unchecked"], json!(true));
    assert_eq!(info["wallet_dir"], json!(dir.to_str().unwrap()));
    let again = a.ok("exportmultisigkeys", &json!({ "password": PW }));
    assert_eq!(again["key_id"], files[0]["key_id"]);
    assert_eq!(
        a.refused("discardmultisigwallet", &json!([PW, wrong])),
        json!("no_wallet")
    );

    let right = create(a, [0, 1]);
    assert_ne!(right, wrong);
    assert_eq!(create(b, [0, 1]), right);
    let paid = b.ok("getreceiveaddress", &json!([]));
    node.mine(1, paid.as_str().unwrap());
    for d in [a, b] {
        d.wait_synced(4);
        assert_eq!(reason(&discard(d, PW, &right)), json!("wallet_has_history"));
        assert_eq!(d.ok("getwalletinfo", &json!([]))["txcount"], json!(1));
    }

    // The third device's wallet, unused: not while its node does not answer.
    let id = c.ok("createmultisig", &ask([1, 2], true, &Value::Null))["setup_id"].clone();
    c.ok("createmultisig", &ask([1, 2], false, &id));
    c.wait_synced(4);
    drop(node);
    let start = Instant::now();
    while c.ok("getwalletinfo", &json!([]))["sync_error"].is_null() {
        assert!(start.elapsed() < WAIT, "the node is gone");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(reason(&discard(c, PW, &id)), json!("wallet_not_synced"));
    assert_eq!(c.ok("getwalletinfo", &json!([]))["loaded"], json!(true));
}

/// `ltr-wallet-cli create-multisig --setup <file>` with `words` on standard input: what it says.
fn restore_with_cli(dir: &Path, file: &Path, words: &str) -> String {
    use std::io::Write as _;
    let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"))
        .args(["--network", "regtest", "--walletdir"])
        .arg(dir)
        .args(["create-multisig", "--setup"])
        .arg(file)
        .env("LTR_WALLET_PASSWORD", PW)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(words.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{said}");
    said
}
