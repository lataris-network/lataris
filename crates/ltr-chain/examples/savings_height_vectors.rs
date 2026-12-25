//! Writes `testdata/consensus/savings_heights.json` to stdout: savings outputs (versions 0x03 and 0x04)
//! spent below, at and above an activation height, on every network's genesis. Deterministic; replayed
//! by `tests/savings_height_vectors.rs` and decided again by `scripts/vectors/rules_check.py`.
//!
//!     cargo run -p ltr-chain --example savings_height_vectors > testdata/consensus/savings_heights.json

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::print_stdout
)]

use ltr_consensus::ConsensusError;
use ltr_consensus::params;
use ltr_consensus::testkit::{TestKey, TestSlhKey, private_network, sign_p2hyb, sign_p2slh, spend};
use ltr_consensus::validation::verify_tx_witnesses_with;
use ltr_crypto::hash::sha256;
use ltr_primitives::lock::{VERSION_P2HYB, VERSION_P2SLH};
use ltr_primitives::{Amount, Encode, Network, OutPoint, OutputLock, Transaction, TxOut, Txid};
use serde_json::{Value, json};

/// The height of the vectors. A test's number: no network has it, and none is proposed.
const H: u32 = 500;

/// Judge a spend by one network's rules: its genesis, an activation height or none, a block height.
struct At {
    network: Network,
    activation: Option<u32>,
    height: u32,
    error: Option<&'static str>,
}

/// Below, at and above `H` on `network`: valid below ([LOCK-5]), then as `error` says. Without an
/// activation height, valid at any height.
fn around(network: Network, error: Option<&'static str>) -> Vec<At> {
    let at = |activation, height, error| At {
        network,
        activation,
        height,
        error,
    };
    vec![
        at(Some(H), 0, None),
        at(Some(H), H - 1, None),
        at(Some(H), H, error),
        at(Some(H), H + 1, error),
        at(None, H, None),
        at(None, u32::MAX, None),
    ]
}

fn entry(comment: &str, covers: &[&str], tx: &Transaction, spent: &TxOut, at: &[At]) -> Value {
    let judged: Vec<Value> = at
        .iter()
        .map(|a| {
            let p = private_network(a.network, a.activation);
            let rules = p.witness_rules(a.height);
            let r =
                verify_tx_witnesses_with(tx, std::slice::from_ref(spent), p.genesis_hash, rules);
            assert_eq!(
                r.as_ref().err().map(ConsensusError::rule),
                a.error,
                "{comment} on {} at {}: {r:?}",
                a.network,
                a.height
            );
            let mut v = json!({
                "network": a.network.name(),
                "activation": a.activation,
                "height": a.height,
                "expect": if a.error.is_some() { "invalid" } else { "valid" },
            });
            if let Some(rule) = a.error {
                v["error"] = json!(rule);
            }
            v
        })
        .collect();
    json!({
        "comment": comment,
        "covers": covers,
        "tx": hex::encode(tx.encode()),
        "spent": [hex::encode(spent.encode())],
        "at": judged,
    })
}

fn main() {
    let (ml, slh) = (TestKey::new(41), TestSlhKey::new(42));
    let output = |lock: OutputLock| TxOut {
        value: Amount::from_units(50_000),
        lock,
    };
    let unsigned = |name: &str| {
        let funding = Txid(sha256(format!("savings coin: {name}").as_bytes()));
        spend(&[OutPoint::new(funding, 0)], vec![ml.out(40_000)])
    };
    let mut out = Vec::new();
    for (name, lock, rule, signature) in [
        ("P2SLH", slh.lock(), "LOCK-6", "SIG-5"),
        ("hybrid", slh.hybrid_lock(&ml), "LOCK-7", "SIG-2"),
    ] {
        let spent = output(lock);
        let tx = unsigned(name);
        let sign = |on: Network| {
            let (mut t, spent, g) = (tx.clone(), [spent.clone()], params(on).genesis_hash);
            if spent[0].lock.version == VERSION_P2SLH {
                sign_p2slh(&mut t, 0, &slh, &spent, g);
            } else {
                sign_p2hyb(&mut t, 0, &ml, &slh, &spent, g);
            }
            t
        };
        out.push(entry(
            &format!("a {name} output spent with an empty witness"),
            &["LOCK-5", rule],
            &tx,
            &spent,
            &Network::ALL
                .map(|n| around(n, Some(rule)))
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
        ));
        for n in Network::ALL {
            // Valid on its own network from the height on; on another, the signature is over another
            // sighash, which commits to the genesis hash ([SIG-1]). A hybrid's ML-DSA half fails first.
            let mut at = around(n, None);
            for other in Network::ALL.into_iter().filter(|o| *o != n) {
                at.extend(around(other, Some(signature)));
            }
            out.push(entry(
                &format!("a {name} output spent with its keys, signed for {n}'s genesis"),
                &["LOCK-5", rule, "SIG-5", "SIG-1"],
                &sign(n),
                &spent,
                &at,
            ));
        }
        // One bit of the SLH-DSA signature, the witness's last item: in a hybrid witness the ML-DSA
        // signature still verifies, and both must.
        let on = if spent.lock.version == VERSION_P2HYB {
            Network::Main
        } else {
            Network::Devnet
        };
        let mut bad = sign(on);
        bad.inputs[0].witness.0.last_mut().unwrap()[4_000] ^= 1;
        out.push(entry(
            &format!("a {name} output with one bit of its SLH-DSA signature changed, on {on}"),
            &["LOCK-5", "SIG-5"],
            &bad,
            &spent,
            &around(on, Some("SIG-5")),
        ));
        // A program that is not 32 bytes: no key matches it, so the height freezes the output.
        let short = output(OutputLock {
            version: spent.lock.version,
            program: spent.lock.program[..31].to_vec(),
        });
        out.push(entry(
            &format!(
                "a version {} output with a 31-byte program",
                spent.lock.version
            ),
            &["LOCK-5", rule],
            &tx,
            &short,
            &around(Network::Main, Some(rule)),
        ));
    }
    let doc = json!({
        "_comment": [
            "Savings outputs (versions 0x03 and 0x04) around an activation height: valid whatever the witness",
            "below it ([LOCK-5]), by [LOCK-6] and [LOCK-7] from it on. The heights are the tests' own: main and",
            "devnet have none (SPEC §6.1), and none is proposed here. No block is involved: `tx` spends",
            "`spent` (TxOut encodings, one per input), and each entry of `at` judges it with the genesis hash of",
            "`network`, an `activation` height (null: none, as in a release that sets none) and a block",
            "`height`; `expect` is `valid`, or `invalid` for rule `error`. `covers` lists the rules exercised.",
            "Generated by crates/ltr-chain/examples/savings_height_vectors.rs (deterministic); replayed by",
            "crates/ltr-chain/tests/savings_height_vectors.rs; checked independently by",
            "scripts/vectors/rules_check.py.",
        ],
        "spends": out,
    });
    println!("{}", serde_json::to_string_pretty(&doc).unwrap());
}
