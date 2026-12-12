//! A program that installed no proof-of-work engine accepts nothing and condemns nothing: every check fails as
//! "not checked now". (Its own test binary, so no other test can have installed an engine first; not built with the
//! `testkit` feature, whose builds fall back to the SHA256d stand-in.)
#![cfg(not(feature = "testkit"))]

use ltr_consensus::pow::PowError;
use ltr_consensus::validation::check_pow;
use ltr_consensus::{ConsensusError, params};
use ltr_primitives::Network;

#[test]
fn without_an_engine_proof_of_work_is_never_accepted_and_never_a_verdict() {
    // covers: [POW-3]
    let p = params(Network::Regtest);
    assert!(ltr_consensus::pow::engine().is_none());
    let err = check_pow(&p.genesis.header, &p.genesis_hash, p).expect_err("no engine");
    assert_eq!(err, ConsensusError::PowUnavailable(PowError::NoEngine));
    assert!(!err.is_permanent());
    // Bad bits are still bad bits: that needs no engine.
    let mut header = p.genesis.header;
    header.bits = 0x2100_FFFF;
    assert_eq!(
        check_pow(&header, &p.genesis_hash, p),
        Err(ConsensusError::TargetAboveLimit)
    );
}
