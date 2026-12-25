//! The chainstate: block index, active chain, UTXO set, connect/disconnect and reorgs.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use ltr_consensus::asert::{Anchor, next_bits};
use ltr_consensus::pow::{U256, block_work, target_from_compact};
use ltr_consensus::sigcache::SigCache;
use ltr_consensus::validation::{
    HeaderContext, check_block, check_block_contextual, check_header_contextual, check_tx_inputs,
    median_time_past, sequence_lock, sequence_lock_satisfied,
};
use ltr_consensus::{Coin, ConsensusError, Params};
use ltr_primitives::encode::{Decode, Encode, Reader, write_compact_size};
use ltr_primitives::{Amount, Block, BlockHash, BlockHeader, OutPoint, TxOut, decode};
/// What a node whose stored data is damaged must do ([CHAIN-7]). Defined in `ltr-storage`, whose
/// panic hook says it too.
pub use ltr_storage::REINDEX_NEEDED;
use ltr_storage::{
    ChainDb, CoinChange, Coins, Damage, FilePos, FlatFiles, META_BEST_BLOCK, META_SNAPSHOT,
    META_SNAPSHOT_BEST_BLOCK, META_SNAPSHOT_VALIDATED, StorageError,
};
use rayon::prelude::*;

use crate::error::ChainError;
use crate::index::{BlockEntry, FAILED, FAILED_CHILD, HAVE_DATA, MANUAL, PRUNED, VALID};

mod assume;
#[cfg(test)]
mod fault;
#[cfg(test)]
mod fault_tests;
mod headers;
mod judge;
#[cfg(test)]
mod judge_tests;
mod presync;
mod reindex;
#[cfg(test)]
mod repair_tests;
mod seeds;
use assume::{Background, decode_record};
pub use assume::{BackgroundOutcome, DumpInfo, SnapshotStatus};
pub use headers::{HeadersOutcome, MAX_LOCATOR};
pub use presync::{HeaderWalker, PowCheck};
pub(crate) use reindex::DELETE_AND_SYNC;
pub use reindex::{REINDEX_DIR, ReindexError, ReindexProgress, ReindexReport, reindex};
pub use seeds::verify_pow_batch;

type Result<T> = std::result::Result<T, ChainError>;

/// Tunables.
#[derive(Clone, Debug)]
pub struct ChainConfig {
    /// Write the UTXO cache to disk after this many connected/disconnected blocks.
    pub flush_every_blocks: u32,
    /// Maximum size of one block file.
    pub max_file_size: u64,
    /// Signature-cache capacity in transactions ([POL-10]); 0 turns it off.
    pub sig_cache_entries: usize,
    /// Prune block and undo files once they take more than this many bytes ([CHAIN-5]); 0 keeps
    /// everything.
    pub prune_target: u64,
    /// Blocks below the tip that pruning always keeps ([CHAIN-5]).
    pub prune_keep: u32,
    /// Replaces the network's table of trusted UTXO snapshots ([CHAIN-6]). Honoured on regtest
    /// only, for tests; ignored on main and devnet.
    pub assume_utxo: Option<Vec<ltr_consensus::params::AssumeUtxo>>,
    /// Replaces the network's minimum chain work ([P2P-5], [P2P-19]). Honoured on regtest only,
    /// for tests; ignored on main and devnet.
    pub minimum_chain_work: Option<U256>,
}

/// Blocks pruning always keeps below the tip: two days of one-minute blocks ([CHAIN-5]).
pub const MIN_BLOCKS_TO_KEEP: u32 = 2_880;

/// How many blocks the start-up check reads back ([CHAIN-7]): the newest of the active chain, and
/// as many of the newest records of the block and of the undo files (on any branch).
pub const STARTUP_CHECK_BLOCKS: usize = 6;

impl Default for ChainConfig {
    fn default() -> Self {
        Self {
            flush_every_blocks: 1,
            max_file_size: 128 << 20,
            sig_cache_entries: ltr_consensus::sigcache::DEFAULT_CAPACITY,
            prune_target: 0,
            prune_keep: MIN_BLOCKS_TO_KEEP,
            assume_utxo: None,
            minimum_chain_work: None,
        }
    }
}

/// What happened to a block given to [`Chainstate::process_block`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockOutcome {
    /// Stored, and the active chain now ends at it.
    NewTip,
    /// Stored, but it is not on the best chain (side branch, or less work).
    Stored,
    /// Already stored.
    AlreadyHave,
}

/// The UTXO set at the tip, summarised ([`Chainstate::utxo_set_info`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtxoSetInfo {
    /// Height of the tip.
    pub height: u32,
    /// Hash of the tip.
    pub best_block: BlockHash,
    /// Number of unspent outputs.
    pub txouts: u64,
    /// Their total value in units.
    pub total_units: u128,
    /// SHA-256 over every coin as its database key (the outpoint) then its value (the coin), in key
    /// order. Not consensus: for comparing nodes.
    pub hash: ltr_crypto::Hash256,
}

/// A change to the active chain, in the order it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainEvent {
    /// The block was connected as the new tip.
    Connected(BlockHash),
    /// The block was disconnected from the tip (reorg or invalidation).
    Disconnected(BlockHash),
}

/// The chainstate. Not thread-safe by itself: the node wraps it in a lock.
pub struct Chainstate {
    params: &'static Params,
    config: ChainConfig,
    db: ChainDb,
    blocks: FlatFiles,
    undo: FlatFiles,
    index: HashMap<BlockHash, BlockEntry>,
    children: HashMap<BlockHash, Vec<BlockHash>>,
    /// Blocks whose data and all ancestors' data are stored.
    linked: HashSet<BlockHash>,
    /// Linked, not failed, at least as much work as the tip: possible tips ([CHAIN-1]).
    candidates: BTreeSet<(Reverse<U256>, u64, BlockHash)>,
    /// Active chain, by height.
    active: Vec<BlockHash>,
    /// UTXO changes not yet written: `Some` = unspent coin, `None` = spent.
    dirty: HashMap<OutPoint, Option<Coin>>,
    unflushed_blocks: u32,
    next_seq: u64,
    /// Blocks found invalid while connecting, since the last `process_block` call.
    connect_failures: Vec<(BlockHash, ConsensusError)>,
    /// Active-chain changes not yet taken by [`Chainstate::take_events`].
    events: Vec<ChainEvent>,
    /// The valid header (with or without its block) with the most work ([P2P-4]).
    best_header: BlockHash,
    /// The ASERT anchors of every entry but genesis ([DIFF-1]), copied from its parent when it
    /// is added, so finding them never walks the chain, however many blocks share height 1 or
    /// the end of the launch period (review finding C-1). Kept in memory only, rebuilt on load.
    anchors: HashMap<BlockHash, Anchors>,
    /// Transactions whose witnesses the mempool verified ([POL-10]).
    sig_cache: Arc<SigCache>,
    /// Some block's data or undo data has been deleted by pruning ([CHAIN-5]).
    pruned: bool,
    /// While a loaded UTXO snapshot is not yet validated ([CHAIN-6]): the validated chainstate
    /// working its way up to the snapshot's base in the background. The fields above are then
    /// the snapshot chainstate.
    background: Option<Background>,
    /// The base of a snapshot whose background validation completed ([CHAIN-6]).
    validated_snapshot: Option<BlockHash>,
    /// Damage found in this data directory's database or block files ([CHAIN-7]).
    damage: Arc<Damage>,
    /// Recent RandomX keys of the header tree ([POW-2]).
    seeds: seeds::SeedCache,
    /// The keys last pinned in the proof-of-work engine.
    pinned: Vec<BlockHash>,
}

/// An entry's ASERT anchors ([DIFF-1]): the time of its height-1 ancestor, and its ancestor at
/// the end of the launch period (`Params::launch_until`, ADR 0013) once it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchors {
    first_time: u64,
    relaunch: Option<Anchor>,
}

fn outpoint_key(op: &OutPoint) -> Vec<u8> {
    op.encode()
}

impl Chainstate {
    /// Open the chainstate in `dir`, creating it with the genesis block if empty. Blocks stored
    /// beyond the last flushed state (after a crash) are re-connected.
    ///
    /// [CHAIN-7]: damage found while opening (redb's page checksums, a value's checksum, a panic
    /// inside redb, the start-up check of [`STARTUP_CHECK_BLOCKS`] blocks) is an error that says
    /// a reindex is needed ([`REINDEX_NEEDED`]).
    ///
    /// A reindex ([`reindex`]) that a crash interrupted while it was putting the rebuilt
    /// database in place is finished first; one interrupted while it was still building is left
    /// alone (the old state is intact) and only reported.
    ///
    /// [CHAIN-8]: blocks connected without a rule that `params` schedules at or below their height
    /// are judged again, before anything is connected.
    pub fn open(dir: &Path, params: &'static Params, config: ChainConfig) -> Result<Self> {
        reindex::finish_pending(dir)?;
        let damage = Arc::new(Damage::default());
        Self::open_with(dir, params, config, Arc::clone(&damage)).map_err(|e| {
            if damage.get().is_some() && !e.to_string().contains(REINDEX_NEEDED) {
                ChainError::Corrupt(format!("stored data is damaged: {e}; {REINDEX_NEEDED}"))
            } else {
                e
            }
        })
    }

    fn open_with(
        dir: &Path,
        params: &'static Params,
        config: ChainConfig,
        damage: Arc<Damage>,
    ) -> Result<Self> {
        let magic = params.network.magic();
        let db_path = dir.join("chain.redb");
        // [CHAIN-7]: the check reads the whole file, so it takes a while on a large chainstate
        // and a slow disk; say so before and how long it took after.
        if let Ok(m) = std::fs::metadata(&db_path) {
            tracing::info!(
                mib = m.len() >> 20,
                "checking chain.redb: redb's page checksums over the whole file"
            );
        }
        let (db, report) = ChainDb::open_with(&db_path, Arc::clone(&damage))?;
        tracing::info!(
            mib = report.checked_bytes >> 20,
            ms = u64::try_from(report.check_time.as_millis()).unwrap_or(u64::MAX),
            "chain.redb checked"
        );
        if report.repaired {
            tracing::warn!(
                "chain.redb did not pass redb's integrity check (page checksums, allocator \
                 state) and redb repaired it, back to its previous commit or with its allocator \
                 state rebuilt; blocks after that commit are connected or downloaded again"
            );
        }
        if report.migrated > 0 {
            tracing::info!(
                records = report.migrated,
                "chain.redb migrated from storage format 1 to 2: every value now carries a \
                 checksum ([CHAIN-7])"
            );
        }
        let blocks = FlatFiles::open(&dir.join("blocks"), "blk", magic, config.max_file_size)?
            .with_damage(Arc::clone(&damage));
        let undo = FlatFiles::open(&dir.join("blocks"), "rev", magic, config.max_file_size)?
            .with_damage(Arc::clone(&damage));
        let sig_cache = Arc::new(SigCache::new(config.sig_cache_entries));
        let mut cs = Self {
            params,
            config,
            db,
            blocks,
            undo,
            index: HashMap::new(),
            children: HashMap::new(),
            linked: HashSet::new(),
            candidates: BTreeSet::new(),
            active: Vec::new(),
            dirty: HashMap::new(),
            unflushed_blocks: 0,
            next_seq: 0,
            connect_failures: Vec::new(),
            events: Vec::new(),
            best_header: params.genesis_hash,
            anchors: HashMap::new(),
            sig_cache,
            pruned: false,
            background: None,
            validated_snapshot: None,
            damage,
            seeds: seeds::SeedCache::default(),
            pinned: Vec::new(),
        };
        cs.load()?;
        cs.verify_files(report.repaired)?;
        cs.verify_recent()?;
        cs.verify_recent_coins()?;
        cs.leave_failed_tip()?;
        cs.judge_again()?;
        cs.recompute_best_header();
        cs.activate_best_chain()?;
        Ok(cs)
    }

    /// The damage record of this data directory ([CHAIN-7]): set when a read finds stored data
    /// damaged (a checksum, a torn record, a panic inside redb). The node stops on it.
    pub fn damage(&self) -> &Arc<Damage> {
        &self.damage
    }

    /// [CHAIN-7]: every block and undo file the block index points into must exist. Pruning
    /// writes the index before it deletes files, so on intact data they always do. A repair by
    /// redb at open can undo that index write after the files were deleted: the index then says
    /// blocks are stored that are gone, and the node would advertise them, fail to serve them and
    /// never prune them again. Missing files are damage ([`REINDEX_NEEDED`]).
    fn verify_files(&self, repaired: bool) -> Result<()> {
        let blk: HashSet<u32> = self.blocks.files()?.into_iter().map(|(f, _)| f).collect();
        let rev: HashSet<u32> = self.undo.files()?.into_iter().map(|(f, _)| f).collect();
        let mut missing: BTreeSet<String> = BTreeSet::new();
        for e in self.index.values() {
            if let Some(p) = e.data_pos
                && !blk.contains(&p.file)
            {
                missing.insert(format!("blk{:05}.dat", p.file));
            }
            if let Some(p) = e.undo_pos
                && !rev.contains(&p.file)
            {
                missing.insert(format!("rev{:05}.dat", p.file));
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = missing.into_iter().collect();
        let why = if repaired {
            "; redb repaired chain.redb at this start, back to an earlier commit, which can be \
             from before a pruning deleted them"
        } else {
            ""
        };
        let msg = format!(
            "start-up check: the block index points into files that are not in blocks/ ({}){why}",
            list.join(", ")
        );
        self.damage.report(&msg);
        Err(ChainError::Corrupt(format!("{msg}; {REINDEX_NEEDED}")))
    }

    /// The start-up check ([CHAIN-7]): read back the newest [`STARTUP_CHECK_BLOCKS`] blocks of the
    /// active chain and the blocks of the newest records in the block and undo files. Each block
    /// must decode, have its index entry's header, and match its header's merkle roots; its undo
    /// data must decode and hold one coin per input it spends. A failure of the data is damage: the
    /// node refuses to start ([`REINDEX_NEEDED`]). A file that cannot be read (its permissions, too
    /// many open files) is a plain error naming it: nothing says the data is damaged.
    fn verify_recent(&self) -> Result<()> {
        let mut hashes: Vec<BlockHash> = self
            .active
            .iter()
            .rev()
            .take(STARTUP_CHECK_BLOCKS)
            .copied()
            .collect();
        for undo in [false, true] {
            let mut newest: Vec<(u32, u64, BlockHash)> = self
                .index
                .values()
                .filter_map(|e| {
                    let pos = if undo { e.undo_pos } else { e.data_pos };
                    pos.map(|p| (p.file, p.offset, e.hash))
                })
                .collect();
            newest.sort_unstable_by_key(|(file, offset, _)| Reverse((*file, *offset)));
            hashes.extend(
                newest
                    .into_iter()
                    .take(STARTUP_CHECK_BLOCKS)
                    .map(|(_, _, h)| h),
            );
        }
        let mut seen = HashSet::new();
        for hash in hashes {
            if !seen.insert(hash) {
                continue;
            }
            let Some(entry) = self.index.get(&hash) else {
                continue;
            };
            if let Err(e) = self.verify_stored(entry) {
                let damaged = match &e {
                    ChainError::Corrupt(_) => true,
                    ChainError::Storage(s) => s.is_damage(),
                    _ => false,
                };
                if !damaged {
                    let kind = match &e {
                        ChainError::Storage(StorageError::Io(io)) => io.kind(),
                        _ => std::io::ErrorKind::Other,
                    };
                    return Err(ChainError::Storage(StorageError::Io(std::io::Error::new(
                        kind,
                        format!(
                            "start-up check: cannot read the stored data of block {hash} \
                             (height {}): {e}",
                            entry.height
                        ),
                    ))));
                }
                let msg = format!(
                    "start-up check: the stored data of block {hash} (height {}) is damaged: {e}",
                    entry.height
                );
                self.damage.report(&msg);
                return Err(ChainError::Corrupt(format!("{msg}; {REINDEX_NEEDED}")));
            }
        }
        Ok(())
    }

    /// The start-up check of the UTXO set ([CHAIN-7]): what the newest [`STARTUP_CHECK_BLOCKS`]
    /// blocks below a set's best block created and did not spend is in the set, as they created
    /// it, and what they spent is not. A set that lacks a block's changes, or holds those of a
    /// block above its best one, is damage ([`REINDEX_NEEDED`]): the node would judge later blocks
    /// by it. Called before anything is connected, so the sets on disk are all there is.
    fn verify_recent_coins(&self) -> Result<()> {
        let mut sets = vec![(self.active_set(), self.height(), 0)];
        if let Some(s) = self.snapshot() {
            sets = vec![
                (Coins::Snapshot, self.height(), s.base_height),
                (Coins::Validated, s.validated_height, 0),
            ];
        }
        for (set, top, floor) in sets {
            if let Some((height, op)) = self.recent_coin_mismatch(set, top, floor)? {
                let msg = format!(
                    "start-up check: the UTXO set does not match the block at height {height}, \
                     which it says it includes (output {} of transaction {})",
                    op.vout, op.txid
                );
                self.damage.report(&msg);
                return Err(ChainError::Corrupt(format!("{msg}; {REINDEX_NEEDED}")));
            }
        }
        Ok(())
    }

    /// The first difference between `set` and the active chain's newest blocks at or below height
    /// `top` and above `floor`, as far as they are stored: the block's height and the output.
    fn recent_coin_mismatch(
        &self,
        set: Coins,
        top: u32,
        floor: u32,
    ) -> Result<Option<(u32, OutPoint)>> {
        // Outputs the blocks already looked at spend.
        let mut spent: HashSet<OutPoint> = HashSet::new();
        for height in (floor.saturating_add(1)..=top)
            .rev()
            .take(STARTUP_CHECK_BLOCKS)
        {
            let Some(hash) = self.block_hash(height) else {
                break;
            };
            let Some(block) = self.read_block(&hash)? else {
                break;
            };
            for tx in block.txs.iter().rev() {
                let txid = tx.txid();
                for (vout, out) in tx.outputs.iter().enumerate() {
                    if out.lock.is_unspendable() {
                        continue;
                    }
                    let op = OutPoint::new(txid, u32::try_from(vout).unwrap_or(u32::MAX));
                    let want = (!spent.contains(&op)).then(|| Coin {
                        output: out.clone(),
                        height,
                        is_coinbase: tx.is_coinbase(),
                    });
                    let found = self.db.coin_in(set, &outpoint_key(&op))?;
                    if found != want.map(|c| c.encode()) {
                        return Ok(Some((height, op)));
                    }
                }
                if tx.is_coinbase() {
                    continue;
                }
                for input in &tx.inputs {
                    let op = input.prevout;
                    if self.db.coin_in(set, &outpoint_key(&op))?.is_some() {
                        return Ok(Some((height, op)));
                    }
                    spent.insert(op);
                }
            }
        }
        Ok(None)
    }

    /// Read back one block's data and undo data and check them against its index entry.
    fn verify_stored(&self, entry: &BlockEntry) -> Result<()> {
        let block = match entry.data_pos {
            Some(pos) => {
                let bytes = self.blocks.read(pos)?;
                let block = decode::<Block>(&bytes)
                    .map_err(|e| ChainError::Corrupt(format!("the block does not decode: {e}")))?;
                if block.header != entry.header {
                    return Err(ChainError::Corrupt(
                        "the stored block has another header than its index entry".into(),
                    ));
                }
                if block.compute_merkle_root() != Some(block.header.merkle_root)
                    || block.compute_witness_root() != Some(block.header.witness_root)
                {
                    return Err(ChainError::Corrupt(
                        "the stored transactions do not match the header's merkle roots".into(),
                    ));
                }
                if entry.tx_count != 0
                    && usize::try_from(entry.tx_count).ok() != Some(block.txs.len())
                {
                    return Err(ChainError::Corrupt(format!(
                        "the stored block has {} transactions, its index entry {}",
                        block.txs.len(),
                        entry.tx_count
                    )));
                }
                Some(block)
            }
            None => None,
        };
        if let Some(pos) = entry.undo_pos {
            let undo = decode_undo(&self.undo.read(pos)?)?;
            if let Some(block) = &block {
                let inputs: usize = block
                    .txs
                    .iter()
                    .filter(|t| !t.is_coinbase())
                    .map(|t| t.inputs.len())
                    .sum();
                if undo.len() != inputs {
                    return Err(ChainError::Corrupt(format!(
                        "the undo data holds {} coins for the block's {inputs} spent inputs",
                        undo.len()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Forget everything held in memory and read it again from disk, as a restart would: the
    /// block index, the active chain (and which UTXO set it uses, [CHAIN-6]), then move to the
    /// best chain. Unflushed UTXO changes and untaken events are dropped. If the disk cannot be
    /// read, everything in memory stays as it was.
    fn reload(&mut self) -> Result<()> {
        self.reload_index()?;
        self.leave_failed_tip()?;
        self.recompute_best_header();
        self.activate_best_chain()
    }

    /// If the active chain just read from disk has a block marked invalid, move it back below that
    /// block, on disk too. The marks and the move are one transaction
    /// ([`Chainstate::invalidate_block`]); this covers a chain stored otherwise. A mark at or below
    /// the base of a snapshot being validated is background validation's to act on ([CHAIN-6]).
    fn leave_failed_tip(&mut self) -> Result<()> {
        let from = self
            .snapshot()
            .map_or(0, |s| s.base_height.saturating_add(1));
        let Some(failed) = self
            .active
            .iter()
            .filter_map(|h| self.index.get(h))
            .find(|e| e.height >= from && e.is_failed())
            .map(|e| (e.hash, e.height))
        else {
            return Ok(());
        };
        tracing::warn!(
            block = %failed.0,
            height = failed.1,
            "the stored active chain has a block marked invalid: moving back below it"
        );
        while self.is_active(&failed.0) {
            self.disconnect_tip()?;
        }
        self.write_tip(&[])?;
        self.rebuild_candidates_after_change();
        Ok(())
    }

    /// [`Chainstate::reload`] without the move to the best chain.
    fn reload_index(&mut self) -> Result<()> {
        use std::mem::take;
        let index = take(&mut self.index);
        let children = take(&mut self.children);
        let linked = take(&mut self.linked);
        let candidates = take(&mut self.candidates);
        let active = take(&mut self.active);
        let anchors = take(&mut self.anchors);
        let background = take(&mut self.background);
        let validated_snapshot = take(&mut self.validated_snapshot);
        let pruned = take(&mut self.pruned);
        let next_seq = take(&mut self.next_seq);
        if let Err(e) = self.load() {
            self.index = index;
            self.children = children;
            self.linked = linked;
            self.candidates = candidates;
            self.active = active;
            self.anchors = anchors;
            self.background = background;
            self.validated_snapshot = validated_snapshot;
            self.pruned = pruned;
            self.next_seq = next_seq;
            return Err(e);
        }
        self.dirty.clear();
        self.unflushed_blocks = 0;
        self.connect_failures.clear();
        self.events.clear();
        self.recompute_best_header();
        Ok(())
    }

    fn load(&mut self) -> Result<()> {
        let records = self.db.load_index()?;
        if records.is_empty() {
            return self.init_genesis();
        }
        // [CHAIN-6]: a loaded snapshot that is not yet validated. Its base is linked without
        // its ancestors' data, and the active chain is the snapshot chainstate.
        let snapshot = if let Some(record) = self.db.meta(META_SNAPSHOT)? {
            Some(decode_record(&record)?)
        } else {
            // A snapshot load that crashed before it was activated leaves staged coins.
            if self.db.coin_count_in(Coins::Snapshot)? > 0 {
                tracing::info!("removing the coins of an unfinished snapshot load");
                self.db.clear_snapshot_coins()?;
            }
            None
        };
        let base = snapshot.as_ref().map(|s| s.block_hash);
        self.validated_snapshot = self
            .db
            .meta(META_SNAPSHOT_VALIDATED)?
            .and_then(|b| ltr_crypto::Hash256::from_slice(&b))
            .map(BlockHash);
        let damage = &self.damage;
        let damaged = |msg: String| {
            damage.report(&msg);
            ChainError::Corrupt(msg)
        };
        let mut entries: Vec<BlockEntry> = records
            .iter()
            .map(|(k, v)| {
                let e = decode::<BlockEntry>(v).map_err(|e| damaged(format!("index: {e}")))?;
                // [CHAIN-7]: an entry is stored under its own hash.
                if k.as_slice() != e.hash.as_bytes() {
                    return Err(damaged(format!(
                        "index: the entry of block {} is stored under another key",
                        e.hash
                    )));
                }
                Ok(e)
            })
            .collect::<Result<_>>()?;
        entries.sort_by_key(|e| (e.height, e.seq));
        let genesis = entries.first().map(|e| e.hash);
        if genesis != Some(self.params.genesis_hash) {
            return Err(ChainError::Corrupt(format!(
                "data directory belongs to another network (genesis {genesis:?})"
            )));
        }
        self.index_loaded(entries, base)?;
        // Active chain: from the flushed best block back to genesis.
        let best_key = if snapshot.is_some() {
            META_SNAPSHOT_BEST_BLOCK
        } else {
            META_BEST_BLOCK
        };
        let best = self
            .db
            .meta(best_key)?
            .and_then(|b| ltr_crypto::Hash256::from_slice(&b))
            .map(BlockHash)
            .ok_or_else(|| {
                self.damage.report("the best-block marker is missing");
                ChainError::Corrupt("missing best block".into())
            })?;
        let mut cursor = Some(best);
        let mut chain = Vec::new();
        while let Some(h) = cursor {
            let e = self.index.get(&h).ok_or_else(|| {
                self.damage
                    .report(&format!("the best chain has no index entry for {h}"));
                ChainError::Corrupt(format!("best chain gap at {h}"))
            })?;
            chain.push(h);
            cursor = (e.height > 0).then_some(e.header.prev_hash);
        }
        chain.reverse();
        self.active = chain;
        if let Some(data) = snapshot {
            self.background = Some(self.load_background(data)?);
        }
        self.rebuild_candidates();
        Ok(())
    }

    /// Put the entries read from disk, parents before children, in the maps in memory. `base` is
    /// that of a snapshot being validated: linked without its ancestors' data.
    fn index_loaded(&mut self, entries: Vec<BlockEntry>, base: Option<BlockHash>) -> Result<()> {
        // What an entry derives from its parent is computed again, parents first.
        let mut repaired = Vec::new();
        for mut e in entries {
            if let Some(parent) = self.index.get(&e.header.prev_hash)
                && e.height > 0
            {
                let right = self.rederived(&e, parent);
                if right != e {
                    repaired.push(right.clone());
                    e = right;
                }
            }
            self.next_seq = self.next_seq.max(e.seq + 1);
            if e.height > 0 {
                self.children
                    .entry(e.header.prev_hash)
                    .or_default()
                    .push(e.hash);
            }
            let linked = !e.is_failed()
                && ((e.has_data() && (e.height == 0 || self.linked.contains(&e.header.prev_hash)))
                    || base == Some(e.hash));
            if linked {
                self.linked.insert(e.hash);
            }
            self.pruned |= e.is_pruned();
            self.insert_entry(e);
        }
        if !repaired.is_empty() {
            tracing::info!(
                entries = repaired.len(),
                "block index: chain work or failure marks put right"
            );
            self.persist_all(&repaired)?;
        }
        Ok(())
    }

    fn init_genesis(&mut self) -> Result<()> {
        let g = &self.params.genesis;
        let pos = self.blocks.append(&g.encode())?;
        let target =
            target_from_compact(g.header.bits).map_err(|e| ChainError::Corrupt(e.to_string()))?;
        let entry = BlockEntry {
            hash: self.params.genesis_hash,
            header: g.header,
            height: 0,
            chainwork: block_work(target),
            status: HAVE_DATA | VALID,
            seq: 0,
            tx_count: 1,
            data_pos: Some(pos),
            undo_pos: None,
        };
        // The best-block marker first: a stop between the two leaves an empty index, and the next
        // start begins again.
        self.write_coins(Coins::Validated, &[], &self.params.genesis_hash)?;
        self.persist(&entry)?;
        self.linked.insert(entry.hash);
        self.active = vec![entry.hash];
        self.index.insert(entry.hash, entry);
        self.next_seq = 1;
        self.rebuild_candidates();
        Ok(())
    }

    fn persist(&self, e: &BlockEntry) -> Result<()> {
        self.write_index(&[(e.hash.as_bytes(), &e.encode())])
    }

    /// Write `entries` in one transaction: all of them or none.
    fn persist_all(&self, entries: &[BlockEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let encoded: Vec<Vec<u8>> = entries.iter().map(Encode::encode).collect();
        self.write_index(&index_records(entries, &encoded))
    }

    fn rebuild_candidates(&mut self) {
        let tip_work = self.tip().chainwork;
        self.candidates = self
            .linked
            .iter()
            .filter_map(|h| self.index.get(h))
            .filter(|e| !e.is_failed() && e.chainwork >= tip_work)
            .map(|e| (Reverse(e.chainwork), e.seq, e.hash))
            .collect();
    }

    // -----------------------------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------------------------

    /// Take the active-chain changes since the last call (connects and disconnects, in order).
    pub fn take_events(&mut self) -> Vec<ChainEvent> {
        std::mem::take(&mut self.events)
    }

    /// Give back events of [`Chainstate::take_events`] that could not be handled yet: the next
    /// call returns them first. Pruning keeps their blocks meanwhile ([CHAIN-5]).
    pub fn return_events(&mut self, mut events: Vec<ChainEvent>) {
        events.append(&mut self.events);
        self.events = events;
    }

    /// The signature cache shared with the mempool ([POL-10]).
    pub fn sig_cache(&self) -> &SigCache {
        &self.sig_cache
    }

    /// [`Chainstate::sig_cache`] for use without holding the chainstate.
    pub fn shared_sig_cache(&self) -> Arc<SigCache> {
        Arc::clone(&self.sig_cache)
    }

    /// Consensus parameters.
    pub fn params(&self) -> &'static Params {
        self.params
    }

    /// The active tip.
    pub fn tip(&self) -> &BlockEntry {
        self.active
            .last()
            .and_then(|h| self.index.get(h))
            .unwrap_or_else(|| unreachable!("the active chain always contains genesis"))
    }

    /// Height of the active tip.
    pub fn height(&self) -> u32 {
        self.tip().height
    }

    /// Hash of the active-chain block at `height`.
    pub fn block_hash(&self, height: u32) -> Option<BlockHash> {
        self.active.get(height as usize).copied()
    }

    /// Index entry for `hash`.
    pub fn entry(&self, hash: &BlockHash) -> Option<&BlockEntry> {
        self.index.get(hash)
    }

    /// True if `hash` is on the active chain.
    pub fn is_active(&self, hash: &BlockHash) -> bool {
        self.index
            .get(hash)
            .is_some_and(|e| self.block_hash(e.height) == Some(*hash))
    }

    /// Read a stored block.
    pub fn read_block(&self, hash: &BlockHash) -> Result<Option<Block>> {
        let Some(pos) = self.index.get(hash).and_then(|e| e.data_pos) else {
            return Ok(None);
        };
        #[cfg(test)]
        fault::before(fault::Op::Open)?;
        let bytes = self.blocks.read(pos)?;
        decode::<Block>(&bytes)
            .map(Some)
            .map_err(|e| ChainError::Corrupt(format!("block {hash}: {e}")))
    }

    /// The coins block `hash` spent, in input order, if it is connected or was ([P2P-20] needs
    /// their locks). `None` for a block never connected, and for genesis.
    pub fn read_undo(&self, hash: &BlockHash) -> Result<Option<Vec<Coin>>> {
        let Some(pos) = self.index.get(hash).and_then(|e| e.undo_pos) else {
            return Ok(None);
        };
        #[cfg(test)]
        fault::before(fault::Op::Open)?;
        decode_undo(&self.undo.read(pos)?).map(Some)
    }

    /// The unspent coin at `op`, if any.
    pub fn coin(&self, op: &OutPoint) -> Result<Option<Coin>> {
        if let Some(c) = self.dirty.get(op) {
            return Ok(c.clone());
        }
        match self.db.coin_in(self.active_set(), &outpoint_key(op))? {
            Some(bytes) => decode::<Coin>(&bytes)
                .map(Some)
                .map_err(|e| ChainError::Corrupt(format!("coin: {e}"))),
            None => Ok(None),
        }
    }

    /// Median time past of `hash` (it and up to 10 ancestors).
    pub fn median_time_past(&self, hash: &BlockHash) -> u64 {
        let mut times = Vec::with_capacity(ltr_consensus::params::MTP_WINDOW);
        let mut cursor = self.index.get(hash);
        while let Some(e) = cursor {
            times.push(e.header.time);
            if times.len() == ltr_consensus::params::MTP_WINDOW || e.height == 0 {
                break;
            }
            cursor = self.index.get(&e.header.prev_hash);
        }
        times.reverse();
        median_time_past(&times)
    }

    /// The `bits` a block on top of the active tip must have.
    pub fn next_bits(&self) -> u32 {
        self.bits_after(self.tip())
    }

    /// The `bits` a child of `parent` must have ([DIFF-1]).
    pub fn bits_after(&self, parent: &BlockEntry) -> u32 {
        next_bits(
            self.params,
            parent.height,
            parent.header.time,
            self.asert_anchor(parent),
        )
    }

    /// The block ASERT measures from for a child of `parent` ([DIFF-1]): its height-1 ancestor,
    /// or the block at the end of the launch period once the chain has passed it.
    pub(crate) fn asert_anchor(&self, parent: &BlockEntry) -> Anchor {
        let first = Anchor {
            time: self.anchor_time(parent),
            bits: self.params.genesis.header.bits,
        };
        let height = self.params.asert_anchor_height(parent.height);
        if parent.height == 0 || height == 1 {
            return first;
        }
        let relaunch = match self.anchors.get(&parent.hash) {
            Some(a) => a.relaunch,
            // Not an entry of the index: found the long way.
            None => self.ancestor(&parent.hash, height).map(|e| Anchor {
                time: e.header.time,
                bits: e.header.bits,
            }),
        };
        relaunch.unwrap_or(first)
    }

    /// The time of `entry`'s height-1 ancestor (0 for genesis).
    fn anchor_time(&self, entry: &BlockEntry) -> u64 {
        if entry.height == 0 {
            return 0;
        }
        match self.anchors.get(&entry.hash) {
            Some(a) => a.first_time,
            None => self.ancestor(&entry.hash, 1).map_or(0, |a| a.header.time),
        }
    }

    /// Add an entry to the block index, with its ASERT anchors: its own for a block at height 1
    /// or at the end of the launch period, otherwise its parent's.
    fn insert_entry(&mut self, entry: BlockEntry) {
        if entry.height > 0 {
            let parent = self.anchors.get(&entry.header.prev_hash).copied();
            let own = Anchor {
                time: entry.header.time,
                bits: entry.header.bits,
            };
            let end = self.params.launch_until;
            let anchors = Anchors {
                first_time: if entry.height == 1 {
                    own.time
                } else {
                    parent.map_or(0, |a| a.first_time)
                },
                relaunch: if end > 0 && entry.height == end {
                    Some(own)
                } else {
                    parent.and_then(|a| a.relaunch)
                },
            };
            self.anchors.insert(entry.hash, anchors);
        }
        self.index.insert(entry.hash, entry);
    }

    /// Every unspent coin (writes the cache to disk first). For tests and diagnostics.
    pub fn utxo_snapshot(&mut self) -> Result<Vec<(OutPoint, Coin)>> {
        self.flush()?;
        self.db
            .all_coins_in(self.active_set())?
            .into_iter()
            .map(|(k, v)| {
                let op = decode::<OutPoint>(&k).map_err(|e| ChainError::Corrupt(e.to_string()))?;
                let coin = decode::<Coin>(&v).map_err(|e| ChainError::Corrupt(e.to_string()))?;
                Ok((op, coin))
            })
            .collect()
    }

    /// A summary of the UTXO set that two nodes on the same tip must agree on exactly
    /// (`gettxoutsetinfo`). Writes the cache to disk first, then reads every coin once.
    pub fn utxo_set_info(&mut self) -> Result<UtxoSetInfo> {
        self.flush()?;
        let mut hasher = ltr_crypto::hash::Sha256Writer::new();
        let (mut txouts, mut total) = (0_u64, 0_u128);
        self.db.for_each_coin_in(self.active_set(), |k, v| {
            let coin = decode::<Coin>(v).map_err(|e| StorageError::Corrupt(e.to_string()))?;
            txouts += 1;
            total += u128::from(coin.output.value.units());
            hasher.update(k);
            hasher.update(v);
            Ok(())
        })?;
        let tip = self.tip();
        Ok(UtxoSetInfo {
            height: tip.height,
            best_block: tip.hash,
            txouts,
            total_units: total,
            hash: hasher.finalize(),
        })
    }

    // -----------------------------------------------------------------------------------------
    // Accepting blocks
    // -----------------------------------------------------------------------------------------

    /// Validate and store `block`, then move to the best chain. `now` is the local adjusted time
    /// in Unix seconds ([BLK-8]).
    pub fn process_block(&mut self, block: &Block, now: u64) -> Result<BlockOutcome> {
        self.accept_block(block, now, None)
    }

    /// [`Chainstate::process_block`]; with `stored`, the block is already in the block files at
    /// that position (a reindex reads it from there) and is not appended again.
    fn accept_block(
        &mut self,
        block: &Block,
        now: u64,
        stored: Option<FilePos>,
    ) -> Result<BlockOutcome> {
        let hash = block.hash();
        let known = self.index.get(&hash).map(|e| (e.is_failed(), e.has_data()));
        if let Some((failed, data)) = known
            && (failed || data)
        {
            // A call that failed on its way to the best chain (out of file handles, say) left a
            // better chain than the active one: the move goes on now.
            if self.better_candidate() {
                self.connect_failures.clear();
                self.activate_best_chain()?;
                if !failed && self.block_outcome(&hash)? == BlockOutcome::NewTip {
                    return Ok(BlockOutcome::NewTip);
                }
            }
            return if failed {
                Err(ChainError::KnownInvalid(hash))
            } else {
                Ok(BlockOutcome::AlreadyHave)
            };
        }
        let parent_hash = block.header.prev_hash;
        let Some(parent) = self.index.get(&parent_hash).cloned() else {
            // Context-free checks first so garbage is rejected as such, not as an orphan.
            check_block(block, self.params).map_err(ChainError::Invalid)?;
            return Err(ChainError::Orphan {
                block: hash,
                parent: parent_hash,
            });
        };

        let height = parent.height + 1;
        let ctx = HeaderContext {
            height,
            expected_bits: self.bits_after(&parent),
            parent_mtp: self.median_time_past(&parent_hash),
        };
        // [POW-3] once per header: a header already in the index passed it when it was stored. Otherwise the cheap
        // header checks come first, and a block is stored as failed only once its proof of work has passed.
        let header_known = self.index.contains_key(&hash);
        if !header_known {
            let cheap = check_header_contextual(&block.header, &ctx, now);
            if let Err(e) = &cheap
                && !e.is_permanent()
            {
                return Err(ChainError::Invalid(e.clone()));
            }
            self.check_header_pow(&block.header, &parent)
                .map_err(ChainError::Invalid)?;
            if let Err(e) = cheap {
                self.store_failed(&block.header, &parent, FAILED)?;
                return Err(ChainError::Invalid(e));
            }
        }
        if let Err(e) = check_block(block, self.params) {
            if !e.is_mutation() {
                self.store_failed(&block.header, &parent, FAILED)?;
            }
            return Err(ChainError::Invalid(e));
        }
        if parent.is_failed() {
            self.store_failed(&block.header, &parent, FAILED_CHILD)?;
            return Err(ChainError::InvalidAncestor(hash));
        }
        let contextual = check_header_contextual(&block.header, &ctx, now)
            .and_then(|()| check_block_contextual(block, &ctx));
        if let Err(e) = contextual {
            if e.is_permanent() {
                self.store_failed(&block.header, &parent, FAILED)?;
            }
            return Err(ChainError::Invalid(e));
        }

        let pos = match stored {
            Some(pos) => pos,
            None => self.append_block(block)?,
        };
        let target = target_from_compact(block.header.bits)
            .map_err(|e| ChainError::Invalid(ConsensusError::BadBits(e)))?;
        // [CHAIN-6]: a block of a snapshot chainstate's active chain (at or below its base)
        // arriving for background validation keeps its place in chain selection.
        let (seq, kept) = match self.index.get(&hash) {
            Some(e) if self.is_active(&hash) => (e.seq, e.status),
            _ => (self.take_seq(), 0),
        };
        let entry = BlockEntry {
            hash,
            header: block.header,
            height,
            chainwork: parent.chainwork + block_work(target),
            status: HAVE_DATA | kept,
            seq,
            tx_count: u32::try_from(block.txs.len()).unwrap_or(u32::MAX),
            data_pos: Some(pos),
            undo_pos: None,
        };
        self.persist(&entry)?;
        let known_header = self.index.contains_key(&hash);
        if !known_header {
            self.children.entry(parent_hash).or_default().push(hash);
        }
        self.note_header(&entry);
        self.insert_entry(entry);
        self.link(hash);
        self.connect_failures.clear();
        self.activate_best_chain()?;
        self.block_outcome(&hash)
    }

    /// What became of the stored block `hash` in the move to the best chain just made. A block
    /// can pass every check before it is stored and still fail when connected (inputs, fees,
    /// signatures): the caller is told, as it may need to penalise the sender.
    fn block_outcome(&self, hash: &BlockHash) -> Result<BlockOutcome> {
        if let Some((_, e)) = self.connect_failures.iter().find(|(h, _)| h == hash) {
            return Err(ChainError::Invalid(e.clone()));
        }
        if self.index.get(hash).is_some_and(BlockEntry::is_failed) {
            return Err(ChainError::InvalidAncestor(*hash));
        }
        Ok(if self.tip().hash == *hash {
            BlockOutcome::NewTip
        } else {
            BlockOutcome::Stored
        })
    }

    /// The blocks that failed when connected during the last [`Chainstate::process_block`], in
    /// the order they were tried, with the rule each broke. When that call returned
    /// [`ChainError::InvalidAncestor`], the block that made its chain the best was fine itself:
    /// the rule its chain broke is here.
    pub fn connect_failures(&self) -> &[(BlockHash, ConsensusError)] {
        &self.connect_failures
    }

    fn take_seq(&mut self) -> u64 {
        let s = self.next_seq;
        self.next_seq += 1;
        s
    }

    /// Record an invalid block's header so it is never downloaded or processed again.
    fn store_failed(
        &mut self,
        header: &BlockHeader,
        parent: &BlockEntry,
        status: u8,
    ) -> Result<()> {
        let hash = header.hash();
        if self.index.contains_key(&hash) {
            // Known as a header: just mark it (and its descendants) failed.
            self.mark_failed_from(hash, status)?;
            self.recompute_best_header();
            return Ok(());
        }
        let entry = BlockEntry {
            hash,
            header: *header,
            height: parent.height + 1,
            chainwork: self.claimed_chain_work(header).unwrap_or(parent.chainwork),
            status,
            seq: self.take_seq(),
            tx_count: 0,
            data_pos: None,
            undo_pos: None,
        };
        self.persist(&entry)?;
        self.children.entry(parent.hash).or_default().push(hash);
        self.insert_entry(entry);
        Ok(())
    }

    /// Mark `hash` linked if its parent is, and then any stored descendants waiting on it.
    fn link(&mut self, hash: BlockHash) {
        let mut queue = VecDeque::from([hash]);
        while let Some(h) = queue.pop_front() {
            let Some(e) = self.index.get(&h) else {
                continue;
            };
            let parent_linked = e.height == 0 || self.linked.contains(&e.header.prev_hash);
            if !e.has_data() || e.is_failed() || !parent_linked || self.linked.contains(&h) {
                continue;
            }
            self.linked.insert(h);
            if e.chainwork >= self.tip().chainwork {
                self.candidates.insert((Reverse(e.chainwork), e.seq, h));
            }
            if let Some(kids) = self.children.get(&h) {
                queue.extend(kids.iter().copied());
            }
        }
    }

    /// Mark `hash` invalid and all its descendants as having an invalid ancestor.
    fn mark_failed(&mut self, hash: BlockHash) -> Result<()> {
        self.mark_failed_from(hash, FAILED)?;
        self.recompute_best_header();
        Ok(())
    }

    /// Add `flag` to `hash`, and [`FAILED_CHILD`] to its descendants: written in one transaction,
    /// then applied in memory, so a failed write marks nothing.
    fn mark_failed_from(&mut self, hash: BlockHash, flag: u8) -> Result<()> {
        let marked = self.failed_marks(hash, flag);
        self.persist_all(&marked)?;
        self.apply_failed_marks(marked);
        Ok(())
    }

    /// The entries of `hash` with `flag` and of its descendants with [`FAILED_CHILD`].
    fn failed_marks(&self, hash: BlockHash, flag: u8) -> Vec<BlockEntry> {
        let mut marked = Vec::new();
        let mut queue = VecDeque::from([(hash, flag)]);
        while let Some((h, flag)) = queue.pop_front() {
            if let Some(e) = self.index.get(&h) {
                let mut e = e.clone();
                e.status |= flag;
                marked.push(e);
            }
            if let Some(kids) = self.children.get(&h) {
                queue.extend(kids.iter().map(|k| (*k, FAILED_CHILD)));
            }
        }
        marked
    }

    fn apply_failed_marks(&mut self, marked: Vec<BlockEntry>) {
        for e in marked {
            self.candidates
                .remove(&(Reverse(e.chainwork), e.seq, e.hash));
            self.linked.remove(&e.hash);
            self.index.insert(e.hash, e);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Chain selection
    // -----------------------------------------------------------------------------------------

    /// Whether a stored chain is better than the active one ([CHAIN-1]). After a completed
    /// [`Chainstate::activate_best_chain`] none is.
    fn better_candidate(&self) -> bool {
        let tip = self.tip();
        self.candidates
            .iter()
            .next()
            .is_some_and(|(Reverse(work), seq, _)| {
                *work > tip.chainwork || (*work == tip.chainwork && *seq < tip.seq)
            })
    }

    /// Move the active chain to the valid chain with the most work ([CHAIN-1]).
    ///
    /// If a storage call fails on the way, the active chain ends where it had got to, the UTXO
    /// set in memory is that chain's, and the next call goes on from there.
    ///
    /// A chain that can only be reached through pruned blocks ([CHAIN-5]) is refused before
    /// anything is disconnected: it leaves the candidates, the active chain stays as it was, and
    /// the call returns [`ChainError::Pruned`] once the other candidates have been tried.
    pub fn activate_best_chain(&mut self) -> Result<()> {
        let mut refused: Option<BlockHash> = None;
        while let Some(&(Reverse(work), seq, best)) = self.candidates.iter().next() {
            let tip = self.tip();
            // [CHAIN-1]: more work wins, and equal work goes to the block seen first. The tip is
            // normally the first seen of its work; after a failed reorg it can be a later block
            // than the tip the node left, which then wins again.
            let better = work > tip.chainwork || (work == tip.chainwork && seq < tip.seq);
            if best == tip.hash || !better {
                break;
            }
            // Path from the fork point (exclusive) to `best`.
            let mut path = Vec::new();
            let mut cursor = best;
            while !self.is_active(&cursor) {
                path.push(cursor);
                let e = self
                    .index
                    .get(&cursor)
                    .ok_or_else(|| ChainError::Corrupt("path gap".into()))?;
                cursor = e.header.prev_hash;
            }
            let fork = cursor;
            if let Some(base) = self.below_snapshot_base(&fork) {
                tracing::error!(
                    candidate = %best,
                    fork = %fork,
                    snapshot_base = %base,
                    "refusing a reorganisation below the UTXO snapshot's base"
                );
                self.candidates.remove(&(Reverse(work), seq, best));
                refused.get_or_insert(base);
                continue;
            }
            if let Some(pruned) = self.pruned_between(&fork, &path) {
                tracing::error!(
                    candidate = %best,
                    fork = %fork,
                    pruned = %pruned,
                    "refusing a reorganisation through pruned blocks"
                );
                self.candidates.remove(&(Reverse(work), seq, best));
                refused.get_or_insert(pruned);
                continue;
            }
            while self.tip().hash != fork {
                self.disconnect_tip()?;
            }
            for h in path.into_iter().rev() {
                match self.connect(h) {
                    Ok(()) => {}
                    Err(ChainError::Invalid(e)) => {
                        // [CHAIN-7]: never a verdict from a lookup damage sent astray.
                        self.verify_coin_verdict(self.active_set(), &e, &self.dirty)?;
                        tracing::warn!(block = %h, error = %e, "invalid block while activating best chain");
                        self.mark_failed(h)?;
                        self.connect_failures.push((h, e));
                        break;
                    }
                    Err(other) => return Err(other),
                }
            }
        }
        // Drop candidates that can no longer win.
        let tip_work = self.tip().chainwork;
        self.candidates.retain(|(Reverse(w), _, _)| *w >= tip_work);
        if self.unflushed_blocks >= self.config.flush_every_blocks {
            self.flush()?;
        }
        self.pin_tip_keys();
        refused.map_or(Ok(()), |h| Err(ChainError::Pruned(h)))
    }

    /// The first pruned block among those a move to `path` (fork point excluded, tip first)
    /// would disconnect (the active blocks above `fork`) or connect ([CHAIN-5]).
    fn pruned_between(&self, fork: &BlockHash, path: &[BlockHash]) -> Option<BlockHash> {
        let above = self
            .index
            .get(fork)
            .map_or(0, |e| e.height as usize)
            .saturating_add(1);
        self.active
            .get(above..)
            .unwrap_or_default()
            .iter()
            .chain(path)
            .find(|h| self.index.get(h).is_some_and(BlockEntry::is_pruned))
            .copied()
    }

    /// Write the UTXO cache and the best-block marker to disk atomically.
    ///
    /// The pending changes are kept until the write has succeeded: the UTXO set in memory is the
    /// tip's whether it did or not, and a later flush writes all of them. (A write reported as
    /// failed can still have reached the disk; writing the same changes again gives the same set.)
    pub fn flush(&mut self) -> Result<()> {
        self.write_tip(&[])?;
        self.flush_background()?;
        if self.config.prune_target > 0 {
            self.prune()?;
        }
        Ok(())
    }

    /// Write the pending UTXO changes, the best-block marker and the index entries `entries` in one
    /// transaction. The entries in memory are the caller's to change once it has succeeded.
    fn write_tip(&mut self, entries: &[BlockEntry]) -> Result<()> {
        let changes: Vec<_> = self
            .dirty
            .iter()
            .map(|(op, coin)| (outpoint_key(op), coin.as_ref().map(Encode::encode)))
            .collect();
        let tip = self.tip().hash;
        let encoded: Vec<Vec<u8>> = entries.iter().map(Encode::encode).collect();
        let records = index_records(entries, &encoded);
        let set = self.active_set();
        self.commit(|db| db.write_coins_and_index(set, &changes, tip.as_bytes(), &records))?;
        self.dirty.clear();
        self.unflushed_blocks = 0;
        Ok(())
    }

    /// True when this node prunes old blocks ([CHAIN-5]).
    pub fn is_pruning(&self) -> bool {
        self.config.prune_target > 0
    }

    /// The size block and undo files are pruned to, in bytes; 0 when pruning is off ([CHAIN-5]).
    pub fn prune_target(&self) -> u64 {
        self.config.prune_target
    }

    /// True once pruning has deleted any block's data or undo data, in this run or an earlier
    /// one ([CHAIN-5]), and while a UTXO snapshot's blocks below its base are not all validated
    /// ([CHAIN-6]). Such a node cannot serve or re-read every block, even with pruning off.
    pub fn has_pruned(&self) -> bool {
        self.pruned || self.background.is_some()
    }

    /// Once pruning has deleted any active block ([CHAIN-5]): the height from which every
    /// active block up to the tip is still stored with its undo data. `None` while nothing on the
    /// active chain is pruned.
    ///
    /// While a UTXO snapshot is being validated ([CHAIN-6]) it is at least the height above the
    /// snapshot's base: the snapshot chainstate stores no block at or below its base.
    pub fn prune_height(&self) -> Option<u32> {
        let last_pruned = self
            .active
            .iter()
            .rposition(|h| self.index.get(h).is_some_and(BlockEntry::is_pruned))
            .map(|i| u32::try_from(i.saturating_add(1)).unwrap_or(u32::MAX));
        let above_base = self
            .background
            .as_ref()
            .map(|b| b.data.height.saturating_add(1));
        last_pruned.max(above_base)
    }

    /// Bytes of block and undo files on disk.
    pub fn block_files_size(&self) -> Result<u64> {
        let blk = self.blocks.files()?;
        let rev = self.undo.files()?;
        Ok(blk.iter().chain(&rev).map(|(_, n)| n).sum())
    }

    /// [CHAIN-5]: while the block and undo files take more than the target, delete the oldest
    /// files whose every block is more than `prune_keep` below the tip, on any branch. The index
    /// is updated (positions cleared, [`PRUNED`] set) and written before any file is deleted,
    /// so a crash in between leaves only unused files behind. If that write fails, nothing is
    /// marked pruned and no file is deleted. Called by [`Chainstate::flush`]
    /// after the UTXO set is written, so no block that a restart would reconnect is deleted.
    fn prune(&mut self) -> Result<()> {
        let mut files: Vec<(u32, bool, u64)> = Vec::new();
        let (blk_tail, rev_tail) = (self.blocks.tail_file()?, self.undo.tail_file()?);
        for (f, n) in self.blocks.files()? {
            files.push((f, false, n));
        }
        for (f, n) in self.undo.files()? {
            files.push((f, true, n));
        }
        let mut total: u64 = files.iter().map(|(_, _, n)| n).sum();
        if total <= self.config.prune_target {
            return Ok(());
        }
        let mut limit = self.height().saturating_sub(self.config.prune_keep);
        // [CHAIN-6]: blocks the background validation has not reached yet stay.
        if let Some(bg) = &self.background {
            limit = limit.min(bg.height.saturating_add(1));
        }
        // Blocks in events the caller has not taken yet are read when it does (the node updates
        // the mempool from them), so they stay.
        for ev in &self.events {
            let (ChainEvent::Connected(h) | ChainEvent::Disconnected(h)) = ev;
            if let Some(e) = self.index.get(h) {
                limit = limit.min(e.height);
            }
        }
        // The highest block in each file.
        let mut highest: HashMap<(u32, bool), u32> = HashMap::new();
        for e in self.index.values() {
            for (pos, undo) in [(e.data_pos, false), (e.undo_pos, true)] {
                if let Some(p) = pos {
                    let h = highest.entry((p.file, undo)).or_insert(0);
                    *h = (*h).max(e.height);
                }
            }
        }
        files.sort_by_key(|(f, undo, _)| (*f, *undo));
        let mut doomed: HashSet<(u32, bool)> = HashSet::new();
        for (f, undo, n) in files {
            if total <= self.config.prune_target {
                break;
            }
            let tail = if undo { rev_tail } else { blk_tail };
            let old = highest.get(&(f, undo)).is_none_or(|h| *h < limit);
            if f < tail && old {
                doomed.insert((f, undo));
                total = total.saturating_sub(n);
            }
        }
        if doomed.is_empty() {
            return Ok(());
        }
        // The new entries are built on copies: the index in memory changes only once the disk
        // has it, so a failed write leaves both saying the blocks are stored.
        let mut changed: Vec<BlockEntry> = Vec::new();
        for e in self.index.values() {
            let data_pos = e.data_pos.filter(|p| !doomed.contains(&(p.file, false)));
            let undo_pos = e.undo_pos.filter(|p| !doomed.contains(&(p.file, true)));
            if data_pos != e.data_pos || undo_pos != e.undo_pos {
                let mut n = e.clone();
                n.data_pos = data_pos;
                n.undo_pos = undo_pos;
                n.status |= PRUNED;
                changed.push(n);
            }
        }
        self.persist_all(&changed)?;
        let blocks = changed.len();
        for e in changed {
            self.index.insert(e.hash, e);
        }
        self.pruned = true;
        // Nothing points into these files any more. One that cannot be deleted now (another
        // program holds it open, say) is harmless, and the next prune tries again.
        for (f, undo) in &doomed {
            let removed = if *undo {
                self.undo.remove(*f)
            } else {
                self.blocks.remove(*f)
            };
            if let Err(e) = removed {
                tracing::warn!(file = *f, undo = *undo, error = %e, "cannot delete a pruned block file");
            }
        }
        tracing::info!(
            files = doomed.len(),
            blocks,
            below = limit,
            "pruned old block files"
        );
        Ok(())
    }

    /// Write block-index records in one transaction. Unit tests can make it fail.
    fn write_index(&self, records: &[(&[u8], &[u8])]) -> Result<()> {
        #[cfg(test)]
        if tests::FAIL_INDEX_WRITE.with(std::cell::Cell::get) {
            return Err(ChainError::Storage(StorageError::Io(
                std::io::Error::other("index write failed (test)"),
            )));
        }
        self.commit(|db| db.put_index(records))
    }

    /// Every write to the chain database while it runs goes through here: one transaction. Unit
    /// tests can make it fail.
    fn commit(&self, write: impl FnOnce(&ChainDb) -> ltr_storage::Result<()>) -> Result<()> {
        #[cfg(test)]
        fault::before(fault::Op::Write)?;
        write(&self.db)?;
        #[cfg(test)]
        fault::after()?;
        Ok(())
    }

    /// Write UTXO changes and the best-block marker of `set` in one transaction.
    fn write_coins(&self, set: Coins, changes: &[CoinChange], best: &BlockHash) -> Result<()> {
        self.commit(|db| db.write_coins_in(set, changes, best.as_bytes()))
    }

    /// Append a block to the block files. Unit tests can make it fail.
    fn append_block(&self, block: &Block) -> Result<FilePos> {
        #[cfg(test)]
        fault::before(fault::Op::Open)?;
        #[cfg(test)]
        fault::before(fault::Op::Write)?;
        Ok(self.blocks.append(&block.encode())?)
    }

    /// Append a block's undo data to the undo files. Unit tests can make it fail.
    fn append_undo(&self, undo: &[Coin]) -> Result<FilePos> {
        #[cfg(test)]
        fault::before(fault::Op::Open)?;
        #[cfg(test)]
        fault::before(fault::Op::Write)?;
        Ok(self.undo.append(&encode_undo(undo))?)
    }

    // -----------------------------------------------------------------------------------------
    // Connect / disconnect
    // -----------------------------------------------------------------------------------------

    /// Connect the stored block `hash` on the tip. Everything that can fail comes first (reading
    /// the block, checking it, its undo data, its index entry); only then do the UTXO set and the
    /// active chain in memory change, together.
    fn connect(&mut self, hash: BlockHash) -> Result<()> {
        if self.index.get(&hash).is_some_and(BlockEntry::is_pruned) {
            return Err(ChainError::Pruned(hash));
        }
        let block = self
            .read_block(&hash)?
            .ok_or_else(|| ChainError::Corrupt(format!("no data for {hash}")))?;
        let mut entry = self
            .index
            .get(&hash)
            .cloned()
            .ok_or_else(|| ChainError::Corrupt("no entry".into()))?;
        if entry.header.prev_hash != self.tip().hash {
            return Err(ChainError::Corrupt(
                "connect: block does not extend the tip".into(),
            ));
        }
        let (changes, undo) = self.connect_block(&block, entry.height)?;
        entry.undo_pos = Some(self.append_undo(&undo)?);
        entry.status |= VALID | self.judged_mark(entry.height);
        self.persist(&entry)?;
        self.index.insert(hash, entry);
        self.dirty.extend(changes);
        self.active.push(hash);
        self.unflushed_blocks += 1;
        self.events.push(ChainEvent::Connected(hash));
        Ok(())
    }

    /// [CHAIN-7]: a block found invalid because a coin was absent (or present) is marked failed
    /// for good, so first check that the database's answer can be trusted
    /// ([`ChainDb::verify_coin_lookup`], a full read of the set): redb checks its page checksums
    /// only at open, and a lookup that a damaged key or branch page sends astray finds nothing,
    /// without any value checksum seeing it. Damage is then an error that stops the node, not a
    /// verdict on the block. An outpoint in `unflushed` (the set's changes not yet written) was
    /// not read from disk. The cost is paid only for such blocks, which must carry valid
    /// proof of work to be connected at all.
    pub(crate) fn verify_coin_verdict(
        &self,
        set: Coins,
        e: &ConsensusError,
        unflushed: &HashMap<OutPoint, Option<Coin>>,
    ) -> Result<()> {
        let (ConsensusError::MissingInput(op) | ConsensusError::OutputOverwrite(op)) = e else {
            return Ok(());
        };
        if unflushed.contains_key(op) {
            return Ok(());
        }
        self.db.verify_coin_lookup(set, &outpoint_key(op))?;
        Ok(())
    }

    /// Check a block against the UTXO set ([BLK-9]–[BLK-13]) and compute its UTXO changes and undo
    /// data, without applying anything.
    #[allow(clippy::type_complexity)]
    fn connect_block(
        &self,
        block: &Block,
        height: u32,
    ) -> Result<(HashMap<OutPoint, Option<Coin>>, Vec<Coin>)> {
        self.connect_block_on(block, height, &self.tip().hash, &|op| self.coin(op))
    }

    /// [`Chainstate::connect_block`] on the UTXO set `coins` whose best block is `parent` (the
    /// background validation of a snapshot, [CHAIN-6], uses its own set). `parent` must be on
    /// the active chain: lock times read the active chain's blocks below it.
    #[allow(clippy::type_complexity)]
    pub(crate) fn connect_block_on(
        &self,
        block: &Block,
        height: u32,
        parent: &BlockHash,
        coins: &dyn Fn(&OutPoint) -> Result<Option<Coin>>,
    ) -> Result<(HashMap<OutPoint, Option<Coin>>, Vec<Coin>)> {
        let parent_mtp = self.median_time_past(parent);
        let mut view: HashMap<OutPoint, Option<Coin>> = HashMap::new();
        let get = |view: &HashMap<OutPoint, Option<Coin>>, op: &OutPoint| -> Result<Option<Coin>> {
            match view.get(op) {
                Some(c) => Ok(c.clone()),
                None => coins(op),
            }
        };
        let mut undo = Vec::new();
        let mut fees = Amount::ZERO;
        let mut to_verify: Vec<(usize, Vec<TxOut>)> = Vec::with_capacity(block.txs.len());
        for (i, tx) in block.txs.iter().enumerate() {
            let txid = tx.txid();
            if !tx.is_coinbase() {
                let mut coins = Vec::with_capacity(tx.inputs.len());
                for input in &tx.inputs {
                    let coin = get(&view, &input.prevout)?.ok_or(ChainError::Invalid(
                        ConsensusError::MissingInput(input.prevout),
                    ))?;
                    coins.push(coin);
                }
                let fee = check_tx_inputs(tx, &coins, height, self.params.coinbase_maturity)
                    .map_err(ChainError::Invalid)?;
                fees = fees
                    .checked_add(fee)
                    .ok_or(ChainError::Invalid(ConsensusError::InputOverflow))?;
                let lock = sequence_lock(tx, &coins, |h| {
                    self.block_hash(h)
                        .map_or(0, |bh| self.median_time_past(&bh))
                });
                if !sequence_lock_satisfied(lock, height, parent_mtp) {
                    return Err(ChainError::Invalid(ConsensusError::SequenceLocked(txid)));
                }
                for input in &tx.inputs {
                    view.insert(input.prevout, None);
                }
                to_verify.push((i, coins.iter().map(|c| c.output.clone()).collect()));
                undo.extend(coins);
            }
            for (vout, out) in tx.outputs.iter().enumerate() {
                if out.lock.is_unspendable() {
                    continue;
                }
                let op = OutPoint::new(txid, u32::try_from(vout).unwrap_or(u32::MAX));
                if get(&view, &op)?.is_some() {
                    return Err(ChainError::Invalid(ConsensusError::OutputOverwrite(op)));
                }
                view.insert(
                    op,
                    Some(Coin {
                        output: out.clone(),
                        height,
                        is_coinbase: tx.is_coinbase(),
                    }),
                );
            }
        }
        // [BLK-11] coinbase value.
        let allowed = self
            .params
            .subsidy(height)
            .checked_add(fees)
            .ok_or(ChainError::Invalid(ConsensusError::InputOverflow))?;
        let paid = block
            .txs
            .first()
            .and_then(|cb| Amount::checked_sum(cb.outputs.iter().map(|o| o.value)))
            .ok_or(ChainError::Invalid(ConsensusError::OutputSumTooLarge))?;
        if paid > allowed {
            return Err(ChainError::Invalid(ConsensusError::CoinbaseTooLarge {
                paid: paid.units(),
                allowed: allowed.units(),
            }));
        }
        self.verify_witnesses(block, height, &to_verify)?;
        Ok((view, undo))
    }

    /// [BLK-12] witnesses, verified in parallel, under the rules of the block's height ([LOCK-6],
    /// [LOCK-7], [PT-TREE] activate by height; the cache key commits to them). `spent`: the place in
    /// the block of each transaction but the coinbase, and the outputs it spends.
    fn verify_witnesses(
        &self,
        block: &Block,
        height: u32,
        spent: &[(usize, Vec<TxOut>)],
    ) -> Result<()> {
        let genesis = self.params.genesis_hash;
        let rules = self.params.witness_rules(height);
        spent
            .par_iter()
            .try_for_each(|(i, spent)| match block.txs.get(*i) {
                Some(tx) => self.sig_cache.verify_for_block(tx, spent, genesis, rules),
                None => Ok(()),
            })
            .map_err(ChainError::Invalid)
    }

    fn disconnect_tip(&mut self) -> Result<()> {
        let tip = self.tip().clone();
        if tip.height == 0 {
            return Err(ChainError::Corrupt("cannot disconnect genesis".into()));
        }
        if tip.is_pruned() {
            return Err(ChainError::Pruned(tip.hash));
        }
        if let Some(base) = self.below_snapshot_base(&tip.header.prev_hash) {
            return Err(ChainError::Pruned(base));
        }
        let block = self
            .read_block(&tip.hash)?
            .ok_or_else(|| ChainError::Corrupt("no data".into()))?;
        let mut undo = self
            .read_undo(&tip.hash)?
            .ok_or_else(|| ChainError::Corrupt("no undo data".into()))?;
        let mut changes: HashMap<OutPoint, Option<Coin>> = HashMap::new();
        for tx in block.txs.iter().rev() {
            let txid = tx.txid();
            for (vout, out) in tx.outputs.iter().enumerate() {
                if !out.lock.is_unspendable() {
                    changes.insert(
                        OutPoint::new(txid, u32::try_from(vout).unwrap_or(u32::MAX)),
                        None,
                    );
                }
            }
            if !tx.is_coinbase() {
                for input in tx.inputs.iter().rev() {
                    let coin = undo
                        .pop()
                        .ok_or_else(|| ChainError::Corrupt("undo data too short".into()))?;
                    changes.insert(input.prevout, Some(coin));
                }
            }
        }
        if !undo.is_empty() {
            return Err(ChainError::Corrupt("undo data too long".into()));
        }
        self.dirty.extend(changes);
        self.active.pop();
        self.unflushed_blocks += 1;
        self.events.push(ChainEvent::Disconnected(tip.hash));
        // The disconnected block may become the tip again.
        self.candidates
            .insert((Reverse(tip.chainwork), tip.seq, tip.hash));
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Manual intervention
    // -----------------------------------------------------------------------------------------

    /// Treat `hash` as invalid (and its descendants), leaving it if active (RPC `invalidateblock`).
    /// The marks and the chain without `hash` are written together ([`Chainstate::leave_block`]).
    pub fn invalidate_block(&mut self, hash: BlockHash) -> Result<()> {
        let entry = self
            .index
            .get(&hash)
            .cloned()
            .ok_or(ChainError::UnknownBlock(hash))?;
        if entry.height == 0 {
            return Err(ChainError::Corrupt("cannot invalidate genesis".into()));
        }
        // [CHAIN-5]: refuse before disconnecting anything if a block to disconnect is pruned.
        if self.is_active(&hash) {
            let pruned = self
                .active
                .get(entry.height as usize..)
                .unwrap_or_default()
                .iter()
                .find(|h| self.index.get(h).is_some_and(BlockEntry::is_pruned));
            if let Some(h) = pruned {
                return Err(ChainError::Pruned(*h));
            }
            // [CHAIN-6]: nothing at or below a snapshot's base leaves the active chain.
            if let Some(base) = self.below_snapshot_base(&entry.header.prev_hash) {
                return Err(ChainError::Pruned(base));
            }
        }
        // A block already invalid by the rules stays a punishable offence.
        let flag = if entry.status & FAILED == 0 {
            FAILED | MANUAL
        } else {
            FAILED
        };
        self.leave_block(hash, flag)?;
        self.activate_best_chain()
    }

    /// Add `flag` to `hash` (and [`FAILED_CHILD`] to its descendants) and, if it is active, move the
    /// chain back to its parent: in one transaction, so a start never finds one without the other.
    fn leave_block(&mut self, hash: BlockHash, flag: u8) -> Result<()> {
        while self.is_active(&hash) {
            self.disconnect_tip()?;
        }
        let marked = self.failed_marks(hash, flag);
        self.write_tip(&marked)?;
        self.apply_failed_marks(marked);
        self.recompute_best_header();
        self.rebuild_candidates_after_change();
        Ok(())
    }

    /// Whether `hash` is invalid only because the operator invalidated it or an ancestor
    /// ([P2P-10]: peers that relay it are not punished).
    pub fn invalidated_by_operator(&self, hash: &BlockHash) -> bool {
        let mut at = *hash;
        while let Some(e) = self.index.get(&at) {
            if e.status & FAILED != 0 {
                return e.status & MANUAL != 0;
            }
            if e.status & FAILED_CHILD == 0 || e.height == 0 {
                return false;
            }
            at = e.header.prev_hash;
        }
        false
    }

    /// Clear manual or recorded invalidity of `hash` and its descendants (RPC `reconsiderblock`).
    /// A header that breaks a rule of its own stays invalid, and so does what follows it or an
    /// invalid ancestor of `hash`.
    pub fn reconsider_block(&mut self, hash: BlockHash) -> Result<()> {
        if !self.index.contains_key(&hash) {
            return Err(ChainError::UnknownBlock(hash));
        }
        // Parents before children: each is judged by its parent's new entry.
        let mut cleared: HashMap<BlockHash, BlockEntry> = HashMap::new();
        let mut queue = VecDeque::from([hash]);
        while let Some(h) = queue.pop_front() {
            if let Some(e) = self.index.get(&h) {
                let mut e = e.clone();
                e.status &= !(FAILED | FAILED_CHILD | MANUAL);
                let prev = e.header.prev_hash;
                if let Some(parent) = cleared.get(&prev).or_else(|| self.index.get(&prev))
                    && e.height > 0
                {
                    e = self.rederived(&e, parent);
                }
                cleared.insert(h, e);
            }
            if let Some(kids) = self.children.get(&h) {
                queue.extend(kids.iter().copied());
            }
        }
        // One transaction, then memory: a failed write clears nothing.
        let cleared: Vec<BlockEntry> = cleared.into_values().collect();
        self.persist_all(&cleared)?;
        for e in cleared {
            self.index.insert(e.hash, e);
        }
        let entries: Vec<_> = self
            .index
            .values()
            .filter(|e| e.height > 0)
            .map(|e| e.hash)
            .collect();
        self.linked
            .retain(|h| self.index.get(h).is_some_and(|e| e.height == 0));
        // [CHAIN-6]: a snapshot's base is linked without its ancestors' data.
        if let Some(base) = self.snapshot_base()
            && self.index.get(&base).is_some_and(|e| !e.is_failed())
        {
            self.linked.insert(base);
        }
        let mut sorted: Vec<_> = entries
            .into_iter()
            .filter_map(|h| self.index.get(&h))
            .map(|e| (e.height, e.hash))
            .collect();
        sorted.sort();
        for (_, h) in sorted {
            self.link(h);
        }
        self.rebuild_candidates_after_change();
        self.recompute_best_header();
        self.activate_best_chain()
    }

    fn rebuild_candidates_after_change(&mut self) {
        // Allow chains with less work than the (possibly lowered) tip to compete again.
        self.candidates = self
            .linked
            .iter()
            .filter_map(|h| self.index.get(h))
            .filter(|e| !e.is_failed())
            .map(|e| (Reverse(e.chainwork), e.seq, e.hash))
            .collect();
    }
}

// Every block and undo record must fit the storage crate's record limit, which it derives from this weight
// (`ltr_storage::MAX_RECORD_LEN`): raising the block weight past half of it must raise the limit too.
const _: () =
    assert!(ltr_storage::MAX_RECORD_LEN as u64 >= 2 * ltr_consensus::params::MAX_BLOCK_WEIGHT);

/// The block-index records of `entries`, whose encodings are `encoded`.
fn index_records<'a>(
    entries: &'a [BlockEntry],
    encoded: &'a [Vec<u8>],
) -> Vec<(&'a [u8], &'a [u8])> {
    entries
        .iter()
        .zip(encoded)
        .map(|(e, bytes)| (e.hash.as_bytes().as_slice(), bytes.as_slice()))
        .collect()
}

/// Undo data of one block: the coins its transactions spent, in order (the `.rev` record).
pub fn encode_undo(coins: &[Coin]) -> Vec<u8> {
    let mut out = Vec::new();
    write_compact_size(&mut out, coins.len() as u64);
    for c in coins {
        c.encode_to(&mut out);
    }
    out
}

/// Parse undo data written by [`encode_undo`]; read back from disk, so it is not trusted.
pub fn decode_undo(bytes: &[u8]) -> Result<Vec<Coin>> {
    let mut r = Reader::new(bytes);
    let n = r
        .length("undo coins", 1_000_000)
        .map_err(|e| ChainError::Corrupt(e.to_string()))?;
    let mut coins = Vec::with_capacity(n.min(bytes.len() / 10));
    for _ in 0..n {
        coins.push(Coin::decode_from(&mut r).map_err(|e| ChainError::Corrupt(e.to_string()))?);
    }
    r.finish().map_err(|e| ChainError::Corrupt(e.to_string()))?;
    Ok(coins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_consensus::testkit::{TestKey, build_block};
    use ltr_primitives::Network;
    use ltr_primitives::OutputLock;

    thread_local! {
        /// Makes [`Chainstate::write_index`] fail, as a full disk would.
        pub(super) static FAIL_INDEX_WRITE: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
        /// Steps [`Chainstate::ancestor`] has taken from one entry to its parent.
        pub(super) static ANCESTOR_STEPS: std::cell::Cell<u64> =
            const { std::cell::Cell::new(0) };
    }

    /// The time of `entry`'s height-1 ancestor, found by walking the chain (0 for genesis): the
    /// definition the anchors kept per entry must agree with.
    fn anchor_time_walk(cs: &Chainstate, entry: &BlockEntry) -> u64 {
        if entry.height == 0 {
            return 0;
        }
        cs.ancestor(&entry.hash, 1).map_or(0, |a| a.header.time)
    }

    /// The ASERT anchor for a child of `parent`, found by walking the chain ([DIFF-1]).
    fn asert_anchor_walk(cs: &Chainstate, parent: &BlockEntry) -> Anchor {
        let first = Anchor {
            time: anchor_time_walk(cs, parent),
            bits: cs.params.genesis.header.bits,
        };
        let height = cs.params.asert_anchor_height(parent.height);
        if parent.height == 0 || height == 1 {
            return first;
        }
        cs.ancestor(&parent.hash, height).map_or(first, |e| Anchor {
            time: e.header.time,
            bits: e.header.bits,
        })
    }

    /// Regtest with a launch period that ends at `launch_until`.
    fn regtest_launch(launch_until: u32) -> &'static Params {
        let mut p = ltr_consensus::params(Network::Regtest).clone();
        p.launch_until = launch_until;
        Box::leak(Box::new(p))
    }

    /// A mined header on `parent` at `height`, paying `payee`.
    fn header_on(
        params: &Params,
        parent: &BlockHeader,
        height: u32,
        time: u64,
        payee: &OutputLock,
    ) -> BlockHeader {
        build_block(params, parent, height, time, payee, Amount::ZERO, vec![]).header
    }

    /// `n` headers in a row on `parent` (at `height`), one second apart.
    fn header_chain(params: &Params, parent: BlockHeader, height: u32, n: u32) -> Vec<BlockHeader> {
        let payee = TestKey::new(1).lock();
        let mut out = Vec::new();
        let mut prev = parent;
        for h in height + 1..=height + n {
            let next = header_on(params, &prev, h, prev.time + 1, &payee);
            out.push(next);
            prev = next;
        }
        out
    }

    const NOW: u64 = 4_000_000_000;

    /// Review finding C-1: with a second header at height 1 (or at the end of the launch period),
    /// finding a chain's ASERT anchor once walked back to that height for every header, so a node
    /// syncing headers did work that grew with the chain. Each entry now keeps its anchors, and a
    /// header costs the same number of steps at height 50 as at height 300.
    #[test]
    fn the_asert_anchor_takes_constant_steps_with_two_headers_at_an_anchor_height() {
        // covers: [DIFF-1]
        for launch_until in [0, 10] {
            let dir = tempfile::tempdir().expect("tmp");
            let params = regtest_launch(launch_until);
            let mut cs =
                Chainstate::open(dir.path(), params, ChainConfig::default()).expect("open");
            let g = params.genesis.header;
            let chain = header_chain(params, g, 0, 300);
            // A second header at the anchor height, beside the chain's.
            let at = launch_until.max(1);
            let fork_parent = if at == 1 { g } else { chain[at as usize - 2] };
            let other = header_on(
                params,
                &fork_parent,
                at,
                fork_parent.time + 7,
                &TestKey::new(2).lock(),
            );
            cs.process_headers(&chain[..299], NOW).expect("headers");
            cs.process_headers(&[other], NOW).expect("the other header");
            let mut steps = Vec::new();
            for e in [&chain[49], &chain[298]] {
                let entry = cs.entry(&e.hash()).expect("stored").clone();
                ANCESTOR_STEPS.with(|n| n.set(0));
                let _ = cs.bits_after(&entry);
                steps.push(ANCESTOR_STEPS.with(std::cell::Cell::get));
            }
            // And a header stored at the top of the chain.
            ANCESTOR_STEPS.with(|n| n.set(0));
            cs.process_headers(&chain[299..], NOW).expect("header");
            steps.push(ANCESTOR_STEPS.with(std::cell::Cell::get));
            assert!(
                steps.iter().all(|s| *s == steps[0]),
                "launch_until {launch_until}: steps at heights 50, 299 and storing 300: {steps:?}"
            );
        }
    }

    /// A small deterministic generator (xorshift64*), so a failure names its seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, n: usize) -> usize {
            let n = u64::try_from(n.max(1)).unwrap_or(u64::MAX);
            usize::try_from(self.next() % n).unwrap_or(0)
        }
    }

    /// Every entry's anchors, as kept and as walked; they must be the same.
    fn anchors_agree(cs: &Chainstate, what: &str) -> HashMap<BlockHash, (u64, Anchor)> {
        let mut seen = HashMap::new();
        for e in cs.index.values() {
            let kept = (cs.anchor_time(e), cs.asert_anchor(e));
            let walked = (anchor_time_walk(cs, e), asert_anchor_walk(cs, e));
            assert_eq!(
                kept, walked,
                "{what}: block {} at height {}",
                e.hash, e.height
            );
            seen.insert(e.hash, kept);
        }
        seen
    }

    /// Review finding C-1: the anchors kept per entry are those the walk finds, for every entry
    /// (valid, failed, child of a failed one) on random trees of forks at height 1 and at the
    /// end of the launch period, after a batch whose write failed, and after a restart.
    #[test]
    fn kept_anchors_equal_the_walk_on_random_forks_and_after_a_restart() {
        // covers: [DIFF-1]
        let launch_until = 6;
        let params = regtest_launch(launch_until);
        let payees = [TestKey::new(1).lock(), TestKey::new(2).lock()];
        let mut relaunch_forks = 0;
        for seed in 1..=12u64 {
            let dir = tempfile::tempdir().expect("tmp");
            let mut cs =
                Chainstate::open(dir.path(), params, ChainConfig::default()).expect("open");
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            // Every header made so far, with its height; the stored ones may be parents. Three
            // blocks at height 1 to begin with.
            let g = params.genesis.header;
            let mut known: Vec<(BlockHeader, u32)> = vec![(g, 0)];
            for i in 1..=3 {
                let h = header_on(params, &g, 1, g.time + i, &payees[0]);
                cs.process_headers(&[h], NOW).expect("block 1");
                known.push((h, 1));
            }
            for _ in 0..90 {
                // Mostly a recent header, often one near an anchor height, so forks gather there.
                let pick = match rng.below(4) {
                    0 => rng.below(known.len()),
                    1 => {
                        let near: Vec<usize> = (0..known.len())
                            .filter(|i| [0, launch_until - 1].contains(&known[*i].1))
                            .collect();
                        near[rng.below(near.len())]
                    }
                    _ => known.len() - 1 - rng.below(known.len().min(4)),
                };
                let (parent, height) = known[pick];
                if cs.entry(&parent.hash()).is_none() {
                    continue;
                }
                let run = 1 + u32::try_from(rng.below(5)).unwrap_or(0);
                let mut batch = Vec::new();
                let mut prev = parent;
                for h in height + 1..=height + run {
                    // Now and then a time at or below the parent's median: stored as failed, with
                    // the headers after it as its failed children.
                    let time = if rng.below(12) == 0 {
                        prev.time.saturating_sub(1_000_000)
                    } else {
                        prev.time + 1 + u64::try_from(rng.below(900)).unwrap_or(0)
                    };
                    let payee = &payees[rng.below(2)];
                    let next = header_on(params, &prev, h, time, payee);
                    batch.push(next);
                    prev = next;
                }
                let fail_write = rng.below(10) == 0;
                FAIL_INDEX_WRITE.with(|f| f.set(fail_write));
                let _ = cs.process_headers(&batch, NOW);
                FAIL_INDEX_WRITE.with(|f| f.set(false));
                for (i, h) in batch.iter().enumerate() {
                    known.push((*h, height + 1 + u32::try_from(i).unwrap_or(0)));
                }
            }
            let before = anchors_agree(&cs, &format!("seed {seed}"));
            if cs
                .index
                .values()
                .filter(|e| e.height == launch_until)
                .count()
                > 1
            {
                relaunch_forks += 1;
            }
            drop(cs);
            let cs = Chainstate::open(dir.path(), params, ChainConfig::default()).expect("reopen");
            let after = anchors_agree(&cs, &format!("seed {seed}, reopened"));
            assert_eq!(
                before, after,
                "seed {seed}: the same anchors after a restart"
            );
        }
        assert!(
            relaunch_forks >= 6,
            "forks at the end of the launch period: {relaunch_forks} of 12"
        );
    }

    /// Review finding C-1, measured: storing `n` headers in batches of 2,000, without and with a
    /// second header at height 1 stored first. Run with `--ignored --nocapture`, in release.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_header_sync_with_and_without_a_second_block_1() {
        let n: u32 = std::env::var("LTR_C1_HEADERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(50_000);
        let params = regtest_launch(0);
        let g = params.genesis.header;
        let chain = header_chain(params, g, 0, n);
        let other = header_on(params, &g, 1, g.time + 7, &TestKey::new(2).lock());
        for extra in [false, true] {
            let dir = tempfile::tempdir().expect("tmp");
            let mut cs =
                Chainstate::open(dir.path(), params, ChainConfig::default()).expect("open");
            if extra {
                cs.process_headers(&[other], NOW).expect("the other header");
            }
            let began = std::time::Instant::now();
            for batch in chain.chunks(2_000) {
                cs.process_headers(batch, NOW).expect("headers");
            }
            let took = began.elapsed();
            println!(
                "C-1 measurement: {n} headers, second block 1: {extra}: {:.3} s",
                took.as_secs_f64()
            );
        }
    }

    #[test]
    fn a_failed_index_write_while_pruning_changes_nothing() {
        // covers: [CHAIN-5]
        let dir = tempfile::tempdir().expect("tmp");
        let params = ltr_consensus::params(Network::Regtest);
        let config = ChainConfig {
            // No flush while mining: the test calls it.
            flush_every_blocks: 1_000,
            max_file_size: 1024,
            prune_target: 6 * 1024,
            prune_keep: 10,
            ..ChainConfig::default()
        };
        let mut cs = Chainstate::open(dir.path(), params, config.clone()).expect("open");
        let k = TestKey::new(1);
        let mut parent = params.genesis.header;
        for height in 1..=120 {
            let b = build_block(
                params,
                &parent,
                height,
                parent.time + 1,
                &k.lock(),
                Amount::ZERO,
                vec![],
            );
            assert_eq!(
                cs.process_block(&b, 4_000_000_000).expect("accept"),
                BlockOutcome::NewTip
            );
            parent = b.header;
        }
        let _ = cs.take_events();
        let blk0 = dir.path().join("blocks/blk00000.dat");

        // The index write fails: memory still says every block is stored, and it is.
        FAIL_INDEX_WRITE.with(|f| f.set(true));
        let failed = cs.flush();
        FAIL_INDEX_WRITE.with(|f| f.set(false));
        assert!(matches!(failed, Err(ChainError::Storage(_))), "{failed:?}");
        assert!(!cs.has_pruned());
        assert_eq!(cs.prune_height(), None);
        assert!(blk0.exists());
        for h in 0..=cs.height() {
            let hash = cs.block_hash(h).expect("active");
            assert!(!cs.entry(&hash).expect("entry").is_pruned(), "height {h}");
            assert!(cs.read_block(&hash).expect("read").is_some(), "block {h}");
            if h > 0 {
                assert!(cs.read_undo(&hash).expect("read").is_some(), "undo {h}");
            }
        }

        // The next flush prunes, and the index on disk agrees with memory after a restart:
        // every block is either marked pruned or readable.
        cs.flush().expect("flush");
        assert!(cs.has_pruned());
        assert!(!blk0.exists());
        let first = cs.prune_height();
        assert!(first.is_some());
        drop(cs);
        let cs = Chainstate::open(dir.path(), params, config).expect("reopen");
        assert_eq!(cs.prune_height(), first);
        for h in 0..=cs.height() {
            let hash = cs.block_hash(h).expect("active");
            let pruned = cs.entry(&hash).expect("entry").is_pruned();
            let read = cs.read_block(&hash).expect("read").is_some()
                && (h == 0 || cs.read_undo(&hash).expect("read").is_some());
            assert!(
                pruned != read,
                "height {h}: pruned {pruned}, readable {read}"
            );
        }
    }

    #[test]
    fn a_failed_header_batch_write_leaves_memory_as_the_disk() {
        // covers: [P2P-4] (review C, L7: memory never runs ahead of the one write of a batch)
        let dir = tempfile::tempdir().expect("tmp");
        let params = ltr_consensus::params(Network::Regtest);
        let mut cs = Chainstate::open(dir.path(), params, ChainConfig::default()).expect("open");
        let k = TestKey::new(1);
        let mut parent = params.genesis.header;
        let mut headers = Vec::new();
        for height in 1..=3 {
            let b = build_block(
                params,
                &parent,
                height,
                parent.time + 1,
                &k.lock(),
                Amount::ZERO,
                vec![],
            );
            headers.push(b.header);
            parent = b.header;
        }
        let last = parent.hash();

        FAIL_INDEX_WRITE.with(|f| f.set(true));
        let failed = cs.process_headers(&headers, 4_000_000_000);
        FAIL_INDEX_WRITE.with(|f| f.set(false));
        assert!(matches!(failed, Err(ChainError::Storage(_))), "{failed:?}");
        for h in &headers {
            assert!(cs.entry(&h.hash()).is_none(), "not on disk, not in memory");
        }
        assert_eq!(cs.best_header().hash, params.genesis_hash);
        assert!(
            cs.children
                .get(&params.genesis_hash)
                .is_none_or(Vec::is_empty)
        );

        // The same batch again is new, and written.
        let out = cs.process_headers(&headers, 4_000_000_000).expect("stored");
        assert_eq!(out.new, 3);
        assert_eq!(cs.best_header().hash, last);
        drop(cs);
        let cs = Chainstate::open(dir.path(), params, ChainConfig::default()).expect("reopen");
        assert_eq!(cs.best_header().hash, last);
    }

    #[test]
    fn blk13_output_overwrite_is_rejected() {
        // covers: [BLK-13]
        // Creating an outpoint that already exists unspent needs a txid collision, so plant the
        // coin directly and check the rule fires.
        let dir = tempfile::tempdir().expect("tmp");
        let params = ltr_consensus::params(Network::Regtest);
        let mut cs = Chainstate::open(dir.path(), params, ChainConfig::default()).expect("open");
        let k = TestKey::new(1);
        let g = params.genesis.header;
        let block = build_block(params, &g, 1, g.time + 1, &k.lock(), Amount::ZERO, vec![]);
        let cb = block.txs.first().expect("coinbase");
        let op = OutPoint::new(cb.txid(), 0);
        cs.dirty.insert(
            op,
            Some(Coin {
                output: k.out(1),
                height: 0,
                is_coinbase: false,
            }),
        );
        match cs.connect_block(&block, 1) {
            Err(ChainError::Invalid(ConsensusError::OutputOverwrite(o))) => assert_eq!(o, op),
            other => panic!("expected OutputOverwrite, got {other:?}"),
        }
    }
}
