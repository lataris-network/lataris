//! JSON-RPC 2.0 framing and cookie authentication shared by every Lataris RPC server
//! (`latarisd`, `ltr-walletd`).

use std::future::Future;
use std::time::Duration;

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::auth::{Auth, Login};
use crate::error::{INVALID_REQUEST, PARSE_ERROR, RpcError};

/// Pause after a failed login, to slow down guessing.
pub const AUTH_FAILURE_DELAY: Duration = Duration::from_millis(250);

/// A response object for request `id`.
pub fn response(id: Value, result: Result<Value, RpcError>) -> Value {
    let (key, value) = match result {
        Ok(v) => ("result", v),
        Err(e) => ("error", e.to_json()),
    };
    let mut obj = serde_json::Map::new();
    obj.insert("jsonrpc".into(), json!("2.0"));
    obj.insert(key.into(), value);
    obj.insert("id".into(), id);
    Value::Object(obj)
}

async fn one<F, Fut>(req: Value, run: &F) -> Value
where
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, RpcError>>,
{
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str).map(str::to_owned) else {
        return response(id, Err(RpcError::new(INVALID_REQUEST, "missing method")));
    };
    let params = match req.get("params") {
        None | Some(Value::Null) => Value::Array(Vec::new()),
        Some(p @ (Value::Array(_) | Value::Object(_))) => p.clone(),
        Some(_) => {
            return response(
                id,
                Err(RpcError::params("params must be an array or an object")),
            );
        }
    };
    response(id, run(method, params).await)
}

/// How much one request body may ask for: the number of calls in a batch, and the size of the
/// answer (all of a batch's responses together, serialized).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Calls in one batch at most; a longer batch is refused whole, before any call runs.
    pub max_batch: usize,
    /// Bytes of serialized responses at most. The call whose response passes it, and every
    /// later call of the batch, answers [`RESPONSE_TOO_LARGE`] instead (the later calls are not
    /// run).
    pub max_response_bytes: usize,
}

impl Limits {
    /// The administrator's (the cookie, `--rpcuser`, `--rpcauth` users with role `admin`): a
    /// batch of 1,000 calls, 256 MiB of answer.
    pub const ADMIN: Self = Self {
        max_batch: 1_000,
        max_response_bytes: 256 << 20,
    };
    /// Every other role's: a batch of 100 calls, 64 MiB of answer (a maximum-weight block, as
    /// hex or as JSON, fits).
    pub const LIMITED: Self = Self {
        max_batch: 100,
        max_response_bytes: 64 << 20,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::ADMIN
    }
}

/// The code of a response replaced because the answer grew past [`Limits::max_response_bytes`].
pub const RESPONSE_TOO_LARGE: i64 = crate::error::RESPONSE_TOO_LARGE;

/// Counts the bytes written to it, and keeps none.
struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serialized size of `v`.
fn serialized_len(v: &Value) -> usize {
    let mut n = ByteCount(0);
    match serde_json::to_writer(&mut n, v) {
        Ok(()) => n.0,
        // Serializing a `Value` does not fail; if it did, count it as too large.
        Err(_) => usize::MAX,
    }
}

fn too_large(id: Value, limit: usize) -> Value {
    response(
        id,
        Err(RpcError::new(
            RESPONSE_TOO_LARGE,
            format!("the answer would pass {limit} bytes: ask for less, or split the batch"),
        )
        .with_reason("answer_too_large")),
    )
}

/// Answer a request body within [`Limits::default`] (the administrator's): see
/// [`handle_limited`].
pub async fn handle<F, Fut>(body: &[u8], run: F) -> Value
where
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, RpcError>>,
{
    handle_limited(body, Limits::default(), run).await
}

/// Answer a request body: one request or a batch, each passed to `run(method, params)` in
/// order. `params` is always an array or an object. A batch longer than `limits.max_batch` is
/// refused whole; once the answer passes `limits.max_response_bytes`, the remaining calls are
/// answered with [`RESPONSE_TOO_LARGE`] and not run.
pub async fn handle_limited<F, Fut>(body: &[u8], limits: Limits, run: F) -> Value
where
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, RpcError>>,
{
    match serde_json::from_slice::<Value>(body) {
        Err(e) => response(
            Value::Null,
            Err(RpcError::new(PARSE_ERROR, format!("parse error: {e}"))),
        ),
        Ok(Value::Array(reqs)) if reqs.is_empty() => response(
            Value::Null,
            Err(RpcError::new(INVALID_REQUEST, "empty batch")),
        ),
        Ok(Value::Array(reqs)) if reqs.len() > limits.max_batch => response(
            Value::Null,
            Err(RpcError::new(
                INVALID_REQUEST,
                format!(
                    "a batch of {} calls: at most {} are taken at once",
                    reqs.len(),
                    limits.max_batch
                ),
            )),
        ),
        Ok(Value::Array(reqs)) => {
            let mut out = Vec::with_capacity(reqs.len());
            let mut used: usize = 0;
            let mut full = false;
            for r in reqs {
                if full {
                    out.push(too_large(
                        r.get("id").cloned().unwrap_or(Value::Null),
                        limits.max_response_bytes,
                    ));
                    continue;
                }
                let id = r.get("id").cloned().unwrap_or(Value::Null);
                let answer = one(r, &run).await;
                used = used.saturating_add(serialized_len(&answer));
                if used > limits.max_response_bytes {
                    full = true;
                    out.push(too_large(id, limits.max_response_bytes));
                } else {
                    out.push(answer);
                }
            }
            Value::Array(out)
        }
        Ok(req) => {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let answer = one(req, &run).await;
            if serialized_len(&answer) > limits.max_response_bytes {
                too_large(id, limits.max_response_bytes)
            } else {
                answer
            }
        }
    }
}

/// A plain 401. Never a `WWW-Authenticate: Basic` challenge: a browser shown one would offer a
/// password dialog for the RPC port, and remember what was typed in it for later requests.
pub fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "bad or missing credentials\n",
    )
        .into_response()
}

/// Whether the `Content-Type` is `application/json` (parameters such as `charset` allowed).
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
}

/// Whether an `Origin` header, if present, names the server the request was sent to (`Host`).
fn origin_is_same(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let authority = origin.to_str().ok().and_then(|o| {
        o.strip_prefix("http://")
            .or_else(|| o.strip_prefix("https://"))
    });
    matches!((authority, host), (Some(a), Some(h)) if !a.is_empty() && a.eq_ignore_ascii_case(h))
}

/// Refuse a JSON-RPC `POST /` that a web page could have sent, before anything else is done
/// with it: the body must be declared `application/json` (a page can send that to another
/// origin only after a CORS preflight, which these servers never grant), an `Origin` header
/// must name this server, and `Sec-Fetch-Site` must not be `cross-site` or `same-site`.
/// Command-line clients, the SDKs and the services send `application/json` and neither header.
pub fn refuse_browser_post(headers: &HeaderMap) -> Option<Response> {
    let refused = |status: StatusCode, why: &'static str| {
        tracing::warn!(reason = why, "refused a JSON-RPC request");
        Some(
            (
                status,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                format!("{why}\n"),
            )
                .into_response(),
        )
    };
    if !is_json(headers) {
        return refused(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "JSON-RPC requests must be sent with Content-Type: application/json",
        );
    }
    let site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    if site.is_some_and(|s| {
        s.eq_ignore_ascii_case("cross-site") || s.eq_ignore_ascii_case("same-site")
    }) {
        return refused(StatusCode::FORBIDDEN, "cross-site request refused");
    }
    if !origin_is_same(headers) {
        return refused(StatusCode::FORBIDDEN, "cross-origin request refused");
    }
    None
}

/// Let `req` through if it carries valid credentials, with the [`crate::auth::RpcUser`] they
/// name in its extensions; otherwise wait [`AUTH_FAILURE_DELAY`] and answer a plain 401
/// ([`unauthorized`]). Past the limit on failed logins ([`crate::login_limit`], per peer address
/// when the server passes it on as `ConnectInfo`) the answer is 429 at once, with `Retry-After`,
/// and the credentials are not looked at.
pub async fn authorize(auth: &Auth, mut req: Request, next: Next) -> Response {
    let ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .map(|v| v.to_str().unwrap_or("\u{0}"));
    match auth.login(given, ip) {
        Login::User(user) => {
            req.extensions_mut().insert(user);
            next.run(req).await
        }
        Login::Wait(wait) => {
            let secs = wait
                .as_secs()
                .saturating_add(u64::from(wait.subsec_nanos() > 0))
                .max(1);
            tracing::warn!(path = %req.uri().path(), ?ip, "too many failed logins: refused without a check");
            (
                StatusCode::TOO_MANY_REQUESTS,
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned()),
                    (header::RETRY_AFTER, secs.to_string()),
                ],
                format!("too many failed logins: try again in {secs} s\n"),
            )
                .into_response()
        }
        Login::Refused => {
            tracing::warn!(path = %req.uri().path(), "rejected request with bad or missing credentials");
            tokio::time::sleep(AUTH_FAILURE_DELAY).await;
            unauthorized()
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_static(v));
        }
        h
    }

    fn status(h: &HeaderMap) -> Option<u16> {
        refuse_browser_post(h).map(|r| r.status().as_u16())
    }

    #[test]
    fn only_json_from_no_other_site_is_accepted() {
        let json = ("content-type", "application/json");
        let host = ("host", "127.0.0.1:47432");
        // What lataris-cli, the SDKs and the services send.
        assert_eq!(status(&headers(&[json, host])), None);
        assert_eq!(
            status(&headers(&[
                ("content-type", "Application/JSON; charset=utf-8"),
                host
            ])),
            None
        );
        // What a page can send to another origin without a preflight, or nothing at all.
        for ct in [
            "text/plain",
            "application/x-www-form-urlencoded",
            "multipart/form-data",
            "",
        ] {
            assert_eq!(
                status(&headers(&[("content-type", ct), host])),
                Some(415),
                "{ct}"
            );
        }
        assert_eq!(status(&headers(&[host])), Some(415));
        assert_eq!(
            status(&headers(&[("content-type", "application/jsonx"), host])),
            Some(415)
        );
        // A browser's markers of another site or origin.
        for site in ["cross-site", "same-site", "Cross-Site"] {
            assert_eq!(
                status(&headers(&[json, host, ("sec-fetch-site", site)])),
                Some(403),
                "{site}"
            );
        }
        for site in ["same-origin", "none"] {
            assert_eq!(
                status(&headers(&[json, host, ("sec-fetch-site", site)])),
                None
            );
        }
        for origin in [
            "http://evil.example",
            "null",
            "http://127.0.0.1:1",
            "file://",
        ] {
            assert_eq!(
                status(&headers(&[json, host, ("origin", origin)])),
                Some(403),
                "{origin}"
            );
        }
        assert_eq!(
            status(&headers(&[
                json,
                host,
                ("origin", "http://127.0.0.1:47432")
            ])),
            None
        );
        assert_eq!(
            status(&headers(&[json, ("origin", "http://127.0.0.1:47432")])),
            Some(403),
            "an Origin with no Host to compare it with"
        );
    }

    fn batch(n: usize) -> Vec<u8> {
        let calls: Vec<Value> = (0..n)
            .map(|i| json!({"jsonrpc": "2.0", "id": i, "method": "m", "params": []}))
            .collect();
        serde_json::to_vec(&calls).unwrap_or_default()
    }

    /// A batch longer than the limit is refused whole, and no call of it runs.
    #[tokio::test]
    async fn a_batch_over_the_limit_is_refused_before_any_call_runs() {
        let ran = std::sync::atomic::AtomicUsize::new(0);
        let run = |_: String, _: Value| {
            ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async { Ok(json!(1)) }
        };
        let limits = Limits::LIMITED;
        let answer = handle_limited(&batch(limits.max_batch + 1), limits, run).await;
        assert_eq!(answer["error"]["code"], json!(INVALID_REQUEST), "{answer}");
        assert_eq!(ran.load(std::sync::atomic::Ordering::Relaxed), 0);
        let answer = handle_limited(&batch(limits.max_batch), limits, run).await;
        assert_eq!(answer.as_array().map(Vec::len), Some(limits.max_batch));
        // The administrator's batch may be longer.
        let answer = handle_limited(&batch(limits.max_batch + 1), Limits::ADMIN, run).await;
        assert_eq!(answer.as_array().map(Vec::len), Some(limits.max_batch + 1));
    }

    /// Once the answer passes the size limit, that call and the rest of the batch are
    /// answered with an error, and the rest are not run.
    #[tokio::test]
    async fn an_answer_over_the_size_limit_is_cut_short() {
        let ran = std::sync::atomic::AtomicUsize::new(0);
        let run = |_: String, _: Value| {
            ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async { Ok(json!("x".repeat(1_000))) }
        };
        let limits = Limits {
            max_batch: 100,
            max_response_bytes: 2_500,
        };
        let answer = handle_limited(&batch(5), limits, run).await;
        let items = answer.as_array().cloned().unwrap_or_default();
        assert_eq!(items.len(), 5);
        assert!(items[0]["error"].is_null() && items[1]["error"].is_null());
        for (i, item) in items.iter().enumerate().skip(2) {
            assert_eq!(item["error"]["code"], json!(RESPONSE_TOO_LARGE), "{item}");
            assert_eq!(item["id"], json!(i));
        }
        assert_eq!(ran.load(std::sync::atomic::Ordering::Relaxed), 3);
        // One call alone.
        let one_call = br#"{"jsonrpc":"2.0","id":7,"method":"m","params":[]}"#;
        let small = Limits {
            max_batch: 1,
            max_response_bytes: 100,
        };
        let answer = handle_limited(one_call, small, run).await;
        assert_eq!(
            answer["error"]["code"],
            json!(RESPONSE_TOO_LARGE),
            "{answer}"
        );
        assert_eq!(answer["id"], json!(7));
    }

    #[test]
    fn a_failed_login_never_asks_the_browser_for_a_password() {
        let r = unauthorized();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        assert!(r.headers().get(header::WWW_AUTHENTICATE).is_none());
    }
}
