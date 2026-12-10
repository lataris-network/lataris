//! Overlay addresses ([P2P-22]): Tor v3 onion services and I2P destinations. Each is also known
//! inside the node by a private IPv6 address, so peer bookkeeping keeps using `SocketAddr`.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use sha2::{Digest, Sha256};
use sha3::Sha3_256;

/// The private IPv6 prefix of internal addresses (`fd87:d87e:eb43`).
const PREFIX: [u8; 6] = [0xFD, 0x87, 0xD8, 0x7E, 0xEB, 0x43];

/// An overlay network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Net {
    /// Tor v3 onion services.
    Tor,
    /// I2P.
    I2p,
}

impl Net {
    /// The network id in `addrnet` ([P2P-22] 1).
    pub const fn id(self) -> u8 {
        match self {
            Self::Tor => 4,
            Self::I2p => 5,
        }
    }

    /// The network with id `id`, if it is an overlay.
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            4 => Some(Self::Tor),
            5 => Some(Self::I2p),
            _ => None,
        }
    }
}

/// An onion service or I2P destination (without a port).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Overlay {
    /// Its network.
    pub net: Net,
    /// The service key (Tor) or destination hash (I2P).
    pub key: [u8; 32],
}

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// The base32 digit of the low five bits of `v`.
fn digit(v: u32) -> char {
    let i = usize::try_from(v & 31).unwrap_or(0);
    ALPHABET.get(i).map_or('a', |&c| char::from(c))
}

/// RFC 4648 base32, lower case, no padding.
fn base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(digit(acc >> bits));
        }
    }
    if bits > 0 {
        out.push(digit(acc << (5 - bits)));
    }
    out
}

/// The inverse of [`base32`]; `None` for another character, or leftover bits that are not zero.
fn unbase32(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 5 / 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = ALPHABET.iter().position(|&a| a == c.to_ascii_lowercase())?;
        acc = (acc << 5) | u32::try_from(v).ok()?;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xFF).ok()?);
        }
    }
    (acc & ((1 << bits) - 1) == 0).then_some(out)
}

/// The onion address checksum: `SHA3-256(".onion checksum" ‖ key ‖ 0x03)[..2]`.
fn onion_checksum(key: &[u8; 32]) -> [u8; 2] {
    let mut h = Sha3_256::new();
    h.update(b".onion checksum");
    h.update(key);
    h.update([3]);
    let d = h.finalize();
    let mut out = [0u8; 2];
    for (o, b) in out.iter_mut().zip(d.iter()) {
        *o = *b;
    }
    out
}

impl Overlay {
    /// Its name: `….onion` or `….b32.i2p` ([P2P-22] 3).
    pub fn name(&self) -> String {
        match self.net {
            Net::Tor => {
                let mut b = self.key.to_vec();
                b.extend_from_slice(&onion_checksum(&self.key));
                b.push(3);
                format!("{}.onion", base32(&b))
            }
            Net::I2p => format!("{}.b32.i2p", base32(&self.key)),
        }
    }

    /// Parse a name; `None` unless it is a valid Tor v3 or I2P address.
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        if let Some(host) = name.strip_suffix(".onion") {
            let b = unbase32(host)?;
            let (key, rest) = b.split_first_chunk::<32>()?;
            let [c0, c1, version] = rest else { return None };
            if *version != 3 || [*c0, *c1] != onion_checksum(key) {
                return None;
            }
            return Some(Self {
                net: Net::Tor,
                key: *key,
            });
        }
        let host = name.strip_suffix(".b32.i2p")?;
        let key: [u8; 32] = unbase32(host)?.try_into().ok()?;
        Some(Self { net: Net::I2p, key })
    }

    /// Its internal address: the prefix, the network id, then `SHA256(id ‖ key)[..9]` ([P2P-22] 5).
    pub fn internal_ip(&self) -> Ipv6Addr {
        let mut h = Sha256::new();
        h.update([self.net.id()]);
        h.update(self.key);
        let d = h.finalize();
        let b: Vec<u8> = PREFIX
            .iter()
            .copied()
            .chain([self.net.id()])
            .chain(d.iter().copied().take(9))
            .collect();
        Ipv6Addr::from(<[u8; 16]>::try_from(b).unwrap_or([0; 16]))
    }
}

impl fmt::Debug for Overlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl fmt::Display for Overlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

/// Parse `name` or `name:port` for an onion or I2P peer: the overlay and its internal address
/// (`default_port` when none is given). `None` if `s` names no valid overlay address.
pub fn parse_peer(s: &str, default_port: u16) -> Option<(Overlay, std::net::SocketAddr)> {
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (s, default_port),
    };
    let o = Overlay::parse(host)?;
    Some((
        o,
        std::net::SocketAddr::new(IpAddr::V6(o.internal_ip()), port),
    ))
}

/// The overlay network of an internal address, if `ip` is one.
pub fn internal_net(ip: &IpAddr) -> Option<Net> {
    let IpAddr::V6(v6) = ip else { return None };
    let o = v6.octets();
    let (prefix, rest) = o.split_at(6);
    if prefix != PREFIX {
        return None;
    }
    Net::from_id(*rest.first()?)
}

/// Whether a peer at `peer` (on the onion listener when `onion_inbound`, [P2P-27]) is told this
/// node's own `net` address ([P2P-22] 4): a peer on the onion listener hears only the onion name;
/// any other peer only names on the network it was reached over, or every name if its address is
/// loopback (a local process or overlay daemon). A clearnet peer is never told an overlay name, so
/// connecting to a node's IP does not reveal its onion service or I2P destination.
pub fn may_hear_own(net: Net, peer: &IpAddr, onion_inbound: bool) -> bool {
    if onion_inbound {
        return net == Net::Tor;
    }
    let peer = peer.to_canonical();
    peer.is_loopback() || internal_net(&peer) == Some(net)
}

/// The address group of an internal address ([P2P-9], [P2P-22] 5): the network and the high four
/// bits of the hash byte, sixteen groups per network.
pub fn internal_group(ip: &IpAddr) -> Option<Vec<u8>> {
    let net = internal_net(ip)?;
    let IpAddr::V6(v6) = ip else { return None };
    Some(vec![8, net.id(), v6.octets().get(7)? >> 4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_onion_address_parses_and_prints_back() {
        // covers: [P2P-22]
        // DuckDuckGo's onion service: a checksum and version computed by Tor itself.
        let name = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
        let o = Overlay::parse(name).unwrap();
        assert_eq!(o.net, Net::Tor);
        assert_eq!(o.name(), name);
        assert_eq!(Overlay::parse(&name.to_ascii_uppercase()), Some(o));
        // One character changed breaks the checksum.
        assert!(Overlay::parse(&name.replacen('d', "e", 1)).is_none());
        assert!(Overlay::parse("duckduckgo.onion").is_none());
    }

    #[test]
    fn i2p_names_and_internal_addresses() {
        // covers: [P2P-22]
        let i = Overlay {
            net: Net::I2p,
            key: [7; 32],
        };
        let name = i.name();
        assert_eq!(name.len(), 52 + ".b32.i2p".len());
        assert_eq!(Overlay::parse(&name), Some(i));
        let t = Overlay {
            net: Net::Tor,
            key: [7; 32],
        };
        let (ip_i, ip_t) = (IpAddr::V6(i.internal_ip()), IpAddr::V6(t.internal_ip()));
        assert_ne!(ip_i, ip_t);
        assert_eq!(internal_net(&ip_i), Some(Net::I2p));
        assert_eq!(internal_net(&ip_t), Some(Net::Tor));
        assert_eq!(internal_net(&"2001:db8::1".parse().unwrap()), None);
        assert_eq!(internal_group(&ip_t).unwrap()[..2], [8, 4]);
        assert_eq!(unbase32(&base32(b"hello")), Some(b"hello".to_vec()));
        let (o, a) = parse_peer(&format!("{name}:9"), 1).unwrap();
        assert_eq!((o, a.port()), (i, 9));
        assert_eq!(parse_peer(&name, 47333).map(|p| p.1.port()), Some(47333));
        assert!(parse_peer("1.2.3.4:5", 1).is_none());
    }

    #[test]
    fn own_overlay_names_go_only_to_peers_on_that_overlay_or_local() {
        // Found in review: every addrnet peer, clearnet ones included, was told the node's onion
        // name after the handshake, linking its public IP to its onion service.
        // covers: [P2P-22] [P2P-27]
        let clear: IpAddr = "203.0.113.7".parse().unwrap();
        let clear6: IpAddr = "2001:db8::7".parse().unwrap();
        let mapped: IpAddr = "::ffff:203.0.113.7".parse().unwrap();
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let local_mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let tor_peer = IpAddr::V6(
            Overlay {
                net: Net::Tor,
                key: [2; 32],
            }
            .internal_ip(),
        );
        let i2p_peer = IpAddr::V6(
            Overlay {
                net: Net::I2p,
                key: [3; 32],
            }
            .internal_ip(),
        );
        for net in [Net::Tor, Net::I2p] {
            for ip in [clear, clear6, mapped] {
                assert!(!may_hear_own(net, &ip, false), "{net:?} to {ip}");
            }
            assert!(may_hear_own(net, &local, false));
            assert!(may_hear_own(net, &local_mapped, false));
        }
        assert!(may_hear_own(Net::Tor, &tor_peer, false));
        assert!(!may_hear_own(Net::I2p, &tor_peer, false));
        assert!(may_hear_own(Net::I2p, &i2p_peer, false));
        assert!(!may_hear_own(Net::Tor, &i2p_peer, false));
        // The onion listener: the onion name only, though Tor connects from loopback.
        assert!(may_hear_own(Net::Tor, &local, true));
        assert!(!may_hear_own(Net::I2p, &local, true));
    }
}
