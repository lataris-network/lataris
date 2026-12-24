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
fn a_pinned_key_comes_first_and_other_keys_wait() {
    // One cache: a foreign key gets one turn, the pinned key takes its place back, and the next foreign key waits.
    let engine = RandomxEngine::new(1);
    engine.pin(&[key(1)]);
    engine.hash(&key(1), &header(0)).expect("hash");
    engine.hash(&key(2), &header(0)).expect("the first turn");
    engine.hash(&key(1), &header(0)).expect("pinned");
    assert!(matches!(
        engine.hash(&key(2), &header(0)),
        Err(PowError::Busy(_))
    ));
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

#[test]
fn released_caches_go_and_are_built_again_when_a_key_is_needed() {
    // A phone in the background gives its 256 MiB back (docs/ANDROID.md); the next header builds the cache again.
    let engine = RandomxEngine::new(2);
    engine.pin(&[key(6)]);
    let first = engine.hash(&key(6), &header(1)).expect("hash");
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(
        engine.release_idle(std::time::Duration::from_secs(60)),
        0,
        "used moments ago: kept"
    );
    assert_eq!(engine.release_idle(std::time::Duration::from_millis(10)), 1);
    assert_eq!(engine.cache_count(), 0);
    assert!(!engine.has_key(&key(6)));
    assert_eq!(engine.hash(&key(6), &header(1)).expect("rebuilt"), first);
    assert_eq!(engine.cache_count(), 1);
    assert_eq!(
        engine.release_idle(std::time::Duration::ZERO),
        1,
        "zero: every cache"
    );
}

#[test]
fn holding_only_pinned_keys_keeps_a_second_cache_only_while_a_key_change_needs_it() {
    let engine = RandomxEngine::new(2).holding_only_pinned();
    // A batch crossing an epoch pins both keys: both caches are kept.
    engine.pin(&[key(7), key(8)]);
    engine.hash(&key(7), &header(0)).expect("hash");
    engine.hash(&key(8), &header(0)).expect("hash");
    assert_eq!(engine.cache_count(), 2);
    // The next batch needs the new key only: the old key's cache goes at once.
    engine.pin(&[key(8)]);
    assert_eq!(engine.cached_keys(), vec![key(8)]);
    // An engine that keeps unpinned caches (a node serving forks) keeps it.
    let node = RandomxEngine::new(2);
    node.pin(&[key(7), key(8)]);
    node.hash(&key(7), &header(0)).expect("hash");
    node.hash(&key(8), &header(0)).expect("hash");
    node.pin(&[key(8)]);
    assert_eq!(node.cache_count(), 2);
}

#[test]
fn the_engine_reports_what_its_fast_path_turned_out_to_be() {
    // Unknown until it has made a machine; then what that machine is.
    let engine = RandomxEngine::new(1);
    assert_eq!(engine.fast_path_jit(), None);
    engine.pin(&[key(5)]);
    engine.hash(&key(5), &header(1)).expect("hash");
    let made = ltr_randomx::LightVm::new(
        std::sync::Arc::new(
            ltr_randomx::Cache::new(&[5; 32], &ltr_randomx::Options::default()).expect("cache"),
        ),
        &ltr_randomx::Options::default(),
    )
    .expect("vm");
    assert_eq!(engine.fast_path_jit(), Some(made.jit()));
    // An engine told to use the interpreter says so.
    let slow = RandomxEngine::with_options(1, ltr_randomx::Options::reference());
    slow.pin(&[key(5)]);
    slow.hash(&key(5), &header(1)).expect("hash");
    assert_eq!(slow.fast_path_jit(), Some(false));
}
