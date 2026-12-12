//! What the pool shows its operator (docs/POOL.md §9): `GET /stats` (JSON) and a small dashboard
//! page that reads it, served with the metrics on a loopback address. The page and its script and
//! styles are built into the binary: it loads nothing from anywhere else.
//!
//! No miner's IP address is ever shown; worker names only when the operator turns them on
//! (`--stats-worker-names`), as a miner may put anything in them.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use axum::http::header;
use axum::response::IntoResponse;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::metrics::Metrics;
use crate::server::Pool;
use crate::share::work_of;

/// Minutes of accepted shares kept for the windows ([`ShareWindow`]).
pub const KEPT_MINUTES: u64 = 60;
/// The windows `/stats` reports, in minutes; the first is the hash-rate estimate's.
pub const WINDOWS: [u64; 3] = [10, 1, KEPT_MINUTES];
/// Found blocks `/stats` lists at most (the newest).
pub const RECENT_BLOCKS: usize = 10;
/// Worker names `/stats` lists at most (when shown at all).
pub const MAX_NAMES: usize = 256;

/// Accepted shares per minute (Unix minutes) over the last [`KEPT_MINUTES`]: at most that many
/// entries, however many shares arrive.
#[derive(Debug, Default)]
pub struct ShareWindow {
    minutes: VecDeque<Minute>,
}

#[derive(Debug, Clone, Copy)]
struct Minute {
    /// Unix minute.
    at: u64,
    shares: u64,
    work: u128,
}

impl ShareWindow {
    /// Count an accepted share of `work` at `now` (Unix seconds). A clock that went back counts
    /// it in the newest minute kept.
    pub fn record(&mut self, now: u64, work: u128) {
        let minute = now / 60;
        match self.minutes.back_mut() {
            Some(m) if m.at >= minute => {
                m.shares = m.shares.saturating_add(1);
                m.work = m.work.saturating_add(work);
            }
            _ => self.minutes.push_back(Minute {
                at: minute,
                shares: 1,
                work,
            }),
        }
        let newest = self.minutes.back().map_or(minute, |m| m.at);
        while self
            .minutes
            .front()
            .is_some_and(|m| m.at.saturating_add(KEPT_MINUTES) <= newest)
        {
            self.minutes.pop_front();
        }
    }

    /// Shares and their work in the last `minutes` minutes up to `now`, the current minute
    /// included.
    pub fn totals(&self, now: u64, minutes: u64) -> (u64, u128) {
        let current = now / 60;
        self.minutes
            .iter()
            .filter(|m| m.at <= current && m.at.saturating_add(minutes) > current)
            .fold((0, 0), |(s, w), m| {
                (s.saturating_add(m.shares), w.saturating_add(m.work))
            })
    }

    /// Minutes held (at most [`KEPT_MINUTES`]).
    pub fn len(&self) -> usize {
        self.minutes.len()
    }

    /// True when no share is held.
    pub fn is_empty(&self) -> bool {
        self.minutes.is_empty()
    }
}

/// One window of `/stats`: the shares accepted in the last `minutes` minutes, their work, the
/// seconds they cover (from the window's first minute to `now`, but never before the pool
/// started, `uptime` seconds ago) and the hash rate that work means: an estimate, since shares
/// come by luck.
pub fn window(shares: &ShareWindow, now: u64, minutes: u64, uptime: u64) -> Value {
    let (count, work) = shares.totals(now, minutes);
    let start = (now / 60)
        .saturating_add(1)
        .saturating_sub(minutes)
        .saturating_mul(60);
    let seconds = now.saturating_sub(start).min(uptime).max(1);
    json!({
        "minutes": minutes,
        "shares": count,
        "work": work.to_string(),
        "seconds": seconds,
        "hashes_per_second": (work / u128::from(seconds)).to_string(),
        "estimate": true,
    })
}

/// `GET /stats` at `now` (Unix seconds). Worker names only with `show_worker_names`; never an
/// address of any kind (IP or payout).
pub fn stats_json(pool: &Pool, now: u64, show_worker_names: bool) -> Value {
    let m: &Metrics = pool.metrics();
    let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
    let uptime = pool.uptime_secs();
    let windows: Vec<Value> = {
        let shares = m
            .share_window
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        WINDOWS
            .iter()
            .map(|w| window(&shares, now, *w, uptime))
            .collect()
    };
    let rejected: u64 = m
        .shares_rejected
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .sum();
    let (connected, names) = {
        let workers = m.workers.lock().unwrap_or_else(PoisonError::into_inner);
        let connected: u64 = workers.values().sum();
        let names = show_worker_names.then(|| {
            workers
                .iter()
                .take(MAX_NAMES)
                .map(|(name, n)| json!({ "name": name, "connections": n }))
                .collect::<Vec<_>>()
        });
        (connected, names)
    };
    let job = pool.template().map(|t| {
        json!({
            "height": t.height,
            "prev_hash": t.prev_hash.to_string(),
            "bits": format!("{:08x}", t.bits),
            "block_work": work_of(t.target).to_string(),
            "transactions": t.txs.len(),
            "coinbase_value": t.coinbase_value.units(),
            "template": t.seq,
        })
    });
    let recent: Vec<Value> = pool.with_blocks(|blocks| {
        blocks
            .iter()
            .rev()
            .take(RECENT_BLOCKS)
            .map(|b| json!({ "height": b.height, "hash": b.hash, "time": b.time, "reward": b.reward }))
            .collect()
    });
    let cfg = pool.config();
    json!({
        "network": cfg.network.name(),
        "fee_bps": cfg.fee_bps,
        "time": now,
        "uptime_secs": uptime,
        "hashrate": windows.first().cloned().unwrap_or(Value::Null),
        "windows": windows,
        "shares": { "accepted": get(&m.shares_accepted), "rejected": rejected },
        "blocks": {
            "found": get(&m.blocks_found),
            "accepted": get(&m.blocks_accepted),
            "rejected": get(&m.blocks_rejected),
            "recent": recent,
        },
        "job": job,
        "workers": {
            "connected": connected,
            "names_shown": show_worker_names,
            "names": names,
        },
    })
}

/// The dashboard page, its script and its styles.
const PAGE: &str = include_str!("dashboard/index.html");
const SCRIPT: &str = include_str!("dashboard/dashboard.js");
const STYLES: &str = include_str!("dashboard/dashboard.css");

/// Every answer's security headers: nothing but this origin's own files, no frames.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
     img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn file(content_type: &'static str, body: &'static str) -> axum::response::Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

async fn headers(mut r: axum::response::Response) -> axum::response::Response {
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("DENY"),
    );
    r
}

/// Whether a request's `Host` names this machine: `localhost` or a loopback IP literal, with or
/// without a port. Anything else is refused, which defeats DNS rebinding: a web page that points
/// its own name at 127.0.0.1 still sends that name in `Host`.
pub fn host_is_local(host: Option<&header::HeaderValue>) -> bool {
    let Some(host) = host.and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let name = if let Some(rest) = host.strip_prefix('[') {
        // [v6] or [v6]:port
        match rest.split_once(']') {
            Some((v6, tail)) if tail.is_empty() || tail.starts_with(':') => v6,
            _ => return false,
        }
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                name
            }
            Some(_) => return false,
            None => host,
        }
    };
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

async fn check_host(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    if host_is_local(req.headers().get(header::HOST)) {
        return next.run(req).await;
    }
    (axum::http::StatusCode::MISDIRECTED_REQUEST, "unknown Host").into_response()
}

/// Serve `GET /metrics` and, with `pool`, `GET /stats` and the dashboard (`/`,
/// `/dashboard.js`, `/dashboard.css`) on `listener` until `shutdown`. Refuses a listener that
/// is not on a loopback address: these are for the operator. To show them to others, put a
/// reverse proxy in front and pass on only what should be public.
pub async fn serve(
    listener: TcpListener,
    metrics: Arc<Metrics>,
    pool: Option<Arc<Pool>>,
    show_worker_names: bool,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let addr = listener.local_addr()?;
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("metrics address {addr} is not a loopback address"),
        ));
    }
    let mut app = axum::Router::new().route(
        "/metrics",
        axum::routing::get(move || {
            let m = Arc::clone(&metrics);
            async move { m.render() }
        }),
    );
    if let Some(pool) = pool {
        let metrics = Arc::clone(pool.metrics());
        app = app
            .route(
                "/stats",
                axum::routing::get(move || {
                    let p = Arc::clone(&pool);
                    let now = metrics.now();
                    async move {
                        let v = stats_json(&p, now, show_worker_names);
                        (
                            [
                                (header::CONTENT_TYPE, "application/json"),
                                (header::CACHE_CONTROL, "no-cache"),
                            ],
                            v.to_string(),
                        )
                    }
                }),
            )
            .route(
                "/",
                axum::routing::get(|| async { file("text/html; charset=utf-8", PAGE) }),
            )
            .route(
                "/dashboard.js",
                axum::routing::get(|| async { file("text/javascript; charset=utf-8", SCRIPT) }),
            )
            .route(
                "/dashboard.css",
                axum::routing::get(|| async { file("text/css; charset=utf-8", STYLES) }),
            );
    }
    let app = app
        .layer(axum::middleware::map_response(headers))
        .layer(axum::middleware::from_fn(check_host));
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_local_host_header_is_served() {
        let ok = |h: &str| host_is_local(Some(&header::HeaderValue::from_str(h).unwrap()));
        for h in [
            "localhost",
            "LOCALHOST:47451",
            "127.0.0.1",
            "127.0.0.1:47451",
            "127.8.9.1:1",
            "[::1]",
            "[::1]:47451",
        ] {
            assert!(ok(h), "{h}");
        }
        for h in [
            "evil.example",
            "evil.example:47451",
            "localhost.evil.example",
            "10.0.0.1:47451",
            "[::1]x",
            "127.0.0.1:",
            "127.0.0.1:x",
            "",
        ] {
            assert!(!ok(h), "DNS rebinding: {h}");
        }
        assert!(!host_is_local(None));
    }

    #[test]
    fn the_share_window_counts_per_minute_and_forgets_after_an_hour() {
        let mut w = ShareWindow::default();
        let t = 1_000 * 60; // the start of a minute
        w.record(t, 10);
        w.record(t + 59, 5); // the same minute
        w.record(t + 60, 7); // the next
        assert_eq!(w.len(), 2);
        assert_eq!(w.totals(t + 60, 1), (1, 7), "this minute only");
        assert_eq!(w.totals(t + 60, 2), (3, 22));
        assert_eq!(
            w.totals(t + 60 * 10, 10),
            (1, 7),
            "the first minute left the window"
        );
        assert_eq!(w.totals(t + 60 * 10, 11), (3, 22));
        // A clock that went back counts in the newest minute.
        w.record(t, 1);
        assert_eq!(w.totals(t + 60, 1), (2, 8));
        // An hour later the old minutes are gone, and memory never grows past 60 minutes.
        for i in 0..10_000u64 {
            w.record(t + 120 + i * 30, 1);
        }
        assert!(w.len() <= usize::try_from(KEPT_MINUTES).unwrap_or(usize::MAX));
        let last = t + 120 + 9_999 * 30;
        assert_eq!(
            w.totals(last, 60),
            (120, 120),
            "two shares a minute, 60 minutes"
        );
    }

    #[test]
    fn a_window_is_measured_from_its_first_minute_or_the_start() {
        let mut w = ShareWindow::default();
        let now = 2_000 * 60 + 30; // half way through a minute
        w.record(now - 60 * 9, 6_000);
        w.record(now, 3_000);
        // Ten minutes: nine whole ones and 30 s of this one.
        let v = window(&w, now, 10, 100_000);
        assert_eq!(v["shares"], 2);
        assert_eq!(v["work"], "9000");
        assert_eq!(v["seconds"], 570);
        assert_eq!(v["hashes_per_second"], (9_000u64 / 570).to_string());
        assert_eq!(v["estimate"], true);
        // A pool up for 100 s has measured 100 s, not ten minutes.
        let v = window(&w, now, 10, 100);
        assert_eq!(v["seconds"], 100);
        assert_eq!(v["hashes_per_second"], "90");
        // Nothing yet: 0, never a division by zero.
        let v = window(&ShareWindow::default(), now, 10, 0);
        assert_eq!(
            (&v["shares"], &v["hashes_per_second"]),
            (&json!(0), &json!("0"))
        );
    }

    #[test]
    fn the_dashboard_loads_nothing_from_elsewhere() {
        // No external assets: every URL in the page, script and styles is this origin's.
        for (name, text) in [("page", PAGE), ("script", SCRIPT), ("styles", STYLES)] {
            for bad in ["http://", "https://", "//", "@import", "url("] {
                let found = text
                    .lines()
                    .filter(|l| {
                        !l.trim_start().starts_with("//") && !l.trim_start().starts_with("/*")
                    })
                    .any(|l| l.contains(bad));
                assert!(!found, "{name} contains {bad}");
            }
        }
        assert!(PAGE.contains(r#"<script src="/dashboard.js" defer></script>"#));
        assert!(PAGE.contains(r#"<link rel="stylesheet" href="/dashboard.css">"#));
        // The script writes text, never markup: a worker name cannot become HTML.
        assert!(!SCRIPT.contains("innerHTML"));
        assert!(!SCRIPT.contains("outerHTML"));
        assert!(!SCRIPT.contains("insertAdjacentHTML"));
        assert!(!SCRIPT.contains("eval("));
        assert!(SCRIPT.contains("textContent"));
    }
}
