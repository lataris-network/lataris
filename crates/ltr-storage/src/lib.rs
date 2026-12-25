//! Durable storage (ADR 0007).
//!
//! - [`FlatFiles`]: append-only files (`blk00000.dat`, `rev00000.dat`, …) holding raw blocks and
//!   undo data. Records are only reachable through positions stored in the database, so a torn
//!   append left by a crash is unreachable garbage, never corruption.
//! - [`ChainDb`]: a redb database with the block index, the UTXO set and metadata. Each write is
//!   one ACID transaction: the UTXO changes and the best-block marker commit together or not at
//!   all.
//! - Integrity ([CHAIN-7], `integrity`): every value of the chain database carries a CRC32C over
//!   its table, key and value, checked on every read; the database's own page checksums are
//!   verified when it opens; a panic inside redb is contained at this boundary; damage found is
//!   reported to the data directory's [`Damage`], which stops the node, and after which nothing
//!   more is written to the database or the block files.
//!
//! This crate stores bytes. Encoding of index records and coins belongs to `ltr-chain`.
#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use redb::{
    Database, Durability, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition,
};

/// Storage errors.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// Filesystem error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Database error.
    #[error("database error: {0}")]
    Db(#[from] redb::Error),
    /// Stored data is damaged: a checksum, magic or length mismatch, a record cut short, an error
    /// of redb saying its file is corrupted, or a panic inside redb ([CHAIN-7]).
    #[error("corrupt storage: {0}")]
    Corrupt(String),
    /// A request the storage layer refuses (not damage): a record too large, a file still
    /// written to, a database format of a newer release.
    #[error("storage: {0}")]
    Refused(String),
}

impl StorageError {
    /// Whether this error means the stored data is damaged ([CHAIN-7]).
    pub fn is_damage(&self) -> bool {
        matches!(self, Self::Corrupt(_)) || matches!(self, Self::Db(redb::Error::Corrupted(_)))
    }
}

impl From<redb::DatabaseError> for StorageError {
    fn from(e: redb::DatabaseError) -> Self {
        Self::Db(e.into())
    }
}
impl From<redb::TransactionError> for StorageError {
    fn from(e: redb::TransactionError) -> Self {
        Self::Db(e.into())
    }
}
impl From<redb::TableError> for StorageError {
    fn from(e: redb::TableError) -> Self {
        Self::Db(e.into())
    }
}
impl From<redb::StorageError> for StorageError {
    fn from(e: redb::StorageError) -> Self {
        Self::Db(e.into())
    }
}
impl From<redb::CommitError> for StorageError {
    fn from(e: redb::CommitError) -> Self {
        Self::Db(e.into())
    }
}
impl From<redb::SetDurabilityError> for StorageError {
    fn from(e: redb::SetDurabilityError) -> Self {
        Self::Refused(format!("durability: {e}"))
    }
}

/// Result alias.
pub type Result<T> = std::result::Result<T, StorageError>;

mod filterindex;
mod integrity;
mod txindex;
pub use filterindex::FilterIndexDb;
use integrity::Contained;
pub use integrity::{
    Damage, REINDEX_NEEDED, SEAL_LEN, Store, contain, crc32c, crc32c_update, current_call,
    in_storage_call, install_panic_hook, seal, unseal,
};
pub use txindex::{TxIndexChange, TxIndexDb};

// ---------------------------------------------------------------------------------------------
// Flat files
// ---------------------------------------------------------------------------------------------

/// Where a record lives: file number, byte offset of its payload, payload length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FilePos {
    /// File number (`blk{file:05}.dat`).
    pub file: u32,
    /// Offset of the payload (after the record header).
    pub offset: u64,
    /// Payload length.
    pub len: u32,
}

impl FilePos {
    /// Encoded size.
    pub const ENCODED_LEN: usize = 16;

    /// `file u32 ‖ offset u64 ‖ len u32`, little-endian.
    pub fn to_bytes(self) -> [u8; Self::ENCODED_LEN] {
        let mut out = [0u8; Self::ENCODED_LEN];
        out[..4].copy_from_slice(&self.file.to_le_bytes());
        out[4..12].copy_from_slice(&self.offset.to_le_bytes());
        out[12..].copy_from_slice(&self.len.to_le_bytes());
        out
    }

    /// Inverse of [`FilePos::to_bytes`].
    pub fn from_bytes(b: &[u8; Self::ENCODED_LEN]) -> Self {
        let (file, rest) = b.split_at(4);
        let (offset, len) = rest.split_at(8);
        Self {
            file: u32::from_le_bytes(file.try_into().unwrap_or_default()),
            offset: u64::from_le_bytes(offset.try_into().unwrap_or_default()),
            len: u32::from_le_bytes(len.try_into().unwrap_or_default()),
        }
    }
}

/// Record header: magic(4) ‖ payload length u32 ‖ first 4 bytes of a checksum over the payload.
const RECORD_HEADER: u64 = 12;

/// The longest record payload written, read or scanned: 32 MiB. The node writes two kinds of record:
/// - a block: every byte of a block's encoding weighs at least 1 ([BLK-4]), so a block is at most the largest maximum
///   block weight of any network, 16,000,000 bytes (`ltr_consensus::params::MAX_BLOCK_WEIGHT`);
/// - its undo data: one coin per input, each at most 4 (height) + 1 (coinbase) + 8 (value) + 1 (lock version) + 1
///   (length) + 80 (program) = 95 bytes, and an input weighs at least 4 × 40 (outpoint and sequence) + 1 (witness
///   count) = 161, so at most 16,000,000 / 161 = 99,378 coins: about 9.4 MB.
///
/// Twice the largest block leaves room for both. `ltr-chain` checks at compile time that this stays at least twice
/// `MAX_BLOCK_WEIGHT`. A length above it read from a file or the index is damage, refused before anything is allocated.
pub const MAX_RECORD_LEN: u32 = 32 * 1024 * 1024;

struct Tail {
    file: u32,
    len: u64,
}

/// Append-only record files with a size cap per file.
pub struct FlatFiles {
    dir: PathBuf,
    prefix: &'static str,
    magic: [u8; 4],
    max_file_size: u64,
    tail: Mutex<Tail>,
    damage: Arc<Damage>,
    /// How many times the directory was synced (a new file's entry made durable).
    #[cfg(test)]
    dir_syncs: std::sync::atomic::AtomicU32,
}

fn checksum(data: &[u8]) -> [u8; 4] {
    // FNV-1a 32-bit: detects torn or bit-rotted records; not a security boundary.
    let mut h: u32 = 0x811C_9DC5;
    for &b in data {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h.to_le_bytes()
}

impl FlatFiles {
    /// Open (creating if needed) the files `{prefix}NNNNN.dat` in `dir`. New records go after the
    /// last existing file. Earlier files may be missing (pruning deleted them).
    pub fn open(
        dir: &Path,
        prefix: &'static str,
        magic: [u8; 4],
        max_file_size: u64,
    ) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let mut last = 0u32;
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let number = name
                .to_str()
                .and_then(|n| n.strip_prefix(prefix))
                .and_then(|n| n.strip_suffix(".dat"))
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<u32>().ok());
            if let Some(n) = number {
                last = last.max(n);
            }
        }
        let path = dir.join(format!("{prefix}{last:05}.dat"));
        let len = if path.exists() {
            fs::metadata(&path)?.len()
        } else {
            0
        };
        Ok(Self {
            dir: dir.to_path_buf(),
            prefix,
            magic,
            max_file_size,
            tail: Mutex::new(Tail { file: last, len }),
            damage: Arc::default(),
            #[cfg(test)]
            dir_syncs: std::sync::atomic::AtomicU32::new(0),
        })
    }

    /// Report damage found in these files to `damage` (shared with the chain database).
    #[must_use]
    pub fn with_damage(mut self, damage: Arc<Damage>) -> Self {
        self.damage = damage;
        self
    }

    fn path(&self, file: u32) -> PathBuf {
        self.dir.join(format!("{}{file:05}.dat", self.prefix))
    }

    /// [CHAIN-7]: once damage was found in this data directory nothing more is written to it.
    fn refuse_after_damage(&self, what: &str) -> Result<()> {
        match self.damage.get() {
            Some(d) => Err(StorageError::Refused(format!(
                "not {what} {} files: this data directory's stored data was found damaged ({d})",
                self.prefix
            ))),
            None => Ok(()),
        }
    }

    /// Make the directory entries of the files durable (a file just created), so that a power
    /// loss cannot leave the database pointing into a file whose name was lost. Only unix has a
    /// directory fsync; elsewhere there is nothing to call.
    #[cfg(unix)]
    fn sync_dir(&self) -> Result<()> {
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    /// Append a record and fsync it, and the directory when the file is new. Returns where the
    /// payload is. Refused once damage was found ([CHAIN-7]).
    pub fn append(&self, payload: &[u8]) -> Result<FilePos> {
        self.refuse_after_damage("appending to")?;
        let len = u32::try_from(payload.len())
            .ok()
            .filter(|l| *l <= MAX_RECORD_LEN)
            .ok_or_else(|| {
                StorageError::Refused(format!(
                    "a record of {} bytes, more than the {MAX_RECORD_LEN} any record may hold",
                    payload.len()
                ))
            })?;
        let mut tail = self
            .tail
            .lock()
            .map_err(|_| StorageError::Refused("poisoned lock".into()))?;
        let record = RECORD_HEADER + u64::from(len);
        if tail.len > 0 && tail.len + record > self.max_file_size {
            tail.file += 1;
            tail.len = 0;
        }
        let path = self.path(tail.file);
        let created = !path.exists();
        let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
        // A previous crash may have left a torn record: write after the real end of file.
        let start = f.seek(SeekFrom::End(0))?;
        let mut buf = Vec::with_capacity(payload.len() + 12);
        buf.extend_from_slice(&self.magic);
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&checksum(payload));
        buf.extend_from_slice(payload);
        f.write_all(&buf)?;
        f.sync_data()?;
        // A new file (or one left empty by an earlier run, whose entry may not be durable yet):
        // its name must reach the disk before the database records a position in it.
        if created || start == 0 {
            #[cfg(unix)]
            self.sync_dir()?;
            #[cfg(test)]
            self.dir_syncs
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        tail.len = start + record;
        Ok(FilePos {
            file: tail.file,
            offset: start + RECORD_HEADER,
            len,
        })
    }

    /// Every file that exists, oldest first, with its size in bytes (pruning, [CHAIN-5]).
    pub fn files(&self) -> Result<Vec<(u32, u64)>> {
        let tail = self
            .tail
            .lock()
            .map_err(|_| StorageError::Refused("poisoned lock".into()))?
            .file;
        let mut out = Vec::new();
        for file in 0..=tail {
            match fs::metadata(self.path(file)) {
                Ok(m) => out.push((file, m.len())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    /// The file new records go to; it is never removed.
    pub fn tail_file(&self) -> Result<u32> {
        Ok(self
            .tail
            .lock()
            .map_err(|_| StorageError::Refused("poisoned lock".into()))?
            .file)
    }

    /// Delete file `file` (pruning, [CHAIN-5]). Refused for the file records are appended to; a file that
    /// is already gone is not an error.
    pub fn remove(&self, file: u32) -> Result<()> {
        self.refuse_after_damage("removing")?;
        if file >= self.tail_file()? {
            return Err(StorageError::Refused(format!(
                "refusing to remove {} file {file}, which is still written",
                self.prefix
            )));
        }
        match fs::remove_file(self.path(file)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Read the payload at `pos`, verifying the record header (magic, length, checksum). A record
    /// that fails, or that the file ends inside (a torn write), is [`StorageError::Corrupt`] and
    /// is reported as damage ([CHAIN-7]). A file that cannot be opened (pruning deleted it, or
    /// its permissions) is an I/O error naming the file, not damage.
    pub fn read(&self, pos: FilePos) -> Result<Vec<u8>> {
        let path = self.path(pos.file);
        let mut f = File::open(&path)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let result = Self::read_record(&mut f, pos).and_then(|(header, payload)| {
            let ok = header[..4] == self.magic
                && header[4..8] == pos.len.to_le_bytes()
                && header[8..12] == checksum(&payload);
            if ok {
                Ok(payload)
            } else {
                Err(StorageError::Corrupt(format!(
                    "bad record in {}{:05}.dat at {pos:?}: its magic, length or checksum does not \
                     match",
                    self.prefix, pos.file
                )))
            }
        });
        if let Err(e) = &result
            && e.is_damage()
        {
            self.damage.report(&e.to_string());
        }
        result
    }

    fn read_record(f: &mut File, pos: FilePos) -> Result<([u8; 12], Vec<u8>)> {
        let header_at = pos
            .offset
            .checked_sub(RECORD_HEADER)
            .ok_or_else(|| StorageError::Corrupt("record offset before header".into()))?;
        let torn = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                StorageError::Corrupt(format!(
                    "the record at {pos:?} is cut short: its file ends inside it (a torn write)"
                ))
            } else {
                e.into()
            }
        };
        if pos.len > MAX_RECORD_LEN {
            return Err(StorageError::Corrupt(format!(
                "the record at {pos:?} is longer than the {MAX_RECORD_LEN} bytes any record may hold"
            )));
        }
        f.seek(SeekFrom::Start(header_at))?;
        let mut header = [0u8; 12];
        f.read_exact(&mut header).map_err(torn)?;
        let mut payload = vec![0u8; pos.len as usize];
        f.read_exact(&mut payload).map_err(torn)?;
        Ok((header, payload))
    }
}

/// The files `{prefix}NNNNN.dat` in `dir`, oldest first: number, path, size in bytes. Other
/// names are ignored. A missing `dir` has none.
pub fn numbered_files(dir: &Path, prefix: &str) -> Result<Vec<(u32, PathBuf, u64)>> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let number = name
            .to_str()
            .and_then(|n| n.strip_prefix(prefix))
            .and_then(|n| n.strip_suffix(".dat"))
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u32>().ok());
        if let Some(n) = number {
            out.push((n, entry.path(), entry.metadata()?.len()));
        }
    }
    out.sort_unstable_by_key(|(n, _, _)| *n);
    Ok(out)
}

/// One step of [`RecordScan`].
#[derive(Debug, PartialEq, Eq)]
pub enum Scanned {
    /// A record whose header (magic, length, checksum) matches its payload.
    Record(FilePos, Vec<u8>),
    /// A record whose payload does not match its checksum. Its header still frames it (a good
    /// record, or the end of the file, follows it), so the scan goes on after it.
    Skipped {
        /// Where its payload is.
        pos: FilePos,
        /// What is wrong.
        why: String,
    },
    /// Bytes that cannot be read as records: a torn write (records appended after a crash
    /// follow it), a damaged header. The scan goes on at the next good record found after them
    /// (`offset + len`), or ends with them at the end of the file.
    Unreadable {
        /// Offset of the first byte not read as a record.
        offset: u64,
        /// How many bytes were passed over.
        len: u64,
        /// What is wrong.
        why: String,
    },
}

/// What the bytes at one offset of a scanned file are.
enum Frame {
    /// A record matching its header.
    Good(FilePos, Vec<u8>),
    /// A whole record whose payload does not match its checksum; it ends at `end`.
    BadPayload(FilePos, u64),
    /// Not the start of a whole record.
    NotRecord(String),
}

/// Every record of one block or undo file, read in order from its start, each checked against
/// its header (`--reindex`, [CHAIN-7]). Unlike [`FlatFiles::read`] it needs no position from the
/// database, and damage found is returned, not reported: the scan is what replaces a damaged
/// database. After bytes that are not a record it searches forward for the next good record (a
/// header whose length frames a payload matching its checksum), since [`FlatFiles::append`]
/// writes new records after a torn one.
pub struct RecordScan {
    file: File,
    number: u32,
    magic: [u8; 4],
    offset: u64,
    len: u64,
    done: bool,
    /// Payload bytes read to check records, found or not ([`Self::bytes_checked`]).
    checked: u64,
    /// Payload bytes read for records that did not match, and while searching for the next good record.
    searched: u64,
}

impl RecordScan {
    /// Scan file number `number` at `path`, whose records start with `magic`.
    pub fn open(path: &Path, number: u32, magic: [u8; 4]) -> Result<Self> {
        let file = File::open(path)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            number,
            magic,
            offset: 0,
            len,
            done: false,
            checked: 0,
            searched: 0,
        })
    }

    /// Bytes of the file read so far.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Payload bytes read so far to check records against their checksums: at most three times the file's length plus
    /// four of the longest records (128 MiB), whatever the file holds ([`Self::search_budget`]).
    pub fn bytes_checked(&self) -> u64 {
        self.checked
    }

    /// How many payload bytes the searches for good records may read in all: twice the file's length, plus two of the
    /// longest records. Each candidate a search tries reads the payload its header claims, so a file made of headers
    /// that each claim most of what follows would otherwise cost time growing with the square of its length. Damage
    /// the node can cause (a torn record, records appended after it) costs one torn record and the record found,
    /// well inside this; past it the rest of the file is reported unreadable.
    fn search_budget(&self) -> u64 {
        self.len
            .saturating_mul(2)
            .saturating_add(2 * u64::from(MAX_RECORD_LEN))
    }

    fn read_at(&mut self, at: u64, buf: &mut [u8]) -> Result<()> {
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(buf)?;
        Ok(())
    }

    /// Read the record that would start at `at`.
    fn frame_at(&mut self, at: u64) -> Result<Frame> {
        if self.len.saturating_sub(at) < RECORD_HEADER {
            return Ok(Frame::NotRecord(
                "the file ends inside a record header (a torn write)".into(),
            ));
        }
        let mut header = [0u8; 12];
        self.read_at(at, &mut header)?;
        if header[..4] != self.magic {
            return Ok(Frame::NotRecord(
                "no record starts here (its magic does not match)".into(),
            ));
        }
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if len > MAX_RECORD_LEN {
            return Ok(Frame::NotRecord(format!(
                "a record header gives {len} bytes, more than any record may hold (a damaged length)"
            )));
        }
        let end = at + RECORD_HEADER + u64::from(len);
        if end > self.len {
            return Ok(Frame::NotRecord(format!(
                "a record header gives {len} bytes, more than the rest of the file (a torn write, \
                 or a damaged length)"
            )));
        }
        let pos = FilePos {
            file: self.number,
            offset: at + RECORD_HEADER,
            len,
        };
        let mut payload = vec![0u8; len as usize];
        self.read_at(pos.offset, &mut payload)?;
        self.checked += u64::from(len);
        if header[8..12] == checksum(&payload) {
            Ok(Frame::Good(pos, payload))
        } else {
            Ok(Frame::BadPayload(pos, end))
        }
    }

    /// The offset of the first good record at or after `from`, or the end of the file.
    fn next_good(&mut self, from: u64) -> Result<u64> {
        const CHUNK: u64 = 1 << 20;
        let mut buf = Vec::new();
        let mut start = from;
        while self.len.saturating_sub(start) >= RECORD_HEADER {
            let want = (self.len - start).min(CHUNK);
            buf.resize(usize::try_from(want).unwrap_or(1 << 20), 0);
            self.read_at(start, &mut buf)?;
            let candidates: Vec<u64> = buf
                .windows(4)
                .enumerate()
                .filter(|(_, w)| *w == self.magic)
                .map(|(i, _)| start + u64::try_from(i).unwrap_or(u64::MAX))
                .collect();
            for at in candidates {
                let before = self.checked;
                let good = matches!(self.frame_at(at)?, Frame::Good(..));
                self.searched += self.checked - before;
                if good {
                    return Ok(at);
                }
                if self.searched > self.search_budget() {
                    return Ok(self.len);
                }
            }
            // The next chunk overlaps this one by 3 bytes: a magic across the boundary is seen.
            start += want.saturating_sub(3).max(1);
        }
        Ok(self.len)
    }

    fn step(&mut self) -> Result<Scanned> {
        let at = self.offset;
        let why = match self.frame_at(at)? {
            Frame::Good(pos, payload) => {
                self.offset = pos.offset + u64::from(pos.len);
                return Ok(Scanned::Record(pos, payload));
            }
            Frame::BadPayload(pos, end) => {
                // Bytes read for nothing: they count against the search budget too.
                self.searched += u64::from(pos.len);
                // A damaged payload whose header still frames it: the next good record (or the
                // end of the file) follows. Otherwise the length itself may be damaged, or the
                // record torn with records appended after it: nothing up to the next good record
                // can be trusted.
                let next = self.next_good(at + 1)?;
                if next == end {
                    self.offset = end;
                    return Ok(Scanned::Skipped {
                        pos,
                        why: "its payload does not match its checksum".into(),
                    });
                }
                "a record does not match its checksum and no good record follows it (a torn \
                 write, or a damaged length)"
                    .to_string()
            }
            Frame::NotRecord(why) => why,
        };
        let next = self.next_good(at + 1)?;
        self.offset = next;
        Ok(Scanned::Unreadable {
            offset: at,
            len: next - at,
            why,
        })
    }
}

impl Iterator for RecordScan {
    type Item = Result<Scanned>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.offset >= self.len {
            return None;
        }
        let step = self.step();
        if step.is_err() {
            self.done = true;
        }
        Some(step)
    }
}

// ---------------------------------------------------------------------------------------------
// Database
// ---------------------------------------------------------------------------------------------

const INDEX: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("block_index");
const COINS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("coins");
/// The UTXO set of a snapshot chainstate ([CHAIN-6]) while its blocks below the base are
/// validated in the background; also where a snapshot file is staged while it is read.
const SNAPSHOT_COINS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("snapshot_coins");
const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");

/// Metadata key of the block whose UTXO state is on disk (in the validated set, [`Coins::Validated`]).
pub const META_BEST_BLOCK: &str = "best_block";
/// Metadata key of the loaded snapshot ([CHAIN-6]); present while it is not yet validated.
pub const META_SNAPSHOT: &str = "snapshot";
/// Metadata key of the block whose UTXO state is in the snapshot set ([`Coins::Snapshot`]).
pub const META_SNAPSHOT_BEST_BLOCK: &str = "snapshot_best_block";
/// Metadata key of the snapshot whose background validation completed ([CHAIN-6]).
pub const META_SNAPSHOT_VALIDATED: &str = "snapshot_validated";
/// Metadata key of the snapshots that failed background validation ([CHAIN-6]): never loaded
/// again into this data directory.
pub const META_SNAPSHOT_REJECTED: &str = "snapshot_rejected";
/// Metadata key of the heights of scheduled rules the active chain was judged under ([CHAIN-8]);
/// absent on a network without one.
pub const META_RULE_HEIGHTS: &str = "rule_heights";
/// Metadata key of the storage format version. Its value is the version as u32 little-endian,
/// the only value stored without a checksum.
pub const META_VERSION: &str = "version";
/// Current storage format version. 1: values as they are; 2 ([CHAIN-7]): every value is
/// [`seal`]ed. A version 1 database is migrated when it opens (one transaction).
pub const STORAGE_VERSION: u32 = 2;
/// The highest format number taken as possibly a later release's; any other unknown value (0,
/// a larger number, a value that is not 4 bytes) is damage. The version is the one value stored
/// without a checksum, so an unknown small number is either.
const PLAUSIBLE_FUTURE_VERSION: u32 = 16;

/// Seal tags ([`seal`]): which table a value belongs to. Both coin tables share one tag, since a
/// snapshot's set becomes the validated set by a rename ([`ChainDb::promote_snapshot`]).
const TAG_INDEX: &[u8] = b"ltr/block_index";
const TAG_COIN: &[u8] = b"ltr/coin";
const TAG_META: &[u8] = b"ltr/meta";

/// A change to the UTXO set: `Some` adds or replaces, `None` deletes.
pub type CoinChange = (Vec<u8>, Option<Vec<u8>>);

/// Which UTXO set ([CHAIN-6]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coins {
    /// The set built by validating every block from genesis; its best block is
    /// [`META_BEST_BLOCK`].
    Validated,
    /// The set loaded from a snapshot and advanced by the blocks above its base; its best block
    /// is [`META_SNAPSHOT_BEST_BLOCK`].
    Snapshot,
}

impl Coins {
    const fn table(self) -> TableDefinition<'static, &'static [u8], &'static [u8]> {
        match self {
            Self::Validated => COINS,
            Self::Snapshot => SNAPSHOT_COINS,
        }
    }

    const fn best_key(self) -> &'static str {
        match self {
            Self::Validated => META_BEST_BLOCK,
            Self::Snapshot => META_SNAPSHOT_BEST_BLOCK,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Validated => "coins",
            Self::Snapshot => "snapshot_coins",
        }
    }
}

/// What [`ChainDb::open`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// redb's page checksums did not all verify and it repaired the file (rolling back to its
    /// previous commit, or rebuilding its allocator state).
    pub repaired: bool,
    /// Records sealed while migrating a version 1 database ([CHAIN-7]); 0 when none was.
    pub migrated: u64,
    /// Size of the file when redb's integrity check read it, in bytes.
    pub checked_bytes: u64,
    /// How long that check took (it reads the whole file).
    pub check_time: Duration,
}

fn unsealed(tag: &[u8], table: &str, key: &[u8], stored: &[u8]) -> Result<Vec<u8>> {
    unseal(tag, key, stored).map(<[u8]>::to_vec).ok_or_else(|| {
        StorageError::Corrupt(format!(
            "chain.redb: the checksum of a value in table {table} (key {}) does not match: the \
             database is damaged",
            short_hex(key)
        ))
    })
}

fn short_hex(key: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = key.iter().take(40).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    if key.len() > 40 {
        out.push('…');
    }
    if out.is_empty() {
        out.push_str("empty");
    }
    out
}

/// The error for a storage format value this release does not know: a small number above the
/// current one may be a newer release's (or a damaged value: the version has no checksum), and
/// anything else is damage ([CHAIN-7]).
fn unknown_version(stored: &[u8]) -> StorageError {
    match <[u8; 4]>::try_from(stored).map(u32::from_le_bytes) {
        Ok(n) if n > STORAGE_VERSION && n <= PLAUSIBLE_FUTURE_VERSION => {
            StorageError::Refused(format!(
                "chain.redb has storage format {n}, which this release does not know (it knows 1 \
                 and {STORAGE_VERSION}): either a newer release wrote it, and then that release \
                 must run it, or the format value itself is damaged, and then: {REINDEX_NEEDED}"
            ))
        }
        _ => StorageError::Corrupt(format!(
            "chain.redb: its storage format value (bytes {stored:02x?}) is not one any release \
             writes: the database is damaged"
        )),
    }
}

/// The chain database. Every value carries a checksum ([`seal`]), checked on every read
/// ([CHAIN-7]); every call into redb is [`contain`]ed; damage found is reported to
/// [`ChainDb::damage`].
pub struct ChainDb {
    // Closing is contained too: it writes the allocator state.
    db: Contained<Database>,
    damage: Arc<Damage>,
}

impl ChainDb {
    /// Open or create the database at `path`, with its own damage record.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, Arc::default()).map(|(db, _)| db)
    }

    /// Open or create the database at `path`, reporting damage to `damage` ([CHAIN-7]):
    /// - redb verifies every page checksum of the file (`Database::check_integrity`); if they
    ///   fail and it repaired the file, [`OpenReport::repaired`] says so;
    /// - a version 1 database is migrated to version 2 (every value sealed) in one transaction;
    ///   a version this release does not know is refused.
    ///
    /// A panic inside redb on a damaged file ("Malformed allocator state") is an error here.
    pub fn open_with(path: &Path, damage: Arc<Damage>) -> Result<(Self, OpenReport)> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let opened = contain(Store::Chain, "opening chain.redb", || {
            let mut db = Database::create(path)?;
            let checked_bytes = fs::metadata(path).map_or(0, |m| m.len());
            let started = Instant::now();
            let clean = db.check_integrity()?;
            Ok((db, clean, checked_bytes, started.elapsed()))
        });
        let (db, clean, checked_bytes, check_time) = match opened {
            Ok(v) => v,
            Err(e) => {
                if e.is_damage() {
                    damage.report(&e.to_string());
                }
                return Err(e);
            }
        };
        let this = Self {
            db: Contained::new(db, Store::Chain, "closing chain.redb"),
            damage,
        };
        let migrated = this.checked("preparing chain.redb", |db| {
            let txn = db.begin_write()?;
            let migrated = {
                txn.open_table(INDEX)?;
                txn.open_table(COINS)?;
                txn.open_table(SNAPSHOT_COINS)?;
                let meta = txn.open_table(META)?;
                let existing = meta.get(META_VERSION)?.map(|v| v.value().to_vec());
                drop(meta);
                match existing {
                    None => {
                        txn.open_table(META)?
                            .insert(META_VERSION, STORAGE_VERSION.to_le_bytes().as_slice())?;
                        0
                    }
                    Some(v) if v == STORAGE_VERSION.to_le_bytes() => 0,
                    Some(v) if v == 1_u32.to_le_bytes() => Self::migrate_v1(&txn)?,
                    Some(v) => return Err(unknown_version(&v)),
                }
            };
            txn.commit()?;
            Ok(migrated)
        })?;
        let report = OpenReport {
            repaired: !clean,
            migrated,
            checked_bytes,
            check_time,
        };
        Ok((this, report))
    }

    /// Seal every value of a version 1 database and write version 2, in `txn`.
    fn migrate_v1(txn: &redb::WriteTransaction) -> Result<u64> {
        let mut count = 0_u64;
        for (def, tag) in [
            (INDEX, TAG_INDEX),
            (COINS, TAG_COIN),
            (SNAPSHOT_COINS, TAG_COIN),
        ] {
            let mut table = txn.open_table(def)?;
            let records: Vec<(Vec<u8>, Vec<u8>)> = table
                .iter()?
                .map(|item| item.map(|(k, v)| (k.value().to_vec(), v.value().to_vec())))
                .collect::<std::result::Result<_, _>>()?;
            for (k, v) in &records {
                table.insert(k.as_slice(), seal(tag, k, v).as_slice())?;
            }
            count += records.len() as u64;
        }
        let mut meta = txn.open_table(META)?;
        let records: Vec<(String, Vec<u8>)> = meta
            .iter()?
            .map(|item| item.map(|(k, v)| (k.value().to_owned(), v.value().to_vec())))
            .collect::<std::result::Result<_, _>>()?;
        for (k, v) in &records {
            if k != META_VERSION {
                meta.insert(k.as_str(), seal(TAG_META, k.as_bytes(), v).as_slice())?;
                count += 1;
            }
        }
        meta.insert(META_VERSION, STORAGE_VERSION.to_le_bytes().as_slice())?;
        Ok(count)
    }

    /// The damage record this database reports to (shared with the block files).
    pub fn damage(&self) -> &Arc<Damage> {
        &self.damage
    }

    /// Run `f` on the database: panics inside are contained, and damage is reported.
    fn checked<T>(&self, what: &'static str, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        let result = contain(Store::Chain, what, || f(self.db.get()?));
        if let Err(e) = &result
            && e.is_damage()
        {
            self.damage.report(&e.to_string());
        }
        result
    }

    /// [`ChainDb::checked`] for a write, refused once damage was found in this data directory
    /// ([CHAIN-7]): nothing more goes into a database that failed its checks, from any thread.
    fn write<T>(&self, what: &'static str, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        if let Some(d) = self.damage.get() {
            return Err(StorageError::Refused(format!(
                "not {what}: chain.redb is not written once this data directory's stored data \
                 was found damaged ({d})"
            )));
        }
        self.checked(what, f)
    }

    /// All block-index records (values checked).
    pub fn load_index(&self) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.checked("reading the block index", |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(INDEX)?;
            let mut out = Vec::new();
            for item in table.iter()? {
                let (k, v) = item?;
                let key = k.value().to_vec();
                let value = unsealed(TAG_INDEX, "block_index", &key, v.value())?;
                out.push((key, value));
            }
            Ok(out)
        })
    }

    /// Insert or replace block-index records in one transaction.
    pub fn put_index(&self, records: &[(&[u8], &[u8])]) -> Result<()> {
        self.write("writing the block index", |db| {
            let txn = db.begin_write()?;
            {
                let mut table = txn.open_table(INDEX)?;
                for (k, v) in records {
                    table.insert(*k, seal(TAG_INDEX, k, v).as_slice())?;
                }
            }
            txn.commit()?;
            Ok(())
        })
    }

    /// Read one coin of the validated set.
    pub fn coin(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.coin_in(Coins::Validated, key)
    }

    /// Read one coin of `set` (checked).
    pub fn coin_in(&self, set: Coins, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.checked("reading a coin", |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(set.table())?;
            table
                .get(key)?
                .map(|v| unsealed(TAG_COIN, set.name(), key, v.value()))
                .transpose()
        })
    }

    /// [CHAIN-7]: whether a lookup of `key` in `set` can be trusted, before a block is found
    /// invalid because of what it returned (a coin absent, or present). redb verifies its page
    /// checksums only at open, and a lookup that a damaged key or branch page sends astray finds
    /// nothing, which no value checksum can see. So this reads the whole set in one read
    /// transaction: every value checked against its key, the keys strictly increasing, as many
    /// as the table counts, and `key` found by the scan exactly when a lookup finds it. Any
    /// mismatch is damage (reported). One full read of the set: called only for such a verdict.
    pub fn verify_coin_lookup(&self, set: Coins, key: &[u8]) -> Result<()> {
        self.checked("checking the UTXO set", |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(set.table())?;
            let counted = table.len()?;
            let damaged = |why: String| {
                StorageError::Corrupt(format!(
                    "chain.redb: {why} in table {}: the database is damaged",
                    set.name()
                ))
            };
            let mut seen = 0_u64;
            let mut scanned = false;
            let mut previous: Vec<u8> = Vec::new();
            for item in table.iter()? {
                let (k, v) = item?;
                let k = k.value();
                if unseal(TAG_COIN, k, v.value()).is_none() {
                    return Err(damaged(format!(
                        "the checksum of the value under key {} does not match",
                        short_hex(k)
                    )));
                }
                if seen > 0 && previous.as_slice() >= k {
                    return Err(damaged(format!(
                        "key {} comes after {} in a full read",
                        short_hex(k),
                        short_hex(&previous)
                    )));
                }
                previous.clear();
                previous.extend_from_slice(k);
                scanned |= k == key;
                seen += 1;
            }
            if seen != counted {
                return Err(damaged(format!(
                    "a full read finds {seen} coins where the table counts {counted}"
                )));
            }
            let looked_up = table.get(key)?.is_some();
            if looked_up != scanned {
                return Err(damaged(format!(
                    "a lookup of key {} {} it and a full read {} it",
                    short_hex(key),
                    if looked_up { "finds" } else { "does not find" },
                    if scanned { "finds" } else { "does not find" }
                )));
            }
            Ok(())
        })
    }

    /// Apply UTXO changes to the validated set and set its best-block marker atomically.
    pub fn write_coins(&self, changes: &[CoinChange], best_block: &[u8]) -> Result<()> {
        self.write_coins_in(Coins::Validated, changes, best_block)
    }

    /// Apply UTXO changes to `set` and set its best-block marker atomically.
    pub fn write_coins_in(
        &self,
        set: Coins,
        changes: &[CoinChange],
        best_block: &[u8],
    ) -> Result<()> {
        self.write_coins_and_index(set, changes, best_block, &[])
    }

    /// [`ChainDb::write_coins_in`] and block-index records, in one transaction.
    pub fn write_coins_and_index(
        &self,
        set: Coins,
        changes: &[CoinChange],
        best_block: &[u8],
        index: &[(&[u8], &[u8])],
    ) -> Result<()> {
        self.write("writing coins", |db| {
            let mut txn = db.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            if !index.is_empty() {
                let mut table = txn.open_table(INDEX)?;
                for (k, v) in index {
                    table.insert(*k, seal(TAG_INDEX, k, v).as_slice())?;
                }
            }
            {
                let mut coins = txn.open_table(set.table())?;
                for (k, v) in changes {
                    match v {
                        Some(v) => {
                            coins.insert(k.as_slice(), seal(TAG_COIN, k, v).as_slice())?;
                        }
                        None => {
                            coins.remove(k.as_slice())?;
                        }
                    }
                }
                let mut meta = txn.open_table(META)?;
                let key = set.best_key();
                meta.insert(key, seal(TAG_META, key.as_bytes(), best_block).as_slice())?;
            }
            txn.commit()?;
            Ok(())
        })
    }

    /// Read a metadata value (checked).
    pub fn meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.checked("reading metadata", |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(META)?;
            let stored = table.get(key)?.map(|v| v.value().to_vec());
            if key == META_VERSION {
                return Ok(stored);
            }
            stored
                .map(|v| unsealed(TAG_META, "meta", key.as_bytes(), &v))
                .transpose()
        })
    }

    /// Set a metadata value.
    pub fn put_meta(&self, key: &str, value: &[u8]) -> Result<()> {
        if key == META_VERSION {
            return Err(StorageError::Refused(
                "the storage format version is written by ChainDb::open only".into(),
            ));
        }
        self.write("writing metadata", |db| {
            let mut txn = db.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            txn.open_table(META)?
                .insert(key, seal(TAG_META, key.as_bytes(), value).as_slice())?;
            txn.commit()?;
            Ok(())
        })
    }

    /// Every coin of the validated set, in key order (for tests; reads the whole set).
    pub fn all_coins(&self) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.all_coins_in(Coins::Validated)
    }

    /// Every coin of `set`, in key order (for tests; reads the whole set).
    pub fn all_coins_in(&self, set: Coins) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut out = Vec::new();
        self.for_each_coin_in(set, |k, v| {
            out.push((k.to_vec(), v.to_vec()));
            Ok(())
        })?;
        Ok(out)
    }

    /// Visit every coin of the validated set in key order, without collecting them in memory.
    pub fn for_each_coin(&self, f: impl FnMut(&[u8], &[u8]) -> Result<()>) -> Result<()> {
        self.for_each_coin_in(Coins::Validated, f)
    }

    /// Visit every coin of `set` in key order, from one consistent read, without collecting them
    /// in memory. Each value is checked before `f` sees it.
    pub fn for_each_coin_in(
        &self,
        set: Coins,
        mut f: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.checked("reading the UTXO set", |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(set.table())?;
            for item in table.iter()? {
                let (k, v) = item?;
                let key = k.value();
                let value = unseal(TAG_COIN, key, v.value()).ok_or_else(|| {
                    StorageError::Corrupt(format!(
                        "chain.redb: the checksum of a value in table {} (key {}) does not \
                         match: the database is damaged",
                        set.name(),
                        short_hex(key)
                    ))
                })?;
                f(key, value)?;
            }
            Ok(())
        })
    }

    /// Number of coins in the validated set.
    pub fn coin_count(&self) -> Result<u64> {
        self.coin_count_in(Coins::Validated)
    }

    /// Number of coins in `set`.
    pub fn coin_count_in(&self, set: Coins) -> Result<u64> {
        self.checked("counting coins", |db| {
            let txn = db.begin_read()?;
            let table = txn.open_table(set.table())?;
            Ok(table.len()?)
        })
    }

    // -----------------------------------------------------------------------------------------
    // Snapshots ([CHAIN-6])
    // -----------------------------------------------------------------------------------------

    /// Empty the snapshot set (a snapshot being staged, or one left by a load that crashed).
    pub fn clear_snapshot_coins(&self) -> Result<()> {
        self.write("clearing the snapshot coins", |db| {
            let mut txn = db.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            {
                let mut meta = txn.open_table(META)?;
                meta.remove(META_SNAPSHOT)?;
                meta.remove(META_SNAPSHOT_BEST_BLOCK)?;
            }
            txn.delete_table(SNAPSHOT_COINS)?;
            txn.open_table(SNAPSHOT_COINS)?;
            txn.commit()?;
            Ok(())
        })
    }

    /// Add coins to the snapshot set while a snapshot file is read. Nothing uses them until
    /// [`ChainDb::activate_snapshot`] commits.
    pub fn stage_snapshot_coins(&self, coins: &[(Vec<u8>, Vec<u8>)]) -> Result<()> {
        self.write("staging snapshot coins", |db| {
            let txn = db.begin_write()?;
            {
                let mut table = txn.open_table(SNAPSHOT_COINS)?;
                for (k, v) in coins {
                    table.insert(k.as_slice(), seal(TAG_COIN, k, v).as_slice())?;
                }
            }
            txn.commit()?;
            Ok(())
        })
    }

    /// Make the staged snapshot set a chainstate, in one transaction: the snapshot record and
    /// the set's best block (the base) are written together, after which a restart opens it.
    pub fn activate_snapshot(&self, record: &[u8], base: &[u8]) -> Result<()> {
        self.write("activating a snapshot", |db| {
            let mut txn = db.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            {
                let mut meta = txn.open_table(META)?;
                meta.insert(
                    META_SNAPSHOT,
                    seal(TAG_META, META_SNAPSHOT.as_bytes(), record).as_slice(),
                )?;
                meta.insert(
                    META_SNAPSHOT_BEST_BLOCK,
                    seal(TAG_META, META_SNAPSHOT_BEST_BLOCK.as_bytes(), base).as_slice(),
                )?;
            }
            txn.commit()?;
            Ok(())
        })
    }

    /// Background validation matched the snapshot: in one transaction the snapshot set replaces
    /// the validated set (with its best block), the snapshot record goes, and
    /// [`META_SNAPSHOT_VALIDATED`] records `validated`.
    pub fn promote_snapshot(&self, validated: &[u8]) -> Result<()> {
        self.write("promoting a snapshot", |db| {
            let mut txn = db.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            {
                let mut meta = txn.open_table(META)?;
                let stored = meta
                    .get(META_SNAPSHOT_BEST_BLOCK)?
                    .map(|v| v.value().to_vec())
                    .ok_or_else(|| StorageError::Corrupt("snapshot without a best block".into()))?;
                let best = unsealed(
                    TAG_META,
                    "meta",
                    META_SNAPSHOT_BEST_BLOCK.as_bytes(),
                    &stored,
                )?;
                meta.insert(
                    META_BEST_BLOCK,
                    seal(TAG_META, META_BEST_BLOCK.as_bytes(), &best).as_slice(),
                )?;
                meta.remove(META_SNAPSHOT)?;
                meta.remove(META_SNAPSHOT_BEST_BLOCK)?;
                meta.insert(
                    META_SNAPSHOT_VALIDATED,
                    seal(TAG_META, META_SNAPSHOT_VALIDATED.as_bytes(), validated).as_slice(),
                )?;
            }
            txn.delete_table(COINS)?;
            txn.rename_table(SNAPSHOT_COINS, COINS)?;
            txn.open_table(SNAPSHOT_COINS)?;
            txn.commit()?;
            Ok(())
        })
    }

    /// Background validation contradicted the snapshot: in one transaction the snapshot set and
    /// record go, `rejected` is written to [`META_SNAPSHOT_REJECTED`], and the block-index
    /// records `index` (the entries the snapshot chainstate judged) are written. The validated
    /// set stays the chainstate.
    pub fn reject_snapshot(&self, rejected: &[u8], index: &[(&[u8], &[u8])]) -> Result<()> {
        self.write("rejecting a snapshot", |db| {
            let mut txn = db.begin_write()?;
            txn.set_durability(Durability::Immediate)?;
            {
                let mut table = txn.open_table(INDEX)?;
                for (k, v) in index {
                    table.insert(*k, seal(TAG_INDEX, k, v).as_slice())?;
                }
            }
            {
                let mut meta = txn.open_table(META)?;
                meta.remove(META_SNAPSHOT)?;
                meta.remove(META_SNAPSHOT_BEST_BLOCK)?;
                meta.insert(
                    META_SNAPSHOT_REJECTED,
                    seal(TAG_META, META_SNAPSHOT_REJECTED.as_bytes(), rejected).as_slice(),
                )?;
            }
            txn.delete_table(SNAPSHOT_COINS)?;
            txn.open_table(SNAPSHOT_COINS)?;
            txn.commit()?;
            Ok(())
        })
    }
}

/// What `--reindex` reads of the chain database it replaces ([CHAIN-7]): nothing it rebuilds
/// from, only whether it may run at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OldChainDb {
    /// A UTXO snapshot was loaded and is not validated yet ([CHAIN-6]).
    pub unvalidated_snapshot: bool,
    /// The block-index values whose checksum matches (encoded entries).
    pub index: Vec<Vec<u8>>,
    /// Block-index values whose checksum does not match, left out of `index`.
    pub damaged: u64,
}

/// Read [`OldChainDb`] from the chain database at `path`, which may be damaged. The file is
/// opened read-only, so it is never written (a reindex interrupted at any point leaves it as it
/// was), and with redb's integrity check, which verifies every page checksum, rebuilds the
/// allocator state in memory after an unclean shutdown and reports damage as an error instead
/// of panicking. A panic inside redb anyway is contained under [`Store::ChainBeforeReindex`],
/// whose remedy says to delete the file rather than run the reindex again as it is.
pub fn read_old_chain_db(path: &Path) -> Result<OldChainDb> {
    contain(
        Store::ChainBeforeReindex,
        "reading chain.redb before a reindex",
        || {
            let db = redb::Builder::new()
                .set_check_integrity_on_open(true)
                .open_read_only(path)?;
            let txn = db.begin_read()?;
            let mut out = OldChainDb::default();
            match txn.open_table(META) {
                Ok(meta) => out.unvalidated_snapshot = meta.get(META_SNAPSHOT)?.is_some(),
                Err(redb::TableError::TableDoesNotExist(_)) => {}
                Err(e) => return Err(e.into()),
            }
            match txn.open_table(INDEX) {
                Ok(index) => {
                    for item in index.iter()? {
                        let (k, v) = item?;
                        match unseal(TAG_INDEX, k.value(), v.value()) {
                            Some(value) => out.index.push(value.to_vec()),
                            None => out.damaged += 1,
                        }
                    }
                }
                Err(redb::TableError::TableDoesNotExist(_)) => {}
                Err(e) => return Err(e.into()),
            }
            drop(txn);
            drop(db);
            Ok(out)
        },
    )
}

/// Helpers for tests in other crates (feature `testing`): damage a closed database as the tests
/// of [CHAIN-7] need it.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::{Database, Path, Result, StorageError, TableDefinition};

    /// Move what is stored under `from` to `to` in table `table` of the closed database at
    /// `path`, through redb, so its page checksums stay valid: what a key byte flipped in memory,
    /// then written back by redb with a fresh checksum, leaves.
    pub fn move_raw(path: &Path, table: &str, from: &[u8], to: &[u8]) -> Result<()> {
        let db = Database::create(path)?;
        let txn = db.begin_write()?;
        {
            let def: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new(table);
            let mut t = txn.open_table(def)?;
            let value = t
                .remove(from)?
                .map(|v| v.value().to_vec())
                .ok_or_else(|| StorageError::Refused(format!("no such key in {table}")))?;
            t.insert(to, value.as_slice())?;
        }
        txn.commit()?;
        Ok(())
    }

    /// Write `value` under `key` of a table with text keys (`meta`) of the closed database at
    /// `path`, as it is, bypassing any seal.
    pub fn put_raw_meta(path: &Path, table: &str, key: &str, value: &[u8]) -> Result<()> {
        let db = Database::create(path)?;
        let txn = db.begin_write()?;
        {
            let def: TableDefinition<'_, &str, &[u8]> = TableDefinition::new(table);
            txn.open_table(def)?.insert(key, value)?;
        }
        txn.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_files_round_trip_and_roll_over() {
        let dir = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 100).expect("open");
        let a = files.append(&[1; 40]).expect("a");
        let b = files.append(&[2; 40]).expect("b"); // 52 + 52 > 100: rolls to file 1
        assert_eq!((a.file, b.file), (0, 1));
        assert_eq!(files.read(a).expect("read"), vec![1; 40]);
        assert_eq!(files.read(b).expect("read"), vec![2; 40]);
        // Reopen continues in the last file.
        drop(files);
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1000).expect("reopen");
        let c = files.append(&[3; 10]).expect("c");
        assert_eq!(c.file, 1);
        assert_eq!(files.read(c).expect("read"), vec![3; 10]);
    }

    #[test]
    fn pruned_files_are_skipped_and_the_tail_is_kept() {
        // covers: [CHAIN-5]
        let dir = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 100).expect("open");
        let pos: Vec<FilePos> = (0..4u8)
            .map(|i| files.append(&[i; 40]).expect("append"))
            .collect();
        assert_eq!(files.tail_file().expect("tail"), 3);
        assert_eq!(files.files().expect("files").len(), 4);
        // The file records go to is never removed; a missing file is not an error.
        assert!(files.remove(3).is_err());
        files.remove(0).expect("remove 0");
        files.remove(1).expect("remove 1");
        files.remove(1).expect("already gone");
        assert_eq!(
            files.files().expect("files"),
            vec![(2, 52), (3, 52)],
            "the remaining files, with their sizes"
        );
        assert!(files.read(pos[0]).is_err());
        assert_eq!(files.read(pos[2]).expect("read"), vec![2; 40]);
        // Reopening with the first files gone continues in the last file, not in file 0.
        drop(files);
        fs::write(dir.path().join("rev00009.dat"), b"").expect("other prefix");
        fs::write(dir.path().join("blk0000x.dat"), b"").expect("not a number");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 100).expect("reopen");
        assert_eq!(files.tail_file().expect("tail"), 3);
        assert_eq!(files.append(&[9; 40]).expect("append").file, 4);
        assert!(!dir.path().join("blk00000.dat").exists());
    }

    #[test]
    fn corruption_is_detected() {
        let dir = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20).expect("open");
        let pos = files.append(b"hello world").expect("append");
        let path = dir.path().join("blk00000.dat");
        let mut bytes = fs::read(&path).expect("read");
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&path, bytes).expect("write");
        assert!(matches!(files.read(pos), Err(StorageError::Corrupt(_))));
    }

    #[test]
    fn torn_append_is_unreachable() {
        let dir = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20).expect("open");
        let a = files.append(b"first").expect("a");
        // Simulate a crash mid-append: garbage at the end of the file.
        let path = dir.path().join("blk00000.dat");
        let mut f = OpenOptions::new().append(true).open(&path).expect("open");
        f.write_all(b"TESTgarb").expect("write");
        drop(files);
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20).expect("reopen");
        let b = files.append(b"second").expect("b");
        assert_eq!(files.read(a).expect("a"), b"first");
        assert_eq!(files.read(b).expect("b"), b"second");
    }

    #[test]
    fn a_torn_record_is_corrupt_and_reported_as_damage() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let damage = Arc::new(Damage::default());
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20)
            .expect("open")
            .with_damage(Arc::clone(&damage));
        let a = files.append(&[7; 100]).expect("a");
        let b = files.append(&[8; 100]).expect("b");
        let path = dir.path().join("blk00000.dat");
        let len = fs::metadata(&path).expect("meta").len();
        OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_len(len - 30)
            .expect("cut");
        assert_eq!(files.read(a).expect("a"), vec![7; 100]);
        assert_eq!(damage.get(), None);
        match files.read(b) {
            Err(e @ StorageError::Corrupt(_)) => {
                assert!(e.to_string().contains("cut short"), "{e}");
            }
            other => panic!("expected Corrupt, got {other:?}"),
        }
        assert!(damage.get().is_some_and(|d| d.contains("cut short")));
        // A missing file (pruned) is not damage.
        let fresh = Arc::new(Damage::default());
        let files = FlatFiles::open(dir.path(), "rev", *b"TEST", 1 << 20)
            .expect("open")
            .with_damage(Arc::clone(&fresh));
        assert!(matches!(files.read(a), Err(StorageError::Io(_))));
        assert_eq!(fresh.get(), None);
    }

    #[test]
    fn a_scan_reads_every_record_in_order_and_stops_cleanly_at_damage() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20).expect("open");
        let pos: Vec<FilePos> = (1..=4u8)
            .map(|i| files.append(&[i; 30]).expect("append"))
            .collect();
        let path = dir.path().join("blk00000.dat");
        let scan = |path: &Path| -> Vec<Scanned> {
            RecordScan::open(path, 0, *b"TEST")
                .expect("scan")
                .collect::<Result<Vec<_>>>()
                .expect("no I/O error")
        };
        let all = scan(&path);
        assert_eq!(
            all,
            (1..=4u8)
                .zip(&pos)
                .map(|(i, p)| Scanned::Record(*p, vec![i; 30]))
                .collect::<Vec<_>>()
        );

        // A flipped payload byte of record 2: skipped, and the records after it are still read.
        let mut bytes = fs::read(&path).expect("read");
        let at = usize::try_from(pos[1].offset).expect("offset") + 3;
        bytes[at] ^= 1;
        fs::write(&path, &bytes).expect("write");
        let got = scan(&path);
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(matches!(&got[1], Scanned::Skipped { pos: p, .. } if *p == pos[1]));
        assert_eq!(got[3], Scanned::Record(pos[3], vec![4; 30]));
        bytes[at] ^= 1;

        // The last record torn (cut short by a crash): the three before it, then its bytes as
        // unreadable up to the end of the file.
        let cut = bytes.len() - 7;
        fs::write(&path, &bytes[..cut]).expect("write");
        let got = scan(&path);
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(got[2], Scanned::Record(pos[2], vec![3; 30]));
        let torn_at = pos[3].offset - 12;
        assert!(
            matches!(&got[3], Scanned::Unreadable { offset, len, why } if *offset == torn_at && *len == 42 - 7 && why.contains("torn")),
            "{:?}",
            got[3]
        );

        // A damaged length in record 2's header: its bytes are passed over up to the next good
        // record, so garbage is never read as a block and records 3 and 4 are still read.
        let mut bad = bytes.clone();
        let len_at = usize::try_from(pos[1].offset).expect("offset") - 8;
        bad[len_at] ^= 0x02;
        fs::write(&path, &bad).expect("write");
        let got = scan(&path);
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(
            matches!(&got[1], Scanned::Unreadable { offset, len, .. } if *offset == pos[1].offset - 12 && *len == 42),
            "{:?}",
            got[1]
        );
        assert_eq!(got[2], Scanned::Record(pos[2], vec![3; 30]));
        assert_eq!(got[3], Scanned::Record(pos[3], vec![4; 30]));

        // numbered_files: in order, other names ignored, a missing directory empty.
        fs::write(dir.path().join("blk00002.dat"), b"").expect("write");
        fs::write(dir.path().join("rev00000.dat"), b"").expect("write");
        let listed: Vec<u32> = numbered_files(dir.path(), "blk")
            .expect("list")
            .into_iter()
            .map(|(n, _, _)| n)
            .collect();
        assert_eq!(listed, vec![0, 2]);
        assert_eq!(
            numbered_files(&dir.path().join("none"), "blk").expect("list"),
            Vec::new()
        );
    }

    #[test]
    fn a_scan_reads_the_records_appended_after_a_torn_one() {
        // covers: [CHAIN-7]
        // A crash tears record 2; the node restarts (its database never pointed at it) and
        // appends records 3 to 5 after the torn bytes. Without the search for the next good
        // record the scan stopped at the torn bytes and lost every record after them.
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("blk00000.dat");
        let first = {
            let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20).expect("open");
            let first = files.append(&[1; 300]).expect("append");
            files.append(&[2; 300]).expect("append");
            first
        };
        let len = fs::metadata(&path).expect("meta").len();
        OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_len(len - 100)
            .expect("cut");
        let torn_at = first.offset + 300;
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20).expect("reopen");
        let later: Vec<FilePos> = (3..=5u8)
            .map(|i| files.append(&[i; 300]).expect("append"))
            .collect();
        assert_eq!(
            later[0].offset - 12,
            torn_at + 312 - 100,
            "appended after the torn bytes"
        );

        let got = RecordScan::open(&path, 0, *b"TEST")
            .expect("scan")
            .collect::<Result<Vec<_>>>()
            .expect("no I/O error");
        assert_eq!(got.len(), 5, "{got:?}");
        assert_eq!(got[0], Scanned::Record(first, vec![1; 300]));
        assert!(
            matches!(&got[1], Scanned::Unreadable { offset, len, .. } if *offset == torn_at && *len == 312 - 100),
            "{:?}",
            got[1]
        );
        for (i, p) in (3..=5u8).zip(&later) {
            assert!(
                got.contains(&Scanned::Record(*p, vec![i; 300])),
                "record {i}: {got:?}"
            );
        }
        // Record 1's magic damaged, and a magic inside its payload: the search passes over that
        // magic (its "header" frames nothing) and over the torn record, to record 3.
        let mut bytes = fs::read(&path).expect("read");
        let inside = usize::try_from(first.offset).expect("offset") + 10;
        bytes[inside..inside + 4].copy_from_slice(b"TEST");
        bytes[2] ^= 1;
        fs::write(&path, &bytes).expect("write");
        let got = RecordScan::open(&path, 0, *b"TEST")
            .expect("scan")
            .collect::<Result<Vec<_>>>()
            .expect("no I/O error");
        assert!(
            matches!(&got[0], Scanned::Unreadable { offset: 0, len, .. } if *len == later[0].offset - 12),
            "{got:?}"
        );
        assert_eq!(got.len(), 4, "{got:?}");
    }

    #[test]
    fn a_crafted_file_is_scanned_in_linear_time_and_no_length_beyond_the_limit_is_read() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        // 10,000 record headers, each claiming the rest of the file with a wrong checksum, then one good record.
        let path = dir.path().join("blk00000.dat");
        let n = 10_000u32;
        let good = [7u8; 64];
        let total = u64::from(n) * RECORD_HEADER + RECORD_HEADER + 64;
        let mut bytes = Vec::new();
        for i in 0..n {
            let rest = total - (u64::from(i) + 1) * RECORD_HEADER;
            bytes.extend_from_slice(b"TEST");
            bytes.extend_from_slice(&u32::try_from(rest).expect("small").to_le_bytes());
            bytes.extend_from_slice(&[0xEE; 4]);
        }
        bytes.extend_from_slice(b"TEST");
        bytes.extend_from_slice(&64u32.to_le_bytes());
        bytes.extend_from_slice(&checksum(&good));
        bytes.extend_from_slice(&good);
        fs::write(&path, &bytes).expect("write");
        let mut scan = RecordScan::open(&path, 0, *b"TEST").expect("scan");
        let got = scan
            .by_ref()
            .collect::<Result<Vec<_>>>()
            .expect("no I/O error");
        assert_ne!(got.len(), 0, "the good record after them is found");
        // Checking every candidate in full would read about n * total / 2 = 600 MB.
        assert!(
            scan.bytes_checked() <= 3 * total + 4 * u64::from(MAX_RECORD_LEN),
            "{} bytes checked for a file of {total}",
            scan.bytes_checked()
        );

        // A header claiming more than any record may hold is not read, even where the file is that long (sparse).
        let path = dir.path().join("blk00001.dat");
        let claimed = MAX_RECORD_LEN + 1;
        let mut head = b"TEST".to_vec();
        head.extend_from_slice(&claimed.to_le_bytes());
        head.extend_from_slice(&[0xEE; 4]);
        fs::write(&path, &head).expect("write");
        OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_len(u64::from(claimed) + 4096)
            .expect("grow");
        let mut scan = RecordScan::open(&path, 1, *b"TEST").expect("scan");
        let first = scan.next().expect("a step").expect("no I/O error");
        assert!(
            matches!(first, Scanned::Unreadable { offset: 0, .. }),
            "{first:?}"
        );
        assert!(
            scan.bytes_checked() < u64::from(MAX_RECORD_LEN),
            "{} bytes checked",
            scan.bytes_checked()
        );

        // No such record is written...
        let other = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(other.path(), "blk", *b"TEST", 1 << 30).expect("open");
        assert!(matches!(
            files.append(&vec![0u8; claimed as usize]),
            Err(StorageError::Refused(_))
        ));
        // ...and a position in the index claiming one is damage, refused before allocating.
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 30).expect("open");
        let err = files
            .read(FilePos {
                file: 1,
                offset: RECORD_HEADER,
                len: claimed,
            })
            .expect_err("refused");
        assert!(err.to_string().contains("longer than"), "{err}");
    }

    #[test]
    fn the_old_database_is_read_for_what_a_reindex_must_know() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("chain.redb");
        let db = ChainDb::open(&path).expect("open");
        db.put_index(&[(b"h1", b"r1"), (b"h2", b"r2")])
            .expect("index");
        drop(db);
        let old = read_old_chain_db(&path).expect("read");
        assert!(!old.unvalidated_snapshot);
        assert_eq!(old.damaged, 0);
        assert_eq!(old.index, vec![b"r1".to_vec(), b"r2".to_vec()]);
        // A damaged entry is counted and left out; a snapshot record is seen.
        raw_insert(&path, "block_index", b"h3", b"not sealed");
        testing::put_raw_meta(&path, "meta", META_SNAPSHOT, b"x").expect("meta");
        let before = fs::read(&path).expect("bytes");
        let old = read_old_chain_db(&path).expect("read");
        assert_eq!(
            fs::read(&path).expect("bytes"),
            before,
            "read-only: never written"
        );
        assert!(old.unvalidated_snapshot);
        assert_eq!((old.index.len(), old.damaged), (2, 1));
        // A file that is not a database is an error, not a panic.
        fs::write(&path, [0x5a; 4096]).expect("write");
        assert!(read_old_chain_db(&path).is_err());
    }

    /// Write `value` under `key` of table `table` straight through redb, bypassing the seal, as a
    /// damaged or old file would hold it.
    fn raw_insert(path: &Path, table: &str, key: &[u8], value: &[u8]) {
        let db = Database::create(path).expect("raw open");
        let txn = db.begin_write().expect("txn");
        {
            let def: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new(table);
            txn.open_table(def)
                .expect("table")
                .insert(key, value)
                .expect("insert");
        }
        txn.commit().expect("commit");
    }

    #[test]
    fn every_value_is_checked_on_read_and_a_mismatch_is_reported() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("chain.redb");
        let db = ChainDb::open(&path).expect("open");
        db.write_coins(
            &[
                (b"a".to_vec(), Some(b"coin a".to_vec())),
                (b"b".to_vec(), Some(b"coin b".to_vec())),
            ],
            b"tip",
        )
        .expect("write");
        db.put_index(&[(b"h1", b"r1")]).expect("index");
        // Stored sealed: value ‖ 4 checksum bytes.
        drop(db);
        let raw = {
            let rdb = Database::create(&path).expect("raw");
            let txn = rdb.begin_read().expect("txn");
            let t = txn.open_table(COINS).expect("coins");
            t.get(&b"a"[..])
                .expect("get")
                .map(|v| v.value().to_vec())
                .expect("present")
        };
        assert_eq!(raw.len(), b"coin a".len() + SEAL_LEN);
        assert_eq!(unseal(TAG_COIN, b"a", &raw), Some(&b"coin a"[..]));

        // One flipped bit in a value.
        let mut flipped = raw.clone();
        flipped[0] ^= 4;
        raw_insert(&path, "coins", b"a", &flipped);
        let (db, report) = ChainDb::open_with(&path, Arc::default()).expect("open");
        assert!(!report.repaired, "redb's own pages are intact");
        assert_eq!(report.migrated, 0);
        assert_eq!(
            report.checked_bytes,
            fs::metadata(&path).expect("meta").len()
        );
        assert_eq!(db.coin(b"b").expect("b"), Some(b"coin b".to_vec()));
        assert_eq!(db.damage().get(), None);
        let err = db.coin(b"a").expect_err("a flipped value");
        assert!(err.is_damage(), "{err}");
        assert!(err.to_string().contains("checksum"), "{err}");
        assert!(db.damage().get().is_some(), "reported");
        // A full read finds it too.
        assert!(db.all_coins().is_err());
        drop(db);

        // A good value read under another key (copied there by a flipped key) fails as well.
        raw_insert(&path, "coins", b"a", &raw);
        raw_insert(&path, "coins", b"c", &raw);
        let db = ChainDb::open(&path).expect("open");
        assert_eq!(db.coin(b"a").expect("a"), Some(b"coin a".to_vec()));
        assert!(db.coin(b"c").expect_err("wrong key").is_damage());
        assert!(db.all_coins().is_err());
        drop(db);
        raw_insert(&path, "coins", b"c", &seal(TAG_COIN, b"c", b"coin c"));

        // The block index and the metadata are sealed too.
        raw_insert(&path, "block_index", b"h2", b"r2 unsealed");
        let db = ChainDb::open(&path).expect("open");
        assert!(db.load_index().expect_err("index").is_damage());
        drop(db);
        raw_insert(&path, "block_index", b"h2", &seal(TAG_INDEX, b"h2", b"r2"));
        let db = ChainDb::open(&path).expect("open");
        assert_eq!(db.load_index().expect("index").len(), 2);
        assert_eq!(
            db.meta(META_BEST_BLOCK).expect("meta"),
            Some(b"tip".to_vec())
        );
        drop(db);
        let mut best = seal(TAG_META, META_BEST_BLOCK.as_bytes(), b"tip");
        best[1] ^= 0x10;
        let db_raw = Database::create(&path).expect("raw");
        let txn = db_raw.begin_write().expect("txn");
        txn.open_table(META)
            .expect("meta")
            .insert(META_BEST_BLOCK, best.as_slice())
            .expect("insert");
        txn.commit().expect("commit");
        drop(db_raw);
        let db = ChainDb::open(&path).expect("open");
        assert!(db.meta(META_BEST_BLOCK).expect_err("meta").is_damage());
    }

    #[test]
    fn a_version_1_database_is_migrated_and_a_newer_one_refused() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("chain.redb");
        {
            // A database as version 1 wrote it: plain values.
            let db = Database::create(&path).expect("raw");
            let txn = db.begin_write().expect("txn");
            {
                txn.open_table(INDEX)
                    .expect("index")
                    .insert(&b"h1"[..], &b"r1"[..])
                    .expect("insert");
                let mut coins = txn.open_table(COINS).expect("coins");
                coins.insert(&b"a"[..], &b"coin a"[..]).expect("insert");
                coins.insert(&b"b"[..], &b"coin b"[..]).expect("insert");
                txn.open_table(SNAPSHOT_COINS)
                    .expect("snapshot")
                    .insert(&b"s"[..], &b"coin s"[..])
                    .expect("insert");
                let mut meta = txn.open_table(META).expect("meta");
                meta.insert(META_VERSION, 1_u32.to_le_bytes().as_slice())
                    .expect("insert");
                meta.insert(META_BEST_BLOCK, &b"tip"[..]).expect("insert");
            }
            txn.commit().expect("commit");
        }
        let (db, report) = ChainDb::open_with(&path, Arc::default()).expect("migrate");
        assert_eq!(
            report.migrated, 5,
            "1 index record, 3 coins, 1 metadata value"
        );
        assert_eq!(
            db.load_index().expect("index"),
            vec![(b"h1".to_vec(), b"r1".to_vec())]
        );
        assert_eq!(
            db.all_coins().expect("coins"),
            vec![
                (b"a".to_vec(), b"coin a".to_vec()),
                (b"b".to_vec(), b"coin b".to_vec())
            ]
        );
        assert_eq!(
            db.all_coins_in(Coins::Snapshot).expect("coins"),
            vec![(b"s".to_vec(), b"coin s".to_vec())]
        );
        assert_eq!(
            db.meta(META_BEST_BLOCK).expect("meta"),
            Some(b"tip".to_vec())
        );
        assert_eq!(
            db.meta(META_VERSION).expect("meta"),
            Some(STORAGE_VERSION.to_le_bytes().to_vec())
        );
        assert!(db.put_meta(META_VERSION, b"x").is_err());
        drop(db);
        // Once only.
        let (db, report) = ChainDb::open_with(&path, Arc::default()).expect("reopen");
        assert_eq!(report.migrated, 0);
        assert_eq!(db.coin(b"a").expect("a"), Some(b"coin a".to_vec()));
        drop(db);

        // A format from a newer release is refused, and is not damage.
        let rdb = Database::create(&path).expect("raw");
        let txn = rdb.begin_write().expect("txn");
        txn.open_table(META)
            .expect("meta")
            .insert(META_VERSION, 3_u32.to_le_bytes().as_slice())
            .expect("insert");
        txn.commit().expect("commit");
        drop(rdb);
        let damage = Arc::new(Damage::default());
        match ChainDb::open_with(&path, Arc::clone(&damage)) {
            Err(e @ StorageError::Refused(_)) => {
                // The version has no checksum: a 3 may also be a flipped 2. Both are said.
                assert!(e.to_string().contains("newer release"), "{e}");
                assert!(e.to_string().contains("damaged"), "{e}");
                assert!(e.to_string().contains("reindex needed"), "{e}");
            }
            Err(e) => panic!("expected Refused, got {e:?}"),
            Ok(_) => panic!("expected Refused, got a database"),
        }
        assert_eq!(damage.get(), None);
    }

    #[test]
    fn a_format_value_no_release_writes_is_damage() {
        // covers: [CHAIN-7]
        // 2 with bit 1 flipped is 0; with a bit of another byte flipped it is huge; cut short it
        // is not 4 bytes. None of these is a newer release's format.
        for stored in [
            0_u32.to_le_bytes().to_vec(),
            0x0100_0002_u32.to_le_bytes().to_vec(),
            (PLAUSIBLE_FUTURE_VERSION + 1).to_le_bytes().to_vec(),
            vec![2, 0, 0],
        ] {
            let dir = tempfile::tempdir().expect("tmp");
            let path = dir.path().join("chain.redb");
            drop(ChainDb::open(&path).expect("create"));
            let rdb = Database::create(&path).expect("raw");
            let txn = rdb.begin_write().expect("txn");
            txn.open_table(META)
                .expect("meta")
                .insert(META_VERSION, stored.as_slice())
                .expect("insert");
            txn.commit().expect("commit");
            drop(rdb);
            let damage = Arc::new(Damage::default());
            match ChainDb::open_with(&path, Arc::clone(&damage)) {
                Err(e) => {
                    assert!(e.is_damage(), "{stored:02x?}: {e}");
                    assert!(!e.to_string().contains("newer release"), "{e}");
                }
                Ok(_) => panic!("{stored:02x?}: opened"),
            }
            assert!(damage.get().is_some(), "{stored:02x?}: reported");
        }
    }

    #[test]
    fn a_coin_whose_key_moved_is_absent_to_a_lookup_and_found_by_the_check() {
        // covers: [CHAIN-7]
        // A flipped key byte moves a coin: a lookup of its real key finds nothing (no checksum
        // is read), so absence alone cannot be trusted. The full check finds it.
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("chain.redb");
        let db = ChainDb::open(&path).expect("open");
        db.write_coins(
            &[
                (b"coin-a".to_vec(), Some(b"value a".to_vec())),
                (b"coin-b".to_vec(), Some(b"value b".to_vec())),
            ],
            b"tip",
        )
        .expect("write");
        // Intact: present and absent keys both agree with a full read.
        db.verify_coin_lookup(Coins::Validated, b"coin-a")
            .expect("present");
        db.verify_coin_lookup(Coins::Validated, b"coin-z")
            .expect("absent");
        db.verify_coin_lookup(Coins::Snapshot, b"coin-a")
            .expect("another set");
        assert_eq!(db.damage().get(), None);
        drop(db);

        testing::move_raw(&path, "coins", b"coin-a", b"coin-c").expect("move");
        let db = ChainDb::open(&path).expect("redb's pages are intact");
        assert_eq!(db.coin(b"coin-a").expect("lookup"), None, "the gap");
        assert_eq!(db.damage().get(), None);
        let err = db
            .verify_coin_lookup(Coins::Validated, b"coin-a")
            .expect_err("found");
        assert!(err.is_damage(), "{err}");
        assert!(err.to_string().contains("checksum"), "{err}");
        assert!(db.damage().get().is_some(), "reported");
    }

    #[test]
    fn nothing_is_written_once_damage_was_found() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("chain.redb");
        let damage = Arc::new(Damage::default());
        let (db, _) = ChainDb::open_with(&path, Arc::clone(&damage)).expect("open");
        let files = FlatFiles::open(&dir.path().join("blocks"), "blk", *b"TEST", 100)
            .expect("files")
            .with_damage(Arc::clone(&damage));
        db.write_coins(&[(b"a".to_vec(), Some(b"1".to_vec()))], b"t1")
            .expect("write");
        let first = files.append(&[1; 60]).expect("append");
        files.append(&[2; 60]).expect("append to file 1");

        // Another thread's read found damage: from then on every write is refused, reads go on.
        damage.report("a value's checksum does not match (test)");
        let refused = |r: Result<()>| match r {
            Err(e @ StorageError::Refused(_)) => {
                assert!(e.to_string().contains("damaged"), "{e}");
                assert!(!e.is_damage(), "a refusal is not new damage");
            }
            other => panic!("expected Refused, got {other:?}"),
        };
        refused(db.write_coins(&[(b"b".to_vec(), Some(b"2".to_vec()))], b"t2"));
        refused(db.put_index(&[(b"h", b"r")]));
        refused(db.put_meta(META_SNAPSHOT_VALIDATED, b"x"));
        refused(db.stage_snapshot_coins(&[(b"s".to_vec(), b"3".to_vec())]));
        refused(db.clear_snapshot_coins());
        refused(files.append(&[3; 10]).map(|_| ()));
        refused(files.remove(0));
        assert_eq!(db.coin(b"a").expect("read"), Some(b"1".to_vec()));
        assert_eq!(db.coin(b"b").expect("read"), None);
        assert_eq!(
            db.meta(META_BEST_BLOCK).expect("meta"),
            Some(b"t1".to_vec())
        );
        assert_eq!(files.read(first).expect("read"), vec![1; 60]);
        assert!(dir.path().join("blocks/blk00000.dat").exists());
    }

    #[test]
    fn a_new_block_file_is_made_durable_with_its_directory() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 100).expect("open");
        let syncs = || files.dir_syncs.load(std::sync::atomic::Ordering::SeqCst);
        files
            .append(&[1; 40])
            .expect("first record: creates file 0");
        assert_eq!(syncs(), 1);
        files.append(&[2; 10]).expect("same file");
        assert_eq!(syncs(), 1, "no new file, no directory sync");
        files.append(&[3; 40]).expect("rolls over to file 1");
        assert_eq!(syncs(), 2);
    }

    #[test]
    fn an_unreadable_file_is_an_io_error_naming_it_not_damage() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let damage = Arc::new(Damage::default());
        let files = FlatFiles::open(dir.path(), "blk", *b"TEST", 1 << 20)
            .expect("open")
            .with_damage(Arc::clone(&damage));
        let pos = files.append(b"record").expect("append");
        fs::remove_file(dir.path().join("blk00000.dat")).expect("remove");
        let err = files.read(pos).expect_err("gone");
        assert!(matches!(err, StorageError::Io(_)), "{err:?}");
        assert!(err.to_string().contains("blk00000.dat"), "{err}");
        assert!(!err.is_damage());
        assert_eq!(damage.get(), None);
    }

    #[test]
    fn flipped_bytes_in_the_database_file_are_found_when_it_opens() {
        // covers: [CHAIN-7]
        // redb's page checksums, verified by `ChainDb::open`, find damage in pages no read
        // touches; the value checksums would find it only when the value is read.
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("chain.redb");
        let marker = [0x5A_u8; 64];
        {
            let db = ChainDb::open(&path).expect("open");
            db.write_coins(&[(b"k".to_vec(), Some(marker.to_vec()))], b"t1")
                .expect("write");
            db.write_coins(&[(b"other".to_vec(), Some(b"x".to_vec()))], b"t2")
                .expect("write");
        }
        let mut bytes = fs::read(&path).expect("read");
        let mut flipped = 0;
        let mut at = 0;
        while let Some(i) = bytes
            .get(at..)
            .and_then(|rest| rest.windows(marker.len()).position(|w| w == marker))
        {
            bytes[at + i + 10] ^= 0x01;
            flipped += 1;
            at += i + marker.len();
        }
        assert!(flipped > 0, "the value is in the file");
        fs::write(&path, &bytes).expect("write");
        let damage = Arc::new(Damage::default());
        match ChainDb::open_with(&path, Arc::clone(&damage)) {
            // Every copy damaged: refused, and reported.
            Err(e) => {
                assert!(e.is_damage(), "{e}");
                assert!(damage.get().is_some());
            }
            // Or redb fell back to an intact earlier commit: then what it serves is intact.
            Ok((db, report)) => {
                assert!(report.repaired, "the damage went unnoticed");
                for (k, v) in db.all_coins().expect("intact") {
                    if k == b"k" {
                        assert_eq!(v, marker.to_vec());
                    }
                }
            }
        }
    }

    /// The cost of [CHAIN-7] at start and per value, for `docs/BENCHMARKS.md`:
    /// `cargo test -p ltr-storage --release -- --ignored --nocapture integrity_costs`.
    #[test]
    #[ignore = "timing, not a check"]
    fn integrity_costs() {
        use std::time::Instant;
        let value = vec![0xAB_u8; 100];
        let t = Instant::now();
        let mut sum = 0_u64;
        for i in 0..1_000_000_u64 {
            let key = i.to_le_bytes();
            let sealed = seal(TAG_COIN, &key, &value);
            sum += unseal(TAG_COIN, &key, &sealed).map_or(0, |v| v.len() as u64);
        }
        println!(
            "seal + unseal of a 100-byte value: {} ns ({sum})",
            t.elapsed().as_nanos() / 1_000_000
        );
        for n in [100_000_u64, 1_000_000] {
            let dir = tempfile::tempdir().expect("tmp");
            let path = dir.path().join("chain.redb");
            let db = ChainDb::open(&path).expect("open");
            for batch in 0..n / 50_000 {
                let changes: Vec<CoinChange> = (0..50_000_u64)
                    .map(|i| {
                        let mut key = [7_u8; 36];
                        key[..8].copy_from_slice(&(batch * 50_000 + i).to_be_bytes());
                        (key.to_vec(), Some(value.clone()))
                    })
                    .collect();
                db.write_coins(&changes, b"tip").expect("write");
            }
            drop(db);
            let size = fs::metadata(&path).expect("meta").len();
            let t = Instant::now();
            let db = ChainDb::open(&path).expect("open");
            let open = t.elapsed();
            let t = Instant::now();
            let mut count = 0_u64;
            db.for_each_coin(|_, _| {
                count += 1;
                Ok(())
            })
            .expect("scan");
            println!(
                "{n} coins, chain.redb {} MiB: open with the page-checksum check {:?}, full \
                 scan with value checksums {:?} ({count} coins)",
                size >> 20,
                open,
                t.elapsed()
            );
        }
    }

    #[test]
    fn file_pos_round_trip() {
        let p = FilePos {
            file: 7,
            offset: 1 << 40,
            len: 123_456,
        };
        assert_eq!(FilePos::from_bytes(&p.to_bytes()), p);
    }

    #[test]
    fn a_snapshot_set_is_staged_then_promoted_or_rejected_in_one_step() {
        // covers: [CHAIN-6]
        let dir = tempfile::tempdir().expect("tmp");
        let db = ChainDb::open(&dir.path().join("chain.redb")).expect("open");
        db.write_coins(&[(b"v".to_vec(), Some(b"1".to_vec()))], b"g")
            .expect("write");
        // Staged coins are in their own set; the validated one is untouched.
        db.stage_snapshot_coins(&[(b"s".to_vec(), b"2".to_vec())])
            .expect("stage");
        assert_eq!(db.coin_count_in(Coins::Snapshot).expect("count"), 1);
        assert_eq!(db.coin(b"s").expect("read"), None);
        db.clear_snapshot_coins().expect("clear");
        assert_eq!(db.coin_count_in(Coins::Snapshot).expect("count"), 0);
        db.stage_snapshot_coins(&[(b"s".to_vec(), b"2".to_vec())])
            .expect("stage");
        db.activate_snapshot(b"record", b"base").expect("activate");
        assert_eq!(
            db.meta(META_SNAPSHOT).expect("meta"),
            Some(b"record".to_vec())
        );
        db.write_coins_in(
            Coins::Snapshot,
            &[(b"t".to_vec(), Some(b"3".to_vec()))],
            b"tip",
        )
        .expect("write");
        assert_eq!(
            db.meta(META_SNAPSHOT_BEST_BLOCK).expect("meta"),
            Some(b"tip".to_vec())
        );
        assert_eq!(db.meta(META_BEST_BLOCK).expect("meta"), Some(b"g".to_vec()));

        // Promoted: the snapshot set is the validated set, with its best block.
        db.promote_snapshot(b"base").expect("promote");
        assert_eq!(
            db.all_coins().expect("all"),
            vec![
                (b"s".to_vec(), b"2".to_vec()),
                (b"t".to_vec(), b"3".to_vec())
            ]
        );
        assert_eq!(
            db.meta(META_BEST_BLOCK).expect("meta"),
            Some(b"tip".to_vec())
        );
        assert_eq!(db.meta(META_SNAPSHOT).expect("meta"), None);
        assert_eq!(db.meta(META_SNAPSHOT_BEST_BLOCK).expect("meta"), None);
        assert_eq!(
            db.meta(META_SNAPSHOT_VALIDATED).expect("meta"),
            Some(b"base".to_vec())
        );
        assert_eq!(db.coin_count_in(Coins::Snapshot).expect("count"), 0);

        // Rejected: the snapshot set goes, the validated set stays.
        db.stage_snapshot_coins(&[(b"x".to_vec(), b"9".to_vec())])
            .expect("stage");
        db.activate_snapshot(b"record2", b"base2")
            .expect("activate");
        db.reject_snapshot(b"base2", &[(b"h9", b"r9")])
            .expect("reject");
        assert!(
            db.load_index()
                .expect("index")
                .iter()
                .any(|(_, v)| v.as_slice() == b"r9"),
            "the index records are written with the rejection"
        );
        assert_eq!(db.coin_count_in(Coins::Snapshot).expect("count"), 0);
        assert_eq!(db.coin_count().expect("count"), 2);
        assert_eq!(db.meta(META_SNAPSHOT).expect("meta"), None);
        assert_eq!(
            db.meta(META_SNAPSHOT_REJECTED).expect("meta"),
            Some(b"base2".to_vec())
        );
        // All of it survives a reopen.
        drop(db);
        let db = ChainDb::open(&dir.path().join("chain.redb")).expect("reopen");
        assert_eq!(db.coin_count().expect("count"), 2);
        assert_eq!(db.coin_count_in(Coins::Snapshot).expect("count"), 0);
    }

    #[test]
    fn db_atomic_coins_and_marker() {
        let dir = tempfile::tempdir().expect("tmp");
        let db = ChainDb::open(&dir.path().join("chain.redb")).expect("open");
        db.write_coins(
            &[
                (b"a".to_vec(), Some(b"1".to_vec())),
                (b"b".to_vec(), Some(b"2".to_vec())),
            ],
            b"tip1",
        )
        .expect("write");
        db.write_coins(&[(b"a".to_vec(), None)], b"tip2")
            .expect("write");
        assert_eq!(db.coin(b"a").expect("read"), None);
        assert_eq!(db.coin(b"b").expect("read"), Some(b"2".to_vec()));
        assert_eq!(
            db.meta(META_BEST_BLOCK).expect("meta"),
            Some(b"tip2".to_vec())
        );
        assert_eq!(db.coin_count().expect("count"), 1);
        db.put_index(&[(b"h1", b"r1")]).expect("index");
        drop(db);
        let db = ChainDb::open(&dir.path().join("chain.redb")).expect("reopen");
        assert_eq!(
            db.load_index().expect("index"),
            vec![(b"h1".to_vec(), b"r1".to_vec())]
        );
    }

    /// A database file in memory whose `fail_at`-th access from now fails once, as a full disk or
    /// a failing one does; the accesses after it work again.
    #[derive(Clone, Debug, Default)]
    struct FailingFile {
        bytes: Arc<Mutex<Vec<u8>>>,
        fail_at: Arc<Mutex<Option<u32>>>,
    }

    impl FailingFile {
        fn access(&self) -> std::result::Result<(), redb::BackendError> {
            let mut at = self.fail_at.lock().expect("lock");
            *at = match *at {
                Some(0 | 1) => {
                    *at = None;
                    return Err(std::io::Error::from_raw_os_error(28).into());
                }
                Some(n) => Some(n - 1),
                None => None,
            };
            Ok(())
        }
    }

    impl redb::StorageBackend for FailingFile {
        fn len(&self) -> std::result::Result<u64, redb::BackendError> {
            self.access()?;
            Ok(self.bytes.lock().expect("lock").len() as u64)
        }

        fn read(&self, at: u64, out: &mut [u8]) -> std::result::Result<(), redb::BackendError> {
            self.access()?;
            let at = usize::try_from(at).expect("offset");
            out.copy_from_slice(&self.bytes.lock().expect("lock")[at..at + out.len()]);
            Ok(())
        }

        fn set_len(&self, len: u64) -> std::result::Result<(), redb::BackendError> {
            self.access()?;
            let len = usize::try_from(len).expect("length");
            self.bytes.lock().expect("lock").resize(len, 0);
            Ok(())
        }

        fn sync_data(&self) -> std::result::Result<(), redb::BackendError> {
            self.access()
        }

        fn write(&self, at: u64, data: &[u8]) -> std::result::Result<(), redb::BackendError> {
            self.access()?;
            let at = usize::try_from(at).expect("offset");
            self.bytes.lock().expect("lock")[at..at + data.len()].copy_from_slice(data);
            Ok(())
        }
    }

    #[test]
    fn after_a_failed_write_the_database_takes_no_other_until_it_is_opened_again() {
        // covers: [CHAIN-7]
        // What one transaction guarantees: whichever file access of
        // a transaction fails, the transactions after it are refused, and the file holds the
        // state before the failed one or after it, never a part of it.
        let open = |file: &FailingFile| ChainDb {
            db: Contained::new(
                Database::builder()
                    .create_with_backend(file.clone())
                    .expect("open"),
                Store::Chain,
                "closing",
            ),
            damage: Arc::default(),
        };
        let before = (vec![(b"a".to_vec(), b"1".to_vec())], b"tip1".to_vec());
        let after = (vec![(b"b".to_vec(), b"2".to_vec())], b"tip2".to_vec());
        let mut seen = [false; 2];
        let mut failures = 0;
        for n in 1.. {
            let file = FailingFile::default();
            let db = open(&file);
            db.write_coins(&[(b"a".to_vec(), Some(b"1".to_vec()))], b"tip1")
                .expect("write");
            *file.fail_at.lock().expect("lock") = Some(n);
            let changes = [(b"a".to_vec(), None), (b"b".to_vec(), Some(b"2".to_vec()))];
            let result = db.write_coins(&changes, b"tip2");
            if file.fail_at.lock().expect("lock").take().is_some() {
                result.expect("no access failed");
                break;
            }
            failures += 1;
            assert!(result.is_err(), "access {n}");
            assert!(db.write_coins(&[], b"tip2").is_err(), "access {n}: coins");
            assert!(db.put_index(&[(b"h", b"r")]).is_err(), "access {n}: index");
            drop(db);
            let db = open(&file);
            let found = (
                db.all_coins().expect("coins"),
                db.meta(META_BEST_BLOCK).expect("meta").expect("marker"),
            );
            assert!(found == before || found == after, "access {n}: {found:?}");
            seen[usize::from(found == after)] = true;
        }
        assert!(failures > 0);
        assert!(seen[0], "a failure before the commit leaves the old state");
    }
}
