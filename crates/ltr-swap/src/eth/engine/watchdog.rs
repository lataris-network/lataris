//! Following Ethereum transactions, the refunds of Ethereum pairs, and what an ended swap leaves to collect.
//!
//! - An Ethereum transaction is mined when enough operators have its receipt in a block that
//!   is still canonical; one whose nonce another transaction took is dropped (the step decides
//!   again from the contract's state); one still pending is sent again, and replaced at
//!   1.25× its fees (at least the current ones, at most [`MAX_FEE_CAP`]) after
//!   [`BUMP_AFTER_BLOCKS`] blocks. A claim whose x is public and an open refund are sent and
//!   replaced through each operator alone instead ([`super::claim`]).
//! - Refunds: once the own lock is due ([`super::settle`]), the refund is sent:
//!   on Lataris the own leaf at `lock_time = T`; on Ethereum `refund(…)`, which anyone may send
//!   and which pays the lock's `refundTo`.

use crate::chain::ChainId;
use crate::error::{Result, SwapError};
use crate::eth::ZERO_ADDRESS;
use crate::eth::contract::{erc20_balance_data, erc20_transfer_data, owed_data, withdraw_data};
use crate::eth::engine::settle::{own_chain, own_time};
use crate::eth::engine::{
    BUMP_AFTER_BLOCKS, EvmEngine, MAX_FEE_CAP, WITHDRAW_RETRY_BLOCKS, gas_cap, urgent, wei,
};
use crate::eth::keys::EthKey;
use crate::eth::quorum::Fees;
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
use crate::eth::terms::EvmTerms;
use crate::lataris::bump::LtrTxKind;
use crate::record::{Role, State};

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

    /// Take back this side's own lock, which is due and in no block: go on with the refund that is out (sent again
    /// while no node knows it, and at a higher fee), or make one. On Ethereum it goes through each operator that
    /// shows the lock open, so that one that is down or says the lock is gone does not hold it.
    pub(crate) fn take_back(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let t = own_time(rec.role, terms);
        if own_chain(rec.role, terms) == ChainId::Ethereum {
            let Some(p) = rec.eth_lock else {
                return Ok(());
            };
            let sent = self.refund_openly(rec, &p, t);
            if rec.state != State::Refunding && rec.latest_tx(EthTxKind::Refund).is_some() {
                self.set_state(rec, State::Refunding, "refund open: refund sent");
            }
            return sent;
        }
        let Some(op) = rec.ltr_outpoint else {
            return Ok(());
        };
        if let Some(raw) = rec.ltr_refund.clone() {
            if rec.state != State::Refunding {
                self.set_state(rec, State::Refunding, "going on with the refund");
            }
            self.resend_ltr(rec, &raw)?;
            // Replaced at a higher fee even while locked: the swap's own key signs it.
            return self.ltr_fee_step(rec, LtrTxKind::Refund, &raw, None);
        }
        let leaf = match rec.role {
            Role::Taker => self.taker_leaf(rec, terms)?,
            Role::Maker => terms.lataris_tree(&*self.rules)?.maker,
        };
        let amount = terms.ltr_amount()?;
        let (raw, plan) = self.ltr_leaf_spend(rec, op, amount, &leaf, None, t)?;
        // Against the counterparty's claim: confirmed within R of T.
        let by = t.saturating_add(crate::eth::terms::TIMEOUTS_EVM.r);
        self.follow_ltr(rec, LtrTxKind::Refund, &raw, Some(&plan), amount, by);
        rec.ltr_refund = Some(raw.clone());
        self.set_state(rec, State::Refunding, "refund open: refund sent");
        self.send_ltr(rec, &raw, "refund")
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
