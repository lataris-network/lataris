//! The main chain over a node's RPC (`main_rpc`), against the node's own dispatcher (`ltr_rpc::methods::call`) and its
//! own chainstate: every header's child bits and key, also on side branches across the end of the launch period and
//! across key changes; a reorganisation between two calls never gives a wrong answer; templates, blocks, submissions.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ltr_consensus::testkit::{Sha256dPow, TestKey, build_block, mine, use_sha256d_pow};
use ltr_consensus::{Params, params};
use ltr_json::ClientError;
use ltr_node::{Node, NodeConfig};
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::util::Rng;
use ltr_p2pool::chain::Template;
use ltr_p2pool::fork::Past;
use ltr_p2pool::main_chain::{MainChain, Submitted, commits_to_a_share};
use ltr_p2pool::main_rpc::{RpcCall, RpcMain};
use ltr_p2pool::net::driver::Node as ShareNode;
use ltr_p2pool::net::engine::{Clock, Config, Engine, Input, Memory, UPLOAD, desktop_budgets};
use ltr_p2pool::net::side::SideHeaders;
use ltr_p2pool::{MainParent, MainView, ShareChain};
use ltr_primitives::{Amount, Block, BlockHash, Network};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::Notify;

/// Regtest's rules with a difficulty that moves, a launch period that ends at height 40 and a key every 16 blocks.
fn moving() -> &'static Params {
    let mut p = params(Network::Regtest).clone();
    p.no_retarget = false;
    p.target_spacing = 60; // the blocks below come faster, so the target falls
    p.launch_until = 40;
    p.launch_half_life = 300;
    p.asert_half_life = 900;
    p.randomx_epoch = 16;
    p.randomx_lag = 4;
    Box::leak(Box::new(p))
}

struct Fixture {
    node: Node,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new(p: &'static Params) -> Arc<Self> {
        use_sha256d_pow();
        let dir = tempfile::tempdir().unwrap();
        let node = Node::open_private(NodeConfig::new(dir.path(), p.network), p).unwrap();
        Arc::new(Self { node, _dir: dir })
    }

    /// A mined block on `parent`, `after` seconds after it, with the bits the node's chainstate asks for.
    fn block_on(&self, parent: &BlockHash, after: u64, payee: u8) -> Block {
        let st = self.node.state();
        let e = st.chain.entry(parent).expect("parent");
        let time = e.header.time + if e.height == 0 { 1_000 } else { after };
        let mut b = build_block(
            st.chain.params(),
            &e.header,
            e.height + 1,
            time,
            &TestKey::new(payee).lock(),
            Amount::ZERO,
            vec![],
        );
        b.header.bits = st.chain.bits_after(e);
        mine(&mut b);
        b
    }

    /// `n` blocks in a row on `parent`, submitted.
    fn extend(&self, mut parent: BlockHash, n: u32, payee: u8) -> Vec<BlockHash> {
        (0..n)
            .map(|i| {
                let b = self.block_on(&parent, 1 + u64::from(i * 37 % 90), payee);
                self.node.submit_block(&b).expect("valid block");
                parent = b.header.hash();
                parent
            })
            .collect()
    }

    /// What the node itself knows a child of `id` must carry.
    fn truth(&self, id: &BlockHash) -> MainParent {
        let st = self.node.state();
        let e = st.chain.entry(id).unwrap();
        let seed = st.chain.params().seed_height(e.height + 1);
        MainParent {
            height: e.height,
            mtp: st.chain.median_time_past(id),
            child_bits: st.chain.bits_after(e),
            child_seed: {
                let mut at = e;
                while at.height > seed {
                    at = st.chain.entry(&at.header.prev_hash).unwrap();
                }
                at.hash
            },
        }
    }
}

/// Calls the node's dispatcher, counts the calls and runs `before` ahead of each.
struct Direct {
    node: Arc<Fixture>,
    calls: AtomicUsize,
    before: Mutex<Box<dyn FnMut(usize) + Send>>,
}

impl Direct {
    fn new(node: &Arc<Fixture>) -> Self {
        Self {
            node: Arc::clone(node),
            calls: AtomicUsize::new(0),
            before: Mutex::new(Box::new(|_| {})),
        }
    }
}

impl RpcCall for Direct {
    fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        (self.before.lock().unwrap())(n);
        let params = params.as_array().unwrap().clone();
        ltr_rpc::methods::call(&self.node.node, None, &Notify::new(), method, &params).map_err(
            |e| ClientError::Rpc {
                code: e.code,
                message: e.message,
            },
        )
    }
}

/// A main chain of 100 blocks, a branch from height 30 to 75 and one from 97 to 99.
fn forked(p: &'static Params) -> (Arc<Fixture>, Vec<BlockHash>) {
    let f = Fixture::new(p);
    let mut main = vec![p.genesis_hash];
    main.extend(f.extend(p.genesis_hash, 100, 1));
    let mut all = main.clone();
    all.extend(f.extend(main[30], 45, 2));
    all.extend(f.extend(main[97], 2, 3));
    (f, all)
}

#[test]
fn every_headers_child_is_what_the_nodes_own_chain_gives_on_any_branch() {
    let (f, all) = forked(moving());
    let view = RpcMain::new(Direct::new(&f), moving());
    let mut bits = std::collections::BTreeSet::new();
    let mut seeds = std::collections::BTreeSet::new();
    for id in &all {
        let want = f.truth(id);
        assert_eq!(
            MainChain::main_parent(&view, id),
            Ok(Some(want)),
            "height {}",
            want.height
        );
        bits.insert(want.child_bits);
        seeds.insert(want.child_seed.to_string());
    }
    assert!(bits.len() > 50, "the difficulty moves");
    // Genesis and the blocks at 16, 32, 48, 64, 80 and 96 of the main branch, and the long branch's own 32, 48, 64.
    assert_eq!(seeds.len(), 7 + 3);
    assert_eq!(MainChain::main_parent(&view, &BlockHash::ZERO), Ok(None));
    assert_eq!(view.tip().unwrap().height, 100);
    assert_eq!(view.tip().unwrap().hash, all[100]);
}

#[test]
fn a_branch_the_node_does_not_have_is_worked_out_from_its_headers() {
    let p = moving();
    // The first node has the long branch from height 30 to 75, the second only the main one.
    let (f, all) = forked(p);
    let g = Fixture::new(p);
    let mut main = vec![p.genesis_hash];
    main.extend(g.extend(p.genesis_hash, 100, 1));
    assert_eq!(main[..], all[..101], "the same main branch");
    let branch = &all[101..146];
    let (theirs, ours) = (
        RpcMain::new(Direct::new(&f), p),
        RpcMain::new(Direct::new(&g), p),
    );
    let last = branch.last().unwrap();
    let headers = theirs.headers(last, 45).unwrap();
    let ids: Vec<BlockHash> = headers
        .iter()
        .map(ltr_primitives::BlockHeader::hash)
        .collect();
    assert_eq!(ids, branch, "the oldest first");
    assert_eq!(MainChain::main_parent(&ours, last), Ok(None));
    let got = ours
        .branch(&headers)
        .unwrap()
        .expect("they meet at height 30");
    assert_eq!(got.len(), 46);
    assert_eq!(got[0], f.truth(&main[30]));
    for (m, id) in got[1..].iter().zip(branch) {
        assert_eq!(*m, f.truth(id), "height {}", m.height);
    }
    // One near the genesis, whose median counts fewer than eleven times.
    let low = f.extend(main[3], 4, 4);
    let headers = theirs.headers(&low[3], 4).unwrap();
    let got = ours.branch(&headers).unwrap().unwrap();
    for (m, id) in got[1..].iter().zip(&low) {
        assert_eq!(*m, f.truth(id));
    }
    // Headers that do not reach the main branch, an unknown one, and more than there are.
    assert_eq!(ours.branch(&headers[1..]), Ok(None));
    assert_eq!(ours.branch(&[]), Ok(None));
    assert_eq!(theirs.headers(&BlockHash::ZERO, 5), Ok(vec![]));
    assert_eq!(theirs.headers(&main[2], 32).unwrap().len(), 3);
}

#[test]
fn a_node_that_does_not_answer_is_no_verdict() {
    struct Off;
    impl RpcCall for Off {
        fn call(&self, _: &str, _: Value) -> Result<Value, ClientError> {
            Err(ClientError::Connection("off".into()))
        }
    }
    let view = RpcMain::new(Off, moving());
    let id = moving().genesis_hash;
    assert!(MainChain::main_parent(&view, &id).is_err());
    assert_eq!(MainView::main_parent(&view, &id), None, "the share waits");
    assert!(view.tip().is_err() && view.template(None).is_err() && view.block(&id).is_err());
    assert!(view.submit(&moving().genesis).is_err());
}

#[test]
fn a_reorganisation_between_two_calls_never_gives_a_wrong_answer() {
    let p = moving();
    let (mut right, mut errors) = (0, 0);
    // The parent is on the branch that is active at first; before call `at` the other branch overtakes it.
    for at in 0..6 {
        let f = Fixture::new(p);
        let mut main = vec![p.genesis_hash];
        main.extend(f.extend(p.genesis_hash, 70, 1));
        let other = f.extend(main[25], 25, 2);
        let of = main[70];
        assert!(f.node.state().chain.is_active(&of));
        let truth = f.truth(&of);
        let rpc = Direct::new(&f);
        let (g, tip) = (Arc::clone(&f), *other.last().unwrap());
        *rpc.before.lock().unwrap() = Box::new(move |n| {
            if n == at {
                g.extend(tip, 40, 2);
                assert!(!g.node.state().chain.is_active(&of));
            }
        });
        let view = RpcMain::new(rpc, p);
        match MainChain::main_parent(&view, &of) {
            Ok(got) => {
                assert_eq!(got, Some(truth), "reorganised before call {at}");
                right += 1;
            }
            Err(_) => errors += 1,
        }
        // Asked again, it is right.
        assert_eq!(MainChain::main_parent(&view, &of), Ok(Some(truth)));
    }
    assert!(
        right > 0 && errors > 0,
        "both ways were taken: {right}, {errors}"
    );
}

#[test]
fn an_answer_is_remembered() {
    let (f, all) = forked(moving());
    let view = RpcMain::new(Direct::new(&f), moving());
    let first = MainChain::main_parent(&view, &all[90]).unwrap();
    assert_eq!(MainView::main_parent(&view, &all[90]), first);
    let rpc = Direct::new(&f);
    *rpc.before.lock().unwrap() = Box::new(|n| assert!(n < 6, "asked again"));
    let view = RpcMain::new(rpc, moving());
    for _ in 0..50 {
        assert_eq!(MainChain::main_parent(&view, &all[90]).unwrap(), first);
    }
}

#[test]
fn templates_blocks_and_submissions() {
    let p = moving();
    let f = Fixture::new(p);
    let chain = f.extend(p.genesis_hash, 50, 1);
    let view = RpcMain::new(Direct::new(&f), p);
    let t = view.template(None).unwrap();
    assert_eq!(t.parent, chain[49]);
    assert_eq!(t.main, f.truth(&chain[49]));
    assert_eq!(t.min_time, t.main.mtp + 1);
    assert_eq!(t.coinbase_value, p.subsidy(51).units());
    assert!(t.txs.is_empty() && !t.id.is_empty());

    let tip = f.block_on(&chain[49], 30, 1);
    let rival = f.block_on(&chain[49], 31, 2);
    assert_eq!(view.block(&tip.header.hash()), Ok(None));
    assert_eq!(view.submit(&tip), Ok(Submitted::Tip));
    assert_eq!(view.submit(&tip), Ok(Submitted::Known));
    assert_eq!(view.submit(&rival), Ok(Submitted::Stored));
    assert_eq!(view.block(&tip.header.hash()), Ok(Some(tip.clone())));
    assert_eq!(view.block(&rival.header.hash()), Ok(Some(rival)));
    assert_eq!(view.tip().unwrap().hash, tip.header.hash());

    // Unknown parent, and a block that pays itself too much.
    let mut orphan = f.block_on(&chain[49], 32, 3);
    orphan.header.prev_hash = BlockHash::ZERO;
    mine(&mut orphan);
    assert_eq!(view.submit(&orphan), Ok(Submitted::NoParent));
    let mut greedy = f.block_on(&tip.header.hash(), 30, 1);
    greedy.txs[0].outputs[0].value = Amount::from_units(p.subsidy(52).units() + 1);
    greedy.header.merkle_root = ltr_crypto::merkle_root(&[greedy.txs[0].txid().0]).unwrap();
    greedy.header.witness_root = ltr_crypto::merkle_root(&[greedy.txs[0].wtxid().0]).unwrap();
    mine(&mut greedy);
    assert!(matches!(view.submit(&greedy), Ok(Submitted::Refused(_))));
    assert!(
        matches!(view.submit(&greedy), Ok(Submitted::Refused(_))),
        "known invalid"
    );

    assert!(!commits_to_a_share(&tip));
    let mut marked = tip;
    marked.txs[0].inputs[0].witness.0[0] = [&b"LTRP\x01"[..], &[7; 32]].concat();
    assert!(commits_to_a_share(&marked));
}

/// A share node of its own beside `f`, connected to `peers`.
async fn share_node(
    i: u8,
    f: &Arc<Fixture>,
    p: &'static Params,
    peers: &[SocketAddr],
) -> ShareNode {
    let listener = TcpListener::bind(format!("127.0.0.{i}:0")).await.unwrap();
    let config = Config {
        chain: support::easy(50),
        network: p.network,
        outbound: 8,
        inbound: 8,
        listen_port: 0,
        user_agent: "/test/".into(),
        budgets: desktop_budgets(1),
        hear: 0,
        upload: UPLOAD,
    };
    let clock = Clock {
        at: std::time::Instant::now(),
        unix: ltr_node::now(),
    };
    let memory = Memory {
        addresses: AddrMan::new([i; 32]),
        bans: BanList::default(),
        anchors: Vec::new(),
        past: Past::default(),
        side: SideHeaders::default(),
    };
    let chain = ShareChain::new(config.chain.clone(), &p.genesis_hash);
    let rng = Rng::from_seed(u64::from(i));
    let mut engine = Engine::new(config, chain, Arc::new(Sha256dPow), memory, rng, clock);
    for a in peers {
        engine.name_peer(*a);
    }
    let main = Arc::new(RpcMain::new(Direct::new(f), p));
    ShareNode::start(engine, None, main, Some(listener), p.network, 8).unwrap()
}

/// Two share nodes, each beside a Lataris node of its own; those two do not know each other. Every share is a main
/// block here, so both chains grow together only if the blocks travel with the shares and every node hands them in
/// (§7.3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocks_found_by_shares_reach_every_lataris_node_through_the_share_network() {
    let p = params(Network::Regtest);
    let nodes = [Fixture::new(p), Fixture::new(p)];
    let a = share_node(11, &nodes[0], p, &[]).await;
    let b = share_node(12, &nodes[1], p, &[a.address().unwrap()]).await;
    let shares = [&a, &b];
    for i in 0..6u16 {
        let who = usize::from(i % 2);
        if i == 4 {
            // A block that somebody outside the pool found, and that only this one's Lataris node has heard of.
            let tip = nodes[who].node.state().chain.tip().hash;
            nodes[who].extend(tip, 1, 9);
        }
        // What a miner does: a template from its own Lataris node, a share on its own share node's best one.
        let t = RpcMain::new(Direct::new(&nodes[who]), p)
            .template(None)
            .unwrap();
        // It says what to mine on once it has seen its Lataris node's tip.
        let parent = loop {
            if let Some(parent) = shares[who].with(|e| e.mine_on()).await.unwrap() {
                break parent;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        let (share, block) = shares[who]
            .with(move |e| {
                let chain = e.chain_mut();
                let after = chain.median_time_after(&parent).map_or(0, |m| m + 1);
                let (mut share, mut block) = chain
                    .build(&Template {
                        parent,
                        main_parent: t.parent,
                        main: t.main,
                        payout: support::lock(i),
                        uncles: Vec::new(),
                        time: t.min_time.max(ltr_node::now()).max(after),
                        coinbase_value: t.coinbase_value,
                        extranonce: Vec::new(),
                        txs: t.txs,
                    })
                    .unwrap();
                support::mine(&mut share);
                block.header = share.header;
                (share, block)
            })
            .await
            .unwrap();
        let id = share.id();
        shares[who]
            .input(Input::Mined(Box::new(share), Box::new(block)))
            .await;
        for (n, f) in shares.iter().zip(&nodes) {
            let mut best = n.best();
            tokio::time::timeout(Duration::from_secs(60), best.wait_for(|x| *x == id))
                .await
                .expect("every share node has it")
                .unwrap();
            // The share counts by itself (§7.3); its block reaches the node beside it in the same moment.
            let arrives = async {
                while f.node.state().chain.tip().hash != BlockHash(id) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(60), arrives)
                .await
                .unwrap_or_else(|_| panic!("the block of share {i} is handed in"));
        }
    }
    for f in &nodes {
        assert_eq!(f.node.state().chain.tip().height, 7);
    }
    for n in [a, b] {
        let stats = n.stop().await.unwrap().stats();
        assert_eq!(
            (stats.accepted, stats.invalid, stats.discouraged),
            (6, 0, 0)
        );
    }
}
