//! Bootstrap seeds ([P2P-23]): how a node with an empty address manager finds its first peers.

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;

use ltr_primitives::Network;

use crate::overlay::{Net, Overlay, parse_peer};

/// The seed nodes of main and of the testnet (the devnet network run in public, `docs/TESTNET.md`).
/// Each name's A and AAAA records are the address of one seed server the project runs
/// (`contrib/deploy/README.md`), which runs a node of each network: a main node answers on 47333, a
/// testnet node on 47433, and a node dials an answer on its own network's P2P port. They answer once
/// those servers are deployed; a name that does not resolve adds nothing.
const DNS_SEEDS: [&str; 3] = [
    "seed1.lataris.com",
    "seed2.lataris.com",
    "seed3.lataris.com",
];

/// The DNS seeds of `network`: host names whose A and AAAA answers are addresses of reachable
/// nodes. Main and the testnet (devnet) look up the project's three seed names. Regtest is local
/// and has none. Otherwise `--dnsseed`, `--addnode` or `--connect`; `--noseeds` turns the list off.
pub fn dns_seeds(network: Network) -> Vec<String> {
    match network {
        Network::Main | Network::Devnet => DNS_SEEDS.iter().map(|s| (*s).to_owned()).collect(),
        Network::Regtest => Vec::new(),
    }
}

/// The fixed seeds of `network`: node addresses compiled in, tried when a minute has passed
/// without an outbound connection (DNS failed, blocked or skipped). Main and the testnet (devnet)
/// list the seed server's own address on the network's P2P port; regtest is local and has none.
/// DNS seeds can move without a new release, compiled-in addresses cannot: run
/// `contrib/deploy/fixed-seeds.sh` again before a release if a seed server's address changed.
///
/// `contrib/deploy/fixed-seeds.sh --network main` (or `--network testnet`) prints the match arm of
/// `fixed_seed_entries` to paste there, and the tests below hold each entry to what a seed is: an
/// address that parses, public, on the network's P2P port. An entry that does not parse is left
/// out here, and the test fails on it.
pub fn fixed_seeds(network: Network) -> Vec<SocketAddr> {
    fixed_seed_entries(network)
        .iter()
        .filter_map(|s| s.parse().ok())
        .collect()
}

/// The compiled-in seed addresses of `network` as written (`"ip:port"`, `"[ip6]:port"`), exactly as
/// `fixed-seeds.sh` prints them (not reformatted, so a paste stays one).
#[rustfmt::skip]
fn fixed_seed_entries(network: Network) -> &'static [&'static str] {
    match network {
        Network::Main => &[ // 2026-12-14, from seed1.lataris.com seed2.lataris.com seed3.lataris.com
            "169.58.90.29:47333",   // seed1.lataris.com
            // seed2.lataris.com: 169.58.90.29, listed above
            // seed3.lataris.com: 169.58.90.29, listed above
        ],
        Network::Devnet => &[ // 2026-12-14, from seed1.lataris.com seed2.lataris.com seed3.lataris.com
            "169.58.90.29:47433",   // seed1.lataris.com
            // seed2.lataris.com: 169.58.90.29, listed above
            // seed3.lataris.com: 169.58.90.29, listed above
        ],
        Network::Regtest => &[],
    }
}

/// The onion seeds of `network` ([P2P-23]): onion services of seed nodes, with their ports, for
/// a node that reaches onion addresses (`--tor-only`, or a proxy for onions without an
/// `--onlynet` that leaves them out). They join the fixed seeds ([`fixed_seeds`]) and are dialled
/// by name through the proxy, so finding them looks up no DNS name.
///
/// **Empty on every network**: no seed server runs an onion service yet. Until one does, a
/// Tor-only node is given its first peer with `--addnode <name>.onion` (`docs/NODE.md`). An
/// entry is `"<56 base32>.onion"` or `"<56 base32>.onion:<port>"` (the network's P2P port when
/// none is given), and the tests below hold each to a valid v3 onion name.
pub fn onion_seeds(network: Network) -> Vec<(Overlay, u16)> {
    onion_seed_entries(network)
        .iter()
        .filter_map(|s| parse_peer(s, network.default_p2p_port()).map(|(o, a)| (o, a.port())))
        .filter(|(o, _)| o.net == Net::Tor)
        .collect()
}

/// The onion seeds of `network` as written.
#[rustfmt::skip]
const fn onion_seed_entries(network: Network) -> &'static [&'static str] {
    match network {
        // None yet: the seed servers have no onion services.
        Network::Main | Network::Devnet | Network::Regtest => &[],
    }
}

/// Look up `host` (`name`, `name:port`, or an IP literal with or without a port; a bare name or
/// IP gets `default_port`). Empty when the lookup fails. This asks the system resolver, so it must
/// not run when connections go through a proxy ([P2P-21]).
pub fn resolve(host: &str, default_port: u16) -> Vec<SocketAddr> {
    host.to_socket_addrs()
        .or_else(|_| (host, default_port).to_socket_addrs())
        .map_or_default(Iterator::collect)
}

/// How DNS seed names are looked up ([P2P-23]): [`resolve`], the system resolver, unless replaced
/// (tests replace it to see whether a lookup happens at all, [P2P-26]).
#[derive(Clone)]
pub struct Resolver(Arc<LookupFn>);

/// A lookup: host and default port to addresses.
type LookupFn = dyn Fn(&str, u16) -> Vec<SocketAddr> + Send + Sync;

impl Resolver {
    /// A resolver that answers with `f(host, default_port)`.
    pub fn new(f: impl Fn(&str, u16) -> Vec<SocketAddr> + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// Look up `host` as [`resolve`] does.
    pub fn resolve(&self, host: &str, default_port: u16) -> Vec<SocketAddr> {
        (self.0)(host, default_port)
    }
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new(resolve)
    }
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Resolver")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_and_the_testnet_look_up_the_three_dns_seeds() {
        // covers: [P2P-23]
        // The same three names on main and the testnet: each seed server runs a node of both
        // networks, and a node dials an answer on its own network's P2P port (47333 on main, 47433
        // on the testnet). Regtest is local and has none; main and the testnet have fixed seeds.
        let three = [
            "seed1.lataris.com",
            "seed2.lataris.com",
            "seed3.lataris.com",
        ];
        assert_eq!(dns_seeds(Network::Main), three);
        assert_eq!(dns_seeds(Network::Devnet), three);
        assert_eq!(dns_seeds(Network::Regtest), Vec::<String>::new());
        assert_eq!(fixed_seeds(Network::Regtest), Vec::<SocketAddr>::new());
        // Bare names: the network's default P2P port applies ([P2P-23] 1), and no seed is an IP
        // literal or names a port that could differ from the network's.
        for s in dns_seeds(Network::Main) {
            assert!(
                !s.contains(':') && s.parse::<std::net::IpAddr>().is_err(),
                "{s}"
            );
            assert!(s.ends_with(".lataris.com"), "{s}");
        }
    }

    #[test]
    fn main_and_the_testnet_have_fixed_seeds_and_every_entry_parses() {
        // A typo in an entry must not silently drop it: every written entry becomes an address.
        for n in [Network::Main, Network::Devnet] {
            assert_ne!(fixed_seed_entries(n).len(), 0, "{n:?} has a fixed seed");
            assert_eq!(
                fixed_seeds(n).len(),
                fixed_seed_entries(n).len(),
                "{n:?}: an entry does not parse"
            );
        }
        assert_eq!(fixed_seed_entries(Network::Regtest).len(), 0);
    }

    #[test]
    fn fixed_seeds_are_public_addresses_on_the_networks_p2p_port() {
        for n in [Network::Main, Network::Devnet, Network::Regtest] {
            let seeds = fixed_seeds(n);
            assert!(seeds.len() <= 8, "{n:?}: a few, not a list");
            let mut seen = std::collections::HashSet::new();
            for s in seeds {
                let ip = s.ip().to_canonical();
                let public = match ip {
                    std::net::IpAddr::V4(v4) => {
                        !(v4.is_private()
                            || v4.is_loopback()
                            || v4.is_link_local()
                            || v4.is_unspecified()
                            || v4.is_broadcast()
                            || v4.is_documentation())
                    }
                    std::net::IpAddr::V6(v6) => !(v6.is_loopback() || v6.is_unspecified()),
                };
                assert!(public, "{n:?}: {s} is not a public address");
                assert_eq!(s.port(), n.default_p2p_port(), "{n:?}: {s}");
                assert!(seen.insert(s), "{n:?}: {s} twice");
            }
        }
    }

    #[test]
    fn there_are_no_onion_seeds_yet_and_every_entry_would_be_a_v3_name() {
        // covers: [P2P-23]
        // The seed servers have no onion services: nothing is listed, on any network. An entry
        // added later must parse, or it would be dropped without a word.
        for n in [Network::Main, Network::Devnet, Network::Regtest] {
            assert_eq!(onion_seed_entries(n).len(), 0, "{n:?}: no onion seeds yet");
            assert_eq!(onion_seeds(n).len(), onion_seed_entries(n).len(), "{n:?}");
            for e in onion_seed_entries(n) {
                let (o, _) = parse_peer(e, n.default_p2p_port()).expect("a v3 onion name");
                assert_eq!(o.net, Net::Tor, "{e}");
            }
        }
    }

    #[test]
    fn resolve_names_and_literals() {
        assert_eq!(
            resolve("127.0.0.1", 47_333),
            vec!["127.0.0.1:47333".parse::<SocketAddr>().expect("addr")]
        );
        assert_eq!(
            resolve("127.0.0.1:5", 47_333),
            vec!["127.0.0.1:5".parse::<SocketAddr>().expect("addr")]
        );
        assert_eq!(
            resolve("[::1]:7", 1),
            vec!["[::1]:7".parse::<SocketAddr>().expect("addr")]
        );
        assert!(
            resolve("localhost:9", 1)
                .iter()
                .all(|a| a.port() == 9 && a.ip().is_loopback())
        );
        assert_eq!(resolve("no-such-host.invalid", 1), Vec::<SocketAddr>::new());
    }
}
