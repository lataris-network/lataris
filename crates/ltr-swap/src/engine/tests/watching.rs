//! A maker's swap whose record names no lock of its own: an older copy of the records put back after
//! the lock was sent, or a stranger's payment to the lock's address. Nothing is locked then, and
//! what the chains show is still claimed and refunded.

use super::*;
use crate::engine::watchdog;
use crate::engine::watching::Spent;
use crate::record::{LockOutPoint, SwapRecord};
use crate::rounds::{MemRounds, RoundBook, Rounds};
use crate::terms::Terms;

const BOTH: [Direction; 2] = [Direction::SellBtcForLtr, Direction::SellLtrForBtc];
/// Longer than the pause between two looks at the addresses.
const PAUSE: u64 = 3_700;

/// A swap the taker has locked, with a confirmation.
pub(super) fn funded(w: &World, direction: Direction) -> [u8; 16] {
    let sells_btc = direction == Direction::SellBtcForLtr;
    let id = w.accept(direction, if sells_btc { SATS } else { LTR });
    if sells_btc {
        w.deposit(&id, 150_000);
    }
    assert_eq!(w.taker_state(&id), State::Locked);
    w.advance(1);
    // It sees its own lock's output.
    assert_eq!(w.taker_state(&id), State::Locked);
    id
}

/// A swap both sides have locked, with the records of before the maker's lock and the taker's claim.
pub(super) struct Locked {
    pub(super) w: World,
    pub(super) id: [u8; 16],
    pub(super) terms: Terms,
    /// The maker's record without its lock.
    copy: SwapRecord,
    /// The taker's record without its claim: it takes its own lock back at T1 if it can.
    pub(super) taker_before: SwapRecord,
}

pub(super) fn locked(direction: Direction) -> Locked {
    let w = world();
    let id = funded(&w, direction);
    let copy = w.maker.store().get(&id).unwrap().unwrap();
    assert!(copy.own_lock.is_none());
    assert_eq!(w.maker_state(&id), State::Locked);
    w.advance(1);
    let taker_before = w.taker_store.get_sync(&id);
    let terms = w.terms(&id);
    Locked {
        w,
        id,
        terms,
        copy,
        taker_before,
    }
}

/// The kit started on `record` alone.
pub(super) fn kit_on(w: &World, record: &SwapRecord) -> (Engine, Arc<MemStore>) {
    kit_reading(w, record, (&w.btc, &w.ltr))
}

/// The same with nodes that show the chains `btc` and `ltr`.
fn kit_reading(
    w: &World,
    record: &SwapRecord,
    (btc, ltr): (&SimBitcoin, &SimLataris),
) -> (Engine, Arc<MemStore>) {
    let store = Arc::new(MemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let up = Arc::new(AtomicBool::new(false));
    let keys = SwapKeys::from_seed(&[2u8; 64], w.nets).unwrap();
    let paused = w.paused.clone();
    let kit = engine_blind(
        w.nets,
        [2u8; 64],
        store.clone(),
        btc,
        (&up, &w.maker_blind),
        ltr,
        "maker",
        &w.clock,
    )
    .with_funder(Arc::new(SimFunder {
        key: keys.deposit_key(1_000).unwrap(),
        source: btc.source("funder"),
    }))
    .with_pause(Arc::new(move || paused.load(Ordering::SeqCst)));
    (kit, store)
}

/// The values paid to the address of the maker's lock, spent or not.
fn paid_to_own(w: &World, terms: &Terms) -> Vec<u64> {
    match terms.direction {
        Direction::SellBtcForLtr => {
            let maker = w.ltr.wallet("maker");
            let all = maker.find_tree_outputs(&terms.lataris_root).unwrap();
            all.iter().map(|o| o.value).collect()
        }
        Direction::SellLtrForBtc => {
            let s = w.btc.source("x");
            let script = &terms.btc_script_pubkey;
            let txs = s.script_history(script, 0).unwrap();
            txs.iter()
                .flat_map(|t| s.tx(t).unwrap().unwrap().outputs)
                .filter(|o| o.script_pubkey == *script)
                .map(|o| o.value)
                .collect()
        }
    }
}

fn own_locks(w: &World, terms: &Terms) -> usize {
    let all = paid_to_own(w, terms);
    all.iter().filter(|v| **v == terms.amount_c2).count()
}

/// Someone pays `value` to the address of the maker's lock.
pub(super) fn stranger_pays(w: &World, terms: &Terms, value: u64) {
    match terms.direction {
        Direction::SellBtcForLtr => {
            w.ltr.credit("stranger", 10 * LTR).unwrap();
            let s = w.ltr.wallet("stranger");
            let tx = s.build_fund_tree(&terms.lataris_root, value, None).unwrap();
            s.broadcast(&tx).unwrap();
        }
        Direction::SellLtrForBtc => {
            w.btc.fund(&terms.btc_script_pubkey, value).unwrap();
        }
    }
    w.advance(1);
}

/// `kit` steps `n` times, a pause apart, with a block on both chains each time.
fn goes_on(w: &World, kit: &Engine, id: &[u8; 16], n: usize) -> State {
    let mut state = kit.step(id).unwrap();
    for _ in 0..n {
        w.advance(PAUSE);
        state = kit.step(id).unwrap();
    }
    state
}

/// Whether the taker, on `record`, gets its own lock back after T1, whatever it has of the maker's.
fn taken_back(w: &World, record: &SwapRecord, terms: &Terms) -> bool {
    w.pass(terms.t1);
    let store = Arc::new(MemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let up = Arc::new(AtomicBool::new(false));
    let seed = w.taker_keys_seed;
    let again = engine(seed, store, &w.btc, &up, &w.ltr, "taker", &w.clock);
    again.step(&record.id).unwrap();
    let mut record = again.store().get(&record.id).unwrap().unwrap();
    for _ in 0..3 {
        let _ = watchdog::take_back(&again, &mut record, terms);
        w.advance(60);
    }
    let own = record.own_outpoint.unwrap();
    let spent = again.spent(terms, &own, terms.confirmations_c1).unwrap();
    spent == (Spent::Final { with_x: false })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    InTime,
    AfterLockBy,
    TimeCheckRefuses,
    Paused,
}

impl Start {
    const ALL: [Self; 4] = [
        Self::InTime,
        Self::AfterLockBy,
        Self::TimeCheckRefuses,
        Self::Paused,
    ];

    fn reach(self, w: &World, terms: &Terms) {
        match self {
            Self::InTime => {}
            Self::Paused => w.paused.store(true, Ordering::SeqCst),
            Self::AfterLockBy => {
                w.pass(terms.lock_by + 1);
                w.advance(1);
            }
            // The chain of the taker's lock runs ahead: T1 is too near T2 then.
            Self::TimeCheckRefuses => {
                let ahead = w.clock.now() + 2_400;
                match terms.direction.c1() {
                    ChainId::Bitcoin => w.btc.mine_until_mtp_above(ahead).unwrap(),
                    _ => w.ltr.mine_until_mtp_above(ahead).unwrap(),
                }
                w.clock.set(ahead + 60);
                if terms.direction.c1() == ChainId::Bitcoin {
                    w.ltr.set_time(ahead).unwrap();
                    w.ltr.mine(1).unwrap();
                } else {
                    w.btc.set_time(ahead).unwrap();
                    w.btc.mine(1).unwrap();
                }
            }
        }
    }
}

/// An older copy of the records put back after the maker's lock was sent, and after it was claimed,
/// whenever the kit starts: it locks nothing a second time and claims the taker's lock with x.
#[test]
fn an_older_copy_locks_once_and_claims() {
    for direction in BOTH {
        for claimed in [false, true] {
            for start in Start::ALL {
                let at = format!("{direction:?}, claimed: {claimed}, {start:?}");
                let o = locked(direction);
                let w = &o.w;
                if claimed {
                    assert_eq!(w.taker_state(&o.id), State::Claiming, "{at}");
                    w.advance(1);
                }
                start.reach(w, &o.terms);
                let (kit, _) = kit_on(w, &o.copy);
                kit.step(&o.id).unwrap();
                kit.step(&o.id).unwrap();
                if !claimed {
                    assert_eq!(w.taker_state(&o.id), State::Claiming, "{at}");
                }
                let mut state = State::Accepted;
                for _ in 0..4 {
                    w.advance(300);
                    state = kit.step(&o.id).unwrap();
                    w.taker_state(&o.id);
                }
                assert_eq!(w.taker_state(&o.id), State::Done, "{at}");
                assert_eq!(own_locks(w, &o.terms), 1, "one lock: {at}");
                assert_eq!(state, State::Done, "the kit claims: {at}");
                let both = taken_back(w, &o.taker_before, &o.terms);
                assert!(!both, "the taker has both sides: {at}");
            }
        }
    }
}

/// The taker never claims: the kit takes its lock back after T2, though its record does not name it,
/// and the swap ends once the taker has its own back.
#[test]
fn an_older_copy_takes_the_unclaimed_lock_back() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        let (kit, store) = kit_on(w, &o.copy);
        assert!(!goes_on(w, &kit, &o.id, 1).is_final(), "{direction:?}");
        w.pass(o.terms.t2);
        goes_on(w, &kit, &o.id, 2);
        let own = own_unspent(w, &o.terms);
        assert_eq!(own, 0, "refunded: {direction:?}");
        assert!(taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
        let end = goes_on(w, &kit, &o.id, 2);
        let log = store.get_sync(&o.id).log;
        assert_eq!(end, State::Refunded, "{direction:?}: {log:?}");
        assert_eq!(own_locks(w, &o.terms), 1, "{direction:?}");
    }
}

/// The same when x is known, from a claim of the taker that lost to the refund: the maker's lock came back all the
/// same, and the swap says so.
#[test]
fn a_watched_lock_that_came_back_is_refunded_also_if_x_is_known() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        let (kit, store) = kit_on(w, &o.copy);
        w.pass(o.terms.t2);
        goes_on(w, &kit, &o.id, 2);
        assert_eq!(own_unspent(w, &o.terms), 0, "{direction:?}");
        assert!(taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
        let keys = SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap();
        let mut rec = store.get_sync(&o.id);
        rec.preimage = Some(*keys.preimage(o.taker_before.n).unwrap());
        rec.version += 1;
        store.put(&rec).unwrap();
        let end = goes_on(w, &kit, &o.id, 2);
        let log = store.get_sync(&o.id).log;
        assert_eq!(end, State::Refunded, "{direction:?}: {log:?}");
    }
}

/// The maker's Bitcoin lock was sent and lost, and its coins went elsewhere: once that payment is final, the lock can
/// never be made, and the swap ends. Before that it waits.
#[test]
fn a_lock_that_can_never_be_mined_ends_the_swap() {
    let w = world();
    let id = funded(&w, Direction::SellLtrForBtc);
    assert_eq!(w.maker_state(&id), State::Locked);
    w.btc.lose_mempool().unwrap();
    let keys = SwapKeys::from_seed(&[2; 64], NETS).unwrap();
    let wallet = SimFunder {
        key: keys.deposit_key(1_000).unwrap(),
        source: w.btc.source("funder"),
    };
    let elsewhere = wallet.fund(&[0x51], SATS, FeeRate(50_000)).unwrap();
    w.btc.source("x").broadcast(&elsewhere).unwrap();
    // Not while that payment can still be replaced.
    for _ in 0..3 {
        assert_eq!(w.maker_state(&id), State::Locked);
    }
    w.btc.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Abandoned);
}

/// How many outputs at the address of the maker's lock are unspent.
fn own_unspent(w: &World, terms: &Terms) -> usize {
    match terms.direction {
        Direction::SellBtcForLtr => {
            let maker = w.ltr.wallet("maker");
            let all = maker.find_tree_outputs(&terms.lataris_root).unwrap();
            let open =
                |o: &&crate::lataris::LtrOutput| maker.find_spend(&o.outpoint).unwrap().is_none();
            all.iter().filter(open).count()
        }
        Direction::SellLtrForBtc => {
            let s = w.btc.source("x");
            s.script_utxos(&terms.btc_script_pubkey, 0).unwrap().len()
        }
    }
}

/// Put back after the maker's lock was refunded: nothing is locked, and nothing is lost.
#[test]
fn an_older_copy_after_the_refund_locks_nothing() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        w.pass(o.terms.t2);
        assert_eq!(w.maker_state(&o.id), State::Refunding);
        w.advance(1);
        assert_eq!(w.maker_state(&o.id), State::Refunded);
        let (kit, _) = kit_on(w, &o.copy);
        goes_on(w, &kit, &o.id, 2);
        assert!(taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
        assert!(goes_on(w, &kit, &o.id, 2).is_final(), "{direction:?}");
        assert_eq!(own_locks(w, &o.terms), 1, "{direction:?}");
    }
}

/// Put back after the kit had claimed the taker's lock: nothing is left to do, and the swap ends.
#[test]
fn an_older_copy_after_the_own_claim_ends_done() {
    for direction in BOTH {
        for at_once in [false, true] {
            let o = locked(direction);
            let w = &o.w;
            assert_eq!(w.taker_state(&o.id), State::Claiming);
            assert_eq!(w.maker_state(&o.id), State::Claiming);
            if !at_once {
                w.advance(1);
                assert_eq!(w.maker_state(&o.id), State::Done);
            }
            let (kit, store) = kit_on(w, &o.copy);
            let end = goes_on(w, &kit, &o.id, 3);
            let rec = store.get_sync(&o.id);
            assert_eq!(end, State::Done, "{direction:?}, {at_once}: {:?}", rec.log);
            assert_eq!(own_locks(w, &o.terms), 1, "{direction:?}");
        }
    }
}

/// Put `rec` in the place of the record that `kit` has.
fn put_back(kit: &Engine, mut rec: SwapRecord) {
    let now = kit.store().get(&rec.id).unwrap().unwrap();
    rec.version = now.version + 1;
    kit.store().put(&rec).unwrap();
}

/// The claim was replaced at a higher fee, and the version before it is the one that was mined: the coins
/// arrived, as the spend of the lock says.
#[test]
fn an_earlier_version_of_the_own_claim_ends_the_swap() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert_eq!(w.taker_state(&o.id), State::Claiming);
        // Who claims BTC: the maker if the taker sells them.
        let (claimer, value) = match direction {
            Direction::SellBtcForLtr => (&w.maker, o.terms.amount_c1),
            Direction::SellLtrForBtc => (&w.taker, o.terms.amount_c2),
        };
        assert_eq!(claimer.step(&o.id).unwrap(), State::Claiming);
        let mut rec = claimer.store().get(&o.id).unwrap().unwrap();
        let Some(LockOutPoint::Bitcoin { outpoint }) = rec.other_outpoint else {
            panic!("{direction:?}: no lock");
        };
        let n = w.taker_store.get_sync(&o.id).n;
        let x = *w.taker.keys().preimage(n).unwrap();
        let rate = FeeRate(20_000);
        let next = claimer.btc_claim(&rec, &o.terms, outpoint, value, &x, rate);
        let next = next.unwrap();
        let first = rec.claim.replace(next.clone()).unwrap();
        assert_ne!(first.txid().unwrap(), next.txid().unwrap());
        w.advance(60);
        put_back(claimer, rec);
        assert_eq!(claimer.step(&o.id).unwrap(), State::Done, "{direction:?}");
    }
}

/// The same for a refund.
#[test]
fn an_earlier_version_of_the_own_refund_ends_the_swap() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        // Whose BTC come back: the taker's if it sells them.
        let (owner, value, t) = match direction {
            Direction::SellBtcForLtr => (&w.taker, o.terms.amount_c1, o.terms.t1),
            Direction::SellLtrForBtc => (&w.maker, o.terms.amount_c2, o.terms.t2),
        };
        w.pass(t);
        let mut state = owner.step(&o.id).unwrap();
        if state == State::RefundPending {
            state = owner.step(&o.id).unwrap();
        }
        assert_eq!(state, State::Refunding, "{direction:?}");
        let mut rec = owner.store().get(&o.id).unwrap().unwrap();
        let Some(LockOutPoint::Bitcoin { outpoint }) = rec.own_outpoint else {
            panic!("{direction:?}: no lock");
        };
        let rate = FeeRate(20_000);
        let next = watchdog::btc_refund_at(owner, &rec, &o.terms, outpoint, value, rate).unwrap();
        let first = rec.refund.replace(next.clone()).unwrap();
        assert_ne!(first.txid().unwrap(), next.txid().unwrap());
        w.advance(60);
        put_back(owner, rec);
        assert_eq!(owner.step(&o.id).unwrap(), State::Refunded, "{direction:?}");
    }
}

/// The maker's lock is in no block and no mempool at the first look, and confirms later: a swap whose
/// taker has paid is watched until T1, so the lock is claimed against, or taken back.
#[test]
fn a_lock_that_appears_later_is_still_seen() {
    for direction in BOTH {
        for claimed in [false, true] {
            let at = format!("{direction:?}, claimed: {claimed}");
            let w = world();
            let id = funded(&w, direction);
            let terms = w.terms(&id);
            let before = w.taker_store.get_sync(&id);
            let copy = w.maker.store().get(&id).unwrap().unwrap();
            w.pass(terms.lock_by + 1);
            let (kit, _) = kit_on(&w, &copy);
            assert!(!goes_on(&w, &kit, &id, 1).is_final(), "{at}");
            assert_eq!(own_locks(&w, &terms), 0, "{at}");
            // It confirms now: an output of the same amount, as the maker's own transaction made it.
            stranger_pays(&w, &terms, terms.amount_c2);
            if claimed {
                assert_eq!(w.taker_state(&id), State::Claiming, "{at}");
                goes_on(&w, &kit, &id, 2);
                assert!(!taken_back(&w, &before, &terms), "{at}");
                assert_eq!(goes_on(&w, &kit, &id, 1), State::Done, "{at}");
            } else {
                w.pass(terms.t2);
                goes_on(&w, &kit, &id, 2);
                assert_eq!(own_unspent(&w, &terms), 0, "refunded: {at}");
            }
        }
    }
}

/// Put back only after the taker had both sides: no claim of a lock that is gone is signed, and the
/// swap ends with a note that says what happened.
#[test]
fn an_older_copy_started_too_late_says_so() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert_eq!(w.taker_state(&o.id), State::Claiming);
        w.advance(60);
        assert!(taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
        let (kit, store) = kit_on(w, &o.copy);
        let end = goes_on(w, &kit, &o.id, 2);
        let rec = store.get_sync(&o.id);
        assert_eq!(end, State::Lost, "{direction:?}: {:?}", rec.log);
        assert!(rec.claim.is_none(), "{direction:?}: nothing to claim");
        let last = &rec.log.last().unwrap().event;
        assert!(last.contains("came back to it"), "{direction:?}: {last}");
        assert_eq!(own_locks(w, &o.terms), 1, "{direction:?}");
    }
}

/// A stranger's payment to the address of the maker's lock stops the swap and nothing else: nothing
/// is locked, a payment worth its fee goes to the maker, one that is not holds nothing open.
#[test]
fn a_strangers_payment_stops_the_lock_only() {
    for direction in BOTH {
        for (value, taken) in [(400, false), (60_000, true)] {
            let w = world();
            let id = funded(&w, direction);
            let terms = w.terms(&id);
            let before = w.taker_store.get_sync(&id);
            stranger_pays(&w, &terms, value);
            let copy = w.maker.store().get(&id).unwrap().unwrap();
            let (kit, _) = kit_on(&w, &copy);
            assert!(!goes_on(&w, &kit, &id, 1).is_final());
            assert_eq!(own_locks(&w, &terms), 0, "{direction:?}, {value}");
            w.pass(terms.t2);
            goes_on(&w, &kit, &id, 2);
            let left = usize::from(!taken);
            assert_eq!(own_unspent(&w, &terms), left, "{direction:?}, {value}");
            assert!(taken_back(&w, &before, &terms));
            let end = goes_on(&w, &kit, &id, 2);
            assert!(end.is_final(), "{direction:?}, {value}: {end:?}");
        }
    }
}

/// Many small payments beside the maker's real lock hide neither x nor the lock.
#[test]
fn dust_beside_the_lock_does_not_hold_the_claim() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        for i in 0..40 {
            stranger_pays(w, &o.terms, 400 + i);
        }
        let (kit, _) = kit_on(w, &o.copy);
        goes_on(w, &kit, &o.id, 1);
        assert_eq!(w.taker_state(&o.id), State::Claiming, "{direction:?}");
        w.advance(60);
        goes_on(w, &kit, &o.id, 2);
        assert!(!taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
        assert_eq!(goes_on(w, &kit, &o.id, 1), State::Done, "{direction:?}");
    }
}

/// A source that does not answer is never "nothing there": no lock, no ending, and both once it does.
#[test]
fn no_answer_neither_locks_nor_ends() {
    // The maker's lock is the Bitcoin one: its own address cannot be looked at.
    let w = world();
    let id = funded(&w, Direction::SellLtrForBtc);
    let terms = w.terms(&id);
    let copy = w.maker.store().get(&id).unwrap().unwrap();
    let (kit, store) = kit_on(&w, &copy);
    w.maker_blind.store(true, Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(kit.step(&id).unwrap(), State::Accepted);
    }
    assert_eq!(own_locks(&w, &terms), 0);
    assert!(!store.get_sync(&id).attention.is_empty(), "it says why");
    w.maker_blind.store(false, Ordering::SeqCst);
    assert_eq!(kit.step(&id).unwrap(), State::Locked, "it answers");
    assert_eq!(own_locks(&w, &terms), 1);

    // Past `lock_by` with a lock out that cannot be seen: not ended, and claimed once it can.
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        w.maker_blind.store(true, Ordering::SeqCst);
        w.pass(o.terms.lock_by + 1);
        let (kit, _) = kit_on(w, &o.copy);
        assert!(!goes_on(w, &kit, &o.id, 1).is_final(), "{direction:?}");
        w.maker_blind.store(false, Ordering::SeqCst);
        assert_eq!(w.taker_state(&o.id), State::Claiming, "{direction:?}");
        w.advance(60);
        goes_on(w, &kit, &o.id, 2);
        assert!(!taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
    }
}

/// A swap neither side paid for ends at once, as before.
#[test]
fn a_swap_nobody_paid_ends_at_once() {
    for direction in BOTH {
        let w = world();
        let sells_btc = direction == Direction::SellBtcForLtr;
        let id = w.accept(direction, if sells_btc { SATS } else { LTR });
        let terms = w.terms(&id);
        w.pass(terms.lock_by + 1);
        assert_eq!(w.maker_state(&id), State::Abandoned, "{direction:?}");
    }
}

/// Ten days: more than a quarter of [`kit_weeks_later`]'s.
const LATER: u64 = 864_000;

/// The kit on `record` five weeks later, with a `bitcoind` of its own.
fn kit_weeks_later(w: &World, record: &SwapRecord) -> (Engine, Arc<MemStore>) {
    for _ in 0..35 {
        w.advance(86_400);
    }
    let store = Arc::new(MemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let node = Arc::new(w.btc.source("own"));
    let kit = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&[2u8; 64], NETS).unwrap(),
        store: store.clone(),
        btc: Arc::new(BtcQuorum::own_node(node, NETS.bitcoin).with_sim_work()),
        ltr: Arc::new(w.ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap()
    .with_rounds(NeverStill::new(
        w.clock.clone(),
        Arc::new(w.ltr.wallet("maker")),
    ));
    (kit, store)
}

/// The maker's Bitcoin lock is weeks old, and the taker has its own back: it is taken back.
#[test]
fn an_unclaimed_lock_of_weeks_ago_is_taken_back() {
    let o = locked(Direction::SellLtrForBtc);
    let w = &o.w;
    assert!(taken_back(w, &o.taker_before, &o.terms));
    let (kit, store) = kit_weeks_later(w, &o.copy);
    goes_on(w, &kit, &o.id, 2);
    assert_eq!(own_unspent(w, &o.terms), 0);
    // (So long after T1 the kit looks at it every few days.)
    w.advance(LATER);
    let end = goes_on(w, &kit, &o.id, 1);
    assert_eq!(end, State::Refunded, "{:?}", store.get_sync(&o.id).log);
}

/// The taker's Bitcoin lock is weeks old, and still unspent: with the x shown long ago at the maker's lock
/// it is claimed.
#[test]
fn a_taken_lock_of_weeks_ago_is_claimed() {
    let o = locked(Direction::SellBtcForLtr);
    let w = &o.w;
    assert_eq!(w.taker_state(&o.id), State::Claiming);
    w.pass(o.terms.t1);
    let (kit, store) = kit_weeks_later(w, &o.copy);
    goes_on(w, &kit, &o.id, 1);
    w.advance(LATER);
    let end = goes_on(w, &kit, &o.id, 1);
    let rec = store.get_sync(&o.id);
    assert_eq!(end, State::Done, "{:?}, {:?}", rec.log, rec.attention);
    let open = w.btc.source("x");
    let open = open.script_utxos(&o.terms.btc_script_pubkey, 0);
    assert_eq!(open.unwrap(), [], "claimed");
}

/// Nothing of the swap is unspent any more: it ends, however old it is.
#[test]
fn an_old_swap_with_nothing_left_ends() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        w.pass(o.terms.t2);
        w.maker_state(&o.id);
        assert!(taken_back(w, &o.taker_before, &o.terms));
        let (kit, store) = kit_weeks_later(w, &o.copy);
        let end = goes_on(w, &kit, &o.id, 2);
        assert!(
            end.is_final(),
            "{direction:?}: {:?}",
            store.get_sync(&o.id).log
        );
    }
}

/// After T1 a Bitcoin source that does not list the taker's payments is no sign that none is left: with x
/// the lock is still to be claimed.
#[test]
fn a_silent_source_after_t1_ends_nothing() {
    let o = locked(Direction::SellBtcForLtr);
    let w = &o.w;
    assert_eq!(w.taker_state(&o.id), State::Claiming);
    w.pass(o.terms.t1);
    let (kit, store) = kit_on(w, &o.copy);
    w.maker_blind.store(true, Ordering::SeqCst);
    let state = goes_on(w, &kit, &o.id, 1);
    assert!(!state.is_final(), "{:?}", store.get_sync(&o.id).log);
    w.maker_blind.store(false, Ordering::SeqCst);
    assert_eq!(goes_on(w, &kit, &o.id, 3), State::Done);
}

/// An older copy does not sign the taker's early way out while a lock of the maker is out.
#[test]
fn an_older_copy_signs_no_abort() {
    let o = locked(Direction::SellLtrForBtc);
    let w = &o.w;
    // The taker did not see the maker's lock yet, or says so.
    let mut asks = o.taker_before.clone();
    asks.other_outpoint = None;
    for stepped in [false, true] {
        let (kit, _) = kit_on(w, &o.copy);
        if stepped {
            goes_on(w, &kit, &o.id, 1);
        }
        let api = LocalMaker {
            engine: Arc::new(kit),
        };
        let store = Arc::new(MemStore::default());
        asks.version = 0;
        store.put(&asks).unwrap();
        let up = Arc::new(AtomicBool::new(false));
        let seed = w.taker_keys_seed;
        let taker = engine(seed, store, &w.btc, &up, &w.ltr, "taker", &w.clock);
        assert!(taker.taker_abort(&o.id, &api).is_err(), "{stepped}");
    }
}

/// The chains as a node shows them that is behind, without the swap: its tip is of before it, or
/// (`syncing`) of a few minutes ago while it knows of later blocks.
fn behind(w: &World, syncing: bool) -> World {
    let old = world();
    if syncing {
        let t = w.clock.now() - 300;
        old.btc.set_time(t).unwrap();
        old.btc.mine(1).unwrap();
        old.btc.set_syncing(true).unwrap();
        old.ltr.set_time(t).unwrap();
        old.ltr.mine(1).unwrap();
        old.ltr.set_syncing(true).unwrap();
    }
    old
}

/// Only the node of the taker's lock is behind, and the maker's lock did not reach a block yet: the swap
/// goes on, for the taker did pay.
#[test]
fn a_taker_that_is_not_seen_yet_ends_nothing() {
    for direction in BOTH {
        for syncing in [false, true] {
            let at = format!("{direction:?}, syncing: {syncing}");
            let w = world();
            let id = funded(&w, direction);
            let copy = w.maker.store().get(&id).unwrap().unwrap();
            w.pass(copy.terms().unwrap().lock_by + 3_600);
            let old = behind(&w, syncing);
            let nodes = match direction {
                Direction::SellBtcForLtr => (&old.btc, &w.ltr),
                Direction::SellLtrForBtc => (&w.btc, &old.ltr),
            };
            let (kit, store) = kit_reading(&w, &copy, nodes);
            for _ in 0..3 {
                let state = kit.step(&id).unwrap();
                assert!(!state.is_final(), "{at}: {:?}", store.get_sync(&id).log);
                w.advance(1);
            }
        }
    }
}

/// What nodes do not show that are still catching up was not "never paid": the swap does not end, and
/// once they are at their tips the taker's lock is claimed.
#[test]
fn nodes_that_are_behind_end_nothing() {
    for direction in BOTH {
        for syncing in [false, true] {
            let at = format!("{direction:?}, syncing: {syncing}");
            let o = locked(direction);
            let w = &o.w;
            w.pass(o.terms.lock_by + 1);
            let old = behind(w, syncing);
            let (kit, store) = kit_reading(w, &o.copy, (&old.btc, &old.ltr));
            for _ in 0..3 {
                let state = kit.step(&o.id).unwrap();
                assert!(!state.is_final(), "{at}: {:?}", store.get_sync(&o.id).log);
                w.advance(1);
            }
            let (kit, _) = kit_on(w, &store.get_sync(&o.id));
            assert_eq!(w.taker_state(&o.id), State::Claiming, "{at}");
            w.advance(1);
            goes_on(w, &kit, &o.id, 2);
            assert!(!taken_back(w, &o.taker_before, &o.terms), "{at}");
        }
    }
}

/// One node is behind, the one of the maker's own lock: the taker has its lock back, but the maker's is
/// still out. The swap ends only after the maker has it back too.
#[test]
fn a_node_that_is_behind_does_not_hide_the_unclaimed_lock() {
    for direction in BOTH {
        for syncing in [false, true] {
            let at = format!("{direction:?}, syncing: {syncing}");
            let o = locked(direction);
            let w = &o.w;
            assert!(taken_back(w, &o.taker_before, &o.terms), "{at}");
            let old = behind(w, syncing);
            let nodes = match direction {
                Direction::SellBtcForLtr => (&w.btc, &old.ltr),
                Direction::SellLtrForBtc => (&old.btc, &w.ltr),
            };
            let (kit, store) = kit_reading(w, &o.copy, nodes);
            for _ in 0..3 {
                let state = kit.step(&o.id).unwrap();
                assert!(!state.is_final(), "{at}: {:?}", store.get_sync(&o.id).log);
                w.advance(1);
            }
            // At its tip a few minutes later, it is looked at again soon.
            let (kit, _) = kit_on(w, &store.get_sync(&o.id));
            w.advance(330);
            kit.step(&o.id).unwrap();
            w.advance(1);
            assert_eq!(own_unspent(w, &o.terms), 0, "{at}");
            assert_eq!(goes_on(w, &kit, &o.id, 2), State::Refunded, "{at}");
        }
    }
}

/// Nor does the kit lock (a second time) while the node of its own lock is still catching up.
#[test]
fn a_node_that_is_behind_locks_nothing() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        let old = behind(w, true);
        let nodes = match direction {
            Direction::SellBtcForLtr => (&w.btc, &old.ltr),
            Direction::SellLtrForBtc => (&old.btc, &w.ltr),
        };
        let (kit, store) = kit_reading(w, &o.copy, nodes);
        assert_eq!(kit.step(&o.id).unwrap(), State::Accepted, "{direction:?}");
        let rec = store.get_sync(&o.id);
        assert!(!rec.attention.is_empty(), "it says why");
        assert_eq!(own_locks(&old, &o.terms), 0, "{direction:?}");
    }
}

/// The early way out is not signed while bitcoind does not show whether the maker's lock is out.
#[test]
fn no_abort_is_signed_while_bitcoind_is_behind() {
    for syncing in [false, true] {
        let o = locked(Direction::SellLtrForBtc);
        let w = &o.w;
        for _ in 0..15 {
            w.advance(600);
        }
        let old = behind(w, syncing);
        let (kit, _) = kit_reading(w, &o.copy, (&old.btc, &w.ltr));
        // The taker did not see the maker's lock yet, or says so.
        let mut asks = o.taker_before.clone();
        asks.other_outpoint = None;
        asks.version = 0;
        let store = Arc::new(MemStore::default());
        store.put(&asks).unwrap();
        let up = Arc::new(AtomicBool::new(false));
        let seed = w.taker_keys_seed;
        let taker = engine(seed, store, &w.btc, &up, &w.ltr, "taker", &w.clock);
        let api = LocalMaker {
            engine: Arc::new(kit),
        };
        assert!(taker.taker_abort(&o.id, &api).is_err(), "{syncing}");
    }
}

/// What a swap that is only watched counts as for the maker's limits: something at risk only if the
/// taker paid and an output as large as the maker's lock is unspent, whoever made it.
#[test]
fn a_watched_swap_counts_only_with_coins_at_risk() {
    for direction in BOTH {
        let o = locked(direction);
        let (kit, store) = kit_on(&o.w, &o.copy);
        goes_on(&o.w, &kit, &o.id, 1);
        let rec = store.get_sync(&o.id);
        assert_eq!(rec.counted_state(), State::Locked, "{direction:?}");
        assert_eq!(rec.state, State::Watching, "{direction:?}");

        // Taker paid, a small payment at the maker's address.
        let w = world();
        let id = funded(&w, direction);
        stranger_pays(&w, &w.terms(&id), 60_000);
        goes_on(&w, &w.maker, &id, 1);
        let rec = w.maker.store().get(&id).unwrap().unwrap();
        assert_eq!(rec.state, State::Watching, "{direction:?}");
        assert_eq!(rec.counted_state(), State::Abandoned, "{direction:?}");

        // The agreed amount there, but the taker never paid.
        let w = world();
        let sells_btc = direction == Direction::SellBtcForLtr;
        let id = w.accept(direction, if sells_btc { SATS } else { LTR });
        let terms = w.terms(&id);
        stranger_pays(&w, &terms, terms.amount_c2);
        w.pass(terms.lock_by + 1);
        goes_on(&w, &w.maker, &id, 1);
        let rec = w.maker.store().get(&id).unwrap().unwrap();
        assert_eq!(rec.state, State::Watching, "{direction:?}");
        assert_eq!(rec.counted_state(), State::Abandoned, "{direction:?}");
    }
}

/// The taker has its own lock back, and the maker's is still to be taken back: at no risk any more by the
/// limits, but every step goes on with it.
#[test]
fn a_settled_swap_counts_towards_no_limit() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert!(taken_back(w, &o.taker_before, &o.terms), "{direction:?}");
        let (kit, store) = kit_on(w, &o.copy);
        kit.step(&o.id).unwrap();
        kit.step(&o.id).unwrap();
        let rec = store.get_sync(&o.id);
        assert_eq!(rec.state, State::Watching, "{direction:?}: {:?}", rec.log);
        assert_eq!(rec.counted_state(), State::Abandoned, "{direction:?}");
        assert!(rec.watch.unwrap().busy, "{direction:?}");
        w.advance(1);
        assert_eq!(own_unspent(w, &o.terms), 0, "{direction:?}");
    }
}

/// The kit started on an older copy of its records, `away` seconds after it was made: what the copy holds is
/// `record`, the key index after it and the time of its last round.
fn kit_after(w: &World, record: &SwapRecord, away: u64) -> (Engine, Arc<MemStore>, Arc<MemRounds>) {
    kit_after_reading(w, record, (&w.btc, &w.ltr), away)
}

/// The same with nodes that show the chains `btc` and `ltr`.
fn kit_after_reading(
    w: &World,
    record: &SwapRecord,
    nodes: (&SimBitcoin, &SimLataris),
    away: u64,
) -> (Engine, Arc<MemStore>, Arc<MemRounds>) {
    let (kit, store) = kit_reading(w, record, nodes);
    store.bump_index_past(record.n).unwrap();
    let ran = Rounds {
        last: w.clock.now().max(w.ltr.tip().unwrap().mtp) - away,
        locks_from: 0,
        since: 0,
    };
    let book = Arc::new(MemRounds::new(store.clone(), Some(ran)));
    (kit.with_rounds(book.clone()), store, book)
}

/// The whole computer was put back with the records, its nodes too: at their tips by all they say, with recent
/// blocks, but of before the gap. What these do not show was not "never paid": the swap does not end, and
/// once they are at today's tips the maker's lock is found.
#[test]
fn nodes_put_back_with_the_records_end_nothing() {
    for direction in BOTH {
        let old = world();
        let o = locked(direction);
        let w = &o.w;
        let nodes = (&old.btc, &old.ltr);
        let (kit, store, book) = kit_after_reading(w, &o.copy, nodes, 600);
        assert!(book.beat(kit.time()).unwrap(), "{direction:?}");
        for _ in 0..3 {
            let state = kit.step(&o.id).unwrap();
            assert!(
                !state.is_final(),
                "{direction:?}: {:?}",
                store.get_sync(&o.id).log
            );
            w.clock.advance(100);
        }
        let (kit, store) = kit_on(w, &store.get_sync(&o.id));
        let kit = kit.with_rounds(book.clone());
        w.pass(o.terms.t2);
        book.beat(kit.time()).unwrap();
        for _ in 0..3 {
            book.beat(kit.time()).unwrap();
            kit.step(&o.id).unwrap();
            w.advance(330);
        }
        assert_eq!(
            own_unspent(w, &o.terms),
            0,
            "{direction:?}: {:?}",
            store.get_sync(&o.id).log
        );
    }
}

/// What the taker asks the maker to sign for its early way out.
fn asks_abort(w: &World, id: &[u8; 16]) -> AbortRequest {
    let capture = CaptureAbort::default();
    assert!(w.taker.taker_abort(id, &capture).is_err());
    capture.0.lock().unwrap().clone().unwrap()
}

/// A `bitcoind` at its tip that knows nothing of `w`'s swaps.
fn other_bitcoin(w: &World) -> SimBitcoin {
    let other = world_on(w.nets, 60, |f| Arc::new(f)).btc;
    other.set_time(w.clock.now()).unwrap();
    other.mine(1).unwrap();
    other
}

/// The lock was sent, and `bitcoind` shows no trace of it though it is at its tip. The older copy does not
/// sign the taker's LTR back, for the taker would have both, and it says until when to wait.
#[test]
fn an_older_copy_signs_no_abort_when_nothing_shows_the_lock() {
    let w = world();
    let id = funded(&w, Direction::SellLtrForBtc);
    let copy = w.maker.store().get(&id).unwrap().unwrap();
    let req = asks_abort(&w, &id);
    assert_eq!(w.maker_state(&id), State::Locked);
    let btc = other_bitcoin(&w);
    let (kit, store, book) = kit_after_reading(&w, &copy, (&btc, &w.ltr), 600);
    let refused = |when: &str| {
        let why = kit.maker_cosign_abort(&req).expect_err(when).to_string();
        assert!(why.contains("T1"), "{when}: {why}");
    };
    // Not while the gap is not noted either.
    refused("not noted");
    assert!(book.beat(kit.time()).unwrap());
    refused("noted");
    for _ in 0..4 {
        w.ltr.mine_until_mtp_above(w.clock.now() + 60).unwrap();
        w.clock.set(w.ltr.tip().unwrap().time + 1);
        btc.set_time(w.clock.now()).unwrap();
        btc.mine(1).unwrap();
        book.beat(kit.time()).unwrap();
        assert_eq!(kit.step(&id).unwrap(), State::Watching);
        refused("later");
    }
    assert!(!store.get_sync(&id).watch.unwrap().never_locked);
}

/// On the main network the maker locks once the taker's lock is 60 blocks deep. Seen with fewer after the
/// gap, by blocks that are younger than it, the maker never locked, and the early way out is signed from
/// then on, also when the lock is deeper later. With 60 at the first such look it is never signed.
#[test]
fn an_older_copy_signs_the_abort_of_a_swap_that_cannot_have_been_locked() {
    for (deep, signs) in [(10, true), (60, false)] {
        let w = world_on(MAIN, 60, |f| Arc::new(f));
        let id = funded(&w, Direction::SellLtrForBtc);
        let copy = w.maker.store().get(&id).unwrap().unwrap();
        let req = asks_abort(&w, &id);
        let blocks = |n: u32| {
            w.ltr.mine(n).unwrap();
            w.clock.set(w.ltr.tip().unwrap().time + 1);
            w.btc.set_time(w.clock.now()).unwrap();
            w.btc.mine(1).unwrap();
        };
        blocks(deep);
        let (kit, store, book) = kit_after(&w, &copy, 600);
        assert!(book.beat(kit.time()).unwrap());
        let known = || store.get_sync(&id).watch.is_some_and(|w| w.never_locked);
        // What is shown now may be from before the gap.
        for _ in 0..2 {
            assert_eq!(kit.step(&id).unwrap(), State::Watching, "{deep}");
        }
        assert!(kit.maker_cosign_abort(&req).is_err(), "{deep}");
        assert!(!known(), "{deep}");
        let runs_for = |n: u32| {
            for _ in 0..n {
                blocks(1);
                assert!(!book.beat(kit.time()).unwrap());
            }
        };
        runs_for(12);
        kit.step(&id).unwrap();
        assert_eq!(known(), signs, "{deep}");
        runs_for(100);
        assert_eq!(kit.maker_cosign_abort(&req).is_ok(), signs, "{deep}");
        assert_eq!(own_locks(&w, &w.terms(&id)), 0, "{deep}");
    }
}

/// Before the taker pays the kit looks as often as after it, until it knows that it never locked.
#[test]
fn a_swap_not_paid_yet_is_known_as_never_locked_in_time() {
    let w = world_on(MAIN, 60, |f| Arc::new(f));
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    let copy = w.maker.store().get(&id).unwrap().unwrap();
    let (kit, store, book) = kit_after(&w, &copy, 600);
    assert!(book.beat(kit.time()).unwrap());
    for _ in 0..2 {
        assert_eq!(kit.step(&id).unwrap(), State::Watching);
    }
    // The taker pays, and an hour later its lock is 60 deep.
    assert_eq!(w.taker_state(&id), State::Locked);
    for _ in 0..70 {
        w.advance(60);
        book.beat(kit.time()).unwrap();
        kit.step(&id).unwrap();
    }
    assert!(store.get_sync(&id).watch.unwrap().never_locked);
    w.taker_state(&id);
    kit.maker_cosign_abort(&asks_abort(&w, &id)).unwrap();
}

/// The whole computer was put back, its node too: at its tip by all it says, with recent blocks, but of
/// before the gap. That it does not show the taker's lock says nothing.
#[test]
fn a_node_put_back_with_the_records_does_not_say_never_locked() {
    let w = world();
    let old = world();
    let id = funded(&w, Direction::SellLtrForBtc);
    let copy = w.maker.store().get(&id).unwrap().unwrap();
    let req = asks_abort(&w, &id);
    assert_eq!(w.maker_state(&id), State::Locked);
    let btc = other_bitcoin(&w);
    let (kit, store, book) = kit_after_reading(&w, &copy, (&btc, &old.ltr), 600);
    assert!(book.beat(kit.time()).unwrap());
    for _ in 0..3 {
        kit.step(&id).unwrap();
        w.clock.advance(100);
        book.beat(kit.time()).unwrap();
    }
    let rounds = book.rounds().unwrap();
    // The node has caught up.
    let (kit, _) = kit_reading(&w, &store.get_sync(&id), (&btc, &w.ltr));
    let kit = kit.with_rounds(Arc::new(MemRounds::new(store, rounds)));
    assert!(kit.maker_cosign_abort(&req).is_err());
}

/// The computer slept, and a taker accepts a quote before the service has noted that. The next note would count
/// the swap as accepted before the gap, and nothing would ever be locked for it: so it is refused, and no key
/// index is taken. Once the gap is noted a swap is accepted and locked as ever.
#[test]
fn nothing_is_accepted_while_a_gap_is_not_noted() {
    let mut w = world();
    let old = funded(&w, Direction::SellLtrForBtc);
    let copy = w.maker.store().get(&old).unwrap().unwrap();
    let (kit, store, book) = kit_after(&w, &copy, 0);
    w.maker = Arc::new(kit);
    w.api = LocalMaker {
        engine: w.maker.clone(),
    };
    let accept = || {
        let (direction, amount_c1) = (Direction::SellLtrForBtc, LTR);
        let quote = w.api.quote(&QuoteRequest {
            direction,
            amount_c1,
        })?;
        w.taker.taker_accept(&w.api, &w.maker_pk, &quote, None)
    };
    w.advance(600);
    let index = store.index().unwrap();
    let why = accept().unwrap_err().to_string();
    assert!(why.contains("stood still"), "{why}");
    assert_eq!(store.index().unwrap(), index);
    assert!(book.beat(w.maker.time()).unwrap());
    let id = accept().unwrap();
    assert_eq!(w.taker_state(&id), State::Locked);
    w.advance(20);
    book.beat(w.maker.time()).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);

    // A clock that is behind the blocks hides no gap, and is none by itself.
    w.ltr.mine_until_mtp_above(w.clock.now() + 400).unwrap();
    assert!(accept().is_err());
    assert!(book.beat(w.maker.time()).unwrap());
    accept().unwrap();
}

/// A maker whose engine was given no note of when its service ran cannot tell an older copy of its records
/// from the last one: it accepts nothing and locks nothing.
#[test]
fn a_maker_that_keeps_no_note_of_its_running_locks_nothing() {
    for direction in BOTH {
        let mut w = world();
        let id = funded(&w, direction);
        let copy = w.maker.store().get(&id).unwrap().unwrap();
        let (mut kit, store) = kit_on(&w, &copy);
        kit.rounds = None;
        let _ = kit.step(&id);
        assert_eq!(own_locks(&w, &w.terms(&id)), 0, "{direction:?}");
        assert_eq!(store.get_sync(&id).state, State::Accepted, "{direction:?}");
        w.maker = Arc::new(kit);
        w.api = LocalMaker {
            engine: w.maker.clone(),
        };
        let amount_c1 = LTR;
        let direction = Direction::SellLtrForBtc;
        let asks = QuoteRequest {
            direction,
            amount_c1,
        };
        let quote = w.api.quote(&asks).unwrap();
        let taken = w.taker.taker_accept(&w.api, &w.maker_pk, &quote, None);
        assert!(taken.is_err());
    }
}

/// The kit signed the early abort, which no chain shows, and then an older copy was put back. The kit does
/// not lock: the taker would have both. After an ordinary restart what was accepted is locked as before.
#[test]
fn an_older_copy_does_not_lock_after_an_early_abort() {
    for (away, locks) in [(120, 1), (600, 0), (86_400, 0)] {
        let w = world();
        let id = funded(&w, Direction::SellLtrForBtc);
        let copy = w.maker.store().get(&id).unwrap().unwrap();
        let capture = CaptureAbort::default();
        assert!(w.taker.taker_abort(&id, &capture).is_err());
        let req = capture.0.lock().unwrap().clone().unwrap();
        if locks == 0 {
            w.maker.maker_cosign_abort(&req).unwrap();
        }
        let (kit, store, book) = kit_after(&w, &copy, away);
        if locks == 0 {
            // Before the first round is noted nothing is locked either.
            assert_eq!(kit.step(&id).unwrap(), State::Accepted, "{away}");
        }
        assert_eq!(book.beat(kit.time()).unwrap(), locks == 0, "{away}");
        kit.step(&id).unwrap();
        w.advance(60);
        let terms = w.terms(&id);
        assert_eq!(own_locks(&w, &terms), locks, "{away}");
        let rec = store.get_sync(&id);
        let wanted = if locks == 0 {
            State::Watching
        } else {
            State::Locked
        };
        assert_eq!(rec.state, wanted, "{away}: {:?}", rec.log);
    }
}

/// The lock was sent, and the nodes of the kit show no trace of it, nor say that they are behind. The older
/// copy sends no second one, whatever this device's clock says: Lataris' own time shows the gap as well.
#[test]
fn an_older_copy_sends_no_second_lock_that_nothing_shows() {
    for direction in BOTH {
        for clock_is_right in [true, false] {
            let w = world();
            let id = funded(&w, direction);
            let copy = w.maker.store().get(&id).unwrap().unwrap();
            let terms = w.terms(&id);
            let (kit, store, book) = kit_after(&w, &copy, 0);
            // Ten minutes later, by the chain at least.
            let then = w.clock.now();
            w.ltr.mine_until_mtp_above(then + 600).unwrap();
            w.advance(600);
            if !clock_is_right {
                w.clock.set(then);
            }
            for _ in 0..3 {
                let _ = kit.step(&id);
                book.beat(kit.time()).unwrap();
            }
            assert_eq!(own_locks(&w, &terms), 0, "{direction:?}");
            let rec = store.get_sync(&id);
            assert_eq!(rec.state, State::Watching, "{direction:?}: {:?}", rec.log);
        }
    }
}

/// What is accepted after the gap is locked.
#[test]
fn a_swap_accepted_after_the_gap_is_locked() {
    for direction in BOTH {
        let w = world();
        let id = funded(&w, direction);
        let record = w.maker.store().get(&id).unwrap().unwrap();
        let (kit, store, book) = kit_after(&w, &record, 86_400);
        assert!(book.beat(kit.time()).unwrap());
        // The same swap under the next index.
        let mut next = record;
        next.n = store.index().unwrap();
        assert!(kit.may_lock(&mut next).unwrap(), "{direction:?}");
        next.n -= 1;
        assert!(!kit.may_lock(&mut next).unwrap(), "{direction:?}");
        assert_eq!(next.state, State::Watching, "{direction:?}");
    }
}

/// The looks become fewer once T1 passed, so a swap that never settles costs next to nothing.
#[test]
fn the_pause_between_looks_grows_after_t1() {
    use crate::engine::watching::{LOOK_SECS, LOOK_SECS_UNPAID, pause};
    const T1: u64 = 1_800_000_000;
    assert_eq!(pause(false, false, T1 - 10, T1), LOOK_SECS);
    assert_eq!(pause(true, false, T1 - 10, T1), LOOK_SECS_UNPAID);
    let (mut now, mut looks) = (T1, 0);
    while now < T1 + 365 * 86_400 {
        now += pause(false, true, now, T1);
        looks += 1;
    }
    assert!(looks < 50, "{looks} in a year");
}

/// A maker's refund takes the place of a refund that waits, but the taker's claim only if it has to: and while the
/// servers do not agree whether a spend shows x, it may be that claim.
#[test]
fn what_may_be_the_claim_gives_no_way() {
    use crate::engine::watching::Spent;
    let spend = |with_x, mined| Spent::Pending {
        by: [1; 32],
        with_x,
        mined,
    };
    assert!(Spent::No.gives_way(false));
    assert!(spend(Some(false), false).gives_way(false));
    for with_x in [Some(true), None] {
        assert!(!spend(with_x, false).gives_way(false), "{with_x:?}");
        assert!(spend(with_x, false).gives_way(true), "{with_x:?}");
        assert!(!spend(with_x, true).gives_way(true), "{with_x:?}");
    }
}

/// Two payments of the lock's size were at the maker's address: the taker has one of them, and the other came back. The
/// swap did not end well then, if the taker has its own lock back too.
#[test]
fn a_lock_that_the_taker_has_is_not_refunded_because_another_came_back() {
    use crate::engine::watching::{Held, Look, Open};
    let ending = |claimed, refunded| {
        let look = Look {
            whole: true,
            unused: false,
            unpaid: false,
            open: Open {
                held: Held::Nothing,
                refunding: false,
                refunded,
                claimed,
            },
            settled: Some(false),
            t1_passed: true,
            x_known: true,
        };
        look.ending().map(|(state, _)| state)
    };
    assert_eq!(ending(true, true), Some(State::Lost));
    assert_eq!(ending(true, false), Some(State::Lost));
    assert_eq!(ending(false, true), Some(State::Refunded));
}
