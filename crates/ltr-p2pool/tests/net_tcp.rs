//! The driver over real sockets on the loopback addresses: nodes that connect, share, pass a found block on and stop.
//! The rules are tested without sockets (`net_sync.rs`, `net_hostile.rs`); no test here depends on how fast it runs.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ltr_consensus::testkit::Sha256dPow;
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::transport::HELLO_LEN;
use ltr_p2p::util::Rng;
use ltr_p2p::wire::Version;
use ltr_p2pool::chain::Template;
use ltr_p2pool::disk::{Ahead, ShareFile};
use ltr_p2pool::fork::Past;
use ltr_p2pool::main_chain::{
    MainChain, MainError, MainState, MainTemplate, MainTip, Newest, Submitted,
};
use ltr_p2pool::net::conn::{self, Gate, Receiver, Sender, contents};
use ltr_p2pool::net::driver::{Files, Node};
use ltr_p2pool::net::engine::{Clock, Config, Engine, Input, Memory, UPLOAD, desktop_budgets};
use ltr_p2pool::net::message::{Message, PROTOCOL, RawBlock, largest_payload};
use ltr_p2pool::net::side::SideHeaders;
use ltr_p2pool::{MainParent, MainView, Share, ShareChain, ShareId};
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, Network, OutPoint, OutputLock, SEQUENCE_FINAL,
    Transaction, TxIn, TxOut, Txid, Witness,
};
use support::{MAIN_BITS, SUBSIDY, easy, lock, main_id, mine, mine_block};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

const HARD: u32 = 499;
/// Shares on this main parent can be main blocks.
const EASY: u32 = 500;

/// One main chain for all nodes of a test.
#[derive(Default)]
struct Main {
    blocks: Mutex<HashMap<BlockHash, Block>>,
    /// Questions for headers so far, and whether they are kept waiting.
    headers_asked: AtomicUsize,
    headers_wait: AtomicBool,
    /// It refuses every block, and keeps none.
    refuses: AtomicBool,
}

fn parent_of(id: &BlockHash) -> MainParent {
    parent(id).unwrap()
}

fn parent(id: &BlockHash) -> Option<MainParent> {
    let height = (HARD - 20..=EASY).find(|h| main_id(*h) == *id)?;
    Some(MainParent {
        height,
        mtp: 1_000,
        child_bits: if height == EASY {
            0x1F3F_FFFF
        } else {
            MAIN_BITS
        },
        child_seed: BlockHash::ZERO,
        child_subsidy: SUBSIDY,
        after_start: true,
    })
}

impl MainChain for Main {
    fn tip(&self) -> Result<MainTip, MainError> {
        Ok(MainTip {
            hash: main_id(HARD),
            height: HARD,
            time: now(),
        })
    }

    fn state(&self) -> Result<MainState, MainError> {
        Err(MainError("not in this test".into()))
    }

    fn active(&self, from: u32, most: u32) -> Result<Vec<BlockHash>, MainError> {
        Ok((from..=HARD.min(from + most - 1)).map(main_id).collect())
    }

    fn main_parent(&self, id: &BlockHash) -> Result<Option<MainParent>, MainError> {
        Ok(parent(id))
    }

    fn headers(&self, _: &BlockHash, _: usize) -> Result<Vec<BlockHeader>, MainError> {
        self.headers_asked.fetch_add(1, Relaxed);
        while self.headers_wait.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Vec::new())
    }

    fn branch(&self, _: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError> {
        Ok(None)
    }

    fn block(&self, id: &BlockHash) -> Result<Option<Block>, MainError> {
        Ok(self.blocks.lock().unwrap().get(id).cloned())
    }

    fn template(&self, _: Option<&str>) -> Result<MainTemplate, MainError> {
        Err(MainError("not in this test".into()))
    }

    fn submit(&self, block: &Block) -> Result<Submitted, MainError> {
        if self.refuses.load(Relaxed) {
            return Ok(Submitted::Refused("bad-prevblk".into()));
        }
        let mut blocks = self.blocks.lock().unwrap();
        match blocks.insert(block.header.hash(), block.clone()) {
            Some(_) => Ok(Submitted::Known),
            None => Ok(Submitted::Tip),
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

async fn node(i: u8, main: &Arc<Main>, peers: &[SocketAddr], dir: Option<&Path>) -> Node {
    node_on(Network::Regtest, 8, i, main, peers, dir).await
}

async fn node_on(
    network: Network,
    inbound: usize,
    i: u8,
    main: &Arc<Main>,
    peers: &[SocketAddr],
    dir: Option<&Path>,
) -> Node {
    let listener = TcpListener::bind(format!("127.0.0.{i}:0")).await.unwrap();
    let config = Config {
        chain: easy(50),
        network,
        outbound: 8,
        inbound,
        // The node knows better.
        listen_port: 0,
        user_agent: "/test/".into(),
        budgets: desktop_budgets(1),
        hear: 0,
        upload: UPLOAD,
    };
    let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
    let mut rng = Rng::from_seed(u64::from(i));
    let (files, chain, memory) = if let Some(dir) = dir {
        let (f, c, m) = Files::open(
            dir,
            config.chain.clone(),
            &genesis,
            &mut rng,
            Newest::Unknown,
        )
        .unwrap();
        (Some(f), c, m)
    } else {
        let memory = Memory {
            addresses: AddrMan::new([i; 32]),
            bans: BanList::default(),
            anchors: Vec::new(),
            past: Past::default(),
            side: SideHeaders::default(),
        };
        let chain = ShareChain::new(config.chain.clone(), &genesis);
        (None, chain, memory)
    };
    let clock = Clock {
        at: std::time::Instant::now(),
        unix: now(),
    };
    let mut engine = Engine::new(config, chain, Arc::new(Sha256dPow), memory, rng, clock);
    for p in peers {
        engine.name_peer(&p.to_string(), &[*p]);
    }
    let main: Arc<Main> = Arc::clone(main);
    Node::start(engine, files, main, Some(listener), network, inbound).unwrap()
}

/// The node finds a share on its best one.
async fn find(n: &Node, main_h: u32, who: u16) -> ShareId {
    find_with(n, main_h, who, Vec::new()).await
}

/// [`find`], its block with these transactions.
async fn find_with(n: &Node, main_h: u32, who: u16, txs: Vec<Transaction>) -> ShareId {
    let (share, block) = n
        .with(move |e| {
            let chain = e.chain_mut();
            let best = chain.best();
            let t = Template {
                parent: best,
                main_parent: main_id(main_h),
                main: parent(&main_id(main_h)).unwrap(),
                payout: lock(who),
                uncles: chain.eligible_uncles(&best),
                time: now().max(chain.median_time_after(&best).map_or(0, |m| m + 1)),
                coinbase_value: SUBSIDY,
                extranonce: Vec::new(),
                txs,
            };
            let (mut share, mut block) = chain.build(&t).unwrap();
            if main_h == EASY {
                mine_block(&mut share);
            } else {
                mine(&mut share);
            }
            block.header = share.header;
            (share, block)
        })
        .await
        .unwrap();
    let id = share.id();
    n.input(Input::Mined(Box::new(share), Box::new(block)))
        .await;
    id
}

/// Wait, a minute at most, until every node has `id` as its best share.
async fn all_at(nodes: &[&Node], id: ShareId) {
    for (i, n) in nodes.iter().enumerate() {
        let mut best = n.best();
        tokio::time::timeout(Duration::from_secs(60), best.wait_for(|b| *b == id))
            .await
            .unwrap_or_else(|_| panic!("node {i} is not at {id}"))
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nodes_on_sockets_agree_pass_a_found_block_on_and_stop() {
    let main = Arc::new(Main::default());
    let a = node(1, &main, &[], None).await;
    let mut last = find(&a, HARD, 1).await;
    for _ in 0..30 {
        last = find(&a, HARD, 1).await;
        all_at(&[&a], last).await;
    }
    // `b` connects to `a`, and `c` only to `b`: both get the history, then what is new.
    let b = node(2, &main, &[a.address().unwrap()], None).await;
    let c = node(3, &main, &[b.address().unwrap()], None).await;
    all_at(&[&a, &b, &c], last).await;
    for (i, n) in [&c, &a, &b, &c].into_iter().enumerate() {
        let id = find(n, HARD, u16::try_from(i).unwrap()).await;
        all_at(&[&a, &b, &c], id).await;
    }
    let block = find(&c, EASY, 3).await;
    all_at(&[&a, &b, &c], block).await;
    assert!(main.blocks.lock().unwrap().contains_key(&BlockHash(block)));

    // Something that is not a share node, and a port that answers nobody, change nothing.
    let mut junk = TcpStream::connect(a.address().unwrap()).await.unwrap();
    junk.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    let id = find(&b, HARD, 2).await;
    all_at(&[&a, &b, &c], id).await;

    let stats = c.with(|e| e.stats()).await.unwrap();
    assert_eq!((stats.invalid, stats.discouraged), (0, 0));
    for n in [a, b, c] {
        let engine = n.stop().await.expect("its engine");
        assert_eq!(engine.chain().best(), id);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_that_starts_again_has_its_shares_and_its_peers() {
    let main = Arc::new(Main::default());
    let dir = tempfile::tempdir().unwrap();
    let a = node(4, &main, &[], None).await;
    let mut last = find(&a, HARD, 1).await;
    for _ in 0..10 {
        all_at(&[&a], last).await;
        last = find(&a, HARD, 1).await;
    }
    let peer = a.address().unwrap();
    let b = node(5, &main, &[peer], Some(dir.path())).await;
    all_at(&[&a, &b], last).await;
    assert_eq!(*b.disk_error().borrow(), None);
    let was = b.stop().await.unwrap();
    // How far it had followed the main chain is in a file: that it runs again does not mean it was away.
    let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
    let mut rng = Rng::from_seed(5);
    let (_, _, memory) =
        Files::open(dir.path(), easy(50), &genesis, &mut rng, Newest::Unknown).unwrap();
    assert_ne!(memory.past, Past::default());
    assert_eq!(memory.past, was.memory().past);
    // The chain is there before anybody is asked, and nothing was hashed for it.
    let b = node(6, &main, &[], Some(dir.path())).await;
    let (best, len, stats) = b
        .with(|e| (e.chain().best(), e.chain().len(), e.stats()))
        .await
        .unwrap();
    assert_eq!((best, len), (last, was.chain().len()));
    assert_eq!(stats.hashes_outbound + stats.hashes_inbound, 0);
    // Nobody named a peer to it: it hears of the next share only because it remembers the one it had.
    let next = find(&a, HARD, 1).await;
    all_at(&[&a, &b], next).await;
}

#[test]
fn a_node_whose_clock_was_ahead_opens_its_files_once_the_main_chain_is_in_step() {
    struct View;
    impl MainView for View {
        fn main_parent(&self, id: &BlockHash) -> Option<MainParent> {
            parent(id)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
    let path = dir.path().join("shares.dat");
    let (mut file, mut chain) = ShareFile::open(&path, easy(50), &genesis, now()).unwrap();
    let mut ids = Vec::new();
    for time in [now() - 100, now() + 86_400] {
        let main_parent = main_id(HARD);
        let template = Template {
            parent: chain.best(),
            main_parent,
            main: parent_of(&main_parent),
            payout: lock(1),
            uncles: Vec::new(),
            time,
            coinbase_value: SUBSIDY,
            extranonce: Vec::new(),
            txs: Vec::new(),
        };
        let (mut share, _) = chain.build(&template).unwrap();
        mine(&mut share);
        let accepted = chain.accept(share, &View, &Sha256dPow, time).unwrap();
        ids.push(accepted.id);
    }
    file.save(&mut chain).unwrap();
    let mut rng = Rng::from_seed(1);
    let mut open = |newest| Files::open(dir.path(), easy(50), &genesis, &mut rng, newest);
    let refused = open(Newest::Unknown).err().unwrap();
    assert!(Ahead::of(&refused).is_some_and(|a| a.0 > 80_000));
    let tip = Main::default().tip().unwrap();
    let (files, chain, _) = open(Newest::Is(&tip)).unwrap();
    assert_eq!((files.left_out(), chain.best()), (1, ids[0]));
}

/// A Lataris node keeps nothing of a block whose parent it refused, and the share counts all the same (§7.3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_the_main_chain_refuses_is_there_for_whoever_joins() {
    let main = Arc::new(Main::default());
    main.refuses.store(true, Relaxed);
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let a = node(15, &main, &[], Some(dirs[0].path())).await;
    let block = find(&a, EASY, 1).await;
    all_at(&[&a], block).await;
    let last = find(&a, HARD, 1).await;
    all_at(&[&a], last).await;
    a.stop().await.unwrap();
    // Started again, it has the block from the disk; and so has the next one, which it gave the block to.
    for (i, two) in (16..).step_by(2).zip(dirs.windows(2)) {
        let old = node(i, &main, &[], Some(two[0].path())).await;
        let peer = [old.address().unwrap()];
        let new = node(i + 1, &main, &peer, Some(two[1].path())).await;
        all_at(&[&new], last).await;
        old.stop().await.unwrap();
        new.stop().await.unwrap();
    }
}

/// Whether the other side has closed `s`: something is there to read, and it is the end.
async fn closed(s: &mut TcpStream) -> bool {
    !matches!(s.read(&mut [0u8; 1]).await, Ok(n) if n > 0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_host_does_not_take_every_place_for_new_connections() {
    let main = Arc::new(Main::default());
    let a = node(7, &main, &[], None).await;
    let mut silent = Vec::new();
    for _ in 0..6 {
        silent.push(TcpStream::connect(a.address().unwrap()).await.unwrap());
    }
    let mut refused = silent.split_off(4);
    for s in &mut refused {
        assert!(closed(s).await);
    }
    // The first four still have the time that a setup may take.
    for s in &mut silent {
        let wait = tokio::time::timeout(Duration::from_millis(50), closed(s));
        assert!(wait.await.is_err());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eighty_silent_connections_of_twenty_hosts_keep_nobody_out() {
    let main = Arc::new(Main::default());
    let a = node(11, &main, &[], None).await;
    let mut silent = Vec::new();
    for host in 2..22 {
        silent.extend(silent_from(&a, host, 4).await);
    }
    let _hand = by_hand(&a, Network::Regtest, 300).await;
    // There is a place for each: nobody has made room.
    for s in &mut silent {
        let wait = tokio::time::timeout(Duration::from_millis(5), closed(s)).await;
        assert!(wait.is_err());
    }
}

/// `n` connections from 127.0.0.`host`.
async fn silent_from(a: &Node, host: u8, n: usize) -> Vec<TcpStream> {
    let mut out = Vec::new();
    for _ in 0..n {
        let s = TcpSocket::new_v4().unwrap();
        s.bind(format!("127.0.0.{host}:0").parse().unwrap())
            .unwrap();
        out.push(s.connect(a.address().unwrap()).await.unwrap());
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_found_block_waits_for_no_question() {
    let main = Arc::new(Main::default());
    let a = node(12, &main, &[], None).await;
    // Afterwards the node knows the main block that both are on.
    let first = find(&a, EASY, 1).await;
    all_at(&[&a], first).await;
    main.headers_wait.store(true, Relaxed);
    let mut peer = by_hand(&a, Network::Regtest, 301).await;
    let last = main_id(HARD - 5);
    for _ in 0..3 {
        let ask = Message::GetMainHeaders { last, most: 32 };
        peer.tx.write(contents(&ask)).await.unwrap();
    }
    while main.headers_asked.load(Relaxed) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let block = BlockHash(find(&a, EASY, 1).await);
    let handed_in = async {
        while !main.blocks.lock().unwrap().contains_key(&block) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let took = tokio::time::timeout(Duration::from_secs(20), handed_in).await;
    main.headers_wait.store(false, Relaxed);
    assert!(took.is_ok(), "it waits behind a peer's question");
}

/// Sends the next `left` bytes and forgets the rest.
struct Cut {
    to: OwnedWriteHalf,
    left: Arc<AtomicUsize>,
}

impl AsyncWrite for Cut {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let left = self.left.load(Relaxed);
        if left == 0 {
            return Poll::Ready(Ok(buf.len()));
        }
        let n = ready!(Pin::new(&mut self.to).poll_write(cx, &buf[..buf.len().min(left)]))?;
        self.left.fetch_sub(n, Relaxed);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.to).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.to).poll_shutdown(cx)
    }
}

/// A peer made by hand.
struct Hand {
    rx: Receiver<OwnedReadHalf>,
    tx: Sender<Cut>,
    /// The socket under it, and how much more it sends.
    wire: std::net::TcpStream,
    left: Arc<AtomicUsize>,
    /// Where the node says that it accepts peers.
    port: u16,
}

/// One that has connected to `a` and is past the version exchange.
async fn by_hand(a: &Node, network: Network, nonce: u64) -> Hand {
    let chain_id = a.with(|e| *e.chain().chain_id()).await.unwrap();
    let to = a.address().unwrap();
    // From an address of its own: left to itself, macOS connects from the address that it connects to.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let stream = socket.connect(to).await.unwrap().into_std().unwrap();
    let wire = stream.try_clone().unwrap();
    let (r, w) = TcpStream::from_std(stream).unwrap().into_split();
    let left = Arc::new(AtomicUsize::new(usize::MAX));
    let w = Cut {
        to: w,
        left: Arc::clone(&left),
    };
    let (mut rx, mut tx) = conn::initiate(r, w, &chain_id, network).await.unwrap();
    let version = Version {
        protocol: PROTOCOL,
        services: 0,
        time: now(),
        receiver: to,
        listen_port: 0,
        nonce,
        user_agent: "/hand/".into(),
        start_height: 0,
        relay: true,
    };
    for m in [Message::Version(version), Message::Verack, Message::Ping(9)] {
        tx.write(contents(&m)).await.unwrap();
    }
    // The pong shows that the version exchange is over.
    let gate = Gate::new(network, false);
    let mut port = 0;
    loop {
        match rx.read(&gate).await.unwrap().map(|(m, _)| m) {
            Some(Message::Version(v)) => port = v.listen_port,
            Some(Message::Pong(9)) => break,
            _ => {}
        }
    }
    Hand {
        rx,
        tx,
        wire,
        left,
        port,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_tells_the_port_it_really_accepts_peers_on() {
    // Its settings asked for any port that is free.
    let a = node(11, &Arc::default(), &[], None).await;
    let peer = by_hand(&a, Network::Regtest, 1).await;
    assert_eq!(peer.port, a.address().unwrap().port());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_messages_that_never_end_keep_nobody_else_waiting() {
    let main = Arc::new(Main::default());
    let a = node(10, &main, &[], None).await;
    let mut stalled = Vec::new();
    for i in 0..5 {
        let mut p = by_hand(&a, Network::Regtest, 100 + i).await;
        p.left.store(1_000, Relaxed);
        let whole = vec![0; largest_payload(Network::Regtest)];
        p.tx.write(whole).await.unwrap();
        stalled.push(p);
    }
    // Another one's messages are read all the same.
    let other = by_hand(&a, Network::Regtest, 200);
    tokio::time::timeout(Duration::from_secs(20), other)
        .await
        .expect("answered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_packet_ends_the_connection_and_nothing_else() {
    let main = Arc::new(Main::default());
    let a = node(9, &main, &[], None).await;
    let mut peer = by_hand(&a, Network::Regtest, 77).await;
    std::io::Write::write_all(&mut peer.wire, &[7u8; 200]).unwrap();
    let gate = Gate::new(Network::Regtest, false);
    while peer.rx.read(&gate).await.is_ok() {}
    while a.with(|e| e.connections()).await.unwrap() != (0, 0) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(a.with(|e| e.stats()).await.unwrap().discouraged, 0);
}

/// The process's resident memory in KiB (0 where `/proc` does not tell it).
fn resident_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(0)
}

/// A transaction of a few bytes.
fn small(i: u32) -> Transaction {
    Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(Txid(ltr_crypto::Hash256::ZERO), i),
            sequence: SEQUENCE_FINAL,
            witness: Witness(Vec::new()),
        }],
        outputs: Vec::new(),
        lock_time: 0,
    }
}

/// A share on the best one, and the largest block, of as many small transactions as fit: read into its parts it takes
/// the most memory.
async fn largest(a: &Node) -> (Share, RawBlock) {
    let (share, mut block) = a
        .with(move |e| {
            let chain = e.chain_mut();
            let parent = chain.best();
            let main_parent = main_id(HARD);
            let t = Template {
                parent,
                main_parent,
                main: parent_of(&main_parent),
                payout: lock(3),
                uncles: Vec::new(),
                time: now(),
                coinbase_value: SUBSIDY,
                extranonce: Vec::new(),
                txs: Vec::new(),
            };
            chain.build(&t).unwrap()
        })
        .await
        .unwrap();
    block.txs.extend((0..14_000).map(small));
    (share, RawBlock::new(&block))
}

/// What the places for connections that are setting up cost: silent ones, and ones that sent all but the last byte of
/// their first message. The other ends are part of the process.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn the_memory_that_connections_being_set_up_can_fill() {
    let main = Arc::new(Main::default());
    let a = node(12, &main, &[], None).await;
    let chain_id = a.with(|e| *e.chain().chain_id()).await.unwrap();
    for sent in [0, HELLO_LEN - 1] {
        let before = resident_kib();
        let mut open = Vec::new();
        for i in 0..512_u32 {
            let s = TcpSocket::new_v4().unwrap();
            // This one only: a measurement needs more hosts than a check may use.
            s.bind(format!("127.0.1.{}:0", 1 + i / 4).parse().unwrap())
                .unwrap();
            let mut s = s.connect(a.address().unwrap()).await.unwrap();
            let mut hello = vec![0; sent];
            for (to, from) in hello.iter_mut().zip(conn::magic(&chain_id)) {
                *to = from;
            }
            s.write_all(&hello).await.unwrap();
            open.push(s);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut stay = 0;
        for s in &mut open {
            let wait = tokio::time::timeout(Duration::from_millis(1), closed(s));
            stay += usize::from(wait.await.is_err());
        }
        println!(
            "512 connections that sent {sent} bytes, {stay} open: {} KiB more",
            resident_kib() - before
        );
        drop(open);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// `cargo test --release -p ltr-p2pool --test net_tcp -- --ignored --nocapture`. The peers are part of the process, but
/// keep nothing themselves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn the_memory_that_64_inbound_peers_can_fill() {
    const NET: Network = Network::Devnet;
    let main = Arc::new(Main::default());
    let a = node_on(NET, 64, 11, &main, &[], None).await;
    for _ in 0..5 {
        let last = find(&a, HARD, 1).await;
        all_at(&[&a], last).await;
    }
    let (share, block) = largest(&a).await;
    println!("a block of {block:?}");
    let whole = |i: u32| {
        let mut s = share.clone();
        // On a share nobody has: it waits.
        s.data.parent = ltr_crypto::sha256(&i.to_le_bytes());
        s.header.nonce = u64::from(i);
        Message::FullBlock(Box::new(s), block.clone())
    };
    let mut peers = Vec::new();
    for i in 0..64 {
        peers.push(by_hand(&a, NET, 1_000 + i).await);
    }
    println!("64 peers: {} MiB", resident_kib() / 1024);
    // While the engine is busy with something, each sends all it can.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let busy = a.with(move |_| wait.recv());
    let send = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        for (i, peer) in peers.iter_mut().enumerate() {
            for j in 0..4 {
                let m = contents(&whole(u32::try_from(10 * i + j).unwrap()));
                if tokio::time::timeout(Duration::from_millis(300), peer.tx.write(m))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        println!("sent and not handled: {} MiB", resident_kib() / 1024);
        go.send(()).unwrap();
    };
    let _ = tokio::join!(busy, send);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let waiting = a.with(|e| e.waiting()).await.unwrap();
    println!("{waiting:?} wait: {} MiB", resident_kib() / 1024);
    drop(peers);

    let mut peers = Vec::new();
    for i in 0..64 {
        peers.push(by_hand(&a, NET, 2_000 + i).await);
    }
    println!("64 other peers: {} MiB", resident_kib() / 1024);
    // None of them reads, and the node finds one large block after another.
    let witness = |i: u32| Transaction {
        inputs: vec![TxIn {
            witness: Witness(vec![vec![7; 1_000]; 10]),
            ..small(i).inputs[0].clone()
        }],
        outputs: vec![TxOut {
            value: Amount::from_units(1),
            lock: OutputLock {
                version: 0x10,
                program: vec![0; 32],
            },
        }],
        ..small(i)
    };
    for n in 0..12 {
        let id = find_with(&a, EASY, 1, (0..70).map(witness).collect()).await;
        all_at(&[&a], id).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let (queued, left) = a.with(|e| (e.queued(), e.connections().1)).await.unwrap();
        println!(
            "after block {}: {} MiB queued to {left} peers, {} MiB",
            n + 1,
            queued >> 20,
            resident_kib() / 1024
        );
    }
}
