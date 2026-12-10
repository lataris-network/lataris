//! Failed logins, limited per source and overall (review finding L21). Each credential check that
//! is not a credential already seen to work takes a token from its source's bucket and from the
//! bucket every source shares; a check that succeeds gives both back, so only failures spend
//! them. With either bucket empty the request is refused at once, before its credentials are
//! looked at: a guesser learns nothing, however many requests it sends at the same time. The
//! buckets refill in a minute.
//!
//! A credential that worked before (its whole `Authorization` value, kept only as an HMAC) passes
//! without a token, so the services that use the node keep working while someone else guesses.
//! The source is the peer's address when the server passes it on (`ConnectInfo`): an IPv4
//! address, or an IPv6 /64; otherwise every request shares one source.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Failed checks one source may make in a burst, and a minute's refill.
pub const SOURCE_FAILURES_PER_MINUTE: u32 = 20;
/// The same for every source together.
pub const GLOBAL_FAILURES_PER_MINUTE: u32 = 100;
/// Sources tracked at most; past it, new ones share one bucket.
const MAX_SOURCES: usize = 4096;
/// Credentials remembered as working.
const MAX_KNOWN_GOOD: usize = 64;
const MINUTE: Duration = Duration::from_secs(60);

/// A token bucket: `capacity` tokens, one more every `MINUTE / capacity`.
#[derive(Clone, Copy, Debug)]
struct Bucket {
    capacity: u32,
    tokens: u32,
    /// When the bucket was last brought up to date.
    last: Instant,
}

impl Bucket {
    fn new(capacity: u32, now: Instant) -> Self {
        Self {
            capacity: capacity.max(1),
            tokens: capacity.max(1),
            last: now,
        }
    }

    fn step(&self) -> Duration {
        MINUTE / self.capacity
    }

    fn refill(&mut self, now: Instant) {
        let step = self.step();
        let elapsed = now.saturating_duration_since(self.last);
        let n = elapsed.as_nanos() / step.as_nanos().max(1);
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        self.tokens = self.tokens.saturating_add(n).min(self.capacity);
        if self.tokens == self.capacity {
            self.last = now;
        } else if let Some(advance) = step.checked_mul(n) {
            self.last = self.last.checked_add(advance).unwrap_or(now);
        }
    }

    fn full(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.tokens == self.capacity
    }

    /// Take a token, or how long until there is one.
    fn take(&mut self, now: Instant) -> Result<(), Duration> {
        self.refill(now);
        if self.tokens > 0 {
            self.tokens = self.tokens.saturating_sub(1);
            return Ok(());
        }
        let since = now.saturating_duration_since(self.last);
        Err(self
            .step()
            .saturating_sub(since)
            .max(Duration::from_millis(1)))
    }

    fn give_back(&mut self) {
        self.tokens = self.tokens.saturating_add(1).min(self.capacity);
    }
}

/// The key a source is counted by: an IPv4 address (also written IPv4-mapped), an IPv6 /64, or
/// `None` when the server does not pass the peer's address on.
pub fn source_key(ip: Option<IpAddr>) -> Option<IpAddr> {
    match ip.map(|ip| ip.to_canonical()) {
        Some(IpAddr::V6(v6)) => {
            let mut o = v6.octets();
            if let Some(tail) = o.get_mut(8..) {
                tail.fill(0);
            }
            Some(IpAddr::V6(o.into()))
        }
        other => other,
    }
}

#[derive(Debug)]
struct State {
    global: Bucket,
    sources: HashMap<Option<IpAddr>, Bucket>,
    known_good: VecDeque<[u8; 32]>,
}

/// What may happen with a request's credentials.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// A credential that worked before: check it, no token needed.
    KnownGood,
    /// Check it; tokens were taken from `source` (and the shared bucket), to give back if it works.
    Check(Option<IpAddr>),
    /// Refuse without looking at the credentials; a token comes back in this long.
    Wait(Duration),
}

/// The buckets and the credentials known to work. See the module documentation.
#[derive(Debug)]
pub struct LoginLimiter {
    state: Mutex<State>,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl LoginLimiter {
    /// Full buckets at `now`.
    pub fn new(now: Instant) -> Self {
        Self {
            state: Mutex::new(State {
                global: Bucket::new(GLOBAL_FAILURES_PER_MINUTE, now),
                sources: HashMap::new(),
                known_good: VecDeque::new(),
            }),
        }
    }

    /// Before a check of the credential whose HMAC is `mac`, from `ip`.
    pub fn gate(&self, mac: &[u8; 32], ip: Option<IpAddr>, now: Instant) -> Gate {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Every remembered credential is compared, so the time taken says nothing about which.
        let known = s
            .known_good
            .iter()
            .fold(false, |hit, k| crate::auth::constant_time_eq(k, mac) | hit);
        if known {
            return Gate::KnownGood;
        }
        let mut key = source_key(ip);
        if !s.sources.contains_key(&key) && s.sources.len() >= MAX_SOURCES {
            s.sources.retain(|_, b| !b.full(now));
            if s.sources.len() >= MAX_SOURCES {
                key = None;
            }
        }
        let source = s
            .sources
            .entry(key)
            .or_insert_with(|| Bucket::new(SOURCE_FAILURES_PER_MINUTE, now));
        if let Err(wait) = source.take(now) {
            return Gate::Wait(wait);
        }
        if let Err(wait) = s.global.take(now) {
            if let Some(b) = s.sources.get_mut(&key) {
                b.give_back();
            }
            return Gate::Wait(wait);
        }
        Gate::Check(key)
    }

    /// The credential `mac` worked: the tokens its check took (`gate` said `Check(key)`) come
    /// back, and it passes without one from now on.
    pub fn succeeded(&self, mac: &[u8; 32], gate: &Gate) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Gate::Check(key) = gate {
            if let Some(b) = s.sources.get_mut(key) {
                b.give_back();
            }
            s.global.give_back();
        }
        if !s.known_good.iter().any(|k| k == mac) {
            if s.known_good.len() >= MAX_KNOWN_GOOD {
                s.known_good.pop_front();
            }
            s.known_good.push_back(*mac);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn wait(g: &Gate) -> bool {
        matches!(g, Gate::Wait(_))
    }

    #[test]
    fn a_source_gets_twenty_failures_a_minute_then_waits() {
        let t0 = Instant::now();
        let l = LoginLimiter::new(t0);
        let ip = Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)));
        let bad = [1u8; 32];
        for i in 0..SOURCE_FAILURES_PER_MINUTE {
            assert!(!wait(&l.gate(&bad, ip, t0)), "attempt {i}");
        }
        let Gate::Wait(d) = l.gate(&bad, ip, t0) else {
            panic!("the 21st failure in a minute waits");
        };
        assert_eq!(d, Duration::from_secs(3));
        // Another source is not held up; three seconds later this one may try once more.
        let other = Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 8)));
        assert!(!wait(&l.gate(&bad, other, t0)));
        let t3 = t0 + Duration::from_secs(3);
        assert!(!wait(&l.gate(&bad, ip, t3)));
        assert!(wait(&l.gate(&bad, ip, t3)));
    }

    #[test]
    fn every_source_together_gets_a_hundred() {
        let t0 = Instant::now();
        let l = LoginLimiter::new(t0);
        let bad = [1u8; 32];
        for i in 0..GLOBAL_FAILURES_PER_MINUTE {
            let ip = Some(IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i)));
            assert!(!wait(&l.gate(&bad, ip, t0)), "source {i}");
        }
        let fresh = Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)));
        assert!(wait(&l.gate(&bad, fresh, t0)));
    }

    #[test]
    fn a_credential_that_worked_passes_without_a_token() {
        let t0 = Instant::now();
        let l = LoginLimiter::new(t0);
        let (good, bad) = ([7u8; 32], [1u8; 32]);
        // A success gives its tokens back.
        let g = l.gate(&good, None, t0);
        assert_eq!(g, Gate::Check(None));
        l.succeeded(&good, &g);
        for _ in 0..SOURCE_FAILURES_PER_MINUTE {
            assert!(!wait(&l.gate(&bad, None, t0)));
        }
        assert!(wait(&l.gate(&bad, None, t0)));
        // The guesser waits; the service with the credential that worked does not.
        assert_eq!(l.gate(&good, None, t0), Gate::KnownGood);
    }

    #[test]
    fn ipv6_counts_per_64_and_mapped_ipv4_as_ipv4() {
        let a: IpAddr = "2001:db8:1:2::1"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let b: IpAddr = "2001:db8:1:2:ffff::9"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(source_key(Some(a)), source_key(Some(b)));
        let m: IpAddr = "::ffff:192.0.2.7"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(
            source_key(Some(m)),
            Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)))
        );
        assert_eq!(source_key(None), None);
    }
}
