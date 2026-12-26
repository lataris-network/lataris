//! A maker's swap of an Ethereum pair that will not lock, but may have locked: the rule of
//! [`crate::engine::watching`] with the contract in the place of one of the addresses.
//!
//! The contract knows a lock by all its fields, so the maker's own is found there by its id. It refuses
//! a second one with the same id, and a stranger's copy of it pays the taker or the maker.

use ltr_crypto::hash::sha256;

use crate::allowance::sending;
use crate::chain::ChainId;
use crate::engine::watching::{
    Held, LOOK_SECS, Look, Open, Spent, against_x, gives_up, kept, lataris_at_tip, pause, recent,
    younger,
};
use crate::engine::{DONE_CONFIRMATIONS, is_passing};
use crate::error::{Result, SwapError};
use crate::eth::contract::{LockParams, Status};
use crate::eth::engine::EvmEngine;
use crate::eth::record::EvmSwapRecord;
use crate::eth::terms::{EvmDirection, EvmTerms, TIMEOUTS_EVM};
use crate::lataris::LtrOutPoint;
use crate::lataris::bump::LtrTxKind;
use crate::record::{Found, LockOutPoint, State, Watch};
use crate::rounds::{BEFORE_GAP, gap_since};
use crate::timeouts::refund_open;

/// How many different locks of the taker in the contract are followed: one operator can show made-up
/// ones, each of which costs a claim that fails at most.
const TAKER_LOCKS: usize = 4;

impl EvmEngine {
    /// When the gap in the service's running was noted before which `rec` was accepted, if there was one.
    fn gap(&self, rec: &EvmSwapRecord) -> Result<Option<u64>> {
        gap_since(self.rounds.as_ref(), rec.n, || self.time())
    }

    /// An error unless `chain` is read at its tip for `rec`: every operator's newest block is recent, or the
    /// Lataris node's and it has every block it knows of, and they go on after the last gap the swap is from
    /// before ([`younger`]). What is not there in an older view may be there all the same.
    fn at_tip(&self, rec: &EvmSwapRecord, chain: ChainId) -> Result<()> {
        if chain == ChainId::Lataris {
            lataris_at_tip(&*self.ltr)?;
        }
        let view = self.view(chain)?;
        recent(&view, self.clock.now(), self.freshness(chain))?;
        younger(&view, self.gap(rec)?)
    }

    /// Whether the maker's lock was ever made: on Ethereum any operator shows it (open, claimed or
    /// refunded), on Lataris its address was paid, any amount, spent or not. An error if that cannot be
    /// read up to the chain's tip.
    pub(crate) fn own_lock_used(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<bool> {
        let at_tip = self.at_tip(rec, terms.pair.direction.c2());
        let used = match terms.pair.direction {
            EvmDirection::SellLtr => {
                let all = self.eth.statuses(&self.id_of(&terms.eth_lock(&[])))?;
                all.iter().any(|s| *s != Status::None)
            }
            EvmDirection::BuyLtr => !self.ltr.find_tree_outputs(&terms.lataris_root)?.is_empty(),
        };
        if used {
            Ok(true)
        } else {
            at_tip.map(|()| false)
        }
    }

    /// Whether the taker ever paid its lock (the agreed amount), mempool included; an error as for
    /// [`Self::own_lock_used`].
    pub(crate) fn taker_paid(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<bool> {
        let at_tip = self.at_tip(rec, terms.pair.direction.c1());
        let paid = match terms.pair.direction {
            EvmDirection::SellLtr => {
                let amount = terms.ltr_amount()?;
                let all = self.ltr.find_tree_outputs(&terms.lataris_root)?;
                all.iter().any(|o| o.value == amount)
            }
            EvmDirection::BuyLtr => self.eth.taker_trace(
                &terms.hash_lock,
                terms.amount_c1,
                &terms.taker_eth,
                self.search_from(rec),
            )?,
        };
        if paid {
            Ok(true)
        } else {
            at_tip.map(|()| false)
        }
    }

    /// This maker locks nothing, for the reason `why`: the swap ends at once if neither lock was ever
    /// paid; if one was, or that cannot be read, it is watched.
    pub(crate) fn maker_ends(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, why: &str) {
        let paid = self.taker_paid(rec, terms);
        if gives_up(&paid, || self.own_lock_used(rec, terms)) {
            self.set_state(rec, State::Abandoned, why);
        } else {
            self.start_watching(rec, why);
        }
    }

    /// Whether this maker may lock for `rec`: not if it was accepted before a gap in the service's running
    /// ([`crate::rounds`]). Then it is only watched from here on.
    pub(crate) fn may_lock(&self, rec: &mut EvmSwapRecord) -> Result<bool> {
        let may = self.gap(rec)?.is_none();
        if !may {
            self.start_watching(rec, BEFORE_GAP);
        }
        Ok(may)
    }

    /// Lock nothing, and watch the swap from the next step on.
    pub(crate) fn start_watching(&self, rec: &mut EvmSwapRecord, why: &str) {
        rec.watch = Some(Watch::default());
        self.set_state(rec, State::Watching, why);
    }

    /// Whether the Lataris output `op` is spent, and for good: K deep, with x or without, as every claim and
    /// refund of LTR (`claiming_ltr`). A reorganisation of fewer blocks could let the other side spend it.
    pub(super) fn ltr_spent(
        &self,
        terms: &EvmTerms,
        op: &LtrOutPoint,
        agreed: u32,
    ) -> Result<Spent> {
        let Some(spend) = self.ltr.find_spend(op)? else {
            return Ok(Spent::No);
        };
        let shows = |x: [u8; 32]| sha256(&x).to_bytes() == terms.hash_lock;
        let with_x = Some(spend.preimage.is_some_and(shows));
        let k = u64::from(self.ltr_confirmations().max(agreed)).max(DONE_CONFIRMATIONS);
        let confirmations = u64::from(spend.confirmations);
        Ok(Spent::judged(spend.txid, with_x, confirmations, k))
    }

    /// The taker's locks in the contract that any operator shows, with whatever memo (it is the taker's
    /// own), those most of them show first.
    fn taker_locks(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<Vec<LockParams>> {
        let want = terms.eth_lock(&[]);
        self.eth
            .locks_shown(&want, self.search_from(rec), TAKER_LOCKS)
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
                        Spent::No | Spent::Pending { .. } => open = true,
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
                // What the operators do not agree on (one may have made it up) keeps the swap open, but
                // does not hide that another is claimed.
                let mut unclear = None;
                for p in &locks {
                    match self.eth.decisive_status(&self.id_of(p)) {
                        Ok(Status::Claimed) => {
                            rec.eth_lock = Some(*p);
                            return Ok(Some(true));
                        }
                        Ok(Status::Refunded) => {}
                        Ok(Status::Locked | Status::None) => open = true,
                        Err(e) => unclear = Some(e),
                    }
                }
                if let Some(e) = unclear {
                    return Err(e);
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
        // Nothing ends by what a node or an operator shows that is behind, and the next look comes soon.
        let at_tip = due && {
            let both = self
                .at_tip(rec, terms.pair.direction.c1())
                .and_then(|()| self.at_tip(rec, terms.pair.direction.c2()));
            passing(rec, both)?.is_some()
        };
        // Whether anything was ever at the maker's lock, when a whole look is due.
        let looked = if due {
            let look = self.look_at_own(rec, terms);
            passing(rec, look)?
        } else {
            None
        };
        let settled = self.watch_claim(rec, terms)?;
        let t1_passed = passing(rec, self.view(terms.pair.direction.c1()))?
            .is_some_and(|v| refund_open(terms.t1, &v));
        let open = match terms.pair.direction {
            EvmDirection::SellLtr => self.watch_own_eth(rec, terms)?,
            EvmDirection::BuyLtr => {
                self.watch_own_ltr(rec, terms, against_x(settled, t1_passed))?
            }
        };
        let unpaid = looked.is_some() && {
            let paid = self.taker_paid(rec, terms);
            passing(rec, paid)? == Some(false)
        };
        let look = Look {
            whole: at_tip && looked.is_some(),
            unused: looked == Some(false),
            unpaid,
            open,
            settled,
            t1_passed,
            x_known: rec.preimage.is_some(),
        };
        if let Some((state, why)) = look.ending() {
            self.set_state(rec, state, why);
            return Ok(());
        }
        if let Some(w) = rec.watch.as_mut() {
            let paid = looked.is_some().then_some(!unpaid);
            open.note_in(w, paid, settled.is_some(), rec.preimage.is_some());
            if looked.is_some() {
                let pause = if at_tip {
                    pause(unpaid, t1_passed, now, terms.t1)
                } else {
                    LOOK_SECS
                };
                w.next = now.saturating_add(pause);
            }
        }
        Ok(())
    }

    /// Look for the maker's lock: whether there ever was one. What is found is kept in the record.
    fn look_at_own(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<bool> {
        if terms.pair.direction == EvmDirection::SellLtr {
            return self.own_lock_used(rec, terms);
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
                sending(|| self.claim_openly(rec, &p, &x))?;
            }
            return Ok(());
        }
        self.maker_claim_c1(rec, terms, x)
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
        open.claimed = settled == Some(Status::Claimed);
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
                let r = sending(|| self.refund_openly(rec, &p, terms.t2));
                passing(rec, r)?;
            }
        }
        Ok(open)
    }

    /// Take back after T2 what is unspent at the address of the maker's LTR lock, one output after the
    /// other: those of the agreed amount first, then the largest that are worth their fee. `over_x`: also over a claim
    /// with x that is in no block ([`against_x`]).
    fn watch_own_ltr(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        over_x: bool,
    ) -> Result<Open> {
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
                open.claimed |= own && with_x;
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
                if mine || spent.gives_way(over_x) {
                    open.refunding = true;
                    let r = sending(|| self.refund_found(rec, terms, (outpoint, f.value), mine));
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

/// `r`, or `None` with a note in `rec` when a source failed or disagreed, a transaction was refused, or the wallet
/// is locked: the other parts of a step go on, and the next step tries again.
pub(super) fn passing<T>(rec: &mut EvmSwapRecord, r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_passing(&e) || matches!(e, SwapError::Locked(_)) => {
            rec.attention.push(e.to_string());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
