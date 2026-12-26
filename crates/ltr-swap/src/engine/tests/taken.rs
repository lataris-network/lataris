//! The maker took the taker's lock with x: the taker's swap is over only once the maker's lock is claimed too,
//! or went back to the maker for good.

use std::sync::Mutex;

use super::watching::{Locked, funded, kit_on, locked, stranger_pays};
use super::*;
use crate::btc::sim::Lie;
use crate::btc::tx::OutPoint;
use crate::engine::watchdog;
use crate::record::{LockOutPoint, RawTx, SwapRecord};
use crate::terms::Terms;

const BOTH: [Direction; 2] = [Direction::SellBtcForLtr, Direction::SellLtrForBtc];

/// How a [`Bent`] source answers.
enum Bend {
    /// As its chain is.
    Not,
    /// Not at all.
    Dead,
    /// It lists these transactions, which are nowhere, for every script.
    Lists(Vec<Tx>),
    /// It lists this transaction, which is nowhere, for every script, and nothing else.
    ListsOnly(Tx),
    /// It says that this transaction, which is nowhere, spends the outpoint.
    Spends(OutPoint, Tx),
    /// This is its copy of a transaction of the same id.
    Copies(Tx),
    /// It does not know this transaction.
    Forgets([u8; 32]),
}

/// A Bitcoin server that starts to lie or to fail.
struct Bent {
    inner: SimSource,
    bend: Mutex<Bend>,
}

impl Bent {
    fn new(w: &World, bend: Bend) -> Arc<Self> {
        Arc::new(Self {
            inner: w.btc.source("bent"),
            bend: Mutex::new(bend),
        })
    }

    fn set(&self, bend: Bend) {
        *self.bend.lock().unwrap() = bend;
    }

    /// The transactions it made up.
    fn made_up(&self) -> Vec<Tx> {
        match &*self.bend.lock().unwrap() {
            Bend::Lists(all) => all.clone(),
            Bend::Spends(_, tx) | Bend::ListsOnly(tx) | Bend::Copies(tx) => vec![tx.clone()],
            Bend::Not | Bend::Dead | Bend::Forgets(_) => Vec::new(),
        }
    }

    fn up(&self) -> Result<&SimSource> {
        if matches!(*self.bend.lock().unwrap(), Bend::Dead) {
            return Err(SwapError::Http("no answer".into()));
        }
        Ok(&self.inner)
    }
}

impl BitcoinSource for Bent {
    fn name(&self) -> &'static str {
        "bent"
    }
    fn tip(&self) -> Result<crate::chain::ChainTip> {
        self.up()?.tip()
    }
    fn at_tip(&self) -> Result<bool> {
        self.up()?.at_tip()
    }
    fn block_hash(&self, h: u64) -> Result<[u8; 32]> {
        self.up()?.block_hash(h)
    }
    fn header(&self, h: &[u8; 32]) -> Result<[u8; 80]> {
        self.up()?.header(h)
    }
    fn tx(&self, t: &[u8; 32]) -> Result<Option<Tx>> {
        let own = self.made_up().into_iter().find(|x| x.txid() == *t);
        own.map_or_else(|| self.up()?.tx(t), |x| Ok(Some(x)))
    }
    fn tx_status(&self, t: &[u8; 32]) -> Result<Option<crate::btc::source::TxStatus>> {
        if matches!(&*self.bend.lock().unwrap(), Bend::Forgets(id) if id == t) {
            return Ok(None);
        }
        self.up()?.tx_status(t)
    }
    fn merkle_proof(&self, t: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
        self.up()?.merkle_proof(t)
    }
    fn script_utxos(&self, s: &[u8], since: u64) -> Result<Vec<crate::btc::source::ScriptUtxo>> {
        self.up()?.script_utxos(s, since)
    }
    fn script_history(&self, s: &[u8], since: u64) -> Result<Vec<[u8; 32]>> {
        let real = self.up()?.script_history(s, since)?;
        let listed = match &*self.bend.lock().unwrap() {
            Bend::Lists(all) => all.iter().map(Tx::txid).collect(),
            Bend::ListsOnly(tx) => return Ok(vec![tx.txid()]),
            _ => Vec::new(),
        };
        Ok(listed.into_iter().chain(real).collect())
    }
    fn outspend(&self, o: &OutPoint) -> Result<Option<[u8; 32]>> {
        if let Bend::Spends(of, by) = &*self.bend.lock().unwrap()
            && of == o
        {
            return Ok(Some(by.txid()));
        }
        self.up()?.outspend(o)
    }
    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        self.up()?.broadcast(tx)
    }
    fn fee_estimate(&self, t: u16) -> Result<FeeRate> {
        self.up()?.fee_estimate(t)
    }
}

/// The taker's words with the records of `store`, reading Bitcoin through an honest server and `b`.
fn words_and(w: &World, store: Arc<MemStore>, b: Arc<Bent>) -> Engine {
    let sources: Vec<Arc<dyn BitcoinSource>> = vec![Arc::new(w.btc.source("a")), b];
    words_with(
        w,
        store,
        BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap(),
    )
}

/// Every node of `chain` forgets its mempool.
fn lose_mempool(w: &World, chain: ChainId) {
    match chain {
        ChainId::Bitcoin => w.btc.lose_mempool().unwrap(),
        _ => w.ltr.lose_mempool().unwrap(),
    }
}

/// Both sides have locked, and the taker's claim was sent and lost from every mempool.
fn claim_lost(direction: Direction) -> Locked {
    let o = locked(direction);
    assert_eq!(o.w.taker_state(&o.id), State::Claiming);
    lose_mempool(&o.w, direction.c2());
    o
}

/// The same, but the maker read x before, and has taken the taker's lock for good. T2 is over: its own lock is
/// still there, and so is its record of before.
fn taken(direction: Direction) -> (Locked, SwapRecord) {
    let o = locked(direction);
    let w = &o.w;
    let before = w.maker.store().get(&o.id).unwrap().unwrap();
    assert_eq!(before.state, State::Locked);
    assert_eq!(w.taker_state(&o.id), State::Claiming);
    assert_eq!(w.maker_state(&o.id), State::Claiming);
    lose_mempool(w, direction.c2());
    w.pass(o.terms.t2);
    assert_eq!(w.maker_state(&o.id), State::Done);
    (o, before)
}

/// The maker, on its record of before it knew x, takes its own lock back.
fn maker_refunds(w: &World, before: &SwapRecord) {
    let (kit, _) = kit_on(w, before);
    assert_eq!(kit.step(&before.id).unwrap(), State::Refunding);
}

/// The wallet's records are lost, and rebuilt from its words.
fn restored(w: &World) -> (Engine, Arc<MemStore>, [u8; 16]) {
    let (fresh, store) = wiped(w);
    let rid = fresh.restore(crate::engine::restore::GAP).unwrap().restored[0];
    (fresh, store, rid)
}

/// What the taker's payout address of `rec` got.
fn got(w: &World, rec: &SwapRecord, direction: Direction) -> u64 {
    match direction {
        Direction::SellLtrForBtc => w.btc.confirmed_balance(&rec.payout.btc_script).unwrap(),
        // (It had ten times that before.)
        Direction::SellBtcForLtr => w.ltr.balance("taker").unwrap().saturating_sub(10 * LTR),
    }
}

/// Whether `value` is what is left of `amount` after a claim's fee.
fn most_of(value: u64, amount: u64) -> bool {
    value < amount && value > amount / 5 * 4
}

/// The wallet was wiped, its claim is in no mempool any more, and the maker has the taker's coins: the
/// maker's lock is still there after T2, and the restored swap claims it before it is over.
#[test]
fn a_restored_taker_gets_the_open_lock_of_a_maker_that_was_paid() {
    for direction in BOTH {
        let (o, _) = taken(direction);
        let w = &o.w;
        let (fresh, store, rid) = restored(w);
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{direction:?}");
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
        let rec = store.get_sync(&rid);
        let value = got(w, &rec, direction);
        assert!(most_of(value, o.terms.amount_c2), "{direction:?}: {value}");
    }
}

/// The claim of before the wipe still waits, and pays little: the restored swap sends its own, which wins, and is
/// not over before one of them is mined.
#[test]
fn a_claim_that_is_not_ours_to_speed_up_does_not_end_the_swap() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert_eq!(w.taker_state(&o.id), State::Claiming);
        assert_eq!(w.maker_state(&o.id), State::Claiming);
        // The other chain goes on alone.
        match direction.c1() {
            ChainId::Bitcoin => w.btc.mine(1).unwrap(),
            _ => w.ltr.mine(1).unwrap(),
        }
        let (fresh, store, rid) = restored(w);
        for _ in 0..3 {
            assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{direction:?}");
        }
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
        let value = got(w, &store.get_sync(&rid), direction);
        assert!(most_of(value, o.terms.amount_c2), "{direction:?}: {value}");
    }
}

/// The maker took the taker's lock and its own back: that is the end, and it is not called a completed swap.
#[test]
fn a_maker_that_took_both_locks_ends_the_swap_as_lost() {
    for direction in BOTH {
        for restores_first in [false, true] {
            let at = format!("{direction:?}, {restores_first}");
            let (o, before) = taken(direction);
            let w = &o.w;
            let early = restores_first.then(|| restored(w));
            maker_refunds(w, &before);
            w.advance(1);
            let (fresh, store, rid) = early.unwrap_or_else(|| restored(w));
            assert_eq!(fresh.step(&rid).unwrap(), State::Lost, "{at}");
            let log = store.get_sync(&rid).log;
            let last = &log.last().unwrap().event;
            assert!(last.contains("its own lock came back to it"), "{last}");
        }
    }
}

/// The maker's refund is only in the mempool: the claim is sent all the same, and nothing is over.
#[test]
fn a_refund_of_the_maker_that_is_not_mined_ends_nothing() {
    for direction in BOTH {
        let (o, before) = taken(direction);
        let w = &o.w;
        maker_refunds(w, &before);
        let (fresh, store, rid) = restored(w);
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{direction:?}");
        // The refund is lost: the claim goes out with the next step.
        lose_mempool(w, direction.c2());
        fresh.step(&rid).unwrap();
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
        let value = got(w, &store.get_sync(&rid), direction);
        assert!(most_of(value, o.terms.amount_c2), "{direction:?}: {value}");
    }
}

/// The same with a wallet that has its records: its claim is made dearer until it takes the refund's place.
#[test]
fn a_claim_is_sped_up_against_a_refund_in_the_mempool() {
    for direction in BOTH {
        let (o, before) = taken(direction);
        let w = &o.w;
        maker_refunds(w, &before);
        if direction.c2() == ChainId::Lataris {
            w.ltr.set_mining_floor(u64::MAX).unwrap();
        }
        for _ in 0..12 {
            w.clock.advance(60);
            w.taker_state(&o.id);
            w.btc.mine_empty(1).unwrap();
            w.ltr.mine(1).unwrap();
        }
        w.ltr.set_mining_floor(0).unwrap();
        w.advance(1);
        w.advance(1);
        assert_eq!(w.taker_state(&o.id), State::Done, "{direction:?}");
        let rec = w.taker_store.get_sync(&o.id);
        let value = got(w, &rec, direction);
        assert!(most_of(value, o.terms.amount_c2), "{direction:?}: {value}");
    }
}

/// Nothing shows the maker's lock, for the nodes are behind or do not answer: the swap is not over, says so, and
/// claims once it is seen.
#[test]
fn a_lock_that_is_not_found_ends_nothing() {
    for direction in BOTH {
        let (o, _) = taken(direction);
        let w = &o.w;
        let (fresh, store, rid) = restored(w);
        let blind = Arc::new(AtomicBool::new(true));
        let up = Arc::new(AtomicBool::new(false));
        let empty = SimLataris::new(
            *ltr_wallet::genesis_hash(NETS.lataris).as_bytes(),
            w.clock.now() - 60,
            30,
        );
        let ltr = if direction.c2() == ChainId::Lataris {
            &empty
        } else {
            &w.ltr
        };
        let seed = w.taker_keys_seed;
        let to = (&up, &blind);
        let cannot = engine_blind(
            NETS,
            seed,
            store.clone(),
            &w.btc,
            to,
            ltr,
            "taker",
            &w.clock,
        );
        for _ in 0..3 {
            let state = cannot.step(&rid).unwrap();
            assert!(!state.is_final(), "{direction:?}: {state:?}");
            let notes = store.get_sync(&rid).attention;
            assert!(
                notes.iter().any(|n| n.contains("is not found")),
                "{direction:?}: {notes:?}"
            );
        }
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{direction:?}");
    }
}

/// One of the wallet's two Bitcoin servers lies about the maker's lock, or does not answer: the claim goes out in
/// the same step, for it gives nothing away any more.
#[test]
fn one_bitcoin_server_does_not_hold_the_claim_back() {
    for lie in [
        Lie::Hide,
        Lie::Unconfirmed,
        Lie::AlteredValues,
        Lie::BadProof,
        Lie::Behind(3),
        Lie::Fork,
        Lie::MempoolSpendsUnseen,
    ] {
        let (o, _) = taken(Direction::SellLtrForBtc);
        let w = &o.w;
        let (_, store, rid) = restored(w);
        let taker = words_with_liar(w, store.clone(), lie);
        assert!(!taker.step(&rid).unwrap().is_final(), "{lie:?}");
        assert_eq!(w.btc.mempool().unwrap().len(), 1, "{lie:?}: sent");
        w.advance(1);
        let (honest, _) = honest_on(w, &store);
        assert_eq!(honest.step(&rid).unwrap(), State::Done, "{lie:?}");
        let value = got(w, &store.get_sync(&rid), Direction::SellLtrForBtc);
        assert!(most_of(value, SATS), "{lie:?}: {value}");
    }
}

/// The taker's words on `store` with two honest servers.
fn honest_on(w: &World, store: &Arc<MemStore>) -> (Engine, Arc<MemStore>) {
    let up = Arc::new(AtomicBool::new(false));
    let seed = w.taker_keys_seed;
    let e = engine(seed, store.clone(), &w.btc, &up, &w.ltr, "taker", &w.clock);
    (e, store.clone())
}

/// The same with a server that is down, and with one that shows larger locks that are nowhere.
#[test]
fn a_server_that_is_down_or_makes_locks_up_does_not_hide_the_open_one() {
    for makes_up in [false, true] {
        let (o, _) = taken(Direction::SellLtrForBtc);
        let w = &o.w;
        let (_, store, rid) = restored(w);
        let bend = if makes_up {
            let larger = |i: u32| Tx {
                version: 2,
                inputs: Vec::new(),
                outputs: vec![TxOut {
                    value: 10 * SATS,
                    script_pubkey: o.terms.btc_script_pubkey.clone(),
                }],
                lock_time: 1_000 + i,
            };
            Bend::Lists((0..40).map(larger).collect())
        } else {
            Bend::Dead
        };
        let b = Bent::new(w, bend);
        let taker = words_and(w, store.clone(), b.clone());
        assert!(!taker.step(&rid).unwrap().is_final(), "{makes_up}");
        assert_eq!(w.btc.mempool().unwrap().len(), 1, "{makes_up}: sent");
        w.advance(1);
        b.set(Bend::Not);
        assert_eq!(taker.step(&rid).unwrap(), State::Done, "{makes_up}");
        let value = got(w, &store.get_sync(&rid), Direction::SellLtrForBtc);
        assert!(most_of(value, SATS), "{makes_up}: {value}");
    }
}

/// The swap waited for its refund when the maker, who had seen x, took the lock: the maker's is claimed instead.
#[test]
fn a_swap_that_waits_for_its_refund_claims_once_its_lock_is_taken() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert_eq!(w.taker_state(&o.id), State::Claiming);
        assert_eq!(w.maker_state(&o.id), State::Claiming);
        // Neither claim is anywhere now, and the wallet is wiped: nothing shows x.
        lose_mempool(w, ChainId::Bitcoin);
        lose_mempool(w, ChainId::Lataris);
        let (fresh, store, rid) = restored(w);
        assert_eq!(fresh.step(&rid).unwrap(), State::Locked, "{direction:?}");
        w.pass(o.terms.t2);
        let state = fresh.step(&rid).unwrap();
        assert_eq!(state, State::RefundPending, "{direction:?}");
        // The maker sends its claim again.
        w.maker_state(&o.id);
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{direction:?}");
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
        let value = got(w, &store.get_sync(&rid), direction);
        assert!(most_of(value, o.terms.amount_c2), "{direction:?}: {value}");
    }
}

/// The maker never saw x and took its own lock back before the claim was mined: the taker's lock is still there,
/// and it is refunded at T1. A server that shows x in a spend that is nowhere does not hold that up.
#[test]
fn a_claim_that_lost_to_the_refund_leaves_the_own_lock_to_refund() {
    for direction in BOTH {
        for lying in [false, true] {
            let at = format!("{direction:?}, {lying}");
            let o = claim_lost(direction);
            let w = &o.w;
            w.pass(o.terms.t2);
            assert_eq!(w.maker_state(&o.id), State::Refunding, "{at}");
            w.advance(1);
            let b = Bent::new(w, Bend::Not);
            let rec = w.taker_store.get_sync(&o.id);
            if let (true, Some(LockOutPoint::Bitcoin { outpoint })) = (lying, rec.own_outpoint) {
                b.set(Bend::Spends(outpoint, spend_with_x(w, &rec, outpoint)));
            }
            let taker = words_and(w, w.taker_store.clone(), b);
            let state = taker.step(&o.id).unwrap();
            assert_eq!(state, State::RefundPending, "{at}");
            assert_eq!(taker.step(&o.id).unwrap(), state, "{at}: not before T1");
            w.pass(o.terms.t1);
            assert_eq!(taker.step(&o.id).unwrap(), State::Refunding, "{at}");
            w.advance(1);
            assert_eq!(taker.step(&o.id).unwrap(), State::Refunded, "{at}");
        }
    }
}

/// The maker took its lock back for good, and one server, which was given the taker's claim, shows its copy of that
/// refund with x in it. The taker's own lock comes back at T1 all the same.
#[test]
fn an_x_that_a_server_puts_into_the_refund_holds_nothing_up() {
    let o = locked(Direction::SellLtrForBtc);
    let w = &o.w;
    let before = w.maker.store().get(&o.id).unwrap().unwrap();
    assert_eq!(w.taker_state(&o.id), State::Claiming);
    lose_mempool(w, ChainId::Bitcoin);
    w.pass(o.terms.t2);
    maker_refunds(w, &before);
    w.advance(1);
    w.pass(o.terms.t1);
    let rec = w.taker_store.get_sync(&o.id);
    let Some(LockOutPoint::Bitcoin { outpoint }) = rec.other_outpoint else {
        panic!("a lock on Bitcoin");
    };
    let s = w.btc.source("a");
    let refund = s.outspend(&outpoint).unwrap().unwrap();
    let mut copy = s.tx(&refund).unwrap().unwrap();
    let keys = SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap();
    let x = *keys.preimage(rec.n).unwrap();
    let input = copy.inputs.iter_mut().find(|i| i.prevout == outpoint);
    let input = input.unwrap();
    let mut items: Vec<Vec<u8>> = input.witness.iter().map(<[u8]>::to_vec).collect();
    items[1] = x.to_vec();
    input.witness = items.into();
    assert_eq!(copy.txid(), refund);
    let taker = words_and(w, w.taker_store.clone(), Bent::new(w, Bend::Copies(copy)));
    assert_eq!(taker.step(&o.id).unwrap(), State::Refunding);
    w.advance(1);
    assert_eq!(taker.step(&o.id).unwrap(), State::Refunded);
}

/// After T1 the taker takes its BTC back, while one of its two servers does not know the lock's transaction, or does
/// not answer at all. By then the device's clock and the other server tell that the time has come.
#[test]
fn one_bitcoin_server_does_not_hold_the_refund_back() {
    for silent in [false, true] {
        let w = world();
        let id = funded(&w, Direction::SellBtcForLtr);
        let rec = w.taker_store.get_sync(&id);
        let bend = || {
            if silent {
                Bend::Dead
            } else {
                Bend::Forgets(rec.own_lock.as_ref().unwrap().txid().unwrap())
            }
        };
        let taker = words_and(&w, w.taker_store.clone(), Bent::new(&w, bend()));
        // Not before its time.
        assert_eq!(taker.step(&id).unwrap(), State::Locked, "{silent}");
        w.pass(w.terms(&id).t1);
        assert_eq!(taker.step(&id).unwrap(), State::Refunding, "{silent}");
        w.advance(1);
        assert!(w.btc.confirmed_balance(&rec.payout.btc_script).unwrap() > SATS / 5 * 4);
    }
}

/// A clock that is ahead brings no refund as long as the servers agree that its time has not come.
#[test]
fn a_clock_that_is_ahead_brings_no_refund() {
    let w = world();
    let id = funded(&w, Direction::SellBtcForLtr);
    w.clock.set(w.terms(&id).t1 + 1);
    assert_eq!(w.taker_state(&id), State::Locked);
    assert!(w.taker_store.get_sync(&id).refund.is_none());
}

/// A clock that is ahead, and a server that does not answer: the refund goes out before its time. The other server
/// refuses it, its fee is not raised, and once its time has come it is mined as it was.
#[test]
fn a_refund_that_is_sent_too_early_costs_nothing() {
    let w = world();
    let id = funded(&w, Direction::SellBtcForLtr);
    let t1 = w.terms(&id).t1;
    let script = w.taker_store.get_sync(&id).payout.btc_script;
    let holds = || w.btc.confirmed_balance(&script).unwrap();
    // (The change of the lock.)
    let before = holds();
    let server = Bent::new(&w, Bend::Dead);
    let taker = words_and(&w, w.taker_store.clone(), server.clone());
    let now = w.clock.now();
    w.clock.set(t1 + 1);
    assert_eq!(taker.step(&id).unwrap(), State::Refunding);
    let first = w.taker_store.get_sync(&id).refund;
    assert!(first.is_some());
    for n in 0..30 {
        if n == 10 {
            // From then on both servers say that its time has not come.
            server.set(Bend::Not);
        }
        w.btc.mine(1).unwrap();
        assert_eq!(taker.step(&id).unwrap(), State::Refunding);
    }
    let rec = w.taker_store.get_sync(&id);
    assert_eq!((&rec.refund, rec.bumped_at, rec.cpfp), (&first, None, None));
    assert_eq!(holds(), before);
    w.clock.set(now);
    w.pass(t1);
    assert_eq!(taker.step(&id).unwrap(), State::Refunding);
    w.advance(1);
    assert_eq!(w.taker_store.get_sync(&id).refund, first);
    assert!(holds() > before + SATS / 5 * 4);
}

/// A transaction that nobody has, which spends `of` and shows the x of `rec`'s swap.
fn spend_with_x(w: &World, rec: &SwapRecord, of: OutPoint) -> Tx {
    let keys = SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap();
    let x = keys.preimage(rec.n).unwrap();
    Tx {
        version: TX_VERSION,
        inputs: vec![TxIn {
            prevout: of,
            script_sig: vec![],
            sequence: SEQ_RBF,
            witness: vec![vec![0; 71], x.to_vec(), vec![1], vec![0; 10]].into(),
        }],
        outputs: vec![TxOut {
            value: 1_000,
            script_pubkey: vec![0; 22],
        }],
        lock_time: 0,
    }
}

/// The refund of before a wipe is only in the mempool: the swap is not over, and sends its own if that one is lost.
#[test]
fn an_own_refund_that_is_not_mined_ends_nothing() {
    for direction in BOTH {
        let w = world();
        let id = w.accept(direction, amount_for(direction));
        if direction == Direction::SellBtcForLtr {
            w.deposit(&id, 150_000);
        }
        assert_eq!(w.taker_state(&id), State::Locked);
        w.advance(1);
        assert_eq!(w.taker_state(&id), State::Locked);
        let (fresh, _, rid) = restored(&w);
        w.pass(w.terms(&id).t1);
        assert_eq!(w.taker_state(&id), State::Refunding, "{direction:?}");
        let state = fresh.step(&rid).unwrap();
        assert!(!state.is_final(), "{direction:?}: {state:?}");
        lose_mempool(&w, direction.c1());
        assert_eq!(fresh.step(&rid).unwrap(), State::Refunding, "{direction:?}");
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Refunded, "{direction:?}");
    }
}

/// Another device of the same words sent the refund: a swap that waits for its own ends with that one.
#[test]
fn a_refund_of_another_device_ends_a_swap_that_waits_for_its_own() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        let (fresh, _, rid) = restored(w);
        w.pass(o.terms.t2);
        let state = fresh.step(&rid).unwrap();
        assert_eq!(state, State::RefundPending, "{direction:?}");
        w.pass(o.terms.t1);
        let mut other = o.taker_before.clone();
        other.version = w.taker_store.get_sync(&o.id).version + 1;
        w.taker_store.put(&other).unwrap();
        for _ in 0..3 {
            w.taker_state(&o.id);
        }
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Refunded, "{direction:?}");
    }
}

/// With x public nothing is given away for little: a lock under the least a restore reveals x for is claimed too,
/// whatever amount it holds, and the record says what it got. One that cannot pay for its own claim counts for
/// nothing, and does not hide what the maker did.
#[test]
fn any_amount_is_claimed_once_x_is_public() {
    for direction in BOTH {
        for dust in [false, true] {
            let at = format!("{direction:?}, {dust}");
            let (o, before) = taken(direction);
            let w = &o.w;
            maker_refunds(w, &before);
            w.advance(1);
            let least = crate::engine::restore::min_restored_lock(direction.c2());
            let value = if dust { least / 100 } else { least / 2 };
            stranger_pays(w, &o.terms, value);
            let (fresh, store, rid) = restored(w);
            let state = fresh.step(&rid).unwrap();
            if dust {
                assert_eq!(state, State::Lost, "{at}");
                continue;
            }
            assert_eq!(state, State::Claiming, "{at}");
            w.advance(1);
            assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{at}");
            let rec = store.get_sync(&rid);
            let terms: Terms = rec.terms().unwrap();
            assert_eq!(terms.amount_c2, value, "{at}");
            assert!(got(w, &rec, direction) > 0, "{at}");
        }
    }
}

/// Main's depths: neither the maker's claim nor its refund ends anything before it is as deep as a lock must be.
#[test]
fn main_timings_a_lost_swap_ends_only_at_the_depth_of_a_lock() {
    for direction in BOTH {
        let w = main_world();
        let id = w.accept(direction, amount_for(direction));
        if direction == Direction::SellBtcForLtr {
            let n = w.taker_store.get_sync(&id).n;
            let keys = SwapKeys::from_seed(&w.taker_keys_seed, MAIN).unwrap();
            let deposit = keys.deposit_key(n).unwrap();
            w.btc.fund(&p2wpkh(deposit.public()), 150_000).unwrap();
        }
        let mut run = MainRun::new(&w, 60, 600);
        let mut before = None;
        // Until the taker has just claimed; the maker's record of before it saw that.
        for _ in 0..8 * 60 {
            let rec = w.maker.store().get(&id).unwrap().unwrap();
            before = (rec.state == State::Locked).then_some(rec).or(before);
            if run.minute(&w, &id).0 == State::Claiming {
                break;
            }
        }
        assert_eq!(w.maker_state(&id), State::Claiming, "{direction:?}");
        lose_mempool(&w, direction.c2());
        let terms = w.terms(&id);
        w.pass(terms.t2);
        maker_refunds(&w, &before.unwrap());
        w.advance(60);
        let k2 = terms.confirmations_c2;
        for depth in 1..=k2 {
            let state = w.taker_state(&id);
            if depth < k2 {
                assert_eq!(state, State::Claiming, "{direction:?}: {depth}");
            }
            w.advance(60);
        }
        for _ in 0..terms.confirmations_c1 {
            w.advance(60);
        }
        assert_eq!(w.taker_state(&id), State::Lost, "{direction:?}");
    }
}

/// The refund of the taker's lock, as another wallet of the same words would send it.
fn own_refund(w: &World, rec: &SwapRecord, terms: &Terms) -> RawTx {
    match rec.own_outpoint.unwrap() {
        LockOutPoint::Bitcoin { outpoint } => {
            let rate = FeeRate(2_000);
            watchdog::btc_refund_at(&w.taker, rec, terms, outpoint, terms.amount_c1, rate).unwrap()
        }
        LockOutPoint::Lataris { outpoint } => {
            let leaf = w.taker.taker_leaf(rec, terms).unwrap();
            let (amount, t1) = (terms.amount_c1, terms.t1);
            let spend = w
                .taker
                .ltr_leaf_spend(rec, outpoint, amount, &leaf, None, t1);
            spend.unwrap().0
        }
    }
}

/// The maker was away from the taker's claim until T1, and the taker has both locks: the maker's swap says so instead
/// of claiming for ever.
#[test]
fn a_maker_whose_claim_came_too_late_ends_as_lost() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert_eq!(w.taker_state(&o.id), State::Claiming);
        w.pass(o.terms.t1);
        let refund = own_refund(w, &o.taker_before, &o.terms);
        w.taker.send(&refund).unwrap();
        // While that is in no block, the claim goes against it.
        assert_eq!(w.maker_state(&o.id), State::Claiming, "{direction:?}");
        lose_mempool(w, direction.c1());
        w.taker.send(&refund).unwrap();
        w.advance(1);
        assert_eq!(w.maker_state(&o.id), State::Lost, "{direction:?}");
    }
}

/// The wallet is locked, its claim lost to the maker's refund, and x is not at hand: its own lock comes back after T1
/// all the same, by the refund that was signed before.
#[test]
fn a_locked_wallet_whose_claim_lost_takes_its_own_lock_back() {
    let o = claim_lost(Direction::SellBtcForLtr);
    let w = &o.w;
    w.taker.set_locked(true);
    w.pass(o.terms.t2);
    assert_eq!(w.maker_state(&o.id), State::Refunding);
    w.advance(1);
    assert_eq!(w.taker_state(&o.id), State::RefundPending);
    w.pass(o.terms.t1);
    assert_eq!(w.taker_state(&o.id), State::Refunding);
    w.advance(1);
    assert_eq!(w.taker_state(&o.id), State::Refunded);
}

/// The claim is still in no block when T1 comes. The own lock is taken back then, and the claim goes on: whichever is
/// mined first, the swap ends with one of the two locks.
#[test]
fn at_t1_the_claim_and_the_refund_are_both_out() {
    for direction in BOTH {
        for claim_mined in [true, false] {
            let at = format!("{direction:?}, {claim_mined}");
            let o = claim_lost(direction);
            let w = &o.w;
            w.pass(o.terms.t1);
            assert_eq!(w.taker_state(&o.id), State::Refunding, "{at}");
            let rec = w.taker_store.get_sync(&o.id);
            let (claim, refund) = (rec.claim.unwrap(), rec.refund.unwrap());
            let (first, chain) = if claim_mined {
                (&claim, direction.c1())
            } else {
                (&refund, direction.c2())
            };
            lose_mempool(w, chain);
            assert!(w.taker.confirmations(first).unwrap().is_some(), "{at}");
            w.advance(1);
            let end = if claim_mined {
                State::Done
            } else {
                State::Refunded
            };
            assert_eq!(w.taker_state(&o.id), end, "{at}");
        }
    }
}

/// The words were read before the maker locked, so the record holds no amount. The claim of before the wipe is mined:
/// the swap ends with the amount that the chain shows.
#[test]
fn a_restored_swap_that_was_claimed_says_what_it_got() {
    for direction in BOTH {
        let w = world();
        let id = funded(&w, direction);
        let (fresh, store, rid) = restored(&w);
        assert_eq!(w.maker_state(&id), State::Locked);
        w.advance(1);
        assert_eq!(w.taker_state(&id), State::Claiming);
        assert_eq!(w.maker_state(&id), State::Claiming);
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
        let found = store.get_sync(&rid).terms().unwrap().amount_c2;
        assert_eq!(found, w.terms(&id).amount_c2, "{direction:?}");
    }
}

/// The only Bitcoin server that answers shows a lock that is nowhere, and not the real one: its claim fails, and leaves
/// nothing behind that keeps the swap from the real one or from its end.
#[test]
fn a_made_up_lock_does_not_become_the_one_of_the_swap() {
    let (o, _) = taken(Direction::SellLtrForBtc);
    let w = &o.w;
    let (_, store, rid) = restored(w);
    let made_up = Tx {
        version: 2,
        inputs: Vec::new(),
        outputs: vec![TxOut {
            value: 10 * SATS,
            script_pubkey: o.terms.btc_script_pubkey.clone(),
        }],
        lock_time: 7,
    };
    let (a, b) = (
        Bent::new(w, Bend::Dead),
        Bent::new(w, Bend::ListsOnly(made_up)),
    );
    let sources: Vec<Arc<dyn BitcoinSource>> = vec![a.clone(), b.clone()];
    let btc = BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap();
    let taker = words_with(w, store.clone(), btc);
    assert!(!taker.step(&rid).unwrap().is_final());
    assert_eq!(w.btc.mempool().unwrap().len(), 0);
    assert!(store.get_sync(&rid).claim.is_none());
    a.set(Bend::Not);
    b.set(Bend::Not);
    assert_eq!(taker.step(&rid).unwrap(), State::Claiming);
    w.advance(1);
    assert_eq!(taker.step(&rid).unwrap(), State::Done);
    let value = got(w, &store.get_sync(&rid), Direction::SellLtrForBtc);
    assert!(most_of(value, SATS), "{value}");
}

/// Every Bitcoin server is down when T1 comes, so the claim cannot go on: the LTR are taken back all the same.
#[test]
fn a_claim_that_cannot_go_on_does_not_hold_the_refund_up() {
    let o = claim_lost(Direction::SellLtrForBtc);
    let w = &o.w;
    let (a, b) = (Bent::new(w, Bend::Dead), Bent::new(w, Bend::Dead));
    let btc = BtcQuorum::new(vec![a, b], BtcNetwork::Regtest).unwrap();
    let taker = words_with(w, w.taker_store.clone(), btc);
    w.pass(o.terms.t1);
    assert_eq!(taker.step(&o.id).unwrap(), State::Refunding);
    w.advance(1);
    assert_eq!(taker.step(&o.id).unwrap(), State::Refunded);
}

/// The claim is lost from the mempool, and the servers hide the lock that it spends: it is sent again.
#[test]
fn a_claim_is_sent_again_while_the_servers_hide_the_lock() {
    let o = claim_lost(Direction::SellLtrForBtc);
    let w = &o.w;
    let hides = |name| -> Arc<dyn BitcoinSource> { Arc::new(w.btc.lying_source(name, Lie::Hide)) };
    let btc = BtcQuorum::new(vec![hides("a"), hides("b")], BtcNetwork::Regtest).unwrap();
    let taker = words_with(w, w.taker_store.clone(), btc);
    assert_eq!(taker.step(&o.id).unwrap(), State::Claiming);
    assert_eq!(w.btc.mempool().unwrap().len(), 1);
    w.advance(1);
    assert_eq!(taker.step(&o.id).unwrap(), State::Done);
}

/// The claim of before the wipe is seen in the mempool while the wallet is locked, and then it is lost. That x was
/// shown is kept: once the wallet is unlocked the lock is claimed, also after T2.
#[test]
fn an_x_that_was_seen_stays_public() {
    for direction in BOTH {
        let o = locked(direction);
        let w = &o.w;
        assert_eq!(w.taker_state(&o.id), State::Claiming);
        let (fresh, store, rid) = restored(w);
        let keys = SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap();
        let without = Engine::new(EngineParts {
            keys: keys.retain(&[store.get_sync(&rid).n + 1]).unwrap(),
            store: store.clone(),
            btc: Arc::new(honest_btc(w)),
            ltr: Arc::new(w.ltr.wallet("taker")),
            rules: Arc::new(SpecTreeRules),
            clock: w.clock.clone(),
        })
        .unwrap();
        assert!(!without.step(&rid).unwrap().is_final(), "{direction:?}");
        assert!(store.get_sync(&rid).claim.is_none(), "{direction:?}");
        lose_mempool(w, direction.c2());
        w.pass(o.terms.t2);
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{direction:?}");
        w.advance(1);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
    }
}

fn honest_btc(w: &World) -> BtcQuorum {
    let source = |name| -> Arc<dyn BitcoinSource> { Arc::new(w.btc.source(name)) };
    BtcQuorum::new(vec![source("a"), source("b")], BtcNetwork::Regtest).unwrap()
}
