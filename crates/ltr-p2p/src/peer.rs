//! Per-peer state, owned by the message handler.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use ltr_crypto::Hash256;
use ltr_primitives::BlockHash;

use crate::io::{PeerId, PeerIo};
use crate::util::{BoundedSet, TokenBucket};
use crate::wire::{Frame, Inv, Limits, Message, Version, frame};

/// A peer's messages are processed only while its send queue is below this; the rest wait, and
/// count against what it may send ([P2P-11]).
pub(crate) const SERVE_SEND_QUEUE: usize = 8 << 20;
/// Blocks in flight per peer ([P2P-5]).
pub(crate) const MAX_BLOCKS_IN_FLIGHT: usize = 16;
/// Messages a peer may have processed per second, and in a burst ([P2P-11]); more wait.
pub(crate) const MESSAGES_PER_SEC: u64 = 1_000;
/// See [`MESSAGES_PER_SEC`].
pub(crate) const MESSAGE_BURST: u64 = 5_000;
/// `getblocktxn` requests remembered per peer, so its `blocktxn` answers are known as answers.
const BLOCKTXN_ASKED: usize = 8;

/// The largest send queue before a peer is dropped ([P2P-11]): the processing limit, plus room
/// for the one reply that crosses it and the announcements that arrive meanwhile (two blocks).
pub(crate) const fn max_send_queue(serve_send_queue: usize, limits: Limits) -> usize {
    serve_send_queue.saturating_add(limits.block.saturating_mul(2))
}

/// A message received but not processed yet: the peer's send queue was full, it had requests
/// waiting, or it was over its message rate ([P2P-11]).
pub(crate) struct Held {
    pub command: String,
    pub size: usize,
    /// Undecoded after the handshake: held at its size on the wire.
    pub frame: Frame,
}

/// How a connection came about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnKind {
    /// The peer connected to us.
    Inbound,
    /// We connected to an address from the address manager.
    Outbound,
    /// We connected because the operator asked (`--connect`, `--addnode`, `addnode`).
    Manual,
    /// We connected to an address from the address manager for blocks and headers only
    /// ([P2P-18]).
    BlockRelay,
    /// We connected to test an address, and hang up after the handshake ([P2P-18]).
    Feeler,
}

impl ConnKind {
    /// Name used in `getpeerinfo`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
            Self::Manual => "manual",
            Self::BlockRelay => "block-relay-only",
            Self::Feeler => "feeler",
        }
    }

    /// Whether transactions and addresses travel on this connection: false where we sent
    /// `version.relay = 0` ([P2P-18]).
    pub const fn relays(self) -> bool {
        !matches!(self, Self::BlockRelay | Self::Feeler)
    }

    /// Made automatically from the address manager (one per group, [P2P-9]).
    pub const fn is_automatic_outbound(self) -> bool {
        matches!(self, Self::Outbound | Self::BlockRelay | Self::Feeler)
    }
}

/// One connected peer.
#[allow(clippy::struct_excessive_bools)] // independent protocol flags, not a state machine
pub(crate) struct Peer {
    pub id: PeerId,
    pub addr: SocketAddr,
    pub kind: ConnKind,
    pub io: PeerIo,
    magic: [u8; 4],
    pub connected_at: Instant,
    pub connected_unix: u64,
    /// Our `version` nonce (outbound: detects connecting to ourselves).
    pub local_nonce: u64,
    /// Their `version`, once received.
    pub version: Option<Version>,
    /// Their clock minus ours when their `version` arrived, in seconds ([OPS-1]).
    pub time_offset: Option<i64>,
    pub got_verack: bool,
    pub handshake_done: bool,
    /// Set when the peer is to be dropped; the reason is logged.
    pub disconnect: Option<String>,
    pub score: u32,
    pub last_recv: Instant,
    pub bytes_sent: u64,
    pub bytes_recv: u64,
    pub next_ping: Instant,
    pub ping_sent: Option<(u64, Instant)>,
    pub last_rtt: Option<Duration>,
    /// The lowest round trip measured ([P2P-29]).
    pub min_rtt: Option<Duration>,
    /// When the peer last sent a transaction the mempool accepted ([P2P-29]).
    pub last_tx: Option<Instant>,
    /// Inbound on the onion listener ([P2P-27]): an onion peer, whatever address Tor connected
    /// from.
    pub onion_inbound: bool,
    /// The best header the peer is known to have.
    pub best_known: Option<BlockHash>,
    /// The last header we told the peer about.
    pub sent_tip: Option<BlockHash>,
    pub unconnecting_headers: u32,
    pub blocks_in_flight: HashMap<BlockHash, Instant>,
    pub known_txs: BoundedSet<Hash256>,
    pub tx_queue: Vec<Hash256>,
    pub relay: bool,
    /// The peer sent `getaddr` or `addr`, so addresses are forwarded to it ([P2P-8]).
    pub addr_relay: bool,
    /// The peer sent `sendaddrnet` during the handshake: it gets `addrnet` ([P2P-22]).
    pub wants_addrv2: bool,
    /// When the peer last delivered a block that became our tip ([P2P-18] step 4).
    pub last_block: Option<Instant>,
    /// Its low-work header chain being checked before it is stored ([P2P-19]).
    pub presync: Option<Box<crate::presync::Presync>>,
    /// A `headers` message was set aside for want of proof-of-work budget ([P2P-30]): the peer is
    /// asked again once this time has passed.
    pub pow_deferred: Option<Instant>,
    pub getaddr_answered: bool,
    pub addr_bucket: TokenBucket,
    pub inv_bucket: TokenBucket,
    pub pending_getdata: VecDeque<Inv>,
    /// Blocks whose filters a `getcfilters` asked for, served like `getdata` ([P2P-20]).
    pub pending_cfilters: VecDeque<BlockHash>,
    /// Blocks of the filter index its requests for filter headers read ([P2P-20]): charged as they are
    /// answered; while any are owed, its next messages wait.
    pub filter_reads: TokenBucket,
    /// Its request for filter headers, the first message held, waits until then: what all peers together may have
    /// read was spent when it came ([P2P-20]).
    pub filter_wait: Option<Instant>,
    /// Bytes received while `pending_getdata` was not empty: they count as unprocessed until it
    /// empties, so a peer that requests faster than it reads is stopped at the read budget
    /// ([P2P-11]).
    pub held_recv: usize,
    /// Known once the connection has negotiated it ([P2P-14]).
    pub transport: Option<crate::io::Transport>,
    /// Outbound to a pinned peer: the fingerprint it must prove ([P2P-16]).
    pub pin: Option<crate::identity::Fingerprint>,
    /// The pinned peer proved its identity.
    pub authenticated: bool,
    /// A message from the peer was processed: `authreq` is answered only as the first ([P2P-16] 2).
    pub processed_any: bool,
    /// Inbound: the peer asked this node for the proof of its identity and got it ([P2P-16] 2), so it
    /// dialled this node as a pinned peer.
    pub proved_identity: bool,
    /// The peer sent `sendcmpct` ([P2P-17]); `Some(true)`: it wants new blocks pushed as
    /// `cmpctblock` at once.
    pub cmpct: Option<bool>,
    /// We asked this peer to push compact blocks to us.
    pub asked_high_bandwidth: bool,
    /// Messages waiting to be processed, in order ([P2P-11]).
    pub held: VecDeque<Held>,
    /// [P2P-11]: messages processed per second.
    pub msg_bucket: TokenBucket,
    /// The send queue at which the peer is dropped ([`max_send_queue`]).
    pub max_send_queue: usize,
    /// The send queue passed [`Self::max_send_queue`] ([P2P-10]).
    pub send_overflow: bool,
    /// Blocks we sent `getblocktxn` for, newest last ([P2P-17]).
    pub blocktxn_asked: VecDeque<BlockHash>,
    /// Blocks extending the tip this peer stalled on: asked from others until the tip moves
    /// ([P2P-5]).
    pub stalled: HashSet<BlockHash>,
}

impl Peer {
    #[allow(clippy::too_many_arguments)] // plain field initialisation
    pub(crate) fn new(
        id: PeerId,
        addr: SocketAddr,
        kind: ConnKind,
        io: PeerIo,
        magic: [u8; 4],
        local_nonce: u64,
        now: Instant,
        unix: u64,
        max_send_queue: usize,
        filter_reads: (u64, u64),
    ) -> Self {
        Self {
            id,
            addr,
            kind,
            io,
            magic,
            connected_at: now,
            connected_unix: unix,
            local_nonce,
            version: None,
            time_offset: None,
            got_verack: false,
            handshake_done: false,
            disconnect: None,
            score: 0,
            last_recv: now,
            bytes_sent: 0,
            bytes_recv: 0,
            next_ping: now,
            ping_sent: None,
            last_rtt: None,
            min_rtt: None,
            last_tx: None,
            onion_inbound: false,
            best_known: None,
            sent_tip: None,
            unconnecting_headers: 0,
            blocks_in_flight: HashMap::new(),
            known_txs: BoundedSet::new(50_000),
            tx_queue: Vec::new(),
            relay: false,
            addr_relay: false,
            wants_addrv2: false,
            last_block: None,
            presync: None,
            pow_deferred: None,
            getaddr_answered: false,
            // [P2P-8]: 0.1 addresses per second, burst 1,000.
            addr_bucket: TokenBucket::new(100, 1_000, now),
            // [P2P-11]: 100 transaction announcements per second, burst 5,000.
            inv_bucket: TokenBucket::new(100_000, 5_000, now),
            pending_getdata: VecDeque::new(),
            pending_cfilters: VecDeque::new(),
            filter_reads: TokenBucket::new(
                filter_reads.0.saturating_mul(1_000),
                filter_reads.1,
                now,
            ),
            filter_wait: None,
            held_recv: 0,
            transport: None,
            pin: None,
            authenticated: false,
            processed_any: false,
            proved_identity: false,
            cmpct: None,
            asked_high_bandwidth: false,
            held: VecDeque::new(),
            msg_bucket: TokenBucket::new(MESSAGES_PER_SEC * 1_000, MESSAGE_BURST, now),
            max_send_queue,
            send_overflow: false,
            blocktxn_asked: VecDeque::new(),
            stalled: HashSet::new(),
        }
    }

    /// Whether the peer's next message may be processed now ([P2P-11]): no requests of its own
    /// waiting, its send queue below `serve_limit` (from the handshake on), its reads of the filter
    /// index paid for ([P2P-20]), and a token for its message rate (taken when the rest allows).
    pub(crate) fn ready(&mut self, serve_limit: usize, now: Instant) -> bool {
        let busy = self.handshake_done
            && (self.has_requests_waiting() || self.io.send_queued() >= serve_limit)
            || !self.filter_reads.has(0, now)
            || self.filter_wait.is_some_and(|until| now < until);
        !busy && self.msg_bucket.take(now)
    }

    /// Requests of the peer not served yet: `getdata` items or filters.
    pub(crate) fn has_requests_waiting(&self) -> bool {
        !self.pending_getdata.is_empty() || !self.pending_cfilters.is_empty()
    }

    /// Once its requests are all served, let the reader count what the peer sent meanwhile as
    /// processed ([P2P-11]).
    pub(crate) fn release_held_recv(&mut self) {
        if !self.has_requests_waiting() && self.held_recv > 0 {
            self.io.consumed(std::mem::take(&mut self.held_recv));
        }
    }

    /// Remember a `getblocktxn` sent for `block`.
    pub(crate) fn asked_blocktxn(&mut self, block: BlockHash) {
        if self.blocktxn_asked.len() >= BLOCKTXN_ASKED {
            self.blocktxn_asked.pop_front();
        }
        self.blocktxn_asked.push_back(block);
    }

    /// Whether a `blocktxn` for `block` answers one of our requests (forgetting the request).
    pub(crate) fn answered_blocktxn(&mut self, block: &BlockHash) -> bool {
        match self.blocktxn_asked.iter().position(|b| b == block) {
            Some(i) => self.blocktxn_asked.remove(i).is_some(),
            None => false,
        }
    }

    /// Queue `msg`. A peer whose send queue passes [`Self::max_send_queue`] is marked for
    /// disconnection, and nothing more is queued for it ([P2P-11]).
    pub(crate) fn send(&mut self, msg: &Message) {
        if self.disconnect.is_some() {
            return;
        }
        let bytes = frame(self.magic, msg);
        self.bytes_sent = self.bytes_sent.saturating_add(bytes.len() as u64);
        if !self.io.send(bytes) {
            self.disconnect = Some("connection closed".into());
        } else if self.io.send_queued() > self.max_send_queue {
            self.send_overflow = true;
            self.disconnect = Some(format!("send queue over {} bytes", self.max_send_queue));
        }
    }

    /// Mark for disconnection (keeps the first reason).
    pub(crate) fn drop_with(&mut self, reason: impl Into<String>) {
        if self.disconnect.is_none() {
            self.disconnect = Some(reason.into());
        }
    }

    /// The address the peer accepts connections on, if it said it listens. Never for an onion
    /// peer ([P2P-27]): its connection's address is the local Tor daemon's.
    pub(crate) fn listen_addr(&self) -> Option<SocketAddr> {
        if self.onion_inbound {
            return None;
        }
        let port = self.version.as_ref()?.listen_port;
        (port != 0).then(|| SocketAddr::new(self.addr.ip(), port))
    }
}
