//! The maker's HTTP API over a real loopback socket, with the in-memory chains: quotes, the kill
//! switch, a stale tip, limits.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs
)]

use std::sync::{Arc, Mutex};

use ltr_maker::config::{Config, EXAMPLE, EXAMPLE_EVM};
use ltr_maker::gas::Gas;
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{App, serve};
use ltr_primitives::Network;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::sim::SimBitcoin;
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::client::MakerClient;
use ltr_swap::clock::ManualClock;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::eth::engine::EvmEngine;
use ltr_swap::eth::engine::gas::MemGasBook;
use ltr_swap::http::UreqHttp;
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::SpecTreeRules;
use ltr_swap::lataris::sim::SimLataris;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::protocol::{MakerApi, QuoteRequest};
use ltr_swap::rounds::NeverStill;
use ltr_swap::store::FileStore;
use ltr_swap::terms::{Direction, Quote};

mod ethereum;

const T0: u64 = 1_800_000_000;

struct Kit {
    _rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    api: MakerClient,
    url: String,
    evm: Option<(Arc<EvmEngine>, Gas)>,
}

fn kit(per_ip: u32) -> Kit {
    kit_with(per_ip, |_| {})
}

fn kit_with(per_ip: u32, change: impl FnOnce(&mut Config)) -> Kit {
    kit_on(per_ip, &[], change)
}

/// The kit, trading Ethereum pairs through `eth` if there are any.
fn kit_on(per_ip: u32, eth: &[Arc<ethereum::Chain>], change: impl FnOnce(&mut Config)) -> Kit {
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
    let mut config = Config::from_toml(&format!("{EXAMPLE}{EXAMPLE_EVM}")).unwrap();
    config.kill_switch = dir.path().join("PAUSED");
    config.behind_proxy = false;
    config.risk.per_ip_per_min = per_ip;
    change(&mut config);
    let kill = config.kill_switch.clone();
    let sources: Vec<Arc<dyn BitcoinSource>> =
        vec![Arc::new(btc.source("a")), Arc::new(btc.source("b"))];
    let engine = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&[5; 64], nets).unwrap(),
        store: Arc::new(FileStore::open(&dir.path().join("records")).unwrap()),
        btc: Arc::new(BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap()),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock: clock.clone(),
    })
    .unwrap()
    .with_rounds(NeverStill::new(
        clock.clone(),
        Arc::new(ltr.wallet("maker")),
    ))
    .with_pause(Arc::new(move || kill.exists()));
    let evm = (!eth.is_empty())
        .then(|| ethereum::engine(eth, &ltr, &clock, Arc::new(config.evm_paused())));
    let gas = evm.as_ref().map(|_| Gas {
        plan: config.ethereum.as_ref().unwrap().gas_plan(),
        book: Arc::new(MemGasBook::default()),
        reserve: config.evm_risk.eth_gas_reserve,
    });
    let app = Arc::new(App {
        engine: Arc::new(engine),
        evm: evm.clone(),
        gas: gas.clone(),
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
    Kit {
        _rt: rt,
        dir,
        clock,
        api: MakerClient::new(&url, UreqHttp::new(true)),
        url,
        evm: evm.zip(gas),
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

/// The limits cannot count a stored swap that cannot be read: nothing new is quoted then. The taker is told so, but not
/// of which swap.
#[test]
fn a_record_that_cannot_be_read_stops_new_swaps() {
    let k = kit(100);
    ask(&k, 1_000_000_000).unwrap();
    let dir = k.dir.path().join("records").join("swaps");
    let file = dir.join(format!("{}.json", "03".repeat(16)));
    std::fs::write(&file, "{}").unwrap();
    let said = ask(&k, 1_000_000_000).unwrap_err().to_string();
    assert!(said.contains("makes no new swap now"), "{said}");
    assert!(!said.contains("0303"), "{said}");
    std::fs::rename(&file, dir.join("aside")).unwrap();
    ask(&k, 1_000_000_000).unwrap();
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

/// Review E, L4: Ethereum-pair quotes cost the maker's own endpoints a handful of reads each, so
/// they have a limit of their own across all clients, besides the per-client one.
#[test]
fn ethereum_quotes_have_a_limit_across_clients() {
    use ltr_swap::eth::protocol::{EvmMakerApi, EvmMakerClient, EvmQuoteRequest};
    use ltr_swap::eth::terms::{EvmDirection, EvmPair};
    let k = kit_with(1_000, |c| c.evm_risk.quotes_per_min = 2);
    let evm = EvmMakerClient::new(&k.url, UreqHttp::new(true));
    let req = EvmQuoteRequest {
        pair: EvmPair {
            asset: ltr_swap::eth::Asset::Eth,
            direction: EvmDirection::SellLtr,
        },
        amount_c1: 100_000_000,
    };
    for _ in 0..2 {
        let e = evm.quote(&req).unwrap_err().to_string();
        assert!(!e.contains("too many"), "{e}");
    }
    let e = evm.quote(&req).unwrap_err().to_string();
    assert!(e.contains("too many"), "{e}");
}

/// An Ethereum-pair quote request through the proxy as `client` (the address Caddy appends to
/// `X-Forwarded-For`): the HTTP status and body.
fn evm_quote_as(url: &str, client: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let body = r#"{"pair":{"asset":"eth","direction":"sell_ltr"},"amount_c1":"100000000"}"#;
    let mut s = std::net::TcpStream::connect(url.trim_start_matches("http://")).unwrap();
    write!(
        s,
        "POST /v1/evm/quote HTTP/1.1\r\nHost: maker\r\nContent-Type: application/json\r\n\
         X-Forwarded-For: {client}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out[9..12].parse().unwrap();
    (status, out)
}

/// Review F, L5: one client cannot use up the limit of Ethereum-pair quotes across clients. Each
/// client (an IPv4 address, or an IPv6 /64) has a limit of its own, counted first: a quote it is
/// refused does not count against everyone's.
#[test]
fn one_client_cannot_use_up_the_ethereum_quotes_of_all() {
    let k = kit_with(1_000, |c| {
        c.behind_proxy = true;
        c.evm_risk.quotes_per_min = 4;
        c.evm_risk.quotes_per_client_per_min = 2;
    });
    // The maker trades no Ethereum pair here, so an admitted quote is refused for that (409),
    // not as one too many (429).
    let admitted = |who: &str| {
        let (status, body) = evm_quote_as(&k.url, who);
        assert_eq!(status, 409, "{who}: {body}");
        assert!(body.contains("no Ethereum pairs"), "{body}");
    };
    let (a, a2, b, c) = (
        "2001:db8:1:2::5",
        "2001:db8:1:2::6",
        "2001:db8:1:3::5",
        "192.0.2.7",
    );
    admitted(a);
    admitted(a);
    for who in [a, a, a, a2] {
        let (status, body) = evm_quote_as(&k.url, who);
        assert_eq!(status, 429, "{who}: {body}");
        assert!(body.contains("too many"), "{body}");
    }
    // a's refusals took nothing from the others: two quotes are left across all clients.
    admitted(b);
    admitted(c);
    let (status, body) = evm_quote_as(&k.url, c);
    assert_eq!(status, 429, "{body}");
    // The next minute, each client starts again.
    k.clock.advance(60);
    admitted(a);
}

/// An acceptance of `quote` through the proxy as `client`: the HTTP status and body.
fn accept_as(url: &str, client: &str, quote: &ltr_swap::terms::Signed, n: u32) -> (u16, String) {
    use std::io::{Read, Write};
    let keys = SwapKeys::from_seed(
        &[9; 64],
        SwapNetworks {
            lataris: Network::Regtest,
            bitcoin: BtcNetwork::Regtest,
        },
    )
    .unwrap();
    let req = ltr_swap::protocol::AcceptRequest {
        quote: quote.clone(),
        hash_lock: hex::encode(keys.hash_lock(n).unwrap()),
        taker_ltr_pk: hex::encode(keys.lataris_key(n).unwrap().public_key().as_bytes()),
        taker_btc_pk: hex::encode(keys.htlc_key(n).unwrap().public()),
    };
    let body = serde_json::to_string(&req).unwrap();
    let mut s = std::net::TcpStream::connect(url.trim_start_matches("http://")).unwrap();
    write!(
        s,
        "POST /v1/accept HTTP/1.1\r\nHost: maker\r\nContent-Type: application/json\r\n\
         X-Forwarded-For: {client}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out[9..12].parse().unwrap();
    (status, out)
}

/// A request whose body never arrives is given up, and its connection closed.
#[test]
fn a_request_body_that_never_arrives_is_given_up() {
    use std::io::{Read, Write};
    let k = kit(100);
    let mut s = std::net::TcpStream::connect(k.url.trim_start_matches("http://")).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(20)))
        .unwrap();
    write!(
        s,
        "POST /v1/quote HTTP/1.1\r\nHost: maker\r\nContent-Type: application/json\r\n\
         Content-Length: 50\r\n\r\n{{"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out)
        .expect("answered and closed within 20 s");
    assert!(out.starts_with("HTTP/1.1 408"), "{out}");
}

/// S-3: an order nobody pays holds the maker's reservation; one network address may hold one at a
/// time, so its unpaid orders never block another customer.
#[test]
fn one_client_holds_one_unpaid_order_at_a_time() {
    let k = kit_with(1_000, |c| {
        c.behind_proxy = true;
        c.risk.max_reserved = 5;
    });
    let (a, a_other_host, b) = ("2001:db8:1:2::5", "2001:db8:1:2::77", "192.0.2.7");
    let (status, body) = accept_as(&k.url, a, &ask(&k, 1_000_000_000).unwrap(), 0);
    assert_eq!(status, 200, "{body}");
    for (n, who) in [(1, a), (2, a), (3, a_other_host)] {
        let (status, body) = accept_as(&k.url, who, &ask(&k, 1_000_000_000).unwrap(), n);
        assert_eq!(status, 409, "{who}: {body}");
        assert!(body.contains("not yet paid"), "{body}");
    }
    let (status, body) = accept_as(&k.url, b, &ask(&k, 1_000_000_000).unwrap(), 4);
    assert_eq!(status, 200, "another customer: {body}");
}

/// Acceptances that arrive together: one quote is accepted once, and one client gets one order.
#[test]
fn acceptances_that_arrive_together_keep_every_limit() {
    let k = kit_with(1_000, |c| {
        c.behind_proxy = true;
        c.risk.max_reserved = 5;
    });
    let together = |jobs: Vec<(String, ltr_swap::terms::Signed, u32)>| -> Vec<(u16, String)> {
        let gate = Arc::new(std::sync::Barrier::new(jobs.len()));
        let all: Vec<_> = jobs
            .into_iter()
            .map(|(who, quote, n)| {
                let (gate, url) = (Arc::clone(&gate), k.url.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    accept_as(&url, &who, &quote, n)
                })
            })
            .collect();
        all.into_iter().map(|h| h.join().unwrap()).collect()
    };
    let ok = |r: &[(u16, String)]| r.iter().filter(|(s, _)| *s == 200).count();
    // Twelve clients, one quote.
    let quote = ask(&k, 1_000_000_000).unwrap();
    let r = together(
        (0..12)
            .map(|i| (format!("192.0.2.{i}"), quote.clone(), i))
            .collect(),
    );
    assert_eq!(ok(&r), 1, "{r:?}");
    // One more client, twelve quotes: one order.
    let r = together(
        (20..32)
            .map(|i| {
                (
                    "198.51.100.9".to_owned(),
                    ask(&k, 1_000_000_000).unwrap(),
                    i,
                )
            })
            .collect(),
    );
    assert_eq!(ok(&r), 1, "{r:?}");
    // Twelve clients, twelve quotes: never more than the book holds.
    let r = together(
        (40..52)
            .map(|i| (format!("203.0.113.{i}"), ask(&k, 1_000_000_000).unwrap(), i))
            .collect(),
    );
    println!("orders of 12 clients at once, 2 held: {} more", ok(&r));
    assert!(ok(&r) <= 3, "{r:?}");
}

/// With two addresses of one Ethereum server the kit runs, for the swaps that are open, and its Ethereum
/// pairs are paused.
#[test]
fn two_addresses_of_one_ethereum_server_are_quoted_nothing() {
    use ltr_swap::eth::protocol::{EvmMakerApi, EvmMakerClient, EvmQuoteRequest};
    use ltr_swap::eth::terms::{EvmDirection, EvmPair};
    for twice in [false, true] {
        let chains = [ethereum::Chain::new("a"), ethereum::Chain::new("b")];
        let k = kit_on(1_000, &chains, |c| {
            let rpc = &mut c.ethereum.as_mut().unwrap().rpc;
            *rpc = vec!["https://a.example/key1".into(), "https://b.example".into()];
            if twice {
                rpc[1] = "https://A.example:443/key2".into();
            }
        });
        let (evm, _) = k.evm.clone().unwrap();
        for c in &chains {
            c.set(evm.maker_address().unwrap(), 1_000_000_000_000_000_000);
            for line in evm.gas_lines().unwrap() {
                c.set(line.address, 1_000_000_000_000_000_000);
            }
        }
        let api = EvmMakerClient::new(&k.url, UreqHttp::new(true));
        assert_eq!(api.info().unwrap().paused, twice);
        let pair = EvmPair {
            asset: ltr_swap::eth::Asset::Eth,
            direction: EvmDirection::SellLtr,
        };
        let amount_c1 = 100_000_000;
        let quote = api.quote(&EvmQuoteRequest { pair, amount_c1 });
        assert_eq!(quote.is_err(), twice, "{quote:?}");
        if let Err(e) = quote {
            assert!(!e.to_string().contains("example"), "{e}");
        }
    }
}

/// No Ethereum pair is quoted before two operators' addresses hold the gas of a claim or refund, as both
/// operators see it; the kit sends it there from the inventory address, one transfer to each at a time, and
/// keeps what is promised to swaps and the reserve.
#[test]
fn ethereum_pairs_are_quoted_once_the_gas_of_claims_is_there() {
    use ltr_swap::eth::protocol::{EvmMakerApi, EvmMakerClient, EvmQuoteRequest};
    use ltr_swap::eth::terms::{EvmDirection, EvmPair};
    let milli = 1_000_000_000_000_000u128;
    let chains = [ethereum::Chain::new("a"), ethereum::Chain::new("b")];
    let k = kit_on(1_000, &chains, |c| {
        c.evm_risk.quotes_per_client_per_min = 100;
        c.evm_risk.eth_gas_reserve = 50 * milli;
    });
    let (evm, gas) = k.evm.clone().unwrap();
    let api = EvmMakerClient::new(&k.url, UreqHttp::new(true));
    let quote = || {
        api.quote(&EvmQuoteRequest {
            pair: EvmPair {
                asset: ltr_swap::eth::Asset::Eth,
                direction: EvmDirection::SellLtr,
            },
            amount_c1: 100_000_000,
        })
        .map_err(|e| e.to_string())
    };
    let inventory = evm.maker_address().unwrap();
    let set = |address, wei| {
        for c in &chains {
            c.set(address, wei);
        }
    };
    set(inventory, 50 * milli);
    assert!(quote().unwrap_err().contains("gas"));
    gas.step(&evm).unwrap();
    assert_eq!(gas.book.top_ups().unwrap(), [], "the reserve stays");
    set(inventory, 1_000 * milli);
    for _ in 0..3 {
        gas.step(&evm).unwrap();
    }
    let sent = gas.book.top_ups().unwrap();
    assert_eq!(sent.len(), 2, "one to each at a time");
    for t in &sent {
        assert_eq!(t.wei, 36 * milli);
        assert!(chains.iter().all(|c| c.sent().contains(&t.tx.raw)));
        assert!(quote().unwrap_err().contains("gas"));
        // One operator alone says that it arrived.
        chains[1].set(t.address, t.wei);
        assert!(quote().unwrap_err().contains("gas"));
        chains[0].set(t.address, t.wei);
    }
    for t in &sent {
        for c in &chains {
            c.used(t.tx.from, t.tx.nonce);
        }
    }
    quote().unwrap();
    gas.step(&evm).unwrap();
    assert_eq!(gas.book.top_ups().unwrap().len(), 2);
}
