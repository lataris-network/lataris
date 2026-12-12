//! Consensus rules for Lataris (SPEC §3–§6): parameters, proof of work, difficulty, validation.
//!
//! Pure Rust with no unsafe code and no dependency on the RandomX engine: the proof-of-work hash comes from the
//! [`pow::PowHasher`] a program installs ([`pow::set_engine`]).
#![forbid(unsafe_code)]

pub mod asert;
pub mod coin;
pub mod error;
pub mod params;
pub mod pow;
pub mod seed;
pub mod sigcache;
pub mod validation;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

#[cfg(test)]
mod validation_tests;

#[cfg(test)]
mod slh_validation_tests;

#[cfg(test)]
mod ptree_validation_tests;

#[cfg(kani)]
mod kani_proofs;

pub use coin::Coin;
pub use error::ConsensusError;
pub use params::{Params, WitnessRules, params, subsidy};
