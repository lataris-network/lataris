//! Swap records in redb (design §5.1): every write is committed (fsynced) before it returns, so
//! the engine's "persist, then broadcast" holds. Back up `swaps.redb`: it holds the signed terms;
//! the keys come again from the seed.

use std::path::Path;

use ltr_swap::eth::record::EvmSwapRecord;
use ltr_swap::eth::store::{EvmSwapStore, check_newer_evm};
use ltr_swap::record::SwapRecord;
use ltr_swap::store::{SwapStore, check_newer};
use ltr_swap::{Result, SwapError};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

const SWAPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("swaps");
const EVM_SWAPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("evm_swaps");
const META: TableDefinition<'_, &str, u32> = TableDefinition::new("meta");
const COUNTER: &str = "counter";

/// Records in a redb database.
pub struct RedbStore {
    db: Database,
}

fn err(e: impl std::fmt::Display) -> SwapError {
    SwapError::Store(e.to_string())
}

impl RedbStore {
    /// Open (creating) the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::create(path).map_err(err)?;
        let tx = db.begin_write().map_err(err)?;
        tx.open_table(SWAPS).map_err(err)?;
        tx.open_table(EVM_SWAPS).map_err(err)?;
        tx.open_table(META).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(Self { db })
    }

    fn set_counter(&self, f: impl Fn(u32) -> Result<(u32, u32)>) -> Result<u32> {
        let tx = self.db.begin_write().map_err(err)?;
        let out = {
            let mut t = tx.open_table(META).map_err(err)?;
            let now = t.get(COUNTER).map_err(err)?.map_or(0, |v| v.value());
            let (out, next) = f(now)?;
            t.insert(COUNTER, next).map_err(err)?;
            out
        };
        tx.commit().map_err(err)?;
        Ok(out)
    }
}

impl SwapStore for RedbStore {
    fn next_index(&self) -> Result<u32> {
        self.set_counter(|n| {
            Ok((
                n,
                n.checked_add(1)
                    .ok_or_else(|| SwapError::overflow("counter"))?,
            ))
        })
    }

    fn bump_index_past(&self, n: u32) -> Result<()> {
        let want = n
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("counter"))?;
        self.set_counter(|now| Ok((now, now.max(want)))).map(|_| ())
    }

    fn put(&self, record: &SwapRecord) -> Result<()> {
        let bytes = serde_json::to_vec(record).map_err(err)?;
        // One write transaction at a time: the version check and the write are one step.
        let tx = self.db.begin_write().map_err(err)?;
        {
            let mut t = tx.open_table(SWAPS).map_err(err)?;
            let stored: Option<SwapRecord> = match t.get(record.id.as_slice()).map_err(err)? {
                Some(v) => Some(serde_json::from_slice(v.value()).map_err(err)?),
                None => None,
            };
            check_newer(stored.as_ref(), record)?;
            t.insert(record.id.as_slice(), bytes.as_slice())
                .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<SwapRecord>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(SWAPS).map_err(err)?;
        let Some(v) = t.get(id.as_slice()).map_err(err)? else {
            return Ok(None);
        };
        serde_json::from_slice(v.value()).map(Some).map_err(err)
    }

    fn list(&self) -> Result<Vec<SwapRecord>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(SWAPS).map_err(err)?;
        let mut out = Vec::new();
        for row in t.iter().map_err(err)? {
            let (_, v) = row.map_err(err)?;
            out.push(serde_json::from_slice(v.value()).map_err(err)?);
        }
        Ok(out)
    }
}

impl EvmSwapStore for RedbStore {
    fn put(&self, record: &EvmSwapRecord) -> Result<()> {
        let bytes = serde_json::to_vec(record).map_err(err)?;
        // One write transaction at a time: the version check and the write are one step.
        let tx = self.db.begin_write().map_err(err)?;
        {
            let mut t = tx.open_table(EVM_SWAPS).map_err(err)?;
            let stored: Option<EvmSwapRecord> = match t.get(record.id.as_slice()).map_err(err)? {
                Some(v) => Some(serde_json::from_slice(v.value()).map_err(err)?),
                None => None,
            };
            check_newer_evm(stored.as_ref(), record)?;
            t.insert(record.id.as_slice(), bytes.as_slice())
                .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<EvmSwapRecord>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(EVM_SWAPS).map_err(err)?;
        let Some(v) = t.get(id.as_slice()).map_err(err)? else {
            return Ok(None);
        };
        serde_json::from_slice(v.value()).map(Some).map_err(err)
    }

    fn list(&self) -> Result<Vec<EvmSwapRecord>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(EVM_SWAPS).map_err(err)?;
        let mut out = Vec::new();
        for row in t.iter().map_err(err)? {
            let (_, v) = row.map_err(err)?;
            out.push(serde_json::from_slice(v.value()).map_err(err)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn counter_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("swaps.redb");
        {
            let s = RedbStore::open(&p).unwrap();
            assert_eq!(s.next_index().unwrap(), 0);
            assert_eq!(s.next_index().unwrap(), 1);
            s.bump_index_past(9).unwrap();
        }
        let s = RedbStore::open(&p).unwrap();
        assert_eq!(s.next_index().unwrap(), 10);
        assert_eq!(SwapStore::list(&s).unwrap().len(), 0);
        assert_eq!(SwapStore::get(&s, &[0; 16]).unwrap(), None);
    }

    #[test]
    fn redb_evm_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("swaps.redb");
        let rec: EvmSwapRecord = serde_json::from_str(EVM_RECORD).unwrap();
        {
            let s = RedbStore::open(&p).unwrap();
            EvmSwapStore::put(&s, &rec).unwrap();
        }
        let s = RedbStore::open(&p).unwrap();
        assert_eq!(EvmSwapStore::get(&s, &rec.id).unwrap().unwrap(), rec);
        assert_eq!(EvmSwapStore::list(&s).unwrap().len(), 1);
        assert!(
            matches!(EvmSwapStore::put(&s, &rec), Err(SwapError::Stale(_))),
            "a write that is not newer is refused"
        );
        assert_eq!(
            SwapStore::list(&s).unwrap().len(),
            0,
            "the Bitcoin pairs' table is apart"
        );
    }

    const EVM_RECORD: &str = r#"{"id":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"role":"maker","n":0,"terms":{"bytes":"01","signature":"02"},"maker_pk":"03","state":"accepted","ltr_lock":null,"ltr_outpoint":null,"ltr_claim":null,"ltr_refund":null,"eth_memo":"","eth_lock":null,"eth_txs":[],"preimage":null,"payout_ltr":"x","payout_eth":"0x0000000000000000000000000000000000000001","memo_nonce":[0,0,0,0],"maker_url":null,"sibling":null,"restored":false,"attention":[],"log":[]}"#;

    #[test]
    fn a_stale_write_never_replaces_a_newer_record() {
        use ltr_swap::record::{Payout, Role, State};
        let dir = tempfile::tempdir().unwrap();
        let s = RedbStore::open(&dir.path().join("swaps.redb")).unwrap();
        let base = SwapRecord {
            id: [7; 16],
            role: Role::Maker,
            n: 0,
            terms: ltr_swap::terms::Signed {
                bytes: vec![1],
                signature: vec![2],
            },
            maker_pk: vec![3],
            state: State::Accepted,
            own_lock: None,
            own_outpoint: None,
            other_outpoint: None,
            claim: None,
            refund_ladder: Vec::new(),
            refund: None,
            cpfp: None,
            bumped_at: None,
            preimage: None,
            payout: Payout {
                btc_script: vec![0, 20],
                ltr_address: "a".into(),
            },
            memo_nonce: [0; 4],
            maker_url: None,
            sibling: None,
            restored: false,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
        };
        SwapStore::put(&s, &base).unwrap();
        assert!(SwapStore::put(&s, &base).is_err(), "created once");
        // An abort stores Abandoned as version 1; a step that read version 0 then tries Locked.
        let mut abandoned = base.clone();
        abandoned.state = State::Abandoned;
        abandoned.version = 1;
        SwapStore::put(&s, &abandoned).unwrap();
        let mut locked = base;
        locked.state = State::Locked;
        locked.version = 1;
        assert!(matches!(
            SwapStore::put(&s, &locked),
            Err(SwapError::Stale(_))
        ));
        assert_eq!(
            SwapStore::get(&s, &[7; 16]).unwrap().unwrap().state,
            State::Abandoned
        );
    }
}
