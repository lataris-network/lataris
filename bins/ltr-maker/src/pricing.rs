//! What the maker gives for what the taker locks: a rate in satoshis per LTR, less a spread.

use std::path::PathBuf;

use ltr_primitives::COIN;
use ltr_swap::terms::Direction;
use ltr_swap::{Result, SwapError};

use crate::config::PairConfig;

/// Where the rate comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RateSource {
    /// A fixed rate (the demo maker).
    Fixed(u64),
    /// A file holding the rate, read at every quote (an operator's own price feed).
    File(PathBuf),
}

impl RateSource {
    /// `fixed:<sats per LTR>` or `file:<path>`.
    pub fn parse(s: &str) -> Result<Self> {
        if let Some(n) = s.strip_prefix("fixed:") {
            let n: u64 = n
                .parse()
                .map_err(|_| SwapError::Config(format!("rate_source {s}")))?;
            if n == 0 {
                return Err(SwapError::Config("a rate of 0".into()));
            }
            return Ok(Self::Fixed(n));
        }
        if let Some(p) = s.strip_prefix("file:") {
            return Ok(Self::File(PathBuf::from(p)));
        }
        Err(SwapError::Config(format!(
            "rate_source {s}: fixed:<sats per LTR> or file:<path>"
        )))
    }

    /// The rate now.
    pub fn rate(&self) -> Result<u64> {
        match self {
            Self::Fixed(n) => Ok(*n),
            Self::File(p) => {
                let s = std::fs::read_to_string(p)
                    .map_err(|e| SwapError::Config(format!("{}: {e}", p.display())))?;
                match s.trim().parse::<u64>() {
                    Ok(n) if n > 0 => Ok(n),
                    _ => Err(SwapError::Config(format!("{}: not a rate", p.display()))),
                }
            }
        }
    }
}

/// The spread for `amount_c1` under `pair`'s tiers.
pub fn spread_bps(pair: &PairConfig, amount_c1: u64) -> u32 {
    pair.tiers
        .iter()
        .filter(|t| amount_c1 <= t.up_to)
        .min_by_key(|t| t.up_to)
        .map_or(pair.spread_bps, |t| t.spread_bps)
}

/// What the maker locks for `amount_c1` from the taker, at `rate` satoshis per LTR less
/// `spread_bps`; `None` when it rounds to nothing.
pub fn amount_c2(direction: Direction, amount_c1: u64, rate: u64, spread_bps: u32) -> Option<u64> {
    let keep = u128::from(10_000u32.checked_sub(spread_bps)?);
    let a = u128::from(amount_c1);
    let gross = match direction {
        // LTR units → satoshis.
        Direction::SellLtrForBtc => a.checked_mul(u128::from(rate))? / u128::from(COIN),
        // Satoshis → LTR units.
        Direction::SellBtcForLtr => a.checked_mul(u128::from(COIN))? / u128::from(rate),
    };
    let net = gross.checked_mul(keep)? / 10_000;
    u64::try_from(net).ok().filter(|v| *v > 0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::config::Tier;

    #[test]
    fn rates_and_spreads() {
        // 1,000 sats per LTR, 1 %: 10 LTR → 9,900 sats; 10,000 sats → 9.9 LTR.
        assert_eq!(
            amount_c2(Direction::SellLtrForBtc, 10 * COIN, 1_000, 100),
            Some(9_900)
        );
        assert_eq!(
            amount_c2(Direction::SellBtcForLtr, 10_000, 1_000, 100),
            Some(990_000_000)
        );
        assert_eq!(
            amount_c2(Direction::SellLtrForBtc, 1, 1_000, 100),
            None,
            "rounds to nothing"
        );
        assert_eq!(amount_c2(Direction::SellLtrForBtc, 1, 1_000, 10_001), None);
        let pair = PairConfig {
            rate_source: "fixed:1".into(),
            spread_bps: 100,
            min: 1,
            max: 100,
            tiers: vec![
                Tier {
                    up_to: 10,
                    spread_bps: 50,
                },
                Tier {
                    up_to: 50,
                    spread_bps: 70,
                },
            ],
        };
        assert_eq!(spread_bps(&pair, 5), 50);
        assert_eq!(spread_bps(&pair, 20), 70);
        assert_eq!(spread_bps(&pair, 60), 100);
    }

    #[test]
    fn sources() {
        assert_eq!(RateSource::parse("fixed:5").unwrap().rate().unwrap(), 5);
        assert!(RateSource::parse("fixed:0").is_err());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rate");
        std::fs::write(&p, "1234\n").unwrap();
        assert_eq!(
            RateSource::parse(&format!("file:{}", p.display()))
                .unwrap()
                .rate()
                .unwrap(),
            1_234
        );
        std::fs::write(&p, "x").unwrap();
        assert!(
            RateSource::parse(&format!("file:{}", p.display()))
                .unwrap()
                .rate()
                .is_err()
        );
    }
}
