//! The JSON API and the web app.
//!
//! - `GET /api/challenge`: `{challenge, bits, expires_at, expires_in}`; `bits` is the difficulty
//!   in force now, which rises while the hourly budget runs hot ([`crate::stamp::bits_for_load`]).
//! - `POST /api/claim` `{address, challenge, nonce}` with `Content-Type: application/json`:
//!   `202 {status: "queued", id, …}`, or an error `{error, reason}` (`400` bad address or stamp,
//!   with `stamp_raised` when the difficulty rose since the challenge was issued: solve a new
//!   one; `403` from another site's page, `415` not JSON, `408` a body that took longer than
//!   the body deadline, `413` a body over 4 KiB, `429` a limit, with `retry_after` seconds and a
//!   `Retry-After` header).
//! - `GET /api/claim/{id}`: `{id, status, address, amount, created, txid}`; `status` is `queued`,
//!   `sending` (in a transaction no block holds yet) or `paid` (in a block); `txid` once there
//!   is a transaction.
//! - `GET /api/status`: the faucet's network, amount, difficulty (`pow_bits` now, with
//!   `pow_bits_base` and `pow_bits_max`), limits, queue and balance.
//! - `GET /api/health`: `{ok: true}`.
//!
//! One visitor (an IPv4 address or IPv6 /64, as [`ClientIp`] resolves it) may have
//! [`DEFAULT_MAX_OPEN_PER_VISITOR`] API requests open at once, and one wider network (an IPv4
//! /24 or IPv6 /48) four times that; further ones are answered `429` (`rate`) at once. Every
//! error, the framework's own included, is answered as `{error, reason}` with a plain message:
//! internal details go to the log only.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ltr_explorer::api::RateLimit;
use ltr_primitives::{Address, Amount};
use ltr_rpc::web::{self, security_headers};
use serde_json::{Value, json};

use crate::payer::PayerStatus;
use crate::stamp::StampError;
use crate::store::{Claim, Refusal, network_key, wide_network_key};
use crate::{Faucet, now, shown_name};

/// The largest request body accepted.
const MAX_BODY: usize = 4 * 1024;

/// How long a claim's body may take to arrive, by default. A client that sends it slowly holds
/// a connection and one of its open-request slots this long at most.
pub const DEFAULT_BODY_DEADLINE: Duration = Duration::from_secs(10);

/// API requests one visitor (an IPv4 address, an IPv6 /64) may have open at once, by default.
pub const DEFAULT_MAX_OPEN_PER_VISITOR: usize = 4;

/// How many visitors' worth of open requests one wider network (an IPv4 /24, an IPv6 /48) may
/// have.
const WIDE_OPEN_FACTOR: usize = 4;

/// Where client addresses come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientIp {
    /// A header a reverse proxy sets to the visitor's address (`X-Forwarded-For`: its last
    /// entry, the one the proxy added). `None`: the connection's own address.
    pub header: Option<String>,
    /// Connections from these addresses may set `header`; from anywhere else it is ignored.
    pub trusted: Vec<IpAddr>,
}

impl ClientIp {
    /// The visitor's address: the connecting socket's, or what a trusted proxy says.
    pub fn resolve(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = peer.to_canonical();
        let Some(name) = &self.header else {
            return peer;
        };
        if !self.trusted.iter().any(|t| t.to_canonical() == peer) {
            return peer;
        }
        headers
            .get_all(name.as_str())
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .next_back()
            .and_then(|s| s.trim().parse::<IpAddr>().ok())
            .map_or(peer, |ip| ip.to_canonical())
    }
}

fn peer_of(req_extensions: &axum::http::Extensions) -> IpAddr {
    req_extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip())
}

/// An error answer: `{error, reason}`.
fn error(status: StatusCode, reason: &str, message: &str) -> Response {
    json_response(status, &json!({ "error": message, "reason": reason }))
}

fn json_response(status: StatusCode, v: &Value) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        v.to_string(),
    )
        .into_response()
}

fn too_many(reason: &str, message: &str, retry_after: u64) -> Response {
    let mut r = json_response(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({ "error": message, "reason": reason, "retry_after": retry_after }),
    );
    if let Ok(v) = HeaderValue::from_str(&retry_after.to_string()) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}

fn coins(units: u64) -> String {
    Amount::from_units(units).to_string()
}

/// A claim as the API shows it.
pub fn claim_json(c: &Claim) -> Value {
    json!({
        "id": c.id,
        "status": c.status.name(),
        "address": c.address,
        "amount": coins(c.amount),
        "amount_units": c.amount,
        "created": c.created,
        "txid": c.txid,
    })
}

struct Limiter {
    rate: RateLimit,
    client_ip: ClientIp,
}

async fn limit(State(l): State<Arc<Limiter>>, req: Request, next: Next) -> Response {
    let ip = l
        .client_ip
        .resolve(peer_of(req.extensions()), req.headers());
    if l.rate.allow(ip, Instant::now()) {
        next.run(req).await
    } else {
        too_many("rate", "too many requests: slow down", 1)
    }
}

/// Where an open request is counted: per visitor, and per wider network.
type OpenKey = (bool, IpAddr);

/// The API requests open now, per visitor and per wider network.
struct OpenCaps {
    client_ip: ClientIp,
    per_visitor: usize,
    open: Arc<Mutex<HashMap<OpenKey, usize>>>,
}

/// One open request, counted until dropped.
struct OpenSlot {
    open: Arc<Mutex<HashMap<OpenKey, usize>>>,
    keys: [OpenKey; 2],
}

impl Drop for OpenSlot {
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

impl OpenCaps {
    /// The keys `ip` counts against: itself (an IPv4 address, an IPv6 /64) and its wider network
    /// (an IPv4 /24, an IPv6 /48).
    fn keys(ip: IpAddr) -> [OpenKey; 2] {
        let wide = wide_network_key(ip).unwrap_or_else(|| match ip.to_canonical() {
            IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from(u32::from(v4) & !0xff)),
            v6 @ IpAddr::V6(_) => v6,
        });
        [(false, network_key(ip)), (true, wide)]
    }

    /// Count one more request from `ip`, unless it or its wider network has its fill open.
    fn take(&self, ip: IpAddr) -> Option<OpenSlot> {
        let keys = Self::keys(ip);
        let caps = [
            self.per_visitor,
            self.per_visitor.saturating_mul(WIDE_OPEN_FACTOR),
        ];
        let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if keys
            .iter()
            .zip(caps)
            .any(|(k, cap)| map.get(k).copied().unwrap_or(0) >= cap)
        {
            return None;
        }
        for k in keys {
            let n = map.entry(k).or_insert(0);
            *n = n.saturating_add(1);
        }
        Some(OpenSlot {
            open: Arc::clone(&self.open),
            keys,
        })
    }
}

async fn cap_open(State(c): State<Arc<OpenCaps>>, req: Request, next: Next) -> Response {
    let ip = c
        .client_ip
        .resolve(peer_of(req.extensions()), req.headers());
    let Some(_slot) = c.take(ip) else {
        return too_many(
            "rate",
            "too many requests from your network at once: wait for them to finish",
            1,
        );
    };
    next.run(req).await
}

/// Errors the framework answers itself (a malformed path, a method a route does not take)
/// carry its own wording, or none: they reach visitors in the API's form instead, with a plain
/// message.
#[allow(clippy::unused_async)] // `axum::middleware::map_response` takes an async function
async fn json_errors(r: Response) -> Response {
    let status = r.status();
    if !(status.is_client_error() || status.is_server_error()) {
        return r;
    }
    let is_json = r
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
    if is_json {
        return r;
    }
    let (reason, message) = match status {
        StatusCode::METHOD_NOT_ALLOWED => ("method", "this API route does not take that method"),
        StatusCode::PAYLOAD_TOO_LARGE => ("too_large", "the request body is too large"),
        s if s.is_server_error() => ("internal", "the faucet could not answer this request"),
        _ => ("bad_request", "the request was not understood"),
    };
    tracing::debug!(%status, "a framework error answered in the API's form");
    let mut out = error(status, reason, message);
    for name in [header::ALLOW, header::RETRY_AFTER] {
        if let Some(v) = r.headers().get(&name) {
            out.headers_mut().insert(name, v.clone());
        }
    }
    out
}

/// The faucet's routes. With `web_dir`, the built web app is served for every other path; with
/// `rate_limit`, API requests are limited per visitor (serve with connect info). The faucet's
/// `max_open_per_visitor` caps each visitor's open API requests (0: no cap).
pub fn router(
    faucet: Arc<Faucet>,
    web_dir: Option<PathBuf>,
    rate_limit: Option<RateLimit>,
) -> Router {
    let client_ip = faucet.client_ip.clone();
    let per_visitor = faucet.max_open_per_visitor;
    let api = Router::new()
        .route("/api/challenge", get(challenge))
        .route("/api/claim", post(claim))
        .route("/api/claim/{id}", get(claim_status))
        .route("/api/status", get(status))
        .route("/api/health", get(health))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(faucet);
    let api = match rate_limit {
        Some(rate) => api.layer(axum::middleware::from_fn_with_state(
            Arc::new(Limiter {
                rate,
                client_ip: client_ip.clone(),
            }),
            limit,
        )),
        None => api,
    };
    let api = if per_visitor > 0 {
        api.layer(axum::middleware::from_fn_with_state(
            Arc::new(OpenCaps {
                client_ip,
                per_visitor,
                open: Arc::default(),
            }),
            cap_open,
        ))
    } else {
        api
    };
    let api = api.layer(axum::middleware::map_response(json_errors));
    let web_dir = web_dir.map(Arc::new);
    api.fallback(move |uri: Uri| {
        let dir = web_dir.clone();
        async move {
            if uri.path() == "/api" || uri.path().starts_with("/api/") {
                return error(StatusCode::NOT_FOUND, "not_found", "no such API route");
            }
            match dir {
                Some(d) => web::serve(&d, &uri).await,
                None => error(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "this faucet serves only /api/ (started without --web-dir)",
                ),
            }
        }
    })
    .layer(axum::middleware::map_response(security_headers))
}

type F = State<Arc<Faucet>>;

async fn challenge(State(f): F) -> Response {
    let t = now();
    let reader = Arc::clone(&f);
    if let Err(e) = tokio::task::spawn_blocking(move || reader.current_bits(t)).await {
        tracing::warn!(error = %e, "difficulty task failed");
    }
    match f.stamps.issue(t) {
        Ok(c) => json_response(
            StatusCode::OK,
            &json!({
                "challenge": c.hex,
                "bits": c.bits,
                "expires_at": c.expires_at,
                "expires_in": f.stamps.ttl(),
            }),
        ),
        Err(e) => {
            tracing::error!(error = %e, "no randomness for a challenge");
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "internal",
                "no randomness available",
            )
        }
    }
}

fn stamp_reason(e: StampError) -> &'static str {
    match e {
        StampError::Malformed => "stamp_malformed",
        StampError::Unknown => "stamp_unknown",
        StampError::Expired => "stamp_expired",
        StampError::TooEasy => "stamp_difficulty",
        StampError::Raised => "stamp_raised",
        StampError::Reused => "stamp_reused",
        StampError::Busy => "busy",
    }
}

/// The nonce as a JSON integer or a decimal string (JavaScript numbers stop being exact at 2^53).
fn nonce_of(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s)
            if !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()) =>
        {
            s.parse().ok()
        }
        _ => None,
    }
}

/// Whether the body is declared JSON (`application/json`, with any parameters). A browser sends
/// that type to another origin only after a CORS preflight, which this API never grants, so a
/// page on another site cannot make its visitors' browsers claim for it (and spend their
/// networks' limits). A plain-text body or a form needs no preflight, so it is refused.
fn declared_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
}

/// Whether a browser says the request comes from another site's page (`Sec-Fetch-Site` other
/// than `same-origin`, or `none` for one the visitor typed). Scripts send no such header.
fn from_another_site(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .is_some_and(|v| !matches!(v.to_str(), Ok("same-origin" | "none")))
}

/// The request body, at most [`MAX_BODY`] bytes, arriving within `deadline`; otherwise the
/// answer to send.
async fn read_body(body: Body, headers: &HeaderMap, deadline: Duration) -> Result<Bytes, Response> {
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > u64::try_from(MAX_BODY).unwrap_or(u64::MAX)) {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "the request body is too large",
        ));
    }
    match tokio::time::timeout(deadline, axum::body::to_bytes(body, MAX_BODY)).await {
        Ok(Ok(b)) => Ok(b),
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "request body not read");
            Err(error(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "the request body could not be read",
            ))
        }
        Err(_) => {
            let mut r = error(
                StatusCode::REQUEST_TIMEOUT,
                "timeout",
                "the request body took too long to arrive",
            );
            r.headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            Err(r)
        }
    }
}

async fn claim(State(f): F, req: Request) -> Response {
    let peer = peer_of(req.extensions());
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    if from_another_site(&headers) {
        return error(
            StatusCode::FORBIDDEN,
            "cross_site",
            "claims are accepted only from the faucet's own page",
        );
    }
    if !declared_json(&headers) {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "content_type",
            "the body must be JSON, sent with Content-Type: application/json",
        );
    }
    let body = match read_body(body, &headers, f.body_deadline).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "the body must be JSON",
        );
    };
    let text = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or("").trim();
    let address = match Address::parse_for(text("address"), f.network) {
        Ok(a) => a.to_string(),
        Err(e) => {
            return error(
                StatusCode::BAD_REQUEST,
                "address",
                &format!("not a {} address: {e}", shown_name(f.network)),
            );
        }
    };
    let Some(nonce) = nonce_of(req.get("nonce")) else {
        return error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "nonce must be an unsigned 64-bit integer (a number or a decimal string)",
        );
    };
    let t = now();
    // The difficulty in force now, which the challenge must have been issued at (or above).
    let reader = Arc::clone(&f);
    if let Err(e) = tokio::task::spawn_blocking(move || reader.current_bits(t)).await {
        tracing::warn!(error = %e, "difficulty task failed");
    }
    if let Err(e) = f.stamps.verify(text("challenge"), &address, nonce, t) {
        let status = if e == StampError::Busy {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::BAD_REQUEST
        };
        return error(status, stamp_reason(e), &e.to_string());
    }
    let ip = f.client_ip.resolve(peer, &headers);
    record(&f, address, ip, t).await
}

/// Check a stamped claim against the limits and record it: `202` with the claim, `429` with the
/// limit it met, or `500`.
async fn record(f: &Arc<Faucet>, address: String, ip: IpAddr, t: u64) -> Response {
    let faucet = Arc::clone(f);
    let result = tokio::task::spawn_blocking(move || {
        let claimed = faucet.store.claim(&address, ip, &faucet.limits, t);
        if matches!(claimed, Ok(Ok(_))) {
            // The claim counts against the hour at once: the next challenge asks for more work
            // if it crossed a quarter of the budget.
            if let Err(e) = faucet.update_difficulty(t) {
                tracing::warn!(error = %e, "cannot read the last hour's claims");
            }
        }
        claimed
    })
    .await;
    match result {
        Ok(Ok(Ok(c))) => {
            tracing::info!(id = c.id, address = %c.address, "claim queued");
            let mut v = claim_json(&c);
            if let Some(o) = v.as_object_mut() {
                o.insert("next_batch_in".into(), json!(f.next_batch_in(t)));
            }
            json_response(StatusCode::ACCEPTED, &v)
        }
        Ok(Ok(Err(Refusal::Address { retry_after }))) => too_many(
            "limit_address",
            "this address has had its coins for now",
            retry_after,
        ),
        Ok(Ok(Err(Refusal::Network { retry_after }))) => too_many(
            "limit_network",
            "your network has had its coins for now",
            retry_after,
        ),
        Ok(Ok(Err(Refusal::Share { retry_after }))) => too_many(
            "limit_share",
            "your network has had its share of this hour's coins",
            retry_after,
        ),
        Ok(Ok(Err(Refusal::Budget { retry_after }))) => too_many(
            "limit_budget",
            "the faucet has given out this hour's coins",
            retry_after,
        ),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "claim not recorded");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the claim could not be recorded",
            )
        }
        Err(e) => {
            tracing::error!(error = %e, "claim task failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the claim could not be recorded",
            )
        }
    }
}

async fn claim_status(State(f): F, id: Result<Path<String>, PathRejection>) -> Response {
    let Some(id) = id.ok().and_then(|Path(id)| id.parse::<u64>().ok()) else {
        return error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "the id must be a number",
        );
    };
    let store = Arc::clone(&f.store);
    match tokio::task::spawn_blocking(move || store.get(id)).await {
        Ok(Ok(Some(c))) => json_response(StatusCode::OK, &claim_json(&c)),
        Ok(Ok(None)) => error(StatusCode::NOT_FOUND, "not_found", "no such claim"),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "claim lookup failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "lookup failed",
            )
        }
        Err(e) => {
            tracing::error!(error = %e, "claim lookup task failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "lookup failed",
            )
        }
    }
}

async fn status(State(f): F) -> Response {
    let t = now();
    let reader = Arc::clone(&f);
    let read = tokio::task::spawn_blocking(move || {
        reader.current_bits(t);
        reader.store.counts(t)
    });
    let Ok(Ok(counts)) = read.await else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "status unavailable",
        );
    };
    let payer = f
        .payer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let l = f.limits;
    json_response(
        StatusCode::OK,
        &json!({
            "network": f.network.name(),
            "hrp": f.network.hrp(),
            "amount": coins(l.amount),
            "amount_units": l.amount,
            "pow_bits": f.stamps.bits(),
            "pow_bits_base": f.stamps.base_bits(),
            "pow_bits_max": f.stamps.max_bits(),
            "challenge_secs": f.stamps.ttl(),
            "limits": {
                "per_address": l.per_address,
                "per_network": l.per_ip,
                "per_ipv6_48": l.per_ip48,
                "window_secs": l.window,
                "hourly_budget": coins(l.hourly_budget),
                "hourly_budget_units": l.hourly_budget,
                "per_ipv4_24_hour": l.share_claims(l.share_v4_24),
                "per_ipv6_40_hour": l.share_claims(l.share_v6_40),
                "per_ipv6_32_hour": l.share_claims(l.share_v6_32),
                "claimed_last_hour": coins(counts.claimed_last_hour),
                "claimed_last_hour_units": counts.claimed_last_hour,
            },
            "queue": {
                "unpaid": counts.unpaid,
                "batch_secs": f.batch_secs,
                "next_batch_in": f.next_batch_in(t),
                "last_round": payer.last_round,
                "last_error": payout_problem(&payer),
            },
            "wallet": {
                "balance": payer.balance.map(coins),
                "balance_units": payer.balance,
                "address": payer.address,
            },
            "explorer_url": f.explorer_url,
            "wallet_url": f.web_wallet_url,
            "download_url": f.download_url,
            "operator": f.operator,
        }),
    )
}

/// What the page says about the payouts, if something is wrong. The details (the node's words,
/// txids) stay in the operator's log.
fn payout_problem(payer: &PayerStatus) -> Option<&'static str> {
    if payer.last_error.is_some() {
        Some(
            "The last payout round failed. The faucet tries again every round; its operator may need to act.",
        )
    } else if payer.pending.is_some() {
        Some(
            "The pending payout has not reached the network: the faucet's node refused it or did not answer. It is tried again every round.",
        )
    } else {
        None
    }
}

#[allow(clippy::unused_async)] // an axum handler
async fn health() -> Response {
    json_response(StatusCode::OK, &json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_status_shows_a_payout_the_node_refuses() {
        let mut st = PayerStatus::default();
        assert_eq!(payout_problem(&st), None);
        st.pending = Some("min relay fee not met".into());
        assert!(payout_problem(&st).is_some_and(|m| m.contains("refused")));
        st.last_error = Some("stuck".into());
        assert!(payout_problem(&st).is_some_and(|m| m.contains("failed")));
    }

    #[test]
    fn a_forwarded_address_counts_only_from_a_trusted_proxy() {
        let mut h = HeaderMap::new();
        h.append(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 198.51.100.4"),
        );
        let direct: IpAddr = "192.0.2.1".parse().unwrap();
        let proxy: IpAddr = "127.0.0.1".parse().unwrap();
        let none = ClientIp::default();
        assert_eq!(none.resolve(proxy, &h), proxy, "no header configured");
        let ip = ClientIp {
            header: Some("x-forwarded-for".into()),
            trusted: vec![proxy],
        };
        assert_eq!(
            ip.resolve(proxy, &h),
            "198.51.100.4".parse::<IpAddr>().unwrap(),
            "the entry the proxy added (the last), not one the visitor wrote"
        );
        assert_eq!(
            ip.resolve(direct, &h),
            direct,
            "not from the proxy: ignored"
        );
        assert_eq!(
            ip.resolve(proxy, &HeaderMap::new()),
            proxy,
            "header missing"
        );
    }

    #[test]
    fn only_json_from_the_same_origin_is_a_claim() {
        let with = |pairs: &[(&'static str, &'static str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.append(*k, HeaderValue::from_static(v));
            }
            h
        };
        assert!(declared_json(&with(&[(
            "content-type",
            "application/json"
        )])));
        assert!(declared_json(&with(&[(
            "content-type",
            "Application/JSON; charset=utf-8"
        )])));
        for t in [
            "text/plain",
            "text/plain;charset=UTF-8",
            "application/x-www-form-urlencoded",
            "multipart/form-data; boundary=x",
            "application/jsonx",
        ] {
            assert!(!declared_json(&with(&[("content-type", t)])), "{t}");
        }
        assert!(!declared_json(&HeaderMap::new()));
        assert!(!from_another_site(&HeaderMap::new()), "a script");
        assert!(!from_another_site(&with(&[(
            "sec-fetch-site",
            "same-origin"
        )])));
        assert!(!from_another_site(&with(&[("sec-fetch-site", "none")])));
        assert!(from_another_site(&with(&[(
            "sec-fetch-site",
            "cross-site"
        )])));
        assert!(from_another_site(&with(&[("sec-fetch-site", "same-site")])));
    }

    #[test]
    fn nonces_are_integers_or_decimal_strings() {
        assert_eq!(nonce_of(Some(&json!(5))), Some(5));
        assert_eq!(
            nonce_of(Some(&json!("18446744073709551615"))),
            Some(u64::MAX)
        );
        assert_eq!(nonce_of(Some(&json!("18446744073709551616"))), None);
        assert_eq!(nonce_of(Some(&json!(-1))), None);
        assert_eq!(nonce_of(Some(&json!(1.5))), None);
        assert_eq!(nonce_of(Some(&json!("0x10"))), None);
        assert_eq!(nonce_of(Some(&json!(""))), None);
        assert_eq!(nonce_of(None), None);
    }
}
