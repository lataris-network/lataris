//! Nodes talking over real loopback sockets, and a hand-driven "raw" peer that breaks the
//! protocol on purpose. The raw peer binds 127.0.0.2 or 127.0.0.3, so discouraging it never
//! touches the honest nodes on 127.0.0.1.

#![cfg(feature = "node")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_node::{Node, NodeConfig};
use ltr_p2p::wire::{Inv, InvKind, Message, PROTOCOL_VERSION, Version, frame, read_frame};
use ltr_p2p::{AddNode, P2p, P2pConfig, Timing};
use ltr_primitives::{Amount, Block, Network, OutPoint, Transaction, TxOut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::runtime::Handle;

const MAGIC: [u8; 4] = Network::Regtest.magic();

struct TestNode {
    node: Arc<Node>,
    p2p: Arc<P2p>,
    _dir: tempfile::TempDir,
}

impl TestNode {
    fn start(edit: impl FnOnce(&mut P2pConfig)) -> Self {
        Self::start_with(|_| {}, edit)
    }

    fn start_with(
        node_edit: impl FnOnce(&mut NodeConfig),
        edit: impl FnOnce(&mut P2pConfig),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut nc = NodeConfig::new(dir.path(), Network::Regtest);
        nc.persist_mempool = false;
        node_edit(&mut nc);
        let node = Arc::new(Node::open(nc).unwrap());
        let mut config = P2pConfig {
            listen: Some("127.0.0.1:0".parse().unwrap()),
            ..P2pConfig::default()
        };
        edit(&mut config);
        let p2p = P2p::start(Arc::clone(&node), config, &Handle::current()).unwrap();
        Self {
            node,
            p2p,
            _dir: dir,
        }
    }

    fn addr(&self) -> SocketAddr {
        self.p2p.local_addr().unwrap()
    }

    fn mine(&self, n: u32) {
        self.node
            .generate(n, &TestKey::new(1).lock(), 1_000_000)
            .unwrap();
    }

    fn tip(&self) -> (u32, ltr_primitives::BlockHash) {
        let st = self.node.state();
        (st.chain.height(), st.chain.tip().hash)
    }

    fn connect(&self, other: &Self) {
        self.p2p
            .add_node(other.addr(), AddNode::Add)
            .unwrap()
            .unwrap();
    }
}

impl Drop for TestNode {
    fn drop(&mut self) {
        self.p2p.shutdown();
    }
}

/// A node that mines or syncs thousands of blocks: its UTXO set goes to disk every 1,000 blocks, not
/// after each. Every write waits for the disk to confirm it, which costs milliseconds on a CI
/// runner's Windows disk, and a test of several thousand blocks spent minutes on it. What the test
/// is about (the headers, the blocks a peer is asked for) does not depend on it.
fn bulk_node() -> TestNode {
    TestNode::start_with(|nc| nc.chain.flush_every_blocks = 1_000, |_| {})
}

async fn wait_for(what: &str, secs: u64, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A peer driven by hand.
struct Raw {
    stream: TcpStream,
}

impl Raw {
    async fn connect(from: [u8; 4], to: SocketAddr) -> Self {
        let s = TcpSocket::new_v4().unwrap();
        s.bind(SocketAddr::from((from, 0))).unwrap();
        Self {
            stream: s.connect(to).await.unwrap(),
        }
    }

    async fn send(&mut self, m: &Message) {
        let _ = self.stream.write_all(&frame(MAGIC, m)).await;
    }

    /// The next message, or `None` if the connection closed or nothing came in `secs`.
    async fn recv(&mut self, secs: u64) -> Option<Message> {
        loop {
            let r = tokio::time::timeout(
                Duration::from_secs(secs),
                read_frame(&mut self.stream, MAGIC),
            )
            .await
            .ok()?
            .ok()?;
            if let Ok(Some(m)) = r.message {
                return Some(m);
            }
        }
    }

    /// Read until `pick` returns something; panics if the connection closes first, or if nothing comes for
    /// so long that no slow disk explains it.
    async fn expect<T>(&mut self, what: &str, mut pick: impl FnMut(Message) -> Option<T>) -> T {
        loop {
            let m = self
                .recv(60)
                .await
                .unwrap_or_else(|| panic!("closed before {what}"));
            if let Some(t) = pick(m) {
                return t;
            }
        }
    }

    /// True if the node closes the connection within `secs` (messages before that are
    /// skipped).
    async fn closed_within(&mut self, secs: u64) -> bool {
        // Raw bytes, not frames: a timeout must not leave a frame half read.
        let end = Instant::now() + Duration::from_secs(secs);
        let mut buf = [0u8; 4096];
        while Instant::now() < end {
            if let Ok(r) =
                tokio::time::timeout(Duration::from_millis(200), self.stream.read(&mut buf)).await
                && r.map_or(true, |n| n == 0)
            {
                return true;
            }
        }
        false
    }

    fn version(nonce: u64) -> Message {
        Message::Version(Version {
            protocol: PROTOCOL_VERSION,
            services: 1,
            time: ltr_node::now(),
            receiver: SocketAddr::from(([127, 0, 0, 1], 1)),
            listen_port: 0,
            nonce,
            user_agent: "/raw-test/".into(),
            start_height: 0,
            relay: true,
        })
    }

    /// The handshake, asking for `addrnet` ([P2P-22]).
    async fn handshake_addrnet(&mut self) {
        self.send(&Self::version(0xDEAD_BEEF)).await;
        let mut got = (false, false);
        while got != (true, true) {
            match self.recv(10).await.expect("handshake") {
                Message::Version(_) => got.0 = true,
                Message::Verack => got.1 = true,
                _ => {}
            }
        }
        self.send(&Message::SendAddrV2).await;
        self.send(&Message::Verack).await;
    }

    async fn handshake(&mut self) {
        self.send(&Self::version(0xDEAD_BEEF)).await;
        let mut got = (false, false);
        while got != (true, true) {
            match self.recv(10).await.expect("handshake") {
                Message::Version(_) => got.0 = true,
                Message::Verack => got.1 = true,
                _ => {}
            }
        }
        self.send(&Message::Verack).await;
    }
}

fn score_of(n: &TestNode, ip: [u8; 4]) -> Option<u32> {
    let ip = std::net::IpAddr::from(ip);
    n.p2p
        .peers()
        .unwrap()
        .into_iter()
        .find(|p| p.addr.ip() == ip)
        .map(|p| p.score)
}

/// A signed spend of the height-`h` coinbase (paid to `TestKey(1)`) to the outputs `outs`
/// makes from the coinbase value.
fn spend_coinbase(
    n: &TestNode,
    h: u32,
    outs: impl FnOnce(u64) -> Vec<TxOut>,
) -> (Transaction, TxOut) {
    let st = n.node.state();
    let hash = st.chain.block_hash(h).unwrap();
    let cb = st.chain.read_block(&hash).unwrap().unwrap().txs[0].clone();
    let prev = cb.outputs[0].clone();
    let mut tx = spend(
        &[OutPoint {
            txid: cb.txid(),
            vout: 0,
        }],
        outs(prev.value.units()),
    );
    sign_p2pqh(
        &mut tx,
        0,
        &TestKey::new(1),
        std::slice::from_ref(&prev),
        st.chain.params().genesis_hash,
    );
    (tx, prev)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn headers_first_sync_then_announcements_both_ways() {
    // covers: [P2P-2] [P2P-4] [P2P-5] [P2P-6]
    let a = bulk_node();
    // More than one `headers` message (2,000) is needed to catch up.
    a.mine(2_050);
    let b = bulk_node();
    b.connect(&a);
    // The time for 2,050 blocks written to disk one by one, on a slow disk (a CI runner's).
    wait_for("b to sync 2,050 blocks", 300, || b.tip() == a.tip()).await;

    let peers = b.p2p.peers().unwrap();
    assert_eq!(peers.len(), 1);
    assert!(peers[0].handshake_done && !peers[0].inbound && peers[0].kind == "manual");
    let on_a = a.p2p.peers().unwrap();
    assert!(
        on_a[0].inbound && on_a[0].listen_addr == Some(b.addr()),
        "b said where it listens"
    );

    // A new tip is announced with `headers` and fetched, in both directions.
    a.mine(1);
    wait_for("b to follow a", 20, || b.tip() == a.tip()).await;
    b.mine(3);
    wait_for("a to follow b", 20, || a.tip() == b.tip()).await;
    assert_eq!(a.tip().0, 2_054);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_with_headers_ahead_of_its_blocks_fetches_them_from_a_peer_on_the_same_header() {
    // covers: [P2P-4] [P2P-5]
    // Found by the chaos devnet: a node killed while downloading restarts with its best header
    // ahead of its blocks. Its peers are on that same header, so a locator from the best header
    // itself got an empty answer, and the node never learnt where to fetch the blocks.
    let a = TestNode::start(|_| {});
    a.mine(30);
    let b = TestNode::start(|_| {});
    let headers: Vec<_> = {
        let st = a.node.state();
        (1..=30)
            .map(|h| {
                let hash = st.chain.block_hash(h).unwrap();
                st.chain.read_block(&hash).unwrap().unwrap().header
            })
            .collect()
    };
    b.node.submit_headers(&headers).unwrap();
    assert_eq!(b.tip().0, 0, "headers only: no blocks yet");
    b.connect(&a);
    wait_for("b to fetch the 30 blocks of its best header", 30, || {
        b.tip() == a.tip()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_many_blocks_behind_catches_up_with_full_blocks() {
    // covers: [P2P-5] [P2P-17]
    // Found by the chaos devnet: a node restarted 15 blocks behind asked for the first missing
    // block in compact form, lacked one of its transactions, and its `getblocktxn` was too deep
    // for the peer to answer. It stalled until a new block was announced.
    let a = TestNode::start(|_| {});
    a.mine(101);
    let b = TestNode::start(|_| {});
    let blocks: Vec<_> = {
        let st = a.node.state();
        (1..=101)
            .map(|h| {
                let hash = st.chain.block_hash(h).unwrap();
                st.chain.read_block(&hash).unwrap().unwrap()
            })
            .collect()
    };
    for blk in &blocks {
        b.node.submit_block(blk).unwrap();
    }
    // The next block carries a payment that b has never seen; then 14 more on top.
    let (pay, _) = spend_coinbase(&a, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
    a.node.submit_tx(pay).unwrap();
    a.mine(15);
    assert_eq!(a.tip().0, 116);
    b.connect(&a);
    wait_for("b to catch up 15 blocks", 15, || b.tip() == a.tip()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transactions_relay_by_wtxid_and_orphans_fetch_their_parents() {
    // covers: [P2P-7]
    let a = TestNode::start(|_| {});
    let b = TestNode::start(|_| {});
    a.mine(102);
    b.connect(&a);
    wait_for("sync", 60, || b.tip() == a.tip()).await;

    // Relay: accepted on a, announced by wtxid, fetched by b.
    let (tx, _) = spend_coinbase(&a, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
    let txid = a.node.submit_tx(tx).unwrap().txid;
    wait_for("b to get the transaction", 20, || {
        b.node.state().mempool.get(&txid).is_some()
    })
    .await;

    // Orphan: a raw peer sends a child before its parent; b asks for the parent by txid.
    let (parent, _) = spend_coinbase(&a, 2, |v| vec![TestKey::new(1).out(v - 10_000)]);
    let mut child = spend(
        &[OutPoint {
            txid: parent.txid(),
            vout: 0,
        }],
        vec![TestKey::new(3).out(parent.outputs[0].value.units() - 10_000)],
    );
    sign_p2pqh(
        &mut child,
        0,
        &TestKey::new(1),
        &parent.outputs,
        a.node.state().chain.params().genesis_hash,
    );
    let mut raw = Raw::connect([127, 0, 0, 3], b.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Tx(Box::new(child.clone()))).await;
    let asked = raw
        .expect("getdata for the parent", |m| match m {
            Message::GetData(inv) => inv.into_iter().find(|i| i.kind == InvKind::TxByTxid),
            _ => None,
        })
        .await;
    assert_eq!(asked.hash, parent.txid().0);
    raw.send(&Message::Tx(Box::new(parent.clone()))).await;
    let child_id = child.txid();
    wait_for("the orphan to be accepted", 20, || {
        b.node.state().mempool.get(&child_id).is_some()
    })
    .await;
    // ... and both are relayed on to a.
    wait_for("a to get the child", 20, || {
        a.node.state().mempool.get(&child_id).is_some()
    })
    .await;
    assert_eq!(score_of(&b, [127, 0, 0, 3]), Some(0));

    // The raw peer is told about new transactions by wtxid.
    let (tx3, _) = spend_coinbase(&a, 3, |v| vec![TestKey::new(2).out(v - 10_000)]);
    let wtxid = tx3.wtxid();
    a.node.submit_tx(tx3).unwrap();
    raw.expect("an inv by wtxid", |m| match m {
        Message::Inv(inv) => inv
            .into_iter()
            .find(|i| i.kind == InvKind::Tx && i.hash == wtxid.0),
        _ => None,
    })
    .await;
    // A transaction breaking a consensus rule at any tip costs 10 points: outputs worth more than
    // the input, from a mature coinbase. (Before review R-5 this used the height-4 coinbase at tip
    // 102, which is only immature, and the 10 points were the bug.)
    a.mine(1);
    wait_for("b to follow", 20, || b.tip() == a.tip()).await;
    let bad = spend_coinbase(&a, 4, |v| vec![TestKey::new(2).out(v + 1)]).0;
    raw.send(&Message::Tx(Box::new(bad))).await;
    wait_for("the score", 10, || score_of(&b, [127, 0, 0, 3]) == Some(10)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invalid_block_gets_the_peer_discouraged() {
    // covers: [P2P-2] [P2P-10]
    let n = TestNode::start(|_| {});
    n.mine(5);

    // Before the handshake, anything but version/verack costs 10.
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.send(&Message::Ping(1)).await;
    wait_for("the pre-handshake score", 10, || {
        score_of(&n, [127, 0, 0, 2]) == Some(10)
    })
    .await;
    raw.handshake().await;

    // A block whose coinbase pays one unit too much.
    let (tip_header, height) = {
        let st = n.node.state();
        (st.chain.tip().header, st.chain.height())
    };
    let p = n.node.params();
    let bad: Block = build_block(
        p,
        &tip_header,
        height + 1,
        tip_header.time + 1,
        &TestKey::new(9).lock(),
        Amount::from_units(1),
        vec![],
    );
    raw.send(&Message::Block(Box::new(bad.clone()))).await;
    assert!(raw.closed_within(10).await, "disconnected");
    let banned = n.p2p.banned().unwrap();
    assert_eq!(banned.len(), 1);
    assert_eq!(banned[0].0, std::net::IpAddr::from([127, 0, 0, 2]));
    assert!(
        n.node
            .state()
            .chain
            .entry(&bad.hash())
            .is_some_and(ltr_chain::BlockEntry::is_failed)
    );

    // Discouraged: new connections from that IP are refused, others are not.
    let mut again = Raw::connect([127, 0, 0, 2], n.addr()).await;
    assert!(again.closed_within(5).await, "refused");
    let mut other = Raw::connect([127, 0, 0, 3], n.addr()).await;
    other.handshake().await;

    // A mutated block (transactions not matching the header) disconnects without a score.
    let mut mutated = build_block(
        p,
        &tip_header,
        height + 1,
        tip_header.time + 2,
        &TestKey::new(9).lock(),
        Amount::ZERO,
        vec![],
    );
    mutated.txs[0].outputs[0].value = Amount::from_units(1);
    other.send(&Message::Block(Box::new(mutated))).await;
    assert!(other.closed_within(10).await, "mutated block disconnects");
    assert_eq!(n.p2p.banned().unwrap().len(), 1, "but does not discourage");

    // A malformed payload is worth 100 at once.
    let mut third = Raw::connect([127, 0, 0, 3], n.addr()).await;
    third.handshake().await;
    let mut f = frame(MAGIC, &Message::Inv(vec![]));
    let len = f.len();
    f.push(0); // trailing byte: fix the length and checksum so only the payload is wrong
    let payload_len = u32::try_from(f.len() - 24).unwrap();
    f[16..20].copy_from_slice(&payload_len.to_le_bytes());
    let sum = ltr_crypto::hash::sha256d(&f[24..]);
    f[20..24].copy_from_slice(&sum.as_bytes()[..4]);
    assert_eq!(f.len(), len + 1);
    let _ = third.stream.write_all(&f).await;
    assert!(third.closed_within(10).await);
    assert_eq!(n.p2p.banned().unwrap().len(), 2);
    n.p2p.clear_banned().unwrap();
    assert_eq!(n.p2p.banned().unwrap(), vec![]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn liveness_limits_and_getaddr() {
    // covers: [P2P-3] [P2P-8] [P2P-11]
    let n = TestNode::start(|c| {
        c.max_connections = 2;
        c.max_outbound = 0; // no automatic outbound connections; 2 inbound slots
        c.max_block_relay = 0;
        c.timing = Timing {
            handshake: Duration::from_secs(1),
            ping_interval: Duration::from_millis(300),
            ping_timeout: Duration::from_secs(1),
            ..Timing::default()
        };
    });

    // Silent after connecting: dropped at the handshake deadline.
    let mut silent = Raw::connect([127, 0, 0, 2], n.addr()).await;
    let started = Instant::now();
    assert!(silent.closed_within(5).await);
    assert!(started.elapsed() >= Duration::from_millis(900));

    // Handshaken but never answering pings: dropped at the pong deadline.
    let mut deaf = Raw::connect([127, 0, 0, 2], n.addr()).await;
    deaf.handshake().await;
    deaf.expect("a ping", |m| matches!(m, Message::Ping(_)).then_some(()))
        .await;
    assert!(deaf.closed_within(5).await);

    // A polite peer answers pings and stays; getaddr is answered once per connection.
    let mut polite = Raw::connect([127, 0, 0, 2], n.addr()).await;
    polite.handshake().await;
    assert!(
        n.p2p
            .add_address("10.1.2.3:47533".parse().unwrap())
            .unwrap()
    );
    polite.send(&Message::GetAddr).await;
    polite.send(&Message::GetAddr).await;
    let mut answers = Vec::new();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        match polite.recv(1).await {
            Some(Message::Ping(x)) => polite.send(&Message::Pong(x)).await,
            Some(Message::Addr(a)) => answers.push(a),
            Some(_) | None => {}
        }
    }
    assert_eq!(answers.len(), 1, "getaddr is answered once per connection");
    let wanted: SocketAddr = "10.1.2.3:47533".parse().unwrap();
    assert!(answers[0].iter().any(|a| a.addr == wanted));
    assert_eq!(
        n.p2p.peers().unwrap().len(),
        1,
        "the polite peer is still connected"
    );

    // Inbound slots: 2. A second fills it, a third is refused.
    let mut second = Raw::connect([127, 0, 0, 3], n.addr()).await;
    second.handshake().await;
    let mut third = Raw::connect([127, 0, 0, 3], n.addr()).await;
    assert!(third.closed_within(3).await, "over the inbound limit");
    let info = n.p2p.network_info().unwrap();
    assert_eq!((info.inbound, info.outbound), (2, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn getdata_is_answered_with_blocks_transactions_or_notfound() {
    // covers: [P2P-5] [P2P-7]
    let n = TestNode::start(|_| {});
    n.mine(3);
    let mut raw = Raw::connect([127, 0, 0, 3], n.addr()).await;
    raw.handshake().await;
    let tip = n.tip().1;
    let missing = ltr_crypto::Hash256::from_bytes([7; 32]);
    raw.send(&Message::GetData(vec![
        Inv {
            kind: InvKind::Block,
            hash: tip.0,
        },
        Inv {
            kind: InvKind::Tx,
            hash: missing,
        },
    ]))
    .await;
    let block = raw
        .expect("the block", |m| match m {
            Message::Block(b) => Some(b),
            _ => None,
        })
        .await;
    assert_eq!(block.hash(), tip);
    let nf = raw
        .expect("notfound", |m| match m {
            Message::NotFound(inv) => Some(inv),
            _ => None,
        })
        .await;
    assert_eq!(
        nf,
        vec![Inv {
            kind: InvKind::Tx,
            hash: missing
        }]
    );
}

/// Found in review: a peer that asks for more than it reads used to grow the queue of
/// requests without bound. Now its bytes count as unprocessed until its requests are served, so the
/// node stops reading at the 8 MiB budget ([P2P-11]).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_that_requests_faster_than_it_reads_is_stopped_at_the_read_budget() {
    // covers: [P2P-11]
    // serve_send_queue 0: never serve, as if the peer's send queue were always full.
    let n = TestNode::start(|c| c.serve_send_queue = 0);
    n.mine(1);
    let mut raw = Raw::connect([127, 0, 0, 3], n.addr()).await;
    raw.handshake().await;
    let tip = n.tip().1;
    let one = frame(
        MAGIC,
        &Message::GetData(vec![
            Inv {
                kind: InvKind::Block,
                hash: tip.0,
            };
            1_000
        ]),
    );
    // 72 MB of requests, written on a task of its own. How much the kernel takes before a write
    // blocks depends on the system (on Windows' loopback it is many MiB, and tens of MiB with
    // auto-tuning), so what the node has read is looked at, not whether the write blocks.
    let flood: Vec<u8> = one
        .iter()
        .copied()
        .cycle()
        .take(one.len() * 2_000)
        .collect();
    let flooded = flood.len();
    let (_read, mut write) = raw.stream.into_split();
    let writer = tokio::spawn(async move {
        let _ = write.write_all(&flood).await;
        write
    });
    // The node reads up to its budget and stops: `bytes_recv` stops growing, well short of the flood.
    let mut last = (0, Instant::now());
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        let peer = peer_from(&n, [127, 0, 0, 3]).expect("the node dropped the peer");
        if peer.bytes_recv != last.0 {
            last = (peer.bytes_recv, Instant::now());
        }
        if last.0 > 0 && last.1.elapsed() >= Duration::from_secs(3) {
            break;
        }
        assert!(
            Instant::now() < end,
            "the node was still reading at {} of {flooded} bytes",
            peer.bytes_recv
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let read = usize::try_from(last.0).unwrap();
    // The 8 MiB budget, and the one frame that was being read when it ran out.
    assert!(
        read < (8 << 20) + 2 * one.len(),
        "the node read {read} bytes of requests it could not serve"
    );
    assert!(
        read < flooded / 2,
        "it stopped reading: {read} of {flooded}"
    );
    assert!(
        peer_from(&n, [127, 0, 0, 3]).is_some(),
        "and it kept the peer"
    );
    writer.abort();
}

/// Read until the `pong` for `nonce`, returning everything before it: the node handles a peer's
/// messages in order, so what it did about earlier messages is done by then.
async fn until_pong(raw: &mut Raw, nonce: u64) -> Vec<Message> {
    raw.send(&Message::Ping(nonce)).await;
    let mut seen = Vec::new();
    loop {
        match raw.recv(10).await {
            Some(Message::Pong(n)) if n == nonce => return seen,
            Some(m) => seen.push(m),
            None => panic!("no pong"),
        }
    }
}

/// Found in review: a transaction that is only early (a coinbase spend one block before
/// maturity) cost the relaying peer 10 points, and a rejected parent was remembered by wtxid only,
/// so its orphans were kept and the parent fetched again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn early_transactions_cost_nothing_and_orphans_of_rejected_parents_are_dropped() {
    // covers: [P2P-7] [P2P-10]
    let n = TestNode::start(|_| {});
    n.mine(99); // the height-1 coinbase matures for a block at height 101
    let mut raw = Raw::connect([127, 0, 0, 3], n.addr()).await;
    raw.handshake().await;

    let (early, _) = spend_coinbase(&n, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
    raw.send(&Message::Tx(Box::new(early.clone()))).await;
    until_pong(&mut raw, 1).await;
    assert_eq!(score_of(&n, [127, 0, 0, 3]), Some(0), "early, not invalid");
    assert!(n.node.state().mempool.get(&early.txid()).is_none());

    // One block later the same transaction is valid.
    n.mine(1);
    n.node.submit_tx(early.clone()).unwrap();
    n.mine(1); // and the height-2 coinbase is mature too

    // A parent that spends more than it has, then a child of it.
    let (bad, _) = spend_coinbase(&n, 2, |v| vec![TestKey::new(1).out(v + 1)]);
    raw.send(&Message::Tx(Box::new(bad.clone()))).await;
    until_pong(&mut raw, 2).await;
    assert_eq!(score_of(&n, [127, 0, 0, 3]), Some(10), "invalid at any tip");
    let mut child = spend(
        &[OutPoint {
            txid: bad.txid(),
            vout: 0,
        }],
        vec![TestKey::new(3).out(50_000)],
    );
    sign_p2pqh(
        &mut child,
        0,
        &TestKey::new(1),
        &bad.outputs,
        n.node.params().genesis_hash,
    );
    raw.send(&Message::Tx(Box::new(child))).await;
    let seen = until_pong(&mut raw, 3).await;
    assert!(
        !seen.iter().any(|m| matches!(m, Message::GetData(_))),
        "the rejected parent was asked for again: {seen:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// M11: the encrypted transport ([P2P-12]–[P2P-14]) between real nodes.

fn transport_of(n: &TestNode) -> Vec<(&'static str, Option<[u8; 32]>)> {
    n.p2p
        .peers()
        .unwrap()
        .into_iter()
        .map(|p| (p.transport, p.session_id))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nodes_speak_v2_and_agree_on_the_session_id() {
    // covers: [P2P-12] [P2P-14]
    let a = TestNode::start(|_| {});
    let b = TestNode::start(|_| {});
    a.mine(5);
    b.connect(&a);
    wait_for("sync over v2", 30, || b.tip() == a.tip()).await;
    let (ta, tb) = (transport_of(&a), transport_of(&b));
    assert_eq!(ta.len(), 1);
    assert_eq!(ta[0].0, "v2");
    assert_eq!(tb[0].0, "v2");
    assert!(ta[0].1.is_some());
    assert_eq!(ta[0].1, tb[0].1, "both ends derive the same session id");
    // Rekeying on a live connection ([P2P-13]): each side sends the other about 300 blocks, so
    // both directions pass 224 packets, and the session carries on.
    a.mine(300);
    wait_for("300 blocks to b", 120, || b.tip() == a.tip()).await;
    b.mine(300);
    wait_for("300 blocks back to a", 120, || a.tip() == b.tip()).await;
    assert_eq!(a.tip().0, 605);
    assert_eq!(transport_of(&a), ta, "the same v2 connection throughout");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v1_only_nodes_and_v2_nodes_interoperate_both_ways() {
    // covers: [P2P-14]
    let v2 = TestNode::start(|_| {});
    let old = TestNode::start(|c| c.v2_transport = false);
    let old2 = TestNode::start(|c| c.v2_transport = false);
    v2.mine(4);
    // A v2 node dials a v1-only node: the hello is refused, it reconnects with v1.
    v2.connect(&old);
    wait_for("the v1-only node to sync from the v2 node", 30, || {
        old.tip() == v2.tip()
    })
    .await;
    assert_eq!(transport_of(&old)[0].0, "v1");
    assert!(
        transport_of(&v2)
            .iter()
            .all(|t| t.0 == "v1" && t.1.is_none())
    );
    // A v1-only node dials a v2 node: the v2 node sees v1 bytes and answers in v1.
    old2.connect(&v2);
    wait_for("the second v1-only node to sync", 30, || {
        old2.tip() == v2.tip()
    })
    .await;
    assert_eq!(transport_of(&old2)[0].0, "v1");
    assert_eq!(transport_of(&v2).len(), 2);
    // Blocks keep flowing to both.
    v2.mine(2);
    wait_for("both to follow", 30, || {
        old.tip() == v2.tip() && old2.tip() == v2.tip()
    })
    .await;
    for n in [&v2, &old, &old2] {
        assert!(n.p2p.peers().unwrap().iter().all(|p| p.score == 0));
    }
}

/// A TCP proxy to `to` that records every byte in both directions, optionally flipping the byte at
/// `flip` (counted from the start of each connection, dialer to listener) to model tampering.
async fn proxy(
    to: SocketAddr,
    flip: Option<usize>,
) -> (SocketAddr, Arc<std::sync::Mutex<Vec<u8>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rec = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&rec);
    tokio::spawn(async move {
        loop {
            let Ok((inbound, _)) = listener.accept().await else {
                return;
            };
            let Ok(outbound) = TcpStream::connect(to).await else {
                continue;
            };
            let (ir, iw) = inbound.into_split();
            let (or, ow) = outbound.into_split();
            tokio::spawn(pipe(ir, ow, Arc::clone(&log), flip));
            tokio::spawn(pipe(or, iw, Arc::clone(&log), None));
        }
    });
    (addr, rec)
}

async fn pipe(
    mut r: tokio::net::tcp::OwnedReadHalf,
    mut w: tokio::net::tcp::OwnedWriteHalf,
    log: Arc<std::sync::Mutex<Vec<u8>>>,
    flip: Option<usize>,
) {
    let mut buf = vec![0u8; 1 << 16];
    let mut seen = 0usize;
    loop {
        let n = match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if let Some(at) = flip
            && (seen..seen + n).contains(&at)
        {
            buf[at - seen] ^= 0x01;
        }
        seen += n;
        log.lock().unwrap().extend_from_slice(&buf[..n]);
        if w.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
    let _ = w.shutdown().await;
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passive_observer_sees_no_plaintext_on_v2_and_everything_on_v1() {
    // covers: [P2P-12] [P2P-13]
    for v2 in [true, false] {
        let a = TestNode::start(|c| c.v2_transport = v2);
        let b = TestNode::start(|c| c.v2_transport = v2);
        a.mine(102);
        let (via, rec) = proxy(a.addr(), None).await;
        b.p2p.add_node(via, AddNode::Add).unwrap().unwrap();
        wait_for("sync through the proxy", 60, || b.tip() == a.tip()).await;
        let (tx, _) = spend_coinbase(&a, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
        let txid = a.node.submit_tx(tx.clone()).unwrap().txid;
        wait_for("the transaction", 20, || {
            b.node.state().mempool.get(&txid).is_some()
        })
        .await;

        let seen = rec.lock().unwrap().clone();
        let header = ltr_primitives::Encode::encode(&a.node.state().chain.tip().header);
        let tx_bytes = ltr_primitives::Encode::encode(&tx);
        let plaintext = [
            ("the user agent", b"/lataris:".to_vec()),
            ("a command name", b"verack\0\0\0\0\0\0".to_vec()),
            ("a block header", header),
            ("a signature", tx_bytes[tx_bytes.len() - 3_309..].to_vec()),
        ];
        for (what, needle) in &plaintext {
            assert_eq!(
                contains(&seen, needle),
                !v2,
                "{what} {} on the wire with v2 {}",
                if v2 { "appeared" } else { "was missing" },
                if v2 { "on" } else { "off" }
            );
        }
        if v2 {
            assert_eq!(transport_of(&b)[0].0, "v2");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tampered_byte_closes_the_connection_without_blame() {
    // covers: [P2P-13]
    let a = TestNode::start(|_| {});
    let b = TestNode::start(|_| {});
    a.mine(3);
    // Every connection through this proxy has one bit flipped inside its first encrypted packet
    // (the dialer's `version`), after a clean handshake.
    let (via, _) = proxy(a.addr(), Some(ltr_p2p::transport::HELLO_LEN + 30)).await;
    b.p2p.add_node(via, AddNode::Add).unwrap().unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        b.p2p.peers().unwrap().iter().all(|p| !p.handshake_done),
        "no connection survives tampering"
    );
    assert!(a.p2p.peers().unwrap().iter().all(|p| !p.handshake_done));
    assert_eq!(b.tip().0, 0, "nothing synced");
    assert!(
        a.p2p.peers().unwrap().iter().all(|p| p.score == 0),
        "a broken packet closes the connection; nobody is scored for it"
    );
    // Without the tampering, the same pair connects at once.
    b.connect(&a);
    wait_for("a clean connection to sync", 30, || b.tip() == a.tip()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_dials_leave_one_connection() {
    // covers: [P2P-2]
    for round in 0..5 {
        let a = TestNode::start(|_| {});
        let b = TestNode::start(|_| {});
        a.connect(&b);
        b.connect(&a);
        let done = |n: &TestNode| {
            n.p2p
                .peers()
                .unwrap()
                .iter()
                .filter(|p| p.handshake_done)
                .count()
        };
        wait_for("a handshake", 30, || done(&a) >= 1 && done(&b) >= 1).await;
        // Give a second connection every chance to finish, and the tie-break time to act.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let (pa, pb) = (a.p2p.peers().unwrap(), b.p2p.peers().unwrap());
        assert_eq!((pa.len(), pb.len()), (1, 1), "round {round}: {pa:?} {pb:?}");
        // The survivor is the same connection seen from both ends.
        assert_ne!(pa[0].inbound, pb[0].inbound);
        assert_eq!(pa[0].session_id, pb[0].session_id);
        // It stays: the added-node logic sees the peer as connected either way.
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(a.p2p.peers().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_outbound_connections_take_one_per_address_group() {
    // covers: [P2P-9]
    let a = TestNode::start(|_| {});
    let c = TestNode::start(|_| {});
    // Every loopback address is one group, so c may reach only one of a and b by itself.
    assert!(c.p2p.add_address(a.addr()).unwrap());
    // The address manager places each address in a slot chosen with its random key; b's address can
    // land on a's slot and be refused. That is the manager working, not what this test checks, so b
    // is started again on another port until its address takes a slot of its own.
    let mut b = TestNode::start(|_| {});
    let mut tries = 1;
    while !c.p2p.add_address(b.addr()).unwrap() {
        assert!(
            tries < 20,
            "no free slot for a second loopback address in 20 tries"
        );
        b = TestNode::start(|_| {});
        tries += 1;
    }
    let outbound = |n: &TestNode| {
        n.p2p
            .peers()
            .unwrap()
            .iter()
            .filter(|p| p.kind == "outbound" && p.handshake_done)
            .count()
    };
    wait_for("an automatic connection", 30, || outbound(&c) == 1).await;
    // Several connection rounds later there is still only one.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(outbound(&c), 1, "{:?}", c.p2p.peers().unwrap());
    // Connections the operator asks for are not limited by groups.
    let other = if a.p2p.peers().unwrap().is_empty() {
        &a
    } else {
        &b
    };
    c.connect(other);
    wait_for("the manual connection", 30, || {
        c.p2p.peers().unwrap().len() == 2
    })
    .await;
}

// ---------------------------------------------------------------------------------------------
// [P2P-16]: pinned peers.

fn pinned(to: &TestNode, fp: ltr_p2p::identity::Fingerprint) -> impl FnOnce(&mut P2pConfig) {
    let addr = to.addr();
    move |c| {
        c.pins.insert(addr, fp);
    }
}

fn handshaken(n: &TestNode) -> Vec<ltr_p2p::PeerInfo> {
    n.p2p
        .peers()
        .unwrap()
        .into_iter()
        .filter(|p| p.handshake_done)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pinned_peer_proves_its_identity() {
    // covers: [P2P-16]
    let b = TestNode::start(|_| {});
    b.mine(3);
    let a = TestNode::start(pinned(&b, b.p2p.fingerprint()));
    a.connect(&b);
    wait_for("the pinned peer to sync", 30, || a.tip() == b.tip()).await;
    let p = &handshaken(&a)[0];
    assert!(p.authenticated, "{p:?}");
    assert_eq!(p.transport, "v2");
    // The other side is not pinned and says so; nobody is scored.
    assert!(!handshaken(&b)[0].authenticated);
    assert_eq!(handshaken(&b)[0].score, 0);
    assert_eq!(
        a.p2p.network_info().unwrap().fingerprint,
        a.p2p.fingerprint()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_wrong_identity_or_v1_gets_no_connection() {
    // covers: [P2P-16] [P2P-14]
    let b = TestNode::start(|_| {});
    let someone_else = TestNode::start(|_| {});
    let a = TestNode::start(pinned(&b, someone_else.p2p.fingerprint()));
    a.connect(&b);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(handshaken(&a).is_empty(), "{:?}", a.p2p.peers().unwrap());
    assert!(handshaken(&b).is_empty());
    assert!(b.p2p.peers().unwrap().iter().all(|p| p.score == 0));

    // A pinned peer that speaks only v1: no fallback.
    let old = TestNode::start(|c| c.v2_transport = false);
    let c = TestNode::start(pinned(&old, old.p2p.fingerprint()));
    c.connect(&old);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(handshaken(&c).is_empty());
    assert!(handshaken(&old).is_empty(), "never downgraded to v1");
}

/// A man in the middle that runs its own v2 handshake with each side and relays every message,
/// re-encrypting it. With `knows_fp`, it also rewrites `authreq` for its own session with the
/// target, as an attacker who knows the target's fingerprint would.
async fn mitm(to: SocketAddr, knows_fp: Option<ltr_p2p::identity::Fingerprint>) -> SocketAddr {
    use ltr_p2p::transport::{
        HELLO_LEN, Initiator, InitiatorSecrets, REPLY_LEN, ResponderSecrets, read_packet, respond,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut victim, _)) = listener.accept().await else {
                return;
            };
            let mut hello = vec![0u8; HELLO_LEN];
            if victim.read_exact(&mut hello).await.is_err() {
                continue;
            }
            let (reply, s1) = respond(MAGIC, &hello, &ResponderSecrets::random().unwrap()).unwrap();
            victim.write_all(&reply).await.unwrap();
            let mut target = TcpStream::connect(to).await.unwrap();
            let si = InitiatorSecrets::random().unwrap();
            let init = Initiator::new(MAGIC, &si);
            target.write_all(init.hello()).await.unwrap();
            let mut r2 = vec![0u8; REPLY_LEN];
            target.read_exact(&mut r2).await.unwrap();
            let s2 = init.finish(&r2).unwrap();
            let (sid2, (mut s1send, mut s1recv), (mut s2send, mut s2recv)) =
                (s2.session_id, (s1.send, s1.recv), (s2.send, s2.recv));
            let (mut vr, mut vw) = victim.into_split();
            let (mut tr, mut tw) = target.into_split();
            tokio::spawn(async move {
                while let Ok(m) = read_packet(&mut vr, &mut s1recv).await {
                    let Ok(Some(mut msg)) = m.message else { break };
                    if let (Message::AuthReq(_), Some(fp)) = (&msg, knows_fp) {
                        msg = Message::AuthReq(ltr_p2p::identity::request_for(&sid2, &fp));
                    }
                    let packet = s2send.seal_frame(&frame(MAGIC, &msg)).unwrap();
                    if tw.write_all(&packet).await.is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(async move {
                while let Ok(m) = read_packet(&mut tr, &mut s2recv).await {
                    let Ok(Some(msg)) = m.message else { break };
                    let packet = s1send.seal_frame(&frame(MAGIC, &msg)).unwrap();
                    if vw.write_all(&packet).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_man_in_the_middle_is_caught_by_pinning_and_visible_without_it() {
    // covers: [P2P-16] [P2P-12]
    let b = TestNode::start(|_| {});
    b.mine(2);
    let fp = b.p2p.fingerprint();

    // Unpinned: the relay works, but the two ends see different session ids.
    let via = mitm(b.addr(), None).await;
    let a = TestNode::start(|_| {});
    a.p2p.add_node(via, AddNode::Add).unwrap().unwrap();
    wait_for("sync through the attacker", 30, || a.tip() == b.tip()).await;
    let (sa, sb) = (handshaken(&a)[0].session_id, handshaken(&b)[0].session_id);
    assert!(sa.is_some() && sb.is_some());
    assert_ne!(
        sa, sb,
        "comparing session ids out of band exposes the attacker"
    );

    // Pinned, against an attacker that knows the fingerprint: the signature is over the
    // attacker's session with b, so a refuses it.
    for knows in [None, Some(fp)] {
        let via = mitm(b.addr(), knows).await;
        let c = TestNode::start(move |cfg| {
            cfg.pins.insert(via, fp);
        });
        c.p2p.add_node(via, AddNode::Add).unwrap().unwrap();
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(
            handshaken(&c).is_empty(),
            "knows the fingerprint: {}",
            knows.is_some()
        );
        assert_eq!(c.tip().0, 0, "nothing accepted from the attacker");
    }
}

/// A peer driven by hand over the encrypted transport ([P2P-12]).
struct RawV2 {
    read: tokio::net::tcp::OwnedReadHalf,
    write: tokio::net::tcp::OwnedWriteHalf,
    send: ltr_p2p::transport::PacketCipher,
    recv: ltr_p2p::transport::PacketCipher,
    session_id: [u8; 32],
}

impl RawV2 {
    async fn connect(from: [u8; 4], to: SocketAddr) -> Self {
        use ltr_p2p::transport::{Initiator, InitiatorSecrets, REPLY_LEN};
        let mut raw = Raw::connect(from, to).await;
        let init = Initiator::new(MAGIC, &InitiatorSecrets::random().unwrap());
        raw.stream.write_all(init.hello()).await.unwrap();
        let mut reply = vec![0u8; REPLY_LEN];
        raw.stream.read_exact(&mut reply).await.unwrap();
        let s = init.finish(&reply).unwrap();
        let (read, write) = raw.stream.into_split();
        Self {
            read,
            write,
            send: s.send,
            recv: s.recv,
            session_id: s.session_id,
        }
    }

    async fn send(&mut self, m: &Message) {
        let packet = self.send.seal_frame(&frame(MAGIC, m)).unwrap();
        let _ = self.write.write_all(&packet).await;
    }

    /// The next message, or `None` if the connection closed or nothing came in `secs`.
    async fn recv(&mut self, secs: u64) -> Option<Message> {
        let r = tokio::time::timeout(
            Duration::from_secs(secs),
            ltr_p2p::transport::read_packet(&mut self.read, &mut self.recv),
        )
        .await
        .ok()?
        .ok()?;
        r.message.ok().flatten()
    }

    /// The `authreq` a dialler that pinned `fp` sends ([P2P-16] 1).
    fn authreq(&self, fp: &ltr_p2p::identity::Fingerprint) -> Message {
        Message::AuthReq(ltr_p2p::identity::request_for(&self.session_id, fp))
    }
}

/// The seconds since `t`, rounded up: what a bucket can have refilled in that time is at most its rate
/// times this.
fn whole_seconds_since(t: Instant) -> u32 {
    u32::try_from(t.elapsed().as_millis().div_ceil(1_000)).unwrap()
}

/// Ask `to` for the proof of the identity `fp` once from each address of `from`, each time on a new
/// connection: how many got the proof, how many were closed unanswered, and how many were answered
/// "not me" (an empty `auth`).
async fn ask_for_proofs(
    to: SocketAddr,
    fp: ltr_p2p::identity::Fingerprint,
    from: Vec<[u8; 4]>,
) -> (u32, u32, u32) {
    let (mut proved, mut closed, mut denied) = (0, 0, 0);
    for ip in from {
        let mut raw = RawV2::connect(ip, to).await;
        raw.send(&raw.authreq(&fp)).await;
        match raw.recv(10).await {
            Some(Message::Auth(a)) if !a.is_empty() => proved += 1,
            Some(Message::Auth(_)) => denied += 1,
            None => closed += 1,
            Some(m) => panic!("unexpected {}", m.command()),
        }
    }
    (proved, closed, denied)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authentication_answers_are_limited_and_a_refused_dialler_is_closed_not_denied() {
    // covers: [P2P-16]
    let n = TestNode::start(|_| {});
    let c = TestNode::start(|_| {});
    c.connect(&n);
    wait_for("a peer", 30, || handshaken(&n).len() == 1).await;
    let (fp, to) = (n.p2p.fingerprint(), n.addr());

    // One network group (each loopback address is one, [P2P-9]) asks 60 times with the public
    // fingerprint: it gets its burst of 10, then about one a second.
    let started = Instant::now();
    let (proved, closed, denied) = ask_for_proofs(to, fp, vec![[127, 0, 0, 2]; 60]).await;
    let secs = whole_seconds_since(started);
    assert!(
        (1..=10 + secs).contains(&proved),
        "{proved} proofs for one group in {secs} s"
    );
    // A refused request is closed: never "not me", which would tell a phone that the seed is someone else.
    assert_eq!((closed, denied), (60 - proved, 0));

    // 19 other groups ask 8 times each, within their own bursts: together they get the ceiling's burst
    // of 50, then about twenty a second. Meanwhile a block from the honest peer is processed as usual.
    let from: Vec<[u8; 4]> = (0..8)
        .flat_map(|_| (3..=21).map(|i| [127, 0, 0, i]))
        .collect();
    let started = Instant::now();
    let flood = tokio::spawn(ask_for_proofs(to, fp, from));
    c.mine(1);
    wait_for("the block during the flood", 15, || n.tip() == c.tip()).await;
    let (proved, closed, denied) = flood.await.unwrap();
    let secs = whole_seconds_since(started);
    assert!(
        (1..=50 + 20 * secs).contains(&proved),
        "{proved} proofs for 19 groups in {secs} s"
    );
    assert_eq!((closed, denied), (152 - proved, 0));
    assert!(handshaken(&n).iter().all(|p| p.score == 0));

    // An honest pinned dial from yet another group gets through: refused dials would only make it try
    // again once the ceiling has refilled.
    let a = TestNode::start(pinned(&n, fp));
    a.connect(&n);
    wait_for("the pinned dial to authenticate", 30, || {
        handshaken(&a).iter().any(|p| p.authenticated)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authreq_is_answered_only_as_the_first_message() {
    // covers: [P2P-16]
    let n = TestNode::start(|_| {});
    let fp = n.p2p.fingerprint();
    // `sendaddrnet` costs nothing before the handshake, a `ping` 10 ([P2P-2]); the late `authreq` 10.
    for (i, (first, score)) in [(Message::SendAddrV2, 10), (Message::Ping(1), 20)]
        .iter()
        .enumerate()
    {
        let from = [127, 0, 0, 2 + u8::try_from(i).unwrap()];
        let mut raw = RawV2::connect(from, n.addr()).await;
        raw.send(first).await;
        raw.send(&raw.authreq(&fp)).await;
        let got = raw.recv(3).await;
        assert!(
            !matches!(got, Some(Message::Auth(_))),
            "after {}: {got:?}",
            first.command()
        );
        wait_for("the score", 10, || score_of(&n, from) == Some(*score)).await;
    }
    // As the first message it is answered.
    let mut raw = RawV2::connect([127, 0, 0, 4], n.addr()).await;
    raw.send(&raw.authreq(&fp)).await;
    assert!(matches!(raw.recv(10).await, Some(Message::Auth(a)) if !a.is_empty()));
}

/// A raw peer from `from` that completes the handshake with `n`, claiming to listen on `port` and
/// sending `nonce` in its `version` ([P2P-2]).
async fn impostor(from: [u8; 4], n: &TestNode, port: u16, nonce: u64) -> Raw {
    let mut raw = Raw::connect(from, n.addr()).await;
    let Message::Version(mut v) = Raw::version(nonce) else {
        unreachable!()
    };
    v.listen_port = port;
    raw.send(&Message::Version(v)).await;
    let mut got = (false, false);
    while got != (true, true) {
        match raw.recv(10).await {
            Some(Message::Version(_)) => got.0 = true,
            Some(Message::Verack) => got.1 = true,
            Some(_) => {}
            None => break,
        }
    }
    raw.send(&Message::Verack).await;
    raw
}

/// The handshaken outbound connections of `n` to `to` that proved the pinned identity.
fn authenticated_to(n: &TestNode, to: SocketAddr) -> Vec<ltr_p2p::PeerInfo> {
    handshaken(n)
        .into_iter()
        .filter(|p| !p.inbound && p.addr == to && p.authenticated)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inbound_connection_from_a_pinned_peers_ip_never_stands_in_for_it() {
    // covers: [P2P-16] [P2P-2]
    let b = on_ip(2, |_| {});
    let a = TestNode::start(pinned(&b, b.p2p.fingerprint()));
    // Before a dials, someone at b's IP connects to a, claiming b's port, and finishes the handshake.
    let raw = impostor([127, 0, 0, 2], &a, b.addr().port(), u64::MAX).await;
    wait_for("the impostor's handshake", 10, || {
        handshaken(&a).iter().any(|p| p.inbound)
    })
    .await;
    a.p2p.add_node(b.addr(), AddNode::Add).unwrap().unwrap();
    // a still dials b and b proves itself; until then `getaddednodeinfo` does not call b connected.
    wait_for("an authenticated connection to b", 30, || {
        let added = a.p2p.added_nodes().unwrap();
        let up = !authenticated_to(&a, b.addr()).is_empty();
        assert_eq!(added.len(), 1);
        assert!(
            !added[0].1 || up,
            "connected without proof: {:?}",
            a.p2p.peers().unwrap()
        );
        up
    })
    .await;
    assert!(a.p2p.added_nodes().unwrap()[0].1);
    drop(raw);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_young_pinned_connection_is_never_closed_as_a_duplicate() {
    // covers: [P2P-16] [P2P-2]
    let b = on_ip(2, |_| {});
    let a = TestNode::start(pinned(&b, b.p2p.fingerprint()));
    a.connect(&b);
    wait_for("the pinned connection", 30, || {
        !authenticated_to(&a, b.addr()).is_empty()
    })
    .await;
    let ours = authenticated_to(&a, b.addr())[0].id;
    // Within the simultaneous-dial window, someone at b's IP claims b's port with the largest nonce.
    let mut raw = impostor([127, 0, 0, 2], &a, b.addr().port(), u64::MAX).await;
    assert!(raw.closed_within(5).await, "the impostor is the one closed");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let now: Vec<_> = authenticated_to(&a, b.addr())
        .iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(now, [ours], "{:?}", a.p2p.peers().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_simultaneous_dial_keeps_the_pinned_connection() {
    // covers: [P2P-16] [P2P-2]
    for round in 0..5 {
        let b = on_ip(2, |_| {});
        let a = TestNode::start(pinned(&b, b.p2p.fingerprint()));
        a.connect(&b);
        b.connect(&a);
        wait_for("a handshake", 30, || {
            !handshaken(&a).is_empty() && !handshaken(&b).is_empty()
        })
        .await;
        // Give the tie-break time to act, and a lost pinned connection time to come back if it would.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let kept = authenticated_to(&a, b.addr());
        assert_eq!(kept.len(), 1, "round {round}: {:?}", a.p2p.peers().unwrap());
        // It stays.
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(
            authenticated_to(&a, b.addr())
                .iter()
                .map(|p| p.id)
                .collect::<Vec<_>>(),
            [kept[0].id],
            "round {round}"
        );
    }
}

fn bytes_from(n: &TestNode, from: &TestNode) -> u64 {
    let port = from.addr().port();
    n.p2p
        .peers()
        .unwrap()
        .into_iter()
        .find(|p| p.listen_addr.map(|a| a.port()) == Some(port) || p.addr.port() == port)
        .map_or(0, |p| p.bytes_recv)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_of_known_transactions_travels_as_a_compact_block() {
    // covers: [P2P-17]
    let a = TestNode::start(|_| {});
    let b = TestNode::start(|_| {});
    a.mine(105);
    b.connect(&a);
    wait_for("sync", 60, || b.tip() == a.tip()).await;
    // Three signed payments, about 5.4 KB each, reach b's mempool first.
    let mut txids = Vec::new();
    for h in 1..=3 {
        let (tx, _) = spend_coinbase(&a, h, |v| vec![TestKey::new(2).out(v - 10_000)]);
        txids.push(a.node.submit_tx(tx).unwrap().txid);
    }
    wait_for("b to have the payments", 20, || {
        let st = b.node.state();
        txids.iter().all(|t| st.mempool.get(t).is_some())
    })
    .await;
    // b asked a (its outbound peer) for high-bandwidth compact blocks.
    let before = bytes_from(&b, &a);
    a.mine(1);
    wait_for("b to follow a", 20, || b.tip() == a.tip()).await;
    let block_size = {
        let st = a.node.state();
        let b = st.chain.read_block(&st.chain.tip().hash).unwrap().unwrap();
        assert_eq!(b.txs.len(), 4);
        ltr_primitives::encode::Encode::encode(&b).len() as u64
    };
    let received = bytes_from(&b, &a) - before;
    assert!(
        received * 5 < block_size,
        "{received} bytes for a {block_size}-byte block: not sent in full"
    );
    assert!(
        b.node.state().mempool.is_empty(),
        "the block's transactions left the mempool"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn getblocktxn_for_a_deep_block_gets_the_whole_block() {
    // covers: [P2P-17]
    // A block deeper than 10 is answered whole, never with `notfound`: the asker then has what it
    // needs either way. Answering `notfound` stalled a node catching up (chaos devnet).
    use ltr_p2p::cmpct::GetBlockTxn;
    let n = TestNode::start(|_| {});
    n.mine(20);
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    let deep = n.node.state().chain.block_hash(2).unwrap();
    raw.send(&Message::GetBlockTxn(GetBlockTxn {
        block: deep,
        indexes: vec![0],
    }))
    .await;
    raw.expect("the deep block in full", |m| match m {
        Message::Block(b) if b.hash() == deep => Some(()),
        Message::NotFound(inv) => panic!("notfound {inv:?} for a block the node has"),
        _ => None,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compact_blocks_are_served_and_rebuilt_with_getblocktxn() {
    // covers: [P2P-17]
    use ltr_p2p::cmpct::{BlockTxn, CompactBlock, GetBlockTxn};
    let n = TestNode::start(|_| {});
    n.mine(105);
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::SendCmpct {
        high_bandwidth: true,
        version: 1,
    })
    .await;
    // Sync headers, so the node knows the raw peer has its tip.
    let genesis = n.node.params().genesis_hash;
    raw.send(&Message::GetHeaders {
        locator: vec![genesis],
        stop: ltr_primitives::BlockHash::ZERO,
    })
    .await;
    raw.expect("headers", |m| match m {
        Message::Headers(h) if h.len() == 105 => Some(()),
        _ => None,
    })
    .await;

    // A high-bandwidth peer gets the next block as `cmpctblock`, without `headers`.
    let (pay, _) = spend_coinbase(&n, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
    n.node.submit_tx(pay.clone()).unwrap();
    n.mine(1);
    let tip = n.tip().1;
    let cb = raw
        .expect("cmpctblock", |m| match m {
            Message::CmpctBlock(cb) => Some(cb),
            Message::Headers(h) => panic!("got headers {h:?} instead"),
            _ => None,
        })
        .await;
    assert_eq!(cb.hash(), tip);
    assert_eq!(cb.prefilled.len(), 1, "only the coinbase");
    assert_eq!(cb.short_ids.len(), 1);

    // `getblocktxn` returns the transactions asked for; `getdata(kind 4)` the compact form.
    raw.send(&Message::GetBlockTxn(GetBlockTxn {
        block: tip,
        indexes: vec![1],
    }))
    .await;
    let got = raw
        .expect("blocktxn", |m| match m {
            Message::BlockTxn(b) => Some(b),
            _ => None,
        })
        .await;
    assert_eq!(got.txs, vec![pay]);
    raw.send(&Message::GetData(vec![Inv {
        kind: InvKind::CompactBlock,
        hash: tip.0,
    }]))
    .await;
    raw.expect("cmpctblock by getdata", |m| match m {
        Message::CmpctBlock(c) if c.hash() == tip => Some(()),
        _ => None,
    })
    .await;

    // A compact block from the raw peer with a transaction the node lacks: the node asks for
    // it with `getblocktxn` and connects the block once it has it.
    let (unseen, _) = spend_coinbase(&n, 2, |v| vec![TestKey::new(3).out(v - 10_000)]);
    let (header, height) = {
        let st = n.node.state();
        (st.chain.tip().header, st.chain.height())
    };
    let block = build_block(
        n.node.params(),
        &header,
        height + 1,
        header.time + 1,
        &TestKey::new(9).lock(),
        Amount::from_units(10_000),
        vec![unseen.clone()],
    );
    raw.send(&Message::CmpctBlock(Box::new(CompactBlock::from_block(
        &block, 77,
    ))))
    .await;
    let req = raw
        .expect("getblocktxn", |m| match m {
            Message::GetBlockTxn(r) => Some(r),
            _ => None,
        })
        .await;
    assert_eq!(req.block, block.hash());
    assert_eq!(req.indexes, vec![1]);
    raw.send(&Message::BlockTxn(Box::new(BlockTxn {
        block: block.hash(),
        txs: vec![unseen],
    })))
    .await;
    wait_for("the rebuilt block to connect", 20, || {
        n.tip().1 == block.hash()
    })
    .await;
    assert_eq!(score_of(&n, [127, 0, 0, 2]), Some(0));

    // Asking for a transaction past the end of a block is misbehaviour.
    raw.send(&Message::GetBlockTxn(GetBlockTxn {
        block: block.hash(),
        indexes: vec![7],
    }))
    .await;
    assert!(raw.closed_within(10).await, "disconnected");
}

// ---------------------------------------------------------------------------------------------
// [P2P-18]: connection kinds.

/// A node listening on its own loopback address, so it is an address group of its own ([P2P-9]),
/// that makes no automatic connections unless `edit` asks for them.
fn on_ip(last: u8, edit: impl FnOnce(&mut P2pConfig)) -> TestNode {
    TestNode::start(|c| {
        c.listen = Some(SocketAddr::from(([127, 0, 0, last], 0)));
        c.max_outbound = 0;
        c.max_block_relay = 0;
        edit(c);
    })
}

fn of_kind(n: &TestNode, kind: &str) -> Vec<SocketAddr> {
    handshaken(n)
        .into_iter()
        .filter(|p| p.kind == kind)
        .map(|p| p.addr)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_relay_only_connection_carries_blocks_and_nothing_else() {
    // covers: [P2P-8] [P2P-18]
    let a = on_ip(11, |_| {});
    let c = on_ip(12, |c| c.max_block_relay = 1);
    // An address c could learn only from a.
    assert!(
        a.p2p
            .add_address(SocketAddr::from(([127, 0, 0, 13], 9)))
            .unwrap()
    );
    assert!(c.p2p.add_address(a.addr()).unwrap());
    wait_for("the block-relay-only connection", 30, || {
        of_kind(&c, "block-relay-only") == vec![a.addr()]
    })
    .await;
    let seen_by_a = handshaken(&a);
    assert!(!seen_by_a[0].relay, "c asked for no transactions");

    a.mine(101);
    wait_for("c to sync", 30, || c.tip() == a.tip()).await;
    let (pay, _) = spend_coinbase(&a, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
    let txid = a.node.submit_tx(pay).unwrap().txid;
    // Well past the 250 ms announcement batch ([P2P-7]).
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(c.node.state().mempool.get(&txid).is_none());
    let known = c.p2p.node_addresses(1_000).unwrap();
    assert_eq!(known.len(), 1, "c learnt addresses: {known:?}");
    // The payment reaches c only in a block.
    a.mine(1);
    wait_for("the block with the payment", 30, || c.tip() == a.tip()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transaction_on_a_block_relay_only_connection_ends_it() {
    // covers: [P2P-18]
    let listener = tokio::net::TcpListener::bind("127.0.0.14:0").await.unwrap();
    let n = on_ip(15, |c| {
        c.max_block_relay = 1;
        c.v2_transport = false;
    });
    assert!(n.p2p.add_address(listener.local_addr().unwrap()).unwrap());
    let (stream, _) = tokio::time::timeout(Duration::from_secs(30), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut raw = Raw { stream };
    let v = raw
        .expect("version", |m| match m {
            Message::Version(v) => Some(v),
            _ => None,
        })
        .await;
    assert!(
        !v.relay,
        "a block-relay-only connection asks for no transactions"
    );
    raw.send(&Raw::version(7)).await;
    raw.send(&Message::Verack).await;
    let before = until_pong(&mut raw, 99).await;
    assert!(
        !before
            .iter()
            .any(|m| matches!(m, Message::GetAddr | Message::Addr(_))),
        "{before:?}"
    );
    let tx = spend(
        &[OutPoint {
            txid: ltr_primitives::Txid::default(),
            vout: 0,
        }],
        vec![TestKey::new(2).out(1_000)],
    );
    raw.send(&Message::Tx(Box::new(tx))).await;
    assert!(raw.closed_within(5).await);
    assert!(n.p2p.banned().unwrap().is_empty(), "no score");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_feeler_moves_a_new_address_to_tried_and_hangs_up() {
    // covers: [P2P-9] [P2P-18]
    let a = on_ip(16, |_| {});
    let b = on_ip(17, |_| {});
    let c = on_ip(18, |c| {
        c.max_outbound = 1;
        c.timing.feeler = Duration::from_millis(300);
    });
    assert!(c.p2p.add_address(a.addr()).unwrap());
    wait_for("c's one full-relay peer", 30, || {
        of_kind(&c, "outbound") == vec![a.addr()]
    })
    .await;
    assert_eq!(c.p2p.network_info().unwrap().tried_addresses, 1);
    // b goes into the new table; c's only slot is full, so only a feeler can try it.
    assert!(c.p2p.add_address(b.addr()).unwrap());
    wait_for("a feeler to b", 30, || {
        c.p2p.network_info().unwrap().tried_addresses == 2
    })
    .await;
    wait_for("the feeler to hang up", 10, || {
        b.p2p.peers().unwrap().is_empty()
    })
    .await;
    assert_eq!(of_kind(&c, "outbound"), vec![a.addr()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_tip_adds_an_outbound_peer_until_a_block_arrives() {
    // covers: [P2P-18]
    let a = on_ip(19, |_| {});
    let b = on_ip(20, |_| {});
    let c = on_ip(21, |c| {
        c.max_outbound = 1;
        c.timing.stale_tip = Some(Duration::from_secs(3));
    });
    assert!(c.p2p.add_address(a.addr()).unwrap());
    assert!(c.p2p.add_address(b.addr()).unwrap());
    wait_for("a full-relay peer", 30, || {
        of_kind(&c, "outbound").len() == 1
    })
    .await;
    wait_for("a second one once the tip is stale", 30, || {
        of_kind(&c, "outbound").len() == 2
    })
    .await;
    // The block comes from a; b, which never delivered one, is let go.
    a.mine(1);
    wait_for("c to take a's block", 10, || c.tip() == a.tip()).await;
    wait_for("back to one full-relay peer", 2, || {
        of_kind(&c, "outbound") == vec![a.addr()]
    })
    .await;
}

// ---------------------------------------------------------------------------------------------
// [P2P-19]: header pre-sync.

/// The headers of `n`'s active chain from height 1, mined there with test key `key`.
fn mined_headers(n: &TestNode, count: u32, key: u8) -> Vec<ltr_primitives::BlockHeader> {
    n.node
        .generate(count, &TestKey::new(key).lock(), 1_000_000)
        .unwrap();
    let st = n.node.state();
    (1..=count)
        .map(|h| {
            let hash = st.chain.block_hash(h).unwrap();
            st.chain.entry(&hash).unwrap().header
        })
        .collect()
}

/// Wait for a `getheaders` whose locator starts at `head`.
async fn getheaders_from(raw: &mut Raw, head: ltr_primitives::BlockHash) {
    raw.expect("getheaders", |m| match m {
        Message::GetHeaders { locator, .. } if locator.first() == Some(&head) => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_low_work_header_chain_is_checked_but_not_stored() {
    // covers: [P2P-19]
    let n = TestNode::start(|_| {});
    n.mine(20);
    let other = TestNode::start(|_| {});
    let low = mined_headers(&other, 10, 5);
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Headers(low.clone())).await;
    // Ten blocks' work is under the threshold (20 less 6): checked, not stored, not blamed.
    let _ = until_pong(&mut raw, 5).await;
    assert!(n.node.state().chain.entry(&low[0].hash()).is_none());
    assert_eq!(score_of(&n, [127, 0, 0, 2]), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_presynced_chain_is_stored_only_if_served_again_unchanged() {
    // covers: [P2P-19]
    let n = TestNode::start(|c| c.presync_period = 1); // a commitment on every header
    n.mine(2_050);
    let x = mined_headers(&bulk_node(), 2_100, 3);
    // The other chain. Its redownload is caught by the commitments, which are one random bit per
    // header here (a random salt per node): 5 headers all matched with probability 1/32, and the
    // pre-sync was then abandoned (a short batch) with no disconnect and no score. 64 headers
    // miss every bit with probability 2^-64.
    let y = mined_headers(&TestNode::start(|_| {}), 64, 4);
    let genesis = n.node.state().chain.block_hash(0).unwrap();
    let tip_x = x.last().unwrap().hash();

    // A peer that serves another chain on the redownload is caught and scored.
    let mut liar = Raw::connect([127, 0, 0, 2], n.addr()).await;
    liar.handshake().await;
    liar.send(&Message::Headers(x[..2_000].to_vec())).await;
    getheaders_from(&mut liar, x[1_999].hash()).await;
    liar.send(&Message::Headers(x[2_000..].to_vec())).await;
    getheaders_from(&mut liar, genesis).await; // enough work: the redownload
    liar.send(&Message::Headers(y.clone())).await;
    assert!(liar.closed_within(30).await, "a mismatch disconnects");
    assert!(n.node.state().chain.entry(&x[0].hash()).is_none());
    assert!(
        n.p2p
            .banned()
            .unwrap()
            .iter()
            .any(|(ip, _)| *ip == std::net::IpAddr::from([127, 0, 0, 2])),
        "scored 100"
    );

    // An honest peer serves the same chain twice: it is stored and becomes the best header.
    let mut honest = Raw::connect([127, 0, 0, 3], n.addr()).await;
    honest.handshake().await;
    honest.send(&Message::Headers(x[..2_000].to_vec())).await;
    getheaders_from(&mut honest, x[1_999].hash()).await;
    honest.send(&Message::Headers(x[2_000..].to_vec())).await;
    getheaders_from(&mut honest, genesis).await;
    assert!(
        n.node.state().chain.entry(&x[0].hash()).is_none(),
        "nothing stored yet"
    );
    honest.send(&Message::Headers(x[..2_000].to_vec())).await;
    getheaders_from(&mut honest, x[1_999].hash()).await;
    honest.send(&Message::Headers(x[2_000..].to_vec())).await;
    wait_for("the verified chain to be stored", 60, || {
        n.node.state().chain.best_header().hash == tip_x
    })
    .await;
    assert_eq!(score_of(&n, [127, 0, 0, 3]), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_with_stored_headers_and_far_behind_syncs_from_an_honest_peer() {
    // covers: [P2P-19] [P2P-4]
    // A node that has stored some headers asks from its best header's parent on, so the first header of the full
    // answer is one it has. Its chain is below the minimum chain work, so what it gets goes through a pre-sync of
    // more than one message. No longer than that takes: every block costs several writes to the disk, and the
    // tests beside this one wait for the same disk.
    let server = bulk_node();
    server.mine(2_150);
    let work = |h: u32| {
        let st = server.node.state();
        let hash = st.chain.block_hash(h).unwrap();
        st.chain.entry(&hash).unwrap().chainwork
    };
    let minimum = work(2_100);
    let n = TestNode::start_with(
        |nc| {
            nc.chain.flush_every_blocks = 1_000;
            nc.chain.minimum_chain_work = Some(minimum);
        },
        |_| {},
    );
    for h in 1..=50 {
        let block = {
            let st = server.node.state();
            let hash = st.chain.block_hash(h).unwrap();
            st.chain.read_block(&hash).unwrap().unwrap()
        };
        n.node.submit_block(&block).unwrap();
    }
    assert_eq!(n.tip().0, 50);
    n.connect(&server);
    wait_for("the peer's header chain", 60, || {
        n.node.state().chain.best_header().hash == server.tip().1
    })
    .await;
    wait_for("the first of the peer's blocks", 120, || n.tip().0 > 50).await;
    let peers = n.p2p.peers().unwrap();
    assert_eq!(
        peers.iter().map(|p| p.score).collect::<Vec<_>>(),
        [0],
        "the peer is not blamed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_header_of_a_message_passes_the_cheap_checks_before_any_is_handed_on() {
    // covers: [P2P-19] [P2P-4]
    // One header of the message has the wrong `bits`.
    let n = TestNode::start(|_| {});
    n.mine(3);
    let other = TestNode::start(|_| {});
    let good = mined_headers(&other, 6, 5);
    let mut bad = good.clone();
    let last = *bad.last().unwrap();
    bad.push(ltr_primitives::BlockHeader {
        prev_hash: last.hash(),
        time: last.time + 1,
        bits: 0x0300_0001,
        ..last
    });
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Headers(bad)).await;
    assert!(raw.closed_within(10).await, "an invalid header disconnects");
    assert!(
        n.node.state().chain.entry(&good[0].hash()).is_none(),
        "nothing of the message is stored"
    );

    // A header that is only too far ahead in time is not the peer's fault ([BLK-8]): those before it are stored.
    let mut early = good.clone();
    early.push(ltr_primitives::BlockHeader {
        prev_hash: last.hash(),
        time: ltr_node::now() + 100_000,
        ..last
    });
    let mut raw = Raw::connect([127, 0, 0, 3], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Headers(early)).await;
    let _ = until_pong(&mut raw, 6).await;
    assert_eq!(score_of(&n, [127, 0, 0, 3]), Some(0));
    assert_eq!(n.node.state().chain.best_header().hash, last.hash());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_has_a_bounded_number_of_transaction_requests_outstanding() {
    // covers: [P2P-7]
    let n = TestNode::start(|_| {});
    n.mine(1);
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    let inv = |k: u16| -> Vec<Inv> {
        (0..1_000u16)
            .map(|i| {
                let mut b = [7u8; 32];
                b[..2].copy_from_slice(&k.to_le_bytes());
                b[2..4].copy_from_slice(&i.to_le_bytes());
                Inv {
                    kind: InvKind::Tx,
                    hash: ltr_crypto::Hash256::from_bytes(b),
                }
            })
            .collect()
    };
    let asked = |msgs: &[Message]| -> usize {
        msgs.iter()
            .map(|m| match m {
                Message::GetData(v) => v.len(),
                _ => 0,
            })
            .sum()
    };
    // One burst of announcements is asked for whole.
    for k in 0..5 {
        raw.send(&Message::Inv(inv(k))).await;
    }
    let first = until_pong(&mut raw, 1).await;
    assert_eq!(asked(&first), 5_000);
    // Announcements go on being counted by their rate, but none is asked for while all these are open.
    tokio::time::sleep(Duration::from_secs(3)).await;
    raw.send(&Message::Inv(inv(5))).await;
    let then = until_pong(&mut raw, 2).await;
    assert_eq!(asked(&then), 0);
    // Answered requests make room for others.
    tokio::time::sleep(Duration::from_secs(3)).await;
    raw.send(&Message::NotFound(inv(0))).await;
    raw.send(&Message::Inv(inv(6))).await;
    let then = until_pong(&mut raw, 3).await;
    assert!((1..=1_000).contains(&asked(&then)), "{}", asked(&then));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn filter_header_requests_past_a_peers_rate_wait_and_are_all_answered() {
    // covers: [P2P-20] [P2P-11]
    use ltr_p2p::wire::FilterRange;
    let n = TestNode::start_with(
        |c| c.blockfilterindex = true,
        |p| p.filter_reads = (100, 100),
    );
    n.mine(99);
    let node = Arc::clone(&n.node);
    std::thread::spawn(move || node.run_blockfilterindex());
    let index_at = || n.node.blockfilterindex().unwrap().best().map(|b| b.0);
    wait_for("the filter index", 60, || index_at() == Some(n.tip().1)).await;
    let ask = Message::GetCFHeaders(FilterRange {
        filter_type: 0,
        start: 0,
        stop: n.tip().1,
    });
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    let mut other = Raw::connect([127, 0, 0, 3], n.addr()).await;
    other.handshake().await;
    let start = Instant::now();
    // 100 blocks each: the first is paid for at once, the others a second each.
    for _ in 0..5 {
        raw.send(&ask).await;
    }
    // Another peer is not held up.
    other.send(&ask).await;
    let served = |got: &[Message]| {
        got.iter()
            .filter(|m| matches!(m, Message::CFHeaders { hashes, .. } if hashes.len() == 100))
            .count()
    };
    assert_eq!(served(&until_pong(&mut other, 1).await), 1);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(served(&until_pong(&mut raw, 1).await), 5, "none is lost");
    assert!(
        start.elapsed() >= Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_shared_filter_rate_holds_all_peers_and_all_are_answered() {
    // covers: [P2P-20] [P2P-11]
    use ltr_p2p::wire::FilterRange;
    let n = filter_node_with(99, |p| p.filter_reads_all = (50, 100)).await;
    let ask = Message::GetCFHeaders(FilterRange {
        filter_type: 0,
        start: 0,
        stop: n.tip().1,
    });
    let mut raws = Vec::new();
    for host in 2..=4 {
        let mut raw = Raw::connect([127, 0, 0, host], n.addr()).await;
        raw.handshake().await;
        raws.push(raw);
    }
    let mut idle = Raw::connect([127, 0, 0, 5], n.addr()).await;
    idle.handshake().await;
    let served = |got: &[Message]| {
        got.iter()
            .filter(|m| matches!(m, Message::CFHeaders { hashes, .. } if hashes.len() == 100))
            .count()
    };
    let start = Instant::now();
    // 100 blocks each and well within each peer's own rate; the first of all is paid for at once.
    for raw in &mut raws {
        raw.send(&ask).await;
        raw.send(&ask).await;
    }
    // A peer that asks for none is not held up.
    until_pong(&mut idle, 1).await;
    let idle_waited = start.elapsed();
    for raw in &mut raws {
        assert_eq!(served(&until_pong(raw, 1).await), 2, "none is lost");
    }
    let all = start.elapsed();
    assert!(all >= Duration::from_secs(4), "{all:?}");
    assert!(idle_waited < all / 2, "{idle_waited:?} of {all:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_shared_filter_rate_makes_nobody_wait_for_long() {
    // covers: [P2P-20]
    use ltr_p2p::wire::FilterRange;
    // At one block a second, 100 blocks would be paid for after 100 seconds.
    let n = filter_node_with(99, |p| p.filter_reads_all = (1, 1)).await;
    let ask = Message::GetCFHeaders(FilterRange {
        filter_type: 0,
        start: 0,
        stop: n.tip().1,
    });
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    let start = Instant::now();
    raw.send(&ask).await;
    raw.send(&ask).await;
    for _ in 0..2 {
        while !matches!(
            raw.recv(30).await.expect("an answer"),
            Message::CFHeaders { .. }
        ) {}
    }
    assert!(
        start.elapsed() >= Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connecting_again_does_not_pass_by_the_shared_filter_rate() {
    // covers: [P2P-20]
    use ltr_p2p::wire::FilterRange;
    let n = filter_node_with(99, |p| p.filter_reads_all = (20, 100)).await;
    let ask = Message::GetCFHeaders(FilterRange {
        filter_type: 0,
        start: 0,
        stop: n.tip().1,
    });
    // Two requests of 100 blocks each: the second is owed, for 5 seconds.
    let mut first = Raw::connect([127, 0, 0, 2], n.addr()).await;
    first.handshake().await;
    let start = Instant::now();
    first.send(&ask).await;
    first.send(&ask).await;
    until_pong(&mut first, 1).await;
    drop(first);
    // So the first request of a new connection waits as well.
    let mut again = Raw::connect([127, 0, 0, 3], n.addr()).await;
    again.handshake().await;
    again.send(&ask).await;
    while !matches!(
        again.recv(30).await.expect("an answer"),
        Message::CFHeaders { .. }
    ) {}
    assert!(
        start.elapsed() >= Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

/// A node keeping compact block filters, `blocks` long, its index caught up.
async fn filter_node(blocks: u32) -> TestNode {
    filter_node_with(blocks, |_| {}).await
}

/// [`filter_node`] with its P2P settings changed.
async fn filter_node_with(blocks: u32, p2p: impl FnOnce(&mut P2pConfig)) -> TestNode {
    let n = TestNode::start_with(|c| c.blockfilterindex = true, p2p);
    n.mine(blocks);
    let node = Arc::clone(&n.node);
    std::thread::spawn(move || node.run_blockfilterindex());
    let index_at = || n.node.blockfilterindex().unwrap().best().map(|b| b.0);
    wait_for("the filter index", 60, || index_at() == Some(n.tip().1)).await;
    n
}

fn filter_of(
    n: &TestNode,
    h: u32,
) -> (
    ltr_primitives::BlockHash,
    ltr_node::blockfilterindex::BlockFilter,
) {
    let hash = n.node.state().chain.block_hash(h).unwrap();
    (
        hash,
        n.node
            .blockfilterindex()
            .unwrap()
            .get(&hash)
            .unwrap()
            .unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compact_block_filters_are_served_to_light_clients() {
    // covers: [P2P-20]
    use ltr_p2p::wire::{FilterRange, SERVICE_FILTERS};
    use ltr_primitives::filter::filter_hash;
    let n = filter_node(1_004).await;
    let (_, tip) = n.tip();

    // The service bit is set.
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.send(&Raw::version(1)).await;
    let services = raw
        .expect("version", |m| match m {
            Message::Version(v) => Some(v.services),
            _ => None,
        })
        .await;
    assert_eq!(services & SERVICE_FILTERS, SERVICE_FILTERS);
    raw.send(&Message::Verack).await;

    // getcfilters: heights 1,001 to 1,004, in order.
    raw.send(&Message::GetCFilters(FilterRange {
        filter_type: 0,
        start: 1_001,
        stop: tip,
    }))
    .await;
    for h in 1_001..=1_004 {
        let (hash, want) = filter_of(&n, h);
        let (block, filter) = raw
            .expect("cfilter", |m| match m {
                Message::CFilter {
                    filter_type: 0,
                    block,
                    filter,
                } => Some((block, filter)),
                _ => None,
            })
            .await;
        assert_eq!((block, &filter), (hash, &want.filter), "height {h}");
    }

    // getcfheaders: the header before the start and the filter hashes, which chain to the tip's.
    raw.send(&Message::GetCFHeaders(FilterRange {
        filter_type: 0,
        start: 1_000,
        stop: tip,
    }))
    .await;
    let (previous, hashes) = raw
        .expect("cfheaders", |m| match m {
            Message::CFHeaders {
                previous,
                hashes,
                stop,
                ..
            } if stop == tip => Some((previous, hashes)),
            _ => None,
        })
        .await;
    assert_eq!(previous, filter_of(&n, 999).1.header);
    assert_eq!(hashes.len(), 5);
    let mut header = previous;
    for (i, fh) in hashes.iter().enumerate() {
        let want = filter_of(&n, 1_000 + u32::try_from(i).unwrap()).1;
        assert_eq!(*fh, filter_hash(&want.filter));
        header = ltr_primitives::filter::filter_header(fh, &header);
    }
    assert_eq!(header, filter_of(&n, 1_004).1.header);

    // getcfcheckpt: the header at 1,000.
    raw.send(&Message::GetCFCheckpt {
        filter_type: 0,
        stop: tip,
    })
    .await;
    let headers = raw
        .expect("cfcheckpt", |m| match m {
            Message::CFCheckpt { headers, .. } => Some(headers),
            _ => None,
        })
        .await;
    assert_eq!(headers, vec![filter_of(&n, 1_000).1.header]);

    // An unknown stop is ignored; the connection stays.
    let unknown = ltr_primitives::BlockHash(ltr_crypto::Hash256::from_bytes([9; 32]));
    raw.send(&Message::GetCFCheckpt {
        filter_type: 0,
        stop: unknown,
    })
    .await;
    let after = until_pong(&mut raw, 7).await;
    assert!(
        after
            .iter()
            .all(|m| !matches!(m, Message::CFCheckpt { .. })),
        "{after:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn filter_requests_that_cannot_be_served_end_the_connection() {
    // covers: [P2P-20]
    use ltr_p2p::wire::FilterRange;
    let n = filter_node(1_004).await;
    let (_, tip) = n.tip();
    // More than 1,000 filters, a start past the stop, or another type ends the connection.
    let bad = [
        Message::GetCFilters(FilterRange {
            filter_type: 0,
            start: 0,
            stop: tip,
        }),
        Message::GetCFHeaders(FilterRange {
            filter_type: 0,
            start: 1_005,
            stop: tip,
        }),
        Message::GetCFCheckpt {
            filter_type: 1,
            stop: tip,
        },
    ];
    for (i, m) in bad.iter().enumerate() {
        let mut raw = Raw::connect([127, 0, 0, 3 + u8::try_from(i).unwrap()], n.addr()).await;
        raw.handshake().await;
        raw.send(m).await;
        assert!(raw.closed_within(5).await, "{}", m.command());
    }

    // A node that keeps no filters does not serve them.
    let plain = TestNode::start(|_| {});
    let mut raw = Raw::connect([127, 0, 0, 9], plain.addr()).await;
    raw.handshake().await;
    let genesis = plain.node.state().chain.block_hash(0).unwrap();
    raw.send(&Message::GetCFCheckpt {
        filter_type: 0,
        stop: genesis,
    })
    .await;
    assert!(raw.closed_within(5).await);
}
/// A SOCKS5 proxy for tests: it records each CONNECT (target, username) and relays the bytes, or
/// refuses every CONNECT with "connection refused" when `refuse` is set.
async fn socks5_proxy(
    refuse: bool,
) -> (
    SocketAddr,
    Arc<std::sync::Mutex<Vec<(SocketAddr, Vec<u8>)>>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = listener.accept().await else {
                return;
            };
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut b = [0u8; 3];
                c.read_exact(&mut b).await.ok()?;
                c.write_all(&[5, 2]).await.ok()?;
                let mut v = [0u8; 2];
                c.read_exact(&mut v).await.ok()?;
                let mut user = vec![0u8; usize::from(v[1])];
                c.read_exact(&mut user).await.ok()?;
                let mut pl = [0u8; 1];
                c.read_exact(&mut pl).await.ok()?;
                let mut pass = vec![0u8; usize::from(pl[0])];
                c.read_exact(&mut pass).await.ok()?;
                c.write_all(&[1, 0]).await.ok()?;
                let mut head = [0u8; 4];
                c.read_exact(&mut head).await.ok()?;
                assert_eq!(head[3], 1, "an IPv4 target");
                let mut ip = [0u8; 4];
                c.read_exact(&mut ip).await.ok()?;
                let mut port = [0u8; 2];
                c.read_exact(&mut port).await.ok()?;
                let target = SocketAddr::from((ip, u16::from_be_bytes(port)));
                log.lock().unwrap().push((target, user));
                if refuse {
                    c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await.ok()?;
                    return Some(());
                }
                let mut up = TcpStream::connect(target).await.ok()?;
                c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await.ok()?;
                tokio::io::copy_bidirectional(&mut c, &mut up).await.ok()?;
                Some(())
            });
        }
    });
    (addr, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_a_proxy_every_outbound_connection_goes_through_it() {
    // covers: [P2P-21]
    let second = TestNode::start(|_| {});
    let third = TestNode::start(|_| {});
    let (proxy, seen) = socks5_proxy(false).await;
    let proxied = TestNode::start(|cfg| cfg.proxy = Some(proxy));
    proxied.connect(&second);
    proxied.connect(&third);
    wait_for("two handshakes through the proxy", 20, || {
        handshaken(&proxied).len() == 2
    })
    .await;
    let log = seen.lock().unwrap().clone();
    let targets: Vec<SocketAddr> = log.iter().map(|l| l.0).collect();
    assert!(
        targets.contains(&second.addr()) && targets.contains(&third.addr()),
        "{targets:?}"
    );
    // Fresh credentials per connection: Tor isolates each peer on its own circuit.
    assert_ne!(log[0].1, log[1].1);

    // A proxy that refuses: no connection at all, and no direct one either.
    let target = TestNode::start(|_| {});
    let (proxy, seen) = socks5_proxy(true).await;
    let refused = TestNode::start(|cfg| cfg.proxy = Some(proxy));
    refused.connect(&target);
    wait_for("the proxy to be asked", 20, || {
        !seen.lock().unwrap().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(handshaken(&refused).is_empty());
    assert!(
        target.p2p.peers().unwrap().is_empty(),
        "no direct connection"
    );
}

/// Found by the node-ops review: a peer reached through the proxy that closed after the v2 hello
/// was reconnected for v1 directly, outside the proxy, showing it the node's own address.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_v1_reconnect_goes_through_the_proxy_too() {
    // covers: [P2P-21] [P2P-14] [P2P-26]
    use std::sync::atomic::{AtomicUsize, Ordering};
    // A v1-only peer, as the node sees one: it reads the first bytes and hangs up.
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_addr = target.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((mut c, _)) = target.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut b = [0u8; 64];
                let _ = c.read(&mut b).await;
            });
        }
    });
    let (proxy, seen) = socks5_proxy(false).await;
    let n = TestNode::start(|cfg| {
        cfg.proxy = Some(proxy);
        cfg.addnode = vec![target_addr];
    });
    wait_for("a v1 reconnect through the proxy", 20, || {
        seen.lock().unwrap().len() >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let proxied = seen.lock().unwrap().len();
    let reached = accepted.load(Ordering::SeqCst);
    // The proxy records each CONNECT before it connects on: every connection the target saw
    // came through it.
    assert!(
        reached <= seen.lock().unwrap().len(),
        "{reached} connections reached the peer, {proxied} through the proxy"
    );
    assert!(handshaken(&n).is_empty());
}

fn onion(key: u8) -> ltr_p2p::overlay::Overlay {
    ltr_p2p::overlay::Overlay {
        net: ltr_p2p::overlay::Net::Tor,
        key: [key; 32],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn onion_addresses_travel_in_addrnet_and_never_in_addr() {
    // covers: [P2P-22]
    use ltr_p2p::wire::{PeerAddr, TimedAddr2};
    let own = onion(1);
    let n = TestNode::start(|c| c.external = vec![(own, 47333)]);
    // A peer that reads addrnet hears this node's own onion address after the handshake.
    let mut v2 = Raw::connect([127, 0, 0, 2], n.addr()).await;
    v2.handshake_addrnet().await;
    let first = v2
        .expect("addrnet", |m| match m {
            Message::AddrV2(l) => Some(l),
            _ => None,
        })
        .await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].addr, PeerAddr::Overlay(own, 47333));

    // It learns an onion address and an IP from that peer.
    let now = ltr_node::now();
    let learned = onion(2);
    v2.send(&Message::AddrV2(vec![
        TimedAddr2 {
            time: now,
            services: 1,
            addr: PeerAddr::Overlay(learned, 47333),
        },
        TimedAddr2 {
            time: now,
            services: 1,
            addr: PeerAddr::Ip(SocketAddr::from(([8, 8, 8, 8], 47333))),
        },
    ]))
    .await;
    let _ = until_pong(&mut v2, 3).await;

    // Another addrnet peer gets both back from getaddr, the onion by name.
    let mut other = Raw::connect([127, 0, 0, 3], n.addr()).await;
    other.handshake_addrnet().await;
    other.send(&Message::GetAddr).await;
    let got = other
        .expect("addrnet answer", |m| match m {
            Message::AddrV2(l) if l.len() >= 2 => Some(l),
            _ => None,
        })
        .await;
    let addrs: Vec<PeerAddr> = got.iter().map(|a| a.addr).collect();
    assert!(
        addrs.contains(&PeerAddr::Overlay(learned, 47333)),
        "{addrs:?}"
    );
    assert!(addrs.contains(&PeerAddr::Ip(SocketAddr::from(([8, 8, 8, 8], 47333)))));

    // A peer that reads only addr gets the IP and never an internal address.
    let mut v1 = Raw::connect([127, 0, 0, 4], n.addr()).await;
    v1.handshake().await;
    v1.send(&Message::GetAddr).await;
    let list = v1
        .expect("addr answer", |m| match m {
            Message::Addr(l) => Some(l),
            _ => None,
        })
        .await;
    assert!(
        list.iter()
            .any(|a| a.addr == SocketAddr::from(([8, 8, 8, 8], 47333)))
    );
    assert!(
        list.iter()
            .all(|a| ltr_p2p::overlay::internal_net(&a.addr.ip()).is_none()),
        "{list:?}"
    );
    // And an addr message cannot claim an internal address.
    let fake = SocketAddr::new(std::net::IpAddr::V6(onion(3).internal_ip()), 47333);
    v1.send(&Message::Addr(vec![ltr_p2p::wire::TimedAddr {
        time: now,
        services: 1,
        addr: fake,
    }]))
    .await;
    let _ = until_pong(&mut v1, 4).await;
    assert_eq!(n.p2p.network_info().unwrap().known_addresses, 2);
}

/// A SOCKS5 proxy for tests that connects host names by `names` and records them.
async fn socks5_names(
    names: std::collections::HashMap<String, SocketAddr>,
) -> (SocketAddr, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let names = Arc::new(names);
    tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = listener.accept().await else {
                return;
            };
            let (log, names) = (Arc::clone(&log), Arc::clone(&names));
            tokio::spawn(async move {
                let mut b = [0u8; 3];
                c.read_exact(&mut b).await.ok()?;
                c.write_all(&[5, 2]).await.ok()?;
                let mut v = [0u8; 2];
                c.read_exact(&mut v).await.ok()?;
                let mut skip = vec![0u8; usize::from(v[1])];
                c.read_exact(&mut skip).await.ok()?;
                let mut pl = [0u8; 1];
                c.read_exact(&mut pl).await.ok()?;
                let mut skip = vec![0u8; usize::from(pl[0])];
                c.read_exact(&mut skip).await.ok()?;
                c.write_all(&[1, 0]).await.ok()?;
                let mut head = [0u8; 5];
                c.read_exact(&mut head).await.ok()?;
                assert_eq!(head[3], 3, "a host name");
                let mut name = vec![0u8; usize::from(head[4])];
                c.read_exact(&mut name).await.ok()?;
                let mut port = [0u8; 2];
                c.read_exact(&mut port).await.ok()?;
                let name = String::from_utf8(name).ok()?;
                log.lock().unwrap().push(name.clone());
                let target = *names.get(&name)?;
                let mut up = TcpStream::connect(target).await.ok()?;
                c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await.ok()?;
                tokio::io::copy_bidirectional(&mut c, &mut up).await.ok()?;
                Some(())
            });
        }
    });
    (addr, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_onion_peer_is_dialled_by_name_through_the_onion_proxy() {
    // covers: [P2P-22]
    let hidden = TestNode::start(|_| {});
    let name = onion(7);
    let (proxy, seen) = socks5_names([(name.name(), hidden.addr())].into_iter().collect()).await;
    let internal = SocketAddr::new(std::net::IpAddr::V6(name.internal_ip()), 47333);
    let n = TestNode::start(|c| {
        c.onion_proxy = Some(proxy);
        c.overlays = vec![name];
        c.addnode = vec![internal];
    });
    wait_for("a handshake through the onion proxy", 20, || {
        handshaken(&n).len() == 1
    })
    .await;
    assert_eq!(*seen.lock().unwrap(), vec![name.name()]);

    // Without a proxy for onions, the address is never dialled.
    let no_proxy = TestNode::start(|c| {
        c.overlays = vec![name];
        c.addnode = vec![internal];
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(handshaken(&no_proxy).is_empty());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------------
// [P2P-31]: the onion service through Tor's control port.

/// A stand-in for Tor's control port: no authentication (loopback), and `ADD_ONION` answered with
/// `service`. While `up` is false it closes every connection at once; `cut` closes the open
/// ones. Every line it is sent is recorded. No Tor runs.
struct ControlStandIn {
    addr: SocketAddr,
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    up: Arc<std::sync::atomic::AtomicBool>,
    cut: Arc<tokio::sync::Notify>,
}

async fn control_stand_in(service: ltr_p2p::overlay::Overlay) -> ControlStandIn {
    use std::sync::atomic::Ordering;
    use tokio::io::AsyncBufReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let up = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let cut = Arc::new(tokio::sync::Notify::new());
    let (log, is_up, cutter) = (Arc::clone(&seen), Arc::clone(&up), Arc::clone(&cut));
    let id = service.name().trim_end_matches(".onion").to_owned();
    tokio::spawn(async move {
        loop {
            let Ok((c, _)) = listener.accept().await else {
                return;
            };
            if !is_up.load(Ordering::SeqCst) {
                continue; // dropped: closed at once
            }
            let (log, cutter, id) = (Arc::clone(&log), Arc::clone(&cutter), id.clone());
            tokio::spawn(async move {
                let (rd, mut wr) = c.into_split();
                let mut rd = tokio::io::BufReader::new(rd);
                let key = format!("ED25519-V3:{}==", "B".repeat(86));
                loop {
                    let mut line = String::new();
                    tokio::select! {
                        r = rd.read_line(&mut line) => if r.ok()? == 0 { return Some(()) },
                        () = cutter.notified() => return Some(()),
                    }
                    let line = line.trim_end().to_owned();
                    log.lock().unwrap().push(line.clone());
                    let answer = if line == "PROTOCOLINFO 1" {
                        "250-PROTOCOLINFO 1\r\n250-AUTH METHODS=NULL\r\n250 OK\r\n".to_owned()
                    } else if line == "AUTHENTICATE" {
                        "250 OK\r\n".to_owned()
                    } else if line.starts_with("ADD_ONION NEW:ED25519-V3 ") {
                        format!("250-ServiceID={id}\r\n250-PrivateKey={key}\r\n250 OK\r\n")
                    } else if line.starts_with(&format!("ADD_ONION {key} ")) {
                        format!("250-ServiceID={id}\r\n250 OK\r\n")
                    } else {
                        "510 Unrecognized command\r\n".to_owned()
                    };
                    wr.write_all(answer.as_bytes()).await.ok()?;
                }
            });
        }
    });
    ControlStandIn {
        addr,
        seen,
        up,
        cut,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_onion_service_tor_publishes_is_advertised_while_it_is_up() {
    // covers: [P2P-31] [P2P-22] [P2P-27]
    use ltr_p2p::wire::PeerAddr;
    use std::sync::atomic::Ordering;
    let service = onion(5);
    let tor = control_stand_in(service).await;
    let dir = tempfile::tempdir().unwrap();
    let n = TestNode::start(|c| c.onion_listen = Some("127.0.0.1:0".parse().unwrap()));
    let onion_listener = n.p2p.onion_local_addr().unwrap();
    let mut cfg = ltr_p2p::torcontrol::Config::new(
        tor.addr,
        dir.path().join(ltr_p2p::torcontrol::KEY_FILE),
        47_333,
    );
    cfg.timing.backoff_min = Duration::from_millis(100);
    cfg.timing.backoff_max = Duration::from_millis(200);
    n.p2p
        .start_tor_control(cfg, None, &Handle::current())
        .unwrap();
    wait_for("the onion service", 10, || {
        n.p2p.own_overlays().unwrap() == [(service, 47_333)]
    })
    .await;
    // Tor was told to send the service's connections to the onion listener.
    assert!(
        tor.seen.lock().unwrap().contains(&format!(
            "ADD_ONION NEW:ED25519-V3 Port=47333,{onion_listener}"
        )),
        "{:?}",
        tor.seen.lock().unwrap()
    );
    // A peer arriving through the service is an onion peer and hears the name after the handshake.
    let mut via_tor = Raw::connect([127, 0, 0, 2], onion_listener).await;
    via_tor.handshake_addrnet().await;
    let own = via_tor
        .expect("addrnet", |m| match m {
            Message::AddrV2(l) => Some(l),
            _ => None,
        })
        .await;
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].addr, PeerAddr::Overlay(service, 47_333));
    wait_for("the onion peer", 10, || networks_of(&n) == ["onion"]).await;

    // Tor goes away: the service went with the connection, and is no longer advertised.
    tor.up.store(false, Ordering::SeqCst);
    tor.cut.notify_waiters();
    wait_for("the service withdrawn", 10, || {
        n.p2p.own_overlays().unwrap().is_empty()
    })
    .await;
    // Tor is back: the same service, with the saved key.
    tor.up.store(true, Ordering::SeqCst);
    wait_for("the service again", 10, || {
        n.p2p.own_overlays().unwrap() == [(service, 47_333)]
    })
    .await;
    let adds: Vec<String> = tor
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("ADD_ONION"))
        .cloned()
        .collect();
    assert_eq!(adds.len(), 2, "{adds:?}");
    assert!(adds[1].starts_with("ADD_ONION ED25519-V3:"), "{adds:?}");
}

// ---------------------------------------------------------------------------------------------
// [P2P-23]: bootstrapping.

fn outbound_peers(n: &TestNode) -> usize {
    n.p2p
        .peers()
        .unwrap()
        .iter()
        .filter(|p| p.kind == "outbound" && p.handshake_done)
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_node_finds_its_first_peer_through_a_dns_seed() {
    // covers: [P2P-23]
    let a = TestNode::start(|_| {});
    let seed = format!("localhost:{}", a.addr().port());
    let b = TestNode::start(|c| c.dns_seeds = vec![seed]);
    wait_for("an outbound peer from the DNS seed", 30, || {
        outbound_peers(&b) == 1
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fixed_seeds_are_tried_when_no_outbound_peer_arrives() {
    // covers: [P2P-23]
    let a = TestNode::start(|_| {});
    let b = TestNode::start(|c| {
        c.fixed_seeds = vec![a.addr()];
        c.timing.fixed_seeds_after = Duration::from_secs(2);
    });
    // Not before the delay ...
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(b.p2p.node_addresses(10).unwrap().len(), 0);
    // ... then once.
    wait_for("an outbound peer from the fixed seeds", 30, || {
        outbound_peers(&b) == 1
    })
    .await;
}

/// An address where nothing listens: the port of a listener just closed.
fn closed(ip: &str) -> SocketAddr {
    std::net::TcpListener::bind((ip, 0))
        .unwrap()
        .local_addr()
        .unwrap()
}

/// The addresses in the `peers.dat` of the node in `dir` that are still worth trying two minutes from
/// now (one tried in the last minute always is).
fn worth_trying(dir: &std::path::Path) -> std::collections::HashSet<SocketAddr> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 120;
    let bytes = std::fs::read(dir.join("regtest").join("peers.dat")).unwrap();
    ltr_p2p::addrman::AddrMan::deserialize(&bytes, now)
        .unwrap()
        .sample(&mut ltr_p2p::util::Rng::new(), now, 1_000)
        .iter()
        .map(|a| a.addr)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_without_a_network_uses_up_no_address_and_the_next_start_connects() {
    // covers: [P2P-9] [P2P-21] [P2P-23]
    // Nothing can be reached at the first start: no network, a proxy that is off, or a proxy that
    // answers and reaches nobody (Tor while it has no network itself).
    for way in ["direct", "proxy off", "proxy without a network"] {
        let dir = tempfile::tempdir().unwrap();
        let start = |edit: &dyn Fn(&mut P2pConfig)| {
            TestNode::start_with(
                |nc| nc.datadir = dir.path().to_path_buf(),
                |c| {
                    c.listen = None;
                    edit(c);
                },
            )
        };
        let seed = closed("127.0.0.1");
        let proxy = match way {
            "direct" => None,
            "proxy off" => Some(closed("127.0.0.1")),
            _ => Some(socks5_proxy(true).await.0),
        };
        let n = start(&|c| {
            c.proxy = proxy;
            c.fixed_seeds = vec![seed];
            c.timing.fixed_seeds_after = Duration::from_millis(200);
        });
        wait_for("the seed in the table", 10, || {
            let known = n.p2p.node_addresses(10).unwrap();
            known.iter().any(|a| a.addr == seed)
        })
        .await;
        // Another port when the address falls on a slot that is taken, which happens by chance.
        let others: Vec<SocketAddr> = (2..8)
            .map(|i| {
                std::iter::repeat_with(|| closed(&format!("127.0.0.{i}")))
                    .take(20)
                    .find(|a| n.p2p.add_address(*a).unwrap())
                    .unwrap()
            })
            .collect();
        // Two dials a second at least: each address several times.
        tokio::time::sleep(Duration::from_secs(12)).await;
        assert_eq!(outbound_peers(&n), 0);
        drop(n);
        let left = worth_trying(dir.path());
        assert!(
            left.contains(&seed) && others.iter().all(|a| left.contains(a)),
            "{way}: {left:?}"
        );

        // The next start has a network, and finds the seed from its file alone.
        let peer = TestNode::start(|c| c.listen = Some(seed));
        let proxy = if proxy.is_some() {
            Some(socks5_proxy(false).await.0)
        } else {
            None
        };
        let n = start(&|c| c.proxy = proxy);
        wait_for(way, 40, || outbound_peers(&n) == 1).await;
        assert_eq!(peer.p2p.peers().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_seed_that_was_given_up_is_tried_again() {
    // covers: [P2P-9] [P2P-23]
    use ltr_p2p::addrman::AddrMan;
    let peer = TestNode::start(|_| {});
    let seed = peer.addr();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // The seed as a node saved it that was started without a network: tried 30 times an hour ago,
    // never reached. The entry is the last thing in the file, before the empty list of names:
    // last try, last success (8 bytes each), attempts (4), tried (1).
    let mut am = AddrMan::new([7; 32]);
    let t = ltr_p2p::TimedAddr {
        time: now,
        services: 1,
        addr: seed,
    };
    assert!(am.add(&t, &seed.ip(), now));
    let mut bytes = am.serialize();
    let end = bytes.len() - 1;
    bytes[end - 21..end - 13].copy_from_slice(&(now - 3_600).to_le_bytes());
    bytes[end - 5..end - 1].copy_from_slice(&30u32.to_le_bytes());
    let mut rng = ltr_p2p::util::Rng::new();
    let given_up = AddrMan::deserialize(&bytes, now).unwrap();
    assert_eq!(given_up.len(), 1);
    assert_eq!(given_up.select(&mut rng, now, |_| false), None);

    // The earlier format, whose counts say nothing, needs no seed list. In today's the count holds,
    // and the seed list, looked at again while the node is alone, gives the address another chance.
    for (magic, seeds) in [(b"LTRPEER2", vec![]), (b"LTRPEER3", vec![seed])] {
        bytes[..8].copy_from_slice(magic);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("regtest")).unwrap();
        std::fs::write(dir.path().join("regtest").join("peers.dat"), &bytes).unwrap();
        let n = TestNode::start_with(
            |nc| nc.datadir = dir.path().to_path_buf(),
            |c| {
                c.listen = None;
                c.fixed_seeds.clone_from(&seeds);
                c.timing.fixed_seeds_after = Duration::from_secs(1);
            },
        );
        wait_for("the seed", 30, || outbound_peers(&n) == 1).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dead_address_among_living_ones_is_given_up() {
    // covers: [P2P-9]
    let dir = tempfile::tempdir().unwrap();
    let peer = TestNode::start(|_| {});
    let dead: Vec<SocketAddr> = (2..5).map(|i| closed(&format!("127.0.0.{i}"))).collect();
    let n = TestNode::start_with(
        |nc| nc.datadir = dir.path().to_path_buf(),
        |c| {
            c.listen = None;
            c.timing.ping_interval = Duration::from_millis(200);
        },
    );
    assert!(n.p2p.add_address(peer.addr()).unwrap());
    wait_for("the living peer", 20, || outbound_peers(&n) == 1).await;
    for a in &dead {
        assert!(n.p2p.add_address(*a).unwrap());
    }
    // Two dials a second at least, three failures each.
    tokio::time::sleep(Duration::from_secs(15)).await;
    drop(n);
    assert_eq!(worth_trying(dir.path()), [peer.addr()].into());
}

/// A listener that closes every connection at once, and how many it took.
async fn closes_at_once(ip: &str) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&taken);
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    (addr, taken)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_address_that_keeps_failing_is_dialled_ever_less_often() {
    // covers: [P2P-9]
    use std::sync::atomic::Ordering::SeqCst;
    let (bad, taken) = closes_at_once("127.0.0.2").await;
    let n = TestNode::start(|c| {
        c.listen = None;
        // One connection for each dial.
        c.v2_transport = false;
    });
    assert!(n.p2p.add_address(bad).unwrap());
    tokio::time::sleep(Duration::from_secs(16)).await;
    // After 0, 0.5, 1.5, 3.5, 7.5 and 15.5 s and up to a second more each time, not every second.
    let dials = taken.load(SeqCst);
    assert!((4..=6).contains(&dials), "{dials} dials in 16 s");

    // Others are dialled at once meanwhile, and the first that answers ends the wait.
    let peer = TestNode::start(|_| {});
    let start = Instant::now();
    assert!(n.p2p.add_address(peer.addr()).unwrap());
    wait_for("the other address", 5, || outbound_peers(&n) >= 1).await;
    wait_for("the end of the wait", 5, || taken.load(SeqCst) > dials).await;
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// A peer that completes the handshake and then sends a malformed message, each time it is dialled;
/// and when that was.
async fn misbehaves(ip: &str) -> (SocketAddr, Arc<std::sync::Mutex<Vec<Instant>>>) {
    let listener = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dialled = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&dialled);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            log.lock().unwrap().push(Instant::now());
            tokio::spawn(async move {
                let mut raw = Raw { stream };
                raw.handshake().await;
                // An empty inventory with a byte too many: length and checksum fit.
                let mut bad = frame(MAGIC, &Message::Inv(vec![]));
                bad.push(0);
                let len = u32::try_from(bad.len() - 24).unwrap();
                bad[16..20].copy_from_slice(&len.to_le_bytes());
                let sum = ltr_crypto::hash::sha256d(&bad[24..]);
                bad[20..24].copy_from_slice(&sum.as_bytes()[..4]);
                let _ = raw.stream.write_all(&bad).await;
                raw.closed_within(20).await;
            });
        }
    });
    (addr, dialled)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_answers_through_a_proxy_cannot_have_an_address_discouraged() {
    // covers: [P2P-10] [P2P-21]
    let redial = Duration::from_secs(3);
    let start = |proxy: Option<SocketAddr>, onion_proxy: Option<SocketAddr>| {
        TestNode::start(|c| {
            c.listen = None;
            c.v2_transport = false;
            c.proxy = proxy;
            c.onion_proxy = onion_proxy;
            c.timing.redial = redial;
        })
    };
    // Reached directly, the address is the peer's.
    let (bad, dialled) = misbehaves("127.0.0.2").await;
    let n = start(None, None);
    assert!(n.p2p.add_address(bad).unwrap());
    wait_for("the discouragement", 10, || {
        n.p2p.banned().unwrap().len() == 1
    })
    .await;
    assert_eq!(dialled.lock().unwrap().len(), 1);

    // Through a proxy it may be the exit's doing: nothing is discouraged, and the address is dialled
    // again, but not at once, whether the node chose it or the operator did.
    for manual in [false, true] {
        let (bad, dialled) = misbehaves("127.0.0.3").await;
        let n = start(Some(socks5_proxy(false).await.0), None);
        if manual {
            n.p2p.add_node(bad, AddNode::Add).unwrap().unwrap();
        } else {
            assert!(n.p2p.add_address(bad).unwrap());
        }
        wait_for("the second dial", 20, || dialled.lock().unwrap().len() >= 2).await;
        let at = dialled.lock().unwrap().clone();
        assert!(at[1] - at[0] >= redial, "{:?}", at[1] - at[0]);
        assert_eq!(n.p2p.banned().unwrap().len(), 0);
    }

    // An onion address is its peer's key: no exit answers for it.
    let (bad, _) = misbehaves("127.0.0.4").await;
    let name = onion(12);
    let (proxy, _) = socks5_names([(name.name(), bad)].into_iter().collect()).await;
    let n = start(None, Some(proxy));
    n.p2p.register_overlay(name).unwrap();
    n.p2p
        .add_node(
            SocketAddr::new(name.internal_ip().into(), 47_573),
            AddNode::Add,
        )
        .unwrap()
        .unwrap();
    wait_for("the discouragement of the onion address", 10, || {
        n.p2p.banned().unwrap().len() == 1
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_discouraged_seed_is_tried_again_by_a_node_without_peers() {
    // covers: [P2P-10] [P2P-23]
    // As an earlier version left it: the fixed seed discouraged for what a proxy's exit did.
    let peer = TestNode::start(|_| {});
    let seed = peer.addr();
    let until = ltr_node::now() + 24 * 60 * 60;
    for banned in [false, true] {
        let mut bans = ltr_p2p::banlist::BanList::default();
        if banned {
            bans.ban(seed.ip(), until);
        } else {
            bans.discourage(seed.ip(), until);
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("regtest")).unwrap();
        std::fs::write(
            dir.path().join("regtest").join("banlist.dat"),
            bans.serialize(),
        )
        .unwrap();
        let proxy = socks5_proxy(false).await.0;
        let n = TestNode::start_with(
            |nc| nc.datadir = dir.path().to_path_buf(),
            |c| {
                c.listen = None;
                c.proxy = Some(proxy);
                c.fixed_seeds = vec![seed];
                c.timing.fixed_seeds_after = Duration::from_millis(500);
            },
        );
        if banned {
            // The operator's own ban stays.
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert_eq!(outbound_peers(&n), 0);
            assert_eq!(n.p2p.banned().unwrap().len(), 1);
        } else {
            wait_for("the seed", 20, || outbound_peers(&n) == 1).await;
            assert_eq!(n.p2p.banned().unwrap().len(), 0);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_alone_looks_its_seeds_up_again() {
    // covers: [P2P-23]
    // The first lookup finds nothing (no network yet); a later one does, without a restart.
    let peer = TestNode::start(|_| {});
    let seed = peer.addr();
    let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&lookups);
    let n = TestNode::start(|c| {
        c.dns_seeds = vec!["dns-seed.invalid".into()];
        c.dns_resolver = ltr_p2p::seeds::Resolver::new(move |_, _| {
            if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                Vec::new()
            } else {
                vec![seed]
            }
        });
        c.timing.fixed_seeds_after = Duration::from_millis(500);
    });
    wait_for("the seed", 30, || outbound_peers(&n) == 1).await;
    // With a peer it asks no more.
    let asked = lookups.load(std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(lookups.load(std::sync::atomic::Ordering::SeqCst), asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tor_only_node_finds_its_first_peer_through_an_onion_seed_by_the_proxy_alone() {
    // covers: [P2P-23] [OPS-2]
    use ltr_p2p::onlynet::Reach;
    // The onion seed (reached through the proxy by name), and clearnet seeds it must never reach.
    let hidden = TestNode::start(|_| {});
    let clear_seed = TestNode::start(|_| {});
    let seed = onion(11);
    let (proxy, seen) = socks5_names([(seed.name(), hidden.addr())].into_iter().collect()).await;
    let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = {
        let lookups = Arc::clone(&lookups);
        ltr_p2p::seeds::Resolver::new(move |host, port| {
            lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ltr_p2p::seeds::resolve(host, port)
        })
    };
    // What `latarisd --tor-only` sets, with a test seed list in place of the network's (empty) one.
    let n = TestNode::start(|c| {
        c.listen = None;
        c.onlynet = vec![Reach::Onion];
        c.proxy = Some(proxy);
        c.onion_proxy = Some(proxy);
        c.dns_resolver = counting;
        c.dns_seeds = vec![format!("localhost:{}", clear_seed.addr().port())];
        c.fixed_seeds = vec![clear_seed.addr()];
        c.timing.fixed_seeds_after = Duration::from_millis(500);
        c.add_onion_seeds(&[(seed, 47_333)]);
    });
    wait_for("an outbound peer from the onion seed", 30, || {
        outbound_peers(&n) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(networks_of(&n), ["onion"]);
    let asked = seen.lock().unwrap().clone();
    assert!(
        !asked.is_empty() && asked.iter().all(|s| *s == seed.name()),
        "only the onion seed, by name, through the proxy: {asked:?}"
    );
    assert_eq!(
        lookups.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no DNS name looked up"
    );
    assert!(
        clear_seed.p2p.peers().unwrap().is_empty(),
        "no clearnet seed dialled"
    );
    // The network lists themselves are empty: no onion seed exists yet.
    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        assert!(ltr_p2p::seeds::onion_seeds(net).is_empty(), "{net:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_dns_seed_is_looked_up_through_a_proxy() {
    // covers: [P2P-23]
    let a = TestNode::start(|_| {});
    let seed = format!("localhost:{}", a.addr().port());
    // A proxy that is not there: nothing may be looked up or dialled around it.
    let b = TestNode::start(|c| {
        c.dns_seeds = vec![seed];
        c.proxy = Some("127.0.0.1:9".parse().unwrap());
    });
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        b.p2p.node_addresses(10).unwrap().len(),
        0,
        "no DNS answer was added"
    );
    assert_eq!(outbound_peers(&b), 0);
}

/// Every way a node finds clearnet peers (named with `--connect`-like and `--addnode` settings, the
/// fixed seeds, DNS seeds), each a peer of its own, as `(peers, settings, lookups)`: `lookups` counts
/// the names asked of the system resolver's stand-in, which answers with the last peer.
fn every_clearnet_source() -> (
    [TestNode; 3],
    impl Fn(&mut P2pConfig),
    Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let peers = [(); 3].map(|()| TestNode::start(|_| {}));
    let [named, fixed, by_dns] = [0, 1, 2].map(|i: usize| peers[i].addr());
    let lookups = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&lookups);
    let resolver = ltr_p2p::seeds::Resolver::new(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        vec![by_dns]
    });
    let settings = move |c: &mut P2pConfig| {
        c.listen = None;
        c.addnode = vec![named];
        c.fixed_seeds = vec![fixed];
        c.timing.fixed_seeds_after = Duration::from_millis(500);
        c.dns_seeds = vec!["dns-seed.invalid".into()];
        c.dns_resolver = resolver.clone();
    };
    (peers, settings, lookups)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_a_proxy_no_peer_seed_or_lookup_goes_around_it() {
    // covers: [P2P-21] [P2P-23]
    use std::sync::atomic::Ordering;
    let reached = |t: &TestNode| !t.p2p.peers().unwrap().is_empty();

    // Without a proxy the same settings reach the named peer directly and look the seed's name up:
    // what the two cases below find missing would be seen.
    let (peers, settings, lookups) = every_clearnet_source();
    let direct = TestNode::start(&settings);
    wait_for("the named peer, directly", 20, || reached(&peers[0])).await;
    wait_for("the DNS seed looked up", 20, || {
        lookups.load(Ordering::SeqCst) > 0
    })
    .await;
    drop(direct);

    // A proxy that refuses every target: each peer the node knows is asked of it, and nothing
    // arrives anywhere, nor is a name looked up.
    let (peers, settings, lookups) = every_clearnet_source();
    let (proxy, seen) = socks5_proxy(true).await;
    let n = TestNode::start(|c| {
        settings(c);
        c.proxy = Some(proxy);
    });
    wait_for("the named peer and the fixed seed asked", 40, || {
        let seen = seen.lock().unwrap();
        [0, 1].iter().all(|i: &usize| {
            let a = peers[*i].addr();
            seen.iter().any(|(t, _)| *t == a)
        })
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!peers.iter().any(reached), "a direct connection");
    assert_eq!(lookups.load(Ordering::SeqCst), 0, "a name was looked up");
    assert_eq!(outbound_peers(&n), 0);
    drop(n);

    // A proxy that is off: the same, with nobody asked.
    let (peers, settings, lookups) = every_clearnet_source();
    let off = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let n = TestNode::start(|c| {
        settings(c);
        c.proxy = Some(off);
    });
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!peers.iter().any(reached), "a direct connection");
    assert_eq!(lookups.load(Ordering::SeqCst), 0, "a name was looked up");
    assert_eq!(outbound_peers(&n), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_payment_sent_while_alone_reaches_the_first_peer_by_rebroadcast() {
    // covers: [P2P-24]
    let a = TestNode::start(|c| c.timing.rebroadcast = Duration::from_secs(1));
    a.mine(102);
    // Sent through the RPC path while a has no peers: the one announcement reaches nobody.
    let (own, _) = spend_coinbase(&a, 1, |v| vec![TestKey::new(2).out(v - 10_000)]);
    let own_id = own.txid();
    a.node.submit_local_tx(own.clone()).unwrap();
    assert_eq!(a.node.unbroadcast(), vec![own.wtxid()]);
    // Relayed from elsewhere (not this node's user's): announced once, never repeated.
    let (theirs, _) = spend_coinbase(&a, 2, |v| vec![TestKey::new(2).out(v - 10_000)]);
    let theirs_id = theirs.txid();
    a.node.submit_tx(theirs).unwrap();
    assert_eq!(a.node.unbroadcast().len(), 1);

    let b = TestNode::start(|_| {});
    b.connect(&a);
    wait_for("sync", 60, || b.tip() == a.tip()).await;
    wait_for("b to get a's own payment", 30, || {
        b.node.state().mempool.get(&own_id).is_some()
    })
    .await;
    wait_for("the unbroadcast set to empty", 10, || {
        a.node.unbroadcast().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        b.node.state().mempool.get(&theirs_id).is_none(),
        "a relayed transaction is not announced again"
    );

    // Sending a known transaction again puts it back; mining it takes it out.
    assert!(a.node.submit_local_tx(own).is_err());
    assert_eq!(a.node.unbroadcast().len(), 1);
    a.mine(1);
    assert_eq!(a.node.unbroadcast(), Vec::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_behind_its_peer_asks_for_no_transactions() {
    // covers: [P2P-24]
    // A peer that is asked for a transaction counts it as delivered and stops announcing it
    // ([P2P-24]). A node still downloading the chain cannot take one (its inputs are missing or
    // not mature yet), so it must not ask: else the payment is lost. Found on a slow runner,
    // where the first announcement came while the receiver had 16 of 102 blocks.
    let b = TestNode::start(|_| {});
    let mut raw = Raw::connect([127, 0, 0, 2], b.addr()).await;
    let Message::Version(mut v) = Raw::version(1) else {
        unreachable!()
    };
    v.start_height = 1_000;
    raw.send(&Message::Version(v)).await;
    let mut got = (false, false);
    while got != (true, true) {
        match raw.recv(10).await.expect("handshake") {
            Message::Version(_) => got.0 = true,
            Message::Verack => got.1 = true,
            _ => {}
        }
    }
    raw.send(&Message::Verack).await;
    raw.send(&Message::Inv(vec![Inv {
        kind: InvKind::Tx,
        hash: ltr_crypto::Hash256::from_bytes([7; 32]),
    }]))
    .await;
    // Every message for two seconds: none asks for the transaction.
    let end = Instant::now() + Duration::from_secs(2);
    while let Some(m) = raw.recv(1).await {
        assert!(
            !matches!(m, Message::GetData(_)),
            "a node behind its peer asked for a transaction"
        );
        if Instant::now() > end {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pruning_node_serves_recent_blocks_and_old_ones_come_from_another_peer() {
    // covers: [P2P-25]
    use ltr_p2p::wire::{NETWORK_LIMITED_MIN_BLOCKS, SERVICE_NETWORK, SERVICE_NETWORK_LIMITED};
    assert_eq!(NETWORK_LIMITED_MIN_BLOCKS, ltr_chain::MIN_BLOCKS_TO_KEEP);
    let full = TestNode::start(|_| {});
    full.mine(100);
    let pruned = TestNode::start_with(
        |c| {
            c.chain = ltr_chain::ChainConfig {
                max_file_size: 1024,
                prune_target: 6 * 1024,
                prune_keep: 10,
                ..ltr_chain::ChainConfig::default()
            };
        },
        |_| {},
    );
    pruned.connect(&full);
    wait_for("the pruning node to sync", 60, || {
        pruned.tip() == full.tip()
    })
    .await;
    assert!(pruned.node.state().chain.prune_height().is_some());
    let (_, tip) = pruned.tip();

    // It offers recent blocks only.
    let mut raw = Raw::connect([127, 0, 0, 2], pruned.addr()).await;
    raw.send(&Raw::version(1)).await;
    let services = raw
        .expect("version", |m| match m {
            Message::Version(v) => Some(v.services),
            _ => None,
        })
        .await;
    assert_eq!(
        services & (SERVICE_NETWORK | SERVICE_NETWORK_LIMITED),
        SERVICE_NETWORK_LIMITED
    );
    raw.send(&Message::Verack).await;
    // A pruned block is answered with notfound, a recent one with the block.
    let old = pruned.node.state().chain.block_hash(1).unwrap();
    raw.send(&Message::GetData(vec![
        Inv {
            kind: InvKind::Block,
            hash: old.0,
        },
        Inv {
            kind: InvKind::Block,
            hash: tip.0,
        },
    ]))
    .await;
    raw.expect("the recent block", |m| match m {
        Message::Block(b) if b.hash() == tip => Some(()),
        _ => None,
    })
    .await;
    let missing = raw
        .expect("notfound", |m| match m {
            Message::NotFound(inv) => Some(inv),
            _ => None,
        })
        .await;
    assert_eq!(
        missing.iter().map(|i| i.hash).collect::<Vec<_>>(),
        vec![old.0]
    );

    // A new node that learns the chain from the pruning node still syncs once a peer with the
    // old blocks is there. The fallback itself is checked by
    // a_block_a_peer_answers_with_notfound_is_asked_from_another_peer.
    let fresh = TestNode::start(|_| {});
    fresh.connect(&pruned);
    wait_for("the headers", 30, || {
        fresh.node.state().chain.best_header().height == 100
    })
    .await;
    fresh.connect(&full);
    wait_for("the new node to sync", 60, || fresh.tip() == full.tip()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_serving_recent_blocks_only_is_not_asked_for_old_ones() {
    // covers: [P2P-25]
    use ltr_p2p::wire::{
        NETWORK_LIMITED_MARGIN, NETWORK_LIMITED_MIN_BLOCKS, SERVICE_NETWORK,
        SERVICE_NETWORK_LIMITED,
    };
    let headers = mined_headers(&bulk_node(), 2_900, 5);
    let height_of =
        |hash: ltr_crypto::Hash256| headers.iter().position(|h| h.hash().0 == hash).unwrap() + 1;
    // The peer's tip may have moved on since it told us: the oldest blocks of its window are not
    // asked for either.
    assert_eq!(
        (NETWORK_LIMITED_MIN_BLOCKS, NETWORK_LIMITED_MARGIN),
        (2_880, 10)
    );
    let deep = 2_900 - 2_870;
    for (services, lowest) in [(SERVICE_NETWORK_LIMITED, deep), (SERVICE_NETWORK, 1)] {
        let n = TestNode::start(|_| {});
        let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
        let Message::Version(mut v) = Raw::version(7) else {
            unreachable!()
        };
        (v.services, v.start_height) = (services, 2_900);
        raw.send(&Message::Version(v)).await;
        let mut got = (false, false);
        while got != (true, true) {
            match raw.recv(10).await.expect("handshake") {
                Message::Version(_) => got.0 = true,
                Message::Verack => got.1 = true,
                _ => {}
            }
        }
        raw.send(&Message::Verack).await;
        raw.send(&Message::Headers(headers[..2_000].to_vec())).await;
        let asked = raw
            .expect("getdata", |m| match m {
                Message::GetData(inv) => Some(inv),
                _ => None,
            })
            .await;
        let first = asked.iter().map(|i| height_of(i.hash)).min().unwrap();
        assert_eq!(first, lowest, "services {services}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_a_peer_answers_with_notfound_is_asked_from_another_peer() {
    // covers: [P2P-25]
    let headers = mined_headers(&TestNode::start(|_| {}), 5, 6);
    let n = TestNode::start(|_| {});
    let hashes: Vec<_> = headers.iter().map(|h| h.hash().0).collect();
    let getdata = |m: Message| match m {
        Message::GetData(inv) => Some(inv.iter().map(|i| i.hash).collect::<Vec<_>>()),
        _ => None,
    };

    // The first peer is asked for every block and has only some of them, as a pruning node.
    let mut first = Raw::connect([127, 0, 0, 2], n.addr()).await;
    first.handshake().await;
    first.send(&Message::Headers(headers.clone())).await;
    let asked = first.expect("getdata", getdata).await;
    assert_eq!(asked, hashes);
    first
        .send(&Message::NotFound(vec![Inv {
            kind: InvKind::Block,
            hash: hashes[0],
        }]))
        .await;

    // A second peer with the same chain is asked for that block well before the stall timeout,
    // and not for the ones the first peer may still send.
    let mut second = Raw::connect([127, 0, 0, 3], n.addr()).await;
    second.handshake().await;
    second.send(&Message::Headers(headers.clone())).await;
    let asked = tokio::time::timeout(Duration::from_secs(20), second.expect("getdata", getdata))
        .await
        .expect("the block is asked from the second peer");
    assert_eq!(asked, vec![hashes[0]]);
}

// ---------------------------------------------------------------------------------------------
// [P2P-26]: --onlynet.

fn networks_of(n: &TestNode) -> Vec<&'static str> {
    n.p2p.peers().unwrap().iter().map(|p| p.network).collect()
}

/// `P2p::start`'s refusal of `config`, as text.
fn start_error(config: P2pConfig) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut nc = NodeConfig::new(dir.path(), Network::Regtest);
    nc.persist_mempool = false;
    let node = Arc::new(Node::open(nc).unwrap());
    match P2p::start(node, config, &Handle::current()) {
        Ok(p) => {
            p.shutdown();
            panic!("started");
        }
        Err(e) => e.to_string(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_onlynet_onion_nothing_but_onions_is_dialled() {
    // covers: [P2P-26] [P2P-23]
    use ltr_p2p::onlynet::Reach;
    // Clearnet nodes the onion-only node learns about in every way there is.
    let clear = TestNode::start(|_| {});
    let seed = TestNode::start(|_| {});
    let hidden = TestNode::start(|_| {});
    let name = onion(9);
    let (proxy, seen) = socks5_names([(name.name(), hidden.addr())].into_iter().collect()).await;
    let internal = SocketAddr::new(std::net::IpAddr::V6(name.internal_ip()), 47333);
    // Every DNS seed lookup is counted ([P2P-26]: none, when no clearnet network is allowed).
    let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = {
        let lookups = Arc::clone(&lookups);
        ltr_p2p::seeds::Resolver::new(move |host, port| {
            lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ltr_p2p::seeds::resolve(host, port)
        })
    };
    let n = TestNode::start(|c| {
        c.onlynet = vec![Reach::Onion];
        c.onion_proxy = Some(proxy);
        c.overlays = vec![name];
        c.addnode = vec![internal];
        c.dns_resolver = counting.clone();
        c.dns_seeds = vec![format!("127.0.0.1:{}", seed.addr().port())];
        c.fixed_seeds = vec![seed.addr()];
        c.timing.fixed_seeds_after = Duration::from_millis(500);
        c.timing.feeler = Duration::from_millis(100);
    });
    // Kept in the address manager (and relayed), never dialled.
    assert!(n.p2p.add_address(clear.addr()).unwrap());
    // An operator's clearnet addnode is refused.
    let refused = n.p2p.add_node(clear.addr(), AddNode::OneTry).unwrap();
    assert!(refused.unwrap_err().contains("--onlynet"));
    wait_for("the onion peer", 20, || !handshaken(&n).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        networks_of(&n).iter().all(|net| *net == "onion"),
        "{:?}",
        networks_of(&n)
    );
    assert!(clear.p2p.peers().unwrap().is_empty(), "not dialled");
    assert!(seed.p2p.peers().unwrap().is_empty(), "no seed dialled");
    assert_eq!(
        lookups.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no DNS seed looked up"
    );
    let asked = seen.lock().unwrap().clone();
    assert!(
        !asked.is_empty() && asked.iter().all(|s| *s == name.name()),
        "{asked:?}"
    );
    // No seed address was added: the operator's own, and onion addresses learned from the peer.
    let known: Vec<SocketAddr> = n
        .p2p
        .node_addresses(10)
        .unwrap()
        .iter()
        .map(|a| a.addr)
        .collect();
    assert!(known.contains(&clear.addr()));
    assert!(
        known
            .iter()
            .all(|a| *a == clear.addr() || Reach::of(a) == Reach::Onion),
        "{known:?}"
    );
    assert_eq!(n.p2p.network_info().unwrap().onlynet, vec![Reach::Onion]);

    // The same seed with a clearnet network allowed is looked up (the counter works).
    let clearnet = TestNode::start(|c| {
        c.onlynet = vec![Reach::Ipv4];
        c.dns_resolver = counting.clone();
        c.dns_seeds = vec![format!("127.0.0.1:{}", seed.addr().port())];
    });
    wait_for("the DNS seed lookup", 10, || {
        lookups.load(std::sync::atomic::Ordering::SeqCst) > 0
    })
    .await;
    drop(clearnet);

    // Settings that cannot work are refused at start.
    let no_proxy = start_error(P2pConfig {
        onlynet: vec![Reach::Onion],
        ..P2pConfig::default()
    });
    assert!(no_proxy.contains("--onion"), "{no_proxy}");
    let i2p = start_error(P2pConfig {
        onlynet: vec![Reach::I2p],
        ..P2pConfig::default()
    });
    assert!(i2p.contains("--i2pproxy"), "{i2p}");
    let clearnet_addnode = start_error(P2pConfig {
        onlynet: vec![Reach::Onion],
        onion_proxy: Some(proxy),
        addnode: vec![clear.addr()],
        ..P2pConfig::default()
    });
    assert!(clearnet_addnode.contains("--addnode"), "{clearnet_addnode}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_onlynet_ipv6_ipv4_seeds_and_addresses_are_left_alone() {
    // covers: [P2P-26] [P2P-23]
    use ltr_p2p::onlynet::Reach;
    let target = TestNode::start(|_| {});
    let n = TestNode::start(|c| {
        c.onlynet = vec![Reach::Ipv6];
        // The DNS seed is looked up (IPv6 is clearnet) but its IPv4 answer is dropped.
        c.dns_seeds = vec![format!("127.0.0.1:{}", target.addr().port())];
        c.fixed_seeds = vec![target.addr()];
        c.timing.fixed_seeds_after = Duration::from_millis(500);
    });
    let other = TestNode::start(|_| {});
    assert!(n.p2p.add_address(other.addr()).unwrap());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(target.p2p.peers().unwrap().is_empty());
    assert!(other.p2p.peers().unwrap().is_empty());
    assert!(n.p2p.peers().unwrap().is_empty());
    let known: Vec<SocketAddr> = n
        .p2p
        .node_addresses(10)
        .unwrap()
        .iter()
        .map(|a| a.addr)
        .collect();
    assert_eq!(known, vec![other.addr()], "no IPv4 seed answer was added");
}

// ---------------------------------------------------------------------------------------------
// [P2P-27]: the onion listener.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peers_on_the_onion_listener_are_onion_peers_with_their_own_bans() {
    // covers: [P2P-27] [P2P-10]
    let n = TestNode::start(|c| c.onion_listen = Some("127.0.0.1:0".parse().unwrap()));
    let onion_port = n.p2p.onion_local_addr().unwrap();
    assert_ne!(onion_port, n.addr());
    assert_eq!(
        n.p2p.network_info().unwrap().onion_local_addr,
        Some(onion_port)
    );

    // The same machine on both listeners: one ipv4 peer, one onion peer.
    let mut via_tor = Raw::connect([127, 0, 0, 2], onion_port).await;
    via_tor.handshake().await;
    let mut direct = Raw::connect([127, 0, 0, 2], n.addr()).await;
    direct.handshake().await;
    wait_for("both peers", 10, || handshaken(&n).len() == 2).await;
    let mut nets = networks_of(&n);
    nets.sort_unstable();
    assert_eq!(nets, vec!["ipv4", "onion"]);
    // An onion peer's listening port says nothing about the Tor daemon's address.
    let onion_peer = n
        .p2p
        .peers()
        .unwrap()
        .into_iter()
        .find(|p| p.network == "onion")
        .unwrap();
    assert_eq!(onion_peer.listen_addr, None);

    // Banning the address drops the ipv4 peer only, and refuses it only on the clearnet port.
    n.p2p
        .ban("127.0.0.2".parse().unwrap(), ltr_node::now() + 3_600)
        .unwrap();
    assert!(direct.closed_within(5).await);
    assert_eq!(networks_of(&n), vec!["onion"]);
    let mut again = Raw::connect([127, 0, 0, 2], n.addr()).await;
    assert!(again.closed_within(5).await, "refused on the clearnet port");
    let mut second = Raw::connect([127, 0, 0, 2], onion_port).await;
    second.handshake().await;
    wait_for("a second onion peer", 10, || handshaken(&n).len() == 2).await;
    n.p2p.clear_banned().unwrap();

    // A misbehaving onion peer is disconnected, and nothing is discouraged.
    let mut f = frame(MAGIC, &Message::Inv(vec![]));
    f.push(0);
    let payload_len = u32::try_from(f.len() - 24).unwrap();
    f[16..20].copy_from_slice(&payload_len.to_le_bytes());
    let sum = ltr_crypto::hash::sha256d(&f[24..]);
    f[20..24].copy_from_slice(&sum.as_bytes()[..4]);
    let _ = via_tor.stream.write_all(&f).await;
    assert!(via_tor.closed_within(10).await);
    assert_eq!(
        n.p2p.banned().unwrap(),
        vec![],
        "the Tor daemon's address is not banned"
    );
    let mut third = Raw::connect([127, 0, 0, 2], onion_port).await;
    third.handshake().await;
    wait_for("the other onion peers", 10, || handshaken(&n).len() == 2).await;

    // The listener must be on loopback.
    let public = start_error(P2pConfig {
        onion_listen: Some("0.0.0.0:0".parse().unwrap()),
        ..P2pConfig::default()
    });
    assert!(public.contains("loopback"), "{public}");
}

/// Found by the node-ops review: an onion peer's connection comes from the Tor daemon's loopback
/// address, so its loopback gossip (the Tor control port, the RPC port) passed the [P2P-8] rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_onion_peer_cannot_feed_loopback_addresses() {
    // covers: [P2P-27] [P2P-8]
    use ltr_p2p::wire::TimedAddr;
    let n = TestNode::start(|c| c.onion_listen = Some("127.0.0.1:0".parse().unwrap()));
    let onion_port = n.p2p.onion_local_addr().unwrap();
    let now = ltr_node::now();
    let at = |a: [u8; 4], port: u16| TimedAddr {
        time: now,
        services: 1,
        addr: SocketAddr::from((a, port)),
    };
    let mut via_tor = Raw::connect([127, 0, 0, 2], onion_port).await;
    via_tor.handshake().await;
    via_tor
        .send(&Message::Addr(vec![
            at([127, 0, 0, 1], 9051),
            at([127, 9, 9, 9], 47_333),
            at([8, 8, 8, 8], 47_333),
        ]))
        .await;
    let _ = until_pong(&mut via_tor, 5).await;
    // A clearnet peer on a loopback address may still name loopback addresses ([P2P-8]).
    let mut local = Raw::connect([127, 0, 0, 3], n.addr()).await;
    local.handshake().await;
    local
        .send(&Message::Addr(vec![at([127, 0, 0, 7], 47_333)]))
        .await;
    let _ = until_pong(&mut local, 6).await;
    let known: Vec<SocketAddr> = n
        .p2p
        .node_addresses(100)
        .unwrap()
        .iter()
        .map(|a| a.addr)
        .collect();
    assert!(
        known.contains(&SocketAddr::from(([8, 8, 8, 8], 47_333))),
        "{known:?}"
    );
    assert!(
        known.contains(&SocketAddr::from(([127, 0, 0, 7], 47_333))),
        "{known:?}"
    );
    assert!(
        !known.contains(&SocketAddr::from(([127, 0, 0, 1], 9051)))
            && !known.contains(&SocketAddr::from(([127, 9, 9, 9], 47_333))),
        "{known:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// [P2P-28]: AS maps.

/// Automatic outbound peers of `n` among `to` (the two test nodes also find each other).
fn automatic_peers(n: &TestNode, to: &[SocketAddr]) -> Vec<ltr_p2p::PeerInfo> {
    handshaken(n)
        .into_iter()
        .filter(|p| (p.kind == "outbound" || p.kind == "block-relay-only") && to.contains(&p.addr))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_an_asmap_one_as_holds_one_automatic_outbound_slot() {
    // covers: [P2P-28] [P2P-9]
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/asmap.txt");
    let map = Arc::new(ltr_p2p::asmap::Asmap::load(&fixture).unwrap());
    // 127.0.0.2 and 127.0.0.3: two groups by address, one AS in the fixture.
    let a = on_ip(2, |_| {});
    let b = on_ip(3, |_| {});
    // Each node's address table has a random key; with the map both addresses share one bucket,
    // so their slots collide about 1 time in 64 and the second is not kept. A fresh node (a fresh
    // key) is tried then, so the test never depends on that chance.
    let with_both = |asmap: Option<Arc<ltr_p2p::asmap::Asmap>>| {
        for _ in 0..8 {
            let m = asmap.clone();
            let n = TestNode::start(move |c| c.asmap = m);
            if n.p2p.add_address(a.addr()).unwrap() && n.p2p.add_address(b.addr()).unwrap() {
                return n;
            }
        }
        panic!("eight address tables in a row put both addresses in one slot");
    };
    let mapped = with_both(Some(Arc::clone(&map)));
    let plain = with_both(None);
    let both = [a.addr(), b.addr()];
    wait_for("both automatic peers without a map", 30, || {
        automatic_peers(&plain, &both).len() == 2
    })
    .await;
    wait_for("an automatic peer with the map", 30, || {
        automatic_peers(&mapped, &both).len() == 1
    })
    .await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let peers = automatic_peers(&mapped, &both);
    assert_eq!(peers.len(), 1, "{peers:?}");
    assert_eq!(peers[0].mapped_as, Some(64_496));
    assert!(
        automatic_peers(&plain, &both)
            .iter()
            .all(|p| p.mapped_as.is_none())
    );
    assert_eq!(
        mapped.p2p.network_info().unwrap().asmap,
        Some(map.checksum())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_validation_downloads_old_blocks_once_the_snapshot_chain_has_caught_up() {
    // covers: [CHAIN-6]
    // A full node of 130 blocks whose UTXO set at block 110 is the trusted snapshot.
    let full = TestNode::start(|_| {});
    full.mine(110);
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("utxo.dat");
    let dump = full.node.dump_tx_out_set(&file).unwrap();
    full.mine(20);
    let entry = ltr_consensus::params::AssumeUtxo {
        height: 110,
        block_hash: dump.base,
        utxo_hash: dump.utxo_hash,
        coin_count: dump.coin_count,
    };
    let (headers, blocks): (Vec<_>, Vec<_>) = {
        let st = full.node.state();
        (1..=130)
            .map(|h| {
                let hash = st.chain.block_hash(h).unwrap();
                let block = st.chain.read_block(&hash).unwrap().unwrap();
                (block.header, block)
            })
            .unzip()
    };

    // The snapshot node already has every block above the base: it has caught up, so its peer
    // has no more work than its tip, and only the blocks below the base are still missing.
    let snap = TestNode::start_with(|c| c.chain.assume_utxo = Some(vec![entry]), |_| {});
    snap.node.submit_headers(&headers).unwrap();
    snap.node.load_tx_out_set(&file).unwrap();
    for b in &blocks[110..] {
        snap.node.submit_block(b).unwrap();
    }
    assert_eq!(snap.tip(), full.tip());
    assert!(snap.node.state().chain.snapshot().is_some());
    let worker = {
        let n = Arc::clone(&snap.node);
        std::thread::spawn(move || n.run_background_validation())
    };
    snap.connect(&full);
    wait_for(
        "background validation to finish over the network",
        90,
        || snap.node.state().chain.snapshot().is_none(),
    )
    .await;
    assert_eq!(
        snap.node.state().chain.validated_snapshot(),
        Some(entry.block_hash)
    );
    assert!(snap.node.fatal_error().is_none());
    snap.node.begin_shutdown();
    worker.join().unwrap();
}

// ---------------------------------------------------------------------------------------------
// Pre-launch security review: limits on what one peer can make a node hold, store or do.

/// A raw peer whose receive buffer holds almost nothing, so what the node sends it stays queued.
async fn connect_small(from: [u8; 4], to: SocketAddr) -> Raw {
    let s = TcpSocket::new_v4().unwrap();
    s.set_recv_buffer_size(64 << 10).unwrap();
    s.bind(SocketAddr::from((from, 0))).unwrap();
    Raw {
        stream: s.connect(to).await.unwrap(),
    }
}

/// `count` requests for the headers after genesis, each answered with up to 2,000 headers.
fn getheaders_flood(n: &TestNode, count: usize) -> Vec<u8> {
    frame(
        MAGIC,
        &Message::GetHeaders {
            locator: vec![n.node.params().genesis_hash],
            stop: ltr_primitives::BlockHash::ZERO,
        },
    )
    .repeat(count)
}

fn peer_from(n: &TestNode, ip: [u8; 4]) -> Option<ltr_p2p::PeerInfo> {
    let ip = std::net::IpAddr::from(ip);
    n.p2p
        .peers()
        .unwrap()
        .into_iter()
        .find(|p| p.addr.ip() == ip)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replies_to_a_peer_that_does_not_read_wait_at_the_serve_limit() {
    // covers: [P2P-11]
    // Review C1: only `getdata` waited for the send queue. An 89-byte `getheaders` queued a 24 KB
    // answer at once, so a peer that never read grew its queue to the 64 MiB cut-off.
    let n = TestNode::start(|_| {});
    n.mine(200);
    let mut raw = connect_small([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    // 3,000 requests: 72 MB of answers.
    tokio::time::timeout(
        Duration::from_secs(10),
        raw.stream.write_all(&getheaders_flood(&n, 3_000)),
    )
    .await
    .expect("waiting requests are still read, up to the read budget")
    .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let p = peer_from(&n, [127, 0, 0, 2]).expect("still connected");
    assert!(p.send_queue <= (8 << 20) + (1 << 20), "{}", p.send_queue);
    assert!(
        p.send_queue >= 1 << 20,
        "the answers did queue: {}",
        p.send_queue
    );
    assert_eq!(p.score, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_peer_s_connection_closes_with_what_was_queued_for_it() {
    // covers: [P2P-11]
    // Review C1: closing a peer stopped only its reader; the writer kept the socket and the
    // queue, writing on for as long as the peer cared to read.
    let n = TestNode::start(|c| c.serve_send_queue = 24 << 20);
    n.mine(200);
    let mut raw = connect_small([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.stream
        .write_all(&getheaders_flood(&n, 1_500))
        .await
        .unwrap();
    wait_for("answers to pile up", 30, || {
        peer_from(&n, [127, 0, 0, 2]).is_some_and(|p| p.send_queue >= 16 << 20)
    })
    .await;
    let id = peer_from(&n, [127, 0, 0, 2]).unwrap().id;
    assert!(n.p2p.disconnect(Some(id), None).unwrap());
    // What still arrives is what the kernels' buffers held (at most 4 MiB here), not the queue.
    let mut got = 0usize;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(10), raw.stream.read(&mut buf))
            .await
            .expect("the connection stayed open");
        match read {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(e) => {
                assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}");
                break;
            }
        }
    }
    assert!(got < 12 << 20, "{got} bytes arrived after the disconnect");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_that_reads_nothing_is_dropped_after_the_send_stall() {
    // covers: [P2P-11]
    // Review C1: a peer holding a zero receive window kept its connection, and the writer was
    // blocked for as long as the peer liked.
    let n = TestNode::start(|c| c.timing.send_stall = Duration::from_secs(2));
    n.mine(200);
    let mut raw = connect_small([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    // About 10 MB of answers: more than the kernels' buffers hold.
    raw.stream
        .write_all(&getheaders_flood(&n, 400))
        .await
        .unwrap();
    wait_for("the stalled peer to be dropped", 20, || {
        peer_from(&n, [127, 0, 0, 2]).is_none()
    })
    .await;
    assert!(
        n.p2p.banned().unwrap().is_empty(),
        "dropped, not discouraged"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_flooding_small_messages_is_answered_at_the_message_rate() {
    // covers: [P2P-11]
    // Review H3: tiny frames were handled as fast as they came, some 350,000 of them queued at a
    // time.
    let n = TestNode::start(|_| {});
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    // Few enough that the node reads them all at once (5,000 handled, the rest waiting within
    // the read budget), so the count below measures the rate, not the socket.
    let pings: Vec<u8> = (0..12_000u64)
        .flat_map(|i| frame(MAGIC, &Message::Ping(i)))
        .collect();
    raw.stream.write_all(&pings).await.unwrap();
    let start = Instant::now();
    let mut pongs = 0;
    while start.elapsed() < Duration::from_millis(1_500) {
        match raw.recv(1).await {
            Some(Message::Pong(_)) => pongs += 1,
            Some(_) => {}
            None => break,
        }
    }
    assert!(pongs >= 1_000, "{pongs}");
    assert!(pongs < 10_000, "{pongs} answered in 1.5 s: no rate");
    assert!(
        peer_from(&n, [127, 0, 0, 2]).is_some(),
        "slowed, not dropped"
    );
}

/// Review finding P-1: an honest miner that finds a block at the tip's height a moment too late
/// sends a block whose chain has exactly the tip's work. That is not misbehaviour: it is dropped
/// without a score, so eleven of them keep the peer connected. A block with less work than the
/// tip is still scored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unrequested_block_with_the_tips_work_is_dropped_without_a_score() {
    // covers: [P2P-5]
    let n = TestNode::start(|_| {});
    n.mine(20);
    let p = n.node.params();
    let header_at = |h: u32| {
        let st = n.node.state();
        st.chain
            .entry(&st.chain.block_hash(h).unwrap())
            .unwrap()
            .header
    };
    let nineteen = header_at(19);
    let tip = n.node.state().chain.tip().hash;
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    for i in 0..11u8 {
        let late = build_block(
            p,
            &nineteen,
            20,
            nineteen.time + 2 + u64::from(i),
            &TestKey::new(7).lock(),
            Amount::ZERO,
            vec![],
        );
        raw.send(&Message::Block(Box::new(late.clone()))).await;
        let _ = until_pong(&mut raw, u64::from(i) + 1).await;
        assert!(
            n.node
                .state()
                .chain
                .entry(&late.hash())
                .is_none_or(|e| !e.has_data()),
            "the equal-work block was stored"
        );
    }
    assert_eq!(
        score_of(&n, [127, 0, 0, 2]),
        Some(0),
        "still connected, no score"
    );
    assert_eq!(n.node.state().chain.tip().hash, tip);
    // Less work than the tip (a fork at height 6) still costs 10.
    let five = header_at(5);
    let fork = build_block(
        p,
        &five,
        6,
        five.time + 1,
        &TestKey::new(7).lock(),
        Amount::ZERO,
        vec![],
    );
    raw.send(&Message::Block(Box::new(fork))).await;
    let _ = until_pong(&mut raw, 100).await;
    assert_eq!(score_of(&n, [127, 0, 0, 2]), Some(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unrequested_block_without_more_work_is_dropped_and_scored() {
    // covers: [P2P-5] [P2P-10] [P2P-17]
    // Review H2: an unrequested block on a cheap low-work fork was written to disk.
    use ltr_p2p::cmpct::BlockTxn;
    let n = TestNode::start(|_| {});
    n.mine(20);
    let p = n.node.params();
    let five = {
        let st = n.node.state();
        st.chain
            .entry(&st.chain.block_hash(5).unwrap())
            .unwrap()
            .header
    };
    let fork = build_block(
        p,
        &five,
        6,
        five.time + 1,
        &TestKey::new(7).lock(),
        Amount::ZERO,
        vec![],
    );
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Block(Box::new(fork.clone()))).await;
    let _ = until_pong(&mut raw, 1).await;
    assert!(
        n.node
            .state()
            .chain
            .entry(&fork.hash())
            .is_none_or(|e| !e.has_data()),
        "the low-work block was stored"
    );
    assert_eq!(score_of(&n, [127, 0, 0, 2]), Some(10));
    // A `blocktxn` nobody asked for is scored too (review H1).
    raw.send(&Message::BlockTxn(Box::new(BlockTxn {
        block: fork.hash(),
        txs: vec![],
    })))
    .await;
    let _ = until_pong(&mut raw, 2).await;
    assert_eq!(score_of(&n, [127, 0, 0, 2]), Some(30));

    // With a minimum chain work above its tip (as main will have), a node stores no unrequested
    // block, even one with more work than its tip.
    let high = TestNode::start_with(
        |c| c.chain.minimum_chain_work = Some(ltr_consensus::pow::U256::MAX),
        |_| {},
    );
    high.mine(3);
    let tip = high.node.state().chain.tip().header;
    let next = build_block(
        p,
        &tip,
        4,
        tip.time + 1,
        &TestKey::new(7).lock(),
        Amount::ZERO,
        vec![],
    );
    let mut raw = Raw::connect([127, 0, 0, 3], high.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Block(Box::new(next.clone()))).await;
    let _ = until_pong(&mut raw, 3).await;
    assert_eq!(high.tip().0, 3, "stored below the minimum chain work");
    assert_eq!(score_of(&high, [127, 0, 0, 3]), Some(10));
    // Without that minimum, the same block extends the tip.
    let low = TestNode::start(|_| {});
    for h in 1..=3 {
        let b = {
            let st = high.node.state();
            st.chain
                .read_block(&st.chain.block_hash(h).unwrap())
                .unwrap()
                .unwrap()
        };
        low.node.submit_block(&b).unwrap();
    }
    let mut raw = Raw::connect([127, 0, 0, 4], low.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Block(Box::new(next.clone()))).await;
    wait_for("the block with more work", 10, || {
        low.tip().1 == next.hash()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forged_header_cannot_claim_the_work_that_skips_pre_sync() {
    // covers: [P2P-19]
    // Review M15: the work of a `headers` message was summed from its `bits` before any check,
    // so one forged header at the end claimed enough work to store the low-work ones before it.
    let n = TestNode::start(|_| {});
    n.mine(20);
    let mut headers = mined_headers(&TestNode::start(|_| {}), 10, 5);
    let last = *headers.last().unwrap();
    headers.push(ltr_primitives::BlockHeader {
        prev_hash: last.hash(),
        time: last.time + 1,
        bits: 0x0300_0001, // a target of 1: claims all the work there is
        ..last
    });
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Headers(headers.clone())).await;
    assert!(raw.closed_within(10).await, "an invalid header disconnects");
    assert!(
        n.node.state().chain.entry(&headers[0].hash()).is_none(),
        "the low-work headers before the forged one were stored"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bogus_compact_block_does_not_hold_up_the_next_block() {
    // covers: [P2P-17] [P2P-5]
    // Review M16: a compact block waiting for `blocktxn` from a peer that never answers held up
    // every other peer's for the 120-s block timeout.
    use ltr_p2p::cmpct::{CompactBlock, PrefilledTx};
    let n = TestNode::start(|c| c.timing.tip_stall = Duration::from_secs(1));
    n.mine(105);
    let p = n.node.params();
    let key = TestKey::new(9).lock();
    let (tx1, _) = spend_coinbase(&n, 2, |v| vec![TestKey::new(3).out(v - 10_000)]);
    let (tx2, _) = spend_coinbase(&n, 3, |v| vec![TestKey::new(3).out(v - 10_000)]);
    let tip = n.node.state().chain.tip().header;
    let height = n.tip().0;
    let fee = Amount::from_units(10_000);
    let b1 = build_block(
        p,
        &tip,
        height + 1,
        tip.time + 1,
        &key,
        fee,
        vec![tx1.clone()],
    );
    let b2 = build_block(
        p,
        &b1.header,
        height + 2,
        tip.time + 2,
        &key,
        fee,
        vec![tx2],
    );

    let mut liar = Raw::connect([127, 0, 0, 2], n.addr()).await;
    liar.handshake().await;
    let mut honest = Raw::connect([127, 0, 0, 3], n.addr()).await;
    honest.handshake().await;

    // The liar's compact block needs a transaction the node lacks; it never sends it.
    liar.send(&Message::CmpctBlock(Box::new(CompactBlock::from_block(
        &b1, 1,
    ))))
    .await;
    liar.expect("getblocktxn", |m| {
        matches!(m, Message::GetBlockTxn(_)).then_some(())
    })
    .await;
    // The honest peer's compact block carries every transaction: it completes the block.
    let whole = CompactBlock {
        header: b1.header,
        nonce: 2,
        short_ids: vec![],
        prefilled: vec![
            PrefilledTx {
                index: 0,
                tx: b1.txs[0].clone(),
            },
            PrefilledTx { index: 1, tx: tx1 },
        ],
    };
    honest.send(&Message::CmpctBlock(Box::new(whole))).await;
    wait_for("the block from the honest peer", 5, || {
        n.tip().1 == b1.hash()
    })
    .await;

    // Next block: both send compact blocks the node cannot complete. Past the tip stall, the
    // block is asked from the honest peer.
    liar.send(&Message::CmpctBlock(Box::new(CompactBlock::from_block(
        &b2, 3,
    ))))
    .await;
    liar.expect("getblocktxn", |m| {
        matches!(m, Message::GetBlockTxn(_)).then_some(())
    })
    .await;
    honest
        .send(&Message::CmpctBlock(Box::new(CompactBlock::from_block(
            &b2, 4,
        ))))
        .await;
    let asked = honest
        .expect("the stalled block asked of the honest peer", |m| match m {
            Message::GetData(inv) => inv.into_iter().find(|i| i.hash == b2.hash().0),
            _ => None,
        })
        .await;
    assert_eq!(asked.kind, InvKind::Block);
    honest.send(&Message::Block(Box::new(b2.clone()))).await;
    wait_for("the second block", 10, || n.tip().1 == b2.hash()).await;
    assert!(
        peer_from(&n, [127, 0, 0, 2]).is_some(),
        "a slow peer is not disconnected for it"
    );
}

/// A node two of whose peers relay its next block: the first one's compact block waits for its `blocktxn`. Returned:
/// the node, both peers, the block, and the two transactions, of which the block has the first.
async fn a_block_that_waits_for_its_first_peer() -> (TestNode, Raw, Raw, Block, [Transaction; 2]) {
    use ltr_p2p::cmpct::CompactBlock;
    let n = TestNode::start(|c| c.timing.block_stall = Duration::from_secs(3));
    n.mine(105);
    let (tx1, _) = spend_coinbase(&n, 2, |v| vec![TestKey::new(3).out(v - 10_000)]);
    let (tx2, _) = spend_coinbase(&n, 3, |v| vec![TestKey::new(3).out(v - 10_000)]);
    let tip = n.node.state().chain.tip().header;
    let block = build_block(
        n.node.params(),
        &tip,
        n.tip().0 + 1,
        tip.time + 1,
        &TestKey::new(9).lock(),
        Amount::from_units(10_000),
        vec![tx1.clone()],
    );
    let mut first = Raw::connect([127, 0, 0, 2], n.addr()).await;
    first.handshake().await;
    let mut second = Raw::connect([127, 0, 0, 3], n.addr()).await;
    second.handshake().await;
    first
        .send(&Message::CmpctBlock(Box::new(CompactBlock::from_block(
            &block, 1,
        ))))
        .await;
    first
        .expect("getblocktxn", |m| {
            matches!(m, Message::GetBlockTxn(_)).then_some(())
        })
        .await;
    (n, first, second, block, [tx1, tx2])
}

/// The first peer answers after the block came another way: nothing is in flight from it any more, and it is neither
/// scored nor dropped once a request may be open no longer.
async fn the_first_peer_stays(n: &TestNode, first: &mut Raw, block: &Block, tx: Transaction) {
    use ltr_p2p::cmpct::BlockTxn;
    first
        .send(&Message::BlockTxn(Box::new(BlockTxn {
            block: block.hash(),
            txs: vec![tx],
        })))
        .await;
    let _ = until_pong(first, 1).await;
    let peer = peer_from(n, [127, 0, 0, 2]).expect("still connected");
    assert_eq!(peer.blocks_in_flight, 0, "the block is there");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        peer_from(n, [127, 0, 0, 2]).is_some(),
        "an honest peer was dropped for a block that this node has"
    );
    assert_eq!(score_of(n, [127, 0, 0, 2]), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_that_came_from_the_miner_leaves_nothing_in_flight() {
    // covers: [P2P-5] [P2P-17]
    // The block is handed in over RPC, as every miner of a pool without an operator does, while a peer's compact
    // block waits for its transactions; another peer's compact block of it ended the waiting, but not the request.
    use ltr_p2p::cmpct::CompactBlock;
    let (n, mut first, mut second, block, [tx, _]) = a_block_that_waits_for_its_first_peer().await;
    n.node.submit_block(&block).unwrap();
    assert_eq!(n.tip().1, block.hash());
    second
        .send(&Message::CmpctBlock(Box::new(CompactBlock::from_block(
            &block, 2,
        ))))
        .await;
    let _ = until_pong(&mut second, 2).await;
    the_first_peer_stays(&n, &mut first, &block, tx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_compact_block_gets_no_other_peer_dropped() {
    // covers: [P2P-5] [P2P-17]
    // The second peer's compact block is whole, but with another transaction in it: the block is asked of that peer
    // in full. Its arrival ended that request only, and the first peer's stayed open until it was dropped for it.
    use ltr_p2p::cmpct::{CompactBlock, PrefilledTx};
    let (n, mut first, mut second, block, [tx, other]) =
        a_block_that_waits_for_its_first_peer().await;
    let prefilled = [block.txs[0].clone(), other];
    let wrong = CompactBlock {
        header: block.header,
        nonce: 2,
        short_ids: vec![],
        prefilled: (0..)
            .zip(prefilled)
            .map(|(index, tx)| PrefilledTx { index, tx })
            .collect(),
    };
    second.send(&Message::CmpctBlock(Box::new(wrong))).await;
    second
        .expect("getdata for the block in full", |m| match m {
            Message::GetData(inv) => inv.iter().any(|i| i.hash == block.hash().0).then_some(()),
            _ => None,
        })
        .await;
    second.send(&Message::Block(Box::new(block.clone()))).await;
    wait_for("the block", 5, || n.tip().1 == block.hash()).await;
    the_first_peer_stays(&n, &mut first, &block, tx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn private_addresses_are_kept_only_as_the_peer_s_own_or_an_added_node() {
    // covers: [P2P-8]
    // Review L31: private and reserved addresses from `addr` were kept, and dialled, on the
    // public network.
    use ltr_p2p::wire::TimedAddr;
    let added: SocketAddr = "10.9.9.9:47333".parse().unwrap();
    let n = TestNode::start(|c| {
        c.addnode = vec![added];
        c.max_outbound = 0;
        c.max_block_relay = 0;
    });
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    let now = ltr_node::now();
    let at = |s: &str| TimedAddr {
        time: now,
        services: 1,
        addr: s.parse().unwrap(),
    };
    raw.send(&Message::Addr(vec![
        at("10.1.2.3:47333"),
        at("192.168.1.7:47333"),
        at("100.64.1.1:47333"),
        at("[fd00::1]:47333"),
        at("10.9.9.9:47333"),
        at("8.8.4.4:47333"),
    ]))
    .await;
    let _ = until_pong(&mut raw, 1).await;
    let known: Vec<SocketAddr> = n
        .p2p
        .node_addresses(100)
        .unwrap()
        .iter()
        .map(|a| a.addr)
        .collect();
    assert!(
        known.contains(&"8.8.4.4:47333".parse().unwrap()),
        "{known:?}"
    );
    assert!(
        known.contains(&added),
        "an added node may be named: {known:?}"
    );
    for private in [
        "10.1.2.3:47333",
        "192.168.1.7:47333",
        "100.64.1.1:47333",
        "[fd00::1]:47333",
    ] {
        assert!(
            !known.contains(&private.parse().unwrap()),
            "{private} kept: {known:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_version_this_node_cannot_read_disconnects_without_discouraging() {
    // covers: [P2P-2] [P2P-10]
    // Review L33: any decode error discouraged the IP for a day, an incompatible version among
    // them; and a version with fields appended by a later release was refused.
    let n = TestNode::start(|_| {});
    // Fields appended after `relay` are ignored: the handshake completes.
    let mut newer = Raw::connect([127, 0, 0, 2], n.addr()).await;
    let mut payload = Raw::version(5).payload();
    payload.extend_from_slice(&[1, 2, 3, 4, 5]);
    let mut f = frame(MAGIC, &Message::Verack);
    f[4..16].copy_from_slice(b"version\0\0\0\0\0");
    f[16..20].copy_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
    f[20..24].copy_from_slice(&ltr_crypto::hash::sha256d(&payload).as_bytes()[..4]);
    f.extend_from_slice(&payload);
    newer.stream.write_all(&f).await.unwrap();
    newer
        .expect("verack", |m| matches!(m, Message::Verack).then_some(()))
        .await;
    // A version that does not decode (a relay flag of 2): disconnected, not discouraged.
    let mut odd = Raw::connect([127, 0, 0, 3], n.addr()).await;
    let mut bad = Raw::version(6).payload();
    if let Some(last) = bad.last_mut() {
        *last = 2;
    }
    let mut f = frame(MAGIC, &Message::Verack);
    f[4..16].copy_from_slice(b"version\0\0\0\0\0");
    f[16..20].copy_from_slice(&u32::try_from(bad.len()).unwrap().to_le_bytes());
    f[20..24].copy_from_slice(&ltr_crypto::hash::sha256d(&bad).as_bytes()[..4]);
    f.extend_from_slice(&bad);
    odd.stream.write_all(&f).await.unwrap();
    assert!(odd.closed_within(10).await);
    assert!(n.p2p.banned().unwrap().is_empty(), "not discouraged");
}

// ---------------------------------------------------------------------------------------------
// Security review, round 2.

/// A transaction whose witnesses are padded with empty items: about nine times larger decoded
/// than on the wire.
fn padded_tx(inputs: u32, salt: u8) -> Transaction {
    Transaction {
        version: 1,
        inputs: (0..inputs)
            .map(|i| ltr_primitives::TxIn {
                prevout: OutPoint {
                    txid: ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes([salt; 32])),
                    vout: i,
                },
                sequence: 0,
                witness: ltr_primitives::Witness(vec![Vec::new(); 20]),
            })
            .collect(),
        outputs: vec![TestKey::new(2).out(1_000)],
        lock_time: 0,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flooding_inbound_peers_hold_their_share_and_cannot_stall_the_others() {
    // covers: [P2P-11]
    // Review NP1: messages waiting for a peer that was not ready were held decoded (padded
    // transactions nine times their wire size). Round 3: with one shared limit, a few peers
    // filling it paused every inbound reader. Now each inbound peer holds at most its share, a
    // peer paused there with nothing processed is dropped, and the others read on.
    let budget = 2 << 20;
    let share = budget / 8; // 256 KiB
    let n = TestNode::start(|c| {
        c.inbound_recv_budget = budget;
        c.serve_send_queue = 64 << 10;
        c.timing.recv_stall = Duration::from_secs(8);
        c.timing.send_stall = Duration::from_secs(600);
    });
    n.mine(200);
    let one = frame(MAGIC, &Message::Tx(Box::new(padded_tx(300, 1))));
    let mut flooders = Vec::new();
    for last in [2, 3, 4] {
        let mut f = connect_small([127, 0, 0, last], n.addr()).await;
        f.handshake().await;
        // Never ready: the answers it never reads keep its send queue past the serve limit.
        f.stream
            .write_all(&getheaders_flood(&n, 400))
            .await
            .unwrap();
        flooders.push(f);
    }
    wait_for("the flooders' send queues to fill", 20, || {
        n.p2p
            .peers()
            .unwrap()
            .iter()
            .filter(|p| p.send_queue >= 64 << 10)
            .count()
            == 3
    })
    .await;
    // About 1.8 MB of padded transactions each, far past their shares: they wait, undecoded.
    let flood = one.repeat(100);
    for f in &mut flooders {
        let _ = tokio::time::timeout(Duration::from_secs(1), f.stream.write_all(&flood)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let info = n.p2p.peers().unwrap();
    assert_eq!(info.len(), 3);
    for p in &info {
        assert!(
            p.held_bytes <= share + one.len(),
            "{} holds {} bytes",
            p.addr,
            p.held_bytes
        );
    }
    let held: usize = info.iter().map(|p| p.held_bytes).sum();
    assert!(held <= budget, "{held} bytes held in all");
    // Each counts at least 1 KiB a message against its share: the waiting requests and a
    // transaction or two fill it.
    assert!(held >= 3 * one.len(), "the messages were held: {held}");

    // A fourth peer's messages are read and processed meanwhile.
    let mut honest = Raw::connect([127, 0, 0, 5], n.addr()).await;
    honest.handshake().await;
    for nonce in 0..5 {
        let _ = until_pong(&mut honest, nonce).await;
    }
    // The flooders, paused at their shares with nothing processed, are dropped; it stays.
    wait_for("the flooders to be dropped", 30, || {
        n.p2p.peers().unwrap().len() == 1
    })
    .await;
    assert!(peer_from(&n, [127, 0, 0, 5]).is_some());
    let _ = until_pong(&mut honest, 99).await;
    assert!(
        n.p2p.banned().unwrap().is_empty(),
        "dropped, not discouraged"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pipelined_filter_requests_wait_at_the_serve_limit() {
    // covers: [P2P-20] [P2P-11]
    // Review round 2: a `getcfilters` queued all its filters at once, so a light client asking
    // for several ranges could pass the send cap and be disconnected.
    use ltr_p2p::wire::FilterRange;
    let n = TestNode::start_with(
        |c| c.blockfilterindex = true,
        |c| {
            c.serve_send_queue = 2 << 10;
            c.max_send_queue = Some(8 << 10);
        },
    );
    n.mine(1_000);
    let node = Arc::clone(&n.node);
    std::thread::spawn(move || node.run_blockfilterindex());
    let index_at = || n.node.blockfilterindex().unwrap().best().map(|b| b.0);
    wait_for("the filter index", 60, || index_at() == Some(n.tip().1)).await;
    let at = |h: u32| n.node.state().chain.block_hash(h).unwrap();
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    for (start, stop) in [(1, 500), (501, 1_000)] {
        raw.send(&Message::GetCFilters(FilterRange {
            filter_type: 0,
            start,
            stop: at(stop),
        }))
        .await;
    }
    let mut got = 0;
    while got < 1_000 {
        raw.expect("a filter", |m| {
            matches!(m, Message::CFilter { .. }).then_some(())
        })
        .await;
        got += 1;
    }
    assert!(peer_from(&n, [127, 0, 0, 2]).is_some(), "still connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mutated_block_does_not_cancel_another_peer_s_download() {
    // covers: [P2P-5] [P2P-10]
    // Review round 2: a block whose transactions did not match its header ended every request
    // for that hash, so a peer could cut an honest download short and make the node ask again.
    let n = TestNode::start(|_| {});
    n.mine(5);
    let tip = n.node.state().chain.tip().header;
    let height = n.tip().0;
    let b = build_block(
        n.node.params(),
        &tip,
        height + 1,
        tip.time + 1,
        &TestKey::new(9).lock(),
        Amount::ZERO,
        vec![],
    );
    let mut honest = Raw::connect([127, 0, 0, 2], n.addr()).await;
    honest.handshake().await;
    honest.send(&Message::Headers(vec![b.header])).await;
    honest
        .expect("getdata for the block", |m| match m {
            Message::GetData(inv) => inv.into_iter().find(|i| i.hash == b.hash().0),
            _ => None,
        })
        .await;
    let mut liar = Raw::connect([127, 0, 0, 3], n.addr()).await;
    liar.handshake().await;
    let mut mutated = b.clone();
    mutated.txs[0].outputs[0].value = Amount::from_units(1);
    liar.send(&Message::Block(Box::new(mutated))).await;
    assert!(liar.closed_within(10).await, "a mutated block disconnects");
    // The honest peer's request stands: it is not asked again.
    let seen = until_pong(&mut honest, 8).await;
    assert!(
        !seen.iter().any(
            |m| matches!(m, Message::GetData(inv) if inv.iter().any(|i| i.hash == b.hash().0))
        ),
        "asked again: {seen:?}"
    );
    assert_eq!(peer_from(&n, [127, 0, 0, 2]).unwrap().blocks_in_flight, 1);
    honest.send(&Message::Block(Box::new(b.clone()))).await;
    wait_for("the real block", 10, || n.tip().1 == b.hash()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn headers_the_engine_could_not_check_are_asked_for_again() {
    // covers: [P2P-30]
    use ltr_consensus::testkit::hold_key_busy;
    let p = ltr_consensus::params(Network::Regtest);
    let lock = TestKey::new(77).lock();
    let mut chain = vec![p.genesis.header];
    for h in 1..=80u32 {
        let parent = chain[chain.len() - 1];
        let b = build_block(p, &parent, h, parent.time + 60, &lock, Amount::ZERO, vec![]);
        chain.push(b.header);
    }
    // Blocks 73 and later are keyed by block 64's id, which the engine cannot take up at first.
    let key = chain[64].hash();
    hold_key_busy(key, true);
    let n = TestNode::start(|_| {});
    let mut raw = Raw::connect([127, 0, 0, 2], n.addr()).await;
    raw.handshake().await;
    raw.send(&Message::Headers(chain[1..].to_vec())).await;
    let best = || n.node.state().chain.best_header().height;
    wait_for("the headers under the first key", 20, || best() == 72).await;
    while raw.recv(2).await.is_some() {}
    hold_key_busy(key, false);
    // Nothing new is announced: the node asks by itself, from where it stopped.
    let from = Instant::now();
    let asked = loop {
        assert!(
            from.elapsed() < Duration::from_secs(30),
            "never asked again"
        );
        match raw.recv(5).await {
            Some(Message::GetHeaders { locator, .. }) => break locator,
            Some(Message::Ping(x)) => raw.send(&Message::Pong(x)).await,
            _ => {}
        }
    };
    assert!(asked.contains(&chain[72].hash()) || asked.contains(&chain[71].hash()));
    raw.send(&Message::Headers(chain[73..].to_vec())).await;
    wait_for("the headers under the second key", 20, || best() == 80).await;
}
