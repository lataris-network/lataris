//! Merkle roots with tagged inner nodes and odd-node promotion ([HASH-4]).

use crate::hash::{Hash256, Tag, TaggedHasher};

/// Inner node: `TaggedHash("LTR/merkle", left ‖ right)`.
pub fn merkle_node(left: &Hash256, right: &Hash256) -> Hash256 {
    let mut h = TaggedHasher::new(Tag::Merkle);
    h.update(left.as_bytes());
    h.update(right.as_bytes());
    h.finalize()
}

/// Merkle root of `leaves`. `None` for an empty list ([HASH-5]).
///
/// An odd last element is carried up a level unchanged, never duplicated, so two different leaf
/// lists can't produce the same root (no CVE-2012-2459-style mutation).
pub fn merkle_root(leaves: &[Hash256]) -> Option<Hash256> {
    let mut level: Vec<Hash256> = leaves.to_vec();
    while level.len() > 1 {
        let next = level
            .chunks(2)
            .map(|pair| match pair {
                [left, right] => merkle_node(left, right),
                [single] => *single,
                _ => unreachable!("chunks(2) yields one or two elements"),
            })
            .collect();
        level = next;
    }
    level.first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use proptest::prelude::*;

    fn leaf(i: u8) -> Hash256 {
        sha256(&[i])
    }

    #[test]
    fn empty_and_single() {
        assert_eq!(merkle_root(&[]), None);
        assert_eq!(merkle_root(&[leaf(1)]), Some(leaf(1)));
    }

    #[test]
    #[allow(clippy::many_single_char_names)]
    fn shapes() {
        // covers: [HASH-4]
        let (a, b, c, d, e) = (leaf(1), leaf(2), leaf(3), leaf(4), leaf(5));
        let ab = merkle_node(&a, &b);
        let cd = merkle_node(&c, &d);
        assert_eq!(merkle_root(&[a, b]), Some(ab));
        // Odd node carried up: [a,b,c] -> [ab, c] -> H(ab, c)
        assert_eq!(merkle_root(&[a, b, c]), Some(merkle_node(&ab, &c)));
        assert_eq!(merkle_root(&[a, b, c, d]), Some(merkle_node(&ab, &cd)));
        // [a..e] -> [ab, cd, e] -> [abcd, e] -> H(abcd, e)
        assert_eq!(
            merkle_root(&[a, b, c, d, e]),
            Some(merkle_node(&merkle_node(&ab, &cd), &e))
        );
    }

    #[test]
    fn duplicating_the_last_leaf_changes_the_root() {
        // The duplicated-last-leaf ambiguity (CVE-2012-2459): [a,b,c] and [a,b,c,c] must not
        // collide.
        let (a, b, c) = (leaf(1), leaf(2), leaf(3));
        assert_ne!(merkle_root(&[a, b, c]), merkle_root(&[a, b, c, c]));
    }

    proptest! {
        #[test]
        fn distinct_lists_give_distinct_roots(
            x in proptest::collection::vec(any::<u8>(), 1..40),
            y in proptest::collection::vec(any::<u8>(), 1..40),
        ) {
            prop_assume!(x != y);
            let lx: Vec<_> = x.iter().map(|&i| leaf(i)).collect();
            let ly: Vec<_> = y.iter().map(|&i| leaf(i)).collect();
            prop_assert_ne!(merkle_root(&lx), merkle_root(&ly));
        }
    }
}
