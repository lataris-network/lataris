//! `wallet.redb`, the native wallet database: plaintext tables, or [WAL-13] sealed rows.

use std::path::Path;
use std::sync::Arc;

use ::redb::{
    Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition, TableHandle,
};
use ltr_primitives::encode::Encode;

use super::{Batch, DBCRYPT_META, Loaded, PLAIN_META, corrupt};
use crate::dbseal::{DbHeader, RowKind, Sealer};
use crate::error::Result;
use crate::error::WalletError;

const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const KEYS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("keys");
const BLOCKS: TableDefinition<'_, u32, &[u8]> = TableDefinition::new("blocks");
const TXS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("txs");
const LABELS: TableDefinition<'_, &str, &str> = TableDefinition::new("labels");
/// Savings keys ([WAL-12]) by program. A table of its own: wallets made before it have none,
/// and the key pool's records keep their encoding.
const SAVINGS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("savings");
/// Swap rows (docs/SWAPS.md, [`RowKind::Swap`]) by key. A table of its own: wallets made before
/// swaps have none.
const SWAPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("swaps");
/// Which `wallet.ltw` a new wallet's database was made with ([`KEY_FILE`]), in plaintext in an
/// encrypted one too. Read only until the wallet is made. A table of its own: earlier releases
/// never open it.
const CREATION: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("creation");
/// The key in [`CREATION`] of that file's SHA-256.
const KEY_FILE: &str = "key_file";
/// Sealed rows of an encrypted database ([WAL-13]), by row id.
const SEALED: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("sealed");

/// The key state of an encrypted database.
struct Crypt {
    header: DbHeader,
    /// The keys, while the wallet is unlocked.
    sealer: Option<Sealer>,
}

pub(crate) struct RedbStore {
    db: Arc<Database>,
    crypt: Option<Crypt>,
}

impl RedbStore {
    /// A new database, mode 0600 from the start; encrypted under `crypt` when given.
    pub(crate) fn create(path: &Path, crypt: Option<(DbHeader, Sealer)>) -> Result<Self> {
        // redb makes the file with the default mode (readable by others under a usual umask):
        // make it first, empty and private, and let redb fill it in.
        // A new file: never one that is there already, another wallet's (finding W-2).
        crate::perms::create_new_private_file(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                WalletError::AlreadyExists(path.display().to_string())
            } else {
                e.into()
            }
        })?;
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
        })
    }

    /// Open a database; an encrypted one opens sealed (see [`RedbStore::set_sealer`]).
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
        })
    }

    /// Whether the database at `path` holds no record but the key header an encrypted one starts
    /// with ([`RedbStore::create`] stopped before a wallet was written to it).
    pub(crate) fn is_blank(path: &Path) -> Result<bool> {
        let db = Database::open(path)?;
        let txn = db.begin_read()?;
        if txn.list_multimap_tables()?.next().is_some() {
            return Ok(false);
        }
        for table in txn.list_tables()? {
            if table.name() == META.name() {
                for item in txn.open_table(META)?.iter()? {
                    if item?.0.value() != DBCRYPT_META {
                        return Ok(false);
                    }
                }
            } else if !txn.open_untyped_table(table)?.is_empty()? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Record the SHA-256 of the `wallet.ltw` this new database is made with.
    pub(crate) fn set_key_file(&self, id: &[u8; 32]) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(CREATION)?.insert(KEY_FILE, id.as_slice())?;
        txn.commit()?;
        Ok(())
    }

    /// What [`RedbStore::set_key_file`] recorded.
    pub(crate) fn key_file(&self) -> Result<Option<[u8; 32]>> {
        let txn = self.db.begin_read()?;
        let table = match txn.open_table(CREATION) {
            Ok(table) => table,
            Err(::redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        table
            .get(KEY_FILE)?
            .map(|v| v.value().try_into().map_err(|e| corrupt("key file", e)))
            .transpose()
    }

    /// A plaintext meta record (readable while sealed only for [`PLAIN_META`]).
    pub(crate) fn plain_meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let txn = self.db.begin_read()?;
        let meta = txn.open_table(META)?;
        Ok(meta.get(key)?.map(|v| v.value().to_vec()))
    }

    /// True for an encrypted database.
    pub(crate) const fn is_encrypted(&self) -> bool {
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

    /// Give an encrypted database its keys (checked against the header by
    /// [`Sealer::unlock`]).
    pub(crate) fn set_sealer(&mut self, sealer: Sealer) {
        if let Some(c) = &mut self.crypt {
            c.sealer = Some(sealer);
        }
    }

    /// Forget the keys of an encrypted database.
    pub(crate) fn forget_keys(&mut self) {
        if let Some(c) = &mut self.crypt {
            c.sealer = None;
        }
    }

    /// The keys in memory, when the database is encrypted and unlocked.
    pub(crate) fn keys(&self) -> Option<Sealer> {
        self.crypt.as_ref().and_then(|c| c.sealer.clone())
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
            out.blocks.push((
                k.value(),
                ltr_primitives::BlockHash(ltr_crypto::Hash256::from_bytes(hash)),
            ));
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
        // A wallet made before savings keys (or swaps) existed has no table yet.
        for (table, kind) in [(SAVINGS, RowKind::Savings), (SWAPS, RowKind::Swap)] {
            match txn.open_table(table) {
                Ok(table) => {
                    for item in table.iter()? {
                        let (k, v) = item?;
                        out.push_row(kind, k.value().to_vec(), v.value())?;
                    }
                }
                Err(::redb::TableError::TableDoesNotExist(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    /// Apply `b` atomically and durably. An encrypted database seals every record but the
    /// [`PLAIN_META`] ones and the block hashes, and refuses to write while sealed.
    pub(crate) fn commit(&self, b: &Batch) -> Result<()> {
        let sealer = self.sealer()?;
        let txn = self.db.begin_write()?;
        {
            let mut blocks = txn.open_table(BLOCKS)?;
            if let Some(from) = b.blocks_from {
                blocks.retain_in(from.., |_, _| false)?;
            }
            for h in &b.blocks_remove {
                blocks.remove(*h)?;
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
                for (key, value) in &b.swaps {
                    put(RowKind::Swap, key, value)?;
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
                if !b.swaps.is_empty() {
                    let mut swaps = txn.open_table(SWAPS)?;
                    for (key, value) in &b.swaps {
                        swaps.insert(key.as_slice(), value.as_slice())?;
                    }
                }
            }
        }
        txn.commit()?;
        Ok(())
    }
}
