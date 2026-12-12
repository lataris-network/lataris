//! Proof-of-work budgets ([P2P-30]): how many RandomX hashes ([POW-3]) peers may make this node compute.
//!
//! A forged header costs nothing to make and milliseconds to check, so the work peers can ask for is metered:
//! - by **network group** (the /16 of an IPv4 address, the /32 of an IPv6 one, the AS with an AS map: the groups of
//!   [P2P-9]), with separate buckets for peers this node connected to (its sync peers) and peers that connected to
//!   it, so many connections from one range share one budget and inbound peers cannot spend the sync budget;
//! - under two **global ceilings**, one for all sync peers and a smaller one for all inbound peers, so a flood of
//!   inbound connections from many ranges cannot starve the node's own sync;
//! - with a **reserved lane** for the node's own chain: a short run of headers (at most a tip announcement's 8) whose
//!   parent is the active tip or the best header draws on its own bucket first, which no other work can spend, so a
//!   flood of foreign headers never holds up the next block.
//!
//! Out of budget means "later", never a penalty: the message is set aside and the peer asked again.

use std::collections::HashMap;
use std::time::Instant;

use crate::util::TokenBucket;

/// Rates (hashes per second) and bursts (hashes) of the buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowLimits {
    /// Per group of peers this node connected to.
    pub sync_rate: u64,
    /// Their burst: two full `headers` messages.
    pub sync_burst: u64,
    /// Per group of peers that connected to this node.
    pub inbound_rate: u64,
    /// Their burst.
    pub inbound_burst: u64,
    /// Every group of sync peers together.
    pub global_rate: u64,
    /// Its burst.
    pub global_burst: u64,
    /// Every group of inbound peers together.
    pub global_inbound_rate: u64,
    /// Its burst.
    pub global_inbound_burst: u64,
    /// The reserved lane of the node's own chain.
    pub tip_rate: u64,
    /// Its burst.
    pub tip_burst: u64,
}

impl PowLimits {
    /// The defaults, the global ceilings scaled to `cores` (about 60 light-mode hashes a second each; a quarter of
    /// that for inbound peers).
    pub fn for_cores(cores: usize) -> Self {
        let cores = u64::try_from(cores.max(1)).unwrap_or(1);
        Self {
            sync_rate: 400,
            sync_burst: 4_000,
            inbound_rate: 50,
            inbound_burst: 2_000,
            global_rate: (60 * cores).max(200),
            global_burst: 8_000,
            global_inbound_rate: (15 * cores).max(50),
            global_inbound_burst: 8_000,
            tip_rate: 50,
            tip_burst: 500,
        }
    }
}

/// The budgets of all peers.
pub struct PowBudget {
    limits: PowLimits,
    groups: HashMap<(Vec<u8>, bool), TokenBucket>,
    global: TokenBucket,
    global_inbound: TokenBucket,
    tip: TokenBucket,
}

impl PowBudget {
    /// Full buckets.
    pub fn new(limits: PowLimits, now: Instant) -> Self {
        Self {
            limits,
            groups: HashMap::new(),
            global: TokenBucket::new(limits.global_rate * 1_000, limits.global_burst, now),
            global_inbound: TokenBucket::new(
                limits.global_inbound_rate * 1_000,
                limits.global_inbound_burst,
                now,
            ),
            tip: TokenBucket::new(limits.tip_rate * 1_000, limits.tip_burst, now),
        }
    }

    /// Take `n` hashes for a peer in `group`: `inbound` when it connected to this node, `tip` when the work extends
    /// this node's own chain. False: not now (nothing is taken).
    pub fn take(&mut self, group: &[u8], inbound: bool, tip: bool, n: u64, now: Instant) -> bool {
        if n == 0 {
            return true;
        }
        if tip && self.tip.take_n(n, now) {
            return true;
        }
        let limits = self.limits;
        let bucket = self
            .groups
            .entry((group.to_vec(), inbound))
            .or_insert_with(|| {
                let (rate, burst) = if inbound {
                    (limits.inbound_rate, limits.inbound_burst)
                } else {
                    (limits.sync_rate, limits.sync_burst)
                };
                TokenBucket::new(rate * 1_000, burst, now)
            });
        let global = if inbound {
            &mut self.global_inbound
        } else {
            &mut self.global
        };
        if bucket.has(n, now) && global.has(n, now) {
            bucket.take_n(n, now) && global.take_n(n, now)
        } else {
            false
        }
    }

    /// Take `n` hashes from the global ceiling of the peer's direction alone (work a peer earned, [P2P-19]'s
    /// redownload).
    pub fn take_global(&mut self, inbound: bool, n: u64, now: Instant) -> bool {
        if inbound {
            self.global_inbound.take_n(n, now)
        } else {
            self.global.take_n(n, now)
        }
    }

    /// Forget full group buckets (they hold nothing a new one would not).
    pub fn sweep(&mut self, now: Instant) {
        self.groups.retain(|_, b| !b.is_full(now));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn small() -> PowLimits {
        PowLimits {
            sync_rate: 10,
            sync_burst: 100,
            inbound_rate: 1,
            inbound_burst: 5,
            global_rate: 20,
            global_burst: 150,
            global_inbound_rate: 2,
            global_inbound_burst: 8,
            tip_rate: 2,
            tip_burst: 10,
        }
    }

    #[test]
    fn one_group_cannot_spend_another_groups_budget() {
        // covers: [P2P-30]
        let now = Instant::now();
        let mut b = PowBudget::new(small(), now);
        let (a, other) = (vec![10, 1], vec![10, 2]);
        // Many inbound connections from one /16 share its five hashes.
        assert!(b.take(&a, true, false, 5, now));
        assert!(
            !b.take(&a, true, false, 1, now),
            "the group's budget is spent"
        );
        assert!(
            b.take(&other, true, false, 3, now),
            "another group still has its own"
        );
        // Inbound work does not spend the sync budget of the same range.
        assert!(b.take(&a, false, false, 50, now));
        // A refused request takes nothing.
        assert!(!b.take(&a, false, false, 51, now));
        assert!(b.take(&a, false, false, 50, now));
        // And budgets come back with time.
        assert!(b.take(&a, true, false, 1, now + Duration::from_secs(1)));
    }

    #[test]
    fn the_global_ceilings_hold_across_groups_and_inbound_cannot_starve_sync() {
        // covers: [P2P-30]
        let now = Instant::now();
        let mut b = PowBudget::new(small(), now);
        assert!(b.take(&[1], false, false, 100, now));
        assert!(
            !b.take(&[2], false, false, 100, now),
            "150 hashes for all sync groups at once"
        );
        assert!(b.take(&[2], false, false, 50, now));
        // Inbound peers from many ranges together get 8, and spending them leaves sync alone.
        let mut b = PowBudget::new(small(), now);
        assert!(b.take(&[3], true, false, 5, now));
        assert!(!b.take(&[4], true, false, 5, now), "the inbound ceiling");
        assert!(b.take(&[4], true, false, 3, now));
        assert!(
            b.take(&[3], false, false, 100, now),
            "sync still has its own ceiling"
        );
        assert!(b.take_global(false, 50, now));
        assert!(!b.take_global(true, 1, now));
    }

    #[test]
    fn the_nodes_own_chain_has_a_lane_no_flood_can_spend() {
        // covers: [P2P-30]
        let now = Instant::now();
        let mut b = PowBudget::new(small(), now);
        // A flood from many groups spends both global budgets...
        for g in 0..10u8 {
            while b.take(&[g], false, false, 10, now) {}
            while b.take(&[g], true, false, 1, now) {}
        }
        assert!(!b.take(&[99], false, false, 1, now));
        assert!(!b.take(&[99], true, false, 1, now));
        // ...and the next block's header still gets checked.
        assert!(b.take(&[99], true, true, 1, now));
        assert!(b.take(&[1], false, true, 9, now));
        assert!(
            !b.take(&[1], false, true, 1, now),
            "the lane has its own limit too"
        );
    }

    #[test]
    fn full_buckets_are_forgotten() {
        let now = Instant::now();
        let mut b = PowBudget::new(small(), now);
        assert!(b.take(&[7], true, false, 1, now));
        b.sweep(now);
        assert_eq!(b.groups.len(), 1);
        b.sweep(now + Duration::from_secs(10));
        assert!(b.groups.is_empty());
    }
}
