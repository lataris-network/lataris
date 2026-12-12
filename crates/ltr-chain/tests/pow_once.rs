//! A header's proof of work is computed once ([POW-3], ADR 0022): headers first, then their blocks, costs no second
//! hash, and a header failing a cheap check costs none. Its own test binary: it counts the engine's calls.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use ltr_chain::{ChainConfig, ChainError, Chainstate};
use ltr_consensus::ConsensusError;
use ltr_consensus::testkit::SeedSensitivePow;
use ltr_primitives::BlockHeader;
use support::keyed::{chain, p};

const NOW: u64 = 4_000_000_000;

#[test]
fn a_header_is_hashed_once_and_cheap_failures_are_not_hashed() {
    // covers: [POW-3]
    let engine = Arc::new(SeedSensitivePow::default());
    let _ = ltr_consensus::pow::set_engine(engine.clone());
    let dir = tempfile::tempdir().unwrap();
    let mut cs = Chainstate::open(dir.path(), p(), ChainConfig::default()).unwrap();
    let c = chain(20, 1);
    let calls = || engine.calls.load(Ordering::Relaxed);
    let headers: Vec<BlockHeader> = c[1..].iter().map(|b| b.header).collect();
    let before = calls();
    cs.process_headers(&headers, NOW).unwrap();
    let after_headers = calls();
    assert_eq!(after_headers - before, 20, "one hash a header");
    for b in &c[1..] {
        cs.process_block(b, NOW).unwrap();
    }
    assert_eq!(
        calls(),
        after_headers,
        "blocks of stored headers are not hashed again"
    );
    // Wrong bits fail before any hash.
    let mut bad = c[20].header;
    bad.prev_hash = c[20].hash();
    bad.bits = 0x2100_FFFF;
    let before = calls();
    assert!(matches!(
        cs.process_headers(&[bad], NOW),
        Err(ChainError::Invalid(ConsensusError::TargetAboveLimit))
    ));
    assert_eq!(calls(), before);
}
