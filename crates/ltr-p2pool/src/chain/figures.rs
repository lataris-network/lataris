//! Figures of a pool for whoever shows them (§13). They decide nothing, and taking them changes nothing.

use ltr_consensus::pow::{U512, block_work, target_from_compact, u256, widen};

use super::ShareChain;
use crate::share::PayoutLock;

/// The pool's rate is the one of so many seconds.
pub const RATE_OVER: u64 = 3_600;
/// A chain that is younger than this has its rate worked out as if it were this old: one lucky share says little.
const RATE_OVER_LEAST: u64 = 60;

/// What the window of the best share holds, one lock's part of it, and how fast the pool is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Figures {
    /// The best share's height, 0 without one.
    pub height: u64,
    /// The latest time of any share up to it, Unix seconds.
    pub time: u64,
    /// Shares of the main line in the window.
    pub shares: u32,
    /// Uncles they name.
    pub uncles: u32,
    /// How many of both are main blocks, whatever became of them on the main chain.
    pub blocks: u32,
    /// The lock's own among the shares.
    pub own_shares: u32,
    /// Its own among the uncles.
    pub own_uncles: u32,
    /// The lock's credits (§6.1).
    pub own: U512,
    /// Everybody's.
    pub all: U512,
    /// Hashes a second of the whole pool in the last [`RATE_OVER`] seconds, or since the chain began; 0 while there are
    /// too few shares to say.
    pub rate: u64,
    /// The main target of the best share's header, compact.
    pub main_bits: u32,
}

impl Figures {
    /// What the pool's next block can be expected to pay the lock, on average, if it is worth `value`: its part of the
    /// window. What a block does pay goes by its own window and, for small parts, by the lottery (§6.2).
    pub fn expected_pay(&self, value: u64) -> u64 {
        self.part_of(value)
    }

    /// The lock's part of the window in millionths.
    pub fn part_ppm(&self) -> u64 {
        self.part_of(1_000_000)
    }

    fn part_of(&self, whole: u64) -> u64 {
        let own = self.own.saturating_mul(widen(u256(whole)));
        own.checked_div(self.all).map_or(0, as_u64)
    }

    /// How many seconds the pool takes for a main block on average, at its rate now; `None` while that is not known.
    pub fn seconds_a_block(&self) -> Option<u64> {
        let hashes = block_work(target_from_compact(self.main_bits).ok()?);
        hashes
            .checked_div(u256(self.rate))
            .map(|s| as_u64(widen(s)))
    }
}

/// `n`, or the most there is.
fn as_u64(n: U512) -> u64 {
    n.try_into().unwrap_or(u64::MAX)
}

impl ShareChain {
    /// The figures at `now`, with the part of the lock `own`.
    pub fn figures(&mut self, own: &PayoutLock, now: u64) -> Figures {
        let best = self.best;
        let (Ok(window), Some(e)) = (self.window_state(&best), self.entries.get(&best)) else {
            return Figures::default();
        };
        let mut f = Figures {
            height: e.height,
            time: e.latest(),
            own: (window.window.credits().get(own))
                .copied()
                .unwrap_or(U512::ZERO),
            all: window.window.total(),
            main_bits: e.share.header.bits,
            ..Figures::default()
        };
        let before = u64::from(self.params.window).saturating_sub(1);
        let lowest = e.height.saturating_sub(before).max(1);
        let hour = now.saturating_sub(RATE_OVER);
        // Of the last hour: the work, and the first share with its own.
        let (mut work, mut first) = (U512::ZERO, None);
        let mut whole_hour = false;
        let mut cur = best;
        while let Some(e) = self.entries.get(&cur) {
            let in_window = e.height >= lowest;
            let recent = e.latest() > hour;
            whole_hour |= !recent;
            if !in_window && !recent {
                break;
            }
            let uncles = e.share.data.uncles.iter();
            let uncles = uncles.filter_map(|u| self.entries.get(u));
            let mut own_work = U512::ZERO;
            for (s, uncle) in std::iter::once((e, 0)).chain(uncles.map(|u| (u, 1))) {
                own_work = own_work.saturating_add(widen(s.weight));
                if in_window {
                    let mine = u32::from(s.share.data.payout == *own);
                    f.shares += 1 - uncle;
                    f.uncles += uncle;
                    f.blocks += u32::from(s.is_block);
                    f.own_shares += mine * (1 - uncle);
                    f.own_uncles += mine * uncle;
                }
            }
            if recent {
                work = work.saturating_add(own_work);
                first = Some((e.latest(), own_work));
            }
            cur = e.parent;
        }
        if let Some((since, own_work)) = first {
            let (work, seconds) = if whole_hour {
                (work, RATE_OVER)
            } else {
                // What the first share took was done before it.
                let age = now.saturating_sub(since).max(RATE_OVER_LEAST);
                (work.saturating_sub(own_work), age)
            };
            f.rate = as_u64(work / widen(u256(seconds)));
        }
        f
    }
}
