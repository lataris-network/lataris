//! Wallet RPC methods. The method bodies are `ltr-wallet-api`'s ([`ltr_wallet_api::methods`]),
//! run over this service; here are the service's own methods (`stop`, the invoice webhooks) and
//! the browser sessions' rules (R-11): a browser signs only with an unlock it made itself.

use ltr_rpc::error::{INVALID_PARAMETER, RpcError};
use ltr_rpc::json::set;
use ltr_wallet::cosigner::cosigner_keys_state;
use ltr_wallet_api::UnlockOrigin;
pub use ltr_wallet_api::methods::*;
use serde_json::{Value, json};

use crate::service::Service;

#[cfg(test)]
thread_local! {
    /// Run on this thread between a browser call's own checks and the method it calls: the tests
    /// of finding W-1 change the unlock there.
    pub(crate) static BEFORE_METHOD: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

/// [`BEFORE_METHOD`], when a test set one.
fn before_method() {
    #[cfg(test)]
    BEFORE_METHOD.with(|h| {
        if let Some(f) = h.borrow().as_ref() {
            f();
        }
    });
}

/// Run `method` for the command line (and, through [`web_call`], for a browser session).
pub fn call(svc: &Service, method: &str, params: &Value) -> R {
    run_as(svc, method, params, None)
}

/// [`call`] for a caller who may use the wallet's keys only with an unlock of its own, `own`
/// ([`call_as`]).
fn run_as(svc: &Service, method: &str, params: &Value, own: Option<&UnlockOrigin>) -> R {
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
        _ => call_as(svc, method, params, own),
    }
}

/// Whether browser session `session` made the current unlock.
fn unlocked_by(svc: &Service, session: &str) -> bool {
    svc.unlock_origin()
        .is_some_and(|o| o.is(&UnlockOrigin::Web(session.to_owned())))
}

/// Lock the wallet if a browser session unlocked it (signing out ends every browser session, so
/// no browser could use that unlock any more). Returns whether it locked. Who unlocked is read
/// under the same lock as the lock, so a command-line unlock made meanwhile stays.
pub fn lock_web_unlock(svc: &Service) -> bool {
    let Some(w) = svc.wallet() else {
        return false;
    };
    let mut g = lock(&w);
    if !matches!(g.unlock_origin(), Some(UnlockOrigin::Web(_))) {
        return false;
    }
    g.lock();
    svc.note_lock();
    true
}

/// A browser session's call of `method`, one of [`crate::web::WEB_METHODS`] that has no
/// handler of its own: signing (`signpslt`, `signmessage`, a `migrate` run) and the swap methods
/// that use the wallet's keys (`startswap`, `restoreswaps`, `cancelswap`, `confirmswap`) need an unlock made by
/// this same browser session (in the Android app, the page's session: its biometric unlock is
/// made there too), checked by each method under the same wallet lock as its use of the keys
/// (finding W-1: an unlock made in between is never used); and `getwalletinfo` shows the wallet
/// locked unless this session unlocked it, so the page asks for the password.
pub fn web_call(svc: &Service, session: &str, method: &str, params: &Value) -> R {
    if method == "getwalletinfo" {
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
    before_method();
    run_as(
        svc,
        method,
        params,
        Some(&UnlockOrigin::Web(session.to_owned())),
    )
}

/// A browser's `rescan` (Settings, "Look further for payments", [WAL-5]): only with `gap`, and
/// only with the wallet unlocked by this browser session (-13 otherwise, checked under the same
/// wallet lock as the rescan), so a browser session without the password cannot make the wallet
/// forget its synced blocks (every confirmed payment pending again, invoice webhooks paused, no
/// address handed out until the scan is back at the tip). A plain rescan is the command line's.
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
    before_method();
    run_as(
        svc,
        "rescan",
        params,
        Some(&UnlockOrigin::Web(session.to_owned())),
    )
}

/// A browser's `revealmnemonic` (R-11, [`crate::web::WEB_REVEAL_RULE`]): only for a wallet
/// made from the web wallet's page whose recovery words have never been checked
/// ([`ltr_wallet::Wallet::unchecked_since_create`]), and only the words and whether a recovery
/// passphrase was set (`has_passphrase`), never the passphrase, so a person whose creation was
/// cut short (a reload, a language change, the app closed) sees the words again and checks them.
/// The same, with no wallet loaded, for the words of this device's cosigner keys that wait for
/// their shared wallet, with the password they were made with, until those words are checked.
/// Any other wallet is refused as if the method were not on the allowlist, before the password is
/// tried.
/// The password goes through the same attempt count as every other check; the record is read
/// again under the same wallet lock as the reveal, so a check that passes in between ends it
/// (the words read are then dropped, wiped, and the call refused).
pub fn web_reveal_mnemonic(svc: &Service, params: &Value) -> R {
    let refused = || {
        RpcError::new(
            ltr_rpc::error::METHOD_NOT_FOUND,
            "revealmnemonic is not available to the web wallet",
        )
        .with_reason("not_available_here")
        .with_data("method", json!("revealmnemonic"))
    };
    // This device's cosigner keys that wait for their shared wallet ([`ltr_wallet::cosigner`]),
    // under the same rule: until their words are checked.
    if svc.wallet().is_none()
        && cosigner_keys_state(svc.dir()).is_some_and(|s| s.unchecked)
        && let Some((m, passphrase)) =
            waiting_words(svc, "revealmnemonic", Params(params).str(0, "password")?)?
    {
        return Ok(json!({ "mnemonic": m.phrase(), "has_passphrase": !passphrase.is_empty() }));
    }
    // No wallet, or not one under the rule: the allowlist's own refusal, as before.
    let Some(w) = svc.wallet().filter(|w| lock(w).unchecked_since_create()) else {
        return Err(refused());
    };
    let password = Params(params).str(0, "password")?;
    let revealed = svc.passwords().check("revealmnemonic", || {
        let g = lock(&w);
        let revealed = g.reveal_mnemonic(password)?;
        Ok(g.unchecked_since_create().then_some(revealed))
    })?;
    let (m, passphrase) = revealed.ok_or_else(refused)?;
    // The words only: the page needs to know a passphrase was set, never the passphrase.
    Ok(json!({ "mnemonic": m.phrase(), "has_passphrase": !passphrase.is_empty() }))
}

/// A browser's `splitrecoverywords` ([`crate::web::WEB_SHEETS_RULE`], [WAL-16]): only under the
/// reveal rule ([`WordsAccess::UncheckedOnly`]); any other method name gets the allowlist's
/// refusal.
pub fn web_sheets(svc: &Service, method: &str, params: &Value) -> R {
    match method {
        "splitrecoverywords" => split_recovery_words(svc, params, WordsAccess::UncheckedOnly),
        _ => Err(RpcError::new(
            ltr_rpc::error::METHOD_NOT_FOUND,
            format!("{method} is not available to the web wallet"),
        )
        .with_reason("not_available_here")
        .with_data("method", json!(method))),
    }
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
