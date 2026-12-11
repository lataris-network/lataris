//! JSON-RPC errors, parameters and JSON views, shared by the node's RPC (`ltr-rpc`), the wallet
//! service (`ltr-walletd`) and the browser wallet's core: no I/O, so it builds for wasm32 too
//! (ADR 0021).
#![forbid(unsafe_code)]

pub mod client;
pub mod error;
pub mod json;
pub mod params;

pub use client::ClientError;
pub use error::RpcError;
pub use params::{Params, parse_amount};
