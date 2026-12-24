//! Message signatures ([WAL-11]), the health check, the CSV history and wallet events:
//! docs/WALLET.md, "Signing messages", "Wallet health", "Exporting the history" and "Reorganisation
//! notices".

use ltr_json::error::RpcError;
use ltr_wallet::wallet::StuckPayment;
use ltr_wallet::wallet::now;
use ltr_wallet::{
    BACKUP_REMINDER_SECS, KEY_POOL_WARN, RECENT_EVENT_SECS, STUCK_PAYMENT_SECS, TxStatus, Wallet,
    WalletEvent, WalletEventKind, WalletKind,
};
use serde_json::{Value, json};

use super::{
    Params, R, key_pool_warnings, lock, refuse_unlocked_elsewhere, required, status_json,
    wallet_err,
};
use crate::host::{Host, SyncStatus, UnlockOrigin};

/// What every health answer says first: it looks, it does not promise.
pub const HEALTH_NOTE: &str = "A health check is not a guarantee: it reports what this wallet \
     service can see now, and only the things listed here. It cannot tell whether your paper copy \
     is still where you keep it, or whether a payment will confirm.";

/// `signmessage` (`address`, `message`): a [WAL-11] signature, base64. The wallet must be
/// unlocked; the address must be one of its own single-key addresses.
pub(super) fn sign_message(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let address = p.str(0, "address")?;
    let message = p.str(1, "message")?;
    let w = required(svc)?;
    let mut g = lock(&w);
    refuse_unlocked_elsewhere(&mut g, own)?;
    let proof = g
        .sign_message(address, message)
        .map_err(|e| wallet_err(&e))?;
    Ok(json!(proof.to_base64()))
}

/// `verifymessage` (`address`, `signature`, `message`): true when the signature shows that the
/// key of `address` signed `message` on this network. Needs no wallet. A malformed address or
/// signature is an error (-5, -8); a signature by another key, or of another message, is false.
pub(super) fn verify_message(svc: &dyn Host, p: &Params<'_>) -> R {
    let address = p.str(0, "address")?;
    let signature = p.str(1, "signature")?;
    let message = p.str(2, "message")?;
    ltr_wallet::message::p2pqh_address_program(svc.network(), address).map_err(|e| {
        RpcError::new(
            ltr_json::error::INVALID_ADDRESS_OR_KEY,
            wallet_err(&e).message,
        )
    })?;
    ltr_wallet::verify_message(svc.network(), address, message, signature)
        .map(Value::Bool)
        .map_err(|e| wallet_err(&e))
}

/// `exporttransactions`: the history as CSV text (docs/WALLET.md, "Exporting the history").
pub(super) fn export_transactions(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let csv = lock(&w).transactions_csv();
    Ok(json!(csv))
}

/// One event as JSON, with where each of its transactions stands now.
fn event_json(e: &WalletEvent, w: &Wallet) -> Value {
    let WalletEventKind::Reorg {
        fork_height,
        blocks,
        txs,
    } = &e.kind;
    let tip = w.synced_height();
    let txs: Vec<Value> = txs
        .iter()
        .map(|(txid, height)| {
            let mut now = w.transaction(txid).map_or_else(
                || json!({ "status": "unknown" }),
                |r| status_json(r.status, tip),
            );
            super::set(&mut now, "txid", json!(txid.to_string()));
            super::set(&mut now, "height_before", json!(height));
            now
        })
        .collect();
    json!({
        "id": e.id,
        "time": e.time,
        "kind": "reorg",
        "fork_height": fork_height,
        "blocks": blocks,
        "txs": txs,
        "summary": format!(
            "a reorganisation rolled back {blocks} block(s) and took {} of this wallet's transactions out of the chain",
            txs.len()
        ),
    })
}

/// `listwalletevents` (`count`? default 100): newest first.
pub(super) fn list_events(svc: &dyn Host, p: &Params<'_>) -> R {
    let count = usize::try_from(p.opt_u64(0, "count")?.unwrap_or(100)).unwrap_or(usize::MAX);
    let w = required(svc)?;
    let g = lock(&w);
    let out: Vec<Value> = g
        .events()
        .rev()
        .take(count)
        .map(|e| event_json(e, &g))
        .collect();
    Ok(Value::Array(out))
}

fn days(secs: u64) -> u64 {
    secs / 86_400
}

/// How invoice webhook delivery stands, for the health check: counts only, never the receiver's
/// address or the error text (a browser session reads this too).
fn webhook_health(svc: &dyn Host, findings: &mut Vec<String>) -> Value {
    let hooks = svc
        .webhook_info()
        .unwrap_or_else(|| serde_json::json!({ "enabled": false }));
    let enabled = hooks
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let failed = hooks.get("failed").and_then(Value::as_u64).unwrap_or(0);
    let pending = hooks.get("pending").and_then(Value::as_u64).unwrap_or(0);
    let failing = pending > 0 && hooks.get("last_error").is_some_and(|e| !e.is_null());
    if failed > 0 {
        findings.push(format!(
            "{failed} webhook event(s) were given up on after every retry (webhooks/failed/)"
        ));
    }
    if failing {
        findings.push(format!(
            "webhook delivery is failing; {pending} event(s) wait (ltr-wallet-cli invoice webhooks)"
        ));
    }
    json!({ "enabled": enabled, "failed": failed, "pending": pending, "failing": failing })
}

/// How the wallet stands with the node, for the health check: the `node` object, and a finding
/// unless a sync has reached the node's tip and the wallet is not behind it. `in_touch` is true
/// only after a sync completed since the service started and no sync has failed since.
fn node_health(status: &SyncStatus, synced: Option<u32>) -> (Value, Option<String>) {
    let behind = status.node_height.filter(|&n| synced.is_none_or(|s| s < n));
    let finding = if let Some(e) = &status.error {
        Some(format!("not in touch with the node: {e}"))
    } else if let Some(n) = behind {
        Some(format!(
            "the wallet is catching up with the node (block {} of {n}): balances, waiting payments and reorganisations are not up to date until it is done",
            synced.map_or_else(|| "none".to_owned(), |s| s.to_string())
        ))
    } else if status.last_synced.is_none() {
        Some("the wallet has not finished a sync with the node since the service started: balances, waiting payments and reorganisations may be out of date until it does".to_owned())
    } else {
        None
    };
    let node = json!({
        "in_touch": status.error.is_none() && status.last_synced.is_some(),
        "last_synced": status.last_synced,
        "node_height": status.node_height,
        "synced_height": synced,
    });
    (node, finding)
}

/// The findings about payments waiting more than 24 hours: `bumpfee` only for the wallet's own
/// payments; none while the wallet is not up to date with the node (`current` false), when
/// "pending" may only mean "not synced yet".
fn stuck_findings(stuck: &[StuckPayment], current: bool) -> Vec<String> {
    if !current {
        return Vec::new();
    }
    let out = stuck.iter().filter(|s| s.outgoing).count();
    let incoming = stuck.len() - out;
    let mut findings = Vec::new();
    if out > 0 {
        findings.push(format!(
            "{out} payment(s) this wallet sent have waited more than 24 hours for a block: speed them up (bumpfee, cpfp) or wait"
        ));
    }
    if incoming > 0 {
        findings.push(format!(
            "{incoming} incoming payment(s) have waited more than 24 hours for a block: the sender can speed them up, or you can with cpfp; or wait"
        ));
    }
    findings
}

/// `getwallethealth`: what this service can check about the wallet now, with a finding for each
/// thing that needs attention (docs/WALLET.md, "Wallet health").
pub(super) fn wallet_health(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let now = now();
    let status = svc.status();
    let mut g = lock(&w);
    let info = g.info();
    let mut findings: Vec<String> = Vec::new();

    let has_words = g.kind() == WalletKind::Hd || g.own_slot().is_some();
    let verified = g.backup_verified();
    let due = g.backup_check_due(now);
    if has_words && due {
        findings.push(match verified {
            None => "the recovery words have never been checked against this wallet: check your paper copy (Settings, \"Check my paper copy\", or ltr-wallet-cli call testrestore -)".to_owned(),
            Some(t) => format!(
                "the recovery words were last checked {} days ago: check your paper copy again",
                days(now.saturating_sub(t))
            ),
        });
    }

    let keys_left = g.keys_left();
    findings.extend(key_pool_warnings(
        info.kind,
        keys_left,
        info.pool[0].min(info.pool[1]),
    ));
    if info.gap_exceeded {
        findings.push(
            "payments may have arrived beyond the addresses this wallet watches while locked: unlock it to look for them".into(),
        );
    }

    let (node, node_finding) = node_health(&status, info.synced_height);
    let stuck = g.stuck_payments(now, STUCK_PAYMENT_SECS);
    findings.extend(stuck_findings(&stuck, node_finding.is_none()));

    let recent = g.events_since(now.saturating_sub(RECENT_EVENT_SECS));
    let reorgs: Vec<Value> = recent.iter().map(|e| event_json(e, &g)).collect();
    if !reorgs.is_empty() {
        findings.push(format!(
            "{} reorganisation(s) in the last 7 days took this wallet's transactions out of the chain: look at listwalletevents",
            reorgs.len()
        ));
    }

    let webhooks = webhook_health(svc, &mut findings);
    findings.extend(node_finding);

    let stuck_json: Vec<Value> = stuck
        .iter()
        .map(|s| {
            json!({
                "txid": s.txid.to_string(),
                "since": s.since,
                "hours": now.saturating_sub(s.since) / 3_600,
                "outgoing": s.outgoing,
            })
        })
        .collect();
    let pending_total = g
        .history()
        .iter()
        .filter(|s| s.status == TxStatus::Pending)
        .count();
    Ok(json!({
        "note": HEALTH_NOTE,
        "checked_at": now,
        "findings": findings,
        "backup": {
            "has_words": has_words,
            "last_verified": verified,
            "days_since": verified.map(|t| days(now.saturating_sub(t))),
            "check_due": has_words && due,
            "reminder_days": days(BACKUP_REMINDER_SECS),
        },
        "keys": {
            "receive_left": keys_left[0],
            "change_left": keys_left[1],
            // An HD wallet derives more whenever it is unlocked; watch-only and multisig wallets
            // only have the keys they were given.
            "can_derive_more": info.kind == WalletKind::Hd,
            "warn_below": KEY_POOL_WARN,
        },
        "unconfirmed": {
            "pending": pending_total,
            "over_24h": stuck_json,
        },
        "webhooks": webhooks,
        "recent_reorgs": reorgs,
        "node": node,
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn status(
        node_height: Option<u32>,
        error: Option<&str>,
        last_synced: Option<u64>,
    ) -> SyncStatus {
        SyncStatus {
            node_height,
            error: error.map(str::to_owned),
            last_synced,
            at_network_tip: None,
        }
    }

    #[test]
    fn no_sync_yet_is_a_finding_and_not_in_touch() {
        // Just started: no sync has completed, and none has failed yet either.
        let (node, finding) = node_health(&SyncStatus::default(), Some(100));
        assert_eq!(node["in_touch"], json!(false));
        assert!(finding.unwrap().contains("has not finished a sync"));
    }

    #[test]
    fn a_wallet_behind_the_node_is_a_finding() {
        // The first sync read the node's tip and is still catching up.
        let (node, finding) = node_health(&status(Some(50_000), None, None), Some(10_000));
        assert_eq!(node["in_touch"], json!(false));
        assert_eq!(node["node_height"], json!(50_000));
        assert!(finding.unwrap().contains("block 10000 of 50000"));
        // A later sync, after an earlier one completed: in touch, but still behind.
        let (node, finding) = node_health(&status(Some(12), None, Some(5)), Some(10));
        assert_eq!(node["in_touch"], json!(true));
        assert!(finding.unwrap().contains("catching up"));
        // Nothing synced yet at all.
        let (_, finding) = node_health(&status(Some(3), None, None), None);
        assert!(finding.unwrap().contains("block none of 3"));
    }

    #[test]
    fn a_sync_error_is_reported_and_a_current_wallet_has_no_finding() {
        let (node, finding) = node_health(&status(Some(10), Some("refused"), Some(5)), Some(10));
        assert_eq!(node["in_touch"], json!(false));
        assert_eq!(finding.unwrap(), "not in touch with the node: refused");
        let (node, finding) = node_health(&status(Some(10), None, Some(5)), Some(10));
        assert_eq!(node["in_touch"], json!(true));
        assert_eq!(finding, None);
    }

    #[test]
    fn only_the_wallets_own_payments_are_offered_bumpfee() {
        let stuck = |outgoing| StuckPayment {
            txid: ltr_primitives::Txid::ZERO,
            since: 0,
            outgoing,
        };
        let f = stuck_findings(&[stuck(true)], true);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains("bumpfee"));
        let f = stuck_findings(&[stuck(false), stuck(false)], true);
        assert_eq!(f.len(), 1);
        assert!(f[0].starts_with("2 incoming"));
        assert!(!f[0].contains("bumpfee"), "{}", f[0]);
        assert!(
            stuck_findings(&[stuck(true)], false).is_empty(),
            "not up to date with the node: pending may only mean not synced yet"
        );
    }
}
