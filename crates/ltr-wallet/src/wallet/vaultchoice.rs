//! Which coins one spend of a vault takes, and at which fee ([WAL-15]).
//!
//! Without waiting spends that is simple: the coins worth their own fee, largest first, as many as
//! one standard transaction holds. A spend that takes the place of others ([POL-6]) also pays for
//! every transaction it evicts, each once, at a rate above theirs, and evicts at most
//! [`MAX_EVICTED`]. Whoever holds the recovery key decides how many claims there are, what they pay
//! and what is built on them, so the claims are answered one after the other, the most valuable
//! first, and a further one joins the same transaction only while that keeps the others' price
//! ([`Offer::join`]). Claims with a transaction built on several of them can each cost more than
//! their coin holds and still be worth answering together: where one alone is not, those that share
//! what it evicts are weighed with it ([`Offer::worth`]). What stays out is counted: the same
//! action again goes on with it.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};

use ltr_primitives::{Amount, OutPoint, Txid};

use super::bump_fee;
use super::treevaults::{VaultAction, VaultCoin};
use crate::coinselect::fee_for;
use crate::error::{Result, WalletError};
use crate::fees::FeeLimits;
use crate::savings::MAX_STANDARD_WEIGHT;

/// The most transactions one replacement may evict ([POL-6] (c)).
pub const MAX_EVICTED: usize = 100;

/// The most fee rates tried for spends that are weighed together.
const MAX_RATES: usize = 8;

/// An unconfirmed transaction, as a replacement that evicts it pays for it ([POL-6]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unconfirmed {
    /// Its fee (units).
    pub fee: u64,
    /// Its virtual size (vB).
    pub vsize: u64,
}

/// What a replacement of one unconfirmed transaction evicts, by id: the transaction itself and
/// everything built on it. Two of them can have a transaction in common, which a replacement of
/// both pays for once.
pub type Evicted = HashMap<Txid, Unconfirmed>;

/// A spend of a vault that waits for a block and can be replaced ([POL-6]).
pub(super) struct WaitingSpend {
    pub(super) txid: Txid,
    /// The confirmed vault coins it spends.
    pub(super) coins: Vec<VaultCoin>,
    /// What replacing it evicts.
    pub(super) evicted: Evicted,
    /// Whether it is a claim: it spends one of them on the recovery key's branch.
    pub(super) claim: bool,
    /// Whether it pays the vault itself.
    pub(super) pays_vault: bool,
}

impl WaitingSpend {
    /// Whether it already does what `action` asks for: a renewal need not take the place of a
    /// renewal while something else waits.
    fn does(&self, action: VaultAction) -> bool {
        match action {
            VaultAction::Claim => true,
            VaultAction::Renew => !self.claim && self.pays_vault,
            VaultAction::Close => !self.claim && !self.pays_vault,
        }
    }

    /// Its own fee rate (units/vB, rounded up): a replacement pays a higher one.
    fn rate(&self) -> u64 {
        let own = self.evicted.get(&self.txid).copied().unwrap_or_default();
        own.fee.div_ceil(own.vsize.max(1))
    }

    fn value(&self) -> u64 {
        value_of(&self.coins)
    }

    fn shares_a_coin_with(&self, other: &Self) -> bool {
        self.coins
            .iter()
            .any(|c| other.coins.iter().any(|o| o.outpoint == c.outpoint))
    }
}

fn value_of(coins: &[VaultCoin]) -> u64 {
    coins
        .iter()
        .fold(0, |sum: u64, c| sum.saturating_add(c.value.units()))
}

fn fees_of<'a>(txs: impl Iterator<Item = &'a Unconfirmed>) -> u64 {
    txs.fold(0, |sum: u64, t| sum.saturating_add(t.fee))
}

/// The coins of one spend, and what it costs.
#[derive(Debug, Default)]
pub(super) struct Choice {
    /// Largest first; the coins a claim takes come before the others.
    pub(super) coins: Vec<VaultCoin>,
    /// Coins worth their fee that it does not take.
    pub(super) left: usize,
    /// Coins worth less than the fee of taking them.
    pub(super) uneconomic: usize,
    /// Waiting claims it does not take the place of, though another spend could.
    pub(super) claims_left: usize,
    /// Waiting claims that cost more to replace than their coins are worth, however it is done.
    pub(super) claims_too_dear: usize,
    /// The spends it takes the place of, as places in [`Offer::waits`].
    pub(super) replaces: Vec<usize>,
    /// Everything it evicts.
    evicts: Evicted,
    /// Units/vB.
    pub(super) rate: u64,
    /// The signed weight.
    pub(super) weight: u64,
    pub(super) total: Amount,
    pub(super) fee: Amount,
}

impl Choice {
    /// What is left of its coins after its fee (units); below zero where it costs more.
    fn leaves(&self) -> i128 {
        i128::from(self.total.units()) - i128::from(self.fee.units())
    }
}

/// What a spend can be made of.
pub(super) struct Offer<'a> {
    pub(super) action: VaultAction,
    /// The coins no waiting spend takes, oldest first.
    pub(super) free: &'a [VaultCoin],
    /// The spends that may be replaced, each with a coin that can be spent now.
    pub(super) waits: &'a [WaitingSpend],
    /// The fee rate asked for (units/vB).
    pub(super) rate: u64,
    pub(super) limits: Option<FeeLimits>,
    /// The smallest output it may pay (units).
    pub(super) dust: u64,
    /// The signed weight of a spend of that many coins: all coins of a vault weigh the same.
    pub(super) weigh: &'a dyn Fn(usize) -> Result<u64>,
}

/// Spends that have to be replaced together, because each takes a coin of another, as places in
/// [`Offer::waits`].
type Family = Vec<usize>;

/// Families that are weighed together, each with its coins.
#[derive(Default)]
struct Pool<'f> {
    families: Vec<(&'f Family, Vec<VaultCoin>)>,
    /// What replacing them evicts besides, each transaction once, with its fee.
    costs: Vec<(Txid, u64)>,
}

fn takes_place_of(c: Option<&Choice>, family: &Family) -> bool {
    c.is_some_and(|c| family.iter().any(|i| c.replaces.contains(i)))
}

impl Offer<'_> {
    /// Choose. What is chosen may still leave less than the dust limit or cost more than the
    /// limits allow: then nothing cheaper would keep the most valuable coins, and the caller says
    /// so.
    pub(super) fn choose(&self) -> Result<Choice> {
        let mut order: Vec<usize> = (0..self.waits.len()).collect();
        order.sort_by_key(|i| {
            self.waits
                .get(*i)
                .map(|w| (Reverse(w.claim), Reverse(w.value()), w.txid))
        });
        let (does, other): (Vec<usize>, Vec<usize>) = order
            .iter()
            .copied()
            .partition(|i| self.waits.get(*i).is_some_and(|w| w.does(self.action)));
        // What stays out, whatever is chosen.
        let mut out = Choice::default();
        if let Some(best) = self.gather(&other, &mut out)? {
            let c = self.with_free(best, &mut out, false)?;
            return Ok(counted(c, &out));
        }
        if let Some(best) = self.gather(&does, &mut out)? {
            let c = self.with_free(best, &mut out, true)?;
            return Ok(counted(c, &out));
        }
        if !self.free.is_empty() {
            let c = self.price(&[], self.free, &Evicted::new())?;
            return Ok(counted(c, &out));
        }
        match order.first() {
            Some(first) => self.price(&self.family(*first), &[], &Evicted::new()),
            None => Err(WalletError::Invalid("no coins to spend".into())),
        }
    }

    /// The spends among `group`, in its order, that one replacement answers together.
    fn gather(&self, group: &[usize], out: &mut Choice) -> Result<Option<Choice>> {
        let mut families: Vec<Family> = Vec::new();
        let mut placed: HashSet<usize> = HashSet::new();
        for i in group {
            if !placed.contains(i) {
                let family = self.family(*i);
                placed.extend(&family);
                families.push(family);
            }
        }
        let company = self.companies(&families);
        let mut best: Option<Choice> = None;
        let mut weighed: HashSet<usize> = HashSet::new();
        // What did not fit with the others at first may do so once those that share its
        // descendants are answered.
        let mut again = true;
        while std::mem::take(&mut again) {
            for (family, number) in families.iter().zip(&company) {
                if takes_place_of(best.as_ref(), family) {
                    continue;
                }
                if let Some(c) = self.join(best.as_ref(), family, &[])? {
                    best = Some(c);
                    continue;
                }
                let gone = best.as_ref().map(|b| &b.evicts);
                if family.iter().all(|i| weighed.contains(i))
                    || self.works(&self.price(family, &[], gone.unwrap_or(&Evicted::new()))?)
                {
                    continue;
                }
                let near: Vec<&Family> = (families.iter().zip(&company))
                    .filter(|(f, n)| *n == number && *f != family)
                    .map(|(f, _)| f)
                    .filter(|f| !takes_place_of(best.as_ref(), f))
                    .collect();
                let pool = self.pool(best.as_ref(), &Evicted::new(), family, &near)?;
                weighed.extend(pool.families.iter().flat_map(|(f, _)| f.iter()));
                let set = self.worth(best.as_ref(), &Evicted::new(), &pool)?;
                if !set.is_empty()
                    && let Some(c) = self.join(best.as_ref(), &set, &[])?
                {
                    best = Some(c);
                    again = true;
                }
            }
        }
        families.retain(|f| !takes_place_of(best.as_ref(), f));
        self.count_left(&families, best.as_ref(), out)?;
        Ok(best)
    }

    /// Count the `families` that stay out: in `left` and `claims_left` those that spends after
    /// `best` can still answer, in `claims_too_dear` and `uneconomic` the others.
    fn count_left(
        &self,
        families: &[Family],
        best: Option<&Choice>,
        out: &mut Choice,
    ) -> Result<()> {
        let mut gone = best.map_or_else(Evicted::new, |b| b.evicts.clone());
        let claims = |set: &[usize]| {
            set.iter()
                .filter(|i| self.waits.get(**i).is_some_and(|w| w.claim))
                .count()
        };
        let company = self.companies(families);
        let mut open: Vec<(&Family, usize)> = families.iter().zip(company).collect();
        // Weighed together, to no avail.
        let mut weighed: HashSet<usize> = HashSet::new();
        while let Some((family, number)) = open.first().copied() {
            let mut set = family.clone();
            let mut c = self.price(&set, &[], &gone)?;
            if !self.works(&c) && !family.iter().all(|i| weighed.contains(i)) {
                let near: Vec<&Family> = (open.iter().skip(1))
                    .filter(|(_, n)| *n == number)
                    .map(|(f, _)| *f)
                    .collect();
                let pool = self.pool(None, &gone, family, &near)?;
                let more = self.worth(None, &gone, &pool)?;
                if more.is_empty() {
                    weighed.extend(pool.families.iter().flat_map(|(f, _)| f.iter()));
                } else {
                    c = self.price(&more, &[], &gone)?;
                    set = more;
                }
            }
            if self.works(&c) {
                out.left += c.coins.len() + c.left + c.uneconomic;
                out.claims_left += claims(&set);
                gone.extend(c.evicts);
                open.retain(|(f, _)| !f.iter().any(|i| set.contains(i)));
            } else {
                match claims(family) {
                    0 => out.uneconomic += self.coins_of(family).len(),
                    n => out.claims_too_dear += n,
                }
                open.remove(0);
            }
        }
        Ok(())
    }

    /// `best` with the coins no waiting spend takes, or without them where they would raise its
    /// price. When what it replaces already does what is asked (`again`), coins that found no place
    /// go first, on their own: they are what is still to do.
    fn with_free(&self, best: Choice, out: &mut Choice, again: bool) -> Result<Choice> {
        if self.free.is_empty() {
            return Ok(best);
        }
        if let Some(c) = self.join(Some(&best), &[], self.free)? {
            return Ok(c);
        }
        let alone = self.price(&[], self.free, &Evicted::new())?;
        let works = self.works(&alone);
        if works && again {
            return Ok(alone);
        }
        out.left += alone.left;
        out.uneconomic += alone.uneconomic;
        if works {
            out.left += alone.coins.len();
        } else {
            out.uneconomic += alone.coins.len();
        }
        Ok(best)
    }

    /// `best` with more: the spends `add` replaced too, and the coins `free`. `None` when they do
    /// not fit, when they cost more than they bring, and when taking them along would make the rest
    /// dearer than a second spend after it is, by more than a hundredth of what they bring, or bring
    /// a fee within the limits above them: a claim of a small coin at a high rate must not set the
    /// price of the large one. Without a `best`, `add` on its own if that can be done.
    fn join(
        &self,
        best: Option<&Choice>,
        add: &[usize],
        free: &[VaultCoin],
    ) -> Result<Option<Choice>> {
        let mut set = best.map_or_else(Vec::new, |b| b.replaces.clone());
        set.extend(add);
        let both = self.price(&set, free, &Evicted::new())?;
        if both.evicts.len() > MAX_EVICTED || !self.works(&both) {
            return Ok(None);
        }
        let Some(best) = best else {
            return Ok(Some(both));
        };
        let later = self.price(add, free, &best.evicts)?;
        let brings = both.total.units().saturating_sub(best.total.units());
        let costs = both.fee.units().saturating_sub(best.fee.units());
        let fits = brings > costs
            && costs.saturating_sub(later.fee.units()) <= brings / 100
            && (self.within(&both) || !self.within(best));
        Ok(fits.then_some(both))
    }

    /// `seed` and as many of the families `near` it as one spend can take the place of beside
    /// `best`, those that add the most to it first; `gone` is evicted before.
    fn pool<'f>(
        &self,
        best: Option<&Choice>,
        gone: &Evicted,
        seed: &'f Family,
        near: &[&'f Family],
    ) -> Result<Pool<'f>> {
        let mut pool = Pool::default();
        if near.is_empty() {
            return Ok(pool);
        }
        let before = |id: &Txid| best.is_some_and(|b| b.evicts.contains_key(id));
        // Each with what replacing it evicts besides, and what it then adds.
        let with = |family: &'f Family| {
            let takes = self.coins_of(family);
            let mut evicts = self.evicted(family, gone);
            evicts.retain(|id, _| !before(id));
            let costs = fees_of(evicts.values());
            let adds = i128::from(value_of(&takes)) - i128::from(costs);
            (family, takes, evicts, adds)
        };
        let mut coins = best.map_or(0, |b| b.coins.len());
        let mut count = best.map_or(0, |b| b.evicts.len());
        let mut open: Vec<_> = near.iter().map(|f| with(f)).collect();
        let mut next = Some(with(seed));
        while let Some((family, takes, evicts, _)) = next {
            coins += takes.len();
            count += evicts.len();
            pool.families.push((family, takes));
            for (_, _, besides, adds) in &mut open {
                for (id, t) in &evicts {
                    if besides.remove(id).is_some() {
                        *adds += i128::from(t.fee);
                    }
                }
            }
            pool.costs.extend(evicts.iter().map(|(id, t)| (*id, t.fee)));
            let mut fitting = Vec::with_capacity(open.len());
            for o in open {
                if count + o.2.len() <= MAX_EVICTED
                    && (self.weigh)(coins + o.1.len())? <= MAX_STANDARD_WEIGHT
                {
                    fitting.push(o);
                }
            }
            open = fitting;
            let most = (0..open.len()).max_by_key(|i| (open.get(*i).map(|o| o.3), Reverse(*i)));
            next = most.map(|i| open.swap_remove(i));
        }
        Ok(pool)
    }

    /// Of `pool`, the spends that leave the most when one spend takes the place of them all, beside
    /// those of `best` and with `gone` evicted before; none when that cannot be done.
    ///
    /// The fee is the higher of two: the spend's own weight at a rate above all it replaces, and
    /// what it evicts paid once with its own size on top. For the rates that one of them can set
    /// (some of them, where there are many), [`most_left`] says which are worth it by the one, by
    /// the other and by the mean of both, and the best of these at its real price is taken.
    fn worth(&self, best: Option<&Choice>, gone: &Evicted, pool: &Pool<'_>) -> Result<Vec<usize>> {
        let place: HashMap<Txid, usize> = (pool.costs.iter().enumerate())
            .map(|(at, (id, _))| (*id, at))
            .collect();
        let rate_of = |f: &Family| {
            let waits = f.iter().filter_map(|i| self.waits.get(*i));
            waits.map(WaitingSpend::rate).max().unwrap_or(0)
        };
        let mut rates: Vec<u64> = pool.families.iter().map(|(f, _)| rate_of(f)).collect();
        rates.sort_unstable_by_key(|r| Reverse(*r));
        rates.dedup();
        let every = rates.len().div_ceil(MAX_RATES).max(1);
        let per_input = self.per_input()?;
        let mut most: Option<(i128, Vec<usize>)> = None;
        for top in rates.into_iter().step_by(every) {
            let rate = self.rate.max(top.saturating_add(1));
            // Each with its value, the fee of its weight at that rate, and that of its size.
            let mut some = Vec::with_capacity(pool.families.len());
            let mut needs = Vec::with_capacity(pool.families.len());
            for (f, coins) in pool.families.iter().filter(|(f, _)| rate_of(f) <= top) {
                let n = u64::try_from(coins.len()).unwrap_or(u64::MAX);
                let weight = per_input.saturating_mul(n);
                let value = value_of(coins);
                some.push((f, value, fee_for(weight, rate), fee_for(weight, 1)));
                let evicted = self.evicted(f, gone);
                needs.push(
                    evicted
                        .keys()
                        .filter_map(|id| place.get(id).copied())
                        .collect(),
                );
            }
            for halves in 0..=2_u64 {
                let brings: Vec<u64> = (some.iter())
                    .map(|(_, value, weight, size)| {
                        let pays = (halves.saturating_mul(*weight))
                            .saturating_add((2 - halves).saturating_mul(*size));
                        value.saturating_mul(2).saturating_sub(pays)
                    })
                    .collect();
                let costs: Vec<u64> = (pool.costs.iter())
                    .map(|(_, fee)| fee.saturating_mul(2 - halves))
                    .collect();
                let keep = most_left(&brings, &needs, &costs);
                let set: Vec<usize> = (some.iter().zip(keep))
                    .filter(|(_, keep)| *keep)
                    .flat_map(|((f, ..), _)| f.iter().copied())
                    .collect();
                if set.is_empty() {
                    continue;
                }
                let mut together = best.map_or_else(Vec::new, |b| b.replaces.clone());
                together.extend(&set);
                let c = self.price(&together, &[], gone)?;
                if self.works(&c) && most.as_ref().is_none_or(|(m, _)| c.leaves() > *m) {
                    most = Some((c.leaves(), set));
                }
            }
        }
        Ok(most.map_or_else(Vec::new, |(_, set)| set))
    }

    /// For each of `families` the number of its company: two families are in one when both evict a
    /// transaction, or both share one with a third, and so on.
    fn companies(&self, families: &[Family]) -> Vec<usize> {
        let mut company: Vec<usize> = (0..families.len()).collect();
        let first = |company: &[usize], mut at: usize| {
            while let Some(up) = company.get(at).copied().filter(|up| *up != at) {
                at = up;
            }
            at
        };
        let mut seen: HashMap<Txid, usize> = HashMap::new();
        for (n, family) in families.iter().enumerate() {
            for id in self.evicted(family, &Evicted::new()).into_keys() {
                let other = *seen.entry(id).or_insert(n);
                let (a, b) = (first(&company, other), first(&company, n));
                if let Some(c) = company.get_mut(a.max(b)) {
                    *c = a.min(b);
                }
            }
        }
        (0..families.len()).map(|n| first(&company, n)).collect()
    }

    /// The most valuable coins of the spends `set` and of `free` that one transaction takes, and
    /// what taking the place of `set` costs once `gone` is evicted.
    fn price(&self, set: &[usize], free: &[VaultCoin], gone: &Evicted) -> Result<Choice> {
        let mut set = set.to_vec();
        set.sort_unstable();
        set.dedup();
        let waits = || set.iter().filter_map(|i| self.waits.get(*i));
        let mut coins = self.coins_of(&set);
        let mut known: HashSet<OutPoint> = coins.iter().map(|c| c.outpoint).collect();
        coins.extend(free.iter().filter(|c| known.insert(c.outpoint)).cloned());
        let above = waits()
            .filter(|w| !gone.contains_key(&w.txid))
            .map(|w| w.rate().saturating_add(1))
            .max();
        let rate = self.rate.max(above.unwrap_or(0));
        // The coins a claim takes come first: the others are not on their way out.
        let claimed: HashSet<OutPoint> = waits()
            .filter(|w| w.claim && self.action != VaultAction::Claim)
            .flat_map(|w| w.coins.iter().map(|c| c.outpoint))
            .collect();
        let (coins, left, uneconomic) = self.select(coins, rate, &claimed)?;
        let total = Amount::checked_sum(coins.iter().map(|c| c.value))
            .ok_or_else(|| WalletError::Invalid("vault total overflows".into()))?;
        let weight = (self.weigh)(coins.len())?;
        let evicts = self.evicted(&set, gone);
        let fee = if evicts.is_empty() {
            fee_for(weight, rate)
        } else {
            let fees = fees_of(evicts.values());
            bump_fee(weight, rate, fees).max(above_all(&evicts, fees, weight))
        };
        Ok(Choice {
            coins,
            left,
            uneconomic,
            claims_left: 0,
            claims_too_dear: 0,
            replaces: set,
            evicts,
            rate,
            weight,
            total,
            fee: Amount::from_units(fee),
        })
    }

    /// The waiting spend at `i` with every other one that takes a coin of it: replacing one
    /// replaces them all.
    fn family(&self, i: usize) -> Family {
        let mut family = vec![i];
        let mut at = 0;
        while let Some(w) = family.get(at).and_then(|i| self.waits.get(*i)) {
            for (j, other) in self.waits.iter().enumerate() {
                if !family.contains(&j) && w.shares_a_coin_with(other) {
                    family.push(j);
                }
            }
            at += 1;
        }
        family
    }

    /// The coins of the spends `set`, each once: two spends share one when the wallet has not yet
    /// seen which of them the node keeps.
    fn coins_of(&self, set: &[usize]) -> Vec<VaultCoin> {
        let mut known: HashSet<OutPoint> = HashSet::new();
        set.iter()
            .filter_map(|i| self.waits.get(*i))
            .flat_map(|w| &w.coins)
            .filter(|c| known.insert(c.outpoint))
            .cloned()
            .collect()
    }

    /// What replacing the spends `set` evicts, each transaction once, without what is `gone`.
    fn evicted(&self, set: &[usize], gone: &Evicted) -> Evicted {
        set.iter()
            .filter_map(|i| self.waits.get(*i))
            .flat_map(|w| &w.evicted)
            .filter(|(id, _)| !gone.contains_key(id))
            .map(|(id, t)| (*id, *t))
            .collect()
    }

    /// Whether `c` leaves an output worth paying and takes a coin of every spend it replaces.
    fn works(&self, c: &Choice) -> bool {
        let takes: HashSet<OutPoint> = c.coins.iter().map(|c| c.outpoint).collect();
        c.leaves() >= i128::from(self.dust)
            && c.replaces.iter().all(|i| {
                self.waits
                    .get(*i)
                    .is_some_and(|w| w.coins.iter().any(|coin| takes.contains(&coin.outpoint)))
            })
    }

    fn within(&self, c: &Choice) -> bool {
        self.limits
            .is_none_or(|l| l.exceeded(c.fee, c.weight.div_ceil(4)).is_none())
    }

    /// The weight one more coin adds.
    fn per_input(&self) -> Result<u64> {
        Ok((self.weigh)(2)?.saturating_sub((self.weigh)(1)?).max(1))
    }

    /// Choose the coins of a vault spend from `eligible` (oldest first): the coins worth more than
    /// their own input's fee at `rate`, those that are `first` before the others and each largest
    /// first, as many as keep the signed spend within [`MAX_STANDARD_WEIGHT`]. Returns the coins,
    /// how many worth spending did not fit, and how many were left out as worth less than their
    /// fee. With no coin worth its fee, the largest one alone (the spend's own dust check then
    /// refuses it).
    fn select(
        &self,
        eligible: Vec<VaultCoin>,
        rate: u64,
        first: &HashSet<OutPoint>,
    ) -> Result<(Vec<VaultCoin>, usize, usize)> {
        let per_input = self.per_input()?;
        let input_fee = fee_for(per_input, rate);
        let (mut worth, dust): (Vec<VaultCoin>, Vec<VaultCoin>) = eligible
            .into_iter()
            .partition(|c| c.value.units() > input_fee);
        let uneconomic = dust.len();
        if worth.is_empty() {
            let largest = dust.into_iter().max_by_key(|c| c.value);
            return Ok((
                largest.into_iter().collect(),
                0,
                uneconomic.saturating_sub(1),
            ));
        }
        // Stable: equal values stay oldest first.
        worth.sort_by_key(|c| (Reverse(first.contains(&c.outpoint)), Reverse(c.value)));
        let room = MAX_STANDARD_WEIGHT.saturating_sub((self.weigh)(1)?) / per_input;
        let mut n = worth.len().min(
            usize::try_from(room)
                .unwrap_or(usize::MAX)
                .saturating_add(1),
        );
        while n > 1 && (self.weigh)(n)? > MAX_STANDARD_WEIGHT {
            n -= 1;
        }
        let left = worth.len() - n;
        worth.truncate(n);
        Ok((worth, left, uneconomic))
    }
}

/// The least fee of a spend of `weight` whose rate is higher than that of all of `evicts` together,
/// which pay `fees` ([POL-6] (a)). It decides only for a spend larger than what it evicts.
fn above_all(evicts: &Evicted, fees: u64, weight: u64) -> u64 {
    let vsize = evicts
        .values()
        .fold(0, |sum: u64, t| sum.saturating_add(t.vsize));
    let fee = u128::from(fees) * u128::from(weight.div_ceil(4)) / u128::from(vsize.max(1)) + 1;
    u64::try_from(fee).unwrap_or(u64::MAX)
}

/// `c` with what `out` counts as left out.
fn counted(mut c: Choice, out: &Choice) -> Choice {
    c.left += out.left;
    c.uneconomic += out.uneconomic;
    c.claims_left += out.claims_left;
    c.claims_too_dear += out.claims_too_dear;
    c
}

/// Which offers to take so that the most is left, where the one at `i` brings `brings[i]` and needs
/// the costs `needs[i]` (places in `costs`), and a cost is paid once however many need it. That is a
/// minimum cut: as much as can flow from what the offers bring into the costs they need is spent,
/// and an offer is worth taking when some of what it brings, or of what another brings that shares
/// its costs, finds no cost left to pay.
fn most_left(brings: &[u64], needs: &[Vec<usize>], costs: &[u64]) -> Vec<bool> {
    #[derive(Clone, Copy)]
    enum At {
        Offer(usize),
        Cost(usize),
    }
    let mut rest = brings.to_vec();
    let mut open = costs.to_vec();
    // What each cost has got from each offer.
    let mut paid: Vec<HashMap<usize, u64>> = vec![HashMap::new(); costs.len()];
    loop {
        // Where the search came from, by offer and by cost.
        let mut offers: Vec<Option<Option<usize>>> =
            (rest.iter()).map(|r| (*r > 0).then_some(None)).collect();
        let mut from: Vec<Option<usize>> = vec![None; costs.len()];
        let mut queue: VecDeque<At> = (0..rest.len())
            .filter(|i| offers.get(*i).is_some_and(Option::is_some))
            .map(At::Offer)
            .collect();
        let mut end = None;
        while let Some(at) = queue.pop_front() {
            match at {
                At::Offer(i) => {
                    for c in needs.get(i).into_iter().flatten() {
                        if let Some(seen @ None) = from.get_mut(*c) {
                            *seen = Some(i);
                            queue.push_back(At::Cost(*c));
                        }
                    }
                }
                At::Cost(c) if open.get(c).is_some_and(|o| *o > 0) => {
                    end = Some(c);
                    break;
                }
                At::Cost(c) => {
                    for i in paid.get(c).into_iter().flat_map(HashMap::keys) {
                        if let Some(seen @ None) = offers.get_mut(*i) {
                            *seen = Some(Some(c));
                            queue.push_back(At::Offer(*i));
                        }
                    }
                }
            }
        }
        let Some(end) = end else {
            return offers.iter().map(Option::is_some).collect();
        };
        // The way back: each cost with the offer that pays it, and the cost that offer paid before.
        let mut way: Vec<(usize, usize, Option<usize>)> = Vec::new();
        let mut cost = Some(end);
        while let Some(c) = cost {
            let Some(i) = from.get(c).copied().flatten() else {
                break;
            };
            cost = offers.get(i).copied().flatten().flatten();
            way.push((c, i, cost));
        }
        let start = way.last().map_or(0, |(_, i, _)| *i);
        let had = |c: usize, i: usize| paid.get(c).and_then(|p| p.get(&i)).copied().unwrap_or(0);
        let flow = way
            .iter()
            .filter_map(|(_, i, before)| before.map(|c| had(c, *i)))
            .chain([rest.get(start).copied().unwrap_or(0)])
            .chain([open.get(end).copied().unwrap_or(0)])
            .min()
            .unwrap_or(0);
        for (c, i, before) in way {
            if let Some(p) = paid.get_mut(c) {
                *p.entry(i).or_default() += flow;
            }
            if let Some(p) = before.and_then(|c| paid.get_mut(c)) {
                let now = p.get(&i).copied().unwrap_or(0).saturating_sub(flow);
                if now == 0 {
                    p.remove(&i);
                } else {
                    p.insert(i, now);
                }
            }
        }
        if let Some(r) = rest.get_mut(start) {
            *r -= flow;
        }
        if let Some(o) = open.get_mut(end) {
            *o -= flow;
        }
    }
}

#[cfg(test)]
mod tests {
    // covers: [WAL-15] [POL-6]
    #![allow(
        clippy::unwrap_used,
        clippy::unnecessary_wraps,
        clippy::indexing_slicing
    )]
    use ltr_crypto::hash::Hash256;

    use super::*;

    /// The size of a claim of one coin (vB).
    const VSIZE: u64 = 1_400;

    fn id(n: u8, m: u8) -> Txid {
        let mut b = [n; 32];
        b[31] = m;
        Txid(Hash256::from_bytes(b))
    }

    fn coin(n: u8, value: u64) -> VaultCoin {
        VaultCoin {
            root: Hash256::from_bytes([1; 32]),
            outpoint: OutPoint::new(id(n, n), 0),
            value: Amount::from_units(value),
            height: Some(10),
            matures_from: None,
        }
    }

    fn coins(ids: std::ops::Range<u8>, value: u64) -> Vec<VaultCoin> {
        ids.map(|n| coin(n, value)).collect()
    }

    /// A claim at `rate` with `count - 1` transactions of its own built on it that pay nothing.
    fn claim(n: u8, coins: Vec<VaultCoin>, rate: u64, count: u8) -> WaitingSpend {
        let vsize = VSIZE * coins.len() as u64;
        let fee = rate * vsize;
        let own = (id(n, 0), Unconfirmed { fee, vsize });
        let built_on = (1..count).map(|m| (id(n, m), Unconfirmed::default()));
        WaitingSpend {
            txid: id(n, 0),
            evicted: built_on.chain([own]).collect(),
            coins,
            claim: true,
            pays_vault: false,
        }
    }

    fn renewal(n: u8, coins: Vec<VaultCoin>, rate: u64) -> WaitingSpend {
        WaitingSpend {
            claim: false,
            pays_vault: true,
            ..claim(n, coins, rate, 1)
        }
    }

    /// One transaction that pays `fee`, built on each of `parents`.
    fn child(n: u8, parents: &mut [WaitingSpend], fee: u64) {
        for w in parents {
            w.evicted
                .insert(id(n, 1), Unconfirmed { fee, vsize: 1_000 });
        }
    }

    /// As a vault's spends weigh: some 1,400 vB for each coin.
    fn weigh(coins: usize) -> Result<u64> {
        Ok(200 + 4 * VSIZE * coins as u64)
    }

    fn offer<'a>(free: &'a [VaultCoin], waits: &'a [WaitingSpend]) -> Offer<'a> {
        Offer {
            action: VaultAction::Renew,
            free,
            waits,
            rate: 2,
            limits: Some(FeeLimits::default()),
            dust: 5_000,
            weigh: &weigh,
        }
    }

    fn renew(free: &[VaultCoin], waits: &[WaitingSpend]) -> Choice {
        offer(free, waits).choose().unwrap()
    }

    /// What it leaves to the claims, one way or the other.
    fn stays(c: &Choice) -> (usize, usize) {
        (c.claims_left, c.claims_too_dear)
    }

    #[test]
    fn a_replacement_evicts_no_more_than_the_node_allows() {
        let waits = |counts: [u8; 3]| {
            [
                claim(1, coins(1..2, 9_000_000), 3, counts[0]),
                claim(2, coins(2..3, 8_000_000), 3, counts[1]),
                claim(3, coins(3..4, 7_000_000), 3, counts[2]),
            ]
        };
        let all = renew(&[], &waits([50, 25, 25]));
        assert_eq!((all.replaces.len(), all.claims_left, all.left), (3, 0, 0));
        // The second would be the 101st: the third still finds its place.
        let some = renew(&[], &waits([50, 51, 50]));
        assert_eq!(some.replaces, [0, 2]);
        assert_eq!((some.claims_left, some.left), (1, 1));
        // One that no replacement can evict is not in the way of the others.
        let one = renew(&[], &waits([101, 1, 1]));
        assert_eq!(one.replaces, [1, 2]);
        assert_eq!((one.claims_left, one.left), (1, 1));
        // Alone, it is for the node to say.
        let [first, ..] = waits([101, 1, 1]);
        assert_eq!(renew(&[], &[first]).replaces, [0]);
    }

    #[test]
    fn a_transaction_built_on_several_claims_counts_and_costs_once() {
        // Four claims with 25 transactions each, one of them built on all four: 97 in all.
        let mut waits: Vec<WaitingSpend> = (1..5)
            .map(|n| claim(n, coins(n..n + 1, 900_000_000), 3, 24))
            .collect();
        child(50, &mut waits, 400_000_000);
        let c = renew(&[], &waits);
        assert_eq!((c.replaces.len(), c.evicts.len()), (4, 97));
        assert_eq!(c.fee.units(), 400_000_000 + 4 * 3 * VSIZE + 4 * VSIZE + 50);
    }

    #[test]
    fn claims_that_each_cost_more_than_their_coin_are_answered_together() {
        let mut waits: Vec<WaitingSpend> = (1..11)
            .map(|n| claim(n, coins(n..n + 1, 200_000_000), 3, 1))
            .collect();
        child(50, &mut waits, 201_000_000);
        let c = renew(&[], &waits);
        assert_eq!((c.replaces.len(), stays(&c), c.uneconomic), (10, (0, 0), 0));
        assert!(c.fee.units() < 202_000_000, "{}", c.fee);
        // Not when it costs more than all of them hold. Nothing else is to be done: the answer is
        // for the caller to refuse.
        child(50, &mut waits, 2_001_000_000);
        let c = renew(&[], &waits);
        assert!(c.leaves() < 0);
        // Beside other coins it is left out, and said to be.
        let c = renew(&coins(20..21, 100_000_000), &waits);
        assert_eq!((c.replaces.len(), c.coins.len()), (0, 1));
        assert_eq!((stays(&c), c.left, c.uneconomic), ((0, 10), 0, 0));
    }

    #[test]
    fn a_dear_claim_in_the_company_of_others_does_not_set_their_price() {
        // Claims of ten coins with one transaction built on them all, and on two claims of small
        // coins at a high rate. Two: without one of them the other would still set the price.
        let mut waits: Vec<WaitingSpend> = (1..11)
            .map(|n| claim(n, coins(n..n + 1, 2_000_000), 3, 1))
            .collect();
        child(50, &mut waits, 2_010_000);
        let alone = renew(&[], &waits);
        waits.push(claim(20, coins(20..21, 900_000), 600, 1));
        waits.push(claim(21, coins(21..22, 900_000), 600, 1));
        child(50, &mut waits, 2_010_000);
        let c = renew(&[], &waits);
        assert_eq!(c.replaces, (0..10).collect::<Vec<_>>());
        assert_eq!((c.fee, c.rate), (alone.fee, alone.rate));
        // Once the common one is evicted each of them is worth a spend of its own.
        assert_eq!((stays(&c), c.left), ((2, 0), 2));
        // Two claims with a dear transaction built on them besides: they stay out together.
        let mut waits: Vec<WaitingSpend> = (1..13)
            .map(|n| claim(n, coins(n..n + 1, 200_000_000), 3, 1))
            .collect();
        child(50, &mut waits, 201_000_000);
        child(51, &mut waits[..2], 900_000_000);
        let c = renew(&[], &waits);
        assert_eq!(c.replaces, (2..12).collect::<Vec<_>>());
        assert_eq!((stays(&c), c.left), ((0, 2), 0));
    }

    #[test]
    fn claims_worth_answering_only_together_wait_together_for_the_next_spend() {
        // The first claim fills the replacement; the others are worth it only as two.
        let mut waits = vec![
            claim(1, coins(1..2, 900_000_000), 3, 99),
            claim(2, coins(2..3, 200_000_000), 3, 1),
            claim(3, coins(3..4, 200_000_000), 3, 1),
        ];
        child(50, &mut waits[1..], 300_000_000);
        let c = renew(&[], &waits);
        assert_eq!((c.replaces.as_slice(), stays(&c)), ([0].as_slice(), (2, 0)));
        assert_eq!((c.left, c.uneconomic), (2, 0));
        waits.remove(0);
        assert_eq!(renew(&[], &waits).replaces, [0, 1]);
    }

    #[test]
    fn a_spend_larger_than_what_it_evicts_pays_a_higher_rate_than_that_together() {
        // A small dear transaction built on a claim makes the two together dear for their size.
        let mut waits = [claim(1, coins(1..2, 900_000_000), 3, 1)];
        child(50, &mut waits, 90_000_000);
        let alone = renew(&[], &waits);
        let free = coins(10..60, 9_000_000);
        let c = renew(&free, &waits);
        assert_eq!((c.coins.len(), c.fee, c.left), (1, alone.fee, 50));
        // With them it would pay for its own size at that rate.
        let offer = offer(&free, &waits);
        let c = offer.price(&[0], &free, &Evicted::new()).unwrap();
        let (fees, evicted) = (90_000_000 + 3 * VSIZE, VSIZE + 1_000);
        let size = c.weight.div_ceil(4);
        assert_eq!(c.coins.len(), 51);
        assert!(c.fee.units() * evicted > fees * size);
        assert!((c.fee.units() - 1) * evicted <= fees * size);
    }

    #[test]
    fn a_claim_or_a_coin_that_makes_the_others_dearer_stays_out() {
        let large = || claim(1, coins(1..2, 900_000_000), 3, 1);
        let alone = renew(&[], &[large()]);
        let with_small = [claim(2, coins(2..3, 9_000_000), 90, 1), large()];
        let c = renew(&[], &with_small);
        assert_eq!(c.replaces, [1]);
        assert_eq!((c.fee, c.rate), (alone.fee, alone.rate));
        assert_eq!((c.claims_left, c.left), (1, 1));
        // The coins nobody takes, beside a claim at a high rate.
        let c = renew(
            &coins(10..30, 1_000_000),
            &[claim(1, coins(1..2, 900_000_000), 90, 1)],
        );
        assert_eq!((c.coins.len(), c.left, c.claims_left), (1, 20, 0));
        // At like rates one transaction does it all.
        let c = renew(
            &coins(10..13, 1_000_000),
            &[claim(2, coins(2..3, 9_000_000), 5, 1), large()],
        );
        assert_eq!((c.replaces.len(), c.coins.len(), c.left), (2, 5, 0));
    }

    #[test]
    fn the_coins_of_a_claim_come_before_larger_ones_nobody_takes() {
        let c = renew(
            &coins(10..110, 9_000_000),
            &[claim(1, coins(1..2, 1_000_000), 3, 1)],
        );
        assert_eq!(c.replaces, [0]);
        assert_eq!(c.coins.first(), Some(&coin(1, 1_000_000)));
        assert_eq!(c.coins.len() + c.left, 101);
    }

    #[test]
    fn a_renewal_goes_on_with_what_the_waiting_renewal_does_not_take() {
        // As many coins as one transaction holds.
        let first = || renewal(1, coins(1..72, 9_000_000), 2);
        // A claim of another coin: it alone.
        let c = renew(&[], &[first(), claim(2, coins(100..101, 1_000_000), 3, 1)]);
        assert_eq!((c.replaces.as_slice(), c.coins.len()), ([1].as_slice(), 1));
        assert_eq!(
            c.left, 0,
            "the coins of the waiting renewal are not left behind"
        );
        // Coins that find no place beside those of the waiting renewal: they alone.
        let c = renew(&coins(100..110, 1_000_000), &[first()]);
        assert_eq!((c.replaces.len(), c.coins.len(), c.left), (0, 10, 0));
        // Nothing else to do: the waiting renewal at a higher rate.
        let c = renew(&[], &[first()]);
        assert_eq!((c.replaces.as_slice(), c.rate), ([0].as_slice(), 3));
        // A claim that costs more than its coin holds is not in the way of that.
        let c = renew(&[], &[first(), claim(2, coins(100..101, 90_000), 90, 1)]);
        assert_eq!((c.replaces.as_slice(), stays(&c)), ([0].as_slice(), (0, 1)));
    }

    #[test]
    fn spends_that_share_a_coin_are_replaced_together_and_the_coin_counts_once() {
        let c = renew(
            &[],
            &[
                claim(1, coins(1..2, 9_000_000), 3, 1),
                renewal(2, coins(1..3, 9_000_000), 5),
            ],
        );
        assert_eq!(c.replaces, [0, 1]);
        assert_eq!((c.coins.len(), c.rate), (2, 6));
        assert!(c.fee.units() >= VSIZE * 3 + 2 * VSIZE * 5);
    }

    /// Numbers that look random and are the same in every run (xorshift).
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    fn subsets(n: usize) -> impl Iterator<Item = Vec<usize>> {
        (1_u32..1 << n).map(move |bits| (0..n).filter(|i| bits & (1 << i) != 0).collect())
    }

    #[test]
    fn what_is_worth_its_costs_is_found_among_every_way_to_choose() {
        let mut n = Numbers(0x9E37_79B9_7F4A_7C15);
        for _ in 0..2_000 {
            let costs: Vec<u64> = (0..=n.below(5)).map(|_| n.below(30)).collect();
            let brings: Vec<u64> = (0..=n.below(6)).map(|_| n.below(20)).collect();
            let needs: Vec<Vec<usize>> = (brings.iter())
                .map(|_| (0..costs.len()).filter(|_| n.below(3) == 0).collect())
                .collect();
            let leaves = |set: &[usize]| {
                let needed: HashSet<usize> = set.iter().flat_map(|i| needs[*i].clone()).collect();
                let brings: u64 = set.iter().map(|i| brings[*i]).sum();
                let costs: u64 = needed.iter().map(|c| costs[*c]).sum();
                i128::from(brings) - i128::from(costs)
            };
            let keep = most_left(&brings, &needs, &costs);
            let kept: Vec<usize> = (0..brings.len()).filter(|i| keep[*i]).collect();
            let most = subsets(brings.len()).map(|s| leaves(&s)).max().unwrap();
            assert_eq!(leaves(&kept), most.max(0), "{brings:?} {needs:?} {costs:?}");
        }
    }

    #[test]
    fn whenever_some_claims_can_be_answered_an_answer_is_found() {
        // Every way to choose among up to seven claims at several rates, with transactions built on
        // some of them: where the node would take one, the choice is one it takes.
        let mut n = Numbers(0x2545_F491_4F6C_DD1D);
        let (mut answered, mut together) = (0, 0);
        for _ in 0..2_000 {
            let count = 1 + u8::try_from(n.below(7)).unwrap();
            let mut waits: Vec<WaitingSpend> = (1..=count)
                .map(|c| {
                    let rate = [3, 3, 3, 40, 700][usize::try_from(n.below(5)).unwrap()];
                    claim(c, coins(c..c + 1, 100_000 + n.below(9_000_000)), rate, 1)
                })
                .collect();
            for c in 0..n.below(4) {
                let fee = n.below(20_000_000);
                for w in &mut waits {
                    if n.below(2) == 0 {
                        child(50 + u8::try_from(c).unwrap(), std::slice::from_mut(w), fee);
                    }
                }
            }
            let offer = offer(&[], &waits);
            let none = Evicted::new();
            let can = |set: &[usize]| {
                let c = offer.price(set, &[], &none).unwrap();
                (offer.works(&c)).then(|| c.leaves())
            };
            let most = subsets(waits.len()).filter_map(|s| can(&s)).max();
            let c = offer.choose().unwrap();
            assert_eq!(offer.works(&c), most.is_some());
            let Some(most) = most else { continue };
            answered += 1;
            // None is lost sight of, and none that would be worth its price by itself is given up.
            let (left, dear) = stays(&c);
            assert_eq!(c.replaces.len() + left + dear, waits.len());
            for i in (0..waits.len()).filter(|i| !c.replaces.contains(i)) {
                assert!(left > 0 || can(&[i]).is_none());
            }
            if (0..waits.len()).all(|i| can(&[i]).is_none()) {
                together += 1;
                // Nothing but the common ones decides then: no other choice leaves much more.
                assert!(c.leaves() * 100 >= most * 90, "{} of {most}", c.leaves());
            }
        }
        assert!(answered > 500 && together > 50, "{answered} {together}");
    }

    #[test]
    fn hundreds_of_claims_linked_by_what_is_built_on_them_are_weighed() {
        // Each of 200 claims shares up to 20 transactions with its neighbours.
        for (fee, worth) in [(1_000, true), (3_000_000, false)] {
            let mut waits: Vec<WaitingSpend> = (1..=200)
                .map(|n| claim(n, vec![coin(n, 1_000_000)], 3 + u64::from(n), 1))
                .collect();
            for n in 1..=181 {
                let from = usize::from(n) - 1;
                child(n, &mut waits[from..from + 20], fee);
            }
            let c = renew(&coins(210..211, 9_000_000), &waits);
            let (left, dear) = stays(&c);
            assert_eq!(c.replaces.len() + left + dear, 200);
            assert_eq!((!c.replaces.is_empty(), dear == 0), (worth, worth));
        }
    }
}
