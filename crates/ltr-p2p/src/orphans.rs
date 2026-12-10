//! Transactions whose inputs are not yet known ([P2P-7]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_primitives::{Transaction, Txid, Wtxid};

use crate::io::PeerId;

/// Most orphans held.
pub const MAX_ORPHANS: usize = 100;
/// Heaviest orphan accepted (weight units).
pub const MAX_ORPHAN_WEIGHT: u64 = 400_000;
/// How long an orphan is kept.
pub const ORPHAN_TTL: Duration = Duration::from_mins(20);

struct Orphan {
    tx: Arc<Transaction>,
    wtxid: Wtxid,
    from: PeerId,
    expires: Instant,
    seq: u64,
}

/// The orphan pool.
#[derive(Default)]
pub struct Orphans {
    by_txid: HashMap<Txid, Orphan>,
    by_wtxid: HashMap<Wtxid, Txid>,
    /// Parent txid → orphans spending one of its outputs.
    by_parent: HashMap<Txid, HashSet<Txid>>,
    /// Arrival order, for evicting the oldest.
    order: BTreeMap<u64, Txid>,
    seq: u64,
}

impl Orphans {
    /// Number held.
    pub fn len(&self) -> usize {
        self.by_txid.len()
    }

    /// True if none are held.
    pub fn is_empty(&self) -> bool {
        self.by_txid.is_empty()
    }

    /// Held, by wtxid.
    pub fn contains_wtxid(&self, wtxid: &Wtxid) -> bool {
        self.by_wtxid.contains_key(wtxid)
    }

    /// Held, by txid.
    pub fn contains(&self, txid: &Txid) -> bool {
        self.by_txid.contains_key(txid)
    }

    /// Every orphan with its wtxid: candidates for rebuilding a compact block ([P2P-17]).
    pub fn transactions(&self) -> impl Iterator<Item = (Wtxid, Arc<Transaction>)> + '_ {
        self.by_txid.values().map(|o| (o.wtxid, Arc::clone(&o.tx)))
    }

    /// Hold `tx` from `from`. False if it is too heavy or already held. Evicts the oldest when
    /// full.
    pub fn add(&mut self, tx: Arc<Transaction>, from: PeerId, now: Instant) -> bool {
        let txid = tx.txid();
        if self.by_txid.contains_key(&txid) || tx.weight() > MAX_ORPHAN_WEIGHT {
            return false;
        }
        while self.by_txid.len() >= MAX_ORPHANS {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.remove(&oldest);
        }
        self.seq += 1;
        let wtxid = tx.wtxid();
        for input in &tx.inputs {
            self.by_parent
                .entry(input.prevout.txid)
                .or_default()
                .insert(txid);
        }
        self.by_wtxid.insert(wtxid, txid);
        self.order.insert(self.seq, txid);
        self.by_txid.insert(
            txid,
            Orphan {
                tx,
                wtxid,
                from,
                expires: now + ORPHAN_TTL,
                seq: self.seq,
            },
        );
        true
    }

    /// Remove one orphan; returns it.
    pub fn remove(&mut self, txid: &Txid) -> Option<Arc<Transaction>> {
        let o = self.by_txid.remove(txid)?;
        self.by_wtxid.remove(&o.wtxid);
        self.order.remove(&o.seq);
        for input in &o.tx.inputs {
            if let Some(set) = self.by_parent.get_mut(&input.prevout.txid) {
                set.remove(txid);
                if set.is_empty() {
                    self.by_parent.remove(&input.prevout.txid);
                }
            }
        }
        Some(o.tx)
    }

    /// Take the orphans that spend outputs of `parent` (to try them again), with who sent them.
    pub fn take_children(&mut self, parent: &Txid) -> Vec<(Arc<Transaction>, PeerId)> {
        let Some(children) = self.by_parent.get(parent).cloned() else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(children.len());
        for c in children {
            let from = self.by_txid.get(&c).map(|o| o.from);
            if let (Some(tx), Some(from)) = (self.remove(&c), from) {
                out.push((tx, from));
            }
        }
        out
    }

    /// Drop expired orphans and those from `gone` peers.
    pub fn sweep(&mut self, now: Instant, gone: Option<PeerId>) {
        let stale: Vec<Txid> = self
            .by_txid
            .iter()
            .filter(|(_, o)| o.expires <= now || Some(o.from) == gone)
            .map(|(t, _)| *t)
            .collect();
        for t in stale {
            self.remove(&t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_consensus::testkit::{TestKey, spend};
    use ltr_primitives::OutPoint;

    fn tx(parent: u8, n: u64) -> Arc<Transaction> {
        let op = OutPoint {
            txid: Txid(ltr_crypto::Hash256::from_bytes([parent; 32])),
            vout: 0,
        };
        Arc::new(spend(&[op], vec![TestKey::new(1).out(n)]))
    }

    #[test]
    fn orphans_are_bounded_expire_and_are_found_by_parent() {
        // covers: [P2P-7]
        let t0 = Instant::now();
        let mut o = Orphans::default();
        let first = tx(1, 1);
        assert!(o.add(Arc::clone(&first), 7, t0));
        assert!(!o.add(Arc::clone(&first), 7, t0), "already held");
        assert!(o.contains_wtxid(&first.wtxid()));
        for n in 2..=(MAX_ORPHANS as u64 + 5) {
            o.add(tx(2, n), 8, t0);
        }
        assert_eq!(o.len(), MAX_ORPHANS);
        assert!(!o.contains(&first.txid()), "the oldest is evicted first");

        let kids = o.take_children(&Txid(ltr_crypto::Hash256::from_bytes([2; 32])));
        assert_eq!(kids.len(), MAX_ORPHANS);
        assert!(o.is_empty());

        o.add(tx(3, 1), 9, t0);
        o.add(tx(3, 2), 10, t0);
        o.sweep(t0, Some(9));
        assert_eq!(o.len(), 1, "orphans of a departed peer go");
        o.sweep(t0 + ORPHAN_TTL, None);
        assert!(o.is_empty(), "and all expire after 20 minutes");
    }
}
