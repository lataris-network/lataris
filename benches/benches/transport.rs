//! The encrypted P2P transport ([P2P-12]–[P2P-13]): the cost of a handshake, and of sealing and
//! opening packets.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::semicolon_if_nothing_returned,
    clippy::indexing_slicing,
    missing_docs
)]

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ltr_p2p::transport::{
    Initiator, InitiatorSecrets, LEN_BLOCK, ResponderSecrets, Session, respond,
};
use ltr_primitives::Network;
use std::hint::black_box;

const MAGIC: [u8; 4] = Network::Regtest.magic();

fn pair() -> (Session, Session) {
    let si = InitiatorSecrets::random().unwrap();
    let sr = ResponderSecrets::random().unwrap();
    let i = Initiator::new(MAGIC, &si);
    let (reply, r) = respond(MAGIC, i.hello(), &sr).unwrap();
    (i.finish(&reply).unwrap(), r)
}

fn handshake(c: &mut Criterion) {
    let mut g = c.benchmark_group("v2 handshake");
    g.throughput(Throughput::Elements(1));
    g.bench_function("initiator: keys and hello", |b| {
        b.iter(|| {
            let s = InitiatorSecrets::random().unwrap();
            black_box(Initiator::new(MAGIC, &s).hello()[0])
        })
    });
    let si = InitiatorSecrets::random().unwrap();
    let i = Initiator::new(MAGIC, &si);
    let hello = i.hello().to_vec();
    g.bench_function("responder: reply and keys", |b| {
        b.iter(|| {
            let sr = ResponderSecrets::random().unwrap();
            respond(MAGIC, black_box(&hello), &sr).unwrap().0
        })
    });
    let (reply, _) = respond(MAGIC, &hello, &ResponderSecrets::random().unwrap()).unwrap();
    g.bench_function("initiator: finish", |b| {
        b.iter(|| {
            let i = Initiator::new(MAGIC, &si);
            i.finish(black_box(&reply)).unwrap().session_id
        })
    });
    g.bench_function("whole handshake, both sides", |b| b.iter(pair));
    g.finish();
}

fn packets(c: &mut Criterion) {
    let mut g = c.benchmark_group("v2 packets");
    for size in [64usize, 1 << 20] {
        let contents = vec![0x5A; size];
        g.throughput(Throughput::Bytes(size as u64));
        let (mut init, mut resp) = pair();
        g.bench_function(format!("seal + open, {size} B"), |bench| {
            bench.iter(|| {
                let packet = init.send.seal(black_box(&contents)).unwrap();
                let block: [u8; LEN_BLOCK] = packet[..LEN_BLOCK].try_into().unwrap();
                resp.recv.open_len(&block).unwrap();
                resp.recv
                    .open_body(&block, &packet[LEN_BLOCK..])
                    .unwrap()
                    .len()
            })
        });
    }
    g.finish();
}

criterion_group!(benches, handshake, packets);
criterion_main!(benches);
