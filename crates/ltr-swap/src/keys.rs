//! Swap keys and secrets, all derived from the 24 recovery words (design §4.1).
//!
//! - Bitcoin: BIP32 from the [WAL-1] seed, BIP84 account 7': deposit `m/84'/c'/7'/0/n` (P2WPKH),
//!   HTLC key `m/84'/c'/7'/1/n`; `c` is 0 on main, 1 elsewhere.
//! - Lataris leaves: `m/204'/coin'/4'/0'/n'` ([WAL-2]).
//! - Secrets: `ξ = m/206'/coin'/n'/j'` ([WAL-2] style); `x = TaggedHash("LTR/swappre", ξ_2)`,
//!   `k_memo = ξ_3`, `H = SHA256(x)`.
//! - A maker's identity key (signs quotes and terms): ML-DSA-65 from `ξ(m/207'/coin'/0')`.
//!
//! `n` is one counter for every chain. Nothing here is stored: everything is derived again.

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
/// `j` of the preimage's secret.
pub const SECRET_PREIMAGE: u32 = 2;
/// `j` of the memo key.
pub const SECRET_MEMO: u32 = 3;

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

/// Every swap key of one wallet.
pub struct SwapKeys {
    seed: Zeroizing<[u8; 64]>,
    networks: SwapNetworks,
    account: ExtendedPrivKey,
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
            seed: Zeroizing::new(*seed),
            networks,
            account,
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

    /// The networks the keys are for.
    pub const fn networks(&self) -> SwapNetworks {
        self.networks
    }

    /// The account key `m/84'/c'/7'` (exportable as `xprv`/`tprv` for a rescue with any tool).
    pub fn account(&self) -> &ExtendedPrivKey {
        &self.account
    }

    fn btc_key(&self, chain: u32, n: u32) -> Result<BtcKey> {
        let k = self.account.derive(&[
            ChildNumber::Normal(chain),
            ChildNumber::Normal(check_index(n)?),
        ])?;
        Ok(BtcKey::new(k.secret_key().clone()))
    }

    /// The deposit key `m/84'/c'/7'/0/n`.
    pub fn deposit_key(&self, n: u32) -> Result<BtcKey> {
        self.btc_key(DEPOSIT_CHAIN, n)
    }

    /// The HTLC key `m/84'/c'/7'/1/n`.
    pub fn htlc_key(&self, n: u32) -> Result<BtcKey> {
        self.btc_key(HTLC_CHAIN, n)
    }

    /// The Lataris leaf key `m/204'/coin'/4'/0'/n'`.
    pub fn lataris_key(&self, n: u32) -> Result<SecretKey> {
        let path = KeyPath {
            coin: self.networks.lataris_coin(),
            account: LATARIS_SWAP_ACCOUNT,
            chain: KeyChain::Receive,
            index: check_index(n)?,
        };
        Ok(derive_key(&self.seed, &path))
    }

    fn secret(&self, n: u32, j: u32) -> Result<Zeroizing<[u8; 32]>> {
        Ok(derive_xi(
            &self.seed,
            &[
                SECRET_PURPOSE,
                self.networks.lataris_coin(),
                check_index(n)?,
                j,
            ],
        ))
    }

    /// The preimage `x` of swap `n`.
    pub fn preimage(&self, n: u32) -> Result<Zeroizing<[u8; 32]>> {
        let xi = self.secret(n, SECRET_PREIMAGE)?;
        Ok(Zeroizing::new(
            tagged(SwapTag::SwapPre, xi.as_slice()).to_bytes(),
        ))
    }

    /// The hash lock `H = SHA256(x)` of swap `n`.
    pub fn hash_lock(&self, n: u32) -> Result<[u8; 32]> {
        Ok(hash_lock_of(&*self.preimage(n)?))
    }

    /// The memo key of swap `n`.
    pub fn memo_key(&self, n: u32) -> Result<Zeroizing<[u8; 32]>> {
        self.secret(n, SECRET_MEMO)
    }

    /// A maker's identity key.
    pub fn maker_identity(&self) -> SecretKey {
        let xi = derive_xi(
            &self.seed,
            &[MAKER_ID_PURPOSE, self.networks.lataris_coin(), 0],
        );
        SecretKey::from_seed(&xi)
    }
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
            keys.maker_identity().public_key(),
            SecretKey::from_seed(&xi).public_key()
        );
    }
}
