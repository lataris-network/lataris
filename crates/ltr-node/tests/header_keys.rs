//! Which RandomX keys the node asks its engine for, and when it hashes at all ([POW-2], [POW-3]):
//! keys come from stored headers, and the cheap checks come first. Its own test binary: it installs an engine that hashes only under pinned keys,
//! as the real one does while its caches are taken.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ltr_chain::ChainError;
use ltr_consensus::pow::{PowError, PowHasher};
use ltr_consensus::testkit::{SeedSensitivePow, TestKey, build_block};
use ltr_consensus::{ConsensusError, Params, params};
use ltr_crypto::Hash256;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Amount, Block, BlockHash, BlockHeader, HEADER_SIZE, Network};

/// Hashes like [`SeedSensitivePow`], under the pinned keys only.
#[derive(Default)]
struct PinnedOnly {
    pinned: Mutex<Vec<BlockHash>>,
    hashes: Mutex<u64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PowHasher for PinnedOnly {
    fn name(&self) -> &'static str {
        "pinned keys only (tests only)"
    }

    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        if !lock(&self.pinned).contains(seed) {
            return Err(PowError::Busy("not a pinned key"));
        }
        *lock(&self.hashes) += 1;
        Ok(SeedSensitivePow::compute(seed, header))
    }

    fn pin(&self, keys: &[BlockHash]) {
        *lock(&self.pinned) = keys.to_vec();
    }
}

/// The engine, for one test at a time: its pins are the process's.
fn engine() -> (Arc<PinnedOnly>, MutexGuard<'static, ()>) {
    static ENGINE: std::sync::OnceLock<Arc<PinnedOnly>> = std::sync::OnceLock::new();
    static ONE: Mutex<()> = Mutex::new(());
    let one = lock(&ONE);
    let e = ENGINE.get_or_init(|| {
        let e = Arc::new(PinnedOnly::default());
        ltr_consensus::pow::set_engine(e.clone()).expect("the first engine");
        e
    });
    (Arc::clone(e), one)
}

fn p() -> &'static Params {
    params(Network::Regtest)
}

/// Genesis and `n` blocks, each mined under the key its own chain gives it.
fn chain(n: u32, salt: u8) -> Vec<Block> {
    let miner = TestKey::new(salt).lock();
    let mut c = vec![p().genesis.clone()];
    for height in 1..=n {
        let parent = c[c.len() - 1].header;
        let time = parent.time + 1;
        let mut b = build_block(p(), &parent, height, time, &miner, Amount::ZERO, vec![]);
        let seed = c[p().seed_height(height) as usize].hash();
        SeedSensitivePow::mine(&mut b.header, &seed);
        c.push(b);
    }
    c
}

fn headers(c: &[Block]) -> Vec<BlockHeader> {
    c.iter().map(|b| b.header).collect()
}

fn node(dir: &std::path::Path) -> Node {
    Node::open(NodeConfig::new(dir, Network::Regtest)).expect("open")
}

/// Every key the engine holds pinned is the chain's own: genesis or a stored header.
fn pins_are_stored(node: &Node, e: &PinnedOnly) {
    let st = node.state();
    let pinned = lock(&e.pinned).clone();
    for k in &pinned {
        assert!(st.chain.entry(k).is_some(), "{k} is not a stored header");
    }
    assert_eq!(pinned, st.chain.pinned_keys(), "the chain knows its pins");
}

#[test]
fn a_header_batch_across_epochs_is_checked_in_one_go() {
    // covers: [POW-2] [P2P-4]
    let (e, _one) = engine();
    let dir = tempfile::tempdir().unwrap();
    let node = node(dir.path());
    // Regtest's epoch is 64 blocks, its lag 8: the keys change at 73, 137 and 201.
    let c = chain(230, 1);
    let before = *lock(&e.hashes);
    let out = node.submit_headers(&headers(&c[1..])).expect("stored");
    assert_eq!(out.new, 230);
    assert_eq!(out.last, Some(c[230].hash()));
    assert_eq!(*lock(&e.hashes) - before, 230, "one hash a header");
    pins_are_stored(&node, &e);
    // The same batch again, and one that starts with stored headers.
    assert_eq!(node.submit_headers(&headers(&c[1..])).unwrap().new, 0);
    let mut longer = chain(300, 1);
    assert_eq!(longer[230].hash(), c[230].hash());
    let out = node.submit_headers(&headers(&longer[200..])).unwrap();
    assert_eq!(out.new, 70);
    assert_eq!(out.last, Some(longer.pop().unwrap().hash()));
}

#[test]
fn a_batch_after_a_known_invalid_header_is_read_to_its_end() {
    // covers: [P2P-4]
    let (_e, _one) = engine();
    let dir = tempfile::tempdir().unwrap();
    let node = node(dir.path());
    let c = chain(90, 6);
    // The invalid header is past the change of key at 73, so the key of those after it stays pinned.
    node.submit_headers(&headers(&c[1..80])).expect("stored");
    node.invalidate_block(c[75].hash()).expect("invalidate");
    // The first header not stored yet is stored as the child of a failed one.
    assert!(matches!(
        node.submit_headers(&headers(&c[1..])),
        Err(ChainError::InvalidAncestor(h)) if h == c[80].hash()
    ));
    assert!(matches!(
        node.submit_headers(&headers(&c[1..81])),
        Err(ChainError::KnownInvalid(h)) if h == c[75].hash()
    ));
}

#[test]
fn keys_come_from_stored_headers() {
    // covers: [POW-2]
    let (e, _one) = engine();
    let dir = tempfile::tempdir().unwrap();
    let node = node(dir.path());
    let c = chain(100, 2);
    // A chain whose first header misses its target.
    let mut unmined = headers(&c[1..]);
    while ltr_consensus::pow::hash_meets_target(
        &SeedSensitivePow::compute(&p().genesis_hash, &unmined[0].to_bytes()),
        p().pow_limit,
    ) {
        unmined[0].nonce += 1;
    }
    for i in 1..unmined.len() {
        unmined[i].prev_hash = unmined[i - 1].hash();
    }
    let pins = lock(&e.pinned).clone();
    assert!(matches!(
        node.submit_headers(&unmined),
        Err(ChainError::Invalid(ConsensusError::InsufficientWork))
    ));
    assert_eq!(*lock(&e.pinned), pins, "nothing new is pinned");
    pins_are_stored(&node, &e);
    // The chain itself syncs as before.
    assert_eq!(node.submit_headers(&headers(&c[1..])).unwrap().new, 100);
    pins_are_stored(&node, &e);
}

#[test]
fn a_header_that_fails_a_cheap_check_is_not_hashed() {
    // covers: [POW-3] [BLK-8]
    let (e, _one) = engine();
    let dir = tempfile::tempdir().unwrap();
    let node = node(dir.path());
    let mut c = chain(3, 3);
    c[3].header.time = ltr_node::now() + 100_000;
    let hashes = || *lock(&e.hashes);
    let before = hashes();
    assert!(matches!(
        node.submit_headers(&headers(&c[1..])),
        Err(ChainError::Invalid(ConsensusError::TimeTooNew { .. }))
    ));
    assert_eq!(hashes() - before, 2, "the two headers before it");
    assert!(node.state().chain.entry(&c[2].hash()).is_some());
    let before = hashes();
    assert!(matches!(
        node.submit_block(&c[3]),
        Err(ChainError::Invalid(ConsensusError::TimeTooNew { .. }))
    ));
    assert_eq!(hashes(), before);
}

#[test]
fn headers_after_the_first_on_an_invalid_chain_are_not_hashed() {
    // covers: [POW-3] [P2P-4]
    let (e, _one) = engine();
    let dir = tempfile::tempdir().unwrap();
    let node = node(dir.path());
    let c = chain(60, 7);
    node.submit_headers(&headers(&c[1..11])).expect("stored");
    node.invalidate_block(c[5].hash()).expect("invalidate");
    let before = *lock(&e.hashes);
    assert!(matches!(
        node.submit_headers(&headers(&c[11..])),
        Err(ChainError::InvalidAncestor(h)) if h == c[11].hash()
    ));
    assert_eq!(*lock(&e.hashes) - before, 1, "only the one that is stored");
}
