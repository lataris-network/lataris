//! Signature cache ([POL-10], node-local): transactions whose witnesses verified, so a transaction
//! checked on mempool entry is not verified again when its block connects.

use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, PoisonError};

use ltr_crypto::hash::{Hash256, Tag, TaggedHasher};
use ltr_primitives::{BlockHash, Encode, Transaction, TxOut};

use crate::validation::verify_tx_witnesses_with;
use crate::{ConsensusError, WitnessRules};

type Result = std::result::Result<(), ConsensusError>;

/// Default number of entries ([POL-10]): about 6 MB with the bookkeeping.
pub const DEFAULT_CAPACITY: usize = 100_000;

/// A bounded set of verified (transaction, spent outputs, network) keys; oldest evicted first.
#[derive(Debug)]
pub struct SigCache {
    capacity: usize,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    set: HashSet<Hash256>,
    order: VecDeque<Hash256>,
    hits: u64,
}

impl Default for SigCache {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl SigCache {
    /// A cache holding at most `capacity` entries (0 disables it).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        // The set holds no invariant a panic could break halfway, so a poisoned lock is still usable.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The key of [POL-10]: everything the result of [`verify_tx_witnesses_with`] depends on,
    /// the witness rules of the block's height included (one byte, [`WitnessRules::bits`]).
    pub fn key(
        tx: &Transaction,
        spent: &[TxOut],
        genesis: BlockHash,
        rules: WitnessRules,
    ) -> Hash256 {
        let mut h = TaggedHasher::new(Tag::SigCache);
        h.update(genesis.as_hash().as_bytes());
        h.update(&[rules.bits()]);
        h.update(tx.wtxid().as_hash().as_bytes());
        for out in spent {
            h.update(&out.encode());
        }
        h.finalize()
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.inner().set.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many verifications were skipped since the start.
    pub fn hits(&self) -> u64 {
        self.inner().hits
    }

    fn insert(&self, key: Hash256) {
        if self.capacity == 0 {
            return;
        }
        let mut inner = self.inner();
        while inner.order.len() >= self.capacity {
            if let Some(old) = inner.order.pop_front() {
                inner.set.remove(&old);
            }
        }
        if inner.set.insert(key) {
            inner.order.push_back(key);
        }
    }

    /// Remove `key`, saying whether it was there (and counting a hit if so).
    fn take(&self, key: &Hash256) -> bool {
        let mut inner = self.inner();
        let found = inner.set.remove(key);
        if found {
            inner.hits += 1;
        }
        found
    }

    /// Verify for the mempool under the next block's `rules`: always verifies, and remembers a
    /// success.
    pub fn verify_and_store(
        &self,
        tx: &Transaction,
        spent: &[TxOut],
        genesis: BlockHash,
        rules: WitnessRules,
    ) -> Result {
        verify_tx_witnesses_with(tx, spent, genesis, rules)?;
        self.insert(Self::key(tx, spent, genesis, rules));
        Ok(())
    }

    /// Verify for a block under its height's `rules`: a success remembered under the same rules is
    /// used (and forgotten); anything else is verified.
    pub fn verify_for_block(
        &self,
        tx: &Transaction,
        spent: &[TxOut],
        genesis: BlockHash,
        rules: WitnessRules,
    ) -> Result {
        if self.capacity > 0 && self.take(&Self::key(tx, spent, genesis, rules)) {
            return Ok(());
        }
        verify_tx_witnesses_with(tx, spent, genesis, rules)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::testkit::{TestKey, sign_p2pqh, spend};
    use crate::{WitnessRules, params};
    use ltr_primitives::{Network, OutPoint, Txid};

    /// The rules of these tests' P2PQH spends (any rules give the same answer for them).
    const R: WitnessRules = WitnessRules::BASE;

    fn signed() -> (Transaction, Vec<TxOut>, BlockHash) {
        let p = params(Network::Regtest);
        let k = TestKey::new(3);
        let spent = vec![k.out(100_000)];
        let mut tx = spend(
            &[OutPoint {
                txid: Txid::default(),
                vout: 0,
            }],
            vec![k.out(90_000)],
        );
        sign_p2pqh(&mut tx, 0, &k, &spent, p.genesis_hash);
        (tx, spent, p.genesis_hash)
    }

    #[test]
    fn a_verified_transaction_is_not_verified_again() {
        // covers: [POL-10]
        let (tx, spent, g) = signed();
        let cache = SigCache::default();
        assert!(cache.is_empty());
        cache.verify_and_store(&tx, &spent, g, R).unwrap();
        assert_eq!(cache.len(), 1);
        assert!(!cache.is_empty());
        cache.verify_for_block(&tx, &spent, g, R).unwrap();
        assert_eq!(
            (cache.hits(), cache.len()),
            (1, 0),
            "used once, then dropped"
        );
        // Not cached any more: verified again, still valid.
        cache.verify_for_block(&tx, &spent, g, R).unwrap();
        assert_eq!(cache.hits(), 1);
    }

    #[test]
    fn the_key_covers_witness_spent_outputs_and_network() {
        // covers: [POL-10]
        let (tx, spent, g) = signed();
        let cache = SigCache::default();
        cache.verify_and_store(&tx, &spent, g, R).unwrap();

        // Same txid, different witness: the wtxid differs, so it misses and fails verification.
        let mut forged = tx.clone();
        let mut items = forged.inputs[0].witness.items().to_vec();
        items[1][0] ^= 1;
        forged.inputs[0].witness = ltr_primitives::Witness(items);
        assert_eq!(forged.txid(), tx.txid());
        assert!(cache.verify_for_block(&forged, &spent, g, R).is_err());

        // Different amount spent: misses, and the signature (which commits to it) fails.
        let mut more = spent.clone();
        more[0].value = ltr_primitives::Amount::from_units(100_001);
        assert!(cache.verify_for_block(&tx, &more, g, R).is_err());

        // Another network: misses and fails.
        let other = params(Network::Devnet).genesis_hash;
        assert!(cache.verify_for_block(&tx, &spent, other, R).is_err());
        assert_eq!(cache.hits(), 0);
        assert_eq!(cache.len(), 1, "the real entry is untouched");
    }

    #[test]
    fn the_key_covers_the_witness_rules() {
        // covers: [POL-10]
        // A spend of a version 0x03 output with an empty witness: anyone-can-spend where
        // [LOCK-6] is not active ([LOCK-5]), invalid where it is. A success remembered under the
        // first rules must never answer for the second (a reorg across an activation height).
        // `ptree_validation_tests` does the same for version 0x05.
        let p = params(Network::Regtest);
        let g = p.genesis_hash;
        let spent = vec![TxOut {
            value: ltr_primitives::Amount::from_units(10_000),
            lock: ltr_primitives::OutputLock {
                version: 3,
                program: vec![7; 32],
            },
        }];
        let tx = spend(
            &[OutPoint {
                txid: Txid::default(),
                vout: 0,
            }],
            vec![TestKey::new(1).out(9_000)],
        );
        let before = WitnessRules::BASE;
        let after = WitnessRules {
            slh_dsa: true,
            ..WitnessRules::BASE
        };
        assert_ne!(
            SigCache::key(&tx, &spent, g, before),
            SigCache::key(&tx, &spent, g, after)
        );
        let cache = SigCache::default();
        cache.verify_and_store(&tx, &spent, g, before).unwrap();
        assert_eq!(cache.len(), 1);
        assert!(cache.verify_for_block(&tx, &spent, g, after).is_err());
        assert_eq!(cache.hits(), 0, "a different rule set misses");
        cache.verify_for_block(&tx, &spent, g, before).unwrap();
        assert_eq!(cache.hits(), 1);
    }

    #[test]
    fn failures_are_not_stored_and_the_size_is_bounded() {
        // covers: [POL-10]
        let (tx, spent, g) = signed();
        let cache = SigCache::new(2);
        let other = params(Network::Devnet).genesis_hash;
        assert!(cache.verify_and_store(&tx, &spent, other, R).is_err());
        assert!(cache.is_empty());
        for i in 0..5u8 {
            cache.insert(ltr_crypto::hash::sha256(&[i]));
        }
        assert_eq!(cache.len(), 2);
        assert!(
            cache.take(&ltr_crypto::hash::sha256(&[4])),
            "the newest is kept"
        );
        assert!(
            !cache.take(&ltr_crypto::hash::sha256(&[0])),
            "the oldest went first"
        );
        let off = SigCache::new(0);
        off.verify_and_store(&tx, &spent, g, R).unwrap();
        assert!(off.is_empty());
    }
}
