//! The swap protocol's tagged hashes: `SHA256(SHA256(tag) ‖ SHA256(tag) ‖ data)` ([HASH-1]).
//!
//! The six tags are the ones design §2.3 adds to [HASH-2]. Until the policy-tree work (S8) lands
//! `Tag::{PtLeaf, PtBranch, PtSig, SwapPre, SwapMemo, SwapTerms}` in `ltr-crypto`, this module
//! computes them from their names; the definition is the same, so the values are the same.

use ltr_crypto::hash::{Hash256, Sha256Writer, sha256};

/// A tag of the swap protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SwapTag {
    /// The swap preimage `x` from its derived secret (design §4.1).
    SwapPre,
    /// The memo keystream (design §4.3).
    SwapMemo,
    /// Signed quotes and terms (design §3.2).
    SwapTerms,
    /// A policy-tree leaf (design §2.1).
    PtLeaf,
    /// A policy-tree inner node (design §2.1).
    PtBranch,
    /// A policy-tree signature message (design §2.2, [PT-SIG]).
    PtSig,
}

impl SwapTag {
    /// Every tag.
    pub const ALL: [Self; 6] = [
        Self::SwapPre,
        Self::SwapMemo,
        Self::SwapTerms,
        Self::PtLeaf,
        Self::PtBranch,
        Self::PtSig,
    ];

    /// The tag's name, hashed into the prefix.
    pub const fn name(self) -> &'static str {
        match self {
            Self::SwapPre => "LTR/swappre",
            Self::SwapMemo => "LTR/swapmemo",
            Self::SwapTerms => "LTR/swapterms",
            Self::PtLeaf => "LTR/ptleaf",
            Self::PtBranch => "LTR/ptbranch",
            Self::PtSig => "LTR/ptsig",
        }
    }
}

/// An incremental tagged hash.
#[derive(Clone)]
pub struct TaggedWriter(Sha256Writer);

impl TaggedWriter {
    /// Start a tagged hash under `tag`.
    pub fn new(tag: SwapTag) -> Self {
        let t = sha256(tag.name().as_bytes());
        let mut w = Sha256Writer::new();
        w.update(t.as_bytes());
        w.update(t.as_bytes());
        Self(w)
    }

    /// Absorb bytes.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Finish.
    pub fn finalize(self) -> Hash256 {
        self.0.finalize()
    }
}

/// One-shot tagged hash.
pub fn tagged(tag: SwapTag, data: &[u8]) -> Hash256 {
    let mut w = TaggedWriter::new(tag);
    w.update(data);
    w.finalize()
}

/// Plain SHA-256 (the hash lock: `H = SHA256(x)`, [PT-HASH]).
pub fn hash_lock_of(preimage: &[u8; 32]) -> [u8; 32] {
    sha256(preimage).to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_bip340_definition() {
        for tag in SwapTag::ALL {
            let t = sha256(tag.name().as_bytes());
            let mut manual = Vec::new();
            manual.extend_from_slice(t.as_bytes());
            manual.extend_from_slice(t.as_bytes());
            manual.extend_from_slice(b"data");
            assert_eq!(tagged(tag, b"data"), sha256(&manual), "{tag:?}");
        }
    }

    #[test]
    fn equal_to_the_consensus_tags() {
        use ltr_crypto::hash::{Tag, tagged_hash};
        for (mine, theirs) in [
            (SwapTag::SwapPre, Tag::SwapPre),
            (SwapTag::SwapMemo, Tag::SwapMemo),
            (SwapTag::SwapTerms, Tag::SwapTerms),
            (SwapTag::PtLeaf, Tag::PtLeaf),
            (SwapTag::PtBranch, Tag::PtBranch),
            (SwapTag::PtSig, Tag::PtSig),
        ] {
            assert_eq!(tagged(mine, b"x"), tagged_hash(theirs, b"x"), "{mine:?}");
        }
    }

    #[test]
    fn names_are_the_design_tags() {
        let names: Vec<_> = SwapTag::ALL.iter().map(|t| t.name()).collect();
        assert_eq!(
            names,
            [
                "LTR/swappre",
                "LTR/swapmemo",
                "LTR/swapterms",
                "LTR/ptleaf",
                "LTR/ptbranch",
                "LTR/ptsig"
            ]
        );
    }
}
