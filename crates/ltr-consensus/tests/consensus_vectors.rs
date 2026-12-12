//! Cross-check against `testdata/consensus/consensus.json`, produced by the independent Python
//! implementation of SPEC §6 in `scripts/vectors/consensus_ref.py`.

#![allow(clippy::expect_used, clippy::unwrap_used)] // test helpers outside #[test] fns

use ltr_consensus::asert::next_target;
use ltr_consensus::params;
use ltr_consensus::pow::{U256, compact_from_target, target_from_compact};
use ltr_consensus::validation::median_time_past;
use ltr_primitives::Network;
use serde::Deserialize;

#[derive(Deserialize)]
struct File {
    compact: Vec<CompactCase>,
    asert: Vec<AsertCase>,
    subsidy: Vec<SubsidyCase>,
    supply: std::collections::BTreeMap<String, u64>,
    mtp: Vec<MtpCase>,
    genesis: std::collections::BTreeMap<String, String>,
    seed_height: Vec<SeedCase>,
}
#[derive(Deserialize)]
struct SeedCase {
    network: String,
    height: u32,
    seed_height: u32,
}
#[derive(Deserialize)]
struct CompactCase {
    bits: u32,
    target: Option<String>,
    recompact: Option<u32>,
}
#[derive(Deserialize)]
struct AsertCase {
    network: String,
    parent_height: u32,
    parent_time: u64,
    anchor_height: u32,
    anchor_time: u64,
    anchor_bits: u32,
    target: String,
    bits: u32,
}
#[derive(Deserialize)]
struct SubsidyCase {
    network: String,
    height: u32,
    units: u64,
}
#[derive(Deserialize)]
struct MtpCase {
    times: Vec<u64>,
    mtp: u64,
}

fn load() -> File {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/consensus/consensus.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("parse")
}

fn u256_hex(s: &str) -> U256 {
    U256::from_be_slice(&hex::decode(s).expect("hex"))
}

#[test]
fn compact_matches_reference() {
    // covers: [POW-1]
    for c in load().compact {
        let ours = target_from_compact(c.bits).ok();
        assert_eq!(
            ours,
            c.target.as_deref().map(u256_hex),
            "bits {:#010x}",
            c.bits
        );
        if let Some(t) = ours {
            assert_eq!(
                Some(compact_from_target(t)),
                c.recompact,
                "bits {:#010x}",
                c.bits
            );
        }
    }
}

#[test]
fn asert_matches_reference() {
    // covers: [DIFF-1]
    let cases = load().asert;
    assert!(cases.len() >= 100);
    for c in cases {
        let p = params(c.network.parse::<Network>().expect("network"));
        let anchor = target_from_compact(c.anchor_bits).expect("bits");
        let t = if c.parent_height == 0 {
            anchor // block 1 takes the genesis bits
        } else {
            assert_eq!(p.asert_anchor_height(c.parent_height), c.anchor_height);
            next_target(
                anchor,
                p.pow_limit,
                c.anchor_time,
                c.anchor_height,
                p.target_spacing,
                p.asert_half_life_after(c.parent_height),
                c.parent_height,
                c.parent_time,
            )
        };
        assert_eq!(
            t,
            u256_hex(&c.target),
            "{} h={} t={}",
            c.network,
            c.parent_height,
            c.parent_time
        );
        assert_eq!(compact_from_target(t), c.bits);
        assert_eq!(
            ltr_consensus::asert::next_bits(
                p,
                c.parent_height,
                c.parent_time,
                ltr_consensus::asert::Anchor {
                    time: c.anchor_time,
                    bits: c.anchor_bits,
                }
            ),
            c.bits
        );
    }
}

#[test]
fn supply_matches_reference() {
    // covers: [SUBSIDY-1] (ADR 0011: 21 million, summed exactly over every era)
    let supply = load().supply;
    assert_eq!(supply.len(), Network::ALL.len());
    for (name, units) in supply {
        let p = params(name.parse::<Network>().expect("network"));
        assert_eq!(p.total_supply(), units, "{name}");
    }
}

#[test]
fn subsidy_matches_reference() {
    // covers: [SUBSIDY-1]
    for c in load().subsidy {
        let p = params(c.network.parse::<Network>().expect("network"));
        assert_eq!(
            p.subsidy(c.height).units(),
            c.units,
            "{} height {}",
            c.network,
            c.height
        );
    }
}

#[test]
fn mtp_matches_reference() {
    // covers: [BLK-7]
    for c in load().mtp {
        assert_eq!(median_time_past(&c.times), c.mtp, "{:?}", c.times);
    }
}

#[test]
fn genesis_matches_reference() {
    // covers: [GEN-1]
    for (name, hash) in load().genesis {
        let p = params(name.parse().expect("network"));
        assert_eq!(p.genesis_hash.to_string(), hash, "{name}");
    }
}

#[test]
fn seed_heights_match_reference() {
    // covers: [POW-2]
    let cases = load().seed_height;
    assert!(cases.len() >= 30);
    for c in cases {
        let net: Network = c.network.parse().expect("network");
        assert_eq!(
            params(net).seed_height(c.height),
            c.seed_height,
            "{} height {}",
            c.network,
            c.height
        );
    }
}
