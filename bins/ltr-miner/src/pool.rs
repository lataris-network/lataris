//! Pool mining: a client of the Lataris pool protocol v2 (docs/POOL.md): RandomX-LTR, the job's key in
//! `notify` (`seed_hash`).
//!
//! - The **connection** (the calling thread) subscribes, authorizes, writes shares and
//!   reconnects with a backoff when the pool goes away.
//! - A **reader thread** per connection turns `notify` into the current [`PoolJob`] and counts
//!   the answers to `submit`.
//! - **Worker threads** search nonces like the solo miner's. Worker `i` uses
//!   `extranonce2 = i (2 bytes) ‖ roll counter`, so no two workers share a coinbase; header
//!   time is the job's `time` plus the seconds since the job arrived (the pool's clock, not
//!   this machine's), never below `min_time`.
//!
//! This implementation is independent of `ltr-pool`'s: it rebuilds the header from the job
//! exactly as docs/POOL.md §5 says.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, PoisonError, RwLock};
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
/// Request ids from here on are `submit`s.
const FIRST_SUBMIT_ID: u64 = 100;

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
        })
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
    job_id: String,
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
}

impl Shared {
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

fn worker(
    index: usize,
    shared: &Shared,
    config: &PoolConfig,
    out: &Sender<Share>,
    preparer: &Preparer,
) {
    let mut roll = 0u64;
    let mut slot: Option<RxSearch> = None;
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
            match preparer
                .get(&job.seed_hash)
                .and_then(|p| RxSearch::new(p, preparer.large_pages()))
            {
                Ok(s) => slot = Some(s),
                Err(e) => {
                    tracing::error!(error = %e, "RandomX not ready; retrying");
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
            }
        }
        let Some(search) = slot.as_mut() else {
            continue;
        };
        'roll: loop {
            let en2 = job.extranonce2(index, roll);
            roll = roll.wrapping_add(1);
            let header = job.header(&en2, job.time_now(), 0);
            let Ok(mut bytes) = <[u8; HEADER_LEN]>::try_from(header.encode()) else {
                tracing::error!("header is not 120 bytes");
                return;
            };
            let mut nonce = 0u64;
            while nonce < config.roll_after {
                if job.stale.load(Ordering::Relaxed)
                    || shared.stop.load(Ordering::Relaxed)
                    || shared
                        .current()
                        .is_some_and(|c| c.seed_hash != search.prepared().seed)
                {
                    break 'roll;
                }
                let time = job.time_now();
                set_time(&mut bytes, time);
                let count = search.batch().clamp(1, config.roll_after - nonce);
                let found = match search.search(&bytes, nonce, count, &job.share_target, MAX_HITS) {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::error!(error = %e, "RandomX search failed; worker stops");
                        return;
                    }
                };
                shared.hashes.fetch_add(found.tried, Ordering::Relaxed);
                // A hit that is a block goes alone: once the pool has it, the job's other
                // shares are stale.
                let block = found.hits.iter().find(|h| h.hash <= job.target);
                let solved = block.is_some();
                let send: Vec<_> = block.map_or_else(|| found.hits.clone(), |b| vec![*b]);
                for hit in send {
                    let _ = out.send(Share {
                        job_id: job.id.clone(),
                        extranonce2: en2.clone(),
                        time,
                        nonce: hit.nonce,
                    });
                }
                if solved {
                    // A block: the pool will send a new job for the next height.
                    job.stale.store(true, Ordering::Relaxed);
                    break 'roll;
                }
                if found.tried == 0 {
                    break;
                }
                nonce = nonce.saturating_add(found.tried);
            }
        }
    }
}

/// Read one line of at most [`MAX_LINE`] bytes. `Ok(None)` on a read timeout (the partial
/// line stays in `buf`).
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
        if done {
            return Ok(Some(std::mem::take(buf)));
        }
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

/// Wait for the response to request `id`, handling notifications on the way.
fn await_response(
    rd: &mut BufReader<TcpStream>,
    buf: &mut Vec<u8>,
    id: u64,
    session: &mut SessionState,
    shared: &Shared,
) -> Result<Value, Failed> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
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

#[derive(Default)]
struct SessionState {
    extranonce1: Vec<u8>,
    extranonce2_size: usize,
}

impl SessionState {
    fn handle(&mut self, v: &Value, shared: &Shared) {
        let params = v.get("params").unwrap_or(&Value::Null);
        match v.get("method").and_then(Value::as_str) {
            Some("notify") => {
                match PoolJob::from_notify(params, &self.extranonce1, self.extranonce2_size) {
                    Ok(job) => {
                        tracing::debug!(job = %job.id, clean = ?params.get("clean"), "new job");
                        shared.install(Some(Arc::new(job)));
                    }
                    Err(e) => tracing::warn!(error = %e, "unusable job"),
                }
            }
            Some("set_target") => {
                tracing::debug!(work = ?params.get("work"), "share target changed");
            }
            Some(other) => tracing::debug!(method = other, "unknown notification"),
            None => {
                // A response to a submit.
                let ok = v.get("error").is_none_or(Value::is_null);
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
                    // A stale share needs nothing here: the pool's next `notify` replaces the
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
    /// Not (the pool refused the address, for one).
    Fatal(String),
}

/// The reading half of a connection after the handshake.
struct Reader {
    rd: BufReader<TcpStream>,
    buf: Vec<u8>,
    session: SessionState,
}

/// Connect, subscribe and authorize. Returns the writing half and the reading half.
fn handshake(config: &PoolConfig, shared: &Arc<Shared>) -> Result<(TcpStream, Reader), ConnError> {
    use ConnError::Retry;
    let addr = config
        .pool
        .to_socket_addrs()
        .map_err(|e| Retry(format!("cannot resolve {}: {e}", config.pool)))?
        .next()
        .ok_or_else(|| Retry(format!("{} has no address", config.pool)))?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
        .map_err(|e| Retry(format!("cannot connect to {addr}: {e}")))?;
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
    let mut session = SessionState::default();

    let agent = concat!("ltr-miner/", env!("CARGO_PKG_VERSION"));
    writeln!(
        wr,
        "{}",
        json!({"id": 1, "method": "subscribe", "params": {"agent": agent, "protocol": PROTOCOL}})
    )
    .map_err(io)?;
    let sub = await_response(&mut rd, &mut buf, 1, &mut session, shared)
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
    writeln!(
        wr,
        "{}",
        json!({"id": 2, "method": "authorize", "params": {"user": config.user, "worker": config.worker}})
    )
    .map_err(io)?;
    // Only a refusal of the address stops the miner; a lost connection or a slow pool is
    // retried like any other.
    match await_response(&mut rd, &mut buf, 2, &mut session, shared) {
        Ok(_) => {}
        Err(e @ Failed::Refused { code: Some(c), .. }) if FINAL_REFUSALS.contains(&c) => {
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
    let (
        mut wr,
        Reader {
            mut rd,
            mut buf,
            mut session,
        },
    ) = handshake(config, shared)?;
    summary.connections += 1;

    // The reader: notifications and submit answers.
    let alive = Arc::new(AtomicBool::new(true));
    let reader = {
        let shared = Arc::clone(shared);
        let alive = Arc::clone(&alive);
        std::thread::spawn(move || {
            while alive.load(Ordering::Relaxed) && !shared.stop.load(Ordering::Relaxed) {
                match read_line(&mut rd, &mut buf) {
                    Ok(Some(line)) => match serde_json::from_slice::<Value>(&line) {
                        Ok(v) => session.handle(&v, &shared),
                        Err(e) => tracing::warn!(error = %e, "pool sent bad JSON"),
                    },
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "pool connection lost");
                        break;
                    }
                }
            }
            alive.store(false, Ordering::Relaxed);
        })
    };

    let mut next_id = FIRST_SUBMIT_ID;
    let mut last_report = (Instant::now(), shared.hashes.load(Ordering::Relaxed));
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
        match shares.recv_timeout(Duration::from_millis(100)) {
            Ok(s) => {
                let line = json!({"id": next_id, "method": "submit", "params": {
                    "job_id": s.job_id, "extranonce2": hex::encode(&s.extranonce2),
                    "time": s.time, "nonce": s.nonce,
                }});
                next_id += 1;
                summary.sent += 1;
                if let Err(e) = writeln!(wr, "{line}") {
                    break Err(Retry(format!("write failed: {e}")));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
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

/// Mine for the pool in `config` until `stop` is set, `config.max_shares` shares were
/// accepted, or the pool refuses the address.
pub fn run(config: &PoolConfig, stop: &Arc<AtomicBool>) -> Result<PoolSummary, String> {
    let shared = Arc::new(Shared {
        job: RwLock::new(None),
        stop: AtomicBool::new(false),
        hashes: AtomicU64::new(0),
        accepted: AtomicU64::new(0),
        rejected: AtomicU64::new(0),
        blocks: AtomicU64::new(0),
    });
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
    let mut fatal = None;
    loop {
        match connection(config, &shared, &rx, &mut summary, stop) {
            Ok(()) => break,
            Err(ConnError::Fatal(e)) => {
                fatal = Some(e);
                break;
            }
            Err(ConnError::Retry(e)) => {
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
    for h in handles {
        let _ = h.join();
    }
    summary.hashes = shared.hashes.load(Ordering::Relaxed);
    summary.accepted = shared.accepted.load(Ordering::Relaxed);
    summary.rejected = shared.rejected.load(Ordering::Relaxed);
    summary.blocks = shared.blocks.load(Ordering::Relaxed);
    summary.elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    match fatal {
        Some(e) => Err(e),
        None => Ok(summary),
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
    fn scripted_pool() -> (std::net::SocketAddr, std::thread::JoinHandle<u32>) {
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
}
