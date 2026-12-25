//! Serving the explorer (review finding R-16): a cap on open connections, in total and per
//! address, a timeout for connections that go quiet, and deadlines for a request's headers and
//! body. The per-request limit ([`crate::api::RateLimit`]) cannot bound these: a server-sent-events
//! stream or a client that sends its headers or its body slowly is one request that holds a socket
//! for as long as it likes. The per-address cap here counts the connecting socket (a connection is
//! counted before it sends a header); behind a reverse proxy, [`crate::api::VisitorCaps`] bound each
//! visitor's open requests and streams by the address the proxy forwards. The faucet serves through
//! this module too.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use http_body::{Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

use crate::api::{Prefix, WIDE_FACTOR, bucket_key, wide_key};

/// Limits on the connections the explorer keeps open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnLimits {
    /// Open connections at most. Further ones wait in the system's listen queue until one
    /// closes.
    pub total: usize,
    /// Open connections from one address (IPv6: one /64) at most; further ones are closed at
    /// once. An IPv6 /48 may hold [`crate::api::WIDE_FACTOR`] times as many. 0: no per-address
    /// cap (behind a reverse proxy, where every visitor shares its address).
    pub per_address: usize,
    /// A connection that neither reads nor writes anything for this long is closed. An events
    /// stream writes a keep-alive comment every 15 seconds, so it stays open while its reader
    /// reads.
    pub idle: Duration,
    /// A request's headers must have arrived this long after the connection opened (the first
    /// request), or after the request's first byte (later ones on a kept-alive connection);
    /// otherwise the connection is closed. A kept-alive connection that sends nothing is left to
    /// `idle`.
    pub headers: Duration,
    /// A request's body must have arrived whole this long after its headers; otherwise reading
    /// it fails (the answer is an error and the connection is closed).
    pub body: Duration,
}

/// How long a server that was asked to stop waits for the requests under way. A live stream never ends by
/// itself, so what is open after that is closed.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// The default [`ConnLimits::headers`].
pub const DEFAULT_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// The default [`ConnLimits::body`].
pub const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(10);

impl Default for ConnLimits {
    fn default() -> Self {
        Self {
            total: 512,
            per_address: 32,
            idle: Duration::from_secs(60),
            headers: DEFAULT_HEADER_TIMEOUT,
            body: DEFAULT_BODY_TIMEOUT,
        }
    }
}

type OpenCounts = Arc<Mutex<HashMap<Prefix, usize>>>;

/// One open connection counted against its address (and, for IPv6, its /48); uncounted when
/// dropped.
struct AddrSlot {
    open: OpenCounts,
    keys: Vec<Prefix>,
}

impl AddrSlot {
    /// Count a connection from `ip`, unless `max` (> 0) are open already from its address or
    /// /64, or `max` × [`WIDE_FACTOR`] from its /48.
    fn take(open: &OpenCounts, ip: std::net::IpAddr, max: usize) -> Option<Self> {
        let factor = usize::try_from(WIDE_FACTOR).unwrap_or(usize::MAX);
        let mut keys = vec![(bucket_key(ip), max)];
        if let Some(wide) = wide_key(ip) {
            keys.push((wide, max.saturating_mul(factor)));
        }
        let mut map = open.lock().unwrap_or_else(PoisonError::into_inner);
        if max > 0
            && keys
                .iter()
                .any(|(k, cap)| map.get(k).is_some_and(|n| *n >= *cap))
        {
            return None;
        }
        for (k, _) in &keys {
            let n = map.entry(*k).or_insert(0);
            *n = n.saturating_add(1);
        }
        Some(Self {
            open: Arc::clone(open),
            keys: keys.into_iter().map(|(k, _)| k).collect(),
        })
    }
}

impl Drop for AddrSlot {
    fn drop(&mut self) {
        let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        for k in &self.keys {
            if let Some(n) = map.get_mut(k) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    map.remove(k);
                }
            }
        }
    }
}

/// Where a connection is between its requests, shared by the connection and the requests it
/// carries: answering one, or waiting for the next.
#[derive(Debug)]
struct Phase {
    /// True while no request is being answered.
    waiting: AtomicBool,
    /// Counts the changes of `waiting`, so the connection notices each new wait.
    changes: AtomicU64,
}

impl Phase {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            waiting: AtomicBool::new(true),
            changes: AtomicU64::new(0),
        })
    }

    /// A request's headers have arrived: it is being answered.
    fn answering(&self) {
        self.waiting.store(false, Ordering::Release);
        self.changes.fetch_add(1, Ordering::AcqRel);
    }

    /// The answer has ended: the connection waits for the next request.
    fn answered(&self) {
        self.waiting.store(true, Ordering::Release);
        self.changes.fetch_add(1, Ordering::AcqRel);
    }
}

/// A TCP listener that keeps to [`ConnLimits`].
struct Limited {
    inner: TcpListener,
    limits: ConnLimits,
    slots: Arc<Semaphore>,
    open: OpenCounts,
}

impl Listener for Limited {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Conn, SocketAddr) {
        loop {
            // A free slot first, so a connection is only taken off the queue when it can be
            // served. (The semaphore is never closed; without a permit there is no total cap.)
            let slot = Arc::clone(&self.slots).acquire_owned().await.ok();
            let (stream, addr) = Listener::accept(&mut self.inner).await;
            let Some(addr_slot) = AddrSlot::take(&self.open, addr.ip(), self.limits.per_address)
            else {
                tracing::debug!(%addr, "too many connections from one address: closed");
                continue; // dropping `stream` closes it
            };
            let conn = Conn {
                stream,
                idle: self.limits.idle,
                deadline: Box::pin(tokio::time::sleep(self.limits.idle)),
                headers: self.limits.headers,
                body: self.limits.body,
                header_deadline: Box::pin(tokio::time::sleep(self.limits.headers)),
                phase: Phase::new(),
                seen: 0,
                armed: true,
                _slot: slot,
                _addr_slot: addr_slot,
            };
            return (conn, addr);
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

/// An accepted connection: closed after [`ConnLimits::idle`] without progress, or when a
/// request's headers take longer than [`ConnLimits::headers`] (from the connection opening, for
/// the first request; from the request's first byte, for the next ones on a kept-alive
/// connection), and holding its slots until dropped.
pub struct Conn {
    stream: TcpStream,
    idle: Duration,
    deadline: Pin<Box<Sleep>>,
    headers: Duration,
    body: Duration,
    header_deadline: Pin<Box<Sleep>>,
    phase: Arc<Phase>,
    /// The last [`Phase::changes`] this connection acted on.
    seen: u64,
    /// Whether `header_deadline` runs: from the opening, or from a later request's first byte.
    armed: bool,
    _slot: Option<OwnedSemaphorePermit>,
    _addr_slot: AddrSlot,
}

impl Conn {
    /// Something was read or written: the idle clock starts again.
    fn progress(&mut self) {
        let next = Instant::now() + self.idle;
        self.deadline.as_mut().reset(next);
    }

    /// Catch up with the requests' phase: each new wait has its deadline armed by its first
    /// byte.
    fn sync(&mut self) -> bool {
        let changes = self.phase.changes.load(Ordering::Acquire);
        if changes != self.seen {
            self.seen = changes;
            self.armed = false;
        }
        self.phase.waiting.load(Ordering::Acquire)
    }

    /// Bytes arrived: if they start a request, its headers are due within
    /// [`ConnLimits::headers`].
    fn request_bytes(&mut self) {
        if self.sync() && !self.armed {
            self.armed = true;
            if let Some(due) = Instant::now().checked_add(self.headers) {
                self.header_deadline.as_mut().reset(due);
            }
        }
    }

    /// Whether a request's headers are overdue (and, if not, a wake-up when they will be).
    fn headers_overdue(&mut self, cx: &mut Context<'_>) -> bool {
        self.sync() && self.armed && self.header_deadline.as_mut().poll(cx).is_ready()
    }

    /// The result of an I/O poll, with the clocks applied: progress restarts the idle clock,
    /// and waiting past it, or past the headers' deadline, fails.
    fn watch<T>(&mut self, cx: &mut Context<'_>, poll: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        match poll {
            Poll::Ready(r) => {
                self.progress();
                Poll::Ready(r)
            }
            Poll::Pending => {
                if self.headers_overdue(cx) {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "request headers too slow",
                    )));
                }
                match self.deadline.as_mut().poll(cx) {
                    Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "connection idle too long",
                    ))),
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }
}

impl AsyncRead for Conn {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let before = buf.filled().len();
        let poll = Pin::new(&mut this.stream).poll_read(cx, buf);
        if matches!(poll, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            this.request_bytes();
        }
        this.watch(cx, poll)
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let poll = Pin::new(&mut this.stream).poll_write(cx, buf);
        this.watch(cx, poll)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let poll = Pin::new(&mut this.stream).poll_write_vectored(cx, bufs);
        this.watch(cx, poll)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let poll = Pin::new(&mut this.stream).poll_flush(cx);
        this.watch(cx, poll)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// What a request learns of its connection: the peer, the connection's [`Phase`] and the body
/// deadline.
#[derive(Clone, Debug)]
struct ConnMeta {
    addr: SocketAddr,
    phase: Arc<Phase>,
    body: Duration,
}

impl Connected<IncomingStream<'_, Limited>> for ConnMeta {
    fn connect_info(stream: IncomingStream<'_, Limited>) -> Self {
        let conn = stream.io();
        Self {
            addr: *stream.remote_addr(),
            phase: Arc::clone(&conn.phase),
            body: conn.body,
        }
    }
}

/// A request body that fails once its deadline has passed.
struct DeadlineBody {
    inner: Body,
    deadline: Pin<Box<Sleep>>,
}

impl HttpBody for DeadlineBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = &mut *self;
        if this.deadline.is_elapsed() {
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::new(
                io::ErrorKind::TimedOut,
                "the request body took too long",
            )))));
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Pending => match this.deadline.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Some(Err(axum::Error::new(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the request body took too long",
                ))))),
                Poll::Pending => Poll::Pending,
            },
            ready @ Poll::Ready(_) => ready,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// An answer's body that tells its connection when it has ended (or was dropped), so the next
/// request's first byte starts its headers' deadline.
struct TrackedBody {
    inner: Body,
    phase: Option<Arc<Phase>>,
}

impl TrackedBody {
    fn ended(&mut self) {
        if let Some(p) = self.phase.take() {
            p.answered();
        }
    }
}

impl Drop for TrackedBody {
    fn drop(&mut self) {
        self.ended();
    }
}

impl HttpBody for TrackedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = &mut *self;
        let poll = Pin::new(&mut this.inner).poll_frame(cx);
        if matches!(poll, Poll::Ready(None)) {
            this.ended();
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// In front of every request: the peer's address as `ConnectInfo<SocketAddr>` (what the
/// handlers and the rate limit read), the body's deadline, and the connection's phase (answering
/// now; waiting for the next request once the answer has ended).
async fn track(ConnectInfo(meta): ConnectInfo<ConnMeta>, req: Request, next: Next) -> Response {
    meta.phase.answering();
    let (mut parts, body) = req.into_parts();
    parts.extensions.insert(ConnectInfo(meta.addr));
    let body = Body::new(DeadlineBody {
        inner: body,
        deadline: Box::pin(tokio::time::sleep(meta.body)),
    });
    let (parts, body) = next
        .run(Request::from_parts(parts, body))
        .await
        .into_parts();
    Response::from_parts(
        parts,
        Body::new(TrackedBody {
            inner: body,
            phase: Some(meta.phase),
        }),
    )
}

/// Serve `app` on `listener` within `limits` until `shutdown`. Handlers get the peer's address
/// as `ConnectInfo<SocketAddr>`, which the rate limit counts by.
///
/// After `shutdown` nothing new is accepted, and the requests under way have [`SHUTDOWN_GRACE`] to end.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    limits: ConnLimits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let listener = Limited {
        inner: listener,
        limits,
        slots: Arc::new(Semaphore::new(limits.total.max(1))),
        open: Arc::default(),
    };
    let app = app.layer(axum::middleware::from_fn(track));
    let (stopping, asked) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<ConnMeta>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        let _ = stopping.send(());
    });
    let grace = async move {
        if asked.await.is_err() {
            std::future::pending::<()>().await; // the server ended without being asked to
        }
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    };
    tokio::select! {
        ended = server.into_future() => ended,
        () = grace => {
            tracing::info!("closing remaining connections");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use axum::routing::{get, post};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server with a route that reads its body, one that answers at once, and a live stream
    /// that ticks every 100 ms, within `limits`.
    async fn server(limits: ConnLimits) -> SocketAddr {
        let app = Router::new()
            .route(
                "/echo",
                post(|body: Bytes| async move { format!("{}", body.len()) }),
            )
            .route("/fast", get(|| async { "fast" }))
            .route(
                "/stream",
                get(|| async {
                    let ticks = futures_ticks();
                    axum::response::sse::Sse::new(ticks)
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        addr
    }

    fn futures_ticks()
    -> impl tokio_stream::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>
    {
        use tokio_stream::StreamExt;
        let (tx, rx) = tokio::sync::broadcast::channel::<()>(16);
        tokio::spawn(async move {
            while tx.send(()).is_ok() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        tokio_stream::wrappers::BroadcastStream::new(rx)
            .map(|_| Ok(axum::response::sse::Event::default().data("tick")))
    }

    fn limits(headers_ms: u64, body_ms: u64) -> ConnLimits {
        ConnLimits {
            per_address: 0,
            idle: Duration::from_secs(60),
            headers: Duration::from_millis(headers_ms),
            body: Duration::from_millis(body_ms),
            ..ConnLimits::default()
        }
    }

    /// Write `parts` one by one, `gap` apart, until the server closes the connection; how long
    /// that took, or `None` if it was still open after every part.
    async fn dribble(s: &mut TcpStream, parts: &[&[u8]], gap: Duration) -> Option<Duration> {
        let start = Instant::now();
        for p in parts {
            if s.write_all(p).await.is_err() {
                return Some(start.elapsed());
            }
            let mut buf = [0u8; 512];
            if let Ok(Ok(0) | Err(_)) = tokio::time::timeout(gap, s.read(&mut buf)).await {
                return Some(start.elapsed());
            }
        }
        None
    }

    /// Everything the server sends until it closes the connection, or until `wait` has passed.
    async fn read_all(s: &mut TcpStream, wait: Duration) -> String {
        let end = Instant::now() + wait;
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(Ok(n)) = tokio::time::timeout_at(end, s.read(&mut buf)).await {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// A stop does not wait for a live stream, which never ends by itself, and still lets a request that is
    /// being answered finish.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_ends_live_streams_and_finishes_the_request_under_way() {
        let app = Router::new()
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    "slow answer"
                }),
            )
            .route(
                "/stream",
                get(|| async { axum::response::sse::Sse::new(futures_ticks()) }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let running = tokio::spawn(serve(listener, app, limits(10_000, 10_000), async {
            let _ = stopped.await;
        }));
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        assert!(
            read_all(&mut stream, Duration::from_millis(500))
                .await
                .contains("tick")
        );
        let mut slow = TcpStream::connect(addr).await.unwrap();
        slow.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        stop.send(()).unwrap();
        assert!(
            read_all(&mut slow, Duration::from_secs(3))
                .await
                .contains("slow answer")
        );
        tokio::time::timeout(SHUTDOWN_GRACE + Duration::from_secs(5), running)
            .await
            .expect("the server still waits for the live stream")
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn headers_sent_slowly_are_cut_off_at_the_header_deadline() {
        // Review finding M8: a client sending its headers a byte at a time kept a connection
        // (of 256 at the faucet) for as long as it liked, since each byte reset the idle clock.
        let addr = server(limits(800, 10_000)).await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut parts: Vec<&[u8]> = vec![b"GET /fast HTTP/1.1\r\n"];
        parts.extend(std::iter::repeat_n(&b"X-Slow: 1\r\n"[..], 40));
        let closed = dribble(&mut s, &parts, Duration::from_millis(100))
            .await
            .expect("the connection is closed");
        assert!(closed < Duration::from_secs(3), "closed after {closed:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_body_sent_slowly_fails_at_the_body_deadline() {
        // Review finding M8: the same with a body, 4 KiB at a byte a second.
        let addr = server(limits(10_000, 800)).await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\n")
            .await
            .unwrap();
        let start = Instant::now();
        let parts: Vec<&[u8]> = std::iter::repeat_n(&b"a"[..], 50).collect();
        let mut answer = String::new();
        for p in parts {
            if s.write_all(p).await.is_err() {
                break;
            }
            let mut buf = [0u8; 512];
            match tokio::time::timeout(Duration::from_millis(100), s.read(&mut buf)).await {
                Ok(Ok(0) | Err(_)) => break,
                Ok(Ok(n)) => {
                    answer.push_str(&String::from_utf8_lossy(&buf[..n]));
                    break;
                }
                Err(_) => {}
            }
        }
        let took = start.elapsed();
        assert!(
            took < Duration::from_secs(3),
            "still reading after {took:?}"
        );
        assert!(
            answer.is_empty() || answer.starts_with("HTTP/1.1 400"),
            "{answer}"
        );
        // The connection does not stay for another request.
        let rest = read_all(&mut s, Duration::from_secs(5)).await;
        assert!(!rest.contains("HTTP/1.1 200"), "{rest}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn kept_alive_connections_and_streams_within_the_deadlines() {
        let addr = server(limits(800, 800)).await;
        // A whole request at once is answered, and a body that arrives in time is read.
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc")
            .await
            .unwrap();
        let mut buf = [0u8; 512];
        let n = s.read(&mut buf).await.unwrap();
        let first = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(
            first.starts_with("HTTP/1.1 200") && first.ends_with('3'),
            "{first}"
        );
        // A second request on the same connection within the deadline is answered too.
        tokio::time::sleep(Duration::from_millis(300)).await;
        s.write_all(b"GET /fast HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let n = s.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
        // A kept-alive connection that sends nothing is left to the idle timeout (a proxy's
        // pooled connection is not closed under it), and its next request is answered.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        s.write_all(b"GET /fast HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let n = s.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
        // A later request whose headers come slowly is cut off, timed from its first byte.
        let mut parts: Vec<&[u8]> = vec![b"GET /fast HTTP/1.1\r\n"];
        parts.extend(std::iter::repeat_n(&b"X-Slow: 1\r\n"[..], 40));
        let closed = dribble(&mut s, &parts, Duration::from_millis(100))
            .await
            .expect("the connection is closed");
        assert!(closed < Duration::from_secs(3), "closed after {closed:?}");

        // A live stream answers at once and is not cut by the header deadline.
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let got = read_all(&mut s, Duration::from_secs(2)).await;
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert!(got.matches("data: tick").count() >= 10, "{got}");
        let mut more = [0u8; 64];
        assert!(
            s.read(&mut more).await.unwrap() > 0,
            "still streaming after 2 s"
        );
    }

    #[test]
    fn an_ipv6_48_holds_at_most_four_times_the_per_address_cap() {
        // Review finding M9: per-/64 counting alone let one /48 open a /64's cap 65 536 times.
        let open = OpenCounts::default();
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let mut held = Vec::new();
        for n in 0..4 {
            for _ in 0..2 {
                held.push(AddrSlot::take(&open, ip(&format!("2001:db8:7:{n}::1")), 2).unwrap());
            }
        }
        assert!(
            AddrSlot::take(&open, ip("2001:db8:7:9::1"), 2).is_none(),
            "a fresh /64 of a full /48"
        );
        assert!(
            AddrSlot::take(&open, ip("2001:db8:8::1"), 2).is_some(),
            "another /48"
        );
        assert!(AddrSlot::take(&open, ip("192.0.2.1"), 2).is_some(), "IPv4");
        held.pop();
        assert!(
            AddrSlot::take(&open, ip("2001:db8:7:9::1"), 2).is_some(),
            "a slot freed"
        );
    }
}
