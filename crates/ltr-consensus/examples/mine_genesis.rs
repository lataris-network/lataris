//! Mine the genesis nonces of SPEC §6.1 ([GEN-1]).
//!
//! ```text
//! scripts/heavy.sh cargo run --release -p ltr-consensus --example mine_genesis \
//!     [-- <threads> [--message <text>] [--time <unix seconds>]]
//! ```
//!
//! For each network this builds the genesis block with nonce 0 and searches nonces upwards; the
//! smallest nonce that meets the genesis bits is printed with the block's hash. Without
//! `--message` and `--time` it mines the blocks of `params.rs` as they are; with them, the blocks
//! a new message (the launch-day headline, docs/GENESIS.md) or time would give. Nothing is
//! written: `scripts/genesis_ceremony.sh` turns the output into the `params.rs` and SPEC diff and
//! checks it independently.
//!
//! Before mining, it checks that its own block builder gives `params.rs`'s genesis blocks for
//! the message, time and nonces there, so a result for a new message is built the same way.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ltr_consensus::params::{GENESIS_MESSAGE, GENESIS_TIME, params};
use ltr_consensus::pow::{hash_meets_target, target_from_compact};
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, Network, OutPoint, OutputLock, SEQUENCE_FINAL,
    Transaction, TxIn, TxOut, Witness,
};

/// The genesis block of `network` for `message` and `time`, laid out as
/// `ltr_consensus::params::build_genesis` lays it out (checked in `main`).
fn genesis(network: Network, message: &[u8], time: u64, bits: u32, nonce: u64) -> Block {
    let coinbase = Transaction {
        version: 1,
        inputs: vec![TxIn {
            prevout: OutPoint::NULL,
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![network.name().as_bytes().to_vec()]),
        }],
        outputs: vec![TxOut {
            value: Amount::ZERO,
            lock: OutputLock::data(message).expect("the message fits a data carrier (80 bytes)"),
        }],
        lock_time: 0,
    };
    Block {
        header: BlockHeader {
            version: 1,
            prev_hash: BlockHash::ZERO,
            merkle_root: coinbase.txid().0,
            witness_root: coinbase.wtxid().0,
            time,
            bits,
            nonce,
        },
        txs: vec![coinbase],
    }
}

struct Args {
    threads: u64,
    message: Vec<u8>,
    time: u64,
}

fn usage(why: &str) -> ! {
    eprintln!("mine_genesis: {why}");
    eprintln!("usage: mine_genesis [<threads>] [--message <text>] [--time <unix seconds>]");
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut args = Args {
        threads: 2,
        message: GENESIS_MESSAGE.to_vec(),
        time: GENESIS_TIME,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--message" => {
                let m = it
                    .next()
                    .unwrap_or_else(|| usage("--message needs a value"));
                args.message = m.into_bytes();
            }
            "--time" => {
                let t = it.next().unwrap_or_else(|| usage("--time needs a value"));
                args.time = t
                    .parse()
                    .unwrap_or_else(|_| usage("--time: whole seconds since 1970"));
            }
            n => {
                args.threads = n
                    .parse()
                    .ok()
                    .filter(|&t| t > 0)
                    .unwrap_or_else(|| usage("threads: a whole number above 0"));
            }
        }
    }
    if args.message.is_empty() || OutputLock::data(&args.message).is_none() {
        usage("the message must be 1 to 80 bytes (one data-carrier output, [LOCK-1])");
    }
    args
}

fn main() {
    let args = parse_args();
    // Self-check: this builder reproduces params.rs's genesis blocks exactly.
    for network in Network::ALL {
        let p = params(network);
        let ours = genesis(
            network,
            GENESIS_MESSAGE,
            GENESIS_TIME,
            p.genesis.header.bits,
            p.genesis.header.nonce,
        );
        assert_eq!(
            ours.hash(),
            p.genesis_hash,
            "{network}: this example no longer builds the genesis block as params.rs does"
        );
    }
    println!(
        "message {} bytes, time {}, {} threads",
        args.message.len(),
        args.time,
        args.threads
    );
    for network in Network::ALL {
        let bits = params(network).genesis.header.bits;
        let target = target_from_compact(bits).expect("bits");
        let best = Arc::new(AtomicU64::new(u64::MAX));
        let workers: Vec<_> = (0..args.threads)
            .map(|t| {
                let best = Arc::clone(&best);
                let mut header = genesis(network, &args.message, args.time, bits, 0).header;
                let threads = args.threads;
                std::thread::spawn(move || {
                    let mut nonce = t;
                    while nonce < best.load(Ordering::Relaxed) {
                        header.nonce = nonce;
                        if hash_meets_target(header.hash().as_hash(), target) {
                            best.fetch_min(nonce, Ordering::Relaxed);
                            break;
                        }
                        nonce += threads;
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().expect("worker");
        }
        let nonce = best.load(Ordering::Relaxed);
        let block = genesis(network, &args.message, args.time, bits, nonce);
        println!(
            "{network}: bits {bits:#010x} nonce {nonce} hash {}",
            block.hash()
        );
    }
}
