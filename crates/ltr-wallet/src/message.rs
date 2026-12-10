//! Message signatures ([WAL-11]): proof that the holder of a P2PQH address's key wrote a text.
//!
//! The digest is `TaggedHash("LTR/message", magic ‖ message)`, signed with ML-DSA-65 under its
//! own context string, [`MESSAGE_CONTEXT`] (never the transaction context, so a message
//! signature can never be a transaction signature, and the other way round). The proof carries
//! the public key: a P2PQH address commits only to its hash. A verifier checks that the key
//! hashes to the address's program and that the signature verifies.
//!
//! The node's stateless `verifymessage` (crates/ltr-rpc/src/methods/message.rs) is a second
//! implementation of [`verify_message`]; both are checked against `testdata/wallet/message.json`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ltr_crypto::mldsa::{self, PUBLIC_KEY_LEN, PublicKey, SIGNATURE_LEN, SecretKey, Signature};
use ltr_crypto::{Sha256Writer, sha256};
use ltr_primitives::lock::p2pqh_program;
use ltr_primitives::{Address, LockKind, Network};

use crate::error::{Result, WalletError};

/// The ML-DSA context string of message signatures ([WAL-11]).
pub const MESSAGE_CONTEXT: &[u8] = b"LATARIS/msg/v1";
/// The tag of the message digest.
pub const MESSAGE_TAG: &str = "LTR/message";
/// The proof format version this wallet writes and reads.
pub const PROOF_VERSION: u8 = 1;
/// Bytes of a version 1 proof: version, public key, signature.
pub const PROOF_LEN: usize = 1 + PUBLIC_KEY_LEN + SIGNATURE_LEN;
/// The longest message signed or verified, in bytes of UTF-8.
pub const MAX_MESSAGE_LEN: usize = 65_536;

/// `TaggedHash("LTR/message", magic ‖ message)`: what is signed. The network's magic keeps a
/// signature made on one network from verifying on another.
pub fn message_digest(network: Network, message: &str) -> [u8; 32] {
    let tag = sha256(MESSAGE_TAG.as_bytes());
    let mut h = Sha256Writer::new();
    h.update(tag.as_bytes());
    h.update(tag.as_bytes());
    h.update(&network.magic());
    h.update(message.as_bytes());
    h.finalize().to_bytes()
}

fn check_len(message: &str) -> Result<()> {
    if message.len() > MAX_MESSAGE_LEN {
        return Err(WalletError::Invalid(format!(
            "the message is longer than {MAX_MESSAGE_LEN} bytes"
        )));
    }
    Ok(())
}

/// A message signature: the signer's public key and the ML-DSA-65 signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageProof {
    /// The key whose hash is the address's program.
    pub public_key: PublicKey,
    /// ML-DSA-65 over [`message_digest`] with [`MESSAGE_CONTEXT`].
    pub signature: Signature,
}

impl MessageProof {
    /// `version ‖ public key ‖ signature`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PROOF_LEN);
        out.push(PROOF_VERSION);
        out.extend_from_slice(self.public_key.as_bytes());
        out.extend_from_slice(self.signature.as_bytes());
        out
    }

    /// The proof as text: standard base64 with padding.
    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.to_bytes())
    }

    /// Read a proof: exactly [`PROOF_LEN`] bytes of version [`PROOF_VERSION`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let bad = |why: &str| WalletError::Invalid(format!("malformed message signature: {why}"));
        let (&version, rest) = bytes.split_first().ok_or_else(|| bad("empty"))?;
        if version != PROOF_VERSION {
            return Err(bad(&format!(
                "version {version} (this wallet reads version {PROOF_VERSION})"
            )));
        }
        if bytes.len() != PROOF_LEN {
            return Err(bad(&format!("{} bytes, expected {PROOF_LEN}", bytes.len())));
        }
        let (pk, sig) = rest.split_at(PUBLIC_KEY_LEN);
        Ok(Self {
            public_key: PublicKey::from_slice(pk).map_err(|e| bad(&e.to_string()))?,
            signature: Signature::from_slice(sig).map_err(|e| bad(&e.to_string()))?,
        })
    }

    /// Read a proof from its base64 text (surrounding whitespace ignored; canonical base64 only).
    pub fn from_base64(text: &str) -> Result<Self> {
        let bytes = STANDARD.decode(text.trim()).map_err(|e| {
            WalletError::Invalid(format!("malformed message signature: not base64 ({e})"))
        })?;
        Self::from_bytes(&bytes)
    }
}

/// Sign `message` with `key` for `network`: hedged (randomised) unless `deterministic`, which is
/// for test vectors only.
pub fn sign_with_key(
    key: &SecretKey,
    network: Network,
    message: &str,
    deterministic: bool,
) -> Result<MessageProof> {
    check_len(message)?;
    let digest = message_digest(network, message);
    let signature = if deterministic {
        key.sign_deterministic(&digest, MESSAGE_CONTEXT)
    } else {
        key.sign(&digest, MESSAGE_CONTEXT)
    }
    .map_err(|e| WalletError::Invalid(format!("signing failed: {e}")))?;
    Ok(MessageProof {
        public_key: key.public_key(),
        signature,
    })
}

/// The 32-byte program of a P2PQH address of `network`; any other address is refused.
pub fn p2pqh_address_program(network: Network, address: &str) -> Result<[u8; 32]> {
    let a = Address::parse_for(address.trim(), network)
        .map_err(|e| WalletError::Invalid(format!("{address}: {e}")))?;
    match a.lock().kind() {
        LockKind::P2pqh(p) => Ok(*p),
        _ => Err(WalletError::Invalid(
            "only a single-key (P2PQH) address can sign a message".into(),
        )),
    }
}

/// Does `proof` show that the key of `address` signed `message` on `network`? An address of
/// another network or kind, an over-long message or a malformed proof is an error; a proof
/// whose key is not the address's, or whose signature does not verify, is `Ok(false)`.
pub fn verify_message(network: Network, address: &str, message: &str, proof: &str) -> Result<bool> {
    let program = p2pqh_address_program(network, address)?;
    check_len(message)?;
    let proof = MessageProof::from_base64(proof)?;
    Ok(verify_proof(network, &program, message, &proof))
}

/// [`verify_message`] on parsed parts.
pub fn verify_proof(
    network: Network,
    program: &[u8; 32],
    message: &str,
    proof: &MessageProof,
) -> bool {
    p2pqh_program(&proof.public_key).as_bytes() == program
        && mldsa::verify(
            &proof.public_key,
            &message_digest(network, message),
            MESSAGE_CONTEXT,
            &proof.signature,
        )
}

/// The message-signature test vector ([WAL-11]): a deterministic signature by the BIP39 test
/// mnemonic's first regtest receive key, and cases that must fail. `examples/message_vector.rs`
/// writes it to `testdata/wallet/message.json`.
pub fn vector_json() -> Result<serde_json::Value> {
    use crate::derive::{KeyChain, KeyPath, derive_key};
    use crate::mnemonic::Mnemonic;
    use serde_json::json;
    let network = Network::Regtest;
    let words = [["abandon"; 23].join(" ").as_str(), "art"].join(" ");
    let seed = Mnemonic::parse(&words)?.to_seed("");
    let path = KeyPath::new(network, KeyChain::Receive, 0);
    let key = derive_key(&seed, &path);
    let other = derive_key(&seed, &KeyPath::new(network, KeyChain::Receive, 1));
    let address = |k: &SecretKey| {
        let lock = ltr_primitives::OutputLock {
            version: ltr_primitives::lock::VERSION_P2PQH,
            program: p2pqh_program(&k.public_key()).as_bytes().to_vec(),
        };
        Address::from_lock(&lock, network)
            .map(|a| a.to_string())
            .ok_or_else(|| WalletError::Invalid("address".into()))
    };
    let message = "Lataris message signing test vector.\nSecond line: ünïcödé ✓";
    let proof = sign_with_key(&key, network, message, true)?;
    let signature = proof.to_base64();
    let mine = address(&key)?;
    let mut tampered = proof.to_bytes();
    if let Some(b) = tampered.last_mut() {
        *b ^= 0x01;
    }
    Ok(json!({
        "status": "[WAL-11] message signatures; the signature is deterministic (FIPS 204 with rnd = 0) for this vector only, wallets sign hedged",
        "mnemonic": words,
        "passphrase": "",
        "network": network.name(),
        "magic": hex::encode(network.magic()),
        "path": path.to_string(),
        "tag": MESSAGE_TAG,
        "context": String::from_utf8_lossy(MESSAGE_CONTEXT),
        "message_hex": hex::encode(message.as_bytes()),
        "digest": hex::encode(message_digest(network, message)),
        "public_key": hex::encode(proof.public_key.as_bytes()),
        "cases": [
            { "name": "valid", "address": mine, "message": message, "signature": signature, "valid": true },
            { "name": "another message", "address": mine, "message": "Lataris message signing test vector.", "signature": signature, "valid": false },
            { "name": "another address of the same wallet", "address": address(&other)?, "message": message, "signature": signature, "valid": false },
            { "name": "a flipped signature bit", "address": mine, "message": message, "signature": STANDARD.encode(&tampered), "valid": false },
        ],
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use crate::derive::{KeyChain, KeyPath, derive_key};
    use crate::mnemonic::Mnemonic;
    use ltr_crypto::mldsa::TX_SIGNING_CONTEXT;
    use ltr_primitives::OutputLock;
    use ltr_primitives::lock::VERSION_P2PQH;
    use serde_json::Value;

    fn address_of(key: &SecretKey, network: Network) -> String {
        let lock = OutputLock {
            version: VERSION_P2PQH,
            program: p2pqh_program(&key.public_key()).as_bytes().to_vec(),
        };
        Address::from_lock(&lock, network).unwrap().to_string()
    }

    fn key(index: u32) -> SecretKey {
        let seed = Mnemonic::from_entropy(&[7; 32]).to_seed("");
        derive_key(
            &seed,
            &KeyPath::new(Network::Regtest, KeyChain::Receive, index),
        )
    }

    #[test]
    fn a_signature_verifies_only_for_its_address_message_and_network() {
        // covers: [WAL-11]
        let k = key(0);
        let addr = address_of(&k, Network::Regtest);
        let proof = sign_with_key(&k, Network::Regtest, "I own this address.", false).unwrap();
        let text = proof.to_base64();
        assert!(verify_message(Network::Regtest, &addr, "I own this address.", &text).unwrap());
        // Another message, even one byte off.
        assert!(!verify_message(Network::Regtest, &addr, "I own this address!", &text).unwrap());
        // Another address of the same wallet.
        let other = address_of(&key(1), Network::Regtest);
        assert!(!verify_message(Network::Regtest, &other, "I own this address.", &text).unwrap());
        // The same key's address on devnet: the magic is in the digest.
        let devnet = address_of(&k, Network::Devnet);
        assert!(!verify_message(Network::Devnet, &devnet, "I own this address.", &text).unwrap());
        // An address of another network is an error, not "false".
        assert!(verify_message(Network::Regtest, &devnet, "I own this address.", &text).is_err());
    }

    #[test]
    fn the_message_context_is_not_the_transaction_context() {
        // covers: [WAL-11]
        // A message signature must never verify as a transaction signature over the same bytes,
        // and a transaction-context signature never as a message signature.
        let k = key(2);
        let digest = message_digest(Network::Regtest, "pay 1 LTR");
        let proof = sign_with_key(&k, Network::Regtest, "pay 1 LTR", true).unwrap();
        assert!(!mldsa::verify(
            &proof.public_key,
            &digest,
            TX_SIGNING_CONTEXT,
            &proof.signature
        ));
        let tx_sig = k.sign_deterministic(&digest, TX_SIGNING_CONTEXT).unwrap();
        let forged = MessageProof {
            public_key: k.public_key(),
            signature: tx_sig,
        };
        let program = p2pqh_program(&k.public_key()).to_bytes();
        assert!(!verify_proof(
            Network::Regtest,
            &program,
            "pay 1 LTR",
            &forged
        ));
        assert_ne!(MESSAGE_CONTEXT, TX_SIGNING_CONTEXT);
    }

    #[test]
    fn malformed_proofs_and_addresses_are_errors() {
        // covers: [WAL-11]
        let k = key(3);
        let addr = address_of(&k, Network::Regtest);
        let good = sign_with_key(&k, Network::Regtest, "m", true)
            .unwrap()
            .to_bytes();
        // Wrong version, short, long, not base64, stray padding (5,262 bytes is a multiple of 3, so
        // the proper encoding has none), empty.
        let mut v2 = good.clone();
        v2[0] = 2;
        for bad in [
            STANDARD.encode(&v2),
            STANDARD.encode(&good[..PROOF_LEN - 1]),
            STANDARD.encode([good.as_slice(), &[0]].concat()),
            "not base64 at all!".to_owned(),
            format!("{}==", STANDARD.encode(&good)),
            String::new(),
        ] {
            assert!(
                verify_message(Network::Regtest, &addr, "m", &bad).is_err(),
                "{}",
                &bad[..bad.len().min(16)]
            );
        }
        // A multisig (P2PQMS) address cannot sign a message.
        let ms = Address::from_lock(
            &OutputLock {
                version: ltr_primitives::lock::VERSION_P2PQMS,
                program: vec![9; 32],
            },
            Network::Regtest,
        )
        .unwrap();
        assert!(
            verify_message(
                Network::Regtest,
                &ms.to_string(),
                "m",
                &STANDARD.encode(&good)
            )
            .is_err()
        );
        // Over-long messages are refused both ways.
        let long = "x".repeat(MAX_MESSAGE_LEN + 1);
        assert!(sign_with_key(&k, Network::Regtest, &long, true).is_err());
        assert!(verify_message(Network::Regtest, &addr, &long, &STANDARD.encode(&good)).is_err());
        assert!(sign_with_key(&k, Network::Regtest, &long[1..], true).is_ok());
        // A tampered signature byte is "false", not an error.
        let mut flipped = good;
        flipped[PROOF_LEN - 100] ^= 1;
        assert!(!verify_message(Network::Regtest, &addr, "m", &STANDARD.encode(&flipped)).unwrap());
    }

    /// The vector of `testdata/wallet/message.json` (made by `examples/message_vector.rs`,
    /// verified independently by `scripts/vectors/message_ref.py`).
    #[test]
    fn the_test_vector_matches() {
        // covers: [WAL-11]
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/wallet/message.json"
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(v, vector_json().unwrap());
        let net: Network = v["network"].as_str().unwrap().parse().unwrap();
        for case in v["cases"].as_array().unwrap() {
            let got = verify_message(
                net,
                case["address"].as_str().unwrap(),
                case["message"].as_str().unwrap(),
                case["signature"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(got, case["valid"].as_bool().unwrap(), "{}", case["name"]);
        }
    }
}
