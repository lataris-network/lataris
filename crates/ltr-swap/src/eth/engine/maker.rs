//! The maker's side of Ethereum pairs: sign quotes and terms, lock C2 after the taker's lock
//! (I2), read `x` and claim C1 at once (I4), or refund C2 at T2.

use ltr_crypto::mldsa::PublicKey;

use crate::chain::{ChainId, ChainTip};
use crate::error::{Result, SwapError};
use crate::eth::ZERO_ADDRESS;
use crate::eth::contract::Status;
use crate::eth::engine::EvmEngine;
use crate::eth::engine::taker::window;
use crate::eth::protocol::{EvmAcceptRequest, EvmStatusResponse};
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::eth::terms::{EvmDirection, EvmPair, EvmQuote, EvmTerms, TIMEOUTS_EVM};
use crate::lataris::bump::LtrTxKind;
use crate::record::{Role, State};
use crate::terms::Signed;
use crate::timeouts::{Refusal, i2, is_fresh, refund_open};

/// An acceptance checked against the chains ([`EvmEngine::maker_prepare`]), to be signed and stored
/// by [`EvmEngine::maker_commit`].
pub struct EvmAcceptance {
    quote: EvmQuote,
    hash_lock: [u8; 32],
    taker_ltr_pk: PublicKey,
    taker_eth: [u8; 20],
    fund_by: u64,
    lock_by: u64,
    t1: u64,
    t2: u64,
    /// Where the search for the taker's Ethereum lock starts.
    from_block: u64,
    now: u64,
}

impl EvmAcceptance {
    /// The swap's id.
    pub const fn id(&self) -> [u8; 16] {
        self.quote.quote_id
    }
}

impl EvmEngine {
    /// The maker's identity public key.
    pub fn maker_identity(&self) -> Result<PublicKey> {
        Ok(self.keys.maker_identity()?.public_key())
    }

    /// Both tips, refused when either is stale (`mtp` of Ethereum is the latest timestamp).
    fn fresh_tips(&self) -> Result<(ChainTip, ChainTip)> {
        let now = self.clock.now();
        let tip = |chain: ChainId| -> Result<ChainTip> {
            let v = self.view(chain)?;
            if !is_fresh(&v, now, self.freshness(chain)) {
                return Err(SwapError::Refused(Refusal::Stale(chain).to_string()));
            }
            Ok(ChainTip {
                height: v.height_max,
                hash: [0; 32],
                time: v.time_newest,
                mtp: v.mtp_max,
            })
        };
        Ok((tip(ChainId::Lataris)?, tip(ChainId::Ethereum)?))
    }

    /// The K of `chain` that terms carry.
    fn k_of(&self, chain: ChainId) -> u32 {
        match chain {
            ChainId::Ethereum => self.deployment().network.confirmations(),
            ChainId::Lataris | ChainId::Bitcoin => self.ltr_confirmations(),
        }
    }

    /// A signed quote on `pair`: the taker locks `amount_c1`, the maker `amount_c2`; valid
    /// `ttl` seconds. Refused while paused, on a stale tip, or for an asset not traded here.
    pub fn maker_quote(
        &self,
        pair: EvmPair,
        amount_c1: u128,
        amount_c2: u128,
        ttl: u64,
    ) -> Result<Signed> {
        crate::engine::check_main_open(self.lataris)?;
        if (self.paused)() {
            return Err(SwapError::Refused("paused".into()));
        }
        self.trees_active()?;
        self.deployment().token(pair.asset)?;
        let ltr = match pair.direction {
            EvmDirection::SellLtr => amount_c1,
            EvmDirection::BuyLtr => amount_c2,
        };
        if amount_c1 == 0 || amount_c2 == 0 || u64::try_from(ltr).is_err() {
            return Err(SwapError::Refused("amounts out of range".into()));
        }
        let (lataris_tip, eth_tip) = self.fresh_tips()?;
        let mut quote_id = [0u8; 16];
        getrandom::fill(&mut quote_id).map_err(|e| SwapError::Key(format!("randomness: {e}")))?;
        let q = EvmQuote {
            quote_id,
            lataris: self.lataris,
            chain_id: self.eth.chain_id(),
            contract: self.deployment().contract,
            pair,
            amount_c1,
            amount_c2,
            expires: self.clock.now().saturating_add(ttl),
            lataris_tip,
            eth_tip,
        };
        Signed::sign(&self.keys.maker_identity()?, &self.genesis, q.encode())
    }

    /// Accept a taker's acceptance of one of this maker's quotes: sign terms with
    /// `T_c = tip time_c + D_c` and store the swap ([`Self::maker_prepare`], then
    /// [`Self::maker_commit`]).
    pub fn maker_accept(&self, req: &EvmAcceptRequest) -> Result<Signed> {
        crate::engine::check_main_open(self.lataris)?;
        let prepared = self.maker_prepare(req)?;
        self.maker_commit(prepared)
    }

    /// Everything an acceptance reads from the chains (activation, both tips), and its checks.
    /// Nothing is stored, and no key index or address is taken: a maker may still refuse it for its
    /// limits.
    pub fn maker_prepare(&self, req: &EvmAcceptRequest) -> Result<EvmAcceptance> {
        crate::engine::check_main_open(self.lataris)?;
        self.trees_active()?;
        let identity = self.keys.maker_identity()?;
        if !req.quote.verify(&identity.public_key(), &self.genesis) {
            return Err(SwapError::Refused("not a quote of this maker".into()));
        }
        let q = EvmQuote::decode(&req.quote.bytes)?;
        let now = self.clock.now();
        if now > q.expires {
            return Err(SwapError::Refused("the quote has expired".into()));
        }
        if (self.paused)() {
            return Err(SwapError::Refused("paused".into()));
        }
        if self.store.get(&q.quote_id)?.is_some() {
            return Err(SwapError::Refused("the quote was already accepted".into()));
        }
        let hash_lock: [u8; 32] = hex::decode(&req.hash_lock)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| SwapError::Decode("hash lock: 32 bytes expected".into()))?;
        let taker_ltr_pk = PublicKey::from_slice(
            &hex::decode(&req.taker_ltr_pk).map_err(|e| SwapError::Decode(e.to_string()))?,
        )
        .map_err(|e| SwapError::Decode(format!("taker Lataris key: {e}")))?;
        if req.taker_eth == ZERO_ADDRESS {
            return Err(SwapError::Decode("the taker's address is zero".into()));
        }
        self.fresh_tips()?;
        let (c1, c2) = (q.pair.direction.c1(), q.pair.direction.c2());
        let schedule = crate::eth::terms::evm_schedule(self.lataris, q.pair.direction);
        let (fund_by, lock_by) = self.deadlines(now, &schedule)?;
        let mtp1 = self.view(c1)?.mtp_max;
        let mtp2 = self.view(c2)?.mtp_max;
        Ok(EvmAcceptance {
            hash_lock,
            taker_ltr_pk,
            taker_eth: req.taker_eth,
            fund_by,
            lock_by,
            t1: mtp1
                .checked_add(schedule.timeouts.d1)
                .ok_or_else(|| SwapError::overflow("T1"))?,
            t2: mtp2
                .checked_add(schedule.timeouts.d2)
                .ok_or_else(|| SwapError::overflow("T2"))?,
            from_block: self.search_start()?,
            now,
            quote: q,
        })
    }

    /// Sign the terms of a prepared acceptance, with the next key index, and store the swap (no chain
    /// read): created once, so of two acceptances of one quote racing only one stores its terms. The
    /// kit holds its acceptance lock around this alone.
    pub fn maker_commit(&self, prepared: EvmAcceptance) -> Result<Signed> {
        let EvmAcceptance {
            quote: q,
            hash_lock,
            taker_ltr_pk,
            taker_eth,
            fund_by,
            lock_by,
            t1,
            t2,
            from_block,
            now,
        } = prepared;
        // Once more: the chain reads of the preparation may have taken longer than the quote lasts.
        if self.clock.now() > q.expires {
            return Err(SwapError::Refused("the quote has expired".into()));
        }
        if (self.paused)() {
            return Err(SwapError::Refused("paused".into()));
        }
        if self.store.get(&q.quote_id)?.is_some() {
            return Err(SwapError::Refused("the quote was already accepted".into()));
        }
        let identity = self.keys.maker_identity()?;
        let (c1, c2) = (q.pair.direction.c1(), q.pair.direction.c2());
        let n = self.counter.next_index()?;
        let maker_eth = self.maker_address()?;
        let mut terms = EvmTerms {
            swap_id: q.quote_id,
            lataris: self.lataris,
            chain_id: q.chain_id,
            contract: q.contract,
            pair: q.pair,
            token: self.deployment().token(q.pair.asset)?,
            amount_c1: q.amount_c1,
            amount_c2: q.amount_c2,
            hash_lock,
            t1,
            t2,
            fund_by,
            lock_by,
            confirmations_c1: self.k_of(c1),
            confirmations_c2: self.k_of(c2),
            taker_ltr_pk,
            maker_ltr_pk: self.keys.lataris_key(n)?.public_key(),
            taker_eth,
            maker_eth,
            lataris_root: [0; 32],
        };
        terms.seal_locks(&*self.rules)?;
        terms.rebuild_check(&*self.rules)?;
        let signed = Signed::sign(&identity, &self.genesis, terms.encode())?;
        let mut rec = EvmSwapRecord {
            id: q.quote_id,
            role: Role::Maker,
            n,
            terms: signed.clone(),
            maker_pk: identity.public_key().as_bytes().to_vec(),
            state: State::Accepted,
            ltr_lock: None,
            ltr_outpoint: None,
            ltr_claim: None,
            ltr_refund: None,
            eth_memo: Vec::new(),
            eth_lock: None,
            eth_txs: Vec::new(),
            preimage: None,
            payout_ltr: self.ltr.payout_address()?,
            payout_eth: maker_eth,
            memo_nonce: [0; 4],
            maker_url: None,
            sibling: None,
            restored: false,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
            ltr_fees: crate::lataris::bump::LtrFees::default(),
            sweep_to: None,
            swept: false,
            eth_from_block: Some(from_block),
            owed_checked: false,
            confirmed_amount: None,
            watch: None,
        };
        rec.note(now, "terms signed");
        self.create(&rec, "the quote was already accepted")?;
        Ok(signed)
    }

    /// The maker's view of swap `id`.
    pub fn maker_status(&self, id: &[u8; 16]) -> Result<EvmStatusResponse> {
        let rec = self.get(id)?;
        let lock_tx = match rec.latest_tx(EthTxKind::Lock) {
            Some(t) => Some(hex::encode(t.hash)),
            None => rec.ltr_lock.as_ref().map(|t| hex::encode(t.txid)),
        };
        Ok(EvmStatusResponse {
            swap_id: hex::encode(rec.id),
            // For the taker a swap that is only watched is one this maker locks nothing for.
            state: match rec.state {
                State::Watching => State::Abandoned,
                state => state,
            },
            lock_tx,
        })
    }

    pub(crate) fn maker_step(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        let terms = rec.terms()?;
        if rec.watch.is_some() && !rec.state.is_final() {
            return self.maker_watch(rec, &terms);
        }
        match rec.state {
            State::Accepted => self.maker_wait_for_taker(rec, &terms),
            State::Locked => self.maker_wait_for_preimage(rec, &terms),
            State::Claiming => self.claiming(rec, &terms),
            State::RefundPending | State::Refunding => {
                // The taker may still claim C2 before the refund confirms: read x, claim C1.
                match self.maker_find_preimage(rec, &terms) {
                    Ok(Some(x)) => self.maker_claim_c1(rec, &terms, x),
                    Ok(None) => self.refund(rec, &terms),
                    Err(e) => {
                        // Operators that differ on the own Ethereum lock do not hold its refund: the
                        // contract refuses it once the lock is claimed.
                        if let Some(p) = rec.eth_lock
                            && terms.pair.direction == EvmDirection::SellLtr
                        {
                            self.refund_when_due(rec, &p, terms.t2);
                        }
                        Err(e)
                    }
                }
            }
            State::Done | State::Refunded | State::Abandoned | State::Watching => Ok(()),
        }
    }

    fn maker_wait_for_taker(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        if self.clock.now() > terms.lock_by {
            self.maker_ends(rec, terms, "lock_by passed: not locking");
            return Ok(());
        }
        // Unpaid: nothing of the taker's lock anywhere, mempool included, after fund_by and its
        // grace. A source that cannot be read stops this step instead (an error, not "nothing").
        if self.clock.now() > terms.fund_by.saturating_add(crate::engine::FUND_GRACE)
            && !self.taker_paid(rec, terms)?
        {
            self.maker_ends(
                rec,
                terms,
                "fund_by passed and no lock of the taker is visible: not locking",
            );
            return Ok(());
        }
        let k = u64::from(terms.confirmations_c1);
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let Some((op, conf)) = self.ltr_lock(terms, terms.ltr_amount()?)? else {
                    return Ok(());
                };
                if u64::from(conf) < k {
                    return Ok(());
                }
                rec.ltr_outpoint = Some(op);
            }
            EvmDirection::BuyLtr => {
                let want = terms.eth_lock(&[]);
                let Some(fact) = self.eth_lock_fact(&want, true, self.search_from(rec))? else {
                    return Ok(());
                };
                if fact.status != Status::Locked || !fact.decisive || fact.confirmations < k {
                    return Ok(());
                }
                rec.eth_lock = Some(fact.event.params);
                rec.eth_memo = fact.event.memo;
            }
        }
        if (self.paused)() {
            self.maker_ends(rec, terms, "paused: not locking (the taker refunds at T1)");
            return Ok(());
        }
        match i2(&window(terms), &self.views(terms)?) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not locking yet: {r}"));
                return Ok(());
            }
            Err(r) => {
                self.maker_ends(rec, terms, &format!("I2 refused ({r}): not locking"));
                return Ok(());
            }
        }
        // Never a second lock: this record may be an older copy, put back after the first was sent.
        if self.own_lock_used(terms)? {
            self.start_watching(
                rec,
                "this maker's lock was paid before, which this record does not explain: not locking",
            );
            return Ok(());
        }
        match terms.pair.direction {
            EvmDirection::SellLtr => self.send_lock(rec, terms, &[]),
            EvmDirection::BuyLtr => {
                self.trees_active()?;
                let raw =
                    self.ltr
                        .build_fund_tree(&terms.lataris_root, terms.ltr_amount()?, None)?;
                rec.ltr_lock = Some(raw.clone());
                // The taker claims only with R left before T2, after K confirmations.
                self.follow_ltr(
                    rec,
                    LtrTxKind::Lock,
                    &raw,
                    None,
                    terms.ltr_amount()?,
                    terms.t2.saturating_sub(TIMEOUTS_EVM.r),
                );
                self.set_state(rec, State::Locked, "locked LTR");
                self.send_ltr(rec, &raw, "Lataris lock")
            }
        }
    }

    fn maker_wait_for_preimage(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let Some(p) = rec.eth_lock else {
                    return Err(SwapError::Store("locked without an Ethereum lock".into()));
                };
                // Before any reading the sources must agree on: one of them hiding the claim
                // (or down, with two) must not keep the maker from x until T1.
                if let Some(x) = self.eth_preimage_seen(rec, terms) {
                    return self.maker_claim_c1(rec, terms, x);
                }
                self.refund_when_due(rec, &p, terms.t2);
                match self.status_of(&p)? {
                    Status::None => return self.own_lock_not_mined(rec, terms),
                    // Final only in the decisive block, like every refund.
                    Status::Refunded => return self.refund(rec, terms),
                    Status::Claimed | Status::Locked => {}
                }
                if let Some(x) = self.maker_find_preimage(rec, terms)? {
                    return self.maker_claim_c1(rec, terms, x);
                }
                if refund_open(terms.t2, &self.view(ChainId::Ethereum)?) {
                    self.set_state(
                        rec,
                        State::RefundPending,
                        "T2 passed and x was not revealed",
                    );
                    return self.refund(rec, terms);
                }
                Ok(())
            }
            EvmDirection::BuyLtr => {
                if let Some(raw) = rec.ltr_lock.clone() {
                    self.resend_ltr(rec, &raw)?;
                    if rec.ltr_outpoint.is_none() {
                        rec.ltr_outpoint = self
                            .ltr
                            .find_tree_outputs(&terms.lataris_root)?
                            .into_iter()
                            .find(|o| o.outpoint.txid == raw.txid)
                            .map(|o| o.outpoint);
                    }
                    self.ltr_fee_step(rec, LtrTxKind::Lock, &raw, None)?;
                }
                if let Some(x) = self.maker_find_preimage(rec, terms)? {
                    return self.maker_claim_c1(rec, terms, x);
                }
                if refund_open(terms.t2, &self.view(ChainId::Lataris)?) {
                    self.set_state(
                        rec,
                        State::RefundPending,
                        "T2 passed and x was not revealed",
                    );
                    return self.refund(rec, terms);
                }
                Ok(())
            }
        }
    }

    /// `x`, if the taker revealed it claiming the maker's lock: `Ok(None)` while that lock is not
    /// claimed. Once the maker's Ethereum lock is claimed, x is read from the claim's log; while no
    /// source shows it yet that is an error (the step notes it and tries again), never "nothing":
    /// a claim seen always leads to x and the maker's own claim (review E, H1).
    pub(crate) fn maker_find_preimage(
        &self,
        rec: &EvmSwapRecord,
        terms: &EvmTerms,
    ) -> Result<Option<[u8; 32]>> {
        if let Some(x) = rec.preimage {
            return Ok(Some(x));
        }
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let Some(p) = &rec.eth_lock else {
                    return Ok(None);
                };
                if let Some(x) = self.eth_preimage_seen(rec, terms) {
                    return Ok(Some(x));
                }
                if self.status_of(p)? != Status::Claimed {
                    return Ok(None);
                }
                self.eth
                    .preimage(&self.id_of(p), &terms.hash_lock, self.search_from(rec))?
                    .map(Some)
                    .ok_or_else(|| SwapError::Source {
                        source_name: "ethereum".into(),
                        detail: "the lock is claimed but no source shows the claim's x yet".into(),
                    })
            }
            EvmDirection::BuyLtr => match &rec.ltr_outpoint {
                Some(op) => self.ltr_preimage(terms, op),
                None => Ok(None),
            },
        }
    }

    /// x from a claim of the maker's Ethereum lock that any one source shows
    /// ([`crate::eth::quorum::EthQuorum::preimage_seen`]).
    fn eth_preimage_seen(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Option<[u8; 32]> {
        let p = rec.eth_lock.as_ref()?;
        self.eth
            .preimage_seen(&self.id_of(p), &terms.hash_lock, self.search_from(rec))
    }

    /// Claim the taker's lock with `x`, at once (I4).
    pub(crate) fn maker_claim_c1(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        x: [u8; 32],
    ) -> Result<()> {
        rec.preimage = Some(x);
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                let found = match rec.ltr_outpoint {
                    Some(op) => Some(op),
                    None => self.ltr_lock(terms, terms.ltr_amount()?)?.map(|(op, _)| op),
                };
                let Some(op) = found else {
                    rec.attention
                        .push("x is revealed but the taker's lock is not found".into());
                    return Ok(());
                };
                rec.ltr_outpoint = Some(op);
                let leaf = terms.lataris_tree(&*self.rules)?.maker;
                let amount = terms.ltr_amount()?;
                let (raw, plan) = self.ltr_leaf_spend(rec, op, amount, &leaf, Some(x), 0)?;
                // After T1 the taker's refund competes with it.
                self.follow_ltr(rec, LtrTxKind::Claim, &raw, Some(&plan), amount, terms.t1);
                rec.ltr_claim = Some(raw.clone());
                self.set_state(rec, State::Claiming, "x revealed: claiming the taker's LTR");
                self.send_ltr(rec, &raw, "claim")
            }
            EvmDirection::BuyLtr => {
                let Some(p) = rec.eth_lock else {
                    rec.attention
                        .push("x is revealed but the taker's lock is not known".into());
                    return Ok(());
                };
                self.send_claim(rec, &p, &x)
            }
        }
    }
}
