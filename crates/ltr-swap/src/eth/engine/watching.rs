//! A maker's swap of an Ethereum pair that will not lock, but may have locked: the rule of
//! [`crate::engine::watching`] with the contract in the place of one of the addresses.
//!
//! The contract knows a lock by all its fields, so the maker's own is found there by its id. It refuses
//! a second one with the same id, and a stranger's copy of it pays the taker or the maker.

use crate::chain::ChainId;
use crate::engine::watching::{Held, Open, Spent, kept, pause};
use crate::engine::{DONE_CONFIRMATIONS, is_passing};
use crate::error::Result;
use crate::eth::contract::{LockParams, Status};
use crate::eth::engine::EvmEngine;
use crate::eth::record::EvmSwapRecord;
use crate::eth::terms::{EvmDirection, EvmTerms, TIMEOUTS_EVM};
use crate::lataris::LtrOutPoint;
use crate::lataris::bump::LtrTxKind;
use crate::record::{Found, LockOutPoint, State, Watch};
use crate::timeouts::refund_open;

/// How many different locks of the taker in the contract are followed: one operator can show made-up
/// ones, each of which costs a claim that fails at most.
const TAKER_LOCKS: usize = 4;

impl EvmEngine {
    /// Whether the maker's lock was ever made: on Ethereum any operator shows it (open, claimed or
    /// refunded), on Lataris its address was paid, any amount, spent or not. An error if that cannot be
    /// read.
    pub(crate) fn own_lock_used(&self, terms: &EvmTerms) -> Result<bool> {
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let all = self.eth.statuses(&self.id_of(&terms.eth_lock(&[])))?;
                Ok(all.iter().any(|s| *s != Status::None))
            }
            EvmDirection::BuyLtr => {
                Ok(!self.ltr.find_tree_outputs(&terms.lataris_root)?.is_empty())
            }
        }
    }

    /// Whether the taker ever paid its lock (the agreed amount), mempool included; an error when the
    /// sources cannot be read.
    pub(crate) fn taker_paid(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<bool> {
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let amount = terms.ltr_amount()?;
                Ok(self
                    .ltr
                    .find_tree_outputs(&terms.lataris_root)?
                    .iter()
                    .any(|o| o.value == amount))
            }
            EvmDirection::BuyLtr => self.eth.taker_trace(
                &terms.hash_lock,
                terms.amount_c1,
                &terms.taker_eth,
                self.search_from(rec),
            ),
        }
    }

    /// This maker locks nothing, for the reason `why`: the swap ends at once if neither lock was ever
    /// paid; if one was, or that cannot be read, it is watched.
    pub(crate) fn maker_ends(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, why: &str) {
        let paid = self
            .taker_paid(rec, terms)
            .and_then(|paid| Ok(paid || self.own_lock_used(terms)?));
        if matches!(paid, Ok(false)) {
            self.set_state(rec, State::Abandoned, why);
        } else {
            self.start_watching(rec, why);
        }
    }

    /// Lock nothing, and watch the swap from the next step on.
    pub(crate) fn start_watching(&self, rec: &mut EvmSwapRecord, why: &str) {
        rec.watch = Some(Watch::default());
        self.set_state(rec, State::Watching, why);
    }

    /// Whether the Lataris output `op` is spent, and for good: with x once that is in a block (only the
    /// claimer's key makes such a spend), else as deep as a refund has to be.
    fn ltr_spent(&self, terms: &EvmTerms, op: &LtrOutPoint, agreed: u32) -> Result<Spent> {
        let Some(spend) = self.ltr.find_spend(op)? else {
            return Ok(Spent::No);
        };
        let with_x = self.ltr_preimage(terms, op)?.is_some();
        let k = u64::from(self.ltr_confirmations().max(agreed)).max(DONE_CONFIRMATIONS);
        let depth = if with_x { DONE_CONFIRMATIONS } else { k };
        Ok(if u64::from(spend.confirmations) >= depth {
            Spent::Final { with_x }
        } else {
            Spent::Pending
        })
    }

    /// The taker's locks in the contract that any operator shows, those most of them show first.
    fn taker_locks(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<Vec<LockParams>> {
        let want = terms.eth_lock(&[]);
        let mut all = self
            .eth
            .locks_shown(&terms.hash_lock, self.search_from(rec))?;
        // (Its memo is the taker's own.)
        all.retain(|p| {
            LockParams {
                memo_hash: want.memo_hash,
                ..*p
            } == want
        });
        all.truncate(TAKER_LOCKS);
        Ok(all)
    }

    /// Whether the taker's lock is settled: `Some(true)` once it is claimed with x, `Some(false)` once
    /// it is back with the taker, or enough sources show that there is none.
    fn taker_settled(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Option<bool>> {
        let mut open = false;
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let amount = terms.ltr_amount()?;
                for o in self.ltr.find_tree_outputs(&terms.lataris_root)? {
                    if o.value != amount {
                        continue;
                    }
                    match self.ltr_spent(terms, &o.outpoint, terms.confirmations_c1)? {
                        Spent::Final { with_x: true } => return Ok(Some(true)),
                        Spent::Final { with_x: false } => {}
                        Spent::No | Spent::Pending => open = true,
                    }
                }
            }
            EvmDirection::BuyLtr => {
                let locks = self.taker_locks(rec, terms)?;
                if rec.eth_lock.is_none() {
                    rec.eth_lock = locks.first().copied();
                }
                if locks.is_empty() {
                    // Its transaction may still wait to be mined.
                    open = self.taker_paid(rec, terms)?;
                }
                for p in &locks {
                    match self.eth.decisive_status(&self.id_of(p))? {
                        Status::Claimed => {
                            rec.eth_lock = Some(*p);
                            return Ok(Some(true));
                        }
                        Status::Refunded => {}
                        Status::Locked | Status::None => open = true,
                    }
                }
            }
        }
        Ok((!open).then_some(false))
    }

    /// A step of a swap that is only watched.
    pub(crate) fn maker_watch(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        rec.attention.push(
            "this maker locks nothing here; the locks are watched, and what is found is claimed or \
             refunded"
                .into(),
        );
        let now = self.clock.now();
        let due = rec.watch.as_ref().is_none_or(|w| now >= w.next);
        // Whether anything was ever at the maker's lock, when a whole look is due.
        let looked = if due {
            let look = self.look_at_own(rec, terms);
            passing(rec, look)?
        } else {
            None
        };
        let settled = self.watch_claim(rec, terms)?;
        let open = match terms.pair.direction {
            EvmDirection::SellLtr => self.watch_own_eth(rec, terms)?,
            EvmDirection::BuyLtr => self.watch_own_ltr(rec, terms)?,
        };
        let unpaid = looked.is_some() && {
            let paid = self.taker_paid(rec, terms);
            passing(rec, paid)? == Some(false)
        };
        if unpaid && looked == Some(false) {
            self.set_state(rec, State::Abandoned, "neither side's lock was ever paid");
            return Ok(());
        }
        let t1_passed = passing(rec, self.view(terms.pair.direction.c1()))?
            .is_some_and(|v| refund_open(terms.t1, &v));
        // With the taker's lock claimed nothing more is to be gained; else it may still be until T1.
        if looked.is_some()
            && open.held == Held::Nothing
            && let Some(claimed) = settled
            && (claimed || t1_passed)
        {
            let (state, why) = if claimed {
                (State::Done, "the taker's lock is claimed")
            } else if rec.preimage.is_some() {
                (
                    State::Abandoned,
                    "the taker claimed this maker's lock and took its own back before it was claimed",
                )
            } else if open.refunded {
                (
                    State::Refunded,
                    "refund confirmed; the taker has its lock back",
                )
            } else {
                (
                    State::Abandoned,
                    "the taker's lock is settled, nothing is left here",
                )
            };
            self.set_state(rec, state, why);
            return Ok(());
        }
        if let Some(w) = rec.watch.as_mut() {
            // The kit locks after the taker: without a payment of the taker nothing there is its own.
            w.at_risk = open.held == Held::Own && !unpaid && (looked.is_some() || w.at_risk);
            w.busy = w.at_risk || open.refunding || (rec.preimage.is_some() && settled.is_none());
            if looked.is_some() {
                let pause = pause(unpaid, t1_passed, now, terms.t1);
                w.next = now.saturating_add(pause);
            }
        }
        Ok(())
    }

    /// Look for the maker's lock: whether there ever was one. What is found is kept in the record.
    fn look_at_own(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<bool> {
        if terms.pair.direction == EvmDirection::SellLtr {
            return self.own_lock_used(terms);
        }
        let all: Vec<Found> = self
            .ltr
            .find_tree_outputs(&terms.lataris_root)?
            .into_iter()
            .map(|o| Found {
                lock: LockOutPoint::Lataris {
                    outpoint: o.outpoint,
                },
                value: o.value,
            })
            .collect();
        let used = !all.is_empty();
        if let Some(w) = rec.watch.as_mut() {
            w.found = kept(all, terms.ltr_amount()?);
        }
        Ok(used)
    }

    /// Read x where the maker's lock is and claim the taker's with it; whether the taker's lock is
    /// settled ([`Self::taker_settled`]; `None` also when that cannot be read).
    fn watch_claim(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Option<bool>> {
        if rec.preimage.is_none() {
            // On Ethereum any operator that shows the claim is enough: x proves itself.
            if terms.pair.direction == EvmDirection::SellLtr {
                rec.preimage = self.eth.preimage_seen(
                    &self.id_of(&terms.eth_lock(&[])),
                    &terms.hash_lock,
                    self.search_from(rec),
                );
            }
            for f in rec.watch.as_ref().map_or(Vec::new(), |w| w.found.clone()) {
                if rec.preimage.is_none()
                    && let LockOutPoint::Lataris { outpoint } = f.lock
                {
                    rec.preimage = passing(rec, self.ltr_preimage(terms, &outpoint))?.flatten();
                }
            }
        }
        let settled = self.taker_settled(rec, terms);
        let settled = passing(rec, settled)?.flatten();
        let Some(x) = rec.preimage.filter(|_| settled.is_none()) else {
            return Ok(settled);
        };
        let r = self.claim_found(rec, terms, x);
        passing(rec, r)?;
        let settled = self.taker_settled(rec, terms);
        Ok(passing(rec, settled)?.flatten())
    }

    /// Claim the taker's lock with x, or go on with that.
    fn claim_found(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, x: [u8; 32]) -> Result<()> {
        if terms.pair.direction == EvmDirection::BuyLtr {
            // Through each operator by itself, every lock that one of them shows.
            for p in self.taker_locks(rec, terms)? {
                if rec.state != State::Claiming {
                    self.set_state(
                        rec,
                        State::Claiming,
                        "x revealed: claiming the taker's lock",
                    );
                }
                self.claim_openly(rec, &p, &x)?;
            }
            return Ok(());
        }
        if rec.ltr_claim.is_none() {
            return self.maker_claim_c1(rec, terms, x);
        }
        let events = rec.log.len();
        let r = self.claiming(rec, terms);
        if rec.state.is_final() {
            // The end is decided for both locks together.
            rec.state = State::Claiming;
            rec.log.truncate(events);
        }
        r
    }

    /// The maker's lock in the contract, if an operator shows one: refunded once T2 passed, through each
    /// operator that shows it open.
    fn watch_own_eth(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Open> {
        let mut open = Open::default();
        let p = terms.eth_lock(&[]);
        let id = self.id_of(&p);
        let Some(all) = passing(rec, self.eth.statuses(&id))? else {
            open.held = Held::Other;
            return Ok(open);
        };
        if all.iter().all(|s| *s == Status::None) {
            return Ok(open);
        }
        rec.eth_lock = Some(p);
        let settled = passing(rec, self.eth.decisive_status(&id))?;
        open.refunded = settled == Some(Status::Refunded);
        if !matches!(settled, Some(Status::Claimed | Status::Refunded)) {
            open.held = Held::Other;
        }
        if all.contains(&Status::Locked) {
            open.held = Held::Own;
            // Due by this device's clock, or by the chain's if that clock is behind.
            let due = self.clock.now() >= terms.t2
                || passing(rec, self.view(ChainId::Ethereum))?
                    .is_some_and(|v| refund_open(terms.t2, &v));
            if due {
                let r = self.refund_openly(rec, &p, terms.t2);
                passing(rec, r)?;
            }
        }
        Ok(open)
    }

    /// Take back after T2 what is unspent at the address of the maker's LTR lock, one output after the
    /// other: those of the agreed amount first, then the largest that are worth their fee.
    fn watch_own_ltr(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Open> {
        let mut open = Open::default();
        let agreed = terms.ltr_amount()?;
        let due =
            passing(rec, self.view(ChainId::Lataris))?.is_some_and(|v| refund_open(terms.t2, &v));
        for f in rec.watch.as_ref().map_or(Vec::new(), |w| w.found.clone()) {
            let LockOutPoint::Lataris { outpoint } = f.lock else {
                continue;
            };
            let own = f.value == agreed;
            let spent = self.ltr_spent(terms, &outpoint, terms.confirmations_c2);
            let spent = passing(rec, spent)?;
            if let Some(Spent::Final { with_x }) = spent {
                open.refunded |= own && !with_x;
                continue;
            }
            if !own {
                let leaf = terms.lataris_tree(&*self.rules)?.maker;
                let fee = passing(rec, self.ltr.leaf_spend_fee(leaf.bytes.len(), 1))?;
                if fee.is_some_and(|fee| fee > crate::btc::fees::fee_cap(f.value)) {
                    continue;
                }
            }
            open.held = open.held.max(if own { Held::Own } else { Held::Other });
            // One refund at a time: its fee is followed until it is final.
            if let Some(spent) = spent
                && due
                && !open.refunding
            {
                let mine = rec.watch.as_ref().and_then(|w| w.refunding) == Some(f.lock);
                if spent == Spent::No || mine {
                    open.refunding = true;
                    let r = self.refund_found(rec, terms, (outpoint, f.value), mine);
                    passing(rec, r)?;
                }
            }
        }
        Ok(open)
    }

    /// Send the refund of the output `op` holding `value`, or go on with the one sent before (`sent`).
    fn refund_found(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        (op, value): (LtrOutPoint, u64),
        sent: bool,
    ) -> Result<()> {
        if sent && let Some(raw) = rec.ltr_refund.clone() {
            let conf = self.resend_ltr(rec, &raw)?;
            if conf.is_some_and(|c| u64::from(c) >= DONE_CONFIRMATIONS) {
                return Ok(());
            }
            return self.ltr_fee_step(rec, LtrTxKind::Refund, &raw, None);
        }
        let leaf = terms.lataris_tree(&*self.rules)?.maker;
        let (raw, plan) = self.ltr_leaf_spend(rec, op, value, &leaf, None, terms.t2)?;
        let by = terms.t2.saturating_add(TIMEOUTS_EVM.r);
        self.follow_ltr(rec, LtrTxKind::Refund, &raw, Some(&plan), value, by);
        rec.ltr_refund = Some(raw.clone());
        if let Some(w) = rec.watch.as_mut() {
            w.refunding = Some(LockOutPoint::Lataris { outpoint: op });
        }
        self.send_ltr(rec, &raw, "refund of what was found at the lock's address")
    }
}

/// `r`, or `None` with a note in `rec` when a source failed or disagreed: the other parts of a step go
/// on, and the next step tries again.
fn passing<T>(rec: &mut EvmSwapRecord, r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_passing(&e) => {
            rec.attention.push(e.to_string());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
