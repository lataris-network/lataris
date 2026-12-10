//! The chain work on top of a payment (ADR 0014, review finding R-02): what a rewrite of the
//! payment's block would have to redo, and how long the network takes for that much work at its
//! recent rate. The same definitions as the explorer's `work_behind` (and, for the work itself,
//! the Python SDK's `NodeClient.work_on_top`):
//!
//! - work on top of the block at height `h` = `chainwork(tip) − chainwork(parent of h)`, the
//!   block's own work included (the whole chain's work for the genesis block);
//! - the recent rate = the work of the last [`RATE_WINDOW`] blocks below the tip, divided by the
//!   seconds between the time of the block before them and the tip's time, measured from block 1
//!   at the earliest (the genesis block's time is set before launch, not when it was mined);
//! - seconds of work = `work × rate seconds ÷ rate work`, rounded down.
//!
//! An estimate: the rate is the network's own recent pace, so it does not fall when hash rate
//! leaves and difficulty follows it, and it is only as true as the headers it is computed from.

use ltr_consensus::pow::{U256, U512, widen};

/// Blocks the recent work rate is measured over: the explorer's `HASHRATE_WINDOW`.
pub const RATE_WINDOW: u32 = 120;

/// What the work figures need of one block header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeaderWork {
    /// Its height.
    pub height: u32,
    /// Its time (header field, Unix seconds).
    pub time: u64,
    /// The chain's cumulative work up to and including it.
    pub chainwork: U256,
}

/// The network's recent work rate: `work` hashes in `seconds` over the last `blocks` blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkRate {
    /// Blocks measured.
    pub blocks: u32,
    /// Their work.
    pub work: U256,
    /// From the time of the block before them to the time of the last.
    pub seconds: u64,
}

impl WorkRate {
    /// Hashes per second with three decimals, rounded down (as the explorer shows it).
    pub fn hashes_per_second(&self) -> String {
        decimal3(widen(self.work), U512::from(self.seconds))
    }
}

/// The work on top of a payment's block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkOnTop {
    /// The payment's block height.
    pub height: u32,
    /// The tip's height.
    pub tip_height: u32,
    /// Blocks from the payment's block to the tip, both included (its confirmations).
    pub blocks: u32,
    /// `chainwork(tip) − chainwork(parent of the payment's block)`, in expected hashes.
    pub work: U256,
    /// The network's recent rate, when there is one to measure.
    pub rate: Option<WorkRate>,
    /// `work` as seconds of the network's work at `rate`, rounded down.
    pub seconds: Option<u64>,
}

/// The height the rate for a tip at `tip_height` is measured from: [`RATE_WINDOW`] blocks below
/// it (`window` here), never below block 1. `None` when there is no block to measure (a chain of
/// the genesis block and at most one more).
pub fn rate_base_height(tip_height: u32, window: u32) -> Option<u32> {
    let blocks = window.min(tip_height.saturating_sub(1));
    (blocks > 0).then(|| tip_height.saturating_sub(blocks))
}

/// The rate between `base` and `tip` (`base` from [`rate_base_height`]). `None` when `base` is
/// not below the tip or no time passed between them.
pub fn work_rate(tip: &HeaderWork, base: &HeaderWork) -> Option<WorkRate> {
    let blocks = tip.height.checked_sub(base.height).filter(|b| *b > 0)?;
    let seconds = tip.time.saturating_sub(base.time);
    (seconds > 0).then(|| WorkRate {
        blocks,
        work: tip.chainwork.saturating_sub(base.chainwork),
        seconds,
    })
}

/// `work` as seconds of the network's work at `rate`, rounded down (`u64::MAX` if larger).
pub fn seconds_at_rate(work: U256, rate: &WorkRate) -> u64 {
    let num = widen(work).saturating_mul(U512::from(rate.seconds));
    let seconds = num / widen(rate.work).max(U512::from(1u8));
    u64::try_from(seconds).unwrap_or(u64::MAX)
}

/// The work on top of the block at `height`, whose parent's cumulative work is `parent_work`
/// (zero for the genesis block), with `tip` the active tip and `base` the header at
/// [`rate_base_height`] (`None`: no rate). `None` when the block is above the tip.
pub fn work_on_top(
    height: u32,
    parent_work: U256,
    tip: &HeaderWork,
    base: Option<&HeaderWork>,
) -> Option<WorkOnTop> {
    let blocks = tip.height.checked_sub(height)?.saturating_add(1);
    let work = tip.chainwork.saturating_sub(parent_work);
    let rate = base.and_then(|b| work_rate(tip, b));
    Some(WorkOnTop {
        height,
        tip_height: tip.height,
        blocks,
        work,
        rate,
        seconds: rate.as_ref().map(|r| seconds_at_rate(work, r)),
    })
}

/// A chain-work value as the node writes it (`getblockheader` `chainwork`): 64 hex digits, big
/// endian. `None` for anything else.
pub fn parse_chainwork(text: &str) -> Option<U256> {
    let bytes: [u8; 32] = hex::decode(text).ok()?.try_into().ok()?;
    Some(U256::from_be_bytes(bytes))
}

/// `v` as the node writes chain work: 64 hex digits, big endian.
pub fn chainwork_hex(v: U256) -> String {
    hex::encode(v.to_be_bytes::<32>())
}

fn decimal3(num: U512, den: U512) -> String {
    if den.is_zero() {
        return "0.000".into();
    }
    let thousand = U512::from(1000u16);
    let milli = num.saturating_mul(thousand) / den;
    format!("{}.{:03}", milli / thousand, milli % thousand)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn u(v: u64) -> U256 {
        U256::from(v)
    }

    /// The explorer's test chain (`bins/ltr-explorer/tests/explorer.rs`, the work behind a
    /// confirmation): regtest blocks worth 2 hashes each, 600 s apart from block 1 on.
    fn explorer_header(height: u32, g: u64) -> HeaderWork {
        HeaderWork {
            height,
            time: g + 600 * u64::from(height),
            chainwork: u(2 * (u64::from(height) + 1)),
        }
    }

    fn on_top(height: u32, tip_height: u32, header: impl Fn(u32) -> HeaderWork) -> WorkOnTop {
        let tip = header(tip_height);
        let parent = height
            .checked_sub(1)
            .map_or(U256::ZERO, |p| header(p).chainwork);
        let base = rate_base_height(tip_height, RATE_WINDOW).map(&header);
        work_on_top(height, parent, &tip, base.as_ref()).unwrap()
    }

    #[test]
    fn the_explorers_numbers_on_the_explorers_chain() {
        // The explorer, tip 102: block 100 has 6 hashes on it (blocks 100 to 102), done in
        // 6 × 60,600 / 202 = 1,800 s at the rate of the 101 blocks after block 1.
        let g = 1_700_000_000;
        let w = on_top(100, 102, |h| explorer_header(h, g));
        assert_eq!((w.blocks, w.work, w.seconds), (3, u(6), Some(1_800)));
        let rate = w.rate.unwrap();
        assert_eq!(
            (rate.blocks, rate.work, rate.seconds),
            (101, u(202), 60_600)
        );
        assert_eq!(rate.hashes_per_second(), "0.003");
        // The genesis block: the whole chain's work.
        assert_eq!(on_top(0, 102, |h| explorer_header(h, g)).work, u(206));
        // A payment in the tip block: 2 hashes, 600 s.
        let tip = on_top(102, 102, |h| explorer_header(h, g));
        assert_eq!((tip.blocks, tip.work, tip.seconds), (1, u(2), Some(600)));
        // Above the tip: nothing.
        let t = explorer_header(102, g);
        assert_eq!(work_on_top(103, t.chainwork, &t, None), None);
    }

    #[test]
    fn a_young_chain_is_measured_from_block_1_not_the_genesis_time() {
        // The explorer's young chain: blocks 1 to 3, 10 s apart, long after the genesis time.
        // Block 2 has 4 hashes on it, done at 4 hashes per 20 s: 20 s.
        let header = |h: u32| HeaderWork {
            height: h,
            time: if h == 0 {
                1_000
            } else {
                9_000_000 + 10 * u64::from(h)
            },
            chainwork: u(2 * (u64::from(h) + 1)),
        };
        let w = on_top(2, 3, header);
        assert_eq!((w.work, w.seconds), (u(4), Some(20)));
        assert_eq!(w.rate.unwrap().blocks, 2);
        // Genesis and one block: no rate to measure, the work alone.
        assert_eq!(rate_base_height(1, RATE_WINDOW), None);
        assert_eq!(rate_base_height(0, RATE_WINDOW), None);
        let w = on_top(1, 1, header);
        assert_eq!((w.work, w.rate, w.seconds), (u(2), None, None));
    }

    #[test]
    fn the_sdks_work_on_top_on_the_sdks_chain() {
        // packages/sdk-python/tests/test_chainwork.py: five blocks of 100 hashes each.
        let header = |h: u32| HeaderWork {
            height: h,
            time: 1_000 + 60 * u64::from(h),
            chainwork: u(100 * (u64::from(h) + 1)),
        };
        assert_eq!(on_top(4, 4, header).work, u(100));
        assert_eq!(on_top(2, 4, header).work, u(300));
        assert_eq!(on_top(0, 4, header).work, u(500));
        // The explorer's rate on it (block times, from block 1): 300 hashes in 180 s, so the
        // 300 hashes on block 2 are 180 s. (The SDK's own `work_rate` uses median times from
        // the genesis block: 400 hashes in 180 s, 135 s. The wallet follows the explorer.)
        assert_eq!(on_top(2, 4, header).seconds, Some(180));
    }

    #[test]
    fn no_time_between_the_ends_is_no_rate() {
        let tip = HeaderWork {
            height: 5,
            time: 100,
            chainwork: u(12),
        };
        let base = HeaderWork {
            height: 1,
            time: 100,
            chainwork: u(4),
        };
        assert_eq!(work_rate(&tip, &base), None);
        assert_eq!(work_rate(&tip, &tip), None);
        // A huge figure saturates instead of wrapping.
        let r = WorkRate {
            blocks: 1,
            work: u(1),
            seconds: u64::MAX,
        };
        assert_eq!(seconds_at_rate(u(2), &r), u64::MAX);
    }

    #[test]
    fn chainwork_text_round_trips() {
        let v = u(0x1234_5678);
        let text = chainwork_hex(v);
        assert_eq!(text.len(), 64);
        assert_eq!(parse_chainwork(&text), Some(v));
        assert_eq!(parse_chainwork("12"), None);
        assert_eq!(parse_chainwork("zz"), None);
    }
}
