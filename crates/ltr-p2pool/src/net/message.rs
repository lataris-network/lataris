//! The messages of the share network (§8.2), with their exact encodings and limits. `version`, `verack`, `ping`, `pong`,
//! `getaddr` and `addr` are SPEC §7's ([P2P-2], [P2P-8]), encoded by `ltr-p2p`'s own code; the rest are the share
//! network's. A payload is decoded exactly ([SER-5]): nothing may be left over, every count is checked against its cap
//! before anything is read, and no allocation is larger than the bytes that arrived justify.

use std::sync::Arc;

use ltr_p2p::wire::{Limits, MAX_ADDRS, MAX_LOCATOR, TimedAddr, UNKNOWN_CAP, Version};
use ltr_primitives::encode::{Reader, write_vec};

use ltr_primitives::{
    Block, BlockHash, BlockHeader, Decode, DecodeError, Encode, HEADER_SIZE, Network, decode,
};

use crate::ShareId;
use crate::params::MAX_SHARE_MESSAGE;
use crate::share::{Share, decode_message};

/// The share network's own protocol version (`version.protocol`). It has nothing to do with a Lataris node's.
pub const PROTOCOL: u32 = 1;

/// The most ids in a `shareinv`.
pub const MAX_SHAREINV: usize = 256;
/// The most shares in the answer to one `getshares`, uncles included.
pub const MAX_ANSWER: usize = 500;
/// The most ids in a locator ([P2P-4]).
pub const MAX_SHARE_LOCATOR: usize = MAX_LOCATOR;
/// The most headers in a `mainhdrs`.
pub const MAX_MAIN_HEADERS: u8 = 32;
/// The largest payload before the handshake is done; every handshake message is far smaller.
pub const HANDSHAKE_CAP: usize = UNKNOWN_CAP;

/// A main block as it travels, known to decode. Read into its parts it takes up to ten times the memory, so that is done
/// only when it is looked at, and all peers it is sent to share one copy.
#[derive(Clone, PartialEq, Eq)]
pub struct RawBlock(Arc<[u8]>);

impl RawBlock {
    /// The encoding of `block`.
    pub fn new(block: &Block) -> Self {
        Self(block.encode().into())
    }

    /// The block; always there, since nothing that does not decode gets in.
    pub fn read(&self) -> Option<Block> {
        decode(&self.0).ok()
    }

    /// Its encoding.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }

    fn check(bytes: &[u8]) -> Result<Self, DecodeError> {
        decode::<Block>(bytes)?;
        Ok(Self(bytes.into()))
    }
}

impl std::fmt::Debug for RawBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RawBlock({} bytes)", self.0.len())
    }
}

/// A message of the share network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Handshake ([P2P-2]): `services` is 0, `start_height` the sender's best share height, `relay` whether new shares are
    /// to be pushed to the sender.
    Version(Version),
    /// Handshake acknowledgement.
    Verack,
    /// Liveness probe.
    Ping(u64),
    /// Its answer.
    Pong(u64),
    /// Ask for addresses.
    GetAddr,
    /// Addresses.
    Addr(Vec<TimedAddr>),
    /// The sender has these shares.
    ShareInv(Vec<ShareId>),
    /// Asks for the shares after the last one both have, up to and including `stop`.
    GetShares {
        /// Ids of the asker's chain, newest first, ending with the chain id.
        locator: Vec<ShareId>,
        /// The share the answer ends with, on whatever branch it is; the chain id: the answerer's best share.
        stop: ShareId,
    },
    /// The answer to one `getshares`: the ids of the shares that follow, each as a `share` message, in this order.
    /// Empty: there is nothing to send.
    Shares(Vec<ShareId>),
    /// A share, new or as part of an answer.
    Share(Box<Share>),
    /// Asks for a share's whole main block (§7.3).
    GetFullBlock(ShareId),
    /// A share that is a main block, with the block (§7.3); new, or as an answer.
    FullBlock(Box<Share>, RawBlock),
    /// Asks for headers of the main chain, on whatever branch: a share names one the asker's main chain does not have
    /// (§5.7, rule 1).
    GetMainHeaders {
        /// The last header wanted.
        last: BlockHash,
        /// How many, 1 to [`MAX_MAIN_HEADERS`]: `last` and its nearest ancestors.
        most: u8,
    },
    /// The answer.
    MainHeaders {
        /// The header asked for: a peer can be asked for several at once.
        last: BlockHash,
        /// Headers that follow one another, the oldest first, up to `last`. Empty: the peer does not have it. `None`: it
        /// cannot tell now, and may be asked again.
        headers: Option<Vec<BlockHeader>>,
    },
    /// Asks for the main block a share's main block is built on: the asker's main chain cannot take the one without the
    /// other (§7.3).
    GetMainBlock(BlockHash),
    /// The answer.
    MainBlock(RawBlock),
}

impl Encode for Message {
    fn encode_to(&self, out: &mut Vec<u8>) {
        match self {
            Self::Version(v) => v.encode_to(out),
            Self::Verack | Self::GetAddr => {}
            Self::Ping(n) | Self::Pong(n) => out.extend_from_slice(&n.to_le_bytes()),
            Self::Addr(a) => write_vec(out, a),
            Self::ShareInv(ids) | Self::Shares(ids) => write_vec(out, ids),
            Self::GetShares { locator, stop } => {
                write_vec(out, locator);
                stop.encode_to(out);
            }
            Self::Share(s) => s.encode_to(out),
            Self::GetFullBlock(id) => id.encode_to(out),
            Self::FullBlock(s, b) => {
                s.encode_to(out);
                out.extend_from_slice(&b.0);
            }
            Self::GetMainHeaders { last, most } => {
                last.encode_to(out);
                out.push(*most);
            }
            Self::MainHeaders { last, headers } => {
                last.encode_to(out);
                out.push(headers.is_some().into());
                if let Some(h) = headers {
                    write_vec(out, h);
                }
            }
            Self::GetMainBlock(id) => id.encode_to(out),
            Self::MainBlock(b) => out.extend_from_slice(&b.0),
        }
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

fn number(r: &mut Reader<'_>) -> Result<u64, DecodeError> {
    r.u64()
}

fn id(r: &mut Reader<'_>) -> Result<ShareId, DecodeError> {
    r.hash()
}

fn ids(r: &mut Reader<'_>, what: &'static str, cap: usize) -> Result<Vec<ShareId>, DecodeError> {
    r.vec(what, cap, 32)
}

/// The largest payload of `command` on a share network beside the main network `network`; `None` for a command
/// this version does not know.
pub fn payload_cap(command: &str, network: Network) -> Option<usize> {
    /// The length of a count of up to 65,535.
    const COUNT: usize = 3;
    Some(match command {
        "version" => 1 << 10,
        "verack" | "getaddr" => 0,
        "ping" | "pong" => 8,
        "addr" => COUNT + MAX_ADDRS * 34,
        "shareinv" => COUNT + MAX_SHAREINV * 32,
        "getshares" => 1 + (MAX_SHARE_LOCATOR + 1) * 32,
        "shares" => COUNT + MAX_ANSWER * 32,
        "share" => MAX_SHARE_MESSAGE,
        "getfullblock" | "getmainblock" => 32,
        "fullblock" => MAX_SHARE_MESSAGE + max_block(network),
        "getmainhdrs" => 33,
        "mainhdrs" => 34 + MAX_MAIN_HEADERS as usize * HEADER_SIZE,
        "mainblock" => max_block(network),
        _ => return None,
    })
}

/// The largest block message of `network` ([P2P-1]).
fn max_block(network: Network) -> usize {
    Limits::for_network(network).known_cap("block").unwrap_or(0)
}

/// The largest payload of any message, `fullblock`'s.
pub fn largest_payload(network: Network) -> usize {
    MAX_SHARE_MESSAGE + max_block(network)
}

impl Message {
    /// Its payload's length.
    pub fn size(&self) -> usize {
        match self {
            Self::FullBlock(s, b) => s.encode().len().saturating_add(b.0.len()),
            Self::MainBlock(b) => b.0.len(),
            _ => self.encode().len(),
        }
    }

    /// Its command.
    pub const fn command(&self) -> &'static str {
        match self {
            Self::Version(_) => "version",
            Self::Verack => "verack",
            Self::Ping(_) => "ping",
            Self::Pong(_) => "pong",
            Self::GetAddr => "getaddr",
            Self::Addr(_) => "addr",
            Self::ShareInv(_) => "shareinv",
            Self::GetShares { .. } => "getshares",
            Self::Shares(_) => "shares",
            Self::Share(_) => "share",
            Self::GetFullBlock(_) => "getfullblock",
            Self::FullBlock(..) => "fullblock",
            Self::GetMainHeaders { .. } => "getmainhdrs",
            Self::MainHeaders { .. } => "mainhdrs",
            Self::GetMainBlock(_) => "getmainblock",
            Self::MainBlock(_) => "mainblock",
        }
    }

    /// Decode the payload of `command`; `Ok(None)` for a command this version does not know (skipped, as [P2P-1]).
    pub fn decode(command: &str, payload: &[u8]) -> Result<Option<Self>, DecodeError> {
        Ok(Some(match command {
            "version" => Self::Version(exact(payload, Version::decode_from)?),
            "verack" => exact(payload, |_| Ok(Self::Verack))?,
            "ping" => Self::Ping(exact(payload, number)?),
            "pong" => Self::Pong(exact(payload, number)?),
            "getaddr" => exact(payload, |_| Ok(Self::GetAddr))?,
            "addr" => Self::Addr(exact(payload, |r| r.vec("addresses", MAX_ADDRS, 34))?),
            "shareinv" => Self::ShareInv(exact(payload, |r| {
                ids(r, "announced shares", MAX_SHAREINV)
            })?),
            "getshares" => exact(payload, |r| {
                Ok(Self::GetShares {
                    locator: ids(r, "locator", MAX_SHARE_LOCATOR)?,
                    stop: r.hash()?,
                })
            })?,
            "shares" => Self::Shares(exact(payload, |r| ids(r, "shares", MAX_ANSWER))?),
            "share" => Self::Share(Box::new(decode_message(payload)?)),
            "getfullblock" => Self::GetFullBlock(exact(payload, id)?),
            "fullblock" => exact(payload, |r| {
                let before = r.remaining();
                let share = Share::decode_from(r)?;
                let len = before.saturating_sub(r.remaining());
                if len > MAX_SHARE_MESSAGE {
                    return Err(DecodeError::OverCap {
                        what: "share message",
                        len: len as u64,
                        cap: MAX_SHARE_MESSAGE as u64,
                    });
                }
                let block = r.take(r.remaining())?;
                Ok(Self::FullBlock(Box::new(share), RawBlock::check(block)?))
            })?,
            "getmainhdrs" => exact(payload, |r| {
                let last = BlockHash::decode_from(r)?;
                match r.u8()? {
                    most @ 1..=MAX_MAIN_HEADERS => Ok(Self::GetMainHeaders { last, most }),
                    _ => Err(DecodeError::Invalid("number of headers")),
                }
            })?,
            "mainhdrs" => exact(payload, |r| {
                let last = BlockHash::decode_from(r)?;
                let headers = match r.u8()? {
                    0 => None,
                    1 => Some(r.vec("main headers", MAX_MAIN_HEADERS.into(), HEADER_SIZE)?),
                    _ => return Err(DecodeError::Invalid("answer about headers")),
                };
                Ok(Self::MainHeaders { last, headers })
            })?,
            "getmainblock" => Self::GetMainBlock(exact(payload, BlockHash::decode_from)?),
            "mainblock" => Self::MainBlock(RawBlock::check(payload)?),
            _ => return Ok(None),
        }))
    }
}
