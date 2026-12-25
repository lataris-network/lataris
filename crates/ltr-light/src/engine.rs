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
//! left, a strict majority of network groups wins and the others are disconnected. A tie that
//! nothing settles is a conflict: the client keeps the filter headers all agreed on below it and
//! takes none past it until a round with a filter peer from another network group settles it;
//! meanwhile the scan goes on in block mode (below), or waits there with `block_scan` off.
//!
//! **Block mode** (docs/LIGHT.md). While the filter peers connected are in fewer than
//! `min_filter_peers` network groups, the cross-check cannot be made. With `block_scan` the scan
//! then goes on from whole blocks: the next heights' blocks are fetched from any peer that serves
//! blocks, a few at a time and in order, each checked against the header chain as a block for a
//! filter round is ([`crate::block::verify_block`]), and a height is decided once its block is
//! checked and handed to the wallet whole. No filter from a single peer is believed.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ltr_consensus::Params;
use ltr_consensus::pow::U256;
use ltr_crypto::Hash256;
use ltr_p2p::identity::Fingerprint;
use ltr_p2p::overlay::Overlay;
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
/// Heights block mode fetches ahead of the scan.
const BLOCK_SCAN_AHEAD: u32 = 8;
/// How long the filter cross-check must have been impossible before block mode starts: filter
/// peers dialled at once have time to connect, and one leaving for a moment changes nothing.
const BLOCK_SCAN_AFTER_MS: u64 = 15_000;
/// How long after the wallet last asked for a block it counts as reading: block mode holds back
/// only for a wallet that is reading.
const READER_IDLE_MS: u64 = 10_000;
/// First wait before dialing an address again; it doubles up to [`MAX_RETRY_MS`].
const RETRY_MS: u64 = 2_000;
const MAX_RETRY_MS: u64 = 5 * 60 * 1_000;
/// How long without a peer before the fixed seeds are tried ([P2P-23]), and before a pinned
/// seed's address is also dialled without its pin (docs/LIGHT.md, "Who it trusts").
const FIXED_SEEDS_AFTER_MS: u64 = 60_000;
/// Addresses one pinned name may pin ([`Input::Pinned`]): a hostile DNS answer cannot pin a
/// crowd that would be dialled first.
const MAX_PINS_PER_NAME: usize = 4;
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
    /// How `dns_seeds` and pinned names are looked up: the system resolver by default. Never asked
    /// with `proxy` set.
    pub resolver: ltr_p2p::seeds::Resolver,
    /// Addresses tried when nothing else answers ([P2P-23]).
    pub fixed_seeds: Vec<SocketAddr>,
    /// Seeds that must prove their node's identity ([P2P-16], [`crate::pins`]): a connection to
    /// one of their addresses is made only if the peer does, and only such peers count as
    /// authenticated ([`Status::trust`]). The network's list by default.
    pub pinned: Vec<crate::pins::PinnedSeed>,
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
    /// Scan from whole blocks while the filter cross-check cannot be made (fewer than
    /// `min_filter_peers` network groups of filter peers). On by default; off, the scan waits
    /// for filter peers as before.
    pub block_scan: bool,
    /// Nothing is decided, in either mode, until the header chain holds this block and has at
    /// least its chain work ([`scan_checkpoint`]: main's; none on the other networks).
    pub scan_checkpoint: Option<ScanCheckpoint>,
    /// Sent in `version`.
    pub user_agent: String,
    /// Follow the header chain only: no filter headers, filters or blocks are asked for, and nothing
    /// is scanned (a miner, which needs the tip and nothing a wallet needs). Off by default.
    pub headers_only: bool,
    /// Make every connection through this SOCKS5 proxy, such as Tor's or Orbot's
    /// `127.0.0.1:9050` ([P2P-21]). IP addresses are asked of the proxy as they are and onion
    /// names by name, each connection with fresh credentials (a Tor circuit of its own), and no
    /// name is looked up on this device: DNS seeds and pinned seeds given by DNS name are skipped,
    /// and the client starts from pinned addresses, `connect`/`addnode` and the fixed seeds. A
    /// proxy that does not answer means no connection at all, never a direct one
    /// ([`Light::proxy_error`](crate::Light::proxy_error) says so).
    /// Nothing else changes: the filter headers are still cross-checked across
    /// `min_filter_peers` peers of distinct network groups, by their own addresses, where all onion
    /// services together are one group ([`crate::addrbook::netgroup`]). `None` (the default):
    /// direct connections.
    pub proxy: Option<SocketAddr>,
    /// Onion services among `connect` and `addnode`, given there by their internal addresses
    /// ([P2P-22] 5), so that they can be dialled by name through `proxy`. Pinned onion seeds
    /// ([`crate::pins::PinnedSeed::onion`]) need not be listed.
    pub overlays: Vec<Overlay>,
}

impl LightConfig {
    /// The onion services the client can dial by name, by internal address: `overlays` and the
    /// pinned onion seeds.
    pub fn onion_names(&self) -> std::collections::HashMap<std::net::IpAddr, Overlay> {
        let port = self.network.default_p2p_port();
        self.overlays
            .iter()
            .copied()
            .chain(
                self.pinned
                    .iter()
                    .filter_map(|p| p.onion(port).map(|(o, _)| o)),
            )
            .filter(|o| o.net == ltr_p2p::overlay::Net::Tor)
            .map(|o| (std::net::IpAddr::V6(o.internal_ip()), o))
            .collect()
    }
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
            resolver: ltr_p2p::seeds::Resolver::default(),
            fixed_seeds: ltr_p2p::seeds::fixed_seeds(network),
            pinned: crate::pins::pinned_seeds(network),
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
            block_scan: true,
            scan_checkpoint: scan_checkpoint(network),
            user_agent: concat!("/lataris-light:", env!("CARGO_PKG_VERSION"), "/").into(),
            headers_only: false,
            proxy: None,
            overlays: Vec::new(),
        }
    }
}

/// A block the header chain must hold, with at least its chain work, before anything is decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanCheckpoint {
    /// Its height.
    pub height: u32,
    /// Its hash.
    pub hash: BlockHash,
    /// The chain work up to and including it.
    pub work: U256,
}

/// The light client's own checkpoint of `network`, kept here, not in the consensus rules:
/// main's block 640 (2026-12-15). The testnet (devnet) and regtest have none.
pub fn scan_checkpoint(network: Network) -> Option<ScanCheckpoint> {
    match network {
        Network::Main => Some(ScanCheckpoint {
            height: 640,
            hash: BlockHash(Hash256::from_bytes(MAIN_CHECKPOINT_HASH)),
            work: U256::from(0x064a_f806_u64),
        }),
        Network::Devnet | Network::Regtest => None,
    }
}

/// Main's block 640: `aeec757434c4a2c58dab2ff3489a7f4dd14f7b20f51aa63fc214aead2b4e66f7`.
const MAIN_CHECKPOINT_HASH: [u8; 32] = [
    0xae, 0xec, 0x75, 0x74, 0x34, 0xc4, 0xa2, 0xc5, 0x8d, 0xab, 0x2f, 0xf3, 0x48, 0x9a, 0x7f, 0x4d,
    0xd1, 0x4f, 0x7b, 0x20, 0xf5, 0x1a, 0xa6, 0x3f, 0xc2, 0x14, 0xae, 0xad, 0x2b, 0x4e, 0x66, 0xf7,
];

/// How the scan decides heights now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanMode {
    /// From filters whose headers filter peers in at least `min_filter_peers` network groups
    /// agree on.
    #[default]
    Filters,
    /// From whole blocks checked against the header chain: the filter peers are in fewer
    /// network groups than the cross-check needs.
    Blocks,
    /// Neither: too few filter peers for the cross-check, and block scanning is off or has not
    /// started yet (it starts once that has lasted 15 seconds).
    WaitingForFilterPeers,
    /// Neither: the header chain does not hold the scan checkpoint with its chain work yet.
    WaitingForCheckpoint,
}

/// Whether the chain the client follows is backed by a seed that proved its identity
/// ([`LightConfig::pinned`], docs/LIGHT.md "Who it trusts").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trust {
    /// A connected pinned seed proved its identity, and the newest block it has shown is on the
    /// header chain the client follows ([`Status::verified_height`]).
    Verified,
    /// No such seed: the client syncs as before, from peers it cannot authenticate, and a wallet
    /// shows the payments it receives as not yet verified.
    #[default]
    Unverified,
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
        /// It proved the identity pinned for its address ([`Engine::pin_of`], [P2P-16]). Ignored
        /// for an address that is not pinned.
        authenticated: bool,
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
    /// The addresses one pinned seed's DNS name resolved to, each pinned to that seed's
    /// fingerprint ([`LightConfig::pinned`]); the first four are taken, and an address already
    /// pinned keeps its first pin.
    Pinned(Vec<(SocketAddr, Fingerprint)>),
    /// Watch these locks too (encoded `OutputLock`s).
    Watch(Vec<Vec<u8>>),
    /// Send this transaction.
    Broadcast(Box<Transaction>),
    /// Send this transaction again, at once, to every connected peer (a swap's stuck claim or
    /// refund).
    Rebroadcast(Box<Transaction>),
    /// Fetch the block at this height (again, if it left the cache).
    WantBlock(u32),
    /// The wallet needs every height from this one on, and none below: the scan starts there
    /// if it has not reached it yet, or goes back to it.
    ScanFrom(u32),
    /// Send this block (a miner's), if it builds on the header tip, to every connected peer known
    /// to have that tip, each followed by `getheaders`: a node takes an unrequested block that adds
    /// work ([P2P-5]) and does not announce it back to its sender, so its header comes in the
    /// answer. [`Engine::submitted`] tells how many peers it went to.
    SubmitBlock(Box<Block>),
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
    /// The last height up to which every height is decided for every watched lock. Before the
    /// scan decides a height from a start the wallet raised it to ([`Input::ScanFrom`], its next
    /// height after a restart), the height below that start: the wallet's stored progress
    /// decided it. Never above the header tip. That borrowed height is a height, not a block this
    /// run decided: no block is served for it (only from [`Status::scan_from`] on), a wallet that
    /// needs a lower height starts the scan again there (which drops it), and the wallet checks
    /// its own blocks' hashes against the header chain; `LightSource::caught_up` needs a height
    /// this run decided.
    pub decided: Option<u32>,
    /// A height where filter-header peers disagree and nothing settles it: no filter header past
    /// it is taken until a filter peer from another network group that has the header tip breaks
    /// the tie, or a reorganisation forks below it. Meanwhile the scan goes on in block mode, or
    /// waits there with [`LightConfig::block_scan`] off.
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
    /// How the scan decides heights now, or why it waits.
    pub scan: ScanMode,
    /// The first height the scan decides ([`LightConfig::scan_start`], or where the wallet
    /// asked it to start, [`Input::ScanFrom`]): nothing below is decided.
    pub scan_from: u32,
    /// Whether a pinned seed that proved its identity backs the header chain ([`Trust`]).
    pub trust: Trust,
    /// The highest block of the header chain that a connected, authenticated pinned seed has
    /// shown: a payment at or below it is on the chain that seed follows. `None` without one.
    pub verified_height: Option<u32>,
}

/// One connected peer, as the app shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerInfo {
    /// Its address.
    pub addr: SocketAddr,
    /// It proved its pinned identity ([P2P-16]).
    pub authenticated: bool,
    /// Its address is pinned (always true when `authenticated`).
    pub pinned: bool,
    /// Its network group, as the filter cross-check counts them (an IPv4 /16, an IPv6 /32).
    pub group: String,
    /// It serves compact block filters.
    pub filters: bool,
    /// The highest block of the active chain it is known to have.
    pub best: u32,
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
    /// It proved the identity pinned for its address ([P2P-16]).
    authenticated: bool,
    /// The highest block of the active chain it is known to have.
    best: u32,
    /// The newest block it has shown, when that was a block of the active chain (`None` after it
    /// showed another branch, or nothing after our locator). A found block goes only to peers
    /// whose newest block is the tip ([`Engine::submit_block`]).
    best_hash: Option<BlockHash>,
    /// Its clock minus ours when its `version` came, in seconds.
    clock: i64,
    /// It has sent all the headers it had at some point (an empty answer, or a batch short of a
    /// full one that connected): from then on its height is what it has shown, never what its
    /// `version` claimed ([`Engine::best_peer_height`]).
    shown_all: bool,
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
    /// A tie nothing settles: wait for a filter peer from a network group not in it.
    Conflict { groups: BTreeSet<Vec<u8>> },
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
    /// When it was last asked for, or last answered `notfound`.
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

impl Bcast {
    /// `tx`, queued at `unix` and not sent yet.
    fn new(tx: Transaction, unix: u64) -> Self {
        Self {
            txid: tx.txid(),
            tx,
            sent_to: BTreeSet::new(),
            sent_addrs: BTreeSet::new(),
            probed: BTreeSet::new(),
            confirmed_by: None,
            mined: None,
            first_sent: None,
            last_sent: 0,
            last_probe: 0,
            created: unix,
        }
    }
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
    /// Addresses that must prove an identity ([`LightConfig::pinned`]): the pinned IP addresses,
    /// and what pinned names resolved to ([`Input::Pinned`]); keyed by [`canonical`] address.
    pins: BTreeMap<SocketAddr, Pin>,
    /// Pinned addresses whose last dial went without the pin (while no peer at all is left).
    unpinned_last: BTreeSet<SocketAddr>,
    /// Pinned addresses dialled now without the pin: [`Engine::pin_of`] answers `None`.
    unpinned_dialing: BTreeSet<SocketAddr>,
    addrs: AddrBook,
    retry: BTreeMap<SocketAddr, (u64, u64)>,
    banned: BTreeMap<SocketAddr, u64>,
    /// Pinned addresses whose authenticated seed earned a ban, and until when: only these stop a pinned
    /// dial (a ban an unauthenticated connection earned at the seed's IP never does).
    seed_bans: BTreeMap<SocketAddr, u64>,
    /// Pinned addresses where an unauthenticated connection misbehaved, and until when: these hold back only
    /// the fallback dial without the pin, never the pinned dial.
    fallback_bans: BTreeMap<SocketAddr, u64>,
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
    /// The last height the wallet asked for a block ([`Input::WantBlock`]) and when: while it
    /// reads, block mode keeps at most half the block cache ahead of it.
    reader: Option<(u32, u64)>,
    mode: ScanMode,
    /// Since when the filter cross-check could not be made.
    no_cross_check_since: Option<u64>,
    /// The header tip the scan checkpoint was last looked for at, and whether it passed.
    checkpoint: Option<(BlockHash, bool)>,
    /// Whether the scan's start was moved once already ([`Input::ScanFrom`]): from then on it
    /// is only ever lowered.
    start_moved: bool,
    bcasts: BTreeMap<Wtxid, Bcast>,
    conflict: Option<u32>,
    reorgs: u64,
    /// The last block [`Input::SubmitBlock`] was given, and how many peers it went to.
    submitted: Option<(BlockHash, usize)>,
    /// That block, while it builds on the tip and no peer has shown the tip yet: it goes to the
    /// first peer that does, so a found block is not lost.
    waiting_block: Option<Box<Block>>,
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

/// A pinned address's identity.
#[derive(Clone, Copy, Debug)]
struct Pin {
    fp: Fingerprint,
    /// The release names the address itself (not a name's DNS answer): exempt from the
    /// one-connection-per-network-group rule, as `addnode` is.
    literal: bool,
}

/// `addr` with an IPv4-mapped IPv6 address (`[::ffff:a.b.c.d]`) written as IPv4: pins match
/// whichever way the address was learnt.
fn canonical(addr: &SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip().to_canonical(), addr.port())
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
        let mut pins = BTreeMap::new();
        let port = cfg.network.default_p2p_port();
        for seed in &cfg.pinned {
            if let Some(a) = seed.literal(port) {
                pins.entry(canonical(&a)).or_insert(Pin {
                    fp: seed.fingerprint,
                    literal: true,
                });
            }
        }
        Ok(Self {
            params: chain.params(),
            chain,
            fh,
            scan,
            peers: BTreeMap::new(),
            dialing: BTreeSet::new(),
            pins,
            unpinned_last: BTreeSet::new(),
            unpinned_dialing: BTreeSet::new(),
            addrs: AddrBook::default(),
            retry: BTreeMap::new(),
            banned: BTreeMap::new(),
            seed_bans: BTreeMap::new(),
            fallback_bans: BTreeMap::new(),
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
            reader: None,
            mode: ScanMode::Filters,
            no_cross_check_since: None,
            checkpoint: None,
            start_moved: false,
            bcasts: BTreeMap::new(),
            conflict: None,
            reorgs: 0,
            submitted: None,
            waiting_block: None,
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
            Input::Connected {
                id,
                addr,
                version,
                authenticated,
            } => self.on_connected(id, addr, version, authenticated),
            Input::Message { id, msg } => self.on_message(id, msg),
            Input::Disconnected { id } => {
                if let Some(p) = self.peers.remove(&id) {
                    tracing::debug!(peer = id, addr = %p.addr, "disconnected");
                    self.forget(id);
                    if !self.unproved_at_pin(&p) {
                        self.schedule_retry(p.addr);
                    }
                }
            }
            Input::DialFailed { addr } => {
                self.dialing.remove(&addr);
                self.unpinned_dialing.remove(&addr);
                self.addrs.failed(&addr);
                self.schedule_retry(addr);
            }
            Input::Tick => self.on_tick(),
            Input::Pinned(list) => {
                for (a, fp) in list.into_iter().take(MAX_PINS_PER_NAME) {
                    let kept = self
                        .pins
                        .entry(canonical(&a))
                        .or_insert(Pin { fp, literal: false })
                        .fp;
                    if kept != fp {
                        tracing::warn!(addr = %a, "an address pinned to two identities keeps its first");
                    }
                }
            }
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
                self.bcasts
                    .entry(wtxid)
                    .or_insert_with(|| Bcast::new(*tx, now.unix));
            }
            Input::Rebroadcast(tx) => {
                let wtxid = tx.wtxid();
                let live: Vec<(PeerId, SocketAddr)> =
                    self.peers.iter().map(|(id, p)| (*id, p.addr)).collect();
                let b = self
                    .bcasts
                    .entry(wtxid)
                    .or_insert_with(|| Bcast::new(*tx, now.unix));
                for (id, addr) in &live {
                    b.sent_to.insert(*id);
                    b.sent_addrs.insert(*addr);
                }
                if !live.is_empty() {
                    b.first_sent.get_or_insert(now.ms);
                    b.last_sent = now.ms;
                }
                let tx = b.tx.clone();
                for (id, _) in live {
                    self.send(id, Message::Tx(Box::new(tx.clone())));
                }
            }
            Input::WantBlock(h) => {
                self.reader = Some((h, now.ms));
                self.want_block(h);
            }
            Input::ScanFrom(h) => self.scan_from(h),
            Input::SubmitBlock(b) => self.submit_block(&b),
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
        let pinned = self.pins.contains_key(&canonical(&p.addr));
        let unproved = self.unproved_at_pin(&p);
        // An unauthenticated connection at a pinned address may be anyone (a man in the middle): it never gets
        // the seed's address banned, and it leaves the pinned dial's wait alone; misbehaving, it holds back the
        // fallback dial without the pin to that address for a day.
        if unproved {
            if ban {
                tracing::info!(peer = id, addr = %p.addr, reason, "unauthenticated connection at a pinned seed's address misbehaved: no fallback there for a day");
                self.fallback_bans
                    .insert(canonical(&p.addr), self.now.unix.saturating_add(BAN_SECS));
            } else {
                tracing::debug!(peer = id, addr = %p.addr, reason, "peer dropped");
            }
            self.out.push(Output::Disconnect {
                id,
                reason: reason.to_owned(),
            });
            self.forget(id);
            return;
        }
        if ban && pinned {
            self.seed_bans
                .insert(canonical(&p.addr), self.now.unix.saturating_add(BAN_SECS));
        }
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

    fn on_connected(
        &mut self,
        id: PeerId,
        addr: SocketAddr,
        version: Version,
        authenticated: bool,
    ) {
        self.dialing.remove(&addr);
        self.unpinned_dialing.remove(&addr);
        // A seed that proved its identity is refused only for a ban it earned itself.
        let pinned = self.pins.contains_key(&canonical(&addr));
        let proved = authenticated && pinned;
        let refused = if proved {
            self.seed_banned(&addr)
        } else {
            self.is_banned(&addr) || (pinned && self.fallback_banned(&addr))
        };
        if refused {
            self.out.push(Output::Disconnect {
                id,
                reason: "banned".into(),
            });
            return;
        }
        // The retry entry of a pinned address is its pinned dial's: a connection there that proved nothing does
        // not reset its wait.
        if proved || !pinned {
            self.retry.remove(&addr);
        }
        self.addrs.connected(&addr);
        let filters = version.services & SERVICE_FILTERS != 0;
        let clock = i64::try_from(i128::from(version.time) - i128::from(self.now.unix)).unwrap_or(
            if version.time > self.now.unix {
                i64::MAX
            } else {
                i64::MIN
            },
        );
        // Only a pinned address can be authenticated: the driver dials it with its pin.
        let authenticated = authenticated && self.pins.contains_key(&canonical(&addr));
        if authenticated {
            // The seed proved itself: a connection to its address that did not (made before its
            // name resolved, or without the pin while no peer was left) is a duplicate now.
            let stale: Vec<PeerId> = self
                .peers
                .iter()
                .filter(|(_, p)| !p.authenticated && canonical(&p.addr) == canonical(&addr))
                .map(|(id, _)| *id)
                .collect();
            for old in stale {
                self.drop_peer(
                    old,
                    "the seed proved its identity on another connection",
                    false,
                );
            }
        }
        tracing::debug!(peer = id, %addr, filters, authenticated, agent = %version.user_agent, clock, "connected");
        self.peers.insert(
            id,
            Peer {
                addr,
                version,
                filters,
                authenticated,
                best: 0,
                best_hash: None,
                clock,
                shown_all: false,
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
        // A conflict waits for a filter peer from a network group that was not in it
        // ([`Engine::drive`], once the peer has the header tip).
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
            p.shown_all = true;
            // Nothing after our locator, which starts below our tip: its chain ends on ours,
            // short of our tip.
            // At genesis there is no block below the tip to ask from: the empty answer says that
            // its tip is genesis too.
            if tip == 0 {
                self.set_best(id, 0, Some(self.chain.tip().hash));
                return;
            }
            let best = p.version.start_height.min(tip.saturating_sub(1));
            self.set_best(id, best, None);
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
                // Everything it had, and it connected: what it claimed no longer counts.
                p.shown_all |= !full;
            }
        }
        match result {
            Ok(Connected::Extended { to, .. }) => {
                self.set_best(id, to, Some(self.chain.tip().hash));
                if full {
                    self.ask_headers(id, None);
                }
            }
            Ok(Connected::Reorged { fork, to }) => {
                tracing::info!(fork, tip = to, "the header chain reorganised");
                self.on_reorg(fork, id);
                self.set_best(id, to, Some(self.chain.tip().hash));
                if full {
                    self.ask_headers(id, None);
                }
            }
            Ok(Connected::Weaker { more }) => {
                // Its newest block is on another branch.
                if let Some(p) = self.peers.get_mut(&id) {
                    p.best_hash = None;
                }
                if more {
                    self.ask_headers(id, branch_tip);
                }
            }
            Ok(Connected::Known) => {
                if let Some(last) = hs.last().map(BlockHeader::hash)
                    && let Some(h) = self.chain.height_of(&last)
                {
                    self.set_best(id, h, Some(last));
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

    /// `id` has the active chain's block at `height`, whose hash `hash` is its newest block
    /// (`None`: not known to be). A peer that may now take part in a filter-header step ends the
    /// wait for one; a peer that shows the tip gets a found block waiting for one.
    fn set_best(&mut self, id: PeerId, height: u32, hash: Option<BlockHash>) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.best_hash = hash;
        if height > p.best {
            p.best = height;
            self.round_wait_until = 0;
        }
        let tip = self.chain.tip().hash;
        if hash == Some(tip)
            && let Some(block) = self.waiting_block.take_if(|b| b.header.prev_hash == tip)
        {
            let block_hash = block.hash();
            tracing::info!(block = %block_hash, peer = id, "sending a block that waited for a peer on the tip");
            self.send(id, Message::Block(block));
            self.ask_headers(id, None);
            if let Some((h, n)) = &mut self.submitted
                && *h == block_hash
            {
                *n += 1;
            }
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
        // Requests for blocks off the new chain are dropped: their peers' slots are free again.
        let gone: Vec<PeerId> = self
            .fetch
            .range(fork.saturating_add(1)..)
            .filter_map(|(_, f)| f.peer)
            .collect();
        for id in gone {
            if let Some(p) = self.peers.get_mut(&id) {
                p.blocks_in_flight = p.blocks_in_flight.saturating_sub(1);
            }
        }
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
                // The network groups of the peers that took part: a peer that comes back from
                // one of them (the liar reconnecting) breaks nothing; one from another group
                // that could not take part (it connected, or had the block, too late) does.
                let groups = r
                    .groups
                    .iter()
                    .flat_map(|g| &g.peers)
                    .filter_map(|id| self.peers.get(id))
                    .map(|p| netgroup(&p.addr))
                    .collect();
                self.round = Round::Conflict { groups };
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
        let mut found = self.scan.advance(verified);
        if self.mode == ScanMode::Blocks {
            // Block mode: the next height is decided once its block is here, checked.
            loop {
                let next = self.scan.next();
                let here = self.blocks.get(&next).map(|b| b.hash());
                if here.is_none() || here != self.hash(next) || !self.scan.take_block(next) {
                    break;
                }
                found.extend(self.scan.advance(verified));
            }
        }
        for h in found {
            self.want_block(h);
        }
        if self.filter_req.is_some() {
            return;
        }
        let Some((start, end)) = self.scan.want(verified) else {
            return;
        };
        let candidates = self.eligible(end);
        if candidates.is_empty() && self.mode == ScanMode::Blocks && self.scan.rechecking() {
            // No peer can serve the filters a re-check of grown locks waits for: the heights
            // it has left are read whole instead.
            self.scan.read_rechecks_whole();
            return;
        }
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

    /// Move the scan's start ([`Input::ScanFrom`]). Lowered whenever a caller needs a height
    /// below it: the scan begins again there. Raised only once, the first time it is moved, and
    /// only to a height the scan has not reached, with nothing found still to be told (no
    /// re-check pending, no late height): the wallet's next height after a restart, even when
    /// it comes after the scan has decided some heights. The heights decided below it are
    /// forgotten (nothing is decided below the start, so the wallet is told of no gap: the next
    /// height decided is the new start) and their pending block requests dropped. Once anything
    /// has moved the start, a higher one is ignored, so callers that need different heights (the
    /// wallet at its tip, a swap's index from its birth) never make the scan go back and forth:
    /// it reads from the lowest once and goes on. A raised start counts the height below it as
    /// decided until the scan decides one ([`Scanner::raise`]); a lowered one does not.
    fn scan_from(&mut self, start: u32) {
        let lower = start < self.scan.start();
        let raise = start > self.scan.next()
            && !self.start_moved
            && !self.scan.rechecking()
            && !self.scan.has_late();
        if lower || raise {
            tracing::info!(
                from = self.scan.start(),
                to = start,
                "the scan starts again"
            );
            if raise {
                self.scan.raise(start);
            } else {
                self.scan.restart(start);
            }
            self.reader = None;
            self.start_moved = true;
        }
        if raise {
            let gone: Vec<PeerId> = self
                .fetch
                .range(..start)
                .filter_map(|(_, f)| f.peer)
                .collect();
            for id in gone {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.blocks_in_flight = p.blocks_in_flight.saturating_sub(1);
                }
            }
            self.fetch.retain(|h, _| *h >= start);
        }
    }

    /// Block mode: fetch the blocks of the next heights, at most [`BLOCK_SCAN_AHEAD`] past the
    /// scan, except those a filter can decide (a verified filter header and a filter peer to
    /// ask). While the wallet is reading blocks behind the scan, at most half the block cache is
    /// held ahead of the last one it read; a wallet that reads nothing (it waits for heights
    /// above the scan, or is gone) holds nothing back, and the cache drops what it must.
    fn drive_block_scan(&mut self) {
        if self.mode != ScanMode::Blocks {
            return;
        }
        let tip = self.chain.tip().height;
        let next = self.scan.next();
        let end = tip.min(next.saturating_add(BLOCK_SCAN_AHEAD - 1));
        if next > end {
            return;
        }
        let verified = self.verified();
        if let Some((r, at)) = self.reader
            && r < next
            && self.now.ms.saturating_sub(at) < READER_IDLE_MS
        {
            let ahead: usize = self
                .blocks
                .range(r.saturating_add(1)..)
                .map(|(_, b)| block_size(b))
                .sum();
            if ahead >= self.cfg.block_cache_bytes / 2 {
                return;
            }
        }
        for h in next..=end {
            if self.blocks.contains_key(&h) {
                continue;
            }
            if verified.is_some_and(|v| h <= v) && !self.eligible(h).is_empty() {
                continue;
            }
            self.want_block(h);
        }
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
        let timeout = u64::try_from(self.cfg.request_timeout.as_millis()).unwrap_or(u64::MAX);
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
            // Every peer was tried: ask again, but not before a request's timeout has passed
            // since the last one (a peer that answers `notfound` at once is not asked again at
            // the speed of its answers).
            if chosen.is_none()
                && !f.tried.is_empty()
                && self.now.ms >= f.since.saturating_add(timeout)
            {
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
            if self.mode == ScanMode::Blocks {
                // Decided now, before the cache can drop it to make room.
                self.scan.take_block(h);
            }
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
        // Past the budget, the blocks the wallet has gone past go first, oldest first; then
        // those it will read last. The block it asked for last stays.
        while self.block_bytes > self.cfg.block_cache_bytes && self.blocks.len() > 1 {
            let victim = match self.reader.map(|(r, _)| r) {
                Some(r) => self
                    .blocks
                    .range(..r)
                    .next()
                    .or_else(|| self.blocks.range(r.saturating_add(1)..).next_back())
                    .map(|(h, _)| *h),
                None => self.blocks.keys().next().copied(),
            };
            let Some(b) = victim.and_then(|h| self.blocks.remove(&h)) else {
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
                    f.since = self.now.ms;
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

    /// [`Input::SubmitBlock`]: `block`, if it builds on the header tip at this moment, to every
    /// connected peer whose newest shown block is that tip (its hash, not only its height), and
    /// `getheaders` after it. A peer behind the tip or on another branch is not sent it: to such a
    /// node it would be a block that adds no work, or one without its parent, held against the
    /// sender ([P2P-5]). With no such peer yet, the block waits for the first one that shows the
    /// tip, while it still builds on it.
    fn submit_block(&mut self, block: &Block) {
        let hash = block.hash();
        let tip = self.chain.tip();
        self.waiting_block = None;
        let ids: Vec<PeerId> = if block.header.prev_hash == tip.hash {
            self.peers
                .iter()
                .filter(|(_, p)| p.best_hash == Some(tip.hash))
                .map(|(id, _)| *id)
                .collect()
        } else {
            tracing::info!(block = %hash, "a block that does not build on the header tip: not sent");
            Vec::new()
        };
        tracing::info!(block = %hash, peers = ids.len(), "sending a block");
        if ids.is_empty() && block.header.prev_hash == tip.hash {
            tracing::info!(block = %hash, "no peer has shown the tip yet: the block waits for one");
            self.waiting_block = Some(Box::new(block.clone()));
        }
        for id in &ids {
            self.send(*id, Message::Block(Box::new(block.clone())));
            self.ask_headers(*id, None);
        }
        self.submitted = Some((hash, ids.len()));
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
        let lonely = self
            .without_peers_since
            .is_some_and(|t| self.now.ms.saturating_sub(t) >= FIXED_SEEDS_AFTER_MS);
        let candidates: Vec<SocketAddr> = if self.cfg.connect.is_empty() {
            // The pinned seeds, which the client stays connected to as it does to `addnode`, then the
            // addresses the user named: pinned dials first, so that a full count stops only the others.
            let mut c: Vec<SocketAddr> = self.pins.keys().copied().collect();
            c.extend(self.cfg.addnode.iter().copied());
            c.extend(self.addrs.dial_order());
            if lonely || c.is_empty() {
                c.extend(self.cfg.fixed_seeds.iter().copied());
            }
            c
        } else {
            self.cfg.connect.clone()
        };
        // One connection per network group, apart from the addresses the user named and the
        // pinned addresses the release names (a pinned name's addresses come from DNS, which
        // whoever answers for the name chooses: they keep the rule).
        let named = |a: &SocketAddr| {
            self.cfg.connect.contains(a)
                || self.cfg.addnode.contains(a)
                || self.pins.get(&canonical(a)).is_some_and(|p| p.literal)
        };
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
        // A connection to a pinned address that proved nothing does not stop the pinned dial:
        // the seed may still prove itself on a connection of its own.
        let connected: BTreeSet<SocketAddr> = self
            .peers
            .values()
            .filter(|p| p.authenticated || !self.pins.contains_key(&canonical(&p.addr)))
            .map(|p| canonical(&p.addr))
            .collect();
        for a in candidates {
            // `[::ffff:a.b.c.d]:port` is the pinned `a.b.c.d:port`.
            let pinned = self.pins.contains_key(&canonical(&a));
            let a = if pinned { canonical(&a) } else { a };
            let count = self.peers.len().saturating_add(self.dialing.len());
            // With no peer at all for a while, a pinned address is dialled without its pin every other
            // time, as an ordinary unauthenticated peer: a seed that cannot prove its identity (its key
            // lost, the encrypted transport broken on the path) then still serves the chain, and the
            // client stays unverified. Not where such a connection would be refused or misbehaved
            // (the IP banned, a fallback ban) and not above the limit: that turn is a pinned dial.
            let unpinned = pinned
                && lonely
                && !self.unpinned_last.contains(&a)
                && !self.is_banned(&a)
                && !self.fallback_banned(&a)
                && count < limit;
            // A pinned dial may take one slot above the limit: it replaces its unauthenticated
            // duplicate, or else nothing more is dialled until the count is back under the limit.
            let room = if pinned && !unpinned {
                limit.saturating_add(1)
            } else {
                limit
            };
            if count >= room {
                if pinned {
                    continue;
                }
                break;
            }
            // A pinned dial is held back only by a ban its authenticated seed earned.
            let banned = if pinned {
                self.seed_banned(&a)
            } else {
                self.is_banned(&a)
            };
            if connected.contains(&canonical(&a))
                || self.dialing.contains(&a)
                || banned
                || self.retry.get(&a).is_some_and(|(at, _)| *at > self.now.ms)
            {
                continue;
            }
            // A pinned dial to the address of a connection that proved nothing replaces it: that
            // connection's network group is its own.
            let replaces = pinned
                && self
                    .peers
                    .values()
                    .any(|p| !p.authenticated && canonical(&p.addr) == a);
            if !named(&a) && !replaces && !groups.insert(netgroup(&a)) {
                continue;
            }
            if unpinned {
                self.unpinned_last.insert(a);
                self.unpinned_dialing.insert(a);
                tracing::warn!(addr = %a, "no peer for a minute: dialling a pinned seed without its pin, unverified");
            } else if pinned {
                self.unpinned_last.remove(&a);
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
        self.seed_bans.retain(|_, until| *until > unix);
        self.fallback_bans.retain(|_, until| *until > unix);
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
        if let Round::Conflict { groups } = &self.round {
            // Only a peer the next round will ask ends the wait: one short of the header tip
            // would be left out of it, and the same tie would form again at once.
            let tip = self.chain.tip().height;
            let fresh = self
                .peers
                .values()
                .any(|p| p.filters && p.best >= tip && !groups.contains(&netgroup(&p.addr)));
            if fresh {
                self.round = Round::Idle;
            }
        }
        self.drive_dials();
        let mode = self.scan_mode();
        if mode != self.mode {
            tracing::info!(from = ?self.mode, to = ?mode, "scan mode changed");
            self.mode = mode;
        }
        if !self.cfg.headers_only {
            self.drive_filter_headers();
            self.drive_filters();
            self.drive_block_scan();
        }
        self.drive_blocks();
        self.drive_broadcasts();
    }

    /// How the scan decides heights now: from filters while filter peers in enough network
    /// groups are connected to cross-check their filter headers; from whole blocks once that
    /// has not been so for [`BLOCK_SCAN_AFTER_MS`] (when `block_scan` is on); neither while the
    /// header chain lacks the scan checkpoint.
    ///
    /// A cross-check that ended in a conflict nothing settles ([`Round::Conflict`]: the block
    /// showed no side impossible and no side has a majority of network groups) cannot be made
    /// either, until the verified filter headers reach the conflict's height (a round with a
    /// filter peer from another network group settled it) or a reorganisation forks below it
    /// ([`Engine::on_reorg`]): one peer serving false filter
    /// headers would otherwise stop the scan for as long as it stays, and a round that only
    /// forms the same tie again must not restart the wait. A conflict that can be settled never
    /// gets here (a majority, or the block, settles it in [`Round::Resolve`]), and whole blocks
    /// are checked against the header chain, so no filter peer gains from it.
    fn scan_mode(&mut self) -> ScanMode {
        let filter_peers: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.filters)
            .map(|(id, _)| *id)
            .collect();
        let unsettled = self.conflict.is_some();
        let cross_check = !unsettled && self.groups_of(&filter_peers) >= self.cfg.min_filter_peers;
        let since = if cross_check {
            self.no_cross_check_since = None;
            None
        } else {
            Some(*self.no_cross_check_since.get_or_insert(self.now.ms))
        };
        if !self.checkpoint_passed() {
            return ScanMode::WaitingForCheckpoint;
        }
        match since {
            None => ScanMode::Filters,
            Some(t)
                if self.cfg.block_scan && self.now.ms >= t.saturating_add(BLOCK_SCAN_AFTER_MS) =>
            {
                ScanMode::Blocks
            }
            Some(_) => ScanMode::WaitingForFilterPeers,
        }
    }

    /// Whether the header chain holds [`LightConfig::scan_checkpoint`] and has at least its work
    /// (always, without one). Looked up again only when the tip moves.
    fn checkpoint_passed(&mut self) -> bool {
        let Some(cp) = self.cfg.scan_checkpoint else {
            return true;
        };
        let tip = self.chain.tip();
        if let Some((at, ok)) = self.checkpoint
            && at == tip.hash
        {
            return ok;
        }
        let ok =
            tip.work >= cp.work && tip.height >= cp.height && self.hash(cp.height) == Some(cp.hash);
        self.checkpoint = Some((tip.hash, ok));
        ok
    }

    // -----------------------------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------------------------

    /// Where the client stands. Nothing counts as decided while the header chain has less work
    /// than [`LightConfig::min_chain_work`], or lacks [`LightConfig::scan_checkpoint`].
    pub fn status(&self) -> Status {
        let unix = self.now.unix;
        let tip = self.chain.tip();
        let checkpoint = self.cfg.scan_checkpoint.is_none()
            || self.checkpoint.is_some_and(|(at, ok)| ok && at == tip.hash);
        let verified_height = self.verified_height();
        Status {
            peers: self.peers.len(),
            filter_peers: self.peers.values().filter(|p| p.filters).count(),
            tip: Some(tip),
            filter_headers: self.fh.last(),
            decided: if tip.work >= self.cfg.min_chain_work && checkpoint {
                // A raised start's height below it may not be on the header chain yet.
                self.scan.decided().filter(|d| *d <= tip.height)
            } else {
                None
            },
            conflict: self.conflict,
            reorgs: self.reorgs,
            banned: self.banned.values().filter(|u| **u > unix).count(),
            error: self.failed.clone(),
            verification: self.chain.verification(unix),
            scan: if checkpoint {
                self.mode
            } else {
                ScanMode::WaitingForCheckpoint
            },
            scan_from: self.scan.start(),
            trust: if verified_height.is_some() {
                Trust::Verified
            } else {
                Trust::Unverified
            },
            verified_height,
        }
    }

    /// The highest block of the active chain that a connected, authenticated pinned seed has
    /// shown as its newest: a seed whose newest block is on another branch, or that has shown
    /// none yet, backs nothing.
    fn verified_height(&self) -> Option<u32> {
        self.peers
            .values()
            .filter(|p| p.authenticated)
            .filter_map(|p| p.best_hash.and_then(|h| self.chain.height_of(&h)))
            .max()
    }

    /// The identity the peer at `addr` must prove ([`LightConfig::pinned`]), if it is pinned and
    /// not being dialled without its pin (no peer left, [`Engine::drive_dials`]).
    pub fn pin_of(&self, addr: &SocketAddr) -> Option<Fingerprint> {
        if self.unpinned_dialing.contains(addr) {
            return None;
        }
        self.pins.get(&canonical(addr)).map(|p| p.fp)
    }

    /// The connected peers, for the app's network page.
    pub fn peer_info(&self) -> Vec<PeerInfo> {
        self.peers
            .values()
            .map(|p| PeerInfo {
                addr: p.addr,
                authenticated: p.authenticated,
                pinned: self.pins.contains_key(&canonical(&p.addr)),
                group: crate::addrbook::netgroup_name(&p.addr),
                filters: p.filters,
                best: p.best,
            })
            .collect()
    }

    /// This device's clock minus the network's, in seconds: the median of the connected peers'
    /// clocks as their `version` messages gave them (none without a peer). Headers more than two
    /// hours ahead of this clock are refused ([BLK-8]), and a node refuses a block more than two
    /// hours ahead of its own: a miner whose clock is that far off mines nothing that counts.
    pub fn clock_offset(&self) -> Option<i64> {
        let mut theirs: Vec<i64> = self.peers.values().map(|p| p.clock).collect();
        theirs.sort_unstable();
        theirs
            .get(theirs.len() / 2)
            .map(|median| median.saturating_neg())
    }

    /// How many peers the block `hash` went to, if it was the last one [`Input::SubmitBlock`]
    /// was given (0: it was not sent).
    pub fn submitted(&self, hash: &BlockHash) -> Option<usize> {
        self.submitted.filter(|(h, _)| h == hash).map(|(_, n)| n)
    }

    /// What a block on top of the header tip must carry ([`crate::headers::NextBlock`]).
    pub fn next_block(&mut self) -> Result<crate::headers::NextBlock, HeaderError> {
        self.chain.next_block()
    }

    /// The highest height a connected peer has: until it has sent all the headers it had, the
    /// higher of the height its `version` announced and what it has shown; from then on what it
    /// has shown alone, so a peer that claims a height it never shows holds no one back.
    pub fn best_peer_height(&self) -> Option<u32> {
        self.peers
            .values()
            .map(|p| {
                if p.shown_all {
                    p.best
                } else {
                    p.version.start_height.max(p.best)
                }
            })
            .max()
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

    /// Whether the wallet must read the block at `height` whole: its filter matched a watched
    /// lock, or it was decided by its block.
    pub fn is_matched(&self, height: u32) -> bool {
        self.scan.is_matched(height) || self.scan.is_whole(height)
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

    /// Whether `p` is a connection at a pinned address that did not prove the pinned identity.
    fn unproved_at_pin(&self, p: &Peer) -> bool {
        !p.authenticated && self.pins.contains_key(&canonical(&p.addr))
    }

    /// Whether an unauthenticated connection at the pinned `addr` misbehaved: no fallback dial there.
    fn fallback_banned(&self, addr: &SocketAddr) -> bool {
        self.fallback_bans
            .get(&canonical(addr))
            .is_some_and(|until| *until > self.now.unix)
    }

    /// Whether the seed pinned at `addr` earned a ban while authenticated.
    fn seed_banned(&self, addr: &SocketAddr) -> bool {
        self.seed_bans
            .get(&canonical(addr))
            .is_some_and(|until| *until > self.now.unix)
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
