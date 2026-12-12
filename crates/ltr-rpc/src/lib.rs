//! The node's local API: JSON-RPC 2.0 at `POST /`, read-only REST under `/rest/`, and
//! server-sent events at `/events`. Every route needs HTTP Basic auth (cookie or configured
//! credentials, or an `--rpcauth` user limited to its role's methods, [`access`]). Bind it to
//! loopback only; the explorer and wallet servers call it on behalf of browsers, which never talk
//! to the node directly.
#![forbid(unsafe_code)]

pub mod access;
pub mod auth;
pub mod client;
pub mod credentials;
pub mod datadir;
pub mod error;
pub mod health;
pub mod json;
pub mod jsonrpc;
pub mod login_limit;
pub mod methods;
pub mod metrics;
pub mod shutdown;
pub mod txoutproof;
pub mod web;

use std::convert::Infallible;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use ltr_node::{Node, NodeEvent};
use ltr_p2p::P2p;
use ltr_primitives::BlockHash;
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};

pub use auth::{Auth, Role, RpcUser};
pub use error::RpcError;

/// Largest accepted request body: the administrator's (a maximum-weight block in hex fits with
/// room to spare).
pub const MAX_BODY: usize = 64 << 20;
/// Largest request body of a `mining` user: a maximum-weight block (16,000,000 weight units,
/// so at most 16,000,000 bytes) in hex, and 1 MiB for the rest of the request.
pub const MAX_BODY_MINING: usize = 32_000_000 + (1 << 20);
/// Largest request body of a `read` or `wallet` user: a standard transaction in hex (400,000
/// weight units at most) fits.
pub const MAX_BODY_LIMITED: usize = 1 << 20;

/// The largest request body a user with `role` may send. The credentials are checked first, so
/// nobody without them gets a body read at all.
pub const fn max_body(role: Role) -> usize {
    match role {
        Role::Admin => MAX_BODY,
        Role::Mining => MAX_BODY_MINING,
        Role::Read | Role::Wallet => MAX_BODY_LIMITED,
    }
}

/// What a user with `role` may ask for in one request body ([`jsonrpc::Limits`]).
pub const fn batch_limits(role: Role) -> jsonrpc::Limits {
    match role {
        Role::Admin => jsonrpc::Limits::ADMIN,
        Role::Read | Role::Mining | Role::Wallet => jsonrpc::Limits::LIMITED,
    }
}

/// Limits on the work the API takes on at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServeLimits {
    /// `getblocktemplate` long-polls waiting at once at most; each holds a blocking thread
    /// while it waits. A long-poll over the cap waits [`ServeLimits::longpoll_busy_wait`]
    /// without a thread and is then answered with the current template.
    pub max_longpolls: usize,
    /// See [`ServeLimits::max_longpolls`].
    pub longpoll_busy_wait: Duration,
    /// `gettxoutsetinfo` for a user other than the administrator: the totals are computed
    /// (a scan of the whole UTXO set under the node lock) at most once per this interval, and
    /// otherwise answered from the last computation, whose `height` and `bestblock` say which
    /// block they are at. The administrator's calls always compute.
    pub utxo_stats_interval: Duration,
}

impl Default for ServeLimits {
    fn default() -> Self {
        Self {
            max_longpolls: 16,
            longpoll_busy_wait: Duration::from_secs(10),
            utxo_stats_interval: Duration::from_secs(60),
        }
    }
}

/// The last `gettxoutsetinfo` computed for the roles other than admin.
#[derive(Default)]
struct UtxoStats {
    /// The block the totals are at, and the answer.
    last: Option<(BlockHash, Value)>,
    /// When the last computation started.
    started: Option<Instant>,
    /// A computation is running.
    running: bool,
}

/// Clears [`UtxoStats::running`] when the computation ends, whether it returned or panicked.
struct Computing<'a>(&'a Mutex<UtxoStats>);

impl Drop for Computing<'_> {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running = false;
    }
}

#[derive(Clone)]
struct App {
    node: Arc<Node>,
    p2p: Option<Arc<P2p>>,
    auth: Arc<Auth>,
    shutdown: Arc<Notify>,
    limits: ServeLimits,
    longpolls: Arc<Semaphore>,
    utxo_stats: Arc<Mutex<UtxoStats>>,
}

/// Build the router with [`ServeLimits::default`]. `p2p` serves the network methods (`None`:
/// they report networking is disabled). `shutdown` is notified by the `stop` method.
pub fn router(
    node: Arc<Node>,
    p2p: Option<Arc<P2p>>,
    auth: Arc<Auth>,
    shutdown: Arc<Notify>,
) -> Router {
    router_with(node, p2p, auth, shutdown, ServeLimits::default())
}

/// [`router`] with its own `limits`.
pub fn router_with(
    node: Arc<Node>,
    p2p: Option<Arc<P2p>>,
    auth: Arc<Auth>,
    shutdown: Arc<Notify>,
    limits: ServeLimits,
) -> Router {
    let app = App {
        node,
        p2p,
        auth,
        shutdown,
        limits,
        longpolls: Arc::new(Semaphore::new(limits.max_longpolls)),
        utxo_stats: Arc::default(),
    };
    Router::new()
        .route("/", post(rpc))
        .route("/events", get(events))
        .route(
            "/rest/chaininfo",
            get(|s: State<App>| rest(s, "getblockchaininfo", vec![])),
        )
        .route(
            "/rest/block/{hash}",
            get(|s: State<App>, Path(h): Path<String>| {
                rest(s, "getblock", vec![json!(h), json!(2)])
            }),
        )
        .route(
            "/rest/headers/{hash}",
            get(|s: State<App>, Path(h): Path<String>| rest(s, "getblockheader", vec![json!(h)])),
        )
        .route(
            "/rest/blockhash/{height}",
            get(|s: State<App>, Path(h): Path<u64>| rest(s, "getblockhash", vec![json!(h)])),
        )
        .route(
            "/rest/mempool/info",
            get(|s: State<App>| rest(s, "getmempoolinfo", vec![])),
        )
        .route(
            "/rest/mempool/contents",
            get(|s: State<App>| rest(s, "getrawmempool", vec![json!(true)])),
        )
        .layer(middleware::from_fn_with_state(app.clone(), require_auth))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(app)
}

async fn require_auth(State(app): State<App>, req: Request, next: Next) -> Response {
    jsonrpc::authorize(&app.auth, req, next).await
}

async fn run(app: &App, method: String, mut params: Vec<Value>) -> Result<Value, RpcError> {
    // A long-poll holds a blocking thread while it waits: only `max_longpolls` at once. One
    // over the cap waits here, without a thread, and then gets the current template.
    let mut permit = None;
    if methods::is_long_poll(&method, &params) {
        if let Ok(p) = Arc::clone(&app.longpolls).try_acquire_owned() {
            permit = Some(p);
        } else {
            tracing::debug!(
                max = app.limits.max_longpolls,
                "too many long-polls waiting: this one is answered after a pause"
            );
            tokio::time::sleep(app.limits.longpoll_busy_wait).await;
            params.clear();
        }
    }
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        methods::call(
            &app.node,
            app.p2p.as_deref(),
            &app.shutdown,
            &method,
            &params,
        )
    })
    .await
    .unwrap_or_else(|e| Err(RpcError::internal(format!("handler failed: {e}"))))
}

/// `gettxoutsetinfo` for a user other than the administrator
/// ([`ServeLimits::utxo_stats_interval`]): the last answer when it is at the current tip, or
/// when one was computed less than the interval ago or is being computed; otherwise a new
/// computation. Without any answer yet and none allowed now: [`error::BUSY`].
async fn utxo_stats(app: &App) -> Result<Value, RpcError> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let tip = app.node.state().chain.tip().hash;
        let stats = &*app.utxo_stats;
        {
            let mut s = stats.lock().unwrap_or_else(PoisonError::into_inner);
            let cached = s.last.as_ref().map(|(_, v)| v.clone());
            if s.last.as_ref().is_some_and(|(at, _)| *at == tip) {
                return cached.ok_or_else(|| RpcError::internal("no cached answer"));
            }
            let due = !s.running
                && s.started
                    .is_none_or(|t| t.elapsed() >= app.limits.utxo_stats_interval);
            if !due {
                return cached.ok_or_else(|| {
                    RpcError::new(
                        error::BUSY,
                        format!(
                            "the UTXO set totals are computed at most once per {} s for this \
                             user: try again later",
                            app.limits.utxo_stats_interval.as_secs()
                        ),
                    )
                    .with_reason("rate_limited")
                });
            }
            s.running = true;
            s.started = Some(Instant::now());
        }
        let computing = Computing(stats);
        let answer = methods::utxo_set_info(&app.node);
        drop(computing);
        let (at, v) = answer?;
        stats.lock().unwrap_or_else(PoisonError::into_inner).last = Some((at, v.clone()));
        Ok(v)
    })
    .await
    .unwrap_or_else(|e| Err(RpcError::internal(format!("handler failed: {e}"))))
}

/// `method` for `user`: refused unless the user's role allows it ([`access`]); `help` lists only
/// what the user may call.
async fn run_as(
    app: &App,
    user: &RpcUser,
    method: String,
    params: Vec<Value>,
) -> Result<Value, RpcError> {
    if access::required_role(&method).is_some() && !access::allowed(user.role, &method) {
        tracing::warn!(user = %user.name, role = %user.role, method = %method, "method not allowed for this user");
        return Err(RpcError::new(
            error::METHOD_NOT_ALLOWED,
            "method not allowed for this user",
        )
        .with_reason("method_not_allowed"));
    }
    if method == "gettxoutsetinfo" && user.role != Role::Admin {
        return utxo_stats(app).await;
    }
    let help = method == "help";
    let result = run(app, method, params).await?;
    Ok(match result {
        Value::Array(names) if help => Value::Array(
            names
                .into_iter()
                .filter(|n| n.as_str().is_some_and(|m| access::allowed(user.role, m)))
                .collect(),
        ),
        other => other,
    })
}

/// A 413 for a body over `limit` bytes.
fn body_too_large(limit: usize) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("the request body is over the {limit} bytes this user may send\n"),
    )
        .into_response()
}

/// The body of `req`, at most `limit` bytes: refused at once when its declared length is over
/// the limit, and as soon as more arrives otherwise.
async fn read_body(req: Request, limit: usize) -> Result<Bytes, Response> {
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| u64::try_from(limit).is_ok_and(|l| n > l)) {
        return Err(body_too_large(limit));
    }
    axum::body::to_bytes(req.into_body(), limit)
        .await
        .map_err(|e| {
            if e.to_string().contains("length limit") {
                body_too_large(limit)
            } else {
                (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                    "the request body did not arrive whole\n",
                )
                    .into_response()
            }
        })
}

async fn rpc(
    State(app): State<App>,
    Extension(user): Extension<RpcUser>,
    req: Request,
) -> Response {
    if let Some(refused) = jsonrpc::refuse_browser_post(req.headers()) {
        return refused;
    }
    let body = match read_body(req, max_body(user.role)).await {
        Ok(b) => b,
        Err(refused) => {
            tracing::warn!(user = %user.name, role = %user.role, "refused an RPC request body");
            return refused;
        }
    };
    let limits = batch_limits(user.role);
    Json(
        jsonrpc::handle_limited(&body, limits, |method, params| {
            let (app, user) = (app.clone(), user.clone());
            async move {
                match params {
                    Value::Array(p) => run_as(&app, &user, method, p).await,
                    _ => Err(RpcError::params("params must be an array")),
                }
            }
        })
        .await,
    )
    .into_response()
}

async fn rest(State(app): State<App>, method: &'static str, params: Vec<Value>) -> Response {
    match run(&app, method.to_owned(), params).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            let status = match e.code {
                error::INVALID_ADDRESS_OR_KEY => StatusCode::NOT_FOUND,
                error::INVALID_PARAMETER | error::INVALID_PARAMS => StatusCode::BAD_REQUEST,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, Json(e.to_json())).into_response()
        }
    }
}

fn sse_event(item: &Result<NodeEvent, BroadcastStreamRecvError>) -> Event {
    match item {
        Ok(NodeEvent::BlockConnected { hash, height }) => Event::default()
            .event("block")
            .data(json!({ "hash": hash.to_string(), "height": height }).to_string()),
        Ok(NodeEvent::BlockDisconnected { hash, height }) => Event::default()
            .event("disconnect")
            .data(json!({ "hash": hash.to_string(), "height": height }).to_string()),
        Ok(NodeEvent::TxAdded { txid, wtxid }) => Event::default()
            .event("tx")
            .data(json!({ "txid": txid.to_string(), "wtxid": wtxid.to_string() }).to_string()),
        // The client fell behind and missed events: it should re-read state.
        Err(BroadcastStreamRecvError::Lagged(n)) => Event::default()
            .event("lagged")
            .data(json!({ "missed": n }).to_string()),
    }
}

async fn events(State(app): State<App>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(app.node.subscribe()).map(|item| Ok(sse_event(&item)));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests;
