//! Durable swap records: every write is on disk (fsynced) before it returns, so a transaction is
//! never broadcast before the record that knows about it (design §4.2).
//!
//! [`FileStore`] keeps one JSON file per swap and a counter file, each replaced atomically (write
//! a temporary file, fsync it, rename it over the old one, fsync the directory). The wallet's own
//! database ([WAL-13] kind 6) can implement [`SwapStore`] the same way; the maker kit uses redb.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use crate::error::{Result, SwapError};
use crate::record::SwapRecord;

/// Where swap records live.
pub trait SwapStore: Send + Sync {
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
    /// Every record.
    fn list(&self) -> Result<Vec<SwapRecord>>;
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
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.dir.join("swaps")).map_err(|e| io("list swaps", &e))? {
            let path = entry.map_err(|e| io("list swaps", &e))?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let b = std::fs::read(&path).map_err(|e| io("read a swap", &e))?;
            out.push(
                serde_json::from_slice(&b)
                    .map_err(|e| SwapError::Store(format!("{}: {e}", path.display())))?,
            );
        }
        Ok(out)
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
}

#[cfg(test)]
mod tests {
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
    fn a_corrupt_record_is_an_error_not_a_loss() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileStore::open(dir.path()).unwrap();
        std::fs::write(
            dir.path()
                .join("swaps")
                .join(format!("{}.json", hex::encode([3u8; 16]))),
            b"{",
        )
        .unwrap();
        assert!(s.list().is_err());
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
}
