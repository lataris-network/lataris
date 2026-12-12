//! Generates `testdata/consensus/rules.json`: valid and invalid vectors for every rule of SPEC
//! §3–§6 (ticket T-2).
//!
//! ```text
//! cargo run -p ltr-chain --example rule_vectors > testdata/consensus/rules.json
//! ```
//!
//! The output is deterministic: regtest blocks are mined from nonce 0 with RandomX-LTR under each
//! block's key ([POW-2], [POW-3]; this program installs the RandomX engine) and every signature is
//! deterministic ML-DSA (`rnd = 0`) or deterministic SLH-DSA (`opt_rand = PK.seed`). Each step
//! is run through a real chainstate as it is generated, and generation stops if a block does not
//! give the result its label says. Then
//! `crates/ltr-chain/tests/rule_vectors.rs` replays the file, and `scripts/vectors/rules_check.py`
//! (written from SPEC alone) checks every step a second time.
//!
//! It also writes `testdata/consensus/pow_oracle.json`: the key and the 120 header bytes of every
//! block of the file, with the hashes left empty. `scripts/randomx_cross.sh --write-oracle` fills
//! them in with go-randomx, an implementation that shares no code with this one, and the Python
//! check reads its RandomX outputs from there.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::missing_panics_doc,
    clippy::many_single_char_names,
    clippy::cloned_ref_to_slice_refs,
    clippy::type_complexity,
    clippy::print_stdout
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};

use ltr_chain::{BlockOutcome, ChainConfig, Chainstate};
use ltr_consensus::pow::{hash_meets_target, target_from_compact};
use ltr_consensus::testkit::{
    TestKey, TestSlhKey, build_block, finalize, sign_p2hyb, sign_p2slh, spend, tree_signature,
    tree_witness,
};
use ltr_consensus::{ConsensusError, Params, params};
use ltr_crypto::hash::{Tag, sha256, tagged_hash};
use ltr_crypto::{Hash256, TREE_SIGNING_CONTEXT, TX_SIGNING_CONTEXT};
use ltr_primitives::ptree::{PolicyLeaf, branch_hash, leaf_hash};
use ltr_primitives::{
    Address, Amount, Block, BlockHash, Encode, MAX_MONEY, MultisigPolicy, Network, OutPoint,
    OutputLock, SEQUENCE_FINAL, SighashCache, Transaction, TxIn, TxOut, Witness,
};
use serde_json::{Value, json};

/// The node's clock for most steps: far after every block time.
const NOW: u64 = 4_000_000_000;
/// Seconds between blocks.
const SPACING: u64 = 600;
/// The fee of every payment.
const FEE: u64 = 1_000;
/// Encodings longer than this are written run-length encoded.
const RLE_ABOVE: usize = 200_000;

#[derive(Clone, Copy, Debug)]
enum Expect {
    /// Accepted; the active chain now ends at it.
    Tip,
    /// Accepted on a side branch; the tip does not change.
    Stored,
    /// Rejected; `ConsensusError::rule()` names this rule.
    Invalid(&'static str),
    /// The bytes are not a canonical block encoding.
    Decode,
}

/// A spendable P2PQH output of test key `key`.
#[derive(Clone, Debug)]
struct Coin {
    op: OutPoint,
    out: TxOut,
    key: u8,
    height: u32,
    coinbase: bool,
}

fn key(i: u8) -> TestKey {
    TestKey::new(i)
}

fn units(v: u64) -> Amount {
    Amount::from_units(v)
}

/// Sign input `i` of `tx` (P2PQH) with deterministic ML-DSA.
fn sign_input(
    tx: &mut Transaction,
    i: usize,
    k: &TestKey,
    spent: &[TxOut],
    genesis: BlockHash,
    context: &[u8],
) {
    let msg = SighashCache::new(tx, spent, genesis)
        .unwrap()
        .sighash(i)
        .unwrap();
    let sig = k.sk.sign_deterministic(msg.as_bytes(), context).unwrap();
    tx.inputs[i].witness = Witness(vec![k.pk.as_bytes().to_vec(), sig.as_bytes().to_vec()]);
}

/// A deterministic signature of input `i` by `k`, as bytes.
fn signature(
    tx: &Transaction,
    i: usize,
    k: &TestKey,
    spent: &[TxOut],
    genesis: BlockHash,
) -> Vec<u8> {
    let msg = SighashCache::new(tx, spent, genesis)
        .unwrap()
        .sighash(i)
        .unwrap();
    k.sk.sign_deterministic(msg.as_bytes(), TX_SIGNING_CONTEXT)
        .unwrap()
        .as_bytes()
        .to_vec()
}

/// Zero runs of 64 bytes or more become numbers; everything else stays hex.
fn rle(bytes: &[u8]) -> Value {
    let mut parts = Vec::new();
    let mut literal = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let mut j = i;
        while j < bytes.len() && bytes[j] == 0 {
            j += 1;
        }
        if j - i >= 64 {
            if !literal.is_empty() {
                parts.push(json!(hex::encode(&literal)));
                literal.clear();
            }
            parts.push(json!(j - i));
            i = j;
        } else {
            let end = j.max(i + 1);
            literal.extend_from_slice(&bytes[i..end]);
            i = end;
        }
    }
    if !literal.is_empty() {
        parts.push(json!(hex::encode(&literal)));
    }
    json!(parts)
}

/// Every block this program has mined: id → (height, parent), for the keys of their children.
static KNOWN: LazyLock<Mutex<BTreeMap<BlockHash, (u32, BlockHash)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
/// The (key, header) pairs of the file's blocks, for `pow_oracle.json`.
static ORACLE: LazyLock<Mutex<BTreeSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

/// The height of `hash` (genesis or a block mined here).
fn height_of(hash: &BlockHash) -> Option<u32> {
    let p = params(Network::Regtest);
    if *hash == p.genesis_hash {
        return Some(0);
    }
    KNOWN.lock().unwrap().get(hash).map(|(h, _)| *h)
}

/// [POW-2]: the key of a child of `prev`: the id of `prev`'s ancestor at the child's seed height.
fn key_for_child(prev: &BlockHash) -> BlockHash {
    let p = params(Network::Regtest);
    let Some(parent_height) = height_of(prev) else {
        return p.genesis_hash; // an unknown parent: the block is an orphan, never hashed
    };
    let s = p.seed_height(parent_height + 1);
    let known = KNOWN.lock().unwrap();
    let mut cursor = *prev;
    let mut h = parent_height;
    while h > s {
        let (_, parent) = known[&cursor];
        cursor = parent;
        h -= 1;
    }
    cursor
}

/// RandomX-LTR of `header` under its own key ([POW-3]).
fn pow_hash(header: &ltr_primitives::BlockHeader) -> Hash256 {
    let engine = ltr_consensus::pow::engine().expect("the RandomX engine");
    engine
        .hash(&key_for_child(&header.prev_hash), &header.to_bytes())
        .expect("RandomX")
}

/// Remember `b` as mined at the height after its parent's.
fn register(b: &Block) {
    if let Some(h) = height_of(&b.header.prev_hash) {
        KNOWN
            .lock()
            .unwrap()
            .insert(b.hash(), (h + 1, b.header.prev_hash));
    }
}

/// Search nonces from 0 until the header meets its own target with RandomX-LTR under its key.
fn mine(b: &mut Block) {
    b.header.nonce = 0;
    if let Ok(target) = target_from_compact(b.header.bits) {
        while !hash_meets_target(&pow_hash(&b.header), target) {
            b.header.nonce += 1;
        }
    }
    register(b);
}

/// Recompute the roots and mine.
fn remine(mut b: Block, edit: impl FnOnce(&mut Block)) -> Block {
    edit(&mut b);
    finalize(&mut b);
    b.header.nonce = 0;
    mine(&mut b);
    b
}

/// Change the header only (the roots stay as they are), then mine.
fn remine_header(mut b: Block, edit: impl FnOnce(&mut Block)) -> Block {
    edit(&mut b);
    b.header.nonce = 0;
    mine(&mut b);
    b
}

struct Scenario {
    name: &'static str,
    _dir: tempfile::TempDir,
    cs: Chainstate,
    p: &'static Params,
    steps: Vec<Value>,
    coins: Vec<Coin>,
}

impl Scenario {
    fn new(name: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let p = params(Network::Regtest);
        let cs = Chainstate::open(dir.path(), p, ChainConfig::default()).unwrap();
        Self {
            name,
            _dir: dir,
            cs,
            p,
            steps: Vec::new(),
            coins: Vec::new(),
        }
    }

    fn genesis(&self) -> BlockHash {
        self.p.genesis_hash
    }

    fn tip(&self) -> Block {
        self.cs.read_block(&self.cs.tip().hash).unwrap().unwrap()
    }

    fn next_height(&self) -> u32 {
        self.cs.height() + 1
    }

    /// The median time past of the tip ([BLK-7]).
    fn tip_mtp(&self) -> u64 {
        self.cs.median_time_past(&self.cs.tip().hash)
    }

    /// The median time past the tip will have after `k` more blocks built by [`Self::build`]
    /// (each `SPACING` after its parent).
    fn mtp_after(&self, k: u64) -> u64 {
        let h = self.cs.height();
        let mut times: Vec<u64> = (h.saturating_sub(10)..=h)
            .map(|x| {
                let hash = self.cs.block_hash(x).unwrap();
                self.cs.entry(&hash).unwrap().header.time
            })
            .collect();
        let last = *times.last().unwrap();
        times.extend((1..=k).map(|j| last + SPACING * j));
        let mut window = times[times.len().saturating_sub(11)..].to_vec();
        window.sort_unstable();
        window[window.len() / 2]
    }

    /// A block on the tip paying key 1, with `txs`; the coinbase claims the subsidy plus `fees`.
    fn build(&self, txs: Vec<Transaction>, fees: u64) -> Block {
        let tip = self.tip();
        let mut b = build_block(
            self.p,
            &tip.header,
            self.next_height(),
            tip.header.time + SPACING,
            &key(1).lock(),
            units(fees),
            txs,
        );
        mine(&mut b);
        b
    }

    /// Build on the tip and run it as a step.
    fn add(
        &mut self,
        txs: Vec<Transaction>,
        expect: Expect,
        covers: &[&str],
        comment: &str,
    ) -> Block {
        let b = self.build(txs, 0);
        self.step(&b, NOW, expect, covers, comment);
        b
    }

    fn step(&mut self, block: &Block, now: u64, expect: Expect, covers: &[&str], comment: &str) {
        self.step_bytes(&block.encode(), now, expect, covers, comment);
    }

    fn step_bytes(
        &mut self,
        bytes: &[u8],
        now: u64,
        expect: Expect,
        covers: &[&str],
        comment: &str,
    ) {
        let at = format!("{} step {}: {comment}", self.name, self.steps.len());
        match ltr_primitives::decode::<Block>(bytes) {
            Err(e) => assert!(
                matches!(expect, Expect::Decode),
                "{at}: does not decode: {e}"
            ),
            Ok(block) => {
                assert!(!matches!(expect, Expect::Decode), "{at}: decodes");
                register(&block);
                ORACLE.lock().unwrap().insert((
                    key_for_child(&block.header.prev_hash).to_string(),
                    hex::encode(block.header.to_bytes()),
                ));
                let r = self.cs.process_block(&block, now);
                match (expect, &r) {
                    (Expect::Tip, Ok(BlockOutcome::NewTip)) => self.track(&block),
                    (Expect::Stored, Ok(BlockOutcome::Stored)) => {}
                    (Expect::Invalid(rule), Err(e))
                        if e.consensus().map(ConsensusError::rule) == Some(rule) => {}
                    _ => panic!("{at}: expected {expect:?}, got {r:?}"),
                }
            }
        }
        let mut v = json!({
            "comment": comment,
            "covers": covers,
            "now": now,
            "expect": match expect {
                Expect::Tip => "tip",
                Expect::Stored => "stored",
                Expect::Invalid(_) => "invalid",
                Expect::Decode => "decode",
            },
        });
        if let Expect::Invalid(rule) = expect {
            v["error"] = json!(rule);
        }
        if bytes.len() > RLE_ABOVE {
            v["block_rle"] = rle(bytes);
        } else {
            v["block"] = json!(hex::encode(bytes));
        }
        v["tip"] = json!(self.cs.tip().hash.to_string());
        self.steps.push(v);
    }

    /// Follow the coins of the test keys through a block that became the tip.
    fn track(&mut self, block: &Block) {
        let height = self.cs.height();
        for tx in &block.txs {
            self.coins
                .retain(|c| !tx.inputs.iter().any(|i| i.prevout == c.op));
            let txid = tx.txid();
            for (vout, out) in tx.outputs.iter().enumerate() {
                if let Some(k) = (1..=6).find(|&k| key(k).lock() == out.lock) {
                    self.coins.push(Coin {
                        op: OutPoint::new(txid, u32::try_from(vout).unwrap()),
                        out: out.clone(),
                        key: k,
                        height,
                        coinbase: tx.is_coinbase(),
                    });
                }
            }
        }
    }

    /// The `n`th oldest coin spendable in the next block.
    fn coin(&self, n: usize) -> Coin {
        let h = self.next_height();
        self.coins
            .iter()
            .filter(|c| !c.coinbase || c.height + 100 <= h)
            .nth(n)
            .cloned()
            .expect("enough mature coins")
    }

    fn sign_all(&self, tx: &mut Transaction, coins: &[Coin]) {
        let spent: Vec<TxOut> = coins.iter().map(|c| c.out.clone()).collect();
        for (i, c) in coins.iter().enumerate() {
            sign_input(
                tx,
                i,
                &key(c.key),
                &spent,
                self.genesis(),
                TX_SIGNING_CONTEXT,
            );
        }
    }

    /// A signed payment from `coins` to `outs`, after `edit` (version, sequences, lock time).
    fn pay_with(
        &self,
        coins: &[Coin],
        outs: Vec<TxOut>,
        edit: impl FnOnce(&mut Transaction),
    ) -> Transaction {
        let ops: Vec<OutPoint> = coins.iter().map(|c| c.op).collect();
        let mut tx = spend(&ops, outs);
        edit(&mut tx);
        self.sign_all(&mut tx, coins);
        tx
    }

    fn pay(&self, coins: &[Coin], outs: Vec<TxOut>) -> Transaction {
        self.pay_with(coins, outs, |_| {})
    }

    /// All of `c` but the fee, to key `to`.
    fn simple(&self, c: &Coin, to: u8) -> Transaction {
        self.pay(
            std::slice::from_ref(c),
            vec![key(to).out(c.out.value.units() - FEE)],
        )
    }

    fn json(self) -> Value {
        json!({ "name": self.name, "steps": self.steps })
    }
}

/// [LOCK-6], [LOCK-7], [SIG-5]: P2SLH and hybrid outputs, which regtest activates at genesis
/// (ADR 0016).
fn slh_dsa_vectors(s: &mut Scenario) {
    use Expect::{Invalid, Tip};
    let slh = TestSlhKey::new(1);
    let slh2 = TestSlhKey::new(2);
    let ml = key(2);
    let c = s.coin(0);
    let short = OutputLock {
        version: 3,
        program: slh.lock().program[..31].to_vec(),
    };
    let outs = vec![
        TxOut {
            value: units(10_000),
            lock: slh.lock(),
        },
        TxOut {
            value: units(10_000),
            lock: slh2.hybrid_lock(&ml),
        },
        TxOut {
            value: units(10_000),
            lock: short.clone(),
        },
        key(1).out(c.out.value.units() - 30_000 - FEE),
    ];
    let fund = s.pay(&[c], outs);
    s.add(
        vec![fund.clone()],
        Tip,
        &["LOCK-6", "LOCK-7"],
        "valid: creating a P2SLH output, a hybrid output, and a version 3 output with a 31-byte program (creating it is valid; it can never be spent, [LOCK-6])",
    );
    let fund_id = fund.txid();
    let p2slh_op = OutPoint::new(fund_id, 0);
    let p2slh_spent = [fund.outputs[0].clone()];
    let hyb_op = OutPoint::new(fund_id, 1);
    let hyb_spent = [fund.outputs[1].clone()];
    let g = s.genesis();

    // P2SLH spends.
    let base = spend(&[p2slh_op], vec![key(1).out(10_000 - FEE)]);
    let mut good = base.clone();
    sign_p2slh(&mut good, 0, &slh, &p2slh_spent, g);
    let item = |tx: &Transaction, i: usize| tx.inputs[0].witness.0[i].clone();
    let mut wrong_key = base.clone();
    sign_p2slh(&mut wrong_key, 0, &slh2, &p2slh_spent, g);
    let mut flipped = item(&good, 1);
    flipped[4_000] ^= 1;
    let p2slh_cases: Vec<(&str, Vec<Vec<u8>>, Expect, &[&str])> = vec![
        (
            "a P2SLH output spent with no witness: version 3 is no longer anyone-can-spend",
            vec![],
            Invalid("LOCK-6"),
            &["LOCK-6", "LOCK-5"],
        ),
        (
            "a P2SLH spend with a 7,855-byte signature",
            vec![item(&good, 0), item(&good, 1)[..7_855].to_vec()],
            Invalid("LOCK-6"),
            &["LOCK-6", "SIG-5"],
        ),
        (
            "a P2SLH spend with a 33-byte public key",
            vec![[item(&good, 0), vec![0]].concat(), item(&good, 1)],
            Invalid("LOCK-6"),
            &["LOCK-6"],
        ),
        (
            "a P2SLH spend signed by another key: it does not hash to the program",
            wrong_key.inputs[0].witness.0.clone(),
            Invalid("LOCK-6"),
            &["LOCK-6"],
        ),
        (
            "a P2SLH spend with a third, empty witness item",
            vec![item(&good, 0), item(&good, 1), vec![]],
            Invalid("LOCK-6"),
            &["LOCK-6"],
        ),
        (
            "a P2SLH spend whose signature has one bit flipped",
            vec![item(&good, 0), flipped],
            Invalid("SIG-5"),
            &["LOCK-6", "SIG-5", "BLK-12"],
        ),
    ];
    for (comment, items, expect, covers) in p2slh_cases {
        let mut tx = base.clone();
        tx.inputs[0].witness = Witness(items);
        s.add(vec![tx], expect, covers, comment);
    }
    {
        let short_spent = [fund.outputs[2].clone()];
        let mut tx = spend(&[OutPoint::new(fund_id, 2)], vec![key(1).out(10_000 - FEE)]);
        sign_p2slh(&mut tx, 0, &slh, &short_spent, g);
        s.add(
            vec![tx],
            Invalid("LOCK-6"),
            &["LOCK-6"],
            "spending the version 3 output with a 31-byte program, signed by the key whose hash it truncates",
        );
    }

    // Hybrid spends.
    let hbase = spend(&[hyb_op], vec![key(1).out(10_000 - FEE)]);
    let mut hgood = hbase.clone();
    sign_p2hyb(&mut hgood, 0, &ml, &slh2, &hyb_spent, g);
    let hitems = hgood.inputs[0].witness.0.clone();
    let with = |i: usize, f: &dyn Fn(&mut Vec<u8>)| {
        let mut items = hitems.clone();
        f(&mut items[i]);
        items
    };
    let mut other_ml = hbase.clone();
    sign_p2hyb(&mut other_ml, 0, &key(3), &slh2, &hyb_spent, g);
    let mut slh_only = hbase.clone();
    sign_p2slh(&mut slh_only, 0, &slh2, &hyb_spent, g);
    let hyb_cases: Vec<(&str, Vec<Vec<u8>>, Expect, &[&str])> = vec![
        (
            "a hybrid spend whose ML-DSA signature has one bit flipped (the SLH-DSA one is valid)",
            with(2, &|b| b[100] ^= 1),
            Invalid("SIG-2"),
            &["LOCK-7", "SIG-2", "BLK-12"],
        ),
        (
            "a hybrid spend whose SLH-DSA signature has one bit flipped (the ML-DSA one is valid)",
            with(3, &|b| b[5_000] ^= 1),
            Invalid("SIG-5"),
            &["LOCK-7", "SIG-5", "BLK-12"],
        ),
        (
            "a hybrid spend with another ML-DSA key: the pair does not hash to the program",
            other_ml.inputs[0].witness.0.clone(),
            Invalid("LOCK-7"),
            &["LOCK-7"],
        ),
        (
            "a hybrid spend with the two signatures swapped",
            {
                let mut items = hitems.clone();
                items.swap(2, 3);
                items
            },
            Invalid("LOCK-7"),
            &["LOCK-7"],
        ),
        (
            "a hybrid spend with only the SLH-DSA key and signature",
            slh_only.inputs[0].witness.0.clone(),
            Invalid("LOCK-7"),
            &["LOCK-7"],
        ),
        (
            "a hybrid spend with a 3,310-byte ML-DSA signature",
            with(2, &|b| b.push(0)),
            Invalid("LOCK-7"),
            &["LOCK-7"],
        ),
    ];
    for (comment, items, expect, covers) in hyb_cases {
        let mut tx = hbase.clone();
        tx.inputs[0].witness = Witness(items);
        s.add(vec![tx], expect, covers, comment);
    }

    // Both, valid, in one transaction.
    let spent = [fund.outputs[0].clone(), fund.outputs[1].clone()];
    let mut tx = spend(&[p2slh_op, hyb_op], vec![key(1).out(20_000 - FEE)]);
    sign_p2slh(&mut tx, 0, &slh, &spent, g);
    sign_p2hyb(&mut tx, 1, &ml, &slh2, &spent, g);
    s.add(
        vec![tx],
        Tip,
        &["LOCK-6", "LOCK-7", "SIG-1", "SIG-2", "SIG-5", "BLK-12"],
        "valid: spending the P2SLH output and the hybrid output in one transaction, both signatures of the hybrid input over the same sighash",
    );
}

// ---- [PT-TREE]–[PT-SIG]: policy-tree outputs (ADR 0019), active on regtest from genesis -------

/// The swap secret of the policy-tree vectors; claim leaves lock to its SHA-256.
const PT_SECRET: [u8; 32] = [0x42; 32];

/// A refund time far ahead of every block of the vectors.
const FAR: u64 = 1_900_000_000;
/// A sequence that is not final ([TX-8]) and has no relative lock ([TX-9]).
const NOT_FINAL: u32 = SEQUENCE_FINAL - 1;

/// A policy-tree coin: its outpoint and output.
type PtCoin = (OutPoint, TxOut);

/// A policy tree of the vectors: each leaf with its path, and the root.
struct PtTree {
    leaves: Vec<(PolicyLeaf, Vec<Hash256>)>,
    root: Hash256,
}

impl PtTree {
    /// `B(refund[absolute], B(claim[SHA256(secret)], joint))`: key 2 claims, key 3 refunds, and
    /// the joint leaf is 2-of-2 with no lock. Leaves in the order claim, refund, joint.
    fn swap(absolute: u64) -> Self {
        let claim = PolicyLeaf::new(1, vec![key(2).pk], 0, 0, Some(sha256(&PT_SECRET))).unwrap();
        let refund = PolicyLeaf::new(1, vec![key(3).pk], 0, absolute, None).unwrap();
        let joint = PolicyLeaf::new(2, vec![key(2).pk, key(3).pk], 0, 0, None).unwrap();
        let inner = branch_hash(&claim.hash(), &joint.hash());
        let root = branch_hash(&refund.hash(), &inner);
        let (ch, rh) = (claim.hash(), refund.hash());
        Self {
            leaves: vec![
                (claim, vec![joint.hash(), rh]),
                (refund, vec![inner]),
                (joint, vec![ch, rh]),
            ],
            root,
        }
    }

    /// One leaf along `path` (siblings need not be leaves).
    fn one(leaf: PolicyLeaf, path: Vec<Hash256>) -> Self {
        let root = path.iter().fold(leaf.hash(), |h, s| branch_hash(&h, s));
        Self {
            leaves: vec![(leaf, path)],
            root,
        }
    }

    fn lock(&self) -> OutputLock {
        OutputLock::policy_tree(&self.root)
    }

    fn leaf(&self, i: usize) -> (&PolicyLeaf, &[Hash256]) {
        let (l, p) = &self.leaves[i];
        (l, p.as_slice())
    }
}

fn pt_spent(coins: &[PtCoin]) -> Vec<TxOut> {
    coins.iter().map(|c| c.1.clone()).collect()
}

/// An unsigned spend of `coins` to key 1 (their total less `FEE`), version 2, with `lock_time`
/// and every input's sequence `sequence`.
fn pt_tx(coins: &[PtCoin], lock_time: u64, sequence: u32) -> Transaction {
    let total: u64 = coins.iter().map(|c| c.1.value.units()).sum();
    let ops: Vec<OutPoint> = coins.iter().map(|c| c.0).collect();
    let mut tx = spend(&ops, vec![key(1).out(total - FEE)]);
    tx.lock_time = lock_time;
    for input in &mut tx.inputs {
        input.sequence = sequence;
    }
    tx
}

/// Fill input `i` of `tx` with `leaf` along `path`, `preimage`, and a tree signature by each
/// `(slot, key)` of `signers`.
#[allow(clippy::too_many_arguments)] // a vector builder: every part of the witness is a parameter
fn pt_fill(
    tx: &mut Transaction,
    i: usize,
    coins: &[PtCoin],
    g: BlockHash,
    leaf: &PolicyLeaf,
    path: &[Hash256],
    preimage: Option<&[u8]>,
    signers: &[(usize, u8)],
) {
    let spent = pt_spent(coins);
    let mut slots = vec![Vec::new(); leaf.keys().len()];
    for &(slot, k) in signers {
        slots[slot] = tree_signature(
            tx,
            i,
            &key(k),
            &leaf.hash(),
            &spent,
            g,
            TREE_SIGNING_CONTEXT,
        );
    }
    tx.inputs[i].witness = tree_witness(leaf, path, preimage, slots);
}

/// Fund `locks` (10,000 units each) from the oldest mature coin, as one valid block; the coins.
fn pt_fund(
    s: &mut Scenario,
    locks: Vec<OutputLock>,
    covers: &[&str],
    comment: &str,
) -> Vec<PtCoin> {
    const VALUE: u64 = 10_000;
    let c = s.coin(0);
    let n = u64::try_from(locks.len()).unwrap();
    let mut outs: Vec<TxOut> = locks
        .into_iter()
        .map(|lock| TxOut {
            value: units(VALUE),
            lock,
        })
        .collect();
    outs.push(key(1).out(c.out.value.units() - n * VALUE - FEE));
    let fund = s.pay(&[c], outs);
    s.add(vec![fund.clone()], Expect::Tip, covers, comment);
    (0..fund.outputs.len() - 1)
        .map(|v| {
            (
                OutPoint::new(fund.txid(), u32::try_from(v).unwrap()),
                fund.outputs[v].clone(),
            )
        })
        .collect()
}

/// [PT-TREE], [PT-LEAF], [PT-HASH], [PT-TIME], [PT-SIG]: policy-tree outputs, which regtest
/// activates at genesis (ADR 0019). Every invalid spend breaks one check only, so the rule it
/// names does not depend on the order of the checks; the order is still the SPEC's.
#[allow(clippy::similar_names)] // rh, rt, rl and their coins: one name per lock kind
fn policy_tree_vectors(s: &mut Scenario) {
    use Expect::{Invalid, Tip};
    let g = s.genesis();
    let x = PT_SECRET;

    // ---- Part 1: claims, joint spends, leaves, paths and signatures (no clock involved) -----
    let s1 = PtTree::swap(FAR);
    let s2 = PtTree::swap(FAR);
    let l23 = PtTree::one(
        PolicyLeaf::new(2, vec![key(4).pk, key(5).pk, key(6).pk], 0, 0, None).unwrap(),
        vec![],
    );
    let d8 = PtTree::one(
        PolicyLeaf::new(1, vec![key(4).pk], 0, 0, None).unwrap(),
        (0..8u8).map(|i| sha256(&[0x80 | i])).collect(),
    );
    let k16 = PtTree::one(
        PolicyLeaf::new(
            16,
            (10..26u8).map(|i| key(i).pk).collect(),
            0,
            0,
            Some(sha256(&x)),
        )
        .unwrap(),
        vec![],
    );
    let good = PolicyLeaf::new(1, vec![key(4).pk, key(5).pk], 0, 0, None)
        .unwrap()
        .to_bytes();
    let edit = |at: usize, v: u8| {
        let mut b = good.clone();
        b[at] = v;
        b
    };
    let rel = |r: u32| {
        let mut b = good.clone();
        let at = b.len() - 12;
        b[at..at + 4].copy_from_slice(&r.to_le_bytes());
        b
    };
    let dup = {
        let mut b = good.clone();
        let first = good[3..3 + 1_953].to_vec();
        b[3 + 1_953..3 + 2 * 1_953].copy_from_slice(&first);
        b
    };
    let bad_leaves: Vec<(&str, Vec<u8>)> = vec![
        ("leaf version 2", edit(0, 2)),
        ("m = 0", edit(1, 0)),
        ("m = 3 of n = 2", edit(1, 3)),
        ("n = 17", edit(2, 17)),
        ("n = 3 with the bytes of two keys", edit(2, 3)),
        ("key type 0x02", edit(3, 2)),
        ("one trailing byte", [good.clone(), vec![0]].concat()),
        ("one byte short", good[..good.len() - 1].to_vec()),
        ("the same key twice", dup),
        (
            "a relative lock of bit 22 with a zero value",
            rel(0x0040_0000),
        ),
        ("a relative lock with bit 16 set", rel(1 << 16)),
    ];
    let mut locks = vec![s1.lock(), s2.lock(), l23.lock(), d8.lock(), k16.lock()];
    locks.extend(
        bad_leaves
            .iter()
            .map(|(_, b)| OutputLock::policy_tree(&leaf_hash(b))),
    );
    locks.push(OutputLock {
        version: 5,
        program: vec![0x55; 31],
    });
    let coins = pt_fund(
        s,
        locks,
        &["PT-TREE", "LOCK-5"],
        "valid: creating policy-tree outputs (version 0x05, 32-byte roots), some committing to malformed leaves, and a version 0x05 output with a 31-byte program",
    );

    // Claims of s1 (a version 1 leaf at depth 2).
    let sc = [coins[0].clone()];
    let (claim, cpath) = s1.leaf(0);
    let claim_tx = |preimage: &[u8]| {
        let mut t = pt_tx(&sc, 0, SEQUENCE_FINAL);
        pt_fill(&mut t, 0, &sc, g, claim, cpath, Some(preimage), &[(0, 2)]);
        t
    };
    for (pre, why) in [
        ([0x43u8; 32].to_vec(), "a wrong 32-byte preimage"),
        (
            x[..31].to_vec(),
            "a 31-byte preimage (a prefix of the secret)",
        ),
        (
            [x.as_slice(), &[0]].concat(),
            "a 33-byte preimage (the secret and a zero)",
        ),
        (Vec::new(), "an empty preimage"),
    ] {
        s.add(
            vec![claim_tx(&pre)],
            Invalid("PT-HASH"),
            &["PT-HASH"],
            &format!("a swap claim with {why}"),
        );
    }
    let mut absent = claim_tx(&x);
    absent.inputs[0].witness.0.remove(2);
    s.add(
        vec![absent],
        Invalid("PT-HASH"),
        &["PT-HASH"],
        "a swap claim with no preimage: the signature sits where the preimage goes",
    );
    let spent_sc = pt_spent(&sc);
    let with_sig = |sig: Vec<u8>| {
        let mut t = claim_tx(&x);
        t.inputs[0].witness.0[3] = sig;
        t
    };
    let base = claim_tx(&x);
    let sighash = SighashCache::new(&base, &spent_sc, g)
        .unwrap()
        .sighash(0)
        .unwrap();
    let sig_cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "a swap claim signed by the refund key",
            tree_signature(
                &base,
                0,
                &key(3),
                &claim.hash(),
                &spent_sc,
                g,
                TREE_SIGNING_CONTEXT,
            ),
        ),
        (
            "a swap claim whose signature is over the bare sighash (tree context)",
            key(2)
                .sk
                .sign_deterministic(sighash.as_bytes(), TREE_SIGNING_CONTEXT)
                .unwrap()
                .as_bytes()
                .to_vec(),
        ),
        (
            "a swap claim whose signature is over the tree message under \"LATARIS/tx/v1\"",
            tree_signature(
                &base,
                0,
                &key(2),
                &claim.hash(),
                &spent_sc,
                g,
                TX_SIGNING_CONTEXT,
            ),
        ),
        (
            "a swap claim with the signature key 2 made for the joint leaf",
            tree_signature(
                &base,
                0,
                &key(2),
                &s1.leaf(2).0.hash(),
                &spent_sc,
                g,
                TREE_SIGNING_CONTEXT,
            ),
        ),
    ];
    for (why, sig) in sig_cases {
        s.add(
            vec![with_sig(sig)],
            Invalid("PT-SIG"),
            &["PT-SIG", "BLK-12"],
            why,
        );
    }
    let full: Vec<u8> = cpath.iter().flat_map(|h| h.to_bytes()).collect();
    let mut flipped = full.clone();
    flipped[40] ^= 1;
    let nine: Vec<u8> = (0..9u8).flat_map(|i| sha256(&[i]).to_bytes()).collect();
    for (path, why) in [
        (flipped, "one bit of the path flipped"),
        (full[..32].to_vec(), "one hash of the path missing"),
        (full[..31].to_vec(), "a 31-byte path"),
        (Vec::new(), "an empty path (the claim leaf is not the root)"),
        (nine, "a path of 9 hashes"),
    ] {
        let mut t = claim_tx(&x);
        t.inputs[0].witness.0[1] = path;
        s.add(
            vec![t],
            Invalid("PT-TREE"),
            &["PT-TREE"],
            &format!("a swap claim with {why}"),
        );
    }
    let mut other_leaf = claim_tx(&x);
    other_leaf.inputs[0].witness.0[0] = s1.leaf(2).0.to_bytes();
    s.add(
        vec![other_leaf],
        Invalid("PT-TREE"),
        &["PT-TREE"],
        "the joint leaf presented with the claim leaf's path: the fold misses the root",
    );
    s.add(
        vec![claim_tx(&x)],
        Tip,
        &[
            "PT-TREE", "PT-LEAF", "PT-HASH", "PT-TIME", "PT-SIG", "BLK-12",
        ],
        "valid: a swap claim by the 32-byte preimage (a version 1 leaf at depth 2, one key)",
    );

    // The joint leaf of s2: 2-of-2.
    let jc = [coins[1].clone()];
    let (joint, jpath) = s2.leaf(2);
    let joint_tx = |signers: &[(usize, u8)]| {
        let mut t = pt_tx(&jc, 0, SEQUENCE_FINAL);
        pt_fill(&mut t, 0, &jc, g, joint, jpath, None, signers);
        t
    };
    let mut reuse = joint_tx(&[(0, 2), (1, 3)]);
    reuse.inputs[0].witness.0[2] = tree_signature(
        &reuse,
        0,
        &key(2),
        &s2.leaf(0).0.hash(),
        &pt_spent(&jc),
        g,
        TREE_SIGNING_CONTEXT,
    );
    s.add(
        vec![reuse],
        Invalid("PT-SIG"),
        &["PT-SIG"],
        "a joint spend whose key 2 signature was made for the claim leaf (another leaf's hash)",
    );
    s.add(
        vec![joint_tx(&[(1, 3)])],
        Invalid("PT-LEAF"),
        &["PT-LEAF"],
        "a 2-of-2 joint spend with one signature",
    );
    s.add(
        vec![joint_tx(&[(0, 2), (1, 3)])],
        Tip,
        &["PT-TREE", "PT-LEAF", "PT-SIG", "BLK-12"],
        "valid: a 2-of-2 joint spend with no lock",
    );

    // A one-leaf tree, 2-of-3.
    let lc = [coins[2].clone()];
    let (l, lpath) = l23.leaf(0);
    let l_tx = |signers: &[(usize, u8)]| {
        let mut t = pt_tx(&lc, 0, SEQUENCE_FINAL);
        pt_fill(&mut t, 0, &lc, g, l, lpath, None, signers);
        t
    };
    s.add(
        vec![l_tx(&[(0, 4)])],
        Invalid("PT-LEAF"),
        &["PT-LEAF"],
        "a 2-of-3 spend with m - 1 = 1 signature",
    );
    s.add(
        vec![l_tx(&[(0, 4), (1, 5), (2, 6)])],
        Invalid("PT-LEAF"),
        &["PT-LEAF"],
        "a 2-of-3 spend with m + 1 = 3 signatures",
    );
    let mut long = l_tx(&[(0, 4), (2, 6)]);
    long.inputs[0].witness.0[2].push(0);
    s.add(
        vec![long],
        Invalid("PT-LEAF"),
        &["PT-LEAF"],
        "a 2-of-3 spend with a 3,310-byte signature",
    );
    let mut extra = l_tx(&[(0, 4), (2, 6)]);
    extra.inputs[0].witness.0.push(Vec::new());
    s.add(
        vec![extra],
        Invalid("PT-LEAF"),
        &["PT-LEAF"],
        "a 2-of-3 spend with four signature slots",
    );
    s.add(
        vec![l_tx(&[(0, 4), (2, 6)])],
        Tip,
        &["PT-TREE", "PT-LEAF", "PT-SIG"],
        "valid: a one-leaf tree (empty path), 2-of-3 with the middle slot empty",
    );

    // Depth 8.
    let dc = [coins[3].clone()];
    let (dl, dpath) = d8.leaf(0);
    let mut deep9 = pt_tx(&dc, 0, SEQUENCE_FINAL);
    let nine_path: Vec<Hash256> = dpath.iter().copied().chain([sha256(b"ninth")]).collect();
    pt_fill(&mut deep9, 0, &dc, g, dl, &nine_path, None, &[(0, 4)]);
    s.add(
        vec![deep9],
        Invalid("PT-TREE"),
        &["PT-TREE"],
        "a path of 9 hashes (the 8 of a depth-8 leaf and one more)",
    );
    let mut deep = pt_tx(&dc, 0, SEQUENCE_FINAL);
    pt_fill(&mut deep, 0, &dc, g, dl, dpath, None, &[(0, 4)]);
    s.add(
        vec![deep],
        Tip,
        &["PT-TREE"],
        "valid: a leaf at depth 8 (a path of 8 hashes, 256 bytes)",
    );

    // Sixteen keys with a hash lock: 19 witness items, a 31,295-byte leaf.
    let kc = [coins[4].clone()];
    let (kl, kpath) = k16.leaf(0);
    let mut big = pt_tx(&kc, 0, SEQUENCE_FINAL);
    let signers: Vec<(usize, u8)> = (0..16u8).map(|j| (usize::from(j), 10 + j)).collect();
    pt_fill(&mut big, 0, &kc, g, kl, kpath, Some(&x), &signers);
    s.add(
        vec![big],
        Tip,
        &["PT-LEAF", "PT-HASH", "PT-SIG"],
        "valid: a 16-of-16 version 1 leaf (31,295 bytes, 19 witness items)",
    );

    // Malformed leaves, each committed by its own one-leaf tree.
    for (i, (why, leaf)) in bad_leaves.iter().enumerate() {
        let bc = [coins[5 + i].clone()];
        let mut t = pt_tx(&bc, 0, SEQUENCE_FINAL);
        t.inputs[0].witness = Witness(vec![leaf.clone(), Vec::new(), Vec::new(), Vec::new()]);
        s.add(
            vec![t],
            Invalid("PT-LEAF"),
            &["PT-LEAF"],
            &format!("a spend through a leaf with {why}"),
        );
    }
    // A version 0x05 output with a 31-byte program is not a tree: [LOCK-5].
    let oc = [coins[5 + bad_leaves.len()].clone()];
    s.add(
        vec![pt_tx(&oc, 0, SEQUENCE_FINAL)],
        Tip,
        &["LOCK-5", "PT-TREE"],
        "valid: a version 0x05 output with a 31-byte program spent with no witness (anyone can spend it, [LOCK-5])",
    );

    // ---- Part 2: locks, at their thresholds and around them ----------------------------------
    for _ in 0..11 {
        s.add(
            vec![],
            Tip,
            &[],
            "setup: an empty block (every median time past below moves 600 s a block)",
        );
    }
    let c = s.next_height(); // the funding block's height
    let t1 = s.mtp_after(1); // the tip's median time past once the funding block is in
    let open = t1 - 100_000; // a time long past
    let k4 = |relative: u32, absolute: u64| {
        PtTree::one(
            PolicyLeaf::new(1, vec![key(4).pk], relative, absolute, None).unwrap(),
            vec![],
        )
    };
    let r1 = PtTree::swap(t1);
    let r2 = PtTree::swap(t1 - 1);
    let rh = k4(2, 0);
    let rt = k4(0x0040_0002, 0);
    let ha = k4(0, u64::from(c) + 1);
    let rl = k4(2, 0);
    let ra = PtTree::swap(open - 50_000);
    let rb = PtTree::swap(open);
    let habs = k4(0, 1);
    let trees = [&r1, &r2, &rh, &rt, &ha, &rl, &ra, &rb, &rb, &rb, &habs];
    let coins = pt_fund(
        s,
        trees.iter().map(|t| t.lock()).collect(),
        &["PT-TREE"],
        "valid: creating policy-tree outputs with timelocks",
    );
    let one = |i: usize| [coins[i].clone()];
    let (r1c, r2c, rhc, rtc, hac, rlc) = (one(0), one(1), one(2), one(3), one(4), one(5));
    let (rac, rbc, clc, jnc, habc) = (
        coins[6].clone(),
        coins[7].clone(),
        coins[8].clone(),
        coins[9].clone(),
        coins[10].clone(),
    );
    let single = |cs: &[PtCoin],
                  tree: &PtTree,
                  leaf: usize,
                  lock_time: u64,
                  seq: u32,
                  version: u32,
                  signer: u8| {
        let mut t = pt_tx(cs, lock_time, seq);
        t.version = version;
        let (l, p) = tree.leaf(leaf);
        pt_fill(&mut t, 0, cs, g, l, p, None, &[(0, signer)]);
        t
    };
    // In the block after the funding block (height c + 1).
    s.add(
        vec![single(&r1c, &r1, 1, t1, NOT_FINAL, 2, 3)],
        Invalid("TX-8"),
        &["TX-8", "PT-TIME"],
        "a swap refund whose lock time is T, in a block whose parent's median time past is T: not final yet",
    );
    s.add(
        vec![single(&rhc, &rh, 0, 0, 2, 2, 4)],
        Invalid("TX-9"),
        &["TX-9", "PT-TIME"],
        "a relative height lock of 2 blocks, one block early",
    );
    s.add(
        vec![single(&rtc, &rt, 0, 0, 0x0040_0002, 2, 4)],
        Invalid("TX-9"),
        &["TX-9", "PT-TIME"],
        "a relative time lock of 2 × 512 s, one 512-second unit early",
    );
    s.add(
        vec![single(&hac, &ha, 0, u64::from(c) + 1, NOT_FINAL, 2, 4)],
        Invalid("TX-8"),
        &["TX-8", "PT-TIME"],
        "an absolute height lock, spent in the block at that height: not final yet",
    );
    s.add(
        vec![single(&r2c, &r2, 1, t1 - 1, NOT_FINAL, 2, 3)],
        Tip,
        &["PT-TIME", "TX-8"],
        "valid: a swap refund whose lock time is T, in a block whose parent's median time past is T + 1",
    );
    // Height c + 2: each lock exactly at its threshold.
    s.add(
        vec![
            single(&rhc, &rh, 0, 0, 2, 2, 4),
            single(&rtc, &rt, 0, 0, 0x0040_0002, 2, 4),
            single(&hac, &ha, 0, u64::from(c) + 1, NOT_FINAL, 2, 4),
        ],
        Tip,
        &["PT-TIME", "TX-8", "TX-9"],
        "valid: a relative height lock, a relative time lock and an absolute height lock, each at its threshold",
    );
    // Conditions the transaction itself breaks, whatever the height.
    for (t, why) in [
        (
            single(&rlc, &rl, 0, 0, 2, 1, 4),
            "a relative lock in a version 1 transaction",
        ),
        (
            single(&rlc, &rl, 0, 0, 2 | (1 << 31), 2, 4),
            "a relative lock with sequence bit 31 set",
        ),
        (
            single(&rlc, &rl, 0, 0, 0x0040_0002, 2, 4),
            "a relative height lock with a time-based sequence",
        ),
        (
            single(&rlc, &rl, 0, 0, 1, 2, 4),
            "a relative lock of 2 with a sequence of 1",
        ),
        (
            single(&[rbc.clone()], &rb, 1, 5, NOT_FINAL, 2, 3),
            "a time-based refund with a height as lock time",
        ),
        (
            single(&[rbc.clone()], &rb, 1, open, SEQUENCE_FINAL, 2, 3),
            "a refund whose input has the final sequence",
        ),
        (
            single(&[rbc.clone()], &rb, 1, open - 1, NOT_FINAL, 2, 3),
            "a refund whose lock time is one second below its lock",
        ),
    ] {
        s.add(vec![t], Invalid("PT-TIME"), &["PT-TIME"], why);
    }
    let two = |a: (&PtCoin, &PtTree, usize, &[(usize, u8)], Option<&[u8]>),
               b: (&PtCoin, &PtTree, usize, &[(usize, u8)], Option<&[u8]>),
               lock_time: u64| {
        let cs = [a.0.clone(), b.0.clone()];
        let mut t = pt_tx(&cs, lock_time, NOT_FINAL);
        for (i, (_, tree, leaf, signers, pre)) in [a, b].into_iter().enumerate() {
            let (l, p) = tree.leaf(leaf);
            pt_fill(&mut t, i, &cs, g, l, p, pre, signers);
        }
        t
    };
    let k3: &[(usize, u8)] = &[(0, 3)];
    let k4s: &[(usize, u8)] = &[(0, 4)];
    let k2: &[(usize, u8)] = &[(0, 2)];
    let k23: &[(usize, u8)] = &[(0, 2), (1, 3)];
    s.add(
        vec![two(
            (&rac, &ra, 1, k3, None),
            (&rbc, &rb, 1, k3, None),
            open - 50_000,
        )],
        Invalid("PT-TIME"),
        &["PT-TIME"],
        "two refunds with different absolutes, with the lock time of the smaller: below the larger",
    );
    s.add(
        vec![two(
            (&habc, &habs, 0, k4s, None),
            (&rac, &ra, 1, k3, None),
            open - 50_000,
        )],
        Invalid("PT-TIME"),
        &["PT-TIME"],
        "a height absolute and a time absolute in one transaction: no lock time meets both",
    );
    s.add(
        vec![two(
            (&rac, &ra, 1, k3, None),
            (&rbc, &rb, 1, k3, None),
            open,
        )],
        Tip,
        &["PT-TIME"],
        "valid: two refunds with different absolutes, with the lock time of the larger",
    );
    s.add(
        vec![two(
            (&clc, &rb, 0, k2, Some(x.as_slice())),
            (&jnc, &rb, 1, k3, None),
            open,
        )],
        Tip,
        &["PT-TIME", "PT-HASH"],
        "valid: two swap inputs with different leaves (a claim and a refund) at one lock time",
    );
    // The joint leaf (no absolute) and a refund.
    let more = pt_fund(
        s,
        vec![rb.lock(), rb.lock()],
        &["PT-TREE"],
        "valid: creating two more policy-tree outputs",
    );
    s.add(
        vec![two(
            (&more[0], &rb, 2, k23, None),
            (&more[1], &rb, 1, k3, None),
            open,
        )],
        Tip,
        &["PT-TIME"],
        "valid: two inputs, one through a leaf with no absolute lock (the joint leaf), at the other's lock time",
    );
}

/// A coinbase variant: the block on the tip with its coinbase edited.
/// [PT-TREE] on every network (SPEC §6.1): version 0x05 is a policy tree from genesis on main, the
/// public testnet (devnet) and regtest. For each network, a swap claim (a version 1 leaf, the secret,
/// key 2) signed under that network's genesis hash, checked with that network's witness rules at
/// heights 0, 1 and 1,000,000: valid; signed for another network's genesis: [PT-SIG] (the tree
/// message commits to the sighash, which commits to the genesis hash, [SIG-1]); with a wrong
/// preimage: [PT-HASH]. Under the base rules ([LOCK-5]) both would be valid, so the invalid ones
/// show the rules in force at height 0. No block is involved: each entry is a transaction, the
/// outputs it spends, a network and a height.
fn network_tree_spends() -> Value {
    use ltr_consensus::validation::verify_tx_witnesses_with;
    let mut out = Vec::new();
    for n in Network::ALL {
        let p = params(n);
        let tree = PtTree::swap(FAR);
        let funding = ltr_primitives::Txid(sha256(format!("tree coin on {n}").as_bytes()));
        let coins = [(
            OutPoint::new(funding, 0),
            TxOut {
                value: units(10_000),
                lock: tree.lock(),
            },
        )];
        let spent = pt_spent(&coins);
        let (claim, path) = tree.leaf(0);
        let claim_tx = |g: BlockHash, preimage: &[u8]| {
            let mut t = pt_tx(&coins, 0, SEQUENCE_FINAL);
            pt_fill(&mut t, 0, &coins, g, claim, path, Some(preimage), &[(0, 2)]);
            t
        };
        let other = if n == Network::Main {
            Network::Devnet
        } else {
            Network::Main
        };
        let cases: [(Transaction, Option<&str>, &[&str], String, &[u32]); 3] = [
            (
                claim_tx(p.genesis_hash, &PT_SECRET),
                None,
                &["PT-TREE", "PT-LEAF", "PT-HASH", "PT-TIME", "PT-SIG"],
                format!("a swap claim on {n}, signed for its genesis: valid from genesis"),
                &[0, 1, 1_000_000],
            ),
            (
                claim_tx(params(other).genesis_hash, &PT_SECRET),
                Some("PT-SIG"),
                &["PT-SIG", "SIG-1"],
                format!("the same claim on {n}, signed for {other}'s genesis"),
                &[0],
            ),
            (
                claim_tx(p.genesis_hash, &[0x43; 32]),
                Some("PT-HASH"),
                &["PT-HASH"],
                format!("a claim on {n} with a wrong 32-byte preimage"),
                &[0],
            ),
        ];
        for (tx, error, covers, comment, heights) in cases {
            for &height in heights {
                let r =
                    verify_tx_witnesses_with(&tx, &spent, p.genesis_hash, p.witness_rules(height));
                assert_eq!(
                    r.as_ref().err().map(ConsensusError::rule),
                    error,
                    "{comment} at height {height}: {r:?}"
                );
                let mut v = json!({
                    "comment": comment,
                    "covers": covers,
                    "network": n.name(),
                    "height": height,
                    "tx": hex::encode(tx.encode()),
                    "spent": spent.iter().map(|o| hex::encode(o.encode())).collect::<Vec<_>>(),
                    "expect": if error.is_some() { "invalid" } else { "valid" },
                });
                if let Some(rule) = error {
                    v["error"] = json!(rule);
                }
                out.push(v);
            }
        }
    }
    json!(out)
}

fn with_coinbase(s: &Scenario, edit: impl FnOnce(&mut Transaction)) -> Block {
    remine(s.build(vec![], 0), |b| edit(&mut b.txs[0]))
}

fn main_scenario() -> Value {
    use Expect::{Decode, Invalid, Stored, Tip};
    let mut s = Scenario::new("main");

    // ---- the start of the chain -----------------------------------------------------------
    s.add(
        vec![],
        Tip,
        &[
            "GEN-1",
            "DIFF-1",
            "SUBSIDY-1",
            "POW-1",
            "POW-2",
            "POW-3",
            "POW-4",
            "BLK-2",
            "BLK-3",
            "BLK-4",
            "BLK-6",
            "BLK-7",
            "BLK-8",
            "TX-6",
            "TX-7",
        ],
        "block 1 on the regtest genesis: coinbase only, paying exactly the subsidy",
    );
    for _ in 0..129 {
        s.add(
            vec![],
            Tip,
            &[],
            "setup: an empty block (its coinbase matures 100 blocks later)",
        );
    }

    // ---- §3 transactions, §5 signatures, [LOCK-2] -----------------------------------------
    let (c0, c1, c2, c3) = (s.coin(0), s.coin(1), s.coin(2), s.coin(3));
    let no_inputs = Transaction {
        version: 2,
        inputs: vec![],
        outputs: vec![key(1).out(1)],
        lock_time: 0,
    };
    s.add(
        vec![no_inputs],
        Invalid("TX-3"),
        &["TX-3"],
        "a transaction with no inputs",
    );
    let tx = s.pay(&[c0.clone()], vec![]);
    s.add(
        vec![tx],
        Invalid("TX-3"),
        &["TX-3"],
        "a transaction with no outputs",
    );
    let over = TxOut {
        value: units(MAX_MONEY + 1),
        lock: key(1).lock(),
    };
    let tx = s.pay(&[c0.clone()], vec![over]);
    s.add(
        vec![tx],
        Invalid("TX-4"),
        &["TX-4"],
        "an output of MAX_MONEY + 1",
    );
    let max = TxOut {
        value: units(MAX_MONEY),
        lock: key(1).lock(),
    };
    let tx = s.pay(&[c0.clone()], vec![max.clone(), max]);
    s.add(
        vec![tx],
        Invalid("TX-4"),
        &["TX-4"],
        "two outputs of MAX_MONEY each: the sum is above MAX_MONEY",
    );
    let tx = s.pay(&[c0.clone(), c0.clone()], vec![key(2).out(1)]);
    s.add(
        vec![tx],
        Invalid("TX-5"),
        &["TX-5"],
        "the same outpoint spent twice by one transaction",
    );

    let both = [c0.clone(), c1.clone()];
    let total = c0.out.value.units() + c1.out.value.units();
    let ops2: Vec<OutPoint> = both.iter().map(|c| c.op).collect();
    let two_in = || spend(&ops2, vec![key(2).out(total - FEE)]);
    {
        // [SIG-1]: input 0 signs a sighash computed with a wrong amount for input 1.
        let mut tx = two_in();
        let mut spent: Vec<TxOut> = both.iter().map(|c| c.out.clone()).collect();
        sign_input(&mut tx, 1, &key(1), &spent, s.genesis(), TX_SIGNING_CONTEXT);
        spent[1].value = units(spent[1].value.units() + 1);
        sign_input(&mut tx, 0, &key(1), &spent, s.genesis(), TX_SIGNING_CONTEXT);
        s.add(
            vec![tx],
            Invalid("SIG-2"),
            &["SIG-1", "BLK-12"],
            "input 0 is signed over a sighash with input 1's amount one unit higher: every input commits to all spent amounts",
        );
    }
    {
        let mut tx = s.pay(&[c0.clone()], vec![key(2).out(c0.out.value.units() - FEE)]);
        let spent = [c0.out.clone()];
        sign_input(&mut tx, 0, &key(1), &spent, s.genesis(), b"LATARIS/tx/v2");
        s.add(
            vec![tx],
            Invalid("SIG-2"),
            &["SIG-2", "BLK-12"],
            "signed with the context string LATARIS/tx/v2 instead of LATARIS/tx/v1",
        );
        let mut tx = s.pay(&[c0.clone()], vec![key(2).out(c0.out.value.units() - FEE)]);
        let main_genesis = params(Network::Main).genesis_hash;
        sign_input(
            &mut tx,
            0,
            &key(1),
            &spent,
            main_genesis,
            TX_SIGNING_CONTEXT,
        );
        s.add(
            vec![tx],
            Invalid("SIG-2"),
            &["SIG-2", "SIG-1"],
            "signed for main: the sighash commits to the genesis hash",
        );
    }
    let good = s.pay(&[c0.clone()], vec![key(2).out(c0.out.value.units() - FEE)]);
    let mut variants: Vec<(&str, &[&str], Expect, Transaction)> = Vec::new();
    {
        let mut tx = good.clone();
        tx.inputs[0].witness.0[1].pop();
        variants.push((
            "a signature of 3,308 bytes",
            &["SIG-3", "LOCK-2"],
            Invalid("LOCK-2"),
            tx,
        ));
        let mut tx = good.clone();
        tx.inputs[0].witness.0[1].push(0);
        variants.push((
            "a signature of 3,310 bytes",
            &["SIG-3", "LOCK-2"],
            Invalid("LOCK-2"),
            tx,
        ));
        let mut tx = good.clone();
        // The last byte is the hint count of the last polynomial; ω = 55 for ML-DSA-65.
        tx.inputs[0].witness.0[1][3308] = 56;
        variants.push((
            "a signature whose hint encoding is malformed (a count above ω = 55): FIPS 204 decoding rejects it",
            &["SIG-4", "BLK-12"],
            Invalid("SIG-2"),
            tx,
        ));
        let mut tx = good.clone();
        let other = key(2);
        let spent = [c0.out.clone()];
        sign_input(&mut tx, 0, &other, &spent, s.genesis(), TX_SIGNING_CONTEXT);
        variants.push((
            "a valid signature by key 2 for an output locked to key 1's hash",
            &["LOCK-2", "BLK-12"],
            Invalid("LOCK-2"),
            tx,
        ));
        let mut tx = good.clone();
        tx.inputs[0].witness.0.push(vec![]);
        variants.push((
            "a P2PQH witness of three items",
            &["LOCK-2"],
            Invalid("LOCK-2"),
            tx,
        ));
        let mut tx = good.clone();
        tx.inputs[0].witness.0[0].pop();
        variants.push((
            "a public key of 1,951 bytes",
            &["LOCK-2"],
            Invalid("LOCK-2"),
            tx,
        ));
    }
    for (comment, covers, expect, tx) in variants {
        s.add(vec![tx], expect, covers, comment);
    }

    // One valid block funds what follows.
    let data80 = OutputLock::data(&[0x42; 80]).unwrap();
    let tx_a = s.pay(
        &both,
        vec![
            key(1).out(total - FEE),
            TxOut {
                value: units(0),
                lock: data80.clone(),
            },
        ],
    );
    // Version 5: regtest gives 3 and 4 their [LOCK-6] and [LOCK-7] meanings from genesis.
    let v5 = OutputLock {
        version: 5,
        program: vec![0x51],
    };
    let vff = OutputLock {
        version: 0xFF,
        program: vec![0xAB; 80],
    };
    let mut outs: Vec<TxOut> = (0..21)
        .map(|_| TxOut {
            value: units(1_000),
            lock: v5.clone(),
        })
        .collect();
    outs.push(TxOut {
        value: units(1_000),
        lock: vff.clone(),
    });
    outs.push(key(1).out(c2.out.value.units() - 22_000 - FEE));
    let tx_b = s.pay(&[c2.clone()], outs);
    let policy = MultisigPolicy::new(2, vec![key(2).pk, key(3).pk, key(4).pk]).unwrap();
    let mut bad_policy = vec![3u8, 2];
    bad_policy.extend_from_slice(key(2).pk.as_bytes());
    bad_policy.extend_from_slice(key(3).pk.as_bytes());
    let bad_policy_lock = OutputLock {
        version: 2,
        program: tagged_hash(Tag::P2pqms, &bad_policy).as_bytes().to_vec(),
    };
    let tx_c = s.pay(
        &[c3.clone()],
        vec![
            TxOut {
                value: units(10_000),
                lock: OutputLock::p2pqms(&policy),
            },
            TxOut {
                value: units(10_000),
                lock: bad_policy_lock.clone(),
            },
            key(1).out(c3.out.value.units() - 20_000 - FEE),
        ],
    );
    s.add(
        vec![tx_a.clone(), tx_b.clone(), tx_c.clone()],
        Tip,
        &[
            "TX-1", "TX-2", "TX-3", "TX-4", "TX-5", "SIG-1", "SIG-2", "SIG-3", "SIG-4", "LOCK-1",
            "LOCK-2", "LOCK-3", "LOCK-4", "LOCK-5", "BLK-5", "BLK-12", "BLK-13",
        ],
        "valid: a two-input P2PQH payment with a zero-value 80-byte data carrier, 21 outputs of reserved version 5 and one of 0xFF, and a 2-of-3 P2PQMS output; three transactions with distinct txids, all creating new outpoints",
    );
    let tx_b_id = tx_b.txid();
    let tx_c_id = tx_c.txid();

    // ---- §4 output locks --------------------------------------------------------------------
    let c = s.coin(0);
    let tx = s.pay(
        &[c.clone()],
        vec![
            TxOut {
                value: units(1),
                lock: data80,
            },
            key(1).out(c.out.value.units() - 1 - FEE),
        ],
    );
    s.add(
        vec![tx],
        Invalid("LOCK-1"),
        &["LOCK-1"],
        "a data-carrier output of value 1",
    );
    let unspendable = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(tx_a.txid(), 1),
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![]),
        }],
        outputs: vec![key(1).out(0)],
        lock_time: 0,
    };
    s.add(
        vec![unspendable],
        Invalid("BLK-10"),
        &["LOCK-1", "BLK-10"],
        "spending a data-carrier output: it never enters the UTXO set",
    );
    let genesis_spend = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(s.p.genesis.txs[0].txid(), 0),
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![]),
        }],
        outputs: vec![key(1).out(0)],
        lock_time: 0,
    };
    s.add(
        vec![genesis_spend],
        Invalid("BLK-10"),
        &["GEN-1", "BLK-10"],
        "spending the genesis output: it adds nothing to the UTXO set",
    );
    for (version, len) in [(1u8, 31usize), (2, 33)] {
        let lock = OutputLock {
            version,
            program: vec![0x11; len],
        };
        let tx = s.pay(
            &[c.clone()],
            vec![
                TxOut {
                    value: units(1_000),
                    lock,
                },
                key(1).out(c.out.value.units() - 1_000 - FEE),
            ],
        );
        s.add(
            vec![tx],
            Invalid("LOCK-4"),
            &["LOCK-4"],
            &format!("an output of version {version} with a {len}-byte program"),
        );
    }
    {
        let lock = OutputLock {
            version: 5,
            program: vec![0x11; 81],
        };
        let tx = s.pay(
            &[c.clone()],
            vec![
                TxOut {
                    value: units(1_000),
                    lock,
                },
                key(1).out(c.out.value.units() - 1_000 - FEE),
            ],
        );
        let b = s.build(vec![tx], 0);
        s.step_bytes(
            &b.encode(),
            NOW,
            Decode,
            &["LOCK-5"],
            "an output of reserved version 5 with an 81-byte program: above the 80-byte cap",
        );
    }
    // Reserved versions are anyone-can-spend, with any witness.
    let spend_v5 = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(tx_b_id, 20),
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![b"any witness at all".to_vec(), vec![]]),
        }],
        outputs: vec![key(1).out(1_000 - FEE / 2)],
        lock_time: 0,
    };
    let spend_vff = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(tx_b_id, 21),
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![]),
        }],
        outputs: vec![key(1).out(1_000 - FEE / 2)],
        lock_time: 0,
    };
    s.add(
        vec![spend_v5, spend_vff],
        Tip,
        &["LOCK-5", "BLK-12"],
        "valid: spending outputs of reserved versions 5 and 0xFF, with an arbitrary witness and with none",
    );

    // [LOCK-3]: a 2-of-3 policy (keys 2, 3, 4).
    let ms_op = OutPoint::new(tx_c_id, 0);
    let ms_out = TxOut {
        value: units(10_000),
        lock: OutputLock::p2pqms(&policy),
    };
    let ms_tx = spend(&[ms_op], vec![key(1).out(10_000 - FEE)]);
    let ms_spent = [ms_out];
    let sig = |k: u8| signature(&ms_tx, 0, &key(k), &ms_spent, s.genesis());
    let (s2, s3, s4) = (sig(2), sig(3), sig(4));
    let pol = policy.to_bytes();
    let one_of_three = MultisigPolicy::new(1, vec![key(2).pk, key(3).pk, key(4).pk])
        .unwrap()
        .to_bytes();
    let ms_cases: Vec<(&str, Vec<Vec<u8>>, Expect, &[&str])> = vec![
        (
            "2-of-3 with only one signature",
            vec![pol.clone(), s2.clone(), vec![], vec![]],
            Invalid("LOCK-3"),
            &["LOCK-3", "BLK-12"],
        ),
        (
            "2-of-3 with three signatures: exactly m must be given",
            vec![pol.clone(), s2.clone(), s3, s4.clone()],
            Invalid("LOCK-3"),
            &["LOCK-3"],
        ),
        (
            "a policy that does not hash to the program (1-of-3 of the same keys)",
            vec![one_of_three, s2.clone(), vec![], vec![]],
            Invalid("LOCK-3"),
            &["LOCK-3"],
        ),
        (
            "signatures in the wrong slots: each must verify under its own key",
            vec![pol.clone(), s4.clone(), vec![], s2.clone()],
            Invalid("SIG-2"),
            &["LOCK-3", "BLK-12"],
        ),
        (
            "a policy item cut by one byte",
            vec![
                pol[..pol.len() - 1].to_vec(),
                s2.clone(),
                vec![],
                s4.clone(),
            ],
            Invalid("LOCK-3"),
            &["LOCK-3"],
        ),
    ];
    for (comment, items, expect, covers) in ms_cases {
        let mut tx = ms_tx.clone();
        tx.inputs[0].witness = Witness(items);
        s.add(vec![tx], expect, covers, comment);
    }
    {
        let op = OutPoint::new(tx_c_id, 1);
        let out = TxOut {
            value: units(10_000),
            lock: bad_policy_lock,
        };
        let mut tx = spend(&[op], vec![key(1).out(10_000 - FEE)]);
        let spent = [out];
        let a = signature(&tx, 0, &key(2), &spent, s.genesis());
        let b = signature(&tx, 0, &key(3), &spent, s.genesis());
        tx.inputs[0].witness = Witness(vec![bad_policy, a, b]);
        s.add(
            vec![tx],
            Invalid("LOCK-3"),
            &["LOCK-3"],
            "an output committing to a policy with m = 3 > n = 2, spent with both signatures",
        );
    }
    // [LOCK-3]: no key twice in a policy. Each block funds an output committing to such a
    // policy and spends it with a signature of the repeated key in each of its slots; the block
    // is invalid, so the chain (and every later step) is unchanged.
    let dup_cases: [(&str, u8, &[u8], &[usize]); 2] = [
        (
            "a 2-of-2 policy listing key 2 twice (adjacent), signed by key 2 in both slots",
            2,
            &[2, 2],
            &[0, 1],
        ),
        (
            "a 2-of-3 policy of keys 2, 3, 2 (the same key not adjacent), signed by key 2 in slots 1 and 3",
            2,
            &[2, 3, 2],
            &[0, 2],
        ),
    ];
    for (comment, m, keys, signed) in dup_cases {
        let mut dup_policy = vec![m, u8::try_from(keys.len()).unwrap()];
        for &k in keys {
            dup_policy.extend_from_slice(key(k).pk.as_bytes());
        }
        let dup_out = TxOut {
            value: units(10_000),
            lock: OutputLock {
                version: 2,
                program: tagged_hash(Tag::P2pqms, &dup_policy).as_bytes().to_vec(),
            },
        };
        let fund_coin = s.coin(0);
        let fund = s.pay(
            std::slice::from_ref(&fund_coin),
            vec![
                dup_out.clone(),
                key(1).out(fund_coin.out.value.units() - 10_000 - FEE),
            ],
        );
        let mut tx = spend(
            &[OutPoint::new(fund.txid(), 0)],
            vec![key(1).out(10_000 - FEE)],
        );
        let spent = [dup_out];
        let mut items = vec![dup_policy];
        for (slot, &k) in keys.iter().enumerate() {
            items.push(if signed.contains(&slot) {
                signature(&tx, 0, &key(k), &spent, s.genesis())
            } else {
                vec![]
            });
        }
        tx.inputs[0].witness = Witness(items);
        s.add(
            vec![fund, tx],
            Invalid("LOCK-3"),
            &["LOCK-3", "BLK-12"],
            comment,
        );
    }
    let mut tx = ms_tx.clone();
    tx.inputs[0].witness = Witness(vec![pol, s2, vec![], s4]);
    s.add(
        vec![tx],
        Tip,
        &["LOCK-3", "BLK-12"],
        "valid: 2-of-3 signed by keys 2 and 4",
    );

    slh_dsa_vectors(&mut s);
    policy_tree_vectors(&mut s);

    // ---- [TX-6], [TX-7], coinbases -------------------------------------------------------------
    let b = with_coinbase(&s, |cb| cb.inputs[0].witness = Witness(vec![vec![7; 101]]));
    s.step(
        &b,
        NOW,
        Invalid("TX-6"),
        &["TX-6"],
        "a coinbase witness item of 101 bytes",
    );
    let b = with_coinbase(&s, |cb| cb.inputs[0].witness = Witness(vec![]));
    s.step(
        &b,
        NOW,
        Invalid("TX-6"),
        &["TX-6"],
        "a coinbase witness with no item",
    );
    let b = with_coinbase(&s, |cb| {
        cb.inputs[0].witness = Witness(vec![vec![1], vec![2]]);
    });
    s.step(
        &b,
        NOW,
        Invalid("TX-6"),
        &["TX-6"],
        "a coinbase witness of two items",
    );
    let b = with_coinbase(&s, |cb| cb.inputs[0].sequence = 0);
    s.step(
        &b,
        NOW,
        Invalid("TX-6"),
        &["TX-6"],
        "a coinbase with sequence 0",
    );
    let b = with_coinbase(&s, |cb| {
        cb.inputs[0].prevout = OutPoint::new(ltr_primitives::Txid::ZERO, 0);
    });
    s.step(
        &b,
        NOW,
        Invalid("BLK-2"),
        &["TX-6", "BLK-2"],
        "a first transaction spending txid 0, vout 0: not the null prevout, so not a coinbase",
    );
    {
        let c = s.coin(0);
        let tx = Transaction {
            version: 2,
            inputs: vec![
                TxIn {
                    prevout: c.op,
                    sequence: SEQUENCE_FINAL,
                    witness: Witness(vec![]),
                },
                TxIn {
                    prevout: OutPoint::NULL,
                    sequence: SEQUENCE_FINAL,
                    witness: Witness(vec![]),
                },
            ],
            outputs: vec![key(1).out(1)],
            lock_time: 0,
        };
        s.add(
            vec![tx],
            Invalid("TX-6"),
            &["TX-6"],
            "a non-coinbase transaction with a null prevout as its second input",
        );
    }
    let h = u64::from(s.next_height());
    let b = with_coinbase(&s, |cb| cb.lock_time = h + 1);
    s.step(
        &b,
        NOW,
        Invalid("TX-7"),
        &["TX-7"],
        "a coinbase lock_time of height + 1",
    );
    let b = with_coinbase(&s, |cb| cb.lock_time = h - 1);
    s.step(
        &b,
        NOW,
        Invalid("TX-7"),
        &["TX-7"],
        "a coinbase lock_time of height − 1",
    );
    let b = with_coinbase(&s, |cb| cb.inputs[0].witness = Witness(vec![vec![7; 100]]));
    s.step(
        &b,
        NOW,
        Tip,
        &["TX-6", "TX-7"],
        "valid: a coinbase witness item of 100 bytes",
    );
    let b = with_coinbase(&s, |cb| cb.inputs[0].witness = Witness(vec![vec![]]));
    s.step(
        &b,
        NOW,
        Tip,
        &["TX-6"],
        "valid: a coinbase witness of one empty item",
    );

    // ---- [POW-1]–[POW-3], [BLK-2]–[BLK-7] --------------------------------------------------------
    {
        let mut b = s.build(vec![], 0);
        let target = target_from_compact(b.header.bits).unwrap();
        b.header.nonce = 0;
        while hash_meets_target(&pow_hash(&b.header), target) {
            b.header.nonce += 1;
        }
        s.step(
            &b,
            NOW,
            Invalid("POW-3"),
            &["POW-3", "POW-4"],
            "the RandomX-LTR hash under the block's key is above its target",
        );
        let b = remine_header(s.build(vec![], 0), |b| b.header.bits = 0x2100_ffff);
        s.step(
            &b,
            NOW,
            Invalid("POW-1"),
            &["POW-1"],
            "bits 0x2100ffff: a valid compact target above the regtest pow_limit",
        );
        for (bits, why) in [(0x2080_0000u32, "negative"), (0x0000_0000, "zero")] {
            let mut b = s.build(vec![], 0);
            b.header.bits = bits;
            s.step(
                &b,
                NOW,
                Invalid("POW-1"),
                &["POW-1"],
                &format!("bits {bits:#010x}: a {why} compact target"),
            );
        }
        // [POW-2]: past height E + G = 72 the key is block 64's id, not genesis: a header that
        // meets its target under genesis's key and not under its own is invalid.
        assert!(
            s.next_height() > 72,
            "the scenario is past the first key change here"
        );
        let mut b = s.build(vec![], 0);
        let target = target_from_compact(b.header.bits).unwrap();
        let engine = ltr_consensus::pow::engine().unwrap();
        b.header.nonce = 0;
        loop {
            let under_genesis = engine
                .hash(&s.p.genesis_hash, &b.header.to_bytes())
                .unwrap();
            if hash_meets_target(&under_genesis, target)
                && !hash_meets_target(&pow_hash(&b.header), target)
            {
                break;
            }
            b.header.nonce += 1;
        }
        s.step(
            &b,
            NOW,
            Invalid("POW-3"),
            &["POW-2", "POW-3"],
            "valid under the previous epoch's key (genesis), not under its own (block 64)",
        );
        s.add(
            vec![],
            Tip,
            &["POW-1", "POW-2", "POW-3"],
            "valid: mined under its own key, block 64's id",
        );
    }
    {
        let mut b = s.build(vec![], 0);
        b.txs.clear();
        let b = remine_header(b, |_| {});
        s.step(
            &b,
            NOW,
            Invalid("BLK-2"),
            &["BLK-2"],
            "a block with no transactions",
        );
        let c = s.coin(0);
        let tx = s.simple(&c, 2);
        let b = remine(s.build(vec![tx], 0), |b| b.txs.swap(0, 1));
        s.step(
            &b,
            NOW,
            Invalid("BLK-2"),
            &["BLK-2"],
            "the coinbase is the second transaction",
        );
        let b = remine(s.build(vec![], 0), |b| {
            let mut second = b.txs[0].clone();
            second.inputs[0].witness = Witness(vec![b"another".to_vec()]);
            b.txs.push(second);
        });
        s.step(&b, NOW, Invalid("BLK-2"), &["BLK-2"], "two coinbases");
    }
    {
        let c = s.coin(0);
        let tx = s.simple(&c, 2);
        let base = s.build(vec![tx.clone()], 0);
        let b = remine_header(base.clone(), |b| b.header.merkle_root = Hash256::ZERO);
        s.step(&b, NOW, Invalid("BLK-3"), &["BLK-3"], "a wrong merkle root");
        let b = remine_header(base.clone(), |b| b.header.witness_root = Hash256::ZERO);
        s.step(
            &b,
            NOW,
            Invalid("BLK-3"),
            &["BLK-3"],
            "a wrong witness root",
        );
        let b = remine_header(base.clone(), |b| {
            b.header.merkle_root = b.compute_witness_root().unwrap();
        });
        s.step(
            &b,
            NOW,
            Invalid("BLK-3"),
            &["TX-1", "BLK-3"],
            "a merkle root over the wtxids: the merkle root commits to txids, which exclude witnesses",
        );
        let b = remine_header(base, |b| {
            b.header.witness_root = b.compute_merkle_root().unwrap();
        });
        s.step(
            &b,
            NOW,
            Invalid("BLK-3"),
            &["TX-1", "BLK-3"],
            "a witness root over the txids",
        );
        let b = s.build(vec![tx.clone(), tx], 0);
        s.step(
            &b,
            NOW,
            Invalid("BLK-5"),
            &["BLK-5"],
            "the same transaction twice in a block",
        );
        let b = remine_header(s.build(vec![], 0), |b| b.header.bits = 0x2000_ffff);
        s.step(
            &b,
            NOW,
            Invalid("BLK-6"),
            &["BLK-6", "DIFF-1"],
            "bits 0x2000ffff, below the pow_limit: regtest (no_retarget) requires pow_limit itself",
        );
    }

    // ---- [TX-8], [TX-9], [TX-10], [BLK-9] ----------------------------------------------------------
    {
        let c = s.coin(0);
        let nonfinal = |s: &Scenario, lock_time: u64| {
            s.pay_with(
                &[c.clone()],
                vec![key(2).out(c.out.value.units() - FEE)],
                |tx| {
                    tx.inputs[0].sequence = 0xFFFF_FFFE;
                    tx.lock_time = lock_time;
                },
            )
        };
        let h = u64::from(s.next_height());
        let tx = nonfinal(&s, h);
        s.add(
            vec![tx],
            Invalid("TX-8"),
            &["TX-8", "BLK-9"],
            "lock_time equal to the block's height: not yet final",
        );
        let mtp = s.tip_mtp();
        let tx = nonfinal(&s, mtp);
        s.add(
            vec![tx],
            Invalid("TX-8"),
            &["TX-8", "BLK-9"],
            "lock_time (a time) equal to the parent's MTP: not yet final",
        );
        let tx = nonfinal(&s, h - 1);
        s.add(
            vec![tx],
            Tip,
            &["TX-8", "BLK-9"],
            "valid: lock_time one below the block's height",
        );
        let c = s.coin(0);
        let mtp = s.tip_mtp();
        let tx = s.pay_with(
            &[c.clone()],
            vec![key(2).out(c.out.value.units() - FEE)],
            |tx| {
                tx.inputs[0].sequence = 0xFFFF_FFFE;
                tx.lock_time = mtp - 1;
            },
        );
        s.add(
            vec![tx],
            Tip,
            &["TX-8", "BLK-9"],
            "valid: lock_time one second before the parent's MTP",
        );
        let c = s.coin(0);
        let tx = s.pay_with(
            &[c.clone()],
            vec![key(2).out(c.out.value.units() - FEE)],
            |tx| {
                tx.lock_time = u64::MAX;
            },
        );
        s.add(
            vec![tx],
            Tip,
            &["TX-8"],
            "valid: the largest lock_time, with every sequence final",
        );
    }
    {
        // Four outputs of one transaction, spent later under relative locks.
        let c = s.coin(0);
        let v = 1_000_000;
        let fund = s.pay(
            &[c.clone()],
            vec![
                key(1).out(v),
                key(1).out(v),
                key(1).out(v),
                key(1).out(v),
                key(1).out(c.out.value.units() - 4 * v - FEE),
            ],
        );
        let fid = fund.txid();
        s.add(
            vec![fund],
            Tip,
            &[],
            "funds the relative-lock vectors below (block c)",
        );
        let o = |n: u32| Coin {
            op: OutPoint::new(fid, n),
            out: key(1).out(v),
            key: 1,
            height: 0,
            coinbase: false,
        };
        let rel = |s: &Scenario, coin: Coin, version: u32, sequence: u32| {
            s.pay_with(&[coin], vec![key(2).out(v - FEE)], |tx| {
                tx.version = version;
                tx.inputs[0].sequence = sequence;
            })
        };
        let time3 = (1 << 22) | 3;
        let tx = rel(&s, o(0), 2, 2);
        s.add(
            vec![tx],
            Invalid("TX-9"),
            &["TX-9", "BLK-9"],
            "version 2, relative lock of 2 blocks, at height c + 1",
        );
        let tx = rel(&s, o(2), 3, 2);
        s.add(
            vec![tx],
            Invalid("TX-9"),
            &["TX-10", "TX-9"],
            "version 3 (valid by consensus) also enforces relative locks: 2 blocks, at height c + 1",
        );
        let tx = rel(&s, o(3), 2, time3);
        s.add(
            vec![tx],
            Invalid("TX-9"),
            &["TX-9", "BLK-9"],
            "relative time lock of 3 × 512 s, at height c + 1",
        );
        let tx1 = rel(&s, o(1), 1, 2);
        let c = s.coin(0);
        let tx0 = s.pay_with(
            &[c.clone()],
            vec![key(2).out(c.out.value.units() - FEE)],
            |tx| {
                tx.version = 0;
            },
        );
        let c = s.coin(1);
        let txmax = s.pay_with(
            &[c.clone()],
            vec![key(2).out(c.out.value.units() - FEE)],
            |tx| {
                tx.version = u32::MAX;
            },
        );
        s.add(
            vec![tx1, tx0, txmax],
            Tip,
            &["TX-9", "TX-10"],
            "valid: a version 1 transaction is not relatively locked (sequence 2 at height c + 1); versions 0 and 0xFFFFFFFF are valid by consensus",
        );
        let tx = rel(&s, o(3), 2, time3);
        s.add(
            vec![tx],
            Invalid("TX-9"),
            &["TX-9"],
            "the 3 × 512 s lock at height c + 2: the parent's MTP (block c + 1) is only 1,200 s past MTP(c − 1)",
        );
        let tx = rel(&s, o(0), 2, 2);
        s.add(
            vec![tx],
            Tip,
            &["TX-9", "BLK-9"],
            "valid: the 2-block relative lock at height c + 2",
        );
        let a = rel(&s, o(3), 2, time3);
        let b = rel(&s, o(2), 3, 2);
        s.add(
            vec![a, b],
            Tip,
            &["TX-9", "TX-10", "BLK-9"],
            "valid at height c + 3: the time lock (1,800 s ≥ 1,536 s) and the version 3 height lock",
        );
    }

    // ---- [BLK-7] ---------------------------------------------------------------------------------
    {
        let mtp = s.tip_mtp();
        let b = remine_header(s.build(vec![], 0), |b| b.header.time = mtp);
        s.step(
            &b,
            NOW,
            Invalid("BLK-7"),
            &["BLK-7"],
            "time equal to the parent's MTP",
        );
        let b = remine_header(s.build(vec![], 0), |b| b.header.time = mtp + 1);
        s.step(
            &b,
            NOW,
            Tip,
            &["BLK-7"],
            "valid: time one second after the parent's MTP, though earlier than the parent's own time",
        );
    }

    // ---- [BLK-10], [BLK-11] ----------------------------------------------------------------------
    {
        let c = s.coin(0);
        let a = s.simple(&c, 1);
        let a_coin = Coin {
            op: OutPoint::new(a.txid(), 0),
            out: a.outputs[0].clone(),
            key: 1,
            height: 0,
            coinbase: false,
        };
        let b = s.simple(&a_coin, 2);
        s.add(
            vec![b.clone(), a.clone()],
            Invalid("BLK-10"),
            &["BLK-10"],
            "a transaction spending an output of a later transaction in the same block",
        );
        let missing = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(ltr_primitives::Txid(Hash256::from_bytes([0x77; 32])), 0),
                sequence: SEQUENCE_FINAL,
                witness: Witness(vec![]),
            }],
            outputs: vec![key(1).out(1)],
            lock_time: 0,
        };
        s.add(
            vec![missing],
            Invalid("BLK-10"),
            &["BLK-10"],
            "an input spending an output that never existed",
        );
        let other = s.pay(&[c.clone()], vec![key(3).out(c.out.value.units() - FEE)]);
        s.add(
            vec![a.clone(), other],
            Invalid("BLK-10"),
            &["BLK-10"],
            "two transactions of one block spending the same output",
        );
        let h = s.next_height();
        let young = s
            .coins
            .iter()
            .find(|c| c.coinbase && c.height + 99 == h)
            .cloned()
            .unwrap();
        let tx = s.simple(&young, 2);
        s.add(
            vec![tx],
            Invalid("BLK-10"),
            &["BLK-10"],
            "spending a coinbase output 99 blocks after it was created",
        );
        s.add(
            vec![a, b],
            Tip,
            &["BLK-10"],
            "valid: a transaction spending an output of an earlier transaction in the same block",
        );
        let tx = s.simple(&young, 2);
        s.add(
            vec![tx],
            Tip,
            &["BLK-10"],
            "valid: spending a coinbase output exactly 100 blocks later",
        );
    }
    {
        let c = s.coin(0);
        let tx = s.pay(&[c.clone()], vec![key(2).out(c.out.value.units() + 1)]);
        s.add(
            vec![tx],
            Invalid("BLK-11"),
            &["BLK-11"],
            "outputs worth one unit more than the input",
        );
        let tx = s.simple(&c, 2);
        let b = s.build(vec![tx.clone()], FEE + 1);
        s.step(
            &b,
            NOW,
            Invalid("BLK-11"),
            &["BLK-11", "SUBSIDY-1"],
            "a coinbase claiming the subsidy plus the fees plus one unit",
        );
        let b = s.build(vec![tx], FEE);
        s.step(
            &b,
            NOW,
            Tip,
            &["BLK-11", "SUBSIDY-1"],
            "valid: a coinbase claiming exactly the subsidy plus the fees",
        );
    }

    // ---- [TX-2], [BLK-4]: the weight limit, with witness bytes discounted ----------------------
    {
        let ops: Vec<OutPoint> = (0..20).map(|i| OutPoint::new(tx_b_id, i)).collect();
        let heavy = |lens: &[Vec<usize>]| {
            let mut tx = spend(&ops, vec![key(1).out(20_000 - FEE)]);
            for (input, l) in tx.inputs.iter_mut().zip(lens) {
                input.witness = Witness(l.iter().map(|&n| vec![0u8; n]).collect());
            }
            tx
        };
        let limit = s.p.max_block_weight;
        let mut lens: Vec<Vec<usize>> = vec![vec![40_000; 20]; 20];
        let block_at = |lens: &[Vec<usize>], s: &Scenario| s.build(vec![heavy(lens)], 0);
        // Shrink the last witness items until the block weighs exactly the limit.
        loop {
            let w = block_at(&lens, &s).weight();
            if w == limit {
                break;
            }
            let over = usize::try_from(w - limit).unwrap();
            let last = lens.iter_mut().rev().find(|l| !l.is_empty()).unwrap();
            let item = last.last_mut().unwrap();
            if *item >= over + 253 {
                *item -= over;
            } else {
                last.pop();
            }
        }
        let at = block_at(&lens, &s);
        let mut over = lens.clone();
        *over.last_mut().unwrap().last_mut().unwrap() += 1;
        let heavier = block_at(&over, &s);
        assert_eq!(heavier.weight(), limit + 1);
        s.step(
            &heavier,
            NOW,
            Invalid("BLK-4"),
            &["TX-2", "BLK-4"],
            "a block of weight 16,000,001: about 16 MB of witness data, each witness byte weighing 1",
        );
        s.step(
            &at,
            NOW,
            Tip,
            &["TX-2", "BLK-4"],
            "valid: the same block one witness byte lighter, at exactly 16,000,000",
        );
    }

    // ---- [CHAIN-1]: fork choice -------------------------------------------------------------------
    {
        let parent = s.tip();
        let height = s.next_height();
        let c = s.coin(0);
        let t = s.simple(&c, 1);
        let t_out = Coin {
            op: OutPoint::new(t.txid(), 0),
            out: t.outputs[0].clone(),
            key: 1,
            height,
            coinbase: false,
        };
        s.add(
            vec![t.clone()],
            Tip,
            &["CHAIN-1"],
            "valid: block T, the first seen at its height",
        );
        let mut x1 = build_block(
            s.p,
            &parent.header,
            height,
            parent.header.time + SPACING + 1,
            &key(2).lock(),
            units(0),
            vec![],
        );
        mine(&mut x1);
        s.step(
            &x1,
            NOW,
            Stored,
            &["CHAIN-1"],
            "valid: a competing block at T's height: equal work, so the block seen first stays the tip",
        );
        let mut x2 = build_block(
            s.p,
            &x1.header,
            height + 1,
            x1.header.time + SPACING,
            &key(2).lock(),
            units(0),
            vec![],
        );
        mine(&mut x2);
        s.step(
            &x2,
            NOW,
            Tip,
            &["CHAIN-1"],
            "valid: a block on the competitor: more work, so the chain reorganises to it",
        );
        let gone = s.simple(&t_out, 2);
        s.add(
            vec![gone],
            Invalid("BLK-10"),
            &["CHAIN-1", "BLK-10"],
            "spending an output of T, which is no longer on the active chain",
        );
        s.add(
            vec![t],
            Tip,
            &["CHAIN-1", "BLK-10"],
            "valid: T's transaction again on the new branch, where its input is unspent",
        );
    }
    s.json()
}

/// [BLK-8]: the 2-hour limit is measured against the node's clock and is temporary.
fn future_time_scenario() -> Value {
    use Expect::{Invalid, Tip};
    let mut s = Scenario::new("future-time");
    let g = s.p.genesis.header;
    let now = g.time + 1_000_000;
    let at = |time: u64, parent: &ltr_primitives::BlockHeader, height: u32| {
        let mut b = build_block(s.p, parent, height, time, &key(1).lock(), units(0), vec![]);
        mine(&mut b);
        b
    };
    let b1 = at(now + 7_201, &g, 1);
    let b2 = at(now + 7_202, &b1.header, 2);
    s.step(
        &b1,
        now,
        Invalid("BLK-8"),
        &["BLK-8"],
        "time 7,201 s after the node's clock",
    );
    s.step(
        &b1,
        now + 1,
        Tip,
        &["BLK-8"],
        "valid: the same block one second later: a BLK-8 failure is not permanent",
    );
    s.step(
        &b2,
        now + 2,
        Tip,
        &["BLK-8"],
        "valid: time exactly 7,200 s after the node's clock",
    );
    s.json()
}

// ---- [ADDR-1] --------------------------------------------------------------------------------------

const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32: u32 = 1;
const BECH32M: u32 = 0x2bc8_30a3;

fn polymod(values: &[u8]) -> u32 {
    const GEN: [u32; 5] = [
        0x3b6a_57b2,
        0x2650_8e6d,
        0x1ea1_19fa,
        0x3d42_33dd,
        0x2a14_62b3,
    ];
    let mut chk = 1u32;
    for v in values {
        let top = chk >> 25;
        chk = ((chk & 0x1ff_ffff) << 5) ^ u32::from(*v);
        for (i, g) in GEN.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= g;
            }
        }
    }
    chk
}

fn to_5bit(bytes: &[u8]) -> Vec<u8> {
    let (mut acc, mut bits, mut out) = (0u32, 0u32, Vec::new());
    for b in bytes {
        acc = (acc << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(u8::try_from((acc >> bits) & 31).unwrap());
        }
    }
    if bits > 0 {
        out.push(u8::try_from((acc << (5 - bits)) & 31).unwrap());
    }
    out
}

/// A Bech32 (`constant = BECH32`) or Bech32m string of `data` (5-bit values).
fn bech32(hrp: &str, data: &[u8], constant: u32) -> String {
    let mut v: Vec<u8> = hrp.bytes().map(|c| c >> 5).collect();
    v.push(0);
    v.extend(hrp.bytes().map(|c| c & 31));
    v.extend_from_slice(data);
    v.extend_from_slice(&[0; 6]);
    let pm = polymod(&v) ^ constant;
    let mut s = format!("{hrp}1");
    for d in data {
        s.push(char::from(CHARSET[usize::from(*d)]));
    }
    for i in 0..6 {
        s.push(char::from(
            CHARSET[usize::try_from((pm >> (5 * (5 - i))) & 31).unwrap()],
        ));
    }
    s
}

fn address_vectors() -> Value {
    let mut out = Vec::new();
    let mut add = |address: String, network: Network, comment: &str| {
        let v = match Address::parse_for(&address, network) {
            Ok(a) => json!({
                "address": address, "network": network.name(), "valid": true,
                "version": a.lock().version, "program": hex::encode(a.program()),
                "comment": comment, "covers": ["ADDR-1"],
            }),
            Err(e) => json!({
                "address": address, "network": network.name(), "valid": false,
                "comment": format!("{comment} ({e})"), "covers": ["ADDR-1"],
            }),
        };
        out.push(v);
    };
    let pk_lock = key(1).lock();
    let policy = MultisigPolicy::new(1, vec![key(2).pk, key(3).pk]).unwrap();
    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        let a = Address::from_lock(&pk_lock, net).unwrap().to_string();
        add(a.clone(), net, "valid: P2PQH");
        add(a.to_uppercase(), net, "valid: P2PQH in upper case");
        let m = Address::from_lock(&OutputLock::p2pqms(&policy), net).unwrap();
        add(m.to_string(), net, "valid: P2PQMS");
    }
    let program = pk_lock.program.clone();
    let mut data = vec![1u8];
    data.extend(to_5bit(&program));
    let good = bech32("rlt", &data, BECH32M);
    add(
        good.clone(),
        Network::Main,
        "a regtest address given to main",
    );
    add(
        bech32("rlt", &data, BECH32),
        Network::Regtest,
        "a plain Bech32 checksum instead of Bech32m",
    );
    let mixed: String = good
        .chars()
        .enumerate()
        .map(|(i, c)| if i == 5 { c.to_ascii_uppercase() } else { c })
        .collect();
    add(mixed, Network::Regtest, "mixed case");
    let mut short = vec![1u8];
    short.extend(to_5bit(&program[..31]));
    add(
        bech32("rlt", &short, BECH32M),
        Network::Regtest,
        "a 31-byte program",
    );
    let mut long = vec![1u8];
    long.extend(to_5bit(&[program.as_slice(), &[0]].concat()));
    add(
        bech32("rlt", &long, BECH32M),
        Network::Regtest,
        "a 33-byte program",
    );
    let mut padded = data.clone();
    *padded.last_mut().unwrap() |= 1;
    add(
        bech32("rlt", &padded, BECH32M),
        Network::Regtest,
        "non-zero padding bits",
    );
    for version in [0u8, 3] {
        let mut d = vec![version];
        d.extend(to_5bit(&program));
        add(
            bech32("rlt", &d, BECH32M),
            Network::Regtest,
            &format!("version {version}: only versions 1 and 2 have addresses"),
        );
    }
    let mut typo = good.into_bytes();
    let i = typo.len() - 1;
    typo[i] = if typo[i] == b'q' { b'p' } else { b'q' };
    add(
        String::from_utf8(typo).unwrap(),
        Network::Regtest,
        "one character changed: bad checksum",
    );
    json!(out)
}

fn main() {
    ltr_randomx::RandomxEngine::install(2).expect("the RandomX engine");
    let p = params(Network::Regtest);
    let doc = json!({
        "_comment": [
            "Valid and invalid vectors for every rule of SPEC §3–§6 (ticket T-2).",
            "Generated by crates/ltr-chain/examples/rule_vectors.rs (deterministic); replayed by",
            "crates/ltr-chain/tests/rule_vectors.rs; checked independently by scripts/vectors/rules_check.py.",
            "Each scenario starts from the regtest genesis with an empty chainstate. Each step gives a block",
            "(hex in `block`, or `block_rle`: hex strings and counts of zero bytes, concatenated), the node's",
            "clock `now`, and the result: `tip` (accepted, now the tip), `stored` (accepted on a side branch),",
            "`invalid` (rejected for rule `error`; the tip does not change) or `decode` (not a canonical",
            "encoding). `tip` is the active tip after the step. `covers` lists the rules the step exercises;",
            "a step counts as a valid vector for them if the block is accepted, invalid otherwise.",
            "`tree_spends`: policy-tree spends on every network ([PT-TREE], SPEC §6.1), no block involved:",
            "`tx` spends `spent` (TxOut encodings, one per input) and is checked with the witness rules of",
            "`network` at `height` and its genesis hash; `expect` is `valid`, or `invalid` for rule `error`."
        ],
        "network": "regtest",
        "genesis": p.genesis_hash.to_string(),
        "scenarios": [main_scenario(), future_time_scenario()],
        "addresses": address_vectors(),
        "tree_spends": network_tree_spends(),
    });
    println!("{}", serde_json::to_string_pretty(&doc).unwrap());
    // The oracle's requests: every block's key and header; go-randomx fills in the hashes.
    let entries: Vec<Value> = ORACLE
        .lock()
        .unwrap()
        .iter()
        .map(|(seed, header)| json!({"seed": seed, "header": header, "hash": ""}))
        .collect();
    let oracle = json!({
        "_comment": [
            "RandomX-LTR outputs ([POW-4]) for every block of rules.json: `seed` is the block's key ([POW-2]),",
            "`header` its 120 bytes, `hash` the output. The keys and headers come from",
            "crates/ltr-chain/examples/rule_vectors.rs; the hashes only from go-randomx",
            "(scripts/randomx_cross.sh --write-oracle). scripts/vectors/rules_check.py reads them from here."
        ],
        "entries": entries,
    });
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/consensus/pow_oracle.json"
    );
    std::fs::write(path, serde_json::to_string_pretty(&oracle).unwrap() + "\n").unwrap();
}
