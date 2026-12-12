//! Wallet RPC methods. The method bodies are `ltr-wallet-api`'s ([`ltr_wallet_api::methods`]),
//! run over this service; here are the service's own methods (`stop`, the invoice webhooks) and
//! the browser sessions' rules (R-11): a browser signs only with an unlock it made itself.

use ltr_rpc::error::{INVALID_PARAMETER, RpcError};
use ltr_rpc::json::set;
use ltr_wallet_api::UnlockOrigin;
use ltr_wallet_api::methods as api;
pub use ltr_wallet_api::methods::*;
use serde_json::{Value, json};

use crate::service::Service;

/// Run `method` for the command line (and, through [`web_call`], for a browser session).
pub fn call(svc: &Service, method: &str, params: &Value) -> R {
    match method {
        "stop" => {
            svc.shutdown.notify_one();
            Ok(json!("ltr-walletd stopping"))
        }
        // Command line only: neither is in the web wallet's allowlist.
        "getwebhookinfo" => {
            refuse_while_db_locked(svc, method)?;
            Ok(crate::webhook::info(svc))
        }
        "getwebhooksecret" => {
            refuse_while_db_locked(svc, method)?;
            crate::webhook::secret(svc)
        }
        _ => api::call(svc, method, params),
    }
}

/// Refuse browser session `session` the wallet's keys unless that session unlocked it: a
/// browser signs and spends only with an unlock of its own (at most
/// [`crate::web::MAX_WEB_UNLOCK_SECS`], with the password typed in it), never with the command
/// line's nor with another browser session's (review finding M1: browsers hand a host's cookies to
/// every port of it). A locked wallet is left to the method, which says so (-13).
fn refuse_keys_unlocked_elsewhere(svc: &Service, session: &str) -> Result<(), RpcError> {
    let Some(w) = svc.wallet() else {
        return Ok(());
    };
    if lock(&w).is_locked() {
        return Ok(());
    }
    match svc.unlock_origin() {
        Some(UnlockOrigin::Web(id))
            if ltr_rpc::auth::constant_time_eq(id.as_bytes(), session.as_bytes()) =>
        {
            Ok(())
        }
        Some(UnlockOrigin::Web(_)) => Err(RpcError::new(
            WALLET_UNLOCK_NEEDED,
            "unlock the wallet in this browser first: another browser session unlocked it, and a \
             browser signs only with an unlock of its own",
        )
        .with_reason("unlocked_elsewhere")),
        _ => Err(RpcError::new(
            WALLET_UNLOCK_NEEDED,
            "unlock the wallet in this browser first: it was unlocked from the command line, and a \
             browser signs only with an unlock of its own",
        )
        .with_reason("unlocked_elsewhere")),
    }
}

/// Whether browser session `session` made the current unlock.
fn unlocked_by(svc: &Service, session: &str) -> bool {
    matches!(svc.unlock_origin(), Some(UnlockOrigin::Web(id)) if ltr_rpc::auth::constant_time_eq(id.as_bytes(), session.as_bytes()))
}

/// Lock the wallet if a browser session unlocked it (signing out ends every browser session, so
/// no browser could use that unlock any more). Returns whether it locked.
pub fn lock_web_unlock(svc: &Service) -> bool {
    let Some(w) = svc.wallet() else {
        return false;
    };
    if !matches!(svc.unlock_origin(), Some(UnlockOrigin::Web(_))) {
        return false;
    }
    lock(&w).lock();
    svc.note_lock();
    true
}

/// A browser session's call of `method`, one of [`crate::web::WEB_METHODS`] that has no
/// handler of its own: signing (`signpslt`, `signmessage`, a `migrate` run) needs an unlock
/// made by this same browser session, and `getwalletinfo` shows the wallet locked unless this
/// session unlocked it, so the page asks for the password.
pub fn web_call(svc: &Service, session: &str, method: &str, params: &Value) -> R {
    let p = Params(params);
    match method {
        // Starting a swap signs its lock; a restore and an early abort derive and use its keys.
        "signpslt" | "signmessage" | "startswap" | "restoreswaps" | "cancelswap" => {
            refuse_keys_unlocked_elsewhere(svc, session)?;
        }
        "migrate"
            if p.opt_bool(0, "dry_run")? == Some(false)
                && p.opt_bool(7, "cancel")? != Some(true) =>
        {
            refuse_keys_unlocked_elsewhere(svc, session)?;
        }
        "getwalletinfo" => {
            let mut v = wallet_info(svc);
            if v.get("loaded") == Some(&json!(true))
                && v.get("locked") == Some(&json!(false))
                && !unlocked_by(svc, session)
            {
                set(&mut v, "locked", json!(true));
                set(&mut v, "unlocked_for", Value::Null);
            }
            return Ok(v);
        }
        _ => {}
    }
    call(svc, method, params)
}

/// A browser's `rescan` (Settings, "Look further for payments", [WAL-5]): only with `gap`, and
/// only with the wallet unlocked by this browser session (-13 otherwise), so a browser session
/// without the password cannot make the wallet forget its synced blocks (every confirmed payment
/// pending again, invoice webhooks paused, no address handed out until the scan is back at the
/// tip). A plain rescan is the command line's.
pub fn web_rescan(svc: &Service, session: &str, params: &Value) -> R {
    let p = Params(params);
    if p.get(0, "gap").is_none() {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "a browser session rescans only with gap (Settings, \"Look further for payments\"): \
             a plain rescan is the command line's (ltr-wallet-cli rescan)",
        ));
    }
    let w = required(svc)?;
    if lock(&w).is_locked() {
        return Err(RpcError::new(
            WALLET_UNLOCK_NEEDED,
            "unlock the wallet first: a browser session rescans only an unlocked wallet that \
             derives its own keys",
        )
        .with_reason("wallet_locked"));
    }
    refuse_keys_unlocked_elsewhere(svc, session)?;
    call(svc, "rescan", params)
}

/// A browser's `unlock` by session `session`: at most `max` seconds, and `max` when no timeout
/// is given (R-11). Only that session may sign with it.
pub fn web_unlock(svc: &Service, session: &str, params: &Value, max: u64) -> R {
    unlock(
        svc,
        &Params(params),
        max,
        max,
        UnlockOrigin::Web(session.to_owned()),
    )
}
