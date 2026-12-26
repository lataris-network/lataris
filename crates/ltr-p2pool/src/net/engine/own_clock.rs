//! Whether this computer's clock is right. Every node judges the time of a share by its own clock (§5.6): one that is
//! more than a minute off costs the miner beside it shares, two minutes most of them, and no rule says so to it. The
//! peers this node chose send their time with `version`, and that is compared with its own.
//!
//! It only tells: whatever peers say of the time, none of them moves this node's clock or keeps its miner from mining.

use std::time::Instant;

use super::{Clock, Engine};

/// What is less is not said: shares may be ahead by twice that (§5.6), and messages take their time.
pub const SMALL: u64 = 30;
/// The wall clock went so many seconds further than the steady one: the computer slept, or its clock was set forward.
const LEAP: u64 = 10;

/// How this computer's clock differs from its peers'.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockOff {
    /// It is ahead of theirs, or else behind.
    pub ahead: bool,
    /// By so much: the median of what the peers say.
    pub seconds: u64,
    /// Peers whose clocks say that it is off in this direction by more than [`SMALL`].
    pub said_by: usize,
    /// Of so many whose time is known.
    pub of: usize,
}

/// A peer's clock, as its `version` said.
#[derive(Clone, Copy, Debug)]
pub(super) struct TheirClock {
    unix: u64,
    came: Instant,
}

impl TheirClock {
    pub(super) const fn new(unix: u64, came: Instant) -> Self {
        Self { unix, came }
    }

    /// The seconds by which `own` is ahead of it now.
    fn ahead_of_it(&self, own: Clock) -> i64 {
        let gone = own.at.saturating_duration_since(self.came).as_secs();
        let theirs = i64::try_from(self.unix.saturating_add(gone)).unwrap_or(i64::MAX);
        let own = i64::try_from(own.unix).unwrap_or(i64::MAX);
        own.saturating_sub(theirs)
    }
}

impl Engine {
    /// How this computer's clock differs from those of the peers it connected to, if by more than [`SMALL`] seconds.
    /// Those that connected to it are not asked: anybody can be any number of them.
    pub fn clock_off(&self) -> Option<ClockOff> {
        let chosen = self.peers.values().filter(|p| p.ready && !p.inbound);
        let known = chosen.filter_map(|p| p.clock);
        off_by(known.map(|c| c.ahead_of_it(self.now)).collect())
    }

    /// The time goes on to `now`.
    pub(super) fn clock_goes_to(&mut self, now: Clock) {
        let steady = now.at.saturating_duration_since(self.now.at).as_secs();
        if now.unix.saturating_sub(self.now.unix) > steady.saturating_add(LEAP) {
            // The steady clock may have stood still while the computer slept, and then the peers' would seem to be behind.
            for p in self.peers.values_mut() {
                p.clock = None;
            }
        }
        self.now = now;
    }
}

/// The same, for the seconds by which it is ahead of each.
fn off_by(mut ahead: Vec<i64>) -> Option<ClockOff> {
    ahead.sort_unstable();
    let of = ahead.len();
    // Of two in the middle the one nearer to no difference, and none if they contradict each other.
    let (low, high) = (*ahead.get(of.checked_sub(1)? / 2)?, *ahead.get(of / 2)?);
    let median = if low > 0 { low } else { high.min(0) };
    if median.unsigned_abs() <= SMALL {
        return None;
    }
    let says_so = |a: &&i64| a.signum() == median.signum() && a.unsigned_abs() > SMALL;
    Some(ClockOff {
        ahead: median > 0,
        seconds: median.unsigned_abs(),
        said_by: ahead.iter().filter(says_so).count(),
        of,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_median_says_how_far_the_clock_is_off() {
        let off =
            |ahead: &[i64]| off_by(ahead.to_vec()).map(|o| (o.ahead, o.seconds, o.said_by, o.of));
        for right in [
            &[] as &[i64],
            &[30],
            &[-30],
            &[0, 90],
            &[-90, 90],
            &[0, 0, 900],
            &[-900, -900, 3, 4],
        ] {
            assert_eq!(off(right), None, "{right:?}");
        }
        assert_eq!(off(&[31]), Some((true, 31, 1, 1)));
        assert_eq!(off(&[-31]), Some((false, 31, 1, 1)));
        assert_eq!(off(&[80, 90]), Some((true, 80, 2, 2)));
        assert_eq!(off(&[-90, -80]), Some((false, 80, 2, 2)));
        assert_eq!(off(&[100, 2, 90, i64::MAX, -5]), Some((true, 90, 3, 5)));
        assert_eq!(off(&[i64::MIN, -90, 2]), Some((false, 90, 2, 3)));
    }
}
