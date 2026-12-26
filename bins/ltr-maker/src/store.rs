//! Swap records in redb (design §5.1): every write is committed (fsynced) before it returns, so
//! the engine's "persist, then broadcast" holds. Back up `swaps.redb`: it holds the signed terms;
//! the keys come again from the seed.

use std::collections::HashMap;
use std::path::Path;

use ltr_swap::eth::engine::gas::{GasBook, TopUp};
use ltr_swap::eth::record::EvmSwapRecord;
use ltr_swap::eth::store::{EvmSwapStore, check_newer_evm};
use ltr_swap::record::SwapRecord;
use ltr_swap::rounds::{RoundBook, Rounds};
use ltr_swap::store::{Row, SwapStore, Unread, check_newer, sorted_out};
use ltr_swap::{Result, SwapError};
use redb::backends::InMemoryBackend;
use redb::{
    Database, DatabaseError, ReadOnlyDatabase, ReadTransaction, ReadableDatabase, ReadableTable,
    StorageBackend, TableDefinition, TableError,
};

const SWAPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("swaps");
const EVM_SWAPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("evm_swaps");
const META: TableDefinition<'_, &str, u32> = TableDefinition::new("meta");
const CLIENTS: TableDefinition<'_, &[u8], &str> = TableDefinition::new("clients");
const TOP_UPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("gas_top_ups");
const ROUNDS: TableDefinition<'_, &str, (u64, u32, u64)> = TableDefinition::new("rounds");
const COUNTER: &str = "counter";
/// The one row of `rounds`: when the service last ran, the first key index it locks, and since when.
const RAN: &str = "ran";

/// Records in a redb database.
pub struct RedbStore {
    db: Database,
}

fn err(e: impl std::fmt::Display) -> SwapError {
    SwapError::Store(e.to_string())
}

/// The rows of `table` in `tx`; none if it was never made.
fn rows(tx: &ReadTransaction, table: TableDefinition<'_, &[u8], &[u8]>) -> Result<Vec<Row>> {
    let t = match tx.open_table(table) {
        Ok(t) => t,
        Err(TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
        Err(e) => return Err(err(e)),
    };
    let mut out = Vec::new();
    for row in t.iter().map_err(err)? {
        let (id, v) = row.map_err(err)?;
        let id = id.value().try_into().unwrap_or_default();
        out.push((id, Ok(v.value().to_vec())));
    }
    Ok(out)
}

/// The swaps in a database: those of the Bitcoin pairs, those of the Ethereum pairs, and what this program cannot
/// read.
pub type Swaps = (Vec<SwapRecord>, Vec<EvmSwapRecord>, Vec<Unread>);

/// Every swap in the database at `path`, read without writing to it. Refused while the service runs.
pub fn read_swaps(path: &Path) -> Result<Swaps> {
    let file = path.display();
    if !path.exists() {
        return Err(SwapError::Store(format!(
            "{file} does not exist: the service has not run with this configuration yet"
        )));
    }
    let all = |tx: &ReadTransaction| {
        let (btc, mut unread) = sorted_out(rows(tx, SWAPS)?);
        let (evm, more) = sorted_out(rows(tx, EVM_SWAPS)?);
        unread.extend(more);
        Ok((btc, evm, unread))
    };
    match ReadOnlyDatabase::open(path) {
        Ok(db) => all(&db.begin_read().map_err(err)?),
        Err(DatabaseError::DatabaseAlreadyOpen) => Err(SwapError::Store(format!(
            "{file} is in use: stop the service, then run this again"
        ))),
        // A service that is stopped leaves the file as after a crash; its next start puts that in
        // order. Here a copy in memory is.
        Err(DatabaseError::RepairAborted) => {
            let db = in_memory(path)?;
            all(&db.begin_read().map_err(err)?)
        }
        Err(e) => Err(err(e)),
    }
}

/// The database at `path`, copied into memory and opened there.
fn in_memory(path: &Path) -> Result<Database> {
    let bytes = std::fs::read(path).map_err(err)?;
    let copy = InMemoryBackend::new();
    copy.set_len(u64::try_from(bytes.len()).map_err(err)?)
        .map_err(err)?;
    copy.write(0, &bytes).map_err(err)?;
    Database::builder().create_with_backend(copy).map_err(err)
}

impl RedbStore {
    /// Open (creating) the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::create(path).map_err(err)?;
        let tx = db.begin_write().map_err(err)?;
        tx.open_table(SWAPS).map_err(err)?;
        tx.open_table(EVM_SWAPS).map_err(err)?;
        tx.open_table(META).map_err(err)?;
        tx.open_table(CLIENTS).map_err(err)?;
        tx.open_table(TOP_UPS).map_err(err)?;
        tx.open_table(ROUNDS).map_err(err)?;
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
    fn index(&self) -> Result<u32> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(META).map_err(err)?;
        Ok(t.get(COUNTER).map_err(err)?.map_or(0, |v| v.value()))
    }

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
        Ok(sorted_out(rows(&self.db.begin_read().map_err(err)?, SWAPS)?).0)
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        let all = rows(&self.db.begin_read().map_err(err)?, SWAPS)?;
        Ok(sorted_out::<SwapRecord>(all).1)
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
        Ok(sorted_out(rows(&self.db.begin_read().map_err(err)?, EVM_SWAPS)?).0)
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        let all = rows(&self.db.begin_read().map_err(err)?, EVM_SWAPS)?;
        Ok(sorted_out::<EvmSwapRecord>(all).1)
    }
}

impl RoundBook for RedbStore {
    fn beat(&self, now: u64) -> Result<bool> {
        // One write transaction: no swap is accepted between the reading of the index and the note.
        let tx = self.db.begin_write().map_err(err)?;
        let gap = {
            let meta = tx.open_table(META).map_err(err)?;
            let index = meta.get(COUNTER).map_err(err)?.map_or(0, |v| v.value());
            let mut t = tx.open_table(ROUNDS).map_err(err)?;
            let before = t.get(RAN).map_err(err)?.map(|v| rounds(v.value()));
            let (next, gap) = Rounds::beat(before, now, index);
            t.insert(RAN, (next.last, next.locks_from, next.since))
                .map_err(err)?;
            gap
        };
        tx.commit().map_err(err)?;
        Ok(gap)
    }

    fn rounds(&self) -> Result<Option<Rounds>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(ROUNDS).map_err(err)?;
        Ok(t.get(RAN).map_err(err)?.map(|v| rounds(v.value())))
    }
}

const fn rounds((last, locks_from, since): (u64, u32, u64)) -> Rounds {
    Rounds {
        last,
        locks_from,
        since,
    }
}

/// Which client (an IPv4 address or an IPv6 /64, `risk::client_key`) accepted each swap: what
/// the per-client cap on unpaid reservations counts (`risk::check_client`).
pub trait ClientBook: Send + Sync {
    /// Note that `client` accepted swap `id`.
    fn set_client(&self, id: &[u8; 16], client: &str) -> Result<()>;
    /// Forget swap `id`'s client (its acceptance failed).
    fn remove_client(&self, id: &[u8; 16]) -> Result<()>;
    /// Every swap's client.
    fn clients(&self) -> Result<HashMap<[u8; 16], String>>;
}

impl ClientBook for RedbStore {
    fn set_client(&self, id: &[u8; 16], client: &str) -> Result<()> {
        let tx = self.db.begin_write().map_err(err)?;
        tx.open_table(CLIENTS)
            .map_err(err)?
            .insert(id.as_slice(), client)
            .map_err(err)?;
        tx.commit().map_err(err)
    }

    fn remove_client(&self, id: &[u8; 16]) -> Result<()> {
        let tx = self.db.begin_write().map_err(err)?;
        tx.open_table(CLIENTS)
            .map_err(err)?
            .remove(id.as_slice())
            .map_err(err)?;
        tx.commit().map_err(err)
    }

    fn clients(&self) -> Result<HashMap<[u8; 16], String>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(CLIENTS).map_err(err)?;
        let mut out = HashMap::new();
        for row in t.iter().map_err(err)? {
            let (k, v) = row.map_err(err)?;
            if let Ok(id) = <[u8; 16]>::try_from(k.value()) {
                out.insert(id, v.value().to_owned());
            }
        }
        Ok(out)
    }
}

impl GasBook for RedbStore {
    fn put_top_up(&self, t: &TopUp) -> Result<()> {
        let mut key = t.at.to_be_bytes().to_vec();
        key.extend_from_slice(&t.address);
        let bytes = serde_json::to_vec(t).map_err(err)?;
        let tx = self.db.begin_write().map_err(err)?;
        tx.open_table(TOP_UPS)
            .map_err(err)?
            .insert(key.as_slice(), bytes.as_slice())
            .map_err(err)?;
        tx.commit().map_err(err)
    }

    fn top_ups(&self) -> Result<Vec<TopUp>> {
        let tx = self.db.begin_read().map_err(err)?;
        let t = tx.open_table(TOP_UPS).map_err(err)?;
        let mut out = Vec::new();
        for row in t.iter().map_err(err)? {
            let (_, v) = row.map_err(err)?;
            out.push(serde_json::from_slice(v.value()).map_err(err)?);
        }
        Ok(out)
    }
}

/// A [`ClientBook`] in memory (tests).
#[derive(Debug, Default)]
pub struct MemClients(std::sync::Mutex<HashMap<[u8; 16], String>>);

impl ClientBook for MemClients {
    fn set_client(&self, id: &[u8; 16], client: &str) -> Result<()> {
        self.0
            .lock()
            .map_err(|_| err("poisoned"))?
            .insert(*id, client.to_owned());
        Ok(())
    }

    fn remove_client(&self, id: &[u8; 16]) -> Result<()> {
        self.0.lock().map_err(|_| err("poisoned"))?.remove(id);
        Ok(())
    }

    fn clients(&self) -> Result<HashMap<[u8; 16], String>> {
        Ok(self.0.lock().map_err(|_| err("poisoned"))?.clone())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A copy of the file has the time of its last round in it: put back later, it locks nothing it holds.
    #[test]
    fn a_copy_of_the_records_knows_when_the_service_last_ran() {
        const T: u64 = 1_800_000_000;
        let dir = tempfile::tempdir().unwrap();
        let (p, copy) = (dir.path().join("swaps.redb"), dir.path().join("copy.redb"));
        {
            let s = RedbStore::open(&p).unwrap();
            assert_eq!(s.rounds().unwrap(), None);
            assert!(!s.beat(T).unwrap(), "a first start");
            assert_eq!(s.next_index().unwrap(), 0);
            assert!(!s.beat(T + 30).unwrap());
        }
        std::fs::copy(&p, &copy).unwrap();
        let ran = |last, locks_from, since| {
            Some(Rounds {
                last,
                locks_from,
                since,
            })
        };
        {
            // An ordinary restart, and what is accepted later.
            let s = RedbStore::open(&p).unwrap();
            assert_eq!(s.rounds().unwrap(), ran(T + 30, 0, T));
            assert!(!s.beat(T + 90).unwrap());
            assert_eq!(s.next_index().unwrap(), 1);
            assert_eq!(s.rounds().unwrap(), ran(T + 90, 0, T));
        }
        let s = RedbStore::open(&copy).unwrap();
        assert!(s.beat(T + 3_600).unwrap());
        assert_eq!(s.rounds().unwrap(), ran(T + 3_600, 1, T + 3_600));
        assert!(!s.beat(T + 3_630).unwrap());
        assert_eq!(s.rounds().unwrap(), ran(T + 3_630, 1, T + 3_600));
    }

    #[test]
    fn counter_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("swaps.redb");
        {
            let s = RedbStore::open(&p).unwrap();
            assert_eq!(s.next_index().unwrap(), 0);
            assert_eq!(s.next_index().unwrap(), 1);
            s.bump_index_past(9).unwrap();
            assert_eq!(s.index().unwrap(), 10);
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

    #[test]
    fn clients_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("swaps.redb");
        {
            let s = RedbStore::open(&p).unwrap();
            s.set_client(&[1; 16], "192.0.2.1").unwrap();
            s.set_client(&[2; 16], "2001:db8::").unwrap();
            s.remove_client(&[2; 16]).unwrap();
        }
        let s = RedbStore::open(&p).unwrap();
        let c = s.clients().unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[&[1; 16]], "192.0.2.1");
    }

    #[test]
    fn transfers_of_gas_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("swaps.redb");
        let mut t: TopUp = serde_json::from_str(TOP_UP).unwrap();
        {
            let s = RedbStore::open(&p).unwrap();
            s.put_top_up(&t).unwrap();
            t.settled = true;
            s.put_top_up(&t).unwrap();
        }
        let s = RedbStore::open(&p).unwrap();
        assert_eq!(s.top_ups().unwrap(), [t.clone()], "its last version");
        t.at += 1;
        s.put_top_up(&t).unwrap();
        assert_eq!(s.top_ups().unwrap().len(), 2);
    }

    /// `ltr-maker swaps` reads the file only while the service does not have it, and says so.
    #[test]
    fn the_swaps_are_read_while_the_service_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swaps.redb");
        let missing = read_swaps(&path).unwrap_err().to_string();
        assert!(missing.contains("does not exist"), "{missing}");
        assert!(!path.exists(), "reading makes no file");
        let s = RedbStore::open(&path).unwrap();
        let record: EvmSwapRecord = serde_json::from_str(EVM_RECORD).unwrap();
        EvmSwapStore::put(&s, &record).unwrap();
        let busy = read_swaps(&path).unwrap_err().to_string();
        assert!(busy.contains("is in use: stop the service"), "{busy}");
        // As a service leaves it that is stopped (its threads never close the file), and closed.
        // Windows lets nobody copy the first while it is open.
        let stopped = (!cfg!(windows)).then(|| {
            let stopped = dir.path().join("stopped.redb");
            std::fs::copy(&path, &stopped).unwrap();
            assert!(matches!(
                ReadOnlyDatabase::open(&stopped),
                Err(DatabaseError::RepairAborted)
            ));
            stopped
        });
        drop(s);
        for file in stopped.into_iter().chain([path]) {
            let before = std::fs::read(&file).unwrap();
            let (btc, evm, unread) = read_swaps(&file).unwrap();
            assert_eq!((btc.len(), evm.len(), unread.len()), (0, 1, 0));
            assert_eq!(evm[0], record);
            assert_eq!(std::fs::read(&file).unwrap(), before, "not written to");
        }
    }

    /// A row of a newer version is left out, named and kept; the others are read as ever.
    #[test]
    fn a_record_that_cannot_be_read_stops_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swaps.redb");
        let s = RedbStore::open(&path).unwrap();
        let record: EvmSwapRecord = serde_json::from_str(EVM_RECORD).unwrap();
        EvmSwapStore::put(&s, &record).unwrap();
        let tx = s.db.begin_write().unwrap();
        for (table, id) in [(SWAPS, [8u8; 16]), (EVM_SWAPS, [9; 16])] {
            let mut t = tx.open_table(table).unwrap();
            t.insert(id.as_slice(), br#"{"new":1}"#.as_slice()).unwrap();
        }
        tx.commit().unwrap();
        let named = |all: Vec<Unread>| all.iter().map(|u| u.id).collect::<Vec<_>>();
        assert_eq!(
            EvmSwapStore::list(&s).unwrap(),
            std::slice::from_ref(&record)
        );
        assert_eq!(named(EvmSwapStore::unread(&s).unwrap()), [[9; 16]]);
        assert!(EvmSwapStore::all(&s).is_err());
        assert_eq!(SwapStore::list(&s).unwrap(), []);
        assert_eq!(named(SwapStore::unread(&s).unwrap()), [[8; 16]]);
        assert!(SwapStore::all(&s).is_err());
        let mut over = record.clone();
        (over.id, over.version) = ([9; 16], 9);
        assert!(matches!(
            EvmSwapStore::put(&s, &over),
            Err(SwapError::Store(_))
        ));
        drop(s);
        let (btc, evm, unread) = read_swaps(&path).unwrap();
        assert_eq!((btc, evm), (vec![], vec![record]));
        assert_eq!(named(unread), [[8; 16], [9; 16]]);
    }

    const TOP_UP: &str = r#"{"operator":"a.example","address":"0x0000000000000000000000000000000000000002","wei":"36000000000000000","at":1800000000,"tx":{"kind":"gas","raw":"02","hash":"0x1111111111111111111111111111111111111111111111111111111111111111","from":"0x0000000000000000000000000000000000000001","nonce":0,"max_fee":"1","priority":"1","gas_limit":21000,"to":"0x0000000000000000000000000000000000000002","value":"36000000000000000","data":"","sent_height":1},"settled":false}"#;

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
            ltr_fees: ltr_swap::lataris::bump::LtrFees::default(),
            sweeps: Vec::new(),
            confirmed_amount: None,
            watch: None,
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
