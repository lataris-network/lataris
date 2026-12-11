//! ML-DSA-65 (FIPS 204) keys, signing and verification (SPEC [SIG-2]–[SIG-4], ADR 0002).
//!
//! The `ml-dsa` crate's types never leave this module, so the backend can be swapped without
//! touching consensus code. Keys and signatures are held as their exact FIPS 204 encodings;
//! length is enforced by the type, so there is no "almost valid" encoding.

use std::fmt;

use ml_dsa::{EncodedVerifyingKey, MlDsa65, Signature as MlSignature, SigningKey, VerifyingKey};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Encoded ML-DSA-65 public key length (FIPS 204 Table 2).
pub const PUBLIC_KEY_LEN: usize = 1952;
/// Encoded ML-DSA-65 signature length (FIPS 204 Table 2).
pub const SIGNATURE_LEN: usize = 3309;
/// Key-generation seed ξ length.
pub const SEED_LEN: usize = 32;
/// FIPS 204 limits the context string to 255 bytes.
pub const MAX_CONTEXT_LEN: usize = 255;
/// The context string for transaction signatures ([SIG-2]).
pub const TX_SIGNING_CONTEXT: &[u8] = b"LATARIS/tx/v1";
/// The context string for policy-tree signatures ([PT-SIG]): never valid as a transaction
/// ([SIG-2]) or message ([WAL-11]) signature, or the reverse.
pub const TREE_SIGNING_CONTEXT: &[u8] = b"LATARIS/tree/v1";

/// Errors from key handling and signing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MlDsaError {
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
    /// The signing algorithm reported a failure.
    #[error("signing failed")]
    Signing,
}

/// An encoded ML-DSA-65 public key (exactly 1,952 bytes).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PublicKey(Box<[u8; PUBLIC_KEY_LEN]>);

impl PublicKey {
    /// Parse an encoded public key. Only the length is checked here: FIPS 204 `pkDecode`
    /// accepts every byte string of the right length.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, MlDsaError> {
        let arr = <[u8; PUBLIC_KEY_LEN]>::try_from(bytes).map_err(|_| MlDsaError::Length {
            expected: PUBLIC_KEY_LEN,
            actual: bytes.len(),
        })?;
        Ok(Self(Box::new(arr)))
    }

    /// The encoded bytes.
    pub fn as_bytes(&self) -> &[u8; PUBLIC_KEY_LEN] {
        &self.0
    }

    fn decode(&self) -> VerifyingKey<MlDsa65> {
        let enc: &EncodedVerifyingKey<MlDsa65> = (&self.0[..])
            .try_into()
            .unwrap_or_else(|_| unreachable!("PublicKey holds exactly PUBLIC_KEY_LEN bytes"));
        VerifyingKey::decode(enc)
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let head = self.0.get(..8).map_or_else(String::new, hex::encode);
        write!(f, "PublicKey({head}…)")
    }
}

/// An encoded ML-DSA-65 signature (exactly 3,309 bytes).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Signature(Box<[u8; SIGNATURE_LEN]>);

impl Signature {
    /// Wrap an encoded signature. Only the length is checked; malformed hints or out-of-range
    /// coefficients make [`verify`] return `false` ([SIG-4]).
    pub fn from_slice(bytes: &[u8]) -> Result<Self, MlDsaError> {
        let arr = <[u8; SIGNATURE_LEN]>::try_from(bytes).map_err(|_| MlDsaError::Length {
            expected: SIGNATURE_LEN,
            actual: bytes.len(),
        })?;
        Ok(Self(Box::new(arr)))
    }

    /// The encoded bytes.
    pub fn as_bytes(&self) -> &[u8; SIGNATURE_LEN] {
        &self.0
    }

    fn from_backend(sig: &MlSignature<MlDsa65>) -> Self {
        let enc = sig.encode();
        let arr = <[u8; SIGNATURE_LEN]>::try_from(enc.as_slice())
            .unwrap_or_else(|_| unreachable!("ML-DSA-65 signatures are SIGNATURE_LEN bytes"));
        Self(Box::new(arr))
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let head = self.0.get(..8).map_or_else(String::new, hex::encode);
        write!(f, "Signature({head}…)")
    }
}

/// An ML-DSA-65 secret key, kept as its 32-byte seed ξ plus the expanded key.
/// Both are wiped from memory on drop.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct SecretKey {
    seed: [u8; SEED_LEN],
    #[zeroize(skip)] // SigningKey zeroizes itself on drop (ml-dsa `zeroize` feature).
    inner: Box<SigningKey<MlDsa65>>,
}

impl SecretKey {
    /// Deterministic key generation from a seed ξ (FIPS 204 `ML-DSA.KeyGen_internal`).
    /// The wallet derives seeds from a mnemonic (ADR 0008).
    pub fn from_seed(seed: &[u8; SEED_LEN]) -> Self {
        let inner = Box::new(SigningKey::<MlDsa65>::from_seed(&(*seed).into()));
        Self { seed: *seed, inner }
    }

    /// Generate a fresh key from the operating system's randomness.
    pub fn generate() -> Result<Self, MlDsaError> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        getrandom::fill(seed.as_mut()).map_err(|_| MlDsaError::Randomness)?;
        Ok(Self::from_seed(&seed))
    }

    /// The seed ξ this key was generated from (secret).
    pub fn seed(&self) -> &[u8; SEED_LEN] {
        &self.seed
    }

    /// The matching public key.
    pub fn public_key(&self) -> PublicKey {
        let enc = self.inner.expanded_key().verifying_key().encode();
        let arr = <[u8; PUBLIC_KEY_LEN]>::try_from(enc.as_slice())
            .unwrap_or_else(|_| unreachable!("ML-DSA-65 public keys are PUBLIC_KEY_LEN bytes"));
        PublicKey(Box::new(arr))
    }

    /// Hedged (randomized) ML-DSA.Sign with a context string. This is the default ([SIG-2]).
    pub fn sign(&self, message: &[u8], context: &[u8]) -> Result<Signature, MlDsaError> {
        check_context(context)?;
        let sig = self
            .inner
            .expanded_key()
            .sign_randomized(message, context, &mut getrandom::SysRng)
            .map_err(|_| MlDsaError::Signing)?;
        Ok(Signature::from_backend(&sig))
    }

    /// Deterministic ML-DSA.Sign (`rnd = 0³²`). Reproducible output, for tests and vectors.
    pub fn sign_deterministic(
        &self,
        message: &[u8],
        context: &[u8],
    ) -> Result<Signature, MlDsaError> {
        check_context(context)?;
        let sig = self
            .inner
            .expanded_key()
            .sign_deterministic(message, context)
            .map_err(|_| MlDsaError::Signing)?;
        Ok(Signature::from_backend(&sig))
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(<redacted>)")
    }
}

fn check_context(context: &[u8]) -> Result<(), MlDsaError> {
    if context.len() > MAX_CONTEXT_LEN {
        Err(MlDsaError::ContextTooLong)
    } else {
        Ok(())
    }
}

/// ML-DSA.Verify (pure mode) with a context string. Returns `false` for any invalid signature,
/// including malformed encodings and over-long contexts ([SIG-4]).
pub fn verify(public_key: &PublicKey, message: &[u8], context: &[u8], sig: &Signature) -> bool {
    if context.len() > MAX_CONTEXT_LEN {
        return false;
    }
    let Ok(sig) = MlSignature::<MlDsa65>::try_from(&sig.0[..]) else {
        return false;
    };
    public_key
        .decode()
        .verify_with_context(message, context, &sig)
}

#[cfg(test)]
#[allow(deprecated)] // ExpandedSigningKey::{from,to}_expanded: needed to check NIST's expanded keys.
mod tests {
    use super::*;
    use fips204::traits::{KeyGen as _, SerDes as _, Signer as _, Verifier as _};
    use ml_dsa::{B32, ExpandedSigningKey, ExpandedSigningKeyBytes};
    use proptest::prelude::*;
    use serde::Deserialize;

    // ---------- NIST ACVP vectors (testdata/acvp/ml-dsa-65.json) ----------

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Acvp {
        key_gen: Vec<KeyGen>,
        sig_gen: Vec<SigGen>,
        sig_ver: Vec<SigVer>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct KeyGen {
        tc_id: u32,
        seed: String,
        pk: String,
        sk: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SigGen {
        tc_id: u32,
        interface: String,
        rnd: String,
        message: String,
        context: Option<String>,
        pk: String,
        sk: String,
        signature: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SigVer {
        tc_id: u32,
        interface: String,
        message: String,
        context: Option<String>,
        pk: String,
        signature: String,
        test_passed: bool,
        reason: Option<String>,
    }

    fn acvp() -> Acvp {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/acvp/ml-dsa-65.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("read ACVP vectors"))
            .expect("parse ACVP vectors")
    }

    fn unhex(s: &str) -> Vec<u8> {
        hex::decode(s).expect("hex")
    }

    /// FIPS 204 Algorithm 2 line 10: M' = 0 ‖ |ctx| ‖ ctx ‖ M (pure, external interface).
    fn external_prefix(ctx: &[u8]) -> [u8; 2] {
        [0, u8::try_from(ctx.len()).expect("ctx ≤ 255")]
    }

    #[test]
    fn acvp_keygen() {
        let v = acvp();
        assert_eq!(v.key_gen.len(), 25);
        for t in &v.key_gen {
            let seed: [u8; 32] = unhex(&t.seed).try_into().expect("32-byte seed");
            let sk = SecretKey::from_seed(&seed);
            assert_eq!(
                sk.public_key().as_bytes()[..],
                unhex(&t.pk)[..],
                "tc {}",
                t.tc_id
            );
            let expanded = ExpandedSigningKey::<MlDsa65>::from_seed(&seed.into()).to_expanded();
            assert_eq!(expanded.as_slice(), &unhex(&t.sk)[..], "tc {}", t.tc_id);
            // Second implementation: fips204.
            let (pk2, sk2) = fips204::ml_dsa_65::KG::keygen_from_seed(&seed);
            assert_eq!(
                pk2.into_bytes()[..],
                unhex(&t.pk)[..],
                "fips204 tc {}",
                t.tc_id
            );
            assert_eq!(
                sk2.into_bytes()[..],
                unhex(&t.sk)[..],
                "fips204 tc {}",
                t.tc_id
            );
        }
    }

    #[test]
    fn acvp_siggen() {
        let v = acvp();
        assert_eq!(v.sig_gen.len(), 60);
        for t in &v.sig_gen {
            let sk_bytes =
                ExpandedSigningKeyBytes::<MlDsa65>::try_from(&unhex(&t.sk)[..]).expect("sk length");
            let sk = ExpandedSigningKey::<MlDsa65>::from_expanded(&sk_bytes);
            let rnd = B32::try_from(&unhex(&t.rnd)[..]).expect("rnd length");
            let msg = unhex(&t.message);
            let sig = match t.interface.as_str() {
                "internal" => sk.sign_internal(&[&msg], &rnd),
                "external" => {
                    let ctx = unhex(t.context.as_deref().expect("context"));
                    sk.sign_internal(&[&external_prefix(&ctx), &ctx, &msg], &rnd)
                }
                other => panic!("unknown interface {other}"),
            };
            assert_eq!(
                sig.encode().as_slice(),
                &unhex(&t.signature)[..],
                "tc {}",
                t.tc_id
            );

            // Our public API, external interface, verifies NIST's signature.
            if t.interface == "external" {
                let ctx = unhex(t.context.as_deref().expect("context"));
                let pk = PublicKey::from_slice(&unhex(&t.pk)).expect("pk");
                let s = Signature::from_slice(&unhex(&t.signature)).expect("sig");
                assert!(verify(&pk, &msg, &ctx, &s), "tc {}", t.tc_id);

                // fips204 produces the identical signature from the same sk/rnd/ctx.
                let sk2 = fips204::ml_dsa_65::PrivateKey::try_from_bytes(
                    unhex(&t.sk).try_into().expect("sk len"),
                )
                .expect("fips204 sk");
                let rnd2: [u8; 32] = unhex(&t.rnd).try_into().expect("rnd");
                let sig2 = sk2
                    .try_sign_with_seed(&rnd2, &msg, &ctx)
                    .expect("fips204 sign");
                assert_eq!(sig2[..], unhex(&t.signature)[..], "fips204 tc {}", t.tc_id);
            }
        }
    }

    #[test]
    fn acvp_sigver() {
        let v = acvp();
        assert_eq!(v.sig_ver.len(), 30);
        let mut rejected = 0;
        for t in &v.sig_ver {
            let pk = PublicKey::from_slice(&unhex(&t.pk)).expect("pk");
            let msg = unhex(&t.message);
            let sig_bytes = unhex(&t.signature);
            let ours = match t.interface.as_str() {
                "external" => {
                    let ctx = unhex(t.context.as_deref().expect("context"));
                    let s = Signature::from_slice(&sig_bytes).expect("sig len");
                    let fips = {
                        let pk2 = fips204::ml_dsa_65::PublicKey::try_from_bytes(
                            unhex(&t.pk).try_into().expect("pk len"),
                        )
                        .expect("fips204 pk");
                        let sig2: [u8; SIGNATURE_LEN] = sig_bytes.clone().try_into().expect("len");
                        pk2.verify(&msg, &sig2, &ctx)
                    };
                    let r = verify(&pk, &msg, &ctx, &s);
                    assert_eq!(r, fips, "implementations disagree on tc {}", t.tc_id);
                    r
                }
                "internal" => MlSignature::<MlDsa65>::try_from(&sig_bytes[..])
                    .is_ok_and(|s| pk.decode().verify_internal(&msg, &s)),
                other => panic!("unknown interface {other}"),
            };
            assert_eq!(ours, t.test_passed, "tc {} ({:?})", t.tc_id, t.reason);
            if !t.test_passed {
                rejected += 1;
            }
        }
        assert!(rejected >= 10, "vectors must include invalid signatures");
    }

    // ---------- Behaviour of our API ----------

    #[test]
    fn sign_verify_round_trip_and_context_binding() {
        let sk = SecretKey::from_seed(&[7; 32]);
        let pk = sk.public_key();
        let msg = [0xAB; 32];
        let sig = sk.sign(&msg, TX_SIGNING_CONTEXT).expect("sign");
        assert!(verify(&pk, &msg, TX_SIGNING_CONTEXT, &sig));
        assert!(
            !verify(&pk, &msg, b"LATARIS/tx/v2", &sig),
            "context must bind"
        );
        assert!(
            !verify(&pk, &[0xAC; 32], TX_SIGNING_CONTEXT, &sig),
            "message must bind"
        );
        let other = SecretKey::from_seed(&[8; 32]).public_key();
        assert!(
            !verify(&other, &msg, TX_SIGNING_CONTEXT, &sig),
            "key must bind"
        );
    }

    #[test]
    fn hedged_signatures_differ_deterministic_do_not() {
        let sk = SecretKey::from_seed(&[1; 32]);
        let a = sk.sign(b"m", TX_SIGNING_CONTEXT).expect("sign");
        let b = sk.sign(b"m", TX_SIGNING_CONTEXT).expect("sign");
        assert_ne!(a, b);
        let c = sk
            .sign_deterministic(b"m", TX_SIGNING_CONTEXT)
            .expect("sign");
        let d = sk
            .sign_deterministic(b"m", TX_SIGNING_CONTEXT)
            .expect("sign");
        assert_eq!(c, d);
    }

    #[test]
    fn strict_lengths() {
        assert_eq!(
            PublicKey::from_slice(&[0; PUBLIC_KEY_LEN - 1]),
            Err(MlDsaError::Length {
                expected: PUBLIC_KEY_LEN,
                actual: PUBLIC_KEY_LEN - 1
            })
        );
        assert!(Signature::from_slice(&[0; SIGNATURE_LEN + 1]).is_err());
        let sk = SecretKey::from_seed(&[2; 32]);
        assert_eq!(sk.sign(b"m", &[0; 256]), Err(MlDsaError::ContextTooLong));
        let sig = sk.sign(b"m", b"").expect("sign");
        assert!(!verify(&sk.public_key(), b"m", &[0; 256], &sig));
    }

    #[test]
    fn all_zero_signature_is_rejected() {
        let pk = SecretKey::from_seed(&[3; 32]).public_key();
        let zero = Signature::from_slice(&[0; SIGNATURE_LEN]).expect("len");
        assert!(!verify(&pk, b"m", TX_SIGNING_CONTEXT, &zero));
        let ones = Signature::from_slice(&[0xFF; SIGNATURE_LEN]).expect("len");
        assert!(!verify(&pk, b"m", TX_SIGNING_CONTEXT, &ones));
    }

    #[test]
    fn debug_never_prints_secrets() {
        let sk = SecretKey::from_seed(&[0x5A; 32]);
        assert_eq!(format!("{sk:?}"), "SecretKey(<redacted>)");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// Differential test: both implementations agree on every (possibly corrupted) signature.
        #[test]
        fn implementations_agree(seed in any::<[u8; 32]>(), msg in any::<[u8; 32]>(),
                                 flips in proptest::collection::vec((0..SIGNATURE_LEN, 0u8..8), 0..3)) {
            let sk = SecretKey::from_seed(&seed);
            let pk = sk.public_key();
            let sig = sk.sign_deterministic(&msg, TX_SIGNING_CONTEXT).expect("sign");

            let (pk2, sk2) = fips204::ml_dsa_65::KG::keygen_from_seed(&seed);
            prop_assert_eq!(&pk2.clone().into_bytes()[..], &pk.as_bytes()[..]);
            let sig2 = sk2.try_sign_with_seed(&[0; 32], &msg, TX_SIGNING_CONTEXT).expect("sign");
            prop_assert_eq!(&sig2[..], &sig.as_bytes()[..], "deterministic signatures must match");

            let mut bytes = *sig.as_bytes();
            for (pos, bit) in flips {
                bytes[pos] ^= 1 << bit;
            }
            let ours = verify(&pk, &msg, TX_SIGNING_CONTEXT, &Signature::from_slice(&bytes).expect("len"));
            let theirs = pk2.verify(&msg, &bytes, TX_SIGNING_CONTEXT);
            prop_assert_eq!(ours, theirs);
        }
    }
}
