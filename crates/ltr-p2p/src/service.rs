//! The P2P service of a node (the `node` feature): connections, the message handler and the
//! control API.

use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use ltr_node::Node;
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;

use crate::wire::TimedAddr;
use crate::{asmap, identity, io, onlynet, overlay, peer, presync, seeds, torcontrol};

pub use crate::handler::{BAN_SCORE, DISCOURAGE_SECS};

/// Inbound sockets accepted beyond the inbound limit before more are closed at accept
/// ([P2P-11]): room for those waiting to evict a peer or to be refused.
pub const INBOUND_ACCEPT_MARGIN: usize = 16;

/// Run the message handler, `run`, so that a panic in it stops the whole node ([CHAIN-7]): the
/// node must not go on answering RPC with its P2P side dead. Storage failures (a panic inside
/// redb among them) already come back as errors the node stops on; this catches the rest.
fn run_contained(node: &Node, run: impl FnOnce()) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        let text = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".into());
        node.stop_on_fatal(format!(
            "the P2P message handler stopped on an internal error ({text}): shutting down"
        ));
    }
}
pub use crate::io::{PeerId, Transport};
pub use crate::peer::ConnKind;

use crate::handler::{Event, Handler};

/// Timers of SPEC §7. Tests shorten them; the defaults are the specified values.
#[derive(Clone, Debug)]
pub struct Timing {
    /// Handshake deadline ([P2P-2]).
    pub handshake: Duration,
    /// Ping interval ([P2P-3]).
    pub ping_interval: Duration,
    /// Pong deadline ([P2P-3]).
    pub ping_timeout: Duration,
    /// Longest silence ([P2P-3]).
    pub idle: Duration,
    /// Block delivery deadline ([P2P-5]).
    pub block_stall: Duration,
    /// How long a transaction request waits before another peer may be asked.
    pub tx_request: Duration,
    /// Transaction announcement batching ([P2P-7]).
    pub tx_batch: Duration,
    /// Retry interval for operator-added peers.
    pub retry: Duration,
    /// The longest wait before an address that keeps failing is dialled again ([P2P-9]).
    pub redial: Duration,
    /// Mean interval between feeler connections ([P2P-18]).
    pub feeler: Duration,
    /// How long an unchanged tip waits before one more outbound connection ([P2P-18]); `None`:
    /// 30 times the network's target spacing.
    pub stale_tip: Option<Duration>,
    /// How long a node without an outbound connection waits before it tries the fixed seeds
    /// ([P2P-23]).
    pub fixed_seeds_after: Duration,
    /// Mean interval between announcing this node's own unconfirmed transactions again
    /// ([P2P-24]); each wait is drawn from half to one and a half times it.
    pub rebroadcast: Duration,
    /// How long a peer may accept nothing this node sends before it is disconnected ([P2P-11]).
    pub send_stall: Duration,
    /// How long a peer may stay paused at its receive limit with none of its messages processed
    /// before it is disconnected ([P2P-11]).
    pub recv_stall: Duration,
    /// How long the block that extends the tip may be in flight from one peer before another
    /// peer that has it is asked ([P2P-5], [P2P-17]).
    pub tip_stall: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(30),
            ping_interval: Duration::from_secs(60),
            ping_timeout: Duration::from_secs(120),
            idle: Duration::from_mins(20),
            block_stall: Duration::from_secs(120),
            tx_request: Duration::from_secs(60),
            tx_batch: Duration::from_millis(250),
            retry: Duration::from_secs(2),
            redial: Duration::from_secs(60),
            feeler: Duration::from_secs(120),
            stale_tip: None,
            fixed_seeds_after: Duration::from_secs(60),
            rebroadcast: Duration::from_mins(10),
            send_stall: Duration::from_secs(60),
            recv_stall: Duration::from_secs(60),
            tip_stall: Duration::from_secs(10),
        }
    }
}

/// P2P settings.
#[derive(Clone, Debug)]
pub struct P2pConfig {
    /// Address to accept connections on (`None`: don't listen).
    pub listen: Option<SocketAddr>,
    /// Connect only to these (no automatic outbound connections).
    pub connect: Vec<SocketAddr>,
    /// Stay connected to these, as well as making automatic connections.
    pub addnode: Vec<SocketAddr>,
    /// Most connections in all ([P2P-11]).
    pub max_connections: usize,
    /// Most automatic full-relay outbound connections ([P2P-11]).
    pub max_outbound: usize,
    /// Most automatic block-relay-only outbound connections ([P2P-18]).
    pub max_block_relay: usize,
    /// Headers between pre-sync commitments ([P2P-19]): 600; tests lower it.
    pub presync_period: u32,
    /// Sent in `version`.
    pub user_agent: String,
    /// Timers.
    pub timing: Timing,
    /// Serve `getdata` only while the peer's send queue is below this ([P2P-11]: 8 MiB).
    pub serve_send_queue: usize,
    /// Blocks of the filter index a peer's `getcfheaders` and `getcfcheckpt` may read per second, and
    /// at once ([P2P-20]); past it, the peer's next messages wait.
    pub filter_reads: (u64, u64),
    /// The same for the requests of all peers together ([P2P-20]); past it a request waits, for ten seconds at most.
    pub filter_reads_all: (u64, u64),
    /// What all inbound peers together may have sent and not had processed ([P2P-11]: 64 MiB):
    /// each inbound connection is guaranteed an equal floor of it and may hold up to an eighth
    /// (at most 4 MiB) while it lasts.
    pub inbound_recv_budget: usize,
    /// The send queue at which a peer is dropped ([P2P-11]); `None`: `serve_send_queue` plus
    /// two blocks of the network's largest size.
    pub max_send_queue: Option<usize>,
    /// Offer and accept the encrypted transport ([P2P-12]–[P2P-14]); `false` speaks only v1.
    pub v2_transport: bool,
    /// Make every outbound connection through this SOCKS5 proxy, such as Tor's ([P2P-21]).
    pub proxy: Option<SocketAddr>,
    /// Reach onion addresses through this SOCKS5 proxy (default: `proxy`) ([P2P-22]).
    pub onion_proxy: Option<SocketAddr>,
    /// Reach I2P addresses through this SOCKS5 proxy ([P2P-22]).
    pub i2p_proxy: Option<SocketAddr>,
    /// Overlay names the operator gave (`--addnode`, `--connect`), known by their internal
    /// addresses in `addnode` and `connect` ([P2P-22]).
    pub overlays: Vec<overlay::Overlay>,
    /// This node's own onion or I2P addresses, advertised to peers ([P2P-22]).
    pub external: Vec<(overlay::Overlay, u16)>,
    /// Peers that must prove an identity ([P2P-16]): address → fingerprint. Needs v2.
    pub pins: std::collections::HashMap<SocketAddr, identity::Fingerprint>,
    /// Host names to look up for peer addresses when the address manager knows few
    /// ([P2P-23]); never looked up when `proxy` is set. `latarisd` fills in the network's.
    pub dns_seeds: Vec<String>,
    /// How `dns_seeds` are looked up: the system resolver by default.
    pub dns_resolver: seeds::Resolver,
    /// Addresses tried when there is still no outbound connection after
    /// [`Timing::fixed_seeds_after`] ([P2P-23]). `latarisd` fills in the network's.
    pub fixed_seeds: Vec<SocketAddr>,
    /// Dial only on these networks (`--onlynet`, [P2P-26]); empty: every network.
    pub onlynet: Vec<onlynet::Reach>,
    /// A second, loopback-only listener for the node's onion service: peers arriving on it are
    /// onion peers ([P2P-27]).
    pub onion_listen: Option<SocketAddr>,
    /// The AS map address groups come from (`--asmap`, [P2P-28]).
    pub asmap: Option<Arc<asmap::Asmap>>,
}

impl P2pConfig {
    /// Add onion seeds ([P2P-23], [`seeds::onion_seeds`]) when this node can reach onion
    /// addresses (a proxy for them, and an `--onlynet` that does not leave them out): their names
    /// become known ([P2P-22]) and their addresses join the fixed seeds, dialled by name through
    /// the proxy. Otherwise nothing changes.
    pub fn add_onion_seeds(&mut self, seeds: &[(overlay::Overlay, u16)]) {
        let reachable = self.onion_proxy.or(self.proxy).is_some()
            && (self.onlynet.is_empty() || self.onlynet.contains(&onlynet::Reach::Onion));
        if !reachable {
            return;
        }
        for (o, port) in seeds {
            if o.net != overlay::Net::Tor {
                continue;
            }
            if !self.overlays.contains(o) {
                self.overlays.push(*o);
            }
            let a = SocketAddr::new(IpAddr::V6(o.internal_ip()), *port);
            if !self.fixed_seeds.contains(&a) {
                self.fixed_seeds.push(a);
            }
        }
    }

    /// Settings that cannot work together ([P2P-26], [P2P-27]), as a message for the operator.
    pub fn check(&self) -> Result<(), String> {
        use onlynet::Reach;
        let onion_proxy = self.onion_proxy.or(self.proxy).is_some();
        if self.onlynet.contains(&Reach::Onion) && !onion_proxy {
            return Err(
                "--onlynet=onion needs a proxy for onion addresses (--onion or --proxy)".into(),
            );
        }
        if self.onlynet.contains(&Reach::I2p) && self.i2p_proxy.is_none() {
            return Err("--onlynet=i2p needs --i2pproxy".into());
        }
        for (flag, list) in [("--connect", &self.connect), ("--addnode", &self.addnode)] {
            if let Some(a) = list.iter().find(|a| !onlynet::allows(&self.onlynet, a)) {
                return Err(format!(
                    "{flag} {a} is on network {}, which --onlynet leaves out",
                    Reach::of(a)
                ));
            }
        }
        if let Some(a) = self.onion_listen
            && !a.ip().is_loopback()
        {
            return Err(format!(
                "the onion listener {a} must be on a loopback address: every peer arriving on it \
                 is taken for an onion peer, and is never banned by IP ([P2P-27])"
            ));
        }
        Ok(())
    }
}

impl Default for P2pConfig {
    fn default() -> Self {
        Self {
            listen: None,
            connect: Vec::new(),
            addnode: Vec::new(),
            max_connections: 125,
            max_outbound: 8,
            max_block_relay: 2,
            presync_period: presync::COMMITMENT_PERIOD,
            user_agent: concat!("/lataris:", env!("CARGO_PKG_VERSION"), "/").into(),
            timing: Timing::default(),
            serve_send_queue: peer::SERVE_SEND_QUEUE,
            filter_reads: (5_000, 50_000),
            filter_reads_all: (20_000, 200_000),
            inbound_recv_budget: io::INBOUND_RECV_BUDGET,
            max_send_queue: None,
            v2_transport: true,
            proxy: None,
            onion_proxy: None,
            i2p_proxy: None,
            overlays: Vec::new(),
            external: Vec::new(),
            pins: std::collections::HashMap::new(),
            dns_seeds: Vec::new(),
            dns_resolver: seeds::Resolver::default(),
            fixed_seeds: Vec::new(),
            onlynet: Vec::new(),
            onion_listen: None,
            asmap: None,
        }
    }
}

/// `addnode` commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddNode {
    /// Keep connected.
    Add,
    /// Stop keeping connected.
    Remove,
    /// Connect once.
    OneTry,
}

/// One peer, for `getpeerinfo`.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // independent facts about a peer, as `getpeerinfo` reports them
pub struct PeerInfo {
    /// Peer id.
    pub id: PeerId,
    /// Remote address of the connection (an internal address for an onion or I2P peer).
    pub addr: SocketAddr,
    /// The onion or I2P name behind `addr`, if it is one ([P2P-22]).
    pub name: Option<String>,
    /// `ipv4`, `ipv6`, `onion` or `i2p` ([P2P-26]); `onion` for every peer that arrived on the
    /// onion listener ([P2P-27]).
    pub network: &'static str,
    /// The AS number of `addr` under the loaded AS map ([P2P-28]).
    pub mapped_as: Option<u32>,
    /// `inbound`, `outbound` or `manual`.
    pub kind: &'static str,
    /// The peer connected to us.
    pub inbound: bool,
    /// `version` and `verack` exchanged.
    pub handshake_done: bool,
    /// Their protocol version.
    pub protocol: u32,
    /// Their service bits.
    pub services: u64,
    /// Their user agent.
    pub user_agent: String,
    /// Their height when connecting.
    pub start_height: u32,
    /// Where they accept connections, if they do.
    pub listen_addr: Option<SocketAddr>,
    /// Height of the best header they are known to have.
    pub synced_headers: Option<u32>,
    /// Connected since (Unix seconds).
    pub conn_time: u64,
    /// Seconds since they last sent anything.
    pub last_recv_secs: u64,
    /// Bytes sent to them.
    pub bytes_sent: u64,
    /// Bytes received from them.
    pub bytes_recv: u64,
    /// Last ping round trip.
    pub ping: Option<Duration>,
    /// Misbehaviour score ([P2P-10]).
    pub score: u32,
    /// Bytes queued for the peer and not yet written ([P2P-11]).
    pub send_queue: usize,
    /// Bytes of its messages held until it is ready for them ([P2P-11]).
    pub held_bytes: usize,
    /// Blocks requested from them and not yet received.
    pub blocks_in_flight: usize,
    /// They want transaction announcements.
    pub relay: bool,
    /// `v1` or `v2` ([P2P-14]); empty while the connection is still negotiating.
    pub transport: &'static str,
    /// The v2 session id ([P2P-12]): equal at both ends unless someone is in the middle.
    pub session_id: Option<[u8; 32]>,
    /// The peer proved the pinned identity ([P2P-16]).
    pub authenticated: bool,
    /// The peer's clock minus this node's, in seconds, from the time in its `version` ([OPS-1]);
    /// `None` before the `version` arrives.
    pub time_offset: Option<i64>,
}

/// Network summary, for `getnetworkinfo`.
#[derive(Clone, Debug)]
pub struct NetworkInfo {
    /// Where we listen.
    pub local_addr: Option<SocketAddr>,
    /// Connections in all.
    pub connections: usize,
    /// Inbound connections.
    pub inbound: usize,
    /// Outbound and manual connections.
    pub outbound: usize,
    /// Addresses in the address manager ([P2P-9]).
    pub known_addresses: usize,
    /// Of those, addresses in the *tried* table.
    pub tried_addresses: usize,
    /// The same counts for each network (IPv4, IPv6, Tor, I2P, in that order): rows that add up to
    /// `known_addresses` and `tried_addresses`. Counts only, never the addresses.
    pub address_networks: [crate::addrman::NetAddrs; 4],
    /// Networking enabled.
    pub active: bool,
    /// Bytes sent in all.
    pub bytes_sent: u64,
    /// Bytes received in all.
    pub bytes_recv: u64,
    /// Our user agent.
    pub user_agent: String,
    /// This node's identity fingerprint ([P2P-16]).
    pub fingerprint: identity::Fingerprint,
    /// The SOCKS5 proxy outbound connections go through ([P2P-21]).
    pub proxy: Option<SocketAddr>,
    /// The networks dialled (`--onlynet`, [P2P-26]); empty: all.
    pub onlynet: Vec<onlynet::Reach>,
    /// Where onion peers arrive ([P2P-27]).
    pub onion_local_addr: Option<SocketAddr>,
    /// The checksum of the loaded AS map ([P2P-28]).
    pub asmap: Option<[u8; 32]>,
}

/// The service did not answer (it has stopped).
#[derive(Debug, thiserror::Error)]
#[error("the p2p service is not running")]
pub struct Stopped;

/// The running P2P service.
pub struct P2p {
    events: Mutex<Sender<Event>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    listener: Option<tokio::task::AbortHandle>,
    onion_listener: Option<tokio::task::AbortHandle>,
    local_addr: Option<SocketAddr>,
    onion_local_addr: Option<SocketAddr>,
    user_agent: String,
    fingerprint: identity::Fingerprint,
    /// The task keeping the onion service published through Tor's control port ([P2P-31]).
    tor: Mutex<Option<tokio::task::AbortHandle>>,
}

/// The P2P service's side of the onion-service loop ([P2P-31]): each change goes to the
/// message handler as an event, without waiting for it.
struct TorHooks(Sender<Event>);

impl torcontrol::Hooks for TorHooks {
    fn published(&self, onion: overlay::Overlay, port: u16) {
        let _ = self.0.send(Event::Call(Box::new(move |h: &mut Handler| {
            h.set_tor_onion(Some((onion, port)));
        })));
    }

    fn withdrawn(&self) {
        let _ = self.0.send(Event::Call(Box::new(|h: &mut Handler| {
            h.set_tor_onion(None);
        })));
    }

    fn socks_port(&self, addr: SocketAddr) {
        let _ = self.0.send(Event::Call(Box::new(move |h: &mut Handler| {
            h.set_tor_socks(addr);
        })));
    }
}

impl P2p {
    /// Start: bind the listener (if any), start the handler thread and begin connecting.
    /// Must be called from within (or with a handle to) a tokio runtime that outlives the
    /// service.
    pub fn start(node: Arc<Node>, config: P2pConfig, rt: &Handle) -> std::io::Result<Arc<Self>> {
        config.check().map_err(std::io::Error::other)?;
        let (tx, rx) = mpsc::channel::<Event>();
        let bind = |addr: SocketAddr| -> std::io::Result<(tokio::net::TcpListener, SocketAddr)> {
            let std_listener = std::net::TcpListener::bind(addr)?;
            std_listener.set_nonblocking(true)?;
            let local = std_listener.local_addr()?;
            let _guard = rt.enter();
            Ok((tokio::net::TcpListener::from_std(std_listener)?, local))
        };
        let (listener, local_addr) = match config.listen {
            Some(addr) => {
                let (l, a) = bind(addr)?;
                (Some(l), Some(a))
            }
            None => (None, None),
        };
        let (onion_listener, onion_local_addr) = match config.onion_listen {
            Some(addr) => {
                let (l, a) = bind(addr)?;
                (Some(l), Some(a))
            }
            None => (None, None),
        };
        // [P2P-11]: inbound sockets are counted from accept until closed; past the limit and a
        // margin for the evictions it allows, new ones are closed at once.
        let live_inbound = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cap = Handler::inbound_limit(&config).saturating_add(INBOUND_ACCEPT_MARGIN);
        let listener =
            listener.map(|l| io::listen(rt, l, tx.clone(), false, Arc::clone(&live_inbound), cap));
        let onion_listener = onion_listener
            .map(|l| io::listen(rt, l, tx.clone(), true, Arc::clone(&live_inbound), cap));
        // Forward node events to the handler.
        let mut sub = node.subscribe();
        let fwd = tx.clone();
        rt.spawn(async move {
            loop {
                match sub.recv().await {
                    Ok(ev) => {
                        if fwd.send(Event::Node(ev)).is_err() {
                            return;
                        }
                    }
                    Err(RecvError::Lagged(n)) => {
                        tracing::warn!(missed = n, "p2p fell behind node events");
                    }
                    Err(RecvError::Closed) => return,
                }
            }
        });
        if !config.pins.is_empty() && !config.v2_transport {
            return Err(std::io::Error::other(
                "pinned peers need the v2 transport ([P2P-16])",
            ));
        }
        let identity = identity::Identity::load_or_create(node.dir())?;
        let fingerprint = *identity.fingerprint();
        tracing::info!(fingerprint = %hex::encode(fingerprint), "p2p identity");
        let user_agent = config.user_agent.clone();
        let on_fatal = Arc::clone(&node);
        let handler = Handler::new(
            node,
            config,
            rt.clone(),
            tx.clone(),
            local_addr,
            identity,
            live_inbound,
        );
        let thread = std::thread::Builder::new()
            .name("p2p".into())
            .spawn(move || run_contained(&on_fatal, || handler.run(&rx)))?;
        if let Some(a) = local_addr {
            tracing::info!(addr = %a, "p2p listening");
        }
        if let Some(a) = onion_local_addr {
            tracing::info!(addr = %a, "p2p listening for onion peers");
        }
        Ok(Arc::new(Self {
            events: Mutex::new(tx),
            thread: Mutex::new(Some(thread)),
            listener,
            onion_listener,
            local_addr,
            onion_local_addr,
            user_agent,
            fingerprint,
            tor: Mutex::new(None),
        }))
    }

    /// Publish this node's onion service through Tor's control port and keep it published
    /// ([P2P-31]): Tor's connections go to the onion listener ([P2P-27]), which must be open.
    /// `first` is a session already authenticated (the start-up check of `--tor-only`). The
    /// service is advertised as this node's own onion address while it is up.
    pub fn start_tor_control(
        &self,
        mut cfg: torcontrol::Config,
        first: Option<torcontrol::Session>,
        rt: &Handle,
    ) -> std::io::Result<()> {
        cfg.target = self.onion_local_addr.ok_or_else(|| {
            std::io::Error::other(
                "an onion service through Tor's control port needs the onion listener",
            )
        })?;
        let hooks = Arc::new(TorHooks(
            self.events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        ));
        let task = rt.spawn(torcontrol::run(cfg, first, hooks)).abort_handle();
        if let Some(old) = self
            .tor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(task)
        {
            old.abort();
        }
        Ok(())
    }

    /// This node's own overlay addresses as it advertises them now: `--externalip`'s, and the
    /// onion service published through Tor's control port while it is up ([P2P-22], [P2P-31]).
    pub fn own_overlays(&self) -> Result<Vec<(overlay::Overlay, u16)>, Stopped> {
        self.query(|h| h.own_overlays())
    }

    /// This node's identity fingerprint ([P2P-16]): what other operators pin.
    pub fn fingerprint(&self) -> identity::Fingerprint {
        self.fingerprint
    }

    /// Where the service accepts connections.
    pub const fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addr
    }

    /// Where the service accepts onion peers ([P2P-27]).
    pub const fn onion_local_addr(&self) -> Option<SocketAddr> {
        self.onion_local_addr
    }

    fn send(&self, ev: Event) -> Result<(), Stopped> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(ev)
            .map_err(|_| Stopped)
    }

    /// Run `f` on the handler thread and return its result.
    fn query<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Handler) -> T + Send + 'static,
    ) -> Result<T, Stopped> {
        let (tx, rx) = mpsc::channel();
        self.send(Event::Call(Box::new(move |h| {
            let _ = tx.send(f(h));
        })))?;
        rx.recv_timeout(Duration::from_secs(30))
            .map_err(|_| Stopped)
    }

    /// Connected peers.
    pub fn peers(&self) -> Result<Vec<PeerInfo>, Stopped> {
        self.query(|h| h.peer_info())
    }

    /// Network summary.
    pub fn network_info(&self) -> Result<NetworkInfo, Stopped> {
        let local_addr = self.local_addr;
        let onion_local_addr = self.onion_local_addr;
        let user_agent = self.user_agent.clone();
        let fingerprint = self.fingerprint;
        self.query(move |h| {
            let peers = h.peer_info();
            let inbound = peers.iter().filter(|p| p.inbound).count();
            let (bytes_sent, bytes_recv) = h.totals();
            let (known_addresses, tried_addresses) = h.address_counts();
            NetworkInfo {
                local_addr,
                connections: peers.len(),
                inbound,
                outbound: peers.len() - inbound,
                known_addresses,
                tried_addresses,
                address_networks: h.address_networks(),
                active: h.network_active(),
                bytes_sent,
                bytes_recv,
                user_agent,
                fingerprint,
                proxy: h.proxy(),
                onlynet: h.onlynet(),
                onion_local_addr,
                asmap: h.asmap_checksum(),
            }
        })
    }

    /// Enable or disable all networking.
    pub fn set_network_active(&self, active: bool) -> Result<(), Stopped> {
        self.query(move |h| h.set_network_active(active))
    }

    /// `addnode`.
    pub fn add_node(&self, addr: SocketAddr, cmd: AddNode) -> Result<Result<(), String>, Stopped> {
        self.query(move |h| h.add_node(addr, cmd))
    }

    /// Remember an onion or I2P name the operator gave, so its internal address can be dialled
    /// ([P2P-22]).
    pub fn register_overlay(&self, o: overlay::Overlay) -> Result<(), Stopped> {
        self.query(move |h| h.register_overlay(o))
    }

    /// How `addr` is shown: `name:port` for an onion or I2P peer, otherwise the address.
    pub fn display_addr(&self, addr: SocketAddr) -> Result<String, Stopped> {
        self.query(move |h| {
            h.overlay_of(&addr)
                .map_or_else(|| addr.to_string(), |o| format!("{o}:{}", addr.port()))
        })
    }

    /// Operator-added peers and whether each is connected.
    pub fn added_nodes(&self) -> Result<Vec<(SocketAddr, bool)>, Stopped> {
        self.query(|h| h.added_nodes())
    }

    /// Disconnect a peer by id or address; false if there was none.
    pub fn disconnect(
        &self,
        id: Option<PeerId>,
        addr: Option<SocketAddr>,
    ) -> Result<bool, Stopped> {
        self.query(move |h| h.disconnect(id, addr))
    }

    /// Ban `ip` until `until` (Unix seconds) and drop its connections.
    pub fn ban(&self, ip: IpAddr, until: u64) -> Result<(), Stopped> {
        self.query(move |h| h.ban(ip, until))
    }

    /// Lift a ban; false if there was none.
    pub fn unban(&self, ip: IpAddr) -> Result<bool, Stopped> {
        self.query(move |h| h.unban(ip))
    }

    /// Current bans with their end times.
    pub fn banned(&self) -> Result<Vec<(IpAddr, u64)>, Stopped> {
        self.query(|h| h.list_banned())
    }

    /// Lift every ban.
    pub fn clear_banned(&self) -> Result<(), Stopped> {
        self.query(Handler::clear_banned)
    }

    /// Up to `count` known addresses.
    pub fn node_addresses(&self, count: usize) -> Result<Vec<TimedAddr>, Stopped> {
        self.query(move |h| h.node_addresses(count))
    }

    /// Add an address to the address manager; false if it was known or not acceptable.
    pub fn add_address(&self, addr: SocketAddr) -> Result<bool, Stopped> {
        self.query(move |h| h.add_address(addr))
    }

    /// Disconnect everyone, save `peers.dat` and `banlist.dat`, and stop the handler thread.
    pub fn shutdown(&self) {
        // The onion service ends with the control connection ([P2P-31]).
        if let Some(t) = self
            .tor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            t.abort();
        }
        for l in [&self.listener, &self.onion_listener].into_iter().flatten() {
            l.abort();
        }
        let _ = self.send(Event::Shutdown);
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(t) = thread
            && t.join().is_err()
        {
            tracing::error!("p2p thread panicked");
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod contained_tests {
    use super::*;

    #[test]
    fn onion_seeds_join_the_fixed_seeds_only_where_onions_can_be_reached() {
        // covers: [P2P-23]
        let seed = overlay::Overlay {
            net: overlay::Net::Tor,
            key: [4; 32],
        };
        let i2p = overlay::Overlay {
            net: overlay::Net::I2p,
            key: [5; 32],
        };
        let internal = SocketAddr::new(IpAddr::V6(seed.internal_ip()), 47_333);
        let proxy: SocketAddr = "127.0.0.1:9050".parse().expect("addr");
        // No proxy for onions, or an --onlynet without onion: nothing changes.
        for mut c in [
            P2pConfig::default(),
            P2pConfig {
                proxy: Some(proxy),
                onlynet: vec![onlynet::Reach::Ipv4],
                ..P2pConfig::default()
            },
        ] {
            c.add_onion_seeds(&[(seed, 47_333)]);
            assert!(c.fixed_seeds.is_empty() && c.overlays.is_empty());
        }
        for mut c in [
            P2pConfig {
                proxy: Some(proxy),
                onlynet: vec![onlynet::Reach::Onion],
                ..P2pConfig::default()
            },
            P2pConfig {
                onion_proxy: Some(proxy),
                ..P2pConfig::default()
            },
        ] {
            c.add_onion_seeds(&[(seed, 47_333), (i2p, 1), (seed, 47_333)]);
            assert_eq!(c.fixed_seeds, [internal]);
            assert_eq!(c.overlays, [seed]);
            assert!(c.check().is_ok());
        }
    }

    #[test]
    fn a_panic_on_the_handler_thread_stops_the_node() {
        // covers: [CHAIN-7]
        let dir = tempfile::tempdir().expect("tmp");
        let mut nc = ltr_node::NodeConfig::new(dir.path(), ltr_primitives::Network::Regtest);
        nc.persist_mempool = false;
        let node = Arc::new(Node::open(nc).expect("open"));
        run_contained(&node, || {});
        assert!(
            node.fatal_error().is_none(),
            "a clean return is not a failure"
        );
        let n = Arc::clone(&node);
        std::thread::spawn(move || run_contained(&n, || panic!("slice index starts at 952")))
            .join()
            .expect("the thread itself ends normally");
        let msg = node.fatal_error().expect("fatal");
        assert!(msg.contains("P2P message handler"), "{msg}");
        assert!(msg.contains("slice index starts at 952"), "{msg}");
        assert!(node.is_stopping());
    }
}
