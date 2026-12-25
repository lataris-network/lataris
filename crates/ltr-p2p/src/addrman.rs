//! The address manager ([P2P-9]): known peer addresses in bucketed **new** and **tried** tables.
//!
//! Bucket and slot come from a hash keyed with a per-node secret, of the address's network
//! group and the group of the peer that told us about it. Addresses one source group sends can
//! land in only [`NEW_BUCKETS_PER_SOURCE`] of the new buckets, and an attacker cannot predict
//! which slot an address takes. So a flood of addresses from a few networks cannot take over
//! the table (an eclipse attack).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::asmap::Asmap;
use crate::onlynet::Reach;
use crate::overlay::{Net, Overlay};

use ltr_crypto::hash::{Tag, TaggedHasher};
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader, write_var_bytes};

use crate::util::Rng;
use crate::wire::TimedAddr;

/// Buckets in the new table.
pub const NEW_BUCKETS: usize = 256;
/// Buckets in the tried table.
pub const TRIED_BUCKETS: usize = 64;
/// Slots per bucket.
pub const BUCKET_SIZE: usize = 64;
/// New buckets one source group can reach.
pub const NEW_BUCKETS_PER_SOURCE: u64 = 32;
/// Tried buckets one address group can reach.
pub const TRIED_BUCKETS_PER_GROUP: u64 = 8;

/// The wait after the first failed connection to an address ([P2P-9]): the node looks for one to dial
/// once a second.
const FIRST_WAIT: Duration = Duration::from_millis(500);
const DAY: u64 = 24 * 60 * 60;
const FILE_MAGIC: &[u8; 8] = b"LTRPEER3";
/// The earlier formats, still read: 2 is the same layout, but its attempts were counted for every
/// dial, also while nothing at all could be reached, so they say nothing and are read as zero; 1 has
/// no overlay names either.
const FILE_MAGIC_V2: &[u8; 8] = b"LTRPEER2";
const FILE_MAGIC_V1: &[u8; 8] = b"LTRPEER1";

/// The group of an address an AS map covers ([P2P-28]): 10, then the AS number (big-endian).
pub fn as_group(asn: u32) -> Vec<u8> {
    let mut g = vec![10];
    g.extend_from_slice(&asn.to_be_bytes());
    g
}

/// The network group of an IP without an AS map: an overlay address's network and hash bits, each
/// loopback address alone, otherwise its /16 (IPv4) or /32 (IPv6). An IPv4-mapped IPv6 address
/// (an IPv4 peer on a dual-stack listener) is grouped as the IPv4 address.
pub fn group(ip: &IpAddr) -> Vec<u8> {
    let canonical = ip.to_canonical();
    let ip = &canonical;
    // [P2P-22]: an overlay address's group comes from its network and hash.
    if let Some(g) = crate::overlay::internal_group(ip) {
        return g;
    }
    // [P2P-9]: each loopback address is a group of its own.
    if ip.is_loopback() {
        let mut g = vec![0];
        match ip {
            IpAddr::V4(v4) => g.extend(v4.octets()),
            IpAddr::V6(v6) => g.extend(v6.octets()),
        }
        return g;
    }
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            vec![4, o[0], o[1]]
        }
        IpAddr::V6(v6) => {
            let o = v6.octets();
            vec![6, o[0], o[1], o[2], o[3]]
        }
    }
}

/// Whether a newly learned address from an `addr` message of `count` entries is forwarded
/// ([P2P-8]): small messages only, and a time within 10 minutes of now, either way.
pub fn is_forwardable(count: usize, time: u64, now: u64) -> bool {
    count <= 10 && time.abs_diff(now) <= 600
}

/// True for an address of a private, shared, link-local, documentation or otherwise reserved
/// range, of IPv4 or IPv6 ([P2P-8]): not reachable across the internet. Loopback is not among
/// them (its own rule applies, [`Source::accepts`]), nor the internal addresses of overlays
/// ([P2P-22]), which are told apart before this is asked.
pub fn is_local_or_reserved(ip: &IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // shared address space, 100.64/10
                || (a == 192 && b == 0 && c == 0) // IETF protocol assignments, 192.0.0/24
                || (a == 198 && (b == 18 || b == 19)) // benchmarking, 198.18/15
                || a >= 240 // reserved, 240/4, and broadcast
        }
        IpAddr::V6(v6) => {
            let [s0, s1, s2, s3, ..] = v6.segments();
            (s0 & 0xfe00) == 0xfc00 // unique local, fc00::/7
                || (s0 & 0xffc0) == 0xfe80 // link-local, fe80::/10
                || (s0 & 0xffc0) == 0xfec0 // site-local (deprecated), fec0::/10
                || (s0 == 0x2001 && s1 == 0x0db8) // documentation, 2001:db8::/32
                || (s0 == 0x0100 && s1 == 0 && s2 == 0 && s3 == 0) // discard-only, 100::/64
                || (s0 == 0 && !v6.is_loopback()) // ::/16 other than ::1 (unspecified, IPv4-compatible)
        }
    }
}

/// True for addresses worth keeping at all ([P2P-8]): a specific, non-multicast IP, a port,
/// and loopback only when the source is loopback too.
pub fn is_acceptable(addr: &SocketAddr, source: &IpAddr) -> bool {
    Source::Ip(source).accepts(addr)
}

/// Who told us about an address.
#[derive(Clone, Copy, Debug)]
pub enum Source<'a> {
    /// A peer at this IP.
    Ip(&'a IpAddr),
    /// A peer known only by this address group, its IP being someone else's: an onion peer, whose
    /// connection comes from the local Tor daemon ([P2P-27]). Never a loopback source ([P2P-8]).
    Group(&'a [u8]),
}

impl Source<'_> {
    /// [`is_acceptable`] for an address from this source.
    pub fn accepts(&self, addr: &SocketAddr) -> bool {
        // Canonical forms: a peer on a dual-stack listener has an IPv4-mapped address.
        let ip = addr.ip().to_canonical();
        let loopback_source = match self {
            Self::Ip(s) => s.to_canonical().is_loopback(),
            Self::Group(_) => false,
        };
        addr.port() != 0
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && !(matches!(ip, IpAddr::V4(v4) if v4.is_broadcast()))
            && (!ip.is_loopback() || loopback_source)
    }
}

fn addr_bytes(a: &SocketAddr) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    let v6 = match a.ip() {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    };
    out.extend_from_slice(&v6.octets());
    out.extend_from_slice(&a.port().to_le_bytes());
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    addr: SocketAddr,
    services: u64,
    /// When the address was last seen alive (as claimed or observed).
    time: u64,
    source_group: Vec<u8>,
    last_try: u64,
    last_success: u64,
    /// Failed connections since the last success, of those that say something about the address
    /// ([`AddrMan::failed`]).
    attempts: u32,
    /// When a failure was last counted; not saved.
    last_counted: Option<Instant>,
    /// Failed connections in a row, whatever they say about the address, and when the next one may be
    /// made ([`AddrMan::wait`]); not saved.
    in_a_row: u32,
    not_before: Option<Instant>,
    tried: bool,
}

impl Entry {
    /// No wait before the next connection.
    const fn may_be_dialled(&mut self) {
        self.in_a_row = 0;
        self.not_before = None;
    }

    /// Not worth keeping or trying ([P2P-9]).
    fn is_terrible(&self, now: u64) -> bool {
        if self.last_try != 0 && now.saturating_sub(self.last_try) < 60 {
            return false; // just tried: give it a chance
        }
        self.time > now + 600
            || now.saturating_sub(self.time) > 30 * DAY
            || (self.last_success == 0 && self.attempts >= 3)
            || (now.saturating_sub(self.last_success) > 7 * DAY && self.attempts >= 10)
    }

    /// Relative chance of being selected, in millionths: lower after recent or repeated
    /// failures (×0.01 if tried in the last 10 minutes, ×0.66 per failed attempt, up to 8).
    fn chance_ppm(&self, now: u64) -> u64 {
        let mut c: u64 = 1_000_000;
        if now.saturating_sub(self.last_try) < 600 {
            c /= 100;
        }
        for _ in 0..self.attempts.min(8) {
            c = c * 66 / 100;
        }
        c.max(1)
    }
}

impl Encode for Entry {
    fn encode_to(&self, out: &mut Vec<u8>) {
        TimedAddr {
            time: self.time,
            services: self.services,
            addr: self.addr,
        }
        .encode_to(out);
        write_var_bytes(out, &self.source_group);
        out.extend_from_slice(&self.last_try.to_le_bytes());
        out.extend_from_slice(&self.last_success.to_le_bytes());
        out.extend_from_slice(&self.attempts.to_le_bytes());
        out.push(u8::from(self.tried));
    }
}

impl Decode for Entry {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let t = TimedAddr::decode_from(r)?;
        Ok(Self {
            addr: t.addr,
            services: t.services,
            time: t.time,
            source_group: r.var_bytes("source group", 17)?,
            last_try: r.u64()?,
            last_success: r.u64()?,
            attempts: r.u32()?,
            last_counted: None,
            in_a_row: 0,
            not_before: None,
            tried: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(DecodeError::Invalid("tried flag")),
            },
        })
    }
}

/// Where an entry sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pos {
    tried: bool,
    bucket: usize,
    slot: usize,
}

/// The addresses of one network in the address manager ([`AddrMan::counts_by_net`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetAddrs {
    /// The network.
    pub net: Reach,
    /// Addresses known on it.
    pub known: usize,
    /// Of those, addresses in the *tried* table.
    pub tried: usize,
}

/// The address manager.
pub struct AddrMan {
    key: [u8; 32],
    entries: HashMap<SocketAddr, (Entry, Pos)>,
    new_table: Vec<Option<SocketAddr>>,
    tried_table: Vec<Option<SocketAddr>>,
    /// The overlay behind each internal address ([P2P-22]); `true` for names the operator gave,
    /// which stay when their entry goes.
    overlays: HashMap<Ipv6Addr, (Overlay, bool)>,
    /// The AS map groups come from, when loaded ([P2P-28]).
    asmap: Option<Arc<Asmap>>,
}

impl AddrMan {
    /// Every structural invariant, or the first one broken (review finding R-13: the stateful fuzz
    /// target checks it after each step): each entry sits in the cell of its position, in the
    /// table its `tried` flag names, and each occupied cell holds an entry placed there.
    #[doc(hidden)]
    pub fn check_invariants(&self) -> Result<(), String> {
        for (addr, (e, pos)) in &self.entries {
            if e.addr != *addr || e.tried != pos.tried {
                return Err(format!("{addr}: entry fields"));
            }
            if self.occupant(*pos) != Some(*addr) {
                return Err(format!("{addr}: not in its cell"));
            }
        }
        for (tried, table) in [(false, &self.new_table), (true, &self.tried_table)] {
            for (i, cell) in table.iter().enumerate() {
                let Some(addr) = cell else { continue };
                let pos = Pos {
                    tried,
                    bucket: i / BUCKET_SIZE,
                    slot: i % BUCKET_SIZE,
                };
                if self.entries.get(addr).map(|(_, p)| *p) != Some(pos) {
                    return Err(format!("{addr}: a cell holds an address placed elsewhere"));
                }
            }
        }
        Ok(())
    }

    /// An empty manager with secret `key`.
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            key,
            entries: HashMap::new(),
            new_table: vec![None; NEW_BUCKETS * BUCKET_SIZE],
            tried_table: vec![None; TRIED_BUCKETS * BUCKET_SIZE],
            overlays: HashMap::new(),
            asmap: None,
        }
    }

    /// The address group of `ip` ([P2P-9]): with an AS map, the AS of an address the map covers
    /// ([P2P-28]); overlay addresses keep their own groups ([P2P-22]); otherwise [`group`].
    pub fn group(&self, ip: &IpAddr) -> Vec<u8> {
        if crate::overlay::internal_net(ip).is_none()
            && let Some(asn) = self.asmap.as_ref().and_then(|m| m.lookup(ip))
        {
            return as_group(asn);
        }
        group(ip)
    }

    /// The AS number of `ip` under the loaded map, if any ([P2P-28]).
    pub fn mapped_as(&self, ip: &IpAddr) -> Option<u32> {
        if crate::overlay::internal_net(ip).is_some() {
            return None;
        }
        self.asmap.as_ref().and_then(|m| m.lookup(ip))
    }

    /// The loaded AS map, if any.
    pub fn asmap(&self) -> Option<&Asmap> {
        self.asmap.as_deref()
    }

    /// Use `asmap` for groups from now on and place every known address again under the new
    /// groups ([P2P-28]). Source groups already recorded keep the form they were recorded in.
    pub fn set_asmap(&mut self, asmap: Option<Arc<Asmap>>, now: u64) {
        self.asmap = asmap;
        let mut placed: Vec<(Entry, Pos)> = self.entries.drain().map(|(_, ep)| ep).collect();
        placed.sort_by_key(|(_, p)| (p.tried, p.bucket, p.slot));
        self.new_table.fill(None);
        self.tried_table.fill(None);
        self.place_all(placed.into_iter().map(|(e, _)| e).collect(), now);
    }

    /// `group` hashed with this node's secret key: an order on groups that peers cannot predict
    /// (inbound eviction, [P2P-29]).
    pub fn keyed_group(&self, group: &[u8]) -> u64 {
        self.hash(&[b"evict", group])
    }

    /// Place `entries` with the current key and groups, tried ones first so they get their slots.
    /// Only then are the names that no placed entry has forgotten: while entries are being placed, one
    /// that goes says nothing about another port of its address still to come.
    fn place_all(&mut self, entries: Vec<Entry>, now: u64) {
        let names = std::mem::take(&mut self.overlays);
        let (tried, new): (Vec<Entry>, Vec<Entry>) = entries.into_iter().partition(|e| e.tried);
        for e in tried.into_iter().chain(new) {
            let pos = if e.tried {
                self.tried_pos(&e.addr)
            } else {
                self.new_pos(&e.addr, &e.source_group)
            };
            self.place(e, pos, now);
        }
        self.overlays = names;
        let held = self.held_ips();
        self.overlays
            .retain(|ip, (_, given)| *given || held.contains(&IpAddr::V6(*ip)));
    }

    /// The IP addresses that have an entry, whatever the port: to look up many names at once.
    fn held_ips(&self) -> HashSet<IpAddr> {
        self.entries.keys().map(SocketAddr::ip).collect()
    }

    /// Remember `o` as an operator-given name (`--addnode`, `--connect`).
    pub fn register(&mut self, o: Overlay) {
        self.overlays.insert(o.internal_ip(), (o, true));
    }

    /// The overlay behind the internal address `ip`, if known.
    pub fn overlay(&self, ip: &IpAddr) -> Option<Overlay> {
        let IpAddr::V6(v6) = ip else { return None };
        self.overlays.get(v6).map(|(o, _)| *o)
    }

    /// Learn the overlay address `o` (port and times in `a`, whose address is ignored) from a peer
    /// at `source`. Returns true if it was new and kept.
    pub fn add_overlay(&mut self, a: &TimedAddr, o: Overlay, source: &IpAddr, now: u64) -> bool {
        self.add_overlay_from(a, o, Source::Ip(source), now)
    }

    /// [`AddrMan::add_overlay`] from any [`Source`].
    pub fn add_overlay_from(
        &mut self,
        a: &TimedAddr,
        o: Overlay,
        source: Source<'_>,
        now: u64,
    ) -> bool {
        let ip = o.internal_ip();
        let a = TimedAddr {
            addr: SocketAddr::new(IpAddr::V6(ip), a.addr.port()),
            ..*a
        };
        self.overlays.entry(ip).or_insert((o, false));
        let kept = self.add_from(&a, source, now);
        if !self.contains(&a.addr) {
            self.forget_overlay(&a.addr);
        }
        kept
    }

    /// Forget the name behind `addr` once no entry has its address, whatever the port (names the
    /// operator gave stay).
    fn forget_overlay(&mut self, addr: &SocketAddr) {
        if let IpAddr::V6(v6) = addr.ip()
            && self.overlays.get(&v6).is_some_and(|(_, given)| !given)
            && !self.entries.keys().any(|a| a.ip() == addr.ip())
        {
            self.overlays.remove(&v6);
        }
    }

    fn hash(&self, parts: &[&[u8]]) -> u64 {
        let mut h = TaggedHasher::new(Tag::Addrman);
        h.update(&self.key);
        for p in parts {
            h.update(&u32::try_from(p.len()).unwrap_or(u32::MAX).to_le_bytes());
            h.update(p);
        }
        let d = h.finalize();
        let mut b = [0u8; 8];
        b.copy_from_slice(d.as_bytes().get(..8).unwrap_or(&[0; 8]));
        u64::from_le_bytes(b)
    }

    fn new_pos(&self, addr: &SocketAddr, source_group: &[u8]) -> Pos {
        let g = self.group(&addr.ip());
        let h1 = self.hash(&[b"new1", &g, source_group]) % NEW_BUCKETS_PER_SOURCE;
        let bucket = self.hash(&[b"new2", source_group, &h1.to_le_bytes()]) % NEW_BUCKETS as u64;
        let slot =
            self.hash(&[b"newslot", &bucket.to_le_bytes(), &addr_bytes(addr)]) % BUCKET_SIZE as u64;
        Pos {
            tried: false,
            bucket: usize::try_from(bucket).unwrap_or(0),
            slot: usize::try_from(slot).unwrap_or(0),
        }
    }

    fn tried_pos(&self, addr: &SocketAddr) -> Pos {
        let a = addr_bytes(addr);
        let h1 = self.hash(&[b"tried1", &a]) % TRIED_BUCKETS_PER_GROUP;
        let bucket = self.hash(&[b"tried2", &self.group(&addr.ip()), &h1.to_le_bytes()])
            % TRIED_BUCKETS as u64;
        let slot = self.hash(&[b"triedslot", &bucket.to_le_bytes(), &a]) % BUCKET_SIZE as u64;
        Pos {
            tried: true,
            bucket: usize::try_from(bucket).unwrap_or(0),
            slot: usize::try_from(slot).unwrap_or(0),
        }
    }

    fn cell(&mut self, pos: Pos) -> Option<&mut Option<SocketAddr>> {
        let i = pos.bucket * BUCKET_SIZE + pos.slot;
        if pos.tried {
            self.tried_table.get_mut(i)
        } else {
            self.new_table.get_mut(i)
        }
    }

    fn occupant(&self, pos: Pos) -> Option<SocketAddr> {
        let i = pos.bucket * BUCKET_SIZE + pos.slot;
        let table = if pos.tried {
            &self.tried_table
        } else {
            &self.new_table
        };
        table.get(i).copied().flatten()
    }

    /// Take `addr` out of its table. Its name is kept: it may be placed again, or another port of the same
    /// address be known ([`Self::forget_overlay`]).
    fn detach(&mut self, addr: &SocketAddr) -> Option<Entry> {
        let (entry, pos) = self.entries.remove(addr)?;
        if let Some(c) = self.cell(pos)
            && *c == Some(*addr)
        {
            *c = None;
        }
        Some(entry)
    }

    /// Put `entry` at `pos`, evicting a terrible occupant if needed. False if the slot holds a
    /// good address (the newcomer is dropped).
    fn place(&mut self, entry: Entry, pos: Pos, now: u64) -> bool {
        let occupant = self.occupant(pos);
        if let Some(other) = occupant {
            let keep = self
                .entries
                .get(&other)
                .is_some_and(|(e, _)| !e.is_terrible(now));
            if keep {
                return false;
            }
            self.detach(&other);
        }
        let addr = entry.addr;
        if let Some(c) = self.cell(pos) {
            *c = Some(addr);
        }
        self.entries.insert(addr, (entry, pos));
        // Once the newcomer is there: it may be another port of the same address.
        if let Some(other) = occupant {
            self.forget_overlay(&other);
        }
        true
    }

    /// Number of known addresses.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number in the tried table.
    pub fn tried_count(&self) -> usize {
        self.entries.values().filter(|(e, _)| e.tried).count()
    }

    /// The addresses known and tried on each network ([`Reach::of`], [P2P-26]): one row for each of
    /// IPv4, IPv6, Tor and I2P, in that order, so the rows add up to [`AddrMan::len`] and
    /// [`AddrMan::tried_count`]. Counts only: no address leaves the manager.
    pub fn counts_by_net(&self) -> [NetAddrs; 4] {
        let mut rows = [Reach::Ipv4, Reach::Ipv6, Reach::Onion, Reach::I2p].map(|net| NetAddrs {
            net,
            known: 0,
            tried: 0,
        });
        for (e, _) in self.entries.values() {
            let net = Reach::of(&e.addr);
            if let Some(row) = rows.iter_mut().find(|r| r.net == net) {
                row.known += 1;
                row.tried += usize::from(e.tried);
            }
        }
        rows
    }

    /// True if `addr` is known.
    pub fn contains(&self, addr: &SocketAddr) -> bool {
        self.entries.contains_key(addr)
    }

    /// Learn `a` from a peer at `source`. Returns true if it was new and kept.
    pub fn add(&mut self, a: &TimedAddr, source: &IpAddr, now: u64) -> bool {
        self.add_from(a, Source::Ip(source), now)
    }

    /// [`AddrMan::add`] from any [`Source`]: a [`Source::Group`] is the source group as given.
    pub fn add_from(&mut self, a: &TimedAddr, source: Source<'_>, now: u64) -> bool {
        if !source.accepts(&a.addr) {
            return false;
        }
        // Claimed times in the future are capped at now; very old claims are aged.
        let time = a.time.min(now);
        if let Some((e, _)) = self.entries.get_mut(&a.addr) {
            e.services |= a.services;
            e.time = e.time.max(time);
            return false;
        }
        let entry = Entry {
            addr: a.addr,
            services: a.services,
            time,
            source_group: match source {
                Source::Ip(ip) => self.group(ip),
                Source::Group(g) => g.to_vec(),
            },
            last_try: 0,
            last_success: 0,
            attempts: 0,
            last_counted: None,
            in_a_row: 0,
            not_before: None,
            tried: false,
        };
        let pos = self.new_pos(&entry.addr, &entry.source_group);
        self.place(entry, pos, now)
    }

    /// Learn a seed's address ([P2P-23]), as its own source; true if it was new and kept. One already
    /// known is worth trying again, at once and however often it failed before.
    pub fn add_seed(&mut self, a: &TimedAddr, now: u64) -> bool {
        if self.add(a, &a.addr.ip(), now) {
            return true;
        }
        if let Some((e, _)) = self.entries.get_mut(&a.addr) {
            e.attempts = 0;
            e.may_be_dialled();
        }
        false
    }

    /// A connection attempt to `addr` is being made. Whether it counts against the address is known
    /// only when it has failed ([`AddrMan::failed`]).
    pub fn attempt(&mut self, addr: &SocketAddr, now: u64) {
        if let Some((e, _)) = self.entries.get_mut(addr) {
            e.last_try = now;
        }
    }

    /// The attempt to connect to `addr` failed at `at`, while the node had last heard at `heard` from
    /// another peer it reaches the same way ([P2P-9]). It counts against the address, unless one
    /// counted already since then: what fails when nothing is heard any more may be the node's own
    /// network, and an outage then costs each address one count at most.
    pub fn failed(&mut self, addr: &SocketAddr, at: Instant, heard: Instant) {
        if let Some((e, _)) = self.entries.get_mut(addr)
            && e.last_counted.is_none_or(|t| heard > t)
        {
            e.attempts = e.attempts.saturating_add(1);
            e.last_counted = Some(at);
        }
    }

    /// The connection to `addr` failed at `at`: the next one waits, [`FIRST_WAIT`] and then twice as
    /// long after each failure in a row, at most `most` ([P2P-9]).
    pub fn wait(&mut self, addr: &SocketAddr, at: Instant, most: Duration) {
        if let Some((e, _)) = self.entries.get_mut(addr) {
            let wait = FIRST_WAIT.saturating_mul(1 << e.in_a_row.min(16)).min(most);
            e.in_a_row = e.in_a_row.saturating_add(1);
            e.not_before = at.checked_add(wait);
        }
    }

    /// The peer at `addr` misbehaved, and nothing proves that it is the one the address belongs to
    /// ([P2P-10]): the next connection waits until `until`.
    pub fn hold_off(&mut self, addr: &SocketAddr, until: Instant) {
        if let Some((e, _)) = self.entries.get_mut(addr) {
            e.in_a_row = u32::MAX;
            e.not_before = Some(until);
        }
    }

    /// Whether `addr` still waits at `now` before it is dialled again ([`AddrMan::wait`]).
    pub fn waits(&self, addr: &SocketAddr, now: Instant) -> bool {
        self.entries
            .get(addr)
            .and_then(|(e, _)| e.not_before)
            .is_some_and(|t| now < t)
    }

    /// The node is connected again after it had nobody: what failed meanwhile waits no longer.
    pub fn end_waits(&mut self) {
        for (e, _) in self.entries.values_mut() {
            e.may_be_dialled();
        }
    }

    /// A handshake with `addr` completed: move it to the tried table.
    pub fn good(&mut self, addr: &SocketAddr, now: u64) {
        let Some(mut entry) = self.detach(addr) else {
            return;
        };
        entry.last_success = now;
        entry.last_try = now;
        entry.time = now;
        entry.attempts = 0;
        entry.last_counted = None;
        entry.may_be_dialled();
        entry.tried = true;
        let pos = self.tried_pos(addr);
        // A tried slot's occupant goes back to the new table to make room; its name goes only if it
        // finds no slot there.
        let old = self.occupant(pos).and_then(|other| self.detach(&other));
        self.place(entry, pos, now);
        if let Some(mut old) = old {
            old.tried = false;
            let addr = old.addr;
            let back = self.new_pos(&addr, &old.source_group);
            if !self.place(old, back, now) {
                self.forget_overlay(&addr);
            }
        }
    }

    /// Choose an address to connect to: tried or new with equal chance, then weighted by
    /// [`Entry::chance`]. `skip` filters out connected, banned or own addresses.
    pub fn select(
        &self,
        rng: &mut Rng,
        now: u64,
        skip: impl Fn(&SocketAddr) -> bool,
    ) -> Option<SocketAddr> {
        let (tried, new) = (self.pool(true, now, &skip), self.pool(false, now, &skip));
        let pool = match (tried.is_empty(), new.is_empty()) {
            (true, true) => return None,
            (false, true) => tried,
            (true, false) => new,
            (false, false) => {
                if rng.chance_ppm(500_000) {
                    tried
                } else {
                    new
                }
            }
        };
        // Rejection sampling by chance; the factor grows ×1.2 a round, so this always ends.
        let mut factor: u64 = 1_000;
        for _ in 0..10_000 {
            let e = pool.get(rng.below(pool.len()))?;
            let p = e.chance_ppm(now).saturating_mul(factor) / 1_000;
            if rng.chance_ppm(p) {
                return Some(e.addr);
            }
            factor = factor.saturating_mul(12) / 10;
        }
        pool.first().map(|e| e.addr)
    }

    /// Choose an address from the *new* table only, for a feeler ([P2P-18]).
    pub fn select_new(
        &self,
        rng: &mut Rng,
        now: u64,
        skip: impl Fn(&SocketAddr) -> bool,
    ) -> Option<SocketAddr> {
        let new = self.pool(false, now, &skip);
        new.get(rng.below(new.len().max(1))).map(|e| e.addr)
    }

    /// The entries of one table that `skip` lets through and that are not terrible.
    fn pool(&self, tried: bool, now: u64, skip: &impl Fn(&SocketAddr) -> bool) -> Vec<&Entry> {
        self.entries
            .values()
            .map(|(e, _)| e)
            .filter(|e| e.tried == tried && !skip(&e.addr) && !e.is_terrible(now))
            .collect()
    }

    /// Up to `max` random addresses that are not terrible (for `getaddr`, [P2P-8]), each subset
    /// equally likely, in random order. Reservoir sampling: one pass over the table, holding no
    /// more than `max` addresses.
    pub fn sample(&self, rng: &mut Rng, now: u64, max: usize) -> Vec<TimedAddr> {
        let mut out: Vec<TimedAddr> = Vec::with_capacity(max.min(self.entries.len()));
        let mut seen: usize = 0;
        for (e, _) in self.entries.values() {
            if e.is_terrible(now) {
                continue;
            }
            let t = TimedAddr {
                time: e.time,
                services: e.services,
                addr: e.addr,
            };
            if out.len() < max {
                out.push(t);
            } else if let Some(slot) = out.get_mut(rng.below(seen.saturating_add(1))) {
                *slot = t;
            }
            seen = seen.saturating_add(1);
        }
        for i in (1..out.len()).rev() {
            out.swap(i, rng.below(i + 1));
        }
        out
    }

    /// The saved form (`peers.dat`).
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = FILE_MAGIC.to_vec();
        out.extend_from_slice(&self.key);
        // In table order, so the same tables always save to the same bytes (found by the
        // `addrman` fuzz target, review finding R-13).
        let mut placed: Vec<&(Entry, Pos)> = self.entries.values().collect();
        placed.sort_by_key(|(_, p)| (p.tried, p.bucket, p.slot));
        let entries: Vec<Entry> = placed.into_iter().map(|(e, _)| e.clone()).collect();
        ltr_primitives::encode::write_vec(&mut out, &entries);
        // The overlay names of saved entries ([P2P-22]): network id ‖ key.
        let held = self.held_ips();
        let mut names: Vec<(&Ipv6Addr, &Overlay)> = self
            .overlays
            .iter()
            .filter(|(ip, _)| held.contains(&IpAddr::V6(**ip)))
            .map(|(ip, (o, _))| (ip, o))
            .collect();
        names.sort_by_key(|(ip, _)| **ip);
        let names: Vec<&Overlay> = names.into_iter().map(|(_, o)| o).collect();
        ltr_primitives::encode::write_compact_size(&mut out, names.len() as u64);
        for o in names {
            out.push(o.net.id());
            out.extend_from_slice(&o.key);
        }
        out
    }

    /// Load the saved form with no AS map. Entries are placed again with the saved key, so they
    /// land where they were when the file was saved without a map.
    pub fn deserialize(bytes: &[u8], now: u64) -> Result<Self, DecodeError> {
        Self::deserialize_with(bytes, now, None)
    }

    /// Load the saved form with the AS map `asmap` already in force ([P2P-28]), so entries are
    /// placed once, under the groups they were saved under. Loading first and calling
    /// [`AddrMan::set_asmap`] afterwards would place them under /16 groups first, and every entry
    /// whose /16 slot was taken would be dropped on each restart.
    pub fn deserialize_with(
        bytes: &[u8],
        now: u64,
        asmap: Option<Arc<Asmap>>,
    ) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let magic = r.take(FILE_MAGIC.len())?;
        let v1 = magic == FILE_MAGIC_V1;
        let old_counts = v1 || magic == FILE_MAGIC_V2;
        if magic != FILE_MAGIC && !old_counts {
            return Err(DecodeError::Invalid("not a peers.dat file"));
        }
        let mut am = Self::new(r.array()?);
        am.asmap = asmap;
        let mut entries: Vec<Entry> = r.vec("addresses", 1 << 20, 30)?;
        if old_counts {
            for e in &mut entries {
                e.attempts = 0;
            }
        }
        if !v1 {
            let n = r.length("overlay names", 1 << 20)?;
            for _ in 0..n {
                let net =
                    Net::from_id(r.u8()?).ok_or(DecodeError::Invalid("unknown overlay network"))?;
                let o = Overlay {
                    net,
                    key: r.array()?,
                };
                am.overlays.insert(o.internal_ip(), (o, false));
            }
        }
        r.finish()?;
        am.place_all(entries, now);
        Ok(am)
    }
}

#[cfg(test)]
mod reach_tests {
    use super::is_local_or_reserved;
    use std::net::IpAddr;

    #[test]
    fn private_and_reserved_ranges_are_told_from_public_ones() {
        // covers: [P2P-8]
        // Review L31: private addresses from `addr` were kept and dialled on the public network.
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for local in [
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "0.1.2.3",
            "240.0.0.1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "2001:db8::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(is_local_or_reserved(&ip(local)), "{local}");
        }
        for public in [
            "8.8.8.8",
            "1.2.3.4",
            "2a01:4f8::1",
            "127.0.0.1",
            "::1",
            "100.128.0.1",
        ] {
            assert!(!is_local_or_reserved(&ip(public)), "{public}");
        }
    }
}

#[cfg(test)]
mod forward_tests {
    use super::is_forwardable;

    #[test]
    fn only_small_messages_with_current_times_are_forwarded() {
        // covers: [P2P-8]
        let now = 1_800_000_000;
        assert!(is_forwardable(10, now, now));
        assert!(is_forwardable(1, now - 600, now));
        assert!(is_forwardable(1, now + 600, now));
        assert!(!is_forwardable(11, now, now), "more than 10 addresses");
        assert!(!is_forwardable(1, now - 601, now), "too old");
        assert!(
            !is_forwardable(1, now + 601, now),
            "future times are not forwarded"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::time::Duration;

    const NOW: u64 = 2_000_000_000;

    fn ta(a: [u8; 4], port: u16) -> TimedAddr {
        TimedAddr {
            time: NOW - 100,
            services: 1,
            addr: SocketAddr::from((a, port)),
        }
    }

    fn ip(a: [u8; 4]) -> IpAddr {
        IpAddr::V4(Ipv4Addr::from(a))
    }

    #[test]
    fn groups_and_acceptability() {
        // covers: [P2P-8] [P2P-9]
        assert_eq!(group(&ip([1, 2, 3, 4])), group(&ip([1, 2, 200, 9])));
        assert_ne!(group(&ip([1, 2, 3, 4])), group(&ip([1, 3, 3, 4])));
        // Each loopback address is a group of its own.
        assert_eq!(group(&ip([127, 0, 0, 1])), group(&ip([127, 0, 0, 1])));
        assert_ne!(group(&ip([127, 0, 0, 1])), group(&ip([127, 0, 0, 2])));
        assert_ne!(
            group(&ip([127, 0, 0, 1])),
            group(&"::1".parse().unwrap_or(ip([0; 4])))
        );
        let lo = ip([127, 0, 0, 1]);
        let ext = ip([8, 8, 8, 8]);
        assert!(is_acceptable(&ta([127, 0, 0, 1], 5).addr, &lo));
        assert!(
            !is_acceptable(&ta([127, 0, 0, 1], 5).addr, &ext),
            "loopback only from loopback"
        );
        assert!(!is_acceptable(&ta([0, 0, 0, 0], 5).addr, &ext));
        assert!(!is_acceptable(&ta([224, 0, 0, 1], 5).addr, &ext));
        assert!(!is_acceptable(&ta([1, 2, 3, 4], 0).addr, &ext));
    }

    #[test]
    fn an_ipv4_mapped_address_is_grouped_as_its_ipv4_address() {
        // covers: [P2P-9] [P2P-29]
        // An IPv4 peer on a dual-stack listener (`--p2pbind ::`) arrives as ::ffff:a.b.c.d.
        let mapped = |a: [u8; 4]| IpAddr::V6(Ipv4Addr::from(a).to_ipv6_mapped());
        assert_eq!(group(&mapped([1, 2, 3, 4])), group(&ip([1, 2, 3, 4])));
        assert_ne!(group(&mapped([1, 2, 3, 4])), group(&mapped([5, 6, 7, 8])));
        assert_eq!(group(&mapped([127, 0, 0, 1])), group(&ip([127, 0, 0, 1])));
        let am = AddrMan::new([7; 32]);
        assert_eq!(am.group(&mapped([9, 9, 1, 1])), am.group(&ip([9, 9, 2, 2])));
        // Acceptance treats the mapped forms as their IPv4 addresses too ([P2P-8]).
        let lo_mapped = mapped([127, 0, 0, 1]);
        assert!(is_acceptable(&ta([127, 0, 0, 1], 5).addr, &lo_mapped));
        let mapped_lo_addr = SocketAddr::new(lo_mapped, 5);
        assert!(!is_acceptable(&mapped_lo_addr, &ip([8, 8, 8, 8])));
        assert!(!is_acceptable(
            &SocketAddr::new(mapped([0, 0, 0, 0]), 5),
            &ip([8, 8, 8, 8])
        ));
    }

    #[test]
    fn a_group_source_is_never_a_loopback_source() {
        // covers: [P2P-8] [P2P-27]
        let onion_peers: &[u8] = &[9, 4];
        let src = Source::Group(onion_peers);
        assert!(!src.accepts(&ta([127, 0, 0, 1], 9051).addr));
        assert!(!src.accepts(&ta([127, 9, 9, 9], 47_333).addr));
        assert!(src.accepts(&ta([8, 8, 8, 8], 47_333).addr));
        let mut am = AddrMan::new([7; 32]);
        assert!(!am.add_from(&ta([127, 0, 0, 1], 9051), src, NOW));
        assert!(am.add_from(&ta([8, 8, 8, 8], 47_333), src, NOW));
        // The source group is the one given, not a group of any IP.
        let (e, _) = am.entries.get(&ta([8, 8, 8, 8], 47_333).addr).unwrap();
        assert_eq!(e.source_group, onion_peers.to_vec());
    }

    #[test]
    fn one_source_group_reaches_few_buckets() {
        // covers: [P2P-9]
        let mut am = AddrMan::new([7; 32]);
        let src = ip([9, 9, 9, 9]);
        let mut added = 0;
        for i in 0..20_000u32 {
            let b = i.to_le_bytes();
            if am.add(&ta([b[0].max(1), b[1], b[2], 1], 8333), &src, NOW) {
                added += 1;
            }
        }
        let buckets: HashSet<usize> = am.entries.values().map(|(_, p)| p.bucket).collect();
        let per_source = usize::try_from(NEW_BUCKETS_PER_SOURCE).unwrap_or(0);
        assert!(buckets.len() <= per_source, "{} buckets", buckets.len());
        assert!(added <= per_source * BUCKET_SIZE);
        // Another source still has room.
        assert!(am.add(&ta([5, 6, 7, 8], 1), &ip([10, 0, 0, 1]), NOW));
    }

    #[test]
    fn the_same_tables_always_save_to_the_same_bytes() {
        // Found by the `addrman` fuzz target (review finding R-13): entries were saved in hash-map
        // order, so a reload saved different bytes.
        // covers: [P2P-9]
        let mut am = AddrMan::new([5; 32]);
        for i in 0..200u8 {
            am.add(&ta([20 + i % 50, i, 1, 2], 9000), &ip([8, i, 0, 1]), NOW);
        }
        for i in 0..20u8 {
            am.good(&ta([20 + i % 50, i, 1, 2], 9000).addr, NOW);
        }
        let saved = am.serialize();
        for _ in 0..5 {
            let back = AddrMan::deserialize(&saved, NOW).unwrap();
            back.check_invariants().unwrap();
            assert_eq!(back.serialize(), saved);
        }
        am.check_invariants().unwrap();
    }

    #[test]
    fn placement_depends_on_the_secret_key() {
        // covers: [P2P-9]
        let a = ta([1, 2, 3, 4], 5).addr;
        let g = group(&ip([9, 9, 9, 9]));
        let p1 = AddrMan::new([1; 32]).new_pos(&a, &g);
        let differs = (2..20u8).any(|k| AddrMan::new([k; 32]).new_pos(&a, &g) != p1);
        assert!(differs);
    }

    #[test]
    fn addresses_are_counted_by_network_known_and_tried() {
        // covers: [P2P-9] [P2P-26]
        // Counts only, one entry for each of the four networks in a fixed order, so a total is
        // the sum of the rows and a network with none shows 0.
        let mut am = AddrMan::new([4; 32]);
        let counts = |am: &AddrMan| {
            am.counts_by_net()
                .iter()
                .map(|c| (c.net.name(), c.known, c.tried))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            counts(&am),
            [
                ("ipv4", 0, 0),
                ("ipv6", 0, 0),
                ("onion", 0, 0),
                ("i2p", 0, 0)
            ]
        );
        let src = ip([8, 8, 8, 8]);
        for i in 1..=5u8 {
            assert!(am.add(&ta([20, i, 1, 2], 9000), &src, NOW));
        }
        let v6 = TimedAddr {
            time: NOW - 100,
            services: 1,
            addr: "[2a01:4f8::1]:47333".parse().unwrap(),
        };
        assert!(am.add(&v6, &src, NOW));
        let onion = Overlay {
            net: Net::Tor,
            key: [5; 32],
        };
        let i2p = Overlay {
            net: Net::I2p,
            key: [6; 32],
        };
        assert!(am.add_overlay(&ta([0, 0, 0, 0], 47333), onion, &src, NOW));
        assert!(am.add_overlay(&ta([0, 0, 0, 0], 47334), i2p, &src, NOW));
        let internal = SocketAddr::new(IpAddr::V6(i2p.internal_ip()), 47334);
        am.good(&ta([20, 1, 1, 2], 9000).addr, NOW);
        am.good(&ta([20, 2, 1, 2], 9000).addr, NOW);
        am.good(&internal, NOW);
        assert_eq!(
            counts(&am),
            [
                ("ipv4", 5, 2),
                ("ipv6", 1, 0),
                ("onion", 1, 0),
                ("i2p", 1, 1)
            ]
        );
        // The rows add up to the totals the service has always reported.
        let (known, tried) = am
            .counts_by_net()
            .iter()
            .fold((0, 0), |(k, t), c| (k + c.known, t + c.tried));
        assert_eq!((known, tried), (am.len(), am.tried_count()));
    }

    #[test]
    fn overlay_addresses_are_kept_under_their_internal_address_and_saved() {
        // covers: [P2P-22]
        let mut am = AddrMan::new([3; 32]);
        let src = ip([8, 8, 8, 8]);
        let onion = Overlay {
            net: Net::Tor,
            key: [5; 32],
        };
        let i2p = Overlay {
            net: Net::I2p,
            key: [6; 32],
        };
        assert!(am.add_overlay(&ta([0, 0, 0, 0], 47333), onion, &src, NOW));
        assert!(am.add_overlay(&ta([0, 0, 0, 0], 47334), i2p, &src, NOW));
        let internal = SocketAddr::new(IpAddr::V6(onion.internal_ip()), 47333);
        assert!(am.contains(&internal));
        assert_eq!(am.overlay(&internal.ip()), Some(onion));
        assert_ne!(group(&internal.ip()), group(&src));
        // A name no entry keeps is not remembered; an operator's name is.
        let lost = Overlay {
            net: Net::Tor,
            key: [9; 32],
        };
        let mut bad = ta([0, 0, 0, 0], 0);
        bad.time = NOW;
        assert!(
            !am.add_overlay(&bad, lost, &src, NOW),
            "port 0 is not acceptable"
        );
        assert_eq!(am.overlay(&IpAddr::V6(lost.internal_ip())), None);
        am.register(lost);
        assert_eq!(am.overlay(&IpAddr::V6(lost.internal_ip())), Some(lost));

        let saved = am.serialize();
        assert_eq!(saved.get(..8), Some(&b"LTRPEER3"[..]));
        let re = AddrMan::deserialize(&saved, NOW).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(re.len(), 2);
        assert_eq!(re.overlay(&internal.ip()), Some(onion));
        assert_eq!(re.overlay(&IpAddr::V6(i2p.internal_ip())), Some(i2p));
        assert_eq!(
            re.overlay(&IpAddr::V6(lost.internal_ip())),
            None,
            "no entry: not saved"
        );

        // A file in the earlier format still loads.
        let mut plain = AddrMan::new([3; 32]);
        assert!(plain.add(&ta([8, 8, 4, 4], 47333), &src, NOW));
        let mut v1 = plain.serialize();
        v1.truncate(v1.len() - 1); // no names: drop the empty count
        v1.splice(..8, b"LTRPEER1".iter().copied());
        assert_eq!(
            AddrMan::deserialize(&v1, NOW).map(|m| m.len()).ok(),
            Some(1)
        );
    }

    /// Three failures of `addr` that count: the last chance of an address never connected to.
    fn wear_out(am: &mut AddrMan, addr: &SocketAddr, now: u64) {
        am.attempt(addr, now);
        let start = Instant::now();
        for i in 1..=3 {
            let at = start + Duration::from_secs(i);
            am.failed(addr, at, at);
        }
    }

    fn onion(key: u8) -> Overlay {
        Overlay {
            net: Net::Tor,
            key: [key; 32],
        }
    }

    fn internal(o: Overlay, port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V6(o.internal_ip()), port)
    }

    #[test]
    fn an_overlay_address_keeps_its_name_when_it_moves_to_tried_and_after_a_reload() {
        // covers: [P2P-9] [P2P-22]
        let src = ip([8, 8, 8, 8]);
        let mut am = AddrMan::new([3; 32]);
        let o = onion(5);
        let i2p = Overlay {
            net: Net::I2p,
            key: [6; 32],
        };
        for (o, port) in [(o, 47333), (i2p, 47334)] {
            assert!(am.add_overlay(&ta([0, 0, 0, 0], port), o, &src, NOW));
            let a = internal(o, port);
            // Twice: a peer already in the tried table connects again.
            for _ in 0..2 {
                am.good(&a, NOW);
                assert_eq!(am.overlay(&a.ip()), Some(o));
            }
        }
        assert_eq!(am.tried_count(), 2);
        let re = AddrMan::deserialize(&am.serialize(), NOW).unwrap();
        assert_eq!(re.tried_count(), 2);
        assert_eq!(re.overlay(&internal(o, 47333).ip()), Some(o));
        assert_eq!(re.overlay(&internal(i2p, 47334).ip()), Some(i2p));
    }

    #[test]
    fn a_name_is_kept_while_any_port_of_its_address_is_known() {
        // covers: [P2P-9] [P2P-22]
        let src = ip([8, 8, 8, 8]);
        let mut am = AddrMan::new([3; 32]);
        let o = onion(5);
        for port in [47333, 47334] {
            assert!(am.add_overlay(&ta([0, 0, 0, 0], port), o, &src, NOW));
        }
        let remove = |am: &mut AddrMan, port| {
            let addr = internal(o, port);
            am.detach(&addr).unwrap();
            am.forget_overlay(&addr);
        };
        remove(&mut am, 47333);
        assert_eq!(am.overlay(&internal(o, 47334).ip()), Some(o));
        remove(&mut am, 47334);
        assert_eq!(am.overlay(&internal(o, 47334).ip()), None, "none left");
    }

    #[test]
    fn a_tried_address_making_room_keeps_its_name() {
        // covers: [P2P-9] [P2P-22]
        let src = ip([8, 8, 8, 8]);
        let mut am = AddrMan::new([3; 32]);
        // Two addresses with the same place in the tried table: of other names, and of one name.
        let first = internal(onion(1), 1);
        let place = am.tried_pos(&first);
        let same_name = (2..u16::MAX)
            .find(|p| am.tried_pos(&internal(onion(1), *p)) == place)
            .unwrap();
        let (other, port) = (2..=u8::MAX)
            .flat_map(|k| (1..2_000).map(move |p| (onion(k), p)))
            .find(|(o, p)| am.tried_pos(&internal(*o, *p)) == place)
            .unwrap();
        for (o, p) in [(onion(1), 1), (other, port), (onion(1), same_name)] {
            assert!(am.add_overlay(&ta([0, 0, 0, 0], p), o, &src, NOW));
            am.good(&internal(o, p), NOW);
            assert_eq!(am.tried_count(), 1);
            am.check_invariants().unwrap();
        }
        // The two that made room are in the new table again, and every name is known.
        assert_eq!(am.len(), 3);
        for o in [onion(1), other] {
            assert_eq!(am.overlay(&IpAddr::V6(o.internal_ip())), Some(o));
        }
    }

    #[test]
    fn a_table_full_of_names_is_saved_at_once_and_reads_back_the_same() {
        // covers: [P2P-9] [P2P-22]
        const NAMES: usize = 15_000;
        let mut am = AddrMan::new([3; 32]);
        // A name of the operator's that no address has: it is not saved.
        am.register(onion(1));
        for i in 0u32.. {
            if am.overlays.len() > NAMES {
                break;
            }
            let mut o = onion(2);
            if i % 2 == 0 {
                o.net = Net::I2p;
            }
            o.key[..4].copy_from_slice(&i.to_le_bytes());
            // From many places (one source reaches few buckets), and only where there is room:
            // the table has 16,384 places.
            let src = ip([8, i.to_le_bytes()[0], 8, 8]);
            // Every twentieth name with a second port.
            for port in 0..=u16::from(i % 20 == 0) {
                let addr = SocketAddr::new(IpAddr::V6(o.internal_ip()), 47_333 + port);
                let place = am.new_pos(&addr, &group(&src));
                if am.cell(place).is_some_and(|c| c.is_none()) {
                    am.add_overlay(&ta([0, 0, 0, 0], addr.port()), o, &src, NOW);
                }
            }
        }
        let start = Instant::now();
        let saved = am.serialize();
        let took = start.elapsed();
        println!("{NAMES} names, {} addresses: {took:?}", am.len());
        // Looking through every address for every name took more than three seconds here (a debug build).
        assert!(took < Duration::from_secs(1), "{took:?}");
        let re = AddrMan::deserialize(&saved, NOW).unwrap();
        assert_eq!((re.len(), re.overlays.len()), (am.len(), NAMES));
        for a in am.entries.keys() {
            assert_eq!(re.overlay(&a.ip()), am.overlay(&a.ip()));
        }
        assert_eq!(re.serialize(), saved);
    }

    #[test]
    fn names_stay_with_their_addresses_when_the_table_is_placed_again() {
        // covers: [P2P-22] [P2P-28]
        // Placing again lets worn-out entries go for others; one port of a name must not take the name
        // from another port that is placed after it.
        let src = ip([8, 8, 8, 8]);
        let mut am = AddrMan::new([3; 32]);
        for k in 1..=60u8 {
            for port in 1..=20u16 {
                am.add_overlay(&ta([0, 0, 0, 0], port), onion(k), &src, NOW);
                if port % 2 == 0 {
                    wear_out(&mut am, &internal(onion(k), port), NOW - 1_000);
                }
            }
        }
        am.set_asmap(Some(ten_slash_eight_is_one_as()), NOW);
        am.check_invariants().unwrap();
        for a in am.entries.keys() {
            assert!(am.overlay(&a.ip()).is_some(), "{a} has lost its name");
        }
        assert_eq!(
            am.overlays.len(),
            am.held_ips().len(),
            "and no other name is kept"
        );
    }

    #[test]
    fn good_moves_to_tried_and_survives_a_reload() {
        // covers: [P2P-9]
        let mut am = AddrMan::new([3; 32]);
        let src = ip([127, 0, 0, 1]);
        let a = ta([127, 0, 0, 1], 47533);
        let b = ta([127, 0, 0, 1], 47534);
        assert!(am.add(&a, &src, NOW));
        assert!(am.add(&b, &src, NOW));
        assert!(!am.add(&a, &src, NOW), "already known");
        am.attempt(&a.addr, NOW);
        am.good(&a.addr, NOW);
        assert_eq!(am.tried_count(), 1);

        let re = AddrMan::deserialize(&am.serialize(), NOW).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(re.len(), 2);
        assert_eq!(re.tried_count(), 1);
        assert_eq!(
            re.entries.get(&a.addr).map(|(_, p)| *p),
            am.entries.get(&a.addr).map(|(_, p)| *p)
        );
        assert!(AddrMan::deserialize(b"garbage", NOW).is_err());

        let mut rng = Rng::new();
        let picks: HashSet<SocketAddr> = (0..200)
            .filter_map(|_| re.select(&mut rng, NOW + 3600, |_| false))
            .collect();
        assert_eq!(picks.len(), 2, "both tables are drawn from");
        assert_eq!(
            re.select(&mut rng, NOW, |_| true),
            None,
            "everything skipped"
        );
        assert_eq!(re.sample(&mut rng, NOW, 1).len(), 1);
    }

    fn ten_slash_eight_is_one_as() -> Arc<Asmap> {
        Arc::new(Asmap::parse(&crate::asmap::write(&[("10.0.0.0/8", 64_496)])).unwrap())
    }

    #[test]
    fn with_an_asmap_one_as_is_one_group_however_many_slash16s_it_holds() {
        // covers: [P2P-28] [P2P-9]
        let mut plain = AddrMan::new([8; 32]);
        let mut mapped = AddrMan::new([8; 32]);
        mapped.set_asmap(Some(ten_slash_eight_is_one_as()), NOW);
        let (a, b) = (ip([10, 1, 0, 1]), ip([10, 200, 0, 1]));
        assert_ne!(plain.group(&a), plain.group(&b));
        assert_eq!(mapped.group(&a), mapped.group(&b));
        assert_eq!(mapped.group(&a), as_group(64_496));
        assert_eq!(mapped.mapped_as(&a), Some(64_496));
        // Outside the map: /16 groups as before; overlays keep theirs.
        assert_eq!(mapped.group(&ip([11, 1, 0, 1])), group(&ip([11, 1, 0, 1])));
        let tor = IpAddr::V6(
            Overlay {
                net: Net::Tor,
                key: [1; 32],
            }
            .internal_ip(),
        );
        assert_eq!(mapped.group(&tor), group(&tor));
        assert_eq!(mapped.mapped_as(&tor), None);

        // Tried addresses of one AS reach at most TRIED_BUCKETS_PER_GROUP buckets.
        let src = ip([8, 8, 8, 8]);
        for am in [&mut plain, &mut mapped] {
            for i in 0..=255u8 {
                let t = ta([10, i, 1, 1], 47_333);
                am.add(&t, &src, NOW);
                am.good(&t.addr, NOW);
            }
            am.check_invariants().unwrap();
        }
        let tried_buckets = |am: &AddrMan| {
            am.entries
                .values()
                .filter(|(_, p)| p.tried)
                .map(|(_, p)| p.bucket)
                .collect::<HashSet<_>>()
                .len()
        };
        let per_group = usize::try_from(TRIED_BUCKETS_PER_GROUP).unwrap();
        assert!(
            tried_buckets(&mapped) <= per_group,
            "{}",
            tried_buckets(&mapped)
        );
        assert!(
            tried_buckets(&plain) > per_group,
            "{}",
            tried_buckets(&plain)
        );
    }

    #[test]
    fn a_reload_with_the_same_asmap_keeps_every_address_in_its_slot() {
        // Found in review: peers.dat was placed under /16 groups before the map was loaded, so
        // each restart of a node with --asmap dropped colliding entries, tried ones included.
        // covers: [P2P-28] [P2P-9]
        let map = ten_slash_eight_is_one_as();
        let mut am = AddrMan::new([4; 32]);
        am.set_asmap(Some(Arc::clone(&map)), NOW);
        for i in 0..=255u8 {
            for j in 0..12u8 {
                let t = ta([10, i, j, 1], 47_333);
                // Sources outside the map, in many /16 groups, so the new table fills widely.
                am.add(&t, &ip([20 + j, i, 0, 9]), NOW);
                if j < 4 {
                    am.good(&t.addr, NOW);
                }
            }
        }
        am.check_invariants().unwrap();
        let (len, tried) = (am.len(), am.tried_count());
        assert!(tried > 100 && len > tried, "{len} {tried}");
        let saved = am.serialize();

        let re = AddrMan::deserialize_with(&saved, NOW, Some(Arc::clone(&map))).unwrap();
        re.check_invariants().unwrap();
        assert_eq!((re.len(), re.tried_count()), (len, tried));
        assert_eq!(re.serialize(), saved, "every entry back in its slot");
        assert_eq!(re.mapped_as(&ip([10, 1, 2, 3])), Some(64_496));

        // The old order (load under /16 groups, then the map) loses entries on these tables,
        // so the check above has teeth.
        let mut late = AddrMan::deserialize(&saved, NOW).unwrap();
        late.set_asmap(Some(map), NOW);
        late.check_invariants().unwrap();
        assert!(
            late.len() < len || late.tried_count() < tried,
            "{} {}",
            late.len(),
            late.tried_count()
        );
    }

    #[test]
    fn placement_with_an_asmap_is_deterministic_per_node_key() {
        // covers: [P2P-28] [P2P-9]
        let map = ten_slash_eight_is_one_as();
        let fill = |key: [u8; 32]| {
            let mut am = AddrMan::new(key);
            for i in 0..100u8 {
                am.add(&ta([10, i, 2, 3], 47_333), &ip([8, i, 0, 1]), NOW);
            }
            // Loaded after the addresses: they are placed again under the map's groups.
            am.set_asmap(Some(Arc::clone(&map)), NOW);
            am.check_invariants().unwrap();
            am
        };
        let slots = |am: &AddrMan| {
            let mut s: Vec<(SocketAddr, Pos)> =
                am.entries.iter().map(|(a, (_, p))| (*a, *p)).collect();
            s.sort_by_key(|(a, _)| *a);
            s
        };
        let one = fill([1; 32]);
        assert_eq!(
            one.serialize(),
            fill([1; 32]).serialize(),
            "same key, same tables"
        );
        assert_eq!(slots(&one), slots(&fill([1; 32])));
        assert_ne!(
            slots(&one),
            slots(&fill([2; 32])),
            "another key, other slots"
        );
        // Groups do not depend on the key.
        assert_eq!(
            AddrMan::new([1; 32]).keyed_group(&as_group(1)),
            AddrMan::new([1; 32]).keyed_group(&as_group(1))
        );
        assert_ne!(
            AddrMan::new([1; 32]).keyed_group(&as_group(1)),
            AddrMan::new([2; 32]).keyed_group(&as_group(1))
        );
    }

    #[test]
    fn terrible_addresses_are_evicted_and_never_selected() {
        // covers: [P2P-9]
        let mut am = AddrMan::new([4; 32]);
        let src = ip([9, 9, 9, 9]);
        let a = ta([1, 2, 3, 4], 5);
        am.add(&a, &src, NOW);
        wear_out(&mut am, &a.addr, NOW);
        let mut rng = Rng::new();
        assert_eq!(am.select(&mut rng, NOW + 3600, |_| false), None);
        assert_eq!(am.sample(&mut rng, NOW + 3600, 10), Vec::<TimedAddr>::new());

        // The count goes with the file, so a restart gives such an address no new chance.
        let mut am = AddrMan::deserialize(&am.serialize(), NOW).unwrap();
        assert_eq!(am.select(&mut rng, NOW + 3600, |_| false), None);
        // Told of again by a peer, it stays so; as a seed ([P2P-23]) it is worth another try.
        assert!(!am.add(&a, &src, NOW + 3600));
        assert_eq!(am.select(&mut rng, NOW + 3600, |_| false), None);
        assert!(!am.add_seed(&a, NOW + 3600), "known already");
        assert_eq!(am.select(&mut rng, NOW + 3600, |_| false), Some(a.addr));
        am.check_invariants().unwrap();
    }

    #[test]
    fn a_failure_counts_once_each_time_another_peer_was_heard_from() {
        // covers: [P2P-9]
        let mut am = AddrMan::new([4; 32]);
        let a = ta([1, 2, 3, 4], 5);
        am.add(&a, &ip([9, 9, 9, 9]), NOW);
        let count = |am: &AddrMan| am.entries.get(&a.addr).unwrap().0.attempts;
        // Dials alone say nothing, however many.
        for i in 0..100 {
            am.attempt(&a.addr, NOW + i);
        }
        assert_eq!(count(&am), 0);
        // The network goes away after a peer was last heard from: one failure counts, not each.
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        for s in 1..100 {
            am.failed(&a.addr, at(s), at(0));
        }
        assert_eq!(count(&am), 1);
        // Peers are heard from again and the address still fails: it is the address.
        am.failed(&a.addr, at(200), at(199));
        am.failed(&a.addr, at(300), at(299));
        assert_eq!(count(&am), 3);
        assert_eq!(
            am.select(&mut Rng::new(), NOW + 3600, |_| false),
            None,
            "given up"
        );
        // A success clears it.
        am.good(&a.addr, NOW);
        assert_eq!(count(&am), 0);
        am.failed(&a.addr, at(301), at(299));
        assert_eq!(count(&am), 1);
    }

    #[test]
    fn an_address_that_keeps_failing_waits_ever_longer() {
        // covers: [P2P-9]
        let mut am = AddrMan::new([4; 32]);
        let (a, b) = (ta([1, 2, 3, 4], 5), ta([5, 6, 7, 8], 5));
        am.add(&a, &ip([9, 9, 9, 9]), NOW);
        am.add(&b, &ip([9, 9, 9, 9]), NOW);
        let most = Duration::from_secs(60);
        let mut at = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..40 {
            assert!(!am.waits(&a.addr, at));
            am.wait(&a.addr, at, most);
            // In half seconds, to the first at which it may be dialled.
            let wait = (0..=121u32)
                .find(|n| !am.waits(&a.addr, at + Duration::from_millis(500) * *n))
                .unwrap();
            waits.push(wait);
            at += Duration::from_millis(500) * wait;
        }
        assert_eq!(waits[..9], [1, 2, 4, 8, 16, 32, 64, 120, 120]);
        assert!(waits[9..].iter().all(|w| *w == 120));
        assert!(!am.waits(&b.addr, at), "another address does not wait");

        // Each of these ends the wait, and the next one is short again.
        let ends: [fn(&mut AddrMan, &TimedAddr); 3] = [
            |am, a| am.good(&a.addr, NOW),
            |am, a| assert!(!am.add_seed(a, NOW)),
            |am, _| am.end_waits(),
        ];
        for end in ends {
            am.wait(&a.addr, at, most);
            assert!(am.waits(&a.addr, at + Duration::from_secs(59)));
            end(&mut am, &a);
            assert!(!am.waits(&a.addr, at));
            am.wait(&a.addr, at, most);
            assert!(!am.waits(&a.addr, at + FIRST_WAIT));
            for _ in 0..10 {
                am.wait(&a.addr, at, most);
            }
        }
    }

    #[test]
    fn a_file_whose_attempts_were_counted_without_a_network_is_read_with_none() {
        // covers: [P2P-9]
        let mut am = AddrMan::new([4; 32]);
        let a = ta([1, 2, 3, 4], 5);
        am.add(&a, &ip([9, 9, 9, 9]), NOW);
        am.entries.get_mut(&a.addr).unwrap().0.attempts = 30;
        let mut rng = Rng::new();
        let mut bytes = am.serialize();
        let new = AddrMan::deserialize(&bytes, NOW).unwrap();
        assert_eq!(new.select(&mut rng, NOW + 3600, |_| false), None);
        bytes.splice(..8, b"LTRPEER2".iter().copied());
        let old = AddrMan::deserialize(&bytes, NOW).unwrap();
        assert_eq!(old.select(&mut rng, NOW + 3600, |_| false), Some(a.addr));
        assert_eq!(old.serialize().get(..8), Some(&FILE_MAGIC[..]));
    }
}
