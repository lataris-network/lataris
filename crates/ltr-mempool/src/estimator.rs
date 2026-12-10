//! Fee estimation from confirmation history ([POL-12]).
//!
//! For every transaction that leaves the mempool the estimator records, by its fee rate, either the
//! number of blocks it waited before a block included it, or that it failed (evicted for size, or
//! expired). Counts decay by 0.05% per block (a half-life of about 1,400 blocks), so old history
//! fades. An estimate for `target` blocks walks the fee-rate buckets from the highest down and
//! returns the average rate of the lowest range of buckets in which at least 85% of the
//! transactions confirmed within `target` blocks; transactions still waiting longer than `target`
//! count as failures, so a backlog shows at once. All arithmetic is integer (counts in units of
//! 1/65,536 transaction).

use ltr_primitives::encode::{Reader, write_compact_size};

/// The longest wait tracked, in blocks (one week of ten-minute blocks; a week is longer at one
/// minute, and anything slower counts as late for every target).
pub const MAX_TARGET: u32 = 1008;
/// One transaction, in the estimator's fixed-point counts.
const SCALE: u64 = 1 << 16;
/// Per-block decay: counts are multiplied by `DECAY_NUM / DECAY_DEN`.
const DECAY_NUM: u128 = 9_995;
const DECAY_DEN: u128 = 10_000;
/// Data points a range needs before it is judged.
const SUFFICIENT: u64 = 10 * SCALE;
/// Share of a range that must have confirmed within the target, in percent.
const SUCCESS_PERCENT: u64 = 85;
/// The highest bucket starts at or below this rate (units/vB).
const TOP_RATE: u64 = 100_000;
const MAGIC: &[u8; 4] = b"LTFE";

/// History of how long transactions waited, by fee rate.
#[derive(Clone, Debug)]
pub struct FeeEstimator {
    /// Each bucket's lowest fee rate (units/vB), ascending; bucket `i` holds rates in
    /// `bounds[i]..bounds[i + 1]`.
    bounds: Vec<u64>,
    /// `confirmed[b][w - 1]`: confirmed after waiting `w` blocks (`1..=MAX_TARGET`).
    confirmed: Vec<Vec<u64>>,
    /// Confirmed after waiting more than `MAX_TARGET` blocks.
    late: Vec<u64>,
    /// Left without confirming (evicted or expired).
    failed: Vec<u64>,
    /// Sum of the recorded fee rates, times `SCALE`, for averages.
    rate_sum: Vec<u128>,
}

impl Default for FeeEstimator {
    fn default() -> Self {
        Self::new()
    }
}

fn decay(x: u64) -> u64 {
    u64::try_from(u128::from(x) * DECAY_NUM / DECAY_DEN).unwrap_or(u64::MAX)
}

impl FeeEstimator {
    /// An estimator with no history.
    pub fn new() -> Self {
        let mut bounds = vec![1u64];
        while let Some(&last) = bounds.last() {
            if last >= TOP_RATE {
                break;
            }
            bounds.push((last * 5).div_ceil(4).max(last + 1));
        }
        let n = bounds.len();
        Self {
            bounds,
            confirmed: vec![vec![0; MAX_TARGET as usize]; n],
            late: vec![0; n],
            failed: vec![0; n],
            rate_sum: vec![0; n],
        }
    }

    fn bucket(&self, rate: u64) -> usize {
        self.bounds
            .partition_point(|b| *b <= rate)
            .saturating_sub(1)
    }

    /// Age every count by one block.
    pub fn decay(&mut self) {
        for b in 0..self.bounds.len() {
            if let Some(row) = self.confirmed.get_mut(b) {
                for c in row.iter_mut().filter(|c| **c > 0) {
                    *c = decay(*c);
                }
            }
            for v in [self.late.get_mut(b), self.failed.get_mut(b)]
                .into_iter()
                .flatten()
            {
                *v = decay(*v);
            }
            if let Some(s) = self.rate_sum.get_mut(b) {
                *s = *s * DECAY_NUM / DECAY_DEN;
            }
        }
    }

    fn add_rate(&mut self, b: usize, rate: u64) {
        if let Some(s) = self.rate_sum.get_mut(b) {
            *s += u128::from(rate) * u128::from(SCALE);
        }
    }

    /// A transaction paying `rate` was included `waited` blocks after it arrived (the first
    /// possible block is 1).
    pub fn record_confirmed(&mut self, rate: u64, waited: u32) {
        let b = self.bucket(rate);
        let w = waited.max(1);
        let cell = if w <= MAX_TARGET {
            self.confirmed
                .get_mut(b)
                .and_then(|row| row.get_mut(w as usize - 1))
        } else {
            self.late.get_mut(b)
        };
        if let Some(c) = cell {
            *c += SCALE;
        }
        self.add_rate(b, rate);
    }

    /// A transaction paying `rate` left without confirming.
    pub fn record_failed(&mut self, rate: u64) {
        let b = self.bucket(rate);
        if let Some(c) = self.failed.get_mut(b) {
            *c += SCALE;
        }
        self.add_rate(b, rate);
    }

    /// The fee rate likely to confirm within `target` blocks, or `None` without enough history.
    /// `waiting` gives, for each transaction now in the mempool, its fee rate and how many blocks
    /// it has waited so far.
    pub fn estimate(&self, target: u32, waiting: impl Iterator<Item = (u64, u32)>) -> Option<u64> {
        let t = target.clamp(1, MAX_TARGET) as usize;
        let n = self.bounds.len();
        let mut stuck = vec![0u64; n];
        for (rate, waited) in waiting {
            if waited as usize >= t
                && let Some(s) = stuck.get_mut(self.bucket(rate))
            {
                *s += SCALE;
            }
        }
        let (mut ok, mut total, mut count, mut sum) = (0u64, 0u64, 0u64, 0u128);
        let mut answer = None;
        for b in (0..n).rev() {
            let row = self.confirmed.get(b)?;
            let recorded = row.iter().sum::<u64>()
                + self.late.get(b).copied().unwrap_or(0)
                + self.failed.get(b).copied().unwrap_or(0);
            ok += row.iter().take(t).sum::<u64>();
            total += recorded + stuck.get(b).copied().unwrap_or(0);
            count += recorded;
            sum += self.rate_sum.get(b).copied().unwrap_or(0);
            if total < SUFFICIENT {
                continue;
            }
            if u128::from(ok) * 100 < u128::from(total) * u128::from(SUCCESS_PERCENT) {
                break;
            }
            // The range's average recorded rate, never below its lowest bucket.
            let low = self.bounds.get(b).copied().unwrap_or(1);
            let avg = u64::try_from(sum.div_ceil(u128::from(count.max(1)))).ok();
            answer = Some(avg.map_or(low, |a| a.max(low)));
            (ok, total, count, sum) = (0, 0, 0, 0);
        }
        answer
    }

    /// Serialize the history (`LTFE ‖ version 1 ‖ buckets ‖ per bucket: late, failed, rate sum,
    /// then the nonzero waits as (wait, count)`).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.push(1);
        write_compact_size(&mut out, self.bounds.len() as u64);
        for b in 0..self.bounds.len() {
            for v in [self.late.get(b), self.failed.get(b)] {
                out.extend_from_slice(&v.copied().unwrap_or(0).to_le_bytes());
            }
            out.extend_from_slice(&self.rate_sum.get(b).copied().unwrap_or(0).to_le_bytes());
            let row = self.confirmed.get(b).map_or(&[][..], Vec::as_slice);
            let nonzero: Vec<(usize, u64)> = row
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, c)| *c > 0)
                .collect();
            write_compact_size(&mut out, nonzero.len() as u64);
            for (w, c) in nonzero {
                write_compact_size(&mut out, w as u64);
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out
    }

    /// Parse [`FeeEstimator::encode`]; `None` if it is malformed or from another layout.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut e = Self::new();
        let mut r = Reader::new(bytes);
        if r.take(4).ok()? != MAGIC || r.take(1).ok()? != [1] {
            return None;
        }
        if r.length("buckets", 1_000).ok()? != e.bounds.len() {
            return None;
        }
        for b in 0..e.bounds.len() {
            *e.late.get_mut(b)? = r.u64().ok()?;
            *e.failed.get_mut(b)? = r.u64().ok()?;
            let lo = u128::from(r.u64().ok()?);
            let hi = u128::from(r.u64().ok()?);
            *e.rate_sum.get_mut(b)? = lo | (hi << 64);
            let k = r.length("waits", MAX_TARGET as usize).ok()?;
            for _ in 0..k {
                let w = r.length("wait", MAX_TARGET as usize - 1).ok()?;
                *e.confirmed.get_mut(b)?.get_mut(w)? = r.u64().ok()?;
            }
        }
        r.finish().ok()?;
        Some(e)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn learns_which_rates_confirm_and_how_fast() {
        // covers: [POL-12]
        let mut e = FeeEstimator::new();
        assert_eq!(
            e.estimate(1, std::iter::empty()),
            None,
            "no history, no estimate"
        );
        // 40 blocks: rate 50 confirms next block, 20 within 6, 5 within 30, 2 never.
        for _ in 0..40 {
            e.decay();
            for _ in 0..3 {
                e.record_confirmed(50, 1);
                e.record_confirmed(20, 4);
                e.record_confirmed(5, 25);
                e.record_failed(2);
            }
        }
        let est = |t| e.estimate(t, std::iter::empty()).unwrap();
        assert!((49..=55).contains(&est(1)), "{}", est(1));
        assert!((19..=24).contains(&est(6)), "{}", est(6));
        assert!((5..=7).contains(&est(30)), "{}", est(30));
        assert!(est(1008) >= 5, "rate 2 never confirms");
        // A backlog: many rate-50 transactions already waiting 3 blocks make 1 block unsafe at 50.
        let waiting = std::iter::repeat_n((50, 3), 2_000);
        assert!(e.estimate(1, waiting).is_none_or(|r| r > 55));
        // It survives a save and reload unchanged.
        let again = FeeEstimator::decode(&e.encode()).unwrap();
        assert_eq!(again.encode(), e.encode());
        assert_eq!(again.estimate(6, std::iter::empty()), Some(est(6)));
        assert!(FeeEstimator::decode(b"LTFE\x02").is_none());
        let mut cut = e.encode();
        cut.pop();
        assert!(FeeEstimator::decode(&cut).is_none());
    }

    #[test]
    fn old_history_fades() {
        // covers: [POL-12]
        let mut e = FeeEstimator::new();
        for _ in 0..20 {
            e.record_confirmed(100, 1);
        }
        assert!(e.estimate(1, std::iter::empty()).is_some());
        for _ in 0..10_000 {
            e.decay();
        }
        assert_eq!(e.estimate(1, std::iter::empty()), None);
    }
}
