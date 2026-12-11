//! The browser wallet's core built for `wasm32-unknown-unknown` (ADR 0021, Gate 0).
//!
//! `scripts/wasm_check.sh` builds this crate for the browser target, which proves that the wallet
//! core and its cryptography (ML-DSA, SLH-DSA, ML-KEM, Argon2id, XChaCha20-Poly1305) compile there
//! with one randomness source, and with `--timing` runs [`open_default`] in a Web Worker in headless
//! Chromium to time an unlock at the wallet's default Argon2id cost. Natively the crate is empty.

/// The functions the harness calls from JavaScript.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub mod browser;
