//! End to end on local chains: anvil (Foundry's pinned release, outside the repository) with the
//! `SwapLock` contract and a test token standing in for USDC, and a real `latarisd` regtest. The
//! maker kit serves `/v1/evm/…` on loopback with its own node; the taker reads Ethereum through
//! two operators, one of them a proxy that can lie.
//!
//! Run with `scripts/swap-e2e-eth.sh` (it builds `latarisd` and the contracts and runs these
//! `#[ignore]` tests).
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
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ltr_functional_tests::Daemon;
use ltr_maker::config::{Config, EXAMPLE, EXAMPLE_EVM};
use ltr_maker::gas::Gas;
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{App, serve};
use ltr_maker::store::RedbStore;
use ltr_primitives::Network;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::sim::SimBitcoin;
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::clock::ManualClock;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::eth::contract::{LockParams, lock_data, lock_id, memo_hash};
use ltr_swap::eth::engine::gas::MemGasBook;
use ltr_swap::eth::engine::{EvmEngine, EvmEngineParts};
use ltr_swap::eth::keys::EthKeys;
use ltr_swap::eth::protocol::{EvmMakerApi, EvmMakerClient, EvmQuoteRequest};
use ltr_swap::eth::quorum::EthQuorum;
use ltr_swap::eth::rpc::{EthRpc, EthSource};
use ltr_swap::eth::store::EvmFileStore;
use ltr_swap::eth::terms::{EvmDirection, EvmPair, EvmTerms};
use ltr_swap::eth::{Address, Asset, Deployment, EvmNetwork};
use ltr_swap::http::{JsonRpc, RpcAuth, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::NodeTreeRules;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::record::State;
use ltr_swap::store::FileStore;
use serde_json::json;
use support::anvil::{Anvil, DEPLOYER_KEY, OTHER_KEY, key};
use support::rpc_proxy::{HIDE_LOGS, HONEST, LAG_TIP};

const NETS: SwapNetworks = SwapNetworks {
    lataris: Network::Regtest,
    bitcoin: BtcNetwork::Regtest,
};
const LTR: u128 = 1_000_000_000;
const WEI: u128 = 10_000_000_000_000_000;
const USDC: u128 = 5_000_000;

const TAKER_SEED: [u8; 64] = [41; 64];
const MAKER_SEED: [u8; 64] = [42; 64];
const MINER_SEED: [u8; 64] = [43; 64];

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

fn node_chain(ltr: &Daemon, seed: &[u8; 64]) -> Arc<NodeLataris> {
    let cookie = ltr.datadir().join("regtest").join(".cookie");
    let rpc = JsonRpc::with_auth(
        "latarisd",
        &format!("http://127.0.0.1:{}/", ltr.rpc_port()),
        RpcAuth::Cookie(cookie),
        UreqHttp::new(true),
    );
    let wallet = ltr_wallet::derive::derive_key(
        seed,
        &ltr_wallet::KeyPath::new(Network::Regtest, ltr_wallet::KeyChain::Receive, 0),
    );
    Arc::new(NodeLataris::new(rpc, Network::Regtest, wallet, 2))
}

struct World {
    rt: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    eth: Anvil,
    usdc: Address,
    deployment: Deployment,
    ltr: Daemon,
    clock: Arc<ManualClock>,
    taker: Arc<EvmEngine>,
    taker_ltr: Arc<NodeLataris>,
    maker: Arc<EvmEngine>,
    /// The maker's records, which also note that its service runs.
    records: Arc<RedbStore>,
    maker_ltr: Arc<NodeLataris>,
    api: EvmMakerClient,
    miner_ltr: String,
    proxy: String,
    lie: Arc<std::sync::atomic::AtomicU8>,
    kill: PathBuf,
}

fn taker_engine(
    dir: &Path,
    w_eth: &Anvil,
    proxy: &str,
    deployment: &Deployment,
    ltr: Arc<NodeLataris>,
    clock: Arc<ManualClock>,
) -> EvmEngine {
    let http = UreqHttp::new(true);
    let sources: Vec<Arc<dyn EthSource>> = vec![
        Arc::new(EthRpc::new("anvil", &w_eth.url, http.clone())),
        Arc::new(EthRpc::new("proxy", proxy, http)),
    ];
    EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::from_seed(&TAKER_SEED, NETS).unwrap(),
        eth_keys: EthKeys::from_seed(&TAKER_SEED).unwrap(),
        counter: Arc::new(FileStore::open(dir).unwrap()),
        store: Arc::new(EvmFileStore::open(dir).unwrap()),
        eth: Arc::new(EthQuorum::new(sources, deployment.clone()).unwrap()),
        ltr,
        rules: Arc::new(NodeTreeRules),
        clock,
    })
    .unwrap()
}

fn world() -> World {
    let anvil_bin = support::anvil::binary().expect("set LTR_ANVIL to the verified anvil");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(now()));

    // Ethereum: the contract and the test USDC; the maker's inventory funded.
    let eth = Anvil::start(&anvil_bin);
    let (contract, usdc) = eth.deploy_swaplock();
    let deployment = Deployment {
        network: EvmNetwork::Anvil,
        contract,
        code_hash: eth.code_hash(&contract),
        tokens: vec![(Asset::Usdc, usdc)],
    };
    let maker_eth = EthKeys::from_seed(&MAKER_SEED)
        .unwrap()
        .key(0)
        .unwrap()
        .address();
    eth.set_balance(&maker_eth, 100_000_000_000_000_000_000);
    eth.mint(&usdc, &maker_eth, 1_000_000_000);
    // Its claims and refunds go out from the address of its one operator.
    let operator = EthRpc::new("anvil", &eth.url, UreqHttp::new(true));
    let gas_at = EthKeys::from_seed(&MAKER_SEED)
        .unwrap()
        .operator_key(operator.operator())
        .unwrap()
        .address();
    eth.set_balance(&gas_at, 1_000_000_000_000_000_000);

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

    // The maker kit on loopback: its own anvil node; the Bitcoin side is unused (in memory).
    let kill = dir.path().join("PAUSED");
    let mut config = Config::from_toml(&format!("{EXAMPLE}{EXAMPLE_EVM}")).unwrap();
    config.kill_switch.clone_from(&kill);
    config.data_dir = dir.path().join("maker");
    config.behind_proxy = false;
    config.risk.per_ip_per_min = 1_000;
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let store = Arc::new(RedbStore::open(&config.data_dir.join("swaps.redb")).unwrap());
    let btc = SimBitcoin::new(now() - 7_200).unwrap();
    btc.mine(12).unwrap();
    let btc_engine = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&MAKER_SEED, NETS).unwrap(),
        store: store.clone(),
        btc: Arc::new(BtcQuorum::own_node(
            Arc::new(btc.source("btc")) as Arc<dyn BitcoinSource>,
            BtcNetwork::Regtest,
        )),
        ltr: maker_ltr.clone(),
        rules: Arc::new(NodeTreeRules),
        clock: clock.clone(),
    })
    .unwrap()
    .with_rounds(store.clone());
    let k = kill.clone();
    let maker = EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::from_seed(&MAKER_SEED, NETS).unwrap(),
        eth_keys: EthKeys::from_seed(&MAKER_SEED).unwrap(),
        counter: store.clone(),
        store: store.clone(),
        eth: Arc::new(EthQuorum::own_node(
            Arc::new(EthRpc::new("anvil", &eth.url, UreqHttp::new(true))),
            deployment.clone(),
        )),
        ltr: maker_ltr.clone(),
        rules: Arc::new(NodeTreeRules),
        clock: clock.clone(),
    })
    .unwrap()
    .with_pause(Arc::new(move || k.exists()))
    .with_rounds(store.clone());
    let maker = Arc::new(maker);
    let app = Arc::new(App {
        engine: Arc::new(btc_engine),
        evm: Some(maker.clone()),
        gas: Some(Gas {
            plan: config.ethereum.as_ref().unwrap().gas_plan(),
            book: Arc::new(MemGasBook::default()),
            reserve: config.evm_risk.eth_gas_reserve,
        }),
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

    let (proxy, lie) = support::rpc_proxy::spawn(&rt, &eth.url);
    let taker = Arc::new(taker_engine(
        &dir.path().join("taker"),
        &eth,
        &proxy,
        &deployment,
        taker_ltr.clone(),
        clock.clone(),
    ));
    World {
        api: EvmMakerClient::new(&url, UreqHttp::new(true)),
        rt,
        dir,
        eth,
        usdc,
        deployment,
        ltr,
        clock,
        taker,
        taker_ltr,
        maker,
        records: store,
        maker_ltr,
        miner_ltr,
        proxy,
        lie,
        kill,
    }
}

impl World {
    fn mine_ltr(&self, n: u32) {
        self.ltr
            .call("generatetoaddress", json!([n, self.miner_ltr]));
    }

    /// The maker's service runs on until now.
    fn maker_runs(&self) {
        support::runs_until(&*self.records, self.maker.time());
    }

    fn accept(&self, asset: Asset, direction: EvmDirection, amount_c1: u128) -> [u8; 16] {
        self.maker_runs();
        let pair = EvmPair { asset, direction };
        let quote = self
            .api
            .quote(&EvmQuoteRequest { pair, amount_c1 })
            .unwrap();
        self.taker
            .taker_accept(
                &self.api,
                &self.maker.maker_identity().unwrap(),
                &quote,
                Some(self.api.url().to_string()),
            )
            .unwrap()
    }

    /// Put what the taker's swap address needs there (ETH from the bank, test USDC minted).
    fn fund_taker(&self, id: &[u8; 16]) {
        let need = self.taker.gas_needed(id).unwrap();
        self.eth.set_balance(&need.address, need.eth_needed);
        if let Some((_, want)) = need.token {
            self.eth.mint(&self.usdc, &need.address, want);
        }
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

    fn terms(&self, id: &[u8; 16]) -> EvmTerms {
        self.taker
            .store()
            .get(id)
            .unwrap()
            .unwrap()
            .terms()
            .unwrap()
    }

    /// Ethereum's clock past `t`, the wall clock with it.
    fn eth_past(&self, t: u64) {
        let (_, ts) = self.eth.tip();
        self.eth.advance((t + 600).saturating_sub(ts));
        self.eth.mine(2);
        self.clock.set(self.eth.tip().1 + 5);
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

    fn token_balance(&self, who: &Address) -> u128 {
        self.eth.call_u128(
            &self.usdc,
            &ltr_swap::eth::contract::erc20_balance_data(who),
        )
    }
}

/// The taker sells LTR, the maker locks `asset`; both claim.
fn complete_sell_ltr(asset: Asset) {
    let w = world();
    let id = w.accept(asset, EvmDirection::SellLtr, LTR);
    assert_eq!(
        w.taker_step(&id),
        State::Accepted,
        "no gas ETH for the claim yet"
    );
    w.fund_taker(&id);
    let gas_eth = w.eth.balance(&w.taker.deposit_address(&id).unwrap());
    assert_eq!(w.taker_step(&id), State::Locked, "LTR locked with the memo");
    w.mine_ltr(1);
    assert_eq!(
        w.maker_step(&id),
        State::Locked,
        "the maker locked on Ethereum"
    );
    assert_eq!(
        w.taker_step(&id),
        State::Locked,
        "one block: not deep enough"
    );
    w.eth.mine(1);
    assert_eq!(
        w.taker_step(&id),
        State::Claiming,
        "the taker claims, revealing x"
    );
    assert_eq!(
        w.maker_step(&id),
        State::Claiming,
        "the maker read x and claims LTR"
    );
    w.mine_ltr(1);
    w.eth.mine(1);
    assert_eq!(w.taker_step(&id), State::Done);
    assert_eq!(w.maker_step(&id), State::Done);
    let t = w.terms(&id);
    let me = w.taker.deposit_address(&id).unwrap();
    match asset {
        Asset::Eth => {
            // It held the claim's gas (estimate × 3) and paid the claim's gas from it.
            let got = w.eth.balance(&me) - gas_eth;
            assert!(
                got > t.amount_c2 - gas_eth && got <= t.amount_c2,
                "the taker got {got} wei of {}",
                t.amount_c2
            );
        }
        _ => assert_eq!(w.token_balance(&me), t.amount_c2),
    }
}

/// The taker sells `asset` for LTR; both claim.
fn complete_sell_evm(asset: Asset, amount: u128) {
    let w = world();
    let ltr_before = w.taker_ltr.balance().unwrap();
    let id = w.accept(asset, EvmDirection::BuyLtr, amount);
    assert_eq!(
        w.taker_step(&id),
        State::Accepted,
        "waiting for the deposit"
    );
    w.fund_taker(&id);
    assert_eq!(
        w.taker_step(&id),
        State::Locked,
        "locked on Ethereum with the memo"
    );
    assert_eq!(
        w.maker_step(&id),
        State::Accepted,
        "one block: not deep enough"
    );
    w.eth.mine(1);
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
        "the maker read x and claims on Ethereum"
    );
    w.mine_ltr(1);
    w.eth.mine(1);
    assert_eq!(w.taker_step(&id), State::Done);
    assert_eq!(w.maker_step(&id), State::Done);
    let t = w.terms(&id);
    let got = u128::from(w.taker_ltr.balance().unwrap() - ltr_before);
    assert!(
        got > t.amount_c2 - 100_000 && got <= t.amount_c2,
        "the taker got {got} LTR units of {}",
        t.amount_c2
    );
    let maker = w.maker.maker_address().unwrap();
    if asset == Asset::Usdc {
        assert_eq!(w.token_balance(&maker), 1_000_000_000 + amount);
    }
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn complete_sell_ltr_for_eth() {
    complete_sell_ltr(Asset::Eth);
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn complete_sell_ltr_for_usdc() {
    complete_sell_ltr(Asset::Usdc);
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn complete_sell_eth_for_ltr() {
    complete_sell_evm(Asset::Eth, WEI);
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn complete_sell_usdc_for_ltr() {
    complete_sell_evm(Asset::Usdc, USDC);
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn forced_refund_sell_eth() {
    let mut w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    w.fund_taker(&id);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.eth.mine(1);
    // The maker is paused: it never locks. The taker did pay, so it looks on until that is settled for good.
    std::fs::write(&w.kill, b"paused").unwrap();
    assert_eq!(w.maker_step(&id), State::Watching);
    let me = w.taker.deposit_address(&id).unwrap();
    let before = w.eth.balance(&me);
    let t = w.terms(&id);
    w.eth_past(t.t1);
    assert_eq!(w.taker_step(&id), State::Refunding, "the refund is sent");
    w.eth.mine(1);
    assert_eq!(w.taker_step(&id), State::Refunded);
    let back = w.eth.balance(&me) - before;
    assert!(
        back > WEI - 1_000_000_000_000_000 && back <= WEI,
        "refunded {back} wei"
    );
    w.eth.mine(3);
    // Nothing ends while the maker's Lataris node shows old blocks only.
    w.ltr_past(w.eth.tip().1 - 3_600);
    assert_eq!(w.maker_step(&id), State::Abandoned);
    let rec = w.maker.store().get(&id).unwrap().unwrap();
    assert_eq!(rec.eth_txs, [], "nothing was ever sent");
    assert!(rec.ltr_lock.is_none(), "nothing was ever locked");
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn forced_refund_both_sides_sell_ltr() {
    let mut w = world();
    let id = w.accept(Asset::Usdc, EvmDirection::SellLtr, LTR);
    w.fund_taker(&id);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_ltr(1);
    assert_eq!(w.maker_step(&id), State::Locked);
    let maker = w.maker.maker_address().unwrap();
    let maker_usdc = w.token_balance(&maker);
    // The taker goes offline; T2 passes on Ethereum: the maker takes its USDC back.
    let t = w.terms(&id);
    w.eth_past(t.t2);
    assert_eq!(w.maker_step(&id), State::Refunding);
    w.eth.mine(1);
    assert_eq!(w.maker_step(&id), State::Refunded);
    assert_eq!(w.token_balance(&maker), maker_usdc + t.amount_c2);
    // Back online, the taker never reveals; T1 passes on Lataris: it takes its LTR back.
    w.ltr_past(t.t1);
    assert_eq!(w.taker_step(&id), State::Refunding);
    w.mine_ltr(1);
    assert_eq!(w.taker_step(&id), State::Refunded);
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn disagreeing_endpoints_block_reveal() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    w.fund_taker(&id);
    assert_eq!(w.taker_step(&id), State::Locked);
    w.mine_ltr(1);
    assert_eq!(w.maker_step(&id), State::Locked);
    w.eth.mine(2);
    // One operator hides the maker's lock: no fact, no reveal.
    w.lie.store(HIDE_LOGS, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Locked);
    assert!(
        w.taker
            .store()
            .get(&id)
            .unwrap()
            .unwrap()
            .eth_txs
            .is_empty(),
        "no claim"
    );
    // One operator serves an old tip: sources disagree.
    w.lie.store(LAG_TIP, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Locked);
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("disagree")),
        "{:?}",
        rec.attention
    );
    assert!(rec.eth_txs.is_empty(), "no claim");
    // Honest again: the swap completes.
    w.lie.store(HONEST, Ordering::SeqCst);
    assert_eq!(w.taker_step(&id), State::Claiming);
    let _ = &w.proxy;
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn reorg_on_anvil_before_maker_locks() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    w.fund_taker(&id);
    assert_eq!(w.taker_step(&id), State::Locked, "locked: mined at once");
    assert_eq!(
        w.maker_step(&id),
        State::Accepted,
        "one block: not deep enough"
    );
    // A reorganisation takes the block with the taker's lock away.
    w.eth.rpc("anvil_reorg", json!([1, []]));
    w.eth.mine(1);
    assert_eq!(
        w.maker_step(&id),
        State::Accepted,
        "no lock on the new chain"
    );
    let rec = w.taker.store().get(&id).unwrap().unwrap();
    let p = rec.eth_lock.unwrap();
    assert_eq!(
        w.taker
            .eth()
            .status(&lock_id(31_337, &w.deployment.contract, &p))
            .unwrap(),
        ltr_swap::eth::contract::Status::None,
        "the lock is gone"
    );
    // The taker sends its stored lock again; once deep enough, the maker locks.
    assert_eq!(w.taker_step(&id), State::Locked);
    w.eth.mine(2);
    assert_eq!(w.taker_step(&id), State::Locked);
    assert_eq!(
        w.maker_step(&id),
        State::Locked,
        "the maker locked LTR after the reorg"
    );
}

#[test]
#[ignore = "needs anvil and latarisd: scripts/swap-e2e-eth.sh"]
fn restore_with_bogus_memo_event() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    w.fund_taker(&id);
    assert_eq!(w.taker_step(&id), State::Locked);
    let real = w.taker.store().get(&id).unwrap().unwrap().eth_lock.unwrap();
    // Someone copies the lock's hash and refund address with a bogus memo.
    let other = key(OTHER_KEY);
    let mut bogus_memo = vec![0x02; 78];
    bogus_memo[40] = 0x99;
    let fake = LockParams {
        recipient: other.address(),
        memo_hash: memo_hash(&bogus_memo),
        amount: 1_000,
        ..real
    };
    w.eth.send(
        &other,
        Some(w.deployment.contract),
        1_000,
        lock_data(&fake, &bogus_memo),
    );
    w.eth.mine(1);
    assert_eq!(w.maker_step(&id), State::Locked, "the maker locked LTR");
    w.mine_ltr(1);
    // The taker's device is wiped: restore from the words.
    let fresh = taker_engine(
        &w.dir.path().join("restored"),
        &w.eth,
        &w.proxy,
        &w.deployment,
        w.taker_ltr.clone(),
        w.clock.clone(),
    );
    let report = fresh.restore(20).unwrap();
    assert_eq!(report.restored.len(), 1, "{report:?}");
    let rid = report.restored[0];
    let rec = fresh.store().get(&rid).unwrap().unwrap();
    assert_eq!(rec.eth_lock.unwrap(), real, "the real lock, not the copy");
    // The words do not hold the agreed amount: nothing is claimed until it is confirmed.
    assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
    fresh
        .confirm_restored(&rid, rec.terms().unwrap().amount_c2)
        .unwrap();
    assert_eq!(
        fresh.step(&rid).unwrap(),
        State::Claiming,
        "claims the maker's LTR"
    );
    assert_eq!(w.maker_step(&id), State::Claiming);
    w.mine_ltr(1);
    w.eth.mine(1);
    assert_eq!(fresh.step(&rid).unwrap(), State::Done);
    assert_eq!(w.maker_step(&id), State::Done);
    let _ = (DEPLOYER_KEY, &w.rt, &w.maker_ltr);
}
