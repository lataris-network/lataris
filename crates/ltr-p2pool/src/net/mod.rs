//! The share network of §8: a peer-to-peer network of its own, beside Lataris' and never mixed with it.
//!
//! - [`message`]: the messages and their exact encodings (§8.2).
//! - [`conn`]: one encrypted connection (§8.1).
//! - [`engine`]: what to ask for, check, keep and pass on, and which peers to have (§7); no sockets and no clock.
//! - [`driver`]: the engine with real ones.
//! - [`jobs`]: what this node's miner works on, and where what it finds goes.

pub mod conn;
pub mod driver;
pub mod engine;
pub mod jobs;
pub mod message;
pub mod side;
