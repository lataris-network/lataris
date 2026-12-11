//! What the harness calls from JavaScript.

use ltr_crypto::mldsa::{self, SecretKey, TX_SIGNING_CONTEXT};
use ltr_crypto::mlkem::{self, DecapsulationKey};
use ltr_crypto::slhdsa::{SlhSecretKey, slh_verify};
use ltr_primitives::Network;
use ltr_wallet::file::{self, KdfParams, Secrets};
use ltr_wallet::{Mnemonic, WalletError};
use wasm_bindgen::prelude::*;

fn js(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

/// A wallet file for a fixed test mnemonic, sealed under `password` at [`KdfParams::DEFAULT`]
/// (64 MiB, t = 3, p = 1): one Argon2id run.
#[wasm_bindgen]
pub fn seal_default(password: &str) -> Result<Vec<u8>, JsError> {
    let secrets = Secrets::new(Network::Devnet, &Mnemonic::from_entropy(&[7; 32]), "", 0);
    file::seal(&secrets, password, KdfParams::DEFAULT).map_err(js)
}

/// Open a wallet file from [`seal_default`] as an unlock does on the public test network (the
/// floor enforced): `true` for the right password, `false` for a wrong one. One Argon2id run.
#[wasm_bindgen]
pub fn open_default(bytes: &[u8], password: &str) -> Result<bool, JsError> {
    match file::open_checked(bytes, password, true) {
        Ok(_) => Ok(true),
        Err(WalletError::Decrypt) => Ok(false),
        Err(e) => Err(js(e)),
    }
}

/// Sign and verify with ML-DSA-65 (randomized, as the wallet signs) and SLH-DSA-SHA2-128s, and
/// agree on an ML-KEM-768 secret, each from fresh randomness of the browser's source.
#[wasm_bindgen]
pub fn pq_round_trip() -> Result<String, JsError> {
    // A message of the size of a large PSLT's signing input (the hash is what is signed, but the
    // worker's stack and heap see the whole input here).
    let message = vec![0x5a_u8; 64 * 1024];
    let sk = SecretKey::generate().map_err(js)?;
    let sig = sk.sign(&message, TX_SIGNING_CONTEXT).map_err(js)?;
    if !mldsa::verify(&sk.public_key(), &message, TX_SIGNING_CONTEXT, &sig) {
        return Err(js("ML-DSA: own signature refused"));
    }
    let slh = SlhSecretKey::generate().map_err(js)?;
    let slh_sig = slh.sign(&message, b"").map_err(js)?;
    if !slh_verify(&slh.public_key(), &message, b"", &slh_sig) {
        return Err(js("SLH-DSA: own signature refused"));
    }
    let mut seed = [0u8; mlkem::SEED_LEN];
    let mut m = [0u8; 32];
    getrandom::fill(&mut seed).map_err(js)?;
    getrandom::fill(&mut m).map_err(js)?;
    let dk = DecapsulationKey::from_seed(&seed);
    let (ct, sent) = mlkem::encapsulate(dk.encapsulation_key(), &m).map_err(js)?;
    let got = dk.decapsulate(&ct).map_err(js)?;
    if *sent != *got {
        return Err(js("ML-KEM: secrets differ"));
    }
    Ok("ml-dsa-65, slh-dsa-sha2-128s, ml-kem-768: ok".into())
}

/// The wasm instance's linear memory, in 64 KiB pages (it only grows).
#[wasm_bindgen]
pub fn wasm_memory_pages() -> u32 {
    u32::try_from(core::arch::wasm32::memory_size(0)).unwrap_or(u32::MAX)
}

/// The wallet's JSON-RPC methods, as the method bodies shared with `ltr-walletd` name them (built
/// here without the methods that make a wallet in a directory).
#[wasm_bindgen]
pub fn wallet_methods() -> Vec<String> {
    ltr_wallet_api::methods::METHODS
        .iter()
        .map(|m| (*m).to_owned())
        .collect()
}
