//! Savings keys: SLH-DSA-SHA2-128s (P2SLH, version 0x03) and hybrid (version 0x04) outputs
//! ([WAL-12], ADR 0016, [LOCK-6], [LOCK-7]).
//!
//! Both kinds come from the same BIP39 seed as every other key ([WAL-1]), by the same hardened
//! HMAC-SHA512 derivation ([WAL-2]), so the 24 words restore them:
//! - the SLH-DSA key at `m/205'/coin'/account'/chain'/index'` is generated from the whole leaf
//!   node `k ‖ c` (`SK.seed = k[0..16]`, `SK.prf = k[16..32]`, `PK.seed = c[0..16]`,
//!   [`SlhSecretKey::from_node`]);
//! - a hybrid lock at (chain, index) pairs the ML-DSA-65 key at `m/204'/coin'/2'/chain'/index'`
//!   (a [WAL-2] leaf ξ) with the SLH-DSA key at `m/205'/coin'/2'/chain'/index'`;
//! - a P2SLH lock at (chain, index) is the SLH-DSA key at `m/205'/coin'/3'/chain'/index'`.
//!
//! Account 1 is multisig ([WAL-7]); accounts 2 and 3 keep savings keys apart from every
//! single-key address and from each other, so no key serves two kinds of lock.
//!
//! These outputs mean something only where the network has activated them (`slh_dsa_activation`,
//! regtest only today). The SLH-DSA backend (`slh-dsa` 0.2.0) is new and has never been
//! independently audited (ADR 0016).

use std::fmt;

use ltr_crypto::mldsa::{PUBLIC_KEY_LEN, PublicKey, SIGNATURE_LEN, SecretKey};
use ltr_crypto::{SLH_PUBLIC_KEY_LEN, SLH_SIGNATURE_LEN, SlhPublicKey, SlhSecretKey};
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader};
use ltr_primitives::lock::{VERSION_P2HYB, VERSION_P2SLH};
use ltr_primitives::{Network, OutPoint, OutputLock, Transaction, TxIn, Txid, Witness};

use crate::coinselect::fee_for;
use crate::derive::{HARDENED, KeyChain, KeyPath, coin_type, derive_key, derive_node};
use crate::wallet::SEQUENCE_ENABLE_LOCKTIME;

/// First path element of an SLH-DSA key: FIPS 205.
pub const SLH_PURPOSE: u32 = 205;
/// The account of hybrid locks, under both purposes (204' for the ML-DSA half, 205' for the
/// SLH-DSA half).
pub const HYBRID_ACCOUNT: u32 = 2;
/// The account of P2SLH locks (purpose 205').
pub const P2SLH_ACCOUNT: u32 = 3;
/// Unused savings keys kept beyond the highest used index of each kind and chain. Smaller than
/// the [WAL-5] gap of 20: savings locks are handed out one at a time and in order (as a lock,
/// or as an address where savings are active, ADR 0020), and each SLH-DSA key takes
/// milliseconds to generate. Whether handing savings addresses to payers needs a larger gap is
/// open (ADR 0020, "Not decided" 5).
pub const SAVINGS_GAP: u32 = 5;
/// Smallest P2SLH output a node relays ([POL-3]).
pub const DUST_LIMIT_P2SLH: u64 = 6_000;
/// Smallest hybrid output a node relays ([POL-3]).
pub const DUST_LIMIT_P2HYB: u64 = 10_000;
/// The heaviest transaction a node relays ([POL-2]).
pub const MAX_STANDARD_WEIGHT: u64 = 400_000;

/// Which savings lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SavingsKind {
    /// SLH-DSA-SHA2-128s alone ([LOCK-6]).
    P2slh,
    /// ML-DSA-65 and SLH-DSA-SHA2-128s, both required ([LOCK-7]): safe while either holds.
    Hybrid,
}

impl SavingsKind {
    /// Both kinds.
    pub const ALL: [Self; 2] = [Self::Hybrid, Self::P2slh];

    /// The output version.
    pub const fn version(self) -> u8 {
        match self {
            Self::P2slh => VERSION_P2SLH,
            Self::Hybrid => VERSION_P2HYB,
        }
    }

    /// From an output version.
    pub const fn from_version(v: u8) -> Option<Self> {
        match v {
            VERSION_P2SLH => Some(Self::P2slh),
            VERSION_P2HYB => Some(Self::Hybrid),
            _ => None,
        }
    }

    /// The account of its keys.
    pub const fn account(self) -> u32 {
        match self {
            Self::P2slh => P2SLH_ACCOUNT,
            Self::Hybrid => HYBRID_ACCOUNT,
        }
    }

    /// From an account number.
    pub const fn from_account(a: u32) -> Option<Self> {
        match a {
            P2SLH_ACCOUNT => Some(Self::P2slh),
            HYBRID_ACCOUNT => Some(Self::Hybrid),
            _ => None,
        }
    }

    /// The name the API uses.
    pub const fn name(self) -> &'static str {
        match self {
            Self::P2slh => "p2slh",
            Self::Hybrid => "hybrid",
        }
    }

    /// From the API's name.
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == s)
    }

    /// The smallest output of this kind a node relays ([POL-3]).
    pub const fn dust_limit(self) -> u64 {
        match self {
            Self::P2slh => DUST_LIMIT_P2SLH,
            Self::Hybrid => DUST_LIMIT_P2HYB,
        }
    }
}

/// Where a savings key is: `m/205'/coin'/account'/chain'/index'`, the account giving the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SavingsPath {
    /// Which lock.
    pub kind: SavingsKind,
    /// Coin type: 0 on main, 1 elsewhere ([WAL-2]).
    pub coin: u32,
    /// Receive or change.
    pub chain: KeyChain,
    /// Index.
    pub index: u32,
}

impl SavingsPath {
    /// The path of `kind` at (`chain`, `index`) on `network`.
    pub const fn new(network: Network, kind: SavingsKind, chain: KeyChain, index: u32) -> Self {
        Self {
            kind,
            coin: coin_type(network),
            chain,
            index,
        }
    }

    /// The five elements of the SLH-DSA key's path, without the hardened bit.
    pub const fn elements(&self) -> [u32; 5] {
        [
            SLH_PURPOSE,
            self.coin,
            self.kind.account(),
            self.chain.index(),
            self.index,
        ]
    }

    /// From five path elements; `None` unless it is a savings path.
    pub fn from_elements(e: [u32; 5]) -> Option<Self> {
        let [purpose, coin, account, chain, index] = e;
        if purpose != SLH_PURPOSE || e.iter().any(|x| *x >= HARDENED) {
            return None;
        }
        Some(Self {
            kind: SavingsKind::from_account(account)?,
            coin,
            chain: KeyChain::from_index(chain)?,
            index,
        })
    }

    /// The ML-DSA-65 half of a hybrid lock: the [WAL-2] path with the same coin, chain and index
    /// in account 2. `None` for P2SLH.
    pub const fn ml_path(&self) -> Option<KeyPath> {
        match self.kind {
            SavingsKind::Hybrid => Some(KeyPath {
                coin: self.coin,
                account: HYBRID_ACCOUNT,
                chain: self.chain,
                index: self.index,
            }),
            SavingsKind::P2slh => None,
        }
    }
}

impl fmt::Display for SavingsPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("m")?;
        for e in self.elements() {
            write!(f, "/{e}'")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for SavingsPath {
    type Err = String;

    /// Parse `m/205'/c'/a'/ch'/i'` (every element hardened).
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("not a savings key path: {s}");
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

/// The public side of a savings key: what the wallet keeps in `wallet.redb` to recognise its
/// outputs while locked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavingsKey {
    /// Where it is.
    pub path: SavingsPath,
    /// The SLH-DSA-SHA2-128s public key.
    pub slh: SlhPublicKey,
    /// The ML-DSA-65 public key of a hybrid lock.
    pub ml: Option<PublicKey>,
}

impl SavingsKey {
    /// The output lock paying this key.
    pub fn lock(&self) -> OutputLock {
        match &self.ml {
            Some(ml) => OutputLock::p2hyb(ml, &self.slh),
            None => OutputLock::p2slh(&self.slh),
        }
    }

    /// The 32-byte program of [`Self::lock`].
    pub fn program(&self) -> [u8; 32] {
        let lock = self.lock();
        <[u8; 32]>::try_from(lock.program.as_slice()).unwrap_or([0; 32])
    }
}

impl Encode for SavingsKey {
    /// `5 × u32` path (the SLH-DSA path, little-endian) ‖ SLH-DSA public key (32) ‖ for hybrid,
    /// the ML-DSA-65 public key (1,952).
    fn encode_to(&self, out: &mut Vec<u8>) {
        for e in self.path.elements() {
            out.extend_from_slice(&e.to_le_bytes());
        }
        out.extend_from_slice(self.slh.as_bytes());
        if let Some(ml) = &self.ml {
            out.extend_from_slice(ml.as_bytes());
        }
    }
}

impl Decode for SavingsKey {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut e = [0u32; 5];
        for x in &mut e {
            *x = r.u32()?;
        }
        let path = SavingsPath::from_elements(e).ok_or(DecodeError::Invalid("savings path"))?;
        let slh = SlhPublicKey::from_slice(r.take(SLH_PUBLIC_KEY_LEN)?)
            .map_err(|_| DecodeError::Invalid("SLH-DSA public key"))?;
        let ml = match path.kind {
            SavingsKind::Hybrid => Some(
                PublicKey::from_slice(r.take(PUBLIC_KEY_LEN)?)
                    .map_err(|_| DecodeError::Invalid("ML-DSA public key"))?,
            ),
            SavingsKind::P2slh => None,
        };
        Ok(Self { path, slh, ml })
    }
}

/// The secret keys of a savings lock.
pub struct SavingsSecret {
    /// The SLH-DSA-SHA2-128s key.
    pub slh: SlhSecretKey,
    /// The ML-DSA-65 key of a hybrid lock.
    pub ml: Option<SecretKey>,
}

impl SavingsSecret {
    /// The public side.
    pub fn public(&self, path: SavingsPath) -> SavingsKey {
        SavingsKey {
            path,
            slh: self.slh.public_key(),
            ml: self.ml.as_ref().map(SecretKey::public_key),
        }
    }
}

impl fmt::Debug for SavingsSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SavingsSecret(<redacted>)")
    }
}

/// The SLH-DSA-SHA2-128s key at `path` ([WAL-12]): generated from the leaf node `k ‖ c` of
/// `m/205'/coin'/account'/chain'/index'`.
pub fn derive_slh_key(seed: &[u8; 64], path: &SavingsPath) -> SlhSecretKey {
    SlhSecretKey::from_node(&derive_node(seed, &path.elements()))
}

/// Every secret key of the savings lock at `path` ([WAL-12]).
pub fn derive_savings(seed: &[u8; 64], path: &SavingsPath) -> SavingsSecret {
    SavingsSecret {
        slh: derive_slh_key(seed, path),
        ml: path.ml_path().map(|p| derive_key(seed, &p)),
    }
}

/// A signed input's witness spending a `kind` lock, for sizing: `[pk, sig]` for P2SLH,
/// `[pk_ml, pk_slh, sig_ml, sig_slh]` for hybrid, every item full size.
pub fn witness_template(kind: SavingsKind) -> Witness {
    match kind {
        SavingsKind::P2slh => Witness(vec![
            vec![0; SLH_PUBLIC_KEY_LEN],
            vec![0; SLH_SIGNATURE_LEN],
        ]),
        SavingsKind::Hybrid => Witness(vec![
            vec![0; PUBLIC_KEY_LEN],
            vec![0; SLH_PUBLIC_KEY_LEN],
            vec![0; SIGNATURE_LEN],
            vec![0; SLH_SIGNATURE_LEN],
        ]),
    }
}

/// The weight one signed input of `kind` adds to a transaction: outpoint, sequence and full-size
/// witness, measured on a transaction.
pub fn input_weight(kind: SavingsKind) -> u64 {
    weight_of(&witness_template(kind))
}

/// The weight one input with `witness` adds to a transaction.
pub(crate) fn weight_of(witness: &Witness) -> u64 {
    let tx = |inputs: usize| Transaction {
        version: 2,
        inputs: (0..inputs)
            .map(|_| TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: SEQUENCE_ENABLE_LOCKTIME,
                witness: witness.clone(),
            })
            .collect(),
        outputs: Vec::new(),
        lock_time: 0,
    };
    tx(2).weight().saturating_sub(tx(1).weight())
}

/// What spending one `kind` output costs at `fee_rate` units/vB.
pub fn spend_cost(kind: SavingsKind, fee_rate: u64) -> u64 {
    fee_for(input_weight(kind), fee_rate)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use crate::mnemonic::Mnemonic;
    use ltr_primitives::encode::decode;
    use ltr_primitives::lock::{p2hyb_program, p2slh_program};
    use serde_json::Value;

    #[test]
    fn paths_and_kinds() {
        // covers: [WAL-12]
        let p = SavingsPath::new(Network::Regtest, SavingsKind::Hybrid, KeyChain::Change, 7);
        assert_eq!(p.to_string(), "m/205'/1'/2'/1'/7'");
        assert_eq!(p.to_string().parse::<SavingsPath>(), Ok(p));
        assert_eq!(
            p.ml_path().unwrap().to_string(),
            "m/204'/1'/2'/1'/7'",
            "the ML-DSA half: same coin, chain and index, account 2"
        );
        let s = SavingsPath::new(Network::Main, SavingsKind::P2slh, KeyChain::Receive, 0);
        assert_eq!(s.to_string(), "m/205'/0'/3'/0'/0'");
        assert_eq!(s.ml_path(), None);
        // Not savings paths: another purpose, account, chain, or a hardened index.
        for bad in [
            [204, 1, 2, 0, 0],
            [205, 1, 0, 0, 0],
            [205, 1, 1, 0, 0],
            [205, 1, 4, 0, 0],
            [205, 1, 2, 2, 0],
            [205, 1, 2, 0, HARDENED],
        ] {
            assert_eq!(SavingsPath::from_elements(bad), None, "{bad:?}");
        }
        assert!("m/205'/1'/2'/0'".parse::<SavingsPath>().is_err());
        assert!("m/205'/1'/2'/0'/0".parse::<SavingsPath>().is_err());
        for k in SavingsKind::ALL {
            assert_eq!(SavingsKind::from_version(k.version()), Some(k));
            assert_eq!(SavingsKind::from_name(k.name()), Some(k));
            assert_eq!(SavingsKind::from_account(k.account()), Some(k));
        }
        assert_eq!(SavingsKind::from_version(1), None);
        assert_eq!(SavingsKind::Hybrid.version(), 0x04);
        assert_eq!(SavingsKind::P2slh.version(), 0x03);
    }

    #[test]
    fn weights_follow_the_witness_sizes() {
        // [LOCK-6], [LOCK-7]: one-to-one witness weight. 40 bytes of outpoint and sequence at
        // 4 WU each, then the witness: its count, and each item's length and bytes. These are
        // ADR 0016's 8,053 and 13,320 WU.
        assert_eq!(
            input_weight(SavingsKind::P2slh),
            160 + 1 + 1 + 32 + 3 + 7_856
        );
        assert_eq!(input_weight(SavingsKind::P2slh), 8_053);
        assert_eq!(
            input_weight(SavingsKind::Hybrid),
            160 + 1 + 3 + 1_952 + 1 + 32 + 3 + 3_309 + 3 + 7_856
        );
        assert_eq!(input_weight(SavingsKind::Hybrid), 13_320);
        // [POL-3]'s spend sizes: 2,014 and 3,330 vB.
        assert_eq!(spend_cost(SavingsKind::P2slh, 1), 2_014);
        assert_eq!(spend_cost(SavingsKind::Hybrid, 1), 3_330);
        // Dust is about 3× a spend at 1 unit/vB ([POL-3]).
        for k in SavingsKind::ALL {
            let cost = spend_cost(k, 1);
            assert!(
                k.dust_limit() >= 2 * cost && k.dust_limit() <= 4 * cost,
                "{k:?}"
            );
        }
    }

    #[test]
    fn key_records_round_trip() {
        let seed = Mnemonic::from_entropy(&[3; 32]).to_seed("");
        for kind in SavingsKind::ALL {
            let path = SavingsPath::new(Network::Regtest, kind, KeyChain::Receive, 1);
            let key = derive_savings(&seed, &path).public(path);
            assert_eq!(key.ml.is_some(), kind == SavingsKind::Hybrid);
            let back: SavingsKey = decode(&key.encode()).unwrap();
            assert_eq!(back, key);
            assert_eq!(key.lock().version, kind.version());
            let mut bytes = key.encode();
            bytes.push(0);
            assert!(decode::<SavingsKey>(&bytes).is_err(), "trailing bytes");
        }
    }

    #[test]
    fn matches_the_python_reference() {
        // The vectors come from scripts/vectors/slh_wallet_ref.py: plain-Python HMAC-SHA512
        // derivation, SLH-DSA key generation (slhdsa_ref.py, which passes the ACVP keyGen cases)
        // and ML-DSA key generation (mldsa_ref.py), sharing no code with this crate.
        // covers: [WAL-12]
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/wallet/slh_derivation.json"
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let seed = Mnemonic::parse(v["mnemonic"].as_str().unwrap())
            .unwrap()
            .to_seed(v["passphrase"].as_str().unwrap());
        let cases = v["cases"].as_array().unwrap();
        let mut kinds = std::collections::HashSet::new();
        for case in cases {
            let p: SavingsPath = case["path"].as_str().unwrap().parse().unwrap();
            let elements: Vec<u32> = p.elements().to_vec();
            assert_eq!(hex::encode(*derive_node(&seed, &elements)), case["node"]);
            let key = derive_savings(&seed, &p).public(p);
            assert_eq!(hex::encode(key.slh.as_bytes()), case["slh_public_key"]);
            let program = match p.kind {
                SavingsKind::P2slh => p2slh_program(&key.slh),
                SavingsKind::Hybrid => {
                    let ml = key.ml.clone().unwrap();
                    assert_eq!(
                        p.ml_path().unwrap().to_string(),
                        case["ml_path"].as_str().unwrap()
                    );
                    // The ML-DSA public key is long: the file carries its SHA-256.
                    assert_eq!(
                        hex::encode(ltr_crypto::sha256(ml.as_bytes()).as_bytes()),
                        case["ml_public_key_sha256"]
                    );
                    p2hyb_program(&ml, &key.slh)
                }
            };
            assert_eq!(hex::encode(program.as_bytes()), case["program"]);
            assert_eq!(case["version"], u64::from(p.kind.version()));
            kinds.insert(p.kind);
        }
        assert_eq!(kinds.len(), 2);
        assert!(cases.len() >= 6, "{} cases", cases.len());
    }
}
