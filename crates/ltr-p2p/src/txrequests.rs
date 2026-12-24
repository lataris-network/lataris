//! Transactions asked for and not answered yet ([P2P-7]).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use ltr_crypto::Hash256;

use crate::io::PeerId;

/// Most transactions one peer may have been asked for and not answered: one burst of announcements
/// ([P2P-11]). What it announces beyond that is not asked for; another peer's announcement may be.
pub const MAX_PER_PEER: usize = 5_000;

/// The outstanding requests, by what was asked for and by who was asked.
#[derive(Default)]
pub struct TxRequests {
    by_hash: HashMap<Hash256, (PeerId, Instant)>,
    by_peer: HashMap<PeerId, HashSet<Hash256>>,
}

impl TxRequests {
    /// Whether `hash` is asked for.
    pub fn contains(&self, hash: &Hash256) -> bool {
        self.by_hash.contains_key(hash)
    }

    /// Record that `peer` is asked for `hash` at `now`. False, and nothing recorded, if it is asked for
    /// already or the peer has [`MAX_PER_PEER`] requests open.
    pub fn add(&mut self, hash: Hash256, peer: PeerId, now: Instant) -> bool {
        if self.contains(&hash) {
            return false;
        }
        let of_peer = self.by_peer.entry(peer).or_default();
        if of_peer.len() >= MAX_PER_PEER {
            return false;
        }
        of_peer.insert(hash);
        self.by_hash.insert(hash, (peer, now));
        true
    }

    /// `hash` came, from whichever peer.
    pub fn remove(&mut self, hash: &Hash256) {
        if let Some((peer, _)) = self.by_hash.remove(hash)
            && let Some(of_peer) = self.by_peer.get_mut(&peer)
        {
            of_peer.remove(hash);
            if of_peer.is_empty() {
                self.by_peer.remove(&peer);
            }
        }
    }

    /// `peer` does not have `hash`.
    pub fn refused(&mut self, hash: &Hash256, peer: PeerId) {
        if self.by_hash.get(hash).is_some_and(|(p, _)| *p == peer) {
            self.remove(hash);
        }
    }

    /// `peer` is gone, and its requests with it.
    pub fn forget_peer(&mut self, peer: PeerId) {
        for hash in self.by_peer.remove(&peer).unwrap_or_default() {
            self.by_hash.remove(&hash);
        }
    }

    /// Drop the requests older than `ttl`.
    pub fn sweep(&mut self, now: Instant, ttl: Duration) {
        let old: Vec<Hash256> = self
            .by_hash
            .iter()
            .filter(|(_, (_, since))| now.saturating_duration_since(*since) >= ttl)
            .map(|(h, _)| *h)
            .collect();
        for h in old {
            self.remove(&h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(n: usize) -> Hash256 {
        let mut b = [0u8; 32];
        b[..8].copy_from_slice(&(n as u64).to_le_bytes());
        Hash256::from_bytes(b)
    }

    #[test]
    fn requests_are_bounded_per_peer_and_end_with_an_answer_a_departure_or_time() {
        // covers: [P2P-7]
        let t0 = Instant::now();
        let mut r = TxRequests::default();
        for n in 0..MAX_PER_PEER {
            assert!(r.add(hash(n), 1, t0));
        }
        let next = hash(MAX_PER_PEER);
        assert!(!r.add(next, 1, t0), "peer 1 has its share");
        assert!(!r.add(hash(0), 2, t0), "asked for already");
        assert!(r.add(next, 2, t0), "another peer");
        r.refused(&hash(0), 2);
        assert!(r.contains(&hash(0)), "peer 2 was not the one asked");
        r.refused(&hash(0), 1);
        r.remove(&hash(1));
        assert!(!r.contains(&hash(0)) && !r.contains(&hash(1)));
        let later = t0 + Duration::from_secs(30);
        assert!(r.add(hash(0), 1, later) && r.add(hash(1), 1, later));
        r.sweep(t0 + Duration::from_secs(60), Duration::from_secs(60));
        assert_eq!(r.by_hash.len(), 2, "only the newer two are left");
        r.forget_peer(1);
        assert!(r.by_hash.is_empty() && r.by_peer.is_empty());
    }
}
