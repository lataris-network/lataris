//! Security review D, M1, with the real RandomX-LTR engine set up as the Android app sets it up (two caches, each
//! dropped as soon as its key is no longer pinned: `apps/mobile/src-tauri/src/pow.rs`): a peer's fork, with more
//! claimed work than the tip or with less, cannot have the light client build a cache for a key of the fork's own,
//! nor drop the active chain's.
//!
//! A test binary of its own: the engine is installed once per process, before anything asks for one.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::Arc;

use ltr_consensus::ConsensusError;
use ltr_consensus::pow::{PowHasher, hash_meets_target, target_from_compact};
use ltr_crypto::Hash256;
use ltr_light::HeaderError;
use ltr_light::headers::{Branch, Connected, HeaderChain};
use ltr_primitives::{BlockHash, BlockHeader, Network};
use ltr_randomx::RandomxEngine;

const NET: Network = Network::Regtest;

/// Grow `chain` (every header from genesis, genesis first) to height `to`, each header 60 s after the last, mined by
/// `miner` under the key [POW-2] gives its height; the headers at the heights in `fake` miss their target instead.
/// `tag` makes chains differ.
fn grow(chain: &mut Vec<BlockHeader>, to: u32, tag: u8, fake: &[u32], miner: &RandomxEngine) {
    let p = ltr_consensus::params(NET);
    let target = target_from_compact(p.pow_limit_bits).unwrap();
    while chain.len() <= to as usize {
        let height = u32::try_from(chain.len()).unwrap();
        let prev = *chain.last().unwrap();
        let key = chain[p.seed_height(height) as usize].hash();
        miner.pin(&[key]);
        let mut h = BlockHeader {
            version: prev.version,
            prev_hash: prev.hash(),
            merkle_root: Hash256::from_bytes([tag; 32]),
            witness_root: Hash256::from_bytes([3; 32]),
            time: prev.time + 60,
            bits: p.pow_limit_bits,
            nonce: 0,
        };
        let meets = !fake.contains(&height);
        while hash_meets_target(&miner.hash(&key, &h.to_bytes()).unwrap(), target) != meets {
            h.nonce += 1;
        }
        chain.push(h);
    }
}

fn sorted(mut keys: Vec<BlockHash>) -> Vec<BlockHash> {
    keys.sort_by_key(|k| *k.0.as_bytes());
    keys
}

#[test]
fn a_peer_s_fork_with_a_key_of_its_own_builds_no_cache() {
    let p = ltr_consensus::params(NET);
    let engine = Arc::new(RandomxEngine::new(2).holding_only_pinned());
    let shared: Arc<dyn PowHasher> = engine.clone();
    ltr_consensus::pow::set_engine(shared).expect("the first engine of this process");
    // Mining has an engine of its own, so the light client's engine holds only what the client asked for.
    let miner = RandomxEngine::new(2);
    // The honest chain to 140: blocks 1 to 72 keyed by genesis, 73 to 136 by block 64, 137 on by block 128.
    let mut a = vec![p.genesis.header];
    grow(&mut a, 140, 1, &[], &miner);
    let now = p.genesis.header.time + 200 * 60;
    let dir = tempfile::tempdir().unwrap();
    let mut chain = HeaderChain::open(dir.path(), NET).unwrap();
    chain
        .connect(&a[1..=129], &mut Branch::default(), &[], now)
        .unwrap();
    assert_eq!(
        chain
            .connect(&a[130..=130], &mut Branch::default(), &[], now)
            .unwrap(),
        Connected::Extended { from: 130, to: 130 }
    );
    let a64 = a[64].hash();
    assert_eq!(engine.cached_keys(), vec![a64], "the tip's key only");

    // A fork from block 120 to 150, more claimed work than the tip's 130: blocks 121 to 136 keyed by block 64 (the
    // active chain's), 137 on by the fork's own block 128. Block 121 has no proof of work; the rest is mined.
    let mut fork = a[..=120].to_vec();
    grow(&mut fork, 150, 2, &[121], &miner);
    let got = chain.connect(&fork[121..], &mut Branch::default(), &[], now);
    assert!(
        matches!(
            got,
            Err(HeaderError::Invalid(ConsensusError::InsufficientWork))
        ),
        "{got:?}"
    );
    assert_eq!(
        engine.cached_keys(),
        vec![a64],
        "no cache for the fork's key, and the active chain's kept"
    );

    // The active chain crosses its next key change: both of its keys are held.
    chain
        .connect(&a[131..=140], &mut Branch::default(), &[], now)
        .unwrap();
    let a128 = a[128].hash();
    assert_eq!(sorted(engine.cached_keys()), sorted(vec![a64, a128]));

    // A valid fork from block 126 to 139, less work than the tip's 140, keyed by block 64 and then by its own block
    // 128: kept without RandomX.
    let mut weaker = a[..=126].to_vec();
    grow(&mut weaker, 139, 3, &[], &miner);
    assert_eq!(
        chain
            .connect(&weaker[127..], &mut Branch::default(), &[], now)
            .unwrap(),
        Connected::Weaker { more: false }
    );
    assert_eq!(
        sorted(engine.cached_keys()),
        sorted(vec![a64, a128]),
        "no cache for the weaker fork's key, and the active chain's kept"
    );
    assert_eq!(chain.tip().hash, a[140].hash());
}
