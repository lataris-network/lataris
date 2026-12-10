//! An encrypted `wallet.redb` ([WAL-13], docs/WALLET.md "Encrypted wallet database"): turning it
//! on and off, a new password, and what locking does to the wallet in memory.
//!
//! Every change of the database's encryption writes a complete new database next to the old one
//! (`wallet.redb.new`), then renames it over `wallet.redb`: a crash leaves either the old
//! database or the new one, never a mix. A password change writes the new database, then the
//! new `wallet.ltw`, then renames; if it stops between the two, the next unlock with the new
//! password finds the old database refusing it and the new one accepting it, and finishes the
//! rename.

use std::fs;

use super::{DB_FILE, DB_NEW_FILE, SECRETS_FILE, Wallet, WalletOptions, write_private};
use crate::dbseal::{DbHeader, Sealer};
use crate::error::{Result, WalletError};
use crate::file;
use crate::store::{Loaded, Store};

/// A new database key for `password` when `options` ask for an encrypted database.
pub(super) fn new_key(
    password: &str,
    options: WalletOptions,
) -> Result<Option<(DbHeader, Sealer)>> {
    if options.encrypt_db {
        Sealer::create(password, options.kdf).map(Some)
    } else {
        Ok(None)
    }
}

impl Wallet {
    /// True when `wallet.redb` is encrypted ([WAL-13]).
    pub fn db_encrypted(&self) -> bool {
        self.store.is_encrypted()
    }

    /// True when `wallet.redb` is encrypted and the wallet is locked (an unlock that timed out
    /// counts): nothing of the database is in memory, and nothing can be read or written but
    /// through [`Wallet::unlock`].
    pub fn is_db_sealed(&mut self) -> bool {
        // Lets an unlock timeout take effect first.
        let _ = self.seed();
        self.store.is_sealed()
    }

    /// True unless `wallet.redb` is encrypted and sealed: what the wallet shows (invoices,
    /// addresses, history) is its database's contents. For a reader holding only `&Wallet`; an
    /// unlock timeout that has passed takes effect at the next [`Wallet::is_db_sealed`] or other
    /// `&mut` call, and until then the contents are still in memory.
    pub fn db_contents_in_memory(&self) -> bool {
        !self.store.is_sealed()
    }

    /// Forget everything read from an encrypted database: the wallet in memory becomes what
    /// [`Wallet::open`] gives before an unlock.
    pub(super) fn reseal(&mut self) {
        let store = self.store.sealed_handle();
        let dir = self.dir.clone();
        let (network, kind, options) = (self.network(), self.kind, self.options);
        *self = Self::empty(&dir, store, network, kind, 0, options);
    }

    /// Open a sealed database with `password` and load it. On failure the wallet stays sealed.
    pub(super) fn unseal(&mut self, password: &str) -> Result<()> {
        let header = self
            .store
            .header()
            .cloned()
            .ok_or_else(|| WalletError::Db("the wallet database is not encrypted".into()))?;
        if self.enforces_kdf_floor() {
            file::check_floor(header.params)?;
        }
        let sealer = match Sealer::unlock(&header, password) {
            Ok(s) => {
                self.remove_stale_copy()?;
                s
            }
            Err(WalletError::Decrypt) => self.finish_rekey(password)?,
            Err(e) => return Err(e),
        };
        self.store.set_sealer(sealer);
        let loaded = match self.store.load() {
            Ok(l) => l,
            Err(e) => {
                self.reseal();
                return Err(e);
            }
        };
        if let Err(e) = self.load_contents(loaded) {
            self.reseal();
            return Err(e);
        }
        Ok(())
    }

    /// The database refused `password`, which opened `wallet.ltw`: a password change may have
    /// stopped after writing `wallet.ltw` and before renaming the new database into place.
    /// If that new database is complete and opens with `password`, finish the rename.
    fn finish_rekey(&mut self, password: &str) -> Result<Sealer> {
        let new_path = self.dir.join(DB_NEW_FILE);
        if !new_path.exists() {
            return Err(WalletError::Decrypt);
        }
        let candidate = Store::open(&new_path)?;
        // The version record is written with the contents, in the copy's last commit.
        let (Some(header), Some(_)) = (
            candidate.header().cloned(),
            candidate.plain_meta("version")?,
        ) else {
            return Err(WalletError::Decrypt);
        };
        if self.enforces_kdf_floor() {
            file::check_floor(header.params)?;
        }
        let sealer = Sealer::unlock(&header, password)?;
        drop(candidate);
        tracing::info!("finishing a password change that stopped before the database was renamed");
        fs::rename(&new_path, self.dir.join(DB_FILE))?;
        fs::File::open(&self.dir)?.sync_all()?;
        self.store = Store::open(&self.dir.join(DB_FILE))?;
        Ok(sealer)
    }

    /// Delete a `wallet.redb.new` left by a migration that stopped before its rename (the
    /// database in use is complete without it).
    pub(super) fn remove_stale_copy(&self) -> Result<()> {
        match fs::remove_file(self.dir.join(DB_NEW_FILE)) {
            Ok(()) => {
                tracing::info!("removed an unfinished wallet database copy ({DB_NEW_FILE})");
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Write `loaded` to a new database (encrypted under `crypt`, or plaintext), run `between`
    /// once it is durable, then rename it over `wallet.redb` and use it.
    fn rewrite_store(
        &mut self,
        loaded: Loaded,
        crypt: Option<(DbHeader, Sealer)>,
        between: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let new_path = self.dir.join(DB_NEW_FILE);
        let path = self.dir.join(DB_FILE);
        self.remove_stale_copy()?;
        let sealer = crypt.as_ref().map(|(_, s)| s.clone());
        Store::write_copy(&new_path, loaded, crypt)?;
        between()?;
        fs::rename(&new_path, &path)?;
        fs::File::open(&self.dir)?.sync_all()?;
        let mut store = Store::open(&path)?;
        if let Some(s) = sealer {
            store.set_sealer(s);
        }
        self.store = store;
        Ok(())
    }

    /// Encrypt `wallet.redb` under the wallet password ([WAL-13]), keeping everything in it.
    /// Only a wallet with a password (HD, or a cosigner's multisig wallet) can. If the wallet is
    /// locked, its addresses, history and labels are unreadable from now until an unlock.
    pub fn encrypt_db(&mut self, password: &str) -> Result<()> {
        if self.store.is_encrypted() {
            return Err(WalletError::Invalid(
                "the wallet database is already encrypted".into(),
            ));
        }
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        let mut secrets = self.read_secrets(password)?;
        self.check_secrets_kind(&secrets)?;
        secrets.kind = Some(self.kind_name().into());
        let crypt = Sealer::create(password, self.options.kdf)?;
        let loaded = self.store.load()?;
        self.rewrite_store(loaded, Some(crypt), || Ok(()))?;
        // Recorded in wallet.ltw once the encrypted database is in place (review finding M5): a
        // plaintext database is refused from now on. A stop before this leaves the flag behind,
        // which only lets the next unlock record it.
        secrets.db_encrypted = Some(true);
        let params = file::read_params(&fs::read(self.dir.join(SECRETS_FILE))?)?;
        write_private(
            &self.dir.join(SECRETS_FILE),
            &file::seal(&secrets, password, params)?,
        )?;
        if self.seed().is_none() {
            self.reseal();
        }
        tracing::info!("wallet database encrypted");
        Ok(())
    }

    /// Write `wallet.redb` back in plaintext ([WAL-13]): addresses, history and labels become
    /// readable to anyone who can read the file, as for a wallet that never encrypted it.
    pub fn decrypt_db(&mut self, password: &str) -> Result<()> {
        if !self.store.is_encrypted() {
            return Err(WalletError::Invalid(
                "the wallet database is not encrypted".into(),
            ));
        }
        let mut secrets = self.read_secrets(password)?;
        if self.store.is_sealed() {
            self.unseal(password)?;
        } else {
            // The keys in memory came from this password; check it against the database too.
            let header =
                self.store.header().cloned().ok_or_else(|| {
                    WalletError::Db("the wallet database is not encrypted".into())
                })?;
            Sealer::unlock(&header, password)?;
        }
        let loaded = self.store.load()?;
        // wallet.ltw stops saying "encrypted" before the plaintext database takes its place
        // (review finding M5), so a stop between the two never leaves a refused wallet.
        self.check_secrets_kind(&secrets)?;
        secrets.db_encrypted = Some(false);
        secrets.kind = Some(self.kind_name().into());
        let path = self.dir.join(SECRETS_FILE);
        let sealed = file::seal(&secrets, password, file::read_params(&fs::read(&path)?)?)?;
        self.rewrite_store(loaded, None, || write_private(&path, &sealed))?;
        tracing::info!("wallet database decrypted");
        Ok(())
    }

    /// Encrypt the database again under `new` (a password change), running `write_secrets`
    /// (which writes the new `wallet.ltw`) after the new database is durable and before it is
    /// renamed into place.
    pub(super) fn rekey_db(
        &mut self,
        old: &str,
        new: &str,
        write_secrets: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.store.is_sealed() {
            self.unseal(old)?;
        }
        let result = (|| {
            let loaded = self.store.load()?;
            let crypt = Sealer::create(new, self.options.kdf)?;
            self.rewrite_store(loaded, Some(crypt), write_secrets)
        })();
        if self.seed().is_none() {
            self.reseal();
        }
        result
    }
}
