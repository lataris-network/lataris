//! Following Ethereum transactions, claims and the refund watchdog of Ethereum pairs.
//!
//! - An Ethereum transaction is mined when enough operators have its receipt in a block that
//!   is still canonical; one whose nonce another transaction took is dropped (the step decides
//!   again from the contract's state); one still pending is sent again, and replaced at
//!   1.25× its fees (at least the current ones, at most [`MAX_FEE_CAP`]) after
//!   [`BUMP_AFTER_BLOCKS`] blocks. A claim whose x is public and an open refund are sent and
//!   replaced through each operator alone instead ([`super::claim`]).
//! - Refunds: once the own lock's chain time (the lesser source's) passes T, the refund is sent:
//!   on Lataris the own leaf at `lock_time = T`; on Ethereum `refund(…)`, which anyone may send
//!   and which pays the lock's `refundTo`.

use crate::chain::ChainId;
use crate::error::{Result, SwapError};
use crate::eth::ZERO_ADDRESS;
use crate::eth::contract::{
    LockParams, Status, erc20_balance_data, erc20_transfer_data, owed_data, withdraw_data,
};
use crate::eth::engine::{
    BUMP_AFTER_BLOCKS, DONE_CONFIRMATIONS, EvmEngine, MAX_FEE_CAP, WITHDRAW_RETRY_BLOCKS, gas_cap,
    urgent, wei,
};
use crate::eth::keys::EthKey;
use crate::eth::quorum::Fees;
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
use crate::eth::terms::{EvmDirection, EvmTerms};
use crate::lataris::bump::LtrTxKind;
use crate::record::{Role, State};
use crate::timeouts::refund_open;

/// Where an Ethereum transaction of the swap stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    /// None was built.
    Nothing,
    /// Sent, not mined.
    Pending,
    /// Mined (in a block still canonical for the agreeing operators).
    Mined {
        /// It did not revert.
        success: bool,
        /// Confirmations.
        confirmations: u64,
    },
    /// Its nonce was taken by another transaction.
    Dropped,
}

/// `old × 1.25 + 1`, at least `now`.
pub(crate) fn raised(old: u128, now: u128) -> u128 {
    old.saturating_mul(5)
        .checked_div(4)
        .unwrap_or(old)
        .saturating_add(1)
        .max(now)
}

/// Whether the x of `rec`'s Ethereum claim is public: a maker only knows it because the taker
/// showed it; a taker's own is once its first claim was sent.
pub(crate) fn claim_is_public(rec: &EvmSwapRecord) -> bool {
    rec.role == Role::Maker || rec.latest_tx(EthTxKind::Claim).is_some()
}

impl EvmEngine {
    /// Where the latest transaction of `kind` stands; a pending one is sent again (with the
    /// sender's earlier pending ones), and the earliest pending one replaced at higher fees
    /// once it waited [`BUMP_AFTER_BLOCKS`] blocks.
    pub(crate) fn track(&self, rec: &mut EvmSwapRecord, kind: EthTxKind) -> Result<Progress> {
        let Some(last) = rec.latest_tx(kind).cloned() else {
            return Ok(Progress::Nothing);
        };
        let same: Vec<EthTx> = rec
            .eth_txs
            .iter()
            .filter(|t| t.kind == kind && t.from == last.from && t.nonce == last.nonce)
            .cloned()
            .collect();
        // A read that fails or disagrees is noted, never the end of the step: the pending
        // transactions are sent again (and bumped) whatever the reads say (review E, M1).
        for t in &same {
            match self.eth.receipt(&t.hash) {
                Ok(Some((r, confirmations))) => {
                    return Ok(Progress::Mined {
                        success: r.success,
                        confirmations,
                    });
                }
                Ok(None) => {}
                Err(e) => rec.attention.push(format!("receipt not read: {e}")),
            }
        }
        let mined = match self.eth.mined_nonce(&last.from) {
            Ok(m) if m > last.nonce => return Ok(Progress::Dropped),
            Ok(m) => m,
            Err(e) => {
                rec.attention.push(format!("nonce not read: {e}"));
                last.nonce
            }
        };
        let height = self.eth.tip_view().map(|v| v.height_max);
        // The sender's transactions of this swap still pending up to this one, latest of each
        // nonce (a later one, such as a claim built on one operator's nonce, is not in its way).
        let mut pending: Vec<EthTx> = Vec::new();
        for t in rec.eth_txs.iter().rev() {
            if t.from == last.from
                && (mined..=last.nonce).contains(&t.nonce)
                && !pending.iter().any(|p| p.nonce == t.nonce)
            {
                pending.push(t.clone());
            }
        }
        pending.sort_by_key(|t| t.nonce);
        if let Ok(height) = height
            && let Some(head) = pending.first().cloned()
            && height >= head.sent_height.saturating_add(BUMP_AFTER_BLOCKS)
            && let Some(bumped) = self.bumped(self.eth_key(rec), &head, height)?
        {
            rec.eth_txs.push(bumped.clone());
            rec.note(
                self.clock.now(),
                format!("fee bump ({:?}): {}", bumped.kind, hex::encode(bumped.hash)),
            );
            self.save(rec)?;
            if let Some(slot) = pending.first_mut() {
                *slot = bumped;
            }
        }
        for t in &pending {
            if let Err(e) = self.eth.broadcast(&t.raw) {
                rec.attention.push(format!("not sent yet: {e}"));
                break;
            }
        }
        Ok(Progress::Pending)
    }

    /// `old` signed again with the same nonce at higher fees; `None` at the cap. The fee never
    /// rises past what the address (the least balance any operator reports) can pay with the
    /// transaction's gas limit and value: a replacement honest nodes refuse would only show what
    /// it carries (review E, H2).
    pub(crate) fn bumped(
        &self,
        key: Result<EthKey>,
        old: &EthTx,
        height: u64,
    ) -> Result<Option<EthTx>> {
        let now = if urgent(old.kind) {
            self.eth.urgent_fees()?
        } else {
            self.eth.fees()?
        };
        let funds = self
            .eth
            .balance(&old.from)?
            .saturating_sub(old.value)
            .checked_div(u128::from(old.gas_limit.max(1)))
            .unwrap_or(0);
        let max_fee = raised(old.max_fee, now.max_fee).min(MAX_FEE_CAP).min(funds);
        if max_fee <= old.max_fee {
            return Ok(None);
        }
        let priority = raised(old.priority, now.priority).min(max_fee);
        let key = key?;
        if key.address() != old.from {
            return Err(SwapError::Store("a transaction of another key".into()));
        }
        Ok(Some(self.sign_eth(
            &key,
            old.kind,
            old.nonce,
            Fees { max_fee, priority },
            old.to,
            old.value,
            old.data.clone(),
            old.gas_limit,
            height,
        )?))
    }

    fn taker_x(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<[u8; 32]> {
        let x = self.keys.evm_preimage(rec.n, &terms.hash_lock)?;
        Ok(*x)
    }

    /// Wait for this wallet's claim to confirm; send it again, replace it, or build it again if it
    /// was dropped or reverted, while the lock is still there.
    pub(crate) fn claiming(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let claim_on_eth = matches!(
            (rec.role, terms.pair.direction),
            (Role::Taker, EvmDirection::SellLtr) | (Role::Maker, EvmDirection::BuyLtr)
        );
        if !claim_on_eth {
            return self.claiming_ltr(rec, terms);
        }
        let Some(p) = rec.eth_lock else {
            return Err(SwapError::Store("claiming without an Ethereum lock".into()));
        };
        // A taker's x is not in memory after a restart until the wallet is unlocked.
        let x = match rec.role {
            Role::Taker => self.taker_x(rec, terms),
            Role::Maker => Ok(rec
                .preimage
                .ok_or_else(|| SwapError::Store("claiming without x".into()))?),
        };
        // Sent before any reading the operators must agree on: one of them down or lying does not
        // hold it. What ends the swap is still the status all of them show.
        // (A wallet restored from its words does not know its claim; the maker's shows x as well.)
        let public = claim_is_public(rec) || self.ltr_taken(rec).unwrap_or(false);
        if public {
            match &x {
                Ok(x) => self.claim_openly(rec, &p, x)?,
                Err(_) => self.resend_openly(rec, EthTxKind::Claim, &self.id_of(&p)),
            }
        }
        match self.status_of(&p)? {
            Status::Claimed => {
                // Whoever sent it, a claim pays the lock's recipient; done once it is claimed at
                // the decisive height (finalized on main).
                if self.eth.decisive_status(&self.id_of(&p))? == Status::Claimed {
                    self.set_state(rec, State::Done, "claim confirmed");
                }
                Ok(())
            }
            Status::Refunded if rec.role == Role::Taker => {
                // The claim never mined and the maker took its ETH back after T2: the taker's
                // LTR refund at T1 is due, and always goes out (review E, H2).
                self.set_state(
                    rec,
                    State::RefundPending,
                    "the maker's lock was refunded before the claim was mined: refund at T1",
                );
                self.refund(rec, terms)
            }
            Status::Refunded => {
                // Final only in the decisive block: until then a reorganisation can open the lock again.
                if self.eth.decisive_status(&self.id_of(&p))? == Status::Refunded {
                    self.set_state(
                        rec,
                        State::Abandoned,
                        "the lock was refunded before the claim was mined",
                    );
                } else {
                    rec.attention.push(
                        "the lock was refunded before the claim was mined, not final yet".into(),
                    );
                }
                Ok(())
            }
            Status::None => {
                rec.attention.push("the Ethereum lock is not seen".into());
                Ok(())
            }
            Status::Locked
                if rec.role == Role::Taker
                    && refund_open(terms.t1, &self.view(ChainId::Lataris)?) =>
            {
                if self.ltr_taken(rec)? {
                    // There is nothing to refund any more: only this claim is left.
                    return Ok(());
                }
                // T1 came with the claim still unmined: the taker's LTR refund goes out (the claim
                // stays sent and may still be mined first).
                self.set_state(
                    rec,
                    State::RefundPending,
                    "T1 passed with the claim unmined: refund the LTR",
                );
                self.refund(rec, terms)
            }
            Status::Locked if public => Ok(()),
            Status::Locked => self.send_claim(rec, &p, &x?),
        }
    }

    /// The part of [`Self::claiming`] for a claim on Lataris.
    fn claiming_ltr(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let Some(raw) = rec.ltr_claim.clone() else {
            return Err(SwapError::Store("claiming without a claim".into()));
        };
        // Final at the Lataris K (any version of it): a reorganisation of fewer blocks could
        // take the claim back and let the counterparty's refund win; until then it is sent
        // again.
        let k = u64::from(self.ltr_confirmations()).max(DONE_CONFIRMATIONS);
        if self.ltr_versions_confirmed(rec, LtrTxKind::Claim)? >= k {
            self.set_state(rec, State::Done, "claim confirmed");
            return Ok(());
        }
        let conf = self.resend_ltr(rec, &raw)?;
        if conf.is_some_and(|c| u64::from(c) >= k) {
            self.set_state(rec, State::Done, "claim confirmed");
        } else if let Some(op) = rec.ltr_outpoint
            && let Some(spend) = self.ltr.find_spend(&op)?
            && spend.txid != raw.txid
            && !rec.ltr_fees.is_ours(&spend.txid)
        {
            if rec.role == Role::Taker {
                // The maker refunded its LTR first: the taker's own lock (ETH or a token)
                // comes back at T1: it is never left without its refund.
                self.set_state(
                    rec,
                    State::RefundPending,
                    "the maker's lock was refunded before the claim: refund at T1",
                );
                return self.refund(rec, terms);
            }
            rec.attention
                .push("the lock was spent by another transaction (a refund won the race)".into());
        } else {
            let x = match rec.role {
                Role::Taker => self.taker_x(rec, terms).ok(),
                Role::Maker => rec.preimage,
            };
            self.ltr_fee_step(rec, LtrTxKind::Claim, &raw, x)?;
        }
        Ok(())
    }

    /// Whether the maker took the LTR this wallet locked with x, which is public by that.
    fn ltr_taken(&self, rec: &EvmSwapRecord) -> Result<bool> {
        let Some(op) = rec.ltr_outpoint else {
            return Ok(false);
        };
        let spend = self.ltr.find_spend(&op)?;
        Ok(spend.is_some_and(|s| s.preimage.is_some()))
    }

    /// The maker took the LTR with x: what is left is its Ethereum lock. The swap goes on claiming that
    /// ([`Self::claiming`], from the next step on), and ends here only if the operators agree that it is
    /// claimed or refunded for good: one that is down or says otherwise ends nothing.
    pub(crate) fn after_ltr_taken(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        if rec.eth_lock.is_none() {
            // A wallet restored without it knows neither the lock nor its amount. x is public, so a claim risks
            // its gas only: what one operator shows is enough where no two agree.
            let want = terms.eth_lock(&[]);
            let from = self.search_from(rec);
            let (agreed, others) = self.eth.locks_and_others(&want.hash_lock, from)?;
            let ours = |p: &LockParams| {
                let amount = want.amount;
                LockParams { amount, ..*p } == want
            };
            let agreed = agreed.into_iter().map(|f| f.event.params).filter(ours);
            let others = others.into_iter().map(|(_, e)| e.params).filter(ours);
            rec.eth_lock = agreed
                .max_by_key(|p| p.amount)
                .or_else(|| others.max_by_key(|p| p.amount));
        }
        let closed = |s| matches!(s, Status::Claimed | Status::Refunded);
        let over = match &rec.eth_lock {
            None => true,
            Some(p) => match self.status_of(p) {
                Ok(s) if closed(s) => {
                    if !closed(self.eth.decisive_status(&self.id_of(p))?) {
                        return Ok(());
                    }
                    true
                }
                _ => false,
            },
        };
        if over {
            self.set_state(
                rec,
                State::Done,
                "the maker claimed the LTR with x: the swap completed",
            );
        } else {
            self.set_state(
                rec,
                State::Claiming,
                "the LTR were claimed: claiming the ETH",
            );
        }
        Ok(())
    }

    /// Advance a swap in `RefundPending` or `Refunding`.
    pub(crate) fn refund(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let (chain, t) = match rec.role {
            Role::Taker => (terms.pair.direction.c1(), terms.t1),
            Role::Maker => (terms.pair.direction.c2(), terms.t2),
        };
        match chain {
            ChainId::Ethereum => self.refund_eth(rec, terms, t),
            ChainId::Lataris | ChainId::Bitcoin => self.refund_ltr(rec, terms, t),
        }
    }

    fn refund_ltr(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, t: u64) -> Result<()> {
        let Some(op) = rec.ltr_outpoint else {
            if rec.ltr_lock.is_none() {
                self.set_state(rec, State::Abandoned, "nothing was locked");
            } else {
                rec.attention.push("the own lock is not seen yet".into());
            }
            return Ok(());
        };
        if let Some(raw) = rec.ltr_refund.clone() {
            // Final at the Lataris K a claim needs (or more if the terms agreed more): a shallower
            // reorganisation could swap the refund for the counterparty's late claim, which
            // reveals x. Until then the swap stays in `Refunding`, where the maker keeps reading x.
            let agreed = match rec.role {
                Role::Taker => terms.confirmations_c1,
                Role::Maker => terms.confirmations_c2,
            };
            let k = u64::from(self.ltr_confirmations().max(agreed)).max(DONE_CONFIRMATIONS);
            if self.ltr_versions_confirmed(rec, LtrTxKind::Refund)? >= k {
                self.set_state(rec, State::Refunded, "refund confirmed");
                return Ok(());
            }
            let conf = self.resend_ltr(rec, &raw)?;
            if conf.is_some_and(|c| u64::from(c) >= k) {
                self.set_state(rec, State::Refunded, "refund confirmed");
            } else if conf.is_some_and(|c| u64::from(c) >= DONE_CONFIRMATIONS) {
                // Mined, not yet final: nothing to send or bump.
            } else {
                // Sent again, then replaced at a higher fee, even while locked.
                self.ltr_fee_step(rec, LtrTxKind::Refund, &raw, None)?;
            }
            return Ok(());
        }
        if !refund_open(t, &self.view(ChainId::Lataris)?) {
            return Ok(());
        }
        if let Some(spend) = self.ltr.find_spend(&op)? {
            match (rec.role, spend.preimage) {
                // The maker's LTR were claimed with x: it claims the taker's lock with it, never
                // ends the swap there (review E, H1).
                (Role::Maker, Some(x)) => return self.maker_claim_c1(rec, terms, x),
                (Role::Taker, Some(_)) => return self.after_ltr_taken(rec, terms),
                (_, None) => rec.attention.push("the lock is already spent".into()),
            }
            return Ok(());
        }
        let leaf = match rec.role {
            Role::Taker => self.taker_leaf(rec, terms)?,
            Role::Maker => terms.lataris_tree(&*self.rules)?.maker,
        };
        let amount = terms.ltr_amount()?;
        let (raw, plan) = self.ltr_leaf_spend(rec, op, amount, &leaf, None, t)?;
        // Against the counterparty's claim: confirmed within R of T.
        self.follow_ltr(
            rec,
            LtrTxKind::Refund,
            &raw,
            Some(&plan),
            amount,
            t.saturating_add(crate::eth::terms::TIMEOUTS_EVM.r),
        );
        rec.ltr_refund = Some(raw.clone());
        self.set_state(rec, State::Refunding, "refund open: refund sent");
        self.send_ltr(rec, &raw, "refund")
    }

    /// Once this device's clock is at `t`: send the refund of the own lock `p` through each operator that
    /// shows it open, before any reading they must agree on, so that one that is down or says the
    /// lock is gone does not hold it. What ends the swap is still the status all of them show.
    pub(crate) fn refund_when_due(&self, rec: &mut EvmSwapRecord, p: &LockParams, t: u64) {
        if self.clock.now() >= t
            && let Err(e) = self.refund_openly(rec, p, t)
        {
            rec.attention.push(format!("refund not sent yet: {e}"));
        }
    }

    fn refund_eth(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms, t: u64) -> Result<()> {
        let Some(p) = rec.eth_lock else {
            self.set_state(rec, State::Abandoned, "nothing was locked");
            return Ok(());
        };
        self.refund_when_due(rec, &p, t);
        match self.status_of(&p)? {
            Status::Refunded => {
                // Final only once the refund is in the decisive block (finalized on main): until
                // then a reorganisation could put the counterparty's claim in its place, which
                // the next step reads as `Claimed` and answers with x.
                if self.eth.decisive_status(&self.id_of(&p))? == Status::Refunded {
                    self.set_state(rec, State::Refunded, "refund confirmed");
                } else if rec.state != State::Refunding {
                    self.set_state(rec, State::Refunding, "refund mined, not final yet");
                }
                return Ok(());
            }
            Status::Claimed if rec.role == Role::Maker => {
                // The taker claimed (also after T2: a claim is valid until refunded). The maker
                // reads x and claims the taker's LTR; while x cannot be read the step notes it
                // and tries again; the swap never ends here (review E, H1).
                return match self.maker_find_preimage(rec, terms)? {
                    Some(x) => self.maker_claim_c1(rec, terms, x),
                    None => Err(SwapError::Source {
                        source_name: "ethereum".into(),
                        detail: "the lock is claimed but x is not read yet".into(),
                    }),
                };
            }
            Status::Claimed => {
                self.set_state(
                    rec,
                    State::Done,
                    "the counterparty claimed this lock with x",
                );
                return Ok(());
            }
            Status::None => {
                if self.track(rec, EthTxKind::Lock)? != Progress::Pending {
                    self.set_state(rec, State::Abandoned, "the lock was never mined");
                }
                return Ok(());
            }
            Status::Locked => {}
        }
        if !refund_open(t, &self.view(ChainId::Ethereum)?) {
            return Ok(());
        }
        if self.clock.now() < t {
            // This device's clock is behind the chain.
            self.refund_openly(rec, &p, t)?;
        }
        if rec.state != State::Refunding && rec.latest_tx(EthTxKind::Refund).is_some() {
            self.set_state(rec, State::Refunding, "refund open: refund sent");
        }
        Ok(())
    }

    /// Send what an ended taker's swap address holds to the user's own Ethereum address
    /// ([`EvmSwapRecord::needs_sweep`]): the token first (its gas paid from the address's ETH),
    /// then the ETH left after the transfer's gas. One transaction at a time, followed like the
    /// others; done when nothing worth its gas is left.
    pub(crate) fn sweep(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        let Some(to) = rec.sweep_to else {
            return Ok(());
        };
        if self.track(rec, EthTxKind::Sweep)? == Progress::Pending {
            return Ok(());
        }
        let terms = rec.terms()?;
        let key = self.eth_keys.key(rec.n)?;
        let from = key.address();
        let fees = self.eth.fees()?;
        if terms.token != ZERO_ADDRESS {
            let tokens = self
                .eth
                .call_u128(&terms.token, &erc20_balance_data(&from))?;
            if tokens > 0 {
                let data = erc20_transfer_data(&to, tokens);
                let gas = self.gas_limit(
                    gas_cap(EthTxKind::Sweep, true),
                    &from,
                    &terms.token,
                    0,
                    &data,
                )?;
                let have = self.eth.balance(&from)?;
                if have < wei(gas, fees.max_fee) {
                    rec.attention.push(format!(
                        "not sending the tokens on yet: the swap address holds {have} wei, the \
                         transfer's gas needs up to {}",
                        wei(gas, fees.max_fee)
                    ));
                    return Ok(());
                }
                let txs = self.build_eth(&key, &[(EthTxKind::Sweep, terms.token, 0, data, gas)])?;
                return self.send_eth(rec, &txs, "sending the tokens on");
            }
        }
        let have = self.eth.balance(&from)?;
        // A plain transfer takes exactly 21,000 gas; a contract wallet may take more.
        let est = self.eth.simulate(&crate::eth::rpc::CallRequest {
            from: Some(from),
            to,
            value: 1,
            data: Vec::new(),
        })?;
        let gas = if est <= 21_000 {
            21_000
        } else {
            self.gas_limit(gas_cap(EthTxKind::Sweep, false), &from, &to, 1, &[])?
        };
        let cost = wei(gas, fees.max_fee);
        if have > cost {
            let txs = self.build_eth(
                &key,
                &[(EthTxKind::Sweep, to, have - cost, Vec::new(), gas)],
            )?;
            return self.send_eth(rec, &txs, "sending the ETH on");
        }
        // Done only when not even a plain transfer's gas is left: an estimate above 21,000 that
        // eats the balance is reported and tried again, never silently left (review E, L2).
        if have > wei(21_000, fees.max_fee) {
            rec.attention.push(format!(
                "{have} wei stay at the swap address: the operators estimate {gas} gas to send them \
                 on, more than they are worth now; trying again"
            ));
            return Ok(());
        }
        rec.swept = true;
        rec.note(
            self.clock.now(),
            format!("sent on to {}", crate::eth::keys::to_checksum(&to)),
        );
        Ok(())
    }

    /// Withdraw what the contract owes this wallet for an ended swap: a claim or refund whose
    /// payment failed (a paused token, a blocked address) is credited to `owed` and is withdrawn
    /// here, before the sending on (review E, M4). Read once the swap ended; a withdrawal that
    /// fails is tried again after [`WITHDRAW_RETRY_BLOCKS`].
    pub(crate) fn withdraw(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        match self.track(rec, EthTxKind::Withdraw)? {
            Progress::Pending => return Ok(()),
            Progress::Mined { success: false, .. } => {
                let tip = self.eth.tip_view()?.height_max;
                let last = rec
                    .latest_tx(EthTxKind::Withdraw)
                    .map_or(0, |t| t.sent_height);
                if tip < last.saturating_add(WITHDRAW_RETRY_BLOCKS) {
                    rec.attention.push(
                        "the contract still holds coins for this swap: the withdrawal failed, \
                         trying again later"
                            .into(),
                    );
                    return Ok(());
                }
            }
            Progress::Nothing | Progress::Dropped | Progress::Mined { success: true, .. } => {}
        }
        let terms = rec.terms()?;
        let key = self.eth_key(rec)?;
        let me = key.address();
        let contract = self.deployment().contract;
        let owed = self
            .eth
            .call_u128(&contract, &owed_data(&me, &terms.token))?;
        if owed == 0 {
            rec.owed_checked = true;
            return Ok(());
        }
        rec.attention.push(format!(
            "the contract holds {owed} base units for this swap (its payment failed): withdrawing them"
        ));
        let data = withdraw_data(&terms.token);
        let gas = self.gas_limit(
            gas_cap(EthTxKind::Withdraw, false),
            &me,
            &contract,
            0,
            &data,
        )?;
        let txs = self.build_eth(&key, &[(EthTxKind::Withdraw, contract, 0, data, gas)])?;
        self.send_eth(rec, &txs, "withdrawing what the contract owes")
    }
}
