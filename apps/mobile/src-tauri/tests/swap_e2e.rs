//! A swap end to end through the Android app's own wiring, on the host (docs/ANDROID.md, "Swaps"):
//! the app's wallet service (`node::start_with_swaps`: the light client with its fee rate, the
//! service, the swap runtime and its thread) and its page bridge (`Bridge`: every call as the page
//! makes it, in the page's session), against the swap end-to-end harness of `ltr-maker`
//! (`scripts/swap-e2e.sh`): a real `bitcoind -regtest` read through two Esplora shims, two regtest
//! `latarisd` serving compact block filters to the light client, and the demo maker on loopback.
//! Regtest names no wallet service, so the app's Lataris fees are the fallback rate.
//!
//! LTR is sold for BTC twice. The first swap is claimed while the wallet is locked: the keys of
//! open swaps are kept across a lock, the seed is not. In the second the app stops and starts
//! again, as Android ends and restarts its process, and the swap waits for the next unlock.
//!
//! Run with `apps/mobile/scripts/swap-e2e.sh` (it builds `latarisd`; needs `LTR_BITCOIND`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    unreachable_pub
)]

#[path = "../../../../bins/ltr-maker/tests/support/bitcoind.rs"]
#[allow(dead_code)]
mod bitcoind;
#[path = "../../../../bins/ltr-maker/tests/support/esplora_shim.rs"]
#[allow(dead_code)]
mod esplora_shim;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bitcoind::Bitcoind;
use lataris_mobile_lib::bridge::{ApiRequest, Bridge};
use lataris_mobile_lib::node::{Target, start_with_swaps};
use ltr_maker::config::{Config, EXAMPLE};
use ltr_maker::funder::BitcoindFunder;
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{App, beat, serve, spawn_beats};
use ltr_maker::store::RedbStore;
use ltr_primitives::Network;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::clock::SystemClock;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::http::{JsonRpc, RpcAuth, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::NodeTreeRules;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::record::State;
use ltr_wallet::WalletOptions;
use ltr_wallet::file::KdfParams;
use ltr_wallet_api::swap::{BitcoinSources, SwapConfig};
use ltr_walletd::service::Service;
use serde_json::{Value, json};

const NETS: SwapNetworks = SwapNetworks {
    lataris: Network::Regtest,
    bitcoin: BtcNetwork::Regtest,
};
const PASSWORD: &str = "an e2e wallet password";
const MAKER_SEED: [u8; 64] = [22; 64];
const MINER_SEED: [u8; 64] = [33; 64];
/// The longest a browser session's unlock may last (walletd's `MAX_WEB_UNLOCK_SECS`).
const UNLOCK_SECS: u64 = 300;
/// How long a swap step may take to show: the light client waits for both filter peers.
const STEP_SECS: u64 = 180;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_until(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(secs),
            "waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// A regtest `latarisd` serving compact block filters (`LTR_LATARISD`, default the main
/// workspace's debug build); stopped on drop.
struct Ltr {
    child: Child,
    dir: PathBuf,
    rpc_port: u16,
    p2p_port: u16,
}

impl Ltr {
    fn start(dir: &Path) -> Self {
        let bin = std::env::var_os("LTR_LATARISD").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/debug/latarisd"),
            PathBuf::from,
        );
        std::fs::create_dir_all(dir).unwrap();
        let (rpc_port, p2p_port) = (free_port(), free_port());
        let log = std::fs::File::create(dir.join("latarisd.log")).unwrap();
        let child = Command::new(&bin)
            .args(["--network", "regtest", "--blockfilterindex", "--datadir"])
            .arg(dir)
            .args(["--rpcport", &rpc_port.to_string()])
            .args(["--p2pport", &p2p_port.to_string()])
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap_or_else(|e| panic!("start {}: {e}", bin.display()));
        let n = Self {
            child,
            dir: dir.to_owned(),
            rpc_port,
            p2p_port,
        };
        wait_until("latarisd", 60, || {
            n.rpc().call("getblockcount", json!([])).is_ok()
        });
        n
    }

    fn rpc(&self) -> JsonRpc {
        JsonRpc::with_auth(
            "latarisd",
            &format!("http://127.0.0.1:{}/", self.rpc_port),
            RpcAuth::Cookie(self.dir.join("regtest").join(".cookie")),
            UreqHttp::new(true),
        )
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.rpc()
            .call(method, params)
            .unwrap_or_else(|e| panic!("latarisd {method}: {e}"))
    }

    fn p2p_addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.p2p_port))
    }

    fn connect(&self, other: &Self) {
        self.call("addnode", json!([other.p2p_addr().to_string(), "add"]));
    }

    fn height(&self) -> u64 {
        self.call("getblockcount", json!([])).as_u64().unwrap()
    }

    /// The filter index has caught up with the tip.
    fn wait_index(&self) {
        wait_until("the filter index", 60, || {
            let tip = self.call("getblockcount", json!([]));
            let info = self.call("getindexinfo", json!([]));
            let i = &info["basic block filter index"];
            i["synced"] == json!(true) && i["best_block_height"] == tip
        });
    }

    /// A one-key Lataris side over this node (the maker's, the miner's).
    fn chain(&self, seed: &[u8; 64]) -> Arc<NodeLataris> {
        let key = ltr_wallet::derive::derive_key(
            seed,
            &ltr_wallet::KeyPath::new(Network::Regtest, ltr_wallet::KeyChain::Receive, 0),
        );
        Arc::new(NodeLataris::new(self.rpc(), Network::Regtest, key, 2))
    }
}

impl Drop for Ltr {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Wallet options that make the test quick: a tiny key derivation (regtest is not held to the
/// floor) and a small key pool.
fn quick() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 20,
        ..WalletOptions::default()
    }
}

/// The Android app's wallet service and its page bridge, made as `lib.rs` makes them.
struct Phone {
    service: Arc<Service>,
    bridge: Bridge,
}

impl Phone {
    fn start(files: &Path, peers: Vec<SocketAddr>, swaps: SwapConfig) -> Self {
        let target = Target {
            network: Network::Regtest,
            peers,
        };
        let r = start_with_swaps(files, &target, quick(), swaps).unwrap();
        Self {
            bridge: Bridge::new(r.router, r.authorization),
            service: r.service,
        }
    }

    /// Android ends the process: every thread stops and the service, its light client and its
    /// wallet's files are let go; the files stay.
    fn end(self) {
        let gone = Arc::downgrade(&self.service);
        self.service.stop();
        drop(self);
        wait_until("the wallet service's threads to end", 120, || {
            gone.strong_count() == 0
        });
    }

    /// A JSON-RPC call as the page makes it (`fetch("/api/rpc")`, through `shim.js` and the `api`
    /// command): its `result`.
    fn call(&self, rt: &tokio::runtime::Runtime, method: &str, params: Value) -> Value {
        let shown = params.to_string();
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let reply = rt.block_on(self.bridge.call(ApiRequest {
            method: "POST".into(),
            path: "/api/rpc".into(),
            headers: HashMap::from([("content-type".into(), "application/json".into())]),
            body: Some(body.to_string()),
        }));
        let v: Value = serde_json::from_str(&reply.body)
            .unwrap_or_else(|e| panic!("{method}: {e}: {}", reply.body));
        assert!(v["error"].is_null(), "{method} {shown}: {}", v["error"]);
        v["result"].clone()
    }
}

struct World {
    rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    btc: Bitcoind,
    a: Ltr,
    b: Ltr,
    maker: Arc<Engine>,
    maker_url: String,
    miner_btc: String,
    miner_ltr: String,
    swaps: SwapConfig,
    phone: Option<Phone>,
}

fn world() -> World {
    let bin_btc = bitcoind::binary().expect("set LTR_BITCOIND to a verified bitcoind");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();

    let btc = Bitcoind::start(&bin_btc, &dir.path().join("btc"));
    btc.set_time(now());
    for w in ["miner", "maker", "taker"] {
        btc.call("createwallet", json!([w]));
    }
    let miner_btc = btc
        .wallet_call("miner", "getnewaddress", json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    btc.mine_to(101, &miner_btc);
    let maker_addr = btc.wallet_call("maker", "getnewaddress", json!([]));
    btc.wallet_call("miner", "sendtoaddress", json!([maker_addr, "5.0"]));
    btc.mine_to(1, &miner_btc);

    // Two regtest nodes serving filters: the light client cross-checks them.
    let a = Ltr::start(&dir.path().join("ltr-a"));
    let b = Ltr::start(&dir.path().join("ltr-b"));
    b.connect(&a);
    let miner_ltr = a.chain(&MINER_SEED).address().unwrap();
    let maker_ltr = a.chain(&MAKER_SEED);
    a.call(
        "generatetoaddress",
        json!([5, maker_ltr.address().unwrap()]),
    );

    // The demo maker, on loopback, on the wall clock.
    let mut config = Config::from_toml(EXAMPLE).unwrap();
    config.kill_switch = dir.path().join("PAUSED");
    config.data_dir = dir.path().join("maker");
    config.behind_proxy = false;
    config.risk.per_ip_per_min = 1_000;
    // Every swap of the test comes from this one machine: more than one may be unpaid at once.
    config.risk.max_reserved_per_client = 10;
    config.risk.btc_fee_reserve = 10_000;
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let records = Arc::new(RedbStore::open(&config.data_dir.join("swaps.redb")).unwrap());
    let maker = Arc::new(
        Engine::new(EngineParts {
            keys: SwapKeys::from_seed(&MAKER_SEED, NETS).unwrap(),
            store: records.clone(),
            btc: Arc::new(BtcQuorum::own_node(btc.source(None), BtcNetwork::Regtest)),
            ltr: maker_ltr,
            rules: Arc::new(NodeTreeRules),
            clock: Arc::new(SystemClock),
        })
        .unwrap()
        .with_funder(Arc::new(BitcoindFunder::new(
            btc.source(Some("maker")),
            BtcNetwork::Regtest,
            10_000,
        )))
        .with_rounds(records.clone()),
    );
    // As the service does it: once before anything is accepted, then every half minute.
    let time = {
        let maker = maker.clone();
        move || maker.time()
    };
    beat(time(), &*records).unwrap();
    let _beats = spawn_beats(time, records);
    let app = Arc::new(App {
        engine: maker.clone(),
        evm: None,
        gas: None,
        config,
        limiter: Mutex::new(RateLimiter::default()),
        clock: Arc::new(SystemClock),
        clients: Arc::new(ltr_maker::store::MemClients::default()),
    });
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let maker_url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(serve(app, listener));

    // Two Esplora servers for the wallet's quorum.
    let (sa, _) = esplora_shim::spawn(&rt, btc.source(None) as Arc<dyn BitcoinSource>);
    let (sb, _) = esplora_shim::spawn(&rt, btc.source(None) as Arc<dyn BitcoinSource>);

    // The app's own regtest swap settings (the light client's fee rate on), given regtest's
    // Bitcoin servers and the maker, stepped every second.
    let swaps = SwapConfig {
        bitcoin: BitcoinSources::Esplora(vec![sa, sb]),
        makers: vec![maker_url.clone()],
        step_every: Duration::from_secs(1),
        ..lataris_mobile_lib::swaps::config(Network::Regtest)
    };
    assert!(swaps.lataris_fee_estimates);
    let phone = Phone::start(
        &dir.path().join("phone"),
        vec![a.p2p_addr(), b.p2p_addr()],
        swaps.clone(),
    );
    let w = World {
        rt,
        dir,
        btc,
        a,
        b,
        maker,
        maker_url,
        miner_btc,
        miner_ltr,
        swaps,
        phone: Some(phone),
    };

    // The wallet: made in the page, given coins by the regtest miner.
    w.call("createwallet", json!([PASSWORD]));
    let addr = w.call("getnewaddress", json!([]));
    w.a.call("generatetoaddress", json!([5, addr]));
    let miner = w.miner_ltr.clone();
    w.a.call("generatetoaddress", json!([101, miner]));
    w.settle();
    wait_until("a spendable balance in the app", 300, || {
        w.call("getbalances", json!([]))["confirmed_units"]
            .as_u64()
            .unwrap_or(0)
            > 0
    });
    let info = w.call("getswapinfo", json!([]));
    assert_eq!(info["available"], true, "{info}");
    assert_eq!(info["makers"].as_array().map(Vec::len), Some(1), "{info}");
    // Regtest names no wallet service: the light client's rate is ten times the floor.
    assert_eq!(w.phone().service.node().fee_rate(6), Some(10));
    w
}

impl World {
    fn phone(&self) -> &Phone {
        self.phone.as_ref().unwrap()
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.phone().call(&self.rt, method, params)
    }

    /// Android ends the app's process and starts it again on the same files.
    fn restart_phone(&mut self) {
        self.phone.take().unwrap().end();
        self.phone = Some(Phone::start(
            &self.dir.path().join("phone"),
            vec![self.a.p2p_addr(), self.b.p2p_addr()],
            self.swaps.clone(),
        ));
    }

    /// Both nodes at the same tip, with their filters.
    fn settle(&self) {
        let tip = self.a.height();
        wait_until("node b to follow node a", 60, || self.b.height() == tip);
        self.a.wait_index();
        self.b.wait_index();
    }

    fn mine_btc(&self, n: u32) {
        self.btc.mine_to(n, &self.miner_btc);
    }

    fn mine_ltr(&self, n: u32) {
        self.a.call("generatetoaddress", json!([n, self.miner_ltr]));
        self.settle();
    }

    /// The app's lock reached the node the maker reads.
    fn wait_lock_relayed(&self) {
        wait_until("the app's lock in node a's mempool", 60, || {
            self.a
                .call("getrawmempool", json!([]))
                .as_array()
                .is_some_and(|m| !m.is_empty())
        });
    }

    fn maker_step(&self, id: &str) -> State {
        let mut raw = [0u8; 16];
        hex::decode_to_slice(id, &mut raw).unwrap();
        self.maker.step(&raw).unwrap()
    }

    fn best_quote(&self, direction: &str, amount: &str) -> Value {
        let q = self.call(
            "getswapquotes",
            json!({ "direction": direction, "amount": amount }),
        );
        assert_eq!(q["errors"], json!([]), "{q:#}");
        q["quotes"][0].clone()
    }

    fn start(&self, quote: &Value, btc_address: &str) -> String {
        let r = self.call(
            "startswap",
            json!({ "quote": quote["quote"], "maker_url": self.maker_url, "btc_address": btc_address }),
        );
        r["id"].as_str().unwrap().to_owned()
    }

    fn wait_swap(&self, id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let v = self.call("getswap", json!({ "id": id }));
            if done(&v) {
                return v;
            }
            assert!(
                start.elapsed() < Duration::from_secs(STEP_SECS),
                "waiting for {what}: {v:#}"
            );
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn state_is(&self, id: &str, state: &str) -> Value {
        self.wait_swap(id, state, |v| v["state"] == state)
    }

    fn btc_address(&self) -> String {
        self.btc
            .wallet_call("taker", "getnewaddress", json!(["", "bech32"]))
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn btc_received(&self, address: &str) -> u64 {
        let script = ltr_swap::btc::address::to_script(address, BtcNetwork::Regtest).unwrap();
        self.btc
            .source(None)
            .script_utxos(&script, 0)
            .unwrap()
            .iter()
            .map(|u| u.value)
            .sum()
    }
}

#[test]
#[ignore = "needs bitcoind and latarisd: apps/mobile/scripts/swap-e2e.sh"]
fn the_app_sells_ltr_for_btc_through_its_own_wiring() {
    let mut w = world();

    // 1. Claimed while the wallet is locked.
    let to = w.btc_address();
    w.call("unlock", json!([PASSWORD, UNLOCK_SECS]));
    let quote = w.best_quote("sell_ltr_for_btc", "10");
    let id = w.start(&quote, &to);
    let v = w.state_is(&id, "locked");
    assert_eq!(v["own_lock"]["chain"], "lataris", "{v:#}");
    assert_eq!(v["payout_address"], to);
    w.call("lock", json!([]));
    let v = w.call("getswap", json!({ "id": id }));
    assert_eq!(v["keys_in_memory"], true, "an open swap's keys stay: {v:#}");
    {
        let runtime = w.phone().service.swaps().unwrap();
        wait_until("the seed's swap keys to leave memory", 30, || {
            !runtime.full_keys_in_memory()
        });
    }
    w.wait_lock_relayed();
    w.mine_ltr(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked BTC");
    w.mine_btc(1);
    let v = w.state_is(&id, "claiming");
    assert_eq!(v["claim"]["to"], to);
    assert_eq!(
        w.call("getwalletinfo", json!([]))["locked"],
        true,
        "claimed while locked"
    );
    assert_eq!(w.maker_step(&id), State::Claiming, "the maker read x");
    w.mine_btc(1);
    w.mine_ltr(1);
    let v = w.state_is(&id, "done");
    assert_eq!(v["step"], 3);
    assert_eq!(w.maker_step(&id), State::Done);
    let got = w.btc_received(&to);
    assert!(
        got > 0 && got <= quote["maker_locks_units"].as_u64().unwrap(),
        "the BTC came to the address given: {got}"
    );

    // 2. The app's process ends in the middle of a swap and starts again.
    let to = w.btc_address();
    w.call("unlock", json!([PASSWORD, UNLOCK_SECS]));
    let quote = w.best_quote("sell_ltr_for_btc", "10");
    let id = w.start(&quote, &to);
    w.state_is(&id, "locked");
    w.wait_lock_relayed();
    w.restart_phone();
    let v = w.call("getswap", json!({ "id": id }));
    assert_eq!(v["state"], "locked", "the record survived: {v:#}");
    assert_eq!(v["keys_in_memory"], false, "no key before the next unlock");
    w.mine_ltr(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked BTC");
    w.mine_btc(1);
    let v = w.wait_swap(&id, "the wait for an unlock", |v| v["next"] == "unlock");
    assert_eq!(v["state"], "locked", "{v:#}");
    w.call("unlock", json!([PASSWORD, UNLOCK_SECS]));
    let v = w.state_is(&id, "claiming");
    assert_eq!(v["claim"]["to"], to);
    assert_eq!(w.maker_step(&id), State::Claiming, "the maker read x");
    w.mine_btc(1);
    w.mine_ltr(1);
    w.state_is(&id, "done");
    assert_eq!(w.maker_step(&id), State::Done);
    assert!(w.btc_received(&to) > 0);
    assert_eq!(
        w.call("listswaps", json!([])).as_array().map(Vec::len),
        Some(2)
    );
}
