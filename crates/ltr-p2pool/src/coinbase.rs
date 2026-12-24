//! The coinbase a share pays, its merkle branches and template trimming (§5.1, §5.2, §6.2, §6.3).

use ltr_crypto::{Hash256, merkle_node};
use ltr_primitives::encode::compact_size_len;
use ltr_primitives::{
    Amount, HEADER_SIZE, OutPoint, SEQUENCE_FINAL, Transaction, TxIn, TxOut, Witness,
};

use crate::params::MAX_TXS;
use crate::share::PayoutLock;

/// The coinbase of §6.2: version 1, one input with the null prevout and sequence `0xFFFFFFFF`, the split's outputs in
/// their order, `lock_time = mh(S)`, and the witness item.
pub fn build(outputs: &[(PayoutLock, u64)], cb_witness: &[u8], mh: u32) -> Transaction {
    Transaction {
        version: 1,
        inputs: vec![TxIn {
            prevout: OutPoint::NULL,
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![cb_witness.to_vec()]),
        }],
        outputs: outputs
            .iter()
            .map(|(lock, value)| TxOut {
                value: Amount::from_units(*value),
                lock: lock.to_output_lock(),
            })
            .collect(),
        lock_time: u64::from(mh),
    }
}

/// The number of hashes in a branch of a block of `n` transactions: `ceil(log2 n)`, 0 for one.
pub fn branch_len(n: usize) -> usize {
    match n {
        0 | 1 => 0,
        _ => usize::try_from((n - 1).ilog2() + 1).unwrap_or(usize::MAX),
    }
}

/// The first leaf's path to the root under [HASH-4] (an odd last element is carried up unchanged), leaf end
/// first. The first leaf has a sibling at every level, so the path has [`branch_len`] hashes.
pub fn branch(leaves: &[Hash256]) -> Vec<Hash256> {
    let mut level = leaves.to_vec();
    let mut path = Vec::new();
    while level.len() > 1 {
        if let Some(sibling) = level.get(1) {
            path.push(*sibling);
        }
        level = level
            .chunks(2)
            .map(|pair| match pair {
                [l, r] => merkle_node(l, r),
                [one] => *one,
                _ => Hash256::ZERO,
            })
            .collect();
    }
    path
}

/// The fold `h ← TaggedHash("LTR/merkle", h ‖ sibling)` from the leaf (§5.1).
pub fn fold(leaf: &Hash256, branch: &[Hash256]) -> Hash256 {
    branch.iter().fold(*leaf, |h, s| merkle_node(&h, s))
}

/// The block weight of a header, `n` transactions' count, and the given transaction weights ([BLK-4]); `None` when
/// it is more than 64 bits hold, which fits no block.
pub fn block_weight(n: usize, tx_weights: u64) -> Option<u64> {
    (4 * (HEADER_SIZE as u64 + compact_size_len(n as u64) as u64)).checked_add(tx_weights)
}

/// Template trimming (§6.3): how many of the template's transactions, in its order, are kept: the longest prefix
/// with `4 × (120 + len(CompactSize(n))) + coinbase weight + kept weights ≤ max_weight` and `n ≤ 4,096`, where `n`
/// counts the coinbase. The template is ordered so that a parent precedes its child, so a prefix never keeps a
/// child without its parent.
pub fn trim(template_weights: &[u64], coinbase_weight: u64, max_weight: u64) -> usize {
    let mut total = coinbase_weight;
    let mut kept = 0usize;
    for w in template_weights {
        let n = kept + 2;
        let Some(with) = total.checked_add(*w) else {
            break;
        };
        if n > MAX_TXS || block_weight(n, with).is_none_or(|b| b > max_weight) {
            break;
        }
        total = with;
        kept += 1;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_lengths() {
        for (n, len) in [
            (1, 0),
            (2, 1),
            (3, 2),
            (4, 2),
            (5, 3),
            (8, 3),
            (9, 4),
            (4_095, 12),
            (4_096, 12),
        ] {
            assert_eq!(branch_len(n), len, "{n}");
        }
    }
}
