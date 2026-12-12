//! The maker kit (`ltr-maker`, design §5): anyone can run a maker.
//!
//! - [`config`]: the TOML file (pairs, rates, spreads, limits, risk, kill switch).
//! - [`pricing`]: what the maker gives for what the taker locks.
//! - [`risk`]: concurrency, reservations, per-asset exposure, daily caps, per-IP rates.
//! - [`guard`]: the legal gate, the demo maker's testnet-only lock, the kill switch.
//! - [`store`]: swap records in redb, durable before every broadcast.
//! - [`funder`]: the maker's Bitcoin wallet in `bitcoind` builds its HTLC funding.
//! - Ethereum pairs (`[ethereum]`, `[evm_pair.*]`, `[evm_risk]`): the same kit runs
//!   `ltr_swap::eth::engine::EvmEngine` from one inventory address and serves `/v1/evm/…`.
//! - [`server`]: the HTTP API (`/v1/info`, `/v1/quote`, `/v1/accept`, `/v1/swap/{id}`,
//!   `/v1/abort`), served on localhost behind Caddy for TLS.
#![forbid(unsafe_code)]

pub mod config;
pub mod funder;
pub mod guard;
pub mod pricing;
pub mod risk;
pub mod server;
pub mod store;
