//! `ltr-walletd`: the Lataris wallet service.
//!
//! It holds one wallet directory, follows a latarisd node over JSON-RPC (applying blocks,
//! rolling back reorganisations, watching the mempool), and serves a wallet JSON-RPC API on
//! loopback with its own cookie. Private keys never leave the process; the encrypted secrets
//! are decrypted only by `unlock` and forgotten on `lock` or after the unlock timeout.
//!
//! With `--web-dir` it also serves the web wallet (`apps/wallet-web`) and a browser API with
//! sessions, CSRF tokens and origin checks: see [`web`]. With `--webhook-url` it posts signed
//! invoice events to a receiver: see [`webhook`]. With `--pay-bind` it also serves a payment page
//! for customers on a second listener of its own: see [`pay`].
#![forbid(unsafe_code)]

pub mod attempts;
pub mod methods;
pub mod node;
pub mod offline;
pub mod pay;
pub mod service;
pub mod stamp;
pub mod web;
pub mod webhook;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ltr_rpc::jsonrpc::AUTH_FAILURE_DELAY;
use ltr_rpc::{Auth, RpcError, jsonrpc};
use serde_json::Value;

use crate::service::Service;
use crate::web::{SIGN_IN_MAX_BODY, Sessions, WEB_MAX_BODY, WEB_METHODS, WebConfig};

/// Default wallet RPC port of `network` (the node's RPC port plus two).
pub const fn default_port(network: ltr_primitives::Network) -> u16 {
    network.default_rpc_port() + 2
}

#[derive(Clone)]
struct App {
    service: Arc<Service>,
    auth: Arc<Auth>,
    sessions: Arc<Sessions>,
    web: Arc<WebConfig>,
    /// The one turn for a browser's large calls ([`web::WEB_MAX_BUNDLE_BODY`],
    /// [`web::WEB_HEAVY_METHODS`]).
    large: Large,
}

/// Who sends a JSON-RPC body.
#[derive(Clone)]
enum Caller {
    /// The command-line client, with the cookie: every method, and `websignin`.
    Cli,
    /// A browser session (its id): [`WEB_METHODS`] only, with the browser's rules (R-11).
    Web(String),
}

/// Run a method that may take a while off the server's own threads.
async fn blocking(f: Box<dyn FnOnce() -> methods::R + Send>) -> methods::R {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(RpcError::internal(format!("handler failed: {e}"))))
}

/// The refusal of a method the web wallet's pages do not have.
fn not_for_a_page(method: &str) -> RpcError {
    RpcError::new(
        ltr_rpc::error::METHOD_NOT_FOUND,
        format!("{method} is not available to the web wallet"),
    )
    .with_reason("not_available_here")
    .with_data("method", serde_json::json!(method))
}

/// Run a JSON-RPC body for `caller`.
async fn run_rpc(app: &App, body: &[u8], caller: &Caller) -> Value {
    jsonrpc::handle(body, |method, params| {
        let app = app.clone();
        let caller = caller.clone();
        async move {
            let svc = Arc::clone(&app.service);
            match (&caller, method.as_str()) {
                (Caller::Cli, "websignin") => {
                    let token = app
                        .sessions
                        .issue_sign_in()
                        .ok_or_else(|| RpcError::internal("no randomness available"))?;
                    Ok(serde_json::json!({
                        "token": token,
                        "expires_in": web::SIGN_IN_TTL.as_secs(),
                    }))
                }
                // R-11's one opening: the words of a new wallet not yet checked (web.rs).
                (Caller::Web(_), web::WEB_REVEAL_RULE) => {
                    blocking(Box::new(move || {
                        methods::web_reveal_mnemonic(&svc, &params)
                    }))
                    .await
                }
                // The same opening for split recovery words ([WAL-16], web.rs).
                (Caller::Web(_), m) if web::WEB_SHEETS_RULE.contains(&m) => {
                    blocking(Box::new(move || {
                        methods::web_sheets(&svc, &method, &params)
                    }))
                    .await
                }
                (Caller::Web(_), m) if !WEB_METHODS.contains(&m) => Err(not_for_a_page(m)),
                // A new wallet made from the page keeps its record of words not yet checked.
                (Caller::Web(_), "createwallet") => {
                    blocking(Box::new(move || methods::web_create_wallet(&*svc, &params))).await
                }
                // A shared wallet from the page: only as a cosigner, and from new words with the
                // same record (web.rs).
                (Caller::Web(_), "createmultisig") => {
                    blocking(Box::new(move || {
                        methods::web_create_multisig(&*svc, &params)
                    }))
                    .await
                }
                (Caller::Web(id), "rescan") => {
                    let id = id.clone();
                    blocking(Box::new(move || methods::web_rescan(&svc, &id, &params))).await
                }
                (Caller::Web(id), "unlock") => {
                    let id = id.clone();
                    blocking(Box::new(move || {
                        methods::web_unlock(&svc, &id, &params, web::MAX_WEB_UNLOCK_SECS)
                    }))
                    .await
                }
                (Caller::Web(id), "getrecoverychallenge") => {
                    let positions = web::random_positions(ltr_wallet::mnemonic::WORDS)
                        .ok_or_else(|| RpcError::internal("no randomness available"))?;
                    app.sessions.set_challenge(id, positions);
                    // 1-based, as people count words.
                    Ok(serde_json::json!({ "positions": positions.map(|i| i + 1) }))
                }
                (Caller::Web(id), "checkrecoverywords") => {
                    let positions = app.sessions.take_challenge(id).ok_or_else(|| {
                        RpcError::params("no open check: ask getrecoverychallenge first")
                    })?;
                    blocking(Box::new(move || {
                        methods::check_recovery_words(&*svc, &params, &positions)
                    }))
                    .await
                }
                // A new password ends every browser session but the one that set it (from the
                // command line: every one), so a session taken over before the change ends.
                (_, "changepassword") => {
                    let result =
                        blocking(Box::new(move || methods::call(&svc, &method, &params))).await;
                    if result.is_ok() {
                        let keep = match &caller {
                            Caller::Web(id) => Some(id.as_str()),
                            Caller::Cli => None,
                        };
                        let ended = app.sessions.remove_all_but(keep);
                        tracing::info!(
                            ended,
                            "wallet password changed: other browser sessions ended"
                        );
                    }
                    result
                }
                (Caller::Web(id), _) => {
                    let id = id.clone();
                    blocking(Box::new(move || {
                        methods::web_call(&svc, &id, &method, &params)
                    }))
                    .await
                }
                (Caller::Cli, _) => {
                    blocking(Box::new(move || methods::call(&svc, &method, &params))).await
                }
            }
        }
    })
    .await
}

/// The one turn for a browser's large calls, and how long a call may take to send its body in it.
#[derive(Clone)]
struct Large {
    turn: Arc<tokio::sync::Semaphore>,
    body_time: Duration,
}

impl Default for Large {
    fn default() -> Self {
        Self {
            turn: Arc::new(tokio::sync::Semaphore::new(1)),
            body_time: web::WEB_BUNDLE_BODY_TIME,
        }
    }
}

/// Read a request body of at most `limit` bytes; `Err` is the 413 to answer.
async fn body_within(body: Body, limit: usize) -> Result<Bytes, Response> {
    axum::body::to_bytes(body, limit).await.map_err(|_| {
        web::error(
            StatusCode::PAYLOAD_TOO_LARGE,
            &format!("the request body is larger than {limit} bytes"),
        )
    })
}

/// `POST /`: the JSON-RPC API, for the command-line client (cookie auth). The credentials are
/// checked before any of the body is read (review finding L4): a request without them costs the
/// service its headers only.
async fn rpc(State(app): State<App>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    if let Some(refused) = jsonrpc::refuse_browser_post(&parts.headers) {
        return refused;
    }
    let given = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if !app.auth.check(given) {
        tracing::warn!("rejected an RPC request with bad or missing credentials");
        tokio::time::sleep(AUTH_FAILURE_DELAY).await;
        return jsonrpc::unauthorized();
    }
    let body = match body_within(body, ltr_rpc::MAX_BODY).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    axum::Json(run_rpc(&app, &body, &Caller::Cli).await).into_response()
}

/// `GET /api/session` (with the session's CSRF token): the network, or 401 / 403. The token
/// itself is never in this answer: only the sign-in's carries it.
async fn session_get(State(app): State<App>, method: Method, headers: HeaderMap) -> Response {
    if let Some(refused) = web::refuse(&app.sessions, &method, &headers) {
        return refused;
    }
    axum::Json(web::session_info_json(app.service.network().name())).into_response()
}

/// `POST /api/session` with `{"token": …}`: sign in with a one-time token from the link. Its
/// answer is the only one that carries the session's CSRF token.
async fn session_post(State(app): State<App>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    if !web::same_origin(&parts.headers) {
        return web::error(StatusCode::FORBIDDEN, "cross-origin request refused");
    }
    // Nothing vouches for the sender yet: a small body only.
    let body = match body_within(body, SIGN_IN_MAX_BODY).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let token = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    // A one-time token from `websignin`, never the API cookie (R-11).
    if !app.sessions.take_sign_in(&token) {
        tracing::warn!("rejected a web sign-in with an unknown, used or expired token");
        tokio::time::sleep(AUTH_FAILURE_DELAY).await;
        return web::error(
            StatusCode::UNAUTHORIZED,
            "that link is used up or expired: ltr-wallet-cli weburl prints a new one, good for one sign-in within 10 minutes",
        );
    }
    let Some((id, csrf)) = app.sessions.create() else {
        return web::error(StatusCode::INTERNAL_SERVER_ERROR, "no randomness available");
    };
    tracing::info!("web wallet signed in");
    (
        [(header::SET_COOKIE, app.sessions.set_cookie(Some(&id)))],
        axum::Json(web::session_json(&csrf, app.service.network().name())),
    )
        .into_response()
}

/// `DELETE /api/session`: sign out, which ends every browser session (this one and any other:
/// a session someone else took over ends when the user signs out), and locks the wallet if a
/// browser unlocked it.
async fn session_delete(State(app): State<App>, method: Method, headers: HeaderMap) -> Response {
    if let Some(refused) = web::refuse(&app.sessions, &method, &headers) {
        return refused;
    }
    let ended = app.sessions.remove_all_but(None);
    let svc = Arc::clone(&app.service);
    let locked = tokio::task::spawn_blocking(move || methods::lock_web_unlock(&svc))
        .await
        .unwrap_or(false);
    tracing::info!(ended, locked, "signed out: every browser session ended");
    (
        [(header::SET_COOKIE, app.sessions.set_cookie(None))],
        axum::Json(Value::Null),
    )
        .into_response()
}

/// `POST /api/rpc`: the JSON-RPC API for a signed-in browser, limited to [`WEB_METHODS`]. The
/// session and its token are checked before the body is read. A body is at most [`WEB_MAX_BODY`],
/// but for a call that names one of [`web::WEB_BUNDLE_METHODS`] in its header
/// ([`web::METHOD_HEADER`]); one declared larger is refused unread. A body past it (or, with that
/// header, of no declared length) is read, and a call of one of [`web::WEB_HEAVY_METHODS`] runs,
/// only in the service's one turn for large calls, so many requests at once never make the service
/// hold many bundles; a call keeps its turn until it ends, whether or not its browser still waits. In
/// that turn a body has [`web::WEB_BUNDLE_BODY_TIME`] to arrive.
async fn web_rpc(State(app): State<App>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let id = match web::check(&app.sessions, &parts.method, &parts.headers) {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let declared = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    let large = web::bundle_method(&parts.headers);
    let limit = match web::body_limit(large, declared) {
        Ok(n) => n,
        Err(why) => return web::error(StatusCode::PAYLOAD_TOO_LARGE, &why),
    };
    let mut turn = None;
    if large.is_some() && declared.is_none_or(|n| n > WEB_MAX_BODY) {
        match large_turn(&app).await {
            Ok(t) => turn = Some(t),
            Err(r) => return r,
        }
    }
    let read = match &turn {
        Some(_) => large_body_within(&app, body, limit).await,
        None => body_within(body, limit).await,
    };
    let body = match read {
        Ok(b) => b,
        Err(r) => return r,
    };
    if let Err(why) = web::check_large_body(&body, large) {
        return web::error(StatusCode::PAYLOAD_TOO_LARGE, &why);
    }
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    // One call per request: a batch would let one request try many passwords, or many
    // methods, past the per-request checks.
    if parsed.as_ref().is_some_and(Value::is_array) {
        return axum::Json(jsonrpc::response(
            Value::Null,
            Err(RpcError::new(
                ltr_rpc::error::INVALID_REQUEST,
                "batch requests are not accepted from a browser: send one call per request",
            )),
        ))
        .into_response();
    }
    let heavy = parsed
        .as_ref()
        .and_then(|v| v.get("method"))
        .and_then(Value::as_str)
        .is_some_and(|m| web::WEB_HEAVY_METHODS.contains(&m));
    drop(parsed);
    if heavy && turn.is_none() {
        match large_turn(&app).await {
            Ok(t) => turn = Some(t),
            Err(r) => return r,
        }
    }
    // A method that has begun runs to its end, also where its browser has gone and this request with
    // it: so it runs in a task of its own, which keeps the turn until then. The answer is made into
    // bytes in the turn too, since a bundle's is large.
    tokio::spawn(async move {
        let answer = axum::Json(run_rpc(&app, &body, &Caller::Web(id)).await).into_response();
        drop(turn);
        answer
    })
    .await
    .unwrap_or_else(|e| {
        web::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("handler failed: {e}"),
        )
    })
}

/// [`body_within`] in the turn for large calls: a body not there in time is given up (408), so an
/// upload that stalls does not keep the turn from every other large call.
async fn large_body_within(app: &App, body: Body, limit: usize) -> Result<Bytes, Response> {
    let time = app.large.body_time;
    tokio::time::timeout(time, body_within(body, limit))
        .await
        .unwrap_or_else(|_| {
            tracing::warn!(
                seconds = time.as_secs(),
                "gave up a large upload that did not finish in time"
            );
            Err(web::error(
                StatusCode::REQUEST_TIMEOUT,
                &format!(
                    "the upload did not finish within {} seconds: send it again",
                    time.as_secs()
                ),
            ))
        })
}

/// Wait for the one turn for a browser's large calls.
async fn large_turn(app: &App) -> Result<tokio::sync::OwnedSemaphorePermit, Response> {
    Arc::clone(&app.large.turn)
        .acquire_owned()
        .await
        .map_err(|_| web::error(StatusCode::SERVICE_UNAVAILABLE, "the service is stopping"))
}

/// The web app's files (`GET` anything else).
async fn files(State(app): State<App>, method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return web::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    if uri.path() == "/api" || uri.path().starts_with("/api/") {
        return web::error(StatusCode::NOT_FOUND, "no such API route");
    }
    match &app.web.dir {
        Some(dir) => ltr_rpc::web::serve(dir, &uri).await,
        None => web::error(
            StatusCode::NOT_FOUND,
            "the web wallet is not enabled (start ltr-walletd with --web-dir)",
        ),
    }
}

/// Whether `path` is the browser API's (`/api` and below).
fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// Every answer under `/api` is the wallet's own state at that moment (a session, a balance, an
/// error): `Cache-Control: no-store`, so no browser cache, proxy or the installed web wallet's
/// service worker ever keeps or replays one. The app's files keep their own caching.
async fn no_store_api(req: Request, next: Next) -> Response {
    let api = is_api_path(req.uri().path());
    let mut r = next.run(req).await;
    if api {
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    r
}

/// Every request must name this server in `Host` (against DNS rebinding).
async fn check_host(State(app): State<App>, req: Request, next: Next) -> Response {
    if web::host_allowed(req.headers(), &app.web.extra_hosts) {
        return next.run(req).await;
    }
    tracing::warn!(host = ?req.headers().get(header::HOST), "refused a request for another host");
    web::error(StatusCode::MISDIRECTED_REQUEST, "unknown Host")
}

/// The wallet service's routes: JSON-RPC at `POST /` (cookie auth), the web wallet's session
/// and API under `/api/`, and the web app's files.
pub fn router(service: Arc<Service>, auth: Arc<Auth>, web: WebConfig) -> Router {
    let app = App {
        service,
        auth,
        sessions: Arc::new(Sessions::new(web.port)),
        web: Arc::new(web),
        large: Large::default(),
    };
    routes(app)
}

fn routes(app: App) -> Router {
    Router::new()
        .route("/", post(rpc).get(files))
        // Each handler reads its own body, after its credentials are checked: the sign-in at
        // most SIGN_IN_MAX_BODY, a browser session WEB_MAX_BODY (WEB_MAX_BUNDLE_BODY for a
        // shared wallet's bundles, one at a time), the cookie API MAX_BODY (for raw transactions
        // and PSLTs of any size).
        .route(
            "/api/session",
            get(session_get)
                .post(session_post)
                .delete(session_delete)
                .layer(DefaultBodyLimit::max(WEB_MAX_BODY)),
        )
        .route("/api/rpc", post(web_rpc))
        .fallback(files)
        .layer(middleware::map_response(ltr_rpc::web::security_headers))
        .layer(middleware::from_fn_with_state(app.clone(), check_host))
        .layer(DefaultBodyLimit::max(ltr_rpc::MAX_BODY))
        // Outermost, so a refusal (a foreign Host, a body too large) under /api is not kept either.
        .layer(middleware::from_fn(no_store_api))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(status, headers lower-cased)` of one GET over a fresh connection.
    async fn fetch(port: u16, path: &str) -> (u16, String) {
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let out = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        })
        .await
        .unwrap()
        .to_ascii_lowercase();
        let head = out.split("\r\n\r\n").next().unwrap_or_default().to_owned();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head)
    }

    /// The reveal rule is where the allowlist is enforced, for every browser session (the Android
    /// app's bridge included, through this router): the words of a wallet made from the page, with
    /// the password, until the first check passes, then never; the command line is not touched.
    #[tokio::test]
    async fn a_browser_reads_the_words_only_under_the_reveal_rule() {
        use crate::service::tests::{PW, service_without_wallet};
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let app = App {
            service: service_without_wallet(&dir),
            auth: Arc::new(Auth::create_cookie(&dir).unwrap()),
            sessions: Arc::new(Sessions::new(0)),
            web: Arc::new(WebConfig::default()),
            large: Large::default(),
        };
        let rpc = |caller: Caller, method: &str, params: Value| {
            let app = app.clone();
            let body = serde_json::to_vec(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
            )
            .unwrap();
            async move { run_rpc(&app, &body, &caller).await }
        };
        let (id, _) = app.sessions.create().unwrap();
        let (other, _) = app.sessions.create().unwrap();
        let web = || Caller::Web(id.clone());
        let refused = |v: &Value| v["error"]["data"]["reason"] == json!("not_available_here");
        let r = rpc(web(), "revealmnemonic", json!([PW])).await;
        assert!(refused(&r), "no wallet: {r}");
        // Made from the page: the words again, with the password, until they are checked.
        let made = rpc(web(), "createwallet", json!([PW])).await;
        let words: Vec<String> = made["result"]["mnemonic"]
            .as_str()
            .unwrap()
            .split(' ')
            .map(str::to_owned)
            .collect();
        assert_eq!(words.len(), 24, "{made}");
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(info["result"]["words_unchecked"], json!(true), "{info}");
        let r = rpc(web(), "revealmnemonic", json!([PW])).await;
        assert_eq!(r["result"]["mnemonic"], json!(words.join(" ")), "{r}");
        assert_eq!(r["result"]["has_passphrase"], json!(false), "{r}");
        assert!(r["result"].get("passphrase").is_none(), "{r}");
        let r = rpc(web(), "revealmnemonic", json!(["wrong password"])).await;
        assert_eq!(r["error"]["data"]["reason"], json!("wrong_password"), "{r}");
        // testrestore stays the command line's.
        let r = rpc(web(), "testrestore", json!([words.join(" ")])).await;
        assert!(refused(&r), "{r}");
        // The browser's own check passes: the words are closed to every browser session.
        let c = rpc(web(), "getrecoverychallenge", json!([])).await;
        let given: Vec<&str> = c["result"]["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| words[usize::try_from(v.as_u64().unwrap() - 1).unwrap()].as_str())
            .collect();
        let r = rpc(web(), "checkrecoverywords", json!([PW, given])).await;
        assert_eq!(r["result"]["correct"], json!(true), "{r}");
        for caller in [web(), Caller::Web(other.clone())] {
            let r = rpc(caller, "revealmnemonic", json!([PW])).await;
            assert!(refused(&r), "{r}");
        }
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(info["result"]["words_unchecked"], json!(false), "{info}");
        let r = rpc(Caller::Cli, "revealmnemonic", json!([PW])).await;
        assert_eq!(r["result"]["mnemonic"], json!(words.join(" ")), "{r}");
    }

    /// A browser's shared-wallet rules ([WAL-7], web.rs): this device's keys before the wallet,
    /// with their password; a wallet only as a cosigner (a coordinator is the command line's);
    /// the words of new keys under the reveal rule; the next batch only with this session's own
    /// unlock.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one scenario, read top to bottom
    async fn a_browser_makes_a_shared_wallet_only_as_a_cosigner() {
        // covers: [WAL-7]
        use crate::service::tests::{PW, service_without_wallet};
        use ltr_primitives::Network;
        use ltr_wallet::Mnemonic;
        use ltr_wallet::multisig::multisig_keys;
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let app = App {
            service: service_without_wallet(&dir),
            auth: Arc::new(Auth::create_cookie(&dir).unwrap()),
            sessions: Arc::new(Sessions::new(0)),
            web: Arc::new(WebConfig::default()),
            large: Large::default(),
        };
        let rpc = |caller: Caller, method: &str, params: Value| {
            let app = app.clone();
            let body = serde_json::to_vec(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
            )
            .unwrap();
            async move { run_rpc(&app, &body, &caller).await }
        };
        let reason = |v: &Value| v["error"]["data"]["reason"].clone();
        let net = Network::Regtest;
        let other = |b: u8, start: u32, count: u32| {
            let keys = multisig_keys(
                &Mnemonic::from_entropy(&[b; 32]).to_seed(""),
                net,
                start,
                count,
            );
            ltr_wallet::watch_bundle_json(net, &keys)
        };
        let (id, _) = app.sessions.create().unwrap();
        let (second, _) = app.sessions.create().unwrap();
        let web = || Caller::Web(id.clone());

        // Everything is checked before the words are sealed: a count past 1,000 per chain, or
        // frames that cannot carry the bundle, leave nothing behind (the words would never have
        // been shown).
        let r = rpc(
            web(),
            "createmultisigkeys",
            json!({ "password": PW, "count": 1001 }),
        )
        .await;
        assert!(r["error"].is_object(), "{r}");
        let r = rpc(
            web(),
            "createmultisigkeys",
            json!({ "password": PW, "count": 300, "frame_bytes": 1000 }),
        )
        .await;
        assert!(r["error"].is_object(), "{r}");
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(
            info["result"]["multisig_keys_pending"],
            json!(false),
            "{info}"
        );

        // This device's keys first: the words once, the bundle, and the keys kept waiting.
        let made = rpc(
            web(),
            "createmultisigkeys",
            json!({ "password": PW, "count": 25 }),
        )
        .await;
        let words = made["result"]["mnemonic"].as_str().unwrap().to_owned();
        assert_eq!(words.split(' ').count(), 24, "{made}");
        let own = made["result"]["bundle"].clone();
        assert_eq!(own["keys"].as_array().unwrap().len(), 50);
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(info["result"]["loaded"], json!(false));
        assert_eq!(
            info["result"]["multisig_keys_pending"],
            json!(true),
            "{info}"
        );
        assert_eq!(info["result"]["multisig_keys_count"], json!(25));
        assert_eq!(info["result"]["multisig_keys_unchecked"], json!(true));
        // No other wallet is made meanwhile, new or restored.
        for r in [
            rpc(web(), "createwallet", json!([PW])).await,
            rpc(web(), "createwallet", json!([PW, words])).await,
        ] {
            assert_eq!(reason(&r), json!("multisig_keys_exist"), "{r}");
            assert_eq!(r["error"]["code"], json!(-4));
        }
        // The words again with their password, for a setup cut short before they were checked;
        // never without it, and never the passphrase.
        let r = rpc(web(), "revealmnemonic", json!(["wrong password"])).await;
        assert_eq!(reason(&r), json!("wrong_password"), "{r}");
        let r = rpc(web(), "revealmnemonic", json!([PW])).await;
        assert_eq!(
            r["result"],
            json!({ "mnemonic": words, "has_passphrase": false })
        );
        let again = rpc(web(), "createmultisigkeys", json!({ "password": PW })).await;
        assert_eq!(reason(&again), json!("multisig_keys_exist"), "{again}");
        // The bundle again, with the password only.
        let r = rpc(web(), "exportmultisigkeys", json!({ "count": 25 })).await;
        assert!(r["error"].is_object(), "{r}");
        // As many keys as were made, when no count is given.
        let r = rpc(web(), "exportmultisigkeys", json!({ "password": PW })).await;
        assert_eq!(r["result"]["keys"], own["keys"], "{r}");
        let r = rpc(
            web(),
            "exportmultisigkeys",
            json!({ "count": 25, "password": "wrong password" }),
        )
        .await;
        assert_eq!(reason(&r), json!("wrong_password"), "{r}");
        let r = rpc(
            web(),
            "exportmultisigkeys",
            json!({ "count": 25, "password": PW, "frame_bytes": 1000 }),
        )
        .await;
        assert_eq!(r["result"]["keys"], own["keys"], "{r}");
        assert_eq!(r["result"]["key_id"], made["result"]["key_id"]);
        assert_ne!(r["result"]["frames"].as_array().unwrap().len(), 0);
        // A browser session exports at most 1,000 keys per chain in one call.
        let r = rpc(
            web(),
            "exportmultisigkeys",
            json!({ "count": 1001, "password": PW }),
        )
        .await;
        assert!(r["error"].is_object(), "{r}");

        let cosigners = json!([other(1, 0, 25), own, other(3, 0, 25)]);
        // Never a coordinator from the page; a dry run of any setup is fine.
        let r = rpc(
            web(),
            "createmultisig",
            json!({ "threshold": 2, "cosigners": cosigners }),
        )
        .await;
        assert_eq!(reason(&r), json!("cosigner_keys_needed"), "{r}");
        let preview = rpc(
            web(),
            "createmultisig",
            json!({ "threshold": 2, "cosigners": cosigners, "dry_run": true }),
        )
        .await;
        let fingerprint = preview["result"]["setup_id"].clone();
        assert_eq!(preview["result"]["own_slot"], Value::Null, "{preview}");
        // With the keys' password the dry run knows this device's place; nothing is written yet.
        let mine = rpc(web(), "createmultisig", json!({ "threshold": 2, "cosigners": cosigners, "dry_run": true, "own_keys": true, "password": PW })).await;
        assert_eq!(mine["result"]["own_slot"], json!(1), "{mine}");
        assert_eq!(mine["result"]["setup_id"], fingerprint);
        assert_eq!(mine["result"]["cosigner_keys"][1]["own"], json!(true));
        assert_eq!(mine["result"]["keys"]["receive"], json!(25));
        // A setup without this device's keys is refused as a cosigner's wallet.
        let without = json!([other(1, 0, 25), other(2, 0, 25), other(3, 0, 25)]);
        let r = rpc(
            web(),
            "createmultisig",
            json!({ "threshold": 2, "cosigners": without, "own_keys": true, "password": PW }),
        )
        .await;
        assert_eq!(reason(&r), json!("multisig_not_a_cosigner"), "{r}");
        // A fingerprint given with the call must be the setup's.
        let r = rpc(web(), "createmultisig", json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true, "password": PW, "setup_id": "0".repeat(40) })).await;
        assert_eq!(reason(&r), json!("setup_id_mismatch"), "{r}");
        assert_eq!(r["error"]["data"]["setup_id"], fingerprint);
        // All of it: its first 16 digits alone are refused as too few, and nothing is made.
        let all = fingerprint.as_str().unwrap();
        assert_eq!(all.len(), 40);
        let r = rpc(web(), "createmultisig", json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true, "password": PW, "setup_id": &all[..16] })).await;
        assert_eq!(reason(&r), json!("setup_id_length"), "{r}");
        assert_eq!(r["error"]["data"]["digits"], json!(16));
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(info["result"]["loaded"], json!(false), "{info}");
        // From a page, the wallet is written only with the fingerprint the cosigners compared.
        let r = rpc(
            web(),
            "createmultisig",
            json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true, "password": PW }),
        )
        .await;
        assert_eq!(reason(&r), json!("setup_id_needed"), "{r}");
        let waiting = dir.join(ltr_wallet::cosigner::COSIGNER_KEYS_FILE);
        let state = dir.join(ltr_wallet::cosigner::COSIGNER_STATE_FILE);
        assert!(waiting.exists() && state.exists());
        let made = rpc(web(), "createmultisig", json!({ "threshold": 2, "cosigners": cosigners, "own_keys": true, "password": PW, "setup_id": fingerprint })).await;
        assert_eq!(made["result"]["own_slot"], json!(1), "{made}");
        assert_eq!(made["result"]["setup_id"], fingerprint);
        // The wallet holds the words now: their waiting file is gone, and its state file.
        assert!(!waiting.exists() && !state.exists());
        // With a wallet loaded, no key file is set aside: one put there is the person's to move.
        std::fs::write(&waiting, b"a key file").unwrap();
        let r = rpc(web(), "discardmultisigkeys", json!([])).await;
        assert_eq!(reason(&r), json!("wallet_exists"), "{r}");
        assert!(waiting.exists());
        std::fs::remove_file(&waiting).unwrap();
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        let m = &info["result"]["multisig"];
        assert_eq!(m["setup_id"], fingerprint, "{info}");
        assert_eq!(m["signs"], json!(true));
        assert_eq!(m["keys"]["receive"], json!(25));
        assert!(m["keys_left"]["receive"].as_u64().unwrap() > 0);
        assert_eq!(info["result"]["words_unchecked"], json!(true));
        // New words: the page may show them again with the password, until they are checked.
        let r = rpc(web(), "revealmnemonic", json!([PW])).await;
        assert_eq!(r["result"]["mnemonic"], json!(words), "{r}");
        let backup = rpc(web(), "exportmultisigsetup", json!([])).await;
        assert_eq!(backup["result"]["setup_id"], fingerprint, "{backup}");
        assert_eq!(backup["result"]["format"], json!("lataris-multisig-setup"));
        assert_eq!(
            backup["result"]["cosigners"][1]["keys"],
            cosigners[1]["keys"]
        );

        // The next batch: never without this session's own unlock.
        let later = json!([other(1, 25, 10), other(2, 25, 10), other(3, 25, 10)]);
        let r = rpc(
            web(),
            "importmultisigkeys",
            json!({ "cosigners": later, "dry_run": true }),
        )
        .await;
        assert_eq!(reason(&r), json!("wallet_locked"), "{r}");
        rpc(Caller::Cli, "unlock", json!([PW, 60])).await;
        let r = rpc(web(), "importmultisigkeys", json!({ "cosigners": later })).await;
        assert_eq!(reason(&r), json!("unlocked_elsewhere"), "{r}");
        let r = rpc(
            web(),
            "exportmultisigkeys",
            json!({ "start": 25, "count": 10 }),
        )
        .await;
        assert_eq!(reason(&r), json!("unlocked_elsewhere"), "{r}");
        rpc(Caller::Cli, "lock", json!([])).await;
        let r = rpc(web(), "unlock", json!([PW, 60])).await;
        assert!(r["error"].is_null(), "{r}");
        let r = rpc(
            Caller::Web(second.clone()),
            "importmultisigkeys",
            json!({ "cosigners": later }),
        )
        .await;
        assert_eq!(
            reason(&r),
            json!("unlocked_elsewhere"),
            "another session: {r}"
        );
        // Cosigner 1's later keys in the batch are not this device's own: refused.
        let r = rpc(
            web(),
            "importmultisigkeys",
            json!({ "cosigners": later, "dry_run": true }),
        )
        .await;
        assert_eq!(reason(&r), json!("multisig_own_key_differs"), "{r}");
        let own_later = rpc(
            web(),
            "exportmultisigkeys",
            json!({ "start": 25, "count": 10 }),
        )
        .await;
        // The file says whose keys these are, and of which shared wallet.
        assert_eq!(own_later["result"]["cosigner"], json!(1));
        assert_eq!(own_later["result"]["setup_id"], fingerprint);
        let later = json!([other(1, 25, 10), own_later["result"], other(3, 25, 10)]);
        let preview = rpc(
            web(),
            "importmultisigkeys",
            json!({ "cosigners": later, "dry_run": true }),
        )
        .await;
        let next = preview["result"]["setup_id"].clone();
        assert_ne!(next, fingerprint, "{preview}");
        assert_eq!(preview["result"]["added"], json!(60));
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(
            info["result"]["multisig"]["setup_id"], fingerprint,
            "a dry run writes nothing"
        );
        rpc(web(), "recordsetupsaved", json!([])).await;
        // Written only as the setup whose fingerprint was compared: a page must give it, and the
        // service refuses another one, or a part of it, before it writes anything.
        let r = rpc(web(), "importmultisigkeys", json!({ "cosigners": later })).await;
        assert_eq!(reason(&r), json!("setup_id_needed"), "{r}");
        for (id, why) in [
            (&fingerprint, "setup_id_mismatch"),
            (&json!(&next.as_str().unwrap()[..16]), "setup_id_length"),
        ] {
            for dry_run in [false, true] {
                let ask = json!({ "cosigners": later, "setup_id": id, "dry_run": dry_run });
                for caller in [web(), Caller::Cli] {
                    if matches!(caller, Caller::Cli) && dry_run {
                        continue;
                    }
                    let r = rpc(caller, "importmultisigkeys", ask.clone()).await;
                    assert_eq!(reason(&r), json!(why), "{r}");
                }
            }
        }
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        let m = &info["result"]["multisig"];
        assert_eq!(m["setup_id"], fingerprint, "nothing written: {m}");
        assert_eq!(m["setup_saved"], json!(true));
        let done = rpc(
            web(),
            "importmultisigkeys",
            json!({ "cosigners": later, "setup_id": next }),
        )
        .await;
        assert_eq!(done["result"]["setup_id"], next, "{done}");
        let info = rpc(web(), "getwalletinfo", json!([])).await;
        assert_eq!(
            info["result"]["multisig"]["setup_saved"],
            json!(false),
            "another setup, another file"
        );
        assert_eq!(done["result"]["keys"]["receive"], json!(35));
    }

    /// The words of this device's waiting cosigner keys: checked once, a page sees them no more,
    /// and the wallet made from them keeps no record of words to check. Setting the keys aside
    /// makes room for new ones. Every device given the same key files, in whatever order, makes the
    /// same setup with `by_key_id`; and the setup file and one cosigner's words, or sheets of them,
    /// restore that cosigner's wallet.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one setup from the keys to the restore, step by step
    async fn a_shared_wallet_from_checked_words_in_any_order_and_its_restore() {
        // covers: [WAL-7], [WAL-8]
        use crate::service::tests::{PW, service_without_wallet};
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let app_in = |name: &str| {
            let dir = tmp.path().join(name);
            let app = App {
                service: service_without_wallet(&dir),
                auth: Arc::new(Auth::create_cookie(&dir).unwrap()),
                sessions: Arc::new(Sessions::new(0)),
                web: Arc::new(WebConfig::default()),
                large: Large::default(),
            };
            let (id, _) = app.sessions.create().unwrap();
            (app, Caller::Web(id))
        };
        let rpc = |(app, caller): &(App, Caller), method: &str, params: Value| {
            let (app, caller) = (app.clone(), caller.clone());
            let body = serde_json::to_vec(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
            )
            .unwrap();
            async move { run_rpc(&app, &body, &caller).await }
        };
        let reason = |v: &Value| v["error"]["data"]["reason"].clone();
        let devices = [app_in("a"), app_in("b"), app_in("c")];
        let mut words = Vec::new();
        let mut files = Vec::new();
        for d in &devices {
            let keys = json!({ "password": PW, "count": 25 });
            let first = rpc(d, "createmultisigkeys", keys.clone()).await;
            // Set aside, and made again: other keys, and the first are kept.
            let r = rpc(d, "discardmultisigkeys", json!([])).await;
            let kept = r["result"]["kept_as"].as_str().unwrap().to_owned();
            assert!(d.0.service.dir().join(&kept).exists(), "{kept}");
            let r = rpc(d, "discardmultisigkeys", json!([])).await;
            assert_eq!(reason(&r), json!("no_multisig_keys"), "{r}");
            let made = rpc(d, "createmultisigkeys", keys).await;
            assert_ne!(made["result"]["key_id"], first["result"]["key_id"]);
            // The check of the words: wrong ones first, then the right ones.
            let phrase = made["result"]["mnemonic"].as_str().unwrap().to_owned();
            for right in [false, true] {
                let c = rpc(d, "getrecoverychallenge", json!([])).await;
                let typed: Vec<&str> = c["result"]["positions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        let i = usize::try_from(p.as_u64().unwrap()).unwrap() - 1;
                        if right {
                            phrase.split(' ').nth(i).unwrap()
                        } else {
                            "no"
                        }
                    })
                    .collect();
                let r = rpc(d, "checkrecoverywords", json!([PW, typed])).await;
                assert_eq!(r["result"]["correct"], json!(right), "{r}");
                let info = rpc(d, "getwalletinfo", json!([])).await;
                assert_eq!(info["result"]["multisig_keys_unchecked"], json!(!right));
            }
            let r = rpc(d, "revealmnemonic", json!([PW])).await;
            assert_eq!(reason(&r), json!("not_available_here"), "{r}");
            words.push(phrase);
            files.push(made["result"]["bundle"].clone());
        }

        // Each device lists the files in an order of its own; the setup is the same.
        let mut ids = Vec::new();
        for (i, d) in devices.iter().enumerate() {
            let turned: Vec<Value> = (0..3).map(|k| files[(i + k) % 3].clone()).collect();
            let ask = |more: Value| {
                let mut v = json!({ "threshold": 2, "cosigners": turned, "own_keys": true,
                                    "password": PW, "by_key_id": true });
                for (k, x) in more.as_object().unwrap() {
                    v[k] = x.clone();
                }
                v
            };
            let r = rpc(d, "createmultisig", ask(json!({ "dry_run": true }))).await;
            let setup = r["result"].clone();
            let keys = setup["cosigner_keys"].as_array().unwrap();
            let key_ids: Vec<&str> = keys.iter().map(|k| k["key_id"].as_str().unwrap()).collect();
            assert!(key_ids.is_sorted(), "{key_ids:?}");
            let own = usize::try_from(setup["own_slot"].as_u64().unwrap()).unwrap();
            assert_eq!(keys[own]["own"], json!(true));
            let made = rpc(
                d,
                "createmultisig",
                ask(json!({ "setup_id": setup["setup_id"] })),
            )
            .await;
            assert_eq!(made["result"]["own_slot"], setup["own_slot"], "{made}");
            assert_eq!(made["result"]["restored"], json!(false));
            let info = rpc(d, "getwalletinfo", json!([])).await;
            assert_eq!(info["result"]["words_unchecked"], json!(false), "{info}");
            ids.push((
                setup["setup_id"].clone(),
                setup["first_address"].clone(),
                own,
            ));
        }
        assert_eq!((&ids[0].0, &ids[0].1), (&ids[1].0, &ids[1].1));
        assert_eq!((&ids[0].0, &ids[0].1), (&ids[2].0, &ids[2].1));

        // The setup file is not saved until the person says so.
        let saved = |info: &Value| info["result"]["multisig"]["setup_saved"].clone();
        let info = rpc(&devices[0], "getwalletinfo", json!([])).await;
        assert_eq!(saved(&info), json!(false), "{info}");
        let r = rpc(&devices[0], "recordsetupsaved", json!([])).await;
        assert!(r["error"].is_null(), "{r}");
        let info = rpc(&devices[0], "getwalletinfo", json!([])).await;
        assert_eq!(saved(&info), json!(true), "{info}");

        // B's device is lost: its words and the setup file any device saved bring its wallet back.
        let backup = rpc(&devices[0], "exportmultisigsetup", json!([])).await["result"].clone();
        let sheets = ltr_wallet::split::split_mnemonic(
            &ltr_wallet::Mnemonic::parse(&words[1]).unwrap(),
            2,
            3,
        )
        .unwrap();
        for (name, key, secret) in [
            ("words", "mnemonic", json!(words[1])),
            (
                "sheets",
                "shares",
                json!([sheets[2].as_str(), sheets[0].as_str()]),
            ),
        ] {
            let d = app_in(name);
            let mut ask = json!({ "threshold": backup["threshold"], "cosigners": backup["cosigners"],
                                  "password": PW, "setup_id": backup["setup_id"] });
            ask[key] = secret;
            ask["dry_run"] = json!(true);
            let r = rpc(&d, "createmultisig", ask.clone()).await;
            assert_eq!(r["result"]["setup_id"], ids[0].0, "{r}");
            assert_eq!(r["result"]["own_slot"], json!(ids[1].2));
            ask["dry_run"] = json!(false);
            let r = rpc(&d, "createmultisig", ask.clone()).await;
            assert_eq!(r["result"]["restored"], json!(true), "{r}");
            let info = rpc(&d, "getwalletinfo", json!([])).await["result"].clone();
            assert_eq!(info["restore_scanning"], json!(true), "{info}");
            assert_eq!(info["words_unchecked"], json!(false));
            assert_eq!(info["multisig"]["setup_id"], ids[0].0);
            assert_eq!(info["multisig"]["signs"], json!(true));
            assert_eq!(info["multisig"]["setup_saved"], json!(true));
            // It hands out no address before the scan, and no invoice ever.
            let r = rpc(&d, "getnewaddress", json!([])).await;
            assert!(r["error"].is_object(), "{r}");
            let r = rpc(&d, "createinvoice", json!({ "amount": "1" })).await;
            assert_eq!(reason(&r), json!("invoice_shared_wallet"), "{r}");
            assert_eq!(r["error"]["code"], json!(-4));
        }
        // Another person's words are not among the cosigners.
        let d = app_in("other");
        let stranger = ltr_wallet::Mnemonic::from_entropy(&[9; 32]);
        let r = rpc(
            &d,
            "createmultisig",
            json!({ "threshold": 2, "cosigners": backup["cosigners"], "password": PW,
                    "mnemonic": stranger.phrase(), "dry_run": true }),
        )
        .await;
        assert_eq!(reason(&r), json!("multisig_not_a_cosigner"), "{r}");
    }

    /// A large upload that stalls is given up after its time, and the next large call has its turn.
    #[tokio::test]
    async fn a_stalled_large_upload_ends_and_frees_the_turn() {
        // covers: R-11 (the one turn for large calls)
        use crate::service::tests::service_without_wallet;
        use std::io::{Read, Write};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let app = App {
            service: service_without_wallet(&dir),
            auth: Arc::new(Auth::create_cookie(&dir).unwrap()),
            sessions: Arc::new(Sessions::new(0)),
            web: Arc::new(WebConfig::default()),
            large: Large {
                body_time: Duration::from_millis(300),
                ..Large::default()
            },
        };
        assert_eq!(Large::default().body_time, web::WEB_BUNDLE_BODY_TIME);
        let (id, csrf) = app.sessions.create().unwrap();
        let cookie = app.sessions.set_cookie(Some(&id));
        let cookie = cookie.to_str().unwrap().split(';').next().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, routes(app)).await });
        let head = |length: usize| {
            format!(
                "POST /api/rpc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
                 Origin: http://127.0.0.1:{port}\r\nCookie: {cookie}\r\nX-CSRF-Token: {csrf}\r\n\
                 Content-Type: application/json\r\nX-Ltr-Method: createmultisig\r\n\
                 Connection: close\r\nContent-Length: {length}\r\n\r\n"
            )
        };
        let call = |sent: Vec<u8>| {
            tokio::task::spawn_blocking(move || {
                let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
                s.write_all(&sent).unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).unwrap();
                out
            })
        };
        // 2 MiB announced, a few bytes sent, and the connection stays open.
        let stalled = call(format!("{}{{", head(2 << 20)).into_bytes());
        tokio::time::sleep(Duration::from_millis(50)).await;
        // A whole call past 1 MiB, waiting for its turn meanwhile.
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"createmultisig","params":[]}}{}"#,
            " ".repeat(2 << 20)
        );
        let whole = call(format!("{}{body}", head(body.len())).into_bytes());
        let stalled = stalled.await.unwrap();
        assert!(stalled.starts_with("HTTP/1.1 408"), "{stalled}");
        let whole = whole.await.unwrap();
        assert!(whole.starts_with("HTTP/1.1 200"), "{whole}");
        assert!(whole.contains("threshold is required"), "{whole}");
    }

    /// A large call keeps its turn until it ends, also when its browser closes the connection: the
    /// next one waits, so the service holds the bundles of one call at a time.
    #[tokio::test]
    async fn a_large_call_keeps_its_turn_when_its_browser_leaves() {
        use crate::service::tests::service;
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let app = App {
            service: service(&dir),
            auth: Arc::new(Auth::create_cookie(&dir).unwrap()),
            sessions: Arc::new(Sessions::new(0)),
            web: Arc::new(WebConfig::default()),
            large: Large::default(),
        };
        let turn = Arc::clone(&app.large.turn);
        let wallet = app.service.wallet().unwrap();
        let (id, csrf) = app.sessions.create().unwrap();
        let cookie = app.sessions.set_cookie(Some(&id));
        let cookie = cookie.to_str().unwrap().split(';').next().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let net = ltr_primitives::Network::Regtest;
        let keys = |b: u8| {
            let seed = ltr_wallet::Mnemonic::from_entropy(&[b; 32]).to_seed("");
            ltr_wallet::watch_bundle_json(
                net,
                &ltr_wallet::multisig::multisig_keys(&seed, net, 0, 5),
            )
        };
        let call = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "importmultisigkeys",
                                       "params": [[keys(1), keys(2)], true] });
        let body = format!("{call}{}", " ".repeat(2 << 20));
        let request = format!(
            "POST /api/rpc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Origin: http://127.0.0.1:{port}\r\nCookie: {cookie}\r\nX-CSRF-Token: {csrf}\r\n\
             Content-Type: application/json\r\nX-Ltr-Method: importmultisigkeys\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        tokio::spawn(async move { axum::serve(listener, routes(app)).await });
        // The wallet is busy (a sync applying a block, say): a call that has begun waits for it, and
        // holds the wallet's handle meanwhile.
        let (locked, is_locked) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let held = Arc::clone(&wallet);
        let sync = std::thread::spawn(move || {
            let _busy = held.lock().unwrap();
            locked.send(()).unwrap();
            released.recv().unwrap();
        });
        is_locked.recv().unwrap();
        let at_rest = Arc::strong_count(&wallet);
        let running = || Arc::strong_count(&wallet) - at_rest;
        for call in 0..3 {
            let sent = request.clone().into_bytes();
            let browser = tokio::task::spawn_blocking(move || {
                let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                s.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
                // The body of a call that waits for its turn is not read yet: the system may take less
                // of it than all, and this browser leaves in the middle of its upload.
                let sent = s.write_all(&sent);
                assert!(
                    call > 0 || sent.is_ok(),
                    "the first call is read at once: {sent:?}"
                );
                s
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert_eq!((turn.available_permits(), running()), (0, 1));
            drop(browser);
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!((turn.available_permits(), running()), (0, 1));
        }
        release.send(()).unwrap();
        let free = tokio::time::timeout(Duration::from_secs(30), turn.acquire()).await;
        assert!(free.is_ok(), "the turn is given back when the call ends");
        sync.join().unwrap();
        assert_eq!(Arc::strong_count(&wallet), at_rest - 1);
    }

    /// Split recovery words ([WAL-16]) follow the reveal rule in a browser (the Android app's
    /// bridge included): made and checked only for a wallet made from the page whose words were
    /// never checked, then never; the command line makes and checks them at any time, and both
    /// restore a wallet from them, which then has the same words.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one walk through the rule, step by step
    async fn a_browser_handles_sheets_only_under_the_reveal_rule() {
        // covers: [WAL-16]
        use crate::service::tests::{PW, service_without_wallet};
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let app_in = |dir: std::path::PathBuf| App {
            service: service_without_wallet(&dir),
            auth: Arc::new(Auth::create_cookie(&dir).unwrap()),
            sessions: Arc::new(Sessions::new(0)),
            web: Arc::new(WebConfig::default()),
            large: Large::default(),
        };
        let app = app_in(tmp.path().join("w"));
        let rpc = |app: &App, caller: Caller, method: &str, params: Value| {
            let app = app.clone();
            let body = serde_json::to_vec(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
            )
            .unwrap();
            async move { run_rpc(&app, &body, &caller).await }
        };
        let (id, _) = app.sessions.create().unwrap();
        let (other, _) = app.sessions.create().unwrap();
        let web = || Caller::Web(id.clone());
        let refused = |v: &Value| v["error"]["data"]["reason"] == json!("not_available_here");
        let reason = |v: &Value| {
            v["error"]["data"]["reason"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        };
        let sheets_of = |v: &Value| -> Vec<String> {
            v["result"]["sheets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect()
        };
        for m in web::WEB_SHEETS_RULE {
            assert!(!WEB_METHODS.contains(m), "{m}");
            let r = rpc(&app, web(), m, json!([PW, []])).await;
            assert!(refused(&r), "no wallet: {r}");
        }
        let made = rpc(&app, web(), "createwallet", json!([PW])).await;
        let words = made["result"]["mnemonic"].as_str().unwrap().to_owned();
        // Made from the page, words not checked: sheets, with the password.
        let r = rpc(&app, web(), "splitrecoverywords", json!([PW])).await;
        assert_eq!(r["result"]["threshold"], json!(2), "{r}");
        assert_eq!(r["result"]["count"], json!(3), "{r}");
        assert_eq!(r["result"]["words_per_sheet"], json!(33), "{r}");
        assert_eq!(r["result"]["has_passphrase"], json!(false), "{r}");
        let set = sheets_of(&r);
        assert_eq!(set.len(), 3);
        assert!(set.iter().all(|s| s.split(' ').count() == 33));
        // Parameters are refused before the password is tried; a wrong password is counted.
        let r = rpc(&app, web(), "splitrecoverywords", json!(["wrong", 1, 3])).await;
        assert_eq!(reason(&r), "split_parameters", "{r}");
        assert_eq!(r["error"]["data"]["max"], json!(16), "{r}");
        let r = rpc(
            &app,
            web(),
            "splitrecoverywords",
            json!(["wrong password", 2, 3]),
        )
        .await;
        assert_eq!(reason(&r), "wrong_password", "{r}");
        // The check names what is wrong, and never answers the words.
        let r = rpc(&app, web(), "checkrecoverysheets", json!([PW, [set[0]]])).await;
        assert_eq!(reason(&r), "shares_too_few", "{r}");
        assert_eq!(r["error"]["data"]["needed"], json!(2), "{r}");
        assert_eq!(r["error"]["data"]["got"], json!(1), "{r}");
        let r = rpc(
            &app,
            web(),
            "checkrecoverysheets",
            json!([PW, [set[0], set[0]]]),
        )
        .await;
        assert_eq!(reason(&r), "share_duplicate", "{r}");
        let mut typo: Vec<&str> = set[1].split(' ').collect();
        typo[6] = "zzzz";
        let r = rpc(
            &app,
            web(),
            "checkrecoverysheets",
            json!([PW, [set[0], typo.join(" ")]]),
        )
        .await;
        assert_eq!(reason(&r), "share_unknown_word", "{r}");
        assert_eq!(r["error"]["data"]["share"], json!(2), "{r}");
        assert_eq!(r["error"]["data"]["position"], json!(7), "{r}");
        let r = rpc(
            &app,
            web(),
            "checkrecoverysheets",
            json!([PW, [set[2], set[0]]]),
        )
        .await;
        assert_eq!(r["result"], json!({ "correct": true }), "{r}");
        assert!(!r.to_string().contains(&words), "never the words");
        // Checked: making sheets is closed to every browser session, open to the command line.
        assert_eq!(web::WEB_SHEETS_RULE, ["splitrecoverywords"]);
        for caller in [web(), Caller::Web(other.clone())] {
            let r = rpc(&app, caller.clone(), "splitrecoverywords", json!([PW])).await;
            assert!(refused(&r), "{r}");
        }
        let r = rpc(&app, Caller::Cli, "splitrecoverywords", json!([PW, 3, 5])).await;
        let five = sheets_of(&r);
        assert_eq!(five.len(), 5, "{r}");
        // Checking sheets stays open to every browser session, as checking the words does
        // (checkrecoverywords): the password, counted, and only `correct` in the answer.
        assert!(WEB_METHODS.contains(&"checkrecoverysheets"));
        for caller in [web(), Caller::Web(other.clone())] {
            let r = rpc(
                &app,
                caller.clone(),
                "checkrecoverysheets",
                json!([PW, [set[1], set[2]]]),
            )
            .await;
            assert_eq!(r["result"], json!({ "correct": true }), "{r}");
            let r = rpc(
                &app,
                caller.clone(),
                "checkrecoverysheets",
                json!([PW, [five[0], five[2], five[4]]]),
            )
            .await;
            assert_eq!(r["result"], json!({ "correct": true }), "{r}");
        }
        let elsewhere =
            ltr_wallet::split::split_mnemonic(&ltr_wallet::Mnemonic::generate().unwrap(), 2, 2)
                .unwrap();
        let elsewhere: Vec<&str> = elsewhere.iter().map(|s| s.as_str()).collect();
        let r = rpc(&app, web(), "checkrecoverysheets", json!([PW, elsewhere])).await;
        assert_eq!(r["result"], json!({ "correct": false }), "{r}");
        // Fewer sheets than the set needs are refused before the password, from the sheets alone.
        let r = rpc(
            &app,
            web(),
            "checkrecoverysheets",
            json!(["wrong", [five[3]]]),
        )
        .await;
        assert_eq!(reason(&r), "shares_too_few", "{r}");
        assert_eq!(r["error"]["data"]["needed"], json!(3), "{r}");
        let r = rpc(
            &app,
            web(),
            "checkrecoverysheets",
            json!(["wrong password", [set[0], set[1]]]),
        )
        .await;
        assert_eq!(reason(&r), "wrong_password", "{r}");
        let r = rpc(
            &app,
            Caller::Cli,
            "checkrecoverysheets",
            json!({ "password": PW, "shares": [five[4], five[1], five[2]] }),
        )
        .await;
        assert_eq!(r["result"]["correct"], json!(true), "{r}");
        // Sheets of two sets do not mix; sheets of this wallet are not another wallet's.
        let r = rpc(
            &app,
            Caller::Cli,
            "checkrecoverysheets",
            json!([PW, [set[0], five[1]]]),
        )
        .await;
        assert_eq!(reason(&r), "shares_mixed_sets", "{r}");
        // testrestore takes sheets in place of the words: the self-test address matches.
        let r = rpc(
            &app,
            Caller::Cli,
            "testrestore",
            json!({ "shares": [five[0], five[3], five[2]] }),
        )
        .await;
        assert_eq!(r["result"]["matches"], json!(true), "{r}");
        let r = rpc(&app, Caller::Cli, "testrestore", json!([[set[1], set[2]]])).await;
        assert_eq!(r["result"]["matches"], json!(true), "{r}");
        let r = rpc(&app, web(), "testrestore", json!([[set[1], set[2]]])).await;
        assert!(refused(&r), "testrestore stays the command line's: {r}");
        // A restore from sheets (here by a browser, which never sees the 24 words) is this wallet.
        let other_app = app_in(tmp.path().join("restored"));
        let (oid, _) = other_app.sessions.create().unwrap();
        let r = rpc(
            &other_app,
            Caller::Web(oid),
            "createwallet",
            json!({ "password": PW, "shares": [set[1], set[0]] }),
        )
        .await;
        assert_eq!(r["result"]["restored"], json!(true), "{r}");
        assert!(r["result"].get("mnemonic").is_none(), "{r}");
        let r = rpc(&other_app, Caller::Cli, "revealmnemonic", json!([PW])).await;
        assert_eq!(r["result"]["mnemonic"], json!(words), "{r}");
        let empty = app_in(tmp.path().join("empty"));
        let r = rpc(
            &empty,
            Caller::Cli,
            "createwallet",
            json!({ "password": PW, "mnemonic": words, "shares": [set[0]] }),
        )
        .await;
        assert!(
            r["error"]["message"].as_str().unwrap().contains("not both"),
            "{r}"
        );
    }

    #[test]
    fn api_paths() {
        assert!(is_api_path("/api"));
        assert!(is_api_path("/api/session"));
        assert!(is_api_path("/api/rpc"));
        assert!(!is_api_path("/"));
        assert!(!is_api_path("/apis"));
        assert!(!is_api_path("/assets/api.js"));
    }

    /// Answers under /api, refusals and missing routes included, are never stored; the app's files
    /// keep the caching their handler gives them.
    #[tokio::test]
    async fn api_answers_are_never_stored() {
        let app = Router::new()
            .route("/api/session", get(|| async { "{}" }))
            .route(
                "/api/rpc",
                get(|| async { (StatusCode::FORBIDDEN, "refused") }),
            )
            .route(
                "/",
                get(|| async { ([(header::CACHE_CONTROL, "no-cache")], "page") }),
            )
            .fallback(|| async { (StatusCode::NOT_FOUND, "no such route") })
            .layer(middleware::from_fn(no_store_api));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (path, status) in [
            ("/api/session", 200),
            ("/api/rpc", 403),
            ("/api/nothing", 404),
            ("/api", 404),
        ] {
            let (st, head) = fetch(port, path).await;
            assert_eq!(st, status, "{path}");
            assert!(head.contains("cache-control: no-store"), "{path}: {head}");
        }
        let (st, head) = fetch(port, "/").await;
        assert_eq!(st, 200);
        assert!(head.contains("cache-control: no-cache"), "{head}");
        assert!(!head.contains("no-store"), "{head}");
        assert!(!fetch(port, "/apis").await.1.contains("no-store"));
    }
}
