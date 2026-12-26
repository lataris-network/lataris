//! Credits, windows, `K_eff`, the split of a coinbase and the lottery (§5.4, §6.1–§6.4).
//!
//! Exact integers only: weights are 256-bit, sums and products are taken in 512 bits (the design needs 384), and
//! every division rounds down. Nothing here can panic on any input.

use std::collections::BTreeMap;

use ltr_consensus::pow::{U256, U512, widen};
use ltr_crypto::Hash256;

use crate::ShareId;
use crate::hash;
use crate::share::PayoutLock;

/// Why a split cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SplitError {
    /// `coinbase_value` is 0, the finder's weight is 0 or `K_eff` is 0.
    #[error("zero input: {0}")]
    Zero(&'static str),
    /// A window lost a credit it never had (the store is inconsistent).
    #[error("window credit underflow")]
    Underflow,
}

/// What one main-line share adds to every window that holds it (§5.4): its own weight to its lock, and for each
/// uncle `(lock, w)` it names, `w − floor(w / divisor)` to the uncle's lock and `floor(w / divisor)` to its own.
pub fn share_credits(
    lock: PayoutLock,
    weight: U256,
    uncles: &[(PayoutLock, U256)],
    divisor: u8,
) -> Vec<(PayoutLock, U256)> {
    let d = U256::from(divisor.max(1));
    let mut out = Vec::with_capacity(1 + 2 * uncles.len());
    out.push((lock, weight));
    for (ulock, w) in uncles {
        let penalty = *w / d;
        out.push((*ulock, *w - penalty));
        out.push((lock, penalty));
    }
    out
}

/// The credits of a window by payout lock (§6.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    credits: BTreeMap<PayoutLock, U512>,
}

impl Window {
    /// An empty window.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a share's credits.
    pub fn add(&mut self, credits: &[(PayoutLock, U256)]) {
        for (lock, w) in credits {
            if w.is_zero() {
                continue;
            }
            let e = self.credits.entry(*lock).or_insert(U512::ZERO);
            *e = e.saturating_add(widen(*w));
        }
    }

    /// Remove a share's credits (it left the window). A lock left with nothing is no longer in the window.
    pub fn remove(&mut self, credits: &[(PayoutLock, U256)]) -> Result<(), SplitError> {
        for (lock, w) in credits {
            if w.is_zero() {
                continue;
            }
            let e = self.credits.get_mut(lock).ok_or(SplitError::Underflow)?;
            *e = e.checked_sub(widen(*w)).ok_or(SplitError::Underflow)?;
            if e.is_zero() {
                self.credits.remove(lock);
            }
        }
        Ok(())
    }

    /// Each lock's weight `w_λ`, in lock order.
    pub fn credits(&self) -> &BTreeMap<PayoutLock, U512> {
        &self.credits
    }

    /// `Σ w_λ`.
    pub fn total(&self) -> U512 {
        self.credits
            .values()
            .fold(U512::ZERO, |a, w| a.saturating_add(*w))
    }
}

impl FromIterator<(PayoutLock, U512)> for Window {
    fn from_iter<I: IntoIterator<Item = (PayoutLock, U512)>>(iter: I) -> Self {
        let mut credits = BTreeMap::new();
        for (lock, w) in iter {
            let e: &mut U512 = credits.entry(lock).or_insert(U512::ZERO);
            *e = e.saturating_add(w);
        }
        credits.retain(|_, w| !w.is_zero());
        Self { credits }
    }
}

/// `K_eff` (§6.2) with the steps 4 and 2: `K` when `4B ≤ M`, `K / 2` when `4B > M` and `2B ≤ M`, `K / 4` when `2B > M`, where `B` is the
/// number of main-line shares of the parent's window that met their header's main target and
/// `M = max(1, mh(P) − mh(O) + 1)` (never below 1, also when `mh(O) > mh(P)`).
pub fn k_eff(k: u16, steps: [u8; 2], blocks: u64, mh_parent: u32, mh_oldest: u32) -> u16 {
    let m = (i64::from(mh_parent) - i64::from(mh_oldest) + 1).max(1);
    let b = i128::from(blocks);
    let m = i128::from(m);
    let [first, second] = steps.map(i128::from);
    let [whole, half, quarter] = k_effs(k);
    if first * b <= m {
        whole
    } else if second * b <= m {
        half
    } else {
        quarter
    }
}

/// Every value that [`k_eff`] can have.
pub(crate) const fn k_effs(k: u16) -> [u16; 3] {
    [k, k / 2, k / 4]
}

/// The lottery's seed: `TaggedHash("LTR/p2plottery", chain id ‖ parent share id)` (§6.4).
pub fn lottery_seed(chain_id: &Hash256, parent: &ShareId) -> Hash256 {
    hash::tagged(hash::LOTTERY, &[chain_id.as_bytes(), parent.as_bytes()])
}

/// A pot lock's key in seed order: `TaggedHash("LTR/p2plotorder", seed ‖ lock encoding)` (§6.4).
pub fn order_key(seed: &Hash256, lock: &PayoutLock) -> Hash256 {
    hash::tagged(hash::LOT_ORDER, &[seed.as_bytes(), &lock.to_bytes()])
}

/// A coinbase's outputs: each payout lock and its amount, in their order.
pub type Outputs = Vec<(PayoutLock, u64)>;

/// What the split needs (§6.2). `window` is the parent's window, `None` when the parent is the genesis.
#[derive(Clone, Copy, Debug)]
pub struct SplitInput<'a> {
    /// The chain id.
    pub chain_id: &'a Hash256,
    /// The parent share's id (the chain id for the genesis).
    pub parent: &'a ShareId,
    /// The parent's window; `None` for the genesis.
    pub window: Option<&'a Window>,
    /// The new share's payout lock `λ_s`.
    pub finder: PayoutLock,
    /// The new share's weight `w_s`, at least 1.
    pub finder_weight: U256,
    /// `V`, at least 1.
    pub value: u64,
    /// `K_eff`.
    pub k_eff: u16,
    /// Below this the pot goes to the finder.
    pub pot_floor: u64,
}

fn mul_div(a: U512, b: U512, d: U512) -> U512 {
    // a × b < 2^(64 + 271) and d ≥ 1 in every call: no overflow; saturate rather than panic on a broken caller.
    a.saturating_mul(b).checked_div(d).unwrap_or(U512::ZERO)
}

fn to_u64(v: U512) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// The coinbase's outputs: `(lock, amount)`, every amount at least 1, summing to `value` exactly, ordered by amount
/// (largest first), then by lock encoding (ascending) (§6.2, steps 0–6, and the lottery of §6.4).
pub fn split(input: &SplitInput<'_>) -> Result<Outputs, SplitError> {
    Ok(split_with_points(input)?.0)
}

/// [`split`], and the lock each lottery point fell on, in point order (empty when there was no draw).
pub fn split_with_points(input: &SplitInput<'_>) -> Result<(Outputs, Vec<PayoutLock>), SplitError> {
    let draw = match input.window {
        Some(window) => {
            if input.k_eff == 0 {
                return Err(SplitError::Zero("K_eff"));
            }
            Some(Draw::new(input.chain_id, input.parent, window, input.k_eff))
        }
        None => None,
    };
    split_from(
        draw.as_ref(),
        input.finder,
        input.finder_weight,
        input.value,
        input.pot_floor,
    )
}

/// What a parent share fixes for every one of its children (§6.2, §6.4): the direct set and the lock each lottery
/// point falls on. It is the whole cost of the split (the pot is sorted by a hash of every lock in it), so a store
/// computes it once per parent; at most `2 × K_eff` locks, whatever the window holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draw {
    /// `W_par`.
    total: U512,
    /// Each lock of the direct set and its weight, in lock order.
    direct: Vec<(PayoutLock, U512)>,
    /// The lock point `j` falls on, for every point; empty when the pot is.
    points: Vec<PayoutLock>,
}

impl Draw {
    /// The draw of `parent`, whose window is `window`; `k_eff` is at least 1.
    pub fn new(chain_id: &Hash256, parent: &ShareId, window: &Window, k_eff: u16) -> Self {
        let keff = U512::from(k_eff);
        // Step 1.
        let w_par = window.total();
        // Step 3: the direct set; step 4: the pot.
        let mut direct = Vec::new();
        let mut pot: Vec<(PayoutLock, U512)> = Vec::new();
        for (lock, w) in window.credits() {
            if w.saturating_mul(keff) >= w_par {
                direct.push((*lock, *w));
            } else {
                pot.push((*lock, *w));
            }
        }
        let w_p = pot
            .iter()
            .fold(U512::ZERO, |a, (_, w)| a.saturating_add(*w));
        let points = if w_p.is_zero() {
            Vec::new()
        } else {
            // §6.4: `k = ceil(W_p × K_eff / W_par)` points over the pot in seed order.
            let num = w_p.saturating_mul(keff);
            let k = num.saturating_add(w_par - U512::from(1u8)) / w_par; // W_par ≥ W_p > 0
            let k = u64::try_from(k).unwrap_or(1).max(1); // 1 ≤ k ≤ K_eff
            let seed = lottery_seed(chain_id, parent);
            let u = widen(U256::from_be_bytes(*seed.as_bytes())) % w_p;
            points(&pot_order(&seed, &pot), k, u)
        };
        Self {
            total: w_par,
            direct,
            points,
        }
    }
}

/// The split of `value` for a share paying `finder` with weight `finder_weight` (§6.2), from its parent's `draw`
/// (`None` when the parent is the genesis), and the lock each lottery point fell on.
pub fn split_from(
    draw: Option<&Draw>,
    finder: PayoutLock,
    finder_weight: U256,
    value: u64,
    pot_floor: u64,
) -> Result<(Outputs, Vec<PayoutLock>), SplitError> {
    if value == 0 {
        return Err(SplitError::Zero("coinbase value"));
    }
    if finder_weight.is_zero() {
        return Err(SplitError::Zero("finder weight"));
    }
    // Step 0: the genesis' child.
    let Some(draw) = draw else {
        return Ok((vec![(finder, value)], Vec::new()));
    };
    let v = U512::from(value);
    let w_all = draw.total.saturating_add(widen(finder_weight));
    // Step 2: the finder.
    let mut amt: BTreeMap<PayoutLock, u64> = BTreeMap::new();
    amt.insert(finder, to_u64(mul_div(v, widen(finder_weight), w_all)));
    // Step 3: the direct set.
    for (lock, w) in &draw.direct {
        let a = to_u64(mul_div(v, *w, w_all));
        let e = amt.entry(*lock).or_insert(0);
        *e = e.saturating_add(a);
    }
    // Step 4: the pot's amount.
    let paid = amt.values().fold(0u64, |a, x| a.saturating_add(*x));
    let p_pot = value.saturating_sub(paid);
    // Step 5.
    let mut points = Vec::new();
    if draw.points.is_empty() || p_pot < pot_floor {
        let e = amt.entry(finder).or_insert(0);
        *e = e.saturating_add(p_pot);
    } else {
        points.clone_from(&draw.points);
        for (lock, pay) in points.iter().zip(point_amounts(points.len() as u64, p_pot)) {
            let e = amt.entry(*lock).or_insert(0);
            *e = e.saturating_add(pay);
        }
    }
    // Step 6.
    let mut outs: Vec<(PayoutLock, u64)> = amt.into_iter().filter(|(_, a)| *a > 0).collect();
    outs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok((outs, points))
}

/// The pot in seed order (§6.4): ascending by [`order_key`] as bytes, then by lock encoding.
pub fn pot_order(seed: &Hash256, pot: &[(PayoutLock, U512)]) -> Vec<(PayoutLock, U512)> {
    let mut keyed: Vec<(Hash256, PayoutLock, U512)> = pot
        .iter()
        .map(|(l, w)| (order_key(seed, l), *l, *w))
        .collect();
    keyed.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()).then(a.1.cmp(&b.1)));
    keyed.into_iter().map(|(_, l, w)| (l, w)).collect()
}

/// The locks the `k` points of §6.4 fall on, over `ordered` (the pot in its order, lock `i` covering
/// `[C_i, C_i + w_i)`) with offset `u < W_p`: point `j` falls at `floor((j × W_p + u) / k)`. In point order; nothing
/// for `k = 0` or an empty pot.
fn points(ordered: &[(PayoutLock, U512)], k: u64, u: U512) -> Vec<PayoutLock> {
    let w_p = ordered
        .iter()
        .fold(U512::ZERO, |a, (_, w)| a.saturating_add(*w));
    if k == 0 || w_p.is_zero() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(usize::try_from(k).unwrap_or(0));
    // Walk the points (positions never decrease with j) and the locks' intervals together.
    let mut i = 0usize;
    let mut start = U512::ZERO;
    let k_wide = U512::from(k);
    for j in 0..k {
        let pos = (U512::from(j).saturating_mul(w_p).saturating_add(u)) / k_wide;
        while let Some((_, w)) = ordered.get(i) {
            if pos < start.saturating_add(*w) {
                break;
            }
            start = start.saturating_add(*w);
            i += 1;
        }
        if let Some((lock, _)) = ordered.get(i) {
            out.push(*lock);
        }
    }
    out
}

/// What each of `k` points pays, in point order: `floor(P_pot (j + 1) / k) − floor(P_pot j / k)` (§6.4).
fn point_amounts(k: u64, p_pot: u64) -> impl Iterator<Item = u64> {
    let p = u128::from(p_pot);
    let kk = u128::from(k.max(1));
    (0..u128::from(k)).map(move |j| {
        let pay = (p * (j + 1) / kk) - (p * j / kk);
        u64::try_from(pay).unwrap_or(u64::MAX)
    })
}

/// The `k` points of §6.4 with offset `u < W_p`: each point's lock and amount, in point order; nothing for `k = 0` or
/// an empty pot.
pub fn draw(ordered: &[(PayoutLock, U512)], k: u64, p_pot: u64, u: U512) -> Vec<(PayoutLock, u64)> {
    points(ordered, k, u)
        .into_iter()
        .zip(point_amounts(k, p_pot))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(i: u8) -> PayoutLock {
        PayoutLock::new(1, [i; 32]).unwrap_or_else(|| unreachable!())
    }

    #[test]
    fn credits_of_a_share_with_an_uncle() {
        let c = share_credits(
            lock(1),
            U256::from(100u8),
            &[(lock(2), U256::from(12u8))],
            5,
        );
        assert_eq!(
            c,
            vec![
                (lock(1), U256::from(100u8)),
                (lock(2), U256::from(10u8)),
                (lock(1), U256::from(2u8))
            ]
        );
    }

    #[test]
    fn a_window_forgets_a_lock_it_no_longer_credits() {
        let mut w = Window::new();
        w.add(&[(lock(1), U256::from(5u8))]);
        assert_eq!(w.remove(&[(lock(1), U256::from(5u8))]), Ok(()));
        assert!(w.credits().is_empty());
        assert_eq!(
            w.remove(&[(lock(1), U256::from(1u8))]),
            Err(SplitError::Underflow)
        );
    }
}
