//! Bounds on what a connection to the API may hold: how many are open, how long one may be quiet,
//! and how long a request's body may take. The API listens on this machine behind a
//! proxy, which bounds its own clients; these hold whoever connects.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::extract::connect_info::Connected;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::{IncomingStream, Listener};
use axum::{Json, Router};
use ltr_swap::protocol::ErrorResponse;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

/// Connections open at once; further ones wait in the system's queue. Below the 512 threads of the
/// blocking pool the engines' calls run on.
const MAX_CONNECTIONS: usize = 256;
/// A connection that neither reads nor writes for this long is closed: longer than any answer takes.
const IDLE: Duration = Duration::from_secs(180);
/// A request's body must be here this long after its headers.
const BODY: Duration = Duration::from_secs(10);
/// The largest body taken: an acceptance, the largest request, is some 20 kB.
const MAX_BODY: usize = 256 * 1024;

struct Limited {
    inner: TcpListener,
    slots: Arc<Semaphore>,
}

impl Listener for Limited {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Conn, SocketAddr) {
        // The semaphore is never closed.
        let slot = Arc::clone(&self.slots).acquire_owned().await.ok();
        let (stream, addr) = Listener::accept(&mut self.inner).await;
        let conn = Conn {
            stream,
            idle: Box::pin(tokio::time::sleep(IDLE)),
            _slot: slot,
        };
        (conn, addr)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

/// A connection that fails once it has been idle for [`IDLE`], and holds its slot until dropped.
struct Conn {
    stream: TcpStream,
    idle: Pin<Box<Sleep>>,
    _slot: Option<OwnedSemaphorePermit>,
}

impl Conn {
    fn watch<T>(&mut self, cx: &mut Context<'_>, poll: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if poll.is_ready() {
            self.idle.as_mut().reset(Instant::now() + IDLE);
            return poll;
        }
        match self.idle.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncRead for Conn {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let poll = Pin::new(&mut self.stream).poll_read(cx, buf);
        self.watch(cx, poll)
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.watch(cx, poll)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let poll = Pin::new(&mut self.stream).poll_flush(cx);
        self.watch(cx, poll)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// The peer's address, as the handlers read it.
#[derive(Clone, Copy, Debug)]
struct Peer(SocketAddr);

impl Connected<IncomingStream<'_, Limited>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Limited>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// In front of every request: its body read whole, within [`BODY`] and [`MAX_BODY`].
async fn whole_body(req: Request, next: Next) -> Response {
    let refuse = |code: StatusCode, why: &str| {
        let close = [(axum::http::header::CONNECTION, "close")];
        (code, close, Json(ErrorResponse { error: why.into() })).into_response()
    };
    let (mut parts, body) = req.into_parts();
    if let Some(axum::extract::ConnectInfo(Peer(addr))) = parts.extensions.get().copied() {
        parts.extensions.insert(axum::extract::ConnectInfo(addr));
    }
    match tokio::time::timeout(BODY, to_bytes(body, MAX_BODY)).await {
        Ok(Ok(bytes)) => {
            next.run(Request::from_parts(parts, Body::from(bytes)))
                .await
        }
        Ok(Err(_)) => refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the request body is too large or broke off",
        ),
        Err(_) => refuse(
            StatusCode::REQUEST_TIMEOUT,
            "the request body took too long",
        ),
    }
}

/// Serve `app` on `listener` until the process ends, within this module's bounds. Handlers get the
/// peer's address as `ConnectInfo<SocketAddr>`.
pub(crate) async fn serve(app: Router, listener: TcpListener) -> io::Result<()> {
    let listener = Limited {
        inner: listener,
        slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
    };
    let app = app.layer(axum::middleware::from_fn(whole_body));
    axum::serve(listener, app.into_make_service_with_connect_info::<Peer>()).await
}
