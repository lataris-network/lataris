//! Integrity of stored data:
//!
//! - CRC32C checksums ([`crc32c`]) sealed onto every value of the chain database, over a tag of
//!   the table, the key and the value ([`seal`], [`unseal`]), so a damaged value, or a value read
//!   under another key than its own (a full scan after a key byte flipped), is found when it is
//!   read. A lookup of a key that damage moved finds nothing instead: see
//!   `ChainDb::verify_coin_lookup`;
//! - [`Damage`]: the first damage found in a data directory, and who to tell (the node stops);
//! - containment of panics inside the database library ([`contain`], [`install_panic_hook`]): a
//!   damaged `chain.redb` can make redb panic (seen by the chaos devnet: "Malformed allocator state"
//!   at start, slice index panics in a running node). At the storage boundary such a panic becomes a
//!   [`StorageError::Corrupt`] instead of killing the thread that called it.
//!
//! None of this is a security boundary: it finds bit rot, torn writes and flipped bytes, not an
//! attacker who can write to the data directory.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

use crate::{Result, StorageError};

/// CRC32C (Castagnoli, reflected polynomial `0x82F63B78`), the checksum `LevelDB` and `RocksDB` put on
/// their blocks: it finds every burst of up to 32 flipped bits and misses other damage with
/// probability 2^-32. The table is built once, on first use.
static CRC_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let mut c = u32::try_from(i).unwrap_or(0);
        for _ in 0..8 {
            c = if c & 1 == 0 {
                c >> 1
            } else {
                (c >> 1) ^ 0x82F6_3B78
            };
        }
        c
    })
});

/// Continue a CRC32C over `data` (start with 0).
pub fn crc32c_update(crc: u32, data: &[u8]) -> u32 {
    let table: &[u32; 256] = &CRC_TABLE;
    let mut c = !crc;
    for &b in data {
        let i = (c ^ u32::from(b)) & 0xFF;
        c = table.get(i as usize).copied().unwrap_or(0) ^ (c >> 8);
    }
    !c
}

/// CRC32C of `data`.
pub fn crc32c(data: &[u8]) -> u32 {
    crc32c_update(0, data)
}

/// Length of the checksum sealed onto each stored value.
pub const SEAL_LEN: usize = 4;

fn seal_crc(tag: &[u8], key: &[u8], value: &[u8]) -> u32 {
    let key_len = u32::try_from(key.len()).unwrap_or(u32::MAX);
    let mut c = crc32c_update(0, tag);
    c = crc32c_update(c, &key_len.to_le_bytes());
    c = crc32c_update(c, key);
    crc32c_update(c, value)
}

/// `value ‖ CRC32C(tag ‖ key length u32 ‖ key ‖ value)`, little-endian: what the chain database
/// stores for `key`.
pub fn seal(tag: &[u8], key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + SEAL_LEN);
    out.extend_from_slice(value);
    out.extend_from_slice(&seal_crc(tag, key, value).to_le_bytes());
    out
}

/// The value of a [`seal`]ed record, if its checksum matches `tag` and `key`.
pub fn unseal<'a>(tag: &[u8], key: &[u8], stored: &'a [u8]) -> Option<&'a [u8]> {
    let split = stored.len().checked_sub(SEAL_LEN)?;
    let (value, crc) = stored.split_at(split);
    let crc = u32::from_le_bytes(crc.try_into().ok()?);
    (crc == seal_crc(tag, key, value)).then_some(value)
}

/// The first damage found in one data directory's stored data. Shared by its database and its
/// block files; the node registers a listener that stops it ([`Damage::on_report`]).
#[derive(Default)]
pub struct Damage {
    first: OnceLock<String>,
    listeners: Mutex<Vec<Listener>>,
}

type Listener = Box<dyn Fn(&str) + Send + Sync>;

impl std::fmt::Debug for Damage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Damage")
            .field("first", &self.first.get())
            .finish_non_exhaustive()
    }
}

impl Damage {
    /// Record damage. Only the first report is kept and passed to the listeners.
    pub fn report(&self, what: &str) {
        if self.first.set(what.to_owned()).is_ok() {
            let listeners = self
                .listeners
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for l in listeners.iter() {
                l(what);
            }
        }
    }

    /// The first damage reported, if any.
    pub fn get(&self) -> Option<&str> {
        self.first.get().map(String::as_str)
    }

    /// Call `f` with the first damage reported: now if there is already one, else when it comes.
    pub fn on_report(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(first) = self.first.get() {
            f(first);
        }
        listeners.push(Box::new(f));
    }
}

/// What a node whose chain database or block files are damaged must do ([CHAIN-7]).
pub const REINDEX_NEEDED: &str = "reindex needed: stop the node, then start once with --reindex, \
     which rebuilds chain.redb and the indexes in indexes/ from the block files in blocks/, without \
     the network. A node that pruned, or that runs on a UTXO snapshot not yet validated, cannot \
     reindex: delete chain.redb, blocks/ and indexes/ in its data directory (the wallet, keys, \
     peers.dat and the configuration are elsewhere or unaffected) and start it again to sync from \
     peers";

/// Which database a [`contain`]ed call works on: it decides what the operator is told to do when
/// that database fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// `chain.redb`: the block index, the UTXO sets and their metadata.
    Chain,
    /// `indexes/txindex.redb` (`--txindex`).
    TxIndex,
    /// `indexes/blockfilter.redb` (`--blockfilterindex`).
    FilterIndex,
    /// `chain.redb`, read by `--reindex` before it rebuilds it ([CHAIN-7]): only to learn whether
    /// the node pruned or runs on a UTXO snapshot not yet validated.
    ChainBeforeReindex,
}

impl Store {
    /// The file, relative to the network's data directory.
    pub const fn file(self) -> &'static str {
        match self {
            Self::Chain | Self::ChainBeforeReindex => "chain.redb",
            Self::TxIndex => "indexes/txindex.redb",
            Self::FilterIndex => "indexes/blockfilter.redb",
        }
    }

    /// What to do when this database is damaged. An index is rebuilt from the chain, which it
    /// does not affect; the chain database needs a reindex ([`REINDEX_NEEDED`]).
    pub fn remedy(self) -> String {
        match self {
            Self::Chain => format!("stored data is damaged; {REINDEX_NEEDED}"),
            // Naming the flag again would loop: the reindex itself failed on the old file.
            Self::ChainBeforeReindex => "chain.redb is too damaged even to be read before a \
                reindex, which does not need it: delete chain.redb in the data directory (keep \
                blocks/) and start once with --reindex again. Without chain.redb the reindex \
                cannot ask it whether this node pruned (the block files still show that) or \
                runs on a UTXO snapshot not yet validated (then it keeps the part of the chain \
                whose blocks are all on disk, and the node syncs the rest from peers)"
                .to_owned(),
            Self::TxIndex | Self::FilterIndex => format!(
                "the index {file} is damaged; the chain itself is not affected: stop the node, \
                 delete {file} in its data directory and start it again, and the index is \
                 rebuilt from the chain",
                file = self.file()
            ),
        }
    }
}

thread_local! {
    /// How many [`contain`] calls this thread is inside.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// The innermost [`contain`] call of this thread: its database and what it does.
    static CALL: Cell<Option<(Store, &'static str)>> = const { Cell::new(None) };
    /// What the panic hook saw of the last panic inside [`contain`] (message and location).
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Whether this thread is inside a call to the storage layer that contains panics.
pub fn in_storage_call() -> bool {
    DEPTH.try_with(Cell::get).unwrap_or(0) > 0
}

fn payload_text(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".into())
}

/// Run `f`, a call into the database library on `store`, turning a panic inside it into
/// [`StorageError::Corrupt`]. `what` says what was being done, for the message.
///
/// With `panic = "abort"` (release builds) nothing can be caught: there the hook of
/// [`install_panic_hook`] logs the same message, with what to do for `store`, and exits with
/// status 1 instead.
pub fn contain<T>(store: Store, what: &'static str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    DEPTH.with(|d| d.set(d.get().saturating_add(1)));
    let outer = CALL.with(|c| c.replace(Some((store, what))));
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    CALL.with(|c| c.set(outer));
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    result.unwrap_or_else(|payload| {
        let seen = LAST_PANIC
            .try_with(|l| l.borrow_mut().take())
            .ok()
            .flatten();
        let text = seen.unwrap_or_else(|| payload_text(payload.as_ref()));
        Err(StorageError::Corrupt(contained_message(store, what, &text)))
    })
}

/// The innermost [`contain`] call of this thread, if any: its database and what it does.
pub fn current_call() -> Option<(Store, &'static str)> {
    CALL.try_with(Cell::get).ok().flatten()
}

/// The words a contained panic is reported with. Deliberately without "panicked", the word of
/// Rust's default panic message, which `scripts/chaos.py` looks for in logs as an uncontained
/// panic.
fn contained_message(store: Store, what: &str, text: &str) -> String {
    format!(
        "the database library (redb) failed on {} while {what}, most likely on damaged data \
         (an internal panic, contained): {text}",
        store.file()
    )
}

/// What the hook of [`install_panic_hook`] writes before it exits, where panics abort: what
/// failed, in which database, and what to do about that database.
fn fatal_message(call: Option<(Store, &'static str)>, text: &str) -> String {
    let (store, what) = call.unwrap_or((Store::Chain, "in a call"));
    format!(
        "fatal: {}. The node stops: {} (see docs/ARCHITECTURE.md, \"Storage integrity\")",
        contained_message(store, what, text),
        store.remedy()
    )
}

/// A value of the database library (an open database) whose drop, which can write to its file,
/// runs inside [`contain`] like every other call into it.
pub(crate) struct Contained<T> {
    // `None` only while dropping.
    inner: Option<T>,
    store: Store,
    closing: &'static str,
}

impl<T> Contained<T> {
    /// Wrap `inner`; `closing` says what its drop does, for the message.
    pub(crate) fn new(inner: T, store: Store, closing: &'static str) -> Self {
        Self {
            inner: Some(inner),
            store,
            closing,
        }
    }

    /// The value (always there until dropped).
    pub(crate) fn get(&self) -> Result<&T> {
        self.inner
            .as_ref()
            .ok_or_else(|| StorageError::Refused(format!("{} is closed", self.store.file())))
    }
}

impl<T> Drop for Contained<T> {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            // Closing a redb database writes its allocator state; on a damaged file that can
            // fail inside redb. Nothing is left to report it to: the node is going away.
            let _ = contain(self.store, self.closing, || {
                drop(inner);
                Ok(())
            });
        }
    }
}

/// Install a process-wide panic hook for panics inside [`contain`]; other panics go to the hook
/// that was installed before. Call it once, early in `main`.
///
/// With unwinding, the hook only notes the message (with its location) for [`contain`], which
/// returns it as an error the node logs once, and prints nothing itself. With `panic = "abort"`
/// it logs the error and exits the process with status 1: no thread is left running on a
/// database that failed, and the exit is an error status, not a signal.
pub fn install_panic_hook() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if !in_storage_call() {
            previous(info);
            return;
        }
        let location = info
            .location()
            .map_or_else(String::new, |l| format!(" at {l}"));
        let text = format!("{}{location}", payload_text(info.payload()));
        if cfg!(panic = "abort") {
            // Nothing can unwind: say why and leave with an error status. Written to stderr
            // directly; the logger may hold locks of the thread that failed.
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                fatal_message(current_call(), &text)
            );
            std::process::exit(1);
        }
        let _ = LAST_PANIC.try_with(|l| *l.borrow_mut() = Some(text));
    }));
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn crc32c_matches_the_standard_check_value() {
        // covers: [CHAIN-7]
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c(b""), 0);
        // Chained updates equal one pass.
        assert_eq!(
            crc32c_update(crc32c(b"1234"), b"56789"),
            crc32c(b"123456789")
        );
    }

    #[test]
    fn a_seal_binds_the_table_the_key_and_every_bit_of_the_value() {
        // covers: [CHAIN-7]
        let stored = seal(b"coin", b"key", b"value");
        assert_eq!(unseal(b"coin", b"key", &stored), Some(&b"value"[..]));
        assert_eq!(unseal(b"coin", b"kez", &stored), None, "another key");
        assert_eq!(unseal(b"meta", b"key", &stored), None, "another table");
        assert_eq!(unseal(b"coin", b"key", &stored[1..]), None, "cut short");
        assert_eq!(unseal(b"coin", b"key", b"abc"), None, "shorter than a seal");
        for bit in 0..stored.len() * 8 {
            let mut bad = stored.clone();
            if let Some(b) = bad.get_mut(bit / 8) {
                *b ^= 1 << (bit % 8);
            }
            assert_eq!(unseal(b"coin", b"key", &bad), None, "bit {bit}");
        }
    }

    #[test]
    fn a_panic_inside_contain_is_an_error_and_the_thread_goes_on() {
        // covers: [CHAIN-7]
        let r: Result<()> = contain(Store::Chain, "reading a coin", || {
            panic!("slice index starts at 952")
        });
        match r {
            Err(StorageError::Corrupt(m)) => {
                assert!(m.contains("reading a coin"), "{m}");
                assert!(m.contains("chain.redb"), "{m}");
                assert!(m.contains("slice index starts at 952"), "{m}");
                assert!(!m.contains("panicked"), "{m}");
            }
            other => panic!("expected Corrupt, got {other:?}"),
        }
        assert!(!in_storage_call());
        assert_eq!(contain(Store::Chain, "x", || Ok(5)).unwrap(), 5);
        // Nested calls keep counting, and the innermost names the database.
        contain(Store::Chain, "outer", || {
            assert!(in_storage_call());
            let inner: Result<()> = contain(Store::TxIndex, "inner", || {
                assert_eq!(current_call(), Some((Store::TxIndex, "inner")));
                panic!("inner")
            });
            assert!(inner.unwrap_err().to_string().contains("txindex.redb"));
            assert!(in_storage_call());
            assert_eq!(current_call(), Some((Store::Chain, "outer")));
            Ok(())
        })
        .unwrap();
        assert!(!in_storage_call());
        assert_eq!(current_call(), None);
    }

    #[test]
    fn the_fatal_message_names_the_database_and_its_own_remedy() {
        // covers: [CHAIN-7]
        // The chain database: a reindex, which names indexes/ too (an index left next to an
        // empty chain is at a block the chain does not know).
        let m = fatal_message(Some((Store::Chain, "reading a coin")), "boom");
        assert!(m.contains("chain.redb while reading a coin"), "{m}");
        assert!(m.contains(REINDEX_NEEDED), "{m}");
        assert!(m.contains("indexes/"), "{m}");
        assert!(!m.contains("panicked"), "{m}");
        // An index: only that index is deleted; the healthy chain stays.
        for store in [Store::TxIndex, Store::FilterIndex] {
            let m = fatal_message(Some((store, "reading the index")), "boom");
            assert!(m.contains(store.file()), "{m}");
            assert!(!m.contains("reindex needed"), "{m}");
            assert!(!m.contains("delete chain.redb"), "{m}");
            assert!(m.contains("not affected"), "{m}");
        }
        // Outside any known call: the chain's remedy, which covers everything.
        assert!(fatal_message(None, "boom").contains(REINDEX_NEEDED));
        // The remedy names the flag ...
        assert!(REINDEX_NEEDED.contains("start once with --reindex"));
        // ... except when reading the old chain.redb before a reindex failed: then it says to
        // delete that file and run the reindex again, never to run it again as it is.
        let m = fatal_message(
            Some((
                Store::ChainBeforeReindex,
                "reading chain.redb before a reindex",
            )),
            "boom",
        );
        assert!(m.contains("delete chain.redb"), "{m}");
        assert!(m.contains("keep blocks/"), "{m}");
        assert!(!m.contains(REINDEX_NEEDED), "{m}");
    }

    #[test]
    fn dropping_a_contained_value_runs_inside_contain() {
        // covers: [CHAIN-7]
        // An index database closed at shutdown writes to its file: a panic there must be
        // contained (or, where panics abort, end in the hook's clean exit), not escape.
        struct PanicsOnDrop(Arc<AtomicU32>);
        impl Drop for PanicsOnDrop {
            fn drop(&mut self) {
                if current_call() == Some((Store::FilterIndex, "closing the block filter index")) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
                panic!("Malformed allocator state");
            }
        }
        let inside = Arc::new(AtomicU32::new(0));
        let wrapped = Contained::new(
            PanicsOnDrop(Arc::clone(&inside)),
            Store::FilterIndex,
            "closing the block filter index",
        );
        assert!(wrapped.get().is_ok());
        drop(wrapped);
        assert_eq!(inside.load(Ordering::SeqCst), 1, "dropped inside contain");
        assert!(!in_storage_call());
    }

    #[test]
    fn damage_is_reported_once_to_every_listener() {
        // covers: [CHAIN-7]
        let d = Damage::default();
        let calls = Arc::new(AtomicU32::new(0));
        let c = Arc::clone(&calls);
        d.on_report(move |m| {
            assert_eq!(m, "first");
            c.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(d.get(), None);
        d.report("first");
        d.report("second");
        assert_eq!(d.get(), Some("first"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // A listener registered afterwards hears of it at once.
        let c = Arc::clone(&calls);
        d.on_report(move |m| {
            assert_eq!(m, "first");
            c.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
