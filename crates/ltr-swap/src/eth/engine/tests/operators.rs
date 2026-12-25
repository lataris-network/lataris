//! The maker's claims and refunds against an operator that lies, collects what it is given and
//! hands it to the network when it does the most harm. The invariant: with at least one operator
//! honest and reachable, and gas at its address, each claim and refund is mined through it, whatever the others
//! answer, collect or broadcast, for any number of swaps, after any history, also with lost records.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::*;
use crate::clock::Clock;
use crate::eth::patience::Patient;
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};

/// A swap and its lock.
type Swap = ([u8; 16], [u8; 32]);

/// Transactions by hash, each with its lock.
type Signed = BTreeMap<[u8; 32], (EthTx, [u8; 32])>;

/// The operators of a maker as the kit sets them up.
fn sources(t: &Case) -> Vec<Arc<dyn EthSource>> {
    let patient = |s: Arc<dyn EthSource>| -> Arc<dyn EthSource> {
        let clock = t.w.clock.clone();
        let time = move || std::time::Duration::from_secs(clock.now());
        Arc::new(Patient::timed_by(s, Arc::new(time)))
    };
    vec![patient(t.c.node.clone()), patient(t.w.b.clone())]
}

/// 5 hours: longer than any swap has between a claim's x and T1.
const LIMIT: u64 = 5 * 3_600;

/// The honest operator is `w.a` with a mempool, the lying one `w.b`.
struct Case {
    w: World,
    c: Claimer,
    /// Everything the maker ever signed, with the lock it is for (the second operator remembers it, also
    /// when the maker's records are lost).
    signed: RefCell<Signed>,
    /// Transactions mined that did nothing.
    wasted: Cell<usize>,
}

impl Case {
    fn new() -> Self {
        let w = world();
        let c = claimer(&w, true);
        for s in [&w.a, &w.b] {
            base_fee(s, 20 * GWEI);
        }
        Self {
            w,
            c,
            signed: RefCell::default(),
            wasted: Cell::new(0),
        }
    }

    /// Swaps of these amounts, wei, that the maker will have to claim once they are added
    /// ([`Self::add`]): all are accepted at the start, while both operators answer truthfully.
    fn made(&self, amounts: &[u128]) -> Vec<EvmSwapRecord> {
        amounts.iter().map(|a| Claimer::made(&self.w, *a)).collect()
    }

    /// The maker learned x of a [`Self::made`] swap: it has to claim it.
    fn add(&self, rec: &EvmSwapRecord) -> Swap {
        self.c.add(rec)
    }

    /// The maker's own ETH lock after T2, to be refunded.
    fn to_refund(&self, id: [u8; 16]) -> Swap {
        let w = &self.w;
        let mut rec = w.maker_store.get(&id).unwrap().unwrap();
        let terms = rec.terms().unwrap();
        let p = terms.eth_lock(&[]);
        let lid = lock_id(31_337, &CONTRACT, &p);
        rec.version = 0;
        rec.state = State::RefundPending;
        rec.eth_lock = Some(p);
        self.c.store.put(&rec).unwrap();
        for s in [&w.a, &w.b] {
            s.with(|st| {
                st.status.insert(lid, Status::Locked);
                let top = st.blocks[&100];
                for (n, t) in [(101, terms.t2 + 1), (102, terms.t2 + 13)] {
                    let b = crate::eth::rpc::Block {
                        number: n,
                        hash: block(n, 0xaa, 0).hash,
                        timestamp: t,
                        base_fee: top.base_fee,
                    };
                    st.blocks.insert(n, b);
                }
            });
        }
        w.clock.set(w.clock.now().max(terms.t2 + 20));
        (id, lid)
    }

    fn step(&self, id: &[u8; 16]) {
        self.c.maker.step(id).unwrap();
        self.remember();
    }

    /// The second operator keeps everything the maker ever signed.
    fn remember(&self) {
        for r in self.c.store.list().unwrap() {
            let Some(p) = &r.eth_lock else { continue };
            let lock = lock_id(31_337, &CONTRACT, p);
            let mut signed = self.signed.borrow_mut();
            for t in r.eth_txs {
                signed.insert(t.hash, (t, lock));
            }
        }
    }

    fn open(&self, lock: &[u8; 32]) -> bool {
        self.w.a.with(|s| s.status[lock]) == Status::Locked
    }

    /// The second operator hands the network what it was given for the nonces now open, one block's worth
    /// at a time, but nothing that helps `victim`.
    fn spread(&self, victim: &Swap) {
        let given = self.w.b.with(|s| s.sent.clone());
        let signed = self.signed.borrow();
        let mut bag: Vec<_> = signed
            .values()
            .filter(|(t, lock)| *lock != victim.1 && given.contains(&t.raw))
            .filter(|(t, _)| t.nonce == self.w.a.with(|s| s.nonce_of(&t.from)))
            .collect();
        bag.sort_by_key(|(t, _)| (t.nonce, t.max_fee, t.priority));
        for (t, _) in bag {
            self.c.node.offer(t);
        }
    }

    /// The next block, 12 s later.
    fn mine(&self) {
        for t in self.c.node.block() {
            let lock = self.signed.borrow()[&t.hash].1;
            if self.open(&lock) {
                let now = match t.kind {
                    EthTxKind::Refund => Status::Refunded,
                    _ => Status::Claimed,
                };
                self.w.a.with(|s| s.status.insert(lock, now));
            } else {
                self.wasted.set(self.wasted.get() + 1);
            }
        }
        later(&self.w, 12);
    }

    /// The second operator answers as the chain is, but shows `kept` open for ever.
    fn b_follows(&self, kept: &[Swap]) {
        let (nonce, nonces, mut status) = self
            .w
            .a
            .with(|s| (s.nonce, s.nonces.clone(), s.status.clone()));
        for (_, lock) in kept {
            status.insert(*lock, Status::Locked);
        }
        self.w.b.with(|s| {
            s.nonce = nonce;
            s.nonces = nonces;
            s.status = status;
        });
    }

    /// Rounds of 12 s: the maker steps `victim`, whose new transaction the second operator sees in the
    /// mempool. It answers only then: shows the swaps of `kept` open and `victim`'s closed, so that
    /// the maker signs one of those again, and hands out what it holds ([`Self::spread`]), until it
    /// caused `losses`; a block. Seconds until `victim`'s lock is closed.
    fn attacked(&self, victim: Swap, kept: &[Swap], losses: usize) -> Option<u64> {
        let start = self.w.clock.now();
        let before = self.wasted.get();
        while self.w.clock.now() - start < LIMIT {
            let on = losses > self.wasted.get() - before;
            self.w.b.with(|s| s.down = true);
            self.step(&victim.0);
            self.w.b.with(|s| s.down = false);
            let sent = self.c.txs(&victim.0);
            let waits = sent
                .last()
                .is_some_and(|x| x.nonce == self.w.a.with(|s| s.nonce_of(&x.from)));
            if on && waits {
                self.b_follows(kept);
                self.w
                    .b
                    .with(|s| s.status.insert(victim.1, Status::Claimed));
                for (id, _) in kept {
                    self.step(id);
                }
                self.spread(&victim);
            }
            let now = self.w.clock.now();
            self.mine();
            if !self.open(&victim.1) {
                return Some(now - start);
            }
        }
        None
    }

    /// The maker's records are lost: it starts again with none.
    fn records_lost(&mut self) {
        self.c = claimer(&self.w, true);
    }
}

/// An old swap, claimed long ago, that the second operator keeps showing as open: the maker signs its
/// claim again for that operator just after the victim's.
#[test]
fn an_old_swap_kept_open_holds_up_no_claim() {
    let t = Case::new();
    let made = t.made(&[100 * WEI, 200 * WEI]);
    let old = t.add(&made[0]);
    assert_eq!(t.attacked(old, &[], 0), Some(0));
    let took = t.attacked(t.add(&made[1]), &[old], usize::MAX);
    assert_eq!(took, Some(0), "{} lost", t.wasted.get());
}

/// The maker's own ETH lock after T2: the refund is mined at once whatever the second operator says of
/// that lock or of the time, or if it says nothing, and also while it holds an old claim ready.
#[test]
fn a_refund_waits_for_no_other_operator() {
    let answers: [fn(&mut crate::eth::fake::FakeState, [u8; 32]); 5] = [
        |b, _| b.down = true,
        |b, lock| {
            b.status.insert(lock, Status::Claimed);
        },
        |b, lock| {
            b.status.insert(lock, Status::Refunded);
        },
        |b, lock| {
            b.status.insert(lock, Status::None);
        },
        |b, _| b.blocks.retain(|n, _| *n <= 100),
    ];
    let states = [State::Locked, State::RefundPending];
    let cases = answers.into_iter().enumerate();
    for ((i, answer), state) in cases.flat_map(|c| states.map(|s| (c, s))) {
        let t = Case::new();
        let own = t.w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
        let made = t.made(&[100 * WEI]);
        let old = t.add(&made[0]);
        assert_eq!(t.attacked(old, &[], 0), Some(0));
        let victim = t.to_refund(own);
        let mut rec = t.c.store.get(&own).unwrap().unwrap();
        rec.state = state;
        rec.version += 1;
        t.c.store.put(&rec).unwrap();
        t.w.b.with(|b| {
            b.down = false;
            answer(b, victim.1);
        });
        // (The step may say that it does not know yet how the swap ends.)
        let _ = t.c.maker.step(&victim.0);
        t.remember();
        t.mine();
        assert!(!t.open(&victim.1), "answer {i}, {state:?}");
    }
}

/// The same against an operator that spends what it holds, as for the claims.
#[test]
fn an_old_swap_kept_open_holds_up_no_refund() {
    let t = Case::new();
    let own = t.w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let made = t.made(&[100 * WEI]);
    let old = t.add(&made[0]);
    assert_eq!(t.attacked(old, &[], 0), Some(0));
    let took = t.attacked(t.to_refund(own), &[old], usize::MAX);
    assert_eq!(took, Some(0), "{} lost", t.wasted.get());
}

/// Before T no refund is signed on one operator's word, neither of the time nor of the lock.
#[test]
fn no_refund_is_signed_before_its_time() {
    let t = Case::new();
    let own = t.w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let victim = t.to_refund(own);
    let t2 = t.c.store.get(&own).unwrap().unwrap().terms().unwrap().t2;
    let refunds = || t.c.txs(&own).len();
    // By this device's clock it is early; both operators name a later time.
    t.w.clock.set(t2 - 1);
    t.w.a.with(|a| a.status.insert(victim.1, Status::None));
    let _ = t.c.maker.step(&own);
    assert_eq!(refunds(), 0, "the clock");
    // By the clock it is time; the honest operator's blocks are not there yet.
    t.w.clock.set(t2 + 20);
    t.w.a.with(|a| {
        a.status.insert(victim.1, Status::Locked);
        a.blocks.retain(|n, _| *n <= 100);
    });
    t.w.b.with(|b| b.status.insert(victim.1, Status::Locked));
    let _ = t.c.maker.step(&own);
    let given = t.w.a.with(|a| a.sent.clone());
    assert_eq!(given.len(), 0, "not through the one that is not there yet");
}

/// Nor is one given to an operator that itself shows the lock gone: it could only revert.
#[test]
fn no_refund_goes_to_an_operator_that_shows_the_lock_gone() {
    for gone in [Status::Claimed, Status::Refunded, Status::None] {
        let t = Case::new();
        let own = t.w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
        let victim = t.to_refund(own);
        t.w.b.with(|b| b.status.insert(victim.1, gone));
        let _ = t.c.maker.step(&own);
        assert_eq!(t.w.a.with(|a| a.sent.len()), 1, "{gone:?}");
        assert_eq!(t.w.b.with(|b| b.sent.len()), 0, "{gone:?}");
    }
}

/// A device clock behind the chain holds no refund that the operators agree is open.
#[test]
fn a_refund_goes_by_the_chains_time_when_the_clock_is_behind() {
    let t = Case::new();
    let own = t.w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let victim = t.to_refund(own);
    t.w.clock.set(T0);
    t.step(&own);
    t.mine();
    assert!(!t.open(&victim.1));
}

/// The second operator keeps twenty claimed swaps from ending and answers slowly, while the maker, which
/// asks one operator after another, learns the x of one more swap: the wait for all its answers is two
/// minutes and the last answer, beyond a second for each.
#[test]
fn slow_answers_hold_up_no_claim() {
    for (each, most) in [(1, 600), (2, 600), (29, 150)] {
        let t = Case::new();
        let made = t.made(&[WEI; 21]);
        let old: Vec<_> = made[..20].iter().map(|r| t.add(r)).collect();
        for o in &old {
            assert_eq!(t.attacked(*o, &[], 0), Some(0));
        }
        t.b_follows(&old);
        let maker = maker_with(&t.w, sources(&t), &t.c.store);
        t.w.b.with(|b| b.slow = Some((t.w.clock.clone(), each)));
        let start = t.w.clock.now();
        // Its turn comes last.
        let victim = t.add(&made[20]);
        crate::eth::patience::during(crate::eth::patience::Work::Swaps, || {
            for (id, _) in old.iter().chain([&victim]) {
                maker.step(id).unwrap();
            }
        });
        let took = t.w.clock.now() - start;
        t.remember();
        t.mine();
        assert!(!t.open(&victim.1), "after {took} s");
        assert!(took <= most, "{each} s each: {took} s");
        println!("{each} s each: {took} s");
    }
}

/// Eight cheap swaps with one loss each, then a large one with one loss.
#[test]
fn losses_in_cheap_swaps_do_not_hold_up_a_large_one() {
    let t = Case::new();
    let mut amounts = vec![WEI; 9];
    amounts.push(200 * WEI);
    let made = t.made(&amounts);
    let old = t.add(&made[0]);
    assert_eq!(t.attacked(old, &[], 0), Some(0));
    let took: Vec<_> = made[1..]
        .iter()
        .map(|r| t.attacked(t.add(r), &[old], 1))
        .collect();
    assert_eq!(took, vec![Some(0); 9]);
}

/// The second operator names a nonce ahead of the address in each of many honest swaps, and
/// broadcasts what it collected once the address gets there. Nor does it help that the maker's
/// records are lost, or an older copy of them is put back.
#[test]
fn claims_collected_ahead_hold_up_nothing_also_with_lost_records() {
    for (swaps, lost) in [(40, false), (9, true)] {
        let mut t = Case::new();
        let made = t.made(&vec![100 * WEI; swaps + 1]);
        // What it collects is dear: no fair claim outbids it.
        base_fee(&t.w.b, 300 * GWEI);
        t.w.b.with(|b| b.priority = 100 * GWEI);
        for (i, rec) in made[1..].iter().enumerate() {
            let s = t.add(rec);
            t.b_follows(&[]);
            t.w.b.with(|b| {
                b.nonces.clear();
                b.nonce = (swaps + i) as u64;
            });
            t.step(&s.0);
            t.mine();
            assert!(!t.open(&s.1), "swap {i}");
        }
        if lost {
            t.records_lost();
        }
        let took = t.attacked(t.add(&made[0]), &[], usize::MAX);
        assert_eq!(
            took,
            Some(0),
            "records lost {lost}, {} lost",
            t.wasted.get()
        );
    }
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// Sixty swaps in a row, up to four open at once, with an operator that answers anything at all, shows
/// any lock in any state, and broadcasts what it holds: each is claimed in the first block after its x.
#[test]
fn whatever_the_other_operator_does_each_claim_is_in_the_next_block() {
    for seed in 0..4 {
        let mut dice = Dice(seed);
        let t = Case::new();
        let amounts: Vec<_> = (0..60)
            .map(|_| WEI * u128::from(4 + dice.roll(200)))
            .collect();
        let mut made = t.made(&amounts);
        let mut all: Vec<Swap> = Vec::new();
        while !made.is_empty() {
            let some = usize::try_from(dice.roll(4) + 1).unwrap().min(made.len());
            let new: Vec<Swap> = made.drain(..some).map(|r| t.add(&r)).collect();
            all.extend(&new);
            // Old and new swaps are stepped in any order.
            for i in (1..all.len()).rev() {
                let j = usize::try_from(dice.roll(i as u64 + 1)).unwrap();
                all.swap(i, j);
            }
            for (id, _) in &all {
                t.b_follows(&[]);
                let real =
                    t.w.a
                        .with(|a| a.nonces.values().max().copied().unwrap_or(0));
                let fee = [0, 1, 20, 300, 5_000][usize::try_from(dice.roll(5)).unwrap()];
                base_fee(&t.w.b, fee * GWEI);
                let states = [
                    Status::None,
                    Status::Locked,
                    Status::Locked,
                    Status::Claimed,
                    Status::Refunded,
                ];
                t.w.b.with(|b| {
                    b.nonces.clear();
                    b.nonce = [0, real, real + 1, real + dice.roll(30), u64::MAX]
                        [usize::try_from(dice.roll(5)).unwrap()];
                    b.balance =
                        [0, WEI, 1_000 * WEI, u128::MAX][usize::try_from(dice.roll(4)).unwrap()];
                    b.priority = [0, GWEI, u128::MAX][usize::try_from(dice.roll(3)).unwrap()];
                    b.down = dice.roll(8) == 0;
                    for s in b.status.values_mut() {
                        *s = states[usize::try_from(dice.roll(5)).unwrap()];
                    }
                });
                t.step(id);
            }
            t.spread(&([0; 16], [0; 32]));
            t.mine();
            for (_, lock) in &new {
                assert!(!t.open(lock), "seed {seed}, after {} swaps", all.len());
            }
        }
    }
}

/// An operator alone (the other is down) that calls each version it was given too cheap, and the address
/// too poor for one that is much dearer: no claim tips more than a tenth of its own amount, however
/// long it goes on, also beside the claims of a larger swap.
#[test]
fn no_tip_passes_a_tenth_of_the_amount_whatever_one_operator_does() {
    for (poor, amounts) in [
        (false, vec![4 * WEI]),
        (true, vec![4 * WEI]),
        (false, vec![1_000 * WEI, 4 * WEI]),
        (true, vec![1_000 * WEI, 4 * WEI]),
    ] {
        let t = Case::new();
        let made = t.made(&amounts);
        let swaps: Vec<_> = made.iter().map(|r| t.add(r)).zip(amounts).collect();
        t.w.a.with(|a| a.down = true);
        t.w.b.with(|b| b.priority = u128::MAX);
        for i in 0..600u64 {
            for ((id, _), _) in &swaps {
                let last = t.c.txs(id).last().map_or(GWEI, |x| x.max_fee);
                base_fee(&t.w.b, if i % 3 == 0 { 0 } else { last + 1 });
                t.w.b.with(|b| {
                    b.nonce = i / 150;
                    b.balance = if poor {
                        CLAIM_GAS_WEI * last * 23 / 20
                    } else {
                        u128::MAX
                    };
                });
                t.step(id);
            }
            later(&t.w, 40);
        }
        for ((id, _), amount) in &swaps {
            let txs = t.c.txs(id);
            assert!(txs.len() > 5, "{}", txs.len());
            for x in txs {
                let tip = CLAIM_GAS_WEI * x.priority;
                assert!(
                    tip <= amount / 10,
                    "poor {poor}: {} % of {amount}",
                    tip * 100 / amount
                );
            }
        }
    }
}

/// A claim waits at the first nonce when the base fee rises beyond it within minutes, and another swap's, too
/// small to tip a tenth more, is stepped first: the operator refuses it there. That one holds the
/// nonce for nobody: the first is raised, and both are mined.
#[test]
fn a_refused_claim_holds_no_nonce() {
    for (large, small, top) in [
        (1_000 * WEI, WEI / 2, 40),
        (100 * WEI, WEI, 40),
        (20 * WEI, WEI, 60),
        (20 * WEI, 5 * WEI, 100),
    ] {
        for small_first in [true, false] {
            let t = Case::new();
            for s in [&t.w.a, &t.w.b] {
                base_fee(s, 10 * GWEI);
                s.with(|s| s.balance = 1_000_000 * WEI);
            }
            t.w.a.with(|s| s.priority = 3 * GWEI);
            let made = t.made(&[large, small]);
            let large = t.add(&made[0]);
            t.w.b.with(|s| s.down = true);
            let _ = t.c.maker.step(&large.0);
            t.remember();
            let small = t.add(&made[1]);
            let start = t.w.clock.now();
            // An eighth more with each block, up to `top` gwei.
            let fee = |secs: u64| {
                let rise = |f: u128, _| (f + f / 8).min(top * GWEI);
                (0..secs / 12).fold(10 * GWEI, rise)
            };
            later(&t.w, 120);
            let order = if small_first {
                [small, large]
            } else {
                [large, small]
            };
            while (t.open(&small.1) || t.open(&large.1)) && t.w.clock.now() - start < LIMIT {
                base_fee(&t.w.a, fee(t.w.clock.now() - start));
                for (id, lock) in &order {
                    if t.open(lock) {
                        let _ = t.c.maker.step(id);
                        t.remember();
                    }
                }
                t.mine();
            }
            let took = t.w.clock.now() - start;
            assert!(
                took <= 300,
                "small first: {small_first}, {top} gwei: {took} s"
            );
        }
    }
}
