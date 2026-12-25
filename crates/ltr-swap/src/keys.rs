//! Swap keys and secrets, all derived from the 24 recovery words (design §4.1).
//!
//! - Bitcoin: BIP32 from the [WAL-1] seed, BIP84 account 7': deposit `m/84'/c'/7'/0/n` (P2WPKH),
//!   HTLC key `m/84'/c'/7'/1/n`; `c` is 0 on main, 1 elsewhere.
//! - Lataris leaves: `m/204'/coin'/4'/0'/n'` ([WAL-2]).
//! - Secrets: `ξ = m/206'/coin'/n'/j'` ([WAL-2] style); `x = TaggedHash("LTR/swappre", ξ_2)` of a
//!   Bitcoin pair, `ξ_4` in its place of an Ethereum pair, `k_memo = ξ_3`, `H = SHA256(x)`. Each
//!   chain has secrets of its own, so an index both have used (a wallet restored from its words
//!   starts new swaps before either restore has ended) never puts one `x` in two swaps.
//! - A maker's identity key (signs quotes and terms): ML-DSA-65 from `ξ(m/207'/coin'/0')`.
//!
//! `n` is one counter for every chain. Nothing here is stored: everything is derived again. A
//! locked wallet keeps only the keys of its open swaps ([`SwapKeys::retain`]): no seed, so no
//! other key can be derived until it is unlocked.

use std::collections::BTreeMap;

use k256::SecretKey as BtcSecret;
use ltr_crypto::mldsa::SecretKey;
use ltr_wallet::derive::{KeyChain, KeyPath, derive_key, derive_xi};
use zeroize::Zeroizing;

use crate::bip32::{ChildNumber, ExtendedPrivKey, HARDENED, compressed_public_key};
use crate::error::{Result, SwapError};
use crate::net::SwapNetworks;
use crate::tags::{SwapTag, hash_lock_of, tagged};

/// BIP84's purpose.
pub const BIP84_PURPOSE: u32 = 84;
/// The Bitcoin swap account (design §4.1, owner decision 2026-12-11).
pub const BTC_SWAP_ACCOUNT: u32 = 7;
/// The Lataris swap account under purpose 204 (accounts 2 and 3 are [WAL-12]'s).
pub const LATARIS_SWAP_ACCOUNT: u32 = 4;
/// Purpose of the swap secrets.
pub const SECRET_PURPOSE: u32 = 206;
/// Purpose of a maker's identity key.
pub const MAKER_ID_PURPOSE: u32 = 207;
/// The deposit chain of account 7' (receive, P2WPKH).
pub const DEPOSIT_CHAIN: u32 = 0;
/// The HTLC-key chain of account 7'.
pub const HTLC_CHAIN: u32 = 1;
/// `j` of the preimage's secret of a Bitcoin pair, and of the first Ethereum pairs' swaps on the test
/// networks ([`SwapKeys::evm_hash_locks`]).
pub const SECRET_PREIMAGE: u32 = 2;
/// `j` of the memo key.
pub const SECRET_MEMO: u32 = 3;
/// `j` of the preimage's secret of an Ethereum pair.
pub const SECRET_PREIMAGE_EVM: u32 = 4;

/// A secp256k1 key with its compressed public key.
#[derive(Clone)]
pub struct BtcKey {
    secret: BtcSecret,
    public: [u8; 33],
}

impl std::fmt::Debug for BtcKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BtcKey({})", hex::encode(self.public))
    }
}

impl BtcKey {
    /// From a private key.
    pub fn new(secret: BtcSecret) -> Self {
        let public = compressed_public_key(&secret);
        Self { secret, public }
    }

    /// The private key.
    pub fn secret(&self) -> &BtcSecret {
        &self.secret
    }

    /// The compressed public key.
    pub fn public(&self) -> &[u8; 33] {
        &self.public
    }
}

/// Every swap key of one wallet: from its seed, or (a locked wallet) only those of some swaps.
pub struct SwapKeys {
    networks: SwapNetworks,
    source: Source,
}

/// Where the keys come from.
enum Source {
    /// The [WAL-1] seed and the Bitcoin account key `m/84'/c'/7'`: every key.
    Seed {
        seed: Zeroizing<[u8; 64]>,
        account: ExtendedPrivKey,
    },
    /// The keys of some swaps, by index, and nothing else ([`SwapKeys::retain`]).
    Retained(BTreeMap<u32, Retained>),
}

/// One swap's keys and secrets, kept while the wallet is locked.
#[derive(Clone)]
struct Retained {
    deposit: BtcKey,
    htlc: BtcKey,
    /// The ξ the Lataris leaf key is made from.
    lataris: Zeroizing<[u8; 32]>,
    /// ξ of `m/206'/coin'/n'/2'` (the preimage's secret).
    preimage: Zeroizing<[u8; 32]>,
    /// ξ of `m/206'/coin'/n'/4'`.
    preimage_evm: Zeroizing<[u8; 32]>,
    /// The memo key.
    memo: Zeroizing<[u8; 32]>,
}

impl SwapKeys {
    /// From the [WAL-1] 64-byte seed.
    pub fn from_seed(seed: &[u8; 64], networks: SwapNetworks) -> Result<Self> {
        let account = ExtendedPrivKey::master(seed)?.derive(&[
            ChildNumber::Hardened(BIP84_PURPOSE),
            ChildNumber::Hardened(networks.bitcoin.coin_type()),
            ChildNumber::Hardened(BTC_SWAP_ACCOUNT),
        ])?;
        Ok(Self {
            networks,
            source: Source::Seed {
                seed: Zeroizing::new(*seed),
                account,
            },
        })
    }

    /// From the recovery words and passphrase.
    pub fn from_mnemonic(
        mnemonic: &ltr_wallet::Mnemonic,
        passphrase: &str,
        networks: SwapNetworks,
    ) -> Result<Self> {
        Self::from_seed(&mnemonic.to_seed(passphrase), networks)
    }

    /// Only the keys of swaps `ns`: no seed and no account key, so nothing else can be derived.
    /// What a wallet keeps while it is locked, so its open swaps can still claim and refund.
    pub fn retain(&self, ns: &[u32]) -> Result<Self> {
        let mut kept = BTreeMap::new();
        for &n in ns {
            kept.insert(n, self.retained(n)?);
        }
        Ok(Self {
            networks: self.networks,
            source: Source::Retained(kept),
        })
    }

    /// No key at all: a wallet that is locked and holds no open swap's keys (after a restart).
    /// The engine can still send what its records hold (pre-signed refunds).
    pub fn without_keys(networks: SwapNetworks) -> Self {
        Self {
            networks,
            source: Source::Retained(BTreeMap::new()),
        }
    }

    /// True when these are only some swaps' keys ([`Self::retain`]).
    pub const fn is_retained(&self) -> bool {
        matches!(self.source, Source::Retained(_))
    }

    fn retained(&self, n: u32) -> Result<Retained> {
        match &self.source {
            Source::Retained(m) => m.get(&n).cloned().ok_or_else(|| locked(n)),
            Source::Seed { seed, .. } => Ok(Retained {
                deposit: self.deposit_key(n)?,
                htlc: self.htlc_key(n)?,
                lataris: derive_xi(seed, &self.lataris_path(n)?.elements()),
                preimage: self.secret(n, SECRET_PREIMAGE)?,
                preimage_evm: self.secret(n, SECRET_PREIMAGE_EVM)?,
                memo: self.secret(n, SECRET_MEMO)?,
            }),
        }
    }

    /// The networks the keys are for.
    pub const fn networks(&self) -> SwapNetworks {
        self.networks
    }

    /// The account key `m/84'/c'/7'` (exportable as `xprv`/`tprv` for a rescue with any tool);
    /// `None` for retained keys.
    pub const fn account(&self) -> Option<&ExtendedPrivKey> {
        match &self.source {
            Source::Seed { account, .. } => Some(account),
            Source::Retained(_) => None,
        }
    }

    fn btc_key(&self, chain: u32, n: u32) -> Result<BtcKey> {
        match &self.source {
            Source::Seed { account, .. } => {
                let k = account.derive(&[
                    ChildNumber::Normal(chain),
                    ChildNumber::Normal(check_index(n)?),
                ])?;
                Ok(BtcKey::new(k.secret_key().clone()))
            }
            Source::Retained(m) => {
                let r = m.get(&n).ok_or_else(|| locked(n))?;
                Ok(if chain == DEPOSIT_CHAIN {
                    r.deposit.clone()
                } else {
                    r.htlc.clone()
                })
            }
        }
    }

    /// The deposit key `m/84'/c'/7'/0/n`.
    pub fn deposit_key(&self, n: u32) -> Result<BtcKey> {
        self.btc_key(DEPOSIT_CHAIN, n)
    }

    /// The HTLC key `m/84'/c'/7'/1/n`.
    pub fn htlc_key(&self, n: u32) -> Result<BtcKey> {
        self.btc_key(HTLC_CHAIN, n)
    }

    fn lataris_path(&self, n: u32) -> Result<KeyPath> {
        Ok(KeyPath {
            coin: self.networks.lataris_coin(),
            account: LATARIS_SWAP_ACCOUNT,
            chain: KeyChain::Receive,
            index: check_index(n)?,
        })
    }

    /// The Lataris leaf key `m/204'/coin'/4'/0'/n'`.
    pub fn lataris_key(&self, n: u32) -> Result<SecretKey> {
        match &self.source {
            Source::Seed { seed, .. } => Ok(derive_key(seed, &self.lataris_path(n)?)),
            Source::Retained(m) => {
                let r = m.get(&n).ok_or_else(|| locked(n))?;
                Ok(SecretKey::from_seed(&r.lataris))
            }
        }
    }

    fn secret(&self, n: u32, j: u32) -> Result<Zeroizing<[u8; 32]>> {
        match &self.source {
            Source::Seed { seed, .. } => Ok(derive_xi(
                seed,
                &[
                    SECRET_PURPOSE,
                    self.networks.lataris_coin(),
                    check_index(n)?,
                    j,
                ],
            )),
            Source::Retained(m) => {
                let r = m.get(&n).ok_or_else(|| locked(n))?;
                Ok(match j {
                    SECRET_PREIMAGE => r.preimage.clone(),
                    SECRET_PREIMAGE_EVM => r.preimage_evm.clone(),
                    _ => r.memo.clone(),
                })
            }
        }
    }

    fn x(&self, n: u32, j: u32) -> Result<Zeroizing<[u8; 32]>> {
        let xi = self.secret(n, j)?;
        Ok(Zeroizing::new(
            tagged(SwapTag::SwapPre, xi.as_slice()).to_bytes(),
        ))
    }

    /// The preimage `x` of swap `n` of a Bitcoin pair.
    pub fn preimage(&self, n: u32) -> Result<Zeroizing<[u8; 32]>> {
        self.x(n, SECRET_PREIMAGE)
    }

    /// The hash lock `H = SHA256(x)` of swap `n` of a Bitcoin pair.
    pub fn hash_lock(&self, n: u32) -> Result<[u8; 32]> {
        Ok(hash_lock_of(&*self.preimage(n)?))
    }

    /// The hash lock of a new swap `n` of an Ethereum pair.
    pub fn evm_hash_lock(&self, n: u32) -> Result<[u8; 32]> {
        Ok(hash_lock_of(&*self.x(n, SECRET_PREIMAGE_EVM)?))
    }

    /// The hash locks an Ethereum pair's swap `n` can have: [`Self::evm_hash_lock`]'s and, outside
    /// main (where none was made that way), the one of the first such swaps, whose secret was the
    /// Bitcoin pairs'.
    pub fn evm_hash_locks(&self, n: u32) -> Result<Vec<[u8; 32]>> {
        let mut all = vec![self.evm_hash_lock(n)?];
        if self.networks.lataris != ltr_primitives::Network::Main {
            all.push(self.hash_lock(n)?);
        }
        Ok(all)
    }

    /// The preimage of `hash_lock`, an Ethereum pair's swap `n`.
    pub fn evm_preimage(&self, n: u32, hash_lock: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
        for j in [SECRET_PREIMAGE_EVM, SECRET_PREIMAGE] {
            let x = self.x(n, j)?;
            if hash_lock_of(&x) == *hash_lock {
                return Ok(x);
            }
        }
        Err(SwapError::Key(format!(
            "the hash lock of this swap is not one of index {n}"
        )))
    }

    /// The memo key of swap `n`.
    pub fn memo_key(&self, n: u32) -> Result<Zeroizing<[u8; 32]>> {
        self.secret(n, SECRET_MEMO)
    }

    /// A maker's identity key (needs the seed).
    pub fn maker_identity(&self) -> Result<SecretKey> {
        match &self.source {
            Source::Seed { seed, .. } => {
                let xi = derive_xi(seed, &[MAKER_ID_PURPOSE, self.networks.lataris_coin(), 0]);
                Ok(SecretKey::from_seed(&xi))
            }
            Source::Retained(_) => Err(SwapError::Locked(
                "the maker identity needs the words".into(),
            )),
        }
    }
}

/// The error for an index whose keys a locked wallet does not hold.
fn locked(n: u32) -> SwapError {
    SwapError::Locked(format!("unlock it to derive the keys of swap index {n}"))
}

/// Refuse an index of 2^31 or more.
fn check_index(n: u32) -> Result<u32> {
    if n >= HARDENED {
        return Err(SwapError::Key(format!("index {n} is not below 2^31")));
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::bip32::ChildNumber::{Hardened, Normal};
    use crate::net::BtcNetwork;
    use ltr_crypto::hash::sha256;
    use ltr_primitives::Network;

    const REGTEST: SwapNetworks = SwapNetworks {
        lataris: Network::Regtest,
        bitcoin: BtcNetwork::Regtest,
    };
    const MAIN: SwapNetworks = SwapNetworks {
        lataris: Network::Main,
        bitcoin: BtcNetwork::Main,
    };

    fn seed() -> [u8; 64] {
        let mut s = [0u8; 64];
        for (i, b) in s.iter_mut().enumerate() {
            *b = u8::try_from(i).unwrap();
        }
        s
    }

    #[test]
    fn account7_paths() {
        let keys = SwapKeys::from_seed(&seed(), REGTEST).unwrap();
        let m = ExtendedPrivKey::master(&seed()).unwrap();
        let dep = m
            .derive(&[Hardened(84), Hardened(1), Hardened(7), Normal(0), Normal(5)])
            .unwrap();
        let htlc = m
            .derive(&[Hardened(84), Hardened(1), Hardened(7), Normal(1), Normal(5)])
            .unwrap();
        assert_eq!(keys.deposit_key(5).unwrap().public(), &dep.public_key());
        assert_eq!(keys.htlc_key(5).unwrap().public(), &htlc.public_key());
        let main = SwapKeys::from_seed(&seed(), MAIN).unwrap();
        assert_ne!(
            main.deposit_key(5).unwrap().public(),
            keys.deposit_key(5).unwrap().public()
        );
        assert!(keys.deposit_key(HARDENED).is_err());
    }

    #[test]
    fn preimage_hash_lock_relation() {
        let keys = SwapKeys::from_seed(&seed(), REGTEST).unwrap();
        let xi = derive_xi(&seed(), &[206, 1, 3, 2]);
        let x = keys.preimage(3).unwrap();
        assert_eq!(*x, tagged(SwapTag::SwapPre, xi.as_slice()).to_bytes());
        assert_eq!(keys.hash_lock(3).unwrap(), sha256(x.as_slice()).to_bytes());
        assert_eq!(
            *keys.memo_key(3).unwrap(),
            *derive_xi(&seed(), &[206, 1, 3, 3])
        );
        assert_ne!(keys.hash_lock(3).unwrap(), keys.hash_lock(4).unwrap());
        assert!(keys.preimage(HARDENED).is_err());
    }

    #[test]
    fn lataris_key_is_wal2_account4() {
        let keys = SwapKeys::from_seed(&seed(), REGTEST).unwrap();
        let path = KeyPath {
            coin: 1,
            account: 4,
            chain: KeyChain::Receive,
            index: 9,
        };
        assert_eq!(
            keys.lataris_key(9).unwrap().public_key(),
            derive_key(&seed(), &path).public_key()
        );
    }

    #[test]
    fn maker_identity_is_purpose_207() {
        let keys = SwapKeys::from_seed(&seed(), REGTEST).unwrap();
        let xi = derive_xi(&seed(), &[207, 1, 0]);
        assert_eq!(
            keys.maker_identity().unwrap().public_key(),
            SecretKey::from_seed(&xi).public_key()
        );
    }

    #[test]
    fn retained_keys_answer_only_their_indices() {
        let keys = SwapKeys::from_seed(&seed(), REGTEST).unwrap();
        let kept = keys.retain(&[3, 9]).unwrap();
        assert!(kept.is_retained() && !keys.is_retained());
        assert_eq!(kept.networks(), REGTEST);
        for n in [3, 9] {
            assert_eq!(
                kept.deposit_key(n).unwrap().public(),
                keys.deposit_key(n).unwrap().public()
            );
            assert_eq!(
                kept.htlc_key(n).unwrap().public(),
                keys.htlc_key(n).unwrap().public()
            );
            assert_eq!(
                kept.lataris_key(n).unwrap().public_key(),
                keys.lataris_key(n).unwrap().public_key()
            );
            assert_eq!(*kept.preimage(n).unwrap(), *keys.preimage(n).unwrap());
            assert_eq!(kept.hash_lock(n).unwrap(), keys.hash_lock(n).unwrap());
            let evm = keys.evm_hash_locks(n).unwrap();
            assert_eq!(kept.evm_hash_locks(n).unwrap(), evm);
            assert_eq!(evm.len(), 2);
            assert_ne!(evm[0], evm[1]);
            for h in &evm {
                let x = kept.evm_preimage(n, h).unwrap();
                assert_eq!(sha256(x.as_slice()).to_bytes(), *h);
            }
            assert!(kept.evm_preimage(n, &[0; 32]).is_err());
            assert_eq!(*kept.memo_key(n).unwrap(), *keys.memo_key(n).unwrap());
        }
        // Any other index needs the words (an unlock).
        for e in [
            kept.deposit_key(4).map(|_| ()),
            kept.htlc_key(4).map(|_| ()),
            kept.lataris_key(4).map(|_| ()),
            kept.preimage(4).map(|_| ()),
            kept.memo_key(4).map(|_| ()),
        ] {
            assert!(matches!(e, Err(SwapError::Locked(_))), "{e:?}");
        }
        // Retaining again keeps a subset.
        let fewer = kept.retain(&[9]).unwrap();
        assert!(fewer.deposit_key(9).is_ok() && fewer.deposit_key(3).is_err());
        assert!(
            kept.retain(&[4]).is_err(),
            "cannot retain what it does not hold"
        );
    }

    #[test]
    fn retained_keys_hold_no_seed() {
        let kept = SwapKeys::from_seed(&seed(), REGTEST)
            .unwrap()
            .retain(&[0])
            .unwrap();
        assert!(kept.account().is_none());
        assert!(matches!(kept.maker_identity(), Err(SwapError::Locked(_))));
        assert!(
            SwapKeys::from_seed(&seed(), REGTEST)
                .unwrap()
                .account()
                .is_some()
        );
    }
}
