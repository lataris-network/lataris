//! Connection I/O on tokio: one task per peer, reading and writing. Everything else runs on
//! the message-handler thread, which the task talks to through [`Event`]s.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;

use crate::handler::Event;
use crate::transport::{
    HELLO_LEN, Initiator, InitiatorSecrets, PREFIX_LEN, PacketCipher, REPLY_LEN, ResponderSecrets,
    Session, V2_TAG, read_packet_raw, respond,
};
use crate::wire::{Limits, ReadState, read_frame_raw};

/// Stop reading from a peer while this much of what it sent is unprocessed ([P2P-11]).
pub(crate) const MAX_RECV_QUEUE: usize = 8 << 20;
/// The least a message counts against [`MAX_RECV_QUEUE`], however small it is on the wire
/// ([P2P-11]): a peer sending tiny frames is stopped after at most 8,192 of them.
pub(crate) const MIN_MESSAGE_COST: usize = 1 << 10;

/// The default [`RecvBudget`] of all inbound peers together ([P2P-11]).
pub(crate) const INBOUND_RECV_BUDGET: usize = 64 << 20;
/// The most one inbound peer may have unprocessed, at most: its share of the [`RecvBudget`] is
/// an eighth of it or this, whichever is lower ([P2P-11]). Room for several full blocks.
pub(crate) const MAX_INBOUND_SHARE: usize = 4 << 20;

/// What a message of `size` bytes on the wire counts against [`MAX_RECV_QUEUE`].
pub(crate) const fn recv_cost(size: usize) -> usize {
    if size > MIN_MESSAGE_COST {
        size
    } else {
        MIN_MESSAGE_COST
    }
}

/// A peer identifier, unique for the life of the process.
pub type PeerId = u64;

/// What inbound peers may have received and not had processed ([P2P-11]). Each inbound connection
/// is guaranteed a *floor* (the budget divided among every inbound connection the node accepts),
/// which it may always fill whatever the others hold, and may hold up to its *share* (an eighth of
/// the budget, at most [`MAX_INBOUND_SHARE`]) while the budget lasts. The budget counts each
/// connection at the larger of what it holds and its floor, so all of them together never hold
/// more than the budget (and the one message each read last). A few peers filling it therefore
/// pause only themselves: a peer holding less than its floor is never paused. Outbound and
/// manual connections, which the node chose, are not counted.
#[derive(Debug)]
pub(crate) struct RecvBudget {
    /// The sum over inbound connections of the larger of what each holds and the floor.
    counted: AtomicUsize,
    wake: Notify,
    cap: usize,
    floor: usize,
    share: usize,
}

impl RecvBudget {
    /// A budget of `cap` bytes for at most `peers` inbound connections at once.
    pub(crate) fn new(cap: usize, peers: usize) -> Arc<Self> {
        let floor = cap / peers.max(1);
        Arc::new(Self {
            counted: AtomicUsize::new(0),
            wake: Notify::new(),
            cap,
            floor,
            share: (cap / 8).min(MAX_INBOUND_SHARE).max(floor),
        })
    }

    /// Bytes counted now: what inbound peers hold, each at least its floor.
    pub(crate) fn counted(&self) -> usize {
        self.counted.load(Ordering::SeqCst)
    }

    /// What a connection holding `held` counts.
    const fn weight(&self, held: usize) -> usize {
        if held > self.floor { held } else { self.floor }
    }

    /// A connection's holding went from `before` to `after`.
    fn moved(&self, before: usize, after: usize) {
        let (b, a) = (self.weight(before), self.weight(after));
        if a > b {
            self.counted.fetch_add(a - b, Ordering::SeqCst);
        } else if b > a {
            self.take(b - a);
        }
    }

    fn take(&self, n: usize) {
        let before = self
            .counted
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |q| {
                Some(q.saturating_sub(n))
            })
            .unwrap_or(0);
        if before > self.cap && before.saturating_sub(n) <= self.cap {
            self.wake.notify_waiters();
        }
    }

    /// Whether a connection holding `held` must stop reading.
    fn pauses(&self, held: usize) -> bool {
        held >= self.share || (held >= self.floor && self.counted() > self.cap)
    }
}

/// What one peer sent and the handler has not processed yet ([P2P-11]), counted per peer and,
/// for an inbound peer, in the shared [`RecvBudget`].
#[derive(Debug)]
pub(crate) struct RecvQueue {
    queued: AtomicUsize,
    wake: Notify,
    shared: Option<Arc<RecvBudget>>,
    left: std::sync::atomic::AtomicBool,
}

impl RecvQueue {
    /// A connection's queue; an inbound one takes its floor in `shared` now.
    pub(crate) fn new(shared: Option<Arc<RecvBudget>>) -> Arc<Self> {
        if let Some(b) = &shared {
            b.counted.fetch_add(b.floor, Ordering::SeqCst);
        }
        Arc::new(Self {
            queued: AtomicUsize::new(0),
            wake: Notify::new(),
            shared,
            left: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// What this peer has unprocessed.
    pub(crate) fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    fn add(&self, cost: usize) {
        let before = self.queued.fetch_add(cost, Ordering::SeqCst);
        if let Some(b) = &self.shared {
            b.moved(before, before.saturating_add(cost));
        }
    }

    /// The handler finished with `cost`: release it here and in the shared budget.
    fn release(&self, cost: usize) {
        let before = self
            .queued
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |q| {
                Some(q.saturating_sub(cost))
            })
            .unwrap_or(0);
        if let Some(b) = &self.shared {
            b.moved(before, before.saturating_sub(cost));
        }
        self.wake.notify_one();
    }

    /// The connection is gone: what it counted, its floor included, leaves the shared budget.
    fn release_all(&self) {
        if self.left.swap(true, Ordering::SeqCst) {
            return;
        }
        let held = self.queued.swap(0, Ordering::SeqCst);
        if let Some(b) = &self.shared {
            b.take(b.weight(held));
        }
    }

    fn paused(&self) -> bool {
        let held = self.queued();
        match &self.shared {
            Some(b) => b.pauses(held),
            None => held > MAX_RECV_QUEUE,
        }
    }

    /// Wait while this peer may not read: past its own limit, or (inbound) past its floor while
    /// the shared budget is spent. A peer that stays paused for `stall` without the handler
    /// working off any of it is given up on (`Err`, the reason).
    async fn wait(&self, stall: Duration) -> Result<(), String> {
        let mut lowest = self.queued();
        let mut since = tokio::time::Instant::now();
        loop {
            let mine = self.wake.notified();
            let all = self.shared.as_ref().map(|b| b.wake.notified());
            if !self.paused() {
                return Ok(());
            }
            let held = self.queued();
            if held < lowest {
                lowest = held;
                since = tokio::time::Instant::now();
            }
            let deadline = since + stall;
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "{held} bytes of its messages unprocessed for {} s at its receive limit",
                    stall.as_secs()
                ));
            }
            match all {
                Some(all) => {
                    tokio::select! {
                        () = mine => {}
                        () = all => {}
                        () = tokio::time::sleep_until(deadline) => {}
                    }
                }
                None => {
                    tokio::select! {
                        () = mine => {}
                        () = tokio::time::sleep_until(deadline) => {}
                    }
                }
            }
        }
    }
}

/// Releases a connection's count from the shared budget when its task ends.
struct ReleaseOnDrop(Arc<RecvQueue>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release_all();
    }
}

/// One connection counted from the moment it is accepted until its socket is closed and its
/// buffers freed ([P2P-11]): the count drops when the connection's task ends, not when the
/// handler forgets the peer.
#[derive(Debug)]
pub(crate) struct ConnGuard(Arc<AtomicUsize>);

impl ConnGuard {
    /// Count one more connection in `count`.
    pub(crate) fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The handler's side of a connection.
pub(crate) struct PeerIo {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    send_queued: Arc<AtomicUsize>,
    recv: Arc<RecvQueue>,
    task: AbortHandle,
}

impl PeerIo {
    /// Queue a frame. False if the connection is already gone.
    pub(crate) fn send(&self, frame: Vec<u8>) -> bool {
        let n = frame.len();
        self.send_queued.fetch_add(n, Ordering::SeqCst);
        if self.tx.send(frame).is_err() {
            self.send_queued.fetch_sub(n, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Bytes queued but not yet written.
    pub(crate) fn send_queued(&self) -> usize {
        self.send_queued.load(Ordering::SeqCst)
    }

    /// The handler finished with a message of `size` bytes on the wire: let the reader continue.
    pub(crate) fn consumed(&self, size: usize) {
        self.recv.release(recv_cost(size));
    }

    /// Close the connection now ([P2P-11]): reading and writing stop together, what is still
    /// queued is dropped, and the socket is closed as the task ends.
    pub(crate) fn close(self) {
        self.task.abort();
        drop(self.tx);
    }
}

/// How a connection chooses its transport ([P2P-14]).
#[derive(Clone, Debug)]
pub(crate) enum Negotiate {
    /// v1 framing only: v2 is disabled.
    V1,
    /// Outbound with v2 enabled: send `hello`; if the peer closes without answering, connect to
    /// the address again and speak v1, unless `fallback` is `None` (a pinned peer, [P2P-16]).
    Initiate {
        /// The peer's address.
        addr: SocketAddr,
        /// Fall back to v1, reconnecting by this route: the one the first connection took, so a
        /// proxied peer is never reached directly ([P2P-21], [P2P-22], [P2P-26]).
        fallback: Option<Route>,
    },
    /// Inbound with v2 enabled: the first 16 bytes tell v1 from v2.
    Detect,
}

/// The transport a connection ended up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// Plain v1 framing ([P2P-1]).
    V1,
    /// Encrypted ([P2P-12]); the session id both ends can compare.
    V2 {
        /// `session_id` of [P2P-12].
        session_id: [u8; 32],
    },
}

type BoxRead = Box<dyn AsyncRead + Unpin + Send>;

/// A connection after negotiation.
struct Negotiated {
    rd: BoxRead,
    wr: OwnedWriteHalf,
    session: Option<Session>,
}

impl Negotiated {
    fn plain(stream: TcpStream, already_read: Vec<u8>) -> Self {
        let (rd, wr) = stream.into_split();
        let rd: BoxRead = if already_read.is_empty() {
            Box::new(rd)
        } else {
            Box::new(std::io::Cursor::new(already_read).chain(rd))
        };
        Self {
            rd,
            wr,
            session: None,
        }
    }
}

/// [P2P-14], with the 30-second handshake limit of [P2P-2] around the key exchange.
async fn negotiate(
    stream: TcpStream,
    magic: [u8; 4],
    how: Negotiate,
    timeout: Duration,
) -> Result<Negotiated, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    match how {
        Negotiate::V1 => Ok(Negotiated::plain(stream, Vec::new())),
        Negotiate::Detect => {
            let mut stream = stream;
            let mut prefix = [0u8; PREFIX_LEN];
            tokio::time::timeout_at(deadline, stream.read_exact(&mut prefix))
                .await
                .map_err(|_| "no data within the handshake time".to_owned())?
                .map_err(|e| e.to_string())?;
            if !prefix.starts_with(&magic) {
                return Err(format!("wrong network magic {:02x?}", prefix.get(..4)));
            }
            if !prefix.ends_with(&V2_TAG) {
                return Ok(Negotiated::plain(stream, prefix.to_vec()));
            }
            let mut hello = prefix.to_vec();
            hello.resize(HELLO_LEN, 0);
            let rest = hello.get_mut(PREFIX_LEN..).unwrap_or_default();
            tokio::time::timeout_at(deadline, stream.read_exact(rest))
                .await
                .map_err(|_| "v2 hello incomplete".to_owned())?
                .map_err(|e| e.to_string())?;
            let secrets = ResponderSecrets::random().map_err(|e| e.to_string())?;
            let (reply, session) = respond(magic, &hello, &secrets).map_err(|e| e.to_string())?;
            tokio::time::timeout_at(deadline, stream.write_all(&reply))
                .await
                .map_err(|_| "v2 reply timed out".to_owned())?
                .map_err(|e| e.to_string())?;
            let (rd, wr) = stream.into_split();
            Ok(Negotiated {
                rd: Box::new(rd),
                wr,
                session: Some(session),
            })
        }
        Negotiate::Initiate { addr, fallback } => {
            let mut stream = stream;
            let secrets = InitiatorSecrets::random().map_err(|e| e.to_string())?;
            let init = Initiator::new(magic, &secrets);
            drop(secrets);
            let mut reply = vec![0u8; REPLY_LEN];
            let first = match tokio::time::timeout_at(deadline, async {
                stream.write_all(init.hello()).await?;
                stream.read(&mut reply).await
            })
            .await
            {
                Err(_) => return Err("no v2 reply within the handshake time".into()),
                Ok(Ok(n)) => Ok(n),
                Ok(Err(e)) => Err(e),
            };
            match first {
                // Closed (or reset) before a byte of the reply: a v1-only peer ([P2P-14]).
                Ok(0) | Err(_) => {
                    let Some(route) = fallback else {
                        return Err("a pinned peer refused the v2 transport ([P2P-16])".to_owned());
                    };
                    tracing::debug!(%addr, "peer refused the v2 hello; reconnecting with v1");
                    let again = tokio::time::timeout_at(deadline, connect(addr, route, timeout))
                        .await
                        .map_err(|_| "v1 reconnect timed out".to_owned())?
                        .map_err(|e| format!("v1 reconnect: {e}"))?;
                    let _ = again.set_nodelay(true);
                    Ok(Negotiated::plain(again, Vec::new()))
                }
                Ok(n) => {
                    let rest = reply.get_mut(n..).unwrap_or_default();
                    tokio::time::timeout_at(deadline, stream.read_exact(rest))
                        .await
                        .map_err(|_| "v2 reply incomplete".to_owned())?
                        .map_err(|e| e.to_string())?;
                    let session = init.finish(&reply).map_err(|e| e.to_string())?;
                    let (rd, wr) = stream.into_split();
                    Ok(Negotiated {
                        rd: Box::new(rd),
                        wr,
                        session: Some(session),
                    })
                }
            }
        }
    }
}

/// Write `bytes`, giving up when the peer accepts nothing for `stall` ([P2P-11]).
async fn write_with_progress(
    wr: &mut OwnedWriteHalf,
    bytes: &[u8],
    stall: Duration,
) -> Result<(), String> {
    let mut rest = bytes;
    while !rest.is_empty() {
        match tokio::time::timeout(stall, wr.write(rest)).await {
            Err(_) => return Err(format!("the peer read nothing for {} s", stall.as_secs())),
            Ok(Err(e)) => return Err(format!("write failed: {e}")),
            Ok(Ok(0)) => return Err("write failed: connection closed".into()),
            Ok(Ok(n)) => rest = rest.get(n..).unwrap_or_default(),
        }
    }
    Ok(())
}

/// Write what the handler queues, sealed into packets when `send` is set (v2). Returns why it
/// stopped.
async fn write_loop(
    mut wr: OwnedWriteHalf,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    mut send: Option<PacketCipher>,
    send_queued: Arc<AtomicUsize>,
    stall: Duration,
) -> String {
    while let Some(frame) = rx.recv().await {
        let n = frame.len();
        let written = match send.as_mut() {
            None => write_with_progress(&mut wr, &frame, stall).await,
            Some(c) => match c.seal_frame(&frame) {
                Ok(b) => write_with_progress(&mut wr, &b, stall).await,
                Err(e) => Err(format!("v2 transport: {e}")),
            },
        };
        send_queued.fetch_sub(n, Ordering::SeqCst);
        if let Err(reason) = written {
            return reason;
        }
    }
    let _ = wr.shutdown().await;
    "closed".into()
}

/// Read frames (v1) or packets (v2, when `cipher` is set) and hand them to the handler, their
/// payloads undecoded after the handshake, waiting while more than [`MAX_RECV_QUEUE`] of what
/// the peer sent is unprocessed (or, for an inbound peer, while all inbound peers together are
/// over their [`RecvBudget`]), each message counting at least [`MIN_MESSAGE_COST`] ([P2P-11]).
/// Returns why it stopped; `None` if the handler is gone.
#[allow(clippy::too_many_arguments)] // one connection's parts
pub(crate) async fn read_loop<R: AsyncRead + Unpin>(
    rd: &mut R,
    magic: [u8; 4],
    mut cipher: Option<PacketCipher>,
    mut state: ReadState,
    id: PeerId,
    recv: &RecvQueue,
    stall: Duration,
    events: &Sender<Event>,
) -> Option<String> {
    loop {
        let read = match cipher.as_mut() {
            None => read_frame_raw(rd, magic, &mut state).await,
            Some(c) => read_packet_raw(rd, c, &mut state).await,
        };
        let r = match read {
            Ok(r) => r,
            Err(e) => return Some(e.to_string()),
        };
        recv.add(recv_cost(r.size));
        let ev = Event::Message {
            peer: id,
            command: r.command,
            size: r.size,
            frame: r.frame,
        };
        if events.send(ev).is_err() {
            return None;
        }
        // Back-pressure: wait while the handler is behind.
        if let Err(reason) = recv.wait(stall).await {
            return Some(reason);
        }
    }
}

/// How one connection runs: what the handler decided for it.
pub(crate) struct ConnParams {
    /// The network's magic.
    pub magic: [u8; 4],
    /// How the transport is chosen.
    pub how: Negotiate,
    /// The handshake deadline ([P2P-2]).
    pub handshake_timeout: Duration,
    /// The payload caps ([P2P-1]).
    pub limits: Limits,
    /// How long the peer may accept nothing we send ([P2P-11]).
    pub send_stall: Duration,
    /// The budget all inbound peers share ([P2P-11]); `None` for the node's own connections.
    pub shared_budget: Option<Arc<RecvBudget>>,
    /// How long the peer may stay paused at its receive limit with nothing of it processed
    /// ([P2P-11]).
    pub recv_stall: Duration,
}

/// Start the connection's task: negotiate the transport ([P2P-14]), report it with
/// [`Event::Transport`], then read and write messages until the connection ends. `guard`
/// counts the connection until the task ends.
pub(crate) fn start(
    rt: &Handle,
    stream: TcpStream,
    id: PeerId,
    params: ConnParams,
    guard: Option<ConnGuard>,
    events: Sender<Event>,
) -> PeerIo {
    let _ = stream.set_nodelay(true);
    let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let send_queued = Arc::new(AtomicUsize::new(0));
    let recv = RecvQueue::new(params.shared_budget.clone());

    let task = {
        let recv = Arc::clone(&recv);
        let send_queued = Arc::clone(&send_queued);
        rt.spawn(async move {
            // Held by the task: dropped only once the socket is.
            let _guard = guard;
            let _release = ReleaseOnDrop(Arc::clone(&recv));
            let ConnParams {
                magic,
                how,
                handshake_timeout,
                limits,
                send_stall,
                shared_budget: _,
                recv_stall,
            } = params;
            let Negotiated {
                mut rd,
                wr,
                session,
            } = match negotiate(stream, magic, how, handshake_timeout).await {
                Ok(n) => n,
                Err(reason) => {
                    let _ = events.send(Event::Closed { peer: id, reason });
                    return;
                }
            };
            let (send, recv_cipher, transport) = match session {
                Some(s) => (
                    Some(s.send),
                    Some(s.recv),
                    Transport::V2 {
                        session_id: s.session_id,
                    },
                ),
                None => (None, None, Transport::V1),
            };
            if events
                .send(Event::Transport {
                    peer: id,
                    transport,
                })
                .is_err()
            {
                return;
            }
            let reason = {
                let reader = read_loop(
                    &mut rd,
                    magic,
                    recv_cipher,
                    ReadState::new(limits),
                    id,
                    &recv,
                    recv_stall,
                    &events,
                );
                let writer = write_loop(wr, rx, send, send_queued, send_stall);
                tokio::select! {
                    r = reader => match r {
                        Some(reason) => reason,
                        None => return,
                    },
                    reason = writer => reason,
                }
            };
            let _ = events.send(Event::Closed { peer: id, reason });
        })
        .abort_handle()
    };

    PeerIo {
        tx,
        send_queued,
        recv,
        task,
    }
}

/// Accept connections and hand them to the handler; `onion` marks the onion listener's
/// ([P2P-27]). A connection arriving while `live` inbound connections are at `cap` is closed at
/// once ([P2P-11]), so a flood of connections cannot use up the process's file handles; an
/// accept error (out of file handles, say) is logged and retried, never fatal.
pub(crate) fn listen(
    rt: &Handle,
    listener: tokio::net::TcpListener,
    events: Sender<Event>,
    onion: bool,
    live: Arc<AtomicUsize>,
    cap: usize,
) -> AbortHandle {
    rt.spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, addr)) => {
                    if live.load(Ordering::SeqCst) >= cap {
                        tracing::debug!(%addr, cap, "inbound refused: too many connections");
                        drop(stream);
                        continue;
                    }
                    let guard = ConnGuard::new(&live);
                    if events
                        .send(Event::Inbound(stream, addr, onion, guard))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    })
    .abort_handle()
}

/// How a dial reaches its address.
#[derive(Clone, Debug)]
pub(crate) enum Route {
    /// A direct TCP connection.
    Direct,
    /// Through a SOCKS5 proxy ([P2P-21], [P2P-22]).
    Proxy(SocketAddr, crate::socks5::Target),
    /// No way: an overlay address without a proxy for its network.
    Unreachable,
}

/// Open a TCP connection to `addr` by `route`; a proxy has `answer` to say that it is one.
async fn connect(addr: SocketAddr, route: Route, answer: Duration) -> std::io::Result<TcpStream> {
    match route {
        Route::Direct => TcpStream::connect(addr).await,
        Route::Proxy(p, target) => {
            // Fresh credentials for each connection: Tor isolates it on its own circuit.
            let (user, pass) = crate::socks5::fresh_credentials();
            let credentials = Some((user.as_bytes(), pass.as_bytes()));
            crate::socks5::connect(p, &target, credentials, answer).await
        }
        Route::Unreachable => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no proxy for this address's network",
        )),
    }
}

/// Connect to `addr` in the background by `route`; the result comes back as [`Event::Dialed`].
pub(crate) fn dial(
    rt: &Handle,
    addr: SocketAddr,
    kind: crate::peer::ConnKind,
    timeout: Duration,
    route: Route,
    events: Sender<Event>,
) {
    rt.spawn(async move {
        // The whole dial takes longer than a proxy that is there needs for its first answer: one that
        // says nothing at all is then told apart from a target it cannot reach.
        let attempt = connect(addr, route, timeout / 3);
        let result = match tokio::time::timeout(timeout, attempt).await {
            Ok(r) => r,
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connect timed out",
            )),
        };
        let _ = events.send(Event::Dialed { addr, kind, result });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Message, frame};

    #[tokio::test]
    async fn tiny_frames_count_at_least_the_minimum_cost() {
        // covers: [P2P-11]
        // Review H3: with each message counted at its wire size, 24-byte frames let one peer queue
        // some 350,000 events for the handler within the 8 MiB budget.
        let magic = ltr_primitives::Network::Regtest.magic();
        let one = frame(magic, &Message::Ping(1));
        let n = 20_000;
        let bytes: Vec<u8> = one.iter().copied().cycle().take(one.len() * n).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let recv = RecvQueue::new(None);
        let mut rd = bytes.as_slice();
        let read = read_loop(
            &mut rd,
            magic,
            None,
            ReadState::open(),
            1,
            &recv,
            Duration::from_secs(60),
            &tx,
        );
        // Nothing is consumed: the reader stops once the budget is spent.
        let stopped = tokio::time::timeout(Duration::from_millis(500), read).await;
        assert!(stopped.is_err(), "the reader went on to the end");
        let events = rx.try_iter().count();
        assert!(events <= MAX_RECV_QUEUE / MIN_MESSAGE_COST + 1, "{events}");
        assert!(events > 1_000, "{events}");
    }

    #[tokio::test]
    async fn a_proxy_that_says_nothing_is_down_after_a_third_of_the_dial() {
        // covers: [P2P-21]
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = silent.local_addr().unwrap();
        let target: SocketAddr = "192.0.2.1:1".parse().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let begun = std::time::Instant::now();
        dial(
            &Handle::current(),
            target,
            crate::peer::ConnKind::Outbound,
            Duration::from_secs(3),
            Route::Proxy(proxy, crate::socks5::Target::Ip(target)),
            tx,
        );
        let event = tokio::task::spawn_blocking(move || rx.recv().unwrap())
            .await
            .unwrap();
        let took = begun.elapsed();
        let Event::Dialed { result: Err(e), .. } = event else {
            panic!("connected through a proxy that says nothing");
        };
        assert!(crate::socks5::proxy_down(&e), "{e}");
        assert!(
            (Duration::from_millis(900)..Duration::from_secs(2)).contains(&took),
            "{took:?}"
        );
    }

    /// Read `count` pings into `recv` until it pauses (or `wait` passes); the events read.
    async fn flood(recv: &RecvQueue, id: PeerId, count: usize) -> Vec<Event> {
        let magic = ltr_primitives::Network::Regtest.magic();
        let one = frame(magic, &Message::Ping(1));
        let bytes: Vec<u8> = one
            .iter()
            .copied()
            .cycle()
            .take(one.len() * count)
            .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut rd = bytes.as_slice();
        let stall = Duration::from_secs(60);
        let read = read_loop(
            &mut rd,
            magic,
            None,
            ReadState::open(),
            id,
            recv,
            stall,
            &tx,
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), read)
                .await
                .is_err(),
            "the reader went on to the end"
        );
        rx.try_iter().collect()
    }

    #[tokio::test]
    async fn a_few_flooding_inbound_peers_pause_only_themselves() {
        // covers: [P2P-11]
        // Review round 3: with one shared limit, a few inbound peers filling it paused every
        // inbound reader. Now each has a floor it may always fill and a share it may not pass.
        let cap = 64 << 10;
        // 16 connections at most: a 4 KiB floor each, a share of an eighth (8 KiB).
        let budget = RecvBudget::new(cap, 16);
        assert_eq!((budget.floor, budget.share), (4 << 10, 8 << 10));
        let honest = RecvQueue::new(Some(Arc::clone(&budget)));
        let flooders: Vec<Arc<RecvQueue>> = (0..8)
            .map(|_| RecvQueue::new(Some(Arc::clone(&budget))))
            .collect();
        let mut held = Vec::new();
        for (i, f) in flooders.iter().enumerate() {
            let events = flood(f, 10 + i as PeerId, 1_000).await;
            // Messages wait undecoded, at their size on the wire.
            assert!(events.iter().all(|e| matches!(
                e,
                Event::Message {
                    frame: crate::wire::Frame::Raw(p),
                    ..
                } if p.len() == 8
            )));
            held.push(f.queued());
        }
        // Each stopped at its share, the last ones sooner as the budget ran out.
        assert!(held.iter().all(|h| *h <= budget.share), "{held:?}");
        assert_eq!(held.first(), Some(&budget.share));
        assert!(budget.counted() > cap, "the budget is spent");
        // A peer holding less than its floor still reads, whatever the others hold.
        let honest_events = flood(&honest, 1, 1_000).await;
        assert_eq!(honest_events.len(), 4, "its floor, 4 KiB of 1 KiB messages");
        // All of them together hold no more than the budget and the last message each read.
        let total: usize = flooders.iter().map(|f| f.queued()).sum::<usize>() + honest.queued();
        assert!(total <= cap + 9 * MIN_MESSAGE_COST, "{total}");
        // Leaving releases everything, floors included.
        honest.release_all();
        for f in &flooders {
            f.release_all();
            f.release_all(); // twice is harmless
        }
        assert_eq!(budget.counted(), 0);
    }

    #[tokio::test]
    async fn a_peer_paused_with_nothing_processed_is_given_up_on() {
        // covers: [P2P-11]
        let budget = RecvBudget::new(64 << 10, 16);
        let q = RecvQueue::new(Some(Arc::clone(&budget)));
        q.add(budget.share);
        let stall = Duration::from_millis(300);
        let started = tokio::time::Instant::now();
        assert!(q.wait(stall).await.is_err());
        assert!(started.elapsed() >= stall);
        // Progress (some of it processed) restarts the clock; below the limit it reads again.
        let q2 = Arc::clone(&q);
        let worker = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            q2.release(MIN_MESSAGE_COST);
            tokio::time::sleep(Duration::from_millis(200)).await;
            q2.release(budget.share);
        });
        assert!(q.wait(stall).await.is_ok());
        worker.await.unwrap();
    }
}
