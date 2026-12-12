//! The maker's HTTP API over a real loopback socket, with the in-memory chains: quotes, the kill
//! switch, a stale tip, limits.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs
)]

use std::sync::{Arc, Mutex};

use ltr_maker::config::{Config, EXAMPLE};
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{App, serve};
use ltr_primitives::Network;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::sim::SimBitcoin;
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::client::MakerClient;
use ltr_swap::clock::ManualClock;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::http::UreqHttp;
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::SpecTreeRules;
use ltr_swap::lataris::sim::SimLataris;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::protocol::{MakerApi, QuoteRequest};
use ltr_swap::store::MemStore;
use ltr_swap::terms::{Direction, Quote};

const T0: u64 = 1_800_000_000;

struct Kit {
    _rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    api: MakerClient,
    url: String,
}

fn kit(per_ip: u32) -> Kit {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let nets = SwapNetworks {
        lataris: Network::Regtest,
        bitcoin: BtcNetwork::Regtest,
    };
    let btc = SimBitcoin::new(T0 - 7_200).unwrap();
    btc.mine(12).unwrap();
    let ltr = SimLataris::new(
        *ltr_wallet::genesis_hash(Network::Regtest).as_bytes(),
        T0 - 360,
        30,
    );
    ltr.mine(12).unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 60));
    let mut config = Config::from_toml(EXAMPLE).unwrap();
    config.kill_switch = dir.path().join("PAUSED");
    config.behind_proxy = false;
    config.risk.per_ip_per_min = per_ip;
    let kill = config.kill_switch.clone();
    let sources: Vec<Arc<dyn BitcoinSource>> =
        vec![Arc::new(btc.source("a")), Arc::new(btc.source("b"))];
    let engine = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&[5; 64], nets).unwrap(),
        store: Arc::new(MemStore::default()),
        btc: Arc::new(BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap()),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock: clock.clone(),
    })
    .unwrap()
    .with_pause(Arc::new(move || kill.exists()));
    let app = Arc::new(App {
        engine: Arc::new(engine),
        evm: None,
        config,
        limiter: Mutex::new(RateLimiter::default()),
        clock: clock.clone(),
    });
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(serve(app, listener));
    Kit {
        _rt: rt,
        dir,
        clock,
        api: MakerClient::new(&url, UreqHttp::new(true)),
        url,
    }
}

fn ask(k: &Kit, amount_c1: u64) -> ltr_swap::Result<ltr_swap::terms::Signed> {
    k.api.quote(&QuoteRequest {
        direction: Direction::SellLtrForBtc,
        amount_c1,
    })
}

#[test]
fn info_and_a_priced_quote() {
    let k = kit(100);
    let info = k.api.info().unwrap();
    assert_eq!(info.pairs.len(), 2);
    assert!(!info.paused);
    // 10 LTR at 1,000 sats per LTR with the 0.5 % tier: 9,950 sats.
    let q = Quote::decode(&ask(&k, 1_000_000_000).unwrap().bytes).unwrap();
    assert_eq!(q.amount_c2, 9_950);
    assert_eq!(q.expires, T0 + 60 + 60);
    assert!(
        ask(&k, 1).unwrap_err().to_string().contains("outside"),
        "below the minimum"
    );
}

#[test]
fn quote_refused_when_paused() {
    let k = kit(100);
    std::fs::write(k.dir.path().join("PAUSED"), b"").unwrap();
    assert!(
        ask(&k, 1_000_000_000)
            .unwrap_err()
            .to_string()
            .contains("paused")
    );
    assert!(k.api.info().unwrap().paused);
    std::fs::remove_file(k.dir.path().join("PAUSED")).unwrap();
    assert!(ask(&k, 1_000_000_000).is_ok());
}

#[test]
fn quote_refused_when_stale() {
    let k = kit(100);
    k.clock.advance(3_600);
    assert!(
        ask(&k, 1_000_000_000)
            .unwrap_err()
            .to_string()
            .contains("stale")
    );
}

#[test]
fn per_ip_limit() {
    let k = kit(2);
    assert!(ask(&k, 1_000_000_000).is_ok());
    assert!(ask(&k, 1_000_000_000).is_ok());
    assert!(
        ask(&k, 1_000_000_000)
            .unwrap_err()
            .to_string()
            .contains("too many")
    );
}

#[test]
fn every_route_is_rate_limited() {
    let k = kit(2);
    assert!(k.api.info().is_ok());
    assert!(k.api.info().is_ok());
    assert!(
        k.api.info().unwrap_err().to_string().contains("too many"),
        "info"
    );
    let k = kit(2);
    for _ in 0..2 {
        let _ = k.api.status(&[0; 16]);
    }
    assert!(
        k.api
            .status(&[0; 16])
            .unwrap_err()
            .to_string()
            .contains("too many"),
        "status"
    );
}

#[test]
fn the_ethereum_routes_are_rate_limited_too() {
    use ltr_swap::eth::protocol::{EvmMakerApi, EvmMakerClient};
    let k = kit(2);
    let evm = EvmMakerClient::new(&k.url, UreqHttp::new(true));
    for _ in 0..2 {
        let e = evm.info().unwrap_err().to_string();
        assert!(!e.contains("too many"), "{e}");
    }
    assert!(
        evm.info().unwrap_err().to_string().contains("too many"),
        "/v1/evm/info"
    );
    let k = kit(2);
    let evm = EvmMakerClient::new(&k.url, UreqHttp::new(true));
    for _ in 0..2 {
        let _ = evm.status(&[0; 16]);
    }
    assert!(
        evm.status(&[0; 16])
            .unwrap_err()
            .to_string()
            .contains("too many"),
        "/v1/evm/swap"
    );
}
