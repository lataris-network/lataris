//! The offline signer's own call (docs/SIGNER.md, "A phone as offline signer"): its public keys as the frames of
//! a watch-only export, for a computer's camera (`window.__LATARIS_SIGNER__.export`, `shim.js`).
//!
//! The page asks for a batch: the keys `start..start + count` of each chain, in frames of `frame_bytes`. The
//! batch stays within the keys the signer recognises ([`crate::node::SIGNER_KEYS`]), so a watch-only wallet made
//! from its exports never builds change the signer would take for someone else's. A batch is at most
//! [`MAX_PHONE_EXPORT`] keys per chain: the computer's page sends the frames to its wallet service in one request
//! of at most 1 MiB.

use ltr_walletd::service::Service;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::node::SIGNER_KEYS;

/// The most keys per chain one export from the phone carries.
pub const MAX_PHONE_EXPORT: u32 = 150;
/// The frame sizes the page offers: smaller codes and more of them, or larger and fewer. No larger size is
/// offered: 2,000 bytes make codes of some 3,200 characters (QR version 40), too dense for a computer's camera to
/// read from a phone's screen.
pub const FRAME_SIZES: [usize; 2] = [500, 1_000];

/// What the page asks for.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct ExportRequest {
    /// The first index of each chain.
    pub start: u32,
    /// Keys per chain.
    pub count: u32,
    /// Export bytes per frame: one of [`FRAME_SIZES`].
    pub frame_bytes: usize,
}

/// A refusal as the wallet service words one (`code`, `message`). The page offers only batches within these
/// bounds, so it never meets one.
fn refused(message: &str) -> Value {
    json!({ "code": -8, "message": message, "data": null })
}

/// The frames of the batch `r` of `service`'s wallet, with what they hold (`encodewatchframes`); an error is the
/// service's error object. Keys past the key pool need the wallet unlocked (`wallet_locked`).
pub fn export(service: &Service, r: ExportRequest) -> Result<Value, Value> {
    if !(1..=MAX_PHONE_EXPORT).contains(&r.count) {
        return Err(refused(&format!(
            "export 1 to {MAX_PHONE_EXPORT} keys of each chain at a time"
        )));
    }
    if r.start
        .checked_add(r.count)
        .is_none_or(|end| end > SIGNER_KEYS)
    {
        return Err(refused(&format!(
            "this signer recognises the first {SIGNER_KEYS} keys of each chain: export no key past them"
        )));
    }
    if !FRAME_SIZES.contains(&r.frame_bytes) {
        return Err(refused("not a frame size this app offers"));
    }
    ltr_walletd::methods::call(
        service,
        "encodewatchframes",
        &json!([r.count, r.start, r.frame_bytes]),
    )
    .map_err(|e| json!({ "code": e.code, "message": e.message, "data": e.data }))
}

/// Whether `password` opens the wallet of `service`, one of the wallets a change of mode (either way)
/// answers for ([`crate::App::choose_mode`], which decides by the files on disk which wallets those are): a service
/// with no wallet loaded needs none. The wallet service checks it as an unlock (with its wait after wrong
/// passwords) and the wallet is locked again at once. A wallet that holds no key needs none either. The error is the
/// reason in English words.
pub fn check_password(service: &Service, password: Option<&str>) -> Result<(), String> {
    let Some(wallet) = service.wallet() else {
        return Ok(());
    };
    // A wallet without a secrets file (watch-only, or a multisig setup without a key of its own) holds no key to
    // protect: it needs no password, and its unlock would refuse every one (`WatchOnly`).
    let holds_keys = wallet
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .dir()
        .is_some_and(|d| d.join(crate::node::SECRETS_FILE).is_file());
    if !holds_keys {
        return Ok(());
    }
    let Some(password) = password.filter(|p| !p.is_empty()) else {
        return Err("the mode changes only with the wallet's password".to_owned());
    };
    let checked = ltr_walletd::methods::call(service, "unlock", &json!([password, 10]));
    // Locked again whatever the answer: the keys are not to stay in memory for the change.
    let _locked = ltr_walletd::methods::call(service, "lock", &json!([]));
    checked.map(|_| ()).map_err(|e| e.message)
}
