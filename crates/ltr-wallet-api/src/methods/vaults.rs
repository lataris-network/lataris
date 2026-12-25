//! Vaults ([WAL-15], docs/WALLET.md "Vaults"): `getvaultinfo`, `createvault`, `spendvault`,
//! `getvaultsheet`, `importvaultsheet` and `getvaultrecoverykey`. Open on regtest and the
//! testnet; on main every one is refused while [`ltr_wallet::treevault::VAULTS_ON_MAIN`] is off
//! (`getvaultinfo` says so in `available` and `reason`). `getvaultinfo`, `createvault` and
//! `getvaultrecoverykey` carry `notice` ([`treevault::VAULT_NOTICE`]) and `notice_code`
//! ([`treevault::VAULT_NOTICE_CODE`]): what a person is told before a vault is made.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use ltr_json::ClientError;
use ltr_json::error::{INVALID_PARAMETER, MISC_ERROR, RpcError};
use ltr_json::json::{put_amount, set};
use ltr_primitives::{Amount, Network, Transaction, Txid};
use ltr_wallet::treevault::{
    self, Hash256, PublicKey, VaultKind, VaultRecord, VaultRole, VaultSheet,
};
use ltr_wallet::{
    Evicted, FeeLimits, VaultAction, VaultScan, VaultSpend, VaultSpendOptions, Wallet, WalletError,
    WalletKind,
};
use serde_json::{Value, json};

use super::{
    NotSent, Params, PaymentRequest, R, address, blocks_missing, broadcast, broadcast_or_why,
    fee_rate, lock, node_err, refuse_unlocked_elsewhere, required, wallet_err,
};
use crate::host::{Host, UnlockOrigin};

/// One vault as the methods describe it.
fn vault_json(g: &Wallet, r: &VaultRecord, network: Network) -> Value {
    let s = g.vault_state(r);
    let tip = g.followed_tip().unwrap_or(0);
    let waiting = g.vault_waiting_spends(r);
    let state = if s.coins == 0 {
        if s.spend_pending {
            // Its close or its claim is sent, and no block has it yet, whether or not this wallet
            // may replace it.
            "pending"
        } else if s.funded {
            "closed"
        } else if s.funding_dropped {
            "funding_dropped"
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
                    .then(|| c.claimable_from(r.lock))
                    .flatten(),
                "matures_from": c.matures_from,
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
        // Spends that wait for a block: `spendvault` with `replace` can take their place.
        "pending_spends": waiting.iter().map(ToString::to_string).collect::<Vec<_>>(),
        // A spend of its coins waits for a block, whoever signed it.
        "spend_pending": s.spend_pending,
        // The holder of the recovery key is taking the coins (no block has the claim yet), or has
        // taken them.
        "claim_pending": s.claim_pending,
        "claimed_by_recovery_key": s.claimed,
        // The owner has taken coins out, in a block: what the recovery key took was not all of them.
        "closed_by_owner": s.closed_by_owner,
        // A block holds a payment into it. Until then nobody is to pay the address by hand: only the
        // wallet's own funding carries the memo a restore from the words finds the vault by.
        "funded": s.funded,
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
        ("claimed", s.claimed_total),
    ] {
        put_amount(&mut v, k, a);
    }
    v
}

/// The one-time vault scan ([`ltr_wallet::VaultScan`]) as `getwalletinfo` and `getvaultinfo` show
/// it; null until it is recorded.
pub(super) fn scan_json(g: &Wallet) -> Value {
    match g.vault_scan() {
        None => Value::Null,
        Some(VaultScan::Pending { from, next, end }) => json!({
            "state": "scanning",
            "from": from,
            "next": next,
            "end": end,
            "stopped_at": g.vault_scan_stopped_at(),
        }),
        Some(VaultScan::Done { from }) => json!({ "state": "done", "from": from }),
    }
}

/// `getvaultinfo`: whether vaults work here and why not, the block interval (for the approximate
/// times a page shows), and every vault.
pub(super) fn info(svc: &dyn Host) -> R {
    let w = required(svc)?;
    // Asked of the node before the wallet is held, and only where vaults are. A node that does not
    // answer has not said where the chain is.
    let open = lock(&w).check_vaults().is_ok();
    let behind = open && catching_up(svc, &w).unwrap_or(true);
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
    let rescanning = g.rescanning() || g.restore_scanning();
    let mut v = json!({
        "available": reason.is_none(),
        "reason": reason.as_ref().map(ToString::to_string),
        "reason_code": reason.as_ref().and_then(|e| match e {
            WalletError::Reasoned { reason, .. } => Some(*reason),
            _ => None,
        }),
        "network": network.name(),
        "main_switch": treevault::main_switch(),
        "notice": treevault::VAULT_NOTICE,
        "notice_code": treevault::VAULT_NOTICE_CODE,
        "block_seconds": ltr_consensus::params(network).target_spacing,
        "tip": g.synced_height(),
        // The wallet or its node is behind the chain, or the wallet reads blocks again: `tip` is not
        // the chain's, the coins may not all be found, and no date can be worked out from a height.
        "catching_up": behind || rescanning,
        // No new address meanwhile: a vault can be renewed, and closed to an address given.
        "rescanning": rescanning,
        // While it runs, and while it is stopped, coins may be missing from the vaults or be shown
        // that are already spent.
        "scan": scan_json(&g),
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

/// Refuse the terms of the other kind: left out in silence, they would make a vault other than the
/// one asked for (a recovery key given with `locked`, and nobody but the owner able to spend).
fn refuse_other_terms(p: &Params<'_>, kind: VaultKind) -> Result<(), RpcError> {
    let others: &[(usize, &str)] = match kind {
        VaultKind::Locked => &[(3, "delay_blocks"), (4, "recovery_key")],
        VaultKind::Recovery => &[(2, "unlock_height")],
    };
    for (i, name) in others {
        if p.get(*i, name).is_some() {
            return Err(RpcError::new(
                INVALID_PARAMETER,
                format!("a {} vault does not take {name}", kind.name()),
            ));
        }
    }
    Ok(())
}

/// How many blocks behind its node a wallet may be and still count as caught up.
const SYNC_SLACK: u32 = 3;

/// Whether the wallet or its node has not caught up with the network. A locked vault's height
/// stands for a date counted from the tip the wallet knows: far behind the chain it would be a
/// height that opens too early, or is already past.
fn catching_up(svc: &dyn Host, w: &Mutex<Wallet>) -> Result<bool, RpcError> {
    let connection = |e| node_err(ClientError::Connection(e));
    let tip = svc.node().tip_height().map_err(connection)?;
    let node = svc.node().caught_up().map_err(connection)?;
    let synced = lock(w).synced_height();
    Ok(!node || synced.is_none_or(|h| h.saturating_add(SYNC_SLACK) < tip))
}

fn not_synced() -> RpcError {
    wallet_err(&WalletError::reasoned(
        "wallet_not_synced",
        "the wallet or its node has not caught up with the network yet: no vault is made before \
         the current block is known",
    ))
}

/// What `createvault` is asked for.
struct Asked<'a> {
    kind: VaultKind,
    amount: Amount,
    /// `unlock_height` or `delay_blocks`.
    lock: u32,
    recovery: Option<PublicKey>,
    fee_rate: u64,
    label: &'a str,
}

impl<'a> Asked<'a> {
    fn parse(svc: &dyn Host, p: &Params<'a>) -> Result<Self, RpcError> {
        let kind = kind_param(p)?;
        let amount = p.amount(1, "amount")?;
        refuse_other_terms(p, kind)?;
        let lock = match kind {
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
        let recovery = match (kind, p.opt_str(4, "recovery_key")?) {
            (VaultKind::Recovery, Some(text)) => Some(
                treevault::decode_recovery_key(text, svc.network())
                    .map_err(|e| wallet_err(&e))?
                    .1,
            ),
            _ => None,
        };
        let label = p.opt_str(6, "label")?.unwrap_or_default();
        // As `set_vault_label` checks a name.
        ltr_wallet::payreq::check_text("label", label).map_err(|e| wallet_err(&e))?;
        Ok(Self {
            kind,
            amount,
            lock,
            recovery,
            fee_rate: fee_rate(svc, p.opt_u64(5, "fee_rate")?),
            label,
        })
    }

    /// The dry run: what the funding pays.
    fn plan(&self, svc: &dyn Host, w: &Mutex<Wallet>) -> R {
        // A node that is not there does not hold up a plan; the run asks again.
        if catching_up(svc, w).unwrap_or(false) {
            return Err(not_synced());
        }
        let mut g = lock(w);
        let pslt = g
            .plan_tree_vault(
                self.kind,
                self.amount,
                self.lock,
                self.recovery.as_ref(),
                self.fee_rate,
            )
            .map_err(|e| wallet_err(&e))?;
        let mut v = json!({
            "dry_run": true,
            "kind": self.kind.name(),
            "fee_rate": self.fee_rate,
            "tip": g.synced_height(),
            "recovery_fingerprint": self.recovery.as_ref().map(treevault::fingerprint),
            "notice": treevault::VAULT_NOTICE,
            "notice_code": treevault::VAULT_NOTICE_CODE,
        });
        put_amount(&mut v, "amount", self.amount);
        put_amount(&mut v, "fee", pslt.fee().unwrap_or(Amount::ZERO));
        Ok(v)
    }
}

/// `createvault` (`kind`, `amount`, `unlock_height` | `delay_blocks`, `recovery_key`?, `fee_rate`?,
/// `label`?, `dry_run`? default true, `request_id`?): a dry run shows the funding's fee; a run makes
/// the vault, keeps it, signs and sends the funding, and returns the vault and (recovery) its sheet.
/// Refused while the wallet or its node is behind the chain (`wallet_not_synced`). A vault whose
/// funding the node refused is forgotten; one whose funding may have been sent is kept, and the
/// answer says so (`vault_funding_unknown`). A `request_id` names this one vault: a repeat answers
/// with it (`repeated`), and never makes a second one. The id is echoed as `send` echoes its own.
pub(super) fn create(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let request = PaymentRequest::parse("createvault", p.0, 8)?;
    let answer = create_vault(svc, p, own, request.as_ref());
    match &request {
        Some(r) => r.echo(answer),
        None => answer,
    }
}

fn create_vault(
    svc: &dyn Host,
    p: &Params<'_>,
    own: Option<&UnlockOrigin>,
    request: Option<&PaymentRequest>,
) -> R {
    let asked = Asked::parse(svc, p)?;
    let dry_run = p.opt_bool(7, "dry_run")?.unwrap_or(true);
    let w = required(svc)?;
    lock(&w).check_vaults().map_err(|e| wallet_err(&e))?;
    if dry_run {
        return asked.plan(svc, &w);
    }
    let network = svc.network();
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(r) = request
        && let Some(v) = repeated(svc, &w, r)?
    {
        return Ok(v);
    }
    // A node that is not there is found out before a vault is kept and its sheet written.
    if catching_up(svc, &w)? {
        return Err(not_synced());
    }
    let (tx, record, address, fee, sheet) = {
        let mut g = lock(&w);
        refuse_unlocked_elsewhere(&mut g, own)?;
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        let mut new = g
            .create_tree_vault(
                asked.kind,
                asked.amount,
                asked.lock,
                asked.recovery,
                asked.fee_rate,
            )
            .map_err(|e| wallet_err(&e))?;
        asked.label.clone_into(&mut new.record.label);
        let fee = new.pslt.fee().unwrap_or(Amount::ZERO);
        g.sign_pslt(&mut new.pslt).map_err(|e| wallet_err(&e))?;
        let tx = new.pslt.finalize().map_err(|e| wallet_err(&e))?;
        // Kept before anything is sent: the scan knows the vault's coin when it sees it.
        g.save_vault(&new.record).map_err(|e| wallet_err(&e))?;
        // A recovery vault's sheet is written before anything is sent: nothing is funded that the
        // recovery key's holder could not find.
        let sheet = if asked.kind == VaultKind::Recovery {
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
        // The funding too, under the caller's id: a repeat finds it and sends the same one again.
        if let Some(r) = request
            && let Err(e) = r.record(&mut g, &tx)
        {
            let _ = g.forget_unfunded_vault(&new.record.root);
            return Err(e);
        }
        (tx, new.record, new.address, fee, sheet)
    };
    let txid = broadcast_or_why(svc, &w, &tx)
        .map_err(|e| not_funded(svc, &w, &record, &tx, request, e))?;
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

/// The vault already made under `request`, as the first call answered it, with `repeated` and the
/// `status` of its funding; `None` if the id is new. The funding goes to the node again if no block
/// has it yet ([`PaymentRequest::repeat`]): the same transaction, never another.
fn repeated(
    svc: &dyn Host,
    w: &Mutex<Wallet>,
    request: &PaymentRequest,
) -> Result<Option<Value>, RpcError> {
    let Some(mut v) = request.repeat(svc, w)? else {
        return Ok(None);
    };
    let network = svc.network();
    let g = lock(w);
    let made = v
        .get("txid")
        .and_then(Value::as_str)
        .and_then(|t| t.parse::<Txid>().ok())
        .and_then(|t| g.transaction(&t))
        .and_then(|t| g.vault_funded_by(&t.tx))
        .cloned();
    set(&mut v, "dry_run", json!(false));
    if let Some(r) = made {
        set(
            &mut v,
            "address",
            json!(treevault::address_of(&r.root, network).map(|a| a.to_string())),
        );
        set(&mut v, "vault", vault_json(&g, &r, network));
        // The sheet is in the answer even when its file cannot be written now.
        if r.kind == VaultKind::Recovery
            && let Some(sheet) = r.sheet(network)
        {
            let written = recovery_sheet(svc, &r, network).ok().flatten();
            set(
                &mut v,
                "sheet",
                written.unwrap_or_else(|| sheet_reply(&sheet)),
            );
        }
    }
    Ok(Some(v))
}

/// What becomes of the vault `record` when sending its funding `tx` did not end well, and what the
/// caller is told: a vault whose funding the node refused is forgotten, any other is kept.
fn not_funded(
    svc: &dyn Host,
    w: &Mutex<Wallet>,
    record: &VaultRecord,
    tx: &Transaction,
    request: Option<&PaymentRequest>,
    why: NotSent,
) -> RpcError {
    let e = match why {
        NotSent::Refused(e) => {
            // Never sent: the vault holds nothing, so it goes again.
            let mut g = lock(w);
            let _ = match request {
                Some(r) => g.forget_refused_vault(&record.root, &tx.txid(), r.id()),
                None => g.forget_unfunded_vault(&record.root).map(|_| ()),
            };
            return e;
        }
        NotSent::Unknown(e) => e,
    };
    // It may hold the coins by now: the vault stays, with its recovery leaf and its sheet, which
    // the words alone do not bring back.
    svc.wake();
    let id = hex::encode(record.root.as_bytes());
    RpcError::new(
        MISC_ERROR,
        format!(
            "the payment into the vault may or may not have been sent ({}); the vault {id} is \
             kept: check its state before you make another one",
            e.message,
        ),
    )
    .with_reason("vault_funding_unknown")
    .with_data("vault", json!(id))
    .with_data("txid", json!(tx.txid().to_string()))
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

/// What the node says of the spends of the vault `root` that can be replaced: what each evicts with
/// it. Asked for without holding the wallet.
fn evicted(svc: &dyn Host, w: &Mutex<Wallet>, root: &Hash256) -> HashMap<Txid, Evicted> {
    let waits = {
        let g = lock(w);
        g.vault(root)
            .map_or_else(Vec::new, |r| g.vault_waiting_spends(r))
    };
    waits
        .into_iter()
        .filter_map(|t| svc.node().evicted(&t).map(|e| (t, e)))
        .collect()
}

/// What a person agreed to in a dry run of `spendvault`.
struct Agreed {
    /// The most it may pay (`confirmed_fee`).
    fee: Option<Amount>,
    /// The least it must take (`confirmed_total`).
    total: Option<Amount>,
}

impl Agreed {
    /// The spend as it is now, or why it is no longer the one that was agreed to. Between the two,
    /// the holder of the recovery key can claim a coin: a renewal of the rest is not what was shown.
    /// `waits`: a spend of the vault waits, and this one does not take its place.
    fn check(
        &self,
        now: Result<VaultSpend, WalletError>,
        waits: bool,
    ) -> Result<VaultSpend, WalletError> {
        let changed = |total: Amount| {
            WalletError::reasoned(
                "vault_spend_changed",
                format!(
                    "the vault's coins are not those of the dry run: a payment out of it waits for \
                     a block, or fewer coins are left ({total} LTR); nothing was sent"
                ),
            )
            .with_arg("total_units", total.units())
        };
        let s = match (now, self.total) {
            (Err(e), Some(_)) if fewer_coins(&e) => return Err(changed(Amount::ZERO)),
            (now, _) => now?,
        };
        if self.total.is_some_and(|shown| waits || s.total < shown) {
            return Err(changed(s.total));
        }
        if self.fee.is_some_and(|shown| s.fee > shown) {
            return Err(WalletError::reasoned(
                "vault_fee_rose",
                format!(
                    "the fee is now {} LTR, more than the one confirmed: nothing was sent",
                    s.fee
                ),
            )
            .with_arg("fee_units", s.fee.units()));
        }
        Ok(s)
    }
}

/// Whether `e` says that there is nothing, or too little, to spend now.
fn fewer_coins(e: &WalletError) -> bool {
    matches!(
        e,
        WalletError::Reasoned {
            reason: "vault_empty"
                | "vault_unconfirmed"
                | "vault_coins_immature"
                | "vault_not_claimable_yet"
                | "tx_already_confirmed"
                | "amount_below_dust",
            ..
        }
    )
}

/// `spendvault` (`vault`, `action` `close` | `renew` | `claim`, `address`?, `fee_rate`?,
/// `dry_run`? default true, `replace`? default false, `allow_high_fee`? default false,
/// `confirmed_fee`?, `confirmed_total`?): a dry run shows what the spend takes and pays; a run signs
/// and sends it. With `replace` it takes the place of the vault's spends that wait for a block, at a
/// higher fee; what one replacement cannot answer is counted (`claims_left`, `coins_left`), and the
/// same call again goes on with it. The wallet's fee cap is checked in both; `allow_high_fee` lifts
/// it, and a run then needs `confirmed_fee`: whoever claims a vault decides what outbidding the
/// claim costs. A run whose fee is higher than `confirmed_fee`, the fee a person agreed to, is
/// refused (`vault_fee_rose`), and so is one that takes less than `confirmed_total`, or leaves a
/// spend waiting that the dry run did not know of (`vault_spend_changed`). A watch-only wallet's run
/// returns the unsigned PSLT for the owner's wallet to sign.
pub(super) fn spend(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let root = root_param(p, 0)?;
    let action = action_param(p)?;
    let dest = match p.opt_str(2, "address")? {
        Some(a) if !a.is_empty() => Some(address(svc, a)?),
        _ => None,
    };
    let rate = fee_rate(svc, p.opt_u64(3, "fee_rate")?);
    let dry_run = p.opt_bool(4, "dry_run")?.unwrap_or(true);
    let replace = p.opt_bool(5, "replace")?.unwrap_or(false);
    let allow_high_fee = p.opt_bool(6, "allow_high_fee")?.unwrap_or(false);
    let amount = |i, name| {
        p.get(i, name)
            .map(|v| super::parse_amount(v, name))
            .transpose()
    };
    let agreed = Agreed {
        fee: amount(7, "confirmed_fee")?,
        total: amount(8, "confirmed_total")?,
    };
    if allow_high_fee && !dry_run && agreed.fee.is_none() {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "allow_high_fee needs confirmed_fee: the highest fee to pay, from the dry run",
        ));
    }
    let wallet = required(svc)?;
    let options = || VaultSpendOptions {
        replace,
        limits: (!allow_high_fee).then(FeeLimits::default),
        evicted: if replace {
            evicted(svc, &wallet, &root)
        } else {
            HashMap::new()
        },
    };
    let plan_json = |plan: &VaultSpend| {
        let mut v = json!({
            "action": plan.action.name(),
            "vault": hex::encode(root.as_bytes()),
            "coins": plan.coins.len(),
            "coins_left": plan.left,
            "claims_left": plan.claims_left,
            "claims_too_dear": plan.claims_too_dear,
            "coins_uneconomic": plan.uneconomic,
            "coins_immature": plan.immature,
            "replaces": plan.replaces.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "destination": plan.destination.to_string(),
            "fee_rate": plan.fee_rate,
            // What a run is sent with to come to the same: a replacement may raise the rate.
            "asked_fee_rate": rate,
            "replace": replace,
        });
        put_amount(&mut v, "total", plan.total);
        put_amount(&mut v, "fee", plan.fee);
        put_amount(&mut v, "amount", plan.amount);
        v
    };
    if dry_run {
        let options = options();
        let mut g = lock(&wallet);
        let s = g
            .vault_spend_with(&root, action, dest, rate, &options)
            .map_err(|e| wallet_err(&e))?;
        let mut v = plan_json(&s);
        set(&mut v, "dry_run", json!(true));
        return Ok(v);
    }
    let _one_at_a_time = svc
        .send_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let options = options();
    let (tx, mut v) = {
        let mut g = lock(&wallet);
        refuse_unlocked_elsewhere(&mut g, own)?;
        let now = g.vault_spend_with(&root, action, dest, rate, &options);
        let waits = !replace
            && g.vault(&root)
                .is_some_and(|r| !g.vault_waiting_spends(r).is_empty());
        let mut s = agreed.check(now, waits).map_err(|e| wallet_err(&e))?;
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
        g.sign_pslt_with(&mut s.pslt, allow_high_fee)
            .map_err(|e| wallet_err(&e))?;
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

/// Whether the import of a sheet that reads `blocks` blocks again, from block `from` on, is asked
/// about first: when they are many, or, with a block already `confirmed`, when it reads from below it.
fn asks_first(from: u32, blocks: u32, confirmed: Option<u32>) -> bool {
    confirmed.map_or(blocks > treevault::SHEET_SCAN_UNASKED, |c| from < c)
}

/// `importvaultsheet` (`sheet`: the sheet, as JSON or as its text; `dry_run`? default false;
/// `confirmed_from`?): the recovery key's holder, the owner after a restore from the words, or a
/// watch-only wallet takes the vault in. When the vault's coins may be in blocks already scanned, the
/// wallet scans again from a day of blocks below the sheet's height (`rescan_from`), once the node
/// has said that it still has that block: without it nothing is changed (`blocks_missing`). Both
/// answers give the sheet's whole check code, and say when the sheet has only the short one of an
/// earlier version (`checksum`, `short_checksum`). A dry
/// run changes nothing and says from which block on and how many blocks that is, and whether it has
/// to be confirmed (`confirm`): a run that reads more than [`treevault::SHEET_SCAN_UNASKED`] blocks
/// again is refused (`vault_sheet_reads_far`) unless `confirmed_from` names that first block.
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
    let dry_run = p.opt_bool(1, "dry_run")?.unwrap_or(false);
    let confirmed = p
        .opt_u64(2, "confirmed_from")?
        .map(|h| u32::try_from(h).unwrap_or(u32::MAX));
    let network = svc.network();
    let sheet = VaultSheet::from_json(v, network).map_err(|e| wallet_err(&e))?;
    let (checksum, short) = (sheet.checksum(), VaultSheet::has_short_check(v));
    let w = required(svc)?;
    // First whether this wallet can have vaults at all: no block is asked for otherwise.
    lock(&w).check_vaults().map_err(|e| wallet_err(&e))?;
    let from = lock(&w).sheet_looks_from(&sheet);
    if let Some(from) = from {
        let there = svc
            .node()
            .has_block(from)
            .map_err(|e| node_err(ClientError::Connection(e)))?;
        if !there {
            return Err(blocks_missing(from));
        }
    }
    if dry_run {
        let g = lock(&w);
        let again = g.sheet_reads_again(&sheet);
        return Ok(json!({
            "dry_run": true,
            "vault_id": hex::encode(sheet.root().as_bytes()),
            "known": g.vault(&sheet.root()).is_some(),
            "rescan_from": again.map(|(from, _)| from),
            "rescan_blocks": again.map_or(0, |(_, blocks)| blocks),
            "confirm": again.is_some_and(|(from, blocks)| asks_first(from, blocks, confirmed)),
            "checksum": checksum,
            "short_checksum": short,
        }));
    }
    let mut done = Err(RpcError::internal("the sheet was not taken in"));
    svc.change_watched(&w, &mut |g| done = take_sheet(g, &sheet, confirmed, own));
    let (vault, rescan) = done?;
    Ok(json!({
        "dry_run": false,
        "vault": vault,
        "rescan_from": rescan,
        "checksum": checksum,
        "short_checksum": short,
    }))
}

/// Take `sheet` into `g`: the vault as the page shows it, and the block the wallet reads again from.
/// Refused before anything changes where it reads many blocks again and `confirmed` does not say so.
fn take_sheet(
    g: &mut Wallet,
    sheet: &VaultSheet,
    confirmed: Option<u32>,
    own: Option<&UnlockOrigin>,
) -> Result<(Value, Option<u32>), RpcError> {
    refuse_unlocked_elsewhere(g, own)?;
    let again = g.sheet_reads_again(sheet);
    if let Some((from, blocks)) = again.filter(|(f, b)| asks_first(*f, *b, confirmed)) {
        return Err(wallet_err(
            &WalletError::reasoned(
                "vault_sheet_reads_far",
                format!(
                    "for this sheet the wallet reads {blocks} blocks again, from block {from} on: \
                     call again with confirmed_from {from} to do so; nothing was changed"
                ),
            )
            .with_arg("height", u64::from(from))
            .with_arg("blocks", u64::from(blocks)),
        ));
    }
    let (record, rescan) = g.import_vault_sheet(sheet).map_err(|e| wallet_err(&e))?;
    Ok((vault_json(g, &record, g.network()), rescan))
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
        "notice": treevault::VAULT_NOTICE,
        "notice_code": treevault::VAULT_NOTICE_CODE,
    }))
}

#[cfg(all(test, feature = "native"))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_sheet_that_reads_many_blocks_again_is_asked_about_first() {
        // covers: [WAL-15]
        let most = treevault::SHEET_SCAN_UNASKED;
        assert!(!asks_first(90_000, most, None));
        assert!(asks_first(90_000, most + 1, None));
        // Confirmed from a block on, however many they are, and not from below it.
        assert!(!asks_first(90_000, most + 1, Some(90_000)));
        assert!(!asks_first(90_001, most + 1, Some(90_000)));
        assert!(asks_first(89_999, 1, Some(90_000)));
    }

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
