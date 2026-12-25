//! Ethereum swap keys (design §4.1): BIP32 from the [WAL-1] seed, BIP44 coin 60, account 7':
//! `m/44'/60'/7'/0/n` is swap `n`'s key and its deposit address. Coin 60 has no testnet path, so
//! the same words give the same addresses on Sepolia and main (design risk 8).
//!
//! A maker uses index [`MAKER_WALLET_INDEX`] of its own seed as its inventory address, and sends its
//! claims and refunds from one address per JSON-RPC operator: `m/44'/60'/7'/1/o`, `o` made from the
//! operator's name ([`operator_index`]), so that the words and the operator's URL give it again.

use std::collections::BTreeMap;

use k256::SecretKey;
use k256::elliptic_curve::sec1::ToSec1Point as _;

use crate::bip32::{ChildNumber, ExtendedPrivKey, HARDENED};
use crate::error::{Result, SwapError};
use crate::eth::{Address, keccak256};

/// BIP44's purpose.
pub const BIP44_PURPOSE: u32 = 44;
/// Ethereum's coin type.
pub const ETH_COIN: u32 = 60;
/// The swap account (design §4.1).
pub const ETH_SWAP_ACCOUNT: u32 = 7;
/// The maker kit's inventory address: index 0 of the maker's own seed.
pub const MAKER_WALLET_INDEX: u32 = 0;

/// The index `o` of the address a maker's claims and refunds go through `operator` from: the first four
/// bytes of `keccak256(operator)`, the top bit cleared.
pub fn operator_index(operator: &str) -> u32 {
    let h = keccak256(operator.as_bytes());
    let mut first = [0u8; 4];
    first.copy_from_slice(h.get(..4).unwrap_or(&[0; 4]));
    u32::from_be_bytes(first) & (HARDENED - 1)
}

/// Refuses a list of JSON-RPC addresses in which two operators have one [`operator_index`]: a maker's
/// claims and refunds would go through both from the same address, and one could hold up those of
/// the other. (By chance that is one pair of names in two thousand million.)
pub fn distinct_operator_addresses(urls: &[String]) -> Result<()> {
    let mut seen: BTreeMap<u32, String> = BTreeMap::new();
    for url in urls {
        let operator = crate::net::server_of(url);
        if let Some(other) = seen.insert(operator_index(&operator), operator.clone())
            && other != operator
        {
            return Err(SwapError::Config(format!(
                "{other} and {operator} would share one address for the gas of claims and refunds, \
                 which is made from the host's name: use another server instead of one of them"
            )));
        }
    }
    Ok(())
}

/// A secp256k1 key and its Ethereum address.
#[derive(Clone)]
pub struct EthKey {
    secret: SecretKey,
    address: Address,
}

impl std::fmt::Debug for EthKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EthKey({})", to_checksum(&self.address))
    }
}

impl EthKey {
    /// From a private key.
    pub fn new(secret: SecretKey) -> Self {
        let address = address_of_public(&secret.public_key());
        Self { secret, address }
    }

    /// The private key.
    pub const fn secret(&self) -> &SecretKey {
        &self.secret
    }

    /// The address.
    pub const fn address(&self) -> Address {
        self.address
    }
}

/// The Ethereum keys of one seed: the account `m/44'/60'/7'`, or only some swaps' keys.
pub struct EthKeys {
    source: EthSource,
}

/// Where the keys come from.
enum EthSource {
    /// The account key: every swap's key.
    Account(ExtendedPrivKey),
    /// Some swaps' keys, by index, and nothing else ([`EthKeys::retain`]).
    Retained(BTreeMap<u32, EthKey>),
}

impl EthKeys {
    /// From the [WAL-1] 64-byte seed.
    pub fn from_seed(seed: &[u8; 64]) -> Result<Self> {
        let account = ExtendedPrivKey::master(seed)?.derive(&[
            ChildNumber::Hardened(BIP44_PURPOSE),
            ChildNumber::Hardened(ETH_COIN),
            ChildNumber::Hardened(ETH_SWAP_ACCOUNT),
        ])?;
        Ok(Self {
            source: EthSource::Account(account),
        })
    }

    /// Only the keys of swaps `ns`: no account key, so nothing else can be derived. What a
    /// wallet keeps while it is locked, so its open Ethereum-pair swaps can still claim and
    /// refund.
    pub fn retain(&self, ns: &[u32]) -> Result<Self> {
        let mut kept = BTreeMap::new();
        for &n in ns {
            kept.insert(n, self.key(n)?);
        }
        Ok(Self {
            source: EthSource::Retained(kept),
        })
    }

    /// No key at all (a locked wallet after a restart).
    pub const fn without_keys() -> Self {
        Self {
            source: EthSource::Retained(BTreeMap::new()),
        }
    }

    /// A maker's key for `operator`: `m/44'/60'/7'/1/o` ([`operator_index`]).
    pub fn operator_key(&self, operator: &str) -> Result<EthKey> {
        match &self.source {
            EthSource::Account(account) => {
                let k = account.derive(&[
                    ChildNumber::Normal(1),
                    ChildNumber::Normal(operator_index(operator)),
                ])?;
                Ok(EthKey::new(k.secret_key().clone()))
            }
            EthSource::Retained(_) => Err(SwapError::Locked(
                "an operator's Ethereum key needs the words".into(),
            )),
        }
    }

    /// Swap `n`'s key `m/44'/60'/7'/0/n`.
    pub fn key(&self, n: u32) -> Result<EthKey> {
        if n >= HARDENED {
            return Err(SwapError::Key(format!("index {n} is not below 2^31")));
        }
        match &self.source {
            EthSource::Account(account) => {
                let k = account.derive(&[ChildNumber::Normal(0), ChildNumber::Normal(n)])?;
                Ok(EthKey::new(k.secret_key().clone()))
            }
            EthSource::Retained(kept) => kept.get(&n).cloned().ok_or_else(|| {
                SwapError::Locked(format!(
                    "the Ethereum key of swap {n} is not in memory: unlock the wallet"
                ))
            }),
        }
    }
}

/// The address of a public key: the last 20 bytes of `keccak256(x ‖ y)`.
pub fn address_of_public(pk: &k256::PublicKey) -> Address {
    let point = pk.to_sec1_point(false);
    let xy = point.as_bytes().get(1..).unwrap_or_default();
    let h = keccak256(xy);
    let mut a = [0u8; 20];
    a.copy_from_slice(h.get(12..).unwrap_or(&[0; 20]));
    a
}

/// EIP-55 mixed-case hex with `0x`.
pub fn to_checksum(a: &Address) -> String {
    let lower = hex::encode(a);
    let h = keccak256(lower.as_bytes());
    let mut out = String::with_capacity(42);
    out.push_str("0x");
    for (i, c) in lower.chars().enumerate() {
        let nibble = h
            .get(i / 2)
            .map_or(0, |b| if i % 2 == 0 { b >> 4 } else { b & 0x0f });
        if c.is_ascii_alphabetic() && nibble >= 8 {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Parse `0x` and 40 hex digits: all lower case, all upper case, or a valid EIP-55 checksum.
pub fn parse_address(s: &str) -> Result<Address> {
    let bad = || SwapError::Decode(format!("not an Ethereum address: {s}"));
    let body = s.strip_prefix("0x").ok_or_else(bad)?;
    if body.len() != 40 {
        return Err(bad());
    }
    let v = hex::decode(body).map_err(|_| bad())?;
    let a: Address = v.as_slice().try_into().map_err(|_| bad())?;
    let mixed = body.chars().any(|c| c.is_ascii_lowercase())
        && body.chars().any(|c| c.is_ascii_uppercase());
    if mixed && to_checksum(&a).get(2..) != Some(body) {
        return Err(SwapError::Decode(format!("bad EIP-55 checksum: {s}")));
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::bip32::HARDENED;

    /// The BIP39 seed of anvil's mnemonic "test test … junk" (no passphrase), so `cast wallet
    /// address --mnemonic … --mnemonic-derivation-path "m/44'/60'/7'/0/n"` is the reference.
    const ANVIL_SEED: &str = "9dfc3c64c2f8bede1533b6a79f8570e5943e0b8fd1cf77107adf7b72cef42185\
                              d564a3aee24cab43f80e3c4538087d70fc824eabbad596a23c97b6ee8322ccc0";

    fn seed() -> [u8; 64] {
        hex::decode(ANVIL_SEED).unwrap().try_into().unwrap()
    }

    #[test]
    fn bip44_coin60_account7() {
        let keys = EthKeys::from_seed(&seed()).unwrap();
        assert_eq!(
            to_checksum(&keys.key(0).unwrap().address()),
            "0xAF4311d557fBC876059e39306ec1f3343753df29"
        );
        assert_eq!(
            to_checksum(&keys.key(5).unwrap().address()),
            "0x930De6989F527D5b3b0CCb301465e49910eac101"
        );
        assert!(keys.key(HARDENED).is_err());
        assert_eq!(
            keys.key(MAKER_WALLET_INDEX).unwrap().address(),
            keys.key(0).unwrap().address()
        );
    }

    /// The address of an operator comes from the words and its host alone: `cast keccak
    /// "rpc.a.example"` gives the index, `cast wallet address` the address.
    #[test]
    fn an_operators_key_comes_from_its_host_name() {
        use crate::eth::rpc::{EthRpc, EthSource};
        use crate::http::UreqHttp;
        let keys = EthKeys::from_seed(&seed()).unwrap();
        assert_eq!(operator_index("rpc.a.example"), 247_455_987);
        for (name, url) in [
            ("ethereum 0", "https://rpc.a.example/v2/key-one"),
            ("ethereum 1", "https://RPC.a.example:443/v2/key-two"),
        ] {
            let source = EthRpc::new(name, url, UreqHttp::new(false));
            let key = keys.operator_key(source.operator()).unwrap();
            assert_eq!(
                to_checksum(&key.address()),
                "0x554EA512b6c533C6F76DD777CDdeE2ec71496118"
            );
        }
        let other = keys.operator_key("rpc.b.example").unwrap().address();
        assert_ne!(other, keys.operator_key("rpc.a.example").unwrap().address());
        let kept = keys.retain(&[0]).unwrap();
        assert!(kept.operator_key("rpc.a.example").is_err());
    }

    #[test]
    fn retained_keys_are_only_those_kept() {
        let keys = EthKeys::from_seed(&seed()).unwrap();
        let kept = keys.retain(&[5]).unwrap();
        assert_eq!(
            kept.key(5).unwrap().address(),
            keys.key(5).unwrap().address()
        );
        assert!(matches!(kept.key(0), Err(SwapError::Locked(_))));
        assert!(matches!(
            EthKeys::without_keys().key(5),
            Err(SwapError::Locked(_))
        ));
        assert!(
            kept.retain(&[0]).is_err(),
            "a retained set derives nothing new"
        );
    }

    #[test]
    fn address_of_known_private_keys() {
        let mut one = [0u8; 32];
        one[31] = 1;
        let k = EthKey::new(SecretKey::from_slice(&one).unwrap());
        assert_eq!(
            to_checksum(&k.address()),
            "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"
        );
        let k = EthKey::new(
            SecretKey::from_slice(
                &hex::decode("4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318")
                    .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(
            to_checksum(&k.address()),
            "0x2c7536E3605D9C16a7a3D7b1898e529396a65c23"
        );
    }

    #[test]
    fn eip55_checksum_and_parse() {
        for s in [
            "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
            "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
            "0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
            "0xD1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb",
        ] {
            let a = parse_address(s).unwrap();
            assert_eq!(to_checksum(&a), s);
            assert_eq!(
                parse_address(&s.to_lowercase()).unwrap(),
                a,
                "all lower case"
            );
            assert_eq!(
                parse_address(&format!("0x{}", s[2..].to_uppercase())).unwrap(),
                a,
                "all upper case"
            );
        }
        assert!(
            parse_address("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAeD").is_err(),
            "one letter's case flipped"
        );
        assert!(parse_address("5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed").is_err());
        assert!(parse_address("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeA").is_err());
        assert!(parse_address("0xZZAeb6053F3E94C9b9A09f33669435E7Ef1BeAed").is_err());
    }
}
