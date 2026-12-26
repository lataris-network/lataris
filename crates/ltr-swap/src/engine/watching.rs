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
//! A source that does not answer is never "nothing there", nor is what a node shows that is not at its
//! chain's tip, or for a swap from before a gap in the service's running only blocks of before it
//! ([`Engine::at_tip`]). One that makes a payment up stops a swap in which nothing is locked;
//! an x proves itself.

use ltr_crypto::hash::sha256;

use crate::allowance::sending;
use crate::btc::build::{DUST_P2WPKH, HtlcSpend, refund_vsize};
use crate::btc::fees::{FeeRate, fee_cap};
use crate::chain::{ChainId, TipView};
use crate::course::{self, Depth, Facts, Lock, May, Next};
use crate::engine::settle::passing;
use crate::engine::{BUMP_AFTER_BLOCKS, DONE_CONFIRMATIONS, Engine, watchdog};
use crate::error::{Result, SwapError};
use crate::lataris::LatarisChain;
use crate::lataris::bump::LtrTxKind;
use crate::record::{Found, LockOutPoint, Role, State, SwapRecord, Watch};
use crate::rounds::{BEFORE_GAP, gap_since};
use crate::terms::{Direction, Terms};
use crate::timeouts::{Timeouts, freshness, is_fresh, refund_open};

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
    Pending {
        /// The transaction that spends it.
        by: [u8; 32],
        /// It shows x; `None` while the sources do not agree whether it does.
        with_x: Option<bool>,
        /// It is in a block.
        mined: bool,
    },
    /// Spent for good, as deep as a lock has to be before it is claimed: with x, or without (a refund).
    Final {
        /// The spend shows x.
        with_x: bool,
    },
}

impl Spent {
    /// The spend `by`, with `confirmations`, which is final at `depth`. `with_x` is `None` while the sources
    /// do not agree whether it shows x: then it is not final.
    pub(crate) fn judged(
        by: [u8; 32],
        with_x: Option<bool>,
        confirmations: u64,
        depth: u64,
    ) -> Self {
        match with_x {
            Some(with_x) if confirmations >= depth => Self::Final { with_x },
            _ => Self::Pending {
                by,
                with_x,
                mined: confirmations > 0,
            },
        }
    }
}

impl Spent {
    /// Whether a refund can still take its place: nothing spends the output, or a transaction in no block does, such
    /// as a refund that an older copy of the record sent. The taker's claim with x only if `against_x`.
    pub(crate) const fn gives_way(self, against_x: bool) -> bool {
        match self {
            Self::No => true,
            Self::Pending {
                with_x,
                mined: false,
                ..
            } => matches!(with_x, Some(false)) || against_x,
            Self::Pending { .. } | Self::Final { .. } => false,
        }
    }
}

/// Whether a maker takes back its lock also against the taker's claim that waits to be mined, as [`course::next`]
/// has it: not while the claim of the taker's lock, which is `settled` or not, is all that it needs.
pub(crate) const fn against_x(settled: Option<bool>, t1_passed: bool) -> bool {
    matches!(settled, Some(false)) || settled.is_none() && t1_passed
}

/// The outputs to keep of all that were found.
pub(crate) fn kept(mut all: Vec<Found>, agreed: u64) -> Vec<Found> {
    all.sort_by_key(|f| (f.value != agreed, u64::MAX - f.value));
    all.truncate(KEPT);
    all
}

/// What a look at a watched swap saw.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)] // each is one thing that was looked at
pub(crate) struct Look {
    /// Both chains were read at their tips, and the address of the maker's lock.
    pub whole: bool,
    /// Nobody ever paid the maker's lock.
    pub unused: bool,
    /// The taker never paid its own.
    pub unpaid: bool,
    /// What is at the maker's lock.
    pub open: Open,
    /// The taker's lock is settled: claimed with x, or back.
    pub settled: Option<bool>,
    pub t1_passed: bool,
    pub x_known: bool,
}

impl Look {
    /// How the swap ends, if it does ([`course::next`]). In what is not a whole look a lock may be missed.
    pub(crate) fn ending(self) -> Option<(State, &'static str)> {
        let own = match self.open.held {
            _ if self.unused => Lock::Never,
            _ if !self.whole => Lock::Unclear,
            // (Both: more than one was paid there, and the taker has one of them.)
            Held::Nothing if self.open.claimed => Lock::Claimed(Depth::Final),
            // (Also if x is known: from a claim that lost to the refund.)
            Held::Nothing if self.open.refunded => Lock::Back(Depth::Final),
            Held::Nothing if self.x_known => Lock::Claimed(Depth::Final),
            Held::Nothing => Lock::Missing,
            Held::Own | Held::Other => Lock::Open,
        };
        let other = match self.settled {
            _ if self.unpaid => Lock::Never,
            Some(claimed) if self.whole => {
                if claimed {
                    Lock::Claimed(Depth::Final)
                } else {
                    Lock::Back(Depth::Final)
                }
            }
            _ => Lock::Unclear,
        };
        let facts = Facts {
            state: State::Watching,
            other_due: self.t1_passed,
            x_public: self.x_known,
            ..Facts::unlocked(Role::Maker, May::Never, own, other)
        };
        let next = course::next(&facts);
        let Next::End(end) = next else { return None };
        let why = if own == Lock::Never && other == Lock::Never {
            "neither side's lock was ever paid"
        } else {
            end.why(Role::Maker)
        };
        Some((next.state(&facts), why))
    }
}

/// Whether a maker that will not lock can give up its swap: only if both locks were read as never paid (`Ok(false)`).
pub(crate) fn gives_up(taker_paid: &Result<bool>, own_used: impl FnOnce() -> Result<bool>) -> bool {
    let seen = |paid: &Result<bool>| match paid {
        Ok(false) => Lock::Never,
        Ok(true) | Err(_) => Lock::Unclear,
    };
    let other = seen(taker_paid);
    let own = if other == Lock::Never {
        seen(&own_used())
    } else {
        Lock::Unclear
    };
    let facts = Facts::unlocked(Role::Maker, May::Never, own, other);
    matches!(course::next(&facts), Next::End(_))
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

/// An error if the Lataris node says that it is still catching up.
pub(crate) fn lataris_at_tip(ltr: &dyn LatarisChain) -> Result<()> {
    if ltr.at_tip()? {
        Ok(())
    } else {
        Err(SwapError::Refused(
            "the Lataris node has not caught up with its chain".into(),
        ))
    }
}

/// An error if the tip of `view` is older than `limit` seconds at `now`.
pub(crate) fn recent(view: &TipView, now: u64, limit: u64) -> Result<()> {
    if is_fresh(view, now, limit) {
        Ok(())
    } else {
        Err(SwapError::Refused(format!(
            "the newest {:?} block is too old: what it does not show may still be there",
            view.chain
        )))
    }
}

/// An error unless `view` is younger than `gap`, when the service ran again: a node put back together with
/// the records shows its chain as it was then, and the maker may have locked since.
pub(crate) fn younger(view: &TipView, gap: Option<u64>) -> Result<()> {
    if gap.is_none_or(|g| view.mtp_min > g) {
        Ok(())
    } else {
        Err(SwapError::Refused(format!(
            "the {:?} blocks may all be from before this service stood still: what they do not show may \
             still be there",
            view.chain
        )))
    }
}

impl Engine {
    /// When the gap in the service's running was noted before which `rec` was accepted, if there was one.
    fn gap(&self, rec: &SwapRecord) -> Result<Option<u64>> {
        gap_since(self.rounds.as_ref(), rec.n, || self.time())
    }

    /// An error unless `chain` is read at its tip for `rec`: its newest block is recent, the node has every
    /// block it knows of, and they go on after the last gap the swap is from before ([`younger`]). What is
    /// not there in an older view may be there all the same.
    fn at_tip(&self, rec: &SwapRecord, chain: ChainId) -> Result<()> {
        if chain == ChainId::Bitcoin {
            self.btc.at_tip()?;
        } else {
            lataris_at_tip(&*self.ltr)?;
        }
        let view = self.view(chain)?;
        let limit = freshness(chain, self.networks);
        recent(&view, self.clock.now(), limit)?;
        younger(&view, self.gap(rec)?)
    }

    /// Whether anybody ever paid the address of the maker's lock, any amount, spent or not, mempool
    /// included: one source showing it is enough. An error if that cannot be read up to the chain's tip.
    pub(crate) fn own_address_used(&self, rec: &SwapRecord, terms: &Terms) -> Result<bool> {
        let c2 = terms.direction.c2();
        let at_tip = self.at_tip(rec, c2);
        let used = match c2 {
            ChainId::Bitcoin => self
                .btc
                .ever_listed(&terms.btc_script_pubkey, terms.bitcoin_since())?,
            _ => !self.ltr.find_tree_outputs(&terms.lataris_root)?.is_empty(),
        };
        if used {
            Ok(true)
        } else {
            at_tip.map(|()| false)
        }
    }

    /// Whether the taker ever paid its lock (the agreed amount), spent or not, mempool included; an error
    /// as for [`Self::own_address_used`].
    fn taker_ever_paid(&self, rec: &SwapRecord, terms: &Terms) -> Result<bool> {
        let at_tip = self.at_tip(rec, terms.direction.c1());
        if self.taker_lock_seen(terms)? {
            return Ok(true);
        }
        at_tip?;
        Ok(false)
    }

    /// This maker locks nothing, for the reason `why`: the swap ends at once if neither lock was ever
    /// paid; if one was, or that cannot be read, it is watched.
    pub(crate) fn maker_ends(&self, rec: &mut SwapRecord, terms: &Terms, why: &str) {
        let paid = self.taker_ever_paid(rec, terms);
        if gives_up(&paid, || self.own_address_used(rec, terms)) {
            self.set_state(rec, State::Abandoned, why);
        } else {
            self.start_watching(rec, why);
        }
    }

    /// Whether this maker may lock for `rec`: not if it was accepted before a gap in the service's running
    /// ([`crate::rounds`]). Then it is only watched from here on.
    pub(crate) fn may_lock(&self, rec: &mut SwapRecord) -> Result<bool> {
        let may = self.gap(rec)?.is_none();
        if !may {
            self.start_watching(rec, BEFORE_GAP);
        }
        Ok(may)
    }

    /// Whether this maker cannot have locked for `rec`, a swap from before a gap in the service's running: it
    /// locks only once the taker's lock has the agreed confirmations, and blocks of after the gap show fewer
    /// (or no lock). An error while that cannot be read yet. Seen once, it stays true, for the maker does not
    /// lock for this swap any more: so it is kept ([`Watch::never_locked`]).
    fn never_locked(&self, rec: &SwapRecord, terms: &Terms) -> Result<bool> {
        if rec.watch.as_ref().is_some_and(|w| w.never_locked) {
            return Ok(true);
        }
        let c1 = terms.direction.c1();
        // (First the tip, then the lock: a block in between adds a confirmation.)
        self.at_tip(rec, c1)?;
        let lock = self.find_lock(terms, c1, terms.amount_c1)?;
        Ok(lock.is_none_or(|(_, conf)| conf < u64::from(terms.confirmations_c1)))
    }

    /// Keep in `rec` that this maker cannot have locked for it, if it can be asked for the taker's early way
    /// out: later the taker's lock is too deep to tell. (What cannot be read is noted by the rest of the look.)
    fn note_never_locked(&self, rec: &mut SwapRecord, terms: &Terms) {
        let never = terms.direction == Direction::SellLtrForBtc
            && matches!(self.gap(rec), Ok(Some(_)))
            && matches!(self.never_locked(rec, terms), Ok(true));
        if never && let Some(w) = rec.watch.as_mut() {
            w.never_locked = true;
        }
    }

    /// Refuses the taker's early way out unless this maker never locked for `rec`, which leaves the taker with
    /// both coins otherwise: by its record and the address of its lock, and after a gap in the service's
    /// running, when the record may be an older copy, by [`Self::never_locked`].
    pub(crate) fn may_cosign_abort(&self, rec: &SwapRecord, terms: &Terms) -> Result<()> {
        let refused = |why: &str| {
            Err(SwapError::Refused(format!(
                "{why}: no early abort, wait until the refund opens (T1)"
            )))
        };
        let used = self.own_address_used(rec, terms);
        if matches!(used, Ok(true)) {
            return refused("coins were paid to this maker's lock");
        }
        let never = match self.gap(rec) {
            Ok(None) => used.map(|_| true),
            Ok(Some(_)) => self.never_locked(rec, terms),
            Err(e) => Err(e),
        };
        match never {
            Ok(true) => Ok(()),
            Ok(false) => refused(
                "this maker's service stood still since the swap was accepted, and it may have locked before",
            ),
            Err(e) => Err(SwapError::Refused(format!(
                "whether this maker has locked is not known yet ({e}): ask again in some minutes, or wait until \
                 the refund opens (T1)"
            ))),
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
                .outputs_of(
                    &terms.btc_script_pubkey,
                    terms.bitcoin_since(),
                    terms.amount_c2,
                    KEPT,
                )?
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

    /// Whether `lock` is spent, and for good ([`Self::final_depth`]): with x, by any version of the claim
    /// (only the claimer's key makes one), or without. A reorganisation of fewer blocks could put the other
    /// side's spend in its place.
    pub(crate) fn spent(&self, terms: &Terms, lock: &LockOutPoint, agreed: u32) -> Result<Spent> {
        self.spent_as(terms, lock, agreed, |_| None)
    }

    /// The same; `known` says of a transaction whether it shows x, if this side knows that itself.
    pub(crate) fn spent_as(
        &self,
        terms: &Terms,
        lock: &LockOutPoint,
        agreed: u32,
        known: impl Fn(&[u8; 32]) -> Option<bool>,
    ) -> Result<Spent> {
        let (chain, by, with_x, confirmations) = match lock {
            LockOutPoint::Bitcoin { outpoint } => {
                let Some((by, with_x)) = self.btc.spend_shown(outpoint, &terms.hash_lock)? else {
                    return Ok(Spent::No);
                };
                let confirmations = self.btc.confirmations(&by)?;
                (ChainId::Bitcoin, by, with_x, confirmations.unwrap_or(0))
            }
            LockOutPoint::Lataris { outpoint } => {
                let Some(s) = self.ltr.find_spend(outpoint)? else {
                    return Ok(Spent::No);
                };
                let shows = |x: [u8; 32]| sha256(&x).to_bytes() == terms.hash_lock;
                let with_x = Some(s.preimage.is_some_and(shows));
                (ChainId::Lataris, s.txid, with_x, u64::from(s.confirmations))
            }
        };
        let depth = self.final_depth(chain, agreed);
        let with_x = known(&by).or(with_x);
        Ok(Spent::judged(by, with_x, confirmations, depth))
    }

    /// Whether the taker's lock is settled: `Some(true)` once it is claimed with x, `Some(false)` once
    /// every payment of the agreed amount is back with the taker (or enough sources show none).
    fn taker_settled(&self, terms: &Terms) -> Result<Option<bool>> {
        let locks: Vec<LockOutPoint> = match terms.direction.c1() {
            ChainId::Bitcoin => self
                .btc
                .lock_facts(
                    &terms.btc_script_pubkey,
                    Some(terms.amount_c1),
                    terms.bitcoin_since(),
                )?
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
        // (A source that does not answer shows no lock either: that is an error here.)
        let mut open = locks.is_empty() && self.taker_lock_seen(terms)?;
        for lock in &locks {
            match self.spent(terms, lock, terms.confirmations_c1)? {
                Spent::Final { with_x: true } => return Ok(Some(true)),
                Spent::Final { with_x: false } => {}
                Spent::No | Spent::Pending { .. } => open = true,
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
        let now = self.clock.now();
        // A whole look when one is due; between two, what the last one found.
        let due = rec.watch.as_ref().is_none_or(|w| now >= w.next);
        // Nothing ends by what a node shows that is behind, and the next look comes soon.
        let at_tip = due && {
            let both = self
                .at_tip(rec, terms.direction.c1())
                .and_then(|()| self.at_tip(rec, terms.direction.c2()));
            passing(rec, both)?.is_some()
        };
        let looked = if due {
            self.note_never_locked(rec, terms);
            passing(rec, self.found_at_own(terms))?
        } else {
            None
        };
        if let (Some(all), Some(w)) = (&looked, rec.watch.as_mut()) {
            w.found = kept(all.clone(), terms.amount_c2);
        }
        let found = rec.watch.as_ref().map_or(Vec::new(), |w| w.found.clone());

        let settled = self.watch_claim(rec, terms, &found)?;
        let t1_passed = passing(rec, self.view(terms.direction.c1()))?
            .is_some_and(|v| refund_open(terms.t1, &v));
        let against_x = against_x(settled, t1_passed);
        let open = self.watch_refunds(rec, terms, &found, against_x)?;

        let nothing_found = looked.as_ref().is_some_and(Vec::is_empty);
        let unpaid = match looked {
            Some(_) => passing(rec, self.taker_ever_paid(rec, terms))? == Some(false),
            None => false,
        };
        let unused = nothing_found
            && unpaid
            && passing(rec, self.own_address_used(rec, terms))? == Some(false);
        let look = Look {
            whole: at_tip && looked.is_some(),
            unused,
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
        let r = self.claim_watched(rec, terms, x);
        passing(rec, r)?;
        Ok(passing(rec, self.taker_settled(terms))?.flatten())
    }

    /// Take back after T2 what is unspent at the address of the maker's lock, one output after the
    /// other: those of the agreed amount first, then the largest that are worth their fee. `against_x`: also over a
    /// claim with x that is in no block ([`against_x`]).
    fn watch_refunds(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        found: &[Found],
        against_x: bool,
    ) -> Result<Open> {
        let mut open = Open::default();
        let view = self.view(terms.direction.c2());
        let due = match passing(rec, view)? {
            Some(v) if refund_open(terms.t2, &v) => Some(v.height_max),
            _ => None,
        };
        for f in found {
            let own = f.value == terms.amount_c2;
            let mine = rec.watch.as_ref().and_then(|w| w.refunding) == Some(f.lock);
            let spent = passing(rec, self.spent(terms, &f.lock, terms.confirmations_c2))?;
            if let Some(Spent::Final { with_x }) = spent {
                open.refunded |= own && !with_x;
                open.claimed |= own && with_x;
                continue;
            }
            if !own && passing(rec, self.worth_its_fee(rec, terms, f))? == Some(false) {
                continue;
            }
            open.held = open.held.max(if own { Held::Own } else { Held::Other });
            // One refund at a time: its fee is followed until it is final.
            if let (Some(height), Some(spent)) = (due, spent)
                && !open.refunding
                && (mine || spent.gives_way(against_x))
            {
                open.refunding = true;
                let r = sending(|| self.refund_found(rec, terms, f, mine, height));
                passing(rec, r)?;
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
    /// The taker has claimed one.
    pub claimed: bool,
}

impl Open {
    /// What `w` keeps of the step: whether coins of the maker are at risk, and whether the next step goes on
    /// at once. `paid` if this step saw whether the taker ever paid; `settled` if the taker's lock is.
    pub(crate) fn note_in(self, w: &mut Watch, paid: Option<bool>, settled: bool, x_known: bool) {
        if let Some(paid) = paid {
            w.unpaid = !paid;
        }
        // The kit locks after the taker: without a payment of the taker nothing there is its own.
        let own = self.held == Held::Own && !w.unpaid;
        // The limits say how much may be in swaps at once. This one is over for the taker; what a source
        // still shows at the maker's lock is only taken back, at once, for the taker may know x.
        w.at_risk = own && !settled;
        w.busy = own || self.refunding || (x_known && !settled);
    }
}
