//! A shop's orders from the link to the parcel: the pay listener and the webhooks over a node in
//! this process, which a test can cut off, and the shop's own rule from docs/PAY.md run on the
//! events that the service sends.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Amount, Block, BlockHash, COIN, Network, Transaction, Txid};
use ltr_rpc::client::ClientError;
use ltr_wallet::file::KdfParams;
use ltr_wallet::{ChainSource, KeyChain, Mnemonic, Wallet, WalletOptions, sync};
use ltr_wallet_api::methods::wallet_info;
use ltr_walletd::node::{HeaderInfo, NodeApi};
use ltr_walletd::pay::link::{self, Link};
use ltr_walletd::pay::{self, Pay, PayConfig};
use ltr_walletd::service::{Service, ServiceConfig};
use ltr_walletd::webhook::{self, Hub, Target, WebhookConfig};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const NET: Network = Network::Regtest;
const PW: &str = "test password";
const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
const WAIT: Duration = Duration::from_secs(60);

/// The node as the service sees it: `down` cuts it off; with `behind` it answers, but knows no block
/// past that height, no payment on its way, and says that it is catching up.
#[derive(Clone)]
struct Line {
    node: Arc<Node>,
    down: Arc<AtomicBool>,
    behind: Arc<Mutex<Option<u32>>>,
}

impl Line {
    fn up(&self) -> Result<(), String> {
        if self.down.load(Ordering::SeqCst) {
            return Err("connection refused".into());
        }
        Ok(())
    }

    fn stopped_at(&self) -> Option<u32> {
        *self.behind.lock().unwrap()
    }
}

impl ChainSource for Line {
    fn caught_up(&self) -> Result<bool, String> {
        self.up()?;
        Ok(self.stopped_at().is_none())
    }
    fn tip_height(&self) -> Result<u32, String> {
        self.up()?;
        let height = self.node.state().chain.height();
        Ok(self.stopped_at().map_or(height, |h| h.min(height)))
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        self.up()?;
        if self.stopped_at().is_some_and(|h| height > h) {
            return Ok(None);
        }
        Ok(self.node.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        self.up()?;
        let block = self.node.state().chain.read_block(hash);
        block
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing".into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        self.up()?;
        if self.stopped_at().is_some() {
            return Ok(Vec::new());
        }
        let state = self.node.state();
        Ok(state.mempool.entries().iter().map(|e| e.txid).collect())
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        self.up()?;
        Ok(self.node.state().mempool.get(txid).map(|e| (*e.tx).clone()))
    }
}

impl NodeApi for Line {
    fn url(&self) -> &'static str {
        "in this process"
    }
    fn network(&self) -> Result<Network, String> {
        Ok(NET)
    }
    fn broadcast(&self, _: &Transaction) -> Result<Txid, ClientError> {
        Err(ClientError::Connection("not here".into()))
    }
    fn mempool_entry(&self, _: &Txid) -> Option<(u64, u64, bool)> {
        None
    }
    fn fee_rate(&self, _: u32) -> Option<u64> {
        None
    }
    fn best_block_hash(&self) -> Result<BlockHash, String> {
        Err("not here".into())
    }
    fn header(&self, _: &BlockHash) -> Result<HeaderInfo, String> {
        Err("not here".into())
    }
    fn follow_events(&self, _: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
        Err("no stream".into())
    }
}

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        ..WalletOptions::default()
    }
}

fn wallet(dir: &Path, words: u8) -> Wallet {
    let m = Mnemonic::from_entropy(&[words; 32]);
    Wallet::create(dir, NET, PW, &m, "", 0, opts()).unwrap()
}

/// The chain, and a customer with coins.
struct World {
    line: Line,
    customer: Mutex<Wallet>,
    miner: Address,
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let node = Arc::new(Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap());
        let mut customer = wallet(&dir.path().join("customer"), 5);
        let miner = customer.new_address(KeyChain::Receive).unwrap();
        node.generate(112, &miner.lock(), 10_000_000).unwrap();
        Self {
            line: Line {
                node,
                down: Arc::new(AtomicBool::new(false)),
                behind: Arc::default(),
            },
            customer: Mutex::new(customer),
            miner,
            dir,
        }
    }

    fn mine(&self, blocks: u32) {
        let node = &self.line.node;
        node.generate(blocks, &self.miner.lock(), 10_000_000)
            .unwrap();
    }

    /// The customer pays `units` to the address of `invoice` (the listener's answer): in the
    /// node's mempool afterwards, whether the shop's line to the node is up or not.
    fn pay(&self, invoice: &Value, units: u64) {
        let own_line = Line {
            node: Arc::clone(&self.line.node),
            down: Arc::new(AtomicBool::new(false)),
            behind: Arc::default(),
        };
        sync(&self.customer, &own_line).unwrap();
        let to = Address::parse_for(invoice["address"].as_str().unwrap(), NET).unwrap();
        let mut g = self.customer.lock().unwrap();
        let mut f = g
            .create_pslt(&[(to, Amount::from_units(units))], 2)
            .unwrap();
        g.sign_pslt(&mut f).unwrap();
        let tx = f.finalize().unwrap();
        self.line.node.submit_tx(tx.clone()).unwrap();
        g.record_sent(&tx).unwrap();
    }
}

/// The shop's wallet service in `dir`, with its pay listener and its webhook.
struct Shop {
    service: Arc<Service>,
    hub: Arc<Hub>,
    port: u16,
    _rt: tokio::runtime::Runtime,
}

/// `needed` confirmations settle an order.
fn shop(world: &World, dir: &Path, hooks: &Hooks, needed: u32, max_open: usize) -> Shop {
    let config = ServiceConfig {
        network: NET,
        dir: dir.to_owned(),
        options: opts(),
        poll: Duration::from_secs(60),
    };
    let service = Arc::new(Service::open(config, world.line.clone()).unwrap());
    let hub = webhook::start(
        &service,
        WebhookConfig {
            target: Target::parse(&hooks.url, true).unwrap(),
            retry_base: Duration::from_millis(100),
            regtest_confirmations: Some(needed),
        },
    )
    .unwrap();
    let mut config = PayConfig::new("https://pay.example.com").unwrap();
    config.max_open = max_open;
    config.per_minute = 1_000;
    config.regtest_confirmations = Some(needed);
    let pay = Pay::new(Arc::clone(&service), Zeroizing::new(KEY.to_owned()), config).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    rt.spawn(pay::serve(listener, Arc::new(pay), std::future::pending()));
    Shop {
        service,
        hub,
        port,
        _rt: rt,
    }
}

impl Shop {
    /// One sync that succeeds, and a look at the invoices.
    fn sync(&self) {
        self.service.sync_once().unwrap();
        self.hub.wake_scan();
    }

    fn get(&self, target: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(WAIT)).unwrap();
        write!(
            s,
            "GET {target} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let text = String::from_utf8_lossy(&out).into_owned();
        let status = text.split(' ').nth(1).and_then(|c| c.parse().ok());
        (status.unwrap_or(0), text)
    }

    /// Open a link; the token of its page.
    fn open(&self, link: &str) -> String {
        let (status, answer) = self.get(link);
        assert_eq!(status, 303, "{answer}");
        let at = answer.lines().find_map(|l| l.strip_prefix("location: /i/"));
        at.unwrap().trim().to_owned()
    }

    fn api(&self, token: &str) -> Value {
        let (status, answer) = self.get(&format!("/api/invoice/{token}"));
        assert_eq!(status, 200, "{answer}");
        serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    /// Open a link; the invoice that its page shows.
    fn order(&self, reference: &str, units: u64) -> Value {
        self.api(&self.open(&signed(reference, units, 3_600)))
    }

    /// Stop the service and let go of its wallet directory.
    fn stop(self) {
        self.hub.stop();
        self.hub.join_scan();
    }
}

/// A link for `reference` that works for `seconds` from now.
fn signed(reference: &str, units: u64, seconds: u64) -> String {
    let l = Link {
        units,
        reference: reference.into(),
        expires: ltr_wallet::wallet::now() + seconds,
        text: None,
    };
    format!("{}?{}", link::PATH, link::query(KEY, &l))
}

/// The shop's server: every event it gets, answered 200.
struct Hooks {
    url: String,
    got: Arc<Mutex<Vec<Value>>>,
}

/// The body of one `POST`, read to its `Content-Length`.
fn read_event(s: &mut TcpStream) -> Option<Value> {
    s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    let (mut raw, mut buf) = (Vec::new(), [0u8; 8_192]);
    loop {
        let n = s.read(&mut buf).ok().filter(|n| *n > 0)?;
        raw.extend_from_slice(&buf[..n]);
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
        let len = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())?;
        if let Some(body) = raw.get(end + 4..).and_then(|b| b.get(..len)) {
            return serde_json::from_slice(body).ok();
        }
    }
}

impl Hooks {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                if let Some(event) = read_event(&mut s) {
                    g.lock().unwrap().push(event);
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        Self { url, got }
    }

    /// The events so far, once there is one about each of `references` for which `f` holds.
    fn wait(&self, what: &str, references: &[&str], f: impl Fn(&Value) -> bool) -> Vec<Value> {
        let start = Instant::now();
        loop {
            let events = self.got.lock().unwrap().clone();
            let told = |r: &&str| {
                let mut about = events.iter().filter(|e| e["invoice"]["label"] == json!(r));
                about.any(&f)
            };
            if references.iter().all(told) {
                return events;
            }
            assert!(start.elapsed() < WAIT, "no event {what}: {events:#?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn status(name: &'static str) -> impl Fn(&Value) -> bool {
    move |e| e["invoice"]["status"] == json!(name)
}

fn confirmed(e: &Value) -> bool {
    e["confirmed"] == json!(true)
}

/// Python 3, under the name it has here.
fn python() -> &'static str {
    let works = |name: &&str| {
        let run = Command::new(name).args(["-I", "-c", "print(3)"]).output();
        run.is_ok_and(|o| o.status.success())
    };
    ["python3", "python"]
        .into_iter()
        .find(works)
        .expect("this test runs the example in docs/PAY.md with Python 3")
}

/// Runs the example on events: the orders by reference, two references of one order being one.
const RUN_THE_EXAMPLE: &str = r#"
import json, sys

class Order:
    def __init__(self, amount_units):
        self.amount_units, self.decided, self.received, self.did = amount_units, False, {}, []
    def ship(self):
        self.did.append("ship")
    def hold(self, why):
        self.did.append("hold: " + why)

example, given = sys.argv[1], json.load(open(sys.argv[2], encoding="utf-8"))
scope = {}
exec(compile(open(example, encoding="utf-8").read(), example, "exec"), scope)
if given["network"]:
    assert "NETWORK" in scope
    scope["NETWORK"] = given["network"]
made = [(o["references"], Order(o["units"])) for o in given["orders"]]
scope["orders"] = {r: order for refs, order in made for r in refs}
for event in given["events"]:
    scope["on_event"](event)
print(json.dumps([order.did for _, order in made]))
"#;

/// What the shop does with each of `orders` (its references, its amount) when it follows the
/// example under "When to ship" in docs/PAY.md. On `network`, or as the example stands.
fn the_example_does(
    dir: &Path,
    network: Option<&str>,
    orders: &[(&[&str], u64)],
    events: &[Value],
) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/PAY.md"));
    let text = text.unwrap().replace("\r\n", "\n");
    let chapter = text.split_once("\n## When to ship\n").unwrap().1;
    let code = chapter.split_once("\n```python\n").unwrap().1;
    let code = code.split_once("\n```\n").unwrap().0;
    std::fs::write(dir.join("example.py"), code).unwrap();
    std::fs::write(dir.join("run.py"), RUN_THE_EXAMPLE).unwrap();
    let orders: Vec<Value> = orders
        .iter()
        .map(|(references, units)| json!({ "references": references, "units": units }))
        .collect();
    let given = json!({ "network": network, "orders": orders, "events": events });
    std::fs::write(dir.join("given.json"), given.to_string()).unwrap();
    let ran = Command::new(python())
        .arg("-I")
        .args(["run.py", "example.py", "given.json"].map(|f| dir.join(f)))
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    serde_json::from_slice(&ran.stdout).unwrap()
}

/// The shop's rule, as docs/PAY.md writes it, on what the service really sends: an order is
/// decided once, at its first `confirmed` event; it is shipped when its own amount came in time,
/// and is held otherwise.
#[test]
fn the_example_in_the_documents_ships_only_what_was_paid_in_time_and_in_full() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 3, 50);
    s.service.install(wallet(&shop_dir, 7));
    s.sync();

    // Paid in time and in full.
    w.pay(&s.order("1042", 150_000_000), 150_000_000);
    // The order grew after its first link was made: the customer opens and pays the first one.
    w.pay(&s.order("1043", 5_000), 5_000);
    s.order("1043-2", 500_000_000);
    // This one grew too, and the customer pays the second link.
    s.order("1044", 100_000_000);
    w.pay(&s.order("1044-2", 200_000_000), 200_000_000);
    // Paid after the time to pay.
    let late = s.api(&s.open(&signed("1045", 150_000_000, 2)));
    let expires = late["expires"].as_u64().unwrap();
    while ltr_wallet::wallet::now() <= expires {
        std::thread::sleep(Duration::from_millis(200));
    }
    w.pay(&late, 150_000_000);
    s.sync();
    let paid = ["1042", "1043", "1044-2", "1045"];
    hooks.wait("of a payment on its way", &paid, status("pending"));
    w.mine(1);
    s.sync();
    hooks.wait("at one confirmation", &paid, status("paid"));
    w.mine(2);
    s.sync();
    hooks.wait("that says confirmed", &paid, confirmed);
    w.mine(3);
    s.sync();
    let large = |e: &Value| e["meter"]["stage"] == json!("large");
    let mut events = hooks.wait("at the meter's last step", &paid, large);
    s.stop();
    // That step comes about an hour after the payment on main, so past the hour that the example
    // gives a payment made in time. Regtest does not take that long.
    for e in events.iter_mut().filter(|e| large(e)) {
        assert!(confirmed(e), "said again at a later step: {e}");
        e["created"] = json!(e["invoice"]["expires"].as_u64().unwrap() + 3_601);
    }

    let orders: [(&[&str], u64); 4] = [
        (&["1042"], 150_000_000),
        (&["1043", "1043-2"], 500_000_000),
        (&["1044", "1044-2"], 200_000_000),
        (&["1045"], 150_000_000),
    ];
    let did = the_example_does(w.dir.path(), Some("regtest"), &orders, &events);
    assert_eq!(did[0], ["ship"], "paid in time and in full: {did:?}");
    assert_eq!(did[2], ["ship"], "by its second reference: {did:?}");
    for (order, why) in [(1, "another amount"), (3, "after the time to pay")] {
        assert_eq!(did[order].len(), 1, "decided once: {did:?}");
        assert!(did[order][0].starts_with("hold: "), "{did:?}");
        assert!(did[order][0].contains(why), "{did:?}");
    }
    // As it stands the example takes main only: coins of a test network ship nothing.
    let did = the_example_does(w.dir.path(), None, &orders, &events);
    assert_eq!(did, vec![Vec::<String>::new(); 4]);
}

/// What comes for an order that is decided already belongs to the customer, and the shop must hear of
/// it: a payment through the order's other link, and one more to the same address, each told once.
/// An order paid in part through one link and in full through the other is held, not shipped.
#[test]
fn the_example_tells_the_shop_of_a_second_payment_for_an_order() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 1, 50);
    s.service.install(wallet(&shop_dir, 7));
    s.sync();
    let old = s.order("1042", 100_000_000);
    let new = s.order("1042-2", 200_000_000);
    w.pay(&s.order("1043", 100_000_000), 40_000_000);
    w.mine(1);
    s.sync();
    hooks.wait("of a part", &["1043"], status("underpaid"));
    w.pay(&new, 200_000_000);
    w.pay(&s.order("1043-2", 200_000_000), 200_000_000);
    w.mine(1);
    s.sync();
    hooks.wait("that says confirmed", &["1042-2", "1043-2"], confirmed);
    // Through the other link, seen before it is in a block.
    w.pay(&old, 100_000_000);
    s.sync();
    hooks.wait("of a payment on its way", &["1042"], status("pending"));
    w.mine(1);
    s.sync();
    hooks.wait("that says confirmed", &["1042"], confirmed);
    // To the same address, and then the meter's last step for all of them.
    w.pay(&new, 5_000);
    w.mine(6);
    s.sync();
    let all = ["1042", "1042-2", "1043-2"];
    let large = |e: &Value| e["meter"]["stage"] == json!("large");
    hooks.wait("at the meter's last step", &all, large);
    let more = |e: &Value| e["invoice"]["received_units"] == json!(200_005_000);
    let events = hooks.wait("of both payments", &["1042-2"], more);
    s.stop();

    let orders: [(&[&str], u64); 2] = [
        (&["1042", "1042-2"], 200_000_000),
        (&["1043", "1043-2"], 200_000_000),
    ];
    let did = the_example_does(w.dir.path(), Some("regtest"), &orders, &events);
    let further = "hold: one more payment came for it";
    assert_eq!(did[0], ["ship", further, further], "{did:?}");
    assert_eq!(did[1], ["hold: paid through two of its links"], "{did:?}");
}

/// A reorganisation puts the payment in a newer block, together with one more payment to the same
/// address: more is in blocks than before, and still `confirmed` no longer holds.
#[test]
fn an_event_that_takes_confirmed_back_says_undone() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 3, 50);
    s.service.install(wallet(&shop_dir, 7));
    s.sync();
    let token = s.open(&signed("1042", COIN, 3_600));
    let invoice = s.api(&token);
    assert_eq!(invoice["state"], json!("waiting"));
    w.pay(&invoice, COIN);
    s.sync();
    hooks.wait("of the payment on its way", &["1042"], status("pending"));
    // The page says "Paid." at the third confirmation, not one earlier.
    for (blocks, state) in [(1, "confirming"), (1, "confirming"), (1, "confirmed")] {
        w.mine(blocks);
        s.sync();
        assert_eq!(s.api(&token)["state"], json!(state));
    }
    let before = hooks
        .wait("that says confirmed", &["1042"], confirmed)
        .len();

    let node = &w.line.node;
    let first = {
        let state = node.state();
        let height = state.chain.height() - 2;
        state.chain.block_hash(height).unwrap()
    };
    node.invalidate_block(first).unwrap();
    w.pay(&invoice, 5_000);
    // To another address: not the same block as before.
    node.generate(
        1,
        &wallet(&w.dir.path().join("other"), 9)
            .new_address(KeyChain::Receive)
            .unwrap()
            .lock(),
        10_000_000,
    )
    .unwrap();
    s.sync();
    let more = |e: &Value| e["invoice"]["received_units"] == json!(COIN + 5_000);
    let events = hooks.wait("of both payments", &["1042"], more);
    let taken_back = &events[before..];
    assert!(
        taken_back
            .iter()
            .any(|e| e["undone"] == json!(true) && e["confirmed"] == json!(false)),
        "{taken_back:#?}"
    );
    w.mine(2);
    s.sync();
    let again = |e: &Value| more(e) && confirmed(e);
    let events = hooks.wait("that says confirmed once more", &["1042"], again);
    s.stop();

    // Shipped at the first, then a person looks at it, once for all that the event took back and
    // brought; the last event decides nothing.
    let orders: [(&[&str], u64); 1] = [(&["1042"], COIN)];
    let did = the_example_does(w.dir.path(), Some("regtest"), &orders, &events);
    assert_eq!(did[0].len(), 2, "{did:?}");
    assert_eq!(did[0][0], "ship");
    assert!(did[0][1].starts_with("hold: "), "{did:?}");
}

/// While the shop's service has no node it sees no payment. The page of an order then neither asks
/// for money nor says that it expired, and no order is opened; once the node is back, both go on.
#[test]
fn without_its_node_the_listener_asks_for_nothing_and_judges_nothing() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 1, 50);
    s.service.install(wallet(&shop_dir, 7));
    s.sync();
    let token = s.open(&signed("1042", 150_000_000, 3));
    let invoice = s.api(&token);
    assert_eq!(invoice["state"], json!("waiting"));

    w.line.down.store(true, Ordering::SeqCst);
    s.service.sync_once().unwrap_err();
    w.pay(&invoice, 150_000_000);
    w.mine(1);
    let api = format!("/api/invoice/{token}");
    let blind = |when: &str| {
        let (status, answer) = s.get(&api);
        assert_eq!(status, 503, "{when}: {answer}");
        assert!(answer.contains("\"reason\":\"unavailable\""), "{answer}");
        assert!(!answer.contains("expired"), "{when}: {answer}");
    };
    blind("paid, and not seen");
    let next = signed("1043", 150_000_000, 3_600);
    let (status, answer) = s.get(&next);
    assert_eq!(status, 503, "a new order: {answer}");
    let expires = invoice["expires"].as_u64().unwrap();
    while ltr_wallet::wallet::now() <= expires {
        std::thread::sleep(Duration::from_millis(200));
    }
    s.service.sync_once().unwrap_err();
    blind("after the time to pay");
    let made = s.service.wallet().unwrap().lock().unwrap().invoices().len();
    assert_eq!(made, 1, "no invoice for the order that was refused");

    w.line.down.store(false, Ordering::SeqCst);
    s.sync();
    assert_eq!(s.api(&token)["state"], json!("confirmed"));
    s.open(&next);
}

/// A node that answers but is still catching up with the network (after a restart, say) shows the
/// wallet no payment either: the listener then asks for nothing and judges nothing, as without a
/// node, and goes on once the node has caught up.
#[test]
fn with_a_node_that_is_catching_up_the_listener_asks_for_nothing_and_judges_nothing() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 1, 50);
    s.service.install(wallet(&shop_dir, 7));
    let at_tip = || wallet_info(&*s.service)["at_network_tip"].clone();
    assert_eq!(at_tip(), json!(null), "before the first sync");
    s.sync();
    assert_eq!(at_tip(), json!(true));
    let token = s.open(&signed("1042", 150_000_000, 3));
    let invoice = s.api(&token);
    let api = format!("/api/invoice/{token}");

    let height = w.line.node.state().chain.height();
    *w.line.behind.lock().unwrap() = Some(height);
    w.pay(&invoice, 150_000_000);
    w.mine(1);
    s.service.sync_once().unwrap();
    assert_eq!(at_tip(), json!(false));
    let paid = s.get(&api);
    let next = signed("1043", 150_000_000, 3_600);
    let opened = s.get(&next);
    let expires = invoice["expires"].as_u64().unwrap();
    while ltr_wallet::wallet::now() <= expires {
        std::thread::sleep(Duration::from_millis(200));
    }
    s.service.sync_once().unwrap();
    let over = s.get(&api);
    assert_eq!(
        (paid.0, opened.0, over.0),
        (503, 503, 503),
        "paid in a block: {}\n\na new order: {}\n\nafter the time to pay: {}",
        paid.1,
        opened.1,
        over.1
    );

    assert!(!over.1.contains("expired"), "{}", over.1);
    let made = s.service.wallet().unwrap().lock().unwrap().invoices().len();
    assert_eq!(made, 1, "no invoice for the order that was refused");

    *w.line.behind.lock().unwrap() = None;
    s.sync();
    assert_eq!(at_tip(), json!(true));
    assert_eq!(s.api(&token)["state"], json!("confirmed"));
    s.open(&next);
}

/// While the node is catching up, the webhook calls no order expired: a block that the node lacks may
/// have paid it. What the node does show is told as always, and an order that nobody paid is called
/// expired once the node has caught up.
#[test]
fn no_webhook_calls_an_order_expired_while_the_node_is_catching_up() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 1, 50);
    s.service.install(wallet(&shop_dir, 7));
    s.sync();
    w.pay(&s.order("1044", 100_000_000), 100_000_000);
    w.mine(1);
    let paid = s.api(&s.open(&signed("1042", 150_000_000, 3)));
    let unpaid = s.api(&s.open(&signed("1043", 150_000_000, 3)));
    let height = w.line.node.state().chain.height();
    *w.line.behind.lock().unwrap() = Some(height);
    s.sync();
    w.pay(&paid, 150_000_000);
    w.mine(1);
    hooks.wait("of a payment that the node shows", &["1044"], confirmed);
    let expires = unpaid["expires"].as_u64().unwrap();
    while ltr_wallet::wallet::now() <= expires {
        std::thread::sleep(Duration::from_millis(200));
    }
    s.sync();
    std::thread::sleep(Duration::from_secs(3));
    let told = hooks.got.lock().unwrap().clone();
    assert!(!told.iter().any(status("expired")), "too early: {told:#?}");

    *w.line.behind.lock().unwrap() = None;
    s.sync();
    hooks.wait("that says confirmed", &["1042"], confirmed);
    let events = hooks.wait("that says expired", &["1043"], status("expired"));
    s.stop();
    let mut expired = events.iter().filter(|e| status("expired")(e));
    assert!(
        expired.all(|e| e["invoice"]["label"] == json!("1043")),
        "told of a paid order: {events:#?}"
    );
}

/// A request paid in part, in a block, is still open: it holds its place until its time is over.
#[test]
fn a_request_paid_in_part_holds_its_place() {
    let w = World::new();
    let hooks = Hooks::new();
    let shop_dir = w.dir.path().join("shop");
    let s = shop(&w, &shop_dir, &hooks, 1, 1);
    s.service.install(wallet(&shop_dir, 7));
    s.sync();
    let token = s.open(&signed("1042", 150_000_000, 3_600));
    let invoice = s.api(&token);
    let next = signed("1043", 150_000_000, 3_600);
    assert_eq!(s.get(&next).0, 503, "one open request at most");
    w.pay(&invoice, 100_000_000);
    w.mine(1);
    s.sync();
    assert_eq!(s.api(&token)["state"], json!("underpaid"));
    assert_eq!(s.get(&next).0, 503, "the first one may still be paid");
    w.pay(&invoice, 50_000_000);
    w.mine(1);
    s.sync();
    assert_eq!(s.api(&token)["state"], json!("confirmed"));
    s.open(&next);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// The server is lost and an older copy of its wallet directory takes over. It counts its orders
/// and its events from where the copy stood, but a receiver that drops the ids it has handled
/// misses none of them.
#[test]
fn a_service_started_on_an_older_copy_never_gives_an_event_an_old_id() {
    let w = World::new();
    let hooks = Hooks::new();
    let first_dir = w.dir.path().join("shop");
    let s = shop(&w, &first_dir, &hooks, 1, 50);
    s.service.install(wallet(&first_dir, 7));
    s.sync();
    let pay_order = |s: &Shop, reference: &'static str| {
        w.pay(&s.order(reference, 150_000_000), 150_000_000);
        s.sync();
        hooks.wait("of a payment on its way", &[reference], status("pending"));
        w.mine(1);
        s.sync();
        hooks.wait("that says confirmed", &[reference], confirmed)
    };
    pay_order(&s, "1042");
    s.stop();
    let copy = w.dir.path().join("copy");
    copy_dir(&first_dir, &copy);

    // The server goes on, with an order that the copy knows nothing of.
    let s = shop(&w, &first_dir, &hooks, 1, 50);
    s.sync();
    let before = pay_order(&s, "1043");
    s.stop();

    // The copy: its next order has the number of the one before.
    let s = shop(&w, &copy, &hooks, 1, 50);
    s.sync();
    let all = pay_order(&s, "1044");
    s.stop();
    let of = |label: &str| {
        let e = all.iter().find(|e| e["invoice"]["label"] == json!(label));
        e.unwrap().clone()
    };
    let (old, new) = (of("1043"), of("1044"));
    assert_eq!(
        old["invoice"]["id"], new["invoice"]["id"],
        "the same number"
    );
    assert_eq!(old["sequence"], new["sequence"], "and the same count");
    for new in &all[before.len()..] {
        let id = new["id"].as_str().unwrap();
        assert!(
            before.iter().all(|old| old["id"] != new["id"]),
            "{id} again"
        );
        // What receivers accept: the plugin for WooCommerce takes at most 128 of these.
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        assert!(id.len() <= 128 && id.bytes().all(plain), "{id}");
    }
}
