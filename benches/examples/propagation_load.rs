//! Transaction load for the block propagation measurement (`scripts/propagation.py`, ADR 0011):
//! real ML-DSA-signed payments, enough to fill each block to main's weight limit.
//!
//! ```text
//! cargo run --release -p ltr-benches --example propagation_load -- RPC_URL COOKIE ROUNDS OUT_DIR
//! ```
//!
//! On a regtest node it mines the coins it needs to test key 1 (`generatetoaddress`), splits them
//! into small coins and confirms the split. Then it writes `OUT_DIR/round-<r>.txt`, one raw payment
//! per line, and `OUT_DIR/address.txt`, test key 1's address. A payment has one input, an output to
//! test key 2 and change, about 1,550,000 weight units per round
//! (main's blocks held 1,600,000 when it was measured, now 800,000; regtest's are 16,000,000). The payments of one round are
//! independent of each other, so they can be sent to any node in any order.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing
)]

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use ltr_consensus::params;
use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Amount, Network, OutPoint, TxOut, Txid};
use ltr_rpc::client::Client;
use serde_json::{Value, json};

/// Weight of the payments in one round: a main block less room for the coinbase.
const ROUND_WEIGHT: u64 = 1_550_000;
/// Coins made from each coinbase.
const SPLIT: usize = 60;
/// Fee of every transaction: above 1 unit/vB for both kinds ([POL-1]).
const FEE: u64 = 20_000;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, url, cookie, rounds, out] = &args[..] else {
        panic!("usage: propagation_load RPC_URL COOKIE ROUNDS OUT_DIR");
    };
    let rounds: usize = rounds.parse().expect("ROUNDS");
    let rpc = Client::with_cookie(url, Path::new(cookie), Duration::from_secs(600));
    let call = |method: &str, p: Value| -> Value {
        rpc.call(method, p.as_array().unwrap())
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    };
    let genesis = params(Network::Regtest).genesis_hash;
    let payer = TestKey::new(1);
    let payee = TestKey::new(2);
    let addr = Address::from_lock(&payer.lock(), Network::Regtest)
        .unwrap()
        .to_string();

    // One payment, to learn how many make a round.
    let payment = |coin: &(OutPoint, TxOut)| {
        let value = coin.1.value.units();
        let half = (value - FEE) / 2;
        let mut tx = spend(
            &[coin.0],
            vec![payee.out(half), payer.out(value - FEE - half)],
        );
        sign_p2pqh(&mut tx, 0, &payer, std::slice::from_ref(&coin.1), genesis);
        tx
    };
    let sample = payment(&(OutPoint::new(Txid::default(), 0), payer.out(1_000_000)));
    let per_round = (ROUND_WEIGHT / sample.weight()) as usize;
    let coinbases = (per_round * rounds).div_ceil(SPLIT);

    // Coins: `coinbases` mature coinbases, each split into SPLIT coins.
    let start = call("getblockcount", json!([])).as_u64().unwrap();
    call("generatetoaddress", json!([coinbases + 100, addr]));
    let mut coins = Vec::new();
    for h in start + 1..=start + coinbases as u64 {
        let hash = call("getblockhash", json!([h]));
        let block = call("getblock", json!([hash, 1]));
        let txid: Txid = block["tx"][0].as_str().unwrap().parse().unwrap();
        let o = call("gettxout", json!([txid.to_string(), 0, false]));
        let prev = TxOut {
            value: Amount::from_units(o["value_units"].as_u64().unwrap()),
            lock: payer.lock(),
        };
        let each = (prev.value.units() - FEE) / SPLIT as u64;
        let mut tx = spend(&[OutPoint::new(txid, 0)], vec![payer.out(each); SPLIT]);
        sign_p2pqh(&mut tx, 0, &payer, &[prev], genesis);
        call("sendrawtransaction", json!([hex::encode(tx.encode())]));
        let id = tx.txid();
        coins.extend((0..SPLIT).map(|v| (OutPoint::new(id, v as u32), payer.out(each))));
    }
    call("generatetoaddress", json!([1, addr]));
    let left = call("getmempoolinfo", json!([]))["size"].as_u64().unwrap();
    assert_eq!(left, 0, "the split did not fit in one block");

    std::fs::create_dir_all(out).unwrap();
    std::fs::write(Path::new(out).join("address.txt"), format!("{addr}\n")).unwrap();
    let mut coins = coins.into_iter();
    for r in 0..rounds {
        let mut text = String::new();
        for _ in 0..per_round {
            let tx = payment(&coins.next().unwrap());
            writeln!(text, "{}", hex::encode(tx.encode())).unwrap();
        }
        std::fs::write(Path::new(out).join(format!("round-{r}.txt")), text).unwrap();
    }
    println!(
        "{rounds} rounds of {per_round} payments ({} WU each, {} bytes)",
        sample.weight(),
        sample.encode().len()
    );
}
