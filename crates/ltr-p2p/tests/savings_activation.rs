//! Old and new nodes together across the height that activates savings outputs (versions 0x03 and 0x04),
//! on a private test network over real loopback sockets: what each relays, how a block with savings
//! outputs reaches an old node, and what happens when one spends such an output without its keys.
//!
//! An "old node" is this node with no activation height, as every release so far on main and the
//! testnet. The released programs themselves cannot take part: on regtest they activate savings outputs
//! at genesis, and on the other networks nobody can set a height.

#![cfg(feature = "node")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_consensus::testkit::{
    TestKey, TestSlhKey, build_block, private_network, sign_p2hyb, sign_p2pqh, sign_p2slh, spend,
};
use ltr_mempool::MempoolError;
use ltr_node::{Node, NodeConfig};
use ltr_p2p::{AddNode, P2p, P2pConfig};
use ltr_primitives::lock::VERSION_P2SLH;
use ltr_primitives::{
    Amount, Block, BlockHash, COIN, Encode, Network, OutPoint, OutputLock, Transaction, TxOut,
};
use tokio::runtime::Handle;

/// The activation height of the new nodes.
const A: u32 = 110;
const FEE: u64 = 20_000;

struct TestNode {
    node: Arc<Node>,
    p2p: Arc<P2p>,
    ip: IpAddr,
    dir: Arc<tempfile::TempDir>,
}

impl TestNode {
    /// A node on 127.0.0.`last` that activates savings outputs at `savings_from` (`None`: an old one).
    /// `last` is at most 21: a Mac has only the addresses that check.yml's macOS job adds.
    fn start(last: u8, savings_from: Option<u32>) -> Self {
        Self::start_in(Arc::new(tempfile::tempdir().unwrap()), last, savings_from)
    }

    /// [`Self::start`] on a data directory that may hold a chain.
    fn start_in(dir: Arc<tempfile::TempDir>, last: u8, savings_from: Option<u32>) -> Self {
        let mut nc = NodeConfig::new(dir.path(), Network::Regtest);
        nc.persist_mempool = false;
        let params = private_network(Network::Regtest, savings_from);
        let node = Arc::new(Node::open_private(nc, params).unwrap());
        let ip = IpAddr::from([127, 0, 0, last]);
        let config = P2pConfig {
            listen: Some(SocketAddr::from((ip, 0))),
            max_outbound: 0,
            max_block_relay: 0,
            ..P2pConfig::default()
        };
        let p2p = P2p::start(Arc::clone(&node), config, &Handle::current()).unwrap();
        Self { node, p2p, ip, dir }
    }

    /// Stop this node and start it again at 127.0.0.`last`, as a release with `savings_from`.
    async fn restart(self, last: u8, savings_from: Option<u32>) -> Self {
        let (node, dir) = (Arc::clone(&self.node), Arc::clone(&self.dir));
        drop(self);
        wait_for("the node stopped", || Arc::strong_count(&node) == 1).await;
        drop(node);
        Self::start_in(dir, last, savings_from)
    }

    fn connect(&self, to: &Self) {
        let addr = to.p2p.local_addr().unwrap();
        self.p2p.add_node(addr, AddNode::Add).unwrap().unwrap();
    }

    /// Mine to `height` from the mempool.
    fn mine_to(&self, height: u32) {
        let n = height - self.tip().0;
        let payee = TestKey::new(1).lock();
        self.node.generate(n, &payee, 1_000_000).unwrap();
    }

    /// Mine one block with exactly `txs`, whatever this node's mempool thinks of them.
    fn mine_with(&self, txs: Vec<Transaction>) -> Block {
        let (parent, height) = {
            let st = self.node.state();
            (st.chain.tip().header, st.chain.height() + 1)
        };
        let time = parent.time + 1;
        let payee = TestKey::new(1).lock();
        let params = self.node.params();
        let b = build_block(params, &parent, height, time, &payee, Amount::ZERO, txs);
        self.node.submit_block(&b).unwrap();
        assert_eq!(self.tip(), (height, b.hash()));
        b
    }

    fn tip(&self) -> (u32, BlockHash) {
        let st = self.node.state();
        (st.chain.height(), st.chain.tip().hash)
    }

    fn holds(&self, tx: &Transaction) -> bool {
        self.node.state().mempool.get(&tx.txid()).is_some()
    }

    fn has_coin(&self, op: &OutPoint) -> bool {
        self.node.state().chain.coin(op).unwrap().is_some()
    }

    /// The coinbase of block `height`, paid to `TestKey(1)`, spent to `lock` (`COIN`) and change.
    fn pay(&self, height: u32, lock: OutputLock) -> Transaction {
        let st = self.node.state();
        let hash = st.chain.block_hash(height).unwrap();
        let cb = st.chain.read_block(&hash).unwrap().unwrap().txs[0].clone();
        let key = TestKey::new(1);
        let paid = TxOut {
            value: Amount::from_units(COIN),
            lock,
        };
        let change = key.out(cb.outputs[0].value.units() - COIN - FEE);
        let mut tx = spend(&[OutPoint::new(cb.txid(), 0)], vec![paid, change]);
        let genesis = st.chain.params().genesis_hash;
        sign_p2pqh(&mut tx, 0, &key, &cb.outputs, genesis);
        tx
    }

    /// Every peer is connected and has no score, and nobody is banned.
    fn is_content(&self, peers: usize) {
        let p = self.p2p.peers().unwrap();
        assert_eq!(p.len(), peers);
        for p in p {
            assert_eq!(p.score, 0, "{} scored {}", self.ip, p.addr);
        }
        assert_eq!(self.p2p.banned().unwrap(), []);
    }

    /// Bytes this node has received from its peers.
    fn received(&self) -> u64 {
        self.p2p.peers().unwrap().iter().map(|p| p.bytes_recv).sum()
    }
}

impl Drop for TestNode {
    fn drop(&mut self) {
        self.p2p.shutdown();
    }
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The two savings locks and a spend of output 0 of `fund`, which pays one of them.
struct Savings {
    ml: TestKey,
    slh: TestSlhKey,
}

impl Savings {
    fn new() -> Self {
        Self {
            ml: TestKey::new(2),
            slh: TestSlhKey::new(3),
        }
    }

    fn p2slh(&self) -> OutputLock {
        self.slh.lock()
    }

    fn hybrid(&self) -> OutputLock {
        self.slh.hybrid_lock(&self.ml)
    }

    /// The spend with an empty witness.
    fn take(fund: &Transaction) -> Transaction {
        let out = vec![TestKey::new(9).out(COIN - FEE)];
        spend(&[OutPoint::new(fund.txid(), 0)], out)
    }

    /// The spend signed with the output's keys.
    fn signed(&self, n: &TestNode, fund: &Transaction) -> Transaction {
        let mut tx = Self::take(fund);
        let genesis = n.node.params().genesis_hash;
        let spent = &fund.outputs[..1];
        if spent[0].lock.version == VERSION_P2SLH {
            sign_p2slh(&mut tx, 0, &self.slh, spent, genesis);
        } else {
            sign_p2hyb(&mut tx, 0, &self.ml, &self.slh, spent, genesis);
        }
        tx
    }
}

fn nonstandard(n: &TestNode, tx: &Transaction) {
    let r = n.node.submit_tx(tx.clone());
    assert!(
        matches!(&r, Err(MempoolError::Policy { rule: "POL-2", .. })),
        "{r:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_and_new_nodes_follow_one_chain_across_the_height_each_relaying_by_its_own_rules() {
    // covers: [LOCK-5] [LOCK-6] [LOCK-7] [POL-2] [P2P-7] [P2P-10] [P2P-17]
    let (a, b, old) = (
        TestNode::start(4, Some(A)),
        TestNode::start(5, Some(A)),
        TestNode::start(6, None),
    );
    a.mine_to(105);
    b.connect(&a);
    old.connect(&a);
    let level = || b.tip() == a.tip() && old.tip() == a.tip();
    wait_for("the first sync", level).await;

    // Below the height a savings output is made only by a miner on purpose: nobody relays one.
    let keys = Savings::new();
    let fund = [a.pay(1, keys.p2slh()), a.pay(2, keys.hybrid())];
    for n in [&a, &b, &old] {
        nonstandard(n, &fund[0]);
    }
    a.mine_with(fund.to_vec());
    wait_for("the block that makes savings outputs", level).await;
    a.mine_to(A - 2);
    wait_for("the block at A − 2", level).await;
    let spends = [keys.signed(&a, &fund[0]), keys.signed(&a, &fund[1])];
    for n in [&a, &b, &old] {
        nonstandard(n, &spends[0]);
    }

    // The next block is the one at the height: new nodes take and relay savings transactions.
    a.mine_to(A - 1);
    wait_for("the block at A − 1", level).await;
    a.node.submit_tx(spends[0].clone()).unwrap();
    wait_for("the spend at the new node", || b.holds(&spends[0])).await;
    // The old one was offered it first, before these payments, and holds only them.
    let ordinary = [3, 4, 5].map(|h| a.pay(h, TestKey::new(7).lock()));
    for tx in &ordinary {
        a.node.submit_tx(tx.clone()).unwrap();
    }
    for n in [&b, &old] {
        wait_for("the payments", || ordinary.iter().all(|t| n.holds(t))).await;
    }
    assert!(!old.holds(&spends[0]));
    nonstandard(&old, &spends[0]);
    a.is_content(2);
    old.is_content(1);

    // The block at the height, with the spend: the old node lacks that transaction and asks for it
    // alone ([P2P-17]), so it receives less than half of the block.
    let before = old.received();
    a.mine_to(A);
    wait_for("the block at A", level).await;
    let block = {
        let st = a.node.state();
        st.chain.read_block(&st.chain.tip().hash).unwrap().unwrap()
    };
    assert_eq!(block.txs.len(), 5);
    assert!(block.txs.contains(&spends[0]));
    let (got, size) = (old.received() - before, block.encode().len() as u64);
    assert!(got * 2 < size, "{got} bytes for a {size}-byte block");

    // A new savings output and a hybrid spend; then the old node mines a block the new ones take.
    let more = a.pay(6, keys.hybrid());
    for tx in [&spends[1], &more] {
        a.node.submit_tx(tx.clone()).unwrap();
        wait_for("it at the new node", || b.holds(tx)).await;
    }
    a.mine_to(A + 1);
    wait_for("the block at A + 1", level).await;
    assert!(old.has_coin(&OutPoint::new(more.txid(), 0)));
    old.mine_to(A + 2);
    wait_for("the old node's block", level).await;
    assert_eq!(a.tip().0, A + 2);
    a.is_content(2);
    b.is_content(1);
    old.is_content(1);
}

/// Two new nodes, `a` and `b`, at the block below the height, an old one alone with a block at the height
/// that takes a savings output with an empty witness, and that output. `a`, which was handed the block,
/// refuses the old node's address; `b` never saw it. The nodes are at 127.0.0.`first` and the next two.
async fn after_a_theft(first: u8) -> (TestNode, TestNode, TestNode, OutPoint) {
    let (a, b, old) = (
        TestNode::start(first, Some(A)),
        TestNode::start(first + 1, Some(A)),
        TestNode::start(first + 2, None),
    );
    a.mine_to(105);
    let fund = a.pay(1, Savings::new().hybrid());
    let coin = OutPoint::new(fund.txid(), 0);
    a.mine_with(vec![fund.clone()]);
    a.mine_to(A - 1);
    a.connect(&old);
    b.connect(&a);
    wait_for("the sync", || old.tip() == a.tip() && b.tip() == a.tip()).await;
    let below = a.tip();

    // A miner hands the old node the block: valid to it ([LOCK-5]), refused by the new node it reaches,
    // which disconnects the old one and refuses its address for a day.
    old.mine_with(vec![Savings::take(&fund)]);
    assert!(!old.has_coin(&coin), "taken, on the old node's chain");
    wait_for("the old node's address refused", || {
        a.p2p.banned().unwrap().iter().any(|(ip, _)| *ip == old.ip)
    })
    .await;
    wait_for("the old node disconnected", || {
        old.p2p.peers().unwrap().is_empty()
    })
    .await;
    assert_eq!((a.tip(), b.tip()), (below, below));
    assert!(a.has_coin(&coin) && b.has_coin(&coin));
    (a, b, old, coin)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_node_follows_a_theft_until_the_new_nodes_chain_has_more_work() {
    // covers: [LOCK-5] [LOCK-7] [P2P-10] [CHAIN-1]
    let (a, b, old, coin) = after_a_theft(14).await;
    let theft = old.tip();

    // The new nodes go on; the old one, alone with its chain, learns of theirs from a node that never
    // saw the block, and follows it once it has more work. The coin is back.
    a.mine_to(A + 1);
    wait_for("the new nodes' chain", || b.tip() == a.tip()).await;
    assert_eq!(old.tip(), theft);
    old.connect(&b);
    wait_for("the old node on the new nodes' chain", || {
        old.tip() == a.tip()
    })
    .await;
    assert!(old.has_coin(&coin));
    assert_eq!(b.p2p.banned().unwrap(), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_node_upgraded_after_the_theft_leaves_it_at_its_start_and_joins_the_new_nodes() {
    // covers: [CHAIN-8] [LOCK-7] [P2P-10]
    let (a, b, old, coin) = after_a_theft(18).await;
    old.mine_to(A + 3);

    // Restarted as a new release, with no peer: it is back at the block below, and the coin with it.
    let late = old.restart(21, Some(A)).await;
    assert_eq!(late.tip(), a.tip());
    assert!(late.has_coin(&coin));

    // It follows the new nodes though their chain has less work than the one it left, and neither
    // scores the other: it no longer offers that block.
    a.mine_to(A + 1);
    late.connect(&a);
    late.connect(&b);
    let level = || late.tip() == a.tip() && b.tip() == a.tip();
    wait_for("the new nodes' chain", level).await;
    late.mine_to(A + 2);
    wait_for("the upgraded node's block", level).await;
    assert_eq!(a.tip().0, A + 2);
    late.is_content(2);
    b.is_content(2);
    let peers = a.p2p.peers().unwrap();
    assert!(peers.len() == 2 && peers.iter().all(|p| p.score == 0));
}
