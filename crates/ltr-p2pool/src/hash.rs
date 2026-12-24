//! The share chain's tagged hashes (§12, item 1). They are not in `ltr_crypto::Tag`: that list is [HASH-2]'s, the
//! chain's own, and this design changes no rule of Lataris. The construction is [HASH-1]'s.

use ltr_crypto::{Hash256, Sha256Writer, sha256};

/// The chain id's tag.
pub(crate) const CHAIN: &str = "LTR/p2pchain";
/// The share data commitment's tag.
pub(crate) const SHARE: &str = "LTR/p2pshare";
/// The lottery seed's tag.
pub(crate) const LOTTERY: &str = "LTR/p2plottery";
/// The pot order's tag.
pub(crate) const LOT_ORDER: &str = "LTR/p2plotorder";

/// `SHA256(SHA256(tag) ‖ SHA256(tag) ‖ parts…)`.
pub(crate) fn tagged(tag: &str, parts: &[&[u8]]) -> Hash256 {
    let t = sha256(tag.as_bytes());
    let mut w = Sha256Writer::new();
    w.update(t.as_bytes());
    w.update(t.as_bytes());
    for p in parts {
        w.update(p);
    }
    w.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_construction_as_the_chain_tags() {
        let data = b"some data";
        assert_eq!(
            tagged("LTR/merkle", &[&data[..4], &data[4..]]),
            ltr_crypto::tagged_hash(ltr_crypto::Tag::Merkle, data)
        );
    }
}
