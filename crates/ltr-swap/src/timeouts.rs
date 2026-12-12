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

/// I1's slack on each chain's time left (15 minutes).
pub const I1_SLACK: u64 = 900;
/// I2's slack on the gap and the extra on R (30 minutes).
pub const I2_SLACK: u64 = 1_800;
/// A device clock this far behind the newest tip time warns (10 minutes).
pub const CLOCK_SKEW: u64 = 600;
/// The most a signed refund time may lie past `MTP_c + D_c` as the taker sees chain c at
/// acceptance (1 hour): sources may differ by 30 minutes, the maker read the tips a moment
/// earlier, and the margins carry 1 hour of [BLK-8] drift.
pub const TERMS_SLACK: u64 = HOUR;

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
            // ADR 0014's rent cost (LIP only: main is refused until the legal opinion).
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
}

impl Window {
    /// The window of `terms`.
    pub const fn of(terms: &Terms) -> Self {
        Self {
            t1: terms.t1,
            t2: terms.t2,
            fund_by: terms.fund_by,
            lock_by: terms.lock_by,
            timeouts: Timeouts::for_direction(terms.direction),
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
/// `v.c2`) and its clock (`v.now`): on each chain `T_c − MTP_c,max ≤ D_c + 1 h`; each lock's
/// confirmations exactly the network's K; `fund_by` at most 10 minutes and `lock_by` at most
/// 30 minutes ahead (plus the clock tolerance), and `lock_by − fund_by` at most 30 minutes.
/// Without them a maker could sign a refund time decades away and never lock, freezing the
/// taker's coins or holding them for ransom against the abort signature.
pub fn bounded(terms: &Terms, v: &Views) -> Result<(), Refusal> {
    use crate::engine::{FUND_BY_SECS, LOCK_BY_SECS};
    let w = Window::of(terms);
    let too_far = |t: u64, mtp: u64, d: u64| t.saturating_sub(mtp) > d.saturating_add(TERMS_SLACK);
    if too_far(w.t1, v.c1.mtp_max, w.timeouts.d1) {
        return Err(Refusal::TooFar(v.c1.chain));
    }
    if too_far(w.t2, v.c2.mtp_max, w.timeouts.d2) {
        return Err(Refusal::TooFar(v.c2.chain));
    }
    let (c1, c2) = (terms.direction.c1(), terms.direction.c2());
    if terms.confirmations_c1 != confirmations(c1, terms.networks) {
        return Err(Refusal::Confirmations(c1));
    }
    if terms.confirmations_c2 != confirmations(c2, terms.networks) {
        return Err(Refusal::Confirmations(c2));
    }
    let fund_max = v
        .now
        .saturating_add(FUND_BY_SECS)
        .saturating_add(CLOCK_SKEW);
    let lock_max = v
        .now
        .saturating_add(LOCK_BY_SECS)
        .saturating_add(CLOCK_SKEW);
    if w.fund_by > fund_max
        || w.lock_by > lock_max
        || w.lock_by.saturating_sub(w.fund_by) > LOCK_BY_SECS
    {
        return Err(Refusal::Deadline);
    }
    Ok(())
}

/// I1, at the taker's funding: both tips fresh, `fund_by` not passed, and on each chain
/// `T_c − MTP_c,max ≥ D_c − 15 min`.
pub fn i1(w: &Window, v: &Views) -> Result<(), Refusal> {
    fresh_both(v)?;
    if v.now > w.fund_by {
        return Err(Refusal::FundByPassed);
    }
    let need1 = w.timeouts.d1.saturating_sub(I1_SLACK);
    let need2 = w.timeouts.d2.saturating_sub(I1_SLACK);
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
}
