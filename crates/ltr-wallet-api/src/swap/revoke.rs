//! Maker requests that end when the wallet locks (security review C).
//!
//! A start or a quote holds the engine, and while the wallet is unlocked the engine holds the
//! seed. A maker that answers slowly, or never (each request may take [`ltr_swap::http::TIMEOUT`]),
//! must not keep the seed in memory past a lock: every maker request of a start or a quote goes
//! through a [`Revocable`], which gives up at once when the wallet's lock count moves on. The
//! request itself runs on a thread of its own, which holds only the request's bytes and ends with
//! the request's own timeout.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use ltr_swap::http::{Http, Method, Request, Response};
use ltr_swap::{Result, SwapError};

/// How often a waiting request looks at the lock count.
const POLL: Duration = Duration::from_millis(25);

/// An [`Http`] whose requests fail with [`SwapError::Locked`] once the lock count differs from
/// the one it was made at.
pub(crate) struct Revocable {
    inner: Arc<dyn Http>,
    locks: Arc<AtomicU64>,
    at: u64,
}

impl Revocable {
    /// Requests through `inner` until `locks` moves on from its value now.
    pub(crate) fn new(inner: Arc<dyn Http>, locks: Arc<AtomicU64>) -> Arc<Self> {
        let at = locks.load(Ordering::SeqCst);
        Arc::new(Self { inner, locks, at })
    }

    /// Whether the wallet locked since this was made.
    pub(crate) fn revoked(&self) -> bool {
        self.locks.load(Ordering::SeqCst) != self.at
    }
}

/// The error of a request the lock ended.
fn locked() -> SwapError {
    SwapError::Locked("the wallet locked: the request to the maker was dropped".into())
}

/// A request's parts, owned, for the thread that sends it.
struct Owned {
    method: Method,
    url: String,
    body: Option<Vec<u8>>,
    content_type: Option<String>,
    basic_auth: Option<String>,
    max_body: u64,
}

impl Owned {
    fn of(req: &Request<'_>) -> Self {
        Self {
            method: req.method,
            url: req.url.to_owned(),
            body: req.body.map(<[u8]>::to_vec),
            content_type: req.content_type.map(str::to_owned),
            basic_auth: req.basic_auth.map(str::to_owned),
            max_body: req.max_body,
        }
    }

    fn request(&self) -> Request<'_> {
        Request {
            method: self.method,
            url: &self.url,
            body: self.body.as_deref(),
            content_type: self.content_type.as_deref(),
            basic_auth: self.basic_auth.as_deref(),
            max_body: self.max_body,
        }
    }
}

impl Http for Revocable {
    fn send(&self, req: &Request<'_>) -> Result<Response> {
        if self.revoked() {
            return Err(locked());
        }
        let owned = Owned::of(req);
        let inner = Arc::clone(&self.inner);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("swap-maker-request".into())
            .spawn(move || {
                let _ = tx.send(inner.send(&owned.request()));
            })
            .map_err(|e| SwapError::Http(format!("no thread for the request: {e}")))?;
        loop {
            match rx.recv_timeout(POLL) {
                Ok(r) => return r,
                Err(RecvTimeoutError::Timeout) => {
                    if self.revoked() {
                        return Err(locked());
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(SwapError::Http(
                        "the request ended without an answer".into(),
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A maker that answers after `delay`.
    struct Slow(Duration);

    impl Http for Slow {
        fn send(&self, _req: &Request<'_>) -> Result<Response> {
            std::thread::sleep(self.0);
            Ok(Response {
                status: 200,
                body: b"ok".to_vec(),
            })
        }
    }

    #[test]
    fn a_lock_ends_a_request_in_flight_at_once() {
        let locks = Arc::new(AtomicU64::new(0));
        let http = Revocable::new(Arc::new(Slow(Duration::from_secs(30))), Arc::clone(&locks));
        let bump = Arc::clone(&locks);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            bump.fetch_add(1, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        let r = http.send(&Request::get("https://maker.example/v1/info"));
        assert!(matches!(r, Err(SwapError::Locked(_))), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        // Refused without asking from then on.
        assert!(matches!(
            http.send(&Request::get("https://maker.example/v1/info")),
            Err(SwapError::Locked(_))
        ));
    }

    #[test]
    fn an_answer_before_a_lock_comes_back() {
        let locks = Arc::new(AtomicU64::new(0));
        let http = Revocable::new(Arc::new(Slow(Duration::from_millis(50))), locks);
        let r = http
            .send(&Request::post(
                "https://maker.example/v1/quote",
                b"{}",
                "application/json",
            ))
            .unwrap();
        assert_eq!(r.body, b"ok");
    }
}
