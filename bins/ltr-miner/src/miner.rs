//! The mining loop.
//!
//! - A **template thread** keeps the current [`Job`] fresh with `getblocktemplate` long-polls:
//!   the node answers when its tip changes, when new transactions have waited 5 s, or after 60 s.
//! - **Worker threads** search nonces with RandomX-LTR under the template's key ([POW-2], [POW-3]),
//!   each with its own virtual machine on the shared dataset (fast mode) or cache (light mode,
//!   `hasher.rs`). Each puts `tag ‖ worker ‖ extranonce` in its coinbase, so every worker has its
//!   own header (the coinbase witness feeds the header's witness root) and nonce space. After
//!   [`ROLL_AFTER`] nonces a worker rolls its extranonce: a new coinbase, a new witness root, a
//!   fresh nonce space. The header time follows the clock (never below the template's `mintime`).
//!   When the key changes, workers drop their machines and the dataset is rebuilt for the new key.
//! - The **calling thread** submits solutions with `submitblock`, keeps the statistics, and starts a
//!   thread that ended again (`Post`).

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_primitives::encode::Encode;
use ltr_primitives::{Block, OutputLock};
use ltr_rpc::client::Client;
use serde_json::{Value, json};

use crate::hasher::{HEADER_LEN, Mode, Preparer};
use crate::search::{RxSearch, set_time};
use crate::work::Job;

/// Nonces searched before a worker rolls its extranonce.
pub const ROLL_AFTER: u64 = 1 << 32;

/// Miner settings.
#[derive(Clone, Debug)]
pub struct MinerConfig {
    /// Worker threads.
    pub threads: usize,
    /// Where block rewards go.
    pub payee: OutputLock,
    /// Coinbase tag.
    pub tag: Vec<u8>,
    /// Stop after this many accepted blocks (0: never).
    pub max_blocks: u64,
    /// Log the hash rate this often.
    pub stats_every: Duration,
    /// Roll the extranonce after this many nonces (tests shorten it).
    pub roll_after: u64,
    /// Fast, light or auto ([`Mode`]).
    pub mode: Mode,
    /// Ask for large pages (falls back quietly).
    pub large_pages: bool,
}

/// What a run achieved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Blocks found.
    pub found: u64,
    /// Blocks the node accepted as its new tip.
    pub accepted: u64,
    /// Blocks it did not.
    pub rejected: u64,
    /// Hashes computed.
    pub hashes: u64,
    /// Wall-clock milliseconds.
    pub elapsed_ms: u64,
    /// Extranonce rolls.
    pub rolls: u64,
    /// Heights of accepted blocks.
    pub heights: Vec<u32>,
}

impl Summary {
    /// Average hashes per second.
    pub fn hashrate(&self) -> u64 {
        self.hashes.saturating_mul(1000) / self.elapsed_ms.max(1)
    }
}

struct Shared {
    job: RwLock<Option<Arc<Job>>>,
    stop: AtomicBool,
    hashes: AtomicU64,
    rolls: AtomicU64,
}

impl Shared {
    fn current(&self) -> Option<Arc<Job>> {
        self.job
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn install(&self, job: Option<Arc<Job>>) {
        let mut slot = self.job.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = slot.as_ref() {
            old.stale.store(true, Ordering::Relaxed);
        }
        *slot = job;
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `1234567` → `1.23 M`.
pub fn si(n: u128) -> String {
    const UNITS: [&str; 7] = ["", " k", " M", " G", " T", " P", " E"];
    let mut unit = 0;
    let mut scaled = n.saturating_mul(100);
    while scaled >= 100_000 && unit + 1 < UNITS.len() {
        scaled /= 1000;
        unit += 1;
    }
    let suffix = UNITS.get(unit).copied().unwrap_or("");
    if unit == 0 {
        format!("{n}")
    } else {
        format!("{}.{:02}{suffix}", scaled / 100, scaled % 100)
    }
}

/// Fetch templates until stopped. `fetch(None)` is a plain request, `fetch(Some(id))` a
/// long-poll.
fn template_loop(shared: &Shared, fetch: &dyn Fn(Option<&str>) -> Result<Value, String>) {
    let mut next_id = 1u64;
    let mut longpoll: Option<String> = None;
    while !shared.stop.load(Ordering::Relaxed) {
        match fetch(longpoll.as_deref()).and_then(|v| Job::from_template(&v, next_id)) {
            Ok(job) => {
                let current = shared.current();
                let fresh = current.as_ref().is_none_or(|c| {
                    c.is_stale() || c.prev_hash != job.prev_hash || c.longpollid != job.longpollid
                });
                longpoll = Some(job.longpollid.clone());
                if fresh {
                    tracing::info!(
                        height = job.height,
                        bits = format!("{:08x}", job.bits),
                        txs = job.txs.len(),
                        fees = job.fees.units(),
                        "new work"
                    );
                    next_id += 1;
                    shared.install(Some(Arc::new(job)));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "no block template; retrying");
                shared.install(None);
                longpoll = None;
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// One mining thread, until the miner stops. An error when it cannot go on: the calling thread then
/// starts it again, with a new virtual machine ([`Post`]).
fn worker(
    index: usize,
    shared: &Shared,
    config: &MinerConfig,
    found: &Sender<Block>,
    preparer: &Preparer,
) -> Result<(), String> {
    let mut extranonce = 0u64;
    let mut slot: Option<RxSearch> = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let Some(job) = shared.current().filter(|j| !j.is_stale()) else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        // The template's key: drop the machine of another key before asking for this one's.
        if slot
            .as_ref()
            .is_none_or(|s| s.prepared().seed != job.seed_hash)
        {
            drop(slot.take());
            slot = Some(
                preparer
                    .get(&job.seed_hash)
                    .and_then(|p| RxSearch::new(p, preparer.large_pages()))
                    .map_err(|e| format!("RandomX is not ready: {e}"))?,
            );
        }
        let Some(search) = slot.as_mut() else {
            continue;
        };
        'roll: loop {
            let mut extra = config.tag.clone();
            extra.extend_from_slice(&u16::try_from(index).unwrap_or(u16::MAX).to_le_bytes());
            extra.extend_from_slice(&extranonce.to_le_bytes());
            extranonce = extranonce.wrapping_add(1);
            let mut block = job.block(&config.payee, &extra, unix_now());
            let Ok(mut bytes) = <[u8; HEADER_LEN]>::try_from(block.header.encode()) else {
                return Err(format!("a header is not {HEADER_LEN} bytes"));
            };
            let mut nonce = 0u64;
            while nonce < config.roll_after {
                if job.is_stale()
                    || shared.stop.load(Ordering::Relaxed)
                    || shared
                        .current()
                        .is_some_and(|c| c.seed_hash != search.prepared().seed)
                {
                    break 'roll;
                }
                let time = unix_now().max(job.min_time);
                set_time(&mut bytes, time);
                let count = search.batch().clamp(1, config.roll_after - nonce);
                let out = search
                    .search(&bytes, nonce, count, &job.target, 1)
                    .map_err(|e| format!("the RandomX search failed: {e}"))?;
                shared.hashes.fetch_add(out.tried, Ordering::Relaxed);
                if let Some(hit) = out.hits.first() {
                    block.header.time = time;
                    block.header.nonce = hit.nonce;
                    // Everyone moves on; the next template comes with the new tip.
                    job.stale.store(true, Ordering::Relaxed);
                    let _ = found.send(block);
                    break 'roll;
                }
                if out.tried == 0 {
                    break;
                }
                nonce = nonce.saturating_add(out.tried);
            }
            shared.rolls.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(())
}

/// The pause before a thread that ended is started again; it doubles with each failure in a row, up to
/// [`PAUSE_MAX`].
pub(crate) const PAUSE_FIRST: Duration = Duration::from_secs(1);
/// The longest pause.
const PAUSE_MAX: Duration = Duration::from_secs(60);
/// A thread that ran this long before it ended starts a new count of failures.
const RAN_WELL: Duration = Duration::from_secs(600);
/// This many failures of one thread in a row end the run (after about two minutes of pauses): what is
/// wrong then is not passing, and a program that ends is started afresh by its service manager.
const GIVE_UP: u32 = 8;

type Running = JoinHandle<Result<(), String>>;

/// A thread of the miner and how to start it: one that ends while the miner runs is started again, so
/// that the others do not go on without it unnoticed. (A panic ends the whole program where panics
/// abort, as in the release builds.)
pub(crate) struct Post {
    name: String,
    start: Box<dyn Fn() -> io::Result<Running>>,
    thread: Option<Running>,
    began: Instant,
    again_at: Instant,
    /// Failures in a row.
    failures: u32,
}

impl Post {
    /// A thread named `name` that runs `work`, started at the first [`Post::look`].
    pub(crate) fn new(
        name: String,
        work: impl Fn() -> Result<(), String> + Clone + Send + 'static,
    ) -> Self {
        let start = {
            let name = name.clone();
            move || {
                std::thread::Builder::new()
                    .name(name.clone())
                    .spawn(work.clone())
            }
        };
        let now = Instant::now();
        Self {
            name,
            start: Box::new(start),
            thread: None,
            began: now,
            again_at: now,
            failures: 0,
        }
    }

    /// Whether no thread of it runs now.
    pub(crate) fn is_over(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// See, at `now`, that the thread runs: one that ended is started again after a pause (`first_pause`, then
    /// twice as long each time). The first failure in a row is logged; the last of [`GIVE_UP`] is the
    /// error returned.
    pub(crate) fn look(&mut self, now: Instant, first_pause: Duration) -> Result<(), String> {
        let why = match self.thread.take() {
            Some(t) if !t.is_finished() => {
                self.thread = Some(t);
                return Ok(());
            }
            Some(t) => match t.join() {
                Ok(Ok(())) => "it ended".to_owned(),
                Ok(Err(why)) => why,
                Err(_) => "it panicked".to_owned(),
            },
            None if now < self.again_at => return Ok(()),
            None => {
                self.began = now;
                match (self.start)() {
                    Ok(t) => {
                        self.thread = Some(t);
                        return Ok(());
                    }
                    Err(e) => format!("it cannot be started: {e}"),
                }
            }
        };
        if now.saturating_duration_since(self.began) >= RAN_WELL {
            self.failures = 0;
        }
        self.failures += 1;
        let (name, failures) = (&self.name, self.failures);
        if failures >= GIVE_UP {
            return Err(format!(
                "the {name} thread failed {failures} times in a row, the last time: {why}"
            ));
        }
        if failures == 1 {
            tracing::error!(thread = %name, error = %why, "a thread of the miner stopped: it is started again");
        } else {
            tracing::debug!(thread = %name, error = %why, failures, "a thread of the miner stopped again");
        }
        self.again_at = now + (first_pause * (1 << (failures - 1))).min(PAUSE_MAX);
        Ok(())
    }
}

/// Mine with `client` until `stop` is set or `config.max_blocks` blocks were accepted. An error when one
/// of the miner's threads keeps failing.
pub fn run(
    client: &Arc<Client>,
    config: &MinerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<Summary, String> {
    run_with(client, config, PAUSE_FIRST, stop, worker)
}

/// [`run`] with mining threads that do `work` (tests bring their own).
fn run_with(
    client: &Arc<Client>,
    config: &MinerConfig,
    first_pause: Duration,
    stop: &AtomicBool,
    work: impl Fn(usize, &Shared, &MinerConfig, &Sender<Block>, &Preparer) -> Result<(), String>
    + Clone
    + Send
    + 'static,
) -> Result<Summary, String> {
    let shared = Arc::new(Shared {
        job: RwLock::new(None),
        stop: AtomicBool::new(false),
        hashes: AtomicU64::new(0),
        rolls: AtomicU64::new(0),
    });
    let (found_tx, found_rx) = mpsc::channel::<Block>();
    let mut posts = Vec::new();
    {
        let shared = Arc::clone(&shared);
        let client = Arc::clone(client);
        posts.push(Post::new("template".to_owned(), move || {
            let fetch = |id: Option<&str>| {
                let params = id.map_or_else(|| json!([]), |id| json!([{ "longpollid": id }]));
                client
                    .request("getblocktemplate", &params)
                    .map_err(|e| e.to_string())
            };
            template_loop(&shared, &fetch);
            Ok(())
        }));
    }
    let cpu_threads = config.threads.max(1);
    let preparer = Arc::new(Preparer::new(config.mode, cpu_threads, config.large_pages));
    for i in 0..cpu_threads {
        let shared = Arc::clone(&shared);
        let config = config.clone();
        let found_tx = found_tx.clone();
        let preparer = Arc::clone(&preparer);
        let work = work.clone();
        posts.push(Post::new(format!("mining-{i}"), move || {
            work(i, &shared, &config, &found_tx, &preparer)
        }));
    }

    let start = Instant::now();
    let mut summary = Summary::default();
    let mut last_report = (Instant::now(), 0u64);
    tracing::info!(cpu_threads, "mining");
    let ended = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        if let Err(why) = posts
            .iter_mut()
            .try_for_each(|p| p.look(Instant::now(), first_pause))
        {
            break Err(why);
        }
        match found_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(block) => {
                summary.found += 1;
                let hash = block.hash();
                let hex = hex::encode(block.encode());
                let height = block.txs.first().map_or(0, |c| c.lock_time);
                match client.call("submitblock", &[json!(hex)]) {
                    Ok(Value::Null) => {
                        summary.accepted += 1;
                        summary.heights.push(u32::try_from(height).unwrap_or(0));
                        tracing::info!(height, %hash, "block accepted");
                    }
                    Ok(other) => {
                        summary.rejected += 1;
                        tracing::warn!(height, %hash, result = %other, "block not accepted");
                    }
                    Err(e) => {
                        summary.rejected += 1;
                        tracing::warn!(height, %hash, error = %e, "submitblock failed");
                    }
                }
                if config.max_blocks > 0 && summary.accepted >= config.max_blocks {
                    break Ok(());
                }
            }
            // Never disconnected: every mining thread's post holds a sender.
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
        let (at, hashes) = last_report;
        if at.elapsed() >= config.stats_every {
            let now_hashes = shared.hashes.load(Ordering::Relaxed);
            let ms = u64::try_from(at.elapsed().as_millis())
                .unwrap_or(u64::MAX)
                .max(1);
            let rate = u128::from(now_hashes - hashes) * 1000 / u128::from(ms);
            tracing::info!(
                hashrate = format!("{}H/s", si(rate)),
                accepted = summary.accepted,
                rejected = summary.rejected,
                "progress"
            );
            last_report = (Instant::now(), now_hashes);
        }
    };
    shared.stop.store(true, Ordering::Relaxed);
    summary.hashes = shared.hashes.load(Ordering::Relaxed);
    summary.rolls = shared.rolls.load(Ordering::Relaxed);
    summary.elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    // The template thread may be inside a long-poll (up to 60 s): don't wait for it.
    drop(posts);
    ended.map(|()| summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn si_formats() {
        assert_eq!(si(999), "999");
        assert_eq!(si(1_234), "1.23 k");
        assert_eq!(si(16_777_216), "16.77 M");
        assert_eq!(si(5_000_000_000), "5.00 G");
    }

    #[test]
    fn workers_roll_the_extranonce_and_find_easy_blocks() {
        // A regtest-difficulty job: about every other hash wins.
        let tmpl = serde_json::json!({
            "version": 1, "height": 3, "bits": "207fffff",
            "previousblockhash": "22".repeat(32),
            "mintime": 1, "curtime": 1, "coinbasevalue": 1000, "fees": 0,
            "transactions": [], "longpollid": "0:0", "seed_hash": "44".repeat(32),
        });
        let shared = Arc::new(Shared {
            job: RwLock::new(Some(Arc::new(
                Job::from_template(&tmpl, 1).unwrap_or_else(|e| panic!("{e}")),
            ))),
            stop: AtomicBool::new(false),
            hashes: AtomicU64::new(0),
            rolls: AtomicU64::new(0),
        });
        let config = MinerConfig {
            threads: 1,
            payee: ltr_consensus::testkit::TestKey::new(1).lock(),
            tag: b"/test/".to_vec(),
            max_blocks: 1,
            stats_every: Duration::from_secs(60),
            roll_after: 1,
            mode: Mode::Light,
            large_pages: false,
        };
        let preparer = Preparer::new(Mode::Light, 1, false);
        let (tx, rx) = mpsc::channel();
        let handle = {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || worker(0, &shared, &config, &tx, &preparer))
        };
        let found = rx.recv_timeout(Duration::from_secs(30));
        shared.stop.store(true, Ordering::Relaxed);
        assert_eq!(handle.join().ok(), Some(Ok(())), "it stops when asked");
        let block = found.unwrap_or_else(|e| panic!("{e}"));
        let target = ltr_consensus::pow::target_from_compact(block.header.bits).unwrap_or_default();
        // The block's RandomX-LTR hash under the job's key meets its target ([POW-3]).
        let pow = ltr_randomx::hash_once(&[0x44; 32], &block.header.to_bytes(), true)
            .unwrap_or([0xFF; 32]);
        assert!(ltr_consensus::pow::hash_meets_target(
            &ltr_crypto::Hash256::from_bytes(pow),
            target
        ));
        assert_eq!(block.header.nonce, 0, "one nonce per roll here");
        assert!(
            shared.current().is_some_and(|j| j.is_stale()),
            "a solved job is stale"
        );
        assert_eq!(block.compute_merkle_root(), Some(block.header.merkle_root));
    }

    /// A miner without a node (nothing listens on its port) whose mining threads do `work`.
    fn run_without_a_node(
        threads: usize,
        stop: &AtomicBool,
        work: impl Fn(usize, &Shared) -> Result<(), String> + Clone + Send + 'static,
    ) -> Result<Summary, String> {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}");
        let client = Arc::new(Client::with_user(&url, "u", "p", Duration::from_secs(5)));
        let config = MinerConfig {
            threads,
            payee: ltr_consensus::testkit::TestKey::new(1).lock(),
            tag: b"/test/".to_vec(),
            max_blocks: 0,
            stats_every: Duration::from_secs(60),
            roll_after: 1,
            mode: Mode::Light,
            large_pages: false,
        };
        run_with(
            &client,
            &config,
            Duration::from_millis(1),
            stop,
            move |i, shared, _, _, _| work(i, shared),
        )
    }

    fn wait_for_the_stop(shared: &Shared) {
        while !shared.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_mining_thread_that_ends_is_started_again_and_the_others_go_on() {
        let starts = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, done) = (Arc::clone(&starts), Arc::clone(&stop));
        let ran = run_without_a_node(2, &stop, move |i, shared| {
            let start = seen[i].fetch_add(1, Ordering::Relaxed);
            // The second thread fails, ends without a word, panics, and then runs.
            match (i, start) {
                (1, 0) => return Err("no memory".into()),
                (1, 1) => return Ok(()),
                (1, 2) => panic!("a test's"),
                (1, 3) => done.store(true, Ordering::Relaxed),
                _ => {}
            }
            wait_for_the_stop(shared);
            Ok(())
        });
        assert!(ran.is_ok(), "{ran:?}");
        let starts = [&starts[0], &starts[1]].map(|n| n.load(Ordering::Relaxed));
        assert_eq!(starts, [1, 4], "how often each thread was started");
    }

    #[test]
    fn a_mining_thread_that_keeps_failing_ends_the_run_with_its_reason() {
        let stop = AtomicBool::new(false);
        let ran = run_without_a_node(2, &stop, |i, shared| {
            if i == 1 {
                return Err("no memory".into());
            }
            wait_for_the_stop(shared);
            Ok(())
        });
        assert_eq!(
            ran,
            Err("the mining-1 thread failed 8 times in a row, the last time: no memory".into())
        );
    }

    #[test]
    fn failures_far_apart_are_not_counted_together() {
        let mut post = Post::new("mining-0".into(), || Err("no memory".into()));
        let mut now = Instant::now();
        // Start it, then see `ran` later that it ended.
        let mut fail_after = |ran: Duration| {
            now += PAUSE_MAX;
            post.look(now, PAUSE_FIRST).unwrap();
            while post.thread.as_ref().is_some_and(|t| !t.is_finished()) {
                std::thread::sleep(Duration::from_millis(1));
            }
            now += ran;
            post.look(now, PAUSE_FIRST)
        };
        for _ in 0..3 {
            fail_after(RAN_WELL).unwrap();
            for _ in 2..GIVE_UP {
                fail_after(Duration::ZERO).unwrap();
            }
        }
        fail_after(Duration::ZERO).unwrap_err();
    }
}
