//! An operator that keeps a maker waiting is read as one that is down.
//!
//! A maker asks its operators one after another, for all its swaps in turn. One that answers each
//! request just before the timeout would so hold up what goes through the others, the longer the
//! more swaps are open. [`Patient`] bounds that: what an operator takes beyond [`PROMPT`] for an
//! answer is counted, and after a while ([`Work::patience`]) the operator is not asked again until
//! [`WINDOW`] is over.
//!
//! An honest operator can be slow too, and what others bring about must not silence it for a swap:
//! - Only the waiting of the rounds is counted ([`during`]). A quote or an order holds up no swap: it
//!   does not count, and is not refused here.
//! - The count starts again only as a round starts, and that round begins with the swap whose turn it
//!   is at this operator (`EvmEngine::step_all`), so each has its turn, however many are open.
//!
//! For several operators only: a maker with one (its own node) has nothing to gain by not asking it.

use std::cell::Cell;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::error::{Result, SwapError};
use crate::eth::rpc::{Block, BlockTag, CallRequest, EthSource, LogFilter, Receipt};
use crate::eth::{Address, Log};

/// What an answer may take without being counted.
const PROMPT: Duration = Duration::from_secs(1);
/// After this the count may start again.
const WINDOW: Duration = Duration::from_secs(600);

/// What a round is for: each kind has a count of its own, so that neither uses up the other's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// The steps of the open swaps.
    Swaps,
    /// The gas at the operators' addresses.
    Gas,
}

impl Work {
    /// How long an operator is waited for beyond [`PROMPT`], within [`WINDOW`].
    const fn patience(self) -> Duration {
        Duration::from_secs(match self {
            Self::Swaps => 120,
            Self::Gas => 60,
        })
    }
}

thread_local! {
    static WORK: Cell<Option<Work>> = const { Cell::new(None) };
}

/// Run `f` as (a part of) a round of `work`: the waiting for slow operators on this thread is counted.
pub fn during<T>(work: Work, f: impl FnOnce() -> T) -> T {
    struct Before(Option<Work>);
    impl Drop for Before {
        fn drop(&mut self) {
            WORK.set(self.0);
        }
    }
    let _before = Before(WORK.replace(Some(work)));
    f()
}

/// A monotonic time.
type Time = Arc<dyn Fn() -> Duration + Send + Sync>;

/// Since when an operator's waiting is counted, and how much it was.
#[derive(Clone, Copy, Default)]
struct Waited {
    since: Duration,
    so_far: Duration,
}

/// The counts of both kinds of rounds.
#[derive(Clone, Copy, Default)]
struct Counts {
    swaps: Waited,
    gas: Waited,
}

impl Counts {
    const fn of(&mut self, work: Work) -> &mut Waited {
        match work {
            Work::Swaps => &mut self.swaps,
            Work::Gas => &mut self.gas,
        }
    }
}

/// A source that is waited for so long and no longer (see the module documentation).
pub struct Patient {
    inner: Arc<dyn EthSource>,
    time: Time,
    counts: Mutex<Counts>,
}

impl Patient {
    /// `inner`, timed by this device's monotonic clock.
    pub fn new(inner: Arc<dyn EthSource>) -> Self {
        let start = Instant::now();
        Self::timed_by(inner, Arc::new(move || start.elapsed()))
    }

    pub(crate) fn timed_by(inner: Arc<dyn EthSource>, time: Time) -> Self {
        let now = Waited {
            since: time(),
            so_far: Duration::ZERO,
        };
        Self {
            inner,
            time,
            counts: Mutex::new(Counts {
                swaps: now,
                gas: now,
            }),
        }
    }

    /// The count of `work`, changed by `f`.
    fn count<T>(&self, work: Work, f: impl FnOnce(&mut Waited) -> T) -> T {
        f(self
            .counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .of(work))
    }

    fn ask<T>(&self, f: impl FnOnce(&dyn EthSource) -> Result<T>) -> Result<T> {
        let Some(work) = WORK.get() else {
            return f(&*self.inner);
        };
        if self.cut_off() {
            return Err(SwapError::Source {
                source_name: self.inner.name().to_string(),
                detail: "answers too slowly: not asked again for up to 10 minutes".into(),
            });
        }
        let start = (self.time)();
        let answer = f(&*self.inner);
        let over = (self.time)().saturating_sub(start).saturating_sub(PROMPT);
        self.count(work, |w| w.so_far = w.so_far.saturating_add(over));
        answer
    }
}

impl EthSource for Patient {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn operator(&self) -> &str {
        self.inner.operator()
    }
    fn new_round(&self) -> bool {
        let Some(work) = WORK.get() else {
            return false;
        };
        let now = (self.time)();
        self.count(work, |w| {
            if now.saturating_sub(w.since) < WINDOW {
                return false;
            }
            let was_cut_off = w.so_far >= work.patience();
            *w = Waited {
                since: now,
                so_far: Duration::ZERO,
            };
            was_cut_off
        })
    }
    fn cut_off(&self) -> bool {
        WORK.get()
            .is_some_and(|work| self.count(work, |w| w.so_far >= work.patience()))
    }
    fn chain_id(&self) -> Result<u64> {
        self.ask(|s| s.chain_id())
    }
    fn block(&self, tag: BlockTag) -> Result<Option<Block>> {
        self.ask(|s| s.block(tag))
    }
    fn code(&self, address: &Address) -> Result<Vec<u8>> {
        self.ask(|s| s.code(address))
    }
    fn logs(&self, filter: &LogFilter) -> Result<Vec<Log>> {
        self.ask(|s| s.logs(filter))
    }
    fn call(
        &self,
        req: &CallRequest,
        tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>> {
        self.ask(|s| s.call(req, tag))
    }
    fn estimate_gas(&self, req: &CallRequest) -> Result<std::result::Result<u64, String>> {
        self.ask(|s| s.estimate_gas(req))
    }
    fn nonce(&self, address: &Address, pending: bool) -> Result<u64> {
        self.ask(|s| s.nonce(address, pending))
    }
    fn balance(&self, address: &Address) -> Result<u128> {
        self.ask(|s| s.balance(address))
    }
    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>> {
        self.ask(|s| s.receipt(hash))
    }
    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        self.ask(|s| s.send_raw(raw))
    }
    fn priority_fee(&self) -> Result<u128> {
        self.ask(|s| s.priority_fee())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::eth::fake::FakeSource;

    /// Rounds of `work` of one request each, `each` seconds an answer, over 20 minutes: how many were
    /// answered, and the longest time without an answer.
    fn asked(work: Work, each: u64) -> (u64, Duration) {
        let clock = Arc::new(ManualClock::new(1_000));
        let source = Arc::new(FakeSource::new("a.example", 1, b"", 1, 0));
        source.with(|s| s.slow = Some((clock.clone(), each)));
        let c = clock.clone();
        let p = Patient::timed_by(source, Arc::new(move || Duration::from_secs(c.now())));
        assert_eq!((p.name(), p.operator()), ("a.example", "a.example"));
        let (mut given, mut out, mut longest) = (0, 0, 0);
        while clock.now() < 2_200 {
            let answer = during(work, || {
                p.new_round();
                p.chain_id()
            });
            if answer.is_ok() {
                (given, out) = (given + 1, 0);
            } else {
                clock.set(clock.now() + 1);
                out += 1;
                longest = longest.max(out);
            }
        }
        (given, Duration::from_secs(longest))
    }

    #[test]
    fn an_operator_is_waited_for_two_minutes_in_ten() {
        // Prompt ones are always asked.
        assert_eq!(asked(Work::Swaps, 1), (1_200, Duration::ZERO));
        // 29 s each: five answers (28 s over, each) in every 10 minutes.
        assert_eq!(asked(Work::Swaps, 29), (10, Duration::from_secs(455)));
        // One that takes 3 s still gives 60 answers in 10 minutes, more than any claim asks for.
        assert_eq!(asked(Work::Swaps, 3), (120, Duration::from_secs(420)));
        // For the gas, a minute.
        assert_eq!(asked(Work::Gas, 29), (6, Duration::from_secs(513)));
    }

    /// What others ask for (quotes, orders) neither counts nor is refused, the two kinds of rounds have
    /// their own counts, and a count starts again only with a round.
    #[test]
    fn only_a_rounds_own_waiting_counts() {
        let clock = Arc::new(ManualClock::new(1_000));
        let source = Arc::new(FakeSource::new("a.example", 1, b"", 1, 0));
        source.with(|s| s.slow = Some((clock.clone(), 21)));
        let c = clock.clone();
        let p = Patient::timed_by(source, Arc::new(move || Duration::from_secs(c.now())));
        for _ in 0..20 {
            p.chain_id().unwrap();
        }
        assert!(!during(Work::Swaps, || p.new_round() || p.cut_off()));
        during(Work::Swaps, || {
            for _ in 0..6 {
                p.chain_id().unwrap();
            }
            assert!(p.cut_off() && p.chain_id().is_err());
            clock.set(clock.now() + 700);
            assert!(p.chain_id().is_err(), "the round goes on without it");
        });
        assert!(!p.cut_off() && p.chain_id().is_ok(), "quotes go on");
        during(Work::Gas, || p.chain_id().unwrap());
        during(Work::Swaps, || {
            assert!(p.new_round(), "asked again");
            assert!(!p.cut_off() && p.chain_id().is_ok());
            assert!(!p.new_round(), "once");
        });
    }
}
