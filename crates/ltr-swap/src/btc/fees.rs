//! Bitcoin fee rates and the refund fee ladder (design §3.3, "Bitcoin refund fee bumping").

use crate::error::{Result, SwapError};

/// A fee rate in satoshis per 1,000 virtual bytes (integers only: no floating point).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct FeeRate(pub u64);

impl FeeRate {
    /// Bitcoin Core's default minimum relay fee: 1 sat/vB. Rates below it are raised to it.
    pub const MIN_RELAY: Self = Self(1_000);

    /// The fee for `vsize` virtual bytes, rounded up.
    pub fn fee_for(self, vsize: u64) -> Option<u64> {
        Some(vsize.checked_mul(self.0)?.div_ceil(1_000))
    }

    /// `self × num / den`, rounded up (for "1-block target × 1.5": `scaled(3, 2)`).
    pub fn scaled(self, num: u64, den: u64) -> Option<Self> {
        if den == 0 {
            return None;
        }
        Some(Self(self.0.checked_mul(num)?.div_ceil(den)))
    }
}

/// The ladder's multiples of the fee estimate.
pub const LADDER: [u64; 4] = [1, 2, 4, 8];
/// No rung pays more than this share of the swap value, in basis points (20 %).
pub const MAX_FEE_SHARE_BPS: u64 = 2_000;

/// The most fee a refund of `value` may pay.
pub fn fee_cap(value: u64) -> u64 {
    u64::try_from(u128::from(value) * u128::from(MAX_FEE_SHARE_BPS) / 10_000).unwrap_or(u64::MAX)
}

/// The fee of each ladder rung for a transaction of `vsize` refunding `value` at `estimate`:
/// 1×, 2×, 4×, 8×, each capped at [`fee_cap`] and at least the minimum relay fee.
pub fn ladder(estimate: FeeRate, vsize: u64, value: u64) -> Result<Vec<u64>> {
    let min = FeeRate::MIN_RELAY
        .fee_for(vsize)
        .ok_or_else(|| SwapError::overflow("fee"))?;
    let cap = fee_cap(value);
    if min > cap {
        return Err(SwapError::Range(format!(
            "{value} sats is too small to refund"
        )));
    }
    LADDER
        .iter()
        .map(|m| {
            let fee = estimate
                .0
                .checked_mul(*m)
                .map(FeeRate)
                .and_then(|r| r.fee_for(vsize))
                .ok_or_else(|| SwapError::overflow("fee"))?;
            Ok(fee.clamp(min, cap))
        })
        .collect()
}

/// The smallest swap value whose 8× rung at `estimate` stays inside the 20 % cap.
pub fn min_swap_value(estimate: FeeRate, vsize: u64) -> Result<u64> {
    let top = estimate
        .0
        .checked_mul(8)
        .map(FeeRate)
        .and_then(|r| r.fee_for(vsize))
        .ok_or_else(|| SwapError::overflow("fee"))?;
    // value × 2000 / 10000 ≥ top  ⇔  value ≥ ceil(top × 10000 / 2000).
    top.checked_mul(10_000)
        .map(|t| t.div_ceil(MAX_FEE_SHARE_BPS))
        .ok_or_else(|| SwapError::overflow("value"))
}

/// A JSON number as plain decimal digits: `1e-8` → `0.00000001`, `2.5E+3` → `2500` (JSON gives
/// small amounts in scientific notation; no floating point is involved).
pub fn plain_decimal(s: &str) -> Result<String> {
    let bad = || SwapError::Decode(format!("not a number: {s:?}"));
    let Some((mantissa, exp)) = s.split_once(['e', 'E']) else {
        return Ok(s.to_string());
    };
    let exp: i32 = exp.trim_start_matches('+').parse().map_err(|_| bad())?;
    if !(-40..=40).contains(&exp) {
        return Err(bad());
    }
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) || int.is_empty() {
        return Err(bad());
    }
    let digits = format!("{int}{frac}");
    let point = i32::try_from(int.len())
        .map_err(|_| bad())?
        .checked_add(exp)
        .ok_or_else(bad)?;
    let out = if point <= 0 {
        let zeros = usize::try_from(point.unsigned_abs()).map_err(|_| bad())?;
        format!("0.{}{digits}", "0".repeat(zeros))
    } else {
        let p = usize::try_from(point).map_err(|_| bad())?;
        if p >= digits.len() {
            format!("{digits}{}", "0".repeat(p - digits.len()))
        } else {
            format!(
                "{}.{}",
                digits.get(..p).unwrap_or(""),
                digits.get(p..).unwrap_or("")
            )
        }
    };
    Ok(out)
}

/// Parse a non-negative decimal into units of 10^-`decimals`, rounding up beyond them.
fn parse_decimal(s: &str, decimals: u32) -> Result<u64> {
    let plain = plain_decimal(s)?;
    let s = plain.as_str();
    let bad = || SwapError::Decode(format!("not a decimal: {s:?}"));
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if int.is_empty() && frac.is_empty() {
        return Err(bad());
    }
    if !int.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let scale = 10u64.checked_pow(decimals).ok_or_else(bad)?;
    let int_v: u64 = if int.is_empty() {
        0
    } else {
        int.parse().map_err(|_| bad())?
    };
    let d = usize::try_from(decimals).map_err(|_| bad())?;
    let (kept, dropped) = frac.split_at(frac.len().min(d));
    let mut frac_v: u64 = 0;
    for (i, c) in kept.bytes().enumerate() {
        let place = 10u64
            .checked_pow(
                decimals
                    .saturating_sub(u32::try_from(i).map_err(|_| bad())?)
                    .saturating_sub(1),
            )
            .ok_or_else(bad)?;
        frac_v = frac_v
            .checked_add(u64::from(c - b'0').checked_mul(place).ok_or_else(bad)?)
            .ok_or_else(bad)?;
    }
    let round_up = u64::from(dropped.bytes().any(|b| b != b'0'));
    int_v
        .checked_mul(scale)
        .and_then(|v| v.checked_add(frac_v))
        .and_then(|v| v.checked_add(round_up))
        .ok_or_else(bad)
}

/// A rate given in sat/vB as a decimal string (as Esplora's `/fee-estimates` gives it), rounded
/// up to whole sat/kvB.
pub fn parse_sat_per_vb(s: &str) -> Result<FeeRate> {
    parse_decimal(s, 3).map(FeeRate)
}

/// A rate given in BTC/kvB as a decimal string (`estimatesmartfee`'s `feerate`).
pub fn parse_btc_per_kvb(s: &str) -> Result<FeeRate> {
    parse_decimal(s, 8).map(FeeRate)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn fee_for_rounds_up() {
        assert_eq!(FeeRate(1_000).fee_for(141), Some(141));
        assert_eq!(FeeRate(1_500).fee_for(141), Some(212));
        assert_eq!(FeeRate(u64::MAX).fee_for(2), None);
        assert_eq!(FeeRate(10_000).scaled(3, 2), Some(FeeRate(15_000)));
        assert_eq!(FeeRate(1).scaled(3, 2), Some(FeeRate(2)));
        assert_eq!(FeeRate(1).scaled(1, 0), None);
    }

    #[test]
    fn ladder_is_capped_at_20_percent() {
        // 10 sat/vB, 200 vB: 2,000 / 4,000 / 8,000 / 16,000; value 50,000: cap 10,000.
        let l = ladder(FeeRate(10_000), 200, 50_000).unwrap();
        assert_eq!(l, vec![2_000, 4_000, 8_000, 10_000]);
        assert_eq!(fee_cap(50_000), 10_000);
    }

    #[test]
    fn rungs_monotonic_and_at_least_min_relay() {
        let l = ladder(FeeRate(10), 150, 1_000_000).unwrap();
        assert_eq!(l.len(), 4);
        assert!(l.windows(2).all(|w| w[0] <= w[1]));
        assert!(l[0] >= 150, "at least 1 sat/vB");
    }

    #[test]
    fn min_swap_keeps_top_rung_inside_cap() {
        let v = min_swap_value(FeeRate(10_000), 200).unwrap();
        let l = ladder(FeeRate(10_000), 200, v).unwrap();
        assert_eq!(l[3], 16_000, "8× not capped at the minimum size");
        assert!(ladder(FeeRate(10_000), 200, v - 1).unwrap()[3] < 16_000);
    }

    #[test]
    fn parse_rate_without_floats() {
        assert_eq!(parse_sat_per_vb("1.5").unwrap(), FeeRate(1_500));
        assert_eq!(parse_sat_per_vb("87.882").unwrap(), FeeRate(87_882));
        assert_eq!(parse_sat_per_vb("1.0005").unwrap(), FeeRate(1_001));
        assert_eq!(parse_sat_per_vb("3").unwrap(), FeeRate(3_000));
        assert_eq!(parse_btc_per_kvb("0.00012").unwrap(), FeeRate(12_000));
        assert_eq!(parse_btc_per_kvb("0.000010005").unwrap(), FeeRate(1_001));
        assert_eq!(
            parse_btc_per_kvb("1.2e-05").unwrap(),
            FeeRate(1_200),
            "JSON gives small numbers so"
        );
        assert_eq!(parse_sat_per_vb("1e3").unwrap(), FeeRate(1_000_000));
        for bad in ["", "-1", "1e", "abc", "1.2.3", ".", "1e99"] {
            assert!(parse_sat_per_vb(bad).is_err(), "{bad}");
        }
    }
}
