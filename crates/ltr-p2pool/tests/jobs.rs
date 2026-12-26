//! A miner's jobs beside a running node, over a main chain that the test controls: what they are made of, when they
//! change, and where what is found goes. No test here depends on how fast it runs.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_consensus::pow::PowHasher;
use ltr_consensus::testkit::Sha256dPow;
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::util::Rng;
use ltr_p2pool::chain::Template;
use ltr_p2pool::fork::Past;
use ltr_p2pool::job::{Job, Plan, Stock, Why, Work};
use ltr_p2pool::main_chain::{MainChain, MainError, MainState, MainTemplate, MainTip, Submitted};
use ltr_p2pool::net::driver::Node;
use ltr_p2pool::net::engine::{Clock, Config, Engine, Memory, UPLOAD, desktop_budgets};
use ltr_p2pool::net::jobs::{Fitness, Jobs, News};
use ltr_p2pool::net::side::SideHeaders;
use ltr_p2pool::params::StartBlock;
use ltr_p2pool::{ChainParams, MainParent, ShareChain};
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, Network, OutPoint, SEQUENCE_FINAL, Transaction, TxIn,
    TxOut, Txid, Witness,
};
use support::{H, MAIN_BITS, NOW, SUBSIDY, T0, easy, lock, main_id};

/// Main bits that one share in some hundreds meets.
const SOFT: u32 = 0x1F3F_FFFF;

/// How long the node may say nothing in these tests.
const SILENCE: Duration = Duration::from_secs(3);

/// A main chain with its tip at `height`.
struct Main {
    now: Mutex<(u32, u32)>, // the tip's height, and the template's number
    changed: Condvar,
    bits: u32,
    gone: AtomicBool,
    behind: AtomicBool,
    /// How long a template is held back, in milliseconds.
    holds: AtomicU64,
    /// Whoever asks anything waits.
    hangs: AtomicBool,
    got: Mutex<Vec<BlockHash>>,
    /// A block above the tip at `now` that is on the active chain.
    top: Mutex<Option<BlockHash>>,
}

impl Main {
    fn new(bits: u32) -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new((10, 0)),
            changed: Condvar::new(),
            bits,
            gone: AtomicBool::new(false),
            behind: AtomicBool::new(false),
            holds: AtomicU64::new(200),
            hangs: AtomicBool::new(false),
            got: Mutex::default(),
            top: Mutex::default(),
        })
    }

    fn set(&self, height: u32) {
        let mut now = self.now.lock().unwrap();
        *now = (height, now.1 + 1);
        self.changed.notify_all();
    }

    fn asked(&self) -> Result<(u32, u32), MainError> {
        while self.hangs.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.gone.load(Relaxed) {
            return Err(MainError("off".into()));
        }
        Ok(*self.now.lock().unwrap())
    }

    fn parent(&self, height: u32) -> MainParent {
        MainParent {
            height,
            mtp: 1_000,
            child_bits: self.bits,
            child_seed: BlockHash::ZERO,
            child_subsidy: SUBSIDY,
            after_start: true,
        }
    }
}

impl MainChain for Main {
    fn tip(&self) -> Result<MainTip, MainError> {
        let (height, _) = self.asked()?;
        Ok(MainTip {
            hash: main_id(height),
            height,
            time: unix(),
        })
    }

    fn state(&self) -> Result<MainState, MainError> {
        let (blocks, _) = self.asked()?;
        let ahead = if self.behind.load(Relaxed) { 3 } else { 0 };
        Ok(MainState {
            blocks,
            headers: blocks + ahead,
            time: unix(),
            peers: 1,
            first_download: false,
        })
    }

    fn active(&self, from: u32, most: u32) -> Result<Vec<BlockHash>, MainError> {
        let (height, _) = self.asked()?;
        let mut active: Vec<_> = (from..=height.min(from + most - 1)).map(main_id).collect();
        if from == height + 1 {
            active.extend(*self.top.lock().unwrap());
        }
        Ok(active)
    }

    fn main_parent(&self, id: &BlockHash) -> Result<Option<MainParent>, MainError> {
        let (height, _) = self.asked()?;
        let known = (0..=height).find(|h| main_id(*h) == *id);
        Ok(known.map(|h| self.parent(h)))
    }

    fn headers(&self, _: &BlockHash, _: usize) -> Result<Vec<BlockHeader>, MainError> {
        Ok(Vec::new())
    }

    fn branch(&self, _: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError> {
        Ok(None)
    }

    fn block(&self, _: &BlockHash) -> Result<Option<Block>, MainError> {
        Ok(None)
    }

    fn template(&self, after: Option<&str>) -> Result<MainTemplate, MainError> {
        // A long-poll, but a short one.
        let same = |now: &mut (u32, u32)| after == Some(now.1.to_string().as_str());
        let now = self.now.lock().unwrap();
        let wait = Duration::from_millis(self.holds.load(Relaxed));
        drop(self.changed.wait_timeout_while(now, wait, same).unwrap());
        let (height, number) = self.asked()?;
        Ok(MainTemplate {
            parent: main_id(height),
            main: self.parent(height),
            min_time: 1_001,
            coinbase_value: SUBSIDY,
            max_weight: 800_000,
            txs: Vec::new(),
            id: number.to_string(),
        })
    }

    fn submit(&self, block: &Block) -> Result<Submitted, MainError> {
        self.asked()?;
        let mut got = self.got.lock().unwrap();
        let id = block.header.hash();
        if got.contains(&id) {
            return Ok(Submitted::Known);
        }
        got.push(id);
        Ok(Submitted::Tip)
    }
}

fn unix() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap().as_secs()
}

/// A node without peers over `main`, and jobs that pay `lock(1)`.
fn start(main: &Arc<Main>) -> (Node, Jobs, mpsc::Receiver<News>) {
    let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
    let config = Config {
        chain: easy(50),
        network: Network::Regtest,
        outbound: 8,
        inbound: 0,
        listen_port: 0,
        user_agent: "/test/".into(),
        budgets: desktop_budgets(1),
        hear: 0,
        upload: UPLOAD,
    };
    let memory = Memory {
        addresses: AddrMan::new([1; 32]),
        bans: BanList::default(),
        anchors: Vec::new(),
        past: Past::default(),
        side: SideHeaders::default(),
    };
    let clock = Clock {
        at: Instant::now(),
        unix: unix(),
    };
    let chain = ShareChain::new(config.chain.clone(), &genesis);
    let rng = Rng::from_seed(1);
    let engine = Engine::new(config, chain, Arc::new(Sha256dPow), memory, rng, clock);
    let chain: Arc<dyn MainChain> = Arc::clone(main) as _;
    let node = Node::start(engine, None, Arc::clone(&chain), None, Network::Regtest, 0).unwrap();
    let (news, heard) = mpsc::channel();
    let fitness = Fitness::new(Network::Regtest, 600).with_silence(SILENCE);
    let jobs = Jobs::start(node.handle(), chain, fitness, lock(1), news).unwrap();
    (node, jobs, heard)
}

/// Waits, a minute at most, until `f` gives something.
fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn job(jobs: &Jobs) -> Arc<Job> {
    jobs.job(Duration::from_secs(60)).expect("a job")
}

/// Searches `job` for a hash that `wanted` takes.
fn dig(job: &Job, extranonce: &[u8], wanted: impl Fn(&[u8; 32]) -> bool) -> (Work, [u8; 32]) {
    let mut work = job.work(extranonce, unix()).unwrap();
    loop {
        let hash = Sha256dPow.hash(&job.seed(), &work.header.to_bytes());
        let hash = *hash.unwrap().as_bytes();
        if wanted(&hash) {
            return (work, hash);
        }
        work.header.nonce += 1;
    }
}

/// A share of `job` that is no block, handed in.
fn share(jobs: &Jobs, job: &Job, extranonce: &[u8]) -> ltr_p2pool::ShareId {
    let is_share = |h: &[u8; 32]| h <= job.share_target() && h > job.main_target();
    let (work, hash) = dig(job, extranonce, is_share);
    jobs.found(job, &work, &hash);
    *work.header.hash().as_hash()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_job_follows_the_best_share_the_template_and_the_main_tip() {
    let main = Main::new(MAIN_BITS);
    let (node, jobs, news) = start(&main);
    let first = job(&jobs);
    assert_eq!(first.main_parent(), main_id(10));
    assert_eq!(first.data().height, 1);
    assert_eq!(jobs.why(), None);

    // A share: the next job is on it, and pays it.
    let a = share(&jobs, &first, b"a");
    assert!(first.is_stale(), "at once");
    let second = job(&jobs);
    assert_eq!((second.data().parent, second.data().height), (a, 2));
    let took = |id| News::Share {
        id,
        height: 1,
        taken: true,
    };
    let wait = Duration::from_secs(60);
    assert_eq!(news.recv_timeout(wait).unwrap(), took(a));

    // Another template on the same block, then a new block.
    main.set(10);
    until("the second job ends", || second.is_stale().then_some(()));
    let third = job(&jobs);
    assert_eq!(third.data().parent, a);
    assert!(!Arc::ptr_eq(third.stock(), second.stock()));
    main.set(11);
    until("the third job ends", || third.is_stale().then_some(()));
    let fourth = job(&jobs);
    assert_eq!(fourth.main_parent(), main_id(11));
    assert_eq!(fourth.data().parent, a);

    // What is found on a stale job counts too: the next job names it as an uncle.
    let late = share(&jobs, &first, b"late");
    assert_eq!(news.recv_timeout(wait).unwrap(), took(late));
    until("the fourth job ends", || fourth.is_stale().then_some(()));
    let fifth = job(&jobs);
    assert_eq!(
        (fifth.data().parent, &fifth.data().uncles),
        (a, &vec![late])
    );

    // Without news it stays.
    std::thread::sleep(Duration::from_millis(2_500));
    assert!(!fifth.is_stale() && Arc::ptr_eq(&job(&jobs), &fifth));
    assert!(jobs.stop(wait) && fifth.is_stale());
    assert_eq!(jobs.why(), Some(Why::Stopped));
    node.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_share_that_the_node_does_not_take_is_said_to_be_none() {
    let main = Main::new(MAIN_BITS);
    let (node, jobs, news) = start(&main);
    let job = job(&jobs);
    // The miner computes wrong hashes: this one is no share.
    let (work, _) = dig(&job, b"wrong", |h| h > job.share_target());
    jobs.found(&job, &work, job.share_target());
    let said = news.recv_timeout(Duration::from_secs(60)).unwrap();
    let none = News::Share {
        id: *work.header.hash().as_hash(),
        height: 1,
        taken: false,
    };
    assert_eq!(said, none);
    jobs.stop(Duration::ZERO);
    node.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_is_with_the_main_chain_before_the_node_looks_at_its_share() {
    let main = Main::new(SOFT);
    let (node, jobs, news) = start(&main);
    let job = job(&jobs);
    let (work, hash) = dig(&job, b"block", |h| h <= job.main_target());
    let id = work.header.hash();
    // The node is in the middle of something long.
    let (go, held) = mpsc::channel::<()>();
    let handle = node.handle();
    let busy = tokio::spawn(async move { handle.with(move |_| held.recv().is_ok()).await });
    jobs.found(&job, &work, &hash);
    until("the block arrives", || {
        main.got.lock().unwrap().contains(&id).then_some(())
    });
    let wait = Duration::from_secs(60);
    let block = News::Block {
        id,
        height: 11,
        answer: Some(Submitted::Tip),
    };
    assert_eq!(news.recv_timeout(wait).unwrap(), block);
    assert!(news.try_recv().is_err(), "nothing about the share yet");
    // A stop waits for the share, but not for ever.
    assert!(!jobs.stop(Duration::from_millis(50)));
    go.send(()).unwrap();
    assert_eq!(busy.await.unwrap(), Some(true));
    assert!(jobs.stop(wait));
    let share = News::Share {
        id: *id.as_hash(),
        height: 1,
        taken: true,
    };
    assert_eq!(news.recv_timeout(wait).unwrap(), share);
    assert_eq!(node.stop().await.unwrap().chain().best(), *id.as_hash());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_the_node_handed_in_first_is_still_said_to_be_the_tip_or_not() {
    let main = Main::new(SOFT);
    let (node, jobs, news) = start(&main);
    for (extranonce, answer) in [(b"a", Submitted::Tip), (b"b", Submitted::Stored)] {
        let job = job(&jobs);
        let (work, hash) = dig(&job, extranonce, |h| h <= job.main_target());
        let id = work.header.hash();
        main.got.lock().unwrap().push(id);
        // It is on top, or a block of somebody else's is.
        let on_top = if answer == Submitted::Tip {
            id
        } else {
            main_id(77)
        };
        *main.top.lock().unwrap() = Some(on_top);
        jobs.found(&job, &work, &hash);
        let block = |n: News| match n {
            News::Block { id, answer, .. } => Some((id, answer)),
            News::Share { .. } | News::Decided { .. } => None,
        };
        let told = news.iter().find_map(block);
        assert_eq!(told, Some((id, Some(answer))));
    }
    jobs.stop(Duration::ZERO);
    node.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_found_while_the_node_is_away_is_said_to_be_the_tip_once_it_is() {
    let main = Main::new(SOFT);
    let (node, jobs, news) = start(&main);
    let job = job(&jobs);
    let (work, hash) = dig(&job, b"block", |h| h <= job.main_target());
    let (id, height) = (work.header.hash(), 11);
    main.gone.store(true, Relaxed);
    jobs.found(&job, &work, &hash);
    let wait = Duration::from_secs(60);
    let block = || loop {
        match news.recv_timeout(wait).unwrap() {
            News::Share { .. } => {}
            about_the_block => return about_the_block,
        }
    };
    let answer = None;
    assert_eq!(block(), News::Block { id, height, answer });
    // Whether this thread or the engine hands it in first.
    *main.top.lock().unwrap() = Some(id);
    main.gone.store(false, Relaxed);
    let answer = Submitted::Tip;
    assert_eq!(block(), News::Decided { id, height, answer });
    jobs.stop(Duration::ZERO);
    node.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_node_to_build_on_there_is_no_job_until_it_is_back() {
    let main = Main::new(MAIN_BITS);
    let (node, jobs, _news) = start(&main);
    for (what, why) in [
        (&main.gone, Why::NoNode("off".into())),
        (
            &main.behind,
            Why::CatchingUp {
                blocks: 10,
                headers: 13,
            },
        ),
    ] {
        let before = job(&jobs);
        what.store(true, Relaxed);
        until("the reason", || jobs.why().filter(|w| *w == why));
        assert!(before.is_stale());
        assert!(jobs.job(Duration::ZERO).is_none());
        // Nobody has to do anything.
        what.store(false, Relaxed);
        let after = job(&jobs);
        assert_eq!(after.main_parent(), main_id(10));
        assert_eq!(jobs.why(), None);
    }
    jobs.stop(Duration::ZERO);
    node.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_that_hangs_is_noticed_and_one_that_holds_back_a_template_does_not_hang() {
    let main = Main::new(MAIN_BITS);
    main.holds.store(3_600_000, Relaxed);
    let (node, jobs, _news) = start(&main);
    let first = job(&jobs);
    // There is no news for much longer than a hanging node is given.
    std::thread::sleep(2 * SILENCE);
    assert_eq!(jobs.why(), None);
    assert!(!first.is_stale());
    // Now nothing is answered any more. The template would be waited for all the same.
    main.hangs.store(true, Relaxed);
    let why = until("the reason", || jobs.why());
    assert_eq!(why, Why::NoNode("it has not answered for 3 s".into()));
    assert!(first.is_stale() && jobs.job(Duration::ZERO).is_none());
    main.hangs.store(false, Relaxed);
    job(&jobs);
    assert_eq!(jobs.why(), None);
    // Its thread waits for the template: a new one lets it end.
    main.set(11);
    jobs.stop(Duration::ZERO);
    node.stop().await.unwrap();
}

/// `n` transactions of different sizes, each with its fee.
fn some_txs(n: u8) -> Vec<(Transaction, u64)> {
    let tx = |i: u8| Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(Txid(ltr_crypto::sha256(&[i])), 0),
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![vec![i; 100 * usize::from(i % 7)]]),
        }],
        outputs: vec![TxOut {
            value: Amount::from_units(1),
            lock: lock(1).to_output_lock(),
        }],
        lock_time: 0,
    };
    (0..n).map(|i| (tx(i), 1_000 + u64::from(i))).collect()
}

fn fees(txs: &[(Transaction, u64)]) -> u64 {
    txs.iter().map(|(_, fee)| fee).sum()
}

/// A chain of shares of `payees` different locks, and a template of the main chain with `txs`.
fn stocked(payees: u16, txs: u8, max_weight: u64) -> (H, Arc<Stock>) {
    let mut h = H::new(easy(200));
    let g = h.genesis();
    h.line(g, payees, 1);
    let t = h.template(g, 10, lock(1), T0);
    let stock = Stock::new(MainTemplate {
        parent: t.main_parent,
        main: t.main,
        min_time: T0 - 999,
        coinbase_value: SUBSIDY + fees(&some_txs(txs)),
        max_weight,
        txs: some_txs(txs),
        id: String::new(),
    });
    (h, Arc::new(stock))
}

fn planned(h: &mut H, stock: &Arc<Stock>, now: u64) -> Result<Job, Why> {
    let parent = h.chain.best();
    let uncles = h.chain.eligible_uncles(&parent);
    let plan = Plan::new(&mut h.chain, parent, &uncles, stock, lock(3), now)?;
    Job::new(plan, Arc::clone(stock))
}

#[test]
fn a_jobs_block_is_the_one_the_chain_builds() {
    for (payees, txs) in [(0, 0), (0, 3), (5, 0), (5, 1), (5, 2), (5, 5), (100, 40)] {
        let (mut h, stock) = stocked(payees, txs, 800_000);
        let now = T0 + 5_000;
        let job = planned(&mut h, &stock, now).unwrap();
        for extranonce in [&b""[..], b"one thread", &[9; 63]] {
            let work = job.work(extranonce, now).unwrap();
            let t = Template {
                payout: lock(3),
                coinbase_value: stock.template().coinbase_value,
                extranonce: extranonce.to_vec(),
                txs: some_txs(txs).into_iter().map(|(tx, _)| tx).collect(),
                ..h.template(h.chain.best(), 10, lock(3), now)
            };
            assert_eq!(
                job.solved(&work),
                h.chain.build(&t).unwrap(),
                "{payees}, {txs}"
            );
        }
        assert!(
            job.work(&[0; 64], now).is_none(),
            "too long for the witness item"
        );
        // Later, only the first share of a chain keeps its time.
        let later = if payees == 0 { now } else { now + 7 };
        assert_eq!(job.time(now + 7), later);
        let (mut work, _) = dig(&job, b"", |h| h <= job.share_target());
        work.header.time = later;
        while Sha256dPow
            .hash(&job.seed(), &work.header.to_bytes())
            .unwrap()
            .as_bytes()
            > job.share_target()
        {
            work.header.nonce += 1;
        }
        h.add(job.solved(&work).0).expect("the chain takes it");
    }
}

#[test]
fn a_full_template_makes_room_for_the_coinbase_and_claims_no_fee_it_leaves_out() {
    let (_, stock) = stocked(0, 40, 800_000);
    let all: u64 = (stock.template().txs.iter())
        .map(|(tx, _)| tx.weight())
        .sum();
    let mut kept_least = usize::MAX;
    for max in (12_000..all + 12_000).step_by(1_777) {
        // A hundred payees, the finder among them: 64 outputs, and one more if the lottery does not draw the finder.
        let (mut h, stock) = stocked(100, 40, max);
        let job = planned(&mut h, &stock, T0 + 5_000).unwrap();
        let work = job.work(&[1; 63], T0 + 5_000).unwrap();
        let (share, block) = job.solved(&work);
        assert!(block.txs[0].outputs.len() >= 64);
        let kept = block.txs.len() - 1;
        kept_least = kept_least.min(kept);
        let txs = &stock.template().txs;
        assert!(
            block.txs[1..]
                .iter()
                .eq(txs[..kept].iter().map(|(tx, _)| tx))
        );
        assert!(block.weight() <= max);
        if let Some((next, _)) = txs.get(kept) {
            assert!(block.weight() + next.weight() > max, "one more would fit");
        }
        let value = SUBSIDY + fees(&txs[..kept]);
        let paid: u64 = block.txs[0].outputs.iter().map(|o| o.value.units()).sum();
        assert_eq!((paid, share.data.coinbase_value), (value, value));
    }
    assert!(kept_least < 5, "{kept_least}");
}

#[test]
fn what_would_be_no_valid_share_is_no_job() {
    let (mut h, stock) = stocked(5, 0, 800_000);
    // The last share's time is T0 + 50, and the median of the times so far T0 + 30.
    assert!(planned(&mut h, &stock, T0 + 31 - 60).is_ok());
    let clock = planned(&mut h, &stock, T0 + 31 - 61).unwrap_err();
    assert_eq!(clock, Why::Clock(61));
    // The pool's best share is on main block 10; this node is at block 1, then at block 0.
    let at = |height, value| {
        let t = h.template(h.genesis(), height, lock(1), T0);
        Arc::new(Stock::new(MainTemplate {
            parent: t.main_parent,
            main: t.main,
            coinbase_value: value,
            ..stock.template().clone()
        }))
    };
    let (one, none, nothing) = (at(1, SUBSIDY), at(0, SUBSIDY), at(10, 0));
    let mut on_30 = H::new(easy(200));
    let t = on_30.template(on_30.genesis(), 11, lock(1), T0);
    let s = on_30.make(&t);
    on_30.add(s).unwrap();
    assert!(planned(&mut on_30, &one, NOW).is_ok());
    let below = planned(&mut on_30, &none, NOW).unwrap_err();
    assert_eq!(below, Why::BelowPool { node: 1, pool: 12 });
    assert_eq!(
        planned(&mut on_30, &nothing, NOW).unwrap_err(),
        Why::NoValue
    );
    // The share chain starts at block 20, and this node is at block 10.
    let start = StartBlock {
        height: 20,
        id: main_id(20),
    };
    let mut later = H::new(ChainParams {
        start: Some(start),
        ..easy(200)
    });
    let main = MainParent {
        after_start: false,
        ..stock.template().main
    };
    let early = Arc::new(Stock::new(MainTemplate {
        main,
        ..stock.template().clone()
    }));
    let early = planned(&mut later, &early, NOW).unwrap_err();
    assert_eq!(
        early,
        Why::BeforeStart {
            node: 10,
            start: 20
        }
    );
}
