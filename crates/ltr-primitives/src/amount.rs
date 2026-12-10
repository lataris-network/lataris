//! Amounts in base units (1 coin = 10^8 units), with checked arithmetic only.

use std::fmt;

/// Base units per coin.
pub const COIN: u64 = 100_000_000;
/// Total supply cap in base units ([TX-4]).
pub const MAX_MONEY: u64 = 21_000_000 * COIN;

/// A non-negative amount of base units. Arithmetic is checked: there is no `Add` impl, so an
/// overflow can't happen silently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Amount(u64);

impl Amount {
    /// Zero.
    pub const ZERO: Self = Self(0);
    /// One coin.
    pub const ONE_COIN: Self = Self(COIN);
    /// The supply cap.
    pub const MAX_MONEY: Self = Self(MAX_MONEY);

    /// An amount of base units.
    pub const fn from_units(units: u64) -> Self {
        Self(units)
    }

    /// Whole coins, `None` on overflow.
    pub const fn from_coins(coins: u64) -> Option<Self> {
        match coins.checked_mul(COIN) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Base units.
    pub const fn units(self) -> u64 {
        self.0
    }

    /// True when ≤ [`MAX_MONEY`].
    pub const fn is_valid_money(self) -> bool {
        self.0 <= MAX_MONEY
    }

    /// `self + rhs`, `None` on overflow.
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// `self - rhs`, `None` if negative.
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Sum of amounts, `None` on overflow or if the total exceeds [`MAX_MONEY`].
    pub fn checked_sum<I: IntoIterator<Item = Self>>(iter: I) -> Option<Self> {
        let mut total = Self::ZERO;
        for a in iter {
            total = total.checked_add(a)?;
            if !total.is_valid_money() {
                return None;
            }
        }
        Some(total)
    }
}

impl fmt::Display for Amount {
    /// `12.34500000` (always 8 decimals).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:08}", self.0 / COIN, self.0 % COIN)
    }
}

/// Error parsing a decimal coin amount.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid amount: use a decimal number of coins with at most 8 decimals, ≤ 21,000,000")]
pub struct ParseAmountError;

impl std::str::FromStr for Amount {
    type Err = ParseAmountError;

    /// Parse `"1"`, `"0.5"`, `"12.34500000"`. No signs, exponents or more than 8 decimals.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
        let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty() || !digits(whole) || !digits(frac) || frac.len() > 8 || whole.len() > 9
        {
            return Err(ParseAmountError);
        }
        if s.contains('.') && frac.is_empty() {
            return Err(ParseAmountError);
        }
        let whole: u64 = whole.parse().map_err(|_| ParseAmountError)?;
        let frac_units: u64 = if frac.is_empty() {
            0
        } else {
            format!("{frac:0<8}")
                .parse()
                .map_err(|_| ParseAmountError)?
        };
        let units = whole
            .checked_mul(COIN)
            .and_then(|w| w.checked_add(frac_units))
            .ok_or(ParseAmountError)?;
        let amount = Self(units);
        if amount.is_valid_money() {
            Ok(amount)
        } else {
            Err(ParseAmountError)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_parse() {
        let a = Amount::from_units(1_234_500_000);
        assert_eq!(a.to_string(), "12.34500000");
        assert_eq!("12.345".parse(), Ok(a));
        assert_eq!("0.00000001".parse(), Ok(Amount::from_units(1)));
        assert_eq!("21000000".parse(), Ok(Amount::MAX_MONEY));
        for bad in [
            "",
            ".5",
            "5.",
            "-1",
            "1e3",
            "0.000000001",
            "21000000.00000001",
            "1,5",
            " 1",
        ] {
            assert!(bad.parse::<Amount>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn checked_arithmetic() {
        assert_eq!(
            Amount::from_units(u64::MAX).checked_add(Amount::from_units(1)),
            None
        );
        assert_eq!(Amount::ZERO.checked_sub(Amount::from_units(1)), None);
        assert_eq!(
            Amount::checked_sum([Amount::MAX_MONEY, Amount::from_units(1)]),
            None
        );
        assert_eq!(
            Amount::checked_sum([Amount::ONE_COIN; 3]),
            Amount::from_coins(3)
        );
    }
}
