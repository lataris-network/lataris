//! Peers that the user named: a connection to each is kept, whatever the groups and the number of the others.
//!
//! A name can have several addresses, of which only some can be reached from here, and another one tomorrow. The engine
//! looks nothing up: whoever runs it gives it the addresses of a name again as long as the peer is not connected
//! ([`Engine::name_peer`], [`Engine::is_connected_to`]).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use super::Engine;

/// The wait after all addresses of a name have failed, doubled each time up to the longest.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// One of them.
#[derive(Clone, Debug)]
pub(super) struct Named {
    name: String,
    /// Its addresses when it was looked up last, and the next one to try.
    addrs: Vec<SocketAddr>,
    next: usize,
    /// None is tried before this, and how long the wait after that is.
    not_before: Instant,
    wait: Duration,
}

impl Engine {
    /// Always keep a connection to the peer `name`, one that the user named, at one of `addrs`. Called again, the new
    /// addresses take the place of the old ones.
    pub fn name_peer(&mut self, name: &str, addrs: &[SocketAddr]) {
        let known = self.named.iter().position(|n| n.name == name);
        if let Some(n) = known.and_then(|i| self.named.get_mut(i)) {
            if n.addrs == addrs {
                return;
            }
            (n.addrs, n.next) = (addrs.to_vec(), 0);
            (n.not_before, n.wait) = (self.now.at, FIRST_WAIT);
            return;
        }
        self.named.push(Named {
            name: name.to_owned(),
            addrs: addrs.to_vec(),
            next: 0,
            not_before: self.now.at,
            wait: FIRST_WAIT,
        });
    }

    /// Whether the peer the user named so is connected.
    pub fn is_connected_to(&self, name: &str) -> bool {
        let named = self.named.iter().find(|n| n.name == name);
        named.is_some_and(|n| n.addrs.iter().any(|a| self.is_ready(a)))
    }

    /// Whether an outbound peer at `addr` is past the version exchange.
    fn is_ready(&self, addr: &SocketAddr) -> bool {
        (self.peers.values()).any(|p| p.ready && !p.inbound && p.addr == *addr)
    }

    pub(super) fn is_named(&self, addr: &SocketAddr) -> bool {
        self.named.iter().any(|n| n.addrs.contains(addr))
    }

    /// Dial the next address of every one that is not connected and not being dialled.
    pub(super) fn dial_named(&mut self) {
        let now = self.now;
        let mut named = std::mem::take(&mut self.named);
        for n in &mut named {
            if let Some(at) = n.addrs.iter().position(|a| self.is_ready(a)) {
                // The one that works is the first to be tried when it is gone.
                (n.next, n.not_before, n.wait) = (at, now.at, FIRST_WAIT);
                continue;
            }
            if now.at < n.not_before || n.addrs.iter().any(|a| self.is_dialled(a)) {
                continue;
            }
            let Some(addr) = n.addrs.get(n.next).copied() else {
                continue;
            };
            n.next += 1;
            if n.next >= n.addrs.len() {
                (n.next, n.not_before) = (0, now.at + n.wait);
                n.wait = (2 * n.wait).min(LONGEST_WAIT);
            }
            if !self.memory.bans.is_banned(addr.ip(), now.unix) {
                self.dial(addr);
            }
        }
        self.named = named;
    }

    /// Whether there is an outbound connection to `addr`, or one is being made.
    fn is_dialled(&self, addr: &SocketAddr) -> bool {
        self.dialing.contains_key(addr)
            || (self.peers.values()).any(|p| !p.inbound && p.addr == *addr)
    }
}
