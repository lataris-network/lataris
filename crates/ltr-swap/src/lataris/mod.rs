//! The Lataris side of a swap: policy-tree outputs (version 0x05, design §2) reached through two
//! small traits, so the engine does not depend on the consensus code before it lands.
//!
//! - [`TreeRules`] builds locks: a leaf's encoding, its hash and inner nodes ([PT-LEAF],
//!   [PT-TREE]). [`SpecTreeRules`] implements them from the design's text; once the consensus
//!   work lands, an adapter calls `ltr_primitives::ptree::{PolicyLeaf::to_bytes, leaf_hash,
//!   branch_hash}` instead, and a test pins the two to the same bytes.
//! - [`LatarisChain`] is the wallet and node: fund a tree output (with the memo as a data
//!   carrier), find it, spend a leaf (two phases, so a joint leaf can collect a second
//!   signature), find a spend and its preimage, read the tip. The `sim` feature's
//!   [`sim::SimLataris`] is an in-memory double with the same rules.

pub mod bump;
pub mod node;
pub mod tree;

#[cfg(any(test, feature = "sim"))]
pub mod sim;

use ltr_crypto::hash::Hash256;
use ltr_crypto::mldsa::{PUBLIC_KEY_LEN, PublicKey, SecretKey};

use crate::chain::ChainTip;
use crate::error::{Result, SwapError};
use crate::tags::{SwapTag, TaggedWriter, tagged};

pub use tree::{BuiltLeaf, SwapTree};

/// The signing context of policy-tree signatures ([PT-SIG]).
pub const TREE_SIGNING_CONTEXT: &[u8] = b"LATARIS/tree/v1";
/// Leaf version 0: keys and timelocks.
pub const LEAF_V0: u8 = 0x00;
/// Leaf version 1: keys, timelocks and a SHA-256 hash lock.
pub const LEAF_V1: u8 = 0x01;
/// Key type of an ML-DSA-65 key in a leaf.
pub const KEY_TYPE_ML_DSA: u8 = 0x01;
/// The memo's length (a Lataris data carrier of 78 bytes, design §4.3).
pub const MEMO_LEN: usize = 78;

/// A leaf before encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafSpec {
    /// `m`: signatures required.
    pub threshold: u8,
    /// The keys, in slot order.
    pub keys: Vec<PublicKey>,
    /// Relative lock (0: none). Swaps use none.
    pub relative: u32,
    /// Absolute lock (0: none): a Unix time for swap refunds.
    pub absolute: u64,
    /// The hash lock of a version-1 leaf.
    pub hash_lock: Option<[u8; 32]>,
}

/// How locks are built (see the module documentation).
pub trait TreeRules: Send + Sync {
    /// The consensus encoding of `leaf`.
    fn encode_leaf(&self, leaf: &LeafSpec) -> Result<Vec<u8>>;
    /// `TaggedHash("LTR/ptleaf", leaf)`.
    fn leaf_hash(&self, leaf: &[u8]) -> Hash256;
    /// `TaggedHash("LTR/ptbranch", min(a, b) ‖ max(a, b))`.
    fn branch_hash(&self, a: &Hash256, b: &Hash256) -> Hash256;
    /// Fold `leaf_hash` up `path` to the root.
    fn fold(&self, leaf_hash: Hash256, path: &[Hash256]) -> Hash256 {
        path.iter().fold(leaf_hash, |h, s| self.branch_hash(&h, s))
    }
}

/// [`TreeRules`] from the design's text (§2.1).
#[derive(Clone, Copy, Debug, Default)]
pub struct SpecTreeRules;

impl TreeRules for SpecTreeRules {
    fn encode_leaf(&self, leaf: &LeafSpec) -> Result<Vec<u8>> {
        check_leaf(leaf)?;
        let n = u8::try_from(leaf.keys.len()).map_err(|_| SwapError::Range("keys".into()))?;
        let mut out = Vec::with_capacity(3 + leaf.keys.len() * (1 + PUBLIC_KEY_LEN) + 12 + 32);
        out.push(if leaf.hash_lock.is_some() {
            LEAF_V1
        } else {
            LEAF_V0
        });
        out.push(leaf.threshold);
        out.push(n);
        for k in &leaf.keys {
            out.push(KEY_TYPE_ML_DSA);
            out.extend_from_slice(k.as_bytes());
        }
        out.extend_from_slice(&leaf.relative.to_le_bytes());
        out.extend_from_slice(&leaf.absolute.to_le_bytes());
        if let Some(h) = leaf.hash_lock {
            out.extend_from_slice(&h);
        }
        Ok(out)
    }

    fn leaf_hash(&self, leaf: &[u8]) -> Hash256 {
        tagged(SwapTag::PtLeaf, leaf)
    }

    fn branch_hash(&self, a: &Hash256, b: &Hash256) -> Hash256 {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let mut w = TaggedWriter::new(SwapTag::PtBranch);
        w.update(lo.as_bytes());
        w.update(hi.as_bytes());
        w.finalize()
    }
}

/// Decode a leaf's encoding ([PT-LEAF]): every byte used, every field valid.
pub fn decode_leaf(bytes: &[u8]) -> Result<LeafSpec> {
    let bad = |why: &str| SwapError::Decode(format!("leaf: {why}"));
    let (&version, rest) = bytes.split_first().ok_or_else(|| bad("empty"))?;
    if version != LEAF_V0 && version != LEAF_V1 {
        return Err(bad("version"));
    }
    let (&threshold, rest) = rest.split_first().ok_or_else(|| bad("length"))?;
    let (&n, mut rest) = rest.split_first().ok_or_else(|| bad("length"))?;
    if usize::from(n) > MAX_LEAF_KEYS {
        return Err(bad("too many keys"));
    }
    let mut keys = Vec::with_capacity(usize::from(n));
    for _ in 0..n {
        let (&kt, r) = rest.split_first().ok_or_else(|| bad("length"))?;
        if kt != KEY_TYPE_ML_DSA {
            return Err(bad("key type"));
        }
        let pk = r.get(..PUBLIC_KEY_LEN).ok_or_else(|| bad("length"))?;
        keys.push(PublicKey::from_slice(pk).map_err(|_| bad("key"))?);
        rest = r.get(PUBLIC_KEY_LEN..).ok_or_else(|| bad("length"))?;
    }
    let relative = u32::from_le_bytes(
        rest.get(..4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| bad("length"))?,
    );
    let absolute = u64::from_le_bytes(
        rest.get(4..12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| bad("length"))?,
    );
    let rest = rest.get(12..).ok_or_else(|| bad("length"))?;
    let hash_lock = if version == LEAF_V1 {
        Some(<[u8; 32]>::try_from(rest).map_err(|_| bad("length"))?)
    } else if rest.is_empty() {
        None
    } else {
        return Err(bad("length"));
    };
    let leaf = LeafSpec {
        threshold,
        keys,
        relative,
        absolute,
        hash_lock,
    };
    check_leaf(&leaf)?;
    Ok(leaf)
}

/// Most keys in one leaf.
pub const MAX_LEAF_KEYS: usize = 16;

/// [PT-LEAF]'s rules on a leaf's fields.
fn check_leaf(leaf: &LeafSpec) -> Result<()> {
    let n = leaf.keys.len();
    if leaf.threshold == 0 || usize::from(leaf.threshold) > n || n > MAX_LEAF_KEYS {
        return Err(SwapError::Range("a leaf needs 1 ≤ m ≤ n ≤ 16".into()));
    }
    if leaf
        .keys
        .iter()
        .enumerate()
        .any(|(i, k)| leaf.keys.iter().skip(i + 1).any(|o| o == k))
    {
        return Err(SwapError::Range("a leaf lists a key twice".into()));
    }
    let r = leaf.relative;
    let stray = r & !(0xFFFF | (1 << 22)) != 0;
    let empty_time = r & (1 << 22) != 0 && r.trailing_zeros() >= 16;
    if stray || empty_time {
        return Err(SwapError::Range(format!("relative lock {r:#x}")));
    }
    Ok(())
}

/// [`TreeRules`] by the consensus code itself (`ltr_primitives::ptree`, [PT-LEAF], [PT-TREE]).
#[derive(Clone, Copy, Debug, Default)]
pub struct NodeTreeRules;

impl TreeRules for NodeTreeRules {
    fn encode_leaf(&self, leaf: &LeafSpec) -> Result<Vec<u8>> {
        ltr_primitives::ptree::PolicyLeaf::new(
            leaf.threshold,
            leaf.keys.clone(),
            leaf.relative,
            leaf.absolute,
            leaf.hash_lock.map(Hash256::from_bytes),
        )
        .map(|l| l.to_bytes())
        .map_err(|e| SwapError::Range(format!("leaf: {e}")))
    }

    fn leaf_hash(&self, leaf: &[u8]) -> Hash256 {
        ltr_primitives::ptree::leaf_hash(leaf)
    }

    fn branch_hash(&self, a: &Hash256, b: &Hash256) -> Hash256 {
        ltr_primitives::ptree::branch_hash(a, b)
    }
}

/// `TaggedHash("LTR/ptsig", sighash ‖ leaf_hash)` ([PT-SIG]).
pub fn tree_message(sighash: &Hash256, leaf_hash: &Hash256) -> Hash256 {
    let mut w = TaggedWriter::new(SwapTag::PtSig);
    w.update(sighash.as_bytes());
    w.update(leaf_hash.as_bytes());
    w.finalize()
}

/// Sign a prepared leaf spend's message with `key`.
pub fn sign_tree(key: &SecretKey, message: &[u8; 32]) -> Result<Vec<u8>> {
    key.sign(message, TREE_SIGNING_CONTEXT)
        .map(|s| s.as_bytes().to_vec())
        .map_err(|e| SwapError::Key(format!("tree signature: {e}")))
}

/// A Lataris output.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct LtrOutPoint {
    /// The txid.
    pub txid: [u8; 32],
    /// The output index.
    pub vout: u32,
}

/// A signed Lataris transaction, ready to broadcast.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RawLtrTx {
    /// Its txid.
    pub txid: [u8; 32],
    /// Its wire encoding.
    pub bytes: Vec<u8>,
}

/// A tree output seen on chain or in the mempool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LtrOutput {
    /// The output.
    pub outpoint: LtrOutPoint,
    /// Its value.
    pub value: u64,
    /// Confirmations (0: in the mempool).
    pub confirmations: u32,
}

/// A planned spend of one leaf.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LeafSpendPlan {
    /// The tree output.
    pub outpoint: LtrOutPoint,
    /// Its value.
    pub value: u64,
    /// The leaf's encoding.
    pub leaf: Vec<u8>,
    /// Its path to the root.
    pub path: Vec<[u8; 32]>,
    /// The preimage, for a version-1 leaf. It travels only in the final witness, never in a
    /// PSLT ([WAL-4]).
    pub preimage: Option<[u8; 32]>,
    /// The transaction's `lock_time` (the leaf's absolute lock, or 0).
    pub lock_time: u64,
    /// Where the coins go.
    pub dest: String,
    /// The fee.
    pub fee: u64,
}

/// A leaf spend waiting for its signatures.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PreparedSpend {
    /// The plan.
    pub plan: LeafSpendPlan,
    /// What each key signs: `TaggedHash("LTR/ptsig", sighash ‖ leaf_hash)`.
    pub message: [u8; 32],
    /// The unsigned transaction.
    pub unsigned: Vec<u8>,
}

/// A spend of a tree output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LtrSpend {
    /// The spending transaction.
    pub txid: [u8; 32],
    /// The preimage its witness reveals, if it spent a version-1 leaf.
    pub preimage: Option<[u8; 32]>,
    /// Confirmations (0: in the mempool).
    pub confirmations: u32,
}

/// A wallet transaction with a 78-byte data carrier starting `0x01` (restore, design §4.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarrierTx {
    /// The transaction.
    pub txid: [u8; 32],
    /// The memo.
    pub memo: [u8; MEMO_LEN],
    /// Its policy-tree outputs: outpoint, root, value.
    pub tree_outputs: Vec<(LtrOutPoint, [u8; 32], u64)>,
}

/// The Lataris wallet and node, as the engine needs them.
pub trait LatarisChain: Send + Sync {
    /// The network's genesis hash (signed terms commit to it).
    fn genesis(&self) -> [u8; 32];
    /// The tip (the local node: one trusted source).
    fn tip(&self) -> Result<ChainTip>;
    /// Whether the node has every block it knows of: what one that is still catching up does not show
    /// is not "never there".
    fn at_tip(&self) -> Result<bool> {
        Ok(true)
    }
    /// A signed wallet transaction paying `amount` to the tree `root`, with `memo` as a data
    /// carrier. Not broadcast.
    fn build_fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx>;
    /// Outputs paying to the tree `root`, confirmed or in the mempool.
    fn find_tree_outputs(&self, root: &[u8; 32]) -> Result<Vec<LtrOutput>>;
    /// The fee of a leaf spend with `signers` signatures and a leaf of `leaf_len` bytes.
    fn leaf_spend_fee(&self, leaf_len: usize, signers: usize) -> Result<u64>;
    /// Build the unsigned spend of `plan` and the message its keys sign.
    fn prepare_leaf_spend(&self, plan: &LeafSpendPlan) -> Result<PreparedSpend>;
    /// The signed spend: `sigs` has one slot per key of the leaf, `m` of them filled.
    fn finish_leaf_spend(
        &self,
        prepared: &PreparedSpend,
        sigs: &[Option<Vec<u8>>],
    ) -> Result<RawLtrTx>;
    /// Send `tx` to the network (sending one already known is not an error).
    fn broadcast(&self, tx: &RawLtrTx) -> Result<()>;
    /// The transaction spending `outpoint`, in the mempool or on chain.
    fn find_spend(&self, outpoint: &LtrOutPoint) -> Result<Option<LtrSpend>>;
    /// Confirmations of `txid` (0: mempool; `None`: unknown).
    fn confirmations(&self, txid: &[u8; 32]) -> Result<Option<u32>>;
    /// The wallet's transactions with a swap memo.
    fn carriers(&self) -> Result<Vec<CarrierTx>>;
    /// A fresh receive address of the wallet (claims and refunds pay there).
    fn payout_address(&self) -> Result<String>;
    /// The fee rate (units/vB) the wallet pays now: the node's estimate, or on Android the wallet
    /// service's ([`bump`] prices a replacement at least at it).
    fn fee_rate_now(&self) -> u64;
    /// The virtual size of `tx`.
    fn vsize(&self, tx: &RawLtrTx) -> Result<u64>;
    /// Send `tx` again, to as many peers as the transport reaches (the light client: every peer
    /// it is connected to, not only the two a first send goes to).
    fn rebroadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.broadcast(tx)
    }
    /// A child of this wallet's pending lock `lock`, spending the lock's change to the wallet,
    /// that brings both to `rate` units/vB for a fee of at most `budget` units (signed, not
    /// sent). `None` when the lock pays the wallet no change or the budget buys no child. Refused
    /// while the wallet is locked.
    fn lock_child(
        &self,
        lock: &RawLtrTx,
        rate: u64,
        budget: u64,
    ) -> Result<Option<bump::LockChild>> {
        let _ = (lock, rate, budget);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn pk(i: u8) -> PublicKey {
        SecretKey::from_seed(&[i; 32]).public_key()
    }

    #[test]
    fn leaf_encoding_lengths() {
        let r = SpecTreeRules;
        let one = LeafSpec {
            threshold: 1,
            keys: vec![pk(1)],
            relative: 0,
            absolute: 1_800_000_000,
            hash_lock: None,
        };
        let b = r.encode_leaf(&one).unwrap();
        assert_eq!(b.len(), 3 + 1953 + 12);
        assert_eq!(&b[..4], &[LEAF_V0, 1, 1, KEY_TYPE_ML_DSA]);
        assert_eq!(&b[3 + 1953 + 4..], &1_800_000_000u64.to_le_bytes());
        let v1 = LeafSpec {
            hash_lock: Some([7; 32]),
            absolute: 0,
            ..one.clone()
        };
        let b = r.encode_leaf(&v1).unwrap();
        assert_eq!(b.len(), 3 + 1953 + 12 + 32);
        assert_eq!(b[0], LEAF_V1);
        assert_eq!(&b[b.len() - 32..], &[7; 32]);
        let joint = LeafSpec {
            threshold: 2,
            keys: vec![pk(1), pk(2)],
            relative: 0,
            absolute: 0,
            hash_lock: None,
        };
        assert_eq!(r.encode_leaf(&joint).unwrap().len(), 3 + 2 * 1953 + 12);
        for bad in [
            LeafSpec {
                threshold: 0,
                ..one.clone()
            },
            LeafSpec {
                threshold: 2,
                ..one.clone()
            },
            LeafSpec {
                keys: vec![pk(1), pk(1)],
                threshold: 1,
                ..one.clone()
            },
            LeafSpec {
                relative: 1 << 23,
                ..one.clone()
            },
        ] {
            assert!(r.encode_leaf(&bad).is_err());
        }
    }

    #[test]
    fn spec_rules_equal_the_consensus_code() {
        // The text of design §2.1 and S8's `ltr_primitives::ptree` give the same bytes and hashes.
        let (s, n) = (SpecTreeRules, NodeTreeRules);
        for leaf in [
            LeafSpec {
                threshold: 1,
                keys: vec![pk(1)],
                relative: 0,
                absolute: 1_800_000_000,
                hash_lock: None,
            },
            LeafSpec {
                threshold: 1,
                keys: vec![pk(2)],
                relative: 0,
                absolute: 0,
                hash_lock: Some([7; 32]),
            },
            LeafSpec {
                threshold: 2,
                keys: vec![pk(1), pk(2)],
                relative: 0,
                absolute: 0,
                hash_lock: None,
            },
        ] {
            let b = s.encode_leaf(&leaf).unwrap();
            assert_eq!(b, n.encode_leaf(&leaf).unwrap());
            assert_eq!(decode_leaf(&b).unwrap(), leaf);
            assert_eq!(s.leaf_hash(&b), n.leaf_hash(&b));
        }
        let (a, b) = (Hash256::from_bytes([3; 32]), Hash256::from_bytes([9; 32]));
        assert_eq!(s.branch_hash(&a, &b), n.branch_hash(&a, &b));
        let t1 = SwapTree::sells_ltr(&s, &pk(1), &pk(2), &[5; 32], 1_800_000_000).unwrap();
        let t2 = SwapTree::sells_ltr(&n, &pk(1), &pk(2), &[5; 32], 1_800_000_000).unwrap();
        assert_eq!(t1.root, t2.root);
        assert_eq!(
            tree_message(&a, &b),
            ltr_primitives::ptree::tree_message(&a, &b)
        );
        assert_eq!(TREE_SIGNING_CONTEXT, ltr_crypto::TREE_SIGNING_CONTEXT);
    }

    #[test]
    fn branch_is_sorted_and_tagged() {
        let r = SpecTreeRules;
        let a = Hash256::from_bytes([1; 32]);
        let b = Hash256::from_bytes([2; 32]);
        assert_eq!(r.branch_hash(&a, &b), r.branch_hash(&b, &a));
        let mut cat = [0u8; 64];
        cat[..32].copy_from_slice(&[1; 32]);
        cat[32..].copy_from_slice(&[2; 32]);
        assert_eq!(r.branch_hash(&b, &a), tagged(SwapTag::PtBranch, &cat));
    }
}
