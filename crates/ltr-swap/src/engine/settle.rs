//! A step of a Bitcoin-pair swap that has a lock out, on either side: what the chains show of the two locks is read
//! into [`Facts`], [`crate::course::next`] decides, and that is done here.
//!
//! Until its claim only the taker knows x, and it waits with that for the agreed confirmations, for enough time
//! before T2, and after a restore for the user's word on the amount. All of that keeps x from being shown for
//! too little. Once a claim was sent, or a spend of one of the locks shows x, which proves itself whoever shows it,
//! there is nothing left to protect, and the maker can take the taker's lock at any time. So its own is claimed at
//! once, at whatever amount, also after T2, over a refund that is only in the mempool, and also where one source
//! alone shows it: a claim of an output that is not there fails, and gives nothing away.
//!
//! What cannot be read, built or sent is noted, and holds up nothing else of the step.

use crate::allowance::sending;
use crate::btc::build::{DUST_P2WPKH, HtlcSpend, claim_vsize};
use crate::btc::fees::{FeeRate, fee_cap};
use crate::btc::tx::OutPoint;
use crate::chain::ChainId;
use crate::course::{self, Depth, Facts, Lock, May, Next};
use crate::engine::restore::min_restored_lock;
use crate::engine::watching::Spent;
use crate::engine::{BUMP_AFTER_BLOCKS, Engine, is_passing, watchdog};
use crate::error::{Result, SwapError};
use crate::lataris::bump::LtrTxKind;
use crate::lataris::{BuiltLeaf, LeafSpendPlan};
use crate::record::{LockOutPoint, RawTx, Role, State, SwapRecord};
use crate::terms::{Signed, Terms};
use crate::timeouts::{Refusal, Window, confirmations, freshness, i3, refund_open};

/// Fee target (blocks) of the taker's first claim, which has no rival before T2.
const CLAIM_TARGET: u16 = 2;

/// An output at the address of the other side's lock.
#[derive(Clone, Copy)]
pub(crate) struct Candidate {
    lock: LockOutPoint,
    value: u64,
    /// It is there: enough sources show it, or its proof does.
    fact: bool,
}

/// What a step sees of the other side's lock.
struct Other {
    seen: Lock,
    /// The output that the swap is about.
    lock: Option<Candidate>,
    /// Others that may be it.
    more: Vec<Candidate>,
    /// What the checks say about showing x for it, and why.
    may: May,
    why: String,
}

impl Other {
    const fn not_looked_at() -> Self {
        Self {
            seen: Lock::Unclear,
            lock: None,
            more: Vec::new(),
            may: May::Later,
            why: String::new(),
        }
    }
}

/// `r`, or `None` with a note in `rec` when a source failed or disagreed, a transaction was refused, or the wallet
/// is locked: the other parts of a step go on, and the next step tries again.
pub(crate) fn passing<T>(rec: &mut SwapRecord, r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_passing(&e) || matches!(e, SwapError::Locked(_)) => {
            rec.attention.push(e.to_string());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

impl Spent {
    /// The lock that is spent like that, or open. Whether a spend shows x that the sources do not agree about cannot
    /// be told: one of them can put an x that it knows into its copy of a refund, whose id does not cover that.
    pub(crate) const fn as_lock(self) -> Lock {
        let (with_x, depth) = match self {
            Self::No => return Lock::Open,
            Self::Pending {
                with_x,
                mined: false,
                ..
            } => (with_x, Depth::Waiting),
            Self::Pending { with_x, .. } => (with_x, Depth::Mined),
            Self::Final { with_x } => (Some(with_x), Depth::Final),
        };
        match with_x {
            Some(true) => Lock::Claimed(depth),
            Some(false) => Lock::Back(depth),
            None => Lock::Unclear,
        }
    }
}

/// Of how many inputs of a lock that is not shown the spends are looked for.
const MOST_INPUTS: usize = 32;

impl Engine {
    /// x as this wallet has it: read from a chain, or from its words while they are in memory.
    fn known_x(&self, rec: &SwapRecord) -> Result<[u8; 32]> {
        match (rec.preimage, rec.role) {
            (Some(x), _) => Ok(x),
            (None, Role::Taker) => self.keys.preimage(rec.n).map(|x| *x),
            (None, Role::Maker) => Err(SwapError::Source {
                source_name: "the claim of this maker's lock".into(),
                detail: "x is not read yet".into(),
            }),
        }
    }

    /// A step of a swap whose lock is out.
    pub(crate) fn settle(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<()> {
        let own = self.own_seen(rec, terms)?;
        // One source that shows x is enough.
        if rec.preimage.is_none()
            && let Some(lock) = rec.own_outpoint
        {
            let x = self.find_preimage(terms, &lock);
            rec.preimage = passing(rec, x)?.flatten();
        }
        let public = rec.preimage.is_some() || rec.claim.is_some();
        let other = match rec.role {
            _ if public => self.other_seen(rec, terms)?,
            Role::Taker => self.other_before_x(rec, terms)?,
            // A maker without x has nothing to claim.
            Role::Maker => Other::not_looked_at(),
        };
        let own_due = self.own_due(rec, terms)?;
        let facts = Facts {
            role: rec.role,
            state: rec.state,
            own,
            other: other.seen,
            own_due,
            other_due: own_due && self.other_due(rec, terms),
            x_public: rec.preimage.is_some() || rec.claim.is_some(),
            may: other.may,
        };
        let next = course::next(&facts);
        let state = next.state(&facts);
        let (claim, refund) = match next {
            Next::End(end) => {
                if let (Lock::Claimed(_), Some(c)) = (other.seen, &other.lock) {
                    found_amount(rec, terms, c);
                }
                self.set_state(rec, state, end.why(rec.role));
                return Ok(());
            }
            Next::Go { claim, refund, .. } => (claim, refund),
            Next::Lock | Next::Watch => {
                return Err(SwapError::Store("a lock is out already".into()));
            }
        };
        if claim {
            if state == State::Claiming && rec.state != state && rec.claim.is_some() {
                let why = "going on with the claim of the other side's lock";
                self.set_state(rec, state, why);
            }
            let sent = sending(|| self.claim_shown(rec, terms, &other));
            passing(rec, sent)?;
        }
        if refund {
            if !matches!(rec.state, State::RefundPending | State::Refunding) {
                self.set_state(rec, State::RefundPending, course::due(rec.role));
            }
            let sent = sending(|| watchdog::take_back(self, rec, terms));
            passing(rec, sent)?;
        }
        if !claim && !refund && rec.state != state {
            self.set_state(rec, state, course::waiting(&facts, &other.why));
        }
        if let Some(note) = course::note(&facts, claim, self.clock.now() > terms.lock_by) {
            rec.attention.push(note.into());
        }
        Ok(())
    }

    /// Where `lock` stands. A claim or a refund of this record's own is known by its id: no source has to say whether
    /// it shows x.
    fn seen(
        &self,
        rec: &SwapRecord,
        terms: &Terms,
        lock: &LockOutPoint,
        agreed: u32,
    ) -> Result<Lock> {
        let id = |raw: Option<&RawTx>| raw.and_then(|raw| raw.txid().ok());
        let (claim, refund) = (id(rec.claim.as_ref()), id(rec.refund.as_ref()));
        if let LockOutPoint::Bitcoin { .. } = lock {
            // One of them that is final: nothing that a source shows beside it counts.
            let depth = self.final_depth(ChainId::Bitcoin, agreed);
            let last = |id: Option<[u8; 32]>, spends| {
                id.filter(|_| spends == Some(*lock)).is_some_and(
                    |id| matches!(self.btc.confirmations(&id), Ok(Some(c)) if c >= depth),
                )
            };
            if last(claim, rec.other_outpoint) {
                return Ok(Lock::Claimed(Depth::Final));
            }
            if last(refund, rec.own_outpoint) {
                return Ok(Lock::Back(Depth::Final));
            }
        }
        let ours = |by: &[u8; 32]| {
            if claim == Some(*by) {
                Some(true)
            } else {
                (refund == Some(*by)).then_some(false)
            }
        };
        Ok(self.spent_as(terms, lock, agreed, ours)?.as_lock())
    }

    /// Where this wallet's own lock stands. While it is not shown by enough sources, it is sent again. Once its output
    /// was seen, it is missing only when every one of them says so: one that does not know it any more, or does not
    /// answer, holds no refund up.
    fn own_seen(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<Lock> {
        let mut known = true;
        if let Some(raw) = rec.own_lock.clone() {
            let sent = self.resend_if_unknown(rec, &raw);
            known = passing(rec, sent)? != Some(None);
            let followed = self.follow_own_lock(rec, terms, &raw);
            passing(rec, followed)?;
        }
        let agreed = watchdog::own_confirmations(rec, terms);
        if !known {
            let never = self.never_mined(rec, agreed);
            if passing(rec, never)? == Some(true) {
                return Ok(Lock::Never);
            }
        }
        let Some(own) = rec.own_outpoint else {
            return Ok(if rec.own_lock.is_none() {
                Lock::Never
            } else {
                Lock::Missing
            });
        };
        let seen = self.seen(rec, terms, &own, agreed);
        Ok(match passing(rec, seen)? {
            None => Lock::Unclear,
            Some(Lock::Open) if !known && self.unknown_to_all(rec)? => Lock::Missing,
            Some(Lock::Open) if !known => Lock::Unclear,
            Some(seen) => seen,
        })
    }

    /// Whether the own Bitcoin lock, which is not shown, can never be mined: by the word of enough sources another
    /// transaction has spent one of its inputs, as deep as a spend has to be to be final.
    fn never_mined(&self, rec: &SwapRecord, agreed: u32) -> Result<bool> {
        let Some(raw @ RawTx::Bitcoin { .. }) = &rec.own_lock else {
            return Ok(false);
        };
        let lock = raw.as_bitcoin()?;
        let depth = self.final_depth(ChainId::Bitcoin, agreed);
        for input in lock.inputs.iter().take(MOST_INPUTS) {
            let Some(other) = self.btc.find_spend(&input.prevout)? else {
                continue;
            };
            let other = other.txid();
            if other != lock.txid() && self.btc.confirmations(&other)?.is_some_and(|c| c >= depth) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether every source says that it does not know the own lock's transaction.
    fn unknown_to_all(&self, rec: &SwapRecord) -> Result<bool> {
        Ok(match &rec.own_lock {
            Some(raw @ RawTx::Bitcoin { .. }) => self.btc.unknown_to_all(&raw.txid()?),
            // (The node is the user's own.)
            _ => true,
        })
    }

    /// Whether this wallet can take back its lock: its time has come, or the refund that it holds was co-signed by
    /// the maker (an early abort). On Bitcoin its time has also come by this device's clock and by one server, or by
    /// the clock alone while they do not agree on a time: a server that is silent holds nothing up, and one that is
    /// given a refund too early refuses it, which costs nothing.
    fn own_due(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<bool> {
        if rec.state == State::Refunding && rec.refund.is_some() {
            return Ok(true);
        }
        let (chain, t, _) = watchdog::own_leg(rec, terms);
        let view = passing(rec, self.view(chain))?;
        if view.as_ref().is_some_and(|v| refund_open(t, v)) {
            return Ok(true);
        }
        let by_clock = chain == ChainId::Bitcoin && self.clock.now() > t;
        Ok(by_clock && view.is_none_or(|v| v.mtp_max > t))
    }

    /// Whether the other side can take back its own; by this device's clock while that chain cannot be read.
    fn other_due(&self, rec: &SwapRecord, terms: &Terms) -> bool {
        let (chain, _, t) = other_leg(rec.role, terms);
        self.view(chain)
            .map_or_else(|_| self.clock.now() >= t, |v| refund_open(t, &v))
    }

    /// The other side's lock before x is known to anybody else: the agreed amount, by the word of enough sources,
    /// and whether the taker's checks allow a claim.
    fn other_before_x(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<Other> {
        let mut other = Other::not_looked_at();
        let c2 = terms.direction.c2();
        let found = self.find_lock(terms, c2, terms.amount_c2);
        let Some(found) = passing(rec, found)? else {
            return Ok(other);
        };
        let Some((lock, deep)) = found else {
            other.seen = Lock::Missing;
            return Ok(other);
        };
        rec.other_outpoint = Some(lock);
        // (A claim of before a wipe shows x.)
        let shown = self.find_preimage(terms, &lock);
        if let Some(x) = passing(rec, shown)?.flatten() {
            rec.preimage = Some(x);
            return self.other_seen(rec, terms);
        }
        let seen = self.seen(rec, terms, &lock, terms.confirmations_c2);
        other.seen = passing(rec, seen)?.unwrap_or(Lock::Unclear);
        other.lock = Some(Candidate {
            lock,
            value: terms.amount_c2,
            fact: true,
        });
        if matches!(rec.state, State::Locked | State::Claiming) && other.seen == Lock::Open {
            let checked = self.may_show_x(rec, terms, deep);
            (other.may, other.why) = passing(rec, checked)?.unwrap_or((May::Later, String::new()));
        }
        Ok(other)
    }

    /// Whether the taker may show x for the maker's lock, which is `deep` blocks deep (I3 and what else keeps x
    /// from being shown for too little).
    fn may_show_x(&self, rec: &mut SwapRecord, terms: &Terms, deep: u64) -> Result<(May, String)> {
        let later = |why: String| Ok((May::Later, why));
        let c2 = terms.direction.c2();
        if deep < u64::from(confirmations(c2, self.networks).max(terms.confirmations_c2)) {
            return later(String::new());
        }
        // A restored swap does not know the agreed amount: it never reveals x for less than
        // the restore minimum (a dust payment to the lock).
        if rec.restored && terms.amount_c2 < min_restored_lock(c2) {
            let why = "the lock found is too small to claim: refunding at T1 instead";
            rec.attention.push(why.into());
            return later(why.into());
        }
        let view = self.view(c2)?;
        let (now, limit) = (self.clock.now(), freshness(c2, self.networks));
        match i3(&Window::of(terms), &view, now, limit) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not claiming yet: {r}"));
                return later(r.to_string());
            }
            Err(r) => {
                let why = format!("I3 refused ({r}): never revealing; refund at T1");
                return Ok((May::Never, why));
            }
        }
        // The user, not the chains, knows whether that is the amount agreed on. I3 goes first:
        // unconfirmed when its time passes, the swap refunds like any other left too late.
        if rec.awaits_amount(terms) {
            let why = super::restore::CONFIRM_AMOUNT;
            rec.attention.push(why.into());
            return later(why.into());
        }
        Ok((May::Now, String::new()))
    }

    /// Where the other side's lock stands once x is public.
    fn other_seen(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<Other> {
        let mut other = Other::not_looked_at();
        let all = self.candidates(rec, terms);
        let Some(all) = passing(rec, all)? else {
            return Ok(other);
        };
        let agreed = match rec.role {
            Role::Taker => terms.confirmations_c2,
            Role::Maker => terms.confirmations_c1,
        };
        let (mut returned, mut returning) = (false, false);
        for c in all {
            // (Not known: a claim does no harm.)
            let seen = self.seen(rec, terms, &c.lock, agreed);
            let seen = passing(rec, seen)?.unwrap_or(Lock::Unclear);
            let small = self.too_small(rec, terms, &c);
            let small = passing(rec, small)? == Some(true);
            match seen {
                Lock::Back(Depth::Final) => returned = true,
                Lock::Back(Depth::Mined) => returning = true,
                Lock::Claimed(Depth::Mined | Depth::Final) if other.lock.is_none() => {
                    (other.seen, other.lock) = (seen, Some(c));
                }
                Lock::Claimed(Depth::Mined | Depth::Final) => {}
                _ if small => {}
                _ if other.lock.is_none() && c.fact => {
                    (other.seen, other.lock) = (seen, Some(c));
                }
                _ => other.more.push(c),
            }
        }
        if other.lock.is_none() {
            other.seen = if !other.more.is_empty() {
                Lock::Unclear
            } else if returning {
                Lock::Back(Depth::Mined)
            } else if returned {
                Lock::Back(Depth::Final)
            } else {
                Lock::Missing
            };
        }
        Ok(other)
    }

    /// The outputs at the address of the other side's lock, spent or not: of the agreed amount, and for a swap rebuilt
    /// from the words, which does not know that, of any. Facts first, then the largest. A maker's is the one that
    /// it locked for.
    fn candidates(&self, rec: &SwapRecord, terms: &Terms) -> Result<Vec<Candidate>> {
        if rec.role == Role::Maker {
            let found = match rec.other_outpoint {
                Some(lock) => Some(lock),
                None => self
                    .find_lock(terms, terms.direction.c1(), terms.amount_c1)?
                    .map(|(lock, _)| lock),
            };
            let value = terms.amount_c1;
            let fact = true;
            return Ok(found
                .map(|lock| Candidate { lock, value, fact })
                .into_iter()
                .collect());
        }
        let amount = (!rec.restored).then_some(terms.amount_c2);
        let mut all: Vec<Candidate> = match terms.direction.c2() {
            ChainId::Bitcoin => self
                .btc
                .outputs_shown(&terms.btc_script_pubkey, amount, terms.bitcoin_since())
                .into_iter()
                .map(|(outpoint, value, fact)| Candidate {
                    lock: LockOutPoint::Bitcoin { outpoint },
                    value,
                    fact,
                })
                .collect(),
            _ => self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .into_iter()
                .filter(|o| amount.is_none_or(|a| a == o.value))
                .map(|o| Candidate {
                    lock: LockOutPoint::Lataris {
                        outpoint: o.outpoint,
                    },
                    value: o.value,
                    fact: true,
                })
                .collect(),
        };
        // (What this wallet claims was there; a server may hide it now.)
        if let Some(lock) = rec.other_outpoint.filter(|_| rec.claim.is_some())
            && !all.iter().any(|c| c.fact && c.lock == lock)
        {
            all.retain(|c| c.lock != lock);
            all.push(Candidate {
                lock,
                value: terms.amount_c2,
                fact: true,
            });
        }
        all.sort_by_key(|c| (!c.fact, u64::MAX - c.value));
        Ok(all)
    }

    /// This side's leaf for a claim of the other one's Lataris lock.
    fn claim_leaf(&self, rec: &SwapRecord, terms: &Terms) -> Result<BuiltLeaf> {
        match rec.role {
            Role::Taker => self.taker_leaf(rec, terms),
            Role::Maker => Ok(terms.lataris_tree(&*self.rules)?.maker),
        }
    }

    /// Whether `c` holds less than a claim of it costs at the least.
    fn too_small(&self, rec: &SwapRecord, terms: &Terms, c: &Candidate) -> Result<bool> {
        if !rec.restored {
            return Ok(false);
        }
        let (fee, dust) = match c.lock {
            LockOutPoint::Bitcoin { outpoint } => {
                let spend = HtlcSpend {
                    outpoint,
                    value: c.value,
                    params: terms.htlc_params()?,
                };
                let fee = FeeRate::MIN_RELAY
                    .fee_for(claim_vsize(&spend, &rec.payout.btc_script))
                    .ok_or_else(|| SwapError::overflow("fee"))?;
                if fee > fee_cap(c.value) {
                    return Ok(true);
                }
                (fee, DUST_P2WPKH)
            }
            LockOutPoint::Lataris { .. } => {
                let leaf = self.claim_leaf(rec, terms)?;
                let fee = self.ltr.leaf_spend_fee(leaf.bytes.len(), 1)?;
                (fee, min_restored_lock(ChainId::Lataris) / 100)
            }
        };
        Ok(c.value < fee.saturating_add(dust))
    }

    /// A claim of `c` with x at `rate` (Bitcoin; on Lataris its fee is followed from the least on).
    fn build_claim(
        &self,
        rec: &SwapRecord,
        terms: &Terms,
        c: &Candidate,
        x: [u8; 32],
        rate: FeeRate,
    ) -> Result<(RawTx, Option<LeafSpendPlan>)> {
        match c.lock {
            LockOutPoint::Bitcoin { outpoint } => {
                let raw = self.btc_claim(rec, terms, outpoint, c.value, &x, rate)?;
                Ok((raw, None))
            }
            LockOutPoint::Lataris { outpoint } => {
                let leaf = self.claim_leaf(rec, terms)?;
                let (raw, plan) = self.ltr_leaf_spend(rec, outpoint, c.value, &leaf, Some(x), 0)?;
                Ok((raw, Some(plan)))
            }
        }
    }

    /// Claim what a step saw of the other side's lock: go on with the claim that is out, or make one.
    fn claim_shown(&self, rec: &mut SwapRecord, terms: &Terms, other: &Other) -> Result<()> {
        if !other.more.is_empty() {
            let x = self.known_x(rec)?;
            for c in &other.more {
                let sent = self
                    .build_claim(rec, terms, c, x, self.rival_rate())
                    .and_then(|(raw, _)| self.send(&raw));
                if let Err(e) = sent {
                    rec.attention
                        .push(format!("a claim of what one source shows is not sent: {e}"));
                }
            }
        }
        if let Some(c) = &other.lock {
            return self.claim_lock(rec, terms, c);
        }
        // (Where the lock stands cannot be read: the claim that is out is sent again.)
        if let Some(claim) = rec.claim.clone() {
            self.resend_if_unknown(rec, &claim)?;
        }
        Ok(())
    }

    /// The rate of a Bitcoin claim that has a rival (I4: the 1-block estimate × 1.5).
    fn rival_rate(&self) -> FeeRate {
        self.btc
            .deadline_fee_estimate(1)
            .max(FeeRate::MIN_RELAY)
            .scaled(3, 2)
            .unwrap_or(FeeRate::MIN_RELAY)
    }

    /// Claim `c`, or go on with the claim of it that is out: sent again while no source knows it, and at a higher fee
    /// while it is in no block (Bitcoin: RBF; Lataris: [`crate::lataris::bump`]).
    fn claim_lock(&self, rec: &mut SwapRecord, terms: &Terms, c: &Candidate) -> Result<()> {
        if rec.other_outpoint == Some(c.lock)
            && let Some(claim) = rec.claim.clone()
        {
            self.resend_if_unknown(rec, &claim)?;
            if let RawTx::Lataris(_) = &claim {
                let x = self.known_x(rec).ok();
                self.ltr_fee_step(rec, LtrTxKind::Claim, &claim, x)?;
            }
            if let (LockOutPoint::Bitcoin { outpoint }, RawTx::Bitcoin { .. }) = (c.lock, &claim) {
                self.bump_btc_claim(rec, terms, (outpoint, c.value), &claim)?;
            }
            return Ok(());
        }
        let x = self.known_x(rec)?;
        let first = rec.role == Role::Taker && rec.preimage.is_none() && rec.claim.is_none();
        let before = rec.clone();
        let rate = if first {
            self.btc.deadline_fee_estimate(CLAIM_TARGET)
        } else {
            self.rival_rate()
        };
        let (raw, plan) = self.build_claim(rec, terms, c, x, rate)?;
        found_amount(rec, terms, c);
        if let Some(plan) = &plan {
            // From then on the other side's refund competes with it.
            let (_, _, t) = other_leg(rec.role, terms);
            self.follow_ltr(rec, LtrTxKind::Claim, &raw, Some(plan), c.value, t);
        } else {
            rec.bumped_at = self.view(ChainId::Bitcoin).ok().map(|v| v.height_max);
        }
        rec.claim = Some(raw.clone());
        let why = match rec.role {
            _ if first => "claiming the maker's lock (x revealed)",
            Role::Taker => "x is public: claiming the maker's lock",
            Role::Maker => "x revealed: claiming the taker's lock",
        };
        self.set_state(rec, State::Claiming, why);
        // The record has the claim before its first byte leaves: from then on x counts as public, also if the app ends
        // here, or if a server took it and its answer is lost.
        let may_have_left = self.persist_then_try(rec, &raw, "claim")?;
        if first && !may_have_left {
            rec.put_back(before);
        }
        Ok(())
    }

    /// Replace a Bitcoin claim that waited [`BUMP_AFTER_BLOCKS`] blocks at twice its fee.
    fn bump_btc_claim(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        (outpoint, value): (OutPoint, u64),
        claim: &RawTx,
    ) -> Result<()> {
        let height = self.view(ChainId::Bitcoin)?.height_max;
        // (Not known when the claim was sent: it waits from now on.)
        let sent = *rec.bumped_at.get_or_insert(height);
        if height < sent.saturating_add(BUMP_AFTER_BLOCKS) {
            return Ok(());
        }
        let tx = claim.as_bitcoin()?;
        let paid = super::spent_value(&tx, &rec.payout.btc_script).unwrap_or(0);
        let fee = value.saturating_sub(paid);
        let vsize = tx.vsize().max(1);
        let rate = FeeRate(fee.saturating_mul(2_000) / vsize);
        let Ok(x) = self.known_x(rec) else {
            return Ok(());
        };
        let bumped = self.btc_claim(rec, terms, outpoint, value, &x, rate)?;
        if bumped.txid()? != claim.txid()? {
            rec.claim = Some(bumped.clone());
            rec.bumped_at = Some(height);
            self.persist_then_send(rec, &bumped, "claim fee bump (RBF)")?;
        }
        Ok(())
    }

    /// Claim the taker's lock of a swap that is only watched with x, once it is seen.
    pub(crate) fn claim_watched(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        x: [u8; 32],
    ) -> Result<()> {
        rec.preimage = Some(x);
        let other = self.other_seen(rec, terms)?;
        if other.lock.is_none() {
            rec.attention
                .push("x is revealed but the taker's lock is not found".into());
        }
        if matches!(
            other.seen,
            Lock::Claimed(Depth::Mined | Depth::Final) | Lock::Back(Depth::Mined | Depth::Final)
        ) {
            return Ok(());
        }
        sending(|| self.claim_shown(rec, terms, &other))
    }
}

/// The other side's lock is `c`. A swap that was rebuilt from the words gets what is there.
fn found_amount(rec: &mut SwapRecord, terms: &Terms, c: &Candidate) {
    rec.other_outpoint = Some(c.lock);
    if rec.role == Role::Taker && rec.restored && c.value != terms.amount_c2 {
        let found = Terms {
            amount_c2: c.value,
            ..terms.clone()
        };
        rec.terms = Signed {
            bytes: found.encode(),
            signature: Vec::new(),
        };
    }
}

/// The chain, the agreed amount and the refund time of the other side's lock.
fn other_leg(role: Role, terms: &Terms) -> (ChainId, u64, u64) {
    match role {
        Role::Taker => (terms.direction.c2(), terms.amount_c2, terms.t2),
        Role::Maker => (terms.direction.c1(), terms.amount_c1, terms.t1),
    }
}
