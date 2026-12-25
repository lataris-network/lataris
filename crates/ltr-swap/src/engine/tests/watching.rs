//! A maker's swap whose record names no lock of its own: an older copy of the records put back after
//! the lock was sent, or a stranger's payment to the lock's address. Nothing is locked then, and
//! what the chains show is still claimed and refunded.

use super::*;
use crate::btc::sim::Lie;
use crate::record::SwapRecord;
use crate::terms::Terms;

const BOTH: [Direction; 2] = [Direction::SellBtcForLtr, Direction::SellLtrForBtc];
/// Longer than the pause between two looks at the addresses.
const PAUSE: u64 = 3_700;

/// A swap the taker has locked, with a confirmation.
fn funded(w: &World, direction: Direction) -> [u8; 16] {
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
struct Locked {
    w: World,
    id: [u8; 16],
    terms: Terms,
    /// The maker's record without its lock.
    copy: SwapRecord,
    /// The taker's record without its claim: it takes its own lock back at T1 if it can.
    taker_before: SwapRecord,
}

fn locked(direction: Direction) -> Locked {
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
fn kit_on(w: &World, record: &SwapRecord) -> (Engine, Arc<MemStore>) {
    let store = Arc::new(MemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let up = Arc::new(AtomicBool::new(false));
    let keys = SwapKeys::from_seed(&[2u8; 64], NETS).unwrap();
    let paused = w.paused.clone();
    let kit = engine_blind(
        NETS,
        [2u8; 64],
        store.clone(),
        &w.btc,
        (&up, &w.maker_blind),
        &w.ltr,
        "maker",
        &w.clock,
    )
    .with_funder(Arc::new(SimFunder {
        key: keys.deposit_key(1_000).unwrap(),
        source: w.btc.source("funder"),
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
            let txs = s.script_history(script).unwrap();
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
fn stranger_pays(w: &World, terms: &Terms, value: u64) {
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

/// Whether the taker, on `record`, gets its own lock back after T1.
fn taken_back(w: &World, record: &SwapRecord, terms: &Terms) -> bool {
    w.pass(terms.t1);
    let store = Arc::new(MemStore::default());
    let mut record = record.clone();
    record.version = 0;
    store.put(&record).unwrap();
    let up = Arc::new(AtomicBool::new(false));
    let seed = w.taker_keys_seed;
    let again = engine(seed, store, &w.btc, &up, &w.ltr, "taker", &w.clock);
    let mut state = State::Locked;
    for _ in 0..4 {
        state = again.step(&record.id).unwrap();
        w.advance(60);
    }
    state == State::Refunded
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
            s.script_utxos(&terms.btc_script_pubkey).unwrap().len()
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
        assert_eq!(end, State::Abandoned, "{direction:?}: {:?}", rec.log);
        assert!(rec.claim.is_none(), "{direction:?}: nothing to claim");
        let last = &rec.log.last().unwrap().event;
        assert!(last.contains("took its own back"), "{direction:?}: {last}");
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

/// A source that reads only the newest blocks cannot say "never paid" of an older swap: it stays open.
#[test]
fn a_history_that_is_too_short_ends_nothing() {
    for direction in BOTH {
        let w = world();
        let sells_btc = direction == Direction::SellBtcForLtr;
        let id = w.accept(direction, if sells_btc { SATS } else { LTR });
        let copy = w.maker.store().get(&id).unwrap().unwrap();
        w.pass(w.terms(&id).lock_by + 1);
        let store = Arc::new(MemStore::default());
        let mut record = copy.clone();
        record.version = 0;
        store.put(&record).unwrap();
        let sources: Vec<Arc<dyn BitcoinSource>> = ["a", "b"]
            .map(|n| Arc::new(w.btc.lying_source(n, Lie::OldHistory)) as Arc<dyn BitcoinSource>)
            .to_vec();
        let kit = Engine::new(EngineParts {
            keys: SwapKeys::from_seed(&[2u8; 64], NETS).unwrap(),
            store,
            btc: Arc::new(BtcQuorum::new(sources, NETS.bitcoin).unwrap()),
            ltr: Arc::new(w.ltr.wallet("maker")),
            rules: Arc::new(SpecTreeRules),
            clock: w.clock.clone(),
        })
        .unwrap();
        assert_eq!(goes_on(&w, &kit, &id, 1), State::Watching, "{direction:?}");
        let (kit, _) = kit_on(&w, &copy);
        assert_eq!(kit.step(&id).unwrap(), State::Abandoned, "{direction:?}");
    }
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
