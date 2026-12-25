//! A node with every index, its saved mempool and a wallet, upgraded after the height of the savings rules
//! ([CHAIN-8]): in the block at the height somebody took a savings output without a signature, and the money
//! was paid on twice, the second time by this wallet.

use std::time::Duration;

use ltr_consensus::testkit::{TestSlhKey, build_block, sign_p2pqh, spend};
use ltr_primitives::TxOut;

use super::*;
use crate::store::TxStatus;

const FEE: u64 = 20_000;

/// A node with a transaction index and a filter index, on `params`.
fn indexed(dir: &Path, params: &'static Params) -> Node {
    let mut config = NodeConfig::new(dir, NET);
    config.txindex = true;
    config.blockfilterindex = true;
    Node::open_private(config, params).unwrap()
}

/// Run both indexes to the tip; the node is then only read, or closed.
fn index_to_tip(node: &Node) {
    let tip = node.state().chain.tip().hash;
    let done = || {
        let filters = node.blockfilterindex().unwrap().best();
        node.txindex().unwrap().info(node).synced && filters.is_some_and(|(h, _)| h == tip)
    };
    std::thread::scope(|s| {
        s.spawn(|| node.run_txindex());
        s.spawn(|| node.run_blockfilterindex());
        for _ in 0..3_000 {
            if done() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        node.begin_shutdown();
    });
    assert!(done(), "the indexes reached the tip");
}

/// Mine one block with `txs`, also those no mempool takes.
fn mine_with(node: &Node, txs: Vec<Transaction>) {
    let (parent, height) = {
        let st = node.state();
        (st.chain.tip().header, st.chain.height() + 1)
    };
    let payee = TestKey::new(200).lock();
    let time = parent.time + 1;
    let block = build_block(
        node.params(),
        &parent,
        height,
        time,
        &payee,
        Amount::ZERO,
        txs,
    );
    node.submit_block(&block).unwrap();
    assert_eq!(node.state().chain.tip().hash, block.hash());
}

fn block_at(node: &Node, height: u32) -> Block {
    let st = node.state();
    let hash = st.chain.block_hash(height).unwrap();
    st.chain.read_block(&hash).unwrap().unwrap()
}

/// Output 0 of `from`, whose key is `key`, paid to `to` less the fee.
fn pay_on(node: &Node, from: &Transaction, key: &TestKey, to: &OutputLock) -> Transaction {
    let spent = from.outputs[0].clone();
    let out = TxOut {
        value: Amount::from_units(spent.value.units() - FEE),
        lock: to.clone(),
    };
    let mut tx = spend(&[OutPoint::new(from.txid(), 0)], vec![out]);
    if spent.lock == key.lock() {
        sign_p2pqh(&mut tx, 0, key, &[spent], node.params().genesis_hash);
    }
    tx
}

/// Pay one coin from exactly `coin` of `wallet`, sent to the node.
fn pay_from(node: &Node, wallet: &Mutex<Wallet>, coin: OutPoint) -> Transaction {
    let mut w = wallet.lock().unwrap();
    let to = Address::from_lock(&TestKey::new(9).lock(), NET).unwrap();
    let pay = [(to, Amount::from_units(COIN))];
    let mut f = w.create_pslt_with(&pay, 3, &only(coin)).unwrap();
    assert_eq!(w.sign_pslt(&mut f).unwrap(), 1);
    let tx = f.finalize().unwrap();
    node.submit_tx(tx.clone()).unwrap();
    w.record_sent(&tx).unwrap();
    tx
}

/// The coin of `wallet` in `tx`.
fn coin_in(wallet: &Mutex<Wallet>, tx: &Transaction) -> OutPoint {
    let utxos = wallet.lock().unwrap().utxos();
    let coin = utxos.iter().find(|u| u.outpoint.txid == tx.txid());
    coin.unwrap().outpoint
}

/// Sync, and offer the node what the wallet offers again, as the wallet service does. How many it took.
fn sync_and_offer(node: &Node, wallet: &Mutex<Wallet>) -> usize {
    sync(wallet, &Src(node)).unwrap();
    let due = wallet.lock().unwrap().take_payments_to_offer_again();
    let taken = due.iter().filter(|tx| {
        let taken = node.submit_tx((*tx).clone()).is_ok();
        wallet.lock().unwrap().offered_again(&tx.txid(), true);
        taken
    });
    taken.count()
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn a_late_upgrade_leaves_indexes_wallet_and_mempool_as_a_node_upgraded_in_time_has_them() {
    // covers: [CHAIN-8] [CHAIN-1] [POL-9] [P2P-20] [WAL-12]
    let (old, new) = (private_network(NET, None), private_network(NET, Some(A)));
    let dir = tempfile::tempdir().unwrap();
    let mine = wallet(&dir.path().join("wallet"), 21, old);
    let address = |w: &Mutex<Wallet>| w.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let (owner, thief) = (TestKey::new(5), TestKey::new(6));
    let savings = TestSlhKey::new(3).hybrid_lock(&TestKey::new(4));

    let node = indexed(&dir.path().join("node"), old);
    let generate = |node: &Node, blocks: u32, payee: &OutputLock| {
        node.generate(blocks, payee, 1_000_000).unwrap();
    };
    generate(&node, 2, &address(&mine).lock());
    generate(&node, 2, &owner.lock());
    generate(&node, A - 6, &TestKey::new(200).lock());
    let fund = pay_on(&node, &block_at(&node, 3).txs[0], &owner, &savings);
    mine_with(&node, vec![fund.clone()]);
    assert_eq!(node.state().chain.height(), A - 1);
    let below = node.state().chain.tip().hash;

    // At the height the savings output is taken without a signature. The thief pays this wallet, and the wallet
    // pays on. It also makes a payment that has nothing to do with it.
    let theft = pay_on(&node, &fund, &TestKey::new(4), &thief.lock());
    assert_eq!(theft.inputs[0].witness.items().len(), 0);
    mine_with(&node, vec![theft.clone()]);
    let received = pay_on(&node, &theft, &thief, &address(&mine).lock());
    mine_with(&node, vec![received.clone()]);
    sync(&mine, &Src(&node)).unwrap();
    let paid_on = pay_from(&node, &mine, coin_in(&mine, &received));
    generate(&node, 1, &TestKey::new(200).lock());
    sync(&mine, &Src(&node)).unwrap();
    let honest = pay_from(
        &node,
        &mine,
        OutPoint::new(block_at(&node, 1).txs[0].txid(), 0),
    );
    generate(&node, 1, &TestKey::new(200).lock());
    sync(&mine, &Src(&node)).unwrap();
    assert_eq!(node.state().chain.height(), A + 3);
    // In the mempool when it stops: a payment built on the stolen money, and one that is not.
    let built_on_it = pay_from(&node, &mine, coin_in(&mine, &paid_on));
    let other = pay_on(&node, &block_at(&node, 4).txs[0], &owner, &owner.lock());
    node.submit_tx(other.clone()).unwrap();
    assert_eq!(node.state().mempool.len(), 2);
    let left: Vec<Block> = (A..=A + 3).map(|h| block_at(&node, h)).collect();
    index_to_tip(&node);
    let index = node.txindex().unwrap();
    assert_eq!(index.lookup(&theft.txid()).unwrap(), Some(left[0].hash()));
    node.shutdown().unwrap();
    drop(node);

    // The release with the height: the chain ends below the theft, and so does the saved mempool.
    let node = indexed(&dir.path().join("node"), new);
    mine.lock().unwrap().use_params(new);
    assert_eq!(node.state().chain.tip().hash, below);
    let held: Vec<Txid> = Src(&node).mempool_txids().unwrap();
    assert_eq!(held, [other.txid()]);
    let status = |tx: &Transaction| {
        let w = mine.lock().unwrap();
        w.transaction(&tx.txid()).unwrap().status
    };
    // What was received from the thief is offered once with the payment made from it, and refused.
    assert_eq!(sync_and_offer(&node, &mine), 0);
    assert_eq!(status(&built_on_it), TxStatus::Dropped);
    assert_eq!(sync_and_offer(&node, &mine), 0);
    for tx in [&received, &paid_on, &built_on_it] {
        assert_eq!(status(tx), TxStatus::Dropped);
    }
    assert_eq!(
        status(&honest),
        TxStatus::Pending,
        "waits for its lock time"
    );
    // The abandoned blocks are offered to the mempool with the next one: nothing of the theft gets in.
    generate(&node, 1, &TestKey::new(201).lock());
    assert!(node.state().mempool.is_empty(), "the other one is mined");
    generate(&node, 2, &TestKey::new(201).lock());
    assert_eq!(u64::from(node.state().chain.height()), honest.lock_time);
    assert_eq!(sync_and_offer(&node, &mine), 1);
    generate(&node, 2, &TestKey::new(201).lock());
    assert_eq!(sync_and_offer(&node, &mine), 0);
    assert!(matches!(status(&honest), TxStatus::Confirmed { .. }));
    assert!(node.state().mempool.is_empty());

    // A node that had the release from the start, given the same blocks.
    let fresh = indexed(&dir.path().join("fresh"), new);
    let height = node.state().chain.height();
    let blocks: Vec<Block> = (0..=height).map(|h| block_at(&node, h)).collect();
    for b in &blocks[1..] {
        fresh.submit_block(b).unwrap();
    }
    index_to_tip(&node);
    index_to_tip(&fresh);
    assert_eq!(
        node.state().chain.utxo_set_info().unwrap(),
        fresh.state().chain.utxo_set_info().unwrap()
    );
    let find = |n: &Node, tx: &Transaction| n.txindex().unwrap().lookup(&tx.txid()).unwrap();
    for b in blocks.iter().chain(&left) {
        for tx in &b.txs {
            assert_eq!(find(&node, tx), find(&fresh, tx), "{}", tx.txid());
        }
    }
    assert_eq!(find(&node, &theft), None);
    let filter = |n: &Node, b: &Block| n.blockfilterindex().unwrap().get(&b.hash()).unwrap();
    for (height, b) in blocks.iter().enumerate() {
        let wanted = filter(&fresh, b);
        assert!(wanted.is_some(), "height {height}");
        assert_eq!(filter(&node, b), wanted, "height {height}");
    }
    // And a wallet restored from the same words there.
    let restored = wallet(&dir.path().join("restored"), 21, new);
    sync(&restored, &Src(&fresh)).unwrap();
    let coins = |w: &Mutex<Wallet>| {
        let w = w.lock().unwrap();
        let mut coins: Vec<OutPoint> = w.utxos().iter().map(|u| u.outpoint).collect();
        coins.sort_unstable_by_key(|c| (c.txid, c.vout));
        (w.balances(), coins)
    };
    assert_eq!(coins(&mine), coins(&restored));
}
