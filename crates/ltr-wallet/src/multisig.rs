//! Multisig wallets (review finding R-12, SPEC [WAL-7]).
//!
//! ML-DSA has no public derivation (ADR 0008), so a multisig setup cannot be described by
//! extended public keys. Each cosigner instead exports a watch-key bundle ([WAL-6]) of its
//! **account 1** keys; the setup is the threshold `m` and the `n` cosigner key lists, in a fixed
//! order. The address at (chain, index) pays the P2PQMS policy `m` of the `n` cosigners' keys at
//! that same index ([LOCK-3]); every cosigner derives its own key there and finds its slot.

use std::collections::HashSet;

use ltr_crypto::mldsa::{PUBLIC_KEY_LEN, PublicKey};
use ltr_primitives::encode::{Reader, write_compact_size};
use ltr_primitives::lock::MAX_MULTISIG_KEYS;
use ltr_primitives::{MultisigPolicy, Network};
use sha2::{Digest, Sha256};

use crate::derive::{KeyChain, KeyPath, coin_type};
use crate::error::{Result, WalletError};
use crate::wallet::WatchKey;

/// The account multisig keys are derived in: `m/204'/coin'/1'/chain'/index'`.
pub const MULTISIG_ACCOUNT: u32 = 1;

/// A multisig wallet's policy: `threshold` of the cosigners' keys at each index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultisigSetup {
    /// Signatures needed (`m`).
    pub threshold: u8,
    /// Each cosigner's public keys, by chain (receive, change) then index, in policy order.
    pub cosigners: Vec<[Vec<PublicKey>; 2]>,
}

fn bad(m: impl Into<String>) -> WalletError {
    WalletError::Invalid(m.into())
}

/// A multisig key path for `network`.
pub const fn multisig_path(network: Network, chain: KeyChain, index: u32) -> KeyPath {
    KeyPath {
        coin: coin_type(network),
        account: MULTISIG_ACCOUNT,
        chain,
        index,
    }
}

fn chain_slot(chain: KeyChain) -> usize {
    match chain {
        KeyChain::Receive => 0,
        KeyChain::Change => 1,
    }
}

impl MultisigSetup {
    /// A setup from each cosigner's bundle of account-1 keys (indices from 0, no gaps). Refused:
    /// fewer than 2 or more than 16 cosigners, a threshold outside `1..=n`, keys for another
    /// network or account, or the same key twice (two cosigners with one seed would make a 2-of-3
    /// spendable by one person).
    pub fn new(threshold: u8, bundles: &[Vec<WatchKey>], network: Network) -> Result<Self> {
        let n = bundles.len();
        if !(2..=MAX_MULTISIG_KEYS).contains(&n) {
            return Err(bad(format!(
                "a multisig setup needs 2 to {MAX_MULTISIG_KEYS} cosigners"
            )));
        }
        if threshold == 0 || usize::from(threshold) > n {
            return Err(bad(format!("the threshold must be 1..={n}")));
        }
        let mut s = Self {
            threshold,
            cosigners: vec![[Vec::new(), Vec::new()]; n],
        };
        s.extend(bundles, network)?;
        if s.available(KeyChain::Receive) == 0 || s.available(KeyChain::Change) == 0 {
            return Err(bad(
                "every cosigner must give at least one receive and one change key",
            ));
        }
        Ok(s)
    }

    /// Add later exports, one bundle per cosigner in setup order. A key at an index the setup
    /// has must be the same key; new keys must follow on without a gap. Returns how many keys were
    /// added.
    pub fn extend(&mut self, bundles: &[Vec<WatchKey>], network: Network) -> Result<usize> {
        if bundles.len() != self.cosigners.len() {
            return Err(bad(format!(
                "{} bundles for {} cosigners: give one per cosigner, in setup order",
                bundles.len(),
                self.cosigners.len()
            )));
        }
        let mut next = self.clone();
        let mut added = 0;
        for (c, bundle) in bundles.iter().enumerate() {
            let mut keys: Vec<(KeyPath, &PublicKey)> = Vec::with_capacity(bundle.len());
            for k in bundle {
                let path = k
                    .path
                    .ok_or_else(|| bad(format!("cosigner {c}: a key without a path")))?;
                if path.coin != coin_type(network) || path.account != MULTISIG_ACCOUNT {
                    return Err(bad(format!(
                        "cosigner {c}: key {path} is not a multisig key for this network \
                         (export with --multisig)"
                    )));
                }
                keys.push((path, &k.public_key));
            }
            keys.sort_by_key(|(p, _)| (p.chain.index(), p.index));
            let lists = next.cosigners.get_mut(c).ok_or_else(|| bad("cosigner"))?;
            for (path, pk) in keys {
                let list = lists
                    .get_mut(chain_slot(path.chain))
                    .ok_or_else(|| bad("chain"))?;
                let i = path.index as usize;
                match list.get(i) {
                    Some(have) if have == pk => {}
                    Some(_) => {
                        return Err(bad(format!(
                            "cosigner {c}: key {path} differs from the one in the setup"
                        )));
                    }
                    None if i == list.len() => {
                        list.push(pk.clone());
                        added += 1;
                    }
                    None => {
                        return Err(bad(format!(
                            "cosigner {c}: keys must follow on from index {} without a gap",
                            list.len()
                        )));
                    }
                }
            }
        }
        next.check_distinct()?;
        *self = next;
        Ok(added)
    }

    /// No key appears twice in the setup.
    fn check_distinct(&self) -> Result<()> {
        let mut seen: HashSet<&[u8]> = HashSet::new();
        for (c, lists) in self.cosigners.iter().enumerate() {
            for pk in lists.iter().flatten() {
                if !seen.insert(pk.as_bytes()) {
                    return Err(bad(format!(
                        "cosigner {c} repeats a key already in the setup: each cosigner needs its \
                         own seed"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Number of cosigners (`n`).
    pub fn n(&self) -> usize {
        self.cosigners.len()
    }

    /// Indices every cosigner has a key for on `chain`.
    pub fn available(&self, chain: KeyChain) -> u32 {
        let slot = chain_slot(chain);
        self.cosigners
            .iter()
            .map(|l| l.get(slot).map_or(0, Vec::len))
            .min()
            .map_or(0, |m| u32::try_from(m).unwrap_or(u32::MAX))
    }

    /// The policy at `chain`/`index`, if every cosigner has a key there.
    pub fn policy(&self, chain: KeyChain, index: u32) -> Option<MultisigPolicy> {
        let slot = chain_slot(chain);
        let i = usize::try_from(index).ok()?;
        let keys: Option<Vec<PublicKey>> = self
            .cosigners
            .iter()
            .map(|l| l.get(slot).and_then(|v| v.get(i)).cloned())
            .collect();
        MultisigPolicy::new(self.threshold, keys?).ok()
    }

    /// A name of the setup, the same in every wallet made from it (each cosigner's, the
    /// coordinator's, an offline signer's) that holds the same keys: the first 20 bytes, in hex, of
    /// SHA-256 over `"lataris multisig setup v2"`, the threshold, the number of cosigners, and for
    /// each cosigner in setup order and each chain (receive, change) the number of keys and every
    /// key, in index order. Every key batch is in it (review finding M6): two wallets that show
    /// the same id hold the same keys for every address, and a key replaced in any batch, or a
    /// batch one wallet has and the other lacks, gives another id. It names a setup so two
    /// machines can see they hold the same one; it is no secret. Earlier releases showed its first
    /// 16 digits only.
    pub fn id(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"lataris multisig setup v2");
        h.update([self.threshold, u8::try_from(self.n()).unwrap_or(u8::MAX)]);
        for lists in &self.cosigners {
            for list in lists {
                h.update(u32::try_from(list.len()).unwrap_or(u32::MAX).to_le_bytes());
                for pk in list {
                    h.update(pk.as_bytes());
                }
            }
        }
        hex::encode(h.finalize().get(..20).unwrap_or_default())
    }

    /// The cosigner whose key at index 0 of each chain is `receive0` / `change0`.
    pub fn slot_of(&self, receive0: &PublicKey, change0: &PublicKey) -> Option<usize> {
        self.cosigners
            .iter()
            .position(|l| l[0].first() == Some(receive0) && l[1].first() == Some(change0))
    }

    /// `m ‖ n ‖ per cosigner, per chain: count ‖ keys`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.threshold, u8::try_from(self.n()).unwrap_or(u8::MAX)];
        for lists in &self.cosigners {
            for list in lists {
                write_compact_size(&mut out, list.len() as u64);
                for pk in list {
                    out.extend_from_slice(pk.as_bytes());
                }
            }
        }
        out
    }

    /// Parse [`MultisigSetup::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let corrupt = || WalletError::Db("multisig setup".into());
        let mut r = Reader::new(bytes);
        let threshold = r.u8().map_err(|_| corrupt())?;
        let n = usize::from(r.u8().map_err(|_| corrupt())?);
        if !(2..=MAX_MULTISIG_KEYS).contains(&n) || threshold == 0 || usize::from(threshold) > n {
            return Err(corrupt());
        }
        let mut cosigners = Vec::with_capacity(n);
        for _ in 0..n {
            let mut lists = [Vec::new(), Vec::new()];
            for list in &mut lists {
                let k = r.length("keys", 10_000_000).map_err(|_| corrupt())?;
                for _ in 0..k {
                    let b = r.take(PUBLIC_KEY_LEN).map_err(|_| corrupt())?;
                    list.push(PublicKey::from_slice(b).map_err(|_| corrupt())?);
                }
            }
            cosigners.push(lists);
        }
        r.finish().map_err(|_| corrupt())?;
        Ok(Self {
            threshold,
            cosigners,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::derive::derive_key;
    use crate::mnemonic::Mnemonic;

    fn bundle(m: u8, count: u32) -> Vec<WatchKey> {
        let seed = Mnemonic::from_entropy(&[m; 32]).to_seed("");
        KeyChain::ALL
            .into_iter()
            .flat_map(|chain| (0..count).map(move |i| (chain, i)))
            .map(|(chain, i)| {
                let path = multisig_path(Network::Regtest, chain, i);
                WatchKey {
                    path: Some(path),
                    public_key: derive_key(&seed, &path).public_key(),
                }
            })
            .collect()
    }

    #[test]
    fn the_setup_id_covers_every_key_batch() {
        let setup = |n: u32| {
            MultisigSetup::new(2, &[bundle(1, n), bundle(2, n)], Network::Regtest).unwrap()
        };
        let a = setup(2);
        assert_eq!(a.id(), setup(2).id(), "the same keys, the same id");
        assert_eq!(a.id().len(), 40, "20 bytes in hex");
        // A key of a later batch (index 1) replaced: the id used to stay the same.
        let mut b = a.clone();
        b.cosigners[1][0][1] = bundle(3, 2)[1].public_key.clone();
        assert_ne!(a.id(), b.id());
        // One wallet with a batch more than the other: told apart.
        assert_ne!(a.id(), setup(3).id());
    }
}
