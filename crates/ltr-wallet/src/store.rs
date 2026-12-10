//! The wallet database (`wallet.redb`): public key pool, transactions, synced block hashes,
//! labels. It holds no secrets; those are only in the encrypted `wallet.ltw` ([WAL-3]).
//!
//! An encrypted database ([WAL-13], [`crate::dbseal`]) keeps the same tables, but only the
//! plaintext meta records [`PLAIN_META`] and the synced block hashes are stored as they are;
//! every other record is a sealed row of the `sealed` table, readable only with the key.

use std::path::Path;
use std::sync::Arc;

use ltr_crypto::mldsa::{PUBLIC_KEY_LEN, PublicKey};
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader};
use ltr_primitives::{BlockHash, Transaction, decode};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

use crate::dbseal::{DbHeader, RowKind, Sealer};
use crate::derive::KeyPath;
use crate::error::{Result, WalletError};
use crate::savings::SavingsKey;

const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const KEYS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("keys");
const BLOCKS: TableDefinition<'_, u32, &[u8]> = TableDefinition::new("blocks");
const TXS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("txs");
const LABELS: TableDefinition<'_, &str, &str> = TableDefinition::new("labels");
/// Savings keys ([WAL-12]) by program. A table of its own: wallets made before it have none,
/// and the key pool's records keep their encoding.
const SAVINGS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("savings");
/// Sealed rows of an encrypted database ([WAL-13]), by row id.
const SEALED: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("sealed");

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
    pub(crate) txs: Vec<TxRecord>,
    pub(crate) labels: Vec<(String, Option<String>)>,
    pub(crate) savings: Vec<([u8; 32], SavingsKey)>,
}

impl Batch {
    pub(crate) fn is_empty(&self) -> bool {
        self.meta.is_empty()
            && self.meta_remove.is_empty()
            && self.keys.is_empty()
            && self.blocks.is_empty()
            && self.blocks_from.is_none()
            && self.txs.is_empty()
            && self.labels.is_empty()
            && self.savings.is_empty()
    }
}

fn corrupt(what: &str, e: impl std::fmt::Display) -> WalletError {
    WalletError::Db(format!("{what}: {e}"))
}

/// The key state of an encrypted database.
struct Crypt {
    header: DbHeader,
    /// The keys, while the wallet is unlocked.
    sealer: Option<Sealer>,
}

pub(crate) struct Store {
    db: Arc<Database>,
    crypt: Option<Crypt>,
    /// Tests only: every commit fails, as a full disk would make it.
    #[cfg(test)]
    pub(crate) fail_commits: bool,
}

impl Store {
    /// A new database, mode 0600 from the start; encrypted under `crypt` when given.
    pub(crate) fn create(path: &Path, crypt: Option<(DbHeader, Sealer)>) -> Result<Self> {
        // redb makes the file with the default mode (readable by others under a usual umask):
        // make it first, empty and private, and let redb fill it in.
        crate::perms::create_private_file(path)?;
        let db = Database::create(path)?;
        let txn = db.begin_write()?;
        {
            let mut meta = txn.open_table(META)?;
            if let Some((header, _)) = &crypt {
                meta.insert(DBCRYPT_META, header.encode().as_slice())?;
                txn.open_table(SEALED)?;
            }
        }
        txn.open_table(KEYS)?;
        txn.open_table(BLOCKS)?;
        txn.open_table(TXS)?;
        txn.open_table(LABELS)?;
        txn.open_table(SAVINGS)?;
        txn.commit()?;
        Ok(Self {
            db: Arc::new(db),
            crypt: crypt.map(|(header, sealer)| Crypt {
                header,
                sealer: Some(sealer),
            }),
            #[cfg(test)]
            fail_commits: false,
        })
    }

    /// Open a database; an encrypted one opens sealed (see [`Store::set_sealer`]).
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let db = Database::open(path)?;
        let header = {
            let txn = db.begin_read()?;
            let meta = txn.open_table(META)?;
            meta.get(DBCRYPT_META)?
                .map(|v| DbHeader::decode(v.value()))
                .transpose()?
        };
        Ok(Self {
            db: Arc::new(db),
            crypt: header.map(|header| Crypt {
                header,
                sealer: None,
            }),
            #[cfg(test)]
            fail_commits: false,
        })
    }

    /// A plaintext meta record (readable while sealed only for [`PLAIN_META`]).
    pub(crate) fn plain_meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let txn = self.db.begin_read()?;
        let meta = txn.open_table(META)?;
        Ok(meta.get(key)?.map(|v| v.value().to_vec()))
    }

    /// True for an encrypted database.
    pub(crate) fn is_encrypted(&self) -> bool {
        self.crypt.is_some()
    }

    /// True for an encrypted database whose keys are not in memory.
    pub(crate) fn is_sealed(&self) -> bool {
        self.crypt.as_ref().is_some_and(|c| c.sealer.is_none())
    }

    /// The key header of an encrypted database.
    pub(crate) fn header(&self) -> Option<&DbHeader> {
        self.crypt.as_ref().map(|c| &c.header)
    }

    /// The format version this database is written with.
    pub(crate) fn version(&self) -> u32 {
        if self.is_encrypted() {
            DB_VERSION_ENCRYPTED
        } else {
            DB_VERSION
        }
    }

    /// Give an encrypted database its keys (checked against the header by
    /// [`Sealer::unlock`]).
    pub(crate) fn set_sealer(&mut self, sealer: Sealer) {
        if let Some(c) = &mut self.crypt {
            c.sealer = Some(sealer);
        }
    }

    /// The same database without its keys.
    pub(crate) fn sealed_handle(&self) -> Self {
        Self {
            db: Arc::clone(&self.db),
            crypt: self.crypt.as_ref().map(|c| Crypt {
                header: c.header.clone(),
                sealer: None,
            }),
            #[cfg(test)]
            fail_commits: false,
        }
    }

    fn sealer(&self) -> Result<Option<&Sealer>> {
        match &self.crypt {
            None => Ok(None),
            Some(Crypt {
                sealer: Some(s), ..
            }) => Ok(Some(s)),
            Some(Crypt { sealer: None, .. }) => Err(WalletError::DbLocked),
        }
    }

    pub(crate) fn load(&self) -> Result<Loaded> {
        let sealer = self.sealer()?;
        let txn = self.db.begin_read()?;
        let mut out = Loaded::default();
        for item in txn.open_table(META)?.iter()? {
            let (k, v) = item?;
            // An encrypted database keeps only `PLAIN_META` in plaintext; every other record
            // there is unauthenticated, put there by someone else, and ignored (review round 2,
            // M5): the real ones are sealed rows.
            if sealer.is_some() && !PLAIN_META.contains(&k.value()) {
                tracing::warn!(
                    key = k.value(),
                    "ignored an unauthenticated plaintext record in an encrypted wallet database"
                );
                continue;
            }
            out.meta.push((k.value().to_owned(), v.value().to_vec()));
        }
        for item in txn.open_table(BLOCKS)?.iter()? {
            let (k, v) = item?;
            let hash: [u8; 32] = v.value().try_into().map_err(|e| corrupt("block hash", e))?;
            out.blocks
                .push((k.value(), BlockHash(ltr_crypto::Hash256::from_bytes(hash))));
        }
        if let Some(sealer) = sealer {
            for item in txn.open_table(SEALED)?.iter()? {
                let (id, v) = item?;
                let (kind, key, value) = sealer.open_row(id.value(), v.value())?;
                out.push_row(kind, key, &value)?;
            }
            return Ok(out);
        }
        for item in txn.open_table(KEYS)?.iter()? {
            let (k, v) = item?;
            out.push_row(RowKind::Key, k.value().to_vec(), v.value())?;
        }
        for item in txn.open_table(TXS)?.iter()? {
            let (k, v) = item?;
            out.push_row(RowKind::Tx, k.value().to_vec(), v.value())?;
        }
        for item in txn.open_table(LABELS)?.iter()? {
            let (k, v) = item?;
            out.labels
                .push((k.value().to_owned(), v.value().to_owned()));
        }
        // A wallet made before savings keys existed has no table yet.
        match txn.open_table(SAVINGS) {
            Ok(table) => {
                for item in table.iter()? {
                    let (k, v) = item?;
                    out.push_row(RowKind::Savings, k.value().to_vec(), v.value())?;
                }
            }
            Err(redb::TableError::TableDoesNotExist(_)) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(out)
    }

    /// Apply `b` atomically and durably. An encrypted database seals every record but the
    /// [`PLAIN_META`] ones and the block hashes, and refuses to write while sealed.
    pub(crate) fn commit(&self, b: &Batch) -> Result<()> {
        if b.is_empty() {
            return Ok(());
        }
        #[cfg(test)]
        if self.fail_commits {
            return Err(WalletError::Db("commits fail in this test".into()));
        }
        let sealer = self.sealer()?;
        let txn = self.db.begin_write()?;
        {
            let mut blocks = txn.open_table(BLOCKS)?;
            if let Some(from) = b.blocks_from {
                blocks.retain_in(from.., |_, _| false)?;
            }
            for (h, hash) in &b.blocks {
                blocks.insert(*h, hash.as_bytes().as_slice())?;
            }
            let mut meta = txn.open_table(META)?;
            if let Some(s) = sealer {
                let mut sealed = txn.open_table(SEALED)?;
                let mut put = |kind: RowKind, key: &[u8], value: &[u8]| -> Result<()> {
                    let (id, row) = s.seal_row(kind, key, value)?;
                    sealed.insert(id.as_slice(), row.as_slice())?;
                    Ok(())
                };
                for (k, v) in &b.meta {
                    if PLAIN_META.contains(&k.as_str()) {
                        meta.insert(k.as_str(), v.as_slice())?;
                    } else {
                        put(RowKind::Meta, k.as_bytes(), v)?;
                    }
                }
                for (program, entry) in &b.keys {
                    put(RowKind::Key, program, &entry.encode())?;
                }
                for rec in &b.txs {
                    put(RowKind::Tx, rec.tx.txid().as_bytes(), &rec.encode())?;
                }
                for (program, key) in &b.savings {
                    put(RowKind::Savings, program, &key.encode())?;
                }
                // Labels in the batch's order, as for a plaintext database and in memory: the
                // last change to an address wins (an import may clear one, then set it).
                for (k, v) in &b.labels {
                    let id = s.row_id(RowKind::Label, k.as_bytes());
                    match v {
                        Some(v) => {
                            let (_, row) =
                                s.seal_row(RowKind::Label, k.as_bytes(), v.as_bytes())?;
                            sealed.insert(id.as_slice(), row.as_slice())?;
                        }
                        None => {
                            sealed.remove(id.as_slice())?;
                        }
                    }
                }
                // Removals after the writes, as for a plaintext database.
                for k in &b.meta_remove {
                    if PLAIN_META.contains(&k.as_str()) {
                        meta.remove(k.as_str())?;
                    } else {
                        sealed.remove(s.row_id(RowKind::Meta, k.as_bytes()).as_slice())?;
                    }
                }
            } else {
                for (k, v) in &b.meta {
                    meta.insert(k.as_str(), v.as_slice())?;
                }
                for k in &b.meta_remove {
                    meta.remove(k.as_str())?;
                }
                let mut keys = txn.open_table(KEYS)?;
                for (program, entry) in &b.keys {
                    keys.insert(program.as_slice(), entry.encode().as_slice())?;
                }
                let mut txs = txn.open_table(TXS)?;
                for rec in &b.txs {
                    txs.insert(rec.tx.txid().as_bytes().as_slice(), rec.encode().as_slice())?;
                }
                let mut labels = txn.open_table(LABELS)?;
                for (k, v) in &b.labels {
                    match v {
                        Some(v) => labels.insert(k.as_str(), v.as_str())?,
                        None => labels.remove(k.as_str())?,
                    };
                }
                if !b.savings.is_empty() {
                    let mut savings = txn.open_table(SAVINGS)?;
                    for (program, key) in &b.savings {
                        savings.insert(program.as_slice(), key.encode().as_slice())?;
                    }
                }
            }
        }
        txn.commit()?;
        Ok(())
    }

    /// Write everything in `loaded` to a new database at `path`, encrypted under `crypt` when
    /// given, plaintext otherwise, in one durable commit. The caller renames it into place.
    pub(crate) fn write_copy(
        path: &Path,
        loaded: Loaded,
        crypt: Option<(DbHeader, Sealer)>,
    ) -> Result<()> {
        let store = Self::create(path, crypt)?;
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
            ..Batch::default()
        };
        b.meta
            .push(("version".into(), store.version().to_le_bytes().to_vec()));
        store.commit(&b)
    }
}

impl Loaded {
    /// Add one record read from the database.
    fn push_row(&mut self, kind: RowKind, key: Vec<u8>, value: &[u8]) -> Result<()> {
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
