//! Policy-tree outputs (version 0x05, ADR 0019): leaves, their hashes and the tree walk
//! ([PT-TREE], [PT-LEAF]).
//!
//! This crate knows no chain state: whether a network gives version 0x05 this meaning is decided in
//! `ltr-consensus` ([`crate::lock::LockKind::Reserved`] until then, [LOCK-5]).
//!
//! ```text
//! leaf_v0 = 0x00 ‖ m u8 ‖ n u8 ‖ n × (0x01 ‖ pk[1952]) ‖ relative u32 ‖ absolute u64
//! leaf_v1 = 0x01 ‖ (the same body) ‖ hash_lock[32]
//! leaf_hash = TaggedHash("LTR/ptleaf", leaf)      B(a, b) = TaggedHash("LTR/ptbranch", min ‖ max)
//! ```

use ltr_crypto::hash::{Hash256, Tag, TaggedHasher, tagged_hash};
use ltr_crypto::{PUBLIC_KEY_LEN, PublicKey};

/// Leaf version 0: keys and timelocks.
pub const LEAF_V0: u8 = 0x00;
/// Leaf version 1: version 0 and a 32-byte SHA-256 hash lock ([PT-HASH]).
pub const LEAF_V1: u8 = 0x01;
/// The only key type a leaf holds: an ML-DSA-65 public key ([PT-LEAF]).
pub const KEY_TYPE_ML_DSA: u8 = 0x01;
/// Most keys in one leaf ([PT-LEAF]).
pub const MAX_LEAF_KEYS: usize = 16;
/// Longest path in bytes: 8 sibling hashes ([PT-TREE]).
pub const MAX_PATH_LEN: usize = 8 * 32;
/// Bit 22 of `relative`: the value counts units of 512 seconds, not blocks ([TX-9]).
pub const RELATIVE_TIME_FLAG: u32 = 1 << 22;
/// The low 16 bits of `relative`: its value.
pub const RELATIVE_VALUE_MASK: u32 = 0xFFFF;
/// Length of a hash lock, and of the preimage that opens it ([PT-HASH]).
pub const HASH_LOCK_LEN: usize = 32;
/// One key entry: the type byte and the key.
const KEY_ENTRY_LEN: usize = 1 + PUBLIC_KEY_LEN;
/// Version, `m` and `n`.
const HEAD_LEN: usize = 3;
/// `relative` and `absolute`.
const LOCKS_LEN: usize = 4 + 8;

/// One leaf of a policy tree ([PT-LEAF]): `m` of `n` ML-DSA-65 keys, two timelocks (0: none) and,
/// for leaf version 1, a SHA-256 hash lock. Every value of this type encodes to a valid leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyLeaf {
    threshold: u8,
    keys: Vec<PublicKey>,
    relative: u32,
    absolute: u64,
    hash_lock: Option<Hash256>,
}

/// Why bytes are not a valid leaf ([PT-LEAF]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LeafError {
    /// The leaf version is not 0 or 1.
    #[error("leaf version {0} is not 0 or 1")]
    Version(u8),
    /// Not `1 ≤ m ≤ n ≤ 16`.
    #[error("a leaf needs 1 ≤ m ≤ n ≤ 16")]
    Threshold,
    /// Cut short, or bytes left over, for the leaf's version and key count.
    #[error("the leaf is not exactly as long as its version and key count say")]
    Length,
    /// A key type other than 0x01 (ML-DSA-65).
    #[error("key type {0:#04x} is not 0x01 (ML-DSA-65)")]
    KeyType(u8),
    /// The same key twice: one key would count as two signers.
    #[error("the leaf lists the same public key twice")]
    DuplicateKey,
    /// `relative` has a bit outside 0–15 and 22, or bit 22 with a zero value.
    #[error(
        "relative lock {0:#010x} is not 0, a height (1–65,535) or 0x00400000 | a time (1–65,535)"
    )]
    Relative(u32),
}

/// Whether `relative` is a valid relative lock: 0 (none), or a [TX-9] value with only bits 0–15
/// and 22 set and a non-zero value ([PT-LEAF]).
pub const fn valid_relative(relative: u32) -> bool {
    let stray = relative & !(RELATIVE_VALUE_MASK | RELATIVE_TIME_FLAG) != 0;
    let empty_time = relative & RELATIVE_TIME_FLAG != 0 && relative & RELATIVE_VALUE_MASK == 0;
    !stray && !empty_time
}

/// The exact length of a leaf of `version` with `n ≤ 16` keys.
const fn leaf_len(version: u8, n: usize) -> usize {
    let body = HEAD_LEN + n * KEY_ENTRY_LEN + LOCKS_LEN;
    if version == LEAF_V1 {
        body + HASH_LOCK_LEN
    } else {
        body
    }
}

impl PolicyLeaf {
    /// A leaf requiring `threshold` of `keys` (in signing order), with the given locks (0: none)
    /// and, if `hash_lock` is given, leaf version 1.
    pub fn new(
        threshold: u8,
        keys: Vec<PublicKey>,
        relative: u32,
        absolute: u64,
        hash_lock: Option<Hash256>,
    ) -> Result<Self, LeafError> {
        let n = keys.len();
        if threshold == 0 || usize::from(threshold) > n || n > MAX_LEAF_KEYS {
            return Err(LeafError::Threshold);
        }
        // At most 16 keys: 120 comparisons of 1,952 bytes in the worst case.
        if keys
            .iter()
            .enumerate()
            .any(|(i, k)| keys.iter().skip(i + 1).any(|other| other == k))
        {
            return Err(LeafError::DuplicateKey);
        }
        if !valid_relative(relative) {
            return Err(LeafError::Relative(relative));
        }
        Ok(Self {
            threshold,
            keys,
            relative,
            absolute,
            hash_lock,
        })
    }

    /// Parse a leaf; the encoding must be exact ([PT-LEAF]). `n` is bounded before anything is
    /// allocated for the keys.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LeafError> {
        let Some((&version, rest)) = bytes.split_first() else {
            return Err(LeafError::Length);
        };
        if version != LEAF_V0 && version != LEAF_V1 {
            return Err(LeafError::Version(version));
        }
        let [m, n, ..] = rest else {
            return Err(LeafError::Length);
        };
        let (m, n) = (*m, usize::from(*n));
        if m == 0 || usize::from(m) > n || n > MAX_LEAF_KEYS {
            return Err(LeafError::Threshold);
        }
        if bytes.len() != leaf_len(version, n) {
            return Err(LeafError::Length);
        }
        let body = bytes.get(HEAD_LEN..).ok_or(LeafError::Length)?;
        let (entries, tail) = body
            .split_at_checked(n * KEY_ENTRY_LEN)
            .ok_or(LeafError::Length)?;
        let mut keys = Vec::with_capacity(n);
        let (whole, _) = entries.as_chunks::<KEY_ENTRY_LEN>();
        for entry in whole {
            let Some((&key_type, pk)) = entry.split_first() else {
                return Err(LeafError::Length);
            };
            if key_type != KEY_TYPE_ML_DSA {
                return Err(LeafError::KeyType(key_type));
            }
            keys.push(PublicKey::from_slice(pk).map_err(|_| LeafError::Length)?);
        }
        let (relative, tail) = tail.split_first_chunk::<4>().ok_or(LeafError::Length)?;
        let (absolute, tail) = tail.split_first_chunk::<8>().ok_or(LeafError::Length)?;
        let hash_lock = if version == LEAF_V1 {
            Some(Hash256::from_slice(tail).ok_or(LeafError::Length)?)
        } else if tail.is_empty() {
            None
        } else {
            return Err(LeafError::Length);
        };
        Self::new(
            m,
            keys,
            u32::from_le_bytes(*relative),
            u64::from_le_bytes(*absolute),
            hash_lock,
        )
    }

    /// The encoding (the witness's first item, and what the leaf hash covers).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.encoded_len());
        out.push(self.version());
        out.push(self.threshold);
        out.push(u8::try_from(self.keys.len()).unwrap_or_else(|_| unreachable!("n ≤ 16")));
        for k in &self.keys {
            out.push(KEY_TYPE_ML_DSA);
            out.extend_from_slice(k.as_bytes());
        }
        out.extend_from_slice(&self.relative.to_le_bytes());
        out.extend_from_slice(&self.absolute.to_le_bytes());
        if let Some(h) = &self.hash_lock {
            out.extend_from_slice(h.as_bytes());
        }
        out
    }

    /// Length of [`Self::to_bytes`]: `15 + 1,953·n`, and 32 more for version 1.
    pub fn encoded_len(&self) -> usize {
        leaf_len(self.version(), self.keys.len())
    }

    /// `TaggedHash("LTR/ptleaf", leaf)`.
    pub fn hash(&self) -> Hash256 {
        leaf_hash(&self.to_bytes())
    }

    /// Leaf version: 1 with a hash lock, 0 without.
    pub const fn version(&self) -> u8 {
        if self.hash_lock.is_some() {
            LEAF_V1
        } else {
            LEAF_V0
        }
    }

    /// Signatures required (m).
    pub const fn threshold(&self) -> u8 {
        self.threshold
    }

    /// The keys (n of them), in slot order.
    pub fn keys(&self) -> &[PublicKey] {
        &self.keys
    }

    /// The relative lock ([TX-9] form; 0: none).
    pub const fn relative(&self) -> u32 {
        self.relative
    }

    /// The absolute lock (a height below 500,000,000, a Unix time at or above; 0: none).
    pub const fn absolute(&self) -> u64 {
        self.absolute
    }

    /// The SHA-256 hash lock of a version 1 leaf.
    pub const fn hash_lock(&self) -> Option<Hash256> {
        self.hash_lock
    }
}

/// `TaggedHash("LTR/ptleaf", leaf)` of a leaf's encoding ([PT-TREE]).
pub fn leaf_hash(leaf: &[u8]) -> Hash256 {
    tagged_hash(Tag::PtLeaf, leaf)
}

/// An inner node: `TaggedHash("LTR/ptbranch", min(a, b) ‖ max(a, b))` ([PT-TREE]).
pub fn branch_hash(a: &Hash256, b: &Hash256) -> Hash256 {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut h = TaggedHasher::new(Tag::PtBranch);
    h.update(lo.as_bytes());
    h.update(hi.as_bytes());
    h.finalize()
}

/// Fold `leaf_hash` with each 32-byte sibling of `path`, from the leaf up ([PT-TREE]): the root.
/// `None` when `path` is not a whole number of hashes or is longer than 8 of them.
pub fn fold_path(leaf_hash: Hash256, path: &[u8]) -> Option<Hash256> {
    if path.len() > MAX_PATH_LEN {
        return None;
    }
    let (hashes, rest) = path.as_chunks::<32>();
    if !rest.is_empty() {
        return None;
    }
    Some(
        hashes
            .iter()
            .fold(leaf_hash, |h, s| branch_hash(&h, &Hash256::from_bytes(*s))),
    )
}

/// The message a policy-tree signature signs: `TaggedHash("LTR/ptsig", sighash ‖ leaf_hash)`
/// ([PT-SIG]).
pub fn tree_message(sighash: &Hash256, leaf_hash: &Hash256) -> Hash256 {
    let mut h = TaggedHasher::new(Tag::PtSig);
    h.update(sighash.as_bytes());
    h.update(leaf_hash.as_bytes());
    h.finalize()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_crypto::hash::{Tag, sha256, tagged_hash};
    use ltr_crypto::{PUBLIC_KEY_LEN, SecretKey};

    fn pk(i: u8) -> PublicKey {
        SecretKey::from_seed(&[i; 32]).public_key()
    }

    fn keys(n: u8) -> Vec<PublicKey> {
        (1..=n).map(pk).collect()
    }

    /// The encoding of a leaf, built by hand so that it may break [PT-LEAF].
    fn raw(version: u8, m: u8, keys: &[PublicKey], relative: u32, absolute: u64) -> Vec<u8> {
        let mut out = vec![version, m, u8::try_from(keys.len()).unwrap()];
        for k in keys {
            out.push(0x01);
            out.extend_from_slice(k.as_bytes());
        }
        out.extend_from_slice(&relative.to_le_bytes());
        out.extend_from_slice(&absolute.to_le_bytes());
        if version == 1 {
            out.extend_from_slice(&[0xAB; 32]);
        }
        out
    }

    #[test]
    fn leaf_round_trips_v0_and_v1() {
        // covers: [PT-LEAF]
        let v0 = PolicyLeaf::new(2, keys(3), 0x0040_0010, 0, None).unwrap();
        assert_eq!(v0.version(), 0);
        let bytes = v0.to_bytes();
        assert_eq!(bytes, raw(0, 2, &keys(3), 0x0040_0010, 0));
        assert_eq!(bytes.len(), 15 + 3 * 1_953);
        assert_eq!(PolicyLeaf::from_bytes(&bytes), Ok(v0.clone()));
        assert_eq!(v0.hash(), tagged_hash(Tag::PtLeaf, &bytes));
        assert_eq!(leaf_hash(&bytes), v0.hash());

        let lock = sha256(&[7; 32]);
        let v1 = PolicyLeaf::new(1, keys(1), 0, 1_800_000_000, Some(lock)).unwrap();
        assert_eq!(v1.version(), 1);
        let bytes = v1.to_bytes();
        assert_eq!(bytes.len(), 47 + 1_953);
        assert_eq!(&bytes[bytes.len() - 32..], lock.as_bytes());
        assert_eq!(PolicyLeaf::from_bytes(&bytes), Ok(v1.clone()));
        assert_eq!(v1.hash_lock(), Some(lock));
        assert_eq!((v1.threshold(), v1.keys().len()), (1, 1));
        assert_eq!((v1.relative(), v1.absolute()), (0, 1_800_000_000));
        // The same body with and without a hash lock are different leaves.
        let v0_same = PolicyLeaf::new(1, keys(1), 0, 1_800_000_000, None).unwrap();
        assert_ne!(v0_same.hash(), v1.hash());
    }

    #[test]
    fn largest_leaf_is_31295_bytes() {
        // covers: [PT-LEAF]
        let leaf = PolicyLeaf::new(16, keys(16), 0xFFFF, u64::MAX, Some(sha256(b"x"))).unwrap();
        assert_eq!(leaf.to_bytes().len(), 31_295);
        assert_eq!(leaf.encoded_len(), 31_295);
        assert_eq!(PolicyLeaf::from_bytes(&leaf.to_bytes()), Ok(leaf));
        assert_eq!(
            PolicyLeaf::new(1, keys(17), 0, 0, None),
            Err(LeafError::Threshold)
        );
    }

    #[test]
    fn leaf_rejects_every_malformation() {
        // covers: [PT-LEAF]
        let good = raw(0, 1, &keys(2), 0, 0);
        assert!(PolicyLeaf::from_bytes(&good).is_ok());
        let edit = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut b = good.clone();
            f(&mut b);
            PolicyLeaf::from_bytes(&b)
        };
        assert_eq!(edit(&|b| b[0] = 2), Err(LeafError::Version(2)));
        assert_eq!(edit(&|b| b[0] = 0xFF), Err(LeafError::Version(0xFF)));
        assert_eq!(edit(&|b| b[1] = 0), Err(LeafError::Threshold));
        assert_eq!(edit(&|b| b[1] = 3), Err(LeafError::Threshold));
        assert_eq!(edit(&|b| b[2] = 0), Err(LeafError::Threshold));
        assert_eq!(edit(&|b| b[2] = 17), Err(LeafError::Threshold));
        // n = 255 with the body of two keys: refused before anything is allocated for 255 keys.
        assert_eq!(edit(&|b| b[2] = 255), Err(LeafError::Threshold));
        // n = 3 claimed, two keys present.
        assert_eq!(edit(&|b| b[2] = 3), Err(LeafError::Length));
        assert_eq!(edit(&|b| b.push(0)), Err(LeafError::Length));
        assert_eq!(
            edit(&|b| {
                b.pop();
            }),
            Err(LeafError::Length)
        );
        for short in [0, 1, 2, 3] {
            assert_eq!(
                PolicyLeaf::from_bytes(&good[..short]),
                Err(LeafError::Length),
                "{short} bytes"
            );
        }
        // A version 1 leaf without its hash lock, and a version 0 leaf with 32 bytes too many.
        assert_eq!(edit(&|b| b[0] = 1), Err(LeafError::Length));
        assert_eq!(
            edit(&|b| b.extend_from_slice(&[0; 32])),
            Err(LeafError::Length)
        );
        // Key types: only 0x01 (ML-DSA-65).
        let second_type = 3 + 1 + PUBLIC_KEY_LEN;
        for t in [0x00, 0x02, 0x03, 0x04] {
            assert_eq!(edit(&|b| b[3] = t), Err(LeafError::KeyType(t)));
            assert_eq!(edit(&|b| b[second_type] = t), Err(LeafError::KeyType(t)));
        }
        // The same key twice, adjacent or not ([LOCK-3]'s rule).
        assert_eq!(
            PolicyLeaf::from_bytes(&raw(0, 1, &[pk(1), pk(1)], 0, 0)),
            Err(LeafError::DuplicateKey)
        );
        assert_eq!(
            PolicyLeaf::from_bytes(&raw(1, 2, &[pk(1), pk(2), pk(1)], 0, 0)),
            Err(LeafError::DuplicateKey)
        );
        assert_eq!(
            PolicyLeaf::new(1, vec![pk(4), pk(4)], 0, 0, None),
            Err(LeafError::DuplicateKey)
        );
        // `relative`: bits 0–15 and 22 only, and bit 22 never with a zero value.
        for bad in [1 << 16, 1 << 21, 1 << 23, 1 << 31, 0x0040_0000, 0x0041_0001] {
            assert_eq!(
                PolicyLeaf::from_bytes(&raw(0, 1, &keys(1), bad, 0)),
                Err(LeafError::Relative(bad)),
                "{bad:#x}"
            );
            assert_eq!(
                PolicyLeaf::new(1, keys(1), bad, 0, None),
                Err(LeafError::Relative(bad))
            );
        }
        for ok in [0, 1, 0xFFFF, 0x0040_0001, 0x0040_FFFF] {
            assert!(
                PolicyLeaf::from_bytes(&raw(0, 1, &keys(1), ok, 0)).is_ok(),
                "{ok:#x}"
            );
        }
        // Every absolute is a valid encoding: a height, a time, or 0 (no lock).
        for abs in [0, 1, 499_999_999, 500_000_000, u64::MAX] {
            assert!(PolicyLeaf::from_bytes(&raw(0, 1, &keys(1), 0, abs)).is_ok());
        }
    }

    #[test]
    fn branch_is_sorted() {
        // covers: [PT-TREE]
        let (a, b) = (sha256(b"a"), sha256(b"b"));
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let mut both = lo.as_bytes().to_vec();
        both.extend_from_slice(hi.as_bytes());
        assert_eq!(branch_hash(&a, &b), tagged_hash(Tag::PtBranch, &both));
        assert_eq!(branch_hash(&a, &b), branch_hash(&b, &a));
        assert_ne!(branch_hash(&a, &a), branch_hash(&a, &b));
        // A leaf can never pass for a branch: the tags differ.
        assert_ne!(tagged_hash(Tag::PtLeaf, &both), branch_hash(&a, &b));
    }

    #[test]
    fn fold_path_limits() {
        // covers: [PT-TREE]
        let leaf = sha256(b"leaf");
        assert_eq!(
            fold_path(leaf, &[]),
            Some(leaf),
            "one leaf: the root is its hash"
        );
        let s: Vec<Hash256> = (0..9u8).map(|i| sha256(&[i])).collect();
        let path = |n: usize| -> Vec<u8> { s[..n].iter().flat_map(|h| h.to_bytes()).collect() };
        let mut want = leaf;
        for h in &s[..8] {
            want = branch_hash(&want, h);
        }
        assert_eq!(fold_path(leaf, &path(8)), Some(want), "depth 8");
        assert_eq!(fold_path(leaf, &path(9)), None, "9 hashes");
        assert_eq!(fold_path(leaf, &path(1)[..31]), None, "31 bytes");
        assert_eq!(
            fold_path(leaf, &[path(1), vec![0]].concat()),
            None,
            "33 bytes"
        );
        assert_eq!(MAX_PATH_LEN, 256);
        // The message a tree signature signs ([PT-SIG]).
        let sighash = sha256(b"sighash");
        let mut msg = sighash.as_bytes().to_vec();
        msg.extend_from_slice(leaf.as_bytes());
        assert_eq!(tree_message(&sighash, &leaf), tagged_hash(Tag::PtSig, &msg));
    }

    #[test]
    fn policy_tree_lock() {
        // covers: [PT-TREE] [LOCK-5]
        let root = sha256(b"root");
        let lock = crate::OutputLock::policy_tree(&root);
        assert_eq!(lock.version, crate::lock::VERSION_POLICY_TREE);
        assert_eq!(lock.program, root.as_bytes());
        // This crate does not know the network: version 0x05 is classified as reserved.
        assert_eq!(lock.kind(), crate::LockKind::Reserved);
    }
}
