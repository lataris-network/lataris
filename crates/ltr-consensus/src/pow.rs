//! Proof-of-work targets, compact encoding and chain work ([BLK-1], [CHAIN-1]).

use ltr_crypto::Hash256;
pub use ruint::aliases::{U256, U512};

/// A small value as a [`U256`].
pub const fn u256(v: u64) -> U256 {
    U256::from_limbs([v, 0, 0, 0])
}

/// Why a compact `bits` value is unusable as a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CompactError {
    /// The sign bit is set with a non-zero mantissa.
    #[error("negative compact target")]
    Negative,
    /// The value does not fit in 256 bits.
    #[error("compact target overflows 256 bits")]
    Overflow,
    /// The target is zero.
    #[error("zero target")]
    Zero,
}

/// Decode the compact target encoding ([BLK-1]). Rejects negative, overflowing and zero targets.
pub fn target_from_compact(bits: u32) -> Result<U256, CompactError> {
    let size = (bits >> 24) as usize;
    let mut word = u64::from(bits & 0x007F_FFFF);
    let target = if size <= 3 {
        word >>= 8 * (3 - size);
        u256(word)
    } else {
        if word != 0 && (size > 34 || (word > 0xFF && size > 33) || (word > 0xFFFF && size > 32)) {
            return Err(CompactError::Overflow);
        }
        u256(word)
            .checked_shl(8 * (size - 3))
            .ok_or(CompactError::Overflow)?
    };
    if word != 0 && bits & 0x0080_0000 != 0 {
        return Err(CompactError::Negative);
    }
    if target.is_zero() {
        return Err(CompactError::Zero);
    }
    Ok(target)
}

/// Encode a target in compact form (lossy: keeps the top 23 bits of mantissa).
pub fn compact_from_target(target: U256) -> u32 {
    let mut size = target.bit_len().div_ceil(8);
    let mut compact: u64 = if size <= 3 {
        target.as_limbs()[0] << (8 * (3 - size))
    } else {
        (target >> (8 * (size - 3))).as_limbs()[0]
    };
    if compact & 0x0080_0000 != 0 {
        compact >>= 8;
        size += 1;
    }
    let size = u32::try_from(size).unwrap_or_else(|_| unreachable!("size ≤ 33"));
    let mantissa = u32::try_from(compact & 0x007F_FFFF).unwrap_or_else(|_| unreachable!());
    mantissa | (size << 24)
}

/// A hash read as a big-endian 256-bit integer ([CONV-3]).
pub fn hash_to_u256(hash: &Hash256) -> U256 {
    U256::from_be_bytes(*hash.as_bytes())
}

/// True when `hash ≤ target`.
pub fn hash_meets_target(hash: &Hash256, target: U256) -> bool {
    hash_to_u256(hash) <= target
}

/// Expected number of hashes to find a block: `floor(2^256 / (target + 1))` ([CHAIN-1]).
pub fn block_work(target: U256) -> U256 {
    if target == U256::MAX {
        return u256(1);
    }
    if target.is_zero() {
        return U256::MAX; // never reached for valid targets ([BLK-1] rejects zero)
    }
    // 2^256 / (t+1) == (2^256 - t - 1) / (t+1) + 1 == (!t / (t+1)) + 1
    (!target / (target + u256(1))) + u256(1)
}

/// Narrow a [`U512`] to [`U256`], `None` if it doesn't fit.
pub fn narrow(v: U512) -> Option<U256> {
    if v.bit_len() > 256 {
        return None;
    }
    let bytes: [u8; 64] = v.to_be_bytes();
    let low = bytes.get(32..)?;
    Some(U256::from_be_slice(low))
}

/// Widen a [`U256`] to [`U512`].
pub fn widen(v: U256) -> U512 {
    let l = v.as_limbs();
    U512::from_limbs([l[0], l[1], l[2], l[3], 0, 0, 0, 0])
}

/// `numerator / denominator` as a decimal with three places (exact, no floating point).
pub fn ratio_3(numerator: U256, denominator: U256) -> String {
    if denominator.is_zero() {
        return "0.000".into();
    }
    // In 512 bits, so the scaling never overflows (pow limits come close to 2^256).
    let thousand = U512::from(1000u16);
    let milli = U512::from(numerator) * thousand / U512::from(denominator);
    format!("{}.{:03}", milli / thousand, milli % thousand)
}

/// The difficulty of `bits`: the proof-of-work limit's target divided by this target, with three
/// decimals ("0.000" for bits that do not decode).
pub fn difficulty(pow_limit: U256, bits: u32) -> String {
    target_from_compact(bits).map_or_else(|_| "0.000".into(), |t| ratio_3(pow_limit, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difficulty_ratios() {
        assert_eq!(ratio_3(U256::from(3u8), U256::from(2u8)), "1.500");
        assert_eq!(ratio_3(U256::from(1u8), U256::from(3u8)), "0.333");
        assert_eq!(ratio_3(U256::from(1u8), U256::ZERO), "0.000");
        let limit = target_from_compact(0x207f_ffff).unwrap();
        assert_eq!(difficulty(limit, 0x207f_ffff), "1.000");
        assert_eq!(difficulty(limit, 0), "0.000");
        // Near 2^256 the scaling must not overflow.
        assert_eq!(ratio_3(U256::MAX, U256::MAX), "1.000");
        assert_eq!(ratio_3(U256::MAX, U256::MAX >> 1), "2.000");
        assert_eq!(difficulty(limit, 0x203f_ffff), "2.000");
    }

    #[test]
    fn compact_known_values() {
        // Size 29 and mantissa 0x00FFFF: 0xFFFF << 208.
        let t = target_from_compact(0x1D00_FFFF).expect("valid");
        assert_eq!(t, u256(0xFFFF) << 208);
        assert_eq!(compact_from_target(t), 0x1D00_FFFF);
        // Regtest limit: 0x7fffff << 232.
        let r = target_from_compact(0x207F_FFFF).expect("valid");
        assert_eq!(r, u256(0x7F_FFFF) << 232);
        assert_eq!(compact_from_target(r), 0x207F_FFFF);
        // Small sizes.
        assert_eq!(target_from_compact(0x0112_3456), Ok(u256(0x12)));
        assert_eq!(target_from_compact(0x0212_3456), Ok(u256(0x1234)));
        assert_eq!(compact_from_target(u256(0x12)), 0x0112_0000);
        assert_eq!(compact_from_target(u256(0x80)), 0x0200_8000);
    }

    #[test]
    fn compact_rejections() {
        assert_eq!(
            target_from_compact(0x0480_0001),
            Err(CompactError::Negative)
        );
        assert_eq!(
            target_from_compact(0x2300_0001),
            Err(CompactError::Overflow)
        );
        assert_eq!(
            target_from_compact(0x2201_0000),
            Err(CompactError::Overflow)
        );
        assert_eq!(target_from_compact(0x0000_0000), Err(CompactError::Zero));
        assert_eq!(target_from_compact(0x0100_7FFF), Err(CompactError::Zero));
    }

    #[test]
    fn round_trip_is_idempotent() {
        for bits in [
            0x1D00_FFFFu32,
            0x1E00_FFFF,
            0x1F00_FFFF,
            0x207F_FFFF,
            0x1B04_04CB,
            0x0300_8000,
        ] {
            let t = target_from_compact(bits).expect("valid");
            assert_eq!(compact_from_target(t), bits, "{bits:#x}");
        }
    }

    #[test]
    fn work_values() {
        assert_eq!(block_work(U256::MAX), u256(1));
        // target 2^255 - 1 → 2^256 / 2^255 = 2
        assert_eq!(block_work((u256(1) << 255) - u256(1)), u256(2));
        assert_eq!(block_work(u256(1)), u256(1) << 255);
    }

    #[test]
    fn widen_narrow() {
        let v = u256(0xDEAD) << 200;
        assert_eq!(narrow(widen(v)), Some(v));
        assert_eq!(narrow(U512::from_limbs([0, 0, 0, 0, 1, 0, 0, 0])), None);
        // The largest value that fits (256 bits) still narrows; one bit more does not.
        assert_eq!(narrow(widen(U256::MAX)), Some(U256::MAX));
        assert_eq!(narrow(widen(U256::MAX) + U512::from(1u8)), None);
    }

    #[test]
    fn hashes_are_big_endian_numbers_compared_with_at_most() {
        let mut bytes = [0u8; 32];
        bytes[31] = 1;
        assert_eq!(hash_to_u256(&Hash256::from_bytes(bytes)), u256(1));
        let mut bytes = [0u8; 32];
        bytes[0] = 1;
        assert_eq!(hash_to_u256(&Hash256::from_bytes(bytes)), u256(1) << 248);
        let mut bytes = [0u8; 32];
        bytes[30] = 2;
        bytes[31] = 3;
        let hash = Hash256::from_bytes(bytes);
        assert_eq!(hash_to_u256(&hash), u256(0x203));
        assert!(hash_meets_target(&hash, u256(0x203)), "equal meets");
        assert!(hash_meets_target(&hash, u256(0x204)));
        assert!(!hash_meets_target(&hash, u256(0x202)));
        assert!(hash_meets_target(&Hash256::ZERO, u256(1)));
        assert!(!hash_meets_target(
            &Hash256::from_bytes([0xFF; 32]),
            U256::MAX - u256(1)
        ));
        assert!(hash_meets_target(
            &Hash256::from_bytes([0xFF; 32]),
            U256::MAX
        ));
    }

    /// The compact decoder against an independent model: `mantissa * 256^(size - 3)` taken as an
    /// exact integer, for every size byte and the mantissas that sit on each overflow boundary.
    #[test]
    fn compact_decoding_matches_an_exact_model() {
        fn model(bits: u32) -> Result<U256, CompactError> {
            let size = (bits >> 24) as usize;
            let mantissa = u64::from(bits & 0x007F_FFFF);
            let negative = bits & 0x0080_0000 != 0;
            let value = if size <= 3 {
                mantissa >> (8 * (3 - size))
            } else {
                mantissa
            };
            if size > 3 && mantissa != 0 {
                let bit_len = 64 - mantissa.leading_zeros() as usize;
                if bit_len + 8 * (size - 3) > 256 {
                    return Err(CompactError::Overflow);
                }
            }
            if value != 0 && negative {
                return Err(CompactError::Negative);
            }
            if value == 0 {
                return Err(CompactError::Zero);
            }
            Ok(if size <= 3 {
                u256(value)
            } else {
                u256(value) << (8 * (size - 3))
            })
        }
        let mantissas = [
            0u32, 1, 0x7F, 0x80, 0xFF, 0x100, 0x1234, 0x7FFF, 0x8000, 0xFFFF, 0x1_0000, 0x1_2345,
            0x7F_FFFF,
        ];
        for size in 0u32..=40 {
            for m in mantissas {
                for sign in [0u32, 0x0080_0000] {
                    let bits = (size << 24) | m | sign;
                    assert_eq!(target_from_compact(bits), model(bits), "{bits:#010x}");
                }
            }
        }
        // The edges named one by one: size 34 fits one byte, size 33 two bytes, size 32 the
        // whole 23-bit mantissa; one more bit overflows.
        assert_eq!(target_from_compact(0x2200_00FF), Ok(u256(0xFF) << 248));
        assert_eq!(
            target_from_compact(0x2200_0100),
            Err(CompactError::Overflow)
        );
        assert_eq!(target_from_compact(0x2100_FFFF), Ok(u256(0xFFFF) << 240));
        assert_eq!(
            target_from_compact(0x2101_0000),
            Err(CompactError::Overflow)
        );
        assert_eq!(target_from_compact(0x207F_FFFF), Ok(u256(0x7F_FFFF) << 232));
        assert_eq!(
            target_from_compact(0x2300_0001),
            Err(CompactError::Overflow)
        );
        // A zero mantissa never overflows, whatever the size: it is a zero target.
        assert_eq!(target_from_compact(0x2300_0000), Err(CompactError::Zero));
        assert_eq!(target_from_compact(0xFF00_0000), Err(CompactError::Zero));
        // Zero with the sign bit set is zero, not negative.
        assert_eq!(target_from_compact(0x0480_0000), Err(CompactError::Zero));
    }
}
