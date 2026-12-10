//! Signature verification per second, and the hashing around it.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::semicolon_if_nothing_returned,
    missing_docs
)]

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_crypto::mldsa::{SecretKey, TX_SIGNING_CONTEXT, verify};
use ltr_primitives::sighash::SighashCache;
use ltr_primitives::{Network, OutPoint, Txid};
use std::hint::black_box;

fn mldsa(c: &mut Criterion) {
    let sk = SecretKey::from_seed(&[7; 32]);
    let pk = sk.public_key();
    let msg = [0xAB; 32]; // a sighash
    let sig = sk.sign(&msg, TX_SIGNING_CONTEXT).expect("sign");
    let mut g = c.benchmark_group("ml-dsa-65");
    g.throughput(Throughput::Elements(1));
    g.bench_function("verify", |b| {
        b.iter(|| {
            assert!(verify(
                black_box(&pk),
                black_box(&msg),
                TX_SIGNING_CONTEXT,
                black_box(&sig)
            ))
        });
    });
    g.bench_function("sign (hedged)", |b| {
        b.iter(|| sk.sign(black_box(&msg), TX_SIGNING_CONTEXT).expect("sign"))
    });
    g.bench_function("keygen from seed", |b| {
        b.iter(|| SecretKey::from_seed(black_box(&[9; 32])).public_key())
    });
    g.finish();
}

fn hashing(c: &mut Criterion) {
    let p = ltr_consensus::params(Network::Regtest);
    let key = TestKey::new(1);
    let gh = p.genesis.hash();
    let mut g = c.benchmark_group("hashing");
    g.bench_function("header hash (SHA-256d)", |b| {
        b.iter(|| black_box(&p.genesis.header).hash())
    });
    for inputs in [1usize, 10] {
        let prevouts: Vec<OutPoint> = (0..inputs)
            .map(|i| OutPoint {
                txid: Txid::default(),
                vout: u32::try_from(i).unwrap(),
            })
            .collect();
        let spent = vec![key.out(100_000_000); inputs];
        let mut tx = spend(&prevouts, vec![key.out(1), key.out(2)]);
        for i in 0..inputs {
            sign_p2pqh(&mut tx, i, &key, &spent, gh);
        }
        g.throughput(Throughput::Elements(inputs as u64));
        g.bench_function(format!("sighash, all inputs of a {inputs}-input tx"), |b| {
            b.iter(|| {
                let cache = SighashCache::new(black_box(&tx), &spent, gh).expect("cache");
                for i in 0..inputs {
                    black_box(cache.sighash(i).expect("sighash"));
                }
            });
        });
        g.bench_function(format!("txid + wtxid of a {inputs}-input tx"), |b| {
            b.iter(|| (black_box(&tx).txid(), tx.wtxid()));
        });
    }
    g.finish();
}

criterion_group!(benches, mldsa, hashing);
criterion_main!(benches);
