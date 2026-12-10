//! A block from untrusted bytes (P2P `block`, `submitblock`, the block files).
#![no_main]
use ltr_consensus::validation::check_block;
use ltr_primitives::{Block, Network};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(block) = ltr_fuzz::round_trip::<Block>(data) {
        let _ = block.hash();
        for net in [Network::Main, Network::Devnet, Network::Regtest] {
            let _ = check_block(&block, ltr_consensus::params(net));
        }
    }
});
