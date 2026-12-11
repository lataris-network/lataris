//! Helpers for building valid (and deliberately invalid) transactions and blocks in tests.
//! Enabled by the `testkit` feature; never used by production code.

#![allow(
    clippy::expect_used,
    clippy::missing_panics_doc,
    clippy::indexing_slicing
)]

use ltr_crypto::{PublicKey, SecretKey, SlhPublicKey, SlhSecretKey, TX_SIGNING_CONTEXT};
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, OutPoint, OutputLock, SEQUENCE_FINAL, SighashCache,
    Transaction, TxIn, TxOut, Witness,
};

use crate::asert::{Anchor, next_bits};
use crate::params::Params;
use crate::pow::{hash_meets_target, target_from_compact};

/// A deterministic test key.
pub struct TestKey {
    /// Secret key.
    pub sk: SecretKey,
    /// Public key.
    pub pk: PublicKey,
}

impl TestKey {
    /// Key number `i` (seed `[i; 32]`).
    pub fn new(i: u8) -> Self {
        let sk = SecretKey::from_seed(&[i; 32]);
        let pk = sk.public_key();
        Self { sk, pk }
    }

    /// The P2PQH lock paying to this key.
    pub fn lock(&self) -> OutputLock {
        OutputLock::p2pqh(&self.pk)
    }

    /// An output of `units` to this key.
    pub fn out(&self, units: u64) -> TxOut {
        TxOut {
            value: Amount::from_units(units),
            lock: self.lock(),
        }
    }
}

/// A deterministic SLH-DSA-SHA2-128s test key ([LOCK-6], [LOCK-7]).
pub struct TestSlhKey {
    /// Secret key.
    pub sk: SlhSecretKey,
    /// Public key.
    pub pk: SlhPublicKey,
}

impl TestSlhKey {
    /// Key number `i` (seeds `[i; 16]`, `[i ^ 0x5C; 16]`, `[i ^ 0xC5; 16]`).
    pub fn new(i: u8) -> Self {
        let sk = SlhSecretKey::from_seeds(&[i; 16], &[i ^ 0x5C; 16], &[i ^ 0xC5; 16]);
        let pk = sk.public_key();
        Self { sk, pk }
    }

    /// The P2SLH lock paying to this key.
    pub fn lock(&self) -> OutputLock {
        OutputLock::p2slh(&self.pk)
    }

    /// The hybrid lock paying to `ml` and this key.
    pub fn hybrid_lock(&self, ml: &TestKey) -> OutputLock {
        OutputLock::p2hyb(&ml.pk, &self.pk)
    }
}

/// Sign input `index` of `tx` (P2SLH) with `key`, deterministically, filling in its witness.
pub fn sign_p2slh(
    tx: &mut Transaction,
    index: usize,
    key: &TestSlhKey,
    spent: &[TxOut],
    genesis: BlockHash,
) {
    let cache = SighashCache::new(tx, spent, genesis).expect("spent matches inputs");
    let msg = cache.sighash(index).expect("index");
    let sig = key
        .sk
        .sign_deterministic(msg.as_bytes(), TX_SIGNING_CONTEXT)
        .expect("sign");
    tx.inputs[index].witness = Witness(vec![key.pk.as_bytes().to_vec(), sig.as_bytes().to_vec()]);
}

/// Sign input `index` of `tx` (hybrid) with both keys, deterministically: the witness
/// `[pk_ml, pk_slh, sig_ml, sig_slh]`.
pub fn sign_p2hyb(
    tx: &mut Transaction,
    index: usize,
    ml: &TestKey,
    slh: &TestSlhKey,
    spent: &[TxOut],
    genesis: BlockHash,
) {
    let cache = SighashCache::new(tx, spent, genesis).expect("spent matches inputs");
    let msg = cache.sighash(index).expect("index");
    let ml_sig = ml
        .sk
        .sign_deterministic(msg.as_bytes(), TX_SIGNING_CONTEXT)
        .expect("sign");
    let slh_sig = slh
        .sk
        .sign_deterministic(msg.as_bytes(), TX_SIGNING_CONTEXT)
        .expect("sign");
    tx.inputs[index].witness = Witness(vec![
        ml.pk.as_bytes().to_vec(),
        slh.pk.as_bytes().to_vec(),
        ml_sig.as_bytes().to_vec(),
        slh_sig.as_bytes().to_vec(),
    ]);
}

/// Sign input `index` of `tx` (P2PQH) with `key`, filling in its witness.
pub fn sign_p2pqh(
    tx: &mut Transaction,
    index: usize,
    key: &TestKey,
    spent: &[TxOut],
    genesis: BlockHash,
) {
    let cache = SighashCache::new(tx, spent, genesis).expect("spent matches inputs");
    let msg = cache.sighash(index).expect("index");
    let sig = key
        .sk
        .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
        .expect("sign");
    tx.inputs[index].witness = Witness(vec![key.pk.as_bytes().to_vec(), sig.as_bytes().to_vec()]);
}

/// A deterministic policy-tree signature ([PT-SIG]) by `key` of input `index`, for the leaf
/// whose hash is `leaf_hash`: over `TaggedHash("LTR/ptsig", sighash(index) ‖ leaf_hash)` under
/// `context` (the tree context; tests pass another one to build invalid signatures).
pub fn tree_signature(
    tx: &Transaction,
    index: usize,
    key: &TestKey,
    leaf_hash: &ltr_crypto::Hash256,
    spent: &[TxOut],
    genesis: BlockHash,
    context: &[u8],
) -> Vec<u8> {
    let cache = SighashCache::new(tx, spent, genesis).expect("spent matches inputs");
    let msg = ltr_primitives::ptree::tree_message(&cache.sighash(index).expect("index"), leaf_hash);
    key.sk
        .sign_deterministic(msg.as_bytes(), context)
        .expect("sign")
        .as_bytes()
        .to_vec()
}

/// A policy-tree witness ([PT-TREE]): `[leaf, path, preimage, slots…]`, the preimage item only
/// when one is given.
pub fn tree_witness(
    leaf: &ltr_primitives::ptree::PolicyLeaf,
    path: &[ltr_crypto::Hash256],
    preimage: Option<&[u8]>,
    slots: Vec<Vec<u8>>,
) -> Witness {
    let mut items = vec![
        leaf.to_bytes(),
        path.iter().flat_map(|h| h.to_bytes()).collect(),
    ];
    if let Some(p) = preimage {
        items.push(p.to_vec());
    }
    items.extend(slots);
    Witness(items)
}

/// An unsigned spend of `prevouts` to `outputs` (version 2, final sequences).
pub fn spend(prevouts: &[OutPoint], outputs: Vec<TxOut>) -> Transaction {
    Transaction {
        version: 2,
        inputs: prevouts
            .iter()
            .map(|&prevout| TxIn {
                prevout,
                sequence: SEQUENCE_FINAL,
                witness: Witness::default(),
            })
            .collect(),
        outputs,
        lock_time: 0,
    }
}

/// A coinbase for `height` paying `outputs`; `tag` varies the witness so coinbases differ.
pub fn coinbase(height: u32, outputs: Vec<TxOut>, tag: &[u8]) -> Transaction {
    Transaction {
        version: 1,
        inputs: vec![TxIn {
            prevout: OutPoint::NULL,
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![tag.to_vec()]),
        }],
        outputs,
        lock_time: u64::from(height),
    }
}

/// A block on top of `parent` at `height`, with a coinbase paying the full subsidy plus `fees` to
/// `payee`, followed by `txs`. The time is `time`. The block is mined. Bits are exact on regtest
/// (no retargeting) and for blocks 1 and 2; elsewhere they assume the chain is on schedule, so
/// tests of other networks' difficulty set `bits` themselves.
pub fn build_block(
    params: &Params,
    parent: &BlockHeader,
    height: u32,
    time: u64,
    payee: &OutputLock,
    fees: Amount,
    txs: Vec<Transaction>,
) -> Block {
    let reward = params.subsidy(height).checked_add(fees).expect("reward");
    let cb = coinbase(
        height,
        vec![TxOut {
            value: reward,
            lock: payee.clone(),
        }],
        b"testkit",
    );
    let mut all = vec![cb];
    all.extend(txs);
    let mut block = Block {
        header: BlockHeader {
            version: 1,
            prev_hash: parent.hash(),
            merkle_root: ltr_crypto::Hash256::ZERO,
            witness_root: ltr_crypto::Hash256::ZERO,
            time,
            bits: next_bits(
                params,
                height - 1,
                parent.time,
                scheduled_anchor(params, height, parent),
            ),
            nonce: 0,
        },
        txs: all,
    };
    finalize(&mut block);
    mine(&mut block);
    block
}

/// Recompute both merkle roots.
pub fn finalize(block: &mut Block) {
    block.header.merkle_root = block.compute_merkle_root().expect("non-empty");
    block.header.witness_root = block.compute_witness_root().expect("non-empty");
}

/// Search nonces until the header meets its own target.
pub fn mine(block: &mut Block) {
    let target = target_from_compact(block.header.bits).expect("bits");
    while !hash_meets_target(block.header.hash().as_hash(), target) {
        block.header.nonce += 1;
    }
}

/// The ASERT anchor of a block at `height` on a chain that has kept to schedule, as
/// [`build_block`] assumes: on schedule every block has the genesis bits.
fn scheduled_anchor(params: &Params, height: u32, parent: &BlockHeader) -> Anchor {
    let anchor_height = params.asert_anchor_height(height.saturating_sub(1).max(1));
    let behind = u64::from(height.saturating_sub(1).saturating_sub(anchor_height));
    Anchor {
        time: parent.time.saturating_sub(params.target_spacing * behind),
        bits: params.genesis.header.bits,
    }
}
