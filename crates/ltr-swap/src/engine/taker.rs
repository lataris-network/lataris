//! The taker's side: accept terms, fund C1, claim C2 with `x`, or refund C1 at T1.

use ltr_crypto::mldsa::{PublicKey, Signature, verify};

use crate::btc::build::funding;
use crate::btc::fees::{FeeRate, ladder};
use crate::btc::quorum::Trace;
use crate::btc::script::p2wpkh;
use crate::btc::tx::OutPoint;
use crate::course::{self, Facts, Lock, May, Next};
use crate::engine::Engine;
use crate::error::{Result, SwapError};
use crate::lataris::bump::LtrTxKind;
use crate::lataris::{LeafSpendPlan, TREE_SIGNING_CONTEXT, sign_tree};
use crate::memo::{MemoFields, random_nonce, seal};
use crate::protocol::{AbortRequest, AcceptRequest, MakerApi};
use crate::record::{LockOutPoint, Payout, RawTx, Role, State, SwapRecord};
use crate::store::SwapStore;
use crate::terms::{Direction, Quote, Signed, TakerExpectation, Terms, check_terms_for_taker};
use crate::timeouts::{Refusal, Window, i1};

/// An index found unused, for one swap ([`Engine::taker_index`]).
#[derive(Debug)]
pub struct SwapIndex(pub(crate) u32);

/// How many indices [`take_index`] tries before giving up.
const FRESH_INDEX_TRIES: u32 = 20;

/// Take the first index from `counter` on that is `free`. It counts as used from here on, and so do those
/// passed over; if none is found, none does: what a source said of them is asked again next time.
pub(crate) fn take_index(
    counter: &dyn SwapStore,
    mut free: impl FnMut(u32) -> Result<bool>,
) -> Result<SwapIndex> {
    let mut n = counter.index()?;
    for _ in 0..FRESH_INDEX_TRIES {
        if !free(n)? {
            n = n
                .checked_add(1)
                .ok_or_else(|| SwapError::overflow("index"))?;
            continue;
        }
        if let Some(passed) = n.checked_sub(1) {
            counter.bump_index_past(passed)?;
        }
        // Each index is given out once: another start may have come first.
        if counter.next_index()? == n {
            return Ok(SwapIndex(n));
        }
        n = counter.index()?;
    }
    Err(SwapError::Key("no unused swap index in 20 tries".into()))
}
/// How many indices with a transaction its own source cannot give `fresh_index` passes over.
const UNSERVED_SKIPS: u32 = 3;
/// Fee target (blocks) of the funding transaction: the maker needs it K deep before `lock_by`
/// ([`crate::timeouts::LOCK_WAIT_MULTIPLE`] counts on it being mined about a block after it is sent).
const FUND_TARGET: u16 = 2;
/// The funding transaction pays at most this share of the swap amount in fees, in basis points
/// (10 %); above it the swap waits for a saner rate.
const MAX_FUNDING_FEE_BPS: u64 = 1_000;

impl Engine {
    /// Accept the maker's signed `quote`: send `H` and this wallet's keys, check the signed
    /// terms (both locks rebuilt), store the swap. Nothing is locked yet.
    pub fn taker_accept(
        &self,
        maker: &dyn MakerApi,
        maker_pk: &PublicKey,
        quote: &Signed,
        maker_url: Option<String>,
    ) -> Result<[u8; 16]> {
        let index = self.taker_index(maker_pk, quote)?;
        self.taker_accept_at(index, maker, maker_pk, quote, maker_url)
    }

    /// The first part of [`Self::taker_accept`]: check `quote` and find an index never used. This
    /// asks the chains, which may take minutes when a server is slow; nothing of a swap is changed
    /// yet, so other swaps can go on meanwhile. The counter hands out each index once.
    pub fn taker_index(&self, maker_pk: &PublicKey, quote: &Signed) -> Result<SwapIndex> {
        self.checked_quote(maker_pk, quote)?;
        self.fresh_index()
    }

    fn checked_quote(&self, maker_pk: &PublicKey, quote: &Signed) -> Result<Quote> {
        self.new_swaps_open()?;
        if !quote.verify(maker_pk, &self.genesis) {
            return Err(SwapError::Refused(
                "the quote is not signed by this maker".into(),
            ));
        }
        let q = Quote::decode(&quote.bytes)?;
        if q.networks != self.networks {
            return Err(SwapError::Refused("the quote is for other networks".into()));
        }
        if self.clock.now() > q.expires {
            return Err(SwapError::Refused("the quote has expired".into()));
        }
        self.trees_active()?;
        Ok(q)
    }

    /// The second part of [`Self::taker_accept`]: ask the maker and store the swap at `index`.
    #[allow(clippy::needless_pass_by_value)] // one index, one swap
    pub fn taker_accept_at(
        &self,
        index: SwapIndex,
        maker: &dyn MakerApi,
        maker_pk: &PublicKey,
        quote: &Signed,
        maker_url: Option<String>,
    ) -> Result<[u8; 16]> {
        let SwapIndex(n) = index;
        let q = self.checked_quote(maker_pk, quote)?;
        let h = self.keys.hash_lock(n)?;
        let ltr_pk = self.keys.lataris_key(n)?.public_key();
        let btc_key = self.keys.htlc_key(n)?;
        let req = AcceptRequest {
            quote: quote.clone(),
            hash_lock: hex::encode(h),
            taker_ltr_pk: hex::encode(ltr_pk.as_bytes()),
            taker_btc_pk: hex::encode(btc_key.public()),
        };
        let signed = maker.accept(&req)?;
        if !signed.verify(maker_pk, &self.genesis) {
            return Err(SwapError::Refused(
                "the terms are not signed by this maker".into(),
            ));
        }
        let terms = Terms::decode(&signed.bytes)?;
        check_terms_for_taker(
            &terms,
            &TakerExpectation {
                quote: q,
                hash_lock: h,
                taker_ltr_pk: ltr_pk,
                taker_btc_pk: *btc_key.public(),
            },
            &*self.rules,
        )?;
        // Upper bounds on every time and count in the terms, against this wallet's own view
        // of both chains.
        crate::timeouts::bounded(&terms, &self.views(&terms)?)
            .map_err(|r| SwapError::Refused(r.to_string()))?;
        if self.store.get(&terms.swap_id)?.is_some() {
            return Err(SwapError::Refused("a swap with this id exists".into()));
        }
        let deposit = self.keys.deposit_key(n)?;
        let mut rec = SwapRecord {
            id: terms.swap_id,
            role: Role::Taker,
            n,
            terms: signed,
            maker_pk: maker_pk.as_bytes().to_vec(),
            state: State::Accepted,
            own_lock: None,
            own_outpoint: None,
            other_outpoint: None,
            claim: None,
            refund_ladder: Vec::new(),
            refund: None,
            cpfp: None,
            bumped_at: None,
            preimage: None,
            payout: Payout {
                btc_script: p2wpkh(deposit.public()),
                ltr_address: self.ltr.payout_address()?,
            },
            memo_nonce: random_nonce()?,
            maker_url,
            sibling: None,
            restored: false,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
            ltr_fees: crate::lataris::bump::LtrFees::default(),
            sweeps: Vec::new(),
            confirmed_amount: None,
            watch: None,
        };
        rec.sibling = Some(terms.lataris_tree(&*self.rules)?.taker_sibling().to_bytes());
        rec.note(self.clock.now(), "terms signed and both locks rebuilt");
        match self.store.put(&rec) {
            Err(SwapError::Stale(_)) => {
                return Err(SwapError::Refused("a swap with this id exists".into()));
            }
            r => r?,
        }
        Ok(rec.id)
    }

    /// The next index whose hash lock has no trace on any chain (design §4.2). Used once, `H_n`
    /// may have its `x` in the open, so doubt counts as used here: a payment to the deposit
    /// address proven in a block the sources do not share skips the index, and an address whose
    /// history cannot be read refuses the swap for now. A transaction its own source cannot give
    /// skips the index too, but only [`UNSERVED_SKIPS`] times: a source that lists one for every
    /// address makes them up. One that a restore from the words could miss is refused.
    fn fresh_index(&self) -> Result<SwapIndex> {
        let mut unserved = 0u32;
        take_index(&*self.store, |n| {
            self.within_reach(n)?;
            let deposit = p2wpkh(self.keys.deposit_key(n)?.public());
            let history = self
                .btc
                .script_history(&deposit, self.networks.bitcoin_since())?;
            let free = match self.btc.trace(&history, &deposit)? {
                Trace::None => true,
                Trace::Unserved => {
                    unserved = unserved.saturating_add(1);
                    unserved > UNSERVED_SKIPS
                }
                Trace::Disputed | Trace::Agreed => false,
            };
            Ok(free && !super::restore::index_used_on_lataris(self, n)?)
        })
    }

    /// The Bitcoin address to send the deposit to (the taker sells BTC).
    pub fn deposit_address(&self, id: &[u8; 16]) -> Result<String> {
        let rec = self
            .store
            .get(id)?
            .ok_or_else(|| SwapError::Store("no such swap".into()))?;
        crate::btc::address::from_script(
            &p2wpkh(self.keys.deposit_key(rec.n)?.public()),
            self.networks.bitcoin,
        )
    }

    pub(crate) fn taker_step(&self, rec: &mut SwapRecord) -> Result<()> {
        let terms = rec.terms()?;
        match rec.state {
            State::Accepted => self.taker_fund(rec, &terms),
            State::Locked | State::Claiming | State::RefundPending | State::Refunding => {
                self.settle(rec, &terms)
            }
            State::Done | State::Refunded | State::Lost | State::Abandoned | State::Watching => {
                Ok(())
            }
        }
    }

    /// Whether the taker may lock, and why not (I1).
    fn may_fund(&self, terms: &Terms) -> Result<(May, String)> {
        if let Err(e) = self.new_swaps_open() {
            return Ok((May::Never, format!("{e}: nothing was locked")));
        }
        if self.clock.now() > terms.fund_by {
            let why = "fund_by passed before funding: nothing was locked";
            return Ok((May::Never, why.into()));
        }
        Ok(match i1(&Window::of(terms), &self.views(terms)?) {
            Ok(()) => (May::Now, String::new()),
            Err(r @ Refusal::Stale(_)) => (May::Later, format!("not funding: {r}")),
            Err(r) => (May::Never, format!("I1 refused ({r}): ask for a new quote")),
        })
    }

    fn taker_fund(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<()> {
        let (may, why) = self.may_fund(terms)?;
        // (A taker locks once, and its record says so before the lock is sent.)
        let facts = Facts::unlocked(Role::Taker, may, Lock::Never, Lock::Unclear);
        let next = course::next(&facts);
        match next {
            Next::Lock => {}
            Next::End(_) => {
                self.set_state(rec, next.state(&facts), &why);
                return Ok(());
            }
            _ => {
                rec.attention.push(why);
                return Ok(());
            }
        }
        let tree = terms.lataris_tree(&*self.rules)?;
        let t1 = u32::try_from(terms.t1).map_err(|_| SwapError::overflow("T1"))?;
        let t2 = u32::try_from(terms.t2).map_err(|_| SwapError::overflow("T2"))?;
        let memo = seal(
            &*self.keys.memo_key(rec.n)?,
            &terms.hash_lock,
            rec.memo_nonce,
            &MemoFields {
                t1,
                t2,
                sibling: tree.taker_sibling().to_bytes(),
                maker_btc_pk: terms.maker_btc_pk,
            },
        );
        match terms.direction {
            Direction::SellLtrForBtc => {
                self.trees_active()?;
                let raw =
                    self.ltr
                        .build_fund_tree(&terms.lataris_root, terms.amount_c1, Some(&memo))?;
                let raw = RawTx::Lataris(raw);
                rec.own_lock = Some(raw.clone());
                // The maker needs it confirmed before `lock_by`.
                self.follow_ltr(
                    rec,
                    LtrTxKind::Lock,
                    &raw,
                    None,
                    terms.amount_c1,
                    terms.lock_by,
                );
                self.set_state(rec, State::Locked, "funded the Lataris lock");
                self.persist_then_send(rec, &raw, "Lataris lock")
            }
            Direction::SellBtcForLtr => self.taker_fund_btc(rec, terms, &memo),
        }
    }

    /// Fund the Bitcoin lock from this swap's own deposit address (the taker sells BTC).
    fn taker_fund_btc(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        memo: &[u8; crate::memo::MEMO_LEN],
    ) -> Result<()> {
        let key = self.keys.deposit_key(rec.n)?;
        let deposit = p2wpkh(key.public());
        // Only this swap's own deposit address, and only confirmed deposits.
        let utxos: Vec<_> = self
            .btc
            .script_utxos(&deposit, self.networks.bitcoin_since())?
            .into_iter()
            .filter(|u| u.height.is_some())
            .map(|u| crate::btc::build::DepositUtxo {
                outpoint: u.outpoint,
                value: u.value,
            })
            .collect();
        let rate = self.btc.fee_estimate(FUND_TARGET).max(FeeRate::MIN_RELAY);
        let params = terms.htlc_params()?;
        let tx = match funding(&utxos, &key, &params, terms.amount_c1, memo, &deposit, rate) {
            Ok(tx) => tx,
            Err(SwapError::Range(_)) => {
                let have: u64 = utxos.iter().map(|u| u.value).fold(0, u64::saturating_add);
                rec.attention.push(format!(
                    "waiting for a confirmed deposit: {have} of at least {} sats",
                    terms.amount_c1
                ));
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let paid_out = tx
            .outputs
            .iter()
            .try_fold(0u64, |s, o| s.checked_add(o.value))
            .ok_or_else(|| SwapError::overflow("outputs"))?;
        let spent = utxos
            .iter()
            .try_fold(0u64, |s, u| s.checked_add(u.value))
            .ok_or_else(|| SwapError::overflow("deposits"))?;
        let fee = spent.saturating_sub(paid_out);
        let most =
            u64::try_from(u128::from(terms.amount_c1) * u128::from(MAX_FUNDING_FEE_BPS) / 10_000)
                .unwrap_or(u64::MAX);
        if fee > most {
            rec.attention.push(format!(
                "not funding: the fee would be {fee} sats, more than {most} \
                 (10 % of the amount); waiting for a lower fee rate"
            ));
            return Ok(());
        }
        let lock = OutPoint {
            txid: tx.txid(),
            vout: 0,
        };
        rec.refund_ladder = self.refund_ladder(rec, terms, lock, terms.amount_c1)?;
        rec.own_outpoint = Some(LockOutPoint::Bitcoin { outpoint: lock });
        let raw = RawTx::bitcoin(&tx);
        rec.own_lock = Some(raw.clone());
        self.set_state(
            rec,
            State::Locked,
            "funded the Bitcoin lock; refunds pre-signed",
        );
        self.persist_then_send(rec, &raw, "Bitcoin lock")
    }

    /// The pre-signed refund ladder of this wallet's Bitcoin lock at `lock` holding `value`.
    pub(crate) fn refund_ladder(
        &self,
        rec: &SwapRecord,
        terms: &Terms,
        lock: OutPoint,
        value: u64,
    ) -> Result<Vec<RawTx>> {
        let key = self.keys.htlc_key(rec.n)?;
        let spend = crate::btc::build::HtlcSpend {
            outpoint: lock,
            value,
            params: terms.htlc_params()?,
        };
        let vsize = crate::btc::build::refund_vsize(&spend, &rec.payout.btc_script);
        let estimate = self.btc.fee_estimate(FUND_TARGET).max(FeeRate::MIN_RELAY);
        ladder(estimate, vsize, value)?
            .into_iter()
            .map(|fee| {
                crate::btc::build::refund(&spend, &key, &rec.payout.btc_script, fee)
                    .map(|t| RawTx::bitcoin(&t))
            })
            .collect()
    }

    /// Note the output of the own lock `raw` once it is seen, and speed that up while the swap waits
    /// for it ([`crate::lataris::bump`]).
    pub(crate) fn follow_own_lock(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        raw: &RawTx,
    ) -> Result<()> {
        if rec.own_outpoint.is_none()
            && let RawTx::Lataris(t) = raw
            && let Some(op) = self.own_ltr_outpoint(terms, &t.txid)?
        {
            rec.own_outpoint = Some(LockOutPoint::Lataris { outpoint: op });
        }
        if rec.state == State::Locked {
            self.ltr_fee_step(rec, LtrTxKind::Lock, raw, None)?;
        }
        Ok(())
    }

    /// Return the taker's LTR early through the joint leaf, co-signed by a maker that has not
    /// locked (the taker sells LTR).
    pub fn taker_abort(&self, id: &[u8; 16], maker: &dyn MakerApi) -> Result<State> {
        let lock = self.swap_lock(id);
        let _held = Self::hold(&lock);
        let mut rec = self
            .store
            .get(id)?
            .ok_or_else(|| SwapError::Store("no such swap".into()))?;
        let terms = rec.terms()?;
        if rec.restored
            || rec.role != Role::Taker
            || terms.direction != Direction::SellLtrForBtc
            || rec.state != State::Locked
        {
            return Err(SwapError::Refused(
                "an early abort needs this wallet's locked LTR".into(),
            ));
        }
        if rec.other_outpoint.is_some() {
            return Err(SwapError::Refused(
                "the maker has locked: claim or wait for T1".into(),
            ));
        }
        let Some(LockOutPoint::Lataris { outpoint }) = rec.own_outpoint else {
            return Err(SwapError::Refused("the lock is not seen yet".into()));
        };
        let tree = terms.lataris_tree(&*self.rules)?;
        let plan = LeafSpendPlan {
            outpoint,
            value: terms.amount_c1,
            leaf: tree.joint.bytes.clone(),
            path: tree.joint.path_bytes(),
            preimage: None,
            lock_time: 0,
            dest: rec.payout.ltr_address.clone(),
            fee: self.ltr.leaf_spend_fee(tree.joint.bytes.len(), 2)?,
        };
        let prepared = self.ltr.prepare_leaf_spend(&plan)?;
        let mine = sign_tree(&self.keys.lataris_key(rec.n)?, &prepared.message)?;
        let resp = maker.abort(&AbortRequest {
            swap_id: hex::encode(rec.id),
            prepared: prepared.clone(),
        })?;
        let theirs = hex::decode(&resp.signature).map_err(|e| SwapError::Decode(e.to_string()))?;
        let ok = Signature::from_slice(&theirs).is_ok_and(|s| {
            verify(
                &terms.maker_ltr_pk,
                &prepared.message,
                TREE_SIGNING_CONTEXT,
                &s,
            )
        });
        if !ok {
            return Err(SwapError::Refused(
                "the maker's abort signature does not verify".into(),
            ));
        }
        let raw = RawTx::Lataris(
            self.ltr
                .finish_leaf_spend(&prepared, &[Some(mine), Some(theirs)])?,
        );
        rec.refund = Some(raw.clone());
        self.set_state(
            &mut rec,
            State::Refunding,
            "early abort through the joint leaf",
        );
        self.persist_then_send(&mut rec, &raw, "joint abort")?;
        self.save(&mut rec)?;
        Ok(rec.state)
    }
}
