//! The swap's Lataris tree (design §3.1), three leaves:
//!
//! - taker sells LTR (Lataris is C1): `B(L_T_refund[T1], B(L_M_claim[H], L_joint))`;
//! - taker buys LTR (Lataris is C2): `B(L_T_claim[H], B(L_M_refund[T2], L_joint))`;
//!
//! `L_joint` is 2-of-2 (taker's key first) with no lock: an early abort both sign. A lock is
//! accepted only if its root is rebuilt from all three checked leaves: a hidden leaf is theft.

use ltr_crypto::hash::Hash256;
use ltr_crypto::mldsa::PublicKey;

use crate::error::{Result, SwapError};
use crate::lataris::{LeafSpec, TreeRules};

/// A leaf with its encoding, hash and path to the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltLeaf {
    /// What it requires.
    pub spec: LeafSpec,
    /// Its encoding.
    pub bytes: Vec<u8>,
    /// Its hash.
    pub hash: Hash256,
    /// Sibling hashes up to the root.
    pub path: Vec<Hash256>,
}

impl BuiltLeaf {
    /// The path as raw bytes, leaf first.
    pub fn path_bytes(&self) -> Vec<[u8; 32]> {
        self.path.iter().map(|h| h.to_bytes()).collect()
    }
}

/// The three-leaf tree of one swap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapTree {
    /// The root: the output's program.
    pub root: Hash256,
    /// The taker's leaf (refund at T1 when it sells LTR, claim with x when it buys).
    pub taker: BuiltLeaf,
    /// The maker's leaf (claim with x when the taker sells LTR, refund at T2 when it buys).
    pub maker: BuiltLeaf,
    /// The 2-of-2 joint leaf.
    pub joint: BuiltLeaf,
}

impl SwapTree {
    /// The tree when the taker sells LTR: its refund at `t1`, the maker's claim with `h`.
    pub fn sells_ltr(
        rules: &dyn TreeRules,
        taker: &PublicKey,
        maker: &PublicKey,
        h: &[u8; 32],
        t1: u64,
    ) -> Result<Self> {
        if t1 == 0 {
            return Err(SwapError::Range(
                "the taker's refund needs a lock time".into(),
            ));
        }
        let taker_leaf = one_key(taker, t1, None);
        let maker_leaf = one_key(maker, 0, Some(*h));
        build(rules, taker_leaf, maker_leaf, taker, maker)
    }

    /// The tree when the taker buys LTR: its claim with `h`, the maker's refund at `t2`.
    pub fn buys_ltr(
        rules: &dyn TreeRules,
        taker: &PublicKey,
        maker: &PublicKey,
        h: &[u8; 32],
        t2: u64,
    ) -> Result<Self> {
        if t2 == 0 {
            return Err(SwapError::Range(
                "the maker's refund needs a lock time".into(),
            ));
        }
        let taker_leaf = one_key(taker, 0, Some(*h));
        let maker_leaf = one_key(maker, t2, None);
        build(rules, taker_leaf, maker_leaf, taker, maker)
    }

    /// The hash the taker's leaf needs to reach the root (the memo's `sibling`).
    pub fn taker_sibling(&self) -> Hash256 {
        self.taker.path.first().copied().unwrap_or(Hash256::ZERO)
    }
}

fn one_key(key: &PublicKey, absolute: u64, hash_lock: Option<[u8; 32]>) -> LeafSpec {
    LeafSpec {
        threshold: 1,
        keys: vec![key.clone()],
        relative: 0,
        absolute,
        hash_lock,
    }
}

fn built(rules: &dyn TreeRules, spec: LeafSpec) -> Result<BuiltLeaf> {
    let bytes = rules.encode_leaf(&spec)?;
    let hash = rules.leaf_hash(&bytes);
    Ok(BuiltLeaf {
        spec,
        bytes,
        hash,
        path: Vec::new(),
    })
}

/// `B(taker, B(maker, joint))` with every leaf's path.
fn build(
    rules: &dyn TreeRules,
    taker_spec: LeafSpec,
    maker_spec: LeafSpec,
    taker_pk: &PublicKey,
    maker_pk: &PublicKey,
) -> Result<SwapTree> {
    let joint_spec = LeafSpec {
        threshold: 2,
        keys: vec![taker_pk.clone(), maker_pk.clone()],
        relative: 0,
        absolute: 0,
        hash_lock: None,
    };
    let mut taker = built(rules, taker_spec)?;
    let mut maker = built(rules, maker_spec)?;
    let mut joint = built(rules, joint_spec)?;
    let inner = rules.branch_hash(&maker.hash, &joint.hash);
    let root = rules.branch_hash(&taker.hash, &inner);
    taker.path = vec![inner];
    maker.path = vec![joint.hash, taker.hash];
    joint.path = vec![maker.hash, taker.hash];
    Ok(SwapTree {
        root,
        taker,
        maker,
        joint,
    })
}

/// The root from the taker's leaf and its one sibling (restore, design §4.4).
pub fn root_from_taker_leaf(
    rules: &dyn TreeRules,
    taker_leaf: &[u8],
    sibling: &Hash256,
) -> Hash256 {
    rules.branch_hash(&rules.leaf_hash(taker_leaf), sibling)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::lataris::SpecTreeRules;
    use ltr_crypto::mldsa::SecretKey;

    fn pk(i: u8) -> PublicKey {
        SecretKey::from_seed(&[i; 32]).public_key()
    }

    fn check_paths(t: &SwapTree) {
        let r = SpecTreeRules;
        for leaf in [&t.taker, &t.maker, &t.joint] {
            assert_eq!(r.leaf_hash(&leaf.bytes), leaf.hash);
            assert_eq!(r.fold(leaf.hash, &leaf.path), t.root);
        }
        assert_eq!(t.taker.path.len(), 1);
        assert_eq!(t.maker.path.len(), 2);
        assert_eq!(t.joint.path.len(), 2);
        assert_eq!(t.joint.spec.threshold, 2);
        assert_eq!(t.joint.spec.keys, vec![pk(1), pk(2)]);
        assert_eq!((t.joint.spec.absolute, t.joint.spec.hash_lock), (0, None));
        assert_eq!(
            root_from_taker_leaf(&r, &t.taker.bytes, &t.taker_sibling()),
            t.root
        );
    }

    #[test]
    fn sells_ltr_layout() {
        let t =
            SwapTree::sells_ltr(&SpecTreeRules, &pk(1), &pk(2), &[9; 32], 1_800_000_000).unwrap();
        assert_eq!(t.taker.spec.keys, vec![pk(1)]);
        assert_eq!(t.taker.spec.absolute, 1_800_000_000);
        assert_eq!(t.taker.spec.hash_lock, None);
        assert_eq!(t.maker.spec.keys, vec![pk(2)]);
        assert_eq!(t.maker.spec.hash_lock, Some([9; 32]));
        assert_eq!(t.maker.spec.absolute, 0);
        check_paths(&t);
        let r = SpecTreeRules;
        assert_eq!(
            t.taker_sibling(),
            r.branch_hash(&t.maker.hash, &t.joint.hash)
        );
    }

    #[test]
    fn buys_ltr_layout() {
        let t =
            SwapTree::buys_ltr(&SpecTreeRules, &pk(1), &pk(2), &[9; 32], 1_800_000_000).unwrap();
        assert_eq!(t.taker.spec.keys, vec![pk(1)]);
        assert_eq!(t.taker.spec.hash_lock, Some([9; 32]));
        assert_eq!(t.taker.spec.absolute, 0);
        assert_eq!(t.maker.spec.keys, vec![pk(2)]);
        assert_eq!(t.maker.spec.absolute, 1_800_000_000);
        check_paths(&t);
    }

    #[test]
    fn every_input_changes_the_root() {
        let r = SpecTreeRules;
        let base = SwapTree::sells_ltr(&r, &pk(1), &pk(2), &[9; 32], 1_800_000_000)
            .unwrap()
            .root;
        for other in [
            SwapTree::sells_ltr(&r, &pk(3), &pk(2), &[9; 32], 1_800_000_000),
            SwapTree::sells_ltr(&r, &pk(1), &pk(3), &[9; 32], 1_800_000_000),
            SwapTree::sells_ltr(&r, &pk(1), &pk(2), &[8; 32], 1_800_000_000),
            SwapTree::sells_ltr(&r, &pk(1), &pk(2), &[9; 32], 1_800_000_001),
            SwapTree::buys_ltr(&r, &pk(1), &pk(2), &[9; 32], 1_800_000_000),
        ] {
            assert_ne!(other.unwrap().root, base);
        }
        assert!(
            SwapTree::sells_ltr(&r, &pk(1), &pk(1), &[9; 32], 1_800_000_000).is_err(),
            "same key twice"
        );
        assert!(
            SwapTree::sells_ltr(&r, &pk(1), &pk(2), &[9; 32], 0).is_err(),
            "no lock is no refund"
        );
    }
}
