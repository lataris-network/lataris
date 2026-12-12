//! A header from untrusted bytes (P2P `headers`): decoding, proof of work (the SHA256d stand-in of the testkit,
//! under the genesis key) and difficulty.
#![no_main]
use ltr_consensus::pow::{difficulty, target_from_compact};
use ltr_consensus::testkit::use_sha256d_pow;
use ltr_consensus::validation::check_pow;
use ltr_primitives::{BlockHeader, Network};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    use_sha256d_pow();
    if let Some(h) = ltr_fuzz::round_trip::<BlockHeader>(data) {
        for net in [Network::Main, Network::Devnet, Network::Regtest] {
            let p = ltr_consensus::params(net);
            let _ = check_pow(&h, &p.genesis_hash, p);
            let _ = difficulty(p.pow_limit, h.bits);
        }
        let _ = target_from_compact(h.bits);
    }
});
