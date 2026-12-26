//! Small tools: a seeded RNG, token buckets, bounded sets.

use std::collections::{HashSet, VecDeque};
use std::hash::Hash;
use std::time::{Duration, Instant};

/// A peer identifier, unique for the life of the process.
pub type PeerId = u64;

/// 32 random bytes from the operating system (zeros only if the OS has no randomness at all,
/// which `getrandom` treats as an error we cannot recover from anyway).
pub fn os_random() -> [u8; 32] {
    let mut b = [0u8; 32];
    if let Err(e) = getrandom::fill(&mut b) {
        tracing::error!(error = %e, "no operating-system randomness");
    }
    b
}

/// A fast non-cryptographic generator (xoshiro256**), seeded from the OS. Used for choices
/// that must be unpredictable to peers in aggregate but not secret (peer selection, delays).
pub struct Rng([u64; 4]);

impl Rng {
    /// Seeded from the operating system.
    pub fn new() -> Self {
        let b = os_random();
        let mut s = [0u64; 4];
        for (slot, chunk) in s.iter_mut().zip(b.as_chunks::<8>().0) {
            *slot = u64::from_le_bytes(*chunk);
        }
        if s == [0; 4] {
            s[0] = 0x9E37_79B9_7F4A_7C15;
        }
        Self(s)
    }

    /// From a fixed seed, for reproducible runs (fuzzing, tests): never for peer selection.
    pub fn from_seed(seed: u64) -> Self {
        let mut z = seed;
        let mut next = || {
            // splitmix64
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        Self([next(), next(), next(), next()])
    }

    /// Next value.
    pub fn next_u64(&mut self) -> u64 {
        let [s0, s1, s2, s3] = &mut self.0;
        let result = s1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = *s1 << 17;
        *s2 ^= *s0;
        *s3 ^= *s1;
        *s1 ^= *s2;
        *s0 ^= *s3;
        *s2 ^= t;
        *s3 = s3.rotate_left(45);
        result
    }

    /// Uniform in `0..n` (0 if `n` is 0).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let n64 = n as u64;
        // Rejection sampling avoids modulo bias.
        let zone = u64::MAX - (u64::MAX % n64);
        loop {
            let v = self.next_u64();
            if v < zone {
                return usize::try_from(v % n64).unwrap_or(0);
            }
        }
    }

    /// True with probability `ppm` / 1,000,000 (always true from 1,000,000 up).
    pub fn chance_ppm(&mut self, ppm: u64) -> bool {
        (self.next_u64() % 1_000_000) < ppm
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}

const MICRO: u128 = 1_000_000;

/// A token bucket: `milli_rate` / 1,000 tokens per second, at most `burst` saved up. Integer
/// arithmetic in millionths of a token; the remainder carries over so slow rates are exact.
///
/// Work found to cost more than was taken for it can be charged afterwards ([`Self::charge`]): what the bucket holds
/// pays first, the rest becomes a debt that refilling pays off before the bucket gives anything again.
#[derive(Clone, Debug)]
pub struct TokenBucket {
    /// Millionths of a token.
    tokens: u128,
    /// Millionths of a token per second.
    rate: u128,
    /// Millionths of a token.
    burst: u128,
    /// Millionths of a token owed ([`Self::charge`]).
    debt: u128,
    /// Accumulated `rate × microseconds` not yet whole millionths.
    carry: u128,
    last: Instant,
}

impl TokenBucket {
    /// A full bucket refilling at `milli_rate` thousandths of a token per second.
    pub fn new(milli_rate: u64, burst: u64, now: Instant) -> Self {
        let burst = u128::from(burst) * MICRO;
        Self {
            tokens: burst,
            rate: u128::from(milli_rate) * 1_000,
            burst,
            debt: 0,
            carry: 0,
            last: now,
        }
    }

    /// Take one token if there is one.
    pub fn take(&mut self, now: Instant) -> bool {
        self.take_n(1, now)
    }

    /// Add what has accrued since the last call.
    fn refill(&mut self, now: Instant) {
        let micros = now.saturating_duration_since(self.last).as_micros();
        self.last = now;
        let gained = self.rate * micros + self.carry;
        self.carry = gained % MICRO;
        let mut whole = gained / MICRO;
        let repaid = whole.min(self.debt);
        self.debt -= repaid;
        whole -= repaid;
        self.tokens = (self.tokens + whole).min(self.burst);
    }

    /// Whether `n` tokens are there now (refilling first), without taking them. Never while a debt is owed.
    pub fn has(&mut self, n: u64, now: Instant) -> bool {
        self.refill(now);
        self.debt == 0 && self.tokens >= u128::from(n) * MICRO
    }

    /// Charge `n` tokens whatever the bucket holds: what it holds pays first and the rest is owed, so the bucket gives
    /// nothing until refilling has paid it off.
    pub fn charge(&mut self, n: u64, now: Instant) {
        self.refill(now);
        let n = u128::from(n) * MICRO;
        let paid = n.min(self.tokens);
        self.tokens -= paid;
        self.debt += n - paid;
    }

    /// Refill at `milli_rate` thousandths of a token per second from now on (what has accrued so far is kept).
    pub fn set_milli_rate(&mut self, milli_rate: u64, now: Instant) {
        self.refill(now);
        self.rate = u128::from(milli_rate) * 1_000;
    }

    /// How long refilling takes to pay off what is owed ([`Self::charge`]); no time if nothing is.
    pub fn owed_for(&mut self, now: Instant) -> Duration {
        self.refill(now);
        if self.debt == 0 {
            return Duration::ZERO;
        }
        let micros = (self.debt * MICRO)
            .checked_div(self.rate)
            .unwrap_or(u128::MAX);
        Duration::from_micros(u64::try_from(micros).unwrap_or(u64::MAX))
    }

    /// Forget what is owed beyond what refilling pays off in `wait`.
    pub fn owe_at_most(&mut self, wait: Duration) {
        self.debt = self.debt.min(self.rate * wait.as_micros() / MICRO);
    }

    /// Whether the bucket owes tokens ([`Self::charge`]).
    pub fn in_debt(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.debt > 0
    }

    /// Take `n` tokens if all of them are there; otherwise take none.
    pub fn take_n(&mut self, n: u64, now: Instant) -> bool {
        if self.has(n, now) {
            self.tokens -= u128::from(n) * MICRO;
            true
        } else {
            false
        }
    }

    /// Whether the bucket is full (it carries no state worth keeping).
    pub fn is_full(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.debt == 0 && self.tokens >= self.burst
    }
}

/// A set that forgets its oldest members beyond a capacity.
#[derive(Clone, Debug)]
pub struct BoundedSet<T: Hash + Eq + Clone> {
    set: HashSet<T>,
    order: VecDeque<T>,
    cap: usize,
}

impl<T: Hash + Eq + Clone> BoundedSet<T> {
    /// An empty set holding at most `cap` items.
    pub fn new(cap: usize) -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    /// Add `v`; returns false if it was already present.
    pub fn insert(&mut self, v: T) -> bool {
        if !self.set.insert(v.clone()) {
            return false;
        }
        self.order.push_back(v);
        while self.order.len() > self.cap {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }

    /// Membership.
    pub fn contains(&self, v: &T) -> bool {
        self.set.contains(v)
    }

    /// Forget everything.
    pub fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }

    /// Number of members.
    pub fn len(&self) -> usize {
        self.set.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn token_bucket_refills_at_its_rate() {
        // covers: [P2P-8] [P2P-11]
        let t0 = Instant::now();
        let mut b = TokenBucket::new(100, 3, t0);
        assert!(b.take(t0) && b.take(t0) && b.take(t0));
        assert!(!b.take(t0), "burst used up");
        assert!(!b.take(t0 + Duration::from_secs(5)));
        assert!(b.take(t0 + Duration::from_secs(10)), "one token per 10 s");
        // Small steps add up exactly.
        let mut c = TokenBucket::new(100, 1, t0);
        assert!(c.take(t0));
        let got = (1..=1_000u64)
            .filter(|i| c.take(t0 + Duration::from_millis(i * 10)))
            .count();
        assert_eq!(got, 1, "10 s in 10 ms steps refill exactly one token");
    }

    #[test]
    fn a_token_bucket_says_how_long_it_owes() {
        // covers: [P2P-20]
        let t0 = Instant::now();
        let mut b = TokenBucket::new(2_000, 10, t0);
        b.charge(10, t0);
        assert_eq!(b.owed_for(t0), Duration::ZERO, "all paid for");
        b.charge(6, t0);
        assert_eq!(b.owed_for(t0), Duration::from_secs(3));
        assert_eq!(
            b.owed_for(t0 + Duration::from_secs(1)),
            Duration::from_secs(2)
        );
        assert_eq!(b.owed_for(t0 + Duration::from_secs(3)), Duration::ZERO);
        // A debt can be bounded by the time that it takes.
        b.charge(1_000, t0 + Duration::from_secs(3));
        b.owe_at_most(Duration::from_secs(10));
        let owed = b.owed_for(t0 + Duration::from_secs(3));
        assert_eq!(owed, Duration::from_secs(10));
        // One that never refills owes for ever.
        let mut never = TokenBucket::new(0, 1, t0);
        never.charge(2, t0);
        assert!(never.owed_for(t0) > Duration::from_secs(1_000_000));
    }

    #[test]
    fn bounded_set_forgets_the_oldest() {
        let mut s = BoundedSet::new(2);
        assert!(s.insert(1));
        assert!(!s.insert(1));
        s.insert(2);
        s.insert(3);
        assert!(!s.contains(&1) && s.contains(&2) && s.contains(&3));
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn rng_below_is_in_range_and_varies() {
        let mut r = Rng::new();
        let draws: Vec<usize> = (0..1000).map(|_| r.below(7)).collect();
        assert!(draws.iter().all(|d| *d < 7));
        for v in 0..7 {
            assert!(draws.contains(&v));
        }
        assert_eq!(r.below(0), 0);
    }
}
