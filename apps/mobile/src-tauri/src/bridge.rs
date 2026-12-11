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

use std::collections::HashMap;
use std::sync::Mutex;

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

/// Runs the page's calls through the wallet service's routes.
pub struct Bridge {
    router: Router,
    /// The service's cookie-authenticated API (`websignin`): this process only.
    authorization: String,
    session: Mutex<Option<Creds>>,
    /// One sign-in at a time.
    signing_in: tokio::sync::Mutex<()>,
}

impl Bridge {
    /// A bridge to `router`, whose JSON-RPC API accepts `authorization` (a `Basic` header value).
    pub fn new(router: Router, authorization: String) -> Self {
        Self {
            router,
            authorization,
            session: Mutex::new(None),
            signing_in: tokio::sync::Mutex::new(()),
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
mod tests {
    use super::*;
    use crate::node::{Target, start};
    use ltr_primitives::Network;
    use serde_json::{Value, json};

    /// A bridge to a real wallet service (regtest, no peers) in `dir`.
    fn bridge(dir: &std::path::Path) -> Bridge {
        let target = Target {
            network: Network::Regtest,
            peers: Vec::new(),
        };
        let r = start(dir, &target).unwrap();
        Bridge::new(r.router, r.authorization)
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
