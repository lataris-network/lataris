//! Bootstrap seeds ([P2P-23]): how a node with an empty address manager finds its first peers.

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;

use ltr_primitives::Network;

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
/// without an outbound connection (DNS failed, blocked or skipped). Empty on every network until
/// the seed servers have stable addresses: DNS seeds can move without a new release, compiled-in
/// addresses cannot.
///
/// The operator fills them from the seed servers' addresses once the DNS names point at them:
/// `contrib/deploy/fixed-seeds.sh --network main` (or `--network testnet`) prints the match arm to
/// paste here, and the test below holds each entry to what a seed is: a public address on the
/// network's P2P port.
pub fn fixed_seeds(network: Network) -> Vec<SocketAddr> {
    match network {
        Network::Main | Network::Devnet | Network::Regtest => Vec::new(),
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
        // on the testnet). Regtest is local and has none; no network has fixed seeds yet.
        let three = [
            "seed1.lataris.com",
            "seed2.lataris.com",
            "seed3.lataris.com",
        ];
        assert_eq!(dns_seeds(Network::Main), three);
        assert_eq!(dns_seeds(Network::Devnet), three);
        assert_eq!(dns_seeds(Network::Regtest), Vec::<String>::new());
        for n in [Network::Main, Network::Devnet, Network::Regtest] {
            assert_eq!(fixed_seeds(n), Vec::<SocketAddr>::new());
        }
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
