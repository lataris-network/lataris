//! How often this node proves its identity to peers that ask ([P2P-16] 2): node policy, not a protocol rule.
//!
//! A proof is an ML-DSA-65 signature, about 1.3 ms of work (`docs/BENCHMARKS.md`: 772 a second on one
//! core), made on the one thread that handles every peer's messages. Anyone can ask: the request needs only
//! the node's fingerprint, which is public for a seed. Unlimited, about 770 connections a second, each
//! sending one `authreq` (about 1 MB/s of upload), would keep that thread signing and stall blocks,
//! transactions and light clients. The answers are therefore metered, like proof-of-work checks
//! ([`crate::powbudget`]):
//! - **per network group** (the /16 of an IPv4 address, the /32 of an IPv6 one, the AS with an AS map, one
//!   group for every peer on the onion listener: the groups of [P2P-9]): [`GROUP_RATE`] a second, at most
//!   [`GROUP_BURST`] at once. One group can take 1 × 1.3 ms = 1.3 ms of every second (0.13 % of the
//!   thread) and 10 × 1.3 ms = 13 ms at once. Many connections from one range share it.
//! - **under one ceiling for all groups**: [`GLOBAL_RATE`] a second, at most [`GLOBAL_BURST`] at once:
//!   20 × 1.3 ms = 26 ms of every second (2.6 % of the thread), 50 × 1.3 ms = 65 ms at once, whatever the
//!   number of groups. Before this limit the same flood could take all of it.
//!
//! A request over the limit is not answered: the connection is closed. An empty `auth` would say "this is
//! not the node you pinned", which is false; a closed connection is a failed dial, which a node and a phone
//! both try again later (a node after its retry interval, a phone after its backoff).
//!
//! What this does not stop: an attacker with addresses in [`GLOBAL_RATE`] / [`GROUP_RATE`] = 20 groups or
//! more, each asking once a second, keeps the ceiling spent. Honest pinned dials are then refused too, and a
//! phone that cannot authenticate its pinned seed for a minute falls back to unverified peers. That denies
//! authentication; it does not stall the node, which keeps serving blocks, transactions and unpinned peers.
//! An attacker in the same group as an honest dialler (with an AS map, the same mobile operator) shares that
//! group's one answer a second with it.

use std::collections::HashMap;
use std::time::Instant;

use crate::util::TokenBucket;

/// Answers a second per network group.
pub const GROUP_RATE: u64 = 1;
/// Answers a group may have saved up: a few phones behind one operator reconnecting at once.
pub const GROUP_BURST: u64 = 10;
/// Answers a second for all groups together.
pub const GLOBAL_RATE: u64 = 20;
/// Answers all groups together may have saved up: a node restart, when pinned peers redial at once.
pub const GLOBAL_BURST: u64 = 50;

/// The answer budgets of all peers.
pub struct AuthBudget {
    groups: HashMap<Vec<u8>, TokenBucket>,
    global: TokenBucket,
}

impl AuthBudget {
    /// Full buckets.
    pub fn new(now: Instant) -> Self {
        Self {
            groups: HashMap::new(),
            global: TokenBucket::new(GLOBAL_RATE * 1_000, GLOBAL_BURST, now),
        }
    }

    /// Take one answer for a peer in `group`. False: not now (nothing is taken).
    pub fn take(&mut self, group: &[u8], now: Instant) -> bool {
        // With the ceiling spent, no group's bucket is made or touched.
        if !self.global.has(1, now) {
            return false;
        }
        let bucket = self
            .groups
            .entry(group.to_vec())
            .or_insert_with(|| TokenBucket::new(GROUP_RATE * 1_000, GROUP_BURST, now));
        bucket.take(now) && self.global.take(now)
    }

    /// Forget full group buckets (they hold nothing a new one would not).
    pub fn sweep(&mut self, now: Instant) {
        self.groups.retain(|_, b| !b.is_full(now));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn one_group_takes_its_own_share_and_all_groups_share_one_ceiling() {
        // covers: [P2P-16]
        let now = Instant::now();
        let mut b = AuthBudget::new(now);
        // Any number of connections from one group get its burst, then one a second.
        let one = (0..1_000).filter(|_| b.take(&[10, 1], now)).count();
        assert_eq!(one, usize::try_from(GROUP_BURST).unwrap());
        assert!(!b.take(&[10, 1], now + Duration::from_millis(900)));
        assert!(b.take(&[10, 1], now + Duration::from_secs(1)));
        // Another group still has its own.
        assert!(b.take(&[10, 2], now));

        // Many groups together get the ceiling's burst, then twenty a second, whatever their number.
        let mut b = AuthBudget::new(now);
        let many = (0..1_000u16)
            .filter(|g| b.take(&g.to_be_bytes(), now))
            .count();
        assert_eq!(many, usize::try_from(GLOBAL_BURST).unwrap());
        let later = now + Duration::from_secs(1);
        let next = (1_000..2_000u16)
            .filter(|g| b.take(&g.to_be_bytes(), later))
            .count();
        assert_eq!(next, usize::try_from(GLOBAL_RATE).unwrap());
        // A refusal by the ceiling made no group bucket.
        assert_eq!(
            b.groups.len(),
            usize::try_from(GLOBAL_BURST + GLOBAL_RATE).unwrap()
        );
    }

    #[test]
    fn full_group_buckets_are_forgotten() {
        let now = Instant::now();
        let mut b = AuthBudget::new(now);
        assert!(b.take(&[7], now));
        b.sweep(now);
        assert_eq!(b.groups.len(), 1);
        b.sweep(now + Duration::from_secs(GROUP_BURST));
        assert!(b.groups.is_empty());
    }
}
