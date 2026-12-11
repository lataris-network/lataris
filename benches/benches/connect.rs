//! Block connection: validate and connect a block of `n` one-input payments to a chain whose
//! coins are mature, the work a node does for every new block (ML-DSA verification in parallel,
//! UTXO updates, undo data, the database commit).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    missing_docs
)]

use std::path::Path;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use ltr_chain::{BlockOutcome, ChainConfig, Chainstate};
use ltr_consensus::testkit::{TestKey, build_block, coinbase, finalize, mine, sign_p2pqh, spend};
use ltr_primitives::{Amount, Block, COIN, Network, OutPoint, TxOut};

const NOW: u64 = 4_000_000_000;

/// A chain directory at height 101 whose block-1 coinbase pays `n` mature outputs, and the
/// block 102 that spends each of them in its own signed transaction.
fn prepare(n: usize) -> (tempfile::TempDir, Block, Vec<TxOut>) {
    let p = ltr_consensus::params(Network::Regtest);
    let (alice, bob) = (TestKey::new(1), TestKey::new(2));
    let each = 50 * COIN / n as u64;
    let mut b1 = build_block(
        p,
        &p.genesis.header,
        1,
        p.genesis.header.time + 1,
        &alice.lock(),
        Amount::ZERO,
        vec![],
    );
    b1.txs[0] = coinbase(1, (0..n).map(|_| alice.out(each)).collect(), b"bench");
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
    let spent = vec![alice.out(each)];
    let txs = (0..n)
        .map(|i| {
            let mut tx = spend(
                &[OutPoint {
                    txid: cb,
                    vout: i as u32,
                }],
                vec![bob.out(each)],
            );
            sign_p2pqh(&mut tx, 0, &alice, &spent, p.genesis.hash());
            tx
        })
        .collect();
    let block = build_block(
        p,
        &tip.header,
        102,
        tip.header.time + 1,
        &bob.lock(),
        Amount::ZERO,
        txs,
    );
    cs.flush().expect("flush");
    drop(cs);
    (dir, block, spent)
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

fn connect(c: &mut Criterion) {
    let p = ltr_consensus::params(Network::Regtest);
    let mut g = c.benchmark_group("connect block");
    g.sample_size(20);
    for n in [1usize, 100, 1000] {
        let (dir, block, spent) = prepare(n);
        g.throughput(Throughput::Elements(n as u64));
        // cached: every payment was verified on mempool entry first ([POL-10]); not timed.
        for cached in [false, true] {
            let name = if cached {
                format!("{n} signed inputs, seen in the mempool")
            } else {
                format!("{n} signed inputs")
            };
            g.bench_function(name, |b| {
                b.iter_batched(
                    || {
                        // A fresh copy each time: connecting changes the chainstate (not timed).
                        let copy = tempfile::tempdir().expect("tmp");
                        copy_dir(dir.path(), copy.path());
                        let cs =
                            Chainstate::open(copy.path(), p, ChainConfig::default()).expect("open");
                        if cached {
                            for tx in &block.txs[1..] {
                                cs.sig_cache()
                                    .verify_and_store(
                                        tx,
                                        &spent,
                                        p.genesis_hash,
                                        p.witness_rules(1),
                                    )
                                    .expect("valid");
                            }
                        }
                        (copy, cs)
                    },
                    |(copy, mut cs)| {
                        assert_eq!(
                            cs.process_block(&block, NOW).expect("connect"),
                            BlockOutcome::NewTip
                        );
                        assert_eq!(cs.sig_cache().hits(), if cached { n as u64 } else { 0 });
                        (copy, cs)
                    },
                    BatchSize::PerIteration,
                );
            });
        }
    }
    g.finish();
}

criterion_group!(benches, connect);
criterion_main!(benches);
