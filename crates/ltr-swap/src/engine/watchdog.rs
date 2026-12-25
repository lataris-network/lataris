//! The refund watchdog (design §3.3, "Bitcoin refund fee bumping"), for both roles.
//!
//! Once the own lock's chain has its median time past above T (the lesser MTP of the sources),
//! the refund is broadcast:
//! - Lataris: the own leaf with `lock_time = T`.
//! - Bitcoin, wallet unlocked: a refund signed at the current estimate (capped at 20 % of the
//!   value); every [`BUMP_AFTER_BLOCKS`] blocks unconfirmed it is replaced at twice the fee
//!   (RBF), and once at the cap a child spends its output at a higher rate (CPFP).
//! - Bitcoin, wallet locked: the highest rung of the ladder pre-signed at funding.

use crate::btc::build::{HtlcSpend, cpfp, refund_vsize};
use crate::btc::fees::{FeeRate, fee_cap};
use crate::btc::script::p2wpkh;
use crate::chain::ChainId;
use crate::engine::{BUMP_AFTER_BLOCKS, DONE_CONFIRMATIONS, Engine};
use crate::error::{Result, SwapError};
use crate::lataris::bump::LtrTxKind;
use crate::record::{LockOutPoint, RawTx, Role, State, SwapRecord};
use crate::terms::Terms;
use crate::timeouts::refund_open;

/// Fee target (blocks) of a refund signed at the time.
pub(crate) const REFUND_TARGET: u16 = 2;

/// The chain, refund time and value of this wallet's own lock.
fn own_leg(rec: &SwapRecord, terms: &Terms) -> (ChainId, u64, u64) {
    match rec.role {
        Role::Taker => (terms.direction.c1(), terms.t1, terms.amount_c1),
        Role::Maker => (terms.direction.c2(), terms.t2, terms.amount_c2),
    }
}

/// The confirmations the terms agreed for this wallet's own lock's chain.
const fn own_confirmations(rec: &SwapRecord, terms: &Terms) -> u32 {
    match rec.role {
        Role::Taker => terms.confirmations_c1,
        Role::Maker => terms.confirmations_c2,
    }
}

/// Advance a swap in `RefundPending` or `Refunding`.
pub(crate) fn refund(engine: &Engine, rec: &mut SwapRecord, terms: &Terms) -> Result<()> {
    let (chain, t, value) = own_leg(rec, terms);
    let Some(lock) = rec.own_outpoint else {
        // The own lock was never seen on chain: nothing to refund yet.
        if rec.own_lock.is_none() {
            engine.set_state(rec, State::Abandoned, "nothing was locked");
        } else {
            rec.attention.push("the own lock is not seen yet".into());
        }
        return Ok(());
    };
    let view = engine.view(chain)?;
    if rec.state == State::RefundPending {
        if !refund_open(t, &view) {
            return Ok(());
        }
        return send_refund(engine, rec, terms, lock, (t, value), view.height_max);
    }

    // Refunding.
    let Some(refund) = rec.refund.clone() else {
        return Err(SwapError::Store("refunding without a refund".into()));
    };
    // Final only at the depth a claim needs ([`Engine::refund_depth`]); until then the step
    // keeps reading x (the maker's step does so in `Refunding` before coming here).
    let depth = engine.refund_depth(chain, own_confirmations(rec, terms));
    if engine.ltr_confirmed_at(rec, LtrTxKind::Refund, depth)? {
        engine.set_state(rec, State::Refunded, "refund confirmed");
        return Ok(());
    }
    let conf = engine.resend_if_unknown(rec, &refund)?;
    if let Some(child) = rec.cpfp.clone() {
        engine.resend_if_unknown(rec, &child)?;
    }
    if conf.is_some_and(|c| c >= depth) {
        engine.set_state(rec, State::Refunded, "refund confirmed");
        return Ok(());
    }
    if conf.is_some_and(|c| c >= DONE_CONFIRMATIONS) {
        // Mined, not yet final: nothing to send or bump.
        return Ok(());
    }
    let LockOutPoint::Bitcoin { outpoint } = lock else {
        // Lataris: sent again, then replaced at a higher fee, even while locked (the swap's own
        // key signs it).
        engine.ltr_fee_step(rec, LtrTxKind::Refund, &refund, None)?;
        return Ok(());
    };
    if engine.is_locked()
        || rec
            .bumped_at
            .is_none_or(|h| view.height_max < h.saturating_add(BUMP_AFTER_BLOCKS))
    {
        return Ok(());
    }
    bump(
        engine,
        rec,
        terms,
        outpoint,
        value,
        &refund,
        view.height_max,
    )
}

/// Send the refund of the own lock, now open: the own leaf on Lataris; on Bitcoin a refund at
/// the current estimate, or the top pre-signed rung while the wallet is locked.
fn send_refund(
    engine: &Engine,
    rec: &mut SwapRecord,
    terms: &Terms,
    lock: LockOutPoint,
    (t, value): (u64, u64),
    height: u64,
) -> Result<()> {
    if engine.spent_by_other(rec, &lock, None)? {
        rec.attention.push("the lock is already spent".into());
        return Ok(());
    }
    let raw = match lock {
        LockOutPoint::Lataris { outpoint } => {
            let leaf = match rec.role {
                Role::Taker => engine.taker_leaf(rec, terms)?,
                Role::Maker => terms.lataris_tree(&*engine.rules)?.maker,
            };
            let (raw, plan) = engine.ltr_leaf_spend(rec, outpoint, value, &leaf, None, t)?;
            // Against the counterparty's claim: confirmed within R of T.
            let r = crate::timeouts::Timeouts::for_direction(terms.direction).r;
            engine.follow_ltr(
                rec,
                LtrTxKind::Refund,
                &raw,
                Some(&plan),
                value,
                t.saturating_add(r),
            );
            raw
        }
        LockOutPoint::Bitcoin { outpoint } => {
            if engine.is_locked() {
                rec.refund_ladder
                    .last()
                    .cloned()
                    .ok_or_else(|| SwapError::Store("no pre-signed refund".into()))?
            } else {
                let rate = engine
                    .btc
                    .deadline_fee_estimate(REFUND_TARGET)
                    .max(FeeRate::MIN_RELAY);
                btc_refund_at(engine, rec, terms, outpoint, value, rate)?
            }
        }
    };
    rec.refund = Some(raw.clone());
    rec.bumped_at = Some(height);
    engine.set_state(rec, State::Refunding, "refund open: refund sent");
    engine.persist_then_send(rec, &raw, "refund")
}

/// Bump a Bitcoin refund that stayed unconfirmed: RBF at twice the fee up to the cap, then one
/// CPFP child from its output.
pub(crate) fn bump(
    engine: &Engine,
    rec: &mut SwapRecord,
    terms: &Terms,
    outpoint: crate::btc::tx::OutPoint,
    value: u64,
    refund: &RawTx,
    height: u64,
) -> Result<()> {
    let tx = refund.as_bitcoin()?;
    let paid = tx.outputs.first().map_or(0, |o| o.value);
    let fee = value.saturating_sub(paid);
    let cap = fee_cap(value);
    if fee < cap {
        // RBF: twice the fee, at most the cap.
        let vsize = tx.vsize().max(1);
        let rate = FeeRate(fee.saturating_mul(2).min(cap).saturating_mul(1_000) / vsize);
        let bumped = btc_refund_at(engine, rec, terms, outpoint, value, rate)?;
        if bumped.txid()? != refund.txid()? {
            rec.refund = Some(bumped.clone());
            rec.bumped_at = Some(height);
            return engine.persist_then_send(rec, &bumped, "refund fee bump (RBF)");
        }
        return Ok(());
    }
    if rec.cpfp.is_none() {
        // CPFP from the refund's output: possible when it pays this wallet's deposit key.
        let key = engine.keys.deposit_key(rec.n)?;
        if rec.payout.btc_script != p2wpkh(key.public()) {
            rec.attention
                .push("the refund is stuck and pays elsewhere: no CPFP possible".into());
            return Ok(());
        }
        let rate = engine
            .btc
            .deadline_fee_estimate(1)
            .max(FeeRate::MIN_RELAY)
            .scaled(2, 1)
            .unwrap_or(FeeRate::MIN_RELAY);
        let child_vsize = 110u64;
        let fee = rate
            .fee_for(tx.vsize().saturating_add(child_vsize))
            .ok_or_else(|| SwapError::overflow("fee"))?
            .min(paid.saturating_sub(crate::btc::build::DUST_P2WPKH));
        let child = RawTx::bitcoin(&cpfp(&tx, 0, &key, &rec.payout.btc_script, fee)?);
        rec.cpfp = Some(child.clone());
        rec.bumped_at = Some(height);
        return engine.persist_then_send(rec, &child, "refund child (CPFP)");
    }
    Ok(())
}

/// A refund of the Bitcoin lock at `outpoint` signed now at `rate`, its fee between the minimum
/// relay fee and the cap.
pub(crate) fn btc_refund_at(
    engine: &Engine,
    rec: &SwapRecord,
    terms: &Terms,
    outpoint: crate::btc::tx::OutPoint,
    value: u64,
    rate: FeeRate,
) -> Result<RawTx> {
    let key = engine.keys.htlc_key(rec.n)?;
    let spend = HtlcSpend {
        outpoint,
        value,
        params: terms.htlc_params()?,
    };
    let vsize = refund_vsize(&spend, &rec.payout.btc_script);
    let min = FeeRate::MIN_RELAY
        .fee_for(vsize)
        .ok_or_else(|| SwapError::overflow("fee"))?;
    let fee = rate
        .fee_for(vsize)
        .ok_or_else(|| SwapError::overflow("fee"))?
        .clamp(min, fee_cap(value).max(min));
    Ok(RawTx::bitcoin(&crate::btc::build::refund(
        &spend,
        &key,
        &rec.payout.btc_script,
        fee,
    )?))
}
