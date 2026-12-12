//! The consensus engine: the same hashes as the plain API, the reference path agreeing with the fast one, and the
//! cache manager's rules (pinned keys stay, other keys wait their turn).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use ltr_consensus::pow::{PowError, PowHasher};
use ltr_crypto::Hash256;
use ltr_primitives::BlockHash;
use ltr_randomx::{RandomxEngine, hash_once};

fn key(i: u8) -> BlockHash {
    BlockHash(Hash256::from_bytes([i; 32]))
}

fn header(n: u8) -> [u8; 120] {
    [n; 120]
}

#[test]
fn the_engine_hashes_as_the_plain_api_and_its_two_paths_agree() {
    let engine = RandomxEngine::new(1);
    engine.pin(&[key(1)]);
    let fast = engine.hash(&key(1), &header(9)).expect("hash");
    let reference = engine.hash_reference(&key(1), &header(9)).expect("hash");
    assert_eq!(fast, reference);
    assert_eq!(
        fast.as_bytes(),
        &hash_once(&[1; 32], &header(9), false).expect("hash")
    );
    assert!(engine.has_key(&key(1)));
}

#[test]
fn a_pinned_key_keeps_its_cache_and_other_keys_wait() {
    // One cache: the pinned key holds it, a foreign key is refused, not evicting it.
    let engine = RandomxEngine::new(1);
    engine.pin(&[key(1)]);
    engine.hash(&key(1), &header(0)).expect("hash");
    assert_eq!(
        engine.hash(&key(2), &header(0)),
        Err(PowError::Busy("every cache holds a key the chain needs"))
    );
    assert_eq!(engine.cached_keys(), vec![key(1)]);
    // The chain moves to the next epoch: the new pinned key takes the slot.
    engine.pin(&[key(2)]);
    engine.hash(&key(2), &header(0)).expect("hash");
    assert_eq!(engine.cached_keys(), vec![key(2)]);
    assert_eq!(engine.cache_count(), 1);
}

#[test]
fn caches_for_keys_the_chain_did_not_pin_are_built_at_most_once_every_ten_seconds() {
    let engine = RandomxEngine::new(2);
    engine
        .hash(&key(3), &header(0))
        .expect("the first foreign key gets a cache");
    match engine.hash(&key(4), &header(0)) {
        Err(PowError::Busy(_)) => {}
        other => panic!("a second foreign key at once must wait, got {other:?}"),
    }
    // A pinned key is never held back by that limit.
    engine.pin(&[key(5)]);
    engine.hash(&key(5), &header(0)).expect("pinned");
    assert_eq!(engine.cache_count(), 2);
}
