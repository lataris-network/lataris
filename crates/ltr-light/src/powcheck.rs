//! How much RandomX proof of work ([POW-3]) a light client checks (docs/LIGHT.md).
//!
//! Every header gets the cheap checks (links, the exact ASERT `bits`, the time rules). RandomX costs tens of
//! milliseconds a header on a phone. Above the release checkpoint ([`ltr_consensus::params::LightCheckpoint`]),
//! through which every chain must pass and up to which nothing is hashed, it is checked:
//! - **in a fork with more work than the active chain, on every header above the fork point** ([`every_header`]),
//!   before the fork replaces it: never samples. A branch with no more work is not hashed until it overtakes;
//! - **in a batch that extends the active chain** ([`select`]), on every header among the last
//!   [`ltr_consensus::Params::light_window`] of the batch and every header of the last [`ALWAYS_CHECKED_SECS`] by
//!   the client's clock, and on a sample of the rest: each drawn independently with probability `min(1, λ·w)`, `w`
//!   its claimed work and `λ = ln(10⁶) / F`, `F` the work of one day of blocks at the batch tip's `bits`. The
//!   expected number of samples is `ln(10⁶) × (work of the gap) / F`: it grows with the gap, with no cap. The draws
//!   use the client's own randomness after the headers arrived, so a peer cannot know which headers will be checked.
//!
//! What the samples bound: a run of headers without proof of work claiming work `X` escapes them with probability at
//! most `e^(−λX)`, 10⁻⁶ only at `X = F`; a run of three hours of blocks escapes about one try in five (security
//! review D, H1). Sampling is therefore used only on headers more than a day old in a batch that extends the chain:
//! such a run forks off a block more than a day old and must outweigh the honest work above it, less the attacker's
//! real work, which bounds its escape by `10^(−6·(1 − q/(1−q)))` for a fraction `q` of the hash rate (docs/LIGHT.md).
//! A header that fails is remembered by the caller, so the same chain gets no fresh draws.
//!
//! Past [`LIGHT_CHECKPOINT_MAX_AGE`] the client still syncs and samples, but reports
//! [`Verification::NotVerifiedEnough`], and a wallet shows no payment as final.

use ltr_consensus::ConsensusError;
use ltr_consensus::Params;
use ltr_consensus::params::LIGHT_CHECKPOINT_MAX_AGE;
use ltr_consensus::pow::{U256, U512, block_work, target_from_compact, widen};
use ltr_consensus::validation::check_pow;
use ltr_primitives::{BlockHash, BlockHeader};

/// Headers whose own time is at most this old by the client's clock are always checked: a fork made while the
/// client was away arrives as an extension of its chain, and a fake run in it is found whatever the draws. A header's
/// time can lag its parent's by little ([BLK-7]), so a run without work escapes this rule only if it forks off a
/// block more than a day old, under a day of honest blocks it must outweigh in claimed work.
pub const ALWAYS_CHECKED_SECS: u64 = 86_400;

/// `ln(10⁶)`, the failure probability's exponent, as `LN_EPS_NUM / LN_EPS_DEN` (13.8155…).
const LN_EPS_NUM: u64 = 138_155;
/// See [`LN_EPS_NUM`].
const LN_EPS_DEN: u64 = 10_000;

/// Whether the client may treat its chain as verified.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verification {
    /// The window and the samples since the checkpoint (or genesis) passed.
    #[default]
    Verified,
    /// The release's checkpoint is older than [`LIGHT_CHECKPOINT_MAX_AGE`]: sampling alone is not relied on; update
    /// the app. The wallet shows payments as "not verified enough", never as final.
    NotVerifiedEnough,
}

/// What a client may claim about its chain at `now`.
pub fn verification(params: &Params, now: u64) -> Verification {
    match params.light_checkpoint {
        Some(cp) if now.saturating_sub(cp.time) > LIGHT_CHECKPOINT_MAX_AGE => {
            Verification::NotVerifiedEnough
        }
        _ => Verification::Verified,
    }
}

/// `F`: the work of one day of blocks at `bits` (at least one block's).
pub fn fake_work_to_catch(params: &Params, bits: u32) -> U256 {
    let per_block = target_from_compact(bits).map_or(U256::from(1u8), block_work);
    let blocks = (86_400 / params.target_spacing.max(1)).max(1);
    per_block.saturating_mul(U256::from(blocks))
}

/// The probability that a header of work `work` is sampled, as a threshold on a uniform 64-bit draw:
/// `min(2^64 − 1, ln(10⁶) · work / f · 2^64)`.
pub fn sample_threshold(work: U256, f: U256) -> u64 {
    if f.is_zero() {
        return u64::MAX;
    }
    let num: U512 = (widen(work) * U512::from(LN_EPS_NUM)) << 64usize;
    let den: U512 = widen(f) * U512::from(LN_EPS_DEN);
    let t: U512 = num / den;
    if t.bit_len() > 64 {
        u64::MAX
    } else {
        t.as_limbs().first().copied().unwrap_or(u64::MAX)
    }
}

/// A source of uniform 64-bit draws: the system's randomness, or a fixed sequence in tests.
pub enum Draws {
    /// The system's randomness (`getrandom`).
    System,
    /// `SplitMix64` from a seed, for tests.
    Seeded(u64),
}

impl Draws {
    /// The next draw.
    pub fn draw(&mut self) -> u64 {
        match self {
            Self::System => {
                let mut b = [0u8; 8];
                // No randomness at all: sample everything, the safe side.
                if getrandom::fill(&mut b).is_err() {
                    return 0;
                }
                u64::from_le_bytes(b)
            }
            Self::Seeded(state) => {
                *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = *state;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^ (z >> 31)
            }
        }
    }
}

/// One new header of a batch: the header, its height and its key ([POW-2]).
pub type Keyed = (BlockHeader, u32, BlockHash);

/// Which headers of a batch that extends the active chain get RandomX: those above the checkpoint that are among the
/// last `light_window` of the batch, or made in the last [`ALWAYS_CHECKED_SECS`] before `now` by their own time, or
/// drawn ([`sample_threshold`]).
pub fn select(batch: &[Keyed], params: &Params, now: u64, draws: &mut Draws) -> Vec<usize> {
    let Some(last) = batch.last() else {
        return Vec::new();
    };
    let f = fake_work_to_catch(params, last.0.bits);
    let floor = params.light_checkpoint.map_or(0, |c| c.height);
    let window = usize::try_from(params.light_window).unwrap_or(usize::MAX);
    let window_from = batch.len().saturating_sub(window);
    let recent_from = now.saturating_sub(ALWAYS_CHECKED_SECS);
    batch
        .iter()
        .enumerate()
        .filter(|(i, (h, height, _))| {
            if *height <= floor {
                return false;
            }
            if *i >= window_from || h.time >= recent_from {
                return true;
            }
            let work = target_from_compact(h.bits).map_or(U256::ZERO, block_work);
            draws.draw() < sample_threshold(work, f)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Every header of `batch` above the checkpoint: what a fork must show before it replaces the active chain.
pub fn every_header(batch: &[Keyed], params: &Params) -> Vec<usize> {
    let floor = params.light_checkpoint.map_or(0, |c| c.height);
    batch
        .iter()
        .enumerate()
        .filter(|(_, (_, height, _))| *height > floor)
        .map(|(i, _)| i)
        .collect()
}

/// Pin the keys of the selected headers of a batch that extends the active chain: the engine keeps their caches and
/// does not hold them to its limit on keys nobody asked for (a batch crossing an epoch needs two at once). Only such a
/// batch is the client's own chain; a fork's keys are never pinned, so a peer's fork waits for the engine's limit on
/// other keys, and takes the active chain's cache only rarely ([`ltr_consensus::pow::PowHasher::pin`]).
pub fn pin_keys(batch: &[Keyed], picked: &[usize]) {
    let Some(engine) = ltr_consensus::pow::engine() else {
        return;
    };
    let mut keys: Vec<BlockHash> = Vec::with_capacity(2);
    for (_, _, k) in picked.iter().filter_map(|&i| batch.get(i)) {
        if !keys.contains(k) {
            keys.push(*k);
        }
    }
    engine.pin(&keys);
}

/// The selected headers of a fork split in two: those under a key whose cache the engine holds, to check first, and
/// the rest. A fork without work then fails before any cache is built for it, unless it carries real work on every
/// header under the keys already held.
pub fn held_keys_first(batch: &[Keyed], picked: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let engine = ltr_consensus::pow::engine();
    picked.iter().copied().partition(|&i| {
        batch
            .get(i)
            .is_some_and(|(_, _, k)| engine.is_none_or(|e| e.has_key(k)))
    })
}

/// Check the proof of work of the selected headers on every core. The first failure (lowest index) is returned with
/// the index in `batch` of the header that failed.
pub fn verify(
    batch: &[Keyed],
    picked: &[usize],
    params: &Params,
) -> Result<(), (usize, ConsensusError)> {
    let items: Vec<(usize, &Keyed)> = picked
        .iter()
        .filter_map(|&i| batch.get(i).map(|k| (i, k)))
        .collect();
    if items.is_empty() {
        return Ok(());
    }
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .clamp(1, items.len());
    let per = items.len().div_ceil(threads);
    let results: Vec<Result<(), (usize, ConsensusError)>> = std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(per)
            .map(|chunk| {
                s.spawn(move || {
                    for (i, (h, _, key)) in chunk {
                        check_pow(h, key, params).map_err(|e| (*i, e))?;
                    }
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or(Err((usize::MAX, ConsensusError::InsufficientWork)))
            })
            .collect()
    });
    match results
        .into_iter()
        .filter_map(Result::err)
        .min_by_key(|(i, _)| *i)
    {
        Some(failed) => Err(failed),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use ltr_consensus::params;
    use ltr_consensus::params::LightCheckpoint;
    use ltr_primitives::Network;

    use super::*;

    fn header_with_bits(bits: u32) -> BlockHeader {
        let mut h = params(Network::Main).genesis.header;
        h.bits = bits;
        h
    }

    /// The expected number of samples over `n` headers of main at its genesis bits (in thousandths).
    fn expected_milli(n: u64) -> u128 {
        let main = params(Network::Main);
        let fake = fake_work_to_catch(main, main.genesis.header.bits);
        let work = block_work(target_from_compact(main.genesis.header.bits).unwrap());
        let threshold = u128::from(sample_threshold(work, fake));
        (threshold * u128::from(n) * 1000) >> 64
    }

    #[test]
    fn the_number_of_samples_grows_with_the_gap_without_a_cap() {
        // A week, a month and a year of one-minute blocks: about ln(10^6)·gap/1,440 samples each.
        let week = expected_milli(10_080);
        let month = expected_milli(43_200);
        let year = expected_milli(525_600);
        assert!((96_000..98_000).contains(&week), "{week}");
        assert!((413_000..416_000).contains(&month), "{month}");
        assert!((5_030_000..5_050_000).contains(&year), "{year}");
    }

    #[test]
    fn a_day_of_fake_work_escapes_with_probability_at_most_one_in_a_million() {
        // Each header of a run of 1,440 is drawn with p = ln(10^6)/1,440; (1 - p)^1,440 <= e^(-ln 10^6) = 10^-6.
        let main = params(Network::Main);
        let fake = fake_work_to_catch(main, main.genesis.header.bits);
        let work = block_work(target_from_compact(main.genesis.header.bits).unwrap());
        let t = sample_threshold(work, fake);
        // In fixed point: (1 - t/2^64)^1440 computed by repeated squaring of a 64-bit fraction.
        let keep = u128::from(u64::MAX - t);
        let mut acc: u128 = 1 << 64;
        for _ in 0..1_440 {
            acc = (acc * keep) >> 64;
        }
        assert!(acc <= (1u128 << 64) / 1_000_000, "{acc}");
        // And the same run among a year of real headers is caught in every one of 40 seeded draws.
        for seed in 0..40u64 {
            let mut d = Draws::Seeded(seed);
            let hit = (0..1_440).any(|_| d.draw() < t);
            assert!(hit, "seed {seed}");
        }
    }

    #[test]
    fn the_window_is_always_checked_and_nothing_below_the_checkpoint() {
        let p = params(Network::Regtest);
        let batch: Vec<Keyed> = (1..=40u32)
            .map(|h| (header_with_bits(0x1d00_ffff), h, p.genesis_hash))
            .collect();
        // Bits much harder than the batch tip's: F counts in their work, so samples are rare; the window is not.
        let later = p.genesis.header.time + 10_000_000;
        let picked = select(&batch, p, later, &mut Draws::Seeded(1));
        let window: Vec<usize> = (40 - p.light_window as usize..40).collect();
        assert!(window.iter().all(|i| picked.contains(i)), "{picked:?}");
        let mut with_cp = p.clone();
        with_cp.light_checkpoint = Some(LightCheckpoint {
            height: 50,
            hash: p.genesis_hash,
            time: 0,
        });
        // Not even headers of the last day, below the checkpoint.
        assert_eq!(
            select(
                &batch,
                &with_cp,
                p.genesis.header.time,
                &mut Draws::Seeded(1)
            ),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn every_header_of_the_last_day_is_checked_and_older_ones_sampled() {
        let p = params(Network::Regtest);
        let t0 = p.genesis.header.time;
        let batch: Vec<Keyed> = (1..=40u32)
            .map(|h| {
                let mut x = header_with_bits(p.pow_limit_bits);
                x.time = t0 + 600 * u64::from(h);
                (x, h, p.genesis_hash)
            })
            .collect();
        // A minute after the last header: all 40 are of the last day.
        let all: Vec<usize> = (0..40).collect();
        assert_eq!(
            select(&batch, p, batch[39].0.time + 60, &mut Draws::Seeded(1)),
            all
        );
        // A day after the 21st: it and the 19 after it are checked; of the 20 before, a sample (p ≈ 9.6 %).
        let picked = select(&batch, p, batch[20].0.time + 86_400, &mut Draws::Seeded(1));
        assert!((20..40).all(|i| picked.contains(&i)), "{picked:?}");
        assert!(
            picked.iter().filter(|&&i| i < 20).count() < 10,
            "{picked:?}"
        );
        // Long after: the window and samples only.
        let picked = select(&batch, p, t0 + 10_000_000, &mut Draws::Seeded(1));
        assert!((34..40).all(|i| picked.contains(&i)), "{picked:?}");
        assert!(picked.len() < 20, "{picked:?}");
    }

    #[test]
    fn a_stale_checkpoint_is_not_verified_enough() {
        let mut p = params(Network::Main).clone();
        assert_eq!(
            verification(&p, 2_000_000_000),
            Verification::Verified,
            "no checkpoint"
        );
        p.light_checkpoint = Some(LightCheckpoint {
            height: 100,
            hash: p.genesis_hash,
            time: 1_900_000_000,
        });
        assert_eq!(
            verification(&p, 1_900_000_000 + LIGHT_CHECKPOINT_MAX_AGE),
            Verification::Verified
        );
        assert_eq!(
            verification(&p, 1_900_000_001 + LIGHT_CHECKPOINT_MAX_AGE),
            Verification::NotVerifiedEnough
        );
    }
}
