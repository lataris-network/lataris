//! The share target and a share's weight (§5.3).
//!
//! ASERT is [DIFF-1]'s code (`ltr_consensus::asert::next_target`) with the share chain's spacing and half-life,
//! anchored at share height 1, and the floor as its limit. The ceiling then makes every block a share.

use ltr_consensus::asert::next_target;
use ltr_consensus::pow::{U256, block_work, compact_from_target, target_from_compact};

use crate::params::ChainParams;

/// Why a share target cannot be computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TargetError {
    /// A compact value that is not a target.
    #[error("not a compact target: {0:#010x}")]
    Bits(u32),
    /// A share height beyond what ASERT's arithmetic takes (2^32 − 1).
    #[error("share height {0} is beyond ASERT's range")]
    Height(u64),
}

/// What ASERT needs to know about a share's ancestry: the share at height 1 (the anchor) and the parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ancestry {
    /// The anchor's (the height-1 share's) header time.
    pub anchor_time: u64,
    /// The parent's height, at least 1.
    pub parent_height: u64,
    /// The parent's header time.
    pub parent_time: u64,
}

/// The target ASERT gives, after the floor and before the ceiling, compact: `genesis_bits` for the share at height 1
/// (`ancestry` is `None`), else [DIFF-1]'s target from the anchor and the parent (1 when it rounds to 0, the floor
/// when it exceeds it).
pub fn asert_bits(params: &ChainParams, ancestry: Option<Ancestry>) -> Result<u32, TargetError> {
    let Some(a) = ancestry else {
        return Ok(params.genesis_bits);
    };
    let anchor = target_from_compact(params.genesis_bits)
        .map_err(|_| TargetError::Bits(params.genesis_bits))?;
    let floor =
        target_from_compact(params.floor_bits).map_err(|_| TargetError::Bits(params.floor_bits))?;
    let parent_height =
        u32::try_from(a.parent_height).map_err(|_| TargetError::Height(a.parent_height))?;
    Ok(compact_from_target(next_target(
        anchor,
        floor,
        a.anchor_time,
        1,
        u64::from(params.spacing),
        u64::from(params.half_life),
        parent_height,
        a.parent_time,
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

/// The `share_bits` a share must carry (§5.3).
pub fn share_bits(
    params: &ChainParams,
    ancestry: Option<Ancestry>,
    header_bits: u32,
) -> Result<u32, TargetError> {
    apply_ceiling(asert_bits(params, ancestry)?, header_bits)
}

/// A share's weight, its work: `floor(2^256 / (target + 1))` ([CHAIN-1]'s formula).
pub fn weight(share_bits: u32) -> Result<U256, TargetError> {
    Ok(block_work(
        target_from_compact(share_bits).map_err(|_| TargetError::Bits(share_bits))?,
    ))
}
