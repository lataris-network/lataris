//! The light client's decisions, with no I/O: peers, header sync, the filter-header cross-check,
//! the scan, block fetching and broadcasts. A driver feeds it [`Input`]s and carries out the
//! [`Output`]s it returns; tests drive it with simulated peers.
//!
//! **Filter headers** ([P2P-20] 3) are taken only when at least `min_filter_peers` peers that
//! serve filters agree on them. Checkpoints (`getcfcheckpt`) are asked of every such peer; where
//! all agree, the ranges between them come from one peer at a time and must land on each
//! checkpoint. Past the last agreed checkpoint, or inside a disputed interval, every peer is asked
//! for the same range and the answers compared. At the first height where they differ the client
//! fetches the block and each side's filter: a side whose filter does not hash to what it claimed,
//! or cannot be that block's filter ([`crate::cfheaders::plausible`]), is banned; of the sides
//! left, a strict majority of peers wins and the others are banned. A tie that nothing settles is
//! a conflict: the client keeps what all agreed on below it and goes no further until another
//! filter peer joins.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ltr_consensus::Params;
use ltr_consensus::pow::U256;
use ltr_crypto::Hash256;
use ltr_p2p::wire::{
    CFCHECKPT_INTERVAL, FilterRange, Inv, InvKind, MAX_HEADERS, Message, PROTOCOL_VERSION,
    SERVICE_FILTERS, SERVICE_NETWORK, Version,
};
use ltr_primitives::filter::{BASIC, filter_hash, filter_header};
use ltr_primitives::{Block, BlockHash, BlockHeader, Network, Transaction, Txid, Wtxid};

use crate::addrbook::{AddrBook, Source as AddrSource, ban_key, netgroup};
use crate::block::verify_block;
use crate::cfheaders::{FilterHeaders, chain as fh_chain, majority, plausible};
use crate::error::{HeaderError, LightError, StoreError};
use crate::headers::{Branch, Connected, HeaderChain, Tip};
use crate::scan::Scanner;

/// `headers` batches in a row that do not connect before a peer is dropped.
const MAX_NOT_CONNECTING: u32 = 8;
/// How long a ban lasts.
const BAN_SECS: u64 = 24 * 60 * 60;
/// Requests a peer may leave unanswered before it is disconnected.
const MAX_TIMEOUTS: u32 = 3;
/// A peer silent this long is disconnected (a node pings every minute, [P2P-3]).
const IDLE_MS: u64 = 5 * 60 * 1_000;
/// The wait before asking again for headers the proof-of-work engine could not check (its cache slots were spoken
/// for, or memory ran short).
const POW_RETRY_MS: u64 = 2_000;
/// Entries of one `addr` message looked at; the rest are ignored.
const MAX_ADDRS_PER_MSG: usize = 100;
/// Entries one connection's `addr` messages may offer in all.
const MAX_ADDRS_PER_PEER: usize = 200;
/// Blocks asked of one peer at once.
const MAX_BLOCKS_IN_FLIGHT: usize = 16;
/// First wait before dialing an address again; it doubles up to [`MAX_RETRY_MS`].
const RETRY_MS: u64 = 2_000;
const MAX_RETRY_MS: u64 = 5 * 60 * 1_000;
/// How long without a peer before the fixed seeds are tried ([P2P-23]).
const FIXED_SEEDS_AFTER_MS: u64 = 60_000;
/// How long a filter-header step waits for enough peers before looking again.
const ROUND_WAIT_MS: u64 = 2_000;
/// How long a round asked of every filter peer waits for connected filter peers that have not
/// shown the round's last block yet, once enough others have: a round should hear from as many
/// peers as it can, not only the first two to announce.
const ROUND_GRACE_MS: u64 = 1_000;
/// How long a broadcast transaction that no other peer has shown it holds stays in the wallet's
/// mempool view ([`Engine::unmined`]): as long as address sync keeps the wallet's own
/// broadcasts (`ltr_wallet::addrsync::OWN_BROADCAST_GRACE_SECS`).
pub const UNCONFIRMED_GRACE_SECS: u64 = 600;
/// How long a broadcast transaction is kept for the wallet's mempool view without being mined.
const BROADCAST_KEEP_SECS: u64 = 14 * 24 * 60 * 60;
/// How often a broadcast transaction not seen in a block is sent again: peers may have dropped
/// it from their mempools (expiry, eviction, a restart), and one announcement is no promise.
const REANNOUNCE_MS: u64 = 10 * 60 * 1_000;

/// A connection, as the driver numbers them.
pub type PeerId = u64;

/// The time, as the engine sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    /// Unix seconds (header times, bans).
    pub unix: u64,
    /// Milliseconds on a monotonic clock (timeouts).
    pub ms: u64,
}

/// Settings.
#[derive(Clone, Debug)]
pub struct LightConfig {
    /// The network.
    pub network: Network,
    /// Where the header and filter-header files live.
    pub dir: PathBuf,
    /// Connect to these only (no seeds, no learned addresses).
    pub connect: Vec<SocketAddr>,
    /// Stay connected to these as well.
    pub addnode: Vec<SocketAddr>,
    /// Host names looked up for addresses ([P2P-23]).
    pub dns_seeds: Vec<String>,
    /// Addresses tried when nothing else answers ([P2P-23]).
    pub fixed_seeds: Vec<SocketAddr>,
    /// Most connections.
    pub max_peers: usize,
    /// Filter peers the filter headers are cross-checked across: at least 2.
    pub min_filter_peers: usize,
    /// The first height scanned (the wallet's birth height).
    pub scan_start: u32,
    /// Confirmations at which a payment counts as confirmed.
    pub confirmed_at: u32,
    /// How long a peer may take to answer a request.
    pub request_timeout: Duration,
    /// Peers a transaction is sent to.
    pub broadcast_peers: usize,
    /// How long a broadcast waits for an announcement before another peer is asked for it.
    pub confirm_probe: Duration,
    /// Bytes of filters kept for re-checks.
    pub filter_cache_bytes: usize,
    /// Bytes of matched blocks kept.
    pub block_cache_bytes: usize,
    /// Offer the encrypted transport ([P2P-12]).
    pub v2: bool,
    /// Nothing is decided (shown to the wallet) until the header chain has at least this much
    /// work: a client eclipsed from the start cannot be fed a cheap chain as the real one
    /// (the network's `minimum_chain_work` by default).
    pub min_chain_work: U256,
    /// Sent in `version`.
    pub user_agent: String,
}

impl LightConfig {
    /// The defaults for `network`, keeping files in `dir`: the network's DNS and fixed seeds,
    /// 8 peers, 2 filter peers, confirmed at 3.
    pub fn new(network: Network, dir: impl Into<PathBuf>) -> Self {
        Self {
            network,
            dir: dir.into(),
            connect: Vec::new(),
            addnode: Vec::new(),
            dns_seeds: ltr_p2p::seeds::dns_seeds(network),
            fixed_seeds: ltr_p2p::seeds::fixed_seeds(network),
            max_peers: 8,
            min_filter_peers: 2,
            scan_start: 0,
            confirmed_at: 3,
            request_timeout: Duration::from_secs(30),
            broadcast_peers: 2,
            confirm_probe: Duration::from_secs(10),
            filter_cache_bytes: 32 << 20,
            block_cache_bytes: 64 << 20,
            v2: true,
            min_chain_work: ltr_consensus::params(network).minimum_chain_work,
            user_agent: concat!("/lataris-light:", env!("CARGO_PKG_VERSION"), "/").into(),
        }
    }
}

/// What happened, for the engine.
#[derive(Clone, Debug)]
pub enum Input {
    /// A connection finished its handshake.
    Connected {
        /// Its id.
        id: PeerId,
        /// Its address.
        addr: SocketAddr,
        /// The peer's `version`.
        version: Version,
    },
    /// A message arrived.
    Message {
        /// From.
        id: PeerId,
        /// The message.
        msg: Message,
    },
    /// A connection closed.
    Disconnected {
        /// Its id.
        id: PeerId,
    },
    /// A dial failed.
    DialFailed {
        /// Where.
        addr: SocketAddr,
    },
    /// Time passed.
    Tick,
    /// Addresses to try (a DNS seed's answer).
    Addresses(Vec<SocketAddr>),
    /// Watch these locks too (encoded `OutputLock`s).
    Watch(Vec<Vec<u8>>),
    /// Send this transaction.
    Broadcast(Box<Transaction>),
    /// Fetch the block at this height (again, if it left the cache).
    WantBlock(u32),
}

/// What the driver must do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    /// Send a message.
    Send {
        /// To.
        id: PeerId,
        /// The message.
        msg: Message,
    },
    /// Close a connection.
    Disconnect {
        /// Its id.
        id: PeerId,
        /// Why, for the log.
        reason: String,
    },
    /// Open a connection.
    Dial(SocketAddr),
}

/// Where the client stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Connections.
    pub peers: usize,
    /// Of those, serving filters.
    pub filter_peers: usize,
    /// The header tip.
    pub tip: Option<Tip>,
    /// The last height whose filter header is verified.
    pub filter_headers: Option<u32>,
    /// The last height up to which every height is decided for every watched lock.
    pub decided: Option<u32>,
    /// A height where filter-header peers disagree and nothing settles it: the scan waits there
    /// until another filter peer breaks the tie.
    pub conflict: Option<u32>,
    /// Reorganisations seen.
    pub reorgs: u64,
    /// Addresses banned.
    pub banned: usize,
    /// Why the client stopped making progress (its store failed), if it did.
    pub error: Option<String>,
    /// Whether the header chain may be treated as verified (docs/LIGHT.md): with a stale release
    /// checkpoint it is "not verified enough", and a wallet shows no payment as final.
    pub verification: crate::powcheck::Verification,
}

/// A broadcast transaction's progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BroadcastState {
    /// Its txid.
    pub txid: Txid,
    /// Peers it was sent to.
    pub sent_to: usize,
    /// The peer that showed it has it, other than one it was sent to.
    pub confirmed_by: Option<SocketAddr>,
    /// Seen in a matched block at this height.
    pub mined: Option<u32>,
}

/// What the client knows of one peer.
#[derive(Debug)]
struct Peer {
    addr: SocketAddr,
    version: Version,
    filters: bool,
    /// The highest block of the active chain it is known to have.
    best: u32,
    branch: Branch,
    /// The last locator sent to it, with heights.
    hints: Vec<(BlockHash, u32)>,
    headers_since: Option<u64>,
    last_recv: u64,
    timeouts: u32,
    /// `headers` batches in a row that did not connect to the active chain.
    not_connecting: u32,
    blocks_in_flight: usize,
    /// When to ask again for headers the proof-of-work engine could not check.
    pow_retry: Option<u64>,
    /// `addr` entries this connection has offered.
    addrs_offered: usize,
}

/// One step of the filter-header cross-check.
#[derive(Debug, Default)]
enum Round {
    #[default]
    Idle,
    /// `getcfcheckpt` to every filter peer.
    Checkpoints {
        stop_height: u32,
        stop: BlockHash,
        pending: BTreeSet<PeerId>,
        got: BTreeMap<PeerId, Vec<Hash256>>,
        since: u64,
    },
    /// One peer's `cfheaders` up to an agreed checkpoint.
    Range {
        peer: PeerId,
        start: u32,
        stop_height: u32,
        stop: BlockHash,
        since: u64,
    },
    /// The same `cfheaders` from every filter peer.
    Compare {
        start: u32,
        stop_height: u32,
        stop: BlockHash,
        previous: Hash256,
        pending: BTreeSet<PeerId>,
        got: BTreeMap<PeerId, Vec<Hash256>>,
        since: u64,
    },
    /// The evidence at the first height where they differ.
    Resolve(Box<Resolve>),
    /// A tie nothing settles: wait for another filter peer.
    Conflict { peers: BTreeSet<PeerId> },
}

#[derive(Debug)]
struct Resolve {
    height: u32,
    hash: BlockHash,
    groups: Vec<Group>,
    block: Option<Block>,
    block_from: Option<PeerId>,
    filters: BTreeMap<PeerId, Vec<u8>>,
    since: u64,
}

/// Peers that claim the same filter hash at the disputed height.
#[derive(Debug)]
struct Group {
    claim: Hash256,
    peers: Vec<PeerId>,
    rep: PeerId,
}

#[derive(Debug)]
struct FilterReq {
    peer: PeerId,
    next: u32,
    end: u32,
    since: u64,
}

#[derive(Debug)]
struct Fetch {
    hash: BlockHash,
    peer: Option<PeerId>,
    since: u64,
    tried: BTreeSet<PeerId>,
}

#[derive(Debug)]
struct Bcast {
    tx: Transaction,
    txid: Txid,
    sent_to: BTreeSet<PeerId>,
    sent_addrs: BTreeSet<SocketAddr>,
    probed: BTreeSet<PeerId>,
    confirmed_by: Option<SocketAddr>,
    mined: Option<u32>,
    first_sent: Option<u64>,
    /// When it was last sent to peers.
    last_sent: u64,
    last_probe: u64,
    created: u64,
}

/// The light client's state machine.
#[derive(Debug)]
pub struct Engine {
    cfg: LightConfig,
    params: &'static Params,
    chain: HeaderChain,
    fh: FilterHeaders,
    scan: Scanner,
    peers: BTreeMap<PeerId, Peer>,
    dialing: BTreeSet<SocketAddr>,
    addrs: AddrBook,
    retry: BTreeMap<SocketAddr, (u64, u64)>,
    banned: BTreeMap<SocketAddr, u64>,
    round: Round,
    round_wait_until: u64,
    /// Since when enough filter peers, though not all, could take part in the next round.
    ready_since: Option<u64>,
    /// Checkpoints every filter peer asked agreed on: the filter headers at 1,000, 2,000, …
    agreed: Vec<Hash256>,
    /// The first checkpoint they disagreed on.
    dispute: Option<usize>,
    /// Each peer's checkpoints, checked again as the verified chain reaches them.
    claims: BTreeMap<PeerId, Vec<Hash256>>,
    filter_req: Option<FilterReq>,
    fetch: BTreeMap<u32, Fetch>,
    blocks: BTreeMap<u32, Arc<Block>>,
    block_bytes: usize,
    bcasts: BTreeMap<Wtxid, Bcast>,
    conflict: Option<u32>,
    reorgs: u64,
    rotate: usize,
    without_peers_since: Option<u64>,
    now: Clock,
    out: Vec<Output>,
    failed: Option<String>,
}

fn checkpoint_index(height: u32) -> Option<usize> {
    if height == 0 || !height.is_multiple_of(CFCHECKPT_INTERVAL) {
        return None;
    }
    usize::try_from(height / CFCHECKPT_INTERVAL - 1).ok()
}

impl Engine {
    /// Open the stores in `cfg.dir` and start with no peers.
    pub fn new(cfg: LightConfig) -> Result<Self, LightError> {
        if cfg.min_filter_peers < 2 {
            return Err(LightError::Config(
                "filter headers are cross-checked across at least 2 peers".into(),
            ));
        }
        std::fs::create_dir_all(&cfg.dir).map_err(StoreError::Io)?;
        let mut chain = HeaderChain::open(&cfg.dir, cfg.network)?;
        let mut fh = FilterHeaders::open(&cfg.dir, cfg.network)?;
        // What a reorganisation cut short by a crash may have left above the fork.
        fh.keep_matching(|h| chain.hash_at(h))?;
        let scan = Scanner::new(cfg.scan_start, cfg.filter_cache_bytes);
        Ok(Self {
            params: chain.params(),
            chain,
            fh,
            scan,
            peers: BTreeMap::new(),
            dialing: BTreeSet::new(),
            addrs: AddrBook::default(),
            retry: BTreeMap::new(),
            banned: BTreeMap::new(),
            round: Round::Idle,
            round_wait_until: 0,
            ready_since: None,
            agreed: Vec::new(),
            dispute: None,
            claims: BTreeMap::new(),
            filter_req: None,
            fetch: BTreeMap::new(),
            blocks: BTreeMap::new(),
            block_bytes: 0,
            bcasts: BTreeMap::new(),
            conflict: None,
            reorgs: 0,
            rotate: 0,
            without_peers_since: None,
            now: Clock::default(),
            out: Vec::new(),
            failed: None,
            cfg,
        })
    }

    /// Handle one input at `now`; returns what the driver must do.
    pub fn handle(&mut self, input: Input, now: Clock) -> Vec<Output> {
        self.now = now;
        match input {
            Input::Connected { id, addr, version } => self.on_connected(id, addr, version),
            Input::Message { id, msg } => self.on_message(id, msg),
            Input::Disconnected { id } => {
                if let Some(p) = self.peers.remove(&id) {
                    tracing::debug!(peer = id, addr = %p.addr, "disconnected");
                    self.forget(id);
                    self.schedule_retry(p.addr);
                }
            }
            Input::DialFailed { addr } => {
                self.dialing.remove(&addr);
                self.addrs.failed(&addr);
                self.schedule_retry(addr);
            }
            Input::Tick => self.on_tick(),
            Input::Addresses(list) => {
                for a in list {
                    self.addrs.add(a, AddrSource::Seed);
                }
            }
            Input::Watch(locks) => {
                let n = self.scan.watch(locks);
                if n > 0 {
                    tracing::debug!(
                        new = n,
                        watched = self.scan.watched(),
                        "watching more locks"
                    );
                }
            }
            Input::Broadcast(tx) => {
                let wtxid = tx.wtxid();
                self.bcasts.entry(wtxid).or_insert_with(|| Bcast {
                    txid: tx.txid(),
                    tx: *tx,
                    sent_to: BTreeSet::new(),
                    sent_addrs: BTreeSet::new(),
                    probed: BTreeSet::new(),
                    confirmed_by: None,
                    mined: None,
                    first_sent: None,
                    last_sent: 0,
                    last_probe: 0,
                    created: now.unix,
                });
            }
            Input::WantBlock(h) => self.want_block(h),
        }
        if self.failed.is_none() {
            self.drive();
        }
        std::mem::take(&mut self.out)
    }

    // -----------------------------------------------------------------------------------------
    // Peers
    // -----------------------------------------------------------------------------------------

    fn send(&mut self, id: PeerId, msg: Message) {
        self.out.push(Output::Send { id, msg });
    }

    /// Close `id`'s connection; with `ban`, refuse its address for a day.
    fn drop_peer(&mut self, id: PeerId, reason: &str, ban: bool) {
        let Some(p) = self.peers.remove(&id) else {
            return;
        };
        if ban {
            tracing::info!(peer = id, addr = %p.addr, reason, "peer banned");
            // A routable peer's whole IP: another port is the same peer.
            self.banned
                .insert(ban_key(&p.addr), self.now.unix.saturating_add(BAN_SECS));
        } else {
            tracing::debug!(peer = id, addr = %p.addr, reason, "peer dropped");
            self.schedule_retry(p.addr);
        }
        self.out.push(Output::Disconnect {
            id,
            reason: reason.to_owned(),
        });
        self.forget(id);
    }

    fn ban(&mut self, id: PeerId, reason: &str) {
        self.drop_peer(id, reason, true);
    }

    /// Take `id` out of every request it was part of.
    fn forget(&mut self, id: PeerId) {
        self.claims.remove(&id);
        if self.filter_req.as_ref().is_some_and(|r| r.peer == id) {
            self.filter_req = None;
        }
        for f in self.fetch.values_mut() {
            if f.peer == Some(id) {
                f.peer = None;
            }
            f.tried.remove(&id);
        }
        for b in self.bcasts.values_mut() {
            b.sent_to.remove(&id);
            b.probed.remove(&id);
        }
        let restart = match &mut self.round {
            Round::Idle | Round::Conflict { .. } => false,
            Round::Checkpoints { pending, got, .. } | Round::Compare { pending, got, .. } => {
                pending.remove(&id);
                got.remove(&id);
                false
            }
            Round::Range { peer, .. } => *peer == id,
            Round::Resolve(r) => r.groups.iter().any(|g| g.peers.contains(&id)),
        };
        if restart {
            self.round = Round::Idle;
        }
        self.finish_rounds_if_done();
    }

    fn schedule_retry(&mut self, addr: SocketAddr) {
        let backoff = self
            .retry
            .get(&addr)
            .map_or(RETRY_MS, |(_, b)| b.saturating_mul(2).min(MAX_RETRY_MS));
        self.retry
            .insert(addr, (self.now.ms.saturating_add(backoff), backoff));
    }

    /// Addresses `id` announces: at most [`MAX_ADDRS_PER_MSG`] of one message and
    /// [`MAX_ADDRS_PER_PEER`] of one connection are looked at, and the book keeps at most its
    /// share of them ([`AddrBook`]).
    fn learn_from(&mut self, id: PeerId, list: impl Iterator<Item = SocketAddr>) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let room = MAX_ADDRS_PER_PEER.saturating_sub(p.addrs_offered);
        let list: Vec<SocketAddr> = list.take(MAX_ADDRS_PER_MSG.min(room)).collect();
        p.addrs_offered = p.addrs_offered.saturating_add(list.len());
        let source = AddrSource::Peer(netgroup(&p.addr));
        for a in list {
            self.addrs.add(a, source.clone());
        }
    }

    fn on_connected(&mut self, id: PeerId, addr: SocketAddr, version: Version) {
        self.dialing.remove(&addr);
        if self.is_banned(&addr) {
            self.out.push(Output::Disconnect {
                id,
                reason: "banned".into(),
            });
            return;
        }
        self.retry.remove(&addr);
        self.addrs.connected(&addr);
        let filters = version.services & SERVICE_FILTERS != 0;
        tracing::debug!(peer = id, %addr, filters, agent = %version.user_agent, "connected");
        self.peers.insert(
            id,
            Peer {
                addr,
                version,
                filters,
                best: 0,
                branch: Branch::default(),
                hints: Vec::new(),
                headers_since: None,
                last_recv: self.now.ms,
                timeouts: 0,
                not_connecting: 0,
                pow_retry: None,
                blocks_in_flight: 0,
                addrs_offered: 0,
            },
        );
        self.ask_headers(id, None);
        // A conflict waits for a new filter peer.
        if filters && let Round::Conflict { .. } = self.round {
            self.round = Round::Idle;
        }
    }

    /// Filter peers that have the block at `height` of the active chain, fewest timeouts first.
    fn eligible(&self, height: u32) -> Vec<PeerId> {
        let mut v: Vec<(u32, PeerId)> = self
            .peers
            .iter()
            .filter(|(_, p)| p.filters && p.best >= height)
            .map(|(id, p)| (p.timeouts, *id))
            .collect();
        v.sort_unstable();
        v.into_iter().map(|(_, id)| id).collect()
    }

    /// One of `candidates`, in turn, preferring those that never timed out.
    fn pick(&mut self, candidates: &[PeerId]) -> Option<PeerId> {
        let best = candidates
            .first()
            .and_then(|id| self.peers.get(id))
            .map_or(0, |p| p.timeouts);
        let fresh: Vec<PeerId> = candidates
            .iter()
            .copied()
            .filter(|id| self.peers.get(id).is_some_and(|p| p.timeouts == best))
            .collect();
        if fresh.is_empty() {
            return None;
        }
        self.rotate = self.rotate.wrapping_add(1);
        fresh.get(self.rotate % fresh.len()).copied()
    }

    fn timed_out(&mut self, id: PeerId, what: &str) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.timeouts = p.timeouts.saturating_add(1);
        tracing::debug!(peer = id, what, timeouts = p.timeouts, "request timed out");
        if p.timeouts >= MAX_TIMEOUTS {
            self.drop_peer(id, "does not answer", false);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Messages
    // -----------------------------------------------------------------------------------------

    fn on_message(&mut self, id: PeerId, msg: Message) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.last_recv = self.now.ms;
        match msg {
            Message::Ping(n) => self.send(id, Message::Pong(n)),
            Message::Headers(hs) => self.on_headers(id, &hs),
            Message::Inv(invs) => self.on_inv(id, &invs),
            Message::CFCheckpt {
                filter_type: BASIC,
                stop,
                headers,
            } => self.on_cfcheckpt(id, stop, headers),
            Message::CFHeaders {
                filter_type: BASIC,
                stop,
                previous,
                hashes,
            } => self.on_cfheaders(id, stop, previous, hashes),
            Message::CFilter {
                filter_type: BASIC,
                block,
                filter,
            } => self.on_cfilter(id, block, filter),
            Message::Block(b) => self.on_block(id, *b),
            Message::NotFound(invs) => self.on_notfound(id, &invs),
            Message::Tx(t) => self.on_tx(id, &t),
            Message::Addr(list) => self.learn_from(
                id,
                list.into_iter()
                    .filter(|a| a.services & SERVICE_NETWORK != 0)
                    .map(|a| a.addr),
            ),
            Message::AddrV2(list) => self.learn_from(
                id,
                list.into_iter().filter_map(|a| match a.addr {
                    ltr_p2p::wire::PeerAddr::Ip(addr) if a.services & SERVICE_NETWORK != 0 => {
                        Some(addr)
                    }
                    _ => None,
                }),
            ),
            _ => {}
        }
    }

    // -----------------------------------------------------------------------------------------
    // Headers
    // -----------------------------------------------------------------------------------------

    /// Send `getheaders` with the active chain's locator, after `branch_tip` when continuing a
    /// weaker branch.
    ///
    /// The locator starts one block below the tip, as a node's does ([P2P-4]): a peer at the
    /// same tip answers with that tip's header, which shows it has it.
    fn ask_headers(&mut self, id: PeerId, branch_tip: Option<BlockHash>) {
        let from = self.chain.tip().height.saturating_sub(1);
        let locator = match self.chain.locator_from(from) {
            Ok(l) => l,
            Err(e) => return self.fail(&e),
        };
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let mut hashes: Vec<BlockHash> = branch_tip.into_iter().collect();
        hashes.extend(locator.iter().map(|(h, _)| *h));
        hashes.truncate(crate::headers::MAX_LOCATOR);
        p.hints = locator;
        p.headers_since = Some(self.now.ms);
        self.send(
            id,
            Message::GetHeaders {
                locator: hashes,
                stop: BlockHash::ZERO,
            },
        );
    }

    fn on_headers(&mut self, id: PeerId, hs: &[BlockHeader]) {
        let tip = self.chain.tip().height;
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.headers_since = None;
        if hs.is_empty() {
            // Nothing after our locator, which starts below our tip: its chain ends on ours,
            // short of our tip.
            let best = p.version.start_height.min(tip.saturating_sub(1));
            self.set_best(id, best);
            return;
        }
        let mut branch = std::mem::take(&mut p.branch);
        let hints = p.hints.clone();
        let full = hs.len() >= MAX_HEADERS;
        let result = self.chain.connect(hs, &mut branch, &hints, self.now.unix);
        let branch_tip = branch.tip();
        if let Some(p) = self.peers.get_mut(&id) {
            p.branch = branch;
            if result.is_ok() {
                p.not_connecting = 0;
            }
        }
        match result {
            Ok(Connected::Extended { to, .. }) => {
                self.set_best(id, to);
                if full {
                    self.ask_headers(id, None);
                }
            }
            Ok(Connected::Reorged { fork, to }) => {
                tracing::info!(fork, tip = to, "the header chain reorganised");
                self.on_reorg(fork, id);
                self.set_best(id, to);
                if full {
                    self.ask_headers(id, None);
                }
            }
            Ok(Connected::Weaker { more }) => {
                if more {
                    self.ask_headers(id, branch_tip);
                }
            }
            Ok(Connected::Known) => {
                if let Some(h) = hs.last().and_then(|l| self.chain.height_of(&l.hash())) {
                    self.set_best(id, h);
                }
                if full {
                    self.ask_headers(id, None);
                }
            }
            Err(HeaderError::NotConnecting) => {
                let Some(p) = self.peers.get_mut(&id) else {
                    return;
                };
                p.not_connecting = p.not_connecting.saturating_add(1);
                if p.not_connecting > MAX_NOT_CONNECTING {
                    self.drop_peer(id, "headers that never connect", false);
                } else {
                    self.ask_headers(id, None);
                }
            }
            // A failed RandomX check (or a header that failed one before), or a chain past the
            // release's checkpoint: the peer served a chain that is not the one it claims
            // (docs/LIGHT.md).
            Err(
                e @ (HeaderError::NotAChain
                | HeaderError::Invalid(_)
                | HeaderError::KnownInvalid(_)
                | HeaderError::Checkpoint(_)),
            ) => {
                self.ban(id, &format!("{e}"));
            }
            Err(HeaderError::TooNew(e)) => {
                tracing::debug!(peer = id, error = %e, "headers from the future ignored");
            }
            Err(HeaderError::PowUnavailable(e)) => {
                tracing::warn!(peer = id, error = %e, "proof of work not checked now; asking again later");
                let at = self.now.ms.saturating_add(POW_RETRY_MS);
                if let Some(p) = self.peers.get_mut(&id) {
                    p.pow_retry = Some(at);
                }
            }
            Err(e @ HeaderError::TooLong(_)) => self.drop_peer(id, &e.to_string(), false),
            Err(HeaderError::Store(e)) => self.fail(&e),
        }
    }

    /// `id` has the active chain's block at `height`. A peer that may now take part in a
    /// filter-header step ends the wait for one.
    fn set_best(&mut self, id: PeerId, height: u32) {
        if let Some(p) = self.peers.get_mut(&id)
            && height > p.best
        {
            p.best = height;
            self.round_wait_until = 0;
        }
    }

    /// Everything above `fork` left the active chain.
    fn on_reorg(&mut self, fork: u32, source: PeerId) {
        self.reorgs = self.reorgs.saturating_add(1);
        if let Some(last) = self.fh.last()
            && last > fork
            && let Err(e) = self.fh.truncate(fork.saturating_add(1))
        {
            return self.fail(&e);
        }
        self.scan.rewind(fork);
        // Where do the other peers stand now?
        let others: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(id, p)| **id != source && p.headers_since.is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in others {
            self.ask_headers(id, None);
        }
        self.blocks.retain(|h, _| *h <= fork);
        self.block_bytes = self.blocks.values().map(|b| block_size(b)).sum();
        self.fetch.retain(|h, _| *h <= fork);
        self.filter_req = None;
        self.round = Round::Idle;
        if self.conflict.is_some_and(|c| c > fork) {
            self.conflict = None;
        }
        self.agreed
            .truncate(usize::try_from(fork / CFCHECKPT_INTERVAL).unwrap_or(usize::MAX));
        self.dispute = None;
        self.claims.clear();
        for (id, p) in &mut self.peers {
            if *id != source {
                p.best = p.best.min(fork);
            }
        }
        for b in self.bcasts.values_mut() {
            if b.mined.is_some_and(|h| h > fork) {
                b.mined = None;
            }
        }
    }

    fn fail(&mut self, e: &StoreError) {
        tracing::error!(error = %e, "the light client's store failed; it stops here");
        self.failed = Some(e.to_string());
    }

    // -----------------------------------------------------------------------------------------
    // Filter headers
    // -----------------------------------------------------------------------------------------

    fn verified(&self) -> Option<u32> {
        self.fh.last()
    }

    fn drive_filter_headers(&mut self) {
        if !matches!(self.round, Round::Idle) || self.now.ms < self.round_wait_until {
            return;
        }
        let tip = self.chain.tip().height;
        let next = self.verified().map_or(0, |v| v.saturating_add(1));
        if next > tip {
            return;
        }
        let cp_height = tip / CFCHECKPT_INTERVAL * CFCHECKPT_INTERVAL;
        let agreed_end = u32::try_from(self.agreed.len())
            .unwrap_or(u32::MAX)
            .saturating_mul(CFCHECKPT_INTERVAL);
        if cp_height >= CFCHECKPT_INTERVAL
            && self.dispute.is_none()
            && agreed_end < cp_height
            && next <= cp_height
        {
            self.start_checkpoints(cp_height);
        } else if agreed_end > 0 && next <= agreed_end {
            self.start_range(next, agreed_end);
        } else {
            let end = match self.dispute {
                Some(k) => u32::try_from(k)
                    .ok()
                    .and_then(|k| k.checked_add(1))
                    .and_then(|k| k.checked_mul(CFCHECKPT_INTERVAL))
                    .unwrap_or(tip)
                    .min(tip),
                None => tip,
            };
            if end < next {
                // The disputed checkpoint is verified already: nothing is left to settle, and
                // waiting for it would stop the sync for good.
                self.dispute = None;
                self.agreed.clear();
                return;
            }
            self.start_compare(next, end.min(next.saturating_add(1_999)));
        }
    }

    /// Wait a little before looking for enough filter peers again.
    fn wait_for_peers(&mut self) {
        self.ready_since = None;
        self.round_wait_until = self.now.ms.saturating_add(ROUND_WAIT_MS);
    }

    /// The network groups `ids` connect from. Agreement and votes on filter headers count
    /// these, not connections: several connections from one network (sybils) count once.
    fn groups_of<'a>(&self, ids: impl IntoIterator<Item = &'a PeerId>) -> usize {
        ids.into_iter()
            .filter_map(|id| self.peers.get(id))
            .map(|p| netgroup(&p.addr))
            .collect::<BTreeSet<_>>()
            .len()
    }

    /// Whether a round asked of every filter peer can start with `peers`: enough network groups
    /// among them, and either all connected filter peers or the grace for the others has passed.
    fn round_can_start(&mut self, peers: &[PeerId]) -> bool {
        if self.groups_of(peers) < self.cfg.min_filter_peers {
            self.wait_for_peers();
            return false;
        }
        let all = self.peers.values().filter(|p| p.filters).count();
        if peers.len() < all {
            let since = *self.ready_since.get_or_insert(self.now.ms);
            let until = since.saturating_add(ROUND_GRACE_MS);
            if self.now.ms < until {
                self.round_wait_until = until;
                return false;
            }
        }
        self.ready_since = None;
        true
    }

    /// Step 1: `getcfcheckpt` up to `cp_height` from every filter peer.
    fn start_checkpoints(&mut self, cp_height: u32) {
        let peers = self.eligible(cp_height);
        let Some(stop) = self.hash(cp_height) else {
            return;
        };
        if !self.round_can_start(&peers) {
            return;
        }
        for id in &peers {
            self.send(
                *id,
                Message::GetCFCheckpt {
                    filter_type: BASIC,
                    stop,
                },
            );
        }
        self.round = Round::Checkpoints {
            stop_height: cp_height,
            stop,
            pending: peers.into_iter().collect(),
            got: BTreeMap::new(),
            since: self.now.ms,
        };
    }

    /// Step 2: one peer's `cfheaders` from `next` to an agreed checkpoint at most 2,000 on.
    fn start_range(&mut self, next: u32, agreed_end: u32) {
        let limit = next.saturating_add(1_999).min(agreed_end);
        let stop_height = limit / CFCHECKPT_INTERVAL * CFCHECKPT_INTERVAL;
        let candidates = self.eligible(stop_height);
        let (Some(stop), Some(peer)) = (self.hash(stop_height), self.pick(&candidates)) else {
            return self.wait_for_peers();
        };
        self.send(
            peer,
            Message::GetCFHeaders(FilterRange {
                filter_type: BASIC,
                start: next,
                stop,
            }),
        );
        self.round = Round::Range {
            peer,
            start: next,
            stop_height,
            stop,
            since: self.now.ms,
        };
    }

    /// Step 3: the same `cfheaders` from `next` to `stop_height` from every filter peer.
    fn start_compare(&mut self, next: u32, stop_height: u32) {
        if stop_height < next {
            return;
        }
        let peers = self.eligible(stop_height);
        let previous = match next.checked_sub(1) {
            None => Some(Hash256::ZERO),
            Some(p) => self.fh.get(p).ok().flatten(),
        };
        let (Some(stop), Some(previous)) = (self.hash(stop_height), previous) else {
            return;
        };
        if !self.round_can_start(&peers) {
            return;
        }
        for id in &peers {
            self.send(
                *id,
                Message::GetCFHeaders(FilterRange {
                    filter_type: BASIC,
                    start: next,
                    stop,
                }),
            );
        }
        self.round = Round::Compare {
            start: next,
            stop_height,
            stop,
            previous,
            pending: peers.into_iter().collect(),
            got: BTreeMap::new(),
            since: self.now.ms,
        };
    }

    fn hash(&mut self, height: u32) -> Option<BlockHash> {
        match self.chain.hash_at(height) {
            Ok(h) => h,
            Err(e) => {
                self.fail(&e);
                None
            }
        }
    }

    fn on_cfcheckpt(&mut self, id: PeerId, stop: BlockHash, headers: Vec<Hash256>) {
        let Round::Checkpoints {
            stop_height,
            stop: asked,
            pending,
            got,
            ..
        } = &mut self.round
        else {
            return;
        };
        if *asked != stop || !pending.remove(&id) {
            return;
        }
        let expected = usize::try_from(*stop_height / CFCHECKPT_INTERVAL).unwrap_or(usize::MAX);
        if headers.len() != expected {
            self.ban(id, "a cfcheckpt of the wrong length");
            return;
        }
        got.insert(id, headers.clone());
        self.claims.insert(id, headers);
        self.finish_rounds_if_done();
    }

    /// Finish a checkpoint or compare round once every peer asked has answered.
    fn finish_rounds_if_done(&mut self) {
        let done = match &self.round {
            Round::Checkpoints { pending, .. } | Round::Compare { pending, .. } => {
                pending.is_empty()
            }
            _ => false,
        };
        if done {
            self.finish_round();
        }
    }

    /// Settle a checkpoint or compare round with the answers it has.
    fn finish_round(&mut self) {
        match std::mem::take(&mut self.round) {
            Round::Checkpoints { got, .. } => self.finish_checkpoints(&got),
            Round::Compare {
                start,
                previous,
                got,
                ..
            } => self.finish_compare(start, previous, &got),
            other => self.round = other,
        }
    }

    fn finish_checkpoints(&mut self, got: &BTreeMap<PeerId, Vec<Hash256>>) {
        // Checkpoints at heights already verified are checked against the verified filter
        // headers: a peer that contradicts them is lying and is banned, and only the others are
        // compared. A dispute can then only be about heights above the verified ones.
        let verified = self.verified();
        let mut liars = Vec::new();
        for (id, list) in got {
            for (k, claim) in list.iter().enumerate() {
                let Some(h) = u32::try_from(k)
                    .ok()
                    .and_then(|k| k.checked_add(1))
                    .and_then(|k| k.checked_mul(CFCHECKPT_INTERVAL))
                else {
                    break;
                };
                if verified.is_none_or(|v| h > v) {
                    break;
                }
                match self.fh.get(h) {
                    Ok(Some(mine)) if mine != *claim => {
                        liars.push(*id);
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => return self.fail(&e),
                }
            }
        }
        for id in &liars {
            self.ban(
                *id,
                "checkpoints that contradict the verified filter headers",
            );
        }
        let honest: BTreeMap<PeerId, Vec<Hash256>> = got
            .iter()
            .filter(|(id, _)| !liars.contains(id))
            .map(|(id, l)| (*id, l.clone()))
            .collect();
        let got = &honest;
        if self.groups_of(got.keys()) < self.cfg.min_filter_peers {
            self.round_wait_until = self.now.ms.saturating_add(ROUND_WAIT_MS);
            return;
        }
        let lists: Vec<&Vec<Hash256>> = got.values().collect();
        let Some(first) = lists.first() else {
            return;
        };
        let agree = (0..first.len())
            .find(|i| lists.iter().any(|l| l.get(*i) != first.get(*i)))
            .unwrap_or(first.len());
        self.agreed = first.get(..agree).unwrap_or_default().to_vec();
        self.dispute = (agree < first.len()).then_some(agree);
        if let Some(k) = self.dispute {
            tracing::info!(checkpoint = k, "filter peers disagree on a checkpoint");
        }
    }

    fn on_cfheaders(
        &mut self,
        id: PeerId,
        stop: BlockHash,
        previous: Hash256,
        hashes: Vec<Hash256>,
    ) {
        match &mut self.round {
            Round::Range {
                peer,
                start,
                stop_height,
                stop: asked,
                ..
            } if *peer == id && *asked == stop => {
                let (start, stop_height) = (*start, *stop_height);
                self.round = Round::Idle;
                self.take_range(id, start, stop_height, previous, &hashes);
            }
            Round::Compare {
                start,
                stop_height,
                stop: asked,
                previous: want,
                pending,
                got,
                ..
            } if *asked == stop && pending.contains(&id) => {
                let n = stop_height.saturating_sub(*start).saturating_add(1);
                if u32::try_from(hashes.len()).ok() != Some(n) {
                    self.ban(id, "a cfheaders of the wrong length");
                    return;
                }
                if previous != *want {
                    // It may be right and the verified headers wrong: dropped, never banned
                    // on its word against theirs.
                    self.drop_peer(
                        id,
                        "filter headers that contradict the verified ones",
                        false,
                    );
                    return;
                }
                pending.remove(&id);
                got.insert(id, hashes);
                self.finish_rounds_if_done();
            }
            // Late, or about a chain that is no longer the active one.
            _ => {}
        }
    }

    /// One peer's `cfheaders` for `start..=stop_height`, which ends on an agreed checkpoint.
    fn take_range(
        &mut self,
        id: PeerId,
        start: u32,
        stop_height: u32,
        previous: Hash256,
        hashes: &[Hash256],
    ) {
        let n = stop_height.saturating_sub(start).saturating_add(1);
        if u32::try_from(hashes.len()).ok() != Some(n) {
            return self.ban(id, "a cfheaders of the wrong length");
        }
        let want = match start.checked_sub(1) {
            None => Some(Hash256::ZERO),
            Some(p) => self.fh.get(p).ok().flatten(),
        };
        if want != Some(previous) {
            return self.drop_peer(
                id,
                "filter headers that contradict the verified ones",
                false,
            );
        }
        let headers = fh_chain(previous, hashes);
        for (h, header) in (start..).zip(&headers) {
            if let Some(k) = checkpoint_index(h)
                && self.agreed.get(k) != Some(header)
            {
                return self.ban(id, "filter headers that miss an agreed checkpoint");
            }
        }
        if let Some(p) = self.peers.get_mut(&id) {
            p.timeouts = 0;
        }
        self.store_headers(start, &headers);
    }

    /// Append verified filter headers from `start`, and check every peer's checkpoints against
    /// them.
    fn store_headers(&mut self, start: u32, headers: &[Hash256]) {
        let mut entries = Vec::with_capacity(headers.len());
        for (h, header) in (start..).zip(headers) {
            let Some(block) = self.hash(h) else {
                return;
            };
            entries.push((block, *header));
        }
        if let Err(e) = self.fh.append(&entries) {
            return self.fail(&e);
        }
        if self
            .conflict
            .is_some_and(|c| self.verified().is_some_and(|v| v >= c))
        {
            self.conflict = None;
        }
        let mut liars = Vec::new();
        for (h, header) in (start..).zip(headers) {
            let Some(k) = checkpoint_index(h) else {
                continue;
            };
            for (id, claim) in &self.claims {
                if claim.get(k).is_some_and(|c| c != header) {
                    liars.push(*id);
                }
            }
        }
        for id in liars {
            self.ban(
                id,
                "checkpoints that contradict the verified filter headers",
            );
        }
        // A disputed checkpoint is settled once the verified chain reaches it.
        if let Some(k) = self.dispute {
            let height = u32::try_from(k)
                .ok()
                .and_then(|k| k.checked_add(1))
                .and_then(|k| k.checked_mul(CFCHECKPT_INTERVAL));
            if height.is_some_and(|h| self.verified().is_some_and(|v| v >= h)) {
                self.dispute = None;
                self.agreed.clear();
                self.claims.clear();
            }
        }
    }

    fn finish_compare(
        &mut self,
        start: u32,
        previous: Hash256,
        got: &BTreeMap<PeerId, Vec<Hash256>>,
    ) {
        if self.groups_of(got.keys()) < self.cfg.min_filter_peers {
            self.round_wait_until = self.now.ms.saturating_add(ROUND_WAIT_MS);
            return;
        }
        let lists: Vec<(&PeerId, &Vec<Hash256>)> = got.iter().collect();
        let Some((_, first)) = lists.first() else {
            return;
        };
        let differ =
            (0..first.len()).find(|i| lists.iter().any(|(_, l)| l.get(*i) != first.get(*i)));
        let Some(d) = differ else {
            let headers = fh_chain(previous, first);
            return self.store_headers(start, &headers);
        };
        // Keep what they all agree on.
        if d > 0 {
            let headers = fh_chain(previous, first.get(..d).unwrap_or_default());
            self.store_headers(start, &headers);
        }
        let Some(height) = u32::try_from(d).ok().and_then(|d| start.checked_add(d)) else {
            return;
        };
        let Some(hash) = self.hash(height) else {
            return;
        };
        let mut by_claim: BTreeMap<Hash256, Vec<PeerId>> = BTreeMap::new();
        for (id, l) in &lists {
            if let Some(c) = l.get(d) {
                by_claim.entry(*c).or_default().push(**id);
            }
        }
        let groups: Vec<Group> = by_claim
            .into_iter()
            .filter_map(|(claim, peers)| {
                let rep = *peers.first()?;
                Some(Group { claim, peers, rep })
            })
            .collect();
        tracing::info!(
            height,
            sides = groups.len(),
            "filter peers disagree; checking the block"
        );
        for g in &groups {
            self.send(
                g.rep,
                Message::GetCFilters(FilterRange {
                    filter_type: BASIC,
                    start: height,
                    stop: hash,
                }),
            );
        }
        let block_from = groups.first().map(|g| g.rep);
        if let Some(id) = block_from {
            self.send(
                id,
                Message::GetData(vec![Inv {
                    kind: InvKind::Block,
                    hash: hash.0,
                }]),
            );
        }
        self.round = Round::Resolve(Box::new(Resolve {
            height,
            hash,
            groups,
            block: None,
            block_from,
            filters: BTreeMap::new(),
            since: self.now.ms,
        }));
    }

    fn finish_resolve(&mut self) {
        let ready = match &self.round {
            Round::Resolve(r) => {
                r.block.is_some() && r.groups.iter().all(|g| r.filters.contains_key(&g.rep))
            }
            _ => false,
        };
        if !ready {
            return;
        }
        let Round::Resolve(r) = std::mem::take(&mut self.round) else {
            return;
        };
        let Some(block) = r.block.as_ref() else {
            return;
        };
        let mut bans: Vec<(PeerId, String)> = Vec::new();
        let mut left: Vec<&Group> = Vec::new();
        let mut lied_about_its_own = false;
        for g in &r.groups {
            let Some(f) = r.filters.get(&g.rep) else {
                continue;
            };
            if filter_hash(f) != g.claim {
                bans.push((
                    g.rep,
                    "a filter that does not hash to its filter header".into(),
                ));
                lied_about_its_own = true;
            } else if let Err(e) = plausible(block, f) {
                for id in &g.peers {
                    bans.push((
                        *id,
                        format!("a filter header for an impossible filter: {e}"),
                    ));
                }
            } else {
                left.push(g);
            }
        }
        let mut outvoted: Vec<PeerId> = Vec::new();
        if !lied_about_its_own && left.len() > 1 {
            // Votes by network group; the block did not settle it, so the side outvoted is
            // dropped, not banned (it may be the honest one).
            let sizes: Vec<usize> = left.iter().map(|g| self.groups_of(&g.peers)).collect();
            let Some(w) = majority(&sizes) else {
                tracing::warn!(
                    height = r.height,
                    "filter peers disagree and nothing settles it: waiting for another"
                );
                self.conflict = Some(r.height);
                self.round = Round::Conflict {
                    peers: self.peers.keys().copied().collect(),
                };
                return;
            };
            for (i, g) in left.iter().enumerate() {
                if i != w {
                    outvoted.extend(g.peers.iter().copied());
                }
            }
        }
        for (id, reason) in bans {
            self.ban(id, &reason);
        }
        for id in outvoted {
            self.drop_peer(id, "filter headers outvoted", false);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Filters and blocks
    // -----------------------------------------------------------------------------------------

    fn on_cfilter(&mut self, id: PeerId, block: BlockHash, filter: Vec<u8>) {
        if let Round::Resolve(r) = &mut self.round
            && r.hash == block
            && r.groups.iter().any(|g| g.rep == id)
            && !r.filters.contains_key(&id)
        {
            r.filters.insert(id, filter);
            return self.finish_resolve();
        }
        let Some(req) = self.filter_req.as_ref().filter(|r| r.peer == id) else {
            return;
        };
        let height = req.next;
        let end = req.end;
        if self.hash(height) != Some(block) {
            // An answer about a chain that is no longer the active one.
            return;
        }
        let previous = match height.checked_sub(1) {
            None => Some(Hash256::ZERO),
            Some(p) => self.fh.get(p).ok().flatten(),
        };
        let want = self.fh.get(height).ok().flatten();
        let (Some(previous), Some(want)) = (previous, want) else {
            self.filter_req = None;
            return;
        };
        if filter_header(&filter_hash(&filter), &previous) != want {
            self.filter_req = None;
            return self.ban(
                id,
                "a filter that does not match the verified filter headers",
            );
        }
        self.scan.put(height, block, filter);
        if height >= end {
            self.filter_req = None;
        } else if let Some(r) = self.filter_req.as_mut() {
            r.next = height.saturating_add(1);
            r.since = self.now.ms;
        }
        if let Some(p) = self.peers.get_mut(&id) {
            p.timeouts = 0;
        }
    }

    fn drive_filters(&mut self) {
        let verified = self.verified();
        for h in self.scan.advance(verified) {
            self.want_block(h);
        }
        if self.filter_req.is_some() {
            return;
        }
        let Some((start, end)) = self.scan.want(verified) else {
            return;
        };
        let candidates = self.eligible(end);
        let (Some(stop), Some(peer)) = (self.hash(end), self.pick(&candidates)) else {
            return;
        };
        self.send(
            peer,
            Message::GetCFilters(FilterRange {
                filter_type: BASIC,
                start,
                stop,
            }),
        );
        self.filter_req = Some(FilterReq {
            peer,
            next: start,
            end,
            since: self.now.ms,
        });
    }

    fn want_block(&mut self, height: u32) {
        if self.blocks.contains_key(&height) || self.fetch.contains_key(&height) {
            return;
        }
        let Some(hash) = self.hash(height) else {
            return;
        };
        self.fetch.insert(
            height,
            Fetch {
                hash,
                peer: None,
                since: 0,
                tried: BTreeSet::new(),
            },
        );
    }

    fn drive_blocks(&mut self) {
        let mut asks: BTreeMap<PeerId, Vec<Inv>> = BTreeMap::new();
        let heights: Vec<u32> = self
            .fetch
            .iter()
            .filter(|(_, f)| f.peer.is_none())
            .map(|(h, _)| *h)
            .collect();
        for h in heights {
            let Some(f) = self.fetch.get_mut(&h) else {
                continue;
            };
            let pick = |tried: &BTreeSet<PeerId>| {
                self.peers
                    .iter()
                    .filter(|(id, p)| {
                        !tried.contains(id)
                            && p.version.services & SERVICE_NETWORK != 0
                            && p.blocks_in_flight < MAX_BLOCKS_IN_FLIGHT
                    })
                    .max_by_key(|(_, p)| (p.best >= h, std::cmp::Reverse(p.blocks_in_flight)))
                    .map(|(id, _)| *id)
            };
            let mut chosen = pick(&f.tried);
            if chosen.is_none() && !f.tried.is_empty() {
                f.tried.clear();
                chosen = pick(&f.tried);
            }
            let Some(id) = chosen else {
                continue;
            };
            f.peer = Some(id);
            f.since = self.now.ms;
            asks.entry(id).or_default().push(Inv {
                kind: InvKind::Block,
                hash: f.hash.0,
            });
            if let Some(p) = self.peers.get_mut(&id) {
                p.blocks_in_flight = p.blocks_in_flight.saturating_add(1);
            }
        }
        for (id, invs) in asks {
            self.send(id, Message::GetData(invs));
        }
    }

    fn on_block(&mut self, id: PeerId, block: Block) {
        let hash = block.hash();
        let mut checked = None;
        if let Round::Resolve(r) = &self.round
            && r.hash == hash
            && r.block.is_none()
        {
            let height = r.height;
            checked = Some((height, self.check(&block, height)));
        }
        let fetched = self
            .fetch
            .iter()
            .find(|(_, f)| f.hash == hash && f.peer == Some(id))
            .map(|(h, _)| *h);
        if let Some(h) = fetched {
            if let Some(p) = self.peers.get_mut(&id) {
                p.blocks_in_flight = p.blocks_in_flight.saturating_sub(1);
            }
            let ok = match checked {
                Some((height, ok)) if height == h => ok,
                _ => self.check(&block, h),
            };
            if !ok {
                if let Some(f) = self.fetch.get_mut(&h) {
                    f.peer = None;
                    f.tried.insert(id);
                }
                return self.ban(id, "a block that does not match its header");
            }
            self.fetch.remove(&h);
            self.keep_block(h, block.clone());
        }
        if let Some((_, ok)) = checked {
            if !ok {
                return self.ban(id, "a block that does not match its header");
            }
            if let Round::Resolve(r) = &mut self.round {
                r.block = Some(block);
            }
            self.finish_resolve();
        }
    }

    /// Whether `block` is the active chain's block at `height`.
    fn check(&mut self, block: &Block, height: u32) -> bool {
        let header = match self.chain.header_at(height) {
            Ok(Some(h)) => h,
            Ok(None) => return false,
            Err(e) => {
                self.fail(&e);
                return false;
            }
        };
        match verify_block(block, &header, height, self.params) {
            Ok(()) => true,
            Err(e) => {
                tracing::debug!(height, error = %e, "block refused");
                false
            }
        }
    }

    fn keep_block(&mut self, height: u32, block: Block) {
        for tx in &block.txs {
            if let Some(b) = self.bcasts.get_mut(&tx.wtxid()) {
                b.mined = Some(height);
            }
        }
        self.block_bytes = self.block_bytes.saturating_add(block_size(&block));
        self.blocks.insert(height, Arc::new(block));
        while self.block_bytes > self.cfg.block_cache_bytes && self.blocks.len() > 1 {
            let Some((_, b)) = self.blocks.pop_first() else {
                break;
            };
            self.block_bytes = self.block_bytes.saturating_sub(block_size(&b));
        }
    }

    fn on_notfound(&mut self, id: PeerId, invs: &[Inv]) {
        for i in invs {
            if i.kind != InvKind::Block {
                continue;
            }
            for f in self.fetch.values_mut() {
                if f.hash.0 == i.hash && f.peer == Some(id) {
                    f.peer = None;
                    f.tried.insert(id);
                    if let Some(p) = self.peers.get_mut(&id) {
                        p.blocks_in_flight = p.blocks_in_flight.saturating_sub(1);
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Broadcasts
    // -----------------------------------------------------------------------------------------

    fn on_inv(&mut self, id: PeerId, invs: &[Inv]) {
        let Some(addr) = self.peers.get(&id).map(|p| p.addr) else {
            return;
        };
        let mut unknown_block = false;
        for i in invs {
            match i.kind {
                InvKind::Tx => {
                    if let Some(b) = self.bcasts.get_mut(&Wtxid(i.hash))
                        && !b.sent_addrs.contains(&addr)
                        && b.confirmed_by.is_none()
                    {
                        tracing::info!(txid = %b.txid, %addr, "broadcast seen announced by another peer");
                        b.confirmed_by = Some(addr);
                    }
                }
                InvKind::Block => {
                    if self.chain.height_of(&BlockHash(i.hash)).is_none() {
                        unknown_block = true;
                    }
                }
                InvKind::TxByTxid | InvKind::CompactBlock => {}
            }
        }
        if unknown_block
            && self
                .peers
                .get(&id)
                .is_some_and(|p| p.headers_since.is_none())
        {
            self.ask_headers(id, None);
        }
    }

    fn on_tx(&mut self, id: PeerId, tx: &Transaction) {
        let Some(addr) = self.peers.get(&id).map(|p| p.addr) else {
            return;
        };
        if let Some(b) = self.bcasts.get_mut(&tx.wtxid())
            && b.probed.contains(&id)
            && !b.sent_addrs.contains(&addr)
            && b.confirmed_by.is_none()
        {
            tracing::info!(txid = %b.txid, %addr, "broadcast served back by another peer");
            b.confirmed_by = Some(addr);
        }
    }

    fn drive_broadcasts(&mut self) {
        let live: Vec<(PeerId, SocketAddr)> =
            self.peers.iter().map(|(id, p)| (*id, p.addr)).collect();
        if live.is_empty() {
            return;
        }
        // Keep at least one peer to hear it back from.
        let target = self
            .cfg
            .broadcast_peers
            .min(live.len().saturating_sub(1))
            .max(1);
        let probe_ms = u64::try_from(self.cfg.confirm_probe.as_millis()).unwrap_or(u64::MAX);
        let now = self.now;
        let mut sends = Vec::new();
        let mut probes = Vec::new();
        for (wtxid, b) in &mut self.bcasts {
            if b.mined.is_some() {
                continue;
            }
            // Until it is mined, sent again every ten minutes, to as many peers as at first.
            if b.first_sent.is_some() && now.ms >= b.last_sent.saturating_add(REANNOUNCE_MS) {
                for (id, _) in live.iter().take(target) {
                    sends.push((*id, b.tx.clone()));
                }
                b.last_sent = now.ms;
                continue;
            }
            if b.confirmed_by.is_some() {
                continue;
            }
            let mut live_sent = live.iter().filter(|(id, _)| b.sent_to.contains(id)).count();
            for (id, addr) in &live {
                if live_sent >= target {
                    break;
                }
                if !b.sent_to.contains(id) && !b.sent_addrs.contains(addr) {
                    b.sent_to.insert(*id);
                    b.sent_addrs.insert(*addr);
                    b.first_sent.get_or_insert(now.ms);
                    b.last_sent = now.ms;
                    sends.push((*id, b.tx.clone()));
                    live_sent = live_sent.saturating_add(1);
                }
            }
            let due = b
                .first_sent
                .is_some_and(|t| now.ms >= t.saturating_add(probe_ms))
                && now.ms >= b.last_probe.saturating_add(probe_ms);
            if due
                && let Some((id, _)) = live
                    .iter()
                    .find(|(id, addr)| !b.sent_addrs.contains(addr) && !b.probed.contains(id))
            {
                b.probed.insert(*id);
                b.last_probe = now.ms;
                probes.push((*id, *wtxid));
            }
        }
        for (id, tx) in sends {
            self.send(id, Message::Tx(Box::new(tx)));
        }
        for (id, wtxid) in probes {
            self.send(
                id,
                Message::GetData(vec![Inv {
                    kind: InvKind::Tx,
                    hash: wtxid.0,
                }]),
            );
        }
        let keep_until = now.unix.saturating_sub(BROADCAST_KEEP_SECS);
        self.bcasts.retain(|_, b| b.created >= keep_until);
    }

    // -----------------------------------------------------------------------------------------
    // Connections and time
    // -----------------------------------------------------------------------------------------

    fn drive_dials(&mut self) {
        if self.peers.is_empty() {
            self.without_peers_since.get_or_insert(self.now.ms);
        } else {
            self.without_peers_since = None;
        }
        let candidates: Vec<SocketAddr> = if self.cfg.connect.is_empty() {
            let mut c = self.cfg.addnode.clone();
            c.extend(self.addrs.dial_order());
            let lonely = self
                .without_peers_since
                .is_some_and(|t| self.now.ms.saturating_sub(t) >= FIXED_SEEDS_AFTER_MS);
            if lonely || c.is_empty() {
                c.extend(self.cfg.fixed_seeds.iter().copied());
            }
            c
        } else {
            self.cfg.connect.clone()
        };
        // One connection per network group, apart from the addresses the user named.
        let named = |a: &SocketAddr| self.cfg.connect.contains(a) || self.cfg.addnode.contains(a);
        let mut groups: BTreeSet<Vec<u8>> = self
            .peers
            .values()
            .map(|p| p.addr)
            .chain(self.dialing.iter().copied())
            .filter(|a| !named(a))
            .map(|a| netgroup(&a))
            .collect();
        let limit = if self.cfg.connect.is_empty() {
            self.cfg.max_peers
        } else {
            self.cfg.connect.len()
        };
        let connected: BTreeSet<SocketAddr> = self.peers.values().map(|p| p.addr).collect();
        for a in candidates {
            if self.peers.len().saturating_add(self.dialing.len()) >= limit {
                break;
            }
            if connected.contains(&a)
                || self.dialing.contains(&a)
                || self.is_banned(&a)
                || self.retry.get(&a).is_some_and(|(at, _)| *at > self.now.ms)
            {
                continue;
            }
            if !named(&a) && !groups.insert(netgroup(&a)) {
                continue;
            }
            self.dialing.insert(a);
            self.out.push(Output::Dial(a));
        }
    }

    fn on_tick(&mut self) {
        let now = self.now.ms;
        let timeout = u64::try_from(self.cfg.request_timeout.as_millis()).unwrap_or(u64::MAX);
        let late = |since: u64| now.saturating_sub(since) > timeout;
        let silent: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| {
                p.headers_since.is_some_and(late) || now.saturating_sub(p.last_recv) > IDLE_MS
            })
            .map(|(id, _)| *id)
            .collect();
        for id in silent {
            self.drop_peer(id, "unresponsive", false);
        }
        match &self.round {
            Round::Checkpoints { since, pending, .. } | Round::Compare { since, pending, .. }
                if late(*since) =>
            {
                let slow: Vec<PeerId> = pending.iter().copied().collect();
                self.finish_round();
                for id in slow {
                    self.timed_out(id, "filter headers");
                }
            }
            Round::Range { since, peer, .. } if late(*since) => {
                let peer = *peer;
                self.round = Round::Idle;
                self.timed_out(peer, "filter headers");
            }
            Round::Resolve(r) if late(r.since) => {
                let mut slow: Vec<PeerId> = r
                    .groups
                    .iter()
                    .filter(|g| !r.filters.contains_key(&g.rep))
                    .map(|g| g.rep)
                    .collect();
                if r.block.is_none() {
                    slow.extend(r.block_from);
                }
                self.round = Round::Idle;
                for id in slow {
                    self.drop_peer(id, "did not back its filter headers", false);
                }
            }
            _ => {}
        }
        if let Some(r) = &self.filter_req
            && late(r.since)
        {
            let peer = r.peer;
            self.filter_req = None;
            self.timed_out(peer, "filters");
        }
        let mut slow = Vec::new();
        for f in self.fetch.values_mut() {
            if let Some(id) = f.peer
                && late(f.since)
            {
                f.peer = None;
                f.tried.insert(id);
                slow.push(id);
            }
        }
        for id in slow {
            if let Some(p) = self.peers.get_mut(&id) {
                p.blocks_in_flight = p.blocks_in_flight.saturating_sub(1);
            }
            self.timed_out(id, "block");
        }
        let unix = self.now.unix;
        self.banned.retain(|_, until| *until > unix);
        let due: Vec<PeerId> = self
            .peers
            .iter_mut()
            .filter(|(_, p)| p.headers_since.is_none() && p.pow_retry.is_some_and(|at| at <= now))
            .map(|(id, p)| {
                p.pow_retry = None;
                *id
            })
            .collect();
        for id in due {
            self.ask_headers(id, None);
        }
    }

    fn drive(&mut self) {
        if let Round::Conflict { peers, .. } = &self.round {
            let fresh = self
                .peers
                .iter()
                .any(|(id, p)| p.filters && !peers.contains(id));
            if fresh {
                self.round = Round::Idle;
            }
        }
        self.drive_dials();
        self.drive_filter_headers();
        self.drive_filters();
        self.drive_blocks();
        self.drive_broadcasts();
    }

    // -----------------------------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------------------------

    /// Where the client stands. Nothing counts as decided while the header chain has less work
    /// than [`LightConfig::min_chain_work`].
    pub fn status(&self) -> Status {
        let unix = self.now.unix;
        let tip = self.chain.tip();
        Status {
            peers: self.peers.len(),
            filter_peers: self.peers.values().filter(|p| p.filters).count(),
            tip: Some(tip),
            filter_headers: self.fh.last(),
            decided: if tip.work >= self.cfg.min_chain_work {
                self.scan.decided()
            } else {
                None
            },
            conflict: self.conflict,
            reorgs: self.reorgs,
            banned: self.banned.values().filter(|u| **u > unix).count(),
            error: self.failed.clone(),
            verification: self.chain.verification(unix),
        }
    }

    /// The active-chain hash at `height`.
    pub fn hash_at(&mut self, height: u32) -> Option<BlockHash> {
        self.chain.hash_at(height).ok().flatten()
    }

    /// The active-chain header at `height`.
    pub fn header_at(&mut self, height: u32) -> Option<BlockHeader> {
        self.chain.header_at(height).ok().flatten()
    }

    /// The height of a recent active-chain block.
    pub fn height_of(&self, hash: &BlockHash) -> Option<u32> {
        self.chain.height_of(hash)
    }

    /// A recent active-chain block's height, header and chain work.
    pub fn header_info(&mut self, hash: &BlockHash) -> Option<(u32, BlockHeader, U256)> {
        let height = self.chain.height_of(hash)?;
        let (header, work) = self.chain.entry_at(height).ok().flatten()?;
        Some((height, header, work))
    }

    /// Whether `height`'s filter matched a watched lock.
    pub fn is_matched(&self, height: u32) -> bool {
        self.scan.is_matched(height)
    }

    /// The verified block at `height`, if fetched.
    pub fn block(&self, height: u32) -> Option<Arc<Block>> {
        self.blocks.get(&height).cloned()
    }

    /// The lowest height a re-check matched since the last call: a wallet that has gone past it
    /// must go back to it.
    pub fn take_late(&mut self) -> Option<u32> {
        self.scan.take_late()
    }

    /// Whether a re-check of grown locks is pending.
    pub fn rechecking(&self) -> bool {
        self.scan.rechecking()
    }

    /// Whether `addr` is banned.
    pub fn is_banned(&self, addr: &SocketAddr) -> bool {
        self.banned
            .get(&ban_key(addr))
            .is_some_and(|until| *until > self.now.unix)
    }

    /// A broadcast's progress.
    pub fn broadcast_state(&self, wtxid: &Wtxid) -> Option<BroadcastState> {
        self.bcasts.get(wtxid).map(|b| BroadcastState {
            txid: b.txid,
            sent_to: b.sent_addrs.len(),
            confirmed_by: b.confirmed_by,
            mined: b.mined,
        })
    }

    /// The client's own broadcasts it takes to be in peers' mempools: not seen in a block, and
    /// either shown back by a peer it was not sent to or sent less than
    /// [`UNCONFIRMED_GRACE_SECS`] ago (a light client hears of no refusal).
    pub fn unmined(&self) -> Vec<Transaction> {
        let unix = self.now.unix;
        self.bcasts
            .values()
            .filter(|b| {
                b.mined.is_none()
                    && (b.confirmed_by.is_some()
                        || unix.saturating_sub(b.created) <= UNCONFIRMED_GRACE_SECS)
            })
            .map(|b| b.tx.clone())
            .collect()
    }

    /// The `version` this client sends to `addr`: no services, not listening, transactions
    /// announced to it (to hear its own broadcasts back).
    pub fn our_version(&self, addr: SocketAddr, nonce: u64, now: Clock) -> Version {
        Version {
            protocol: PROTOCOL_VERSION,
            services: 0,
            time: now.unix,
            receiver: addr,
            listen_port: 0,
            nonce,
            user_agent: self.cfg.user_agent.clone(),
            start_height: self.chain.tip().height,
            relay: true,
        }
    }
}

/// A block's size in memory, roughly: its weight bounds its serialized size.
fn block_size(b: &Block) -> usize {
    usize::try_from(b.weight()).unwrap_or(usize::MAX)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
