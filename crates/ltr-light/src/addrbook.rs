//! The addresses the light client may dial, kept so that no one peer can fill them.
//!
//! Every address is filed under its *source*: the DNS seeds (and other addresses the client was
//! given), or the network group of the peer that announced it. One source holds at most
//! [`PER_SOURCE`] addresses, one network group at most [`PER_GROUP`], and gossip of an address
//! that is not routable is refused. A full table makes room by dropping the oldest address of
//! the largest source, so a flood of `addr` messages only ever pushes out its own sender's
//! addresses. Dials take the sources in turn ([`AddrBook::dial_order`]), so a source with many
//! addresses gets no more dials than one with few.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use ltr_p2p::addrman::{group, is_local_or_reserved};
use ltr_p2p::overlay::internal_net;

/// Addresses kept.
pub const MAX_ADDRS: usize = 1_000;
/// Addresses one announcing network group may place.
pub const PER_SOURCE: usize = 64;
/// Addresses of one network group (an IPv4 /16, an IPv6 /32) kept.
pub const PER_GROUP: usize = 4;
/// Dial failures in a row after which an address is forgotten.
const MAX_FAILURES: u8 = 3;

/// Who told the client of an address.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A DNS seed's answer, or an address the client was configured with.
    Seed,
    /// A peer, by its network group ([`netgroup`]).
    Peer(Vec<u8>),
}

#[derive(Clone, Debug)]
struct Entry {
    source: Source,
    group: Vec<u8>,
    seq: u64,
    failures: u8,
}

/// The known addresses.
#[derive(Debug, Default)]
pub struct AddrBook {
    entries: BTreeMap<SocketAddr, Entry>,
    seq: u64,
}

/// Whether `addr` can be reached across the internet: a port, a specific unicast address, not
/// loopback, private, link-local or otherwise reserved.
pub fn routable(addr: &SocketAddr) -> bool {
    let ip = addr.ip().to_canonical();
    addr.port() != 0
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_loopback()
        && !matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
        && !is_local_or_reserved(&ip)
}

/// The network group of `addr`: an IPv4 /16 or an IPv6 /32 when it is routable; a local address
/// (a node on this machine or this network, as in tests) is a group of its own, port included.
/// **All onion services are one group** (their internal addresses, [P2P-22] 5): an onion name costs
/// nothing to make and says nothing about who runs it or where, so any number of them counts once
/// where the filter-header cross-check counts network groups. It then always needs a peer that is not
/// an onion service.
pub fn netgroup(addr: &SocketAddr) -> Vec<u8> {
    if internal_net(&addr.ip()).is_some() {
        return vec![0xFE];
    }
    if routable(addr) {
        return group(&addr.ip());
    }
    let mut g = vec![0xFF];
    match addr.ip().to_canonical() {
        IpAddr::V4(v4) => g.extend(v4.octets()),
        IpAddr::V6(v6) => g.extend(v6.octets()),
    }
    g.extend(addr.port().to_be_bytes());
    g
}

/// [`netgroup`] as people read it: `a.b.0.0/16` for an IPv4 address, `x:y::/32` for an IPv6 one,
/// `onion` for an onion service, and the address itself for a local address (a group of its own).
pub fn netgroup_name(addr: &SocketAddr) -> String {
    if internal_net(&addr.ip()).is_some() {
        return "onion".to_owned();
    }
    if !routable(addr) {
        return addr.to_string();
    }
    match addr.ip().to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            format!("{a}.{b}.0.0/16")
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            format!("{a:x}:{b:x}::/32")
        }
    }
}

/// What a ban of `addr` covers: the whole IP of a routable address (any port), a local address
/// alone.
pub fn ban_key(addr: &SocketAddr) -> SocketAddr {
    if routable(addr) {
        SocketAddr::new(addr.ip().to_canonical(), 0)
    } else {
        *addr
    }
}

impl AddrBook {
    /// Number of addresses.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `addr` is known.
    pub fn contains(&self, addr: &SocketAddr) -> bool {
        self.entries.contains_key(addr)
    }

    /// Every address, in address order.
    pub fn iter(&self) -> impl Iterator<Item = &SocketAddr> {
        self.entries.keys()
    }

    fn count(&self, f: impl Fn(&Entry) -> bool) -> usize {
        self.entries.values().filter(|e| f(e)).count()
    }

    /// The oldest address `f` selects.
    fn oldest(&self, f: impl Fn(&Entry) -> bool) -> Option<SocketAddr> {
        self.entries
            .iter()
            .filter(|(_, e)| f(e))
            .min_by_key(|(_, e)| e.seq)
            .map(|(a, _)| *a)
    }

    /// Learn `addr` from `source`; whether it was kept. A peer's gossip of an address that is not
    /// routable is refused.
    pub fn add(&mut self, addr: SocketAddr, source: Source) -> bool {
        if self.entries.contains_key(&addr) || addr.port() == 0 {
            return false;
        }
        if matches!(source, Source::Peer(_)) && !routable(&addr) {
            return false;
        }
        let group = netgroup(&addr);
        if self.count(|e| e.group == group) >= PER_GROUP {
            return false;
        }
        if matches!(source, Source::Peer(_))
            && self.count(|e| e.source == source) >= PER_SOURCE
            && let Some(old) = self.oldest(|e| e.source == source)
        {
            // A source replaces only its own addresses.
            self.entries.remove(&old);
        }
        if self.entries.len() >= MAX_ADDRS {
            let mut sizes: BTreeMap<&Source, usize> = BTreeMap::new();
            for e in self.entries.values() {
                *sizes.entry(&e.source).or_default() += 1;
            }
            let largest = sizes
                .into_iter()
                .max_by_key(|(_, n)| *n)
                .map(|(s, _)| s.clone());
            if let Some(s) = largest
                && let Some(old) = self.oldest(|e| e.source == s)
            {
                self.entries.remove(&old);
            }
        }
        self.seq = self.seq.wrapping_add(1);
        self.entries.insert(
            addr,
            Entry {
                source,
                group,
                seq: self.seq,
                failures: 0,
            },
        );
        true
    }

    /// A dial to `addr` failed: after [`MAX_FAILURES`] in a row it is forgotten.
    pub fn failed(&mut self, addr: &SocketAddr) {
        let gone = self.entries.get_mut(addr).is_some_and(|e| {
            e.failures = e.failures.saturating_add(1);
            e.failures >= MAX_FAILURES
        });
        if gone {
            self.entries.remove(addr);
        }
    }

    /// A connection to `addr` was made.
    pub fn connected(&mut self, addr: &SocketAddr) {
        if let Some(e) = self.entries.get_mut(addr) {
            e.failures = 0;
        }
    }

    /// Every address in the order to dial: one from each source in turn (the seeds first),
    /// each source's oldest first.
    pub fn dial_order(&self) -> Vec<SocketAddr> {
        let mut by_source: BTreeMap<&Source, Vec<(u64, SocketAddr)>> = BTreeMap::new();
        for (a, e) in &self.entries {
            by_source.entry(&e.source).or_default().push((e.seq, *a));
        }
        let mut lists: Vec<Vec<(u64, SocketAddr)>> = by_source.into_values().collect();
        for l in &mut lists {
            l.sort_unstable();
            l.reverse(); // popped from the end: oldest first
        }
        let mut out = Vec::with_capacity(self.entries.len());
        loop {
            let mut any = false;
            for l in &mut lists {
                if let Some((_, a)) = l.pop() {
                    out.push(a);
                    any = true;
                }
            }
            if !any {
                return out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn a(x: u8, y: u8, z: u8) -> SocketAddr {
        SocketAddr::from(([x, y, z, 1], 9_333))
    }

    #[test]
    fn network_groups_are_named_as_the_cross_check_counts_them() {
        assert_eq!(netgroup_name(&a(169, 58, 90)), "169.58.0.0/16");
        assert_eq!(
            netgroup_name(&"[2a01:4f8:1:2::1]:47333".parse().unwrap()),
            "2a01:4f8::/32"
        );
        assert_eq!(
            netgroup_name(&"127.0.0.1:18444".parse().unwrap()),
            "127.0.0.1:18444"
        );
    }

    #[test]
    fn any_number_of_onion_services_is_one_network_group() {
        // covers: [P2P-20] [P2P-22]
        // Making onion names is free: two names, or two ports of one, must not pass as the two
        // independent networks the filter-header cross-check asks for.
        let onion = |key: u8, port: u16| {
            let o = ltr_p2p::overlay::Overlay {
                net: ltr_p2p::overlay::Net::Tor,
                key: [key; 32],
            };
            SocketAddr::new(IpAddr::V6(o.internal_ip()), port)
        };
        let one = netgroup(&onion(1, 47_333));
        for other in [onion(1, 47_334), onion(2, 47_333), onion(200, 1)] {
            assert_eq!(netgroup(&other), one, "{other}");
            assert_eq!(netgroup_name(&other), "onion");
        }
        // A clearnet or local address is never in it, and a ban is still of one onion service alone.
        for ip in [a(20, 1, 0), a(127, 0, 0), a(10, 0, 0)] {
            assert_ne!(netgroup(&ip), one, "{ip}");
        }
        assert_eq!(ban_key(&onion(1, 47_333)), onion(1, 47_333));
        assert_ne!(ban_key(&onion(1, 47_333)), ban_key(&onion(2, 47_333)));
    }

    #[test]
    fn groups_bans_and_routability() {
        assert!(routable(&a(20, 1, 0)));
        for local in [
            SocketAddr::from(([127, 0, 0, 1], 1)),
            SocketAddr::from(([10, 0, 0, 1], 1)),
            SocketAddr::from(([192, 168, 0, 1], 1)),
            SocketAddr::from(([0, 0, 0, 0], 1)),
            SocketAddr::from(([20, 1, 0, 1], 0)),
        ] {
            assert!(!routable(&local), "{local}");
        }
        assert_eq!(netgroup(&a(20, 1, 0)), netgroup(&a(20, 1, 7)));
        assert_ne!(netgroup(&a(20, 1, 0)), netgroup(&a(20, 2, 0)));
        let l1 = SocketAddr::from(([127, 0, 0, 1], 1));
        let l2 = SocketAddr::from(([127, 0, 0, 1], 2));
        assert_ne!(
            netgroup(&l1),
            netgroup(&l2),
            "local nodes are groups of their own"
        );
        assert_eq!(
            ban_key(&a(20, 1, 0)),
            ban_key(&"20.1.0.1:1".parse().unwrap())
        );
        assert_eq!(ban_key(&l1), l1);
    }

    #[test]
    fn a_source_and_a_group_are_capped() {
        let mut b = AddrBook::default();
        let flood = Source::Peer(vec![9]);
        for x in 0..=255u8 {
            for y in 0..10u8 {
                b.add(a(30, x, y), flood.clone());
            }
        }
        assert_eq!(b.count(|e| e.source == flood), PER_SOURCE);
        assert!(b.count(|e| e.group == netgroup(&a(30, 0, 0))) <= PER_GROUP);
        assert!(b.add(a(20, 1, 0), Source::Seed));
        assert!(!b.add(SocketAddr::from(([10, 0, 0, 1], 9_333)), flood.clone()));
    }

    #[test]
    fn dials_take_sources_in_turn() {
        let mut b = AddrBook::default();
        for x in 0..10u8 {
            b.add(a(30, x, 0), Source::Peer(vec![9]));
        }
        b.add(a(20, 1, 0), Source::Seed);
        b.add(a(21, 1, 0), Source::Seed);
        let order = b.dial_order();
        assert_eq!(
            &order[..4],
            &[a(20, 1, 0), a(30, 0, 0), a(21, 1, 0), a(30, 1, 0)]
        );
    }

    #[test]
    fn failures_forget_an_address() {
        let mut b = AddrBook::default();
        b.add(a(20, 1, 0), Source::Seed);
        b.failed(&a(20, 1, 0));
        b.connected(&a(20, 1, 0));
        b.failed(&a(20, 1, 0));
        b.failed(&a(20, 1, 0));
        assert!(b.contains(&a(20, 1, 0)));
        b.failed(&a(20, 1, 0));
        assert!(!b.contains(&a(20, 1, 0)));
    }
}
