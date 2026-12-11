//! Cryptographic primitives for Lataris (SPEC §1 and §5).
//!
//! - [`hash`]: SHA-256, double SHA-256 and BIP340-style tagged hashes.
//! - [`merkle`]: merkle roots with tagged inner nodes and odd-node promotion.
//! - [`mldsa`]: ML-DSA-65 (FIPS 204) keys, hedged signing and verification.
//! - [`slhdsa`]: SLH-DSA-SHA2-128s (FIPS 205) keys, hedged signing and verification.
#![forbid(unsafe_code)]

pub mod hash;
pub mod merkle;
pub mod mldsa;
pub mod mlkem;
pub mod siphash;
pub mod slhdsa;

pub use hash::{Hash256, Sha256Writer, Tag, TaggedHasher, sha256, sha256d, tagged_hash};
pub use merkle::{merkle_node, merkle_root};
pub use mldsa::{
    MlDsaError, PUBLIC_KEY_LEN, PublicKey, SIGNATURE_LEN, SecretKey, Signature,
    TREE_SIGNING_CONTEXT, TX_SIGNING_CONTEXT, verify,
};
pub use siphash::siphash24;
pub use slhdsa::{
    SLH_PUBLIC_KEY_LEN, SLH_SIGNATURE_LEN, SlhDsaError, SlhPublicKey, SlhSecretKey, SlhSignature,
    slh_verify,
};
