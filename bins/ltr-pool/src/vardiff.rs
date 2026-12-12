//! Variable share difficulty (docs/POOL.md §7): each connection's share target is moved so
//! that it sends about one share every `share_secs`.
//!
//! Targets, not difficulties, are computed: `target = 2^256 / work − 1` approximately, where
//! `work` is the expected number of hashes per share. All arithmetic is on integers.
//!
//! A miner far faster than its target does not wait for the next retarget: once `fast_shares`
//! shares have come at least four times too often, the target is made harder at once (up to
//! [`FAST_MAX_STEP`] times per step), so a fast miner settles within seconds instead of reaching
//! the per-tip share cap ([`crate::share::MAX_SHARES_PER_TIP`]).

use ltr_consensus::pow::{U256, U512, narrow, widen};

/// The most a fast retarget makes the target harder in one step.
pub const FAST_MAX_STEP: u64 = 64;

/// Vardiff settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarDiffConfig {
    /// Wanted seconds between shares.
    pub share_secs: u64,
    /// Seconds between retargets.
    pub retarget_secs: u64,
    /// Easiest share: expected hashes per share.
    pub min_work: u64,
    /// Hardest share: expected hashes per share.
    pub max_work: u64,
    /// Starting point.
    pub start_work: u64,
    /// Shares that, arriving at least four times too often, retarget at once rather than at the
    /// next `retarget_secs` (0: never). A miner on target sends 16 shares in 30 s with a
    /// probability under one in a million.
    pub fast_shares: u64,
}

impl Default for VarDiffConfig {
    fn default() -> Self {
        Self {
            share_secs: 10,
            retarget_secs: 30,
            // RandomX-LTR (ADR 0022): a desktop does about 1,000 to 5,000 hashes a second, so a share
            // every 10 s is about 2^14 hashes; the floor fits a slow machine in light mode.
            min_work: 1 << 10,
            max_work: u64::MAX,
            start_work: 1 << 14,
            fast_shares: 16,
        }
    }
}

/// The share target with about `work` expected hashes per share: `floor((2^256 − 1) / work)`.
pub fn target_for_work(work: u64) -> U256 {
    U256::MAX / U256::from(work.max(1))
}

fn mul_div(t: U256, num: u64, den: u64) -> U256 {
    let v = widen(t) * U512::from(num) / U512::from(den.max(1));
    narrow(v).unwrap_or(U256::MAX)
}

/// One connection's vardiff state. Times are seconds on any monotonic clock.
#[derive(Clone, Debug)]
pub struct VarDiff {
    cfg: VarDiffConfig,
    target: U256,
    since: u64,
    shares: u64,
}

impl VarDiff {
    /// Start at `cfg.start_work`.
    pub fn new(cfg: VarDiffConfig, now: u64) -> Self {
        let mut v = Self {
            cfg,
            target: U256::MAX,
            since: now,
            shares: 0,
        };
        v.target = v.clamp(target_for_work(cfg.start_work));
        v
    }

    /// The current share target.
    pub fn target(&self) -> U256 {
        self.target
    }

    fn clamp(&self, t: U256) -> U256 {
        let easiest = target_for_work(self.cfg.min_work);
        let hardest = target_for_work(self.cfg.max_work.max(self.cfg.min_work));
        t.clamp(hardest, easiest)
    }

    /// Count a share that met its target (credited, or refused only for the per-tip cap);
    /// returns the new target if it changed.
    pub fn on_share(&mut self, now: u64) -> Option<U256> {
        self.shares = self.shares.saturating_add(1);
        if self.too_fast(now) {
            return self.fast_retarget(now);
        }
        self.retarget(now)
    }

    /// Whether the shares since the last retarget came at least four times too often, and are
    /// enough of them to tell (`fast_shares`).
    fn too_fast(&self, now: u64) -> bool {
        let span = now.saturating_sub(self.since).max(1);
        self.cfg.fast_shares > 0
            && self.shares >= self.cfg.fast_shares
            && span < self.cfg.retarget_secs.max(1)
            && self.shares.saturating_mul(self.cfg.share_secs.max(1)) >= span.saturating_mul(4)
    }

    /// Make the target harder by the measured excess (whole seconds, at least one), at most
    /// [`FAST_MAX_STEP`] times.
    fn fast_retarget(&mut self, now: u64) -> Option<U256> {
        let span = now.saturating_sub(self.since).max(1);
        let old = self.target;
        let scaled = mul_div(
            old,
            span,
            self.shares.saturating_mul(self.cfg.share_secs.max(1)),
        );
        let new = self.clamp(scaled.max(old / U256::from(FAST_MAX_STEP)));
        self.since = now;
        self.shares = 0;
        if new == old {
            return None;
        }
        self.target = new;
        Some(new)
    }

    /// Called periodically: a miner that sends no shares gets an easier target too.
    pub fn on_tick(&mut self, now: u64) -> Option<U256> {
        self.retarget(now)
    }

    fn retarget(&mut self, now: u64) -> Option<U256> {
        let elapsed = now.saturating_sub(self.since);
        if elapsed < self.cfg.retarget_secs.max(1) {
            return None;
        }
        let old = self.target;
        // Shares came `shares × share_secs / elapsed` times too often: scale the target by
        // the inverse, at most 4× either way per step.
        let wanted = if self.shares == 0 {
            mul_div(old, 4, 1)
        } else {
            let scaled = mul_div(
                old,
                elapsed,
                self.shares.saturating_mul(self.cfg.share_secs),
            );
            scaled.clamp(old / U256::from(4u8), mul_div(old, 4, 1))
        };
        let new = self.clamp(wanted);
        self.since = now;
        self.shares = 0;
        // Ignore changes under 25%, so a steady miner is not sent a new target every time
        // (but always reach a bound).
        let small =
            mul_div(new, 4, 1) >= mul_div(old, 3, 1) && mul_div(new, 3, 1) <= mul_div(old, 4, 1);
        if new == old || (small && new == wanted) {
            return None;
        }
        self.target = new;
        Some(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::work_of;

    fn cfg() -> VarDiffConfig {
        VarDiffConfig {
            share_secs: 10,
            retarget_secs: 30,
            min_work: 1 << 10,
            max_work: 1 << 40,
            start_work: 1 << 20,
            fast_shares: 16,
        }
    }

    /// A miner of `rate` hashes a second, mining `secs` seconds from `v`'s start, finding a share
    /// every `work` hashes of the target in force (carried over between seconds); the first
    /// second at which its shares come at most `slack` times too often, if any.
    fn settles(v: &mut VarDiff, rate: u128, secs: u64, slack: u128) -> Option<u64> {
        let wanted = rate * u128::from(cfg().share_secs);
        let mut hashes = 0u128;
        let mut settled = None;
        for now in 0..secs {
            hashes += rate;
            while hashes >= work_of(v.target()) {
                hashes -= work_of(v.target());
                v.on_share(now);
            }
            let on_target = work_of(v.target()) * slack >= wanted;
            if on_target && settled.is_none() {
                settled = Some(now);
            }
            if !on_target {
                settled = None;
            }
        }
        settled
    }

    // Review finding NR1: a miner far faster than its starting target used to wait 30 s per
    // fourfold step (about three minutes for 2,400 times too fast), reaching the per-tip share cap
    // on the way. It now settles within seconds.
    #[test]
    fn a_fast_miner_settles_within_seconds() {
        // 2,400 times too fast at the start: 240 shares a second at the starting 2^20 hashes a
        // share, against one share every 10 s wanted.
        let rate = u128::from(1u64 << 20) * 240;
        let mut v = VarDiff::new(cfg(), 0);
        let when = settles(&mut v, rate, 120, 4).unwrap_or_else(|| panic!("never settled"));
        assert!(when <= 10, "settled after {when} s");
        // Settled means about one share every 10 s, not overshot into a target far too hard.
        let per_share = work_of(v.target());
        assert!(
            per_share <= rate * 10 * 4 && per_share * 4 >= rate * 10,
            "{per_share}"
        );
    }

    // The fast path leaves a miner near its target alone: for an hour at one share every 10 s
    // (and at twice that), its targets are those of the 30-second retargets alone.
    #[test]
    fn the_fast_path_leaves_a_miner_near_target_alone() {
        for rate in [u128::from(1u64 << 20) / 10, u128::from(1u64 << 20) / 5] {
            let mut v = VarDiff::new(cfg(), 0);
            let mut plain = VarDiff::new(
                VarDiffConfig {
                    fast_shares: 0,
                    ..cfg()
                },
                0,
            );
            let mut hashes = 0u128;
            for now in 0..3600 {
                hashes += rate;
                while hashes >= work_of(v.target()) {
                    hashes -= work_of(v.target());
                    assert_eq!(v.on_share(now), plain.on_share(now), "at {now} s");
                }
                assert_eq!(v.on_tick(now), plain.on_tick(now), "at {now} s");
            }
        }
        // 0 turns the fast path off: 16 shares in one second wait for the retarget.
        let mut off = VarDiff::new(
            VarDiffConfig {
                fast_shares: 0,
                ..cfg()
            },
            0,
        );
        for _ in 0..16 {
            assert_eq!(off.on_share(1), None);
        }
    }

    #[test]
    fn targets_and_work_agree() {
        for w in [1u64, 2, 1 << 16, 1 << 40, u64::MAX] {
            let got = work_of(target_for_work(w));
            // floor((2^256 − 1) / w) gives w − 1 ≤ work ≤ w + 1.
            assert!(
                got + 1 >= u128::from(w) && got <= u128::from(w) + 1,
                "{w} {got}"
            );
        }
    }

    #[test]
    fn a_fast_miner_gets_a_harder_target_and_a_slow_one_an_easier() {
        let mut v = VarDiff::new(cfg(), 0);
        let start = v.target();
        assert_eq!(start, target_for_work(1 << 20));
        // 12 shares in 30 s: four times too many → 4× the work.
        for t in 1..12 {
            assert_eq!(v.on_share(t), None, "not before retarget_secs");
        }
        let harder = v.on_share(30).unwrap_or_else(|| panic!("retarget"));
        assert_eq!(harder, start / U256::from(4u8));
        // 3 shares in 30 s: on target, no change.
        v.on_share(40);
        v.on_share(50);
        assert_eq!(v.on_share(60), None);
        // Nothing for 30 s: 4× easier.
        assert_eq!(v.on_tick(90), Some(mul_div(harder, 4, 1)));
        // 2 shares in 30 s: 1.5× easier (more than the 25% dead band).
        v.on_share(100);
        let t = v.target();
        assert_eq!(v.on_share(120), Some(mul_div(t, 3, 2)));
    }

    #[test]
    fn the_target_stays_within_bounds() {
        let mut v = VarDiff::new(cfg(), 0);
        let mut now = 0;
        for _ in 0..40 {
            now += 30;
            v.on_tick(now);
        }
        assert_eq!(v.target(), target_for_work(1 << 10), "easiest");
        for _ in 0..40 {
            for _ in 0..1000 {
                v.on_share(now);
            }
            now += 30;
            v.on_share(now);
        }
        assert_eq!(v.target(), target_for_work(1 << 40), "hardest");
        let odd = VarDiff::new(
            VarDiffConfig {
                start_work: 1,
                ..cfg()
            },
            0,
        );
        assert_eq!(odd.target(), target_for_work(1 << 10), "start clamped");
    }
}
