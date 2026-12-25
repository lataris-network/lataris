//! Judging stored blocks again after an upgrade past a rule's height ([CHAIN-8]).
//!
//! A release that does not know the height of a scheduled rule connects blocks above it without that
//! rule. When a release that knows it opens the chain, those blocks are judged again, and the first
//! that breaks the rule is left as an invalid block is. Two things tell which blocks: the database
//! records the heights its chain was judged under ([`META_RULE_HEIGHTS`]), and a block connected at or
//! above such a height carries [`JUDGED`], which releases from before the record do not set. The mark
//! is what finds the blocks of an operator who upgraded, went back and upgraded again.

use std::time::{Duration, Instant};

use ltr_primitives::TxOut;
use ltr_storage::META_RULE_HEIGHTS;

use super::{Chainstate, Result};
use crate::error::ChainError;
use crate::index::{BlockEntry, FAILED, JUDGED};

/// How often progress is logged.
const LOG_EVERY: Duration = Duration::from_secs(5);

/// The stored form of scheduled rules (`Params::scheduled_rules`): `rule u8 ‖ height u32` each.
fn encode_rules(rules: &[(u8, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rules.len() * 5);
    for (rule, from) in rules {
        out.push(*rule);
        out.extend_from_slice(&from.to_le_bytes());
    }
    out
}

/// Inverse of [`encode_rules`]. Bytes of another form record nothing: the blocks are judged again.
fn decode_rules(bytes: &[u8]) -> Vec<(u8, u32)> {
    let (rules, rest) = bytes.as_chunks::<5>();
    if !rest.is_empty() {
        return Vec::new();
    }
    rules
        .iter()
        .map(|[rule, a, b, c, d]| (*rule, u32::from_le_bytes([*a, *b, *c, *d])))
        .collect()
}

impl Chainstate {
    /// [`JUDGED`] for a block this release connects at or above the height of a scheduled rule;
    /// nothing below, or on a network without one.
    pub(super) fn judged_mark(&self, height: u32) -> u8 {
        if self.params.scheduled_rules().any(|(_, h)| h <= height) {
            JUDGED
        } else {
            0
        }
    }

    /// [CHAIN-8]: judge again the active blocks that were connected without a rule this release
    /// schedules at or below their height. The first that breaks one is marked invalid and the chain
    /// goes back to its parent; the caller moves on to the best chain.
    ///
    /// Only witnesses depend on a scheduled height ([BLK-12]), so only they are verified, against the
    /// outputs in the undo data: nothing is disconnected to judge a block. The record is written last,
    /// so a start that stopped on the way begins again.
    ///
    /// On a network without a scheduled rule nothing is read or written.
    pub(super) fn judge_again(&mut self) -> Result<()> {
        let rules: Vec<(u8, u32)> = self.params.scheduled_rules().collect();
        let Some(first) = rules.iter().map(|(_, from)| *from).min() else {
            return Ok(());
        };
        let known = decode_rules(&self.db.meta(META_RULE_HEIGHTS)?.unwrap_or_default());
        // The lowest height from which a rule is new to this chain, or starts earlier than recorded.
        let new_from = rules
            .iter()
            .filter(|(rule, from)| !known.iter().any(|(r, f)| r == rule && f <= from))
            .map(|(_, from)| *from)
            .min();
        // [CHAIN-6]: background validation has yet to connect these, and applies the present rules.
        let snapshot = self.snapshot();
        let unvalidated = |e: &BlockEntry| {
            snapshot.is_some_and(|s| e.height > s.validated_height && e.height <= s.base_height)
        };
        let blocks: Vec<BlockEntry> = self
            .active
            .get(first as usize..)
            .unwrap_or_default()
            .iter()
            .filter_map(|h| self.index.get(h))
            .filter(|e| e.status & JUDGED == 0 || new_from.is_some_and(|from| e.height >= from))
            .filter(|e| !unvalidated(e))
            .cloned()
            .collect();
        if let Some(e) = blocks
            .iter()
            .find(|e| e.data_pos.is_none() || e.undo_pos.is_none())
        {
            return Err(ChainError::Unjudged {
                from: new_from.unwrap_or(first),
                block: e.hash,
                height: e.height,
            });
        }
        self.judge_blocks(blocks)?;
        if known != rules {
            self.commit(|db| db.put_meta(META_RULE_HEIGHTS, &encode_rules(&rules)))?;
        }
        Ok(())
    }

    /// Judge `blocks`, active and in height order, up to the first invalid one, and leave that.
    fn judge_blocks(&mut self, blocks: Vec<BlockEntry>) -> Result<()> {
        let (Some(from), Some(to)) = (blocks.first(), blocks.last()) else {
            return Ok(());
        };
        let (from, to, count) = (from.height, to.height, blocks.len());
        tracing::info!(
            from,
            to,
            count,
            "this release applies a rule from a height below the stored tip: judging the blocks \
             connected without it again"
        );
        let mut logged = Instant::now();
        let mut judged = Vec::with_capacity(count);
        let mut invalid = None;
        for mut e in blocks {
            #[cfg(test)]
            super::judge_tests::JUDGED_AGAIN.with(|n| n.set(n.get() + 1));
            match self.judge_stored(&e) {
                Ok(()) => {}
                Err(ChainError::Invalid(why)) => {
                    invalid = Some((e, why));
                    break;
                }
                Err(other) => return Err(other),
            }
            if logged.elapsed() >= LOG_EVERY {
                logged = Instant::now();
                tracing::info!(height = e.height, to, "judging stored blocks again");
            }
            e.status |= JUDGED;
            judged.push(e);
        }
        self.persist_all(&judged)?;
        for e in judged {
            self.index.insert(e.hash, e);
        }
        let Some((e, why)) = invalid else {
            tracing::info!(from, to, "the stored blocks keep the rules of this release");
            return Ok(());
        };
        tracing::warn!(
            block = %e.hash,
            height = e.height,
            tip = to,
            error = %why,
            "a stored block breaks a rule of this release: leaving it and the blocks on it"
        );
        // [CHAIN-6]: nothing at or below a snapshot's base leaves the active chain. The mark makes
        // background validation reject the snapshot.
        if self.below_snapshot_base(&e.header.prev_hash).is_some() {
            return self.mark_failed_from(e.hash, FAILED);
        }
        self.leave_block(e.hash, FAILED)
    }

    /// Verify the witnesses of a connected block under the rules of its height, with the outputs its
    /// undo data holds.
    pub(super) fn judge_stored(&self, e: &BlockEntry) -> Result<()> {
        let missing = || ChainError::Corrupt(format!("no data for {}", e.hash));
        let block = self.read_block(&e.hash)?.ok_or_else(missing)?;
        let mut coins = self.read_undo(&e.hash)?.ok_or_else(missing)?.into_iter();
        let mut spent = Vec::with_capacity(block.txs.len());
        for (i, tx) in block.txs.iter().enumerate() {
            if tx.is_coinbase() {
                continue;
            }
            let outputs: Vec<TxOut> = coins
                .by_ref()
                .take(tx.inputs.len())
                .map(|c| c.output)
                .collect();
            if outputs.len() != tx.inputs.len() {
                return Err(ChainError::Corrupt("undo data too short".into()));
            }
            spent.push((i, outputs));
        }
        if coins.next().is_some() {
            return Err(ChainError::Corrupt("undo data too long".into()));
        }
        self.verify_witnesses(&block, e.height, &spent)
    }
}
