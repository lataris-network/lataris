//! Swaps end to end through the wallet service: a real `ltr-walletd` process (its JSON-RPC API, as
//! the swap screens call it) on a real `latarisd` regtest, a real `bitcoind -regtest` read through
//! two Esplora shims, and the maker kit (the demo maker) on loopback. The wallet funds its side
//! with its own PSLTs, keeps the swaps in its database, steps them by itself, and is killed and
//! started again in the middle of one.
//!
//! Run with `scripts/swap-e2e.sh walletd_` (it builds `latarisd` and `ltr-walletd`).
#![allow(
    clippy::print_stderr,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    unreachable_pub
)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_functional_tests::{Daemon, free_port};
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
use serde_json::{Value, json};
use support::bitcoind::Bitcoind;

const NETS: SwapNetworks = SwapNetworks {
    lataris: Network::Regtest,
    bitcoin: BtcNetwork::Regtest,
};
const PASSWORD: &str = "an e2e wallet password";
const MAKER_SEED: [u8; 64] = [22; 64];
const MINER_SEED: [u8; 64] = [33; 64];

fn bin(env: &str, name: &str) -> PathBuf {
    std::env::var_os(env).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/debug/{name}")),
        PathBuf::from,
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn node_chain(ltr: &Daemon, seed: &[u8; 64]) -> Arc<NodeLataris> {
    let cookie = ltr.datadir().join("regtest").join(".cookie");
    let rpc = JsonRpc::with_auth(
        "latarisd",
        &format!("http://127.0.0.1:{}/", ltr.rpc_port()),
        RpcAuth::Cookie(cookie),
        UreqHttp::new(true),
    );
    let key = ltr_wallet::derive::derive_key(
        seed,
        &ltr_wallet::KeyPath::new(Network::Regtest, ltr_wallet::KeyChain::Receive, 0),
    );
    Arc::new(NodeLataris::new(rpc, Network::Regtest, key, 2))
}

/// An `ltr-walletd` process, as the desktop app runs it.
struct Walletd {
    child: Child,
    args: Vec<String>,
    log: PathBuf,
    rpc: JsonRpc,
}

impl Walletd {
    fn start(dir: &Path, ltr: &Daemon, shims: &[String]) -> Self {
        let port = free_port();
        let mut args = vec![
            "--network".to_owned(),
            "regtest".to_owned(),
            "--datadir".to_owned(),
            dir.join("data").display().to_string(),
            "--walletdir".to_owned(),
            dir.join("wallet").display().to_string(),
            "--rpcport".to_owned(),
            port.to_string(),
            "--node-url".to_owned(),
            format!("http://127.0.0.1:{}/", ltr.rpc_port()),
            "--node-cookie".to_owned(),
            ltr.datadir()
                .join("regtest")
                .join(".cookie")
                .display()
                .to_string(),
            "--poll-ms".to_owned(),
            "500".to_owned(),
            "--swap-step-secs".to_owned(),
            "1".to_owned(),
        ];
        for s in shims {
            args.push("--swap-esplora".to_owned());
            args.push(s.clone());
        }
        let log = dir.join("walletd.log");
        let rpc = JsonRpc::with_auth(
            "ltr-walletd",
            &format!("http://127.0.0.1:{port}/"),
            RpcAuth::Cookie(dir.join("wallet").join(".cookie")),
            UreqHttp::new(true),
        );
        let child = Self::spawn(&args, &log);
        let w = Self {
            child,
            args,
            log,
            rpc,
        };
        w.wait_ready();
        w
    }

    fn spawn(args: &[String], log: &Path) -> Child {
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        Command::new(bin("LTR_WALLETD", "ltr-walletd"))
            .args(args)
            .env("LTR_LOG", "info,ltr_wallet_api=debug")
            .stdout(Stdio::null())
            .stderr(out)
            .spawn()
            .expect("start ltr-walletd")
    }

    fn wait_ready(&self) {
        let start = Instant::now();
        while self.try_call("getwalletinfo", json!([])).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "ltr-walletd did not start:\n{}",
                self.log_tail()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    }

    /// Killed without warning (a crash, a power cut), then started again.
    fn crash_and_restart(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.child = Self::spawn(&self.args, &self.log);
        self.wait_ready();
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        match self.rpc.call_raw(method, params) {
            Ok(r) => r,
            Err(e) => Err((0, e.to_string())),
        }
    }

    fn call(&self, method: &str, params: Value) -> Value {
        let shown = params.to_string();
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method} {shown}: {e:?}\n{}", self.log_tail()))
    }

    /// Poll `getswap` until `done` holds of it.
    fn wait_swap(&self, id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let v = self.call("getswap", json!({ "id": id }));
            if done(&v) {
                return v;
            }
            assert!(
                start.elapsed() < Duration::from_secs(90),
                "waiting for {what}: {v:#}\n{}",
                self.log_tail()
            );
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    fn state_is(&self, id: &str, state: &str) -> Value {
        self.wait_swap(id, state, |v| v["state"] == state)
    }
}

impl Drop for Walletd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct World {
    rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    btc: Bitcoind,
    ltr: Daemon,
    maker: Arc<Engine>,
    maker_url: String,
    miner_btc: String,
    miner_ltr: String,
    wallet: Walletd,
}

fn world() -> World {
    let bin_btc = support::bitcoind::binary().expect("set LTR_BITCOIND to a verified bitcoind");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();

    let btc = Bitcoind::start(&bin_btc, &dir.path().join("btc"));
    btc.set_time(now());
    btc.call("createwallet", json!(["miner"]));
    btc.call("createwallet", json!(["maker"]));
    btc.call("createwallet", json!(["taker"]));
    let miner_btc = btc
        .wallet_call("miner", "getnewaddress", json!([]))
        .as_str()
        .unwrap()
        .to_owned();
    btc.mine_to(101, &miner_btc);
    let maker_addr = btc.wallet_call("maker", "getnewaddress", json!([]));
    btc.wallet_call("miner", "sendtoaddress", json!([maker_addr, "5.0"]));
    btc.mine_to(1, &miner_btc);

    let ltr = Daemon::start(
        &bin("LTR_LATARISD", "latarisd"),
        &dir.path().join("ltr"),
        &[],
    );
    let miner_ltr = node_chain(&ltr, &MINER_SEED).address().unwrap();
    let maker_ltr = node_chain(&ltr, &MAKER_SEED);
    ltr.call(
        "generatetoaddress",
        json!([5, maker_ltr.address().unwrap()]),
    );

    // The demo maker, on loopback, on the wall clock.
    let mut config = Config::from_toml(EXAMPLE).unwrap();
    config.kill_switch = dir.path().join("PAUSED");
    config.data_dir = dir.path().join("maker");
    config.behind_proxy = false;
    config.risk.per_ip_per_min = 1_000;
    // Every swap of the test comes from this one machine: more than one may wait for its deposit.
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
        clients: Arc::new(ltr_maker::store::MemClients::default()),
        clock: Arc::new(SystemClock),
    });
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let maker_url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(serve(app, listener));

    // Two Esplora servers for the wallet's quorum.
    let (a, _) = support::esplora_shim::spawn(&rt, btc.source(None) as Arc<dyn BitcoinSource>);
    let (b, _) = support::esplora_shim::spawn(&rt, btc.source(None) as Arc<dyn BitcoinSource>);

    // The wallet: made over its API, given test coins, unlocked, the maker added.
    let wallet = Walletd::start(dir.path(), &ltr, &[a, b]);
    wallet.call("createwallet", json!({ "password": PASSWORD }));
    let addr = wallet.call("getnewaddress", json!([]));
    ltr.call("generatetoaddress", json!([5, addr]));
    ltr.call("generatetoaddress", json!([101, miner_ltr]));
    let start = Instant::now();
    while wallet.call("getbalances", json!([]))["confirmed_units"]
        .as_u64()
        .unwrap_or(0)
        == 0
    {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the wallet never synced"
        );
        std::thread::sleep(Duration::from_millis(300));
    }
    wallet.call("unlock", json!([PASSWORD, 3_600]));
    let info = wallet.call("getswapinfo", json!([]));
    assert_eq!(info["available"], true, "{info}");
    let m = wallet.call(
        "addswapmaker",
        json!({ "url": maker_url, "name": "Demo maker" }),
    );
    assert_eq!(m["source"], "added");
    World {
        rt,
        dir,
        btc,
        ltr,
        maker,
        maker_url,
        miner_btc,
        miner_ltr,
        wallet,
    }
}

impl World {
    fn mine_btc(&self, n: u32) {
        self.btc.mine_to(n, &self.miner_btc);
    }

    fn mine_ltr(&self, n: u32) {
        self.ltr
            .call("generatetoaddress", json!([n, self.miner_ltr]));
    }

    fn maker_step(&self, id: &str) -> State {
        let mut raw = [0u8; 16];
        hex::decode_to_slice(id, &mut raw).unwrap();
        let state = self.maker.step(&raw).unwrap();
        let rec = self.maker.store().get(&raw).unwrap().unwrap();
        if !rec.attention.is_empty() {
            eprintln!("maker attention: {:?}", rec.attention);
        }
        state
    }

    /// The best quote for `amount` in `direction`, from the demo maker.
    fn best_quote(&self, direction: &str, amount: &str) -> Value {
        let q = self.wallet.call(
            "getswapquotes",
            json!({ "direction": direction, "amount": amount }),
        );
        assert_eq!(q["errors"], json!([]), "{q:#}");
        let best = q["quotes"][0].clone();
        assert_eq!(best["maker"]["name"], "Demo maker");
        assert!(
            best["get_units"].as_u64().unwrap() < best["maker_locks_units"].as_u64().unwrap(),
            "fees come off what the maker locks: {best:#}"
        );
        best
    }

    fn start(&self, quote: &Value, btc_address: Option<&str>) -> String {
        let mut p = json!({ "quote": quote["quote"], "maker_url": self.maker_url });
        if let Some(a) = btc_address {
            p["btc_address"] = json!(a);
        }
        let r = self.wallet.call("startswap", p);
        r["id"].as_str().unwrap().to_owned()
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
#[ignore = "needs bitcoind, latarisd and ltr-walletd: scripts/swap-e2e.sh walletd_"]
fn walletd_sells_ltr_for_btc() {
    let mut w = world();
    let before = w.wallet.call("getbalances", json!([]))["total_units"]
        .as_u64()
        .unwrap();
    let to = w
        .btc
        .wallet_call("taker", "getnewaddress", json!(["", "bech32"]))
        .as_str()
        .unwrap()
        .to_owned();
    let quote = w.best_quote("sell_ltr_for_btc", "10");
    let id = w.start(&quote, Some(&to));
    // Funded at once, by the wallet's own PSLT, the memo beside the lock.
    let v = w.wallet.state_is(&id, "locked");
    assert_eq!(v["step"], 2);
    assert_eq!(v["own_lock"]["chain"], "lataris");
    assert_eq!(v["payout_address"], to);
    let pending = w.wallet.call("getbalances", json!([]));
    assert!(
        pending["total_units"].as_u64().unwrap() < before - 1_000_000_000 + 1,
        "the lock left the wallet: {pending}"
    );
    // The wallet service dies and comes back; it is locked, so it holds no key at all.
    w.wallet.crash_and_restart();
    let v = w.wallet.call("getswap", json!({ "id": id }));
    assert_eq!(v["state"], "locked", "the record survived: {v:#}");
    assert_eq!(v["keys_in_memory"], false);
    w.mine_ltr(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked BTC");
    w.mine_btc(1);
    // Ready to claim, but the claim needs the secret: the wallet waits for its unlock.
    let v = w.wallet.wait_swap(&id, "unlock", |v| v["next"] == "unlock");
    assert_eq!(v["state"], "locked", "{v:#}");
    assert_eq!(v["maker_lock"]["chain"], "bitcoin");
    w.wallet.call("unlock", json!([PASSWORD, 3_600]));
    let v = w.wallet.state_is(&id, "claiming");
    assert_eq!(v["claim"]["to"], to);
    assert_eq!(w.maker_step(&id), State::Claiming, "the maker read x");
    w.mine_btc(1);
    w.mine_ltr(1);
    let v = w.wallet.state_is(&id, "done");
    assert_eq!(v["step"], 3);
    assert_eq!(w.maker_step(&id), State::Done);
    let got = w.btc_received(&to);
    assert!(
        got > 0 && got <= quote["maker_locks_units"].as_u64().unwrap(),
        "the BTC came to the address given: {got}"
    );
    let list = w.wallet.call("listswaps", json!([]));
    assert_eq!(list.as_array().unwrap().len(), 1);
    let _ = (&w.rt, &w.dir);
}

#[test]
#[ignore = "needs bitcoind, latarisd and ltr-walletd: scripts/swap-e2e.sh walletd_"]
fn walletd_buys_ltr_with_btc() {
    let w = world();
    // A swap called off before anything is locked.
    let quote = w.best_quote("sell_btc_for_ltr", "0.001");
    let dropped = w.start(&quote, None);
    let v = w.wallet.call("getswap", json!({ "id": dropped }));
    assert_eq!(v["next"], "send_deposit");
    assert_eq!(v["can_cancel"], true);
    let r = w.wallet.call("cancelswap", json!({ "id": dropped }));
    assert_eq!(r["state"], "abandoned");

    let before = w.wallet.call("getbalances", json!([]))["total_units"]
        .as_u64()
        .unwrap();
    let quote = w.best_quote("sell_btc_for_ltr", "0.001");
    let id = w.start(&quote, None);
    let v = w.wallet.call("getswap", json!({ "id": id }));
    assert_eq!(v["state"], "accepted");
    assert_eq!(v["next"], "send_deposit");
    let deposit = v["deposit"]["address"].as_str().unwrap().to_owned();
    let at_least = v["deposit"]["at_least"].as_str().unwrap().to_owned();
    // The user pays the deposit address from any Bitcoin wallet.
    w.btc
        .wallet_call("miner", "sendtoaddress", json!([deposit, at_least]));
    w.mine_btc(1);
    w.wallet.state_is(&id, "locked");
    w.mine_btc(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked LTR");
    w.mine_ltr(1);
    w.wallet.state_is(&id, "claiming");
    assert_eq!(w.maker_step(&id), State::Claiming);
    w.mine_ltr(1);
    w.mine_btc(1);
    w.wallet.state_is(&id, "done");
    assert_eq!(w.maker_step(&id), State::Done);
    let start = Instant::now();
    loop {
        let after = w.wallet.call("getbalances", json!([]))["total_units"]
            .as_u64()
            .unwrap();
        if after > before {
            let got = after - before;
            let locked = quote["maker_locks_units"].as_u64().unwrap();
            assert!(
                got > locked - 500_000 && got <= locked,
                "the LTR came to this wallet: {got} of {locked}"
            );
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "no LTR arrived");
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[test]
#[ignore = "needs bitcoind, latarisd and ltr-walletd: scripts/swap-e2e.sh walletd_"]
fn walletd_refunds_btc_when_the_maker_never_locks() {
    let w = world();
    let quote = w.best_quote("sell_btc_for_ltr", "0.001");
    let id = w.start(&quote, None);
    let v = w.wallet.call("getswap", json!({ "id": id }));
    let deposit = v["deposit"]["address"].as_str().unwrap().to_owned();
    let at_least = v["deposit"]["at_least"].as_str().unwrap().to_owned();
    w.btc
        .wallet_call("miner", "sendtoaddress", json!([deposit, at_least]));
    w.mine_btc(1);
    let v = w.wallet.state_is(&id, "locked");
    assert_eq!(v["can_refund_now"], false);
    let e = w
        .wallet
        .try_call("refundswap", json!({ "id": id }))
        .unwrap_err();
    assert!(e.1.contains("opens in"), "{e:?}");
    // The maker is offline and never locks. Bitcoin's median time passes T1.
    let t1 = v["refund_at"].as_u64().unwrap();
    w.btc.set_time(t1 + 3_600);
    w.mine_btc(12);
    let v = w.wallet.state_is(&id, "refunding");
    assert_eq!(v["refund"]["chain"], "bitcoin");
    w.mine_btc(1);
    w.wallet.state_is(&id, "refunded");
    let back = w.btc_received(&deposit);
    assert!(
        back > quote["pay_units"].as_u64().unwrap() / 2,
        "the BTC came back to the swap's deposit address: {back}"
    );
}
