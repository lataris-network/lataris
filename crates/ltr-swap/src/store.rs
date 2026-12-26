//! Durable swap records: every write is on disk (fsynced) before it returns, so a transaction is
//! never broadcast before the record that knows about it (design §4.2).
//!
//! [`FileStore`] keeps one JSON file per swap and a counter file, each replaced atomically (write
//! a temporary file, fsync it, rename it over the old one, fsync the directory). [`WalletStore`]
//! keeps them in the wallet's own database (swap rows, [WAL-13] kind 8: kinds 6 and 7 are the
//! browser vault's), sealed with the rest of an encrypted database; the maker kit uses redb.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ltr_wallet::{Wallet, WalletError};

use crate::error::{Result, SwapError};
use crate::record::SwapRecord;

/// Where swap records live.
pub trait SwapStore: Send + Sync {
    /// The next unused key index, not counted as used yet.
    fn index(&self) -> Result<u32>;
    /// The next unused key index `n`, already counted as used when this returns.
    fn next_index(&self) -> Result<u32>;
    /// Make the counter at least `n + 1` (a restore found `n`).
    fn bump_index_past(&self, n: u32) -> Result<()>;
    /// Store `record`, durably, before returning: only when no record of its id is stored or
    /// the stored one has a lower [`SwapRecord::version`] (compare and swap), else
    /// [`SwapError::Stale`] and nothing is written. A new record has version 0; each update
    /// raises it by one.
    fn put(&self, record: &SwapRecord) -> Result<()>;
    /// The record of swap `id`.
    fn get(&self, id: &[u8; 16]) -> Result<Option<SwapRecord>>;
    /// Every record that this program can read.
    fn list(&self) -> Result<Vec<SwapRecord>>;
    /// What is stored of the swaps that it cannot read (a newer version wrote them, or a file is damaged): the swap,
    /// as far as that is known, and why. They stay as they are, and hold up none of the others.
    fn unread(&self) -> Result<Vec<Unread>>;
    /// Every record; an error while one of them cannot be read. For what counts all of them, as a maker's limits do.
    fn all(&self) -> Result<Vec<SwapRecord>> {
        match self.unread()?.first() {
            Some(u) => Err(u.error()),
            None => self.list(),
        }
    }
}

/// A stored swap that this program cannot read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread {
    /// The swap (zeros if not even that can be told).
    pub id: [u8; 16],
    /// Where it is, and why it cannot be read.
    pub why: String,
}

impl Unread {
    pub(crate) fn new(id: [u8; 16], why: impl std::fmt::Display) -> Self {
        let why = format!("swap {}: {why}", hex::encode(id));
        Self { id, why }
    }

    /// What is said of it.
    pub fn error(&self) -> SwapError {
        SwapError::Store(format!(
            "{}. This program does not know this record: use the version that wrote it, or a newer one. Until then \
             nothing is done for this swap, and its record stays as it is",
            self.why
        ))
    }
}

/// The records of `rows` that can be read, and the others.
pub fn sorted_out<T: serde::de::DeserializeOwned>(
    rows: impl IntoIterator<Item = Row>,
) -> (Vec<T>, Vec<Unread>) {
    let (mut read, mut unread) = (Vec::new(), Vec::new());
    for (id, row) in rows {
        let row = row.and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
        match row {
            Ok(rec) => read.push(rec),
            Err(why) => unread.push(Unread::new(id, why)),
        }
    }
    (read, unread)
}

/// A stored record: its swap, and its JSON or why there is none.
pub type Row = ([u8; 16], std::result::Result<Vec<u8>, String>);

/// The rows of the `.json` files in `dir`, each with the swap that its name says.
pub(crate) fn json_files(dir: &Path) -> Result<Vec<Row>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| io("list swaps", &e))? {
        let path = entry.map_err(|e| io("list swaps", &e))?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let mut id = [0; 16];
        if let Some(name) = path.file_stem().and_then(|n| n.to_str()) {
            // (Another name than a swap's: zeros.)
            let _ = hex::decode_to_slice(name, &mut id);
        }
        out.push((id, std::fs::read(&path).map_err(|e| e.to_string())));
    }
    Ok(out)
}

/// Records as files in a directory.
pub struct FileStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn io(what: &str, e: &std::io::Error) -> SwapError {
    SwapError::Store(format!("{what}: {e}"))
}

impl FileStore {
    /// Open (creating) the store in `dir`.
    pub fn open(dir: &Path) -> Result<Self> {
        let swaps = dir.join("swaps");
        std::fs::create_dir_all(&swaps).map_err(|e| io("create the store", &e))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            lock: Mutex::new(()),
        })
    }

    fn guard(&self) -> Result<MutexGuard<'_, ()>> {
        self.lock
            .lock()
            .map_err(|_| SwapError::Store("poisoned".into()))
    }

    fn counter_path(&self) -> PathBuf {
        self.dir.join("counter")
    }

    fn read_counter(&self) -> Result<u32> {
        match std::fs::read_to_string(self.counter_path()) {
            Ok(s) => s
                .trim()
                .parse()
                .map_err(|_| SwapError::Store("a bad counter file".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(io("read the counter", &e)),
        }
    }

    fn record_path(&self, id: &[u8; 16]) -> PathBuf {
        self.dir
            .join("swaps")
            .join(format!("{}.json", hex::encode(id)))
    }

    /// The stored record of `id` (the caller holds the lock).
    fn read(&self, id: &[u8; 16]) -> Result<Option<SwapRecord>> {
        match std::fs::read(self.record_path(id)) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| SwapError::Store(format!("swap {}: {e}", hex::encode(id)))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io("read a swap", &e)),
        }
    }
}

/// Refuse to write `new` over `stored` unless it is newer (compare and swap on the version).
pub fn check_newer(stored: Option<&SwapRecord>, new: &SwapRecord) -> Result<()> {
    match stored {
        Some(s) if new.version <= s.version => Err(SwapError::Stale(format!(
            "swap {} is at version {}, not below {}",
            hex::encode(new.id),
            s.version,
            new.version
        ))),
        _ => Ok(()),
    }
}

impl SwapStore for FileStore {
    fn index(&self) -> Result<u32> {
        let _g = self.guard()?;
        self.read_counter()
    }

    fn next_index(&self) -> Result<u32> {
        let _g = self.guard()?;
        let n = self.read_counter()?;
        let next = n
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("counter"))?;
        write_atomic(&self.counter_path(), next.to_string().as_bytes())?;
        Ok(n)
    }

    fn bump_index_past(&self, n: u32) -> Result<()> {
        let _g = self.guard()?;
        let want = n
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("counter"))?;
        if self.read_counter()? < want {
            write_atomic(&self.counter_path(), want.to_string().as_bytes())?;
        }
        Ok(())
    }

    fn put(&self, record: &SwapRecord) -> Result<()> {
        let _g = self.guard()?;
        check_newer(self.read(&record.id)?.as_ref(), record)?;
        let bytes =
            serde_json::to_vec_pretty(record).map_err(|e| SwapError::Store(e.to_string()))?;
        write_atomic(&self.record_path(&record.id), &bytes)
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<SwapRecord>> {
        let _g = self.guard()?;
        self.read(id)
    }

    fn list(&self) -> Result<Vec<SwapRecord>> {
        let _g = self.guard()?;
        Ok(sorted_out(json_files(&self.dir.join("swaps"))?).0)
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        let _g = self.guard()?;
        let (_, unread) = sorted_out::<SwapRecord>(json_files(&self.dir.join("swaps"))?);
        Ok(unread)
    }
}

/// Write `bytes` to `path` atomically and durably.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| io("create", &e))?;
        f.write_all(bytes).map_err(|e| io("write", &e))?;
        f.sync_all().map_err(|e| io("fsync", &e))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| io("rename", &e))?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| io("fsync the directory", &e))?;
    }
    Ok(())
}

/// Records in the wallet's database: each record's JSON in a swap row, written durably (redb
/// commits are fsynced) before [`SwapStore::put`] returns. While an encrypted database is locked
/// the rows are sealed: every call fails with [`SwapError::Locked`], except on the open swaps'
/// records its seal kept in memory ([`WalletStore::hold_open_swaps`]): those are read and
/// written there (in the database from the next unlock).
pub struct WalletStore {
    wallet: Arc<Mutex<Wallet>>,
}

impl WalletStore {
    /// The store of `wallet`.
    pub const fn new(wallet: Arc<Mutex<Wallet>>) -> Self {
        Self { wallet }
    }

    fn wallet(&self) -> MutexGuard<'_, Wallet> {
        self.wallet.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The rows of the Bitcoin pairs (the Ethereum pairs' are another store's).
    fn rows(&self) -> Result<Vec<Row>> {
        let mut w = self.wallet();
        if !readable(&mut w) {
            return Err(wallet_err(WalletError::DbLocked));
        }
        let rows = w.swap_rows().into_iter();
        let own = rows.filter(|(_, b)| crate::eth::store::evm_row(b).is_none());
        Ok(own.map(|(id, b)| (id, Ok(b))).collect())
    }

    /// Whether the records can be read now (not a locked, encrypted database, or one whose seal
    /// kept the open swaps' records).
    pub fn readable(&self) -> bool {
        readable(&mut self.wallet())
    }

    /// Make the wallet keep its open swaps' records in memory when its encrypted database
    /// seals at a lock (they hold no secret), so those swaps claim, refund and bump their fees
    /// while it is locked (review C, M2). Ethereum-pair rows ([`crate::eth::store::EvmWalletStore`])
    /// count too: open, or still to be sent on to the user's address.
    pub fn hold_open_swaps(&self) {
        self.wallet().hold_swap_rows(Arc::new(|row: &[u8]| {
            match crate::eth::store::evm_row(row) {
                Some(json) => serde_json::from_slice::<crate::eth::record::EvmSwapRecord>(json)
                    .is_ok_and(|r| !r.state.is_final() || r.needs_settling()),
                None => {
                    serde_json::from_slice::<SwapRecord>(row).is_ok_and(|r| !r.state.is_final())
                }
            }
        }));
    }
}

/// Whether `w`'s swap rows can be read: not sealed, or sealed with its open swaps held.
fn readable(w: &mut Wallet) -> bool {
    !w.is_db_sealed() || w.swap_rows_held()
}

fn wallet_err(e: WalletError) -> SwapError {
    match e {
        WalletError::DbLocked => {
            SwapError::Locked("the wallet database is encrypted: unlock it to read swaps".into())
        }
        other => SwapError::Store(other.to_string()),
    }
}

fn parse(id: &[u8; 16], bytes: &[u8]) -> Result<SwapRecord> {
    serde_json::from_slice(bytes)
        .map_err(|e| SwapError::Store(format!("swap {}: {e}", hex::encode(id))))
}

impl SwapStore for WalletStore {
    fn index(&self) -> Result<u32> {
        Ok(self.wallet().swap_index())
    }

    fn next_index(&self) -> Result<u32> {
        self.wallet().next_swap_index().map_err(wallet_err)
    }

    fn bump_index_past(&self, n: u32) -> Result<()> {
        self.wallet().bump_swap_index_past(n).map_err(wallet_err)
    }

    fn put(&self, record: &SwapRecord) -> Result<()> {
        // Read, compare and write under one hold of the wallet: nothing can slip in between.
        let mut w = self.wallet();
        if !readable(&mut w) {
            return Err(wallet_err(WalletError::DbLocked));
        }
        let stored = w.swap_row(&record.id);
        if stored
            .as_deref()
            .is_some_and(|b| crate::eth::store::evm_row(b).is_some())
        {
            return Err(SwapError::Stale(format!(
                "swap {} is an Ethereum pair's",
                hex::encode(record.id)
            )));
        }
        let stored = stored.map(|b| parse(&record.id, &b)).transpose()?;
        check_newer(stored.as_ref(), record)?;
        let bytes = serde_json::to_vec(record).map_err(|e| SwapError::Store(e.to_string()))?;
        w.put_swap_row(record.id, bytes).map_err(wallet_err)
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<SwapRecord>> {
        let mut w = self.wallet();
        if !readable(&mut w) {
            return Err(wallet_err(WalletError::DbLocked));
        }
        // The Ethereum pairs' rows are another store's.
        w.swap_row(id)
            .filter(|b| crate::eth::store::evm_row(b).is_none())
            .map(|b| parse(id, &b))
            .transpose()
    }

    fn list(&self) -> Result<Vec<SwapRecord>> {
        Ok(sorted_out(self.rows()?).0)
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        Ok(sorted_out::<SwapRecord>(self.rows()?).1)
    }
}

/// The counter and the records of a [`MemStore`].
type MemInner = (u32, BTreeMap<[u8; 16], SwapRecord>);

/// Records in memory (tests, and a wallet that keeps them in its own database).
#[derive(Default)]
pub struct MemStore {
    inner: Mutex<MemInner>,
}

impl MemStore {
    fn guard(&self) -> Result<MutexGuard<'_, MemInner>> {
        self.inner
            .lock()
            .map_err(|_| SwapError::Store("poisoned".into()))
    }
}

impl SwapStore for MemStore {
    fn index(&self) -> Result<u32> {
        Ok(self.guard()?.0)
    }

    fn next_index(&self) -> Result<u32> {
        let mut g = self.guard()?;
        let n = g.0;
        g.0 = n
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("counter"))?;
        Ok(n)
    }

    fn bump_index_past(&self, n: u32) -> Result<()> {
        let mut g = self.guard()?;
        let want = n
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("counter"))?;
        g.0 = g.0.max(want);
        Ok(())
    }

    fn put(&self, record: &SwapRecord) -> Result<()> {
        let mut g = self.guard()?;
        check_newer(g.1.get(&record.id), record)?;
        g.1.insert(record.id, record.clone());
        Ok(())
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<SwapRecord>> {
        Ok(self.guard()?.1.get(id).cloned())
    }

    fn list(&self) -> Result<Vec<SwapRecord>> {
        Ok(self.guard()?.1.values().cloned().collect())
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::record::{Payout, Role, State};
    use crate::terms::Signed;

    pub(crate) fn record(id: u8, n: u32) -> SwapRecord {
        SwapRecord {
            id: [id; 16],
            role: Role::Taker,
            n,
            terms: Signed {
                bytes: vec![1, 2, 3],
                signature: vec![4],
            },
            maker_pk: vec![5],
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
            ltr_fees: crate::lataris::bump::LtrFees::default(),
            sweeps: Vec::new(),
            confirmed_amount: None,
            watch: None,
        }
    }

    #[test]
    fn put_is_durable_and_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileStore::open(dir.path()).unwrap();
        let mut r = record(1, 0);
        s.put(&r).unwrap();
        r.state = State::Locked;
        r.version = 1;
        s.put(&r).unwrap();
        assert_eq!(s.get(&[1; 16]).unwrap(), Some(r.clone()));
        assert_eq!(s.get(&[2; 16]).unwrap(), None);
        // No temporary file is left behind.
        let names: Vec<_> = std::fs::read_dir(dir.path().join("swaps"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec![format!("{}.json", hex::encode([1u8; 16]))]);
    }

    #[test]
    fn counter_never_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileStore::open(dir.path()).unwrap();
        assert_eq!(s.next_index().unwrap(), 0);
        assert_eq!(s.next_index().unwrap(), 1);
        let s = FileStore::open(dir.path()).unwrap();
        assert_eq!(s.next_index().unwrap(), 2, "survives a reopen");
        s.bump_index_past(10).unwrap();
        assert_eq!(s.index().unwrap(), 11);
        assert_eq!(s.next_index().unwrap(), 11);
        s.bump_index_past(3).unwrap();
        assert_eq!(s.next_index().unwrap(), 12, "never goes back");
    }

    #[test]
    fn list_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileStore::open(dir.path()).unwrap();
        s.put(&record(1, 0)).unwrap();
        s.put(&record(2, 1)).unwrap();
        let s = FileStore::open(dir.path()).unwrap();
        let mut ids: Vec<_> = s.list().unwrap().into_iter().map(|r| r.id[0]).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn wallet_store_round_trip_and_counter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w");
        let options = ltr_wallet::WalletOptions {
            kdf: ltr_wallet::file::KdfParams::INSECURE_TEST,
            encrypt_db: true,
            ..ltr_wallet::WalletOptions::default()
        };
        let m = ltr_wallet::Mnemonic::from_entropy(&[3; 32]);
        let w = Wallet::create(
            &path,
            ltr_primitives::Network::Regtest,
            "pw for tests",
            &m,
            "",
            0,
            options,
        )
        .unwrap();
        let wallet = Arc::new(Mutex::new(w));
        let s = WalletStore::new(wallet.clone());
        assert!(s.readable());
        assert_eq!(s.next_index().unwrap(), 0);
        let mut r = record(1, 0);
        s.put(&r).unwrap();
        r.state = State::Locked;
        r.version = 1;
        s.put(&r).unwrap();
        s.put(&record(2, 1)).unwrap();
        assert_eq!(s.get(&[1; 16]).unwrap(), Some(r));
        assert_eq!(s.list().unwrap().len(), 2);
        s.bump_index_past(7).unwrap();
        assert_eq!(s.index().unwrap(), 8);
        assert_eq!(s.next_index().unwrap(), 8);
        // Locked, an encrypted database's rows are sealed: nothing reads, nothing writes.
        wallet.lock().unwrap().lock();
        assert!(!s.readable());
        assert!(matches!(s.list(), Err(SwapError::Locked(_))));
        assert!(matches!(s.put(&record(3, 2)), Err(SwapError::Locked(_))));
        wallet.lock().unwrap().unlock("pw for tests", None).unwrap();
        assert_eq!(s.list().unwrap().len(), 2);
        assert_eq!(s.next_index().unwrap(), 9);
    }

    /// A record of a newer version (here: with a state that this one does not know) is left out, and named: the
    /// others are read as ever, and nothing is written over it.
    #[test]
    fn a_record_that_cannot_be_read_stops_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileStore::open(dir.path()).unwrap();
        s.put(&record(2, 1)).unwrap();
        assert_eq!((s.all().unwrap().len(), s.unread().unwrap()), (1, vec![]));
        let file = s.record_path(&[3; 16]);
        let newer = serde_json::to_string(&record(3, 0)).unwrap();
        let newer = newer.replace("\"accepted\"", "\"resting\"");
        std::fs::write(&file, &newer).unwrap();
        let ids: Vec<_> = s.list().unwrap().iter().map(|r| r.id).collect();
        assert_eq!(ids, [[2; 16]]);
        let unread = s.unread().unwrap();
        assert_eq!((unread.len(), unread[0].id), (1, [3; 16]));
        assert!(unread[0].why.contains("resting"), "{unread:?}");
        let said = s.all().unwrap_err().to_string();
        assert!(said.contains(&hex::encode([3; 16])), "{said}");
        assert!(said.contains("does not know this record"), "{said}");
        assert!(s.get(&[3; 16]).is_err());
        let mut over = record(3, 0);
        over.version = 9;
        assert!(matches!(s.put(&over), Err(SwapError::Store(_))));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
        // One that cannot even be opened is no more in the way.
        std::fs::create_dir(dir.path().join("swaps").join("x.json")).unwrap();
        assert_eq!((s.list().unwrap().len(), s.unread().unwrap().len()), (1, 2));
    }

    /// Two writers read version 0; the first writes version 1; the second, stale, is refused
    /// and the store keeps the first's record. A record is created only once.
    fn refuses_stale_overwrites(s: &dyn SwapStore) {
        let base = record(4, 0);
        s.put(&base).unwrap();
        assert!(
            matches!(s.put(&base), Err(SwapError::Stale(_))),
            "a second create of the same id"
        );
        let mut abandoned = base.clone();
        abandoned.state = State::Abandoned;
        abandoned.version = 1;
        let mut locked = base.clone();
        locked.state = State::Locked;
        locked.version = 1;
        s.put(&abandoned).unwrap();
        assert!(matches!(s.put(&locked), Err(SwapError::Stale(_))));
        assert_eq!(s.get(&[4; 16]).unwrap().unwrap().state, State::Abandoned);
        locked.version = 2;
        s.put(&locked).unwrap();
        assert_eq!(s.get(&[4; 16]).unwrap().unwrap().state, State::Locked);
    }

    #[test]
    fn file_store_refuses_stale_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        refuses_stale_overwrites(&FileStore::open(dir.path()).unwrap());
    }

    #[test]
    fn mem_store_refuses_stale_overwrites() {
        refuses_stale_overwrites(&MemStore::default());
    }

    #[test]
    fn wallet_store_refuses_stale_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let options = ltr_wallet::WalletOptions {
            kdf: ltr_wallet::file::KdfParams::INSECURE_TEST,
            ..ltr_wallet::WalletOptions::default()
        };
        let w = Wallet::create(
            &dir.path().join("w"),
            ltr_primitives::Network::Regtest,
            "pw for tests",
            &ltr_wallet::Mnemonic::from_entropy(&[4; 32]),
            "",
            0,
            options,
        )
        .unwrap();
        refuses_stale_overwrites(&WalletStore::new(Arc::new(Mutex::new(w))));
    }
}
