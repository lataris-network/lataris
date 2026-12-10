//! SLH-DSA-SHA2-128s (FIPS 205) keys, signing and verification (SPEC [SIG-5], ADR 0016).
//!
//! The hash-based half of P2SLH and hybrid outputs ([LOCK-6], [LOCK-7]). Its security rests on
//! SHA-256 alone, unlike ML-DSA's lattice assumptions. As in [`crate::mldsa`], the backend
//! crate's types never leave this module, keys and signatures are held as their exact FIPS 205
//! encodings, and the length is enforced by the type.
//!
//! The backend is the `RustCrypto` project's `slh-dsa`, which states that it has never been
//! independently audited (ADR 0016).

use std::fmt;

use slh_dsa::{Sha2_128s, Signature as SlhBackendSignature, SigningKey, VerifyingKey};
use zeroize::Zeroizing;

/// Encoded SLH-DSA-SHA2-128s public key length: `PK.seed ‖ PK.root` (FIPS 205 Table 2).
pub const SLH_PUBLIC_KEY_LEN: usize = 32;
/// Encoded SLH-DSA-SHA2-128s signature length (FIPS 205 Table 2).
pub const SLH_SIGNATURE_LEN: usize = 7_856;
/// Length of each of the three key-generation seeds `SK.seed`, `SK.prf` and `PK.seed` (n = 16).
pub const SLH_SEED_LEN: usize = 16;
/// FIPS 205 limits the context string to 255 bytes.
const MAX_CONTEXT_LEN: usize = 255;

/// Errors from SLH-DSA key handling and signing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SlhDsaError {
    /// Input was not the exact encoded length.
    #[error("expected {expected} bytes, got {actual}")]
    Length {
        /// Required length.
        expected: usize,
        /// Length provided.
        actual: usize,
    },
    /// Context strings are at most 255 bytes.
    #[error("context string longer than 255 bytes")]
    ContextTooLong,
    /// The operating system's random number generator failed.
    #[error("system randomness unavailable")]
    Randomness,
}

/// An encoded SLH-DSA-SHA2-128s public key (exactly 32 bytes).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlhPublicKey([u8; SLH_PUBLIC_KEY_LEN]);

impl SlhPublicKey {
    /// Parse an encoded public key. FIPS 205 accepts every byte string of the right length.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, SlhDsaError> {
        <[u8; SLH_PUBLIC_KEY_LEN]>::try_from(bytes)
            .map(Self)
            .map_err(|_| SlhDsaError::Length {
                expected: SLH_PUBLIC_KEY_LEN,
                actual: bytes.len(),
            })
    }

    /// The encoded bytes.
    pub const fn as_bytes(&self) -> &[u8; SLH_PUBLIC_KEY_LEN] {
        &self.0
    }

    fn decode(&self) -> VerifyingKey<Sha2_128s> {
        VerifyingKey::try_from(&self.0[..])
            .unwrap_or_else(|_| unreachable!("SlhPublicKey holds exactly SLH_PUBLIC_KEY_LEN bytes"))
    }
}

impl fmt::Debug for SlhPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SlhPublicKey({})", hex::encode(self.0))
    }
}

/// An encoded SLH-DSA-SHA2-128s signature (exactly 7,856 bytes).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SlhSignature(Box<[u8; SLH_SIGNATURE_LEN]>);

impl SlhSignature {
    /// Wrap an encoded signature. Only the length is checked: FIPS 205 gives every byte string
    /// of this length a meaning, and [`slh_verify`] decides ([SIG-5]).
    pub fn from_slice(bytes: &[u8]) -> Result<Self, SlhDsaError> {
        let arr = <[u8; SLH_SIGNATURE_LEN]>::try_from(bytes).map_err(|_| SlhDsaError::Length {
            expected: SLH_SIGNATURE_LEN,
            actual: bytes.len(),
        })?;
        Ok(Self(Box::new(arr)))
    }

    /// The encoded bytes.
    pub fn as_bytes(&self) -> &[u8; SLH_SIGNATURE_LEN] {
        &self.0
    }

    fn from_backend(sig: &SlhBackendSignature<Sha2_128s>) -> Self {
        let enc = sig.to_vec();
        let arr = <[u8; SLH_SIGNATURE_LEN]>::try_from(enc.as_slice())
            .unwrap_or_else(|_| unreachable!("SLH-DSA-SHA2-128s signatures are 7,856 bytes"));
        Self(Box::new(arr))
    }
}

impl fmt::Debug for SlhSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let head = self.0.get(..8).map_or_else(String::new, hex::encode);
        write!(f, "SlhSignature({head}…)")
    }
}

/// An SLH-DSA-SHA2-128s secret key. The backend wipes `SK.seed` and `SK.prf` on drop (its
/// `zeroize` feature).
pub struct SlhSecretKey {
    inner: Box<SigningKey<Sha2_128s>>,
}

impl SlhSecretKey {
    /// Deterministic key generation from the three seeds (FIPS 205 `slh_keygen_internal`).
    pub fn from_seeds(
        sk_seed: &[u8; SLH_SEED_LEN],
        sk_prf: &[u8; SLH_SEED_LEN],
        pk_seed: &[u8; SLH_SEED_LEN],
    ) -> Self {
        Self {
            inner: Box::new(SigningKey::slh_keygen_internal(sk_seed, sk_prf, pk_seed)),
        }
    }

    /// Key generation from a derivation node (ADR 0016): `node` is the 64-byte `k ‖ c` of the
    /// leaf of a [WAL-2]-style hardened path with purpose 205'. `SK.seed = k[0..16]`,
    /// `SK.prf = k[16..32]` and `PK.seed = c[0..16]`. Both secret seeds come from `k`; `PK.seed`
    /// is published in the public key anyway.
    pub fn from_node(node: &[u8; 64]) -> Self {
        let (k, c) = node.split_at(32);
        let seed = |s: &[u8], at: usize| -> Zeroizing<[u8; SLH_SEED_LEN]> {
            let mut out = Zeroizing::new([0u8; SLH_SEED_LEN]);
            if let Some(src) = s.get(at..at + SLH_SEED_LEN) {
                out.copy_from_slice(src);
            }
            out
        };
        Self::from_seeds(&seed(k, 0), &seed(k, SLH_SEED_LEN), &seed(c, 0))
    }

    /// Generate a fresh key from the operating system's randomness.
    pub fn generate() -> Result<Self, SlhDsaError> {
        let mut sk_seed = Zeroizing::new([0u8; SLH_SEED_LEN]);
        let mut sk_prf = Zeroizing::new([0u8; SLH_SEED_LEN]);
        let mut pk_seed = [0u8; SLH_SEED_LEN];
        for seed in [sk_seed.as_mut(), sk_prf.as_mut(), &mut pk_seed[..]] {
            getrandom::fill(seed).map_err(|_| SlhDsaError::Randomness)?;
        }
        Ok(Self::from_seeds(&sk_seed, &sk_prf, &pk_seed))
    }

    /// The matching public key.
    pub fn public_key(&self) -> SlhPublicKey {
        let enc = self.inner.as_ref().as_ref().to_bytes();
        let arr = <[u8; SLH_PUBLIC_KEY_LEN]>::try_from(enc.as_slice())
            .unwrap_or_else(|_| unreachable!("SLH-DSA-SHA2-128s public keys are 32 bytes"));
        SlhPublicKey(arr)
    }

    /// Hedged SLH-DSA.Sign (pure mode) with a context string: `opt_rand` is fresh randomness.
    /// This is the default ([SIG-5]).
    pub fn sign(&self, message: &[u8], context: &[u8]) -> Result<SlhSignature, SlhDsaError> {
        check_context(context)?;
        let mut opt_rand = Zeroizing::new([0u8; SLH_SEED_LEN]);
        getrandom::fill(opt_rand.as_mut()).map_err(|_| SlhDsaError::Randomness)?;
        self.sign_with(message, context, Some(&opt_rand[..]))
    }

    /// Deterministic SLH-DSA.Sign (`opt_rand = PK.seed`, FIPS 205 §10.2). Reproducible output, for
    /// tests and vectors.
    pub fn sign_deterministic(
        &self,
        message: &[u8],
        context: &[u8],
    ) -> Result<SlhSignature, SlhDsaError> {
        check_context(context)?;
        self.sign_with(message, context, None)
    }

    fn sign_with(
        &self,
        message: &[u8],
        context: &[u8],
        opt_rand: Option<&[u8]>,
    ) -> Result<SlhSignature, SlhDsaError> {
        let sig = self
            .inner
            .try_sign_with_context(message, context, opt_rand)
            .map_err(|_| SlhDsaError::ContextTooLong)?;
        Ok(SlhSignature::from_backend(&sig))
    }
}

impl fmt::Debug for SlhSecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SlhSecretKey(<redacted>)")
    }
}

fn check_context(context: &[u8]) -> Result<(), SlhDsaError> {
    if context.len() > MAX_CONTEXT_LEN {
        Err(SlhDsaError::ContextTooLong)
    } else {
        Ok(())
    }
}

/// SLH-DSA.Verify (pure mode, FIPS 205 Algorithm 24) with a context string. Returns `false` for
/// any invalid signature and for an over-long context ([SIG-5]).
pub fn slh_verify(
    public_key: &SlhPublicKey,
    message: &[u8],
    context: &[u8],
    sig: &SlhSignature,
) -> bool {
    if context.len() > MAX_CONTEXT_LEN {
        return false;
    }
    let Ok(sig) = SlhBackendSignature::<Sha2_128s>::try_from(&sig.0[..]) else {
        return false;
    };
    public_key
        .decode()
        .try_verify_with_context(message, context, &sig)
        .is_ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::TX_SIGNING_CONTEXT;
    use fips205::slh_dsa_sha2_128s as reference;
    use fips205::traits::{SerDes as _, Signer as _, Verifier as _};
    use proptest::prelude::*;
    use serde::Deserialize;

    fn key(i: u8) -> SlhSecretKey {
        SlhSecretKey::from_seeds(&[i; 16], &[i ^ 0x55; 16], &[i ^ 0xAA; 16])
    }

    #[test]
    fn sizes_are_fips_205_table_2() {
        // covers: [SIG-5]
        let sk = key(1);
        let sig = sk.sign(b"msg", TX_SIGNING_CONTEXT).unwrap();
        assert_eq!(sk.public_key().as_bytes().len(), 32);
        assert_eq!(sig.as_bytes().len(), 7_856);
        assert!(SlhPublicKey::from_slice(&[0; 31]).is_err());
        assert!(SlhPublicKey::from_slice(&[0; 33]).is_err());
        assert_eq!(
            SlhSignature::from_slice(&[0; 7_855]),
            Err(SlhDsaError::Length {
                expected: 7_856,
                actual: 7_855
            })
        );
        assert!(SlhSignature::from_slice(&[0; 7_857]).is_err());
    }

    #[test]
    fn sign_verify_and_reject() {
        // covers: [SIG-5]
        let sk = key(2);
        let pk = sk.public_key();
        let sig = sk.sign(b"message", TX_SIGNING_CONTEXT).unwrap();
        assert!(slh_verify(&pk, b"message", TX_SIGNING_CONTEXT, &sig));
        // Wrong message, wrong context, no context, wrong key: all rejected.
        assert!(!slh_verify(&pk, b"messagf", TX_SIGNING_CONTEXT, &sig));
        assert!(!slh_verify(&pk, b"message", b"LATARIS/tx/v2", &sig));
        assert!(!slh_verify(&pk, b"message", b"", &sig));
        assert!(!slh_verify(
            &key(3).public_key(),
            b"message",
            TX_SIGNING_CONTEXT,
            &sig
        ));
        // A flipped bit anywhere in the randomizer, the FORS part or the hypertree part.
        for at in [0, 15, 16, 3_000, 7_855] {
            let mut bytes = *sig.as_bytes();
            bytes[at] ^= 1;
            let bad = SlhSignature::from_slice(&bytes).unwrap();
            assert!(
                !slh_verify(&pk, b"message", TX_SIGNING_CONTEXT, &bad),
                "{at}"
            );
        }
        assert!(!slh_verify(&pk, b"message", &[0; 256], &sig));
        assert_eq!(
            sk.sign(b"m", &[0; 256]).unwrap_err(),
            SlhDsaError::ContextTooLong
        );
    }

    #[test]
    fn deterministic_signing_is_reproducible_and_hedged_is_not() {
        let sk = key(4);
        let a = sk.sign_deterministic(b"m", TX_SIGNING_CONTEXT).unwrap();
        let b = sk.sign_deterministic(b"m", TX_SIGNING_CONTEXT).unwrap();
        assert_eq!(a, b);
        let c = sk.sign(b"m", TX_SIGNING_CONTEXT).unwrap();
        assert_ne!(a, c, "hedged signing draws a fresh opt_rand");
        assert!(slh_verify(&sk.public_key(), b"m", TX_SIGNING_CONTEXT, &c));
    }

    #[test]
    fn node_derivation_splits_k_and_c_as_adr_0016_says() {
        let mut node = [0u8; 64];
        for (i, b) in node.iter_mut().enumerate() {
            *b = u8::try_from(i).unwrap();
        }
        let from_node = SlhSecretKey::from_node(&node);
        let mut sk_seed = [0u8; 16];
        let mut sk_prf = [0u8; 16];
        let mut pk_seed = [0u8; 16];
        sk_seed.copy_from_slice(&node[0..16]);
        sk_prf.copy_from_slice(&node[16..32]);
        pk_seed.copy_from_slice(&node[32..48]);
        let from_seeds = SlhSecretKey::from_seeds(&sk_seed, &sk_prf, &pk_seed);
        assert_eq!(from_node.public_key(), from_seeds.public_key());
        // PK.seed is the first half of the public key (FIPS 205 §9.1).
        assert_eq!(&from_node.public_key().as_bytes()[..16], &node[32..48]);
        // The second half of c is unused.
        let mut other = node;
        other[48..].fill(0xFF);
        assert_eq!(
            SlhSecretKey::from_node(&other).public_key(),
            from_node.public_key()
        );
        let a = from_node.sign_deterministic(b"x", b"").unwrap();
        assert_eq!(a, from_seeds.sign_deterministic(b"x", b"").unwrap());
        let fresh = SlhSecretKey::generate().unwrap();
        assert_ne!(fresh.public_key(), from_node.public_key());
    }

    #[test]
    fn debug_never_prints_secrets() {
        assert_eq!(format!("{:?}", key(1)), "SlhSecretKey(<redacted>)");
    }

    // ---------- NIST ACVP vectors (testdata/acvp/slh-dsa-sha2-128s.json) ----------

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Acvp {
        key_gen: Vec<KeyGenCase>,
        sig_gen: Vec<SigGenCase>,
        sig_ver: Vec<SigVerCase>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct KeyGenCase {
        tc_id: u32,
        sk_seed: String,
        sk_prf: String,
        pk_seed: String,
        sk: String,
        pk: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SigGenCase {
        tc_id: u32,
        interface: String,
        deterministic: bool,
        additional_randomness: Option<String>,
        sk: String,
        message: String,
        context: Option<String>,
        signature: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SigVerCase {
        tc_id: u32,
        interface: String,
        message: String,
        context: Option<String>,
        pk: String,
        signature: String,
        test_passed: bool,
    }

    fn acvp() -> Acvp {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/acvp/slh-dsa-sha2-128s.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn h(s: &str) -> Vec<u8> {
        hex::decode(s).unwrap()
    }

    fn seed(s: &str) -> [u8; 16] {
        h(s).try_into().unwrap()
    }

    #[test]
    fn acvp_key_generation() {
        // covers: [SIG-5]
        let v = acvp();
        assert_eq!(v.key_gen.len(), 10);
        for c in &v.key_gen {
            let sk =
                SlhSecretKey::from_seeds(&seed(&c.sk_seed), &seed(&c.sk_prf), &seed(&c.pk_seed));
            assert_eq!(
                sk.public_key().as_bytes().to_vec(),
                h(&c.pk),
                "tcId {}",
                c.tc_id
            );
            assert_eq!(sk.inner.to_bytes().to_vec(), h(&c.sk), "tcId {}", c.tc_id);
        }
    }

    #[test]
    fn acvp_signature_verification() {
        // covers: [SIG-5]
        let v = acvp();
        assert_eq!(v.sig_ver.len(), 28);
        let (mut valid, mut invalid) = (0, 0);
        for c in &v.sig_ver {
            let msg = h(&c.message);
            let sig_bytes = h(&c.signature);
            // A wrong-length signature is invalid before any verification.
            let got = SlhPublicKey::from_slice(&h(&c.pk)).is_ok_and(|pk| {
                SlhSignature::from_slice(&sig_bytes).is_ok_and(|sig| {
                    if c.interface == "external" {
                        let ctx = h(c.context.as_deref().unwrap_or(""));
                        slh_verify(&pk, &msg, &ctx, &sig)
                    } else {
                        let backend =
                            SlhBackendSignature::<Sha2_128s>::try_from(&sig.0[..]).unwrap();
                        pk.decode().slh_verify_internal(&[&msg], &backend).is_ok()
                    }
                })
            });
            assert_eq!(got, c.test_passed, "tcId {}", c.tc_id);
            if got {
                valid += 1;
            } else {
                invalid += 1;
            }
        }
        assert!(
            valid >= 4 && invalid >= 20,
            "{valid} valid, {invalid} invalid"
        );
    }

    #[test]
    fn acvp_signature_generation() {
        // covers: [SIG-5]
        let v = acvp();
        assert_eq!(v.sig_gen.len(), 28);
        // Every expected signature verifies under its key.
        for c in &v.sig_gen {
            // sk = SK.seed ‖ SK.prf ‖ PK.seed ‖ PK.root (64 bytes): pk is its second half.
            let pk = SlhPublicKey::from_slice(&h(&c.sk)[32..]).unwrap();
            let sig = SlhSignature::from_slice(&h(&c.signature)).unwrap();
            let backend = SlhBackendSignature::<Sha2_128s>::try_from(&sig.0[..]).unwrap();
            let msg = h(&c.message);
            let ok = if c.interface == "external" {
                slh_verify(&pk, &msg, &h(c.context.as_deref().unwrap_or("")), &sig)
            } else {
                pk.decode().slh_verify_internal(&[&msg], &backend).is_ok()
            };
            assert!(ok, "tcId {}", c.tc_id);
        }
        // Signing takes about 2 s in the test profile, so one case of each group (interface and
        // determinism) is signed again and compared byte for byte.
        let mut seen = std::collections::HashSet::new();
        for c in &v.sig_gen {
            if !seen.insert((c.interface.clone(), c.deterministic)) {
                continue;
            }
            let sk_bytes = h(&c.sk);
            let inner = SigningKey::<Sha2_128s>::try_from(&sk_bytes[..]).unwrap();
            let sk = SlhSecretKey {
                inner: Box::new(inner),
            };
            let msg = h(&c.message);
            let rand = c.additional_randomness.as_deref().map(h);
            assert_eq!(rand.is_none(), c.deterministic, "tcId {}", c.tc_id);
            let sig = if c.interface == "external" {
                let ctx = h(c.context.as_deref().unwrap_or(""));
                sk.sign_with(&msg, &ctx, rand.as_deref()).unwrap()
            } else {
                SlhSignature::from_backend(&sk.inner.slh_sign_internal(&[&msg], rand.as_deref()))
            };
            assert_eq!(sig.as_bytes().to_vec(), h(&c.signature), "tcId {}", c.tc_id);
        }
        assert_eq!(seen.len(), 4);
    }

    // ---------- differential: a second implementation (the fips205 crate) ----------

    #[test]
    fn agrees_with_a_second_implementation() {
        // covers: [SIG-5]
        for i in 0..3u8 {
            let sk = key(i);
            let pk = sk.public_key();
            let ref_pk = reference::PublicKey::try_from_bytes(*pk.as_bytes()).unwrap();
            let msg = [i; 32];
            let ours = sk.sign(&msg, TX_SIGNING_CONTEXT).unwrap();
            assert!(ref_pk.verify(&msg, ours.as_bytes(), TX_SIGNING_CONTEXT));
            // And the other way round: a key and signature made by the second implementation.
            let (rpk, rsk) = reference::try_keygen().unwrap();
            let rsig = rsk.try_sign(&msg, TX_SIGNING_CONTEXT, true).unwrap();
            let pk2 = SlhPublicKey::from_slice(&rpk.into_bytes()).unwrap();
            let sig2 = SlhSignature::from_slice(&rsig).unwrap();
            assert!(slh_verify(&pk2, &msg, TX_SIGNING_CONTEXT, &sig2));
            assert!(!slh_verify(&pk2, &[i ^ 1; 32], TX_SIGNING_CONTEXT, &sig2));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        /// Random bytes in a valid signature: both implementations reach the same verdict.
        #[test]
        fn mutated_signatures_get_the_same_verdict(at in 0usize..SLH_SIGNATURE_LEN, bit in 0u8..8) {
            // covers: [SIG-5]
            static SIGNED: std::sync::OnceLock<(SlhPublicKey, SlhSignature)> =
                std::sync::OnceLock::new();
            let (pk, sig) = SIGNED.get_or_init(|| {
                let sk = key(9);
                (sk.public_key(), sk.sign_deterministic(b"tx", TX_SIGNING_CONTEXT).unwrap())
            });
            let mut bytes = *sig.as_bytes();
            bytes[at] ^= 1 << bit;
            let mutated = SlhSignature::from_slice(&bytes).unwrap();
            let ours = slh_verify(pk, b"tx", TX_SIGNING_CONTEXT, &mutated);
            let ref_pk = reference::PublicKey::try_from_bytes(*pk.as_bytes()).unwrap();
            prop_assert_eq!(ours, ref_pk.verify(b"tx", &bytes, TX_SIGNING_CONTEXT));
            prop_assert!(!ours);
        }
    }
}
