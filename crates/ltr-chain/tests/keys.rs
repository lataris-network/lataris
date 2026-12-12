//! The RandomX key schedule in the chainstate ([POW-2], [POW-3]): every block is checked under the key its own chain
//! gives it, across epoch boundaries, ahead of the active chain and through a reorganisation. Uses the testkit's
//! key-sensitive engine, installed before anything else in this test binary.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;

use ltr_chain::{BlockOutcome, ChainConfig, ChainError, Chainstate};
use ltr_consensus::ConsensusError;
use ltr_consensus::testkit::SeedSensitivePow;
use ltr_primitives::BlockHeader;
use support::keyed::{chain, extend, p};

const NOW: u64 = 4_000_000_000;

fn install() {
    let _ = ltr_consensus::pow::set_engine(Arc::new(SeedSensitivePow::default()));
    assert_eq!(
        ltr_consensus::pow::engine().map(|e| e.name()),
        Some("seed-sensitive (tests only)")
    );
}

fn open(dir: &std::path::Path) -> Chainstate {
    Chainstate::open(dir, p(), ChainConfig::default()).unwrap()
}

#[test]
fn blocks_are_checked_under_their_own_chains_key_across_epoch_boundaries() {
    // covers: [POW-2] [POW-3]
    install();
    let dir = tempfile::tempdir().unwrap();
    let mut cs = open(dir.path());
    let c = chain(150, 1); // E = 64, G = 8: keys change at 73 (block 64) and 137 (block 128)
    for b in &c[1..] {
        assert_eq!(cs.process_block(b, NOW).unwrap(), BlockOutcome::NewTip);
    }
    assert_eq!(cs.height(), 150);
    // The tip's child is keyed by block 128; the next key (block 192) does not exist yet.
    assert_eq!(cs.pinned_keys(), &[c[128].hash()]);
    // Block 151 mined under the previous epoch's key (block 64) and not valid under block 128's: refused,
    // and not stored, as a header without proof of work.
    let mut wrong = c.clone();
    extend(&mut wrong, 1, 2);
    let mut b = wrong.pop().unwrap();
    loop {
        SeedSensitivePow::mine(&mut b.header, &c[64].hash());
        let right = SeedSensitivePow::compute(&c[128].hash(), &b.header.to_bytes());
        if !ltr_consensus::pow::hash_meets_target(&right, p().pow_limit) {
            break;
        }
        b.header.nonce += 1;
    }
    assert!(matches!(
        cs.process_block(&b, NOW),
        Err(ChainError::Invalid(ConsensusError::InsufficientWork))
    ));
    assert!(cs.entry(&b.hash()).is_none());
}

#[test]
fn headers_far_ahead_of_the_tip_are_checked_under_their_own_keys() {
    // covers: [POW-2] [P2P-4]
    install();
    let dir = tempfile::tempdir().unwrap();
    let mut cs = open(dir.path());
    let c = chain(200, 3);
    let headers: Vec<BlockHeader> = c[1..].iter().map(|b| b.header).collect();
    // The keys the node computes for a batch before it takes its lock are the right ones.
    let keys = cs.batch_keys(&headers[..100]);
    assert_eq!(keys.len(), 100);
    for (i, (h, k)) in keys.iter().enumerate() {
        let height = u32::try_from(i + 1).unwrap();
        assert_eq!(h.hash(), c[i + 1].hash());
        assert_eq!(
            *k,
            c[p().seed_height(height) as usize].hash(),
            "height {height}"
        );
    }
    for batch in headers.chunks(37) {
        cs.process_headers(batch, NOW).unwrap();
    }
    assert_eq!(cs.best_header().height, 200);
    assert_eq!(cs.height(), 0, "headers alone do not move the tip");
    // And a batch starting past the stored headers' epoch boundary still finds its keys.
    let more = {
        let mut m = c.clone();
        extend(&mut m, 30, 3);
        m
    };
    let tail: Vec<BlockHeader> = more[201..].iter().map(|b| b.header).collect();
    assert_eq!(cs.process_headers(&tail, NOW).unwrap().new, 30);
}

#[test]
fn a_reorganisation_across_an_epoch_boundary_uses_each_branchs_keys() {
    // covers: [POW-2] [CHAIN-1]
    install();
    let dir = tempfile::tempdir().unwrap();
    let mut cs = open(dir.path());
    let a = chain(140, 4);
    // B forks at block 60, below the seed height 64: its own block 64 keys its blocks from 73 on.
    let mut b = a[..=60].to_vec();
    extend(&mut b, 90, 5);
    assert_ne!(a[64].hash(), b[64].hash());
    for blk in &a[1..] {
        cs.process_block(blk, NOW).unwrap();
    }
    assert_eq!(cs.tip().hash, a[140].hash());
    for blk in &b[61..] {
        let _ = cs.process_block(blk, NOW).unwrap();
    }
    assert_eq!(
        cs.tip().hash,
        b[150].hash(),
        "the branch with more work, under its own keys"
    );
    assert_eq!(cs.pinned_keys(), &[b[128].hash()]);
    // A's block 141 cannot join B: its parent is A's tip, still keyed by A's chain, and valid there.
    let mut a2 = a.clone();
    extend(&mut a2, 1, 4);
    assert_eq!(
        cs.process_block(&a2[141], NOW).unwrap(),
        BlockOutcome::Stored
    );
}
