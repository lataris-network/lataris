//! Savings accounts: P2SLH and hybrid outputs ([WAL-12], ADR 0016), active on regtest only.
//! `getsavingsinfo`, `getsavingslock` and `migrate`: docs/WALLET.md, "Savings".

use std::sync::{Mutex, PoisonError};

use ltr_json::error::{INVALID_PARAMETER, RpcError};
use ltr_json::json::{put_amount, set};
use ltr_primitives::encode::Encode;
use ltr_primitives::{ActiveVersions, Address, Amount, Network, Transaction};
use ltr_wallet::labels::outpoint_string;
use ltr_wallet::{
    Balances, MIGRATION_PRIVACY_NOTICE, MigrationOptions, MigrationPlan, MigrationSchedule,
    SAVINGS_NOTICE, SavingsKey, SavingsKind, Utxo, Wallet, WalletError,
};
use serde_json::{Value, json};

use super::control::fee_limits;
use super::{
    Params, R, WALLET_ERROR, amounts, broadcast, fee_rate, lock, refuse_unlocked_elsewhere,
    required, wallet_err,
};
use crate::host::{Host, UnlockOrigin};

/// One savings lock: its kind, version, program, encoding, its address where savings are
/// offered (`active`; [ADDR-1], ADR 0020), and where its keys are.
pub(super) fn lock_json(key: &SavingsKey, network: Network, active: ActiveVersions) -> Value {
    let lock = key.lock();
    json!({
        "kind": key.path.kind.name(),
        "address": Address::from_lock_active(&lock, network, active).map(|a| a.to_string()),
        "version": lock.version,
        "program": hex::encode(&lock.program),
        "lock": hex::encode(lock.encode()),
        "index": key.path.index,
        "path": key.path.to_string(),
        "ml_path": key.path.ml_path().map(|p| p.to_string()),
    })
}

fn schedule_json(s: Option<MigrationSchedule>) -> Value {
    s.map_or(Value::Null, |s| {
        json!({
            "kind": s.kind.name(),
            "batches_left": s.batches_left,
            "spacing_blocks": s.spacing_blocks,
            "next_height": s.next_height,
        })
    })
}

/// `getsavingsinfo`: whether savings work here and why not, the balances, the locks handed out
/// and a migration in progress.
pub(super) fn info(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let reason = g.check_savings().err().map(|e| e.to_string());
    let active = g.active_versions();
    let b = g.savings_balances();
    let locks: Vec<Value> = g
        .savings_receive_locks()
        .iter()
        .rev()
        .map(|(key, received, count)| {
            let mut v = lock_json(key, svc.network(), active);
            put_amount(&mut v, "received", *received);
            set(&mut v, "tx_count", json!(count));
            v
        })
        .collect();
    let standard = g.balances();
    let mut v = json!({
        "available": reason.is_none(),
        "reason": reason,
        "network": svc.network().name(),
        "activation_height": svc.params().slh_dsa_activation,
        "offered_from": svc.params().savings_offered_from(),
        "recommended": g.recommended_savings().map(SavingsKind::name),
        "kinds": SavingsKind::ALL.iter().map(|k| k.name()).collect::<Vec<_>>(),
        "notice": SAVINGS_NOTICE,
        "coins": g.savings_coins().len(),
        "locks": locks,
        "migration": schedule_json(g.migration_schedule()),
    });
    set(&mut v, "balances", four(&b));
    put_amount(&mut v, "standard_confirmed", standard.confirmed);
    Ok(v)
}

fn four(b: &Balances) -> Value {
    amounts(&[
        ("confirmed", b.confirmed),
        ("unconfirmed", b.unconfirmed),
        ("immature", b.immature),
        ("total", b.total()),
    ])
}

/// `getbalances`: the ordinary coins' balances; savings coins ([WAL-12]) apart, under
/// `savings`, when there are any (a payment spends them only when asked).
pub(super) fn balances(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let mut v = four(&g.balances());
    if !g.savings_coins().is_empty() {
        set(&mut v, "savings", four(&g.savings_balances()));
    }
    Ok(v)
}

fn kind_param(p: &Params<'_>, i: usize) -> Result<SavingsKind, RpcError> {
    match p.opt_str(i, "kind")? {
        None => Ok(SavingsKind::Hybrid),
        Some(s) => SavingsKind::from_name(s).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMETER,
                format!("kind must be \"hybrid\" or \"p2slh\", not {s:?}"),
            )
        }),
    }
}

/// `getsavingslock` (`kind`? `hybrid` or `p2slh`, default hybrid; `new`? default false): the
/// savings lock to receive into, and its address, reused until something pays it unless `new`.
pub(super) fn get_lock(svc: &dyn Host, p: &Params<'_>) -> R {
    let kind = kind_param(p, 0)?;
    let fresh = p.opt_bool(1, "new")?.unwrap_or(false);
    let w = required(svc)?;
    let mut g = lock(&w);
    let key = g.savings_lock(kind, fresh).map_err(|e| wallet_err(&e))?;
    let mut v = lock_json(&key, svc.network(), g.active_versions());
    drop(g);
    set(&mut v, "notice", json!(SAVINGS_NOTICE));
    Ok(v)
}

fn plan_json(plan: &MigrationPlan) -> Value {
    let next = plan.tip.saturating_add(1);
    let batches: Vec<Value> = plan
        .batches
        .iter()
        .map(|b| {
            let mut v = json!({
                "coins": b.coins.iter().map(|u| outpoint_string(&u.outpoint)).collect::<Vec<_>>(),
                "count": b.coins.len(),
                "vsize": b.vsize,
                "not_before": b.not_before,
                "due": b.not_before <= next,
                "over_cap": b.over_cap,
            });
            put_amount(&mut v, "input", b.input_value);
            put_amount(&mut v, "fee", b.fee);
            put_amount(&mut v, "output", b.output_value);
            v
        })
        .collect();
    let skipped = |coins: &[Utxo]| -> Vec<Value> {
        coins
            .iter()
            .map(|u| {
                let mut v = json!({ "outpoint": outpoint_string(&u.outpoint) });
                put_amount(&mut v, "amount", u.output.value);
                v
            })
            .collect()
    };
    let sum = |f: fn(&ltr_wallet::MigrationBatch) -> Amount| {
        Amount::checked_sum(plan.batches.iter().map(f)).unwrap_or(Amount::MAX_MONEY)
    };
    let mut v = json!({
        "target": plan.target.name(),
        "fee_rate": plan.fee_rate,
        "tip": plan.tip,
        "continuing": plan.continuing,
        "spacing_blocks": plan.spacing_blocks,
        "batches": batches,
        "due_now": plan.due(),
        "skipped_dust": skipped(&plan.skipped_dust),
        "skipped_small": skipped(&plan.skipped_small),
        "skipped_frozen": plan.skipped_frozen,
        "skipped_waiting": plan.skipped_waiting,
        "notice": SAVINGS_NOTICE,
        "privacy": MIGRATION_PRIVACY_NOTICE,
    });
    put_amount(&mut v, "total_input", sum(|b| b.input_value));
    put_amount(&mut v, "total_fee", sum(|b| b.fee));
    put_amount(&mut v, "total_output", sum(|b| b.output_value));
    v
}

/// The coins of each batch of a plan as a dry run lists them, from `expect_batches` (a list of
/// lists of `txid:vout`).
fn expected_batches(p: &Params<'_>) -> Result<Option<Vec<Vec<String>>>, RpcError> {
    let Some(v) = p.get(8, "expect_batches") else {
        return Ok(None);
    };
    let bad = || RpcError::params("expect_batches must be a list of lists of coins (txid:vout)");
    v.as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|b| {
            b.as_array()
                .ok_or_else(bad)?
                .iter()
                .map(|c| c.as_str().map(str::to_owned).ok_or_else(bad))
                .collect()
        })
        .collect::<Result<Vec<Vec<String>>, RpcError>>()
        .map(Some)
}

/// Refuse a run whose plan is not `expected`, the one shown (review finding L12): the coins of
/// every batch, in order.
fn check_expected(plan: &MigrationPlan, expected: Option<&[Vec<String>]>) -> Result<(), RpcError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let now: Vec<Vec<String>> = plan
        .batches
        .iter()
        .map(|b| {
            b.coins
                .iter()
                .map(|u| outpoint_string(&u.outpoint))
                .collect()
        })
        .collect();
    if now == expected {
        return Ok(());
    }
    Err(RpcError::new(
        INVALID_PARAMETER,
        "the plan changed since it was shown (coins arrived, were spent or frozen, or the fee \
         rate moved): plan the migration again and check the new plan",
    ))
}

/// `migrate` (`dry_run`? default true, `fee_rate`?, `batches`? default 1, `spacing_blocks`?
/// default 0, `allow_high_fee`?, `max_fee_rate`?, `max_fee`?, `cancel`?, `expect_batches`?):
/// move every spendable coin to the recommended savings lock (hybrid, where active). The dry run
/// shows the plan and changes nothing; a run sends the batches that are due now and keeps the rest
/// as the migration in progress, and with `expect_batches` (the coins of each batch as the dry
/// run listed them) refuses unless its plan is that one. `cancel` ends a migration in progress.
pub(super) fn migrate(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let dry_run = p.opt_bool(0, "dry_run")?.unwrap_or(true);
    let rate = fee_rate(svc, p.opt_u64(1, "fee_rate")?);
    let batches = p.opt_u64(2, "batches")?.unwrap_or(1);
    let spacing = p.opt_u64(3, "spacing_blocks")?.unwrap_or(0);
    let limits = fee_limits(p, 4)?;
    let cancel = p.opt_bool(7, "cancel")?.unwrap_or(false);
    let expected = expected_batches(p)?;
    let options = MigrationOptions {
        fee_rate: rate,
        batches: u32::try_from(batches).map_err(|_| RpcError::params("batches too large"))?,
        spacing_blocks: u32::try_from(spacing)
            .map_err(|_| RpcError::params("spacing_blocks too large"))?,
        limits,
    };
    let w = required(svc)?;
    if cancel {
        let mut g = lock(&w);
        g.check_savings().map_err(|e| wallet_err(&e))?;
        let had = g.cancel_migration().map_err(|e| wallet_err(&e))?;
        return Ok(json!({ "cancelled": had }));
    }
    if dry_run {
        let plan = lock(&w)
            .plan_migration(&options)
            .map_err(|e| wallet_err(&e))?;
        let mut v = plan_json(&plan);
        set(&mut v, "dry_run", json!(true));
        return Ok(v);
    }
    run(svc, &w, &options, expected.as_deref(), own)
}

/// A run of `migrate`: sign and send the batches due now, and keep the rest. The new locks of
/// batches that do not go out are given back ([`Wallet::release_savings_receive`]), so a failed
/// run cannot push savings beyond the restore gap ([WAL-12]); a new migration of which nothing
/// went out is not recorded ([`Wallet::record_migration`]).
fn run(
    svc: &dyn Host,
    w: &Mutex<Wallet>,
    options: &MigrationOptions,
    expected: Option<&[Vec<String>]>,
    own: Option<&UnlockOrigin>,
) -> R {
    let limits = options.limits;
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (plan, txs, start, end) = {
        let mut g = lock(w);
        // A browser session's run signs only with its own unlock, checked under this lock.
        refuse_unlocked_elsewhere(&mut g, own)?;
        // Where savings are refused, say why before asking for the password.
        g.check_savings().map_err(|e| wallet_err(&e))?;
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        let plan = g.plan_migration(options).map_err(|e| wallet_err(&e))?;
        check_expected(&plan, expected)?;
        if plan.batches.is_empty() {
            if plan.continuing {
                g.record_migration(&plan, 0).map_err(|e| wallet_err(&e))?;
            }
            return Err(RpcError::new(
                WALLET_ERROR,
                "nothing to migrate: no spendable coin outside the recommended savings lock is \
                 worth moving at this fee rate",
            ));
        }
        let due = plan.due();
        if due == 0 {
            let at = plan.batches.first().map_or(0, |b| b.not_before);
            return Err(RpcError::new(
                WALLET_ERROR,
                format!(
                    "the next batch of this migration is due at height {at} (the wallet is at \
                     {}); run migrate again then, or cancel it",
                    plan.tip
                ),
            ));
        }
        if let Some(why) = plan
            .batches
            .iter()
            .take(due)
            .find_map(|b| b.over_cap.clone())
        {
            return Err(wallet_err(&WalletError::FeeCap(why)));
        }
        let start = g.savings_receive_next(plan.target);
        let mut txs: Vec<Transaction> = Vec::with_capacity(due);
        for b in plan.batches.iter().take(due) {
            let built = g.build_migration(&plan, b, limits).and_then(|mut f| {
                g.sign_pslt_with(&mut f, limits.is_none())?;
                f.finalize()
            });
            match built {
                Ok(tx) => txs.push(tx),
                Err(e) => {
                    let end = g.savings_receive_next(plan.target);
                    g.release_savings_receive(plan.target, start, end)
                        .map_err(|e| wallet_err(&e))?;
                    return Err(wallet_err(&e));
                }
            }
        }
        let end = g.savings_receive_next(plan.target);
        (plan, txs, start, end)
    };
    let mut sent: Vec<String> = Vec::with_capacity(txs.len());
    let mut failure = None;
    for tx in &txs {
        match broadcast(svc, w, tx) {
            Ok(txid) => sent.push(txid.to_string()),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    let mut g = lock(w);
    g.record_migration(&plan, sent.len())
        .map_err(|e| wallet_err(&e))?;
    if failure.is_some() {
        // Batches go out in order, each with the next lock: the unsent ones hold the last.
        let first_unsent = start.saturating_add(u32::try_from(sent.len()).unwrap_or(u32::MAX));
        g.release_savings_receive(plan.target, first_unsent, end)
            .map_err(|e| wallet_err(&e))?;
    }
    if let Some(e) = failure {
        return Err(RpcError::new(
            e.code,
            format!(
                "{} of {} batches sent ({}); the next one was refused: {}",
                sent.len(),
                txs.len(),
                sent.join(", "),
                e.message
            ),
        ));
    }
    let mut v = plan_json(&plan);
    set(&mut v, "dry_run", json!(false));
    set(&mut v, "sent", json!(sent));
    set(&mut v, "schedule", schedule_json(g.migration_schedule()));
    Ok(v)
}
