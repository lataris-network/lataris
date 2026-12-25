//! Wallet RPC methods. Parameters may be positional (an array) or named (an object). Amounts
//! are decimal strings of coins (`"1.5"`), never JSON floats; results carry each amount twice,
//! as `"x"` (decimal string) and `"x_units"` (integer).
//!
//! The bodies run over a [`Host`]: `ltr-walletd`'s service, or the browser wallet's worker. The
//! host's own methods (`stop`, the webhooks, browser sessions) are the host's.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ltr_consensus::WitnessRules;
use ltr_json::ClientError;
use ltr_json::error::{
    INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER, METHOD_NOT_FOUND, MISC_ERROR, RpcError,
};
use ltr_json::json::{put_amount, set, tx_json};
pub use ltr_json::{Params, parse_amount};
use ltr_primitives::{ActiveVersions, Address, Amount, Network, OutPoint, Transaction, Txid};
use ltr_wallet::Mnemonic;
use ltr_wallet::{
    DEFAULT_WATCH_EXPORT, Destination, Invoice, InvoiceStatus, KEY_POOL_WARN, KeyChain, OutputRole,
    Pslt, PsltReview, RESCANNING, RESTORE_SCANNING, SavingsKind, TxStatus, Wallet, WalletError,
    WalletKind, watch_bundle_json,
};
use serde_json::{Value, json};

use crate::host::{Host, UnlockOrigin};
use crate::node::DEFAULT_CONF_TARGET;

mod control;
mod everyday;
mod multisig;
mod savings;
mod sheets;
mod signer;
mod stamp;
mod tools;
mod vaults;
mod work;

#[cfg(feature = "native")]
pub use multisig::waiting_words;
pub use multisig::{MAX_MULTISIG_BATCH, SETUP_BACKUP_FORMAT, setup_json};
pub use sheets::{MAX_SHEETS_GIVEN, WordsAccess, check_recovery_sheets, split_recovery_words};
pub use signer::{DEFAULT_SIGNER_EXPORT, DEFAULT_WATCH_FRAME_BYTES, MAX_SIGNER_EXPORT};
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

/// The swap methods (docs/WALLET.md, "Swaps"): answered only where swaps run (the desktop and
/// Android apps' wallet service); the browser wallet refuses them.
pub const SWAP_METHODS: &[&str] = &[
    "addswapmaker",
    "cancelswap",
    "confirmswap",
    "getswap",
    "getswapinfo",
    "getswapquotes",
    "listswaps",
    "refundswap",
    "removeswapmaker",
    "restoreswaps",
    "startswap",
    "sweepswapdeposit",
    "withdrawswap",
];

/// Why a host without swaps refuses a swap method.
pub const SWAPS_ELSEWHERE: &str = "swaps run in the Lataris desktop and Android apps";

/// Every method, for `help`.
pub const METHODS: &[&str] = &[
    "addswapmaker",
    "bumpfee",
    "cancelpayment",
    "cancelswap",
    "changepassword",
    "checkrecoverysheets",
    "combinepslt",
    "confirmswap",
    "cpfp",
    "createbumppslt",
    "createcancelpslt",
    "createcpfppslt",
    "createinvoice",
    "createmultisig",
    "createmultisigkeys",
    "createpslt",
    "createsendallpslt",
    "createvault",
    "createwallet",
    "createwatchonly",
    "decodepslt",
    "decodepsltframes",
    "decodewatchframes",
    "decryptwalletdb",
    "discardmultisigkeys",
    "discardmultisigwallet",
    "encodepsltframes",
    "encodewatchframes",
    "encryptwalletdb",
    "estimatefees",
    "exportlabels",
    "exportmultisigkeys",
    "exportmultisigsetup",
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
    "getswap",
    "getswapinfo",
    "getswapquotes",
    "gettransaction",
    "gettransactionwork",
    "getvaultinfo",
    "getvaultrecoverykey",
    "getvaultsheet",
    "getwallethealth",
    "getwalletinfo",
    "getwebhookinfo",
    "getwebhooksecret",
    "help",
    "importlabels",
    "importmultisigkeys",
    "importvaultsheet",
    "importwatchkeys",
    "listaddressbook",
    "listinvoices",
    "listlabels",
    "listreceiveaddresses",
    "listrecipients",
    "listswaps",
    "listtransactions",
    "listunspent",
    "listwalletevents",
    "lock",
    "migrate",
    "recordsetupsaved",
    "refundswap",
    "removeswapmaker",
    "rescan",
    "restoreswaps",
    "revealmnemonic",
    "send",
    "sendall",
    "sendmany",
    "sendstamp",
    "setlabel",
    "signmessage",
    "signpslt",
    "spendvault",
    "splitrecoverywords",
    "startswap",
    "stop",
    "sweepswapdeposit",
    "testrestore",
    "unfreezecoins",
    "unlock",
    "validateaddress",
    "verifymessage",
    "websignin",
    "withdrawswap",
];

/// A method's result.
pub type R = Result<Value, RpcError>;

/// The error a wallet failure becomes.
pub fn wallet_err(e: &WalletError) -> RpcError {
    let (code, reason) = match e {
        WalletError::Locked => (WALLET_UNLOCK_NEEDED, Some("wallet_locked")),
        WalletError::DbLocked => (WALLET_UNLOCK_NEEDED, Some("wallet_db_locked")),
        WalletError::UnlockedElsewhere(_) => (WALLET_UNLOCK_NEEDED, Some("unlocked_elsewhere")),
        WalletError::Decrypt => (WALLET_PASSPHRASE_INCORRECT, Some("wrong_password")),
        WalletError::InsufficientFunds { .. } => {
            (WALLET_INSUFFICIENT_FUNDS, Some("insufficient_funds"))
        }
        WalletError::FeeCap(_) => (WALLET_FEE_CAP, Some("fee_too_high")),
        WalletError::Mnemonic(_) => (INVALID_PARAMETER, Some("invalid_words")),
        WalletError::Pslt(_) => (INVALID_PARAMETER, Some("invalid_pslt")),
        // The first scan of a restored, watch-only or multisig wallet, or a rescan, is not done.
        WalletError::Invalid(m) if m == RESCANNING || m == RESTORE_SCANNING => {
            (INVALID_PARAMETER, Some("wallet_not_synced"))
        }
        WalletError::Invalid(_) => (INVALID_PARAMETER, None),
        // Not a parameter at fault: what this wallet, or this wallet directory, is.
        WalletError::Reasoned {
            reason:
                reason @ ("wallet_unfinished"
                | "multisig_keys_exist"
                | "no_multisig_keys"
                | "invoice_shared_wallet"
                | "shared_keys_used_up"),
            ..
        } => (WALLET_ERROR, Some(*reason)),
        WalletError::Reasoned { reason, .. } => (INVALID_PARAMETER, Some(*reason)),
        WalletError::Node(_) => (MISC_ERROR, Some("node_unreachable")),
        WalletError::Io(_) | WalletError::Db(_) => (MISC_ERROR, Some("storage_error")),
        WalletError::WatchOnly => (WALLET_ERROR, Some("watch_only")),
        WalletError::AlreadyExists(_) => (WALLET_ERROR, Some("wallet_exists")),
        WalletError::KeyPoolEmpty => (WALLET_ERROR, Some("key_pool_empty")),
        WalletError::WrongNetwork { .. } => (WALLET_ERROR, Some("wallet_wrong_network")),
        WalletError::File(_) => (WALLET_ERROR, Some("bad_wallet_file")),
        WalletError::WeakKdf(_) => (WALLET_ERROR, Some("weak_wallet_file")),
        WalletError::Inconsistent(_) | WalletError::Tampered(_) => {
            (WALLET_ERROR, Some("wallet_inconsistent"))
        }
        WalletError::UnknownOutput(_) => (WALLET_ERROR, Some("unknown_coin")),
    };
    let mut err = RpcError::new(code, e.to_string());
    if let Some(r) = reason {
        err = err.with_reason(r);
    }
    match e {
        WalletError::InsufficientFunds { needed, available } => err
            .with_data("needed_units", json!(needed))
            .with_data("available_units", json!(available)),
        WalletError::Reasoned { args, .. } => {
            for (k, v) in args {
                err = err.with_data(k, json!(v));
            }
            err
        }
        _ => err,
    }
}

fn node_err(e: ClientError) -> RpcError {
    match e {
        ClientError::Rpc { code, message } => {
            let reason = match code {
                ltr_json::error::BUSY => Some("rate_limited"),
                ltr_json::error::VERIFY_ERROR | ltr_json::error::VERIFY_REJECTED => {
                    Some("tx_rejected")
                }
                ltr_json::error::VERIFY_ALREADY_IN_CHAIN => Some("tx_already_confirmed"),
                _ => None,
            };
            let err = RpcError::new(code, message);
            reason.map_or(err.clone(), |r| err.with_reason(r))
        }
        ClientError::Connection(m) => RpcError::new(MISC_ERROR, format!("node unreachable: {m}"))
            .with_reason("node_unreachable"),
    }
}

/// The wallet behind `w`, even if a thread panicked holding it.
pub fn lock(w: &Mutex<Wallet>) -> MutexGuard<'_, Wallet> {
    w.lock().unwrap_or_else(PoisonError::into_inner)
}

fn amounts(pairs: &[(&str, Amount)]) -> Value {
    let mut v = json!({});
    for (k, a) in pairs {
        put_amount(&mut v, k, *a);
    }
    v
}

/// The loaded wallet, or [`WALLET_NOT_FOUND`].
pub fn required(svc: &dyn Host) -> Result<std::sync::Arc<Mutex<Wallet>>, RpcError> {
    svc.wallet().ok_or_else(|| {
        RpcError::new(
            WALLET_NOT_FOUND,
            "no wallet loaded: call createwallet (new or restore) or createwatchonly",
        )
        .with_reason("no_wallet")
    })
}

/// The savings address versions accepted here (ADR 0020): the loaded wallet's (offered at its
/// next block); without a wallet, those offered at the node's next block. A node that cannot say
/// its height counts as one at genesis: it is asked only where a later height is set.
fn active_versions(svc: &dyn Host) -> ActiveVersions {
    if let Some(w) = svc.wallet() {
        return lock(&w).active_versions();
    }
    let p = svc.params();
    let next = if p.savings_offered_from().is_some_and(|start| start > 0) {
        svc.node().known_height().map_or(0, |h| h.saturating_add(1))
    } else {
        0
    };
    ActiveVersions::savings(p.savings_offered(next))
}

/// The witness rules a PSLT's locks are named by: the loaded wallet's ([`Wallet::naming_rules`]);
/// without a wallet, the next block's at the node's height, or, where no height is known, those at
/// genesis, so that an output nobody's key protects yet never reads as a savings lock. The node is
/// asked only where a rule has a later height, as in [`active_versions`].
fn pslt_rules(svc: &dyn Host) -> WitnessRules {
    if let Some(w) = svc.wallet() {
        return lock(&w).naming_rules();
    }
    let p = svc.params();
    let next = if p.scheduled_rules().next().is_some() {
        svc.node().known_height().map_or(0, |h| h.saturating_add(1))
    } else {
        0
    };
    p.witness_rules(next)
}

fn address(svc: &dyn Host, s: &str) -> Result<Address, RpcError> {
    Address::parse_for_active(s, svc.network(), active_versions(svc)).map_err(|e| {
        let err = RpcError::new(INVALID_ADDRESS_OR_KEY, format!("{s}: {e}"));
        match e {
            ltr_primitives::AddressError::WrongNetwork { expected, found } => err
                .with_reason("address_wrong_network")
                .with_data("expected", json!(expected.user_name()))
                .with_data("found", json!(found.user_name())),
            _ => err.with_reason("invalid_address"),
        }
    })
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
fn outputs(svc: &dyn Host, v: Option<&Value>) -> Result<Vec<(Address, Amount)>, RpcError> {
    let obj = v
        .and_then(Value::as_object)
        .ok_or_else(|| RpcError::params("outputs must be an object {address: amount}"))?;
    obj.iter()
        .map(|(a, amt)| Ok((address(svc, a)?, parse_amount(amt, a)?)))
        .collect()
}

fn fee_rate(svc: &dyn Host, given: Option<u64>) -> u64 {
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
            "confirmations": tip.map_or(0, |t| ltr_wallet::wallet::confirmations(t, height)),
        }),
        TxStatus::Pending => json!({ "status": "pending", "confirmations": 0 }),
        TxStatus::Dropped => json!({ "status": "dropped", "confirmations": 0 }),
    }
}

/// `unlock` with a default and a longest timeout, by `origin`. The password is checked through
/// the wallet's [`crate::attempts::PasswordGuard`]; the host records who unlocked and until
/// when, and locks the wallet at that instant.
pub fn unlock(svc: &dyn Host, p: &Params<'_>, default: u64, max: u64, origin: UnlockOrigin) -> R {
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
        let result = g.unlock_as(password, Some(Duration::from_secs(secs)), origin);
        if result.is_err() && g.is_locked() {
            svc.note_lock();
        }
        result?;
        svc.note_unlock(g.unlock_deadline());
        Ok(())
    })?;
    svc.wake();
    Ok(Value::Null)
}

/// A browser's `checkrecoverywords` (`password`, `words`: the words at the challenge's
/// `positions`, in order): `{"correct": bool}`. The words themselves are never returned. With no
/// wallet loaded, the words of this device's cosigner keys that wait for their shared wallet.
pub fn check_recovery_words(svc: &dyn Host, params: &Value, positions: &[usize]) -> R {
    let p = Params(params);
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
    let matches = |m: &Mnemonic| {
        let words: Vec<&str> = m.phrase().split(' ').collect();
        positions
            .iter()
            .zip(&given)
            .all(|(&i, g)| words.get(i).is_some_and(|w| w == g))
    };
    #[cfg(feature = "native")]
    if let Some((m, _)) = waiting_words(svc, "checkrecoverywords", password)? {
        let correct = matches(&m);
        if correct {
            ltr_wallet::cosigner::record_cosigner_words_checked(svc.dir())
                .map_err(|e| wallet_err(&e))?;
        }
        return Ok(json!({ "correct": correct }));
    }
    let w = required(svc)?;
    let (m, _) = svc
        .passwords()
        .check("checkrecoverywords", || lock(&w).reveal_mnemonic(password))?;
    let mut g = lock(&w);
    let correct = matches(&m);
    if correct {
        // For the health check's backup reminder (docs/WALLET.md, "Wallet health").
        g.record_backup_verified(ltr_wallet::wallet::now())
            .map_err(|e| wallet_err(&e))?;
    }
    Ok(json!({ "correct": correct }))
}

/// Refuse the keys to `own` when someone else made the current unlock (finding W-1): call it
/// with the wallet's lock held, the same guard as the use of the keys. `None`: any unlock will
/// do.
pub fn refuse_unlocked_elsewhere(
    g: &mut Wallet,
    own: Option<&UnlockOrigin>,
) -> Result<(), RpcError> {
    match own {
        Some(o) => g.refuse_unlocked_elsewhere(o).map_err(|e| wallet_err(&e)),
        None => Ok(()),
    }
}

/// The methods that work while the wallet database is encrypted and the wallet locked
/// ([WAL-13]): they read nothing from it, or open it with the password.
pub const OPEN_WHILE_DB_LOCKED: &[&str] = &[
    "changepassword",
    "createmultisig",
    "createmultisigkeys",
    "createwallet",
    "createwatchonly",
    "decodewatchframes",
    "decryptwalletdb",
    "getswapinfo",
    "getwalletinfo",
    "help",
    "lock",
    "revealmnemonic",
    "stop",
    "unlock",
];

/// [`WalletError::DbLocked`] for every other method while the loaded wallet's database is
/// encrypted and the wallet locked: such a wallet has nothing in memory to answer from.
pub fn refuse_while_db_locked(svc: &dyn Host, method: &str) -> Result<(), RpcError> {
    if OPEN_WHILE_DB_LOCKED.contains(&method) {
        return Ok(());
    }
    match svc.wallet() {
        Some(w) if lock(&w).is_db_sealed() => Err(wallet_err(&WalletError::DbLocked)),
        _ => Ok(()),
    }
}

/// A swap method: where this host runs swaps, its answer; elsewhere (the browser wallet) a
/// refusal that says where swaps run.
#[cfg(feature = "swap")]
fn swap_call(svc: &dyn Host, method: &str, params: &Value, own: Option<&UnlockOrigin>) -> R {
    match svc.swaps() {
        Some(rt) => crate::swap::methods::call_as(rt, method, params, own),
        None => {
            Err(RpcError::new(METHOD_NOT_FOUND, SWAPS_ELSEWHERE).with_reason("swaps_elsewhere"))
        }
    }
}

/// A swap method where swaps do not run (the browser wallet).
#[cfg(not(feature = "swap"))]
fn swap_call(svc: &dyn Host, method: &str, params: &Value, own: Option<&UnlockOrigin>) -> R {
    let _ = (svc, method, params, own);
    Err(RpcError::new(METHOD_NOT_FOUND, SWAPS_ELSEWHERE).with_reason("swaps_elsewhere"))
}

/// Run `method` (every one but the host's own: [`METHODS`] lists those too).
pub fn call(svc: &dyn Host, method: &str, params: &Value) -> R {
    call_as(svc, method, params, None)
}

/// [`call`] for a caller who may use the wallet's keys only with an unlock of its own, `own`
/// (a browser session, R-11; `None`: any unlock, as the command line). The methods that use the
/// keys (`signpslt`, `signmessage`, a `migrate` run, a rescan, and the swap methods that start,
/// call off or look for swaps) check who made the unlock under the same wallet lock as that use,
/// so no unlock made in between is used (finding W-1): another origin's unlock is refused (-13,
/// reason `unlocked_elsewhere`), and a locked wallet is left to the method, which says so.
#[allow(clippy::too_many_lines)] // the dispatch table: one short arm per method
pub fn call_as(svc: &dyn Host, method: &str, params: &Value, own: Option<&UnlockOrigin>) -> R {
    let p = Params(params);
    refuse_while_db_locked(svc, method)?;
    match method {
        "help" => Ok(json!(METHODS)),
        "getwalletinfo" => Ok(wallet_info(svc)),
        m if SWAP_METHODS.contains(&m) => swap_call(svc, m, params, own),
        #[cfg(feature = "native")]
        "createwallet" => create_wallet(svc, &p, false),
        #[cfg(feature = "native")]
        "createwatchonly" => create_watch_only(svc, &p),
        #[cfg(feature = "native")]
        "createmultisigkeys" => multisig::create_keys(svc, &p),
        #[cfg(feature = "native")]
        "discardmultisigkeys" => multisig::discard_keys(svc),
        #[cfg(feature = "native")]
        "discardmultisigwallet" => multisig::discard_wallet(svc, &p),
        #[cfg(feature = "native")]
        "createmultisig" => multisig::create(svc, &p, false),
        "exportmultisigkeys" => multisig::export_keys(svc, &p, own),
        "importmultisigkeys" => multisig::import_keys(svc, &p, own),
        "exportmultisigsetup" => multisig::export_setup(svc),
        "recordsetupsaved" => multisig::record_setup_saved(svc),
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
            let password = p.str(0, "password")?;
            // This device's cosigner keys that wait for their shared wallet have words too.
            #[cfg(feature = "native")]
            if let Some((m, passphrase)) = waiting_words(svc, "revealmnemonic", password)? {
                return Ok(json!({ "mnemonic": m.phrase(), "passphrase": passphrase.as_str() }));
            }
            let w = required(svc)?;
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
            svc.wait_for_restore_scan(&w);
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
        "splitrecoverywords" => split_recovery_words(svc, params, WordsAccess::Any),
        "checkrecoverysheets" => check_recovery_sheets(svc, params),
        "testrestore" => control::test_restore(svc, &p),
        "encodepsltframes" => control::encode_frames(&p),
        "signmessage" => tools::sign_message(svc, &p, own),
        "verifymessage" => tools::verify_message(svc, &p),
        "getwallethealth" => tools::wallet_health(svc),
        "exporttransactions" => tools::export_transactions(svc),
        "listwalletevents" => tools::list_events(svc, &p),
        "getsavingsinfo" => savings::info(svc),
        "getvaultinfo" => vaults::info(svc),
        "createvault" => vaults::create(svc, &p, own),
        "spendvault" => vaults::spend(svc, &p, own),
        "getvaultsheet" => vaults::sheet(svc, &p, own),
        "importvaultsheet" => vaults::import(svc, &p, own),
        "getvaultrecoverykey" => vaults::recovery_key(svc, &p, own),
        "getsavingslock" => savings::get_lock(svc, &p),
        "migrate" => savings::migrate(svc, &p, own),
        "decodepsltframes" => control::decode_frames(&p),
        "encodewatchframes" => signer::encode_watch_frames(svc, &p),
        "decodewatchframes" => signer::decode_watch_frames(svc, &p),
        "listlabels" => {
            let w = required(svc)?;
            let labels: BTreeMap<String, String> = lock(&w).labels().clone();
            Ok(json!(labels))
        }
        "getbalances" => savings::balances(svc),
        "getreceiveaddress" => {
            let w = required(svc)?;
            svc.wait_for_restore_scan(&w);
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
        "listtransactions" => everyday::list_transactions(svc, &p),
        "listrecipients" => everyday::list_recipients(svc),
        "gettransaction" => get_transaction(svc, &p),
        "gettransactionwork" => work::get_transaction_work(svc, &txid_param(&p, 0)?),
        "send" | "sendmany" | "sendall" | "sendstamp" => payment(svc, method, params),
        "bumpfee" => bump_fee(svc, &p, false),
        "cancelpayment" => bump_fee(svc, &p, true),
        "createsendallpslt" => everyday::send_all(svc, &p, None),
        "cpfp" => cpfp(svc, &p, true),
        "createcpfppslt" => cpfp(svc, &p, false),
        "createbumppslt" => create_bump_pslt(svc, &p, false),
        "createcancelpslt" => create_bump_pslt(svc, &p, true),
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
            let mut g = lock(&w);
            refuse_unlocked_elsewhere(&mut g, own)?;
            let signed = g
                .sign_pslt_with(&mut f, allow_high_fee)
                .map_err(|e| wallet_err(&e))?;
            drop(g);
            Ok(json!({ "pslt": f.to_base64(), "signed": signed, "complete": f.is_complete() }))
        }
        "finalizepslt" => finalize_pslt(svc, &p),
        "decodepslt" => {
            let f = pslt_param(&p, 0)?;
            // A shared wallet's own inputs with their policy, from its setup, so their signatures
            // are counted against the right keys.
            let (f, review) = match svc.wallet() {
                Some(w) => {
                    let g = lock(&w);
                    let f = g.with_own_policies(f);
                    let review = g.review_pslt(&f);
                    (f, Some(review))
                }
                None => (f, None),
            };
            Ok(pslt_json(
                &f,
                svc.network(),
                pslt_rules(svc),
                review.as_ref(),
            ))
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
            let keys =
                signer::watch_keys_of(p.get(0, "keys").unwrap_or(&Value::Null), svc.network())?;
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
            let from = lock(&w).birth_height();
            // A node that does not answer now is asked by the sync, as ever.
            if matches!(svc.node().has_block(from), Ok(false)) {
                return Err(blocks_missing(from));
            }
            let window = svc.rescan(&w, gap, own).map_err(|e| wallet_err(&e))?;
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

/// Add to `v` the wallet directory, for a command run beside the service, and what is known of this
/// device's cosigner keys, made and waiting for their shared wallet (`createmultisig` with `own_keys`).
#[cfg(feature = "native")]
fn with_waiting_keys(svc: &dyn Host, mut v: Value) -> Value {
    set(&mut v, "wallet_dir", json!(svc.dir().to_string_lossy()));
    let waiting = ltr_wallet::cosigner::cosigner_keys_state(svc.dir());
    set(&mut v, "multisig_keys_pending", json!(waiting.is_some()));
    if let Some(s) = waiting {
        set(&mut v, "multisig_keys_count", json!(s.count));
        set(&mut v, "multisig_keys_unchecked", json!(s.unchecked));
    }
    v
}

/// `getwalletinfo`.
pub fn wallet_info(svc: &dyn Host) -> Value {
    let status = svc.status();
    let Some(w) = svc.wallet() else {
        let v = json!({
            "loaded": false,
            "network": svc.network().name(),
            "node_height": status.node_height,
            "sync_error": status.error,
            "request_ids": true,
        });
        #[cfg(feature = "native")]
        let v = with_waiting_keys(svc, v);
        return v;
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
        "multisig": multisig::wallet_setup_json(&g).map(|mut m| {
            // The addresses left before a later batch is needed, per chain.
            set(&mut m, "keys_left", json!({ "receive": keys_left[0], "change": keys_left[1] }));
            set(&mut m, "signs", json!(g.own_slot().is_some()));
            set(&mut m, "setup_saved", json!(g.setup_saved()));
            m
        }),
        "locked": info.locked,
        "unlocked_for": g.unlocked_for().map(|d| d.as_secs()),
        "synced_height": info.synced_height,
        "birth_height": info.birth_height,
        "keypool": { "receive": info.pool[0], "change": info.pool[1] },
        "next_index": { "receive": info.next_index[0], "change": info.next_index[1] },
        "txcount": info.tx_count,
        "gap_exceeded": info.gap_exceeded,
        "restore_scanning": g.restore_scanning(),
        "words_unchecked": g.unchecked_since_create(),
        "rescanning": g.rescanning(),
        // The one-time vault scan (docs/WALLET.md, "Vaults on the main network"): null until it
        // is recorded; while it runs, blocks `from` to `end - 1` are read again, `next` is the
        // next one, and `stopped_at` is that one when the node did not give it.
        "vault_scan": vaults::scan_json(&g),
        "pre_restore_receive_end": g.pre_restore_receive_end(),
        "encrypted_db": info.encrypted_db,
        "db_locked": info.db_locked,
        "keys_left": { "receive": keys_left[0], "change": keys_left[1] },
        "gap_window": info.gap_window,
        "gap_window_set": info.gap_window_set,
        "gap_window_max": ltr_wallet::MAX_RESCAN_GAP,
        // The window to give a rescan after a restore from the words, once more addresses in a
        // row stayed unpaid than a restore looks through by itself.
        "restore_gap": g.restore_gap(),
        "warnings": warnings,
        "node_height": status.node_height,
        "at_network_tip": status.at_network_tip.map(|tip| tip.is_ok()),
        "sync_error": status.error,
        // `send`, `sendmany` and `sendall` keep a `request_id` (docs/WALLET.md, "Paying once"): a
        // client asks this before its first payment with one, as a service without it pays at
        // every repeat.
        "request_ids": true,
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

/// `createwallet` from the web wallet's page (a browser session, or the app's page through its
/// bridge): a new wallet (not a restore) keeps a record that its words are not yet checked, until
/// the first check that passes ([`Wallet::create_unchecked`]); while it is there the page holds
/// every route on finishing the words, and the service shows the page the words again with the
/// password (`revealmnemonic`, docs/WALLET.md, R-11). From the command line, no record.
#[cfg(feature = "native")]
pub fn web_create_wallet(svc: &dyn Host, params: &Value) -> R {
    create_wallet(svc, &Params(params), true)
}

/// `createmultisig` from the web wallet's page (a browser session, or the app's page through its
/// bridge): only as one of the cosigners, never a coordinator (but for a dry run), and a wallet
/// made from the device's own new cosigner keys keeps the record of words not yet checked
/// ([`multisig::create`], docs/WALLET.md, "Shared wallets").
#[cfg(feature = "native")]
pub fn web_create_multisig(svc: &dyn Host, params: &Value) -> R {
    multisig::create(svc, &Params(params), true)
}

/// Hold the host's creation lock ([`Host::create_lock`]).
#[cfg(feature = "native")]
fn creating(svc: &dyn Host) -> MutexGuard<'_, ()> {
    svc.create_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Hold the host's creation lock and refuse if a wallet is loaded: the check and the install of
/// the new wallet are under one lock (finding W-2).
#[cfg(feature = "native")]
fn creation(svc: &dyn Host) -> Result<MutexGuard<'_, ()>, RpcError> {
    let g = creating(svc);
    if svc.wallet().is_some() {
        return Err(RpcError::new(WALLET_ERROR, "a wallet is already loaded"));
    }
    Ok(g)
}

#[cfg(feature = "native")]
fn create_wallet(svc: &dyn Host, p: &Params<'_>, from_page: bool) -> R {
    if svc.wallet().is_some() {
        return Err(RpcError::new(WALLET_ERROR, "a wallet is already loaded"));
    }
    let password = p.str(0, "password")?;
    let passphrase = p.opt_str(2, "passphrase")?.unwrap_or("");
    // The words, or the split recovery words that restore them ([WAL-16]): a page that restores
    // from sheets never sees the 24 words.
    let (mnemonic, restored) = match sheets::words_or_sheets(p, 1, "mnemonic")? {
        Some(m) => (m, true),
        None => (Mnemonic::generate().map_err(|e| wallet_err(&e))?, false),
    };
    // A restore scans from genesis; a new wallet can have received nothing before now. Its birth
    // is the height the node knows without waiting (never above the real chain), else 0: creating
    // a wallet never waits for the network.
    let birth = match (restored, p.opt_u64(3, "birth_height")?) {
        (_, Some(h)) => u32::try_from(h).map_err(|_| RpcError::params("birth_height too large"))?,
        (true, None) => 0,
        (false, None) => svc.node().known_height().unwrap_or(0),
    };
    // A restored wallet hands out no address until its scan is done, then none from before the
    // restore ([WAL-8]): invoices are not in the words.
    let create = match (restored, from_page) {
        (true, _) => Wallet::create_restored,
        (false, true) => Wallet::create_unchecked,
        (false, false) => Wallet::create,
    };
    let options = create_options(svc, p, 4)?;
    let creating = creation(svc)?;
    let mut w = create(
        svc.dir(),
        svc.network(),
        password,
        &mnemonic,
        passphrase,
        birth,
        options,
    )
    .map_err(|e| wallet_err(&e))?;
    // The service keeps no keys in memory that nobody asked for: unlock to spend.
    w.lock();
    svc.install(w);
    drop(creating);
    tracing::info!(restored, birth, "wallet created (locked)");
    let mut v = json!({ "restored": restored, "birth_height": birth });
    if !restored {
        set(&mut v, "mnemonic", json!(mnemonic.phrase()));
    }
    Ok(v)
}

#[cfg(feature = "native")]
/// The service's wallet options, with `encrypt_db` (parameter `i`, default false) for a new
/// wallet ([WAL-13]).
fn create_options(
    svc: &dyn Host,
    p: &Params<'_>,
    i: usize,
) -> Result<ltr_wallet::WalletOptions, RpcError> {
    Ok(ltr_wallet::WalletOptions {
        encrypt_db: p.opt_bool(i, "encrypt_db")?.unwrap_or(false),
        ..svc.options()
    })
}

#[cfg(feature = "native")]
fn create_watch_only(svc: &dyn Host, p: &Params<'_>) -> R {
    if svc.wallet().is_some() {
        return Err(RpcError::new(WALLET_ERROR, "a wallet is already loaded"));
    }
    // A [WAL-6] bundle, or the frames of an offline signer's watch-only export.
    let keys = signer::watch_keys_of(p.get(0, "keys").unwrap_or(&Value::Null), svc.network())?;
    let birth = u32::try_from(p.opt_u64(1, "birth_height")?.unwrap_or(0))
        .map_err(|_| RpcError::params("birth_height too large"))?;
    let creating = creation(svc)?;
    let w = Wallet::create_watch_only(svc.dir(), svc.network(), &keys, birth)
        .map_err(|e| wallet_err(&e))?;
    svc.install(w);
    drop(creating);
    Ok(json!({ "keys": keys.len(), "birth_height": birth }))
}

/// Confirmation targets of the fee choices `estimatefees` offers.
pub const FEE_TARGETS: [(&str, u32); 3] =
    [("fast", 1), ("normal", DEFAULT_CONF_TARGET), ("slow", 144)];

/// The node's fee-rate estimates for fast, normal and slow confirmation (units/vB, at least 1,
/// and never lower for a faster choice).
fn estimate_fees(svc: &dyn Host) -> Value {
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
fn validate_address(svc: &dyn Host, s: &str) -> Value {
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
fn create_invoice(svc: &dyn Host, p: &Params<'_>) -> R {
    let (invoice, status) = make_invoice(
        svc,
        p.amount(0, "amount")?,
        p.opt_str(1, "label")?,
        p.opt_str(2, "message")?,
        p.opt_u64(3, "expires_in")?,
        None,
    )?;
    Ok(invoice_json(&invoice, &status))
}

/// Make an invoice as `createinvoice` does; `maker` names a program that must find its own
/// invoices again ([`Invoice::maker`]), which no RPC caller can set.
pub fn make_invoice(
    svc: &dyn Host,
    amount: Amount,
    label: Option<&str>,
    message: Option<&str>,
    expires_in: Option<u64>,
    maker: Option<&str>,
) -> Result<(Invoice, InvoiceStatus), RpcError> {
    let wallet = required(svc)?;
    svc.wait_for_restore_scan(&wallet);
    let mut guard = lock(&wallet);
    let now = ltr_wallet::wallet::now();
    let made = guard
        .create_invoice_for(amount, label, message, expires_in, maker, now)
        .map_err(|e| wallet_err(&e))?;
    let (invoice, status) = guard
        .invoice_status(made.id, now)
        .ok_or_else(|| RpcError::internal("the new invoice is missing"))?;
    drop(guard);
    tracing::info!(id = invoice.id, "invoice created");
    Ok((invoice, status))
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

fn list_receive_addresses(svc: &dyn Host) -> R {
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
fn list_address_book(svc: &dyn Host) -> R {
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

fn list_unspent(svc: &dyn Host) -> R {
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
                "confirmations": u.height.map_or(0, |h| tip.map_or(0, |t| ltr_wallet::wallet::confirmations(t, h))),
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

fn get_transaction(svc: &dyn Host, p: &Params<'_>) -> R {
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
    set(
        &mut v,
        "decoded",
        tx_json(&rec.tx, svc.network(), g.naming_rules()),
    );
    if let Some(s) = g.history().into_iter().find(|s| s.txid == txid) {
        put_amount(&mut v, "received", s.received);
        put_amount(&mut v, "sent", s.sent);
        if let Some(fee) = s.fee {
            put_amount(&mut v, "fee", fee);
        }
        if let Some(claim) = s.vault_claim {
            put_amount(&mut v, "vault_claim", claim);
        }
    }
    if g.pays_pre_restore_address(&rec.tx) {
        set(&mut v, "pre_restore_address", json!(true));
    }
    everyday::put_label(&g, &txid, &mut v);
    set(&mut v, "work", work);
    Ok(v)
}

/// The refusal to read the chain again from block `from` when the node
/// ([`crate::node::NodeApi::has_block`]) no longer has that block: nothing was changed.
fn blocks_missing(from: u32) -> RpcError {
    wallet_err(
        &WalletError::reasoned(
            "blocks_missing",
            format!(
                "this reads the chain again from block {from}, which the node no longer has: \
                 connect the wallet to a node that keeps every block; nothing was changed"
            ),
        )
        .with_arg("height", u64::from(from)),
    )
}

/// Why [`broadcast_or_why`] did not end well.
enum NotSent {
    /// The node answered and refused the transaction: it was not sent.
    Refused(RpcError),
    /// Whether it was sent is not known (the node's answer did not arrive, or the light client had
    /// no peer yet and may still send it), or it was sent and could not be recorded.
    Unknown(RpcError),
}

/// Broadcast `tx` and record it in the wallet; a failure says whether the node refused it.
fn broadcast_or_why(svc: &dyn Host, w: &Mutex<Wallet>, tx: &Transaction) -> Result<Txid, NotSent> {
    let sent = svc.node().broadcast(tx);
    // Taken or refused, the broadcast of a payment recorded beforehand has ended: the wallet's
    // next mempool read decides whether the node has it.
    lock(w).broadcast_ended(&tx.txid());
    let txid = sent.map_err(|e| match e {
        ClientError::Rpc { .. } => NotSent::Refused(node_err(e)),
        ClientError::Connection(_) => NotSent::Unknown(node_err(e)),
    })?;
    let mut g = lock(w);
    if g.is_relevant(tx) {
        g.record_sent(tx)
            .map_err(|e| NotSent::Unknown(wallet_err(&e)))?;
    }
    drop(g);
    svc.wake();
    Ok(txid)
}

/// Broadcast `tx` and record it in the wallet.
fn broadcast(svc: &dyn Host, w: &Mutex<Wallet>, tx: &Transaction) -> Result<Txid, RpcError> {
    broadcast_or_why(svc, w, tx).map_err(|e| match e {
        NotSent::Refused(e) | NotSent::Unknown(e) => e,
    })
}

/// The longest `request_id`.
pub const MAX_REQUEST_ID: usize = 64;

/// A payment's `request_id` (`send`, `sendmany`, `sendall`, `createvault`; finding X-1): the
/// caller's name for this one payment, so a repeat after a timeout pays once. Kept with the payment
/// in the wallet database, with a hash of the other parameters as the caller gave them.
pub(crate) struct PaymentRequest {
    id: String,
    /// `send`, `sendmany`, `sendall` or `createvault`.
    method: String,
    /// The method and its other parameters, canonical JSON.
    params: Vec<u8>,
}

impl PaymentRequest {
    /// `request_id` at position `i` (or named) of `method`'s `params`, if given: 1 to
    /// [`MAX_REQUEST_ID`] characters of `A-Z a-z 0-9 . _ : -`.
    pub(crate) fn parse(method: &str, params: &Value, i: usize) -> Result<Option<Self>, RpcError> {
        let Some(id) = Params(params).opt_str(i, "request_id")? else {
            return Ok(None);
        };
        if id.is_empty()
            || id.len() > MAX_REQUEST_ID
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b))
        {
            return Err(RpcError::new(
                INVALID_PARAMETER,
                format!(
                    "request_id must be 1 to {MAX_REQUEST_ID} characters of A-Z, a-z, 0-9, \
                     '.', '_', ':' and '-'"
                ),
            )
            .with_reason("invalid_request_id"));
        }
        let mut rest = params.clone();
        match &mut rest {
            Value::Object(m) => {
                m.remove("request_id");
            }
            Value::Array(a) => {
                if let Some(v) = a.get_mut(i) {
                    *v = Value::Null;
                }
                while a.last().is_some_and(Value::is_null) {
                    a.pop();
                }
            }
            _ => {}
        }
        let mut canonical = method.as_bytes().to_vec();
        canonical.push(b'\n');
        canonical.extend_from_slice(canonical_json(&rest).to_string().as_bytes());
        Ok(Some(Self {
            id: id.to_owned(),
            method: method.to_owned(),
            params: canonical,
        }))
    }

    /// The payment already sent under this id, as the first call answered (`repeated`: true, and
    /// its `status`), after handing its transaction to the node again if it is not yet in a block
    /// (the same transaction: nothing new is sent; a node that refuses or cannot be reached is
    /// reported as `broadcast_error`, never as a refusal of the repeat); `None` if the id is new.
    /// The same id with other parameters is refused. Call with the send lock held.
    pub(crate) fn repeat(
        &self,
        svc: &dyn Host,
        w: &Mutex<Wallet>,
    ) -> Result<Option<Value>, RpcError> {
        let g = lock(w);
        let Some(sent) = g.sent_request(&self.id) else {
            return Ok(None);
        };
        let txid = sent.txid;
        if ltr_wallet::SentRequest::new(&self.params, txid) != sent {
            return Err(RpcError::new(
                INVALID_PARAMETER,
                format!(
                    "request_id {} was already used for another payment ({txid}): a request id \
                     names one payment; give a new one for a new payment",
                    self.id
                ),
            )
            .with_reason("request_id_reused")
            .with_data("txid", json!(txid.to_string())));
        }
        let rec = g.transaction(&txid).cloned();
        let fee = g
            .history()
            .into_iter()
            .find(|s| s.txid == txid)
            .and_then(|s| s.fee);
        drop(g);
        let mut v = json!({ "txid": txid.to_string(), "repeated": true });
        if let Some(rec) = rec {
            let mut status = status_json(rec.status, None)
                .get("status")
                .cloned()
                .unwrap_or(Value::Null);
            if !matches!(rec.status, TxStatus::Confirmed { .. }) {
                let sent = svc.node().broadcast(&rec.tx);
                // Sent again: only a mempool read begun from now on shows whether the node has it.
                lock(w).broadcast_ended(&txid);
                match sent {
                    Ok(_) => {
                        svc.wake();
                        status = json!("pending");
                    }
                    Err(ClientError::Rpc { code, .. })
                        if code == ltr_json::error::VERIFY_ALREADY_IN_CHAIN => {}
                    Err(e) => set(&mut v, "broadcast_error", json!(node_err(e).message)),
                }
            }
            set(&mut v, "status", status);
            if self.method == "sendall"
                && let Some(o) = rec.tx.outputs.first()
            {
                put_amount(&mut v, "amount", o.value);
            }
            let vsize = rec.tx.vsize();
            set(&mut v, "vsize", json!(vsize));
            if let Some(fee) = fee {
                put_amount(&mut v, "fee", fee);
                set(
                    &mut v,
                    "fee_rate",
                    json!(fee.units().div_ceil(vsize.max(1))),
                );
            }
        }
        Ok(Some(v))
    }

    /// The id itself.
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// `answer` with the id in it: `request_id` of a result, or in an error's data.
    pub(crate) fn echo(&self, answer: R) -> R {
        match answer {
            Ok(mut v) => {
                set(&mut v, "request_id", json!(self.id));
                Ok(v)
            }
            Err(e) => Err(e.with_data("request_id", json!(self.id))),
        }
    }

    /// Record `tx`, about to be broadcast, under this id, with the transaction itself, in one
    /// commit.
    pub(crate) fn record(&self, g: &mut Wallet, tx: &Transaction) -> Result<(), RpcError> {
        g.record_sent_for_request(
            tx,
            &self.id,
            ltr_wallet::SentRequest::new(&self.params, tx.txid()),
        )
        .map_err(|e| wallet_err(&e))
    }
}

/// `v` with every object's members in key order, so equal requests hash alike.
fn canonical_json(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, Value> =
                m.iter().map(|(k, v)| (k, canonical_json(v))).collect();
            json!(sorted)
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

/// Broadcast `tx` of a payment made under `request`, already recorded with it: a failure says
/// which transaction is kept under the id, so the caller repeats the request (never a new one).
fn broadcast_payment(
    svc: &dyn Host,
    w: &Mutex<Wallet>,
    tx: &Transaction,
    request: Option<&PaymentRequest>,
) -> Result<Txid, RpcError> {
    broadcast(svc, w, tx).map_err(|e| match request {
        Some(_) => e.with_data("txid", json!(tx.txid().to_string())),
        None => e,
    })
}

/// `send`, `sendmany`, `sendall` and `sendstamp`, one at a time (the send lock is held from
/// building to recording). A `request_id` is looked up first, before anything that depends on what
/// can change between a call and its repeat (the fee estimate, the balance, the lock, the node, the
/// chain's versions of addresses), so a repeat always gets the first payment's answer (finding
/// X-1). The id is echoed in the answer and in every error (`request_id` in its data).
fn payment(svc: &dyn Host, method: &str, params: &Value) -> R {
    let request = PaymentRequest::parse(method, params, if method == "send" { 10 } else { 9 })?;
    let answer = (|| {
        let w = required(svc)?;
        let _one_at_a_time = svc
            .send_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(v) = request
            .as_ref()
            .map(|r| r.repeat(svc, &w))
            .transpose()?
            .flatten()
        {
            return Ok(v);
        }
        let p = Params(params);
        let request = request.as_ref();
        match method {
            "send" => {
                let to = address(svc, p.str(0, "address")?)?;
                let amount = p.amount(1, "amount")?;
                let spend = control::Spend::parse(&p, 3)?;
                send(
                    svc,
                    &w,
                    &[(to, amount)],
                    p.opt_u64(2, "fee_rate")?,
                    &spend,
                    request,
                )
            }
            "sendmany" => {
                let outs = outputs(svc, p.get(0, "outputs"))?;
                let spend = control::Spend::parse(&p, 2)?;
                send(svc, &w, &outs, p.opt_u64(1, "fee_rate")?, &spend, request)
            }
            "sendstamp" => stamp::send(svc, &w, &p, request),
            _ => everyday::send_all(svc, &p, Some((&w, request))),
        }
    })();
    match &request {
        Some(r) => r.echo(answer),
        None => answer,
    }
}

/// A payment from `w` (`send`, `sendmany`), with the send lock held.
fn send(
    svc: &dyn Host,
    w: &Mutex<Wallet>,
    outs: &[(Address, Amount)],
    rate: Option<u64>,
    spend: &control::Spend,
    request: Option<&PaymentRequest>,
) -> R {
    let rate = fee_rate(svc, rate);
    spend.check_dust(svc, outs, rate)?;
    let tx = {
        let mut g = lock(w);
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
        let tx = f.finalize().map_err(|e| wallet_err(&e))?;
        if let Some(r) = request {
            r.record(&mut g, &tx)?;
        }
        tx
    };
    let txid = broadcast_payment(svc, w, &tx, request)?;
    let fee = lock(w)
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
    svc: &dyn Host,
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
fn create_bump_pslt(svc: &dyn Host, p: &Params<'_>, cancel: bool) -> R {
    let txid = txid_param(p, 0)?;
    let limits = control::fee_limits(p, 2)?;
    let w = required(svc)?;
    let rate = bump_rate(svc, &w, &txid, p.opt_u64(1, "fee_rate")?)?;
    let f = {
        let mut g = lock(&w);
        if cancel {
            g.create_cancel_pslt_with(&txid, rate, limits)
        } else {
            g.create_bump_pslt_with(&txid, rate, limits)
        }
    }
    .map_err(|e| wallet_err(&e))?;
    let mut v = json!({ "pslt": f.to_base64(), "fee_rate": rate, "replaces": txid.to_string() });
    put_amount(&mut v, "fee", f.fee().unwrap_or(Amount::ZERO));
    Ok(v)
}

/// `bumpfee`: replace a pending payment with one paying a higher fee rate, signed and sent, under
/// the fee cap as `createbumppslt`. `cancelpayment` (`cancel`) is the same for a replacement that
/// pays only this wallet (`createcancelpslt` unsigned).
fn bump_fee(svc: &dyn Host, p: &Params<'_>, cancel: bool) -> R {
    let txid = txid_param(p, 0)?;
    let limits = control::fee_limits(p, 2)?;
    let w = required(svc)?;
    let rate = bump_rate(svc, &w, &txid, p.opt_u64(1, "fee_rate")?)?;
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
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
        let mut f = if cancel {
            g.create_cancel_pslt_with(&txid, rate, limits)
        } else {
            g.create_bump_pslt_with(&txid, rate, limits)
        }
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
fn cpfp(svc: &dyn Host, p: &Params<'_>, send: bool) -> R {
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
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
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

fn finalize_pslt(svc: &dyn Host, p: &Params<'_>) -> R {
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

/// Signatures input `i` needs: a multisig input's threshold only when its policy is known.
fn signatures_needed(f: &Pslt, i: usize) -> Option<usize> {
    let multisig = f
        .spent
        .get(i)
        .is_some_and(|o| matches!(o.lock.kind(), ltr_primitives::LockKind::P2pqms(_)));
    if multisig && f.tree_input(i).is_none() {
        return f.policy(i).map(|p| usize::from(p.threshold()));
    }
    Some(f.signatures_needed(i))
}

/// A multisig input's policy and who has signed it ([WAL-7]): `threshold`, `cosigners` (the
/// policy's keys) and `signed_by`, the places (from 0, setup order) whose signature is there and
/// verifies. Only for an input whose policy is known (it hashes to the spent program).
fn multisig_signatures(checked: &Pslt, i: usize) -> Option<Value> {
    let policy = checked.policy(i)?;
    let items = checked.tx.inputs.get(i)?.witness.items();
    let signed_by: Vec<usize> = items
        .iter()
        .skip(1)
        .enumerate()
        .filter(|(_, s)| !s.is_empty())
        .map(|(slot, _)| slot)
        .collect();
    Some(json!({
        "threshold": policy.threshold(),
        "cosigners": policy.keys().len(),
        "signed_by": signed_by,
    }))
}

/// A signing refusal by name, with the output, input or fee rate it concerns.
fn refusal_json(k: ltr_wallet::Refusal) -> Value {
    let mut o = json!({ "reason": k.reason(), "overridable": k.overridable() });
    match k {
        ltr_wallet::Refusal::FalseChange(i) => set(&mut o, "output", json!(i)),
        ltr_wallet::Refusal::UnsizedInput(i) => set(&mut o, "input", json!(i)),
        ltr_wallet::Refusal::FeeRate(rate) => set(&mut o, "fee_rate", json!(rate)),
        ltr_wallet::Refusal::OutputsExceedInputs | ltr_wallet::Refusal::FeeAboveSent => {}
    }
    o
}

/// A notice by name, as [`refusal_json`] gives a refusal.
fn notice_json(n: ltr_wallet::SavingsNotice) -> Value {
    json!({ "kind": "savings_not_active", "output": n.output, "from": n.from, "known": n.known })
}

/// The signatures of a PSLT that verify (review finding M4: a witness that is only there is no
/// signature), counted input by input against what each needs.
struct SignatureCount {
    checked: Pslt,
    needed: Vec<Option<usize>>,
}

impl SignatureCount {
    fn of(f: &Pslt) -> Self {
        let mut checked = f.clone();
        for i in 0..checked.tx.inputs.len() {
            let _ = checked.strip_invalid_witness(i);
        }
        let needed = (0..checked.tx.inputs.len())
            .map(|i| signatures_needed(&checked, i))
            .collect();
        Self { checked, needed }
    }

    /// Input `i`'s `signatures`, `signatures_needed` and, for a multisig input, `multisig`.
    fn put(&self, v: &mut Value, i: usize) {
        set(v, "signatures", json!(self.checked.signatures(i)));
        set(
            v,
            "signatures_needed",
            json!(self.needed.get(i).copied().flatten()),
        );
        if let Some(m) = multisig_signatures(&self.checked, i) {
            set(v, "multisig", m);
        }
    }

    /// Valid signatures still missing over every input; `None` when an input's need is not known
    /// (a multisig input whose policy neither the PSLT nor the wallet carries).
    fn missing(&self) -> Option<usize> {
        self.needed
            .iter()
            .enumerate()
            .map(|(i, n)| n.map(|n| n.saturating_sub(self.checked.signatures(i))))
            .sum()
    }
}

/// What an PSLT spends and pays, for review before signing. With a `review` from the signing
/// wallet, each output also says whether it really pays this wallet (`mine`), and `warnings`
/// lists why the wallet would refuse to sign. Savings locks are named only where the witness
/// `rules` of the block it is for make them savings locks, and the PSLT's own network is `net`.
pub fn pslt_json(
    f: &Pslt,
    net: Network,
    rules: WitnessRules,
    review: Option<&PsltReview>,
) -> Value {
    let network_matches = f.genesis == ltr_wallet::genesis_hash(net);
    let savings_active = network_matches && rules.slh_dsa;
    let active = ActiveVersions::savings(savings_active);
    let signed = SignatureCount::of(f);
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
                // Among the signatures that verify.
                "signed": signed.checked.is_signed(i),
                // With the transaction's version, whether it sets a relative lock ([TX-8], [TX-9]).
                "sequence": input.sequence,
            });
            if let Some(o) = spent {
                put_amount(&mut v, "amount", o.value);
            }
            if let Some(mine) = review.and_then(|r| r.own_inputs.get(i)) {
                set(&mut v, "mine", json!(mine));
            }
            signed.put(&mut v, i);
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
            if let ltr_primitives::LockKind::DataCarrier(bytes) = o.lock.kind() {
                // The bytes a data output carries, as a signer shows them (docs/SIGNER.md, section 6).
                set(&mut v, "data", json!(hex::encode(bytes)));
            }
            if let Some(d) = review.and_then(|r| r.destinations.get(i)) {
                let mine = match d {
                    Destination::External => Value::Null,
                    Destination::OwnChange => json!("change"),
                    Destination::OwnReceive => json!("receive"),
                    Destination::OwnVault => json!("vault"),
                };
                set(&mut v, "mine", mine);
            }
            if let Some(p) = review.and_then(|r| r.own_paths.get(i).copied().flatten()) {
                // The key an own change or receive output pays, and its index, as a signer
                // shows it (docs/SIGNER.md, section 11).
                set(&mut v, "path", json!(p.to_string()));
                set(&mut v, "key_index", json!(p.index));
            }
            put_amount(&mut v, "amount", o.value);
            v
        })
        .collect();
    let mut v = json!({
        "network_matches": network_matches,
        "txid": f.tx.txid().to_string(),
        "version": f.tx.version,
        // A signer shows a lock time that is a time (at or above 500,000,000) (docs/SIGNER.md, section 6).
        "lock_time": f.tx.lock_time,
        "inputs": inputs,
        "outputs": outputs,
        // Every input has the signatures it needs among those that verify.
        "complete": signed.checked.is_complete(),
        // Valid signatures still missing over every input; null when an input's need is not
        // known (a multisig input whose policy neither the PSLT nor the wallet carries).
        "signatures_missing": signed.missing(),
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
        // What to know before signing that is no refusal: any `warnings` means `signpslt` refuses.
        set(&mut v, "notices", json!(r.notices()));
        // The same notices by name, one for each, for a screen in its own language.
        let items: Vec<Value> = r.savings_notices().into_iter().map(notice_json).collect();
        set(&mut v, "notice_items", json!(items));
        // The same refusal by name, for a screen in its own language, and whether only a separate,
        // deliberate override (`signpslt` with `allow_high_fee`) lifts it (docs/SIGNER.md, section 6).
        set(
            &mut v,
            "refusal",
            json!(r.refusal_kind(false).map(refusal_json)),
        );
    }
    v
}

// With the other tests: a page's test reads this file up to the first of them (errorreason.test.ts).
#[cfg(test)]
mod savings_height;

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_consensus::testkit::private_network;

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
    fn every_wallet_error_that_a_person_meets_has_a_reason() {
        let reason = |e: WalletError| wallet_err(&e).reason().map(str::to_owned);
        assert_eq!(
            reason(WalletError::Locked).as_deref(),
            Some("wallet_locked")
        );
        assert_eq!(
            reason(WalletError::DbLocked).as_deref(),
            Some("wallet_db_locked")
        );
        assert_eq!(
            reason(WalletError::Decrypt).as_deref(),
            Some("wrong_password")
        );
        assert_eq!(
            reason(WalletError::FeeCap("x".into())).as_deref(),
            Some("fee_too_high")
        );
        assert_eq!(
            reason(WalletError::Node("down".into())).as_deref(),
            Some("node_unreachable")
        );
        assert_eq!(
            reason(WalletError::fee_rate_range(10)).as_deref(),
            Some("fee_rate_out_of_range")
        );
        // A message with no reason keeps the English text for the caller.
        assert_eq!(reason(WalletError::Invalid("x".into())), None);
        let e = wallet_err(&WalletError::InsufficientFunds {
            needed: 9,
            available: 4,
        });
        assert_eq!(e.code, WALLET_INSUFFICIENT_FUNDS);
        assert_eq!(
            e.data,
            Some(
                json!({ "reason": "insufficient_funds", "needed_units": 9, "available_units": 4 })
            )
        );
        let dust =
            wallet_err(&WalletError::reasoned("amount_below_dust", "x").with_arg("dust", 5000));
        assert_eq!(dust.code, INVALID_PARAMETER);
        assert_eq!(
            dust.data,
            Some(json!({ "reason": "amount_below_dust", "dust": 5000 }))
        );
    }

    #[test]
    fn node_failures_have_reasons() {
        let down = node_err(ClientError::Connection("refused".into()));
        assert_eq!(down.reason(), Some("node_unreachable"));
        let busy = node_err(ClientError::Rpc {
            code: ltr_json::error::BUSY,
            message: "later".into(),
        });
        assert_eq!(busy.reason(), Some("rate_limited"));
        let other = node_err(ClientError::Rpc {
            code: -1,
            message: "odd".into(),
        });
        assert_eq!(other.data, None);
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
        let next = |n: Network| ltr_consensus::params(n).witness_rules(1);
        for net in [Network::Main, Network::Devnet] {
            let v = pslt_json(&pslt_paying_version_4(net), net, next(net), None);
            assert_eq!(v["outputs"][0]["kind"], json!("reserved"), "{net:?}: {v}");
            assert_eq!(v["inputs"][0]["kind"], json!("p2pqh"));
        }
        let v = pslt_json(
            &pslt_paying_version_4(Network::Regtest),
            Network::Regtest,
            next(Network::Regtest),
            None,
        );
        assert_eq!(v["outputs"][0]["kind"], json!("hybrid"), "{v}");
        // From a later height on, by the rules of the block the PSLT is for.
        let later = private_network(Network::Devnet, Some(500));
        for (height, kind) in [(499, "reserved"), (500, "hybrid")] {
            let f = pslt_paying_version_4(Network::Devnet);
            let v = pslt_json(&f, Network::Devnet, later.witness_rules(height), None);
            assert_eq!(v["outputs"][0]["kind"], json!(kind), "at {height}: {v}");
        }
        // A regtest PSLT shown by a service on main: not active there.
        let v = pslt_json(
            &pslt_paying_version_4(Network::Regtest),
            Network::Main,
            next(Network::Regtest),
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

    /// `decodepslt` gives each notice by name too, in the order of the sentences.
    #[test]
    fn a_notice_is_given_by_name_beside_its_sentence() {
        // covers: [WAL-12]
        let f = pslt_paying_version_4(Network::Devnet);
        let rules = ltr_consensus::params(Network::Devnet).witness_rules(1);
        for (from, known) in [(Some(500), true), (Some(500), false), (None, true)] {
            let review = PsltReview {
                destinations: Vec::new(),
                false_change: Vec::new(),
                own_inputs: Vec::new(),
                leaves_wallet: Amount::ZERO,
                sent_away: Amount::ZERO,
                fee: None,
                signed_weight: 4,
                unsized_inputs: Vec::new(),
                verified: true,
                own_paths: Vec::new(),
                open_savings: vec![0, 2],
                savings_height: (from, known),
            };
            let v = pslt_json(&f, Network::Devnet, rules, Some(&review));
            let item = |output: usize| json!({ "kind": "savings_not_active", "output": output, "from": from, "known": known });
            assert_eq!(v["notice_items"], json!([item(0), item(2)]), "{v}");
            assert_eq!(v["notices"], json!(review.notices()), "{v}");
        }
        let v = pslt_json(&f, Network::Devnet, rules, None);
        assert_eq!(v.get("notice_items"), None, "{v}");
    }

    #[test]
    fn help_lists_sorted_unique_methods() {
        let mut sorted = METHODS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, METHODS);
    }
}
