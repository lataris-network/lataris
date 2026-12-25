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
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_p2p::overlay::{Overlay, internal_net};
use ltr_p2p::socks5::Target;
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
        /// It proved the identity pinned for its address ([P2P-16]).
        authenticated: bool,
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
    /// Why nothing goes through the proxy ([`Light::proxy_error`]).
    proxy_error: Mutex<Option<String>>,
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

    /// After a dial through the proxy: `down` is why the proxy itself did not answer, `None` when it
    /// did (whatever became of the peer). Said in the log when it changes.
    fn note_proxy(&self, down: Option<String>) {
        let mut now = self
            .proxy_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match (&*now, &down) {
            (None, Some(e)) => {
                tracing::warn!(error = %e, "no connection until the proxy answers (none is made without it)");
            }
            (Some(_), None) => tracing::info!("the proxy answers again"),
            _ => {}
        }
        *now = down;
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
        let port = cfg.network.default_p2p_port();
        // Pinned seeds given by name: every address the name resolves to must prove the seed's
        // identity. They are looked up first, so their addresses are pinned before any is dialled.
        let pinned_names: Vec<(String, ltr_p2p::identity::Fingerprint)> = cfg
            .pinned
            .iter()
            .filter(|p| p.literal(port).is_none())
            .map(|p| (p.host.clone(), p.fingerprint))
            .collect();
        // Through a proxy no name is looked up on this device ([P2P-21]): the lookup would leave
        // outside the proxy and tell the resolver that this device runs a Lataris wallet.
        if cfg.proxy.is_some() && !(cfg.dns_seeds.is_empty() && pinned_names.is_empty()) {
            tracing::info!(
                "connections go through a proxy: no DNS seed or pinned seed name is looked up"
            );
        }
        if cfg.proxy.is_none()
            && cfg.connect.is_empty()
            && !(cfg.dns_seeds.is_empty() && pinned_names.is_empty())
        {
            let seeds = cfg.dns_seeds.clone();
            let resolver = cfg.resolver.clone();
            let tx = tx.clone();
            std::thread::Builder::new()
                .name("ltr-light-dns".into())
                .spawn(move || {
                    let mut looked_up: HashMap<String, Vec<SocketAddr>> = HashMap::new();
                    for (host, fp) in pinned_names {
                        let found = resolver.resolve(&host, port);
                        tracing::debug!(%host, found = found.len(), "pinned seed");
                        let pinned = found.iter().map(|a| (*a, fp)).collect();
                        if tx.send(Cmd::Input(Input::Pinned(pinned))).is_err() {
                            return;
                        }
                        looked_up.insert(host, found);
                    }
                    for host in seeds {
                        let found = looked_up
                            .remove(&host)
                            .unwrap_or_else(|| resolver.resolve(&host, port));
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
            names: cfg.onion_names(),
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

    /// With [`LightConfig::proxy`]: why the proxy did not answer at the last dial, `None` once it
    /// does (or without a proxy). While it is down the client has no way out: it connects to
    /// nobody, and never directly ([P2P-21]).
    pub fn proxy_error(&self) -> Option<String> {
        self.shared
            .proxy_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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

    /// The wallet needs every height from `start` on and none below ([`Input::ScanFrom`]).
    pub fn scan_from(&self, start: u32) -> Result<(), LightError> {
        self.cmd(Cmd::Input(Input::ScanFrom(start)))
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

    /// Send `tx` again, at once, to every connected peer; [`Light::broadcast_state`] follows it.
    pub fn rebroadcast(&self, tx: Transaction) -> Result<Wtxid, LightError> {
        let wtxid = tx.wtxid();
        self.cmd(Cmd::Input(Input::Rebroadcast(Box::new(tx))))?;
        Ok(wtxid)
    }

    /// This device's clock minus the network's, in seconds ([`Engine::clock_offset`]).
    pub fn clock_offset(&self) -> Result<Option<i64>, LightError> {
        self.query(|e| e.clock_offset())
    }

    /// Send `block` (a miner's), if it builds on the header tip, to every connected peer that has
    /// that tip, each followed by `getheaders` ([`Input::SubmitBlock`]): once a node takes it, its
    /// header comes back and the header tip moves to it. Returns how many peers it went to (0: the
    /// tip had moved, or no peer has shown it).
    pub fn submit_block(&self, block: Block) -> Result<usize, LightError> {
        let hash = block.hash();
        self.cmd(Cmd::Input(Input::SubmitBlock(Box::new(block))))?;
        // Commands run in the order sent: this reads what the engine did with it.
        Ok(self.query(move |e| e.submitted(&hash))?.unwrap_or(0))
    }

    /// What a block on top of the header tip must carry ([`crate::headers::NextBlock`]).
    pub fn next_block(&self) -> Result<crate::headers::NextBlock, LightError> {
        Ok(self.query(Engine::next_block)??)
    }

    /// The highest height a connected peer announced or has shown since.
    pub fn best_peer_height(&self) -> Result<Option<u32>, LightError> {
        self.query(|e| e.best_peer_height())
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

    /// The connected peers: address, network group, whether each proved a pinned identity.
    pub fn peers(&self) -> Result<Vec<crate::engine::PeerInfo>, LightError> {
        self.query(|e| e.peer_info())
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

/// How `addr` is reached ([P2P-21], [P2P-22]): through `proxy` if there is one (an onion
/// address by its name in `names`), directly otherwise; an onion address without a proxy, or
/// without a known name, not at all.
fn route(
    proxy: Option<SocketAddr>,
    names: &HashMap<IpAddr, Overlay>,
    addr: SocketAddr,
) -> conn::Route {
    match (internal_net(&addr.ip()), proxy) {
        (Some(_), Some(p)) => names.get(&addr.ip()).map_or(conn::Route::Unreachable, |o| {
            conn::Route::Proxy(p, Target::Host(o.name(), addr.port()))
        }),
        (Some(_), None) => conn::Route::Unreachable,
        (None, Some(p)) => conn::Route::Proxy(p, Target::Ip(addr)),
        (None, None) => conn::Route::Direct,
    }
}

/// The engine thread's state.
struct Runner {
    engine: Engine,
    /// The onion services it may dial, by internal address ([`LightConfig::onion_names`]).
    names: HashMap<IpAddr, Overlay>,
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
                    authenticated,
                    writer,
                    inbound,
                }) => match self.start_writer(id, writer, inbound) {
                    Ok(out) => {
                        self.peers.insert(id, out);
                        Input::Connected {
                            id,
                            addr,
                            version,
                            authenticated,
                        }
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
        let route = route(self.cfg.proxy, &self.names, addr);
        // A pinned seed's address must prove its identity ([P2P-16]).
        let pin = self.engine.pin_of(&addr);
        let shared = Arc::clone(&self.shared);
        let dialled = move || {
            let r = conn::dial_via(addr, &route, network, &ours, v2, pin.as_ref(), DIAL_TIMEOUT);
            if matches!(route, conn::Route::Proxy(..)) {
                shared.note_proxy(
                    r.as_ref()
                        .err()
                        .filter(|e| e.proxy_down())
                        .map(ToString::to_string),
                );
            }
            r
        };
        let spawned = std::thread::Builder::new()
            .name(format!("ltr-light-peer-{id}"))
            .spawn(
                move || match dialled() {
                    Err(e) => {
                        if e.proxy_down() {
                            // Said once, by `note_proxy`: the peer did nothing wrong.
                            tracing::debug!(%addr, error = %e, "dial failed");
                        } else if pin.is_some() {
                            tracing::warn!(%addr, error = %e, "a pinned seed did not prove its identity");
                        } else {
                            tracing::debug!(%addr, error = %e, "dial failed");
                        }
                        let _ = tx.send(Cmd::Input(Input::DialFailed { addr }));
                    }
                    Ok((mut reader, writer, version, transport)) => {
                        tracing::debug!(%addr, ?transport, pinned = pin.is_some(), "connected");
                        let inbound = Arc::new(Inbound::default());
                        if tx
                            .send(Cmd::Connected {
                                id,
                                addr,
                                version,
                                authenticated: pin.is_some(),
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

    #[test]
    fn every_route_goes_through_the_proxy_and_an_onion_only_by_its_name() {
        // covers: [P2P-21] [P2P-22]
        let o = Overlay::parse("duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion")
            .unwrap();
        let onion = SocketAddr::new(IpAddr::V6(o.internal_ip()), 47_333);
        let ip: SocketAddr = "198.51.100.7:47333".parse().unwrap();
        let proxy: SocketAddr = "127.0.0.1:9050".parse().unwrap();
        let names: HashMap<IpAddr, Overlay> = [(onion.ip(), o)].into();
        assert_eq!(route(None, &names, ip), conn::Route::Direct);
        assert_eq!(route(None, &names, onion), conn::Route::Unreachable);
        assert_eq!(
            route(Some(proxy), &names, ip),
            conn::Route::Proxy(proxy, Target::Ip(ip))
        );
        assert_eq!(
            route(Some(proxy), &names, onion),
            conn::Route::Proxy(proxy, Target::Host(o.name(), 47_333))
        );
        // An internal address with no known name is never sent anywhere.
        assert_eq!(
            route(Some(proxy), &HashMap::new(), onion),
            conn::Route::Unreachable
        );
        // The names come from `overlays` and the pinned onion seeds.
        let mut cfg = LightConfig::new(Network::Regtest, "/nonexistent");
        cfg.overlays = vec![o];
        assert_eq!(cfg.onion_names(), names);
        cfg.overlays.clear();
        cfg.pinned = vec![crate::pins::parse_entry(&o.name(), &"ab".repeat(32)).unwrap()];
        let pinned = cfg.onion_names();
        assert_eq!(pinned.get(&onion.ip()).map(Overlay::name), Some(o.name()));
    }

    // -----------------------------------------------------------------------------------------
    // Nothing leaves outside the proxy ([P2P-21], docs/LIGHT.md "Through Tor")
    // -----------------------------------------------------------------------------------------

    /// A CONNECT a stand-in proxy was sent: the target, and the username that came with it.
    type Asked = (String, Vec<u8>);

    /// A SOCKS5 stand-in in Tor's place: takes any username and password, notes each target, and
    /// refuses to connect to it, so that nothing at all leaves this test.
    fn stand_in() -> (SocketAddr, Arc<Mutex<Vec<Asked>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { return };
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || -> std::io::Result<()> {
                    let mut take = |n: usize| -> std::io::Result<Vec<u8>> {
                        let mut b = vec![0u8; n];
                        c.read_exact(&mut b)?;
                        Ok(b)
                    };
                    assert_eq!(take(3)?, [5, 1, 2], "username and password, nothing else");
                    let mut w = c.try_clone()?;
                    w.write_all(&[5, 2])?;
                    let mut take = |n: usize| -> std::io::Result<Vec<u8>> {
                        let mut b = vec![0u8; n];
                        c.read_exact(&mut b)?;
                        Ok(b)
                    };
                    let n = take(2)?[1];
                    let user = take(n.into())?;
                    let n = take(1)?[0];
                    take(n.into())?;
                    w.write_all(&[1, 0])?;
                    let host = match take(4)?[3] {
                        1 => std::net::Ipv4Addr::from(<[u8; 4]>::try_from(take(4)?).unwrap())
                            .to_string(),
                        3 => {
                            let n = take(1)?[0];
                            String::from_utf8(take(n.into())?).unwrap()
                        }
                        other => panic!("address type {other}"),
                    };
                    let port = u16::from_be_bytes(take(2)?.try_into().unwrap());
                    seen.lock().unwrap().push((format!("{host}:{port}"), user));
                    w.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0])
                });
            }
        });
        (addr, asked)
    }

    /// A peer that must never be reached directly: its address and the connections it got.
    fn trap() -> (SocketAddr, Arc<AtomicUsize>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(_) = c else { return };
                h.fetch_add(1, Ordering::SeqCst);
            }
        });
        (addr, hits)
    }

    /// Everything a light client may contact, each its own [`trap`], and the names it looks up.
    struct Outside {
        cfg: LightConfig,
        /// The traps by what they stand for.
        traps: Vec<(&'static str, SocketAddr, Arc<AtomicUsize>)>,
        lookups: Arc<Mutex<Vec<String>>>,
        /// The onion peer, as the proxy must be asked for it.
        onion: String,
        _dir: tempfile::TempDir,
    }

    impl Outside {
        /// With every kind of peer but the fixed seeds (`fixed` false), or with the fixed seeds and
        /// DNS seeds alone, which are used when there is nothing else.
        fn new(fixed: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = LightConfig::new(NET, dir.path());
            let mut traps = Vec::new();
            let mut set = |what| {
                let (addr, hits) = trap();
                traps.push((what, addr, hits));
                addr
            };
            let o =
                Overlay::parse("duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion")
                    .unwrap();
            cfg.dns_seeds = vec!["dns-seed.invalid".into()];
            if fixed {
                cfg.fixed_seeds = vec![set("fixed seed")];
            } else {
                cfg.addnode = vec![
                    set("addnode"),
                    SocketAddr::new(IpAddr::V6(o.internal_ip()), 47_333),
                ];
                cfg.overlays = vec![o];
                cfg.pinned = vec![
                    PinnedSeed::new(set("pinned address").to_string(), [7; 32]),
                    PinnedSeed::new("pinned-seed.invalid", [8; 32]),
                ];
            }
            // What the names would lead to, if they were looked up.
            let by_dns = set("address from DNS");
            let lookups = Arc::new(Mutex::new(Vec::new()));
            let l = Arc::clone(&lookups);
            cfg.resolver = ltr_p2p::seeds::Resolver::new(move |host, _| {
                l.lock().unwrap().push(host.to_owned());
                vec![by_dns]
            });
            Self {
                cfg,
                traps,
                lookups,
                onion: format!("{}:47333", o.name()),
                _dir: dir,
            }
        }

        fn untouched(&self) {
            for (what, addr, hits) in &self.traps {
                assert_eq!(
                    hits.load(Ordering::SeqCst),
                    0,
                    "{what} {addr}: a direct connection"
                );
            }
            assert_eq!(*self.lookups.lock().unwrap(), Vec::<String>::new());
        }
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn without_a_proxy_the_traps_are_reached_and_the_names_looked_up() {
        // The control of the two tests below: the same settings, without a proxy, do connect to the
        // traps and do look the names up.
        within(|| {
            for fixed in [false, true] {
                let out = Outside::new(fixed);
                let light = Light::start(out.cfg.clone()).unwrap();
                until("every trap reached", || {
                    out.traps
                        .iter()
                        // The fixed seeds and the addresses from DNS race: either may be first.
                        .filter(|t| !fixed || t.0 != "fixed seed")
                        .all(|t| t.2.load(Ordering::SeqCst) > 0)
                });
                let looked_up = out.lookups.lock().unwrap().clone();
                assert!(
                    looked_up.contains(&"dns-seed.invalid".to_owned()),
                    "{looked_up:?}"
                );
                assert_eq!(
                    looked_up.contains(&"pinned-seed.invalid".to_owned()),
                    !fixed
                );
                assert_eq!(light.proxy_error(), None);
            }
        });
    }

    #[test]
    fn with_a_proxy_no_connection_and_no_lookup_leaves_outside_it() {
        // covers: [P2P-21] [P2P-22]
        within(|| {
            for fixed in [false, true] {
                let mut out = Outside::new(fixed);
                let (proxy, asked) = stand_in();
                out.cfg.proxy = Some(proxy);
                let light = Light::start(out.cfg.clone()).unwrap();
                // Every peer it knows by address (not the one only DNS would give) and the onion
                // service, by its name, are asked of the proxy.
                let mut want: Vec<String> = out
                    .traps
                    .iter()
                    .filter(|t| t.0 != "address from DNS")
                    .map(|t| t.1.to_string())
                    .collect();
                if !fixed {
                    want.push(out.onion.clone());
                }
                until("every peer asked of the proxy", || {
                    let asked = asked.lock().unwrap();
                    want.iter().all(|w| asked.iter().any(|(t, _)| t == w))
                });
                // Time enough for anything else to go out.
                std::thread::sleep(Duration::from_secs(1));
                out.untouched();
                let asked = asked.lock().unwrap().clone();
                assert!(asked.iter().all(|(t, _)| want.contains(t)), "{asked:?}");
                // Each connection has credentials of its own: a Tor circuit of its own.
                let users: std::collections::HashSet<&Vec<u8>> =
                    asked.iter().map(|(_, u)| u).collect();
                assert_eq!(users.len(), asked.len(), "{asked:?}");
                // The proxy answers: that it reached nobody is not the proxy being down.
                assert_eq!(light.proxy_error(), None);
                assert_eq!(light.status().peers, 0);
            }
        });
    }

    #[test]
    fn a_proxy_that_is_off_is_an_error_and_never_a_direct_connection() {
        // covers: [P2P-21]
        within(|| {
            for fixed in [false, true] {
                let mut out = Outside::new(fixed);
                // Nothing listens at the port of a listener just closed.
                let off = TcpListener::bind("127.0.0.1:0")
                    .unwrap()
                    .local_addr()
                    .unwrap();
                out.cfg.proxy = Some(off);
                let light = Light::start(out.cfg.clone()).unwrap();
                until("the error", || light.proxy_error().is_some());
                let e = light.proxy_error().unwrap();
                assert!(
                    e.contains(&off.to_string()) && e.contains("SOCKS5 proxy"),
                    "{e}"
                );
                std::thread::sleep(Duration::from_secs(2));
                out.untouched();
                assert_eq!(light.status().peers, 0);
            }
        });
    }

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

    // -----------------------------------------------------------------------------------------
    // Pinned seeds ([P2P-16], docs/LIGHT.md "Who it trusts")
    // -----------------------------------------------------------------------------------------

    use crate::engine::Trust;
    use crate::pins::PinnedSeed;
    use ltr_p2p::identity::Identity;
    use ltr_p2p::transport::{HELLO_LEN, ResponderSecrets, respond};
    use std::io::{Read as _, Write as _};

    /// What a simulated node saw of the light client.
    #[derive(Debug, Default)]
    struct Saw {
        /// It was sent `authreq`.
        authreq: bool,
        /// The client finished the handshake (sent `verack`).
        verack: bool,
    }

    /// A node with identity `id` (none: answers every `authreq` empty) on `listener`, speaking
    /// v2 when `v2` (otherwise it closes on the v2 hello and speaks v1 on the next connection, as
    /// [P2P-14]'s v1-only node does), answering the handshake, `getheaders` (nothing past
    /// genesis) and `ping`, until the client hangs up or `stay` passes.
    fn identity_node(
        listener: TcpListener,
        id: Option<Identity>,
        v2: bool,
        stay: Duration,
    ) -> JoinHandle<Saw> {
        std::thread::spawn(move || {
            let mut saw = Saw::default();
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut hello = vec![0u8; HELLO_LEN];
            let session = if v2 {
                s.read_exact(&mut hello).unwrap();
                let (reply, session) =
                    respond(NET.magic(), &hello, &ResponderSecrets::random().unwrap()).unwrap();
                s.write_all(&reply).unwrap();
                Some(session)
            } else {
                // Close on the hello; a v1 client dials again.
                let _ = s.read(&mut hello);
                drop(s);
                listener.set_nonblocking(true).unwrap();
                let end = Instant::now() + Duration::from_secs(3);
                loop {
                    match listener.accept() {
                        Ok((again, _)) => {
                            again.set_nonblocking(false).unwrap();
                            s = again;
                            break;
                        }
                        Err(_) if Instant::now() < end => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        // No second connection: the client did not fall back to v1.
                        Err(_) => return saw,
                    }
                }
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                None
            };
            let sid = session.as_ref().map(|x| x.session_id);
            let (send, recv) = match session {
                Some(x) => (Some(x.send), Some(x.recv)),
                None => (None, None),
            };
            let mut reader = Reader::new(s.try_clone().unwrap(), NET, recv);
            let mut writer = Writer::new(s, NET, send);
            let end = Instant::now() + stay;
            while Instant::now() < end {
                let msg = match reader.read() {
                    Ok(Some(m)) => m,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                let answers = match msg {
                    Message::AuthReq(r) => {
                        saw.authreq = true;
                        let a = match (&id, sid) {
                            (Some(i), Some(sid)) => i.answer(&sid, &r),
                            _ => Vec::new(),
                        };
                        vec![Message::Auth(a)]
                    }
                    Message::Version(_) => vec![
                        Message::Version(Version {
                            protocol: PROTOCOL_VERSION,
                            services: 1,
                            time: unix_now(),
                            receiver: SocketAddr::from(([127, 0, 0, 1], 1)),
                            listen_port: 0,
                            nonce: 11,
                            user_agent: "/seed/".into(),
                            start_height: 0,
                            relay: true,
                        }),
                        Message::Verack,
                    ],
                    Message::Verack => {
                        saw.verack = true;
                        reader.handshake_done();
                        vec![]
                    }
                    Message::GetHeaders { .. } => vec![Message::Headers(vec![])],
                    Message::Ping(n) => vec![Message::Pong(n)],
                    _ => vec![],
                };
                for a in answers {
                    if writer.send(&a).is_err() {
                        return saw;
                    }
                }
            }
            saw
        })
    }

    /// A light client on regtest that connects to `addr` only, with `pinned` as its pins.
    fn light_to(dir: &std::path::Path, addr: SocketAddr, pinned: Vec<PinnedSeed>) -> Light {
        let mut cfg = LightConfig::new(NET, dir);
        cfg.connect = vec![addr];
        cfg.dns_seeds.clear();
        cfg.fixed_seeds.clear();
        cfg.pinned = pinned;
        Light::start(cfg).unwrap()
    }

    #[test]
    fn a_peer_answering_at_a_pinned_seed_s_address_with_another_identity_is_refused() {
        // covers: [P2P-16]
        within(|| {
            let seed = Identity::from_seed(&[1; 32]);
            let impostor = Identity::from_seed(&[2; 32]);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            // The impostor is a genuine node with a key of its own: it answers the request for the
            // seed's fingerprint empty, as [P2P-16] 2 says.
            let node = identity_node(listener, Some(impostor), true, Duration::from_secs(6));
            let dir = tempfile::tempdir().unwrap();
            let pin = PinnedSeed::new(addr.to_string(), *seed.fingerprint());
            let light = light_to(dir.path(), addr, vec![pin]);
            assert!(
                light
                    .wait_for("a peer", Duration::from_secs(5), |s| s.peers > 0)
                    .is_err(),
                "a peer without the pinned identity is never a peer"
            );
            let st = light.status();
            assert_eq!(st.trust, Trust::Unverified);
            drop(light);
            let saw = node.join().unwrap();
            assert!(
                saw.authreq,
                "the pinned seed was asked to prove its identity"
            );
            assert!(!saw.verack, "the handshake never finished");
        });
    }

    #[test]
    fn a_pinned_seed_that_proves_its_identity_is_an_authenticated_peer_and_backs_the_chain() {
        // covers: [P2P-16]
        within(|| {
            let seed = Identity::from_seed(&[1; 32]);
            let fp = *seed.fingerprint();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let node = identity_node(listener, Some(seed), true, Duration::from_secs(8));
            let dir = tempfile::tempdir().unwrap();
            let light = light_to(
                dir.path(),
                addr,
                vec![PinnedSeed::new(addr.to_string(), fp)],
            );
            // The seed shows genesis, the client's tip: the chain the client follows is the seed's.
            let st = light
                .wait_for("the seed backs the chain", Duration::from_secs(5), |s| {
                    s.trust == Trust::Verified
                })
                .unwrap();
            assert_eq!(st.verified_height, Some(0));
            let peers = light.peers().unwrap();
            assert_eq!(peers.len(), 1);
            assert!(peers[0].authenticated && peers[0].pinned, "{peers:?}");
            assert_eq!(peers[0].addr, addr);
            drop(light);
            let saw = node.join().unwrap();
            assert!(saw.authreq && saw.verack, "{saw:?}");
        });
    }

    #[test]
    fn without_a_pinned_seed_the_client_syncs_unverified() {
        // covers: [P2P-16]
        within(|| {
            // The same node, not pinned: an ordinary peer, used as before, that backs nothing.
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let node = identity_node(
                listener,
                Some(Identity::from_seed(&[1; 32])),
                true,
                Duration::from_secs(6),
            );
            let dir = tempfile::tempdir().unwrap();
            let light = light_to(dir.path(), addr, Vec::new());
            light
                .wait_for(
                    "a peer that has shown its tip",
                    Duration::from_secs(5),
                    |s| s.peers == 1,
                )
                .unwrap();
            // Give it time to answer getheaders: it shows genesis, and still backs nothing.
            std::thread::sleep(Duration::from_millis(500));
            let st = light.status();
            assert_eq!(st.trust, Trust::Unverified);
            assert_eq!(st.verified_height, None);
            let peers = light.peers().unwrap();
            assert!(!peers[0].authenticated && !peers[0].pinned, "{peers:?}");
            drop(light);
            let saw = node.join().unwrap();
            assert!(
                !saw.authreq,
                "an unpinned peer is not asked to prove anything"
            );
            assert!(saw.verack);
        });
    }

    #[test]
    fn a_pinned_seed_s_address_that_refuses_v2_gets_no_plaintext_connection() {
        // covers: [P2P-16], [P2P-14]
        within(|| {
            // A v1-only node at the pinned address (or someone cutting the hello to force v1):
            // the client does not dial it again on v1.
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let node = identity_node(listener, None, false, Duration::from_secs(4));
            let dir = tempfile::tempdir().unwrap();
            let fp = *Identity::from_seed(&[1; 32]).fingerprint();
            let light = light_to(
                dir.path(),
                addr,
                vec![PinnedSeed::new(addr.to_string(), fp)],
            );
            assert!(
                light
                    .wait_for("a peer", Duration::from_secs(4), |s| s.peers > 0)
                    .is_err()
            );
            assert_eq!(light.status().trust, Trust::Unverified);
            drop(light);
            let saw = node.join().unwrap();
            assert!(!saw.verack, "no v1 handshake");
        });
    }
}
