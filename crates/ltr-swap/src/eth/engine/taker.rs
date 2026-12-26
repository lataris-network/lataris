//! The taker's side of Ethereum pairs: accept terms, fund C1, claim C2 with `x`, or refund C1
//! at T1.

use ltr_crypto::mldsa::PublicKey;

use crate::course::{self, Facts, Lock, May, Next};
use crate::engine::taker::{SwapIndex, take_index};
use crate::error::{Result, SwapError};
use crate::eth::contract::{
    APPROVE_GAS, CLAIM_GAS, CLAIM_OVER_RELEASE, LOCK_GAS_ETH, LOCK_GAS_TOKEN, REFUND_GAS,
    claim_data, erc20_allowance_data, erc20_approve_data, erc20_balance_data, lock_data,
    release_data,
};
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
use crate::lataris::bump::LtrTxKind;
use crate::memo::random_nonce;
use crate::record::{Role, State};
use crate::terms::Signed;
use crate::timeouts::{Refusal, Window, i1};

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
            State::Locked | State::Claiming | State::RefundPending | State::Refunding => {
                self.advance(rec, &terms)
            }
            State::Done | State::Refunded | State::Lost | State::Abandoned | State::Watching => {
                Ok(())
            }
        }
    }

    /// Whether the taker may lock, and why not: its address holds what the swap needs, and I1.
    fn may_fund(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<(May, String)> {
        if let Err(e) = crate::engine::check_main_open(self.lataris) {
            return Ok((May::Never, format!("{e}: nothing was locked")));
        }
        if self.clock.now() > terms.fund_by {
            let why = "fund_by passed before funding: nothing was locked";
            return Ok((May::Never, why.into()));
        }
        let need = self.need_for(terms, Role::Taker, &rec.payout_eth)?;
        if !need.met() {
            let to = crate::eth::keys::to_checksum(&need.address);
            let why = match terms.pair.direction {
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
            };
            return Ok((May::Later, why));
        }
        if terms.pair.direction == EvmDirection::SellLtr
            && terms.token == ZERO_ADDRESS
            && let Some(why) =
                gas_share_too_high(wei(CLAIM_GAS, self.eth.fees()?.max_fee), terms.evm_amount())
        {
            return Ok((May::Later, format!("not funding: {why}")));
        }
        Ok(match i1(&window(terms), &self.views(terms)?) {
            Ok(()) => (May::Now, String::new()),
            Err(r @ Refusal::Stale(_)) => (May::Later, format!("not funding: {r}")),
            Err(r) => (May::Never, format!("I1 refused ({r}): ask for a new quote")),
        })
    }

    fn taker_fund(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let (may, why) = self.may_fund(rec, terms)?;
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

    /// The taker's first claim of the Ethereum lock `p` with `x`, which that makes public: it is
    /// sent only once enough operators answered and none of them says that it would fail, at fees
    /// and from a balance they agree on. What they simulate is this address's `release` of the
    /// same lock: the claim itself would show `x` to every one of them, and one that then calls it
    /// off could take the own lock with it. (An x that is public already goes through each
    /// operator that answers: [`Self::claim_openly`].)
    pub(crate) fn send_claim(
        &self,
        rec: &mut EvmSwapRecord,
        p: &crate::eth::contract::LockParams,
        x: &[u8; 32],
    ) -> Result<()> {
        let key = self.eth_key(rec)?;
        let contract = self.deployment().contract;
        let cap = gas_cap(EthTxKind::Claim, false);
        let req = crate::eth::rpc::CallRequest {
            from: Some(key.address()),
            to: contract,
            value: 0,
            data: release_data(p),
        };
        let claims = self.eth.simulate(&req)?.saturating_add(CLAIM_OVER_RELEASE);
        let estimated = limit_from_estimate(claims, cap)?;
        // One operator's low estimate must not send a claim that runs out of gas: it would show x
        // and claim nothing. The full claim gas is what the address was funded for; only when fees
        // rose so far that it no longer pays it, the estimate stands.
        let full = estimated.max(CLAIM_GAS);
        let pays = self.eth.balance(&key.address())? >= wei(full, self.eth.urgent_fees()?.max_fee);
        let gas = if pays { full } else { estimated };
        let data = claim_data(p, x);
        let txs = self.build_eth(&key, &[(EthTxKind::Claim, contract, 0, data, gas)])?;
        let before = rec.clone();
        self.set_state(
            rec,
            State::Claiming,
            "claiming the Ethereum lock (x revealed)",
        );
        // The record has the claim before its first byte leaves: from then on x counts as public, also if the app ends
        // here, or if an operator took it and its answer is lost.
        if !self.try_eth(rec, &txs, "claim")? {
            rec.put_back(before);
        }
        Ok(())
    }
}
