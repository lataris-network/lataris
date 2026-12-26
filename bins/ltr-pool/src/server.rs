//! The pool server (docs/POOL.md): a template poller thread, and one task per miner
//! connection that speaks the protocol, validates shares, records them and submits blocks.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ltr_consensus::pow::U256;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Block, Network, OutputLock};
use ltr_rpc::client::Client;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};

use crate::job::{EXTRANONCE1_SIZE, EXTRANONCE2_SIZE, Template, unix_now};
use crate::ledger::{BlockEntry, FoundBlock, Ledger, LedgerService, ShareEntry};
use crate::metrics::Metrics;
use crate::protocol::{
    ErrorCode, MAX_CLIENT_LINE, PROTOCOL, Request, notification, parse_name, parse_request,
    parse_submit, response_err, response_ok, target_hex,
};
use crate::share::{Book, Reject, work_of};
use crate::vardiff::{VarDiff, VarDiffConfig};

/// The newest template, shared by the poller and every connection.
pub type Templates = watch::Receiver<Option<Arc<Template>>>;

/// Pool settings.
#[derive(Clone, Debug)]
pub struct PoolConfig {
    /// The network.
    pub network: Network,
    /// The pool's address: every coinbase pays it, and the fee is credited to it.
    pub address: Address,
    /// Pool fee in basis points (0–10,000).
    pub fee_bps: u32,
    /// PPLNS window as a multiple of the block's work (docs/POOL.md §8).
    pub window_factor: u64,
    /// Vardiff.
    pub vardiff: VarDiffConfig,
    /// Most miner connections at once.
    pub max_connections: usize,
    /// Most miner connections from one IPv4 address or one IPv6 /64 ([`limit_key`]).
    pub max_per_ip: usize,
    /// Most miner connections from one IPv4 /24 or one IPv6 /48 ([`subnet_key`]).
    pub max_per_subnet: usize,
    /// Time to subscribe and authorize after connecting.
    pub handshake_timeout: Duration,
    /// An authorized connection must have its first share accepted within this long, or it is
    /// closed.
    pub first_share_timeout: Duration,
    /// An authorized connection with no accepted share for this long is closed. Other lines
    /// (empty ones, repeated `authorize`, refused or stale shares) do not keep it open.
    pub idle_timeout: Duration,
    /// A connection from which nothing at all has arrived for this long gives its place to a new one
    /// from the same address, when the address has `max_per_ip` open: what a line that broke without
    /// a word leaves behind does not keep its miner out.
    pub silent_after: Duration,
    /// A write that takes longer than this closes the connection.
    pub write_timeout: Duration,
    /// Consecutive refused requests or shares after which a connection is closed; also when so many
    /// more shares missed their target than were accepted.
    pub max_errors: u32,
    /// Shares a second one connection may send once it has had a share accepted (each costs a RandomX hash).
    pub max_submits_per_sec: usize,
    /// Shares a second one connection may send before its first accepted share.
    pub max_submits_per_sec_new: usize,
}

impl PoolConfig {
    /// Defaults for `address`'s network.
    pub fn new(address: Address, network: Network) -> Self {
        Self {
            network,
            address,
            fee_bps: 0,
            window_factor: 2,
            vardiff: VarDiffConfig::default(),
            max_connections: 1024,
            // Each share costs the pool a RandomX hash (docs/POOL.md §6).
            max_per_ip: 4,
            max_per_subnet: 64,
            handshake_timeout: Duration::from_secs(30),
            first_share_timeout: Duration::from_secs(90),
            idle_timeout: Duration::from_secs(600),
            silent_after: Duration::from_secs(300),
            write_timeout: Duration::from_secs(10),
            max_errors: 50,
            max_submits_per_sec: SUBMITS_PER_SEC,
            max_submits_per_sec_new: SUBMITS_PER_SEC_NEW,
        }
    }
}

/// Start the template poller: a thread that keeps one `getblocktemplate` long-poll open and
/// publishes each new template (a new parent or a new long-poll id). It ends when every
/// receiver is gone.
pub fn spawn_template_poller(
    node: Arc<Client>,
    network: Network,
    payout: OutputLock,
    tag: Vec<u8>,
    metrics: Arc<Metrics>,
) -> std::io::Result<Templates> {
    let (tx, rx) = watch::channel::<Option<Arc<Template>>>(None);
    std::thread::Builder::new()
        .name("ltr-pool-gbt".into())
        .spawn(move || {
            let mut seq = 0u64;
            let mut longpoll: Option<String> = None;
            let mut backoff = 1u64;
            while !tx.is_closed() {
                let params = longpoll
                    .as_ref()
                    .map_or_else(|| json!([]), |id| json!([{ "longpollid": id }]));
                let got = node
                    .request("getblocktemplate", &params)
                    .map_err(|e| e.to_string())
                    .and_then(|v| {
                        Template::from_gbt(&v, seq + 1, network, &payout, &tag)
                            .map_err(|e| e.to_string())
                    });
                match got {
                    Ok(t) => {
                        backoff = 1;
                        longpoll = Some(t.longpollid.clone());
                        let fresh = tx.borrow().as_ref().is_none_or(|c| {
                            c.prev_hash != t.prev_hash || c.longpollid != t.longpollid
                        });
                        if fresh {
                            seq += 1;
                            metrics.templates.fetch_add(1, Ordering::Relaxed);
                            metrics.height.store(u64::from(t.height), Ordering::Relaxed);
                            tracing::info!(
                                height = t.height,
                                bits = format!("{:08x}", t.bits),
                                txs = t.txs.len(),
                                "new template"
                            );
                            tx.send_replace(Some(Arc::new(t)));
                        }
                    }
                    Err(e) => {
                        metrics.node_errors.fetch_add(1, Ordering::Relaxed);
                        tracing::warn!(error = %e, retry_secs = backoff, "no block template");
                        longpoll = None;
                        std::thread::sleep(Duration::from_secs(backoff));
                        backoff = (backoff * 2).min(16);
                    }
                }
            }
        })?;
    Ok(rx)
}

/// When a found block's `submitblock` fails (a timeout, a lost answer), the pool asks the node
/// about the block after each of these delays, and credits it as soon as the node has it in its
/// active chain.
pub const BLOCK_CHECK_DELAYS: [Duration; 6] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

/// A running pool.
pub struct Pool {
    cfg: PoolConfig,
    templates: Templates,
    node: Arc<Client>,
    ledger: LedgerService,
    metrics: Arc<Metrics>,
    next_extranonce1: AtomicU32,
    conns: Mutex<Conns>,
    misses: Mutex<Misses>,
    clock: Instant,
}

/// What `max_per_ip` counts by: an IPv4 address (an IPv4-mapped IPv6 address counts as its
/// IPv4 address), or the /64 network of an IPv6 address, since one IPv6 host usually has a
/// whole /64 to pick addresses from.
pub fn limit_key(ip: IpAddr) -> IpAddr {
    prefix_key(ip, 32, 64)
}

/// What `max_per_subnet` counts by: an IPv4 /24 (IPv4-mapped IPv6 addresses as IPv4), or an
/// IPv6 /48, the block one site is usually given.
pub fn subnet_key(ip: IpAddr) -> IpAddr {
    prefix_key(ip, 24, 48)
}

/// `ip` cut to its first `v4` (IPv4) or `v6` (IPv6) bits.
fn prefix_key(ip: IpAddr, v4: u32, v6: u32) -> IpAddr {
    let v4_of = |a: std::net::Ipv4Addr| {
        let mask = u32::MAX.checked_shl(32 - v4.min(32)).unwrap_or(0);
        IpAddr::V4((u32::from(a) & mask).into())
    };
    match ip {
        IpAddr::V4(a) => v4_of(a),
        IpAddr::V6(v6addr) => v6addr.to_ipv4_mapped().map_or_else(
            || {
                let mask = u128::MAX.checked_shl(128 - v6.min(128)).unwrap_or(0);
                IpAddr::V6(Ipv6Addr::from(u128::from(v6addr) & mask))
            },
            v4_of,
        ),
    }
}

/// One open connection, as admission sees it.
struct Open {
    ip: IpAddr,
    subnet: IpAddr,
    since: Instant,
    /// Set once the connection has had a share accepted.
    mined: Arc<AtomicBool>,
    /// The pool's clock ([`Pool::secs`]) when something last arrived.
    heard: Arc<AtomicU64>,
    /// Told when the connection is closed to make room ([`Pool::admit`]).
    evict: Arc<Notify>,
}

/// The open connections and their counts per address and per subnet.
#[derive(Default)]
struct Conns {
    next: u64,
    open: HashMap<u64, Open>,
    per_ip: HashMap<IpAddr, usize>,
    per_subnet: HashMap<IpAddr, usize>,
}

fn count_down(m: &mut HashMap<IpAddr, usize>, key: IpAddr) {
    if let Some(n) = m.get_mut(&key) {
        *n = n.saturating_sub(1);
        if *n == 0 {
            m.remove(&key);
        }
    }
}

impl Conns {
    /// Forget connection `id`; `None` if it was already gone (closed to make room).
    fn remove(&mut self, id: u64) -> Option<Open> {
        let o = self.open.remove(&id)?;
        count_down(&mut self.per_ip, o.ip);
        count_down(&mut self.per_subnet, o.subnet);
        Some(o)
    }
}

/// One share that missed its target is forgiven after so many seconds.
const FORGIVE_SECS: u64 = 10;
/// Subnets whose misses are remembered.
const MISSES_KEPT: usize = 4_096;

/// Shares that missed their target, less the accepted ones, by subnet ([`subnet_key`]). They outlive the connections
/// they came on, so that connecting again does not begin a new count: each cost the pool a RandomX hash.
#[derive(Default)]
struct Misses(HashMap<IpAddr, (u32, u64)>);

impl Misses {
    /// The count of `subnet` at `secs` on the pool's clock.
    fn count(&self, subnet: IpAddr, secs: u64) -> u32 {
        self.at(subnet, secs).0
    }

    /// The same, with the time from which on the next one is forgiven.
    fn at(&self, subnet: IpAddr, secs: u64) -> (u32, u64) {
        let Some((n, since)) = self.0.get(&subnet) else {
            return (0, secs);
        };
        let forgiven = secs.saturating_sub(*since) / FORGIVE_SECS;
        match n.saturating_sub(u32::try_from(forgiven).unwrap_or(u32::MAX)) {
            0 => (0, secs),
            left => (left, since + forgiven * FORGIVE_SECS),
        }
    }

    /// One more miss of `subnet`, whose count goes no higher than `most`. When too many subnets are remembered, the
    /// one with the fewest misses is forgotten.
    fn add(&mut self, subnet: IpAddr, most: u32, secs: u64) {
        let (n, since) = self.at(subnet, secs);
        if self.0.len() >= MISSES_KEPT && !self.0.contains_key(&subnet) {
            let fewest = self.0.keys().copied().min_by_key(|k| self.count(*k, secs));
            if let Some(k) = fewest {
                self.0.remove(&k);
            }
        }
        self.0
            .insert(subnet, (n.saturating_add(1).min(most), since));
    }

    /// An accepted share of `subnet` takes one miss back.
    fn take_back(&mut self, subnet: IpAddr, secs: u64) {
        if self.0.contains_key(&subnet) {
            let (n, since) = self.at(subnet, secs);
            match n.saturating_sub(1) {
                0 => self.0.remove(&subnet),
                n => self.0.insert(subnet, (n, since)),
            };
        }
    }
}

/// Holds a connection slot; frees it when dropped.
struct Slot {
    pool: Arc<Pool>,
    id: u64,
    mined: Arc<AtomicBool>,
    heard: Arc<AtomicU64>,
    evict: Arc<Notify>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let gone = self
            .pool
            .conns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.id);
        if gone.is_some() {
            self.pool
                .metrics
                .connections
                .fetch_sub(1, Ordering::Relaxed);
        }
    }
}

struct Session {
    peer: SocketAddr,
    extranonce1: [u8; EXTRANONCE1_SIZE],
    subscribed: bool,
    user: Option<String>,
    worker: String,
    vardiff: VarDiff,
    book: Book,
    errors: u32,
    /// Shares that missed their target, less the accepted ones.
    misses: u32,
    close: bool,
    /// When the connection authorized.
    authorized_at: tokio::time::Instant,
    /// Whether a share was accepted.
    mined: bool,
    /// When the last share was accepted.
    last_share: tokio::time::Instant,
    /// When the shares of the last second arrived (docs/POOL.md §6: each costs a RandomX hash).
    recent_submits: std::collections::VecDeque<tokio::time::Instant>,
}

/// Shares a second a connection may send before its first accepted share, and after.
pub const SUBMITS_PER_SEC_NEW: usize = 1;
/// See [`SUBMITS_PER_SEC_NEW`].
pub const SUBMITS_PER_SEC: usize = 4;

/// Whether one more share fits the connection's rate (`per_sec` once it has mined, `new` before); records it if so.
fn submit_allowed(s: &mut Session, now: tokio::time::Instant, per_sec: usize, new: usize) -> bool {
    let limit = if s.mined { per_sec } else { new };
    while s
        .recent_submits
        .front()
        .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1))
    {
        s.recent_submits.pop_front();
    }
    if s.recent_submits.len() >= limit {
        return false;
    }
    s.recent_submits.push_back(now);
    true
}

/// Read one line of at most `max` bytes (newline included) into `buf`, without it. `false`
/// at end of stream. Cancel-safe: bytes taken from the reader are already in `buf`.
async fn read_line(
    rd: &mut BufReader<OwnedReadHalf>,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<bool> {
    let too_long = || std::io::Error::new(std::io::ErrorKind::InvalidData, "line too long");
    loop {
        let avail = rd.fill_buf().await?;
        if avail.is_empty() {
            return Ok(false);
        }
        if let Some(i) = avail.iter().position(|&b| b == b'\n') {
            if buf.len() + i + 1 > max {
                return Err(too_long());
            }
            buf.extend_from_slice(avail.get(..i).unwrap_or_default());
            rd.consume(i + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(true);
        }
        let n = avail.len();
        if buf.len() + n + 1 > max {
            return Err(too_long());
        }
        buf.extend_from_slice(avail);
        rd.consume(n);
    }
}

async fn write_lines(
    wr: &mut OwnedWriteHalf,
    lines: Vec<String>,
    timeout: Duration,
) -> std::io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut buf = Vec::new();
    for l in lines {
        buf.extend_from_slice(l.as_bytes());
        buf.push(b'\n');
    }
    tokio::time::timeout(timeout, wr.write_all(&buf))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timed out"))?
}

fn notify(s: &mut Session, t: Arc<Template>) -> String {
    let (job, clean) = s.book.add(t, s.vardiff.target());
    notification(
        "notify",
        &job.template
            .notify_params(&job.id, &job.salt, job.share_target, unix_now(), clean),
    )
}

fn set_target(target: U256) -> String {
    notification(
        "set_target",
        &json!({ "target": target_hex(target), "work": work_of(target).to_string() }),
    )
}

/// A new share target: announce it, and resend the newest job under a new id (and a new salt,
/// so a new header space) judged at it.
fn retarget(s: &mut Session, target: U256) -> Vec<String> {
    let mut out = vec![set_target(target)];
    if let Some(t) = s.book.latest().map(|j| Arc::clone(&j.template)) {
        out.push(notify(s, t));
    }
    out
}

/// Whether the node has the block `hash` in its active chain.
fn node_has_block(node: &Client, hash: &str) -> Result<bool, String> {
    let header = node
        .call("getblockheader", &[json!(hash)])
        .map_err(|e| e.to_string())?;
    Ok(header
        .get("confirmations")
        .and_then(Value::as_i64)
        .is_some_and(|c| c >= 1))
}

/// After a failed `submitblock`: ask the node about the block ([`BLOCK_CHECK_DELAYS`]) and record
/// `entry` once it is in the node's active chain.
async fn confirm_block(
    node: Arc<Client>,
    ledger: LedgerService,
    metrics: Arc<Metrics>,
    entry: BlockEntry,
) {
    for delay in BLOCK_CHECK_DELAYS {
        tokio::time::sleep(delay).await;
        let (n, hash) = (Arc::clone(&node), entry.hash.clone());
        match tokio::task::spawn_blocking(move || node_has_block(&n, &hash)).await {
            Ok(Ok(true)) => {
                metrics.blocks_accepted.fetch_add(1, Ordering::Relaxed);
                let (height, hash) = (entry.height, entry.hash.clone());
                match ledger.record_block(entry).await {
                    Ok(()) => tracing::info!(
                        height,
                        %hash,
                        "block accepted: the node has it although its submitblock answer was lost"
                    ),
                    Err(e) => {
                        tracing::error!(%hash, error = %e, "block accepted; ledger write failed");
                    }
                }
                return;
            }
            Ok(Ok(false)) => {}
            Ok(Err(e)) => tracing::debug!(hash = %entry.hash, error = %e, "block not known yet"),
            Err(e) => tracing::debug!(error = %e, "block check failed"),
        }
    }
    metrics.blocks_rejected.fetch_add(1, Ordering::Relaxed);
    tracing::warn!(
        height = entry.height,
        hash = %entry.hash,
        "the block is not in the node's active chain: not credited"
    );
}

impl Pool {
    /// A pool over `templates` (see [`spawn_template_poller`]) that submits blocks through
    /// `node` and records shares in `ledger` (on a thread of its own, [`LedgerService`]).
    pub fn new(
        cfg: PoolConfig,
        templates: Templates,
        node: Arc<Client>,
        ledger: Ledger,
        metrics: Arc<Metrics>,
    ) -> std::io::Result<Arc<Self>> {
        // A random start, so a restarted pool does not hand a reconnecting miner the
        // extranonce1 (and so the headers) it had before.
        let mut start = [0u8; 4];
        let _ = getrandom::fill(&mut start);
        Ok(Arc::new(Self {
            cfg,
            templates,
            node,
            ledger: LedgerService::spawn(ledger)?,
            metrics,
            next_extranonce1: AtomicU32::new(u32::from_le_bytes(start)),
            conns: Mutex::new(Conns::default()),
            misses: Mutex::new(Misses::default()),
            clock: Instant::now(),
        }))
    }

    /// The counters.
    pub fn metrics(&self) -> &Arc<Metrics> {
        &self.metrics
    }

    /// The settings.
    pub fn config(&self) -> &PoolConfig {
        &self.cfg
    }

    /// The newest template (the current job), if one has arrived.
    pub fn template(&self) -> Option<Arc<Template>> {
        self.templates.borrow().clone()
    }

    /// Seconds since the pool started.
    pub fn uptime_secs(&self) -> u64 {
        self.secs()
    }

    /// Run `f` on the blocks the ledger recorded, oldest first.
    pub fn with_blocks<R>(&self, f: impl FnOnce(&[BlockEntry]) -> R) -> R {
        self.ledger.with_blocks(f)
    }

    /// Write the ledger's current period now and wait for it (at shutdown).
    pub async fn flush_ledger(&self) {
        self.ledger.flush().await;
    }

    fn secs(&self) -> u64 {
        self.clock.elapsed().as_secs()
    }

    fn window(&self, t: &Template) -> u128 {
        work_of(t.target).saturating_mul(u128::from(self.cfg.window_factor.max(1)))
    }

    /// A slot for a connection from `ip`, unless its address or subnet has its share of the
    /// connections already. When its address has, but one of them has been silent for
    /// [`PoolConfig::silent_after`], that one is closed and its place taken: it is most likely what a
    /// broken line left behind, and the new connection its miner's next. When the pool is full, the connection that has not had a share
    /// accepted, from the subnet with the most connections (the oldest of them), is closed to
    /// make room; when every connection has mined, the new one is refused.
    fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Slot> {
        let (key, subnet) = (limit_key(ip), subnet_key(ip));
        let mut c = self.conns.lock().unwrap_or_else(PoisonError::into_inner);
        if c.per_ip.get(&key).copied().unwrap_or(0) >= self.cfg.max_per_ip {
            let since = self.secs().checked_sub(self.cfg.silent_after.as_secs())?;
            let silent = c
                .open
                .iter()
                .filter(|(_, o)| o.ip == key)
                .map(|(id, o)| (o.heard.load(Ordering::Relaxed), *id))
                .min()
                .filter(|(heard, _)| *heard <= since)
                .map(|(_, id)| id)?;
            self.evict(&mut c, silent)?;
        }
        let here = c.per_ip.get(&key).copied().unwrap_or(0);
        let near = c.per_subnet.get(&subnet).copied().unwrap_or(0);
        if here >= self.cfg.max_per_ip || near >= self.cfg.max_per_subnet {
            return None;
        }
        if c.open.len() >= self.cfg.max_connections {
            let victim = c
                .open
                .iter()
                .filter(|(_, o)| !o.mined.load(Ordering::Relaxed))
                .max_by_key(|(_, o)| {
                    (
                        c.per_subnet.get(&o.subnet).copied().unwrap_or(0),
                        std::cmp::Reverse(o.since),
                    )
                })
                .map(|(id, _)| *id)?;
            self.evict(&mut c, victim)?;
            if c.open.len() >= self.cfg.max_connections {
                return None;
            }
        }
        let id = c.next;
        c.next = c.next.wrapping_add(1);
        let (mined, evict) = (Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
        let heard = Arc::new(AtomicU64::new(self.secs()));
        c.open.insert(
            id,
            Open {
                ip: key,
                subnet,
                since: Instant::now(),
                mined: Arc::clone(&mined),
                heard: Arc::clone(&heard),
                evict: Arc::clone(&evict),
            },
        );
        *c.per_ip.entry(key).or_insert(0) += 1;
        *c.per_subnet.entry(subnet).or_insert(0) += 1;
        drop(c);
        self.metrics.connections.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .connections_total
            .fetch_add(1, Ordering::Relaxed);
        Some(Slot {
            pool: Arc::clone(self),
            id,
            mined,
            heard,
            evict,
        })
    }

    /// Close connection `id` to make room.
    fn evict(&self, c: &mut Conns, id: u64) -> Option<()> {
        let gone = c.remove(id)?;
        gone.evict.notify_one();
        self.metrics.connections.fetch_sub(1, Ordering::Relaxed);
        self.metrics
            .connections_evicted
            .fetch_add(1, Ordering::Relaxed);
        Some(())
    }

    /// Accept miners on `listener` until `shutdown` completes. Open connections are not
    /// waited for.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                r = listener.accept() => match r {
                    Ok((stream, peer)) => {
                        let Some(slot) = self.admit(peer.ip()) else {
                            self.metrics.connections_refused.fetch_add(1, Ordering::Relaxed);
                            tracing::debug!(%peer, "connection refused: limit reached");
                            drop(stream);
                            continue;
                        };
                        let pool = Arc::clone(&self);
                        tokio::spawn(async move {
                            pool.session(stream, peer, &slot).await;
                            drop(slot);
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
    }

    async fn session(self: Arc<Self>, stream: TcpStream, peer: SocketAddr, slot: &Slot) {
        let _ = stream.set_nodelay(true);
        let (rd, mut wr) = stream.into_split();
        let mut rd = BufReader::new(rd);
        let mut line = Vec::new();
        let mut templates = self.templates.clone();
        let en1 = self.next_extranonce1.fetch_add(1, Ordering::Relaxed);
        let now = tokio::time::Instant::now();
        let mut s = Session {
            peer,
            extranonce1: en1.to_be_bytes(),
            subscribed: false,
            user: None,
            worker: String::new(),
            vardiff: VarDiff::new(self.cfg.vardiff, self.secs()),
            book: Book::default(),
            errors: 0,
            misses: 0,
            close: false,
            authorized_at: now,
            mined: false,
            last_share: now,
            recent_submits: std::collections::VecDeque::new(),
        };
        let mut tick = tokio::time::interval(Duration::from_secs(
            self.cfg.vardiff.retarget_secs.clamp(1, 3600),
        ));
        let handshake_end = now + self.cfg.handshake_timeout;
        tracing::debug!(%peer, "miner connected");
        loop {
            // Only accepted shares keep an authorized connection open: a slot held by a
            // connection that never mines would otherwise be held for ever. The first share
            // is due soon after authorizing.
            let deadline = match (s.user.is_some(), s.mined) {
                (false, _) => handshake_end,
                (true, false) => s.authorized_at + self.cfg.first_share_timeout,
                (true, true) => s.last_share + self.cfg.idle_timeout,
            };
            let authorized = s.user.is_some();
            let out = tokio::select! {
                r = read_line(&mut rd, &mut line, MAX_CLIENT_LINE) => match r {
                    Ok(true) => {
                        slot.heard.store(self.secs(), Ordering::Relaxed);
                        let out = self.handle_line(&mut s, &line, &mut templates).await;
                        line.clear();
                        if s.mined {
                            slot.mined.store(true, Ordering::Relaxed);
                        }
                        out
                    }
                    Ok(false) => break,
                    Err(e) => {
                        tracing::debug!(%peer, error = %e, "closing connection");
                        break;
                    }
                },
                changed = templates.changed(), if authorized => {
                    if changed.is_err() {
                        break;
                    }
                    let t = templates.borrow_and_update().clone();
                    t.map(|t| notify(&mut s, t)).into_iter().collect()
                },
                _ = tick.tick(), if authorized => {
                    let secs = self.secs();
                    s.vardiff.on_tick(secs).map_or_else(Vec::new, |t| retarget(&mut s, t))
                },
                () = slot.evict.notified() => {
                    tracing::debug!(%peer, "connection closed to make room for a new one");
                    break;
                },
                () = tokio::time::sleep_until(deadline) => {
                    tracing::debug!(%peer, "connection timed out");
                    break;
                },
            };
            if let Err(e) = write_lines(&mut wr, out, self.cfg.write_timeout).await {
                tracing::debug!(%peer, error = %e, "write failed");
                break;
            }
            if s.close {
                break;
            }
        }
        if s.user.is_some() {
            self.metrics.worker_left(&s.worker);
        }
        tracing::debug!(%peer, user = s.user.as_deref().unwrap_or(""), worker = %s.worker, "miner gone");
    }

    fn misses(&self) -> std::sync::MutexGuard<'_, Misses> {
        self.misses.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The misses of one subnet at which its connections that have not mined are refused.
    fn max_subnet_misses(&self) -> u32 {
        self.cfg.max_errors.saturating_mul(4)
    }

    fn refuse(&self, s: &mut Session, id: &Value, code: ErrorCode, msg: &str) -> String {
        s.errors = s.errors.saturating_add(1);
        if s.errors >= self.cfg.max_errors {
            tracing::debug!(peer = %s.peer, "too many errors");
            s.close = true;
        }
        response_err(id, code, msg)
    }

    async fn handle_line(
        &self,
        s: &mut Session,
        line: &[u8],
        templates: &mut Templates,
    ) -> Vec<String> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Vec::new();
        }
        let req = match parse_request(line) {
            Ok(r) => r,
            Err((id, code, msg)) => return vec![self.refuse(s, &id, code, &msg)],
        };
        let Request { id, method, params } = req;
        let params = if params.is_null() { json!({}) } else { params };
        match method.as_str() {
            "subscribe" => match parse_name(&params, "agent") {
                // Version 2 only (RandomX-LTR, docs/POOL.md §3): a miner that does not ask for it would
                // hash with the wrong algorithm.
                Ok(_) if params.get("protocol").and_then(Value::as_str) != Some(PROTOCOL) => {
                    vec![self.refuse(
                        s,
                        &id,
                        ErrorCode::WrongProtocol,
                        &format!("this pool speaks {PROTOCOL} (RandomX-LTR); update the miner"),
                    )]
                }
                Ok(agent) => {
                    s.subscribed = true;
                    tracing::debug!(peer = %s.peer, %agent, "subscribed");
                    vec![response_ok(
                        &id,
                        &json!({
                            "protocol": PROTOCOL,
                            "network": self.cfg.network.name(),
                            "extranonce1": hex::encode(s.extranonce1),
                            "extranonce2_size": EXTRANONCE2_SIZE,
                        }),
                    )]
                }
                Err(e) => vec![self.refuse(s, &id, ErrorCode::BadParams, &e)],
            },
            "authorize" => self.authorize(s, &id, &params, templates),
            "submit" => self.submit(s, &id, &params).await,
            _ => vec![self.refuse(s, &id, ErrorCode::UnknownMethod, "unknown method")],
        }
    }

    fn authorize(
        &self,
        s: &mut Session,
        id: &Value,
        params: &Value,
        templates: &mut Templates,
    ) -> Vec<String> {
        if !s.subscribed {
            return vec![self.refuse(s, id, ErrorCode::NotSubscribed, "subscribe first")];
        }
        let Some(user) = params.get("user").and_then(Value::as_str) else {
            return vec![self.refuse(s, id, ErrorCode::BadParams, "user must be an address")];
        };
        let worker = match parse_name(params, "worker") {
            Ok(w) => w,
            Err(e) => return vec![self.refuse(s, id, ErrorCode::BadParams, &e)],
        };
        let address = match Address::parse_for(user, self.cfg.network) {
            Ok(a) => a.to_string(),
            Err(e) => {
                let msg = format!("not a {} address: {e}", self.cfg.network.name());
                return vec![self.refuse(s, id, ErrorCode::BadAddress, &msg)];
            }
        };
        if let Some(existing) = &s.user {
            if *existing != address {
                return vec![self.refuse(
                    s,
                    id,
                    ErrorCode::Unauthorized,
                    "one user per connection",
                )];
            }
            return vec![response_ok(id, &json!(true))];
        }
        tracing::info!(peer = %s.peer, user = %address, %worker, "miner authorized");
        self.metrics.worker_joined(&worker);
        s.user = Some(address);
        s.worker = worker;
        s.errors = 0;
        s.authorized_at = tokio::time::Instant::now();
        let target = s.vardiff.target();
        let mut out = vec![response_ok(id, &json!(true)), set_target(target)];
        if let Some(t) = templates.borrow_and_update().clone() {
            out.push(notify(s, t));
        }
        out
    }

    async fn submit(&self, s: &mut Session, id: &Value, params: &Value) -> Vec<String> {
        let Some(user) = s.user.clone() else {
            return vec![self.refuse(s, id, ErrorCode::Unauthorized, "authorize first")];
        };
        let sub = match parse_submit(params) {
            Ok(x) => x,
            Err(e) => return vec![self.refuse(s, id, ErrorCode::BadParams, &e)],
        };
        if !submit_allowed(
            s,
            tokio::time::Instant::now(),
            self.cfg.max_submits_per_sec,
            self.cfg.max_submits_per_sec_new,
        ) {
            return vec![self.refuse(s, id, ErrorCode::TooFast, "too many shares a second")];
        }
        // Not a connection that has mined: it is judged by its own shares, never by its neighbours'.
        let subnet = subnet_key(s.peer.ip());
        if !s.mined && self.misses().count(subnet, self.secs()) >= self.max_subnet_misses() {
            tracing::debug!(peer = %s.peer, "too many shares of this subnet missed their target");
            s.close = true;
            let msg = "too many shares from this network missed their target: connect again later";
            return vec![self.refuse(s, id, ErrorCode::TooFast, msg)];
        }
        let tip = self.templates.borrow().as_ref().map(|t| t.prev_hash);
        let acc = match s.book.check(&sub, &s.extranonce1, tip, unix_now()) {
            Ok(a) => a,
            Err(r) => {
                self.metrics.reject(r.label());
                // The pool's own trouble, not the miner's.
                if r == Reject::Unavailable {
                    tracing::warn!(
                        "a share could not be checked: the RandomX engine is unavailable"
                    );
                    return vec![response_err(id, r.code(), &r.to_string())];
                }
                // A stale share is an ordinary race with a new block, not misbehaviour.
                if r == Reject::Stale {
                    return vec![response_err(id, r.code(), &r.to_string())];
                }
                // Over the per-tip cap: a share that met its target, from a miner faster than
                // its target (review finding NR1). Not an error, and it counts for vardiff, so
                // the miner gets a harder target at once rather than being disconnected.
                if r == Reject::TooMany {
                    let mut out = vec![response_err(id, r.code(), &r.to_string())];
                    if let Some(t) = s.vardiff.on_share(self.secs()) {
                        out.extend(retarget(s, t));
                    }
                    return out;
                }
                // Counted across accepted shares.
                if r == Reject::LowDifficulty {
                    s.misses = s.misses.saturating_add(1);
                    let (most, secs) = (self.max_subnet_misses(), self.secs());
                    self.misses().add(subnet, most, secs);
                    if s.misses >= self.cfg.max_errors {
                        tracing::debug!(peer = %s.peer, "too many shares missed their target");
                        s.close = true;
                    }
                }
                return vec![self.refuse(s, id, r.code(), &r.to_string())];
            }
        };
        s.errors = 0;
        s.misses = s.misses.saturating_sub(1);
        self.misses().take_back(subnet, self.secs());
        s.mined = true;
        s.last_share = tokio::time::Instant::now();
        self.metrics.accept(acc.work);
        let window = self.window(&acc.template);
        // Queued to the ledger thread: no file work here.
        self.ledger
            .add_share(
                ShareEntry {
                    address: user.clone(),
                    work: acc.work,
                },
                window,
                unix_now(),
            )
            .await;
        let block = match acc.block {
            Some(b) => self.submit_block(b, &acc.template, &user).await,
            None => Value::Null,
        };
        let mut out = vec![response_ok(
            id,
            &json!({ "accepted": true, "block": block }),
        )];
        if let Some(t) = s.vardiff.on_share(self.secs()) {
            out.extend(retarget(s, t));
        }
        out
    }

    async fn submit_block(&self, block: Block, t: &Template, finder: &str) -> Value {
        self.metrics.blocks_found.fetch_add(1, Ordering::Relaxed);
        let hash = block.hash();
        // The split is made now, over the shares up to this one (queued before it), whatever
        // happens to the node's answer.
        let split = self
            .ledger
            .split_block(FoundBlock {
                height: t.height,
                hash: hash.to_string(),
                reward: t.coinbase_value.units(),
                finder: finder.to_owned(),
                time: unix_now(),
                window: self.window(t),
                fee_bps: self.cfg.fee_bps,
                fee_address: self.cfg.address.to_string(),
            })
            .await;
        let hex = hex::encode(block.encode());
        let node = Arc::clone(&self.node);
        let answer =
            tokio::task::spawn_blocking(move || node.call("submitblock", &[json!(hex)])).await;
        let result = match answer {
            Ok(Ok(Value::Null)) => {
                self.metrics.blocks_accepted.fetch_add(1, Ordering::Relaxed);
                if let Some(entry) = split {
                    let payees = entry.payouts.len();
                    match self.ledger.record_block(entry).await {
                        Ok(()) => tracing::info!(
                            height = t.height,
                            %hash,
                            finder,
                            reward = t.coinbase_value.units(),
                            payees,
                            "block accepted"
                        ),
                        Err(e) => tracing::error!(
                            %hash,
                            error = %e,
                            "block accepted; ledger write failed"
                        ),
                    }
                } else {
                    tracing::error!(%hash, "block accepted; the ledger thread is gone");
                }
                "accepted".to_owned()
            }
            Ok(Ok(other)) => {
                self.metrics.blocks_rejected.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(height = t.height, %hash, result = %other, "block not accepted");
                other
                    .as_str()
                    .map_or_else(|| other.to_string(), ToOwned::to_owned)
            }
            Ok(Err(e)) => self.submit_failed(t, &hash.to_string(), &e.to_string(), split),
            Err(e) => {
                self.submit_failed(t, &hash.to_string(), &format!("internal error: {e}"), split)
            }
        };
        json!({ "hash": hash.to_string(), "result": result })
    }

    /// `submitblock` failed with `error` (a timeout, a lost answer): the node may have taken the
    /// block all the same. It is credited if the node has it in its active chain soon after
    /// ([`confirm_block`]).
    fn submit_failed(
        &self,
        t: &Template,
        hash: &str,
        error: &str,
        split: Option<BlockEntry>,
    ) -> String {
        tracing::error!(
            height = t.height,
            hash,
            error,
            "submitblock failed; asking the node whether it has the block"
        );
        if let Some(entry) = split {
            tokio::spawn(confirm_block(
                Arc::clone(&self.node),
                self.ledger.clone(),
                Arc::clone(&self.metrics),
                entry,
            ));
        } else {
            self.metrics.blocks_rejected.fetch_add(1, Ordering::Relaxed);
        }
        format!("node error: {error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_subnet_limit_counts_ipv4_by_slash_24_and_ipv6_by_slash_48() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(subnet_key(ip("203.0.113.7")), ip("203.0.113.0"));
        assert_eq!(
            subnet_key(ip("203.0.113.250")),
            subnet_key(ip("203.0.113.1"))
        );
        assert_ne!(subnet_key(ip("203.0.114.1")), subnet_key(ip("203.0.113.1")));
        assert_eq!(subnet_key(ip("::ffff:203.0.113.7")), ip("203.0.113.0"));
        assert_eq!(subnet_key(ip("2001:db8:1:2:aaaa::1")), ip("2001:db8:1::"));
        assert_eq!(
            subnet_key(ip("2001:db8:1:ffff::9")),
            subnet_key(ip("2001:db8:1:2::9"))
        );
        assert_ne!(
            subnet_key(ip("2001:db8:2::1")),
            subnet_key(ip("2001:db8:1::1"))
        );
    }

    #[test]
    fn misses_of_a_subnet_are_forgiven_with_time_and_paid_back_by_shares() {
        let (a, b) = (
            IpAddr::from([203, 0, 113, 0]),
            IpAddr::from([198, 51, 100, 0]),
        );
        let mut m = Misses::default();
        for _ in 0..30 {
            m.add(a, 20, 100);
        }
        assert_eq!((m.count(a, 100), m.count(b, 100)), (20, 0), "no higher");
        assert_eq!(m.count(a, 100 + FORGIVE_SECS - 1), 20);
        assert_eq!(m.count(a, 100 + 3 * FORGIVE_SECS), 17);
        // The time since the last one forgiven is not lost with the next miss or share.
        let mut slow = Misses::default();
        for n in 0..100 {
            slow.add(b, 20, 9 * n);
        }
        assert!(slow.count(b, 900) <= 12, "{}", slow.count(b, 900));
        m.take_back(a, 100);
        assert_eq!(m.count(a, 100), 19);
        m.take_back(b, 100);
        assert_eq!(m.count(a, 100 + 1_000 * FORGIVE_SECS), 0);
        for _ in 0..19 {
            m.take_back(a, 100);
        }
        assert!(m.0.is_empty(), "nothing is kept of a subnet without misses");
    }

    #[test]
    fn the_subnets_with_the_most_misses_are_the_ones_remembered() {
        let mut m = Misses::default();
        let worst = IpAddr::from([203, 0, 113, 0]);
        for _ in 0..5 {
            m.add(worst, 20, 0);
        }
        for n in 0..u32::try_from(2 * MISSES_KEPT).unwrap() {
            m.add(IpAddr::V4((0x0a00_0000 + (n << 8)).into()), 20, 0);
        }
        assert_eq!(m.0.len(), MISSES_KEPT);
        assert_eq!(m.count(worst, 0), 5);
    }

    #[test]
    fn the_per_ip_limit_counts_ipv6_by_its_slash_64() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(limit_key(ip("203.0.113.7")), ip("203.0.113.7"));
        assert_eq!(limit_key(ip("::ffff:203.0.113.7")), ip("203.0.113.7"));
        assert_eq!(limit_key(ip("2001:db8:1:2:aaaa::1")), ip("2001:db8:1:2::"));
        assert_eq!(
            limit_key(ip("2001:db8:1:2:ffff:ffff:ffff:ffff")),
            limit_key(ip("2001:db8:1:2::9"))
        );
        assert_ne!(
            limit_key(ip("2001:db8:1:3::1")),
            limit_key(ip("2001:db8:1:2::1"))
        );
    }
}
