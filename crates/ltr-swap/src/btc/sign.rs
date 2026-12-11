//! ECDSA signatures for segwit inputs: RFC 6979 nonces, low S (BIP146 `LOW_S`), strict DER,
//! the `SIGHASH_ALL` byte appended.

use k256::SecretKey;
use k256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use k256::ecdsa::{Signature, SigningKey, VerifyingKey};

use crate::btc::sighash::SIGHASH_ALL;

/// A DER signature of the 32-byte `digest` with low S, followed by the `SIGHASH_ALL` byte.
pub fn sign_low_s(key: &SecretKey, digest: &[u8; 32]) -> Vec<u8> {
    let signing = SigningKey::from(key);
    // RFC 6979 signing of a 32-byte prehash cannot fail for a valid key.
    let sig: Signature = match signing.sign_prehash(digest) {
        Ok(s) => s,
        Err(_) => unreachable!("RFC 6979 signing of a 32-byte digest"),
    };
    let mut out = sig.normalize_s().to_der().to_bytes().into_vec();
    out.push(u8::try_from(SIGHASH_ALL).unwrap_or(1));
    out
}

/// Whether `sig` (DER plus a sighash byte) is a valid low-S `SIGHASH_ALL` signature of `digest`
/// by the compressed key `pk`.
pub fn verify(pk: &[u8; 33], digest: &[u8; 32], sig: &[u8]) -> bool {
    let Some((&hash_type, der)) = sig.split_last() else {
        return false;
    };
    if u32::from(hash_type) != SIGHASH_ALL || !is_low_s(sig) {
        return false;
    }
    let Ok(sig) = Signature::from_der(der) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_sec1_bytes(pk) else {
        return false;
    };
    vk.verify_prehash(digest, &sig).is_ok()
}

/// Whether the DER signature in `sig` (sighash byte included) has a low S.
pub fn is_low_s(sig: &[u8]) -> bool {
    let Some((_, der)) = sig.split_last() else {
        return false;
    };
    Signature::from_der(der).is_ok_and(|s| s.normalize_s() == s)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::bip32::compressed_public_key;

    fn key(b: u8) -> SecretKey {
        SecretKey::from_slice(&[b; 32]).unwrap()
    }

    #[test]
    fn signatures_are_low_s_der() {
        for i in 1..40u8 {
            let k = key(i);
            let digest = [i.wrapping_mul(7); 32];
            let sig = sign_low_s(&k, &digest);
            assert_eq!(*sig.last().unwrap(), 0x01);
            assert_eq!(sig[0], 0x30, "DER sequence");
            assert!(is_low_s(&sig));
            assert!(verify(&compressed_public_key(&k), &digest, &sig));
            assert!(!verify(&compressed_public_key(&key(i + 1)), &digest, &sig));
        }
    }

    #[test]
    fn rfc6979_deterministic() {
        let k = key(5);
        assert_eq!(sign_low_s(&k, &[9; 32]), sign_low_s(&k, &[9; 32]));
        assert_ne!(sign_low_s(&k, &[9; 32]), sign_low_s(&k, &[8; 32]));
    }

    #[test]
    fn wrong_sighash_byte_fails() {
        let k = key(3);
        let mut sig = sign_low_s(&k, &[1; 32]);
        *sig.last_mut().unwrap() = 0x81;
        assert!(!verify(&compressed_public_key(&k), &[1; 32], &sig));
    }
}
