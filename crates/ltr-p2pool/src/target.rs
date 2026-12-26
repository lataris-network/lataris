//! The share target and a share's weight (§5.3).
//!
//! A share carries how many seconds its chain is behind its schedule, and that alone gives its target: [DIFF-1]'s formula
//! (`ltr_consensus::asert::next_target`) with the share chain's half-life, from `genesis_bits` on, and the floor as its
//! limit. The ceiling then makes every block a share.
//!
//! The number goes up by what the clock goes on, which is the latest header time so far and is turned back by no share,
//! and down by `T` with every share ([`Schedule::after`]). A gap counts for half an hour at most: a pool that stopped for a
//! night goes on as it was, and its shares are not so light for hours that they push the work from before the night out of
//! the window. A chain is never further behind than the floor needs, so a pool that was too weak for the floor goes on as
//! it is when it is stronger, and never further ahead than a day, so nobody can make up a chain in which every share has to
//! be a main block for weeks ([`limits`]). A share that is easier than the schedule asks for, since main's target is, does
//! not count as one of those that were due. No height enters any of it.

use std::ops::RangeInclusive;

use ltr_consensus::asert::next_target;
use ltr_consensus::pow::{U256, block_work, compact_from_target, target_from_compact};

use crate::params::ChainParams;

/// Why a share target cannot be computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TargetError {
    /// A compact value that is not a target.
    #[error("not a compact target: {0:#010x}")]
    Bits(u32),
}

/// What a share's target is computed from, and its child's, which every share carries (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    /// How many seconds the chain is behind its schedule before this share; negative when it is ahead.
    pub behind: i32,
    /// The latest header time of all shares before.
    pub latest_time: u64,
}

impl Schedule {
    /// The first share's, with its own header's time: `T` behind, since it is itself the one that is due. Its target is
    /// `genesis_bits` whatever this says, and its child is on time.
    pub fn first(params: &ChainParams, time: u64) -> Self {
        Self {
            behind: seconds(params.spacing.into()),
            latest_time: time,
        }
    }

    /// A child's, if this one is its parent's, and the rest is of the parent: its height and its header's time and main
    /// target.
    ///
    /// - It is further behind by what the clock goes on, and by no more than the longest gap that counts.
    /// - It is less far behind by `T`, for the parent, unless the parent's schedule alone asked for more than main's target
    ///   does (the ceiling). Otherwise shares that name easy main parents would push the schedule on, until every share had
    ///   to be a main block.
    /// - What comes of it is kept within [`limits`].
    pub fn after(
        self,
        params: &ChainParams,
        height: u64,
        time: u64,
        header_bits: u32,
    ) -> Result<Self, TargetError> {
        let latest_time = self.latest_time.max(time);
        let passed = (latest_time - self.latest_time).min(params.gap_limit.into());
        let asked = asert_bits(params, (height > 1).then_some(self.behind))?;
        let counts = apply_ceiling(asked, header_bits)? == asked;
        let done = if counts { params.spacing } else { 0 };
        let behind = i64::from(self.behind)
            .saturating_add_unsigned(passed)
            .saturating_sub(done.into());
        let limits = limits(params);
        Ok(Self {
            behind: seconds(behind).clamp(*limits.start(), *limits.end()),
            latest_time,
        })
    }
}

/// As many seconds as the four bytes can say: the limits are far within them ([`ChainParams::validate`]).
fn seconds(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(if n < 0 { i32::MIN } else { i32::MAX })
}

/// Every `behind` that a share above height 1 may carry.
///
/// - Not further behind than the floor needs ([`most_behind`]). Otherwise a pool that was too weak for a share in `T` seconds
///   at the floor would owe shares when it is stronger, thousands of them at the floor.
/// - Not further ahead than `ahead_limit`. Otherwise a share whose parent is gone could begin a chain that asks for a main
///   block in every share for as long as its maker likes.
pub fn limits(params: &ChainParams) -> RangeInclusive<i32> {
    let behind = i64::try_from(most_behind(params)).unwrap_or(i64::MAX);
    seconds(-i64::from(params.ahead_limit))..=seconds(behind)
}

/// How far behind the schedule a chain can be, in seconds: the least number at which [DIFF-1]'s formula makes the floor
/// of `genesis_bits`. None where they are the same, as on the testnet.
pub fn most_behind(params: &ChainParams) -> u64 {
    let (Ok(genesis), Ok(floor)) = (
        target_from_compact(params.genesis_bits),
        target_from_compact(params.floor_bits),
    ) else {
        return 0;
    };
    if genesis >= floor {
        return 0;
    }
    let half_life = u64::from(params.half_life);
    let reaches = |behind| {
        let spacing = u64::from(params.spacing);
        next_target(genesis, floor, 0, 1, spacing, half_life, 1, behind) >= floor
    };
    // No target is further from another than 256 halvings, and the formula never falls as the time grows.
    let (mut below, mut at) = (0, 256 * half_life);
    while at - below > 1 {
        let middle = below.midpoint(at);
        if reaches(middle) {
            at = middle;
        } else {
            below = middle;
        }
    }
    at
}

/// The target of a share that is `behind` its schedule by so many seconds, after the floor and before the ceiling, compact:
/// [DIFF-1]'s from `genesis_bits` (1 when it rounds to 0, the floor when it exceeds it). `None` is the share at height 1,
/// whose target is `genesis_bits`.
pub fn asert_bits(params: &ChainParams, behind: Option<i32>) -> Result<u32, TargetError> {
    let Some(behind) = behind else {
        return Ok(params.genesis_bits);
    };
    let genesis = target_from_compact(params.genesis_bits)
        .map_err(|_| TargetError::Bits(params.genesis_bits))?;
    let floor =
        target_from_compact(params.floor_bits).map_err(|_| TargetError::Bits(params.floor_bits))?;
    // The formula takes two times and as many blocks as were due between them: here none.
    let (from, to) = if behind < 0 {
        (behind.unsigned_abs(), 0)
    } else {
        (0, behind.unsigned_abs())
    };
    Ok(compact_from_target(next_target(
        genesis,
        floor,
        from.into(),
        1,
        params.spacing.into(),
        params.half_life.into(),
        1,
        to.into(),
    )))
}

/// The ceiling: `header_bits` when ASERT's target is harder than the header's main target, else ASERT's. Applied
/// at every height, the first share's included, so every block is a share.
pub fn apply_ceiling(asert_bits: u32, header_bits: u32) -> Result<u32, TargetError> {
    let asert = target_from_compact(asert_bits).map_err(|_| TargetError::Bits(asert_bits))?;
    let main = target_from_compact(header_bits).map_err(|_| TargetError::Bits(header_bits))?;
    Ok(if asert < main {
        header_bits
    } else {
        asert_bits
    })
}

/// The `share_bits` a share must carry (§5.3), from how far it is behind its schedule (`None` at height 1).
pub fn share_bits(
    params: &ChainParams,
    behind: Option<i32>,
    header_bits: u32,
) -> Result<u32, TargetError> {
    apply_ceiling(asert_bits(params, behind)?, header_bits)
}

/// A share's weight, its work: `floor(2^256 / (target + 1))` ([CHAIN-1]'s formula).
pub fn weight(share_bits: u32) -> Result<U256, TargetError> {
    Ok(block_work(
        target_from_compact(share_bits).map_err(|_| TargetError::Bits(share_bits))?,
    ))
}
