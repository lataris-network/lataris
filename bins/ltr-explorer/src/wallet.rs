//! The wallet service (`/api/wallet/v1/…`, `docs/EXPLORER.md`, "The wallet service"): what a
//! browser wallet needs from the chain, and nothing it could use to move coins. Behind
//! `--wallet-api`.
//!
//! - `GET tip`: network, genesis, height, hash and whether the index has caught up.
//! - `POST history`: for a batch of address index keys, the confirmed transactions after a
//!   height, the mempool transactions, and whether the wallet's anchors are still on the chain.
//! - `POST txs`: raw transactions by txid.
//! - `GET fees`: fee rates, with the node's least relay rate as the floor.
//! - `POST broadcast`: submit a transaction ([`crate::broadcast`]).
//!
//! Every answer comes from one index read transaction and one mempool view, with
//! `Cache-Control: no-store`; keys travel in POST bodies only, never in a URL. Nothing here logs
//! a key, a txid or an address, and nothing remembers one: the only state kept per visitor is
//! counters in memory ([`Allowance`], [`crate::api::RateLimit`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ltr_primitives::encode::Encode;
use ltr_primitives::{BlockHash, Transaction, Txid};
use serde_json::{Value, json};

use crate::api::{Prefix, RateLimit, VisitorIp, WIDE_FACTOR, bucket_key, wide_key};
use crate::broadcast::{BroadcastError, Broadcaster};
use crate::index::AddrKey;
use crate::{Explorer, ExplorerError};

/// The routes' prefix.
pub const PREFIX: &str = "/api/wallet/v1";

/// The limits of the wallet service. [`Default`] is the design's numbers; tests lower them.
#[derive(Clone, Debug)]
pub struct WalletConfig {
    /// Requests a second per visitor (IPv4 address or IPv6 /64) on the wallet routes.
    pub rate_per_second: u32,
    /// Requests one visitor may make at once before that rate applies.
    pub rate_burst: u32,
    /// Keys in one `history` request, at most.
    pub max_keys: usize,
    /// Reorg anchors in one `history` request, at most.
    pub max_anchors: usize,
    /// Entries in one `history` answer, at most (`next` says where the rest starts).
    pub max_entries: usize,
    /// Txids in one `txs` request, at most.
    pub max_txids: usize,
    /// Characters of transaction hex in one `txs` answer, at most; then `truncated`.
    pub response_cap: usize,
    /// Characters of transaction hex one visitor may be sent in [`WalletConfig::byte_window`].
    pub byte_budget: u64,
    /// The window of [`WalletConfig::byte_budget`].
    pub byte_window: Duration,
    /// Keys one visitor may ask about in [`WalletConfig::key_window`]: a restore's gap window
    /// fits, enumerating addresses does not.
    pub key_budget: u64,
    /// The window of [`WalletConfig::key_budget`].
    pub key_window: Duration,
    /// Reads of blocks from the node in flight at once, for every visitor together.
    pub node_reads: usize,
    /// How long a request waits for one of them before it is answered 503.
    pub node_wait: Duration,
    /// Broadcasts one visitor may make in a burst.
    pub broadcast_burst: u64,
    /// One broadcast token comes back this often.
    pub broadcast_every: Duration,
    /// A broadcast transaction's size in bytes, at most.
    pub max_tx_bytes: usize,
    /// How long the fee answer is kept.
    pub fee_cache: Duration,
}

impl Default for WalletConfig {
    fn default() -> Self {
        Self {
            rate_per_second: 5,
            rate_burst: 40,
            max_keys: 200,
            max_anchors: 50,
            max_entries: 1_000,
            max_txids: 50,
            response_cap: 2 << 20,
            byte_budget: 8 << 20,
            byte_window: Duration::from_mins(1),
            key_budget: 20_000,
            key_window: Duration::from_mins(10),
            node_reads: 4,
            node_wait: Duration::from_secs(2),
            broadcast_burst: 3,
            broadcast_every: Duration::from_secs(10),
            max_tx_bytes: 1 << 20,
            fee_cache: Duration::from_secs(30),
        }
    }
}

/// A budget per visitor that refills continuously: `cap` units per `window`, spent in whole
/// units. Visitors are counted like the rate limit's: an IPv4 address or IPv6 /64
/// ([`bucket_key`]), and an IPv6 /48 as a whole as well ([`wide_key`]), whose budget is
/// [`WIDE_FACTOR`] times larger and refills as many times faster; a unit is spent from both (one
/// /48 holds 65,536 /64s, which would otherwise get a budget each). A visitor not seen for a
/// window is the same as one never seen, and the table forgets the oldest when it is full.
pub struct Allowance {
    cap: u64,
    window_ms: u64,
    max_tracked: usize,
    table: Mutex<HashMap<Prefix, (u128, Instant)>>,
}

/// Visitors an [`Allowance`] remembers at most.
const MAX_TRACKED: usize = 50_000;

impl Allowance {
    /// `cap` units, all back after `window`.
    pub fn new(cap: u64, window: Duration) -> Self {
        Self {
            cap: cap.max(1),
            window_ms: u64::try_from(window.as_millis()).unwrap_or(u64::MAX).max(1),
            max_tracked: MAX_TRACKED,
            table: Mutex::new(HashMap::new()),
        }
    }

    /// The units a visitor's bucket of `cap` units has, scaled by the window in milliseconds
    /// (exact: no rounding loses a fraction of a refill).
    fn tokens(&self, cap: u128, at: Option<&(u128, Instant)>, now: Instant) -> u128 {
        let full = cap * u128::from(self.window_ms);
        match at {
            None => full,
            Some((t, last)) => {
                let ms = now.saturating_duration_since(*last).as_millis();
                t.saturating_add(ms.saturating_mul(cap)).min(full)
            }
        }
    }

    /// The buckets `ip` is counted in, each with its cap: its own, and its /48's (IPv6).
    fn buckets(&self, ip: IpAddr) -> impl Iterator<Item = (Prefix, u128)> {
        let cap = u128::from(self.cap);
        [
            Some((bucket_key(ip), cap)),
            wide_key(ip).map(|k| (k, cap * u128::from(WIDE_FACTOR))),
        ]
        .into_iter()
        .flatten()
    }

    /// Whole units `ip` has now: the fewest of its buckets'.
    pub fn available(&self, ip: IpAddr, now: Instant) -> u64 {
        let t = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        let left = self
            .buckets(ip)
            .map(|(key, cap)| self.tokens(cap, t.get(&key), now) / u128::from(self.window_ms))
            .min()
            .unwrap_or(0);
        u64::try_from(left).unwrap_or(u64::MAX)
    }

    /// Spend `n` units of `ip`'s, from each of its buckets, or say after how many seconds (at
    /// least 1) they are back (then nothing is spent).
    pub fn try_take(&self, ip: IpAddr, n: u64, now: Instant) -> Result<(), u64> {
        let cost = u128::from(n).saturating_mul(u128::from(self.window_ms));
        let mut t = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        let have: Vec<(Prefix, u128)> = self
            .buckets(ip)
            .map(|(key, cap)| (key, self.tokens(cap, t.get(&key), now)))
            .collect();
        let wait_ms = self
            .buckets(ip)
            .zip(&have)
            .filter(|(_, (_, h))| *h < cost)
            .map(|((_, cap), (_, h))| (cost - h).div_ceil(cap))
            .max();
        if let Some(missing_ms) = wait_ms {
            return Err(u64::try_from(missing_ms.div_ceil(1000))
                .unwrap_or(u64::MAX)
                .max(1));
        }
        let new = have.iter().filter(|(k, _)| !t.contains_key(k)).count();
        if new > 0 && t.len() + new > self.max_tracked {
            let mut by_age: Vec<(Instant, Prefix)> = t
                .iter()
                .filter(|(k, _)| !have.iter().any(|(h, _)| h == *k))
                .map(|(k, v)| (v.1, *k))
                .collect();
            by_age.sort_unstable();
            for (_, k) in by_age.into_iter().take(self.max_tracked / 10 + new) {
                t.remove(&k);
            }
        }
        for (key, h) in have {
            t.insert(key, (h - cost, now));
        }
        Ok(())
    }

    /// Visitors remembered now.
    pub fn tracked(&self) -> usize {
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// At most `n` reads of blocks from the node in flight, for everyone together. Blocking: the
/// readers are on blocking threads.
struct NodeGate {
    free: Mutex<usize>,
    freed: Condvar,
    wait: Duration,
}

struct NodePermit<'a>(&'a NodeGate);

impl NodeGate {
    fn acquire(&self) -> Option<NodePermit<'_>> {
        let deadline = Instant::now() + self.wait;
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        while *free == 0 {
            let left = deadline.checked_duration_since(Instant::now())?;
            let (g, timeout) = self
                .freed
                .wait_timeout(free, left)
                .unwrap_or_else(PoisonError::into_inner);
            free = g;
            if timeout.timed_out() && *free == 0 {
                return None;
            }
        }
        *free -= 1;
        Some(NodePermit(self))
    }
}

impl Drop for NodePermit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.0.freed.notify_one();
    }
}

/// The wallet service's state, shared by its handlers ([`Explorer::with_wallet_api`]).
pub struct WalletService {
    cfg: WalletConfig,
    pub(crate) rate: Option<RateLimit>,
    keys: Allowance,
    bytes: Allowance,
    broadcasts: Allowance,
    gate: NodeGate,
    fees: Mutex<Option<(Instant, Value)>>,
    broadcaster: Option<Broadcaster>,
}

impl WalletService {
    /// The service with `cfg`'s limits; `broadcaster` is the node credential of role `wallet`
    /// (none: broadcasting is answered 503).
    pub fn new(cfg: WalletConfig, broadcaster: Option<Broadcaster>) -> Self {
        Self {
            rate: (cfg.rate_per_second > 0)
                .then(|| RateLimit::new(cfg.rate_per_second, cfg.rate_burst)),
            keys: Allowance::new(cfg.key_budget, cfg.key_window),
            bytes: Allowance::new(cfg.byte_budget, cfg.byte_window),
            // `burst` tokens, one back every `broadcast_every`.
            broadcasts: Allowance::new(
                cfg.broadcast_burst,
                cfg.broadcast_every
                    .saturating_mul(u32::try_from(cfg.broadcast_burst).unwrap_or(u32::MAX)),
            ),
            gate: NodeGate {
                free: Mutex::new(cfg.node_reads),
                freed: Condvar::new(),
                wait: cfg.node_wait,
            },
            fees: Mutex::new(None),
            broadcaster,
            cfg,
        }
    }
}

/// What a wallet route answers when it cannot give an answer: `{"error", "code"}` with a status,
/// and `Retry-After` when waiting helps. `code` is a short word a program can switch on.
#[derive(Debug)]
pub struct WalletError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retry_after: Option<u64>,
    node_code: Option<i64>,
}

impl WalletError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after: None,
            node_code: None,
        }
    }

    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    fn limited(code: &'static str, message: &str, retry_after: u64) -> Self {
        let mut e = Self::new(StatusCode::TOO_MANY_REQUESTS, code, message);
        e.retry_after = Some(retry_after);
        e
    }

    fn busy(message: &str) -> Self {
        let mut e = Self::new(StatusCode::SERVICE_UNAVAILABLE, "busy", message);
        e.retry_after = Some(2);
        e
    }

    fn unavailable(message: &str) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message)
    }
}

impl From<ExplorerError> for WalletError {
    fn from(e: ExplorerError) -> Self {
        match e {
            ExplorerError::BadRequest(m) => Self::bad(m),
            ExplorerError::NotFound(m) => Self::new(StatusCode::NOT_FOUND, "not_found", m),
            ExplorerError::TooMany => Self::limited("rate_limited", "slow down", 1),
            ExplorerError::Node(_) | ExplorerError::Rejected(_) => {
                Self::unavailable("the node did not answer")
            }
            ExplorerError::Db(_) | ExplorerError::Corrupt(_) => {
                tracing::error!("wallet service: the index failed");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "internal error",
                )
            }
        }
    }
}

impl IntoResponse for WalletError {
    fn into_response(self) -> Response {
        let body = json!({
            "error": self.message, "code": self.code, "node_code": self.node_code,
        });
        let mut r = reply(self.status, &body);
        if let Some(s) = self.retry_after
            && let Ok(v) = HeaderValue::from_str(&s.to_string())
        {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
        r
    }
}

/// A JSON answer that no cache may keep.
fn reply(status: StatusCode, v: &Value) -> Response {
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

type Answer = Result<Value, WalletError>;

/// Run `f` on a blocking thread once one of the explorer's query slots is free.
async fn run<F>(ex: Arc<Explorer>, f: F) -> Response
where
    F: FnOnce(&Explorer, &WalletService) -> Answer + Send + 'static,
{
    let slots = Arc::clone(&ex.queries);
    let Ok(Ok(permit)) = tokio::time::timeout(ex.query_wait, slots.acquire_owned()).await else {
        return WalletError::busy("the service is busy: try again in a moment").into_response();
    };
    let done = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        match ex.wallet() {
            Some(w) => f(&ex, w),
            None => Err(WalletError::unavailable("the wallet service is off")),
        }
    })
    .await;
    match done {
        Ok(Ok(v)) => reply(StatusCode::OK, &v),
        Ok(Err(e)) => e.into_response(),
        Err(_) => WalletError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
        .into_response(),
    }
}

/// The routes, to merge into the explorer's router when the service is on.
pub fn routes() -> Router<Arc<Explorer>> {
    // Bodies: 200 keys of 64 characters, 50 anchors; 50 txids; a transaction of 1 MiB in hex.
    Router::new()
        .route(&format!("{PREFIX}/tip"), get(tip))
        .route(
            &format!("{PREFIX}/history"),
            post(history).layer(DefaultBodyLimit::max(64 << 10)),
        )
        .route(
            &format!("{PREFIX}/txs"),
            post(txs).layer(DefaultBodyLimit::max(16 << 10)),
        )
        .route(&format!("{PREFIX}/fees"), get(fees))
        .route(
            &format!("{PREFIX}/broadcast"),
            post(broadcast).layer(DefaultBodyLimit::max((2 << 20) + (4 << 10))),
        )
}

fn object(body: &Bytes) -> Result<serde_json::Map<String, Value>, WalletError> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(WalletError::bad("the body must be a JSON object")),
    }
}

fn number_u32(v: &Value, what: &str) -> Result<u32, WalletError> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| WalletError::bad(format!("{what} must be a number")))
}

fn strings<'a>(
    m: &'a serde_json::Map<String, Value>,
    name: &str,
    max: usize,
    too_many: &'static str,
) -> Result<Vec<&'a str>, WalletError> {
    let list = m
        .get(name)
        .and_then(Value::as_array)
        .ok_or_else(|| WalletError::bad(format!("{name} must be a list")))?;
    if list.is_empty() {
        return Err(WalletError::bad(format!("{name} is empty")));
    }
    if list.len() > max {
        let mut e = WalletError::bad(format!("at most {max} {name} in one request"));
        e.code = too_many;
        return Err(e);
    }
    list.iter()
        .map(|v| {
            v.as_str()
                .ok_or_else(|| WalletError::bad(format!("{name} must hold strings")))
        })
        .collect()
}

async fn tip(State(ex): State<Arc<Explorer>>) -> Response {
    run(ex, |ex, _| {
        let snap = ex.index.snapshot()?;
        let (height, hash) = snap
            .tip()?
            .ok_or_else(|| WalletError::unavailable("the index has no blocks yet"))?;
        Ok(json!({
            "network": ex.network().name(),
            "genesis": ex.params.genesis_hash.to_string(),
            "height": height,
            "hash": hash.to_string(),
            "caught_up": ex.is_synced(),
        }))
    })
    .await
}

/// The `{height, hash}` anchors of a history request.
fn anchors(
    m: &serde_json::Map<String, Value>,
    max: usize,
) -> Result<Vec<(u32, BlockHash)>, WalletError> {
    let Some(v) = m.get("anchors").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let list = v
        .as_array()
        .ok_or_else(|| WalletError::bad("anchors must be a list"))?;
    if list.len() > max {
        return Err(WalletError::bad(format!("at most {max} anchors")));
    }
    list.iter()
        .map(|a| {
            let height = number_u32(
                a.get("height").unwrap_or(&Value::Null),
                "an anchor's height",
            )?;
            let hash = a
                .get("hash")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<BlockHash>().ok())
                .ok_or_else(|| WalletError::bad("an anchor's hash must be a block hash"))?;
            Ok((height, hash))
        })
        .collect()
}

/// A place in the chain: `{height, pos}`.
fn place(v: &Value, what: &str) -> Result<(u32, u32), WalletError> {
    Ok((
        number_u32(
            v.get("height").unwrap_or(&Value::Null),
            &format!("{what} height"),
        )?,
        number_u32(v.get("pos").unwrap_or(&Value::Null), &format!("{what} pos"))?,
    ))
}

async fn history(
    State(ex): State<Arc<Explorer>>,
    Extension(who): Extension<VisitorIp>,
    body: Bytes,
) -> Response {
    run(ex, move |ex, w| {
        let m = object(&body)?;
        let raw = strings(&m, "keys", w.cfg.max_keys, "too_many_keys")?;
        let mut keys: Vec<AddrKey> = Vec::with_capacity(raw.len());
        let mut seen = HashSet::new();
        for k in raw {
            let key: AddrKey = hex::decode(k)
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or_else(|| WalletError::bad("a key must be 64 hexadecimal characters"))?;
            if seen.insert(key) {
                keys.push(key);
            }
        }
        // Where the scan starts: after `since` (none: from the first block), and after the
        // `after` place when an earlier answer was cut short.
        let mut from = match m.get("since").filter(|v| !v.is_null()) {
            None => (0, 0),
            Some(v) => (number_u32(v, "since")?.saturating_add(1), 0),
        };
        if let Some(a) = m.get("after").filter(|v| !v.is_null()) {
            let (h, p) = place(a, "after")?;
            from = from.max((h, p.saturating_add(1)));
        }
        let anchors = anchors(&m, w.cfg.max_anchors)?;
        w.keys
            .try_take(who.0, keys.len() as u64, Instant::now())
            .map_err(|s| {
                WalletError::limited("key_budget", "too many addresses asked about: wait", s)
            })?;

        let snap = ex.index.snapshot()?;
        let pool = ex.mempool();
        let (height, hash) = snap
            .tip()?
            .ok_or_else(|| WalletError::unavailable("the index has no blocks yet"))?;
        let tip = json!({ "height": height, "hash": hash.to_string() });
        let caught_up = ex.is_synced();

        // The lowest anchor no longer on the active chain.
        let mut reorg: Option<u32> = None;
        for (h, hash) in &anchors {
            if snap.hash_at(*h)? != Some(*hash) {
                reorg = Some(reorg.map_or(*h, |r| r.min(*h)));
            }
        }
        if reorg.is_some() {
            return Ok(json!({
                "tip": tip, "reorg": reorg, "history": [], "next": null, "pending": [],
                "caught_up": caught_up,
            }));
        }

        let limit = w.cfg.max_entries;
        let mut merged: BTreeMap<(u32, u32), (Txid, u64)> = BTreeMap::new();
        let mut pending: BTreeMap<Txid, u64> = BTreeMap::new();
        for key in &keys {
            for (h, p, txid, time) in snap.addr_history_from(key, from, limit.saturating_add(1))? {
                merged.insert((h, p), (txid, time));
            }
            for t in pool.of_address(key) {
                pending.insert(t.txid, t.time);
            }
        }
        let more = merged.len() > limit;
        let page: Vec<_> = merged.into_iter().take(limit).collect();
        let next = if more {
            page.last()
                .map(|((h, p), _)| json!({ "height": h, "pos": p }))
        } else {
            None
        };
        let history: Vec<Value> = page
            .iter()
            .map(|((h, p), (txid, time))| {
                json!({ "txid": txid.to_string(), "height": h, "pos": p, "time": time })
            })
            .collect();
        let mut pending: Vec<(Txid, u64)> = pending.into_iter().collect();
        pending.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        pending.truncate(limit);
        let pending: Vec<Value> = pending
            .iter()
            .map(|(txid, time)| json!({ "txid": txid.to_string(), "time": time }))
            .collect();
        Ok(json!({
            "tip": tip, "reorg": null, "history": history, "next": next, "pending": pending,
            "caught_up": caught_up,
        }))
    })
    .await
}

async fn txs(
    State(ex): State<Arc<Explorer>>,
    Extension(who): Extension<VisitorIp>,
    body: Bytes,
) -> Response {
    run(ex, move |ex, w| {
        let m = object(&body)?;
        let raw = strings(&m, "txids", w.cfg.max_txids, "too_many_txids")?;
        let mut txids: Vec<Txid> = Vec::with_capacity(raw.len());
        for t in raw {
            let txid: Txid = t
                .parse()
                .map_err(|_| WalletError::bad("a txid must be 64 hexadecimal characters"))?;
            if !txids.contains(&txid) {
                txids.push(txid);
            }
        }
        let now = Instant::now();
        if w.bytes.available(who.0, now) == 0 {
            let retry = w.bytes.try_take(who.0, 1, now).err().unwrap_or(1);
            return Err(WalletError::limited(
                "byte_budget",
                "too much transaction data asked for: wait",
                retry,
            ));
        }
        let pool = ex.mempool();
        let snap = ex.index.snapshot()?;
        let mut out: Vec<Value> = Vec::new();
        let mut sent = 0usize;
        let mut truncated = false;
        let mut refused: Option<u64> = None;
        let mut permit = None;
        for txid in &txids {
            // Where it is: the mempool first, then a block.
            let (tx, place): (Arc<Transaction>, Option<(u32, u32)>) =
                if let Some(m) = pool.txs.get(txid) {
                    (Arc::clone(&m.tx), None)
                } else if let Some(loc) = snap.tx(txid)? {
                    if permit.is_none() {
                        permit = Some(w.gate.acquire().ok_or_else(|| {
                            WalletError::busy("the node is busy reading blocks: try again shortly")
                        })?);
                    }
                    (
                        ex.confirmed_tx(txid, &loc.block)?,
                        Some((loc.height, loc.position)),
                    )
                } else {
                    out.push(json!({ "txid": txid.to_string(), "status": "unknown" }));
                    continue;
                };
            let hex = hex::encode(tx.encode());
            let cost = hex.len();
            let over_cap = sent.saturating_add(cost) > w.cfg.response_cap && !out.is_empty();
            let budget = w.bytes.try_take(who.0, cost as u64, Instant::now());
            if over_cap || budget.is_err() {
                truncated = true;
                refused = budget.err();
                break;
            }
            sent += cost;
            let row = match place {
                None => json!({ "txid": txid.to_string(), "hex": hex, "status": "mempool" }),
                Some((h, p)) => json!({
                    "txid": txid.to_string(), "hex": hex, "status": "confirmed",
                    "height": h, "pos": p,
                }),
            };
            out.push(row);
        }
        if truncated && out.is_empty() {
            return Err(WalletError::limited(
                "byte_budget",
                "too much transaction data asked for: wait",
                refused.unwrap_or(1),
            ));
        }
        Ok(json!({ "txs": out, "truncated": truncated }))
    })
    .await
}

/// The fee rates (`GET fees`): `fast`, `normal` and `slow` for confirmation in about 2, 6 and 24
/// blocks, each at least `floor` (the node's least relay rate). `estimated` is false while the
/// node has no confirmation history to estimate from: the rates are then the mempool's, which
/// is the floor while the mempool is empty.
fn fee_answer(ex: &Explorer) -> Answer {
    let floor = ex.node.min_relay_fee_rate()?;
    let mut rates = [floor; 3];
    let mut estimated = false;
    for (slot, target) in rates.iter_mut().zip([2u32, 6, 24]) {
        // An estimate that fails is the floor: a wallet can always pay it.
        if let Ok((rate, from_history)) = ex.node.fee_estimate(target) {
            *slot = rate.max(floor);
            if target == 6 {
                estimated = from_history;
            }
        }
    }
    Ok(json!({
        "estimated": estimated, "floor": floor,
        "fast": rates[0], "normal": rates[1], "slow": rates[2],
    }))
}

async fn fees(State(ex): State<Arc<Explorer>>) -> Response {
    run(ex, |ex, w| {
        let mut cached = w.fees.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, v)) = cached.as_ref()
            && at.elapsed() < w.cfg.fee_cache
        {
            return Ok(v.clone());
        }
        let v = fee_answer(ex)?;
        *cached = Some((Instant::now(), v.clone()));
        Ok(v)
    })
    .await
}

async fn broadcast(
    State(ex): State<Arc<Explorer>>,
    Extension(who): Extension<VisitorIp>,
    body: Bytes,
) -> Response {
    run(ex, move |_, w| {
        let m = object(&body)?;
        let hex = m
            .get("hex")
            .and_then(Value::as_str)
            .ok_or_else(|| WalletError::bad("hex must be a string"))?;
        if hex.len() > w.cfg.max_tx_bytes.saturating_mul(2) {
            let mut e = WalletError::bad("the transaction is too large");
            e.code = "too_large";
            return Err(e);
        }
        let bytes = hex::decode(hex).map_err(|_| WalletError::bad("hex is not hexadecimal"))?;
        let tx: Transaction = ltr_primitives::decode(&bytes)
            .map_err(|_| WalletError::bad("hex is not a transaction"))?;
        if tx.is_coinbase() {
            return Err(WalletError::bad("a coinbase cannot be broadcast"));
        }
        let Some(b) = &w.broadcaster else {
            return Err(WalletError::unavailable("this service does not broadcast"));
        };
        w.broadcasts
            .try_take(who.0, 1, Instant::now())
            .map_err(|s| WalletError::limited("rate_limited", "broadcasts are limited: wait", s))?;
        match b.send(hex) {
            Ok(txid) => Ok(json!({ "txid": txid.to_string() })),
            Err(BroadcastError::Rejected {
                code,
                reason,
                message,
            }) => {
                let mut e = WalletError::new(StatusCode::UNPROCESSABLE_ENTITY, reason, message);
                e.node_code = Some(code);
                Err(e)
            }
            Err(BroadcastError::Unavailable) => Err(WalletError::unavailable(
                "the node did not take the transaction",
            )),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, n])
    }

    #[test]
    fn an_allowance_spends_refills_and_says_when() {
        let a = Allowance::new(10, Duration::from_secs(10)); // one unit a second
        let t0 = Instant::now();
        assert_eq!(a.available(ip(1), t0), 10);
        assert_eq!(a.try_take(ip(1), 10, t0), Ok(()));
        assert_eq!(a.available(ip(1), t0), 0);
        assert_eq!(
            a.try_take(ip(1), 3, t0),
            Err(3),
            "three units: three seconds"
        );
        assert_eq!(a.try_take(ip(2), 10, t0), Ok(()), "another visitor");
        // Half a second at a time adds up: nothing is lost to rounding.
        let mut t = t0;
        for _ in 0..4 {
            t += Duration::from_millis(500);
            assert!(a.available(ip(1), t) <= 2);
        }
        assert_eq!(a.try_take(ip(1), 2, t), Ok(()));
        assert_eq!(a.available(ip(1), t), 0);
        // A refused take spends nothing.
        assert!(a.try_take(ip(1), 5, t).is_err());
        assert_eq!(a.try_take(ip(1), 5, t + Duration::from_secs(5)), Ok(()));
    }

    #[test]
    fn an_allowance_counts_an_ipv6_visitor_by_its_64() {
        let a = Allowance::new(1, Duration::from_mins(1));
        let now = Instant::now();
        let one: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let same: IpAddr = "2001:db8:1:2:ffff::7".parse().unwrap();
        assert_eq!(a.try_take(one, 1, now), Ok(()));
        assert!(a.try_take(same, 1, now).is_err());
    }

    #[test]
    fn an_allowance_counts_an_ipv6_visitor_by_its_48_too() {
        // One /48 holds 65,536 /64s: together they get WIDE_FACTOR times one visitor's budget,
        // as in the rate limit, not one budget each.
        let a = Allowance::new(1, Duration::from_mins(1));
        let now = Instant::now();
        let taken = (0..100u16)
            .filter(|i| {
                let ip: IpAddr = format!("2001:db8:1:{i:x}::1").parse().unwrap();
                a.try_take(ip, 1, now).is_ok()
            })
            .count();
        assert_eq!(taken as u64, WIDE_FACTOR);
        let other: IpAddr = "2001:db8:1:ffff::1".parse().unwrap();
        assert_eq!(a.available(other, now), 0, "the /48 has nothing left");
        let err = a.try_take(other, 1, now).unwrap_err();
        assert!((1..=60).contains(&err), "{err}");
        // Another /48 is not charged, and the /48's budget comes back over the window.
        assert_eq!(a.try_take("2001:db8:2::1".parse().unwrap(), 1, now), Ok(()));
        assert_eq!(a.try_take(other, 1, now + Duration::from_mins(1)), Ok(()));
    }

    #[test]
    fn an_allowance_forgets_the_oldest_when_full() {
        let mut a = Allowance::new(5, Duration::from_mins(1));
        a.max_tracked = 10;
        let now = Instant::now();
        for i in 0..200u8 {
            a.try_take(ip(i), 1, now + Duration::from_millis(u64::from(i)))
                .unwrap();
            assert!(a.tracked() <= 10);
        }
    }

    #[test]
    fn the_node_gate_lets_n_in_and_the_rest_wait_then_give_up() {
        let g = NodeGate {
            free: Mutex::new(2),
            freed: Condvar::new(),
            wait: Duration::from_millis(50),
        };
        let a = g.acquire().unwrap();
        let _b = g.acquire().unwrap();
        let started = Instant::now();
        assert!(
            g.acquire().is_none(),
            "two are in flight: the third gives up"
        );
        assert!(started.elapsed() >= Duration::from_millis(40));
        drop(a);
        assert!(g.acquire().is_some(), "a permit given back is taken again");
    }
}
