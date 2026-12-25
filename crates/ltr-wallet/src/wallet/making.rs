//! The files of a new wallet, HD, watch-only or shared, written in an order that leaves nothing
//! half made that looks like a wallet or hides one, wherever it stops:
//!
//! 1. the wallet's complete database, under a name of its own ([`DB_NEW_FILE`]), with the SHA-256
//!    of the `wallet.ltw` it belongs to;
//! 2. `wallet.ltw`, the recovery words sealed under the password ([`home::create_private`]);
//! 3. the rename of the database to [`DB_FILE`], which makes the wallet.
//!
//! A stop before the second step leaves no wallet and no words, one after it a wallet that
//! [`Wallet::finish_creation`] puts in its place at the next start.
//!
//! Earlier releases wrote an HD wallet's `wallet.ltw` first and filled `wallet.redb` in place, so a
//! stop could leave a `wallet.ltw` without a database, or with an empty one. That file is never
//! removed or written over: its own words and password make the wallet beside it
//! ([`NewKeys::left_at`]), and anything else is refused, saying so ([`unfinished`]).

use std::path::Path;

use zeroize::Zeroizing;

use super::home::{self, SECRETS_FILE};
use super::{DB_FILE, DB_NEW_FILE, Wallet, WalletOptions, aside, now, sealed};
use crate::cosigner::{cosigner_keys_exist, sealed_id};
use crate::error::{Result, WalletError};
use crate::file::{self, Secrets};
use crate::mnemonic::Mnemonic;
use crate::perms;
use crate::store::Store;
use ltr_primitives::Network;

/// The words a new wallet is made from, and what its `wallet.ltw` says with them.
pub(super) struct NewKeys<'a> {
    pub(super) network: Network,
    pub(super) password: &'a str,
    pub(super) mnemonic: &'a Mnemonic,
    pub(super) passphrase: &'a str,
    /// `hd` or `multisig`.
    pub(super) kind: &'static str,
    pub(super) options: WalletOptions,
}

/// The `wallet.ltw` of a wallet being made.
pub(super) struct KeyFile {
    /// Its SHA-256, recorded in the wallet's new database.
    id: [u8; 32],
    /// Whether the database is encrypted ([WAL-13]).
    db_encrypted: bool,
    /// Its contents, not written yet; `None` for a file that is there already and stays as it is.
    contents: Option<Vec<u8>>,
}

impl NewKeys<'_> {
    /// A new `wallet.ltw` for these words.
    pub(super) fn seal(&self) -> Result<KeyFile> {
        let mut secrets = Secrets::new(self.network, self.mnemonic, self.passphrase, now());
        secrets.db_encrypted = Some(self.options.encrypt_db);
        secrets.kind = Some(self.kind.into());
        let contents = file::seal(&secrets, self.password, self.options.kdf)?;
        Ok(KeyFile {
            id: sealed_id(&contents),
            db_encrypted: self.options.encrypt_db,
            contents: Some(contents),
        })
    }

    /// The `wallet.ltw` at `path`, if it is the one of this very wallet: it opens with the password
    /// and holds the same words. A database it says is encrypted is made encrypted.
    fn left_at(&self, path: &Path) -> Result<Option<KeyFile>> {
        if !is_filled(path) {
            return Ok(None);
        }
        let contents = Zeroizing::new(std::fs::read(path)?);
        let floor = self.network != Network::Regtest && !self.options.allow_weak_kdf;
        let Ok(s) = file::open_checked(&contents, self.password, floor) else {
            return Ok(None);
        };
        // A file from before the kind was kept is an HD wallet's or a cosigner's: only the first is
        // taken as it is.
        let same = s.kind.as_deref().unwrap_or("hd") == self.kind
            && s.network == self.network.name()
            && *s.passphrase == *self.passphrase
            && s.mnemonic()
                .is_ok_and(|m| m.phrase() == self.mnemonic.phrase());
        Ok(same.then(|| KeyFile {
            id: sealed_id(&contents),
            db_encrypted: self.options.encrypt_db || s.db_encrypted == Some(true),
            contents: None,
        }))
    }
}

/// The refusal of a directory whose `wallet.ltw` has no database, and what to do.
pub(crate) fn unfinished(dir: &Path) -> WalletError {
    WalletError::reasoned(
        "wallet_unfinished",
        format!(
            "{} holds a wallet file, {SECRETS_FILE}, without its database: the wallet was not \
             finished, or {DB_FILE} was removed. Nothing was changed. To finish it, restore the \
             wallet with its recovery words and the password of that file. To make another wallet, \
             first move {SECRETS_FILE} to another folder and keep it: it holds recovery words",
            dir.display()
        ),
    )
}

/// `e`, met opening `dir`'s database, or what to do about a wallet that was not finished.
pub(super) fn why_not_open(dir: &Path, e: WalletError) -> WalletError {
    let db = dir.join(DB_FILE);
    if Wallet::unfinished(dir) {
        return unfinished(dir);
    }
    if !starts_unwritten(&db) {
        return e;
    }
    WalletError::Db(format!(
        "{} holds no database: the wallet was not finished, or the file is damaged. Move it to \
         another folder, start again, and restore the wallet with its recovery words and password",
        db.display()
    ))
}

/// Whether `path` is a file (not a link) with something in it.
fn is_filled(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// Whether the file at `path` starts with zeros where a database names itself: redb writes its name
/// last when it makes one.
fn starts_unwritten(path: &Path) -> bool {
    let mut start = [1; 9];
    std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut start))
        .is_ok()
        && start == [0; 9]
}

/// Whether the database at `path` never got the first records of a wallet: an earlier release
/// stopped while it made one. A database that cannot be read is not blank, it may hold a wallet.
fn is_blank_db(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && (m.len() == 0 || Store::is_blank(path).unwrap_or(false)))
}

/// Whether `made` is a complete database (its version is in the commit that writes its contents) of
/// the wallet whose `wallet.ltw` is at `secrets`.
fn belongs_to(made: &Path, secrets: &Path) -> bool {
    let (Ok(store), Ok(contents)) = (Store::open(made), std::fs::read(secrets)) else {
        return false;
    };
    if !matches!(store.plain_meta("version"), Ok(Some(_))) {
        return false;
    }
    match store.key_file() {
        Ok(Some(id)) => id == sealed_id(&contents),
        // Earlier releases made only a shared wallet's database this way, without the record.
        Ok(None) => matches!(store.plain_meta("kind"), Ok(Some(k)) if k == b"multisig"),
        Err(_) => false,
    }
}

impl Wallet {
    /// Whether `dir` holds a `wallet.ltw` without its database: a wallet that was not finished, or
    /// one whose `wallet.redb` is gone. It is there again once it is restored with its recovery
    /// words and password.
    pub fn unfinished(dir: &Path) -> bool {
        is_filled(&dir.join(SECRETS_FILE)) && !Self::exists(dir)
    }

    /// Make `dir` private and hold its creation lock (finding W-2) for a new wallet: refused if
    /// a wallet is there. What an interrupted creation left is removed first where it holds no
    /// words: its temporary files, a [`DB_NEW_FILE`] without its `wallet.ltw`, and an empty
    /// `wallet.ltw` without `wallet.redb` (the name claimed where hard links are not available,
    /// [`home::create_private`]). A `wallet.ltw` that holds something stays: it is given back if it
    /// is the one of `keys`, and refused otherwise ([`unfinished`]).
    /// Refused too (`multisig_keys_exist`): a directory where this device's cosigner keys wait for
    /// their shared wallet ([`crate::cosigner`]), which only that wallet is made in.
    pub(super) fn check_new_dir(
        dir: &Path,
        keys: Option<&NewKeys<'_>>,
    ) -> Result<(home::CreationLock, Option<KeyFile>)> {
        Self::check_new_dir_for(dir, false, keys)
    }

    /// [`Wallet::check_new_dir`]; with `from_waiting_keys`, for the wallet the waiting cosigner keys
    /// are for.
    pub(super) fn check_new_dir_for(
        dir: &Path,
        from_waiting_keys: bool,
        keys: Option<&NewKeys<'_>>,
    ) -> Result<(home::CreationLock, Option<KeyFile>)> {
        let found = Self::lock_new_dir(dir, keys)?;
        if !from_waiting_keys && cosigner_keys_exist(dir) {
            return Err(WalletError::reasoned(
                "multisig_keys_exist",
                "this device's cosigner keys wait here for their shared wallet: make that wallet, \
                 or set the keys aside first",
            ));
        }
        Ok(found)
    }

    /// [`Wallet::check_new_dir_for`] but for the waiting cosigner keys.
    fn lock_new_dir(
        dir: &Path,
        keys: Option<&NewKeys<'_>>,
    ) -> Result<(home::CreationLock, Option<KeyFile>)> {
        // Mode 0700: the files in it reveal the wallet even where they hold no key.
        if perms::create_private_dir(dir)? {
            tracing::warn!(dir = %dir.display(), "the wallet directory was readable by other users: made it private (0700)");
        }
        let lock = home::lock_creation(dir)?;
        home::remove_stale_temporaries(dir, Some(&lock));
        Self::finish_creation_locked(dir)?;
        if Self::exists(dir) {
            return Err(WalletError::AlreadyExists(dir.display().to_string()));
        }
        let secrets = dir.join(SECRETS_FILE);
        if std::fs::symlink_metadata(&secrets).is_ok_and(|m| m.is_file() && m.len() == 0) {
            tracing::warn!(file = %secrets.display(), "removed an empty wallet file an interrupted creation left");
            std::fs::remove_file(&secrets)?;
        }
        let left = if std::fs::symlink_metadata(&secrets).is_ok() {
            let own = keys.map(|k| k.left_at(&secrets)).transpose()?.flatten();
            Some(own.ok_or_else(|| unfinished(dir))?)
        } else {
            None
        };
        // Without its `wallet.ltw`, the database of a wallet that was never made.
        match std::fs::remove_file(dir.join(DB_NEW_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            Ok(()) => {
                tracing::warn!(dir = %dir.display(), "removed the database of a wallet whose creation was cut short");
            }
            Err(_) => {}
        }
        Ok((lock, left))
    }

    /// Finish a wallet's creation that stopped before its last step, the rename of its complete
    /// database into place. The wallet is then there as if nothing had happened. Whether it did.
    /// A shared wallet that stopped while it was being set aside
    /// ([`Wallet::set_unused_multisig_aside`]) is set aside whole, and an empty `wallet.redb` that
    /// an earlier release left is removed: it is no wallet.
    pub fn finish_creation(dir: &Path) -> Result<bool> {
        let db = dir.join(DB_FILE);
        if db.exists() {
            if !is_blank_db(&db) {
                return Ok(false);
            }
        } else if !dir.join(DB_NEW_FILE).exists() {
            aside::finish(dir)?;
            return Ok(false);
        }
        let _creating = home::lock_creation(dir)?;
        Self::finish_creation_locked(dir)
    }

    /// [`Wallet::finish_creation`], with the creation lock held. Only a complete database with its
    /// own `wallet.ltw` beside it takes its place: `wallet.ltw` is written after that database, so
    /// with both there only the rename was left.
    fn finish_creation_locked(dir: &Path) -> Result<bool> {
        let (path, made) = (dir.join(DB_FILE), dir.join(DB_NEW_FILE));
        if is_blank_db(&path) {
            std::fs::remove_file(&path)?;
            tracing::warn!(file = %path.display(), "removed the empty database of a wallet whose creation was cut short");
        }
        let secrets = dir.join(SECRETS_FILE);
        if path.exists() || !made.exists() || !is_filled(&secrets) || !belongs_to(&made, &secrets) {
            return Ok(false);
        }
        std::fs::rename(&made, &path)?;
        home::sync_dir(dir)?;
        tracing::warn!(
            dir = %dir.display(),
            "finished making a wallet that was cut short: if its recovery words were not shown yet, \
             show them with `revealmnemonic` and write them down"
        );
        Ok(true)
    }

    /// Make the files of a new wallet in `dir`, whose creation lock is held, in the order this module
    /// describes: `build` writes the wallet to the empty database it is given. After an error, nothing
    /// of a wallet that was not made stays, and a `wallet.ltw` that was there before does.
    pub(super) fn place_files(
        dir: &Path,
        keys: Option<(&NewKeys<'_>, &KeyFile)>,
        build: impl FnOnce(Store) -> Result<Self>,
    ) -> Result<Self> {
        let contents = keys.and_then(|(_, file)| file.contents.as_deref());
        let made = Self::write_files(dir, keys, build);
        if made.is_err() {
            let _ = std::fs::remove_file(dir.join(DB_NEW_FILE));
            // Only the file just written, and not once the wallet is made (after the rename).
            let secrets = dir.join(SECRETS_FILE);
            if let Some(contents) = contents
                && !Self::exists(dir)
                && std::fs::read(&secrets).is_ok_and(|there| there == contents)
            {
                let _ = std::fs::remove_file(&secrets);
            }
        }
        made
    }

    fn write_files(
        dir: &Path,
        keys: Option<(&NewKeys<'_>, &KeyFile)>,
        build: impl FnOnce(Store) -> Result<Self>,
    ) -> Result<Self> {
        let crypt = match keys {
            Some((k, file)) => sealed::new_key(
                k.password,
                WalletOptions {
                    encrypt_db: file.db_encrypted,
                    ..k.options
                },
            )?,
            None => None,
        };
        let store = Store::create(&dir.join(DB_NEW_FILE), crypt)?;
        if let Some((_, file)) = keys {
            store.set_key_file(&file.id)?;
        }
        let mut w = build(store)?;
        if let Some(contents) = keys.and_then(|(_, file)| file.contents.as_deref()) {
            home::create_private(&dir.join(SECRETS_FILE), contents)?;
        }
        w.place_new_db()?;
        Ok(w)
    }
}
