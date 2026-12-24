//! Invoice webhooks (docs/WALLET.md, "Webhooks"): a `POST` of the invoice to one URL, set by
//! `--webhook-url` only (never over the API, so neither a web page nor a browser session can
//! point it elsewhere), whenever an invoice's status, `late` flag or amount received changes, a
//! reorganisation or a dropped payment undoing a change included, and whenever its
//! confirmations cross a step of the confirmation meter (ADR 0011).
//!
//! Two threads of their own do the work, so the sync loop never waits for a receiver: the
//! *scan* thread compares every invoice with what was last reported (woken after each sync and
//! every few seconds, for expiries) and writes each change to the outbox on disk; the *send*
//! thread delivers the outbox one event at a time, retrying with exponential backoff, in order
//! for each invoice (one invoice's failing event never holds back another's). The scan reads
//! the wallet only as a finished, successful sync left it ([`Service::with_synced_wallet`]),
//! never half way through a reorganisation, and calls no invoice expired while the wallet does not
//! follow the network through its node ([`Service::follows_the_node`]). Delivery is at least once:
//! receivers dedupe on the event id. Every body is signed with
//! HMAC-SHA256 over `timestamp + "." + body`, keyed with a secret the service makes and keeps
//! (`webhook.secret`), shown by `ltr-wallet-cli invoice webhook-secret` and never logged.

mod outbox;
pub mod target;

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use ltr_primitives::Network;
use ltr_rpc::error::RpcError;
use ltr_wallet::{Invoice, InvoiceState, InvoiceStatus};
use serde_json::{Value, json};
use sha2::Sha256;
use zeroize::Zeroizing;

pub(crate) use outbox::write_atomic;
use outbox::{Event, Seen, State, Store};
pub use outbox::{MAX_FAILED, SECRET_FILE, load_or_create_secret, read_secret};
pub use target::Target;

use crate::service::Service;

/// Events waiting at most. When the outbox is full, changes are not lost: the invoice's last
/// reported state is kept, so the change is reported (as it then stands) once there is room.
pub const MAX_QUEUE: usize = 1_000;
/// Attempts before an event is given up on and moved to `webhooks/failed/`. With the default
/// first delay of 5 s this is about 20 hours of trying.
pub const MAX_ATTEMPTS: u32 = 30;
/// The longest wait between two attempts.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(3_600);
/// The default wait before the first retry; it doubles each time.
pub const DEFAULT_RETRY_BASE: Duration = Duration::from_secs(5);
/// How often the scan thread looks without being woken (expiries happen without a block).
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
/// How long the send thread sleeps with nothing due.
const IDLE: Duration = Duration::from_secs(60);
/// The signature header.
pub const SIGNATURE_HEADER: &str = "Lataris-Webhook-Signature";
/// The timestamp header (Unix seconds, also signed).
pub const TIMESTAMP_HEADER: &str = "Lataris-Webhook-Timestamp";
/// The event id header (the body's `id`).
pub const ID_HEADER: &str = "Lataris-Webhook-Id";
/// The attempt number header (1 for the first).
pub const ATTEMPT_HEADER: &str = "Lataris-Webhook-Attempt";
/// The confirmation meter's steps, in seconds of the network's work (ADR 0011): small payments,
/// everyday amounts, large amounts. Never "final".
const METER_STEPS: [u64; 3] = [60, 600, 3_600];
/// The meter's stage names, by the number of steps reached.
const STAGES: [&str; 4] = ["seen", "small", "everyday", "large"];

/// How webhooks run.
#[derive(Clone, Debug)]
pub struct WebhookConfig {
    /// Where events go.
    pub target: Target,
    /// The wait before the first retry (doubling, at most [`MAX_RETRY_DELAY`]).
    pub retry_base: Duration,
    /// `--regtest-confirmations`: the "everyday" step, on regtest only.
    pub regtest_confirmations: Option<u32>,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The confirmations each meter step needs on `network`: at least one block, and enough blocks
/// for a minute, ten minutes and an hour of the network's work (as `apps/wallet-web/src/confirm.ts`).
pub fn meter_thresholds(network: Network) -> [u32; 3] {
    let spacing = ltr_consensus::params(network).target_spacing.max(1);
    METER_STEPS.map(|secs| u32::try_from(secs.div_ceil(spacing).max(1)).unwrap_or(u32::MAX))
}

/// [`meter_thresholds`], on regtest with the "everyday" step `regtest` (`--regtest-confirmations`)
/// when given. Every other network keeps its own steps, whatever is asked.
pub fn thresholds(network: Network, regtest: Option<u32>) -> [u32; 3] {
    let steps = meter_thresholds(network);
    match regtest {
        Some(n) if network == Network::Regtest => {
            let n = n.max(steps[0]);
            [steps[0], n, steps[2].max(n)]
        }
        _ => steps,
    }
}

/// Whether `status` is what a shop ships on: the whole amount (or more) in blocks, with `needed`
/// confirmations. `paid` alone says one confirmation.
pub fn confirmed(status: &InvoiceStatus, needed: u32) -> bool {
    matches!(status.state, InvoiceState::Paid | InvoiceState::Overpaid)
        && status.confirmations >= needed
}

/// The wait before retry number `attempt` (1 for the first retry).
pub fn retry_delay(base: Duration, attempt: u32) -> Duration {
    let factor = 1u32
        .checked_shl(attempt.saturating_sub(1))
        .unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(MAX_RETRY_DELAY)
}

/// Lower-case hex HMAC-SHA256 of the concatenated `parts` under `key`.
fn hmac_hex(key: &[u8], parts: &[&[u8]]) -> String {
    // HMAC takes a key of any length: this never fails.
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
        return String::new();
    };
    for p in parts {
        mac.update(p);
    }
    hex::encode(mac.finalize().into_bytes())
}

/// The signature of `body` sent at `timestamp`: hex HMAC-SHA256 under the secret's 64
/// characters (as text) of `"<timestamp>.<body>"`. The header carries it as `v1=<hex>`.
pub fn signature(secret: &str, timestamp: u64, body: &[u8]) -> String {
    hmac_hex(
        secret.as_bytes(),
        &[timestamp.to_string().as_bytes(), b".", body],
    )
}

/// Whether going from `before` to `after` takes back something reported: less received (a
/// payment not in a block was dropped or replaced), less in blocks (a reorganisation took a
/// payment out of one), fewer confirmation steps with as much in blocks (the payment is in a
/// newer block now), or `confirmed` no longer true (also when more is in blocks than before: the
/// payment in a newer block, together with one more). A new payment alone is never an undo: one
/// not in a block yet makes an `underpaid` invoice `pending` (which has no steps), and one in a
/// block can lower the steps of `underpaid` (its newest payment's) or make it `paid` at the new
/// payment's step; what settled an invoice keeps its confirmations whatever is paid on top.
fn undone(before: &Seen, after: &Seen) -> bool {
    after.received < before.received
        || after.confirmed < before.confirmed
        || (before.told_confirmed() && !after.told_confirmed())
        || (after.stage < before.stage
            && after.confirmed == before.confirmed
            && after.status != "pending")
}

/// Which invoices already existed when webhooks were first turned on (no state on disk yet).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Baseline {
    /// Those with ids up to this one.
    UpTo(u64),
    /// The wallet's database was encrypted and locked ([WAL-13]), so its invoices could not be
    /// read: those the wallet holds at the first scan that finds it unlocked and synced.
    AtFirstUnlock,
}

/// The scan thread's own state.
struct Scanner {
    state: State,
    /// No state on disk yet: the first scan records the invoices that existed when the webhooks
    /// started as they stand, silently, so turning webhooks on does not report a wallet's whole
    /// history. Invoices made since are reported from `unpaid`, even when made and paid before
    /// that scan (which waits for the wallet's first sync). With an encrypted wallet locked at
    /// start, an invoice made after the unlock and before the first scan after it (seconds) is
    /// counted as existing: its first change after that scan is reported, not its creation.
    baseline: Option<Baseline>,
    full_warned: bool,
}

struct Inner {
    /// Oldest first.
    queue: VecDeque<Event>,
    delivered: u64,
    last_delivered: Option<u64>,
    last_error: Option<String>,
}

/// A thread's wake-up flag.
struct Wake(Mutex<bool>, Condvar);

impl Wake {
    fn new() -> Self {
        Self(Mutex::new(false), Condvar::new())
    }

    fn notify(&self) {
        *guard(&self.0) = true;
        self.1.notify_all();
    }

    fn wait(&self, timeout: Duration) {
        let mut woken = guard(&self.0);
        if !*woken {
            woken = self
                .1
                .wait_timeout(woken, timeout)
                .map_or_else(|e| e.into_inner().0, |(g, _)| g);
        }
        *woken = false;
    }
}

/// The running webhooks.
pub struct Hub {
    config: WebhookConfig,
    network: Network,
    thresholds: [u32; 3],
    /// Random for each start of the service, the last part of the ids of the events it makes: a
    /// service started on an older copy of the wallet directory counts its events from where the
    /// copy stood, and must not give a new event an id that a receiver has already handled.
    start: String,
    store: Store,
    secret: Zeroizing<String>,
    scanner: Mutex<Scanner>,
    inner: Mutex<Inner>,
    scan_wake: Wake,
    send_wake: Wake,
    stopping: AtomicBool,
    scan_thread: Mutex<Option<JoinHandle<()>>>,
}

/// Every invoice with where it stands at `now`, and whether the wallet follows the network through
/// its node ([`Service::follows_the_node`]).
///
/// Only as a finished, successful sync left the wallet: never with a reorganisation rolled back and
/// its replacement not applied yet (that would report payments `pending` and steps lost, then back,
/// all marked undone). Nor while an encrypted database is sealed ([WAL-13]): it shows no invoices
/// then.
fn look(svc: &Service, now: u64) -> Option<(Vec<(Invoice, InvoiceStatus)>, bool)> {
    svc.with_synced_wallet(|w| {
        w.db_contents_in_memory()
            .then(|| (w.invoice_statuses(now), svc.follows_the_node(now)))
    })
    .flatten()
}

/// Of each invoice's queued events only the oldest may be sent: the first event per invoice,
/// in queue order.
fn heads(queue: &VecDeque<Event>) -> impl Iterator<Item = &Event> {
    let mut seen = HashSet::new();
    queue.iter().filter(move |e| seen.insert(e.invoice))
}

/// The event to try next: of the invoices' oldest events, the one due first (a new event before
/// a retry that is due at the same time, as new events are due at once).
fn next_event(queue: &VecDeque<Event>) -> Option<&Event> {
    heads(queue).min_by_key(|e| (e.next_attempt_ms, e.seq))
}

/// Open the webhook files in the service's wallet directory, attach the hub to the service (so
/// the sync loop wakes it) and start the scan and send threads.
pub fn start(service: &Arc<Service>, config: WebhookConfig) -> Result<Arc<Hub>, String> {
    let secret = load_or_create_secret(service.dir())?;
    let loaded = Store::open(service.dir())?;
    let baseline = loaded.state.is_none().then(|| {
        service.wallet().map_or(Baseline::UpTo(0), |w| {
            let w = guard(&w);
            if w.db_contents_in_memory() {
                Baseline::UpTo(w.invoices().keys().next_back().copied().unwrap_or(0))
            } else {
                // A sealed wallet shows no invoices: an empty list is not "none existed".
                Baseline::AtFirstUnlock
            }
        })
    });
    let mut state = match loaded.state {
        Some(s) => s,
        None => State::new()?,
    };
    state.absorb(&loaded.queue);
    if !loaded.queue.is_empty() {
        tracing::info!(
            pending = loaded.queue.len(),
            "webhook events from before the restart are waiting"
        );
    }
    let hub = Arc::new(Hub {
        start: outbox::random_name()?,
        thresholds: thresholds(service.network(), config.regtest_confirmations),
        network: service.network(),
        config,
        store: loaded.store,
        secret,
        scanner: Mutex::new(Scanner {
            state,
            baseline,
            full_warned: false,
        }),
        inner: Mutex::new(Inner {
            queue: loaded.queue.into(),
            delivered: 0,
            last_delivered: None,
            last_error: None,
        }),
        scan_wake: Wake::new(),
        send_wake: Wake::new(),
        stopping: AtomicBool::new(false),
        scan_thread: Mutex::new(None),
    });
    if !service.attach_webhooks(Arc::clone(&hub)) {
        return Err("webhooks are already running".into());
    }
    {
        let (svc, h) = (Arc::clone(service), Arc::clone(&hub));
        let handle = std::thread::Builder::new()
            .name("webhook-scan".into())
            .spawn(move || h.run_scan_loop(&svc))
            .map_err(|e| format!("cannot start the webhook scan thread: {e}"))?;
        *guard(&hub.scan_thread) = Some(handle);
    }
    {
        let h = Arc::clone(&hub);
        std::thread::Builder::new()
            .name("webhook-send".into())
            .spawn(move || h.run_send_loop())
            .map_err(|e| format!("cannot start the webhook send thread: {e}"))?;
    }
    Ok(hub)
}

impl Hub {
    /// Where events go (scheme, host and port only).
    pub fn origin(&self) -> String {
        self.config.target.origin()
    }

    /// Look at the invoices again soon (called by the sync loop after each sync; never waits).
    pub fn wake_scan(&self) {
        self.scan_wake.notify();
    }

    /// Stop both threads. An attempt under way finishes or times out; an event whose attempt is
    /// cut short stays in the outbox and is sent again after a restart.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.scan_wake.notify();
        self.send_wake.notify();
    }

    /// Wait for the scan thread to end after [`Hub::stop`] (and after the sync thread has: a
    /// scan waits for a sync under way), so a stop never cuts a scan between its events and the
    /// state that records them. The send thread is not waited for: an attempt cut short is sent
    /// again after the restart.
    pub fn join_scan(&self) {
        let handle = guard(&self.scan_thread).take();
        if let Some(h) = handle
            && h.join().is_err()
        {
            tracing::warn!("the webhook scan thread panicked");
        }
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn run_scan_loop(&self, svc: &Service) {
        while !self.stopping() {
            self.scan(svc);
            self.scan_wake.wait(SCAN_INTERVAL);
        }
    }

    fn seen(&self, s: &InvoiceStatus, events: u64) -> Seen {
        let stage = self
            .thresholds
            .iter()
            .filter(|t| s.confirmations >= **t)
            .count();
        Seen {
            status: s.state.as_str().to_owned(),
            late: s.late,
            received: s.received.units(),
            confirmed: s.received.units().saturating_sub(s.unconfirmed.units()),
            stage: u8::try_from(stage).unwrap_or(u8::MAX),
            events,
        }
    }

    fn stage_json(&self, stage: u8) -> Value {
        let [small, everyday, large] = self.thresholds;
        json!({
            "stage": STAGES.get(usize::from(stage)).copied().unwrap_or("large"),
            "small": small,
            "everyday": everyday,
            "large": large,
        })
    }

    /// The event body.
    #[allow(clippy::too_many_arguments)] // one JSON object, field by field
    fn body(
        &self,
        id: &str,
        kind: &str,
        invoice: &Invoice,
        status: &InvoiceStatus,
        before: &Seen,
        after: &Seen,
        created: u64,
    ) -> String {
        let needed = self.thresholds[1];
        let previous = json!({
            "status": before.status,
            "late": before.late,
            "received_units": before.received,
            "meter": self.stage_json(before.stage),
        });
        json!({
            "id": id,
            "type": kind,
            "created": created,
            "network": self.network.name(),
            "sequence": after.events,
            "undone": undone(before, after),
            "confirmations": status.confirmations,
            "confirmations_needed": needed,
            "confirmed": confirmed(status, needed),
            "meter": self.stage_json(after.stage),
            "previous": previous,
            "invoice": crate::methods::invoice_json(invoice, status),
        })
        .to_string()
    }

    /// Compare every invoice with what was last reported and queue an event for each change.
    /// Each event is written to the outbox, then the state that records it: if the state cannot
    /// be saved, the events are taken back and the changes found again at the next scan, so an
    /// event is never sent that the state does not record (a later event would reuse its id).
    fn scan(&self, svc: &Service) {
        let now = ltr_wallet::wallet::now();
        let Some((current, follows)) = look(svc, now) else {
            return;
        };
        let mut sc = guard(&self.scanner);
        // What the state held before this scan, to put back if it cannot be saved.
        let mut undo: Vec<(u64, Option<Seen>)> = Vec::new();
        let existing = sc.baseline.map(|b| match b {
            Baseline::UpTo(id) => id,
            Baseline::AtFirstUnlock => current.iter().map(|(i, _)| i.id).max().unwrap_or(0),
        });
        if let Some(existing) = existing {
            for (i, s) in current.iter().filter(|(i, _)| i.id <= existing) {
                let seen = self.seen(s, 0);
                undo.push((i.id, sc.state.invoices.insert(i.id, seen)));
            }
        }
        let room = MAX_QUEUE.saturating_sub(guard(&self.inner).queue.len());
        let first_seq = sc.state.next_seq;
        let mut fresh: Vec<Event> = Vec::new();
        let mut full = false;
        for (invoice, status) in &current {
            // An invoice not seen yet was made since the last scan: it started unpaid.
            let known = sc.state.invoices.get(&invoice.id).cloned();
            let before = known.clone().unwrap_or_else(Seen::created);
            let mut after = self.seen(status, before.events);
            // A node behind the network may lack the block that pays the invoice. What was last
            // reported stays, so the expiry is found again, and told if it is still true, once the
            // wallet follows the network.
            if !follows && status.state == InvoiceState::Expired {
                continue;
            }
            let same_status = (&before.status, before.late, before.received)
                == (&after.status, after.late, after.received);
            let kind = match (same_status, before.stage == after.stage) {
                (true, true) => {
                    if known.is_none() {
                        sc.state.invoices.insert(invoice.id, after);
                        undo.push((invoice.id, None));
                    }
                    continue;
                }
                (true, false) => "invoice.confirmations",
                (false, _) => "invoice.status",
            };
            if fresh.len() >= room {
                full = true;
                continue;
            }
            after.events = after.events.saturating_add(1);
            let id = format!(
                "{}-{}-{}-{}",
                sc.state.instance, invoice.id, after.events, self.start
            );
            let event = Event {
                seq: sc.state.next_seq,
                body: self.body(&id, kind, invoice, status, &before, &after, now),
                id,
                invoice: invoice.id,
                after: Some(after.clone()),
                attempts: 0,
                next_attempt_ms: 0,
                last_error: None,
            };
            if let Err(e) = self.store.put(&event) {
                tracing::warn!(error = %e, "cannot queue a webhook event; trying again at the next scan");
                continue;
            }
            sc.state.next_seq = sc.state.next_seq.saturating_add(1);
            sc.state.invoices.insert(invoice.id, after);
            undo.push((invoice.id, known));
            fresh.push(event);
        }
        if full && !sc.full_warned {
            tracing::warn!(
                max = MAX_QUEUE,
                "the webhook outbox is full: further changes are reported once the receiver catches up"
            );
        }
        sc.full_warned = full;
        if undo.is_empty() && sc.baseline.is_none() {
            return;
        }
        if let Err(e) = self.store.save_state(&sc.state) {
            tracing::warn!(error = %e, "cannot save the webhook state; the changes are looked at again at the next scan");
            for event in &fresh {
                if let Err(e) = self.store.remove(event) {
                    tracing::warn!(error = %e, "cannot take back a webhook event");
                }
            }
            for (id, old) in undo.into_iter().rev() {
                match old {
                    Some(seen) => sc.state.invoices.insert(id, seen),
                    None => sc.state.invoices.remove(&id),
                };
            }
            sc.state.next_seq = first_seq;
            return;
        }
        sc.baseline = None;
        drop(sc);
        if !fresh.is_empty() {
            guard(&self.inner).queue.extend(fresh);
            self.send_wake.notify();
        }
    }

    fn run_send_loop(&self) {
        while !self.stopping() {
            let next = next_event(&guard(&self.inner).queue).cloned();
            let wait = match next {
                Some(event) => {
                    let now = now_ms();
                    if event.next_attempt_ms <= now {
                        self.deliver(event);
                        continue;
                    }
                    Duration::from_millis(event.next_attempt_ms - now).min(IDLE)
                }
                None => IDLE,
            };
            self.send_wake.wait(wait);
        }
    }

    /// One attempt at an event (the oldest of its invoice).
    fn deliver(&self, mut event: Event) {
        let timestamp = now_ms() / 1_000;
        let attempt = event.attempts.saturating_add(1);
        let headers = [
            (ID_HEADER, event.id.clone()),
            (TIMESTAMP_HEADER, timestamp.to_string()),
            (
                SIGNATURE_HEADER,
                format!(
                    "v1={}",
                    signature(&self.secret, timestamp, event.body.as_bytes())
                ),
            ),
            (ATTEMPT_HEADER, attempt.to_string()),
        ];
        let result = self.config.target.post(&headers, event.body.as_bytes());
        let mut inner = guard(&self.inner);
        // Only this thread takes events out, so it is still there.
        let Some(at) = inner.queue.iter().position(|e| e.seq == event.seq) else {
            return;
        };
        let error = match result {
            Ok(code) if (200..300).contains(&code) => {
                inner.queue.remove(at);
                inner.delivered = inner.delivered.saturating_add(1);
                inner.last_delivered = Some(timestamp);
                if let Err(e) = self.store.remove(&event) {
                    tracing::warn!(error = %e, "cannot delete a delivered webhook event");
                }
                tracing::debug!(event = %event.id, attempt, "webhook delivered");
                return;
            }
            Ok(code) if (300..400).contains(&code) => {
                format!("HTTP {code} (redirects are not followed)")
            }
            Ok(code) => format!("HTTP {code}"),
            Err(e) => e,
        };
        event.attempts = attempt;
        event.last_error = Some(error.clone());
        inner.last_error = Some(error.clone());
        if attempt >= MAX_ATTEMPTS {
            inner.queue.remove(at);
            if let Err(e) = self.store.fail(&event) {
                tracing::warn!(error = %e, "cannot move a webhook event to failed/");
            }
            tracing::warn!(event = %event.id, attempts = attempt, error = %error, origin = %self.origin(), "webhook event given up on; kept in webhooks/failed/");
            return;
        }
        let delay = retry_delay(self.config.retry_base, attempt);
        event.next_attempt_ms =
            now_ms().saturating_add(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX));
        tracing::warn!(event = %event.id, attempt, error = %error, origin = %self.origin(), retry_in_ms = delay.as_millis(), "webhook delivery failed");
        if let Err(e) = self.store.put(&event) {
            tracing::warn!(error = %e, "cannot save a webhook event's retry");
        }
        if let Some(slot) = inner.queue.get_mut(at) {
            *slot = event;
        }
    }

    fn info(&self, dir: &Path) -> Value {
        let inner = guard(&self.inner);
        let mut v = json!({
            "enabled": true,
            "origin": self.origin(),
            "allow_private": self.config.target.allow_private(),
            "pending": inner.queue.len(),
            "max_pending": MAX_QUEUE,
            "next_attempt": next_event(&inner.queue).map(|e| e.next_attempt_ms / 1_000),
            "delivered": inner.delivered,
            "last_delivered": inner.last_delivered,
            "last_error": inner.last_error,
            "failed": self.store.failed_count(),
            "secret_file": dir.join(SECRET_FILE).display().to_string(),
        });
        // Plain HTTP to a host that may be on the internet: said where the operator looks.
        if let (Some(w), Some(o)) = (self.config.target.plaintext_warning(), v.as_object_mut()) {
            o.insert("warning".into(), w.into());
        }
        v
    }
}

/// `getwebhookinfo`: whether webhooks are on, where they go (scheme, host and port only) and how
/// delivery stands.
pub fn info(svc: &Service) -> Value {
    match svc.webhooks() {
        Some(h) => h.info(svc.dir()),
        None => json!({
            "enabled": false,
            "secret_file": svc.dir().join(SECRET_FILE).display().to_string(),
        }),
    }
}

/// `getwebhooksecret`: the signing secret (made now if there is none yet), for the receiver.
/// Command line only: never to a browser session. With webhooks running it is the secret they
/// sign with, and only while `webhook.secret` still holds it: one deleted or replaced while the
/// service runs is not used until a restart, so showing it would hand the receiver a key no
/// event is signed with.
pub fn secret(svc: &Service) -> Result<Value, RpcError> {
    let s = match svc.webhooks() {
        Some(h) => match read_secret(svc.dir()).map_err(RpcError::internal)? {
            Some(on_disk) if *on_disk == *h.secret => h.secret.clone(),
            _ => {
                return Err(RpcError::internal(format!(
                    "{SECRET_FILE} was deleted or changed while ltr-walletd runs, and the webhooks still sign with the secret they started with: restart ltr-walletd to sign with the file's secret (or a new one, made if there is none), then run this again"
                )));
            }
        },
        None => load_or_create_secret(svc.dir()).map_err(RpcError::internal)?,
    };
    Ok(json!({
        "secret": s.as_str(),
        "header": SIGNATURE_HEADER,
        "signed": "v1=hex(HMAC-SHA256(key = secret, message = timestamp + \".\" + body))",
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    /// RFC 4231, test case 2.
    #[test]
    fn hmac_sha256_known_answer() {
        assert_eq!(
            hmac_hex(b"Jefe", &[b"what do ya ", b"want for nothing?"]),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn the_signature_covers_timestamp_dot_body() {
        let secret = "ab".repeat(32);
        let sig = signature(&secret, 1_700_000_000, b"{\"id\":\"x\"}");
        assert_eq!(
            sig,
            hmac_hex(secret.as_bytes(), &[b"1700000000.{\"id\":\"x\"}"])
        );
        assert_ne!(sig, signature(&secret, 1_700_000_001, b"{\"id\":\"x\"}"));
        assert_ne!(sig, signature(&secret, 1_700_000_000, b"{\"id\":\"y\"}"));
        assert_eq!(sig.len(), 64);
    }

    #[test]
    fn retries_back_off_exponentially_up_to_an_hour() {
        let base = Duration::from_secs(5);
        let delays: Vec<u64> = (1..=12).map(|a| retry_delay(base, a).as_secs()).collect();
        assert_eq!(
            delays,
            [5, 10, 20, 40, 80, 160, 320, 640, 1_280, 2_560, 3_600, 3_600]
        );
        assert_eq!(retry_delay(base, u32::MAX), MAX_RETRY_DELAY);
        let total: u64 = (1..MAX_ATTEMPTS)
            .map(|a| retry_delay(base, a).as_secs())
            .sum();
        assert!((20 * 3_600..22 * 3_600).contains(&total), "{total}");
    }

    /// The same steps as the web wallet's confirmation meter (`confirm.test.ts`).
    #[test]
    fn the_meter_steps_match_the_web_wallet() {
        assert_eq!(meter_thresholds(Network::Main), [1, 10, 60]);
        assert_eq!(meter_thresholds(Network::Devnet), [2, 20, 120]);
        assert_eq!(meter_thresholds(Network::Regtest), [1, 1, 6]);
    }

    #[test]
    fn only_regtest_takes_another_everyday_step() {
        assert_eq!(thresholds(Network::Regtest, None), [1, 1, 6]);
        assert_eq!(thresholds(Network::Regtest, Some(3)), [1, 3, 6]);
        assert_eq!(thresholds(Network::Regtest, Some(8)), [1, 8, 8]);
        assert_eq!(thresholds(Network::Regtest, Some(0)), [1, 1, 6]);
        assert_eq!(thresholds(Network::Main, Some(1)), [1, 10, 60]);
        assert_eq!(thresholds(Network::Devnet, Some(1)), [2, 20, 120]);
    }

    #[test]
    fn confirmed_is_the_whole_amount_with_every_confirmation_asked_for() {
        let s = |state, confirmations| InvoiceStatus {
            state,
            received: ltr_primitives::Amount::ZERO,
            unconfirmed: ltr_primitives::Amount::ZERO,
            confirmations,
            late: false,
            txids: Vec::new(),
        };
        for state in [InvoiceState::Paid, InvoiceState::Overpaid] {
            assert!(!confirmed(&s(state, 1), 10), "{state:?}: paid, not yet");
            assert!(!confirmed(&s(state, 9), 10));
            assert!(confirmed(&s(state, 10), 10));
            assert!(confirmed(&s(state, 11), 10));
        }
        for state in [
            InvoiceState::Unpaid,
            InvoiceState::Pending,
            InvoiceState::Underpaid,
            InvoiceState::Expired,
        ] {
            assert!(!confirmed(&s(state, 60), 10), "{state:?}");
        }
    }

    /// The webhook is set by flag only, and its secret and state are the command line's: a
    /// browser session can call neither method.
    #[test]
    fn a_browser_session_cannot_reach_the_webhook_methods() {
        for m in ["getwebhookinfo", "getwebhooksecret"] {
            assert!(crate::methods::METHODS.contains(&m), "{m}");
            assert!(!crate::web::WEB_METHODS.contains(&m), "{m}");
        }
        assert!(
            !crate::methods::METHODS
                .iter()
                .any(|m| m.contains("webhook") && m.starts_with("set")),
            "no method sets the webhook URL"
        );
    }

    #[test]
    fn what_counts_as_undone() {
        // (status, received, of which in blocks, meter stage)
        let s = |status: &str, received, confirmed, stage| Seen {
            status: status.into(),
            late: false,
            received,
            confirmed,
            stage,
            events: 1,
        };
        // Taken back: a payment out of a block or dropped, or in a newer block.
        assert!(undone(&s("paid", 5, 5, 2), &s("unpaid", 0, 0, 0)));
        assert!(undone(&s("paid", 5, 5, 2), &s("pending", 5, 0, 0)));
        assert!(undone(&s("paid", 5, 5, 3), &s("paid", 5, 5, 2)));
        assert!(undone(&s("pending", 5, 0, 0), &s("unpaid", 0, 0, 0)));
        assert!(undone(&s("overpaid", 7, 7, 2), &s("underpaid", 4, 4, 2)));
        assert!(undone(&s("underpaid", 4, 4, 3), &s("pending", 4, 0, 0)));
        assert!(undone(&s("underpaid", 4, 4, 3), &s("underpaid", 4, 4, 1)));
        // `confirmed` was said and no longer holds: the payment is in a newer block, and one more
        // came with it.
        assert!(undone(&s("paid", 5, 5, 2), &s("overpaid", 7, 7, 1)));
        assert!(undone(&s("overpaid", 7, 7, 3), &s("overpaid", 8, 8, 1)));
        // Not taken back.
        assert!(!undone(&s("paid", 5, 5, 1), &s("overpaid", 7, 7, 1)));
        assert!(!undone(&s("paid", 5, 5, 3), &s("overpaid", 7, 7, 3)));
        assert!(!undone(&s("pending", 5, 0, 0), &s("paid", 5, 5, 2)));
        assert!(!undone(&s("paid", 5, 5, 2), &s("overpaid", 7, 7, 2)));
        assert!(!undone(&s("unpaid", 0, 0, 0), &s("expired", 0, 0, 0)));
        // A top-up of an underpaid invoice: not in a block yet (pending, no steps), then in one
        // (paid, or still underpaid, at the new payment's step).
        assert!(!undone(&s("underpaid", 8, 8, 3), &s("pending", 10, 8, 0)));
        assert!(!undone(&s("underpaid", 8, 8, 3), &s("paid", 10, 10, 1)));
        assert!(!undone(&s("underpaid", 8, 8, 3), &s("underpaid", 9, 9, 1)));
    }
}
