//! The rounds of a maker with many open swaps, when operators are slow: the honest one's part is done
//! in time, however the other delays its answers or keeps old swaps open.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::*;
use crate::clock::Clock;
use crate::eth::patience::Patient;
use crate::eth::record::EvmSwapRecord;
use crate::eth::rpc::{Block, BlockTag, CallRequest, LogFilter, Receipt};

/// An operator that takes `ms` for each answer.
struct Lag {
    inner: Arc<dyn EthSource>,
    time: Time,
    ms: u64,
}

/// The clock of the test in ms, and the maker's in seconds.
#[derive(Clone)]
struct Time {
    ms: Arc<AtomicU64>,
    clock: Arc<ManualClock>,
}

impl Time {
    fn of(w: &World) -> Self {
        Self {
            ms: Arc::new(AtomicU64::new(w.clock.now() * 1_000)),
            clock: w.clock.clone(),
        }
    }
    fn now(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
    fn set(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
        self.clock.set(ms / 1_000);
    }
    /// `s`, asked by a maker with several operators, `lag` ms for each answer.
    fn patient(&self, s: Arc<dyn EthSource>, lag: u64) -> Arc<Patient> {
        let (time, now) = (self.clone(), self.clone());
        let inner = Arc::new(Lag {
            inner: s,
            time,
            ms: lag,
        });
        let now = move || Duration::from_millis(now.now());
        Arc::new(Patient::timed_by(inner, Arc::new(now)))
    }
}

impl Lag {
    fn ask(&self) -> &dyn EthSource {
        self.time.set(self.time.now() + self.ms);
        &*self.inner
    }
}

impl EthSource for Lag {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn chain_id(&self) -> crate::Result<u64> {
        self.ask().chain_id()
    }
    fn block(&self, t: BlockTag) -> crate::Result<Option<Block>> {
        self.ask().block(t)
    }
    fn code(&self, a: &crate::eth::Address) -> crate::Result<Vec<u8>> {
        self.ask().code(a)
    }
    fn logs(&self, f: &LogFilter) -> crate::Result<Vec<crate::eth::Log>> {
        self.ask().logs(f)
    }
    fn call(&self, r: &CallRequest, t: BlockTag) -> crate::Result<Result<Vec<u8>, String>> {
        self.ask().call(r, t)
    }
    fn estimate_gas(&self, r: &CallRequest) -> crate::Result<Result<u64, String>> {
        self.ask().estimate_gas(r)
    }
    fn nonce(&self, a: &crate::eth::Address, p: bool) -> crate::Result<u64> {
        self.ask().nonce(a, p)
    }
    fn balance(&self, a: &crate::eth::Address) -> crate::Result<u128> {
        self.ask().balance(a)
    }
    fn receipt(&self, h: &[u8; 32]) -> crate::Result<Option<Receipt>> {
        self.ask().receipt(h)
    }
    fn send_raw(&self, raw: &[u8]) -> crate::Result<[u8; 32]> {
        self.ask().send_raw(raw)
    }
    fn priority_fee(&self) -> crate::Result<u128> {
        self.ask().priority_fee()
    }
}

/// The pause between two rounds, ms.
const PAUSE: u64 = 15_000;

/// A maker whose honest operator takes `honest` ms for an answer and the other `other`; that one shows
/// `old` claimed swaps as still open, and is silent about the last claim.
#[derive(Clone, Copy, Debug)]
struct Slow {
    honest: u64,
    other: u64,
    old: usize,
    /// Quotes and orders at the public port, each two requests to an operator, a minute.
    quotes: u64,
}

const SLOW: Slow = Slow {
    honest: 2_000,
    other: 100,
    old: 10,
    quotes: 0,
};

impl Slow {
    /// Seconds until the claim of the swap at `place` (by id) of them all is mined, at most 5 hours; `None`
    /// if it is not. The maker learns x `after` seconds of rounds over the others. `round` steps the
    /// swaps.
    fn claim_with(
        self,
        (place, after): (usize, u64),
        mut round: impl FnMut(&EvmEngine, &[[u8; 16]]),
    ) -> Option<u64> {
        let w = world();
        let c = claimer(&w, true);
        for s in [&w.a, &w.b] {
            base_fee(s, 20 * GWEI);
        }
        let mut made: Vec<EvmSwapRecord> = (0..=self.old)
            .map(|_| Claimer::made(&w, 10 * WEI))
            .collect();
        made.sort_by_key(|r| r.id);
        let last = made.remove(place);
        for r in &made {
            let (id, lock) = c.add(r);
            c.maker.step(&id).unwrap();
            c.node.block();
            w.a.with(|s| s.status.insert(lock, Status::Claimed));
        }
        let time = Time::of(&w);
        let honest = time.patient(c.node.clone(), self.honest);
        let other = time.patient(w.b.clone(), self.other);
        let maker = maker_with(&w, vec![honest.clone(), other], &c.store);
        let start = time.now();
        let mut quoted = 0;
        // The quotes run beside the rounds: they take none of their time.
        let mut quotes = || {
            let now = time.now();
            while quoted < (now - start) * self.quotes * 2 / 60_000 {
                quoted += 1;
                let _ = honest.priority_fee();
            }
            time.set(now);
        };
        let mut victim = None;
        while time.now() - start < (after + 5 * 3_600) * 1_000 {
            if victim.is_none() && time.now() - start >= after * 1_000 {
                let (id, lock) = c.add(&last);
                w.b.with(|s| s.status.insert(lock, Status::Claimed));
                victim = Some((id, time.now()));
            }
            let mut ids: Vec<_> = c.store.list().unwrap().iter().map(|r| r.id).collect();
            ids.sort_unstable();
            round(&maker, &ids);
            quotes();
            let mined = c.node.block();
            if let Some((id, since)) = victim {
                let mine = c.txs(&id);
                if mined.iter().any(|t| mine.iter().any(|m| m.hash == t.hash)) {
                    return Some((time.now() - since) / 1_000);
                }
            }
            time.set(time.now() + PAUSE);
            quotes();
        }
        None
    }

    /// [`Self::claim_with`] the maker's own rounds: the longest it takes, for three places and two times.
    fn claim(self) -> Option<u64> {
        let mut longest = 0;
        for place in [0, self.old / 2, self.old] {
            for after in [0, 1_900] {
                let took = self.claim_with((place, after), |m, _| {
                    m.step_all().unwrap();
                });
                longest = longest.max(took?);
            }
        }
        Some(longest)
    }
}

/// An honest operator that is slow gets its claims through while the other keeps old swaps open and
/// answers at once: each swap has its turn, wherever it stands and however many there are.
#[test]
fn an_honest_operator_that_is_slow_still_gets_the_claim_through() {
    for (honest, old, within) in [(300, 20, 100), (3_000, 10, 1_500), (4_000, 20, 3_600)] {
        let s = Slow {
            honest,
            old,
            ..SLOW
        };
        let took = s.claim();
        assert!(took.is_some_and(|t| t <= within), "{s:?}: {took:?}");
    }
}

/// Quotes and orders are no waiting of a round's: however many come, the claim takes as long.
#[test]
fn quotes_use_up_no_operators_time_for_the_swaps() {
    let quiet = Slow { old: 4, ..SLOW };
    let busy = Slow {
        quotes: 120,
        ..quiet
    };
    assert!(quiet.claim().is_some());
    assert_eq!(busy.claim(), quiet.claim());
}

/// The other operator delays each of its answers up to the timeout: the claim goes through the honest
/// one all the same, also if that is slow itself.
#[test]
fn an_operator_that_delays_its_answers_holds_up_no_claim() {
    for (honest, within) in [(300, 400), (3_000, 3_000)] {
        let s = Slow {
            honest,
            other: 29_000,
            ..SLOW
        };
        let took = s.claim();
        assert!(took.is_some_and(|t| t <= within), "{s:?}: {took:?}");
    }
}
