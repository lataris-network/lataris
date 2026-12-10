//! Coin selection: branch-and-bound for a changeless match, single random draw with change as the
//! fallback, largest-first as the last resort. All arithmetic is exact integer arithmetic on
//! base units and weight units; the fee of the result is checked against the real weight.

use crate::error::{Result, WalletError};

/// A spendable output offered to the selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Value in base units.
    pub value: u64,
    /// Weight its signed input adds to the transaction.
    pub weight: u64,
}

/// What must be paid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Sum of the payment outputs.
    pub amount: u64,
    /// Weight of the transaction with its payment outputs and no inputs.
    pub base_weight: u64,
    /// Weight a change output adds.
    pub change_weight: u64,
    /// Weight of later spending that change output.
    pub change_spend_weight: u64,
    /// Fee rate in units per vbyte.
    pub fee_rate: u64,
    /// Smallest change worth creating (the dust limit, [POL-3]).
    pub min_change: u64,
    /// Value of inputs chosen beforehand that every selection spends (coin control);
    /// their weight is part of `base_weight`.
    pub preset: u64,
}

/// A selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    /// Indexes into the candidate list.
    pub inputs: Vec<usize>,
    /// Fee paid.
    pub fee: u64,
    /// Change value (0: no change output).
    pub change: u64,
    /// Which algorithm found it.
    pub algorithm: &'static str,
}

/// Most candidates branch-and-bound looks at (the largest by effective value).
const BNB_MAX_CANDIDATES: usize = 2_000;
/// Branch-and-bound gives up after this many steps.
const BNB_MAX_TRIES: u32 = 100_000;

/// Fee for `weight` at `rate`: `ceil(weight / 4) * rate`.
pub fn fee_for(weight: u64, rate: u64) -> u64 {
    weight.div_ceil(4).saturating_mul(rate)
}

/// The exact outcome of spending `inputs`, with or without change.
fn evaluate(
    c: &[Candidate],
    inputs: &[usize],
    t: &Target,
    with_change: bool,
) -> Option<(u64, u64)> {
    let value: u64 = inputs
        .iter()
        .filter_map(|i| c.get(*i))
        .try_fold(t.preset, |a, x| a.checked_add(x.value))?;
    let weight = inputs
        .iter()
        .filter_map(|i| c.get(*i))
        .try_fold(t.base_weight, |a, x| a.checked_add(x.weight))?;
    let available = value.checked_sub(t.amount)?;
    if with_change {
        let fee = fee_for(weight.checked_add(t.change_weight)?, t.fee_rate);
        let change = available.checked_sub(fee)?;
        (change >= t.min_change).then_some((fee, change))
    } else {
        let fee = fee_for(weight, t.fee_rate);
        // Without change, everything left over is fee.
        (available >= fee).then_some((available, 0))
    }
}

/// Effective value × 4 (value minus the cost of spending it, in quarter units).
fn eff4(x: &Candidate, rate: u64) -> i128 {
    4 * i128::from(x.value) - i128::from(rate) * i128::from(x.weight)
}

struct Bnb<'a> {
    candidates: &'a [Candidate],
    target: &'a Target,
    effs: &'a [(usize, i128)],
    need: i128,
    upper: i128,
    tries: u32,
    chosen: Vec<bool>,
    best: Option<(i128, Vec<usize>)>,
}

impl Bnb<'_> {
    fn dfs(&mut self, i: usize, current: i128, remaining: i128) {
        if current > self.upper || self.tries >= BNB_MAX_TRIES {
            return;
        }
        self.tries += 1;
        if current >= self.need {
            // The quarter-unit bound ignores rounding the vsize up; confirm with the exact fee.
            let picked: Vec<usize> = self
                .effs
                .iter()
                .zip(&self.chosen)
                .filter(|(_, c)| **c)
                .map(|((idx, _), _)| *idx)
                .collect();
            if evaluate(self.candidates, &picked, self.target, false).is_some() {
                let waste = current - self.need;
                if self.best.as_ref().is_none_or(|(w, _)| waste < *w) {
                    self.best = Some((waste, picked));
                }
                return;
            }
        }
        let Some(&(_, e)) = self.effs.get(i) else {
            return;
        };
        if current + remaining < self.need {
            return;
        }
        if let Some(slot) = self.chosen.get_mut(i) {
            *slot = true;
        }
        self.dfs(i + 1, current + e, remaining - e);
        if let Some(slot) = self.chosen.get_mut(i) {
            *slot = false;
        }
        // Excluding a value equal to an excluded predecessor repeats a branch already explored.
        let duplicate = i > 0
            && self.effs.get(i - 1).is_some_and(|p| p.1 == e)
            && self.chosen.get(i - 1).is_some_and(|c| !c);
        if !duplicate {
            self.dfs(i + 1, current, remaining - e);
        }
    }
}

fn branch_and_bound(c: &[Candidate], t: &Target) -> Option<Vec<usize>> {
    let rate = i128::from(t.fee_rate);
    let mut effs: Vec<(usize, i128)> = c
        .iter()
        .enumerate()
        .map(|(i, x)| (i, eff4(x, t.fee_rate)))
        .filter(|(_, e)| *e > 0)
        .collect();
    effs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    effs.truncate(BNB_MAX_CANDIDATES);
    let need =
        4 * i128::from(t.amount) + rate * i128::from(t.base_weight) - 4 * i128::from(t.preset);
    let cost_of_change = rate * (i128::from(t.change_weight) + i128::from(t.change_spend_weight))
        + 4 * i128::from(t.min_change);
    let remaining = effs.iter().map(|(_, e)| e).sum();
    let mut bnb = Bnb {
        candidates: c,
        target: t,
        effs: &effs,
        need,
        upper: need + cost_of_change,
        tries: 0,
        chosen: vec![false; effs.len()],
        best: None,
    };
    bnb.dfs(0, 0, remaining);
    bnb.best.map(|(_, picked)| picked)
}

/// Choose inputs paying `t.amount` plus the fee. `rng` supplies randomness for the random draw.
pub fn select(c: &[Candidate], t: &Target, rng: &mut dyn FnMut() -> u64) -> Result<Selection> {
    select_inner(c, t, rng, true)
}

/// [`select`] without a changeless result: every selection has a change output. Without change,
/// everything left over goes to the fee, up to the cost of a change output and of spending it
/// later; a caller whose fee cap that would break asks for change instead.
pub fn select_with_change(
    c: &[Candidate],
    t: &Target,
    rng: &mut dyn FnMut() -> u64,
) -> Result<Selection> {
    select_inner(c, t, rng, false)
}

fn select_inner(
    c: &[Candidate],
    t: &Target,
    rng: &mut dyn FnMut() -> u64,
    changeless: bool,
) -> Result<Selection> {
    let without_change = |inputs: &[usize]| {
        if changeless {
            evaluate(c, inputs, t, false)
        } else {
            None
        }
    };
    // Inputs chosen beforehand may pay for everything on their own.
    if t.preset > 0
        && let Some((fee, change)) = evaluate(c, &[], t, true).or_else(|| without_change(&[]))
    {
        return Ok(Selection {
            inputs: Vec::new(),
            fee,
            change,
            algorithm: "preset",
        });
    }
    if changeless
        && let Some(inputs) = branch_and_bound(c, t)
        && let Some((fee, change)) = evaluate(c, &inputs, t, false)
    {
        return Ok(Selection {
            inputs,
            fee,
            change,
            algorithm: "bnb",
        });
    }

    // Single random draw: random order, add until a change output of at least `min_change` fits.
    let mut order: Vec<usize> = (0..c.len())
        .filter(|&i| c.get(i).is_some_and(|x| eff4(x, t.fee_rate) > 0))
        .collect();
    for i in (1..order.len()).rev() {
        let j = usize::try_from(rng() % (i as u64 + 1)).unwrap_or(0);
        order.swap(i, j);
    }
    let mut picked = Vec::new();
    for i in &order {
        picked.push(*i);
        if let Some((fee, change)) = evaluate(c, &picked, t, true) {
            return Ok(Selection {
                inputs: picked,
                fee,
                change,
                algorithm: "srd",
            });
        }
    }

    // Largest first, accepting no change when change would be dust.
    let mut by_value = order;
    by_value.sort_by(|a, b| c.get(*b).map(|x| x.value).cmp(&c.get(*a).map(|x| x.value)));
    let mut picked = Vec::new();
    for i in &by_value {
        picked.push(*i);
        if let Some((fee, change)) =
            evaluate(c, &picked, t, true).or_else(|| without_change(&picked))
        {
            return Ok(Selection {
                inputs: picked,
                fee,
                change,
                algorithm: "largest-first",
            });
        }
    }
    let available = c
        .iter()
        .map(|x| x.value)
        .fold(t.preset, u64::saturating_add);
    let needed = t.amount.saturating_add(fee_for(t.base_weight, t.fee_rate));
    Err(WalletError::InsufficientFunds { needed, available })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use proptest::prelude::*;

    const W: u64 = 5_430; // about one signed P2PQH input
    fn target(amount: u64, rate: u64) -> Target {
        Target {
            amount,
            base_weight: 400,
            change_weight: 172,
            change_spend_weight: W,
            fee_rate: rate,
            min_change: 5_000,
            preset: 0,
        }
    }
    fn cands(values: &[u64]) -> Vec<Candidate> {
        values
            .iter()
            .map(|&value| Candidate { value, weight: W })
            .collect()
    }
    fn rng() -> impl FnMut() -> u64 {
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        }
    }

    fn check(c: &[Candidate], t: &Target, s: &Selection) {
        let value: u64 = s.inputs.iter().map(|i| c[*i].value).sum();
        assert_eq!(value, t.amount + s.fee + s.change, "value conserved");
        let mut weight = t.base_weight + s.inputs.iter().map(|i| c[*i].weight).sum::<u64>();
        if s.change > 0 {
            assert!(s.change >= t.min_change);
            weight += t.change_weight;
        }
        assert!(
            s.fee >= fee_for(weight, t.fee_rate),
            "fee covers the real size"
        );
        let mut uniq = s.inputs.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), s.inputs.len(), "no input twice");
    }

    #[test]
    fn exact_match_avoids_change() {
        let t = target(100_000, 1);
        // Inputs 60,000 and the one that makes the pair cover amount + fee exactly.
        let fee = fee_for(400 + 2 * W, 1);
        let c = cands(&[1_000_000, 60_000, 40_000 + fee, 7_000]);
        let s = select(&c, &t, &mut rng()).unwrap();
        assert_eq!(s.algorithm, "bnb");
        assert_eq!(s.change, 0);
        let mut ins = s.inputs.clone();
        ins.sort_unstable();
        assert_eq!(ins, vec![1, 2]);
        check(&c, &t, &s);
    }

    #[test]
    fn with_change_never_gives_the_leftover_to_the_fee() {
        // One coin 30,000 units above what a changeless payment at 100 units/vB needs: a
        // changeless match, whose fee takes all of it, unless change is asked for.
        let t = target(1_000_000, 100);
        let c = cands(&[1_000_000 + fee_for(400 + W, 100) + 30_000]);
        let s = select(&c, &t, &mut rng()).unwrap();
        assert_eq!((s.algorithm, s.change), ("bnb", 0));
        assert_eq!(s.fee, fee_for(400 + W, 100) + 30_000);
        let s = select_with_change(&c, &t, &mut rng()).unwrap();
        assert!(s.change >= t.min_change, "{s:?}");
        assert_eq!(s.fee, fee_for(400 + W + 172, 100));
        check(&c, &t, &s);
        // Too little for change: no selection at all.
        let tight = cands(&[1_000_000 + fee_for(400 + W, 100) + 100]);
        assert!(select(&tight, &t, &mut rng()).is_ok());
        assert!(matches!(
            select_with_change(&tight, &t, &mut rng()),
            Err(WalletError::InsufficientFunds { .. })
        ));
    }

    #[test]
    fn falls_back_to_change_and_reports_shortfall() {
        let t = target(100_000, 2);
        let c = cands(&[1_000_000, 3_000_000]);
        let s = select(&c, &t, &mut rng()).unwrap();
        assert!(s.change > 0);
        check(&c, &t, &s);
        // Uneconomic inputs (worth less than their own fee) are never used.
        let dust = cands(&[100, 200, 300]);
        assert!(matches!(
            select(&dust, &target(1, 1), &mut rng()),
            Err(WalletError::InsufficientFunds { .. })
        ));
        assert!(matches!(
            select(&c, &target(10_000_000, 1), &mut rng()),
            Err(WalletError::InsufficientFunds { .. })
        ));
    }

    #[test]
    fn preset_inputs_are_always_spent() {
        let preset = 50_000;
        let t = Target {
            base_weight: 400 + W,
            preset,
            ..target(100_000, 1)
        };
        let c = cands(&[1_000_000, 70_000]);
        let s = select(&c, &t, &mut rng()).unwrap();
        let value: u64 = preset + s.inputs.iter().map(|i| c[*i].value).sum::<u64>();
        assert_eq!(value, t.amount + s.fee + s.change, "value conserved");
        assert!(!s.inputs.is_empty(), "the preset alone is not enough");
        // A preset that pays for everything needs no other coin.
        let rich = Target {
            preset: 2_000_000,
            ..t
        };
        let s = select(&c, &rich, &mut rng()).unwrap();
        assert_eq!((s.inputs.len(), s.algorithm), (0, "preset"));
        assert_eq!(2_000_000, rich.amount + s.fee + s.change);
        // With no other candidates ("spend only these"), too little is insufficient.
        assert!(matches!(
            select(&[], &t, &mut rng()),
            Err(WalletError::InsufficientFunds {
                available: 50_000,
                ..
            })
        ));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]
        #[test]
        fn selections_are_always_valid(
            values in prop::collection::vec(1u64..5_000_000, 0..25),
            amount in 5_000u64..20_000_000,
            rate in 1u64..50,
        ) {
            let c = cands(&values);
            let t = target(amount, rate);
            match select(&c, &t, &mut rng()) {
                Ok(s) => check(&c, &t, &s),
                Err(WalletError::InsufficientFunds { .. }) => {
                    // Then even every economic input together can't pay without change.
                    let all: Vec<usize> = (0..c.len()).filter(|&i| eff4(&c[i], rate) > 0).collect();
                    prop_assert!(evaluate(&c, &all, &t, false).is_none());
                }
                Err(e) => prop_assert!(false, "unexpected {e}"),
            }
        }
    }
}
