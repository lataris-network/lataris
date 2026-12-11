//! `ltr-pool`: a reference mining pool for Lataris. It speaks the Lataris pool protocol v1
//! (docs/POOL.md): newline-delimited JSON over TCP, with jobs built for the 120-byte header
//! ([HASH-3]). It is not Stratum, and no existing SHA-256 miner or ASIC can use it (ADR 0017).
#![forbid(unsafe_code)]

pub mod job;
pub mod ledger;
pub mod metrics;
pub mod payout;
pub mod payout_wallet;
pub mod protocol;
pub mod server;
pub mod share;
pub mod stats;
pub mod vardiff;

/// The pool's default miner port for a network.
pub const fn default_port(network: ltr_primitives::Network) -> u16 {
    match network {
        ltr_primitives::Network::Main => 47_350,
        ltr_primitives::Network::Devnet => 47_450,
        ltr_primitives::Network::Regtest => 47_550,
    }
}
