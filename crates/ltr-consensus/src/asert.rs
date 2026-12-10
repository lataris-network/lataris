//! ASERT difficulty adjustment ([DIFF-1], ADR 0005).

use crate::params::Params;
use crate::pow::{U256, U512, compact_from_target, narrow, target_from_compact, u256, widen};

/// The block ASERT measures from ([DIFF-1]): the parent's ancestor at
/// [`Params::asert_anchor_height`] (block 1, or the end of the launch period).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// Its time.
    pub time: u64,
    /// Its `bits` (block 1's are the genesis bits).
    pub bits: u32,
}

/// The required `bits` for the block at `parent_height + 1`, given its parent's time and the
/// anchor ([DIFF-1]). The anchor is ignored when the parent is genesis (block 1 takes the
/// genesis bits).
pub fn next_bits(params: &Params, parent_height: u32, parent_time: u64, anchor: Anchor) -> u32 {
    if params.no_retarget {
        return params.pow_limit_bits;
    }
    if parent_height == 0 {
        return params.genesis.header.bits;
    }
    let anchor_target = target_from_compact(anchor.bits).unwrap_or(params.pow_limit);
    compact_from_target(next_target(
        anchor_target,
        params.pow_limit,
        anchor.time,
        params.asert_anchor_height(parent_height),
        params.target_spacing,
        params.asert_half_life_after(parent_height),
        parent_height,
        parent_time,
    ))
}

/// The ASERT target before compact rounding, for the block after a parent at
/// `parent_height ≥ anchor_height`, with the anchor block at `anchor_height` and `anchor_time`.
/// Pure integer arithmetic, exactly as in SPEC [DIFF-1].
#[allow(clippy::too_many_arguments)]
pub fn next_target(
    anchor_target: U256,
    pow_limit: U256,
    anchor_time: u64,
    anchor_height: u32,
    spacing: u64,
    half_life: u64,
    parent_height: u32,
    parent_time: u64,
) -> U256 {
    let spacing = i128::from(spacing);
    let time_delta = i128::from(parent_time) - i128::from(anchor_time);
    let height_delta = i128::from(parent_height) - i128::from(anchor_height);
    // Rust's `/` on signed integers truncates toward zero, as the spec requires.
    let exponent = ((time_delta - spacing * height_delta) * 65536) / i128::from(half_life.max(1));
    let shifts = exponent >> 16; // arithmetic: floor
    let frac =
        u128::try_from(exponent & 0xFFFF).unwrap_or_else(|_| unreachable!("masked to 16 bits"));
    let poly = (195_766_423_245_049u128 * frac
        + 971_821_376 * frac * frac
        + 5127 * frac * frac * frac
        + (1u128 << 47))
        >> 48;
    let factor = 65536 + u64::try_from(poly).unwrap_or_else(|_| unreachable!("poly < 2^16"));

    let mut t: U512 = widen(anchor_target) * U512::from_limbs([factor, 0, 0, 0, 0, 0, 0, 0]);
    if shifts >= 0 {
        let s = usize::try_from(shifts).unwrap_or(usize::MAX);
        match t.checked_shl(s) {
            Some(v) => t = v,
            None => return pow_limit,
        }
    } else {
        let s = usize::try_from(-shifts).unwrap_or(usize::MAX);
        t = if s >= 512 { U512::ZERO } else { t >> s };
    }
    t >>= 16;
    if t.is_zero() {
        return u256(1);
    }
    match narrow(t) {
        Some(v) if v <= pow_limit => v,
        _ => pow_limit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 600;
    const L: u64 = 172_800;
    const G: u64 = 1_796_428_800;

    fn anchor() -> U256 {
        u256(0xFFFF) << 208
    }
    fn limit() -> U256 {
        u256(0xFFFF) << 224
    }
    /// `G` is block 1's time here.
    fn nt(parent_height: u32, parent_time: u64) -> U256 {
        next_target(anchor(), limit(), G, 1, T, L, parent_height, parent_time)
    }

    #[test]
    fn on_schedule_keeps_anchor() {
        // covers: [DIFF-1]
        for h in [1u32, 2, 10, 1000, 100_000] {
            assert_eq!(nt(h, G + T * u64::from(h - 1)), anchor(), "height {h}");
        }
    }

    #[test]
    fn block_one_takes_genesis_bits_whenever_it_is_mined() {
        // covers: [DIFF-1]
        let p = crate::params(ltr_primitives::Network::Devnet);
        let a_year_late = p.genesis.header.time + 365 * 24 * 3600;
        let at = |time| Anchor {
            time,
            bits: p.genesis.header.bits,
        };
        assert_eq!(next_bits(p, 0, a_year_late, at(0)), p.genesis.header.bits);
        // Block 2, on schedule after a block 1 mined a year late: still the anchor.
        assert_eq!(
            next_bits(p, 1, a_year_late, at(a_year_late)),
            p.genesis.header.bits
        );
        // With the old genesis anchor this would have been pow_limit.
        assert_ne!(p.genesis.header.bits, p.pow_limit_bits);
    }

    #[test]
    fn the_launch_half_life_then_a_new_anchor() {
        // covers: [DIFF-1] (ADR 0013)
        let p = crate::params(ltr_primitives::Network::Main);
        let r = p.launch_until;
        let g = p.genesis.header.bits;
        let first = Anchor { time: G, bits: g };
        // During the launch, one hour (not two days) ahead of schedule halves the target.
        let early = G + 60 * u64::from(r - 2) - p.launch_half_life;
        let halved = compact_from_target(target_from_compact(g).unwrap_or(U256::ZERO) >> 1);
        assert_eq!(next_bits(p, r - 1, early, first), halved);
        // From block r on, ASERT measures from block r with the two-day half-life: a child of
        // block r takes block r's bits, whatever the launch did.
        let end = Anchor {
            time: 5_000_000_000,
            bits: 0x1C12_3456,
        };
        assert_eq!(next_bits(p, r, end.time, end), end.bits);
        let one_l_late = end.time + 60 * 99 + p.asert_half_life;
        assert_eq!(
            next_bits(p, r + 99, one_l_late, end),
            compact_from_target(target_from_compact(end.bits).unwrap_or(U256::ZERO) << 1)
        );
    }

    #[test]
    fn one_half_life_late_doubles_target() {
        assert_eq!(nt(100, G + T * 99 + L), anchor() << 1);
        assert_eq!(nt(100, G + T * 99 + 2 * L), anchor() << 2);
    }

    #[test]
    fn one_half_life_early_halves_target() {
        assert_eq!(nt(1000, G + T * 999 - L), anchor() >> 1);
    }

    #[test]
    fn clamps() {
        // Far behind schedule: never easier than pow_limit.
        assert_eq!(nt(1, G + 1_000 * L), limit());
        // Far ahead: never below 1.
        assert_eq!(
            next_target(u256(1), limit(), G, 1, T, L, 1_000_000, G),
            u256(1)
        );
    }

    #[test]
    fn monotonic_in_time() {
        let mut prev = U256::ZERO;
        for dt in (0..200_000).step_by(997) {
            let t = nt(50, G + 50 * T - 100_000 + dt);
            assert!(
                t >= prev,
                "target must not decrease as the parent gets later"
            );
            prev = t;
        }
    }
}
