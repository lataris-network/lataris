//! `ltr-walletd`: the Lataris wallet service.
//!
//! It holds one wallet directory, follows a latarisd node over JSON-RPC (applying blocks,
//! rolling back reorganisations, watching the mempool), and serves a wallet JSON-RPC API on
//! loopback with its own cookie. Private keys never leave the process; the encrypted secrets
//! are decrypted only by `unlock` and forgotten on `lock` or after the unlock timeout.
//!
//! With `--web-dir` it also serves the web wallet (`apps/wallet-web`) and a browser API with
//! sessions, CSRF tokens and origin checks: see [`web`]. With `--webhook-url` it posts signed
//! invoice events to a receiver: see [`webhook`].
#![forbid(unsafe_code)]

pub mod attempts;
pub mod methods;
pub mod node;
pub mod offline;
pub mod service;
pub mod stamp;
pub mod web;
pub mod webhook;

use std::sync::Arc;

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
}

/// Who sends a JSON-RPC body.
#[derive(Clone)]
enum Caller {
    /// The command-line client, with the cookie: every method, and `websignin`.
    Cli,
    /// A browser session (its id): [`WEB_METHODS`] only, with the browser's rules (R-11).
    Web(String),
}

/// Run a JSON-RPC body for `caller`.
async fn run_rpc(app: &App, body: &[u8], caller: &Caller) -> Value {
    jsonrpc::handle(body, |method, params| {
        let app = app.clone();
        let caller = caller.clone();
        async move {
            let svc = Arc::clone(&app.service);
            let blocking = |f: Box<dyn FnOnce() -> methods::R + Send>| async move {
                tokio::task::spawn_blocking(f)
                    .await
                    .unwrap_or_else(|e| Err(RpcError::internal(format!("handler failed: {e}"))))
            };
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
                (Caller::Web(_), m) if !WEB_METHODS.contains(&m) => Err(RpcError::new(
                    ltr_rpc::error::METHOD_NOT_FOUND,
                    format!("{method} is not available to the web wallet"),
                )
                .with_reason("not_available_here")
                .with_data("method", serde_json::json!(method))),
                // A new wallet made from the page keeps its record of words not yet checked.
                (Caller::Web(_), "createwallet") => {
                    blocking(Box::new(move || methods::web_create_wallet(&*svc, &params))).await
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
/// session and its token are checked before the body is read.
async fn web_rpc(State(app): State<App>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let id = match web::check(&app.sessions, &parts.method, &parts.headers) {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let body = match body_within(body, WEB_MAX_BODY).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    // One call per request: a batch would let one request try many passwords, or many
    // methods, past the per-request checks.
    if serde_json::from_slice::<Value>(&body).is_ok_and(|v| v.is_array()) {
        return axum::Json(jsonrpc::response(
            Value::Null,
            Err(RpcError::new(
                ltr_rpc::error::INVALID_REQUEST,
                "batch requests are not accepted from a browser: send one call per request",
            )),
        ))
        .into_response();
    }
    axum::Json(run_rpc(&app, &body, &Caller::Web(id)).await).into_response()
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
    };
    Router::new()
        .route("/", post(rpc).get(files))
        // Each handler reads its own body, after its credentials are checked: the sign-in at
        // most SIGN_IN_MAX_BODY, a browser session WEB_MAX_BODY, the cookie API MAX_BODY (for
        // raw transactions and PSLTs of any size).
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
