//! UTXO snapshots ([CHAIN-6]): writing the UTXO set to a file, loading a trusted snapshot as a
//! second chainstate, and validating the blocks below its base in the background until the two
//! agree.
//!
//! While a snapshot is loaded, the [`Chainstate`]'s active chain, UTXO cache and chain selection
//! are the *snapshot chainstate*: its UTXO set is [`Coins::Snapshot`], its chain runs through
//! the base block (whose ancestors may have no data) and only moves above it. The *validated
//! chainstate* is a [`Background`]: the set [`Coins::Validated`] and a tip that climbs the base's
//! ancestors as their blocks arrive. Both share the block index and the block files.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use ltr_consensus::Coin;
use ltr_consensus::params::AssumeUtxo;
use ltr_crypto::Hash256;
use ltr_crypto::hash::Sha256Writer;
use ltr_primitives::encode::{Encode, Reader};
use ltr_primitives::{BlockHash, Network, OutPoint, decode};
use ltr_storage::{ChainDb, Coins, META_BEST_BLOCK, META_SNAPSHOT_REJECTED, StorageError};

use super::{Chainstate, Result, outpoint_key};
use crate::error::ChainError;
use crate::index::{BlockEntry, FAILED, FAILED_CHILD, JUDGED, MANUAL, VALID};
use crate::snapshot::{CoinReader, SnapshotError, SnapshotHeader};

/// Coins written to the staging table per transaction while a snapshot file is read.
const STAGE_BATCH: usize = 10_000;
/// How far above the validated tip blocks are requested for background validation: the block
/// download window.
const BACKGROUND_WINDOW: u32 = 1_024;
const RECORD_LEN: usize = 4 + 32 + 32 + 8;

/// The validated chainstate while a snapshot chainstate is active ([CHAIN-6]).
#[derive(Debug)]
pub(crate) struct Background {
    /// The snapshot being checked.
    pub(crate) data: AssumeUtxo,
    /// The validated chainstate's tip: the base's ancestor at `height`.
    pub(crate) tip: BlockHash,
    /// Its height.
    pub(crate) height: u32,
    /// Changes to [`Coins::Validated`] not yet written.
    dirty: HashMap<OutPoint, Option<Coin>>,
    /// Blocks connected since the last write.
    unflushed: u32,
}

#[cfg(test)]
impl Background {
    /// The changes to [`Coins::Validated`] not yet written.
    pub(crate) fn unwritten(&self) -> &HashMap<OutPoint, Option<Coin>> {
        &self.dirty
    }
}

/// A loaded snapshot and how far its background validation is ([CHAIN-6]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotStatus {
    /// The snapshot's base block.
    pub base: BlockHash,
    /// Its height.
    pub base_height: u32,
    /// The trusted hash of the UTXO set after the base.
    pub utxo_hash: Hash256,
    /// The trusted number of coins after the base.
    pub coin_count: u64,
    /// Tip of the chainstate validated from genesis (an ancestor of the base).
    pub validated_tip: BlockHash,
    /// Its height.
    pub validated_height: u32,
}

/// What one call of [`Chainstate::background_step`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackgroundOutcome {
    /// No snapshot is being validated.
    Idle,
    /// The next block below the base is not stored yet.
    Waiting,
    /// This many blocks were validated; there may be more to do.
    Progress(u32),
    /// The validated chainstate reached the base and its UTXO set matched the snapshot: the
    /// snapshot chainstate is now the only one.
    Validated(BlockHash),
    /// Background validation contradicted the snapshot (an invalid block below the base, or a
    /// different UTXO set at the base). The snapshot chainstate is discarded, the data
    /// directory refuses that snapshot from now on, and the active chain is the validated one.
    /// The message says so; the node stops on it.
    Rejected(String),
}

/// What [`Chainstate::dump_utxo_set`] wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DumpInfo {
    /// The file.
    pub path: PathBuf,
    /// The block whose UTXO set it is (the tip when it was written).
    pub base: BlockHash,
    /// Its height.
    pub height: u32,
    /// Coins written.
    pub coin_count: u64,
    /// Their hash, the file's trailer (`gettxoutsetinfo`'s `hash_serialized` at that block).
    pub utxo_hash: Hash256,
}

/// The stored form of a loaded snapshot: `height u32 ‖ block hash ‖ utxo hash ‖ coin count u64`.
pub(crate) fn encode_record(a: &AssumeUtxo) -> Vec<u8> {
    let mut out = Vec::with_capacity(RECORD_LEN);
    out.extend_from_slice(&a.height.to_le_bytes());
    out.extend_from_slice(a.block_hash.as_bytes());
    out.extend_from_slice(a.utxo_hash.as_bytes());
    out.extend_from_slice(&a.coin_count.to_le_bytes());
    out
}

/// Inverse of [`encode_record`].
pub(crate) fn decode_record(bytes: &[u8]) -> Result<AssumeUtxo> {
    let mut r = Reader::new(bytes);
    let corrupt =
        |e: ltr_primitives::DecodeError| ChainError::Corrupt(format!("snapshot record: {e}"));
    let a = AssumeUtxo {
        height: r.u32().map_err(corrupt)?,
        block_hash: BlockHash(r.hash().map_err(corrupt)?),
        utxo_hash: r.hash().map_err(corrupt)?,
        coin_count: r.u64().map_err(corrupt)?,
    };
    r.finish().map_err(corrupt)?;
    Ok(a)
}

impl Chainstate {
    /// The UTXO set the active chain uses.
    pub(crate) fn active_set(&self) -> Coins {
        if self.background.is_some() {
            Coins::Snapshot
        } else {
            Coins::Validated
        }
    }

    /// The base of the loaded snapshot while it is being validated ([CHAIN-6]).
    pub fn snapshot_base(&self) -> Option<BlockHash> {
        self.background.as_ref().map(|b| b.data.block_hash)
    }

    /// The snapshot's base, if one is being validated and `hash` (a block on the active chain)
    /// is below it: the active chain may not go back to `hash`.
    pub(crate) fn below_snapshot_base(&self, hash: &BlockHash) -> Option<BlockHash> {
        let bg = self.background.as_ref()?;
        let height = self.index.get(hash).map_or(0, |e| e.height);
        (height < bg.data.height).then_some(bg.data.block_hash)
    }

    /// The loaded snapshot and its background validation, while it runs ([CHAIN-6]).
    pub fn snapshot(&self) -> Option<SnapshotStatus> {
        self.background.as_ref().map(|b| SnapshotStatus {
            base: b.data.block_hash,
            base_height: b.data.height,
            utxo_hash: b.data.utxo_hash,
            coin_count: b.data.coin_count,
            validated_tip: b.tip,
            validated_height: b.height,
        })
    }

    /// The base of a snapshot this data directory loaded and validated to the end ([CHAIN-6]).
    pub fn validated_snapshot(&self) -> Option<BlockHash> {
        self.validated_snapshot
    }

    /// The trusted snapshot with base `base` ([CHAIN-6]): from the network's table, or on
    /// regtest from [`super::ChainConfig::assume_utxo`] when set.
    pub fn trusted_snapshot(&self, base: &BlockHash) -> Option<AssumeUtxo> {
        let table = match (&self.config.assume_utxo, self.params.network) {
            (Some(t), Network::Regtest) => t.as_slice(),
            _ => self.params.assume_utxo.as_slice(),
        };
        table.iter().find(|a| a.block_hash == *base).copied()
    }

    /// Bases of the snapshots that failed background validation in this data directory.
    fn rejected_snapshots(&self) -> Result<Vec<BlockHash>> {
        Ok(self
            .db
            .meta(META_SNAPSHOT_REJECTED)?
            .unwrap_or_default()
            .as_chunks::<32>()
            .0
            .iter()
            .map(|b| BlockHash(Hash256::from_bytes(*b)))
            .collect())
    }

    /// Rebuild the validated chainstate of a loaded snapshot from disk (on open).
    pub(crate) fn load_background(&self, data: AssumeUtxo) -> Result<Background> {
        let base = data.block_hash;
        let entry = self
            .index
            .get(&base)
            .ok_or_else(|| ChainError::Corrupt(format!("snapshot base {base} is not indexed")))?;
        if entry.height != data.height || !self.is_active(&base) {
            return Err(ChainError::Corrupt(format!(
                "the snapshot chainstate does not run through its base {base}"
            )));
        }
        let tip = self
            .db
            .meta(META_BEST_BLOCK)?
            .and_then(|b| Hash256::from_slice(&b))
            .map(BlockHash)
            .ok_or_else(|| ChainError::Corrupt("missing validated best block".into()))?;
        let height = self
            .index
            .get(&tip)
            .map(|e| e.height)
            .filter(|h| self.block_hash(*h) == Some(tip) && *h <= data.height)
            .ok_or_else(|| {
                ChainError::Corrupt(format!(
                    "the validated chainstate's tip {tip} is not below the snapshot base {base}"
                ))
            })?;
        Ok(Background {
            data,
            tip,
            height,
            dirty: HashMap::new(),
            unflushed: 0,
        })
    }

    /// Write the validated chainstate's UTXO changes, if a snapshot is being validated.
    pub(crate) fn flush_background(&mut self) -> Result<()> {
        let Some(bg) = &self.background else {
            return Ok(());
        };
        if bg.dirty.is_empty() && bg.unflushed == 0 {
            return Ok(());
        }
        let changes: Vec<_> = bg
            .dirty
            .iter()
            .map(|(op, coin)| (outpoint_key(op), coin.as_ref().map(Encode::encode)))
            .collect();
        self.write_coins(Coins::Validated, &changes, &bg.tip)?;
        if let Some(bg) = self.background.as_mut() {
            bg.dirty.clear();
            bg.unflushed = 0;
        }
        Ok(())
    }

    /// A coin of the validated chainstate.
    fn background_coin(&self, op: &OutPoint) -> Result<Option<Coin>> {
        if let Some(c) = self.background.as_ref().and_then(|b| b.dirty.get(op)) {
            return Ok(c.clone());
        }
        match self.db.coin_in(Coins::Validated, &outpoint_key(op))? {
            Some(bytes) => decode::<Coin>(&bytes)
                .map(Some)
                .map_err(|e| ChainError::Corrupt(format!("coin: {e}"))),
            None => Ok(None),
        }
    }

    // -----------------------------------------------------------------------------------------
    // dumptxoutset
    // -----------------------------------------------------------------------------------------

    /// Write the active chain's UTXO set at the tip to `path` in the snapshot format
    /// ([`crate::snapshot`]): to `<path>.incomplete` first, synced, then renamed, so `path` is
    /// either absent or complete. Refused if `path` exists. Writes the UTXO cache first.
    pub fn dump_utxo_set(&mut self, path: &Path) -> std::result::Result<DumpInfo, SnapshotError> {
        if path.exists() {
            return Err(SnapshotError::Refused(format!(
                "{} already exists: give a new file name",
                path.display()
            )));
        }
        let mut name = path
            .file_name()
            .ok_or_else(|| SnapshotError::Refused("the path must name a file".into()))?
            .to_os_string();
        name.push(".incomplete");
        let tmp = path.with_file_name(name);
        self.flush()?;
        let set = self.active_set();
        let tip = self.tip().clone();
        let header = SnapshotHeader {
            network_magic: self.params.network.magic(),
            base: tip.hash,
            height: tip.height,
            coin_count: self.db.coin_count_in(set)?,
        };
        let written = self.write_snapshot_file(&tmp, set, &header);
        let utxo_hash = match written {
            Ok(h) => h,
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        };
        fs::rename(&tmp, path)?;
        // Windows cannot open a directory as a file (nor needs to: NTFS journals the rename).
        #[cfg(unix)]
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            File::open(dir)?.sync_all()?;
        }
        tracing::info!(path = %path.display(), height = tip.height, coins = header.coin_count, hash = %utxo_hash, "UTXO set written");
        Ok(DumpInfo {
            path: path.to_path_buf(),
            base: tip.hash,
            height: tip.height,
            coin_count: header.coin_count,
            utxo_hash,
        })
    }

    fn write_snapshot_file(
        &self,
        tmp: &Path,
        set: Coins,
        header: &SnapshotHeader,
    ) -> std::result::Result<Hash256, SnapshotError> {
        // A `.incomplete` file left by a dump that crashed is replaced: dumps run one at a time
        // under the node lock.
        let mut w = BufWriter::with_capacity(1 << 20, File::create(tmp)?);
        w.write_all(&header.encode())?;
        let mut hasher = Sha256Writer::new();
        let mut count = 0_u64;
        self.db.for_each_coin_in(set, |k, v| {
            w.write_all(k)?;
            w.write_all(v)?;
            hasher.update(k);
            hasher.update(v);
            count += 1;
            Ok::<(), StorageError>(())
        })?;
        if count != header.coin_count {
            return Err(SnapshotError::Chain(ChainError::Corrupt(format!(
                "UTXO set changed while it was written ({count} coins, {} expected)",
                header.coin_count
            ))));
        }
        let hash = hasher.finalize();
        w.write_all(hash.as_bytes())?;
        let file = w
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?;
        file.sync_all()?;
        Ok(hash)
    }

    // -----------------------------------------------------------------------------------------
    // loadtxoutset
    // -----------------------------------------------------------------------------------------

    /// Load the snapshot file at `path` as the active chainstate ([CHAIN-6]).
    ///
    /// Refused unless its base block, height and coin count are a trusted snapshot
    /// ([`Chainstate::trusted_snapshot`]) that this data directory has not rejected, the base's
    /// header is known and valid, and the active chain is an ancestor of the base below it. The
    /// coins are checked (order, encoding, height, hash) while they are read into a staging
    /// table that nothing uses; only when every byte matched the trusted hash does one
    /// transaction make them the snapshot chainstate. A crash before that leaves the node as
    /// it was (the staged coins are removed at the next start); a crash after it restarts with
    /// the snapshot loaded.
    pub fn load_snapshot(
        &mut self,
        path: &Path,
    ) -> std::result::Result<SnapshotStatus, SnapshotError> {
        let mut r = BufReader::with_capacity(1 << 20, File::open(path)?);
        let header = SnapshotHeader::read(&mut r)?;
        if header.network_magic != self.params.network.magic() {
            return Err(SnapshotError::WrongNetwork);
        }
        let base = header.base;
        if self.rejected_snapshots()?.contains(&base) {
            return Err(SnapshotError::Rejected(base));
        }
        let trusted = self
            .trusted_snapshot(&base)
            .filter(|t| t.height == header.height && t.coin_count == header.coin_count)
            .ok_or(SnapshotError::Untrusted(base, header.height))?;
        if self.background.is_some() {
            return Err(SnapshotError::Refused(
                "a UTXO snapshot is already loaded and being validated".into(),
            ));
        }
        let entry = self.index.get(&base).ok_or_else(|| {
            SnapshotError::Refused(format!(
                "the snapshot's base block {base} is not known yet: let the node sync block \
                 headers to height {} first",
                trusted.height
            ))
        })?;
        if entry.is_failed() || entry.height != trusted.height {
            return Err(SnapshotError::Refused(format!(
                "the snapshot's base block {base} is invalid on this node"
            )));
        }
        let tip = self.tip();
        if tip.height >= trusted.height || !self.is_ancestor(&tip.hash, &base) {
            return Err(SnapshotError::Refused(format!(
                "the active chain (height {}) must be an ancestor of the snapshot's base below \
                 it (height {}): a snapshot only serves a node that has not synced that far",
                tip.height, trusted.height
            )));
        }
        self.flush()?;
        self.commit(ChainDb::clear_snapshot_coins)?;
        let staged = self.stage_snapshot(r, &header).and_then(|computed| {
            if computed == trusted.utxo_hash {
                Ok(())
            } else {
                Err(SnapshotError::HashMismatch {
                    computed,
                    expected: trusted.utxo_hash,
                })
            }
        });
        if let Err(e) = staged {
            self.commit(ChainDb::clear_snapshot_coins)?;
            return Err(e);
        }
        self.commit(|db| db.activate_snapshot(&encode_record(&trusted), base.as_bytes()))?;
        tracing::warn!(
            base = %base,
            height = trusted.height,
            coins = trusted.coin_count,
            "UTXO snapshot loaded: the chain above it is usable now on an assumed-valid UTXO set; \
             blocks below it are validated from genesis in the background"
        );
        self.reload()?;
        self.snapshot()
            .ok_or_else(|| ChainError::Corrupt("snapshot not active after loading".into()).into())
    }

    /// Read every coin record after `header` into the staging table; returns their hash once
    /// the trailer and the end of the file check out.
    fn stage_snapshot(
        &self,
        r: impl Read,
        header: &SnapshotHeader,
    ) -> std::result::Result<Hash256, SnapshotError> {
        let mut coins = CoinReader::new(r, header);
        let mut batch = Vec::with_capacity(STAGE_BATCH);
        while let Some(kv) = coins.next_coin()? {
            batch.push(kv);
            if batch.len() >= STAGE_BATCH {
                self.commit(|db| db.stage_snapshot_coins(&batch))?;
                batch.clear();
            }
        }
        self.commit(|db| db.stage_snapshot_coins(&batch))?;
        coins.finish()
    }

    // -----------------------------------------------------------------------------------------
    // Background validation
    // -----------------------------------------------------------------------------------------

    /// Validate up to `max` more blocks below the snapshot's base on the validated chainstate,
    /// as far as their data is stored ([CHAIN-6]). Once the validated chainstate is at the base,
    /// compare its UTXO set with the snapshot: equal makes the snapshot chainstate the only
    /// one, different (or an invalid block on the way) rejects the snapshot. `max = 0` only
    /// does that comparison when it is due, which a restart after a crash may need.
    pub fn background_step(&mut self, max: u32) -> Result<BackgroundOutcome> {
        let Some(bg) = &self.background else {
            return Ok(BackgroundOutcome::Idle);
        };
        let base = bg.data.block_hash;
        if self.index.get(&base).is_some_and(BlockEntry::is_failed) {
            return self.reject_snapshot(&format!(
                "the base block {base} or one of its ancestors is invalid"
            ));
        }
        let mut done = 0_u32;
        loop {
            let Some(bg) = &self.background else {
                return Ok(BackgroundOutcome::Idle);
            };
            let (parent, height, base_height) = (bg.tip, bg.height, bg.data.height);
            if height >= base_height {
                // The comparison reads the whole set: done by a call that has room for it.
                return if done == 0 || done < max {
                    self.finish_background()
                } else {
                    Ok(BackgroundOutcome::Progress(done))
                };
            }
            if done >= max {
                return Ok(BackgroundOutcome::Progress(done));
            }
            let next = height + 1;
            let hash = self.block_hash(next).ok_or_else(|| {
                ChainError::Corrupt("the snapshot chainstate is shorter than its base".into())
            })?;
            let entry = self
                .index
                .get(&hash)
                .ok_or_else(|| ChainError::Corrupt(format!("no entry for {hash}")))?;
            if entry.is_failed() {
                return self.reject_snapshot(&format!(
                    "block {hash} at height {next}, below the base, is invalid"
                ));
            }
            if !entry.has_data() {
                return Ok(if done > 0 {
                    BackgroundOutcome::Progress(done)
                } else {
                    BackgroundOutcome::Waiting
                });
            }
            let block = self
                .read_block(&hash)?
                .ok_or_else(|| ChainError::Corrupt(format!("no data for {hash}")))?;
            let connected =
                self.connect_block_on(&block, next, &parent, &|op| self.background_coin(op));
            let (changes, undo) = match connected {
                Ok(c) => c,
                Err(ChainError::Invalid(e)) => {
                    // [CHAIN-7]: rejecting is for good; never on a lookup damage sent astray.
                    if let Some(bg) = &self.background {
                        self.verify_coin_verdict(Coins::Validated, &e, &bg.dirty)?;
                    }
                    return self.reject_snapshot(&format!(
                        "block {hash} at height {next}, below the base, is invalid: {e}"
                    ));
                }
                Err(other) => return Err(other),
            };
            // Undo data as for any connected block: after the switch a reorganisation below
            // the old base disconnects these blocks like any other.
            // Written before anything in memory changes, as in `connect`.
            let mut entry = entry.clone();
            entry.undo_pos = Some(self.append_undo(&undo)?);
            entry.status |= VALID | self.judged_mark(next);
            self.persist(&entry)?;
            self.index.insert(hash, entry);
            let flush_every = self.config.flush_every_blocks;
            let Some(bg) = self.background.as_mut() else {
                return Ok(BackgroundOutcome::Idle);
            };
            bg.dirty.extend(changes);
            bg.tip = hash;
            bg.height = next;
            bg.unflushed += 1;
            if bg.unflushed >= flush_every {
                self.flush_background()?;
            }
            done += 1;
        }
    }

    /// The validated chainstate is at the base: compare the UTXO sets and switch or reject.
    fn finish_background(&mut self) -> Result<BackgroundOutcome> {
        let Some(bg) = &self.background else {
            return Ok(BackgroundOutcome::Idle);
        };
        let data = bg.data;
        if bg.tip != data.block_hash {
            return Err(ChainError::Corrupt(format!(
                "background validation reached height {} on {}, not the base {}",
                bg.height, bg.tip, data.block_hash
            )));
        }
        self.flush()?;
        let mut hasher = Sha256Writer::new();
        let mut count = 0_u64;
        self.db.for_each_coin_in(Coins::Validated, |k, v| {
            hasher.update(k);
            hasher.update(v);
            count += 1;
            Ok(())
        })?;
        let hash = hasher.finalize();
        if hash != data.utxo_hash || count != data.coin_count {
            return self.reject_snapshot(&format!(
                "the UTXO set validated from genesis at the base has {count} coins hashing to \
                 {hash}; the snapshot has {} coins hashing to {}",
                data.coin_count, data.utxo_hash
            ));
        }
        self.commit(|db| db.promote_snapshot(data.block_hash.as_bytes()))?;
        self.background = None;
        self.validated_snapshot = Some(data.block_hash);
        tracing::info!(
            base = %data.block_hash,
            height = data.height,
            "background validation reached the UTXO snapshot's base and matched it: the \
             snapshot chainstate is now fully validated"
        );
        Ok(BackgroundOutcome::Validated(data.block_hash))
    }

    /// Background validation contradicted the snapshot: discard the snapshot chainstate, record
    /// the snapshot as rejected, and go on from the validated chainstate.
    fn reject_snapshot(&mut self, reason: &str) -> Result<BackgroundOutcome> {
        let Some(bg) = &self.background else {
            return Ok(BackgroundOutcome::Idle);
        };
        let (data, height) = (bg.data, bg.height);
        self.flush_background()?;
        let mut rejected = self.db.meta(META_SNAPSHOT_REJECTED)?.unwrap_or_default();
        rejected.extend_from_slice(data.block_hash.as_bytes());
        // The snapshot chainstate's undo data above the validated tip came from the rejected
        // set: forget it, so those blocks are connected afresh.
        let from = usize::try_from(height)
            .unwrap_or(usize::MAX)
            .saturating_add(1);
        let mut changed: HashMap<BlockHash, BlockEntry> = self
            .active
            .get(from..)
            .unwrap_or_default()
            .iter()
            .filter_map(|h| self.index.get(h))
            .filter(|e| e.undo_pos.is_some() || e.status & VALID != 0)
            .map(|e| {
                let mut n = e.clone();
                n.undo_pos = None;
                n.status &= !(VALID | JUDGED);
                (n.hash, n)
            })
            .collect();
        // Every block above the base was judged against the rejected set: a valid block spending
        // a coin that set lacked was marked failed, and its descendants with it. Those marks go
        // too, so the validated chainstate judges the blocks again ([CHAIN-6]). An operator's
        // `invalidateblock` stays.
        let judged: Vec<BlockEntry> = self
            .index
            .values()
            .filter(|e| e.height > data.height && e.status & (FAILED | FAILED_CHILD) != 0)
            .filter(|e| self.judged_by_snapshot(e, &data.block_hash, data.height))
            .cloned()
            .collect();
        for e in judged {
            let n = changed.entry(e.hash).or_insert(e);
            n.status &= !(FAILED | FAILED_CHILD);
        }
        let encoded: Vec<(Vec<u8>, Vec<u8>)> = changed
            .values()
            .map(|e| (e.hash.as_bytes().to_vec(), e.encode()))
            .collect();
        let records: Vec<(&[u8], &[u8])> = encoded
            .iter()
            .map(|(k, v)| (k.as_slice(), v.as_slice()))
            .collect();
        // One transaction: the rejection and the index records it implies.
        self.commit(|db| db.reject_snapshot(&rejected, &records))?;
        let msg = format!(
            "UTXO snapshot of block {} at height {} FAILED background validation: {reason}. The \
             snapshot chainstate is discarded and this data directory will not load that \
             snapshot again; the chainstate validated from genesis (height {height}) is the \
             active one. This release's table of trusted snapshots is wrong: report it",
            data.block_hash, data.height
        );
        tracing::error!("{msg}");
        self.reload_index()?;
        // The snapshot is gone from here on, and the caller must hear of it: a move to the best
        // chain that fails now is made at the next start.
        if let Err(e) = self
            .leave_failed_tip()
            .and_then(|()| self.activate_best_chain())
        {
            tracing::warn!(error = %e, "cannot move to the best chain after the rejection");
        }
        Ok(BackgroundOutcome::Rejected(msg))
    }

    /// Whether `entry`, above the snapshot's base, descends from the base with no block on the
    /// way invalidated by the operator ([`MANUAL`]): its failure mark, if any, was decided by the
    /// snapshot chainstate.
    fn judged_by_snapshot(&self, entry: &BlockEntry, base: &BlockHash, base_height: u32) -> bool {
        let mut e = entry;
        loop {
            if e.status & MANUAL != 0 {
                return false;
            }
            if e.height <= base_height {
                return e.height == base_height && e.hash == *base;
            }
            match self.index.get(&e.header.prev_hash) {
                Some(parent) => e = parent,
                None => return false,
            }
        }
    }

    /// Blocks below the snapshot's base that background validation needs next and that are not
    /// stored, lowest first, at most `max` ([CHAIN-6]); empty when no snapshot is being
    /// validated. Unlike [`Chainstate::missing_blocks`], this needs no peer with more work than
    /// the tip: once the snapshot chainstate has caught up with its peers, a block downloader
    /// asks for these from peers that serve full blocks, or background validation never ends.
    pub fn background_blocks_wanted(&self, max: usize) -> Vec<BlockHash> {
        self.background_missing(&self.tip().hash, max)
    }

    /// Blocks below a snapshot's base that background validation needs next and that are not
    /// stored, lowest first, at most `max`, within [`BACKGROUND_WINDOW`] of the validated tip;
    /// empty unless `target` descends from the base.
    pub(crate) fn background_missing(&self, target: &BlockHash, max: usize) -> Vec<BlockHash> {
        let Some(bg) = &self.background else {
            return Vec::new();
        };
        if !self.is_ancestor(&bg.data.block_hash, target) {
            return Vec::new();
        }
        let end = bg
            .data
            .height
            .min(bg.height.saturating_add(BACKGROUND_WINDOW));
        (bg.height.saturating_add(1)..=end)
            .filter_map(|h| self.block_hash(h))
            .filter(|h| self.index.get(h).is_some_and(|e| !e.has_data()))
            .take(max)
            .collect()
    }
}
