//! SHA-256, double SHA-256 and BIP340-style tagged hashes (SPEC §1).

use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

/// A 32-byte hash. Displayed as lowercase hex in natural byte order ([CONV-2]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Hash256([u8; 32]);

impl Hash256 {
    /// The all-zero hash (used for the coinbase null prevout).
    pub const ZERO: Self = Self([0; 32]);

    /// Wrap 32 raw bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Copy from a slice; `None` unless it is exactly 32 bytes.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        <[u8; 32]>::try_from(bytes).ok().map(Self)
    }

    /// The raw bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The raw bytes, by value.
    pub const fn to_bytes(self) -> [u8; 32] {
        self.0
    }

    /// True for the all-zero hash.
    pub fn is_zero(&self) -> bool {
        self.0 == [0; 32]
    }
}

impl AsRef<[u8]> for Hash256 {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash256({self})")
    }
}

/// Error parsing a [`Hash256`] from hex.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a hash is exactly 64 hex characters")]
pub struct ParseHashError;

impl FromStr for Hash256 {
    type Err = ParseHashError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut out = [0u8; 32];
        hex::decode_to_slice(s, &mut out).map_err(|_| ParseHashError)?;
        Ok(Self(out))
    }
}

fn finish(h: Sha256) -> Hash256 {
    Hash256(h.finalize().into())
}

/// `SHA256(data)`.
pub fn sha256(data: &[u8]) -> Hash256 {
    finish(Sha256::new_with_prefix(data))
}

/// `SHA256(SHA256(data))`: the proof-of-work hash ([HASH-3]).
pub fn sha256d(data: &[u8]) -> Hash256 {
    sha256(sha256(data).as_bytes())
}

/// Incremental plain SHA-256, for hashing long concatenations without building them in memory.
#[derive(Clone, Default)]
pub struct Sha256Writer(Sha256);

impl Sha256Writer {
    /// A fresh hasher.
    pub fn new() -> Self {
        Self(Sha256::new())
    }

    /// Absorb bytes.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Finish and return the hash.
    pub fn finalize(self) -> Hash256 {
        finish(self.0)
    }
}

/// The domain tags of [HASH-2]. Each purpose has its own tag; a tag is never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    /// Transaction id over the base (witness-stripped) encoding.
    Txid,
    /// Witness transaction id over the full wire encoding.
    Wtxid,
    /// Merkle inner node.
    Merkle,
    /// Signature message.
    Sighash,
    /// Single-key output program (hash of an ML-DSA-65 public key).
    P2pqh,
    /// Multisig output program (hash of a policy).
    P2pqms,
    /// Address-manager bucket placement (peer-to-peer, not consensus).
    Addrman,
    /// Signature-cache entries (node-local, not consensus).
    SigCache,
    /// A node's identity fingerprint (peer-to-peer, not consensus).
    P2pId,
    /// A peer-authentication request (peer-to-peer, not consensus).
    P2pAuth,
    /// A transaction's short id in a compact block (peer-to-peer, not consensus).
    Cmpct,
    /// A header pre-sync commitment (peer-to-peer, not consensus).
    Presync,
    /// A compact block filter's hash (peer-to-peer, not consensus).
    CFilter,
    /// A compact block filter header (peer-to-peer, not consensus).
    CFHeader,
    /// SLH-DSA output program (hash of a SLH-DSA-SHA2-128s public key, [LOCK-6]).
    P2slh,
    /// Hybrid output program (hash of an ML-DSA-65 and a SLH-DSA public key, [LOCK-7]).
    P2hyb,
    /// A policy-tree leaf ([PT-TREE]).
    PtLeaf,
    /// A policy-tree inner node, over its two children in sorted order ([PT-TREE]).
    PtBranch,
    /// The message a policy-tree signature signs: the sighash and the leaf hash ([PT-SIG]).
    PtSig,
    /// A swap secret from its wallet key (wallet, not consensus).
    SwapPre,
    /// A swap memo's keystream (wallet, not consensus).
    SwapMemo,
    /// A swap maker's signed terms (wallet, not consensus).
    SwapTerms,
}

/// How many tags [HASH-2] lists.
const TAG_COUNT: usize = 22;

impl Tag {
    /// Every tag, in a fixed order.
    pub const ALL: [Self; TAG_COUNT] = [
        Self::Txid,
        Self::Wtxid,
        Self::Merkle,
        Self::Sighash,
        Self::P2pqh,
        Self::P2pqms,
        Self::Addrman,
        Self::SigCache,
        Self::P2pId,
        Self::P2pAuth,
        Self::Cmpct,
        Self::Presync,
        Self::CFilter,
        Self::CFHeader,
        Self::P2slh,
        Self::P2hyb,
        Self::PtLeaf,
        Self::PtBranch,
        Self::PtSig,
        Self::SwapPre,
        Self::SwapMemo,
        Self::SwapTerms,
    ];

    /// The tag name hashed into the prefix.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Txid => "LTR/txid",
            Self::Wtxid => "LTR/wtxid",
            Self::Merkle => "LTR/merkle",
            Self::Sighash => "LTR/sighash",
            Self::P2pqh => "LTR/p2pqh",
            Self::P2pqms => "LTR/p2pqms",
            Self::Addrman => "LTR/addrman",
            Self::SigCache => "LTR/sigcache",
            Self::P2pId => "LTR/p2pid",
            Self::P2pAuth => "LTR/p2pauth",
            Self::Cmpct => "LTR/cmpct",
            Self::Presync => "LTR/presync",
            Self::CFilter => "LTR/cfilter",
            Self::CFHeader => "LTR/cfheader",
            Self::P2slh => "LTR/p2slh",
            Self::P2hyb => "LTR/p2hyb",
            Self::PtLeaf => "LTR/ptleaf",
            Self::PtBranch => "LTR/ptbranch",
            Self::PtSig => "LTR/ptsig",
            Self::SwapPre => "LTR/swappre",
            Self::SwapMemo => "LTR/swapmemo",
            Self::SwapTerms => "LTR/swapterms",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Txid => 0,
            Self::Wtxid => 1,
            Self::Merkle => 2,
            Self::Sighash => 3,
            Self::P2pqh => 4,
            Self::P2pqms => 5,
            Self::Addrman => 6,
            Self::SigCache => 7,
            Self::P2pId => 8,
            Self::P2pAuth => 9,
            Self::Cmpct => 10,
            Self::Presync => 11,
            Self::CFilter => 12,
            Self::CFHeader => 13,
            Self::P2slh => 14,
            Self::P2hyb => 15,
            Self::PtLeaf => 16,
            Self::PtBranch => 17,
            Self::PtSig => 18,
            Self::SwapPre => 19,
            Self::SwapMemo => 20,
            Self::SwapTerms => 21,
        }
    }

    /// The hasher state after absorbing `SHA256(tag) ‖ SHA256(tag)`, computed once per tag.
    fn midstate(self) -> &'static Sha256 {
        static MIDSTATES: [OnceLock<Sha256>; TAG_COUNT] = [const { OnceLock::new() }; TAG_COUNT];
        let Some(slot) = MIDSTATES.get(self.index()) else {
            unreachable!("Tag::index is always below TAG_COUNT")
        };
        slot.get_or_init(|| {
            let tag_hash = sha256(self.name().as_bytes());
            let mut h = Sha256::new();
            h.update(tag_hash.as_bytes());
            h.update(tag_hash.as_bytes());
            h
        })
    }
}

/// Incremental tagged hash ([HASH-1]): `SHA256(SHA256(tag) ‖ SHA256(tag) ‖ data)`.
#[derive(Clone)]
pub struct TaggedHasher(Sha256);

impl TaggedHasher {
    /// Start a tagged hash.
    pub fn new(tag: Tag) -> Self {
        Self(tag.midstate().clone())
    }

    /// Absorb bytes.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Finish and return the hash.
    pub fn finalize(self) -> Hash256 {
        finish(self.0)
    }
}

/// One-shot tagged hash ([HASH-1]).
pub fn tagged_hash(tag: Tag, data: &[u8]) -> Hash256 {
    let mut h = TaggedHasher::new(tag);
    h.update(data);
    h.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_answers() {
        // FIPS 180-4 examples.
        assert_eq!(
            sha256(b"").to_string(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc").to_string(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256d(b"abc").to_string(),
            "4f8b42c22dd3729b519ba6f68d2da7cc5b2d606d05daed5ad5128cc03e6c6358"
        );
    }

    #[test]
    fn tagged_hash_matches_definition() {
        // covers: [HASH-1]
        for tag in Tag::ALL {
            let t = sha256(tag.name().as_bytes());
            let mut manual = Vec::new();
            manual.extend_from_slice(t.as_bytes());
            manual.extend_from_slice(t.as_bytes());
            manual.extend_from_slice(b"payload");
            assert_eq!(tagged_hash(tag, b"payload"), sha256(&manual), "{tag:?}");
        }
    }

    #[test]
    fn tags_are_distinct() {
        // covers: [HASH-2]
        let mut seen = std::collections::HashSet::new();
        for tag in Tag::ALL {
            assert!(seen.insert(tagged_hash(tag, b"x")), "{tag:?} collides");
            assert_eq!(Tag::ALL[tag.index()], tag);
        }
    }

    #[test]
    fn policy_tree_and_swap_tags() {
        // covers: [HASH-2] [PT-TREE] [PT-SIG]
        let names: Vec<&str> = [
            Tag::PtLeaf,
            Tag::PtBranch,
            Tag::PtSig,
            Tag::SwapPre,
            Tag::SwapMemo,
            Tag::SwapTerms,
        ]
        .iter()
        .map(|t| t.name())
        .collect();
        assert_eq!(
            names,
            [
                "LTR/ptleaf",
                "LTR/ptbranch",
                "LTR/ptsig",
                "LTR/swappre",
                "LTR/swapmemo",
                "LTR/swapterms"
            ]
        );
        assert_eq!(Tag::ALL.len(), 22);
        let unique: std::collections::HashSet<_> = Tag::ALL.iter().map(|t| t.name()).collect();
        assert_eq!(unique.len(), Tag::ALL.len(), "a tag name is never reused");
    }

    #[test]
    fn incremental_equals_one_shot() {
        let mut h = TaggedHasher::new(Tag::Sighash);
        h.update(b"ab");
        h.update(b"cd");
        assert_eq!(h.finalize(), tagged_hash(Tag::Sighash, b"abcd"));
        let mut w = Sha256Writer::new();
        w.update(b"ab");
        w.update(b"c");
        assert_eq!(w.finalize(), sha256(b"abc"));
    }

    #[test]
    fn hex_round_trip_and_rejects() {
        // covers: [CONV-2]
        let h = sha256(b"x");
        assert_eq!(h.to_string().parse::<Hash256>(), Ok(h));
        assert!("00".parse::<Hash256>().is_err());
        assert!("zz".repeat(32).parse::<Hash256>().is_err());
        assert_eq!(Hash256::from_slice(&[0; 31]), None);
    }
}
