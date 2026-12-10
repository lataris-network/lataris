//! ASERT ([DIFF-1]) over arbitrary anchors, heights and timestamps on every network: the target
//! stays within `1..=pow_limit`, never panics, and moves the right way: a later parent time never
//! makes it harder, a higher parent height at the same time never makes it easier.
#![no_main]
use ltr_consensus::asert::{Anchor, next_bits, next_target};
use ltr_consensus::params;
use ltr_consensus::pow::{U256, target_from_compact};
use ltr_fuzz::Bytes;
use ltr_primitives::Network;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut b = Bytes::new(data);
    let net = [Network::Main, Network::Devnet, Network::Regtest][b.below(3)];
    let p = params(net);
    let anchor_time = b.u64() >> b.below(64);
    let anchor_height = b.u32() >> b.below(32);
    let parent_height = anchor_height.saturating_add(b.u32() >> b.below(32));
    let parent_time = b.u64() >> b.below(64);
    let half_life = (b.u64() >> b.below(64)).max(1);
    let anchor_target = target_from_compact(b.u32()).unwrap_or(p.pow_limit);
    let t = |height: u32, time: u64| {
        next_target(
            anchor_target,
            p.pow_limit,
            anchor_time,
            anchor_height,
            p.target_spacing,
            half_life,
            height,
            time,
        )
    };
    let here = t(parent_height, parent_time);
    assert!(here <= p.pow_limit && here > U256::ZERO, "target out of range");
    let later = t(parent_height, parent_time.saturating_add(1 + u64::from(b.u16())));
    assert!(later >= here, "a later block got a harder target");
    let higher = t(parent_height.saturating_add(1 + u32::from(b.u16())), parent_time);
    assert!(higher <= here, "more blocks in the same time got an easier target");
    // The consensus entry point on the real parameters.
    let bits = next_bits(
        p,
        parent_height,
        parent_time,
        Anchor {
            time: anchor_time,
            bits: b.u32(),
        },
    );
    let target = target_from_compact(bits).expect("next_bits gives a valid compact target");
    assert!(target <= p.pow_limit);
});
