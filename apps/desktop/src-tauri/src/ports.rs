//! Port checks before the children start. The app uses its own ports (the networks' defaults plus
//! [`APP_PORT_OFFSET`](crate::config::APP_PORT_OFFSET)); if another program has one, the app says so
//! and does not start, rather than talk to a node it did not start (its cookie would not work there
//! anyway).

use std::net::{Ipv4Addr, SocketAddr, TcpListener};

use crate::config::{Mode, Ports};

/// A port the app needs, and what for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Need {
    /// The port, on 127.0.0.1.
    pub port: u16,
    /// What uses it.
    pub role: &'static str,
}

/// The ports the node and the wallet service will listen on.
pub fn needed(ports: Ports) -> [Need; 3] {
    [
        Need {
            port: ports.rpc,
            role: "the node’s RPC",
        },
        Need {
            port: ports.p2p,
            role: "the node’s P2P listener",
        },
        Need {
            port: ports.wallet,
            role: "the wallet service",
        },
    ]
}

/// The ports a mode listens on: all three with the app's own node; the wallet service's alone with a
/// remote node; none for the offline signer, which listens on nothing.
pub fn needed_for(mode: Mode, ports: Ports) -> Vec<Need> {
    let all = needed(ports);
    match mode {
        Mode::Local => all.to_vec(),
        Mode::Remote => all.into_iter().filter(|n| n.port == ports.wallet).collect(),
        Mode::Cold => Vec::new(),
    }
}

/// Whether nothing listens on `port`, on 127.0.0.1 or on every address (binding both succeeds).
///
/// Binding 127.0.0.1 alone is not enough: on Windows a listener on 0.0.0.0 does not make a later
/// bind of 127.0.0.1:port fail (unlike Linux and macOS), so a program holding the wildcard (a
/// node listening for peers, say) would pass as "free" and the app's own child would then fail to
/// start, or talk to the other program. Binding 0.0.0.0 fails on every platform when anything,
/// loopback or wildcard, holds the port.
pub fn is_free(port: u16) -> bool {
    // Each probe is closed before the next one: the second would otherwise meet the first.
    let free_on = |ip: Ipv4Addr| {
        let probe = TcpListener::bind(SocketAddr::from((ip, port)));
        probe.is_ok()
    };
    free_on(Ipv4Addr::LOCALHOST) && free_on(Ipv4Addr::UNSPECIFIED)
}

/// The first needed port another program holds, as a message for the operator.
pub fn first_taken(needs: &[Need]) -> Option<String> {
    needs.iter().find(|n| !is_free(n.port)).map(|n| {
        format!(
            "Port {} ({}) is in use by another program, perhaps another copy of this app’s node \
             or wallet service on this network: stop it, or choose another network. The app does \
             not attach to a node it did not start.",
            n.port, n.role
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_network_needs_its_three_ports() {
        let ports: Vec<u16> = needed(Ports::of(crate::config::Network::Regtest))
            .iter()
            .map(|n| n.port)
            .collect();
        assert_eq!(ports, [47_572, 47_573, 47_574]);
    }

    #[test]
    fn each_mode_needs_only_the_ports_it_listens_on() {
        let p = Ports::of(crate::config::Network::Devnet);
        let ports = |m| needed_for(m, p).iter().map(|n| n.port).collect::<Vec<_>>();
        assert_eq!(ports(Mode::Local), [47_472, 47_473, 47_474]);
        assert_eq!(ports(Mode::Remote), [47_474]);
        assert_eq!(ports(Mode::Cold), Vec::<u16>::new());
    }

    #[test]
    fn a_taken_port_is_reported() {
        // An OS-chosen port that this test holds.
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(!is_free(port));
        let needs = [Need {
            port,
            role: "the wallet service",
        }];
        let msg = first_taken(&needs).unwrap();
        assert!(
            msg.contains(&port.to_string()) && msg.contains("in use"),
            "{msg}"
        );
        drop(held);
        // A child that another test thread forked while `held` (or one of the checks' own
        // listeners) was open keeps a copy of it until it runs its program: allow for that,
        // briefly. No message means binding the port succeeded.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while let Some(msg) = first_taken(&needs) {
            assert!(
                std::time::Instant::now() < end,
                "still taken 5 s after its listener closed: {msg}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_wildcard_listener_counts_as_taken() {
        let held = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(!is_free(port));
    }
}
