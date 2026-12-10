//! ML-DSA-65 public keys and signatures from untrusted bytes (witnesses): strict lengths, no
//! panic, and verification agrees with a second, independent implementation (fips204) on every
//! input, valid or not.
#![no_main]
use ltr_crypto::mldsa::{
    PUBLIC_KEY_LEN, PublicKey, SIGNATURE_LEN, Signature, TX_SIGNING_CONTEXT, verify,
};
use fips204::traits::{SerDes as _, Verifier as _};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = PublicKey::from_slice(data);
    let _ = Signature::from_slice(data);
    if data.len() < PUBLIC_KEY_LEN + SIGNATURE_LEN {
        return;
    }
    let (pk_bytes, rest) = data.split_at(PUBLIC_KEY_LEN);
    let (sig_bytes, msg) = rest.split_at(SIGNATURE_LEN);
    let (Ok(pk), Ok(sig)) = (PublicKey::from_slice(pk_bytes), Signature::from_slice(sig_bytes)) else {
        panic!("exact lengths must decode");
    };
    let ours = verify(&pk, msg, TX_SIGNING_CONTEXT, &sig);
    let pk_arr: [u8; PUBLIC_KEY_LEN] = pk_bytes.try_into().expect("length");
    let sig_arr: [u8; SIGNATURE_LEN] = sig_bytes.try_into().expect("length");
    let theirs = fips204::ml_dsa_65::PublicKey::try_from_bytes(pk_arr)
        .is_ok_and(|pk2| pk2.verify(msg, &sig_arr, TX_SIGNING_CONTEXT));
    assert_eq!(ours, theirs, "ML-DSA implementations disagree");
});
