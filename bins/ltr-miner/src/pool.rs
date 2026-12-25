//! Pool mining: a client of the Lataris pool protocol v2 (docs/POOL.md): RandomX-LTR, the job's key in
//! `notify` (`seed_hash`).
//!
//! - The **connection** (the calling thread) subscribes, authorizes, writes shares and
//!   reconnects with a backoff when the pool goes away or does not do its part ([`Patience`]). There
//!   is one connection at a time: the old one is closed before the next is opened.
//! - A **reader thread** per connection turns `notify` into the current [`PoolJob`] and counts
//!   the answers to `submit`.
//! - **Worker threads** search nonces like the solo miner's. Worker `i` uses
//!   `extranonce2 = i (2 bytes) ‖ roll counter`, so no two workers share a coinbase; header
//!   time is the job's `time` plus the seconds since the job arrived (the pool's clock, not
//!   this machine's), never below `min_time`. A worker whose virtual machine fails makes a new one; when
//!   a worker is lost for good, all of them and the connection are started again after a pause ([`run`]).
//!
//! This implementation is independent of `ltr-pool`'s: it rebuilds the header from the job
//! exactly as docs/POOL.md §5 says.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use ltr_crypto::{Hash256, Tag, merkle_node, tagged_hash};
use ltr_primitives::encode::Encode;
use ltr_primitives::{BlockHash, BlockHeader};
use serde_json::{Value, json};

use crate::hasher::{HEADER_LEN, Mode, Preparer};
use crate::search::{MAX_HITS, RxSearch, set_time};

/// The protocol version this client speaks, asked for in `subscribe`.
pub const PROTOCOL: &str = "lataris-pool/2";
/// Longest line read from a pool.
pub const MAX_LINE: usize = 65_536;
/// The request id of a question for a sign of life ([`Patience::ask_after`]).
const SIGN_OF_LIFE_ID: u64 = 3;
/// Request ids from here on are `submit`s.
const FIRST_SUBMIT_ID: u64 = 100;
/// Most addresses of the pool's name tried in one attempt to connect.
const MAX_ADDRESSES: usize = 8;
/// A connection that lasted this long, or brought an accepted share, worked: the next wait starts from one second.
const WORKED_FOR: Duration = Duration::from_secs(60);
/// How long a run that was asked to stop waits for its mining threads.
const LEAVE_WITHIN: Duration = Duration::from_millis(500);
/// Why a connection was not made when the miner was asked to stop meanwhile.
const STOPPED: &str = "the miner was asked to stop";

/// Pool-mode settings.
#[derive(Clone, Debug)]
pub struct PoolConfig {
    /// `host:port`.
    pub pool: String,
    /// The payout address.
    pub user: String,
    /// A worker name (may be empty).
    pub worker: String,
    /// CPU worker threads.
    pub threads: usize,
    /// Stop after this many accepted shares (0: never).
    pub max_shares: u64,
    /// Log the hash rate this often.
    pub stats_every: Duration,
    /// Nonces before a worker rolls its extranonce2.
    pub roll_after: u64,
    /// Fast, light or auto.
    pub mode: Mode,
    /// Ask for large pages.
    pub large_pages: bool,
}

/// How long a connection waits before it acts on a pool that does not do its part. The waits are well above what a
/// working pool needs, so a quiet session (no share for many minutes) is never cut for being quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patience {
    /// Nothing received for this long: ask the pool for a sign of life, and again after each further such time. The
    /// question is `authorize` with the same address, which docs/POOL.md §3 makes harmless and always answered.
    pub ask_after: Duration,
    /// Nothing received for this long, in spite of the questions: connect again.
    pub silent_for: Duration,
    /// A share unanswered for this long: connect again. Above the 90 s the reference pool gives its node to answer
    /// `submitblock`.
    pub answer_within: Duration,
    /// No usable job for this long: connect again.
    pub job_within: Duration,
    /// After a share that is also a block, how long the job rests for the pool's next one; then it is mined on.
    pub block_pause: Duration,
    /// RandomX not usable for this long: the run ends with an error, so whatever started it can start it anew.
    pub hasher_within: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            ask_after: Duration::from_secs(60),
            silent_for: Duration::from_secs(240),
            answer_within: Duration::from_secs(180),
            job_within: Duration::from_secs(120),
            block_pause: Duration::from_secs(2),
            hasher_within: Duration::from_secs(300),
        }
    }
}

/// What a pool run achieved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PoolSummary {
    /// Shares found and sent.
    pub sent: u64,
    /// Accepted by the pool.
    pub accepted: u64,
    /// Refused by the pool.
    pub rejected: u64,
    /// Accepted shares that the pool reported as blocks.
    pub blocks: u64,
    /// Hashes computed.
    pub hashes: u64,
    /// Wall-clock milliseconds.
    pub elapsed_ms: u64,
    /// Connections made.
    pub connections: u64,
}

impl PoolSummary {
    /// Average hashes per second.
    pub fn hashrate(&self) -> u64 {
        self.hashes.saturating_mul(1000) / self.elapsed_ms.max(1)
    }

    /// Count `more` in as well: what a run achieved before it was started again.
    fn add(&mut self, more: &Self) {
        self.sent += more.sent;
        self.accepted += more.accepted;
        self.rejected += more.rejected;
        self.blocks += more.blocks;
        self.hashes += more.hashes;
        self.elapsed_ms += more.elapsed_ms;
        self.connections += more.connections;
    }
}

/// One `notify`, ready to mine.
#[derive(Debug)]
pub struct PoolJob {
    /// Job id.
    pub id: String,
    /// Header version.
    pub version: u32,
    /// Parent.
    pub prev: BlockHash,
    /// Merkle root (fixed: the extranonces live in the coinbase witness).
    pub merkle_root: Hash256,
    /// The coinbase wtxid's branch to the witness root.
    pub witness_branch: Vec<Hash256>,
    /// Coinbase wire bytes before `extranonce1`.
    pub coinbase1: Vec<u8>,
    /// Coinbase wire bytes after `extranonce2`.
    pub coinbase2: Vec<u8>,
    /// This connection's `extranonce1`.
    pub extranonce1: Vec<u8>,
    /// Length of `extranonce2`.
    pub extranonce2_size: usize,
    /// Header bits.
    pub bits: u32,
    /// Block target, big-endian.
    pub target: [u8; 32],
    /// Share target, big-endian.
    pub share_target: [u8; 32],
    /// The RandomX key the job is hashed under ([POW-2]).
    pub seed_hash: BlockHash,
    /// Earliest header time.
    pub min_time: u64,
    /// The pool's time when it sent the job.
    pub time: u64,
    /// When this job arrived.
    pub received: Instant,
    /// Set when workers should move on.
    pub stale: AtomicBool,
    /// The connection it came on ([`PoolSummary::connections`]): its shares are sent on that one only.
    connection: u64,
    /// Until when it rests, in milliseconds after `received` ([`Patience::block_pause`]).
    rests_until: AtomicU64,
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn hash_field(v: &Value, name: &str) -> Result<Hash256, String> {
    v.get(name)
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("notify: bad {name}"))
}

fn hex_field(v: &Value, name: &str) -> Result<Vec<u8>, String> {
    v.get(name)
        .and_then(Value::as_str)
        .and_then(|s| hex::decode(s).ok())
        .ok_or_else(|| format!("notify: bad {name}"))
}

fn target_field(v: &Value, name: &str) -> Result<[u8; 32], String> {
    hex_field(v, name)?
        .try_into()
        .map_err(|_| format!("notify: {name} is not 32 bytes"))
}

fn u64_field(v: &Value, name: &str) -> Result<u64, String> {
    v.get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("notify: bad {name}"))
}

impl PoolJob {
    /// Read `notify` parameters for a connection with `extranonce1`.
    pub fn from_notify(
        p: &Value,
        extranonce1: &[u8],
        extranonce2_size: usize,
    ) -> Result<Self, String> {
        let id = p
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or("notify: bad job_id")?;
        let branch = p
            .get("witness_branch")
            .and_then(Value::as_array)
            .ok_or("notify: bad witness_branch")?
            .iter()
            .map(|b| b.as_str().and_then(|s| s.parse().ok()))
            .collect::<Option<Vec<Hash256>>>()
            .ok_or("notify: bad witness_branch")?;
        let bits = p
            .get("bits")
            .and_then(Value::as_str)
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .ok_or("notify: bad bits")?;
        Ok(Self {
            id: id.to_owned(),
            version: u32::try_from(u64_field(p, "version")?).map_err(|_| "notify: bad version")?,
            prev: BlockHash(hash_field(p, "prev")?),
            merkle_root: hash_field(p, "merkle_root")?,
            witness_branch: branch,
            coinbase1: hex_field(p, "coinbase1")?,
            coinbase2: hex_field(p, "coinbase2")?,
            extranonce1: extranonce1.to_vec(),
            extranonce2_size,
            bits,
            target: target_field(p, "target")?,
            share_target: target_field(p, "share_target")?,
            seed_hash: BlockHash(hash_field(p, "seed_hash")?),
            min_time: u64_field(p, "min_time")?,
            time: u64_field(p, "time")?,
            received: Instant::now(),
            stale: AtomicBool::new(false),
            connection: 0,
            rests_until: AtomicU64::new(0),
        })
    }

    /// Rest for `pause` from now.
    fn rest(&self, pause: Duration) {
        let until = millis(self.received.elapsed()).saturating_add(millis(pause));
        self.rests_until.store(until, Ordering::Relaxed);
    }

    /// Whether it rests now.
    fn rests(&self) -> bool {
        millis(self.received.elapsed()) < self.rests_until.load(Ordering::Relaxed)
    }

    /// The header for `extranonce2`, `time` and `nonce` (docs/POOL.md §5).
    pub fn header(&self, extranonce2: &[u8], time: u64, nonce: u64) -> BlockHeader {
        let mut coinbase = Vec::with_capacity(
            self.coinbase1.len()
                + self.extranonce1.len()
                + extranonce2.len()
                + self.coinbase2.len(),
        );
        coinbase.extend_from_slice(&self.coinbase1);
        coinbase.extend_from_slice(&self.extranonce1);
        coinbase.extend_from_slice(extranonce2);
        coinbase.extend_from_slice(&self.coinbase2);
        let witness_root = self
            .witness_branch
            .iter()
            .fold(tagged_hash(Tag::Wtxid, &coinbase), |acc, b| {
                merkle_node(&acc, b)
            });
        BlockHeader {
            version: self.version,
            prev_hash: self.prev,
            merkle_root: self.merkle_root,
            witness_root,
            time,
            bits: self.bits,
            nonce,
        }
    }

    /// The header time to use now: the pool's time when the job came plus the seconds since.
    pub fn time_now(&self) -> u64 {
        self.time
            .saturating_add(self.received.elapsed().as_secs())
            .max(self.min_time)
    }

    /// Worker `index`'s `roll`-th extranonce2.
    pub fn extranonce2(&self, index: usize, roll: u64) -> Vec<u8> {
        let mut v = u16::try_from(index)
            .unwrap_or(u16::MAX)
            .to_be_bytes()
            .to_vec();
        let rest = self.extranonce2_size.saturating_sub(2);
        let roll = roll.to_be_bytes();
        v.extend_from_slice(roll.get(8usize.saturating_sub(rest)..).unwrap_or_default());
        v.resize(self.extranonce2_size, 0);
        v
    }
}

struct Share {
    job: Arc<PoolJob>,
    extranonce2: Vec<u8>,
    time: u64,
    nonce: u64,
}

struct Shared {
    job: RwLock<Option<Arc<PoolJob>>>,
    stop: AtomicBool,
    hashes: AtomicU64,
    accepted: AtomicU64,
    rejected: AtomicU64,
    blocks: AtomicU64,
    patience: Patience,
    /// Why the run cannot go on, once it cannot.
    broken: Mutex<Option<String>>,
    /// Connections tried: each has a number of its own, so a share is sent only on the one its job came on.
    tried: AtomicU64,
}

impl Shared {
    fn new(patience: Patience) -> Self {
        Self {
            job: RwLock::new(None),
            stop: AtomicBool::new(false),
            hashes: AtomicU64::new(0),
            accepted: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            blocks: AtomicU64::new(0),
            patience,
            broken: Mutex::new(None),
            tried: AtomicU64::new(0),
        }
    }

    /// Say why the run cannot go on; the first reason stays.
    fn break_down(&self, why: String) {
        self.broken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(why);
    }

    fn broken(&self) -> Option<String> {
        self.broken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    fn current(&self) -> Option<Arc<PoolJob>> {
        self.job
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn install(&self, job: Option<Arc<PoolJob>>) {
        let mut slot = self.job.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = slot.as_ref() {
            old.stale.store(true, Ordering::Relaxed);
        }
        *slot = job;
    }
}

/// Ends the run if a worker's thread ends, however it ends, while the run goes on.
struct Present<'a>(&'a Shared);

impl Drop for Present<'_> {
    fn drop(&mut self) {
        if !self.0.stop.load(Ordering::Relaxed) {
            self.0.break_down("a mining thread ended".to_owned());
        }
    }
}

fn worker(
    index: usize,
    shared: &Shared,
    config: &PoolConfig,
    out: &Sender<Share>,
    preparer: &Preparer,
) {
    let _present = Present(shared);
    let mut roll = 0u64;
    let mut slot: Option<RxSearch> = None;
    // Since when RandomX has given no hash although there was a job for it.
    let mut failing: Option<Instant> = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let Some(job) = shared
            .current()
            .filter(|j| !j.stale.load(Ordering::Relaxed))
        else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if slot
            .as_ref()
            .is_none_or(|s| s.prepared().seed != job.seed_hash)
        {
            slot = None;
        }
        let outcome = match slot.take() {
            Some(s) => Ok(s),
            None => preparer
                .get(&job.seed_hash)
                .and_then(|p| RxSearch::new(p, preparer.large_pages())),
        }
        .and_then(|mut search| {
            search_job(index, &mut roll, shared, config, out, &job, &mut search)?;
            Ok(search)
        });
        match outcome {
            Ok(s) => {
                slot = Some(s);
                failing = None;
            }
            // The virtual machine is dropped; the next round makes a new one.
            Err(e) => {
                let since = *failing.get_or_insert_with(Instant::now);
                if since.elapsed() >= shared.patience.hasher_within {
                    shared.break_down(format!("RandomX does not work: {e}"));
                    return;
                }
                tracing::error!(error = %e, "RandomX not ready; retrying");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Search `job` until it is replaced, its key is no longer the current one, or the run stops. `Err`: RandomX failed.
fn search_job(
    index: usize,
    roll: &mut u64,
    shared: &Shared,
    config: &PoolConfig,
    out: &Sender<Share>,
    job: &Arc<PoolJob>,
    search: &mut RxSearch,
) -> Result<(), String> {
    loop {
        let en2 = job.extranonce2(index, *roll);
        *roll = roll.wrapping_add(1);
        let header = job.header(&en2, job.time_now(), 0);
        let mut bytes = <[u8; HEADER_LEN]>::try_from(header.encode())
            .map_err(|_| "the header is not 120 bytes".to_owned())?;
        let mut nonce = 0u64;
        while nonce < config.roll_after {
            if job.stale.load(Ordering::Relaxed)
                || shared.stop.load(Ordering::Relaxed)
                || shared
                    .current()
                    .is_some_and(|c| c.seed_hash != search.prepared().seed)
            {
                return Ok(());
            }
            if job.rests() {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let time = job.time_now();
            set_time(&mut bytes, time);
            let count = search.batch().clamp(1, config.roll_after - nonce);
            let found = search.search(&bytes, nonce, count, &job.share_target, MAX_HITS)?;
            shared.hashes.fetch_add(found.tried, Ordering::Relaxed);
            // A hit that is a block goes alone: once the pool has it, the job's other
            // shares are stale.
            let block = found.hits.iter().find(|h| h.hash <= job.target);
            if block.is_some() {
                // The pool will send a new job for the next height. Only a rest: if the pool
                // refuses the share, or the job does not come, this one is mined on.
                job.rest(shared.patience.block_pause);
            }
            let send: Vec<_> = block.map_or_else(|| found.hits.clone(), |b| vec![*b]);
            for hit in send {
                let _ = out.send(Share {
                    job: Arc::clone(job),
                    extranonce2: en2.clone(),
                    time,
                    nonce: hit.nonce,
                });
            }
            if found.tried == 0 {
                break;
            }
            nonce = nonce.saturating_add(found.tried);
        }
    }
}

/// Read one line of at most [`MAX_LINE`] bytes. `Ok(None)` when it has not all come yet (the partial
/// line stays in `buf`), so that the caller can look at its deadline.
fn read_line(rd: &mut BufReader<TcpStream>, buf: &mut Vec<u8>) -> std::io::Result<Option<Vec<u8>>> {
    loop {
        let avail = match rd.fill_buf() {
            Ok(a) => a,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(None);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if avail.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the pool closed the connection",
            ));
        }
        let (take, done) = match avail.iter().position(|&b| b == b'\n') {
            Some(i) => (i, true),
            None => (avail.len(), false),
        };
        if buf.len() + take > MAX_LINE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "line too long",
            ));
        }
        buf.extend_from_slice(avail.get(..take).unwrap_or_default());
        rd.consume(if done { take + 1 } else { take });
        return Ok(done.then(|| std::mem::take(buf)));
    }
}

/// Error codes to `authorize` that another attempt cannot change (docs/POOL.md §3): the
/// address is not valid for the pool's network (29), not authorized (24), bad parameters.
const FINAL_REFUSALS: [i64; 3] = [29, 24, -32_602];

/// Why a request got no result.
#[derive(Debug)]
enum Failed {
    /// The pool answered with an error.
    Refused {
        /// Its code, if it sent one.
        code: Option<i64>,
        /// Its message.
        message: String,
    },
    /// No answer: the connection failed or closed, the pool sent something unreadable, or it
    /// did not answer in time.
    Lost(String),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused {
                code: Some(c),
                message,
            } => write!(f, "{message} (code {c})"),
            Self::Refused {
                code: None,
                message,
            }
            | Self::Lost(message) => f.write_str(message),
        }
    }
}

/// Wait for the response to request `id`, handling notifications on the way; no longer once `stop` is set.
fn await_response(
    rd: &mut BufReader<TcpStream>,
    buf: &mut Vec<u8>,
    id: u64,
    session: &mut SessionState,
    shared: &Shared,
    stop: &AtomicBool,
) -> Result<Value, Failed> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return Err(Failed::Lost(STOPPED.to_owned()));
        }
        let Some(line) = read_line(rd, buf).map_err(|e| Failed::Lost(e.to_string()))? else {
            continue;
        };
        let v: Value = serde_json::from_slice(&line)
            .map_err(|e| Failed::Lost(format!("pool sent bad JSON: {e}")))?;
        if v.get("id").and_then(Value::as_u64) == Some(id) {
            return match v.get("error") {
                None | Some(Value::Null) => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                Some(e) => Err(Failed::Refused {
                    code: e.get("code").and_then(Value::as_i64),
                    message: e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("error")
                        .to_owned(),
                }),
            };
        }
        session.handle(&v, shared);
    }
    Err(Failed::Lost("the pool did not answer in 30 s".into()))
}

/// Refusals of a share that say the pool does not know this session: not authorized, not subscribed.
const SESSION_REFUSALS: [i64; 2] = [24, 25];

/// Refusals that are about the job or the session, not the share: job not found, not authorized, not subscribed,
/// stale (docs/POOL.md §3). While the job they are about is still the newest, no share of it can be good.
const JOB_REFUSALS: [i64; 4] = [21, 24, 25, 26];

/// What the pool owes on one connection, and since when.
#[derive(Debug)]
struct Owed {
    /// When the last line came.
    heard: Instant,
    /// The shares sent and not answered: their request ids, when they were sent and for which job.
    shares: BTreeMap<u64, (Instant, Arc<PoolJob>)>,
    /// Since when there is no usable job (none came, or the pool refuses the newest one's shares for it); `None`
    /// while there is one.
    job: Option<Instant>,
    /// The pool has answered a share as one of a session it does not know ([`SESSION_REFUSALS`]).
    signed_out: bool,
}

impl Default for Owed {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            heard: now,
            shares: BTreeMap::new(),
            job: Some(now),
            signed_out: false,
        }
    }
}

impl Owed {
    /// Why the connection is of no more use, if it is not ([`Patience`]).
    fn overdue(&self, p: &Patience) -> Option<&'static str> {
        if self.heard.elapsed() >= p.silent_for {
            Some("nothing from the pool for too long")
        } else if self
            .shares
            .first_key_value()
            .is_some_and(|(_, (at, _))| at.elapsed() >= p.answer_within)
        {
            Some("the pool does not answer the shares")
        } else if self.job.is_some_and(|at| at.elapsed() >= p.job_within) {
            Some("no usable job from the pool")
        } else if self.signed_out {
            Some("the pool does not know this session")
        } else {
            None
        }
    }
}

#[derive(Default)]
struct SessionState {
    extranonce1: Vec<u8>,
    extranonce2_size: usize,
    /// The connection's number ([`PoolSummary::connections`]).
    number: u64,
    owed: Arc<Mutex<Owed>>,
}

impl SessionState {
    fn owed(&self) -> std::sync::MutexGuard<'_, Owed> {
        self.owed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn handle(&mut self, v: &Value, shared: &Shared) {
        let params = v.get("params").unwrap_or(&Value::Null);
        match v.get("method").and_then(Value::as_str) {
            Some("notify") => {
                match PoolJob::from_notify(params, &self.extranonce1, self.extranonce2_size) {
                    Ok(mut job) => {
                        tracing::debug!(job = %job.id, clean = ?params.get("clean"), "new job");
                        job.connection = self.number;
                        self.owed().job = None;
                        shared.install(Some(Arc::new(job)));
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "unusable job");
                        self.owed().job.get_or_insert_with(Instant::now);
                    }
                }
            }
            Some("set_target") => {
                tracing::debug!(work = ?params.get("work"), "share target changed");
            }
            Some(other) => tracing::debug!(method = other, "unknown notification"),
            None => {
                let id = v.get("id").and_then(Value::as_u64);
                if id == Some(SIGN_OF_LIFE_ID) {
                    return; // that it came is all that was asked
                }
                let ok = v.get("error").is_none_or(Value::is_null);
                // A response to a submit: the one it names, or the oldest if it names none.
                {
                    let mut owed = self.owed();
                    let share = if let Some(id) = id {
                        owed.shares.remove(&id)
                    } else if v.get("result").or_else(|| v.get("error")).is_some() {
                        owed.shares.pop_first().map(|(_, s)| s)
                    } else {
                        None
                    };
                    let Some((_, job)) = share else {
                        tracing::debug!(line = %v, "an answer to no share");
                        return;
                    };
                    let code = v.pointer("/error/code").and_then(Value::as_i64);
                    if code.is_some_and(|c| SESSION_REFUSALS.contains(&c)) {
                        owed.signed_out = true;
                    }
                    if shared.current().is_some_and(|n| Arc::ptr_eq(&n, &job)) {
                        if ok {
                            owed.job = None;
                        } else if code.is_some_and(|c| JOB_REFUSALS.contains(&c)) {
                            owed.job.get_or_insert_with(Instant::now);
                        }
                    }
                }
                if ok {
                    shared.accepted.fetch_add(1, Ordering::Relaxed);
                    if let Some(b) = v
                        .get("result")
                        .and_then(|r| r.get("block"))
                        .filter(|b| !b.is_null())
                    {
                        shared.blocks.fetch_add(1, Ordering::Relaxed);
                        tracing::info!(hash = ?b.get("hash"), result = ?b.get("result"), "block found");
                    }
                } else {
                    shared.rejected.fetch_add(1, Ordering::Relaxed);
                    let e = v.get("error").unwrap_or(&Value::Null);
                    tracing::warn!(code = ?e.get("code"), message = ?e.get("message"), "share refused");
                    // A stale share needs nothing more: the pool's next `notify` replaces the
                    // job (the job it was for may already be replaced).
                }
            }
        }
    }
}

/// Why a connection ended.
#[derive(Debug)]
enum ConnError {
    /// Worth reconnecting.
    Retry(String),
    /// Not: the pool refused the address, for one.
    Fatal(String),
    /// Not with these mining threads: one is lost.
    Broken(String),
}

/// Why a run ended without being asked to.
#[derive(Debug)]
enum Ended {
    /// The pool does not take this miner: no use in trying again.
    Refused(String),
    /// The mining threads no longer do their part; what the run achieved until then.
    Broken(String, PoolSummary),
}

/// The reading half of a connection after the handshake.
struct Reader {
    rd: BufReader<TcpStream>,
    buf: Vec<u8>,
    session: SessionState,
}

impl Reader {
    /// Take notifications and answers until the connection ends or `alive` is cleared; clears it at the end.
    fn run(mut self, shared: &Shared, alive: &AtomicBool) {
        while alive.load(Ordering::Relaxed) && !shared.stop.load(Ordering::Relaxed) {
            match read_line(&mut self.rd, &mut self.buf) {
                Ok(Some(line)) => {
                    self.session.owed().heard = Instant::now();
                    match serde_json::from_slice::<Value>(&line) {
                        Ok(v) => self.session.handle(&v, shared),
                        Err(e) => tracing::warn!(error = %e, "pool sent bad JSON"),
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "pool connection lost");
                    break;
                }
            }
        }
        alive.store(false, Ordering::Relaxed);
    }
}

/// A connection to the first of the pool's addresses that takes one (a name may have an IPv6 address that this
/// machine has no way to, beside an IPv4 one that works).
fn connect(pool: &str) -> Result<(TcpStream, SocketAddr), String> {
    let addrs = pool
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {pool}: {e}"))?;
    let mut why = format!("{pool} has no address");
    for addr in addrs.take(MAX_ADDRESSES) {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
            Ok(s) => return Ok((s, addr)),
            Err(e) => why = format!("cannot connect to {addr}: {e}"),
        }
    }
    Err(why)
}

/// The answer of `ask`, which may take many seconds and cannot be called back (a name is looked up, an address does
/// not answer), or an error soon after `stop` is set: `ask` is then left to itself on its thread.
fn unless_stopped<T: Send + 'static>(
    stop: &AtomicBool,
    ask: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("connect".to_owned())
        .spawn(move || {
            let _ = tx.send(ask());
        })
        .map_err(|e| format!("cannot start a thread to connect: {e}"))?;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return answer,
            Err(RecvTimeoutError::Timeout) if stop.load(Ordering::Relaxed) => {
                return Err(STOPPED.to_owned());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err("the attempt to connect broke off".to_owned());
            }
        }
    }
}

/// The `authorize` request with the given id.
fn authorize_line(id: u64, config: &PoolConfig) -> Value {
    json!({"id": id, "method": "authorize", "params": {"user": config.user, "worker": config.worker}})
}

/// Connect, subscribe and authorize as connection `number` (`first`: none has worked yet), unless `stop` is set
/// meanwhile. Returns the writing half and the reading half.
fn handshake(
    config: &PoolConfig,
    shared: &Arc<Shared>,
    number: u64,
    first: bool,
    stop: &AtomicBool,
) -> Result<(TcpStream, Reader), ConnError> {
    use ConnError::Retry;
    let pool = config.pool.clone();
    let (stream, addr) = unless_stopped(stop, move || connect(&pool)).map_err(Retry)?;
    let io = |e: std::io::Error| Retry(e.to_string());
    stream.set_nodelay(true).map_err(io)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .map_err(io)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(io)?;
    let mut wr = stream.try_clone().map_err(io)?;
    let mut rd = BufReader::new(stream);
    let mut buf = Vec::new();
    let mut session = SessionState {
        number,
        ..SessionState::default()
    };

    let agent = concat!("ltr-miner/", env!("CARGO_PKG_VERSION"));
    writeln!(
        wr,
        "{}",
        json!({"id": 1, "method": "subscribe", "params": {"agent": agent, "protocol": PROTOCOL}})
    )
    .map_err(io)?;
    let sub = await_response(&mut rd, &mut buf, 1, &mut session, shared, stop)
        .map_err(|e| Retry(format!("subscribe: {e}")))?;
    session.extranonce1 = sub
        .get("extranonce1")
        .and_then(Value::as_str)
        .and_then(|s| hex::decode(s).ok())
        .ok_or_else(|| Retry("subscribe: bad extranonce1".to_owned()))?;
    session.extranonce2_size = sub
        .get("extranonce2_size")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (2..=32).contains(n))
        .ok_or_else(|| Retry("subscribe: extranonce2_size must be 2 to 32".to_owned()))?;
    writeln!(wr, "{}", authorize_line(2, config)).map_err(io)?;
    // Only a refusal of the address stops the miner, and only on the first connection: an address the pool
    // has taken before is good. A lost connection or a slow pool is retried like any other.
    match await_response(&mut rd, &mut buf, 2, &mut session, shared, stop) {
        Ok(_) => {}
        Err(e @ Failed::Refused { code: Some(c), .. }) if first && FINAL_REFUSALS.contains(&c) => {
            return Err(ConnError::Fatal(format!(
                "the pool refused authorization: {e}"
            )));
        }
        Err(e) => return Err(Retry(format!("authorize: {e}"))),
    }
    tracing::info!(pool = %addr, extranonce1 = hex::encode(&session.extranonce1), "connected to the pool");
    Ok((wr, Reader { rd, buf, session }))
}

/// One connection: handshake, then send shares until it fails or the run ends.
fn connection(
    config: &PoolConfig,
    shared: &Arc<Shared>,
    shares: &mpsc::Receiver<Share>,
    summary: &mut PoolSummary,
    stop: &AtomicBool,
) -> Result<(), ConnError> {
    use ConnError::Retry;
    let number = shared.tried.fetch_add(1, Ordering::Relaxed) + 1;
    let first = summary.connections == 0;
    // A job may come before the answer to `authorize`: without that answer it is nothing to work on.
    let (mut wr, reader) =
        handshake(config, shared, number, first, stop).inspect_err(|_| shared.install(None))?;
    summary.connections += 1;
    let owed = Arc::clone(&reader.session.owed);

    let alive = Arc::new(AtomicBool::new(true));
    let reader = {
        let (shared, alive) = (Arc::clone(shared), Arc::clone(&alive));
        std::thread::spawn(move || reader.run(&shared, &alive))
    };

    let mut next_id = FIRST_SUBMIT_ID;
    let mut last_report = (Instant::now(), shared.hashes.load(Ordering::Relaxed));
    let mut asked = Instant::now();
    let owed = || owed.lock().unwrap_or_else(PoisonError::into_inner);
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        if config.max_shares > 0 && shared.accepted.load(Ordering::Relaxed) >= config.max_shares {
            break Ok(());
        }
        if !alive.load(Ordering::Relaxed) {
            break Err(Retry("connection lost".to_owned()));
        }
        if let Some(why) = shared.broken() {
            break Err(ConnError::Broken(why));
        }
        let (overdue, heard) = {
            let o = owed();
            (o.overdue(&shared.patience), o.heard)
        };
        if let Some(why) = overdue {
            break Err(Retry(why.to_owned()));
        }
        if heard.max(asked).elapsed() >= shared.patience.ask_after {
            asked = Instant::now();
            if let Err(e) = writeln!(wr, "{}", authorize_line(SIGN_OF_LIFE_ID, config)) {
                break Err(Retry(format!("write failed: {e}")));
            }
        }
        match shares.recv_timeout(Duration::from_millis(100)) {
            // A share of a connection that is gone: this one's pool knows neither the job nor the header.
            Ok(s) if s.job.connection != number => {}
            Ok(s) => {
                let line = json!({"id": next_id, "method": "submit", "params": {
                    "job_id": s.job.id, "extranonce2": hex::encode(&s.extranonce2),
                    "time": s.time, "nonce": s.nonce,
                }});
                owed()
                    .shares
                    .insert(next_id, (Instant::now(), Arc::clone(&s.job)));
                next_id += 1;
                summary.sent += 1;
                if let Err(e) = writeln!(wr, "{line}") {
                    break Err(Retry(format!("write failed: {e}")));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                break Err(ConnError::Broken("the mining threads ended".to_owned()));
            }
        }
        let (at, hashes) = last_report;
        if at.elapsed() >= config.stats_every {
            let now = shared.hashes.load(Ordering::Relaxed);
            let ms = u64::try_from(at.elapsed().as_millis())
                .unwrap_or(u64::MAX)
                .max(1);
            let rate = u128::from(now - hashes) * 1000 / u128::from(ms);
            tracing::info!(
                hashrate = format!("{}H/s", crate::miner::si(rate)),
                accepted = shared.accepted.load(Ordering::Relaxed),
                rejected = shared.rejected.load(Ordering::Relaxed),
                "progress"
            );
            last_report = (Instant::now(), now);
        }
    };
    alive.store(false, Ordering::Relaxed);
    let _ = wr.shutdown(std::net::Shutdown::Both);
    let _ = reader.join();
    shared.install(None);
    result
}

/// The pause before a run whose mining threads failed is started again; it doubles up to [`PAUSE_MAX`], and
/// starts from here once a run has lasted [`RAN_WELL`].
const PAUSE_FIRST: Duration = Duration::from_secs(10);
/// The longest pause.
const PAUSE_MAX: Duration = Duration::from_secs(300);
/// See [`PAUSE_FIRST`].
const RAN_WELL: Duration = Duration::from_secs(600);

/// Mine for the pool in `config` until `stop` is set or `config.max_shares` shares were accepted. A run whose
/// mining threads fail is started again after a pause. An error when the pool refuses the address or this miner.
pub fn run(config: &PoolConfig, stop: &Arc<AtomicBool>) -> Result<PoolSummary, String> {
    keep_running(config, PAUSE_FIRST, stop, |c| {
        once(c, Patience::default(), stop)
    })
}

/// [`run`] over any `once`, which makes one run (tests bring their own).
fn keep_running(
    config: &PoolConfig,
    first_pause: Duration,
    stop: &AtomicBool,
    mut once: impl FnMut(&PoolConfig) -> Result<PoolSummary, Ended>,
) -> Result<PoolSummary, String> {
    let mut config = config.clone();
    let wanted = config.max_shares;
    let mut total = PoolSummary::default();
    let mut pause = first_pause;
    loop {
        let began = Instant::now();
        let why = match once(&config) {
            Ok(s) => {
                total.add(&s);
                return Ok(total);
            }
            // As in a run: only the first answer of all is final.
            Err(Ended::Refused(why)) if total.connections == 0 => return Err(why),
            Err(Ended::Refused(why)) => why,
            Err(Ended::Broken(why, s)) => {
                total.add(&s);
                why
            }
        };
        if wanted > 0 {
            if total.accepted >= wanted {
                return Ok(total);
            }
            config.max_shares = wanted - total.accepted;
        }
        if began.elapsed() >= RAN_WELL {
            pause = first_pause;
        }
        tracing::error!(error = %why, again_secs = pause.as_secs(), "mining stopped: it starts again");
        let until = Instant::now() + pause;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(total);
        }
        pause = (pause * 2).min(PAUSE_MAX);
    }
}

/// One run with waits of the caller's choice (tests shorten them): it ends with an error when the mining
/// threads fail, too.
pub fn run_with(
    config: &PoolConfig,
    patience: Patience,
    stop: &Arc<AtomicBool>,
) -> Result<PoolSummary, String> {
    once(config, patience, stop).map_err(|e| match e {
        Ended::Refused(why) | Ended::Broken(why, _) => why,
    })
}

/// Wait for the mining threads of a run that is over. Asked to `stop`, not for long: one of them may be preparing
/// RandomX, which takes up to half a minute and cannot be interrupted; it ends after that, or with the program.
fn wait_for_the_end(threads: Vec<std::thread::JoinHandle<()>>, stop: &AtomicBool) {
    let began = Instant::now();
    for t in threads {
        while !t.is_finished() {
            if stop.load(Ordering::Relaxed) && began.elapsed() >= LEAVE_WITHIN {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = t.join();
    }
}

fn once(
    config: &PoolConfig,
    patience: Patience,
    stop: &Arc<AtomicBool>,
) -> Result<PoolSummary, Ended> {
    let shared = Arc::new(Shared::new(patience));
    let (tx, rx) = mpsc::channel::<Share>();
    let mut handles = Vec::new();
    let cpu_threads = config.threads.max(1);
    let preparer = Arc::new(Preparer::new(config.mode, cpu_threads, config.large_pages));
    for i in 0..cpu_threads {
        let shared = Arc::clone(&shared);
        let config = config.clone();
        let tx = tx.clone();
        let preparer = Arc::clone(&preparer);
        handles.push(std::thread::spawn(move || {
            worker(i, &shared, &config, &tx, &preparer);
        }));
    }
    drop(tx);

    let start = Instant::now();
    let mut summary = PoolSummary::default();
    let mut backoff = 1u64;
    let (mut refused, mut broken) = (None, None);
    loop {
        // Asked here too: a pool that cannot be reached must not hide it.
        if let Some(why) = shared.broken() {
            broken = Some(why);
            break;
        }
        let (began, accepted) = (Instant::now(), shared.accepted.load(Ordering::Relaxed));
        match connection(config, &shared, &rx, &mut summary, stop) {
            Ok(()) => break,
            Err(ConnError::Fatal(e)) => {
                refused = Some(e);
                break;
            }
            Err(ConnError::Broken(e)) => {
                broken = Some(e);
                break;
            }
            // Asked to stop while it connected: that is no trouble with the pool.
            Err(ConnError::Retry(_)) if stop.load(Ordering::Relaxed) => break,
            Err(ConnError::Retry(e)) => {
                if began.elapsed() >= WORKED_FOR
                    || shared.accepted.load(Ordering::Relaxed) > accepted
                {
                    backoff = 1;
                }
                tracing::warn!(error = %e, retry_secs = backoff, "pool unavailable");
                let until = Instant::now() + Duration::from_secs(backoff);
                while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                backoff = (backoff * 2).min(60);
            }
        }
    }
    shared.stop.store(true, Ordering::Relaxed);
    wait_for_the_end(handles, stop);
    summary.hashes = shared.hashes.load(Ordering::Relaxed);
    summary.accepted = shared.accepted.load(Ordering::Relaxed);
    summary.rejected = shared.rejected.load(Ordering::Relaxed);
    summary.blocks = shared.blocks.load(Ordering::Relaxed);
    summary.elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    match (refused, broken) {
        (Some(e), _) => Err(Ended::Refused(e)),
        (None, Some(e)) => Err(Ended::Broken(e, summary)),
        (None, None) => Ok(summary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extranonce2_puts_the_worker_first_and_the_roll_after() {
        let job = PoolJob::from_notify(
            &json!({
                "job_id": "1", "version": 1, "prev": "11".repeat(32), "merkle_root": "22".repeat(32),
                "witness_branch": ["33".repeat(32)], "coinbase1": "aa", "coinbase2": "",
                "bits": "207fffff", "target": "7f".repeat(32), "share_target": "ff".repeat(32),
                "seed_hash": "55".repeat(32), "min_time": 10, "time": 20, "clean": true,
            }),
            &[1, 2, 3, 4],
            4,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(job.extranonce2(3, 0x0102), vec![0, 3, 1, 2]);
        assert_eq!(job.extranonce2(70_000, 0x0102_0304), vec![0xFF, 0xFF, 3, 4]);
        assert!(job.time_now() >= 20);
        let h = job.header(&[5, 6, 7, 8], 30, 9);
        let cb = [0xaa, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            h.witness_root,
            merkle_node(
                &tagged_hash(Tag::Wtxid, &cb),
                &"33".repeat(32).parse().unwrap_or(Hash256::ZERO)
            )
        );
        assert_eq!((h.time, h.nonce, h.bits), (30, 9, 0x207f_ffff));
        assert!(PoolJob::from_notify(&json!({"job_id": "1"}), &[], 4).is_err());
    }

    /// A scripted pool: answers `subscribe`, then on `authorize` closes the first connection
    /// and refuses the address (code 29) on the second. Returns its address and the number of
    /// connections it took.
    fn scripted_pool() -> (SocketAddr, std::thread::JoinHandle<u32>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let mut taken = 0u32;
            for round in 0..2 {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                taken += 1;
                let mut wr = stream.try_clone().unwrap();
                let mut rd = BufReader::new(stream);
                let mut line = String::new();
                rd.read_line(&mut line).unwrap();
                writeln!(
                    wr,
                    "{}",
                    json!({"id": 1, "error": null, "result": {"protocol": "lataris-pool/2",
                        "network": "regtest", "extranonce1": "01020304", "extranonce2_size": 4}})
                )
                .unwrap();
                line.clear();
                rd.read_line(&mut line).unwrap();
                if round == 1 {
                    writeln!(
                        wr,
                        "{}",
                        json!({"id": 2, "result": null,
                            "error": {"code": 29, "message": "not a regtest address"}})
                    )
                    .unwrap();
                }
            }
            taken
        });
        (addr, h)
    }

    #[test]
    fn a_lost_authorize_is_retried_and_only_a_refusal_stops_the_miner() {
        let (addr, pool) = scripted_pool();
        let config = PoolConfig {
            pool: addr.to_string(),
            user: "x".into(),
            worker: String::new(),
            threads: 1,
            max_shares: 1,
            stats_every: Duration::from_secs(60),
            roll_after: 1 << 32,
            mode: Mode::Light,
            large_pages: false,
        };
        let r = run(&config, &Arc::new(AtomicBool::new(false)));
        let e = r.unwrap_err();
        assert!(e.contains("not a regtest address (code 29)"), "{e}");
        assert_eq!(
            pool.join().unwrap(),
            2,
            "reconnected after the lost authorize"
        );
    }

    /// Set `stop` a moment after the caller goes on.
    fn stop_soon(stop: &Arc<AtomicBool>) {
        let stop = Arc::clone(stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            stop.store(true, Ordering::Relaxed);
        });
    }

    #[test]
    fn a_stop_does_not_wait_for_a_connection_or_a_mining_thread_that_takes_long() {
        let stop = Arc::new(AtomicBool::new(false));
        assert_eq!(unless_stopped(&stop, || Ok(7)), Ok(7));
        let failed = || Err::<(), _>("no such name".to_owned());
        assert_eq!(unless_stopped(&stop, failed), Err("no such name".into()));
        // An address that never answers: the sender is held until the end of the test.
        let (_held, never) = mpsc::channel::<()>();
        let start = Instant::now();
        stop_soon(&stop);
        let r = unless_stopped(&stop, move || never.recv().map_err(|e| e.to_string()));
        assert_eq!(r, Err(STOPPED.to_owned()));
        assert!(start.elapsed() < Duration::from_secs(1));

        let (_held, never) = mpsc::channel::<()>();
        let quick = std::thread::spawn(|| {});
        let busy = std::thread::spawn(move || {
            let _ = never.recv();
        });
        let start = Instant::now();
        wait_for_the_end(vec![quick, busy], &stop);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_lost_mining_thread_ends_the_run_with_an_error() {
        let shared = Arc::new(Shared::new(Patience::default()));
        let s = Arc::clone(&shared);
        let lost = std::thread::spawn(move || {
            let _present = Present(&s);
            panic!("a worker fails");
        });
        assert!(lost.join().is_err());
        assert_eq!(shared.broken().as_deref(), Some("a mining thread ended"));
        // One that ends because the run stops is not lost.
        let shared = Shared::new(Patience::default());
        shared.stop.store(true, Ordering::Relaxed);
        drop(Present(&shared));
        assert_eq!(shared.broken(), None);
    }

    #[test]
    fn a_run_whose_mining_threads_fail_is_started_again() {
        let config = |shares| PoolConfig {
            pool: "127.0.0.1:1".into(),
            user: "ltr1".into(),
            worker: String::new(),
            threads: 1,
            max_shares: shares,
            stats_every: Duration::from_secs(1),
            roll_after: 1,
            mode: Mode::Light,
            large_pages: false,
        };
        let did = |accepted| PoolSummary {
            accepted,
            hashes: 10,
            connections: 1,
            ..PoolSummary::default()
        };
        let broken = |n| Err(Ended::Broken("a mining thread ended".into(), did(n)));
        let ms = Duration::from_millis;
        let stop = AtomicBool::new(false);
        // Two runs fail, the third ends by itself: all three count, and each asks only for the rest.
        let mut asked = Vec::new();
        let total = keep_running(&config(10), ms(1), &stop, |c| {
            asked.push(c.max_shares);
            match asked.len() {
                1 => broken(3),
                2 => broken(2),
                _ => Ok(did(5)),
            }
        })
        .unwrap();
        assert_eq!(asked, [10, 7, 5]);
        assert_eq!(
            (total.accepted, total.hashes, total.connections),
            (10, 30, 3)
        );
        // Without a number of shares it goes on for as long as it takes.
        let mut runs = 0;
        keep_running(&config(0), ms(0), &stop, |c| {
            runs += 1;
            assert_eq!(c.max_shares, 0);
            if runs < 50 { broken(1) } else { Ok(did(0)) }
        })
        .unwrap();
        assert_eq!(runs, 50);
        // A refusal by the pool ends it at once.
        let mut runs = 0;
        let refused = keep_running(&config(0), ms(1), &stop, |_| {
            runs += 1;
            Err(Ended::Refused("not an address of this network".into()))
        });
        assert_eq!((refused.is_err(), runs), (true, 1));
        // One that comes after the pool has taken this miner does not.
        let mut runs = 0;
        keep_running(&config(0), ms(1), &stop, |_| {
            runs += 1;
            match runs {
                1 => broken(1),
                2 => Err(Ended::Refused("not now".into())),
                _ => Ok(did(1)),
            }
        })
        .unwrap();
        assert_eq!(runs, 3);
        // Asked to stop during the pause: it ends well, without another run.
        let mut runs = 0;
        let total = keep_running(&config(0), Duration::from_secs(60), &stop, |_| {
            runs += 1;
            stop.store(true, Ordering::Relaxed);
            broken(4)
        })
        .unwrap();
        assert_eq!((runs, total.accepted), (1, 4));
    }

    #[test]
    fn a_connection_is_given_up_for_what_the_pool_owes_and_never_for_being_quiet() {
        let p = Patience::default();
        let ago = |d: Duration| Instant::now().checked_sub(d).unwrap();
        let mut o = Owed {
            job: None,
            ..Owed::default()
        };
        assert_eq!(o.overdue(&p), None);
        o.heard = ago(p.silent_for);
        assert!(o.overdue(&p).unwrap().contains("nothing from the pool"));
        o.heard = Instant::now();
        let job = Arc::new(
            PoolJob::from_notify(
                &json!({
                    "job_id": "1", "version": 1, "prev": "11".repeat(32), "merkle_root": "22".repeat(32),
                    "witness_branch": [], "coinbase1": "aa", "coinbase2": "", "bits": "207fffff",
                    "target": "7f".repeat(32), "share_target": "ff".repeat(32), "seed_hash": "55".repeat(32),
                    "min_time": 10, "time": 20, "clean": true,
                }),
                &[1, 2, 3, 4],
                4,
            )
            .unwrap(),
        );
        o.shares
            .insert(100, (ago(p.answer_within), Arc::clone(&job)));
        o.shares.insert(101, (Instant::now(), job));
        assert!(o.overdue(&p).unwrap().contains("does not answer"));
        o.shares.remove(&100);
        assert_eq!(o.overdue(&p), None);
        o.job = Some(ago(p.job_within));
        assert!(o.overdue(&p).unwrap().contains("no usable job"));
        // The pool is asked more than once before it is given up.
        assert!(p.ask_after * 3 < p.silent_for);
    }
}
