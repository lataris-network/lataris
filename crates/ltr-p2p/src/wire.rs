//! The wire format ([P2P-1]): message payloads with their caps, and framing.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use ltr_crypto::Hash256;
use ltr_crypto::hash::sha256d;
use ltr_primitives::encode::{
    Decode, DecodeError, Encode, Reader, write_compact_size, write_var_bytes,
};
use ltr_primitives::{Block, BlockHash, BlockHeader, Transaction, decode};

use crate::cmpct::{BlockTxn, CompactBlock, GetBlockTxn};
use tokio::io::{AsyncRead, AsyncReadExt};

/// Protocol version spoken by this node. 2 adds compact block relay ([P2P-17]).
pub const PROTOCOL_VERSION: u32 = 2;
/// The oldest protocol version accepted ([P2P-2]).
pub const MIN_PROTOCOL_VERSION: u32 = 1;
/// The first protocol version with compact block relay ([P2P-17]).
pub const CMPCT_PROTOCOL_VERSION: u32 = 2;
/// Service bit: serves full blocks.
pub const SERVICE_NETWORK: u64 = 1;
/// Service bit: serves only recent blocks, at least the last [`NETWORK_LIMITED_MIN_BLOCKS`]
/// below its tip; a pruning node sets it instead of [`SERVICE_NETWORK`] ([P2P-25], the bit
/// BIP159 defines).
pub const SERVICE_NETWORK_LIMITED: u64 = 1 << 10;
/// Blocks below its tip that a [`SERVICE_NETWORK_LIMITED`] peer still serves ([P2P-25]): the
/// blocks pruning always keeps ([CHAIN-5]).
pub const NETWORK_LIMITED_MIN_BLOCKS: u32 = 2_880;
/// Blocks this node leaves off the bottom of a [`SERVICE_NETWORK_LIMITED`] peer's window when it
/// asks that peer for blocks ([P2P-25]): the peer's tip may have moved on since it last told us,
/// and the oldest blocks we think it keeps may be gone.
pub const NETWORK_LIMITED_MARGIN: u32 = 10;
/// Frame header length.
pub const HEADER_LEN: usize = 24;
/// Largest payload of any message on any network: the largest cap of [`Limits::LARGEST`], the
/// limits of a network whose blocks weigh up to the consensus maximum. Each connection enforces
/// its own network's [`Limits`], which are lower on every network but regtest.
pub const MAX_PAYLOAD: usize = Limits::LARGEST.largest();
/// Bytes a `block` or `blocktxn` payload may exceed the network's maximum block weight by
/// ([P2P-1]): a block's serialized size never exceeds its weight, so this is only headroom.
pub const BLOCK_HEADROOM: usize = 4 << 10;
/// Cap of a command this node does not know ([P2P-1]): it is read, checked and skipped.
pub const UNKNOWN_CAP: usize = 4 << 10;
/// Largest payload accepted before the peer's `verack` ([P2P-2]): the largest handshake message
/// (`auth`) and room for an unknown negotiation message.
pub const HANDSHAKE_CAP: usize = if AUTH_ANSWER_LEN > UNKNOWN_CAP {
    AUTH_ANSWER_LEN
} else {
    UNKNOWN_CAP
};
/// Longest user agent.
pub const MAX_USER_AGENT: usize = 256;
/// Most addresses in `addr`.
pub const MAX_ADDRS: usize = 1_000;
/// Most entries in `inv`, `getdata`, `notfound`.
pub const MAX_INV: usize = 1_000;
/// Most headers in `headers`.
pub const MAX_HEADERS: usize = 2_000;
/// Most hashes in a `getheaders` locator: the chain's own limit (`ltr_chain::MAX_LOCATOR`, held
/// equal by a test), written out so the wire format builds without the node.
pub const MAX_LOCATOR: usize = 101;

const NETADDR_LEN: usize = 18;
const TIMED_ADDR_LEN: usize = 16 + NETADDR_LEN;
const INV_LEN: usize = 33;
const HEADER_SIZE: usize = 120;

/// Why a frame could not be read ([P2P-1]). Every variant closes the connection.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The connection failed or closed.
    #[error("connection: {0}")]
    Io(#[from] std::io::Error),
    /// The frame belongs to another network (or is not ours at all).
    #[error("wrong network magic {0:02x?}")]
    BadMagic([u8; 4]),
    /// The command field is not 1–12 lowercase letters, NUL-padded.
    #[error("malformed command field")]
    BadCommand,
    /// The payload is larger than the command allows.
    #[error("{command} payload of {len} bytes exceeds its cap of {cap}")]
    TooLarge {
        /// Command.
        command: String,
        /// Declared length.
        len: usize,
        /// Cap.
        cap: usize,
    },
    /// The checksum does not match the payload.
    #[error("{0} checksum mismatch")]
    BadChecksum(String),
    /// The encrypted transport failed ([P2P-12]–[P2P-14]).
    #[error("v2 transport: {0}")]
    Transport(#[from] crate::transport::TransportError),
}

/// A peer address: IPv4 travels as an IPv4-mapped IPv6 address.
fn encode_addr(addr: &SocketAddr, out: &mut Vec<u8>) {
    let v6 = match addr.ip() {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    };
    out.extend_from_slice(&v6.octets());
    out.extend_from_slice(&addr.port().to_le_bytes());
}

fn decode_addr(r: &mut Reader<'_>) -> Result<SocketAddr, DecodeError> {
    let v6 = Ipv6Addr::from(r.array::<16>()?);
    let ip = v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4);
    Ok(SocketAddr::new(ip, r.u16()?))
}

/// An address with when it was last seen and its services.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimedAddr {
    /// Last seen (Unix seconds).
    pub time: u64,
    /// Service bits.
    pub services: u64,
    /// Address.
    pub addr: SocketAddr,
}

impl Encode for TimedAddr {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.time.to_le_bytes());
        out.extend_from_slice(&self.services.to_le_bytes());
        encode_addr(&self.addr, out);
    }
}

impl Decode for TimedAddr {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            time: r.u64()?,
            services: r.u64()?,
            addr: decode_addr(r)?,
        })
    }
}

/// An address of any network, as `addrnet` carries it ([P2P-22]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PeerAddr {
    /// An IPv4 or IPv6 address and port.
    Ip(SocketAddr),
    /// A Tor or I2P address and port.
    Overlay(crate::overlay::Overlay, u16),
}

/// An `addrnet` entry ([P2P-22]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimedAddr2 {
    /// Last seen (Unix seconds).
    pub time: u64,
    /// Service bits.
    pub services: u64,
    /// Address.
    pub addr: PeerAddr,
}

impl TimedAddr2 {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.time.to_le_bytes());
        out.extend_from_slice(&self.services.to_le_bytes());
        let port = match self.addr {
            PeerAddr::Ip(a) => {
                match a.ip().to_canonical() {
                    IpAddr::V4(v4) => {
                        out.push(1);
                        write_var_bytes(out, &v4.octets());
                    }
                    IpAddr::V6(v6) => {
                        out.push(2);
                        write_var_bytes(out, &v6.octets());
                    }
                }
                a.port()
            }
            PeerAddr::Overlay(o, port) => {
                out.push(o.net.id());
                write_var_bytes(out, &o.key);
                port
            }
        };
        out.extend_from_slice(&port.to_le_bytes());
    }

    /// One entry; `None` for an unknown network (skipped), an error for a known one of the wrong
    /// length.
    fn decode_from(r: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        let time = r.u64()?;
        let services = r.u64()?;
        let net = r.u8()?;
        let bytes = r.var_bytes("addrnet address", 512)?;
        let port = r.u16()?;
        let wrong = || DecodeError::Invalid("an addrnet address of the wrong length");
        let addr = match net {
            1 => {
                let b: [u8; 4] = bytes.try_into().map_err(|_| wrong())?;
                PeerAddr::Ip(SocketAddr::from((b, port)))
            }
            2 => {
                let b: [u8; 16] = bytes.try_into().map_err(|_| wrong())?;
                // An IPv4-mapped address is the IPv4 address (it re-encodes as network 1).
                PeerAddr::Ip(SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::from(b)).to_canonical(),
                    port,
                ))
            }
            _ => match crate::overlay::Net::from_id(net) {
                Some(net) => {
                    let key: [u8; 32] = bytes.try_into().map_err(|_| wrong())?;
                    PeerAddr::Overlay(crate::overlay::Overlay { net, key }, port)
                }
                None => return Ok(None),
            },
        };
        Ok(Some(Self {
            time,
            services,
            addr,
        }))
    }
}

/// What an inventory entry names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvKind {
    /// A transaction, by wtxid.
    Tx,
    /// A block, by hash.
    Block,
    /// A transaction, by txid (fetching an orphan's parents, [P2P-7]).
    TxByTxid,
    /// A block, answered as `cmpctblock` (only after `sendcmpct`, [P2P-17]).
    CompactBlock,
}

/// An inventory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Inv {
    /// Kind.
    pub kind: InvKind,
    /// Hash (wtxid, block hash or txid).
    pub hash: Hash256,
}

impl Encode for Inv {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.push(match self.kind {
            InvKind::Tx => 1,
            InvKind::Block => 2,
            InvKind::TxByTxid => 3,
            InvKind::CompactBlock => 4,
        });
        out.extend_from_slice(self.hash.as_bytes());
    }
}

impl Decode for Inv {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let kind = match r.u8()? {
            1 => InvKind::Tx,
            2 => InvKind::Block,
            3 => InvKind::TxByTxid,
            4 => InvKind::CompactBlock,
            _ => return Err(DecodeError::Invalid("inventory kind")),
        };
        Ok(Self {
            kind,
            hash: r.hash()?,
        })
    }
}

/// The `version` message ([P2P-2]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// Protocol version.
    pub protocol: u32,
    /// Service bits.
    pub services: u64,
    /// Sender's clock (Unix seconds).
    pub time: u64,
    /// The receiver's address as the sender sees it.
    pub receiver: SocketAddr,
    /// The sender's listening port (0: not listening).
    pub listen_port: u16,
    /// Random; detects connections to self.
    pub nonce: u64,
    /// Software name and version.
    pub user_agent: String,
    /// Sender's best height.
    pub start_height: u32,
    /// Whether the sender wants transaction announcements.
    pub relay: bool,
}

impl Encode for Version {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.protocol.to_le_bytes());
        out.extend_from_slice(&self.services.to_le_bytes());
        out.extend_from_slice(&self.time.to_le_bytes());
        encode_addr(&self.receiver, out);
        out.extend_from_slice(&self.listen_port.to_le_bytes());
        out.extend_from_slice(&self.nonce.to_le_bytes());
        write_var_bytes(out, self.user_agent.as_bytes());
        out.extend_from_slice(&self.start_height.to_le_bytes());
        out.push(u8::from(self.relay));
    }
}

impl Decode for Version {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let protocol = r.u32()?;
        let services = r.u64()?;
        let time = r.u64()?;
        let receiver = decode_addr(r)?;
        let listen_port = r.u16()?;
        let nonce = r.u64()?;
        let user_agent = String::from_utf8(r.var_bytes("user agent", MAX_USER_AGENT)?)
            .map_err(|_| DecodeError::Invalid("user agent is not UTF-8"))?;
        let start_height = r.u32()?;
        let relay = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(DecodeError::Invalid("relay flag")),
        };
        Ok(Self {
            protocol,
            services,
            time,
            receiver,
            listen_port,
            nonce,
            user_agent,
            start_height,
            relay,
        })
    }
}

/// A peer-to-peer message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Handshake.
    Version(Version),
    /// Handshake acknowledgement.
    Verack,
    /// Liveness probe.
    Ping(u64),
    /// Liveness answer.
    Pong(u64),
    /// Ask for addresses.
    GetAddr,
    /// Addresses.
    Addr(Vec<TimedAddr>),
    /// Announcements.
    Inv(Vec<Inv>),
    /// Requests.
    GetData(Vec<Inv>),
    /// Requested items that are not available.
    NotFound(Vec<Inv>),
    /// Ask for headers.
    GetHeaders {
        /// Block locator.
        locator: Vec<BlockHash>,
        /// Last header wanted (zero: as many as allowed).
        stop: BlockHash,
    },
    /// Headers.
    Headers(Vec<BlockHeader>),
    /// A block.
    Block(Box<Block>),
    /// A transaction.
    Tx(Box<Transaction>),
    /// Peer-authentication request ([P2P-16]).
    AuthReq([u8; 32]),
    /// Peer-authentication answer ([P2P-16]): empty, or public key ‖ signature
    /// ([`AUTH_ANSWER_LEN`] bytes).
    Auth(Vec<u8>),
    /// Compact block relay is wanted, and how ([P2P-17]).
    SendCmpct {
        /// Send new blocks as `cmpctblock` at once, without a `headers` announcement first.
        high_bandwidth: bool,
        /// The compact-block version ([`crate::cmpct::CMPCT_VERSION`]).
        version: u64,
    },
    /// A compact block ([P2P-17]).
    CmpctBlock(Box<CompactBlock>),
    /// Transactions of a compact block the receiver could not rebuild ([P2P-17]).
    GetBlockTxn(GetBlockTxn),
    /// The answer to `getblocktxn` ([P2P-17]).
    BlockTxn(Box<BlockTxn>),
    /// `addrnet` is wanted instead of `addr` ([P2P-22]).
    SendAddrV2,
    /// Addresses of any network ([P2P-22]).
    AddrV2(Vec<TimedAddr2>),
    /// Ask for compact block filters ([P2P-20]).
    GetCFilters(FilterRange),
    /// One block's filter ([P2P-20]).
    CFilter {
        /// Filter type (0, basic).
        filter_type: u8,
        /// The block.
        block: BlockHash,
        /// The filter.
        filter: Vec<u8>,
    },
    /// Ask for filter hashes ([P2P-20]).
    GetCFHeaders(FilterRange),
    /// Filter hashes, with the header before the first ([P2P-20]).
    CFHeaders {
        /// Filter type.
        filter_type: u8,
        /// The last block covered.
        stop: BlockHash,
        /// The filter header of the block before the first.
        previous: Hash256,
        /// The filter hashes, in height order.
        hashes: Vec<Hash256>,
    },
    /// Ask for filter headers every 1,000 blocks ([P2P-20]).
    GetCFCheckpt {
        /// Filter type.
        filter_type: u8,
        /// The last block of interest.
        stop: BlockHash,
    },
    /// Filter headers at heights 1,000, 2,000, … ([P2P-20]).
    CFCheckpt {
        /// Filter type.
        filter_type: u8,
        /// The last block of interest.
        stop: BlockHash,
        /// The headers.
        headers: Vec<Hash256>,
    },
}

/// A `getcfilters` or `getcfheaders` request ([P2P-20]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterRange {
    /// Filter type (0, basic).
    pub filter_type: u8,
    /// First height.
    pub start: u32,
    /// The last block.
    pub stop: BlockHash,
}

/// Most filters for one `getcfilters` ([P2P-20]).
pub const MAX_CFILTERS: u32 = 1_000;
/// Most hashes in one `cfheaders` ([P2P-20]).
pub const MAX_CFHEADERS: u32 = 2_000;
/// Blocks between `cfcheckpt` entries ([P2P-20]).
pub const CFCHECKPT_INTERVAL: u32 = 1_000;
/// Service bit: the node serves compact block filters ([P2P-20]).
pub const SERVICE_FILTERS: u64 = 1 << 6;
/// Most bytes in one filter.
const MAX_FILTER: usize = 4 << 20;
/// Most entries in one `cfcheckpt`.
const MAX_CHECKPOINTS: usize = 100_000;

impl FilterRange {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.push(self.filter_type);
        out.extend_from_slice(&self.start.to_le_bytes());
        out.extend_from_slice(self.stop.as_bytes());
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            filter_type: r.u8()?,
            start: r.u32()?,
            stop: BlockHash(r.hash()?),
        })
    }
}

/// Length of a non-empty `auth` payload: an ML-DSA-65 public key and signature ([P2P-16]).
pub const AUTH_ANSWER_LEN: usize =
    ltr_crypto::mldsa::PUBLIC_KEY_LEN + ltr_crypto::mldsa::SIGNATURE_LEN;

/// Payload cap of `command` on the network with the largest blocks, or `None` if the command is
/// unknown ([P2P-1]). A connection enforces its own network's [`Limits`].
pub fn payload_cap(command: &str) -> Option<usize> {
    Limits::LARGEST.known_cap(command)
}

/// Whether a peer may send `command` before its `verack` ([P2P-2]): the handshake itself, the
/// negotiation messages sent between `version` and `verack`, and the identity proof of
/// [P2P-16]. Unknown commands are skipped at any time (a later protocol may negotiate with them).
pub fn is_handshake_command(command: &str) -> bool {
    matches!(
        command,
        "version" | "verack" | "sendaddrnet" | "authreq" | "auth"
    )
}

/// The payload caps of one network ([P2P-1]): the block-sized ones follow its maximum block
/// weight, the rest are fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Cap of `block` and `blocktxn`: the maximum block weight plus [`BLOCK_HEADROOM`].
    pub block: usize,
}

impl Limits {
    /// The limits of a network whose largest block weighs as much as consensus allows on any
    /// network.
    pub const LARGEST: Self = Self::for_block_weight(ltr_consensus::params::MAX_BLOCK_WEIGHT);

    /// The limits for blocks of at most `max_block_weight` weight units.
    #[allow(clippy::cast_possible_truncation)] // checked against usize::MAX first (const fn)
    pub const fn for_block_weight(max_block_weight: u64) -> Self {
        let weight = if max_block_weight > usize::MAX as u64 {
            usize::MAX
        } else {
            max_block_weight as usize
        };
        Self {
            block: weight.saturating_add(BLOCK_HEADROOM),
        }
    }

    /// The limits of `network`.
    pub fn for_network(network: ltr_primitives::Network) -> Self {
        Self::for_block_weight(ltr_consensus::params(network).max_block_weight)
    }

    /// Cap of `tx`: a transaction is never heavier than a block, nor than 4 MiB.
    const fn tx(self) -> usize {
        if self.block < (4 << 20) {
            self.block
        } else {
            4 << 20
        }
    }

    /// Cap of `cmpctblock`: a compact block is at most a quarter larger than its block (a short id
    /// or a prefilled index per transaction, against a 14-byte smallest transaction).
    const fn cmpctblock(self) -> usize {
        self.block.saturating_add(self.block / 4)
    }

    /// Payload cap of `command`, or `None` if the command is unknown ([P2P-1]).
    pub fn known_cap(self, command: &str) -> Option<usize> {
        Some(match command {
            "version" => 1 << 10,
            "verack" | "getaddr" | "sendaddrnet" => 0,
            "ping" | "pong" => 8,
            "addr" | "addrnet" | "inv" | "getdata" | "notfound" | "cfheaders" => 64 << 10,
            "getheaders" => 4 << 10,
            "headers" => 256 << 10,
            "block" | "blocktxn" => self.block,
            "tx" => self.tx(),
            "cfilter" | "cfcheckpt" => 4 << 20,
            "authreq" => 32,
            "auth" => AUTH_ANSWER_LEN,
            "sendcmpct" => 9,
            "cmpctblock" => self.cmpctblock(),
            "getblocktxn" => 1 << 20,
            "getcfilters" | "getcfheaders" => 37,
            "getcfcheckpt" => 33,
            _ => return None,
        })
    }

    /// The largest cap of any command.
    pub const fn largest(self) -> usize {
        let c = self.cmpctblock();
        if c > (4 << 20) { c } else { 4 << 20 }
    }
}

/// What a connection's reader does with one frame ([P2P-1], [P2P-2]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Admit {
    /// Decode the payload.
    Decode,
    /// Read and check the payload, then skip it: an unknown command, or a known one sent before
    /// the peer's `verack` (the handler scores that from the command alone).
    Skip,
}

/// What a connection's reader knows of the peer's handshake, and the caps it enforces
/// ([P2P-1], [P2P-2]). Before the peer's `verack` only handshake messages are decoded, and
/// nothing larger than [`HANDSHAKE_CAP`] is read.
#[derive(Clone, Copy, Debug)]
pub struct ReadState {
    limits: Limits,
    got_version: bool,
    handshake: bool,
}

impl ReadState {
    /// A new connection on a network with `limits`.
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            got_version: false,
            handshake: false,
        }
    }

    /// No handshake rule and the largest caps: for tools and tests that read a node's messages.
    pub const fn open() -> Self {
        Self {
            limits: Limits::LARGEST,
            got_version: true,
            handshake: true,
        }
    }

    /// The peer sent `version` and then `verack`.
    pub const fn handshake_done(&self) -> bool {
        self.handshake
    }

    /// The largest payload the next frame may have, whatever its command.
    pub const fn max_payload(&self) -> usize {
        if self.handshake {
            self.limits.largest()
        } else {
            HANDSHAKE_CAP
        }
    }

    /// The cap of `command` now, and whether to decode it.
    fn admit(&self, command: &str) -> (usize, Admit) {
        match self.limits.known_cap(command) {
            Some(cap) if self.handshake || is_handshake_command(command) => (cap, Admit::Decode),
            // A known command before the handshake: not decoded, and no larger than an unknown one.
            Some(cap) => (cap.min(UNKNOWN_CAP), Admit::Skip),
            None => (UNKNOWN_CAP, Admit::Skip),
        }
    }

    /// Check `command`'s length against its cap and note the handshake's progress. Before the
    /// handshake a handshake message is decoded here and anything else skipped; after it the
    /// payload is kept as it came, to be decoded when it is processed ([P2P-11]).
    pub(crate) fn take(
        &mut self,
        command: String,
        payload: Vec<u8>,
        size: usize,
    ) -> Result<RawReceived, FrameError> {
        let (cap, admit) = self.admit(&command);
        if payload.len() > cap {
            return Err(FrameError::TooLarge {
                command,
                len: payload.len(),
                cap,
            });
        }
        let frame = match admit {
            Admit::Skip => Frame::Decoded(Ok(None)),
            Admit::Decode if self.handshake => Frame::Raw(payload),
            Admit::Decode => {
                let message = Message::decode(&command, &payload);
                if matches!(message, Ok(Some(_))) {
                    match command.as_str() {
                        "version" => self.got_version = true,
                        "verack" if self.got_version => self.handshake = true,
                        _ => {}
                    }
                }
                Frame::Decoded(message)
            }
        };
        Ok(RawReceived {
            command,
            size,
            frame,
        })
    }
}

/// A message as a connection's reader hands it on ([P2P-11]).
#[derive(Debug)]
pub(crate) enum Frame {
    /// Decoded by the reader: a handshake message, or `Ok(None)` for one it skipped.
    Decoded(Result<Option<Message>, DecodeError>),
    /// The payload as it came, decoded when the message is processed: a message waiting to be
    /// processed holds no more memory than its bytes on the wire, however much more it would
    /// take decoded.
    Raw(Vec<u8>),
}

impl Frame {
    /// The message of `command`.
    pub(crate) fn decode(self, command: &str) -> Result<Option<Message>, DecodeError> {
        match self {
            Self::Decoded(m) => m,
            Self::Raw(payload) => Message::decode(command, &payload),
        }
    }

    /// Bytes held for it until it is processed.
    #[cfg(feature = "node")]
    pub(crate) fn held_bytes(&self) -> usize {
        match self {
            Self::Decoded(_) => 0,
            Self::Raw(payload) => payload.capacity(),
        }
    }
}

/// One frame off the wire, its payload not decoded yet ([`Frame`]).
#[derive(Debug)]
pub(crate) struct RawReceived {
    pub command: String,
    pub size: usize,
    pub frame: Frame,
}

impl RawReceived {
    fn decoded(self) -> Received {
        Received {
            message: self.frame.decode(&self.command),
            command: self.command,
            size: self.size,
        }
    }
}

fn write_hashes(out: &mut Vec<u8>, hashes: &[BlockHash]) {
    write_compact_size(out, hashes.len() as u64);
    for h in hashes {
        out.extend_from_slice(h.as_bytes());
    }
}

impl Message {
    /// The command name.
    pub const fn command(&self) -> &'static str {
        match self {
            Self::Version(_) => "version",
            Self::Verack => "verack",
            Self::Ping(_) => "ping",
            Self::Pong(_) => "pong",
            Self::GetAddr => "getaddr",
            Self::Addr(_) => "addr",
            Self::Inv(_) => "inv",
            Self::GetData(_) => "getdata",
            Self::NotFound(_) => "notfound",
            Self::GetHeaders { .. } => "getheaders",
            Self::Headers(_) => "headers",
            Self::Block(_) => "block",
            Self::Tx(_) => "tx",
            Self::AuthReq(_) => "authreq",
            Self::Auth(_) => "auth",
            Self::SendCmpct { .. } => "sendcmpct",
            Self::CmpctBlock(_) => "cmpctblock",
            Self::GetBlockTxn(_) => "getblocktxn",
            Self::BlockTxn(_) => "blocktxn",
            Self::SendAddrV2 => "sendaddrnet",
            Self::AddrV2(_) => "addrnet",
            Self::GetCFilters(_) => "getcfilters",
            Self::CFilter { .. } => "cfilter",
            Self::GetCFHeaders(_) => "getcfheaders",
            Self::CFHeaders { .. } => "cfheaders",
            Self::GetCFCheckpt { .. } => "getcfcheckpt",
            Self::CFCheckpt { .. } => "cfcheckpt",
        }
    }

    /// The payload bytes.
    pub fn payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Version(v) => v.encode_to(&mut out),
            Self::Verack | Self::GetAddr | Self::SendAddrV2 => {}
            Self::AddrV2(list) => {
                write_compact_size(&mut out, list.len() as u64);
                for a in list {
                    a.encode_to(&mut out);
                }
            }
            Self::Ping(n) | Self::Pong(n) => out.extend_from_slice(&n.to_le_bytes()),
            Self::Addr(a) => ltr_primitives::encode::write_vec(&mut out, a),
            Self::Inv(i) | Self::GetData(i) | Self::NotFound(i) => {
                ltr_primitives::encode::write_vec(&mut out, i);
            }
            Self::GetHeaders { locator, stop } => {
                write_hashes(&mut out, locator);
                out.extend_from_slice(stop.as_bytes());
            }
            Self::Headers(h) => ltr_primitives::encode::write_vec(&mut out, h),
            Self::Block(b) => b.encode_to(&mut out),
            Self::Tx(t) => t.encode_to(&mut out),
            Self::AuthReq(h) => out.extend_from_slice(h),
            Self::Auth(a) => out.extend_from_slice(a),
            Self::SendCmpct {
                high_bandwidth,
                version,
            } => {
                out.push(u8::from(*high_bandwidth));
                out.extend_from_slice(&version.to_le_bytes());
            }
            Self::CmpctBlock(c) => c.encode_to(&mut out),
            Self::GetBlockTxn(g) => g.encode_to(&mut out),
            Self::BlockTxn(b) => b.encode_to(&mut out),
            Self::GetCFilters(r) | Self::GetCFHeaders(r) => r.encode_to(&mut out),
            Self::CFilter {
                filter_type,
                block,
                filter,
            } => {
                out.push(*filter_type);
                out.extend_from_slice(block.as_bytes());
                write_var_bytes(&mut out, filter);
            }
            Self::CFHeaders {
                filter_type,
                stop,
                previous,
                hashes,
            } => {
                out.push(*filter_type);
                out.extend_from_slice(stop.as_bytes());
                out.extend_from_slice(previous.as_bytes());
                ltr_primitives::encode::write_vec(&mut out, hashes);
            }
            Self::GetCFCheckpt { filter_type, stop } => {
                out.push(*filter_type);
                out.extend_from_slice(stop.as_bytes());
            }
            Self::CFCheckpt {
                filter_type,
                stop,
                headers,
            } => {
                out.push(*filter_type);
                out.extend_from_slice(stop.as_bytes());
                ltr_primitives::encode::write_vec(&mut out, headers);
            }
        }
        out
    }

    /// Decode the payload of `command`. `Ok(None)`: unknown command (ignored, [P2P-1]).
    pub fn decode(command: &str, payload: &[u8]) -> Result<Option<Self>, DecodeError> {
        let msg = match command {
            // Bytes after `relay` are ignored: a later protocol version may append fields ([P2P-2]).
            "version" => Self::Version(Version::decode_from(&mut Reader::new(payload))?),
            "verack" => {
                Reader::new(payload).finish()?;
                Self::Verack
            }
            "getaddr" => {
                Reader::new(payload).finish()?;
                Self::GetAddr
            }
            "ping" | "pong" => {
                let n = u64::from_le_bytes(
                    payload
                        .try_into()
                        .map_err(|_| DecodeError::Invalid("nonce must be 8 bytes"))?,
                );
                if command == "ping" {
                    Self::Ping(n)
                } else {
                    Self::Pong(n)
                }
            }
            "addr" => Self::Addr(exact(payload, |r| {
                r.vec("addr", MAX_ADDRS, TIMED_ADDR_LEN)
            })?),
            "inv" => Self::Inv(exact(payload, |r| r.vec("inv", MAX_INV, INV_LEN))?),
            "getdata" => Self::GetData(exact(payload, |r| r.vec("getdata", MAX_INV, INV_LEN))?),
            "notfound" => Self::NotFound(exact(payload, |r| r.vec("notfound", MAX_INV, INV_LEN))?),
            "getheaders" => exact(payload, |r| {
                let n = r.length("locator", MAX_LOCATOR)?;
                let mut locator = Vec::with_capacity(n.min(r.remaining() / 32));
                for _ in 0..n {
                    locator.push(BlockHash(r.hash()?));
                }
                Ok(Self::GetHeaders {
                    locator,
                    stop: BlockHash(r.hash()?),
                })
            })?,
            "headers" => Self::Headers(exact(payload, |r| {
                r.vec("headers", MAX_HEADERS, HEADER_SIZE)
            })?),
            "block" => Self::Block(Box::new(decode(payload)?)),
            "tx" => Self::Tx(Box::new(decode(payload)?)),
            "authreq" => Self::AuthReq(
                payload
                    .try_into()
                    .map_err(|_| DecodeError::Invalid("authreq must be 32 bytes"))?,
            ),
            "auth" => {
                if !payload.is_empty() && payload.len() != AUTH_ANSWER_LEN {
                    return Err(DecodeError::Invalid(
                        "auth is empty or a key and a signature",
                    ));
                }
                Self::Auth(payload.to_vec())
            }
            "sendcmpct" => exact(payload, |r| {
                let high_bandwidth = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(DecodeError::Invalid("high-bandwidth flag")),
                };
                Ok(Self::SendCmpct {
                    high_bandwidth,
                    version: r.u64()?,
                })
            })?,
            "cmpctblock" => Self::CmpctBlock(Box::new(decode(payload)?)),
            "getblocktxn" => Self::GetBlockTxn(decode(payload)?),
            "blocktxn" => Self::BlockTxn(Box::new(decode(payload)?)),
            _ => return Self::decode_filters(command, payload),
        };
        Ok(Some(msg))
    }

    /// Decode a [P2P-20] message; `Ok(None)` for any other command.
    fn decode_filters(command: &str, payload: &[u8]) -> Result<Option<Self>, DecodeError> {
        let msg = match command {
            "sendaddrnet" => {
                Reader::new(payload).finish()?;
                Self::SendAddrV2
            }
            "addrnet" => Self::AddrV2(exact(payload, |r| {
                let n = r.length("addrnet", MAX_ADDRS)?;
                // An entry is at least 20 bytes: times, network, an empty address and the port.
                let mut list = Vec::with_capacity(n.min(r.remaining() / 20));
                for _ in 0..n {
                    list.extend(TimedAddr2::decode_from(r)?);
                }
                Ok(list)
            })?),
            "getcfilters" => Self::GetCFilters(exact(payload, FilterRange::decode_from)?),
            "getcfheaders" => Self::GetCFHeaders(exact(payload, FilterRange::decode_from)?),
            "cfilter" => exact(payload, |r| {
                Ok(Self::CFilter {
                    filter_type: r.u8()?,
                    block: BlockHash(r.hash()?),
                    filter: r.var_bytes("filter", MAX_FILTER)?,
                })
            })?,
            "cfheaders" => exact(payload, |r| {
                Ok(Self::CFHeaders {
                    filter_type: r.u8()?,
                    stop: BlockHash(r.hash()?),
                    previous: r.hash()?,
                    hashes: r.vec("cfheaders", MAX_CFHEADERS as usize, 32)?,
                })
            })?,
            "getcfcheckpt" => exact(payload, |r| {
                Ok(Self::GetCFCheckpt {
                    filter_type: r.u8()?,
                    stop: BlockHash(r.hash()?),
                })
            })?,
            "cfcheckpt" => exact(payload, |r| {
                Ok(Self::CFCheckpt {
                    filter_type: r.u8()?,
                    stop: BlockHash(r.hash()?),
                    headers: r.vec("cfcheckpt", MAX_CHECKPOINTS, 32)?,
                })
            })?,
            _ => return Ok(None),
        };
        Ok(Some(msg))
    }
}

fn exact<T>(
    payload: &[u8],
    f: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    let mut r = Reader::new(payload);
    let v = f(&mut r)?;
    r.finish()?;
    Ok(v)
}

fn checksum(payload: &[u8]) -> [u8; 4] {
    let h = sha256d(payload);
    let mut c = [0u8; 4];
    c.copy_from_slice(h.as_bytes().get(..4).unwrap_or(&[0; 4]));
    c
}

/// The full frame of `msg` on the network with `magic`.
pub fn frame(magic: [u8; 4], msg: &Message) -> Vec<u8> {
    let payload = msg.payload();
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&magic);
    let mut cmd = [0u8; 12];
    for (slot, b) in cmd.iter_mut().zip(msg.command().bytes()) {
        *slot = b;
    }
    out.extend_from_slice(&cmd);
    out.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    out.extend_from_slice(&checksum(&payload));
    out.extend_from_slice(&payload);
    out
}

/// A parsed frame header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// Command.
    pub command: String,
    /// Payload length.
    pub len: usize,
    /// Payload checksum.
    pub checksum: [u8; 4],
}

/// Check a command field ([P2P-1]): 1–12 lowercase ASCII letters, NUL-padded.
pub fn parse_command(raw: &[u8; 12]) -> Result<String, FrameError> {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    let (name, padding) = raw.split_at(end);
    if name.is_empty()
        || !name.iter().all(u8::is_ascii_lowercase)
        || padding.iter().any(|b| *b != 0)
    {
        return Err(FrameError::BadCommand);
    }
    Ok(String::from_utf8_lossy(name).into_owned())
}

/// Check a frame header ([P2P-1]): magic, command, and length against the command's cap on the
/// network with the largest blocks.
pub fn parse_header(buf: &[u8; HEADER_LEN], magic: [u8; 4]) -> Result<FrameHeader, FrameError> {
    parse_header_with(buf, magic, &ReadState::open())
}

/// [`parse_header`] with the caps and the handshake rule of `state` ([P2P-1], [P2P-2]).
fn parse_header_with(
    buf: &[u8; HEADER_LEN],
    magic: [u8; 4],
    state: &ReadState,
) -> Result<FrameHeader, FrameError> {
    let mut r = Reader::new(buf);
    let decode_err = |_| FrameError::BadCommand;
    let got: [u8; 4] = r.array().map_err(decode_err)?;
    if got != magic {
        return Err(FrameError::BadMagic(got));
    }
    let raw: [u8; 12] = r.array().map_err(decode_err)?;
    let command = parse_command(&raw)?;
    let len = usize::try_from(r.u32().map_err(decode_err)?).unwrap_or(usize::MAX);
    let checksum: [u8; 4] = r.array().map_err(decode_err)?;
    let (cap, _) = state.admit(&command);
    if len > cap {
        return Err(FrameError::TooLarge { command, len, cap });
    }
    Ok(FrameHeader {
        command,
        len,
        checksum,
    })
}

/// One frame off the wire.
#[derive(Debug)]
pub struct Received {
    /// Command.
    pub command: String,
    /// Payload size (for accounting).
    pub size: usize,
    /// The decoded message: `Ok(None)` for an unknown command, `Err` for a malformed payload.
    pub message: Result<Option<Message>, DecodeError>,
}

/// Read one frame, with the largest caps and no handshake rule (for tools and tests reading a
/// node's messages). Errors are fatal for the connection; a malformed payload is not an error
/// here (it is reported in [`Received::message`] so the caller can score it).
pub async fn read_frame<R: AsyncRead + Unpin>(
    r: &mut R,
    magic: [u8; 4],
) -> Result<Received, FrameError> {
    read_frame_with(r, magic, &mut ReadState::open()).await
}

/// Read one frame from a peer under `state` ([P2P-1], [P2P-2]): the length is checked against
/// the command's cap before the payload is read, and before the peer's `verack` a command other
/// than a handshake one is read (at most [`UNKNOWN_CAP`] bytes) but not decoded.
pub async fn read_frame_with<R: AsyncRead + Unpin>(
    r: &mut R,
    magic: [u8; 4],
    state: &mut ReadState,
) -> Result<Received, FrameError> {
    Ok(read_frame_raw(r, magic, state).await?.decoded())
}

/// [`read_frame_with`], the payload kept undecoded after the handshake ([`Frame`]).
pub(crate) async fn read_frame_raw<R: AsyncRead + Unpin>(
    r: &mut R,
    magic: [u8; 4],
    state: &mut ReadState,
) -> Result<RawReceived, FrameError> {
    let mut head = [0u8; HEADER_LEN];
    r.read_exact(&mut head).await?;
    let h = parse_header_with(&head, magic, state)?;
    let mut payload = vec![0u8; h.len];
    r.read_exact(&mut payload).await?;
    if checksum(&payload) != h.checksum {
        return Err(FrameError::BadChecksum(h.command));
    }
    state.take(h.command, payload, h.len + HEADER_LEN)
}

/// The decoded form of `raw` (for the v2 reader's public wrapper).
pub(crate) fn decoded(raw: RawReceived) -> Received {
    raw.decoded()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "node")]
    #[test]
    fn the_locator_limit_is_the_chains() {
        assert_eq!(MAX_LOCATOR, ltr_chain::MAX_LOCATOR);
    }
    use ltr_primitives::Network;

    const MAGIC: [u8; 4] = Network::Regtest.magic();

    fn addrv2_sample() -> Message {
        Message::AddrV2(vec![
            TimedAddr2 {
                time: 1,
                services: 1,
                addr: PeerAddr::Ip(SocketAddr::from(([1, 2, 3, 4], 47333))),
            },
            TimedAddr2 {
                time: 2,
                services: 0,
                addr: PeerAddr::Ip("[2001:db8::1]:47333".parse().unwrap()),
            },
            TimedAddr2 {
                time: 3,
                services: 1,
                addr: PeerAddr::Overlay(
                    crate::overlay::Overlay {
                        net: crate::overlay::Net::Tor,
                        key: [4; 32],
                    },
                    47333,
                ),
            },
            TimedAddr2 {
                time: 4,
                services: 1,
                addr: PeerAddr::Overlay(
                    crate::overlay::Overlay {
                        net: crate::overlay::Net::I2p,
                        key: [5; 32],
                    },
                    0,
                ),
            },
        ])
    }

    fn samples() -> Vec<Message> {
        let p = ltr_consensus::params(Network::Regtest);
        let a = TimedAddr {
            time: 7,
            services: SERVICE_NETWORK,
            addr: "127.0.0.1:47533".parse().unwrap_or_else(|_| unreachable!()),
        };
        let b = TimedAddr {
            time: 8,
            services: 0,
            addr: "[2001:db8::1]:9".parse().unwrap_or_else(|_| unreachable!()),
        };
        let inv = Inv {
            kind: InvKind::Block,
            hash: p.genesis_hash.0,
        };
        vec![
            Message::Version(Version {
                protocol: PROTOCOL_VERSION,
                services: SERVICE_NETWORK,
                time: 1,
                receiver: a.addr,
                listen_port: 47533,
                nonce: 99,
                user_agent: "/lataris:0.1.0/".into(),
                start_height: 5,
                relay: true,
            }),
            Message::Verack,
            Message::Ping(1),
            Message::Pong(2),
            Message::GetAddr,
            Message::Addr(vec![a, b]),
            Message::Inv(vec![inv]),
            Message::GetData(vec![inv]),
            Message::NotFound(vec![]),
            Message::GetHeaders {
                locator: vec![p.genesis_hash],
                stop: BlockHash::ZERO,
            },
            Message::Headers(vec![p.genesis.header]),
            Message::Block(Box::new(p.genesis.clone())),
            Message::Tx(Box::new(p.genesis.txs[0].clone())),
            Message::SendAddrV2,
            addrv2_sample(),
            Message::GetCFilters(FilterRange {
                filter_type: 0,
                start: 7,
                stop: p.genesis_hash,
            }),
            Message::CFilter {
                filter_type: 0,
                block: p.genesis_hash,
                filter: vec![2, 0xAB, 0xCD, 0xEF],
            },
            Message::GetCFHeaders(FilterRange {
                filter_type: 0,
                start: 0,
                stop: p.genesis_hash,
            }),
            Message::CFHeaders {
                filter_type: 0,
                stop: p.genesis_hash,
                previous: Hash256::from_bytes([3; 32]),
                hashes: vec![Hash256::from_bytes([4; 32]), Hash256::from_bytes([5; 32])],
            },
            Message::GetCFCheckpt {
                filter_type: 0,
                stop: p.genesis_hash,
            },
            Message::CFCheckpt {
                filter_type: 0,
                stop: p.genesis_hash,
                headers: vec![Hash256::from_bytes([6; 32])],
            },
        ]
    }

    #[tokio::test]
    async fn every_message_round_trips_through_a_frame() {
        // covers: [P2P-1]
        for m in samples() {
            let bytes = frame(MAGIC, &m);
            assert!(bytes.len() - HEADER_LEN <= payload_cap(m.command()).unwrap_or(0));
            let got = read_frame(&mut bytes.as_slice(), MAGIC)
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(got.command, m.command());
            assert_eq!(got.message.ok().flatten(), Some(m));
        }
    }

    #[test]
    fn addrv2_skips_unknown_networks_and_rejects_wrong_lengths() {
        // covers: [P2P-22]
        let entry = |net: u8, len: usize| {
            let mut e = vec![0u8; 16];
            e.push(net);
            write_var_bytes(&mut e, &vec![9; len]);
            e.extend_from_slice(&47333u16.to_le_bytes());
            e
        };
        let mut payload = vec![2];
        payload.extend(entry(6, 20)); // a future network
        payload.extend(entry(1, 4));
        match Message::decode("addrnet", &payload) {
            Ok(Some(Message::AddrV2(list))) => {
                assert_eq!(list.len(), 1);
                assert_eq!(
                    list[0].addr,
                    PeerAddr::Ip(SocketAddr::from(([9, 9, 9, 9], 47333)))
                );
            }
            other => panic!("{other:?}"),
        }
        for (net, len) in [(1, 16), (2, 4), (4, 31), (5, 33)] {
            let mut payload = vec![1];
            payload.extend(entry(net, len));
            assert!(Message::decode("addrnet", &payload).is_err(), "{net} {len}");
        }
    }

    #[tokio::test]
    async fn framing_errors() {
        // covers: [P2P-1]
        let good = frame(MAGIC, &Message::Ping(5));
        let other = frame(Network::Main.magic(), &Message::Ping(5));
        assert!(matches!(
            read_frame(&mut other.as_slice(), MAGIC).await,
            Err(FrameError::BadMagic(_))
        ));

        let mut bad = good.clone();
        bad[HEADER_LEN] ^= 1;
        assert!(matches!(
            read_frame(&mut bad.as_slice(), MAGIC).await,
            Err(FrameError::BadChecksum(_))
        ));

        let mut upper = good.clone();
        upper[4] = b'P';
        assert!(matches!(
            read_frame(&mut upper.as_slice(), MAGIC).await,
            Err(FrameError::BadCommand)
        ));
        let mut gap = good.clone();
        gap[8] = 0;
        gap[9] = b'x';
        assert!(matches!(
            read_frame(&mut gap.as_slice(), MAGIC).await,
            Err(FrameError::BadCommand)
        ));

        // A ping claiming 9 bytes is over its cap before any payload is read.
        let mut big = good.clone();
        big[16..20].copy_from_slice(&9u32.to_le_bytes());
        assert!(matches!(
            read_frame(&mut big.as_slice(), MAGIC).await,
            Err(FrameError::TooLarge { .. })
        ));

        // Unknown commands are framed fine and ignored.
        let mut unknown = good.clone();
        unknown[4..16].copy_from_slice(b"futurething\0");
        let got = read_frame(&mut unknown.as_slice(), MAGIC)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.message, Ok(None));
    }

    #[test]
    fn malformed_payloads() {
        // covers: [P2P-1]
        assert!(Message::decode("verack", &[0]).is_err(), "trailing bytes");
        assert!(Message::decode("ping", &[0; 7]).is_err());
        assert!(
            Message::decode("inv", &[1, 9]).is_err(),
            "unknown inventory kind"
        );
        // 1,001 inventory entries: over the cap, refused before reading them.
        let mut many = Vec::new();
        write_compact_size(&mut many, 1_001);
        assert!(matches!(
            Message::decode("inv", &many),
            Err(DecodeError::OverCap { .. })
        ));
        let mut v = Message::Version(Version {
            protocol: 1,
            services: 0,
            time: 0,
            receiver: SocketAddr::from(([127, 0, 0, 1], 1)),
            listen_port: 0,
            nonce: 0,
            user_agent: String::new(),
            start_height: 0,
            relay: false,
        })
        .payload();
        if let Some(last) = v.last_mut() {
            *last = 2;
        }
        assert!(
            Message::decode("version", &v).is_err(),
            "relay flag must be 0 or 1"
        );
    }

    fn version_sample() -> Message {
        Message::Version(Version {
            protocol: PROTOCOL_VERSION,
            services: SERVICE_NETWORK,
            time: 1,
            receiver: SocketAddr::from(([127, 0, 0, 1], 1)),
            listen_port: 0,
            nonce: 3,
            user_agent: "/t/".into(),
            start_height: 0,
            relay: true,
        })
    }

    /// A frame of `command` with `payload`, framed by hand (any command, any length).
    fn raw_frame(command: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut f = MAGIC.to_vec();
        let mut cmd = [0u8; 12];
        cmd[..command.len()].copy_from_slice(command);
        f.extend_from_slice(&cmd);
        f.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
        f.extend_from_slice(&checksum(payload));
        f.extend_from_slice(payload);
        f
    }

    #[test]
    fn caps_follow_the_network_block_weight() {
        // covers: [P2P-1]
        // Review H1: blocks, blocktxn and unknown commands had 32 MiB caps on every network.
        let devnet = Limits::for_network(Network::Devnet);
        assert_eq!(devnet.block, 800_000 + BLOCK_HEADROOM);
        assert_eq!(devnet.known_cap("block"), Some(804_096));
        assert_eq!(devnet.known_cap("blocktxn"), Some(804_096));
        assert_eq!(devnet.known_cap("tx"), Some(804_096));
        assert_eq!(devnet.known_cap("cmpctblock"), Some(1_005_120));
        assert_eq!(devnet.known_cap("futurething"), None);
        assert_eq!(devnet.largest(), 4 << 20);
        let regtest = Limits::for_network(Network::Regtest);
        assert_eq!(regtest.known_cap("block"), Some(16_004_096));
        assert_eq!(regtest.known_cap("tx"), Some(4 << 20));
        assert_eq!(MAX_PAYLOAD, 20_005_120);
        // A block at the network's maximum weight fits, whatever its shape: size ≤ weight.
        let p = ltr_consensus::params(Network::Main);
        assert!(p.genesis.encode().len() as u64 <= p.genesis.weight());
    }

    #[test]
    fn before_verack_only_handshake_messages_are_decoded() {
        // covers: [P2P-1] [P2P-2]
        // Review H1: every frame was decoded in the reader before the handshake.
        let mut st = ReadState::new(Limits::for_network(Network::Regtest));
        let read = |bytes: Vec<u8>, st: &mut ReadState| {
            let mut st2 = *st;
            let r = futures_lite(read_frame_with(&mut bytes.as_slice(), MAGIC, &mut st2));
            *st = st2;
            r
        };
        // A ping before the handshake is read and checked but not decoded.
        let got = read(frame(MAGIC, &Message::Ping(1)), &mut st).unwrap();
        assert_eq!((got.command.as_str(), got.message), ("ping", Ok(None)));
        // A block before the handshake may not exceed the unknown-command cap.
        let big = raw_frame(b"block", &[0; UNKNOWN_CAP + 1]);
        assert!(matches!(
            read(big, &mut st),
            Err(FrameError::TooLarge {
                cap: UNKNOWN_CAP,
                ..
            })
        ));
        // A verack before version does not end the handshake.
        let _ = read(frame(MAGIC, &Message::Verack), &mut st).unwrap();
        assert!(!st.handshake_done());
        // `version`, a negotiation message, an unknown one, then `verack`.
        let v = read(frame(MAGIC, &version_sample()), &mut st).unwrap();
        assert!(matches!(v.message, Ok(Some(Message::Version(_)))));
        let s = read(frame(MAGIC, &Message::SendAddrV2), &mut st).unwrap();
        assert_eq!(s.message, Ok(Some(Message::SendAddrV2)));
        let u = read(raw_frame(b"sendfuture", &[1, 2, 3]), &mut st).unwrap();
        assert_eq!(u.message, Ok(None));
        assert!(st.max_payload() < 8 << 10, "nothing large before verack");
        let _ = read(frame(MAGIC, &Message::Verack), &mut st).unwrap();
        assert!(st.handshake_done());
        let got = read(frame(MAGIC, &Message::Ping(1)), &mut st).unwrap();
        assert_eq!(got.message, Ok(Some(Message::Ping(1))));
        // Unknown commands stay capped after the handshake.
        let big = raw_frame(b"futurething", &[0; UNKNOWN_CAP + 1]);
        assert!(matches!(
            read(big, &mut st),
            Err(FrameError::TooLarge {
                cap: UNKNOWN_CAP,
                ..
            })
        ));
    }

    /// Run a future that never waits (an in-memory reader).
    fn futures_lite<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn version_accepts_fields_a_later_version_appends() {
        // covers: [P2P-2]
        // Review L33: trailing bytes in `version` were malformed, so a later protocol version
        // adding a field would have had its peers discouraged.
        let mut payload = version_sample().payload();
        payload.extend_from_slice(&[7, 7, 7, 7]);
        assert_eq!(
            Message::decode("version", &payload),
            Ok(Some(version_sample()))
        );
        // Other messages still decode exactly.
        assert!(Message::decode("ping", &[0; 9]).is_err());
    }
}
