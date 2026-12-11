//! The load of the seed memory test (contrib/deploy/staging/seed-memory.sh): many peers that connect,
//! complete the handshake and ask for every block in the chain again and again without ever reading an
//! answer, so the node queues as much as it will for each of them (8 MiB, [P2P-11]).
//!
//! ```text
//! seed_load P2P_ADDR RPC_URL RPC_USER RPC_PASSWORD PEERS HOLD_SECS
//! ```
//!
//! Peer `i` connects from its own loopback address (127.1.x.y), so the node counts each as a separate
//! host. The block hashes come from the node's RPC. It prints `ready N` once N peers are connected and
//! have sent their requests, holds the connections for `HOLD_SECS`, then exits.

#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ltr_functional_tests::RawPeer;
use ltr_p2p::wire::{Inv, InvKind, Message};
use ltr_rpc::client::Client;
use serde_json::json;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    assert!(
        a.len() == 7,
        "seed_load P2P_ADDR RPC_URL RPC_USER RPC_PASSWORD PEERS HOLD_SECS"
    );
    let addr: SocketAddr = a[1].parse().expect("P2P_ADDR");
    let rpc = Client::with_user(&a[2], &a[3], &a[4], Duration::from_secs(60));
    let peers: usize = a[5].parse().expect("PEERS");
    let hold: u64 = a[6].parse().expect("HOLD_SECS");

    let tip = rpc.call("getblockcount", &[]).unwrap().as_u64().unwrap();
    let mut hashes = Vec::new();
    for h in 0..=tip {
        let s = rpc.call("getblockhash", &[json!(h)]).unwrap();
        let bytes: [u8; 32] = hex::decode(s.as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        hashes.push(Inv {
            kind: InvKind::Block,
            hash: ltr_crypto::Hash256::from_bytes(bytes),
        });
    }
    println!("{} blocks to ask for", hashes.len());
    let hashes = Arc::new(hashes);
    let ready = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    for i in 0..peers {
        let (hashes, ready, failed) =
            (Arc::clone(&hashes), Arc::clone(&ready), Arc::clone(&failed));
        std::thread::spawn(move || {
            let from = [
                127,
                1,
                u8::try_from(i / 250).unwrap(),
                u8::try_from(i % 250 + 1).unwrap(),
            ];
            let Some(mut p) = RawPeer::connect(from, addr) else {
                failed.fetch_add(1, Ordering::SeqCst);
                return;
            };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.handshake())).is_err() {
                failed.fetch_add(1, Ordering::SeqCst);
                return;
            }
            // Every block, in messages of the most an inventory may hold, twice over.
            for _ in 0..2 {
                for chunk in hashes.chunks(ltr_p2p::wire::MAX_INV) {
                    p.send(&Message::GetData(chunk.to_vec()));
                }
            }
            ready.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(hold + 600));
        });
        // A few at a time: the node's own limit on new connections is not what is measured.
        if i % 10 == 9 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let end = Instant::now() + Duration::from_secs(300);
    while ready.load(Ordering::SeqCst) + failed.load(Ordering::SeqCst) < peers
        && Instant::now() < end
    {
        std::thread::sleep(Duration::from_millis(200));
    }
    println!(
        "ready {} failed {}",
        ready.load(Ordering::SeqCst),
        failed.load(Ordering::SeqCst)
    );
    std::thread::sleep(Duration::from_secs(hold));
}
