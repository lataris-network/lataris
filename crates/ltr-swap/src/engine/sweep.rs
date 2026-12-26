//! Moving what a swap's Bitcoin deposit address holds (`sweepswapdeposit`): a deposit that came
//! late or short, the funding's change, a refund, a claim paid there. Nothing else ever spends
//! that address again once the swap has funded its lock.
//!
//! A sweep spends only confirmed coins the swap does not need: all of them once the swap is
//! final; while it is open, none before a taker selling BTC has funded its lock (they are for the
//! lock), and never an output of the swap's own claim, refund or refund child. Like every other
//! transaction it is stored in the swap's record before it is sent, and a sweep stored but never
//! seen is sent again, never replaced by a different one.

use crate::btc::build::{DepositUtxo, sweep};
use crate::btc::fees::FeeRate;
use crate::btc::quorum::MAX_FEE_RATE;
use crate::btc::script::p2wpkh;
use crate::btc::source::ScriptUtxo;
use crate::btc::tx::OutPoint;
use crate::engine::Engine;
use crate::error::{Result, SwapError};
use crate::record::{RawTx, Role, SwapRecord};
use crate::terms::Direction;

/// The fee target (blocks) of a sweep when no rate is given: it has no deadline.
const SWEEP_TARGET: u16 = 6;
/// A sweep pays at most this share of what it moves in fees, in basis points (10 %).
pub const MAX_SWEEP_FEE_BPS: u64 = 1_000;

/// What a swap's deposit address holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepositHoldings {
    /// The address.
    pub address: String,
    /// Everything there, confirmed or not (satoshis).
    pub total: u64,
    /// What a sweep may move now (satoshis).
    pub sweepable: u64,
    /// Why some of it may not be moved now: `unconfirmed`, `needed_to_fund`, `swap_lock` (spent
    /// by the swap's lock, not confirmed yet), `swap_output`, `sweep_pending`.
    pub held: Option<&'static str>,
}

/// A sweep stored and sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sweep {
    /// Its transaction id (display order).
    pub txid: String,
    /// What it pays to the address given (satoshis).
    pub amount: u64,
    /// Its fee (satoshis).
    pub fee: u64,
    /// A sweep stored earlier and sent again, not a new one.
    pub again: bool,
    /// Why it could not be sent now (it is stored: the next call sends it again).
    pub not_sent: Option<String>,
}

impl Engine {
    fn deposit_script(&self, rec: &SwapRecord) -> Result<Vec<u8>> {
        Ok(p2wpkh(self.keys.deposit_key(rec.n)?.public()))
    }

    /// The inputs of this record's sweeps that wait in the sources' mempools.
    fn pending_sweep_inputs(&self, rec: &SwapRecord) -> Result<Vec<OutPoint>> {
        let mut out = Vec::new();
        for raw in &rec.sweeps {
            if self.btc.confirmations(&raw.txid()?)? == Some(0) {
                out.extend(raw.as_bitcoin()?.inputs.iter().map(|i| i.prevout));
            }
        }
        Ok(out)
    }

    /// The deposit coins this swap's own Bitcoin lock spends, while that lock is unconfirmed and can
    /// still confirm: stored is not sent (a stop before the broadcast), and a source may list a coin
    /// as unspent while its mempool holds the lock. A lock one of
    /// whose coins a confirmed transaction of another spends can never confirm, and frees the rest.
    fn own_lock_inputs(&self, rec: &SwapRecord) -> Result<Vec<OutPoint>> {
        let Some(raw @ RawTx::Bitcoin { .. }) = &rec.own_lock else {
            return Ok(Vec::new());
        };
        let lock = raw.as_bitcoin()?;
        let txid = lock.txid();
        if self.btc.confirmations(&txid)?.is_some_and(|c| c >= 1) {
            return Ok(Vec::new());
        }
        for i in &lock.inputs {
            if let Some(other) = self.btc.find_spend(&i.prevout)?
                && other.txid() != txid
                && self
                    .btc
                    .confirmations(&other.txid())?
                    .is_some_and(|c| c >= 1)
            {
                return Ok(Vec::new());
            }
        }
        Ok(lock.inputs.iter().map(|i| i.prevout).collect())
    }

    /// Every coin at the deposit address of `rec`, those a sweep may move, and why others not.
    fn sweep_plan(
        &self,
        rec: &SwapRecord,
    ) -> Result<(Vec<ScriptUtxo>, Vec<ScriptUtxo>, Option<&'static str>)> {
        let all = self
            .btc
            .script_utxos(&self.deposit_script(rec)?, self.networks.bitcoin_since())?;
        let terms = rec.terms()?;
        let funds_from_it = !rec.state.is_final()
            && rec.role == Role::Taker
            && terms.direction == Direction::SellBtcForLtr
            && rec.own_lock.is_none();
        let own: Vec<[u8; 32]> = rec
            .refund_ladder
            .iter()
            .chain(&rec.refund)
            .chain(&rec.cpfp)
            .chain(&rec.claim)
            .filter_map(|t| t.txid().ok())
            .collect();
        let pending = self.pending_sweep_inputs(rec)?;
        let locking = if rec.state.is_final() {
            Vec::new()
        } else {
            self.own_lock_inputs(rec)?
        };
        let mut held = None;
        let mut spare = Vec::new();
        for u in &all {
            let why = if pending.contains(&u.outpoint) {
                Some("sweep_pending")
            } else if locking.contains(&u.outpoint) {
                Some("swap_lock")
            } else if u.height.is_none() {
                Some("unconfirmed")
            } else if funds_from_it {
                Some("needed_to_fund")
            } else if !rec.state.is_final() && own.contains(&u.outpoint.txid) {
                Some("swap_output")
            } else {
                None
            };
            match why {
                Some(w) => {
                    held.get_or_insert(w);
                }
                None => spare.push(*u),
            }
        }
        Ok((all, spare, held))
    }

    /// What the deposit address of `rec` holds, and what a sweep may move now.
    pub fn deposit_holdings(&self, rec: &SwapRecord) -> Result<DepositHoldings> {
        let (all, spare, held) = self.sweep_plan(rec)?;
        let sum = |v: &[ScriptUtxo]| v.iter().map(|u| u.value).fold(0, u64::saturating_add);
        Ok(DepositHoldings {
            address: crate::btc::address::from_script(
                &self.deposit_script(rec)?,
                self.networks.bitcoin,
            )?,
            total: sum(&all),
            sweepable: sum(&spare),
            held,
        })
    }

    /// Move what swap `id`'s deposit address holds and the swap does not need to `dest` (a
    /// Bitcoin address of this network), at `rate` (default: the estimate for 6 blocks). Refused
    /// above [`MAX_FEE_RATE`], when the fee would pass [`MAX_SWEEP_FEE_BPS`] of what is moved,
    /// when what is left is dust, and when there is nothing to move. Stored in the record, then
    /// sent; a sweep stored but not seen by the sources is sent again instead of a new one.
    pub fn sweep_deposit(&self, id: &[u8; 16], dest: &str, rate: Option<FeeRate>) -> Result<Sweep> {
        let lock = self.swap_lock(id);
        let _held = Self::try_hold(&lock)?;
        let mut rec = self
            .store
            .get(id)?
            .ok_or_else(|| SwapError::Store("no such swap".into()))?;
        let dest_script = crate::btc::address::to_script(dest.trim(), self.networks.bitcoin)
            .map_err(|_| {
                SwapError::Refused(format!(
                    "{dest} is not a Bitcoin address of this network ({}…)",
                    self.networks.bitcoin.hrp()
                ))
            })?;
        let deposit = self.deposit_script(&rec)?;
        if dest_script == deposit {
            return Err(SwapError::Refused(
                "that is the swap's deposit address itself".into(),
            ));
        }
        // A sweep stored but never seen goes out again; one no source takes is given up for a
        // new one (at the rate asked now), which spends the same coins.
        if let Some(s) = self.resend_stored_sweep(&rec, &deposit)?
            && s.not_sent.is_none()
        {
            return Ok(s);
        }
        let (_, spare, held) = self.sweep_plan(&rec)?;
        if spare.is_empty() {
            let why = match held {
                Some("needed_to_fund") => {
                    ": the swap funds its lock from it (call the swap off first)"
                }
                Some("unconfirmed") => ": what is there is not confirmed yet",
                Some("sweep_pending") => ": a sweep already sent is not confirmed yet",
                Some("swap_lock") => ": the swap's lock spends it and is not confirmed yet",
                Some(_) => ": what is there belongs to the open swap",
                None => "",
            };
            return Err(SwapError::Refused(format!(
                "nothing to move from the deposit address{why}"
            )));
        }
        let rate = rate
            .unwrap_or_else(|| self.btc.fee_estimate(SWEEP_TARGET))
            .max(FeeRate::MIN_RELAY);
        if rate > MAX_FEE_RATE {
            return Err(SwapError::Refused(format!(
                "a fee rate of {} sat/vB is above the most allowed ({} sat/vB)",
                rate.0 / 1_000,
                MAX_FEE_RATE.0 / 1_000
            )));
        }
        let utxos: Vec<DepositUtxo> = spare
            .iter()
            .map(|u| DepositUtxo {
                outpoint: u.outpoint,
                value: u.value,
            })
            .collect();
        let key = self.keys.deposit_key(rec.n)?;
        let (tx, fee) = sweep(&utxos, &key, &dest_script, rate).map_err(|e| match e {
            SwapError::Range(why) => SwapError::Refused(why),
            other => other,
        })?;
        let total = utxos.iter().map(|u| u.value).fold(0, u64::saturating_add);
        let most =
            u64::try_from(u128::from(total) * u128::from(MAX_SWEEP_FEE_BPS) / 10_000).unwrap_or(0);
        if fee > most {
            return Err(SwapError::Refused(format!(
                "the fee would be {fee} sats, more than {most} (10 % of the {total} sats moved): \
                 choose a lower fee rate or wait"
            )));
        }
        let raw = RawTx::bitcoin(&tx);
        let txid = tx.txid_hex();
        rec.sweeps.push(raw.clone());
        rec.note(
            self.clock.now(),
            format!("deposit sweep of {total} sats to {dest}: {txid}"),
        );
        // Stored (compare and swap) before it leaves.
        self.save(&mut rec)?;
        let not_sent = self.send(&raw).err().map(|e| e.to_string());
        Ok(Sweep {
            txid,
            amount: total.saturating_sub(fee),
            fee,
            again: false,
            not_sent,
        })
    }

    /// The last sweep stored, sent again, when no source knows it and every coin it spends is
    /// still at the deposit address (a stop between storing and sending).
    fn resend_stored_sweep(&self, rec: &SwapRecord, deposit: &[u8]) -> Result<Option<Sweep>> {
        let Some(raw) = rec.sweeps.last() else {
            return Ok(None);
        };
        if self.btc.confirmations(&raw.txid()?)?.is_some() {
            return Ok(None);
        }
        let tx = raw.as_bitcoin()?;
        let here = self
            .btc
            .script_utxos(deposit, self.networks.bitcoin_since())?;
        let spends: Vec<u64> = tx
            .inputs
            .iter()
            .map(|i| {
                here.iter()
                    .find(|u| u.outpoint == i.prevout)
                    .map(|u| u.value)
            })
            .collect::<Option<Vec<u64>>>()
            .unwrap_or_default();
        if spends.len() != tx.inputs.len() {
            return Ok(None);
        }
        let total = spends.iter().copied().fold(0, u64::saturating_add);
        let amount = tx
            .outputs
            .iter()
            .map(|o| o.value)
            .fold(0, u64::saturating_add);
        let not_sent = self.send(raw).err().map(|e| e.to_string());
        Ok(Some(Sweep {
            txid: tx.txid_hex(),
            amount,
            fee: total.saturating_sub(amount),
            again: true,
            not_sent,
        }))
    }
}
