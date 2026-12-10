//! Compact block relay ([P2P-17]) against the independent Python reference
//! (`scripts/vectors/cmpct_ref.py`, `testdata/p2p/cmpct.json`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use ltr_crypto::Hash256;
use ltr_p2p::cmpct::{CompactBlock, GetBlockTxn, ShortIdHasher};
use ltr_primitives::encode::{Encode, decode};
use ltr_primitives::{BlockHeader, Wtxid};
use serde_json::Value;

fn load() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/p2p/cmpct.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn bytes(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().unwrap()).unwrap()
}

#[test]
fn short_ids_and_compact_blocks_match_the_reference() {
    // covers: [P2P-17]
    let f = load();
    let cases = f["cmpctblock"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for c in cases {
        let header: BlockHeader = decode(&bytes(&c["header"])).unwrap();
        let nonce: u64 = c["nonce"].as_str().unwrap().parse().unwrap();
        let hasher = ShortIdHasher::new(&header, nonce);
        let ids: Vec<String> = c["wtxids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| {
                let w = Wtxid(w.as_str().unwrap().parse::<Hash256>().unwrap());
                hex::encode(hasher.id(&w))
            })
            .collect();
        let want: Vec<String> = c["short_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, want, "nonce {nonce}");

        let raw = bytes(&c["cmpctblock"]);
        let cb: CompactBlock = decode(&raw).unwrap();
        assert_eq!(cb.header, header);
        assert_eq!(cb.nonce, nonce);
        assert_eq!(cb.short_ids.len(), want.len());
        assert_eq!(cb.prefilled.len(), 1);
        assert_eq!(cb.prefilled[0].index, 0);
        assert_eq!(cb.encode(), raw, "canonical encoding");
    }
}

#[test]
fn getblocktxn_indexes_match_the_reference() {
    // covers: [P2P-17]
    for c in load()["getblocktxn"].as_array().unwrap() {
        let raw = bytes(&c["hex"]);
        let g: GetBlockTxn = decode(&raw).unwrap();
        let want: Vec<u32> = c["indexes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| u32::try_from(i.as_u64().unwrap()).unwrap())
            .collect();
        assert_eq!(g.indexes, want);
        assert_eq!(g.encode(), raw);
    }
}
