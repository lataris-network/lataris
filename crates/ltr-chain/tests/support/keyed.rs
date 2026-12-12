//! Chains mined under their RandomX keys ([POW-2]) with the key-sensitive stand-in engine of the testkit.

use ltr_consensus::testkit::{SeedSensitivePow, TestKey, build_block};
use ltr_consensus::{Params, params};
use ltr_primitives::{Amount, Block, Network};

pub fn p() -> &'static Params {
    params(Network::Regtest)
}

/// Extend `chain` (which starts with genesis) by `n` blocks paying key `salt`, each mined under the key its own chain
/// gives it: the id of its ancestor at the seed height.
pub fn extend(chain: &mut Vec<Block>, n: u32, salt: u8) {
    let miner = TestKey::new(salt);
    for _ in 0..n {
        let parent = chain.last().expect("genesis").clone();
        let height = u32::try_from(chain.len()).expect("height");
        let mut b = build_block(
            p(),
            &parent.header,
            height,
            parent.header.time + 1,
            &miner.lock(),
            Amount::ZERO,
            vec![],
        );
        let seed = chain[p().seed_height(height) as usize].hash();
        SeedSensitivePow::mine(&mut b.header, &seed);
        chain.push(b);
    }
}

/// A fresh chain of `n` blocks on genesis.
pub fn chain(n: u32, salt: u8) -> Vec<Block> {
    let mut c = vec![p().genesis.clone()];
    extend(&mut c, n, salt);
    c
}
