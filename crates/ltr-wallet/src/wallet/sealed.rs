//! An encrypted `wallet.redb` ([WAL-13], docs/WALLET.md "Encrypted wallet database"): turning it
//! on and off, a new password, and what locking does to the wallet in memory.
//!
//! Every change of the database's encryption writes a complete new database next to the old one
//! (`wallet.redb.new`), then renames it over `wallet.redb`: a crash leaves either the old
//! database or the new one, never a mix. A password change writes the new database, then the
//! new `wallet.ltw`, then renames; if it stops between the two, the next unlock with the new
//! password finds the old database refusing it and the new one accepting it, and finishes the
//! rename.
//!
//! A browser vault ([WAL-14]) is always encrypted, under a key in its wallet file: none of these
//! migrations applies to it, and only locking does.

#[cfg(feature = "native")]
use std::fs;
#[cfg(feature = "native")]
use std::path::{Path, PathBuf};

use super::Wallet;
#[cfg(feature = "native")]
use super::{
    DB_FILE, DB_NEW_FILE, SECRETS_FILE, WalletOptions,
    home::{sync_dir, write_private},
};
#[cfg(feature = "native")]
use crate::dbseal::{DbHeader, Sealer};
use crate::error::{Result, WalletError};
#[cfg(feature = "native")]
use crate::file;
#[cfg(feature = "native")]
use crate::store::{Loaded, Store};

/// A new database key for `password` when `options` ask for an encrypted database.
#[cfg(feature = "native")]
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

// Tests only: how many of the next `open_db` calls fail, as an antivirus scanner holding the
// renamed file would make them.
#[cfg(all(test, feature = "native"))]
thread_local! {
    static FAIL_OPENS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Open `wallet.redb` after a rewrite.
#[cfg(feature = "native")]
fn open_db(path: &Path) -> Result<Store> {
    #[cfg(test)]
    if FAIL_OPENS.with(|n| {
        let left = n.get();
        n.set(left.saturating_sub(1));
        left > 0
    }) {
        return Err(WalletError::Db("injected open failure".into()));
    }
    Store::open(path)
}

/// How often, and how far apart, the database is reopened after a rewrite: a scanner or indexer
/// holding the renamed file lets go within moments.
#[cfg(feature = "native")]
const REOPEN_TRIES: u32 = 8;
#[cfg(all(feature = "native", not(test)))]
const REOPEN_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
#[cfg(all(feature = "native", test))]
const REOPEN_PAUSE: std::time::Duration = std::time::Duration::from_millis(1);

/// [`open_db`], tried again briefly when it fails.
#[cfg(feature = "native")]
fn open_db_retrying(path: &Path) -> Result<Store> {
    let mut last = None;
    for attempt in 0..REOPEN_TRIES {
        if attempt > 0 {
            std::thread::sleep(REOPEN_PAUSE);
        }
        match open_db(path) {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| WalletError::Db("the database was not opened".into())))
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
    /// The rows of open swaps stay when a hold asks for them ([`Wallet::hold_swap_rows`]).
    pub(super) fn reseal(&mut self) {
        let mut store = std::mem::take(&mut self.store);
        store.forget_keys();
        let home = std::mem::take(&mut self.home);
        let (network, kind, options) = (self.network(), self.kind, self.options);
        let held = self.take_held_swaps();
        *self = Self::empty(home, store, network, kind, 0, options);
        self.put_back_held_swaps(held);
    }

    /// The wallet directory of a native wallet.
    #[cfg(feature = "native")]
    pub(super) fn dir_path(&self) -> Result<PathBuf> {
        self.home
            .dir()
            .map(Path::to_path_buf)
            .ok_or_else(|| WalletError::Invalid("this wallet has no wallet directory".into()))
    }

    /// Open a sealed `wallet.redb` with `password` and load it. On failure the wallet stays
    /// sealed.
    #[cfg(feature = "native")]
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
        // The swap rows kept at the seal: the ones changed since go into the database.
        let held = self.take_held_swaps();
        let loaded = match self.store.load() {
            Ok(l) => l,
            Err(e) => {
                self.put_back_held_swaps(held);
                self.reseal();
                return Err(e);
            }
        };
        if let Err(e) = self.load_contents(loaded) {
            self.put_back_held_swaps(held);
            self.reseal();
            return Err(e);
        }
        self.save_held_swaps(held);
        #[cfg(feature = "native")]
        self.remove_taken_keys();
        Ok(())
    }

    /// The database refused `password`, which opened `wallet.ltw`: a password change may have
    /// stopped after writing `wallet.ltw` and before renaming the new database into place.
    /// If that new database is complete and opens with `password`, finish the rename.
    #[cfg(feature = "native")]
    fn finish_rekey(&mut self, password: &str) -> Result<Sealer> {
        let dir = self.dir_path()?;
        let new_path = dir.join(DB_NEW_FILE);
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
        self.replace_db_file(&new_path, Some(sealer.clone()))?;
        Ok(sealer)
    }

    /// Delete a `wallet.redb.new` left by a migration that stopped before its rename (the
    /// database in use is complete without it).
    #[cfg(feature = "native")]
    pub(super) fn remove_stale_copy(&self) -> Result<()> {
        match fs::remove_file(self.dir_path()?.join(DB_NEW_FILE)) {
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
    #[cfg(feature = "native")]
    fn rewrite_store(
        &mut self,
        loaded: Loaded,
        crypt: Option<(DbHeader, Sealer)>,
        between: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let dir = self.dir_path()?;
        let new_path = dir.join(DB_NEW_FILE);
        self.remove_stale_copy()?;
        let sealer = crypt.as_ref().map(|(_, s)| s.clone());
        Store::write_copy(&new_path, loaded, crypt)?;
        between()?;
        self.replace_db_file(&new_path, sealer)
    }

    /// Rename the complete database `new_path` over `wallet.redb` and use it, with `keys` when it is
    /// encrypted and unlocked. The database in use is closed first: Windows refuses to rename over, or
    /// delete, a file somebody holds open ("Access is denied"). If the rename fails the old database
    /// is opened again, with the keys it had.
    #[cfg(feature = "native")]
    fn replace_db_file(&mut self, new_path: &Path, keys: Option<Sealer>) -> Result<()> {
        let dir = self.dir_path()?;
        let path = dir.join(DB_FILE);
        let old_keys = self.store.keys();
        drop(std::mem::take(&mut self.store));
        let renamed = fs::rename(new_path, &path);
        let (keys, outcome) = match renamed {
            Ok(()) => (keys, sync_dir(&dir)),
            Err(e) => (old_keys, Err(e.into())),
        };
        match open_db_retrying(&path) {
            Ok(mut store) => {
                if let Some(k) = keys {
                    store.set_sealer(k);
                }
                self.store = store;
                outcome
            }
            Err(e) => {
                // Security review D, M2: the default store is an in-memory vault whose commits
                // succeed and are lost at the next start. Never leave it in place: a closed store
                // refuses every read and write until the wallet is restarted.
                tracing::error!("the wallet database could not be reopened: {e}");
                let why = format!(
                    "the wallet database could not be reopened after it was rewritten ({e}); \
                     nothing more can be saved: restart the wallet. Nothing is lost, the files on \
                     disk are complete"
                );
                self.store = Store::closed(why.clone());
                Err(WalletError::Db(why))
            }
        }
    }

    /// Put a new wallet's complete database, made as [`DB_NEW_FILE`], in its place where none is, and
    /// use it from there. It is closed for the rename, as in [`Wallet::replace_db_file`].
    #[cfg(feature = "native")]
    pub(super) fn place_new_db(&mut self) -> Result<()> {
        let dir = self.dir_path()?;
        let path = dir.join(DB_FILE);
        let keys = self.store.keys();
        self.store = Store::closed("the new wallet's database is being put in its place".into());
        fs::rename(dir.join(DB_NEW_FILE), &path)?;
        sync_dir(&dir)?;
        self.reopen_db(keys)
    }

    /// Open `wallet.redb` again after it was closed for a rename that did not happen, with the `keys`
    /// it had.
    #[cfg(feature = "native")]
    pub(super) fn reopen_db(&mut self, keys: Option<Sealer>) -> Result<()> {
        let mut store = open_db_retrying(&self.dir_path()?.join(DB_FILE))?;
        if let Some(k) = keys {
            store.set_sealer(k);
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
        self.encrypt_db_file(password)
    }

    #[cfg(not(feature = "native"))]
    #[allow(clippy::unused_self)] // the native one rewrites the wallet's files
    fn encrypt_db_file(&mut self, _password: &str) -> Result<()> {
        Err(WalletError::Invalid(
            "only a wallet directory has a database to encrypt".into(),
        ))
    }

    #[cfg(feature = "native")]
    fn encrypt_db_file(&mut self, password: &str) -> Result<()> {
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
        let params = file::read_params(&self.home.read_secrets()?)?;
        self.home
            .write_secrets(file::seal(&secrets, password, params)?)?;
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
        if self.store.is_vault() {
            return Err(WalletError::Invalid(
                "a browser wallet always keeps its data encrypted".into(),
            ));
        }
        self.decrypt_db_file(password)
    }

    #[cfg(not(feature = "native"))]
    #[allow(clippy::unused_self)] // the native one rewrites the wallet's files
    fn decrypt_db_file(&mut self, _password: &str) -> Result<()> {
        Err(WalletError::Invalid(
            "only a wallet directory has a database to decrypt".into(),
        ))
    }

    #[cfg(feature = "native")]
    fn decrypt_db_file(&mut self, password: &str) -> Result<()> {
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
        let path = self.dir_path()?.join(SECRETS_FILE);
        let sealed = file::seal(&secrets, password, file::read_params(&fs::read(&path)?)?)?;
        self.rewrite_store(loaded, None, || write_private(&path, &sealed))?;
        tracing::info!("wallet database decrypted");
        Ok(())
    }

    /// Encrypt the database again under `new` (a password change), running `write_secrets`
    /// (which writes the new `wallet.ltw`) after the new database is durable and before it is
    /// renamed into place.
    #[cfg(feature = "native")]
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

#[cfg(all(test, feature = "native"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::file::KdfParams;
    use crate::{KeyChain, Mnemonic, WalletOptions};
    use ltr_primitives::Network;

    const PW: &str = "test password";

    fn options() -> WalletOptions {
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 20,
            allow_weak_kdf: false,
            encrypt_db: true,
        }
    }

    fn create(dir: &Path) -> Wallet {
        Wallet::create(
            dir,
            Network::Regtest,
            PW,
            &Mnemonic::from_entropy(&[4; 32]),
            "",
            0,
            options(),
        )
        .unwrap()
    }

    #[test]
    fn a_reopen_that_keeps_failing_refuses_every_write() {
        // Security review D, M2: when the database cannot be reopened after the rename, the
        // wallet must not carry on over an in-memory store that loses what it acknowledges.
        let tmp = tempfile::tempdir().unwrap();
        let mut w = create(&tmp.path().join("w"));
        FAIL_OPENS.with(|n| n.set(u32::MAX));
        let err = w.change_password(PW, "new password").unwrap_err();
        assert!(err.to_string().contains("restart"), "{err}");
        FAIL_OPENS.with(|n| n.set(0));
        assert!(
            w.new_address(KeyChain::Receive).is_err(),
            "no write is accepted"
        );
        let a = w.new_address(KeyChain::Change);
        assert!(a.is_err(), "{a:?}");
        assert!(w.change_password("new password", "x").is_err());
    }

    #[test]
    fn a_reopen_that_fails_once_is_retried() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = create(&tmp.path().join("w"));
        FAIL_OPENS.with(|n| n.set(2));
        w.change_password(PW, "new password").unwrap();
        assert!(w.new_address(KeyChain::Receive).is_ok());
        drop(w);
        let mut w = Wallet::open(&tmp.path().join("w"), Network::Regtest, options()).unwrap();
        w.unlock("new password", None).unwrap();
    }
}
