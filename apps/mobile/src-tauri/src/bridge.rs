//! The web wallet's way to the wallet service: no socket, no port.
//!
//! The page's `/api/session` and `/api/rpc` calls arrive as [`ApiRequest`]s (from the `api`
//! command) and are run through [`ltr_walletd::router`] in this process with `tower`'s `oneshot`:
//! the service's own routes, session checks, CSRF check, origin check and method allowlist answer,
//! as they do over HTTP.
//!
//! The bridge, not the page, is the walletd client. It signs in with the one-time token that only
//! the service's cookie-authenticated `websignin` gives, keeps the session cookie and the CSRF
//! token itself, and sends them on every call; whatever the page sends in `Cookie`, `Host`,
//! `Origin` or `X-CSRF-Token` is dropped. When the service forgets the session (idle, a restart,
//! a sign-out) it signs in again and repeats the call once: a refusal for a missing session or
//! token comes before any of the call is run, so repeating it cannot repeat an effect.
//!
//! Biometric unlock (docs/ANDROID.md) uses the same session: its unlock is [`Bridge::app_rpc`], so
//! the page may sign with it as with its own, and [`Bridge::watch`] tells it when the page itself
//! unlocked with the password or changed it.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use ltr_walletd::web::WEB_MAX_BODY;
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

/// The only paths the page may reach.
const PATHS: [&str; 2] = ["/api/session", "/api/rpc"];
/// What the bridge says to the service in `Host`, and (`http://` before it) in `Origin`: a
/// loopback name, which the service's checks accept. No such socket exists.
const HOST: &str = "127.0.0.1";

/// What the page is told its CSRF token is: the real one never leaves this module.
const PAGE_TOKEN: &str = "app";

/// Methods of walletd's browser allowlist that the app's page may not call: making a watch-only wallet is the
/// computer's side of the offline signer, and no screen of the app does it. In the signer mode a watch-only wallet
/// would hold no key, and a script in the page has no use for one.
pub const NOT_IN_THE_APP: [&str; 2] = ["createwatchonly", "decodewatchframes"];

/// One call from the page.
#[derive(Debug, Deserialize)]
pub struct ApiRequest {
    /// `GET`, `POST` or `DELETE`.
    pub method: String,
    /// `/api/session` or `/api/rpc`.
    pub path: String,
    /// What the page sent; only `content-type` is used.
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// The body (JSON text).
    #[serde(default)]
    pub body: Option<String>,
}

/// The answer to give the page.
#[derive(Debug, Serialize)]
pub struct ApiReply {
    /// The HTTP status.
    pub status: u16,
    /// `content-type` and `cache-control`; never a cookie.
    pub headers: HashMap<String, String>,
    /// The body (JSON text).
    pub body: String,
}

impl ApiReply {
    /// The refusal of the app's page's call `req` when it is one of [`NOT_IN_THE_APP`] (a JSON-RPC answer worded as
    /// the service words a method off its allowlist), or none. The call is read as the service reads it: one call
    /// (a browser session's batch is refused there). [`crate::App::api`] asks this before the bridge; the bridge
    /// itself, which a test also uses for a computer's page, leaves the allowlist to the service.
    pub fn not_in_the_app(req: &ApiRequest) -> Option<Self> {
        if req.path != "/api/rpc" || !req.method.eq_ignore_ascii_case("POST") {
            return None;
        }
        let call = serde_json::from_str::<serde_json::Value>(req.body.as_deref()?).ok()?;
        let method = call.get("method")?.as_str()?;
        if !NOT_IN_THE_APP.contains(&method) {
            return None;
        }
        let id = call.get("id").cloned().unwrap_or(serde_json::Value::Null);
        Some(Self {
            status: StatusCode::OK.as_u16(),
            headers: HashMap::from([("content-type".into(), "application/json".into())]),
            body: serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": ltr_rpc::error::METHOD_NOT_FOUND,
                    "message": format!("{method} is not available in this app"),
                    "data": { "reason": "not_available_here", "method": method },
                },
            })
            .to_string(),
        })
    }

    fn refused(status: StatusCode, message: &str) -> Self {
        Self {
            status: status.as_u16(),
            headers: HashMap::from([("content-type".into(), "application/json".into())]),
            body: serde_json::json!({ "error": message }).to_string(),
        }
    }
}

/// The service's session: its cookie (`name=value`) and CSRF token.
#[derive(Clone)]
struct Creds {
    cookie: String,
    csrf: String,
}

/// A call of the page that biometric unlock needs to know of ([`Bridge::watch`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watched {
    /// The page unlocked the wallet with its password.
    PasswordUnlock,
    /// The page changed the wallet password.
    PasswordChanged,
}

/// What [`Bridge::watch`] calls.
type Watcher = Box<dyn Fn(Watched) + Send + Sync>;

/// Runs the page's calls through the wallet service's routes.
pub struct Bridge {
    router: Router,
    /// The service's cookie-authenticated API (`websignin`): this process only.
    authorization: String,
    session: Mutex<Option<Creds>>,
    /// One sign-in at a time.
    signing_in: tokio::sync::Mutex<()>,
    watcher: OnceLock<Watcher>,
}

impl Bridge {
    /// A bridge to `router`, whose JSON-RPC API accepts `authorization` (a `Basic` header value).
    pub fn new(router: Router, authorization: String) -> Self {
        Self {
            router,
            authorization,
            session: Mutex::new(None),
            signing_in: tokio::sync::Mutex::new(()),
            watcher: OnceLock::new(),
        }
    }

    /// Call `f` after each call of the page that unlocked the wallet with the password, or
    /// changed the password (once set, kept).
    pub fn watch(&self, f: impl Fn(Watched) + Send + Sync + 'static) {
        if self.watcher.set(Box::new(f)).is_err() {
            log::warn!("the bridge is watched already");
        }
    }

    /// Tell the watcher about the page's call `body` if it is one it watches and `reply` says it
    /// succeeded.
    fn note(&self, body: &[u8], reply: &ApiReply) {
        let Some(f) = self.watcher.get() else {
            return;
        };
        let method = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("method")?.as_str().map(str::to_owned));
        let event = match method.as_deref() {
            Some("unlock") => Watched::PasswordUnlock,
            Some("changepassword") => Watched::PasswordChanged,
            _ => return,
        };
        let succeeded = reply.status == 200
            && serde_json::from_str::<serde_json::Value>(&reply.body).is_ok_and(|v| {
                v.get("result").is_some() && v.get("error").is_none_or(serde_json::Value::is_null)
            });
        if succeeded {
            f(event);
        }
    }

    /// A JSON-RPC call of the app's own (biometric unlock) in the page's session: the page may use
    /// what it does (an unlock: sign), but it is not watched, and the page never sees its answer.
    /// The `result`, or the service's `error` object.
    pub async fn app_rpc(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, serde_json::Value> {
        // It may carry the password: wiped when sent.
        let body = zeroize::Zeroizing::new(
            serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
                .to_string()
                .into_bytes(),
        );
        let json = "application/json";
        let mut reply = self.send(&Method::POST, "/api/rpc", json, &body).await;
        if matches!(reply.status, 401 | 403) {
            reply = match self.sign_in().await {
                Ok(_) => self.send(&Method::POST, "/api/rpc", json, &body).await,
                Err(refused) => refused,
            };
        }
        let v = serde_json::from_str::<serde_json::Value>(&reply.body)
            .map_err(|_| serde_json::json!({ "code": -1, "message": reply.body }))?;
        match v.get("error") {
            Some(e) if !e.is_null() => Err(e.clone()),
            _ if reply.status != 200 => Err(serde_json::json!({ "code": -1, "message": v })),
            _ => Ok(v.get("result").cloned().unwrap_or_default()),
        }
    }

    fn creds(&self) -> Option<Creds> {
        self.session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_creds(&self, c: Option<Creds>) {
        *self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = c;
    }

    /// Run one call from the page.
    pub async fn call(&self, req: ApiRequest) -> ApiReply {
        let Ok(method) = req.method.to_ascii_uppercase().parse::<Method>() else {
            return ApiReply::refused(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        };
        if ![Method::GET, Method::POST, Method::DELETE].contains(&method) {
            return ApiReply::refused(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        if !PATHS.contains(&req.path.as_str()) {
            return ApiReply::refused(StatusCode::NOT_FOUND, "no such API route");
        }
        let body = req.body.unwrap_or_default().into_bytes();
        if body.len() > WEB_MAX_BODY {
            return ApiReply::refused(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request body is too large",
            );
        }
        let json = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map_or("application/json", |(_, v)| v.as_str())
            .to_owned();
        let path = req.path;
        if path == "/api/session" && method == Method::POST {
            // The page's token is never used: the sign-in is the bridge's own.
            return self.sign_in().await.unwrap_or_else(|refused| refused);
        }
        let mut reply = self.send(&method, &path, &json, &body).await;
        if matches!(reply.status, 401 | 403) {
            // The service forgot the session (or never had it): sign in again, once.
            match self.sign_in().await {
                Ok(_) => reply = self.send(&method, &path, &json, &body).await,
                Err(refused) => return refused,
            }
        }
        if path == "/api/session" && method == Method::DELETE && reply.status == 200 {
            self.set_creds(None);
        }
        if path == "/api/rpc" && method == Method::POST {
            self.note(&body, &reply);
        }
        reply
    }

    /// One request to the router with the session's credentials (signing in first when there are
    /// none).
    async fn send(&self, method: &Method, path: &str, content_type: &str, body: &[u8]) -> ApiReply {
        if self.creds().is_none()
            && let Err(refused) = self.sign_in().await
        {
            return refused;
        }
        let creds = self.creds();
        let mut b = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, content_type);
        if *method != Method::GET {
            b = b.header(header::ORIGIN, format!("http://{HOST}"));
        }
        if let Some(c) = &creds {
            b = b
                .header(header::COOKIE, &c.cookie)
                .header(ltr_walletd::web::CSRF_HEADER, &c.csrf);
        }
        self.run(b, body).await.0
    }

    async fn run(&self, b: axum::http::request::Builder, body: &[u8]) -> (ApiReply, HeaderMap) {
        let Ok(request) = b.body(Body::from(body.to_vec())) else {
            return (
                ApiReply::refused(StatusCode::BAD_REQUEST, "bad request"),
                HeaderMap::new(),
            );
        };
        let Ok(response) = self.router.clone().oneshot(request).await;
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 8 << 20)
            .await
            .unwrap_or_default();
        let mut headers = HashMap::new();
        for name in [header::CONTENT_TYPE, header::CACHE_CONTROL] {
            if let Some(v) = parts.headers.get(&name).and_then(|v| v.to_str().ok()) {
                headers.insert(name.as_str().to_owned(), v.to_owned());
            }
        }
        (
            ApiReply {
                status: parts.status.as_u16(),
                headers,
                body: String::from_utf8_lossy(&bytes).into_owned(),
            },
            parts.headers,
        )
    }

    /// Sign in to the service: a one-time token from `websignin`, then `POST /api/session`. On
    /// success the session is kept, and the service's answer is returned.
    async fn sign_in(&self) -> Result<ApiReply, ApiReply> {
        let _one_at_a_time = self.signing_in.lock().await;
        let rpc = Request::builder()
            .method(Method::POST)
            .uri("/")
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &self.authorization);
        let ask = br#"{"jsonrpc":"2.0","id":1,"method":"websignin","params":[]}"#;
        let (reply, _) = self.run(rpc, ask).await;
        let token = serde_json::from_str::<serde_json::Value>(&reply.body)
            .ok()
            .and_then(|v| v.pointer("/result/token")?.as_str().map(str::to_owned))
            .ok_or_else(|| {
                ApiReply::refused(
                    StatusCode::BAD_GATEWAY,
                    "the wallet service gave no sign-in",
                )
            })?;
        let sign = Request::builder()
            .method(Method::POST)
            .uri("/api/session")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, format!("http://{HOST}"))
            .header(header::CONTENT_TYPE, "application/json");
        let (reply, headers) = self
            .run(
                sign,
                serde_json::json!({ "token": token }).to_string().as_bytes(),
            )
            .await;
        let cookie = headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v: &HeaderValue| v.to_str().ok())
            .find_map(|v| v.split(';').next().map(str::to_owned))
            .filter(|c| c.contains('='));
        let csrf = serde_json::from_str::<serde_json::Value>(&reply.body)
            .ok()
            .and_then(|v| v.get("csrf")?.as_str().map(str::to_owned));
        match (reply.status, cookie, csrf) {
            (200, Some(cookie), Some(csrf)) => {
                self.set_creds(Some(Creds { cookie, csrf }));
                // The page keeps a token of its own to feel signed in; the real one stays here.
                let body = serde_json::from_str::<serde_json::Value>(&reply.body)
                    .map(|mut v| {
                        if let Some(o) = v.as_object_mut() {
                            o.insert("csrf".into(), serde_json::json!(PAGE_TOKEN));
                        }
                        v.to_string()
                    })
                    .unwrap_or(reply.body);
                Ok(ApiReply { body, ..reply })
            }
            _ => Err(ApiReply::refused(
                StatusCode::BAD_GATEWAY,
                "the wallet service refused the sign-in",
            )),
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
pub(crate) mod tests {
    use super::*;
    use crate::node::{Target, start, start_with};
    use ltr_primitives::Network;
    use serde_json::{Value, json};
    use std::sync::Arc;

    /// A bridge to a real wallet service (regtest, no peers) in `dir`.
    fn bridge(dir: &std::path::Path) -> Bridge {
        let target = Target {
            network: Network::Regtest,
            peers: Vec::new(),
        };
        let r = start(dir, &target).unwrap();
        Bridge::new(r.router, r.authorization)
    }

    pub(crate) const PASSWORD: &str = "a wallet password";

    /// Wallet options that make tests quick: a tiny key derivation (regtest is not held to the
    /// floor) and the smallest key pool.
    pub(crate) fn quick() -> ltr_wallet::WalletOptions {
        ltr_wallet::WalletOptions {
            kdf: ltr_wallet::file::KdfParams::INSECURE_TEST,
            lookahead: 20,
            ..ltr_wallet::WalletOptions::default()
        }
    }

    /// A bridge to a real wallet service in `dir` with a wallet (password [`PASSWORD`], locked),
    /// and the service.
    pub(crate) async fn with_wallet(
        dir: &std::path::Path,
    ) -> (Bridge, Arc<ltr_walletd::service::Service>) {
        let target = Target {
            network: Network::Regtest,
            peers: Vec::new(),
        };
        let r = start_with(dir, &target, quick()).unwrap();
        let br = Bridge::new(r.router, r.authorization);
        let made = br
            .call(req(
                "POST",
                "/api/rpc",
                Some(json!({"jsonrpc": "2.0", "id": 1, "method": "createwallet", "params": [PASSWORD]})),
            ))
            .await;
        assert!(json_of(&made)["error"].is_null(), "{}", made.body);
        (br, r.service)
    }

    pub(crate) fn rpc_with(method: &str, params: Value) -> ApiRequest {
        req(
            "POST",
            "/api/rpc",
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})),
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_page_s_password_unlock_and_password_change_are_watched() {
        let dir = tempfile::tempdir().unwrap();
        let (br, _) = with_wallet(dir.path()).await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        br.watch(move |e| s.lock().unwrap().push(e));
        let wrong = br
            .call(rpc_with("unlock", json!(["not the password", 60])))
            .await;
        assert_eq!(json_of(&wrong)["error"]["code"], -14);
        let right = br.call(rpc_with("unlock", json!([PASSWORD, 60]))).await;
        assert!(json_of(&right)["error"].is_null(), "{}", right.body);
        let refused = br
            .call(rpc_with(
                "changepassword",
                json!(["not the password", "another password"]),
            ))
            .await;
        assert_eq!(json_of(&refused)["error"]["code"], -14);
        let changed = br
            .call(rpc_with(
                "changepassword",
                json!([PASSWORD, "another password"]),
            ))
            .await;
        assert!(json_of(&changed)["error"].is_null(), "{}", changed.body);
        br.call(rpc("getwalletinfo")).await;
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Watched::PasswordUnlock, Watched::PasswordChanged]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_app_s_own_unlock_is_the_page_s_session_and_is_not_watched() {
        let dir = tempfile::tempdir().unwrap();
        let (br, _) = with_wallet(dir.path()).await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        br.watch(move |e| s.lock().unwrap().push(e));
        let refused = br
            .app_rpc("unlock", json!(["not the password", 60]))
            .await
            .unwrap_err();
        assert_eq!(refused["code"], -14);
        br.app_rpc("unlock", json!([PASSWORD, 60])).await.unwrap();
        assert!(seen.lock().unwrap().is_empty(), "not the page's password");
        // The page's session made the unlock, so the page may sign with it.
        let info = json_of(&br.call(rpc("getwalletinfo")).await);
        assert_eq!(info["result"]["locked"], false, "{info}");
    }

    fn req(method: &str, path: &str, body: Option<Value>) -> ApiRequest {
        ApiRequest {
            method: method.into(),
            path: path.into(),
            headers: HashMap::new(),
            body: body.map(|b| b.to_string()),
        }
    }

    fn rpc(method: &str) -> ApiRequest {
        req(
            "POST",
            "/api/rpc",
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": []})),
        )
    }

    fn json_of(r: &ApiReply) -> Value {
        serde_json::from_str(&r.body).unwrap_or_else(|e| panic!("{e}: {}", r.body))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn signs_in_and_calls_rpc() {
        let dir = tempfile::tempdir().unwrap();
        let br = bridge(dir.path());
        let signed = br
            .call(req(
                "POST",
                "/api/session",
                Some(json!({"token": "0".repeat(64)})),
            ))
            .await;
        assert_eq!(signed.status, 200, "{}", signed.body);
        let v = json_of(&signed);
        assert_eq!(v["csrf"], PAGE_TOKEN, "the real token stays in the bridge");
        assert_eq!(v["network"], "regtest");
        assert!(!signed.headers.contains_key("set-cookie"));
        let answer = br.call(rpc("getwalletinfo")).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(json_of(&answer)["jsonrpc"], "2.0");
        let again = br.call(req("GET", "/api/session", None)).await;
        assert_eq!(again.status, 200, "{}", again.body);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resigns_after_401() {
        let dir = tempfile::tempdir().unwrap();
        let br = bridge(dir.path());
        assert_eq!(br.call(rpc("getwalletinfo")).await.status, 200);
        // The service forgets the session (a restart, idle): the bridge's cookie is now unknown.
        br.set_creds(Some(Creds {
            cookie: "ltr_wallet_session_0=gone".into(),
            csrf: "gone".into(),
        }));
        let answer = br.call(rpc("getwalletinfo")).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn delete_session_forgets_then_the_next_call_signs_in() {
        let dir = tempfile::tempdir().unwrap();
        let br = bridge(dir.path());
        assert_eq!(br.call(rpc("getwalletinfo")).await.status, 200);
        assert_eq!(
            br.call(req("DELETE", "/api/session", None)).await.status,
            200
        );
        assert!(br.creds().is_none());
        assert_eq!(br.call(rpc("getwalletinfo")).await.status, 200);
        assert!(br.creds().is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refuses_other_paths() {
        let dir = tempfile::tempdir().unwrap();
        let br = bridge(dir.path());
        for (verb, path) in [
            ("GET", "/"),
            ("POST", "/"),
            ("GET", "/api/other"),
            ("GET", "/api/rpc/x"),
            ("POST", "/api"),
        ] {
            let reply = br.call(req(verb, path, None)).await;
            assert_eq!(reply.status, 404, "{verb} {path}");
        }
        assert_eq!(br.call(req("PUT", "/api/session", None)).await.status, 405);
        let big = "x".repeat(WEB_MAX_BODY + 1);
        let mut huge = req("POST", "/api/rpc", None);
        huge.body = Some(big);
        assert_eq!(br.call(huge).await.status, 413);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_page_cannot_use_the_command_line_methods() {
        let dir = tempfile::tempdir().unwrap();
        let br = bridge(dir.path());
        for method in ["websignin", "stop", "revealmnemonic"] {
            let v = json_of(&br.call(rpc(method)).await);
            assert!(
                v["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("not available"),
                "{method}: {v}"
            );
        }
    }

    /// No screen of the app makes a watch-only wallet (that is the computer's side of the offline signer), and in
    /// the signer mode one made by a script in the page would hold no key to protect: the bridge refuses both calls,
    /// as the service words a method off the allowlist, before they reach it (`App::api`).
    #[test]
    fn the_app_s_page_cannot_make_a_watch_only_wallet() {
        for (method, params) in [
            ("createwatchonly", json!({ "keys": ["LTRW/1/1/00"] })),
            ("decodewatchframes", json!({ "frames": ["LTRW/1/1/00"] })),
        ] {
            let r = ApiReply::not_in_the_app(&rpc_with(method, params)).unwrap();
            assert_eq!(r.status, 200);
            let v = json_of(&r);
            assert_eq!(v["error"]["code"], -32601, "{method}: {v}");
            assert_eq!(
                v["error"]["data"]["reason"], "not_available_here",
                "{method}: {v}"
            );
            assert!(
                v["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("not available in this app"),
                "{method}: {v}"
            );
        }
        assert!(ApiReply::not_in_the_app(&rpc("getwalletinfo")).is_none());
        assert!(ApiReply::not_in_the_app(&req("GET", "/api/session", None)).is_none());
    }

    /// The service's reveal rule reaches the page through the bridge too: a new wallet's words
    /// with its password until they are first checked, then never (R-11).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_page_sees_a_new_wallets_words_again_only_until_they_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let (br, _svc) = with_wallet(dir.path()).await;
        let call = |method: &'static str, params: Value| {
            let br = &br;
            async move { json_of(&br.call(rpc_with(method, params)).await) }
        };
        let v = call("revealmnemonic", json!([PASSWORD])).await;
        let words: Vec<String> = v["result"]["mnemonic"]
            .as_str()
            .unwrap()
            .split(' ')
            .map(str::to_owned)
            .collect();
        assert_eq!(words.len(), 24, "{v}");
        let c = call("getrecoverychallenge", json!([])).await;
        let given: Vec<&str> = c["result"]["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| words[usize::try_from(p.as_u64().unwrap() - 1).unwrap()].as_str())
            .collect();
        let r = call("checkrecoverywords", json!([PASSWORD, given])).await;
        assert_eq!(r["result"]["correct"], json!(true), "{r}");
        let v = call("revealmnemonic", json!([PASSWORD])).await;
        assert_eq!(
            v["error"]["data"]["reason"],
            json!("not_available_here"),
            "{v}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn page_headers_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let br = bridge(dir.path());
        let mut call = rpc("getwalletinfo");
        for (k, v) in [
            ("cookie", "ltr_wallet_session_0=evil"),
            ("origin", "http://evil.example"),
            ("host", "evil.example"),
            ("x-csrf-token", "evil"),
            ("authorization", "Basic ZXZpbDpldmls"),
        ] {
            call.headers.insert(k.into(), v.into());
        }
        let answer = br.call(call).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
    }
}
