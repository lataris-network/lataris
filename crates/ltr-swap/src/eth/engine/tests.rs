//! The engine of Ethereum pairs against scripted Ethereum sources and the in-memory Lataris
//! chain: acceptance, the gas check, `fund_by`, the maker's depth and agreement rules. Whole swaps
//! run against the real contract on anvil (`bins/ltr-maker/tests/evm_swap_e2e.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::Arc;

use ltr_primitives::Network;

use crate::clock::ManualClock;
use crate::eth::contract::{LockParams, Status, lock_id};
use crate::eth::engine::{EvmEngine, EvmEngineParts};
use crate::eth::fake::{FakeSource, block, claimed_log, locked_log};
use crate::eth::keys::EthKeys;
use crate::eth::protocol::{
    EvmAcceptRequest, EvmInfoResponse, EvmMakerApi, EvmQuoteRequest, EvmStatusResponse,
};
use crate::eth::quorum::EthQuorum;
use crate::eth::rpc::EthSource;
use crate::eth::store::{EvmMemStore, EvmSwapStore};
use crate::eth::terms::{EvmDirection, EvmPair};
use crate::eth::{Asset, Deployment, EvmNetwork, keccak256};
use crate::keys::SwapKeys;
use crate::lataris::SpecTreeRules;
use crate::lataris::sim::SimLataris;
use crate::net::{BtcNetwork, SwapNetworks};
use crate::record::State;
use crate::store::MemStore;
use crate::terms::Signed;

const T0: u64 = 1_800_000_000;
const CODE: &[u8] = &[0x60, 0x80, 0x60, 0x40];
const CONTRACT: [u8; 20] = [0xcc; 20];
const NETS: SwapNetworks = SwapNetworks {
    lataris: Network::Regtest,
    bitcoin: BtcNetwork::Regtest,
};
const LTR: u128 = 1_000_000;
const WEI: u128 = 10_000_000_000_000_000;

fn deployment() -> Deployment {
    Deployment {
        network: EvmNetwork::Anvil,
        contract: CONTRACT,
        code_hash: keccak256(CODE),
        tokens: vec![(Asset::Usdc, [0xdd; 20])],
    }
}

/// The maker in process.
struct Local(Arc<EvmEngine>);

impl EvmMakerApi for Local {
    fn info(&self) -> crate::Result<EvmInfoResponse> {
        Err(crate::SwapError::Refused("not used".into()))
    }
    fn quote(&self, req: &EvmQuoteRequest) -> crate::Result<Signed> {
        let c2 = match req.pair.direction {
            EvmDirection::SellLtr => WEI,
            EvmDirection::BuyLtr => LTR,
        };
        self.0.maker_quote(req.pair, req.amount_c1, c2, 60)
    }
    fn accept(&self, req: &EvmAcceptRequest) -> crate::Result<Signed> {
        self.0.maker_accept(req)
    }
    fn status(&self, id: &[u8; 16]) -> crate::Result<EvmStatusResponse> {
        self.0.maker_status(id)
    }
}

struct World {
    clock: Arc<ManualClock>,
    ltr: SimLataris,
    a: Arc<FakeSource>,
    b: Arc<FakeSource>,
    taker: EvmEngine,
    taker_store: Arc<EvmMemStore>,
    maker: Arc<EvmEngine>,
    maker_store: Arc<EvmMemStore>,
}

fn engine(
    seed: u8,
    eth: EthQuorum,
    ltr: &SimLataris,
    wallet: &str,
    clock: &Arc<ManualClock>,
) -> (EvmEngine, Arc<EvmMemStore>) {
    let store = Arc::new(EvmMemStore::default());
    let e = EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::from_seed(&[seed; 64], NETS).unwrap(),
        eth_keys: EthKeys::from_seed(&[seed; 64]).unwrap(),
        counter: Arc::new(MemStore::default()),
        store: store.clone(),
        eth: Arc::new(eth),
        ltr: Arc::new(ltr.wallet(wallet)),
        rules: Arc::new(SpecTreeRules),
        clock: clock.clone(),
    })
    .unwrap();
    (e, store)
}

fn world() -> World {
    let clock = Arc::new(ManualClock::new(T0 + 5));
    let ltr = SimLataris::new(
        *ltr_wallet::genesis_hash(Network::Regtest).as_bytes(),
        T0 - 3_000,
        30,
    );
    ltr.mine(100).unwrap();
    ltr.credit("taker", 50_000_000).unwrap();
    ltr.credit("maker", 50_000_000).unwrap();
    // Ethereum tips at height 100, timestamp T0.
    let a = Arc::new(FakeSource::new("a", 31_337, CODE, 100, T0 - 1_200));
    let b = Arc::new(FakeSource::new("b", 31_337, CODE, 100, T0 - 1_200));
    let q = EthQuorum::new(
        vec![
            a.clone() as Arc<dyn EthSource>,
            b.clone() as Arc<dyn EthSource>,
        ],
        deployment(),
    )
    .unwrap();
    let (taker, taker_store) = engine(11, q, &ltr, "taker", &clock);
    let (maker, maker_store) = engine(
        22,
        EthQuorum::own_node(a.clone(), deployment()),
        &ltr,
        "maker",
        &clock,
    );
    World {
        clock,
        ltr,
        a,
        b,
        taker,
        taker_store,
        maker: Arc::new(maker),
        maker_store,
    }
}

impl World {
    fn accept(&self, asset: Asset, direction: EvmDirection, amount_c1: u128) -> [u8; 16] {
        let api = Local(self.maker.clone());
        let pair = EvmPair { asset, direction };
        let q = api.quote(&EvmQuoteRequest { pair, amount_c1 }).unwrap();
        self.taker
            .taker_accept(&api, &self.maker.maker_identity().unwrap(), &q, None)
            .unwrap()
    }

    /// Both sources at height `h` (timestamps continue), the clock with them.
    fn eth_to(&self, h: u64) {
        for s in [&self.a, &self.b] {
            s.with(|st| {
                let top = *st.blocks.keys().next_back().unwrap();
                for n in top + 1..=h {
                    st.blocks.insert(n, block(n, 0xaa, T0 - 1_200));
                }
            });
        }
        self.clock.set(T0 - 1_200 + 12 * h + 5);
    }
}

#[test]
fn accept_stores_checked_terms_on_both_sides() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert_eq!(rec.state, State::Accepted);
    let t = rec.terms().unwrap();
    assert_eq!(t.t2, T0 + 3 * 3_600, "T2 = latest Ethereum timestamp + D2");
    assert_eq!(t.chain_id, 31_337);
    assert_eq!(t.contract, CONTRACT);
    assert_eq!(t.taker_eth, rec.payout_eth);
    assert!(rec.sibling.is_some());
    let m = w.maker_store.get(&id).unwrap().unwrap();
    assert_eq!(m.state, State::Accepted);
    assert_eq!(m.terms.bytes, rec.terms.bytes);
}

#[test]
fn gas_missing_blocks_funding() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let need = w.taker.gas_needed(&id).unwrap();
    assert!(need.eth_needed > 0);
    assert_eq!(need.eth_balance, 0);
    assert_eq!(w.taker.step(&id).unwrap(), State::Accepted);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(
        rec.attention
            .iter()
            .any(|a| a.contains("ETH for the claim")),
        "{:?}",
        rec.attention
    );
    assert!(
        rec.ltr_lock.is_none(),
        "nothing locked without the claim's gas"
    );
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = need.eth_needed);
    }
    assert_eq!(
        w.taker.step(&id).unwrap(),
        State::Locked,
        "LTR locked once the gas is there"
    );
    assert!(w.taker_store.get(&id).unwrap().unwrap().ltr_lock.is_some());
}

#[test]
fn taker_abandons_after_fund_by() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let t = w.taker_store.get(&id).unwrap().unwrap().terms().unwrap();
    w.clock.set(t.fund_by + 1);
    assert_eq!(w.taker.step(&id).unwrap(), State::Abandoned);
}

#[test]
fn buyer_waits_for_its_deposit() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    assert_eq!(w.taker.step(&id).unwrap(), State::Accepted);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("deposit")),
        "{:?}",
        rec.attention
    );
    assert_eq!(rec.eth_txs.len(), 0);
}

/// The taker's Ethereum lock of swap `id`, put on both sources at height `at`.
fn taker_eth_lock(w: &World, id: &[u8; 16], at: u64, on: &[&Arc<FakeSource>]) -> LockParams {
    let t = w.maker_store.get(id).unwrap().unwrap().terms().unwrap();
    let memo = vec![0x02; 78];
    let p = t.eth_lock(&memo);
    let lid = lock_id(31_337, &CONTRACT, &p);
    for s in on {
        s.with(|st| {
            let blk = st.blocks[&at];
            st.logs.push(locked_log(CONTRACT, lid, &p, &memo, &blk));
            st.status.insert(lid, Status::Locked);
        });
    }
    p
}

#[test]
fn maker_locks_only_under_k_blocks() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    taker_eth_lock(&w, &id, 100, &[&w.a]);
    assert_eq!(
        w.maker.step(&id).unwrap(),
        State::Accepted,
        "one block: not yet"
    );
    w.eth_to(101);
    assert_eq!(
        w.maker.step(&id).unwrap(),
        State::Locked,
        "two blocks (anvil's K)"
    );
    let rec = w.maker_store.get(&id).unwrap().unwrap();
    assert!(rec.ltr_lock.is_some());
    assert!(rec.eth_lock.is_some(), "the taker's lock is recorded");
    let _ = &w.ltr;
}

#[test]
fn maker_ignores_a_lock_with_other_fields() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let t = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap();
    let mut p = t.eth_lock(&[]);
    p.amount -= 1;
    let lid = lock_id(31_337, &CONTRACT, &p);
    w.a.with(|st| {
        let blk = st.blocks[&90];
        st.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
        st.status.insert(lid, Status::Locked);
    });
    assert_eq!(
        w.maker.step(&id).unwrap(),
        State::Accepted,
        "one unit short"
    );
}

#[test]
fn taker_never_claims_while_sources_disagree() {
    let w = world();
    // The taker sells LTR; give its address the claim's gas.
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let need = w.taker.gas_needed(&id).unwrap().eth_needed;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = need);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    // The maker's Ethereum lock, deep enough, but only one of the taker's two sources shows it.
    let t = w.taker_store.get(&id).unwrap().unwrap().terms().unwrap();
    let p = t.eth_lock(&[]);
    let lid = lock_id(31_337, &CONTRACT, &p);
    w.ltr.mine(2).unwrap();
    w.a.with(|st| {
        let blk = st.blocks[&95];
        st.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
        st.status.insert(lid, Status::Locked);
    });
    w.clock.set(T0 + 60);
    assert_eq!(
        w.taker.step(&id).unwrap(),
        State::Locked,
        "one source is not a fact"
    );
    assert!(w.a.with(|s| s.sent.is_empty()), "no claim sent");
    // The second source shows a different block for it: sources disagree.
    w.b.with(|st| {
        st.blocks.insert(95, block(95, 0xbb, T0 - 1_200));
        let blk = st.blocks[&95];
        st.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
        st.status.insert(lid, Status::Locked);
    });
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("disagree")),
        "{:?}",
        rec.attention
    );
    assert!(w.a.with(|s| s.sent.is_empty()) && w.b.with(|s| s.sent.is_empty()));
}

#[test]
fn quotes_refused_while_paused_or_stale() {
    let w = world();
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    assert!(w.maker.maker_quote(pair, LTR, WEI, 60).is_ok());
    w.clock.set(T0 + 3_600);
    assert!(
        w.maker.maker_quote(pair, LTR, WEI, 60).is_err(),
        "stale tips"
    );
    w.clock.set(T0 + 5);
    let paused = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let p = paused.clone();
    let m = Arc::try_unwrap(w.maker)
        .ok()
        .unwrap()
        .with_pause(Arc::new(move || {
            p.load(std::sync::atomic::Ordering::SeqCst)
        }));
    assert!(m.maker_quote(pair, LTR, WEI, 60).is_err(), "paused");
}

#[test]
fn usdt_refused_off_main() {
    let w = world();
    let pair = EvmPair {
        asset: Asset::Usdt,
        direction: EvmDirection::BuyLtr,
    };
    assert!(w.maker.maker_quote(pair, LTR, WEI, 60).is_err());
}

#[test]
fn a_quote_is_accepted_once_even_by_racing_requests() {
    let w = world();
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    let quote = w.maker.maker_quote(pair, LTR, WEI, 60).unwrap();
    let ltr_pk = SwapKeys::from_seed(&[11; 64], NETS)
        .unwrap()
        .lataris_key(0)
        .unwrap()
        .public_key();
    let req = EvmAcceptRequest {
        quote,
        hash_lock: hex::encode([9u8; 32]),
        taker_ltr_pk: hex::encode(ltr_pk.as_bytes()),
        taker_eth: [5; 20],
    };
    let ok = std::thread::scope(|s| {
        let hs: Vec<_> = (0..8)
            .map(|_| s.spawn(|| w.maker.maker_accept(&req).is_ok()))
            .collect();
        hs.into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&ok| ok)
            .count()
    });
    assert_eq!(ok, 1, "one acceptance stores terms; the others are refused");
    assert_eq!(w.maker_store.list().unwrap().len(), 1);
}

#[test]
fn an_acceptance_only_prepared_takes_no_key() {
    let w = world();
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    let quote = w.maker.maker_quote(pair, LTR, WEI, 60).unwrap();
    let ltr_pk = SwapKeys::from_seed(&[11; 64], NETS)
        .unwrap()
        .lataris_key(0)
        .unwrap()
        .public_key();
    let req = EvmAcceptRequest {
        quote,
        hash_lock: hex::encode([9u8; 32]),
        taker_ltr_pk: hex::encode(ltr_pk.as_bytes()),
        taker_eth: [5; 20],
    };
    // Prepared and then refused by the maker's limits, three times.
    for _ in 0..3 {
        w.maker.maker_prepare(&req).unwrap();
    }
    w.maker.maker_accept(&req).unwrap();
    let rec = &w.maker_store.list().unwrap()[0];
    assert_eq!(rec.n, 0, "the first key index is the first swap's");
}

#[test]
fn a_step_never_overwrites_a_newer_record() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let stale = w.taker_store.get(&id).unwrap().unwrap();
    // Something else moved the record on (version 1) after a reader took version 0.
    let mut newer = stale.clone();
    newer.state = State::Abandoned;
    newer.version = 1;
    w.taker_store.put(&newer).unwrap();
    let mut late = stale;
    late.state = State::Locked;
    late.version = 1;
    assert!(matches!(
        w.taker_store.put(&late),
        Err(crate::SwapError::Stale(_))
    ));
    assert_eq!(w.taker.step(&id).unwrap(), State::Abandoned);
}

#[test]
fn gas_above_a_tenth_of_an_eth_amount_waits() {
    let w = world();
    // 200 gwei base fee on both sources: a lock of 0.01 ETH would spend more than 10 % on gas.
    for s in [&w.a, &w.b] {
        s.with(|st| {
            for b in st.blocks.values_mut() {
                b.base_fee = 200_000_000_000;
            }
            st.balance = 100 * WEI;
        });
    }
    let buy = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    assert_eq!(w.taker.step(&buy).unwrap(), State::Accepted);
    let rec = w.taker_store.get(&buy).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("lower fees")),
        "{:?}",
        rec.attention
    );
    assert!(rec.eth_txs.is_empty(), "nothing signed");
    // Selling LTR for 0.01 ETH: the claim it would need costs too much, so no LTR is locked.
    let sell = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    assert_eq!(w.taker.step(&sell).unwrap(), State::Accepted);
    assert!(
        w.taker_store
            .get(&sell)
            .unwrap()
            .unwrap()
            .ltr_lock
            .is_none()
    );
    // Fees fall back: the lock goes out.
    for s in [&w.a, &w.b] {
        s.with(|st| {
            for b in st.blocks.values_mut() {
                b.base_fee = 1_000_000_000;
            }
        });
    }
    assert_eq!(w.taker.step(&buy).unwrap(), State::Locked);
}

/// A taker buying LTR with 0.01 ETH, its lock sent (pending), both sources funded.
fn buyer_locked(w: &World) -> [u8; 16] {
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = 100 * WEI);
    }
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    assert_eq!(w.taker_store.get(&id).unwrap().unwrap().eth_txs.len(), 1);
    id
}

#[test]
fn one_source_cannot_drop_a_pending_lock() {
    let w = world();
    let id = buyer_locked(&w);
    // One source says the address's nonce moved far on (the lock "replaced"); the other does not.
    w.b.with(|st| st.nonce = 9);
    let t = w.taker_store.get(&id).unwrap().unwrap().terms().unwrap();
    w.clock.set(t.fund_by + 60);
    assert_eq!(
        w.taker.step(&id).unwrap(),
        State::Locked,
        "still pending: not abandoned on one source's word"
    );
    assert_eq!(w.taker_store.get(&id).unwrap().unwrap().eth_txs.len(), 1);
}

#[test]
fn one_source_saying_refunded_or_claimed_ends_nothing() {
    for lie in [Status::Refunded, Status::Claimed] {
        let w = world();
        let id = buyer_locked(&w);
        let p = w.taker_store.get(&id).unwrap().unwrap().eth_lock.unwrap();
        let lid = lock_id(31_337, &CONTRACT, &p);
        w.b.with(|st| {
            st.status.insert(lid, Status::Locked);
        });
        w.a.with(|st| {
            st.status.insert(lid, lie);
        });
        assert_eq!(w.taker.step(&id).unwrap(), State::Locked, "{lie:?}");
        let rec = w.taker_store.get(&id).unwrap().unwrap();
        assert!(
            rec.attention.iter().any(|a| a.contains("differ")),
            "{lie:?}: {:?}",
            rec.attention
        );
    }
}

/// The taker of `w` sold LTR for 0.01 ETH and funded its Lataris lock; then its device was wiped.
/// The maker's locks `amounts` (same fields otherwise) are on both sources, deep. Returns a fresh
/// engine on the same words after its restore, its store, and the restored swap's id.
fn restored_seller(w: &World, amounts: &[u128]) -> (EvmEngine, Arc<EvmMemStore>, [u8; 16]) {
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let need = w.taker.gas_needed(&id).unwrap().eth_needed;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = need);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    w.ltr.mine(2).unwrap();
    let t = w.taker_store.get(&id).unwrap().unwrap().terms().unwrap();
    for amount in amounts {
        let mut p = t.eth_lock(&[]);
        p.amount = *amount;
        let lid = lock_id(31_337, &CONTRACT, &p);
        for s in [&w.a, &w.b] {
            s.with(|st| {
                let blk = st.blocks[&95];
                st.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
                st.status.insert(lid, Status::Locked);
            });
        }
    }
    let q = EthQuorum::new(
        vec![
            w.a.clone() as Arc<dyn EthSource>,
            w.b.clone() as Arc<dyn EthSource>,
        ],
        deployment(),
    )
    .unwrap();
    // The scripted sources show one balance for every address: back to none, or the restore's
    // scan would never meet 20 empty indices.
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = 0);
    }
    let (fresh, store) = engine(11, q, &w.ltr, "taker", &w.clock);
    let report = fresh.restore(20).unwrap();
    assert_eq!(report.restored.len(), 1, "{report:?}");
    let rid = report.restored[0];
    (fresh, store, rid)
}

#[test]
fn restore_takes_the_largest_lock_not_a_dust_copy() {
    let w = world();
    let (_, store, rid) = restored_seller(&w, &[1, WEI]);
    let rec = store.get(&rid).unwrap().unwrap();
    assert!(rec.restored);
    assert_eq!(rec.eth_lock.unwrap().amount, WEI);
}

#[test]
fn a_restored_swap_never_reveals_x_for_a_dust_lock() {
    let w = world();
    let (fresh, store, rid) = restored_seller(&w, &[1_000]);
    w.clock.set(T0 + 60);
    assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
    let rec = store.get(&rid).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("too small")),
        "{:?}",
        rec.attention
    );
    assert!(
        w.a.with(|s| s.sent.is_empty()) && w.b.with(|s| s.sent.is_empty()),
        "no claim sent: x stays secret"
    );
}

#[test]
fn one_source_showing_activity_everywhere_does_not_stall_a_restore() {
    let w = world();
    // Source b says every address has sent transactions and holds ETH.
    w.b.with(|st| {
        st.nonce = 5;
        st.balance = WEI;
    });
    let report = w.taker.restore(20).unwrap();
    assert_eq!(report.restored.len(), 0);
}

#[test]
fn the_testnet_quotes_from_genesis() {
    // Policy trees are active from genesis on every network (SPEC §6.1), so a maker on the public
    // testnet (with Sepolia) quotes at once; where they were not active `trees_active` would refuse.
    let nets = SwapNetworks {
        lataris: Network::Devnet,
        bitcoin: BtcNetwork::Signet,
    };
    let genesis = *ltr_wallet::genesis_hash(Network::Devnet).as_bytes();
    let ltr = SimLataris::new(genesis, T0 - 12 * 30, 30);
    ltr.mine(12).unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 5));
    let a = Arc::new(FakeSource::new("a", 11_155_111, CODE, 100, T0 - 1_200));
    let mut dep = deployment();
    dep.network = EvmNetwork::Sepolia;
    dep.tokens = vec![(Asset::Usdc, crate::eth::SEPOLIA_USDC)];
    let maker = EvmEngine::new_unpinned(EvmEngineParts {
        keys: SwapKeys::from_seed(&[22; 64], nets).unwrap(),
        eth_keys: EthKeys::from_seed(&[22; 64]).unwrap(),
        counter: Arc::new(MemStore::default()),
        store: Arc::new(EvmMemStore::default()),
        eth: Arc::new(EthQuorum::own_node(a, dep)),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock,
    });
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    let r = maker.maker_quote(pair, LTR, WEI, 60);
    assert!(r.is_ok(), "{:?}", r.map(|_| ()));
}

#[test]
fn an_ended_swap_sends_what_its_address_holds_to_the_users_address() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(!rec.needs_sweep(), "open, and no address given");
    // The swap completed (the claim paid the swap address); the user gave an address.
    rec.state = State::Done;
    rec.sweep_to = Some([0x77; 20]);
    rec.version = 1;
    w.taker_store.put(&rec).unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = WEI);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Done);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    let sweep = rec
        .eth_txs
        .iter()
        .find(|t| t.kind == crate::eth::record::EthTxKind::Sweep)
        .expect("a transfer to the user's address");
    assert_eq!(sweep.to, [0x77; 20]);
    assert_eq!(
        sweep.value,
        WEI - u128::from(sweep.gas_limit) * sweep.max_fee
    );
    assert!(!rec.swept);
    assert_eq!(w.a.with(|s| s.sent.len()), 1);
    // Pending: sent again as it is, nothing new built.
    w.taker.step(&id).unwrap();
    let sweeps = |w: &World| {
        w.taker_store
            .get(&id)
            .unwrap()
            .unwrap()
            .eth_txs
            .iter()
            .filter(|t| t.kind == crate::eth::record::EthTxKind::Sweep)
            .count()
    };
    assert_eq!(sweeps(&w), 1);
    // Mined (the nonce moved on on every source), dust left: done.
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.nonce = 1;
            st.balance = 1_000;
        });
    }
    w.taker.step(&id).unwrap();
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(rec.swept);
    assert!(!rec.needs_sweep());
    assert_eq!(sweeps(&w), 1);
}

#[test]
fn an_abandoned_swap_whose_lock_was_sent_is_not_swept() {
    let w = world();
    let id = buyer_locked(&w);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    rec.state = State::Abandoned;
    rec.sweep_to = Some([0x77; 20]);
    assert!(!rec.needs_sweep(), "its lock might still be mined");
    rec.eth_txs.clear();
    assert!(
        rec.needs_sweep(),
        "nothing was ever sent: the deposit goes back"
    );
}

/// The maker of a swap where the taker sells LTR for 0.01 ETH: both locks are made, the maker's
/// ETH lock is in the record. Returns the swap id, the maker's lock and its id.
fn maker_locked_eth(w: &World) -> ([u8; 16], LockParams, [u8; 32]) {
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = 100 * WEI);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(
        w.maker.step(&id).unwrap(),
        State::Locked,
        "the maker locked ETH"
    );
    let p = w.maker_store.get(&id).unwrap().unwrap().eth_lock.unwrap();
    let lid = lock_id(31_337, &CONTRACT, &p);
    (id, p, lid)
}

/// Review E, H1: after T2 the taker's claim is seen (status Claimed) before its log can be read.
/// The maker never ends the swap or refunds on that: it reads x when it can, claims the taker's
/// LTR, and is done only once that claim is final.
#[test]
fn a_late_claim_always_leads_the_maker_to_claim_the_ltr() {
    let w = world();
    let (id, _, lid) = maker_locked_eth(&w);
    let n = w.taker_store.get(&id).unwrap().unwrap().n;
    let x = *SwapKeys::from_seed(&[11; 64], NETS)
        .unwrap()
        .preimage(n)
        .unwrap();
    let t2 = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap().t2;
    // T2 passes on Ethereum; the taker claims; the claim's log is not readable yet: one source's
    // index lags, the other refuses the log query.
    w.eth_to((t2 + 1_200 - T0) / 12 + 2);
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.status.insert(lid, Status::Claimed);
        });
    }
    w.b.with(|st| st.logs_fail = true);
    for _ in 0..2 {
        let state = w.maker.step(&id).unwrap();
        assert_ne!(state, State::Done, "a claim seen is not the end");
        assert!(
            !matches!(state, State::Refunding | State::Refunded),
            "{state:?}"
        );
    }
    // Both answer, still without the log: still waiting for x.
    w.b.with(|st| st.logs_fail = false);
    assert_eq!(w.maker.step(&id).unwrap(), State::Locked);
    // The log shows: the maker claims the taker's LTR with x.
    for s in [&w.a, &w.b] {
        s.with(|st| {
            let top = *st.blocks.keys().next_back().unwrap();
            let blk = st.blocks[&top];
            st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
        });
    }
    assert_eq!(w.maker.step(&id).unwrap(), State::Claiming);
    // Done only once the LTR claim is confirmed.
    assert_eq!(w.maker.step(&id).unwrap(), State::Claiming);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.maker.step(&id).unwrap(), State::Done);
}

/// The maker of `w`'s swap `id` again, reading Ethereum through both operators (a maker that
/// lists two RPC URLs), on the same words and record.
fn maker_with_two_operators(w: &World, id: &[u8; 16]) -> (EvmEngine, Arc<EvmMemStore>) {
    let q = EthQuorum::new(
        vec![
            w.a.clone() as Arc<dyn EthSource>,
            w.b.clone() as Arc<dyn EthSource>,
        ],
        deployment(),
    )
    .unwrap();
    let (maker, store) = engine(22, q, &w.ltr, "maker", &w.clock);
    store.put(&w.maker_store.get(id).unwrap().unwrap()).unwrap();
    (maker, store)
}

/// One of the maker's two operators hides the taker's claim (it answers `Locked` and shows no
/// log), or is down: the claim's x, shown by the other, still leads the maker to claim the LTR.
#[test]
fn one_operator_hiding_the_claim_does_not_keep_x_from_the_maker() {
    for down in [false, true] {
        let w = world();
        let (id, _, lid) = maker_locked_eth(&w);
        let n = w.taker_store.get(&id).unwrap().unwrap().n;
        let x = *SwapKeys::from_seed(&[11; 64], NETS)
            .unwrap()
            .preimage(n)
            .unwrap();
        let (maker, store) = maker_with_two_operators(&w, &id);
        assert_eq!(maker.step(&id).unwrap(), State::Locked);
        w.a.with(|st| {
            st.status.insert(lid, Status::Claimed);
            let top = *st.blocks.keys().next_back().unwrap();
            let blk = st.blocks[&top];
            st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
        });
        w.b.with(|st| {
            st.status.insert(lid, Status::Locked);
            st.down = down;
        });
        assert_eq!(
            maker.step(&id).unwrap(),
            State::Claiming,
            "down {down}: {:?}",
            store.get(&id).unwrap().unwrap().attention
        );
        assert_eq!(store.get(&id).unwrap().unwrap().preimage, Some(x));
    }
}

/// A claim log whose x does not hash to the lock's H is not taken for x, from any source.
#[test]
fn a_claim_log_with_a_wrong_x_is_not_taken() {
    let w = world();
    let (id, _, lid) = maker_locked_eth(&w);
    let (maker, store) = maker_with_two_operators(&w, &id);
    w.a.with(|st| {
        let top = *st.blocks.keys().next_back().unwrap();
        let blk = st.blocks[&top];
        st.logs.push(claimed_log(CONTRACT, lid, [0x42; 32], &blk));
    });
    assert_eq!(maker.step(&id).unwrap(), State::Locked);
    assert_eq!(store.get(&id).unwrap().unwrap().preimage, None);
}

/// x is public once the taker claimed: one operator's "would revert" does not hold the maker's
/// claim of the taker's ETH; it is sent at the fixed claim gas. The taker, whose claim would
/// publish x, never sends one the operators did not all simulate.
#[test]
fn one_operators_failed_simulation_does_not_hold_the_makers_claim() {
    let w = world();
    let (id, p, _) = maker_locked_eth(&w);
    let (maker, store) = maker_with_two_operators(&w, &id);
    w.b.with(|st| st.reverts = true);
    let mut rec = store.get(&id).unwrap().unwrap();
    maker.send_claim(&mut rec, &p, &[5; 32]).unwrap();
    let claim = rec
        .eth_txs
        .iter()
        .rfind(|t| t.kind == crate::eth::record::EthTxKind::Claim)
        .expect("the claim is sent");
    assert_eq!(claim.gas_limit, crate::eth::contract::CLAIM_GAS);
    assert!(w.a.with(|s| !s.sent.is_empty()), "broadcast");

    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    w.b.with(|st| st.reverts = true);
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    assert!(claims(&w, &id).is_empty(), "the taker never publishes x so");
}

/// A taker who sold LTR for 0.01 ETH, with the maker's ETH lock deep on both sources: its next
/// step claims. Returns the swap id and the maker's lock id.
fn taker_ready_to_claim(w: &World) -> ([u8; 16], [u8; 32]) {
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let need = w.taker.gas_needed(&id).unwrap().eth_needed;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = need);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    let p = w
        .taker_store
        .get(&id)
        .unwrap()
        .unwrap()
        .terms()
        .unwrap()
        .eth_lock(&[]);
    let lid = lock_id(31_337, &CONTRACT, &p);
    w.ltr.mine(2).unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            let blk = st.blocks[&95];
            st.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
            st.status.insert(lid, Status::Locked);
        });
    }
    w.clock.set(T0 + 60);
    (id, lid)
}

fn claims(w: &World, id: &[u8; 16]) -> Vec<crate::eth::record::EthTx> {
    w.taker_store
        .get(id)
        .unwrap()
        .unwrap()
        .eth_txs
        .into_iter()
        .filter(|t| t.kind == crate::eth::record::EthTxKind::Claim)
        .collect()
}

/// Review E, H2: one operator answering a huge gas estimate must not get a claim signed with a
/// gas limit the swap address cannot pay (honest nodes refuse it, the liar leaks x).
#[test]
fn one_source_cannot_inflate_the_claims_gas() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    w.a.with(|st| st.gas = 20_000_000);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let c = claims(&w, &id);
    assert_eq!(c.len(), 1);
    assert!(
        c[0].gas_limit <= 2 * crate::eth::contract::CLAIM_GAS,
        "gas limit {}",
        c[0].gas_limit
    );
}

/// Review E, H2: an estimate above the cap, or a claim the swap address cannot pay for, is never
/// signed: nothing reveals x until it can be mined.
#[test]
fn no_claim_is_sent_that_cannot_be_mined() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    for s in [&w.a, &w.b] {
        s.with(|st| st.gas = 20_000_000);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    assert_eq!(claims(&w, &id).len(), 0, "estimate above the cap");
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.gas = 60_000;
            st.balance = 1_000;
        });
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    assert_eq!(claims(&w, &id).len(), 0, "the address cannot pay the gas");
    assert!(w.a.with(|s| s.sent.is_empty()) && w.b.with(|s| s.sent.is_empty()));
}

/// Review E, H2: a claim that never mines (the maker refunds its ETH after T2) leaves the taker's
/// LTR refund due: the swap goes to `RefundPending`, never `Abandoned`.
#[test]
fn a_stuck_claim_never_strands_the_takers_refund() {
    let w = world();
    let (id, lid) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.status.insert(lid, Status::Refunded);
        });
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::RefundPending);
}

/// Review E, M1: with two operators, one answering a base fee of 0 must not price the claim at
/// the tip alone: claims and refunds take the higher of the two.
#[test]
fn a_claim_is_priced_at_the_higher_of_two_base_fees() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    let gwei = 1_000_000_000u128;
    w.a.with(|st| {
        for b in st.blocks.values_mut() {
            b.base_fee = 0;
        }
    });
    w.b.with(|st| {
        for b in st.blocks.values_mut() {
            b.base_fee = 2 * gwei;
        }
    });
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let c = claims(&w, &id);
    assert!(c[0].max_fee >= 2 * 2 * gwei, "max fee {}", c[0].max_fee);
}

/// Review E, M1: a receipt read that fails on one operator must not stop the pending claim from
/// being sent again (and bumped).
#[test]
fn a_failed_receipt_read_does_not_stop_the_rebroadcast() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let sent = w.a.with(|s| s.sent.len());
    w.b.with(|st| st.receipts_fail = true);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    assert!(
        w.a.with(|s| s.sent.len()) > sent,
        "the pending claim was sent again"
    );
}

/// Review E, M2: operators that cap `eth_getLogs` at 100 blocks still show the maker's lock: the
/// engine reads from the swap's own starting block, in windows.
#[test]
fn locks_are_found_through_a_capped_log_range() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let need = w.taker.gas_needed(&id).unwrap().eth_needed;
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.balance = need;
            st.max_log_range = Some(100);
        });
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    w.ltr.mine(2).unwrap();
    w.eth_to(160);
    let p = w
        .taker_store
        .get(&id)
        .unwrap()
        .unwrap()
        .terms()
        .unwrap()
        .eth_lock(&[]);
    let lid = lock_id(31_337, &CONTRACT, &p);
    for s in [&w.a, &w.b] {
        s.with(|st| {
            let blk = st.blocks[&150];
            st.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
            st.status.insert(lid, Status::Locked);
        });
    }
    assert_eq!(
        w.taker.step(&id).unwrap(),
        State::Claiming,
        "the lock was found"
    );
}

/// Review E, M4: when the contract could not pay a claim or refund (a paused token, a blocked
/// address), it credits `owed`. The engine withdraws it before sending the swap address's coins on.
#[test]
fn what_the_contract_owes_is_withdrawn_before_the_sending_on() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    rec.state = State::Done;
    rec.sweep_to = Some([0x77; 20]);
    rec.eth_lock = Some(rec.terms().unwrap().eth_lock(&[]));
    rec.version = 1;
    w.taker_store.put(&rec).unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.balance = WEI;
            st.owed = WEI / 2;
        });
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Done);
    let kinds = |w: &World| -> Vec<crate::eth::record::EthTxKind> {
        w.taker_store
            .get(&id)
            .unwrap()
            .unwrap()
            .eth_txs
            .iter()
            .map(|t| t.kind)
            .collect()
    };
    assert_eq!(
        kinds(&w),
        [crate::eth::record::EthTxKind::Withdraw],
        "withdraw first, nothing sent on yet"
    );
    // Withdrawn (mined, nothing owed any more): now the coins go on.
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.owed = 0;
            st.nonce = 1;
        });
    }
    w.taker.step(&id).unwrap();
    assert_eq!(
        kinds(&w),
        [
            crate::eth::record::EthTxKind::Withdraw,
            crate::eth::record::EthTxKind::Sweep
        ]
    );
}

/// Review E, L2: an estimate that makes the transfer cost more than the balance must not mark the
/// swap swept while a plain transfer could still send the ETH on: it is reported and tried again.
#[test]
fn an_inflated_estimate_never_leaves_eth_behind_silently() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    rec.state = State::Abandoned;
    rec.sweep_to = Some([0x77; 20]);
    rec.version = 1;
    w.taker_store.put(&rec).unwrap();
    // 99,000 gas for a plain transfer (a plain one takes 21,000); the address holds more than a
    // plain transfer's gas but less than the inflated one's.
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.gas = 99_000;
            st.balance = 100_000_000_000_000;
        });
    }
    w.taker.step(&id).unwrap();
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(!rec.swept, "the ETH did not go on: not swept");
    assert!(
        rec.attention.iter().any(|a| a.contains("stay")),
        "{:?}",
        rec.attention
    );
}

// ---------------------------------------------------------------------------------------------
// Fees of the Lataris side (`lataris::bump`).
// ---------------------------------------------------------------------------------------------

use crate::clock::Clock;
use crate::lataris::bump::{BumpAction, LtrTxKind};

/// One Lataris block `secs` after the clock, the clock with it.
fn ltr_block(w: &World, secs: u64) {
    let t = w.clock.now() + secs;
    w.clock.set(t);
    w.ltr.set_time(t).unwrap();
    w.ltr.mine(1).unwrap();
}

fn ltr_actions(store: &EvmMemStore, id: &[u8; 16]) -> Vec<(LtrTxKind, BumpAction)> {
    store
        .get(id)
        .unwrap()
        .unwrap()
        .ltr_fees
        .bumps
        .iter()
        .map(|b| (b.kind, b.action))
        .collect()
}

/// The maker's claim of the taker's LTR (x read from the Ethereum claim), stuck in a fee spike, is
/// replaced and confirms before T1, when the taker's LTR refund would open.
#[test]
fn a_stuck_ltr_claim_of_the_maker_is_replaced_before_t1() {
    let w = world();
    let (id, _, lid) = maker_locked_eth(&w);
    let n = w.taker_store.get(&id).unwrap().unwrap().n;
    let x = *SwapKeys::from_seed(&[11; 64], NETS)
        .unwrap()
        .preimage(n)
        .unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.status.insert(lid, Status::Claimed);
            let top = *st.blocks.keys().next_back().unwrap();
            let blk = st.blocks[&top];
            st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
        });
    }
    assert_eq!(w.maker.step(&id).unwrap(), State::Claiming);
    w.ltr.set_mining_floor(3).unwrap();
    w.ltr.set_fee_rate(3).unwrap();
    let t1 = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap().t1;
    let mut state = State::Claiming;
    for _ in 0..40 {
        ltr_block(&w, 900);
        state = w.maker.step(&id).unwrap();
        if state == State::Done {
            break;
        }
    }
    assert_eq!(state, State::Done);
    assert!(w.ltr.tip().unwrap().mtp < t1, "confirmed before T1");
    assert_eq!(
        ltr_actions(&w.maker_store, &id),
        vec![
            (LtrTxKind::Claim, BumpAction::Rebroadcast),
            (LtrTxKind::Claim, BumpAction::Replaced)
        ]
    );
}

/// The taker sold LTR and the maker never locked: its refund at T1, stuck in a fee spike, is
/// replaced and confirms before T1 + R.
#[test]
fn a_stuck_ltr_refund_of_the_taker_is_replaced_before_t1_plus_r() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let need = w.taker.gas_needed(&id).unwrap().eth_needed;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = need);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    w.ltr.mine(2).unwrap();
    w.ltr.set_mining_floor(3).unwrap();
    let t1 = w.taker_store.get(&id).unwrap().unwrap().terms().unwrap().t1;
    w.ltr.mine_until_mtp_above(t1).unwrap();
    w.clock.set(w.ltr.tip().unwrap().time + 1);
    assert_eq!(w.taker.step(&id).unwrap(), State::Refunding);
    w.ltr.set_fee_rate(3).unwrap();
    let mut state = State::Refunding;
    for _ in 0..40 {
        ltr_block(&w, 600);
        state = w.taker.step(&id).unwrap();
        if state == State::Refunded {
            break;
        }
    }
    assert_eq!(state, State::Refunded);
    assert!(
        w.ltr.tip().unwrap().mtp < t1 + 3_600,
        "confirmed before T1 + R"
    );
    assert_eq!(
        ltr_actions(&w.taker_store, &id),
        vec![
            (LtrTxKind::Refund, BumpAction::Rebroadcast),
            (LtrTxKind::Refund, BumpAction::Replaced)
        ]
    );
}

#[test]
fn an_unpaid_acceptance_is_dropped_shortly_after_fund_by() {
    for (direction, amount) in [(EvmDirection::SellLtr, LTR), (EvmDirection::BuyLtr, WEI)] {
        let w = world();
        let id = w.accept(Asset::Eth, direction, amount);
        let t = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap();
        w.clock.set(t.fund_by + crate::engine::FUND_GRACE);
        assert_eq!(w.maker.step(&id).unwrap(), State::Accepted, "{direction:?}");
        w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 1);
        assert!(w.clock.now() < t.lock_by);
        assert_eq!(
            w.maker.step(&id).unwrap(),
            State::Abandoned,
            "{direction:?}"
        );
    }
    // A lock of the swap on the chain keeps it, under K confirmations; so does a silent source.
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let t = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap();
    taker_eth_lock(&w, &id, 100, &[&w.a, &w.b]);
    w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 60);
    assert_eq!(
        w.maker.step(&id).unwrap(),
        State::Accepted,
        "a lock is there"
    );
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let t = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap();
    w.a.with(|st| st.down = true);
    w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 60);
    assert_ne!(
        w.maker_store.get(&id).unwrap().unwrap().state,
        State::Abandoned,
        "before"
    );
    let _ = w.maker.step(&id);
    assert_eq!(
        w.maker_store.get(&id).unwrap().unwrap().state,
        State::Accepted,
        "the maker's node does not answer: not dropped"
    );
}

#[test]
fn new_swaps_are_refused_on_main_whatever_the_deployment() {
    // Even with a deployment set by hand, a maker on main quotes and accepts nothing, and a taker
    // asks no maker (`check_main_open`).
    let nets = SwapNetworks {
        lataris: Network::Main,
        bitcoin: BtcNetwork::Main,
    };
    let genesis = *ltr_wallet::genesis_hash(Network::Main).as_bytes();
    let ltr = SimLataris::new(genesis, T0 - 12 * 60, 60);
    ltr.mine(12).unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 5));
    let a = Arc::new(FakeSource::new("a", 1, CODE, 100, T0 - 1_200));
    let mut dep = deployment();
    dep.network = EvmNetwork::Mainnet;
    dep.tokens = vec![(Asset::Usdc, crate::eth::MAINNET_USDC)];
    let maker = EvmEngine::new_unpinned(EvmEngineParts {
        keys: SwapKeys::from_seed(&[22; 64], nets).unwrap(),
        eth_keys: EthKeys::from_seed(&[22; 64]).unwrap(),
        counter: Arc::new(MemStore::default()),
        store: Arc::new(EvmMemStore::default()),
        eth: Arc::new(EthQuorum::own_node(a, dep)),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock,
    });
    for direction in [EvmDirection::SellLtr, EvmDirection::BuyLtr] {
        let pair = EvmPair {
            asset: Asset::Eth,
            direction,
        };
        match maker.maker_quote(pair, LTR, WEI, 60) {
            Err(crate::SwapError::Refused(why)) => assert!(why.contains("main network"), "{why}"),
            other => panic!("not refused: {:?}", other.map(|_| ())),
        }
    }
}

/// The maker's ETH refund is final only once it is in the decisive block: until then a
/// reorganisation that puts the taker's late claim in its place leads the maker to x and its
/// claim of the taker's LTR.
#[test]
fn an_eth_refund_is_final_only_at_the_decisive_block() {
    let w = world();
    let (id, _, lid) = maker_locked_eth(&w);
    let n = w.taker_store.get(&id).unwrap().unwrap().n;
    let x = *SwapKeys::from_seed(&[11; 64], NETS)
        .unwrap()
        .preimage(n)
        .unwrap();
    let mut rec = w.maker_store.get(&id).unwrap().unwrap();
    rec.state = State::Refunding;
    rec.version += 1;
    w.maker_store.put(&rec).unwrap();
    // The refund is in the tip block (100); the decisive block (K = 2 on this network) is 99.
    w.a.with(|st| {
        st.status.insert(lid, Status::Refunded);
        st.status_before.insert(lid, (100, Status::Locked));
    });
    assert_eq!(
        w.maker.step(&id).unwrap(),
        State::Refunding,
        "one block deep is not final"
    );
    // A reorganisation: the taker's claim, not the refund.
    w.a.with(|st| {
        st.status.insert(lid, Status::Claimed);
        st.status_before.remove(&lid);
        let blk = st.blocks[&100];
        st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
    });
    assert_eq!(w.maker.step(&id).unwrap(), State::Claiming);
    assert_eq!(w.maker_store.get(&id).unwrap().unwrap().preimage, Some(x));

    // Without the reorganisation the refund becomes final once the decisive block holds it.
    let w = world();
    let (id, _, lid) = maker_locked_eth(&w);
    let mut rec = w.maker_store.get(&id).unwrap().unwrap();
    rec.state = State::Refunding;
    rec.version += 1;
    w.maker_store.put(&rec).unwrap();
    w.a.with(|st| {
        st.status.insert(lid, Status::Refunded);
        st.status_before.insert(lid, (100, Status::Locked));
    });
    assert_eq!(w.maker.step(&id).unwrap(), State::Refunding);
    w.eth_to(101);
    assert_eq!(w.maker.step(&id).unwrap(), State::Refunded);
}
