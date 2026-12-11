//! BIP32 private derivation on secp256k1, as every Bitcoin wallet does it: from the [WAL-1] seed
//! with the HMAC key `"Bitcoin seed"`, so any BIP32 tool can sweep the swap keys (design §4.1).

use hmac::{Hmac, KeyInit, Mac};
use k256::elliptic_curve::PrimeField;
use k256::{FieldBytes, Scalar, SecretKey};
use ltr_crypto::hash::{sha256, sha256d};
use ripemd::{Digest as _, Ripemd160};
use sha2::Sha512;
use zeroize::Zeroizing;

use crate::error::{Result, SwapError};

/// The HMAC key of the BIP32 master node.
pub const MASTER_KEY: &[u8] = b"Bitcoin seed";
/// The hardened bit.
pub const HARDENED: u32 = 1 << 31;
/// `xprv` version bytes (main).
pub const XPRV: [u8; 4] = [0x04, 0x88, 0xAD, 0xE4];
/// `tprv` version bytes (every test network).
pub const TPRV: [u8; 4] = [0x04, 0x35, 0x83, 0x94];

/// One step of a derivation path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildNumber {
    /// A normal child `i` (below 2^31).
    Normal(u32),
    /// A hardened child `i'` (`i` below 2^31).
    Hardened(u32),
}

impl ChildNumber {
    /// The 32-bit index, hardened bit included; `None` for an index of 2^31 or more.
    pub const fn index(self) -> Option<u32> {
        match self {
            Self::Normal(i) if i < HARDENED => Some(i),
            Self::Hardened(i) if i < HARDENED => Some(i | HARDENED),
            _ => None,
        }
    }
}

/// An extended private key: a secp256k1 key and its chain code.
#[derive(Clone)]
pub struct ExtendedPrivKey {
    secret: SecretKey,
    chain_code: Zeroizing<[u8; 32]>,
    depth: u8,
    parent_fingerprint: [u8; 4],
    child_number: u32,
}

impl std::fmt::Debug for ExtendedPrivKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExtendedPrivKey(..)")
    }
}

/// Split a 64-byte HMAC output into a key (checked to be a valid scalar) and a chain code.
fn split(i: &[u8; 64]) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
    let mut il = Zeroizing::new([0u8; 32]);
    let mut ir = Zeroizing::new([0u8; 32]);
    let (l, r) = i.split_at(32);
    il.copy_from_slice(l);
    ir.copy_from_slice(r);
    (il, ir)
}

impl ExtendedPrivKey {
    /// The master key of `seed` (16 to 64 bytes).
    pub fn master(seed: &[u8]) -> Result<Self> {
        if !(16..=64).contains(&seed.len()) {
            return Err(SwapError::Key("a BIP32 seed is 16 to 64 bytes".into()));
        }
        let i = hmac512(MASTER_KEY, &[seed]);
        let (il, chain_code) = split(&i);
        let secret = SecretKey::from_bytes(&FieldBytes::from(*il))
            .map_err(|_| SwapError::Key("invalid master key".into()))?;
        Ok(Self {
            secret,
            chain_code,
            depth: 0,
            parent_fingerprint: [0; 4],
            child_number: 0,
        })
    }

    /// The child `number`.
    pub fn child(&self, number: ChildNumber) -> Result<Self> {
        let index = number
            .index()
            .ok_or_else(|| SwapError::Key("a child index is below 2^31".into()))?;
        let i = match number {
            ChildNumber::Hardened(_) => hmac512(
                self.chain_code.as_slice(),
                &[&[0u8], self.secret_bytes().as_slice(), &index.to_be_bytes()],
            ),
            ChildNumber::Normal(_) => hmac512(
                self.chain_code.as_slice(),
                &[&self.public_key(), &index.to_be_bytes()],
            ),
        };
        let (il, chain_code) = split(&i);
        let secret = tweak_add(&self.secret, &il).ok_or_else(|| {
            SwapError::Key(format!(
                "invalid child {index:#x} (BIP32: use the next index)"
            ))
        })?;
        let id = hash160(&self.public_key());
        let mut parent_fingerprint = [0u8; 4];
        parent_fingerprint.copy_from_slice(id.get(..4).unwrap_or(&[0; 4]));
        Ok(Self {
            secret,
            chain_code,
            depth: self.depth.saturating_add(1),
            parent_fingerprint,
            child_number: index,
        })
    }

    /// The key at `path` below this one.
    pub fn derive(&self, path: &[ChildNumber]) -> Result<Self> {
        path.iter().try_fold(self.clone(), |k, c| k.child(*c))
    }

    /// The private key.
    pub fn secret_key(&self) -> &SecretKey {
        &self.secret
    }

    /// The private key's 32 bytes.
    pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        let mut out = Zeroizing::new([0u8; 32]);
        out.copy_from_slice(&self.secret.to_bytes());
        out
    }

    /// The chain code.
    pub fn chain_code(&self) -> &[u8; 32] {
        &self.chain_code
    }

    /// The compressed public key.
    pub fn public_key(&self) -> [u8; 33] {
        compressed_public_key(&self.secret)
    }

    /// The `Base58Check` serialization (`xprv`/`tprv` with `version`): what a BIP32 tool imports.
    pub fn to_base58(&self, version: [u8; 4]) -> Zeroizing<String> {
        let mut payload = Zeroizing::new(Vec::with_capacity(78));
        payload.extend_from_slice(&version);
        payload.push(self.depth);
        payload.extend_from_slice(&self.parent_fingerprint);
        payload.extend_from_slice(&self.child_number.to_be_bytes());
        payload.extend_from_slice(self.chain_code.as_slice());
        payload.push(0);
        payload.extend_from_slice(self.secret_bytes().as_slice());
        Zeroizing::new(base58check(&payload))
    }
}

/// `scalar + key mod n`, `None` when `tweak` is not below `n` or the sum is zero (BIP32's
/// "invalid key, proceed with the next index", which this crate reports as an error).
fn tweak_add(key: &SecretKey, tweak: &[u8; 32]) -> Option<SecretKey> {
    let t: Option<Scalar> = Scalar::from_repr(FieldBytes::from(*tweak)).into();
    let sum = t? + key.to_nonzero_scalar().as_ref();
    SecretKey::from_bytes(&sum.to_repr()).ok()
}

/// The compressed SEC1 encoding of `key`'s public key.
pub fn compressed_public_key(key: &SecretKey) -> [u8; 33] {
    let point = k256::ecdsa::SigningKey::from(key)
        .verifying_key()
        .to_sec1_point(true);
    let mut out = [0u8; 33];
    out.copy_from_slice(point.as_bytes());
    out
}

/// `RIPEMD160(SHA256(data))`.
pub fn hash160(data: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(&Ripemd160::digest(sha256(data).as_bytes()));
    out
}

const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// `Base58Check` of `payload` (Bitcoin's alphabet, 4-byte double-SHA-256 checksum).
pub fn base58check(payload: &[u8]) -> String {
    let mut data = payload.to_vec();
    data.extend_from_slice(sha256d(payload).as_bytes().get(..4).unwrap_or(&[]));
    // Base 58 digits, least significant first.
    let mut digits: Vec<u8> = Vec::new();
    for &byte in &data {
        let mut carry = u32::from(byte);
        for d in &mut digits {
            carry += u32::from(*d) << 8;
            *d = u8::try_from(carry % 58).unwrap_or(0);
            carry /= 58;
        }
        while carry > 0 {
            digits.push(u8::try_from(carry % 58).unwrap_or(0));
            carry /= 58;
        }
    }
    let zeros = data.iter().take_while(|b| **b == 0).count();
    let mut out = String::with_capacity(zeros + digits.len());
    out.extend(std::iter::repeat_n('1', zeros));
    out.extend(
        digits
            .iter()
            .rev()
            .map(|d| char::from(ALPHABET.get(usize::from(*d)).copied().unwrap_or(b'1'))),
    );
    out
}

fn hmac512(key: &[u8], parts: &[&[u8]]) -> Zeroizing<[u8; 64]> {
    let mut mac = <Hmac<Sha512> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    for p in parts {
        mac.update(p);
    }
    let mut out = Zeroizing::new([0u8; 64]);
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use ChildNumber::{Hardened, Normal};

    fn h(s: &str) -> Vec<u8> {
        hex::decode(s).unwrap()
    }

    #[test]
    fn bip32_vector_1() {
        let m = ExtendedPrivKey::master(&h("000102030405060708090a0b0c0d0e0f")).unwrap();
        assert_eq!(
            hex::encode(m.secret_bytes().as_slice()),
            "e8f32e723decf4051aefac8e2c93c9c5b214313817cdb01a1494b917c8436b35"
        );
        assert_eq!(
            hex::encode(m.chain_code()),
            "873dff81c02f525623fd1fe5167eac3a55a049de3d314bb42ee227ffed37d508"
        );
        assert_eq!(
            hex::encode(m.public_key()),
            "0339a36013301597daef41fbe593a02cc513d0b55527ec2df1050e2e8ff49c85c2"
        );
        assert_eq!(
            m.to_base58(XPRV).as_str(),
            "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi"
        );
        let cases = [
            (
                vec![Hardened(0)],
                "edb2e14f9ee77d26dd93b4ecede8d16ed408ce149b6cd80b0715a2d911a0afea",
            ),
            (
                vec![Hardened(0), Normal(1)],
                "3c6cb8d0f6a264c91ea8b5030fadaa8e538b020f0a387421a12de9319dc93368",
            ),
            (
                vec![Hardened(0), Normal(1), Hardened(2)],
                "cbce0d719ecf7431d88e6a89fa1483e02e35092af60c042b1df2ff59fa424dca",
            ),
            (
                vec![Hardened(0), Normal(1), Hardened(2), Normal(2)],
                "0f479245fb19a38a1954c5c7c0ebab2f9bdfd96a17563ef28a6a4b1a2a764ef4",
            ),
            (
                vec![
                    Hardened(0),
                    Normal(1),
                    Hardened(2),
                    Normal(2),
                    Normal(1_000_000_000),
                ],
                "471b76e389e528d6de6d816857e012c5455051cad6660850e58372a6c3e6e7c8",
            ),
        ];
        for (path, key) in cases {
            let k = m.derive(&path).unwrap();
            assert_eq!(hex::encode(k.secret_bytes().as_slice()), key, "{path:?}");
        }
        assert_eq!(
            m.derive(&[Hardened(0)]).unwrap().to_base58(XPRV).as_str(),
            "xprv9uHRZZhk6KAJC1avXpDAp4MDc3sQKNxDiPvvkX8Br5ngLNv1TxvUxt4cV1rGL5hj6KCesnDYUhd7oWgT11eZG7XnxHrnYeSvkzY7d2bhkJ7"
        );
    }

    #[test]
    fn bip32_vector_2() {
        let seed = h(
            "fffcf9f6f3f0edeae7e4e1dedbd8d5d2cfccc9c6c3c0bdbab7b4b1aeaba8a5a29f9c999693908d8a8784817e7b7875726f6c696663605d5a5754514e4b484542",
        );
        let m = ExtendedPrivKey::master(&seed).unwrap();
        assert_eq!(
            hex::encode(m.secret_bytes().as_slice()),
            "4b03d6fc340455b363f51020ad3ecca4f0850280cf436c70c727923f6db46c3e"
        );
        let k = m.derive(&[Normal(0)]).unwrap();
        assert_eq!(
            hex::encode(k.secret_bytes().as_slice()),
            "abe74a98f6c7eabee0428f53798f0ab8aa1bd37873999041703c742f15ac7e1e"
        );
    }

    #[test]
    fn indexes_of_2_31_are_refused() {
        assert_eq!(Normal(HARDENED).index(), None);
        assert_eq!(Hardened(HARDENED).index(), None);
        assert_eq!(Hardened(7).index(), Some(HARDENED | 7));
        let m = ExtendedPrivKey::master(&[1; 32]).unwrap();
        assert!(m.child(Normal(HARDENED)).is_err());
    }

    #[test]
    fn hash160_and_base58_known_answers() {
        // hash160 of the vector-1 master public key is its identifier (BIP32).
        assert_eq!(
            hex::encode(hash160(&h(
                "0339a36013301597daef41fbe593a02cc513d0b55527ec2df1050e2e8ff49c85c2"
            ))),
            "3442193e1bb70916e914552172cd4e2dbc9df811"
        );
        assert_eq!(base58check(&[0u8; 21]), "1111111111111111111114oLvT2");
    }
}
