//! Wallet RPC methods. Parameters may be positional (an array) or named (an object). Amounts
//! are decimal strings of coins (`"1.5"`), never JSON floats; results carry each amount twice,
//! as `"x"` (decimal string) and `"x_units"` (integer).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ltr_primitives::{ActiveVersions, Address, Amount, Network, OutPoint, Transaction, Txid};
use ltr_rpc::client::ClientError;
use ltr_rpc::error::{
    INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER, METHOD_NOT_FOUND, MISC_ERROR, RpcError,
};
use ltr_rpc::json::{put_amount, set, tx_json};
use ltr_wallet::{
    DEFAULT_WATCH_EXPORT, Destination, Invoice, InvoiceStatus, KEY_POOL_WARN, KeyChain, Mnemonic,
    OutputRole, Pslt, PsltReview, SavingsKind, TxStatus, Wallet, WalletError, WalletKind, WatchKey,
    parse_watch_keys, watch_bundle_json,
};
use serde_json::{Value, json};

use crate::node::DEFAULT_CONF_TARGET;
use crate::service::{Service, UnlockOrigin};

mod control;
mod savings;
mod tools;
mod work;

pub use tools::HEALTH_NOTE;
pub use work::WORK_NOTE;

/// Wallet error (`RPC_WALLET_ERROR`).
pub const WALLET_ERROR: i64 = -4;
/// Not enough funds (`RPC_WALLET_INSUFFICIENT_FUNDS`).
pub const WALLET_INSUFFICIENT_FUNDS: i64 = -6;
/// The wallet must be unlocked first (`RPC_WALLET_UNLOCK_NEEDED`).
pub const WALLET_UNLOCK_NEEDED: i64 = -13;
/// Wrong wallet password (`RPC_WALLET_PASSPHRASE_INCORRECT`).
pub const WALLET_PASSPHRASE_INCORRECT: i64 = -14;
/// Too many wrong passwords in a row: try again after the wait the message names (Lataris;
/// docs/WALLET.md, "Password attempts").
pub use crate::attempts::WALLET_TOO_MANY_ATTEMPTS;
/// No wallet is loaded (`RPC_WALLET_NOT_FOUND`).
pub const WALLET_NOT_FOUND: i64 = -18;
/// The payment's fee is above the wallet's fee cap (Lataris; docs/WALLET.md, "Fee cap").
pub const WALLET_FEE_CAP: i64 = -50;
/// A payment output is worth less than spending it later would cost, and that was not
/// confirmed (Lataris; docs/WALLET.md, "Dust warning").
pub const WALLET_UNECONOMIC_OUTPUT: i64 = -51;

/// Default and maximum unlock duration (seconds).
pub const DEFAULT_UNLOCK_SECS: u64 = 600;
const MAX_UNLOCK_SECS: u64 = 100_000_000;

/// Every method, for `help`.
pub const METHODS: &[&str] = &[
    "bumpfee",
    "changepassword",
    "combinepslt",
    "cpfp",
    "createbumppslt",
    "createcpfppslt",
    "createinvoice",
    "createmultisig",
    "createpslt",
    "createwallet",
    "createwatchonly",
    "decodepslt",
    "decodepsltframes",
    "decryptwalletdb",
    "encodepsltframes",
    "encryptwalletdb",
    "estimatefees",
    "exportlabels",
    "exportmultisigkeys",
    "exporttransactions",
    "exportwatchkeys",
    "finalizepslt",
    "freezecoins",
    "getbalances",
    "getinvoice",
    "getnewaddress",
    "getreceiveaddress",
    "getrecoverycard",
    "getsavingsinfo",
    "getsavingslock",
    "gettransaction",
    "gettransactionwork",
    "getwallethealth",
    "getwalletinfo",
    "getwebhookinfo",
    "getwebhooksecret",
    "help",
    "importlabels",
    "importmultisigkeys",
    "importwatchkeys",
    "listaddressbook",
    "listinvoices",
    "listlabels",
    "listreceiveaddresses",
    "listtransactions",
    "listunspent",
    "listwalletevents",
    "lock",
    "migrate",
    "rescan",
    "revealmnemonic",
    "send",
    "sendmany",
    "setlabel",
    "signmessage",
    "signpslt",
    "stop",
    "testrestore",
    "unfreezecoins",
    "unlock",
    "validateaddress",
    "verifymessage",
    "websignin",
];

/// A method's result.
pub type R = Result<Value, RpcError>;

/// The error a wallet failure becomes.
pub fn wallet_err(e: &WalletError) -> RpcError {
    let code = match e {
        WalletError::Locked | WalletError::DbLocked => WALLET_UNLOCK_NEEDED,
        WalletError::Decrypt => WALLET_PASSPHRASE_INCORRECT,
        WalletError::InsufficientFunds { .. } => WALLET_INSUFFICIENT_FUNDS,
        WalletError::FeeCap(_) => WALLET_FEE_CAP,
        WalletError::Mnemonic(_) | WalletError::Invalid(_) | WalletError::Pslt(_) => {
            INVALID_PARAMETER
        }
        WalletError::Node(_) | WalletError::Io(_) | WalletError::Db(_) => MISC_ERROR,
        _ => WALLET_ERROR,
    };
    RpcError::new(code, e.to_string())
}

fn node_err(e: ClientError) -> RpcError {
    match e {
        ClientError::Rpc { code, message } => RpcError::new(code, message),
        ClientError::Connection(m) => RpcError::new(MISC_ERROR, format!("node unreachable: {m}")),
    }
}

fn lock(w: &Mutex<Wallet>) -> MutexGuard<'_, Wallet> {
    w.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Positional or named parameters.
struct Params<'a>(&'a Value);

impl<'a> Params<'a> {
    fn get(&self, i: usize, name: &str) -> Option<&'a Value> {
        let v = match self.0 {
            Value::Array(a) => a.get(i),
            Value::Object(o) => o.get(name),
            _ => None,
        };
        v.filter(|v| !v.is_null())
    }

    fn str(&self, i: usize, name: &str) -> Result<&'a str, RpcError> {
        self.opt_str(i, name)?
            .ok_or_else(|| RpcError::params(format!("missing parameter: {name}")))
    }

    fn opt_str(&self, i: usize, name: &str) -> Result<Option<&'a str>, RpcError> {
        self.get(i, name)
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| RpcError::params(format!("{name} must be a string")))
            })
            .transpose()
    }

    fn opt_u64(&self, i: usize, name: &str) -> Result<Option<u64>, RpcError> {
        self.get(i, name)
            .map(|v| {
                v.as_u64().ok_or_else(|| {
                    RpcError::params(format!("{name} must be a non-negative integer"))
                })
            })
            .transpose()
    }

    fn opt_bool(&self, i: usize, name: &str) -> Result<Option<bool>, RpcError> {
        self.get(i, name)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| RpcError::params(format!("{name} must be true or false")))
            })
            .transpose()
    }

    fn amount(&self, i: usize, name: &str) -> Result<Amount, RpcError> {
        let v = self
            .get(i, name)
            .ok_or_else(|| RpcError::params(format!("missing parameter: {name}")))?;
        parse_amount(v, name)
    }
}

/// A decimal string of coins, or a whole number of coins.
fn parse_amount(v: &Value, name: &str) -> Result<Amount, RpcError> {
    let bad = |e: String| RpcError::new(INVALID_PARAMETER, format!("{name}: {e}"));
    match v {
        Value::String(s) => s.parse::<Amount>().map_err(|e| bad(e.to_string())),
        Value::Number(n) if n.is_u64() => n
            .to_string()
            .parse::<Amount>()
            .map_err(|e| bad(e.to_string())),
        _ => Err(bad("pass amounts as decimal strings, e.g. \"1.5\"".into())),
    }
}

fn amounts(pairs: &[(&str, Amount)]) -> Value {
    let mut v = json!({});
    for (k, a) in pairs {
        put_amount(&mut v, k, *a);
    }
    v
}

fn required(svc: &Service) -> Result<std::sync::Arc<Mutex<Wallet>>, RpcError> {
    svc.wallet().ok_or_else(|| {
        RpcError::new(
            WALLET_NOT_FOUND,
            "no wallet loaded: call createwallet (new or restore) or createwatchonly",
        )
    })
}

/// The savings address versions accepted here (ADR 0020): the loaded wallet's (active at its
/// next block); without a wallet, active only on a network that activates them at genesis.
fn active_versions(svc: &Service) -> ActiveVersions {
    svc.wallet().map_or_else(
        || {
            ActiveVersions::savings(
                ltr_consensus::params(svc.network()).slh_dsa_activation == Some(0),
            )
        },
        |w| lock(&w).active_versions(),
    )
}

fn address(svc: &Service, s: &str) -> Result<Address, RpcError> {
    Address::parse_for_active(s, svc.network(), active_versions(svc))
        .map_err(|e| RpcError::new(INVALID_ADDRESS_OR_KEY, format!("{s}: {e}")))
}

/// `getnewaddress`'s `kind`: `p2pqh` (the default) or a savings kind, `hybrid` (also `p2hyb`)
/// or `p2slh`.
fn new_address_kind(p: &Params<'_>) -> Result<Option<SavingsKind>, RpcError> {
    match p.opt_str(2, "kind")? {
        None | Some("p2pqh") => Ok(None),
        Some("hybrid" | "p2hyb") => Ok(Some(SavingsKind::Hybrid)),
        Some("p2slh") => Ok(Some(SavingsKind::P2slh)),
        Some(other) => Err(RpcError::new(
            INVALID_PARAMETER,
            format!("kind must be \"p2pqh\", \"hybrid\" or \"p2slh\", not {other:?}"),
        )),
    }
}

fn pslt_param(p: &Params<'_>, i: usize) -> Result<Pslt, RpcError> {
    Pslt::from_base64(p.str(i, "pslt")?).map_err(|e| wallet_err(&e))
}

/// `{address: amount, ...}`.
fn outputs(svc: &Service, v: Option<&Value>) -> Result<Vec<(Address, Amount)>, RpcError> {
    let obj = v
        .and_then(Value::as_object)
        .ok_or_else(|| RpcError::params("outputs must be an object {address: amount}"))?;
    obj.iter()
        .map(|(a, amt)| Ok((address(svc, a)?, parse_amount(amt, a)?)))
        .collect()
}

fn fee_rate(svc: &Service, given: Option<u64>) -> u64 {
    given
        .or_else(|| svc.node().fee_rate(DEFAULT_CONF_TARGET))
        .unwrap_or(1)
        .max(1)
}

fn status_json(status: TxStatus, tip: Option<u32>) -> Value {
    match status {
        TxStatus::Confirmed { height, pos } => json!({
            "status": "confirmed",
            "height": height,
            "position": pos,
            "confirmations": tip.map_or(0, |t| t.saturating_sub(height) + 1),
        }),
        TxStatus::Pending => json!({ "status": "pending", "confirmations": 0 }),
        TxStatus::Dropped => json!({ "status": "dropped", "confirmations": 0 }),
    }
}

/// `unlock` with a default and a longest timeout, by `origin`. The password is checked through
/// the wallet's [`crate::attempts::PasswordGuard`]; the service records who unlocked and until
/// when, and its timer locks the wallet at that instant.
fn unlock(svc: &Service, p: &Params<'_>, default: u64, max: u64, origin: UnlockOrigin) -> R {
    let w = required(svc)?;
    let password = p.str(0, "password")?;
    let secs = p.opt_u64(1, "timeout")?.unwrap_or(default);
    if secs == 0 || secs > max {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            format!("timeout must be 1..={max} seconds"),
        ));
    }
    svc.passwords().check("unlock", || {
        // Recorded under the wallet's lock, with the unlock: a failed try leaves an earlier
        // unlock, its origin and its deadline as they were (review finding L1: the wallet keeps
        // no seed from a failed try, [`Wallet::unlock`]).
        let mut g = lock(&w);
        let result = g.unlock(password, Some(Duration::from_secs(secs)));
        if result.is_err() && g.is_locked() {
            svc.note_lock();
        }
        result?;
        svc.note_unlock(origin, g.unlock_deadline());
        Ok(())
    })?;
    svc.wake();
    Ok(Value::Null)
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
        )),
        _ => Err(RpcError::new(
            WALLET_UNLOCK_NEEDED,
            "unlock the wallet in this browser first: it was unlocked from the command line, and a \
             browser signs only with an unlock of its own",
        )),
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
        "signpslt" | "signmessage" => refuse_keys_unlocked_elsewhere(svc, session)?,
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
        ));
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

/// A browser's `checkrecoverywords` (`password`, `words`: the words at the challenge's
/// `positions`, in order): `{"correct": bool}`. The words themselves are never returned.
pub fn check_recovery_words(svc: &Service, params: &Value, positions: &[usize]) -> R {
    let p = Params(params);
    let w = required(svc)?;
    let password = p.str(0, "password")?;
    let given: Vec<String> = p
        .get(1, "words")
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::params("words must be a list"))?
        .iter()
        .map(|v| v.as_str().unwrap_or("").trim().to_lowercase())
        .collect();
    if given.len() != positions.len() {
        return Err(RpcError::params(format!(
            "give {} words, one per position asked",
            positions.len()
        )));
    }
    let (m, _) = svc
        .passwords()
        .check("checkrecoverywords", || lock(&w).reveal_mnemonic(password))?;
    let mut g = lock(&w);
    let words: Vec<&str> = m.phrase().split(' ').collect();
    let correct = positions
        .iter()
        .zip(&given)
        .all(|(&i, g)| words.get(i).is_some_and(|w| w == g));
    if correct {
        // For the health check's backup reminder (docs/WALLET.md, "Wallet health").
        g.record_backup_verified(ltr_wallet::wallet::now())
            .map_err(|e| wallet_err(&e))?;
    }
    Ok(json!({ "correct": correct }))
}

/// The methods that work while the wallet database is encrypted and the wallet locked
/// ([WAL-13]): they read nothing from it, or open it with the password.
pub const OPEN_WHILE_DB_LOCKED: &[&str] = &[
    "changepassword",
    "createmultisig",
    "createwallet",
    "createwatchonly",
    "decryptwalletdb",
    "getwalletinfo",
    "help",
    "lock",
    "revealmnemonic",
    "stop",
    "unlock",
];

/// [`WalletError::DbLocked`] for every other method while the loaded wallet's database is
/// encrypted and the wallet locked: such a wallet has nothing in memory to answer from.
fn refuse_while_db_locked(svc: &Service, method: &str) -> Result<(), RpcError> {
    if OPEN_WHILE_DB_LOCKED.contains(&method) {
        return Ok(());
    }
    match svc.wallet() {
        Some(w) if lock(&w).is_db_sealed() => Err(wallet_err(&WalletError::DbLocked)),
        _ => Ok(()),
    }
}

/// Run `method`.
#[allow(clippy::too_many_lines)] // the dispatch table: one short arm per method
pub fn call(svc: &Service, method: &str, params: &Value) -> R {
    let p = Params(params);
    refuse_while_db_locked(svc, method)?;
    match method {
        "help" => Ok(json!(METHODS)),
        "stop" => {
            svc.shutdown.notify_one();
            Ok(json!("ltr-walletd stopping"))
        }
        "getwalletinfo" => Ok(wallet_info(svc)),
        "createwallet" => create_wallet(svc, &p),
        "createwatchonly" => create_watch_only(svc, &p),
        "createmultisig" => create_multisig(svc, &p),
        "exportmultisigkeys" => {
            let count = p
                .opt_u64(0, "count")?
                .unwrap_or(u64::from(DEFAULT_WATCH_EXPORT));
            let count = u32::try_from(count)
                .ok()
                .filter(|c| (1..=MAX_WATCH_EXPORT).contains(c))
                .ok_or_else(|| RpcError::params(format!("count must be 1..={MAX_WATCH_EXPORT}")))?;
            let start = u32::try_from(p.opt_u64(1, "start")?.unwrap_or(0))
                .map_err(|_| RpcError::params("start too large"))?;
            let w = required(svc)?;
            let mut g = lock(&w);
            let keys = g
                .export_multisig_keys(start, count)
                .map_err(|e| wallet_err(&e))?;
            Ok(watch_bundle_json(g.network(), &keys))
        }
        "importmultisigkeys" => {
            let bundles = cosigner_bundles(svc, &p, 0)?;
            let w = required(svc)?;
            let mut g = lock(&w);
            let added = g
                .import_multisig_keys(&bundles)
                .map_err(|e| wallet_err(&e))?;
            let [receive, change] = g.keys_left();
            drop(g);
            svc.wake();
            Ok(json!({ "added": added, "keys_left": { "receive": receive, "change": change } }))
        }
        "combinepslt" => {
            let list = p
                .get(0, "pslts")
                .and_then(Value::as_array)
                .filter(|l| !l.is_empty())
                .ok_or_else(|| RpcError::params("pslts must be a list of PSLTs"))?;
            let mut out: Option<Pslt> = None;
            for item in list {
                let f = Pslt::from_base64(item.as_str().unwrap_or_default())
                    .map_err(|e| wallet_err(&e))?;
                match &mut out {
                    None => out = Some(f),
                    Some(o) => o.combine(&f).map_err(|e| wallet_err(&e))?,
                }
            }
            let f = out.ok_or_else(|| RpcError::params("no PSLT"))?;
            Ok(json!({ "pslt": f.to_base64(), "complete": f.is_complete() }))
        }
        "unlock" => unlock(
            svc,
            &p,
            DEFAULT_UNLOCK_SECS,
            MAX_UNLOCK_SECS,
            UnlockOrigin::Cli,
        ),
        "lock" => {
            let w = required(svc)?;
            let mut g = lock(&w);
            g.lock();
            svc.note_lock();
            Ok(Value::Null)
        }
        "encryptwalletdb" => {
            let w = required(svc)?;
            let password = p.str(0, "password")?;
            svc.passwords()
                .check("encryptwalletdb", || lock(&w).encrypt_db(password))?;
            Ok(json!({ "encrypted_db": true }))
        }
        "decryptwalletdb" => {
            let w = required(svc)?;
            let password = p.str(0, "password")?;
            svc.passwords()
                .check("decryptwalletdb", || lock(&w).decrypt_db(password))?;
            svc.wake();
            Ok(json!({ "encrypted_db": false }))
        }
        "changepassword" => {
            let w = required(svc)?;
            let (old, new) = (p.str(0, "old")?, p.str(1, "new")?);
            // The new password's floor first: a short one is refused without trying the old.
            ltr_wallet::check_new_password(new).map_err(|e| wallet_err(&e))?;
            svc.passwords()
                .check("changepassword", || lock(&w).change_password(old, new))?;
            Ok(Value::Null)
        }
        "revealmnemonic" => {
            let w = required(svc)?;
            let password = p.str(0, "password")?;
            let (m, passphrase) = svc
                .passwords()
                .check("revealmnemonic", || lock(&w).reveal_mnemonic(password))?;
            Ok(json!({ "mnemonic": m.phrase(), "passphrase": passphrase.as_str() }))
        }
        "getnewaddress" => {
            let w = required(svc)?;
            let change = p.opt_bool(1, "change")?.unwrap_or(false);
            let chain = if change {
                KeyChain::Change
            } else {
                KeyChain::Receive
            };
            let savings = new_address_kind(&p)?;
            if savings.is_some() && change {
                return Err(RpcError::new(
                    INVALID_PARAMETER,
                    "savings change is chosen by the wallet when it spends savings: ask for a \
                     savings address without change",
                ));
            }
            wait_for_restore_scan(svc, &w);
            let mut g = lock(&w);
            let a = match savings {
                None => g.new_address(chain).map_err(|e| wallet_err(&e))?,
                // A new savings lock of that kind, only where savings are active (ADR 0020):
                // elsewhere the wallet refuses, saying why.
                Some(kind) => {
                    let key = g.savings_lock(kind, true).map_err(|e| wallet_err(&e))?;
                    Address::from_lock_active(&key.lock(), svc.network(), g.active_versions())
                        .ok_or_else(|| RpcError::internal("the savings lock has no address"))?
                }
            };
            if let Some(label) = p.opt_str(0, "label")?.filter(|l| !l.is_empty()) {
                g.set_label(&a.to_string(), label)
                    .map_err(|e| wallet_err(&e))?;
            }
            Ok(json!(a.to_string()))
        }
        "setlabel" => control::set_label(svc, &p),
        "exportlabels" => control::export_labels(svc),
        "importlabels" => control::import_labels(svc, &p),
        "freezecoins" => control::set_frozen(svc, &p, true),
        "unfreezecoins" => control::set_frozen(svc, &p, false),
        "getrecoverycard" => control::recovery_card(svc),
        "testrestore" => control::test_restore(svc, &p),
        "encodepsltframes" => control::encode_frames(&p),
        "signmessage" => tools::sign_message(svc, &p),
        "verifymessage" => tools::verify_message(svc, &p),
        "getwallethealth" => tools::wallet_health(svc),
        "exporttransactions" => tools::export_transactions(svc),
        "listwalletevents" => tools::list_events(svc, &p),
        "getsavingsinfo" => savings::info(svc),
        "getsavingslock" => savings::get_lock(svc, &p),
        "migrate" => savings::migrate(svc, &p),
        "decodepsltframes" => control::decode_frames(&p),
        "listlabels" => {
            let w = required(svc)?;
            let labels: BTreeMap<String, String> = lock(&w).labels().clone();
            Ok(json!(labels))
        }
        "getbalances" => savings::balances(svc),
        "getreceiveaddress" => {
            let w = required(svc)?;
            wait_for_restore_scan(svc, &w);
            let mut g = lock(&w);
            let a = g.receive_address().map_err(|e| wallet_err(&e))?;
            if let Some(label) = p.opt_str(0, "label")?.filter(|l| !l.is_empty()) {
                g.set_label(&a.to_string(), label)
                    .map_err(|e| wallet_err(&e))?;
            }
            Ok(json!(a.to_string()))
        }
        "listreceiveaddresses" => list_receive_addresses(svc),
        "createinvoice" => create_invoice(svc, &p),
        "getinvoice" => {
            let id = p
                .opt_u64(0, "id")?
                .ok_or_else(|| RpcError::params("missing parameter: id"))?;
            let w = required(svc)?;
            let (i, s) = lock(&w)
                .invoice_status(id, ltr_wallet::wallet::now())
                .ok_or_else(|| RpcError::new(INVALID_PARAMETER, format!("no invoice {id}")))?;
            Ok(invoice_json(&i, &s))
        }
        // Command line only: neither is in the web wallet's allowlist.
        "getwebhookinfo" => Ok(crate::webhook::info(svc)),
        "getwebhooksecret" => crate::webhook::secret(svc),
        "listinvoices" => {
            let w = required(svc)?;
            let all = lock(&w).invoice_statuses(ltr_wallet::wallet::now());
            let out: Vec<Value> = all.iter().rev().map(|(i, s)| invoice_json(i, s)).collect();
            Ok(Value::Array(out))
        }
        "listaddressbook" => list_address_book(svc),
        "validateaddress" => Ok(validate_address(svc, p.str(0, "address")?)),
        "estimatefees" => Ok(estimate_fees(svc)),
        "listunspent" => list_unspent(svc),
        "listtransactions" => list_transactions(svc, &p),
        "gettransaction" => get_transaction(svc, &p),
        "gettransactionwork" => work::get_transaction_work(svc, &txid_param(&p, 0)?),
        "send" => {
            let to = address(svc, p.str(0, "address")?)?;
            let amount = p.amount(1, "amount")?;
            let spend = control::Spend::parse(&p, 3)?;
            send(svc, &[(to, amount)], p.opt_u64(2, "fee_rate")?, &spend)
        }
        "sendmany" => {
            let outs = outputs(svc, p.get(0, "outputs"))?;
            let spend = control::Spend::parse(&p, 2)?;
            send(svc, &outs, p.opt_u64(1, "fee_rate")?, &spend)
        }
        "bumpfee" => bump_fee(svc, &p),
        "cpfp" => cpfp(svc, &p, true),
        "createcpfppslt" => cpfp(svc, &p, false),
        "createbumppslt" => create_bump_pslt(svc, &p),
        "createpslt" => {
            let outs = outputs(svc, p.get(0, "outputs"))?;
            let rate = fee_rate(svc, p.opt_u64(1, "fee_rate")?);
            let spend = control::Spend::parse(&p, 2)?;
            spend.check_dust(svc, &outs, rate)?;
            let w = required(svc)?;
            let f = lock(&w)
                .create_pslt_with(&outs, rate, &spend.options)
                .map_err(|e| wallet_err(&e))?;
            let mut v = json!({ "pslt": f.to_base64(), "fee_rate": rate });
            put_amount(&mut v, "fee", f.fee().unwrap_or(Amount::ZERO));
            Ok(v)
        }
        "signpslt" => {
            let mut f = pslt_param(&p, 0)?;
            let w = required(svc)?;
            let allow_high_fee = p.opt_bool(1, "allow_high_fee")?.unwrap_or(false);
            let signed = lock(&w)
                .sign_pslt_with(&mut f, allow_high_fee)
                .map_err(|e| wallet_err(&e))?;
            Ok(json!({ "pslt": f.to_base64(), "signed": signed, "complete": f.is_complete() }))
        }
        "finalizepslt" => finalize_pslt(svc, &p),
        "decodepslt" => {
            let f = pslt_param(&p, 0)?;
            let review = svc.wallet().map(|w| lock(&w).review_pslt(&f));
            Ok(pslt_json(&f, svc.network(), review.as_ref()))
        }
        "exportwatchkeys" => {
            let count = p
                .opt_u64(0, "count")?
                .unwrap_or(u64::from(DEFAULT_WATCH_EXPORT));
            let count = u32::try_from(count)
                .ok()
                .filter(|c| (1..=MAX_WATCH_EXPORT).contains(c))
                .ok_or_else(|| RpcError::params(format!("count must be 1..={MAX_WATCH_EXPORT}")))?;
            let start = p
                .opt_u64(1, "start")?
                .map(|s| u32::try_from(s).map_err(|_| RpcError::params("start too large")))
                .transpose()?;
            let w = required(svc)?;
            let mut g = lock(&w);
            let keys = match start {
                Some(start) => g.export_watch_keys_range(start, count),
                None => g.export_watch_keys_ahead(count),
            }
            .map_err(|e| wallet_err(&e))?;
            Ok(watch_bundle_json(g.network(), &keys))
        }
        "importwatchkeys" => {
            let keys = parse_watch_keys(p.get(0, "keys").unwrap_or(&Value::Null), svc.network())
                .map_err(|e| wallet_err(&e))?;
            let w = required(svc)?;
            let mut g = lock(&w);
            let added = g.import_watch_keys(&keys).map_err(|e| wallet_err(&e))?;
            let [receive, change] = g.keys_left();
            drop(g);
            svc.wake();
            Ok(json!({ "added": added, "keys_left": { "receive": receive, "change": change } }))
        }
        "rescan" => {
            // `gap`: look further for payments ([WAL-5]); refused past MAX_RESCAN_GAP.
            let gap = p
                .opt_u64(0, "gap")?
                .map(|g| {
                    u32::try_from(g).map_err(|_| {
                        RpcError::params(format!(
                            "gap must be at most {}",
                            ltr_wallet::MAX_RESCAN_GAP
                        ))
                    })
                })
                .transpose()?;
            let w = required(svc)?;
            let window = svc.rescan(&w, gap).map_err(|e| wallet_err(&e))?;
            let mut g = lock(&w);
            let [receive, change] = g.info().pool;
            Ok(json!({
                "rescanning_from": g.birth_height(),
                "gap_window": window,
                "keypool": { "receive": receive, "change": change },
            }))
        }
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        )),
    }
}

fn wallet_info(svc: &Service) -> Value {
    let status = svc.status();
    let Some(w) = svc.wallet() else {
        return json!({
            "loaded": false,
            "network": svc.network().name(),
            "node_height": status.node_height,
            "sync_error": status.error,
        });
    };
    let mut g = lock(&w);
    let info = g.info();
    let balances = g.balances();
    let keys_left = g.keys_left();
    let warnings = key_pool_warnings(info.kind, keys_left, info.pool[0].min(info.pool[1]));
    let mut v = json!({
        "loaded": true,
        "network": info.network.name(),
        "kind": match info.kind {
            WalletKind::Hd => "hd",
            WalletKind::WatchOnly => "watchonly",
            WalletKind::Multisig => "multisig",
        },
        "multisig": g.multisig().map(|s| json!({
            "threshold": s.threshold,
            "cosigners": s.n(),
            "own_slot": g.own_slot(),
            "setup_id": s.id(),
        })),
        "locked": info.locked,
        "unlocked_for": g.unlocked_for().map(|d| d.as_secs()),
        "synced_height": info.synced_height,
        "birth_height": info.birth_height,
        "keypool": { "receive": info.pool[0], "change": info.pool[1] },
        "next_index": { "receive": info.next_index[0], "change": info.next_index[1] },
        "txcount": info.tx_count,
        "gap_exceeded": info.gap_exceeded,
        "restore_scanning": g.restore_scanning(),
        "rescanning": g.rescanning(),
        "pre_restore_receive_end": g.pre_restore_receive_end(),
        "encrypted_db": info.encrypted_db,
        "db_locked": info.db_locked,
        "keys_left": { "receive": keys_left[0], "change": keys_left[1] },
        "gap_window": info.gap_window,
        "gap_window_set": info.gap_window_set,
        "gap_window_max": ltr_wallet::MAX_RESCAN_GAP,
        "warnings": warnings,
        "node_height": status.node_height,
        "sync_error": status.error,
    });
    set(
        &mut v,
        "balances",
        amounts(&[
            ("confirmed", balances.confirmed),
            ("unconfirmed", balances.unconfirmed),
            ("immature", balances.immature),
            ("total", balances.total()),
        ]),
    );
    v
}

/// The most keys per chain `exportwatchkeys` derives in one call.
pub const MAX_WATCH_EXPORT: u32 = 100_000;

/// Review finding R-15: a watch-only wallet cannot derive keys, so it warns while it still has
/// [`KEY_POOL_WARN`] unused keys on a chain.
fn key_pool_warnings(kind: WalletKind, keys_left: [u32; 2], start: u32) -> Vec<String> {
    let how = match kind {
        WalletKind::Hd => return Vec::new(),
        WalletKind::WatchOnly => format!(
            "export more from the signing wallet (ltr-wallet-cli export-watch --start {start}, or \
             exportwatchkeys with start {start}) and importwatchkeys them"
        ),
        WalletKind::Multisig => format!(
            "export more multisig keys from every cosigner (exportmultisigkeys with start \
             {start}, or ltr-wallet-cli export-watch --multisig --start {start}) and \
             importmultisigkeys them, in setup order"
        ),
    };
    [("receive", keys_left[0]), ("change", keys_left[1])]
        .into_iter()
        .filter(|(_, left)| *left < KEY_POOL_WARN)
        .map(|(chain, left)| format!("only {left} unused {chain} keys left: {how}"))
        .collect()
}

fn create_wallet(svc: &Service, p: &Params<'_>) -> R {
    if svc.wallet().is_some() {
        return Err(RpcError::new(WALLET_ERROR, "a wallet is already loaded"));
    }
    let password = p.str(0, "password")?;
    let passphrase = p.opt_str(2, "passphrase")?.unwrap_or("");
    let (mnemonic, restored) = match p.opt_str(1, "mnemonic")? {
        Some(words) => (Mnemonic::parse(words).map_err(|e| wallet_err(&e))?, true),
        None => (Mnemonic::generate().map_err(|e| wallet_err(&e))?, false),
    };
    // A restore scans from genesis; a new wallet can have received nothing before now.
    let birth = match (restored, p.opt_u64(3, "birth_height")?) {
        (_, Some(h)) => u32::try_from(h).map_err(|_| RpcError::params("birth_height too large"))?,
        (true, None) => 0,
        (false, None) => ltr_wallet::ChainSource::tip_height(svc.node()).unwrap_or(0),
    };
    // A restored wallet hands out no address until its scan is done, then none from before the
    // restore ([WAL-8]): invoices are not in the words.
    let create = if restored {
        Wallet::create_restored
    } else {
        Wallet::create
    };
    let mut w = create(
        svc.dir(),
        svc.network(),
        password,
        &mnemonic,
        passphrase,
        birth,
        create_options(svc, p, 4)?,
    )
    .map_err(|e| wallet_err(&e))?;
    // The service keeps no keys in memory that nobody asked for: unlock to spend.
    w.lock();
    svc.install(w);
    tracing::info!(restored, birth, "wallet created (locked)");
    let mut v = json!({ "restored": restored, "birth_height": birth });
    if !restored {
        set(&mut v, "mnemonic", json!(mnemonic.phrase()));
    }
    Ok(v)
}

/// The service's wallet options, with `encrypt_db` (parameter `i`, default false) for a new
/// wallet ([WAL-13]).
fn create_options(
    svc: &Service,
    p: &Params<'_>,
    i: usize,
) -> Result<ltr_wallet::WalletOptions, RpcError> {
    Ok(ltr_wallet::WalletOptions {
        encrypt_db: p.opt_bool(i, "encrypt_db")?.unwrap_or(false),
        ..svc.options()
    })
}

/// The list of cosigner bundles at parameter `i` ([WAL-7]).
fn cosigner_bundles(
    svc: &Service,
    p: &Params<'_>,
    i: usize,
) -> Result<Vec<Vec<WatchKey>>, RpcError> {
    p.get(i, "cosigners")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RpcError::params(
                "cosigners must be a list of each cosigner's exportmultisigkeys bundle",
            )
        })?
        .iter()
        .map(|b| parse_watch_keys(b, svc.network()).map_err(|e| wallet_err(&e)))
        .collect()
}

/// `createmultisig`: a multisig wallet ([WAL-7]). With `mnemonic` (and `password`) it is that
/// cosigner's wallet and signs its share; without, it watches and builds.
fn create_multisig(svc: &Service, p: &Params<'_>) -> R {
    if svc.wallet().is_some() {
        return Err(RpcError::new(WALLET_ERROR, "a wallet is already loaded"));
    }
    let threshold = p
        .opt_u64(0, "threshold")?
        .ok_or_else(|| RpcError::params("threshold is required"))?;
    let threshold = u8::try_from(threshold).map_err(|_| RpcError::params("threshold too large"))?;
    let bundles = cosigner_bundles(svc, p, 1)?;
    let mnemonic = p
        .opt_str(3, "mnemonic")?
        .map(|w| Mnemonic::parse(w).map_err(|e| wallet_err(&e)))
        .transpose()?;
    let password = p.opt_str(2, "password")?;
    let passphrase = p.opt_str(4, "passphrase")?.unwrap_or("");
    let signer = match (&mnemonic, password) {
        (Some(m), Some(pw)) => Some((pw, m, passphrase)),
        (Some(_), None) => return Err(RpcError::params("a cosigner's wallet needs a password")),
        (None, _) => None,
    };
    let birth = u32::try_from(p.opt_u64(5, "birth_height")?.unwrap_or(0))
        .map_err(|_| RpcError::params("birth_height too large"))?;
    let mut w = Wallet::create_multisig(
        svc.dir(),
        svc.network(),
        threshold,
        &bundles,
        signer,
        birth,
        create_options(svc, p, 6)?,
    )
    .map_err(|e| wallet_err(&e))?;
    w.lock();
    let own_slot = w.own_slot();
    svc.install(w);
    Ok(json!({
        "threshold": threshold,
        "cosigners": bundles.len(),
        "own_slot": own_slot,
        "birth_height": birth,
    }))
}

fn create_watch_only(svc: &Service, p: &Params<'_>) -> R {
    if svc.wallet().is_some() {
        return Err(RpcError::new(WALLET_ERROR, "a wallet is already loaded"));
    }
    let keys = parse_watch_keys(p.get(0, "keys").unwrap_or(&Value::Null), svc.network())
        .map_err(|e| wallet_err(&e))?;
    let birth = u32::try_from(p.opt_u64(1, "birth_height")?.unwrap_or(0))
        .map_err(|_| RpcError::params("birth_height too large"))?;
    let w = Wallet::create_watch_only(svc.dir(), svc.network(), &keys, birth)
        .map_err(|e| wallet_err(&e))?;
    svc.install(w);
    Ok(json!({ "keys": keys.len(), "birth_height": birth }))
}

/// Confirmation targets of the fee choices `estimatefees` offers.
pub const FEE_TARGETS: [(&str, u32); 3] =
    [("fast", 1), ("normal", DEFAULT_CONF_TARGET), ("slow", 144)];

/// The node's fee-rate estimates for fast, normal and slow confirmation (units/vB, at least 1,
/// and never lower for a faster choice).
fn estimate_fees(svc: &Service) -> Value {
    let got: Vec<Option<u64>> = FEE_TARGETS
        .iter()
        .map(|(_, t)| svc.node().fee_rate(*t))
        .collect();
    let mut floor = 1;
    let mut rates = [0u64; 3];
    for (i, r) in got.iter().enumerate().rev() {
        floor = r.unwrap_or(floor).max(floor);
        if let Some(slot) = rates.get_mut(i) {
            *slot = floor;
        }
    }
    let mut v = json!({ "estimated": got.iter().any(Option::is_some) });
    for ((name, target), rate) in FEE_TARGETS.iter().zip(rates) {
        set(&mut v, *name, json!({ "fee_rate": rate, "blocks": target }));
    }
    control::spend_cost_json(svc, &mut v);
    v
}

const fn chain_name(chain: KeyChain) -> &'static str {
    match chain {
        KeyChain::Receive => "receive",
        KeyChain::Change => "change",
    }
}

/// `validateaddress`: whether `s` is an address for this network, its `kind` and whether it is
/// a savings address (accepted only where savings are active, ADR 0020), and, with a wallet,
/// whether and where it is one of the wallet's own.
fn validate_address(svc: &Service, s: &str) -> Value {
    match Address::parse_for_active(s.trim(), svc.network(), active_versions(svc)) {
        Ok(a) => {
            let mut v = json!({
                "valid": true,
                "address": a.to_string(),
                "kind": a.kind().name(),
                "savings": a.kind().is_savings(),
            });
            if let Some(w) = svc.wallet() {
                let g = lock(&w);
                set(&mut v, "mine", json!(g.is_mine_address(&a)));
                if let Some(path) = g.savings_path_of(&a.lock()) {
                    set(&mut v, "chain", json!(chain_name(path.chain)));
                    set(&mut v, "index", json!(path.index));
                    set(&mut v, "path", json!(path.to_string()));
                }
                // Where it is among the wallet's addresses, to compare with an offline
                // `ltr-wallet-cli check-address` ([WAL-7], docs/CUSTODY.md step 5).
                if let Some(path) = g.address_path(&a) {
                    set(&mut v, "chain", json!(chain_name(path.chain)));
                    set(&mut v, "index", json!(path.index));
                    set(&mut v, "path", json!(path.to_string()));
                }
                if let Some(l) = g.labels().get(&a.to_string()) {
                    set(&mut v, "label", json!(l));
                }
            }
            v
        }
        Err(e) => json!({ "valid": false, "error": e.to_string() }),
    }
}

/// `createinvoice` ([WAL-8]): `amount`, `label`?, `message`?, `expires_in`? (seconds).
fn create_invoice(svc: &Service, p: &Params<'_>) -> R {
    let amount = p.amount(0, "amount")?;
    let label = p.opt_str(1, "label")?;
    let message = p.opt_str(2, "message")?;
    let expires_in = p.opt_u64(3, "expires_in")?;
    let wallet = required(svc)?;
    wait_for_restore_scan(svc, &wallet);
    let mut guard = lock(&wallet);
    let now = ltr_wallet::wallet::now();
    let made = guard
        .create_invoice(amount, label, message, expires_in, now)
        .map_err(|e| wallet_err(&e))?;
    let (invoice, status) = guard
        .invoice_status(made.id, now)
        .ok_or_else(|| RpcError::internal("the new invoice is missing"))?;
    drop(guard);
    tracing::info!(id = invoice.id, "invoice created");
    Ok(invoice_json(&invoice, &status))
}

/// An invoice and its status, as the wallet sees it now. `confirmations` follows the
/// confirmation meter: never "final". `late`: every payment was first seen after the expiry;
/// `unconfirmed`: the part of `received` not in a block yet.
pub fn invoice_json(i: &Invoice, s: &InvoiceStatus) -> Value {
    let mut v = json!({
        "id": i.id,
        "address": i.address.to_string(),
        "uri": i.uri().to_string(),
        "label": i.label,
        "message": i.message,
        "created": i.created,
        "expires": i.expires,
        "status": s.state.as_str(),
        "late": s.late,
        "confirmations": s.confirmations,
        "txids": s.txids.iter().map(ToString::to_string).collect::<Vec<_>>(),
    });
    put_amount(&mut v, "amount", i.amount);
    put_amount(&mut v, "received", s.received);
    put_amount(&mut v, "unconfirmed", s.unconfirmed);
    v
}

fn list_receive_addresses(svc: &Service) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let labels = g.labels();
    let out: Vec<Value> = g
        .receive_addresses()
        .iter()
        .rev()
        .map(|r| {
            let a = r.address.to_string();
            let mut v = json!({ "index": r.index, "tx_count": r.tx_count });
            if let Some(l) = labels.get(&a) {
                set(&mut v, "label", json!(l));
            }
            if g.is_pre_restore_receive_index(r.index) {
                set(&mut v, "pre_restore", json!(true));
            }
            set(&mut v, "address", json!(a));
            put_amount(&mut v, "received", r.received);
            v
        })
        .collect();
    Ok(Value::Array(out))
}

/// Labelled addresses: other people's (the address book) and the wallet's own.
fn list_address_book(svc: &Service) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let mut out: Vec<(String, Value)> = g
        .labels()
        .iter()
        .map(|(a, l)| {
            let mine = Address::parse_for_active(a, svc.network(), g.active_versions())
                .is_ok_and(|x| g.is_mine_address(&x));
            (
                l.to_lowercase(),
                json!({ "address": a, "label": l, "mine": mine }),
            )
        })
        .collect();
    out.sort_by(|x, y| x.0.cmp(&y.0));
    Ok(Value::Array(out.into_iter().map(|(_, v)| v).collect()))
}

fn list_unspent(svc: &Service) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let tip = g.synced_height();
    let net = svc.network();
    let savings_active = g.savings_active();
    let active = ActiveVersions::savings(savings_active);
    let out: Vec<Value> = g
        .utxos()
        .iter()
        .map(|u| {
            let mut v = json!({
                "txid": u.outpoint.txid.to_string(),
                "vout": u.outpoint.vout,
                "outpoint": ltr_wallet::labels::outpoint_string(&u.outpoint),
                "address": Address::from_lock_active(&u.output.lock, net, active).map(|a| a.to_string()),
                "label": g.coin_label(u),
                "height": u.height,
                "confirmations": u.height.map_or(0, |h| tip.map_or(0, |t| t.saturating_sub(h) + 1)),
                "coinbase": u.coinbase,
                "spendable": u.spendable,
                "frozen": u.frozen,
                "path": u.path.map(|p| p.to_string()),
                "kind": lock_kind(&u.output.lock, savings_active),
            });
            if let Some(sp) = u.savings {
                set(&mut v, "path", json!(sp.to_string()));
                set(
                    &mut v,
                    "lock",
                    json!(hex::encode(ltr_primitives::encode::Encode::encode(
                        &u.output.lock
                    ))),
                );
            }
            put_amount(&mut v, "amount", u.output.value);
            v
        })
        .collect();
    Ok(Value::Array(out))
}

fn list_transactions(svc: &Service, p: &Params<'_>) -> R {
    let count = usize::try_from(p.opt_u64(0, "count")?.unwrap_or(100)).unwrap_or(usize::MAX);
    let skip = usize::try_from(p.opt_u64(1, "skip")?.unwrap_or(0)).unwrap_or(usize::MAX);
    let w = required(svc)?;
    let g = lock(&w);
    let tip = g.synced_height();
    let out: Vec<Value> = g
        .history()
        .iter()
        .skip(skip)
        .take(count)
        .map(|s| {
            let mut v = status_json(s.status, tip);
            set(&mut v, "txid", json!(s.txid.to_string()));
            set(&mut v, "time", json!(s.time));
            set(&mut v, "coinbase", json!(s.coinbase));
            put_amount(&mut v, "received", s.received);
            put_amount(&mut v, "sent", s.sent);
            if let Some(fee) = s.fee {
                put_amount(&mut v, "fee", fee);
            }
            if g.transaction(&s.txid)
                .is_some_and(|r| g.pays_pre_restore_address(&r.tx))
            {
                set(&mut v, "pre_restore_address", json!(true));
            }
            v
        })
        .collect();
    Ok(Value::Array(out))
}

/// How long an address request waits for a restored wallet's scan to end once the wallet is at
/// the node's tip, before it is refused.
const RESTORE_SCAN_WAIT: Duration = Duration::from_secs(1);

/// A restored wallet hands out addresses once its scan is done ([WAL-8]), and a wallet that is
/// rescanning once the rescan is done ([WAL-5]). When the wallet is at the node's tip as last
/// read, only the end of that sync may be left (its mempool check), so wait for the scan to end,
/// at most [`RESTORE_SCAN_WAIT`], so that a caller who saw the wallet at the tip is not refused;
/// otherwise do not wait. Never waits for the sync itself: a sync
/// that goes on (the node's tip grew meanwhile, or the node is still catching up) can take
/// minutes, and the caller is refused (-8) and can ask again.
fn wait_for_restore_scan(svc: &Service, w: &Mutex<Wallet>) {
    let deadline = std::time::Instant::now() + RESTORE_SCAN_WAIT;
    loop {
        let (scanning, synced) = {
            let g = lock(w);
            (g.restore_scanning() || g.rescanning(), g.synced_height())
        };
        let at_tip = synced.is_some() && synced >= svc.status().node_height;
        if !scanning || !at_tip || std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn get_transaction(svc: &Service, p: &Params<'_>) -> R {
    let txid = txid_param(p, 0)?;
    let w = required(svc)?;
    // The work on top of it, from the node, before the wallet lock is taken: `null` when the
    // node cannot answer (the rest of the answer is the wallet's own).
    let work = match work::transaction_work(svc, &w, &txid) {
        Ok(v) => v,
        Err(e) if e.code == INVALID_ADDRESS_OR_KEY => return Err(e),
        Err(_) => Value::Null,
    };
    let g = lock(&w);
    let rec = g
        .transaction(&txid)
        .ok_or_else(|| RpcError::new(INVALID_ADDRESS_OR_KEY, "not a wallet transaction"))?;
    let mut v = status_json(rec.status, g.synced_height());
    set(&mut v, "txid", json!(txid.to_string()));
    set(&mut v, "time", json!(rec.time));
    set(
        &mut v,
        "hex",
        json!(hex::encode(ltr_primitives::encode::Encode::encode(&rec.tx))),
    );
    set(&mut v, "decoded", tx_json(&rec.tx, svc.network()));
    if let Some(s) = g.history().into_iter().find(|s| s.txid == txid) {
        put_amount(&mut v, "received", s.received);
        put_amount(&mut v, "sent", s.sent);
        if let Some(fee) = s.fee {
            put_amount(&mut v, "fee", fee);
        }
    }
    if g.pays_pre_restore_address(&rec.tx) {
        set(&mut v, "pre_restore_address", json!(true));
    }
    set(&mut v, "work", work);
    Ok(v)
}

/// Broadcast `tx` and record it in the wallet.
fn broadcast(svc: &Service, w: &Mutex<Wallet>, tx: &Transaction) -> Result<Txid, RpcError> {
    let txid = svc.node().broadcast(tx).map_err(node_err)?;
    let mut g = lock(w);
    if g.is_relevant(tx) {
        g.record_sent(tx).map_err(|e| wallet_err(&e))?;
    }
    drop(g);
    svc.wake();
    Ok(txid)
}

fn send(svc: &Service, outs: &[(Address, Amount)], rate: Option<u64>, spend: &control::Spend) -> R {
    let rate = fee_rate(svc, rate);
    spend.check_dust(svc, outs, rate)?;
    let w = required(svc)?;
    let _one_at_a_time = svc.send_lock.lock().unwrap_or_else(PoisonError::into_inner);
    let tx = {
        let mut g = lock(&w);
        if g.kind() != WalletKind::Hd {
            return Err(RpcError::new(
                WALLET_ERROR,
                "this wallet cannot sign alone: use createpslt, sign on each signer (combinepslt \
                 the halves of a multisig payment), then finalizepslt",
            ));
        }
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        let mut f = g
            .create_pslt_with(outs, rate, &spend.options)
            .map_err(|e| wallet_err(&e))?;
        // A confirmed uneconomic payment always pays a fee larger than itself (the fee of its
        // input alone is more than it is worth), which the signer refuses unless told ([WAL-4]).
        g.sign_pslt_with(
            &mut f,
            spend.allow_uneconomic || spend.options.limits.is_none(),
        )
        .map_err(|e| wallet_err(&e))?;
        f.finalize().map_err(|e| wallet_err(&e))?
    };
    let txid = broadcast(svc, &w, &tx)?;
    let fee = lock(&w)
        .history()
        .into_iter()
        .find(|s| s.txid == txid)
        .and_then(|s| s.fee)
        .unwrap_or(Amount::ZERO);
    let mut v = json!({ "txid": txid.to_string(), "vsize": tx.vsize(), "fee_rate": rate });
    put_amount(&mut v, "fee", fee);
    Ok(v)
}

fn txid_param(p: &Params<'_>, i: usize) -> Result<Txid, RpcError> {
    p.str(i, "txid")?
        .parse()
        .map_err(|_| RpcError::params("txid must be 64 hex characters"))
}

/// The rate that speeds up a payment paying `current` units/vB: `estimate`, and at least a quarter
/// above `current` (and at least 1 above). Checked: `current` may come from the node, which can
/// report any fee (review finding L3), and an overflow must be an error, not an abort.
fn raised_rate(estimate: u64, current: u64) -> Result<u64, RpcError> {
    let quarter = current.checked_add(current.div_ceil(4));
    let one = current.checked_add(1);
    match (quarter, one) {
        (Some(q), Some(o)) => Ok(estimate.max(q).max(o)),
        _ => Err(RpcError::new(
            INVALID_PARAMETER,
            format!(
                "the transaction's current fee rate ({current} units/vB, as reported) is too \
                 large to raise: the node may be wrong about it; give fee_rate yourself"
            ),
        )),
    }
}

/// The fee rate a bump uses when none is given: the node's estimate, and at least a quarter above
/// the payment's current rate.
fn bump_rate(
    svc: &Service,
    w: &Mutex<Wallet>,
    txid: &Txid,
    given: Option<u64>,
) -> Result<u64, RpcError> {
    if let Some(r) = given {
        return Ok(r);
    }
    let current = lock(w).fee_rate_of(txid).ok_or_else(|| {
        RpcError::new(INVALID_PARAMETER, "no such pending payment of this wallet")
    })?;
    raised_rate(fee_rate(svc, None), current)
}

/// `createbumppslt`: an unsigned replacement for a pending payment, at a higher fee rate, under
/// the fee cap (`allow_high_fee`, `max_fee_rate`, `max_fee` after `fee_rate`).
fn create_bump_pslt(svc: &Service, p: &Params<'_>) -> R {
    let txid = txid_param(p, 0)?;
    let limits = control::fee_limits(p, 2)?;
    let w = required(svc)?;
    let rate = bump_rate(svc, &w, &txid, p.opt_u64(1, "fee_rate")?)?;
    let f = lock(&w)
        .create_bump_pslt_with(&txid, rate, limits)
        .map_err(|e| wallet_err(&e))?;
    let mut v = json!({ "pslt": f.to_base64(), "fee_rate": rate, "replaces": txid.to_string() });
    put_amount(&mut v, "fee", f.fee().unwrap_or(Amount::ZERO));
    Ok(v)
}

/// `bumpfee`: replace a pending payment with one paying a higher fee rate, signed and sent, under
/// the fee cap as `createbumppslt`.
fn bump_fee(svc: &Service, p: &Params<'_>) -> R {
    let txid = txid_param(p, 0)?;
    let limits = control::fee_limits(p, 2)?;
    let w = required(svc)?;
    let rate = bump_rate(svc, &w, &txid, p.opt_u64(1, "fee_rate")?)?;
    let _one_at_a_time = svc.send_lock.lock().unwrap_or_else(PoisonError::into_inner);
    let (tx, fee) = {
        let mut g = lock(&w);
        if g.kind() != WalletKind::Hd {
            return Err(RpcError::new(
                WALLET_ERROR,
                "this wallet cannot sign alone: use createbumppslt, sign on each signer, then \
                 finalizepslt",
            ));
        }
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        let mut f = g
            .create_bump_pslt_with(&txid, rate, limits)
            .map_err(|e| wallet_err(&e))?;
        let fee = f.fee().unwrap_or(Amount::ZERO);
        // A lifted cap is an explicit override for this payment, as for `send`.
        g.sign_pslt_with(&mut f, limits.is_none())
            .map_err(|e| wallet_err(&e))?;
        (f.finalize().map_err(|e| wallet_err(&e))?, fee)
    };
    let new = broadcast(svc, &w, &tx)?;
    let mut v = json!({
        "txid": new.to_string(),
        "replaces": txid.to_string(),
        "vsize": tx.vsize(),
        "fee_rate": rate,
    });
    put_amount(&mut v, "fee", fee);
    Ok(v)
}

/// `cpfp` and `createcpfppslt`: a child spending this wallet's output of a pending transaction,
/// paying enough that parent and child together reach the fee rate (default: the node's
/// estimate, at least a quarter above the parent's rate). `send` signs and broadcasts it;
/// otherwise the PSLT is returned unsigned. The fee cap applies (`allow_high_fee`,
/// `max_fee_rate`, `max_fee` after `fee_rate`).
fn cpfp(svc: &Service, p: &Params<'_>, send: bool) -> R {
    let txid = txid_param(p, 0)?;
    let limits = control::fee_limits(p, 2)?;
    let (parent_fee, parent_vsize, has_parents) =
        svc.node().mempool_entry(&txid).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMETER,
                "the node does not hold that transaction in its mempool",
            )
        })?;
    // Without a rate: the node's estimate, and at least a quarter above the parent's own rate,
    // so the child always speeds it up.
    let rate = if let Some(r) = p.opt_u64(1, "fee_rate")? {
        r
    } else {
        // The node's figures: checked, a lying node gets an error, not an abort.
        let current = parent_fee.div_ceil(parent_vsize.max(1));
        raised_rate(fee_rate(svc, None), current)?
    };
    if has_parents {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "that transaction spends unconfirmed coins too; a child cannot pay for all of them",
        ));
    }
    let w = required(svc)?;
    let _one_at_a_time = svc.send_lock.lock().unwrap_or_else(PoisonError::into_inner);
    let mut f = lock(&w)
        .create_cpfp_pslt_with(&txid, parent_fee, parent_vsize, rate, limits)
        .map_err(|e| wallet_err(&e))?;
    let fee = f.fee().unwrap_or(Amount::ZERO);
    if !send {
        let mut v = json!({ "pslt": f.to_base64(), "fee_rate": rate, "parent": txid.to_string() });
        put_amount(&mut v, "fee", fee);
        return Ok(v);
    }
    let tx = {
        let mut g = lock(&w);
        if g.kind() != WalletKind::Hd {
            return Err(RpcError::new(
                WALLET_ERROR,
                "this wallet cannot sign alone: use createcpfppslt, sign on each signer, then \
                 finalizepslt",
            ));
        }
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        g.sign_pslt_with(&mut f, limits.is_none())
            .map_err(|e| wallet_err(&e))?;
        f.finalize().map_err(|e| wallet_err(&e))?
    };
    let child = broadcast(svc, &w, &tx)?;
    let mut v = json!({
        "txid": child.to_string(),
        "parent": txid.to_string(),
        "vsize": tx.vsize(),
        "fee_rate": rate,
    });
    put_amount(&mut v, "fee", fee);
    Ok(v)
}

fn finalize_pslt(svc: &Service, p: &Params<'_>) -> R {
    let f = pslt_param(p, 0)?;
    if f.genesis != ltr_wallet::genesis_hash(svc.network()) {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "this PSLT is for another network",
        ));
    }
    let tx = f.finalize().map_err(|e| wallet_err(&e))?;
    let hex = hex::encode(ltr_primitives::encode::Encode::encode(&tx));
    if !p.opt_bool(1, "broadcast")?.unwrap_or(true) {
        return Ok(json!({ "txid": tx.txid().to_string(), "hex": hex, "broadcast": false }));
    }
    let txid = match svc.wallet() {
        Some(w) => broadcast(svc, &w, &tx)?,
        None => svc.node().broadcast(&tx).map_err(node_err)?,
    };
    Ok(json!({ "txid": txid.to_string(), "hex": hex, "broadcast": true }))
}

/// The name of a lock's kind: `p2pqh`, `p2pqms`, `p2slh`, `hybrid`, `data`, `reserved` or
/// `malformed`. Versions 0x03 and 0x04 are named only when `savings_active` (they are active
/// where the output is spent, [LOCK-6], [LOCK-7]); elsewhere they are `reserved`, which is
/// anyone-can-spend by consensus ([LOCK-5]), and must never read as a savings lock.
pub fn lock_kind(lock: &ltr_primitives::OutputLock, savings_active: bool) -> &'static str {
    use ltr_primitives::LockKind;
    match lock.kind() {
        LockKind::P2pqh(_) => "p2pqh",
        LockKind::P2pqms(_) => "p2pqms",
        LockKind::DataCarrier(_) => "data",
        LockKind::Reserved => SavingsKind::from_version(lock.version)
            .filter(|_| savings_active && lock.program.len() == 32)
            .map_or("reserved", SavingsKind::name),
        LockKind::Malformed => "malformed",
    }
}

/// What an PSLT spends and pays, for review before signing. With a `review` from the signing
/// wallet, each output also says whether it really pays this wallet (`mine`), and `warnings`
/// lists why the wallet would refuse to sign. Savings locks are named only where the PSLT's own
/// network, which must be `net`, makes them active from genesis ([`Pslt::savings_active`]).
pub fn pslt_json(f: &Pslt, net: Network, review: Option<&PsltReview>) -> Value {
    let network_matches = f.genesis == ltr_wallet::genesis_hash(net);
    let savings_active = network_matches && f.savings_active();
    let active = ActiveVersions::savings(savings_active);
    let inputs: Vec<Value> = f
        .tx
        .inputs
        .iter()
        .enumerate()
        .map(|(i, input)| {
            let OutPoint { txid, vout } = input.prevout;
            let spent = f.spent.get(i);
            let mut v = json!({
                "txid": txid.to_string(),
                "vout": vout,
                "address": spent.and_then(|o| Address::from_lock_active(&o.lock, net, active)).map(|a| a.to_string()),
                "path": f.key_hints.get(i).copied().flatten().map(|p| p.to_string())
                    .or_else(|| f.savings_paths.get(i).copied().flatten().map(|p| p.to_string())),
                "kind": spent.map(|o| lock_kind(&o.lock, savings_active)),
                "signed": f.is_signed(i),
            });
            if let Some(o) = spent {
                put_amount(&mut v, "amount", o.value);
            }
            if let Some(mine) = review.and_then(|r| r.own_inputs.get(i)) {
                set(&mut v, "mine", json!(mine));
            }
            v
        })
        .collect();
    let outputs: Vec<Value> = f
        .tx
        .outputs
        .iter()
        .zip(&f.roles)
        .enumerate()
        .map(|(i, (o, role))| {
            let address = Address::from_lock_active(&o.lock, net, active).map(|a| a.to_string());
            let mut v = json!({
                "address": address,
                "kind": lock_kind(&o.lock, savings_active),
                "role": match role { OutputRole::Payment => "payment", OutputRole::Change => "change" },
            });
            if address.is_none() || SavingsKind::from_version(o.lock.version).is_some() {
                // No address form ([ADDR-1]), or a savings lock (shown as a lock too, as
                // `listunspent` does): the lock itself, version and program.
                set(&mut v, "lock", json!(hex::encode(ltr_primitives::encode::Encode::encode(&o.lock))));
            }
            if let Some(d) = review.and_then(|r| r.destinations.get(i)) {
                let mine = match d {
                    Destination::External => Value::Null,
                    Destination::OwnChange => json!("change"),
                    Destination::OwnReceive => json!("receive"),
                };
                set(&mut v, "mine", mine);
            }
            put_amount(&mut v, "amount", o.value);
            v
        })
        .collect();
    let mut v = json!({
        "network_matches": network_matches,
        "txid": f.tx.txid().to_string(),
        "inputs": inputs,
        "outputs": outputs,
        "complete": f.is_complete(),
    });
    if let Some(fee) = f.fee() {
        put_amount(&mut v, "fee", fee);
    }
    if let Some(r) = review {
        // The wallet's own figures (review finding M4): what its coins pay others, and what
        // leaves it (that and the fee it pays); `verified` when its own outputs were derived
        // again from the recovery words (M5).
        put_amount(&mut v, "sent", r.sent_away);
        put_amount(&mut v, "leaves_wallet", r.leaves_wallet);
        set(&mut v, "verified", json!(r.verified));
        set(&mut v, "fee_rate", json!(r.fee_rate()));
        let warnings: Vec<String> = r.refusal(false).into_iter().collect();
        set(&mut v, "warnings", json!(warnings));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raised_rate_never_overflows_on_a_lying_node() {
        assert_eq!(raised_rate(1, 0).unwrap(), 1);
        assert_eq!(raised_rate(1, 8).unwrap(), 10);
        assert_eq!(raised_rate(50, 8).unwrap(), 50);
        assert_eq!(raised_rate(1, 3).unwrap(), 4);
        // A node reporting a fee near u64::MAX (with a vsize of 1): an error, not an abort.
        for current in [u64::MAX, u64::MAX - 1, u64::MAX / 5 * 4 + 1] {
            let e = raised_rate(1, current).unwrap_err();
            assert_eq!(e.code, INVALID_PARAMETER, "{current}");
            assert!(
                e.message.contains("give fee_rate yourself"),
                "{}",
                e.message
            );
        }
    }

    #[test]
    fn amounts_are_strings_or_whole_coins() {
        assert_eq!(
            parse_amount(&json!("1.5"), "a").map(Amount::units),
            Ok(150_000_000)
        );
        assert_eq!(
            parse_amount(&json!(2), "a").map(Amount::units),
            Ok(200_000_000)
        );
        assert!(
            parse_amount(&json!(1.5), "a").is_err(),
            "floats are refused"
        );
        assert!(parse_amount(&json!("-1"), "a").is_err());
        assert!(parse_amount(&json!("1.123456789"), "a").is_err());
    }

    #[test]
    fn params_by_position_or_name() {
        let pos = json!(["x", null, 3]);
        let named = json!({ "a": "x", "c": 3 });
        for v in [&pos, &named] {
            let p = Params(v);
            assert_eq!(p.str(0, "a").ok(), Some("x"));
            assert_eq!(p.opt_str(1, "b").ok(), Some(None));
            assert_eq!(p.opt_u64(2, "c").ok(), Some(Some(3)));
        }
        assert!(Params(&json!([1])).str(0, "a").is_err());
    }

    /// A PSLT for `net` spending one P2PQH output to a version-0x04 lock with a 32-byte program.
    fn pslt_paying_version_4(net: Network) -> Pslt {
        use ltr_primitives::{OutputLock, TxIn, TxOut, Witness};
        let p2pqh = OutputLock {
            version: ltr_primitives::lock::VERSION_P2PQH,
            program: vec![7; 32],
        };
        // Any txid will do for the spent output: that of an empty transaction.
        let prev = Transaction {
            version: 2,
            inputs: Vec::new(),
            outputs: Vec::new(),
            lock_time: 0,
        };
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: prev.txid(),
                    vout: 0,
                },
                sequence: 0,
                witness: Witness(Vec::new()),
            }],
            outputs: vec![TxOut {
                value: Amount::from_units(100_000),
                lock: OutputLock {
                    version: 4,
                    program: vec![9; 32],
                },
            }],
            lock_time: 0,
        };
        let spent = TxOut {
            value: Amount::from_units(200_000),
            lock: p2pqh,
        };
        Pslt::new(
            ltr_wallet::genesis_hash(net),
            tx,
            vec![spent],
            vec![None],
            vec![OutputRole::Payment],
        )
        .unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn savings_locks_are_named_only_where_they_are_active() {
        // covers: [LOCK-5] [WAL-12]
        // On main and devnet version 0x04 is reserved (anyone-can-spend): a review must not call
        // it a hybrid savings lock.
        for net in [Network::Main, Network::Devnet] {
            let v = pslt_json(&pslt_paying_version_4(net), net, None);
            assert_eq!(v["outputs"][0]["kind"], json!("reserved"), "{net:?}: {v}");
            assert_eq!(v["inputs"][0]["kind"], json!("p2pqh"));
        }
        let v = pslt_json(
            &pslt_paying_version_4(Network::Regtest),
            Network::Regtest,
            None,
        );
        assert_eq!(v["outputs"][0]["kind"], json!("hybrid"), "{v}");
        // A regtest PSLT shown by a service on main: not active there.
        let v = pslt_json(
            &pslt_paying_version_4(Network::Regtest),
            Network::Main,
            None,
        );
        assert_eq!(v["network_matches"], json!(false));
        assert_eq!(v["outputs"][0]["kind"], json!("reserved"), "{v}");
        let lock = ltr_primitives::OutputLock {
            version: 3,
            program: vec![9; 32],
        };
        assert_eq!(lock_kind(&lock, false), "reserved");
        assert_eq!(lock_kind(&lock, true), "p2slh");
    }

    #[test]
    fn help_lists_sorted_unique_methods() {
        let mut sorted = METHODS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, METHODS);
    }
}
