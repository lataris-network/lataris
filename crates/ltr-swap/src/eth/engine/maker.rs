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
use crate::record::{Role, State};
use crate::terms::Signed;
use crate::timeouts::{Refusal, i2, is_fresh, refund_open};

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
    /// `T_c = tip time_c + D_c` and store the swap.
    pub fn maker_accept(&self, req: &EvmAcceptRequest) -> Result<Signed> {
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
        let mtp1 = self.view(c1)?.mtp_max;
        let mtp2 = self.view(c2)?.mtp_max;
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
            t1: mtp1
                .checked_add(TIMEOUTS_EVM.d1)
                .ok_or_else(|| SwapError::overflow("T1"))?,
            t2: mtp2
                .checked_add(TIMEOUTS_EVM.d2)
                .ok_or_else(|| SwapError::overflow("T2"))?,
            fund_by: now.saturating_add(self.fund_by_secs),
            lock_by: now.saturating_add(self.lock_by_secs),
            confirmations_c1: self.k_of(c1),
            confirmations_c2: self.k_of(c2),
            taker_ltr_pk,
            maker_ltr_pk: self.keys.lataris_key(n)?.public_key(),
            taker_eth: req.taker_eth,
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
            sweep_to: None,
            swept: false,
        };
        rec.note(now, "terms signed");
        // Created once: of two acceptances of one quote racing, only one stores its terms.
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
            state: rec.state,
            lock_tx,
        })
    }

    pub(crate) fn maker_step(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        let terms = rec.terms()?;
        match rec.state {
            State::Accepted => self.maker_wait_for_taker(rec, &terms),
            State::Locked => self.maker_wait_for_preimage(rec, &terms),
            State::Claiming => self.claiming(rec, &terms),
            State::RefundPending | State::Refunding => {
                // The taker may still claim C2 before the refund confirms: read x, claim C1.
                if let Some(x) = self.maker_find_preimage(rec, &terms)? {
                    return self.maker_claim_c1(rec, &terms, x);
                }
                self.refund(rec, &terms)
            }
            State::Done | State::Refunded | State::Abandoned => Ok(()),
        }
    }

    fn maker_wait_for_taker(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        if self.clock.now() > terms.lock_by {
            self.set_state(rec, State::Abandoned, "lock_by passed: not locking");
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
                let Some(fact) = self.eth_lock_fact(&want, true)? else {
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
            self.set_state(
                rec,
                State::Abandoned,
                "paused: not locking (the taker refunds at T1)",
            );
            return Ok(());
        }
        match i2(&window(terms), &self.views(terms)?) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not locking yet: {r}"));
                return Ok(());
            }
            Err(r) => {
                self.set_state(
                    rec,
                    State::Abandoned,
                    &format!("I2 refused ({r}): not locking"),
                );
                return Ok(());
            }
        }
        match terms.pair.direction {
            EvmDirection::SellLtr => self.send_lock(rec, terms, &[]),
            EvmDirection::BuyLtr => {
                self.trees_active()?;
                let raw =
                    self.ltr
                        .build_fund_tree(&terms.lataris_root, terms.ltr_amount()?, None)?;
                rec.ltr_lock = Some(raw.clone());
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
                match self.status_of(&p)? {
                    Status::None => return self.own_lock_not_mined(rec, terms),
                    Status::Refunded => {
                        self.set_state(rec, State::Refunded, "the Ethereum lock was refunded");
                        return Ok(());
                    }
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

    /// `x`, if the taker revealed it claiming the maker's lock.
    fn maker_find_preimage(
        &self,
        rec: &EvmSwapRecord,
        terms: &EvmTerms,
    ) -> Result<Option<[u8; 32]>> {
        if let Some(x) = rec.preimage {
            return Ok(Some(x));
        }
        match terms.pair.direction {
            EvmDirection::SellLtr => match &rec.eth_lock {
                Some(p) => self.eth.preimage(&self.id_of(p), &terms.hash_lock),
                None => Ok(None),
            },
            EvmDirection::BuyLtr => match &rec.ltr_outpoint {
                Some(op) => self.ltr_preimage(terms, op),
                None => Ok(None),
            },
        }
    }

    /// Claim the taker's lock with `x`, at once (I4).
    fn maker_claim_c1(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, x: [u8; 32]) -> Result<()> {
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
                let raw = self.ltr_leaf_spend(rec, op, terms.ltr_amount()?, &leaf, Some(x), 0)?;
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
