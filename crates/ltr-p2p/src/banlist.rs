//! Discouraged and banned IP addresses ([P2P-10]), saved to `banlist.dat`.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};

use ltr_primitives::encode::{DecodeError, Reader};

const FILE_MAGIC: &[u8; 8] = b"LTRBANS2";
/// The first format: every entry a ban, without the flag telling discouragements apart.
const FILE_MAGIC_V1: &[u8; 8] = b"LTRBANS1";
/// Most discouragements kept ([P2P-10]); past it the one ending soonest goes.
pub const MAX_DISCOURAGED: usize = 10_000;
/// Most entries in all, and in `banlist.dat` ([P2P-10]); past it the entry ending soonest goes,
/// a discouragement before an operator's ban.
pub const MAX_BANS: usize = 100_000;

/// IPv4-mapped IPv6 addresses count as the IPv4 address.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// What a ban of `ip` covers ([P2P-10]): an IPv4 address, or the /64 of an IPv6 one (one host
/// usually has a whole /64, so banning single addresses in it would be no ban at all).
pub fn ban_key(ip: IpAddr) -> IpAddr {
    match canonical(ip) {
        IpAddr::V6(v6) => {
            let mut o = v6.octets();
            for b in o.iter_mut().skip(8) {
                *b = 0;
            }
            IpAddr::V6(Ipv6Addr::from(o))
        }
        v4 @ IpAddr::V4(_) => v4,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ban {
    until: u64,
    /// Set automatically for misbehaviour, not by the operator.
    discouraged: bool,
}

/// Banned and discouraged addresses with the Unix time each ends ([P2P-10]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BanList {
    bans: BTreeMap<IpAddr, Ban>,
}

impl BanList {
    /// Ban `ip` (its /64 for IPv6) until `until`, as the operator asked (extends, never
    /// shortens, an existing ban).
    pub fn ban(&mut self, ip: IpAddr, until: u64) {
        self.insert(ip, until, false);
    }

    /// Discourage `ip` (its /64 for IPv6) until `until` for misbehaviour ([P2P-10]). At most
    /// [`MAX_DISCOURAGED`] are kept: a flood of misbehaving addresses cannot grow the list
    /// without bound.
    pub fn discourage(&mut self, ip: IpAddr, until: u64) {
        self.insert(ip, until, true);
        // Counted only when there could be too many.
        if self.bans.len() > MAX_DISCOURAGED
            && self.bans.values().filter(|b| b.discouraged).count() > MAX_DISCOURAGED
        {
            self.evict(true);
        }
    }

    fn insert(&mut self, ip: IpAddr, until: u64, discouraged: bool) {
        let e = self
            .bans
            .entry(ban_key(ip))
            .or_insert(Ban { until, discouraged });
        e.until = e.until.max(until);
        // An operator's ban stays one.
        e.discouraged &= discouraged;
        while self.bans.len() > MAX_BANS {
            let any_discouraged = self.bans.values().any(|b| b.discouraged);
            self.evict(any_discouraged);
        }
    }

    /// Drop the entry ending soonest, among discouragements if `discouraged`.
    fn evict(&mut self, discouraged: bool) {
        let first = self
            .bans
            .iter()
            .filter(|(_, b)| b.discouraged || !discouraged)
            .min_by_key(|(_, b)| b.until)
            .map(|(ip, _)| *ip);
        if let Some(ip) = first {
            self.bans.remove(&ip);
        }
    }

    /// Lift a discouragement of `ip` (its /64 for IPv6), not an operator's ban; true if there was one.
    pub fn forgive(&mut self, ip: IpAddr) -> bool {
        let key = ban_key(ip);
        self.bans.get(&key).is_some_and(|b| b.discouraged) && self.bans.remove(&key).is_some()
    }

    /// Lift the ban on `ip` (its /64 for IPv6); true if there was one.
    pub fn unban(&mut self, ip: IpAddr) -> bool {
        self.bans.remove(&ban_key(ip)).is_some()
    }

    /// True if `ip` is banned or discouraged at `now`.
    pub fn is_banned(&self, ip: IpAddr, now: u64) -> bool {
        self.bans.get(&ban_key(ip)).is_some_and(|b| b.until > now)
    }

    /// Drop expired bans.
    pub fn sweep(&mut self, now: u64) {
        self.bans.retain(|_, b| b.until > now);
    }

    /// Current bans: an IPv4 address, or the first address of an IPv6 /64.
    pub fn list(&self, now: u64) -> Vec<(IpAddr, u64)> {
        self.bans
            .iter()
            .filter(|(_, b)| b.until > now)
            .map(|(ip, b)| (*ip, b.until))
            .collect()
    }

    /// Lift every ban.
    pub fn clear(&mut self) {
        self.bans.clear();
    }

    /// Number of bans (including expired ones not yet swept).
    pub fn len(&self) -> usize {
        self.bans.len()
    }

    /// True if there are none.
    pub fn is_empty(&self) -> bool {
        self.bans.is_empty()
    }

    /// The saved form: at most [`MAX_BANS`] entries, as the list never holds more.
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = FILE_MAGIC.to_vec();
        ltr_primitives::encode::write_compact_size(&mut out, self.bans.len() as u64);
        for (ip, ban) in &self.bans {
            let v6 = match ip {
                IpAddr::V4(v4) => v4.to_ipv6_mapped(),
                IpAddr::V6(v6) => *v6,
            };
            out.extend_from_slice(&v6.octets());
            out.extend_from_slice(&ban.until.to_le_bytes());
            out.push(u8::from(ban.discouraged));
        }
        out
    }

    /// Load the saved form. A file that is not a ban list is an error; within one, entries past
    /// [`MAX_BANS`] and a damaged tail are ignored, so the bans before them still load.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let magic = r.take(FILE_MAGIC.len())?;
        let v1 = magic == FILE_MAGIC_V1;
        if magic != FILE_MAGIC && !v1 {
            return Err(DecodeError::Invalid("not a banlist.dat file"));
        }
        let n = r.compact_size()?;
        let mut list = Self::default();
        let entry = |r: &mut Reader<'_>| -> Result<(IpAddr, Ban), DecodeError> {
            let ip = IpAddr::V6(Ipv6Addr::from(r.array::<16>()?));
            let until = r.u64()?;
            let discouraged = !v1 && r.u8()? != 0;
            Ok((ip, Ban { until, discouraged }))
        };
        let mut read: u64 = 0;
        while read < n && list.bans.len() < MAX_BANS {
            let Ok((ip, ban)) = entry(&mut r) else {
                break;
            };
            list.insert(ip, ban.until, ban.discouraged);
            read += 1;
        }
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bans_expire_persist_and_treat_mapped_v4_as_v4() {
        // covers: [P2P-10]
        let mut b = BanList::default();
        let v4: IpAddr = "127.0.0.2"
            .parse()
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        let mapped: IpAddr = "::ffff:127.0.0.2".parse().unwrap_or(v4);
        b.ban(mapped, 100);
        assert!(b.is_banned(v4, 99));
        assert!(!b.is_banned(v4, 100));
        b.ban(v4, 50);
        assert_eq!(b.list(0), vec![(v4, 100)], "a ban is never shortened");
        let re = BanList::deserialize(&b.serialize()).unwrap_or_default();
        assert_eq!(re, b);
        b.sweep(200);
        assert!(b.is_empty());
        assert!(BanList::deserialize(b"nope").is_err());
    }

    fn v6(s: &str) -> IpAddr {
        s.parse().unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED))
    }

    #[test]
    fn an_ipv6_ban_covers_its_slash_64() {
        // covers: [P2P-10]
        // Review M17: bans were per IPv6 address, and a host has a whole /64 to move around in.
        let mut b = BanList::default();
        b.discourage(v6("2001:db8:1:2::1"), 100);
        assert!(b.is_banned(v6("2001:db8:1:2:ffff:ffff:ffff:ffff"), 0));
        assert!(b.is_banned(v6("2001:db8:1:2::abcd"), 0));
        assert!(!b.is_banned(v6("2001:db8:1:3::1"), 0));
        assert_eq!(b.list(0), vec![(v6("2001:db8:1:2::"), 100)]);
        assert!(b.unban(v6("2001:db8:1:2::77")));
        assert!(b.is_empty());
        // IPv4 stays per address.
        let a: IpAddr = "10.0.0.1"
            .parse()
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        b.ban(a, 100);
        assert!(!b.is_banned("10.0.0.2".parse().unwrap_or(a), 0));
    }

    #[test]
    fn a_discouragement_is_forgiven_and_an_operator_s_ban_is_not() {
        // covers: [P2P-10]
        let (a, b): (IpAddr, IpAddr) = ("1.2.3.4".parse().unwrap(), "5.6.7.8".parse().unwrap());
        let mut list = BanList::default();
        list.discourage(a, 100);
        list.discourage(b, 100);
        list.ban(b, 50);
        assert!(list.forgive(a) && !list.is_banned(a, 0));
        assert!(!list.forgive(a), "there is none any more");
        assert!(!list.forgive(b) && list.is_banned(b, 0));
    }

    #[test]
    fn discouragements_are_bounded_and_the_oldest_go_first() {
        // covers: [P2P-10]
        // Review M17: the list grew without bound; past 2^20 entries banlist.dat no longer loaded.
        let mut b = BanList::default();
        let manual: IpAddr = "192.0.2.1"
            .parse()
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        b.ban(manual, 1);
        let ip = |i: u32| IpAddr::V4(std::net::Ipv4Addr::from(0x0A00_0000 + i));
        let total = u32::try_from(MAX_DISCOURAGED).unwrap_or(0) + 10;
        for i in 0..total {
            b.discourage(ip(i), 1_000 + u64::from(i));
        }
        assert_eq!(b.len(), MAX_DISCOURAGED + 1, "the operator's ban is kept");
        assert!(b.is_banned(manual, 0));
        assert!(!b.is_banned(ip(0), 0), "the oldest discouragement went");
        assert!(b.is_banned(ip(total - 1), 0));
        let re = BanList::deserialize(&b.serialize()).unwrap_or_default();
        assert_eq!(re, b);
    }

    #[test]
    fn an_oversized_or_damaged_file_still_loads_what_it_can() {
        // covers: [P2P-10]
        let mut out = FILE_MAGIC_V1.to_vec();
        ltr_primitives::encode::write_compact_size(&mut out, 3 << 20);
        for i in 0..3u8 {
            out.extend_from_slice(
                &std::net::Ipv4Addr::new(10, 0, 0, i)
                    .to_ipv6_mapped()
                    .octets(),
            );
            out.extend_from_slice(&500u64.to_le_bytes());
        }
        out.extend_from_slice(&[1, 2, 3]); // a cut entry
        let b = BanList::deserialize(&out).unwrap_or_default();
        assert_eq!(b.len(), 3);
        assert!(
            b.is_banned(
                "10.0.0.2"
                    .parse()
                    .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                0
            )
        );
        // A full list saves at most MAX_BANS entries and loads them all again.
        let mut big = BanList::default();
        for i in 0..u32::try_from(MAX_BANS).unwrap_or(0) + 5 {
            big.ban(IpAddr::V4(std::net::Ipv4Addr::from(0x0B00_0000 + i)), 9);
        }
        assert_eq!(big.len(), MAX_BANS);
        assert_eq!(
            BanList::deserialize(&big.serialize())
                .unwrap_or_default()
                .len(),
            MAX_BANS
        );
    }
}
