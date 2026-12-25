//! This wallet's own payments after a reorganisation took them out of a block: kept, and offered to the
//! node again. The node offers its mempool the transactions of the blocks it leaves, but not one whose
//! lock time the lower tip has not reached yet ([TX-8]; every payment of the wallet names the tip it was
//! made at), and none after a very deep reorganisation. Without this such a payment would show as dropped,
//! and somebody might pay again what the chain can still take.

use std::collections::{HashMap, HashSet};

use ltr_consensus::validation::is_final;
use ltr_primitives::transaction::LOCKTIME_THRESHOLD;
use ltr_primitives::{OutPoint, Transaction, Txid};

use super::Wallet;
use super::events::WalletEventKind;
use crate::store::TxStatus;

/// The payments to offer the node again, and those offered since the last reorganisation. In memory only:
/// after a restart a payment still pending is offered once more.
#[derive(Default)]
pub(super) struct Again {
    /// To be offered, parents first ([`Wallet::take_payments_to_offer_again`]).
    due: Vec<Txid>,
    /// Put on the list since the last reorganisation: the next mempool read that does not show one says that
    /// the node refused it.
    offered: HashSet<Txid>,
}

/// What becomes of a pending transaction the node does not have.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Dropped.
    Gone,
    /// Its lock time, or that of a payment it spends, is not reached yet: no node can hold it now.
    Waits,
    /// To be offered to the node again now.
    Due,
}

impl Wallet {
    /// Of the pending transactions `missing` from the node's mempool, those that are not dropped, or not yet:
    /// own payments that a reorganisation took out of a block, with the received ones they spend, unless
    /// something else in the wallet spends the same coin or a parent is dropped. One whose lock time is not
    /// reached waits; the others go on the list of [`Wallet::take_payments_to_offer_again`], once per
    /// reorganisation.
    pub(super) fn keep_to_offer_again(&mut self, missing: &HashSet<Txid>) -> HashSet<Txid> {
        self.again.due.clear();
        if missing.is_empty() {
            return HashSet::new();
        }
        let reorganised: HashSet<Txid> = self
            .events
            .values()
            .flat_map(|e| {
                let WalletEventKind::Reorg { txs, .. } = &e.kind;
                txs.iter().map(|(t, _)| *t)
            })
            .filter(|t| missing.contains(t))
            .collect();
        let order = self.parents_first(missing);
        let mut wanted: HashSet<Txid> = HashSet::new();
        for txid in order.iter().rev().filter(|t| reorganised.contains(t)) {
            let own = self.txs.get(txid).is_some_and(|r| self.spends_mine(&r.tx));
            if own || wanted.contains(txid) {
                wanted.insert(*txid);
                wanted.extend(self.parents(txid));
            }
        }
        let mut fates: HashMap<Txid, Fate> = HashMap::new();
        for txid in &order {
            let fate = if reorganised.contains(txid) && wanted.contains(txid) {
                self.fate(txid, &fates)
            } else {
                Fate::Gone
            };
            if fate == Fate::Due {
                self.again.offered.insert(*txid);
                self.again.due.push(*txid);
            }
            fates.insert(*txid, fate);
        }
        fates.retain(|_, f| *f != Fate::Gone);
        fates.into_keys().collect()
    }

    /// The transactions `ids` of the wallet, each after those of them it spends.
    fn parents_first(&self, ids: &HashSet<Txid>) -> Vec<Txid> {
        let mut left = ids.clone();
        let mut out = Vec::with_capacity(left.len());
        while !left.is_empty() {
            let ready: Vec<Txid> = left
                .iter()
                .filter(|t| !self.parents(t).any(|p| left.contains(&p)))
                .copied()
                .collect();
            if ready.is_empty() {
                break; // not possible: no transaction spends its own descendant
            }
            for t in ready {
                left.remove(&t);
                out.push(t);
            }
        }
        out
    }

    /// The transactions the wallet's transaction `txid` spends.
    fn parents(&self, txid: &Txid) -> impl Iterator<Item = Txid> + '_ {
        self.txs
            .get(txid)
            .into_iter()
            .flat_map(|r| r.tx.inputs.iter().map(|i| i.prevout.txid))
    }

    /// What becomes of `txid`, which a reorganisation took out of a block, given what becomes of the missing
    /// ones before it (`fates`).
    fn fate(&self, txid: &Txid, fates: &HashMap<Txid, Fate>) -> Fate {
        // A coinbase exists only in its block.
        let Some(tx) = self
            .txs
            .get(txid)
            .map(|r| &r.tx)
            .filter(|t| !t.is_coinbase())
        else {
            return Fate::Gone;
        };
        let coins: HashSet<OutPoint> = tx.inputs.iter().map(|i| i.prevout).collect();
        let replaced = self.txs.iter().any(|(id, r)| {
            id != txid
                && r.status != TxStatus::Dropped
                && r.tx.inputs.iter().any(|i| coins.contains(&i.prevout))
        });
        let dropped = |p: &Txid| {
            self.txs
                .get(p)
                .is_some_and(|r| r.status == TxStatus::Dropped)
        };
        if replaced
            || self
                .parents(txid)
                .any(|p| dropped(&p) || fates.get(&p) == Some(&Fate::Gone))
        {
            return Fate::Gone;
        }
        // Final in the next block ([TX-8]). A lock time that is a clock time is left to the node.
        let locked = tx.lock_time < LOCKTIME_THRESHOLD && !is_final(tx, self.next_sync_height(), 0);
        if locked
            || self
                .parents(txid)
                .any(|p| fates.get(&p) == Some(&Fate::Waits))
        {
            Fate::Waits
        } else if self.again.offered.contains(txid) {
            Fate::Gone
        } else {
            Fate::Due
        }
    }

    /// This wallet's payments to offer the node again now, parents first: a reorganisation took them out of
    /// a block, the node does not have them, and their lock times are reached. Each is pending, and its
    /// broadcast counts as under way until [`Wallet::offered_again`] says how it ended.
    pub fn take_payments_to_offer_again(&mut self) -> Vec<Transaction> {
        let mut out = Vec::new();
        for txid in std::mem::take(&mut self.again.due) {
            if let Some(r) = self.txs.get(&txid)
                && r.status == TxStatus::Pending
            {
                self.own_broadcasts.insert(txid, None);
                out.push(r.tx.clone());
            }
        }
        out
    }

    /// Say how the offer of `txid` ended ([`Wallet::take_payments_to_offer_again`]): `answered` if the node
    /// took or refused it, so that the next mempool read decides; otherwise the node was not reached, and the
    /// payment is offered again after the next sync.
    pub fn offered_again(&mut self, txid: &Txid, answered: bool) {
        self.broadcast_ended(txid);
        if !answered {
            self.again.offered.remove(txid);
        }
    }

    /// A reorganisation rolled blocks back: payments offered before it may have left the node with them.
    pub(super) fn forget_offers(&mut self) {
        self.again = Again::default();
    }
}
