//! A step of an Ethereum-pair swap that has a lock out, on either side: the same as [`crate::engine::settle`], by
//! the same rule ([`crate::course`]), with the contract in the place of one of the addresses.
//!
//! - A lock in the contract is claimed or back for good in a decisive block, by the word of all operators that
//!   answer. No operator alone ends a swap, and none hides a lock that another one shows open: where they do not
//!   agree, the claim and the refund go through each one that shows the lock open ([`super::claim`]).
//! - LTR are claimed or back for good K deep.
//! - A wallet restored from its words does not know the amount of the maker's lock. Once x is public it claims the
//!   largest that is there, and beside it those that single operators show.

use crate::allowance::sending;
use crate::chain::ChainId;
use crate::course::{self, Depth, Facts, Lock, May, Next};
use crate::engine::restore::min_restored_lock;
use crate::engine::watching::Spent;
use crate::error::{Result, SwapError};
use crate::eth::contract::{LockParams, Status, called_lock};
use crate::eth::engine::EvmEngine;
use crate::eth::engine::watchdog::Progress;
use crate::eth::engine::watching::passing;
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::eth::terms::EvmTerms;
use crate::lataris::bump::LtrTxKind;
use crate::lataris::{BuiltLeaf, LtrOutPoint};
use crate::record::{Role, State};
use crate::terms::Signed;
use crate::timeouts::{Refusal, i3, refund_open};

/// How many locks of one operator are looked at, the largest first.
const LOCKS_OF_ONE: usize = 4;

/// The other side's lock.
#[derive(Clone, Copy)]
enum Found {
    Eth(LockParams),
    Ltr(LtrOutPoint, u64),
}

/// What a step sees of the other side's lock.
struct Other {
    seen: Lock,
    lock: Option<Found>,
    /// Locks in the contract that not all operators show, but at least one shows open.
    more: Vec<LockParams>,
    /// What the checks say about showing x for it, and why.
    may: May,
    why: String,
}

impl Other {
    const fn not_seen() -> Self {
        Self {
            seen: Lock::Unclear,
            lock: None,
            more: Vec::new(),
            may: May::Later,
            why: String::new(),
        }
    }
}

/// Whether a claim of `rec` was made: x left with it.
fn claim_made(rec: &EvmSwapRecord) -> bool {
    rec.ltr_claim.is_some() || rec.latest_tx(EthTxKind::Claim).is_some()
}

impl EvmEngine {
    /// Claim the taker's lock with `x`, which it showed, or go on with that.
    pub(crate) fn maker_claim_c1(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        x: [u8; 32],
    ) -> Result<()> {
        rec.preimage = Some(x);
        let other = self.other_seen(rec, terms)?;
        match other.seen {
            Lock::Claimed(Depth::Mined | Depth::Final)
            | Lock::Back(Depth::Mined | Depth::Final) => Ok(()),
            Lock::Missing => {
                let why = "x is revealed but the taker's lock is not found";
                rec.attention.push(why.into());
                Ok(())
            }
            _ => sending(|| self.claim_shown(rec, terms, &other)),
        }
    }

    /// A step of a swap whose lock is out.
    pub(crate) fn advance(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let own = self.own_seen(rec, terms)?;
        self.look_for_x(rec, terms)?;
        let public = rec.preimage.is_some() || claim_made(rec) || matches!(own, Lock::Claimed(_));
        let other = match rec.role {
            _ if public => self.other_seen(rec, terms)?,
            Role::Taker => self.other_before_x(rec, terms)?,
            // A maker without x has nothing to claim.
            Role::Maker => Other::not_seen(),
        };
        let own_due = self.own_due(rec, terms, own)?;
        let facts = Facts {
            role: rec.role,
            state: rec.state,
            own,
            other: other.seen,
            own_due,
            other_due: own_due && self.other_due(rec.role, terms),
            x_public: rec.preimage.is_some() || claim_made(rec),
            may: other.may,
        };
        let next = course::next(&facts);
        let state = next.state(&facts);
        let (claim, refund) = match next {
            Next::End(end) => {
                if let (Lock::Claimed(_), Role::Taker) = (other.seen, rec.role) {
                    note_amount(rec, terms, other.lock);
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
            if state == State::Claiming && rec.state != state && claim_made(rec) {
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
            let sent = sending(|| self.take_back(rec, terms));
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

    /// Read x where the own lock is, or the other one's claim: one source that shows it is enough.
    fn look_for_x(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        if rec.preimage.is_some() {
            return Ok(());
        }
        rec.preimage = match own_chain(rec.role, terms) {
            ChainId::Ethereum => rec.eth_lock.as_ref().and_then(|p| {
                let from = self.search_from(rec);
                self.eth
                    .preimage_seen(&self.id_of(p), &terms.hash_lock, from)
            }),
            _ => match rec.ltr_outpoint {
                Some(op) => passing(rec, self.ltr_preimage(terms, &op))?.flatten(),
                None => None,
            },
        };
        Ok(())
    }

    /// Where the lock `p` in the contract stands. (What waits to be mined, the contract does not show.)
    fn eth_seen(&self, p: &LockParams) -> Result<Lock> {
        let latest = self.status_of(p)?;
        let spent: fn(Depth) -> Lock = match latest {
            Status::Locked => return Ok(Lock::Open),
            Status::None => return Ok(Lock::Missing),
            Status::Claimed => Lock::Claimed,
            Status::Refunded => Lock::Back,
        };
        let last = self.eth.decisive_status(&self.id_of(p)).ok() == Some(latest);
        Ok(spent(if last { Depth::Final } else { Depth::Mined }))
    }

    /// Where this side's own lock stands. While it is not there, it is sent again, or made again.
    fn own_seen(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Lock> {
        let agreed = match (rec.role, own_chain(rec.role, terms)) {
            (_, ChainId::Ethereum) => return self.own_eth_seen(rec, terms),
            (Role::Taker, _) => terms.confirmations_c1,
            (Role::Maker, _) => terms.confirmations_c2,
        };
        let followed = self.follow_ltr_lock(rec, terms);
        let known = passing(rec, followed)?;
        let Some(op) = rec.ltr_outpoint else {
            return Ok(if rec.ltr_lock.is_none() {
                Lock::Never
            } else {
                Lock::Missing
            });
        };
        let spent = self.ltr_spent(terms, &op, agreed);
        Ok(match passing(rec, spent)?.map(Spent::as_lock) {
            None => Lock::Unclear,
            Some(Lock::Open) if known == Some(false) => Lock::Missing,
            Some(seen) => seen,
        })
    }

    /// The own LTR lock: sent again while no node knows it, its output noted once seen, and its fee raised while the
    /// swap waits for it. Whether a node knew it.
    fn follow_ltr_lock(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<bool> {
        let Some(raw) = rec.ltr_lock.clone() else {
            return Ok(true);
        };
        let known = self.resend_ltr(rec, &raw)?.is_some();
        if rec.ltr_outpoint.is_none() {
            rec.ltr_outpoint = self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .into_iter()
                .find(|o| o.outpoint.txid == raw.txid)
                .map(|o| o.outpoint);
        }
        if rec.state == State::Locked {
            self.ltr_fee_step(rec, LtrTxKind::Lock, &raw, None)?;
        }
        Ok(known)
    }

    /// The own lock in the contract. One that was not mined yet is followed; when its nonce was taken or it reverted,
    /// it is built again while the deadline allows, and after that it is never made. One that is known from the chain
    /// alone (a swap rebuilt from the words) was there: no transaction of this record tells that it is gone, so it is
    /// looked for again.
    fn own_eth_seen(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Lock> {
        let Some(p) = rec.eth_lock else {
            return Ok(Lock::Never);
        };
        let Some(seen) = passing(rec, self.eth_seen(&p))? else {
            return Ok(Lock::Unclear);
        };
        if seen != Lock::Missing || rec.latest_tx(EthTxKind::Lock).is_none() {
            return Ok(seen);
        }
        let never = self.never_locked(rec, &p);
        if passing(rec, never)? != Some(true) {
            return Ok(Lock::Missing);
        }
        let deadline = match rec.role {
            Role::Taker => terms.fund_by,
            Role::Maker => terms.lock_by,
        };
        if rec.state != State::Locked || self.clock.now() > deadline {
            return Ok(Lock::Never);
        }
        let memo = rec.eth_memo.clone();
        let sent = self.send_lock(rec, terms, &memo);
        passing(rec, sent)?;
        Ok(Lock::Missing)
    }

    /// Whether the own lock `p`, which no operator shows, was never made: none of its transactions is on its way or in
    /// a block. The contract is read once more after them: a block that came in between holds the lock.
    fn never_locked(&self, rec: &mut EvmSwapRecord, p: &LockParams) -> Result<bool> {
        Ok(match self.track(rec, EthTxKind::Lock)? {
            Progress::Pending | Progress::Mined { success: true, .. } => false,
            Progress::Nothing | Progress::Dropped | Progress::Mined { .. } => {
                self.status_of(p)? == Status::None
            }
        })
    }

    /// Whether this side can take back its lock, which is as `own`. On Ethereum also once its time has come by this
    /// device's clock and by one operator: each is given the refund only once its own chain has come so far, and
    /// the contract refuses it before. While this clock is not there yet, the operators have to agree on the
    /// time and on the lock.
    fn own_due(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, own: Lock) -> Result<bool> {
        let t = own_time(rec.role, terms);
        let chain = own_chain(rec.role, terms);
        if chain == ChainId::Lataris && rec.state == State::Refunding && rec.ltr_refund.is_some() {
            return Ok(true);
        }
        let view = passing(rec, self.view(chain))?;
        let open = view.as_ref().is_some_and(|v| refund_open(t, v));
        if chain == ChainId::Lataris {
            return Ok(open);
        }
        Ok(if self.clock.now() >= t {
            view.is_none_or(|v| v.mtp_max >= t)
        } else {
            open && own != Lock::Unclear
        })
    }

    /// Whether the other side can take back its own; by this device's clock while that chain cannot be read.
    fn other_due(&self, role: Role, terms: &EvmTerms) -> bool {
        let (chain, t) = other_leg(role, terms);
        self.view(chain)
            .map_or_else(|_| self.clock.now() >= t, |v| refund_open(t, &v))
    }

    /// The other side's lock before x is known to anybody else: the agreed amount, by the word of enough operators,
    /// and whether the taker's checks allow a claim.
    fn other_before_x(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Other> {
        let mut other = Other::not_seen();
        // Whether it is deep enough to be claimed.
        let deep = if other_leg(rec.role, terms).0 == ChainId::Ethereum {
            let fact = self.eth_lock_fact(&terms.eth_lock(&[]), false, self.search_from(rec));
            let Some(fact) = passing(rec, fact)? else {
                return Ok(other);
            };
            let Some(fact) = fact else {
                other.seen = Lock::Missing;
                return Ok(other);
            };
            let p = fact.event.params;
            rec.eth_lock = Some(p);
            other.lock = Some(Found::Eth(p));
            other.seen = passing(rec, self.eth_seen(&p))?.unwrap_or(Lock::Unclear);
            fact.decisive && fact.confirmations >= u64::from(terms.confirmations_c2)
        } else {
            let amount = terms.ltr_amount()?;
            let Some(found) = passing(rec, self.ltr_lock(terms, amount))? else {
                return Ok(other);
            };
            let Some((op, confirmations)) = found else {
                other.seen = Lock::Missing;
                return Ok(other);
            };
            rec.ltr_outpoint = Some(op);
            other.lock = Some(Found::Ltr(op, amount));
            let spent = self.ltr_spent(terms, &op, terms.confirmations_c2);
            other.seen = passing(rec, spent)?.map_or(Lock::Unclear, Spent::as_lock);
            confirmations >= self.ltr_confirmations().max(terms.confirmations_c2)
        };
        if matches!(other.seen, Lock::Claimed(_)) {
            // By this wallet, before its device was wiped. (The x that it shows is kept: it stays public if a
            // reorganisation takes the claim back.)
            rec.preimage = match other.lock {
                Some(Found::Eth(p)) => {
                    let from = self.search_from(rec);
                    self.eth
                        .preimage_seen(&self.id_of(&p), &terms.hash_lock, from)
                }
                Some(Found::Ltr(op, _)) => passing(rec, self.ltr_preimage(terms, &op))?.flatten(),
                None => None,
            };
            return self.other_seen(rec, terms);
        }
        if matches!(rec.state, State::Locked | State::Claiming) && other.seen == Lock::Open && deep
        {
            let checked = self.may_show_x(rec, terms);
            (other.may, other.why) = passing(rec, checked)?.unwrap_or((May::Later, String::new()));
        }
        Ok(other)
    }

    /// Whether the taker may show x for the maker's lock, which is deep enough (I3 and what else keeps x from being
    /// shown for too little).
    fn may_show_x(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<(May, String)> {
        let c2 = terms.pair.direction.c2();
        let view = self.view(c2)?;
        let now = self.clock.now();
        match i3(&super::taker::window(terms), &view, now, self.freshness(c2)) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not claiming yet: {r}"));
                return Ok((May::Later, r.to_string()));
            }
            Err(r) => {
                let why = format!("I3 refused ({r}): never revealing; refund at T1");
                return Ok((May::Never, why));
            }
        }
        let least = if c2 == ChainId::Ethereum {
            super::restore::min_restored_lock(terms.pair.asset)
        } else {
            u128::from(min_restored_lock(ChainId::Lataris))
        };
        if rec.restored && terms.amount_c2 < least {
            let why = "the lock found is too small to claim: refunding at T1 instead";
            rec.attention.push(why.into());
            return Ok((May::Later, why.into()));
        }
        if super::restore::waits_for_amount(rec, terms) {
            return Ok((May::Later, String::new()));
        }
        Ok((May::Now, String::new()))
    }

    /// Where the other side's lock stands once x is public.
    fn other_seen(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Other> {
        if other_leg(rec.role, terms).0 != ChainId::Ethereum {
            return self.other_ltr_seen(rec, terms);
        }
        // (The lock that this wallet claims stays the one, unless it is back.)
        let known = rec
            .eth_lock
            .or_else(|| (!rec.restored).then(|| terms.eth_lock(&[])));
        if let Some(p) = known.filter(|_| !rec.restored || claim_made(rec)) {
            let seen = passing(rec, self.eth_seen(&p))?.unwrap_or(Lock::Unclear);
            if !rec.restored || seen != Lock::Back(Depth::Final) {
                rec.eth_lock = Some(p);
                return Ok(Other {
                    seen,
                    lock: Some(Found::Eth(p)),
                    ..Other::not_seen()
                });
            }
        }
        Ok(self.largest_eth_lock(rec, terms))
    }

    /// The maker's lock of a swap rebuilt from the words, which does not know its amount: the largest that the
    /// operators agree is there and that is not going back, else one that is, or that went back for good. Those that
    /// they do not agree about, and that one of them shows open, stand beside it, and while there is one, nothing is
    /// settled.
    fn largest_eth_lock(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Other {
        let mut other = Other::not_seen();
        let want = terms.eth_lock(&[]);
        let ours = |p: &LockParams| {
            let amount = want.amount;
            LockParams { amount, ..*p } == want
        };
        let from = self.search_from(rec);
        let shown = self
            .eth
            .locks_by_any(&want.hash_lock, from, LOCKS_OF_ONE, ours);
        let (mut returned, mut returning, mut unclear) = (None, None, false);
        for p in shown {
            match self.eth_seen(&p) {
                Ok(Lock::Back(Depth::Final)) => returned = returned.or(Some(p)),
                Ok(Lock::Back(_)) => returning = returning.or(Some(p)),
                // (Agreed on, and in a decisive block: a newer one can still be gone again.)
                Ok(seen) if self.decisive(&p) => {
                    (other.seen, other.lock) = (seen, Some(Found::Eth(p)));
                    break;
                }
                _ => {
                    unclear = true;
                    if !self.open_by(&p).is_empty() {
                        other.more.push(p);
                    }
                }
            }
        }
        if !other.more.is_empty() {
            other.seen = Lock::Unclear;
        } else if other.lock.is_none() {
            other.seen = match (returning, returned) {
                _ if unclear => Lock::Unclear,
                (Some(_), _) => Lock::Back(Depth::Mined),
                (None, Some(_)) => Lock::Back(Depth::Final),
                (None, None) => Lock::Missing,
            };
            other.lock = returning.or(returned).map(Found::Eth);
        }
        other
    }

    /// Whether the operators agree that `p` is in a decisive block.
    fn decisive(&self, p: &LockParams) -> bool {
        !matches!(
            self.eth.decisive_status(&self.id_of(p)),
            Ok(Status::None) | Err(_)
        )
    }

    /// The operators that show `p` open.
    fn open_by(&self, p: &LockParams) -> Vec<&str> {
        let id = self.id_of(p);
        let operators = self.eth.operators().enumerate();
        operators
            .filter(|(i, _)| matches!(self.eth.status_through(*i, &id), Ok(Status::Locked)))
            .map(|(_, operator)| operator)
            .collect()
    }

    /// Whether `operator` is given claims of `p`, which not all of them show. That cannot be told from a lock that it
    /// made up, and a claim of such a one costs its gas: so an operator gets those of one lock only beside the
    /// `agreed` one, its first.
    fn may_claim(
        &self,
        rec: &EvmSwapRecord,
        operator: &str,
        p: &LockParams,
        agreed: Option<&LockParams>,
    ) -> bool {
        let (chain_id, contract) = (self.eth.chain_id(), self.deployment().contract);
        let agreed = agreed.map(|p| self.id_of(p));
        rec.eth_txs
            .iter()
            .filter(|t| t.kind == EthTxKind::Claim && t.built_from.as_deref() == Some(operator))
            .filter_map(|t| called_lock(chain_id, &contract, &t.data))
            .find(|lock| Some(*lock) != agreed)
            .is_none_or(|first| first == self.id_of(p))
    }

    /// The outputs at the address of the other side's LTR lock, spent or not: the agreed amount, and for a swap
    /// rebuilt from the words, which does not know that, any, the largest first. The first that is claimed, or can
    /// be; else how the others went back.
    fn other_ltr_seen(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<Other> {
        let mut other = Other::not_seen();
        let agreed = match rec.role {
            Role::Taker => terms.confirmations_c2,
            Role::Maker => terms.confirmations_c1,
        };
        let Some(outputs) = passing(rec, self.ltr.find_tree_outputs(&terms.lataris_root))? else {
            return Ok(other);
        };
        let mut all: Vec<_> = outputs.iter().map(|o| (o.outpoint, o.value)).collect();
        if !rec.restored {
            let amount = terms.ltr_amount()?;
            all.retain(|(op, value)| *value == amount && rec.ltr_outpoint.is_none_or(|o| o == *op));
        }
        all.sort_by_key(|(_, value)| std::cmp::Reverse(*value));
        other.seen = Lock::Missing;
        for (op, value) in all {
            let spent = self.ltr_spent(terms, &op, agreed);
            let seen = passing(rec, spent)?.map_or(Lock::Unclear, Spent::as_lock);
            match seen {
                Lock::Back(Depth::Final) if other.seen == Lock::Missing => other.seen = seen,
                Lock::Back(Depth::Final) => {}
                Lock::Back(Depth::Mined) => other.seen = seen,
                Lock::Claimed(Depth::Mined | Depth::Final) => {
                    (other.seen, other.lock) = (seen, Some(Found::Ltr(op, value)));
                    break;
                }
                _ => {
                    let least = self.least_ltr(rec, terms);
                    if rec.restored && passing(rec, least)?.is_some_and(|least| value < least) {
                        continue;
                    }
                    (other.seen, other.lock) = (seen, Some(Found::Ltr(op, value)));
                    break;
                }
            }
        }
        Ok(other)
    }

    /// The least LTR that a claim of them leaves something of.
    fn least_ltr(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<u64> {
        let leaf = self.claim_leaf(rec, terms)?;
        let fee = self.ltr.leaf_spend_fee(leaf.bytes.len(), 1)?;
        Ok(fee.saturating_add(min_restored_lock(ChainId::Lataris) / 100))
    }

    /// This side's leaf for a claim of the other one's LTR.
    fn claim_leaf(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<BuiltLeaf> {
        match rec.role {
            Role::Taker => self.taker_leaf(rec, terms),
            Role::Maker => Ok(terms.lataris_tree(&*self.rules)?.maker),
        }
    }

    /// x as this side has it: read from a chain, or from the taker's words while they are in memory.
    fn known_x(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<[u8; 32]> {
        match (rec.preimage, rec.role) {
            (Some(x), _) => Ok(x),
            (None, Role::Taker) => Ok(*self.keys.evm_preimage(rec.n, &terms.hash_lock)?),
            (None, Role::Maker) => Err(SwapError::Source {
                source_name: "the claim of this maker's lock".into(),
                detail: "x is not read yet".into(),
            }),
        }
    }

    /// Claim what a step saw of the other side's lock: go on with the claim that is out, or make one.
    fn claim_shown(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, other: &Other) -> Result<()> {
        let first = rec.role == Role::Taker && rec.preimage.is_none() && !claim_made(rec);
        match other.lock {
            Some(Found::Ltr(op, value)) => return self.claim_ltr(rec, terms, op, value),
            Some(Found::Eth(p)) if first => {
                let x = self.known_x(rec, terms)?;
                return self.send_claim(rec, &p, &x);
            }
            _ => {}
        }
        let agreed = match other.lock {
            Some(Found::Eth(p)) => Some(p),
            _ => None,
        };
        let x = match self.known_x(rec, terms) {
            Ok(x) => x,
            Err(e) => {
                // (Locked: what was signed before is sent again.)
                if let Some(p) = agreed {
                    self.resend_openly(rec, EthTxKind::Claim, &self.id_of(&p));
                }
                return Err(e);
            }
        };
        if rec.state != State::Claiming && !claim_made(rec) {
            let why = "x is public: claiming the other side's lock";
            self.set_state(rec, State::Claiming, why);
        }
        if let Some(p) = agreed {
            if other.more.is_empty() {
                rec.eth_lock = Some(p);
                found_amount(rec, terms, p.amount);
            }
            self.claim_openly(rec, &p, &x)?;
        }
        // The largest last: at one nonce its claim goes over those of the smaller ones.
        for p in other.more.iter().rev() {
            let given = self
                .open_by(p)
                .iter()
                .any(|o| self.may_claim(rec, o, p, agreed.as_ref()));
            if given {
                self.claim_openly(rec, p, &x)?;
            }
        }
        Ok(())
    }

    /// Claim the other side's LTR at `op`, or go on with the claim of it that is out.
    pub(crate) fn claim_ltr(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        op: LtrOutPoint,
        value: u64,
    ) -> Result<()> {
        if let Some(raw) = rec
            .ltr_claim
            .clone()
            .filter(|_| rec.ltr_outpoint == Some(op))
        {
            self.resend_ltr(rec, &raw)?;
            let x = self.known_x(rec, terms).ok();
            return self.ltr_fee_step(rec, LtrTxKind::Claim, &raw, x);
        }
        let first = rec.role == Role::Taker && rec.preimage.is_none() && rec.ltr_claim.is_none();
        let before = rec.clone();
        let x = self.known_x(rec, terms)?;
        let leaf = self.claim_leaf(rec, terms)?;
        let (raw, plan) = self.ltr_leaf_spend(rec, op, value, &leaf, Some(x), 0)?;
        rec.ltr_outpoint = Some(op);
        if rec.role == Role::Taker {
            found_amount(rec, terms, u128::from(value));
        }
        // From then on the other side's refund competes with it.
        let (_, t) = other_leg(rec.role, terms);
        self.follow_ltr(rec, LtrTxKind::Claim, &raw, Some(&plan), value, t);
        rec.ltr_claim = Some(raw.clone());
        let why = match rec.role {
            _ if first => "claiming the maker's LTR (x revealed)",
            Role::Taker => "x is public: claiming the maker's LTR",
            Role::Maker => "x revealed: claiming the taker's LTR",
        };
        self.set_state(rec, State::Claiming, why);
        // (As for a claim on Ethereum: `send_claim`.)
        let may_have_left = self.try_ltr(rec, &raw, "claim")?;
        if first && !may_have_left {
            rec.put_back(before);
        }
        Ok(())
    }
}

/// The chain of `role`'s own lock.
pub(crate) const fn own_chain(role: Role, terms: &EvmTerms) -> ChainId {
    match role {
        Role::Taker => terms.pair.direction.c1(),
        Role::Maker => terms.pair.direction.c2(),
    }
}

/// When `role` can take back its own lock.
pub(crate) const fn own_time(role: Role, terms: &EvmTerms) -> u64 {
    match role {
        Role::Taker => terms.t1,
        Role::Maker => terms.t2,
    }
}

/// The chain and the refund time of the other side's lock.
fn other_leg(role: Role, terms: &EvmTerms) -> (ChainId, u64) {
    match role {
        Role::Taker => (terms.pair.direction.c2(), terms.t2),
        Role::Maker => (terms.pair.direction.c1(), terms.t1),
    }
}

/// The same for a lock that another device of these words claimed.
fn note_amount(rec: &mut EvmSwapRecord, terms: &EvmTerms, lock: Option<Found>) {
    match lock {
        Some(Found::Eth(p)) => {
            rec.eth_lock = Some(p);
            found_amount(rec, terms, p.amount);
        }
        Some(Found::Ltr(op, value)) => {
            rec.ltr_outpoint = Some(op);
            found_amount(rec, terms, u128::from(value));
        }
        None => {}
    }
}

/// Give `rec`, if it was rebuilt from the words, the amount that is in the maker's lock.
fn found_amount(rec: &mut EvmSwapRecord, terms: &EvmTerms, amount: u128) {
    if rec.restored && amount != terms.amount_c2 {
        let found = EvmTerms {
            amount_c2: amount,
            ..terms.clone()
        };
        rec.terms = Signed {
            bytes: found.encode(),
            signature: Vec::new(),
        };
    }
}
