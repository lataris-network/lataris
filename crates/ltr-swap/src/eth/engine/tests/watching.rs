//! A maker's swap of an Ethereum pair whose record names no lock of its own: an older copy of the
//! records put back after the lock was sent, or a stranger's payment. Nothing is locked then, and what
//! the chains show is still claimed and refunded.

use super::*;
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::eth::terms::EvmTerms;

const BOTH: [EvmDirection; 2] = [EvmDirection::SellLtr, EvmDirection::BuyLtr];
/// Longer than the pause between two looks.
const PAUSE: u64 = 3_700;

/// Both chains and the clock at `t`, with a new block on each.
fn at(w: &World, t: u64) {
    w.ltr.set_time(t).unwrap();
    w.ltr.mine(1).unwrap();
    w.eth_to((t - T0 + 1_200) / 12 + 1);
}

/// As [`at`], with Lataris' median time past at `t` too.
fn pass(w: &World, t: u64) {
    w.ltr.mine_until_mtp_above(t).unwrap();
    at(w, t.max(w.ltr.tip().unwrap().time) + 60);
}

fn on_both(w: &World, f: impl Fn(&mut crate::eth::fake::FakeState)) {
    for s in [&w.a, &w.b] {
        s.with(&f);
    }
}

/// The swap's lock in the contract: the taker's when it buys LTR, else the maker's.
fn lock_in_contract(terms: &EvmTerms) -> (LockParams, Vec<u8>, [u8; 32]) {
    let memo = match terms.pair.direction {
        EvmDirection::SellLtr => Vec::new(),
        EvmDirection::BuyLtr => vec![0x02; 78],
    };
    let p = terms.eth_lock(&memo);
    (p, memo, lock_id(31_337, &CONTRACT, &p))
}

/// The lock with that memo is mined now, as `sources` show it.
fn eth_locked(terms: &EvmTerms, sources: &[&Arc<FakeSource>]) {
    let (p, memo, lid) = lock_in_contract(terms);
    for s in sources {
        s.with(|st| {
            let blk = *st.blocks.values().next_back().unwrap();
            st.logs.push(locked_log(CONTRACT, lid, &p, &memo, &blk));
            st.status.insert(lid, Status::Locked);
        });
    }
}

fn eth_status(w: &World, terms: &EvmTerms, status: Status) {
    let (_, _, lid) = lock_in_contract(terms);
    on_both(w, |st| {
        st.status.insert(lid, status);
    });
}

/// A swap the taker has locked, deep enough for the maker.
fn funded(w: &World, direction: EvmDirection) -> ([u8; 16], EvmTerms) {
    let sells = direction == EvmDirection::SellLtr;
    let id = w.accept(Asset::Eth, direction, if sells { LTR } else { WEI });
    on_both(w, |st| st.balance = 100 * WEI);
    let terms = w.maker_store.get(&id).unwrap().unwrap().terms().unwrap();
    if sells {
        assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    } else {
        eth_locked(&terms, &[&w.a, &w.b]);
    }
    at(w, w.clock.now() + 60);
    (id, terms)
}

/// A swap both sides have locked, with the maker's record of before its lock.
struct Locked {
    w: World,
    id: [u8; 16],
    terms: EvmTerms,
    copy: EvmSwapRecord,
}

fn locked(direction: EvmDirection) -> Locked {
    let w = world();
    let (id, terms) = funded(&w, direction);
    let copy = w.maker_store.get(&id).unwrap().unwrap();
    assert_eq!(w.maker.step(&id).unwrap(), State::Locked, "{direction:?}");
    if direction == EvmDirection::SellLtr {
        eth_locked(&terms, &[&w.a, &w.b]);
    }
    at(&w, w.clock.now() + 60);
    Locked { w, id, terms, copy }
}

/// The kit started on `record` alone, with two operators.
fn kit_on(w: &World, record: &EvmSwapRecord) -> (EvmEngine, Arc<EvmMemStore>) {
    let store = Arc::new(EvmMemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let kit = maker_with(w, vec![w.a.clone(), w.b.clone()], &store);
    (kit, store)
}

/// The outputs at the swap's Lataris address of the agreed amount: how many, and the spend of the first.
fn on_lataris(w: &World, terms: &EvmTerms) -> (usize, Option<crate::lataris::LtrSpend>) {
    let wallet = w.ltr.wallet("maker");
    let amount = terms.ltr_amount().unwrap();
    let all = wallet.find_tree_outputs(&terms.lataris_root).unwrap();
    let locks: Vec<_> = all.iter().filter(|o| o.value == amount).collect();
    let spend = locks
        .first()
        .and_then(|o| wallet.find_spend(&o.outpoint).unwrap());
    (locks.len(), spend)
}

fn unspent(w: &World, terms: &EvmTerms) -> usize {
    let wallet = w.ltr.wallet("maker");
    let all = wallet.find_tree_outputs(&terms.lataris_root).unwrap();
    all.iter()
        .filter(|o| wallet.find_spend(&o.outpoint).unwrap().is_none())
        .count()
}

/// The taker claims the maker's lock, which shows x.
fn taker_claims(w: &World, id: &[u8; 16], terms: &EvmTerms) {
    let x = taker_x(w, id);
    match terms.pair.direction {
        EvmDirection::SellLtr => {
            let (_, _, lid) = lock_in_contract(terms);
            on_both(w, |st| {
                let blk = *st.blocks.values().next_back().unwrap();
                st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
                st.status.insert(lid, Status::Claimed);
            });
        }
        EvmDirection::BuyLtr => {
            let rec = w.taker_store.get(id).unwrap().unwrap();
            let amount = terms.ltr_amount().unwrap();
            let wallet = w.ltr.wallet("taker");
            let all = wallet.find_tree_outputs(&terms.lataris_root).unwrap();
            let op = all.iter().find(|o| o.value == amount).unwrap().outpoint;
            let leaf = w.taker.taker_leaf(&rec, terms).unwrap();
            let spend = w.taker.ltr_leaf_spend(&rec, op, amount, &leaf, Some(x), 0);
            wallet.broadcast(&spend.unwrap().0).unwrap();
        }
    }
    at(w, w.clock.now() + 60);
}

/// `kit` steps `n` times, `secs` apart, with a block on both chains each time.
fn goes_on(w: &World, kit: &EvmEngine, id: &[u8; 16], (n, secs): (usize, u64)) -> State {
    let mut state = kit.step(id).unwrap();
    for _ in 0..n {
        at(w, w.clock.now() + secs);
        state = kit.step(id).unwrap();
    }
    state
}

fn sent(store: &EvmMemStore, id: &[u8; 16], kind: EthTxKind) -> usize {
    let rec = store.get(id).unwrap().unwrap();
    rec.eth_txs.iter().filter(|t| t.kind == kind).count()
}

/// Whether the kit claimed the taker's lock with x: its claim is mined.
fn kit_claimed(w: &World, terms: &EvmTerms, store: &EvmMemStore, id: &[u8; 16]) -> bool {
    match terms.pair.direction {
        EvmDirection::SellLtr => on_lataris(w, terms).1.is_some_and(|s| s.preimage.is_some()),
        EvmDirection::BuyLtr => {
            let claimed = [&w.a, &w.b].map(|s| !claims_through(store, id, s).is_empty());
            if claimed == [true, true] {
                eth_status(w, terms, Status::Claimed);
            }
            claimed == [true, true]
        }
    }
}

/// How many locks the maker made: those at the Lataris address, or the kit's own Ethereum ones.
fn second_locks(w: &World, terms: &EvmTerms, store: &EvmMemStore, id: &[u8; 16]) -> usize {
    match terms.pair.direction {
        EvmDirection::SellLtr => sent(store, id, EthTxKind::Lock),
        EvmDirection::BuyLtr => on_lataris(w, terms).0 - 1,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    InTime,
    AfterLockBy,
    TimeCheckRefuses,
    Paused,
}

/// An older copy of the records put back after the maker's lock was sent, and after it was claimed,
/// whenever the kit starts: it locks nothing a second time and claims the taker's lock with x.
#[test]
fn an_older_copy_locks_once_and_claims() {
    for direction in BOTH {
        for claimed in [false, true] {
            for start in [
                Start::InTime,
                Start::AfterLockBy,
                Start::TimeCheckRefuses,
                Start::Paused,
            ] {
                let case = format!("{direction:?}, claimed: {claimed}, {start:?}");
                let Locked { w, id, terms, copy } = locked(direction);
                if claimed {
                    taker_claims(&w, &id, &terms);
                }
                match start {
                    Start::InTime | Start::Paused => {}
                    Start::AfterLockBy => pass(&w, terms.lock_by + 1),
                    Start::TimeCheckRefuses => pass(&w, terms.t2 - 5_000),
                }
                let (mut kit, store) = kit_on(&w, &copy);
                if start == Start::Paused {
                    kit = kit.with_pause(Arc::new(|| true));
                }
                goes_on(&w, &kit, &id, (1, 60));
                if !claimed {
                    taker_claims(&w, &id, &terms);
                }
                goes_on(&w, &kit, &id, (2, 330));
                let rec = store.get(&id).unwrap().unwrap();
                let why = format!("{case}: {:?} {:?}", rec.log, rec.attention);
                assert_eq!(second_locks(&w, &terms, &store, &id), 0, "{why}");
                assert!(kit_claimed(&w, &terms, &store, &id), "{why}");
                let end = goes_on(&w, &kit, &id, (3, 330));
                assert_eq!(end, State::Done, "{why}");
            }
        }
    }
}

/// The taker never claims: the kit takes its lock back after T2, though its record does not name it,
/// and the swap ends once the taker has its own back.
#[test]
fn an_older_copy_takes_the_unclaimed_lock_back() {
    for direction in BOTH {
        let Locked { w, id, terms, copy } = locked(direction);
        let (kit, store) = kit_on(&w, &copy);
        assert!(!goes_on(&w, &kit, &id, (1, 60)).is_final(), "{direction:?}");
        pass(&w, terms.t2);
        goes_on(&w, &kit, &id, (2, 60));
        let rec = store.get(&id).unwrap().unwrap();
        let why = format!("{direction:?}: {:?} {:?}", rec.log, rec.attention);
        if direction == EvmDirection::SellLtr {
            assert!(sent(&store, &id, EthTxKind::Refund) > 0, "{why}");
            eth_status(&w, &terms, Status::Refunded);
            pass(&w, terms.t1);
            for _ in 0..3 {
                w.taker.step(&id).unwrap();
                at(&w, w.clock.now() + 60);
            }
            let back = on_lataris(&w, &terms).1.unwrap();
            assert!(back.preimage.is_none(), "the taker has its LTR back");
        } else {
            assert_eq!(unspent(&w, &terms), 0, "{why}");
            pass(&w, terms.t1);
            eth_status(&w, &terms, Status::Refunded);
        }
        let end = goes_on(&w, &kit, &id, (2, PAUSE));
        assert_eq!(end, State::Refunded, "{why}");
        assert_eq!(second_locks(&w, &terms, &store, &id), 0, "{why}");
    }
}

/// Put back after the refund, or after the own claim: nothing is locked, and the swap ends.
#[test]
fn an_older_copy_put_back_at_the_end_locks_nothing() {
    for direction in BOTH {
        let Locked { w, id, terms, copy } = locked(direction);
        taker_claims(&w, &id, &terms);
        assert_eq!(w.maker.step(&id).unwrap(), State::Claiming, "{direction:?}");
        if direction == EvmDirection::BuyLtr {
            eth_status(&w, &terms, Status::Claimed);
        }
        at(&w, w.clock.now() + 60);
        let (kit, store) = kit_on(&w, &copy);
        let end = goes_on(&w, &kit, &id, (2, PAUSE));
        let log = store.get(&id).unwrap().unwrap().log;
        assert_eq!(end, State::Done, "{direction:?}: {log:?}");
        assert_eq!(second_locks(&w, &terms, &store, &id), 0, "{direction:?}");

        let Locked { w, id, terms, copy } = locked(direction);
        pass(&w, terms.t2);
        if direction == EvmDirection::SellLtr {
            eth_status(&w, &terms, Status::Refunded);
        }
        w.maker.step(&id).unwrap();
        at(&w, w.clock.now() + 60);
        let (kit, store) = kit_on(&w, &copy);
        assert!(!goes_on(&w, &kit, &id, (1, PAUSE)).is_final());
        assert_eq!(second_locks(&w, &terms, &store, &id), 0, "{direction:?}");
    }
}

/// The maker's lock is in no block at the first look, and is mined later: a swap whose taker has paid is
/// watched, so its x is read and the taker's lock claimed.
#[test]
fn a_lock_that_appears_later_is_still_seen() {
    for direction in BOTH {
        let w = world();
        let (id, terms) = funded(&w, direction);
        let copy = w.maker_store.get(&id).unwrap().unwrap();
        w.ltr.credit("stranger", 50_000_000).unwrap();
        pass(&w, terms.lock_by + 1);
        let (kit, store) = kit_on(&w, &copy);
        assert!(
            !goes_on(&w, &kit, &id, (1, 330)).is_final(),
            "{direction:?}"
        );
        match direction {
            EvmDirection::SellLtr => eth_locked(&terms, &[&w.a, &w.b]),
            EvmDirection::BuyLtr => stranger_pays(&w, &terms, terms.ltr_amount().unwrap()),
        }
        at(&w, w.clock.now() + 60);
        taker_claims(&w, &id, &terms);
        goes_on(&w, &kit, &id, (2, 330));
        assert!(kit_claimed(&w, &terms, &store, &id), "{direction:?}");
        let end = goes_on(&w, &kit, &id, (3, 330));
        assert_eq!(end, State::Done, "{direction:?}");
    }
}

/// Someone pays `value` to the swap's Lataris address.
fn stranger_pays(w: &World, terms: &EvmTerms, value: u64) {
    let s = w.ltr.wallet("stranger");
    let tx = s.build_fund_tree(&terms.lataris_root, value, None).unwrap();
    s.broadcast(&tx).unwrap();
    w.ltr.mine(1).unwrap();
}

/// Small payments at the maker's Lataris address stop the lock and nothing else: beside a real lock
/// they do not hide x, and those not worth their fee hold nothing open.
#[test]
fn dust_at_the_address_holds_nothing_up() {
    let Locked { w, id, terms, copy } = locked(EvmDirection::BuyLtr);
    w.ltr.credit("stranger", 50_000_000).unwrap();
    for i in 0..40 {
        stranger_pays(&w, &terms, 400 + i);
    }
    let (kit, store) = kit_on(&w, &copy);
    goes_on(&w, &kit, &id, (1, 60));
    taker_claims(&w, &id, &terms);
    goes_on(&w, &kit, &id, (2, 330));
    assert!(kit_claimed(&w, &terms, &store, &id));
    assert_eq!(goes_on(&w, &kit, &id, (3, 330)), State::Done);

    for (value, left) in [(400, 1), (60_000, 0)] {
        let w = world();
        w.ltr.credit("stranger", 50_000_000).unwrap();
        let (id, terms) = funded(&w, EvmDirection::BuyLtr);
        stranger_pays(&w, &terms, value);
        let (kit, store) = kit_on(&w, &w.maker_store.get(&id).unwrap().unwrap());
        assert_eq!(goes_on(&w, &kit, &id, (1, 330)), State::Watching);
        assert_eq!(on_lataris(&w, &terms).0, 0, "nothing is locked");
        let rec = store.get(&id).unwrap().unwrap();
        assert_eq!(rec.counted_state(), State::Abandoned, "nothing at risk");
        pass(&w, terms.t2);
        goes_on(&w, &kit, &id, (2, 330));
        assert_eq!(unspent(&w, &terms), left, "{value}");
        pass(&w, terms.t1);
        eth_status(&w, &terms, Status::Refunded);
        assert!(goes_on(&w, &kit, &id, (3, PAUSE)).is_final(), "{value}");
    }
}

/// An operator that does not answer, or says something else than the other, is never "nothing there":
/// no lock, no ending. What one shows is claimed and refunded.
#[test]
fn no_answer_neither_locks_nor_ends() {
    for direction in BOTH {
        // One operator down.
        let w = world();
        let (id, terms) = funded(&w, direction);
        let copy = w.maker_store.get(&id).unwrap().unwrap();
        let (kit, store) = kit_on(&w, &copy);
        w.b.with(|st| st.down = true);
        assert_eq!(goes_on(&w, &kit, &id, (1, 60)), State::Accepted);
        pass(&w, terms.lock_by + 1);
        assert!(
            !goes_on(&w, &kit, &id, (1, 330)).is_final(),
            "{direction:?}"
        );
        assert_eq!(sent(&store, &id, EthTxKind::Lock), 0);
        assert_eq!(
            on_lataris(&w, &terms).0,
            usize::from(direction == EvmDirection::SellLtr)
        );
    }
    // Only one of the two shows the maker's lock.
    let Locked { w, id, terms, copy } = locked(EvmDirection::SellLtr);
    let (_, _, lid) = lock_in_contract(&terms);
    w.b.with(|st| {
        st.status.remove(&lid);
        st.logs.clear();
    });
    let (kit, store) = kit_on(&w, &copy);
    assert_eq!(goes_on(&w, &kit, &id, (1, 60)), State::Watching);
    assert_eq!(sent(&store, &id, EthTxKind::Lock), 0);
    pass(&w, terms.t2);
    goes_on(&w, &kit, &id, (1, 60));
    assert!(sent(&store, &id, EthTxKind::Refund) > 0);
    // Only one of the two shows the taker's lock: once the time to lock is over, it is claimed with x.
    let Locked { w, id, terms, copy } = locked(EvmDirection::BuyLtr);
    w.b.with(|st| st.logs.clear());
    taker_claims(&w, &id, &terms);
    let (kit, store) = kit_on(&w, &copy);
    assert_eq!(goes_on(&w, &kit, &id, (1, 330)), State::Accepted);
    pass(&w, terms.lock_by + 1);
    goes_on(&w, &kit, &id, (2, 330));
    let rec = store.get(&id).unwrap().unwrap();
    assert!(
        sent(&store, &id, EthTxKind::Claim) > 0,
        "{:?}",
        rec.attention
    );
}

/// One operator makes up a lock of the maker: nothing is locked, only that operator is given a refund
/// (which fails there), and the swap ends once it stops.
#[test]
fn a_made_up_lock_costs_the_swap_and_one_refund_at_most() {
    let w = world();
    let (id, terms) = funded(&w, EvmDirection::SellLtr);
    let (_, _, lid) = lock_in_contract(&terms);
    w.b.with(|st| {
        st.status.insert(lid, Status::Locked);
    });
    let (kit, store) = kit_on(&w, &w.maker_store.get(&id).unwrap().unwrap());
    assert_eq!(goes_on(&w, &kit, &id, (1, 330)), State::Watching);
    pass(&w, terms.t2);
    goes_on(&w, &kit, &id, (2, 60));
    assert_eq!(sent(&store, &id, EthTxKind::Lock), 0);
    assert!(sent(&store, &id, EthTxKind::Refund) > 0);
    assert!(
        w.a.with(|st| st.sent.is_empty()),
        "the honest one sees none"
    );
    pass(&w, terms.t1);
    for _ in 0..3 {
        w.taker.step(&id).unwrap();
        at(&w, w.clock.now() + 60);
    }
    assert!(!goes_on(&w, &kit, &id, (2, PAUSE)).is_final());
    w.b.with(|st| {
        st.status.remove(&lid);
    });
    assert_eq!(goes_on(&w, &kit, &id, (2, PAUSE)), State::Abandoned);
}

/// A swap neither side paid for ends at once, as before.
#[test]
fn a_swap_nobody_paid_ends_at_once() {
    for direction in BOTH {
        let w = world();
        let sells = direction == EvmDirection::SellLtr;
        let id = w.accept(Asset::Eth, direction, if sells { LTR } else { WEI });
        let copy = w.maker_store.get(&id).unwrap().unwrap();
        pass(&w, copy.terms().unwrap().lock_by + 1);
        let (kit, _) = kit_on(&w, &copy);
        assert_eq!(kit.step(&id).unwrap(), State::Abandoned, "{direction:?}");
    }
}
