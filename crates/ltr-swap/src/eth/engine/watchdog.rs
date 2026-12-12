//! Following Ethereum transactions, claims and the refund watchdog of Ethereum pairs.
//!
//! - An Ethereum transaction is mined when enough operators have its receipt in a block that
//!   is still canonical; one whose nonce another transaction took is dropped (the step decides
//!   again from the contract's state); one still pending is sent again, and replaced at
//!   1.25× its fees (at least the current ones, at most [`MAX_FEE_CAP`]) after
//!   [`BUMP_AFTER_BLOCKS`] blocks.
//! - Refunds: once the own lock's chain time (the lesser source's) passes T, the refund is sent:
//!   on Lataris the own leaf at `lock_time = T`; on Ethereum `refund(…)`, which anyone may send
//!   and which pays the lock's `refundTo`.

use crate::chain::ChainId;
use crate::error::{Result, SwapError};
use crate::eth::ZERO_ADDRESS;
use crate::eth::contract::{Status, erc20_balance_data, erc20_transfer_data, refund_data};
use crate::eth::engine::{BUMP_AFTER_BLOCKS, DONE_CONFIRMATIONS, EvmEngine, MAX_FEE_CAP, wei};
use crate::eth::quorum::Fees;
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
use crate::eth::terms::{EvmDirection, EvmTerms};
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
fn raised(old: u128, now: u128) -> u128 {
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
        for t in &same {
            if let Some((r, confirmations)) = self.eth.receipt(&t.hash)? {
                return Ok(Progress::Mined {
                    success: r.success,
                    confirmations,
                });
            }
        }
        let mined = self.eth.mined_nonce(&last.from)?;
        if mined > last.nonce {
            return Ok(Progress::Dropped);
        }
        let height = self.eth.tip_view()?.height_max;
        // The sender's transactions of this swap still pending, latest of each nonce.
        let mut pending: Vec<EthTx> = Vec::new();
        for t in rec.eth_txs.iter().rev() {
            if t.from == last.from
                && t.nonce >= mined
                && !pending.iter().any(|p| p.nonce == t.nonce)
            {
                pending.push(t.clone());
            }
        }
        pending.sort_by_key(|t| t.nonce);
        if let Some(head) = pending.first().cloned()
            && height >= head.sent_height.saturating_add(BUMP_AFTER_BLOCKS)
            && let Some(bumped) = self.bumped(rec, &head, height)?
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

    /// `old` signed again with the same nonce at higher fees; `None` at the cap.
    fn bumped(&self, rec: &EvmSwapRecord, old: &EthTx, height: u64) -> Result<Option<EthTx>> {
        let now = self.eth.fees()?;
        let max_fee = raised(old.max_fee, now.max_fee).min(MAX_FEE_CAP);
        if max_fee <= old.max_fee {
            return Ok(None);
        }
        let priority = raised(old.priority, now.priority).min(max_fee);
        let key = self.eth_key(rec)?;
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

    /// Wait for this wallet's claim to confirm; build it again if it was dropped or reverted
    /// while the lock is still there.
    pub(crate) fn claiming(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let claim_on_eth = matches!(
            (rec.role, terms.pair.direction),
            (Role::Taker, EvmDirection::SellLtr) | (Role::Maker, EvmDirection::BuyLtr)
        );
        if !claim_on_eth {
            let Some(raw) = rec.ltr_claim.clone() else {
                return Err(SwapError::Store("claiming without a claim".into()));
            };
            let conf = self.resend_ltr(rec, &raw)?;
            if conf.is_some_and(|c| u64::from(c) >= DONE_CONFIRMATIONS) {
                self.set_state(rec, State::Done, "claim confirmed");
            } else if let Some(op) = rec.ltr_outpoint
                && let Some(spend) = self.ltr.find_spend(&op)?
                && spend.txid != raw.txid
            {
                rec.attention.push(
                    "the lock was spent by another transaction (a refund won the race)".into(),
                );
            }
            return Ok(());
        }
        let Some(p) = rec.eth_lock else {
            return Err(SwapError::Store("claiming without an Ethereum lock".into()));
        };
        let progress = self.track(rec, EthTxKind::Claim)?;
        match self.status_of(&p)? {
            Status::Claimed => {
                // Whoever sent it, a claim pays the lock's recipient.
                self.set_state(rec, State::Done, "claim confirmed");
                Ok(())
            }
            Status::Refunded => {
                self.set_state(
                    rec,
                    State::Abandoned,
                    "the lock was refunded before the claim was mined",
                );
                Ok(())
            }
            Status::None => {
                rec.attention.push("the Ethereum lock is not seen".into());
                Ok(())
            }
            Status::Locked => match progress {
                Progress::Pending | Progress::Mined { success: true, .. } => Ok(()),
                Progress::Nothing | Progress::Dropped | Progress::Mined { success: false, .. } => {
                    let x = match rec.role {
                        Role::Taker => *self.keys.preimage(rec.n)?,
                        Role::Maker => rec
                            .preimage
                            .ok_or_else(|| SwapError::Store("claiming without x".into()))?,
                    };
                    self.send_claim(rec, &p, &x)
                }
            },
        }
    }

    /// Advance a swap in `RefundPending` or `Refunding`.
    pub(crate) fn refund(&self, rec: &mut EvmSwapRecord, terms: &EvmTerms) -> Result<()> {
        let (chain, t) = match rec.role {
            Role::Taker => (terms.pair.direction.c1(), terms.t1),
            Role::Maker => (terms.pair.direction.c2(), terms.t2),
        };
        match chain {
            ChainId::Ethereum => self.refund_eth(rec, t),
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
            let conf = self.resend_ltr(rec, &raw)?;
            if conf.is_some_and(|c| u64::from(c) >= DONE_CONFIRMATIONS) {
                self.set_state(rec, State::Refunded, "refund confirmed");
            }
            return Ok(());
        }
        if !refund_open(t, &self.view(ChainId::Lataris)?) {
            return Ok(());
        }
        if let Some(spend) = self.ltr.find_spend(&op)? {
            if spend.preimage.is_some() {
                self.set_state(
                    rec,
                    State::Done,
                    "the counterparty claimed this lock with x",
                );
            } else {
                rec.attention.push("the lock is already spent".into());
            }
            return Ok(());
        }
        let leaf = match rec.role {
            Role::Taker => self.taker_leaf(rec, terms)?,
            Role::Maker => terms.lataris_tree(&*self.rules)?.maker,
        };
        let raw = self.ltr_leaf_spend(rec, op, terms.ltr_amount()?, &leaf, None, t)?;
        rec.ltr_refund = Some(raw.clone());
        self.set_state(rec, State::Refunding, "refund open: refund sent");
        self.send_ltr(rec, &raw, "refund")
    }

    fn refund_eth(&self, rec: &mut EvmSwapRecord, t: u64) -> Result<()> {
        let Some(p) = rec.eth_lock else {
            self.set_state(rec, State::Abandoned, "nothing was locked");
            return Ok(());
        };
        match self.status_of(&p)? {
            Status::Refunded => {
                self.set_state(rec, State::Refunded, "refund confirmed");
                return Ok(());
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
        match self.track(rec, EthTxKind::Refund)? {
            Progress::Pending | Progress::Mined { success: true, .. } => Ok(()),
            Progress::Nothing | Progress::Dropped | Progress::Mined { success: false, .. } => {
                let key = self.eth_key(rec)?;
                let contract = self.deployment().contract;
                let data = refund_data(&p);
                let gas = self.gas_limit(&key.address(), &contract, 0, &data)?;
                let txs = self.build_eth(&key, &[(EthTxKind::Refund, contract, 0, data, gas)])?;
                self.set_state(rec, State::Refunding, "refund open: refund sent");
                self.send_eth(rec, &txs, "refund")
            }
        }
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
                let gas = self.gas_limit(&from, &terms.token, 0, &data)?;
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
            self.gas_limit(&from, &to, 1, &[])?
        };
        let cost = wei(gas, fees.max_fee);
        if have > cost {
            let txs = self.build_eth(
                &key,
                &[(EthTxKind::Sweep, to, have - cost, Vec::new(), gas)],
            )?;
            return self.send_eth(rec, &txs, "sending the ETH on");
        }
        rec.swept = true;
        rec.note(
            self.clock.now(),
            format!("sent on to {}", crate::eth::keys::to_checksum(&to)),
        );
        Ok(())
    }
}
