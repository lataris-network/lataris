//! Swaps in the apps (docs/SWAPS.md): the swap engine of `ltr-swap` run for the loaded wallet.
//!
//! The wallet funds and signs its side through its own PSLT machinery ([`glue`]), keeps each
//! swap's record in its database ([WAL-13] swap rows), and steps open swaps in the background
//! ([`SwapRuntime::run`]). The methods ([`methods`]) are what the swap screens call. The browser
//! build has none of this: it refuses every swap method.

pub mod config;
pub mod evm;
pub mod glue;
pub mod methods;
pub mod quotes;
mod revoke;
pub mod runtime;
pub mod status;

pub use config::{BitcoinSources, EthDeployment, EthereumSources, SwapConfig};
pub use runtime::SwapRuntime;
