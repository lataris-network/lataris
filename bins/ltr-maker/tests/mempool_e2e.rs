//! An own `bitcoind` that holds a lot (regtest): what a round of a maker's swaps asks one with some thousands of
//! transactions in its mempool (`scripts/swap-e2e.sh a_full_mempool --nocapture` prints the seconds), and a claim
//! in a block beside a transaction as large as consensus allows.
#![allow(
    clippy::print_stderr,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    unreachable_pub
)]

mod support;

use std::sync::Arc;
use std::time::Instant;

use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::source::BitcoinSource as _;
use ltr_swap::btc::tx::{OutPoint, Tx, TxIn, TxOut, txid_from_hex};
use ltr_swap::net::BtcNetwork;
use serde_json::json;
use support::bitcoind::{Bitcoind, binary};

/// Transactions in the mempool: so many from each of [`FANS`].
const EACH: u32 = 2_000;
const FANS: usize = 3;
/// The swaps of a round.
const SWAPS: u8 = 10;

/// A script of 32 bytes `n`, or for `None` one that anybody can spend (`OP_TRUE`).
fn p2wsh(n: Option<u8>) -> Vec<u8> {
    let hash = match n {
        Some(n) => [n; 32],
        None => ltr_crypto::hash::sha256(&[0x51]).to_bytes(),
    };
    [vec![0x00, 0x20], hash.to_vec()].concat()
}

/// A transaction that spends `prevout`, which anybody can.
fn spend(prevout: OutPoint, outputs: Vec<TxOut>) -> Tx {
    Tx {
        version: 2,
        inputs: vec![TxIn {
            prevout,
            script_sig: vec![],
            sequence: 0xFFFF_FFFD,
            witness: vec![vec![0x51]].into(),
        }],
        outputs,
        lock_time: 0,
    }
}

fn pays(script_pubkey: Vec<u8>, value: u64) -> TxOut {
    TxOut {
        value,
        script_pubkey,
    }
}

#[test]
#[ignore = "needs bitcoind: scripts/swap-e2e.sh"]
fn a_full_mempool_is_read_in_time() {
    let dir = tempfile::tempdir().unwrap();
    let node = Bitcoind::start(&binary().expect("bitcoind"), dir.path());
    node.call("createwallet", json!(["w"]));
    let mine_to = node.wallet_call("w", "getnewaddress", json!([]));
    let mine_to = mine_to.as_str().unwrap();
    node.mine_to(110, mine_to);
    let rpc = node.source(None);
    let anyone = ltr_swap::btc::address::from_script(&p2wsh(None), BtcNetwork::Regtest).unwrap();
    let mut fans = Vec::new();
    for _ in 0..FANS {
        let txid = node.wallet_call("w", "sendtoaddress", json!([anyone, 1]));
        let txid = txid_from_hex(txid.as_str().unwrap()).unwrap();
        let tx = rpc.tx(&txid).unwrap().unwrap();
        let to_all = |o: &TxOut| o.script_pubkey == p2wsh(None);
        let vout = tx.outputs.iter().position(to_all).unwrap();
        let vout = u32::try_from(vout).unwrap();
        let all = (0..EACH).map(|_| pays(p2wsh(None), 40_000)).collect();
        fans.push(spend(OutPoint { txid, vout }, all));
    }
    node.mine_to(1, mine_to);
    for fan in &fans {
        rpc.broadcast(fan).unwrap();
    }
    node.mine_to(1, mine_to);
    // The lock of the last swap is among them.
    let lock = p2wsh(Some(SWAPS));
    for (i, fan) in fans.iter().enumerate() {
        for vout in 0..EACH {
            let to = if i == 1 && vout == 7 {
                lock.clone()
            } else {
                [vec![0x00, 0x14], [vout.to_le_bytes(); 5].concat()].concat()
            };
            let from = OutPoint {
                txid: fan.txid(),
                vout,
            };
            rpc.broadcast(&spend(from, vec![pays(to, 39_000)])).unwrap();
        }
    }
    let size = node.call("getmempoolinfo", json!([]))["size"].clone();
    // A kit that starts now, and its next two rounds.
    let kit = node.source(None);
    let btc = BtcQuorum::own_node(Arc::clone(&kit) as Arc<_>, BtcNetwork::Regtest);
    let mut last = 0.0;
    for round in 1..=3 {
        let started = Instant::now();
        for n in 1..=SWAPS {
            let script = p2wsh(Some(n));
            let fact = btc.lock_fact(&script, None, 0).unwrap();
            assert_eq!(fact.is_some(), n == SWAPS);
            let listed = kit.script_history(&script, 0).unwrap();
            assert_eq!(listed.len(), usize::from(n == SWAPS));
        }
        last = started.elapsed().as_secs_f64();
        println!("round {round}: {SWAPS} swaps, {size} transactions in the mempool: {last:.2} s");
    }
    assert!(last < 5.0, "a round takes {last} s");
}

/// Whatever else is in the block of a claim, x is read from it. A transaction with 100,001 witness items passes no
/// mempool, but consensus takes it, and whoever mines the block or pays for it can put it in.
#[test]
#[ignore = "needs bitcoind: scripts/swap-e2e.sh"]
fn a_claim_beside_the_largest_witnesses_shows_x() {
    let dir = tempfile::tempdir().unwrap();
    let node = Bitcoind::start(&binary().expect("bitcoind"), dir.path());
    node.call("createwallet", json!(["w"]));
    let mine_to = node.wallet_call("w", "getnewaddress", json!([]));
    let mine_to = mine_to.as_str().unwrap();
    node.mine_to(110, mine_to);
    let rpc = node.source(None);
    let x = [9u8; 32];
    let hash_lock = ltr_crypto::hash::sha256(&x).to_bytes();
    // Two items: anything, and x (`SHA256 <hash> EQUALVERIFY DROP TRUE`).
    let script = [vec![0xA8, 0x20], hash_lock.to_vec(), vec![0x88, 0x75, 0x51]].concat();
    let script_hash = ltr_crypto::hash::sha256(&script).to_bytes();
    let to_lock = [vec![0x00, 0x20], script_hash.to_vec()].concat();
    let anyone = ltr_swap::btc::address::from_script(&p2wsh(None), BtcNetwork::Regtest).unwrap();
    // (About a hundred thousand weight units, and nearly a whole block.)
    for items in [100_001usize, 3_900_000] {
        let txid = node.wallet_call("w", "sendtoaddress", json!([anyone, 1]));
        let txid = txid_from_hex(txid.as_str().unwrap()).unwrap();
        let fund = rpc.tx(&txid).unwrap().unwrap();
        let to_all = |o: &TxOut| o.script_pubkey == p2wsh(None);
        let vout = u32::try_from(fund.outputs.iter().position(to_all).unwrap()).unwrap();
        // The lock, and an output of witness version 2, which anybody can spend with any witness.
        let version_2 = [vec![0x52, 0x20], vec![7; 32]].concat();
        let both = spend(
            OutPoint { txid, vout },
            vec![
                pays(to_lock.clone(), 50_000_000),
                pays(version_2, 49_990_000),
            ],
        );
        let of = |vout: u32, witness: Vec<Vec<u8>>, value: u64| {
            let txid = both.txid();
            let mut tx = spend(OutPoint { txid, vout }, vec![pays(p2wsh(None), value)]);
            tx.inputs[0].witness = witness.into();
            tx
        };
        let claim = of(0, vec![vec![1; 71], x.to_vec(), script.clone()], 49_990_000);
        let large = of(1, vec![vec![]; items], 49_900_000);
        rpc.broadcast(&both).unwrap();
        node.mine_to(1, mine_to);
        let mined = json!([
            hex::encode(claim.serialize()),
            hex::encode(large.serialize())
        ]);
        node.call("generateblock", json!([mine_to, mined]));
        node.wait_for_index();
        let kit = BtcQuorum::own_node(node.source(None) as Arc<_>, BtcNetwork::Regtest);
        let lock = OutPoint {
            txid: both.txid(),
            vout: 0,
        };
        let shown = kit.find_preimage(&lock, &hash_lock).unwrap();
        assert_eq!(shown, Some(x), "{items} items");
        assert_eq!(kit.confirmations(&claim.txid()).unwrap(), Some(1));
        // The large one itself is read like any other.
        let read = rpc.tx(&large.txid()).unwrap().unwrap();
        assert_eq!(read.inputs[0].witness.len(), items);
    }
}
