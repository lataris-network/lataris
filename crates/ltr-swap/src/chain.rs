//! Chain tips and their agreement across sources (design §6, "Quorum").
//!
//! A decisive time (a refund opening, a window closing) is read from every source; tips may
//! differ by at most 2 blocks and 30 minutes, else "sources disagree". A time-left check uses the
//! greater median time past (the worst case); "is the refund open" uses the lesser one.

use crate::error::{Result, SwapError};

/// The chains a swap can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChainId {
    /// Lataris.
    Lataris,
    /// Bitcoin.
    Bitcoin,
    /// Ethereum (ETH and dollar tokens through the `SwapLock` contract, [`crate::eth`]).
    Ethereum,
}

/// One source's view of a chain's tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChainTip {
    /// Height of the tip.
    pub height: u64,
    /// Hash of the tip (internal byte order).
    pub hash: [u8; 32],
    /// The tip's own timestamp (Unix seconds).
    pub time: u64,
    /// The median time past of the tip (median of the last 11 timestamps).
    pub mtp: u64,
}

/// Most blocks two sources' tips may differ by.
pub const MAX_HEIGHT_SPREAD: u64 = 2;
/// Most seconds two sources' tip times may differ by.
pub const MAX_TIME_SPREAD: u64 = 1_800;

/// The agreed view of a chain's tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TipView {
    /// The chain.
    pub chain: ChainId,
    /// The lowest tip height.
    pub height_min: u64,
    /// The highest tip height.
    pub height_max: u64,
    /// The lesser median time past (for "is the refund open").
    pub mtp_min: u64,
    /// The greater median time past (for "how much time is left").
    pub mtp_max: u64,
    /// The oldest tip time (for freshness: a lagging source makes the view stale).
    pub time_oldest: u64,
    /// The newest tip time (for the device-clock warning).
    pub time_newest: u64,
    /// How many sources agreed.
    pub sources: usize,
}

/// Whether a node's `getblockchaininfo` says that it has every block it knows of and is past its first
/// download; `None` if it does not say.
pub(crate) fn info_at_tip(info: &serde_json::Value) -> Option<bool> {
    let number = |k: &str| info.get(k).and_then(serde_json::Value::as_u64);
    let loading = info.get("initialblockdownload")?.as_bool()?;
    Some(!loading && number("blocks")? >= number("headers")?)
}

/// The agreed view of `tips` from independent sources; at least `min_sources` must answer and
/// agree within [`MAX_HEIGHT_SPREAD`] and [`MAX_TIME_SPREAD`].
pub fn agree_tips(chain: ChainId, tips: &[ChainTip], min_sources: usize) -> Result<TipView> {
    if tips.is_empty() || tips.len() < min_sources {
        return Err(SwapError::Disagree(format!(
            "{chain:?}: {} of {min_sources} sources answered",
            tips.len()
        )));
    }
    let min = |f: fn(&ChainTip) -> u64| tips.iter().map(f).min().unwrap_or(0);
    let max = |f: fn(&ChainTip) -> u64| tips.iter().map(f).max().unwrap_or(0);
    let view = TipView {
        chain,
        height_min: min(|t| t.height),
        height_max: max(|t| t.height),
        mtp_min: min(|t| t.mtp),
        mtp_max: max(|t| t.mtp),
        time_oldest: min(|t| t.time),
        time_newest: max(|t| t.time),
        sources: tips.len(),
    };
    if view.height_max - view.height_min > MAX_HEIGHT_SPREAD
        || view.time_newest - view.time_oldest > MAX_TIME_SPREAD
    {
        return Err(SwapError::Disagree(format!(
            "{chain:?} tips differ: heights {}..{}, times {}..{}",
            view.height_min, view.height_max, view.time_oldest, view.time_newest
        )));
    }
    Ok(view)
}

/// The median time past of up to 11 timestamps (the last 11 blocks' times, any order).
pub fn median_time_past(times: &[u64]) -> Option<u64> {
    if times.is_empty() || times.len() > 11 {
        return None;
    }
    let mut t = times.to_vec();
    t.sort_unstable();
    t.get(t.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn tip(height: u64, time: u64, mtp: u64) -> ChainTip {
        ChainTip {
            height,
            hash: [u8::try_from(height % 256).unwrap(); 32],
            time,
            mtp,
        }
    }

    #[test]
    fn tips_within_two_blocks_agree() {
        let v = agree_tips(
            ChainId::Bitcoin,
            &[tip(100, 10_000, 9_000), tip(102, 10_900, 9_300)],
            2,
        )
        .unwrap();
        assert_eq!((v.height_min, v.height_max), (100, 102));
        assert_eq!((v.mtp_min, v.mtp_max), (9_000, 9_300));
        assert_eq!(v.time_oldest, 10_000);
        assert_eq!(v.time_newest, 10_900);
        assert_eq!(v.sources, 2);
    }

    #[test]
    fn tips_three_apart_disagree() {
        assert!(matches!(
            agree_tips(ChainId::Bitcoin, &[tip(100, 1, 1), tip(103, 1, 1)], 2),
            Err(SwapError::Disagree(_))
        ));
        assert!(agree_tips(ChainId::Bitcoin, &[tip(100, 0, 1), tip(100, 1_801, 1)], 2).is_err());
    }

    #[test]
    fn too_few_sources_disagree() {
        assert!(agree_tips(ChainId::Bitcoin, &[tip(100, 1, 1)], 2).is_err());
        assert!(agree_tips(ChainId::Bitcoin, &[tip(100, 1, 1)], 1).is_ok());
        assert!(
            agree_tips(ChainId::Bitcoin, &[], 0).is_err(),
            "no source is never a view"
        );
    }

    #[test]
    fn mtp_is_the_median() {
        assert_eq!(median_time_past(&[5, 1, 3]), Some(3));
        assert_eq!(
            median_time_past(&[1, 2, 3, 4]),
            Some(3),
            "upper middle, as Bitcoin Core"
        );
        assert_eq!(median_time_past(&[]), None);
        assert_eq!(median_time_past(&[1; 12]), None, "at most 11");
    }
}
