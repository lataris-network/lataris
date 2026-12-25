//! The wallet's vaults while it reads its blocks again ([WAL-15]).
//!
//! A rescan takes every block back, and the wallet's transactions wait for theirs to be read once
//! more. For a balance that is a matter of patience. For a vault it is not: a claim that a block has
//! held for a year would look like one that is being made now, and one that is being made now could
//! not be answered, because the coins it takes would count as unconfirmed until their block is read
//! again. So a rescan records which transactions of the wallet's vaults were in a block, at which
//! height, and the tip it had reached ([`Reread`], meta record `treevault/reread`). Until the rescan
//! is done the vaults are read with that ([`Wallet::settled_height`], [`Wallet::followed_tip`]), and
//! the sync looks at the mempool now and then for spends of their coins
//! ([`Wallet::look_at_vault_spends`]). A reorganisation takes a transaction off the record. A wallet
//! that knows a vault from its sheet only, or is restored from its words, has nothing recorded: the
//! sync looks at the mempool all the same, for the coins it has read so far.
//!
//! An older wallet program ignores the record, as it ignores the one-time scan's.

use std::collections::{BTreeMap, HashSet};

use ltr_crypto::hash::Hash256;
use ltr_primitives::{OutPoint, Transaction, Txid};

use super::{MempoolRead, Wallet, sent_since, stage_meta};
use crate::error::{Result, WalletError};
use crate::store::{Batch, TxRecord, TxStatus};

/// The record of the vaults' transactions while blocks are read again.
pub(super) const REREAD_META: &str = "treevault/reread";

/// What the wallet knew of its vaults when it began to read its blocks again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Reread {
    /// The tip it had synced.
    tip: u32,
    /// The transactions that pay a vault or spend its coins, with the height of their block.
    txs: BTreeMap<Txid, u32>,
}

impl Reread {
    fn encode(&self) -> Vec<u8> {
        let mut v = self.tip.to_le_bytes().to_vec();
        for (txid, height) in &self.txs {
            v.extend_from_slice(txid.as_bytes());
            v.extend_from_slice(&height.to_le_bytes());
        }
        v
    }

    pub(super) fn decode(b: &[u8]) -> Result<Self> {
        let bad = || WalletError::Db("bad vault reread record".into());
        let word = |b: &[u8]| <[u8; 4]>::try_from(b).map(u32::from_le_bytes);
        let (tip, rest) = b.split_at_checked(4).ok_or_else(bad)?;
        let (entries, []) = rest.as_chunks::<36>() else {
            return Err(bad());
        };
        let mut txs = BTreeMap::new();
        for e in entries {
            let (txid, height) = e.split_at(32);
            let txid = Txid(Hash256::from_slice(txid).ok_or_else(bad)?);
            txs.insert(txid, word(height).map_err(|_| bad())?);
        }
        Ok(Self {
            tip: word(tip).map_err(|_| bad())?,
            txs,
        })
    }
}

impl Wallet {
    /// Start to read the blocks above `keep` (`None`: all) again, in `batch`: they are taken back,
    /// and what is known of the vaults is recorded. [`Wallet::rescanning`] once it is committed.
    /// Returns how many blocks were taken back.
    pub(super) fn begin_rescan(&mut self, keep: Option<u32>, batch: &mut Batch) -> usize {
        let tip = self.followed_tip();
        Self::stage_rescanning(batch);
        // A second rescan before the first is done: what the first recorded still holds.
        let mut now = std::mem::take(&mut self.tree_vaults.reread);
        let (removed, affected) = self.stage_rollback(keep, batch);
        for (txid, height) in affected {
            if self
                .txs
                .get(&txid)
                .is_some_and(|r| self.touches_vault(&r.tx))
            {
                now.txs.insert(txid, height);
            }
        }
        if now.txs.is_empty() {
            now = Reread::default();
        } else {
            now.tip = tip.unwrap_or(0);
        }
        self.stage_reread(now, batch);
        removed
    }

    fn stage_reread(&mut self, r: Reread, batch: &mut Batch) {
        let value = (r != Reread::default()).then(|| r.encode());
        stage_meta(batch, REREAD_META.into(), value);
        self.tree_vaults.reread = r;
    }

    /// The rescan is done, in `batch`.
    pub(super) fn end_reread(&mut self, batch: &mut Batch) {
        self.stage_reread(Reread::default(), batch);
    }

    /// These transactions are in no block any more, or not for certain.
    pub(super) fn forget_reread(&mut self, txids: &[Txid], batch: &mut Batch) {
        if txids
            .iter()
            .any(|t| self.tree_vaults.reread.txs.contains_key(t))
        {
            let mut r = std::mem::take(&mut self.tree_vaults.reread);
            r.txs.retain(|t, _| !txids.contains(t));
            self.stage_reread(r, batch);
        }
    }

    /// Take the transactions that are in the mempool (`present`) off the record: no block holds them.
    pub(super) fn forget_waiting(&mut self, present: &HashSet<Txid>, batch: &mut Batch) {
        let waits: Vec<Txid> = (self.tree_vaults.reread.txs.keys())
            .filter(|t| present.contains(t))
            .copied()
            .collect();
        self.forget_reread(&waits, batch);
    }

    /// The height of the block that holds the vault transaction `r`: its own, or, while blocks are
    /// read again, the one it had before. `None` while no block holds it.
    pub(super) fn settled_height(&self, txid: &Txid, r: &TxRecord) -> Option<u32> {
        match r.status {
            TxStatus::Confirmed { height, .. } => Some(height),
            TxStatus::Pending => self.tree_vaults.reread.txs.get(txid).copied(),
            TxStatus::Dropped => None,
        }
    }

    /// The highest block this wallet has followed the chain to: its synced tip, or, while it reads
    /// blocks again, the tip it had before if that is higher.
    pub fn followed_tip(&self) -> Option<u32> {
        let before = Some(self.tree_vaults.reread.tip).filter(|t| *t > 0);
        self.synced_height().max(before)
    }

    /// Whether the sync looks at the mempool for spends of the vaults' coins before it has read
    /// every block: the wallet has a vault, and reads its blocks again or, restored from its words,
    /// for the first time.
    pub(crate) fn watches_vault_spends(&self) -> bool {
        (self.rescanning || self.restore_scanning()) && !self.tree_vaults.records.is_empty()
    }

    /// The transactions of the node's mempool (`present`: all their ids) that the wallet neither
    /// keeps nor has looked at since it learned of a vault or of a coin of one.
    pub(crate) fn unlooked_mempool(&self, present: &HashSet<Txid>) -> Vec<Txid> {
        present
            .iter()
            .filter(|t| !self.txs.contains_key(t) && !self.tree_vaults.looked.contains(t))
            .copied()
            .collect()
    }

    /// What the wallet passed over in the mempool may concern it after all: it has learned of a
    /// vault, or of a transaction of one.
    pub(super) fn look_again(&mut self) {
        self.mempool_seen.clear();
        self.tree_vaults.looked.clear();
    }

    /// Take from `fetched`, transactions of the node's mempool as read `read` found it (`present`:
    /// all their ids), those that spend a coin of a vault, while blocks are still being read; one
    /// that was dropped and is there again waits again. A transaction that spends the same coins and
    /// is not there has lost its place to it and is dropped, unless this wallet broadcast it since
    /// the read began. Nothing else is taken for dropped: what is in no mempool may be in a block
    /// that is not read yet. The read that follows the last block decides
    /// ([`Wallet::update_mempool`]).
    pub(crate) fn look_at_vault_spends(
        &mut self,
        read: MempoolRead,
        present: &HashSet<Txid>,
        fetched: Vec<Transaction>,
    ) -> Result<()> {
        if read.0 <= self.mempool_applied {
            return Ok(());
        }
        let mut batch = Batch::default();
        self.forget_waiting(present, &mut batch);
        let looked: Vec<Txid> = fetched.iter().map(Transaction::txid).collect();
        for tx in fetched {
            let txid = tx.txid();
            if self.txs.contains_key(&txid) || !self.touches_vault(&tx) {
                continue;
            }
            let rec = TxRecord {
                tx: tx.clone(),
                status: TxStatus::Pending,
                time: super::now(),
            };
            self.txs.insert(txid, rec.clone());
            batch.txs.push(rec);
            self.mark_used(&tx, &mut batch);
        }
        // What this wallet sent since the read began, and which the read does not show.
        let ours = self.spent_by(|t, r| {
            r.status == TxStatus::Pending
                && !present.contains(t)
                && sent_since(&self.own_broadcasts, t, read.0)
        });
        let back = self.those(|t, r| {
            r.status == TxStatus::Dropped
                && present.contains(t)
                && self.touches_vault(&r.tx)
                && !spends_any(&r.tx, &ours)
        });
        self.set_status(&back, TxStatus::Pending, &mut batch);
        let held = self.spent_by(|t, r| {
            r.status == TxStatus::Pending && present.contains(t) && self.touches_vault(&r.tx)
        });
        let lost = self.those(|t, r| {
            r.status == TxStatus::Pending
                && !present.contains(t)
                && !sent_since(&self.own_broadcasts, t, read.0)
                && spends_any(&r.tx, &held)
        });
        self.forget_reread(&lost, &mut batch);
        self.set_status(&lost, TxStatus::Dropped, &mut batch);
        self.store.commit(&batch)?;
        self.tree_vaults.looked.retain(|t| present.contains(t));
        self.tree_vaults.looked.extend(looked);
        Ok(())
    }

    /// The wallet's transactions that `which` says.
    fn those(&self, which: impl Fn(&Txid, &TxRecord) -> bool) -> Vec<Txid> {
        let txs = self.txs.iter().filter(|(t, r)| which(t, r));
        txs.map(|(t, _)| *t).collect()
    }

    /// The outputs those transactions spend.
    fn spent_by(&self, which: impl Fn(&Txid, &TxRecord) -> bool) -> HashSet<OutPoint> {
        let txs = self.txs.iter().filter(|(t, r)| which(t, r));
        txs.flat_map(|(_, r)| r.tx.inputs.iter().map(|i| i.prevout))
            .collect()
    }

    fn set_status(&mut self, txids: &[Txid], status: TxStatus, batch: &mut Batch) {
        for t in txids {
            if let Some(r) = self.txs.get_mut(t) {
                r.status = status;
                batch.txs.push(r.clone());
            }
        }
    }
}

fn spends_any(tx: &Transaction, coins: &HashSet<OutPoint>) -> bool {
    tx.inputs.iter().any(|i| coins.contains(&i.prevout))
}

#[cfg(test)]
mod tests {
    // covers: [WAL-15]
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_record_round_trips_and_refuses_what_it_cannot_be() {
        let id = |n: u8| Txid(Hash256::from_bytes([n; 32]));
        let r = Reread {
            tip: 90_000,
            txs: BTreeMap::from([(id(1), 4_321), (id(2), 80_000)]),
        };
        let b = r.encode();
        assert_eq!(b.len(), 4 + 2 * 36);
        assert_eq!(Reread::decode(&b).unwrap(), r);
        assert!(Reread::decode(b.get(..b.len() - 1).unwrap()).is_err());
        assert!(Reread::decode(&[]).is_err());
    }
}
