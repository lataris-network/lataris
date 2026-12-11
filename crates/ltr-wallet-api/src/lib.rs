//! The wallet's JSON-RPC methods (docs/RPC.md, "Wallet"), shared by `ltr-walletd` and the
//! browser wallet's worker (ADR 0021): the method bodies run over a [`Host`] (who holds the
//! wallet, counts wrong passwords and records unlocks) and a [`NodeApi`] (latarisd over JSON-RPC,
//! a light client, or the wallet service), so both backends answer every method the same way.
//! No I/O of its own: without the `native` feature it builds for wasm32.
#![forbid(unsafe_code)]

pub mod attempts;
pub mod host;
pub mod methods;
pub mod node;
#[cfg(feature = "swap")]
pub mod swap;

pub use host::{Host, SyncStatus, UnlockOrigin};
pub use methods::{R, call};
pub use node::{DEFAULT_CONF_TARGET, HeaderInfo, NodeApi};
