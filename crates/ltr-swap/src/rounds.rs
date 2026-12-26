//! When a maker's service last ran.
//!
//! An older copy of a maker's records does not know what the maker did since: the lock it sent, the early
//! abort it signed. The chains show the first as soon as a block or a mempool has it, and never the
//! second. So the records also hold the time the service last ran ([`Rounds`], written every
//! [`BEAT_SECS`]). After more than [`MAX_GAP`] without it, whatever the reason was (an older copy put back,
//! a long stop, a computer that slept, a clock that jumped), the maker sends no lock for the swaps it had
//! accepted before; they are watched ([`crate::record::Watch`]). A restart that takes no longer is no gap, and
//! neither is the wait for `bitcoind`: the service notes that it runs before it waits.
//!
//! What was accepted before is told by the key index, which rises with each acceptance, not by a clock.
//! The time is the later one of this device's clock and Lataris' median time past, so a clock that is slow,
//! stands still or was set back hides no long gap: only one of up to 15 minutes, for the median time past is 5
//! to 10 minutes behind. (The time of the newest block is not: but whoever mines that can set it hours ahead,
//! and every swap accepted by then would count as from before a gap.) When the gap was noted is kept too
//! ([`Rounds::since`]): a node put back together with the records shows an old chain as its tip, and only later
//! blocks say that something was never there.
//!
//! What this does not tell: a copy that is put back within [`MAX_GAP`] of its making (15 minutes with a slow
//! clock); two services that run on copies of one file at the same time; a whole computer put back with its
//! clock and its nodes, until the clock is set or Lataris' median time past is more than [`MAX_GAP`] later.

use std::sync::{Arc, Mutex, PoisonError};

use crate::clock::Clock;
use crate::error::{Result, SwapError};
use crate::lataris::LatarisChain;
use crate::store::SwapStore;

/// Why a swap accepted before a gap is only watched.
pub(crate) const BEFORE_GAP: &str =
    "accepted before this service stood still, or an older copy was put back: not locking";
/// The seconds between two notes that the service runs.
pub const BEAT_SECS: u64 = 30;
/// More seconds than this without one are a gap.
pub const MAX_GAP: u64 = 300;

/// What a maker's records say about the service's own running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rounds {
    /// When it last ran.
    pub last: u64,
    /// The first key index after the last gap: the swaps with a lower one are never locked any more.
    pub locks_from: u32,
    /// When that gap was noted. The maker may have locked for these until then, so what a node shows of
    /// before says nothing about it.
    pub since: u64,
}

impl Rounds {
    /// Whether the service did not run for a while at `now`. A time before the last one says nothing about
    /// how long it was, so that is one too.
    const fn stood_still(self, now: u64) -> bool {
        now.abs_diff(self.last) > MAX_GAP
    }

    /// What is stored once the service runs at `now`, with `index` the next key index; whether there are
    /// swaps from before a gap.
    pub const fn beat(before: Option<Self>, now: u64, index: u32) -> (Self, bool) {
        match before {
            Some(b) if !b.stood_still(now) => (Self { last: now, ..b }, false),
            _ => (
                Self {
                    last: now,
                    locks_from: index,
                    since: now,
                },
                index > 0,
            ),
        }
    }
}

/// The later one of this device's time and Lataris' median time past, if the node answers: what the service
/// notes that it runs at.
pub fn time(clock: &dyn Clock, ltr: &dyn LatarisChain) -> u64 {
    let now = clock.now();
    ltr.tip().map_or(now, |t| now.max(t.mtp))
}

/// Where [`Rounds`] is kept: in the same file as the swaps, so that a copy of them has it too.
pub trait RoundBook: Send + Sync {
    /// The service runs at `now` ([`Rounds::beat`], read and written in one step). Whether there are swaps
    /// from before a gap.
    fn beat(&self, now: u64) -> Result<bool>;
    /// What is stored.
    fn rounds(&self) -> Result<Option<Rounds>>;
}

/// When the gap was noted before which the swap with key index `n` was accepted: the maker sends no lock for
/// it. `None` if there was no gap since. An error while one is not noted yet: the next beat does that.
/// An error too without a `book`: that maker cannot tell. (Only a maker's steps ask; a taker keeps no book.)
pub(crate) fn gap_since(
    book: Option<&Arc<dyn RoundBook>>,
    n: u32,
    now: impl FnOnce() -> u64,
) -> Result<Option<u64>> {
    let Some(book) = book else {
        return Err(SwapError::Refused(
            "this maker keeps no note of when its service ran: it accepts and locks nothing".into(),
        ));
    };
    match book.rounds()? {
        Some(r) if !r.stood_still(now()) => Ok((n < r.locks_from).then_some(r.since)),
        _ => Err(SwapError::Refused(
            "this maker's service has just started, or stood still: nothing is accepted or locked until that is \
             noted"
                .into(),
        )),
    }
}

/// An error while a gap in the service's running is not noted: the next beat would count a swap accepted now, at
/// `now`, as one from before it, and nothing would ever be locked for it.
pub(crate) fn may_accept(book: Option<&Arc<dyn RoundBook>>, now: u64) -> Result<()> {
    gap_since(book, u32::MAX, || now).map(|_| ())
}

/// [`Rounds`] in memory, beside the key index of `counter` (tests).
pub struct MemRounds {
    counter: Arc<dyn SwapStore>,
    rounds: Mutex<Option<Rounds>>,
}

impl MemRounds {
    /// With `rounds` stored.
    pub fn new(counter: Arc<dyn SwapStore>, rounds: Option<Rounds>) -> Self {
        Self {
            counter,
            rounds: Mutex::new(rounds),
        }
    }
}

impl RoundBook for MemRounds {
    fn beat(&self, now: u64) -> Result<bool> {
        let mut r = self.rounds.lock().unwrap_or_else(PoisonError::into_inner);
        let (next, gap) = Rounds::beat(*r, now, self.counter.index()?);
        *r = Some(next);
        Ok(gap)
    }

    fn rounds(&self) -> Result<Option<Rounds>> {
        Ok(*self.rounds.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The book of a service that never stood still, whatever its clock does (tests of everything else).
#[cfg(any(test, feature = "sim"))]
pub struct NeverStill {
    clock: Arc<dyn Clock>,
    ltr: Arc<dyn LatarisChain>,
}

#[cfg(any(test, feature = "sim"))]
impl NeverStill {
    /// For an engine with this clock and Lataris node.
    pub fn new(clock: Arc<dyn Clock>, ltr: Arc<dyn LatarisChain>) -> Arc<Self> {
        Arc::new(Self { clock, ltr })
    }
}

#[cfg(any(test, feature = "sim"))]
impl RoundBook for NeverStill {
    fn beat(&self, _: u64) -> Result<bool> {
        Ok(false)
    }

    fn rounds(&self) -> Result<Option<Rounds>> {
        Ok(Some(Rounds {
            last: time(&*self.clock, &*self.ltr),
            locks_from: 0,
            since: 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::store::MemStore;

    const T: u64 = 1_800_000_000;

    fn book(rounds: Option<Rounds>, accepted: u32) -> Arc<dyn RoundBook> {
        let store = MemStore::default();
        for _ in 0..accepted {
            store.next_index().unwrap();
        }
        Arc::new(MemRounds::new(Arc::new(store), rounds))
    }

    /// A gap is more than five minutes, in either direction, or no time at all. An ordinary restart is none.
    #[test]
    fn a_gap_ends_the_locking_of_what_was_accepted_before() {
        let ran = Some(Rounds {
            last: T,
            locks_from: 1,
            since: 7,
        });
        for (rounds, now, gap) in [
            (ran, T, false),
            (ran, T + MAX_GAP, false),
            (ran, T - MAX_GAP, false),
            (ran, T + MAX_GAP + 1, true),
            (ran, T - MAX_GAP - 1, true),
            (ran, 0, true),
            (None, T, true),
        ] {
            let b = book(rounds, 3);
            // Until it is noted nothing is locked, whenever it was accepted.
            assert_eq!(gap_since(Some(&b), 7, || now).is_err(), gap, "{now}");
            assert_eq!(b.beat(now).unwrap(), gap, "{now}");
            let gaps: Vec<_> = (0..5)
                .map(|n| gap_since(Some(&b), n, || now).unwrap())
                .collect();
            let (from, since) = if gap { (3, now) } else { (1, 7) };
            let wanted: Vec<_> = (0..5).map(|n| (n < from).then_some(since)).collect();
            assert_eq!(gaps, wanted, "{now}");
        }
    }

    /// The last gap counts for as long as the swaps are there, however often the service runs after it.
    #[test]
    fn a_gap_is_not_forgotten() {
        let b = book(None, 2);
        assert!(b.beat(T).unwrap());
        for i in 1..100 {
            assert!(!b.beat(T + i * BEAT_SECS).unwrap());
        }
        let now = T + 99 * BEAT_SECS;
        assert_eq!(gap_since(Some(&b), 1, || now).unwrap(), Some(T));
        assert_eq!(gap_since(Some(&b), 2, || now).unwrap(), None);
    }

    #[test]
    fn a_first_start_has_no_swaps_from_before() {
        assert!(!book(None, 0).beat(T).unwrap());
        assert!(gap_since(None, 0, || T).is_err());
        assert!(may_accept(None, T).is_err());
    }
}
