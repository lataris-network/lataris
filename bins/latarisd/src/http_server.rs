//! The HTTP server behind the RPC and metrics ports: HTTP/1 only, a deadline for a request's
//! headers, a cap on open connections in all and per client address, and, when every slot is
//! taken, an idle connection closed to make room, so slow, idle or numerous clients cannot hold
//! the sockets (and with them the node's file handles).

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::Service;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};

/// How many connections a listener keeps open.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Caps {
    /// In all. When every slot is taken, the connection idle longest is closed for a new one;
    /// with none idle, new ones wait in the listen queue until one closes.
    pub total: usize,
    /// From one client address; more are closed at once.
    pub per_address: usize,
    /// Loopback clients (the services on the node's own machine, which share 127.0.0.1) are held
    /// to the total only.
    pub loopback_exempt: bool,
}

/// The RPC listener's caps.
pub(crate) const RPC_CAPS: Caps = Caps {
    total: 128,
    per_address: 16,
    loopback_exempt: true,
};
/// The metrics listener's caps.
pub(crate) const METRICS_CAPS: Caps = Caps {
    total: 16,
    per_address: 4,
    loopback_exempt: true,
};
/// How long a client has to send a request's headers, counted from when its connection opens or
/// its last response was sent. A client slower than that, or idle that long, is disconnected.
pub(crate) const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The pause after a failed accept (the process out of file handles, say) before the next try.
const ACCEPT_RETRY: Duration = Duration::from_secs(1);
/// While every slot is busy, how often a new connection looks again for an idle one to close.
const IDLE_RECHECK: Duration = Duration::from_millis(100);
/// A connection that has sent no request yet counts as idle only after this.
const IDLE_GRACE: Duration = Duration::from_secs(2);

/// One open connection.
struct Conn {
    ip: IpAddr,
    /// When it was accepted.
    opened: Instant,
    /// Requests being answered on it.
    busy: Arc<AtomicUsize>,
    /// Requests it has sent.
    served: Arc<AtomicUsize>,
    /// Asks its task to close it.
    close: Arc<Notify>,
    /// Already asked.
    closing: bool,
}

/// The open connections, by the order they were accepted.
#[derive(Default)]
struct Open(Mutex<HashMap<u64, Conn>>);

impl Open {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Conn>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn from(&self, ip: IpAddr) -> usize {
        self.lock().values().filter(|c| c.ip == ip).count()
    }

    /// Register connection `id` from `ip`: the service that counts its requests, and what asks it
    /// to close.
    fn add(
        &self,
        id: u64,
        ip: IpAddr,
        inner: TowerToHyperService<Router>,
    ) -> (Counted, Arc<Notify>) {
        let busy = Arc::new(AtomicUsize::new(0));
        let served = Arc::new(AtomicUsize::new(0));
        let close = Arc::new(Notify::new());
        self.lock().insert(
            id,
            Conn {
                ip,
                opened: Instant::now(),
                busy: Arc::clone(&busy),
                served: Arc::clone(&served),
                close: Arc::clone(&close),
                closing: false,
            },
        );
        (
            Counted {
                inner,
                busy,
                served,
            },
            close,
        )
    }

    /// Ask the oldest connection answering no request to close, unless one is closing already;
    /// false if none was asked.
    fn close_one_idle(&self) -> bool {
        let mut open = self.lock();
        if open.values().any(|c| c.closing) {
            return false;
        }
        // Idle: answering nothing, after a request or past a short grace (a connection just
        // accepted may not have sent its request yet).
        let idle = open
            .iter_mut()
            .filter(|(_, c)| {
                !c.closing
                    && c.busy.load(Ordering::SeqCst) == 0
                    && (c.served.load(Ordering::SeqCst) > 0 || c.opened.elapsed() >= IDLE_GRACE)
            })
            .min_by_key(|(id, _)| **id)
            .map(|(_, c)| c);
        match idle {
            Some(c) => {
                c.closing = true;
                c.close.notify_one();
                true
            }
            None => false,
        }
    }
}

/// Counts the requests a connection is answering, and those it has sent.
#[derive(Clone)]
struct Counted {
    inner: TowerToHyperService<Router>,
    busy: Arc<AtomicUsize>,
    served: Arc<AtomicUsize>,
}

/// One request being answered.
struct Busy(Arc<AtomicUsize>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Service<hyper::Request<Incoming>> for Counted {
    type Response = axum::response::Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn call(&self, req: hyper::Request<Incoming>) -> Self::Future {
        self.busy.fetch_add(1, Ordering::SeqCst);
        self.served.fetch_add(1, Ordering::SeqCst);
        let busy = Busy(Arc::clone(&self.busy));
        let answer = self.inner.call(req);
        Box::pin(async move {
            let r = answer.await;
            drop(busy);
            r
        })
    }
}

/// Serve `app` on `listener` until `shutdown` completes, within `caps`, each connection closed
/// when a request's headers take longer than `header_read_timeout`. A failed accept is logged
/// and tried again after a short pause; it never ends the server.
///
/// On `shutdown` no new connection is accepted, open ones are asked to finish the request in
/// progress and close, and this returns once they all have. Dropping the future (aborting its
/// task) asks them the same.
pub(crate) async fn serve(
    listener: TcpListener,
    app: Router,
    caps: Caps,
    header_read_timeout: Duration,
    shutdown: impl Future<Output = ()>,
) {
    let service = TowerToHyperService::new(app);
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(header_read_timeout);
    let slots = Arc::new(Semaphore::new(caps.total));
    let open = Arc::new(Open::default());
    let mut next_id: u64 = 0;
    // Changed (or dropped) when the open connections should finish.
    let (closing, _) = watch::channel(());
    let mut shutdown = pin!(shutdown);
    'accept: loop {
        let (stream, peer) = tokio::select! {
            biased;
            () = &mut shutdown => break,
            accepted = listener.accept() => match accepted {
                Ok(a) => a,
                // The client gave up before it was accepted: nothing to wait for.
                Err(e) if is_connection_error(&e) => continue,
                Err(e) => {
                    // Out of file handles, for one: the server stays, and tries again once some
                    // may have closed.
                    tracing::warn!(error = %e, "cannot accept an HTTP connection; trying again shortly");
                    tokio::select! {
                        biased;
                        () = &mut shutdown => break,
                        () = tokio::time::sleep(ACCEPT_RETRY) => continue,
                    }
                }
            },
        };
        let ip = peer.ip().to_canonical();
        if !(caps.loopback_exempt && ip.is_loopback()) && open.from(ip) >= caps.per_address {
            tracing::debug!(%ip, "HTTP connection refused: too many from this address");
            continue;
        }
        // A free slot; if none, one made by closing an idle connection (looked for again while
        // waiting, as busy ones finish).
        let slot = loop {
            if let Ok(slot) = Arc::clone(&slots).try_acquire_owned() {
                break slot;
            }
            open.close_one_idle();
            tokio::select! {
                biased;
                () = &mut shutdown => break 'accept,
                slot = Arc::clone(&slots).acquire_owned() => match slot {
                    Ok(slot) => break slot,
                    Err(_) => break 'accept, // the semaphore is never closed
                },
                () = tokio::time::sleep(IDLE_RECHECK) => {}
            }
        };
        let id = next_id;
        next_id = next_id.wrapping_add(1);
        let (svc, close) = open.add(id, ip, service.clone());
        let conn = http.serve_connection(TokioIo::new(stream), svc);
        tokio::spawn(run_connection(
            conn,
            closing.subscribe(),
            close,
            slot,
            Arc::clone(&open),
            id,
        ));
    }
    drop(listener);
    closing.send_replace(());
    // Every slot back means every connection has closed.
    if let Ok(all) = u32::try_from(caps.total) {
        let _ = slots.acquire_many(all).await;
    }
}

/// Serve one connection until it ends, closing it gracefully when the server shuts down
/// (`closing`) or when it is asked to make room (`close`); then free its `slot`.
async fn run_connection(
    conn: http1::Connection<TokioIo<tokio::net::TcpStream>, Counted>,
    mut closing: watch::Receiver<()>,
    close: Arc<Notify>,
    slot: OwnedSemaphorePermit,
    open: Arc<Open>,
    id: u64,
) {
    let mut conn = pin!(conn);
    let mut asked = false;
    loop {
        tokio::select! {
            result = conn.as_mut() => {
                if let Err(e) = result {
                    tracing::debug!(error = %e, "HTTP connection closed");
                }
                break;
            }
            _ = closing.changed(), if !asked => {
                asked = true;
                conn.as_mut().graceful_shutdown();
            }
            () = close.notified(), if !asked => {
                asked = true;
                conn.as_mut().graceful_shutdown();
            }
        }
    }
    // The slot is free once the connection is closed; it is forgotten only after, so a new
    // connection waiting for that slot never closes a second idle one for it.
    drop(slot);
    open.lock().remove(&id);
}

/// An accept error about that one connection (the client reset it first), not the listener.
fn is_connection_error(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::net::SocketAddr;

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;

    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: test\r\n\r\n";

    /// A server on a free loopback port answering `GET /` with `ok`; it stops when the sender
    /// sends or is dropped.
    async fn start(
        max_connections: usize,
        header_read_timeout: Duration,
    ) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<()>) {
        start_with(
            Caps {
                total: max_connections,
                per_address: usize::MAX,
                loopback_exempt: false,
            },
            header_read_timeout,
        )
        .await
    }

    async fn start_with(
        caps: Caps,
        header_read_timeout: Duration,
    ) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = Router::new().route("/", get(|| async { "ok" })).route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(1_500)).await;
                "ok"
            }),
        );
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, app, caps, header_read_timeout, async {
            let _ = stopped.await;
        }));
        (addr, stop, server)
    }

    /// What arrives on `s` until a whole `ok` response, the end of the stream, or `wait`; `None`
    /// if nothing arrived in that time.
    async fn read_response(s: &mut TcpStream, wait: Duration) -> Option<String> {
        let deadline = tokio::time::Instant::now() + wait;
        let mut got = Vec::new();
        let mut buf = [0_u8; 1024];
        loop {
            match tokio::time::timeout_at(deadline, s.read(&mut buf)).await {
                Err(_) | Ok(Ok(0) | Err(_)) => break,
                Ok(Ok(n)) => {
                    got.extend_from_slice(&buf[..n]);
                    if got.ends_with(b"\r\n\r\nok") {
                        break;
                    }
                }
            }
        }
        (!got.is_empty()).then(|| String::from_utf8_lossy(&got).into_owned())
    }

    /// Send `GET /` on `s` and check its response; the connection stays open (keep-alive).
    async fn get_ok(s: &mut TcpStream) {
        s.write_all(REQUEST).await.expect("send");
        let r = read_response(s, Duration::from_secs(5))
            .await
            .expect("a response");
        assert!(r.starts_with("HTTP/1.1 200 OK") && r.ends_with("ok"), "{r}");
    }

    /// Wait until the server closes `s` (end of stream or a reset); what it sent before.
    async fn until_closed(s: &mut TcpStream) -> Vec<u8> {
        let mut rest = Vec::new();
        let _ = s.read_to_end(&mut rest).await;
        rest
    }

    #[tokio::test]
    async fn a_client_that_does_not_finish_its_headers_is_disconnected_after_the_timeout() {
        let timeout = Duration::from_secs(1);
        let (addr, _stop, _server) = start(4, timeout).await;
        let began = Instant::now();
        // Headers cut short, nothing at all, and nothing after a first request.
        let mut slow = TcpStream::connect(addr).await.expect("connect");
        slow.write_all(b"GET / HTTP/1.1\r\nHost: te")
            .await
            .expect("send");
        let mut silent = TcpStream::connect(addr).await.expect("connect");
        let mut idle = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut idle).await;
        for (name, s) in [
            ("slow", &mut slow),
            ("silent", &mut silent),
            ("idle", &mut idle),
        ] {
            let rest = tokio::time::timeout(Duration::from_secs(5), until_closed(s))
                .await
                .unwrap_or_else(|_| panic!("the {name} client is still connected after 5 s"));
            assert!(
                !rest.starts_with(b"HTTP/1.1 200"),
                "{name}: {}",
                String::from_utf8_lossy(&rest)
            );
        }
        let took = began.elapsed();
        assert!(
            took >= timeout / 2 && took < timeout * 3,
            "closed after {took:?}, not about {timeout:?}"
        );
        // The server goes on serving.
        let mut next = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut next).await;
    }

    #[tokio::test]
    async fn when_full_an_idle_connection_makes_room_and_a_busy_one_is_kept() {
        // Review round 2: idle keep-alive connections could hold every slot for the 30-s header
        // timeout each.
        let (addr, _stop, _server) = start(2, HEADER_READ_TIMEOUT).await;
        let mut first = TcpStream::connect(addr).await.expect("connect");
        let mut second = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut first).await;
        get_ok(&mut second).await;
        // Both idle: a third is served at once, and the oldest idle connection is closed for it.
        let mut third = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut third).await;
        let rest = tokio::time::timeout(Duration::from_secs(2), until_closed(&mut first))
            .await
            .expect("the oldest idle connection was closed");
        assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
        get_ok(&mut second).await;

        // A connection answering a request is not closed: with both slots busy, a new one waits.
        let mut slow = TcpStream::connect(addr).await.expect("connect");
        slow.write_all(b"GET /slow HTTP/1.1\r\nHost: test\r\n\r\n")
            .await
            .expect("send");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut slow2 = TcpStream::connect(addr).await.expect("connect");
        slow2
            .write_all(b"GET /slow HTTP/1.1\r\nHost: test\r\n\r\n")
            .await
            .expect("send");
        let mut waiting = TcpStream::connect(addr).await.expect("connect");
        waiting.write_all(REQUEST).await.expect("send");
        for s in [&mut slow, &mut slow2] {
            let r = read_response(s, Duration::from_secs(5))
                .await
                .expect("the slow request is answered");
            assert!(r.starts_with("HTTP/1.1 200 OK"), "{r}");
        }
        let r = read_response(&mut waiting, Duration::from_secs(5))
            .await
            .expect("served once a slot is free");
        assert!(r.starts_with("HTTP/1.1 200 OK"), "{r}");
    }

    #[tokio::test]
    async fn one_address_holds_at_most_its_share_of_the_connections() {
        // Review round 2: one client could take every RPC slot.
        let caps = Caps {
            total: 8,
            per_address: 2,
            loopback_exempt: false,
        };
        let (addr, _stop, _server) = start_with(caps, HEADER_READ_TIMEOUT).await;
        let mut a = TcpStream::connect(addr).await.expect("connect");
        let mut b = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut a).await;
        get_ok(&mut b).await;
        let mut c = TcpStream::connect(addr).await.expect("connect");
        let rest = tokio::time::timeout(Duration::from_secs(2), until_closed(&mut c))
            .await
            .expect("a third connection from the address is closed");
        assert_eq!(rest, Vec::<u8>::new());
        // Once one closes, the address may open another.
        drop(a);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut d = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut d).await;
    }

    #[tokio::test]
    async fn a_request_is_answered_and_shutdown_closes_the_open_connections() {
        let (addr, stop, server) = start(RPC_CAPS.total, HEADER_READ_TIMEOUT).await;
        let mut s = TcpStream::connect(addr).await.expect("connect");
        get_ok(&mut s).await;
        get_ok(&mut s).await;
        // On shutdown the idle connection closes at once, not after the header timeout, and the
        // server returns.
        stop.send(()).expect("stop");
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("the server returned")
            .expect("no panic");
        let rest = tokio::time::timeout(Duration::from_secs(1), until_closed(&mut s))
            .await
            .expect("closed");
        assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
        assert!(
            TcpStream::connect(addr).await.is_err(),
            "nothing listens any more"
        );
    }
}
