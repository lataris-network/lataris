//! `verifymessage` (SPEC [WAL-11]): check a message signature without a wallet.
//!
//! A second implementation, beside the wallet's (`ltr_wallet::message`): this crate sits below the
//! wallet and does not depend on it. Both are checked against `testdata/wallet/message.json`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ltr_crypto::mldsa::{self, PUBLIC_KEY_LEN, PublicKey, SIGNATURE_LEN, Signature};
use ltr_crypto::{Sha256Writer, sha256};
use ltr_primitives::lock::p2pqh_program;
use ltr_primitives::{Address, LockKind, Network};
use serde_json::Value;

use super::{Params, R};
use crate::error::{INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER, RpcError};

/// The ML-DSA context string of message signatures ([WAL-11]); never the transaction context.
const MESSAGE_CONTEXT: &[u8] = b"LATARIS/msg/v1";
/// The proof format: `version (1) ‖ public key ‖ signature`.
const PROOF_VERSION: u8 = 1;
/// The longest message, in bytes.
const MAX_MESSAGE_LEN: usize = 65_536;

/// `TaggedHash("LTR/message", magic ‖ message)`.
fn digest(network: Network, message: &str) -> [u8; 32] {
    let tag = sha256(b"LTR/message");
    let mut h = Sha256Writer::new();
    h.update(tag.as_bytes());
    h.update(tag.as_bytes());
    h.update(&network.magic());
    h.update(message.as_bytes());
    h.finalize().to_bytes()
}

/// Does `signature` show that the key of `address` signed `message` on `network`? Malformed
/// input is an error; a signature by another key, or of another message, is `Ok(false)`.
pub(super) fn verify(
    network: Network,
    address: &str,
    signature: &str,
    message: &str,
) -> Result<bool, RpcError> {
    let a = Address::parse_for(address.trim(), network)
        .map_err(|e| RpcError::new(INVALID_ADDRESS_OR_KEY, format!("{address}: {e}")))?;
    let lock = a.lock();
    let LockKind::P2pqh(program) = lock.kind() else {
        return Err(RpcError::new(
            INVALID_ADDRESS_OR_KEY,
            "only a single-key (P2PQH) address can sign a message",
        ));
    };
    if message.len() > MAX_MESSAGE_LEN {
        return Err(RpcError::params(format!(
            "the message is longer than {MAX_MESSAGE_LEN} bytes"
        )));
    }
    let bad = |why: String| {
        RpcError::new(
            INVALID_PARAMETER,
            format!("malformed message signature: {why}"),
        )
    };
    let bytes = STANDARD
        .decode(signature.trim())
        .map_err(|e| bad(format!("not base64 ({e})")))?;
    let Some((&PROOF_VERSION, rest)) = bytes.split_first() else {
        return Err(bad(format!("not a version {PROOF_VERSION} signature")));
    };
    if rest.len() != PUBLIC_KEY_LEN + SIGNATURE_LEN {
        return Err(bad(format!("{} bytes", bytes.len())));
    }
    let (pk, sig) = rest.split_at(PUBLIC_KEY_LEN);
    let pk = PublicKey::from_slice(pk).map_err(|e| bad(e.to_string()))?;
    let sig = Signature::from_slice(sig).map_err(|e| bad(e.to_string()))?;
    Ok(p2pqh_program(&pk).as_bytes() == program
        && mldsa::verify(&pk, &digest(network, message), MESSAGE_CONTEXT, &sig))
}

/// `verifymessage address signature message`: true or false.
pub(super) fn verify_message(network: Network, p: &Params<'_>) -> R {
    verify(
        network,
        p.str(0, "address")?,
        p.str(1, "signature")?,
        p.str(2, "message")?,
    )
    .map(Value::Bool)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    /// The wallet's vector, checked by this second implementation.
    #[test]
    fn the_wallet_vector_verifies_here_too() {
        // covers: [WAL-11]
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/wallet/message.json"
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let net: Network = v["network"].as_str().unwrap().parse().unwrap();
        let message =
            String::from_utf8(hex::decode(v["message_hex"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(hex::encode(digest(net, &message)), v["digest"]);
        let cases = v["cases"].as_array().unwrap();
        for case in cases {
            let got = verify(
                net,
                case["address"].as_str().unwrap(),
                case["signature"].as_str().unwrap(),
                case["message"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(got, case["valid"].as_bool().unwrap(), "{}", case["name"]);
        }
        let good = &cases[0];
        assert_eq!(good["valid"], true);
        // Another network's node refuses the address; a broken signature is an error, not false.
        assert!(
            verify(
                Network::Main,
                good["address"].as_str().unwrap(),
                good["signature"].as_str().unwrap(),
                &message
            )
            .is_err()
        );
        assert!(verify(net, good["address"].as_str().unwrap(), "AAAA", &message).is_err());
    }
}
