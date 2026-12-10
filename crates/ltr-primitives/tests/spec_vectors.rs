//! Cross-check against `testdata/consensus/primitives.json`, produced by the independent Python
//! implementation of SPEC §1–§5 in `scripts/vectors/spec_ref.py`.

#![allow(clippy::expect_used, clippy::unwrap_used)] // test helpers outside #[test] fns

use ltr_crypto::{Hash256, Tag, merkle_root, tagged_hash};
use ltr_primitives::{
    Amount, BlockHash, BlockHeader, Encode, OutPoint, OutputLock, SighashCache, Transaction, TxIn,
    TxOut, Txid, Witness, decode,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct File {
    genesis: String,
    tagged_hash: std::collections::BTreeMap<String, String>,
    transactions: Vec<Case>,
    merkle: Vec<MerkleCase>,
    header: HeaderCase,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    tx: JTx,
    spent: Option<Vec<JOut>>,
    expect: Expect,
}

#[derive(Deserialize)]
struct JTx {
    version: u32,
    inputs: Vec<JIn>,
    outputs: Vec<JOut>,
    lock_time: u64,
}

#[derive(Deserialize)]
struct JIn {
    txid: String,
    vout: u32,
    sequence: u32,
    witness: Vec<String>,
}

#[derive(Deserialize)]
struct JOut {
    value: u64,
    version: u8,
    program: String,
}

#[derive(Deserialize)]
struct Expect {
    base_hex: String,
    wire_hex: String,
    txid: String,
    wtxid: String,
    weight: u64,
    sighash: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct MerkleCase {
    leaves: Vec<String>,
    root: String,
}

#[derive(Deserialize)]
struct HeaderCase {
    fields: JHeader,
    hex: String,
    hash: String,
}

#[derive(Deserialize)]
struct JHeader {
    version: u32,
    prev_hash: String,
    merkle_root: String,
    witness_root: String,
    time: u64,
    bits: u32,
    nonce: u64,
}

fn unhex(s: &str) -> Vec<u8> {
    hex::decode(s).expect("hex")
}

fn hash(s: &str) -> Hash256 {
    s.parse().expect("hash")
}

fn out(o: &JOut) -> TxOut {
    TxOut {
        value: Amount::from_units(o.value),
        lock: OutputLock {
            version: o.version,
            program: unhex(&o.program),
        },
    }
}

fn tx(j: &JTx) -> Transaction {
    Transaction {
        version: j.version,
        inputs: j
            .inputs
            .iter()
            .map(|i| TxIn {
                prevout: OutPoint::new(Txid(hash(&i.txid)), i.vout),
                sequence: i.sequence,
                witness: Witness(i.witness.iter().map(|w| unhex(w)).collect()),
            })
            .collect(),
        outputs: j.outputs.iter().map(out).collect(),
        lock_time: j.lock_time,
    }
}

fn load() -> File {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/consensus/primitives.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("parse")
}

#[test]
fn tagged_hashes_match_reference() {
    let f = load();
    for tag in Tag::ALL {
        assert_eq!(
            tagged_hash(tag, b"abc").to_string(),
            f.tagged_hash[tag.name()],
            "{}",
            tag.name()
        );
    }
}

#[test]
fn transactions_match_reference() {
    // covers: [TX-1] [TX-2] [SIG-1]
    let f = load();
    let genesis = BlockHash(hash(&f.genesis));
    assert_eq!(f.transactions.len(), 3);
    for case in &f.transactions {
        let t = tx(&case.tx);
        let e = &case.expect;
        assert_eq!(
            hex::encode(t.encode_base()),
            e.base_hex,
            "{} base",
            case.name
        );
        assert_eq!(hex::encode(t.encode()), e.wire_hex, "{} wire", case.name);
        assert_eq!(t.txid().to_string(), e.txid, "{} txid", case.name);
        assert_eq!(t.wtxid().to_string(), e.wtxid, "{} wtxid", case.name);
        assert_eq!(t.weight(), e.weight, "{} weight", case.name);
        assert_eq!(
            decode::<Transaction>(&unhex(&e.wire_hex)).as_ref(),
            Ok(&t),
            "{} decode",
            case.name
        );
        if let (Some(spent), Some(expected)) = (&case.spent, &e.sighash) {
            let spent: Vec<TxOut> = spent.iter().map(out).collect();
            let cache = SighashCache::new(&t, &spent, genesis).expect("cache");
            for (i, want) in expected.iter().enumerate() {
                assert_eq!(
                    &cache.sighash(i).expect("idx").to_string(),
                    want,
                    "{} sighash {i}",
                    case.name
                );
            }
        }
    }
}

#[test]
fn merkle_matches_reference() {
    let f = load();
    for case in &f.merkle {
        let leaves: Vec<Hash256> = case.leaves.iter().map(|l| hash(l)).collect();
        assert_eq!(
            merkle_root(&leaves).expect("non-empty").to_string(),
            case.root,
            "{} leaves",
            leaves.len()
        );
    }
}

#[test]
fn header_matches_reference() {
    let f = load();
    let j = &f.header.fields;
    let h = BlockHeader {
        version: j.version,
        prev_hash: BlockHash(hash(&j.prev_hash)),
        merkle_root: hash(&j.merkle_root),
        witness_root: hash(&j.witness_root),
        time: j.time,
        bits: j.bits,
        nonce: j.nonce,
    };
    assert_eq!(hex::encode(h.to_bytes()), f.header.hex);
    assert_eq!(h.hash().to_string(), f.header.hash);
}
