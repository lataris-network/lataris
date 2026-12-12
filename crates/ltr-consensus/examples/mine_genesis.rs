//! Build the genesis blocks of SPEC §6.1 ([GEN-1]) and print their ids.
//!
//! ```text
//! scripts/heavy.sh cargo run --release -p ltr-consensus --example mine_genesis \
//!     [-- [<threads>] [--message <text>] [--time <unix seconds>]]
//! ```
//!
//! Genesis is exempt from proof of work and is not mined (ADR 0022): each network's block has nonce 0 and its
//! genesis bits, and this prints its id (`nonce 0` keeps the output the ceremony reads). Without `--message` and
//! `--time` it prints the blocks of `params.rs` as they are; with them, the main block a new message (the launch
//! headline, docs/GENESIS.md) or time would give. They set main's genesis only: devnet and regtest keep the test
//! networks' genesis, and their lines are printed unchanged. Nothing is written: `scripts/genesis_ceremony.sh`
//! turns the output into the `params.rs` and SPEC diff and checks it independently. `<threads>` is accepted and
//! ignored (it once set the miner's threads).
//!
//! Before mining, it checks that its own block builder gives `params.rs`'s genesis blocks for
//! the messages, times and nonces there, so a result for a new message is built the same way.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::expect_used)]

use ltr_consensus::params::{
    MAIN_GENESIS_MESSAGE, MAIN_GENESIS_TIME, genesis_message, genesis_time, params,
};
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
        message: MAIN_GENESIS_MESSAGE.to_vec(),
        time: MAIN_GENESIS_TIME,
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
            genesis_message(network),
            genesis_time(network),
            p.genesis.header.bits,
            p.genesis.header.nonce,
        );
        assert_eq!(
            ours.hash(),
            p.genesis_hash,
            "{network}: this example no longer builds the genesis block as params.rs does"
        );
    }
    println!("message {} bytes, time {}", args.message.len(), args.time);
    for network in Network::ALL {
        let bits = params(network).genesis.header.bits;
        // The message and time given are main's; the test networks keep their own.
        let (message, time) = if network == Network::Main {
            (args.message.as_slice(), args.time)
        } else {
            (genesis_message(network), genesis_time(network))
        };
        let block = genesis(network, message, time, bits, 0);
        println!("{network}: bits {bits:#010x} nonce 0 hash {}", block.hash());
    }
}
