//! Worst-case block verification (ADR 0016 "decide with a benchmark").
//!
//! For each kind of spend, build a block filled to main's 800,000 WU limit, on a regtest chain (the
//! only network where SLH-DSA and hybrid outputs are active; regtest's own limit is 16,000,000 WU,
//! so the block is filled to main's by hand, and P2PQH and P2PQMS follow the same rules on every
//! network). Then time the real validation path:
//!
//! - `Chainstate::process_block`: context-free and contextual checks, signature verification (the
//!   rayon pool, so run with `RAYON_NUM_THREADS=1` for one thread), UTXO updates, undo data, the
//!   redb commit. Cold (empty signature cache) and warm (every transaction already in the cache,
//!   as when it was relayed first);
//! - `verify_tx_witnesses` for every transaction, one after the other: the consensus check function
//!   alone, which is the signature work;
//! - `check_block`: the context-free block checks (proof of work, merkle roots, weight).
//!
//! Also the time of one signature, raw and through the cache.
//!
//! ```text
//! RAYON_NUM_THREADS=1 scripts/heavy.sh cargo bench -p ltr-benches --bench worst_case
//! scripts/heavy.sh cargo bench -p ltr-benches --bench worst_case          # every core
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
use ltr_consensus::testkit::{TestKey, TestSlhKey, build_block, coinbase, finalize, mine, spend};
use ltr_consensus::validation::{check_block, verify_tx_witnesses};
use ltr_crypto::{TX_SIGNING_CONTEXT, slh_verify, verify};
use ltr_primitives::{
    Amount, Block, COIN, MultisigPolicy, Network, OutPoint, OutputLock, SighashCache, Transaction,
    TxOut, Witness,
};

const NOW: u64 = 4_000_000_000;
/// Main's block weight limit (ADR 0011 amendment 1) and one-minute interval.
const MAIN_MAX_WEIGHT: u64 = 800_000;
const BLOCK_INTERVAL_S: f64 = 60.0;
/// Repetitions of each whole-block measurement.
const REPS: usize = 21;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    P2pqh,
    P2pqms16,
    P2slh,
    P2hyb,
}

struct Keys {
    ml: Vec<TestKey>,
    slh: TestSlhKey,
}

impl Keys {
    fn new() -> Self {
        Self {
            ml: (1..=16).map(TestKey::new).collect(),
            slh: TestSlhKey::new(1),
        }
    }

    fn policy(&self) -> MultisigPolicy {
        MultisigPolicy::new(16, self.ml.iter().map(|k| k.pk.clone()).collect()).expect("16-of-16")
    }

    fn lock(&self, kind: Kind) -> OutputLock {
        match kind {
            Kind::P2pqh => self.ml[0].lock(),
            Kind::P2pqms16 => OutputLock::p2pqms(&self.policy()),
            Kind::P2slh => self.slh.lock(),
            Kind::P2hyb => self.slh.hybrid_lock(&self.ml[0]),
        }
    }

    /// Sign input `index` of `tx`, filling its witness.
    fn sign(
        &self,
        kind: Kind,
        tx: &mut Transaction,
        index: usize,
        spent: &[TxOut],
        genesis: ltr_primitives::BlockHash,
    ) {
        let cache = SighashCache::new(tx, spent, genesis).expect("cache");
        let msg = cache.sighash(index).expect("index");
        let m = msg.as_bytes();
        let witness = match kind {
            Kind::P2pqh => {
                let k = &self.ml[0];
                vec![
                    k.pk.as_bytes().to_vec(),
                    k.sk.sign(m, TX_SIGNING_CONTEXT)
                        .expect("sign")
                        .as_bytes()
                        .to_vec(),
                ]
            }
            Kind::P2pqms16 => {
                let mut w = vec![self.policy().to_bytes()];
                for k in &self.ml {
                    w.push(
                        k.sk.sign(m, TX_SIGNING_CONTEXT)
                            .expect("sign")
                            .as_bytes()
                            .to_vec(),
                    );
                }
                w
            }
            Kind::P2slh => vec![
                self.slh.pk.as_bytes().to_vec(),
                self.slh
                    .sk
                    .sign_deterministic(m, TX_SIGNING_CONTEXT)
                    .expect("sign")
                    .as_bytes()
                    .to_vec(),
            ],
            Kind::P2hyb => {
                let k = &self.ml[0];
                vec![
                    k.pk.as_bytes().to_vec(),
                    self.slh.pk.as_bytes().to_vec(),
                    k.sk.sign(m, TX_SIGNING_CONTEXT)
                        .expect("sign")
                        .as_bytes()
                        .to_vec(),
                    self.slh
                        .sk
                        .sign_deterministic(m, TX_SIGNING_CONTEXT)
                        .expect("sign")
                        .as_bytes()
                        .to_vec(),
                ]
            }
        };
        tx.inputs[index].witness = Witness(witness);
    }

    /// Signatures per input: (ML-DSA, SLH-DSA).
    fn sigs_per_input(kind: Kind) -> (usize, usize) {
        match kind {
            Kind::P2pqh => (1, 0),
            Kind::P2pqms16 => (16, 0),
            Kind::P2slh => (0, 1),
            Kind::P2hyb => (1, 1),
        }
    }
}

struct Scenario {
    label: &'static str,
    kind: Kind,
    ins: usize,
    outs: usize,
}

struct Prepared {
    dir: tempfile::TempDir,
    block: Block,
    /// For each non-coinbase transaction, the outputs it spends.
    spent: Vec<Vec<TxOut>>,
    txs: usize,
    inputs: usize,
}

/// Build a regtest chain at height 101 whose block-1 coinbase pays mature outputs of the scenario's
/// lock, and the block 102 that spends them, filled to [`MAIN_MAX_WEIGHT`].
fn prepare(sc: &Scenario, keys: &Keys) -> Prepared {
    let p = ltr_consensus::params(Network::Regtest);
    let genesis = p.genesis.hash();
    let (lock, bob) = (keys.lock(sc.kind), &keys.ml[1]);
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
            keys.sign(sc.kind, &mut tx, i, &spent, genesis);
        }
        (tx, spent)
    };
    // The weight of one transaction (all have the same size) decides how many fit.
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

/// Time `process_block` of the prepared block on a fresh copy of the chain, `REPS` times.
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

fn row_us(name: &str, s: &Stats) {
    println!(
        "| {name} | {:.1} | {:.1} - {:.1} | {:.1} - {:.1} |",
        us(s.median),
        us(s.p25),
        us(s.p75),
        us(s.min),
        us(s.max)
    );
}

fn main() {
    let p = ltr_consensus::params(Network::Regtest);
    let threads = std::env::var("RAYON_NUM_THREADS").unwrap_or_else(|_| "unset (all cores)".into());
    println!(
        "worst_case: RAYON_NUM_THREADS={threads}, available parallelism {}, {REPS} repetitions per block measurement",
        std::thread::available_parallelism().map_or(0, std::num::NonZero::get)
    );
    let keys = Keys::new();
    let scenarios = [
        Scenario {
            label: "(a) P2PQH, 1-in-2-out",
            kind: Kind::P2pqh,
            ins: 1,
            outs: 2,
        },
        Scenario {
            label: "(a2) P2PQH, 4-in-1-out (densest)",
            kind: Kind::P2pqh,
            ins: 4,
            outs: 1,
        },
        Scenario {
            label: "(b) P2PQMS 16-of-16, 1-in-2-out",
            kind: Kind::P2pqms16,
            ins: 1,
            outs: 2,
        },
        Scenario {
            label: "(c) P2SLH, 1-in-2-out",
            kind: Kind::P2slh,
            ins: 1,
            outs: 2,
        },
        Scenario {
            label: "(d) hybrid, 1-in-2-out",
            kind: Kind::P2hyb,
            ins: 1,
            outs: 2,
        },
    ];

    println!("\n### Blocks at {MAIN_MAX_WEIGHT} WU");
    println!(
        "| Block | Weight | Txs | Inputs | ML-DSA verifies | SLH-DSA verifies | connect, cold, ms | connect, cache warm, ms | verify_tx_witnesses all txs, ms | check_block, ms | cold share of 60 s |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    let mut detail = Vec::new();
    let mut first_txs = Vec::new();
    for sc in &scenarios {
        let t0 = Instant::now();
        let pre = prepare(sc, &keys);
        eprintln!(
            "prepared {} in {:.1} s",
            sc.label,
            t0.elapsed().as_secs_f64()
        );
        let (ml, slh) = Keys::sigs_per_input(sc.kind);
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
            pre.inputs * ml,
            pre.inputs * slh,
            ms(cold.median),
            ms(warm.median),
            ms(ver.median),
            ms(cb.median),
            cold.median.as_secs_f64() / BLOCK_INTERVAL_S * 100.0,
        );
        detail.push((sc.label, cold, warm, ver));
        first_txs.push((
            sc.label,
            sc.kind,
            pre.block.txs[1].clone(),
            pre.spent[0].clone(),
        ));
    }

    println!("\n### Spread of the block measurements (ms): median, p25 - p75, min - max");
    println!("| Block | connect, cold | connect, cache warm | verify_tx_witnesses all txs |");
    println!("|---|---|---|---|");
    for (label, cold, warm, ver) in &detail {
        let f = |s: &Stats| {
            format!(
                "{:.1}, {:.1} - {:.1}, {:.1} - {:.1}",
                ms(s.median),
                ms(s.p25),
                ms(s.p75),
                ms(s.min),
                ms(s.max)
            )
        };
        println!("| {label} | {} | {} | {} |", f(cold), f(warm), f(ver));
    }

    println!("\n### One signature (microseconds): median, p25 - p75, min - max");
    println!("| Operation | median | p25 - p75 | min - max |");
    println!("|---|---|---|---|");
    let msg = [0xAB; 32];
    let ml_sig = keys.ml[0].sk.sign(&msg, TX_SIGNING_CONTEXT).expect("sign");
    let s = per_op(1000, || {
        assert!(verify(
            black_box(&keys.ml[0].pk),
            black_box(&msg),
            TX_SIGNING_CONTEXT,
            black_box(&ml_sig)
        ));
    });
    row_us("ML-DSA-65 verify (ltr_crypto::verify)", &s);
    let slh_sig = keys
        .slh
        .sk
        .sign_deterministic(&msg, TX_SIGNING_CONTEXT)
        .expect("sign");
    let s = per_op(300, || {
        assert!(slh_verify(
            black_box(&keys.slh.pk),
            black_box(&msg),
            TX_SIGNING_CONTEXT,
            black_box(&slh_sig)
        ));
    });
    row_us("SLH-DSA-SHA2-128s verify (ltr_crypto::slh_verify)", &s);

    println!("\n### One transaction through the consensus path (microseconds)");
    println!("(one input each; the multisig and hybrid rows hold 16 and 2 signatures)");
    println!("| Operation | median | p25 - p75 | min - max |");
    println!("|---|---|---|---|");
    for (label, kind, tx, spent) in &first_txs {
        if tx.inputs.len() != 1 {
            continue;
        }
        let n = match kind {
            Kind::P2pqms16 => 100,
            Kind::P2pqh => 500,
            _ => 200,
        };
        // Without the cache: the consensus check function.
        let s = per_op(n, || {
            verify_tx_witnesses(black_box(tx), spent, p.genesis_hash).expect("valid");
        });
        row_us(&format!("{label}: verify_tx_witnesses, no cache"), &s);
        // A cache miss: the key is computed, nothing found, the transaction verified.
        let cache = SigCache::default();
        let s = per_op(n, || {
            cache
                .verify_for_block(black_box(tx), spent, p.genesis_hash, p.witness_rules(1))
                .expect("valid");
        });
        row_us(&format!("{label}: cache miss, then verify"), &s);
        // A hit: the success is remembered (not timed), then the block path finds it.
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n + 3 {
            let cache = SigCache::default();
            cache
                .verify_and_store(tx, spent, p.genesis_hash, p.witness_rules(1))
                .expect("valid");
            let t = Instant::now();
            cache
                .verify_for_block(black_box(tx), spent, p.genesis_hash, p.witness_rules(1))
                .expect("valid");
            samples.push(t.elapsed());
            assert_eq!(cache.hits(), 1);
        }
        samples.drain(..3);
        row_us(&format!("{label}: cache hit"), &stats(samples));
    }
}
