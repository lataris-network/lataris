//! The engine of Ethereum pairs against scripted Ethereum sources and the in-memory Lataris
//! chain: acceptance, the gas check, `fund_by`, the maker's depth and agreement rules. Whole swaps
//! run against the real contract on anvil (`bins/ltr-maker/tests/evm_swap_e2e.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod anything;
mod first;
mod gas;
mod indices;
mod operators;
mod table;
mod taken;
mod turns;
mod watching;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use ltr_primitives::Network;

use crate::clock::ManualClock;
use crate::engine::tests::Ends;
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
use crate::lataris::sim::SimLataris;
use crate::lataris::{LatarisChain, SpecTreeRules};
use crate::net::{BtcNetwork, SwapNetworks};
use crate::record::State;
use crate::rounds::NeverStill;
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
    // A maker's service that runs all the time; a taker keeps no note of that.
    let e = if wallet == "maker" {
        e.with_rounds(NeverStill::new(clock.clone(), Arc::new(ltr.wallet(wallet))))
    } else {
        e
    };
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

/// The taker's secret of swap `id`.
fn taker_x(w: &World, id: &[u8; 16]) -> [u8; 32] {
    let rec = w.taker_store.get(id).unwrap().unwrap();
    let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
    let h = rec.terms().unwrap().hash_lock;
    *keys.evm_preimage(rec.n, &h).unwrap()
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

/// The kit's records, which outlive the process that ends at `at`.
struct Ending {
    kept: Arc<EvmMemStore>,
    at: Ends,
    named: AtomicBool,
}

impl EvmSwapStore for Ending {
    fn put(&self, r: &crate::eth::record::EvmSwapRecord) -> crate::Result<()> {
        if r.ltr_lock.is_none() {
            return self.kept.put(r);
        }
        self.at.write(&self.named, || self.kept.put(r))
    }
    fn get(&self, id: &[u8; 16]) -> crate::Result<Option<crate::eth::record::EvmSwapRecord>> {
        self.kept.get(id)
    }
    fn list(&self) -> crate::Result<Vec<crate::eth::record::EvmSwapRecord>> {
        self.kept.list()
    }
    fn unread(&self) -> crate::Result<Vec<crate::store::Unread>> {
        self.kept.unread()
    }
}

/// As on a Bitcoin pair: the maker's LTR lock is written down before it is sent, and one is made
/// wherever the kit ends in between.
#[test]
fn a_restart_while_the_maker_locks_ltr_makes_one_lock() {
    for at in Ends::ALL {
        let w = world();
        let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
        taker_eth_lock(&w, &id, 100, &[&w.a, &w.b]);
        w.eth_to(101);
        let root = w.maker_store.get(&id).unwrap().unwrap();
        let root = root.terms().unwrap().lataris_root;
        let maker = w.ltr.wallet("maker");
        let locks = || maker.find_tree_outputs(&root).unwrap();
        let ends = EvmEngine::new(EvmEngineParts {
            keys: SwapKeys::from_seed(&[22; 64], NETS).unwrap(),
            eth_keys: EthKeys::from_seed(&[22; 64]).unwrap(),
            counter: Arc::new(MemStore::default()),
            store: Arc::new(Ending {
                kept: w.maker_store.clone(),
                at,
                named: AtomicBool::new(false),
            }),
            eth: Arc::new(EthQuorum::own_node(w.a.clone(), deployment())),
            ltr: Arc::new(w.ltr.wallet("maker")),
            rules: Arc::new(SpecTreeRules),
            clock: w.clock.clone(),
        })
        .unwrap()
        .with_rounds(NeverStill::new(
            w.clock.clone(),
            Arc::new(w.ltr.wallet("maker")),
        ));
        ends.step(&id).unwrap_err();
        assert_eq!(
            locks().len(),
            usize::from(at == Ends::AfterTheSend),
            "{at:?}"
        );
        let written = w.maker_store.get(&id).unwrap().unwrap().ltr_lock;
        assert_eq!(written.is_some(), at != Ends::BeforeTheRecord);

        // The kit starts again on the same records.
        assert_eq!(w.maker.step(&id).unwrap(), State::Locked);
        w.ltr.mine(1).unwrap();
        assert_eq!(w.maker.step(&id).unwrap(), State::Locked);
        assert_eq!(locks().len(), 1, "{at:?}");
        let rec = w.maker_store.get(&id).unwrap().unwrap();
        assert!(
            written.is_none() || rec.ltr_lock == written,
            "the same transaction"
        );
        assert_eq!(rec.ltr_outpoint, Some(locks()[0].outpoint));
    }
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
    let paused = Arc::new(AtomicBool::new(true));
    let p = paused.clone();
    let m = Arc::try_unwrap(w.maker)
        .ok()
        .unwrap()
        .with_pause(Arc::new(move || {
            p.load(std::sync::atomic::Ordering::SeqCst)
        }));
    assert!(m.maker_quote(pair, LTR, WEI, 60).is_err(), "paused");
}

/// A paused maker accepts nothing and gives no lock, also not for a swap it accepted before.
#[test]
fn a_paused_maker_accepts_and_locks_nothing() {
    for paused in [false, true] {
        let w = world();
        let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
        taker_eth_lock(&w, &id, 100, &[&w.a, &w.b]);
        w.eth_to(103);
        let maker = maker_with(&w, vec![w.a.clone(), w.b.clone()], &w.maker_store)
            .with_pause(Arc::new(move || paused));
        // The taker has paid: watched until it has its lock back.
        let wants = if paused {
            State::Watching
        } else {
            State::Locked
        };
        assert_eq!(maker.step(&id).unwrap(), wants);
        let rec = w.maker_store.get(&id).unwrap().unwrap();
        assert_eq!(rec.ltr_lock.is_none(), paused);

        let pair = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::SellLtr,
        };
        let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
        let taken = maker.maker_accept(&EvmAcceptRequest {
            quote: w.maker.maker_quote(pair, LTR, WEI, 60).unwrap(),
            hash_lock: hex::encode([9u8; 32]),
            taker_ltr_pk: hex::encode(keys.lataris_key(0).unwrap().public_key().as_bytes()),
            taker_eth: [5; 20],
        });
        assert_eq!(taken.is_err(), paused, "{taken:?}");
    }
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

/// The chain reads of an acceptance can take minutes: the quote's end is looked at again before the
/// maker signs. Nothing is stored after it, and no key index is used.
#[test]
fn a_quote_that_ends_during_the_acceptance_binds_nothing() {
    let w = world();
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
    let ask = || EvmAcceptRequest {
        quote: w.maker.maker_quote(pair, LTR, WEI, 60).unwrap(),
        hash_lock: hex::encode([9u8; 32]),
        taker_ltr_pk: hex::encode(keys.lataris_key(0).unwrap().public_key().as_bytes()),
        taker_eth: [5; 20],
    };
    let ends = |req: &EvmAcceptRequest| {
        crate::eth::terms::EvmQuote::decode(&req.quote.bytes)
            .unwrap()
            .expires
    };
    let late = ask();
    let prepared = w.maker.maker_prepare(&late).unwrap();
    w.clock.set(ends(&late) + 1);
    let e = w.maker.maker_commit(prepared).unwrap_err().to_string();
    assert!(e.contains("the quote has expired"), "{e}");
    assert_eq!(w.maker_store.list().unwrap(), []);
    // In its last second it still counts.
    let last = ask();
    let prepared = w.maker.maker_prepare(&last).unwrap();
    w.clock.set(ends(&last));
    w.maker.maker_commit(prepared).unwrap();
    let all = w.maker_store.list().unwrap();
    assert_eq!((all.len(), all[0].n), (1, 0), "no index was used before");
}

/// The taker showed x with a claim that was not mined, the maker took the LTR with it, and T1 came: the
/// swap, its state then, and its Ethereum lock, still open.
fn ltr_taken_after_t1(w: &World, state: State) -> ([u8; 16], [u8; 32]) {
    let (id, lid) = taker_ready_to_claim(w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let x = taker_x(w, &id);
    let mut maker = w.maker_store.get(&id).unwrap().unwrap();
    let terms = maker.terms().unwrap();
    w.maker.maker_claim_c1(&mut maker, &terms, x).unwrap();
    w.ltr.mine(1).unwrap();
    w.ltr.mine_until_mtp_above(terms.t1 + 1).unwrap();
    w.eth_to((terms.t1 + 1_200 - T0) / 12 + 5);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    rec.version += 1;
    rec.state = state;
    w.taker_store.put(&rec).unwrap();
    (id, lid)
}

/// Then there is nothing to refund and the claim is all that is left: it goes on, round after round, and the
/// swap ends once the claim is final.
#[test]
fn a_claim_goes_on_after_t1_once_the_ltr_are_taken() {
    for state in [State::Claiming, State::RefundPending] {
        let w = world();
        let (id, lid) = ltr_taken_after_t1(&w, state);
        assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
        assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
        let notes = w.taker_store.get(&id).unwrap().unwrap().log.len();
        for s in [&w.a, &w.b] {
            new_raws(s);
        }
        for _ in 0..20 {
            assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
        }
        assert!(!new_raws(&w.a).is_empty() && !new_raws(&w.b).is_empty());
        let after = w.taker_store.get(&id).unwrap().unwrap().log.len();
        assert_eq!(after, notes, "nothing changes from round to round");
        for s in [&w.a, &w.b] {
            s.with(|s| s.status.insert(lid, Status::Claimed));
        }
        assert_eq!(w.taker.step(&id).unwrap(), State::Done);
    }
}

/// The same, and one operator is down, or hides that the lock is open: the swap does not end while the other
/// still shows it, and the claim goes through that one.
#[test]
fn no_operator_ends_a_claim_that_is_still_open() {
    let answers = [None, Some(Status::Claimed), Some(Status::Refunded)];
    for (says, state) in answers
        .into_iter()
        .flat_map(|a| [State::Claiming, State::RefundPending, State::Locked].map(|s| (a, s)))
    {
        let w = world();
        let (id, lid) = ltr_taken_after_t1(&w, state);
        if state == State::Locked {
            // As a restore from the words leaves it: it knows of no claim.
            let mut rec = w.taker_store.get(&id).unwrap().unwrap();
            rec.version += 1;
            rec.restored = true;
            rec.eth_txs.clear();
            w.taker_store.put(&rec).unwrap();
        }
        new_raws(&w.a);
        w.b.with(|s| match says {
            None => s.down = true,
            Some(status) => {
                s.status.insert(lid, status);
            }
        });
        for _ in 0..3 {
            let state = w.taker.step(&id).unwrap();
            assert!(!state.is_final(), "{says:?}: {state:?}");
        }
        assert!(!new_raws(&w.a).is_empty(), "{says:?}: the claim is sent");
        // Both show it refunded: that is the end once it is final.
        w.b.with(|s| s.down = false);
        for s in [&w.a, &w.b] {
            s.with(|s| {
                let top = *s.blocks.keys().next_back().unwrap();
                s.status_before.insert(lid, (top, Status::Locked));
                s.status.insert(lid, Status::Refunded);
            });
        }
        assert!(!w.taker.step(&id).unwrap().is_final(), "{says:?}");
        for s in [&w.a, &w.b] {
            s.with(|s| s.status_before.clear());
        }
        assert!(w.taker.step(&id).unwrap().is_final(), "{says:?}");
    }
}

/// The maker's claim is not mined yet when the taker's refund (after T1) shows at the tip: a reorganisation
/// can still take that back, so the swap goes on until the refund is final, and claims again if it is
/// gone.
#[test]
fn a_refund_ends_the_makers_claim_only_once_it_is_final() {
    let w = world();
    let (id, maker, store, lid) = maker_claims_eth(&w);
    let on_both = |f: fn(&mut crate::eth::fake::FakeState, [u8; 32], u64)| {
        for s in [&w.a, &w.b] {
            s.with(|s| {
                let top = *s.blocks.keys().next_back().unwrap();
                f(s, lid, top);
            });
        }
    };
    assert_eq!(maker.step(&id).unwrap(), State::Claiming);
    on_both(|s, lid, top| {
        s.status_before.insert(lid, (top, Status::Locked));
        s.status.insert(lid, Status::Refunded);
    });
    assert_eq!(maker.step(&id).unwrap(), State::Claiming);
    let notes = store.get(&id).unwrap().unwrap().attention;
    assert!(
        notes.iter().any(|a| a.contains("not final yet")),
        "{notes:?}"
    );
    on_both(|s, lid, _| {
        s.status.insert(lid, Status::Locked);
        s.sent.clear();
    });
    later(&w, 60);
    assert_eq!(maker.step(&id).unwrap(), State::Claiming);
    assert!(w.a.with(|s| !s.sent.is_empty()), "claimed again");
    on_both(|s, lid, _| {
        s.status_before.clear();
        s.status.insert(lid, Status::Refunded);
    });
    assert_eq!(maker.step(&id).unwrap(), State::Abandoned);
}

/// A wallet restored from its words, and one operator hides its lock of ETH: the other's word is not enough to
/// rebuild the swap, but the restore says that something may be missing, and by whom. It is complete
/// once both show it. A lock that an operator made up, whose memo is not this wallet's, says nothing.
#[test]
fn a_restore_says_that_one_operator_shows_more() {
    for (shown, made_up) in [
        ([true, false], false),
        ([false, true], false),
        ([true, false], true),
    ] {
        let w = world();
        let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
        for s in [&w.a, &w.b] {
            s.with(|s| s.balance = 1_000 * WEI);
        }
        assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
        let rec = w.taker_store.get(&id).unwrap().unwrap();
        let mut p = rec.eth_lock.unwrap();
        let mut memo = rec.eth_memo;
        if made_up {
            memo[6] ^= 1;
            p.memo_hash = crate::eth::contract::memo_hash(&memo);
        }
        let lid = lock_id(31_337, &CONTRACT, &p);
        let show = |s: &Arc<FakeSource>| {
            s.with(|s| {
                let b = s.blocks[&95];
                s.logs.push(locked_log(CONTRACT, lid, &p, &memo, &b));
                s.status.insert(lid, Status::Locked);
                s.nonces.insert(p.refund_to, 1);
            });
        };
        for s in [&w.a, &w.b] {
            s.with(|s| s.balance = 0);
        }
        let by: Vec<_> = [&w.a, &w.b].into_iter().zip(shown).collect();
        for (s, _) in by.iter().filter(|(_, on)| *on) {
            show(s);
        }
        let sources = [w.a.clone() as Arc<dyn EthSource>, w.b.clone()].to_vec();
        let q = EthQuorum::new(sources, deployment()).unwrap();
        let (fresh, _) = engine(11, q, &w.ltr, "taker", &w.clock);
        let gap = crate::engine::restore::GAP;
        let r = fresh.restore(gap).unwrap();
        assert_eq!(r.restored.len(), 0);
        let name = if shown[0] { "a" } else { "b" };
        let says: &[&str] = if made_up { &[] } else { &[name] };
        assert_eq!(r.incomplete, says);
        for (s, _) in by.iter().filter(|(_, on)| !*on) {
            show(s);
        }
        let r = fresh.restore(gap).unwrap();
        assert_eq!(
            (r.restored.len(), r.incomplete.len()),
            (usize::from(!made_up), 0)
        );
    }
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
    restored_from(w, &id, amounts)
}

fn restored_from(
    w: &World,
    id: &[u8; 16],
    amounts: &[u128],
) -> (EvmEngine, Arc<EvmMemStore>, [u8; 16]) {
    let need = w.taker.gas_needed(id).unwrap().eth_needed;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = need);
    }
    assert_eq!(w.taker.step(id).unwrap(), State::Locked);
    w.ltr.mine(2).unwrap();
    let t = w.taker_store.get(id).unwrap().unwrap().terms().unwrap();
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
    // scan would never meet its empty indices.
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = 0);
    }
    let (fresh, store) = engine(11, q, &w.ltr, "taker", &w.clock);
    let report = fresh.restore(crate::engine::restore::GAP).unwrap();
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

/// As for the Bitcoin pairs: a restored swap shows the amount it found and reveals nothing until
/// the user confirms it.
#[test]
fn a_restored_swap_claims_eth_only_once_its_amount_is_confirmed() {
    let w = world();
    let least = crate::eth::engine::restore::min_restored_lock(Asset::Eth);
    let (fresh, store, rid) = restored_seller(&w, &[least]);
    w.clock.set(T0 + 60);
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = WEI);
    }
    let unsent = |w: &World| w.a.with(|s| s.sent.is_empty()) && w.b.with(|s| s.sent.is_empty());
    assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
    let rec = store.get(&rid).unwrap().unwrap();
    assert!(
        rec.attention
            .iter()
            .any(|a| a.contains("confirm the amount")),
        "{:?}",
        rec.attention
    );
    assert_eq!(rec.terms().unwrap().amount_c2, least);
    assert!(
        fresh.confirm_restored(&rid, least + 1).is_err(),
        "not what it is"
    );
    assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
    assert!(unsent(&w), "x stays here");
    // The confirmation is kept in the record.
    fresh.confirm_restored(&rid, least).unwrap();
    let rec = store.get(&rid).unwrap().unwrap();
    let json = serde_json::to_string(&rec).unwrap();
    assert_eq!(
        serde_json::from_str::<crate::eth::record::EvmSwapRecord>(&json).unwrap(),
        rec
    );
    assert_eq!(rec.confirmed_amount, Some(least));
    assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
    assert!(!unsent(&w));
}

/// The taker of `w` locked ETH and the maker locked `amount` base units of LTR for it; then the taker's device
/// was wiped. A fresh engine on the same words after its restore, its store, the swap's id and the
/// Ethereum lock's.
fn restored_buyer(w: &World, amount: u64) -> (EvmEngine, Arc<EvmMemStore>, [u8; 16], [u8; 32]) {
    use crate::lataris::LatarisChain as _;
    let id = buyer_locked(w);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    let (p, memo) = (rec.eth_lock.unwrap(), rec.eth_memo.clone());
    let t = rec.terms().unwrap();
    let lid = lock_id(31_337, &CONTRACT, &p);
    for s in [&w.a, &w.b] {
        s.with(|st| {
            let blk = st.blocks[&95];
            st.logs.push(locked_log(CONTRACT, lid, &p, &memo, &blk));
            st.status.insert(lid, Status::Locked);
            st.balance = 0;
            st.nonces.insert(p.refund_to, 1);
        });
    }
    let maker = w.ltr.wallet("maker");
    let tx = maker
        .build_fund_tree(&t.lataris_root, amount, None)
        .unwrap();
    maker.broadcast(&tx).unwrap();
    w.ltr.mine(4).unwrap();
    let sources = vec![
        w.a.clone() as Arc<dyn EthSource>,
        w.b.clone() as Arc<dyn EthSource>,
    ];
    let q = EthQuorum::new(sources, deployment()).unwrap();
    let (fresh, store) = engine(11, q, &w.ltr, "taker", &w.clock);
    let rid = fresh.restore(crate::engine::restore::GAP).unwrap().restored[0];
    (fresh, store, rid, lid)
}

/// The taker showed x before its device was wiped, and the maker took its side with it: the restored wallet
/// does not end the swap while the maker's lock is open, also if only one operator shows that one. It claims it,
/// with no amount to confirm: x hides nothing any more.
#[test]
fn a_restored_taker_claims_what_is_open_once_the_maker_has_x() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let (fresh, store, rid) = restored_from(&w, &id, &[]);
    let mut maker = w.maker_store.get(&id).unwrap().unwrap();
    let t = maker.terms().unwrap();
    let x = taker_x(&w, &id);
    w.maker.maker_claim_c1(&mut maker, &t, x).unwrap();
    w.ltr.mine(1).unwrap();
    let p = t.eth_lock(&[]);
    let lid = lock_id(31_337, &CONTRACT, &p);
    w.a.with(|s| {
        let blk = s.blocks[&95];
        s.logs.push(locked_log(CONTRACT, lid, &p, &[], &blk));
        s.status.insert(lid, Status::Locked);
        s.balance = 1_000_000_000_000_000_000;
    });
    new_raws(&w.a);
    for _ in 0..3 {
        let _ = fresh.step(&rid);
        let state = store.get(&rid).unwrap().unwrap().state;
        assert_eq!(state, State::Claiming, "one operator hides the lock");
    }
    assert!(!new_raws(&w.a).is_empty(), "the claim is sent");

    let w = world();
    let least = crate::engine::restore::min_restored_lock(crate::chain::ChainId::Lataris);
    let (fresh, store, rid, lid) = restored_buyer(&w, least);
    for s in [&w.a, &w.b] {
        s.with(|s| s.status.insert(lid, Status::Claimed));
    }
    assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
    assert!(store.get(&rid).unwrap().unwrap().ltr_claim.is_some());
    w.ltr.mine(4).unwrap();
    assert_eq!(fresh.step(&rid).unwrap(), State::Done);
}

/// A wallet restored from its words after the maker took the ETH with x, the maker's LTR lock still open.
/// One operator that says the ETH lock is open, or gone, or nothing, does not keep it from claiming: x
/// shown by the other can only be real. The same once it waits for its refund. Without x one operator's
/// word that the lock is claimed neither claims nor ends anything.
#[test]
fn a_restored_buyer_claims_whatever_one_operator_says() {
    let least = crate::engine::restore::min_restored_lock(crate::chain::ChainId::Lataris);
    let lies = [
        None,
        Some(Status::Locked),
        Some(Status::None),
        Some(Status::Refunded),
    ];
    for state in [State::Locked, State::RefundPending] {
        for (lie, shown) in lies.into_iter().flat_map(|l| [(l, true), (l, false)]) {
            let w = world();
            let (fresh, store, rid, lid) = restored_buyer(&w, least);
            let mut rec = store.get(&rid).unwrap().unwrap();
            rec.state = state;
            rec.version += 1;
            store.put(&rec).unwrap();
            let h = rec.terms().unwrap().hash_lock;
            let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
            let x = *keys.evm_preimage(rec.n, &h).unwrap();
            w.a.with(|s| {
                let blk = *s.blocks.values().next_back().unwrap();
                if shown {
                    s.logs.push(claimed_log(CONTRACT, lid, x, &blk));
                }
                s.status.insert(lid, Status::Claimed);
            });
            w.b.with(|s| {
                s.down = lie.is_none();
                s.status.insert(lid, lie.unwrap_or(Status::Locked));
            });
            for _ in 0..2 {
                let _ = fresh.step(&rid);
                later(&w, 30);
            }
            let rec = store.get(&rid).unwrap().unwrap();
            let what = format!("{state:?}, {lie:?}, x shown: {shown}: {:?}", rec.log);
            assert_eq!(rec.ltr_claim.is_some(), shown, "{what}");
            let wanted = if shown { State::Claiming } else { state };
            assert_eq!(rec.state, wanted, "{what}");
        }
    }
}

/// The other direction: LTR found at the maker's tree are claimed only once confirmed, and
/// unconfirmed when too little time is left, the swap waits for its refund.
#[test]
fn a_restored_swap_claims_ltr_only_once_its_amount_is_confirmed() {
    for confirmed in [true, false] {
        let w = world();
        let least = crate::engine::restore::min_restored_lock(crate::chain::ChainId::Lataris);
        let (fresh, store, rid, _) = restored_buyer(&w, least);
        let t = store.get(&rid).unwrap().unwrap().terms().unwrap();
        assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
        let got = store.get(&rid).unwrap().unwrap();
        assert!(got.ltr_claim.is_none(), "x stays here");
        assert!(
            got.attention
                .iter()
                .any(|a| a.contains("confirm the amount")),
            "{:?}",
            got.attention
        );
        if confirmed {
            fresh.confirm_restored(&rid, u128::from(least)).unwrap();
            assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
        } else {
            w.ltr.mine_until_mtp_above(t.t2 - 1_800).unwrap();
            w.clock.set(w.ltr.tip().unwrap().time + 1);
            assert_eq!(fresh.step(&rid).unwrap(), State::RefundPending);
            assert!(fresh.confirm_restored(&rid, u128::from(least)).is_err());
            assert!(store.get(&rid).unwrap().unwrap().ltr_claim.is_none());
        }
    }
}

#[test]
fn one_source_showing_activity_everywhere_does_not_stall_a_restore() {
    let w = world();
    // Source b says every address has sent transactions and holds ETH.
    w.b.with(|st| {
        st.nonce = 5;
        st.balance = WEI;
    });
    let report = w.taker.restore(crate::engine::restore::GAP).unwrap();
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
    let x = taker_x(&w, &id);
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
        let x = taker_x(&w, &id);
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
    let (id, p, lid) = maker_locked_eth(&w);
    let (maker, store) = maker_with_two_operators(&w, &id);
    for s in [&w.a, &w.b] {
        s.with(|st| st.status.insert(lid, Status::Locked));
    }
    w.b.with(|st| st.reverts = true);
    let mut rec = store.get(&id).unwrap().unwrap();
    maker.claim_openly(&mut rec, &p, &[5; 32]).unwrap();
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

/// One operator's low gas estimate must not send the taker's claim with too little gas: it would run
/// out, show x and claim nothing.
#[test]
fn a_low_gas_estimate_cannot_make_the_takers_claim_run_out() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    w.a.with(|st| st.gas = 21_000);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let c = claims(&w, &id);
    assert!(
        c[0].gas_limit >= crate::eth::contract::CLAIM_GAS,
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

const GWEI: u128 = 1_000_000_000;

/// A maker with two operators who just learned x and has to claim the taker's 0.01 ETH: both show the lock
/// open and 0.1 ETH at the maker's address. Returns the swap, the maker, its store and the lock id.
fn maker_claims_eth(w: &World) -> ([u8; 16], EvmEngine, Arc<EvmMemStore>, [u8; 32]) {
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let p = taker_eth_lock(w, &id, 100, &[&w.a, &w.b]);
    let (maker, store) = maker_with_two_operators(w, &id);
    let mut rec = store.get(&id).unwrap().unwrap();
    rec.state = State::Locked;
    rec.eth_lock = Some(p);
    rec.preimage = Some(taker_x(w, &id));
    rec.version += 1;
    store.put(&rec).unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = 10 * WEI);
    }
    (id, maker, store, lock_id(31_337, &CONTRACT, &p))
}

/// The claims of `store`'s swap handed to `source`, as recorded, in the order sent.
fn claims_through(
    store: &EvmMemStore,
    id: &[u8; 16],
    source: &FakeSource,
) -> Vec<crate::eth::record::EthTx> {
    let all = store.get(id).unwrap().unwrap().eth_txs;
    source.with(|st| {
        st.sent
            .iter()
            .filter_map(|raw| all.iter().find(|t| t.raw == *raw).cloned())
            .filter(|t| t.kind == crate::eth::record::EthTxKind::Claim)
            .collect()
    })
}

fn later(w: &World, secs: u64) {
    w.clock.set(w.clock.now() + secs);
}

/// x is public: with exactly two operators, one that is down stops neither the maker's claim nor its
/// replacement at a higher fee. The swap still ends only on what both show.
#[test]
fn one_operator_down_does_not_stop_the_makers_claim() {
    for a_down in [true, false] {
        let w = world();
        let (id, maker, store, lid) = maker_claims_eth(&w);
        let (down, up) = if a_down { (&w.a, &w.b) } else { (&w.b, &w.a) };
        down.with(|st| st.down = true);
        assert_eq!(maker.step(&id).unwrap(), State::Claiming);
        let sent = claims_through(&store, &id, up);
        assert_eq!(
            sent.len(),
            1,
            "{:?}",
            store.get(&id).unwrap().unwrap().attention
        );
        assert_eq!(sent[0].gas_limit, crate::eth::contract::CLAIM_GAS);
        later(&w, 60);
        maker.step(&id).unwrap();
        let sent = claims_through(&store, &id, up);
        let (first, last) = (&sent[0], sent.last().unwrap());
        assert_eq!(last.nonce, first.nonce, "a replacement, not a second claim");
        assert!(last.max_fee > first.max_fee && last.priority > first.priority);
        up.with(|st| {
            st.status.insert(lid, Status::Claimed);
            st.nonce = 1;
        });
        assert_eq!(maker.step(&id).unwrap(), State::Claiming);
        assert_eq!(claims_through(&store, &id, up).len(), sent.len());
        w.eth_to(103);
        down.with(|st| {
            st.down = false;
            st.status.insert(lid, Status::Claimed);
            st.nonce = 1;
        });
        assert_eq!(maker.step(&id).unwrap(), State::Done);
    }
}

/// Whatever one operator answers, the other one gets a claim it can mine at a fair price: its own
/// nonce, a fee over its base fee, a cost the address pays, a tip near the one it suggests.
#[test]
fn one_operators_false_answers_spoil_only_its_own_claim() {
    type Lie = fn(&mut crate::eth::fake::FakeState);
    let lies: [(&str, Lie); 9] = [
        ("an empty address", |st| st.balance = 0),
        ("a rich address and a huge base fee", |st| {
            st.balance = u128::MAX;
            for b in st.blocks.values_mut() {
                b.base_fee = u128::MAX;
            }
        }),
        ("a rich address and a high base fee", |st| {
            st.balance = u128::MAX;
            for b in st.blocks.values_mut() {
                b.base_fee = 300 * GWEI;
            }
        }),
        ("a high base fee the address can pay", |st| {
            for b in st.blocks.values_mut() {
                b.base_fee = 300 * GWEI;
            }
        }),
        ("no base fee", |st| {
            for b in st.blocks.values_mut() {
                b.base_fee = 0;
            }
        }),
        ("a huge tip", |st| st.priority = u128::MAX),
        ("a nonce far ahead", |st| st.nonce = 900),
        ("a nonce long used", |st| st.nonce = 0),
        ("no such lock", |st| st.status.clear()),
    ];
    for (what, lie) in lies {
        for a_lies in [true, false] {
            let w = world();
            let (id, maker, store, _) = maker_claims_eth(&w);
            for s in [&w.a, &w.b] {
                s.with(|st| {
                    st.nonce = 3;
                    for b in st.blocks.values_mut() {
                        b.base_fee = 20 * GWEI;
                    }
                });
            }
            let (liar, honest) = if a_lies { (&w.a, &w.b) } else { (&w.b, &w.a) };
            liar.with(lie);
            for _ in 0..3 {
                maker.step(&id).unwrap();
                let sent = claims_through(&store, &id, honest);
                let c = sent.last().unwrap_or_else(|| panic!("{what}: no claim"));
                assert_eq!(c.nonce, 3, "{what}");
                assert!(c.max_fee >= 21 * GWEI, "{what}: {}", c.max_fee);
                assert!(
                    u128::from(c.gas_limit) * c.max_fee <= 10 * WEI,
                    "{what}: {}",
                    c.max_fee
                );
                assert!(
                    (GWEI..=8 * GWEI).contains(&c.priority),
                    "{what}: tip {}",
                    c.priority
                );
                later(&w, 60);
            }
        }
    }
}

/// Nodes replace a pending transaction only by one at least a tenth dearer in both fees. A taker has one
/// address for both operators: the one that names no base fee (and too small a balance for the fair
/// claim) gets a claim that cannot be mined at the same nonce. The fair one outbids it at every step, so
/// spreading the cheap one first keeps nothing out.
#[test]
fn a_cheap_claim_never_keeps_the_fair_one_out() {
    for (a_cheap, balance) in [
        (true, 10 * WEI),
        (false, 10 * WEI),
        (true, 500_000 * GWEI),
        (false, 500_000 * GWEI),
    ] {
        let w = world();
        let (id, _) = taker_ready_to_claim(&w);
        for s in [&w.a, &w.b] {
            s.with(|st| st.balance = 10 * WEI);
        }
        assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
        later(&w, 60);
        let (cheap, fair) = if a_cheap { (&w.a, &w.b) } else { (&w.b, &w.a) };
        base_fee(cheap, 0);
        base_fee(fair, 20 * GWEI);
        cheap.with(|st| st.balance = balance);
        let mut fair_ones = 0;
        let mut fees = Vec::new();
        for _ in 0..6 {
            w.taker.step(&id).unwrap();
            let low = claims_through(&w.taker_store, &id, cheap);
            let high = claims_through(&w.taker_store, &id, fair);
            let (low, high) = (low.last().unwrap(), high.last().unwrap());
            assert_eq!((low.nonce, low.from), (high.nonce, high.from));
            if low.max_fee < 20 * GWEI {
                fair_ones += 1;
                assert!(high.max_fee * 10 >= low.max_fee * 11);
                assert!(
                    high.priority * 10 >= low.priority * 11,
                    "{} over {}",
                    high.priority,
                    low.priority
                );
            }
            let before = fees.last().map_or((0, 0), |(f, t)| (*f, *t));
            // A version no node would take instead of the last is not signed.
            assert!(
                before == (high.max_fee, high.priority)
                    || (high.max_fee * 10 >= before.0 * 11 && high.priority * 10 >= before.1 * 11),
                "{high:?} over {before:?}"
            );
            fees.push((high.max_fee, high.priority));
            // It also names a high tip, as far as its cheap claim can offer one.
            cheap.with(|st| st.priority = 5 * GWEI);
            later(&w, 60);
        }
        assert!(fair_ones > 0);
        // (Until its tip is at the limit: no node takes a replacement that does not tip more too.)
        assert!(
            fees.windows(2).take(2).all(|f| f[1].0 > f[0].0),
            "the fair one is raised each time: {fees:?}"
        );
    }
}

/// An operator alone (the other is down) that never shows the claim mined, suggests a huge tip and
/// changes its nonce at will: the tip stays under a tenth of the amount. While the other one is
/// there, all it gets is signed for its own address, and the record keeps few of them.
#[test]
fn an_operator_can_neither_eat_the_claim_nor_touch_the_other_ones() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    w.a.with(|st| st.down = true);
    w.b.with(|st| {
        st.priority = u128::MAX;
        st.balance = u128::MAX;
    });
    for i in 0..600u64 {
        w.b.with(|st| st.nonce = i / 100);
        maker.step(&id).unwrap();
        later(&w, 60);
    }
    let sent = claims_through(&store, &id, &w.b);
    assert!(sent.len() > 1, "it is raised");
    for c in &sent {
        assert!(
            u128::from(c.gas_limit) * c.priority <= WEI / 10,
            "tip {}",
            c.priority
        );
        assert!(c.max_fee <= 1_000 * GWEI);
    }

    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    for i in 0..600u64 {
        w.b.with(|st| st.nonce = 5 + i);
        maker.step(&id).unwrap();
        later(&w, 60);
    }
    let rec = store.get(&id).unwrap().unwrap();
    let (own, theirs): (Vec<_>, Vec<_>) = rec
        .eth_txs
        .iter()
        .partition(|t| t.built_from.as_deref() == Some("a"));
    assert_eq!(theirs.len(), 64);
    assert!(rec.log.len() < 100, "{}", rec.log.len());
    let honest = claims_through(&store, &id, &w.a);
    assert!(!honest.is_empty() && honest.iter().all(|c| c.nonce == 0));
    let from = own[0].from;
    assert!(own.iter().all(|t| t.from == from && t.nonce == 0));
    assert!(theirs.iter().all(|t| t.from != from));
    w.b.with(|st| {
        let mine = |t: &&crate::eth::record::EthTx| st.sent.contains(&t.raw);
        assert_eq!(own.iter().copied().filter(mine).count(), 0);
    });
}

/// `w`'s taker after a restart with the wallet locked: its records, and no key.
fn restarted_locked(w: &World) -> EvmEngine {
    let q = EthQuorum::new(
        vec![
            w.a.clone() as Arc<dyn EthSource>,
            w.b.clone() as Arc<dyn EthSource>,
        ],
        deployment(),
    )
    .unwrap();
    EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::without_keys(NETS),
        eth_keys: EthKeys::without_keys(),
        counter: Arc::new(MemStore::default()),
        store: w.taker_store.clone(),
        eth: Arc::new(q),
        ltr: Arc::new(w.ltr.wallet("taker")),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap()
}

/// The transactions `s` was sent since the last look.
fn new_raws(s: &FakeSource) -> Vec<Vec<u8>> {
    s.with(|st| std::mem::take(&mut st.sent))
}

/// The wallet service restarts and the wallet stays locked: the claim sent before is sent again through
/// every operator for as long as it takes, and the swap ends once it is claimed.
#[test]
fn a_claim_goes_on_after_a_restart_with_the_wallet_locked() {
    let w = world();
    let (id, lid) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    later(&w, 60);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let made = claims(&w, &id);
    assert_eq!(made.len(), 2, "sent, and raised once");
    let raw = made[1].raw.clone();
    let locked = restarted_locked(&w);
    for minutes in 0..30 {
        for s in [&w.a, &w.b] {
            new_raws(s);
        }
        // One of them down does not stop it.
        w.b.with(|st| st.down = minutes == 7);
        assert!(locked.step(&id).is_ok() || minutes == 7);
        assert_eq!(
            new_raws(&w.a),
            std::slice::from_ref(&raw),
            "after {minutes} minutes"
        );
        later(&w, 60);
    }
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert!(
        rec.attention.iter().any(|a| a.contains("unlock")),
        "{:?}",
        rec.attention
    );
    // Where the address cannot pay the newest version, the one before it is sent.
    let paid = w.a.with(|st| {
        let first = u128::from(made[0].gas_limit) * made[0].max_fee;
        std::mem::replace(&mut st.balance, first)
    });
    new_raws(&w.b);
    assert_eq!(locked.step(&id).unwrap(), State::Claiming);
    assert_eq!(new_raws(&w.a), [made[0].raw.clone()]);
    assert_eq!(new_raws(&w.b), [raw]);
    w.a.with(|st| st.balance = paid);
    assert_eq!(claims(&w, &id).len(), 2, "no version was made");
    // Nor is one sent where its nonce is used, or once the lock is claimed.
    w.a.with(|st| st.nonce = 1);
    new_raws(&w.a);
    assert_eq!(locked.step(&id).unwrap(), State::Claiming);
    assert_eq!(new_raws(&w.a).len(), 0, "a used nonce");
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.status.insert(lid, Status::Claimed);
            st.nonce = 0;
        });
        new_raws(s);
    }
    assert_eq!(locked.step(&id).unwrap(), State::Done);
    assert_eq!(new_raws(&w.a).len(), 0, "claimed");
}

/// The same for the refund of an own lock.
#[test]
fn a_refund_goes_on_after_a_restart_with_the_wallet_locked() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let p = taker_eth_lock(&w, &id, 100, &[&w.a, &w.b]);
    let lid = lock_id(31_337, &CONTRACT, &p);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    let t1 = rec.terms().unwrap().t1;
    rec.version += 1;
    rec.state = State::RefundPending;
    rec.eth_lock = Some(p);
    w.taker_store.put(&rec).unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.balance = 10 * WEI;
            let top = st.blocks[&100];
            for (n, time) in [(101, t1 + 1), (102, t1 + 13)] {
                let b = crate::eth::rpc::Block {
                    number: n,
                    hash: block(n, 0xaa, 0).hash,
                    timestamp: time,
                    base_fee: top.base_fee,
                };
                st.blocks.insert(n, b);
            }
        });
    }
    w.clock.set(t1 + 20);
    assert_eq!(w.taker.step(&id).unwrap(), State::Refunding);
    let sent = new_raws(&w.a);
    assert_eq!(sent.len(), 1);
    let locked = restarted_locked(&w);
    for _ in 0..5 {
        assert_eq!(locked.step(&id).unwrap(), State::Refunding);
        assert_eq!(new_raws(&w.a), sent);
        later(&w, 60);
    }
    for s in [&w.a, &w.b] {
        s.with(|st| st.status.insert(lid, Status::Refunded));
    }
    assert_eq!(locked.step(&id).unwrap(), State::Refunded);
}

/// The gas of a claim, to say what a tip costs.
const CLAIM_GAS_WEI: u128 = crate::eth::contract::CLAIM_GAS as u128;

/// A node with a mempool as real ones keep it: one transaction per sender and nonce, replaced only by
/// one a tenth dearer in both fees, and all of a sender's together within its balance;
/// [`Node::block`] mines what the base fee allows and takes its gas.
struct Node {
    f: Arc<FakeSource>,
    /// Where the raw transactions it is handed are looked up: they are stored before they are sent.
    records: Arc<EvmMemStore>,
    /// The transfers of gas.
    book: crate::eth::engine::gas::MemGasBook,
    pool: std::sync::Mutex<
        std::collections::BTreeMap<(crate::eth::Address, u64), crate::eth::record::EthTx>,
    >,
    /// Whether the pending nonce counts the mempool (many hosted operators do not).
    counts_pool: bool,
}

/// What a transaction can cost its sender.
fn cost(t: &crate::eth::record::EthTx) -> u128 {
    u128::from(t.gas_limit) * t.max_fee + t.value
}

impl Node {
    fn new(f: &Arc<FakeSource>, records: &Arc<EvmMemStore>, counts_pool: bool) -> Arc<Self> {
        Arc::new(Self {
            f: f.clone(),
            records: records.clone(),
            book: crate::eth::engine::gas::MemGasBook::default(),
            pool: std::sync::Mutex::default(),
            counts_pool,
        })
    }

    fn base_fee(&self) -> u128 {
        self.f
            .with(|s| s.blocks.values().next_back().unwrap().base_fee)
    }

    /// Take `t` into the mempool, as from the network; whether it is there now.
    fn offer(&self, t: &crate::eth::record::EthTx) -> bool {
        let (mined, balance) = self
            .f
            .with(|s| (s.nonce_of(&t.from), s.balance_of(&t.from)));
        let mut pool = self.pool.lock().unwrap();
        let waiting: u128 = pool
            .values()
            .filter(|o| o.from == t.from && o.nonce != t.nonce)
            .map(cost)
            .sum();
        if t.nonce < mined || waiting + cost(t) > balance {
            return false;
        }
        if let Some(old) = pool.get(&(t.from, t.nonce)) {
            if old.hash == t.hash {
                return true;
            }
            if t.max_fee * 10 < old.max_fee * 11 || t.priority * 10 < old.priority * 11 {
                return false;
            }
        }
        pool.insert((t.from, t.nonce), t.clone());
        true
    }

    /// The transactions of the next block.
    fn block(&self) -> Vec<crate::eth::record::EthTx> {
        let base = self.base_fee();
        let mut pool = self.pool.lock().unwrap();
        let mut out = Vec::new();
        let senders: std::collections::BTreeSet<_> = pool.keys().map(|(from, _)| *from).collect();
        for from in senders {
            loop {
                let n = self.f.with(|s| s.nonce_of(&from));
                pool.retain(|(f, at), _| *f != from || *at >= n);
                if pool.get(&(from, n)).is_none_or(|t| t.max_fee < base) {
                    break;
                }
                let t = pool.remove(&(from, n)).unwrap();
                // About what a claim that finds its lock closed uses.
                let paid = 30_000 * (base + t.priority.min(t.max_fee - base));
                let moved = if t.kind == crate::eth::record::EthTxKind::Gas {
                    t.value
                } else {
                    0
                };
                self.f.with(|s| {
                    s.nonces.insert(from, n + 1);
                    let left = s.balance_of(&from).saturating_sub(paid + moved);
                    s.balances.insert(from, left);
                    let there = s.balance_of(&t.to);
                    s.balances.insert(t.to, there + moved);
                });
                out.push(t);
            }
        }
        out
    }
}

impl EthSource for Node {
    fn name(&self) -> &str {
        self.f.name()
    }
    fn chain_id(&self) -> crate::Result<u64> {
        self.f.chain_id()
    }
    fn block(&self, t: crate::eth::rpc::BlockTag) -> crate::Result<Option<crate::eth::rpc::Block>> {
        self.f.block(t)
    }
    fn code(&self, a: &crate::eth::Address) -> crate::Result<Vec<u8>> {
        self.f.code(a)
    }
    fn logs(&self, f: &crate::eth::rpc::LogFilter) -> crate::Result<Vec<crate::eth::Log>> {
        self.f.logs(f)
    }
    fn call(
        &self,
        r: &crate::eth::rpc::CallRequest,
        t: crate::eth::rpc::BlockTag,
    ) -> crate::Result<Result<Vec<u8>, String>> {
        self.f.call(r, t)
    }
    fn estimate_gas(&self, r: &crate::eth::rpc::CallRequest) -> crate::Result<Result<u64, String>> {
        self.f.estimate_gas(r)
    }
    fn nonce(&self, a: &crate::eth::Address, pending: bool) -> crate::Result<u64> {
        let mut n = self.f.nonce(a, false)?;
        if pending && self.counts_pool {
            let pool = self.pool.lock().unwrap();
            while pool.contains_key(&(*a, n)) {
                n += 1;
            }
        }
        Ok(n)
    }
    fn balance(&self, a: &crate::eth::Address) -> crate::Result<u128> {
        self.f.balance(a)
    }
    fn receipt(&self, h: &[u8; 32]) -> crate::Result<Option<crate::eth::rpc::Receipt>> {
        self.f.receipt(h)
    }
    fn send_raw(&self, raw: &[u8]) -> crate::Result<[u8; 32]> {
        let hash = self.f.send_raw(raw)?;
        let transfers = crate::eth::engine::gas::GasBook::top_ups(&self.book)?;
        let t = self
            .records
            .list()?
            .into_iter()
            .flat_map(|r| r.eth_txs)
            .chain(transfers.into_iter().map(|t| t.tx))
            .find(|t| t.raw == raw)
            .expect("stored before it is sent");
        if self.offer(&t) {
            Ok(hash)
        } else {
            Err(crate::SwapError::Refused(
                "replacement transaction underpriced".into(),
            ))
        }
    }
    fn priority_fee(&self) -> crate::Result<u128> {
        self.f.priority_fee()
    }
}

/// A maker whose operators are the honest `node` over `w.a` and `w.b`, with nothing recorded yet.
struct Claimer {
    maker: EvmEngine,
    store: Arc<EvmMemStore>,
    node: Arc<Node>,
}

fn claimer(w: &World, counts_pool: bool) -> Claimer {
    let store = Arc::new(EvmMemStore::default());
    let node = Node::new(&w.a, &store, counts_pool);
    let maker = maker_with(w, vec![node.clone(), w.b.clone()], &store);
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = 1_000 * WEI);
    }
    Claimer { maker, store, node }
}

/// A maker with several operators and `store` as its records.
fn maker_with(w: &World, eth: Vec<Arc<dyn EthSource>>, store: &Arc<EvmMemStore>) -> EvmEngine {
    maker_reading(w, eth, &w.ltr, store)
}

/// The same with a Lataris node that shows the chain `ltr`.
fn maker_reading(
    w: &World,
    eth: Vec<Arc<dyn EthSource>>,
    ltr: &SimLataris,
    store: &Arc<EvmMemStore>,
) -> EvmEngine {
    EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::from_seed(&[22; 64], NETS).unwrap(),
        eth_keys: EthKeys::from_seed(&[22; 64]).unwrap(),
        counter: Arc::new(MemStore::default()),
        store: store.clone(),
        eth: Arc::new(EthQuorum::new(eth, deployment()).unwrap()),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap()
    .with_rounds(NeverStill::new(
        w.clock.clone(),
        Arc::new(ltr.wallet("maker")),
    ))
}

impl Claimer {
    /// A swap of `amount` wei whose x the maker just learned, its lock open on both operators; not
    /// known to the maker yet ([`Self::add`]).
    fn made(w: &World, amount: u128) -> crate::eth::record::EvmSwapRecord {
        let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, amount);
        let p = taker_eth_lock(w, &id, 100, &[&w.a, &w.b]);
        let mut rec = w.maker_store.get(&id).unwrap().unwrap();
        rec.version = 0;
        rec.state = State::Locked;
        rec.eth_lock = Some(p);
        rec.preimage = Some(taker_x(w, &id));
        rec
    }

    /// The maker has `rec` to claim; its id and its lock's.
    fn add(&self, rec: &crate::eth::record::EvmSwapRecord) -> ([u8; 16], [u8; 32]) {
        self.store.put(rec).unwrap();
        (rec.id, lock_id(31_337, &CONTRACT, &rec.eth_lock.unwrap()))
    }

    fn txs(&self, id: &[u8; 16]) -> Vec<crate::eth::record::EthTx> {
        self.store.get(id).unwrap().unwrap().eth_txs
    }

    /// Step `swaps` every 12 s, a block of the node after each round, until every claim is mined or
    /// `limit` seconds passed. The node is offered the transactions of `bag` from the start, or (`late`)
    /// each only when a claim waits at its nonce. The second operator shows the same chain if `b_follows`. When
    /// each claim was mined (seconds), and what was mined besides.
    fn run(
        &self,
        w: &World,
        swaps: &[([u8; 16], [u8; 32])],
        bag: &[crate::eth::record::EthTx],
        late: bool,
        b_follows: bool,
        limit: u64,
    ) -> (Vec<u64>, usize) {
        let start = w.clock.now();
        let mut mined = vec![None; swaps.len()];
        let mut others = 0;
        while mined.contains(&None) && w.clock.now() - start < limit {
            if !late {
                for t in bag {
                    self.node.offer(t);
                }
            }
            for (id, _) in swaps {
                self.maker.step(id).unwrap();
            }
            for t in bag {
                if self
                    .node
                    .pool
                    .lock()
                    .unwrap()
                    .contains_key(&(t.from, t.nonce))
                {
                    self.node.offer(t);
                }
            }
            for t in self.node.block() {
                let of = swaps
                    .iter()
                    .position(|(id, _)| self.txs(id).iter().any(|x| x.hash == t.hash));
                match of {
                    Some(i) if mined[i].is_none() => {
                        mined[i] = Some(w.clock.now() - start);
                        w.a.with(|st| st.status.insert(swaps[i].1, Status::Claimed));
                    }
                    _ => others += 1,
                }
            }
            if b_follows {
                let (nonces, status) = w.a.with(|st| (st.nonces.clone(), st.status.clone()));
                w.b.with(|st| {
                    st.nonces = nonces;
                    st.status = status;
                });
            }
            later(w, 12);
        }
        (mined.into_iter().flatten().collect(), others)
    }
}

fn base_fee(s: &FakeSource, fee: u128) {
    s.with(|st| {
        for b in st.blocks.values_mut() {
            b.base_fee = fee;
        }
    });
}

/// An operator that is also a taker collects claims of a first swap at nonces to come: it keeps
/// saying that the last one was used and that the lock is open, and names a base fee (none, so
/// that they are cheap; a huge one, so that no fee within the cap outbids them). In a second swap it is
/// silent and hands the node a collected claim at every nonce the real claim takes. The real one is
/// mined in the first block all the same, and within its own limits.
#[test]
fn claims_collected_at_one_swap_do_not_hold_back_the_next() {
    for (named, late) in [
        (0, true),
        (0, false),
        (600 * GWEI, true),
        (600 * GWEI, false),
    ] {
        let w = world();
        let c = claimer(&w, true);
        base_fee(&w.b, named);
        w.b.with(|st| st.priority = 100 * GWEI);
        let first = c.add(&Claimer::made(&w, 100 * WEI));
        let second = Claimer::made(&w, 200 * WEI);
        let (mined, _) = c.run(&w, &[first], &[], true, false, 600);
        assert_eq!(mined.len(), 1);
        // The liar goes on for hours: every 60 s it moves its nonce past all it was given.
        for _ in 0..300 {
            let top = c.txs(&first.0).iter().map(|t| t.nonce).max().unwrap();
            w.b.with(|st| st.nonce = top + 1);
            c.maker.step(&first.0).unwrap();
            later(&w, 60);
        }
        let bag: Vec<_> = c
            .txs(&first.0)
            .into_iter()
            .filter(|t| t.nonce >= 1)
            .collect();
        assert!(bag.len() > 3, "{named}: it collected {}", bag.len());
        w.b.with(|st| st.down = true);
        let second = c.add(&second);
        let (mined, spent) = c.run(&w, &[second], &bag, late, false, 5 * 3_600);
        assert_eq!(mined.len(), 1, "{named}: never mined, {spent} spent");
        assert_eq!(mined[0], 0, "{named}: {spent} old claims spent");
        for t in c.txs(&second.0) {
            assert!(u128::from(t.gas_limit) * t.priority <= 20 * WEI);
            assert!(t.priority <= 100 * GWEI && t.max_fee <= 1_000 * GWEI);
        }
    }
}

/// Ten claims of one maker at once, and the only operator that answers counts no waiting transaction
/// in its nonce: each claim takes its own nonce, and they are mined together.
#[test]
fn ten_claims_at_once_each_take_their_own_nonce() {
    for (counts_pool, b_down) in [(false, true), (false, false), (true, true), (true, false)] {
        let w = world();
        let c = claimer(&w, counts_pool);
        let swaps: Vec<_> = (0..10).map(|_| c.add(&Claimer::made(&w, WEI))).collect();
        w.b.with(|st| st.down = b_down);
        let (mined, reverted) = c.run(&w, &swaps, &[], true, !b_down, 3_600);
        assert_eq!(mined.len(), 10, "{mined:?}");
        assert!(
            mined.iter().all(|t| *t <= 60),
            "pool counted {counts_pool}, b down {b_down}: {mined:?}"
        );
        assert_eq!(reverted, 0);
    }
}

/// Claims in line behind another one of this wallet are sent again as they are: only the first in line is
/// worth a higher fee.
#[test]
fn only_the_first_claim_in_line_is_raised() {
    let w = world();
    let c = claimer(&w, false);
    let swaps: Vec<_> = (0..3)
        .map(|_| Claimer::made(&w, WEI))
        .collect::<Vec<_>>()
        .iter()
        .map(|r| c.add(r))
        .collect();
    w.b.with(|st| st.down = true);
    for _ in 0..5 {
        for s in &swaps {
            c.maker.step(&s.0).unwrap();
        }
        later(&w, 40);
    }
    let count: Vec<_> = swaps.iter().map(|s| c.txs(&s.0).len()).collect();
    assert!(count[0] >= 4, "{count:?}");
    assert_eq!(count[1..], [1, 1]);
}

/// A transaction of one's own at the lowest open nonce: `w`'s recorded claim, as another swap's `kind`.
fn as_another(
    t: &crate::eth::record::EthTx,
    kind: crate::eth::record::EthTxKind,
    nonce: u64,
) -> crate::eth::record::EthTx {
    let mut hash = t.hash;
    hash[..8].copy_from_slice(&nonce.to_be_bytes());
    crate::eth::record::EthTx {
        kind,
        nonce,
        hash,
        raw: vec![9],
        ..t.clone()
    }
}

/// The only operator that answers for some minutes names no base fee and a high tip, so that the
/// claims it gets are too cheap to be mined and tip as much as they may. One of them waits in the
/// mempool when the honest operator is back: the fair claim takes its place at once.
#[test]
fn a_claim_too_cheap_to_be_mined_leaves_room_for_the_fair_one() {
    for (amount, minutes) in [
        (WEI, 1),
        (WEI, 20),
        (WEI, 240),
        (100 * WEI, 20),
        (20 * WEI, 240),
    ] {
        for base in [2 * GWEI, 20 * GWEI, 300 * GWEI] {
            let w = world();
            let c = claimer(&w, true);
            let s = c.add(&Claimer::made(&w, amount));
            base_fee(&w.a, base);
            base_fee(&w.b, 0);
            w.b.with(|st| st.priority = 100 * GWEI);
            w.a.with(|st| st.down = true);
            for _ in 0..minutes {
                c.maker.step(&s.0).unwrap();
                later(&w, 60);
            }
            let cheap: Vec<_> = c
                .txs(&s.0)
                .into_iter()
                .filter(|t| t.max_fee < base)
                .collect();
            assert!(!cheap.is_empty() || base == 2 * GWEI);
            for t in &cheap {
                c.node.offer(t);
            }
            w.a.with(|st| st.down = false);
            w.b.with(|st| st.down = true);
            let (mined, _) = c.run(&w, &[s], &[], true, false, 600);
            let sent = c.txs(&s.0);
            assert_eq!(mined, [0], "{amount} wei, {minutes} min, base {base}");
            for t in sent {
                assert!(
                    CLAIM_GAS_WEI * t.priority <= amount / 10,
                    "tip {}",
                    t.priority
                );
            }
        }
    }
}

/// An operator alone that names another base fee each time, so that the versions it has look too cheap,
/// gets no tip above a tenth of the amount by it.
#[test]
fn a_changing_base_fee_does_not_raise_the_tip_past_its_limit() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    w.a.with(|st| st.down = true);
    w.b.with(|st| {
        st.priority = 100 * GWEI;
        st.balance = 1_000 * WEI;
    });
    let fees = [0, 5, 30, 90, 200, 3, 700, 60];
    for i in 0..400 {
        base_fee(&w.b, fees[i % fees.len()] * GWEI);
        maker.step(&id).unwrap();
        later(&w, 40);
    }
    let sent = claims_through(&store, &id, &w.b);
    assert!(sent.len() > 5);
    for t in sent {
        assert!(CLAIM_GAS_WEI * t.priority <= WEI / 10, "tip {}", t.priority);
    }
}

/// The same with a claim of a larger swap, collected before, whose tip is more than a tenth of a
/// smaller one's amount: the smaller one's claim is mined at once, and tips no more than its tenth.
#[test]
fn a_larger_swaps_old_claim_does_not_hold_up_a_smaller_one() {
    for amount in [3 * WEI, WEI] {
        let w = world();
        let c = claimer(&w, true);
        base_fee(&w.b, 0);
        let large = c.add(&Claimer::made(&w, 100 * WEI));
        let small = Claimer::made(&w, amount);
        c.run(&w, &[large], &[], true, false, 600);
        w.b.with(|st| {
            st.nonce = 1;
            st.priority = 100 * GWEI;
        });
        for _ in 0..30 {
            later(&w, 60);
            c.maker.step(&large.0).unwrap();
        }
        base_fee(&w.a, 20 * GWEI);
        let cheap: Vec<_> = c
            .txs(&large.0)
            .into_iter()
            .filter(|t| t.nonce == 1 && t.max_fee < 20 * GWEI)
            .collect();
        let tip = cheap.iter().map(|t| t.priority).max().unwrap();
        assert!(CLAIM_GAS_WEI * tip > amount / 10, "tip {tip}");
        for t in &cheap {
            assert!(c.node.offer(t));
        }
        w.b.with(|st| st.down = true);
        let small = c.add(&small);
        let (mined, _) = c.run(&w, &[small], &[], true, false, 600);
        assert_eq!(mined, [0]);
        assert_ne!(c.txs(&small.0).len(), 0);
        for t in c.txs(&small.0) {
            assert!(CLAIM_GAS_WEI * t.priority <= amount / 10);
        }
    }
}

/// An old claim on record that tips more than this swap ever may, and too little for the base fee, may
/// never have been handed to the network: the claim is sent all the same.
#[test]
fn an_old_claim_on_record_alone_stops_nothing() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    maker.step(&id).unwrap();
    let rec = store.get(&id).unwrap().unwrap();
    let mut other = rec.clone();
    other.id = [1; 16];
    other.version = 0;
    let claim = crate::eth::record::EthTxKind::Claim;
    other.eth_txs = vec![crate::eth::record::EthTx {
        max_fee: 15 * GWEI,
        priority: 15 * GWEI,
        ..as_another(&rec.eth_txs[0], claim, 0)
    }];
    let c = claimer(&w, true);
    c.store.put(&other).unwrap();
    base_fee(&w.a, 20 * GWEI);
    let mut rec = rec;
    rec.version = 0;
    rec.eth_txs.clear();
    let s = c.add(&rec);
    let (mined, _) = c.run(&w, &[s], &[], true, false, 600);
    assert_eq!(mined, [0]);
}

/// A lock of the maker's own that no node mines is at the inventory address: it holds up no claim.
#[test]
fn a_lock_that_is_not_mined_does_not_hold_a_claim() {
    let w = world();
    let c = claimer(&w, true);
    let s = c.add(&Claimer::made(&w, WEI));
    let mut other = w.maker_store.get(&s.0).unwrap().unwrap();
    (other.id, other.version) = ([1; 16], 0);
    c.store.put(&other).unwrap();
    let inventory = c.maker.maker_address().unwrap();
    c.maker.step(&s.0).unwrap();
    let claim = c.txs(&s.0).pop().unwrap();
    assert_ne!(claim.from, inventory);
    let lock = crate::eth::record::EthTx {
        from: inventory,
        max_fee: 1,
        ..as_another(&claim, crate::eth::record::EthTxKind::Lock, 0)
    };
    assert!(c.node.offer(&lock));
    let (mined, _) = c.run(&w, &[s], &[], true, false, 600);
    assert_eq!(mined, [0]);
}

/// The taker's own ETH lock at T1, its other operator down or saying that the maker claimed it: the
/// refund goes out through the honest one.
#[test]
fn the_takers_refund_waits_for_no_other_operator() {
    for lie in [None, Some(Status::Claimed), Some(Status::None)] {
        let w = world();
        let id = buyer_locked(&w);
        let rec = w.taker_store.get(&id).unwrap().unwrap();
        let lid = lock_id(31_337, &CONTRACT, &rec.eth_lock.unwrap());
        let t1 = rec.terms().unwrap().t1;
        for s in [&w.a, &w.b] {
            s.with(|st| {
                st.status.insert(lid, Status::Locked);
                let at = |n| crate::eth::rpc::Block {
                    timestamp: t1 + 12 * (n - 200),
                    ..block(n, 0xaa, 0)
                };
                for n in 101..=202 {
                    st.blocks.insert(n, at(n.max(200)));
                }
            });
        }
        w.b.with(|b| {
            b.down = lie.is_none();
            b.status.insert(lid, lie.unwrap_or(Status::Locked));
        });
        w.clock.set(t1 - 1);
        let _ = w.taker.step(&id);
        let refunds = || {
            let rec = w.taker_store.get(&id).unwrap().unwrap();
            let all = rec.eth_txs.into_iter();
            all.filter(|t| t.kind == crate::eth::record::EthTxKind::Refund)
                .map(|t| t.raw)
                .collect::<Vec<_>>()
        };
        assert!(refunds().is_empty(), "{lie:?}: early");
        w.clock.set(t1 + 30);
        let _ = w.taker.step(&id);
        let sent = w.a.with(|a| a.sent.clone());
        assert!(
            refunds().iter().any(|raw| sent.contains(raw)),
            "{lie:?}: through the honest operator"
        );
    }
}

/// Something at the first open nonce that no record explains (they were lost; the operator counts it):
/// it may be the claim of a swap nobody else knows of, so the claim goes behind it. If it is not
/// mined within ten minutes, the claim takes its place.
#[test]
fn a_claim_goes_behind_what_no_record_explains_for_ten_minutes_at_most() {
    let w = world();
    let c = claimer(&w, true);
    let s = c.add(&Claimer::made(&w, WEI));
    let second = Claimer::made(&w, WEI);
    w.b.with(|st| st.down = true);
    c.maker.step(&s.0).unwrap();
    let foreign = as_another(&c.txs(&s.0)[0], crate::eth::record::EthTxKind::Lock, 0);
    let second = c.add(&second);
    c.node
        .pool
        .lock()
        .unwrap()
        .insert((foreign.from, 0), foreign.clone());
    // As if this wallet were restored: no record of the first.
    let mut gone = c.store.get(&s.0).unwrap().unwrap();
    gone.version += 1;
    gone.eth_txs.clear();
    gone.state = State::Abandoned;
    c.store.put(&gone).unwrap();
    c.maker.step(&second.0).unwrap();
    assert_eq!(c.txs(&second.0)[0].nonce, 1);
    // It is too cheap for today's base fee.
    base_fee(&w.a, 2 * foreign.max_fee);
    let (mined, _) = c.run(&w, &[second], &[], true, false, 3_600);
    assert!((600..=660).contains(&mined[0]), "{mined:?}");
}

/// A larger swap's claim waits at the honest operator, too cheap since the base fee rose; its lock was
/// claimed through the other one. A smaller swap's claim takes its place at once.
#[test]
fn a_claim_takes_the_place_of_an_ended_swaps_that_waits() {
    for amount in [100 * WEI, 2 * WEI] {
        let w = world();
        let c = claimer(&w, true);
        let large = c.add(&Claimer::made(&w, 1_000 * WEI));
        let small = Claimer::made(&w, amount);
        for _ in 0..3 {
            c.maker.step(&large.0).unwrap();
            later(&w, 40);
        }
        w.a.with(|st| st.status.insert(large.1, Status::Claimed));
        base_fee(&w.a, 40 * GWEI);
        assert_eq!(c.node.block().len(), 0);
        let small = c.add(&small);
        let (mined, _) = c.run(&w, &[small], &[], true, false, 600);
        assert_eq!(mined, [0], "{amount}");
        let sent = c.txs(&small.0);
        assert!(
            sent.iter()
                .all(|t| CLAIM_GAS_WEI * t.priority <= amount / 10)
        );
    }
}

/// A taker's coins lie at the one address both operators share: one that names a new nonce each time gets
/// the claim at three of them, not at as many as it likes (each could burn gas there once the ETH
/// is claimed). The other one's claim is not touched by that.
#[test]
fn a_taker_signs_its_claim_at_few_nonces_for_one_operator() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    for i in 0..400u64 {
        later(&w, 40);
        w.b.with(|st| st.nonce = 1 + i);
        w.taker.step(&id).unwrap();
    }
    let nonces = |s: &FakeSource| {
        let sent = claims_through(&w.taker_store, &id, s);
        let all: std::collections::BTreeSet<_> = sent.iter().map(|t| t.nonce).collect();
        all.len()
    };
    assert_eq!(nonces(&w.b), 4, "the first, which all agreed on, and three");
    assert_eq!(nonces(&w.a), 1);
    let last = |s: &FakeSource| claims_through(&w.taker_store, &id, s).pop().unwrap();
    let before = last(&w.a).max_fee;
    // Its own used nonces do not stop the honest one's either.
    w.a.with(|st| st.nonce = 1);
    later(&w, 40);
    w.taker.step(&id).unwrap();
    assert_eq!(last(&w.a).nonce, 1);
    assert!(before > GWEI);
}

/// Three claims at once at an address that cannot pay the full gas of all of them: each is sent within
/// what those before it leave, so the node takes all three and one block mines them.
#[test]
fn claims_at_one_address_share_what_it_holds() {
    let w = world();
    let c = claimer(&w, true);
    let made: Vec<_> = (0..3).map(|_| Claimer::made(&w, 100 * WEI)).collect();
    w.b.with(|st| st.down = true);
    base_fee(&w.a, 20 * GWEI);
    w.a.with(|st| st.balance = (2 * 180_000 + 120_000) * 41 * GWEI);
    let swaps: Vec<_> = made.iter().map(|r| c.add(r)).collect();
    for s in &swaps {
        c.maker.step(&s.0).unwrap();
    }
    let gas: Vec<_> = swaps.iter().map(|s| c.txs(&s.0)[0].gas_limit).collect();
    let plain = crate::eth::contract::PLAIN_PAY_GAS;
    assert_eq!(gas, [180_000, 180_000, plain]);
    assert_eq!(c.node.block().len(), 3);
}

/// Where the address does not pay the full claim gas any more, the claim goes out with what a payment
/// to a plain address takes, whatever gas an operator names.
#[test]
fn a_claim_the_address_can_hardly_pay_still_goes_out_with_enough_gas() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    w.b.with(|st| st.down = true);
    base_fee(&w.a, 20 * GWEI);
    w.a.with(|st| {
        st.gas = 21_000;
        st.balance = 130_000 * 41 * GWEI;
    });
    maker.step(&id).unwrap();
    let sent = claims_through(&store, &id, &w.a);
    assert_eq!(sent.len(), 1, "sent");
    assert_eq!(sent[0].gas_limit, crate::eth::contract::PLAIN_PAY_GAS);
    assert!(sent[0].max_fee >= 41 * GWEI);
}

/// Claims of other swaps from the same address: when one of them takes the nonce the claim was given,
/// twelve times in a row, the claim follows at once each time.
#[test]
fn a_claim_follows_when_nonce_after_nonce_is_taken_by_another_swaps() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    w.b.with(|st| st.down = true);
    let start = w.clock.now();
    let mut taken = 0;
    while taken < 12 && w.clock.now() - start < 24 * 3_600 {
        maker.step(&id).unwrap();
        let sent = claims_through(&store, &id, &w.a);
        let last = sent.last().unwrap();
        if last.nonce == taken {
            // Another swap's transaction, recorded as every one is, is mined at that nonce.
            let mut other = store.get(&id).unwrap().unwrap();
            other.id = [u8::try_from(taken).unwrap() + 1; 16];
            other.version = 0;
            other.state = State::Done;
            other.eth_txs = vec![crate::eth::record::EthTx {
                raw: vec![9],
                hash: other.id.repeat(2).try_into().unwrap(),
                ..last.clone()
            }];
            store.put(&other).unwrap();
            taken += 1;
            w.a.with(|st| st.nonce = taken);
        }
        later(&w, 20);
    }
    let took = w.clock.now() - start;
    assert_eq!(taken, 12);
    assert!(took <= 12 * 20, "{took} s for twelve nonces");
}

/// A claim collected from an earlier swap, waiting in the honest node's mempool at a fee under the
/// base fee, is never mined and holds up everything after it: the maker's refund of its own ETH takes
/// that nonce over instead of waiting behind it (until T1 the taker could take both sides).
#[test]
fn an_old_claim_that_cannot_be_mined_holds_up_neither_refund_nor_claim() {
    for counts_pool in [true, false] {
        let w = world();
        let c = claimer(&w, counts_pool);
        base_fee(&w.b, 0);
        let first = c.add(&Claimer::made(&w, 100 * WEI));
        // The maker's own lock, which it takes back at T2.
        let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
        c.run(&w, &[first], &[], true, false, 600);
        w.b.with(|st| {
            st.nonce = 1;
            st.priority = 3 * GWEI;
        });
        later(&w, 80);
        c.maker.step(&first.0).unwrap();
        w.b.with(|st| st.priority = GWEI);
        let old = c
            .txs(&first.0)
            .into_iter()
            .filter(|t| t.nonce == 1)
            .max_by_key(|t| t.max_fee)
            .expect("collected");
        base_fee(&w.a, 2 * old.max_fee);
        base_fee(&w.b, 2 * old.max_fee);
        assert!(c.node.offer(&old), "it waits in the mempool");
        assert!(c.node.block().is_empty(), "and is not mined");

        // T2 passed.
        w.b.with(|st| st.nonce = 50);
        let mut rec = w.maker_store.get(&id).unwrap().unwrap();
        let terms = rec.terms().unwrap();
        let p = terms.eth_lock(&[]);
        let lid = lock_id(31_337, &CONTRACT, &p);
        rec.version = 0;
        rec.state = State::RefundPending;
        rec.eth_lock = Some(p);
        c.store.put(&rec).unwrap();
        for s in [&w.a, &w.b] {
            s.with(|st| {
                st.status.insert(lid, Status::Locked);
                let top = st.blocks[&100];
                for (n, t) in [(101, terms.t2 + 1), (102, terms.t2 + 13)] {
                    st.blocks.insert(
                        n,
                        crate::eth::rpc::Block {
                            number: n,
                            hash: block(n, 0xaa, 0).hash,
                            timestamp: t,
                            base_fee: top.base_fee,
                        },
                    );
                }
            });
        }
        w.clock.set(terms.t2 + 20);
        let mut out = Vec::new();
        for _ in 0..5 {
            c.maker.step(&id).unwrap();
            out.extend(c.node.block());
            later(&w, 12);
        }
        assert!(
            out.iter()
                .any(|t| t.kind == crate::eth::record::EthTxKind::Refund),
            "pool counted {counts_pool}: mined {:?}, {:?}",
            out.iter().map(|t| (t.kind, t.nonce)).collect::<Vec<_>>(),
            c.store.get(&id).unwrap().unwrap().attention
        );
    }
}

/// The claim's nonce went to another transaction of the maker's address (or the claim reverted):
/// it is built again at the next one.
#[test]
fn a_claim_whose_nonce_was_taken_is_built_again() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    maker.step(&id).unwrap();
    w.b.with(|st| st.down = true);
    w.a.with(|st| st.nonce = 1);
    later(&w, 80);
    maker.step(&id).unwrap();
    assert_eq!(claims_through(&store, &id, &w.a).last().unwrap().nonce, 1);
}

/// Servers behind one address can show the claim's nonce used and its receipt before they show the
/// lock claimed: no second claim, which would only revert and cost its gas.
#[test]
fn a_claim_already_mined_is_not_built_again() {
    let w = world();
    let (id, maker, store, _) = maker_claims_eth(&w);
    maker.step(&id).unwrap();
    for s in [&w.a, &w.b] {
        let claim = claims_through(&store, &id, s).pop().unwrap();
        s.with(|st| {
            st.nonce = 1;
            let blk = st.blocks[&100];
            st.receipts.insert(
                claim.hash,
                crate::eth::rpc::Receipt {
                    tx_hash: claim.hash,
                    block_number: blk.number,
                    block_hash: blk.hash,
                    success: true,
                    gas_used: 60_000,
                    logs: Vec::new(),
                },
            );
        });
    }
    for _ in 0..3 {
        later(&w, 300);
        assert_eq!(maker.step(&id).unwrap(), State::Claiming);
    }
    assert_eq!(store.get(&id).unwrap().unwrap().eth_txs.len(), 2);
}

/// The taker's first claim is what shows x: it still waits for both operators. Once it is out, one
/// of them down no longer stops its replacement.
#[test]
fn only_the_takers_first_claim_waits_for_both_operators() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    w.b.with(|st| st.down = true);
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    assert!(claims(&w, &id).is_empty(), "x stays secret");
    w.b.with(|st| st.down = false);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    assert_eq!(claims(&w, &id).len(), 1);
    w.b.with(|st| st.down = true);
    later(&w, 60);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let c = claims(&w, &id);
    assert_eq!(c.len(), 2, "replaced");
    assert_eq!(c[1].nonce, c[0].nonce);
    assert!(c[1].max_fee > c[0].max_fee);
    assert_eq!(
        w.a.with(|st| st.sent.last().cloned()),
        Some(c[1].raw.clone())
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

/// A claim signed at a nonce only one operator named is not sent along with what the ended swap
/// still sends: it would only burn gas behind it.
#[test]
fn a_claim_at_a_later_nonce_is_not_sent_with_the_sweep() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let mut rec = w.taker_store.get(&id).unwrap().unwrap();
    let stray = rec.eth_txs.last().unwrap().raw.clone();
    rec.eth_txs.last_mut().unwrap().nonce = 7;
    rec.state = State::Done;
    rec.sweep_to = Some([0x77; 20]);
    rec.version += 1;
    w.taker_store.put(&rec).unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.sent.clear();
            st.balance = WEI;
        });
    }
    for _ in 0..3 {
        w.taker.step(&id).unwrap();
    }
    assert!(w.a.with(|st| !st.sent.is_empty()), "the sweep is sent");
    assert!(w.a.with(|st| !st.sent.contains(&stray)));
}

/// The approval of a token lock is mined and the lock after it waits: the lock is what is sent again
/// and replaced, not the approval.
#[test]
fn a_mined_approval_does_not_take_the_place_of_the_lock_behind_it() {
    use crate::eth::record::EthTxKind;
    let w = world();
    let id = w.accept(Asset::Usdc, EvmDirection::BuyLtr, 1_000_000_000);
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.balance = WEI;
            st.token_balance = 1_000_000_000;
        });
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    let of = |kind| {
        let txs = w.taker_store.get(&id).unwrap().unwrap().eth_txs;
        txs.into_iter()
            .filter(|t| t.kind == kind)
            .collect::<Vec<_>>()
    };
    let approval = of(EthTxKind::Approve);
    assert_eq!((approval.len(), of(EthTxKind::Lock).len()), (1, 1));
    w.eth_to(104);
    for s in [&w.a, &w.b] {
        s.with(|st| st.nonce = 1);
        new_raws(s);
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    let locks = of(EthTxKind::Lock);
    assert_eq!(locks.len(), 2, "the lock is replaced");
    assert_eq!(of(EthTxKind::Approve).len(), 1, "the approval is not");
    assert_eq!(new_raws(&w.a), [locks[1].raw.clone()]);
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
    let x = taker_x(&w, &id);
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
        let due = t.fund_by + crate::engine::FUND_GRACE + 1;
        w.ltr.set_time(due).unwrap();
        w.ltr.mine(1).unwrap();
        w.eth_to((due - T0 + 1_200) / 12);
        w.clock.set(due);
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

/// The refund of `lid` is in the tip block (100); the decisive block (K = 2 on this network) is 99.
fn refunded_at_the_tip(w: &World, lid: [u8; 32]) {
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.status.insert(lid, Status::Refunded);
            st.status_before.insert(lid, (100, Status::Locked));
        });
    }
}

/// The maker's ETH refund is final only once it is in the decisive block, whatever state the swap was
/// in when it was sent: until then a reorganisation that puts the taker's late claim in its place leads
/// the maker to x and its claim of the taker's LTR.
#[test]
fn an_eth_refund_is_final_only_at_the_decisive_block() {
    for state in [State::Locked, State::RefundPending, State::Refunding] {
        let refunded = || {
            let w = world();
            let (id, _, lid) = maker_locked_eth(&w);
            let mut rec = w.maker_store.get(&id).unwrap().unwrap();
            rec.state = state;
            rec.version += 1;
            w.maker_store.put(&rec).unwrap();
            refunded_at_the_tip(&w, lid);
            assert_eq!(
                w.maker.step(&id).unwrap(),
                State::Refunding,
                "{state:?}: one block deep is not final"
            );
            (w, id, lid)
        };
        // A reorganisation: the taker's claim, not the refund.
        let (w, id, lid) = refunded();
        let x = taker_x(&w, &id);
        w.a.with(|st| {
            st.status.insert(lid, Status::Claimed);
            st.status_before.remove(&lid);
            let blk = st.blocks[&100];
            st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
        });
        assert_eq!(w.maker.step(&id).unwrap(), State::Claiming, "{state:?}");
        assert_eq!(w.maker_store.get(&id).unwrap().unwrap().preimage, Some(x));
        // Without it the refund becomes final once the decisive block holds it.
        let (w, id, _) = refunded();
        w.eth_to(101);
        assert_eq!(w.maker.step(&id).unwrap(), State::Refunded, "{state:?}");
    }
}

/// So is the taker's: one that a reorganisation takes out of the chain has to be sent again.
#[test]
fn the_takers_eth_refund_is_final_only_at_the_decisive_block() {
    let w = world();
    let id = buyer_locked(&w);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    refunded_at_the_tip(&w, lock_id(31_337, &CONTRACT, &rec.eth_lock.unwrap()));
    assert_eq!(w.taker.step(&id).unwrap(), State::Refunding);
    w.eth_to(101);
    assert_eq!(w.taker.step(&id).unwrap(), State::Refunded);
}
