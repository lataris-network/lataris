//! The HTTP side: the JSON API, server-sent events, the web app, and the headers every response
//! carries.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};

use ltr_rpc::web::{self, security_headers};

use crate::index::AddrCursor;
use crate::{Event, Explorer, ExplorerError, Result};

type Ex = State<Arc<Explorer>>;
type Params = Query<HashMap<String, String>>;

pub use ltr_rpc::web::CSP;

/// A per-address limit on API requests (review finding R-16): a token bucket of `burst`
/// requests that refills at `per_second`. Addresses are the connecting socket's, or the one a
/// trusted reverse proxy gives ([`ClientIp`]), and IPv6 addresses count per /64 (one host often
/// holds a whole /64) and, together, per /48 (one site's usual allocation, which holds 65 536
/// /64s), whose bucket is [`WIDE_FACTOR`] times larger and faster. A request needs a token in
/// both. Behind a reverse proxy without a [`ClientIp`] header every visitor shares the proxy's
/// address.
///
/// At most [`MAX_TRACKED`] buckets are remembered; a new one past that makes the table forget
/// the bucket seen least recently, which has had the longest to refill. Visitors still sending
/// requests are the most recently seen, so a flood of new addresses never hands them a fresh
/// bucket.
pub struct RateLimit {
    per_second: u64,
    burst: u64,
    max_tracked: usize,
    buckets: Mutex<Buckets>,
}

/// How many times a single address's (or /64's) allowance a whole IPv6 /48 gets: in the rate
/// limit, and in the live streams a /48 may hold ([`VisitorCaps::streams_per_48`] defaults to
/// this many times [`VisitorCaps::streams`]).
pub const WIDE_FACTOR: u64 = 4;

/// One address's bucket: thousandths of a request left, when it was last counted, and its place
/// in [`Buckets::order`].
#[derive(Clone, Copy)]
struct Bucket {
    tokens: u64,
    last: Instant,
    seen: u64,
}

/// The buckets, and the same addresses ordered by when they were last seen (a counter that only
/// grows), so the least recently seen is found without a scan.
#[derive(Default)]
struct Buckets {
    by_ip: HashMap<Prefix, Bucket>,
    order: BTreeMap<u64, Prefix>,
    next_seen: u64,
}

/// Buckets remembered at most; past it, the least recently seen is forgotten.
pub const MAX_TRACKED: usize = 50_000;

/// What a limit counts an address against: an IPv4 address, or an IPv6 /64 or /48. The prefix
/// length is part of it, so a /48 and the /64 at its start are never the same entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Prefix {
    net: IpAddr,
    len: u8,
}

/// The bucket an address counts against: IPv4 (also IPv4-mapped IPv6) as it is, IPv6 by /64.
pub(crate) fn bucket_key(ip: IpAddr) -> Prefix {
    match ip.to_canonical() {
        IpAddr::V6(v6) => Prefix {
            net: IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
            len: 64,
        },
        v4 @ IpAddr::V4(_) => Prefix { net: v4, len: 32 },
    }
}

/// The wider bucket an IPv6 address counts against as well: its /48. `None` for IPv4.
pub(crate) fn wide_key(ip: IpAddr) -> Option<Prefix> {
    match ip.to_canonical() {
        IpAddr::V6(v6) => Some(Prefix {
            net: IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 80))),
            len: 48,
        }),
        IpAddr::V4(_) => None,
    }
}

impl RateLimit {
    /// `per_second` requests a second per address, `burst` at once.
    pub fn new(per_second: u32, burst: u32) -> Self {
        Self {
            per_second: u64::from(per_second.max(1)),
            burst: u64::from(burst.max(1)),
            max_tracked: MAX_TRACKED,
            buckets: Mutex::new(Buckets::default()),
        }
    }

    /// Remember at most `n` addresses (tests).
    #[must_use]
    pub fn with_max_tracked(mut self, n: usize) -> Self {
        self.max_tracked = n.max(1);
        self
    }

    /// Addresses remembered now.
    pub fn tracked(&self) -> usize {
        self.buckets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_ip
            .len()
    }

    /// Take one request from `ip`'s bucket, and for IPv6 from its /48's too, at `now`; false
    /// when either is empty (then neither is charged). Integer arithmetic in thousandths of a
    /// request.
    pub fn allow(&self, ip: IpAddr, now: Instant) -> bool {
        let keys = [(Some(bucket_key(ip)), 1), (wide_key(ip), WIDE_FACTOR)];
        let mut b = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let b = &mut *b;
        // Each bucket refilled to now, taken out of the recency order while it is updated (so
        // making room for a new bucket never forgets one of these).
        let mut refilled: [Option<(Prefix, u64)>; 2] = [None, None];
        for (slot, (key, factor)) in refilled.iter_mut().zip(keys) {
            let Some(key) = key else { continue };
            let cap = self.burst.saturating_mul(factor).saturating_mul(1000);
            let rate = self.per_second.saturating_mul(factor);
            let tokens = match b.by_ip.get(&key).copied() {
                Some(old) => {
                    b.order.remove(&old.seen);
                    let ms = u64::try_from(now.saturating_duration_since(old.last).as_millis())
                        .unwrap_or(u64::MAX);
                    old.tokens.saturating_add(ms.saturating_mul(rate)).min(cap)
                }
                None => cap,
            };
            *slot = Some((key, tokens));
        }
        let ok = refilled.iter().flatten().all(|(_, t)| *t >= 1000);
        for (key, tokens) in refilled.into_iter().flatten() {
            if !b.by_ip.contains_key(&key) {
                while b.by_ip.len() >= self.max_tracked {
                    let Some((_, oldest)) = b.order.pop_first() else {
                        break;
                    };
                    b.by_ip.remove(&oldest);
                }
            }
            let left = if ok {
                tokens.saturating_sub(1000)
            } else {
                tokens
            };
            let seen = b.next_seen;
            b.next_seen = b.next_seen.wrapping_add(1);
            b.order.insert(seen, key);
            b.by_ip.insert(
                key,
                Bucket {
                    tokens: left,
                    last: now,
                    seen,
                },
            );
        }
        ok
    }
}

/// What one visitor may hold open at once (IPv6: one /64), counted by the address [`ClientIp`]
/// gives, so behind a trusted reverse proxy each forwarded visitor has caps of their own. A
/// request is open while it is being answered; a live stream (`/api/events`) for as long as it
/// stays connected, at most [`VisitorCaps::stream_lifetime`]. Past a visitor's cap the answer is
/// 429 with `Retry-After`; past the cap on everyone's streams together, 503. These bound what the
/// rate limit cannot: it counts requests as they start, not how many are still running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisitorCaps {
    /// API requests being answered at once (0: no cap).
    pub requests: usize,
    /// Live streams open at once (0: no cap).
    pub streams: usize,
    /// Live streams open at once from one IPv6 /48, all its /64s together (0: no cap).
    pub streams_per_48: usize,
    /// Live streams open at once from every visitor together (0: no cap). Kept below the
    /// connection cap ([`crate::serve::ConnLimits::total`]), so streams never hold every
    /// connection.
    pub total_streams: usize,
    /// A live stream is ended after this long; the page opens a new one (`None`: never).
    pub stream_lifetime: Option<Duration>,
}

/// The default [`VisitorCaps::requests`].
pub const DEFAULT_REQUESTS_PER_VISITOR: usize = 16;
/// The default [`VisitorCaps::streams`].
pub const DEFAULT_STREAMS_PER_VISITOR: usize = 4;
/// The default [`VisitorCaps::streams_per_48`]: four /64s' worth.
pub const DEFAULT_STREAMS_PER_48: usize = 16;
/// The default [`VisitorCaps::total_streams`]: half the default connection cap.
pub const DEFAULT_TOTAL_STREAMS: usize = 256;
/// The default [`VisitorCaps::stream_lifetime`]: 30 minutes.
pub const DEFAULT_STREAM_LIFETIME: Duration = Duration::from_mins(30);

impl Default for VisitorCaps {
    fn default() -> Self {
        Self {
            requests: DEFAULT_REQUESTS_PER_VISITOR,
            streams: DEFAULT_STREAMS_PER_VISITOR,
            streams_per_48: DEFAULT_STREAMS_PER_48,
            total_streams: DEFAULT_TOTAL_STREAMS,
            stream_lifetime: Some(DEFAULT_STREAM_LIFETIME),
        }
    }
}

/// What a slot counts as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Request,
    Stream,
}

/// Why a slot was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Full {
    /// The visitor (its address, or its /64) holds its cap.
    Visitor,
    /// The visitor's IPv6 /48 holds its cap.
    Network,
    /// Every visitor's streams together are at [`VisitorCaps::total_streams`].
    Server,
}

/// Requests and streams one visitor (or one /48) holds open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Open {
    requests: usize,
    streams: usize,
}

/// The table behind [`Visitors`]: what each address, /64 and /48 holds open, and the streams of
/// all of them together.
#[derive(Debug, Default)]
struct OpenTable {
    by_key: HashMap<Prefix, Open>,
    streams: usize,
}

/// What every visitor holds open now, by [`bucket_key`] (and, for streams, by /48 too). An
/// entry goes with its last slot, so the table never holds more entries than there are open
/// requests and streams (twice that for IPv6 streams).
#[derive(Debug, Default)]
pub struct Visitors {
    caps: VisitorCaps,
    open: Mutex<OpenTable>,
}

/// One open request or stream of a visitor, given back when dropped.
#[derive(Debug)]
pub struct VisitorSlot {
    visitors: Arc<Visitors>,
    key: Prefix,
    /// The /48 a stream also counts against.
    wide: Option<Prefix>,
    held: Held,
}

impl Open {
    fn count(&mut self, held: Held) -> &mut usize {
        match held {
            Held::Request => &mut self.requests,
            Held::Stream => &mut self.streams,
        }
    }
}

impl Visitors {
    /// An empty table with `caps`.
    pub fn new(caps: VisitorCaps) -> Arc<Self> {
        Arc::new(Self {
            caps,
            open: Mutex::default(),
        })
    }

    fn take(self: &Arc<Self>, ip: IpAddr, held: Held) -> std::result::Result<VisitorSlot, Full> {
        let key = bucket_key(ip);
        let wide = match held {
            Held::Stream => wide_key(ip),
            Held::Request => None,
        };
        let mut t = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let at = |t: &OpenTable, k: &Prefix| t.by_key.get(k).copied().unwrap_or_default();
        let (cap, wide_cap) = match held {
            Held::Request => (self.caps.requests, 0),
            Held::Stream => (self.caps.streams, self.caps.streams_per_48),
        };
        if cap > 0 && *at(&t, &key).count(held) >= cap {
            return Err(Full::Visitor);
        }
        if let Some(w) = &wide
            && wide_cap > 0
            && *at(&t, w).count(held) >= wide_cap
        {
            return Err(Full::Network);
        }
        if held == Held::Stream {
            if self.caps.total_streams > 0 && t.streams >= self.caps.total_streams {
                return Err(Full::Server);
            }
            t.streams = t.streams.saturating_add(1);
        }
        for k in std::iter::once(key).chain(wide) {
            let n = t.by_key.entry(k).or_default().count(held);
            *n = n.saturating_add(1);
        }
        Ok(VisitorSlot {
            visitors: Arc::clone(self),
            key,
            wide,
            held,
        })
    }

    /// A request slot for `ip`, or why not: it has [`VisitorCaps::requests`] open.
    pub fn take_request(self: &Arc<Self>, ip: IpAddr) -> std::result::Result<VisitorSlot, Full> {
        self.take(ip, Held::Request)
    }

    /// A stream slot for `ip`, or why not: it has [`VisitorCaps::streams`] open, its /48 has
    /// [`VisitorCaps::streams_per_48`], or everyone's streams are at
    /// [`VisitorCaps::total_streams`].
    pub fn take_stream(self: &Arc<Self>, ip: IpAddr) -> std::result::Result<VisitorSlot, Full> {
        self.take(ip, Held::Stream)
    }

    /// `(requests, streams)` that `ip`'s visitor holds open now.
    pub fn open(&self, ip: IpAddr) -> (usize, usize) {
        let t = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        t.by_key
            .get(&bucket_key(ip))
            .map_or((0, 0), |o| (o.requests, o.streams))
    }

    /// Streams open now from every visitor together.
    pub fn streams(&self) -> usize {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .streams
    }

    /// Entries in the table now: visitors holding anything open (and their /48s, for IPv6
    /// streams).
    pub fn visitors(&self) -> usize {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_key
            .len()
    }
}

impl Drop for VisitorSlot {
    fn drop(&mut self) {
        let mut t = self
            .visitors
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.held == Held::Stream {
            t.streams = t.streams.saturating_sub(1);
        }
        for k in std::iter::once(self.key).chain(self.wide) {
            if let Some(open) = t.by_key.get_mut(&k) {
                let n = open.count(self.held);
                *n = n.saturating_sub(1);
                if *open == Open::default() {
                    t.by_key.remove(&k);
                }
            }
        }
    }
}

/// A stream that holds a [`VisitorSlot`] until it is dropped: when its visitor disconnects (the
/// next write fails), the server stops, or its lifetime ends (then the stream ends, and the
/// page's `EventSource` opens a new one).
struct HeldStream<S> {
    inner: S,
    end: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
    _slot: VisitorSlot,
}

impl<S: Stream + Unpin> Stream for HeldStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        if let Some(end) = &mut self.end
            && end.as_mut().poll(cx).is_ready()
        {
            return std::task::Poll::Ready(None);
        }
        std::pin::Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Where visitors' addresses come from, for the rate limit.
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

/// The visitor's address as the gate resolved it ([`ClientIp`]), handed to the handlers that
/// need it (the wallet service's budgets, the region hint) as a request extension. It lives for
/// the request: nothing stores or logs it.
#[derive(Clone, Copy, Debug)]
pub struct VisitorIp(pub IpAddr);

/// The API's gate: the rate limit, if any, then the visitor's caps. The wallet routes have a
/// rate limit of their own.
struct Gate {
    rate: Option<RateLimit>,
    wallet: Option<Arc<Explorer>>,
    visitors: Arc<Visitors>,
    client_ip: ClientIp,
}

/// The path of the live stream.
const EVENTS_PATH: &str = "/api/events";
/// `Retry-After` when a visitor holds its streams already: one usually closes within seconds
/// (a tab closed, a page left).
const STREAM_RETRY_SECS: &str = "5";
/// `Retry-After` when every visitor's streams together are at their cap.
const SERVER_STREAMS_RETRY_SECS: &str = "30";

/// A `status` answer with `message` and `Retry-After: retry_after`.
fn refused(status: StatusCode, message: &str, retry_after: &'static str) -> Response {
    let mut r = json_response(status, &json!({ "error": message }));
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static(retry_after));
    r
}

/// A 429 with `message` and `Retry-After: retry_after`.
fn too_many(message: &str, retry_after: &'static str) -> Response {
    refused(StatusCode::TOO_MANY_REQUESTS, message, retry_after)
}

async fn gate(State(g): State<Arc<Gate>>, mut req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip());
    // Counted by `bucket_key` (IPv6 per /64) and, for IPv6, by /48 as well; forwarded
    // addresses too.
    let ip = g.client_ip.resolve(peer, req.headers());
    req.extensions_mut().insert(VisitorIp(ip));
    // The wallet routes count against their own bucket (the design's 5 a second, bursts of 40).
    let on_wallet = req.uri().path().starts_with("/api/wallet/");
    let rate = if on_wallet {
        g.wallet
            .as_ref()
            .and_then(|ex| ex.wallet())
            .and_then(|w| w.rate.as_ref())
    } else {
        g.rate.as_ref()
    };
    if let Some(rate) = rate
        && !rate.allow(ip, Instant::now())
    {
        return too_many(&ExplorerError::TooMany.to_string(), "1");
    }
    if req.uri().path() == EVENTS_PATH {
        let slot = match g.visitors.take_stream(ip) {
            Ok(slot) => slot,
            Err(Full::Server) => {
                tracing::debug!("every live stream is taken");
                return refused(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "this explorer has as many live connections open as it serves: try again \
                     shortly",
                    SERVER_STREAMS_RETRY_SECS,
                );
            }
            Err(_) => {
                tracing::debug!("a visitor's live streams are at their cap");
                return too_many(
                    "too many live connections from your address: close another tab of the \
                     explorer, then try again",
                    STREAM_RETRY_SECS,
                );
            }
        };
        // The stream holds its slot for as long as it is open, not only while it starts, and
        // ends at its lifetime.
        let (parts, body) = next.run(req).await.into_parts();
        let body = axum::body::Body::from_stream(HeldStream {
            inner: body.into_data_stream(),
            end: g
                .visitors
                .caps
                .stream_lifetime
                .map(|d| Box::pin(tokio::time::sleep(d))),
            _slot: slot,
        });
        return Response::from_parts(parts, body);
    }
    let Ok(_slot) = g.visitors.take_request(ip) else {
        tracing::debug!("a visitor's open requests are at their cap");
        return too_many(
            "too many requests from your address at once: wait for them to finish",
            "1",
        );
    };
    next.run(req).await
}

/// The pages on other origins that may read `GET /api/stats` from a browser (CORS), for example
/// the project's website. Empty (the default): none, and no CORS header is sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteOrigins(Vec<HeaderValue>);

impl SiteOrigins {
    /// Origins as a browser sends them: `http://` or `https://`, a host, an optional port, and
    /// nothing after it (no path, not even `/`). `*` is refused: name the site.
    pub fn parse(origins: &[String]) -> std::result::Result<Self, String> {
        origins
            .iter()
            .map(|o| {
                let o = o.trim();
                let rest = o
                    .strip_prefix("https://")
                    .or_else(|| o.strip_prefix("http://"))
                    .ok_or_else(|| format!("CORS origin '{o}': must start with https:// or http://"))?;
                let ok = !rest.is_empty()
                    && rest.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b".-:[]".contains(&b)
                    });
                if !ok {
                    return Err(format!(
                        "CORS origin '{o}': only a lowercase host and an optional port, with no path \
                         (for example https://lataris.example)"
                    ));
                }
                HeaderValue::from_str(o).map_err(|e| format!("CORS origin '{o}': {e}"))
            })
            .collect::<std::result::Result<Vec<_>, _>>()
            .map(Self)
    }

    /// True when no origin is allowed.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The routes other origins may read: the live stats, and the region hint (the website's
/// language offer asks it from the website's origin).
const CORS_PATHS: [&str; 2] = [CORS_PATH, REGION_PATH];
const CORS_PATH: &str = "/api/stats";
/// The region hint's path.
pub const REGION_PATH: &str = "/api/region";

/// `Access-Control-Allow-Origin` on `/api/stats` and `/api/region` for an allowed origin, rate-limited answers
/// included (so a page can tell "too many requests" from a network failure), and `Vary: Origin`
/// on every `/api/stats` answer, so a cache never hands one origin's answer to another. The
/// route is a simple `GET`: no preflight, no credentials.
async fn cors(State(origins): State<Arc<SiteOrigins>>, req: Request, next: Next) -> Response {
    let stats = CORS_PATHS.contains(&req.uri().path());
    let allowed = req
        .headers()
        .get(header::ORIGIN)
        .filter(|o| stats && origins.0.contains(o))
        .cloned();
    let mut r = next.run(req).await;
    if stats {
        r.headers_mut()
            .append(header::VARY, HeaderValue::from_static("origin"));
    }
    if let Some(origin) = allowed {
        r.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    r
}

/// The explorer's routes. With `web_dir`, the built web app is served for every other path.
/// With `rate_limit`, API requests are limited per address (serve with connect info, as
/// `ltr-explorer` does, or every visitor shares one bucket). Each visitor's open requests and
/// streams are capped at the [`VisitorCaps`] defaults.
pub fn router(
    ex: Arc<Explorer>,
    web_dir: Option<PathBuf>,
    rate_limit: Option<RateLimit>,
) -> Router {
    router_with(
        ex,
        web_dir,
        rate_limit,
        SiteOrigins::default(),
        ClientIp::default(),
        VisitorCaps::default(),
    )
}

/// [`router`], with the origins whose pages may read `/api/stats` ([`SiteOrigins`]), where the
/// rate limit and the visitor caps take visitors' addresses from ([`ClientIp`]), and the caps
/// ([`VisitorCaps`]).
pub fn router_with(
    ex: Arc<Explorer>,
    web_dir: Option<PathBuf>,
    rate_limit: Option<RateLimit>,
    site_origins: SiteOrigins,
    client_ip: ClientIp,
    caps: VisitorCaps,
) -> Router {
    let api = Router::new()
        .route("/api/summary", get(summary))
        .route("/api/blocks", get(blocks))
        .route("/api/block/{id}", get(block))
        .route("/api/tx/{txid}", get(tx))
        .route("/api/stamp/{digest}", get(stamp))
        .route("/api/address/{address}", get(address))
        .route("/api/mempool", get(mempool))
        .route("/api/search", get(search))
        .route("/api/supply", get(supply))
        .route("/api/mining", get(mining))
        .route("/api/reorgs", get(reorgs))
        .route("/api/network", get(network))
        .route("/api/outputs", get(outputs))
        .route(EVENTS_PATH, get(events))
        .route("/api/health", get(health))
        .route(CORS_PATH, get(stats))
        .route(REGION_PATH, get(region));
    let api = if ex.wallet().is_some() {
        api.merge(crate::wallet::routes())
    } else {
        api
    };
    let api = api.with_state(Arc::clone(&ex));
    let api = api.layer(axum::middleware::from_fn_with_state(
        Arc::new(Gate {
            rate: rate_limit,
            wallet: Some(ex),
            visitors: Visitors::new(caps),
            client_ip,
        }),
        gate,
    ));
    // Outside the rate limit, so its refusals carry the header too.
    let api = if site_origins.is_empty() {
        api
    } else {
        api.layer(axum::middleware::from_fn_with_state(
            Arc::new(site_origins),
            cors,
        ))
    };
    let web_dir = web_dir.map(Arc::new);
    api.fallback(move |uri: Uri| {
        let dir = web_dir.clone();
        async move {
            if uri.path() == "/api" || uri.path().starts_with("/api/") {
                return error_response(&ExplorerError::NotFound("no such API route".into()));
            }
            match dir {
                Some(d) => web::serve(&d, &uri).await,
                None => error_response(&ExplorerError::NotFound(
                    "this explorer serves only /api/ (started without --web-dir)".into(),
                )),
            }
        }
    })
    .layer(axum::middleware::map_response(security_headers))
}

/// An error as `{"error": …}` with its status (and `Retry-After` when the explorer is busy).
pub fn error_response(e: &ExplorerError) -> Response {
    let status = match e {
        ExplorerError::Busy(m) => {
            tracing::debug!("node reads at their limit");
            return refused(StatusCode::SERVICE_UNAVAILABLE, m, BUSY_RETRY_SECS);
        }
        ExplorerError::NotFound(_) => StatusCode::NOT_FOUND,
        ExplorerError::BadRequest(_) => StatusCode::BAD_REQUEST,
        ExplorerError::Node(_) | ExplorerError::Rejected(_) => StatusCode::SERVICE_UNAVAILABLE,
        ExplorerError::TooMany => StatusCode::TOO_MANY_REQUESTS,
        ExplorerError::Db(_) | ExplorerError::Corrupt(_) => {
            tracing::error!(error = %e, "request failed");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    json_response(status, &json!({ "error": e.to_string() }))
}

fn json_response(status: StatusCode, v: &Value) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        v.to_string(),
    )
        .into_response()
}

/// `Retry-After` when every query slot stayed taken.
const BUSY_RETRY_SECS: &str = "2";

/// Run a blocking query and answer with its JSON, once one of the explorer's query slots is
/// free ([`Explorer::with_max_queries`]); if none frees up in time, 503 with `Retry-After`.
async fn answer<F>(ex: Arc<Explorer>, f: F) -> Response
where
    F: FnOnce(&Explorer) -> Result<Value> + Send + 'static,
{
    let slots = Arc::clone(&ex.queries);
    let Ok(Ok(permit)) = tokio::time::timeout(ex.query_wait, slots.acquire_owned()).await else {
        tracing::debug!("every query slot is taken");
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "the explorer is busy: try again in a moment",
            BUSY_RETRY_SECS,
        );
    };
    answer_now(ex, move |ex| {
        let _permit = permit;
        f(ex)
    })
    .await
}

/// Run a blocking query and answer with its JSON, without waiting for a query slot (only for
/// what is cheap and must answer while the explorer is busy: `/api/health`).
async fn answer_now<F>(ex: Arc<Explorer>, f: F) -> Response
where
    F: FnOnce(&Explorer) -> Result<Value> + Send + 'static,
{
    match tokio::task::spawn_blocking(move || f(&ex)).await {
        Ok(Ok(v)) => json_response(StatusCode::OK, &v),
        Ok(Err(e)) => error_response(&e),
        Err(e) => error_response(&ExplorerError::Db(format!("query task failed: {e}"))),
    }
}

fn param<T: std::str::FromStr>(q: &HashMap<String, String>, name: &str) -> Result<Option<T>> {
    q.get(name)
        .map(|v| {
            v.parse()
                .map_err(|_| ExplorerError::BadRequest(format!("bad {name}: {v}")))
        })
        .transpose()
}

async fn summary(State(ex): Ex) -> Response {
    answer(ex, Explorer::summary).await
}

async fn blocks(State(ex): Ex, Query(q): Params) -> Response {
    answer(ex, move |ex| {
        let before = param::<u32>(&q, "before")?;
        let limit = param::<u32>(&q, "limit")?.unwrap_or(20);
        ex.blocks(before, limit)
    })
    .await
}

async fn block(State(ex): Ex, Path(id): Path<String>, Query(q): Params) -> Response {
    answer(ex, move |ex| {
        ex.block(&id, param::<usize>(&q, "page")?.unwrap_or(0))
    })
    .await
}

async fn tx(State(ex): Ex, Path(txid): Path<String>) -> Response {
    answer(ex, move |ex| ex.tx(&txid)).await
}

async fn stamp(State(ex): Ex, Path(digest): Path<String>) -> Response {
    answer(ex, move |ex| ex.stamp(&digest)).await
}

/// A cursor of an address page (`<height>.<place in the block>`, as the answer's `older` and
/// `newer` give it).
fn cursor(q: &HashMap<String, String>, name: &str) -> Result<Option<(u32, u32)>> {
    q.get(name)
        .map(|v| {
            v.split_once('.')
                .and_then(|(h, p)| Some((h.parse().ok()?, p.parse().ok()?)))
                .ok_or_else(|| ExplorerError::BadRequest(format!("bad {name}: {v}")))
        })
        .transpose()
}

async fn address(State(ex): Ex, Path(addr): Path<String>, Query(q): Params) -> Response {
    answer(ex, move |ex| {
        let at = match (cursor(&q, "older")?, cursor(&q, "newer")?) {
            (None, None) => None,
            (Some((h, p)), None) => Some(AddrCursor::Older(h, p)),
            (None, Some((h, p))) => Some(AddrCursor::Newer(h, p)),
            (Some(_), Some(_)) => {
                return Err(ExplorerError::BadRequest(
                    "give older or newer, not both".into(),
                ));
            }
        };
        ex.address(&addr, at)
    })
    .await
}

async fn mempool(State(ex): Ex) -> Response {
    answer(ex, |ex| Ok(ex.mempool_json())).await
}

async fn search(State(ex): Ex, Query(q): Params) -> Response {
    answer(ex, move |ex| {
        ex.search(q.get("q").map_or("", String::as_str))
    })
    .await
}

async fn supply(State(ex): Ex) -> Response {
    answer(ex, Explorer::supply_json).await
}

async fn mining(State(ex): Ex, Query(q): Params) -> Response {
    answer(ex, move |ex| ex.mining_json(param::<u32>(&q, "window")?)).await
}

async fn network(State(ex): Ex, Query(q): Params) -> Response {
    answer(ex, move |ex| ex.network_json(param::<u32>(&q, "window")?)).await
}

async fn reorgs(State(ex): Ex, Query(q): Params) -> Response {
    answer(ex, move |ex| ex.reorgs_json(param::<usize>(&q, "limit")?)).await
}

async fn outputs(State(ex): Ex) -> Response {
    answer(ex, Explorer::outputs_json).await
}

async fn health(State(ex): Ex) -> Response {
    answer_now(ex, Explorer::health).await
}

/// `GET /api/region`: `{"language": "de"}` or `{"language": null}`. See [`crate::region`]: the
/// address is looked up in a local file and dropped; no log line, no storage.
async fn region(
    State(ex): Ex,
    axum::extract::Extension(who): axum::extract::Extension<VisitorIp>,
) -> Response {
    let language = ex.region().and_then(|r| r.language(who.0));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        json!({ "language": language }).to_string(),
    )
        .into_response()
}

async fn stats(State(ex): Ex) -> Response {
    answer(ex, Explorer::stats_json).await
}

fn sse_event(item: &std::result::Result<Event, BroadcastStreamRecvError>) -> SseEvent {
    match item {
        Ok(Event::Block { height, hash }) => SseEvent::default()
            .event("block")
            .data(json!({ "height": height, "hash": hash.to_string() }).to_string()),
        Ok(Event::Reorg { height }) => SseEvent::default()
            .event("reorg")
            .data(json!({ "height": height }).to_string()),
        Ok(Event::Mempool { count, vsize }) => SseEvent::default()
            .event("mempool")
            .data(json!({ "count": count, "vsize": vsize }).to_string()),
        // The client fell behind: it should re-read everything.
        Err(BroadcastStreamRecvError::Lagged(n)) => SseEvent::default()
            .event("lagged")
            .data(json!({ "missed": n }).to_string()),
    }
}

async fn events(
    State(ex): Ex,
) -> Sse<impl Stream<Item = std::result::Result<SseEvent, Infallible>>> {
    let stream = BroadcastStream::new(ex.subscribe()).map(|item| Ok(sse_event(&item)));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::{broadcast, watch};

    #[test]
    fn the_rate_table_forgets_the_least_recently_seen_address_first() {
        // When the table is full, a new address pushes out the one seen longest ago, never a
        // visitor still sending requests (the whole table used to be cleared).
        let rl = RateLimit::new(1, 1).with_max_tracked(3);
        let now = Instant::now();
        let [busy, quiet, other, newcomer] = [1, 2, 3, 4].map(|i| IpAddr::from([192, 0, 2, i]));
        assert!(rl.allow(busy, now));
        assert!(!rl.allow(busy, now), "busy's burst is used up");
        assert!(rl.allow(quiet, now) && rl.allow(other, now));
        assert!(
            !rl.allow(busy, now),
            "busy is seen again: now quiet is the least recent"
        );
        assert!(rl.allow(newcomer, now), "a new address: quiet is forgotten");
        assert_eq!(rl.tracked(), 3);
        assert!(
            !rl.allow(busy, now),
            "the busy address keeps its empty bucket"
        );
        assert!(
            rl.allow(quiet, now),
            "quiet was forgotten, so it starts again (other goes now)"
        );
        assert!(!rl.allow(newcomer, now), "the newcomer is remembered");
        assert_eq!(rl.tracked(), 3);
        // A flood of new addresses never pushes out a visitor that keeps sending requests.
        for i in 0..100u8 {
            assert!(!rl.allow(busy, now), "flooded at {i}");
            assert!(rl.allow(IpAddr::from([198, 51, 100, i]), now));
        }
        assert_eq!(rl.tracked(), 3);
    }

    #[test]
    fn visitor_slots_count_per_visitor_and_are_given_back() {
        let v = Visitors::new(VisitorCaps {
            requests: 2,
            streams: 1,
            ..VisitorCaps::default()
        });
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let same_64: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        let r1 = v.take_request(a).unwrap();
        let r2 = v.take_request(same_64).unwrap();
        assert_eq!(
            v.take_request(a).unwrap_err(),
            Full::Visitor,
            "the /64 holds its 2"
        );
        assert!(v.take_request(other).is_ok(), "another /64");
        let s1 = v.take_stream(a).unwrap();
        assert_eq!(
            v.take_stream(same_64).unwrap_err(),
            Full::Visitor,
            "one stream per /64"
        );
        assert_eq!(v.open(a), (2, 1));
        drop(r1);
        assert!(v.take_request(a).is_ok(), "a slot given back");
        drop((r2, s1));
        assert_eq!(v.open(a), (0, 0));
        assert_eq!(v.visitors(), 0, "nothing open: no entry left");
        // 0: no cap.
        let open = Visitors::new(VisitorCaps {
            requests: 0,
            streams: 0,
            streams_per_48: 0,
            total_streams: 0,
            stream_lifetime: None,
        });
        let held: Vec<_> = (0..100).map(|_| open.take_stream(a).unwrap()).collect();
        assert_eq!(open.open(a), (0, 100));
        drop(held);
    }

    /// The gate in front of a request that waits for `release`, one that answers at once, and
    /// a live stream that ticks every 50 ms, served as `ltr-explorer` serves (connect info,
    /// no per-address connection cap).
    async fn gated(
        caps: VisitorCaps,
        client_ip: ClientIp,
        release: watch::Receiver<bool>,
    ) -> (SocketAddr, Arc<Visitors>) {
        let visitors = Visitors::new(caps);
        let g = Arc::new(Gate {
            rate: None,
            wallet: None,
            visitors: Arc::clone(&visitors),
            client_ip,
        });
        let (ticks, _) = broadcast::channel::<()>(16);
        {
            let ticks = ticks.clone();
            tokio::spawn(async move {
                loop {
                    let _ = ticks.send(());
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
        let app = Router::new()
            .route(
                "/api/slow",
                get(move || {
                    let mut release = release.clone();
                    async move {
                        let _ = release.wait_for(|r| *r).await;
                        "done"
                    }
                }),
            )
            .route("/api/fast", get(|| async { "fast" }))
            .route(
                EVENTS_PATH,
                get(move || {
                    let rx = ticks.subscribe();
                    async move {
                        Sse::new(
                            BroadcastStream::new(rx)
                                .map(|_| Ok::<_, Infallible>(SseEvent::default().data("tick"))),
                        )
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(g, gate));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = crate::serve::ConnLimits {
            per_address: 0,
            ..crate::serve::ConnLimits::default()
        };
        tokio::spawn(crate::serve::serve(
            listener,
            app,
            limits,
            std::future::pending(),
        ));
        (addr, visitors)
    }

    /// A connection from `from` (any 127.0.0.x works on Linux) with `GET path` sent, and
    /// `forwarded` as `X-Forwarded-For` when given.
    async fn send(from: [u8; 4], to: SocketAddr, path: &str, forwarded: Option<&str>) -> TcpStream {
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        sock.bind(SocketAddr::from((from, 0))).unwrap();
        let mut s = sock.connect(to).await.unwrap();
        let fwd = forwarded.map_or(String::new(), |f| format!("X-Forwarded-For: {f}\r\n"));
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{fwd}\r\n").as_bytes())
            .await
            .unwrap();
        s
    }

    /// The status and the lower-cased head of the answer on `s` (the body may still be coming).
    async fn head(s: &mut TcpStream) -> (u16, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tokio::time::timeout(Duration::from_secs(10), s.read(&mut chunk))
                .await
                .expect("an answer")
                .unwrap();
            assert!(
                n > 0,
                "closed before an answer: {}",
                String::from_utf8_lossy(&buf)
            );
            buf.extend_from_slice(&chunk[..n]);
        }
        let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
        let status = text.get(9..12).and_then(|c| c.parse().ok()).unwrap_or(0);
        (status, text)
    }

    async fn status(
        from: [u8; 4],
        to: SocketAddr,
        path: &str,
        forwarded: Option<&str>,
    ) -> (u16, String) {
        head(&mut send(from, to, path, forwarded).await).await
    }

    /// Wait until `ip`'s visitor holds `want` open.
    async fn until_open(v: &Visitors, ip: [u8; 4], want: (usize, usize)) {
        let ip = IpAddr::from(ip);
        let start = Instant::now();
        while v.open(ip) != want {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{ip} holds {:?}, not {want:?}",
                v.open(ip)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn each_visitor_holds_at_most_its_open_requests_and_streams() {
        let (release_tx, release) = watch::channel(false);
        let (addr, visitors) = gated(VisitorCaps::default(), ClientIp::default(), release).await;
        let (one, two) = ([127, 0, 0, 1], [127, 0, 0, 2]);

        // 16 requests being answered at once, then a 17th is refused with Retry-After: 1.
        let mut held = Vec::new();
        for _ in 0..DEFAULT_REQUESTS_PER_VISITOR {
            held.push(send(one, addr, "/api/slow", None).await);
        }
        until_open(&visitors, one, (DEFAULT_REQUESTS_PER_VISITOR, 0)).await;
        let (st, h) = status(one, addr, "/api/fast", None).await;
        assert_eq!(st, 429, "{h}");
        assert!(h.contains("\r\nretry-after: 1\r\n"), "{h}");
        assert_eq!(
            status(two, addr, "/api/fast", None).await.0,
            200,
            "another visitor"
        );
        // Once they are answered, their slots are free again.
        release_tx.send(true).unwrap();
        for s in &mut held {
            assert_eq!(head(s).await.0, 200);
        }
        until_open(&visitors, one, (0, 0)).await;
        assert_eq!(status(one, addr, "/api/fast", None).await.0, 200);

        // 4 live streams, then a 5th is refused with Retry-After: 5; another visitor's is not.
        let mut streams = Vec::new();
        for _ in 0..DEFAULT_STREAMS_PER_VISITOR {
            let mut s = send(one, addr, EVENTS_PATH, None).await;
            assert_eq!(head(&mut s).await.0, 200);
            streams.push(s);
        }
        let (st, h) = status(one, addr, EVENTS_PATH, None).await;
        assert_eq!(st, 429, "{h}");
        assert!(h.contains("\r\nretry-after: 5\r\n"), "{h}");
        let mut theirs = send(two, addr, EVENTS_PATH, None).await;
        assert_eq!(head(&mut theirs).await.0, 200, "another visitor's stream");
        // Streams do not use up requests, and a stream holds its slot while it is open.
        assert_eq!(status(one, addr, "/api/fast", None).await.0, 200);
        until_open(&visitors, one, (0, DEFAULT_STREAMS_PER_VISITOR)).await;
        // A visitor that goes away gives its stream back (at the next tick the write fails).
        drop(streams.pop());
        until_open(&visitors, one, (0, DEFAULT_STREAMS_PER_VISITOR - 1)).await;
        let mut again = send(one, addr, EVENTS_PATH, None).await;
        assert_eq!(
            head(&mut again).await.0,
            200,
            "a slot freed when a stream ends"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn behind_a_trusted_proxy_each_forwarded_visitor_has_its_own_caps_per_64() {
        let (_release_tx, release) = watch::channel(false);
        let proxy = [127, 0, 0, 1];
        let client_ip = ClientIp {
            header: Some("x-forwarded-for".into()),
            trusted: vec![IpAddr::from(proxy)],
        };
        let caps = VisitorCaps {
            requests: 1,
            streams: 1,
            ..VisitorCaps::default()
        };
        let (addr, visitors) = gated(caps, client_ip, release).await;
        let a = "2001:db8:1:2::1";
        let mut held = send(proxy, addr, EVENTS_PATH, Some(a)).await;
        assert_eq!(head(&mut held).await.0, 200);
        assert_eq!(
            visitors.open(a.parse().unwrap()),
            (0, 1),
            "counted as the forwarded visitor"
        );
        assert_eq!(
            status(proxy, addr, EVENTS_PATH, Some("2001:db8:1:2:ffff::9"))
                .await
                .0,
            429,
            "the same /64 shares the cap"
        );
        let mut other = send(proxy, addr, EVENTS_PATH, Some("2001:db8:1:3::1")).await;
        assert_eq!(head(&mut other).await.0, 200, "another /64");
        let mut b = send(proxy, addr, EVENTS_PATH, Some("198.51.100.4")).await;
        assert_eq!(
            head(&mut b).await.0,
            200,
            "another visitor through the same proxy"
        );
        // Not from the trusted proxy: the header is ignored, and the connection's own address
        // counts.
        let mut direct = send([127, 0, 0, 2], addr, EVENTS_PATH, Some(a)).await;
        assert_eq!(head(&mut direct).await.0, 200);
        assert_eq!(visitors.open(IpAddr::from([127, 0, 0, 2])), (0, 1));
        // Requests: one at a time per forwarded visitor.
        let _slow = send(proxy, addr, "/api/slow", Some("198.51.100.4")).await;
        until_open(&visitors, [198, 51, 100, 4], (1, 1)).await;
        assert_eq!(
            status(proxy, addr, "/api/fast", Some("198.51.100.4"))
                .await
                .0,
            429
        );
        assert_eq!(
            status(proxy, addr, "/api/fast", Some("198.51.100.5"))
                .await
                .0,
            200
        );
    }

    #[test]
    fn the_rate_limit_allows_a_burst_then_refills_per_address() {
        // Review finding R-16.
        let rl = RateLimit::new(2, 3);
        let (a, b) = (IpAddr::from([1, 2, 3, 4]), IpAddr::from([5, 6, 7, 8]));
        let t = Instant::now();
        assert!((0..3).all(|_| rl.allow(a, t)), "a burst of 3");
        assert!(!rl.allow(a, t), "then refused");
        assert!(rl.allow(b, t), "another address has its own bucket");
        assert!(
            !rl.allow(a, t + Duration::from_millis(400)),
            "0.8 of a request is not enough"
        );
        assert!(
            rl.allow(a, t + Duration::from_millis(500)),
            "one request back after 0.5 s"
        );
        assert!(!rl.allow(a, t + Duration::from_millis(500)));
        let later = t + Duration::from_secs(60);
        assert!(
            (0..3).all(|_| rl.allow(a, later)),
            "never more than the burst"
        );
        assert!(!rl.allow(a, later));
    }

    #[test]
    fn a_forwarded_address_counts_only_from_a_trusted_proxy() {
        let fwd = |v: &'static str| {
            let mut h = HeaderMap::new();
            h.append("x-forwarded-for", HeaderValue::from_static(v));
            h
        };
        let h = fwd("203.0.113.9, 198.51.100.4");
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
            ip.resolve("::ffff:127.0.0.1".parse().unwrap(), &h),
            "198.51.100.4".parse::<IpAddr>().unwrap(),
            "the proxy as an IPv4-mapped address is the proxy"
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
        assert_eq!(
            ip.resolve(proxy, &fwd("203.0.113.9, unknown")),
            proxy,
            "a last entry that is no address: the proxy's, never an earlier entry"
        );

        // The limit counts the forwarded address by its bucket: IPv6 per /64.
        let rl = RateLimit::new(1, 1);
        let t = Instant::now();
        assert!(rl.allow(ip.resolve(proxy, &fwd("2001:db8:1:2::1")), t));
        assert!(
            !rl.allow(ip.resolve(proxy, &fwd("2001:db8:1:2:ffff::9")), t),
            "the same /64 shares a bucket"
        );
        assert!(
            rl.allow(ip.resolve(proxy, &fwd("2001:db8:1:3::1")), t),
            "another /64 has its own"
        );
        assert!(
            rl.allow(none.resolve(proxy, &fwd("2001:db8:1:4::1")), t),
            "without the header configured: the proxy's own bucket"
        );
        assert!(
            !rl.allow(none.resolve(proxy, &fwd("2001:db8:1:5::1")), t),
            "which every visitor then shares"
        );
    }

    #[test]
    fn site_origins_are_bare_origins() {
        let ok = |o: &str| SiteOrigins::parse(&[o.to_owned()]).is_ok();
        assert!(SiteOrigins::parse(&[]).unwrap().is_empty());
        assert!(ok("https://lataris.example"));
        assert!(ok("http://127.0.0.1:5173"));
        assert!(ok("http://[::1]:8080"));
        for bad in [
            "*",
            "lataris.example",
            "ftp://lataris.example",
            "https://",
            "https://lataris.example/",
            "https://lataris.example/stats",
            "https://Lataris.example",
            "https://a.example, https://b.example",
            "https://a.example?x",
        ] {
            assert!(!ok(bad), "{bad} accepted");
        }
    }

    #[test]
    fn the_64s_of_one_48_share_a_wider_bucket() {
        // Review finding L24: each /64 had a bucket of its own, so one /48 (65 536 /64s) had
        // as many full buckets. Its /64s now also share a /48 bucket four times as large.
        let rl = RateLimit::new(1, 2);
        let t = Instant::now();
        let in_48 = |n: u16| IpAddr::from(Ipv6Addr::new(0x2001, 0xdb8, 5, n, 0, 0, 0, 1));
        for n in 0..4 {
            assert!(rl.allow(in_48(n), t) && rl.allow(in_48(n), t), "/64 {n}");
        }
        assert!(
            !rl.allow(in_48(9), t),
            "a fresh /64 of a /48 that used its 8 requests"
        );
        assert!(
            rl.allow(
                IpAddr::from(Ipv6Addr::new(0x2001, 0xdb8, 6, 0, 0, 0, 0, 1)),
                t
            ),
            "another /48"
        );
        // The /48 refills at four times the /64's rate: one request every 250 ms.
        assert!(rl.allow(in_48(9), t + Duration::from_millis(250)));
        assert!(!rl.allow(in_48(10), t + Duration::from_millis(250)));
        // A refusal by the /48 charges neither bucket: /64 9 still holds one request.
        assert!(rl.allow(in_48(9), t + Duration::from_millis(500)));
        assert!(
            !rl.allow(in_48(9), t + Duration::from_millis(750)),
            "/64 9 used its 2"
        );
        // IPv4 has no wider bucket.
        let v4 = IpAddr::from([192, 0, 2, 7]);
        assert!(rl.allow(v4, t) && rl.allow(v4, t) && !rl.allow(v4, t));
    }

    #[test]
    fn live_streams_count_per_48_and_in_total() {
        // Review finding M9: 128 /64s holding four streams each filled all 512 connections.
        let v = Visitors::new(VisitorCaps {
            streams: 2,
            streams_per_48: 5,
            total_streams: 8,
            ..VisitorCaps::default()
        });
        let in_48 = |n: u16| IpAddr::from(Ipv6Addr::new(0x2001, 0xdb8, 5, n, 0, 0, 0, 1));
        let mut held = Vec::new();
        for n in 0..3 {
            for _ in 0..2 {
                if held.len() < 5 {
                    held.push(v.take_stream(in_48(n)).unwrap());
                }
            }
        }
        assert_eq!(v.take_stream(in_48(2)).unwrap_err(), Full::Network);
        assert_eq!(
            v.take_stream(in_48(7)).unwrap_err(),
            Full::Network,
            "any /64 of it"
        );
        assert!(v.take_request(in_48(7)).is_ok(), "requests are not streams");
        for n in 0..3u8 {
            held.push(v.take_stream(IpAddr::from([198, 51, 100, n])).unwrap());
        }
        assert_eq!(v.streams(), 8);
        assert_eq!(
            v.take_stream(IpAddr::from([203, 0, 113, 1])).unwrap_err(),
            Full::Server,
            "every stream is taken"
        );
        drop(held.pop());
        assert!(v.take_stream(IpAddr::from([203, 0, 113, 1])).is_ok());
        drop(held.swap_remove(0));
        assert!(v.take_stream(in_48(9)).is_ok(), "the /48 gave one back");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_streams_end_at_their_lifetime_and_have_a_cap_in_total() {
        // Review finding M9: a stream never ended, and nothing bounded everyone's streams
        // together below the connection cap.
        let (_release_tx, release) = watch::channel(false);
        let caps = VisitorCaps {
            total_streams: 2,
            stream_lifetime: Some(Duration::from_millis(700)),
            ..VisitorCaps::default()
        };
        let (addr, visitors) = gated(caps, ClientIp::default(), release).await;
        let mut a = send([127, 0, 0, 1], addr, EVENTS_PATH, None).await;
        assert_eq!(head(&mut a).await.0, 200);
        let mut b = send([127, 0, 0, 2], addr, EVENTS_PATH, None).await;
        assert_eq!(head(&mut b).await.0, 200);
        let (st, h) = status([127, 0, 0, 3], addr, EVENTS_PATH, None).await;
        assert_eq!(st, 503, "{h}");
        assert!(h.contains("\r\nretry-after: 30\r\n"), "{h}");
        // Each stream ends at its lifetime (the chunked body's last chunk), and its slot is
        // given back.
        let start = Instant::now();
        let mut rest = Vec::new();
        let mut chunk = [0u8; 1024];
        while !rest.windows(5).any(|w| w == b"0\r\n\r\n") {
            let n = tokio::time::timeout(Duration::from_secs(10), a.read(&mut chunk))
                .await
                .expect("the stream ends")
                .unwrap();
            assert!(n > 0, "closed before the stream's end");
            rest.extend_from_slice(&chunk[..n]);
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        let start = Instant::now();
        while visitors.streams() > 1 {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "slot not given back"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut c = send([127, 0, 0, 3], addr, EVENTS_PATH, None).await;
        assert_eq!(head(&mut c).await.0, 200, "a slot freed when a stream ends");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queries_wait_for_a_free_slot_then_are_answered_503() {
        // Review finding M11: nothing bounded how many queries ran at once (each on a blocking
        // thread, reading the index or asking the node).
        let dir = tempfile::tempdir().unwrap();
        let p = ltr_consensus::params(ltr_primitives::Network::Regtest);
        let index = crate::index::Index::open(&dir.path().join("i.redb"), p).unwrap();
        let client = ltr_rpc::client::Client::with_user(
            "http://127.0.0.1:9/",
            "u",
            "p",
            Duration::from_secs(1),
        );
        let ex = Arc::new(
            Explorer::new(p, index, crate::node::NodeClient::new(client))
                .with_node_utxo_check(None)
                .with_max_queries(1, Duration::from_millis(200)),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(crate::serve::serve(
            listener,
            router(Arc::clone(&ex), None, None),
            crate::serve::ConnLimits::default(),
            std::future::pending(),
        ));
        let one = [127, 0, 0, 1];
        assert_eq!(status(one, addr, "/api/blocks", None).await.0, 200);
        let held = Arc::clone(&ex.queries).try_acquire_owned().unwrap();
        let (st, h) = status(one, addr, "/api/blocks", None).await;
        assert_eq!(st, 503, "{h}");
        assert!(h.contains("\r\nretry-after: 2\r\n"), "{h}");
        assert_eq!(
            status(one, addr, "/api/health", None).await.0,
            200,
            "health is never held up"
        );
        drop(held);
        assert_eq!(status(one, addr, "/api/blocks", None).await.0, 200);
    }

    #[test]
    fn ipv6_addresses_share_a_bucket_per_64() {
        // Review finding R-16: a host cannot get a fresh bucket by moving within its /64.
        let rl = RateLimit::new(1, 2);
        let t = Instant::now();
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let same: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert!(rl.allow(a, t) && rl.allow(same, t));
        assert!(!rl.allow(same, t), "the /64's burst is used up");
        assert!(rl.allow(other, t), "another /64");
        // An IPv4-mapped address counts as the IPv4 address.
        let v4 = IpAddr::from([192, 0, 2, 1]);
        let mapped: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
        assert!(rl.allow(v4, t) && rl.allow(mapped, t));
        assert!(!rl.allow(v4, t));
    }
}
