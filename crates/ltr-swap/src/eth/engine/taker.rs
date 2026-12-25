//! The taker's side of Ethereum pairs: accept terms, fund C1, claim C2 with `x`, or refund C1
//! at T1.

use ltr_crypto::mldsa::PublicKey;

use crate::chain::ChainId;
use crate::engine::taker::{SwapIndex, take_index};
use crate::error::{Result, SwapError};
use crate::eth::contract::{
    APPROVE_GAS, CLAIM_GAS, LOCK_GAS_ETH, LOCK_GAS_TOKEN, REFUND_GAS, Status, claim_data,
    erc20_allowance_data, erc20_approve_data, erc20_balance_data, lock_data,
};
use crate::eth::engine::restore::waits_for_amount;
use crate::eth::engine::watchdog::claim_is_public;
use crate::eth::engine::{
    EvmEngine, GAS_SHOWN_FACTOR, GasNeed, gas_cap, gas_share_too_high, limit_from_estimate, wei,
};
use crate::eth::memo::{EvmMemoFields, seal_evm};
use crate::eth::protocol::{EvmAcceptRequest, EvmMakerApi};
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::eth::terms::{
    EvmDirection, EvmQuote, EvmTakerExpectation, EvmTerms, check_evm_terms_for_taker,
};
use crate::eth::{Address, ZERO_ADDRESS};
use crate::lataris::LtrOutPoint;
use crate::lataris::bump::LtrTxKind;
use crate::memo::random_nonce;
use crate::record::{Role, State};
use crate::terms::Signed;
use crate::timeouts::{Refusal, Window, i1, i3, refund_open};

/// The window of `terms` (the Ethereum pairs' schedule).
pub(crate) const fn window(terms: &EvmTerms) -> Window {
    Window::with(
        terms.t1,
        terms.t2,
        terms.fund_by,
        terms.lock_by,
        &crate::eth::terms::evm_schedule(terms.lataris, terms.pair.direction),
    )
}

impl EvmEngine {
    /// Accept the maker's signed `quote`: send `H`, this wallet's Lataris key and swap address,
    /// check the signed terms (the pinned deployment, the Lataris lock rebuilt), store the swap.
    /// Nothing is locked yet.
    pub fn taker_accept(
        &self,
        maker: &dyn EvmMakerApi,
        maker_pk: &PublicKey,
        quote: &Signed,
        maker_url: Option<String>,
    ) -> Result<[u8; 16]> {
        let index = self.taker_index(maker_pk, quote)?;
        self.taker_accept_at(index, maker, maker_pk, quote, maker_url)
    }

    /// The first part of [`Self::taker_accept`], as [`crate::engine::Engine::taker_index`].
    pub fn taker_index(&self, maker_pk: &PublicKey, quote: &Signed) -> Result<SwapIndex> {
        self.checked_quote(maker_pk, quote)?;
        self.fresh_index()
    }

    fn checked_quote(&self, maker_pk: &PublicKey, quote: &Signed) -> Result<EvmQuote> {
        crate::engine::check_main_open(self.lataris)?;
        self.trees_active()?;
        if !quote.verify(maker_pk, &self.genesis) {
            return Err(SwapError::Refused(
                "the quote is not signed by this maker".into(),
            ));
        }
        let q = EvmQuote::decode(&quote.bytes)?;
        if q.lataris != self.lataris
            || q.chain_id != self.eth.chain_id()
            || q.contract != self.deployment().contract
        {
            return Err(SwapError::Refused(
                "the quote is for other networks or another deployment".into(),
            ));
        }
        self.deployment().token(q.pair.asset)?;
        if self.clock.now() > q.expires {
            return Err(SwapError::Refused("the quote has expired".into()));
        }
        Ok(q)
    }

    /// The second part of [`Self::taker_accept`]: ask the maker and store the swap at `index`.
    #[allow(clippy::needless_pass_by_value)] // one index, one swap
    pub fn taker_accept_at(
        &self,
        index: SwapIndex,
        maker: &dyn EvmMakerApi,
        maker_pk: &PublicKey,
        quote: &Signed,
        maker_url: Option<String>,
    ) -> Result<[u8; 16]> {
        let h = self.keys.evm_hash_lock(index.0)?;
        self.accept_with(index.0, h, maker, maker_pk, quote, maker_url)
    }

    pub(super) fn accept_with(
        &self,
        n: u32,
        h: [u8; 32],
        maker: &dyn EvmMakerApi,
        maker_pk: &PublicKey,
        quote: &Signed,
        maker_url: Option<String>,
    ) -> Result<[u8; 16]> {
        let q = self.checked_quote(maker_pk, quote)?;
        let ltr_pk = self.keys.lataris_key(n)?.public_key();
        let eth = self.eth_keys.key(n)?.address();
        let signed = maker.accept(&EvmAcceptRequest {
            quote: quote.clone(),
            hash_lock: hex::encode(h),
            taker_ltr_pk: hex::encode(ltr_pk.as_bytes()),
            taker_eth: eth,
        })?;
        if !signed.verify(maker_pk, &self.genesis) {
            return Err(SwapError::Refused(
                "the terms are not signed by this maker".into(),
            ));
        }
        let terms = EvmTerms::decode(&signed.bytes)?;
        check_evm_terms_for_taker(
            &terms,
            &EvmTakerExpectation {
                quote: q,
                hash_lock: h,
                taker_ltr_pk: ltr_pk,
                taker_eth: eth,
            },
            &*self.rules,
            self.deployment(),
        )?;
        // Upper bounds on every time and count in the terms, against this wallet's own view of
        // both chains.
        crate::eth::terms::bounded_evm(&terms, &self.views(&terms)?)
            .map_err(|r| SwapError::Refused(r.to_string()))?;
        let mut rec = EvmSwapRecord {
            id: terms.swap_id,
            role: Role::Taker,
            n,
            terms: signed,
            maker_pk: maker_pk.as_bytes().to_vec(),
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
            payout_eth: eth,
            memo_nonce: random_nonce()?,
            maker_url,
            sibling: Some(terms.lataris_tree(&*self.rules)?.taker_sibling().to_bytes()),
            restored: false,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
            ltr_fees: crate::lataris::bump::LtrFees::default(),
            sweep_to: None,
            swept: false,
            eth_from_block: None,
            owed_checked: false,
            confirmed_amount: None,
            watch: None,
        };
        rec.eth_from_block = Some(self.search_start()?);
        rec.note(self.clock.now(), "terms signed; the Lataris lock rebuilt");
        self.create(&rec, "a swap with this id exists")?;
        Ok(rec.id)
    }

    /// The next index with no trace on Lataris or Ethereum (design §4.2), as for the Bitcoin pairs.
    fn fresh_index(&self) -> Result<SwapIndex> {
        take_index(&*self.counter, |n| {
            self.within_reach(n)?;
            Ok(!self.index_used(n)?)
        })
    }

    /// The taker's swap address of `id` (deposits of ETH, tokens and gas go there).
    pub fn deposit_address(&self, id: &[u8; 16]) -> Result<Address> {
        let rec = self.get(id)?;
        Ok(self.eth_keys.key(rec.n)?.address())
    }

    /// What `role`'s address needs for `terms`: the amount it locks (ETH or token) and the gas
    /// of its transactions, the gas times [`GAS_SHOWN_FACTOR`] at today's fees.
    pub(crate) fn need_for(
        &self,
        terms: &EvmTerms,
        role: Role,
        address: &Address,
    ) -> Result<GasNeed> {
        let fee = self.eth.fees()?.max_fee;
        let eth_balance = self.eth.balance(address)?;
        let locks_eth = matches!(
            (role, terms.pair.direction),
            (Role::Taker, EvmDirection::BuyLtr) | (Role::Maker, EvmDirection::SellLtr)
        );
        if !locks_eth {
            return Ok(GasNeed {
                address: *address,
                eth_balance,
                eth_needed: wei(CLAIM_GAS, fee).saturating_mul(GAS_SHOWN_FACTOR),
                token: None,
            });
        }
        let amount = terms.evm_amount();
        let is_eth = terms.token == ZERO_ADDRESS;
        let gas = if is_eth {
            LOCK_GAS_ETH.saturating_add(REFUND_GAS)
        } else {
            LOCK_GAS_TOKEN
                .saturating_add(REFUND_GAS)
                .saturating_add(APPROVE_GAS.saturating_mul(2))
        };
        let gas_wei = wei(gas, fee).saturating_mul(GAS_SHOWN_FACTOR);
        let token = if is_eth {
            None
        } else {
            Some((
                self.eth
                    .call_u128(&terms.token, &erc20_balance_data(address))?,
                amount,
            ))
        };
        Ok(GasNeed {
            address: *address,
            eth_balance,
            eth_needed: if is_eth {
                gas_wei.saturating_add(amount)
            } else {
                gas_wei
            },
            token,
        })
    }

    pub(crate) fn taker_step(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        let terms = rec.terms()?;
        match rec.state {
            State::Accepted => self.taker_fund(rec, &terms),
            State::Locked => match terms.pair.direction {
                EvmDirection::SellLtr => self.taker_wait_for_eth_lock(rec, &terms),
                EvmDirection::BuyLtr => self.taker_wait_for_ltr_lock(rec, &terms),
            },
            State::Claiming => self.claiming(rec, &terms),
            State::RefundPending | State::Refunding => self.refund(rec, &terms),
            State::Done | State::Refunded | State::Abandoned | State::Watching => Ok(()),
        }
    }

    fn taker_fund(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        if let Err(e) = crate::engine::check_main_open(self.lataris) {
            self.set_state(rec, State::Abandoned, &format!("{e}: nothing was locked"));
            return Ok(());
        }
        if self.clock.now() > terms.fund_by {
            self.set_state(
                rec,
                State::Abandoned,
                "fund_by passed before funding: nothing was locked",
            );
            return Ok(());
        }
        let need = self.need_for(terms, Role::Taker, &rec.payout_eth)?;
        if !need.met() {
            let to = crate::eth::keys::to_checksum(&need.address);
            rec.attention.push(match terms.pair.direction {
                EvmDirection::SellLtr => format!(
                    "send at least {} wei of ETH for the claim to {to} (it holds {})",
                    need.eth_needed, need.eth_balance
                ),
                EvmDirection::BuyLtr => match need.token {
                    Some((have, want)) => format!(
                        "waiting for the deposit at {to}: {have} of {want} token units, {} of {} wei for gas",
                        need.eth_balance, need.eth_needed
                    ),
                    None => format!(
                        "waiting for the deposit at {to}: {} of {} wei (amount and gas)",
                        need.eth_balance, need.eth_needed
                    ),
                },
            });
            return Ok(());
        }
        if terms.pair.direction == EvmDirection::SellLtr
            && terms.token == ZERO_ADDRESS
            && let Some(why) =
                gas_share_too_high(wei(CLAIM_GAS, self.eth.fees()?.max_fee), terms.evm_amount())
        {
            rec.attention.push(format!("not funding: {why}"));
            return Ok(());
        }
        match i1(&window(terms), &self.views(terms)?) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not funding: {r}"));
                return Ok(());
            }
            Err(r) => {
                self.set_state(
                    rec,
                    State::Abandoned,
                    &format!("I1 refused ({r}): ask for a new quote"),
                );
                return Ok(());
            }
        }
        let sibling = match rec.sibling {
            Some(s) => s,
            None => terms.lataris_tree(&*self.rules)?.taker_sibling().to_bytes(),
        };
        let memo = seal_evm(
            &*self.keys.memo_key(rec.n)?,
            &terms.hash_lock,
            rec.memo_nonce,
            &EvmMemoFields {
                t1: u32::try_from(terms.t1).map_err(|_| SwapError::overflow("T1"))?,
                t2: u32::try_from(terms.t2).map_err(|_| SwapError::overflow("T2"))?,
                sibling,
                asset: terms.pair.asset,
                maker_eth: terms.maker_eth,
            },
        );
        match terms.pair.direction {
            EvmDirection::SellLtr => {
                self.trees_active()?;
                let raw = self.ltr.build_fund_tree(
                    &terms.lataris_root,
                    terms.ltr_amount()?,
                    Some(&memo),
                )?;
                rec.ltr_lock = Some(raw.clone());
                // The maker needs it confirmed before `lock_by`.
                self.follow_ltr(
                    rec,
                    LtrTxKind::Lock,
                    &raw,
                    None,
                    terms.ltr_amount()?,
                    terms.lock_by,
                );
                self.set_state(rec, State::Locked, "funded the Lataris lock");
                self.send_ltr(rec, &raw, "Lataris lock")
            }
            EvmDirection::BuyLtr => self.send_lock(rec, terms, &memo),
        }
    }

    /// Lock on Ethereum (the taker buying LTR with its memo, the maker selling with none): an
    /// exact approval first for a token (`approve(0)` before it when an allowance is left), then
    /// `lock`. The record holds the lock's fields before anything is sent.
    pub(crate) fn send_lock(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        memo: &[u8],
    ) -> Result<()> {
        let key = self.eth_key(rec)?;
        let from = key.address();
        let contract = self.deployment().contract;
        let p = terms.eth_lock(memo);
        let data = lock_data(&p, memo);
        let mut calls = Vec::new();
        if p.token == ZERO_ADDRESS {
            let gas = self.gas_limit(
                gas_cap(EthTxKind::Lock, false),
                &from,
                &contract,
                p.amount,
                &data,
            )?;
            calls.push((EthTxKind::Lock, contract, p.amount, data, gas));
        } else {
            let allowance = self
                .eth
                .call_u128(&p.token, &erc20_allowance_data(&from, &contract))?;
            if allowance == p.amount {
                let gas =
                    self.gas_limit(gas_cap(EthTxKind::Lock, true), &from, &contract, 0, &data)?;
                calls.push((EthTxKind::Lock, contract, 0, data, gas));
            } else {
                if allowance != 0 {
                    calls.push((
                        EthTxKind::Approve,
                        p.token,
                        0,
                        erc20_approve_data(&contract, 0),
                        APPROVE_GAS,
                    ));
                }
                calls.push((
                    EthTxKind::Approve,
                    p.token,
                    0,
                    erc20_approve_data(&contract, p.amount),
                    APPROVE_GAS,
                ));
                // Not simulated: it needs the approval mined first; the contract refuses a lock
                // that is not exactly funded.
                calls.push((EthTxKind::Lock, contract, 0, data, LOCK_GAS_TOKEN));
            }
        }
        if p.token == ZERO_ADDRESS {
            let gas: u64 = calls.iter().map(|c| c.4).fold(0, u64::saturating_add);
            if let Some(why) = gas_share_too_high(wei(gas, self.eth.fees()?.max_fee), p.amount) {
                rec.attention.push(format!("not locking: {why}"));
                return Ok(());
            }
        }
        let txs = self.build_eth(&key, &calls)?;
        rec.eth_lock = Some(p);
        rec.eth_memo = memo.to_vec();
        self.set_state(rec, State::Locked, "locking on Ethereum");
        self.send_eth(rec, &txs, "Ethereum lock")
    }

    /// The taker sold LTR: wait for the maker's Ethereum lock, then claim it (I3).
    fn taker_wait_for_eth_lock(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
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
        if let Some(op) = rec.ltr_outpoint
            && let Some(spend) = self.ltr.find_spend(&op)?
            && Some(spend.txid) != rec.ltr_refund.as_ref().map(|r| r.txid)
            && !rec.ltr_fees.is_ours(&spend.txid)
        {
            if spend.preimage.is_some() {
                return self.after_ltr_taken(rec, terms);
            }
            self.set_state(rec, State::Refunded, "the Lataris lock was refunded");
            return Ok(());
        }
        if refund_open(terms.t1, &self.view(ChainId::Lataris)?) {
            self.set_state(
                rec,
                State::RefundPending,
                "T1 passed without a usable maker lock",
            );
            return self.refund(rec, terms);
        }
        let want = terms.eth_lock(&[]);
        let Some(fact) = self.eth_lock_fact(&want, false, self.search_from(rec))? else {
            if self.clock.now() > terms.lock_by {
                rec.attention
                    .push("the maker has not locked: the refund opens at T1".into());
            }
            return Ok(());
        };
        rec.eth_lock = Some(fact.event.params);
        match fact.status {
            Status::Claimed => {
                self.set_state(
                    rec,
                    State::Done,
                    "the maker's lock was already claimed with x",
                );
                return Ok(());
            }
            Status::Refunded => {
                rec.attention
                    .push("the maker's lock was refunded: the LTR refund opens at T1".into());
                return Ok(());
            }
            Status::None => return Ok(()),
            Status::Locked => {}
        }
        let k = u64::from(terms.confirmations_c2);
        if !fact.decisive || fact.confirmations < k {
            return Ok(());
        }
        let view = self.view(ChainId::Ethereum)?;
        match i3(
            &window(terms),
            &view,
            self.clock.now(),
            self.freshness(ChainId::Ethereum),
        ) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not claiming yet: {r}"));
                return Ok(());
            }
            Err(r) => {
                self.set_state(
                    rec,
                    State::RefundPending,
                    &format!("I3 refused ({r}): never revealing; refund at T1"),
                );
                return Ok(());
            }
        }
        if rec.restored
            && fact.event.params.amount
                < crate::eth::engine::restore::min_restored_lock(terms.pair.asset)
        {
            rec.attention
                .push("the lock found is too small to claim: refunding at T1 instead".into());
            return Ok(());
        }
        if waits_for_amount(rec, terms) {
            return Ok(());
        }
        let x = *self.keys.evm_preimage(rec.n, &terms.hash_lock)?;
        self.send_claim(rec, &fact.event.params, &x)
    }

    /// The taker bought LTR: watch its Ethereum lock, wait for the maker's Lataris lock, then
    /// claim it with `x` (I3).
    fn taker_wait_for_ltr_lock(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let Some(p) = rec.eth_lock else {
            return Err(SwapError::Store("locked without an Ethereum lock".into()));
        };
        self.refund_when_due(rec, &p, terms.t1);
        match self.status_of(&p)? {
            Status::Claimed => {
                // x is public by that. A wallet restored from its words can meet it with the maker's lock
                // still open: that is claimed now, and there is nothing left to wait for or to confirm.
                let amount = terms.ltr_amount()?;
                if amount >= crate::engine::restore::min_restored_lock(ChainId::Lataris)
                    && let Some((op, _)) = self.ltr_lock(terms, amount)?
                    && self.ltr.find_spend(&op)?.is_none()
                {
                    rec.ltr_outpoint = Some(op);
                    return self.claim_ltr(rec, terms, op, amount);
                }
                self.set_state(
                    rec,
                    State::Done,
                    "the maker claimed the Ethereum lock with x",
                );
                return Ok(());
            }
            // Final only in the decisive block, like every refund.
            Status::Refunded => return self.refund(rec, terms),
            Status::None => return self.own_lock_not_mined(rec, terms),
            Status::Locked => {}
        }
        if refund_open(terms.t1, &self.view(ChainId::Ethereum)?) {
            self.set_state(
                rec,
                State::RefundPending,
                "T1 passed without a usable maker lock",
            );
            return self.refund(rec, terms);
        }
        let amount = terms.ltr_amount()?;
        let Some((op, conf)) = self.ltr_lock(terms, amount)? else {
            if self.clock.now() > terms.lock_by {
                rec.attention
                    .push("the maker has not locked: the refund opens at T1".into());
            }
            return Ok(());
        };
        rec.ltr_outpoint = Some(op);
        if self.ltr_preimage(terms, &op)?.is_some() {
            self.set_state(
                rec,
                State::Done,
                "the maker's lock was already claimed with x",
            );
            return Ok(());
        }
        if conf < self.ltr_confirmations().max(terms.confirmations_c2) {
            return Ok(());
        }
        let view = self.view(ChainId::Lataris)?;
        match i3(
            &window(terms),
            &view,
            self.clock.now(),
            self.freshness(ChainId::Lataris),
        ) {
            Ok(()) => {}
            Err(r @ Refusal::Stale(_)) => {
                rec.attention.push(format!("not claiming yet: {r}"));
                return Ok(());
            }
            Err(r) => {
                self.set_state(
                    rec,
                    State::RefundPending,
                    &format!("I3 refused ({r}): never revealing; refund at T1"),
                );
                return Ok(());
            }
        }
        if rec.restored && amount < crate::engine::restore::min_restored_lock(ChainId::Lataris) {
            rec.attention
                .push("the lock found is too small to claim: refunding at T1 instead".into());
            return Ok(());
        }
        if waits_for_amount(rec, terms) {
            return Ok(());
        }
        self.claim_ltr(rec, terms, op, amount)
    }

    /// Claim the maker's LTR at `op` with x.
    fn claim_ltr(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
        op: LtrOutPoint,
        amount: u64,
    ) -> Result<()> {
        let x = *self.keys.evm_preimage(rec.n, &terms.hash_lock)?;
        let leaf = self.taker_leaf(rec, terms)?;
        let (raw, plan) = self.ltr_leaf_spend(rec, op, amount, &leaf, Some(x), 0)?;
        // After T2 the maker's refund competes with it.
        self.follow_ltr(rec, LtrTxKind::Claim, &raw, Some(&plan), amount, terms.t2);
        rec.ltr_claim = Some(raw.clone());
        self.set_state(
            rec,
            State::Claiming,
            "claiming the maker's LTR (x revealed)",
        );
        self.send_ltr(rec, &raw, "claim")
    }

    /// The own Ethereum lock is not in the contract yet: follow its transactions; one whose
    /// nonce was taken, or that reverted, is built again while the deadline allows.
    pub(crate) fn own_lock_not_mined(
        &self,
        rec: &mut EvmSwapRecord,
        terms: &EvmTerms,
    ) -> Result<()> {
        use crate::eth::engine::watchdog::Progress;
        match self.track(rec, EthTxKind::Lock)? {
            Progress::Pending => Ok(()),
            Progress::Nothing | Progress::Dropped | Progress::Mined { .. } => {
                let deadline = match rec.role {
                    Role::Taker => terms.fund_by,
                    Role::Maker => terms.lock_by,
                };
                if self.clock.now() > deadline {
                    self.set_state(
                        rec,
                        State::Abandoned,
                        "the lock was not mined before the deadline",
                    );
                    return Ok(());
                }
                let memo = rec.eth_memo.clone();
                self.send_lock(rec, terms, &memo)
            }
        }
    }

    /// Claim the Ethereum lock `p` with `x`. An x that is public already goes through each operator
    /// that answers ([`Self::claim_openly`]). The taker's first claim makes it public, so it is
    /// sent only once enough operators answered and every one of them simulated it, at fees and
    /// from a balance they agree on.
    pub(crate) fn send_claim(
        &self,
        rec: &mut EvmSwapRecord,
        p: &crate::eth::contract::LockParams,
        x: &[u8; 32],
    ) -> Result<()> {
        if claim_is_public(rec) {
            if rec.state != State::Claiming {
                self.set_state(
                    rec,
                    State::Claiming,
                    "claiming the Ethereum lock with the revealed x",
                );
            }
            return self.claim_openly(rec, p, x);
        }
        let key = self.eth_key(rec)?;
        let contract = self.deployment().contract;
        let data = claim_data(p, x);
        let cap = gas_cap(EthTxKind::Claim, false);
        let req = crate::eth::rpc::CallRequest {
            from: Some(key.address()),
            to: contract,
            value: 0,
            data: data.clone(),
        };
        let estimated = limit_from_estimate(self.eth.simulate(&req)?, cap)?;
        // One operator's low estimate must not send a claim that runs out of gas: it would show x
        // and claim nothing. The full claim gas is what the address was funded for; only when fees
        // rose so far that it no longer pays it, the estimate stands.
        let full = estimated.max(CLAIM_GAS);
        let pays = self.eth.balance(&key.address())? >= wei(full, self.eth.urgent_fees()?.max_fee);
        let gas = if pays { full } else { estimated };
        let txs = self.build_eth(&key, &[(EthTxKind::Claim, contract, 0, data, gas)])?;
        self.set_state(
            rec,
            State::Claiming,
            "claiming the Ethereum lock (x revealed)",
        );
        self.send_eth(rec, &txs, "claim")
    }
}
