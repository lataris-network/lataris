//! A maker's swap that will not lock, but may have locked: what its record cannot tell is read from
//! the chains.
//!
//! A record without a lock is no proof that there is none: an older copy of the records, put back,
//! knows nothing of what was sent since. So the maker
//!
//! - sends its first lock only if the lock's address was never paid ([`Engine::own_address_used`]);
//!   whatever is there is not taken for the swap's lock;
//! - ends a swap without a lock at once only if the taker never paid either: the kit locks after the
//!   taker, so then there never was one ([`Engine::maker_ends`]);
//! - watches every other such swap ([`Engine::maker_watch`]) until the taker's lock is settled after T1:
//!   it claims that lock with any x shown at the address, and takes back after T2 what is unspent
//!   there (only the maker's key can).
//!
//! A source that does not answer is never "nothing there". One that makes a payment up stops a swap in
//! which nothing is locked; an x proves itself.

use crate::btc::build::{DUST_P2WPKH, HtlcSpend, refund_vsize};
use crate::btc::fees::{FeeRate, fee_cap};
use crate::chain::ChainId;
use crate::engine::{BUMP_AFTER_BLOCKS, DONE_CONFIRMATIONS, Engine, is_passing, watchdog};
use crate::error::{Result, SwapError};
use crate::lataris::bump::LtrTxKind;
use crate::record::{Found, LockOutPoint, State, SwapRecord, Watch};
use crate::terms::Terms;
use crate::timeouts::{Timeouts, refund_open};

/// Seconds between two looks at the addresses of a swap only watched, while nothing as large as the
/// maker's lock is there and nothing is being claimed or refunded (else: every step).
pub const LOOK_SECS: u64 = 300;
/// The same when the taker never paid the agreed amount: whatever is at the maker's address then is a
/// stranger's, and costs a stranger next to nothing.
pub const LOOK_SECS_UNPAID: u64 = 3_600;
/// After T1 the pause grows to this part of the time since: a taker that leaves its lock where it is,
/// or a source that makes one up, costs ever fewer looks.
const LATER_LOOKS: u64 = 4;
/// How many outputs at the address of the maker's lock a record keeps: those of the agreed amount
/// first, then the largest.
pub(crate) const KEPT: usize = 32;

/// Where one output stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spent {
    /// Nobody spent it.
    No,
    /// Spent, not final yet.
    Pending,
    /// Spent for good: with x, or without (a refund).
    Final {
        /// The spend shows x.
        with_x: bool,
    },
}

/// The outputs to keep of all that were found.
pub(crate) fn kept(mut all: Vec<Found>, agreed: u64) -> Vec<Found> {
    all.sort_by_key(|f| (f.value != agreed, u64::MAX - f.value));
    all.truncate(KEPT);
    all
}

/// The pause after a look at `now`: `unpaid` if the taker never paid, `closed` once T1 passed.
pub(crate) const fn pause(unpaid: bool, closed: bool, now: u64, t1: u64) -> u64 {
    let hour = LOOK_SECS_UNPAID;
    if closed {
        let later = now.saturating_sub(t1) / LATER_LOOKS;
        if later > hour { later } else { hour }
    } else if unpaid {
        hour
    } else {
        LOOK_SECS
    }
}

impl Engine {
    /// When the swap began: no lock of it is older.
    fn began(rec: &SwapRecord) -> u64 {
        rec.log.first().map_or(0, |l| l.time)
    }

    /// Whether anybody ever paid the address of the maker's lock, any amount, spent or not, mempool
    /// included: one source showing it is enough. An error if that cannot be read as far back as the
    /// swap began.
    pub(crate) fn own_address_used(&self, rec: &SwapRecord, terms: &Terms) -> Result<bool> {
        match terms.direction.c2() {
            ChainId::Bitcoin => self
                .btc
                .ever_listed(&terms.btc_script_pubkey, Self::began(rec)),
            _ => Ok(!self.ltr.find_tree_outputs(&terms.lataris_root)?.is_empty()),
        }
    }

    /// Whether the taker ever paid its lock (the agreed amount), spent or not, mempool included.
    fn taker_ever_paid(&self, rec: &SwapRecord, terms: &Terms) -> Result<bool> {
        if self.taker_lock_seen(terms)? {
            return Ok(true);
        }
        if terms.direction.c1() == ChainId::Bitcoin {
            self.btc.looks_back_to(Self::began(rec))?;
        }
        Ok(false)
    }

    /// This maker locks nothing, for the reason `why`: the swap ends at once if neither lock was ever
    /// paid; if one was, or that cannot be read, it is watched.
    pub(crate) fn maker_ends(&self, rec: &mut SwapRecord, terms: &Terms, why: &str) {
        let paid = self
            .taker_ever_paid(rec, terms)
            .and_then(|paid| Ok(paid || self.own_address_used(rec, terms)?));
        if matches!(paid, Ok(false)) {
            self.set_state(rec, State::Abandoned, why);
        } else {
            self.start_watching(rec, why);
        }
    }

    /// Lock nothing, and watch the swap from the next step on.
    pub(crate) fn start_watching(&self, rec: &mut SwapRecord, why: &str) {
        rec.watch = Some(Watch::default());
        self.set_state(rec, State::Watching, why);
    }

    /// Every output ever paid to the address of the maker's lock.
    fn found_at_own(&self, terms: &Terms) -> Result<Vec<Found>> {
        Ok(match terms.direction.c2() {
            ChainId::Bitcoin => self
                .btc
                .outputs_of(&terms.btc_script_pubkey)?
                .into_iter()
                .map(|(outpoint, value)| Found {
                    lock: LockOutPoint::Bitcoin { outpoint },
                    value,
                })
                .collect(),
            _ => self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .into_iter()
                .map(|o| Found {
                    lock: LockOutPoint::Lataris {
                        outpoint: o.outpoint,
                    },
                    value: o.value,
                })
                .collect(),
        })
    }

    /// Whether `lock` is spent: for good once a spend with x is in a block (only the claimer's key makes
    /// one), or another is as deep as a refund has to be.
    fn spent(&self, terms: &Terms, lock: &LockOutPoint, agreed: u32) -> Result<Spent> {
        let (chain, confirmations) = match lock {
            LockOutPoint::Bitcoin { outpoint } => {
                let Some(tx) = self.btc.find_spend(outpoint)? else {
                    return Ok(Spent::No);
                };
                (ChainId::Bitcoin, self.btc.confirmations(&tx.txid())?)
            }
            LockOutPoint::Lataris { outpoint } => {
                let Some(spend) = self.ltr.find_spend(outpoint)? else {
                    return Ok(Spent::No);
                };
                (ChainId::Lataris, Some(u64::from(spend.confirmations)))
            }
        };
        let with_x = self.find_preimage(terms, lock)?.is_some();
        let depth = if with_x {
            DONE_CONFIRMATIONS
        } else {
            self.refund_depth(chain, agreed)
        };
        Ok(if confirmations.is_some_and(|c| c >= depth) {
            Spent::Final { with_x }
        } else {
            Spent::Pending
        })
    }

    /// Whether the taker's lock is settled: `Some(true)` once it is claimed with x, `Some(false)` once
    /// every payment of the agreed amount is back with the taker (or there is none).
    fn taker_settled(&self, terms: &Terms) -> Result<Option<bool>> {
        let locks: Vec<LockOutPoint> = match terms.direction.c1() {
            ChainId::Bitcoin => self
                .btc
                .lock_facts(&terms.btc_script_pubkey, Some(terms.amount_c1))?
                .into_iter()
                .map(|f| LockOutPoint::Bitcoin {
                    outpoint: f.outpoint,
                })
                .collect(),
            _ => self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .into_iter()
                .filter(|o| o.value == terms.amount_c1)
                .map(|o| LockOutPoint::Lataris {
                    outpoint: o.outpoint,
                })
                .collect(),
        };
        let mut open = false;
        for lock in &locks {
            match self.spent(terms, lock, terms.confirmations_c1)? {
                Spent::Final { with_x: true } => return Ok(Some(true)),
                Spent::Final { with_x: false } => {}
                Spent::No | Spent::Pending => open = true,
            }
        }
        Ok((!open).then_some(false))
    }

    /// Whether the refund of `f` costs no more than a refund may ([`fee_cap`]) at today's fees: less
    /// than that, it is left where it is.
    fn worth_its_fee(&self, rec: &SwapRecord, terms: &Terms, f: &Found) -> Result<bool> {
        let fee = match f.lock {
            LockOutPoint::Bitcoin { outpoint } => {
                let spend = HtlcSpend {
                    outpoint,
                    value: f.value,
                    params: terms.htlc_params()?,
                };
                let fee = self
                    .btc
                    .fee_estimate(watchdog::REFUND_TARGET)
                    .max(FeeRate::MIN_RELAY)
                    .fee_for(refund_vsize(&spend, &rec.payout.btc_script))
                    .ok_or_else(|| SwapError::overflow("fee"))?;
                if f.value < fee.saturating_add(DUST_P2WPKH) {
                    return Ok(false);
                }
                fee
            }
            LockOutPoint::Lataris { .. } => {
                let leaf = terms.lataris_tree(&*self.rules)?.maker;
                self.ltr.leaf_spend_fee(leaf.bytes.len(), 1)?
            }
        };
        Ok(fee <= fee_cap(f.value))
    }

    /// A step of a swap that is only watched (see the module documentation).
    pub(crate) fn maker_watch(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<()> {
        rec.attention.push(
            "this maker locks nothing here; the lock addresses are watched, and what is found is \
             claimed or refunded"
                .into(),
        );
        let mut watch = rec.watch.clone().unwrap_or_default();
        let now = self.clock.now();
        // A whole look when one is due; between two, what the last one found.
        let looked = if now >= watch.next {
            passing(rec, self.found_at_own(terms))?
        } else {
            None
        };
        if let Some(all) = &looked {
            watch.found = kept(all.clone(), terms.amount_c2);
        }
        rec.watch = Some(watch.clone());

        let settled = self.watch_claim(rec, terms, &watch.found)?;
        let open = self.watch_refunds(rec, terms, &watch.found)?;

        let nothing_found = looked.as_ref().is_some_and(Vec::is_empty);
        let unpaid = match looked {
            Some(_) => passing(rec, self.taker_ever_paid(rec, terms))? == Some(false),
            None => false,
        };
        if nothing_found
            && unpaid
            && passing(rec, self.own_address_used(rec, terms))? == Some(false)
        {
            self.set_state(rec, State::Abandoned, "neither side's lock was ever paid");
            return Ok(());
        }
        let t1_passed = passing(rec, self.view(terms.direction.c1()))?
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

    /// Read x at the address of the maker's lock and claim the taker's with it; whether the taker's
    /// lock is settled ([`Self::taker_settled`]; `None` also when that cannot be read).
    fn watch_claim(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        found: &[Found],
    ) -> Result<Option<bool>> {
        for f in found {
            if rec.preimage.is_some() {
                break;
            }
            if let Some(x) = passing(rec, self.find_preimage(terms, &f.lock))? {
                rec.preimage = x;
            }
        }
        let settled = passing(rec, self.taker_settled(terms))?.flatten();
        let Some(x) = rec.preimage.filter(|_| settled.is_none()) else {
            return Ok(settled);
        };
        let events = rec.log.len();
        let r = if rec.claim.is_some() {
            self.claiming(rec, terms)
        } else {
            self.maker_claim_c1(rec, terms, x)
        };
        passing(rec, r)?;
        if rec.state.is_final() {
            // The end is decided for both locks together.
            rec.state = State::Claiming;
            rec.log.truncate(events);
        }
        Ok(passing(rec, self.taker_settled(terms))?.flatten())
    }

    /// Take back after T2 what is unspent at the address of the maker's lock, one output after the
    /// other: those of the agreed amount first, then the largest that are worth their fee.
    fn watch_refunds(&self, rec: &mut SwapRecord, terms: &Terms, found: &[Found]) -> Result<Open> {
        let mut open = Open::default();
        let view = self.view(terms.direction.c2());
        let due = match passing(rec, view)? {
            Some(v) if refund_open(terms.t2, &v) => Some(v.height_max),
            _ => None,
        };
        for f in found {
            let own = f.value == terms.amount_c2;
            let spent = passing(rec, self.spent(terms, &f.lock, terms.confirmations_c2))?;
            if let Some(Spent::Final { with_x }) = spent {
                open.refunded |= own && !with_x;
                continue;
            }
            if !own && passing(rec, self.worth_its_fee(rec, terms, f))? == Some(false) {
                continue;
            }
            open.held = open.held.max(if own { Held::Own } else { Held::Other });
            // One refund at a time: its fee is followed until it is final.
            if let (Some(height), Some(spent)) = (due, spent)
                && !open.refunding
            {
                let mine = rec.watch.as_ref().and_then(|w| w.refunding) == Some(f.lock);
                if spent == Spent::No || mine {
                    open.refunding = true;
                    let r = self.refund_found(rec, terms, f, mine, height);
                    passing(rec, r)?;
                }
            }
        }
        Ok(open)
    }

    /// Send the refund of `f`, or go on with the one sent before (`sent`).
    fn refund_found(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        f: &Found,
        sent: bool,
        height: u64,
    ) -> Result<()> {
        if sent && let Some(refund) = rec.refund.clone() {
            let conf = self.resend_if_unknown(rec, &refund)?;
            if let Some(child) = rec.cpfp.clone() {
                self.resend_if_unknown(rec, &child)?;
            }
            if conf.is_some_and(|c| c >= DONE_CONFIRMATIONS) {
                return Ok(());
            }
            return match f.lock {
                LockOutPoint::Lataris { .. } => self
                    .ltr_fee_step(rec, LtrTxKind::Refund, &refund, None)
                    .map(|_| ()),
                LockOutPoint::Bitcoin { outpoint }
                    if rec
                        .bumped_at
                        .is_some_and(|h| height >= h.saturating_add(BUMP_AFTER_BLOCKS)) =>
                {
                    watchdog::bump(self, rec, terms, outpoint, f.value, &refund, height)
                }
                LockOutPoint::Bitcoin { .. } => Ok(()),
            };
        }
        let raw = match f.lock {
            LockOutPoint::Lataris { outpoint } => {
                let leaf = terms.lataris_tree(&*self.rules)?.maker;
                let (raw, plan) =
                    self.ltr_leaf_spend(rec, outpoint, f.value, &leaf, None, terms.t2)?;
                let by = terms
                    .t2
                    .saturating_add(Timeouts::for_direction(terms.direction).r);
                self.follow_ltr(rec, LtrTxKind::Refund, &raw, Some(&plan), f.value, by);
                raw
            }
            LockOutPoint::Bitcoin { outpoint } => {
                let rate = self
                    .btc
                    .deadline_fee_estimate(watchdog::REFUND_TARGET)
                    .max(FeeRate::MIN_RELAY);
                rec.bumped_at = Some(height);
                watchdog::btc_refund_at(self, rec, terms, outpoint, f.value, rate)?
            }
        };
        rec.refund = Some(raw.clone());
        rec.cpfp = None;
        if let Some(w) = rec.watch.as_mut() {
            w.refunding = Some(f.lock);
        }
        self.persist_then_send(rec, &raw, "refund of what was found at the lock's address")
    }
}

/// What keeps a watched swap open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Held {
    /// Nothing at the maker's lock.
    #[default]
    Nothing,
    /// Only a payment that is not the size of the maker's lock.
    Other,
    /// An output as large as the maker's lock is unspent: coins of the maker may be at risk.
    Own,
}

/// What a step found at the maker's lock.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Open {
    /// What is unspent there.
    pub held: Held,
    /// A refund is on its way.
    pub refunding: bool,
    /// An output as large as the maker's lock came back.
    pub refunded: bool,
}

/// `r`, or `None` with a note in `rec` when a source failed or disagreed, or a transaction was refused:
/// the other parts of a step go on, and the next step tries again.
fn passing<T>(rec: &mut SwapRecord, r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_passing(&e) => {
            rec.attention.push(e.to_string());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
