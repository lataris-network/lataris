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

/// Most orphans held with one txid, each with another witness: which witness is valid is known only
/// once the parents are.
pub const MAX_WITNESSES: usize = 4;

struct Orphan {
    tx: Arc<Transaction>,
    txid: Txid,
    from: PeerId,
    expires: Instant,
    seq: u64,
}

/// The orphan pool.
#[derive(Default)]
pub struct Orphans {
    by_wtxid: HashMap<Wtxid, Orphan>,
    /// The orphans of one txid, oldest first.
    by_txid: HashMap<Txid, Vec<Wtxid>>,
    /// Parent txid → orphans spending one of its outputs.
    by_parent: HashMap<Txid, HashSet<Wtxid>>,
    /// Each peer's orphans by arrival, for evicting its oldest.
    by_peer: HashMap<PeerId, BTreeMap<u64, Wtxid>>,
    seq: u64,
}

impl Orphans {
    /// Number held.
    pub fn len(&self) -> usize {
        self.by_wtxid.len()
    }

    /// True if none are held.
    pub fn is_empty(&self) -> bool {
        self.by_wtxid.is_empty()
    }

    /// Held, by wtxid.
    pub fn contains_wtxid(&self, wtxid: &Wtxid) -> bool {
        self.by_wtxid.contains_key(wtxid)
    }

    /// Held, by txid (with whatever witness).
    pub fn contains(&self, txid: &Txid) -> bool {
        self.by_txid.contains_key(txid)
    }

    /// Every orphan with its wtxid: candidates for rebuilding a compact block ([P2P-17]).
    pub fn transactions(&self) -> impl Iterator<Item = (Wtxid, Arc<Transaction>)> + '_ {
        self.by_wtxid.iter().map(|(w, o)| (*w, Arc::clone(&o.tx)))
    }

    /// Hold `tx` from `from`. False if it is too heavy, already held, or `from` sent one with its txid
    /// that is held. When full, the peer with the most orphans loses its oldest; past
    /// [`MAX_WITNESSES`] of one txid, the oldest of them goes.
    pub fn add(&mut self, tx: Arc<Transaction>, from: PeerId, now: Instant) -> bool {
        let (txid, wtxid) = (tx.txid(), tx.wtxid());
        if self.by_wtxid.contains_key(&wtxid) || tx.weight() > MAX_ORPHAN_WEIGHT {
            return false;
        }
        let same = self.by_txid.get(&txid).cloned().unwrap_or_default();
        if same
            .iter()
            .any(|w| self.by_wtxid.get(w).is_some_and(|o| o.from == from))
        {
            return false;
        }
        if same.len() >= MAX_WITNESSES
            && let Some(oldest) = same.first()
        {
            self.remove(oldest);
        }
        while self.len() >= MAX_ORPHANS {
            // Of peers with equally many, the one whose oldest came first.
            let Some(oldest) = self
                .by_peer
                .values()
                .filter_map(|held| Some((held.len(), held.first_key_value()?)))
                .max_by_key(|(n, (seq, _))| (*n, std::cmp::Reverse(**seq)))
                .map(|(_, (_, w))| *w)
            else {
                break;
            };
            self.remove(&oldest);
        }
        self.seq += 1;
        for input in &tx.inputs {
            self.by_parent
                .entry(input.prevout.txid)
                .or_default()
                .insert(wtxid);
        }
        self.by_txid.entry(txid).or_default().push(wtxid);
        self.by_peer
            .entry(from)
            .or_default()
            .insert(self.seq, wtxid);
        self.by_wtxid.insert(
            wtxid,
            Orphan {
                tx,
                txid,
                from,
                expires: now + ORPHAN_TTL,
                seq: self.seq,
            },
        );
        true
    }

    /// Remove one orphan; returns it.
    fn remove(&mut self, wtxid: &Wtxid) -> Option<Orphan> {
        let o = self.by_wtxid.remove(wtxid)?;
        if let Some(same) = self.by_txid.get_mut(&o.txid) {
            same.retain(|w| w != wtxid);
            if same.is_empty() {
                self.by_txid.remove(&o.txid);
            }
        }
        if let Some(held) = self.by_peer.get_mut(&o.from) {
            held.remove(&o.seq);
            if held.is_empty() {
                self.by_peer.remove(&o.from);
            }
        }
        for input in &o.tx.inputs {
            if let Some(set) = self.by_parent.get_mut(&input.prevout.txid) {
                set.remove(wtxid);
                if set.is_empty() {
                    self.by_parent.remove(&input.prevout.txid);
                }
            }
        }
        Some(o)
    }

    /// Take the orphans that spend outputs of `parent` (to try them again), with who sent them, in the
    /// order they came.
    pub fn take_children(&mut self, parent: &Txid) -> Vec<(Arc<Transaction>, PeerId)> {
        let children = self.by_parent.get(parent).cloned().unwrap_or_default();
        let mut out: Vec<Orphan> = children.iter().filter_map(|w| self.remove(w)).collect();
        out.sort_unstable_by_key(|o| o.seq);
        out.into_iter().map(|o| (o.tx, o.from)).collect()
    }

    /// Drop expired orphans and those from `gone` peers.
    pub fn sweep(&mut self, now: Instant, gone: Option<PeerId>) {
        let stale: Vec<Wtxid> = self
            .by_wtxid
            .iter()
            .filter(|(_, o)| o.expires <= now || Some(o.from) == gone)
            .map(|(w, _)| *w)
            .collect();
        for w in stale {
            self.remove(&w);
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
        assert!(
            o.contains(&first.txid()),
            "the peer holding the most makes the room"
        );
        assert!(!o.contains(&tx(2, 2).txid()), "with its oldest");
        assert!(o.contains(&tx(2, MAX_ORPHANS as u64 + 5).txid()));

        let kids = o.take_children(&Txid(ltr_crypto::Hash256::from_bytes([2; 32])));
        assert_eq!(kids.len(), MAX_ORPHANS - 1);
        assert_eq!(o.len(), 1);
        o.sweep(t0, Some(7));
        assert!(o.is_empty());

        o.add(tx(3, 1), 9, t0);
        o.add(tx(3, 2), 10, t0);
        o.sweep(t0, Some(9));
        assert_eq!(o.len(), 1, "orphans of a departed peer go");
        o.sweep(t0 + ORPHAN_TTL, None);
        assert!(o.is_empty(), "and all expire after 20 minutes");
    }

    /// `tx(parent, 1)` with another witness: the same txid, another wtxid.
    fn variant(parent: u8, salt: u8) -> Arc<Transaction> {
        let mut t = (*tx(parent, 1)).clone();
        t.inputs[0].witness.0 = vec![vec![salt; 8]];
        Arc::new(t)
    }

    #[test]
    fn one_txid_is_held_with_several_witnesses_a_few_and_one_from_each_peer() {
        // covers: [P2P-7]
        // Which witness is valid is known only once the parent is.
        let t0 = Instant::now();
        let mut o = Orphans::default();
        let good = tx(1, 1);
        assert!(o.add(variant(1, 1), 1, t0));
        assert!(!o.add(variant(1, 2), 1, t0), "one from each peer");
        assert!(o.add(Arc::clone(&good), 2, t0));
        assert!(o.contains_wtxid(&good.wtxid()) && o.contains_wtxid(&variant(1, 1).wtxid()));
        assert_eq!(variant(1, 1).txid(), good.txid());
        // More witnesses from more peers: a few are held, the newest among them.
        for p in 3..20u8 {
            assert!(o.add(variant(1, p), PeerId::from(p), t0));
        }
        assert_eq!(o.len(), 4);
        assert!(o.contains_wtxid(&variant(1, 19).wtxid()));
        let kids = o.take_children(&good.inputs[0].prevout.txid);
        assert_eq!(kids.len(), 4, "each is tried once the parent is there");
        assert!(o.is_empty() && !o.contains(&good.txid()));
    }
}
