//! Peer-to-peer networking (SPEC §7): the wire format, the address manager, and the service
//! that keeps a node connected, in sync and relaying.
//!
//! The service (and the modules only it uses) needs the node: it is behind the `node` feature,
//! on by default. Without it the crate is the protocol alone (wire format, transport, identity,
//! address manager, seeds, SOCKS5, proof-of-work budgets and inbound eviction), for a light client
//! that keeps no chain of its own and for the pool's share network (`ltr-p2pool`).
//!
//! Sockets are driven by tokio; all protocol state lives on one message-handler thread
//! ([`handler`]), which calls the node directly. Control requests from RPC run on that thread
//! too, so nothing here needs a lock beyond the node's own.

#![forbid(unsafe_code)]

pub mod addrman;
pub mod anchors;
pub mod asmap;
#[cfg(feature = "node")]
pub mod authbudget;
pub mod banlist;
pub mod cmpct;
pub mod evict;
#[cfg(feature = "node")]
mod handler;
pub mod identity;
#[cfg(feature = "node")]
mod io;
pub mod onlynet;
#[cfg(feature = "node")]
pub mod orphans;
pub mod overlay;
#[cfg(feature = "node")]
mod peer;
pub mod powbudget;
#[cfg(feature = "node")]
pub mod presync;
pub mod seeds;
#[cfg(feature = "node")]
mod service;
pub mod socks5;
#[cfg(feature = "node")]
pub mod torcontrol;
pub mod transport;
#[cfg(feature = "node")]
pub mod txrequests;
pub mod util;
pub mod wire;

#[cfg(feature = "node")]
pub use service::*;
pub use wire::TimedAddr;
