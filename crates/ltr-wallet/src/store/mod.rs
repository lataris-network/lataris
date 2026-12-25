//! The wallet database: public key pool, transactions, synced block hashes, labels. It holds no
//! secrets; those are only in the encrypted wallet file ([WAL-3]).
//!
//! Natively it is `wallet.redb` ([`redb`]); an encrypted one ([WAL-13], [`crate::dbseal`]) keeps
//! the same tables, but only the plaintext meta records [`PLAIN_META`] and the synced block hashes
//! are stored as they are; every other record is a sealed row, readable only with the key. In a
//! browser it is a vault's sealed rows, held in memory for the host to store ([`snapshot`],
//! [WAL-14]).

#[cfg(feature = "native")]
pub(crate) mod redb;
pub(crate) mod snapshot;

#[cfg(feature = "native")]
use std::path::Path;

use ltr_crypto::mldsa::{PUBLIC_KEY_LEN, PublicKey};
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader};
use ltr_primitives::{BlockHash, Transaction, decode};

#[cfg(feature = "native")]
use crate::dbseal::DbHeader;
use crate::dbseal::{RowKind, Sealer};
use crate::derive::KeyPath;
use crate::error::{Result, WalletError};
use crate::savings::SavingsKey;
use snapshot::SnapshotStore;

/// The meta key of an encrypted database's key header ([`DbHeader`]).
pub(crate) const DBCRYPT_META: &str = "dbcrypt";
/// The meta records an encrypted database keeps in plaintext: what is needed to open it and
/// say what it is before the password is given. Nothing in them names an address.
pub(crate) const PLAIN_META: [&str; 4] = ["version", "network", "kind", DBCRYPT_META];
/// The database format version of a plaintext database.
pub(crate) const DB_VERSION: u32 = 1;
/// The format version of an encrypted one: older releases refuse it as unsupported instead of
/// opening an empty-looking wallet.
pub(crate) const DB_VERSION_ENCRYPTED: u32 = 2;
/// The format version of a browser vault's rows ([WAL-14]).
pub(crate) const DB_VERSION_VAULT: u32 = 3;

/// A key the wallet watches: by derivation path and/or public key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEntry {
    /// Derivation path, when known.
    pub path: Option<KeyPath>,
    /// Public key, when known (address-only watch entries have none).
    pub public_key: Option<PublicKey>,
}

impl Encode for KeyEntry {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.path.is_some()) | (u8::from(self.public_key.is_some()) << 1));
        if let Some(p) = &self.path {
            for e in p.elements() {
                out.extend_from_slice(&e.to_le_bytes());
            }
        }
        if let Some(pk) = &self.public_key {
            out.extend_from_slice(pk.as_bytes());
        }
    }
}

impl Decode for KeyEntry {
    fn decode_from(r: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let flags = r.u8()?;
        if flags > 3 {
            return Err(DecodeError::Invalid("key entry flags"));
        }
        let path = if flags & 1 == 1 {
            let mut e = [0u32; 5];
            for x in &mut e {
                *x = r.u32()?;
            }
            Some(KeyPath::from_elements(e).ok_or(DecodeError::Invalid("key path"))?)
        } else {
            None
        };
        let public_key = if flags & 2 == 2 {
            Some(
                PublicKey::from_slice(r.take(PUBLIC_KEY_LEN)?)
                    .map_err(|_| DecodeError::Invalid("public key"))?,
            )
        } else {
            None
        };
        Ok(Self { path, public_key })
    }
}

/// Where a wallet transaction stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxStatus {
    /// In the active chain at `height`, position `pos` in its block.
    Confirmed {
        /// Block height.
        height: u32,
        /// Index in the block.
        pos: u32,
    },
    /// Waiting in the node's mempool.
    Pending,
    /// Neither confirmed nor in the mempool (replaced, double-spent or evicted).
    Dropped,
}

/// A transaction that touches the wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxRecord {
    /// The transaction.
    pub tx: Transaction,
    /// Its status.
    pub status: TxStatus,
    /// When the wallet first saw it (Unix seconds).
    pub time: u64,
}

impl Encode for TxRecord {
    fn encode_to(&self, out: &mut Vec<u8>) {
        let (tag, height, pos) = match self.status {
            TxStatus::Confirmed { height, pos } => (0u8, height, pos),
            TxStatus::Pending => (1, 0, 0),
            TxStatus::Dropped => (2, 0, 0),
        };
        out.push(tag);
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&pos.to_le_bytes());
        out.extend_from_slice(&self.time.to_le_bytes());
        self.tx.encode_to(out);
    }
}

impl Decode for TxRecord {
    fn decode_from(r: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let tag = r.u8()?;
        let height = r.u32()?;
        let pos = r.u32()?;
        let status = match (tag, height, pos) {
            (0, _, _) => TxStatus::Confirmed { height, pos },
            // Unconfirmed records carry zero height and position: one encoding per record.
            (1, 0, 0) => TxStatus::Pending,
            (2, 0, 0) => TxStatus::Dropped,
            (1 | 2, _, _) => {
                return Err(DecodeError::Invalid("unconfirmed tx with a block position"));
            }
            _ => return Err(DecodeError::Invalid("tx status")),
        };
        let time = r.u64()?;
        Ok(Self {
            tx: Transaction::decode_from(r)?,
            status,
            time,
        })
    }
}

/// Everything in the database, read at open.
#[derive(Default)]
pub(crate) struct Loaded {
    pub(crate) meta: Vec<(String, Vec<u8>)>,
    pub(crate) keys: Vec<([u8; 32], KeyEntry)>,
    pub(crate) blocks: Vec<(u32, BlockHash)>,
    pub(crate) txs: Vec<TxRecord>,
    pub(crate) labels: Vec<(String, String)>,
    pub(crate) savings: Vec<([u8; 32], SavingsKey)>,
    /// Swap rows ([`RowKind::Swap`]): key → value.
    pub(crate) swaps: Vec<(Vec<u8>, Vec<u8>)>,
}

/// Changes committed together.
#[derive(Default)]
pub(crate) struct Batch {
    pub(crate) meta: Vec<(String, Vec<u8>)>,
    /// Meta keys to remove (after `meta` is written).
    pub(crate) meta_remove: Vec<String>,
    pub(crate) keys: Vec<([u8; 32], KeyEntry)>,
    pub(crate) blocks: Vec<(u32, BlockHash)>,
    /// Remove every block hash at or above this height (before adding `blocks`).
    pub(crate) blocks_from: Option<u32>,
    /// Remove the block hashes at these heights (address sync keeps only recent tips).
    pub(crate) blocks_remove: Vec<u32>,
    pub(crate) txs: Vec<TxRecord>,
    pub(crate) labels: Vec<(String, Option<String>)>,
    pub(crate) savings: Vec<([u8; 32], SavingsKey)>,
    /// Swap rows to write ([`RowKind::Swap`]): key → value.
    pub(crate) swaps: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Batch {
    pub(crate) fn is_empty(&self) -> bool {
        self.meta.is_empty()
            && self.meta_remove.is_empty()
            && self.keys.is_empty()
            && self.blocks.is_empty()
            && self.blocks_from.is_none()
            && self.blocks_remove.is_empty()
            && self.txs.is_empty()
            && self.labels.is_empty()
            && self.savings.is_empty()
            && self.swaps.is_empty()
    }
}

pub(crate) fn corrupt(what: &str, e: impl std::fmt::Display) -> WalletError {
    WalletError::Db(format!("{what}: {e}"))
}

enum Backend {
    /// `wallet.redb`.
    #[cfg(feature = "native")]
    Redb(redb::RedbStore),
    /// A browser vault's rows.
    Vault(SnapshotStore),
    /// A database that could not be reopened after it was rewritten (security review D, M2): every
    /// read and write fails with the reason, so nothing is acknowledged that cannot be saved.
    #[cfg(feature = "native")]
    Closed(String),
}

/// The wallet database, on disk or in a browser vault.
pub(crate) struct Store {
    backend: Backend,
    /// Tests only: every commit fails, as a full disk would make it.
    #[cfg(test)]
    pub(crate) fail_commits: bool,
}

/// A placeholder (an empty, sealed vault), while a wallet is rebuilt in place.
impl Default for Store {
    fn default() -> Self {
        Self::vault(SnapshotStore::default())
    }
}

impl Store {
    const fn of(backend: Backend) -> Self {
        Self {
            backend,
            #[cfg(test)]
            fail_commits: false,
        }
    }

    /// A browser vault's rows.
    pub(crate) const fn vault(s: SnapshotStore) -> Self {
        Self::of(Backend::Vault(s))
    }

    /// A new `wallet.redb`, mode 0600 from the start; encrypted under `crypt` when given.
    #[cfg(feature = "native")]
    pub(crate) fn create(path: &Path, crypt: Option<(DbHeader, Sealer)>) -> Result<Self> {
        redb::RedbStore::create(path, crypt).map(|s| Self::of(Backend::Redb(s)))
    }

    /// Open `wallet.redb`; an encrypted one opens sealed (see [`Store::set_sealer`]).
    #[cfg(feature = "native")]
    pub(crate) fn open(path: &Path) -> Result<Self> {
        redb::RedbStore::open(path).map(|s| Self::of(Backend::Redb(s)))
    }

    /// A plaintext meta record (readable while sealed only for [`PLAIN_META`]).
    #[cfg(feature = "native")]
    pub(crate) fn plain_meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(s) => s.plain_meta(key),
            Backend::Vault(s) => Ok(s.plain_meta(key)),
            #[cfg(feature = "native")]
            Backend::Closed(why) => Err(WalletError::Db(why.clone())),
        }
    }

    /// Whether the database at `path` holds no record: none was ever written to it.
    #[cfg(feature = "native")]
    pub(crate) fn is_blank(path: &Path) -> Result<bool> {
        redb::RedbStore::is_blank(path)
    }

    /// Record the SHA-256 of the `wallet.ltw` a new wallet's database is made with.
    #[cfg(feature = "native")]
    pub(crate) fn set_key_file(&self, id: &[u8; 32]) -> Result<()> {
        match &self.backend {
            Backend::Redb(s) => s.set_key_file(id),
            Backend::Vault(_) => Ok(()),
            Backend::Closed(why) => Err(WalletError::Db(why.clone())),
        }
    }

    /// The SHA-256 of the `wallet.ltw` this database was made with, if it was recorded.
    #[cfg(feature = "native")]
    pub(crate) fn key_file(&self) -> Result<Option<[u8; 32]>> {
        match &self.backend {
            Backend::Redb(s) => s.key_file(),
            Backend::Vault(_) => Ok(None),
            Backend::Closed(why) => Err(WalletError::Db(why.clone())),
        }
    }

    /// A closed store: it could not be reopened, and fails every read and write with `why`.
    #[cfg(feature = "native")]
    pub(crate) fn closed(why: String) -> Self {
        Self::of(Backend::Closed(why))
    }

    /// Why this store refuses everything, when it was closed after a failed reopen.
    pub(crate) fn refusal(&self) -> Option<&str> {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Closed(why) => Some(why),
            _ => None,
        }
    }

    /// True for a browser vault.
    pub(crate) const fn is_vault(&self) -> bool {
        matches!(self.backend, Backend::Vault(_))
    }

    /// True for an encrypted database (a vault always is).
    pub(crate) const fn is_encrypted(&self) -> bool {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(s) => s.is_encrypted(),
            Backend::Vault(_) => true,
            #[cfg(feature = "native")]
            Backend::Closed(_) => true,
        }
    }

    /// True for an encrypted database whose keys are not in memory.
    pub(crate) fn is_sealed(&self) -> bool {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(s) => s.is_sealed(),
            Backend::Vault(s) => s.is_sealed(),
            #[cfg(feature = "native")]
            Backend::Closed(_) => true,
        }
    }

    /// The key header of an encrypted `wallet.redb`.
    #[cfg(feature = "native")]
    pub(crate) fn header(&self) -> Option<&DbHeader> {
        match &self.backend {
            Backend::Redb(s) => s.header(),
            Backend::Vault(_) => None,
            #[cfg(feature = "native")]
            Backend::Closed(_) => None,
        }
    }

    /// The format version this database is written with.
    pub(crate) const fn version(&self) -> u32 {
        if self.is_vault() {
            DB_VERSION_VAULT
        } else if self.is_encrypted() {
            DB_VERSION_ENCRYPTED
        } else {
            DB_VERSION
        }
    }

    /// Give an encrypted `wallet.redb` its keys (checked against the header by
    /// [`Sealer::unlock`]).
    #[cfg(feature = "native")]
    pub(crate) fn set_sealer(&mut self, sealer: Sealer) {
        if let Backend::Redb(s) = &mut self.backend {
            s.set_sealer(sealer);
        }
    }

    /// Open a vault's rows with `sealer` and read them all (see [`SnapshotStore::unseal`]).
    pub(crate) fn unseal_vault(&mut self, sealer: Sealer) -> Result<Loaded> {
        match &mut self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(_) => Err(WalletError::Db("not a browser vault".into())),
            Backend::Vault(s) => s.unseal(sealer),
            #[cfg(feature = "native")]
            Backend::Closed(why) => Err(WalletError::Db(why.clone())),
        }
    }

    /// The keys of an encrypted database that is unlocked.
    #[cfg(feature = "native")]
    pub(crate) fn keys(&self) -> Option<Sealer> {
        match &self.backend {
            Backend::Redb(s) => s.keys(),
            Backend::Vault(_) => None,
            #[cfg(feature = "native")]
            Backend::Closed(_) => None,
        }
    }

    /// Forget the keys of an encrypted database: it is sealed again.
    pub(crate) fn forget_keys(&mut self) {
        match &mut self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(s) => s.forget_keys(),
            Backend::Vault(s) => s.forget_keys(),
            #[cfg(feature = "native")]
            Backend::Closed(_) => {}
        }
    }

    /// Everything in the database (an encrypted one must be unlocked).
    #[cfg(feature = "native")]
    pub(crate) fn load(&self) -> Result<Loaded> {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(s) => s.load(),
            Backend::Vault(s) => s.load(),
            #[cfg(feature = "native")]
            Backend::Closed(why) => Err(WalletError::Db(why.clone())),
        }
    }

    /// Apply `b` atomically: durably on disk; for a vault, queued for the host
    /// ([`Store::take_vault_changes`]). An encrypted database refuses to write while sealed.
    pub(crate) fn commit(&mut self, b: &Batch) -> Result<()> {
        if b.is_empty() {
            return Ok(());
        }
        #[cfg(test)]
        if self.fail_commits {
            return Err(WalletError::Db("commits fail in this test".into()));
        }
        match &mut self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(s) => s.commit(b),
            Backend::Vault(s) => s.commit(b),
            #[cfg(feature = "native")]
            Backend::Closed(why) => Err(WalletError::Db(why.clone())),
        }
    }

    /// A vault's id.
    #[cfg_attr(not(feature = "native"), allow(clippy::unnecessary_wraps))]
    pub(crate) const fn vault_id(&self) -> Option<[u8; 16]> {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(_) | Backend::Closed(_) => None,
            Backend::Vault(s) => Some(s.id()),
        }
    }

    /// A vault's epoch, while unlocked.
    pub(crate) fn vault_epoch(&self) -> Option<u64> {
        match &self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(_) | Backend::Closed(_) => None,
            Backend::Vault(s) => s.epoch(),
        }
    }

    /// A vault's row changes not yet taken by its host (none on disk).
    pub(crate) fn take_vault_changes(&mut self) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
        match &mut self.backend {
            #[cfg(feature = "native")]
            Backend::Redb(_) | Backend::Closed(_) => Vec::new(),
            Backend::Vault(s) => s.take_changes(),
        }
    }

    /// Write everything in `loaded` to a new `wallet.redb` at `path`, encrypted under `crypt` when
    /// given, plaintext otherwise, in one durable commit. The caller renames it into place.
    #[cfg(feature = "native")]
    pub(crate) fn write_copy(
        path: &Path,
        loaded: Loaded,
        crypt: Option<(DbHeader, Sealer)>,
    ) -> Result<()> {
        let mut store = Self::create(path, crypt)?;
        let mut b = Batch {
            meta: loaded
                .meta
                .into_iter()
                .filter(|(k, _)| k != DBCRYPT_META && k != "version")
                .collect(),
            keys: loaded.keys,
            blocks: loaded.blocks,
            txs: loaded.txs,
            labels: loaded
                .labels
                .into_iter()
                .map(|(k, v)| (k, Some(v)))
                .collect(),
            savings: loaded.savings,
            swaps: loaded.swaps,
            ..Batch::default()
        };
        b.meta
            .push(("version".into(), store.version().to_le_bytes().to_vec()));
        store.commit(&b)
    }
}

impl Loaded {
    /// Add one record read from the database.
    pub(crate) fn push_row(&mut self, kind: RowKind, key: Vec<u8>, value: &[u8]) -> Result<()> {
        match kind {
            RowKind::Meta => self.meta.push((
                String::from_utf8(key).map_err(|e| corrupt("meta key", e))?,
                value.to_vec(),
            )),
            RowKind::Key => {
                let program: [u8; 32] = key
                    .as_slice()
                    .try_into()
                    .map_err(|e| corrupt("key id", e))?;
                self.keys
                    .push((program, decode(value).map_err(|e| corrupt("key", e))?));
            }
            RowKind::Tx => {
                let rec: TxRecord = decode(value).map_err(|e| corrupt("transaction", e))?;
                if rec.tx.txid().as_bytes().as_slice() != key.as_slice() {
                    return Err(corrupt("transaction", "stored under another txid"));
                }
                self.txs.push(rec);
            }
            RowKind::Label => self.labels.push((
                String::from_utf8(key).map_err(|e| corrupt("label key", e))?,
                String::from_utf8(value.to_vec()).map_err(|e| corrupt("label", e))?,
            )),
            RowKind::Swap => self.swaps.push((key, value.to_vec())),
            RowKind::Block | RowKind::Epoch => {
                return Err(corrupt(
                    "row",
                    "a block or epoch row outside a browser vault",
                ));
            }
            RowKind::Savings => {
                let program: [u8; 32] = key
                    .as_slice()
                    .try_into()
                    .map_err(|e| corrupt("savings id", e))?;
                let k: SavingsKey = decode(value).map_err(|e| corrupt("savings key", e))?;
                if k.program() != program {
                    return Err(corrupt("savings key", "does not match its program"));
                }
                self.savings.push((program, k));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use ltr_primitives::encode::decode;

    /// Found by `fuzz/fuzz_targets/disk.rs`: a dropped record with a block position decoded,
    /// and re-encoded differently (two encodings for one record).
    #[test]
    fn unconfirmed_records_have_one_encoding() {
        let bytes =
            hex::decode("020aff000000510000000000f8ff1803000000000100000000000000010000").unwrap();
        assert!(decode::<TxRecord>(&bytes).is_err());
        for status in [
            TxStatus::Pending,
            TxStatus::Dropped,
            TxStatus::Confirmed { height: 7, pos: 1 },
        ] {
            let rec = TxRecord {
                tx: ltr_consensus::testkit::coinbase(1, vec![], b"x"),
                status,
                time: 9,
            };
            let back: TxRecord = decode(&rec.encode()).unwrap();
            assert_eq!(back.status, rec.status);
        }
    }
}
