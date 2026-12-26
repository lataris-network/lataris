//! Atomic swaps between Lataris and Bitcoin or Ethereum (design: `swaps-design.md`, LIP draft
//! `docs/lips/draft-swaps.md`, overview `docs/SWAPS.md`).
//!
//! The taker holds the secret `x`; both locks open with `SHA256(x) = H`; each side can take its
//! coins back after a timeout measured in its own chain's median time past. Keys and secrets come
//! from the 24 recovery words, so a restore from the words alone can finish or refund every swap.
//!
//! The Lataris side (policy-tree outputs, version 0x05) is reached through the
//! [`lataris::TreeRules`] and [`lataris::LatarisChain`] traits; the `sim` feature provides an
//! in-memory double used until the consensus side lands.
//!
//! Ethereum, USDC and USDT (wave 3) live in [`eth`]: the `SwapLock` contract client, the
//! JSON-RPC quorum and their own engine, [`eth::engine::EvmEngine`].
#![forbid(unsafe_code)]

pub mod allowance;
pub mod bip32;
pub mod btc;
pub mod chain;
pub mod client;
pub mod clock;
mod course;
pub mod engine;
pub mod error;
pub mod eth;
pub mod http;
pub mod keys;
pub mod lataris;
pub mod makerlist;
pub mod memo;
pub mod net;
pub mod protocol;
pub mod record;
pub mod rounds;
pub mod store;
pub mod tags;
pub mod terms;
pub mod timeouts;

#[cfg(test)]
mod testutil;

pub use error::{Result, SwapError};
pub use keys::{BtcKey, SwapKeys};
pub use net::{BtcNetwork, SwapNetworks};
