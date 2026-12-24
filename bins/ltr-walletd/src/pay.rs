//! The pay listener (docs/PAY.md): a second HTTP surface, off unless `--pay-bind` is given, that a
//! shop exposes to the internet behind its TLS reverse proxy. It serves a payment page for one
//! invoice at a time and reaches exactly two things in the wallet:
//!
//! - **make an invoice**, only for a payment link signed with the shop's pay key ([`link`]), within
//!   limits: one invoice per shop reference however often the link is opened, a cap on open
//!   invoices it made, on new invoices per minute, on request size and on connections;
//! - **show one invoice's state**, to whoever holds that invoice's page token (random, 256 bits;
//!   never the shop's reference, which may be guessable).
//!
//! It has its own router: no JSON-RPC method, no browser session, no cookie and no password works
//! on it, and nothing on it reads a balance, an address list, the history or another invoice. It
//! never needs the wallet unlocked, and a watch-only wallet is the recommended one behind it.

pub mod files;
pub mod link;
mod refused;
pub mod store;

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::{Path as UrlPath, RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::{IncomingStream, Listener};
use ltr_primitives::Amount;
use ltr_wallet::InvoiceState;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zeroize::Zeroizing;

use crate::service::Service;
use refused::Refused;
use store::{Record, Store};

/// Marks the invoices the listener itself made ([`ltr_wallet::Invoice::maker`]).
const MAKER: &str = "pay";
/// The pay key's file name in the wallet directory, when `--pay-key-file` is not given.
pub const KEY_FILE: &str = "pay.key";
/// Open invoices (unpaid, pending, or underpaid with time left) the listener may have made at
/// once, by default (`--pay-max-open`). Expired ones do not count, so the unpaid addresses in a
/// row can grow past what a restore looks through ([`ltr_wallet::Wallet::restore_gap`]).
pub const DEFAULT_MAX_OPEN: usize = 50;
/// New invoices per minute, by default (`--pay-invoices-per-minute`).
pub const DEFAULT_PER_MINUTE: usize = 10;
/// Connections at once, by default (`--pay-max-connections`).
pub const DEFAULT_MAX_CONNECTIONS: usize = 64;
/// The longest request target (path and query), in bytes, by default (`--pay-max-request-bytes`).
/// No request may carry a body.
pub const DEFAULT_MAX_REQUEST: usize = 4_096;
/// How long a waiting invoice request (`?wait=`) is held at most.
pub const LONG_POLL: Duration = Duration::from_secs(25);
/// A waiting request looks again after this long before it says that a payment is gone.
const DROPPED_SETTLE: Duration = Duration::from_secs(1);
/// Requests for one invoice token per minute.
pub const PER_TOKEN_PER_MINUTE: u32 = 30;
/// Requests from one client per minute (an IPv6 client counted by its /64).
pub const PER_CLIENT_PER_MINUTE: u32 = 120;
/// A connection that sends nothing for this long is closed.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A connection is closed this long after it opened, however busy.
pub const CONNECTION_LIFETIME: Duration = Duration::from_secs(600);
/// The longest shop name.
pub const MAX_SHOP_NAME: usize = 64;
/// Keys kept by each rate limiter at most; past it, new keys are refused until old ones expire.
const MAX_LIMITER_KEYS: usize = 10_000;
/// The rate limiters' window.
const WINDOW: Duration = Duration::from_secs(60);

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How the pay listener is configured.
#[derive(Clone, Debug)]
pub struct PayConfig {
    /// Where customers reach the listener, through the shop's reverse proxy
    /// (`https://pay.example.com`, without a trailing `/`).
    pub public_url: String,
    /// The public URL's host (and port, if it names one), lower case: accepted in `Host`.
    pub public_host: String,
    /// The shop's name, shown on the page.
    pub shop_name: Option<String>,
    /// Where the page's "back to the shop" link goes; `{reference}` is replaced by the
    /// percent-encoded reference.
    pub return_url: Option<String>,
    /// One origin allowed to show the page in a frame (`https://shop.example`); otherwise none.
    pub frame_ancestor: Option<String>,
    /// [`DEFAULT_MAX_OPEN`].
    pub max_open: usize,
    /// [`DEFAULT_PER_MINUTE`].
    pub per_minute: usize,
    /// [`DEFAULT_MAX_CONNECTIONS`].
    pub max_connections: usize,
    /// [`DEFAULT_MAX_REQUEST`].
    pub max_request: usize,
    /// Reverse proxies on another machine or container (an address, or a network as
    /// `address/prefix`) whose `X-Forwarded-For` is trusted, as a loopback connection's is.
    pub trusted_proxies: Vec<(IpAddr, u8)>,
    /// `--regtest-confirmations`: the confirmations the page waits for, on regtest only.
    pub regtest_confirmations: Option<u32>,
}

/// `scheme://host[:port]` of an http or https URL without user, query or fragment, or `None`.
fn origin_of(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split('/').next()?;
    if authority.is_empty() || authority.contains(['@', '?', '#', ' ']) || !authority.is_ascii() {
        return None;
    }
    let host = authority.to_ascii_lowercase();
    Some((format!("{scheme}://{host}"), host))
}

/// `:port` of the scheme `origin` starts with, when none is named.
fn default_port(origin: &str) -> &'static str {
    if origin.starts_with("https:") {
        ":443"
    } else {
        ":80"
    }
}

/// An origin and its host without the port that its scheme has anyway.
fn without_default_port(origin: String, host: String) -> (String, String) {
    let port = default_port(&origin);
    match (origin.strip_suffix(port), host.strip_suffix(port)) {
        (Some(o), Some(h)) => (o.to_owned(), h.to_owned()),
        _ => (origin, host),
    }
}

/// Whether `host` is a host name, an IPv4 address or a bracketed IPv6 address, with an optional
/// port: nothing that could end a CSP directive (`;`), start another policy (`,`) or widen it
/// (`*`).
fn plain_host(host: &str) -> bool {
    let port_ok = |p: &str| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = host.strip_prefix('[') {
        let Some((v6, after)) = rest.split_once(']') else {
            return false;
        };
        return v6.parse::<std::net::Ipv6Addr>().is_ok()
            && (after.is_empty() || after.strip_prefix(':').is_some_and(port_ok));
    }
    let (name, port) = match host.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (host, None),
    };
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && port.is_none_or(port_ok)
}

impl PayConfig {
    /// A configuration for `public_url` with the default limits. The URL must be `http` or `https`
    /// with a host, without a path (the page lives at the root). The scheme's own port may be
    /// named: it is left out, as browsers leave it out of `Host`.
    pub fn new(public_url: &str) -> Result<Self, String> {
        let trimmed = public_url.trim_end_matches('/');
        let (origin, host) = origin_of(trimmed).ok_or_else(|| {
            format!("--pay-public-url {public_url:?} is not an http or https URL with a host")
        })?;
        if trimmed != origin && trimmed.to_ascii_lowercase() != origin {
            return Err(format!(
                "--pay-public-url {public_url:?} must be the site's root (scheme and host only): the page is served at /"
            ));
        }
        let (origin, host) = without_default_port(origin, host);
        Ok(Self {
            public_url: origin,
            public_host: host,
            shop_name: None,
            return_url: None,
            frame_ancestor: None,
            max_open: DEFAULT_MAX_OPEN,
            per_minute: DEFAULT_PER_MINUTE,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            max_request: DEFAULT_MAX_REQUEST,
            trusted_proxies: Vec::new(),
            regtest_confirmations: None,
        })
    }

    /// Trust `X-Forwarded-For` from `proxy`: an IP address, or a network as `address/prefix`.
    pub fn with_trusted_proxy(mut self, proxy: &str) -> Result<Self, String> {
        let bad = || {
            format!(
                "--pay-trusted-proxy {proxy:?} must be an IP address or a network (192.0.2.0/24, 2001:db8::/48)"
            )
        };
        let (ip, prefix) = match proxy.split_once('/') {
            Some((ip, p)) => (ip, Some(p)),
            None => (proxy, None),
        };
        let ip: IpAddr = ip.parse().map_err(|_| bad())?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<u8>().ok().filter(|n| *n <= max).ok_or_else(bad)?
            }
            Some(_) => return Err(bad()),
            None => max,
        };
        self.trusted_proxies.push((ip, prefix));
        Ok(self)
    }

    /// Set the shop name (at most [`MAX_SHOP_NAME`] characters, no control characters).
    pub fn with_shop_name(mut self, name: &str) -> Result<Self, String> {
        let ok = !name.is_empty()
            && name.chars().count() <= MAX_SHOP_NAME
            && ltr_wallet::payreq::check_text("shop name", name).is_ok();
        if !ok {
            return Err(format!(
                "--pay-shop-name must be 1 to {MAX_SHOP_NAME} characters without control characters"
            ));
        }
        self.shop_name = Some(name.to_owned());
        Ok(self)
    }

    /// Set the return URL (`https://…`, or `http://` to loopback; `{reference}` allowed).
    pub fn with_return_url(mut self, url: &str) -> Result<Self, String> {
        let ok = origin_of(url).is_some_and(|(origin, host)| {
            plain_host(&host)
                && (origin.starts_with("https://")
                    || matches!(
                        crate::web::host_name(&host),
                        "127.0.0.1" | "localhost" | "::1"
                    ))
        }) && !url.contains(['"', '<', '>', ' ', '\\'])
            && url.len() <= 1_024;
        if !ok {
            return Err(format!(
                "--pay-return-url {url:?} must be an https URL (http only to this computer), at most 1,024 characters"
            ));
        }
        self.return_url = Some(url.to_owned());
        Ok(self)
    }

    /// Allow one origin (`https://shop.example`) to show the page in a frame.
    pub fn with_frame_ancestor(mut self, origin: &str) -> Result<Self, String> {
        match origin_of(origin) {
            Some((o, host))
                if o == origin.to_ascii_lowercase()
                    && o.starts_with("https://")
                    && plain_host(&host) =>
            {
                self.frame_ancestor = Some(o);
                Ok(self)
            }
            _ => Err(format!(
                "--pay-frame-ancestor {origin:?} must be an https origin: scheme and host only, such as https://shop.example"
            )),
        }
    }

    /// The Content-Security-Policy of every answer: this origin's own scripts, styles, images
    /// (and `data:` images, for QR codes) and API only; no inline script or style; never framed
    /// but by the one origin `--pay-frame-ancestor` names.
    pub fn csp(&self) -> String {
        let frames = self.frame_ancestor.as_deref().unwrap_or("'none'");
        format!(
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             font-src 'self'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; \
             form-action 'none'; frame-ancestors {frames}"
        )
    }
}

/// Whether `s` is a key: 64 lower-case hex characters.
fn is_key(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The pay key in `path`, which must exist (as `ltr-wallet-cli invoice pay-link` reads it).
pub fn read_key(path: &Path) -> Result<Zeroizing<String>, String> {
    let text = Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read the pay key {}: {e}", path.display()))?,
    );
    let k = text.trim();
    if !is_key(k) {
        return Err(format!(
            "{} is not a pay key (expected 64 lower-case hex characters)",
            path.display()
        ));
    }
    Ok(Zeroizing::new(k.to_owned()))
}

/// The pay key in `path`: 64 lower-case hex characters (32 random bytes), made on first start
/// with owner-only permissions (mode 0600; on Windows an owner-only ACL) when the file does not
/// exist, and narrowed to them when it is wider. Shops sign links with its 64 characters as the
/// HMAC key. Never logged. It must differ from the webhook secret in `walletdir`.
pub fn load_or_create_key(path: &Path, walletdir: &Path) -> Result<Zeroizing<String>, String> {
    let key = match std::fs::read_to_string(path) {
        Ok(text) => {
            let text = Zeroizing::new(text);
            let k = text.trim();
            if !is_key(k) {
                return Err(format!(
                    "{} is not a pay key (expected 64 lower-case hex characters): delete it to make a new one",
                    path.display()
                ));
            }
            if ltr_wallet::perms::tighten(path, 0o600)
                .map_err(|e| format!("cannot narrow the permissions of {}: {e}", path.display()))?
            {
                tracing::warn!(file = %path.display(), "the pay key was readable by other users: made it private");
            }
            Zeroizing::new(k.to_owned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut raw = Zeroizing::new([0u8; 32]);
            getrandom::fill(raw.as_mut()).map_err(|_| "no randomness available".to_owned())?;
            let key = Zeroizing::new(hex::encode(raw.as_ref()));
            let mut line = Zeroizing::new(key.as_str().to_owned());
            line.push('\n');
            crate::webhook::write_atomic(path, line.as_bytes())?;
            tracing::info!(file = %path.display(), "made a new pay key: sign payment links with it");
            key
        }
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    if let Ok(Some(secret)) = crate::webhook::read_secret(walletdir)
        && *secret == *key
    {
        return Err(format!(
            "{} holds the webhook secret: the pay key must be a key of its own (delete the file to make one)",
            path.display()
        ));
    }
    Ok(key)
}

/// Fixed one-minute windows per key, with a bounded number of keys.
struct Limiter {
    per_window: u32,
    map: HashMap<String, (Instant, u32)>,
}

impl Limiter {
    fn new(per_window: u32) -> Self {
        Self {
            per_window,
            map: HashMap::new(),
        }
    }

    /// Count one request for `key` at `now`; false when over the limit.
    fn allow(&mut self, key: &str, now: Instant) -> bool {
        if !self.map.contains_key(key) && self.map.len() >= MAX_LIMITER_KEYS {
            self.map
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < WINDOW);
            if self.map.len() >= MAX_LIMITER_KEYS {
                return false;
            }
        }
        let slot = self.map.entry(key.to_owned()).or_insert((now, 0));
        if now.saturating_duration_since(slot.0) >= WINDOW {
            *slot = (now, 0);
        }
        slot.1 = slot.1.saturating_add(1);
        slot.1 <= self.per_window
    }
}

/// Long-polls held at once for one token; more are answered at once.
pub const MAX_WAITS_PER_TOKEN: usize = 2;

/// The long-polls held now: per token, and in all.
#[derive(Default)]
struct Waits {
    per_token: HashMap<String, usize>,
    total: usize,
}

/// A held long-poll's place, given back when it is dropped.
struct WaitSlot {
    pay: Arc<Pay>,
    token: String,
}

impl Drop for WaitSlot {
    fn drop(&mut self) {
        let mut w = guard(&self.pay.waits);
        w.total = w.total.saturating_sub(1);
        if let Some(n) = w.per_token.get_mut(&self.token) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                w.per_token.remove(&self.token);
            }
        }
    }
}

/// The pay listener's state.
pub struct Pay {
    service: Arc<Service>,
    key: Zeroizing<String>,
    config: PayConfig,
    csp: HeaderValue,
    needed: u32,
    /// Held through the whole of an opening (one at a time, so one invoice per reference and the
    /// caps hold under concurrency): when the latest invoices were made.
    opening: Mutex<VecDeque<Instant>>,
    /// The records, each lock held briefly: a page never waits for an invoice being made.
    store: Mutex<Store>,
    clients: Mutex<Limiter>,
    tokens: Mutex<Limiter>,
    waits: Mutex<Waits>,
}

impl Pay {
    /// The pay listener of `service`, signing with `key`.
    pub fn new(
        service: Arc<Service>,
        key: Zeroizing<String>,
        config: PayConfig,
    ) -> Result<Self, String> {
        let store = Store::open(service.dir())?;
        let csp = HeaderValue::from_str(&config.csp()).map_err(|e| format!("CSP: {e}"))?;
        let needed = crate::webhook::thresholds(service.network(), config.regtest_confirmations)[1];
        Ok(Self {
            service,
            key,
            config,
            csp,
            needed,
            opening: Mutex::new(VecDeque::new()),
            store: Mutex::new(store),
            clients: Mutex::new(Limiter::new(PER_CLIENT_PER_MINUTE)),
            tokens: Mutex::new(Limiter::new(PER_TOKEN_PER_MINUTE)),
            waits: Mutex::new(Waits::default()),
        })
    }

    /// Long-polls held at once in all: half the connections, so the others stay free for pages.
    fn max_waits(&self) -> usize {
        self.config.max_connections / 2
    }

    /// A place for a long-poll on `token`, if one is free.
    fn take_wait(self: &Arc<Self>, token: &str) -> Option<WaitSlot> {
        let mut w = guard(&self.waits);
        let mine = w.per_token.get(token).copied().unwrap_or(0);
        if mine >= MAX_WAITS_PER_TOKEN || w.total >= self.max_waits() {
            return None;
        }
        w.per_token.insert(token.to_owned(), mine + 1);
        w.total += 1;
        Some(WaitSlot {
            pay: Arc::clone(self),
            token: token.to_owned(),
        })
    }

    /// The configuration.
    pub fn config(&self) -> &PayConfig {
        &self.config
    }

    /// The confirmations the page counts up to: the confirmation meter's "everyday" step.
    pub fn confirmations_needed(&self) -> u32 {
        self.needed
    }

    /// The invoice for a verified `link` at `now`: the one its reference already has (same amount
    /// and text), or a new one within the limits. Returns the page token.
    fn open(&self, link: &link::Link, now: u64) -> Result<String, Refused> {
        let mut made_at = guard(&self.opening);
        let known = guard(&self.store).by_reference(&link.reference).cloned();
        if let Some(r) = known {
            if r.units != link.units || r.text != link.text {
                return Err(refuse_other_terms(&link.reference));
            }
            {
                let mut store = guard(&self.store);
                if store.extend(&link.reference, link.expires)
                    && let Err(e) = store.save()
                {
                    tracing::warn!(error = %e, "cannot save the pay records");
                }
            }
            if r.made.is_some() {
                return Ok(r.token);
            }
            // Saved, and the service stopped before its invoice was: the invoice made for it then,
            // if there is one, or a new one now.
            let found = self.find_made(link)?;
            if found.is_none() {
                self.check_follows(now)?;
            }
            return self.complete(&r, link, found);
        }
        // Its record went 30 days after its links did, or was lost: a reference still has one
        // invoice for good, so an order paid once is never asked for again.
        let found = self.find_made(link)?;
        let new = found.is_none();
        if new {
            self.check_follows(now)?;
        }
        let instant = Instant::now();
        while made_at
            .front()
            .is_some_and(|t| instant.saturating_duration_since(*t) >= WINDOW)
        {
            made_at.pop_front();
        }
        if new && made_at.len() >= self.config.per_minute {
            tracing::warn!(
                limit = self.config.per_minute,
                "refused a pay link: too many new payment requests this minute"
            );
            return Err(Refused::TooMany);
        }
        let open = if new { self.count_open(now)? } else { 0 };
        if new && open >= self.config.max_open {
            tracing::warn!(
                open,
                limit = self.config.max_open,
                "refused a pay link: too many open payment requests"
            );
            return Err(Refused::Unavailable);
        }
        let record = Record {
            reference: link.reference.clone(),
            token: random_token().ok_or(Refused::Unavailable)?,
            made: None,
            units: link.units,
            text: link.text.clone(),
            link_expires: link.expires,
            created: now,
        };
        // The record is on disk before the invoice is made (see `store`).
        {
            let mut store = guard(&self.store);
            store.prune(now);
            if store.len() >= store::MAX_RECORDS {
                tracing::warn!(
                    max = store::MAX_RECORDS,
                    "refused a pay link: the pay records are full"
                );
                return Err(Refused::Unavailable);
            }
            store.add(record.clone(), now).map_err(|e| {
                tracing::warn!(error = %e, "cannot save the pay records: no invoice made");
                Refused::Unavailable
            })?;
        }
        let token = self.complete(&record, link, found)?;
        if new {
            made_at.push_back(instant);
        }
        Ok(token)
    }

    /// Refuse to ask for money while the wallet does not follow the network through its node: a
    /// payment would not be seen ([`Service::follows_the_node`]).
    fn check_follows(&self, now: u64) -> Result<(), Refused> {
        let Some(why) = self.service.not_following(now) else {
            return Ok(());
        };
        tracing::warn!("refused a pay link: {why}");
        Err(Refused::Unavailable)
    }

    /// Give `record` its invoice: `found` (made for its reference before) or a new one, and save it.
    /// If no invoice can be made, the record is dropped.
    fn complete(
        &self,
        record: &Record,
        link: &link::Link,
        found: Option<store::Made>,
    ) -> Result<String, Refused> {
        let made = match found {
            Some(m) => m,
            None => match self.create(link) {
                Ok(m) => m,
                Err(refusal) => {
                    let mut store = guard(&self.store);
                    store.remove(&record.reference);
                    if let Err(e) = store.save() {
                        tracing::warn!(error = %e, "cannot save the pay records");
                    }
                    return Err(refusal);
                }
            },
        };
        let id = made.invoice;
        let mut store = guard(&self.store);
        store.set_made(&record.reference, made);
        if let Err(e) = store.save() {
            // Kept in memory: the page works; after a restart, the next opening finds the invoice.
            tracing::warn!(error = %e, invoice = id, "cannot save the pay records");
        }
        tracing::info!(invoice = id, reference = %record.reference, "pay link opened: its invoice is ready");
        Ok(record.token.clone())
    }

    /// Make the invoice of `link` in the wallet, marked as the listener's own.
    fn create(&self, link: &link::Link) -> Result<store::Made, Refused> {
        // Read the clock again: the invoice's own clock starts its time to pay a moment later.
        let left = link
            .expires
            .saturating_sub(ltr_wallet::wallet::now())
            .max(1);
        let (invoice, _) = ltr_wallet_api::methods::make_invoice(
            &*self.service,
            Amount::from_units(link.units),
            Some(&link.reference),
            link.text.as_deref(),
            Some(left),
            Some(MAKER),
        )
        .map_err(|e| {
            tracing::warn!(error = %e.message, "the pay listener could not make an invoice");
            Refused::Unavailable
        })?;
        Ok(made_of(&invoice))
    }

    /// The invoice the listener itself made for the reference of `link` before, if any: never one
    /// made by hand with the same label. Refused when it was for another amount or text.
    fn find_made(&self, link: &link::Link) -> Result<Option<store::Made>, Refused> {
        let w = self.service.wallet().ok_or(Refused::Unavailable)?;
        let g = ltr_wallet_api::methods::lock(&w);
        if !g.db_contents_in_memory() {
            return Err(Refused::Unavailable);
        }
        let Some(i) = g.invoices().values().rev().find(|i| {
            i.maker.as_deref() == Some(MAKER) && i.label.as_deref() == Some(link.reference.as_str())
        }) else {
            return Ok(None);
        };
        if i.amount.units() != link.units || i.message != link.text {
            return Err(refuse_other_terms(&link.reference));
        }
        Ok(Some(made_of(i)))
    }

    /// The invoices this listener made that are open at `now`: unpaid, pending, or underpaid
    /// with time left (and any whose making a stop interrupted, while its link still works).
    fn count_open(&self, now: u64) -> Result<usize, Refused> {
        let made: Vec<Option<store::Made>> = guard(&self.store)
            .records()
            .filter(|r| r.made.is_some() || r.link_expires > now)
            .map(|r| r.made.clone())
            .collect();
        if made.is_empty() {
            return Ok(0);
        }
        let w = self.service.wallet().ok_or(Refused::Unavailable)?;
        let g = ltr_wallet_api::methods::lock(&w);
        if !g.db_contents_in_memory() {
            return Err(Refused::Unavailable);
        }
        let statuses: HashMap<u64, (String, InvoiceState, u64)> = g
            .invoice_statuses(now)
            .into_iter()
            .map(|(i, s)| (i.id, (i.address.to_string(), s.state, i.expires)))
            .collect();
        drop(g);
        Ok(made
            .iter()
            .filter(|m| {
                let Some(m) = m else { return true };
                statuses.get(&m.invoice).is_some_and(|(a, state, expires)| {
                    *a == m.address
                        && match state {
                            InvoiceState::Unpaid | InvoiceState::Pending => true,
                            InvoiceState::Underpaid => now < *expires,
                            _ => false,
                        }
                })
            })
            .count())
    }

    /// The page's view of the invoice behind `token`, or the API's refusal.
    fn view(&self, token: &str, now: u64) -> Result<Value, Response> {
        let record = guard(&self.store)
            .by_token(token)
            .cloned()
            .ok_or_else(not_found)?;
        // Without the node, or with one that lacks the network's newest blocks, the wallet sees no
        // payment: "waiting" would ask for money that may have been paid, and "expired" may be wrong.
        if !self.service.follows_the_node(now) {
            return Err(api_unavailable());
        }
        let made = record.made.clone().ok_or_else(api_unavailable)?;
        let w = self.service.wallet().ok_or_else(api_unavailable)?;
        let g = ltr_wallet_api::methods::lock(&w);
        if !g.db_contents_in_memory() {
            return Err(api_unavailable());
        }
        let (invoice, status) = g.invoice_status(made.invoice, now).ok_or_else(not_found)?;
        let dropped = status.received < invoice.amount && g.invoice_payment_dropped(&invoice);
        drop(g);
        if invoice.address.to_string() != made.address {
            return Err(not_found());
        }
        let state = match status.state {
            InvoiceState::Unpaid => "waiting",
            InvoiceState::Pending => "mempool",
            InvoiceState::Paid if status.confirmations >= self.needed => "confirmed",
            InvoiceState::Paid => "confirming",
            InvoiceState::Underpaid => "underpaid",
            InvoiceState::Overpaid => "overpaid",
            InvoiceState::Expired => "expired",
        };
        let return_url = self
            .config
            .return_url
            .as_ref()
            .map(|u| u.replace("{reference}", &link::encode(&record.reference)));
        let mut digest = Sha256::new();
        digest.update(
            format!(
                "{state}|{dropped}|{}|{}|{}|{}|{}",
                status.state.as_str(),
                status.late,
                status.received.units(),
                status.unconfirmed.units(),
                status.confirmations
            )
            .as_bytes(),
        );
        let version = hex::encode(digest.finalize().get(..8).unwrap_or_default());
        Ok(json!({
            "state": state,
            "status": status.state.as_str(),
            "late": status.late,
            "network": self.service.network().name(),
            "amount": invoice.amount.to_string(),
            "amount_units": invoice.amount.units(),
            "received": status.received.to_string(),
            "received_units": status.received.units(),
            "unconfirmed_units": status.unconfirmed.units(),
            "dropped": dropped,
            "address": invoice.address.to_string(),
            "uri": invoice.uri().to_string(),
            "created": invoice.created,
            "expires": invoice.expires,
            "now": now,
            "confirmations": status.confirmations,
            "confirmations_needed": self.needed,
            "reference": record.reference,
            "text": record.text,
            "shop_name": self.config.shop_name,
            "return_url": return_url,
            "version": version,
        }))
    }
}

fn random_token() -> Option<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).ok()?;
    Some(hex::encode(b))
}

/// The invoice as the records name it.
fn made_of(i: &ltr_wallet::Invoice) -> store::Made {
    store::Made {
        invoice: i.id,
        address: i.address.to_string(),
    }
}

/// The refusal of a link whose reference has an invoice for another amount or text.
fn refuse_other_terms(reference: &str) -> Refused {
    tracing::warn!(%reference, "refused a pay link: its reference already has a payment request for another amount or text");
    Refused::OtherTerms
}

/// A page token's form: 64 lower-case hex characters.
fn is_token(s: &str) -> bool {
    is_key(s)
}

/// Escape text for HTML.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The heading of a page for a link that will not work, however often it is tried.
const CANNOT_BE_USED: &str = "This payment link cannot be used";
/// The heading of a page for something that may work later.
const TRY_LATER: &str = "Please try again later";

/// A plain page (no script, no style) that says why nothing is shown.
pub fn error_page(status: StatusCode, message: &str) -> Response {
    let title = if status.is_server_error() {
        TRY_LATER
    } else {
        CANNOT_BE_USED
    };
    plain_page(status, ("en", "ltr"), title, message)
}

/// The plain page that says `why` in the language the request's browser asks for.
fn refusal_page(why: Refused, headers: &HeaderMap) -> Response {
    let asked = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok());
    let words = refused::in_language(asked);
    let (title, message) = words.of(why);
    plain_page(why.status(), (words.lang, words.dir()), title, message)
}

fn plain_page(
    status: StatusCode,
    (lang, dir): (&str, &str),
    title: &str,
    message: &str,
) -> Response {
    let body = format!(
        "<!doctype html>\n<html lang=\"{lang}\" dir=\"{dir}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title></head><body><main><h1>{title}</h1><p>{}</p></main></body></html>\n",
        escape(message)
    );
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response()
}

fn api_error(status: StatusCode, reason: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({ "error": message, "reason": reason })),
    )
        .into_response()
}

fn not_found() -> Response {
    api_error(
        StatusCode::NOT_FOUND,
        "not_found",
        "There is no payment request at this address.",
    )
}

fn api_unavailable() -> Response {
    api_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "The payment request cannot be shown right now. Please try again in a moment.",
    )
}

/// Whether `ip` is in the network `net`/`prefix`.
fn in_network(ip: IpAddr, (net, prefix): (IpAddr, u8)) -> bool {
    let (a, b, bits) = match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (u128::from(a.to_bits()), u128::from(b.to_bits()), 32),
        (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits(), b.to_bits(), 128),
        _ => return false,
    };
    let keep = u32::from(prefix.min(bits));
    if keep == 0 {
        return true;
    }
    let shift = u32::from(bits) - keep;
    a >> shift == b >> shift
}

/// The client a request comes from: its IP address (an IPv6 address by its /64), or, when the
/// connection comes from this computer or a `trusted` proxy (the shop's reverse proxy), the last
/// address the proxy put in `X-Forwarded-For`.
fn client_key(peer: Option<SocketAddr>, headers: &HeaderMap, trusted: &[(IpAddr, u8)]) -> String {
    let forwarded = || {
        headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .next_back()
            .and_then(|s| s.trim().parse::<IpAddr>().ok())
    };
    // On a dual-stack socket an IPv4 proxy shows as ::ffff:a.b.c.d.
    let ip = match peer.map(|p| p.ip().to_canonical()) {
        Some(ip) if ip.is_loopback() || trusted.iter().any(|t| in_network(ip, *t)) => {
            forwarded().unwrap_or(ip)
        }
        Some(ip) => ip,
        None => forwarded().unwrap_or(IpAddr::from([0, 0, 0, 0])),
    };
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                v4.to_string()
            } else {
                let [a, b, c, d, ..] = v6.segments();
                format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
            }
        }
    }
}

/// The peer address of a connection, recorded by [`serve`].
#[derive(Clone, Copy, Debug)]
pub struct Peer(pub SocketAddr);

impl Connected<IncomingStream<'_, Limited>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Limited>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// Every request, before its route: it must name this listener in `Host`, be a `GET` or `HEAD`
/// without a body and with a target of at most `--pay-max-request-bytes`, and stay within its
/// client's rate.
async fn check(State(pay): State<Arc<Pay>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host_ok = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| {
            let h = h.to_ascii_lowercase();
            // Some proxies pass the scheme's own port on.
            h == pay.config.public_host
                || h.strip_prefix(pay.config.public_host.as_str())
                    == Some(default_port(&pay.config.public_url))
                || matches!(crate::web::host_name(&h), "127.0.0.1" | "localhost" | "::1")
        });
    if !host_ok {
        return error_page(StatusCode::MISDIRECTED_REQUEST, "Unknown host.");
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return (
            [(header::ALLOW, "GET, HEAD")],
            error_page(
                StatusCode::METHOD_NOT_ALLOWED,
                "Only GET and HEAD are answered here.",
            ),
        )
            .into_response();
    }
    let target = req.uri().path_and_query().map_or(0, |pq| pq.as_str().len());
    if target > pay.config.max_request {
        return error_page(StatusCode::URI_TOO_LONG, "The address is too long.");
    }
    let has_body = headers.contains_key(header::TRANSFER_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|v| v.as_bytes() != b"0");
    if has_body {
        return error_page(
            StatusCode::PAYLOAD_TOO_LARGE,
            "No request here may carry a body.",
        );
    }
    let peer = req.extensions().get::<ConnectInfo<Peer>>().map(|c| c.0.0);
    let client = client_key(peer, headers, &pay.config.trusted_proxies);
    if !guard(&pay.clients).allow(&client, Instant::now()) {
        return refusal_page(Refused::TooMany, headers);
    }
    next.run(req).await
}

/// The headers of every answer: the CSP, no sniffing, no referrer (the page's address carries its
/// token), no framing but by `--pay-frame-ancestor`, no caching unless the route set its own.
async fn headers(State(pay): State<Arc<Pay>>, mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, pay.csp.clone());
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if pay.config.frame_ancestor.is_none() {
        h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    h.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=()"),
    );
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    r
}

/// `GET /pay?…`: open a signed link. A valid one leads (303) to its invoice's page, made now or
/// earlier for the same reference; any other gets a plain page saying why, and nothing is made.
async fn open_link(
    State(pay): State<Arc<Pay>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let now = ltr_wallet::wallet::now();
    let link = match link::verify(&pay.key, query.as_deref().unwrap_or(""), now) {
        Ok(l) => l,
        Err(e) => {
            let page = match e {
                link::LinkError::Expired => refusal_page(Refused::Expired, &headers),
                link::LinkError::BadSignature => error_page(StatusCode::FORBIDDEN, &e.to_string()),
                _ => error_page(StatusCode::BAD_REQUEST, &e.to_string()),
            };
            tracing::info!(reason = %e, status = page.status().as_u16(), "refused a pay link");
            return page;
        }
    };
    let p = Arc::clone(&pay);
    match tokio::task::spawn_blocking(move || p.open(&link, now)).await {
        Ok(Ok(token)) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, format!("/i/{token}"))],
        )
            .into_response(),
        Ok(Err(why)) => refusal_page(why, &headers),
        Err(_) => error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong. Please try again.",
        ),
    }
}

/// The `wait` parameter of an invoice request: a `version` the page already shows.
fn wait_param(query: Option<&str>) -> Result<Option<String>, Response> {
    let mut wait = None;
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        match pair.split_once('=') {
            Some(("wait", v))
                if v.len() == 16 && v.bytes().all(|b| b.is_ascii_hexdigit()) && wait.is_none() =>
            {
                wait = Some(v.to_ascii_lowercase());
            }
            _ => {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "The only parameter is wait=<version>.",
                ));
            }
        }
    }
    Ok(wait)
}

/// `GET /api/invoice/<token>[?wait=<version>]`: the invoice behind a page token. With `wait`, the
/// answer is held until the invoice's `version` differs from it, a sync ends with it unchanged
/// past [`LONG_POLL`], or it expires; the wallet is read again only after a sync (or at the
/// expiry), never on a timer of its own. At most [`MAX_WAITS_PER_TOKEN`] are held for one token and
/// half the connections in all; past that the answer is given at once.
async fn invoice_api(
    State(pay): State<Arc<Pay>>,
    UrlPath(token): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    // An unknown token is refused before it is counted: only the listener's own tokens take a place
    // in the per-token table, so a stranger's guesses never crowd a customer out of it.
    if !is_token(&token) || guard(&pay.store).by_token(&token).is_none() {
        return not_found();
    }
    if !guard(&pay.tokens).allow(&token, Instant::now()) {
        return api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many requests for this payment request. Please wait a moment.",
        );
    }
    let wait = match wait_param(query.as_deref()) {
        Ok(w) => w,
        Err(r) => return r,
    };
    // Without a free place the answer is given at once, as without `wait`. The place is given back
    // when this request ends, also when its client goes away.
    let slot = wait.as_ref().and_then(|_| pay.take_wait(&token));
    let deadline = tokio::time::Instant::now() + LONG_POLL;
    let mut syncs = pay.service.syncs();
    let mut settled = false;
    loop {
        let now = ltr_wallet::wallet::now();
        let (p, t) = (Arc::clone(&pay), token.clone());
        let view = match tokio::task::spawn_blocking(move || p.view(&t, now)).await {
            Ok(Ok(v)) => v,
            Ok(Err(r)) => return r,
            Err(_) => return api_unavailable(),
        };
        let unchanged = wait
            .as_deref()
            .is_some_and(|w| view.get("version").and_then(Value::as_str) == Some(w));
        // The block that takes a payment out of the mempool can come while a sync reads it: the
        // payment then looks gone until the next sync, which the same block starts. Look once more
        // before a customer is told that it has not arrived.
        if !unchanged
            && !settled
            && slot.is_some()
            && view.get("dropped") == Some(&Value::Bool(true))
        {
            settled = true;
            tokio::time::sleep(DROPPED_SETTLE).await;
            continue;
        }
        settled &= !unchanged;
        if !unchanged || slot.is_none() || tokio::time::Instant::now() >= deadline {
            return axum::Json(view).into_response();
        }
        // Look again after the next sync, at the expiry (which no sync marks), or at the end.
        let mut until = deadline;
        if view.get("state").and_then(Value::as_str) == Some("waiting")
            && let Some(left) = view
                .get("expires")
                .and_then(Value::as_u64)
                .and_then(|e| e.checked_sub(now))
        {
            until = until
                .min(tokio::time::Instant::now() + Duration::from_secs(left.saturating_add(1)));
        }
        tokio::select! {
            changed = syncs.changed() => {
                if changed.is_err() {
                    tokio::time::sleep_until(until).await;
                }
            }
            () = tokio::time::sleep_until(until) => {}
        }
    }
}

/// `GET /i/<token>`: the page. It reads its invoice from the API itself.
async fn page(UrlPath(token): UrlPath<String>) -> Response {
    if !is_token(&token) {
        return error_page(
            StatusCode::NOT_FOUND,
            "There is no payment request at this address.",
        );
    }
    match files::index() {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        // Only a debug build under test runs without its page (files::check).
        None => error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "The payment page cannot be shown right now.",
        ),
    }
}

/// Any other `GET`: one of the page's files (not `index.html`, which is served at `/i/<token>`).
async fn static_file(uri: axum::http::Uri) -> Response {
    // Exactly one leading slash: `//pay.js` is another address, not this file.
    let path = uri.path().strip_prefix('/').unwrap_or_default();
    match files::get(path) {
        Some(bytes) if path != "index.html" => {
            let cache = if path.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            (
                [
                    (header::CONTENT_TYPE, ltr_rpc::web::content_type(path)),
                    (header::CACHE_CONTROL, cache),
                ],
                bytes,
            )
                .into_response()
        }
        _ => error_page(StatusCode::NOT_FOUND, "Nothing is here."),
    }
}

/// The pay listener's routes: `GET /pay` (a signed link), `GET /i/<token>` (the page),
/// `GET /api/invoice/<token>` (its invoice) and the page's files. Nothing else.
pub fn router(pay: Arc<Pay>) -> Router {
    Router::new()
        .route(link::PATH, get(open_link))
        .route("/i/{token}", get(page))
        .route("/api/invoice/{token}", get(invoice_api))
        .fallback(static_file)
        .layer(middleware::from_fn_with_state(Arc::clone(&pay), check))
        .layer(middleware::map_response_with_state(
            Arc::clone(&pay),
            headers,
        ))
        .with_state(pay)
}

/// A TCP listener that holds at most `--pay-max-connections` connections: the next one is
/// accepted only when one closes. Each connection closes after [`IDLE_TIMEOUT`] without a byte
/// from the client, and [`CONNECTION_LIFETIME`] after it opened.
pub struct Limited {
    inner: TcpListener,
    permits: Arc<Semaphore>,
}

impl Limited {
    /// Limit `inner` to `max` connections at once.
    pub fn new(inner: TcpListener, max: usize) -> Self {
        Self {
            inner,
            permits: Arc::new(Semaphore::new(max.max(1))),
        }
    }
}

/// One connection of [`Limited`], holding its place until it closes.
pub struct LimitedIo {
    io: TcpStream,
    idle: Pin<Box<tokio::time::Sleep>>,
    end: Pin<Box<tokio::time::Sleep>>,
    _permit: OwnedSemaphorePermit,
}

impl LimitedIo {
    fn timed_out(&mut self, cx: &mut Context<'_>) -> bool {
        self.idle.as_mut().poll(cx).is_ready() || self.end.as_mut().poll(cx).is_ready()
    }
}

fn timed_out_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "the connection was idle or open too long",
    )
}

impl AsyncRead for LimitedIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        match Pin::new(&mut this.io).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    this.idle
                        .as_mut()
                        .reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
                }
                Poll::Ready(Ok(()))
            }
            Poll::Pending if this.timed_out(cx) => Poll::Ready(Err(timed_out_error())),
            other => other,
        }
    }
}

impl AsyncWrite for LimitedIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.io).poll_write(cx, buf) {
            Poll::Pending if this.end.as_mut().poll(cx).is_ready() => {
                Poll::Ready(Err(timed_out_error()))
            }
            other => other,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

impl Listener for Limited {
    type Io = LimitedIo;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let Ok(permit) = Arc::clone(&self.permits).acquire_owned().await else {
                // The semaphore is never closed; wait rather than spin if it were.
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            match self.inner.accept().await {
                Ok((io, addr)) => {
                    let now = tokio::time::Instant::now();
                    return (
                        LimitedIo {
                            io,
                            idle: Box::pin(tokio::time::sleep_until(now + IDLE_TIMEOUT)),
                            end: Box::pin(tokio::time::sleep_until(now + CONNECTION_LIFETIME)),
                            _permit: permit,
                        },
                        addr,
                    );
                }
                Err(e) => {
                    tracing::debug!(error = %e, "pay listener: accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// Serve the pay listener on `listener` until `shutdown` completes.
pub async fn serve(
    listener: TcpListener,
    pay: Arc<Pay>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let max = pay.config.max_connections;
    axum::serve(
        Limited::new(listener, max),
        router(pay).into_make_service_with_connect_info::<Peer>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::too_many_lines)]
    use std::io::{Read as _, Write as _};

    use ltr_primitives::Network;
    use ltr_wallet::file::KdfParams;
    use ltr_wallet::{Mnemonic, Wallet, WalletOptions};

    use super::*;
    use crate::offline::OfflineNode;
    use crate::service::{ServiceConfig, SyncStatus};

    const NET: Network = Network::Regtest;
    const TEST_KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";

    fn wallet_options() -> WalletOptions {
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 30,
            ..WalletOptions::default()
        }
    }

    /// An offline regtest service in `dir`, with a new wallet when `wallet` is true.
    fn service_in(dir: &Path, wallet: bool) -> Arc<Service> {
        let config = ServiceConfig {
            network: NET,
            dir: dir.to_owned(),
            options: wallet_options(),
            poll: Duration::from_secs(60),
        };
        let svc = Arc::new(Service::open(config, OfflineNode::new(NET)).unwrap());
        synced(&svc, 0);
        if wallet {
            let w = Wallet::create(
                dir,
                NET,
                "a pay password",
                &Mnemonic::from_entropy(&[7; 32]),
                "",
                0,
                wallet_options(),
            )
            .unwrap();
            svc.install(w);
        }
        svc
    }

    /// The status after a sync that succeeded `ago` seconds before now.
    fn synced(svc: &Service, ago: u64) {
        svc.set_status(SyncStatus {
            last_synced: Some(ltr_wallet::wallet::now() - ago),
            at_network_tip: Some(Ok(())),
            ..SyncStatus::default()
        });
    }

    fn pay_of(service: Arc<Service>, config: PayConfig) -> Arc<Pay> {
        Arc::new(Pay::new(service, Zeroizing::new(TEST_KEY.to_owned()), config).unwrap())
    }

    /// A pay listener served on a loopback port, for as long as this lives.
    struct Served {
        port: u16,
        pay: Arc<Pay>,
        _rt: tokio::runtime::Runtime,
    }

    fn serve_pay(pay: Arc<Pay>) -> Served {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(serve(listener, Arc::clone(&pay), std::future::pending()));
        Served { port, pay, _rt: rt }
    }

    /// Send `request` as it is on a new connection: the first status and everything answered.
    fn raw(port: u16, request: &[u8]) -> (u16, String) {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(40))).unwrap();
        let _ = s.write_all(request);
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let text = String::from_utf8_lossy(&out).into_owned();
        let status = text
            .split(' ')
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        (status, text)
    }

    fn get(port: u16, target: &str) -> (u16, String) {
        raw(
            port,
            format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
    }

    /// A header of an answer (the first one's), by its lower-case name.
    fn header_of(answer: &str, name: &str) -> Option<String> {
        let head = answer.split("\r\n\r\n").next()?;
        head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_owned())
        })
    }

    fn body_of(answer: &str) -> &str {
        answer.split_once("\r\n\r\n").map_or("", |(_, b)| b)
    }

    fn signed(reference: &str, units: u64) -> String {
        let l = link::Link {
            units,
            reference: reference.into(),
            expires: ltr_wallet::wallet::now() + 3_600,
            text: None,
        };
        format!("{}?{}", link::PATH, link::query(TEST_KEY, &l))
    }

    /// Open a link over HTTP: the page token it leads to.
    fn open_over_http(port: u16, reference: &str) -> String {
        let (status, a) = get(port, &signed(reference, 5_000));
        assert_eq!(status, 303, "{a}");
        header_of(&a, "location")
            .unwrap()
            .strip_prefix("/i/")
            .unwrap()
            .to_owned()
    }

    fn invoice_count(pay: &Pay) -> usize {
        let w = pay.service.wallet().unwrap();
        ltr_wallet_api::methods::lock(&w).invoices().len()
    }

    #[test]
    fn nothing_but_the_pay_routes_answer_whatever_the_shape_of_the_request() {
        let tmp = tempfile::tempdir().unwrap();
        let config = PayConfig::new("https://pay.example.com").unwrap();
        let s = serve_pay(pay_of(service_in(tmp.path(), true), config));
        let p = s.port;
        let link = signed("r-1", 5_000);
        // One of the page's files.
        let file = files::served()
            .iter()
            .map(|(n, _)| *n)
            .find(|n| *n != "index.html")
            .unwrap();
        let req = |line: &str, extra: &str| {
            format!("{line}\r\nHost: 127.0.0.1\r\n{extra}Connection: close\r\n\r\n")
        };
        // Answered by the listener's own checks, each with its headers; nothing is made.
        let cases: Vec<(String, u16, &str)> = vec![
            (
                req(&format!("POST {link} HTTP/1.1"), "Content-Length: 0\r\n"),
                405,
                "POST of a valid link",
            ),
            (
                format!(
                    "{}{}",
                    req(
                        "POST / HTTP/1.1",
                        "Content-Type: application/json\r\nContent-Length: 2\r\n"
                    ),
                    "{}"
                ),
                405,
                "a JSON-RPC post",
            ),
            (req("OPTIONS * HTTP/1.1", ""), 405, "OPTIONS *"),
            (req("TRACE / HTTP/1.1", ""), 405, "TRACE"),
            (req("DELETE /api/session HTTP/1.1", ""), 405, "DELETE"),
            (
                format!(
                    "{}0\r\n\r\n",
                    req(
                        &format!("GET /{file} HTTP/1.1"),
                        "Transfer-Encoding: chunked\r\n"
                    )
                ),
                413,
                "a chunked body",
            ),
            (
                format!(
                    "{}hello",
                    req(&format!("GET /{file} HTTP/1.1"), "Content-Length: 5\r\n")
                ),
                413,
                "a body",
            ),
            (
                format!("GET /{file} HTTP/1.0\r\n\r\n"),
                421,
                "HTTP/1.0 without Host",
            ),
            (
                format!("GET /{file} HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n"),
                421,
                "another Host",
            ),
            (
                req("GET http://127.0.0.1/api/rpc HTTP/1.1", ""),
                404,
                "absolute form",
            ),
            (
                req(
                    &format!("GET {} HTTP/1.1", link.replacen("/pay", "/%70ay", 1)),
                    "",
                ),
                404,
                "percent-encoded route",
            ),
            (
                req(&format!("GET /{link} HTTP/1.1"), ""),
                404,
                "double slash",
            ),
            (
                req(&format!("GET //{file} HTTP/1.1"), ""),
                404,
                "double slash file",
            ),
            (req("GET /i/../api/rpc HTTP/1.1", ""), 404, "dot segments"),
            (
                req("GET /api/invoice/%2e%2e/%2e%2e/api/rpc HTTP/1.1", ""),
                404,
                "encoded dot segments",
            ),
            (
                req("GET /index.html HTTP/1.1", ""),
                404,
                "the page without a token",
            ),
            (req("GET /api/invoices HTTP/1.1", ""), 404, "a list"),
            (req("GET /api/session HTTP/1.1", ""), 404, "a session"),
            (
                req(&format!("GET /{file}/ HTTP/1.1"), ""),
                404,
                "a file as a directory",
            ),
            (
                req(&format!("GET /pay?{} HTTP/1.1", "x".repeat(5_000)), ""),
                414,
                "a long target",
            ),
        ];
        for (request, want, what) in &cases {
            let (status, a) = raw(p, request.as_bytes());
            assert_eq!(status, *want, "{what}: {a}");
            for h in [
                "content-security-policy",
                "x-content-type-options",
                "cache-control",
            ] {
                assert!(header_of(&a, h).is_some(), "{what}: no {h}: {a}");
            }
            assert_eq!(
                header_of(&a, "cache-control").unwrap(),
                "no-store",
                "{what}"
            );
            assert!(header_of(&a, "set-cookie").is_none(), "{what}");
            if *want == 405 {
                assert_eq!(header_of(&a, "allow").unwrap(), "GET, HEAD", "{what}");
            }
            assert!(
                header_of(&a, "content-type")
                    .unwrap()
                    .starts_with("text/html"),
                "{what}"
            );
        }
        // Shapes hyper itself refuses before any route: never a 200.
        let refused = [
            (
                req(
                    &format!("GET /{file} HTTP/1.1"),
                    "Content-Length: 0\r\nContent-Length: 5\r\n",
                ),
                "two lengths",
            ),
            (
                format!(
                    "{}0\r\n\r\n",
                    req(
                        &format!("GET /{file} HTTP/1.1"),
                        "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n"
                    )
                ),
                "a length and chunks",
            ),
            (
                req(
                    &format!("GET /{file} HTTP/1.1"),
                    &format!("X-Big: {}\r\n", "a".repeat(600_000)),
                ),
                "an oversized header",
            ),
            (
                req(&format!("GET /{file} HTTP/1.1"), &"X-A: 1\r\n".repeat(200)),
                "too many headers",
            ),
        ];
        for (request, what) in &refused {
            let (status, a) = raw(p, request.as_bytes());
            assert!(
                [0, 400, 413, 431].contains(&status),
                "{what}: {status} {}",
                a.chars().take(300).collect::<String>()
            );
        }
        // Two requests in one: both are this listener's to answer.
        let (_, both) = raw(
            p,
            format!(
                "GET /{file} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n{}",
                req("GET /api/rpc HTTP/1.1", "")
            )
            .as_bytes(),
        );
        assert!(both.starts_with("HTTP/1.1 200"), "{both}");
        assert!(both.contains("HTTP/1.1 404"), "{both}");
        assert_eq!(invoice_count(&s.pay), 0, "nothing made");

        // The link itself, then HEAD of its page: headers only.
        let token = open_over_http(p, "r-1");
        let (status, a) = raw(p, req(&format!("HEAD /i/{token} HTTP/1.1"), "").as_bytes());
        assert_eq!(status, 200, "{a}");
        assert!(body_of(&a).is_empty(), "{a}");
        assert_eq!(header_of(&a, "cache-control").unwrap(), "no-store");
        assert_eq!(header_of(&a, "referrer-policy").unwrap(), "no-referrer");
        assert_eq!(invoice_count(&s.pay), 1);
    }

    #[test]
    fn unknown_tokens_never_count_against_a_customers_page() {
        let tmp = tempfile::tempdir().unwrap();
        let config = PayConfig::new("https://pay.example.com").unwrap();
        let s = serve_pay(pay_of(service_in(tmp.path(), true), config));
        for _ in 0..3 {
            let (status, _) = get(s.port, &format!("/api/invoice/{}", random_token().unwrap()));
            assert_eq!(status, 404);
        }
        assert!(
            guard(&s.pay.tokens).map.is_empty(),
            "a stranger's made-up tokens would fill the per-token table"
        );
        let token = open_over_http(s.port, "r-1");
        assert_eq!(get(s.port, &format!("/api/invoice/{token}")).0, 200);
        assert_eq!(guard(&s.pay.tokens).map.len(), 1);
    }

    #[test]
    fn long_polls_are_held_two_per_token_and_half_the_connections_in_all() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = PayConfig::new("https://pay.example.com").unwrap();
        config.max_connections = 4;
        let s = serve_pay(pay_of(service_in(tmp.path(), true), config));
        let p = s.port;
        let version = |token: &str| {
            let (status, a) = get(p, &format!("/api/invoice/{token}"));
            assert_eq!(status, 200, "{a}");
            let v: Value = serde_json::from_str(body_of(&a)).unwrap();
            v["version"].as_str().unwrap().to_owned()
        };
        let a = open_over_http(p, "r-a");
        let b = open_over_http(p, "r-b");
        let (va, vb) = (version(&a), version(&b));
        for _ in 0..MAX_WAITS_PER_TOKEN {
            let target = format!("/api/invoice/{a}?wait={va}");
            std::thread::spawn(move || get(p, &target));
        }
        let start = Instant::now();
        while guard(&s.pay.waits).total < MAX_WAITS_PER_TOKEN {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the long-polls were not held"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // A third on the same token, and one on another token past the total: answered at once.
        for (token, v) in [(&a, &va), (&b, &vb)] {
            let start = Instant::now();
            let (status, ans) = get(p, &format!("/api/invoice/{token}?wait={v}"));
            assert_eq!(status, 200, "{ans}");
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "held: {:?}",
                start.elapsed()
            );
        }
        assert_eq!(guard(&s.pay.waits).total, MAX_WAITS_PER_TOKEN);
    }

    #[test]
    fn racing_openings_make_one_invoice_per_reference_and_keep_to_the_rate() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = PayConfig::new("https://pay.example.com").unwrap();
        config.per_minute = 5;
        let pay = pay_of(service_in(tmp.path(), true), config);
        let now = ltr_wallet::wallet::now();
        let link_of = |reference: String| link::Link {
            units: 5_000,
            reference,
            expires: now + 3_600,
            text: None,
        };
        // One reference opened by many at once: one invoice, one token.
        let same: Vec<_> = (0..8)
            .map(|_| {
                let (p, l) = (Arc::clone(&pay), link_of("same".into()));
                std::thread::spawn(move || p.open(&l, now).unwrap())
            })
            .collect();
        let tokens: std::collections::HashSet<String> =
            same.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(tokens.len(), 1);
        assert_eq!(invoice_count(&pay), 1);
        // Many references at once: no more than the rate allows (one is made already).
        let many: Vec<_> = (0..12)
            .map(|i| {
                let (p, l) = (Arc::clone(&pay), link_of(format!("r-{i}")));
                std::thread::spawn(move || p.open(&l, now).is_ok())
            })
            .collect();
        let made = many
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|made| *made)
            .count();
        assert_eq!(made, 4);
        assert_eq!(invoice_count(&pay), 5);
    }

    #[test]
    fn a_stop_while_an_invoice_was_being_made_never_makes_a_second_one() {
        let tmp = tempfile::tempdir().unwrap();
        let now = ltr_wallet::wallet::now();
        let svc = service_in(tmp.path(), true);
        let pending = |reference: &str, token: &str| Record {
            reference: reference.into(),
            token: token.into(),
            made: None,
            units: 5_000,
            text: Some("Tea".into()),
            link_expires: now + 3_600,
            created: now,
        };
        let link_of = |reference: &str| link::Link {
            units: 5_000,
            reference: reference.into(),
            expires: now + 3_600,
            text: Some("Tea".into()),
        };
        // As a stop leaves them: one record whose invoice was made, one whose invoice was not.
        let pay = pay_of(svc, PayConfig::new("https://pay.example.com").unwrap());
        let made = pay.create(&link_of("r-1")).unwrap();
        guard(&pay.store)
            .add(pending("r-1", &"1".repeat(64)), now)
            .unwrap();
        guard(&pay.store)
            .add(pending("r-2", &"2".repeat(64)), now)
            .unwrap();
        assert_eq!(pay.open(&link_of("r-1"), now).unwrap(), "1".repeat(64));
        assert_eq!(invoice_count(&pay), 1, "the invoice made before the stop");
        let r1 = guard(&pay.store).by_reference("r-1").cloned().unwrap();
        assert_eq!(r1.made.unwrap().invoice, made.invoice);
        assert_eq!(pay.open(&link_of("r-2"), now).unwrap(), "2".repeat(64));
        assert_eq!(invoice_count(&pay), 2, "made now");
        for _ in 0..3 {
            assert_eq!(pay.open(&link_of("r-1"), now).unwrap(), "1".repeat(64));
            assert_eq!(pay.open(&link_of("r-2"), now).unwrap(), "2".repeat(64));
        }
        assert_eq!(invoice_count(&pay), 2);
        // An interrupted record holds an open place only while its link can still complete it.
        let open = pay.count_open(now).unwrap();
        let mut interrupted = pending("r-4", &"4".repeat(64));
        guard(&pay.store).add(interrupted.clone(), now).unwrap();
        assert_eq!(pay.count_open(now).unwrap(), open + 1);
        interrupted.link_expires = now;
        guard(&pay.store).add(interrupted, now).unwrap();
        assert_eq!(pay.count_open(now).unwrap(), open);
        guard(&pay.store).remove("r-4");
        guard(&pay.store).save().unwrap();
        // Both kept on disk with their invoices.
        let st = Store::open(tmp.path()).unwrap();
        assert!(st.records().all(|r| r.made.is_some()));
        // No wallet: the record made for a new link is dropped again, and nothing is left behind.
        let tmp2 = tempfile::tempdir().unwrap();
        let bare = pay_of(
            service_in(tmp2.path(), false),
            PayConfig::new("https://pay.example.com").unwrap(),
        );
        let e = bare.open(&link_of("r-3"), now).unwrap_err();
        assert_eq!(e, Refused::Unavailable);
        assert!(guard(&bare.store).is_empty());
        assert!(Store::open(tmp2.path()).unwrap().is_empty());
    }

    /// A payment that is out of the mempool because its block has just come looks gone for the
    /// moment until the next sync: a waiting request looks once more before it says so. One that
    /// stays gone is told.
    #[test]
    fn a_payment_gone_for_a_moment_is_not_told_as_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let served = serve_pay(pay_of(
            service_in(tmp.path(), true),
            PayConfig::new("https://pay.example.com").unwrap(),
        ));
        let token = open_over_http(served.port, "r-1");
        let view = |query: &str| -> Value {
            let (status, answer) = get(served.port, &format!("/api/invoice/{token}{query}"));
            assert_eq!(status, 200, "{answer}");
            serde_json::from_str(body_of(&answer)).unwrap()
        };
        let address: ltr_primitives::Address =
            view("")["address"].as_str().unwrap().parse().unwrap();
        let tx = ltr_primitives::Transaction {
            version: 2,
            inputs: vec![ltr_primitives::TxIn {
                prevout: ltr_primitives::OutPoint::new("05".repeat(32).parse().unwrap(), 0),
                sequence: 0xFFFF_FFFE,
                witness: ltr_primitives::Witness::default(),
            }],
            outputs: vec![ltr_primitives::TxOut {
                value: Amount::from_units(5_000),
                lock: address.lock(),
            }],
            lock_time: 0,
        };
        let wallet = served.pay.service.wallet().unwrap();
        // What a sync finds in the node's mempool: the payment, or nothing.
        let mempool = move |inside: bool| {
            let mut g = ltr_wallet_api::methods::lock(&wallet);
            let present = inside.then(|| tx.txid()).into_iter().collect();
            let read = g.begin_mempool_read();
            g.update_mempool(
                read,
                &present,
                inside.then(|| tx.clone()).into_iter().collect(),
            )
            .unwrap();
        };
        mempool(true);
        let seen = view("");
        assert_eq!(
            (&seen["state"], &seen["dropped"]),
            (&json!("mempool"), &json!(false))
        );
        let wait = format!("?wait={}", seen["version"].as_str().unwrap());
        // Gone when the request comes, back 300 ms later, gone for good after 2.5 s.
        mempool(false);
        let svc = Arc::clone(&served.pay.service);
        let later = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            mempool(true);
            std::thread::sleep(Duration::from_millis(2_200));
            mempool(false);
            synced(&svc, 0);
        });
        let start = Instant::now();
        let told = view(&wait);
        let after = start.elapsed();
        later.join().unwrap();
        assert_eq!(
            (&told["state"], &told["dropped"]),
            (&json!("waiting"), &json!(true))
        );
        assert!(
            after > Duration::from_millis(2_400),
            "told while it was only gone for a moment: {after:?}"
        );
    }

    /// An invoice the shop made by hand with an order's reference, amount and text is not the one
    /// a stop left behind: it may be another customer's, on another page or a piece of paper.
    #[test]
    fn an_invoice_made_by_hand_is_never_taken_for_the_listeners_own() {
        let tmp = tempfile::tempdir().unwrap();
        let now = ltr_wallet::wallet::now();
        let pay = pay_of(
            service_in(tmp.path(), true),
            PayConfig::new("https://pay.example.com").unwrap(),
        );
        let by_hand = crate::methods::call(
            &pay.service,
            "createinvoice",
            &json!({"amount": "0.00005", "label": "r-1", "message": "Tea", "expires_in": 3_600}),
        )
        .unwrap();
        guard(&pay.store)
            .add(
                Record {
                    reference: "r-1".into(),
                    token: "1".repeat(64),
                    made: None,
                    units: 5_000,
                    text: Some("Tea".into()),
                    link_expires: now + 3_600,
                    created: now,
                },
                now,
            )
            .unwrap();
        let link = link::Link {
            units: 5_000,
            reference: "r-1".into(),
            expires: now + 3_600,
            text: Some("Tea".into()),
        };
        assert_eq!(pay.open(&link, now).unwrap(), "1".repeat(64));
        let r1 = guard(&pay.store).by_reference("r-1").cloned().unwrap();
        assert_ne!(json!(r1.made.unwrap().invoice), by_hand["id"]);
        assert_eq!(invoice_count(&pay), 2, "an invoice of its own");
    }

    /// The listener's records go 30 days after their links; the invoices stay in the wallet. A
    /// reference signed again after that leads to its invoice (paid, perhaps), and never makes a
    /// second one that asks for the money again.
    #[test]
    fn a_reference_signed_again_after_its_record_is_gone_never_makes_a_second_invoice() {
        let tmp = tempfile::tempdir().unwrap();
        let now = ltr_wallet::wallet::now();
        let pay = pay_of(
            service_in(tmp.path(), true),
            PayConfig::new("https://pay.example.com").unwrap(),
        );
        let link = |units: u64, text: Option<&str>, expires: u64| link::Link {
            units,
            reference: "r-1".into(),
            expires,
            text: text.map(str::to_owned),
        };
        let token = pay.open(&link(5_000, None, now + 60), now).unwrap();
        let first = guard(&pay.store).by_token(&token).cloned().unwrap().made;
        let later = now + 60 + 31 * 86_400;
        // The clock of this test: the wallet has gone on following its node.
        pay.service.set_status(SyncStatus {
            last_synced: Some(later),
            at_network_tip: Some(Ok(())),
            ..SyncStatus::default()
        });
        assert_eq!(guard(&pay.store).prune(later), 1, "its record is gone");
        assert!(guard(&pay.store).is_empty());
        for (units, text) in [(6_000, None), (5_000, Some("Tea"))] {
            let e = pay.open(&link(units, text, later + 60), later).unwrap_err();
            assert_eq!(e, Refused::OtherTerms, "another amount or text");
        }
        assert!(guard(&pay.store).is_empty(), "nothing kept for a refusal");
        let again = pay.open(&link(5_000, None, later + 60), later).unwrap();
        assert_ne!(again, token, "a page address of its own");
        let r = guard(&pay.store).by_token(&again).cloned().unwrap();
        assert_eq!(r.made, first, "the same invoice");
        assert_eq!(invoice_count(&pay), 1);
        assert_eq!(
            pay.open(&link(5_000, None, later + 90), later).unwrap(),
            again
        );
        // Another reference is a new order.
        let mut other = link(5_000, None, later + 60);
        other.reference = "r-2".into();
        pay.open(&other, later).unwrap();
        assert_eq!(invoice_count(&pay), 2);
    }

    #[test]
    fn a_request_names_the_public_host_with_or_without_the_schemes_own_port() {
        let tmp = tempfile::tempdir().unwrap();
        let config = PayConfig::new("https://pay.example.com:443").unwrap();
        let s = serve_pay(pay_of(service_in(tmp.path(), true), config));
        for (host, status) in [
            ("pay.example.com", 404),
            ("Pay.Example.com:443", 404),
            ("pay.example.com:80", 421),
            ("pay.example.com:8443", 421),
            ("pay.example.com.evil.example", 421),
            ("evil.example:443", 421),
        ] {
            let request =
                format!("GET /nothing HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            assert_eq!(raw(s.port, request.as_bytes()).0, status, "{host}");
        }
    }

    /// The records name each invoice by its number and its address: after an older copy of the
    /// wallet took over, the number may belong to another order.
    #[test]
    fn a_page_never_shows_an_invoice_with_another_address_than_its_record() {
        let tmp = tempfile::tempdir().unwrap();
        let s = serve_pay(pay_of(
            service_in(tmp.path(), true),
            PayConfig::new("https://pay.example.com").unwrap(),
        ));
        let (first, second) = (
            open_over_http(s.port, "1042"),
            open_over_http(s.port, "1043"),
        );
        let made = guard(&s.pay.store)
            .by_token(&second)
            .and_then(|r| r.made.clone())
            .unwrap();
        // The first order's record, with the address of the second one's invoice.
        let wrong = store::Made {
            invoice: made.invoice - 1,
            address: made.address,
        };
        guard(&s.pay.store).set_made("1042", wrong);
        assert_eq!(get(s.port, &format!("/api/invoice/{first}")).0, 404);
        assert_eq!(get(s.port, &format!("/api/invoice/{second}")).0, 200);
    }

    /// A link is another one when its text differs, too: the customer would read one thing on the
    /// shop's page and another on the pay page.
    #[test]
    fn a_link_with_another_text_for_the_same_reference_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let s = serve_pay(pay_of(
            service_in(tmp.path(), true),
            PayConfig::new("https://pay.example.com").unwrap(),
        ));
        let with_text = |text: Option<&str>| {
            let l = link::Link {
                units: 150_000_000,
                reference: "1042".into(),
                expires: ltr_wallet::wallet::now() + 3_600,
                text: text.map(str::to_owned),
            };
            get(
                s.port,
                &format!("{}?{}", link::PATH, link::query(TEST_KEY, &l)),
            )
        };
        assert_eq!(with_text(Some("Two coffees")).0, 303);
        assert_eq!(with_text(Some("Two coffees")).0, 303);
        for other in [None, Some("Two teas")] {
            let (status, answer) = with_text(other);
            assert_eq!(status, 409, "{other:?}");
            assert!(body_of(&answer).contains(
                "This order already has a payment request with other details. Ask the shop for a \
                 link with a new reference."
            ));
        }
        assert_eq!(invoice_count(&s.pay), 1);
        // In the customer's language.
        let l = link::Link {
            units: 200_000_000,
            reference: "1042".into(),
            expires: ltr_wallet::wallet::now() + 3_600,
            text: None,
        };
        let target = format!("{}?{}", link::PATH, link::query(TEST_KEY, &l));
        for (asked, tag, says) in [
            (
                "de-DE,de;q=0.9,en;q=0.8",
                "<html lang=\"de\" dir=\"ltr\">",
                "Bitten Sie den Shop um einen Link mit einer neuen Referenz.",
            ),
            (
                "ar",
                "<html lang=\"ar\" dir=\"rtl\">",
                "اطلب من المتجر رابطًا بمرجع جديد.",
            ),
            (
                "en",
                "<html lang=\"en\" dir=\"ltr\">",
                "Ask the shop for a link with a new reference.",
            ),
        ] {
            let request = format!(
                "GET {target} HTTP/1.1\r\nHost: pay.example.com\r\nAccept-Language: {asked}\r\n\
                 Connection: close\r\n\r\n"
            );
            let (status, answer) = raw(s.port, request.as_bytes());
            assert_eq!(status, 409, "{asked}");
            assert!(body_of(&answer).contains(tag), "{asked}: {answer}");
            assert!(body_of(&answer).contains(says), "{asked}: {answer}");
        }
    }

    /// An honest link can also be too old, or come when no payment can be taken: said in the
    /// customer's language too, with the heading that fits.
    #[test]
    fn a_link_that_expired_or_came_at_a_bad_time_is_answered_in_the_customers_language() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service_in(tmp.path(), true);
        let mut config = PayConfig::new("https://pay.example.com").unwrap();
        config.per_minute = 1;
        let s = serve_pay(pay_of(Arc::clone(&svc), config));
        let expects = |target: &str, asked: &str, status: u16, tag: &str, says: [&str; 2]| {
            let request = format!(
                "GET {target} HTTP/1.1\r\nHost: pay.example.com\r\n{asked}Connection: close\r\n\r\n"
            );
            let (got, answer) = raw(s.port, request.as_bytes());
            assert_eq!(got, status, "{answer}");
            let body = body_of(&answer);
            assert!(body.contains(tag), "{answer}");
            assert!(body.contains(&format!("<h1>{}</h1>", says[0])), "{answer}");
            assert!(body.contains(&format!("<p>{}</p>", says[1])), "{answer}");
        };
        let old = link::Link {
            units: 150_000_000,
            reference: "1041".into(),
            expires: ltr_wallet::wallet::now() - 1,
            text: None,
        };
        let old = format!("{}?{}", link::PATH, link::query(TEST_KEY, &old));
        let gone = [
            "Dieser Zahlungslink kann nicht verwendet werden",
            "Dieser Zahlungslink ist abgelaufen. Bitten Sie den Shop um einen neuen.",
        ];
        let de = "<html lang=\"de\" dir=\"ltr\">";
        expects(&old, "Accept-Language: de-AT\r\n", 410, de, gone);
        let gone = [
            "This payment link cannot be used",
            "This payment link has expired. Ask the shop for a new one.",
        ];
        expects(&old, "", 410, "<html lang=\"en\" dir=\"ltr\">", gone);

        svc.set_status(SyncStatus::default());
        let new = signed("1042", 150_000_000);
        let later = [
            "يُرجى المحاولة مرة أخرى لاحقًا",
            "لا يمكن استلام الدفعات الآن. يُرجى المحاولة مرة أخرى لاحقًا.",
        ];
        let ar = "<html lang=\"ar\" dir=\"rtl\">";
        expects(&new, "Accept-Language: ar\r\n", 503, ar, later);

        // One new payment request a minute, and then one request a minute from this client.
        synced(&svc, 0);
        assert_eq!(get(s.port, &new).0, 303);
        let many = [
            "나중에 다시 시도하세요",
            "지금 요청이 너무 많습니다. 1분 후에 다시 시도하세요.",
        ];
        let ko = "<html lang=\"ko\" dir=\"ltr\">";
        let next = signed("1043", 150_000_000);
        expects(&next, "Accept-Language: ko-KR\r\n", 429, ko, many);
        *guard(&s.pay.clients) = Limiter::new(1);
        assert_eq!(get(s.port, &new).0, 303);
        expects(&new, "Accept-Language: ko\r\n", 429, ko, many);
    }

    /// Without its node the wallet sees no payment, so nothing is asked for: whether the last
    /// sync failed, none has ended yet, the last one is three polls old, or the node itself is
    /// behind the network.
    #[test]
    fn nothing_asks_for_money_while_the_wallet_does_not_follow_its_node() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service_in(tmp.path(), true);
        let s = serve_pay(pay_of(
            Arc::clone(&svc),
            PayConfig::new("https://pay.example.com").unwrap(),
        ));
        let token = open_over_http(s.port, "1042");
        let api = format!("/api/invoice/{token}");
        assert_eq!(get(s.port, &api).0, 200);
        let now = ltr_wallet::wallet::now();
        // What the log says of each.
        let cases = [
            (
                "last sync with its node failed: connection refused",
                SyncStatus {
                    last_synced: Some(now),
                    at_network_tip: Some(Ok(())),
                    error: Some("connection refused".into()),
                    ..SyncStatus::default()
                },
            ),
            ("has not finished its first sync", SyncStatus::default()),
            (
                // Three polls, at 60 s each here.
                "seconds ago (at most 180)",
                SyncStatus {
                    last_synced: Some(now - 185),
                    at_network_tip: Some(Ok(())),
                    ..SyncStatus::default()
                },
            ),
            (
                "the node lacks blocks",
                SyncStatus {
                    last_synced: Some(now),
                    at_network_tip: Some(Err("the node lacks blocks".into())),
                    ..SyncStatus::default()
                },
            ),
            (
                "the node was not asked",
                SyncStatus {
                    last_synced: Some(now),
                    ..SyncStatus::default()
                },
            ),
        ];
        for (case, status) in cases {
            svc.set_status(status);
            let why = svc.not_following(now).unwrap();
            assert!(why.contains(case), "{case}: {why}");
            let (status, answer) = get(s.port, &api);
            assert_eq!(status, 503, "{case}: {answer}");
            assert!(body_of(&answer).contains("\"unavailable\""), "{case}");
            assert!(!answer.contains("lataris:"), "{case}: {answer}");
            let before = invoice_count(&s.pay);
            let (status, answer) = get(s.port, &signed("1043", 150_000_000));
            assert_eq!(status, 503, "{case}: {answer}");
            assert_eq!(invoice_count(&s.pay), before, "{case}: an invoice was made");
            // The order's own page still opens: it says that it is trying again.
            assert_eq!(open_over_http(s.port, "1042"), token, "{case}");
        }
        synced(&svc, 170);
        assert_eq!(get(s.port, &api).0, 200, "fewer than three polls ago");
        synced(&svc, 0);
        assert_eq!(get(s.port, &signed("1043", 150_000_000)).0, 303);
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn the_public_url_is_an_origin() {
        let c = PayConfig::new("https://Pay.Example.com/").unwrap();
        assert_eq!(c.public_url, "https://pay.example.com");
        assert_eq!(c.public_host, "pay.example.com");
        assert_eq!(
            PayConfig::new("http://127.0.0.1:47336")
                .unwrap()
                .public_host,
            "127.0.0.1:47336"
        );
        // Browsers leave the scheme's own port out of `Host`, and so does the configuration.
        for (url, public_url, host) in [
            (
                "https://Pay.Example.com:443/",
                "https://pay.example.com",
                "pay.example.com",
            ),
            ("http://pay.lan:80", "http://pay.lan", "pay.lan"),
            ("https://pay.lan:80", "https://pay.lan:80", "pay.lan:80"),
            ("http://pay.lan:443", "http://pay.lan:443", "pay.lan:443"),
            (
                "https://[2001:db8::1]:443",
                "https://[2001:db8::1]",
                "[2001:db8::1]",
            ),
        ] {
            let c = PayConfig::new(url).unwrap();
            assert_eq!(
                (c.public_url.as_str(), c.public_host.as_str()),
                (public_url, host)
            );
        }
        for bad in [
            "pay.example.com",
            "ftp://x",
            "https://",
            "https://a/b",
            "https://u@a",
            "https://a?x",
        ] {
            assert!(PayConfig::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn options_are_checked() {
        let c = PayConfig::new("https://pay.example.com").unwrap();
        assert!(c.clone().with_shop_name("Corner Café").is_ok());
        assert!(c.clone().with_shop_name("").is_err());
        assert!(
            c.clone()
                .with_shop_name(&"x".repeat(MAX_SHOP_NAME + 1))
                .is_err()
        );
        assert!(c.clone().with_shop_name("a\u{202e}b").is_err());
        assert!(
            c.clone()
                .with_return_url("https://shop.example/order/{reference}")
                .is_ok()
        );
        assert!(c.clone().with_return_url("http://127.0.0.1:8080/x").is_ok());
        assert!(c.clone().with_return_url("http://shop.example/").is_err());
        assert!(c.clone().with_return_url("javascript:alert(1)").is_err());
        assert!(
            c.clone()
                .with_return_url("https://{reference}.example/")
                .is_err(),
            "the reference never names the host"
        );
        assert!(
            c.clone()
                .with_return_url("https://shop.example/\"><script>")
                .is_err()
        );
        let framed = c
            .clone()
            .with_frame_ancestor("https://shop.example")
            .unwrap();
        assert!(
            framed
                .csp()
                .ends_with("frame-ancestors https://shop.example"),
            "{}",
            framed.csp()
        );
        assert!(
            c.clone()
                .with_frame_ancestor("https://shop.example/page")
                .is_err()
        );
        assert!(
            c.clone()
                .with_frame_ancestor("http://shop.example")
                .is_err()
        );
        assert!(c.clone().with_frame_ancestor("*").is_err());
        for bad in [
            "https://shop.example;script-src",
            "https://a.example,https://b.example",
            "https://*.example",
            "https://shop.example:",
            "https://shop.example:443x",
            "https://[::1",
            "https://shop_example",
        ] {
            assert!(c.clone().with_frame_ancestor(bad).is_err(), "{bad}");
        }
        for good in [
            "https://shop.example:8443",
            "https://[2001:db8::1]",
            "https://[2001:db8::1]:8443",
            "https://192.0.2.7",
        ] {
            assert!(c.clone().with_frame_ancestor(good).is_ok(), "{good}");
        }
        let csp = c.csp();
        assert!(
            csp.contains("script-src 'self';") && !csp.contains("unsafe"),
            "{csp}"
        );
        assert!(csp.ends_with("frame-ancestors 'none'"), "{csp}");
    }

    #[test]
    fn the_key_is_made_once_private_and_kept_apart_from_the_webhook_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(KEY_FILE);
        let k = load_or_create_key(&path, tmp.path()).unwrap();
        assert!(is_key(&k));
        assert_eq!(*load_or_create_key(&path, tmp.path()).unwrap(), *k, "kept");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            load_or_create_key(&path, tmp.path()).unwrap();
            assert_eq!(mode(&path), 0o600, "narrowed");
        }
        assert_eq!(*read_key(&path).unwrap(), *k);
        std::fs::write(&path, "not a key\n").unwrap();
        assert!(load_or_create_key(&path, tmp.path()).is_err());
        assert!(read_key(&path).is_err());
        assert!(read_key(&tmp.path().join("missing.key")).is_err());
        std::fs::write(&path, k.to_uppercase()).unwrap();
        assert!(read_key(&path).is_err(), "upper case is not a pay key");
        let secret = crate::webhook::load_or_create_secret(tmp.path()).unwrap();
        std::fs::write(&path, format!("{}\n", *secret)).unwrap();
        let e = load_or_create_key(&path, tmp.path()).unwrap_err();
        assert!(e.contains("webhook secret"), "{e}");
    }

    #[test]
    fn limiters_count_per_key_per_minute_and_stay_bounded() {
        let mut l = Limiter::new(3);
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(l.allow("a", t0));
        }
        assert!(!l.allow("a", t0));
        assert!(l.allow("b", t0), "another key has its own count");
        assert!(l.allow("a", t0 + WINDOW), "a new minute");
        let mut l = Limiter::new(1);
        for i in 0..MAX_LIMITER_KEYS {
            assert!(l.allow(&i.to_string(), t0));
        }
        assert!(!l.allow("new", t0), "full: new keys wait");
        assert!(l.allow("new", t0 + WINDOW), "old keys expired");
        assert!(l.map.len() <= MAX_LIMITER_KEYS);
    }

    #[test]
    fn clients_are_told_apart_by_address_or_the_local_proxys_forwarded_for() {
        let peer = |s: &str| Some(s.parse::<SocketAddr>().unwrap());
        let fwd = headers(&[("x-forwarded-for", "203.0.113.9, 198.51.100.7")]);
        assert_eq!(
            client_key(peer("192.0.2.1:5"), &fwd, &[]),
            "192.0.2.1",
            "not from a local proxy: ignored"
        );
        assert_eq!(
            client_key(peer("127.0.0.1:5"), &fwd, &[]),
            "198.51.100.7",
            "the proxy's own entry"
        );
        assert_eq!(
            client_key(peer("127.0.0.1:5"), &HeaderMap::new(), &[]),
            "127.0.0.1"
        );
        assert_eq!(
            client_key(peer("[2001:db8:1:2:3:4:5:6]:5"), &HeaderMap::new(), &[]),
            "2001:db8:1:2::/64"
        );
        assert_eq!(
            client_key(peer("[::ffff:192.0.2.3]:5"), &HeaderMap::new(), &[]),
            "192.0.2.3"
        );
        // A proxy in a container network, named with --pay-trusted-proxy: its entry counts, and
        // only its own.
        let c = PayConfig::new("https://pay.example.com")
            .unwrap()
            .with_trusted_proxy("172.18.0.0/16")
            .unwrap()
            .with_trusted_proxy("2001:db8::5")
            .unwrap();
        let t = &c.trusted_proxies;
        assert_eq!(client_key(peer("172.18.0.7:5"), &fwd, t), "198.51.100.7");
        assert_eq!(client_key(peer("172.19.0.7:5"), &fwd, t), "172.19.0.7");
        assert_eq!(
            client_key(peer("[::ffff:172.18.0.7]:5"), &fwd, t),
            "198.51.100.7",
            "the same proxy on a dual-stack socket"
        );
        assert_eq!(
            client_key(peer("[::ffff:127.0.0.1]:5"), &fwd, &[]),
            "198.51.100.7"
        );
        assert_eq!(client_key(peer("[2001:db8::5]:5"), &fwd, t), "198.51.100.7");
        assert_eq!(
            client_key(peer("[2001:db8::6]:5"), &fwd, t),
            "2001:db8:0:0::/64"
        );
        for bad in [
            "",
            "proxy",
            "10.0.0.0/33",
            "10.0.0.0/",
            "::/129",
            "10.0.0.1/-1",
        ] {
            assert!(
                PayConfig::new("https://pay.example.com")
                    .unwrap()
                    .with_trusted_proxy(bad)
                    .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn plain_pages_escape_their_text() {
        assert_eq!(
            escape("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
    }

    #[test]
    fn wait_takes_a_version_only() {
        assert_eq!(wait_param(None).unwrap(), None);
        assert_eq!(
            wait_param(Some("wait=0123456789ABCDEF"))
                .unwrap()
                .as_deref(),
            Some("0123456789abcdef")
        );
        for bad in [
            "wait=1",
            "x=1",
            "wait=0123456789abcdef&wait=0123456789abcdef",
            "wait=zzzzzzzzzzzzzzzz",
        ] {
            assert!(wait_param(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_embedded_page_has_no_inline_script_or_style() {
        let names: Vec<&str> = files::PAGE_FILES.iter().map(|(p, _)| *p).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(
            names, sorted,
            "sorted, so the binary is the same at every build"
        );
        assert!(
            names
                .iter()
                .all(|n| !n.starts_with('/') && !n.contains(".."))
        );
        if !files::built() {
            assert!(names.is_empty(), "no page, no files: {names:?}");
            return;
        }
        let index = files::index().unwrap();
        let index = std::str::from_utf8(index).unwrap();
        assert!(
            !index.contains("<style") && !index.contains("style=\""),
            "no inline style"
        );
        assert!(!index.contains("<script>"), "no inline script: {index}");
    }
}
