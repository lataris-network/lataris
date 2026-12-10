//! Generates `testdata/consensus/rules.json`: valid and invalid vectors for every rule of SPEC
//! §3–§6 (ticket T-2).
//!
//! ```text
//! cargo run -p ltr-chain --example rule_vectors > testdata/consensus/rules.json
//! ```
//!
//! The output is deterministic: regtest blocks are mined from nonce 0 and every signature is
//! deterministic ML-DSA (`rnd = 0`) or deterministic SLH-DSA (`opt_rand = PK.seed`). Each step
//! is run through a real chainstate as it is generated, and generation stops if a block does not
//! give the result its label says. Then
//! `crates/ltr-chain/tests/rule_vectors.rs` replays the file, and `scripts/vectors/rules_check.py`
//! (written from SPEC alone) checks every step a second time.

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

use ltr_chain::{BlockOutcome, ChainConfig, Chainstate};
use ltr_consensus::pow::{hash_meets_target, target_from_compact};
use ltr_consensus::testkit::{
    TestKey, TestSlhKey, build_block, finalize, mine, sign_p2hyb, sign_p2slh, spend,
};
use ltr_consensus::{ConsensusError, Params, params};
use ltr_crypto::hash::{Tag, tagged_hash};
use ltr_crypto::{Hash256, TX_SIGNING_CONTEXT};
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

    /// A block on the tip paying key 1, with `txs`; the coinbase claims the subsidy plus `fees`.
    fn build(&self, txs: Vec<Transaction>, fees: u64) -> Block {
        let tip = self.tip();
        build_block(
            self.p,
            &tip.header,
            self.next_height(),
            tip.header.time + SPACING,
            &key(1).lock(),
            units(fees),
            txs,
        )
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

/// A coinbase variant: the block on the tip with its coinbase edited.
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
            "BLK-1",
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
            "signed for main-sim: the sighash commits to the genesis hash",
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

    // ---- [BLK-1]–[BLK-7] -----------------------------------------------------------------------
    {
        let mut b = s.build(vec![], 0);
        let target = target_from_compact(b.header.bits).unwrap();
        b.header.nonce = 0;
        while hash_meets_target(b.header.hash().as_hash(), target) {
            b.header.nonce += 1;
        }
        s.step(
            &b,
            NOW,
            Invalid("BLK-1"),
            &["BLK-1"],
            "the header hash is above its target",
        );
        let b = remine_header(s.build(vec![], 0), |b| b.header.bits = 0x2100_ffff);
        s.step(
            &b,
            NOW,
            Invalid("BLK-1"),
            &["BLK-1"],
            "bits 0x2100ffff: a valid compact target above the regtest pow_limit",
        );
        for (bits, why) in [(0x2080_0000u32, "negative"), (0x0000_0000, "zero")] {
            let mut b = s.build(vec![], 0);
            b.header.bits = bits;
            s.step(
                &b,
                NOW,
                Invalid("BLK-1"),
                &["BLK-1"],
                &format!("bits {bits:#010x}: a {why} compact target"),
            );
        }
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
        let x1 = build_block(
            s.p,
            &parent.header,
            height,
            parent.header.time + SPACING + 1,
            &key(2).lock(),
            units(0),
            vec![],
        );
        s.step(
            &x1,
            NOW,
            Stored,
            &["CHAIN-1"],
            "valid: a competing block at T's height: equal work, so the block seen first stays the tip",
        );
        let x2 = build_block(
            s.p,
            &x1.header,
            height + 1,
            x1.header.time + SPACING,
            &key(2).lock(),
            units(0),
            vec![],
        );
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
        build_block(s.p, parent, height, time, &key(1).lock(), units(0), vec![])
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
        "a regtest address given to main-sim",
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
            "a step counts as a valid vector for them if the block is accepted, invalid otherwise."
        ],
        "network": "regtest",
        "genesis": p.genesis_hash.to_string(),
        "scenarios": [main_scenario(), future_time_scenario()],
        "addresses": address_vectors(),
    });
    println!("{}", serde_json::to_string_pretty(&doc).unwrap());
}
