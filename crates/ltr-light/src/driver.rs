//! Running the [`Engine`] for real: one thread for the engine, and per connection one reading it
//! and one writing to it, plain blocking sockets. [`Light`] is the handle the wallet and the app
//! use.
//!
//! The engine thread never waits on a peer. What a peer sends waits for the engine in a queue of
//! at most [`MAX_INBOUND_MSGS`] messages and [`MAX_INBOUND_BYTES`] bytes; beyond them its reader
//! stops reading (the peer's own sends then block). What the engine sends a peer waits for its
//! writer in a queue of [`MAX_OUTBOUND_MSGS`]; a peer that lets that queue fill does not read
//! and is disconnected.

use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_primitives::{Block, BlockHash, BlockHeader, Transaction, Wtxid};

use crate::conn::{self, Writer};
use crate::engine::{BroadcastState, Clock, Engine, Input, LightConfig, Output, PeerId, Status};
use crate::error::LightError;

/// How often the engine's timers run.
const TICK: Duration = Duration::from_millis(500);
/// How long a dial and its handshake may take ([P2P-2]: 30 s).
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a query waits for the engine thread.
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
/// Messages from one peer that may wait for the engine.
const MAX_INBOUND_MSGS: usize = 2_048;
/// Bytes of messages from one peer that may wait for the engine.
const MAX_INBOUND_BYTES: usize = 32 << 20;
/// Messages to one peer that may wait for its writer.
const MAX_OUTBOUND_MSGS: usize = 1_024;
/// How often a reader whose queue is full looks again.
const INBOUND_POLL: Duration = Duration::from_millis(5);

type Query = Box<dyn FnOnce(&mut Engine) + Send>;

enum Cmd {
    Input(Input),
    /// A message from a peer, `len` payload bytes, counted in its [`Inbound`].
    Message {
        id: PeerId,
        msg: ltr_p2p::wire::Message,
        len: usize,
    },
    Connected {
        id: PeerId,
        addr: SocketAddr,
        version: ltr_p2p::wire::Version,
        writer: Writer,
        inbound: Arc<Inbound>,
    },
    Query(Query),
    Stop,
}

#[derive(Default)]
struct Snapshot {
    status: Status,
    stopped: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Snapshot>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Snapshot> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, status: Status, stopped: bool) {
        let mut g = self.lock();
        g.status = status;
        g.stopped = stopped;
        drop(g);
        self.changed.notify_all();
    }
}

/// What one peer has waiting for the engine.
#[derive(Default)]
struct Inbound {
    msgs: AtomicUsize,
    bytes: AtomicUsize,
    closed: AtomicBool,
}

impl Inbound {
    fn full(&self) -> bool {
        self.msgs.load(Ordering::SeqCst) >= MAX_INBOUND_MSGS
            || self.bytes.load(Ordering::SeqCst) >= MAX_INBOUND_BYTES
    }

    /// The engine took a message of `len` bytes (counted in by its reader before it was sent).
    fn taken(&self, len: usize) {
        self.msgs.fetch_sub(1, Ordering::SeqCst);
        self.bytes.fetch_sub(len, Ordering::SeqCst);
    }
}

/// The engine's side of one connection: its writer's queue and a handle to close it.
struct PeerOut {
    queue: SyncSender<ltr_p2p::wire::Message>,
    stream: TcpStream,
    inbound: Arc<Inbound>,
}

impl PeerOut {
    fn close(&self) {
        self.inbound.closed.store(true, Ordering::SeqCst);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// A running light client.
pub struct Light {
    cmds: Mutex<Sender<Cmd>>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    cfg: LightConfig,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Light {
    /// Open the stores in `cfg.dir` and start connecting.
    pub fn start(cfg: LightConfig) -> Result<Self, LightError> {
        let engine = Engine::new(cfg.clone())?;
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        shared.publish(engine.status(), false);
        if cfg.connect.is_empty() && !cfg.dns_seeds.is_empty() {
            let seeds = cfg.dns_seeds.clone();
            let port = cfg.network.default_p2p_port();
            let tx = tx.clone();
            std::thread::Builder::new()
                .name("ltr-light-dns".into())
                .spawn(move || {
                    for host in seeds {
                        let found = ltr_p2p::seeds::resolve(&host, port);
                        tracing::debug!(%host, found = found.len(), "DNS seed");
                        if tx.send(Cmd::Input(Input::Addresses(found))).is_err() {
                            return;
                        }
                    }
                })
                .map_err(LightError::Thread)?;
        }
        let run = Runner {
            engine,
            tx: tx.clone(),
            shared: Arc::clone(&shared),
            peers: HashMap::new(),
            next_id: 1,
            start: Instant::now(),
            cfg: cfg.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("ltr-light".into())
            .spawn(move || run.run(&rx))
            .map_err(LightError::Thread)?;
        Ok(Self {
            cmds: Mutex::new(tx),
            shared,
            thread: Mutex::new(Some(thread)),
            cfg,
        })
    }

    /// The settings it runs with.
    pub const fn config(&self) -> &LightConfig {
        &self.cfg
    }

    fn cmd(&self, c: Cmd) -> Result<(), LightError> {
        self.cmds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(c)
            .map_err(|_| LightError::Stopped)
    }

    /// Run `f` on the engine and return its answer.
    pub fn query<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Engine) -> T + Send + 'static,
    ) -> Result<T, LightError> {
        let (tx, rx) = mpsc::channel();
        self.cmd(Cmd::Query(Box::new(move |e| {
            let _ = tx.send(f(e));
        })))?;
        rx.recv_timeout(QUERY_TIMEOUT)
            .map_err(|_| LightError::Stopped)
    }

    /// Where the client stands.
    pub fn status(&self) -> Status {
        self.shared.lock().status.clone()
    }

    /// Wait until `pred` holds for the status, at most `timeout`.
    pub fn wait_for(
        &self,
        what: &str,
        timeout: Duration,
        mut pred: impl FnMut(&Status) -> bool,
    ) -> Result<Status, LightError> {
        let end = Instant::now() + timeout;
        let mut g = self.shared.lock();
        loop {
            if pred(&g.status) {
                return Ok(g.status.clone());
            }
            if g.stopped {
                return Err(LightError::Stopped);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(LightError::Timeout(what.to_owned()));
            }
            g = self
                .shared
                .changed
                .wait_timeout(g, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Watch these locks (encoded `OutputLock`s) too.
    pub fn watch(&self, locks: Vec<Vec<u8>>) -> Result<(), LightError> {
        self.cmd(Cmd::Input(Input::Watch(locks)))
    }

    /// The active-chain hash at `height`.
    pub fn hash_at(&self, height: u32) -> Result<Option<BlockHash>, LightError> {
        self.query(move |e| e.hash_at(height))
    }

    /// The active-chain header at `height`.
    pub fn header_at(&self, height: u32) -> Result<Option<BlockHeader>, LightError> {
        self.query(move |e| e.header_at(height))
    }

    /// The height of a recent active-chain block.
    pub fn height_of(&self, hash: BlockHash) -> Result<Option<u32>, LightError> {
        self.query(move |e| e.height_of(&hash))
    }

    /// A recent active-chain block's height, header and chain work.
    pub fn header_info(
        &self,
        hash: BlockHash,
    ) -> Result<Option<(u32, BlockHeader, ltr_consensus::pow::U256)>, LightError> {
        self.query(move |e| e.header_info(&hash))
    }

    /// Whether `height`'s filter matched a watched lock.
    pub fn is_matched(&self, height: u32) -> Result<bool, LightError> {
        self.query(move |e| e.is_matched(height))
    }

    /// The verified block at `height`, fetched if need be, waiting at most `timeout`.
    pub fn block_at(&self, height: u32, timeout: Duration) -> Result<Arc<Block>, LightError> {
        let end = Instant::now() + timeout;
        self.cmd(Cmd::Input(Input::WantBlock(height)))?;
        loop {
            if let Some(b) = self.query(move |e| e.block(height))? {
                return Ok(b);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(LightError::Timeout(format!("block {height}")));
            }
            let g = self.shared.lock();
            drop(
                self.shared
                    .changed
                    .wait_timeout(g, left.min(Duration::from_millis(200)))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    /// The lowest height a re-check matched since the last call.
    pub fn take_late(&self) -> Result<Option<u32>, LightError> {
        self.query(Engine::take_late)
    }

    /// Whether a re-check of grown locks is pending.
    pub fn rechecking(&self) -> Result<bool, LightError> {
        self.query(|e| e.rechecking())
    }

    /// Send `tx` to peers; [`Light::broadcast_state`] follows it.
    pub fn broadcast(&self, tx: Transaction) -> Result<Wtxid, LightError> {
        let wtxid = tx.wtxid();
        self.cmd(Cmd::Input(Input::Broadcast(Box::new(tx))))?;
        Ok(wtxid)
    }

    /// A broadcast's progress.
    pub fn broadcast_state(&self, wtxid: &Wtxid) -> Result<Option<BroadcastState>, LightError> {
        let w = *wtxid;
        self.query(move |e| e.broadcast_state(&w))
    }

    /// Broadcast transactions not yet seen in a block.
    pub fn unmined(&self) -> Result<Vec<Transaction>, LightError> {
        self.query(|e| e.unmined())
    }

    /// Whether `addr` is banned.
    pub fn is_banned(&self, addr: &SocketAddr) -> Result<bool, LightError> {
        let a = *addr;
        self.query(move |e| e.is_banned(&a))
    }

    /// Disconnect everyone and stop the engine thread.
    pub fn shutdown(&self) {
        let _ = self.cmd(Cmd::Stop);
        let t = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(t) = t
            && t.join().is_err()
        {
            tracing::error!("the light client thread panicked");
        }
    }
}

impl Drop for Light {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The engine thread's state.
struct Runner {
    engine: Engine,
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    peers: HashMap<PeerId, PeerOut>,
    next_id: PeerId,
    start: Instant,
    cfg: LightConfig,
}

impl Runner {
    fn clock(&self) -> Clock {
        Clock {
            unix: unix_now(),
            ms: u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }

    fn run(mut self, rx: &Receiver<Cmd>) {
        let mut next_tick = Instant::now();
        loop {
            let wait = next_tick.saturating_duration_since(Instant::now());
            let input = match rx.recv_timeout(wait) {
                Err(RecvTimeoutError::Timeout) => {
                    next_tick = Instant::now() + TICK;
                    Input::Tick
                }
                Err(RecvTimeoutError::Disconnected) | Ok(Cmd::Stop) => break,
                Ok(Cmd::Input(i)) => {
                    if let Input::Disconnected { id } = i {
                        self.close_peer(id);
                    }
                    i
                }
                Ok(Cmd::Message { id, msg, len }) => {
                    if let Some(p) = self.peers.get(&id) {
                        p.inbound.taken(len);
                    }
                    Input::Message { id, msg }
                }
                Ok(Cmd::Connected {
                    id,
                    addr,
                    version,
                    writer,
                    inbound,
                }) => match self.start_writer(id, writer, inbound) {
                    Ok(out) => {
                        self.peers.insert(id, out);
                        Input::Connected { id, addr, version }
                    }
                    Err(e) => {
                        tracing::warn!(peer = id, error = %e, "could not start a writer");
                        Input::DialFailed { addr }
                    }
                },
                Ok(Cmd::Query(f)) => {
                    f(&mut self.engine);
                    self.shared.publish(self.engine.status(), false);
                    continue;
                }
            };
            self.process(input);
            // Timers run when due even while messages keep coming.
            if Instant::now() >= next_tick {
                next_tick = Instant::now() + TICK;
                self.process(Input::Tick);
            }
            self.shared.publish(self.engine.status(), false);
        }
        for (_, p) in self.peers.drain() {
            p.close();
        }
        self.shared.publish(self.engine.status(), true);
    }

    /// A thread writing what the engine sends `id`, from a bounded queue.
    fn start_writer(
        &self,
        id: PeerId,
        mut writer: Writer,
        inbound: Arc<Inbound>,
    ) -> std::io::Result<PeerOut> {
        let stream = writer.closer()?;
        let (queue, rx) = mpsc::sync_channel::<ltr_p2p::wire::Message>(MAX_OUTBOUND_MSGS);
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name(format!("ltr-light-write-{id}"))
            .spawn(move || {
                for msg in rx {
                    if let Err(e) = writer.send(&msg) {
                        tracing::debug!(peer = id, error = %e, "send failed");
                        writer.close();
                        let _ = tx.send(Cmd::Input(Input::Disconnected { id }));
                        return;
                    }
                }
                writer.close();
            })?;
        Ok(PeerOut {
            queue,
            stream,
            inbound,
        })
    }

    /// Close `id`'s connection, if open: its writer and reader end.
    fn close_peer(&mut self, id: PeerId) {
        if let Some(p) = self.peers.remove(&id) {
            p.close();
        }
    }

    fn process(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(i) = queue.pop_front() {
            let now = self.clock();
            for o in self.engine.handle(i, now) {
                match o {
                    Output::Send { id, msg } => {
                        let Some(p) = self.peers.get(&id) else {
                            continue;
                        };
                        match p.queue.try_send(msg) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => {
                                tracing::debug!(peer = id, "does not read what it is sent");
                                self.close_peer(id);
                                queue.push_back(Input::Disconnected { id });
                            }
                            Err(TrySendError::Disconnected(_)) => {
                                self.close_peer(id);
                                queue.push_back(Input::Disconnected { id });
                            }
                        }
                    }
                    Output::Disconnect { id, reason } => {
                        if self.peers.contains_key(&id) {
                            tracing::debug!(peer = id, %reason, "disconnecting");
                            self.close_peer(id);
                        }
                    }
                    Output::Dial(addr) => self.dial(addr, now),
                }
            }
        }
    }

    fn dial(&mut self, addr: SocketAddr, now: Clock) {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut nonce = [0u8; 8];
        if getrandom::fill(&mut nonce).is_err() {
            tracing::warn!("system randomness unavailable; not dialing");
            let _ = self.tx.send(Cmd::Input(Input::DialFailed { addr }));
            return;
        }
        let ours = self
            .engine
            .our_version(addr, u64::from_le_bytes(nonce), now);
        let tx = self.tx.clone();
        let network = self.cfg.network;
        let v2 = self.cfg.v2;
        let spawned = std::thread::Builder::new()
            .name(format!("ltr-light-peer-{id}"))
            .spawn(
                move || match conn::dial(addr, network, &ours, v2, DIAL_TIMEOUT) {
                    Err(e) => {
                        tracing::debug!(%addr, error = %e, "dial failed");
                        let _ = tx.send(Cmd::Input(Input::DialFailed { addr }));
                    }
                    Ok((mut reader, writer, version, transport)) => {
                        tracing::debug!(%addr, ?transport, "connected");
                        let inbound = Arc::new(Inbound::default());
                        if tx
                            .send(Cmd::Connected {
                                id,
                                addr,
                                version,
                                writer,
                                inbound: Arc::clone(&inbound),
                            })
                            .is_err()
                        {
                            return;
                        }
                        loop {
                            match reader.read() {
                                Ok(Some(msg)) => {
                                    // While this peer has enough waiting, nothing more is read
                                    // from it.
                                    while inbound.full() && !inbound.closed.load(Ordering::SeqCst) {
                                        std::thread::sleep(INBOUND_POLL);
                                    }
                                    if inbound.closed.load(Ordering::SeqCst) {
                                        return;
                                    }
                                    let len = reader.last_len();
                                    inbound.msgs.fetch_add(1, Ordering::SeqCst);
                                    inbound.bytes.fetch_add(len, Ordering::SeqCst);
                                    if tx.send(Cmd::Message { id, msg, len }).is_err() {
                                        return;
                                    }
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    tracing::debug!(peer = id, error = %e, "connection ended");
                                    let _ = tx.send(Cmd::Input(Input::Disconnected { id }));
                                    return;
                                }
                            }
                        }
                    }
                },
            );
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "could not start a connection thread");
            let _ = self.tx.send(Cmd::Input(Input::DialFailed { addr }));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::conn::Reader;
    use ltr_p2p::wire::{Message, PROTOCOL_VERSION, Version};
    use ltr_primitives::Network;
    use std::net::TcpListener;

    const NET: Network = Network::Regtest;
    /// No test here may take longer: a hang fails fast instead of holding the build lock.
    const DEADLINE: Duration = Duration::from_secs(60);

    fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        match rx.recv_timeout(DEADLINE) {
            Ok(v) => v,
            Err(RecvTimeoutError::Timeout) => panic!("timed out after {DEADLINE:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("the test body panicked"),
        }
    }

    #[test]
    fn a_peer_that_floods_and_never_reads_cannot_stall_the_engine() {
        within(|| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            // A node that completes the handshake, then sends pings as fast as it can and never
            // reads a byte.
            let node = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = Reader::new(stream.try_clone().unwrap(), NET, None);
                let mut writer = Writer::new(stream, NET, None);
                assert!(matches!(reader.read().unwrap(), Some(Message::Version(_))));
                let version = Version {
                    protocol: PROTOCOL_VERSION,
                    services: 1 | (1 << 6),
                    time: 1,
                    receiver: addr,
                    listen_port: 0,
                    nonce: 9,
                    user_agent: "/flood/".into(),
                    start_height: 0,
                    relay: true,
                };
                writer.send(&Message::Version(version)).unwrap();
                writer.send(&Message::Verack).unwrap();
                // About 50,000 a second: enough to fill any socket buffer in seconds, little
                // enough that an unbounded queue cannot eat the machine's memory in this test.
                let end = Instant::now() + Duration::from_secs(20);
                let mut n = 0u64;
                'flood: while Instant::now() < end {
                    for _ in 0..500 {
                        if writer.send(&Message::Ping(n)).is_err() {
                            break 'flood;
                        }
                        n += 1;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = LightConfig::new(NET, dir.path());
            cfg.connect = vec![addr];
            cfg.dns_seeds.clear();
            cfg.fixed_seeds.clear();
            cfg.v2 = false;
            let light = Light::start(cfg).unwrap();
            light
                .wait_for("the flooding peer", Duration::from_secs(10), |s| {
                    s.peers == 1
                })
                .unwrap();
            // For six seconds the engine answers every query within a second.
            let end = Instant::now() + Duration::from_secs(6);
            let mut worst = Duration::ZERO;
            while Instant::now() < end {
                let t = Instant::now();
                light
                    .query(|e| e.status().peers)
                    .expect("the engine answers");
                worst = worst.max(t.elapsed());
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(worst < Duration::from_secs(1), "a query waited {worst:?}");
            drop(light);
            node.join().unwrap();
        });
    }
}
