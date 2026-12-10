//! Compact block filters ([P2P-20]) against `testdata/p2p/filters.json`, produced by the independent
//! Python reference `scripts/vectors/filter_ref.py`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_crypto::{Hash256, siphash24};
use ltr_primitives::BlockHash;
use ltr_primitives::filter::{build, filter_hash, filter_header, matches_any};
use serde::Deserialize;

#[derive(Deserialize)]
struct File {
    siphash24: Vec<Sip>,
    filters: Vec<Case>,
}

#[derive(Deserialize)]
struct Sip {
    key: String,
    msg: String,
    out: String,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    block_hash: String,
    elements: Vec<String>,
    filter: String,
    filter_hash: String,
    header: String,
}

fn h256(s: &str) -> Hash256 {
    Hash256::from_slice(&hex::decode(s).unwrap()).unwrap()
}

#[test]
fn filters_match_the_independent_reference() {
    // covers: [P2P-20]
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/p2p/filters.json"
    );
    let file: File = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for s in &file.siphash24 {
        let key: [u8; 16] = hex::decode(&s.key).unwrap().try_into().unwrap();
        let got = siphash24(&key, &hex::decode(&s.msg).unwrap());
        assert_eq!(format!("{got:016x}"), s.out, "siphash of {}", s.msg);
    }
    let mut previous = Hash256::ZERO;
    for c in &file.filters {
        let block = BlockHash(h256(&c.block_hash));
        let mut elements: Vec<Vec<u8>> =
            c.elements.iter().map(|e| hex::decode(e).unwrap()).collect();
        elements.sort_unstable();
        elements.dedup();
        let filter = build(&block, &elements);
        assert_eq!(hex::encode(&filter), c.filter, "{}", c.name);
        assert_eq!(filter_hash(&filter), h256(&c.filter_hash), "{}", c.name);
        previous = filter_header(&filter_hash(&filter), &previous);
        assert_eq!(previous, h256(&c.header), "{}", c.name);
        // No false negatives, element by element and all together.
        for e in &elements {
            assert_eq!(
                matches_any(&filter, &block, std::slice::from_ref(e)),
                Some(true),
                "{}",
                c.name
            );
        }
        let absent = vec![b"not in any filter".to_vec(), vec![1, 0x20, 0xAB]];
        assert_eq!(
            matches_any(&filter, &block, &absent),
            Some(false),
            "{}",
            c.name
        );
        // Another block's key scrambles the set.
        if elements.len() > 2 {
            let other = BlockHash(Hash256::from_bytes([7; 32]));
            assert_ne!(build(&other, &elements), filter);
        }
    }
    // A filter cut after its count (500: three bytes) is malformed, not a miss.
    let big = file.filters.last().unwrap();
    let block = BlockHash(h256(&big.block_hash));
    let filter = hex::decode(&big.filter).unwrap();
    let some = hex::decode(&big.elements[0]).unwrap();
    assert_eq!(matches_any(&filter[..3], &block, &[some]), None);
}
