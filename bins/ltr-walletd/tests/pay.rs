//! The pay listener end to end on regtest (docs/PAY.md): a watch-only wallet service with
//! `--pay-bind`, signed links opened over raw HTTP, the limits, a payment followed from the
//! mempool to a block through the page's API (long-poll included), the webhook, and everything
//! else refused on the pay listener.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Network};
use ltr_rpc::client::{Client, ClientError};
use ltr_walletd::pay::files;
use ltr_walletd::pay::link::{self, Link};
use serde_json::{Value, json};

const PW: &str = "correct horse battery staple";
const WAIT: Duration = Duration::from_secs(60);
/// What lets a debug build without the page open the listener for these tests (`pay/files.rs`).
const NO_PAGE: &str = "LTR_WALLET_PAY_TEST_NO_PAGE";
/// What the service says at its start when nothing will tell the shop that an order is paid.
const NO_WEBHOOK: &str = "--pay-bind without --webhook-url";

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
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
        let node =
            Arc::new(Node::open(NodeConfig::new(datadir.to_owned(), Network::Regtest)).unwrap());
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
        let lock = Address::parse_for(to, Network::Regtest).unwrap().lock();
        self.node.generate(n, &lock, 10_000_000).unwrap();
    }
}

/// ltr-walletd as a process.
struct Walletd {
    dir: PathBuf,
    port: u16,
    child: Child,
    log: PathBuf,
}

impl Walletd {
    fn start(node: &TestNode, dir: &Path, extra: &[String]) -> Self {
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
            .args(extra)
            .env_remove("LTR_WALLET_PAY_BIND")
            .env_remove(NO_PAGE)
            .envs((!files::built()).then_some((NO_PAGE, "1")))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let w = Self {
            dir: dir.to_owned(),
            port,
            child,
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

    fn wait_synced(&self, height: u32) {
        let start = Instant::now();
        loop {
            let info = self.ok("getwalletinfo", &json!([]));
            // The height is there a moment before the sync ends; the pay listener takes orders
            // once it has.
            if info["synced_height"] == json!(height)
                && self.ok("getwallethealth", &json!([]))["node"]["in_touch"] == json!(true)
            {
                return;
            }
            assert!(start.elapsed() < WAIT, "sync to {height}: {info}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn invoices(&self) -> Vec<Value> {
        self.ok("listinvoices", &json!([]))
            .as_array()
            .unwrap()
            .clone()
    }
}

impl Drop for Walletd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One HTTP answer: status, headers (names lower case) and body.
struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

/// One raw HTTP/1.1 request over a fresh connection (`Host: 127.0.0.1:<port>` unless given).
fn http(port: u16, method: &str, target: &str, extra: &[(&str, &str)], body: &str) -> Answer {
    let mut req = format!("{method} {target} HTTP/1.1\r\nConnection: close\r\n");
    if !extra.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        let _ = write!(req, "Host: 127.0.0.1:{port}\r\n");
    }
    for (k, v) in extra {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    if !body.is_empty() {
        let _ = write!(req, "Content-Length: {}\r\n", body.len());
    }
    req.push_str("\r\n");
    req.push_str(body);
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or_else(|| panic!("no status: {text}"));
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    // Chunked bodies (JSON answers) are read whole: keep the JSON or HTML part.
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        dechunk(body)
    } else {
        body.to_owned()
    };
    Answer {
        status,
        headers,
        body,
    }
}

fn dechunk(mut s: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = s.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.push_str(&rest[..n]);
        s = &rest[n + 2..];
    }
    out
}

fn get(port: u16, target: &str) -> Answer {
    http(port, "GET", target, &[], "")
}

/// A webhook receiver: every POST body it gets.
fn receiver() -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = Arc::clone(&got);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if body.len() >= len {
                        if let Ok(v) = serde_json::from_str::<Value>(&body[..len]) {
                            g.lock().unwrap().push(v);
                        }
                        break;
                    }
                }
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (url, got)
}

/// The pay options of a watch-only service on `pay_port`, with a webhook unless `hook` is empty.
fn pay_args(pay_port: u16, hook: &str, max_open: u32, per_minute: u32) -> Vec<String> {
    let webhook = [
        "--webhook-url",
        hook,
        "--webhook-allow-private",
        "--webhook-retry-ms",
        "200",
    ];
    [
        "--pay-bind",
        &format!("127.0.0.1:{pay_port}"),
        "--pay-public-url",
        &format!("http://127.0.0.1:{pay_port}"),
        "--pay-shop-name",
        "Corner Café",
        "--pay-return-url",
        "https://shop.example/orders/{reference}",
        "--pay-max-open",
        &max_open.to_string(),
        "--pay-invoices-per-minute",
        &per_minute.to_string(),
    ]
    .iter()
    .chain(webhook.iter().filter(|_| !hook.is_empty()))
    .map(ToString::to_string)
    .collect()
}

fn signed(key: &str, units: u64, reference: &str, expires: u64, text: Option<&str>) -> String {
    let l = Link {
        units,
        reference: reference.into(),
        expires,
        text: text.map(str::to_owned),
    };
    format!("{}?{}", link::PATH, link::query(key, &l))
}

/// Open a link; the page token it leads to.
fn open(port: u16, target: &str) -> String {
    let a = get(port, target);
    assert_eq!(a.status, 303, "{target}: {}", a.body);
    let loc = a.header("location").to_owned();
    let token = loc.strip_prefix("/i/").unwrap_or_else(|| panic!("{loc}"));
    assert_eq!(token.len(), 64);
    token.to_owned()
}

fn api(port: u16, token: &str) -> Value {
    let a = get(port, &format!("/api/invoice/{token}"));
    assert_eq!(a.status, 200, "{}", a.body);
    a.json()
}

/// The headers every pay listener answer carries.
fn assert_strict_headers(a: &Answer, what: &str) {
    let csp = a.header("content-security-policy");
    for part in [
        "default-src 'none'",
        "script-src 'self'",
        "style-src 'self'",
        "connect-src 'self'",
        "frame-ancestors 'none'",
        "base-uri 'none'",
        "form-action 'none'",
    ] {
        assert!(csp.contains(part), "{what}: {csp}");
    }
    assert!(
        !csp.contains("unsafe-inline") && !csp.contains("unsafe-eval"),
        "{what}: {csp}"
    );
    assert_eq!(a.header("x-frame-options"), "DENY", "{what}");
    assert_eq!(a.header("referrer-policy"), "no-referrer", "{what}");
    assert_eq!(a.header("x-content-type-options"), "nosniff", "{what}");
    assert!(a.header("access-control-allow-origin").is_empty(), "{what}");
    assert!(a.header("set-cookie").is_empty(), "{what}");
}

/// Without the page's files there is no pay listener: the service stops before it makes the key and
/// names the command that builds the page. With them it starts.
#[test]
fn a_build_without_the_page_refuses_to_start_the_pay_listener() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let wdir = tmp.path().join("shop");
    std::fs::create_dir_all(&wdir).unwrap();
    let port = free_port();
    let pay_port = free_port();
    let log = tmp.path().join("shop.log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-walletd"))
        .args(["--network", "regtest", "--datadir"])
        .arg(&node.datadir)
        .arg("--walletdir")
        .arg(&wdir)
        .args(["--rpcport", &port.to_string(), "--node-url", &node.url])
        .args(pay_args(pay_port, "http://127.0.0.1:9/hook", 10, 10))
        .env_remove("LTR_WALLET_PAY_BIND")
        .env_remove(NO_PAGE)
        // A release build does not know the variable: refused all the same.
        .envs((!cfg!(debug_assertions)).then_some((NO_PAGE, "1")))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let ended = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if TcpStream::connect(("127.0.0.1", pay_port)).is_ok() || start.elapsed() > WAIT {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = child.kill();
    let _ = child.wait();
    let said = std::fs::read_to_string(&log).unwrap();
    if files::built() {
        assert!(ended.is_none(), "it starts with the page: {said}");
        return;
    }
    let status =
        ended.unwrap_or_else(|| panic!("the pay listener opened without its page: {said}"));
    assert!(!status.success(), "{status}: {said}");
    assert!(said.contains(files::BUILD_COMMAND), "{said}");
    assert!(!wdir.join("pay.key").exists(), "stopped before the key");
}

#[test]
fn a_watch_only_shop_takes_a_payment_through_its_pay_page() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let (hook, hooks) = receiver();

    // The payer, with mature coins.
    let payer = Walletd::start(&node, &tmp.path().join("payer"), &[]);
    payer.ok("createwallet", &json!({ "password": PW }));
    let payer_addr = payer
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(101, &payer_addr);
    // The shop's keys, from a signer that then goes away.
    let keys = {
        let signer = Walletd::start(&node, &tmp.path().join("signer"), &[]);
        signer.ok("createwallet", &json!({ "password": PW }));
        signer.ok("unlock", &json!([PW, 60]));
        signer.ok("exportwatchkeys", &json!([200]))
    };

    // The shop: a watch-only service with the pay listener, started before it has a wallet.
    let wdir = tmp.path().join("shop");
    let pay_port = free_port();
    let shop = Walletd::start(&node, &wdir, &pay_args(pay_port, &hook, 10, 3));
    let key = std::fs::read_to_string(wdir.join("pay.key")).unwrap();
    let key = key.trim().to_owned();
    assert_eq!(key.len(), 64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(wdir.join("pay.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the pay key is the owner's only");
    }
    assert!(!shop.log_text().contains(NO_WEBHOOK), "it has a webhook");
    assert!(!shop.log_text().contains(&key), "the key is never logged");
    let exp = now() + 3_600;
    // No wallet yet: refused, nothing made.
    let early = get(pay_port, &signed(&key, 150_000_000, "1001", exp, None));
    assert_eq!(early.status, 503, "{}", early.body);
    shop.ok("createwatchonly", &json!({ "keys": keys }));
    let info = shop.ok("getwalletinfo", &json!([]));
    assert_eq!(info["kind"], json!("watchonly"), "{info}");
    shop.wait_synced(101);

    // A signed link: an invoice, and its page.
    let first = signed(&key, 150_000_000, "1001", exp, Some("Two coffees + cake"));
    let token = open(pay_port, &first);
    let invoices = shop.invoices();
    assert_eq!(invoices.len(), 1);
    assert_eq!(invoices[0]["label"], json!("1001"));
    assert_eq!(invoices[0]["message"], json!("Two coffees + cake"));
    assert_eq!(invoices[0]["amount"], json!("1.50000000"));
    // The link's expiry is the time to pay (the wallet's clock may have moved on one second).
    let due = invoices[0]["expires"].as_u64().unwrap();
    assert!((exp..=exp + 1).contains(&due), "{due} vs {exp}");
    // The same link again, many times: the same invoice.
    for _ in 0..5 {
        assert_eq!(open(pay_port, &first), token);
    }
    assert_eq!(shop.invoices().len(), 1, "one invoice per reference");
    // The same reference with another amount (or another text): refused, nothing made.
    let other = get(
        pay_port,
        &signed(&key, 150_000_001, "1001", exp, Some("Two coffees + cake")),
    );
    assert_eq!(other.status, 409, "{}", other.body);
    assert!(other.body.contains("other details"), "{}", other.body);
    let other_text = get(pay_port, &signed(&key, 150_000_000, "1001", exp, None));
    assert_eq!(other_text.status, 409);
    // A later expiry for the same order: the same invoice.
    assert_eq!(
        open(
            pay_port,
            &signed(
                &key,
                150_000_000,
                "1001",
                exp + 60,
                Some("Two coffees + cake")
            )
        ),
        token
    );
    // Forged, tampered, expired, too far, out of range, malformed: refused with a plain page.
    let forged = get(
        pay_port,
        &signed(&"7".repeat(64), 150_000_000, "2001", exp, None),
    );
    let tampered = get(
        pay_port,
        &first.replace("units=150000000", "units=15000000"),
    );
    let expired = get(
        pay_port,
        &signed(&key, 150_000_000, "2002", now() - 1, None),
    );
    let far = get(
        pay_port,
        &signed(&key, 150_000_000, "2003", now() + 40 * 86_400, None),
    );
    let dust = get(pay_port, &signed(&key, 10, "2004", exp, None));
    let unsigned = get(pay_port, &format!("/pay?v=1&units=5000&ref=2005&exp={exp}"));
    let long_ref = get(pay_port, &signed(&key, 5_000, &"r".repeat(65), exp, None));
    for (a, status, what) in [
        (&forged, 403, "forged"),
        (&tampered, 403, "tampered"),
        (&expired, 410, "expired"),
        (&far, 400, "too far"),
        (&dust, 400, "dust"),
        (&unsigned, 403, "unsigned"),
        (&long_ref, 400, "long reference"),
    ] {
        assert_eq!(a.status, status, "{what}: {}", a.body);
        assert!(a.header("content-type").starts_with("text/html"), "{what}");
        assert!(!a.body.contains("<script"), "{what}: a plain page");
        assert_strict_headers(a, what);
    }
    assert_eq!(shop.invoices().len(), 1, "nothing made for a refused link");

    // The invoice's page and API.
    let page = get(pay_port, &format!("/i/{token}"));
    assert!(page.header("content-type").starts_with("text/html"));
    assert_eq!(page.header("cache-control"), "no-store");
    assert_strict_headers(&page, "page");
    if files::built() {
        assert_eq!(page.status, 200);
        // The page's script, by absolute path.
        let src = page
            .body
            .split("src=\"/")
            .skip(1)
            .filter_map(|s| s.split('"').next())
            .find(|s| s.rsplit('.').next() == Some("js"))
            .unwrap_or_else(|| panic!("no script in the page: {}", page.body));
        let script = get(pay_port, &format!("/{src}"));
        assert_eq!(script.status, 200, "/{src}");
        assert!(script.header("content-type").starts_with("text/javascript"));
        let cache = if src.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        assert_eq!(script.header("cache-control"), cache);
        assert_strict_headers(&script, "script");
    } else {
        // A test build without the page: the API answers, and the page's address shows no payment.
        assert_eq!(page.status, 503, "{}", page.body);
        for shown in [invoices[0]["address"].as_str().unwrap(), "lataris:", "1.5"] {
            assert!(!page.body.contains(shown), "{shown}: {}", page.body);
        }
    }
    let inv = api(pay_port, &token);
    let api_answer = get(pay_port, &format!("/api/invoice/{token}"));
    assert_eq!(api_answer.header("cache-control"), "no-store");
    assert!(
        api_answer
            .header("content-type")
            .starts_with("application/json")
    );
    assert_strict_headers(&api_answer, "api");
    assert_eq!(inv["state"], json!("waiting"), "{inv}");
    assert_eq!(inv["status"], json!("unpaid"));
    assert_eq!(inv["amount"], json!("1.50000000"));
    assert_eq!(inv["amount_units"], json!(150_000_000));
    assert_eq!(inv["address"], invoices[0]["address"]);
    assert_eq!(inv["uri"], invoices[0]["uri"]);
    assert!(inv["uri"].as_str().unwrap().starts_with("lataris:"));
    assert_eq!(inv["expires"], invoices[0]["expires"]);
    assert_eq!(inv["reference"], json!("1001"));
    assert_eq!(inv["text"], json!("Two coffees + cake"));
    assert_eq!(inv["shop_name"], json!("Corner Café"));
    assert_eq!(inv["return_url"], json!("https://shop.example/orders/1001"));
    assert_eq!(inv["network"], json!("regtest"));
    assert_eq!(
        inv["confirmations_needed"],
        json!(1),
        "regtest's everyday step"
    );
    assert_eq!(inv["version"].as_str().unwrap().len(), 16);
    for absent in ["id", "label", "txids", "balance"] {
        assert!(inv.get(absent).is_none(), "{absent}: {inv}");
    }
    // An unknown token, a token of the wrong form: not found.
    assert_eq!(
        get(pay_port, &format!("/api/invoice/{}", "ab".repeat(32))).status,
        404
    );
    assert_eq!(
        get(pay_port, "/api/invoice/1001").status,
        404,
        "the reference is not a token"
    );
    assert_eq!(get(pay_port, "/i/not-a-token").status, 404);

    // The rate: 3 new invoices a minute (one made already).
    let t2 = open(pay_port, &signed(&key, 5_000, "1002", exp, None));
    let t3 = open(pay_port, &signed(&key, 5_000, "1003", exp, None));
    let limited = get(pay_port, &signed(&key, 5_000, "1004", exp, None));
    assert_eq!(limited.status, 429, "{}", limited.body);
    assert_eq!(shop.invoices().len(), 3);
    // A known reference still opens within the rate.
    assert_eq!(open(pay_port, &signed(&key, 5_000, "1002", exp, None)), t2);

    // Restarted with a cap of 3 open invoices: the records are kept, the cap holds.
    drop(shop);
    let pay_port = free_port();
    let shop = Walletd::start(&node, &wdir, &pay_args(pay_port, &hook, 3, 10));
    shop.wait_synced(101);
    assert_eq!(
        open(pay_port, &signed(&key, 5_000, "1003", exp, None)),
        t3,
        "kept across a restart"
    );
    let capped = get(pay_port, &signed(&key, 5_000, "1005", exp, None));
    assert_eq!(capped.status, 503, "{}", capped.body);
    assert_eq!(shop.invoices().len(), 3);

    // Nothing else answers on the pay listener: the RPC, the browser routes, the cookie.
    let cookie = std::fs::read_to_string(wdir.join(".cookie")).unwrap();
    let basic = format!("Basic {}", base64_encode(cookie.trim().as_bytes()));
    let invoice_path = format!("/api/invoice/{token}");
    let rpc_body = r#"{"jsonrpc":"2.0","id":1,"method":"getbalances","params":[]}"#;
    for (method, path) in [
        ("POST", "/"),
        ("POST", "/api/rpc"),
        ("POST", "/api/session"),
        ("DELETE", "/api/session"),
        ("PUT", "/pay"),
        ("POST", invoice_path.as_str()),
    ] {
        let a = http(
            pay_port,
            method,
            path,
            &[
                ("Authorization", &basic),
                ("Content-Type", "application/json"),
                ("Cookie", "ltr_wallet_session_1=x"),
            ],
            rpc_body,
        );
        assert_eq!(a.status, 405, "{method} {path}: {}", a.body);
        assert!(!a.body.contains("result"), "{method} {path}");
    }
    for path in [
        "/",
        "/api/session",
        "/api/rpc",
        "/index.html",
        "/api/invoices",
        "/api/invoice",
        "/events",
    ] {
        let a = http(pay_port, "GET", path, &[("Authorization", &basic)], "");
        assert_eq!(a.status, 404, "GET {path}: {}", a.body);
    }
    assert_eq!(
        http(
            pay_port,
            "GET",
            &format!("/i/{token}"),
            &[("Host", "evil.example")],
            ""
        )
        .status,
        421
    );
    assert_eq!(
        http(pay_port, "GET", "/pay.js", &[], "x=1").status,
        413,
        "no body"
    );
    assert_eq!(
        get(pay_port, &format!("/pay?{}", "x".repeat(5_000))).status,
        414
    );
    assert_eq!(
        get(pay_port, &format!("/api/invoice/{token}?wait=1")).status,
        400
    );
    // The main listener does not serve the pay routes.
    let main = get(shop.port, &signed(&key, 5_000, "1006", exp, None));
    assert_eq!(main.status, 404, "{}", main.body);
    assert_eq!(get(shop.port, &format!("/api/invoice/{token}")).status, 404);
    assert_eq!(get(shop.port, &format!("/i/{token}")).status, 404);
    assert_eq!(shop.invoices().len(), 3);

    // The payment: waiting → in the mempool (a waiting request answers at once) → confirmed.
    let version = inv["version"].as_str().unwrap().to_owned();
    let waiter = std::thread::spawn(move || {
        let started = Instant::now();
        let a = get(pay_port, &format!("/api/invoice/{token}?wait={version}"));
        (started.elapsed(), a.status, a.json())
    });
    std::thread::sleep(Duration::from_millis(500));
    payer.ok("unlock", &json!([PW, 600]));
    let sent = payer.ok("send", &json!([inv["address"], "1.5", 2]));
    let (took, status, seen) = waiter.join().unwrap();
    assert_eq!(status, 200);
    assert_eq!(seen["state"], json!("mempool"), "{seen}");
    assert_eq!(seen["status"], json!("pending"));
    assert_eq!(seen["unconfirmed_units"], json!(150_000_000));
    assert!(
        took < Duration::from_secs(20),
        "answered on the change, not at the end: {took:?}"
    );
    let token = open(pay_port, &first);
    node.mine(1, &payer_addr);
    shop.wait_synced(102);
    let paid = api(pay_port, &token);
    assert_eq!(paid["state"], json!("confirmed"), "{paid}");
    assert_eq!(paid["status"], json!("paid"));
    assert_eq!(paid["confirmations"], json!(1));
    assert_eq!(paid["received_units"], json!(150_000_000));
    assert_ne!(paid["version"], seen["version"]);
    // An unchanged version waits, then answers the same state.
    let still = get(
        pay_port,
        &format!(
            "/api/invoice/{token}?wait={}",
            paid["version"].as_str().unwrap()
        ),
    );
    assert_eq!(still.json()["state"], json!("confirmed"));

    // The webhook told the shop, with the reference as the label.
    let wait_paid_hook = |reference: &str| {
        let start = Instant::now();
        loop {
            let got = hooks.lock().unwrap().clone();
            if let Some(h) = got.iter().find(|h| {
                h["invoice"]["label"] == json!(reference) && h["invoice"]["status"] == json!("paid")
            }) {
                return h.clone();
            }
            assert!(
                start.elapsed() < WAIT,
                "no paid webhook for {reference}: {got:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    assert_eq!(wait_paid_hook("1001")["invoice"]["txids"][0], sent["txid"]);

    // `ltr-wallet-cli invoice pay-link` signs as the shop's server does: its link opens the
    // order's invoice; a link the listener would refuse is refused before it is printed.
    let cli = |reference: &str, extra: &[&str]| {
        let base = format!("http://127.0.0.1:{pay_port}");
        Command::new(env!("CARGO_BIN_EXE_ltr-wallet-cli"))
            .args(["--network", "regtest", "--walletdir"])
            .arg(&wdir)
            .args([
                "invoice",
                "pay-link",
                "--base-url",
                &base,
                "--reference",
                reference,
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let made = cli("1002", &["--amount", "0.00005", "--expires-in", "600"]);
    assert!(made.status.success(), "{made:?}");
    let target = |out: std::process::Output| {
        let url = String::from_utf8(out.stdout).unwrap();
        url.trim()
            .strip_prefix(&format!("http://127.0.0.1:{pay_port}"))
            .unwrap_or_else(|| panic!("{url}"))
            .to_owned()
    };
    assert_eq!(open(pay_port, &target(made)), t2);
    // A new order from the command line, start to end: its link makes the invoice (a paid invoice
    // no longer counts as open, so it fits under the cap again), it is paid, shown as confirmed,
    // and told to the shop.
    let made = cli("1007", &["--amount", "0.25", "--text", "Tea & cake"]);
    assert!(made.status.success(), "{made:?}");
    let cli_token = open(pay_port, &target(made));
    assert_eq!(shop.invoices().len(), 4);
    let inv = api(pay_port, &cli_token);
    assert_eq!(inv["state"], json!("waiting"), "{inv}");
    assert_eq!(inv["text"], json!("Tea & cake"));
    payer.ok("send", &json!([inv["address"], "0.25", 2]));
    node.mine(1, &payer_addr);
    shop.wait_synced(103);
    let paid = api(pay_port, &cli_token);
    assert_eq!(paid["state"], json!("confirmed"), "{paid}");
    wait_paid_hook("1007");
    assert!(!shop.log_text().contains(&key), "the key is never logged");
    for t in [&token, &t2, &cli_token] {
        assert!(!shop.log_text().contains(t.as_str()), "nor a page token");
    }
    for bad in [
        &["--amount", "0.00000001"][..],
        &[
            "--amount",
            "0.00005",
            "--expires-in",
            &(31 * 86_400).to_string(),
        ],
        &["--amount", "0.00005", "--text", ""],
        &["--amount", "0.00005", "--key-file", "/nonexistent/pay.key"],
    ] {
        let out = cli("1002", bad);
        assert!(!out.status.success(), "{bad:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{bad:?}");
    }
}

/// The service may be started together with its node: it takes orders by itself once the node has
/// caught up with the network. Regtest's genesis block is years old, so a node with nothing else
/// says that it is still downloading, and a block mined now ends that.
#[test]
fn a_service_whose_node_is_catching_up_takes_orders_once_it_has() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let wdir = tmp.path().join("shop");
    let pay_port = free_port();
    let shop = Walletd::start(&node, &wdir, &pay_args(pay_port, "", 10, 10));
    shop.ok("createwallet", &json!({ "password": PW }));
    shop.wait_synced(0);
    let key = std::fs::read_to_string(wdir.join("pay.key")).unwrap();
    let link = signed(key.trim(), 150_000_000, "3001", now() + 3_600, None);
    let early = get(pay_port, &link);
    assert_eq!(early.status, 503, "{}", early.body);
    assert!(shop.invoices().is_empty(), "nothing made while it waits");
    let log = shop.log_text();
    let why = "refused a pay link: the node is still in its initial block download (blocks 0, headers 0, newest block ";
    assert!(log.contains(why), "{log}");
    let at_tip = || shop.ok("getwalletinfo", &json!([]))["at_network_tip"].clone();
    assert_eq!(at_tip(), json!(false));

    let to = shop.ok("getnewaddress", &json!([]));
    node.mine(1, to.as_str().unwrap());
    let start = Instant::now();
    while get(pay_port, &link).status == 503 {
        assert!(start.elapsed() < WAIT, "no order: {}", shop.log_text());
        std::thread::sleep(Duration::from_millis(600));
    }
    open(pay_port, &link);
    assert_eq!(shop.invoices().len(), 1);
    assert_eq!(at_tip(), json!(true));
}

/// A payment that was seen and is gone again (the payer took it back, or it was replaced): the
/// API says so until the amount is on its way after all, so the page can tell the payer to look in
/// their wallet before paying a second time.
#[test]
fn a_payment_that_disappears_is_told_apart_from_one_never_seen() {
    let tmp = tempfile::tempdir().unwrap();
    let node = TestNode::start(&tmp.path().join("node"));
    let payer = Walletd::start(&node, &tmp.path().join("payer"), &[]);
    payer.ok("createwallet", &json!({ "password": PW }));
    let payer_addr = payer
        .ok("getnewaddress", &json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    node.mine(103, &payer_addr);
    payer.wait_synced(103);
    payer.ok("unlock", &json!([PW, 600]));
    let wdir = tmp.path().join("shop");
    let pay_port = free_port();
    let shop = Walletd::start(&node, &wdir, &pay_args(pay_port, "", 10, 10));
    assert!(shop.log_text().contains(NO_WEBHOOK), "{}", shop.log_text());
    shop.ok("createwallet", &json!({ "password": PW }));
    shop.wait_synced(103);
    let key = std::fs::read_to_string(wdir.join("pay.key")).unwrap();
    let link = signed(key.trim(), 150_000_000, "2001", now() + 3_600, None);
    let token = open(pay_port, &link);
    let wait_state = |want: &str, dropped: bool| {
        let start = Instant::now();
        loop {
            let inv = api(pay_port, &token);
            if inv["state"] == json!(want) && inv["dropped"] == json!(dropped) {
                return inv;
            }
            assert!(
                start.elapsed() < WAIT / 3,
                "not {want} (dropped: {dropped}): {inv}"
            );
            // A page token is answered 30 times a minute.
            std::thread::sleep(Duration::from_secs(2));
        }
    };
    let fresh = wait_state("waiting", false);

    // Seen, then its fee raised: another transaction with the same payment is not a lost one.
    let sent = payer.ok("send", &json!([fresh["address"], "1.5", 2]));
    wait_state("mempool", false);
    let bumped = payer.ok("bumpfee", &json!([sent["txid"], 6]));
    std::thread::sleep(Duration::from_millis(500));
    wait_state("mempool", false);
    // Taken back: a page that waits hears of it at once.
    let seen = api(pay_port, &token);
    let wait = format!(
        "/api/invoice/{token}?wait={}",
        seen["version"].as_str().unwrap()
    );
    payer.ok("cancelpayment", &json!([bumped["txid"], 20]));
    let gone = get(pay_port, &wait).json();
    assert_eq!(
        (&gone["state"], &gone["dropped"], &gone["received_units"]),
        (&json!("waiting"), &json!(true), &json!(0)),
        "{gone}"
    );
    assert_ne!(gone["version"], fresh["version"], "not the state before it");
    // Still so after a block.
    node.mine(1, &payer_addr);
    shop.wait_synced(104);
    wait_state("waiting", true);
    // A part arrives: the lost payment still matters. Then the rest: nothing is missing.
    payer.ok("send", &json!([fresh["address"], "1", 2]));
    node.mine(1, &payer_addr);
    wait_state("underpaid", true);
    payer.ok("send", &json!([fresh["address"], "0.5", 2]));
    wait_state("mempool", false);
    node.mine(1, &payer_addr);
    wait_state("confirmed", false);
}

/// Standard base64, for the `Authorization` header.
fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(
                    T[usize::try_from((n >> (18 - 6 * i)) & 63).unwrap()],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out
}
