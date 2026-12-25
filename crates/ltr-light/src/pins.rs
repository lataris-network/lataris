//! Pinned seeds: the nodes the light client authenticates, each by the identity fingerprint of
//! its node ([P2P-16]), as a full node pins a peer with `--addnode <addr>#<fingerprint>`
//! (docs/LIGHT.md, "Who it trusts").
//!
//! A connection to a pinned seed's address uses the encrypted transport only (no v1 fallback)
//! and is kept only if the peer signs the session id with the pinned key; anyone else answering
//! there (another node, an attacker on the network path, whoever answers for the seed's DNS name)
//! is refused. A pinned DNS name pins the first four addresses it resolves to (which, coming from
//! DNS, keep the one-connection-per-network-group rule); an address pinned here is exempt from it,
//! as `addnode` is. A pinned address matches in any form (`[::ffff:a.b.c.d]` is `a.b.c.d`). Other
//! peers are still used as before, as unauthenticated peers. After a minute with no peer at all,
//! a pinned address is also dialled without its pin, as an ordinary unauthenticated peer, so that a
//! seed that cannot prove its identity still serves the chain while the client stays unverified.
//!
//! **Filling the list.** On the seed server, the main node's fingerprint is `p2p_fingerprint` in
//! `getnetworkinfo` (64 hex digits), and the node logs it at every start (`p2p identity
//! fingerprint=…`); its key is `<datadir>/main/p2pidentity.key`. Add one line per seed to
//! [`MAIN_PINNED_SEEDS`] (the testnet's to [`TESTNET_PINNED_SEEDS`]): the seed's DNS name, and
//! its fixed address (`crates/ltr-p2p/src/seeds.rs`) so that it is authenticated when DNS fails,
//! both with that fingerprint. A name that later points at another server needs that server's
//! fingerprint, so pin only the names of the server whose key you read. The release check
//! (`tests/main_network.rs`, `main_pins_at_least_one_seed`) fails while main's list is empty.

use std::net::{IpAddr, SocketAddr};

use ltr_p2p::identity::{Fingerprint, parse_fingerprint};
use ltr_p2p::overlay::{Net, Overlay, parse_peer};
use ltr_primitives::Network;

/// A seed the client authenticates: its DNS name or address, and its node's identity
/// fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedSeed {
    /// `name`, `name:port`, `ip`, `ip:port` or `[ip6]:port`; a host without a port is dialled on
    /// the network's P2P port.
    pub host: String,
    /// `TaggedHash("LTR/p2pid", pk)` of its node's identity key ([P2P-16]).
    pub fingerprint: Fingerprint,
}

impl PinnedSeed {
    /// `host` pinned to `fingerprint`.
    pub fn new(host: impl Into<String>, fingerprint: Fingerprint) -> Self {
        Self {
            host: host.into(),
            fingerprint,
        }
    }

    /// Its address when `host` is an IP address (with or without a port, `default_port` if
    /// none), or the internal address of an onion name ([`PinnedSeed::onion`]); `None` for a DNS
    /// name, which is looked up.
    pub fn literal(&self, default_port: u16) -> Option<SocketAddr> {
        self.host
            .parse::<SocketAddr>()
            .ok()
            .or_else(|| {
                self.host
                    .parse::<IpAddr>()
                    .ok()
                    .map(|ip| SocketAddr::new(ip, default_port))
            })
            .or_else(|| self.onion(default_port).map(|(_, a)| a))
    }

    /// Its onion service when `host` is a Tor v3 onion name (`name.onion` or `name.onion:port`),
    /// with the internal address the client knows it by ([P2P-22] 5). It is never looked up: it is
    /// dialled by name through the proxy ([`LightConfig::proxy`](crate::engine::LightConfig::proxy)), and
    /// without one not at all.
    pub fn onion(&self, default_port: u16) -> Option<(Overlay, SocketAddr)> {
        parse_peer(&self.host, default_port).filter(|(o, _)| o.net == Net::Tor)
    }
}

/// **Main's pinned seeds**: `(host, fingerprint)`, the fingerprint as `getnetworkinfo`'s
/// `p2p_fingerprint` of that seed's main node prints it (module docs). The release check fails on
/// an empty list.
#[rustfmt::skip]
pub const MAIN_PINNED_SEEDS: &[(&str, &str)] = &[
    // The main node of the seed server, read from its start log on 2026-12-20 (unchanged since 2026-12-14).
    ("seed1.lataris.com",  "e13b59ae03425102f3f8b9b0e8ffb8b6f2a24df4ee2cb69221fdc5aafbe77414"),
    ("169.58.90.29:47333", "e13b59ae03425102f3f8b9b0e8ffb8b6f2a24df4ee2cb69221fdc5aafbe77414"),
];

/// **The testnet's pinned seeds** (the devnet network run in public): as [`MAIN_PINNED_SEEDS`],
/// with the fingerprint of the testnet node (`getnetworkinfo` of `--network devnet`; another key
/// than main's, in `<datadir>/devnet/p2pidentity.key`).
#[rustfmt::skip]
pub const TESTNET_PINNED_SEEDS: &[(&str, &str)] = &[
    // The testnet node of the seed server, read from its start log on 2026-12-20.
    ("seed1.lataris.com",  "f164e6175eec72878ba3d4245c53c2d231774212efc3787cf8999c231c67a82b"),
    ("169.58.90.29:47433", "f164e6175eec72878ba3d4245c53c2d231774212efc3787cf8999c231c67a82b"),
];

/// The pinned seeds of `network` as written. Regtest is local and has none (tests pin
/// identities they generate).
pub const fn pinned_seed_entries(network: Network) -> &'static [(&'static str, &'static str)] {
    match network {
        Network::Main => MAIN_PINNED_SEEDS,
        Network::Devnet => TESTNET_PINNED_SEEDS,
        Network::Regtest => &[],
    }
}

/// One entry: a host that is not empty and a fingerprint of 64 hex digits.
pub fn parse_entry(host: &str, fingerprint: &str) -> Result<PinnedSeed, String> {
    if host.trim().is_empty() || host.trim() != host {
        return Err(format!("pinned seed {host:?}: the host is empty or padded"));
    }
    Ok(PinnedSeed::new(host, parse_fingerprint(fingerprint)?))
}

/// The pinned seeds of `network` ([`LightConfig::pinned`](crate::LightConfig::pinned)'s
/// default). An entry that does not parse is left out here; the tests below fail on it.
pub fn pinned_seeds(network: Network) -> Vec<PinnedSeed> {
    pinned_seed_entries(network)
        .iter()
        .filter_map(|(h, f)| parse_entry(h, f).ok())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_entry_parses() {
        // covers: [P2P-16]
        // A typo in a fingerprint would silently drop the pin: every entry must parse.
        for net in [Network::Main, Network::Devnet, Network::Regtest] {
            for (host, fp) in pinned_seed_entries(net) {
                assert!(parse_entry(host, fp).is_ok(), "{net:?}: {host} {fp}");
            }
            assert_eq!(
                pinned_seeds(net).len(),
                pinned_seed_entries(net).len(),
                "{net:?}"
            );
        }
        assert_eq!(pinned_seeds(Network::Regtest), Vec::<PinnedSeed>::new());
    }

    #[test]
    fn an_onion_name_is_pinned_by_its_internal_address_and_never_looked_up() {
        // covers: [P2P-16] [P2P-22]
        let name = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
        let fp = "cd".repeat(32);
        for (host, port) in [(name.to_owned(), 47_333), (format!("{name}:9"), 9)] {
            let s = parse_entry(&host, &fp).unwrap();
            let (o, a) = s.onion(47_333).unwrap();
            assert_eq!(o.name(), name);
            assert_eq!(a, SocketAddr::new(IpAddr::V6(o.internal_ip()), port));
            assert_eq!(s.literal(47_333), Some(a), "a literal: no DNS lookup");
        }
        // A name with a broken checksum is a DNS name like any other, and an I2P name is not an
        // onion.
        let broken = parse_entry(&name.replacen('d', "e", 1), &fp).unwrap();
        assert_eq!((broken.onion(1), broken.literal(1)), (None, None));
        let i2p = parse_entry(&format!("{}.b32.i2p", "a".repeat(52)), &fp).unwrap();
        assert_eq!(i2p.onion(1), None);
        assert_eq!(parse_entry("169.58.90.29", &fp).unwrap().onion(1), None);
    }

    #[test]
    fn hosts_and_fingerprints_are_read_as_written() {
        let fp = "ab".repeat(32);
        let s = parse_entry("seed1.lataris.com", &fp).unwrap();
        assert_eq!(s.fingerprint, [0xab; 32]);
        assert_eq!(s.literal(47_333), None, "a name is looked up");
        let s = parse_entry("169.58.90.29:47333", &fp).unwrap();
        assert_eq!(s.literal(1), Some("169.58.90.29:47333".parse().unwrap()));
        let s = parse_entry("169.58.90.29", &fp).unwrap();
        assert_eq!(
            s.literal(47_333),
            Some("169.58.90.29:47333".parse().unwrap())
        );
        let s = parse_entry("[2001:db8::1]:47333", &fp).unwrap();
        assert_eq!(s.literal(1), Some("[2001:db8::1]:47333".parse().unwrap()));
        assert!(
            parse_entry("seed1.lataris.com", "abcd").is_err(),
            "too short"
        );
        assert!(
            parse_entry("seed1.lataris.com", &"zz".repeat(32)).is_err(),
            "not hex"
        );
        assert!(parse_entry("", &fp).is_err());
        assert!(parse_entry(" seed1.lataris.com", &fp).is_err());
    }
}
