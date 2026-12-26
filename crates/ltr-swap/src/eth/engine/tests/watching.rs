//! A maker's swap of an Ethereum pair whose record names no lock of its own: an older copy of the
//! records put back after the lock was sent, or a stranger's payment. Nothing is locked then, and what
//! the chains show is still claimed and refunded.

use super::*;
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::eth::terms::EvmTerms;
use crate::rounds::{MAX_GAP, MemRounds, RoundBook, Rounds};
use crate::store::SwapStore as _;

const BOTH: [EvmDirection; 2] = [EvmDirection::SellLtr, EvmDirection::BuyLtr];
/// Longer than the pause between two looks.
const PAUSE: u64 = 3_700;

/// Both chains and the clock at `t`, with a new block on each.
pub(super) fn at(w: &World, t: u64) {
    w.ltr.set_time(t).unwrap();
    w.ltr.mine(1).unwrap();
    w.eth_to((t - T0 + 1_200) / 12 + 1);
}

/// As [`at`], with Lataris' median time past at `t` too.
pub(super) fn pass(w: &World, t: u64) {
    w.ltr.mine_until_mtp_above(t).unwrap();
    at(w, t.max(w.ltr.tip().unwrap().time) + 60);
}

fn on_both(w: &World, f: impl Fn(&mut crate::eth::fake::FakeState)) {
    for s in [&w.a, &w.b] {
        s.with(&f);
    }
}

/// The swap's lock in the contract: the taker's when it buys LTR, else the maker's.
pub(super) fn lock_in_contract(terms: &EvmTerms) -> (LockParams, Vec<u8>, [u8; 32]) {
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
pub(super) struct Locked {
    pub(super) w: World,
    pub(super) id: [u8; 16],
    pub(super) terms: EvmTerms,
    copy: EvmSwapRecord,
}

pub(super) fn locked(direction: EvmDirection) -> Locked {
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
    kit_reading(w, record, w, &w.ltr)
}

/// The same with the operators of `eth` and a Lataris node that shows `ltr`.
fn kit_reading(
    w: &World,
    record: &EvmSwapRecord,
    eth: &World,
    ltr: &SimLataris,
) -> (EvmEngine, Arc<EvmMemStore>) {
    let store = Arc::new(EvmMemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let kit = maker_reading(w, vec![eth.a.clone(), eth.b.clone()], ltr, &store);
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

/// The same when x is known, from a claim of the taker that lost to the refund: the maker's lock came back all the
/// same, and the swap says so.
#[test]
fn a_watched_lock_that_came_back_is_refunded_also_if_x_is_known() {
    for direction in BOTH {
        let Locked { w, id, terms, copy } = locked(direction);
        let (kit, store) = kit_on(&w, &copy);
        pass(&w, terms.t2);
        goes_on(&w, &kit, &id, (2, 60));
        eth_status(&w, &terms, Status::Refunded);
        pass(&w, terms.t1);
        for _ in 0..3 {
            let _ = w.taker.step(&id);
            at(&w, w.clock.now() + 60);
        }
        let mut rec = store.get(&id).unwrap().unwrap();
        rec.preimage = Some(taker_x(&w, &id));
        rec.version += 1;
        store.put(&rec).unwrap();
        let end = goes_on(&w, &kit, &id, (2, PAUSE));
        let rec = store.get(&id).unwrap().unwrap();
        assert_eq!(end, State::Refunded, "{direction:?}: {:?}", rec.log);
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

/// The claim of the taker's LTR with x ends a watched swap only as deep as it ends any other: a
/// reorganisation of fewer blocks could still take it back. The same for the taker's claim of the maker's.
#[test]
fn a_claim_is_final_at_the_agreed_depth() {
    const DEPTH: u32 = 6;
    for direction in BOTH {
        let Locked { w, id, terms, copy } = locked(direction);
        let mut copy = copy;
        let mut deep = terms.clone();
        deep.confirmations_c1 = DEPTH;
        deep.confirmations_c2 = DEPTH;
        copy.terms.bytes = deep.encode();
        pass(&w, terms.lock_by + 1);
        let (kit, store) = kit_on(&w, &copy);
        taker_claims(&w, &id, &terms);
        goes_on(&w, &kit, &id, (1, 330));
        let op = match direction {
            EvmDirection::SellLtr => store.get(&id).unwrap().unwrap().ltr_outpoint.unwrap(),
            EvmDirection::BuyLtr => {
                let all = w.ltr.wallet("x").find_tree_outputs(&terms.lataris_root);
                all.unwrap()[0].outpoint
            }
        };
        let mut seen = 0;
        while seen < DEPTH {
            let spend = w.ltr.wallet("x").find_spend(&op).unwrap().unwrap();
            seen = spend.confirmations;
            assert!(spend.preimage.is_some(), "{direction:?}: claimed with x");
            let spent = kit.ltr_spent(&deep, &op, DEPTH).unwrap();
            let is_final = matches!(spent, crate::engine::watching::Spent::Final { .. });
            assert_eq!(is_final, seen >= DEPTH, "{direction:?}: {seen} deep");
            if direction == EvmDirection::SellLtr && seen < DEPTH {
                let state = kit.step(&id).unwrap();
                assert!(!state.is_final(), "{direction:?}: {seen} deep");
            }
            // Longer than the pause between two looks: each could end it.
            at(&w, w.clock.now() + 330);
        }
        if direction == EvmDirection::SellLtr {
            assert_eq!(kit.step(&id).unwrap(), State::Done);
        }
    }
}

/// One operator says for ever that the maker's locks are open: once the taker's side is settled these
/// swaps no longer count towards the limits. While a lock is shown open its refund is still followed
/// in every step, for without it the taker could still claim that lock.
#[test]
fn a_settled_swap_counts_towards_no_limit() {
    for real in [false, true] {
        let w = world();
        let (id, terms) = funded(&w, EvmDirection::SellLtr);
        let copy = w.maker_store.get(&id).unwrap().unwrap();
        if real {
            eth_locked(&terms, &[&w.a, &w.b]);
        } else {
            let (_, _, lid) = lock_in_contract(&terms);
            w.b.with(|st| st.status.insert(lid, Status::Locked));
        }
        let (kit, store) = kit_on(&w, &copy);
        let counted = || store.get(&id).unwrap().unwrap().counted_state();
        assert_eq!(goes_on(&w, &kit, &id, (1, 330)), State::Watching);
        assert_eq!(counted(), State::Locked, "{real}: the taker's is open");
        pass(&w, terms.t1);
        for _ in 0..3 {
            w.taker.step(&id).unwrap();
            at(&w, w.clock.now() + 60);
        }
        assert!(!goes_on(&w, &kit, &id, (1, PAUSE)).is_final());
        assert_eq!(counted(), State::Abandoned, "{real}: it has it back");
        let before = sent(&store, &id, EthTxKind::Refund);
        goes_on(&w, &kit, &id, (3, 60));
        let after = sent(&store, &id, EthTxKind::Refund);
        assert!(after >= before + 2, "{real}: {before}, {after}");
        assert_eq!(counted(), State::Abandoned, "{real}");
    }
}

/// The calldata of the claims `s` was given.
fn claims_given(s: &FakeSource, store: &EvmMemStore, id: &[u8; 16]) -> Vec<Vec<u8>> {
    let txs = store.get(id).unwrap().unwrap().eth_txs;
    let of = |raw: Vec<u8>| txs.iter().find(|t| t.raw == raw).unwrap().data.clone();
    new_raws(s).into_iter().map(of).collect()
}

/// The lock of the taker with another memo, as `sources` show it from now on.
fn one_more_lock(terms: &EvmTerms, memo: u8, sources: &[&Arc<FakeSource>]) -> LockParams {
    let memo = vec![memo; 78];
    let p = terms.eth_lock(&memo);
    let lid = lock_id(31_337, &CONTRACT, &p);
    for s in sources {
        s.with(|st| {
            let blk = *st.blocks.values().next_back().unwrap();
            st.logs.push(locked_log(CONTRACT, lid, &p, &memo, &blk));
            st.status.insert(lid, Status::Locked);
        });
    }
    p
}

/// One operator shows locks of the taker that it made up, as many as it likes, and the real one not. The
/// real one is claimed at once through the honest operator, which is given nothing else: what is made up
/// costs gas only at the address of the operator that shows it.
#[test]
fn made_up_locks_neither_hide_the_real_one_nor_cost_gas_elsewhere() {
    for made_up in [1, 4, 9] {
        for liar_first in [true, false] {
            let Locked { w, id, terms, copy } = locked(EvmDirection::BuyLtr);
            let (p, _, real) = lock_in_contract(&terms);
            w.b.with(|st| {
                st.logs.clear();
                st.status.remove(&real);
            });
            for i in 0..made_up {
                one_more_lock(&terms, 0x10 + i, &[&w.b]);
            }
            let store = Arc::new(EvmMemStore::default());
            let mut record = copy.clone();
            record.version = 0;
            store.put(&record).unwrap();
            let mut ops: Vec<Arc<dyn EthSource>> = vec![w.a.clone(), w.b.clone()];
            if liar_first {
                ops.reverse();
            }
            let kit = maker_with(&w, ops, &store);
            pass(&w, terms.lock_by + 1);
            goes_on(&w, &kit, &id, (1, 330));
            taker_claims(&w, &id, &terms);
            goes_on(&w, &kit, &id, (3, 330));
            let what = format!("{made_up} made up, first {liar_first}");
            let claim = crate::eth::contract::claim_data(&p, &taker_x(&w, &id));
            let given = claims_given(&w.a, &store, &id);
            assert!(!given.is_empty(), "{what}: no claim of the real lock");
            assert!(given.iter().all(|d| *d == claim), "{what}: of another");
            let given = claims_given(&w.b, &store, &id);
            assert!(!given.contains(&claim), "{what}: not shown there");
            let mut kinds = given;
            kinds.sort();
            kinds.dedup();
            assert!(kinds.len() <= 4, "{what}: {}", kinds.len());
            // It was only behind: it gets the claim as soon as it shows the lock.
            w.b.with(|st| st.status.insert(real, Status::Locked));
            goes_on(&w, &kit, &id, (0, 0));
            let given = claims_given(&w.b, &store, &id);
            assert!(given.contains(&claim), "{what}");
        }
    }
}

/// The second operator adds a lock that it made up, and is honest about the status of the real one: once
/// that is claimed, the swap is over, whichever lock is looked at first.
#[test]
fn a_made_up_lock_does_not_keep_a_claimed_swap_open() {
    for made_up_first in [true, false] {
        let Locked { w, id, terms, copy } = locked(EvmDirection::BuyLtr);
        let (p, _, _) = lock_in_contract(&terms);
        if made_up_first {
            w.b.with(|st| st.logs.clear());
        }
        one_more_lock(&terms, 0x10, &[&w.b]);
        let store = Arc::new(EvmMemStore::default());
        let mut record = copy;
        record.version = 0;
        store.put(&record).unwrap();
        let kit = maker_with(&w, vec![w.b.clone(), w.a.clone()], &store);
        pass(&w, terms.lock_by + 1);
        goes_on(&w, &kit, &id, (1, 330));
        taker_claims(&w, &id, &terms);
        assert_eq!(goes_on(&w, &kit, &id, (2, 330)), State::Claiming);
        eth_status(&w, &terms, Status::Claimed);
        let end = goes_on(&w, &kit, &id, (3, PAUSE));
        assert_eq!(end, State::Done, "{made_up_first}");
        assert_eq!(store.get(&id).unwrap().unwrap().eth_lock, Some(p));
    }
}

/// The taker locked twice. Both locks are claimed in the same block, each by a call of its own, one behind
/// the other at the operator's address, also at one that does not count what waits in its mempool.
#[test]
fn two_locks_of_the_taker_are_two_claims() {
    for counts_pool in [true, false] {
        let Locked { w, id, terms, copy } = locked(EvmDirection::BuyLtr);
        let (first, _, _) = lock_in_contract(&terms);
        let second = one_more_lock(&terms, 0x10, &[&w.a, &w.b]);
        let store = Arc::new(EvmMemStore::default());
        let mut record = copy;
        record.version = 0;
        store.put(&record).unwrap();
        let node = Node::new(&w.a, &store, counts_pool);
        let kit = maker_with(&w, vec![node.clone(), w.b.clone()], &store);
        pass(&w, terms.lock_by + 1);
        goes_on(&w, &kit, &id, (1, 330));
        taker_claims(&w, &id, &terms);
        let x = taker_x(&w, &id);
        let mut open: Vec<_> = [first, second]
            .iter()
            .map(|p| crate::eth::contract::claim_data(p, &x))
            .collect();
        kit.step(&id).unwrap();
        for t in node.block() {
            let at = open.iter().position(|d| *d == t.data);
            open.remove(at.expect("a claim of a lock that is open"));
        }
        assert!(open.is_empty(), "{counts_pool}: {} left", open.len());
    }
}

/// The lock was sent, and neither the node nor an operator shows a trace of it. An older copy of the records
/// sends no second one: by this device's clock, or by Lataris' time if that clock is wrong, the service
/// stood still since the copy was made. After an ordinary restart what was accepted is locked.
#[test]
fn an_older_copy_sends_no_second_lock_that_nothing_shows() {
    for direction in BOTH {
        for (away, clock_is_right, locks) in [(60, true, 1), (600, true, 0), (600, false, 0)] {
            let w = world();
            let (id, terms) = funded(&w, direction);
            let copy = w.maker_store.get(&id).unwrap().unwrap();
            let (kit, store) = kit_on(&w, &copy);
            let counter = Arc::new(MemStore::default());
            counter.bump_index_past(copy.n).unwrap();
            let then = w.clock.now();
            let ran = Rounds {
                last: then,
                locks_from: 0,
                since: 0,
            };
            let book = Arc::new(MemRounds::new(counter, Some(ran)));
            let kit = kit.with_rounds(book.clone());
            if away > MAX_GAP {
                w.ltr.mine_until_mtp_above(then + away).unwrap();
            }
            at(&w, then + away);
            if !clock_is_right {
                w.clock.set(then);
            }
            for _ in 0..3 {
                let _ = kit.step(&id);
                book.beat(kit.time()).unwrap();
            }
            let what = format!("{direction:?}, {away}, {clock_is_right}");
            let own = match direction {
                EvmDirection::SellLtr => sent(&store, &id, EthTxKind::Lock),
                EvmDirection::BuyLtr => on_lataris(&w, &terms).0,
            };
            assert_eq!(own, locks, "{what}");
            let rec = store.get(&id).unwrap().unwrap();
            assert_eq!(
                rec.state == State::Watching,
                locks == 0,
                "{what}: {:?}",
                rec.log
            );
        }
    }
}

/// The chains as operators and a node show them that are behind, without the swap: their tips are of
/// before it, or (`syncing`, Lataris) of a few minutes ago while the node knows of later blocks.
fn behind(w: &World, syncing: bool) -> World {
    let old = world();
    if syncing {
        old.ltr.set_time(w.clock.now() - 300).unwrap();
        old.ltr.mine(1).unwrap();
        old.ltr.set_syncing(true).unwrap();
    }
    old
}

/// `kit`, whose sources are behind, steps three times and does not end the swap.
fn stays(w: &World, (kit, store): &(EvmEngine, Arc<EvmMemStore>), id: &[u8; 16], at: &str) {
    for _ in 0..3 {
        let state = kit.step(id).unwrap();
        let rec = store.get(id).unwrap().unwrap();
        assert!(!state.is_final(), "{at}: {:?}", rec.log);
        w.clock.advance(400);
        at_now(w);
    }
}

/// A new block on both chains, now.
fn at_now(w: &World) {
    at(w, w.clock.now());
}

/// What operators and a node do not show that are behind was not "never paid": the swap does not end, and
/// once they are at their tips the taker's lock is claimed.
#[test]
fn sources_that_are_behind_end_nothing() {
    for direction in BOTH {
        for syncing in [false, true] {
            let case = format!("{direction:?}, syncing: {syncing}");
            let Locked { w, id, terms, copy } = locked(direction);
            pass(&w, terms.lock_by + 1);
            let old = behind(&w, syncing);
            let kit = kit_reading(&w, &copy, &old, &old.ltr);
            stays(&w, &kit, &id, &case);
            let (kit, store) = kit_on(&w, &kit.1.get(&id).unwrap().unwrap());
            taker_claims(&w, &id, &terms);
            goes_on(&w, &kit, &id, (3, 330));
            assert!(kit_claimed(&w, &terms, &store, &id), "{case}");

            // Only the taker's chain is behind, and the maker's lock did not reach a block yet.
            let w = world();
            let (id, terms) = funded(&w, direction);
            let copy = w.maker_store.get(&id).unwrap().unwrap();
            pass(&w, terms.lock_by + 1);
            let old = behind(&w, syncing);
            let kit = match direction {
                EvmDirection::SellLtr => kit_reading(&w, &copy, &w, &old.ltr),
                EvmDirection::BuyLtr => kit_reading(&w, &copy, &old, &w.ltr),
            };
            stays(&w, &kit, &id, &case);
        }
    }
}

/// The whole computer was put back with the records, its nodes too: at their tips by all they say, with recent
/// blocks, but of before the gap. The swap does not end, and at today's tips the taker's lock is claimed.
#[test]
fn nodes_put_back_with_the_records_end_nothing() {
    for direction in BOTH {
        let old = world();
        let Locked { w, id, terms, copy } = locked(direction);
        let counter = Arc::new(MemStore::default());
        counter.bump_index_past(copy.n).unwrap();
        let ran = Rounds {
            last: w.clock.now() - 600,
            locks_from: 0,
            since: 0,
        };
        let book = Arc::new(MemRounds::new(counter, Some(ran)));
        let (kit, store) = kit_reading(&w, &copy, &old, &old.ltr);
        let kit = kit.with_rounds(book.clone());
        assert!(book.beat(kit.time()).unwrap());
        for _ in 0..3 {
            let state = kit.step(&id).unwrap();
            let rec = store.get(&id).unwrap().unwrap();
            assert!(!state.is_final(), "{direction:?}: {:?}", rec.log);
            w.clock.advance(20);
        }
        let (kit, store) = kit_on(&w, &store.get(&id).unwrap().unwrap());
        let kit = kit.with_rounds(book.clone());
        pass(&w, terms.lock_by + 1);
        taker_claims(&w, &id, &terms);
        for _ in 0..3 {
            book.beat(kit.time()).unwrap();
            goes_on(&w, &kit, &id, (1, 330));
        }
        assert!(kit_claimed(&w, &terms, &store, &id), "{direction:?}");
    }
}

/// Only the chain of the maker's own lock is behind: the taker has its lock back, but the maker's is still
/// out. The swap ends only after the maker has it back too.
#[test]
fn sources_that_are_behind_do_not_hide_the_unclaimed_lock() {
    for direction in BOTH {
        for syncing in [false, true] {
            let case = format!("{direction:?}, syncing: {syncing}");
            let Locked { w, id, terms, copy } = locked(direction);
            pass(&w, terms.t1);
            if direction == EvmDirection::SellLtr {
                for _ in 0..3 {
                    w.taker.step(&id).unwrap();
                    at(&w, w.clock.now() + 60);
                }
                assert!(on_lataris(&w, &terms).1.is_some(), "the taker has it back");
            } else {
                eth_status(&w, &terms, Status::Refunded);
            }
            let old = behind(&w, syncing);
            let kit = match direction {
                EvmDirection::SellLtr => kit_reading(&w, &copy, &old, &w.ltr),
                EvmDirection::BuyLtr => kit_reading(&w, &copy, &w, &old.ltr),
            };
            stays(&w, &kit, &id, &case);
            let (kit, store) = kit_on(&w, &kit.1.get(&id).unwrap().unwrap());
            goes_on(&w, &kit, &id, (1, 330));
            if direction == EvmDirection::SellLtr {
                assert!(sent(&store, &id, EthTxKind::Refund) > 0, "{case}");
            } else {
                assert_eq!(unspent(&w, &terms), 0, "{case}");
            }
        }
    }
}

/// As on a Bitcoin pair: without a note of when its service ran the maker locks nothing.
#[test]
fn a_maker_that_keeps_no_note_of_its_running_locks_nothing() {
    for direction in BOTH {
        let w = world();
        let (id, terms) = funded(&w, direction);
        let copy = w.maker_store.get(&id).unwrap().unwrap();
        let (mut kit, store) = kit_on(&w, &copy);
        kit.rounds = None;
        let _ = kit.step(&id);
        let own = match direction {
            EvmDirection::SellLtr => sent(&store, &id, EthTxKind::Lock),
            EvmDirection::BuyLtr => on_lataris(&w, &terms).0,
        };
        assert_eq!(own, 0, "{direction:?}");
        let state = store.get(&id).unwrap().unwrap().state;
        assert_eq!(state, State::Accepted, "{direction:?}");
    }
}

/// As on a Bitcoin pair: a swap accepted while a gap is not noted yet would never be locked, so it is refused.
#[test]
fn nothing_is_accepted_while_a_gap_is_not_noted() {
    let mut w = world();
    let old = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let copy = w.maker_store.get(&old).unwrap().unwrap();
    let (kit, _) = kit_on(&w, &copy);
    let counter = kit.counter.clone();
    counter.bump_index_past(copy.n).unwrap();
    let ran = Rounds {
        last: kit.time(),
        locks_from: 0,
        since: 0,
    };
    let book = Arc::new(MemRounds::new(counter.clone(), Some(ran)));
    w.maker = Arc::new(kit.with_rounds(book.clone()));
    let api = Local(w.maker.clone());
    let accept = || {
        let pair = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::BuyLtr,
        };
        let amount_c1 = WEI;
        let q = api.quote(&EvmQuoteRequest { pair, amount_c1 })?;
        let pk = w.maker.maker_identity()?;
        w.taker.taker_accept(&api, &pk, &q, None)
    };
    at(&w, w.clock.now() + 600);
    let index = counter.index().unwrap();
    let why = accept().unwrap_err().to_string();
    assert!(why.contains("stood still"), "{why}");
    assert_eq!(counter.index().unwrap(), index);
    assert!(book.beat(w.maker.time()).unwrap());
    accept().unwrap();
    w.ltr.mine_until_mtp_above(w.clock.now() + 400).unwrap();
    assert!(accept().is_err());
    assert!(book.beat(w.maker.time()).unwrap());
    accept().unwrap();
}

/// Nor does the kit lock (a second time) while its Lataris node is still catching up.
#[test]
fn a_node_that_is_behind_locks_nothing() {
    let Locked { w, id, terms, copy } = locked(EvmDirection::BuyLtr);
    let old = behind(&w, true);
    let (kit, store) = kit_reading(&w, &copy, &w, &old.ltr);
    assert_eq!(kit.step(&id).unwrap(), State::Accepted);
    let rec = store.get(&id).unwrap().unwrap();
    assert!(!rec.attention.is_empty(), "it says why");
    assert_eq!(on_lataris(&old, &terms).0, 0);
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

/// The LTR arrive, or come back, in a version of the claim or refund that the record does not know, as an
/// older copy of it: the spend of the lock says so.
#[test]
fn a_version_the_record_does_not_know_ends_the_swap() {
    let put_back = |store: &EvmMemStore, mut rec: EvmSwapRecord| {
        rec.version = store.get(&rec.id).unwrap().unwrap().version + 1;
        store.put(&rec).unwrap();
    };
    // A claim: the maker's, or the taker's.
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        let x = taker_x(w, &o.id);
        let (claimer, store, wallet) = match direction {
            EvmDirection::SellLtr => (&*w.maker, &w.maker_store, "maker"),
            EvmDirection::BuyLtr => (&w.taker, &w.taker_store, "taker"),
        };
        let mut rec = store.get(&o.id).unwrap().unwrap();
        let amount = o.terms.ltr_amount().unwrap();
        let all = w
            .ltr
            .wallet(wallet)
            .find_tree_outputs(&o.terms.lataris_root);
        let op = all.unwrap()[0].outpoint;
        let leaf = match direction {
            EvmDirection::SellLtr => o.terms.lataris_tree(&SpecTreeRules).unwrap().maker,
            EvmDirection::BuyLtr => claimer.taker_leaf(&rec, &o.terms).unwrap(),
        };
        let spend = || claimer.ltr_leaf_spend(&rec, op, amount, &leaf, Some(x), 0);
        let mined = spend().unwrap().0;
        w.ltr.set_fee_rate(3).unwrap();
        let known = spend().unwrap().0;
        assert_ne!(mined.txid, known.txid);
        w.ltr.wallet(wallet).broadcast(&mined).unwrap();
        at(w, w.clock.now() + 60);
        rec.state = State::Claiming;
        rec.preimage = Some(x);
        rec.ltr_outpoint = Some(op);
        rec.ltr_claim = Some(known);
        put_back(store, rec);
        assert_eq!(claimer.step(&o.id).unwrap(), State::Done, "{direction:?}");
    }
    // A refund: the taker's.
    let w = world();
    let (id, terms) = funded(&w, EvmDirection::SellLtr);
    w.ltr.set_mining_floor(3).unwrap();
    w.ltr.mine_until_mtp_above(terms.t1).unwrap();
    w.clock.set(w.ltr.tip().unwrap().time + 1);
    let mut state = w.taker.step(&id).unwrap();
    assert_eq!(state, State::Refunding);
    let older = w.taker_store.get(&id).unwrap().unwrap();
    w.ltr.set_fee_rate(3).unwrap();
    for _ in 0..40 {
        ltr_block(&w, 600);
        state = w.taker.step(&id).unwrap();
        if state == State::Refunded {
            break;
        }
    }
    assert_eq!(state, State::Refunded);
    put_back(&w.taker_store, older);
    assert_eq!(w.taker.step(&id).unwrap(), State::Refunded);
}
