//! The browser vault ([WAL-14], ADR 0021): a wallet whose file and rows the host keeps (in a
//! browser, `IndexedDB`), with no file system. The wallet hands every change to the host through
//! [`Wallet::take_vault_changes`]; the host writes each set in one transaction before it answers.

use zeroize::Zeroizing;

use super::{GAP_LIMIT, Wallet, WalletKind, WalletOptions, check_new_password, home::Home, now};
use crate::dbseal::Sealer;
use crate::error::{Result, WalletError};
use crate::file::{self, Secrets};
use crate::mnemonic::Mnemonic;
use crate::store::snapshot::SnapshotStore;
use crate::store::{DB_VERSION_VAULT, Store};
use ltr_primitives::Network;

/// What a words check ([`Wallet::words_check`]) is keyed with, before its context.
const WORDS_CHECK: &[u8] = b"lataris vault words check v1";

/// A vault as its host keeps it.
#[derive(Clone, Debug, Default)]
pub struct VaultImage {
    /// The vault's id (random, chosen by the host at create): bound into every row.
    pub id: [u8; 16],
    /// The wallet file ([WAL-3]).
    pub ltw: Vec<u8>,
    /// Every row: sealed rows by their 32-byte id, the four plaintext records as
    /// `plain/<name>`.
    pub rows: Vec<(Vec<u8>, Vec<u8>)>,
}

/// What changed since the host last asked: to be written in one transaction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VaultChanges {
    /// A new wallet file (at create, and after a password change).
    pub ltw: Option<Vec<u8>>,
    /// Rows to write (`Some`) or delete (`None`), by key.
    pub rows: Vec<(Vec<u8>, Option<Vec<u8>>)>,
}

impl VaultChanges {
    /// True when there is nothing to write.
    pub fn is_empty(&self) -> bool {
        self.ltw.is_none() && self.rows.is_empty()
    }
}

impl Wallet {
    /// Create an HD wallet as browser vault `id`, from `mnemonic` (`restored`: words used before,
    /// see [`Wallet::create_restored`]). Unlocked; [`Wallet::take_vault_changes`] gives the file
    /// and rows to store.
    #[allow(clippy::too_many_arguments)] // create's arguments, plus the vault id
    pub fn create_vault(
        id: [u8; 16],
        network: Network,
        password: &str,
        mnemonic: &Mnemonic,
        passphrase: &str,
        birth_height: u32,
        options: WalletOptions,
        restored: bool,
    ) -> Result<Self> {
        check_new_password(password)?;
        if options.lookahead < GAP_LIMIT {
            return Err(WalletError::Invalid(format!(
                "lookahead must be at least {GAP_LIMIT}"
            )));
        }
        let db_key: Zeroizing<[u8; 32]> = Zeroizing::new(file::random()?);
        let mut secrets = Secrets::new(network, mnemonic, passphrase, now());
        // The rows are always sealed, under a key kept in the file itself.
        secrets.db_encrypted = Some(true);
        secrets.kind = Some("hd".into());
        secrets.set_db_key(&db_key);
        let ltw = file::seal(&secrets, password, options.kdf)?;
        let store = Store::vault(SnapshotStore::create(id, Sealer::from_vault_key(&db_key)?)?);
        let mut home = Home::vault(Vec::new());
        home.write_secrets(ltw)?;
        let w = Self::empty(home, store, network, WalletKind::Hd, birth_height, options);
        let words = if restored {
            super::NewWords::Restored
        } else {
            super::NewWords::New
        };
        w.finish_new_hd(mnemonic, passphrase, words)
    }

    /// Open browser vault `image` on `network`, locked: nothing in its rows is read before
    /// [`Wallet::unlock`], which opens the file and the rows with one Argon2id run.
    pub fn open_vault(image: VaultImage, network: Network, options: WalletOptions) -> Result<Self> {
        let store = SnapshotStore::from_rows(image.id, image.rows)?;
        let kind = Self::check_plain_meta(|k| Ok(store.plain_meta(k)), DB_VERSION_VAULT, network)?;
        if kind != WalletKind::Hd {
            return Err(WalletError::Db("a browser vault holds an HD wallet".into()));
        }
        if image.ltw.is_empty() {
            return Err(WalletError::File("the vault has no wallet file".into()));
        }
        Ok(Self::empty(
            Home::vault(image.ltw),
            Store::vault(store),
            network,
            kind,
            0,
            options,
        ))
    }

    /// True for a browser vault.
    pub fn is_vault(&self) -> bool {
        self.store.is_vault()
    }

    /// A check of the words and passphrase this wallet holds, for `context` (a browser vault's
    /// id): HMAC-SHA256 under the [WAL-1] seed. Two wallets give the same check only with the same
    /// words and passphrase, and it tells nothing of them to whoever lacks them. The browser wallet
    /// keeps it beside each vault in plain, so a replacing restore can tell, before it deletes the
    /// old vault, that the words typed are that vault's (review C, L1). Needs an unlock.
    pub fn words_check(&mut self, context: &[u8]) -> Result<[u8; 32]> {
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        let seed = self.seed().ok_or(WalletError::Locked)?;
        Ok(*crate::dbseal::hmac(&seed[..], WORDS_CHECK, &[context]))
    }

    /// A vault's id.
    pub fn vault_id(&self) -> Option<[u8; 16]> {
        self.store.vault_id()
    }

    /// A vault's epoch (the number of commits so far), while unlocked.
    pub fn vault_epoch(&self) -> Option<u64> {
        self.store.vault_epoch()
    }

    /// The changes the host has not stored yet (none for a wallet directory).
    pub fn take_vault_changes(&mut self) -> VaultChanges {
        VaultChanges {
            ltw: self.home.take_changed(),
            rows: self.store.take_vault_changes(),
        }
    }

    /// Open the rows of a vault with the key in `secrets` and load them. On failure the wallet
    /// stays sealed.
    pub(super) fn unseal_vault(&mut self, secrets: &Secrets) -> Result<()> {
        let key = secrets.db_key()?.ok_or_else(|| {
            WalletError::Tampered(
                "this wallet file has no key for the browser's wallet data: restore the wallet from \
                 its recovery words"
                    .into(),
            )
        })?;
        let loaded = self.store.unseal_vault(Sealer::from_vault_key(&key)?)?;
        if let Err(e) = self
            .load_contents(loaded)
            .and_then(|()| self.ask_whole_chain_once())
        {
            self.reseal();
            return Err(e);
        }
        Ok(())
    }
}
