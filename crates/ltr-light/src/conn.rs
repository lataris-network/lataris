//! One outbound connection, blocking: the encrypted transport when the peer speaks it, v1 framing
//! when it closes on the v2 hello ([P2P-14]), and the [P2P-2] handshake. A [`Reader`] and a
//! [`Writer`] then carry messages on their own threads.
//!
//! A pinned peer ([P2P-16], [`crate::pins`]) is dialled as a node dials its pinned `addnode`: the
//! encrypted transport only, `authreq` as the first message, and the peer's `auth` required
//! before its `version`. A peer that cannot sign the session id with the pinned key (another node,
//! an attacker in the middle, whose session id differs) is refused before the handshake ends.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use ltr_p2p::identity::{self, AuthError, Fingerprint};
use ltr_p2p::socks5::{self, Target};
use ltr_p2p::transport::{
    Initiator, InitiatorSecrets, LEN_BLOCK, PacketCipher, REPLY_LEN, TAG_LEN, TransportError,
};
use ltr_p2p::wire::{
    FrameError, HANDSHAKE_CAP, HEADER_LEN, Limits, MIN_PROTOCOL_VERSION, Message, UNKNOWN_CAP,
    Version, frame, is_handshake_command, parse_command, parse_header,
};
use ltr_primitives::Network;

/// Why a connection failed or ended.
#[derive(Debug, thiserror::Error)]
pub enum ConnError {
    /// The socket failed or closed.
    #[error("connection: {0}")]
    Io(#[from] std::io::Error),
    /// A frame or packet broke [P2P-1] or the transport.
    #[error("{0}")]
    Frame(#[from] FrameError),
    /// The transport failed.
    #[error("v2 transport: {0}")]
    Transport(#[from] TransportError),
    /// The peer broke the handshake ([P2P-2]).
    #[error("handshake: {0}")]
    Handshake(String),
    /// A pinned peer did not prove its identity ([P2P-16]).
    #[error("pinned peer: {0}")]
    Auth(#[from] AuthError),
    /// A message did not decode.
    #[error("malformed {command}: {error}")]
    Malformed {
        /// Its command.
        command: String,
        /// Why.
        error: ltr_primitives::DecodeError,
    },
}

impl ConnError {
    /// Whether the proxy itself is down ([`socks5::ProxyDown`]), rather than the peer.
    pub fn proxy_down(&self) -> bool {
        matches!(self, Self::Io(e) if socks5::proxy_down(e))
    }
}

/// Which transport a connection speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// Plain frames.
    V1,
    /// Encrypted, with the session id both ends can compare ([P2P-12]).
    V2([u8; 32]),
}

/// The receiving half.
pub struct Reader {
    stream: TcpStream,
    cipher: Option<PacketCipher>,
    magic: [u8; 4],
    limits: Limits,
    handshake_done: bool,
    /// While set, every read ends by then (the handshake).
    deadline: Option<Instant>,
    /// The payload length of the last message read.
    last_len: usize,
}

/// Fill `buf` from `stream`, every read ending by `deadline`: a peer that sends a byte at a time
/// cannot stretch the wait.
fn read_by(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> Result<(), ConnError> {
    let mut at = 0;
    while at < buf.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ConnError::Handshake("it did not finish in time".into()));
        }
        stream.set_read_timeout(Some(left))?;
        let Some(rest) = buf.get_mut(at..) else {
            break;
        };
        match stream.read(rest) {
            Ok(0) => return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()),
            Ok(n) => at = at.saturating_add(n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// The sending half.
pub struct Writer {
    stream: TcpStream,
    cipher: Option<PacketCipher>,
    magic: [u8; 4],
}

impl Reader {
    /// Read `stream` on `network`, decrypting with `cipher` (v2) or reading frames (v1).
    pub fn new(stream: TcpStream, network: Network, cipher: Option<PacketCipher>) -> Self {
        Self {
            stream,
            cipher,
            magic: network.magic(),
            limits: Limits::for_network(network),
            handshake_done: false,
            deadline: None,
            last_len: 0,
        }
    }

    /// Fill `buf` from `stream`, by `deadline` when there is one.
    fn fill(
        stream: &mut TcpStream,
        deadline: Option<Instant>,
        buf: &mut [u8],
    ) -> Result<(), ConnError> {
        match deadline {
            Some(d) => read_by(stream, buf, d),
            None => Ok(stream.read_exact(buf)?),
        }
    }

    /// The payload length of the last message [`Reader::read`] returned or skipped.
    pub const fn last_len(&self) -> usize {
        self.last_len
    }

    /// The cap of `command` now ([P2P-1], [P2P-2]).
    fn cap(&self, command: &str) -> usize {
        match self.limits.known_cap(command) {
            Some(cap) if self.handshake_done || is_handshake_command(command) => cap,
            Some(cap) => cap.min(UNKNOWN_CAP),
            None => UNKNOWN_CAP,
        }
    }

    fn too_large(command: String, len: usize, cap: usize) -> ConnError {
        ConnError::Frame(FrameError::TooLarge { command, len, cap })
    }

    /// The next message; `Ok(None)` for one this client skips (an unknown command, or a known one
    /// before the handshake is done).
    pub fn read(&mut self) -> Result<Option<Message>, ConnError> {
        let (command, payload) = match self.cipher.as_mut() {
            None => {
                let mut head = [0u8; HEADER_LEN];
                Self::fill(&mut self.stream, self.deadline, &mut head)?;
                let h = parse_header(&head, self.magic)?;
                let cap = self.cap(&h.command);
                if h.len > cap {
                    return Err(Self::too_large(h.command, h.len, cap));
                }
                let mut payload = vec![0u8; h.len];
                Self::fill(&mut self.stream, self.deadline, &mut payload)?;
                let sum = ltr_crypto::sha256d(&payload);
                if sum.as_bytes().get(..4) != Some(&h.checksum[..]) {
                    return Err(ConnError::Frame(FrameError::BadChecksum(h.command)));
                }
                (h.command, payload)
            }
            Some(cipher) => {
                let mut block = [0u8; LEN_BLOCK];
                Self::fill(&mut self.stream, self.deadline, &mut block)?;
                let len = cipher.open_len(&block)?;
                let allowed = if self.handshake_done {
                    self.limits.largest()
                } else {
                    HANDSHAKE_CAP
                };
                if len.saturating_sub(12) > allowed {
                    return Err(Self::too_large(
                        "(v2 packet)".into(),
                        len.saturating_sub(12),
                        allowed,
                    ));
                }
                let mut body = vec![0u8; len.saturating_add(TAG_LEN)];
                Self::fill(&mut self.stream, self.deadline, &mut body)?;
                let mut contents = cipher.open_body(&block, &body)?;
                let mut cmd = [0u8; 12];
                match contents.get(..12) {
                    Some(raw) => cmd.copy_from_slice(raw),
                    None => return Err(TransportError::PacketLength(contents.len()).into()),
                }
                let command = parse_command(&cmd)?;
                contents.drain(..12);
                let cap = self.cap(&command);
                if contents.len() > cap {
                    return Err(Self::too_large(command, contents.len(), cap));
                }
                (command, contents)
            }
        };
        self.last_len = payload.len();
        if self.limits.known_cap(&command).is_none()
            || (!self.handshake_done && !is_handshake_command(&command))
        {
            return Ok(None);
        }
        Message::decode(&command, &payload).map_err(|error| ConnError::Malformed { command, error })
    }

    /// From now on every known command is decoded.
    pub fn handshake_done(&mut self) {
        self.handshake_done = true;
    }
}

impl Writer {
    /// Write to `stream` on `network`, encrypting with `cipher` (v2).
    pub fn new(stream: TcpStream, network: Network, cipher: Option<PacketCipher>) -> Self {
        Self {
            stream,
            cipher,
            magic: network.magic(),
        }
    }

    /// Send `msg`.
    pub fn send(&mut self, msg: &Message) -> Result<(), ConnError> {
        let f = frame(self.magic, msg);
        let bytes = match self.cipher.as_mut() {
            None => f,
            Some(c) => c.seal_frame(&f)?,
        };
        self.stream.write_all(&bytes)?;
        Ok(())
    }

    /// Close both halves: the reader's thread sees the end.
    pub fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    /// A handle that closes the connection from another thread.
    pub fn closer(&self) -> std::io::Result<TcpStream> {
        self.stream.try_clone()
    }
}

/// Connect to `addr`, negotiate the transport (v2 first when `v2`), and exchange `version` and
/// `verack`, sending `ours`. All of it must finish within `timeout`, however the peer paces its
/// bytes or whatever else it sends: a peer that never completes the handshake frees the slot.
///
/// With `pin`, the peer must prove that identity ([P2P-16]): v2 only (a peer that closes on the
/// hello, or `v2` off, is refused, never retried on v1), `authreq` first, and an `auth` whose key
/// has that fingerprint and signs this connection's session id, before the peer's `version`.
/// A connection returned with a pin is authenticated.
pub fn dial(
    addr: SocketAddr,
    network: Network,
    ours: &Version,
    v2: bool,
    pin: Option<&Fingerprint>,
    timeout: Duration,
) -> Result<(Reader, Writer, Version, Transport), ConnError> {
    dial_via(addr, &Route::Direct, network, ours, v2, pin, timeout)
}

/// How a connection reaches its peer ([P2P-21], [P2P-22]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// A direct TCP connection.
    Direct,
    /// Through the SOCKS5 proxy at the address, asked for the target: an IP as it is, an onion
    /// name by name (the proxy resolves it; nothing is looked up here). Every connection, the v1
    /// reconnect after a refused v2 hello included, sends fresh credentials, so Tor gives it a
    /// circuit of its own.
    Proxy(SocketAddr, Target),
    /// No way to reach it: an onion address without a proxy.
    Unreachable,
}

/// [`dial`] by `route`. The peer is known by `addr` (for an onion peer, its internal address)
/// whatever the route: everything after the TCP connection is the same.
#[allow(clippy::too_many_arguments)] // `dial`'s settings and the route
pub fn dial_via(
    addr: SocketAddr,
    route: &Route,
    network: Network,
    ours: &Version,
    v2: bool,
    pin: Option<&Fingerprint>,
    timeout: Duration,
) -> Result<(Reader, Writer, Version, Transport), ConnError> {
    if pin.is_some() && !v2 {
        return Err(ConnError::Handshake(
            "a pinned peer needs the v2 transport ([P2P-16])".into(),
        ));
    }
    let deadline = Instant::now() + timeout;
    let left = || -> Result<Duration, ConnError> {
        let l = deadline.saturating_duration_since(Instant::now());
        if l.is_zero() {
            Err(ConnError::Handshake("it did not finish in time".into()))
        } else {
            Ok(l)
        }
    };
    let connect = || -> Result<TcpStream, ConnError> {
        let t = left()?;
        let s = match route {
            Route::Direct => TcpStream::connect_timeout(&addr, t)?,
            Route::Proxy(proxy, target) => {
                let (user, pass) = socks5::fresh_credentials();
                socks5::connect_blocking(
                    *proxy,
                    target,
                    Some((user.as_bytes(), pass.as_bytes())),
                    t,
                )?
            }
            Route::Unreachable => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "an onion address needs a proxy",
                )
                .into());
            }
        };
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(t))?;
        s.set_write_timeout(Some(t))?;
        Ok(s)
    };
    let mut stream = connect()?;
    let mut ciphers = None;
    let mut transport = Transport::V1;
    if v2 {
        let secrets = InitiatorSecrets::random()?;
        let init = Initiator::new(network.magic(), &secrets);
        drop(secrets);
        let mut reply = vec![0u8; REPLY_LEN];
        stream.set_read_timeout(Some(left()?))?;
        let first = stream
            .write_all(init.hello())
            .and_then(|()| stream.read(&mut reply));
        match first {
            // Closed (or reset) before a byte of the reply: a v1-only peer ([P2P-14]), or someone
            // in the path cutting the hello to force v1, which a pinned peer never gets.
            Ok(0) | Err(_) if pin.is_some() => {
                return Err(ConnError::Handshake(
                    "a pinned peer refused the v2 transport ([P2P-16])".into(),
                ));
            }
            Ok(0) | Err(_) => {
                tracing::debug!(%addr, "peer refused the v2 hello; reconnecting with v1");
                stream = connect()?;
            }
            Ok(n) => {
                read_by(
                    &mut stream,
                    reply.get_mut(n..).unwrap_or_default(),
                    deadline,
                )?;
                let session = init.finish(&reply)?;
                transport = Transport::V2(session.session_id);
                ciphers = Some((session.send, session.recv));
            }
        }
    }
    let (send, recv) = match ciphers {
        Some((s, r)) => (Some(s), Some(r)),
        None => (None, None),
    };
    let mut writer = Writer::new(stream.try_clone()?, network, send);
    let mut reader = Reader::new(stream, network, recv);
    reader.deadline = Some(deadline);
    // [P2P-16] 1: a pinned peer is asked to prove its identity first, then sent `version`.
    let auth = match (pin, transport) {
        (Some(fp), Transport::V2(session_id)) => {
            writer.send(&Message::AuthReq(identity::request_for(&session_id, fp)))?;
            Some((fp, session_id))
        }
        (Some(_), Transport::V1) => {
            return Err(ConnError::Handshake(
                "a pinned peer needs the v2 transport ([P2P-16])".into(),
            ));
        }
        (None, _) => None,
    };
    let theirs = exchange_versions(&mut reader, &mut writer, ours, auth)?;
    reader.handshake_done();
    // From here on a read waits as long as it takes: the engine closes a silent peer.
    reader.deadline = None;
    reader.stream.set_read_timeout(None)?;
    Ok((reader, writer, theirs, transport))
}

/// [P2P-2]: send `ours` and read the peer's `version` and `verack`, answering its `version`. With
/// `auth` (the pinned fingerprint and the session id), the peer's `auth` must come first and
/// prove that identity ([P2P-16] 3).
fn exchange_versions(
    reader: &mut Reader,
    writer: &mut Writer,
    ours: &Version,
    auth: Option<(&Fingerprint, [u8; 32])>,
) -> Result<Version, ConnError> {
    let mut authenticated = false;
    writer.send(&Message::Version(ours.clone()))?;
    let mut theirs: Option<Version> = None;
    loop {
        match reader.read()? {
            // [P2P-16] 3: the answer must come before the peer's `version`, once.
            Some(Message::Auth(answer)) => match auth {
                Some((fp, session_id)) if !authenticated && theirs.is_none() => {
                    identity::check_answer(&session_id, fp, &answer)?;
                    authenticated = true;
                }
                _ => return Err(ConnError::Handshake("an unrequested auth".into())),
            },
            Some(Message::Version(_)) if auth.is_some() && !authenticated => {
                return Err(ConnError::Handshake(
                    "a pinned peer sent version without proving its identity ([P2P-16])".into(),
                ));
            }
            Some(Message::Version(v)) => {
                if theirs.is_some() {
                    return Err(ConnError::Handshake("a second version".into()));
                }
                if v.protocol < MIN_PROTOCOL_VERSION {
                    return Err(ConnError::Handshake(format!(
                        "protocol {} is too old",
                        v.protocol
                    )));
                }
                theirs = Some(v);
                writer.send(&Message::Verack)?;
            }
            Some(Message::Verack) => break,
            _ => {}
        }
    }
    theirs.ok_or_else(|| ConnError::Handshake("verack before version".into()))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )]
    use super::*;
    use ltr_p2p::transport::{HELLO_LEN, ResponderSecrets, respond};
    use ltr_p2p::wire::PROTOCOL_VERSION;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Instant;

    const NET: Network = Network::Regtest;
    /// No socket test may take longer than this: a hang fails fast instead of holding the
    /// shared build lock.
    const DEADLINE: Duration = Duration::from_secs(30);
    /// A read in a test waits at most this.
    const READ: Duration = Duration::from_secs(5);

    /// Run `f` on a thread of its own and fail if it takes longer than [`DEADLINE`].
    fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        match rx.recv_timeout(DEADLINE) {
            Ok(v) => v,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("timed out after {DEADLINE:?}"),
            // The body panicked: its message is above.
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("the test body panicked"),
        }
    }

    /// A simulated node on a thread of its own; its result comes back through a channel.
    fn node<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx
    }

    /// The node's result, waiting at most [`DEADLINE`].
    fn node_result<T>(rx: &mpsc::Receiver<T>) -> T {
        rx.recv_timeout(DEADLINE)
            .unwrap_or_else(|e| panic!("the simulated node did not finish: {e}"))
    }

    /// Accept one connection within [`READ`], with read and write timeouts set.
    fn accept(l: &TcpListener) -> TcpStream {
        l.set_nonblocking(true).unwrap();
        let end = Instant::now() + READ;
        loop {
            match l.accept() {
                Ok((s, _)) => {
                    s.set_nonblocking(false).unwrap();
                    s.set_read_timeout(Some(READ)).unwrap();
                    s.set_write_timeout(Some(READ)).unwrap();
                    return s;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < end, "no connection within {READ:?}");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("accept: {e}"),
            }
        }
    }

    fn version(nonce: u64) -> Version {
        Version {
            protocol: PROTOCOL_VERSION,
            services: 1 | (1 << 6),
            time: 1,
            receiver: SocketAddr::from(([127, 0, 0, 1], 1)),
            listen_port: 0,
            nonce,
            user_agent: "/test/".into(),
            start_height: 7,
            relay: true,
        }
    }

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        a.set_read_timeout(Some(READ)).unwrap();
        (a, accept(&l))
    }

    #[test]
    fn frames_round_trip_on_v1_and_v2() {
        within(|| {
            let (a, b) = pair();
            let mut w = Writer::new(a.try_clone().unwrap(), NET, None);
            let mut r = Reader::new(b, NET, None);
            w.send(&Message::Version(version(1))).unwrap();
            assert_eq!(r.read().unwrap(), Some(Message::Version(version(1))));
            // A known command before the handshake is skipped, not decoded ([P2P-2]).
            w.send(&Message::Ping(5)).unwrap();
            assert_eq!(r.read().unwrap(), None);
            r.handshake_done();
            w.send(&Message::Ping(6)).unwrap();
            assert_eq!(r.read().unwrap(), Some(Message::Ping(6)));

            let (a, b) = pair();
            let si = InitiatorSecrets::random().unwrap();
            let init = Initiator::new(NET.magic(), &si);
            let (reply, theirs) = respond(
                NET.magic(),
                init.hello(),
                &ResponderSecrets::random().unwrap(),
            )
            .unwrap();
            let ours = init.finish(&reply).unwrap();
            let mut w = Writer::new(a, NET, Some(ours.send));
            let mut r = Reader::new(b, NET, Some(theirs.recv));
            r.handshake_done();
            for n in 0..300 {
                w.send(&Message::Ping(n)).unwrap();
                assert_eq!(r.read().unwrap(), Some(Message::Ping(n)), "packet {n}");
            }
        });
    }

    #[test]
    fn an_oversized_payload_is_refused_before_it_is_read() {
        within(|| {
            let (mut a, b) = pair();
            let mut r = Reader::new(b, NET, None);
            r.handshake_done();
            // A `ping` claiming 9 bytes: its cap is 8 ([P2P-1]).
            let mut f = frame(NET.magic(), &Message::Ping(1));
            f[16..20].copy_from_slice(&9u32.to_le_bytes());
            a.write_all(&f[..HEADER_LEN]).unwrap();
            assert!(matches!(
                r.read(),
                Err(ConnError::Frame(FrameError::TooLarge { .. }))
            ));
        });
    }

    /// A node that speaks v1 only: it closes on a v2 hello, then answers the handshake on the
    /// next connection.
    fn v1_node(l: &TcpListener) {
        let mut s = accept(l);
        let mut hello = [0u8; 16];
        s.read_exact(&mut hello).unwrap();
        drop(s);
        let s = accept(l);
        let mut r = Reader::new(s.try_clone().unwrap(), NET, None);
        let mut w = Writer::new(s, NET, None);
        assert!(matches!(r.read().unwrap(), Some(Message::Version(_))));
        w.send(&Message::Version(version(9))).unwrap();
        w.send(&Message::SendAddrV2).unwrap();
        w.send(&Message::Verack).unwrap();
        assert_eq!(r.read().unwrap(), Some(Message::Verack));
    }

    #[test]
    fn dial_falls_back_to_v1_when_the_peer_closes_on_the_hello() {
        within(|| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let done = node(move || v1_node(&l));
            let (_, _, theirs, t) = dial(addr, NET, &version(1), true, None, READ).unwrap();
            assert_eq!(t, Transport::V1);
            assert_eq!(theirs.nonce, 9);
            node_result(&done);
        });
    }

    #[test]
    fn dial_speaks_v2_to_a_v2_node() {
        within(|| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let session = node(move || {
                let mut s = accept(&l);
                let mut hello = vec![0u8; HELLO_LEN];
                s.read_exact(&mut hello).unwrap();
                let (reply, session) =
                    respond(NET.magic(), &hello, &ResponderSecrets::random().unwrap()).unwrap();
                s.write_all(&reply).unwrap();
                let mut r = Reader::new(s.try_clone().unwrap(), NET, Some(session.recv));
                let mut w = Writer::new(s, NET, Some(session.send));
                assert!(matches!(r.read().unwrap(), Some(Message::Version(_))));
                w.send(&Message::Version(version(9))).unwrap();
                w.send(&Message::Verack).unwrap();
                assert_eq!(r.read().unwrap(), Some(Message::Verack));
                r.handshake_done();
                w.send(&Message::Ping(3)).unwrap();
                session.session_id
            });
            let (mut r, _, _, t) = dial(addr, NET, &version(1), true, None, READ).unwrap();
            r.stream.set_read_timeout(Some(READ)).unwrap();
            assert_eq!(r.read().unwrap(), Some(Message::Ping(3)));
            assert_eq!(t, Transport::V2(node_result(&session)));
        });
    }

    #[test]
    fn dial_refuses_a_node_of_another_network() {
        within(|| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let done = node(move || {
                let s = accept(&l);
                let mut r = Reader::new(s.try_clone().unwrap(), Network::Devnet, None);
                assert!(r.read().is_err(), "another network's magic");
            });
            assert!(dial(addr, NET, &version(1), false, None, READ).is_err());
            node_result(&done);
        });
    }

    /// How a simulated node answers `authreq`.
    #[derive(Clone, Copy)]
    enum Answer {
        /// As [P2P-16] 2 says, with this identity seed.
        As([u8; 32]),
        /// With a genuine answer signed for another session id: what a node behind an attacker in
        /// the middle gives, for its own session with the attacker.
        OtherSession([u8; 32]),
        /// It sends `version` without answering.
        VersionFirst,
    }

    /// A v2 node on `l` that answers `authreq` as `how`, then the handshake; returns whether the
    /// client sent `verack` (finished the handshake).
    fn pinned_node(l: &TcpListener, how: Answer) -> bool {
        use ltr_p2p::identity::Identity;
        let mut s = accept(l);
        let mut hello = vec![0u8; HELLO_LEN];
        s.read_exact(&mut hello).unwrap();
        let (reply, session) =
            respond(NET.magic(), &hello, &ResponderSecrets::random().unwrap()).unwrap();
        s.write_all(&reply).unwrap();
        let sid = session.session_id;
        let mut r = Reader::new(s.try_clone().unwrap(), NET, Some(session.recv));
        let mut w = Writer::new(s, NET, Some(session.send));
        loop {
            match r.read() {
                Ok(Some(Message::AuthReq(req))) => {
                    let answer = match how {
                        Answer::As(seed) => Identity::from_seed(&seed).answer(&sid, &req),
                        Answer::OtherSession(seed) => {
                            let id = Identity::from_seed(&seed);
                            let other = [9u8; 32];
                            id.answer(&other, &identity::request_for(&other, id.fingerprint()))
                        }
                        Answer::VersionFirst => continue,
                    };
                    if w.send(&Message::Auth(answer)).is_err() {
                        return false;
                    }
                }
                Ok(Some(Message::Version(_))) => {
                    if w.send(&Message::Version(version(9))).is_err()
                        || w.send(&Message::Verack).is_err()
                    {
                        return false;
                    }
                }
                Ok(Some(Message::Verack)) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }

    fn fp(seed: [u8; 32]) -> Fingerprint {
        *identity::Identity::from_seed(&seed).fingerprint()
    }

    #[test]
    fn a_pinned_peer_that_proves_its_identity_is_connected_over_v2() {
        // covers: [P2P-16]
        within(|| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let done = node(move || pinned_node(&l, Answer::As([1; 32])));
            let (_, _, theirs, t) =
                dial(addr, NET, &version(1), true, Some(&fp([1; 32])), READ).unwrap();
            assert!(matches!(t, Transport::V2(_)));
            assert_eq!(theirs.nonce, 9);
            assert!(node_result(&done), "the handshake finished");
        });
    }

    #[test]
    fn a_pinned_address_answered_by_anyone_else_is_refused_before_the_handshake_ends() {
        // covers: [P2P-16]
        within(|| {
            for (how, want) in [
                // Another node: its genuine answer to a request that is not for it is empty.
                (Answer::As([2; 32]), AuthError::NotThatPeer),
                // The pinned node's own answer, for the session it has with someone in the middle.
                (Answer::OtherSession([1; 32]), AuthError::BadSignature),
            ] {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = l.local_addr().unwrap();
                let done = node(move || pinned_node(&l, how));
                match dial(addr, NET, &version(1), true, Some(&fp([1; 32])), READ) {
                    Err(ConnError::Auth(e)) => assert_eq!(e, want),
                    other => panic!("expected {want:?}, got {:?}", other.map(|x| x.3)),
                }
                assert!(!node_result(&done), "no verack sent");
            }
            // An impostor that knows the seed's public key but not its secret: the key matches,
            // the signature cannot.
            let seed = identity::Identity::from_seed(&[1; 32]);
            let real = seed.answer(
                &[3; 32],
                &identity::request_for(&[3; 32], seed.fingerprint()),
            );
            assert_eq!(
                identity::check_answer(&[4; 32], &fp([1; 32]), &real),
                Err(AuthError::BadSignature)
            );
        });
    }

    #[test]
    fn a_pinned_peer_that_sends_version_before_proving_itself_is_refused() {
        // covers: [P2P-16]
        within(|| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let done = node(move || pinned_node(&l, Answer::VersionFirst));
            assert!(matches!(
                dial(addr, NET, &version(1), true, Some(&fp([1; 32])), READ),
                Err(ConnError::Handshake(_))
            ));
            assert!(!node_result(&done));
        });
    }

    #[test]
    fn a_pinned_peer_is_never_dialled_on_v1() {
        // covers: [P2P-16], [P2P-14]
        within(|| {
            // Whoever closes on the hello (a v1-only node, or someone cutting it to force v1) gets
            // no second, plaintext connection.
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let done = node(move || {
                let mut s = accept(&l);
                let mut hello = [0u8; 16];
                s.read_exact(&mut hello).unwrap();
                drop(s);
                l.set_nonblocking(true).unwrap();
                std::thread::sleep(Duration::from_millis(500));
                l.accept().is_ok()
            });
            assert!(dial(addr, NET, &version(1), true, Some(&fp([1; 32])), READ).is_err());
            assert!(!node_result(&done), "no v1 connection followed");
            // With the encrypted transport off, a pinned peer is not dialled at all.
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            assert!(dial(addr, NET, &version(1), false, Some(&fp([1; 32])), READ).is_err());
        });
    }

    #[test]
    fn a_handshake_that_never_finishes_fails_by_one_deadline() {
        within(|| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            // A node that reads the version and then sends a ping every 200 ms, never its own
            // version: each read is quick, the handshake never ends.
            let done = node(move || {
                let s = accept(&l);
                let mut r = Reader::new(s.try_clone().unwrap(), NET, None);
                let mut w = Writer::new(s, NET, None);
                assert!(matches!(r.read().unwrap(), Some(Message::Version(_))));
                for n in 0..100 {
                    if w.send(&Message::Ping(n)).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
            let start = Instant::now();
            assert!(dial(addr, NET, &version(1), false, None, Duration::from_secs(2)).is_err());
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "took {:?}",
                start.elapsed()
            );
            node_result(&done);
        });
    }
}
