//! A wallet restored from its words starts both chains' swaps from index 0, whatever its restores
//! have found so far, or if one of them never ends. Its two engines may then use the same index.

use std::sync::Mutex;

use super::*;
use crate::btc::quorum::BtcQuorum;
use crate::btc::sim::SimBitcoin;
use crate::engine::taker::{SwapIndex, take_index};
use crate::engine::{Engine, EngineParts};
use crate::protocol::{
    AbortRequest, AbortResponse, AcceptRequest, InfoResponse, MakerApi, QuoteRequest,
    StatusResponse,
};
use crate::terms::Direction;

/// A maker of Bitcoin pairs that keeps the hash lock it is asked to accept, and accepts nothing.
struct Asked(Mutex<Option<String>>);

impl MakerApi for Asked {
    fn info(&self) -> crate::Result<InfoResponse> {
        Err(crate::SwapError::Http("not used".into()))
    }
    fn quote(&self, _: &QuoteRequest) -> crate::Result<Signed> {
        Err(crate::SwapError::Http("not used".into()))
    }
    fn accept(&self, req: &AcceptRequest) -> crate::Result<Signed> {
        *self.0.lock().unwrap() = Some(req.hash_lock.clone());
        Err(crate::SwapError::Refused("not today".into()))
    }
    fn status(&self, _: &[u8; 16]) -> crate::Result<StatusResponse> {
        Err(crate::SwapError::Http("not used".into()))
    }
    fn abort(&self, _: &AbortRequest) -> crate::Result<AbortResponse> {
        Err(crate::SwapError::Http("not used".into()))
    }
}

/// The Bitcoin engine of a wallet with the words `[11; 64]` and no records, and its maker's.
fn bitcoin_engines(w: &World) -> (Engine, Engine) {
    let btc = SimBitcoin::new(T0 - 7_200).unwrap();
    btc.mine(12).unwrap();
    let on = |seed: u8, wallet: &str| {
        Engine::new(EngineParts {
            keys: SwapKeys::from_seed(&[seed; 64], NETS).unwrap(),
            store: Arc::new(MemStore::default()),
            btc: Arc::new(BtcQuorum::own_node(
                Arc::new(btc.source("own")),
                NETS.bitcoin,
            )),
            ltr: Arc::new(w.ltr.wallet(wallet)),
            rules: Arc::new(SpecTreeRules),
            clock: w.clock.clone(),
        })
        .unwrap()
    };
    (on(11, "taker"), on(22, "maker"))
}

/// The hash lock of the Bitcoin-pair swap that `taker` starts next.
fn bitcoin_start((taker, maker): &(Engine, Engine)) -> String {
    let ltr = u64::try_from(LTR).unwrap();
    let quote = maker
        .maker_quote(Direction::SellBtcForLtr, 100_000, ltr, 60)
        .unwrap();
    let asked = Asked(Mutex::default());
    taker
        .taker_accept(&asked, &maker.maker_identity().unwrap(), &quote, None)
        .unwrap_err();
    asked.0.into_inner().unwrap().expect("the maker was asked")
}

/// The hash lock of the Ethereum-pair swap that the world's taker starts next, at index 0.
fn ethereum_start(w: &World) -> String {
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    assert_eq!(rec.n, 0);
    hex::encode(rec.terms().unwrap().hash_lock)
}

/// One chain has a swap at index 0 and its restore has not ended (nor does it have to): the other
/// chain's start takes index 0 too and has another secret, so an `x` that is public takes nothing.
#[test]
fn equal_indices_of_the_two_chains_share_no_secret() {
    let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
    for bitcoin_first in [true, false] {
        let w = world();
        let bitcoin = bitcoin_engines(&w);
        let (mut on_bitcoin, mut on_ethereum) = (None, None);
        if bitcoin_first {
            on_bitcoin = Some(bitcoin_start(&bitcoin));
            let mut during = || {
                let _ = on_ethereum.get_or_insert_with(|| ethereum_start(&w));
            };
            bitcoin.0.restore_with(1, &mut during).unwrap();
        } else {
            on_ethereum = Some(ethereum_start(&w));
            let mut during = || {
                let _ = on_bitcoin.get_or_insert_with(|| bitcoin_start(&bitcoin));
            };
            w.taker.restore_with(1, &mut during).unwrap();
        }
        let (on_bitcoin, on_ethereum) = (on_bitcoin.unwrap(), on_ethereum.unwrap());
        assert_eq!(on_bitcoin, hex::encode(keys.hash_lock(0).unwrap()));
        assert_ne!(on_ethereum, on_bitcoin, "{bitcoin_first}");
    }
}

/// The first Ethereum-pair swaps (test networks only) took their secret from where the Bitcoin pairs
/// take theirs. One of them is still found by the words, and claimed.
#[test]
fn a_swap_of_the_first_kind_is_restored_and_claimed() {
    let w = world();
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    let api = Local(w.maker.clone());
    let q = api
        .quote(&EvmQuoteRequest {
            pair,
            amount_c1: LTR,
        })
        .unwrap();
    let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
    let h = keys.hash_lock(0).unwrap();
    let maker = w.maker.maker_identity().unwrap();
    let id = w.taker.accept_with(0, h, &api, &maker, &q, None).unwrap();
    let (fresh, store, rid) = restored_from(&w, &id, &[WEI]);
    assert_eq!(
        store.get(&rid).unwrap().unwrap().terms().unwrap().hash_lock,
        h
    );
    w.clock.set(T0 + 60);
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = WEI);
    }
    fresh.confirm_restored(&rid, WEI).unwrap();
    assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
    let claim = store.get(&rid).unwrap().unwrap().eth_txs.pop().unwrap();
    let x = keys.preimage(0).unwrap();
    assert!(claim.data.windows(32).any(|d| d == x.as_slice()));
}

/// As for the Bitcoin pairs (`a_start_that_a_restore_could_miss_is_refused`): the last index in reach is
/// used and found, the next is refused until its address holds something.
#[test]
fn a_start_stays_in_reach_of_a_restore() {
    let w = world();
    let counter = w.taker.counter.clone();
    counter.bump_index_past(49).unwrap();
    let api = Local(w.maker.clone());
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::SellLtr,
    };
    let q = api
        .quote(&EvmQuoteRequest {
            pair,
            amount_c1: LTR,
        })
        .unwrap();
    let maker = w.maker.maker_identity().unwrap();
    let start = || w.taker.taker_accept(&api, &maker, &q, None);
    let mut said = String::new();
    for _ in 0..60 {
        said = start().unwrap_err().to_string();
    }
    let last = EthKeys::from_seed(&[11; 64]).unwrap().key(49).unwrap();
    assert!(
        said.contains(&crate::eth::keys::to_checksum(&last.address())),
        "{said}"
    );
    for s in [&w.a, &w.b] {
        s.with(|st| st.balances.insert(last.address(), 1));
    }
    let id = start().unwrap();
    assert_eq!(w.taker_store.get(&id).unwrap().unwrap().n, 50);
    let (_, store, rid) = restored_from(&w, &id, &[WEI]);
    assert_eq!(store.get(&rid).unwrap().unwrap().n, 50);
}

/// The logs, a search over many blocks, are read only for an index whose address sent something or whose
/// memo is among the wallet's Lataris transactions.
#[test]
fn a_restore_searches_the_logs_only_for_used_indices() {
    let w = world();
    for s in [&w.a, &w.b] {
        s.with(|st| st.logs_fail = true);
    }
    let gap = crate::engine::restore::GAP;
    assert_eq!(w.taker.restore(gap).unwrap().restored.len(), 0);
    let used = EthKeys::from_seed(&[11; 64]).unwrap().key(3).unwrap();
    w.b.with(|st| st.nonces.insert(used.address(), 1));
    assert!(w.taker.restore(gap).is_err(), "one operator shows it used");
}

/// One operator says that every address was used: no swap starts, and once it stops, the next one starts at
/// the index that was next before. (The counter is the Bitcoin pairs' too.)
#[test]
fn a_start_that_finds_no_index_takes_none() {
    let w = world();
    w.b.with(|st| st.nonce = 5);
    let pair = EvmPair {
        asset: Asset::Eth,
        direction: EvmDirection::BuyLtr,
    };
    let api = Local(w.maker.clone());
    let quote = EvmQuoteRequest {
        pair,
        amount_c1: WEI,
    };
    let q = api.quote(&quote).unwrap();
    let maker = w.maker.maker_identity().unwrap();
    for _ in 0..5 {
        w.taker.taker_accept(&api, &maker, &q, None).unwrap_err();
    }
    assert_eq!(w.taker.counter.index().unwrap(), 0);
    w.b.with(|st| st.nonce = 0);
    let id = w.taker.taker_accept(&api, &maker, &q, None).unwrap();
    assert_eq!(w.taker_store.get(&id).unwrap().unwrap().n, 0);
}

/// Starts at the same moment never share an index.
#[test]
fn starts_at_the_same_moment_take_different_indices() {
    let counter = MemStore::default();
    let taken = Mutex::new(Vec::new());
    let ready = std::sync::Barrier::new(8);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                ready.wait();
                for _ in 0..50 {
                    let free = |n| Ok(n % 3 != 0);
                    if let Ok(SwapIndex(n)) = take_index(&counter, free) {
                        taken.lock().unwrap().push(n);
                    }
                }
            });
        }
    });
    let mut taken = taken.into_inner().unwrap();
    let all = taken.len();
    taken.sort_unstable();
    taken.dedup();
    assert!(all > 50, "{all}");
    assert_eq!(taken.len(), all);
    assert!(taken.iter().all(|n| n % 3 != 0));
}

/// As for the Bitcoin pairs: a swap that starts and locks while a restore reads keeps its one record.
#[test]
fn a_swap_started_during_a_restore_has_one_record() {
    let w = world();
    w.taker.counter.bump_index_past(4).unwrap();
    let mut started = false;
    let mut during = || {
        if std::mem::replace(&mut started, true) {
            return;
        }
        for s in [&w.a, &w.b] {
            s.with(|st| st.balance = 100 * WEI);
        }
        let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
        assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
        let rec = w.taker_store.get(&id).unwrap().unwrap();
        assert_eq!(rec.n, 5);
        let p = rec.eth_lock.unwrap();
        let from = EthKeys::from_seed(&[11; 64]).unwrap().key(5).unwrap();
        for s in [&w.a, &w.b] {
            s.with(|st| {
                let lid = lock_id(31_337, &CONTRACT, &p);
                let blk = st.blocks[&100];
                st.logs
                    .push(locked_log(CONTRACT, lid, &p, &rec.eth_memo, &blk));
                st.status.insert(lid, Status::Locked);
                st.nonces.insert(from.address(), 1);
                st.balance = 0;
            });
        }
    };
    let gap = crate::engine::restore::GAP;
    let report = w.taker.restore_with(gap, &mut during).unwrap();
    assert_eq!(report.restored.len(), 0);
    assert_eq!(w.taker_store.list().unwrap().len(), 1);
}
