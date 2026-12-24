//! Taking a shared wallet made from a wrong setup away ([`Wallet::set_unused_multisig_aside`]).

use std::fs;
use std::path::{Path, PathBuf};

use super::home::{self, SECRETS_FILE};
use super::{Batch, DB_FILE, DEFAULT_WATCH_EXPORT, TAKEN_KEYS_META, Wallet, now};
use crate::cosigner::{self, CosignerKeysState};
use crate::error::{Result, WalletError};
use crate::store::Store;

/// How the database of a wallet set aside is named: this, the time, and `.redb`.
const REMOVED: &str = "wallet-removed-";

impl Wallet {
    /// Take a shared wallet made from a wrong setup out of its directory: its cosigner's keys wait
    /// again for their shared wallet, as before it was made ([`crate::cosigner`]: the same words,
    /// under the same `password`, and the same bundle), and its own files stay beside them under
    /// another name, which is returned (`wallet-removed-<time>.redb`, with its `.ltw`). Nothing is
    /// deleted, and words that nobody showed they hold still count as unchecked.
    ///
    /// Only a wallet that no payment ever reached (`wallet_has_history`), and only once its scan is
    /// done (`wallet_not_synced`; that it is at the node's tip is the caller's to check). This
    /// wallet is closed then: it refuses every read and write. After a refusal it is as it was.
    pub fn set_unused_multisig_aside(&mut self, password: &str) -> Result<PathBuf> {
        if self.is_db_sealed() {
            return Err(WalletError::DbLocked);
        }
        let own = self
            .own_slot
            .and_then(|slot| self.multisig.as_ref()?.cosigners.get(slot))
            .ok_or_else(|| {
                WalletError::reasoned(
                    "not_multisig",
                    "only a cosigner's shared (multisig) wallet is set aside",
                )
            })?;
        let [receive, _] = own;
        let count = u32::try_from(receive.len())
            .unwrap_or(u32::MAX)
            .min(DEFAULT_WATCH_EXPORT);
        if !self.txs.is_empty() {
            return Err(WalletError::reasoned(
                "wallet_has_history",
                "a payment has reached this wallet: it is not set aside",
            ));
        }
        if self.rescanning() || self.restore_scanning() {
            return Err(WalletError::reasoned(
                "wallet_not_synced",
                "the wallet has not finished its scan: a payment may still be found",
            ));
        }
        let secrets = self.read_secrets(password)?;
        self.check_secrets_kind(&secrets)?;
        let words = secrets.mnemonic()?;
        let sealed = cosigner::seal_keys(
            self.network(),
            (&words, &secrets.passphrase),
            password,
            self.options.kdf,
        )?;
        let unchecked = self.unchecked_since_create();
        self.make_way(&sealed, CosignerKeysState { count, unchecked })
    }

    /// Put the `sealed` cosigner keys in the directory, then move the wallet's files out of the way.
    /// The wallet notes the key file first ([`Wallet::remove_taken_keys`]): where a stop leaves both,
    /// the wallet still holds the words, and the file is removed when it opens. A stop between the
    /// two files is finished at the next start ([`finish`]).
    fn make_way(&mut self, sealed: &[u8], state: CosignerKeysState) -> Result<PathBuf> {
        let dir = self.dir_path()?;
        let _creating = home::lock_creation(&dir)?;
        if cosigner::cosigner_keys_exist(&dir) {
            return Err(WalletError::reasoned(
                "multisig_keys_exist",
                "other cosigner keys wait here for their shared wallet",
            ));
        }
        let (db, words) = free_names(&dir)?;
        let id = cosigner::sealed_id(sealed);
        let mut batch = Batch::default();
        batch.meta.push((TAKEN_KEYS_META.into(), id.to_vec()));
        self.store.commit(&batch)?;
        self.taken_keys = Some(id);
        if let Err(e) = cosigner::put_keys(&dir, sealed, state) {
            let _ = cosigner::remove_cosigner_keys(&dir);
            return Err(e);
        }
        // Closed for the rename: Windows refuses to rename a file somebody holds open.
        let keys = self.store.keys();
        self.store = Store::closed("this shared wallet was set aside".into());
        let moved = fs::rename(dir.join(DB_FILE), &db).and_then(|()| {
            fs::rename(dir.join(SECRETS_FILE), &words)
                .inspect_err(|_| drop(fs::rename(&db, dir.join(DB_FILE))))
        });
        if let Err(e) = moved {
            self.reopen_db(keys)?;
            cosigner::remove_cosigner_keys(&dir)?;
            return Err(e.into());
        }
        self.unlocked = None;
        home::sync_dir(&dir)?;
        tracing::info!(file = %db.display(), "a shared wallet no payment reached was set aside: its cosigner keys wait again");
        Ok(db)
    }
}

/// Finish a [`Wallet::set_unused_multisig_aside`] in `dir` that stopped between its two files: the
/// `wallet.ltw` whose database already has its new name follows it. Whether it did.
pub(super) fn finish(dir: &Path) -> Result<bool> {
    let words = dir.join(SECRETS_FILE);
    if !cosigner::cosigner_keys_exist(dir) || !words.exists() {
        return Ok(false);
    }
    let _creating = home::lock_creation(dir)?;
    let mut alone = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let removed = path.extension().is_some_and(|e| e == "redb")
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(REMOVED));
        if removed && fs::symlink_metadata(path.with_extension("ltw")).is_err() {
            alone.push(path);
        }
    }
    let [db] = alone.as_slice() else {
        return Ok(false);
    };
    if dir.join(DB_FILE).exists() {
        return Ok(false);
    }
    fs::rename(&words, db.with_extension("ltw"))?;
    home::sync_dir(dir)?;
    tracing::warn!(file = %db.display(), "finished setting a shared wallet aside that was cut short");
    Ok(true)
}

/// Names no file has yet for the database and the secrets file of a wallet set aside.
fn free_names(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let now = now();
    let free = |p: &Path| fs::symlink_metadata(p).is_err();
    (0..1_000_u32)
        .map(|n| match n {
            0 => dir.join(format!("{REMOVED}{now}.redb")),
            n => dir.join(format!("{REMOVED}{now}-{n}.redb")),
        })
        .map(|db| {
            let words = db.with_extension("ltw");
            (db, words)
        })
        .find(|(db, words)| free(db) && free(words))
        .ok_or_else(|| WalletError::File("no free name".into()))
}
