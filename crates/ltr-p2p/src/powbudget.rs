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
//!
//! What a header costs (docs/BENCHMARKS.md, Ryzen 5 5600H): a pass is one light-mode hash with the JIT, 14.71 ms. A miss
//! is that hash plus the reference path's (the interpreter with software AES, 163.39 ms), which decides it: 178.1 ms,
//! about 12 fast hashes. Each header is charged one hash before it is checked, as most headers pass; a message whose
//! checks needed reference hashes is charged [`REFERENCE_EXTRA`] more for each afterwards ([`PowBudget::charge_misses`]),
//! as a debt the buckets pay off before they give anything again. The limits assume the JIT; where the engine verifies
//! with the interpreter (no executable memory allowed), every hash costs about [`INTERPRETER_SLOWDOWN`] times as much
//! and the rates are divided by that ([`PowBudget::slow_engine`]).

use std::collections::HashMap;
use std::time::Instant;

use crate::util::TokenBucket;

/// Fast hashes a reference-path hash costs on top of the one charged up front: 163.39 ms / 14.71 ms = 11.1
/// (docs/BENCHMARKS.md), rounded down.
pub const REFERENCE_EXTRA: u64 = 11;

/// How much slower a light-mode hash is with the interpreter than with the JIT: 163.39 ms / 14.71 ms = 11.1, rounded
/// down (the interpreter of a machine with hardware AES is a little faster than the reference path's measured here).
pub const INTERPRETER_SLOWDOWN: u64 = 11;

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
    /// What a reference-path hash adds, in hashes of the fast path ([`REFERENCE_EXTRA`], or 1 once the fast path is
    /// the interpreter too).
    reference_extra: u64,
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
            reference_extra: REFERENCE_EXTRA,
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
    /// this node's own chain. False: not now (nothing is taken). The reserved lane is not open to a group, or to a
    /// direction, that owes hashes for misses ([`Self::charge_misses`]).
    pub fn take(&mut self, group: &[u8], inbound: bool, tip: bool, n: u64, now: Instant) -> bool {
        if n == 0 {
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
        if tip && !bucket.in_debt(now) && !global.in_debt(now) && self.tip.take_n(n, now) {
            return true;
        }
        if bucket.has(n, now) && global.has(n, now) {
            bucket.take_n(n, now) && global.take_n(n, now)
        } else {
            false
        }
    }

    /// Whether [`Self::take`] would give `n` hashes now; nothing is taken. For work that comes before the hash and is
    /// not worth doing if the hash cannot follow.
    pub fn would_take(
        &mut self,
        group: &[u8],
        inbound: bool,
        tip: bool,
        n: u64,
        now: Instant,
    ) -> bool {
        if n == 0 {
            return true;
        }
        let limits = self.limits;
        let (free, owes) = match self.groups.get_mut(&(group.to_vec(), inbound)) {
            Some(b) => (b.has(n, now), b.in_debt(now)),
            None if inbound => (n <= limits.inbound_burst, false),
            None => (n <= limits.sync_burst, false),
        };
        let global = if inbound {
            &mut self.global_inbound
        } else {
            &mut self.global
        };
        tip && !owes && !global.in_debt(now) && self.tip.has(n, now) || free && global.has(n, now)
    }

    /// Charge a peer in `group` for `misses` reference-path hashes its message made this node compute: each costs
    /// [`REFERENCE_EXTRA`] hashes more than was taken before the check. Charged to the group and to the global ceiling
    /// of its direction even when they hold less, as a debt: they give nothing more until it is paid off. Never a
    /// penalty: the peer's next message waits ("later").
    pub fn charge_misses(&mut self, group: &[u8], inbound: bool, misses: u64, now: Instant) {
        if misses == 0 {
            return;
        }
        let cost = misses.saturating_mul(self.reference_extra);
        let limits = self.limits;
        self.groups
            .entry((group.to_vec(), inbound))
            .or_insert_with(|| {
                let (rate, burst) = if inbound {
                    (limits.inbound_rate, limits.inbound_burst)
                } else {
                    (limits.sync_rate, limits.sync_burst)
                };
                TokenBucket::new(rate * 1_000, burst, now)
            })
            .charge(cost, now);
        if inbound {
            self.global_inbound.charge(cost, now);
        } else {
            self.global.charge(cost, now);
        }
    }

    /// The engine verifies with the interpreter: every hash costs about [`INTERPRETER_SLOWDOWN`] times what the limits
    /// assume, so every rate is divided by it (bursts stay, so one full `headers` message still fits). A reference hash
    /// then costs about one fast hash. Once only; later calls change nothing.
    pub fn slow_engine(&mut self, now: Instant) {
        if self.reference_extra == 1 {
            return;
        }
        self.reference_extra = 1;
        let slow = |rate: u64| (rate / INTERPRETER_SLOWDOWN).max(1);
        let l = &mut self.limits;
        l.sync_rate = slow(l.sync_rate);
        l.inbound_rate = slow(l.inbound_rate);
        l.global_rate = slow(l.global_rate);
        l.global_inbound_rate = slow(l.global_inbound_rate);
        l.tip_rate = slow(l.tip_rate);
        let l = self.limits;
        self.global.set_milli_rate(l.global_rate * 1_000, now);
        self.global_inbound
            .set_milli_rate(l.global_inbound_rate * 1_000, now);
        self.tip.set_milli_rate(l.tip_rate * 1_000, now);
        for ((_, inbound), b) in &mut self.groups {
            let rate = if *inbound {
                l.inbound_rate
            } else {
                l.sync_rate
            };
            b.set_milli_rate(rate * 1_000, now);
        }
    }

    /// The limits in force.
    pub fn limits(&self) -> PowLimits {
        self.limits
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
    fn asking_first_gives_the_answer_that_taking_gives_and_takes_nothing() {
        // covers: [P2P-30]
        let start = Instant::now();
        let mut b = PowBudget::new(small(), start);
        let mut rng = crate::util::Rng::from_seed(1);
        let (mut yes, mut no) = (0, 0);
        for i in 0..5_000u64 {
            let now = start + Duration::from_millis(i * 20);
            let group = [u8::try_from(rng.below(6)).unwrap_or(0)];
            let (inbound, tip) = (rng.below(2) == 0, rng.below(3) == 0);
            let n = rng.next_u64() % 12;
            let said = b.would_take(&group, inbound, tip, n, now);
            assert_eq!(said, b.would_take(&group, inbound, tip, n, now));
            assert_eq!(said, b.take(&group, inbound, tip, n, now), "step {i}");
            *(if said { &mut yes } else { &mut no }) += 1;
            if rng.below(40) == 0 {
                b.charge_misses(&group, inbound, 1, now);
            }
        }
        assert!(yes > 500 && no > 500, "{yes} given, {no} refused");
    }

    #[test]
    fn a_miss_is_charged_its_reference_hash_and_the_peer_waits_without_a_penalty() {
        // covers: [P2P-30]
        let now = Instant::now();
        let mut b = PowBudget::new(small(), now);
        let (a, other) = (vec![10, 1], vec![10, 2]);
        // One header, charged one hash before the check; the check needed a reference hash.
        assert!(b.take(&a, true, false, 1, now));
        b.charge_misses(&a, true, 1, now);
        // The group owes 1 + 11 - 5 = 7 hashes: nothing more for it, not even on the reserved lane...
        assert!(!b.take(&a, true, false, 1, now), "later");
        assert!(
            !b.take(&a, true, true, 1, now),
            "no reserved lane while it owes"
        );
        // ...and the inbound ceiling owes 12 - 8 = 4, so other inbound groups wait too, while sync peers do not.
        assert!(!b.take(&other, true, false, 1, now));
        assert!(b.take(&other, false, false, 1, now));
        assert!(
            b.take(&other, false, true, 1, now),
            "the lane, for a sync peer"
        );
        // Paid off with time (the group refills 1 a second: 7 s for the debt, 1 s for the next hash).
        assert!(!b.take(&a, true, false, 1, now + Duration::from_secs(7)));
        assert!(b.take(&a, true, false, 1, now + Duration::from_secs(8)));
        // Nothing was charged where nothing missed.
        b.charge_misses(&other, false, 0, now);
        assert!(b.take(&other, false, false, 1, now));
    }

    #[test]
    fn an_engine_without_its_jit_divides_every_rate() {
        // covers: [P2P-30]
        let now = Instant::now();
        let fast = PowLimits::for_cores(12);
        let mut b = PowBudget::new(fast, now);
        b.slow_engine(now);
        b.slow_engine(now);
        let slow = b.limits();
        assert_eq!(slow.global_inbound_rate, fast.global_inbound_rate / 11);
        assert_eq!(slow.global_rate, fast.global_rate / 11);
        assert_eq!(slow.inbound_rate, fast.inbound_rate / 11);
        assert_eq!(
            slow.sync_burst, fast.sync_burst,
            "a full headers message still fits"
        );
        // The ceilings now refill at the slower rate: 180 / 11 = 16 inbound hashes a second.
        while b.take_global(true, 1_000, now) {}
        while b.take_global(true, 1, now) {}
        assert!(!b.take_global(true, 17, now + Duration::from_secs(1)));
        assert!(b.take_global(true, 16, now + Duration::from_secs(1)));
        // A miss now costs one more hash, not eleven.
        let mut b = PowBudget::new(small(), now);
        b.slow_engine(now);
        assert!(b.take(&[1], true, false, 1, now));
        b.charge_misses(&[1], true, 1, now);
        assert!(b.take(&[1], true, false, 3, now), "5 - 1 - 1 = 3 left");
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
