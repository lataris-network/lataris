//! Timeouts from chain time and the invariant checks I1–I3 (design §3.3).
//!
//! `T_c = MTP_c(tip) + D_c`: a refund opens when chain c's own median time past passes `T_c`, so
//! device clocks never decide a refund. The wall clock is used only for freshness (a tip older
//! than X is stale) and fails safe; a device clock more than 10 minutes behind the tips warns.

use crate::chain::{ChainId, TipView};
use crate::net::{BtcNetwork, SwapNetworks};
use crate::terms::{Direction, Terms};
use ltr_primitives::Network;

const HOUR: u64 = 3_600;

/// D1, M, D2 and R of one direction, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Timeouts {
    /// The taker's lock on C1 runs this long.
    pub d1: u64,
    /// The least gap between the two refunds, after slack.
    pub m: u64,
    /// The maker's lock on C2 runs this long.
    pub d2: u64,
    /// The taker reveals only with at least this long left on C2.
    pub r: u64,
}

impl Timeouts {
    /// LTR → BTC: D1 12 h on Lataris, M 6 h, D2 6 h on Bitcoin, R 3 h.
    pub const LTR_TO_BTC: Self = Self {
        d1: 12 * HOUR,
        m: 6 * HOUR,
        d2: 6 * HOUR,
        r: 3 * HOUR,
    };
    /// BTC → LTR: D1 12 h on Bitcoin, M 8 h, D2 4 h on Lataris, R 1 h.
    pub const BTC_TO_LTR: Self = Self {
        d1: 12 * HOUR,
        m: 8 * HOUR,
        d2: 4 * HOUR,
        r: HOUR,
    };

    /// The design's values for `direction`.
    pub const fn for_direction(direction: Direction) -> Self {
        match direction {
            Direction::SellLtrForBtc => Self::LTR_TO_BTC,
            Direction::SellBtcForLtr => Self::BTC_TO_LTR,
        }
    }
}

/// I1's slack on each chain's time left with the base 10 minutes to fund (15 minutes): the time
/// to fund and 5 minutes more ([`Schedule::i1_slack`]).
pub const I1_SLACK: u64 = 900;
/// I2's slack on the gap and the extra on R (30 minutes).
pub const I2_SLACK: u64 = 1_800;
/// A device clock this far behind the newest tip time warns (10 minutes).
pub const CLOCK_SKEW: u64 = 600;
/// The most a signed refund time may lie past `MTP_c + D_c` as the taker sees chain c at
/// acceptance (1 hour): sources may differ by 30 minutes, the maker read the tips a moment
/// earlier, and the margins carry 1 hour of [BLK-8] drift.
pub const TERMS_SLACK: u64 = HOUR;

/// The base time to fund, in seconds after acceptance: what the design's D values were made for,
/// and what the test networks keep.
pub const BASE_FUND_BY: u64 = 600;
/// The base time to lock, in seconds after acceptance (as [`BASE_FUND_BY`]).
pub const BASE_LOCK_BY: u64 = 1_800;
/// On main the maker may wait this many times the expected time of K blocks of the taker's lock
/// (S-1). The time of K blocks is a sum of K exponential gaps (Gamma(K)); the chance that K blocks
/// take longer than 4 K mean gaps is P(Poisson(4K) < K): 3.1e-6 for Bitcoin's 6 blocks (1.3e-5
/// with one more block before the lock is mined), 1.5e-44 for Lataris's 60 (5e-10 at half the
/// hash rate). Late, the maker does not lock and the taker refunds at T1: no loss, a long wait.
pub const LOCK_WAIT_MULTIPLE: u64 = 4;
/// On main, with Bitcoin on either side, D1 is this much longer and I1 allows this much drift of
/// chain time (1 h 30 min). Bitcoin's median time past lags its tip by about an hour with a
/// spread of about 25 minutes, drawn afresh at each read; a maker locking hours after acceptance
/// sees a lag independent of the one T1 and T2 were taken at, so the gap I2 checks varies by
/// some 35 minutes either way (19 to 26 % of honest swaps refused with I2's 30 minutes alone).
/// A longer D1 keeps M and every margin and moves only the taker's refund later.
pub const BTC_MTP_ALLOWANCE: u64 = 5_400;
/// On main the taker selling BTC has this long to fund (2 hours): its deposit must have one
/// confirmation first (sent within 10 minutes, P(no block in the 110 left) = e^-11 = 1.7e-5).
pub const MAIN_BTC_DEPOSIT_SECS: u64 = 7_200;

/// The expected seconds between blocks of `chain` on its main network (Ethereum: a slot).
pub const fn main_block_time(chain: ChainId) -> u64 {
    match chain {
        ChainId::Lataris => 60,
        ChainId::Bitcoin => 600,
        ChainId::Ethereum => 12,
    }
}

/// The deadlines and timeouts of one kind of swap on one pair of networks: the one table the
/// maker signs from, the taker bounds terms by ([`bounded`], `bounded_evm`) and I1–I3 check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Schedule {
    /// D1, M, D2, R.
    pub timeouts: Timeouts,
    /// The most seconds from acceptance to `fund_by`.
    pub fund_by: u64,
    /// The seconds from `fund_by` to `lock_by`: the maker's wait for K confirmations of a lock
    /// sent as late as allowed.
    pub lock_wait: u64,
    /// How far chain time may run ahead of the wall clock between acceptance and funding, for I1.
    pub drift: u64,
}

impl Schedule {
    /// The test networks': the design's D values, 10 minutes to fund and 30 to lock.
    pub const fn base(timeouts: Timeouts) -> Self {
        Self {
            timeouts,
            fund_by: BASE_FUND_BY,
            lock_wait: BASE_LOCK_BY - BASE_FUND_BY,
            drift: I1_SLACK - BASE_FUND_BY,
        }
    }

    /// Main's, where the taker locks on `c1` (`k1` confirmations) and has `fund_by` seconds to
    /// fund: the maker waits [`LOCK_WAIT_MULTIPLE`] times K blocks' expected time, and D1 and D2
    /// grow by exactly what `lock_by` grew past [`BASE_LOCK_BY`], so every margin the design
    /// gave a maker locking at the base `lock_by` holds for one locking at this one. With Bitcoin
    /// on either side (`bitcoin`), D1 grows by [`BTC_MTP_ALLOWANCE`] more and I1 allows as much
    /// drift: Bitcoin's median time past runs behind its clock by a lag that differs from one read
    /// to the next, and hours apart those reads are independent.
    pub const fn main(base: Timeouts, c1: ChainId, k1: u32, fund_by: u64, bitcoin: bool) -> Self {
        let lock_wait = LOCK_WAIT_MULTIPLE
            .saturating_mul(k1 as u64)
            .saturating_mul(main_block_time(c1));
        let shift = fund_by
            .saturating_add(lock_wait)
            .saturating_sub(BASE_LOCK_BY);
        let (extra, drift) = if bitcoin {
            (BTC_MTP_ALLOWANCE, BTC_MTP_ALLOWANCE)
        } else {
            (0, I1_SLACK - BASE_FUND_BY)
        };
        Self {
            timeouts: Timeouts {
                d1: base.d1.saturating_add(shift).saturating_add(extra),
                m: base.m,
                d2: base.d2.saturating_add(shift),
                r: base.r,
            },
            fund_by,
            lock_wait,
            drift,
        }
    }

    /// The most seconds from acceptance to `lock_by`.
    pub const fn lock_by(&self) -> u64 {
        self.fund_by.saturating_add(self.lock_wait)
    }

    /// I1's slack: the time to fund and the chain-time drift allowed ([`I1_SLACK`] with the base
    /// time).
    pub const fn i1_slack(&self) -> u64 {
        self.fund_by.saturating_add(self.drift)
    }
}

/// The schedule of a Bitcoin-pair swap in `direction` on `networks`.
pub const fn schedule(networks: SwapNetworks, direction: Direction) -> Schedule {
    let base = Timeouts::for_direction(direction);
    if !networks.is_main() {
        return Schedule::base(base);
    }
    let c1 = direction.c1();
    let fund_by = match direction {
        Direction::SellBtcForLtr => MAIN_BTC_DEPOSIT_SECS,
        Direction::SellLtrForBtc => BASE_FUND_BY,
    };
    Schedule::main(base, c1, confirmations(c1, networks), fund_by, true)
}

/// The freshness limit X of `chain` (design §3.3): Lataris 20 blocks, Bitcoin 2 hours.
pub const fn freshness(chain: ChainId, networks: SwapNetworks) -> u64 {
    match chain {
        // 20 blocks: 1-minute blocks on main, 30 s on the testnet (and regtest, mined on demand).
        ChainId::Lataris => match networks.lataris {
            Network::Main => 20 * 60,
            Network::Devnet | Network::Regtest => 20 * 30,
        },
        ChainId::Bitcoin => 2 * HOUR,
        ChainId::Ethereum => crate::eth::FRESHNESS,
    }
}

/// K, the confirmations a lock on `chain` needs before the other side acts.
pub const fn confirmations(chain: ChainId, networks: SwapNetworks) -> u32 {
    match chain {
        ChainId::Lataris => match networks.lataris {
            // ADR 0014's rent cost.
            Network::Main => 60,
            Network::Devnet => 10,
            Network::Regtest => 1,
        },
        ChainId::Bitcoin => match networks.bitcoin {
            BtcNetwork::Main => 6,
            BtcNetwork::Testnet | BtcNetwork::Signet => 2,
            BtcNetwork::Regtest => 1,
        },
        // Pairs with Ethereum carry their own (`eth::EvmNetwork::confirmations`); this is the
        // main network's, never fewer.
        ChainId::Ethereum => crate::eth::MAIN_CONFIRMATIONS,
    }
}

/// Why a check refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Refusal {
    /// The chain's tip is older than its freshness limit.
    Stale(ChainId),
    /// `fund_by` has passed.
    FundByPassed,
    /// `lock_by` has passed.
    LockByPassed,
    /// Too little time is left on the chain's lock.
    TimeLeft(ChainId),
    /// The gap between the refunds is below M.
    Margin,
    /// The refund time on the chain's lock lies further ahead than D allows.
    TooFar(ChainId),
    /// The confirmations asked of the chain's lock are not the network's K.
    Confirmations(ChainId),
    /// `fund_by` or `lock_by` lies further ahead than the protocol allows.
    Deadline,
    /// `lock_by` leaves less time after `fund_by` than K confirmations need on this network.
    LockWindow,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale(c) => write!(f, "the {c:?} tip is stale"),
            Self::FundByPassed => f.write_str("the time to fund has passed"),
            Self::LockByPassed => f.write_str("the time to lock has passed"),
            Self::TimeLeft(c) => write!(f, "too little time is left on the {c:?} lock"),
            Self::Margin => f.write_str("the refunds are too close together"),
            Self::TooFar(c) => write!(f, "the refund time of the {c:?} lock is too far ahead"),
            Self::Confirmations(c) => {
                write!(f, "the confirmations asked on {c:?} are not the network's")
            }
            Self::Deadline => f.write_str("fund_by or lock_by is too far ahead"),
            Self::LockWindow => f.write_str(
                "the maker's time to lock is shorter than the confirmations it waits for",
            ),
        }
    }
}

/// The times of one swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// The taker's refund time on C1.
    pub t1: u64,
    /// The maker's refund time on C2.
    pub t2: u64,
    /// Fund by.
    pub fund_by: u64,
    /// Lock by.
    pub lock_by: u64,
    /// D1, M, D2, R.
    pub timeouts: Timeouts,
    /// I1's slack ([`Schedule::i1_slack`]).
    pub i1_slack: u64,
}

impl Window {
    /// The window of `terms`.
    pub const fn of(terms: &Terms) -> Self {
        Self::with(
            terms.t1,
            terms.t2,
            terms.fund_by,
            terms.lock_by,
            &schedule(terms.networks, terms.direction),
        )
    }

    /// The window of these times under `schedule`.
    pub const fn with(t1: u64, t2: u64, fund_by: u64, lock_by: u64, schedule: &Schedule) -> Self {
        Self {
            t1,
            t2,
            fund_by,
            lock_by,
            timeouts: schedule.timeouts,
            i1_slack: schedule.i1_slack(),
        }
    }
}

/// Both chains' agreed tips, the wall clock and the freshness limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Views {
    /// Wall clock.
    pub now: u64,
    /// C1's tips.
    pub c1: TipView,
    /// C2's tips.
    pub c2: TipView,
    /// C1's freshness limit.
    pub fresh_c1: u64,
    /// C2's freshness limit.
    pub fresh_c2: u64,
}

/// Whether `view` is fresh at `now`.
pub const fn is_fresh(view: &TipView, now: u64, limit: u64) -> bool {
    now.saturating_sub(view.time_oldest) <= limit
}

/// `t − mtp`, `None` once `mtp` has reached `t`.
const fn left(t: u64, mtp: u64) -> Option<u64> {
    t.checked_sub(mtp)
}

fn fresh_both(v: &Views) -> Result<(), Refusal> {
    if !is_fresh(&v.c1, v.now, v.fresh_c1) {
        return Err(Refusal::Stale(v.c1.chain));
    }
    if !is_fresh(&v.c2, v.now, v.fresh_c2) {
        return Err(Refusal::Stale(v.c2.chain));
    }
    Ok(())
}

/// The taker's bounds on signed terms at acceptance, from its own view of both chains (`v.c1`,
/// `v.c2`) and its clock (`v.now`), by the networks' [`Schedule`]: on each chain
/// `T_c − MTP_c,max ≤ D_c + 1 h`; each lock's confirmations exactly the network's K; `fund_by` and
/// `lock_by` no later than the schedule's (plus the clock tolerance); and `lock_by − fund_by` at
/// least the schedule's wait for K confirmations. Without them a maker could sign a refund time
/// decades away and never lock, freezing the taker's coins or holding them for ransom against the
/// abort signature, or give itself too little time to lock so that the swap could only refund.
pub fn bounded(terms: &Terms, v: &Views) -> Result<(), Refusal> {
    let s = schedule(terms.networks, terms.direction);
    let (c1, c2) = (terms.direction.c1(), terms.direction.c2());
    if terms.confirmations_c1 != confirmations(c1, terms.networks) {
        return Err(Refusal::Confirmations(c1));
    }
    if terms.confirmations_c2 != confirmations(c2, terms.networks) {
        return Err(Refusal::Confirmations(c2));
    }
    bounded_times(
        (terms.t1, terms.t2),
        (terms.fund_by, terms.lock_by),
        &s,
        v,
        |_| false,
    )
}

/// The time bounds of [`bounded`] (and the Ethereum pairs' `bounded_evm`): T1 and T2 against
/// D1 and D2 (and `too_big`, a T the lock cannot hold), `fund_by` and `lock_by` against `s`.
pub fn bounded_times(
    (t1, t2): (u64, u64),
    (fund_by, lock_by): (u64, u64),
    s: &Schedule,
    v: &Views,
    too_big: fn(u64) -> bool,
) -> Result<(), Refusal> {
    let too_far = |t: u64, mtp: u64, d: u64| {
        too_big(t) || t.saturating_sub(mtp) > d.saturating_add(TERMS_SLACK)
    };
    if too_far(t1, v.c1.mtp_max, s.timeouts.d1) {
        return Err(Refusal::TooFar(v.c1.chain));
    }
    if too_far(t2, v.c2.mtp_max, s.timeouts.d2) {
        return Err(Refusal::TooFar(v.c2.chain));
    }
    let fund_max = v.now.saturating_add(s.fund_by).saturating_add(CLOCK_SKEW);
    let lock_max = v.now.saturating_add(s.lock_by()).saturating_add(CLOCK_SKEW);
    if fund_by > fund_max || lock_by > lock_max || lock_by.saturating_sub(fund_by) > s.lock_by() {
        return Err(Refusal::Deadline);
    }
    if lock_by.saturating_sub(fund_by) < s.lock_wait {
        return Err(Refusal::LockWindow);
    }
    Ok(())
}

/// I1, at the taker's funding: both tips fresh, `fund_by` not passed, and on each chain
/// `T_c − MTP_c,max ≥ D_c −` the time to fund − 5 min (15 min with the base 10 minutes).
pub fn i1(w: &Window, v: &Views) -> Result<(), Refusal> {
    fresh_both(v)?;
    if v.now > w.fund_by {
        return Err(Refusal::FundByPassed);
    }
    let need1 = w.timeouts.d1.saturating_sub(w.i1_slack);
    let need2 = w.timeouts.d2.saturating_sub(w.i1_slack);
    if left(w.t1, v.c1.mtp_max).is_none_or(|l| l < need1) {
        return Err(Refusal::TimeLeft(v.c1.chain));
    }
    if left(w.t2, v.c2.mtp_max).is_none_or(|l| l < need2) {
        return Err(Refusal::TimeLeft(v.c2.chain));
    }
    Ok(())
}

/// I2, at the maker's lock: both tips fresh, `lock_by` not passed,
/// `(T1 − MTP1,max) − (T2 − MTP2,min) ≥ M − 30 min` and `T2 − MTP2,max ≥ R + 30 min`.
pub fn i2(w: &Window, v: &Views) -> Result<(), Refusal> {
    fresh_both(v)?;
    if v.now > w.lock_by {
        return Err(Refusal::LockByPassed);
    }
    let left2_worst = left(w.t2, v.c2.mtp_max).ok_or(Refusal::TimeLeft(v.c2.chain))?;
    if left2_worst < w.timeouts.r.saturating_add(I2_SLACK) {
        return Err(Refusal::TimeLeft(v.c2.chain));
    }
    let left1 = left(w.t1, v.c1.mtp_max).ok_or(Refusal::TimeLeft(v.c1.chain))?;
    let left2_best = left(w.t2, v.c2.mtp_min).ok_or(Refusal::TimeLeft(v.c2.chain))?;
    if left1
        .checked_sub(left2_best)
        .is_none_or(|gap| gap < w.timeouts.m.saturating_sub(I2_SLACK))
    {
        return Err(Refusal::Margin);
    }
    Ok(())
}

/// I3, at the taker's reveal: C2's tip fresh (and agreed: a [`TipView`] exists only then) and
/// `T2 − MTP2,max ≥ R`.
pub fn i3(w: &Window, c2: &TipView, now: u64, fresh_c2: u64) -> Result<(), Refusal> {
    if !is_fresh(c2, now, fresh_c2) {
        return Err(Refusal::Stale(c2.chain));
    }
    if left(w.t2, c2.mtp_max).is_none_or(|l| l < w.timeouts.r) {
        return Err(Refusal::TimeLeft(c2.chain));
    }
    Ok(())
}

/// Whether a refund at `t` is open: the lesser median time past is above it.
pub const fn refund_open(t: u64, view: &TipView) -> bool {
    view.mtp_min > t
}

/// Whether the device clock is more than [`CLOCK_SKEW`] behind the newest tip time (a warning,
/// never a refusal).
pub const fn clock_behind(now: u64, view: &TipView) -> bool {
    view.time_newest > now.saturating_add(CLOCK_SKEW)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use proptest::prelude::*;

    const NOW: u64 = 1_800_000_000;

    fn view(chain: ChainId, mtp_min: u64, mtp_max: u64, time: u64) -> TipView {
        TipView {
            chain,
            height_min: 100,
            height_max: 101,
            mtp_min,
            mtp_max,
            time_oldest: time,
            time_newest: time,
            sources: 2,
        }
    }

    fn window(d: Direction) -> (Window, Views) {
        let t = Timeouts::for_direction(d);
        let mtp1 = NOW - 3_000;
        let mtp2 = NOW - 2_000;
        let w = Window {
            t1: mtp1 + t.d1,
            t2: mtp2 + t.d2,
            fund_by: NOW + 600,
            lock_by: NOW + 1_800,
            timeouts: t,
            i1_slack: I1_SLACK,
        };
        let fresh = |c: ChainId| if c == ChainId::Lataris { 600 } else { 7_200 };
        let v = Views {
            now: NOW,
            c1: view(d.c1(), mtp1, mtp1, NOW - 60),
            c2: view(d.c2(), mtp2, mtp2, NOW - 60),
            fresh_c1: fresh(d.c1()),
            fresh_c2: fresh(d.c2()),
        };
        (w, v)
    }

    #[test]
    fn design_values() {
        assert_eq!(
            Timeouts::LTR_TO_BTC,
            Timeouts {
                d1: 43_200,
                m: 21_600,
                d2: 21_600,
                r: 10_800
            }
        );
        assert_eq!(
            Timeouts::BTC_TO_LTR,
            Timeouts {
                d1: 43_200,
                m: 28_800,
                d2: 14_400,
                r: 3_600
            }
        );
        let testnet = SwapNetworks {
            lataris: Network::Devnet,
            bitcoin: BtcNetwork::Signet,
        };
        assert_eq!(freshness(ChainId::Lataris, testnet), 600);
        assert_eq!(freshness(ChainId::Bitcoin, testnet), 7_200);
        assert_eq!(confirmations(ChainId::Lataris, testnet), 10);
        assert_eq!(confirmations(ChainId::Bitcoin, testnet), 2);
        let main = SwapNetworks {
            lataris: Network::Main,
            bitcoin: BtcNetwork::Main,
        };
        assert_eq!(freshness(ChainId::Lataris, main), 1_200);
        assert!(confirmations(ChainId::Lataris, main) >= 60);
        assert!(confirmations(ChainId::Bitcoin, main) >= 3);
        let regtest = SwapNetworks {
            lataris: Network::Regtest,
            bitcoin: BtcNetwork::Regtest,
        };
        assert_eq!(confirmations(ChainId::Bitcoin, regtest), 1);
    }

    #[test]
    fn i1_accepts_fresh_terms() {
        for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
            let (w, v) = window(d);
            assert_eq!(i1(&w, &v), Ok(()));
        }
    }

    #[test]
    fn i1_refuses_after_fund_by() {
        let (w, mut v) = window(Direction::SellBtcForLtr);
        v.now = w.fund_by + 1;
        v.c1.time_oldest = v.now;
        v.c2.time_oldest = v.now;
        assert_eq!(i1(&w, &v), Err(Refusal::FundByPassed));
    }

    #[test]
    fn i1_needs_time_left_on_both() {
        let (w, mut v) = window(Direction::SellLtrForBtc);
        v.c2.mtp_max = w.t2 - (w.timeouts.d2 - I1_SLACK) + 1;
        assert_eq!(i1(&w, &v), Err(Refusal::TimeLeft(ChainId::Bitcoin)));
        let (w, mut v) = window(Direction::SellLtrForBtc);
        v.c1.mtp_max = w.t1 + 5;
        assert_eq!(
            i1(&w, &v),
            Err(Refusal::TimeLeft(ChainId::Lataris)),
            "past T"
        );
    }

    #[test]
    fn i2_margin_boundary() {
        let (mut w, v) = window(Direction::SellLtrForBtc);
        let left2 = w.t2 - v.c2.mtp_min;
        // Gap exactly M − 30 min passes; one second less fails.
        w.t1 = v.c1.mtp_max + left2 + w.timeouts.m - I2_SLACK;
        assert_eq!(i2(&w, &v), Ok(()));
        w.t1 -= 1;
        assert_eq!(i2(&w, &v), Err(Refusal::Margin));
        let (w, mut v) = window(Direction::SellBtcForLtr);
        v.c2.mtp_max = w.t2 - (w.timeouts.r + I2_SLACK) + 1;
        assert_eq!(i2(&w, &v), Err(Refusal::TimeLeft(ChainId::Lataris)));
        let (w, mut v) = window(Direction::SellBtcForLtr);
        v.now = w.lock_by + 1;
        v.c1.time_oldest = v.now;
        v.c2.time_oldest = v.now;
        assert_eq!(i2(&w, &v), Err(Refusal::LockByPassed));
    }

    #[test]
    fn i3_refuses_after_window() {
        let (w, v) = window(Direction::SellLtrForBtc);
        let mut c2 = v.c2;
        c2.mtp_max = w.t2 - w.timeouts.r;
        assert_eq!(i3(&w, &c2, NOW, 7_200), Ok(()));
        c2.mtp_max += 1;
        assert_eq!(
            i3(&w, &c2, NOW, 7_200),
            Err(Refusal::TimeLeft(ChainId::Bitcoin))
        );
    }

    #[test]
    fn stale_tip_refuses() {
        let (w, mut v) = window(Direction::SellBtcForLtr);
        v.c2.time_oldest = NOW - 601;
        assert_eq!(i1(&w, &v), Err(Refusal::Stale(ChainId::Lataris)));
        assert_eq!(
            i3(&w, &v.c2, NOW, v.fresh_c2),
            Err(Refusal::Stale(ChainId::Lataris))
        );
        assert!(is_fresh(&v.c1, NOW, 7_200));
        assert!(!is_fresh(&v.c2, NOW, 600));
    }

    #[test]
    fn refund_opens_only_on_lesser_mtp() {
        let t = 1_000;
        assert!(!refund_open(t, &view(ChainId::Bitcoin, 1_000, 5_000, NOW)));
        assert!(refund_open(t, &view(ChainId::Bitcoin, 1_001, 1_001, NOW)));
    }

    #[test]
    fn clock_skew_warns_only() {
        let (w, mut v) = window(Direction::SellLtrForBtc);
        v.c1.time_newest = NOW + CLOCK_SKEW + 1;
        assert!(clock_behind(NOW, &v.c1));
        assert!(!clock_behind(NOW, &v.c2));
        assert_eq!(i1(&w, &v), Ok(()), "a skewed clock only warns");
    }

    #[test]
    fn mtp_jump_closes_window() {
        // A stalled C2 resumes and its MTP jumps past T2 − R: no reveal.
        let (w, v) = window(Direction::SellBtcForLtr);
        let mut c2 = v.c2;
        assert_eq!(i3(&w, &c2, NOW, 600), Ok(()));
        c2.mtp_max = w.t2 - w.timeouts.r + 3_600;
        assert!(i3(&w, &c2, NOW, 600).is_err());
    }

    #[test]
    fn bounded_refuses_far_refunds_other_k_and_late_deadlines() {
        use crate::engine::LOCK_BY_SECS;
        for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
            let t = crate::terms::tests::terms(d);
            let to = Timeouts::for_direction(d);
            let (mtp1, mtp2) = (t.t1 - to.d1, t.t2 - to.d2);
            let v = Views {
                now: NOW,
                c1: view(d.c1(), mtp1, mtp1, NOW - 60),
                c2: view(d.c2(), mtp2, mtp2, NOW - 60),
                fresh_c1: 600,
                fresh_c2: 600,
            };
            assert_eq!(bounded(&t, &v), Ok(()), "{d:?}");
            let mut x = t.clone();
            x.t1 += TERMS_SLACK;
            assert_eq!(bounded(&x, &v), Ok(()), "at the bound");
            x.t1 += 1;
            assert_eq!(bounded(&x, &v), Err(Refusal::TooFar(d.c1())));
            x.t1 = u64::from(u32::MAX);
            assert_eq!(bounded(&x, &v), Err(Refusal::TooFar(d.c1())), "2106");
            let mut x = t.clone();
            x.t2 += TERMS_SLACK + 1;
            assert_eq!(bounded(&x, &v), Err(Refusal::TooFar(d.c2())));
            let mut x = t.clone();
            x.confirmations_c2 += 1;
            assert_eq!(bounded(&x, &v), Err(Refusal::Confirmations(d.c2())));
            let mut x = t.clone();
            x.confirmations_c1 = 0;
            assert_eq!(bounded(&x, &v), Err(Refusal::Confirmations(d.c1())));
            let mut x = t.clone();
            x.lock_by = x.fund_by + LOCK_BY_SECS + 1;
            assert_eq!(bounded(&x, &v), Err(Refusal::Deadline));
            let mut x = t.clone();
            x.fund_by = NOW + 600 + CLOCK_SKEW + 1;
            x.lock_by = x.fund_by + 1;
            assert_eq!(bounded(&x, &v), Err(Refusal::Deadline));
        }
    }

    /// One row of the table: a schedule and the chains' K, block times and freshness.
    #[derive(Debug, Clone, Copy)]
    struct Row {
        name: &'static str,
        main: bool,
        s: Schedule,
        c1: ChainId,
        c2: ChainId,
        k: [u64; 2],
        block: [u64; 2],
        fresh: [u64; 2],
    }

    /// Every network pair and direction, Bitcoin and Ethereum pairs.
    fn table() -> Vec<Row> {
        use crate::eth::EvmNetwork;
        use crate::eth::terms::{EvmDirection, evm_confirmations, evm_schedule};
        let block = |c: ChainId, main: bool| match (c, main) {
            (_, true) => main_block_time(c),
            (ChainId::Lataris, false) => 30,
            (ChainId::Bitcoin, false) => 600,
            (ChainId::Ethereum, false) => 12,
        };
        let mut rows = Vec::new();
        let nets = [
            ("main", Network::Main, BtcNetwork::Main),
            ("testnet/signet", Network::Devnet, BtcNetwork::Signet),
            ("testnet/testnet4", Network::Devnet, BtcNetwork::Testnet),
            ("regtest", Network::Regtest, BtcNetwork::Regtest),
        ];
        for (name, lataris, bitcoin) in nets {
            let n = SwapNetworks { lataris, bitcoin };
            let main = n.is_main();
            for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
                let (c1, c2) = (d.c1(), d.c2());
                rows.push(Row {
                    name,
                    main,
                    s: schedule(n, d),
                    c1,
                    c2,
                    k: [confirmations(c1, n).into(), confirmations(c2, n).into()],
                    block: [block(c1, main), block(c2, main)],
                    fresh: [freshness(c1, n), freshness(c2, n)],
                });
            }
        }
        for eth in [EvmNetwork::Mainnet, EvmNetwork::Sepolia, EvmNetwork::Anvil] {
            let lataris = eth.lataris();
            let main = lataris == Network::Main;
            let n = SwapNetworks {
                lataris,
                bitcoin: BtcNetwork::Regtest,
            };
            let fresh = |c: ChainId| match c {
                ChainId::Ethereum => crate::eth::FRESHNESS,
                _ => freshness(c, n),
            };
            for d in [EvmDirection::SellLtr, EvmDirection::BuyLtr] {
                let (c1, c2) = (d.c1(), d.c2());
                let k =
                    |c: ChainId| u64::from(evm_confirmations(c, lataris, eth.chain_id()).unwrap());
                rows.push(Row {
                    name: "ethereum",
                    main,
                    s: evm_schedule(lataris, d),
                    c1,
                    c2,
                    k: [k(c1), k(c2)],
                    block: [block(c1, main), block(c2, main)],
                    fresh: [fresh(c1), fresh(c2)],
                });
            }
        }
        rows
    }

    /// Both chains seen at wall time `t`: chain time (MTP, or Ethereum's latest timestamp) is
    /// `t − lag`, `ahead` more on the greater side; the tips are a minute old.
    fn seen(r: &Row, t: u64, lag: [u64; 2], ahead: u64) -> Views {
        let v = |chain: ChainId, lag: u64| TipView {
            chain,
            height_min: 1_000,
            height_max: 1_000,
            mtp_min: t - lag,
            mtp_max: t - lag + ahead,
            time_oldest: t - 60,
            time_newest: t - 60,
            sources: 2,
        };
        Views {
            now: t,
            c1: v(r.c1, lag[0]),
            c2: v(r.c2, lag[1]),
            fresh_c1: r.fresh[0],
            fresh_c2: r.fresh[1],
        }
    }

    #[test]
    fn the_test_networks_keep_their_timings() {
        for r in table().into_iter().filter(|r| !r.main) {
            assert_eq!((r.s.fund_by, r.s.lock_by()), (600, 1_800), "{}", r.name);
            assert_eq!(r.s.i1_slack(), I1_SLACK);
            let base = [
                Timeouts::LTR_TO_BTC,
                Timeouts::BTC_TO_LTR,
                crate::eth::terms::TIMEOUTS_EVM,
            ];
            assert!(
                base.contains(&r.s.timeouts),
                "{}: {:?}",
                r.name,
                r.s.timeouts
            );
        }
    }

    #[test]
    fn main_waits_four_times_k_blocks_and_shifts_d1_d2_by_it() {
        use crate::eth::terms::{EvmDirection, evm_schedule};
        let rows: Vec<Row> = table().into_iter().filter(|r| r.main).collect();
        assert_eq!(rows.len(), 4);
        for r in rows {
            assert_eq!(
                r.s.lock_wait,
                LOCK_WAIT_MULTIPLE * r.k[0] * r.block[0],
                "{r:?}"
            );
            let shift = r.s.lock_by() - BASE_LOCK_BY;
            let base = [
                Timeouts::LTR_TO_BTC,
                Timeouts::BTC_TO_LTR,
                crate::eth::terms::TIMEOUTS_EVM,
            ]
            .into_iter()
            .find(|b| b.m == r.s.timeouts.m && b.r == r.s.timeouts.r)
            .unwrap();
            let bitcoin = r.c1 == ChainId::Bitcoin || r.c2 == ChainId::Bitcoin;
            let extra = if bitcoin { BTC_MTP_ALLOWANCE } else { 0 };
            assert_eq!(r.s.timeouts.d1, base.d1 + shift + extra);
            assert_eq!(r.s.timeouts.d2, base.d2 + shift);
        }
        // The table as the documents give it (seconds).
        let main = SwapNetworks {
            lataris: Network::Main,
            bitcoin: BtcNetwork::Main,
        };
        let s = schedule(main, Direction::SellLtrForBtc);
        assert_eq!(
            (s.fund_by, s.lock_by(), s.timeouts.d1, s.timeouts.d2),
            (600, 15_000, 61_800, 34_800)
        );
        let s = schedule(main, Direction::SellBtcForLtr);
        assert_eq!(
            (s.fund_by, s.lock_by(), s.timeouts.d1, s.timeouts.d2),
            (7_200, 21_600, 68_400, 34_200)
        );
        let s = evm_schedule(Network::Main, EvmDirection::SellLtr);
        assert_eq!(
            (s.fund_by, s.lock_by(), s.timeouts.d1, s.timeouts.d2),
            (600, 15_000, 38_400, 24_000)
        );
        let s = evm_schedule(Network::Main, EvmDirection::BuyLtr);
        assert_eq!(
            (s.fund_by, s.lock_by(), s.timeouts.d1, s.timeouts.d2),
            (600, 3_672, 27_072, 12_672)
        );
    }

    #[test]
    fn mixed_versions_refuse_at_acceptance_on_main() {
        for r in table().into_iter().filter(|r| r.main) {
            let base = Schedule::base(
                [
                    Timeouts::LTR_TO_BTC,
                    Timeouts::BTC_TO_LTR,
                    crate::eth::terms::TIMEOUTS_EVM,
                ]
                .into_iter()
                .find(|b| b.m == r.s.timeouts.m && b.r == r.s.timeouts.r)
                .unwrap(),
            );
            let v = seen(&r, NOW, [0, 0], 0);
            // An older maker's terms (30 minutes to lock): this taker refuses them.
            let old = (
                (NOW + base.timeouts.d1, NOW + base.timeouts.d2),
                (NOW + base.fund_by, NOW + base.lock_by()),
            );
            assert_eq!(
                bounded_times(old.0, old.1, &r.s, &v, |_| false),
                Err(Refusal::LockWindow),
                "{r:?}"
            );
            // This maker's terms: an older taker (the base bounds) refuses them.
            let (f, l) = crate::engine::deadlines_within(NOW, &r.s, u64::MAX, u64::MAX).unwrap();
            let new = ((NOW + r.s.timeouts.d1, NOW + r.s.timeouts.d2), (f, l));
            assert!(
                bounded_times(new.0, new.1, &base, &v, |_| false).is_err(),
                "{r:?}"
            );
            assert_eq!(bounded_times(new.0, new.1, &r.s, &v, |_| false), Ok(()));
        }
    }

    proptest! {
        /// For every row: terms a maker signs at acceptance pass the taker's bounds; a funding at
        /// any time to `fund_by` passes I1; a lock at any time to `lock_by` passes I2; a reveal once
        /// that lock has had K blocks' expected time passes I3; and the refunds open in the
        /// design's order, M apart, with R left after the last reveal. Chain time runs behind the
        /// wall clock by its lag, and the greater source up to 5 minutes ahead of it.
        #[test]
        fn the_table_agrees_with_bounded_i1_i2_i3(
            row in 0usize..14,
            now in 1_800_000_000u64..1_900_000_000,
            lag1 in 0u64..7_200,
            lag2 in 0u64..7_200,
            ahead in 0u64..=300,
            fund_at in 0u64..=1_000,
            lock_at in 0u64..=1_000,
            read_after in 0u64..=60,
        ) {
            let rows = table();
            prop_assert_eq!(rows.len(), 14);
            let r = rows[row];
            let lag = [lag1, lag2];
            let (t1, t2) = (now - lag1 + r.s.timeouts.d1, now - lag2 + r.s.timeouts.d2);
            let (fund_by, lock_by) =
                crate::engine::deadlines_within(now, &r.s, u64::MAX, u64::MAX).unwrap();
            prop_assert_eq!(lock_by - fund_by, r.s.lock_wait);
            let w = Window::with(t1, t2, fund_by, lock_by, &r.s);
            // The taker reads the terms a moment after the maker signed them.
            let at = now + read_after;
            prop_assert_eq!(
                bounded_times((t1, t2), (fund_by, lock_by), &r.s, &seen(&r, at, lag, ahead), |_| false),
                Ok(())
            );
            let tf = now + (fund_by - now) * fund_at / 1_000;
            prop_assert_eq!(i1(&w, &seen(&r, tf, lag, ahead)), Ok(()), "I1 at {}", tf - now);
            let tl = now + (lock_by - now) * lock_at / 1_000;
            prop_assert_eq!(i2(&w, &seen(&r, tl, lag, ahead)), Ok(()), "I2 at {}", tl - now);
            let k2_time = r.k[1] * r.block[1];
            let tr = lock_by + k2_time;
            let c2 = seen(&r, tr, lag, ahead).c2;
            prop_assert_eq!(i3(&w, &c2, tr, r.fresh[1]), Ok(()), "I3 at {}", tr - now);
            // Refunds, in wall time: C2's opens at now + D2, C1's at now + D1.
            let (open2, open1) = (now + r.s.timeouts.d2, now + r.s.timeouts.d1);
            prop_assert!(open1 >= open2 + r.s.timeouts.m, "M between the refunds");
            prop_assert!(open2 - r.s.timeouts.r >= lock_by + k2_time, "R after the last reveal");
            prop_assert!(open1 - (open2 - r.s.timeouts.r) >= r.s.timeouts.m + r.s.timeouts.r);
            // The design's room for the maker's lock to reach K: at least 1.5 times its mean.
            let room = r.s.timeouts.d2 - r.s.timeouts.r - (lock_by - now);
            prop_assert!(2 * room >= 3 * k2_time, "{}: {} s for {} s", r.name, room, k2_time);
        }
    }

    /// Block times of a chain with exponential gaps of mean `mean` from `start` to `end`
    /// (xorshift64*, seed `seed`: the same chain every run).
    #[allow(
        clippy::float_arithmetic,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn poisson_chain(seed: u64, mean: u64, start: u64, end: u64) -> Vec<u64> {
        let mut x = seed | 1;
        let mut t = start;
        let mut out = Vec::new();
        while t < end {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            let u = (x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64;
            t += (-(1.0 - u).ln() * mean as f64).round() as u64;
            out.push(t);
        }
        out
    }

    /// The median time past at wall time `t`: the median of the last 11 blocks found by then.
    fn mtp_at(blocks: &[u64], t: u64) -> u64 {
        let n = blocks.partition_point(|b| *b <= t);
        crate::chain::median_time_past(&blocks[n.saturating_sub(11)..n]).unwrap()
    }

    /// Main's Bitcoin pairs on simulated chains, the lag of the median time past drawn at the
    /// acceptance and again at each later check: the taker funds at the end of its time to fund,
    /// the maker locks at the end of its time to lock, the taker reveals K blocks' expected time
    /// later. Fewer than 1 % of honest swaps may be refused at any of I1, I2, I3.
    #[test]
    fn honest_main_swaps_pass_i1_i2_i3_whatever_the_bitcoin_lag() {
        let main = SwapNetworks {
            lataris: Network::Main,
            bitcoin: BtcNetwork::Main,
        };
        let start = NOW - 86_400;
        let end = NOW + 30 * 86_400;
        let btc = poisson_chain(0x5eed_b7c0, 600, start, end);
        let ltr = poisson_chain(0x5eed_1a7a, 60, start, end);
        for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
            let s = schedule(main, d);
            let blocks = |c: ChainId| if c == ChainId::Bitcoin { &btc } else { &ltr };
            let (c1, c2) = (d.c1(), d.c2());
            let seen = |t: u64| {
                let v = |c: ChainId| {
                    let m = mtp_at(blocks(c), t);
                    TipView {
                        chain: c,
                        height_min: 1,
                        height_max: 1,
                        mtp_min: m,
                        mtp_max: m,
                        time_oldest: t - 60,
                        time_newest: t - 60,
                        sources: 2,
                    }
                };
                Views {
                    now: t,
                    c1: v(c1),
                    c2: v(c2),
                    fresh_c1: freshness(c1, main),
                    fresh_c2: freshness(c2, main),
                }
            };
            let k2_time = u64::from(confirmations(c2, main)) * main_block_time(c2);
            let (mut f1, mut f2, mut f3) = (0, 0, 0);
            let trials = 2_000u64;
            for i in 0..trials {
                let now = NOW + i * 1_117;
                let (fund_by, lock_by) =
                    crate::engine::deadlines_within(now, &s, u64::MAX, u64::MAX).unwrap();
                let t1 = mtp_at(blocks(c1), now) + s.timeouts.d1;
                let t2 = mtp_at(blocks(c2), now) + s.timeouts.d2;
                let w = Window::with(t1, t2, fund_by, lock_by, &s);
                f1 += u32::from(i1(&w, &seen(fund_by)).is_err());
                f2 += u32::from(i2(&w, &seen(lock_by)).is_err());
                let tr = lock_by + k2_time;
                f3 += u32::from(i3(&w, &seen(tr).c2, tr, freshness(c2, main)).is_err());
            }
            eprintln!("{d:?}: refused at I1 {f1}, I2 {f2}, I3 {f3} of {trials}");
            let most = 20; // 1 % of the trials
            assert!(
                f1 <= most && f2 <= most && f3 <= most,
                "{d:?}: refused at I1 {f1}, I2 {f2}, I3 {f3} of {trials}"
            );
        }
    }

    proptest! {
        #[test]
        fn i3_never_passes_inside_r(
            t2 in 1_000_000u64..2_000_000_000,
            a in 0u64..2_000_000_000,
            b in 0u64..2_000_000_000,
            now in 0u64..2_100_000_000,
            age in 0u64..20_000,
            r in 0u64..20_000,
        ) {
            let (mtp_min, mtp_max) = if a <= b { (a, b) } else { (b, a) };
            let mut w = window(Direction::SellBtcForLtr).0;
            w.t2 = t2;
            w.timeouts.r = r;
            let c2 = view(ChainId::Lataris, mtp_min, mtp_max, now.saturating_sub(age));
            if i3(&w, &c2, now, 600).is_ok() {
                prop_assert!(t2 >= mtp_max && t2 - mtp_max >= r);
                prop_assert!(now.saturating_sub(c2.time_oldest) <= 600);
            }
        }
    }

    /// No Bitcoin lock is looked for later than it can have been paid ([`Terms::bitcoin_since`]).
    #[test]
    fn a_bitcoin_lock_is_looked_for_from_before_the_swap_on() {
        for (lataris, bitcoin) in [
            (Network::Main, BtcNetwork::Main),
            (Network::Devnet, BtcNetwork::Signet),
            (Network::Regtest, BtcNetwork::Regtest),
        ] {
            let networks = SwapNetworks { lataris, bitcoin };
            for direction in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
                let t = schedule(networks, direction).timeouts;
                let d = if direction.c1() == ChainId::Bitcoin {
                    t.d1
                } else {
                    t.d2
                };
                assert!(d + TERMS_SLACK < crate::terms::BITCOIN_LEG / 2);
            }
        }
    }
}
