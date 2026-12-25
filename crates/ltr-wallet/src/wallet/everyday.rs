//! Everyday features of the wallet core: sending everything, cancelling a pending payment,
//! searching the history and listing the people paid before (docs/WALLET.md, "Everyday
//! features").

use std::collections::HashSet;

use ltr_primitives::{ActiveVersions, Address, Amount, TxOut, Txid};

use super::{
    DUST_LIMIT, SavingsKind, SpendOptions, TxSummary, Utxo, Wallet, Witness, check_built_cap,
    check_rate_cap, chosen_coins, weight_template,
};
use crate::coinselect::fee_for;
use crate::error::{Result, WalletError};
use crate::fees::FeeLimits;
use crate::pslt::{MAX_FEE_RATE, OutputRole, Pslt};
use crate::store::TxStatus;

/// The most past recipients [`Wallet::past_recipients`] lists.
pub const MAX_PAST_RECIPIENTS: usize = 500;

/// Which way a payment moved the wallet's balance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The balance grew: a payment received.
    In,
    /// The balance shrank: a payment sent (its fee counts).
    Out,
}

impl Direction {
    /// `"in"` or `"out"`, as the RPC names them.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "in" => Ok(Self::In),
            "out" => Ok(Self::Out),
            other => Err(WalletError::Invalid(format!(
                "direction must be \"in\" or \"out\", not {other:?}"
            ))),
        }
    }
}

/// What [`Wallet::history_filtered`] keeps: every condition given must hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryFilter {
    /// Text found (any case) in the transaction id, its label, an address it pays, or the label
    /// of an address it pays.
    pub query: Option<String>,
    /// Received or sent.
    pub direction: Option<Direction>,
    /// First seen at or after this time (Unix seconds).
    pub since: Option<u64>,
    /// First seen at or before this time (Unix seconds).
    pub until: Option<u64>,
    /// The change to the balance, in either direction, is at least this.
    pub min: Option<Amount>,
    /// The change to the balance, in either direction, is at most this.
    pub max: Option<Amount>,
}

impl HistoryFilter {
    /// A filter that keeps everything.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The change a payment made to the balance: what it paid the wallet less what it spent of it.
fn net(s: &TxSummary) -> i128 {
    i128::from(s.received.units()) - i128::from(s.sent.units())
}

impl Wallet {
    /// Every address form this wallet can show, as text: versions 3 to 5 where they exist.
    fn text_of(&self, out: &TxOut) -> Option<String> {
        Address::from_lock_active(
            &out.lock,
            self.network(),
            ActiveVersions::SAVINGS.with_policy_tree(true),
        )
        .map(|a| a.to_string())
    }

    /// A payment of everything the wallet may spend to `to`, the fee taken from the amount: every
    /// confirmed, mature, unfrozen coin (savings coins only with `include_savings`), or just the
    /// named coins with `spend_only`, in one output of their total less the fee at `fee_rate` for
    /// the exact signed size. There is no change. Refused when the coins do not cover the fee
    /// and the dust limit of `to`, and under the fee cap as [`Wallet::create_pslt_with`].
    pub fn create_sendall_pslt_with(
        &mut self,
        to: &Address,
        fee_rate: u64,
        options: &SpendOptions,
    ) -> Result<Pslt> {
        if fee_rate == 0 || fee_rate > MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(MAX_FEE_RATE));
        }
        check_rate_cap(fee_rate, options.limits)?;
        if options.coins.spend_only && options.coins.inputs.is_empty() {
            return Err(WalletError::Invalid(
                "spend only the chosen coins: choose at least one".into(),
            ));
        }
        let tip = self
            .synced_height()
            .ok_or_else(|| WalletError::Invalid("the wallet has not synced yet".into()))?;
        if to.network() != self.network() {
            return Err(WalletError::Invalid(format!(
                "{to} is not a {} address",
                self.network().name()
            )));
        }
        let target = SavingsKind::from_version(to.kind().version());
        if target.is_some() && !self.savings_offered() {
            return Err(WalletError::Invalid(format!(
                "{to}: savings addresses cannot be paid here: {}",
                self.savings_inactive_reason()
            )));
        }
        let all = self.utxos();
        let preset = chosen_coins(&all, &options.coins.inputs)?;
        let active = self.savings_active();
        if !active && preset.iter().any(|u| u.savings.is_some()) {
            return Err(WalletError::Invalid(self.savings_inactive_reason()));
        }
        let mut chosen: Vec<Utxo> = preset.clone();
        if !options.coins.spend_only {
            chosen.extend(all.into_iter().filter(|u| {
                u.spendable
                    && !u.frozen
                    && (u.savings.is_none() || (options.include_savings && active))
                    && !preset.iter().any(|p| p.outpoint == u.outpoint)
            }));
        }
        if chosen.is_empty() {
            return Err(WalletError::Invalid(
                "there is nothing to send: no confirmed, unfrozen coins".into(),
            ));
        }
        let total = Amount::checked_sum(chosen.iter().map(|u| u.output.value))
            .ok_or_else(|| WalletError::Invalid("amount overflow".into()))?
            .units();
        let lock_time = u64::from(tip);
        let witnesses: Vec<Witness> = chosen.iter().map(|u| self.witness_for(u)).collect();
        let sizing = TxOut {
            value: Amount::ZERO,
            lock: to.lock(),
        };
        let weight = weight_template(&[sizing], &witnesses, false, lock_time).weight();
        let fee = fee_for(weight, fee_rate);
        let dust = target.map_or(DUST_LIMIT, SavingsKind::dust_limit);
        let value = total.checked_sub(fee).filter(|v| *v >= dust).ok_or_else(|| {
            WalletError::reasoned(
                "not_enough_for_fee",
                format!(
                    "everything the wallet can spend ({}) is not enough to pay the fee of {} units at \
                     {fee_rate} units/vB and leave the {dust} units an output needs",
                    Amount::from_units(total),
                    fee
                ),
            )
            .with_arg("fee", fee)
            .with_arg("dust", dust)
        })?;
        let output = TxOut {
            value: Amount::from_units(value),
            lock: to.lock(),
        };
        let refs: Vec<&Utxo> = chosen.iter().collect();
        self.assemble_pslt(
            &refs,
            &[(output, OutputRole::Payment)],
            lock_time,
            fee_rate,
            options.limits,
        )
    }

    /// A replacement for the pending payment `txid` that pays nobody else: it spends the same
    /// coins, none of its payments are kept, and everything but the fee comes back to this wallet
    /// (one change output), at `fee_rate`, which must be above the payment's own ([POL-6]). The
    /// extra fee comes from that output, and from more confirmed coins only if it is too small.
    /// If the first payment is mined before the replacement, it still stands. Refused as
    /// [`Wallet::create_bump_pslt_with`] is, and when the coins cannot pay the fee and leave an
    /// output worth keeping.
    pub fn create_cancel_pslt_with(
        &mut self,
        txid: &Txid,
        fee_rate: u64,
        limits: Option<FeeLimits>,
    ) -> Result<Pslt> {
        if fee_rate == 0 || fee_rate > MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(MAX_FEE_RATE));
        }
        check_rate_cap(fee_rate, limits)?;
        let pslt = self.build_bump(txid, fee_rate, true).map_err(|e| match e {
            WalletError::InsufficientFunds { .. } => WalletError::reasoned(
                "not_enough_for_fee",
                "the coins of this payment cannot pay a fee that high and still leave an output \
                 worth keeping: try a lower fee rate",
            ),
            other => other,
        })?;
        check_built_cap(
            limits,
            pslt.fee().unwrap_or(Amount::ZERO),
            pslt.signed_weight_with(self.signing_rules()).div_ceil(4),
        )?;
        Ok(pslt)
    }

    /// The history, newest first, of the payments that meet every condition of `filter`.
    pub fn history_filtered(&self, filter: &HistoryFilter) -> Vec<TxSummary> {
        let query = filter
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_lowercase);
        self.history()
            .into_iter()
            .filter(|s| {
                let n = net(s);
                filter.direction.is_none_or(|d| match d {
                    Direction::In => n > 0,
                    Direction::Out => n < 0,
                }) && filter.since.is_none_or(|t| s.time >= t)
                    && filter.until.is_none_or(|t| s.time <= t)
                    && filter
                        .min
                        .is_none_or(|m| n.unsigned_abs() >= u128::from(m.units()))
                    && filter
                        .max
                        .is_none_or(|m| n.unsigned_abs() <= u128::from(m.units()))
                    && query.as_deref().is_none_or(|q| self.mentions(s, q))
            })
            .collect()
    }

    /// Whether `q` (lower case) is in the transaction id, its label, an address it pays or the
    /// label of one.
    fn mentions(&self, s: &TxSummary, q: &str) -> bool {
        if s.txid.to_string().contains(q) {
            return true;
        }
        if self
            .tx_labels
            .get(&s.txid)
            .is_some_and(|l| l.to_lowercase().contains(q))
        {
            return true;
        }
        let Some(rec) = self.txs.get(&s.txid) else {
            return false;
        };
        rec.tx
            .outputs
            .iter()
            .filter_map(|o| self.text_of(o))
            .any(|a| {
                a.contains(q)
                    || self
                        .labels
                        .get(&a)
                        .is_some_and(|l| l.to_lowercase().contains(q))
            })
    }

    /// The addresses this wallet has paid, newest first, at most [`MAX_PAST_RECIPIENTS`]: the
    /// outputs that are not its own, of the payments it funded (not those dropped).
    pub fn past_recipients(&self) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for s in self.history() {
            if s.sent.units() == 0 || s.status == TxStatus::Dropped {
                continue;
            }
            let Some(rec) = self.txs.get(&s.txid) else {
                continue;
            };
            for o in &rec.tx.outputs {
                if self.is_mine(&o.lock) {
                    continue;
                }
                if let Some(a) = self.text_of(o)
                    && seen.insert(a.clone())
                {
                    out.push(a);
                    if out.len() == MAX_PAST_RECIPIENTS {
                        return out;
                    }
                }
            }
        }
        out
    }

    /// The label of a transaction, if it has one.
    pub fn tx_label(&self, txid: &Txid) -> Option<&str> {
        self.tx_labels.get(txid).map(String::as_str)
    }
}
