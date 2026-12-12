//! Following the node: undo what left its active chain, apply what joined it, refresh the
//! mempool view.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_consensus::asert::{Anchor, next_bits};
use ltr_consensus::params::MTP_WINDOW;
use ltr_consensus::validation::{
    HeaderContext, check_block, check_header_contextual, check_pow, median_time_past,
};
use ltr_primitives::{Block, BlockHash, BlockHeader};

use crate::{Event, Explorer, ExplorerError, MempoolTx, MempoolView, Result};

/// Seconds since the Unix epoch on this machine's clock (0 if the clock is before 1970).
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The indexed header at `height`.
fn header_at(ex: &Explorer, height: u32) -> Result<BlockHeader> {
    let missing = || ExplorerError::Corrupt(format!("no block {height}"));
    let hash = ex.index.hash_at(height)?.ok_or_else(missing)?;
    Ok(ex.index.block(&hash)?.ok_or_else(missing)?.header)
}

/// The median time past of the indexed block at `height` ([BLK-7]).
fn mtp_at(ex: &Explorer, height: u32) -> Result<u64> {
    let span = u32::try_from(MTP_WINDOW.saturating_sub(1)).unwrap_or(u32::MAX);
    let times = (height.saturating_sub(span)..=height)
        .map(|h| header_at(ex, h).map(|hd| hd.time))
        .collect::<Result<Vec<u64>>>()?;
    Ok(median_time_past(&times))
}

/// Check a block the node served before indexing it (review finding R-16): it is the block asked
/// for (block 0 must be this network's genesis block, transactions included), its header meets
/// its own target, that target is the one the chain requires ([DIFF-1], [BLK-6], from the
/// explorer's own copy of the earlier headers), its time is after its parent's median time past
/// ([BLK-7]) and at most two hours ahead of `now` ([BLK-8]), its RandomX proof of work under the
/// key its own index gives it ([POW-1]–[POW-3]), and its transactions are the ones the header
/// commits to, within the weight and structure rules ([BLK-2]–[BLK-5]). Signatures and spends are
/// not checked: the explorer trusts its node for those, and says so.
pub fn verify_block(
    ex: &Explorer,
    block: &Block,
    hash: &BlockHash,
    height: u32,
    parent: Option<(u32, BlockHash)>,
    now: u64,
) -> Result<()> {
    let refuse = |why: String| {
        Err(ExplorerError::Rejected(format!(
            "block {height} ({hash}): {why}"
        )))
    };
    if block.hash() != *hash {
        return refuse(format!("its header hashes to {}", block.hash()));
    }
    if height == 0 {
        // The header hash does not cover the transactions: compare the whole block.
        if *block != ex.params.genesis {
            return refuse("not this network's genesis block".into());
        }
        return Ok(());
    }
    if let Err(e) = check_block(block, ex.params) {
        return refuse(e.to_string());
    }
    let Some((parent_height, parent_hash)) = parent else {
        return refuse("no parent in the index".into());
    };
    // [POW-2]: the key is the indexed block at the seed height, an ancestor of the parent.
    let s = ex.params.seed_height(height);
    let seed = if s == 0 {
        ex.params.genesis_hash
    } else {
        header_at(ex, s)?.hash()
    };
    match check_pow(&block.header, &seed, ex.params) {
        Ok(()) => {}
        // Not checked now (no memory for a cache): try the block again later, never refuse it for that.
        Err(e @ ltr_consensus::ConsensusError::PowUnavailable(_)) => {
            return Err(ExplorerError::Node(format!("block {height}: {e}")));
        }
        Err(e) => return refuse(e.to_string()),
    }
    let parent_row = ex
        .index
        .block(&parent_hash)?
        .ok_or_else(|| ExplorerError::Corrupt("tip without block".into()))?;
    let anchor = if parent_height == 0 {
        Anchor {
            time: 0,
            bits: ex.params.genesis.header.bits,
        }
    } else {
        let a = header_at(ex, ex.params.asert_anchor_height(parent_height))?;
        Anchor {
            time: a.time,
            bits: a.bits,
        }
    };
    let ctx = HeaderContext {
        height,
        expected_bits: next_bits(ex.params, parent_height, parent_row.header.time, anchor),
        parent_mtp: mtp_at(ex, parent_height)?,
    };
    if let Err(e) = check_header_contextual(&block.header, &ctx, now) {
        return refuse(e.to_string());
    }
    Ok(())
}

/// Verify the block at `height` ([`verify_block`]) and index it. A block the index cannot apply
/// (it spends an output the index does not hold or holds as spent, or pays out more than it
/// spends) is refused in the same way: the node vouched for a block that cannot be right.
pub fn accept_block(
    ex: &Explorer,
    block: &Block,
    hash: &BlockHash,
    height: u32,
    parent: Option<(u32, BlockHash)>,
    now: u64,
) -> Result<()> {
    verify_block(ex, block, hash, height, parent, now)?;
    match ex.index.connect(block, height) {
        Ok(_) => Ok(()),
        Err(ExplorerError::Corrupt(why)) => Err(ExplorerError::Rejected(format!(
            "block {height} ({hash}): it does not apply to the indexed chain: {why}"
        ))),
        Err(e) => Err(e),
    }
}

/// What one round did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Round {
    /// Blocks applied.
    pub connected: u32,
    /// Blocks undone.
    pub disconnected: u32,
}

/// How many blocks at the top of the index the node's active chain no longer holds; `None`
/// when that is more than the explorer undoes ([`Explorer::max_reorg`]). Reads only.
fn blocks_to_undo(ex: &Explorer, tip: Option<(u32, BlockHash)>) -> Result<Option<u32>> {
    let mut depth = 0u32;
    let mut at = tip;
    while let Some((h, hash)) = at {
        if ex.node.hash_at(h)? == Some(hash) {
            break;
        }
        if depth >= ex.max_reorg() {
            return Ok(None);
        }
        depth = depth.saturating_add(1);
        at = match h.checked_sub(1) {
            Some(p) => Some((p, header_at(ex, h)?.prev_hash)),
            None => None,
        };
    }
    Ok(Some(depth))
}

/// Undo up to `depth` blocks from `tip` that the node's active chain no longer holds, counting
/// them in `undone` and moving `tip` down. Each undo writes its own entry in the reorganisation
/// log, in the same write transaction ([`crate::index::Index::disconnect`]).
fn undo_blocks(
    ex: &Explorer,
    tip: &mut Option<(u32, BlockHash)>,
    depth: u32,
    undone: &mut u32,
) -> Result<()> {
    for _ in 0..depth {
        let Some((h, hash)) = *tip else { break };
        if ex.node.hash_at(h)? == Some(hash) {
            break; // the node moved back meanwhile
        }
        let block = ex.node.block(&hash)?;
        ex.index.disconnect(&block, h, unix_now())?;
        *undone = undone.saturating_add(1);
        *tip = ex.index.tip()?;
    }
    Ok(())
}

/// End a round on a refusal: record why (for the summary, health and every page), keep the
/// mempool view current, and pass the error on.
fn refused(ex: &Explorer, e: ExplorerError, node_height: u32) -> Result<Round> {
    if let ExplorerError::Rejected(why) = &e {
        if ex.rejected().as_deref() != Some(why) {
            tracing::error!(reason = %why, "refusing what the node served");
        }
        ex.set_rejected(Some(why.clone()));
    }
    ex.set_synced(false, node_height);
    if let Err(m) = refresh_mempool(ex) {
        tracing::warn!(error = %m, "mempool refresh failed");
    }
    Err(e)
}

/// Bring the index up to the node's tip (or until `stop`), then refresh the mempool view.
pub fn sync_once(ex: &Explorer, stop: &AtomicBool) -> Result<Round> {
    let mut round = Round::default();
    let node_best = ex.node.best_hash()?;
    let mut tip = ex.index.tip()?;
    if tip.map(|t| t.1) == Some(node_best) {
        ex.set_rejected(None); // the node is back on the explorer's tip
        ex.set_synced(true, tip.map_or(0, |t| t.0));
        refresh_mempool(ex)?;
        return Ok(round);
    }
    let node_height = ex.node.height()?;
    // Undo our blocks that are no longer on the node's active chain, unless there are too many.
    let Some(depth) = blocks_to_undo(ex, tip)? else {
        let why = format!(
            "the node's chain leaves the indexed one more than {} blocks below its tip; the \
             explorer undoes at most that many (--max-reorg)",
            ex.max_reorg()
        );
        return refused(ex, ExplorerError::Rejected(why), node_height);
    };
    let mut undone = 0;
    let undo = undo_blocks(ex, &mut tip, depth, &mut undone);
    if undone > 0 {
        // Announced even when undoing stopped part way: these blocks did leave the index (and
        // the log already holds them).
        let height = tip.map_or(0, |t| t.0);
        round.disconnected = undone;
        tracing::info!(undone = round.disconnected, fork = height, "reorganisation");
        ex.emit(Event::Reorg { height });
    }
    undo?;
    // Apply the node's blocks above the fork.
    let started = Instant::now();
    let mut refusal = None;
    while !stop.load(Ordering::Relaxed) {
        let next = tip.map_or(0, |t| t.0 + 1);
        if next > node_height {
            break;
        }
        let Some(hash) = ex.node.hash_at(next)? else {
            break;
        };
        let block = ex.node.block(&hash)?;
        if tip.is_some_and(|t| block.header.prev_hash != t.1) {
            break; // the node reorganised meanwhile: the next round handles it
        }
        if let Err(e) = accept_block(ex, &block, &hash, next, tip, unix_now()) {
            refusal = Some(e); // after announcing the blocks this round did index
            break;
        }
        ex.set_rejected(None);
        round.connected += 1;
        tip = Some((next, hash));
        if round.connected.is_multiple_of(1000) {
            tracing::info!(height = next, node_height, "indexing");
        }
    }
    if let Some((height, hash)) = tip
        && round.connected > 0
    {
        if round.connected > 1 {
            tracing::info!(
                blocks = round.connected,
                height,
                ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "indexed"
            );
        }
        ex.emit(Event::Block { height, hash });
    }
    if let Some(e) = refusal {
        return refused(ex, e, node_height);
    }
    let synced = tip.is_some_and(|t| t.0 >= node_height);
    ex.set_synced(synced, node_height);
    refresh_mempool(ex)?;
    Ok(round)
}

fn refresh_mempool(ex: &Explorer) -> Result<()> {
    let entries = ex.node.mempool()?;
    let old = ex.mempool();
    let mut txs = HashMap::with_capacity(entries.len());
    for e in entries {
        let (tx, effects) = match old.txs.get(&e.txid) {
            Some(t) => (Arc::clone(&t.tx), t.effects.clone()),
            None => match ex.node.tx(&e.txid, None)? {
                Some(tx) => (Arc::new(tx), None),
                None => continue, // left the mempool meanwhile
            },
        };
        let mut m = MempoolTx::new(tx, e.fee, e.vsize, e.time);
        m.effects = effects;
        txs.insert(e.txid, m);
    }
    let changed = txs.len() != old.txs.len() || txs.keys().any(|k| !old.txs.contains_key(k));
    if !changed && !old.incomplete() {
        // Nothing to work out again: the same view, read now.
        ex.set_mempool(old);
        return Ok(());
    }
    let view = MempoolView::new(txs, |op| {
        Ok(ex.index.output(op)?.map(|row| (row.value, row.lock)))
    })?;
    if changed {
        ex.emit(Event::Mempool {
            count: view.txs.len(),
            vsize: view.vsize(),
        });
    }
    ex.set_mempool(Arc::new(view));
    Ok(())
}

/// Follow the node until `stop` is set, checking every `poll`.
pub fn run(ex: &Explorer, poll: Duration, stop: &AtomicBool) {
    let mut failing = false;
    while !stop.load(Ordering::Relaxed) {
        match sync_once(ex, stop) {
            Ok(_) => {
                if failing {
                    tracing::info!("node reachable again");
                }
                failing = false;
            }
            Err(e) => {
                if !failing {
                    tracing::warn!(error = %e, "sync failed; retrying");
                }
                failing = true;
                ex.set_synced(false, ex.node_height());
            }
        }
        std::thread::sleep(poll);
    }
}
