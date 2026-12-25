//! `--reindex` ([CHAIN-7]): rebuild the chain database (block index, UTXO set, undo data) from
//! the block files on disk, without the network and without trusting the old database.
//!
//! The rebuild happens beside the old state, in `<dir>/reindex/`:
//! 1. the block files are hard-linked into `reindex/blocks/` (the newest one copied, since it is
//!    the one records are appended to), so no old file is ever written; a file that cannot be
//!    linked (another filesystem, none with hard links) refuses the reindex rather than copying
//!    every block file, and so does a `blocks/` that is a symbolic link, which the swap would
//!    replace by a directory;
//! 2. a new chainstate opened there is given every record of the block files, in file order:
//!    each record checked against its header (magic, length, checksum), each block decoded and
//!    validated in full as a peer's block would be (proof of work, merkle roots, every
//!    transaction, input and signature); a block whose parent comes later waits for it; the
//!    valid chain with the most work is connected, writing new undo data;
//! 3. the rebuilt chain is compared with the old database: when the old block index (where it
//!    can be read) holds a validated block with more work than the rebuilt tip, the rebuild is
//!    deleted and the reindex refused ([`ReindexError::LessWork`]), the old state unchanged;
//!    otherwise the marker `reindex/complete` is written and synced;
//! 4. the old `indexes/`, `chain.redb` and `blocks/` move into `reindex/old/`, and the new
//!    `chain.redb` and `blocks/` into their place, one rename each;
//! 5. `reindex/` is renamed `reindex.done/` and deleted.
//!
//! A crash before 3 leaves the old state as it was, next to an unfinished `reindex/` that the
//! next `--reindex` deletes and starts again. A crash after 3 leaves the marker:
//! [`finish_pending`], which every [`Chainstate::open`] calls, does what is left of 4 and 5
//! (each step is skipped when it is already done). The indexes are not rebuilt here: with
//! `indexes/` gone, the node builds them again from genesis on the new chain, as for a new index.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ltr_consensus::Params;
use ltr_consensus::pow::U256;
use ltr_primitives::{Block, BlockHash, decode};
use ltr_storage::{FilePos, RecordScan, Scanned, numbered_files, read_old_chain_db};

use super::{ChainConfig, Chainstate};
use crate::error::ChainError;
use crate::index::{BlockEntry, VALID};

/// Where a reindex builds the new chain database, in the network's data directory.
pub const REINDEX_DIR: &str = "reindex";
/// What `reindex/` is renamed to once its result is in place, before it is deleted.
const DONE_DIR: &str = "reindex.done";
/// The marker of a finished rebuild: from then on the new state is the one kept.
const COMPLETE: &str = "complete";
/// Where the old state goes, inside `reindex/`, until `reindex/` is deleted.
const OLD: &str = "old";
const CHAIN_DB: &str = "chain.redb";
const BLOCKS: &str = "blocks";
const INDEXES: &str = "indexes";
/// The UTXO cache is written after this many blocks while reindexing, at least.
const FLUSH_EVERY: u32 = 1_000;
/// How often progress is logged.
const LOG_EVERY: Duration = Duration::from_secs(5);

/// What an operator whose data directory cannot be reindexed, or lacks blocks to judge again
/// ([CHAIN-8]), does instead.
pub(crate) const DELETE_AND_SYNC: &str = "stop the node, delete chain.redb, blocks/ and indexes/ in its \
     data directory and start it again (without --reindex) to sync from peers";

/// Why a reindex did not finish.
#[derive(Debug, thiserror::Error)]
pub enum ReindexError {
    /// This data directory cannot be reindexed: it pruned, it runs on a UTXO snapshot not yet
    /// validated, or the node prunes (`--prune`). The message says what to do instead.
    #[error("cannot reindex: {0}")]
    Refused(String),
    /// The progress callback stopped it. Nothing of the old state was changed.
    #[error(
        "the reindex stopped before it finished ({0}); the old chain database is unchanged, and \
         the next start with --reindex begins again"
    )]
    Stopped(String),
    /// The chain rebuilt from the block files has less work than the best chain the old database
    /// had validated (its blocks damaged, missing from the files, or now rejected). The rebuild
    /// was deleted and the old state is unchanged; the message says both heights, the damage
    /// found and what to do.
    #[error("reindex not used: {0}")]
    LessWork(String),
    /// A file could not be read or written.
    #[error("reindex: {0}")]
    Io(#[from] io::Error),
    /// The new chainstate failed (not a block found invalid: those are left out and counted).
    #[error("reindex: {0}")]
    Chain(#[from] ChainError),
}

/// Where a reindex stands, after each record of the block files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReindexProgress {
    /// Height of the new chain's tip.
    pub height: u32,
    /// Records read from the block files.
    pub records: u64,
    /// Bytes of the block files read.
    pub bytes_read: u64,
    /// Bytes of all the block files.
    pub bytes_total: u64,
}

impl ReindexProgress {
    /// Tenths of a percent of the block files read (1000 when there is nothing to read).
    pub fn permille(&self) -> u64 {
        if self.bytes_total == 0 {
            return 1_000;
        }
        let p = u128::from(self.bytes_read.min(self.bytes_total)) * 1_000
            / u128::from(self.bytes_total);
        u64::try_from(p).unwrap_or(1_000)
    }
}

/// What a finished reindex built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReindexReport {
    /// Height of the new active chain.
    pub height: u32,
    /// Its tip.
    pub tip: BlockHash,
    /// Records read from the block files.
    pub records: u64,
    /// Stored blocks found invalid (or on an invalid branch): kept out of the chain.
    pub invalid: u64,
    /// Damaged records skipped, and stretches of the block files that are not records (a torn
    /// write, a damaged header) passed over.
    pub damaged: u64,
    /// Blocks whose parent is not in the block files: not connected.
    pub unconnected: u64,
}

fn io_err(e: io::Error) -> ChainError {
    ChainError::Storage(e.into())
}

/// Rebuild the chain database of the data directory `dir` from its block files (`--reindex`,
/// [CHAIN-7]); see the module documentation for the steps and what a crash leaves. `now` is the
/// node's clock ([BLK-8]). `progress` is called after every record of the block files; an error
/// from it stops the reindex ([`ReindexError::Stopped`]) with the old state unchanged.
///
/// Refused, before anything is written, when `config` prunes, when `blocks/` lacks a block file
/// below its newest (pruning deleted it), and when the old `chain.redb` says the node pruned or
/// runs on a UTXO snapshot not yet validated ([CHAIN-6]). An old `chain.redb` too damaged to be
/// read is only logged: the block files then decide alone.
///
/// Refused after the rebuild ([`ReindexError::LessWork`], the rebuild deleted, the old state
/// unchanged) when the rebuilt chain has less work than the best block the old block index says
/// it validated.
///
/// The caller holds the data directory's lock; no chainstate may be open on `dir`.
pub fn reindex(
    dir: &Path,
    params: &'static Params,
    config: ChainConfig,
    now: u64,
    progress: &mut dyn FnMut(&ReindexProgress) -> Result<(), String>,
) -> Result<ReindexReport, ReindexError> {
    if config.prune_target > 0 {
        return Err(ReindexError::Refused(format!(
            "--reindex cannot be used with --prune: a reindex rebuilds the chain from every block \
             file, and a pruning node deletes the old ones. If this node never pruned, start once \
             with --reindex and --prune=0 (also with --profile small, which turns pruning on); \
             if it pruned, {DELETE_AND_SYNC}"
        )));
    }
    // A reindex whose renames a crash interrupted: finish it first, then start again from it.
    finish_pending(dir)?;
    let work = dir.join(REINDEX_DIR);
    if work.exists() {
        tracing::info!(dir = %work.display(), "deleting an unfinished reindex to start it again");
        fs::remove_dir_all(&work)?;
    }
    check_blocks_not_linked(dir)?;
    let files = numbered_files(&dir.join(BLOCKS), "blk").map_err(ChainError::from)?;
    check_not_pruned(&files)?;
    let old_best = check_old_database(dir)?;
    let total: u64 = files.iter().map(|(_, _, n)| n).sum();
    tracing::info!(
        files = files.len(),
        mib = total >> 20,
        "reindex: rebuilding chain.redb from the block files, every block validated again"
    );
    fs::create_dir_all(work.join(BLOCKS))?;
    if let Err(e) = link_block_files(&files, &work.join(BLOCKS), &|from, to| {
        fs::hard_link(from, to)
    }) {
        // Only links (names of the old files) and copies were made: deleting them leaves the
        // old files as they are.
        fs::remove_dir_all(&work)?;
        return Err(e);
    }
    let (report, work_done) = rebuild(&work, params, config, now, progress)?;
    if let Some(old) = old_best.filter(|old| work_done < old.chainwork) {
        fs::remove_dir_all(&work)?;
        return Err(ReindexError::LessWork(less_work(&report, &old, params)));
    }
    write_marker(&work)?;
    finish_pending(dir)?;
    tracing::info!(
        height = report.height,
        tip = %report.tip,
        records = report.records,
        invalid = report.invalid,
        damaged = report.damaged,
        unconnected = report.unconnected,
        "reindex finished: the rebuilt chain database is in place"
    );
    Ok(report)
}

/// Refuse when a block file below the newest is missing: pruning deleted it ([CHAIN-5]).
fn check_not_pruned(files: &[(u32, PathBuf, u64)]) -> Result<(), ReindexError> {
    let mut missing = Vec::new();
    let mut expected = 0_u32;
    for (n, _, _) in files {
        while expected < *n {
            missing.push(format!("blk{expected:05}.dat"));
            expected += 1;
        }
        expected = n.saturating_add(1);
    }
    if missing.is_empty() {
        return Ok(());
    }
    let shown = missing.len().min(3);
    let more = if missing.len() > shown { ", …" } else { "" };
    Err(ReindexError::Refused(format!(
        "blocks/ lacks {}{more}: this node pruned its block files, so the blocks below the prune \
         point are gone and the chain cannot be rebuilt from disk; {DELETE_AND_SYNC}",
        missing.get(..shown).unwrap_or_default().join(", ")
    )))
}

/// Refuse a `blocks/` that is a symbolic link: the swap renames the rebuilt directory into its
/// place, which would put a directory in the data directory's filesystem where the link was and
/// leave the files it pointed to behind.
fn check_blocks_not_linked(dir: &Path) -> Result<(), ReindexError> {
    let blocks = dir.join(BLOCKS);
    match fs::symlink_metadata(&blocks) {
        Ok(m) if m.file_type().is_symlink() => {
            let target = fs::read_link(&blocks)
                .map_or_else(|_| "?".to_string(), |t| t.display().to_string());
            Err(ReindexError::Refused(format!(
                "{} is a symbolic link (to {target}): a reindex builds the new blocks/ beside the                  old one in the data directory and renames it into place, which would replace the                  link by a directory on the data directory's disk and leave the linked files                  behind. Keep the data directory and its blocks/ on one filesystem (move this                  network's data directory onto the disk the link points to, with blocks/ a real                  directory in it) and start once with --reindex again, or {DELETE_AND_SYNC}",
                blocks.display()
            )))
        }
        _ => Ok(()),
    }
}

/// The block with the most work that the old database validated (connected at least once, not
/// failed), read from its block index.
#[derive(Debug)]
struct OldBest {
    height: u32,
    hash: BlockHash,
    chainwork: U256,
}

/// Why the rebuilt chain is refused: both heights and the damage found, and, where this release has a
/// rule with a later height, the ordinary start that settles it if the old database never knew the rule
/// ([CHAIN-8]).
fn less_work(report: &ReindexReport, old: &OldBest, params: &Params) -> String {
    let upgraded = if params.scheduled_rules().next().is_some() {
        "If this is the first start of a new release, start once without --reindex first: the node \
         then leaves the stored blocks that break a rule of the new release by itself, and a reindex \
         after that ends where it does. "
    } else {
        ""
    };
    format!(
        "the chain rebuilt from the block files ends at height {} ({}), with less work than the \
         chain the old chain.redb had validated, which reached height {} ({}). Found in the block \
         files: {} damaged records or unreadable parts, {} stored blocks whose parent is not in \
         them, {} blocks rejected (invalid, or with a time too far ahead of this computer's clock: \
         check the clock). The old chain.redb, blocks/ and indexes/ are unchanged and the rebuild \
         was deleted. {upgraded}To get the missing blocks from peers, {DELETE_AND_SYNC}. To accept the \
         shorter chain, move chain.redb out of the data directory (keep it) and start once with \
         --reindex again: with no old database to compare with, the block files decide alone",
        report.height,
        report.tip,
        old.height,
        old.hash,
        report.damaged,
        report.unconnected,
        report.invalid,
    )
}

/// Refuse what only the old database can tell: a node that pruned, or that runs on a UTXO
/// snapshot not yet validated ([CHAIN-6], whose block files lack the blocks below the base).
/// Returns the best block it validated, which the rebuilt chain must reach ([`OldBest`]); none
/// when it cannot be read.
fn check_old_database(dir: &Path) -> Result<Option<OldBest>, ReindexError> {
    let path = dir.join(CHAIN_DB);
    if !path.exists() {
        tracing::info!("no chain.redb: the reindex goes by the block files alone");
        return Ok(None);
    }
    match read_old_chain_db(&path) {
        Ok(old) => {
            if old.unvalidated_snapshot {
                return Err(ReindexError::Refused(format!(
                    "this node runs on a UTXO snapshot whose background validation has not \
                     finished (loadtxoutset): its block files lack blocks below the snapshot's \
                     base, so the chain cannot be rebuilt from disk; {DELETE_AND_SYNC}, then load \
                     the snapshot again if wanted"
                )));
            }
            if old
                .index
                .iter()
                .filter_map(|v| decode::<BlockEntry>(v).ok())
                .any(|e| e.is_pruned())
            {
                return Err(ReindexError::Refused(format!(
                    "this node pruned blocks (its block index says so), so the blocks below the \
                     prune point are gone and the chain cannot be rebuilt from disk; \
                     {DELETE_AND_SYNC}"
                )));
            }
            if old.damaged > 0 {
                tracing::warn!(
                    entries = old.damaged,
                    "entries of the old block index are damaged (the reindex does not use them)"
                );
            }
            Ok(old
                .index
                .iter()
                .filter_map(|v| decode::<BlockEntry>(v).ok())
                .filter(|e| e.status & VALID != 0 && !e.is_failed())
                .max_by_key(|e| e.chainwork)
                .map(|e| OldBest {
                    height: e.height,
                    hash: e.hash,
                    chainwork: e.chainwork,
                }))
        }
        Err(e) => {
            tracing::warn!(
            error = %e,
            "cannot read the old chain.redb: whether this node pruned is judged from the block \
             files alone, and whether it runs on a UTXO snapshot not yet validated cannot be told \
             (then only the part of the chain whose blocks are all on disk is rebuilt, and the \
             node syncs the rest from peers); nor can the rebuilt chain be compared with it"
            );
            Ok(None)
        }
    }
}

/// A way to hard-link one file (`fs::hard_link`; another in tests).
type Link<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

/// Link the block files into `to` with `link` (the old ones stay as they are); the newest is
/// copied, since the new chainstate appends to it. A file that cannot be linked refuses the
/// reindex: copying every block file instead would need room for all of them a second time, on
/// the data directory's disk.
fn link_block_files(
    files: &[(u32, PathBuf, u64)],
    to: &Path,
    link: Link<'_>,
) -> Result<(), ReindexError> {
    let newest = files.last().map(|(n, _, _)| *n);
    for (n, path, _) in files {
        let dest = to.join(format!("blk{n:05}.dat"));
        if Some(*n) == newest {
            fs::copy(path, &dest)?;
            OpenOptions::new().write(true).open(&dest)?.sync_all()?;
        } else if let Err(e) = link(path, &dest) {
            return Err(ReindexError::Refused(format!(
                "cannot hard-link {} into {} ({e}): a reindex links the block files beside the \
                 old ones instead of copying them, so they must be on the data directory's \
                 filesystem, and that filesystem must support hard links. Move blocks/ and the \
                 data directory onto one such filesystem and start once with --reindex again, or \
                 {DELETE_AND_SYNC}",
                path.display(),
                to.display()
            )));
        }
    }
    Ok(sync_dir(to)?)
}

/// One rebuild: the new chainstate and what waits for a parent.
struct Rebuild<'a> {
    cs: Chainstate,
    now: u64,
    /// Blocks whose parent the new chainstate does not know yet, by parent.
    pending: HashMap<BlockHash, Vec<FilePos>>,
    records: u64,
    invalid: u64,
    damaged: u64,
    total: u64,
    logged: Instant,
    progress: &'a mut dyn FnMut(&ReindexProgress) -> Result<(), String>,
}

/// Returns the report and the new tip's chain work.
fn rebuild(
    work: &Path,
    params: &'static Params,
    config: ChainConfig,
    now: u64,
    progress: &mut dyn FnMut(&ReindexProgress) -> Result<(), String>,
) -> Result<(ReindexReport, U256), ReindexError> {
    let config = ChainConfig {
        flush_every_blocks: config.flush_every_blocks.max(FLUSH_EVERY),
        prune_target: 0,
        ..config
    };
    let files = numbered_files(&work.join(BLOCKS), "blk").map_err(ChainError::from)?;
    let mut run = Rebuild {
        cs: Chainstate::open(work, params, config)?,
        now,
        pending: HashMap::new(),
        records: 0,
        invalid: 0,
        damaged: 0,
        total: files.iter().map(|(_, _, n)| n).sum(),
        logged: Instant::now(),
        progress,
    };
    let magic = params.network.magic();
    let mut before = 0_u64;
    for (n, path, size) in &files {
        let mut scan = RecordScan::open(path, *n, magic).map_err(ChainError::from)?;
        while let Some(item) = scan.next() {
            match item.map_err(ChainError::from)? {
                Scanned::Record(pos, bytes) => run.record(pos, &bytes)?,
                Scanned::Skipped { pos, why } => {
                    run.damaged += 1;
                    tracing::warn!(file = n, offset = pos.offset, %why, "reindex: skipping a damaged record");
                }
                Scanned::Unreadable { offset, len, why } => {
                    run.damaged += 1;
                    tracing::warn!(
                        file = n,
                        offset,
                        bytes = len,
                        %why,
                        "reindex: bytes of this block file that are not a record are passed over, \
                         up to the next good record or the end of the file"
                    );
                }
            }
            run.step(before + scan.offset())?;
        }
        before += size;
    }
    run.finish()
}

impl Rebuild<'_> {
    /// Give one record to the new chainstate, then every block that waited for it.
    fn record(&mut self, pos: FilePos, bytes: &[u8]) -> Result<(), ChainError> {
        self.records += 1;
        let block = match decode::<Block>(bytes) {
            Ok(b) => b,
            Err(e) => {
                self.damaged += 1;
                tracing::warn!(file = pos.file, offset = pos.offset, error = %e, "reindex: skipping a record that is not a block");
                return Ok(());
            }
        };
        let mut queue = VecDeque::from([(block, pos)]);
        while let Some((block, pos)) = queue.pop_front() {
            let hash = block.hash();
            match self.cs.accept_block(&block, self.now, Some(pos)) {
                Ok(_) => {}
                Err(ChainError::Orphan { parent, .. }) => {
                    self.pending.entry(parent).or_default().push(pos);
                    continue;
                }
                Err(
                    e @ (ChainError::Invalid(_)
                    | ChainError::KnownInvalid(_)
                    | ChainError::InvalidAncestor(_)),
                ) => {
                    self.invalid += 1;
                    tracing::warn!(block = %hash, error = %e, "reindex: a stored block is invalid and stays out of the chain");
                }
                Err(e) => return Err(e),
            }
            let _ = self.cs.take_events();
            for waiting in self.pending.remove(&hash).unwrap_or_default() {
                let bytes = self.cs.blocks.read(waiting)?;
                let child = decode::<Block>(&bytes)
                    .map_err(|e| ChainError::Corrupt(format!("block read back: {e}")))?;
                queue.push_back((child, waiting));
            }
        }
        Ok(())
    }

    fn at(&self, bytes_read: u64) -> ReindexProgress {
        ReindexProgress {
            height: self.cs.height(),
            records: self.records,
            bytes_read,
            bytes_total: self.total,
        }
    }

    /// Tell the caller (who may stop the reindex) and log now and then.
    fn step(&mut self, bytes_read: u64) -> Result<(), ReindexError> {
        let p = self.at(bytes_read);
        (self.progress)(&p).map_err(ReindexError::Stopped)?;
        if self.logged.elapsed() >= LOG_EVERY {
            self.logged = Instant::now();
            log_progress(&p);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(ReindexReport, U256), ReindexError> {
        log_progress(&self.at(self.total));
        let unconnected: usize = self.pending.values().map(Vec::len).sum();
        if unconnected > 0 {
            tracing::warn!(
                blocks = unconnected,
                "reindex: stored blocks whose parent is not in the block files (damaged, or \
                 never stored) are not connected; the node downloads what it needs from peers"
            );
        }
        self.cs.flush()?;
        let tip = self.cs.tip();
        let report = ReindexReport {
            height: tip.height,
            tip: tip.hash,
            records: self.records,
            invalid: self.invalid,
            damaged: self.damaged,
            unconnected: u64::try_from(unconnected).unwrap_or(u64::MAX),
        };
        let work = tip.chainwork;
        drop(self.cs);
        Ok((report, work))
    }
}

fn log_progress(p: &ReindexProgress) {
    let permille = p.permille();
    let percent = format!("{}.{}", permille / 10, permille % 10);
    tracing::info!(
        height = p.height,
        percent = %percent,
        records = p.records,
        "reindexing"
    );
}

/// Make the entries of `dir` durable. Only unix has a directory fsync; elsewhere this only checks
/// that the directory is there.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    fs::metadata(dir)?;
    Ok(())
}

fn write_marker(work: &Path) -> io::Result<()> {
    let mut f = File::create(work.join(COMPLETE))?;
    f.write_all(b"the rebuilt chain database in this directory is complete\n")?;
    f.sync_all()?;
    sync_dir(work)
}

/// Finish a reindex that a crash interrupted while it put the rebuilt state in place (its marker
/// is written), and delete what a finished one left. An unfinished rebuild (no marker) is left
/// alone and logged: the old state was never touched. Every [`Chainstate::open`] calls this.
pub(crate) fn finish_pending(dir: &Path) -> Result<(), ChainError> {
    finish(dir).map_err(io_err)
}

fn finish(dir: &Path) -> io::Result<()> {
    let done = dir.join(DONE_DIR);
    if done.exists() {
        fs::remove_dir_all(&done)?;
    }
    let work = dir.join(REINDEX_DIR);
    if !work.join(COMPLETE).exists() {
        if work.exists() {
            tracing::warn!(
                dir = %work.display(),
                "an unfinished reindex is in this directory and is not used (the data directory \
                 is as it was before it): start once with --reindex to run it again from the \
                 start, or delete the directory"
            );
        }
        return Ok(());
    }
    tracing::info!("reindex: putting the rebuilt chain database in place");
    let old = work.join(OLD);
    fs::create_dir_all(&old)?;
    // The indexes followed the old chain database: they go, and the node builds them again from
    // genesis on the new one.
    move_aside(dir, &old, INDEXES)?;
    for item in [CHAIN_DB, BLOCKS] {
        let new = work.join(item);
        if new.exists() {
            move_aside(dir, &old, item)?;
            fs::rename(&new, dir.join(item))?;
        }
    }
    sync_dir(dir)?;
    fs::rename(&work, &done)?;
    sync_dir(dir)?;
    fs::remove_dir_all(&done)
}

/// Move `dir/item` into `old/`, if it is there.
fn move_aside(dir: &Path, old: &Path, item: &str) -> io::Result<()> {
    let from = dir.join(item);
    if fs::symlink_metadata(&from).is_err() {
        return Ok(());
    }
    let to = old.join(item);
    match fs::symlink_metadata(&to) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(&to)?,
        Ok(_) => fs::remove_file(&to)?,
        Err(_) => {}
    }
    fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, text).expect("write");
    }

    fn get(path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    /// A data directory with an old state and a finished rebuild beside it.
    fn layout(dir: &Path) {
        put(&dir.join("chain.redb"), "old db");
        put(&dir.join("blocks/blk00000.dat"), "old blocks");
        put(&dir.join("indexes/txindex.redb"), "old index");
        put(&dir.join("mempool.dat"), "kept");
        put(&dir.join("reindex/chain.redb"), "new db");
        put(&dir.join("reindex/blocks/blk00000.dat"), "new blocks");
        put(&dir.join("reindex/blocks/rev00000.dat"), "new undo");
        put(&dir.join("reindex/complete"), "");
    }

    fn assert_swapped(dir: &Path) {
        assert_eq!(get(&dir.join("chain.redb")).as_deref(), Some("new db"));
        assert_eq!(
            get(&dir.join("blocks/blk00000.dat")).as_deref(),
            Some("new blocks")
        );
        assert_eq!(
            get(&dir.join("blocks/rev00000.dat")).as_deref(),
            Some("new undo")
        );
        assert!(!dir.join("indexes").exists(), "the old indexes go");
        assert_eq!(get(&dir.join("mempool.dat")).as_deref(), Some("kept"));
        assert!(!dir.join(REINDEX_DIR).exists());
        assert!(!dir.join(DONE_DIR).exists());
    }

    #[test]
    fn a_crash_at_any_step_of_the_swap_is_finished_by_the_next_start() {
        // covers: [CHAIN-7]
        // Each case is the state a crash leaves after that many renames of the swap; every one
        // ends as the whole swap does. Without the marker logic a crash after the old database
        // moved aside would leave no chain.redb, or a new one next to the old blocks/.
        type Step = fn(&Path);
        let steps: [Step; 6] = [
            |_| {},
            |d| fs::rename(d.join("indexes"), d.join("reindex/old/indexes")).expect("mv"),
            |d| fs::rename(d.join("chain.redb"), d.join("reindex/old/chain.redb")).expect("mv"),
            |d| fs::rename(d.join("reindex/chain.redb"), d.join("chain.redb")).expect("mv"),
            |d| fs::rename(d.join("blocks"), d.join("reindex/old/blocks")).expect("mv"),
            |d| fs::rename(d.join("reindex/blocks"), d.join("blocks")).expect("mv"),
        ];
        for done in 0..=steps.len() {
            let tmp = tempfile::tempdir().expect("tmp");
            let dir = tmp.path();
            layout(dir);
            fs::create_dir_all(dir.join("reindex/old")).expect("mkdir");
            for step in steps.iter().take(done) {
                step(dir);
            }
            finish_pending(dir).expect("finish");
            assert_swapped(dir);
        }
        // After the last rename: `reindex/` renamed, its deletion cut short.
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path();
        layout(dir);
        finish_pending(dir).expect("finish");
        put(&dir.join("reindex.done/old/chain.redb"), "old db");
        finish_pending(dir).expect("finish");
        assert_swapped(dir);
    }

    #[test]
    fn an_unfinished_rebuild_changes_nothing() {
        // covers: [CHAIN-7]
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path();
        layout(dir);
        fs::remove_file(dir.join("reindex/complete")).expect("rm");
        finish_pending(dir).expect("finish");
        assert_eq!(get(&dir.join("chain.redb")).as_deref(), Some("old db"));
        assert_eq!(
            get(&dir.join("blocks/blk00000.dat")).as_deref(),
            Some("old blocks")
        );
        assert_eq!(
            get(&dir.join("indexes/txindex.redb")).as_deref(),
            Some("old index")
        );
        assert_eq!(
            get(&dir.join("reindex/chain.redb")).as_deref(),
            Some("new db")
        );
    }

    #[test]
    fn a_block_file_that_cannot_be_linked_refuses_instead_of_copying_every_file() {
        // covers: [CHAIN-7]
        // Before, a failed hard link fell back to a full copy: on a blocks/ on another disk the
        // data directory's disk had to hold every block file again.
        let tmp = tempfile::tempdir().expect("tmp");
        let from = tmp.path().join("blocks");
        let to = tmp.path().join("reindex/blocks");
        fs::create_dir_all(&to).expect("mkdir");
        put(&from.join("blk00000.dat"), "old");
        put(&from.join("blk00001.dat"), "newest");
        let files = numbered_files(&from, "blk").expect("list");
        let cross_device: Link<'_> = &|_, _| Err(io::Error::other("cross-device link"));
        match link_block_files(&files, &to, cross_device) {
            Err(ReindexError::Refused(m)) => {
                assert!(
                    m.contains("cannot hard-link") && m.contains("blk00000.dat"),
                    "{m}"
                );
                assert!(
                    m.contains("cross-device link") && m.contains("sync from peers"),
                    "{m}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(!to.join("blk00000.dat").exists(), "not copied");
        // With links: the old files linked, the newest copied (a file of its own).
        link_block_files(&files, &to, &|a, b| fs::hard_link(a, b)).expect("link");
        assert_eq!(get(&to.join("blk00000.dat")).as_deref(), Some("old"));
        put(&to.join("blk00001.dat"), "appended");
        assert_eq!(get(&from.join("blk00001.dat")).as_deref(), Some("newest"));
    }

    #[test]
    fn a_missing_block_file_below_the_newest_is_pruning() {
        // covers: [CHAIN-5]
        let f = |ns: &[u32]| -> Vec<(u32, PathBuf, u64)> {
            ns.iter().map(|n| (*n, PathBuf::new(), 0)).collect()
        };
        assert!(check_not_pruned(&f(&[])).is_ok());
        assert!(check_not_pruned(&f(&[0, 1, 2])).is_ok());
        match check_not_pruned(&f(&[3, 4])) {
            Err(ReindexError::Refused(m)) => {
                assert!(
                    m.contains("blk00000.dat, blk00001.dat, blk00002.dat"),
                    "{m}"
                );
                assert!(m.contains("sync from peers"), "{m}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(check_not_pruned(&f(&[0, 2])).is_err());
    }
}
