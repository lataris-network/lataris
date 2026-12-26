//! End to end on local chains: a real `bitcoind -regtest` (the verified release, outside the
//! repository) and a real `latarisd` regtest, where the policy-tree rule is active from genesis.
//! The maker kit serves its HTTP API on loopback; the taker reads Bitcoin through two Esplora
//! shims (a quorum) and talks to the maker over HTTP.
//!
//! Run with `scripts/swap-e2e.sh` (it builds `latarisd` and runs these `#[ignore]` tests).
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
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ltr_functional_tests::Daemon;
use ltr_maker::config::{Config, EXAMPLE};
use ltr_maker::funder::BitcoindFunder;
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{App, beat, serve};
use ltr_maker::store::RedbStore;
use ltr_primitives::Network;
use ltr_swap::btc::esplora::Esplora;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::script::p2wpkh;
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::client::MakerClient;
use ltr_swap::clock::{Clock as _, ManualClock};
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::http::{JsonRpc, RpcAuth, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::NodeTreeRules;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::protocol::{MakerApi, QuoteRequest};
use ltr_swap::record::State;
use ltr_swap::store::{FileStore, SwapStore};
use ltr_swap::terms::Direction;
use serde_json::json;
use support::bitcoind::Bitcoind;

const NETS: SwapNetworks = SwapNetworks {
    lataris: Network::Regtest,
    bitcoin: BtcNetwork::Regtest,
};
const SATS: u64 = 100_000;
const LTR: u64 = 1_000_000_000;

fn latarisd_bin() -> PathBuf {
    std::env::var_os("LTR_LATARISD").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/latarisd"),
        PathBuf::from,
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn ltr_key(seed: &[u8; 64]) -> ltr_crypto::mldsa::SecretKey {
    ltr_wallet::derive::derive_key(
        seed,
        &ltr_wallet::KeyPath::new(Network::Regtest, ltr_wallet::KeyChain::Receive, 0),
    )
}

fn node_chain(ltr: &Daemon, seed: &[u8; 64]) -> Arc<NodeLataris> {
    let cookie = ltr.datadir().join("regtest").join(".cookie");
    let rpc = JsonRpc::with_auth(
        "latarisd",
        &format!("http://127.0.0.1:{}/", ltr.rpc_port()),
        RpcAuth::Cookie(cookie),
        UreqHttp::new(true),
    );
    Arc::new(NodeLataris::new(rpc, Network::Regtest, ltr_key(seed), 2))
}

const TAKER_SEED: [u8; 64] = [11; 64];
const MAKER_SEED: [u8; 64] = [22; 64];
const MINER_SEED: [u8; 64] = [33; 64];

struct World {
    rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    btc: Bitcoind,
    ltr: Daemon,
    clock: Arc<ManualClock>,
    taker: Arc<Engine>,
    taker_ltr: Arc<NodeLataris>,
    maker: Arc<Engine>,
    /// The maker's records, which also note that its service runs.
    records: Arc<RedbStore>,
    api: MakerClient,
    maker_pk: ltr_crypto::mldsa::PublicKey,
    miner_btc: String,
    miner_ltr: String,
    shims: Vec<String>,
    /// How far the second shim's tip lags (0: honest).
    lie: Arc<std::sync::atomic::AtomicU64>,
}

fn taker_engine(
    w_dir: &Path,
    shims: &[String],
    ltr: Arc<NodeLataris>,
    clock: Arc<ManualClock>,
    store: Option<Arc<dyn SwapStore>>,
) -> Engine {
    let http = UreqHttp::new(true);
    let sources: Vec<Arc<dyn BitcoinSource>> = shims
        .iter()
        .map(|u| {
            Arc::new(Esplora::new(u, BtcNetwork::Regtest, http.clone())) as Arc<dyn BitcoinSource>
        })
        .collect();
    let store = store.unwrap_or_else(|| Arc::new(FileStore::open(&w_dir.join("taker")).unwrap()));
    Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&TAKER_SEED, NETS).unwrap(),
        store,
        btc: Arc::new(BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap()),
        ltr,
        rules: Arc::new(NodeTreeRules),
        clock,
    })
    .unwrap()
}

fn maker_config(dir: &Path) -> Config {
    let mut config = Config::from_toml(EXAMPLE).unwrap();
    config.kill_switch = dir.join("PAUSED");
    config.data_dir = dir.join("maker");
    config.behind_proxy = false;
    config.risk.per_ip_per_min = 1_000;
    config.risk.btc_fee_reserve = 10_000;
    config
}

/// The maker's engine on `records`.
fn maker_engine(
    config: &Config,
    btc: &Bitcoind,
    ltr: Arc<NodeLataris>,
    clock: &Arc<ManualClock>,
    records: &Arc<RedbStore>,
) -> Arc<Engine> {
    let kill = config.kill_switch.clone();
    let engine = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&MAKER_SEED, NETS).unwrap(),
        store: records.clone(),
        btc: Arc::new(BtcQuorum::own_node(btc.source(None), BtcNetwork::Regtest)),
        ltr,
        rules: Arc::new(NodeTreeRules),
        clock: clock.clone(),
    })
    .unwrap()
    .with_funder(Arc::new(BitcoindFunder::new(
        btc.source(Some("maker")),
        BtcNetwork::Regtest,
        10_000,
    )))
    .with_pause(Arc::new(move || kill.exists()))
    .with_rounds(records.clone());
    Arc::new(engine)
}

/// Serve `engine` on loopback; its address.
fn serve_maker(
    rt: &tokio::runtime::Runtime,
    engine: Arc<Engine>,
    config: Config,
    clock: &Arc<ManualClock>,
) -> String {
    let app = Arc::new(App {
        engine,
        evm: None,
        gas: None,
        config,
        limiter: Mutex::new(RateLimiter::default()),
        clients: Arc::new(ltr_maker::store::MemClients::default()),
        clock: clock.clone(),
    });
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(serve(app, listener));
    url
}

fn world() -> World {
    let bin = support::bitcoind::binary().expect("set LTR_BITCOIND to a verified bitcoind");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let t0 = now();
    let clock = Arc::new(ManualClock::new(t0));

    // Bitcoin: a miner wallet with coins, the maker's wallet funded.
    let btc = Bitcoind::start(&bin, &dir.path().join("btc"));
    btc.set_time(t0);
    btc.call("createwallet", json!(["miner"]));
    btc.call("createwallet", json!(["maker"]));
    let miner_btc = btc
        .wallet_call("miner", "getnewaddress", json!([]))
        .as_str()
        .unwrap()
        .to_string();
    btc.mine_to(101, &miner_btc);
    let maker_addr = btc
        .wallet_call("maker", "getnewaddress", json!([]))
        .as_str()
        .unwrap()
        .to_string();
    btc.wallet_call("miner", "sendtoaddress", json!([maker_addr, "5.0"]));
    btc.mine_to(1, &miner_btc);

    // Lataris: the policy tree is active on regtest from genesis.
    let ltr = Daemon::start(&latarisd_bin(), &dir.path().join("ltr"), &[]);
    let miner_ltr = node_chain(&ltr, &MINER_SEED).address().unwrap();
    let taker_ltr = node_chain(&ltr, &TAKER_SEED);
    let maker_ltr = node_chain(&ltr, &MAKER_SEED);
    ltr.call(
        "generatetoaddress",
        json!([5, taker_ltr.address().unwrap()]),
    );
    ltr.call(
        "generatetoaddress",
        json!([5, maker_ltr.address().unwrap()]),
    );
    ltr.call("generatetoaddress", json!([101, miner_ltr]));

    // The maker kit, on loopback.
    let config = maker_config(dir.path());
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let records = Arc::new(RedbStore::open(&config.data_dir.join("swaps.redb")).unwrap());
    let maker = maker_engine(&config, &btc, maker_ltr, &clock, &records);
    let maker_pk = maker.maker_identity().unwrap();
    let url = serve_maker(&rt, maker.clone(), config, &clock);

    // Two Esplora shims for the taker (one lies about its tip when asked to).
    let (honest, _) = support::esplora_shim::spawn(&rt, btc.source(None));
    let (lagging, lie) = support::esplora_shim::spawn(&rt, btc.source(None));
    let shims = vec![honest, lagging];
    let taker = Arc::new(taker_engine(
        dir.path(),
        &shims,
        taker_ltr.clone(),
        clock.clone(),
        None,
    ));
    World {
        api: MakerClient::new(&url, UreqHttp::new(true)),
        rt,
        dir,
        btc,
        ltr,
        clock,
        taker,
        taker_ltr,
        maker,
        records,
        maker_pk,
        miner_btc,
        miner_ltr,
        shims,
        lie,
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

    /// The maker's service runs on until now.
    fn maker_runs(&self) {
        support::runs_until(&*self.records, self.maker.time());
    }

    fn accept(&self, direction: Direction, amount_c1: u64) -> [u8; 16] {
        self.maker_runs();
        let quote = self
            .api
            .quote(&QuoteRequest {
                direction,
                amount_c1,
            })
            .unwrap();
        self.taker
            .taker_accept(
                &self.api,
                &self.maker_pk,
                &quote,
                Some(self.api.url().to_string()),
            )
            .unwrap()
    }

    fn deposit(&self, id: &[u8; 16], sats: u64) {
        let addr = self.taker.deposit_address(id).unwrap();
        self.btc.wallet_call(
            "miner",
            "sendtoaddress",
            json!([addr, ltr_maker::funder::sats_to_btc(sats)]),
        );
        self.mine_btc(1);
    }

    fn taker_step(&self, id: &[u8; 16]) -> State {
        let state = self.taker.step(id).unwrap();
        let rec = self.taker.store().get(id).unwrap().unwrap();
        if !rec.attention.is_empty() {
            eprintln!("taker attention: {:?}", rec.attention);
        }
        state
    }

    fn maker_step(&self, id: &[u8; 16]) -> State {
        self.maker_runs();
        let state = self.maker.step(id).unwrap();
        let rec = self.maker.store().get(id).unwrap().unwrap();
        if !rec.attention.is_empty() {
            eprintln!("maker attention: {:?}", rec.attention);
        }
        state
    }

    fn terms(&self, id: &[u8; 16]) -> ltr_swap::terms::Terms {
        self.taker
            .store()
            .get(id)
            .unwrap()
            .unwrap()
            .terms()
            .unwrap()
    }

    /// Bitcoin's MTP past `t` (mocked time), the clock with it.
    fn btc_past(&self, t: u64) {
        let target = t + 3_600;
        self.btc.set_time(target);
        self.mine_btc(12);
        self.clock.set(target);
    }

    /// Lataris' MTP past `t`: restart the node with its clock ahead.
    fn ltr_past(&mut self, t: u64) {
        let offset = (t + 3_600).saturating_sub(now());
        self.ltr.stop();
        self.ltr
            .restart(&["--mocktime-offset", &offset.to_string()]);
        self.mine_ltr(12);
        self.clock.set(t + 3_600);
    }

    fn btc_balance(&self, script: &[u8]) -> u64 {
        self.btc
            .source(None)
            .script_utxos(script, 0)
            .unwrap()
            .iter()
            .map(|u| u.value)
            .sum()
    }
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn complete_sell_btc() {
    let w = world();
    let ltr_before = w.taker_ltr.balance().unwrap();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    assert_eq!(
        w.taker_step(&id),
        State::Accepted,
        "waiting for the deposit"
    );
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_step(&id), State::Locked, "BTC locked with the memo");
    w.mine_btc(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked LTR");
    w.mine_ltr(1);
    assert_eq!(
        w.taker_step(&id),
        State::Claiming,
        "the taker claims LTR, revealing x"
    );
    assert_eq!(
        w.maker_step(&id),
        State::Claiming,
        "the maker read x and claims BTC"
    );
    w.mine_ltr(1);
    w.mine_btc(1);
    assert_eq!(w.taker_step(&id), State::Done);
    assert_eq!(w.maker_step(&id), State::Done);
    let got = w.taker_ltr.balance().unwrap() - ltr_before;
    let t = w.terms(&id);
    assert!(
        got > t.amount_c2 - 100_000 && got <= t.amount_c2,
        "taker got {got} LTR units of {}",
        t.amount_c2
    );
    let maker_rec = w.maker.store().get(&id).unwrap().unwrap();
    let maker_got = w.btc_balance(&maker_rec.payout.btc_script);
    assert!(
        maker_got > SATS - 2_000 && maker_got < SATS,
        "maker got {maker_got} sats"
    );
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn complete_sell_ltr() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_step(&id), State::Locked, "LTR locked with the memo");
    w.mine_ltr(1);
    assert_eq!(
        w.maker_step(&id),
        State::Locked,
        "the maker locked BTC from its bitcoind wallet"
    );
    w.mine_btc(1);
    assert_eq!(
        w.taker_step(&id),
        State::Claiming,
        "the taker claims BTC, revealing x"
    );
    // The maker reads x from the mempool and claims LTR at once.
    assert_eq!(w.maker_step(&id), State::Claiming);
    w.mine_btc(1);
    w.mine_ltr(1);
    assert_eq!(w.taker_step(&id), State::Done);
    assert_eq!(w.maker_step(&id), State::Done);
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    let got = w.btc_balance(&rec.payout.btc_script);
    let t = w.terms(&id);
    assert!(
        got > t.amount_c2 - 2_000 && got < t.amount_c2,
        "taker got {got} sats of {}",
        t.amount_c2
    );
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn forced_refund_sell_btc_with_fee_bumps() {
    let mut w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_btc(1);
    // The maker is offline: it never locks. T1 passes on Bitcoin.
    let t = w.terms(&id);
    w.btc_past(t.t1);
    assert_eq!(w.taker_step(&id), State::Refunding);
    let first = w.taker.store().get(&id).unwrap().unwrap().refund.unwrap();
    // Blocks without the refund (a fee spike): RBF, accepted by bitcoind.
    for _ in 0..2 {
        w.btc.call("generateblock", json!([w.miner_btc, []]));
    }
    w.btc.wait_for_index();
    assert_eq!(w.taker_step(&id), State::Refunding);
    let second = w.taker.store().get(&id).unwrap().unwrap().refund.unwrap();
    assert_ne!(
        first.txid().unwrap(),
        second.txid().unwrap(),
        "replaced by fee"
    );
    let pool = w.btc.call("getrawmempool", json!([]));
    assert!(
        pool.as_array()
            .unwrap()
            .iter()
            .any(|x| x.as_str() == Some(&ltr_swap::btc::tx::txid_to_hex(&second.txid().unwrap())))
    );
    // Up to the cap, then a child pays for it.
    for _ in 0..12 {
        for _ in 0..2 {
            w.btc.call("generateblock", json!([w.miner_btc, []]));
        }
        w.btc.wait_for_index();
        w.taker_step(&id);
        if w.taker.store().get(&id).unwrap().unwrap().cpfp.is_some() {
            break;
        }
    }
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    let child = rec.cpfp.clone().expect("a CPFP child");
    let pool = w.btc.call("getrawmempool", json!([]));
    assert!(
        pool.as_array()
            .unwrap()
            .iter()
            .any(|x| x.as_str() == Some(&ltr_swap::btc::tx::txid_to_hex(&child.txid().unwrap()))),
        "bitcoind took the child"
    );
    w.mine_btc(1);
    assert_eq!(w.taker_step(&id), State::Refunded);
    assert!(
        w.btc_balance(&rec.payout.btc_script) > 100_000,
        "the deposit is back, less fees"
    );
    // The maker, back late, never locks. The taker did pay, so it looks on until that is settled for good.
    // On regtest one block is enough for that. (Nothing ends while its Lataris node shows old blocks only.)
    w.ltr_past(t.t1);
    assert_eq!(w.maker_step(&id), State::Watching);
    assert_eq!(w.maker_step(&id), State::Abandoned);
    let rec = w.maker.store().get(&id).unwrap().unwrap();
    assert!(rec.own_lock.is_none(), "nothing was ever locked");
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn forced_refund_sell_ltr() {
    let mut w = world();
    let before = w.taker_ltr.balance().unwrap();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_ltr(1);
    let t = w.terms(&id);
    w.ltr_past(t.t1);
    assert_eq!(w.taker_step(&id), State::Refunding);
    w.mine_ltr(1);
    assert_eq!(w.taker_step(&id), State::Refunded);
    let after = w.taker_ltr.balance().unwrap();
    assert!(
        before - after < 200_000,
        "only fees lost: {before} → {after}"
    );
}

/// A claim of the maker's LTR priced below what the node now relays (its relay floor raised after
/// the claim was priced, as in a fee spike) is held back; the watchdog replaces it at a higher fee
/// the node takes, it confirms, and the maker reads x from the replacement.
#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn stuck_ltr_claim_is_replaced_at_a_higher_fee() {
    use ltr_swap::lataris::bump::{BumpAction, LtrTxKind};
    let mut w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_btc(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked LTR");
    w.mine_ltr(1);
    // The taker's wallet prices at 2 units/vB; the node now relays nothing under 3.
    w.ltr.stop();
    w.ltr.restart(&["--minrelayfee=3"]);
    assert_eq!(w.taker_step(&id), State::Claiming);
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    let first = rec.claim.clone().unwrap().txid().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("not sent yet")),
        "the node refused the claim: {:?}",
        rec.attention
    );
    let pool = |w: &World| w.ltr.call("getrawmempool", json!([]));
    assert_eq!(pool(&w).as_array().unwrap().len(), 0, "nothing held");
    w.mine_ltr(2);
    assert_eq!(w.taker_step(&id), State::Claiming);
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    let bump = rec.ltr_fees.bumps.last().expect("a fee bump");
    assert_eq!(
        (bump.kind, bump.action),
        (LtrTxKind::Claim, BumpAction::Replaced)
    );
    assert_eq!(bump.replaces, Some(first));
    assert!(bump.fee >= 2 * bump.fee_before, "{bump:?}");
    assert_eq!(rec.claim.clone().unwrap().txid().unwrap(), bump.txid);
    // latarisd's RPC names txids in the bytes' own order (as `RpcNode` reads them).
    let held = hex::encode(bump.txid);
    assert!(
        pool(&w)
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t.as_str() == Some(held.as_str())),
        "latarisd took the replacement"
    );
    w.mine_ltr(1);
    assert_eq!(w.taker_step(&id), State::Done);
    assert_eq!(
        w.maker_step(&id),
        State::Claiming,
        "the maker read x from the replacement and claims BTC"
    );
    w.mine_btc(1);
    assert_eq!(w.maker_step(&id), State::Done);
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn source_disagreement_blocks_reveal() {
    use std::sync::atomic::Ordering;
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    // One Esplora 3 blocks behind: the taker does not even fund (I1 needs both tips).
    w.lie.store(3, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Accepted);
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("disagree")),
        "{:?}",
        rec.attention
    );
    w.lie.store(0, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_ltr(1);
    assert_eq!(w.maker_step(&id), State::Locked);
    // Enough blocks that the lagging source, too, shows the maker's lock confirmed.
    w.mine_btc(4);
    // The maker's lock is there, but the sources disagree again: nothing is revealed.
    w.lie.store(3, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Locked);
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    assert!(rec.claim.is_none());
    assert!(
        rec.attention.iter().any(|a| a.contains("disagree")),
        "{:?}",
        rec.attention
    );
    // They agree again: the claim goes out.
    w.lie.store(0, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Claiming);
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn maker_refuses_on_stale_tip_and_when_paused() {
    let w = world();
    w.clock.advance(1_200);
    let e = w
        .api
        .quote(&QuoteRequest {
            direction: Direction::SellLtrForBtc,
            amount_c1: LTR,
        })
        .unwrap_err();
    assert!(e.to_string().contains("stale"), "{e}");
    w.clock.advance(0);
    std::fs::write(w.dir.path().join("PAUSED"), b"").unwrap();
    let e = w
        .api
        .quote(&QuoteRequest {
            direction: Direction::SellLtrForBtc,
            amount_c1: LTR,
        })
        .unwrap_err();
    assert!(e.to_string().contains("paused"), "{e}");
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn wipe_and_restore_finishes() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_btc(1);
    assert_eq!(w.maker_step(&id), State::Locked);
    w.mine_ltr(1);
    // The device is wiped: the words and the chains are all there is.
    let store: Arc<dyn SwapStore> =
        Arc::new(FileStore::open(&w.dir.path().join("restored")).unwrap());
    let fresh = taker_engine(
        w.dir.path(),
        &w.shims,
        w.taker_ltr.clone(),
        w.clock.clone(),
        Some(store),
    );
    let report = fresh.restore(ltr_swap::engine::restore::GAP).unwrap();
    assert_eq!(report.restored.len(), 1, "{report:?}");
    let rid = report.restored[0];
    // The words do not hold the agreed amount: nothing is claimed until it is confirmed.
    assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
    let found = fresh.store().get(&rid).unwrap().unwrap().terms().unwrap();
    fresh.confirm_restored(&rid, found.amount_c2).unwrap();
    assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
    assert_eq!(w.maker_step(&id), State::Claiming);
    w.mine_ltr(1);
    w.mine_btc(1);
    assert_eq!(fresh.step(&rid).unwrap(), State::Done);
    assert_eq!(w.maker_step(&id), State::Done);
    let _ = (&w.rt, p2wpkh(&[2; 33]));
}

/// The kit locked BTC, and its records are put back as they were before that, after an hour, while its
/// `bitcoind` has lost the lock from its mempool: nothing shows it. The kit locks nothing a second time and does
/// not sign the taker's early way out, which would leave the taker with both coins. Mined after all, the lock
/// is claimed by the taker, and the taker's by the kit.
#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn an_older_copy_put_back_after_a_gap_locks_and_signs_nothing() {
    let mut w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_ltr(1);
    assert_eq!(w.taker_step(&id), State::Locked, "it sees its lock");
    let mut config = maker_config(w.dir.path());
    let newest = config.data_dir.join("swaps.redb");
    config.data_dir = w.dir.path().join("older");
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let older = config.data_dir.join("swaps.redb");
    std::fs::copy(newest, &older).unwrap();
    assert_eq!(w.maker_step(&id), State::Locked);
    let lock = w.maker.store().get(&id).unwrap().unwrap().own_lock.unwrap();
    let lock = lock.as_bitcoin().unwrap();
    w.btc.restart(&["-persistmempool=0", "-walletbroadcast=0"]);
    w.btc.call("loadwallet", json!(["maker"]));
    let node = w.btc.source(None);
    assert_eq!(node.tx(&lock.txid()).unwrap(), None, "lost");

    let gone = w.clock.now();
    w.btc_past(gone);
    w.ltr_past(gone);
    let records = Arc::new(RedbStore::open(&older).unwrap());
    let ltr = node_chain(&w.ltr, &MAKER_SEED);
    let kit = maker_engine(&config, &w.btc, ltr, &w.clock, &records);
    beat(kit.time(), &*records).unwrap();
    let url = serve_maker(&w.rt, kit.clone(), config, &w.clock);
    let api = MakerClient::new(&url, UreqHttp::new(true));
    let refused = |w: &World, why: &str| {
        assert_eq!(kit.step(&id).unwrap(), State::Watching);
        let e = w.taker.taker_abort(&id, &api).unwrap_err().to_string();
        assert!(e.contains(why) && e.contains("T1"), "{e}");
        let rec = kit.store().get(&id).unwrap().unwrap();
        assert!(rec.own_lock.is_none(), "no second lock");
        assert_eq!(w.btc.call("getrawmempool", json!([])), json!([]));
    };
    // The blocks may all be from before the service ran again; then there are later ones.
    refused(&w, "not known yet");
    let back = w.clock.now();
    w.btc_past(back);
    w.ltr_past(back);
    support::runs_until(&*records, kit.time());
    refused(&w, "it may have locked before");

    let raw = hex::encode(lock.serialize());
    w.btc.call("generateblock", json!([w.miner_btc, [raw]]));
    w.btc.wait_for_index();
    assert_eq!(w.taker_step(&id), State::Claiming, "x is shown");
    // The kit's next look.
    w.clock.advance(400);
    support::runs_until(&*records, kit.time());
    assert_eq!(kit.step(&id).unwrap(), State::Claiming);
    w.mine_btc(1);
    w.mine_ltr(1);
    assert_eq!(w.taker_step(&id), State::Done);
    let now = w.clock.now();
    w.ltr_past(now);
    support::runs_until(&*records, kit.time());
    assert_eq!(kit.step(&id).unwrap(), State::Done);
    let paid = &w.terms(&id).btc_script_pubkey;
    let all = node.script_history(paid, 0).unwrap();
    assert_eq!(all.len(), 2, "one lock, and its claim");
}

#[test]
#[ignore = "needs bitcoind and latarisd: scripts/swap-e2e.sh"]
fn htlc_rules_on_bitcoind() {
    use ltr_swap::btc::build::{HtlcSpend, claim, refund};
    use ltr_swap::btc::script::{HtlcParams, htlc, p2wsh};
    use ltr_swap::btc::tx::OutPoint;
    let w = world();
    let keys = SwapKeys::from_seed(&TAKER_SEED, NETS).unwrap();
    let (claimer, refunder) = (keys.htlc_key(900).unwrap(), keys.htlc_key(901).unwrap());
    let x = [7u8; 32];
    let tip_mtp = w.btc.source(None).tip().unwrap().mtp;
    let params = HtlcParams {
        hash_lock: ltr_swap::tags::hash_lock_of(&x),
        claim_pk: *claimer.public(),
        refund_pk: *refunder.public(),
        lock_time: u32::try_from(tip_mtp + 7_200).unwrap(),
    };
    let script = p2wsh(&htlc(&params));
    let addr = ltr_swap::btc::address::from_script(&script, BtcNetwork::Regtest).unwrap();
    let txid = w
        .btc
        .wallet_call("miner", "sendtoaddress", json!([addr, "0.001"]));
    w.mine_btc(1);
    let txid = ltr_swap::btc::tx::txid_from_hex(txid.as_str().unwrap()).unwrap();
    let funding = w.btc.source(None).tx(&txid).unwrap().unwrap();
    let vout = funding
        .outputs
        .iter()
        .position(|o| o.script_pubkey == script)
        .unwrap();
    let spend = HtlcSpend {
        outpoint: OutPoint {
            txid,
            vout: u32::try_from(vout).unwrap(),
        },
        value: 100_000,
        params,
    };
    let dest = p2wpkh(claimer.public());
    let send = |tx: &ltr_swap::btc::tx::Tx| w.btc.source(None).broadcast(tx);
    // An early refund is not final.
    let early = refund(&spend, &refunder, &dest, 1_000).unwrap();
    assert!(send(&early).unwrap_err().to_string().contains("non-final"));
    // A 31-byte "preimage" fails OP_SIZE 32 OP_EQUALVERIFY.
    let mut short = claim(&spend, &claimer, &x, &dest, 1_000).unwrap();
    let mut items: Vec<Vec<u8>> = short.inputs[0].witness.iter().map(<[u8]>::to_vec).collect();
    items[1].pop();
    short.inputs[0].witness = items.into();
    assert!(send(&short).is_err());
    // A high-S signature is refused (BIP146 LOW_S, standardness).
    let mut high = claim(&spend, &claimer, &x, &dest, 1_000).unwrap();
    let mut items: Vec<Vec<u8>> = high.inputs[0].witness.iter().map(<[u8]>::to_vec).collect();
    items[0] = high_s(&items[0]);
    high.inputs[0].witness = items.into();
    assert!(
        send(&high)
            .unwrap_err()
            .to_string()
            .to_lowercase()
            .contains("s value")
    );
    // The real claim is taken.
    let good = claim(&spend, &claimer, &x, &dest, 1_000).unwrap();
    assert_eq!(send(&good).unwrap(), good.txid());
}

/// The same signature with S replaced by n − S.
fn high_s(sig: &[u8]) -> Vec<u8> {
    use k256::ecdsa::Signature;
    use k256::elliptic_curve::PrimeField;
    let (ht, der) = sig.split_last().unwrap();
    let s = Signature::from_der(der).unwrap();
    let (r, low) = s.split_scalars();
    let high = -*low.as_ref();
    let hs = Signature::from_scalars(r.as_ref().to_repr(), high.to_repr()).unwrap();
    let mut out = hs.to_der().to_bytes().into_vec();
    out.push(*ht);
    out
}
