//! A heavier chain that leaves the active one just before a change of the RandomX key, checked by the real engine
//! with one cache (`--randomxcaches 1`, `--profile small`). Its own test binary: the engine is the process's.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::Arc;

use ltr_chain::{ChainConfig, Chainstate};
use ltr_consensus::pow::{PowHasher, hash_meets_target, target_from_compact};
use ltr_consensus::testkit::{TestKey, build_block};
use ltr_consensus::{Params, params};
use ltr_primitives::{Amount, Block, BlockHeader, Network};
use ltr_randomx::RandomxEngine;

const NOW: u64 = 4_000_000_000;

fn p() -> &'static Params {
    params(Network::Regtest)
}

/// `base` and `n` more blocks, mined with `engine`.
fn grow(engine: &RandomxEngine, base: &[Block], n: usize, salt: u8) -> Vec<Block> {
    let miner = TestKey::new(salt).lock();
    let mut c = base.to_vec();
    for _ in 0..n {
        let height = u32::try_from(c.len()).unwrap();
        let parent = c[c.len() - 1].header;
        let mut b = build_block(
            p(),
            &parent,
            height,
            parent.time + 1,
            &miner,
            Amount::ZERO,
            vec![],
        );
        let seed = c[p().seed_height(height) as usize].hash();
        engine.pin(&[seed]);
        let target = target_from_compact(b.header.bits).unwrap();
        while !hash_meets_target(&engine.hash(&seed, &b.header.to_bytes()).unwrap(), target) {
            b.header.nonce += 1;
        }
        c.push(b);
    }
    c
}

#[test]
fn one_cache_is_enough_to_follow_a_heavier_chain_across_a_change_of_key() {
    // covers: [POW-2] [CHAIN-1]
    let engine = Arc::new(RandomxEngine::new(1));
    ltr_consensus::pow::set_engine(engine.clone()).unwrap();
    // The key of regtest's blocks changes at 137; the other chain leaves this one after 135.
    assert_ne!(p().seed_height(136), p().seed_height(137));
    let a = grow(&engine, &[p().genesis.clone()], 137, 1);
    let b = grow(&engine, &a[..=135], 3, 2);
    let dir = tempfile::tempdir().unwrap();
    let mut cs = Chainstate::open(dir.path(), p(), ChainConfig::default()).unwrap();
    for x in &a[1..] {
        cs.process_block(x, NOW).unwrap();
    }
    assert_eq!(cs.tip().hash, a[137].hash());

    // Block 136 of the other chain has the key before the change, which the chain needs no more.
    let headers: Vec<BlockHeader> = b[136..].iter().map(|x| x.header).collect();
    cs.process_headers(&headers, NOW).unwrap();
    for x in &b[136..] {
        cs.process_block(x, NOW).unwrap();
    }
    assert_eq!(cs.tip().hash, b[138].hash());
}
