//! The optional transaction index (`--txindex`): txid → hash of the block that holds it, in its own
//! redb file, with the hash of the last block it covers. Writes are atomic: the entries of a batch
//! of blocks and the new best-block marker commit together.

use std::fs;
use std::path::Path;

use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};

use crate::integrity::Contained;
use crate::{Result, Store, contain};

const TXS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("txs");
const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const BEST: &str = "best_block";

/// One change: insert `txid → block`, or remove `txid` if it still points at `block`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxIndexChange<'a> {
    /// The transaction is in this block.
    Add {
        /// Transaction id.
        txid: &'a [u8],
        /// Block hash.
        block: &'a [u8],
    },
    /// The block left the active chain.
    Remove {
        /// Transaction id.
        txid: &'a [u8],
        /// Block hash.
        block: &'a [u8],
    },
}

/// The transaction-index database.
pub struct TxIndexDb {
    // Closing is contained too: it writes to the file.
    db: Contained<Database>,
}

impl TxIndexDb {
    /// Open or create it at `path`. Every call into redb is [`contain`]ed ([CHAIN-7]).
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        contain(Store::TxIndex, "opening the transaction index", || {
            let db = Database::create(path)?;
            let txn = db.begin_write()?;
            {
                txn.open_table(TXS)?;
                txn.open_table(META)?;
            }
            txn.commit()?;
            Ok(Self {
                db: Contained::new(db, Store::TxIndex, "closing the transaction index"),
            })
        })
    }

    /// Empty the index (its entries and its marker) in one transaction: the index is built
    /// again from genesis. For an index whose last block the chain does not know (the chain was
    /// deleted and synced again, say).
    pub fn reset(&self) -> Result<()> {
        contain(Store::TxIndex, "emptying the transaction index", || {
            let mut txn = self.db.get()?.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            txn.delete_table(TXS)?;
            txn.delete_table(META)?;
            txn.open_table(TXS)?;
            txn.open_table(META)?;
            txn.commit()?;
            Ok(())
        })
    }

    /// The last block the index covers, if any.
    pub fn best_block(&self) -> Result<Option<Vec<u8>>> {
        contain(Store::TxIndex, "reading the transaction index", || {
            let txn = self.db.get()?.begin_read()?;
            let table = txn.open_table(META)?;
            Ok(table.get(BEST)?.map(|v| v.value().to_vec()))
        })
    }

    /// The block holding `txid`, if indexed.
    pub fn get(&self, txid: &[u8]) -> Result<Option<Vec<u8>>> {
        contain(Store::TxIndex, "reading the transaction index", || {
            let txn = self.db.get()?.begin_read()?;
            let table = txn.open_table(TXS)?;
            Ok(table.get(txid)?.map(|v| v.value().to_vec()))
        })
    }

    /// Apply `changes` in order and set the best-block marker, in one transaction.
    pub fn apply(&self, changes: &[TxIndexChange<'_>], best_block: &[u8]) -> Result<()> {
        contain(Store::TxIndex, "writing the transaction index", || {
            let mut txn = self.db.get()?.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            {
                let mut txs = txn.open_table(TXS)?;
                for c in changes {
                    match *c {
                        TxIndexChange::Add { txid, block } => {
                            txs.insert(txid, block)?;
                        }
                        TxIndexChange::Remove { txid, block } => {
                            let current = txs.get(txid)?.map(|v| v.value().to_vec());
                            if current.as_deref() == Some(block) {
                                txs.remove(txid)?;
                            }
                        }
                    }
                }
                let mut meta = txn.open_table(META)?;
                meta.insert(BEST, best_block)?;
            }
            txn.commit()?;
            Ok(())
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn add_remove_and_marker_commit_together() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("indexes/txindex.redb");
        let db = TxIndexDb::open(&path).unwrap();
        assert_eq!(db.best_block().unwrap(), None);
        let (t1, t2, b1, b2) = ([1u8; 32], [2u8; 32], [0xB1u8; 32], [0xB2u8; 32]);
        db.apply(
            &[
                TxIndexChange::Add {
                    txid: &t1,
                    block: &b1,
                },
                TxIndexChange::Add {
                    txid: &t2,
                    block: &b1,
                },
            ],
            &b1,
        )
        .unwrap();
        assert_eq!(db.get(&t1).unwrap().as_deref(), Some(&b1[..]));
        // The same transaction later confirmed in b2 (after a reorganisation): removing it for b1
        // must not remove the b2 entry.
        db.apply(
            &[TxIndexChange::Add {
                txid: &t2,
                block: &b2,
            }],
            &b2,
        )
        .unwrap();
        db.apply(
            &[
                TxIndexChange::Remove {
                    txid: &t1,
                    block: &b1,
                },
                TxIndexChange::Remove {
                    txid: &t2,
                    block: &b1,
                },
            ],
            &b2,
        )
        .unwrap();
        assert_eq!(db.get(&t1).unwrap(), None);
        assert_eq!(db.get(&t2).unwrap().as_deref(), Some(&b2[..]));
        drop(db);
        let db = TxIndexDb::open(&path).unwrap();
        assert_eq!(db.best_block().unwrap().as_deref(), Some(&b2[..]));
        // Reset: entries and marker go together, and stay gone.
        db.reset().unwrap();
        assert_eq!(db.best_block().unwrap(), None);
        assert_eq!(db.get(&t2).unwrap(), None);
        drop(db);
        let db = TxIndexDb::open(&path).unwrap();
        assert_eq!(db.best_block().unwrap(), None);
    }
}
