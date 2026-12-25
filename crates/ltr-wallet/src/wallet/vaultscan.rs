//! The one-time vault scan ([WAL-15], docs/WALLET.md "Vaults on the main network").
//!
//! While the switch is off ([`treevault::VAULTS_ON_MAIN`]), a wallet on the main network keeps no
//! memo key and reads no vault memo, so a vault made for it in that time by other software (the
//! same words in a wallet where vaults were open) is not followed: its funding transaction is kept,
//! as it spends the wallet's coins, but the vault is not learned, and later payments to the vault
//! or spends of its coins, which touch none of the wallet's ordinary coins, are not kept at all.
//!
//! Once the switch is on, the first sync after the memo key is derived (the first unlock) makes up
//! for it, once:
//!
//! 1. it reads the memos of every transaction the wallet already keeps that spends its own coins:
//!    every funding transaction of a vault this wallet owns is among them, so this alone learns
//!    every such vault, without asking the node for anything;
//! 2. if that learned a vault, it reads again every block the wallet has synced, from its first
//!    synced block (never below the network's first block with value, [`vault_scan_floor`]) up to
//!    the wallet's tip, keeping the transactions that pay one of its vaults or spend a vault coin.
//!    That includes the blocks synced while the scan is under way: every vault is known then, but
//!    not yet every coin, and a transaction that spends a coin the scan has still to find touches
//!    nothing the wallet knows. The scan is done once it has read the wallet's last synced block:
//!    from then on every coin is known before the block that spends it is synced.
//!
//! The scan is recorded under `treevault/scan` ([`VaultScan`]), with the next block to read; each
//! block is committed together with what it found and the next height, so after a crash the scan
//! goes on from there. Ordinary coins are never touched: the scan only adds vault transactions,
//! and the wallet syncs and spends as usual meanwhile. A wallet that holds the memo key before it
//! synced any block (made or restored after the switch, or never synced) records the scan as done
//! at once: its own sync reads every memo. A watch-only wallet has no memo key and learns its
//! vaults from a recovery sheet, whose import scans again from the sheet's height by itself.
//!
//! An older wallet program ignores the record (it is not a key it reads), so the wallet file stays
//! readable by it.

use ltr_primitives::{Block, BlockHash, Transaction};

use super::{Wallet, WalletKind, stage_meta};
use crate::error::{Result, WalletError};
use crate::store::{Batch, TxRecord, TxStatus};
use crate::treevault;

/// The record of the scan.
pub(super) const SCAN_META: &str = "treevault/scan";

/// The one-time vault scan, as the wallet records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultScan {
    /// Under way: the blocks from `next` on are still to be read again, up to the wallet's tip.
    Pending {
        /// The first block it reads.
        from: u32,
        /// The next block to read.
        next: u32,
        /// The block after the last one it reads, as far as known: the wallet's next block when
        /// the scan last read one. It moves on with the wallet's own sync.
        end: u32,
    },
    /// Done, or never needed: the wallet has followed its vaults from block `from` on.
    Done {
        /// The first block the wallet has followed its vaults from.
        from: u32,
    },
}

impl VaultScan {
    /// The encoded length: state (0 under way, 1 done), then `from`, `next`, `end` (u32 LE; 0 when
    /// done).
    const LEN: usize = 13;

    fn encode(self) -> Vec<u8> {
        let (state, from, next, end) = match self {
            Self::Pending { from, next, end } => (0u8, from, next, end),
            Self::Done { from } => (1, from, 0, 0),
        };
        let mut v = Vec::with_capacity(Self::LEN);
        v.push(state);
        for x in [from, next, end] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v
    }

    pub(super) fn decode(b: &[u8]) -> Result<Self> {
        let bad = || WalletError::Db("bad vault scan record".into());
        if b.len() != Self::LEN {
            return Err(bad());
        }
        let word = |i: usize| -> Result<u32> {
            b.get(1 + 4 * i..5 + 4 * i)
                .and_then(|s| <[u8; 4]>::try_from(s).ok())
                .map(u32::from_le_bytes)
                .ok_or_else(bad)
        };
        let (from, next, end) = (word(0)?, word(1)?, word(2)?);
        match b.first() {
            Some(0) if from <= next && next < end => Ok(Self::Pending { from, next, end }),
            Some(1) if next == 0 && end == 0 => Ok(Self::Done { from }),
            _ => Err(bad()),
        }
    }

    /// The next block to read, while under way.
    pub const fn next(self) -> Option<u32> {
        match self {
            Self::Pending { next, .. } => Some(next),
            Self::Done { .. } => None,
        }
    }
}

impl Wallet {
    /// The one-time vault scan's record: `None` until the wallet follows vaults on a network where
    /// they wait for the switch, and never on another network.
    pub fn vault_scan(&self) -> Option<VaultScan> {
        self.tree_vaults.scan
    }

    /// The next block the vault scan reads, while it is under way.
    pub fn vault_scan_next(&self) -> Option<u32> {
        self.tree_vaults.scan.and_then(VaultScan::next)
    }

    /// The block the vault scan could not read at the last sync, while it is under way: a pruned
    /// node no longer has it, or the node did not answer. Not kept in the wallet database.
    pub fn vault_scan_stopped_at(&self) -> Option<u32> {
        self.tree_vaults
            .scan_stopped
            .filter(|h| self.vault_scan_next() == Some(*h))
    }

    /// The vault scan could not read its next block. Returns whether that is news (it had not
    /// stopped there before).
    pub fn note_vault_scan_stop(&mut self) -> bool {
        let before = self.vault_scan_stopped_at();
        self.tree_vaults.scan_stopped = self.vault_scan_next();
        self.vault_scan_stopped_at() != before
    }

    /// The lowest block a vault scan reads on this wallet's network: the first block whose outputs
    /// can hold value ([`treevault::MAIN_VAULT_SCAN_FLOOR`] on main).
    pub fn vault_scan_floor(&self) -> u32 {
        self.params.launch_free_blocks.saturating_add(1)
    }

    fn stage_vault_scan(&mut self, s: VaultScan, batch: &mut Batch) {
        stage_meta(batch, SCAN_META.into(), Some(s.encode()));
        self.tree_vaults.scan = Some(s);
    }

    /// With the memo key just derived: a wallet that has synced no block has nothing to read
    /// again, so its scan is done from its birth height.
    pub(super) fn vault_scan_on_unlock(&mut self, batch: &mut Batch) {
        if self.tree_vaults.scan.is_none()
            && treevault::behind_switch(self.network())
            && self.blocks.is_empty()
        {
            self.stage_vault_scan(VaultScan::Done { from: self.birth }, batch);
        }
    }

    /// Start the vault scan if it is due (an HD wallet on a network behind the switch, the switch
    /// on, the memo key held, no scan recorded): learn the vaults whose memos the kept
    /// transactions carry, and record the scan, done at once when there is no vault to look for.
    /// Returns the next block to read while the scan is under way.
    pub fn vault_scan_start(&mut self) -> Result<Option<u32>> {
        let net = self.network();
        if self.tree_vaults.scan.is_none()
            && self.kind == WalletKind::Hd
            && treevault::behind_switch(net)
            && treevault::available(net)
            && self.tree_vaults.memo_key.is_some()
        {
            let mut batch = Batch::default();
            let learned = self.learn_vault_memos_from_history(&mut batch);
            let from = self
                .vault_scan_floor()
                .max(self.first_synced_height().unwrap_or(self.birth));
            let end = self.next_sync_height();
            let s = if self.tree_vaults.records.is_empty() || from >= end {
                VaultScan::Done { from }
            } else {
                VaultScan::Pending {
                    from,
                    next: from,
                    end,
                }
            };
            self.stage_vault_scan(s, &mut batch);
            self.store.commit(&batch)?;
            tracing::info!(learned, ?s, "the one-time vault scan starts");
        }
        Ok(self.vault_scan_next())
    }

    /// Read the memos of every kept transaction that spends this wallet's coins, oldest first.
    /// Returns how many vaults it learned.
    fn learn_vault_memos_from_history(&mut self, batch: &mut Batch) -> usize {
        let mut kept: Vec<(u32, u32, Option<u32>, Transaction)> = self
            .txs
            .values()
            .filter_map(|r| match r.status {
                TxStatus::Confirmed { height, pos } => {
                    Some((height, pos, Some(height), r.tx.clone()))
                }
                TxStatus::Pending => Some((u32::MAX, 0, None, r.tx.clone())),
                TxStatus::Dropped => None,
            })
            .collect();
        kept.sort_by_key(|(h, pos, _, _)| (*h, *pos));
        let before = self.tree_vaults.records.len();
        for (_, _, height, tx) in kept {
            if self.spends_mine(&tx) {
                self.learn_vault_memos(&tx, height, batch);
            }
        }
        self.tree_vaults.records.len().saturating_sub(before)
    }

    /// Read again the block at `height` for the vault scan: it must be the scan's next block and
    /// the block this wallet synced there (`hash`). Keeps every transaction of it that pays one of
    /// the wallet's vaults or spends a vault coin, and records the next height, in one commit. The
    /// scan is done when no synced block is left to read. Returns how many transactions it kept.
    pub fn apply_vault_scan_block(
        &mut self,
        height: u32,
        hash: BlockHash,
        block: &Block,
    ) -> Result<usize> {
        let Some(VaultScan::Pending { from, next, .. }) = self.tree_vaults.scan else {
            return Err(WalletError::Invalid("no vault scan is under way".into()));
        };
        if height != next {
            return Err(WalletError::Invalid(format!(
                "the vault scan reads block {next}, not {height}"
            )));
        }
        if self.block_hash(height) != Some(hash) || block.hash() != hash {
            return Err(WalletError::Invalid(format!(
                "block {hash} is not the block this wallet synced at height {height}"
            )));
        }
        let mut batch = Batch::default();
        let mut found = 0;
        for (pos, tx) in block.txs.iter().enumerate() {
            if self.spends_mine(tx) {
                self.learn_vault_memos(tx, Some(height), &mut batch);
            }
            let txid = tx.txid();
            // A transaction kept as confirmed is where it belongs. One kept as pending or dropped
            // (seen in the mempool while the node was on another branch) is in this block.
            let confirmed = self
                .txs
                .get(&txid)
                .is_some_and(|r| matches!(r.status, TxStatus::Confirmed { .. }));
            if confirmed || !self.touches_vault(tx) {
                continue;
            }
            self.drop_conflicts(tx, &mut batch);
            let rec = TxRecord {
                tx: tx.clone(),
                status: TxStatus::Confirmed {
                    height,
                    pos: u32::try_from(pos).unwrap_or(u32::MAX),
                },
                time: block.header.time,
            };
            self.txs.insert(txid, rec.clone());
            batch.txs.push(rec);
            self.mark_used(tx, &mut batch);
            found += 1;
        }
        if found > 0 {
            self.look_again();
        }
        let after = next.saturating_add(1);
        // Up to the wallet's tip as it is now, not as it was when the scan started: a block synced
        // since then can spend a coin that this scan had not found yet.
        let end = self.next_sync_height();
        let s = if after >= end {
            VaultScan::Done { from }
        } else {
            VaultScan::Pending {
                from,
                next: after,
                end,
            }
        };
        self.stage_vault_scan(s, &mut batch);
        self.store.commit(&batch)?;
        if after >= end {
            tracing::info!(from, end, "the one-time vault scan is done");
        }
        Ok(found)
    }

    /// Blocks from `from` on are being undone: the sync applies them again with every vault known,
    /// so the scan no longer reads them (and is done if nothing below them is left).
    pub(super) fn clamp_vault_scan(&mut self, from: u32, batch: &mut Batch) {
        if let Some(VaultScan::Pending {
            from: first,
            next,
            end,
        }) = self.tree_vaults.scan
            && from < end
        {
            let s = if next >= from {
                VaultScan::Done { from: first }
            } else {
                VaultScan::Pending {
                    from: first,
                    next,
                    end: from,
                }
            };
            self.stage_vault_scan(s, batch);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_scan_record_round_trips_and_refuses_what_it_cannot_be() {
        // covers: [WAL-15]
        for s in [
            VaultScan::Pending {
                from: 4_321,
                next: 5_000,
                end: 90_000,
            },
            VaultScan::Done { from: 17 },
        ] {
            assert_eq!(VaultScan::decode(&s.encode()).unwrap(), s);
        }
        let ok = VaultScan::Pending {
            from: 1,
            next: 2,
            end: 3,
        }
        .encode();
        for bad in [
            vec![],
            ok[..12].to_vec(),
            [ok.clone(), vec![0]].concat(),
            // next past end, from past next, an unknown state, a done record with a cursor
            [
                vec![0],
                1u32.to_le_bytes().to_vec(),
                3u32.to_le_bytes().to_vec(),
                3u32.to_le_bytes().to_vec(),
            ]
            .concat(),
            [
                vec![0],
                3u32.to_le_bytes().to_vec(),
                2u32.to_le_bytes().to_vec(),
                4u32.to_le_bytes().to_vec(),
            ]
            .concat(),
            [vec![2], ok[1..].to_vec()].concat(),
            [vec![1], ok[1..].to_vec()].concat(),
        ] {
            assert!(VaultScan::decode(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_previous_reader_passes_over_the_scan_record() {
        // covers: [WAL-15]
        // The record's key is none of the keys a wallet program of the previous release reads
        // (load_contents: it takes the vault keys below and ignores every other key it does not
        // know), so a wallet file with it still opens there.
        for read in [
            "treevault/r/",
            "treevault/next",
            "treevault/rk",
            "treevault/memokey",
        ] {
            assert!(!SCAN_META.starts_with(read) && SCAN_META != read, "{read}");
        }
    }
}

#[cfg(test)]
#[path = "vaultscan_tests.rs"]
mod chain_tests;
