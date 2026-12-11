//! The everyday features of the wallet core against a real (in-process) node: sending everything,
//! cancelling a pending payment, searching the history, listing past recipients.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::too_many_lines // one scenario, read top to bottom
)]

use std::path::Path;
use std::sync::Mutex;

use ltr_consensus::testkit::TestKey;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Amount, BlockHash, COIN, Network, Transaction, Txid};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{
    ChainSource, CoinControl, Direction, HistoryFilter, KeyChain, LabelRef, Mnemonic, OutputRole,
    SpendOptions, TxStatus, Wallet, WalletOptions, sync,
};

const NET: Network = Network::Regtest;
const PW: &str = "test password";

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

struct Src<'a>(&'a Node);

impl ChainSource for Src<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.0.state().chain.height())
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Ok(self.0.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        self.0
            .state()
            .chain
            .read_block(hash)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing".into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(self
            .0
            .state()
            .mempool
            .entries()
            .iter()
            .map(|e| e.txid)
            .collect())
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok(self.0.state().mempool.get(txid).map(|e| (*e.tx).clone()))
    }
}

fn node(dir: &Path) -> Node {
    Node::open(NodeConfig::new(dir.join("node"), NET)).unwrap()
}

fn hd(dir: &Path, name: &str, seed: u8) -> Mutex<Wallet> {
    let m = Mnemonic::from_entropy(&[seed; 32]);
    Mutex::new(Wallet::create(&dir.join(name), NET, PW, &m, "", 0, opts()).unwrap())
}

fn sync_ok(w: &Mutex<Wallet>, n: &Node) {
    sync(w, &Src(n)).unwrap();
}

fn other() -> Address {
    Address::from_lock(&TestKey::new(200).lock(), NET).unwrap()
}

/// Sign, finalize, submit and record a PSLT made by `g`.
fn sign_and_send(g: &mut Wallet, n: &Node, mut f: ltr_wallet::Pslt) -> Transaction {
    assert_eq!(g.sign_pslt(&mut f).unwrap(), f.tx.inputs.len());
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

/// A funded wallet: 110 blocks to it, ten of its coins mature.
fn funded(dir: &Path, n: &Node, seed: u8) -> Mutex<Wallet> {
    let a = hd(dir, "a", seed);
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(110, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, n);
    a
}

#[test]
fn send_everything_takes_the_fee_from_the_amount() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 1);
    let mut g = a.lock().unwrap();
    let before = g.balances().confirmed;
    assert!(before.units() > 0);

    let f = g
        .create_sendall_pslt_with(&other(), 3, &SpendOptions::default())
        .unwrap();
    assert_eq!(f.tx.outputs.len(), 1, "one payment, no change");
    assert_eq!(f.roles, vec![OutputRole::Payment]);
    let fee = f.fee().unwrap().units();
    assert_eq!(f.tx.outputs[0].value.units() + fee, before.units());
    assert!(fee >= 3 * f.signed_weight().div_ceil(4), "pays the rate");
    assert!(
        fee < 3 * f.signed_weight().div_ceil(4) + 3,
        "and no more than the rate needs: {fee}"
    );

    let tx = sign_and_send(&mut g, &n, f);
    assert_eq!(tx.outputs.len(), 1);
    // Nothing is left to spend: the fee came out of the amount, not out of change.
    assert_eq!(g.balances().confirmed, Amount::ZERO);
    assert!(
        g.create_sendall_pslt_with(&other(), 3, &SpendOptions::default())
            .is_err()
    );
}

#[test]
fn send_everything_leaves_frozen_coins_and_honours_chosen_coins() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 2);
    let mut g = a.lock().unwrap();
    let coins = g.utxos();
    assert!(coins.len() > 3);
    let spendable: Vec<_> = coins.iter().filter(|u| u.spendable).collect();
    let frozen = spendable[0].outpoint;
    g.set_frozen(&[frozen], true).unwrap();
    let f = g
        .create_sendall_pslt_with(&other(), 2, &SpendOptions::default())
        .unwrap();
    assert!(f.tx.inputs.iter().all(|i| i.prevout != frozen));
    assert_eq!(f.tx.inputs.len(), spendable.len() - 1);

    // Only the chosen coin.
    let one = spendable[1].outpoint;
    let opts = SpendOptions {
        coins: CoinControl {
            inputs: vec![one],
            spend_only: true,
        },
        ..SpendOptions::default()
    };
    let f = g.create_sendall_pslt_with(&other(), 2, &opts).unwrap();
    assert_eq!(f.tx.inputs.len(), 1);
    assert_eq!(f.tx.inputs[0].prevout, one);
    assert_eq!(
        f.tx.outputs[0].value.units() + f.fee().unwrap().units(),
        spendable[1].output.value.units()
    );
}

#[test]
fn send_everything_refuses_coins_that_do_not_cover_the_fee() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 3);
    let b = hd(dir.path(), "b", 4);
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    // A coin worth 6,000 units: more than the dust limit, far less than the fee of spending it.
    {
        let mut g = a.lock().unwrap();
        let f = g
            .create_pslt(&[(b_addr, Amount::from_units(6_000))], 1)
            .unwrap();
        sign_and_send(&mut g, &n, f);
    }
    n.generate(1, &other().lock(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    let mut g = b.lock().unwrap();
    assert_eq!(g.balances().confirmed, Amount::from_units(6_000));
    let err = g
        .create_sendall_pslt_with(&other(), 10, &SpendOptions::default())
        .unwrap_err();
    assert!(
        err.to_string().contains("not enough to pay the fee"),
        "{err}"
    );
}

#[test]
fn a_pending_payment_is_cancelled_by_a_payment_to_yourself() {
    // covers: [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 5);
    let mut g = a.lock().unwrap();
    let old = {
        let f = g
            .create_pslt(&[(other(), Amount::from_units(10 * COIN))], 1)
            .unwrap();
        sign_and_send(&mut g, &n, f)
    };
    let old_fee = g
        .history()
        .into_iter()
        .find(|s| s.txid == old.txid())
        .and_then(|s| s.fee)
        .unwrap()
        .units();

    // Not above the current rate: refused.
    let err = g.create_cancel_pslt_with(&old.txid(), 1, None).unwrap_err();
    assert!(
        err.to_string().contains("above the payment's current"),
        "{err}"
    );

    let f = g
        .create_cancel_pslt_with(&old.txid(), 5, Some(ltr_wallet::FeeLimits::default()))
        .unwrap();
    assert_eq!(f.tx.outputs.len(), 1, "one output, to this wallet");
    assert!(g.is_mine(&f.tx.outputs[0].lock));
    assert!(f.tx.outputs.iter().all(|o| o.lock != other().lock()));
    let new_fee = f.fee().unwrap().units();
    assert!(
        new_fee >= old_fee + f.signed_weight().div_ceil(4),
        "[POL-6] (b)"
    );
    let replacement = sign_and_send(&mut g, &n, f);

    let prevouts = |t: &Transaction| {
        let mut v: Vec<_> = t.inputs.iter().map(|i| i.prevout).collect();
        v.sort();
        v
    };
    assert_eq!(prevouts(&replacement), prevouts(&old));
    {
        let state = n.state();
        assert!(state.mempool.get(&replacement.txid()).is_some());
        assert!(state.mempool.get(&old.txid()).is_none());
    }
    assert_eq!(
        g.transaction(&old.txid()).unwrap().status,
        TxStatus::Dropped
    );
    // Nothing was paid out but the fee.
    drop(g);
    n.generate(1, &other().lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let g = a.lock().unwrap();
    assert!(
        g.past_recipients().is_empty(),
        "the cancelled payment paid nobody"
    );
    let s = g
        .history()
        .into_iter()
        .find(|s| s.txid == replacement.txid())
        .unwrap();
    assert_eq!(s.sent.units() - s.received.units(), new_fee);
}

#[test]
fn only_a_pending_payment_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 6);
    let mut g = a.lock().unwrap();
    let f = g
        .create_pslt(&[(other(), Amount::from_units(COIN))], 1)
        .unwrap();
    let tx = sign_and_send(&mut g, &n, f);
    drop(g);
    n.generate(1, &other().lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let err = a
        .lock()
        .unwrap()
        .create_cancel_pslt_with(&tx.txid(), 9, None)
        .unwrap_err();
    assert!(err.to_string().contains("only a pending payment"), "{err}");
}

#[test]
fn history_is_searched_and_filtered() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 7);
    let mut g = a.lock().unwrap();
    let small = {
        let f = g
            .create_pslt(&[(other(), Amount::from_units(2 * COIN))], 1)
            .unwrap();
        sign_and_send(&mut g, &n, f)
    };
    let big = {
        let to = Address::from_lock(&TestKey::new(201).lock(), NET).unwrap();
        let f = g
            .create_pslt(&[(to, Amount::from_units(7 * COIN))], 1)
            .unwrap();
        sign_and_send(&mut g, &n, f)
    };
    g.set_label_of(LabelRef::Tx(big.txid()), "Rent for December")
        .unwrap();
    g.set_label_of(LabelRef::Addr(other()), "Alice").unwrap();
    let all = g.history().len();
    let none = HistoryFilter::default();
    assert!(none.is_empty());
    assert_eq!(g.history_filtered(&none).len(), all);

    let ids = |f: &HistoryFilter| -> Vec<Txid> {
        g.history_filtered(f).into_iter().map(|s| s.txid).collect()
    };
    // Text: a transaction label (any case), an address label, a txid prefix, an address.
    let q = |t: &str| HistoryFilter {
        query: Some(t.into()),
        ..HistoryFilter::default()
    };
    assert_eq!(ids(&q("rent for")), vec![big.txid()]);
    assert_eq!(ids(&q("ALICE")), vec![small.txid()]);
    assert_eq!(ids(&q(&small.txid().to_string()[..10])), vec![small.txid()]);
    assert_eq!(ids(&q(&other().to_string())), vec![small.txid()]);
    assert!(ids(&q("no such thing")).is_empty());
    assert_eq!(
        g.history_filtered(&q("   ")).len(),
        all,
        "blank text filters nothing"
    );

    // Direction: the two payments out, the mined coins in.
    let out = HistoryFilter {
        direction: Some(Direction::Out),
        ..HistoryFilter::default()
    };
    let mut got = ids(&out);
    got.sort();
    let mut want = vec![small.txid(), big.txid()];
    want.sort();
    assert_eq!(got, want);
    let inn = HistoryFilter {
        direction: Some(Direction::In),
        ..HistoryFilter::default()
    };
    assert_eq!(g.history_filtered(&inn).len(), all - 2);

    // Amount: the change to the balance, fee included.
    let at_least_five = HistoryFilter {
        direction: Some(Direction::Out),
        min: Some(Amount::from_units(5 * COIN)),
        ..HistoryFilter::default()
    };
    assert_eq!(ids(&at_least_five), vec![big.txid()]);
    let at_most_three = HistoryFilter {
        direction: Some(Direction::Out),
        max: Some(Amount::from_units(3 * COIN)),
        ..HistoryFilter::default()
    };
    assert_eq!(ids(&at_most_three), vec![small.txid()]);

    // Dates: first seen at or after / before.
    let t = g
        .history()
        .into_iter()
        .find(|s| s.txid == big.txid())
        .unwrap()
        .time;
    let after = HistoryFilter {
        since: Some(t + 1_000_000),
        ..HistoryFilter::default()
    };
    assert!(ids(&after).is_empty());
    let before = HistoryFilter {
        until: Some(t + 1_000_000),
        ..HistoryFilter::default()
    };
    assert_eq!(ids(&before).len(), all);
    // since after until: nothing, never an error.
    let backwards = HistoryFilter {
        since: Some(10),
        until: Some(5),
        ..HistoryFilter::default()
    };
    assert!(ids(&backwards).is_empty());

    // Past recipients: both payees, never this wallet's own addresses.
    let mut past = g.past_recipients();
    past.sort();
    let mut payees = vec![
        other().to_string(),
        Address::from_lock(&TestKey::new(201).lock(), NET)
            .unwrap()
            .to_string(),
    ];
    payees.sort();
    assert_eq!(past, payees);
    assert_eq!(g.tx_label(&big.txid()), Some("Rent for December"));
    assert!(Direction::parse("sideways").is_err());
}

#[test]
fn a_dropped_payment_is_not_a_past_recipient() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, 8);
    let mut g = a.lock().unwrap();
    let f = g
        .create_pslt(&[(other(), Amount::from_units(COIN))], 1)
        .unwrap();
    let old = sign_and_send(&mut g, &n, f);
    assert_eq!(g.past_recipients(), vec![other().to_string()]);
    let c = g.create_cancel_pslt_with(&old.txid(), 4, None).unwrap();
    sign_and_send(&mut g, &n, c);
    assert!(g.past_recipients().is_empty());
}
