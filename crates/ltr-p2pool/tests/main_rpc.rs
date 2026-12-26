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
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ltr_consensus::pow::{PowHasher, U256, block_work, target_from_compact};
use ltr_consensus::testkit::{Sha256dPow, TestKey, build_block, mine, use_sha256d_pow};
use ltr_consensus::{Params, params};
use ltr_json::ClientError;
use ltr_node::{Node, NodeConfig};
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::util::Rng;
use ltr_p2pool::chain::Template;
use ltr_p2pool::fork::Past;
use ltr_p2pool::job::Job;
use ltr_p2pool::main_chain::{MainChain, MainState, Submitted, commits_to_a_share};
use ltr_p2pool::main_rpc::{RpcCall, RpcMain};
use ltr_p2pool::net::driver::Node as ShareNode;
use ltr_p2pool::net::engine::{Clock, Config, Engine, Input, Memory, UPLOAD, desktop_budgets};
use ltr_p2pool::net::jobs::{Fitness, Jobs, News};
use ltr_p2pool::net::side::SideHeaders;
use ltr_p2pool::params::StartBlock;
use ltr_p2pool::{ChainParams, MainParent, MainView, ShareChain, ShareId};
use ltr_primitives::{Amount, Block, BlockHash, Encode, Network};
use serde_json::{Value, json};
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
    _dir: Option<tempfile::TempDir>,
}

impl Fixture {
    fn new(p: &'static Params) -> Arc<Self> {
        use_sha256d_pow();
        let dir = tempfile::tempdir().unwrap();
        let node = Node::open_private(NodeConfig::new(dir.path(), p.network), p).unwrap();
        Arc::new(Self {
            node,
            _dir: Some(dir),
        })
    }

    /// One in `dir`, which outlives it. With `prune` it keeps 40 blocks, in files of a block or two.
    fn open(dir: &Path, p: &'static Params, prune: bool) -> Arc<Self> {
        use_sha256d_pow();
        let mut config = NodeConfig::new(dir, p.network);
        config.chain.flush_every_blocks = 1;
        config.chain.max_file_size = 1_024;
        config.chain.prune_target = if prune { 6_144 } else { 0 };
        config.chain.prune_keep = 40;
        let node = Node::open_private(config, p).unwrap();
        Arc::new(Self { node, _dir: None })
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
            child_subsidy: st.chain.params().subsidy(e.height + 1).units(),
            after_start: true,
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
    let view = RpcMain::new(Direct::new(&f), moving(), &ChainParams::testnet());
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
        RpcMain::new(Direct::new(&f), p, &ChainParams::testnet()),
        RpcMain::new(Direct::new(&g), p, &ChainParams::testnet()),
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
fn what_comes_after_the_main_block_a_share_chain_starts_at() {
    let p = moving();
    let f = Fixture::new(p);
    let mut main = vec![p.genesis_hash];
    main.extend(f.extend(p.genesis_hash, 40, 1));
    // One branch leaves the main chain at height 10, before the start at 20, and one after it.
    let (low, high) = (f.extend(main[10], 15, 2), f.extend(main[25], 5, 3));
    let view = |height, id| {
        let mut chain = ChainParams::testnet();
        chain.start = Some(StartBlock { height, id });
        RpcMain::new(Direct::new(&f), p, &chain)
    };
    let after = |v: &RpcMain<Direct>, id| {
        MainChain::main_parent(v, id).map(|m| m.expect("the node has it").after_start)
    };
    let v = view(20, main[20]);
    for (id, wanted) in [
        (&main[0], false),
        (&main[19], false),
        (&main[20], true),
        (&main[21], true),
        (&main[40], true),
        (&low[0], false),
        (&low[9], false),
        (&low[14], false),
        (&high[0], true),
        (&high[4], true),
    ] {
        assert_eq!(after(&v, id), Ok(wanted));
    }
    // A start that is not on the node's main chain, or that the node has not reached: a share on what may come after it
    // waits, and what is lower comes before it in any case.
    for v in [view(20, low[9]), view(41, BlockHash::ZERO)] {
        assert_eq!(after(&v, &main[19]), Ok(false));
    }
    let v = view(20, low[9]);
    assert!(after(&v, &main[40]).is_err() && after(&v, &low[14]).is_err());
    // The same for a branch that the node does not have, here with headers that it has: the start is among them.
    let v = view(20, main[20]);
    let of = |id: &BlockHash, most| {
        let headers = v.headers(id, most).unwrap();
        let parents = v.branch(&headers).unwrap().expect("they meet");
        let after = parents.iter().map(|m| m.after_start);
        (parents[0].height, after.collect::<Vec<_>>())
    };
    let (met, all) = of(&main[30], 20);
    let wanted: Vec<bool> = (10..=30).map(|h| h >= 20).collect();
    assert_eq!((met, all), (10, wanted));
    assert_eq!(of(&low[14], 15), (10, vec![false; 16]));
    assert_eq!(of(&high[4], 5), (25, vec![true; 6]));
    // Nothing is said of a branch while the start is missing.
    let headers = v.headers(&low[14], 15).unwrap();
    assert!(view(20, low[9]).branch(&headers).is_err());
    assert!(view(41, BlockHash::ZERO).branch(&headers).is_err());
}

#[test]
fn a_node_that_does_not_answer_is_no_verdict() {
    struct Off;
    impl RpcCall for Off {
        fn call(&self, _: &str, _: Value) -> Result<Value, ClientError> {
            Err(ClientError::Connection("off".into()))
        }
    }
    let view = RpcMain::new(Off, moving(), &ChainParams::testnet());
    let id = moving().genesis_hash;
    assert!(MainChain::main_parent(&view, &id).is_err());
    assert_eq!(MainView::main_parent(&view, &id), None, "the share waits");
    assert!(view.tip().is_err() && view.template(None).is_err() && view.block(&id).is_err());
    assert!(view.submit(&moving().genesis).is_err());
}

#[test]
fn a_block_whose_transactions_are_not_its_headers_is_not_taken_from_the_node() {
    struct Gives(Block);
    impl RpcCall for Gives {
        fn call(&self, method: &str, _: Value) -> Result<Value, ClientError> {
            assert_eq!(method, "getblock");
            Ok(hex::encode(self.0.encode()).into())
        }
    }
    let block = moving().genesis.clone();
    let id = block.header.hash();
    let mut damaged = block.clone();
    damaged.txs[0].outputs[0].value = Amount::from_units(1);
    let asked =
        |b: &Block| RpcMain::new(Gives(b.clone()), moving(), &ChainParams::testnet()).block(&id);
    assert_eq!(asked(&block), Ok(Some(block.clone())));
    assert!(asked(&damaged).is_err());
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
        let view = RpcMain::new(rpc, p, &ChainParams::testnet());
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
    let view = RpcMain::new(Direct::new(&f), moving(), &ChainParams::testnet());
    let first = MainChain::main_parent(&view, &all[90]).unwrap();
    assert_eq!(MainView::main_parent(&view, &all[90]), first);
    let rpc = Direct::new(&f);
    *rpc.before.lock().unwrap() = Box::new(|n| assert!(n < 6, "asked again"));
    let view = RpcMain::new(rpc, moving(), &ChainParams::testnet());
    for _ in 0..50 {
        assert_eq!(MainChain::main_parent(&view, &all[90]).unwrap(), first);
    }
}

/// §7.3: a node that joins needs the main blocks among the shares of two windows, on the main chain or not, and the pool's
/// nodes have them from their own Lataris nodes.
#[test]
fn a_block_off_the_main_chain_is_kept_as_long_as_any_other() {
    let p = params(Network::Regtest);
    for prune in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let f = Fixture::open(dir.path(), p, prune);
        let chain = f.extend(p.genesis_hash, 60, 1);
        // It is 29 blocks below the tip when it comes, and never on the main chain.
        let side = f.block_on(&chain[29], 40, 2);
        let id = side.header.hash();
        let view = RpcMain::new(Direct::new(&f), p, &ChainParams::testnet());
        assert_eq!(view.submit(&side), Ok(Submitted::Stored));
        let mut tip = *f.extend(chain[59], 9, 1).last().unwrap();
        drop((view, f));
        // It is there after a restart, 38 below the tip. Far below, it goes with the main chain's own blocks, if they do.
        for (more, there) in [(0, true), (60, !prune)] {
            let f = Fixture::open(dir.path(), p, prune);
            tip = f.extend(tip, more, 1).last().copied().unwrap_or(tip);
            let view = RpcMain::new(Direct::new(&f), p, &ChainParams::testnet());
            assert_eq!(view.block(&id).unwrap().is_some(), there, "prune: {prune}");
            assert_eq!(view.block(&chain[30]).unwrap().is_some(), there);
            assert!(view.block(&tip).unwrap().is_some());
        }
    }
}

/// A node some of whose answers are changed on their way.
struct Changed {
    node: Direct,
    /// Given the method and its answer.
    change: Mutex<Box<Change>>,
}

type Change = dyn FnMut(&str, &mut Result<Value, ClientError>) + Send;

impl RpcCall for Changed {
    fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let mut answer = self.node.call(method, params);
        (self.change.lock().unwrap())(method, &mut answer);
        answer
    }
}

/// What a template is worth from a node with 50 blocks whose answers `change` changes.
fn changed(
    change: impl FnMut(&str, &mut Result<Value, ClientError>) + Send + 'static,
) -> RpcMain<Changed> {
    let f = Fixture::new(moving());
    f.extend(moving().genesis_hash, 50, 1);
    let rpc = Changed {
        node: Direct::new(&f),
        change: Mutex::new(Box::new(change)),
    };
    RpcMain::new(rpc, moving(), &ChainParams::testnet())
}

/// `field` of the template is `to` instead.
fn with_field(field: &'static str, to: Value) -> RpcMain<Changed> {
    changed(move |method, answer| {
        if let ("getblocktemplate", Ok(v)) = (method, answer) {
            v[field] = to.clone();
        }
    })
}

#[test]
fn a_node_of_another_network_gives_no_template() {
    let said = |view: &RpcMain<Changed>| view.template(None).unwrap_err().0;
    assert!(
        with_field("network", "regtest".into())
            .template(None)
            .is_ok()
    );
    let named = said(&with_field("network", "main".into()));
    assert!(
        named.contains("network main") && named.contains("regtest"),
        "{named}"
    );
    // One that calls itself the same and began otherwise. It is asked before the first template and whenever it was gone.
    let (asked, other, gone) = <(Arc<AtomicUsize>, Arc<AtomicBool>, Arc<AtomicBool>)>::default();
    let (a, o, g) = (Arc::clone(&asked), Arc::clone(&other), Arc::clone(&gone));
    let view = changed(move |method, answer| {
        if method == "getblockhash"
            && answer
                .as_ref()
                .is_ok_and(|v| *v == json!(moving().genesis_hash.to_string()))
        {
            a.fetch_add(1, Ordering::Relaxed);
            if o.load(Ordering::Relaxed) {
                *answer = Ok(json!(BlockHash::ZERO.to_string()));
            }
        }
        if g.load(Ordering::Relaxed) {
            *answer = Err(ClientError::Connection("gone".into()));
        }
    });
    other.store(true, Ordering::Relaxed);
    let first = said(&view);
    assert!(first.contains("its first block is 0000"), "{first}");
    other.store(false, Ordering::Relaxed);
    assert!(view.template(None).is_ok());
    let so_far = asked.load(Ordering::Relaxed);
    assert!(view.template(None).is_ok());
    assert_eq!(asked.load(Ordering::Relaxed), so_far, "once is enough");
    // It goes, and there is another one at the same port.
    gone.store(true, Ordering::Relaxed);
    assert!(view.tip().is_err());
    gone.store(false, Ordering::Relaxed);
    other.store(true, Ordering::Relaxed);
    assert_eq!(said(&view), first);
}

#[test]
fn a_template_with_other_bits_or_another_key_than_its_chain_gives_is_refused() {
    let right = with_field("version", 1.into()).template(None).unwrap();
    let (bits, key) = (right.main.child_bits, right.main.child_seed);
    for (field, same, other) in [
        ("bits", format!("{bits:08x}"), format!("{:08x}", bits + 1)),
        ("seed_hash", key.to_string(), BlockHash::ZERO.to_string()),
    ] {
        assert!(with_field(field, same.into()).template(None).is_ok());
        let e = with_field(field, other.into()).template(None).unwrap_err();
        assert!(e.0.contains("other bits or another key"), "{field}: {e}");
    }
}

#[test]
fn a_template_pays_the_subsidy_and_its_fees_to_the_unit() {
    let subsidy = moving().subsidy(51).units();
    let tx = hex::encode(moving().genesis.txs[0].encode());
    let of = |fees: &'static [u64], value: u64| {
        let tx = tx.clone();
        let view = changed(move |method, answer| {
            if let ("getblocktemplate", Ok(v)) = (method, answer) {
                let txs = fees.iter().map(|fee| json!({ "data": tx, "fee": fee }));
                v["transactions"] = txs.collect();
                v["coinbasevalue"] = value.into();
            }
        });
        view.template(None).map(|t| t.coinbase_value)
    };
    for (fees, sum) in [(&[][..], 0), (&[7], 7), (&[7, 0, 1_000], 1_007)] {
        assert_eq!(of(fees, subsidy + sum), Ok(subsidy + sum));
        for wrong in [subsidy + sum - 1, subsidy + sum + 1, 0, u64::MAX] {
            let e = of(fees, wrong).unwrap_err().0;
            assert!(e.contains(&format!("pays {wrong} units")), "{e}");
            assert!(e.contains(&(subsidy + sum).to_string()), "{e}");
        }
    }
    // More than there can be.
    assert!(of(&[u64::MAX], subsidy - 1).is_err());
}

#[test]
fn templates_blocks_and_submissions() {
    let p = moving();
    let f = Fixture::new(p);
    let chain = f.extend(p.genesis_hash, 50, 1);
    let view = RpcMain::new(Direct::new(&f), p, &ChainParams::testnet());
    let t = view.template(None).unwrap();
    assert_eq!(t.parent, chain[49]);
    assert_eq!(t.main, f.truth(&chain[49]));
    assert_eq!(t.min_time, t.main.mtp + 1);
    assert_eq!(t.coinbase_value, p.subsidy(51).units());
    assert!(t.txs.is_empty() && !t.id.is_empty());
    assert_eq!(t.max_weight, p.max_block_weight);
    let time = f.node.state().chain.tip().header.time;
    let state = MainState {
        blocks: 50,
        headers: 50,
        time,
        peers: 0,
        first_download: true, // its last block is years old
    };
    assert_eq!(view.state(), Ok(state));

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

    // The node keeps that one, but nothing of a block on top of it: a pool node has to (§7.3).
    let on_it = f.block_on(&greedy.header.hash(), 30, 1);
    assert!(matches!(view.submit(&on_it), Ok(Submitted::Refused(_))));
    let there = |b: &Block| view.block(&b.header.hash()).unwrap().is_some();
    assert_eq!((there(&greedy), there(&on_it)), (true, false));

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
        engine.name_peer(&a.to_string(), &[*a]);
    }
    let main = Arc::new(RpcMain::new(Direct::new(f), p, &ChainParams::testnet()));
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
        let t = RpcMain::new(Direct::new(&nodes[who]), p, &ChainParams::testnet())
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
                        txs: t.txs.into_iter().map(|(tx, _)| tx).collect(),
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

/// What a mining thread does with the job on `parent`: search until `wanted` takes a hash, then hand it in.
fn dig(jobs: &Jobs, parent: ShareId, wanted: impl Fn(&Job, &[u8; 32]) -> bool) -> BlockHash {
    let job = loop {
        let job = jobs.job(Duration::from_secs(60)).expect("a job");
        if job.data().parent == parent {
            break job;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut work = job.work(b"some thread", ltr_node::now()).unwrap();
    loop {
        let hash = Sha256dPow.hash(&job.seed(), &work.header.to_bytes());
        let hash = *hash.unwrap().as_bytes();
        if wanted(&job, &hash) {
            jobs.found(&job, &work, &hash);
            return work.header.hash();
        }
        work.header.nonce += 1;
    }
}

/// Two miners with a share node each beside one Lataris node: twelve shares, then a block, which is the Lataris node's new
/// tip and pays both of them for their shares, to the unit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_make_shares_and_a_block_that_pays_the_window() {
    let p = moving();
    let f = Fixture::new(p);
    // The blocks came fast, so only some of the shares can be blocks.
    f.extend(p.genesis_hash, 100, 1);
    let a = share_node(13, &f, p, &[]).await;
    let b = share_node(14, &f, p, &[a.address().unwrap()]).await;
    let (tell, news) = mpsc::channel();
    let start = |n: &ShareNode, payout| {
        let main = Arc::new(RpcMain::new(Direct::new(&f), p, &ChainParams::testnet()));
        let fitness = Fitness::new(Network::Regtest, p.target_spacing);
        Jobs::start(
            n.handle(),
            main,
            fitness,
            support::lock(payout),
            tell.clone(),
        )
        .unwrap()
    };
    let miners = [start(&a, 1), start(&b, 2)];
    let mut line = vec![*ShareChain::new(support::easy(50), &p.genesis_hash).chain_id()];
    for i in 0..13 {
        // The first miner finds every third share, and the block.
        let jobs = &miners[usize::from(i % 3 != 0)];
        let last = i == 12;
        let id = dig(jobs, line[i], |job, h| {
            h <= job.share_target() && (h <= job.main_target()) == last
        });
        line.push(*id.as_hash());
        for n in [&a, &b] {
            let mut best = n.best();
            let there = best.wait_for(|x| *x == *id.as_hash());
            let there = tokio::time::timeout(Duration::from_secs(60), there).await;
            there.expect("both nodes have the share").unwrap();
        }
    }
    let block = line.pop().unwrap();
    line.remove(0);
    let tip = async {
        while f.node.state().chain.tip().hash != BlockHash(block) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let tip = tokio::time::timeout(Duration::from_secs(60), tip).await;
    tip.expect("the block is the new tip");

    // §6.2 by hand: whoever has a sixteenth of the window's work or more is paid directly.
    let chain = a.stop().await.unwrap();
    let share = |id| chain.chain().share(id).unwrap();
    let work = |id| block_work(target_from_compact(share(id).data.share_bits).unwrap());
    let of = |payout| {
        let mine = line
            .iter()
            .filter(|id| share(id).data.payout == support::lock(payout));
        mine.map(work).fold(U256::ZERO, |sum, w| sum + w)
    };
    let (first, second, finder) = (of(1), of(2), work(&block));
    let value = p.subsidy(101).units();
    let part = |w| u64::try_from(U256::from(value) * w / (first + second + finder)).unwrap();
    assert!(
        first * U256::from(16u8) > second && line.iter().all(|id| share(id).data.uncles.is_empty())
    );
    let paid_second = part(second);
    let lost = value - part(first) - part(finder) - paid_second;
    assert!(lost <= 2, "less than a unit for each part: {lost}");
    let view = RpcMain::new(Direct::new(&f), p, &ChainParams::testnet());
    let found = view.block(&BlockHash(block)).unwrap().unwrap();
    let outputs = found.txs[0].outputs.iter();
    let outputs: Vec<_> = outputs.map(|o| (o.lock.clone(), o.value.units())).collect();
    let to = |payout| support::lock(payout).to_output_lock();
    assert_eq!(
        outputs,
        [(to(2), paid_second), (to(1), value - paid_second)]
    );

    // Both miners' own nodes took all they found, and the main chain the block.
    for jobs in &miners {
        assert!(jobs.stop(Duration::from_secs(60)));
    }
    drop((miners, tell));
    let news: Vec<News> = news.iter().collect();
    let took = |n: &&News| matches!(n, News::Share { taken: true, .. });
    assert_eq!(news.iter().filter(took).count(), 13);
    let answer = Some(Submitted::Tip);
    let found = News::Block {
        id: BlockHash(block),
        height: 101,
        answer,
    };
    assert!(news.contains(&found) && news.len() == 14, "{news:?}");
    b.stop().await.unwrap();
}
