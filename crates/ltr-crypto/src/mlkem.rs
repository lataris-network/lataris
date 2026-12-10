//! ML-KEM-768 (FIPS 203) key encapsulation for the encrypted P2P transport (SPEC [P2P-12], ADR 0009).
//!
//! The `ml-kem` crate's types stay inside this module. Every random input is a byte string the
//! caller supplies (drawn from the operating system in production), so the whole handshake can be
//! replayed from fixed seeds in tests and checked against the NIST ACVP vectors.

use ml_kem::array::Array;
use ml_kem::kem::Decapsulate;
use ml_kem::{B32, DecapsulationKey768, EncapsulationKey768, Seed};
use zeroize::Zeroizing;

/// Encoded encapsulation key length (FIPS 203 Table 3, ML-KEM-768).
pub const ENCAPSULATION_KEY_LEN: usize = 1184;
/// Ciphertext length (FIPS 203 Table 3, ML-KEM-768).
pub const CIPHERTEXT_LEN: usize = 1088;
/// Shared secret length.
pub const SHARED_SECRET_LEN: usize = 32;
/// Key-generation seed `d ‖ z` length.
pub const SEED_LEN: usize = 64;

/// Errors from ML-KEM.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MlKemError {
    /// The encapsulation key fails the FIPS 203 §7.2 input check (a coefficient is not reduced
    /// modulo q, or the length is wrong).
    #[error("invalid ML-KEM-768 encapsulation key")]
    InvalidEncapsulationKey,
    /// The ciphertext is not exactly 1,088 bytes.
    #[error("ML-KEM-768 ciphertext must be 1,088 bytes")]
    CiphertextLength,
}

/// A decapsulation key, kept as the FIPS 203 seed it was generated from; wiped on drop.
pub struct DecapsulationKey {
    key: DecapsulationKey768,
    encapsulation_key: Box<[u8; ENCAPSULATION_KEY_LEN]>,
}

impl DecapsulationKey {
    /// `ML-KEM.KeyGen_internal(d, z)` with `seed = d ‖ z` (FIPS 203 Algorithm 16).
    pub fn from_seed(seed: &[u8; SEED_LEN]) -> Self {
        let key = DecapsulationKey768::from_seed(Seed::from(*seed));
        let mut ek = Box::new([0u8; ENCAPSULATION_KEY_LEN]);
        ek.copy_from_slice(&ml_kem::kem::KeyExport::to_bytes(key.encapsulation_key()));
        Self {
            key,
            encapsulation_key: ek,
        }
    }

    /// The encoded encapsulation key to send to the other side.
    pub fn encapsulation_key(&self) -> &[u8; ENCAPSULATION_KEY_LEN] {
        &self.encapsulation_key
    }

    /// `ML-KEM.Decaps`: never fails on a well-sized ciphertext. A ciphertext that was not made
    /// for this key gives an unrelated pseudorandom secret (implicit rejection), so the
    /// mismatch shows only when the derived keys fail to authenticate.
    pub fn decapsulate(
        &self,
        ciphertext: &[u8],
    ) -> Result<Zeroizing<[u8; SHARED_SECRET_LEN]>, MlKemError> {
        let ct = Array::try_from(ciphertext).map_err(|_| MlKemError::CiphertextLength)?;
        let k = self.key.decapsulate(&ct);
        Ok(Zeroizing::new(k.into()))
    }
}

/// `ML-KEM.Encaps_internal(ek, m)` (FIPS 203 Algorithm 17) after the §7.2 input check on `ek`.
/// `m` must be 32 fresh uniformly random bytes; it is a parameter so vectors can fix it.
pub fn encapsulate(
    encapsulation_key: &[u8],
    m: &[u8; 32],
) -> Result<([u8; CIPHERTEXT_LEN], Zeroizing<[u8; SHARED_SECRET_LEN]>), MlKemError> {
    let bytes =
        Array::try_from(encapsulation_key).map_err(|_| MlKemError::InvalidEncapsulationKey)?;
    let ek = EncapsulationKey768::new(&bytes).map_err(|_| MlKemError::InvalidEncapsulationKey)?;
    let (ct, k) = ek.encapsulate_deterministic(&B32::from(*m));
    let mut out = [0u8; CIPHERTEXT_LEN];
    out.copy_from_slice(&ct);
    Ok((out, Zeroizing::new(k.into())))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use serde::Deserialize;

    // ---------- NIST ACVP vectors (testdata/acvp/ml-kem-768.json) ----------

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Acvp {
        key_gen: Vec<KeyGen>,
        encapsulation: Vec<Encaps>,
        decapsulation: Vec<Decaps>,
        encapsulation_key_check: Vec<EkCheck>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct KeyGen {
        tc_id: u32,
        d: String,
        z: String,
        ek: String,
        dk: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Encaps {
        tc_id: u32,
        ek: String,
        m: String,
        c: String,
        k: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Decaps {
        tc_id: u32,
        dk: String,
        c: String,
        k: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct EkCheck {
        tc_id: u32,
        ek: String,
        test_passed: bool,
    }

    fn acvp() -> Acvp {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/acvp/ml-kem-768.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("parse")
    }

    fn unhex(s: &str) -> Vec<u8> {
        hex::decode(s).expect("hex")
    }

    #[test]
    fn acvp_keygen() {
        // covers: [P2P-12]
        let v = acvp();
        assert_eq!(v.key_gen.len(), 25);
        for t in &v.key_gen {
            let mut seed = [0u8; SEED_LEN];
            seed[..32].copy_from_slice(&unhex(&t.d));
            seed[32..].copy_from_slice(&unhex(&t.z));
            let dk = DecapsulationKey::from_seed(&seed);
            assert_eq!(
                dk.encapsulation_key().as_slice(),
                unhex(&t.ek),
                "tcId {}",
                t.tc_id
            );
            #[allow(deprecated)]
            let expanded = ml_kem::ExpandedKeyEncoding::to_expanded_bytes(&dk.key);
            assert_eq!(expanded.as_slice(), unhex(&t.dk), "tcId {}", t.tc_id);
        }
    }

    #[test]
    fn acvp_encapsulation() {
        // covers: [P2P-12]
        let v = acvp();
        assert_eq!(v.encapsulation.len(), 25);
        for t in &v.encapsulation {
            let m: [u8; 32] = unhex(&t.m).try_into().unwrap();
            let (c, k) = encapsulate(&unhex(&t.ek), &m).expect("valid key");
            assert_eq!(c.as_slice(), unhex(&t.c), "tcId {}", t.tc_id);
            assert_eq!(k.as_slice(), unhex(&t.k), "tcId {}", t.tc_id);
        }
    }

    #[test]
    fn acvp_decapsulation_including_implicit_rejection() {
        // covers: [P2P-12]
        let v = acvp();
        assert_eq!(v.decapsulation.len(), 10);
        for t in &v.decapsulation {
            #[allow(deprecated)]
            let key = <DecapsulationKey768 as ml_kem::ExpandedKeyEncoding>::from_expanded_bytes(
                &Array::try_from(&unhex(&t.dk)[..]).expect("dk length"),
            )
            .expect("valid dk");
            let k = key.decapsulate(&Array::try_from(&unhex(&t.c)[..]).expect("ct length"));
            assert_eq!(k.as_slice(), unhex(&t.k), "tcId {}", t.tc_id);
        }
    }

    #[test]
    fn acvp_encapsulation_key_check() {
        // covers: [P2P-12]
        let v = acvp();
        assert_eq!(v.encapsulation_key_check.len(), 10);
        let mut refused = 0;
        for t in &v.encapsulation_key_check {
            let r = encapsulate(&unhex(&t.ek), &[0; 32]);
            assert_eq!(r.is_ok(), t.test_passed, "tcId {}", t.tc_id);
            refused += usize::from(!t.test_passed);
        }
        assert!(refused > 0, "the set includes keys that must be refused");
        assert_eq!(
            encapsulate(&[0; 100], &[0; 32]).unwrap_err(),
            MlKemError::InvalidEncapsulationKey
        );
    }

    #[test]
    fn round_trip_and_wrong_ciphertexts() {
        let dk = DecapsulationKey::from_seed(&[7; SEED_LEN]);
        let (c, k) = encapsulate(dk.encapsulation_key(), &[9; 32]).unwrap();
        assert_eq!(*dk.decapsulate(&c).unwrap(), *k);
        let mut bad = c;
        bad[0] ^= 1;
        assert_ne!(*dk.decapsulate(&bad).unwrap(), *k, "implicit rejection");
        assert_eq!(
            dk.decapsulate(&c[1..]).unwrap_err(),
            MlKemError::CiphertextLength
        );
    }
}
