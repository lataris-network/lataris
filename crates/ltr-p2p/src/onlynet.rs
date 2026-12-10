//! Which networks a node dials (`--onlynet`, [P2P-26]).
//!
//! An empty list means every network. Otherwise automatic outbound connections, feelers, anchors,
//! seed addresses and operator-added peers are dialled only on the listed networks; inbound
//! connections are not affected.

use std::fmt;
use std::net::SocketAddr;

use crate::overlay::{Net, internal_net};

/// A network an address belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reach {
    /// IPv4 (and IPv4-mapped IPv6).
    Ipv4,
    /// IPv6, other than the internal addresses of overlay networks.
    Ipv6,
    /// Tor v3 onion services ([P2P-22]).
    Onion,
    /// I2P ([P2P-22]).
    I2p,
}

impl Reach {
    /// The network of `addr`: an internal overlay address counts as its overlay ([P2P-22] 5).
    pub fn of(addr: &SocketAddr) -> Self {
        match internal_net(&addr.ip()) {
            Some(Net::Tor) => Self::Onion,
            Some(Net::I2p) => Self::I2p,
            None if addr.ip().to_canonical().is_ipv4() => Self::Ipv4,
            None => Self::Ipv6,
        }
    }

    /// Its name, as `--onlynet` and `getpeerinfo` write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ipv4 => "ipv4",
            Self::Ipv6 => "ipv6",
            Self::Onion => "onion",
            Self::I2p => "i2p",
        }
    }

    /// Parse `ipv4`, `ipv6`, `onion` or `i2p` (any case).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "ipv4" => Some(Self::Ipv4),
            "ipv6" => Some(Self::Ipv6),
            "onion" => Some(Self::Onion),
            "i2p" => Some(Self::I2p),
            _ => None,
        }
    }

    /// IPv4 or IPv6: reached without an overlay, and the networks DNS answers belong to.
    pub const fn is_clearnet(self) -> bool {
        matches!(self, Self::Ipv4 | Self::Ipv6)
    }
}

impl fmt::Display for Reach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Whether `addr` may be dialled under `only` (empty: every network).
pub fn allows(only: &[Reach], addr: &SocketAddr) -> bool {
    only.is_empty() || only.contains(&Reach::of(addr))
}

/// Whether the node may ask DNS for peer addresses ([P2P-23], [P2P-26]): not through a proxy
/// (the query would leave the machine outside it), and not when `--onlynet` allows neither IPv4
/// nor IPv6 (a clearnet query would be the only clearnet traffic such a node makes).
pub fn dns_allowed(proxy: bool, only: &[Reach]) -> bool {
    !proxy && (only.is_empty() || only.iter().any(|r| r.is_clearnet()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::Overlay;
    use std::net::IpAddr;

    #[test]
    fn addresses_belong_to_one_network_and_the_list_filters_them() {
        // covers: [P2P-26]
        let v4: SocketAddr = "1.2.3.4:5".parse().unwrap();
        let mapped: SocketAddr = "[::ffff:1.2.3.4]:5".parse().unwrap();
        let v6: SocketAddr = "[2001:db8::1]:5".parse().unwrap();
        let tor = Overlay {
            net: Net::Tor,
            key: [1; 32],
        };
        let i2p = Overlay {
            net: Net::I2p,
            key: [1; 32],
        };
        let onion = SocketAddr::new(IpAddr::V6(tor.internal_ip()), 5);
        let garlic = SocketAddr::new(IpAddr::V6(i2p.internal_ip()), 5);
        assert_eq!(Reach::of(&v4), Reach::Ipv4);
        assert_eq!(Reach::of(&mapped), Reach::Ipv4);
        assert_eq!(Reach::of(&v6), Reach::Ipv6);
        assert_eq!(Reach::of(&onion), Reach::Onion);
        assert_eq!(Reach::of(&garlic), Reach::I2p);

        let all = [v4, v6, onion, garlic];
        assert!(all.iter().all(|a| allows(&[], a)), "empty: everything");
        let only_onion = [Reach::Onion];
        let dialled: Vec<_> = all.iter().filter(|a| allows(&only_onion, a)).collect();
        assert_eq!(dialled, vec![&onion]);
        let clear = [Reach::Ipv4, Reach::Ipv6];
        assert!(allows(&clear, &v4) && allows(&clear, &v6));
        assert!(!allows(&clear, &onion) && !allows(&clear, &garlic));

        for r in [Reach::Ipv4, Reach::Ipv6, Reach::Onion, Reach::I2p] {
            assert_eq!(Reach::parse(r.name()), Some(r));
        }
        assert_eq!(Reach::parse("ONION"), Some(Reach::Onion));
        assert_eq!(Reach::parse("tor"), None);
    }

    #[test]
    fn dns_is_asked_only_when_a_clearnet_network_is_allowed_and_there_is_no_proxy() {
        // covers: [P2P-26] [P2P-23]
        assert!(dns_allowed(false, &[]));
        assert!(dns_allowed(false, &[Reach::Ipv6]));
        assert!(dns_allowed(false, &[Reach::Onion, Reach::Ipv4]));
        assert!(!dns_allowed(false, &[Reach::Onion]));
        assert!(!dns_allowed(false, &[Reach::Onion, Reach::I2p]));
        assert!(!dns_allowed(true, &[]));
        assert!(!dns_allowed(true, &[Reach::Ipv4]));
    }
}
