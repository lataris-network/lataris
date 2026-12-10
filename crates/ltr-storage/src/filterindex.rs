//! The optional compact block filter index (`--blockfilterindex`, [P2P-20]): block hash → filter
//! and filter header, in its own redb file, with the hash of the last active block it covers.
//! Filters of blocks that left the active chain stay: a filter depends only on its block.

use std::fs;
use std::path::Path;

use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};

use crate::integrity::Contained;
use crate::{Result, Store, contain};

const FILTERS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("filters");
const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const BEST: &str = "best_block";

/// The filter-index database. A value is `filter header (32) ‖ filter`.
pub struct FilterIndexDb {
    // Closing is contained too: it writes to the file.
    db: Contained<Database>,
}

impl FilterIndexDb {
    /// Open or create it at `path`. Every call into redb is [`contain`]ed ([CHAIN-7]).
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        contain(Store::FilterIndex, "opening the block filter index", || {
            let db = Database::create(path)?;
            let txn = db.begin_write()?;
            {
                txn.open_table(FILTERS)?;
                txn.open_table(META)?;
            }
            txn.commit()?;
            Ok(Self {
                db: Contained::new(db, Store::FilterIndex, "closing the block filter index"),
            })
        })
    }

    /// Empty the index (its entries and its marker) in one transaction: the index is built
    /// again from genesis. For an index whose last block the chain does not know (the chain was
    /// deleted and synced again, say).
    pub fn reset(&self) -> Result<()> {
        contain(
            Store::FilterIndex,
            "emptying the block filter index",
            || {
                let mut txn = self.db.get()?.begin_write()?;
                txn.set_durability(Durability::Immediate)?;
                txn.delete_table(FILTERS)?;
                txn.delete_table(META)?;
                txn.open_table(FILTERS)?;
                txn.open_table(META)?;
                txn.commit()?;
                Ok(())
            },
        )
    }

    /// The last active block the index covers, if any.
    pub fn best_block(&self) -> Result<Option<Vec<u8>>> {
        contain(Store::FilterIndex, "reading the block filter index", || {
            let txn = self.db.get()?.begin_read()?;
            let table = txn.open_table(META)?;
            Ok(table.get(BEST)?.map(|v| v.value().to_vec()))
        })
    }

    /// The stored `header ‖ filter` of `block`, if any.
    pub fn get(&self, block: &[u8]) -> Result<Option<Vec<u8>>> {
        contain(Store::FilterIndex, "reading the block filter index", || {
            let txn = self.db.get()?.begin_read()?;
            let table = txn.open_table(FILTERS)?;
            Ok(table.get(block)?.map(|v| v.value().to_vec()))
        })
    }

    /// Store `entries` (block hash, `header ‖ filter`) and set the marker, in one transaction.
    pub fn apply(&self, entries: &[(Vec<u8>, Vec<u8>)], best_block: &[u8]) -> Result<()> {
        contain(Store::FilterIndex, "writing the block filter index", || {
            let mut txn = self.db.get()?.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            {
                let mut filters = txn.open_table(FILTERS)?;
                for (k, v) in entries {
                    filters.insert(k.as_slice(), v.as_slice())?;
                }
                let mut meta = txn.open_table(META)?;
                meta.insert(BEST, best_block)?;
            }
            txn.commit()?;
            Ok(())
        })
    }
}
