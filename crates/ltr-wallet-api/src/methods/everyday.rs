//! Sending everything, the search parameters of `listtransactions` and the past recipients:
//! docs/WALLET.md, "Everyday features".

use std::sync::Mutex;

use ltr_json::error::RpcError;
use ltr_json::json::{put_amount, set};
use ltr_primitives::{Amount, Txid};
use ltr_wallet::{Direction, HistoryFilter, TxSummary, Wallet, WalletError, WalletKind};
use serde_json::{Value, json};

use super::{
    Params, PaymentRequest, R, WALLET_ERROR, address, broadcast_payment, control, fee_rate, lock,
    required, status_json, wallet_err,
};
use crate::host::Host;

/// `sendall` and `createsendallpslt` (`address`, `fee_rate`?, then the spending options): every
/// spendable coin to `address`, the fee taken from the amount. `sendall` (`paying`: the wallet,
/// with the send lock held, and the request id if any) signs and broadcasts (as `send`);
/// `createsendallpslt` returns the unsigned PSLT.
pub(super) fn send_all(
    svc: &dyn Host,
    p: &Params<'_>,
    paying: Option<(&Mutex<Wallet>, Option<&PaymentRequest>)>,
) -> R {
    let to = address(svc, p.str(0, "address")?)?;
    let rate = fee_rate(svc, p.opt_u64(1, "fee_rate")?);
    let spend = control::Spend::parse(p, 2)?;
    let send = paying.is_some();
    let request = paying.and_then(|(_, r)| r);
    let held;
    let w = if let Some((w, _)) = paying {
        w
    } else {
        held = required(svc)?;
        &*held
    };
    let (pslt, tx) = {
        let mut g = lock(w);
        if send {
            if g.kind() != WalletKind::Hd {
                return Err(RpcError::new(
                    WALLET_ERROR,
                    "this wallet cannot sign alone: use createsendallpslt, sign on each signer, \
                     then finalizepslt",
                ));
            }
            if g.is_locked() {
                return Err(wallet_err(&WalletError::Locked));
            }
        }
        let mut f = g
            .create_sendall_pslt_with(&to, rate, &spend.options)
            .map_err(|e| wallet_err(&e))?;
        let amount = f.tx.outputs.first().map_or(Amount::ZERO, |o| o.value);
        spend.check_dust(svc, &[(to, amount)], rate)?;
        if send {
            g.sign_pslt_with(
                &mut f,
                spend.allow_uneconomic || spend.options.limits.is_none(),
            )
            .map_err(|e| wallet_err(&e))?;
            let tx = f.finalize().map_err(|e| wallet_err(&e))?;
            if let Some(r) = request {
                r.record(&mut g, &tx)?;
            }
            (f, Some(tx))
        } else {
            (f, None)
        }
    };
    let fee = pslt.fee().unwrap_or(Amount::ZERO);
    let amount = pslt.tx.outputs.first().map_or(Amount::ZERO, |o| o.value);
    let mut v = match tx {
        None => json!({ "pslt": pslt.to_base64(), "fee_rate": rate }),
        Some(tx) => {
            let txid = broadcast_payment(svc, w, &tx, request)?;
            json!({ "txid": txid.to_string(), "vsize": tx.vsize(), "fee_rate": rate })
        }
    };
    put_amount(&mut v, "fee", fee);
    put_amount(&mut v, "amount", amount);
    Ok(v)
}

/// The search parameters of `listtransactions`, from position 2: `query`, `direction` (`in` or
/// `out`), `since` and `until` (Unix seconds), `min_amount` and `max_amount` (the change to the
/// balance, either way).
fn filter(p: &Params<'_>) -> Result<HistoryFilter, RpcError> {
    let amount = |i: usize, name: &str| {
        p.get(i, name)
            .map(|v| super::parse_amount(v, name))
            .transpose()
    };
    let direction = p
        .opt_str(3, "direction")?
        .map(Direction::parse)
        .transpose()
        .map_err(|e| wallet_err(&e))?;
    Ok(HistoryFilter {
        query: p.opt_str(2, "query")?.map(str::to_owned),
        direction,
        since: p.opt_u64(4, "since")?,
        until: p.opt_u64(5, "until")?,
        min: amount(6, "min_amount")?,
        max: amount(7, "max_amount")?,
    })
}

/// One history line.
fn line(g: &Wallet, s: &TxSummary, tip: Option<u32>) -> Value {
    let mut v = status_json(s.status, tip);
    set(&mut v, "txid", json!(s.txid.to_string()));
    set(&mut v, "time", json!(s.time));
    set(&mut v, "coinbase", json!(s.coinbase));
    put_amount(&mut v, "received", s.received);
    put_amount(&mut v, "sent", s.sent);
    if let Some(fee) = s.fee {
        put_amount(&mut v, "fee", fee);
    }
    if let Some(claim) = s.vault_claim {
        put_amount(&mut v, "vault_claim", claim);
    }
    if let Some(label) = g.tx_label(&s.txid) {
        set(&mut v, "label", json!(label));
    }
    if g.transaction(&s.txid)
        .is_some_and(|r| g.pays_pre_restore_address(&r.tx))
    {
        set(&mut v, "pre_restore_address", json!(true));
    }
    v
}

/// `listtransactions` (`count`?, `skip`?, then the search parameters): newest first.
pub(super) fn list_transactions(svc: &dyn Host, p: &Params<'_>) -> R {
    let count = usize::try_from(p.opt_u64(0, "count")?.unwrap_or(100)).unwrap_or(usize::MAX);
    let skip = usize::try_from(p.opt_u64(1, "skip")?.unwrap_or(0)).unwrap_or(usize::MAX);
    let filter = filter(p)?;
    let w = required(svc)?;
    let g = lock(&w);
    let tip = g.synced_height();
    let out: Vec<Value> = g
        .history_filtered(&filter)
        .iter()
        .skip(skip)
        .take(count)
        .map(|s| line(&g, s, tip))
        .collect();
    Ok(Value::Array(out))
}

/// The label of a transaction as JSON, for `gettransaction`.
pub(super) fn put_label(g: &Wallet, txid: &Txid, v: &mut Value) {
    if let Some(label) = g.tx_label(txid) {
        set(v, "label", json!(label));
    }
}

/// `listrecipients`: the addresses this wallet has paid, newest first.
pub(super) fn list_recipients(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let list = lock(&w).past_recipients();
    Ok(json!(list))
}
