//! One connection of the share network: `ltr-p2p`'s v2 transport ([P2P-12]–[P2P-14]) and nothing else. The magic is
//! the first four bytes of the chain id (§8.1), so a node of another share chain, or a Lataris node, does not get past
//! the first packet; there is no v1 framing to fall back to.
//!
//! What a peer may make this node hold is bounded ([P2P-11]): the size of a packet is checked before its body is read,
//! the body is read only once the peer's [`Gate`] has room for it, which it gets back when the message has been handled,
//! and memory is set aside as the body arrives.

use std::sync::Arc;
use std::time::Duration;

use ltr_p2p::transport::{
    HELLO_LEN, Initiator, InitiatorSecrets, LEN_BLOCK, PREFIX_LEN, PacketCipher, REPLY_LEN,
    ResponderSecrets, TAG_LEN, TransportError, respond,
};
use ltr_p2p::wire::{FrameError, parse_command};
use ltr_primitives::{DecodeError, Encode, Network};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout, timeout_at};

use super::message::{HANDSHAKE_CAP, Message, largest_payload, payload_cap};
use crate::ShareId;

/// The transport's key exchange must be done within this.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// A packet that has begun, and a packet being sent, must move at least once in this time ([P2P-11]).
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// What a peer this node connected to may have sent and not had handled yet; at least one message of any size fits.
pub const PEER_RECEIVE_BUDGET: usize = 8 << 20;
/// The same for one that connected to this node: an equal part each of 64 MiB for the 64 of them (§8.3), so what one of
/// them does takes nothing from another.
pub const INBOUND_RECEIVE_BUDGET: usize = 1 << 20;
/// How much of a body is read at once.
const PIECE: usize = 64 << 10;
/// The least a message counts, however short.
const MIN_COST: usize = 1 << 10;

/// Why a connection failed or ended.
#[derive(Debug, thiserror::Error)]
pub enum ConnError {
    /// The socket failed or closed.
    #[error("connection: {0}")]
    Io(#[from] std::io::Error),
    /// The transport failed: another network's node, or a changed packet.
    #[error("transport: {0}")]
    Transport(#[from] TransportError),
    /// A packet's command or size is not allowed.
    #[error("{0}")]
    Frame(#[from] FrameError),
    /// A message did not decode.
    #[error("malformed {command}: {error}")]
    Malformed {
        /// Its command.
        command: String,
        /// Why.
        error: DecodeError,
    },
    /// Nothing moved for too long.
    #[error("the connection stalled")]
    Stalled,
}

impl ConnError {
    /// Whether the peer sent something no honest peer sends ([P2P-10]), as opposed to the connection failing. A packet
    /// that was damaged on the way is no fault of the peer's: as at a Lataris node, the connection ends and that is all.
    pub const fn is_malformed(&self) -> bool {
        matches!(self, Self::Frame(_) | Self::Malformed { .. })
    }
}

/// The magic of the share chain `chain_id` (§8.1).
pub fn magic(chain_id: &ShareId) -> [u8; 4] {
    let mut m = [0u8; 4];
    for (to, from) in m.iter_mut().zip(chain_id.as_bytes()) {
        *to = *from;
    }
    m
}

/// Room for what one peer has sent and this node has not handled.
#[derive(Clone, Debug)]
pub struct Gate {
    room: Arc<Semaphore>,
    size: usize,
}

/// Room taken by one message; given back when dropped.
#[derive(Debug)]
pub struct Room {
    _taken: OwnedSemaphorePermit,
}

impl Gate {
    /// The gate of one peer on a share network beside `network`.
    pub fn new(network: Network, inbound: bool) -> Self {
        let budget = if inbound {
            INBOUND_RECEIVE_BUDGET
        } else {
            PEER_RECEIVE_BUDGET
        };
        let size = budget.max(largest_payload(network));
        Self {
            room: Arc::new(Semaphore::new(size)),
            size,
        }
    }

    /// Wait for room for `len` bytes.
    async fn enter(&self, len: usize) -> Result<Room, ConnError> {
        let cost = u32::try_from(len.max(MIN_COST).min(self.size)).unwrap_or(u32::MAX);
        match Arc::clone(&self.room).acquire_many_owned(cost).await {
            Ok(taken) => Ok(Room { _taken: taken }),
            Err(_) => Err(std::io::Error::from(std::io::ErrorKind::ConnectionAborted).into()),
        }
    }
}

/// The receiving half.
pub struct Receiver<R> {
    from: R,
    cipher: PacketCipher,
    network: Network,
    /// Until the peer's `verack`, no packet may be larger than a handshake message.
    handshake_done: bool,
}

/// The sending half.
pub struct Sender<W> {
    to: W,
    cipher: PacketCipher,
}

async fn within<T>(
    end: Instant,
    f: impl Future<Output = std::io::Result<T>>,
) -> Result<T, ConnError> {
    Ok(timeout_at(end, f).await.map_err(|_| ConnError::Stalled)??)
}

/// Set up a connection this node opened.
pub async fn initiate<R, W>(
    mut from: R,
    mut to: W,
    chain_id: &ShareId,
    network: Network,
) -> Result<(Receiver<R>, Sender<W>), ConnError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let end = Instant::now() + SETUP_TIMEOUT;
    let hello = Initiator::new(magic(chain_id), &InitiatorSecrets::random()?);
    within(end, to.write_all(hello.hello())).await?;
    let mut reply = vec![0u8; REPLY_LEN];
    within(end, from.read_exact(&mut reply)).await?;
    let session = hello.finish(&reply)?;
    Ok(halves(from, to, session.recv, session.send, network))
}

/// Set up a connection a peer opened.
pub async fn answer<R, W>(
    mut from: R,
    mut to: W,
    chain_id: &ShareId,
    network: Network,
) -> Result<(Receiver<R>, Sender<W>), ConnError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let end = Instant::now() + SETUP_TIMEOUT;
    let magic = magic(chain_id);
    let mut hello = vec![0u8; HELLO_LEN];
    // The first bytes name the network and the transport: anything else is turned away before the rest is read.
    let (prefix, rest) = hello.split_at_mut(PREFIX_LEN);
    within(end, from.read_exact(prefix)).await?;
    if prefix.get(..4) != Some(&magic[..]) {
        return Err(FrameError::BadMagic(prefix.first_chunk().copied().unwrap_or_default()).into());
    }
    within(end, from.read_exact(rest)).await?;
    let (reply, session) = respond(magic, &hello, &ResponderSecrets::random()?)?;
    within(end, to.write_all(&reply)).await?;
    Ok(halves(from, to, session.recv, session.send, network))
}

const fn halves<R, W>(
    from: R,
    to: W,
    recv: PacketCipher,
    send: PacketCipher,
    network: Network,
) -> (Receiver<R>, Sender<W>) {
    (
        Receiver {
            from,
            cipher: recv,
            network,
            handshake_done: false,
        },
        Sender { to, cipher: send },
    )
}

impl<R: AsyncRead + Unpin> Receiver<R> {
    /// Fill `buf`; something must arrive every [`STALL_TIMEOUT`]. `idle`: nothing need have begun to arrive.
    async fn fill(&mut self, buf: &mut [u8], idle: bool) -> Result<(), ConnError> {
        let mut at = 0;
        while let Some(rest) = buf.get_mut(at..).filter(|r| !r.is_empty()) {
            let read = self.from.read(rest);
            let n = if idle && at == 0 {
                read.await?
            } else {
                timeout(STALL_TIMEOUT, read)
                    .await
                    .map_err(|_| ConnError::Stalled)??
            };
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            at = at.saturating_add(n);
        }
        Ok(())
    }

    /// The next message and the room it takes; `None` for one of a command this version does not know.
    pub async fn read(&mut self, gate: &Gate) -> Result<Option<(Message, Room)>, ConnError> {
        let mut block = [0u8; LEN_BLOCK];
        self.fill(&mut block, true).await?;
        let len = self.cipher.open_len(&block)?;
        let payload = len.saturating_sub(12);
        let allowed = if self.handshake_done {
            largest_payload(self.network)
        } else {
            HANDSHAKE_CAP
        };
        if payload > allowed {
            return Err(too_large("(packet)", payload, allowed));
        }
        let room = gate.enter(payload).await?;
        // A length costs the peer nothing: memory is set aside for what has arrived, not for what is announced.
        let whole = len.saturating_add(TAG_LEN);
        let mut body = Vec::new();
        while body.len() < whole {
            let at = body.len();
            body.resize(at.saturating_add(PIECE).min(whole), 0);
            self.fill(body.get_mut(at..).unwrap_or_default(), false)
                .await?;
        }
        let contents = self.cipher.open_body(&block, &body)?;
        drop(body);
        let Some((command, payload)) = contents.split_first_chunk::<12>() else {
            return Err(TransportError::PacketLength(contents.len()).into());
        };
        let command = parse_command(command)?;
        let cap = payload_cap(&command, self.network).unwrap_or(HANDSHAKE_CAP);
        if payload.len() > cap {
            return Err(too_large(&command, payload.len(), cap));
        }
        let message = Message::decode(&command, payload)
            .map_err(|error| ConnError::Malformed { command, error })?;
        if message == Some(Message::Verack) {
            self.handshake_done = true;
        }
        Ok(message.map(|m| (m, room)))
    }
}

fn too_large(command: &str, len: usize, cap: usize) -> ConnError {
    ConnError::Frame(FrameError::TooLarge {
        command: command.to_owned(),
        len,
        cap,
    })
}

/// The packet contents of a message: its command, padded, and its payload.
pub fn contents(message: &Message) -> Vec<u8> {
    let mut out = vec![0u8; 12];
    for (to, from) in out.iter_mut().zip(message.command().bytes()) {
        *to = from;
    }
    message.encode_to(&mut out);
    out
}

impl<W: AsyncWrite + Unpin> Sender<W> {
    /// Send one message's [`contents`]; the peer must take something every [`STALL_TIMEOUT`].
    pub async fn write(&mut self, contents: Vec<u8>) -> Result<(), ConnError> {
        let packet = self.cipher.seal(&contents)?;
        // The peer may take its time: only the packet is kept meanwhile.
        drop(contents);
        let mut rest = packet.as_slice();
        while !rest.is_empty() {
            let n = timeout(STALL_TIMEOUT, self.to.write(rest))
                .await
                .map_err(|_| ConnError::Stalled)??;
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
            }
            rest = rest.get(n..).unwrap_or_default();
        }
        timeout(STALL_TIMEOUT, self.to.flush())
            .await
            .map_err(|_| ConnError::Stalled)??;
        Ok(())
    }
}
