//! Split recovery words ([WAL-16], docs/WALLET.md, "Split recovery words"): a wallet's sheets
//! (`splitrecoverywords`), the check that sheets restore this wallet (`checkrecoverysheets`), and
//! sheets read where the recovery words are read (`createwallet`'s restore, `testrestore`).
//!
//! Sheets are as secret as the words: `T` of them are the wallet. So a browser session makes them
//! only under the rule that lets it see the words again (walletd's `WEB_REVEAL_RULE`, review
//! finding R-11): a wallet made from the page whose words have never been checked. Checking them
//! answers only whether the sheets given restore the wallet, with the password: open to a browser
//! session at any time, as checking the words is.

use std::sync::{Arc, Mutex};

use ltr_json::Params;
use ltr_json::error::{INVALID_PARAMETER, METHOD_NOT_FOUND, RpcError};
use ltr_wallet::split::{self, DEFAULT_COUNT, DEFAULT_THRESHOLD, SHEET_WORDS};
use ltr_wallet::{Mnemonic, Wallet, WalletKind};
use serde_json::{Value, json};

use super::{R, lock, required, wallet_err};
use crate::host::Host;

/// The most sheets one list may hold: a set of 16 groups of 16.
pub const MAX_SHEETS_GIVEN: usize = 256;

/// Who calls a method that handles the whole recovery secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordsAccess {
    /// The command line (and the service's own callers): any single-key wallet.
    Any,
    /// A browser session (R-11): only a wallet made from the web wallet's page whose recovery
    /// words have never been checked ([`Wallet::unchecked_since_create`]), read again under the
    /// same wallet lock as the use of the words. Any other wallet gets the refusal of a method off
    /// the browser's allowlist, before the password is tried.
    UncheckedOnly,
}

/// The refusal of a method a browser session may not call.
fn not_available(method: &str) -> RpcError {
    RpcError::new(
        METHOD_NOT_FOUND,
        format!("{method} is not available to the web wallet"),
    )
    .with_reason("not_available_here")
    .with_data("method", json!(method))
}

/// The loaded wallet, if `access` lets the caller handle its recovery secret, and it has one.
fn wallet_for(
    svc: &dyn Host,
    access: WordsAccess,
    method: &str,
) -> Result<Arc<Mutex<Wallet>>, RpcError> {
    let w = match access {
        WordsAccess::Any => required(svc)?,
        WordsAccess::UncheckedOnly => svc
            .wallet()
            .filter(|w| lock(w).unchecked_since_create())
            .ok_or_else(|| not_available(method))?,
    };
    if lock(&w).kind() != WalletKind::Hd {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "only a single-key wallet with recovery words has recovery sheets",
        )
        .with_reason("no_recovery_words"));
    }
    Ok(w)
}

/// The sheets in `list`: each a string of words.
fn sheets_of(list: &[Value]) -> Result<Vec<&str>, RpcError> {
    if list.len() > MAX_SHEETS_GIVEN {
        return Err(RpcError::params(format!(
            "at most {MAX_SHEETS_GIVEN} sheets"
        )));
    }
    list.iter()
        .map(|v| {
            v.as_str()
                .ok_or_else(|| RpcError::params("each sheet is a string of words"))
        })
        .collect()
}

/// The sheets at parameter `i` (`shares`).
fn sheets_param<'a>(p: &Params<'a>, i: usize) -> Result<Vec<&'a str>, RpcError> {
    let list = p
        .get(i, "shares")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RpcError::params("shares must be a list of sheets, each a string of words")
        })?;
    sheets_of(list)
}

/// The recovery words of parameter `i` (`name`): the 24 words as a string, or the sheets that
/// restore them, a list (named `shares` in place of `name`). `None` when neither is given.
pub(super) fn words_or_sheets(
    p: &Params<'_>,
    i: usize,
    name: &str,
) -> Result<Option<Mnemonic>, RpcError> {
    let named_shares = match p.0 {
        Value::Object(o) => o.get("shares").filter(|v| !v.is_null()),
        _ => None,
    };
    match (p.get(i, name), named_shares) {
        (Some(_), Some(_)) => Err(RpcError::params(format!("give {name} or shares, not both"))),
        (Some(Value::String(words)), None) => {
            Mnemonic::parse(words).map(Some).map_err(|e| wallet_err(&e))
        }
        (Some(Value::Array(list)), None) | (None, Some(Value::Array(list))) => {
            let sheets = sheets_of(list)?;
            split::mnemonic_from_sheets(&sheets)
                .map(Some)
                .map_err(|e| wallet_err(&e))
        }
        (None, None) => Ok(None),
        _ => Err(RpcError::params(format!(
            "{name} must be a string of words, or shares a list of sheets"
        ))),
    }
}

/// A threshold or count: `given`, else `default`; too large a number stays too large, so the
/// check that follows refuses it.
fn small(given: Option<u64>, default: u8) -> u8 {
    given.map_or(default, |v| u8::try_from(v).unwrap_or(u8::MAX))
}

/// `splitrecoverywords` (`password`, `threshold` = 2, `count` = 3): the loaded wallet's recovery
/// words as `count` sheets, any `threshold` of which restore it (`2 ≤ threshold ≤ count ≤ 16`):
/// `{threshold, count, words_per_sheet, has_passphrase, sheets}`. Every call makes a new set; sheets
/// of different sets do not combine. The password goes through the wallet's attempt count; the
/// parameters are checked before it is tried.
pub fn split_recovery_words(svc: &dyn Host, params: &Value, access: WordsAccess) -> R {
    const METHOD: &str = "splitrecoverywords";
    let p = Params(params);
    let w = wallet_for(svc, access, METHOD)?;
    let password = p.str(0, "password")?;
    let threshold = small(p.opt_u64(1, "threshold")?, DEFAULT_THRESHOLD);
    let count = small(p.opt_u64(2, "count")?, DEFAULT_COUNT);
    split::check_wallet_parameters(threshold, count).map_err(|e| wallet_err(&e))?;
    let revealed = svc.passwords().check(METHOD, || {
        let g = lock(&w);
        let revealed = g.reveal_mnemonic(password)?;
        // A check that passed in between ends a browser's rule: the words read are then dropped,
        // wiped, and the call refused.
        Ok((access == WordsAccess::Any || g.unchecked_since_create()).then_some(revealed))
    })?;
    let (m, passphrase) = revealed.ok_or_else(|| not_available(METHOD))?;
    let sheets = split::split_mnemonic(&m, threshold, count).map_err(|e| wallet_err(&e))?;
    let list: Vec<&str> = sheets.iter().map(|s| s.as_str()).collect();
    Ok(json!({
        "threshold": threshold,
        "count": count,
        "words_per_sheet": SHEET_WORDS,
        "has_passphrase": !passphrase.is_empty(),
        "sheets": list,
    }))
}

/// `checkrecoverysheets` (`password`, `shares`): whether the sheets restore this wallet's
/// recovery words, `{"correct": bool}`. Neither the words nor the sheets are returned. The sheets
/// are read before the password is tried, so a damaged sheet is named (its number, a word's
/// position) without using a try; every such refusal depends on the sheets given alone. A pass
/// counts as a backup check (docs/WALLET.md, "Wallet health"), which ends a browser's rule for
/// making sheets. Open to every caller, a browser session too, as `checkrecoverywords` is.
pub fn check_recovery_sheets(svc: &dyn Host, params: &Value) -> R {
    const METHOD: &str = "checkrecoverysheets";
    let p = Params(params);
    let w = wallet_for(svc, WordsAccess::Any, METHOD)?;
    let password = p.str(0, "password")?;
    let sheets = sheets_param(&p, 1)?;
    let given = split::mnemonic_from_sheets(&sheets).map_err(|e| wallet_err(&e))?;
    let (m, _) = svc
        .passwords()
        .check(METHOD, || lock(&w).reveal_mnemonic(password))?;
    let (own, restored) = (m.entropy(), given.entropy());
    let correct = own
        .iter()
        .zip(restored.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0;
    if correct {
        lock(&w)
            .record_backup_verified(ltr_wallet::wallet::now())
            .map_err(|e| wallet_err(&e))?;
    }
    Ok(json!({ "correct": correct }))
}
