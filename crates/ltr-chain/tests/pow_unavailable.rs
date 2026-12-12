//! A proof-of-work engine that cannot hash now (no memory for a cache, or every cache spoken for) never makes the
//! chainstate condemn a header: it is not stored, not marked invalid, and accepted once the engine can hash.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ltr_chain::{ChainConfig, ChainError, Chainstate};
use ltr_consensus::ConsensusError;
use ltr_consensus::pow::{PowError, PowHasher};
use ltr_consensus::testkit::SeedSensitivePow;
use ltr_crypto::Hash256;
use ltr_primitives::{BlockHash, BlockHeader, HEADER_SIZE};
use support::keyed::{chain, p};

const NOW: u64 = 4_000_000_000;

/// The key-sensitive stand-in, refusing every key but genesis while `BUSY` is set.
struct Busy;
static BUSY: AtomicBool = AtomicBool::new(false);

impl PowHasher for Busy {
    fn name(&self) -> &'static str {
        "busy (tests only)"
    }
    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        if BUSY.load(Ordering::Relaxed) && *seed != p().genesis_hash {
            return Err(PowError::Busy("every cache holds a key the chain needs"));
        }
        Ok(SeedSensitivePow::compute(seed, header))
    }
}

#[test]
fn a_header_the_engine_cannot_hash_now_is_deferred_not_condemned() {
    // covers: [POW-3]
    let _ = ltr_consensus::pow::set_engine(Arc::new(Busy));
    let dir = tempfile::tempdir().unwrap();
    let mut cs = Chainstate::open(dir.path(), p(), ChainConfig::default()).unwrap();
    let c = chain(80, 1); // block 73 is the first keyed by block 64
    let headers: Vec<BlockHeader> = c[1..].iter().map(|b| b.header).collect();
    cs.process_headers(&headers[..72], NOW).unwrap();
    BUSY.store(true, Ordering::Relaxed);
    let err = cs.process_headers(&headers[72..], NOW).expect_err("busy");
    assert!(
        matches!(
            err,
            ChainError::Invalid(ConsensusError::PowUnavailable(PowError::Busy(_)))
        ),
        "{err}"
    );
    assert!(
        cs.entry(&c[73].hash()).is_none(),
        "not stored, not marked failed"
    );
    assert_eq!(cs.best_header().height, 72);
    BUSY.store(false, Ordering::Relaxed);
    assert_eq!(cs.process_headers(&headers[72..], NOW).unwrap().new, 8);
    assert_eq!(cs.best_header().height, 80);
}
