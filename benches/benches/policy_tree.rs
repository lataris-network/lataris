//! Worst-case policy-tree spends ([PT-TREE]–[PT-SIG], ADR 0019), against ordinary ML-DSA spends:
//! the ADR 0016-style verification benchmark `docs/KNOWN_ISSUES.md` asked for.
//!
//! Each block is filled to main's 800,000 WU on a regtest chain (policy trees follow the same rules
//! on every network, active from genesis) and timed through the real validation path, as
//! `worst_case` does: `Chainstate::process_block` cold (empty signature cache) and warm, the
//! consensus check `verify_tx_witnesses` over every transaction, and `check_block`. The blocks:
//!
//! - (a), (a2) P2PQH, the ordinary payment, 1-in-2-out and 4-in-1-out (the densest);
//! - (t1) the deepest tree: a version 1 leaf (hash lock, so a preimage too) with one key, eight
//!   path hashes (the most [PT-TREE] allows), 1-in-2-out;
//! - (t1x4) the same leaf, 4-in-1-out;
//! - (t16) the largest witness and the most signature checks one input can demand: a version 1
//!   leaf with 16 keys, all 16 signing, eight path hashes (84,527 witness bytes per input).
//!
//! ```text
//! RAYON_NUM_THREADS=1 scripts/heavy.sh cargo bench -p ltr-benches --bench policy_tree
//! ```
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::float_arithmetic,
    clippy::too_many_lines,
    missing_docs
)]

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use ltr_chain::{BlockOutcome, ChainConfig, Chainstate};
use ltr_consensus::sigcache::SigCache;
use ltr_consensus::testkit::{
    TestKey, build_block, coinbase, finalize, mine, sign_p2pqh, spend, tree_signature, tree_witness,
};
use ltr_consensus::validation::{check_block, verify_tx_witnesses};
use ltr_crypto::TREE_SIGNING_CONTEXT;
use ltr_crypto::hash::{Hash256, sha256};
use ltr_primitives::ptree::{PolicyLeaf, branch_hash};
use ltr_primitives::{Amount, Block, COIN, Network, OutPoint, OutputLock, Transaction, TxOut};

const NOW: u64 = 4_000_000_000;
/// Main's block weight limit (ADR 0011 amendment 1) and one-minute interval.
const MAIN_MAX_WEIGHT: u64 = 800_000;
const BLOCK_INTERVAL_S: f64 = 60.0;
/// Repetitions of each whole-block measurement, as `worst_case`.
const REPS: usize = 21;
/// [PT-TREE]: at most 8 path hashes.
const DEPTH: usize = 8;
const PREIMAGE: [u8; 32] = [0x42; 32];

/// What the spent outputs are and how an input is signed.
enum Kind {
    P2pqh,
    /// A version 1 leaf of `n` keys, all signing, at depth [`DEPTH`].
    Tree {
        n: usize,
    },
}

struct Tree {
    keys: Vec<TestKey>,
    leaf: PolicyLeaf,
    path: Vec<Hash256>,
    root: Hash256,
}

impl Tree {
    fn new(n: usize) -> Self {
        let keys: Vec<TestKey> = (1..=n as u8).map(TestKey::new).collect();
        let leaf = PolicyLeaf::new(
            n as u8,
            keys.iter().map(|k| k.pk.clone()).collect(),
            0,
            0,
            Some(sha256(&PREIMAGE)),
        )
        .expect("leaf");
        let path: Vec<Hash256> = (0..DEPTH as u8).map(|i| sha256(&[0xA0, i])).collect();
        let mut root = leaf.hash();
        for s in &path {
            root = branch_hash(&root, s);
        }
        Self {
            keys,
            leaf,
            path,
            root,
        }
    }
}

struct Scenario {
    label: &'static str,
    kind: Kind,
    ins: usize,
    outs: usize,
}

impl Scenario {
    fn sigs_per_input(&self) -> usize {
        match self.kind {
            Kind::P2pqh => 1,
            Kind::Tree { n } => n,
        }
    }
}

struct Prepared {
    dir: tempfile::TempDir,
    block: Block,
    spent: Vec<Vec<TxOut>>,
    txs: usize,
    inputs: usize,
    witness_bytes: usize,
}

fn lock_of(kind: &Kind, owner: &TestKey, tree: Option<&Tree>) -> OutputLock {
    match (kind, tree) {
        (Kind::Tree { .. }, Some(t)) => OutputLock::policy_tree(&t.root),
        _ => owner.lock(),
    }
}

fn sign(
    kind: &Kind,
    tree: Option<&Tree>,
    owner: &TestKey,
    tx: &mut Transaction,
    i: usize,
    spent: &[TxOut],
    genesis: ltr_primitives::BlockHash,
) {
    match (kind, tree) {
        (Kind::Tree { .. }, Some(t)) => {
            let lh = t.leaf.hash();
            let slots = t
                .keys
                .iter()
                .map(|k| tree_signature(tx, i, k, &lh, spent, genesis, TREE_SIGNING_CONTEXT))
                .collect();
            tx.inputs[i].witness = tree_witness(&t.leaf, &t.path, Some(&PREIMAGE), slots);
        }
        _ => sign_p2pqh(tx, i, owner, spent, genesis),
    }
}

/// A regtest chain at height 101 whose block-1 coinbase pays mature outputs of the scenario's
/// lock, and block 102 spending them, filled to [`MAIN_MAX_WEIGHT`].
fn prepare(sc: &Scenario, owner: &TestKey, bob: &TestKey) -> Prepared {
    let p = ltr_consensus::params(Network::Regtest);
    let genesis = p.genesis.hash();
    let tree = match sc.kind {
        Kind::Tree { n } => Some(Tree::new(n)),
        Kind::P2pqh => None,
    };
    let lock = lock_of(&sc.kind, owner, tree.as_ref());
    let mk_tx = |prevouts: &[OutPoint], each: u64| {
        let spent = vec![
            TxOut {
                value: Amount::from_units(each),
                lock: lock.clone(),
            };
            sc.ins
        ];
        let total = each * sc.ins as u64;
        let mut tx = spend(
            prevouts,
            (0..sc.outs)
                .map(|_| bob.out(total / sc.outs as u64 - 1))
                .collect(),
        );
        for i in 0..sc.ins {
            sign(&sc.kind, tree.as_ref(), owner, &mut tx, i, &spent, genesis);
        }
        (tx, spent)
    };
    let dummy: Vec<OutPoint> = (0..sc.ins)
        .map(|i| OutPoint {
            txid: ltr_primitives::Txid::default(),
            vout: i as u32,
        })
        .collect();
    let tx_weight = mk_tx(&dummy, 1_000_000).0.weight();
    let empty = build_block(
        p,
        &p.genesis.header,
        102,
        p.genesis.header.time + 1,
        &bob.lock(),
        Amount::ZERO,
        vec![],
    );
    let txs = ((MAIN_MAX_WEIGHT - empty.weight()) / tx_weight) as usize;
    let outputs = txs * sc.ins;
    let each = 50 * COIN / outputs as u64;
    let mut b1 = build_block(
        p,
        &p.genesis.header,
        1,
        p.genesis.header.time + 1,
        &bob.lock(),
        Amount::ZERO,
        vec![],
    );
    b1.txs[0] = coinbase(
        1,
        (0..outputs)
            .map(|_| TxOut {
                value: Amount::from_units(each),
                lock: lock.clone(),
            })
            .collect(),
        b"bench",
    );
    finalize(&mut b1);
    mine(&mut b1);
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = Chainstate::open(dir.path(), p, ChainConfig::default()).expect("open");
    cs.process_block(&b1, NOW).expect("block 1");
    let mut tip = b1.clone();
    for h in 2..=101 {
        let b = build_block(
            p,
            &tip.header,
            h,
            tip.header.time + 1,
            &bob.lock(),
            Amount::ZERO,
            vec![],
        );
        cs.process_block(&b, NOW).expect("filler");
        tip = b;
    }
    let cb = b1.txs[0].txid();
    let mut all = Vec::with_capacity(txs);
    let mut spent = Vec::with_capacity(txs);
    for t in 0..txs {
        let prevouts: Vec<OutPoint> = (0..sc.ins)
            .map(|i| OutPoint {
                txid: cb,
                vout: (t * sc.ins + i) as u32,
            })
            .collect();
        let (tx, s) = mk_tx(&prevouts, each);
        all.push(tx);
        spent.push(s);
    }
    let witness_bytes = all[0].inputs[0].witness.0.iter().map(Vec::len).sum();
    let block = build_block(
        p,
        &tip.header,
        102,
        tip.header.time + 1,
        &bob.lock(),
        Amount::ZERO,
        all,
    );
    assert!(block.weight() <= MAIN_MAX_WEIGHT, "over main's limit");
    assert!(
        block.weight() + tx_weight > MAIN_MAX_WEIGHT,
        "another transaction would still fit"
    );
    cs.flush().expect("flush");
    drop(cs);
    Prepared {
        dir,
        block,
        spent,
        txs,
        inputs: txs * sc.ins,
        witness_bytes,
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for e in std::fs::read_dir(from).expect("read dir") {
        let e = e.expect("entry");
        let dest = to.join(e.file_name());
        if e.file_type().expect("type").is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).expect("copy");
        }
    }
}

struct Stats {
    median: Duration,
    min: Duration,
    max: Duration,
    p25: Duration,
    p75: Duration,
}

fn stats(mut v: Vec<Duration>) -> Stats {
    v.sort();
    let at = |q: f64| v[(((v.len() - 1) as f64) * q).round() as usize];
    Stats {
        median: at(0.5),
        min: v[0],
        max: v[v.len() - 1],
        p25: at(0.25),
        p75: at(0.75),
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn spread_ms(s: &Stats) -> String {
    format!(
        "{:.1}, {:.1} - {:.1}, {:.1} - {:.1}",
        ms(s.median),
        ms(s.p25),
        ms(s.p75),
        ms(s.min),
        ms(s.max)
    )
}

fn time_connect(pre: &Prepared, warm: bool) -> Vec<Duration> {
    let p = ltr_consensus::params(Network::Regtest);
    (0..REPS)
        .map(|_| {
            let copy = tempfile::tempdir().expect("tmp");
            copy_dir(pre.dir.path(), copy.path());
            let mut cs = Chainstate::open(copy.path(), p, ChainConfig::default()).expect("open");
            if warm {
                for (tx, spent) in pre.block.txs[1..].iter().zip(&pre.spent) {
                    cs.sig_cache()
                        .verify_and_store(tx, spent, p.genesis_hash, p.witness_rules(1))
                        .expect("valid");
                }
            }
            let t = Instant::now();
            let out = cs.process_block(&pre.block, NOW).expect("connect");
            let d = t.elapsed();
            assert_eq!(out, BlockOutcome::NewTip);
            assert_eq!(cs.sig_cache().hits(), if warm { pre.txs as u64 } else { 0 });
            d
        })
        .collect()
}

fn time_verify_all(pre: &Prepared) -> Vec<Duration> {
    let p = ltr_consensus::params(Network::Regtest);
    (0..REPS)
        .map(|_| {
            let t = Instant::now();
            for (tx, spent) in pre.block.txs[1..].iter().zip(&pre.spent) {
                verify_tx_witnesses(black_box(tx), spent, p.genesis_hash).expect("valid");
            }
            t.elapsed()
        })
        .collect()
}

fn time_check_block(pre: &Prepared) -> Vec<Duration> {
    let p = ltr_consensus::params(Network::Regtest);
    (0..REPS)
        .map(|_| {
            let t = Instant::now();
            check_block(black_box(&pre.block), p).expect("valid");
            t.elapsed()
        })
        .collect()
}

fn per_op(samples: usize, mut f: impl FnMut()) -> Stats {
    for _ in 0..3 {
        f();
    }
    stats(
        (0..samples)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed()
            })
            .collect(),
    )
}

fn main() {
    let p = ltr_consensus::params(Network::Regtest);
    let threads = std::env::var("RAYON_NUM_THREADS").unwrap_or_else(|_| "unset (all cores)".into());
    println!(
        "policy_tree: RAYON_NUM_THREADS={threads}, available parallelism {}, {REPS} repetitions per block measurement",
        std::thread::available_parallelism().map_or(0, std::num::NonZero::get)
    );
    let owner = TestKey::new(100);
    let bob = TestKey::new(101);
    let scenarios = [
        Scenario {
            label: "(a) P2PQH, 1-in-2-out",
            kind: Kind::P2pqh,
            ins: 1,
            outs: 2,
        },
        Scenario {
            label: "(a2) P2PQH, 4-in-1-out",
            kind: Kind::P2pqh,
            ins: 4,
            outs: 1,
        },
        Scenario {
            label: "(t1) tree, depth 8, 1-of-1 hash-lock leaf, 1-in-2-out",
            kind: Kind::Tree { n: 1 },
            ins: 1,
            outs: 2,
        },
        Scenario {
            label: "(t1x4) tree, depth 8, 1-of-1 hash-lock leaf, 4-in-1-out",
            kind: Kind::Tree { n: 1 },
            ins: 4,
            outs: 1,
        },
        Scenario {
            label: "(t16) tree, depth 8, 16-of-16 hash-lock leaf, 1-in-2-out",
            kind: Kind::Tree { n: 16 },
            ins: 1,
            outs: 2,
        },
    ];
    println!("\n### Blocks at {MAIN_MAX_WEIGHT} WU");
    println!(
        "| Block | Weight | Txs | Inputs | Witness bytes per input | ML-DSA verifies | connect, cold, ms | connect, cache warm, ms | verify_tx_witnesses all txs, ms | check_block, ms | cold share of 60 s |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    let mut detail = Vec::new();
    let mut first_txs = Vec::new();
    for sc in &scenarios {
        let t0 = Instant::now();
        let pre = prepare(sc, &owner, &bob);
        eprintln!(
            "prepared {} in {:.1} s",
            sc.label,
            t0.elapsed().as_secs_f64()
        );
        let cold = stats(time_connect(&pre, false));
        let warm = stats(time_connect(&pre, true));
        let ver = stats(time_verify_all(&pre));
        let cb = stats(time_check_block(&pre));
        println!(
            "| {} | {} ({:.1}%) | {} | {} | {} | {} | **{:.1}** | {:.1} | {:.1} | {:.2} | {:.3}% |",
            sc.label,
            pre.block.weight(),
            pre.block.weight() as f64 * 100.0 / MAIN_MAX_WEIGHT as f64,
            pre.txs,
            pre.inputs,
            pre.witness_bytes,
            pre.inputs * sc.sigs_per_input(),
            ms(cold.median),
            ms(warm.median),
            ms(ver.median),
            ms(cb.median),
            cold.median.as_secs_f64() / BLOCK_INTERVAL_S * 100.0,
        );
        detail.push((sc.label, cold, warm, ver));
        if sc.ins == 1 {
            first_txs.push((sc.label, pre.block.txs[1].clone(), pre.spent[0].clone()));
        }
    }

    println!("\n### Spread of the block measurements (ms): median, p25 - p75, min - max");
    println!("| Block | connect, cold | connect, cache warm | verify_tx_witnesses all txs |");
    println!("|---|---|---|---|");
    for (label, cold, warm, ver) in &detail {
        println!(
            "| {label} | {} | {} | {} |",
            spread_ms(cold),
            spread_ms(warm),
            spread_ms(ver)
        );
    }

    println!(
        "\n### One input through the consensus path (microseconds): median, p25 - p75, min - max"
    );
    println!("| Operation | median | p25 - p75 | min - max |");
    println!("|---|---|---|---|");
    for (label, tx, spent) in &first_txs {
        let s = per_op(200, || {
            verify_tx_witnesses(black_box(tx), spent, p.genesis_hash).expect("valid");
        });
        println!(
            "| {label}: verify_tx_witnesses, no cache | {:.1} | {:.1} - {:.1} | {:.1} - {:.1} |",
            us(s.median),
            us(s.p25),
            us(s.p75),
            us(s.min),
            us(s.max)
        );
        let cache = SigCache::default();
        let s = per_op(200, || {
            cache
                .verify_for_block(black_box(tx), spent, p.genesis_hash, p.witness_rules(1))
                .expect("valid");
        });
        println!(
            "| {label}: cache miss, then verify | {:.1} | {:.1} - {:.1} | {:.1} - {:.1} |",
            us(s.median),
            us(s.p25),
            us(s.p75),
            us(s.min),
            us(s.max)
        );
    }
}
