//! Inbound eviction ([P2P-29]): when every inbound slot is taken, which inbound peer, if any, makes
//! room for a new one. Peers that are hard for an attacker to imitate are protected, and the rest
//! give way in the address group ([P2P-9], [P2P-27], [P2P-28]) that holds the most connections.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::util::PeerId;

/// Protected by keyed group hash.
pub const PROTECT_BY_GROUP: usize = 4;
/// Protected by lowest ping.
pub const PROTECT_BY_PING: usize = 8;
/// Protected by most recent new transaction.
pub const PROTECT_BY_TX: usize = 4;
/// Protected by most recent new block.
pub const PROTECT_BY_BLOCK: usize = 4;

/// One inbound peer, as eviction sees it.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The peer.
    pub id: PeerId,
    /// Its address group (onion-port peers share one, [P2P-27]; AS-based with a map, [P2P-28]).
    pub group: Vec<u8>,
    /// The group hashed with the node's secret key: which groups are protected cannot be
    /// predicted from outside.
    pub keyed_group: u64,
    /// When it connected.
    pub connected: Instant,
    /// Its lowest ping round trip, if measured.
    pub min_ping: Option<Duration>,
    /// When it last sent a transaction new to the mempool.
    pub last_tx: Option<Instant>,
    /// When it last delivered a block that became the tip.
    pub last_block: Option<Instant>,
    /// It reached us over an overlay network (the onion port, [P2P-27]) or from a loopback
    /// address: such peers are few and look young, so part of the uptime protection goes to them.
    pub disadvantaged: bool,
}

/// [`Candidate::disadvantaged`] for a peer at `ip`: one on the onion listener, an overlay address,
/// or a loopback address. The address is taken in canonical form, so a local peer on a dual-stack
/// listener (`::ffff:127.0.0.1`) counts as loopback, as on an IPv4 one.
pub fn is_disadvantaged(ip: &std::net::IpAddr, onion_inbound: bool) -> bool {
    let ip = ip.to_canonical();
    onion_inbound || crate::overlay::internal_net(&ip).is_some() || ip.is_loopback()
}

/// Remove the `k` candidates that sort last by `key` (the ones protected).
fn protect<K: Ord>(c: &mut Vec<Candidate>, k: usize, key: impl FnMut(&Candidate) -> K) {
    c.sort_by_key(key);
    let keep = c.len().saturating_sub(k);
    c.truncate(keep);
}

/// Remove up to `k` candidates with the latest `when`; those that never did it are not protected.
fn protect_recent(c: &mut Vec<Candidate>, k: usize, when: impl Fn(&Candidate) -> Option<Instant>) {
    c.sort_by_key(&when);
    let n = c.iter().rev().take(k).filter(|p| when(p).is_some()).count();
    let keep = c.len().saturating_sub(n);
    c.truncate(keep);
}

/// The peer to disconnect for a new inbound connection, or `None` if every one is protected (the
/// new connection is then refused).
pub fn select(mut c: Vec<Candidate>) -> Option<PeerId> {
    // Ties keep a fixed order: younger first, so an older peer is protected.
    c.sort_by_key(|p| (Reverse(p.connected), p.id));
    protect(&mut c, PROTECT_BY_GROUP, |p| p.keyed_group);
    protect(&mut c, PROTECT_BY_PING, |p| {
        Reverse(p.min_ping.unwrap_or(Duration::MAX))
    });
    protect_recent(&mut c, PROTECT_BY_TX, |p| p.last_tx);
    protect_recent(&mut c, PROTECT_BY_BLOCK, |p| p.last_block);
    // Half of the rest by uptime: up to a quarter of them disadvantaged peers first.
    let half = c.len() / 2;
    let quarter = c.len() / 4;
    let mut kept = 0;
    let mut by_age: Vec<(Instant, PeerId)> = c
        .iter()
        .filter(|p| p.disadvantaged)
        .map(|p| (p.connected, p.id))
        .collect();
    by_age.sort_unstable();
    let shielded: Vec<PeerId> = by_age.iter().take(quarter).map(|(_, id)| *id).collect();
    c.retain(|p| !shielded.contains(&p.id));
    kept += shielded.len();
    protect(&mut c, half.saturating_sub(kept), |p| Reverse(p.connected));
    // The group with the most connections gives way; a tie goes to the group whose youngest
    // member is youngest. Its youngest member is evicted.
    let mut groups: HashMap<&[u8], (usize, Instant, PeerId)> = HashMap::new();
    for p in &c {
        let e = groups
            .entry(p.group.as_slice())
            .or_insert((0, p.connected, p.id));
        e.0 += 1;
        if (p.connected, p.id) > (e.1, e.2) {
            (e.1, e.2) = (p.connected, p.id);
        }
    }
    groups
        .into_values()
        .max_by_key(|(n, youngest, id)| (*n, *youngest, *id))
        .map(|(_, _, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: PeerId, group: u8, t0: Instant) -> Candidate {
        Candidate {
            id,
            group: vec![4, group],
            keyed_group: u64::from(group),
            connected: t0 + Duration::from_secs(id),
            min_ping: Some(Duration::from_millis(100 + id)),
            last_tx: None,
            last_block: None,
            disadvantaged: false,
        }
    }

    #[test]
    fn a_few_peers_are_all_protected() {
        // covers: [P2P-29] [P2P-11]
        let t0 = Instant::now();
        let few: Vec<_> = (1..=PROTECT_BY_GROUP as u64 + PROTECT_BY_PING as u64)
            .map(|i| cand(i, u8::try_from(i).unwrap(), t0))
            .collect();
        assert_eq!(select(few), None);
        assert_eq!(select(Vec::new()), None);
    }

    #[test]
    fn the_crowded_group_gives_up_its_youngest() {
        // covers: [P2P-29] [P2P-9]
        let t0 = Instant::now();
        // 20 honest peers in groups of their own, then 20 from one attacker group, all with the
        // worst pings.
        let mut c: Vec<_> = (1..=20)
            .map(|i| cand(i, u8::try_from(i).unwrap(), t0))
            .collect();
        for i in 21..=40 {
            let mut p = cand(i, 200, t0);
            p.min_ping = Some(Duration::from_secs(1));
            c.push(p);
        }
        let out = select(c.clone()).unwrap();
        assert!(out > 20, "an attacker peer is evicted, not {out}");
        assert_eq!(out, 40, "its youngest");

        // Peers that relayed recently are protected even in a crowded group.
        for p in c.iter_mut().filter(|p| p.id >= 37) {
            p.last_tx = Some(t0 + Duration::from_secs(1_000 + p.id));
        }
        let out = select(c).unwrap();
        assert!((21..37).contains(&out), "{out}");
    }

    #[test]
    fn onion_port_peers_count_as_one_group_and_keep_some_uptime_protection() {
        // covers: [P2P-29] [P2P-27]
        let t0 = Instant::now();
        // 24 clearnet peers in distinct groups and 12 onion-port peers sharing one group.
        let mut c: Vec<_> = (1..=24)
            .map(|i| cand(i, u8::try_from(i).unwrap(), t0))
            .collect();
        for i in 25..=36 {
            let mut p = cand(i, 0, t0);
            p.group = vec![9, 4];
            p.keyed_group = 0;
            p.disadvantaged = true;
            p.min_ping = Some(Duration::from_secs(2));
            c.push(p);
        }
        let out = select(c.clone()).unwrap();
        assert!(out >= 25, "the onion group is the crowded one: {out}");
        // The oldest onion peers were shielded by uptime; the youngest goes.
        assert_eq!(out, 36);

        // Keyed group protection cannot be predicted: another key protects other groups.
        let mut other = c.clone();
        for p in &mut other {
            p.keyed_group = u64::MAX - p.keyed_group;
        }
        assert!(select(other).is_some());
    }

    #[test]
    fn a_local_peer_on_a_dual_stack_listener_is_disadvantaged_too() {
        // Found in review: on a `[::]` listener a local (Tor daemon) connection arrives as
        // ::ffff:127.0.0.1, which `Ipv6Addr::is_loopback` does not count.
        // covers: [P2P-29] [P2P-27]
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let mapped = IpAddr::V6(Ipv4Addr::LOCALHOST.to_ipv6_mapped());
        assert!(is_disadvantaged(&v4, false));
        assert!(is_disadvantaged(&mapped, false));
        assert!(is_disadvantaged(&IpAddr::V6(Ipv6Addr::LOCALHOST), false));
        let tor = crate::overlay::Overlay {
            net: crate::overlay::Net::Tor,
            key: [1; 32],
        };
        assert!(is_disadvantaged(&IpAddr::V6(tor.internal_ip()), false));
        assert!(is_disadvantaged(
            &IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
            true
        ));
        assert!(!is_disadvantaged(
            &IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
            false
        ));
        let public_mapped = IpAddr::V6(Ipv4Addr::new(8, 8, 8, 8).to_ipv6_mapped());
        assert!(!is_disadvantaged(&public_mapped, false));
    }
}
