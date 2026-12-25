//! Helpers for building valid (and deliberately invalid) transactions and blocks in tests.
//! Enabled by the `testkit` feature; never used by production code.
//!
//! Proof of work: the block builders mine with [`Sha256dPow`] (a header's id is its proof-of-work hash) and
//! install it as the test process's engine ([`use_sha256d_pow`]), so test chains are as quick to make as before
//! RandomX. Tests of the key schedule use [`SeedSensitivePow`]; tests of the real engine install `ltr-randomx`'s
//! first, in a test binary of their own.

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

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ltr_crypto::Hash256;
use ltr_primitives::{HEADER_SIZE, Network};

use crate::asert::{Anchor, next_bits};
use crate::params::Params;
use crate::pow::{PowError, PowHasher, hash_meets_target, target_from_compact};

/// The proof of work tests use instead of RandomX: `SHA256d(header)`, the key ignored. Test chains are then mined
/// as quickly as before (a header's id is its proof-of-work hash), and every helper here that searches nonces with
/// `header.hash()` finds headers this engine accepts. Never installed by a program: `ltr-randomx` is, and
/// `getmininginfo` names the engine so a test can tell.
#[derive(Debug, Default)]
pub struct Sha256dPow;

impl PowHasher for Sha256dPow {
    fn name(&self) -> &'static str {
        "SHA256d (tests only)"
    }

    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        if busy_keys().contains(seed) {
            return Err(PowError::Busy("testkit: this key is held busy"));
        }
        Ok(ltr_crypto::sha256d(header))
    }
}

fn busy_keys() -> std::sync::MutexGuard<'static, Vec<BlockHash>> {
    static BUSY: std::sync::Mutex<Vec<BlockHash>> = std::sync::Mutex::new(Vec::new());
    BUSY.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Make [`Sha256dPow`] answer [`PowError::Busy`] for `key` (`busy`) or hash under it again, as the real engine does
/// when its cache slots are spoken for. Process-wide: use a key only the calling test's chain has.
pub fn hold_key_busy(key: BlockHash, busy: bool) {
    let mut keys = busy_keys();
    keys.retain(|k| *k != key);
    if busy {
        keys.push(key);
    }
}

/// Install [`Sha256dPow`] as this test process's engine, unless one is installed already (then that one stays: a
/// test binary that installed the real engine keeps it). Returns the installed engine's name.
pub fn use_sha256d_pow() -> &'static str {
    let _ = crate::pow::set_engine(Arc::new(Sha256dPow));
    crate::pow::installed_name()
}

/// A stand-in whose hash depends on the key: `SHA256(seed ‖ header)`. For tests of the key schedule ([POW-2]): a
/// header mined under one key is, about half the time on regtest, not valid under another. Counts its calls.
#[derive(Debug, Default)]
pub struct SeedSensitivePow {
    /// Hashes computed so far.
    pub calls: AtomicU64,
}

impl SeedSensitivePow {
    /// The hash, without counting.
    pub fn compute(seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Hash256 {
        let mut data = Vec::with_capacity(32 + HEADER_SIZE);
        data.extend_from_slice(seed.0.as_bytes());
        data.extend_from_slice(header);
        ltr_crypto::sha256(&data)
    }

    /// Search nonces from the header's own until it meets its target under `seed`.
    pub fn mine(header: &mut BlockHeader, seed: &BlockHash) {
        let target = target_from_compact(header.bits).expect("bits");
        while !hash_meets_target(&Self::compute(seed, &header.to_bytes()), target) {
            header.nonce += 1;
        }
    }
}

impl PowHasher for SeedSensitivePow {
    fn name(&self) -> &'static str {
        "seed-sensitive (tests only)"
    }

    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Self::compute(seed, header))
    }
}

/// A private test network: `network`'s parameters with savings outputs ([LOCK-6], [LOCK-7]) active from
/// height `savings_from` (`None`: never, as in a release that sets no height), and regtest's proof of work
/// (its limit, no retargeting) so that blocks are mined at once. The genesis block is `network`'s own, and
/// with it every sighash ([SIG-1]) and address. Wallets offer savings from that height, without a wait:
/// [`private_network_waiting`] has one. The parameters live until the process ends.
///
/// Tests only, like all of this module: a program takes its parameters from [`crate::params`], where a
/// height is compiled in, and has no way to give another.
pub fn private_network(network: Network, savings_from: Option<u32>) -> &'static Params {
    private(network, savings_from, 0)
}

/// [`private_network`] with savings outputs active from height `savings_from`, where wallets wait `wait`
/// blocks more before they offer them ([`Params::savings_wait`]).
pub fn private_network_waiting(network: Network, savings_from: u32, wait: u32) -> &'static Params {
    private(network, Some(savings_from), wait)
}

fn private(network: Network, savings_from: Option<u32>, wait: u32) -> &'static Params {
    let easy = crate::params(Network::Regtest);
    let mut p = crate::params(network).clone();
    p.pow_limit = easy.pow_limit;
    p.pow_limit_bits = easy.pow_limit_bits;
    p.no_retarget = true;
    p.slh_dsa_activation = savings_from;
    p.savings_wait = wait;
    Box::leak(Box::new(p))
}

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
    leaf_hash: &Hash256,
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
    path: &[Hash256],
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
            merkle_root: Hash256::ZERO,
            witness_root: Hash256::ZERO,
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

/// Search nonces until the header meets its own target by `SHA256d`, the stand-in proof of work of
/// [`Sha256dPow`], which this installs as the process's engine unless one is installed already. A test that
/// needs the real engine installs it before calling any helper here.
pub fn mine(block: &mut Block) {
    use_sha256d_pow();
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
