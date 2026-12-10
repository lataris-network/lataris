//! Hardened-only HMAC-SHA512 key derivation into ML-DSA-65 key-generation seeds ([WAL-2]).

use std::fmt;

use hmac::{Hmac, KeyInit, Mac};
use ltr_crypto::mldsa::SecretKey;
use ltr_primitives::Network;
use sha2::Sha512;
use zeroize::Zeroizing;

/// HMAC key for the master node.
pub const MASTER_HMAC_KEY: &[u8] = b"Lataris ML-DSA seed";
/// First path element: FIPS 204.
pub const PURPOSE: u32 = 204;
/// The hardened bit, added to every index.
pub const HARDENED: u32 = 1 << 31;

/// Which chain of keys an address belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyChain {
    /// Addresses given out to receive payments.
    Receive = 0,
    /// Addresses for change outputs.
    Change = 1,
}

impl KeyChain {
    /// Both chains.
    pub const ALL: [Self; 2] = [Self::Receive, Self::Change];

    /// The path element.
    pub const fn index(self) -> u32 {
        self as u32
    }

    /// From the path element.
    pub const fn from_index(i: u32) -> Option<Self> {
        match i {
            0 => Some(Self::Receive),
            1 => Some(Self::Change),
            _ => None,
        }
    }
}

/// `m/204'/coin'/account'/change'/index'`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyPath {
    /// Coin type: 0 on main, 1 elsewhere.
    pub coin: u32,
    /// Account.
    pub account: u32,
    /// Receive or change.
    pub chain: KeyChain,
    /// Address index.
    pub index: u32,
}

/// The coin type of `network`.
pub const fn coin_type(network: Network) -> u32 {
    match network {
        Network::Main => 0,
        Network::Devnet | Network::Regtest => 1,
    }
}

impl KeyPath {
    /// Account 0 path for `network`.
    pub const fn new(network: Network, chain: KeyChain, index: u32) -> Self {
        Self {
            coin: coin_type(network),
            account: 0,
            chain,
            index,
        }
    }

    /// The five path elements, without the hardened bit.
    pub const fn elements(&self) -> [u32; 5] {
        [
            PURPOSE,
            self.coin,
            self.account,
            self.chain.index(),
            self.index,
        ]
    }

    /// From five path elements; `None` unless it is a valid wallet path.
    pub fn from_elements(e: [u32; 5]) -> Option<Self> {
        let [purpose, coin, account, chain, index] = e;
        if purpose != PURPOSE || e.iter().any(|x| *x >= HARDENED) {
            return None;
        }
        Some(Self {
            coin,
            account,
            chain: KeyChain::from_index(chain)?,
            index,
        })
    }
}

impl fmt::Display for KeyPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("m")?;
        for e in self.elements() {
            write!(f, "/{e}'")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for KeyPath {
    type Err = String;

    /// Parse `m/204'/c'/a'/ch'/i'` (every element hardened).
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("not a wallet key path: {s}");
        let mut parts = s.split('/');
        if parts.next() != Some("m") {
            return Err(bad());
        }
        let mut e = [0u32; 5];
        for slot in &mut e {
            let part = parts.next().ok_or_else(bad)?;
            *slot = part
                .strip_suffix('\'')
                .ok_or_else(bad)?
                .parse()
                .map_err(|_| bad())?;
        }
        if parts.next().is_some() {
            return Err(bad());
        }
        Self::from_elements(e).ok_or_else(bad)
    }
}

/// A node of the derivation tree: key material `k` and chain code `c`.
struct Node {
    k: Zeroizing<[u8; 32]>,
    c: Zeroizing<[u8; 32]>,
}

fn hmac512(key: &[u8], parts: &[&[u8]]) -> Node {
    // HMAC accepts keys of any length, so this cannot fail.
    let mut mac = <Hmac<Sha512> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    for p in parts {
        mac.update(p);
    }
    let out = Zeroizing::new(mac.finalize().into_bytes());
    let mut k = Zeroizing::new([0u8; 32]);
    let mut c = Zeroizing::new([0u8; 32]);
    let (left, right) = out.split_at(32);
    k.copy_from_slice(left);
    c.copy_from_slice(right);
    Node { k, c }
}

fn master(seed: &[u8; 64]) -> Node {
    hmac512(MASTER_HMAC_KEY, &[seed])
}

impl Node {
    fn child(&self, index: u32) -> Node {
        let hardened = (index | HARDENED).to_be_bytes();
        hmac512(self.c.as_slice(), &[&[0u8], self.k.as_slice(), &hardened])
    }
}

/// The key-generation seed ξ at `elements` (each below 2^31; the hardened bit is added).
pub fn derive_xi(seed: &[u8; 64], elements: &[u32]) -> Zeroizing<[u8; 32]> {
    let mut node = master(seed);
    for e in elements {
        node = node.child(e & !HARDENED);
    }
    node.k
}

/// The whole node `k ‖ c` at `elements` (each below 2^31; the hardened bit is added): what an
/// SLH-DSA key is generated from ([WAL-12], ADR 0016).
pub fn derive_node(seed: &[u8; 64], elements: &[u32]) -> Zeroizing<[u8; 64]> {
    let mut node = master(seed);
    for e in elements {
        node = node.child(e & !HARDENED);
    }
    let mut out = Zeroizing::new([0u8; 64]);
    let (k, c) = out.split_at_mut(32);
    k.copy_from_slice(node.k.as_slice());
    c.copy_from_slice(node.c.as_slice());
    out
}

/// The ML-DSA-65 secret key at `path`.
pub fn derive_key(seed: &[u8; 64], path: &KeyPath) -> SecretKey {
    SecretKey::from_seed(&derive_xi(seed, &path.elements()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use crate::mnemonic::Mnemonic;
    use serde_json::Value;

    #[test]
    fn matches_python_reference() {
        // covers: [WAL-2]
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/wallet/derivation.json"
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(
            v["master_hmac_key"],
            std::str::from_utf8(MASTER_HMAC_KEY).unwrap()
        );
        let m = Mnemonic::parse(v["mnemonic"].as_str().unwrap()).unwrap();
        let mut n = 0;
        for case in v["cases"].as_array().unwrap() {
            let seed = m.to_seed(case["passphrase"].as_str().unwrap());
            assert_eq!(hex::encode(*seed), case["seed"]);
            let root = master(&seed);
            assert_eq!(hex::encode(*root.k), case["master_key"]);
            assert_eq!(hex::encode(*root.c), case["master_chain"]);
            for p in case["paths"].as_array().unwrap() {
                let elements: Vec<u32> = p["path"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| u32::try_from(x.as_u64().unwrap()).unwrap())
                    .collect();
                assert_eq!(hex::encode(*derive_xi(&seed, &elements)), p["xi"]);
                n += 1;
            }
        }
        assert_eq!(n, 48);
    }

    #[test]
    fn rescue_vectors_match_the_python_reference() {
        // Review finding R-04 (ADR 0015, a draft): from each derived xi, the public key, the P2PQH
        // program and the draft commitment equal those of the independent Python references
        // (scripts/vectors/rescue_ref.py, whose ML-DSA key generation passes the ACVP cases).
        // covers: [WAL-2]
        use ltr_crypto::sha256;
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/wallet/rescue.json"
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let seed = Mnemonic::parse(v["mnemonic"].as_str().unwrap())
            .unwrap()
            .to_seed(v["passphrase"].as_str().unwrap());
        let mut outpoint = hex::decode(v["outpoint"]["txid"].as_str().unwrap()).unwrap();
        let vout = u32::try_from(v["outpoint"]["vout"].as_u64().unwrap()).unwrap();
        outpoint.extend_from_slice(&vout.to_le_bytes());
        let spend = hex::decode(v["spend_txid"].as_str().unwrap()).unwrap();
        let tag = sha256(b"LTR/rescue");
        let cases = v["cases"].as_array().unwrap();
        for case in cases {
            let elements: Vec<u32> = case["path"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| u32::try_from(x.as_u64().unwrap()).unwrap())
                .collect();
            let xi = derive_xi(&seed, &elements);
            assert_eq!(hex::encode(*xi), case["xi"]);
            let pk = SecretKey::from_seed(&xi).public_key();
            assert_eq!(hex::encode(pk.as_bytes()), case["public_key"]);
            let program = ltr_primitives::lock::p2pqh_program(&pk);
            assert_eq!(hex::encode(program.as_bytes()), case["program"]);
            let mut msg = [tag.as_bytes().as_slice(), tag.as_bytes()].concat();
            msg.extend_from_slice(&*xi);
            msg.extend_from_slice(&outpoint);
            msg.extend_from_slice(&spend);
            let c = sha256(&msg);
            assert_eq!(hex::encode(c.as_bytes()), case["commitment"]);
            assert_eq!(
                hex::encode([b"LTRR".as_slice(), c.as_bytes()].concat()),
                case["carrier_program"]
            );
        }
        assert_eq!(cases.len(), 5);
    }

    #[test]
    fn paths() {
        // covers: [WAL-2]
        let p = KeyPath::new(Network::Regtest, KeyChain::Change, 7);
        assert_eq!(p.to_string(), "m/204'/1'/0'/1'/7'");
        assert_eq!(KeyPath::from_elements(p.elements()), Some(p));
        assert_eq!(p.to_string().parse::<KeyPath>(), Ok(p));
        assert!("m/204'/1'/0'/1".parse::<KeyPath>().is_err());
        assert!("m/204'/1'/0'/1'/7'/0'".parse::<KeyPath>().is_err());
        assert_eq!(
            KeyPath::new(Network::Main, KeyChain::Receive, 0).to_string(),
            "m/204'/0'/0'/0'/0'"
        );
        assert_eq!(KeyPath::from_elements([44, 1, 0, 0, 0]), None);
        assert_eq!(KeyPath::from_elements([204, 1, 0, 2, 0]), None);
        assert_eq!(KeyPath::from_elements([204, 1, 0, 0, HARDENED]), None);
        // Distinct paths give distinct keys; the same path gives the same key.
        let seed = Mnemonic::from_entropy(&[1; 32]).to_seed("");
        let a = derive_key(&seed, &p).public_key();
        assert_eq!(a, derive_key(&seed, &p).public_key());
        assert_ne!(
            a,
            derive_key(&seed, &KeyPath::new(Network::Regtest, KeyChain::Change, 8)).public_key()
        );
        assert_ne!(
            a,
            derive_key(&seed, &KeyPath::new(Network::Main, KeyChain::Change, 7)).public_key()
        );
    }
}
