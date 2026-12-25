//! The maker's side: sign quotes and terms, lock C2 after the taker's lock (I2), read `x` and
//! claim C1 at once (I4), or refund C2 at T2.

use ltr_crypto::mldsa::PublicKey;

use crate::btc::fees::FeeRate;
use crate::btc::script::p2wpkh;
use crate::btc::tx::OutPoint;
use crate::chain::{ChainId, ChainTip};
use crate::engine::{Engine, watchdog};
use crate::error::{Result, SwapError};
use crate::lataris::bump::LtrTxKind;
use crate::lataris::sign_tree;
use crate::protocol::{AbortRequest, AbortResponse, AcceptRequest, StatusResponse};
use crate::record::{LockOutPoint, Payout, RawTx, Role, State, SwapRecord};
use crate::terms::{Direction, Quote, Signed, Terms};
use crate::timeouts::{Refusal, Timeouts, Window, confirmations, freshness, i2, is_fresh};

/// An acceptance checked against the chains ([`Engine::maker_prepare`]), to be stored by
/// [`Engine::maker_commit`].
pub struct Acceptance {
    quote: Quote,
    hash_lock: [u8; 32],
    taker_ltr_pk: PublicKey,
    taker_btc_pk: [u8; 33],
    fund_by: u64,
    lock_by: u64,
    t1: u64,
    t2: u64,
    now: u64,
}

/// Fee target (blocks) of the maker's lock.
const LOCK_TARGET: u16 = 2;

impl Engine {
    fn fresh_tips(&self) -> Result<(ChainTip, ChainTip)> {
        let now = self.clock.now();
        let mut tips = Vec::new();
        for chain in [ChainId::Lataris, ChainId::Bitcoin] {
            let v = self.view(chain)?;
            if !is_fresh(&v, now, freshness(chain, self.networks)) {
                return Err(SwapError::Refused(format!("{}", Refusal::Stale(chain))));
            }
            tips.push(ChainTip {
                height: v.height_max,
                hash: [0; 32],
                time: v.time_newest,
                mtp: v.mtp_max,
            });
        }
        match tips.as_slice() {
            [l, b] => Ok((*l, *b)),
            _ => Err(SwapError::Range("tips".into())),
        }
    }

    /// The maker's identity public key.
    pub fn maker_identity(&self) -> Result<PublicKey> {
        Ok(self.keys.maker_identity()?.public_key())
    }

    /// A signed quote: the taker locks `amount_c1`, the maker `amount_c2`; valid `ttl` seconds.
    /// Refused while paused or while either chain's tip is stale.
    pub fn maker_quote(
        &self,
        direction: Direction,
        amount_c1: u64,
        amount_c2: u64,
        ttl: u64,
    ) -> Result<Signed> {
        self.new_swaps_open()?;
        if (self.paused)() {
            return Err(SwapError::Refused("paused".into()));
        }
        self.trees_active()?;
        let (lataris_tip, bitcoin_tip) = self.fresh_tips()?;
        let mut quote_id = [0u8; 16];
        getrandom::fill(&mut quote_id).map_err(|e| SwapError::Key(format!("randomness: {e}")))?;
        let q = Quote {
            quote_id,
            networks: self.networks,
            direction,
            amount_c1,
            amount_c2,
            expires: self.clock.now().saturating_add(ttl),
            lataris_tip,
            bitcoin_tip,
        };
        Signed::sign(&self.keys.maker_identity()?, &self.genesis, q.encode())
    }

    /// Accept a taker's acceptance of one of this maker's quotes: sign terms with
    /// `T_c = MTP_c + D_c` and store the swap ([`Self::maker_prepare`], then
    /// [`Self::maker_commit`]). Nothing is locked until the taker's lock has K confirmations.
    pub fn maker_accept(&self, req: &AcceptRequest) -> Result<Signed> {
        self.maker_commit(self.maker_prepare(req)?)
    }

    /// Everything an acceptance reads from the chains, and its checks. Nothing is stored, and no key
    /// index or address is taken: a maker may still refuse it for its limits.
    pub fn maker_prepare(&self, req: &AcceptRequest) -> Result<Acceptance> {
        self.new_swaps_open()?;
        let identity = self.keys.maker_identity()?;
        if !req.quote.verify(&identity.public_key(), &self.genesis) {
            return Err(SwapError::Refused("not a quote of this maker".into()));
        }
        let q = Quote::decode(&req.quote.bytes)?;
        let now = self.clock.now();
        if now > q.expires {
            return Err(SwapError::Refused("the quote has expired".into()));
        }
        if (self.paused)() {
            return Err(SwapError::Refused("paused".into()));
        }
        self.trees_active()?;
        if self.store.get(&q.quote_id)?.is_some() {
            return Err(SwapError::Refused("the quote was already accepted".into()));
        }
        let hash_lock = decode_array::<32>(&req.hash_lock, "hash lock")?;
        let taker_ltr_pk = PublicKey::from_slice(
            &hex::decode(&req.taker_ltr_pk).map_err(|e| SwapError::Decode(e.to_string()))?,
        )
        .map_err(|e| SwapError::Decode(format!("taker Lataris key: {e}")))?;
        let taker_btc_pk = decode_array::<33>(&req.taker_btc_pk, "taker Bitcoin key")?;
        if k256::PublicKey::from_sec1_bytes(&taker_btc_pk).is_err() {
            return Err(SwapError::Decode(
                "the taker's Bitcoin key is not a point".into(),
            ));
        }
        self.fresh_tips()?;
        let c1 = q.direction.c1();
        let c2 = q.direction.c2();
        let schedule = crate::timeouts::schedule(self.networks, q.direction);
        let (fund_by, lock_by) = self.deadlines(now, &schedule)?;
        let mtp1 = self.view(c1)?.mtp_max;
        let mtp2 = self.view(c2)?.mtp_max;
        Ok(Acceptance {
            hash_lock,
            taker_ltr_pk,
            taker_btc_pk,
            fund_by,
            lock_by,
            t1: mtp1
                .checked_add(schedule.timeouts.d1)
                .ok_or_else(|| SwapError::overflow("T1"))?,
            t2: mtp2
                .checked_add(schedule.timeouts.d2)
                .ok_or_else(|| SwapError::overflow("T2"))?,
            now,
            quote: q,
        })
    }

    /// Sign the terms of a prepared acceptance, with the next key index, and store the swap: no
    /// chain is read, so a maker can hold a lock on its book around this alone.
    pub fn maker_commit(&self, prepared: Acceptance) -> Result<Signed> {
        let Acceptance {
            quote: q,
            hash_lock,
            taker_ltr_pk,
            taker_btc_pk,
            fund_by,
            lock_by,
            t1,
            t2,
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
        let (c1, c2) = (q.direction.c1(), q.direction.c2());
        let n = self.store.next_index()?;
        let mut terms = Terms {
            swap_id: q.quote_id,
            networks: self.networks,
            direction: q.direction,
            amount_c1: q.amount_c1,
            amount_c2: q.amount_c2,
            hash_lock,
            t1,
            t2,
            fund_by,
            lock_by,
            confirmations_c1: confirmations(c1, self.networks),
            confirmations_c2: confirmations(c2, self.networks),
            taker_ltr_pk,
            maker_ltr_pk: self.keys.lataris_key(n)?.public_key(),
            taker_btc_pk,
            maker_btc_pk: *self.keys.htlc_key(n)?.public(),
            lataris_root: [0; 32],
            btc_script_pubkey: Vec::new(),
        };
        terms.seal_locks(&*self.rules)?;
        let signed = Signed::sign(&identity, &self.genesis, terms.encode())?;
        let mut rec = SwapRecord {
            id: q.quote_id,
            role: Role::Maker,
            n,
            terms: signed.clone(),
            maker_pk: identity.public_key().as_bytes().to_vec(),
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
                btc_script: p2wpkh(self.keys.deposit_key(n)?.public()),
                ltr_address: self.ltr.payout_address()?,
            },
            memo_nonce: [0; 4],
            maker_url: None,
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
        rec.note(now, "terms signed");
        // Created once: of two acceptances of one quote racing, only one stores its terms.
        match self.store.put(&rec) {
            Err(SwapError::Stale(_)) => {
                return Err(SwapError::Refused("the quote was already accepted".into()));
            }
            r => r?,
        }
        Ok(signed)
    }

    /// The maker's view of swap `id`.
    pub fn maker_status(&self, id: &[u8; 16]) -> Result<StatusResponse> {
        let rec = self
            .store
            .get(id)?
            .ok_or_else(|| SwapError::Store("no such swap".into()))?;
        Ok(StatusResponse {
            swap_id: hex::encode(rec.id),
            // For the taker a swap that is only watched is one this maker locks nothing for.
            state: match rec.state {
                State::Watching => State::Abandoned,
                state => state,
            },
            lock_txid: rec
                .own_lock
                .as_ref()
                .map(RawTx::txid)
                .transpose()?
                .map(|t| crate::btc::tx::txid_to_hex(&t)),
        })
    }

    /// Co-sign the joint leaf so the taker gets its LTR back early. Only while this maker has
    /// not locked, by its record and by the chain; the swap is marked as only watched (stored) before
    /// the signature leaves, so the maker never locks afterwards. Refused at once while a step holds the swap: a step that
    /// is funding the maker's lock finishes first, and the abort then finds it locked.
    pub fn maker_cosign_abort(&self, req: &AbortRequest) -> Result<AbortResponse> {
        let id = decode_array::<16>(&req.swap_id, "swap id")?;
        let lock = self.swap_lock(&id);
        let _held = Self::try_hold(&lock)?;
        let mut rec = self
            .store
            .get(&id)?
            .ok_or_else(|| SwapError::Store("no such swap".into()))?;
        let terms = rec.terms()?;
        if rec.role != Role::Maker || terms.direction != Direction::SellLtrForBtc {
            return Err(SwapError::Refused(
                "no joint leaf to sign for this swap".into(),
            ));
        }
        if !matches!(
            rec.state,
            State::Accepted | State::Abandoned | State::Watching
        ) || rec.own_lock.is_some()
        {
            return Err(SwapError::Refused(
                "this maker has locked: no early abort".into(),
            ));
        }
        let tree = terms.lataris_tree(&*self.rules)?;
        let plan = &req.prepared.plan;
        let lock = self.find_lock(&terms, ChainId::Lataris, terms.amount_c1)?;
        let is_taker_lock = matches!(lock, Some((LockOutPoint::Lataris { outpoint }, _)) if outpoint == plan.outpoint);
        if !is_taker_lock
            || plan.leaf != tree.joint.bytes
            || plan.path != tree.joint.path_bytes()
            || plan.preimage.is_some()
        {
            return Err(SwapError::Refused(
                "not the joint leaf of this swap's lock".into(),
            ));
        }
        // A lock this record does not know (an older copy of it) would leave the taker with both.
        if self.own_address_used(&rec, &terms)? {
            return Err(SwapError::Refused(
                "coins were paid to this maker's lock: no early abort".into(),
            ));
        }
        // Never trust the message sent: rebuild it.
        let prepared = self.ltr.prepare_leaf_spend(plan)?;
        if rec.state == State::Accepted {
            self.start_watching(&mut rec, "co-signed an early abort: never locking");
        }
        // Stored (compare and swap) before the signature leaves.
        self.save(&mut rec)?;
        let sig = sign_tree(&self.keys.lataris_key(rec.n)?, &prepared.message)?;
        Ok(AbortResponse {
            signature: hex::encode(sig),
        })
    }

    pub(crate) fn maker_step(&self, rec: &mut SwapRecord) -> Result<()> {
        let terms = rec.terms()?;
        if rec.watch.is_some() && !rec.state.is_final() {
            return self.maker_watch(rec, &terms);
        }
        match rec.state {
            State::Accepted => self.maker_wait_for_taker(rec, &terms),
            State::Locked => self.maker_wait_for_preimage(rec, &terms),
            State::Claiming => self.claiming(rec, &terms),
            State::RefundPending | State::Refunding => {
                // The taker may still claim C2 before the refund confirms: read x and claim C1.
                if let Some(lock) = rec.own_outpoint
                    && let Some(x) = self.find_preimage(&terms, &lock)?
                {
                    return self.maker_claim_c1(rec, &terms, x);
                }
                watchdog::refund(self, rec, &terms)
            }
            State::Done | State::Refunded | State::Abandoned | State::Watching => Ok(()),
        }
    }

    fn maker_wait_for_taker(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<()> {
        if self.clock.now() > terms.lock_by {
            self.maker_ends(rec, terms, "lock_by passed: not locking");
            return Ok(());
        }
        let c1 = terms.direction.c1();
        // Unpaid: nothing of the taker's lock anywhere, mempool included, after fund_by and its
        // grace. A source that cannot be read stops this step instead (an error, not "nothing").
        if self.clock.now() > terms.fund_by.saturating_add(super::FUND_GRACE)
            && !self.taker_lock_seen(terms)?
        {
            self.maker_ends(
                rec,
                terms,
                "fund_by passed and no lock of the taker is visible: not locking",
            );
            return Ok(());
        }
        let found = self.find_lock(terms, c1, terms.amount_c1)?;
        let k = u64::from(terms.confirmations_c1);
        let Some((lock, conf)) = found.filter(|(_, c)| *c >= k) else {
            return Ok(());
        };
        rec.other_outpoint = Some(lock);
        let _ = conf;
        if (self.paused)() {
            self.maker_ends(
                rec,
                terms,
                "paused: not locking (the taker refunds at T1 or aborts early)",
            );
            return Ok(());
        }
        let views = self.views(terms)?;
        match i2(&Window::of(terms), &views) {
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
        if self.own_address_used(rec, terms)? {
            self.start_watching(
                rec,
                "coins this record does not explain were paid to the address of the lock: not locking",
            );
            return Ok(());
        }
        // Nothing moved the swap on since this step read it (an abort co-signed, another
        // process): read it again just before funding.
        self.still_current(rec)?;
        match terms.direction {
            Direction::SellLtrForBtc => {
                let funder = self
                    .funder
                    .clone()
                    .ok_or_else(|| SwapError::Config("a maker needs a Bitcoin wallet".into()))?;
                let rate = self.btc.fee_estimate(LOCK_TARGET).max(FeeRate::MIN_RELAY);
                let tx = funder.fund(&terms.btc_script_pubkey, terms.amount_c2, rate)?;
                let vout = tx
                    .outputs
                    .iter()
                    .position(|o| {
                        o.script_pubkey == terms.btc_script_pubkey && o.value == terms.amount_c2
                    })
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        SwapError::Refused("the wallet's transaction does not pay the lock".into())
                    })?;
                let lock = OutPoint {
                    txid: tx.txid(),
                    vout,
                };
                rec.refund_ladder = self.refund_ladder(rec, terms, lock, terms.amount_c2)?;
                rec.own_outpoint = Some(LockOutPoint::Bitcoin { outpoint: lock });
                let raw = RawTx::bitcoin(&tx);
                rec.own_lock = Some(raw.clone());
                self.set_state(rec, State::Locked, "locked Bitcoin; refunds pre-signed");
                self.persist_then_send(rec, &raw, "Bitcoin lock")
            }
            Direction::SellBtcForLtr => {
                self.trees_active()?;
                let raw = RawTx::Lataris(self.ltr.build_fund_tree(
                    &terms.lataris_root,
                    terms.amount_c2,
                    None,
                )?);
                rec.own_lock = Some(raw.clone());
                // The taker claims only with R left before T2, after K confirmations.
                let r = Timeouts::for_direction(terms.direction).r;
                self.follow_ltr(
                    rec,
                    LtrTxKind::Lock,
                    &raw,
                    None,
                    terms.amount_c2,
                    terms.t2.saturating_sub(r),
                );
                self.set_state(rec, State::Locked, "locked LTR");
                self.persist_then_send(rec, &raw, "Lataris lock")
            }
        }
    }

    /// Whether any source shows the taker's lock on C1 (the agreed amount), confirmed or in its
    /// mempool; an error when the sources cannot be read.
    pub(crate) fn taker_lock_seen(&self, terms: &Terms) -> Result<bool> {
        match terms.direction.c1() {
            ChainId::Bitcoin => self
                .btc
                .any_output(&terms.btc_script_pubkey, terms.amount_c1),
            _ => Ok(self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .iter()
                .any(|o| o.value == terms.amount_c1)),
        }
    }

    /// The stored record is still the one `rec` was read as, with nothing locked.
    fn still_current(&self, rec: &SwapRecord) -> Result<()> {
        let stored = self.store.get(&rec.id)?;
        let same = stored.as_ref().is_some_and(|s| {
            s.version == rec.version && s.state == State::Accepted && s.own_lock.is_none()
        });
        if same {
            Ok(())
        } else {
            Err(SwapError::Stale(
                "the swap changed while this step ran: not locking".into(),
            ))
        }
    }

    fn maker_wait_for_preimage(&self, rec: &mut SwapRecord, terms: &Terms) -> Result<()> {
        self.follow_own_lock(rec, terms)?;
        if let Some(lock) = rec.own_outpoint
            && let Some(x) = self.find_preimage(terms, &lock)?
        {
            return self.maker_claim_c1(rec, terms, x);
        }
        let c2 = terms.direction.c2();
        if crate::timeouts::refund_open(terms.t2, &self.view(c2)?) {
            self.set_state(
                rec,
                State::RefundPending,
                "T2 passed and x was not revealed",
            );
            return watchdog::refund(self, rec, terms);
        }
        Ok(())
    }

    /// Claim the taker's lock with `x`, at once (I4: Bitcoin at the 1-block estimate × 1.5).
    pub(crate) fn maker_claim_c1(
        &self,
        rec: &mut SwapRecord,
        terms: &Terms,
        x: [u8; 32],
    ) -> Result<()> {
        rec.preimage = Some(x);
        let c1 = terms.direction.c1();
        let found = match rec.other_outpoint {
            Some(l) => Some(l),
            None => self.find_lock(terms, c1, terms.amount_c1)?.map(|(l, _)| l),
        };
        let Some(lock) = found else {
            rec.attention
                .push("x is revealed but the taker's lock is not found".into());
            return Ok(());
        };
        rec.other_outpoint = Some(lock);
        let raw = match lock {
            LockOutPoint::Bitcoin { outpoint } => {
                let rate = self
                    .btc
                    .deadline_fee_estimate(1)
                    .max(FeeRate::MIN_RELAY)
                    .scaled(3, 2)
                    .unwrap_or(FeeRate::MIN_RELAY);
                self.btc_claim(rec, terms, outpoint, terms.amount_c1, &x, rate)?
            }
            LockOutPoint::Lataris { outpoint } => {
                let tree = terms.lataris_tree(&*self.rules)?;
                // After T1 the taker's refund competes with it.
                self.ltr_claim(rec, outpoint, terms.amount_c1, &tree.maker, x, terms.t1)?
            }
        };
        rec.claim = Some(raw.clone());
        rec.bumped_at = Some(self.view(c1)?.height_max);
        self.set_state(
            rec,
            State::Claiming,
            "x revealed: claiming the taker's lock",
        );
        self.persist_then_send(rec, &raw, "claim")
    }
}

fn decode_array<const N: usize>(s: &str, what: &str) -> Result<[u8; N]> {
    let v = hex::decode(s).map_err(|e| SwapError::Decode(format!("{what}: {e}")))?;
    <[u8; N]>::try_from(v.as_slice())
        .map_err(|_| SwapError::Decode(format!("{what}: {N} bytes expected")))
}
