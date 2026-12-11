//! Policy-tree leaves ([PT-LEAF]) and paths ([PT-TREE]) from untrusted bytes.
//!
//! Properties: a leaf that decodes encodes back to exactly the same bytes (the canonical
//! re-encoding oracle of [SER-6]), its fields rebuild the same leaf, and its hash is the tagged
//! hash of those bytes; folding any bytes as a path never panics and gives a root exactly when
//! they are a whole number of hashes, at most 8.
#![no_main]
use libfuzzer_sys::fuzz_target;
use ltr_primitives::ptree::{MAX_PATH_LEN, PolicyLeaf, fold_path, leaf_hash};

fuzz_target!(|data: &[u8]| {
    if let Ok(leaf) = PolicyLeaf::from_bytes(data) {
        assert_eq!(leaf.to_bytes(), data, "a leaf has exactly one encoding");
        assert_eq!(leaf.encoded_len(), data.len());
        assert_eq!(leaf.hash(), leaf_hash(data));
        let again = PolicyLeaf::new(
            leaf.threshold(),
            leaf.keys().to_vec(),
            leaf.relative(),
            leaf.absolute(),
            leaf.hash_lock(),
        )
        .expect("a decoded leaf is a valid leaf");
        assert_eq!(again, leaf);
    }
    let root = fold_path(leaf_hash(data), data);
    assert_eq!(
        root.is_some(),
        data.len() % 32 == 0 && data.len() <= MAX_PATH_LEN,
        "{} bytes",
        data.len()
    );
});
