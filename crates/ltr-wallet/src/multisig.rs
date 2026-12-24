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

use crate::derive::{KeyChain, KeyPath, coin_type, derive_key};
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

/// What the screens name a setup by ([`MultisigSetup::ids`]): hashes over every key, so a wallet
/// keeps them for as long as its setup stays the same ([`crate::Wallet::multisig_ids`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupIds {
    /// The setup's fingerprint ([`MultisigSetup::id`]).
    pub setup: String,
    /// Each cosigner's key id, in setup order ([`MultisigSetup::key_ids`]).
    pub cosigners: Vec<String>,
}

/// A refusal of a setup or a batch, by `reason` (docs/RPC.md), naming the cosigner where one is
/// at fault.
fn bad(reason: &'static str, m: impl Into<String>) -> WalletError {
    WalletError::reasoned(reason, m)
}

/// [`bad`] about cosigner `c` (its place in the setup, from 0).
fn bad_cosigner(reason: &'static str, c: usize, m: impl Into<String>) -> WalletError {
    bad(reason, m).with_arg("cosigner", c as u64)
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

/// The multisig keys (account 1) `start..start + count` on each chain, receive then change, that
/// `seed` derives for `network`: a cosigner's bundle ([WAL-7]).
pub fn multisig_keys(seed: &[u8; 64], network: Network, start: u32, count: u32) -> Vec<WatchKey> {
    let end = start.saturating_add(count);
    KeyChain::ALL
        .into_iter()
        .flat_map(|chain| (start..end).map(move |i| (chain, i)))
        .map(|(chain, i)| {
            let path = multisig_path(network, chain, i);
            WatchKey {
                path: Some(path),
                public_key: derive_key(seed, &path).public_key(),
            }
        })
        .collect()
}

/// A name of one cosigner's keys, the same wherever they are: the first 20 bytes, in hex, of
/// SHA-256 over `"lataris multisig cosigner v2"` and, for every key in order of its chain (0
/// receive, 1 change) and index, the chain (one byte), the index (u32 LE) and the key. Two lists
/// show the same id only when they hold the same keys at the same places, so a key file's id and
/// its place's in a setup agree while the setup holds that file's keys and no later batch.
fn cosigner_key_id<'a>(keys: impl Iterator<Item = (KeyChain, u32, &'a PublicKey)>) -> String {
    let mut h = Sha256::new();
    h.update(b"lataris multisig cosigner v2");
    for (chain, index, pk) in keys {
        h.update([u8::from(chain == KeyChain::Change)]);
        h.update(index.to_le_bytes());
        h.update(pk.as_bytes());
    }
    hex::encode(h.finalize().get(..20).unwrap_or_default())
}

/// The id of a cosigner's bundle, over every key of it, whatever their order in the file (SPEC
/// [WAL-7]); none for a bundle with no keys, or with a key that names no path.
pub fn bundle_key_id(keys: &[WatchKey]) -> Option<String> {
    let mut list = keys
        .iter()
        .map(|k| k.path.map(|p| (p.chain, p.index, &k.public_key)))
        .collect::<Option<Vec<_>>>()?;
    if list.is_empty() {
        return None;
    }
    list.sort_by_key(|(chain, index, _)| (chain_slot(*chain), *index));
    Some(cosigner_key_id(list.into_iter()))
}

impl MultisigSetup {
    /// A setup from each cosigner's bundle of account-1 keys (indices from 0, no gaps). Refused:
    /// fewer than 2 or more than 16 cosigners, a threshold outside `1..=n`, keys for another
    /// network or account, or the same key twice (two cosigners with one seed would make a 2-of-3
    /// spendable by one person).
    pub fn new(threshold: u8, bundles: &[Vec<WatchKey>], network: Network) -> Result<Self> {
        let n = bundles.len();
        if !(2..=MAX_MULTISIG_KEYS).contains(&n) {
            return Err(bad(
                "multisig_cosigner_count",
                format!("a multisig setup needs 2 to {MAX_MULTISIG_KEYS} cosigners"),
            )
            .with_arg("max", MAX_MULTISIG_KEYS as u64));
        }
        if threshold == 0 || usize::from(threshold) > n {
            return Err(bad(
                "multisig_threshold",
                format!("the threshold must be 1..={n}"),
            )
            .with_arg("cosigners", n as u64));
        }
        let mut s = Self {
            threshold,
            cosigners: vec![[Vec::new(), Vec::new()]; n],
        };
        s.extend(bundles, network)?;
        if s.available(KeyChain::Receive) == 0 || s.available(KeyChain::Change) == 0 {
            return Err(bad(
                "multisig_keys_missing",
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
            return Err(bad(
                "multisig_bundle_count",
                format!(
                    "{} bundles for {} cosigners: give one per cosigner, in setup order",
                    bundles.len(),
                    self.cosigners.len()
                ),
            )
            .with_arg("given", bundles.len() as u64)
            .with_arg("cosigners", self.cosigners.len() as u64));
        }
        let mut next = self.clone();
        let mut added = 0;
        for (c, bundle) in bundles.iter().enumerate() {
            let mut keys: Vec<(KeyPath, &PublicKey)> = Vec::with_capacity(bundle.len());
            for k in bundle {
                let path = k.path.ok_or_else(|| {
                    bad_cosigner(
                        "multisig_key_invalid",
                        c,
                        format!("cosigner {c}: a key without a path"),
                    )
                })?;
                if path.coin != coin_type(network) || path.account != MULTISIG_ACCOUNT {
                    return Err(bad_cosigner(
                        "multisig_key_invalid",
                        c,
                        format!(
                            "cosigner {c}: key {path} is not a multisig key for this network \
                             (export with --multisig)"
                        ),
                    ));
                }
                keys.push((path, &k.public_key));
            }
            keys.sort_by_key(|(p, _)| (p.chain.index(), p.index));
            // One key per address: a file that names one twice has another key id than its setup.
            if let Some([(path, _), _]) = keys
                .windows(2)
                .find(|w| matches!(w, [(a, _), (b, _)] if a == b))
            {
                return Err(bad_cosigner(
                    "multisig_key_twice",
                    c,
                    format!("cosigner {c}: the bundle names key {path} twice"),
                ));
            }
            let lists = next
                .cosigners
                .get_mut(c)
                .ok_or_else(|| WalletError::Invalid("cosigner".into()))?;
            for (path, pk) in keys {
                let list = lists
                    .get_mut(chain_slot(path.chain))
                    .ok_or_else(|| WalletError::Invalid("chain".into()))?;
                let i = path.index as usize;
                match list.get(i) {
                    Some(have) if have == pk => {}
                    Some(_) => {
                        return Err(bad_cosigner(
                            "multisig_key_differs",
                            c,
                            format!("cosigner {c}: key {path} differs from the one in the setup"),
                        ));
                    }
                    None if i == list.len() => {
                        list.push(pk.clone());
                        added += 1;
                    }
                    None => {
                        return Err(bad_cosigner(
                            "multisig_key_gap",
                            c,
                            format!(
                                "cosigner {c}: keys must follow on from index {} without a gap",
                                list.len()
                            ),
                        )
                        .with_arg("from", list.len() as u64));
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
                    return Err(bad_cosigner(
                        "multisig_key_repeated",
                        c,
                        format!(
                            "cosigner {c} repeats a key already in the setup: each cosigner needs \
                             its own seed"
                        ),
                    ));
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

    /// Each cosigner's key id ([`bundle_key_id`]) over every key the setup holds of it, in setup
    /// order.
    pub fn key_ids(&self) -> Vec<String> {
        self.cosigners
            .iter()
            .map(|lists| {
                cosigner_key_id(
                    KeyChain::ALL
                        .into_iter()
                        .zip(lists)
                        .flat_map(|(chain, list)| {
                            list.iter()
                                .zip(0_u32..)
                                .map(move |(pk, index)| (chain, index, pk))
                        }),
                )
            })
            .collect()
    }

    /// The setup's fingerprint and its cosigners' key ids.
    pub fn ids(&self) -> SetupIds {
        SetupIds {
            setup: self.id(),
            cosigners: self.key_ids(),
        }
    }

    /// Cosigner `slot`'s keys as its bundle carries them (receive, then change, by index): what
    /// a setup backup holds, so the setup can be made again from it.
    pub fn bundle(&self, slot: usize, network: Network) -> Option<Vec<WatchKey>> {
        let lists = self.cosigners.get(slot)?;
        let mut out = Vec::new();
        for chain in KeyChain::ALL {
            let list = lists.get(chain_slot(chain))?;
            for (i, pk) in list.iter().enumerate() {
                out.push(WatchKey {
                    path: Some(multisig_path(network, chain, u32::try_from(i).ok()?)),
                    public_key: pk.clone(),
                });
            }
        }
        Some(out)
    }

    /// The cosigner whose key at index 0 of each chain is `receive0` / `change0`.
    pub fn slot_of(&self, receive0: &PublicKey, change0: &PublicKey) -> Option<usize> {
        self.cosigners
            .iter()
            .position(|l| l[0].first() == Some(receive0) && l[1].first() == Some(change0))
    }

    /// The slot whose keys `seed` derives ([WAL-7]): its keys at index 0 of each chain find it,
    /// and every key of it must then be the one the words derive there (review finding M6).
    /// Refused: `multisig_not_a_cosigner`, or `multisig_own_key_differs`.
    pub fn signer_slot(&self, seed: &[u8; 64], network: Network) -> Result<usize> {
        let first = |chain| derive_key(seed, &multisig_path(network, chain, 0)).public_key();
        let slot = self
            .slot_of(&first(KeyChain::Receive), &first(KeyChain::Change))
            .ok_or_else(|| {
                bad(
                    "multisig_not_a_cosigner",
                    "this mnemonic's multisig keys are not among the cosigners",
                )
            })?;
        self.check_own_keys(slot, seed, network, [0, 0])?;
        Ok(slot)
    }

    /// Refuse a setup whose slot `slot` (this cosigner's) holds, from index `from` on each chain,
    /// a key `seed` does not derive there (review finding M6): a bundle altered on its way, or
    /// another wallet's.
    pub(crate) fn check_own_keys(
        &self,
        slot: usize,
        seed: &[u8; 64],
        network: Network,
        from: [usize; 2],
    ) -> Result<()> {
        let lists = self
            .cosigners
            .get(slot)
            .ok_or_else(|| WalletError::Invalid("no such cosigner".into()))?;
        for (chain, (list, start)) in KeyChain::ALL.into_iter().zip(lists.iter().zip(from)) {
            for (i, pk) in list.iter().enumerate().skip(start) {
                let path = multisig_path(network, chain, u32::try_from(i).unwrap_or(u32::MAX));
                if derive_key(seed, &path).public_key() != *pk {
                    return Err(bad_cosigner(
                        "multisig_own_key_differs",
                        slot,
                        format!(
                            "cosigner {slot}'s bundle, this wallet's own, has a key at {path} that \
                             its recovery words do not derive: the bundle was altered or is another \
                             wallet's"
                        ),
                    ));
                }
            }
        }
        Ok(())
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
        // Another key at a later index: another id.
        let mut b = a.clone();
        b.cosigners[1][0][1] = bundle(3, 2)[1].public_key.clone();
        assert_ne!(a.id(), b.id());
        // One wallet with a batch more than the other: told apart.
        assert_ne!(a.id(), setup(3).id());
    }

    #[test]
    fn a_key_id_covers_every_key_of_the_file() {
        let file = bundle(1, 3);
        let id = bundle_key_id(&file).unwrap();
        assert_eq!(id.len(), 40, "20 bytes in hex");
        // The same in the setup that holds the file, and whatever the order of its keys.
        let setup = MultisigSetup::new(2, &[file.clone(), bundle(2, 3)], Network::Regtest).unwrap();
        assert_eq!(setup.key_ids()[0], id);
        assert_eq!(
            Some(setup.key_ids()[1].clone()),
            bundle_key_id(&bundle(2, 3))
        );
        let mut turned = file.clone();
        turned.reverse();
        assert_eq!(bundle_key_id(&turned).unwrap(), id);
        // Any one key replaced, on either chain, or a key fewer: another id.
        let other = bundle(3, 3);
        for i in 0..file.len() {
            let mut changed = file.clone();
            changed[i].public_key = other[i].public_key.clone();
            assert_ne!(bundle_key_id(&changed).unwrap(), id, "key {i}");
            let mut fewer = file.clone();
            fewer.remove(i);
            assert_ne!(bundle_key_id(&fewer).unwrap(), id, "without key {i}");
        }
        // Two keys in each other's place are other keys.
        let mut swapped = file.clone();
        swapped[1].public_key = file[2].public_key.clone();
        swapped[2].public_key = file[1].public_key.clone();
        assert_ne!(bundle_key_id(&swapped).unwrap(), id);
        assert_eq!(bundle_key_id(&[]), None);
    }
}
