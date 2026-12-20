//! Vaults ([WAL-15], docs/WALLET.md "Vaults"): `getvaultinfo`, `createvault`, `spendvault`,
//! `getvaultsheet`, `importvaultsheet` and `getvaultrecoverykey`. Open on regtest and the
//! testnet; on main every one is refused while [`ltr_wallet::treevault::VAULTS_ON_MAIN`] is off
//! (`getvaultinfo` says so in `available` and `reason`).

use std::sync::PoisonError;

use ltr_json::error::{INVALID_PARAMETER, RpcError};
use ltr_json::json::{put_amount, set};
use ltr_primitives::{Amount, Network};
use ltr_wallet::treevault::{self, Hash256, VaultKind, VaultRecord, VaultRole, VaultSheet};
use ltr_wallet::{VaultAction, Wallet, WalletError, WalletKind};
use serde_json::{Value, json};

use super::{
    Params, R, address, broadcast, fee_rate, lock, refuse_unlocked_elsewhere, required, wallet_err,
};
use crate::host::{Host, UnlockOrigin};

/// One vault as the methods describe it.
fn vault_json(g: &Wallet, r: &VaultRecord, network: Network) -> Value {
    let s = g.vault_state(r);
    let tip = g.synced_height().unwrap_or(0);
    let state = if s.coins == 0 {
        if s.ever_funded {
            "closed"
        } else {
            "waiting_for_funds"
        }
    } else if s.confirmed == Amount::ZERO {
        "pending"
    } else {
        match (r.kind, r.role) {
            (VaultKind::Locked, _) if s.owner_can_spend => "spendable",
            (VaultKind::Locked, _) => "locked",
            (VaultKind::Recovery, VaultRole::Recovery) if s.claimable_now > Amount::ZERO => {
                "claimable"
            }
            (VaultKind::Recovery, VaultRole::Recovery) => "waiting",
            (VaultKind::Recovery, _) if s.claimable_now > Amount::ZERO => {
                "claimable_by_recovery_key"
            }
            (VaultKind::Recovery, _) => "active",
        }
    };
    let coins: Vec<Value> = g
        .vault_coins(Some(&r.root))
        .iter()
        .map(|c| {
            let mut v = json!({
                "outpoint": format!("{}:{}", c.outpoint.txid, c.outpoint.vout),
                "height": c.height,
                "claimable_from": (r.kind == VaultKind::Recovery)
                    .then(|| c.height.map(|h| h.saturating_add(r.lock).saturating_sub(1)))
                    .flatten(),
            });
            put_amount(&mut v, "value", c.value);
            v
        })
        .collect();
    let sheet_available =
        r.owner_leaf_hash.is_some() && (r.kind == VaultKind::Locked || r.recovery_leaf.is_some());
    let mut v = json!({
        "id": hex::encode(r.root.as_bytes()),
        "address": treevault::address_of(&r.root, network).map(|a| a.to_string()),
        "kind": r.kind.name(),
        "role": r.role.name(),
        "label": r.label,
        "index": r.index,
        "created_height": r.created_height,
        "state": state,
        "tip": tip,
        "owner_can_spend": s.owner_can_spend,
        "claimable_from": s.claimable_from,
        "all_claimable_from": s.all_claimable_from,
        "coin_count": s.coins,
        "coins": coins,
        "sheet_available": sheet_available,
        "txids": g.vault_transactions(&r.root).iter().map(ToString::to_string).collect::<Vec<_>>(),
    });
    match r.kind {
        VaultKind::Locked => set(&mut v, "unlock_height", json!(r.lock)),
        VaultKind::Recovery => set(&mut v, "delay_blocks", json!(r.lock)),
    }
    for (k, a) in [
        ("total", s.total),
        ("confirmed", s.confirmed),
        ("pending", s.pending),
        ("claimable_now", s.claimable_now),
    ] {
        put_amount(&mut v, k, a);
    }
    v
}

/// `getvaultinfo`: whether vaults work here and why not, the block interval (for the approximate
/// times a page shows), and every vault.
pub(super) fn info(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let network = svc.network();
    let reason = g.check_vaults().err();
    let vaults: Vec<Value> = if reason.is_none() {
        g.vaults()
            .iter()
            .map(|r| vault_json(&g, r, network))
            .collect()
    } else {
        Vec::new()
    };
    let total = Amount::checked_sum(g.vault_coins(None).iter().map(|c| c.value))
        .unwrap_or(Amount::MAX_MONEY);
    let mut v = json!({
        "available": reason.is_none(),
        "reason": reason.as_ref().map(ToString::to_string),
        "reason_code": reason.as_ref().and_then(|e| match e {
            WalletError::Reasoned { reason, .. } => Some(*reason),
            _ => None,
        }),
        "network": network.name(),
        "main_switch": treevault::VAULTS_ON_MAIN,
        "block_seconds": ltr_consensus::params(network).target_spacing,
        "tip": g.synced_height(),
        "wallet_kind": match g.kind() {
            WalletKind::Hd => "hd",
            WalletKind::WatchOnly => "watchonly",
            WalletKind::Multisig => "multisig",
        },
        "max_delay_blocks": treevault::MAX_DELAY_BLOCKS,
        "vaults": vaults,
    });
    if reason.is_none() {
        put_amount(&mut v, "total", total);
    }
    Ok(v)
}

fn kind_param(p: &Params<'_>) -> Result<VaultKind, RpcError> {
    let s = p.str(0, "kind")?;
    VaultKind::from_name(s).ok_or_else(|| {
        RpcError::new(
            INVALID_PARAMETER,
            format!("kind must be \"locked\" or \"recovery\", not {s:?}"),
        )
    })
}

fn root_param(p: &Params<'_>, i: usize) -> Result<Hash256, RpcError> {
    let s = p.str(i, "vault")?;
    hex::decode(s)
        .ok()
        .and_then(|b| Hash256::from_slice(&b))
        .ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMETER,
                "vault must be a vault id (64 hex digits)",
            )
        })
}

/// `createvault` (`kind`, `amount`, `unlock_height` | `delay_blocks`, `recovery_key`?, `fee_rate`?,
/// `label`?, `dry_run`? default true): a dry run shows the funding's fee; a run makes the vault,
/// keeps it, signs and sends the funding, and returns the vault and (recovery) its sheet.
pub(super) fn create(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let kind = kind_param(p)?;
    let amount = p.amount(1, "amount")?;
    let lock_value = match kind {
        VaultKind::Locked => p.opt_u64(2, "unlock_height")?,
        VaultKind::Recovery => p.opt_u64(3, "delay_blocks")?,
    }
    .and_then(|n| u32::try_from(n).ok())
    .ok_or_else(|| {
        RpcError::new(
            INVALID_PARAMETER,
            match kind {
                VaultKind::Locked => "a locked vault needs unlock_height",
                VaultKind::Recovery => "a recovery vault needs delay_blocks",
            },
        )
    })?;
    let network = svc.network();
    let recovery = match (kind, p.opt_str(4, "recovery_key")?) {
        (VaultKind::Recovery, Some(text)) => Some(
            treevault::decode_recovery_key(text, network)
                .map_err(|e| wallet_err(&e))?
                .1,
        ),
        _ => None,
    };
    let rate = fee_rate(svc, p.opt_u64(5, "fee_rate")?);
    let label = p.opt_str(6, "label")?.unwrap_or_default();
    // As `set_vault_label` checks a name.
    ltr_wallet::payreq::check_text("label", label).map_err(|e| wallet_err(&e))?;
    let dry_run = p.opt_bool(7, "dry_run")?.unwrap_or(true);
    let w = required(svc)?;
    if dry_run {
        let mut g = lock(&w);
        let pslt = g
            .plan_tree_vault(kind, amount, lock_value, recovery.as_ref(), rate)
            .map_err(|e| wallet_err(&e))?;
        let mut v = json!({
            "dry_run": true,
            "kind": kind.name(),
            "fee_rate": rate,
            "tip": g.synced_height(),
            "recovery_fingerprint": recovery.as_ref().map(treevault::fingerprint),
        });
        put_amount(&mut v, "amount", amount);
        put_amount(&mut v, "fee", pslt.fee().unwrap_or(Amount::ZERO));
        return Ok(v);
    }
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (tx, record, address, fee, sheet) = {
        let mut g = lock(&w);
        refuse_unlocked_elsewhere(&mut g, own)?;
        g.check_vaults().map_err(|e| wallet_err(&e))?;
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        let mut new = g
            .create_tree_vault(kind, amount, lock_value, recovery, rate)
            .map_err(|e| wallet_err(&e))?;
        label.clone_into(&mut new.record.label);
        let fee = new.pslt.fee().unwrap_or(Amount::ZERO);
        g.sign_pslt(&mut new.pslt).map_err(|e| wallet_err(&e))?;
        let tx = new.pslt.finalize().map_err(|e| wallet_err(&e))?;
        // Kept before anything is sent: the scan knows the vault's coin when it sees it.
        g.save_vault(&new.record).map_err(|e| wallet_err(&e))?;
        // A recovery vault's sheet is written before anything is sent: nothing is funded that the
        // recovery key's holder could not find.
        let sheet = if kind == VaultKind::Recovery {
            match recovery_sheet(svc, &new.record, network) {
                Ok(s) => s,
                Err(e) => {
                    let _ = g.forget_unfunded_vault(&new.record.root);
                    return Err(e);
                }
            }
        } else {
            None
        };
        (tx, new.record, new.address, fee, sheet)
    };
    let txid = match broadcast(svc, &w, &tx) {
        Ok(t) => t,
        Err(e) => {
            // Never sent: the vault holds nothing, so it goes again.
            let _ = lock(&w).forget_unfunded_vault(&record.root);
            return Err(e);
        }
    };
    let g = lock(&w);
    let mut v = json!({
        "dry_run": false,
        "txid": txid.to_string(),
        "address": address.to_string(),
        "vault": vault_json(&g, &record, network),
    });
    put_amount(&mut v, "fee", fee);
    if let Some(sheet) = sheet {
        set(&mut v, "sheet", sheet);
    }
    Ok(v)
}

/// A new recovery vault's sheet reply, its file written first (`file`: the path, or null on a host
/// with no wallet directory).
fn recovery_sheet(
    svc: &dyn Host,
    record: &VaultRecord,
    network: Network,
) -> Result<Option<Value>, RpcError> {
    let Some(sheet) = record.sheet(network) else {
        return Ok(None);
    };
    let mut reply = sheet_reply(&sheet);
    let file = write_sheet(svc, &reply)?;
    set(&mut reply, "file", json!(file));
    Ok(Some(reply))
}

/// Write a sheet reply's text to `vault-sheets/<file_name>` in the wallet directory; its path.
/// `None` on a host with no wallet directory (the browser wallet), whose page has the person save
/// the sheet before it goes on.
#[cfg(feature = "native")]
fn write_sheet(svc: &dyn Host, reply: &Value) -> Result<Option<String>, RpcError> {
    let dir = svc.dir();
    if !dir.is_dir() {
        return Ok(None);
    }
    let (Some(name), Some(text)) = (reply["file_name"].as_str(), reply["text"].as_str()) else {
        return Ok(None);
    };
    let folder = dir.join("vault-sheets");
    let path = folder.join(name);
    write_sheet_file(&folder, name, text).map_err(|e| {
        wallet_err(&WalletError::Invalid(format!(
            "the recovery sheet could not be written to {}: {e}; nothing was sent",
            path.display()
        )))
    })?;
    Ok(Some(path.display().to_string()))
}

/// Write `text` to `folder/name` as a new file, never through a link: the folder made with mode
/// 0700 and the file created with mode 0600 on Unix (an existing folder keeps its mode), opened
/// with `O_CREAT | O_EXCL` (and `O_NOFOLLOW` on Unix). A file already at that path is accepted
/// only when it holds exactly `text` (the same sheet, written before); anything else there is
/// refused and left as it is.
#[cfg(feature = "native")]
fn write_sheet_file(folder: &std::path::Path, name: &str, text: &str) -> std::io::Result<()> {
    use std::io::{ErrorKind, Read, Write};
    let path = folder.join(name);
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(folder)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    match options.open(&path) {
        Ok(mut f) => {
            let written = f.write_all(text.as_bytes()).and_then(|()| f.sync_all());
            if written.is_err() {
                // Only the file made here, so that a second attempt does not find half a sheet.
                let _ = std::fs::remove_file(&path);
            }
            written
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let mut read = std::fs::OpenOptions::new();
            read.read(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::custom_flags(&mut read, libc::O_NOFOLLOW);
            let mut there = Vec::new();
            // One byte more than the sheet is enough to tell a longer file apart.
            let limit = u64::try_from(text.len())
                .unwrap_or(u64::MAX)
                .saturating_add(1);
            read.open(&path)?.take(limit).read_to_end(&mut there)?;
            if there == text.as_bytes() {
                Ok(())
            } else {
                Err(std::io::Error::new(
                    ErrorKind::AlreadyExists,
                    "a different file is already there (it was left as it is)",
                ))
            }
        }
        Err(e) => Err(e),
    }
}

#[cfg(not(feature = "native"))]
#[allow(clippy::unnecessary_wraps)] // the same signature as the native one
fn write_sheet(_svc: &dyn Host, _reply: &Value) -> Result<Option<String>, RpcError> {
    Ok(None)
}

fn action_param(p: &Params<'_>) -> Result<VaultAction, RpcError> {
    let s = p.str(1, "action")?;
    VaultAction::from_name(s).ok_or_else(|| {
        RpcError::new(
            INVALID_PARAMETER,
            format!("action must be \"close\", \"renew\" or \"claim\", not {s:?}"),
        )
    })
}

/// `spendvault` (`vault`, `action` `close` | `renew` | `claim`, `address`?, `fee_rate`?,
/// `dry_run`? default true): a dry run shows what the spend takes and pays; a run signs and sends
/// it. A watch-only wallet's run returns the unsigned PSLT for the owner's wallet to sign.
pub(super) fn spend(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let root = root_param(p, 0)?;
    let action = action_param(p)?;
    let dest = match p.opt_str(2, "address")? {
        Some(a) if !a.is_empty() => Some(address(svc, a)?),
        _ => None,
    };
    let rate = fee_rate(svc, p.opt_u64(3, "fee_rate")?);
    let dry_run = p.opt_bool(4, "dry_run")?.unwrap_or(true);
    let wallet = required(svc)?;
    let plan_json = |plan: &ltr_wallet::VaultSpend| {
        let mut v = json!({
            "action": plan.action.name(),
            "vault": hex::encode(root.as_bytes()),
            "coins": plan.coins.len(),
            "coins_left": plan.left,
            "coins_uneconomic": plan.uneconomic,
            "destination": plan.destination.to_string(),
            "fee_rate": rate,
        });
        put_amount(&mut v, "total", plan.total);
        put_amount(&mut v, "fee", plan.fee);
        put_amount(&mut v, "amount", plan.amount);
        v
    };
    if dry_run {
        let mut g = lock(&wallet);
        let s = g
            .vault_spend(&root, action, dest, rate)
            .map_err(|e| wallet_err(&e))?;
        let mut v = plan_json(&s);
        set(&mut v, "dry_run", json!(true));
        return Ok(v);
    }
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (tx, mut v) = {
        let mut g = lock(&wallet);
        refuse_unlocked_elsewhere(&mut g, own)?;
        let mut s = g
            .vault_spend(&root, action, dest, rate)
            .map_err(|e| wallet_err(&e))?;
        let mut v = plan_json(&s);
        set(&mut v, "dry_run", json!(false));
        if g.kind() == WalletKind::WatchOnly {
            set(&mut v, "pslt", json!(s.pslt.to_base64()));
            set(&mut v, "complete", json!(false));
            return Ok(v);
        }
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        g.sign_pslt(&mut s.pslt).map_err(|e| wallet_err(&e))?;
        (s.pslt.finalize().map_err(|e| wallet_err(&e))?, v)
    };
    let txid = broadcast(svc, &wallet, &tx)?;
    set(&mut v, "txid", json!(txid.to_string()));
    set(&mut v, "complete", json!(true));
    Ok(v)
}

/// The reply that carries a sheet: the sheet, its text for a file, a file name, the address and
/// the keys' fingerprints.
fn sheet_reply(sheet: &VaultSheet) -> Value {
    let v = sheet.to_json();
    let text = serde_json::to_string_pretty(&v).unwrap_or_default();
    let root = sheet.root();
    json!({
        "sheet": v,
        "text": text,
        // The whole root (the vault id): two vaults never share a file name.
        "file_name": format!(
            "lataris-vault-{}-{}.json",
            sheet.network.name(),
            hex::encode(root.as_bytes())
        ),
        "address": treevault::address_of(&root, sheet.network).map(|a| a.to_string()),
        "owner_fingerprint": sheet.owner_key().map(treevault::fingerprint),
        "recovery_fingerprint": sheet.recovery_key().map(treevault::fingerprint),
        "checksum": sheet.checksum(),
    })
}

/// `getvaultsheet` (`vault`): the vault's recovery sheet.
pub(super) fn sheet(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let root = root_param(p, 0)?;
    let w = required(svc)?;
    let mut g = lock(&w);
    refuse_unlocked_elsewhere(&mut g, own)?;
    let sheet = g.vault_sheet(&root).map_err(|e| wallet_err(&e))?;
    Ok(sheet_reply(&sheet))
}

/// `importvaultsheet` (`sheet`: the sheet, as JSON or as its text): the recovery key's holder,
/// the owner after a restore from the words, or a watch-only wallet takes the vault in. When the
/// vault's coins may be in blocks already scanned, the wallet scans again from the sheet's height
/// (`rescan_from`).
pub(super) fn import(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let given = p
        .get(0, "sheet")
        .ok_or_else(|| RpcError::new(INVALID_PARAMETER, "sheet is required"))?;
    let parsed;
    let v = match given {
        Value::String(text) => {
            parsed = serde_json::from_str::<Value>(text).map_err(|_| {
                wallet_err(&WalletError::reasoned(
                    "vault_sheet_invalid",
                    "this is not a valid vault sheet: it is not JSON",
                ))
            })?;
            &parsed
        }
        other => other,
    };
    let network = svc.network();
    let sheet = VaultSheet::from_json(v, network).map_err(|e| wallet_err(&e))?;
    let w = required(svc)?;
    let reply = {
        let mut g = lock(&w);
        refuse_unlocked_elsewhere(&mut g, own)?;
        let (record, rescan) = g.import_vault_sheet(&sheet).map_err(|e| wallet_err(&e))?;
        json!({
            "vault": vault_json(&g, &record, network),
            "rescan_from": rescan,
        })
    };
    svc.wake();
    Ok(reply)
}

/// `getvaultrecoverykey` (`new`? default false): this wallet's recovery key, to give to the owner
/// of a vault this wallet may claim; the same one until `new`.
pub(super) fn recovery_key(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let fresh = p.opt_bool(0, "new")?.unwrap_or(false);
    let w = required(svc)?;
    let mut g = lock(&w);
    refuse_unlocked_elsewhere(&mut g, own)?;
    let (text, index, pk) = g.vault_recovery_key(fresh).map_err(|e| wallet_err(&e))?;
    Ok(json!({
        "key": text,
        "index": index,
        "fingerprint": treevault::fingerprint(&pk),
        "path": treevault::key_path_string(svc.network(), treevault::RECOVERY_CHAIN, index),
    }))
}

#[cfg(all(test, feature = "native"))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_sheet_file_is_new_private_and_never_replaced_by_another() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("vault-sheets");
        let name = "lataris-vault-regtest-ab.json";
        let path = folder.join(name);
        write_sheet_file(&folder, name, "sheet A").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sheet A");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&folder), 0o700, "the folder");
            assert_eq!(mode(&path), 0o600, "the file");
        }
        // The same sheet again: done, nothing changed.
        write_sheet_file(&folder, name, "sheet A").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sheet A");
        // Another sheet under the same name: refused, the first one kept.
        let e = write_sheet_file(&folder, name, "sheet B").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sheet A");
    }

    #[cfg(unix)]
    #[test]
    fn a_sheet_file_never_follows_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("vault-sheets");
        std::fs::create_dir(&folder).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, "not a sheet").unwrap();
        std::os::unix::fs::symlink(&elsewhere, folder.join("a.json")).unwrap();
        assert!(write_sheet_file(&folder, "a.json", "sheet").is_err());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "not a sheet");
        // A link to nothing: nothing is made where it points.
        let missing = dir.path().join("missing");
        std::os::unix::fs::symlink(&missing, folder.join("b.json")).unwrap();
        assert!(write_sheet_file(&folder, "b.json", "sheet").is_err());
        assert!(!missing.exists());
    }
}
