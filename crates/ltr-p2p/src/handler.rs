//! The message handler: one thread that owns every peer's state and talks to the node.
//!
//! Socket I/O runs on tokio ([`crate::io`]); everything it reads arrives here as an [`Event`],
//! one at a time, so peer state needs no locks.

mod cmpct;
mod filters;
mod relay;
mod sync;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use ltr_crypto::Hash256;
use ltr_node::{Node, NodeEvent};
use ltr_primitives::BlockHash;
use ltr_primitives::encode::DecodeError;
use tokio::net::TcpStream;
use tokio::runtime::Handle;

use crate::addrman::{AddrMan, Source, is_forwardable};
use crate::banlist::BanList;
use crate::identity;
use crate::io::{self, PeerId};
use crate::orphans::Orphans;
use crate::overlay::Overlay;
use crate::peer::{ConnKind, Held, Peer};
use crate::txrequests::TxRequests;
use crate::util::{BoundedSet, Rng};
use crate::wire::{
    Limits, MAX_ADDRS, MIN_PROTOCOL_VERSION, Message, PROTOCOL_VERSION, PeerAddr, SERVICE_NETWORK,
    SERVICE_NETWORK_LIMITED, TimedAddr, TimedAddr2, Version,
};
use crate::{AddNode, P2pConfig, PeerInfo};

/// How long a discouragement lasts ([P2P-10]).
pub const DISCOURAGE_SECS: u64 = 24 * 60 * 60;
/// Score at which a peer is disconnected and discouraged ([P2P-10]).
pub const BAN_SCORE: u32 = 100;
/// Score of a peer whose send queue overflowed ([P2P-10], [P2P-11]).
const SEND_OVERFLOW_SCORE: u32 = 20;

const PEERS_FILE: &str = "peers.dat";
const BANS_FILE: &str = "banlist.dat";
const TICK: Duration = Duration::from_millis(100);
const SAVE_EVERY: Duration = Duration::from_mins(15);

/// A closure run on the handler thread (control requests from RPC).
pub(crate) type Call = Box<dyn FnOnce(&mut Handler) + Send>;

/// The longest wait before a node without an outbound peer tries its seeds again, in waits before the
/// first time ([P2P-23]).
const SEED_WAIT_MOST: u32 = 10;
/// The address manager size below which a starting node asks its DNS seeds ([P2P-23]).
pub(crate) const BOOTSTRAP_BELOW: usize = 100;

/// The address group every peer arriving on the onion listener shares ([P2P-27]): Tor hides their
/// addresses, so they cannot be told apart by network.
pub(crate) const ONION_INBOUND_GROUP: [u8; 2] = [9, 4];

/// Everything the handler reacts to.
pub(crate) enum Event {
    /// A connection was accepted; `true` on the onion listener ([P2P-27]). The guard counts it
    /// until its socket is closed ([P2P-11]).
    Inbound(TcpStream, SocketAddr, bool, io::ConnGuard),
    /// An outbound connection attempt finished.
    Dialed {
        /// Where.
        addr: SocketAddr,
        /// Why.
        kind: ConnKind,
        /// The stream, or why not.
        result: std::io::Result<TcpStream>,
    },
    /// A frame arrived.
    Message {
        /// From.
        peer: PeerId,
        /// Its command.
        command: String,
        /// Its size on the wire.
        size: usize,
        /// The message, its payload undecoded after the handshake ([P2P-11]).
        frame: crate::wire::Frame,
    },
    /// A connection finished negotiating its transport ([P2P-14]).
    Transport {
        /// Which.
        peer: PeerId,
        /// v1 or v2.
        transport: io::Transport,
    },
    /// A connection ended.
    Closed {
        /// Which.
        peer: PeerId,
        /// Why.
        reason: String,
    },
    /// Something happened on the node.
    Node(NodeEvent),
    /// A control request.
    Call(Call),
    /// Stop.
    Shutdown,
}

/// The way an address is reached: what is reached the same way fails together when that way is
/// interrupted ([P2P-9]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Way {
    /// Directly, on this machine or its own network: heard from also while the internet is not.
    Local,
    /// Directly, across the internet.
    Direct,
    /// Through this proxy ([P2P-21], [P2P-22]).
    Proxy(SocketAddr),
}

/// Addresses the operator asked to stay connected to.
struct Added {
    addr: SocketAddr,
    next_try: Instant,
}

/// The handler's state.
#[allow(clippy::struct_excessive_bools)] // independent flags of the event loop, not a state machine
pub(crate) struct Handler {
    node: Arc<Node>,
    config: P2pConfig,
    rt: Handle,
    events_tx: Sender<Event>,
    magic: [u8; 4],
    dir: PathBuf,
    local_addr: Option<SocketAddr>,
    rng: Rng,
    peers: BTreeMap<PeerId, Peer>,
    next_id: PeerId,
    dialing: HashMap<SocketAddr, ConnKind>,
    added: Vec<Added>,
    /// [P2P-15]: addresses to dial first, from `anchors.dat`.
    anchors: Vec<SocketAddr>,
    /// This node's identity ([P2P-16]).
    identity: identity::Identity,
    addrman: AddrMan,
    bans: BanList,
    network_active: bool,
    // Sync and relay.
    blocks_in_flight: HashMap<BlockHash, PeerId>,
    txs_requested: TxRequests,
    recent_rejects: BoundedSet<Hash256>,
    orphans: Orphans,
    /// Compact blocks waiting for `blocktxn`, and the peer completing each ([P2P-17]).
    partial_blocks: HashMap<BlockHash, (PeerId, crate::cmpct::PartialBlock)>,
    tip_changed: bool,
    last_tx_flush: Instant,
    last_maintain: Instant,
    /// Run connection maintenance on the next tick regardless of `last_maintain`.
    maintain_now: bool,
    last_save: Instant,
    /// When the tip last changed, and whether a stale tip allowed one more full-relay outbound
    /// connection ([P2P-18] step 4).
    last_tip_change: Instant,
    stale_extra: bool,
    /// When the next feeler may be dialled ([P2P-18] step 3).
    next_feeler: Instant,
    /// When this node's own transactions are next announced again ([P2P-24]).
    next_rebroadcast: Instant,
    /// When the handler started, for the fixed seeds' delay ([P2P-23]).
    started: Instant,
    /// The DNS seeds were considered (looked up or skipped) ([P2P-23]).
    dns_seeded: bool,
    /// The fixed seeds were considered ([P2P-23]).
    fixed_seeded: bool,
    /// The DNS seeds are being looked up ([P2P-23]).
    dns_running: bool,
    /// Since when the node has no outbound peer, or tried its seeds without one, and how long it
    /// waits before it tries them again ([P2P-23]).
    alone_since: Option<Instant>,
    seed_wait: Duration,
    /// When a peer reached each way was last heard from, of the peers that have gone ([P2P-9]).
    heard: HashMap<Way, Instant>,
    /// This node's secret for header pre-sync commitments ([P2P-19]).
    presync_secret: crate::presync::Secret,
    /// What peers may make this node hash ([P2P-30]).
    pow_budget: crate::powbudget::PowBudget,
    /// Blocks of the filter index read for the filter header requests of all peers ([P2P-20]).
    filter_reads: crate::util::TokenBucket,
    /// The budgets were divided for an engine without its JIT ([`crate::powbudget::PowBudget::slow_engine`]).
    pow_slow_engine: bool,
    /// How often this node proves its identity to peers that ask ([P2P-16] 2).
    auth_budget: crate::authbudget::AuthBudget,
    total_sent: u64,
    total_recv: u64,
    /// The network's payload caps ([P2P-1]).
    limits: Limits,
    /// Inbound connections whose sockets are open, handled or not ([P2P-11]).
    live_inbound: Arc<AtomicUsize>,
    /// What all inbound peers together may have unprocessed ([P2P-11]).
    inbound_budget: Arc<io::RecvBudget>,
    /// The onion service published through Tor's control port and its port, while it is up
    /// ([P2P-31]).
    tor_onion: Option<(Overlay, u16)>,
    /// Tor's SOCKS port as its control port named it, for onion addresses when no proxy was
    /// given ([P2P-31]).
    tor_socks: Option<SocketAddr>,
    /// The proxies that did not answer at the last dial through them ([P2P-21]), each said once.
    proxies_down: HashSet<SocketAddr>,
}

/// Unix seconds.
fn unix() -> u64 {
    ltr_node::now()
}

/// Whether the failed connection `e` never left this computer, which has no way to the address's
/// network: trying again costs nothing and nobody notices.
fn never_left(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NetworkUnreachable | std::io::ErrorKind::NetworkDown
    )
}

/// `theirs - ours` in seconds, clamped to the `i64` range ([OPS-1]).
fn clock_difference(theirs: u64, ours: u64) -> i64 {
    if theirs >= ours {
        i64::try_from(theirs - ours).unwrap_or(i64::MAX)
    } else {
        i64::try_from(ours - theirs).map_or(i64::MIN, |d| -d)
    }
}

impl Handler {
    /// A handler for `node`, loading `peers.dat` and `banlist.dat` from the node's directory.
    #[allow(clippy::too_many_lines)] // loading the saved state, then plain field initialisation
    pub(crate) fn new(
        node: Arc<Node>,
        config: P2pConfig,
        rt: Handle,
        events_tx: Sender<Event>,
        local_addr: Option<SocketAddr>,
        identity: identity::Identity,
        live_inbound: Arc<AtomicUsize>,
    ) -> Self {
        let dir = node.dir().to_path_buf();
        let limits = Limits::for_network(node.network());
        let config_inbound_budget = config.inbound_recv_budget;
        let filter_reads_all = config.filter_reads_all;
        // [P2P-11]: every inbound socket the listener keeps open gets a floor of the budget.
        let inbound_sockets =
            Self::inbound_limit(&config).saturating_add(crate::INBOUND_ACCEPT_MARGIN);
        let now = Instant::now();
        // [P2P-19]: a random salt, and a random height offset from a second draw.
        let presync_secret = {
            let [a, b, c, d, ..] = crate::util::os_random();
            crate::presync::Secret::new(
                crate::util::os_random(),
                u32::from_le_bytes([a, b, c, d]),
                config.presync_period,
            )
        };
        // [P2P-28]: groups from the AS map, if one is loaded. The map is in force while
        // peers.dat is placed, so saved addresses go back to the slots they were saved in.
        let fresh = || {
            let mut am = AddrMan::new(crate::util::os_random());
            am.set_asmap(config.asmap.clone(), unix());
            am
        };
        let mut addrman = match std::fs::read(dir.join(PEERS_FILE)) {
            Ok(bytes) => AddrMan::deserialize_with(&bytes, unix(), config.asmap.clone())
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "peers.dat unreadable; starting with no addresses");
                    fresh()
                }),
            Err(_) => fresh(),
        };
        // [P2P-22]: the operator's overlay names, so their internal addresses can be dialled.
        for o in &config.overlays {
            addrman.register(*o);
        }
        let bans = match std::fs::read(dir.join(BANS_FILE)) {
            Ok(bytes) => BanList::deserialize(&bytes).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "banlist.dat unreadable; starting with no bans");
                BanList::default()
            }),
            Err(_) => BanList::default(),
        };
        // [P2P-15]: read once, then removed, so a crash never reuses stale anchors.
        let anchor_path = dir.join(crate::anchors::ANCHORS_FILE);
        let anchors = match std::fs::read(&anchor_path) {
            Ok(bytes) => {
                let _ = std::fs::remove_file(&anchor_path);
                crate::anchors::deserialize(&bytes).unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "anchors.dat unreadable; ignoring it");
                    Vec::new()
                })
            }
            Err(_) => Vec::new(),
        };
        let added = config
            .connect
            .iter()
            .chain(&config.addnode)
            .map(|a| Added {
                addr: *a,
                next_try: now,
            })
            .collect();
        tracing::info!(
            addresses = addrman.len(),
            bans = bans.len(),
            "p2p state loaded"
        );
        let seed_wait = config.timing.fixed_seeds_after;
        Self {
            magic: node.network().magic(),
            node,
            config,
            rt,
            events_tx,
            dir,
            local_addr,
            rng: Rng::new(),
            peers: BTreeMap::new(),
            next_id: 1,
            dialing: HashMap::new(),
            added,
            anchors,
            identity,
            addrman,
            bans,
            network_active: true,
            blocks_in_flight: HashMap::new(),
            txs_requested: TxRequests::default(),
            recent_rejects: BoundedSet::new(50_000),
            orphans: Orphans::default(),
            partial_blocks: HashMap::new(),
            tip_changed: true,
            last_tx_flush: now,
            last_maintain: now,
            maintain_now: true,
            last_save: now,
            last_tip_change: now,
            stale_extra: false,
            next_feeler: now,
            next_rebroadcast: now,
            started: now,
            dns_seeded: false,
            fixed_seeded: false,
            dns_running: false,
            alone_since: Some(now),
            seed_wait,
            heard: HashMap::new(),
            presync_secret,
            pow_budget: crate::powbudget::PowBudget::new(
                crate::powbudget::PowLimits::for_cores(
                    std::thread::available_parallelism().map_or(1, usize::from),
                ),
                now,
            ),
            filter_reads: crate::util::TokenBucket::new(
                filter_reads_all.0.saturating_mul(1_000),
                filter_reads_all.1,
                now,
            ),
            pow_slow_engine: false,
            auth_budget: crate::authbudget::AuthBudget::new(now),
            total_sent: 0,
            total_recv: 0,
            limits,
            live_inbound,
            inbound_budget: io::RecvBudget::new(config_inbound_budget, inbound_sockets),
            tor_onion: None,
            tor_socks: None,
            proxies_down: HashSet::new(),
        }
    }

    /// Run until [`Event::Shutdown`] or until every sender is gone.
    pub(crate) fn run(mut self, events: &Receiver<Event>) {
        loop {
            match events.recv_timeout(TICK) {
                Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(ev) => {
                    self.handle(ev);
                    // Drain what else is waiting before the periodic work.
                    while let Ok(ev) = events.try_recv() {
                        if matches!(ev, Event::Shutdown) {
                            self.stop();
                            return;
                        }
                        self.handle(ev);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.periodic();
        }
        self.stop();
    }

    fn stop(&mut self) {
        self.save_anchors();
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        for id in ids {
            if let Some(p) = self.peers.get_mut(&id) {
                p.drop_with("shutting down");
            }
        }
        self.reap();
        self.save();
        tracing::info!("p2p stopped");
    }

    /// [P2P-15]: the oldest block-relay-only peers that completed the handshake.
    fn save_anchors(&self) {
        if !self.config.connect.is_empty() {
            return;
        }
        let mut out: Vec<&Peer> = self
            .peers
            .values()
            .filter(|p| {
                p.kind == ConnKind::BlockRelay && p.handshake_done && p.disconnect.is_none()
            })
            .collect();
        out.sort_by_key(|p| p.connected_at);
        let addrs: Vec<SocketAddr> = out.iter().map(|p| p.addr).collect();
        if addrs.is_empty() {
            return;
        }
        let path = self.dir.join(crate::anchors::ANCHORS_FILE);
        match ltr_node::write_atomic(&path, &crate::anchors::serialize(&addrs)) {
            Ok(()) => tracing::info!(
                anchors = addrs.len().min(crate::anchors::MAX_ANCHORS),
                "anchors saved"
            ),
            Err(e) => tracing::warn!(error = %e, "could not save anchors.dat"),
        }
    }

    fn save(&mut self) {
        self.last_save = Instant::now();
        for (file, bytes) in [
            (PEERS_FILE, self.addrman.serialize()),
            (BANS_FILE, self.bans.serialize()),
        ] {
            if let Err(e) = ltr_node::write_atomic(&self.dir.join(file), &bytes) {
                tracing::warn!(error = %e, file, "could not save");
            }
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Inbound(stream, addr, onion, guard) => {
                self.on_inbound(stream, addr, onion, guard);
            }
            Event::Dialed { addr, kind, result } => {
                self.dialing.remove(&addr);
                match result {
                    Ok(stream) => {
                        self.note_proxy(&addr, None);
                        self.on_outbound(stream, addr, kind);
                    }
                    Err(e) => {
                        self.note_proxy(&addr, Some(&e));
                        tracing::debug!(%addr, error = %e, "connect failed");
                        // A proxy that is down says nothing about the address ([P2P-9]).
                        if kind.is_automatic_outbound() && !crate::socks5::proxy_down(&e) {
                            self.dial_failed(&addr, !never_left(&e));
                        }
                    }
                }
            }
            Event::Message {
                peer,
                command,
                size,
                frame,
            } => {
                self.total_recv = self.total_recv.saturating_add(size as u64);
                let now = Instant::now();
                let serve = self.config.serve_send_queue;
                if let Some(p) = self.peers.get_mut(&peer) {
                    p.bytes_recv = p.bytes_recv.saturating_add(size as u64);
                    p.last_recv = now;
                    // [P2P-11]: in order, and only while the peer is ready; otherwise it waits,
                    // still counted against what the peer may send.
                    let ready = p.held.is_empty() && p.ready(serve, now);
                    if ready && self.filter_turn(peer, &command, now) {
                        self.process_message(peer, &command, size, frame);
                    } else if let Some(p) = self.peers.get_mut(&peer) {
                        p.held.push_back(Held {
                            command,
                            size,
                            frame,
                        });
                    }
                }
            }
            Event::Transport { peer, transport } => {
                let Some(p) = self.peers.get_mut(&peer) else {
                    return;
                };
                tracing::debug!(peer, ?transport, "transport");
                p.transport = Some(transport);
                if let Some(fp) = p.pin {
                    match transport {
                        io::Transport::V2 { session_id } => {
                            p.send(&Message::AuthReq(identity::request_for(&session_id, &fp)));
                            self.send_version(peer);
                        }
                        io::Transport::V1 => p.drop_with("a pinned peer needs v2 ([P2P-16])"),
                    }
                }
            }
            Event::Closed { peer, reason } => {
                if let Some(p) = self.peers.get_mut(&peer) {
                    p.drop_with(reason);
                }
            }
            Event::Node(ev) => self.on_node_event(&ev),
            Event::Call(f) => f(self),
            Event::Shutdown => {}
        }
        self.reap();
    }

    /// Handle one message from `id` and release its bytes from the receive budget, unless the
    /// peer has requests waiting ([P2P-11]).
    fn process_message(
        &mut self,
        id: PeerId,
        command: &str,
        size: usize,
        frame: crate::wire::Frame,
    ) {
        // Decoded only now, one message at a time ([P2P-11]).
        self.on_message(id, command, frame.decode(command));
        if let Some(p) = self.peers.get_mut(&id) {
            if p.has_requests_waiting() {
                p.held_recv = p.held_recv.saturating_add(io::recv_cost(size));
            } else {
                p.io.consumed(size);
            }
        }
    }

    /// Process the messages peers sent while they were not ready, for those ready now
    /// ([P2P-11]).
    fn process_held(&mut self, now: Instant) {
        let serve = self.config.serve_send_queue;
        let waiting: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.held.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in waiting {
            while let Some(p) = self.peers.get_mut(&id) {
                if p.disconnect.is_some() || p.held.is_empty() || !p.ready(serve, now) {
                    break;
                }
                let Some(h) = p.held.pop_front() else { break };
                if !self.filter_turn(id, &h.command, now) {
                    if let Some(p) = self.peers.get_mut(&id) {
                        p.held.push_front(h);
                    }
                    break;
                }
                self.process_message(id, &h.command, h.size, h.frame);
            }
        }
    }

    /// Work done on every tick.
    fn periodic(&mut self) {
        let now = Instant::now();
        if self.tip_changed {
            self.tip_changed = false;
            self.on_tip_changed();
            self.end_stale_tip(now);
        }
        if now.duration_since(self.last_tx_flush) >= self.config.timing.tx_batch {
            self.last_tx_flush = now;
            self.flush_tx_announcements();
        }
        self.check_timeouts(now);
        self.check_tip_stalls(now);
        self.serve_pending_getdata();
        self.serve_pending_cfilters();
        self.process_held(now);
        if self.maintain_now || now.duration_since(self.last_maintain) >= Duration::from_secs(1) {
            self.maintain_now = false;
            self.last_maintain = now;
            self.check_stale_tip(now);
            if now >= self.next_rebroadcast {
                self.rebroadcast_own();
                let mean = self.config.timing.rebroadcast;
                let span = u64::try_from(mean.as_millis()).unwrap_or(u64::MAX).max(1);
                let jitter = self.rng.next_u64() % span;
                self.next_rebroadcast = now + mean / 2 + Duration::from_millis(jitter);
            }
            self.maintain_connections(now);
            self.retry_pow_deferred(now);
            if !self.pow_slow_engine
                && ltr_consensus::pow::engine().and_then(|e| e.fast_path_jit()) == Some(false)
            {
                self.pow_slow_engine = true;
                self.pow_budget.slow_engine(now);
                tracing::info!(
                    limits = ?self.pow_budget.limits(),
                    "proof of work verified with the interpreter: peers' hashing budgets divided by {}",
                    crate::powbudget::INTERPRETER_SLOWDOWN
                );
            }
            self.pow_budget.sweep(now);
            self.auth_budget.sweep(now);
            self.schedule_downloads();
            self.orphans.sweep(now, None);
            self.txs_requested.sweep(now, self.config.timing.tx_request);
            self.bans.sweep(unix());
        }
        if now.duration_since(self.last_save) >= SAVE_EVERY {
            self.save();
        }
        self.reap();
    }

    // ---- connections -------------------------------------------------------------------------

    fn inbound_count(&self) -> usize {
        self.peers
            .values()
            .filter(|p| p.kind == ConnKind::Inbound)
            .count()
    }

    /// The most inbound connections ([P2P-11]): the total less both kinds of outbound slot.
    pub(crate) fn inbound_limit(config: &P2pConfig) -> usize {
        config
            .max_connections
            .saturating_sub(config.max_outbound.saturating_add(config.max_block_relay))
    }

    fn on_inbound(
        &mut self,
        stream: TcpStream,
        addr: SocketAddr,
        onion: bool,
        guard: io::ConnGuard,
    ) {
        let ip = addr.ip();
        let limit = Self::inbound_limit(&self.config);
        // [P2P-11]: the peers' slots. Sockets still open count too, a departed peer's until its
        // connection is closed (this new one aside): past the limit and the accept margin no
        // eviction is tried, as the listener itself would have refused it.
        let others = self.inbound_count();
        let open = self.live_inbound.load(Ordering::SeqCst).saturating_sub(1);
        if !self.network_active {
            tracing::debug!(%addr, "inbound refused: network inactive");
        } else if !onion && self.bans.is_banned(ip, unix()) {
            // [P2P-27]: on the onion listener the address is the Tor daemon's, never a peer's.
            tracing::info!(%addr, "inbound refused: discouraged");
        } else if open >= limit.saturating_add(crate::INBOUND_ACCEPT_MARGIN)
            || (others >= limit && !self.evict_inbound())
        {
            tracing::info!(%addr, "inbound refused: connection limit");
        } else {
            let id = self.add_peer(stream, addr, ConnKind::Inbound, Some(guard));
            if let Some(p) = self.peers.get_mut(&id) {
                p.onion_inbound = onion;
            }
        }
    }

    /// The address group of a connected peer: the shared onion group for a peer on the onion
    /// listener ([P2P-27]), otherwise its address's ([P2P-9], [P2P-28]).
    fn peer_group(&self, p: &Peer) -> Vec<u8> {
        if p.onion_inbound {
            ONION_INBOUND_GROUP.to_vec()
        } else {
            self.addrman.group(&p.addr.ip())
        }
    }

    /// [P2P-29]: make room for a new inbound connection by disconnecting an inbound peer, if one
    /// is not protected. Returns whether one was.
    fn evict_inbound(&mut self) -> bool {
        let candidates: Vec<crate::evict::Candidate> = self
            .peers
            .values()
            .filter(|p| p.kind == ConnKind::Inbound && p.disconnect.is_none())
            .map(|p| {
                let group = self.peer_group(p);
                crate::evict::Candidate {
                    id: p.id,
                    keyed_group: self.addrman.keyed_group(&group),
                    group,
                    connected: p.connected_at,
                    min_ping: p.min_rtt,
                    last_tx: p.last_tx,
                    last_block: p.last_block,
                    disadvantaged: crate::evict::is_disadvantaged(&p.addr.ip(), p.onion_inbound),
                }
            })
            .collect();
        let Some(id) = crate::evict::select(candidates) else {
            return false;
        };
        if let Some(p) = self.peers.get_mut(&id) {
            tracing::info!(peer = id, addr = %p.addr, "evicted for a new inbound connection");
            p.drop_with("evicted for a new inbound connection ([P2P-29])");
        }
        true
    }

    fn on_outbound(&mut self, stream: TcpStream, addr: SocketAddr, kind: ConnKind) {
        if !self.network_active || self.bans.is_banned(addr.ip(), unix()) {
            return;
        }
        let id = self.add_peer(stream, addr, kind, None);
        // A pinned peer gets `authreq` first, once the transport is known ([P2P-16]).
        if let Some(fp) = self.config.pins.get(&addr).copied() {
            if let Some(p) = self.peers.get_mut(&id) {
                p.pin = Some(fp);
            }
        } else {
            self.send_version(id);
        }
    }

    fn add_peer(
        &mut self,
        stream: TcpStream,
        addr: SocketAddr,
        kind: ConnKind,
        guard: Option<io::ConnGuard>,
    ) -> PeerId {
        let id = self.next_id;
        self.next_id += 1;
        let how = match (self.config.v2_transport, kind) {
            (false, _) => io::Negotiate::V1,
            (true, ConnKind::Inbound) => io::Negotiate::Detect,
            (true, _) => io::Negotiate::Initiate {
                addr,
                fallback: (!self.config.pins.contains_key(&addr)).then(|| self.dial_route(addr)),
            },
        };
        let io = io::start(
            &self.rt,
            stream,
            id,
            io::ConnParams {
                magic: self.magic,
                how,
                handshake_timeout: self.config.timing.handshake,
                limits: self.limits,
                send_stall: self.config.timing.send_stall,
                shared_budget: (kind == ConnKind::Inbound)
                    .then(|| Arc::clone(&self.inbound_budget)),
                recv_stall: self.config.timing.recv_stall,
            },
            guard,
            self.events_tx.clone(),
        );
        let nonce = self.rng.next_u64();
        let mut p = Peer::new(
            id,
            addr,
            kind,
            io,
            self.magic,
            nonce,
            Instant::now(),
            unix(),
            self.config.max_send_queue.unwrap_or_else(|| {
                crate::peer::max_send_queue(self.config.serve_send_queue, self.limits)
            }),
            self.config.filter_reads,
        );
        p.next_ping = Instant::now() + self.config.timing.ping_interval;
        self.peers.insert(id, p);
        tracing::info!(peer = id, %addr, kind = kind.name(), "connected");
        id
    }

    /// The services this node offers: full blocks, or only recent ones once it prunes or has
    /// pruned ([P2P-25]); compact block filters when it serves them ([P2P-20]).
    pub(crate) fn local_services(&self) -> u64 {
        let limited = {
            let st = self.node.state();
            st.chain.is_pruning() || st.chain.has_pruned()
        };
        let blocks = if limited {
            SERVICE_NETWORK_LIMITED
        } else {
            SERVICE_NETWORK
        };
        let filters = if self.node.blockfilterindex().is_some() {
            crate::wire::SERVICE_FILTERS
        } else {
            0
        };
        blocks | filters
    }

    fn send_version(&mut self, id: PeerId) {
        let start_height = self.node.state().chain.height();
        let listen_port = if self.config.listen.is_some() {
            self.local_addr.map_or(0, |a| a.port())
        } else {
            0
        };
        let user_agent = self.config.user_agent.clone();
        let services = self.local_services();
        if let Some(p) = self.peers.get_mut(&id) {
            let relay = p.kind.relays();
            let v = Version {
                protocol: PROTOCOL_VERSION,
                services,
                time: unix(),
                receiver: p.addr,
                listen_port,
                nonce: p.local_nonce,
                user_agent,
                start_height,
                relay,
            };
            p.send(&Message::Version(v));
        }
    }

    /// Remove peers marked for disconnection and release what they held.
    fn reap(&mut self) {
        let gone: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.disconnect.is_some())
            .map(|(id, _)| *id)
            .collect();
        if gone.is_empty() {
            return;
        }
        for id in gone {
            let Some(mut p) = self.peers.remove(&id) else {
                continue;
            };
            // [P2P-10]: a send queue that overflowed although its replies wait counts against
            // the peer (never an onion peer's address, [P2P-27]).
            if p.send_overflow {
                p.score = p.score.saturating_add(SEND_OVERFLOW_SCORE);
                if p.score >= BAN_SCORE && !p.onion_inbound {
                    if self.behind_an_exit(&p) {
                        self.hold_off(p.addr);
                    } else {
                        self.bans
                            .discourage(p.addr.ip(), unix().saturating_add(DISCOURAGE_SECS));
                    }
                }
            }
            if p.kind != ConnKind::Inbound && p.handshake_done {
                if let Some(way) = self.way(&p.addr) {
                    let last = self.heard.entry(way).or_insert(p.last_recv);
                    *last = (*last).max(p.last_recv);
                }
            } else if p.kind.is_automatic_outbound() {
                self.dial_failed(&p.addr, true);
            }
            self.total_sent = self.total_sent.saturating_add(p.bytes_sent);
            tracing::info!(
                peer = id,
                addr = %p.addr,
                reason = p.disconnect.as_deref().unwrap_or(""),
                "disconnected"
            );
            for h in p.blocks_in_flight.keys() {
                self.blocks_in_flight.remove(h);
            }
            self.txs_requested.forget_peer(id);
            self.forget_partials_of(id);
            self.orphans.sweep(Instant::now(), Some(id));
            p.io.close();
        }
        // Blocks the departed peers were fetching can come from others.
        self.schedule_downloads();
    }

    /// Keep manual connections up and fill outbound slots from the address manager.
    fn maintain_connections(&mut self, now: Instant) {
        if !self.network_active {
            return;
        }
        let connected: HashSet<SocketAddr> = self
            .peers
            .values()
            .flat_map(|p| [Some(p.addr), p.listen_addr()])
            .flatten()
            .collect();
        // [P2P-16]: a pinned address is connected only through this node's own connection to it (pinned
        // outbound connections are the ones with a pin), which proves the peer's identity before anything
        // else. An inbound connection from the pinned peer's IP that claims its port proved nothing: it
        // may be anyone at that IP or on the path, and must not stop the pinned dial.
        let pinned_up: HashSet<SocketAddr> = self
            .peers
            .values()
            .filter(|p| p.pin.is_some())
            .map(|p| p.addr)
            .collect();
        let retry = self.config.timing.retry;
        let mut dials = Vec::new();
        for a in &mut self.added {
            let up = if self.config.pins.contains_key(&a.addr) {
                pinned_up.contains(&a.addr)
            } else {
                connected.contains(&a.addr)
            };
            if a.next_try <= now
                && !up
                && !self.dialing.contains_key(&a.addr)
                && crate::onlynet::allows(&self.config.onlynet, &a.addr)
            {
                a.next_try = now + retry;
                dials.push((a.addr, ConnKind::Manual));
            }
        }
        // `--connect` means only those.
        if self.config.connect.is_empty() {
            self.bootstrap(now);
            self.choose_automatic(now, &connected, &mut dials);
        }
        for (addr, kind) in dials {
            self.dialing.insert(addr, kind);
            self.dial(addr, kind);
        }
    }

    /// [P2P-23]: the first peers. The DNS seeds at start while the address manager knows fewer than
    /// [`BOOTSTRAP_BELOW`] addresses; the fixed seeds when there is still no outbound connection after
    /// a while; and both again, at growing intervals, for as long as there is none.
    fn bootstrap(&mut self, now: Instant) {
        let after = self.config.timing.fixed_seeds_after;
        if !self.dns_seeded {
            self.dns_seeded = true;
            if self.addrman.len() < BOOTSTRAP_BELOW {
                self.look_up_dns_seeds(true);
            }
        }
        let up = |kind: fn(ConnKind) -> bool| {
            self.peers
                .values()
                .any(|p| p.handshake_done && kind(p.kind))
        };
        let automatic = up(ConnKind::is_automatic_outbound);
        let outbound = up(|k| k != ConnKind::Inbound);
        let first = !self.fixed_seeded && now.duration_since(self.started) >= after;
        self.fixed_seeded |= first;
        let again = if outbound {
            self.alone_since = None;
            self.seed_wait = after;
            false
        } else {
            now.duration_since(*self.alone_since.get_or_insert(now)) >= self.seed_wait
        };
        if again {
            self.alone_since = Some(now);
            self.seed_wait = (self.seed_wait * 2).min(after * SEED_WAIT_MOST);
            self.look_up_dns_seeds(false);
        }
        if ((first && !automatic) || again) && !self.config.fixed_seeds.is_empty() {
            tracing::info!(
                count = self.config.fixed_seeds.len(),
                "no outbound peer: trying the fixed seeds"
            );
            let seeds = self.config.fixed_seeds.clone();
            // [P2P-10]: a seed may be discouraged for what another did in its place, through a proxy (an
            // earlier version noted that too) or on the way to it.
            for s in &seeds {
                if self.bans.forgive(s.ip()) {
                    tracing::info!(seed = %s, "the seed is no longer discouraged");
                }
            }
            self.add_seed_addresses(&seeds);
        }
    }

    /// [P2P-23]: look every DNS seed up, in the background, and add what is found; never with a proxy
    /// (the lookup would bypass it), which `say` mentions in the log.
    fn look_up_dns_seeds(&mut self, say: bool) {
        if self.config.dns_seeds.is_empty() || self.dns_running {
            return;
        }
        if self.config.proxy.is_some() {
            if say {
                tracing::info!("DNS seeds skipped: with --proxy no name is looked up outside it");
            }
            return;
        }
        if !crate::onlynet::dns_allowed(false, &self.config.onlynet) {
            if say {
                tracing::info!(
                    "DNS seeds skipped: --onlynet allows neither ipv4 nor ipv6 ([P2P-26])"
                );
            }
            return;
        }
        self.dns_running = true;
        let seeds = self.config.dns_seeds.clone();
        let resolver = self.config.dns_resolver.clone();
        let port = self.node.network().default_p2p_port();
        let tx = self.events_tx.clone();
        self.rt.spawn_blocking(move || {
            let found: Vec<SocketAddr> = seeds
                .iter()
                .flat_map(|s| resolver.resolve(s, port))
                .collect();
            tracing::info!(
                seeds = seeds.len(),
                addresses = found.len(),
                "DNS seeds looked up"
            );
            let _ = tx.send(Event::Call(Box::new(move |h: &mut Self| {
                h.dns_running = false;
                h.add_seed_addresses(&found);
            })));
        });
    }

    /// Seed addresses into the address manager, each as its own source ([P2P-23]); only those
    /// on networks `--onlynet` allows ([P2P-26]). A known one is worth another try, whatever its
    /// failures.
    fn add_seed_addresses(&mut self, addrs: &[SocketAddr]) {
        let now = unix();
        let added = addrs
            .iter()
            .filter(|a| crate::onlynet::allows(&self.config.onlynet, a))
            .filter(|a| self.addrman.add_seed(&own_entry(**a, now), now))
            .count();
        tracing::info!(added, "seed addresses added");
        self.maintain_now = true;
    }

    /// The SOCKS5 proxy outbound connections go through, if any.
    pub(crate) const fn proxy(&self) -> Option<SocketAddr> {
        self.config.proxy
    }

    /// The networks dialled ([P2P-26]).
    pub(crate) fn onlynet(&self) -> Vec<crate::onlynet::Reach> {
        self.config.onlynet.clone()
    }

    /// The loaded AS map's checksum ([P2P-28]).
    pub(crate) fn asmap_checksum(&self) -> Option<[u8; 32]> {
        self.addrman.asmap().map(crate::asmap::Asmap::checksum)
    }

    pub(crate) fn overlay_of(&self, addr: &SocketAddr) -> Option<Overlay> {
        self.addrman.overlay(&addr.ip())
    }

    pub(crate) fn register_overlay(&mut self, o: Overlay) {
        self.addrman.register(o);
    }

    /// The onion service Tor published for this node, or `None` once it is withdrawn ([P2P-31]).
    pub(crate) fn set_tor_onion(&mut self, onion: Option<(Overlay, u16)>) {
        self.tor_onion = onion;
    }

    /// Tor's SOCKS port, as its control port named it ([P2P-31]).
    pub(crate) fn set_tor_socks(&mut self, addr: SocketAddr) {
        self.tor_socks = Some(addr);
    }

    /// This node's own overlay addresses: `--externalip`'s, then the onion service published
    /// through Tor's control port while it is up ([P2P-22] 4, [P2P-31]).
    pub(crate) fn own_overlays(&self) -> Vec<(Overlay, u16)> {
        let mut own = self.config.external.clone();
        if let Some(t) = self.tor_onion
            && !own.contains(&t)
        {
            own.push(t);
        }
        own
    }

    /// The proxy for addresses of overlay network `net`, if any ([P2P-22] 4): the operator's,
    /// else Tor's SOCKS port as its control port named it ([P2P-31]).
    fn overlay_proxy(&self, net: crate::overlay::Net) -> Option<SocketAddr> {
        match net {
            crate::overlay::Net::Tor => self
                .config
                .onion_proxy
                .or(self.config.proxy)
                .or(self.tor_socks),
            crate::overlay::Net::I2p => self.config.i2p_proxy,
        }
    }

    /// Dial `addr` as a `kind` connection: an overlay address by name through its network's
    /// proxy, an IP through the proxy if one is set ([P2P-21], [P2P-22]).
    fn dial(&self, addr: SocketAddr, kind: ConnKind) {
        let route = self.dial_route(addr);
        let slow = !matches!(route, io::Route::Direct);
        io::dial(
            &self.rt,
            addr,
            kind,
            Duration::from_secs(if slow { 30 } else { 5 }),
            route,
            self.events_tx.clone(),
        );
    }

    /// [P2P-26]: the route of every outbound connection, the first dial and a v1 reconnect
    /// ([P2P-14]) alike; nothing outside --onlynet.
    fn dial_route(&self, addr: SocketAddr) -> io::Route {
        if crate::onlynet::allows(&self.config.onlynet, &addr) {
            self.route(addr)
        } else {
            tracing::debug!(%addr, "not dialled: its network is not in --onlynet");
            io::Route::Unreachable
        }
    }

    /// How `addr` is reached ([P2P-21], [P2P-22]).
    fn route(&self, addr: SocketAddr) -> io::Route {
        match crate::overlay::internal_net(&addr.ip()) {
            Some(net) => match (self.overlay_proxy(net), self.addrman.overlay(&addr.ip())) {
                (Some(p), Some(o)) => {
                    io::Route::Proxy(p, crate::socks5::Target::Host(o.name(), addr.port()))
                }
                _ => io::Route::Unreachable,
            },
            None => self.config.proxy.map_or(io::Route::Direct, |p| {
                io::Route::Proxy(p, crate::socks5::Target::Ip(addr))
            }),
        }
    }

    /// The way `addr` is reached; `None`: none.
    fn way(&self, addr: &SocketAddr) -> Option<Way> {
        let ip = addr.ip();
        match crate::overlay::internal_net(&ip) {
            Some(net) => self.overlay_proxy(net).map(Way::Proxy),
            None => Some(match self.config.proxy {
                Some(p) => Way::Proxy(p),
                None if ip.to_canonical().is_loopback()
                    || crate::addrman::is_local_or_reserved(&ip) =>
                {
                    Way::Local
                }
                None => Way::Direct,
            }),
        }
    }

    /// [P2P-9]: an automatic connection to `addr` failed, or ended before its handshake. It counts
    /// against the address only while another peer reached the same way is heard from: otherwise the
    /// failure may be this node's own network, or its proxy's, and says nothing. Either way the address
    /// waits before it is dialled again, unless nothing had `left` this computer.
    fn dial_failed(&mut self, addr: &SocketAddr, left: bool) {
        if left {
            self.addrman
                .wait(addr, Instant::now(), self.config.timing.redial);
        }
        let Some(way) = self.way(addr) else { return };
        let same = |w: Way| w == way || (way == Way::Local && w == Way::Direct);
        let heard = self
            .peers
            .values()
            .filter(|p| p.kind != ConnKind::Inbound && p.handshake_done)
            .filter(|p| self.way(&p.addr).is_some_and(same))
            .map(|p| p.last_recv)
            .chain(
                self.heard
                    .iter()
                    .filter(|(w, _)| same(**w))
                    .map(|(_, t)| *t),
            )
            .max();
        let now = Instant::now();
        // A peer that is there answers a ping in every interval ([P2P-3]).
        let recent = self.config.timing.ping_interval * 2;
        if let Some(heard) = heard.filter(|t| now.duration_since(*t) <= recent) {
            self.addrman.failed(addr, now, heard);
        }
    }

    /// After a dial of `addr` that went through a proxy: say in the log, once, that the proxy is
    /// down, and once that it answers again ([P2P-21]): every other result, a failure too, came after
    /// the proxy had answered as one. Every dial meanwhile fails with it; none is made around it.
    fn note_proxy(&mut self, addr: &SocketAddr, failed: Option<&std::io::Error>) {
        let io::Route::Proxy(proxy, _) = self.dial_route(*addr) else {
            return;
        };
        match failed.filter(|e| crate::socks5::proxy_down(e)) {
            Some(e) if self.proxies_down.insert(proxy) => {
                tracing::warn!(error = %e, "no outbound connection until the proxy answers (none is made without it)");
            }
            None if self.proxies_down.remove(&proxy) => {
                tracing::info!(%proxy, "the proxy answers again");
            }
            _ => {}
        }
    }

    /// Connections of `kind`, made or being dialled.
    fn count_kind(&self, kind: ConnKind) -> usize {
        self.peers.values().filter(|p| p.kind == kind).count()
            + self.dialing.values().filter(|k| **k == kind).count()
    }

    /// Automatic outbound connections ([P2P-9], [P2P-15], [P2P-18]): full-relay first, then
    /// block-relay-only (anchors before the address manager), and a feeler when it is time.
    fn choose_automatic(
        &mut self,
        now: Instant,
        connected: &HashSet<SocketAddr>,
        dials: &mut Vec<(SocketAddr, ConnKind)>,
    ) {
        let full_limit = self.config.max_outbound + usize::from(self.stale_extra);
        let full = self.count_kind(ConnKind::Outbound);
        let want_full = full_limit.saturating_sub(full);
        let mut want_block = self
            .config
            .max_block_relay
            .saturating_sub(self.count_kind(ConnKind::BlockRelay));
        let unix_now = unix();
        // [P2P-9]: one automatic outbound connection per address group, whatever its kind.
        let mut groups: HashSet<Vec<u8>> = self
            .peers
            .values()
            .filter(|p| p.kind.is_automatic_outbound())
            .map(|p| self.peer_group(p))
            .chain(self.dialing.keys().map(|a| self.addrman.group(&a.ip())))
            .collect();
        let only = self.config.onlynet.clone();
        // [P2P-15]: anchors first, as block-relay-only connections.
        while want_block > 0 && !self.anchors.is_empty() {
            let addr = self.anchors.remove(0);
            if connected.contains(&addr)
                || self.dialing.contains_key(&addr)
                || self.bans.is_banned(addr.ip(), unix_now)
                || !crate::onlynet::allows(&only, &addr)
                || !groups.insert(self.addrman.group(&addr.ip()))
            {
                continue;
            }
            tracing::info!(%addr, "connecting to anchor");
            dials.push((addr, ConnKind::BlockRelay));
            want_block -= 1;
        }
        // At most two new automatic connections a round.
        let mut kinds: Vec<ConnKind> = std::iter::repeat_n(ConnKind::Outbound, want_full)
            .chain(std::iter::repeat_n(ConnKind::BlockRelay, want_block))
            .take(2)
            .collect();
        // [P2P-18] step 3: a feeler, when every full-relay slot is filled.
        let feeler_due = now >= self.next_feeler;
        if feeler_due {
            self.next_feeler = now + self.feeler_delay();
            if self.config.max_outbound > 0
                && full >= self.config.max_outbound
                && self.count_kind(ConnKind::Feeler) == 0
            {
                kinds.push(ConnKind::Feeler);
            }
        }
        let onion_ok = self.overlay_proxy(crate::overlay::Net::Tor).is_some();
        let i2p_ok = self.overlay_proxy(crate::overlay::Net::I2p).is_some();
        for kind in kinds {
            let own = self.local_addr;
            let bans = &self.bans;
            let dialing = &self.dialing;
            let am = &self.addrman;
            let skip = |a: &SocketAddr| {
                let unreachable = match crate::overlay::internal_net(&a.ip()) {
                    Some(crate::overlay::Net::Tor) => !onion_ok,
                    Some(crate::overlay::Net::I2p) => !i2p_ok,
                    None => false,
                };
                unreachable
                    || !crate::onlynet::allows(&only, a)
                    || connected.contains(a)
                    || dialing.contains_key(a)
                    || bans.is_banned(a.ip(), unix_now)
                    || am.waits(a, now)
                    || own.is_some_and(|o| {
                        o.port() == a.port() && (o.ip() == a.ip() || a.ip().is_loopback())
                    })
                    || dials.iter().any(|(d, _)| d == a)
                    || groups.contains(&am.group(&a.ip()))
            };
            let picked = if kind == ConnKind::Feeler {
                self.addrman.select_new(&mut self.rng, unix_now, skip)
            } else {
                self.addrman.select(&mut self.rng, unix_now, skip)
            };
            let Some(addr) = picked else { continue };
            groups.insert(self.addrman.group(&addr.ip()));
            self.addrman.attempt(&addr, unix_now);
            if kind == ConnKind::Feeler {
                tracing::debug!(%addr, "feeler");
            }
            dials.push((addr, kind));
        }
    }

    /// The wait before the next feeler: exponentially distributed around `timing.feeler`, so
    /// it cannot be predicted ([P2P-18] step 3).
    #[allow(clippy::float_arithmetic)] // a random delay: neither consensus nor amounts
    fn feeler_delay(&mut self) -> Duration {
        // A uniform draw in (0, 1]; -ln of it is exponential with mean 1.
        let u = (f64::from(u32::try_from(self.rng.below(1 << 30)).unwrap_or(0)) + 1.0)
            / f64::from(1u32 << 30);
        self.config
            .timing
            .feeler
            .mul_f64(-u.ln())
            .min(self.config.timing.feeler * 10)
    }

    /// [P2P-18] step 4: has the tip been unchanged long enough, with nothing in flight, to
    /// warrant one more full-relay outbound connection?
    fn check_stale_tip(&mut self, now: Instant) {
        if self.stale_extra || !self.config.connect.is_empty() || self.config.max_outbound == 0 {
            return;
        }
        let limit = self.config.timing.stale_tip.unwrap_or_else(|| {
            Duration::from_secs(30 * self.node.state().chain.params().target_spacing)
        });
        if now.duration_since(self.last_tip_change) > limit && self.blocks_in_flight.is_empty() {
            tracing::info!(
                minutes = limit.as_secs() / 60,
                "the tip has not changed: one more outbound connection"
            );
            self.stale_extra = true;
            self.maintain_now = true;
        }
    }

    /// The tip changed: if a stale tip allowed an extra full-relay peer, let go of the one that
    /// least recently delivered a new tip ([P2P-18] step 4).
    fn end_stale_tip(&mut self, now: Instant) {
        self.last_tip_change = now;
        if !std::mem::take(&mut self.stale_extra) {
            return;
        }
        let full: Vec<&Peer> = self
            .peers
            .values()
            .filter(|p| p.kind == ConnKind::Outbound && p.disconnect.is_none())
            .collect();
        if full.len() <= self.config.max_outbound {
            return;
        }
        if let Some(id) = full
            .iter()
            .min_by_key(|p| (p.last_block, std::cmp::Reverse(p.connected_at)))
            .map(|p| p.id)
            && let Some(p) = self.peers.get_mut(&id)
        {
            tracing::info!(peer = id, addr = %p.addr, "tip moved: extra outbound connection closed");
            p.drop_with("the tip moved: the extra outbound connection is not needed");
        }
    }

    fn check_timeouts(&mut self, now: Instant) {
        let t = self.config.timing.clone();
        let mut pings = Vec::new();
        for p in self.peers.values_mut() {
            if !p.handshake_done {
                if now.duration_since(p.connected_at) > t.handshake {
                    p.drop_with("handshake timed out");
                }
                continue;
            }
            if now.duration_since(p.last_recv) > t.idle {
                p.drop_with("idle");
            }
            match p.ping_sent {
                Some((_, sent)) if now.duration_since(sent) > t.ping_timeout => {
                    p.drop_with("ping timed out");
                }
                None if now >= p.next_ping => pings.push(p.id),
                _ => {}
            }
            if p.blocks_in_flight
                .values()
                .any(|since| now.duration_since(*since) > t.block_stall)
            {
                p.drop_with("block download stalled");
            }
        }
        for id in pings {
            let nonce = self.rng.next_u64();
            if let Some(p) = self.peers.get_mut(&id) {
                p.ping_sent = Some((nonce, now));
                p.next_ping = now + t.ping_interval;
                p.send(&Message::Ping(nonce));
            }
        }
    }

    // ---- misbehaviour ------------------------------------------------------------------------

    /// Whether `p` may be the exit of a proxy instead of the peer whose IP address this node asked
    /// for ([P2P-10]): dialled through the proxy, and no pinned identity proved. An overlay's address
    /// is its peer's own key, so whoever answers there is the peer.
    fn behind_an_exit(&self, p: &Peer) -> bool {
        p.kind != ConnKind::Inbound
            && self.config.proxy.is_some()
            && crate::overlay::internal_net(&p.addr.ip()).is_none()
            && !p.authenticated
    }

    /// Do not dial `addr` again before the longest wait is over ([P2P-9]), automatic or manual.
    fn hold_off(&mut self, addr: SocketAddr) {
        let until = Instant::now() + self.config.timing.redial;
        self.addrman.hold_off(&addr, until);
        for a in self.added.iter_mut().filter(|a| a.addr == addr) {
            a.next_try = until;
        }
    }

    /// Add `score` to a peer's misbehaviour; at [`BAN_SCORE`] disconnect it and discourage its
    /// IP for a day, where the IP is known to be the peer's ([P2P-10]).
    fn misbehave(&mut self, id: PeerId, score: u32, why: &str) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.score = p.score.saturating_add(score);
        tracing::info!(peer = id, addr = %p.addr, score = p.score, added = score, why, "misbehaviour");
        if p.score < BAN_SCORE {
            return;
        }
        let addr = p.addr;
        if p.onion_inbound {
            // [P2P-27]: the address is the Tor daemon's; discouraging it would refuse every onion
            // peer and every local one. The peer is only disconnected.
            p.drop_with("misbehaviour (onion peer: disconnected, not discouraged)");
        } else if self.peers.get(&id).is_some_and(|p| self.behind_an_exit(p)) {
            // One exit could otherwise have any peer's address refused for a day, a seed's too.
            self.hold_off(addr);
            if let Some(p) = self.peers.get_mut(&id) {
                p.drop_with("misbehaviour (through a proxy: disconnected, not discouraged)");
            }
        } else {
            let ip = addr.ip();
            self.bans
                .discourage(ip, unix().saturating_add(DISCOURAGE_SECS));
            self.drop_ip(ip, "discouraged");
        }
    }

    /// Drop every peer the ban of `ip` covers (its /64 for IPv6, [P2P-10]).
    fn drop_ip(&mut self, ip: IpAddr, why: &str) {
        let key = crate::banlist::ban_key(ip);
        for p in self.peers.values_mut() {
            // [P2P-27]: a ban of the Tor daemon's address is not a ban of the onion peers.
            if !p.onion_inbound && crate::banlist::ban_key(p.addr.ip()) == key {
                p.drop_with(why);
            }
        }
    }

    // ---- messages ----------------------------------------------------------------------------

    fn on_message(
        &mut self,
        id: PeerId,
        command: &str,
        message: Result<Option<Message>, DecodeError>,
    ) {
        // Whatever it is, even a command this node ignores: only the first may be `authreq`.
        let first = self
            .peers
            .get_mut(&id)
            .is_some_and(|p| !std::mem::replace(&mut p.processed_any, true));
        let msg = match message {
            Ok(Some(m)) => m,
            // A known command the reader did not decode: it came before the peer's `verack`
            // ([P2P-2]).
            Ok(None)
                if crate::wire::payload_cap(command).is_some()
                    && self.peers.get(&id).is_some_and(|p| !p.handshake_done) =>
            {
                self.misbehave(id, 10, &format!("{command} before the handshake"));
                return;
            }
            Ok(None) => {
                tracing::debug!(peer = id, command, "unknown command ignored");
                return;
            }
            // [P2P-10]: before the handshake a message this node cannot decode means an
            // incompatible peer, which is disconnected without discouraging its IP for a day;
            // after it, a malformed message is misbehaviour.
            Err(e) if self.peers.get(&id).is_some_and(|p| !p.handshake_done) => {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.drop_with(format!("malformed {command} during the handshake: {e}"));
                }
                return;
            }
            Err(e) => {
                self.misbehave(id, 100, &format!("malformed {command}: {e}"));
                return;
            }
        };
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        if p.disconnect.is_some() {
            return;
        }
        let handshake_done = p.handshake_done;
        // Read before: a peer whose header missed is let go while its message is handled.
        let (ip, inbound) = (p.addr.ip(), p.kind == ConnKind::Inbound);
        let reference_before = ltr_consensus::pow::reference_hashes();
        self.dispatch(id, command, msg, handshake_done, first);
        // [P2P-30]: a header that missed its target cost a reference hash on top of the hash charged before it was
        // checked; the peer's group and direction pay for it now.
        let misses = ltr_consensus::pow::reference_hashes().saturating_sub(reference_before);
        if misses > 0 {
            let group = self.addrman.group(&ip);
            self.pow_budget
                .charge_misses(&group, inbound, misses, Instant::now());
        }
    }

    fn dispatch(
        &mut self,
        id: PeerId,
        command: &str,
        msg: Message,
        handshake_done: bool,
        first: bool,
    ) {
        match msg {
            Message::Version(v) => self.on_version(id, v),
            Message::Verack => self.on_verack(id),
            Message::AuthReq(r) => self.on_authreq(id, &r, first),
            Message::Auth(a) => self.on_auth(id, &a),
            Message::SendAddrV2 => {
                // Only during the handshake ([P2P-22] 2); later it is ignored.
                if !handshake_done && let Some(p) = self.peers.get_mut(&id) {
                    p.wants_addrv2 = true;
                }
            }
            _ if !handshake_done => {
                self.misbehave(id, 10, &format!("{command} before the handshake"));
            }
            Message::Ping(n) => {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.send(&Message::Pong(n));
                }
            }
            Message::Pong(n) => {
                if let Some(p) = self.peers.get_mut(&id)
                    && let Some((nonce, sent)) = p.ping_sent
                    && nonce == n
                {
                    let rtt = sent.elapsed();
                    p.last_rtt = Some(rtt);
                    p.min_rtt = Some(p.min_rtt.map_or(rtt, |m| m.min(rtt)));
                    p.ping_sent = None;
                }
            }
            Message::GetAddr => self.on_getaddr(id),
            Message::Addr(addrs) => {
                let list: Vec<_> = addrs.into_iter().map(|a| (a, None)).collect();
                self.on_addr(id, &list);
            }
            Message::AddrV2(addrs) => self.on_addrv2(id, &addrs),
            Message::Inv(inv) => self.on_inv(id, &inv),
            Message::GetData(inv) => self.on_getdata(id, inv),
            Message::NotFound(inv) => self.on_notfound(id, &inv),
            Message::GetHeaders { locator, stop } => self.on_getheaders(id, &locator, stop),
            Message::Headers(h) => self.on_headers(id, &h),
            Message::Block(b) => self.on_block(id, &b),
            Message::Tx(t) => self.on_tx(id, *t),
            Message::SendCmpct {
                high_bandwidth,
                version,
            } => self.on_sendcmpct(id, high_bandwidth, version),
            Message::CmpctBlock(cb) => self.on_cmpctblock(id, &cb),
            Message::GetBlockTxn(req) => self.on_getblocktxn(id, &req),
            Message::BlockTxn(resp) => self.on_blocktxn(id, *resp),
            Message::GetCFilters(r) => self.on_getcfilters(id, &r),
            Message::GetCFHeaders(r) => self.on_getcfheaders(id, &r),
            Message::GetCFCheckpt { filter_type, stop } => {
                self.on_getcfcheckpt(id, filter_type, stop);
            }
            // A full node asks for no filters; answers are ignored.
            Message::CFilter { .. } | Message::CFHeaders { .. } | Message::CFCheckpt { .. } => {}
        }
    }

    fn on_version(&mut self, id: PeerId, v: Version) {
        let self_connection = self
            .peers
            .values()
            .any(|o| o.kind != ConnKind::Inbound && o.local_nonce == v.nonce);
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if p.version.is_some() {
            self.misbehave(id, 10, "second version");
            return;
        }
        if p.pin.is_some() && !p.authenticated {
            p.drop_with("a pinned peer sent version without proving its identity ([P2P-16])");
            return;
        }
        if v.protocol < MIN_PROTOCOL_VERSION {
            p.drop_with(format!("protocol {} is too old", v.protocol));
            return;
        }
        if self_connection {
            p.drop_with("connected to self");
            return;
        }
        let inbound = p.kind == ConnKind::Inbound;
        if inbound && self.resolve_simultaneous_dial(id, &v) {
            return;
        }
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        tracing::debug!(peer = id, agent = %v.user_agent, height = v.start_height, "version");
        p.time_offset = Some(clock_difference(v.time, unix()));
        p.relay = v.relay;
        p.version = Some(v);
        if inbound {
            self.send_version(id);
        }
        if let Some(p) = self.peers.get_mut(&id) {
            // [P2P-22]: ask for addrnet, before verack.
            p.send(&Message::SendAddrV2);
            p.send(&Message::Verack);
            if p.got_verack {
                self.on_handshake(id);
            }
        }
    }

    /// [P2P-2] *Simultaneous dials*: `id` is inbound and sent `v`. If we are also dialing the same node,
    /// keep the connection whose dialer chose the larger nonce, unless one of them is a pinned dial
    /// ([P2P-16]), which is never closed this way. Returns whether `id` was closed.
    fn resolve_simultaneous_dial(&mut self, id: PeerId, v: &Version) -> bool {
        let Some(p) = self.peers.get(&id) else {
            return false;
        };
        if v.listen_port == 0 || p.onion_inbound {
            return false;
        }
        let theirs = SocketAddr::new(p.addr.ip(), v.listen_port);
        let pinned_in = p.proved_identity;
        let window = self.config.timing.handshake;
        let now = Instant::now();
        let Some((ours, our_nonce, young, pinned_out)) = self
            .peers
            .values()
            .find(|q| q.id != id && q.kind != ConnKind::Inbound && q.addr == theirs)
            .map(|q| {
                (
                    q.id,
                    q.local_nonce,
                    now.duration_since(q.connected_at) < window,
                    q.pin.is_some(),
                )
            })
        else {
            return false;
        };
        // A pinned dial is the connection that proves who the peer is, so it is never the one closed,
        // whatever the nonces (an attacker at the peer's IP or on the path could send the largest).
        // - Ours (we pinned the peer): the inbound one goes; it proved nothing, whoever sent it.
        // - The peer's (it asked us for the proof): neither goes here. The peer, having dialled us as
        //   a pinned peer, closes its side of the other connection by the rule above, so both ends keep
        //   the pinned one, as the nonce rule keeps both ends in agreement.
        // - Both (each pinned the other, or someone at the pinned peer's IP who asked for our proof):
        //   both stay; the inbound one never counts as the pinned peer ([`Self::maintain_connections`]).
        let (close_inbound, close_outbound) = if pinned_out || pinned_in {
            (pinned_out && !pinned_in, false)
        } else if young {
            (v.nonce <= our_nonce, v.nonce >= our_nonce)
        } else {
            (true, false)
        };
        tracing::debug!(
            peer = id,
            outbound = ours,
            close_inbound,
            close_outbound,
            "simultaneous dial"
        );
        if close_outbound && let Some(q) = self.peers.get_mut(&ours) {
            q.drop_with("duplicate connection (simultaneous dial)");
        }
        if close_inbound && let Some(p) = self.peers.get_mut(&id) {
            p.drop_with("duplicate connection (simultaneous dial)");
        }
        close_inbound
    }

    /// [P2P-16] 2: answer an authentication request, the `first` message of an inbound v2 connection
    /// (anywhere else it is a protocol violation, [P2P-16] 4).
    /// A proof is a signature made on this thread for anyone who knows the (public) fingerprint, so
    /// proofs are metered per network group and overall ([`crate::authbudget`]). Over the limit the
    /// connection is closed without an answer: the dialler takes that as a failed dial and tries again
    /// later. An empty `auth` would tell it that this is not the node it pinned.
    fn on_authreq(&mut self, id: PeerId, request: &[u8; 32], first: bool) {
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        let session = match p.transport {
            Some(io::Transport::V2 { session_id }) => Some(session_id),
            _ => None,
        };
        let Some(sid) = session.filter(|_| first && p.kind == ConnKind::Inbound) else {
            self.misbehave(id, 10, "unexpected authreq");
            return;
        };
        // A request for another fingerprint costs one hash and gets the empty answer at once.
        let asked = self.identity.is_asked(&sid, request);
        let group = self.peer_group(p);
        let allowed = !asked || self.auth_budget.take(&group, Instant::now());
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if !allowed {
            tracing::debug!(
                peer = id,
                "authreq over the answer budget: connection closed"
            );
            p.drop_with("authentication answers are over their limit; try again later ([P2P-16])");
            return;
        }
        let answer = self.identity.answer(&sid, request);
        p.proved_identity = !answer.is_empty();
        tracing::debug!(peer = id, proved = !answer.is_empty(), "authreq answered");
        p.send(&Message::Auth(answer));
    }

    /// [P2P-16] 3: check the answer of a pinned peer.
    fn on_auth(&mut self, id: PeerId, answer: &[u8]) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let (Some(fp), Some(io::Transport::V2 { session_id }), false) =
            (p.pin, p.transport, p.authenticated)
        else {
            self.misbehave(id, 10, "unrequested auth");
            return;
        };
        match identity::check_answer(&session_id, &fp, answer) {
            Ok(()) => {
                p.authenticated = true;
                tracing::info!(peer = id, addr = %p.addr, "pinned peer authenticated");
            }
            Err(e) => {
                tracing::warn!(peer = id, addr = %p.addr, error = %e, "pinned peer refused");
                p.drop_with(format!("authentication failed: {e}"));
            }
        }
    }

    fn on_verack(&mut self, id: PeerId) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if p.version.is_none() {
            self.misbehave(id, 10, "verack before version");
            return;
        }
        if p.got_verack {
            return;
        }
        p.got_verack = true;
        self.on_handshake(id);
    }

    fn on_handshake(&mut self, id: PeerId) {
        let now = unix();
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.handshake_done = true;
        let kind = p.kind;
        let addr = p.addr;
        let listen = p.listen_addr();
        // Recorded with the services the peer says it offers ([P2P-25]).
        let peer_services = p.version.as_ref().map_or(0, |v| v.services);
        tracing::info!(peer = id, %addr, kind = kind.name(), "handshake complete");
        // [P2P-18] step 3: a feeler has done its job.
        if kind == ConnKind::Feeler {
            self.addrman.good(&addr, now);
            p.drop_with("feeler done");
            return;
        }
        // [P2P-8]: the peer is reachable at its IP and the port it listens on.
        if kind == ConnKind::Outbound || kind == ConnKind::Manual {
            p.send(&Message::GetAddr);
        }
        if let Some(l) = listen {
            let t = TimedAddr {
                time: now,
                services: peer_services,
                addr: l,
            };
            if self.addrman.add(&t, &addr.ip(), now) {
                self.forward_addrs(id, &[t]);
            }
        }
        if kind != ConnKind::Inbound {
            self.addrman.good(&addr, now);
            // The first one after a time without any: the network is back ([P2P-9]).
            let alone = !self
                .peers
                .values()
                .any(|p| p.id != id && p.handshake_done && p.kind != ConnKind::Inbound);
            if alone {
                self.addrman.end_waits();
            }
        }
        // [P2P-22] 4: this node's own overlay addresses, to peers that read addrnet and reached
        // it over that overlay or from loopback; never to a clearnet peer, which would learn
        // which IP runs the onion service.
        let services = self.local_services();
        let own_names = self.own_overlays();
        if !own_names.is_empty()
            && let Some(p) = self.peers.get_mut(&id)
            && p.wants_addrv2
            && p.kind.relays()
        {
            let own: Vec<TimedAddr2> = own_names
                .iter()
                .filter(|(o, _)| crate::overlay::may_hear_own(o.net, &p.addr.ip(), p.onion_inbound))
                .map(|(o, port)| TimedAddr2 {
                    time: now,
                    services,
                    addr: PeerAddr::Overlay(*o, *port),
                })
                .collect();
            if !own.is_empty() {
                p.send(&Message::AddrV2(own));
            }
        }
        self.negotiate_cmpct(id);
        self.start_headers_sync(id);
    }

    fn on_getaddr(&mut self, id: PeerId) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        // [P2P-18]: no addresses on a block-relay-only connection.
        if !p.kind.relays() {
            return;
        }
        p.addr_relay = true;
        // [P2P-8]: once per connection, checked before the address manager is sampled.
        if p.getaddr_answered {
            return;
        }
        p.getaddr_answered = true;
        // Don't hand the peer its own address back.
        let own = p.listen_addr();
        let sample: Vec<TimedAddr> = self
            .addrman
            .sample(&mut self.rng, unix(), MAX_ADDRS)
            .into_iter()
            .filter(|a| Some(a.addr) != own)
            .collect();
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&addr_message(p.wants_addrv2, &sample, &self.addrman));
        }
    }

    fn on_addrv2(&mut self, id: PeerId, addrs: &[TimedAddr2]) {
        let list: Vec<(TimedAddr, Option<Overlay>)> = addrs
            .iter()
            .map(|a| match a.addr {
                PeerAddr::Ip(ip) => (
                    TimedAddr {
                        time: a.time,
                        services: a.services,
                        addr: ip,
                    },
                    None,
                ),
                PeerAddr::Overlay(o, port) => (
                    TimedAddr {
                        time: a.time,
                        services: a.services,
                        addr: SocketAddr::new(IpAddr::V6(o.internal_ip()), port),
                    },
                    Some(o),
                ),
            })
            .collect();
        self.on_addr(id, &list);
    }

    /// Addresses from `addr` or `addrnet`: each with its overlay name, if it is one ([P2P-8],
    /// [P2P-22]).
    fn on_addr(&mut self, id: PeerId, addrs: &[(TimedAddr, Option<Overlay>)]) {
        let now = unix();
        let instant = Instant::now();
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if !p.kind.relays() {
            return; // [P2P-18]
        }
        p.addr_relay = true;
        let ip = p.addr.ip();
        // [P2P-27]: an onion peer's IP is the Tor daemon's loopback address, not the peer's: its
        // addresses come from the shared onion group, never from a loopback source ([P2P-8]).
        let source = if p.onion_inbound {
            Source::Group(&ONION_INBOUND_GROUP)
        } else {
            Source::Ip(&ip)
        };
        let mut fresh = Vec::new();
        for (a, overlay) in addrs {
            if !p.addr_bucket.take(instant) {
                continue; // over the rate: ignored ([P2P-8])
            }
            if !source.accepts(&a.addr) {
                continue;
            }
            let added = match overlay {
                Some(o) => self.addrman.add_overlay_from(a, *o, source, now),
                // An IP message cannot claim an internal address.
                None if crate::overlay::internal_net(&a.addr.ip()).is_some() => false,
                // [P2P-8]: a private or reserved address only as the peer's own, or one the
                // operator named.
                None if crate::addrman::is_local_or_reserved(&a.addr.ip())
                    && (p.onion_inbound || a.addr.ip().to_canonical() != ip.to_canonical())
                    && !self.config.addnode.contains(&a.addr)
                    && !self.config.connect.contains(&a.addr) =>
                {
                    false
                }
                None => self.addrman.add_from(a, source, now),
            };
            if added && is_forwardable(addrs.len(), a.time, now) {
                fresh.push(*a);
            }
        }
        if !fresh.is_empty() {
            self.forward_addrs(id, &fresh);
        }
    }

    /// Pass newly learned addresses to up to 2 random other peers ([P2P-8]).
    fn forward_addrs(&mut self, from: PeerId, addrs: &[TimedAddr]) {
        let mut targets: Vec<PeerId> = self
            .peers
            .values()
            .filter(|p| p.handshake_done && p.addr_relay && p.id != from && p.disconnect.is_none())
            .map(|p| p.id)
            .collect();
        for i in (1..targets.len()).rev() {
            targets.swap(i, self.rng.below(i + 1));
        }
        for id in targets.into_iter().take(2) {
            if let Some(p) = self.peers.get_mut(&id) {
                let own = p.listen_addr();
                let list: Vec<TimedAddr> = addrs
                    .iter()
                    .filter(|a| Some(a.addr) != own)
                    .copied()
                    .collect();
                let msg = addr_message(p.wants_addrv2, &list, &self.addrman);
                if !matches!(&msg, Message::Addr(l) if l.is_empty())
                    && !matches!(&msg, Message::AddrV2(l) if l.is_empty())
                {
                    p.send(&msg);
                }
            }
        }
    }

    fn on_node_event(&mut self, ev: &NodeEvent) {
        match *ev {
            NodeEvent::BlockConnected { .. } => self.tip_changed = true,
            NodeEvent::BlockDisconnected { .. } => {
                self.tip_changed = true;
                self.forget_known_txs();
            }
            NodeEvent::TxAdded { wtxid, txid } => self.on_tx_added(txid, wtxid),
        }
    }

    // ---- control (RPC) -----------------------------------------------------------------------

    pub(crate) fn peer_info(&self) -> Vec<PeerInfo> {
        let now = Instant::now();
        let st = self.node.state();
        let height_of =
            |h: &Option<BlockHash>| h.as_ref().and_then(|h| st.chain.entry(h)).map(|e| e.height);
        self.peers
            .values()
            .map(|p| PeerInfo {
                id: p.id,
                addr: p.addr,
                name: self.addrman.overlay(&p.addr.ip()).map(|o| o.name()),
                network: if p.onion_inbound {
                    crate::onlynet::Reach::Onion.name()
                } else {
                    crate::onlynet::Reach::of(&p.addr).name()
                },
                mapped_as: if p.onion_inbound {
                    None
                } else {
                    self.addrman.mapped_as(&p.addr.ip())
                },
                kind: p.kind.name(),
                inbound: p.kind == ConnKind::Inbound,
                handshake_done: p.handshake_done,
                protocol: p.version.as_ref().map_or(0, |v| v.protocol),
                services: p.version.as_ref().map_or(0, |v| v.services),
                user_agent: p
                    .version
                    .as_ref()
                    .map_or_else(String::new, |v| v.user_agent.clone()),
                start_height: p.version.as_ref().map_or(0, |v| v.start_height),
                listen_addr: p.listen_addr(),
                synced_headers: height_of(&p.best_known),
                conn_time: p.connected_unix,
                last_recv_secs: now.duration_since(p.last_recv).as_secs(),
                bytes_sent: p.bytes_sent,
                bytes_recv: p.bytes_recv,
                ping: p.last_rtt,
                score: p.score,
                send_queue: p.io.send_queued(),
                held_bytes: p
                    .held
                    .iter()
                    .map(|h| h.frame.held_bytes().saturating_add(h.command.capacity()))
                    .sum(),
                blocks_in_flight: p.blocks_in_flight.len(),
                relay: p.relay,
                transport: match p.transport {
                    None => "",
                    Some(io::Transport::V1) => "v1",
                    Some(io::Transport::V2 { .. }) => "v2",
                },
                session_id: match p.transport {
                    Some(io::Transport::V2 { session_id }) => Some(session_id),
                    _ => None,
                },
                authenticated: p.authenticated,
                time_offset: p.time_offset,
            })
            .collect()
    }

    /// Addresses known, and of those tried ([P2P-9]).
    pub(crate) fn address_counts(&self) -> (usize, usize) {
        (self.addrman.len(), self.addrman.tried_count())
    }

    /// Addresses known and tried on each network ([`AddrMan::counts_by_net`]).
    pub(crate) fn address_networks(&self) -> [crate::addrman::NetAddrs; 4] {
        self.addrman.counts_by_net()
    }

    pub(crate) fn totals(&self) -> (u64, u64) {
        let sent: u64 = self.peers.values().map(|p| p.bytes_sent).sum();
        (self.total_sent.saturating_add(sent), self.total_recv)
    }

    pub(crate) const fn network_active(&self) -> bool {
        self.network_active
    }

    pub(crate) fn set_network_active(&mut self, active: bool) {
        self.network_active = active;
        if active {
            let now = Instant::now();
            for a in &mut self.added {
                a.next_try = now;
            }
            self.maintain_now = true;
        } else {
            for p in self.peers.values_mut() {
                p.drop_with("network disabled");
            }
        }
    }

    pub(crate) fn add_node(&mut self, addr: SocketAddr, cmd: AddNode) -> Result<(), String> {
        if cmd != AddNode::Remove && !crate::onlynet::allows(&self.config.onlynet, &addr) {
            return Err(format!(
                "{addr} is on network {}, which --onlynet leaves out ([P2P-26])",
                crate::onlynet::Reach::of(&addr)
            ));
        }
        match cmd {
            AddNode::Add => {
                if self.added.iter().any(|a| a.addr == addr) {
                    return Err(format!("{addr} was already added"));
                }
                self.added.push(Added {
                    addr,
                    next_try: Instant::now(),
                });
                self.maintain_now = true;
            }
            AddNode::Remove => {
                let before = self.added.len();
                self.added.retain(|a| a.addr != addr);
                if self.added.len() == before {
                    return Err(format!("{addr} was not added"));
                }
            }
            AddNode::OneTry => {
                if let std::collections::hash_map::Entry::Vacant(e) = self.dialing.entry(addr) {
                    e.insert(ConnKind::Manual);
                    self.dial(addr, ConnKind::Manual);
                }
            }
        }
        Ok(())
    }

    /// Each added address and whether it is connected. A pinned one is connected only once this node's
    /// own connection to it has proved the pinned identity ([P2P-16]).
    pub(crate) fn added_nodes(&self) -> Vec<(SocketAddr, bool)> {
        self.added
            .iter()
            .map(|a| {
                let pinned = self.config.pins.contains_key(&a.addr);
                let connected = self.peers.values().any(|p| {
                    if pinned {
                        p.pin.is_some() && p.addr == a.addr && p.authenticated
                    } else {
                        p.addr == a.addr || p.listen_addr() == Some(a.addr)
                    }
                });
                (a.addr, connected)
            })
            .collect()
    }

    /// Disconnect by peer id or address; false if no such peer.
    pub(crate) fn disconnect(&mut self, id: Option<PeerId>, addr: Option<SocketAddr>) -> bool {
        let mut found = false;
        for p in self.peers.values_mut() {
            if Some(p.id) == id
                || Some(p.addr) == addr
                || (addr.is_some() && p.listen_addr() == addr)
            {
                p.drop_with("disconnectnode");
                found = true;
            }
        }
        found
    }

    pub(crate) fn ban(&mut self, ip: IpAddr, until: u64) {
        self.bans.ban(ip, until);
        self.drop_ip(ip, "banned");
        self.save();
    }

    pub(crate) fn unban(&mut self, ip: IpAddr) -> bool {
        let r = self.bans.unban(ip);
        self.save();
        r
    }

    pub(crate) fn list_banned(&self) -> Vec<(IpAddr, u64)> {
        self.bans.list(unix())
    }

    pub(crate) fn clear_banned(&mut self) {
        self.bans.clear();
        self.save();
    }

    pub(crate) fn node_addresses(&mut self, count: usize) -> Vec<TimedAddr> {
        self.addrman.sample(&mut self.rng, unix(), count)
    }

    pub(crate) fn add_address(&mut self, addr: SocketAddr) -> bool {
        let now = unix();
        // Added by the operator: counts as coming from the address itself.
        self.addrman.add(&own_entry(addr, now), &addr.ip(), now)
    }
}

/// `addr` as this node itself knows it, from its operator or its seeds.
const fn own_entry(addr: SocketAddr, now: u64) -> TimedAddr {
    TimedAddr {
        time: now,
        services: SERVICE_NETWORK,
        addr,
    }
}

/// `addrs` (internal addresses for overlays) as the message a peer reads: `addrnet` with overlay
/// names if it asked for it, otherwise `addr` with the IP addresses only ([P2P-22] 2).
fn addr_message(wants_addrv2: bool, addrs: &[TimedAddr], addrman: &AddrMan) -> Message {
    if wants_addrv2 {
        Message::AddrV2(
            addrs
                .iter()
                .filter_map(|a| {
                    let addr = match crate::overlay::internal_net(&a.addr.ip()) {
                        None => PeerAddr::Ip(a.addr),
                        Some(_) => PeerAddr::Overlay(addrman.overlay(&a.addr.ip())?, a.addr.port()),
                    };
                    Some(TimedAddr2 {
                        time: a.time,
                        services: a.services,
                        addr,
                    })
                })
                .collect(),
        )
    } else {
        Message::Addr(
            addrs
                .iter()
                .filter(|a| crate::overlay::internal_net(&a.addr.ip()).is_none())
                .copied()
                .collect(),
        )
    }
}

#[cfg(test)]
mod clock_tests {
    use super::clock_difference;

    #[test]
    fn a_peer_clock_ahead_is_positive_and_behind_negative() {
        // covers: [OPS-1]
        assert_eq!(clock_difference(1_000, 1_000), 0);
        assert_eq!(clock_difference(4_600, 1_000), 3_600);
        assert_eq!(clock_difference(400, 1_000), -600);
        assert_eq!(clock_difference(u64::MAX, 0), i64::MAX);
        assert_eq!(clock_difference(0, u64::MAX), i64::MIN);
    }
}
