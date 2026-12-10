//! Kani proof harnesses (bounded model checking) for the subsidy schedule and the compact target
//! encoding (docs/FORMAL.md).
//!
//! Compiled only by `cargo kani` (`cfg(kani)`); normal builds, clippy and tests never see this
//! file. Run them all with `scripts/formal.sh`. Every harness states its bounds: a property is
//! proved for every input inside them, and says nothing outside them.

use ltr_crypto::Hash256;
use ltr_primitives::{Block, BlockHash, BlockHeader, MAX_MONEY, Network};

use crate::params::{Params, params, subsidy};
use crate::pow::{CompactError, U256, compact_from_target, target_from_compact, u256};

// ---------------------------------------------------------------------------------------------
// Stubs for `params()`
// ---------------------------------------------------------------------------------------------
//
// `params(net)` builds the real `Params` from the real per-network table (`def`), and also builds
// and hashes the genesis block. SHA-256 (the `sha2` crate) detects CPU features with inline
// assembly, which Kani cannot execute, so the harnesses that call `params` replace the genesis
// construction with these stubs (`#[kani::stub]`, `-Z stubbing`). Only `genesis` and
// `genesis_hash` change; every number the subsidy and supply harnesses read comes from the real
// table. The genesis block itself is checked by the ordinary tests, not here.

/// Stands in for `crate::params::build_genesis`: an empty block with the requested bits.
fn stub_build_genesis(_network: Network, bits: u32, nonce: u64) -> Block {
    Block {
        header: BlockHeader {
            version: 1,
            prev_hash: BlockHash::ZERO,
            merkle_root: Hash256::ZERO,
            witness_root: Hash256::ZERO,
            time: 0,
            bits,
            nonce,
        },
        txs: Vec::new(),
    }
}

/// Stands in for `Block::hash`.
fn stub_block_hash(_block: &Block) -> BlockHash {
    BlockHash::ZERO
}

// ---------------------------------------------------------------------------------------------
// Subsidy ([SUBSIDY-1])
// ---------------------------------------------------------------------------------------------

/// The free function `subsidy(height, initial, interval)`, for every argument: never more than
/// `initial`, and non-increasing in height. Bounds: none (every `u32` height pair, every `u64`
/// initial subsidy, every `u32` interval, 0 included).
#[kani::proof]
fn subsidy_fn_is_bounded_and_non_increasing() {
    let (h1, h2): (u32, u32) = (kani::any(), kani::any());
    let initial: u64 = kani::any();
    let interval: u32 = kani::any();
    kani::assume(h1 <= h2);
    let s1 = subsidy(h1, initial, interval).units();
    let s2 = subsidy(h2, initial, interval).units();
    assert!(s1 <= initial);
    assert!(s2 <= s1);
}

/// What a network's schedule pays at `h ≥ 1`, written from SPEC [SUBSIDY-1] rather than from the
/// code: 0 in the free period, else the initial subsidy halved once per completed interval, and 0
/// from the 64th halving on.
fn spec_subsidy(p: &Params, h: u32) -> u64 {
    if h >= 1 && h <= p.launch_free_blocks {
        return 0;
    }
    let era = h / p.halving_interval;
    if era >= 64 {
        0
    } else {
        p.initial_subsidy >> era
    }
}

/// One network's `Params::subsidy`, for every height: equal to the SPEC formula, never more than
/// the initial subsidy, 0 in the launch free period, and non-increasing from the end of the free
/// period on. (It is not non-increasing across the free period by design: height 0 is the genesis
/// block, which claims nothing, and the schedule starts at full subsidy after the free period,
/// ADR 0013.) Bounds: none (every pair of `u32` heights).
fn check_params_subsidy(net: Network) {
    let p = params(net);
    let (h1, h2): (u32, u32) = (kani::any(), kani::any());
    kani::assume(h1 <= h2);
    let s1 = p.subsidy(h1).units();
    let s2 = p.subsidy(h2).units();
    assert!(s1 <= p.initial_subsidy);
    if h1 >= 1 {
        assert!(s1 == spec_subsidy(p, h1));
    }
    if h1 >= 1 && h1 <= p.launch_free_blocks {
        assert!(s1 == 0);
    }
    if h1 > p.launch_free_blocks {
        assert!(s2 <= s1);
    }
}

/// `Params::subsidy` on main ([SUBSIDY-1], ADR 0011 and 0013).
#[kani::proof]
#[kani::unwind(70)]
#[kani::stub(crate::params::build_genesis, stub_build_genesis)]
#[kani::stub(ltr_primitives::Block::hash, stub_block_hash)]
fn subsidy_main() {
    check_params_subsidy(Network::Main);
}

/// `Params::subsidy` on devnet.
#[kani::proof]
#[kani::unwind(70)]
#[kani::stub(crate::params::build_genesis, stub_build_genesis)]
#[kani::stub(ltr_primitives::Block::hash, stub_block_hash)]
fn subsidy_devnet() {
    check_params_subsidy(Network::Devnet);
}

/// `Params::subsidy` on regtest.
#[kani::proof]
#[kani::unwind(70)]
#[kani::stub(crate::params::build_genesis, stub_build_genesis)]
#[kani::stub(ltr_primitives::Block::hash, stub_block_hash)]
fn subsidy_regtest() {
    check_params_subsidy(Network::Regtest);
}

/// `total_supply()` equals what the schedule pays over every block a `u32` height can name.
///
/// The per-height value is fixed by [`check_params_subsidy`] (`Params::subsidy(h)` equals
/// `spec_subsidy(h)` for every `h ≥ 1`, and is non-increasing after the free period). Grouping
/// the heights `1..=u32::MAX` by era, era `i` holds the heights
/// `max(1, i × interval) ..= (i + 1) × interval − 1` and each pays the same value, minus the free
/// period's heights inside it. This harness counts each era's paid heights exactly (in `u128`,
/// from the bounds above, not from `total_supply`'s formula), sums count × value over eras 0 to
/// 63, and checks the result against `total_supply()`, against the total SPEC [SUBSIDY-1] states for
/// the network (`spec_total`), and against `MAX_MONEY` ([TX-4]). The
/// per-era value is the code's own `Params::subsidy` at the era's first paid height (by
/// [`check_params_subsidy`] that equals the whole era).
///
/// The heights after era 63 pay nothing: the harness checks that all 64 eras end below
/// `u32::MAX` and that `Params::subsidy(64 × interval) = 0`, and the subsidy harnesses prove the
/// schedule non-increasing after the free period, so every later height pays 0 too. Bounds: the
/// three real networks' parameters; all 64 paying eras.
fn check_total_supply(net: Network, spec_total: u64) {
    let p = params(net);
    let interval = u128::from(p.halving_interval);
    let free = u128::from(p.launch_free_blocks);
    let last = u128::from(u32::MAX);
    // The closed form assumes the free period lies inside the first era.
    assert!(p.launch_free_blocks < p.halving_interval);
    // All 64 paying eras fit below the last height, and the first height after them pays 0.
    assert!(64 * interval <= last);
    let after = u32::try_from(64 * interval).unwrap_or(u32::MAX);
    assert!(p.subsidy(after).units() == 0);
    let mut paid: u128 = 0;
    let mut era: u128 = 0;
    while era < 64 {
        let first = (era * interval).max(1);
        let end = (era + 1) * interval - 1;
        // Heights first..=end, less those in the free period 1..=free.
        let paid_first = first.max(free + 1);
        if paid_first <= end {
            let count = end - paid_first + 1;
            let at = u32::try_from(paid_first).unwrap_or(u32::MAX);
            let value = u128::from(p.subsidy(at).units());
            paid += count * value;
        }
        era += 1;
    }
    assert!(paid == u128::from(p.total_supply()));
    assert!(p.total_supply() == spec_total);
    assert!(p.total_supply() <= MAX_MONEY);
}

/// Main's total supply against the schedule.
#[kani::proof]
#[kani::unwind(70)]
#[kani::stub(crate::params::build_genesis, stub_build_genesis)]
#[kani::stub(ltr_primitives::Block::hash, stub_block_hash)]
fn total_supply_main() {
    check_total_supply(Network::Main, 2_097_839_472_700_000);
}

/// Devnet's total supply against the schedule.
#[kani::proof]
#[kani::unwind(70)]
#[kani::stub(crate::params::build_genesis, stub_build_genesis)]
#[kani::stub(ltr_primitives::Block::hash, stub_block_hash)]
fn total_supply_devnet() {
    check_total_supply(Network::Devnet, 2_099_999_472_700_000);
}

/// Regtest's total supply against the schedule.
#[kani::proof]
#[kani::unwind(70)]
#[kani::stub(crate::params::build_genesis, stub_build_genesis)]
#[kani::stub(ltr_primitives::Block::hash, stub_block_hash)]
fn total_supply_regtest() {
    check_total_supply(Network::Regtest, 2_099_994_997_690_000);
}

// ---------------------------------------------------------------------------------------------
// Compact targets ([BLK-1])
// ---------------------------------------------------------------------------------------------

/// Decoding `bits` from an independent model: the exact integer `mantissa × 256^(size − 3)`
/// (mantissa shifted right for sizes below 3), an overflow when it needs more than 256 bits, then
/// a negative error when it is non-zero with the sign bit set, then a zero error. The model
/// decides overflow from the mantissa's bit length; the code from byte thresholds.
fn compact_model(bits: u32) -> Result<U256, CompactError> {
    let size = bits >> 24;
    let mantissa = u64::from(bits & 0x007F_FFFF);
    let negative = bits & 0x0080_0000 != 0;
    let value = if size <= 3 {
        mantissa >> (8 * (3 - size))
    } else {
        mantissa
    };
    if size > 3 && mantissa != 0 {
        let bit_len = 64 - mantissa.leading_zeros();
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
        u256(value) << (8 * (size - 3)) as usize
    })
}

/// `target_from_compact` never panics and equals the exact model on every `bits`: so it rejects
/// every negative and every overflowing encoding and never returns zero ([BLK-1]). Bounds: none
/// (all 2^32 values).
#[kani::proof]
#[kani::unwind(10)]
#[kani::solver(cadical)]
fn compact_decode_matches_model() {
    let bits: u32 = kani::any();
    let got = target_from_compact(bits);
    assert!(got == compact_model(bits));
    if let Ok(t) = got {
        assert!(!t.is_zero());
        assert!(bits & 0x0080_0000 == 0);
    }
}

/// Re-encoding a decoded target is lossless and canonical: for every `bits` that decodes to `t`,
/// `compact_from_target(t)` decodes to `t` again, and encoding that once more gives the same
/// `bits'` (so `bits'` is the one canonical encoding of `t`, and `bits = bits'` exactly when `bits`
/// is canonical). Bounds: none (all 2^32 values).
#[kani::proof]
#[kani::unwind(10)]
#[kani::solver(cadical)]
fn compact_round_trip() {
    let bits: u32 = kani::any();
    let Ok(t) = target_from_compact(bits) else {
        return;
    };
    let canonical = compact_from_target(t);
    assert!(target_from_compact(canonical) == Ok(t));
    assert!(compact_from_target(target_from_compact(canonical).unwrap_or(U256::ZERO)) == canonical);
}

/// Encoding any non-zero target never panics, and decodes to a non-zero target `t' ≤ t` that
/// keeps at least the top 16 bits of `t` (exact for targets of 16 bits or fewer). Bounds: every
/// non-zero 256-bit target.
#[kani::proof]
#[kani::unwind(10)]
#[kani::solver(cadical)]
fn compact_encode_any_target() {
    let limbs: [u64; 4] = kani::any();
    let t = U256::from_limbs(limbs);
    kani::assume(!t.is_zero());
    let c = compact_from_target(t);
    let Ok(back) = target_from_compact(c) else {
        panic!("an encoded non-zero target must decode");
    };
    assert!(back <= t);
    let len = t.bit_len();
    if len <= 16 {
        assert!(back == t);
    } else {
        assert!(t - back < (u256(1) << (len - 16)));
    }
}
