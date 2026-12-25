//! ltr-walletd and ltr-wallet-cli as real processes, following a node served over HTTP by the
//! real RPC router: send and receive, a 3-block reorg, restore from the mnemonic, a watch-only
//! wallet with an offline (CLI) signer, and a kill -9 restart.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Network};
use ltr_rpc::client::{Client, ClientError};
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

/// A node in this process, served over HTTP with the real router and cookie.
struct TestNode {
    node: Arc<Node>,
    datadir: PathBuf,
    url: String,
    net: Network,
    _rt: tokio::runtime::Runtime,
}

impl TestNode {
    fn start(datadir: &Path) -> Self {
        Self::start_on(datadir, NET)
    }

    /// A node of `net` (devnet: for what it refuses; nothing is mined there).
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
        let lock = Address::parse_for(to, NET).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }

    fn height(&self) -> u32 {
        self.node.state().chain.height()
    }
}

struct Walletd {
    dir: PathBuf,
    port: u16,
    args: Vec<String>,
    child: Option<Child>,
    log: PathBuf,
}

impl Walletd {
    fn start(node: &TestNode, dir: &Path) -> Self {
        Self::start_with(node, dir, &[])
    }

    fn start_with(node: &TestNode, dir: &Path, extra: &[String]) -> Self {
        Self::start_via(node, &node.url, dir, extra)
    }

    /// As [`Walletd::start_with`], reaching the node at `url` (a proxy in front of it).
    fn start_via(node: &TestNode, url: &str, dir: &Path, extra: &[String]) -> Self {
        let port = free_port();
        let mut args: Vec<String> = vec![
            "--network".into(),
            node.net.name().into(),
            "--datadir".into(),
            node.datadir.display().to_string(),
            "--walletdir".into(),
            dir.display().to_string(),
            "--rpcport".into(),
            port.to_string(),
            "--node-url".into(),
            url.to_owned(),
        ];
        if !extra.iter().any(|a| a == "--poll-ms") {
            args.extend(["--poll-ms".into(), "100".into()]);
        }
        args.extend_from_slice(extra);
        std::fs::create_dir_all(dir).unwrap();
        let mut w = Self {
            dir: dir.to_owned(),
            port,
            args,
            child: None,
            log: dir.with_extension("log"),
        };
        w.spawn();
        w
    }

    fn spawn(&mut self) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .unwrap();
        self.child = Some(
            Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
                .args(&self.args)
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while self.call("getwalletinfo", &json!([])).is_err() {
            assert!(
                start.elapsed() < WAIT,
                "ltr-walletd did not start:\n{}",
                self.log_text()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn call(&self, method: &str, params: &Value) -> Result<Value, ClientError> {
        let client = Client::with_cookie(
            &format!("http://127.0.0.1:{}/", self.port),
            &self.dir.join(".cookie"),
            Duration::from_secs(120),
        );
        client.request(method, params)
    }

    fn ok(&self, method: &str, params: &Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}\nlog:\n{}", self.log_text()))
    }

    /// Wait until `f(getwalletinfo)` holds.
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

    /// Wait until the wallet is at `height` and, if it was restored or rescanned, its scan is done.
    fn wait_synced(&self, height: u32) -> Value {
        self.wait_for(&format!("sync to {height}"), |i| {
            i["synced_height"] == json!(height)
                && i["restore_scanning"] != json!(true)
                && i["rescanning"] != json!(true)
        })
    }

    fn balances(&self) -> Value {
        self.ok("getbalances", &json!([]))
    }

    fn info(&self) -> Value {
        self.ok("getwalletinfo", &json!([]))
    }

    fn kill9(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }

    fn stop(&mut self) {
        self.ok("stop", &json!([]));
        if let Some(mut c) = self.child.take() {
            let start = Instant::now();
            loop {
                if let Some(status) = c.try_wait().unwrap() {
                    assert!(
                        status.success(),
                        "ltr-walletd exited with {status}:\n{}",
                        self.log_text()
                    );
                    break;
                }
                assert!(start.elapsed() < WAIT, "ltr-walletd did not stop");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        assert!(
            !self.dir.join(".cookie").exists(),
            "the cookie is removed on shutdown"
        );
    }
}

impl Drop for Walletd {
    fn drop(&mut self) {
        self.kill9();
    }
}

fn cli(args: &[&str], stdin: Option<&str>) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"))
        .args(["--network", "regtest"])
        .args(args)
        .env("LTR_WALLET_PASSWORD", PW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        if let Some(s) = stdin {
            input.write_all(s.as_bytes()).unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "ltr-wallet-cli {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn units(v: &Value, key: &str) -> u64 {
    v[format!("{key}_units")]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} in {v}"))
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn walletd_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));

    // A: a new wallet that mines.
    let mut a = Walletd::start(&node, &tmp.path().join("a"));
    let created = a.ok("createwallet", &json!({ "password": PW }));
    let mnemonic = created["mnemonic"].as_str().unwrap().to_owned();
    assert_eq!(mnemonic.split(' ').count(), 24);
    assert!(matches!(
        a.call("createwallet", &json!({ "password": PW })),
        Err(ClientError::Rpc { code: -4, .. })
    ));
    let a_addr = a
        .ok("getnewaddress", &json!(["mining"]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &a_addr);
    a.wait_synced(101);
    let bal = a.balances();
    assert_eq!(units(&bal, "confirmed"), 100 * 100_000_000, "{bal}");
    assert_eq!(units(&bal, "immature"), 99 * 50 * 100_000_000, "{bal}");
    assert_eq!(a.ok("listlabels", &json!([]))[&a_addr], json!("mining"));

    // B: receives.
    let b = Walletd::start(&node, &tmp.path().join("b"));
    b.ok("createwallet", &json!([PW]));
    let b_addr = b
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();

    // Sending needs the wallet unlocked; a wrong password is refused.
    let send = json!([b_addr, "12.5", 2]);
    assert!(matches!(
        a.call("send", &send),
        Err(ClientError::Rpc { code: -13, .. })
    ));
    assert!(matches!(
        a.call("unlock", &json!(["wrong", 60])),
        Err(ClientError::Rpc { code: -14, .. })
    ));
    a.ok("unlock", &json!([PW, 60]));
    let sent = a.ok("send", &send);
    let txid = sent["txid"].as_str().unwrap().to_owned();
    assert!(
        units(&sent, "fee") >= sent["vsize"].as_u64().unwrap() * 2,
        "{sent}"
    );
    b.wait_for("the payment in the mempool", |i| {
        units(&i["balances"], "unconfirmed") == 1_250_000_000
    });

    // R-10: the payment is stuck, so bump it: first to 6 units/vB, then by the default step
    // (at least a quarter more). Each replacement pays B the same and drops the one before.
    assert!(matches!(
        a.call("bumpfee", &json!([txid, 2])),
        Err(ClientError::Rpc { code: -8, .. })
    ));
    let mut txid = txid;
    let mut rate: u64 = 2;
    for given in [json!(6), Value::Null] {
        let params = if given.is_null() {
            json!([txid])
        } else {
            json!([txid, given])
        };
        let bumped = a.ok("bumpfee", &params);
        assert_eq!(bumped["replaces"], json!(txid), "{bumped}");
        let new_rate = bumped["fee_rate"].as_u64().unwrap();
        assert!(new_rate >= rate + rate.div_ceil(4).max(1), "{bumped}");
        assert!(units(&bumped, "fee") >= bumped["vsize"].as_u64().unwrap() * new_rate);
        a.wait_for("the old payment to drop", |_| {
            a.ok("gettransaction", &json!([txid]))["status"] == json!("dropped")
        });
        txid = bumped["txid"].as_str().unwrap().to_owned();
        rate = new_rate;
    }
    b.wait_for("the replacement in the mempool", |i| {
        units(&i["balances"], "unconfirmed") == 1_250_000_000
    });
    // The fee cap holds for bumps: exactly at 100 units/vB builds, one over (or a mistyped 900
    // for 90) is refused (-50) unless raised or lifted for this bump; nothing is sent.
    let at_cap = a.ok("createbumppslt", &json!([txid, 100]));
    assert!(units(&at_cap, "fee") > 0);
    for refused_rate in [101, 900] {
        assert!(
            matches!(
                a.call("createbumppslt", &json!([txid, refused_rate])),
                Err(ClientError::Rpc { code: -50, .. })
            ),
            "{refused_rate}"
        );
    }
    a.ok("unlock", &json!([PW, 60]));
    assert!(matches!(
        a.call("bumpfee", &json!([txid, 900])),
        Err(ClientError::Rpc { code: -50, .. })
    ));
    a.ok(
        "createbumppslt",
        &json!({ "txid": txid, "fee_rate": 101, "allow_high_fee": true }),
    );
    a.ok(
        "createbumppslt",
        &json!({ "txid": txid, "fee_rate": 101, "max_fee_rate": 101 }),
    );
    assert!(matches!(
        a.call(
            "createbumppslt",
            &json!({ "txid": txid, "fee_rate": 100, "max_fee": "0.00000001" })
        ),
        Err(ClientError::Rpc { code: -50, .. })
    ));
    // B cannot replace A's payment but can pay for it with a child: parent and child together
    // reach the rate asked for. (Only built here; the web e2e signs and sends one.)
    let child = b.ok("createcpfppslt", &json!([txid, 30]));
    assert_eq!(child["parent"], json!(txid));
    let decoded = b.ok("decodepslt", &json!([child["pslt"]]));
    assert_eq!(decoded["inputs"][0]["txid"], json!(txid), "{decoded}");
    assert_eq!(decoded["outputs"][0]["mine"], json!("change"), "{decoded}");
    assert!(units(&child, "fee") > 0);
    assert!(matches!(
        b.call("cpfp", &json!(["00".repeat(32), 30])),
        Err(ClientError::Rpc { code: -8, .. })
    ));
    // The fee cap holds for children too.
    b.ok("createcpfppslt", &json!([txid, 100]));
    assert!(matches!(
        b.call("createcpfppslt", &json!([txid, 101])),
        Err(ClientError::Rpc { code: -50, .. })
    ));
    assert!(matches!(
        b.call("cpfp", &json!([txid, 900])),
        Err(ClientError::Rpc { code: -50, .. })
    ));
    b.ok(
        "createcpfppslt",
        &json!({ "txid": txid, "fee_rate": 101, "allow_high_fee": true }),
    );

    node.mine(1, &a_addr);
    b.wait_synced(102);
    assert_eq!(units(&b.balances(), "confirmed"), 1_250_000_000);
    a.wait_synced(102);
    assert_eq!(
        a.ok("gettransaction", &json!([txid]))["confirmations"],
        json!(1)
    );

    // Reorganise blocks 100–102 away. The payment spends a coinbase that is immature below
    // height 101, so the node cannot keep it. A offers it again once the new chain is past its lock
    // time (docs/WALLET.md, "Chain following"): B has it back, and nobody pays it again.
    let h100 = node.node.state().chain.block_hash(100).unwrap();
    node.node.invalidate_block(h100).unwrap();
    assert_eq!(node.node.state().mempool.len(), 0);
    node.mine(2, &a_addr);
    a.wait_for("the payment offered again", |_| {
        node.node.state().mempool.len() == 1
    });
    node.mine(2, &a_addr);
    assert_eq!(node.height(), 103);
    a.wait_synced(103);
    b.wait_synced(103);
    assert_eq!(
        a.ok("gettransaction", &json!([txid]))["status"],
        json!("confirmed")
    );
    assert_eq!(units(&b.balances(), "confirmed"), 1_250_000_000);

    // Restore from the mnemonic: same balance, same coins, same next address.
    let c = Walletd::start(&node, &tmp.path().join("c"));
    let restored = c.ok(
        "createwallet",
        &json!({ "password": PW, "mnemonic": mnemonic }),
    );
    assert_eq!(restored, json!({ "restored": true, "birth_height": 0 }));
    c.wait_synced(103);
    assert_eq!(c.balances(), a.balances());
    // The same coins; labels are not in the mnemonic (a label file carries them).
    let coins = |w: &Walletd| {
        let mut v = w.ok("listunspent", &json!([]));
        for c in v.as_array_mut().unwrap() {
            c.as_object_mut().unwrap().remove("label");
        }
        v
    };
    assert_eq!(coins(&c), coins(&a));
    // Never an address the old wallet handed out, paid or not ([WAL-8]): the restored copy
    // starts at the last address a [WAL-5] restore scans.
    let handed_out = a.ok("listreceiveaddresses", &json!([]));
    let fresh = c.ok("getnewaddress", &json!([]));
    assert!(
        handed_out
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["address"] != fresh),
        "{fresh} in {handed_out}"
    );
    // Look further for payments ([WAL-5]): above the maximum refused (-8); a locked wallet is
    // refused over the API (-13); the CLI unlocks it first. The window is kept and shown.
    let info = c.info();
    assert_eq!(
        (
            &info["gap_window"],
            &info["gap_window_set"],
            &info["gap_window_max"]
        ),
        (&json!(100), &Value::Null, &json!(5000)),
        "{info}"
    );
    for (gap, code) in [(5001, -8), (19, -8), (160, -13)] {
        assert!(
            matches!(c.call("rescan", &json!({ "gap": gap })), Err(ClientError::Rpc { code: got, .. }) if got == code),
            "{gap}"
        );
    }
    let out = cli_raw(
        &[
            "--network",
            "regtest",
            "--walletdir",
            &c.dir.display().to_string(),
            "rescan",
            "--gap",
            "160",
            "--rpcport",
            &c.port.to_string(),
        ],
        Some(PW),
    );
    assert!(out.status.success(), "{out:?}");
    // The unlock notice and the progress hint read as sentences: no run of spaces left by a lost
    // line continuation in the source.
    let notes = String::from_utf8_lossy(&out.stderr);
    assert!(
        notes.contains("Unlocked the wallet for 300 seconds"),
        "{notes}"
    );
    assert!(notes.contains("hands out no address"), "{notes}");
    assert!(!notes.contains("  "), "{notes}");
    let rescanned: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rescanned["gap_window"], json!(160), "{rescanned}");
    assert_eq!(rescanned["rescanning_from"], json!(0), "{rescanned}");
    let info = c.wait_synced(103);
    assert_eq!(info["gap_window_set"], json!(160), "{info}");
    assert_eq!(info["rescanning"], json!(false), "done at the tip: {info}");
    assert_eq!(c.balances(), a.balances());

    // Watch-only service + offline CLI signer.
    // A small bundle, so the watch-only wallet soon asks for more (SPEC [WAL-6]).
    let keys = a.ok("exportwatchkeys", &json!([30]));
    assert_eq!(keys["format"], json!("lataris-watch-keys"));
    let w = Walletd::start(&node, &tmp.path().join("watch"));
    w.ok("createwatchonly", &json!({ "keys": keys }));
    let info = w.info();
    let left = info["keys_left"]["receive"].as_u64().unwrap();
    assert!(left < 100 && left > 0, "{info}");
    let warning = info["warnings"][0].as_str().unwrap_or_default().to_owned();
    assert!(warning.contains("importwatchkeys"), "{info}");
    let start = info["keypool"]["receive"]
        .as_u64()
        .unwrap()
        .min(info["keypool"]["change"].as_u64().unwrap());
    assert!(warning.contains(&format!("--start {start}")), "{warning}");
    let more = a.ok("exportwatchkeys", &json!({ "count": 200, "start": start }));
    // Through the CLI, the bundle read from standard input (it is too big for an argument).
    let added = cli(
        &[
            "--walletdir",
            &w.dir.display().to_string(),
            "call",
            "--rpcport",
            &w.port.to_string(),
            "importwatchkeys",
            "-",
        ],
        Some(&more.to_string()),
    );
    let added: Value = serde_json::from_str(&added).unwrap();
    assert!(added["added"].as_u64().unwrap() >= 200, "{added}");
    assert_eq!(w.info()["warnings"], json!([]));
    assert!(matches!(
        a.call("importwatchkeys", &json!([more])),
        Err(ClientError::Rpc { code: -8, .. })
    ));
    w.wait_synced(103);
    assert_eq!(w.balances(), a.balances());
    // A watch-only wallet cannot derive keys for a wider window: told to import more ([WAL-5]).
    match w.call("rescan", &json!({ "gap": 160 })) {
        Err(ClientError::Rpc { code: -8, message }) => {
            assert!(message.contains("importwatchkeys"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let unsigned = w.ok("createpslt", &json!([{ b_addr.clone(): "3" }, 2]));
    let pslt = unsigned["pslt"].as_str().unwrap();
    assert!(matches!(
        w.call("send", &json!([b_addr, "1"])),
        Err(ClientError::Rpc { code: -4, .. })
    ));
    let decoded = w.ok("decodepslt", &json!([pslt]));
    assert_eq!(decoded["complete"], json!(false));
    assert_eq!(decoded["network_matches"], json!(true));

    let signer = tmp.path().join("offline-signer");
    let signer_dir = signer.display().to_string();
    cli(&["--walletdir", &signer_dir, "restore"], Some(&mnemonic));
    // A restore as `createwallet` with words makes it ([WAL-8]): ltr-walletd would hand out no
    // address before its scan is done. Without the change the CLI made an ordinary wallet.
    let opened =
        ltr_wallet::Wallet::open(&signer, NET, ltr_wallet::WalletOptions::default()).unwrap();
    assert!(opened.restore_scanning());
    drop(opened);
    let shown = cli(&["--walletdir", &signer_dir, "decode", pslt], None);
    assert!(shown.contains(&b_addr), "decode shows the recipient");
    let shown = cli(&["--walletdir", &signer_dir, "decode", pslt], None);
    assert!(
        shown.contains("\"mine\": \"change\""),
        "the signer recognises its change: {shown}"
    );
    let signed = cli(
        &["--walletdir", &signer_dir, "sign", "--yes", "-"],
        Some(pslt),
    );
    let raw = cli(&["finalize", &signed], None);
    assert_ne!(raw, "");
    let done = w.ok("finalizepslt", &json!([signed]));
    assert_eq!(done["broadcast"], json!(true));
    node.mine(1, &a_addr);
    for x in [&a, &b, &w] {
        x.wait_synced(104);
    }
    let paid = 1_250_000_000 + 300_000_000;
    assert_eq!(units(&b.balances(), "confirmed"), paid);
    w.wait_for("watch-only to match A", |i| i["balances"] == a.balances());
    assert_eq!(w.balances(), a.balances());

    // The CLI reaches the service too.
    let via_cli = cli(
        &[
            "--walletdir",
            &a.dir.display().to_string(),
            "call",
            "--rpcport",
            &a.port.to_string(),
            "getbalances",
        ],
        None,
    );
    assert_eq!(
        serde_json::from_str::<Value>(&via_cli).unwrap(),
        a.balances()
    );

    // kill -9 and restart: same state, locked again.
    let before = a.balances();
    a.kill9();
    a.spawn();
    let info = a.wait_synced(104);
    assert_eq!(info["locked"], json!(true));
    assert_eq!(a.balances(), before);

    for mut x in [a, b, c, w] {
        x.stop();
    }
}

/// The status answered to a POST that declares a body of `length` bytes and sends none of it.
fn declared(port: u16, path: &str, headers: &[(&str, &str)], length: usize) -> u16 {
    use std::fmt::Write as _;
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {length}\r\n"
    );
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut status = [0; 12];
    s.read_exact(&mut status).unwrap();
    std::str::from_utf8(&status).unwrap()[9..].parse().unwrap()
}

/// One HTTP/1.1 exchange over a fresh connection: `(status, headers lower-cased, body)`.
fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    use std::fmt::Write as _;
    use std::io::Read;
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        let _ = write!(req, "Host: 127.0.0.1:{port}\r\n");
    }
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
    // Bodies here are small; axum sends them with Content-Length (not chunked).
    (status, head.to_ascii_lowercase(), body.to_owned())
}

/// The status of a request that announces a body of `length` bytes and sends none: answered at
/// once only if the service refuses it before reading the body (5 s at most here).
fn head_only(port: u16, method: &str, path: &str, headers: &[(&str, &str)], length: u64) -> u16 {
    use std::fmt::Write as _;
    use std::io::Read;
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {length}\r\n"
    );
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = [0u8; 512];
    let n = s
        .read(&mut buf)
        .expect("no answer within 5 s: the service waited for the body");
    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
    head.split(' ').nth(1).unwrap().parse().unwrap()
}

/// The browser side of ltr-walletd: the login link, sessions, CSRF tokens, origin and host
/// checks, the method allowlist, and the web wallet's methods.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn web_wallet_sessions_and_csrf() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let web = tmp.path().join("web");
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::write(
        web.join("index.html"),
        "<!doctype html><title>wallet</title>",
    )
    .unwrap();
    std::fs::write(web.join("assets/app-1.js"), "1").unwrap();
    let dir = tmp.path().join("w");
    let w = Walletd::start_with(
        &node,
        &dir,
        &[
            "--web-dir".into(),
            web.display().to_string(),
            "--allow-host".into(),
            "Wallet.Internal".into(),
        ],
    );
    let port = w.port;
    let origin = format!("http://127.0.0.1:{port}");

    // The app, with its security headers; client-side routes get index.html.
    let (st, head, body) = http(port, "GET", "/", &[], "");
    assert_eq!(st, 200);
    assert!(body.contains("<title>wallet</title>"));
    assert!(head.contains("frame-ancestors 'none'"), "{head}");
    assert!(head.contains("x-frame-options: deny"));
    assert_eq!(http(port, "GET", "/send", &[], "").0, 200);
    assert!(
        http(port, "GET", "/assets/app-1.js", &[], "")
            .1
            .contains("immutable")
    );
    assert_eq!(http(port, "GET", "/api/nothing", &[], "").0, 404);
    // The app's page is revalidated, never stored as immutable; every /api answer is never stored
    // (an installed web wallet's service worker and any cache leave it alone).
    assert!(
        http(port, "GET", "/", &[], "")
            .1
            .contains("cache-control: no-cache")
    );
    for (method, path) in [
        ("GET", "/api/nothing"),
        ("GET", "/api/session"),
        ("POST", "/api/rpc"),
    ] {
        let (_, head, _) = http(port, method, path, &[], "");
        assert!(
            head.contains("cache-control: no-store"),
            "{method} {path}: {head}"
        );
    }

    // DNS rebinding: another Host is refused everywhere, the RPC API included.
    for path in ["/", "/api/session"] {
        assert_eq!(
            http(port, "GET", path, &[("Host", "evil.example:47534")], "").0,
            421
        );
    }
    assert_eq!(http(port, "GET", "/", &[("Host", "localhost")], "").0, 200);
    // A name allowed with --allow-host (case-insensitive), as on a container network.
    assert_eq!(
        http(port, "GET", "/", &[("Host", "wallet.internal:47434")], "").0,
        200
    );

    // The JSON-RPC API still needs the cookie, and never asks a browser for a password (no
    // `WWW-Authenticate` challenge, so no dialog that would remember what was typed).
    let rpc_body = r#"{"jsonrpc":"2.0","id":1,"method":"getwalletinfo","params":[]}"#;
    let json_type = ("Content-Type", "application/json");
    let (st, head, _) = http(port, "POST", "/", &[json_type], rpc_body);
    assert_eq!(st, 401);
    assert!(!head.contains("www-authenticate"), "{head}");
    // What a web page can send to another origin without a preflight is refused before the
    // credentials are looked at, and so is anything marked as from another site or origin.
    assert_eq!(
        http(port, "POST", "/", &[], rpc_body).0,
        415,
        "no Content-Type"
    );
    for ct in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
    ] {
        assert_eq!(
            http(port, "POST", "/", &[("Content-Type", ct)], rpc_body).0,
            415,
            "{ct}"
        );
    }
    let cookie_header = ltr_rpc::Auth::header_from_cookie(&dir.join(".cookie")).unwrap();
    let with_cookie = ("Authorization", cookie_header.as_str());
    assert_eq!(
        http(port, "POST", "/", &[json_type, with_cookie], rpc_body).0,
        200,
        "the command line's request"
    );
    assert_eq!(
        http(
            port,
            "POST",
            "/",
            &[("Content-Type", "text/plain"), with_cookie],
            rpc_body
        )
        .0,
        415
    );
    for extra in [
        ("Sec-Fetch-Site", "cross-site"),
        ("Sec-Fetch-Site", "same-site"),
        ("Origin", "http://evil.example"),
        ("Origin", "null"),
    ] {
        assert_eq!(
            http(
                port,
                "POST",
                "/",
                &[json_type, with_cookie, extra],
                rpc_body
            )
            .0,
            403,
            "{extra:?}"
        );
    }

    // Signing in: same origin only, and the link's token.
    let url = cli(
        &[
            "--walletdir",
            dir.to_str().unwrap(),
            "weburl",
            "--rpcport",
            &port.to_string(),
        ],
        None,
    );
    let token = url.split_once("#token=").unwrap().1.to_owned();
    assert_eq!(url, format!("{origin}/#token={token}"));
    let sign_in = |origin: Option<&str>, token: &str| {
        let mut h = vec![("Content-Type", "application/json")];
        if let Some(o) = origin {
            h.push(("Origin", o));
        }
        http(
            port,
            "POST",
            "/api/session",
            &h,
            &json!({ "token": token }).to_string(),
        )
    };
    assert_eq!(sign_in(None, &token).0, 403, "no Origin");
    assert_eq!(sign_in(Some("http://evil.example"), &token).0, 403);
    assert_eq!(sign_in(Some(&origin), "wrong").0, 401);
    // R-11: the API cookie's secret is not a sign-in token.
    let secret = std::fs::read_to_string(dir.join(".cookie")).unwrap();
    let secret = secret.trim().split_once(':').unwrap().1.to_owned();
    assert_ne!(secret, token, "the link no longer carries the API cookie");
    assert_eq!(sign_in(Some(&origin), &secret).0, 401);
    let (st, head, body) = sign_in(Some(&origin), &token);
    assert_eq!(st, 200, "{body}");
    // A token signs in once.
    assert_eq!(sign_in(Some(&origin), &token).0, 401, "used up");
    // The cookie is named after the port, so two wallet services on one host keep separate
    // sessions in one browser.
    let cookie_name = format!("ltr_wallet_session_{port}");
    assert!(
        head.contains(&format!("set-cookie: {cookie_name}=")),
        "{head}"
    );
    assert!(head.contains("httponly") && head.contains("samesite=strict"));
    let session: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(session["network"], "regtest");
    let csrf = session["csrf"].as_str().unwrap().to_owned();
    let sid = head
        .split(&format!("{cookie_name}="))
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cookie = format!("{cookie_name}={sid}");

    // Review finding M1: browsers send this host's cookies to every port of it, so the cookie
    // alone reads nothing. GET /api/session needs the token too, and never gives it out: only
    // the sign-in's answer carries it.
    let (st, head, body) = http(port, "GET", "/api/session", &[("Cookie", &cookie)], "");
    assert_eq!(st, 403, "{body}");
    assert!(!body.contains(&csrf));
    assert!(head.contains("cache-control: no-store"));
    let with_token = [("Cookie", cookie.as_str()), ("X-CSRF-Token", csrf.as_str())];
    let (st, head, body) = http(port, "GET", "/api/session", &with_token, "");
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({ "network": "regtest" })
    );
    assert!(head.contains("cache-control: no-store"));
    assert_eq!(
        http(port, "GET", "/api/session", &[("X-CSRF-Token", &csrf)], "").0,
        401
    );
    assert_eq!(http(port, "GET", "/api/session", &[], "").0, 401);
    // Review finding L4: credentials are checked before the body is read. A request that
    // announces a 60 MB body and sends none is answered at once.
    for (path, h) in [
        ("/", vec![("Content-Type", "application/json")]),
        ("/api/rpc", vec![("Origin", origin.as_str())]),
        (
            "/api/rpc",
            vec![("Origin", origin.as_str()), ("Cookie", cookie.as_str())],
        ),
    ] {
        assert!(
            matches!(head_only(port, "POST", path, &h, 60_000_000), 401 | 403),
            "{path} {h:?}"
        );
    }

    // /api/rpc: session, same origin and the CSRF token, every time.
    let web_call = |method: &str, params: Value, h: &[(&str, &str)]| {
        let body =
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
        http(port, "POST", "/api/rpc", h, &body)
    };
    let good = [
        ("Cookie", cookie.as_str()),
        ("Origin", origin.as_str()),
        ("X-CSRF-Token", csrf.as_str()),
    ];
    let call = |method: &str, params: Value| -> Value {
        let (st, _, body) = web_call(method, params, &good);
        assert_eq!(st, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    assert_eq!(
        web_call("getwalletinfo", json!([]), &good[..2]).0,
        403,
        "no CSRF token"
    );
    assert_eq!(
        web_call(
            "getwalletinfo",
            json!([]),
            &[good[0], good[1], ("X-CSRF-Token", "0")]
        )
        .0,
        403
    );
    assert_eq!(
        web_call(
            "getwalletinfo",
            json!([]),
            &[good[0], ("Origin", "http://evil.example"), good[2]]
        )
        .0,
        403
    );
    assert_eq!(
        web_call(
            "getwalletinfo",
            json!([]),
            &[good[0], good[1], good[2], ("Sec-Fetch-Site", "cross-site")]
        )
        .0,
        403
    );
    assert_eq!(
        web_call("getwalletinfo", json!([]), &good[1..]).0,
        401,
        "no session"
    );
    assert_eq!(
        call("getwalletinfo", json!([]))["result"]["loaded"],
        json!(false)
    );
    let refused = call("stop", json!([]));
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not available to the web wallet")
    );
    assert!(call("exportwatchkeys", json!([]))["error"].is_object());

    // The web wallet's methods.
    let created = call("createwallet", json!({ "password": PW }));
    let words: Vec<String> = created["result"]["mnemonic"]
        .as_str()
        .unwrap()
        .split(' ')
        .map(str::to_owned)
        .collect();
    assert_eq!(words.len(), 24);
    // The directory this test made (0755) was made private by the service, and so are the
    // wallet's files.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        for f in ["wallet.redb", "wallet.ltw", ".cookie"] {
            assert_eq!(mode(&dir.join(f)), 0o600, "{f}");
        }
    }

    // R-11's one opening: until its words are first checked, a new wallet's words can be read
    // again with the password (a creation cut short before they were on paper), a wrong password
    // counted like every other.
    let info = || call("getwalletinfo", json!([]))["result"].clone();
    assert_eq!(info()["words_unchecked"], json!(true));
    let reveal = call("revealmnemonic", json!({ "password": PW }));
    assert_eq!(
        reveal["result"]["mnemonic"],
        json!(words.join(" ")),
        "{reveal}"
    );
    let bad = call("revealmnemonic", json!({ "password": "not the password" }));
    assert_eq!(bad["error"]["code"], json!(-14), "{bad}");
    // Settings' "Look further for payments" ([WAL-5]) reaches `rescan`: the new wallet is locked,
    // so it is refused for that (-13), not as a method the web wallet may not call.
    let rescan = call("rescan", json!({ "gap": 160 }));
    assert_eq!(rescan["error"]["code"], json!(-13), "{rescan}");
    // The refusal has a stable reason for the page to word in its own language (docs/RPC.md,
    // "Error reasons"); the code and the English message are as before.
    assert_eq!(
        rescan["error"]["data"]["reason"],
        json!("wallet_locked"),
        "{rescan}"
    );
    let stopped = call("stop", json!([]));
    assert_eq!(
        stopped["error"]["data"]["reason"],
        json!("not_available_here"),
        "{stopped}"
    );
    assert_eq!(
        stopped["error"]["data"]["method"],
        json!("stop"),
        "{stopped}"
    );
    // Without `gap` (a plain rescan: every confirmed payment pending again until the scan is
    // back) a browser session is refused, locked or not; it needs no password, so before this
    // check a stolen session could call it in a loop.
    let plain = call("rescan", json!({}));
    assert_eq!(plain["error"]["code"], json!(-8), "{plain}");
    assert!(
        plain["error"]["message"]
            .as_str()
            .unwrap()
            .contains("command line"),
        "{plain}"
    );
    // Nor does it take all of them for a restore test: that is the command line's.
    let restore_test = call("testrestore", json!({ "words": words.join(" ") }));
    assert!(
        restore_test["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not available to the web wallet"),
        "{restore_test}"
    );
    let no_check = call(
        "checkrecoverywords",
        json!({ "password": PW, "words": ["a", "b", "c"] }),
    );
    assert!(no_check["error"].is_object(), "no open challenge");
    let challenge = |answer: &dyn Fn(&[usize]) -> Vec<String>| -> Value {
        let c = call("getrecoverychallenge", json!([]))["result"].clone();
        let positions: Vec<usize> = c["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| usize::try_from(v.as_u64().unwrap()).unwrap())
            .collect();
        assert_eq!(positions.len(), 3);
        assert!(
            positions.windows(2).all(|w| w[0] < w[1]) && positions[2] <= 24 && positions[0] >= 1
        );
        let given = answer(&positions);
        call(
            "checkrecoverywords",
            json!({ "password": PW, "words": given }),
        )
    };
    let right = |ps: &[usize]| ps.iter().map(|p| words[p - 1].to_uppercase()).collect();
    let health = || call("getwallethealth", json!([]))["result"].clone();
    assert_eq!(health()["backup"]["last_verified"], Value::Null);
    assert_eq!(health()["backup"]["check_due"], json!(true));
    assert_eq!(challenge(&right)["result"]["correct"], json!(true));
    // Checked: the browser never sees the words again (R-11); the command line still does.
    assert_eq!(info()["words_unchecked"], json!(false));
    let reveal = call("revealmnemonic", json!({ "password": PW }));
    assert!(
        reveal["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not available to the web wallet"),
        "{reveal}"
    );
    assert_eq!(
        w.ok("revealmnemonic", &json!([PW]))["mnemonic"],
        json!(words.join(" "))
    );
    // A right answer is when the backup was last verified, for the health check.
    assert!(health()["backup"]["last_verified"].is_u64(), "{}", health());
    assert_eq!(health()["backup"]["check_due"], json!(false));
    let wrong = |ps: &[usize]| {
        let mut w: Vec<String> = ps.iter().map(|p| words[p - 1].clone()).collect();
        w[1] = "notaword".into(); // two right, one wrong
        w
    };
    assert_eq!(challenge(&wrong)["result"]["correct"], json!(false));
    // One answer per challenge.
    let again = call(
        "checkrecoverywords",
        json!({ "password": PW, "words": right(&[1, 2, 3]) }),
    );
    assert!(again["error"].is_object(), "{again}");
    // A wrong password is refused, and closes the challenge too.
    let c = call("getrecoverychallenge", json!([]));
    assert!(c["result"]["positions"].is_array());
    let bad = call(
        "checkrecoverywords",
        json!({ "password": "nope", "words": ["a", "b", "c"] }),
    );
    assert!(bad["error"].is_object(), "{bad}");

    // R-11: a browser unlocks for at most five minutes.
    let long = call("unlock", json!({ "password": PW, "timeout": 3600 }));
    assert!(
        long["error"]["message"]
            .as_str()
            .unwrap()
            .contains("1..=300"),
        "{long}"
    );
    assert_eq!(
        call("unlock", json!({ "password": PW }))["result"],
        Value::Null
    );
    let info = call("getwalletinfo", json!([]))["result"].clone();
    assert_eq!(info["locked"], json!(false));
    let plain = call("rescan", json!([]));
    assert_eq!(
        plain["error"]["code"],
        json!(-8),
        "unlocked, still no plain rescan: {plain}"
    );
    let secs = info["unlocked_for"].as_u64().unwrap();
    assert!(
        (290..=300).contains(&secs),
        "unlocked for {secs} s by default, at most 300"
    );
    assert_eq!(call("lock", json!([]))["result"], Value::Null);
    let first = call("getreceiveaddress", json!({ "label": "shop" }))["result"].clone();
    assert_eq!(
        call("getreceiveaddress", json!([]))["result"],
        first,
        "shown again, not used up"
    );
    node.mine(1, first.as_str().unwrap());
    w.wait_synced(1);
    let second = call("getreceiveaddress", json!([]))["result"].clone();
    assert_ne!(second, first);
    let listed = call("listreceiveaddresses", json!([]))["result"].clone();
    assert_eq!(listed[0]["address"], second, "newest first");
    assert_eq!(listed[1]["label"], "shop");
    assert_eq!(listed[1]["received_units"], 50_u64 * 100_000_000);

    let other = Address::from_lock(&ltr_consensus::testkit::TestKey::new(9).lock(), NET)
        .unwrap()
        .to_string();
    assert_eq!(
        call("setlabel", json!([other, "Alice"]))["result"],
        Value::Null
    );
    let book = call("listaddressbook", json!([]))["result"].clone();
    assert_eq!(book.as_array().unwrap().len(), 2);
    assert_eq!(
        (book[0]["label"].clone(), book[0]["mine"].clone()),
        (json!("Alice"), json!(false))
    );
    assert_eq!(
        (book[1]["label"].clone(), book[1]["mine"].clone()),
        (json!("shop"), json!(true))
    );
    let v = call("validateaddress", json!([other]))["result"].clone();
    assert_eq!(
        (v["valid"].clone(), v["mine"].clone(), v["label"].clone()),
        (json!(true), json!(false), json!("Alice"))
    );
    assert_eq!(
        call("validateaddress", json!(["lt1nope"]))["result"]["valid"],
        json!(false)
    );
    let fees = call("estimatefees", json!([]))["result"].clone();
    let rate = |k: &str| fees[k]["fee_rate"].as_u64().unwrap();
    assert!(
        rate("fast") >= rate("normal") && rate("normal") >= rate("slow") && rate("slow") >= 1,
        "{fees}"
    );

    // Message signatures ([WAL-11]), the CSV history and events, from the browser too.
    let text = "I control this address.";
    let locked = call("signmessage", json!([first, text]));
    assert_eq!(locked["error"]["code"], json!(-13), "{locked}");
    call("unlock", json!({ "password": PW }));
    let sig = call("signmessage", json!([first, text]))["result"].clone();
    call("lock", json!([]));
    assert_eq!(
        call("verifymessage", json!([first, sig, text]))["result"],
        json!(true)
    );
    assert_eq!(
        call("verifymessage", json!([second, sig, text]))["result"],
        json!(false)
    );
    let csv = call("exporttransactions", json!([]))["result"].clone();
    assert!(
        csv.as_str()
            .unwrap()
            .starts_with("time,txid,kind,amount,fee,confirmations,label,address\r\n"),
        "{csv}"
    );
    assert_eq!(call("listwalletevents", json!([]))["result"], json!([]));

    // One call per request: a batch is refused whole, and none of it runs.
    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "unlock", "params": ["wrong password 1"] },
        { "jsonrpc": "2.0", "id": 2, "method": "unlock", "params": ["wrong password 2"] },
    ])
    .to_string();
    let (st, _, body) = http(port, "POST", "/api/rpc", &good, &batch);
    assert_eq!(st, 200);
    let refused: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(refused["error"]["code"], json!(-32600), "{refused}");
    assert!(
        refused.is_object(),
        "one answer, not one per call: {refused}"
    );
    // The browser routes take at most 1 MiB, but for the two calls that carry shared-wallet key
    // bundles, named in a header (at most 64 MiB); the command line's keeps its limit. A larger
    // call is refused by its header alone: the answer comes though no byte of the body was sent.
    assert_eq!(declared(port, "/api/rpc", &good, (1 << 20) + 1), 413);
    let named = |method| {
        let mut h = good.to_vec();
        h.push(("X-Ltr-Method", method));
        h
    };
    assert_eq!(
        declared(port, "/api/rpc", &named("validateaddress"), 2 << 20),
        413
    );
    assert_eq!(
        declared(port, "/api/rpc", &named("createmultisig"), (64 << 20) + 1),
        413
    );
    // Named, a larger body is read, and must then be a call of that method.
    let over = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"validateaddress","params":["{}"]}}"#,
        "x".repeat(1 << 20)
    );
    let large = named("createmultisig");
    assert_eq!(http(port, "POST", "/api/rpc", &large, &over).0, 413);
    let over = over.replace("validateaddress", "createmultisig");
    assert_eq!(http(port, "POST", "/api/rpc", &large, &over).0, 200);
    // The sign-in, read before any credential is known, takes at most 1 KiB.
    let over = "x".repeat((1 << 10) + 1);
    assert_eq!(http(port, "POST", "/api/session", &good, &over).0, 413);
    let big = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"validateaddress","params":["{}"]}}"#,
        "x".repeat(1 << 20)
    );
    assert_eq!(
        http(port, "POST", "/", &[json_type, with_cookie], &big).0,
        200
    );

    // A browser signs only with an unlock of its own: unlocked from the command line, the
    // wallet looks locked to the page and refuses to sign there.
    w.ok("unlock", &json!([PW, 600]));
    assert_eq!(w.info()["locked"], json!(false));
    let info = call("getwalletinfo", json!([]))["result"].clone();
    assert_eq!(
        (info["locked"].clone(), info["unlocked_for"].clone()),
        (json!(true), Value::Null)
    );
    let refused = call("signmessage", json!([first, text]));
    assert_eq!(refused["error"]["code"], json!(-13), "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("command line"),
        "{refused}"
    );
    call("unlock", json!({ "password": PW }));
    assert!(call("signmessage", json!([first, text]))["result"].is_string());
    w.ok("unlock", &json!([PW, 600]));
    assert_eq!(
        call("signmessage", json!([first, text]))["error"]["code"],
        json!(-13),
        "a later unlock from the command line takes the browser's away"
    );
    w.ok("lock", &json!([]));

    // Wrong passwords: one count for the browser and the command line. Three cost nothing
    // more than the key derivation; the fourth try waits, whoever makes it and whatever the
    // password, and is refused without being tried.
    for wrong in ["wrong password 1", "wrong password 2"] {
        let r = call("unlock", json!({ "password": wrong }));
        assert_eq!(r["error"]["code"], json!(-14), "{r}");
        assert_eq!(r["error"]["data"]["reason"], json!("wrong_password"), "{r}");
    }
    assert_eq!(
        refused_code(w.call("revealmnemonic", &json!(["wrong password 3"]))),
        -14
    );
    let held = call("unlock", json!({ "password": PW }));
    assert_eq!(held["error"]["code"], json!(-52), "{held}");
    assert_eq!(
        held["error"]["data"]["reason"],
        json!("too_many_attempts"),
        "{held}"
    );
    assert_eq!(held["error"]["data"]["wait_secs"], json!(1), "{held}");
    assert_eq!(
        held["error"]["message"],
        json!("too many attempts, try again in 1 s")
    );
    assert_eq!(refused_code(w.call("unlock", &json!([PW, 60]))), -52);
    std::thread::sleep(Duration::from_millis(1100));
    w.ok("unlock", &json!([PW, 60]));
    w.ok("lock", &json!([]));
    let log = std::fs::read_to_string(&w.log).unwrap();
    assert!(
        log.contains("wrong wallet password"),
        "each failure is logged"
    );
    assert!(!log.contains("wrong password 1"), "never the password");

    // Sessions end 12 hours after sign-in however busy (unit tests: `Sessions`); a new password
    // ends every browser session but the one that set it, and signing out ends every one.
    let second_session = || {
        let url = cli(
            &[
                "--walletdir",
                dir.to_str().unwrap(),
                "weburl",
                "--rpcport",
                &port.to_string(),
            ],
            None,
        );
        let token = url.split_once("#token=").unwrap().1.to_owned();
        let (st, head, body) = sign_in(Some(&origin), &token);
        assert_eq!(st, 200, "{body}");
        let sid = head
            .split(&format!("{cookie_name}="))
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = serde_json::from_str::<Value>(&body).unwrap()["csrf"]
            .as_str()
            .unwrap()
            .to_owned();
        (format!("{cookie_name}={sid}"), csrf)
    };
    let alive = |(cookie, csrf): &(String, String)| {
        http(
            port,
            "GET",
            "/api/session",
            &[("Cookie", cookie.as_str()), ("X-CSRF-Token", csrf.as_str())],
            "",
        )
        .0 == 200
    };
    let other = second_session();
    assert!(alive(&other));
    // Review finding M1: a browser's unlock is its session's alone. Another session sees the
    // wallet locked and cannot sign with it.
    call("unlock", json!({ "password": PW }));
    let theirs = [
        ("Cookie", other.0.as_str()),
        ("Origin", origin.as_str()),
        ("X-CSRF-Token", other.1.as_str()),
    ];
    let as_other = |method: &str, params: Value| -> Value {
        let (st, _, body) = web_call(method, params, &theirs);
        assert_eq!(st, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    assert_eq!(
        call("getwalletinfo", json!([]))["result"]["locked"],
        json!(false)
    );
    assert_eq!(
        as_other("getwalletinfo", json!([]))["result"]["locked"],
        json!(true)
    );
    let refused = as_other("signmessage", json!([first, text]));
    assert_eq!(refused["error"]["code"], json!(-13), "{refused}");
    assert!(call("signmessage", json!([first, text]))["result"].is_string());
    call("lock", json!([]));
    let changed = call(
        "changepassword",
        json!({ "old": PW, "new": "a new wallet password" }),
    );
    assert_eq!(changed["result"], Value::Null, "{changed}");
    assert!(!alive(&other), "the other session ended");
    assert_eq!(
        web_call("getwalletinfo", json!([]), &good).0,
        200,
        "this one stays"
    );
    w.ok(
        "changepassword",
        &json!({ "old": "a new wallet password", "new": PW }),
    );
    assert_eq!(
        web_call("getwalletinfo", json!([]), &good).0,
        401,
        "a change from the command line ends every browser session"
    );
    let (c1, t1) = second_session();
    let other = second_session();
    let mine = [
        ("Cookie", c1.as_str()),
        ("Origin", origin.as_str()),
        ("X-CSRF-Token", t1.as_str()),
    ];
    assert!(alive(&other));
    let (st, head, _) = http(port, "DELETE", "/api/session", &mine, "");
    assert_eq!(st, 200);
    assert!(head.contains("max-age=0"));
    assert_eq!(web_call("getwalletinfo", json!([]), &mine).0, 401);
    assert!(!alive(&other), "signing out ends every browser session");
}

/// The error code of a refused call.
fn refused_code(r: Result<Value, ClientError>) -> i64 {
    match r {
        Err(ClientError::Rpc { code, .. }) => code,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

/// The wallet follows the node by push (its `/events` stream), not by polling: with a 10-minute
/// poll interval it still sees new blocks and a disconnected block within seconds.
#[test]
fn the_wallet_follows_the_node_by_push() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let w = Walletd::start_with(
        &node,
        &tmp.path().join("w"),
        &["--poll-ms".into(), "600000".into()],
    );
    w.ok("createwallet", &json!({ "password": PW }));
    w.wait_synced(0);
    let addr = w
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    // Let the event stream connect (it is a separate thread).
    std::thread::sleep(Duration::from_secs(1));
    let quick = |what: &str, height: u32| {
        let start = Instant::now();
        w.wait_synced(height);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{what} took {:?}: not pushed\nlog:\n{}",
            start.elapsed(),
            w.log_text()
        );
    };
    node.mine(1, &addr);
    quick("one block", 1);
    node.mine(3, &addr);
    quick("three blocks", 4);
    let tip = node.node.state().chain.tip().hash;
    node.node.invalidate_block(tip).unwrap();
    quick("a disconnected block", 3);
    assert_eq!(units(&w.balances(), "immature"), 3 * 50 * 100_000_000);
}

/// SPEC [WAL-7], review finding R-12: a 2-of-3 payment across a coordinator service, a cosigner's
/// service and an air-gapped cosigner using the CLI and PSLT files.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn a_two_of_three_through_the_service_and_an_air_gapped_signer() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let path = |name: &str| tmp.path().join(name).display().to_string();

    // Three signers' own wallets, offline; each exports its multisig keys to a file.
    let mut mnemonics = Vec::new();
    let mut files = Vec::new();
    for name in ["s0", "s1", "s2"] {
        mnemonics.push(cli(&["--walletdir", &path(name), "create"], None));
        let bundle = cli(
            &[
                "--walletdir",
                &path(name),
                "export-watch",
                "--multisig",
                "--count",
                "25",
            ],
            None,
        );
        let file = path(&format!("{name}.json"));
        std::fs::write(&file, &bundle).unwrap();
        files.push(file);
    }
    let bundles: Vec<Value> = files
        .iter()
        .map(|f| serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap())
        .collect();

    // The coordinator watches and builds; cosigner 0 signs online.
    let coord = Walletd::start(&node, &tmp.path().join("coord"));
    let made = coord.ok(
        "createmultisig",
        &json!({ "threshold": 2, "cosigners": bundles }),
    );
    assert_eq!(made["own_slot"], Value::Null);
    let info = coord.info();
    assert_eq!(info["kind"], json!("multisig"));
    assert_eq!(info["multisig"]["cosigners"], json!(3));
    let s0 = Walletd::start(&node, &tmp.path().join("s0-multisig"));
    let made = s0.ok(
        "createmultisig",
        &json!({ "threshold": 2, "cosigners": bundles, "password": PW, "mnemonic": mnemonics[0] }),
    );
    assert_eq!(made["own_slot"], json!(0));
    s0.ok("unlock", &json!([PW, 60]));
    // A new multisig wallet scans the chain, at a node that has caught up, before it hands out an
    // address: its keys may have been used before. The refusal says why, for the pages' own text.
    match coord.call("getnewaddress", &json!([])) {
        Err(ClientError::Rpc { code, message }) => {
            assert_eq!(code, -8);
            assert!(message.contains("scanning the chain"), "{message}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    let elsewhere = ltr_consensus::testkit::TestKey::new(9).lock();
    node.node.generate(1, &elsewhere, 10_000_000).unwrap();
    coord.wait_synced(1);
    s0.wait_synced(1);

    let addr = coord
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(s0.ok("getnewaddress", &json!([])), json!(addr));
    node.mine(101, &addr);
    coord.wait_synced(102);
    let dest = s0.ok("getnewaddress", &json!([])); // any valid address of this network
    assert!(matches!(
        coord.call("send", &json!([dest, "1"])),
        Err(ClientError::Rpc { code: -4, .. })
    ));
    let unsigned = coord.ok("createpslt", &json!([{ dest.as_str().unwrap(): "7" }, 2]));
    let unsigned = unsigned["pslt"].as_str().unwrap();

    // Cosigner 0 signs in its service; cosigner 2 signs on the air-gapped machine.
    let half = s0.ok("signpslt", &json!([unsigned]));
    assert_eq!(half["complete"], json!(false));
    let mut args = vec![
        "--walletdir".to_owned(),
        path("s2-multisig"),
        "create-multisig".into(),
    ];
    args.extend(["--threshold".into(), "2".into()]);
    args.extend(files.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cli(&args, Some(&mnemonics[2]));
    let other_half = cli(
        &["--walletdir", &path("s2-multisig"), "sign", "--yes", "-"],
        Some(unsigned),
    );
    let both = coord.ok("combinepslt", &json!([[half["pslt"], other_half]]));
    assert_eq!(both["complete"], json!(true));
    let sent = coord.ok("finalizepslt", &json!([both["pslt"]]));
    assert_eq!(sent["broadcast"], json!(true));
    let txid = sent["txid"].as_str().unwrap().to_owned();
    node.mine(1, &addr);
    coord.wait_synced(103);
    let tx = coord.ok("gettransaction", &json!([txid]));
    assert_eq!(tx["confirmations"], json!(1), "{tx}");

    // The air-gapped cosigner prints the coordinator's deposit addresses, index for index, with
    // the same setup id, and checks each one offline (docs/CUSTODY.md step 5) ([WAL-7]).
    for _ in 0..3 {
        coord.ok("getnewaddress", &json!([]));
    }
    let given = coord.ok("listreceiveaddresses", &json!([]));
    let given = given.as_array().unwrap();
    // Index 1 is the one cosigner 0 handed out and was paid: the coordinator skips it.
    assert!(given.len() >= 4, "{given:?}");
    let count = given.len().to_string();
    let offline = cli(
        &[
            "--walletdir",
            &path("s2-multisig"),
            "addresses",
            "--count",
            &count,
        ],
        None,
    );
    let offline: Value = serde_json::from_str(&offline).unwrap();
    assert_eq!(
        offline["multisig"]["setup_id"],
        coord.info()["multisig"]["setup_id"],
        "{offline}"
    );
    assert_eq!(offline["chain"], json!("receive"));
    // listreceiveaddresses is newest first; the offline list runs from index 0.
    for g in given {
        let i = usize::try_from(g["index"].as_u64().unwrap()).unwrap();
        assert_eq!(offline["addresses"][i]["index"], g["index"], "{offline}");
        assert_eq!(
            offline["addresses"][i]["address"], g["address"],
            "{offline}"
        );
        let a = g["address"].as_str().unwrap();
        let checked = cli(
            &["--walletdir", &path("s2-multisig"), "check-address", a],
            None,
        );
        let checked: Value = serde_json::from_str(&checked).unwrap();
        assert_eq!(
            (&checked["mine"], &checked["chain"], &checked["index"]),
            (&json!(true), &json!("receive"), &g["index"]),
            "{checked}"
        );
        let online = coord.ok("validateaddress", &json!([a]));
        assert_eq!(online["index"], g["index"], "{online}");
        // At the index the coordinator reported: one key per chain, however far it is.
        let index = g["index"].to_string();
        let at = cli(
            &[
                "--walletdir",
                &path("s2-multisig"),
                "check-address",
                a,
                "--index",
                &index,
            ],
            None,
        );
        let at: Value = serde_json::from_str(&at).unwrap();
        assert_eq!(
            (&at["mine"], &at["index"]),
            (&json!(true), &g["index"]),
            "{at}"
        );
        let wrong = (g["index"].as_u64().unwrap() + 1).to_string();
        let out = cli_raw(
            &[
                "--network",
                "regtest",
                "--walletdir",
                &path("s2-multisig"),
                "check-address",
                a,
                "--index",
                &wrong,
            ],
            None,
        );
        assert!(!out.status.success(), "{a} at {wrong}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(&format!("at index {wrong}")), "{err}");
        assert!(!err.contains("  "), "{err}");
    }
    // Not this setup's: cosigner 0's single-key address, and the setup's own first address
    // written for another network. Exit status 1, saying why.
    let single = cli(
        &["--walletdir", &path("s0"), "addresses", "--count", "1"],
        None,
    );
    let single: Value = serde_json::from_str(&single).unwrap();
    let devnet = Address::from_lock(
        &Address::parse_for(given[0]["address"].as_str().unwrap(), NET)
            .unwrap()
            .lock(),
        Network::Devnet,
    )
    .unwrap()
    .to_string();
    for (other, why) in [
        (
            single["addresses"][0]["address"].as_str().unwrap(),
            "not among",
        ),
        (devnet.as_str(), "devnet address"),
    ] {
        let out = cli_raw(
            &[
                "--network",
                "regtest",
                "--walletdir",
                &path("s2-multisig"),
                "check-address",
                other,
            ],
            None,
        );
        assert!(!out.status.success(), "{other}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("not this wallet's") && err.contains(why),
            "{err}"
        );
        // Words, not a run of spaces left by a lost line continuation in the source.
        assert!(!err.contains("  "), "{err}");
    }

    // A cosigner's words are not judged against a single-key self-test address: refused, not
    // "no match" ([WAL-9]).
    for w in [&s0, &coord] {
        assert!(matches!(
            w.call("testrestore", &json!({ "words": mnemonics[0] })),
            Err(ClientError::Rpc { code: -8, .. })
        ));
    }
}

fn invoice(w: &Walletd, id: &Value) -> Value {
    w.ok("getinvoice", &json!([id]))
}

/// SPEC [WAL-8]: invoices through the service. Paid exactly, under, over and late, one never
/// paid; the statuses survive a kill -9, and follow a reorganisation that takes the payment
/// away. Also through the CLI (`invoice`, `parse-uri`).
#[test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one scenario: payer a, payee b
fn invoices_follow_payments_reorgs_and_restarts() {
    // covers: [WAL-8]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let a = Walletd::start(&node, &tmp.path().join("payer"));
    a.ok("createwallet", &json!({ "password": PW }));
    let a_addr = a
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &a_addr);
    a.wait_synced(101);
    let mut b = Walletd::start(&node, &tmp.path().join("payee"));
    b.ok("createwallet", &json!({ "password": PW }));
    b.wait_synced(101);
    let shown = b.ok("getreceiveaddress", &json!([]));

    let exact = b.ok(
        "createinvoice",
        &json!({ "amount": "1.5", "label": "Rent", "message": "June & July" }),
    );
    for key in ["id", "address", "uri", "amount", "expires"] {
        assert!(!exact[key].is_null(), "{key} in {exact}");
    }
    assert_eq!(exact["status"], json!("unpaid"));
    assert_eq!(units(&exact, "amount"), 150_000_000);
    let addr = |v: &Value| v["address"].as_str().unwrap().to_owned();
    assert_eq!(
        exact["uri"],
        json!(format!(
            "lataris:{}?amount=1.5&label=Rent&message=June%20%26%20July",
            addr(&exact)
        ))
    );
    let under = b.ok("createinvoice", &json!(["2"]));
    let over = b.ok("createinvoice", &json!(["1"]));
    let late = b.ok(
        "createinvoice",
        &json!({ "amount": "0.5", "expires_in": 1 }),
    );
    let never = b.ok(
        "createinvoice",
        &json!({ "amount": "0.5", "expires_in": 1 }),
    );
    let all = [&exact, &under, &over, &late, &never];
    let mut addrs: Vec<String> = all.iter().map(|v| addr(v)).collect();
    addrs.push(shown.as_str().unwrap().to_owned());
    let mut unique = addrs.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), addrs.len(), "a fresh address per invoice");
    assert_eq!(
        b.ok("getreceiveaddress", &json!([])),
        shown,
        "the Receive page keeps its own unpaid address, never an invoice's"
    );
    assert_eq!(
        b.ok("listinvoices", &json!([]))
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![5, 4, 3, 2, 1],
        "newest first"
    );
    for bad in [
        json!(["0"]),
        json!(["0.00001"]),
        json!(["1.123456789"]),
        json!(["-1"]),
        json!([1.5]),
        json!({ "amount": "1", "expires_in": 0 }),
        json!({ "amount": "1", "label": "a\u{202E}b" }),
        json!({ "amount": "1", "label": "a\u{061C}b" }),
        json!({ "amount": "1", "label": "付".repeat(256), "message": "付".repeat(256) }),
    ] {
        assert!(
            matches!(
                b.call("createinvoice", &bad),
                Err(ClientError::Rpc { code: -8, .. })
            ),
            "{bad}"
        );
    }
    assert!(matches!(
        b.call("getinvoice", &json!([99])),
        Err(ClientError::Rpc { code: -8, .. })
    ));

    // The CLI reads the URI for this network only, and shows the whole address.
    let parsed: Value =
        serde_json::from_str(&cli(&["parse-uri", exact["uri"].as_str().unwrap()], None)).unwrap();
    assert_eq!(parsed["address"], exact["address"]);
    assert_eq!(parsed["amount_units"], json!(150_000_000));
    assert_eq!(parsed["message"], json!("June & July"));
    let refused = Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"))
        .args([
            "--network",
            "main",
            "parse-uri",
            exact["uri"].as_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("address is for regtest"));

    // Let two invoices expire, then pay four of them in one transaction.
    std::thread::sleep(Duration::from_millis(2_100));
    assert_eq!(invoice(&b, &late["id"])["status"], json!("expired"));
    a.ok("unlock", &json!([PW, 60]));
    let paid = a.ok(
        "sendmany",
        &json!([{
            addr(&exact): "1.5",
            addr(&under): "1",
            addr(&over): "1.25",
            addr(&late): "0.5",
        }]),
    );
    let txid = paid["txid"].clone();
    b.wait_for("the payment", |_| {
        invoice(&b, &exact["id"])["status"] == json!("pending")
    });
    let got_exact = invoice(&b, &exact["id"]);
    assert_eq!(
        (units(&got_exact, "received"), &got_exact["confirmations"]),
        (150_000_000, &json!(0))
    );
    assert_eq!(got_exact["txids"], json!([txid]));
    assert_eq!(invoice(&b, &under["id"])["status"], json!("pending"));
    // Late, and not in a block yet: pending (never "paid"), marked late.
    let got_late = invoice(&b, &late["id"]);
    assert_eq!(
        (&got_late["status"], &got_late["late"]),
        (&json!("pending"), &json!(true))
    );
    assert_eq!(units(&got_late, "unconfirmed"), 50_000_000);
    assert_eq!(invoice(&b, &exact["id"])["late"], json!(false));

    node.mine(1, &a_addr);
    b.wait_synced(102);
    let got_exact = invoice(&b, &exact["id"]);
    assert_eq!(
        (&got_exact["status"], &got_exact["confirmations"]),
        (&json!("paid"), &json!(1))
    );
    let got_under = invoice(&b, &under["id"]);
    assert_eq!(got_under["status"], json!("underpaid"));
    assert_eq!(units(&got_under, "received"), 100_000_000);
    let got_over = invoice(&b, &over["id"]);
    assert_eq!(got_over["status"], json!("overpaid"));
    assert_eq!(units(&got_over, "received"), 125_000_000);
    let got_late = invoice(&b, &late["id"]);
    assert_eq!(
        (
            &got_late["status"],
            &got_late["late"],
            &got_late["confirmations"]
        ),
        (&json!("paid"), &json!(true), &json!(1))
    );
    assert_eq!(units(&got_late, "unconfirmed"), 0);
    assert_eq!(invoice(&b, &never["id"])["status"], json!("expired"));
    node.mine(1, &a_addr);
    b.wait_synced(103);
    assert_eq!(invoice(&b, &exact["id"])["confirmations"], json!(2));

    // Through the CLI.
    let port = b.port.to_string();
    let dir = b.dir.display().to_string();
    let listed: Value = serde_json::from_str(&cli(
        &["--walletdir", &dir, "invoice", "list", "--rpcport", &port],
        None,
    ))
    .unwrap();
    assert_eq!(listed, b.ok("listinvoices", &json!([])));
    let made: Value = serde_json::from_str(&cli(
        &[
            "--walletdir",
            &dir,
            "invoice",
            "new",
            "3",
            "--label",
            "Desk",
            "--expires-in",
            "600",
            "--rpcport",
            &port,
        ],
        None,
    ))
    .unwrap();
    assert_eq!(
        (&made["id"], &made["status"]),
        (&json!(6), &json!("unpaid"))
    );
    let shown: Value = serde_json::from_str(&cli(
        &[
            "--walletdir",
            &dir,
            "invoice",
            "show",
            "6",
            "--rpcport",
            &port,
        ],
        None,
    ))
    .unwrap();
    assert_eq!(shown["uri"], made["uri"]);

    // kill -9 and restart: the same invoices, the same statuses.
    let before = b.ok("listinvoices", &json!([]));
    b.kill9();
    b.spawn();
    b.wait_synced(103);
    assert_eq!(b.ok("listinvoices", &json!([])), before);

    // Reorganise blocks 100–103 away: the payment spends a coinbase that is immature below
    // height 101, so the node drops it, and every invoice it paid is unpaid again.
    let h100 = node.node.state().chain.block_hash(100).unwrap();
    node.node.invalidate_block(h100).unwrap();
    node.mine(1, &a_addr);
    b.wait_for("the payment to drop", |_| {
        invoice(&b, &exact["id"])["status"] == json!("unpaid")
    });
    for (inv, status) in [(&under, "unpaid"), (&over, "unpaid"), (&late, "expired")] {
        let got = invoice(&b, &inv["id"]);
        assert_eq!(
            (&got["status"], units(&got, "received")),
            (&json!(status), 0),
            "{got}"
        );
        assert_eq!(got["txids"], json!([]));
    }
    // Once the new chain is past the payment's lock time A offers it again, and nobody pays twice.
    node.mine(1, &a_addr);
    b.wait_for("the payment offered again", |_| {
        invoice(&b, &exact["id"])["status"] == json!("pending")
    });
    node.mine(1, &a_addr);
    b.wait_synced(102);
    for (inv, status) in [(&exact, "paid"), (&under, "underpaid"), (&over, "overpaid")] {
        let got = invoice(&b, &inv["id"]);
        assert_eq!(
            (&got["status"], &got["confirmations"], &got["txids"]),
            (&json!(status), &json!(1), &json!([txid])),
            "{got}"
        );
    }
    b.stop();
}

/// An RPC failure's code and message.
fn refused(r: Result<Value, ClientError>) -> (i64, String) {
    match r {
        Err(ClientError::Rpc { code, message }) => (code, message),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Coin control, the fee cap and dust warning, labels, the recovery card and PSLT frames, through
/// the service and the CLI.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn coin_control_labels_limits_recovery_card_and_frames() {
    // covers: [WAL-9] [WAL-10]
    use ltr_primitives::Amount;
    use ltr_wallet::fees::spend_cost;
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let mut a = Walletd::start(&node, &tmp.path().join("a"));
    let created = a.ok("createwallet", &json!({ "password": PW }));
    let words = created["mnemonic"].as_str().unwrap().to_owned();
    let first = a
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(103, &first);
    a.wait_synced(103);
    let to = Address::from_lock(&ltr_consensus::testkit::TestKey::new(9).lock(), NET)
        .unwrap()
        .to_string();
    let port = a.port.to_string();
    let dir = a.dir.display().to_string();

    // listunspent: four mature coins, with outpoint, label, confirmations and frozen flag.
    let coins: Vec<Value> = a
        .ok("listunspent", &json!([]))
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["spendable"] == json!(true))
        .cloned()
        .collect();
    assert_eq!(coins.len(), 4);
    let op = |c: &Value| c["outpoint"].as_str().unwrap().to_owned();
    let (c0, c1) = (op(&coins[0]), op(&coins[1]));
    assert_eq!(coins[0]["frozen"], json!(false));
    assert!(coins[0]["confirmations"].as_u64().unwrap() >= 100);
    assert_eq!(
        c0,
        format!(
            "{}:{}",
            coins[0]["txid"].as_str().unwrap(),
            coins[0]["vout"]
        )
    );

    // Freeze: shown, refused when chosen, never chosen automatically.
    let r = a.ok("freezecoins", &json!({ "coins": [c0] }));
    assert_eq!(r["frozen"], json!([c0]));
    let frozen = |w: &Walletd| -> Vec<String> {
        w.ok("listunspent", &json!([]))
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["frozen"] == json!(true))
            .map(op)
            .collect()
    };
    assert_eq!(frozen(&a), vec![c0.clone()]);
    let pay = |extra: &Value| {
        let mut p = json!({ "outputs": { to.clone(): "1" }, "fee_rate": 2 });
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        a.call("createpslt", &p)
    };
    let (code, msg) = refused(pay(&json!({ "inputs": [c0] })));
    assert_eq!(code, -8);
    assert!(msg.contains("frozen"), "{msg}");
    let spent = |v: Value| -> Vec<String> {
        let d = a.ok("decodepslt", &json!([v["pslt"]]));
        d["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| format!("{}:{}", i["txid"].as_str().unwrap(), i["vout"]))
            .collect()
    };
    assert_eq!(
        spent(pay(&json!({ "inputs": [c1] })).unwrap()),
        vec![c1.clone()]
    );
    for _ in 0..10 {
        assert!(!spent(pay(&json!({})).unwrap()).contains(&c0));
    }
    let (code, _) = refused(pay(&json!({ "inputs": ["not a coin"] })));
    assert_eq!(code, -8);

    // The fee cap: exactly 100 units/vB builds; 101 is refused unless raised or lifted.
    let rate = |r: u64, extra: &Value| {
        pay(
            &json!({ "fee_rate": r }).as_object().map_or(json!({}), |m| {
                let mut m = m.clone();
                m.extend(extra.as_object().unwrap().clone());
                Value::Object(m)
            }),
        )
    };
    assert!(rate(100, &json!({})).is_ok());
    let (code, msg) = refused(rate(101, &json!({})));
    assert_eq!(code, -50);
    assert!(msg.contains("cap of 100 units/vB"), "{msg}");
    assert!(rate(101, &json!({ "allow_high_fee": true })).is_ok());
    assert!(rate(101, &json!({ "max_fee_rate": 101 })).is_ok());
    let (code, _) = refused(rate(2, &json!({ "max_fee": "0.00000001" })));
    assert_eq!(code, -50, "the absolute cap too");
    let (code, _) = refused(rate(
        101,
        &json!({ "allow_high_fee": true, "max_fee_rate": 200 }),
    ));
    assert_eq!(code, -32602, "lifting and raising at once is ambiguous");
    let fees = a.ok("estimatefees", &json!([]));
    assert_eq!(fees["fee_cap"]["max_fee_rate"], json!(100));
    assert_eq!(units(&fees["fee_cap"], "max_fee"), 1_000_000);
    assert_eq!(
        units(&fees["spend_cost"], "amount"),
        spend_cost(fees["spend_cost"]["fee_rate"].as_u64().unwrap())
    );

    // The dust warning at its exact boundary (priced at this payment's rate, above the estimate).
    let cost = spend_cost(10);
    let at = |units: u64, allow: bool| {
        a.call(
            "createpslt",
            &json!({
                "outputs": { to.clone(): Amount::from_units(units).to_string() },
                "fee_rate": 10,
                "allow_uneconomic": allow,
            }),
        )
    };
    let (code, msg) = refused(at(cost - 1, false));
    assert_eq!(code, -51);
    assert!(msg.contains("allow_uneconomic"), "{msg}");
    assert!(at(cost, false).is_ok());
    assert!(at(cost - 1, true).is_ok());
    // The CLI sends one only when told (or asked on a terminal).
    a.ok("unlock", &json!([PW, 600]));
    let sent = cli(
        &[
            "--walletdir",
            &dir,
            "send",
            &to,
            &Amount::from_units(cost - 1).to_string(),
            "--fee-rate",
            "10",
            "--coin",
            &c1,
            "--allow-uneconomic",
            "--rpcport",
            &port,
        ],
        None,
    );
    let sent: Value = serde_json::from_str(&sent).unwrap();
    let txid = sent["txid"].as_str().unwrap().to_owned();

    // Labels of an address, a transaction and an output; exported, kept, imported elsewhere.
    a.ok("setlabel", &json!({ "ref": first, "label": "Mining" }));
    a.ok("setlabel", &json!([txid, "Tiny payment"]));
    let change = format!("{txid}:0");
    cli(
        &[
            "--walletdir",
            &dir,
            "labels",
            "set",
            &change,
            "Output zero",
            "--rpcport",
            &port,
        ],
        None,
    );
    let (code, _) = refused(a.call(
        "setlabel",
        &json!({ "ref": txid, "label": "x".repeat(257) }),
    ));
    assert_eq!(code, -8);
    let main = Address::from_lock(
        &ltr_consensus::testkit::TestKey::new(9).lock(),
        Network::Main,
    )
    .unwrap()
    .to_string();
    let (code, msg) = refused(a.call("setlabel", &json!({ "ref": main, "label": "x" })));
    assert_eq!(code, -8);
    assert!(msg.contains("regtest"), "{msg}");
    let exported = cli(
        &["--walletdir", &dir, "labels", "export", "--rpcport", &port],
        None,
    );
    assert_eq!(exported.lines().count(), 4, "{exported}");
    assert!(exported.contains("\"spendable\":false") && exported.contains("Tiny payment"));
    assert_eq!(
        a.ok("exportlabels", &json!([]))
            .as_str()
            .unwrap()
            .trim_end(),
        exported
    );

    // A restart keeps frozen coins and labels.
    a.stop();
    a.spawn();
    a.wait_synced(103);
    assert_eq!(frozen(&a), vec![c0.clone()]);
    assert_eq!(
        a.ok("exportlabels", &json!([]))
            .as_str()
            .unwrap()
            .trim_end(),
        exported
    );

    // A restored copy imports the file; a file with another network's address changes nothing.
    let b = Walletd::start(&node, &tmp.path().join("b"));
    b.ok(
        "createwallet",
        &json!({ "password": PW, "mnemonic": words, "passphrase": "" }),
    );
    let bad = format!("{exported}\n{{\"type\":\"addr\",\"ref\":\"{main}\",\"label\":\"x\"}}\n");
    let (code, msg) = refused(b.call("importlabels", &json!({ "jsonl": bad })));
    assert_eq!(code, -8);
    assert!(msg.contains("line 5"), "{msg}");
    assert_eq!(b.ok("exportlabels", &json!([])), json!(""));
    let file = tmp.path().join("labels.jsonl");
    std::fs::write(&file, &exported).unwrap();
    let report = cli(
        &[
            "--walletdir",
            &b.dir.display().to_string(),
            "labels",
            "import",
            &file.display().to_string(),
            "--rpcport",
            &b.port.to_string(),
        ],
        None,
    );
    let report: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["frozen"], json!(1));
    assert_eq!(report["held_back"], json!([]));
    b.wait_synced(node.height());
    assert_eq!(frozen(&b), vec![c0.clone()]);

    // A label of an address that is not the wallet's is a contact: held back and listed, not
    // added to the address book, unless asked for.
    let stranger = Address::from_lock(
        &ltr_consensus::testkit::TestKey::new(9).lock(),
        Network::Regtest,
    )
    .unwrap()
    .to_string();
    let contact = format!("{{\"type\":\"addr\",\"ref\":\"{stranger}\",\"label\":\"Landlord\"}}\n");
    let held = b.ok("importlabels", &json!({ "jsonl": contact }));
    assert_eq!(held["contacts"], json!(0), "{held}");
    assert_eq!(
        held["held_back"],
        json!([{ "address": stranger, "label": "Landlord", "current": null }])
    );
    let book = b.ok("listaddressbook", &json!([]));
    assert!(!book.to_string().contains(&stranger), "{book}");
    let added = b.ok(
        "importlabels",
        &json!({ "jsonl": contact, "include_contacts": true }),
    );
    assert_eq!(
        (added["contacts"].clone(), added["held_back"].clone()),
        (json!(1), json!([]))
    );
    let book = b.ok("listaddressbook", &json!([]));
    assert!(
        book.as_array()
            .unwrap()
            .iter()
            .any(|c| c["address"] == json!(stranger)
                && c["label"] == json!("Landlord")
                && c["mine"] == json!(false)),
        "{book}"
    );
    // The restored copy derives the card's self-test address at index 0, with its history, but
    // hands out a newer one on Receive, as the first one was paid ([WAL-9], [WAL-5]).
    let listed = b.ok("listreceiveaddresses", &json!([]));
    let zero = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["index"] == json!(0))
        .unwrap();
    assert_eq!(zero["address"], json!(first), "{listed}");
    assert!(zero["tx_count"].as_u64().unwrap() > 0, "{listed}");
    assert_ne!(b.ok("getreceiveaddress", &json!([])), json!(first));

    // The recovery card: non-secret fields only, and a restore test that imports nothing.
    let card = a.ok("getrecoverycard", &json!([]));
    assert_eq!(card["network"], json!("regtest"));
    assert_eq!(card["self_test_address"], json!(first));
    assert_eq!(card["derivation"], json!("m/204'/1'/0'/change'/index'"));
    assert!(!card.to_string().contains(&words), "never the words");
    assert_eq!(card["words"], json!(24));
    let t = a.ok("testrestore", &json!({ "words": words.to_uppercase() }));
    assert_eq!(
        (t["address"].as_str().unwrap(), t["matches"].as_bool()),
        (first.as_str(), Some(true))
    );
    let t = a.ok(
        "testrestore",
        &json!({ "words": words, "passphrase": "other" }),
    );
    assert_eq!(t["matches"], json!(false));
    let (code, _) = refused(a.call("testrestore", &json!({ "words": "abandon abandon" })));
    assert_eq!(code, -8);

    // Frames: any order, copies ignored; a missing frame or one of another PSLT is refused.
    let build = |r: u64| {
        a.ok(
            "createpslt",
            &json!({ "outputs": { to.clone(): "1" }, "fee_rate": r }),
        )["pslt"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (f1, f2) = (build(2), build(3));
    let frames_of = |pslt: &str| -> Vec<String> {
        a.ok(
            "encodepsltframes",
            &json!({ "pslt": pslt, "frame_bytes": 60 }),
        )["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap().to_owned())
            .collect()
    };
    let one = frames_of(&f1);
    assert!(one.len() > 3, "several frames of 60 bytes");
    let mut shuffled: Vec<String> = one.iter().rev().cloned().collect();
    shuffled.extend(one.iter().step_by(2).cloned());
    let back = a.ok("decodepsltframes", &json!({ "frames": shuffled }));
    assert_eq!(back["pslt"], json!(f1));
    let (code, msg) = refused(a.call("decodepsltframes", &json!({ "frames": one[1..] })));
    assert_eq!(code, -8);
    assert!(msg.contains("missing"), "{msg}");
    let mut mixed = one.clone();
    mixed[1] = frames_of(&f2)[1].clone();
    let (code, _) = refused(a.call("decodepsltframes", &json!({ "frames": mixed })));
    assert_eq!(code, -8);
    // The CLI does the same offline.
    let text = cli(&["frames", "encode", &f1, "--frame-bytes", "60"], None);
    assert_eq!(text.lines().collect::<Vec<_>>(), one);
    let mut lines: Vec<&str> = text.lines().collect();
    lines.reverse();
    assert_eq!(cli(&["frames", "decode"], Some(&lines.join("\n"))), f1);
}

/// Invoice webhooks (docs/WALLET.md, "Webhooks"), against a receiver on loopback (allowed by
/// `--webhook-allow-private`): signed events on every status change and meter step, retries
/// with the same event id, the outbox across a restart, a reorganisation that undoes a payment,
/// and URLs refused before the service starts.
mod webhooks {
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use hmac::{Hmac, KeyInit, Mac};
    use serde_json::{Value, json};
    use sha2::Sha256;

    use super::{PW, TestNode, WAIT, Walletd, cli};

    /// One request as the receiver saw it.
    #[derive(Clone, Debug)]
    struct Hook {
        method: String,
        path: String,
        headers: BTreeMap<String, String>,
        raw: Vec<u8>,
        body: Value,
    }

    impl Hook {
        fn header(&self, name: &str) -> &str {
            self.headers
                .get(&name.to_ascii_lowercase())
                .unwrap_or_else(|| panic!("no {name} header in {self:?}"))
        }

        fn status(&self) -> &Value {
            &self.body["invoice"]["status"]
        }

        fn attempt(&self) -> u32 {
            self.header("Lataris-Webhook-Attempt").parse().unwrap()
        }
    }

    /// A webhook receiver on loopback that records every request and answers with a status
    /// that the test can change.
    struct Receiver {
        url: String,
        origin: String,
        got: Arc<Mutex<Vec<Hook>>>,
        status: Arc<AtomicU16>,
        /// An invoice whose events are answered 404 (as a shop that does not know the order).
        refused: Arc<Mutex<Option<Value>>>,
    }

    fn read_hook(s: &mut TcpStream) -> Option<Hook> {
        s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let n = s.read(&mut chunk).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8(buf[..end].to_vec()).ok()?;
        let mut lines = head.split("\r\n");
        let mut request = lines.next()?.split(' ');
        let (method, path) = (request.next()?.to_owned(), request.next()?.to_owned());
        let headers: BTreeMap<String, String> = lines
            .filter_map(|l| l.split_once(": "))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
            .collect();
        let len: usize = headers.get("content-length")?.parse().ok()?;
        let mut raw = buf[end + 4..].to_vec();
        while raw.len() < len {
            let n = s.read(&mut chunk).ok()?;
            if n == 0 {
                return None;
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        Some(Hook {
            method,
            path,
            headers,
            body: serde_json::from_slice(&raw).ok()?,
            raw,
        })
    }

    impl Receiver {
        fn start(status: u16) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let got = Arc::new(Mutex::new(Vec::new()));
            let code = Arc::new(AtomicU16::new(status));
            let refused = Arc::new(Mutex::new(None::<Value>));
            let (g, c, r) = (Arc::clone(&got), Arc::clone(&code), Arc::clone(&refused));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let hook = read_hook(&mut stream);
                    let mut answer = c.load(Ordering::SeqCst);
                    if let Some(h) = hook {
                        if r.lock().unwrap().as_ref() == Some(&h.body["invoice"]["id"]) {
                            answer = 404;
                        }
                        g.lock().unwrap().push(h);
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {answer} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            });
            Self {
                url: format!("{origin}/hooks/ltr?token=t0k3n"),
                origin,
                got,
                status: code,
                refused,
            }
        }

        fn refuse(&self, invoice: Option<&Value>) {
            *self.refused.lock().unwrap() = invoice.cloned();
        }

        fn answer(&self, status: u16) {
            self.status.store(status, Ordering::SeqCst);
        }

        fn hooks(&self) -> Vec<Hook> {
            self.got.lock().unwrap().clone()
        }

        fn wait_for(&self, what: &str, f: impl Fn(&[Hook]) -> bool) -> Vec<Hook> {
            let start = Instant::now();
            loop {
                let hooks = self.hooks();
                if f(&hooks) {
                    return hooks;
                }
                assert!(
                    start.elapsed() < WAIT,
                    "timed out waiting for {what}: {:#?}",
                    hooks.iter().map(|h| &h.body).collect::<Vec<_>>()
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// What a receiver must check: the HMAC-SHA256 of `timestamp + "." + body` under the
    /// secret, a recent timestamp, and the id header matching the body.
    fn verify(h: &Hook, secret: &str) {
        let ts = h.header("Lataris-Webhook-Timestamp");
        let sig = h
            .header("Lataris-Webhook-Signature")
            .strip_prefix("v1=")
            .unwrap();
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(ts.as_bytes());
        mac.update(b".");
        mac.update(&h.raw);
        mac.verify_slice(&hex::decode(sig).unwrap())
            .expect("the signature checks out");
        let mut forged = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
        forged.update(ts.as_bytes());
        forged.update(b".");
        forged.update(&h.raw[1..]);
        assert!(forged.verify_slice(&hex::decode(sig).unwrap()).is_err());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(now.abs_diff(ts.parse().unwrap()) < 300, "fresh timestamp");
        assert_eq!(json!(h.header("Lataris-Webhook-Id")), h.body["id"]);
        assert_eq!(
            (h.method.as_str(), h.path.as_str()),
            ("POST", "/hooks/ltr?token=t0k3n")
        );
        assert_eq!(h.header("Content-Type"), "application/json");
    }

    fn with_webhook(rx: &Receiver) -> Vec<String> {
        vec![
            "--webhook-url".into(),
            rx.url.clone(),
            "--webhook-allow-private".into(),
            "--webhook-retry-ms".into(),
            "200".into(),
        ]
    }

    /// A payer with mature coins at height 101.
    fn payer(node: &TestNode, dir: &std::path::Path) -> (Walletd, String) {
        let a = Walletd::start(node, dir);
        a.ok("createwallet", &json!({ "password": PW }));
        let addr = a
            .ok("getnewaddress", &json!([]))
            .as_str()
            .unwrap()
            .to_owned();
        node.mine(101, &addr);
        a.wait_synced(101);
        a.ok("unlock", &json!([PW, 600]));
        (a, addr)
    }

    fn secret_of(w: &Walletd) -> String {
        let secret = cli(
            &[
                "--walletdir",
                &w.dir.display().to_string(),
                "invoice",
                "webhook-secret",
                "--rpcport",
                &w.port.to_string(),
            ],
            None,
        );
        assert_eq!(secret.len(), 64, "{secret}");
        secret
    }

    fn outbox_files(w: &Walletd) -> usize {
        std::fs::read_dir(w.dir.join("webhooks/outbox"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "json")
            })
            .count()
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one scenario, read top to bottom
    fn invoice_webhooks_are_signed_retried_and_follow_a_reorg() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let (mut a, a_addr) = payer(&node, &tmp.path().join("payer"));
        let rx = Receiver::start(200);
        let mut b = Walletd::start_with(&node, &tmp.path().join("payee"), &with_webhook(&rx));
        b.ok("createwallet", &json!({ "password": PW }));
        b.wait_synced(101);

        let secret = secret_of(&b);
        assert_eq!(
            std::fs::read_to_string(b.dir.join("webhook.secret"))
                .unwrap()
                .trim(),
            secret
        );
        assert_eq!(secret_of(&b), secret, "made once, then kept");
        // Deleted while the service runs: the webhooks still sign with the secret they started
        // with, so no new one is made or shown until a restart.
        std::fs::remove_file(b.dir.join("webhook.secret")).unwrap();
        let e = b
            .call("getwebhooksecret", &json!([]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("restart ltr-walletd"), "{e}");
        assert!(!b.dir.join("webhook.secret").exists(), "no new secret made");
        std::fs::write(b.dir.join("webhook.secret"), "ab".repeat(32)).unwrap();
        let e = b
            .call("getwebhooksecret", &json!([]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("deleted or changed"), "replaced: {e}");
        std::fs::write(b.dir.join("webhook.secret"), format!("{secret}\n")).unwrap();
        assert_eq!(secret_of(&b), secret, "the one the webhooks sign with");
        let info = b.ok("getwebhookinfo", &json!([]));
        assert_eq!(
            (&info["enabled"], &info["origin"], &info["pending"]),
            (&json!(true), &json!(rx.origin), &json!(0))
        );
        assert!(
            !info.to_string().contains("t0k3n"),
            "never the path or query: {info}"
        );

        // A new invoice is not an event; its payment, in the mempool, is.
        let inv = b.ok(
            "createinvoice",
            &json!({ "amount": "1.5", "label": "Order 7" }),
        );
        let sent = a.ok("send", &json!([inv["address"], "1.5"]));
        let hooks = rx.wait_for("the pending event", |h| !h.is_empty());
        let pending = &hooks[0];
        verify(pending, &secret);
        assert_eq!(pending.status(), &json!("pending"));
        assert_eq!(pending.body["type"], json!("invoice.status"));
        assert_eq!(pending.body["invoice"]["id"], inv["id"]);
        assert_eq!(pending.body["invoice"]["label"], json!("Order 7"));
        assert_eq!(pending.body["invoice"]["txids"], json!([sent["txid"]]));
        assert_eq!(pending.body["previous"]["status"], json!("unpaid"));
        assert_eq!(
            (
                &pending.body["sequence"],
                &pending.body["undone"],
                &pending.body["network"]
            ),
            (&json!(1), &json!(false), &json!("regtest"))
        );
        assert_eq!(pending.attempt(), 1);
        // Said plainly beside the status: how many confirmations, how many to wait for, and
        // whether they are reached.
        let told = |h: &Hook| {
            (
                h.body["confirmations"].clone(),
                h.body["confirmations_needed"].clone(),
                h.body["confirmed"].clone(),
            )
        };
        assert_eq!(told(pending), (json!(0), json!(1), json!(false)));

        // In a block: paid, which on regtest is the meter's "everyday" step at once (1, 1, 6).
        node.mine(1, &a_addr);
        b.wait_synced(102);
        let hooks = rx.wait_for("the paid event", |h| h.len() >= 2);
        let paid = &hooks[1];
        verify(paid, &secret);
        assert_eq!(paid.status(), &json!("paid"));
        assert_eq!(paid.body["meter"]["stage"], json!("everyday"));
        assert_eq!(paid.body["meter"]["large"], json!(6));
        assert_eq!(paid.body["previous"]["status"], json!("pending"));
        assert_eq!(paid.body["sequence"], json!(2));
        assert_eq!(told(paid), (json!(1), json!(1), json!(true)));
        assert_ne!(paid.body["id"], pending.body["id"]);

        // Confirmations 2 to 5 cross no step: no event.
        node.mine(4, &a_addr);
        b.wait_synced(106);
        std::thread::sleep(Duration::from_millis(1_500));
        assert_eq!(rx.hooks().len(), 2, "no event between steps");

        // The 6th reaches "large". The receiver fails at first: the same event is retried.
        rx.answer(500);
        node.mine(1, &a_addr);
        b.wait_synced(107);
        rx.wait_for("two failed attempts", |h| h.len() >= 4);
        let info = b.ok("getwebhookinfo", &json!([]));
        assert_eq!(info["pending"], json!(1), "{info}");
        assert_eq!(info["last_error"], json!("HTTP 500"), "{info}");
        // A redirect is not followed: it is another failure.
        rx.answer(302);
        rx.wait_for("a redirect refused", |h| h.len() >= 5);
        rx.answer(200);
        b.wait_for("the retried event delivered", |_| {
            b.ok("getwebhookinfo", &json!([]))["pending"] == json!(0)
        });
        let info = b.ok("getwebhookinfo", &json!([]));
        assert!(
            info["last_error"]
                .as_str()
                .unwrap()
                .contains("redirects are not followed"),
            "{info}"
        );
        let tries: Vec<Hook> = rx.hooks()[2..].to_vec();
        assert!(tries.len() >= 3);
        for (n, t) in tries.iter().enumerate() {
            verify(t, &secret);
            assert_eq!(t.body["id"], tries[0].body["id"], "one event, one id");
            assert_eq!(t.raw, tries[0].raw, "the same body each time");
            assert_eq!(t.attempt() as usize, n + 1);
        }
        let large = &tries[0].body;
        assert_eq!(large["type"], json!("invoice.confirmations"));
        assert_eq!(large["meter"]["stage"], json!("large"));
        assert_eq!(large["previous"]["meter"]["stage"], json!("everyday"));
        assert_eq!(large["invoice"]["confirmations"], json!(6));
        assert_eq!(large["sequence"], json!(3));

        // A reorganisation takes the payment away (it spends a coinbase that is immature below
        // height 101, so the node drops it): an event says so, marked `undone`.
        a.stop();
        let before = rx.hooks().len();
        let h100 = node.node.state().chain.block_hash(100).unwrap();
        node.node.invalidate_block(h100).unwrap();
        node.mine(9, &a_addr);
        b.wait_synced(108);
        let hooks = rx.wait_for("the payment undone", |h| {
            h[before..].iter().any(|x| x.status() == &json!("unpaid"))
        });
        let undone = hooks[before..]
            .iter()
            .find(|x| x.status() == &json!("unpaid"))
            .unwrap();
        verify(undone, &secret);
        assert_eq!(undone.body["type"], json!("invoice.status"));
        assert_eq!(undone.body["undone"], json!(true));
        assert!(
            ["paid", "pending"].contains(&undone.body["previous"]["status"].as_str().unwrap()),
            "{}",
            undone.body
        );
        assert_eq!(undone.body["invoice"]["txids"], json!([]));
        assert_eq!(told(undone), (json!(0), json!(1), json!(false)));
        assert_eq!(
            b.ok("getinvoice", &json!([inv["id"]]))["status"],
            json!("unpaid")
        );

        // Sequences count every change of this invoice, without gaps; ids are one per change.
        let mut seqs: Vec<u64> = rx
            .hooks()
            .iter()
            .map(|h| h.body["sequence"].as_u64().unwrap())
            .collect();
        seqs.dedup();
        assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());

        // Neither the secret nor the URL's path and query reach the log.
        let log = b.log_text();
        assert!(!log.contains(&secret) && !log.contains("t0k3n"));
        b.stop();
        assert_eq!(outbox_files(&b), 0);
    }

    #[test]
    fn webhook_events_wait_in_the_outbox_across_a_restart() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let (a, a_addr) = payer(&node, &tmp.path().join("payer"));
        let rx = Receiver::start(503);
        let mut b = Walletd::start_with(&node, &tmp.path().join("payee"), &with_webhook(&rx));
        b.ok("createwallet", &json!({ "password": PW }));
        b.wait_synced(101);
        let secret = secret_of(&b);
        let inv = b.ok("createinvoice", &json!(["2"]));
        a.ok("send", &json!([inv["address"], "2"]));

        // The receiver is down: the pending event waits, retried.
        let failed = rx.wait_for("two failed attempts", |h| h.len() >= 2);
        let id = failed[0].body["id"].clone();
        assert_eq!(failed[0].status(), &json!("pending"));
        b.stop();
        assert_eq!(outbox_files(&b), 1, "the event is on disk");
        let tried = rx.hooks().len();
        // As if the service had ended after writing the event and before the state that
        // records it: the state still says unpaid. The paid change below must still get an
        // event of its own, not the id of the one already queued.
        let state_file = b.dir.join("webhooks/state.json");
        let mut state: Value =
            serde_json::from_slice(&std::fs::read(&state_file).unwrap()).unwrap();
        let key = inv["id"].to_string();
        assert_eq!(
            state["invoices"][&key]["status"],
            json!("pending"),
            "{state}"
        );
        state["invoices"][&key] = json!({ "status": "unpaid", "late": false, "received_units": 0,
                         "confirmed_units": 0, "stage": 0, "events": 0 });
        std::fs::write(&state_file, state.to_string()).unwrap();

        // Paid while the service is stopped; the receiver is back.
        node.mine(1, &a_addr);
        rx.answer(200);
        b.spawn();
        b.wait_synced(102);
        let hooks = rx.wait_for("both events", |h| {
            h[tried..].iter().any(|x| x.status() == &json!("paid"))
        });
        let after: Vec<&Hook> = hooks[tried..].iter().collect();
        verify(after[0], &secret);
        assert_eq!(after[0].body["id"], id, "the same event, after the restart");
        // The count goes on. The last attempt seen before the stop may not have been counted yet: it
        // is then made again under its number.
        assert!(after[0].attempt() >= failed.len().try_into().unwrap());
        let paid = after.iter().find(|x| x.status() == &json!("paid")).unwrap();
        verify(paid, &secret);
        assert_ne!(
            paid.body["id"], id,
            "an id of its own, never the queued event's"
        );
        assert_eq!(paid.body["previous"]["status"], json!("pending"));
        assert_eq!(paid.body["sequence"], json!(2), "in order, after the first");
        b.wait_for("an empty outbox", |_| {
            b.ok("getwebhookinfo", &json!([]))["pending"] == json!(0)
        });
        b.stop();
        assert_eq!(outbox_files(&b), 0);
    }

    /// Turning webhooks on for an encrypted wallet ([WAL-13]) that starts locked: its invoices
    /// cannot be read then, so the ones it already had are taken at the first scan after the
    /// unlock, silently, and only what changes afterwards is reported.
    #[test]
    fn turning_webhooks_on_for_a_locked_encrypted_wallet_reports_no_history() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let (a, a_addr) = payer(&node, &tmp.path().join("payer"));
        let mut b = Walletd::start(&node, &tmp.path().join("payee"));
        b.ok(
            "createwallet",
            &json!({ "password": PW, "encrypt_db": true }),
        );
        b.ok("unlock", &json!([PW, 600]));
        b.wait_synced(101);
        let old = b.ok("createinvoice", &json!(["2"]));
        a.ok("send", &json!([old["address"], "2"]));
        node.mine(1, &a_addr);
        b.wait_synced(102);
        b.wait_for("the old invoice paid", |_| {
            b.ok("listinvoices", &json!([]))
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["id"] == old["id"] && i["status"] == json!("paid"))
        });
        b.stop();

        // Webhooks on for the first time (no state yet); the wallet opens locked.
        let rx = Receiver::start(200);
        b.args.extend(with_webhook(&rx));
        b.spawn();
        assert_eq!(b.info()["db_locked"], json!(true));
        b.ok("unlock", &json!([PW, 600]));
        b.wait_synced(102);
        b.wait_for("the webhook state saved", |_| {
            b.dir.join("webhooks/state.json").exists()
        });
        let new = b.ok("createinvoice", &json!(["1"]));
        a.ok("send", &json!([new["address"], "1"]));
        rx.wait_for("the new invoice's event", |h| !h.is_empty());
        // Time for any event about the old invoice to arrive as well.
        std::thread::sleep(Duration::from_millis(1_500));
        let hooks = rx.hooks();
        assert!(
            hooks.iter().all(|h| h.body["invoice"]["id"] == new["id"]),
            "no event for the invoice paid before: {:#?}",
            hooks.iter().map(|h| &h.body).collect::<Vec<_>>()
        );
        b.stop();
    }

    /// A TCP proxy in front of the node that can hold every request (`pause`) and delay each
    /// request for a block (`slow_blocks`), to widen the time a sync spends between rolling
    /// back a reorganisation and applying the blocks that replace it.
    struct Proxy {
        url: String,
        paused: Arc<AtomicBool>,
        slow_blocks: Arc<AtomicBool>,
    }

    impl Proxy {
        const SLOW: Duration = Duration::from_secs(7);

        fn start(node_url: &str) -> Self {
            let upstream = node_url
                .trim_start_matches("http://")
                .trim_end_matches('/')
                .to_owned();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let paused = Arc::new(AtomicBool::new(false));
            let slow_blocks = Arc::new(AtomicBool::new(false));
            let (p, sb) = (Arc::clone(&paused), Arc::clone(&slow_blocks));
            std::thread::spawn(move || {
                for client in listener.incoming() {
                    let Ok(mut client) = client else { continue };
                    let Ok(mut server) = TcpStream::connect(&upstream) else {
                        continue;
                    };
                    let (mut c2, mut s2) =
                        (client.try_clone().unwrap(), server.try_clone().unwrap());
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut s2, &mut c2);
                        let _ = c2.shutdown(std::net::Shutdown::Write);
                    });
                    let (p, sb) = (Arc::clone(&p), Arc::clone(&sb));
                    std::thread::spawn(move || {
                        let mut chunk = [0u8; 8192];
                        loop {
                            let n = match client.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => n,
                            };
                            while p.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            let asks_block = chunk[..n].windows(10).any(|w| w == b"\"getblock\"");
                            if asks_block && sb.load(Ordering::SeqCst) {
                                std::thread::sleep(Self::SLOW);
                            }
                            if server.write_all(&chunk[..n]).is_err() {
                                break;
                            }
                        }
                        let _ = server.shutdown(std::net::Shutdown::Write);
                    });
                }
            });
            Self {
                url,
                paused,
                slow_blocks,
            }
        }
    }

    /// The health check while a sync is still catching up (here each block takes 7 s through the
    /// proxy): not "in touch", a finding about it, and the node's tip known from the start of
    /// the sync; once the wallet reaches the tip, no finding about the node. (Not about
    /// webhooks: it lives here for the proxy.)
    #[test]
    fn health_reports_a_sync_that_has_not_reached_the_node() {
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let proxy = Proxy::start(&node.url);
        let mut w = Walletd::start_via(&node, &proxy.url, &tmp.path().join("w"), &[]);
        w.ok("createwallet", &json!({ "password": PW }));
        let addr = w
            .ok("getnewaddress", &json!([]))
            .as_str()
            .unwrap()
            .to_owned();
        node.mine(1, &addr);
        w.wait_synced(1);
        w.stop();
        node.mine(3, &addr);
        proxy.slow_blocks.store(true, Ordering::SeqCst);
        w.spawn();

        let about_node = |h: &Value| -> Vec<String> {
            h["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .filter(|f| f.contains("with the node"))
                .map(str::to_owned)
                .collect()
        };
        let h = w.ok("getwallethealth", &json!([]));
        assert_eq!(h["node"]["in_touch"], json!(false), "{h}");
        assert_eq!(about_node(&h).len(), 1, "{h}");
        // The node's tip is read when the sync starts, not when it ends.
        let info = w.wait_for("the node's tip", |i| i["node_height"] == json!(4));
        assert!(info["synced_height"].as_u64().unwrap() < 4, "{info}");
        let h = w.ok("getwallethealth", &json!([]));
        assert!(about_node(&h)[0].contains("catching up"), "{h}");
        assert_eq!(h["node"]["node_height"], json!(4));

        proxy.slow_blocks.store(false, Ordering::SeqCst);
        w.wait_synced(4);
        let start = Instant::now();
        loop {
            let h = w.ok("getwallethealth", &json!([]));
            if h["node"]["in_touch"] == json!(true) {
                assert_eq!(about_node(&h), Vec::<String>::new(), "{h}");
                assert!(h["node"]["last_synced"].is_u64(), "{h}");
                break;
            }
            assert!(start.elapsed() < WAIT, "never in touch: {h}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// [WAL-8] through the service: a restored wallet's scan waits for a node still in its
    /// initial block download ([OPS-1]; regtest's genesis is years old, so a node with nothing
    /// else is in it, and the first block mined now ends it), and an address request never
    /// waits for a long sync. Without the change the scan ended at once at height 0, before the
    /// node had caught up; and a `getnewaddress` made while the wallet was at the tip read when
    /// its sync started, with that sync still going (the node grew, and each block takes 7 s
    /// through the proxy), waited for the whole sync instead of being refused at once.
    #[test]
    fn a_restore_waits_for_the_node_and_an_address_request_never_waits_for_a_long_sync() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let words = |b: u8| {
            ltr_wallet::Mnemonic::from_entropy(&[b; 32])
                .phrase()
                .to_owned()
        };
        let to = ltr_consensus::testkit::TestKey::new(9).lock();

        let c = Walletd::start(&node, &tmp.path().join("c"));
        c.ok(
            "createwallet",
            &json!({ "password": PW, "mnemonic": words(81) }),
        );
        c.wait_for("the node's tip", |i| i["synced_height"] == json!(0));
        // Several syncs at that tip (one every 100 ms): still scanning, the node is behind.
        std::thread::sleep(Duration::from_secs(1));
        let info = c.info();
        assert_eq!(info["restore_scanning"], json!(true), "{info}");
        let (code, msg) = super::refused(c.call("getnewaddress", &json!([])));
        assert_eq!(code, -8);
        assert!(msg.contains("caught up with the network"), "{msg}");
        node.node.generate(1, &to, 10_000_000).unwrap();
        let info = c.wait_synced(1);
        // Nothing was used: indexes 0 to 18 are from before the restore.
        assert_eq!(info["pre_restore_receive_end"], json!(19), "{info}");
        c.ok("getnewaddress", &json!([]));

        // A restore through the slow proxy, whose sync starts with the node at height 1; the
        // node then grows to 3, so the sync goes on after the wallet reaches height 1.
        let proxy = Proxy::start(&node.url);
        proxy.slow_blocks.store(true, Ordering::SeqCst);
        let d = Walletd::start_via(&node, &proxy.url, &tmp.path().join("d"), &[]);
        d.ok(
            "createwallet",
            &json!({ "password": PW, "mnemonic": words(82) }),
        );
        d.wait_for("the sync to start", |i| i["node_height"] == json!(1));
        node.node.generate(2, &to, 10_000_000).unwrap();
        d.wait_for("height 1", |i| i["synced_height"] == json!(1));
        let start = Instant::now();
        let (code, _) = super::refused(d.call("getnewaddress", &json!([])));
        let took = start.elapsed();
        assert_eq!(code, -8);
        assert!(
            took < Duration::from_secs(4),
            "waited {took:?} for the sync"
        );
        let info = d.info();
        assert!(info["synced_height"].as_u64().unwrap() < 3, "{info}");
        proxy.slow_blocks.store(false, Ordering::SeqCst);
        d.wait_synced(3);
        d.ok("getnewaddress", &json!([]));
    }

    /// A reorganisation that puts the payment in the replacing block changes nothing the
    /// receiver was told, so no event goes out: the scan never looks at the wallet while a sync
    /// has rolled the old block back and is still fetching the new one (made to take 7 s here,
    /// longer than the 5 s between scans).
    #[test]
    fn a_reorganisation_that_keeps_the_payment_sends_nothing() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let (a, a_addr) = payer(&node, &tmp.path().join("payer"));
        let rx = Receiver::start(200);
        let proxy = Proxy::start(&node.url);
        let b = Walletd::start_via(
            &node,
            &proxy.url,
            &tmp.path().join("payee"),
            &with_webhook(&rx),
        );
        b.ok("createwallet", &json!({ "password": PW }));
        b.wait_synced(101);
        let inv = b.ok("createinvoice", &json!(["1.5"]));
        a.ok("send", &json!([inv["address"], "1.5"]));
        rx.wait_for("the pending event", |h| !h.is_empty());
        node.mine(1, &a_addr);
        b.wait_synced(102);
        let hooks = rx.wait_for("the paid event", |h| h.len() >= 2);
        assert_eq!(hooks[1].status(), &json!("paid"));

        // Block 102 is replaced by another holding the same payment. The wallet sees only the
        // finished swap (its requests wait meanwhile), then takes 7 s to fetch the new block.
        proxy.paused.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
        let h102 = node.node.state().chain.block_hash(102).unwrap();
        node.node.invalidate_block(h102).unwrap();
        let other = a
            .ok("getnewaddress", &json!([]))
            .as_str()
            .unwrap()
            .to_owned();
        node.mine(1, &other);
        assert_ne!(node.node.state().chain.block_hash(102).unwrap(), h102);
        proxy.slow_blocks.store(true, Ordering::SeqCst);
        proxy.paused.store(false, Ordering::SeqCst);
        b.wait_synced(101); // rolled back, the new block on its way
        b.wait_synced(102);
        std::thread::sleep(Duration::from_secs(6));
        assert_eq!(
            b.ok("getinvoice", &json!([inv["id"]]))["status"],
            json!("paid")
        );
        let after: Vec<Value> = rx.hooks()[2..].iter().map(|h| h.body.clone()).collect();
        assert!(after.is_empty(), "no event: {after:#?}");
    }

    /// A receiver that keeps refusing one invoice's event (404: it does not know the order)
    /// holds back only that invoice's events: another invoice's go at once.
    #[test]
    fn a_refused_event_holds_back_only_its_own_invoice() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        let node = TestNode::start(&tmp.path().join("node"));
        let (a, _) = payer(&node, &tmp.path().join("payer"));
        let rx = Receiver::start(200);
        let b = Walletd::start_with(&node, &tmp.path().join("payee"), &with_webhook(&rx));
        b.ok("createwallet", &json!({ "password": PW }));
        b.wait_synced(101);
        // Its expiry is its first event; the receiver refuses it.
        let refused = b.ok("createinvoice", &json!(["1", null, null, 1]));
        rx.refuse(Some(&refused["id"]));
        let other = b.ok("createinvoice", &json!(["2"]));
        rx.wait_for("the refused event tried twice", |h| {
            h.iter()
                .filter(|x| x.body["invoice"]["id"] == refused["id"])
                .count()
                >= 2
        });
        a.ok("send", &json!([other["address"], "2"]));
        let hooks = rx.wait_for("the other invoice's event", |h| {
            h.iter().any(|x| x.body["invoice"]["id"] == other["id"])
        });
        let first = hooks
            .iter()
            .find(|x| x.body["invoice"]["id"] == other["id"])
            .unwrap();
        assert_eq!(first.status(), &json!("pending"));
        assert_eq!(first.attempt(), 1);
        let info = b.ok("getwebhookinfo", &json!([]));
        assert_eq!(
            info["pending"],
            json!(1),
            "only the refused one waits: {info}"
        );
        assert_eq!(info["last_error"], json!("HTTP 404"), "{info}");
        // Once accepted, it is delivered too.
        rx.refuse(None);
        b.wait_for("an empty outbox", |_| {
            b.ok("getwebhookinfo", &json!([]))["pending"] == json!(0)
        });
        let expired = rx
            .hooks()
            .into_iter()
            .rfind(|x| x.body["invoice"]["id"] == refused["id"])
            .unwrap();
        assert_eq!(expired.status(), &json!("expired"));
        assert_eq!(expired.body["previous"]["status"], json!("unpaid"));
    }

    /// `--regtest-confirmations`: regtest's "everyday" step, one block otherwise, set higher to try
    /// what happens between the first confirmation and the last one asked for. `status` is `paid`
    /// from the first block on, as before; `confirmed` only with all of them. No other network
    /// takes the option.
    #[test]
    fn paid_is_told_apart_from_confirmed_and_only_regtest_sets_the_number() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        for network in ["main", "testnet"] {
            let out = Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
                .args(["--network", network, "--regtest-confirmations", "2"])
                .arg("--datadir")
                .arg(tmp.path().join(network))
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{network}: {err}");
            assert!(
                err.contains("--regtest-confirmations is for regtest only"),
                "{network}: {err}"
            );
        }
        let node = TestNode::start(&tmp.path().join("node"));
        let (a, a_addr) = payer(&node, &tmp.path().join("payer"));
        let rx = Receiver::start(200);
        let mut args = with_webhook(&rx);
        args.extend(["--regtest-confirmations".into(), "3".into()]);
        let b = Walletd::start_with(&node, &tmp.path().join("payee"), &args);
        b.ok("createwallet", &json!({ "password": PW }));
        b.wait_synced(101);
        let inv = b.ok("createinvoice", &json!({ "amount": "1.5" }));
        // More than asked: overpaid follows the same rule.
        a.ok("send", &json!([inv["address"], "1.6"]));
        rx.wait_for("the pending event", |h| !h.is_empty());
        // Each event before the next block: a slow machine sees two blocks at once.
        node.mine(1, &a_addr);
        rx.wait_for("the first confirmation", |h| h.len() == 2);
        node.mine(2, &a_addr);
        let hooks = rx.wait_for("all of them", |h| {
            h.iter().any(|x| x.body["confirmed"] == json!(true))
        });
        let told: Vec<(Value, Value, Value, Value)> = hooks
            .iter()
            .map(|h| {
                (
                    h.status().clone(),
                    h.body["confirmations"].clone(),
                    h.body["confirmations_needed"].clone(),
                    h.body["confirmed"].clone(),
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                (json!("pending"), json!(0), json!(3), json!(false)),
                (json!("overpaid"), json!(1), json!(3), json!(false)),
                (json!("overpaid"), json!(3), json!(3), json!(true)),
            ]
        );
        assert_eq!(hooks[2].body["meter"]["stage"], json!("everyday"));
    }

    #[test]
    fn webhook_urls_are_checked_before_the_service_starts() {
        // covers: [WAL-8]
        let tmp = tempfile::tempdir().unwrap();
        for (url, why) in [
            ("http://127.0.0.1:9/hook", "--webhook-allow-private"),
            ("http://localhost:9/hook", "--webhook-allow-private"),
            ("http://[::1]:9/hook", "--webhook-allow-private"),
            ("http://10.0.0.5/hook", "--webhook-allow-private"),
            ("http://169.254.169.254/latest", "--webhook-allow-private"),
            ("ftp://example.com/hook", "http:// or https://"),
            ("http://user:secret@example.com/", "user name or password"),
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
                .args(["--network", "regtest", "--datadir"])
                .arg(tmp.path())
                .args(["--webhook-url", url])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{url}");
            assert!(err.contains(why), "{url}: {err}");
            assert!(!err.contains("secret@"), "{err}");
        }
        // The flag that allows private targets needs a URL.
        let out = Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
            .args(["--network", "regtest", "--webhook-allow-private"])
            .output()
            .unwrap();
        assert!(!out.status.success());
    }
}

/// A shop hands out an address for every order, paid or not. A restore from the words looks through
/// 100 unused ones in a row: once an address past that is out, `getwalletinfo` gives the window a
/// restore has to use, and the log says it once. Orders go on as before.
#[test]
fn the_window_a_restore_needs_is_told_when_many_orders_stay_unpaid() {
    // covers: [WAL-5]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let w = Walletd::start(&node, &tmp.path().join("shop"));
    w.ok("createwallet", &json!({ "password": PW }));
    w.ok("unlock", &json!([PW, 600]));
    let mut last = Value::Null;
    let mut orders = |n: u32| {
        for _ in 0..n {
            last = w.ok("createinvoice", &json!({ "amount": "1" }))["address"].clone();
        }
        last.as_str().unwrap().to_owned()
    };
    let hundredth = orders(100);
    let info = w.ok("getwalletinfo", &json!([]));
    assert_eq!(info["next_index"]["receive"], json!(100));
    assert_eq!(info["restore_gap"], Value::Null, "within the window");
    assert!(info.as_object().unwrap().contains_key("restore_gap"));
    orders(1);
    let info = w.ok("getwalletinfo", &json!([]));
    assert_eq!(info["restore_gap"], json!(200), "{info}");
    w.wait_for("the log line", |_| {
        w.log_text().contains("rescan --gap 200")
    });
    // Orders go on, and the log does not say it again.
    orders(30);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(w.log_text().matches("rescan --gap").count(), 1);
    // The hundredth address is paid: a restore finds it, and 100 more after it.
    node.mine(1, &hundredth);
    w.wait_synced(1);
    let info = w.ok("getwalletinfo", &json!([]));
    assert_eq!(info["restore_gap"], Value::Null, "{info}");
}

/// `ltr-wallet-cli` with the given environment; its output, whether it succeeded or not.
fn cli_raw(args: &[&str], password: Option<&str>) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"));
    c.args(args)
        .env_remove("LTR_WALLET_PASSWORD")
        .stdin(Stdio::null());
    if let Some(pw) = password {
        c.env("LTR_WALLET_PASSWORD", pw);
    }
    c.output().unwrap()
}

/// Message signatures ([WAL-11]) through the service, the CLI and the node; the health check;
/// the CSV history; a reorganisation event; the rescue drill; and where the password comes from.
#[test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one scenario, read top to bottom
fn messages_health_history_events_and_the_rescue_drill() {
    // covers: [WAL-11]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let dir = tmp.path().join("w");
    let mut w = Walletd::start(&node, &dir);
    let created = w.ok("createwallet", &json!({ "password": PW }));
    let words = created["mnemonic"].as_str().unwrap().to_owned();
    let addr = w
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    let other = w
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &addr);
    w.wait_synced(101);
    let port = w.port.to_string();
    let walletdir = dir.display().to_string();

    // Sign through the service, check through the service, the CLI (offline) and the node.
    let text = "Lataris, 7 December.\nTwo lines, ünïcödé.";
    w.ok("unlock", &json!({ "password": PW }));
    let sig = w.ok("signmessage", &json!([addr, text]));
    let sig = sig.as_str().unwrap();
    assert_eq!(
        w.ok("verifymessage", &json!([addr, sig, text])),
        json!(true)
    );
    assert_eq!(
        w.ok("verifymessage", &json!([addr, sig, format!("{text} ")])),
        json!(false),
        "every byte counts"
    );
    assert_eq!(
        w.ok("verifymessage", &json!([other, sig, text])),
        json!(false)
    );
    let (code, _) = refused(w.call("verifymessage", &json!([addr, "AAAA", text])));
    assert_eq!(code, -8);
    let (code, _) = refused(w.call("verifymessage", &json!(["lt1nope", sig, text])));
    assert_eq!(code, -5);
    let theirs = Address::from_lock(&ltr_consensus::testkit::TestKey::new(9).lock(), NET)
        .unwrap()
        .to_string();
    assert!(w.call("signmessage", &json!([theirs, text])).is_err());
    let node_rpc = Client::with_cookie(
        &node.url,
        &node.node.dir().join(".cookie"),
        Duration::from_secs(60),
    );
    assert_eq!(
        node_rpc
            .request("verifymessage", &json!([addr, sig, text]))
            .unwrap(),
        json!(true),
        "the node checks it without a wallet"
    );
    assert_eq!(
        node_rpc
            .request("verifymessage", &json!([addr, sig, "another"]))
            .unwrap(),
        json!(false)
    );
    let ok = cli(&["message", "verify", &addr, sig, "-"], Some(text));
    assert!(ok.starts_with("valid"), "{ok}");
    let bad = cli_raw(
        &[
            "--network",
            "regtest",
            "message",
            "verify",
            &addr,
            sig,
            "other",
        ],
        None,
    );
    assert!(!bad.status.success());
    let from_cli = cli(
        &[
            "--walletdir",
            &walletdir,
            "message",
            "sign",
            &addr,
            text,
            "--rpcport",
            &port,
        ],
        None,
    );
    assert_eq!(
        w.ok("verifymessage", &json!([addr, from_cli, text])),
        json!(true)
    );
    w.ok("lock", &json!([]));
    let (code, _) = refused(w.call("signmessage", &json!([addr, text])));
    assert_eq!(code, -13, "locked");

    // Health: honest about what it is; the backup reminder until a restore test matches.
    let h = w.ok("getwallethealth", &json!([]));
    assert!(
        h["note"].as_str().unwrap().contains("not a guarantee"),
        "{h}"
    );
    assert_eq!(h["backup"]["last_verified"], Value::Null);
    assert_eq!(h["backup"]["check_due"], json!(true));
    assert!(h["keys"]["receive_left"].as_u64().unwrap() > 0);
    assert_eq!(h["keys"]["can_derive_more"], json!(true));
    assert_eq!(h["unconfirmed"]["over_24h"], json!([]));
    assert_eq!(h["webhooks"]["failed"], json!(0));
    assert_eq!(h["recent_reorgs"], json!([]));
    assert!(
        h["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f.as_str().unwrap().contains("never been checked")),
        "{h}"
    );
    let t = w.ok("testrestore", &json!({ "words": words }));
    assert_eq!(t["matches"], json!(true));
    let h = w.ok("getwallethealth", &json!([]));
    assert!(h["backup"]["last_verified"].is_u64(), "{h}");
    assert_eq!(h["backup"]["days_since"], json!(0));
    assert_eq!(h["backup"]["check_due"], json!(false));
    let printed = cli(
        &["--walletdir", &walletdir, "health", "--rpcport", &port],
        None,
    );
    assert!(printed.contains("not a guarantee"), "{printed}");

    // The history as CSV: text over RPC, a new 0600 file from the CLI, never over a file.
    let csv = w.ok("exporttransactions", &json!([]));
    let csv = csv.as_str().unwrap();
    let lines: Vec<&str> = csv.split("\r\n").filter(|l| !l.is_empty()).collect();
    assert_eq!(
        lines[0],
        "time,txid,kind,amount,fee,confirmations,label,address"
    );
    assert_eq!(lines.len(), 1 + 101);
    assert!(
        lines[1].contains(",\"mined\",50.00000000,,1,"),
        "{}",
        lines[1]
    );
    let file = tmp.path().join("history.csv");
    let file_s = file.display().to_string();
    let args = [
        "--network",
        "regtest",
        "--walletdir",
        &walletdir,
        "export-transactions",
        &file_s,
        "--rpcport",
        &port,
    ];
    let out = cli_raw(&args, None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("\u{FEFF}{csv}"),
        "the file starts with a UTF-8 byte order mark, for spreadsheets"
    );
    // The file is private to its owner: mode 0600 (Windows: an ACL, which `ltr-windows` tests).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(
        !cli_raw(&args, None).status.success(),
        "not over an existing file"
    );

    // A reorganisation that takes the wallet's coinbases at 100 and 101 out is an event.
    let h100 = node.node.state().chain.block_hash(100).unwrap();
    node.node.invalidate_block(h100).unwrap();
    node.mine(3, &theirs);
    w.wait_synced(102);
    let events = w.ok("listwalletevents", &json!([]));
    assert_eq!(events.as_array().unwrap().len(), 1, "{events}");
    let e = &events[0];
    assert_eq!(e["kind"], json!("reorg"));
    assert_eq!(e["fork_height"], json!(99));
    assert_eq!(e["blocks"], json!(2));
    let heights: Vec<u64> = e["txs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["height_before"].as_u64().unwrap())
        .collect();
    assert_eq!(heights, [100, 101]);
    let h = w.ok("getwallethealth", &json!([]));
    assert_eq!(h["recent_reorgs"].as_array().unwrap().len(), 1);
    let printed = cli(
        &["--walletdir", &walletdir, "events", "--rpcport", &port],
        None,
    );
    assert!(printed.contains("\"reorg\""), "{printed}");
    // Kept across a restart. An event is a record of what the reorganisation took out; `status` and
    // `confirmations` of each transaction are where it stands now (docs/WALLET.md), so they are not part
    // of the record and are checked on their own. The two coinbases were orphaned: no mempool holds them,
    // so once a sync round has done its mempool step (a step after the blocks, which `synced_height`
    // does not wait for) both read "dropped", and stay so across the restart.
    let stored = |events: &Value| -> Value {
        let mut v = events.clone();
        for e in v.as_array_mut().unwrap() {
            for t in e["txs"].as_array_mut().unwrap() {
                let t = t.as_object_mut().unwrap();
                t.remove("status");
                t.remove("confirmations");
            }
        }
        v
    };
    let all_dropped = |events: &Value| {
        events[0]["txs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["status"] == json!("dropped") && t["confirmations"] == json!(0))
    };
    let wait_dropped = |w: &Walletd| -> Value {
        let start = Instant::now();
        loop {
            let now = w.ok("listwalletevents", &json!([]));
            if all_dropped(&now) {
                return now;
            }
            assert!(
                start.elapsed() < WAIT,
                "the orphaned coinbases never read dropped: {now}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let events = wait_dropped(&w);
    w.stop();
    w.spawn();
    let after = w.ok("listwalletevents", &json!([]));
    assert_eq!(stored(&after), stored(&events), "the record is kept");
    wait_dropped(&w);

    // The rescue drill: offline, on the wallet directory, refused on main.
    let coin = w.ok("listunspent", &json!([]))[0].clone();
    let outpoint = format!("{}:{}", coin["txid"].as_str().unwrap(), coin["vout"]);
    w.stop();
    let out = cli_raw(
        &[
            "--network",
            "regtest",
            "--walletdir",
            &walletdir,
            "rescue-drill",
            &outpoint,
        ],
        Some(PW),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let d: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(d["drill"].as_str().unwrap().contains("dormant"), "{d}");
    assert!(
        d["warning"].as_str().unwrap().contains("Never reveal"),
        "{d}"
    );
    assert_eq!(d["xi"].as_str().unwrap().len(), 64);
    assert!(
        d["reveal_output"]["program"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{}0000000000", hex::encode("LTRX")))
    );
    assert!(
        d["commitment_output"]["program"]
            .as_str()
            .unwrap()
            .starts_with(&hex::encode("LTRR"))
    );
    assert!(
        d["reference_vectors"]
            .as_str()
            .unwrap()
            .starts_with("5 cases")
    );
    let main = cli_raw(
        &[
            "--network",
            "main",
            "--walletdir",
            &walletdir,
            "rescue-drill",
            &outpoint,
        ],
        Some(PW),
    );
    assert!(!main.status.success());
    assert!(String::from_utf8_lossy(&main.stderr).contains("refused on main"));

    // No password from the environment or a file, and no terminal: an error, never a hang,
    // and never a password argument.
    let out = cli_raw(
        &[
            "--network",
            "regtest",
            "--walletdir",
            &walletdir,
            "rescue-drill",
            &outpoint,
        ],
        None,
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("set LTR_WALLET_PASSWORD"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = cli_raw(
        &[
            "--network",
            "regtest",
            "--password",
            PW,
            "--walletdir",
            &walletdir,
            "create",
        ],
        None,
    );
    assert!(!out.status.success(), "there is no --password");
}

/// Savings accounts ([WAL-12], ADR 0016) through the service: on regtest a hybrid lock to
/// receive into, a migration (dry run, then run), the savings balance, a spend from savings and
/// the PSLT's view of the new kinds; savings addresses (ADR 0020) handed out, validated and paid
/// by another wallet; on devnet every savings method and address refused with the reason.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn savings_on_regtest_and_refused_on_devnet() {
    // covers: [WAL-12] [ADDR-1]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let a = Walletd::start(&node, &tmp.path().join("a"));
    a.ok("createwallet", &json!({ "password": PW }));
    let b = Walletd::start(&node, &tmp.path().join("b"));
    b.ok("createwallet", &json!({ "password": PW }));
    let a_addr = a
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    let b_addr = b
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &a_addr);
    a.wait_synced(101);

    let info = a.ok("getsavingsinfo", &json!([]));
    assert_eq!(info["available"], json!(true), "{info}");
    assert_eq!(info["recommended"], json!("hybrid"));
    assert_eq!(info["activation_height"], json!(0));
    assert!(
        info["notice"]
            .as_str()
            .unwrap()
            .contains("Not for real funds")
    );
    let lock = a.ok("getsavingslock", &json!({}));
    assert_eq!(lock["kind"], json!("hybrid"));
    assert_eq!(lock["version"], json!(4));
    assert_eq!(lock["program"].as_str().unwrap().len(), 64);
    assert_eq!(lock["path"], json!("m/205'/1'/2'/0'/0'"));
    assert_eq!(lock["ml_path"], json!("m/204'/1'/2'/0'/0'"));
    assert_eq!(
        a.ok("getsavingslock", &json!([])),
        lock,
        "the same until paid"
    );
    let p2slh = a.ok("getsavingslock", &json!({ "kind": "p2slh" }));
    assert_eq!(p2slh["version"], json!(3));
    let (code, msg) = refused(a.call("getsavingslock", &json!({ "kind": "p2pqh" })));
    assert_eq!(code, -8, "{msg}");

    // Savings addresses (ADR 0020, option A): `rlt1y…` and `rlt1r…`, active on regtest.
    let hybrid_addr = lock["address"].as_str().unwrap().to_owned();
    assert!(hybrid_addr.starts_with("rlt1y"), "{lock}");
    assert!(
        p2slh["address"].as_str().unwrap().starts_with("rlt1r"),
        "{p2slh}"
    );
    let mine = a.ok("validateaddress", &json!([hybrid_addr]));
    assert_eq!(mine["valid"], json!(true), "{mine}");
    assert_eq!(mine["kind"], json!("p2hyb"));
    assert_eq!(mine["savings"], json!(true));
    assert_eq!(mine["mine"], json!(true));
    assert_eq!(mine["path"], lock["path"]);
    let theirs = b.ok("validateaddress", &json!([hybrid_addr]));
    assert_eq!(
        (&theirs["valid"], &theirs["mine"]),
        (&json!(true), &json!(false)),
        "{theirs}"
    );
    let plain = a.ok("validateaddress", &json!([a_addr]));
    assert_eq!(
        (&plain["kind"], &plain["savings"]),
        (&json!("p2pqh"), &json!(false))
    );
    let fresh = a.ok("getnewaddress", &json!({ "kind": "hybrid" }));
    let fresh = fresh.as_str().unwrap();
    assert!(
        fresh.starts_with("rlt1y") && fresh != hybrid_addr,
        "{fresh}"
    );
    let fresh_slh = a.ok("getnewaddress", &json!({ "label": "slh", "kind": "p2slh" }));
    assert!(fresh_slh.as_str().unwrap().starts_with("rlt1r"));
    assert_eq!(
        a.ok("validateaddress", &json!([fresh_slh]))["label"],
        json!("slh")
    );
    for params in [
        json!({ "kind": "hybrid", "change": true }),
        json!({ "kind": "p2wpkh" }),
    ] {
        let (code, msg) = refused(a.call("getnewaddress", &params));
        assert_eq!(code, -8, "{params}: {msg}");
    }

    // The dry run (the default) shows the plan and moves nothing.
    let plan = a.ok("migrate", &json!({ "fee_rate": 2 }));
    assert_eq!(plan["dry_run"], json!(true), "{plan}");
    assert_eq!(plan["target"], json!("hybrid"));
    assert_eq!(plan["batches"].as_array().unwrap().len(), 1);
    assert_eq!(plan["batches"][0]["count"], json!(2));
    assert_eq!(plan["due_now"], json!(1));
    assert_eq!(plan["skipped_waiting"], json!(99));
    // The two reasons to leave a coin are told apart, and the plan says what it links on chain.
    assert_eq!(plan["skipped_dust"], json!([]));
    assert_eq!(plan["skipped_small"], json!([]));
    let privacy = plan["privacy"].as_str().unwrap_or_default();
    assert!(privacy.contains("belong to one"), "{plan}");
    let total_output = units(&plan, "total_output");
    assert_eq!(
        units(&plan, "total_input"),
        total_output + units(&plan, "total_fee")
    );
    assert_eq!(units(&a.balances(), "confirmed"), 100 * 100_000_000);

    // A wallet created over the API starts locked: a run needs it unlocked.
    let (code, _) = refused(a.call("migrate", &json!({ "dry_run": false, "fee_rate": 2 })));
    assert_eq!(code, -13);
    a.ok("unlock", &json!([PW, 600]));
    // Review finding L12: a run executes exactly the plan shown, or nothing. A plan of other
    // coins (or at another rate) than the one computed now is refused, and sends nothing.
    let shown: Vec<Value> = plan["batches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["coins"].clone())
        .collect();
    let mut other = shown.clone();
    other[0] = json!([format!("{}:0", "00".repeat(32))]);
    let (code, msg) = refused(a.call(
        "migrate",
        &json!({ "dry_run": false, "fee_rate": 2, "expect_batches": other }),
    ));
    assert_eq!(code, -8, "{msg}");
    assert!(msg.starts_with("the plan changed"), "{msg}");
    assert_eq!(
        units(&a.balances(), "confirmed"),
        100 * 100_000_000,
        "nothing sent"
    );
    let run = a.ok(
        "migrate",
        &json!({ "dry_run": false, "fee_rate": 2, "expect_batches": shown }),
    );
    assert_eq!(run["sent"].as_array().unwrap().len(), 1, "{run}");
    assert_eq!(run["schedule"], Value::Null);
    assert_eq!(units(&run, "total_output"), total_output);
    node.mine(1, &b_addr);
    a.wait_synced(102);
    let bal = a.balances();
    assert_eq!(units(&bal["savings"], "confirmed"), total_output, "{bal}");
    let info = a.ok("getsavingsinfo", &json!([]));
    assert_eq!(info["coins"], json!(1));
    assert_eq!(units(&info["balances"], "confirmed"), total_output);
    let coin = a
        .ok("listunspent", &json!([]))
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["kind"] == json!("hybrid"))
        .cloned()
        .unwrap();
    assert!(
        coin["address"].as_str().unwrap().starts_with("rlt1y"),
        "a savings address where active (ADR 0020): {coin}"
    );
    assert!(
        coin["path"]
            .as_str()
            .unwrap()
            .starts_with("m/205'/1'/2'/0'/")
    );
    assert!(
        coin["lock"].as_str().unwrap().starts_with("0420"),
        "version 4, 32 bytes"
    );

    // Spend from savings: the coin named, its change back to a hybrid lock.
    let outpoint = coin["outpoint"].as_str().unwrap().to_owned();
    let pslt = a.ok(
        "createpslt",
        &json!({ "outputs": { b_addr.clone(): "10" }, "fee_rate": 2, "inputs": [outpoint] }),
    );
    let decoded = a.ok("decodepslt", &json!([pslt["pslt"]]));
    assert_eq!(decoded["inputs"][0]["kind"], json!("hybrid"), "{decoded}");
    let change = decoded["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["kind"] == json!("hybrid"))
        .cloned()
        .unwrap();
    assert_eq!(change["mine"], json!("change"));
    assert!(
        change["address"].as_str().unwrap().starts_with("rlt1y"),
        "{change}"
    );
    assert!(change["lock"].as_str().unwrap().starts_with("0420"));
    let sent = a.ok(
        "send",
        &json!({ "address": b_addr, "amount": "10", "fee_rate": 2, "inputs": [coin["outpoint"]] }),
    );
    assert!(sent["txid"].is_string(), "{sent}");
    node.mine(1, &b_addr);
    b.wait_synced(103);
    a.wait_synced(103);
    assert_eq!(units(&b.balances(), "confirmed"), 10 * 100_000_000);
    let bal = a.balances();
    assert!(
        units(&bal["savings"], "confirmed") < total_output - 10 * 100_000_000,
        "{bal}"
    );
    assert!(units(&bal["savings"], "confirmed") > total_output - 11 * 100_000_000);

    // Another wallet pays the savings address: below the hybrid dust limit refused ([POL-3]),
    // one LTR accepted and counted as savings.
    let savings_before = units(&bal["savings"], "confirmed");
    b.ok("unlock", &json!([PW, 600]));
    let (code, msg) = refused(b.call(
        "send",
        &json!({ "address": hybrid_addr, "amount": "0.00009999", "fee_rate": 2, "allow_uneconomic": true }),
    ));
    assert_eq!(code, -8, "{msg}");
    assert!(msg.contains("dust limit of 10000 units"), "{msg}");
    let paid = b.ok(
        "send",
        &json!({ "address": hybrid_addr, "amount": "1", "fee_rate": 2 }),
    );
    assert!(paid["txid"].is_string(), "{paid}");
    node.mine(1, &b_addr);
    a.wait_synced(104);
    assert_eq!(
        units(&a.balances()["savings"], "confirmed"),
        savings_before + 100_000_000
    );

    // Devnet: P2SLH and hybrid outputs are not active there, and the service says so.
    let dev_node = TestNode::start_on(&tmp.path().join("devnode"), Network::Devnet);
    let d = Walletd::start(&dev_node, &tmp.path().join("dev"));
    d.ok("createwallet", &json!({ "password": PW }));
    let info = d.ok("getsavingsinfo", &json!([]));
    assert_eq!(info["available"], json!(false));
    assert_eq!(info["activation_height"], Value::Null);
    assert!(
        info["reason"]
            .as_str()
            .unwrap()
            .contains("not active on devnet"),
        "{info}"
    );
    // A devnet savings address: refused by validateaddress, getnewaddress and send.
    let dev_savings = Address::parse_active(&hybrid_addr, ltr_primitives::ActiveVersions::SAVINGS)
        .unwrap()
        .lock();
    let dev_savings = Address::from_lock_active(
        &dev_savings,
        Network::Devnet,
        ltr_primitives::ActiveVersions::SAVINGS,
    )
    .unwrap()
    .to_string();
    assert!(dev_savings.starts_with("tlt1y"));
    let v = d.ok("validateaddress", &json!([dev_savings]));
    assert_eq!(v["valid"], json!(false), "{v}");
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("savings outputs are not active on devnet"),
        "{v}"
    );
    let (code, msg) = refused(d.call("send", &json!({ "address": dev_savings, "amount": "1" })));
    assert_eq!(code, -5, "{msg}");
    for (method, params) in [
        ("getsavingslock", json!({})),
        ("getnewaddress", json!({ "kind": "hybrid" })),
        ("migrate", json!({})),
        ("migrate", json!({ "dry_run": false })),
    ] {
        let (code, msg) = refused(d.call(method, &params));
        assert_eq!(code, -8, "{method}: {msg}");
        assert!(
            msg.contains("not active on devnet") && msg.contains("regtest only"),
            "{method}: {msg}"
        );
    }
}

/// An encrypted wallet database through the service ([WAL-13]): created encrypted, refused while
/// locked, the sync waiting and catching up, a restart, and the migration commands both ways.
#[test]
fn an_encrypted_wallet_database_through_the_service() {
    // covers: [WAL-13]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let mut w = Walletd::start(&node, &tmp.path().join("w"));
    w.ok(
        "createwallet",
        &json!({ "password": PW, "encrypt_db": true }),
    );
    let info = w.info();
    assert_eq!(info["encrypted_db"], json!(true), "{info}");
    assert_eq!(info["db_locked"], json!(true), "{info}");
    // Locked: nothing that reads the database answers.
    let (code, msg) = refused(w.call("getnewaddress", &json!([])));
    assert_eq!(code, -13, "{msg}");
    assert!(msg.contains("encrypted"), "{msg}");
    w.ok("unlock", &json!([PW, 600]));
    let addr = w
        .ok("getnewaddress", &json!(["mining"]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(3, &addr);
    w.wait_synced(3);
    w.ok("lock", &json!([]));
    assert_eq!(refused(w.call("getbalances", &json!([]))).0, -13);
    // The sync waits while locked, and catches up after the unlock.
    node.mine(2, &addr);
    w.wait_for("the sync to wait for an unlock", |i| {
        i["sync_error"]
            .as_str()
            .is_some_and(|e| e.contains("encrypted"))
    });
    w.ok("unlock", &json!([PW, 600]));
    w.wait_synced(5);
    assert_eq!(w.ok("listlabels", &json!([]))[&addr], json!("mining"));

    // A restart opens it sealed.
    w.stop();
    w.spawn();
    assert_eq!(w.info()["db_locked"], json!(true));
    assert_eq!(refused(w.call("unlock", &json!(["wrong", 60]))).0, -14);
    w.ok("unlock", &json!([PW, 600]));
    w.wait_synced(5);

    // Back to plaintext: readable while locked, as before encryption existed.
    w.ok("decryptwalletdb", &json!([PW]));
    w.ok("lock", &json!([]));
    assert_eq!(w.info()["encrypted_db"], json!(false));
    w.ok("getbalances", &json!([]));
    // And encrypted again by the migration command.
    assert_eq!(refused(w.call("encryptwalletdb", &json!(["wrong"]))).0, -14);
    w.ok("encryptwalletdb", &json!([PW]));
    assert_eq!(w.info()["db_locked"], json!(true));
    assert_eq!(refused(w.call("getbalances", &json!([]))).0, -13);
    w.ok("unlock", &json!([PW, 600]));
    assert_eq!(w.ok("listlabels", &json!([]))[&addr], json!("mining"));

    // Offline, the CLI opens it sealed: `decode` and `sign` unlock it before looking at the
    // PSLT, so they recognise the change instead of calling it tampering.
    node.mine(100, &addr);
    w.wait_synced(105);
    let theirs = Address::from_lock(&ltr_consensus::testkit::TestKey::new(9).lock(), NET)
        .unwrap()
        .to_string();
    let unsigned = w.ok("createpslt", &json!([{ theirs: "1" }, 2]));
    let pslt = unsigned["pslt"].as_str().unwrap().to_owned();
    w.stop();
    let dir = w.dir.display().to_string();
    let shown = cli(&["--walletdir", &dir, "decode", &pslt], None);
    assert!(
        shown.contains("\"mine\": \"change\""),
        "the change is recognised: {shown}"
    );
    let signed = cli(&["--walletdir", &dir, "sign", "--yes", "-"], Some(&pslt));
    assert_ne!(cli(&["finalize", &signed], None), "", "complete");
    // Without a password at hand, `decode` still decodes, and does not match outputs.
    let out = cli_raw(
        &["--network", "regtest", "--walletdir", &dir, "decode", &pslt],
        None,
    );
    assert!(out.status.success());
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(!shown.contains("\"mine\""), "{shown}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("encrypted and locked"),
        "says why"
    );
}

/// Ask `w` for the work on top of `txid` until `f` holds.
fn wait_work(w: &Walletd, txid: &str, f: impl Fn(&Value) -> bool) -> Value {
    let start = Instant::now();
    loop {
        let v = w.ok("gettransactionwork", &json!([txid]));
        if f(&v) {
            return v;
        }
        assert!(start.elapsed() < WAIT, "timed out: {v}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// ADR 0014 and [WAL-8] through the service: the chain work on top of a payment (the explorer's
/// definitions, from the node's headers), and invoices after a restore from the words. Without
/// the change there was no `gettransactionwork`, and the restored wallet's first invoice took
/// the old unpaid invoice's address, so the late payment from the old link made it "paid".
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn the_work_on_top_of_a_payment_and_invoices_after_a_restore() {
    // covers: [WAL-8]
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let a = Walletd::start(&node, &tmp.path().join("payer"));
    a.ok("createwallet", &json!({ "password": PW }));
    let a_addr = a
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &a_addr);
    a.wait_synced(101);
    a.ok("unlock", &json!([PW, 600]));
    let b = Walletd::start(&node, &tmp.path().join("payee"));
    let words = b.ok("createwallet", &json!({ "password": PW }))["mnemonic"]
        .as_str()
        .unwrap()
        .to_owned();
    b.wait_synced(101);
    // Indexes 0, 1, 2: three invoices; 3: the Receive page.
    let paid = b.ok("createinvoice", &json!(["1"]));
    let old = b.ok("createinvoice", &json!(["1"]));
    b.ok("createinvoice", &json!(["1"]));
    b.ok("getreceiveaddress", &json!([]));
    let addr = |v: &Value| v["address"].as_str().unwrap().to_owned();

    // The work on top: nothing while the payment waits for a block.
    let txid = a.ok("send", &json!([addr(&paid), "1", 2]))["txid"]
        .as_str()
        .unwrap()
        .to_owned();
    b.wait_for("the payment in the mempool", |i| {
        units(&i["balances"], "unconfirmed") == 100_000_000
    });
    let pending = b.ok("gettransactionwork", &json!([txid]));
    assert_eq!(
        (
            &pending["status"],
            &pending["available"],
            &pending["blocks_on_top"],
            &pending["seconds_of_work"]
        ),
        (&json!("pending"), &json!(true), &json!(0), &json!(0)),
        "{pending}"
    );
    assert_eq!(pending["work_on_top"], json!("0".repeat(64)));
    assert_eq!(pending["source"], json!("node"));
    assert!(!pending.to_string().to_lowercase().contains("safe"));

    // In a block, then two more on it: the node's chain work from its block to the tip.
    node.mine(3, &a_addr);
    b.wait_synced(104);
    let work = wait_work(&b, &txid, |v| v["blocks_on_top"] == json!(3));
    let chain = |h: u32| {
        let st = node.node.state();
        let hash = st.chain.block_hash(h).unwrap();
        st.chain.entry(&hash).unwrap().chainwork
    };
    let expected = chain(104) - chain(101);
    assert_eq!(work["available"], json!(true), "{work}");
    assert_eq!(work["height"], json!(102));
    assert_eq!(
        work["work_on_top"],
        json!(hex::encode(expected.to_be_bytes::<32>()))
    );
    assert_eq!(work["work_on_top_hashes"], json!(expected.to_string()));
    assert_eq!(work["tip"]["height"], json!(104));
    // The rate as the explorer measures it: from block 1 (the window is longer than the chain)
    // to the tip, by block times; the seconds are the work at that rate, rounded down.
    let rate = &work["rate"];
    assert_eq!(rate["blocks"], json!(103), "{work}");
    let rate_work = chain(104) - chain(1);
    assert_eq!(rate["work"], json!(rate_work.to_string()));
    let times = |h: u32| {
        let st = node.node.state();
        let hash = st.chain.block_hash(h).unwrap();
        st.chain.entry(&hash).unwrap().header.time
    };
    let span = times(104) - times(1);
    assert_eq!(rate["seconds"], json!(span));
    let hashes: u128 = expected.to_string().parse().unwrap();
    let per: u128 = rate_work.to_string().parse().unwrap();
    let seconds = u64::try_from(hashes * u128::from(span) / per).unwrap();
    assert_eq!(work["seconds_of_work"], json!(seconds));
    // gettransaction carries the same figure.
    let tx = b.ok("gettransaction", &json!([txid]));
    assert_eq!(tx["work"]["work_on_top"], work["work_on_top"], "{tx}");
    assert!(tx.get("pre_restore_address").is_none(), "{tx}");
    // Not a wallet transaction.
    assert!(matches!(
        b.call("gettransactionwork", &json!(["00".repeat(32)])),
        Err(ClientError::Rpc { code: -5, .. })
    ));

    // A restore from the words: once its scan is done, it hands out none of the old addresses.
    let handed_out: Vec<Value> = b
        .ok("listreceiveaddresses", &json!([]))
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["address"].clone())
        .collect();
    assert_eq!(handed_out.len(), 4);
    let c = Walletd::start(&node, &tmp.path().join("restored"));
    c.ok(
        "createwallet",
        &json!({ "password": PW, "mnemonic": words }),
    );
    let info = c.wait_synced(104);
    // The last paid index is 0: 0 to 19 are from before the restore.
    assert_eq!(info["pre_restore_receive_end"], json!(20), "{info}");
    let new = c.ok("createinvoice", &json!(["1"]));
    let shown = c.ok("getreceiveaddress", &json!([]));
    for x in [json!(addr(&new)), shown] {
        assert!(!handed_out.contains(&x), "{x} handed out again");
    }
    let listed = c.ok("listreceiveaddresses", &json!([]));
    for x in listed.as_array().unwrap() {
        let before = x["index"].as_u64().unwrap() < 20;
        assert_eq!(x["pre_restore"] == json!(true), before, "{x}");
    }

    // A late payment from the old link, of exactly the new invoice's amount.
    let late = a.ok("send", &json!([addr(&old), "1", 2]))["txid"]
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(1, &a_addr);
    b.wait_synced(105);
    c.wait_synced(105);
    assert_eq!(invoice(&b, &old["id"])["status"], json!("paid"));
    let mine = invoice(&c, &new["id"]);
    assert_eq!(
        (&mine["status"], &mine["txids"]),
        (&json!("unpaid"), &json!([])),
        "never credited to the new invoice: {mine}"
    );
    // An ordinary receipt, to an address from before the restore.
    let listed = c.ok("listtransactions", &json!([]));
    let entry = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["txid"] == json!(late))
        .unwrap();
    assert_eq!(entry["pre_restore_address"], json!(true), "{entry}");
    assert_eq!(units(entry, "received"), 100_000_000);
    assert_eq!(
        c.ok("gettransaction", &json!([late]))["pre_restore_address"],
        json!(true)
    );
}

/// `restore --sheets` makes the same wallet as the words from any two of three sheets (SPEC
/// [WAL-16]), read from standard input one per line; a damaged sheet is named and nothing is made.
#[test]
fn the_command_line_restores_from_split_recovery_words() {
    // covers: [WAL-16]
    let tmp = tempfile::tempdir().unwrap();
    let path = |name: &str| tmp.path().join(name).to_str().unwrap().to_owned();
    let m = ltr_wallet::Mnemonic::generate().unwrap();
    let set = ltr_wallet::split::split_mnemonic(&m, 2, 3).unwrap();
    cli(
        &["--walletdir", &path("words"), "restore"],
        Some(m.phrase()),
    );
    let given = format!("\n{}\n\n  {}  \n", set[2].as_str(), set[0].as_str());
    cli(
        &["--walletdir", &path("sheets"), "restore", "--sheets"],
        Some(&given),
    );
    let first = |dir: &str| -> Value {
        let out = cli(&["--walletdir", dir, "addresses", "--count", "3"], None);
        serde_json::from_str::<Value>(&out).unwrap()["addresses"].clone()
    };
    assert_eq!(first(&path("words")), first(&path("sheets")));
    let mut words: Vec<&str> = set[1].split(' ').collect();
    words[9] = "notaword";
    let damaged = format!("{}\n{}\n", set[0].as_str(), words.join(" "));
    let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"))
        .args(["--network", "regtest", "--walletdir", &path("damaged")])
        .args(["restore", "--sheets"])
        .env("LTR_WALLET_PASSWORD", PW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(damaged.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("sheet 2: word 10"), "{err}");
    assert!(!tmp.path().join("damaged").join("wallet.ltw").exists());
}

/// The command line's new wallets meet the password floor before the words are asked for, and
/// `--network testnet` is the test network (identifier `devnet`, addresses `tlt1…`).
#[test]
fn the_command_line_refuses_a_short_new_password_and_knows_testnet() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("w");
    let dir_arg = dir.to_str().unwrap();
    for command in ["create", "restore"] {
        let out = cli_raw(
            &["--network", "regtest", "--walletdir", dir_arg, command],
            Some("ninechars"),
        );
        assert!(!out.status.success(), "{command}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("Use at least 10 characters."),
            "{command}: {err}"
        );
        assert!(!dir.join("wallet.ltw").exists());
    }
    let out = cli_raw(
        &["--network", "testnet", "--walletdir", dir_arg, "create"],
        Some("tencharsok"),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The same wallet, under either name.
    for name in ["testnet", "devnet"] {
        let out = cli_raw(
            &[
                "--network",
                name,
                "--walletdir",
                dir_arg,
                "addresses",
                "--count",
                "1",
            ],
            Some("tencharsok"),
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            v["addresses"][0]["address"]
                .as_str()
                .unwrap()
                .starts_with("tlt1"),
            "{v}"
        );
    }
    let out = cli_raw(&["--network", "Testnet", "addresses"], None);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("expected main, testnet or regtest"), "{err}");
}

/// Everyday features through the service: send everything, cancel a pending payment, search the
/// history, the people paid before.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn everyday_send_everything_cancel_search_and_recipients() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let a = Walletd::start(&node, &tmp.path().join("a"));
    a.ok("createwallet", &json!({ "password": PW }));
    let a_addr = a
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &a_addr);
    a.wait_synced(101);
    let b = Walletd::start(&node, &tmp.path().join("b"));
    b.ok("createwallet", &json!({ "password": PW }));
    let b_addr = b
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    b.wait_synced(101);
    a.ok("unlock", &json!([PW, 600]));

    // Pay B, then cancel that payment: it goes back to A, B never gets it.
    let sent = a.ok("send", &json!([b_addr, "3", 2]));
    let txid = sent["txid"].as_str().unwrap().to_owned();
    assert_eq!(a.ok("listrecipients", &json!([])), json!([b_addr]));
    let built = a.ok("createcancelpslt", &json!([txid, 6]));
    let decoded = a.ok("decodepslt", &json!([built["pslt"]]));
    assert_eq!(decoded["outputs"].as_array().unwrap().len(), 1, "{decoded}");
    assert_eq!(decoded["outputs"][0]["mine"], json!("change"), "{decoded}");
    assert!(matches!(
        a.call("cancelpayment", &json!([txid, 1])),
        Err(ClientError::Rpc { code: -8 | -4, .. })
    ));
    let cancelled = a.ok("cancelpayment", &json!([txid, 6]));
    assert_eq!(cancelled["replaces"], json!(txid));
    a.wait_for("the old payment to drop", |_| {
        a.ok("gettransaction", &json!([txid]))["status"] == json!("dropped")
    });
    assert_eq!(a.ok("listrecipients", &json!([])), json!([]));
    node.mine(1, &a_addr);
    a.wait_synced(102);
    assert_eq!(units(&b.balances(), "total"), 0);

    // Label a transaction; search by label, direction and amount.
    let new_txid = cancelled["txid"].as_str().unwrap();
    a.ok(
        "setlabel",
        &json!({ "ref": new_txid, "label": "Changed my mind" }),
    );
    let found = a.ok("listtransactions", &json!({ "query": "changed MY" }));
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found[0]["txid"], json!(new_txid));
    assert_eq!(found[0]["label"], json!("Changed my mind"));
    assert_eq!(
        a.ok("gettransaction", &json!([new_txid]))["label"],
        json!("Changed my mind")
    );
    let out = a.ok("listtransactions", &json!({ "direction": "out" }));
    assert_eq!(
        out.as_array().unwrap().len(),
        2,
        "the dropped one and its replacement: {out}"
    );
    let big = a.ok(
        "listtransactions",
        &json!({ "direction": "out", "min_amount": "1" }),
    );
    // Only the dropped payment moved 3 coins: its replacement cost the fee, nothing more.
    assert_eq!(big.as_array().unwrap().len(), 1, "{big}");
    assert_eq!(big[0]["txid"], json!(txid));
    assert_eq!(big[0]["status"], json!("dropped"));
    assert!(
        a.call("listtransactions", &json!({ "direction": "up" }))
            .is_err()
    );
    assert!(
        a.call("listtransactions", &json!({ "min_amount": "x" }))
            .is_err()
    );

    // Send everything: B gets the lot less the fee, A is left with nothing spendable.
    let built = a.ok("createsendallpslt", &json!([b_addr, 3]));
    let total = units(&a.balances(), "confirmed");
    assert_eq!(
        units(&built, "amount") + units(&built, "fee"),
        total,
        "{built}"
    );
    let all = a.ok("sendall", &json!([b_addr, 3]));
    assert_eq!(units(&all, "amount") + units(&all, "fee"), total, "{all}");
    b.wait_for("everything", |i| {
        units(&i["balances"], "unconfirmed") == units(&all, "amount")
    });
    assert_eq!(a.ok("listrecipients", &json!([])), json!([b_addr]));
    assert!(
        a.call("sendall", &json!([b_addr, 3])).is_err(),
        "nothing is left"
    );
    // The browser may build, never send in one call.
    for m in ["createsendallpslt", "createcancelpslt", "listrecipients"] {
        assert!(ltr_walletd::web::WEB_METHODS.contains(&m), "{m}");
    }
    for m in ["sendall", "cancelpayment", "sendmany"] {
        assert!(!ltr_walletd::web::WEB_METHODS.contains(&m), "{m}");
    }
    for mut x in [a, b] {
        x.stop();
    }
}

/// The reason of a refused call.
fn refused_reason(r: Result<Value, ClientError>) -> String {
    match r {
        Err(ClientError::Rpc { message, .. }) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_payment_repeated_under_its_request_id_pays_once() {
    // covers: finding X-1 (a payout repeated after a timeout paid twice): `send`, `sendmany` and
    // `sendall` with a request_id pay once, also for two calls at once, after a restart and a
    // rescan; the same id with other parameters is refused.
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let mut a = Walletd::start(&node, &tmp.path().join("a"));
    a.ok("createwallet", &json!({ "password": PW }));
    let a_addr = a
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(110, &a_addr);
    a.wait_synced(110);
    let b = Walletd::start(&node, &tmp.path().join("b"));
    b.ok("createwallet", &json!({ "password": PW }));
    let b_addr = b
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    a.ok("unlock", &json!([PW, 600]));
    let paid_to_b = |a: &Walletd| {
        a.ok(
            "listtransactions",
            &json!({ "count": 1000, "direction": "out" }),
        )
        .as_array()
        .unwrap()
        .len()
    };

    // send: the repeat answers the first transaction and sends nothing new.
    let pay =
        json!({ "address": b_addr, "amount": "1.5", "fee_rate": 2, "request_id": "payout-1" });
    let first = a.ok("send", &pay);
    let txid = first["txid"].as_str().unwrap().to_owned();
    let again = a.ok("send", &pay);
    assert_eq!(again["txid"], json!(txid), "{again}");
    assert_eq!(again["repeated"], json!(true));
    assert_eq!(paid_to_b(&a), 1);
    // The same id with another amount is refused, naming the first transaction.
    let other =
        json!({ "address": b_addr, "amount": "2", "fee_rate": 2, "request_id": "payout-1" });
    let e = a.call("send", &other).unwrap_err();
    assert!(
        matches!(&e, ClientError::Rpc { code: -8, message } if message.contains(&txid)),
        "{e:?}"
    );
    assert!(
        refused_reason(a.call(
            "send",
            &json!({ "address": b_addr, "amount": "1", "request_id": "no spaces" })
        ))
        .contains("request_id")
    );
    assert_eq!(paid_to_b(&a), 1);

    // sendmany: two calls at once with one id make one payment.
    let many = json!({ "outputs": { b_addr.clone(): "0.7" }, "request_id": "batch-7" });
    let answers: Vec<Value> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..2)
            .map(|_| s.spawn(|| a.ok("sendmany", &many)))
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(answers[0]["txid"], answers[1]["txid"], "{answers:?}");
    assert_eq!(paid_to_b(&a), 2);

    // After a restart (killed, not stopped) and after a rescan: the same answer, nothing new.
    a.kill9();
    a.spawn();
    a.wait_synced(110);
    a.ok("unlock", &json!([PW, 600]));
    assert_eq!(a.ok("send", &pay)["txid"], json!(txid));
    a.ok("rescan", &json!([]));
    a.wait_synced(110);
    assert_eq!(a.ok("send", &pay)["txid"], json!(txid));
    assert_eq!(a.ok("sendmany", &many)["txid"], answers[0]["txid"]);
    assert_eq!(paid_to_b(&a), 2);

    // sendall, positionally (request_id at position 9): once.
    let all = json!([
        b_addr, 2, null, null, null, null, null, null, null, "sweep-1"
    ]);
    let swept = a.ok("sendall", &all);
    let again = a.ok("sendall", &all);
    assert_eq!(again["txid"], swept["txid"]);
    assert_eq!(again["amount"], swept["amount"]);
    assert_eq!(paid_to_b(&a), 3);
    node.mine(1, &a_addr);
    a.wait_synced(111);
    // Confirmed: still the same answer.
    assert_eq!(a.ok("sendall", &all)["txid"], swept["txid"]);
    assert_eq!(paid_to_b(&a), 3);
}
