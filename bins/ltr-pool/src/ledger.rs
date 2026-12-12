//! The PPLNS ledger (docs/POOL.md §8): accepted shares, and for each block the pool found and
//! the node accepted, what every miner is owed.
//!
//! **PPLNS** ("pay per last N shares"): when a block is found, its coinbase value, minus the
//! pool fee, is split over the most recent shares whose work adds up to the window
//! `N = window_factor × work(block target)`, in proportion to each share's work. The oldest
//! share in the window counts only in part, so the window is exactly `N` (or every share, when
//! the ledger holds less). Amounts are floored; the remainder goes to the block's finder.
//!
//! Shares are recorded per address per [`PERIOD_SECS`] period: one record holds the work of
//! every share an address had accepted in the period, so the number of records follows the
//! addresses that mine, not the number of shares. The window's oldest record is the one cut.
//!
//! The file is JSON lines, one `{"share": …}` or `{"block": …}` per line, appended as they
//! happen (one `write` per record) and compacted when opened and whenever the appended lines
//! outgrow the retained records (shares beyond [`RETAIN_WINDOWS`] windows dropped). Paying the
//! amounts out is a separate, manual step (docs/POOL.md §8.3).
//!
//! The pool keeps its ledger on a thread of its own ([`LedgerService`]): no file write, `fsync`
//! or compaction runs on the tasks that serve miners.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Shares are kept for this many PPLNS windows of the template at hand, not one: the target can
/// harden before the next block (ASERT retargets every block), and the block's window, which is
/// cut exactly, must still find every share it counts. 4 covers a difficulty rise of 4× between
/// a share and the block.
pub const RETAIN_WINDOWS: u128 = 4;
/// The file is compacted once at least this many lines were appended since the last compaction
/// and they outnumber the retained records, so it stays within about twice the retained size.
pub const COMPACT_MIN_LINES: u64 = 65_536;
/// Shares are recorded per address per period of this many seconds.
pub const PERIOD_SECS: u64 = 10;
/// Records kept in memory at most. Only a flood of addresses reaches it (one record per address
/// per period): the older records are then merged per address, and if that is not enough the
/// addresses with the least work are dropped, never the oldest records as such.
pub const MAX_RECORDS: usize = 1 << 18;

use ltr_consensus::pow::U256;
use serde_json::{Value, json};

/// One accepted share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareEntry {
    /// Payout address.
    pub address: String,
    /// Its weight: expected hashes at its share target.
    pub work: u128,
}

/// What one address is owed for one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payout {
    /// Address.
    pub address: String,
    /// Base units.
    pub units: u64,
}

/// A block the pool found and the node accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntry {
    /// Height.
    pub height: u32,
    /// Hash (hex).
    pub hash: String,
    /// The coinbase value (base units).
    pub reward: u64,
    /// The address whose share was the block.
    pub finder: String,
    /// Unix time it was found.
    pub time: u64,
    /// The split, sorted by address; sums to `reward`.
    pub payouts: Vec<Payout>,
}

/// Split `reward` over `shares` (oldest first) by PPLNS: see the module documentation.
/// `fee_bps` (basis points, at most 10,000) of the reward goes to `fee_address`.
pub fn pplns(
    shares: &VecDeque<ShareEntry>,
    window: u128,
    reward: u64,
    fee_bps: u32,
    fee_address: &str,
    finder: &str,
) -> Vec<Payout> {
    let fee = U256::from(reward) * U256::from(fee_bps.min(10_000)) / U256::from(10_000u32);
    let fee = u64::try_from(fee).unwrap_or(reward).min(reward);
    let rest = reward - fee;

    // Newest first until the window is full.
    let mut weights: BTreeMap<&str, u128> = BTreeMap::new();
    let mut counted: u128 = 0;
    for s in shares.iter().rev() {
        if counted >= window {
            break;
        }
        let part = s.work.min(window - counted);
        counted += part;
        let w = weights.entry(s.address.as_str()).or_insert(0);
        *w = w.saturating_add(part);
    }

    let mut owed: BTreeMap<&str, u64> = BTreeMap::new();
    let mut paid: u64 = 0;
    if counted > 0 {
        for (addr, w) in &weights {
            let units = U256::from(rest) * U256::from(*w) / U256::from(counted);
            let units = u64::try_from(units).unwrap_or(0);
            paid = paid.saturating_add(units);
            *owed.entry(addr).or_insert(0) += units;
        }
    }
    let dust = rest.saturating_sub(paid);
    if dust > 0 {
        *owed.entry(finder).or_insert(0) += dust;
    }
    if fee > 0 {
        *owed.entry(fee_address).or_insert(0) += fee;
    }
    owed.into_iter()
        .filter(|(_, u)| *u > 0)
        .map(|(a, u)| Payout {
            address: a.to_owned(),
            units: u,
        })
        .collect()
}

/// Per-address totals over `blocks`, sorted by address.
pub fn balances<'a>(blocks: impl IntoIterator<Item = &'a BlockEntry>) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for p in blocks.into_iter().flat_map(|b| &b.payouts) {
        let e: &mut u64 = out.entry(p.address.clone()).or_insert(0);
        *e = e.saturating_add(p.units);
    }
    out
}

/// Where a recorded block stands against the node's active chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockStatus {
    /// In the active chain and its coinbase can be spent in the next block.
    Mature,
    /// In the active chain; its coinbase is not spendable yet ([BLK-10]).
    Immature,
    /// No longer in the active chain (replaced by a reorganisation): the pool was never paid.
    Orphaned,
}

/// The status of `block` given the node's `tip` height, the coinbase `maturity` and the hash
/// of the active chain at the block's height (`None` when the chain is shorter).
pub fn block_status(
    block: &BlockEntry,
    active_hash: Option<&str>,
    tip: u32,
    maturity: u32,
) -> BlockStatus {
    if active_hash.is_none_or(|h| !h.eq_ignore_ascii_case(&block.hash)) {
        return BlockStatus::Orphaned;
    }
    // The consensus rule: spendable at height `s` when `s - height >= maturity`; `s` is the
    // next block.
    if tip.saturating_add(1).saturating_sub(block.height) >= maturity {
        BlockStatus::Mature
    } else {
        BlockStatus::Immature
    }
}

/// Why the ledger file could not be used.
#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    /// Reading or writing failed.
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    /// A line is not a ledger record.
    #[error("{0} line {1}: not a ledger record")]
    Corrupt(PathBuf, usize),
}

/// The ledger: retained shares, recorded blocks, and the file behind them (if any).
#[derive(Debug)]
pub struct Ledger {
    path: Option<PathBuf>,
    file: Option<File>,
    shares: VecDeque<ShareEntry>,
    total: u128,
    blocks: Vec<BlockEntry>,
    /// Lines appended since the file was last written whole.
    appended: u64,
    /// See [`COMPACT_MIN_LINES`].
    compact_min_lines: u64,
    /// An append failed: the file may end in a partial line, so the next record rewrites the
    /// whole file instead of appending after it.
    dirty: bool,
    /// The current period's work per address, not yet a record.
    open: BTreeMap<String, u128>,
    /// The current period (Unix seconds / `period_secs`).
    open_period: u64,
    /// Work the retained records must cover (the last share's windows, see [`RETAIN_WINDOWS`]).
    keep: u128,
    /// See [`PERIOD_SECS`].
    period_secs: u64,
    /// See [`MAX_RECORDS`].
    max_records: usize,
}

/// One record as its line, newline included, so it is written with one `write_all`.
fn line_of(v: &Value) -> String {
    let mut line = v.to_string();
    line.push('\n');
    line
}

fn share_json(s: &ShareEntry) -> Value {
    json!({ "share": { "address": s.address, "work": s.work.to_string() } })
}

fn block_json(b: &BlockEntry) -> Value {
    json!({ "block": {
        "height": b.height, "hash": b.hash, "reward": b.reward, "finder": b.finder,
        "time": b.time,
        "payouts": b.payouts.iter().map(|p| json!({"address": p.address, "units": p.units}))
            .collect::<Vec<_>>(),
    }})
}

fn parse_line(v: &Value) -> Option<Result<ShareEntry, BlockEntry>> {
    if let Some(s) = v.get("share") {
        return Some(Ok(ShareEntry {
            address: s.get("address")?.as_str()?.to_owned(),
            work: s.get("work")?.as_str()?.parse().ok()?,
        }));
    }
    let b = v.get("block")?;
    let mut payouts = Vec::new();
    for p in b.get("payouts")?.as_array()? {
        payouts.push(Payout {
            address: p.get("address")?.as_str()?.to_owned(),
            units: p.get("units")?.as_u64()?,
        });
    }
    Some(Err(BlockEntry {
        height: u32::try_from(b.get("height")?.as_u64()?).ok()?,
        hash: b.get("hash")?.as_str()?.to_owned(),
        reward: b.get("reward")?.as_u64()?,
        finder: b.get("finder")?.as_str()?.to_owned(),
        time: b.get("time")?.as_u64()?,
        payouts,
    }))
}

/// Write `blocks` and `shares` to `tmp`, `fsync` it, rename it to `path` and `fsync` the
/// directory, so a crash leaves either the old file or the new one.
fn write_whole(
    path: &Path,
    tmp: &Path,
    blocks: &[BlockEntry],
    shares: &VecDeque<ShareEntry>,
) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::new(File::create(tmp)?);
    for b in blocks {
        f.write_all(line_of(&block_json(b)).as_bytes())?;
    }
    for s in shares {
        f.write_all(line_of(&share_json(s)).as_bytes())?;
    }
    f.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    std::fs::rename(tmp, path)?;
    // Windows cannot open a directory as a file (nor needs to: NTFS journals the rename).
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

impl Ledger {
    /// A ledger kept in memory only.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            file: None,
            shares: VecDeque::new(),
            total: 0,
            blocks: Vec::new(),
            appended: 0,
            compact_min_lines: COMPACT_MIN_LINES,
            dirty: false,
            open: BTreeMap::new(),
            open_period: 0,
            keep: u128::MAX,
            period_secs: PERIOD_SECS,
            max_records: MAX_RECORDS,
        }
    }

    /// Read `path` (if it exists) without changing it, keeping the shares whose work the last
    /// `keep` needs (trimmed while reading, so memory follows `keep`, not the file's size).
    ///
    /// A last line without its newline is what a crash in the middle of an append leaves: it is
    /// dropped with a warning (or kept, if it is a whole record). Any other line that is not a
    /// record is an error.
    fn load(path: &Path, keep: u128) -> Result<Self, LedgerError> {
        let io = |e| LedgerError::Io(path.to_owned(), e);
        let mut l = Self::in_memory();
        let f = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(l),
            Err(e) => return Err(io(e)),
        };
        let mut rd = BufReader::new(f);
        let mut line = Vec::new();
        let mut n = 0usize;
        loop {
            line.clear();
            if rd.read_until(b'\n', &mut line).map_err(io)? == 0 {
                break;
            }
            n += 1;
            let complete = line.last() == Some(&b'\n');
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let record = serde_json::from_slice::<Value>(&line)
                .ok()
                .and_then(|v| parse_line(&v));
            match record {
                Some(Ok(s)) => {
                    l.total = l.total.saturating_add(s.work);
                    l.shares.push_back(s);
                    l.trim(keep);
                }
                Some(Err(b)) => l.blocks.push(b),
                None if !complete => {
                    tracing::warn!(
                        path = %path.display(),
                        line = n,
                        "ledger ends in a partial record (an interrupted write); dropped"
                    );
                }
                None => return Err(LedgerError::Corrupt(path.to_owned(), n)),
            }
        }
        Ok(l)
    }

    /// Read the recorded blocks of `path` (if it exists) without changing it. Share lines are
    /// checked and skipped (none is kept).
    pub fn read(path: &Path) -> Result<Self, LedgerError> {
        Self::load(path, 0)
    }

    /// Open `path` for the pool: read it, keep the shares [`RETAIN_WINDOWS`] windows of
    /// `window` can need, rewrite it compacted (through a temporary file and a rename) and keep
    /// it open for appending.
    pub fn open(path: &Path, window: u128) -> Result<Self, LedgerError> {
        let mut l = Self::load(path, window.saturating_mul(RETAIN_WINDOWS))?;
        l.keep = window.saturating_mul(RETAIN_WINDOWS);
        l.path = Some(path.to_owned());
        l.compact()?;
        Ok(l)
    }

    /// Rewrite the file from memory (blocks, then retained shares) through a temporary file,
    /// `fsync` and a rename (the directory synced too), and reopen it for appending.
    fn compact(&mut self) -> Result<(), LedgerError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let io = |e| LedgerError::Io(path.clone(), e);
        self.file = None;
        let tmp = path.with_extension("tmp");
        let written = write_whole(&path, &tmp, &self.blocks, &self.shares);
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            self.dirty = true;
            // Appending after a failed rewrite is still right: the old file is whole.
            self.file = OpenOptions::new().append(true).open(&path).ok();
            return Err(io(e));
        }
        self.file = Some(OpenOptions::new().append(true).open(&path).map_err(io)?);
        self.appended = 0;
        self.dirty = false;
        Ok(())
    }

    /// Append one record (already applied in memory). After a failed append the whole file is
    /// rewritten instead, so a partial line is never followed by more records.
    fn append(&mut self, v: &Value, sync: bool) -> Result<(), LedgerError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let records = u64::try_from(self.shares.len() + self.blocks.len()).unwrap_or(u64::MAX);
        if self.dirty || self.file.is_none() || self.appended >= self.compact_min_lines.max(records)
        {
            return self.compact();
        }
        let io = |e| LedgerError::Io(path.clone(), e);
        let line = line_of(v);
        let Some(f) = self.file.as_mut() else {
            return self.compact();
        };
        let wrote = f
            .write_all(line.as_bytes())
            .and_then(|()| if sync { f.sync_data() } else { Ok(()) });
        if let Err(e) = wrote {
            self.dirty = true;
            return Err(io(e));
        }
        self.appended += 1;
        Ok(())
    }

    /// Forget the oldest records the windows no longer need (`keep`, by work alone), then, over
    /// [`MAX_RECORDS`], make room without pushing anyone out of the window by age
    /// ([`Self::make_room`]).
    fn trim(&mut self, keep: u128) {
        while let Some(front) = self.shares.front() {
            if self.total.saturating_sub(front.work) < keep {
                break;
            }
            self.total = self.total.saturating_sub(front.work);
            self.shares.pop_front();
        }
        if self.shares.len() > self.max_records {
            self.make_room();
        }
    }

    /// Over the record cap (review finding: a flood of addresses with a share each used to push
    /// the oldest records, those of miners who had mined longest, out of the window). First the
    /// older half is merged into one record per address, at the place of that address's newest
    /// record there: no address loses work. If that is not enough, the addresses with the least
    /// work among the records are dropped whole, until the ledger is an eighth under the cap.
    fn make_room(&mut self) {
        let below = self.max_records.saturating_sub(self.max_records / 8).max(1);
        let half = self.shares.len() / 2;
        // Per address of the older half: its work and the position of its newest record there.
        let mut old: BTreeMap<String, (usize, u128)> = BTreeMap::new();
        for (i, s) in self.shares.drain(..half).enumerate() {
            let e = old.entry(s.address).or_insert((0, 0));
            e.0 = i;
            e.1 = e.1.saturating_add(s.work);
        }
        let mut merged: Vec<(usize, String, u128)> =
            old.into_iter().map(|(a, (i, w))| (i, a, w)).collect();
        merged.sort_unstable();
        for (_, address, work) in merged.into_iter().rev() {
            self.shares.push_front(ShareEntry { address, work });
        }
        if self.shares.len() <= below {
            return;
        }
        // Each address's work and the position of its newest record: the least work goes first,
        // and of equal work the one whose newest record is oldest.
        let mut per: BTreeMap<&str, (u128, usize, usize)> = BTreeMap::new();
        for (i, s) in self.shares.iter().enumerate() {
            let e = per.entry(s.address.as_str()).or_insert((0, 0, 0));
            e.0 = e.0.saturating_add(s.work);
            e.1 = i;
            e.2 += 1;
        }
        let mut order: Vec<(u128, usize, usize, String)> = per
            .into_iter()
            .map(|(a, (w, newest, n))| (w, newest, n, a.to_owned()))
            .collect();
        order.sort_unstable();
        let mut left = self.shares.len();
        let mut dropped = std::collections::HashSet::new();
        for (_, _, n, address) in order {
            if left <= below {
                break;
            }
            left = left.saturating_sub(n);
            dropped.insert(address);
        }
        self.shares.retain(|s| !dropped.contains(&s.address));
        self.total = self
            .shares
            .iter()
            .fold(0u128, |t, s| t.saturating_add(s.work));
        tracing::warn!(
            addresses = dropped.len(),
            "ledger: more records than it keeps; the addresses with the least work were dropped"
        );
    }

    /// Record a share accepted at `now` (Unix seconds): its work is added to its address's
    /// record for the current period, which becomes a record of the ledger (and a line of the
    /// file) when the period ends ([`Self::tick`]), at the next block or on [`Self::flush`].
    /// Records no longer needed for [`RETAIN_WINDOWS`] windows of `window` are forgotten.
    ///
    /// The error is the file's: the share is counted in memory either way.
    pub fn add_share(
        &mut self,
        share: ShareEntry,
        window: u128,
        now: u64,
    ) -> Result<(), LedgerError> {
        self.keep = window.saturating_mul(RETAIN_WINDOWS);
        let closed = self.tick(now);
        if self.open.is_empty() {
            self.open_period = now / self.period_secs.max(1);
        }
        let w = self.open.entry(share.address).or_insert(0);
        *w = w.saturating_add(share.work);
        closed
    }

    /// End the current period if `now` is past it.
    pub fn tick(&mut self, now: u64) -> Result<(), LedgerError> {
        if !self.open.is_empty() && now / self.period_secs.max(1) != self.open_period {
            return self.flush();
        }
        Ok(())
    }

    /// Make the current period's work records of the ledger now, one per address, and append
    /// them to the file. Each record is in memory before its line is written, so a compaction on
    /// the way writes it once.
    pub fn flush(&mut self) -> Result<(), LedgerError> {
        let mut result = Ok(());
        for (address, work) in std::mem::take(&mut self.open) {
            let share = ShareEntry { address, work };
            let line = share_json(&share);
            self.total = self.total.saturating_add(share.work);
            self.shares.push_back(share);
            self.trim(self.keep);
            if let Err(e) = self.append(&line, false) {
                result = Err(e);
            }
        }
        result
    }

    /// Split a found block's `reward` (see [`pplns`]) over the shares recorded so far (the
    /// current period included) and return the entry, without recording it: the pool records
    /// it ([`Self::record_block`]) once the node has taken the block, and the split stays the
    /// one of the moment the block was found. The error is the file's (the split is made either
    /// way).
    #[allow(clippy::too_many_arguments, reason = "each is a field of the record")]
    pub fn split_block(
        &mut self,
        height: u32,
        hash: String,
        reward: u64,
        finder: String,
        time: u64,
        window: u128,
        fee_bps: u32,
        fee_address: &str,
    ) -> (BlockEntry, Result<(), LedgerError>) {
        let flushed = self.flush();
        let payouts = pplns(&self.shares, window, reward, fee_bps, fee_address, &finder);
        let entry = BlockEntry {
            height,
            hash,
            reward,
            finder,
            time,
            payouts,
        };
        (entry, flushed)
    }

    /// Record a block split by [`Self::split_block`] (the file is synced).
    pub fn record_block(&mut self, entry: BlockEntry) -> Result<(), LedgerError> {
        let line = block_json(&entry);
        self.blocks.push(entry);
        self.append(&line, true)
    }

    /// Split a found block's `reward` (see [`pplns`]), record it and return the entry.
    #[allow(clippy::too_many_arguments, reason = "each is a field of the record")]
    pub fn add_block(
        &mut self,
        height: u32,
        hash: String,
        reward: u64,
        finder: String,
        time: u64,
        window: u128,
        fee_bps: u32,
        fee_address: &str,
    ) -> Result<BlockEntry, LedgerError> {
        let (entry, flushed) = self.split_block(
            height,
            hash,
            reward,
            finder,
            time,
            window,
            fee_bps,
            fee_address,
        );
        self.record_block(entry.clone())?;
        flushed?;
        Ok(entry)
    }

    /// The retained records, oldest first (the current period's work is not among them until
    /// it ends).
    pub fn shares(&self) -> &VecDeque<ShareEntry> {
        &self.shares
    }

    /// Addresses with work in the current period.
    pub fn open_records(&self) -> usize {
        self.open.len()
    }

    /// The recorded blocks, oldest first.
    pub fn blocks(&self) -> &[BlockEntry] {
        &self.blocks
    }
}

impl Drop for Ledger {
    /// The current period's work is written before the ledger goes.
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            tracing::error!(error = %e, "ledger: the last shares could not be written");
        }
    }
}

/// Work waiting for the ledger thread at most; a full queue makes the sending connection wait.
pub const LEDGER_QUEUE: usize = 4096;

/// What a found block's split needs (see [`Ledger::split_block`]).
#[derive(Clone, Debug)]
pub struct FoundBlock {
    /// Height.
    pub height: u32,
    /// Hash (hex).
    pub hash: String,
    /// The coinbase value (base units).
    pub reward: u64,
    /// The address whose share was the block.
    pub finder: String,
    /// Unix time it was found.
    pub time: u64,
    /// The PPLNS window.
    pub window: u128,
    /// Pool fee in basis points.
    pub fee_bps: u32,
    /// The pool's address.
    pub fee_address: String,
}

enum Op {
    Share {
        share: ShareEntry,
        window: u128,
        now: u64,
    },
    Split {
        block: FoundBlock,
        reply: tokio::sync::oneshot::Sender<BlockEntry>,
    },
    Record {
        entry: BlockEntry,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    Flush {
        reply: tokio::sync::oneshot::Sender<()>,
    },
    #[cfg(test)]
    Pause(Receiver<()>),
}

/// The pool's ledger on a thread of its own: shares and blocks are queued to it, so file writes,
/// `fsync` and compaction never run on (or hold a lock needed by) the tasks that serve miners.
/// Cloning gives another handle to the same thread; it stops, writing the current period, when
/// every handle is gone.
#[derive(Clone)]
pub struct LedgerService {
    tx: SyncSender<Op>,
    blocks: Arc<Mutex<Vec<BlockEntry>>>,
}

impl std::fmt::Debug for LedgerService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LedgerService").finish_non_exhaustive()
    }
}

impl LedgerService {
    /// Start the thread that owns `ledger`.
    pub fn spawn(ledger: Ledger) -> std::io::Result<Self> {
        let blocks = Arc::new(Mutex::new(ledger.blocks().to_vec()));
        let (tx, rx) = std::sync::mpsc::sync_channel(LEDGER_QUEUE);
        let seen = Arc::clone(&blocks);
        std::thread::Builder::new()
            .name("ltr-pool-ledger".into())
            .spawn(move || run_ledger(ledger, &rx, &seen))?;
        Ok(Self { tx, blocks })
    }

    /// Queue `op`; when the queue is full, wait for room on a blocking thread, never on this
    /// task's worker. `false`: the ledger thread is gone.
    async fn send(&self, op: Op) -> bool {
        match self.tx.try_send(op) {
            Ok(()) => true,
            Err(TrySendError::Full(op)) => {
                let tx = self.tx.clone();
                tokio::task::spawn_blocking(move || tx.send(op).is_ok())
                    .await
                    .unwrap_or(false)
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Record an accepted share ([`Ledger::add_share`]).
    pub async fn add_share(&self, share: ShareEntry, window: u128, now: u64) {
        if !self.send(Op::Share { share, window, now }).await {
            tracing::error!("the ledger thread is gone: a share was not recorded");
        }
    }

    /// Split a found block over the shares recorded so far ([`Ledger::split_block`]); queued
    /// after every share sent before it. `None`: the ledger thread is gone.
    pub async fn split_block(&self, block: FoundBlock) -> Option<BlockEntry> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        if !self.send(Op::Split { block, reply }).await {
            return None;
        }
        answer.await.ok()
    }

    /// Record a split block ([`Ledger::record_block`]).
    pub async fn record_block(&self, entry: BlockEntry) -> Result<(), String> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        if !self.send(Op::Record { entry, reply }).await {
            return Err("the ledger thread is gone".into());
        }
        answer
            .await
            .unwrap_or_else(|_| Err("the ledger thread is gone".into()))
    }

    /// Write the current period's work now ([`Ledger::flush`]) and wait for it.
    pub async fn flush(&self) {
        let (reply, answer) = tokio::sync::oneshot::channel();
        if self.send(Op::Flush { reply }).await {
            let _ = answer.await;
        }
    }

    /// Run `f` on the recorded blocks, oldest first.
    pub fn with_blocks<R>(&self, f: impl FnOnce(&[BlockEntry]) -> R) -> R {
        f(&self.blocks.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Stop the ledger thread until `resume` gets a message or is dropped: a slow disk, for the
    /// tests.
    #[cfg(test)]
    fn pause(&self, resume: Receiver<()>) -> bool {
        self.tx.try_send(Op::Pause(resume)).is_ok()
    }
}

/// How often the ledger thread looks whether the current period has ended.
const TICK: Duration = Duration::from_secs(1);

fn run_ledger(mut ledger: Ledger, rx: &Receiver<Op>, blocks: &Mutex<Vec<BlockEntry>>) {
    let log = |what: &str, r: Result<(), LedgerError>| {
        if let Err(e) = r {
            tracing::error!(error = %e, "ledger write failed ({what})");
        }
    };
    loop {
        match rx.recv_timeout(TICK) {
            Ok(Op::Share { share, window, now }) => {
                log("share", ledger.add_share(share, window, now));
            }
            Ok(Op::Split { block, reply }) => {
                let (entry, flushed) = ledger.split_block(
                    block.height,
                    block.hash,
                    block.reward,
                    block.finder,
                    block.time,
                    block.window,
                    block.fee_bps,
                    &block.fee_address,
                );
                log("shares before a block", flushed);
                let _ = reply.send(entry);
            }
            Ok(Op::Record { entry, reply }) => {
                let recorded = ledger.record_block(entry.clone());
                blocks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(entry);
                let _ = reply.send(recorded.map_err(|e| e.to_string()));
            }
            Ok(Op::Flush { reply }) => {
                log("flush", ledger.flush());
                let _ = reply.send(());
            }
            #[cfg(test)]
            Ok(Op::Pause(resume)) => {
                let _ = resume.recv();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        log("period", ledger.tick(crate::job::unix_now()));
    }
    log("last period", ledger.flush());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(address: &str, work: u128) -> ShareEntry {
        ShareEntry {
            address: address.into(),
            work,
        }
    }

    fn p(address: &str, units: u64) -> Payout {
        Payout {
            address: address.into(),
            units,
        }
    }

    #[test]
    fn pplns_splits_the_last_window_by_work() {
        // Oldest first. The window of 80 takes C 40, A 20 and 20 of B's 30; A's first 10 is out.
        let shares: VecDeque<_> = [s("A", 10), s("B", 30), s("A", 20), s("C", 40)].into();
        // Fee 1% = 10; 990 split 40:20:20 → 495, 247.5, 247.5 floored; the 1 left goes to the
        // finder C.
        assert_eq!(
            pplns(&shares, 80, 1000, 100, "P", "C"),
            vec![p("A", 247), p("B", 247), p("C", 496), p("P", 10)]
        );
        // A window wider than the ledger takes every share: A 30, B 30, C 40 of 100.
        assert_eq!(
            pplns(&shares, 1000, 1000, 0, "P", "C"),
            vec![p("A", 300), p("B", 300), p("C", 400)]
        );
        // A 100% fee, a zero reward, no shares.
        assert_eq!(
            pplns(&shares, 80, 1000, 10_000, "P", "C"),
            vec![p("P", 1000)]
        );
        assert_eq!(pplns(&shares, 80, 0, 100, "P", "C"), vec![]);
        assert_eq!(pplns(&VecDeque::new(), 80, 7, 0, "P", "F"), vec![p("F", 7)]);
    }

    #[test]
    fn pplns_pays_out_exactly_the_reward() {
        // Deterministic pseudo-random ledgers (a 64-bit LCG), huge works and rewards included.
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            x
        };
        for round in 0..300 {
            let n = next() % 50;
            let shares: VecDeque<_> = (0..n)
                .map(|_| {
                    let addr = ["A", "B", "C", "D", "E"][usize::try_from(next() % 5).unwrap_or(0)];
                    s(addr, u128::from(next() >> (next() % 64)) << (next() % 60))
                })
                .collect();
            let window = u128::from(next()) << (next() % 64);
            let reward = next() % 2_100_000_000_000_000;
            let fee = u32::try_from(next() % 10_001).unwrap_or(0);
            let out = pplns(&shares, window, reward, fee, "P", "F");
            let sum: u64 = out.iter().map(|p| p.units).sum();
            assert_eq!(sum, reward, "round {round}");
            assert!(
                out.windows(2).all(|w| w[0].address < w[1].address),
                "sorted, merged"
            );
        }
    }

    fn lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_file_survives_a_restart_and_is_compacted() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ledger.jsonl");
        let mut l = Ledger::open(&path, 100).unwrap_or_else(|e| panic!("{e}"));
        for (a, w) in [("A", 60u128), ("B", 60), ("C", 60)] {
            l.add_share(s(a, w), 100, 5)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        // Still the current period.
        assert_eq!((l.shares().len(), l.open_records()), (0, 3));
        l.tick(10).unwrap_or_else(|e| panic!("{e}"));
        // Four windows of 100 are kept: every share.
        assert_eq!((l.shares().len(), l.open_records()), (3, 0));
        let b = l
            .add_block(5, "ab".into(), 1200, "C".into(), 99, 100, 0, "P")
            .unwrap_or_else(|e| panic!("{e}"));
        // B 40 (part), C 60.
        assert_eq!(b.payouts, vec![p("B", 480), p("C", 720)]);
        drop(l);
        assert_eq!(lines(&path).len(), 4, "three shares and a block appended");

        // Four windows of 15 = 60: only C is still needed.
        let l = Ledger::open(&path, 15).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(l.blocks(), [b]);
        assert_eq!(
            l.shares()
                .iter()
                .map(|x| x.address.as_str())
                .collect::<Vec<_>>(),
            ["C"]
        );
        assert_eq!(lines(&path).len(), 2, "compacted: one block, one share");
        assert_eq!(
            balances(l.blocks()).into_iter().collect::<Vec<_>>(),
            [("B".to_owned(), 480), ("C".to_owned(), 720)]
        );

        std::fs::write(&path, "{\"neither\":1}\n").unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(
            Ledger::read(&path),
            Err(LedgerError::Corrupt(_, 1))
        ));
    }

    #[test]
    fn a_partial_last_line_is_dropped_and_other_bad_lines_are_refused() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ledger.jsonl");
        let mut l = Ledger::open(&path, 1000).unwrap_or_else(|e| panic!("{e}"));
        l.add_share(s("A", 10), 1000, 0)
            .unwrap_or_else(|e| panic!("{e}"));
        let b = l
            .add_block(7, "cd".into(), 100, "A".into(), 1, 1000, 0, "P")
            .unwrap_or_else(|e| panic!("{e}"));
        l.add_share(s("B", 20), 1000, 0)
            .unwrap_or_else(|e| panic!("{e}"));
        // Dropping the ledger writes the current period.
        drop(l);
        // A crash in the middle of an append.
        let whole = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, format!("{whole}{{\"share\":{{\"address\":\"lt1"))
            .unwrap_or_else(|e| panic!("{e}"));
        let r = Ledger::read(&path).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.blocks(), std::slice::from_ref(&b));
        assert!(r.shares().is_empty(), "read keeps no shares");
        let l = Ledger::open(&path, 1000).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(l.shares().iter().map(|x| x.work).sum::<u128>(), 30);
        drop(l);
        let after = lines(&path);
        assert_eq!(after.len(), 3, "the fragment is gone: {after:?}");
        assert!(
            after
                .iter()
                .all(|x| serde_json::from_str::<Value>(x).is_ok())
        );
        // A whole last record without its newline is kept.
        let whole = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, format!("{whole}{}", share_json(&s("C", 5))))
            .unwrap_or_else(|e| panic!("{e}"));
        let l = Ledger::open(&path, 1000).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(l.shares().len(), 3);
        drop(l);
        // A bad line that is not the last one is corruption.
        let whole = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, format!("{{\"share\":{{\"addr\n{whole}"))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(
            Ledger::open(&path, 1000),
            Err(LedgerError::Corrupt(_, 1))
        ));
    }

    #[test]
    fn a_rise_in_difficulty_before_the_block_still_finds_its_whole_window() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ledger.jsonl");
        let mut l = Ledger::open(&path, 100).unwrap_or_else(|e| panic!("{e}"));
        // Shares under a template whose window is 100 ...
        for a in ["A", "B", "C"] {
            l.add_share(s(a, 60), 100, 0)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        // ... and the block under one 1.8× harder: its window of 180 is every share.
        let b = l
            .add_block(9, "ef".into(), 1200, "C".into(), 1, 180, 0, "P")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(b.payouts, vec![p("A", 400), p("B", 400), p("C", 400)]);
    }

    #[test]
    fn memory_and_file_follow_the_window_not_the_uptime() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ledger.jsonl");
        let mut l = Ledger::open(&path, 10).unwrap_or_else(|e| panic!("{e}"));
        l.compact_min_lines = 8;
        // One share per period: a record each.
        l.period_secs = 1;
        for i in 0..1000u32 {
            let a = if i % 2 == 0 { "A" } else { "B" };
            l.add_share(s(a, 10), 10, u64::from(i))
                .unwrap_or_else(|e| panic!("{e}"));
        }
        // Four windows of 10, shares of 10: four or five kept.
        assert!(l.shares().len() <= 5, "{}", l.shares().len());
        // Compacted while running: a few appended lines on top of the retained records.
        let n = lines(&path).len();
        assert!(n <= 5 + 8 + 1, "{n} lines");
        drop(l);
        // A long file is trimmed while it is read, not after.
        let long: String = (0..5000)
            .map(|_| line_of(&share_json(&s("A", 10))))
            .collect();
        std::fs::write(&path, long).unwrap_or_else(|e| panic!("{e}"));
        let l = Ledger::load(&path, 40).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(l.shares().len(), 4);
        assert!(Ledger::read(&path).is_ok_and(|r| r.shares().is_empty()));
    }

    #[test]
    fn block_status_follows_the_active_chain_and_maturity() {
        let b = BlockEntry {
            height: 100,
            hash: "AB".into(),
            reward: 1,
            finder: "F".into(),
            time: 0,
            payouts: vec![p("F", 1)],
        };
        // Spendable at height s when s - 100 >= 100: in the block after tip 199.
        assert_eq!(block_status(&b, Some("ab"), 199, 100), BlockStatus::Mature);
        assert_eq!(
            block_status(&b, Some("ab"), 198, 100),
            BlockStatus::Immature
        );
        assert_eq!(
            block_status(&b, Some("cd"), 500, 100),
            BlockStatus::Orphaned
        );
        assert_eq!(block_status(&b, None, 99, 100), BlockStatus::Orphaned);
    }

    // Review finding M13: one record per address per period, not one per share, so a flood of
    // shares does not grow the ledger or its file.
    #[test]
    fn shares_are_recorded_per_address_per_period() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ledger.jsonl");
        let mut l = Ledger::open(&path, 1 << 40).unwrap_or_else(|e| panic!("{e}"));
        // 10,000 shares from two addresses in one period.
        for i in 0..10_000u64 {
            let a = if i % 4 == 0 { "A" } else { "B" };
            l.add_share(s(a, 3), 1 << 40, 100 + i % PERIOD_SECS)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        // The next period's first share ends it: two records.
        l.add_share(s("A", 1), 1 << 40, 110)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            l.shares().iter().cloned().collect::<Vec<_>>(),
            [s("A", 7_500), s("B", 22_500)]
        );
        assert_eq!(lines(&path).len(), 2);
        // A block splits what was recorded, the current period included, by work.
        let b = l
            .add_block(3, "aa".into(), 30_001, "A".into(), 111, 1 << 40, 0, "P")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(b.payouts, vec![p("A", 7_501), p("B", 22_500)]);
        assert_eq!(lines(&path).len(), 4, "the period's record, then the block");
        drop(l);
        let l = Ledger::open(&path, 1 << 40).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(l.shares().len(), 3);
        assert_eq!(l.blocks(), [b]);
    }

    #[test]
    fn memory_holds_at_most_max_records() {
        let mut l = Ledger::in_memory();
        l.max_records = 10;
        for i in 0..100u64 {
            l.add_share(s(&format!("A{i}"), 1), 1 << 60, 0)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        l.flush().unwrap_or_else(|e| panic!("{e}"));
        assert!(l.shares().len() <= 10, "{}", l.shares().len());
        let held = u128::try_from(l.shares().len()).unwrap_or(0);
        assert_eq!(l.shares().iter().map(|x| x.work).sum::<u128>(), held);
        assert_eq!(l.total, held);
    }

    // Review finding (round 2): a flood of addresses with one share each used to push the
    // oldest records out of memory, those of the miners who had mined longest, though the
    // window still counted them. Now the flood's own records go, and the miners keep their work.
    #[test]
    fn a_flood_of_addresses_does_not_push_miners_out_of_the_window() {
        let mut l = Ledger::in_memory();
        l.max_records = 100;
        // Two miners, twenty periods each (one record per period).
        for period in 0..20u64 {
            for miner in ["M1", "M2"] {
                l.add_share(s(miner, 1_000), 1 << 60, period * PERIOD_SECS)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
        }
        // Then 500 addresses with one small share each, in one period.
        for i in 0..500u64 {
            l.add_share(s(&format!("F{i}"), 1), 1 << 60, 20 * PERIOD_SECS)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        l.flush().unwrap_or_else(|e| panic!("{e}"));
        assert!(l.shares().len() <= 100, "{}", l.shares().len());
        let owed = |l: &Ledger, a: &str| {
            l.shares()
                .iter()
                .filter(|x| x.address == a)
                .map(|x| x.work)
                .sum::<u128>()
        };
        assert_eq!((owed(&l, "M1"), owed(&l, "M2")), (20_000, 20_000));
        // A block's split over the whole window pays the miners for all their work.
        let entry = l
            .add_block(1, "ab".into(), 1_000_000, "M1".into(), 0, 1 << 60, 0, "fee")
            .unwrap_or_else(|e| panic!("{e}"));
        let paid = |a: &str| {
            entry
                .payouts
                .iter()
                .find(|p| p.address == a)
                .map_or(0, |p| p.units)
        };
        assert!(paid("M1") >= 495_000 && paid("M2") >= 495_000, "{entry:?}");
    }

    // Merging keeps each address's work and the order of the newest records.
    #[test]
    fn making_room_merges_the_older_half_per_address() {
        let mut l = Ledger::in_memory();
        l.max_records = 8;
        for (i, a) in ["A", "B", "A", "B", "A", "C", "D", "E", "F"]
            .iter()
            .enumerate()
        {
            l.add_share(
                s(a, 1),
                1 << 60,
                u64::try_from(i).unwrap_or(0) * PERIOD_SECS,
            )
            .unwrap_or_else(|e| panic!("{e}"));
        }
        l.flush().unwrap_or_else(|e| panic!("{e}"));
        let got: Vec<(String, u128)> = l
            .shares()
            .iter()
            .map(|x| (x.address.clone(), x.work))
            .collect();
        // Nine records over eight: the older four (A B A B) become A 2, B 2 (B's newest of them
        // is the newer); the rest follow as they were.
        let want: Vec<(String, u128)> = [
            ("A", 2),
            ("B", 2),
            ("A", 1),
            ("C", 1),
            ("D", 1),
            ("E", 1),
            ("F", 1),
        ]
        .iter()
        .map(|(a, w)| ((*a).to_owned(), *w))
        .collect();
        assert_eq!(got, want);
        assert_eq!(l.total, 9);
    }

    // Review finding M13: the ledger's file work runs on its own thread. With that thread
    // stalled (a slow disk), shares are still taken at once by a single-threaded runtime.
    #[test]
    fn a_stalled_ledger_does_not_stall_share_handling() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ledger.jsonl");
        let ledger = Ledger::open(&path, 100).unwrap_or_else(|e| panic!("{e}"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("{e}"));
        rt.block_on(async {
            let service = LedgerService::spawn(ledger).unwrap_or_else(|e| panic!("{e}"));
            let (resume, stalled) = std::sync::mpsc::channel();
            assert!(service.pause(stalled));
            let queued = tokio::time::timeout(Duration::from_secs(5), async {
                for _ in 0..100 {
                    service
                        .add_share(s("A", 1), 100, crate::job::unix_now())
                        .await;
                }
            })
            .await;
            assert!(queued.is_ok(), "shares waited for the stalled ledger");
            let _ = resume.send(());
            let entry = service
                .split_block(FoundBlock {
                    height: 1,
                    hash: "ab".into(),
                    reward: 50,
                    finder: "A".into(),
                    time: 0,
                    window: 100,
                    fee_bps: 0,
                    fee_address: "P".into(),
                })
                .await
                .unwrap_or_else(|| panic!("a split"));
            assert_eq!(entry.payouts, vec![p("A", 50)]);
            assert!(
                service.with_blocks(<[BlockEntry]>::is_empty),
                "split, not recorded"
            );
            service
                .record_block(entry.clone())
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(service.with_blocks(<[BlockEntry]>::to_vec), [entry]);
        });
        // One record for the hundred shares (two if a period ended on the way), and the block.
        let n = lines(&path).len();
        assert!(n == 2 || n == 3, "{n} lines");
    }
}
