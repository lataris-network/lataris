//! RandomX-LTR known answers (SPEC [POW-4]): the vectors of `testdata/randomx/vectors.json`, each computed by the
//! JIT and by the interpreter, which must agree with each other and with the file. The file's answers were also
//! computed by go-randomx (`scripts/randomx_cross.sh`), an implementation that shares no code with this one.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::PathBuf;
use std::sync::Arc;

use ltr_randomx::{Cache, LightVm, Options, hash_once};
use serde_json::Value;

fn vectors() -> Vec<Value> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/randomx/vectors.json");
    let text = std::fs::read_to_string(&path).expect("testdata/randomx/vectors.json");
    let doc: Value = serde_json::from_str(&text).expect("JSON");
    doc["vectors"].as_array().expect("vectors").clone()
}

fn bytes(v: &Value, field: &str) -> Vec<u8> {
    if let Some(h) = v.get(format!("{field}_hex")) {
        return hex::decode(h.as_str().expect("hex")).expect("hex");
    }
    v.get(field)
        .and_then(Value::as_str)
        .expect("each vector has the field, as text or hex")
        .as_bytes()
        .to_vec()
}

#[test]
fn the_lataris_vectors_hold_under_the_jit_and_the_interpreter() {
    let vectors = vectors();
    assert!(vectors.len() >= 8, "at least 8 known answers");
    // One cache per key, shared by a JIT and an interpreter VM, as the node uses them.
    let mut last_key: Option<Vec<u8>> = None;
    let mut vms: Option<(LightVm, LightVm)> = None;
    for v in &vectors {
        let key = bytes(v, "key");
        let input = bytes(v, "input");
        let expect = v["hash"].as_str().expect("hash");
        if last_key.as_ref() != Some(&key) {
            let jit_cache = Arc::new(Cache::new(&key, &Options::default()).expect("cache"));
            let interp = Options::reference();
            let int_cache = Arc::new(Cache::new(&key, &interp).expect("cache"));
            vms = Some((
                LightVm::new(jit_cache, &Options::default()).expect("vm"),
                LightVm::new(int_cache, &interp).expect("vm"),
            ));
            last_key = Some(key);
        }
        let (jit, int) = vms.as_mut().expect("vms");
        assert_eq!(
            hex::encode(jit.hash(&input).expect("hash")),
            expect,
            "JIT, {}",
            v["name"]
        );
        assert_eq!(
            hex::encode(int.hash(&input).expect("hash")),
            expect,
            "interpreter, {}",
            v["name"]
        );
    }
}

/// The salt took effect: upstream's own first version-2 answer (`src/tests/tests.cpp`, "test key 000" and "This is
/// a test") belongs to the stock salt, so this build must not give it.
#[test]
fn the_lataris_salt_changes_the_hash() {
    let upstream_v2 = "22ec6b861b3eb23686b2efbad69513c967ecfce80983df66c9c5b4fbfb4cdb6f";
    let ours = hash_once(b"test key 000", b"This is a test", true).expect("hash");
    assert_ne!(hex::encode(ours), upstream_v2);
    assert_eq!(
        ours,
        hash_once(b"test key 000", b"This is a test", false).expect("hash")
    );
}

/// The pipelined calls the miner uses (`hash_first`, `hash_next`, `hash_last`) give the same answers as single
/// hashes.
#[test]
fn pipelined_hashes_equal_single_hashes() {
    let cache = Arc::new(Cache::new(b"pipeline key", &Options::default()).expect("cache"));
    let mut single = LightVm::new(Arc::clone(&cache), &Options::default()).expect("vm");
    let mut piped = LightVm::new(cache, &Options::default()).expect("vm");
    let inputs: [&[u8]; 4] = [b"nonce 0", b"nonce 1", b"nonce 2", b"nonce 3"];
    let expect: Vec<[u8; 32]> = inputs
        .iter()
        .map(|i| single.hash(i).expect("hash"))
        .collect();
    assert!(
        piped.hash_next(b"too early").is_err(),
        "hash_next needs hash_first"
    );
    piped.hash_first(inputs[0]).expect("first");
    let mut got = Vec::new();
    for next in &inputs[1..] {
        got.push(piped.hash_next(next).expect("next"));
    }
    got.push(piped.hash_last().expect("last"));
    assert_eq!(got, expect);
    assert!(piped.hash_last().is_err(), "the pipeline ended");
}

/// A VM moved to another cache hashes under the new key (the node re-points pooled VMs this way).
#[test]
fn a_light_vm_rekeyed_to_another_cache_hashes_under_the_new_key() {
    let a = Arc::new(Cache::new(b"key a", &Options::default()).expect("cache"));
    let b = Arc::new(Cache::new(b"key b", &Options::default()).expect("cache"));
    let mut vm = LightVm::new(Arc::clone(&a), &Options::default()).expect("vm");
    let under_a = vm.hash(b"header").expect("hash");
    vm.set_cache(Arc::clone(&b)).expect("rekey");
    let under_b = vm.hash(b"header").expect("hash");
    assert_ne!(under_a, under_b);
    assert_eq!(under_b, hash_once(b"key b", b"header", true).expect("hash"));
    assert_eq!(vm.cache_key(), b"key b");
}
