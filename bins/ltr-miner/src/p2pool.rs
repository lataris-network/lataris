//! Mining in the pool without an operator (docs/P2POOL.md): the miner runs a node of the share chain
//! (`ltr-p2pool`) in its own process, beside the user's Lataris node.
//!
//! - The **share-chain node** has its threads and its directory, which one program at a time uses.
//! - **Jobs** ([`Jobs`]) come from it and from the Lataris node's templates; every one has two targets. What is found is
//!   handed in by [`Jobs::found`], a main block to the Lataris node first.
//! - **Mining threads** search as the solo miner's do, each with its own extranonce: a number drawn at the start of the
//!   program, so that two machines of one owner never hash the same header, the thread's and a counter.
//! - RandomX is there once for all of them ([`SharedRandomx`]).
//! - The **calling thread** starts a thread that ended again, reports, and ends the run in bounded time.
//!
//! It is offered on the test network and regtest only ([`share_chain`]).

mod extranonce;
mod notices;
mod randomx;
mod status;

use std::collections::BTreeSet;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_consensus::pow::PowHasher;
use ltr_p2pool::disk::Ahead;
use ltr_p2pool::job::{Job, Work};
use ltr_p2pool::main_chain::{MainChain, MainTip, Newest, Submitted};
use ltr_p2pool::main_rpc::{RpcCall, RpcMain};
use ltr_p2pool::net::driver::{self, Handle, Node};
use ltr_p2pool::net::engine::{Config, Engine, UPLOAD, desktop_budgets};
use ltr_p2pool::net::jobs::{Fitness, Jobs, News};
use ltr_p2pool::{ChainParams, PayoutLock};
use ltr_primitives::{BlockHash, Network};
use ltr_rpc::client::{Client, ClientError};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::time::timeout;

use extranonce::Run;
use ltr_p2pool::Figures;
use ltr_p2pool::net::engine::{ClockOff, OwnShares, Stats};
use notices::Notices;
use status::{Meter, Status};

pub use randomx::SharedRandomx;
pub use status::FILE as STATUS_FILE;

use crate::hasher::Mode;
use crate::miner::{PAUSE_FIRST, Post};
use crate::search::{RxSearch, set_time};

/// Peers this node connects to (docs/design/p2pool.md §8.3).
const OUTBOUND: usize = 8;
/// Peers that may connect to it, if it accepts any.
const INBOUND: usize = 64;
/// After joining, it hears from so many groups of peers before it mines (§5.5). On regtest, where all
/// of them are on one computer, from one, and from none if it was given no peer.
const HEAR: usize = 3;
/// How long a question to the Lataris node may take, but for a template, which is waited for ([`NodeRpc`]).
pub const QUICK: Duration = Duration::from_secs(30);
/// The name of a peer that is not connected is looked up again after this.
const LOOK_UP_AGAIN: Duration = Duration::from_secs(30);
/// Shares on the disk that are ahead of this computer's clock are looked at again after this.
const CLOCK_AGAIN: Duration = Duration::from_secs(10);
/// So long nothing is left out of them: a clock that is behind after the start is usually set within a minute or two. And
/// so long an old main block has to stay the newest one before the main chain is taken to stand still.
const CLOCK_PATIENCE: Duration = Duration::from_mins(2);
/// The end of a run waits so long for what was found last to be handed in, then so long for the node to write its files:
/// with [`LEAVE`] less than the ten seconds after which some systems end a program by force. What is on the disk holds at
/// any moment, so one that is ended so loses a second of shares at most, and its peers have them.
const HAND_IN: Duration = Duration::from_secs(3);
const CLOSE: Duration = Duration::from_secs(5);
/// How long it waits for its mining threads: one of them may be preparing RandomX, which cannot be interrupted.
const LEAVE: Duration = Duration::from_millis(500);

/// The share chain of `network`. This is the one place that says where this kind of mining is offered.
pub fn share_chain(network: Network) -> Result<ChainParams, String> {
    match network {
        Network::Main => Err(
            "--p2pool is on the test network and regtest only: add --network testnet, or mine solo (without --p2pool) \
             or for a pool (--pool)"
                .to_owned(),
        ),
        Network::Devnet | Network::Regtest => Ok(ChainParams::testnet()),
    }
}

/// The port of the share network (§8.4).
pub const fn default_port(network: Network) -> u16 {
    match network {
        Network::Main => 47_360,
        Network::Devnet => 47_460,
        Network::Regtest => 47_560,
    }
}

/// How many groups of peers a miner on `network` hears first ([`HEAR`]), if it was given a peer or if not.
const fn groups_to_hear(network: Network, has_peer: bool) -> usize {
    match network {
        Network::Regtest if has_peer => 1,
        Network::Regtest => 0,
        Network::Main | Network::Devnet => HEAR,
    }
}

/// The Lataris node beside this one.
pub struct NodeRpc {
    /// For everything but templates; answers within [`QUICK`].
    pub quick: Client,
    /// For templates, which the node holds back for up to a minute.
    pub patient: Client,
}

impl RpcCall for NodeRpc {
    fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let client = if method == "getblocktemplate" {
            &self.patient
        } else {
            &self.quick
        };
        client.request(method, &params)
    }
}

/// Settings.
#[derive(Clone, Debug)]
pub struct P2poolConfig {
    /// The network.
    pub network: Network,
    /// Where this miner's part of every block goes.
    pub payout: PayoutLock,
    /// The share-chain node's own directory; made if it is not there.
    pub dir: PathBuf,
    /// Peers to stay connected to, `host` or `host:port`.
    pub peers: Vec<String>,
    /// Where to accept peers, if anywhere.
    pub listen: Option<SocketAddr>,
    /// Mining threads.
    pub threads: usize,
    /// Fast, light or auto.
    pub mode: Mode,
    /// Ask for large pages (falls back quietly).
    pub large_pages: bool,
    /// Report this often.
    pub stats_every: Duration,
    /// Roll the extranonce after this many nonces (tests shorten it).
    pub roll_after: u64,
    /// Stop after this many shares the node took (0: never).
    pub max_shares: u64,
    /// Stop after this many blocks the Lataris node took as its tip (0: never).
    pub max_blocks: u64,
}

/// What a run achieved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct P2poolSummary {
    /// Shares found.
    pub shares: u64,
    /// Those that this miner's own share-chain node took.
    pub taken: u64,
    /// Main blocks among them.
    pub blocks: u64,
    /// Those that are the Lataris node's new tip.
    pub accepted: u64,
    /// Those that it refused for good.
    pub refused: u64,
    /// Hashes computed.
    pub hashes: u64,
    /// Wall-clock milliseconds.
    pub elapsed_ms: u64,
}

impl P2poolSummary {
    /// Average hashes per second.
    pub fn hashrate(&self) -> u64 {
        self.hashes.saturating_mul(1000) / self.elapsed_ms.max(1)
    }

    fn note(&mut self, news: &News) {
        match news {
            News::Share { id, height, taken } => {
                self.shares += 1;
                self.taken += u64::from(*taken);
                if *taken {
                    tracing::info!(height, share = %id, "share found");
                } else {
                    tracing::warn!(height, share = %id, "this share does not count: the share-chain node did not take it");
                }
            }
            News::Block { id, height, answer } => {
                self.blocks += 1;
                match answer {
                    Some(answer) => self.decided(id, *height, answer),
                    None => {
                        tracing::warn!(height, hash = %id, "the Lataris node could not be given the block: it is tried again");
                    }
                }
            }
            News::Decided { id, height, answer } => self.decided(id, *height, answer),
        }
    }

    /// What the Lataris node says about a block, be it at once or later.
    fn decided(&mut self, id: &BlockHash, height: u32, answer: &Submitted) {
        if *answer == Submitted::Tip {
            self.accepted += 1;
            tracing::info!(height, hash = %id, "block accepted");
        } else {
            self.refused += u64::from(matches!(answer, Submitted::Refused(_)));
            tracing::warn!(height, hash = %id, result = ?answer, "block not accepted");
        }
    }
}

/// What the mining threads share.
struct Shared {
    jobs: Jobs,
    randomx: Arc<SharedRandomx>,
    run: Run,
    stop: AtomicBool,
    hashes: AtomicU64,
}

/// Mine until `stop` is set or enough was found. An error when it cannot start, or when a mining thread keeps failing.
pub fn run(
    config: &P2poolConfig,
    rpc: NodeRpc,
    stop: &Arc<AtomicBool>,
) -> Result<P2poolSummary, String> {
    let chain = share_chain(config.network)?;
    let threads = config.threads.max(1);
    let randomx = Arc::new(SharedRandomx::new(config.mode, threads, config.large_pages));
    let pow = Arc::clone(&randomx) as Arc<dyn PowHasher>;
    let Some(Beside {
        runtime,
        node,
        jobs,
        news,
    }) = start_node(config, chain, &pow, rpc, stop)?
    else {
        return Ok(P2poolSummary::default());
    };
    let shared = Arc::new(Shared {
        jobs,
        randomx,
        run: Run::draw(),
        stop: AtomicBool::new(false),
        hashes: AtomicU64::new(0),
    });
    name_peers(config, &runtime, node.handle(), Arc::downgrade(&shared));
    let mut posts: Vec<Post> = (0..threads)
        .map(|i| {
            let (shared, roll_after) = (Arc::clone(&shared), config.roll_after);
            let work = move || worker(i, &shared, roll_after);
            Post::new(format!("mining-{i}"), work)
        })
        .collect();
    let started = Instant::now();
    let mut status = Status::new(config.network);
    let mut notices = Notices::default();
    let ended = watch(
        config,
        &shared,
        &runtime,
        &node,
        &news,
        &mut posts,
        &mut status,
        &mut notices,
        stop,
    );
    close(&shared, runtime, node, &posts, &news, &mut status.found);
    (status.running, status.idle, status.hashrate) = (false, None, 0);
    tell(&mut status, &mut notices, &config.dir);
    let mut summary = status.found;
    summary.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    ended.map(|()| summary)
}

/// Write the status as it is now.
fn tell(status: &mut Status, notices: &mut Notices, dir: &std::path::Path) {
    status.time = unix_now();
    if status.running {
        for line in notices.look(status, Instant::now()) {
            line.log();
        }
    }
    if let Some(line) = notices.written(&status.write(dir)) {
        line.log();
    }
}

/// What the share-chain node says about itself.
struct Look {
    peers: (usize, usize),
    clock: Option<ClockOff>,
    last_hour: OwnShares,
    pool: Figures,
    node: Stats,
}

/// Ask it. The answer comes when the node's thread has time, which this one does not wait for.
fn ask(node: &Node, runtime: &tokio::runtime::Runtime, own: PayoutLock) -> mpsc::Receiver<Look> {
    let (tell, answer) = mpsc::channel();
    let node = node.handle();
    runtime.spawn(async move {
        let look = move |e: &mut Engine| Look {
            peers: e.connections(),
            clock: e.clock_off(),
            last_hour: e.own_shares(),
            pool: e.figures(&own),
            node: e.stats(),
        };
        if let Some(look) = node.with(look).await {
            let _ = tell.send(look);
        }
    });
    answer
}

/// The share-chain node and the jobs it makes.
struct Beside {
    runtime: tokio::runtime::Runtime,
    node: Node,
    jobs: Jobs,
    news: mpsc::Receiver<News>,
}

/// Start them; `None` if `stop` was set first.
fn start_node(
    config: &P2poolConfig,
    chain: ChainParams,
    pow: &Arc<dyn PowHasher>,
    rpc: NodeRpc,
    stop: &AtomicBool,
) -> Result<Option<Beside>, String> {
    let dir = &config.dir;
    let params = ltr_consensus::params(config.network);
    let main: Arc<dyn MainChain> = Arc::new(RpcMain::new(rpc, params, &chain));
    let inbound = config.listen.map_or(0, |_| INBOUND);
    let engine_config = Config {
        chain,
        network: config.network,
        outbound: OUTBOUND,
        inbound,
        listen_port: config.listen.map_or(0, |a| a.port()),
        user_agent: format!("/ltr-miner:{}/", env!("CARGO_PKG_VERSION")),
        budgets: desktop_budgets(std::thread::available_parallelism().map_or(1, usize::from)),
        hear: groups_to_hear(config.network, !config.peers.is_empty()),
        upload: UPLOAD,
    };
    let open = |newest: Newest<'_>| {
        let (config, pow) = (engine_config.clone(), Arc::clone(pow));
        driver::open(dir, config, &params.genesis_hash, pow, newest)
    };
    let newest = || main.tip().ok();
    let opened = open_when_the_clock_is_right(open, newest, CLOCK_AGAIN, CLOCK_PATIENCE, stop)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let Some((engine, files)) = opened else {
        return Ok(None);
    };
    if files.left_out() > 0 {
        tracing::warn!(
            shares = files.left_out(),
            "shares were left out: they are ahead of this computer's clock. The file with them is kept as shares.ahead"
        );
    }
    if config.peers.is_empty() && config.listen.is_none() && engine.memory().addresses.is_empty() {
        tracing::warn!("no --p2pool-peer given: this share chain is this miner's alone");
    }
    let shares = engine.chain().height(&engine.chain().best()).unwrap_or(0);
    let (tell, news) = mpsc::channel();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("p2pool-net")
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the network's threads: {e}"))?;
    let (node, jobs) = runtime.block_on(async {
        let listener = match config.listen {
            Some(a) => Some(
                TcpListener::bind(a)
                    .await
                    .map_err(|e| format!("cannot accept peers on {a}: {e}"))?,
            ),
            None => None,
        };
        let node = Node::start(
            engine,
            Some(files),
            Arc::clone(&main),
            listener,
            config.network,
            inbound,
        )
        .map_err(|e| format!("cannot start the share-chain node: {e}"))?;
        let fitness = Fitness::new(config.network, params.target_spacing);
        let jobs = Jobs::start(node.handle(), main, fitness, config.payout, tell)
            .map_err(|e| format!("cannot start the miner's jobs: {e}"))?;
        Ok::<_, String>((node, jobs))
    })?;
    tracing::info!(
        network = config.network.name(),
        dir = %dir.display(),
        height = shares,
        listening = %node.address().map_or_else(|| "no".to_owned(), |a| a.to_string()),
        "share-chain node started"
    );
    Ok(Some(Beside {
        runtime,
        node,
        jobs,
        news,
    }))
}

/// What `open` opens, or `None` if `stop` was set first. A computer without a clock of its own has the wrong time until it
/// has asked for it, so shares that are ahead of it are no reason to give up: `open` is tried again after `pause`. If they
/// are ahead for longer than `patience`, they may be from while the clock was wrong: `open` then gets the main chain's
/// `newest` block, which can show that it is right now. An old one shows nothing. If it stays the newest for `patience`, the
/// main chain stands still, as it does when every miner of a pool that is all of its network has stopped, and there is no
/// other block before they mine again. So `open` is told that, and goes on without those shares.
fn open_when_the_clock_is_right<T>(
    mut open: impl FnMut(Newest<'_>) -> io::Result<T>,
    mut newest: impl FnMut() -> Option<MainTip>,
    pause: Duration,
    patience: Duration,
    stop: &AtomicBool,
) -> io::Result<Option<T>> {
    let mut since: Option<Instant> = None;
    // The main chain's newest block, and since when it is that.
    let mut still: Option<(BlockHash, Instant)> = None;
    loop {
        let tip = since.and_then(|_| newest());
        let now = Instant::now();
        let waited = |since: Instant| now.duration_since(since) >= patience;
        // A node that did not answer may have been away: what it says next is news.
        still = tip.as_ref().map(|t| match still {
            Some((hash, from)) if hash == t.hash => (hash, from),
            _ => (t.hash, now),
        });
        let known = match (&tip, still) {
            (Some(t), Some((_, from))) if t.is_old(unix_now()) && waited(from) => {
                tracing::warn!(
                    "the Lataris node has had no new block for more than an hour, so nothing shows whether this computer's \
                     clock is right: going on without the shares that are ahead of it"
                );
                Newest::StandsStill
            }
            (Some(t), _) if since.is_some_and(waited) => Newest::Is(t),
            _ => Newest::Unknown,
        };
        let e = match open(known) {
            Ok(t) => return Ok(Some(t)),
            Err(e) => e,
        };
        if Ahead::of(&e).is_none() {
            return Err(e);
        }
        if since.is_none() {
            tracing::warn!(
                "not mining: {e}. If the clock is wrong, set it. If it is right, the miner leaves these shares out once \
                 the Lataris node's newest block shows it, or there has been none for a while. It goes on by itself"
            );
            since = Some(Instant::now());
        }
        let again = Instant::now() + pause;
        while Instant::now() < again {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100).min(pause));
        }
    }
}

/// The calling thread's work while the miner runs.
#[allow(clippy::too_many_arguments, reason = "the parts of one run")]
fn watch(
    config: &P2poolConfig,
    shared: &Shared,
    runtime: &tokio::runtime::Runtime,
    node: &Node,
    news: &mpsc::Receiver<News>,
    posts: &mut [Post],
    status: &mut Status,
    notices: &mut Notices,
    stop: &AtomicBool,
) -> Result<(), String> {
    let disk = node.disk_error();
    let mut idle = None;
    let (mut meter, mut line_meter) = (Meter::new(), Meter::new());
    let every = status::EVERY.min(config.stats_every);
    let (mut next_look, mut asked) = (Instant::now(), None);
    loop {
        let summary = &mut status.found;
        let enough = |wanted, got| wanted > 0 && got >= wanted;
        if stop.load(Ordering::Relaxed)
            || enough(config.max_shares, summary.taken)
            || enough(config.max_blocks, summary.accepted)
        {
            return Ok(());
        }
        for p in posts.iter_mut() {
            p.look(Instant::now(), PAUSE_FIRST)?;
        }
        match news.recv_timeout(Duration::from_millis(200)) {
            Ok(n) => summary.note(&n),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err("the share-chain node has stopped".to_owned());
            }
        }
        // Why there is no work, once for each reason and not for every second that one of them counts.
        let why = shared.jobs.why();
        let kind = why.as_ref().map(std::mem::discriminant);
        if kind != idle {
            if let Some(why) = &why {
                tracing::warn!("not mining: {why}");
            } else {
                tracing::info!("mining");
            }
            idle = kind;
        }
        status.idle = why.map(|w| w.to_string());
        let now = Instant::now();
        let (since, answer) = match asked.take() {
            Some(question) => question,
            None if now < next_look => continue,
            None => (now, ask(node, runtime, config.payout)),
        };
        match answer.try_recv() {
            Ok(look) => {
                next_look = now + every;
                let hashes = shared.hashes.load(Ordering::Relaxed);
                (status.peers, status.pool, status.node) = (look.peers, look.pool, look.node);
                (status.clock, status.last_hour) = (look.clock, look.last_hour);
                status.fast = shared.randomx.look(now).or(status.fast);
                status.hashrate = meter.read(hashes);
                if let Some(value) = shared.jobs.value() {
                    status.value = value;
                }
                status.disk_error.clone_from(&disk.borrow());
                tell(status, notices, &config.dir);
                if line_meter.age() >= config.stats_every {
                    tracing::info!("{}", status.line(line_meter.read(hashes)));
                }
            }
            Err(TryRecvError::Empty) if since.elapsed() < QUICK => asked = Some((since, answer)),
            Err(_) => return Err("the share-chain node does not answer".to_owned()),
        }
    }
}

/// End the run: what was found last is handed in, and the files are written. Bounded by [`HAND_IN`], [`CLOSE`] and
/// [`LEAVE`], whatever hangs.
fn close(
    shared: &Shared,
    runtime: tokio::runtime::Runtime,
    node: Node,
    posts: &[Post],
    news: &mpsc::Receiver<News>,
    summary: &mut P2poolSummary,
) {
    shared.stop.store(true, Ordering::Relaxed);
    let leave = Instant::now() + LEAVE;
    while Instant::now() < leave && !posts.iter().all(Post::is_over) {
        std::thread::sleep(Duration::from_millis(5));
    }
    if !shared.jobs.stop(HAND_IN) {
        tracing::warn!("what was found last may not have reached the Lataris node");
    }
    let closed = runtime.block_on(async { timeout(CLOSE, node.stop()).await });
    if closed.is_err() {
        tracing::warn!(
            "the share-chain node did not close in time: what it has not written yet is fetched again"
        );
    }
    // A connection or a question that hangs does not hold up the end.
    runtime.shutdown_background();
    for n in news.try_iter() {
        summary.note(&n);
    }
    summary.hashes = shared.hashes.load(Ordering::Relaxed);
}

/// Tell the node where the peers are that the user named, on a thread of its own, and again as long as one is not
/// connected: the network may come up after the miner, and a name can get another address.
fn name_peers(
    config: &P2poolConfig,
    runtime: &tokio::runtime::Runtime,
    node: Handle,
    run: Weak<Shared>,
) {
    let (names, port) = (config.peers.clone(), default_port(config.network));
    if names.is_empty() {
        return;
    }
    let runtime = runtime.handle().clone();
    std::thread::spawn(move || {
        let mut unknown = BTreeSet::new();
        loop {
            let connected = |name: &str| {
                let name = name.to_owned();
                runtime.block_on(node.with(move |e| e.is_connected_to(&name)))
            };
            let tell = |name: &str, addrs: Vec<SocketAddr>| {
                let name = name.to_owned();
                runtime.block_on(node.with(move |e| e.name_peer(&name, &addrs)));
            };
            look_up_names(
                &names,
                &mut unknown,
                connected,
                |name| look_up(name, port),
                tell,
            );
            let again = Instant::now() + LOOK_UP_AGAIN;
            while Instant::now() < again {
                if run.upgrade().is_none_or(|r| r.stop.load(Ordering::Relaxed)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    });
}

/// Look up those of `names` that are not `connected`, and `tell` their addresses. What cannot be looked up is said once
/// until it can.
fn look_up_names(
    names: &[String],
    unknown: &mut BTreeSet<String>,
    connected: impl Fn(&str) -> Option<bool>,
    mut look_up: impl FnMut(&str) -> Result<Vec<SocketAddr>, String>,
    mut tell: impl FnMut(&str, Vec<SocketAddr>),
) {
    // The node says nothing any more once it has stopped.
    for name in names.iter().filter(|n| connected(n) == Some(false)) {
        match look_up(name) {
            Ok(addrs) => {
                unknown.remove(name);
                tell(name, addrs);
            }
            Err(e) => {
                if unknown.insert(name.clone()) {
                    tracing::warn!(peer = %name, error = %e, "the peer's address is not known yet: it is looked up again");
                }
            }
        }
    }
}

/// The addresses of `name`, which is `host:port` or a host with the network's default port.
fn look_up(name: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let bare = name.trim_matches(['[', ']']);
    if !name.contains(':') || bare.parse::<std::net::Ipv6Addr>().is_ok() {
        return every((bare, port).to_socket_addrs());
    }
    every(name.to_socket_addrs())
}

/// Every address that was found, once.
fn every(found: io::Result<impl Iterator<Item = SocketAddr>>) -> Result<Vec<SocketAddr>, String> {
    let mut all = Vec::new();
    for addr in found.map_err(|e| e.to_string())? {
        if !all.contains(&addr) {
            all.push(addr);
        }
    }
    if all.is_empty() {
        return Err("no address".to_owned());
    }
    Ok(all)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One mining thread, until the run ends. After an error it is started again ([`Post`]).
fn worker(index: usize, shared: &Shared, roll_after: u64) -> Result<(), String> {
    let mut roll = 0u64;
    let mut slot: Option<RxSearch> = None;
    let stopped = || shared.stop.load(Ordering::Relaxed);
    while !stopped() {
        let Some(job) = shared.jobs.job(Duration::from_millis(100)) else {
            continue;
        };
        if slot
            .as_ref()
            .is_none_or(|s| s.prepared().seed != job.seed())
        {
            // The machine of another key goes before this one's is asked for.
            drop(slot.take());
            let made = (shared.randomx.get(&job.seed()))
                .and_then(|p| RxSearch::new(p, shared.randomx.large_pages()));
            slot = Some(made.map_err(|e| format!("RandomX is not ready: {e}"))?);
        }
        let Some(machine) = slot.as_mut() else {
            continue;
        };
        let extranonce = shared.run.extranonce(index, roll);
        roll = roll.wrapping_add(1);
        let hashes = &shared.hashes;
        if let Some((work, hash)) = search(
            &job,
            machine,
            &extranonce,
            roll_after,
            hashes,
            unix_now,
            stopped,
        )? {
            shared.jobs.found(&job, &work, &hash);
        }
    }
    Ok(())
}

/// Search `job` with one extranonce for a share, and give it with its hash. Without one it ends after `roll_after`
/// nonces, with the job, or when `stopped` says so. The header has the time that `now` says for each batch of nonces.
fn search(
    job: &Job,
    machine: &mut RxSearch,
    extranonce: &[u8],
    roll_after: u64,
    hashes: &AtomicU64,
    now: impl Fn() -> u64,
    stopped: impl Fn() -> bool,
) -> Result<Option<(Work, [u8; 32])>, String> {
    let mut work = job
        .work(extranonce, now())
        .ok_or("the extranonce is too long")?;
    let mut bytes = work.header.to_bytes();
    let mut nonce = 0u64;
    while nonce < roll_after && !job.is_stale() && !stopped() {
        let time = job.time(now());
        set_time(&mut bytes, time);
        let count = machine.batch().clamp(1, roll_after - nonce);
        let out = machine
            .search(&bytes, nonce, count, job.share_target(), 1)
            .map_err(|e| format!("the RandomX search failed: {e}"))?;
        hashes.fetch_add(out.tried, Ordering::Relaxed);
        if let Some(hit) = out.hits.first() {
            (work.header.time, work.header.nonce) = (time, hit.nonce);
            return Ok(Some((work, hit.hash)));
        }
        if out.tried == 0 {
            break;
        }
        nonce = nonce.saturating_add(out.tried);
    }
    Ok(None)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ltr_consensus::pow::PowError;
    use ltr_crypto::Hash256;
    use ltr_p2pool::job::{Plan, Stock};
    use ltr_p2pool::main_chain::MainTemplate;
    use ltr_p2pool::{MainParent, MainView, ShareChain};

    use super::*;

    #[test]
    fn main_is_refused_and_the_others_have_a_chain_of_their_own() {
        let refused = share_chain(Network::Main).unwrap_err();
        assert!(refused.contains("test network"), "{refused}");
        let ids = [Network::Devnet, Network::Regtest].map(|n| {
            let genesis = ltr_consensus::params(n).genesis_hash;
            share_chain(n).unwrap().chain_id(&genesis)
        });
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn a_clock_that_is_behind_is_waited_for_and_nothing_else_is() {
        let stop = AtomicBool::new(false);
        let (pause, long) = (Duration::from_millis(1), Duration::from_hours(1));
        let mut left = 2u64;
        let open = |newest: Newest<'_>| {
            assert_eq!(newest, Newest::Unknown, "too early to leave anything out");
            if left == 0 {
                return Ok("open");
            }
            left -= 1;
            Err(io::Error::other(Ahead(left)))
        };
        let got = open_when_the_clock_is_right(open, || Some(tip(9)), pause, long, &stop);
        assert_eq!(got.unwrap(), Some("open"));
        let taken =
            |_: Newest<'_>| Err::<(), _>(io::Error::new(io::ErrorKind::WouldBlock, "taken"));
        let got = open_when_the_clock_is_right(taken, || None, pause, long, &stop);
        assert_eq!(got.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        // Told to stop, it waits no longer.
        stop.store(true, Ordering::Relaxed);
        let ahead = |_: Newest<'_>| Err::<(), _>(io::Error::other(Ahead(9)));
        let got = open_when_the_clock_is_right(ahead, || None, long, long, &stop);
        assert_eq!(got.unwrap(), None);
    }

    /// The main block at `height`, just found.
    fn tip(height: u8) -> MainTip {
        MainTip {
            hash: BlockHash(ltr_crypto::sha256d(&[height])),
            height: height.into(),
            time: unix_now(),
        }
    }

    /// The same, found two hours ago.
    fn old(height: u8) -> MainTip {
        let time = unix_now() - 7_200;
        MainTip {
            time,
            ..tip(height)
        }
    }

    #[test]
    fn shares_that_stay_ahead_are_opened_with_the_newest_block() {
        let stop = AtomicBool::new(false);
        let (pause, patience) = (Duration::from_millis(1), Duration::from_millis(30));
        let started = Instant::now();
        let newest = tip(9);
        let open = |known: Newest<'_>| match known {
            Newest::Is(t) if *t == newest => Ok(started.elapsed()),
            Newest::Is(_) => panic!("another block"),
            Newest::StandsStill => panic!("there is a new one"),
            Newest::Unknown => Err(io::Error::other(Ahead(9))),
        };
        // A node that does not answer yet is asked again.
        let asked = std::cell::Cell::new(0);
        let ask = || {
            asked.set(asked.get() + 1);
            (asked.get() > 2).then_some(newest)
        };
        let got = open_when_the_clock_is_right(open, ask, pause, patience, &stop);
        assert!(got.unwrap().unwrap() >= patience);
        assert!(asked.get() > 2);
    }

    #[test]
    fn a_main_chain_that_stands_still_keeps_nobody_from_mining() {
        let stop = AtomicBool::new(false);
        let (pause, patience) = (Duration::from_millis(1), Duration::from_millis(20));
        let begun = Instant::now();
        // An old block shows nothing about the clock: only a chain that stands still opens the file.
        let open = |known: Newest<'_>| {
            assert!(begun.elapsed() < Duration::from_mins(1), "it stays shut");
            match known {
                Newest::StandsStill => Ok(()),
                _ => Err(io::Error::other(Ahead(9))),
            }
        };
        // The node still catches up, for longer than that: whenever it is asked it has another block. Then it does not
        // answer once, and then its newest block stays the same.
        let mut asked = 0u8;
        let mut away = None;
        let newest = || {
            asked = asked.wrapping_add(1) % 200;
            if begun.elapsed() < 3 * patience {
                return Some(old(asked));
            }
            if away.is_none() {
                away = Some(Instant::now());
                return None;
            }
            Some(old(201))
        };
        let got = open_when_the_clock_is_right(open, newest, pause, patience, &stop);
        assert_eq!(got.unwrap(), Some(()));
        assert!(away.unwrap().elapsed() >= patience);
        assert!(begun.elapsed() >= 4 * patience);
    }

    /// A main block from tomorrow shows that the clock is behind, however long it stays the newest. The shares are not at
    /// fault then, and none may be left out.
    #[test]
    fn a_clock_that_is_behind_costs_no_share_though_the_main_chain_stands_still() {
        let stop = AtomicBool::new(false);
        let (pause, patience) = (Duration::from_millis(1), Duration::from_millis(5));
        let tomorrow = MainTip {
            time: unix_now() + 86_400,
            ..tip(9)
        };
        let mut told = 0;
        let open = |known: Newest<'_>| {
            assert_ne!(known, Newest::StandsStill, "the clock is behind");
            told += u8::from(known == Newest::Is(&tomorrow));
            // Long enough for it to have been the newest for as long as anything is waited for.
            stop.store(told > 20, Ordering::Relaxed);
            Err::<(), _>(io::Error::other(Ahead(9)))
        };
        let got = open_when_the_clock_is_right(open, || Some(tomorrow), pause, patience, &stop);
        assert_eq!(got.unwrap(), None);
        assert_eq!(told, 21);
    }

    #[test]
    fn a_block_counts_once_and_as_accepted_also_when_the_node_takes_it_later() {
        let id = BlockHash(ltr_crypto::sha256d(b"a block"));
        let block = |answer| News::Block {
            id,
            height: 9,
            answer,
        };
        let later = |answer| News::Decided {
            id,
            height: 9,
            answer,
        };
        let refused = Submitted::Refused("rejected".into());
        for (news, counted) in [
            (vec![block(Some(Submitted::Tip))], (1, 1, 0)),
            (vec![block(None)], (1, 0, 0)),
            (vec![block(None), later(Submitted::Tip)], (1, 1, 0)),
            (vec![block(None), later(Submitted::Stored)], (1, 0, 0)),
            (vec![block(None), later(refused.clone())], (1, 0, 1)),
            (vec![block(Some(refused))], (1, 0, 1)),
        ] {
            let mut sum = P2poolSummary::default();
            for n in &news {
                sum.note(n);
            }
            assert_eq!((sum.blocks, sum.accepted, sum.refused), counted, "{news:?}");
        }
    }

    #[test]
    fn a_miner_hears_three_groups_first_but_on_regtest() {
        let hear = |network| [false, true].map(|has_peer| groups_to_hear(network, has_peer));
        assert_eq!(hear(Network::Devnet), [3, 3]);
        assert_eq!(hear(Network::Main), [3, 3]);
        assert_eq!(hear(Network::Regtest), [0, 1]);
    }

    /// Every hash is a block, and there is one main block.
    struct Easy(MainParent);

    impl PowHasher for Easy {
        fn name(&self) -> &'static str {
            "easy"
        }
        fn hash(&self, _: &BlockHash, _: &[u8; 120]) -> Result<Hash256, PowError> {
            Ok(Hash256::ZERO)
        }
    }

    impl MainView for Easy {
        fn main_parent(&self, _: &BlockHash) -> Option<MainParent> {
            Some(self.0)
        }
    }

    /// A job on the first share of a chain. Every other hash is a share.
    fn a_job() -> Job {
        let mut params = share_chain(Network::Regtest).unwrap();
        (params.floor_bits, params.genesis_bits) = (0x207F_FFFF, 0x207F_FFFF);
        let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
        let mut chain = ShareChain::new(params, &genesis);
        let main = MainParent {
            height: 10,
            mtp: 1_000,
            child_bits: 0x1D00_FFFF,
            child_seed: BlockHash(ltr_crypto::sha256d(b"key")),
            child_subsidy: 5_000_000_000,
            after_start: true,
        };
        let stock = Arc::new(Stock::new(MainTemplate {
            parent: tip(9).hash,
            main,
            min_time: 1_001,
            coinbase_value: main.child_subsidy,
            max_weight: 800_000,
            txs: Vec::new(),
            id: String::new(),
        }));
        let payout = PayoutLock::new(1, [7; 32]).unwrap();
        let next = |chain: &mut ShareChain| {
            let parent = chain.best();
            let plan = Plan::new(chain, parent, &[], &stock, payout, 1_900_000_000).unwrap();
            Job::new(plan, Arc::clone(&stock)).unwrap()
        };
        // The time of the first share does not go on.
        let first = next(&mut chain);
        let (share, _) = first.solved(&first.work(b"first", 1_900_000_000).unwrap());
        let easy = Easy(main);
        chain.accept(share, &easy, &easy, 1_900_000_000).unwrap();
        next(&mut chain)
    }

    #[test]
    fn a_share_has_the_time_at_which_it_was_found_and_the_hash_of_its_header() {
        let job = a_job();
        let randomx = SharedRandomx::new(Mode::Light, 1, false);
        let mut machine = RxSearch::new(randomx.get(&job.seed()).unwrap(), false).unwrap();
        let hashes = AtomicU64::new(0);
        // A second passes with every look at the clock.
        let clock = std::cell::Cell::new(1_900_000_000);
        let now = || {
            clock.set(clock.get() + 1);
            clock.get()
        };
        let mut look = |after: u64, over: bool| {
            search(&job, &mut machine, b"x", after, &hashes, now, || over).unwrap()
        };
        let (work, hash) = look(1_000, false).unwrap();
        assert_eq!(work.header.time, clock.get());
        assert!(work.header.time > 1_900_000_001, "as its work began");
        let right = randomx.hash(&job.seed(), &work.header.to_bytes()).unwrap();
        assert_eq!(&hash, right.as_bytes());
        assert!(hash <= *job.share_target());
        assert!(hashes.load(Ordering::Relaxed) > work.header.nonce);
        // Nothing is searched for a run that is over, nor on a job that is.
        assert!(look(1_000, true).is_none());
        job.retire();
        assert!(look(1_000, false).is_none());
    }

    #[test]
    fn a_peer_is_a_host_with_or_without_a_port() {
        for (name, addr) in [
            ("127.0.0.1", "127.0.0.1:47460"),
            ("127.0.0.1:9", "127.0.0.1:9"),
            ("::1", "[::1]:47460"),
            ("[::1]", "[::1]:47460"),
            ("[::1]:9", "[::1]:9"),
        ] {
            let got = look_up(name, default_port(Network::Devnet));
            assert_eq!(got.unwrap(), [addr.parse().unwrap()], "{name}");
        }
        assert!(look_up("127.0.0.1:no", 1).is_err());
    }

    #[test]
    fn a_name_is_looked_up_again_as_long_as_the_peer_is_not_connected_and_all_its_addresses_are_told()
     {
        let addr = |n: u8| SocketAddr::from(([10, 0, 0, n], 1));
        let names = ["there", "lost", "unknown"].map(str::to_owned);
        let mut unknown = BTreeSet::new();
        let told = std::cell::RefCell::new(Vec::new());
        for round in 1..=2 {
            look_up_names(
                &names,
                &mut unknown,
                |name| Some(name == "there"),
                |name| match name {
                    // It has moved since the first time.
                    "lost" => every(Ok([addr(round), addr(9), addr(round)].into_iter())),
                    "unknown" => every(Ok(std::iter::empty())),
                    _ => panic!("{name} is connected"),
                },
                |name, addrs| told.borrow_mut().push((name.to_owned(), addrs)),
            );
        }
        let lost = |n| ("lost".to_owned(), vec![addr(n), addr(9)]);
        assert_eq!(told.into_inner(), [lost(1), lost(2)]);
        assert_eq!(unknown.into_iter().collect::<Vec<_>>(), ["unknown"]);
    }
}
