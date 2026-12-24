//! The webhook files in the wallet directory: the signing secret (`webhook.secret`), what was
//! last reported for each invoice (`webhooks/state.json`), the events not delivered yet (one
//! file each in `webhooks/outbox/`) and those given up on (`webhooks/failed/`). Every file is
//! written whole to a temporary name and renamed, so a crash leaves the old or the new one.

use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::fs::{File, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};
use zeroize::Zeroizing;

/// The signing secret's file, in the wallet directory (mode 0600).
pub const SECRET_FILE: &str = "webhook.secret";
/// The webhook directory, in the wallet directory.
pub(super) const DIR: &str = "webhooks";
const STATE_FILE: &str = "state.json";
const OUTBOX: &str = "outbox";
const FAILED: &str = "failed";
/// Given-up events kept for inspection; older ones are deleted.
pub const MAX_FAILED: usize = 1_000;

/// Write `bytes` to `path` whole: a temporary file (mode 0600; on Windows an owner-only ACL),
/// synced, then renamed.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    #[cfg(unix)]
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(fail)?;
    #[cfg(windows)]
    let mut f = ltr_windows::private::create_file(&tmp, ltr_windows::private::Create::Truncate)
        .map_err(fail)?;
    f.write_all(bytes).map_err(fail)?;
    f.sync_all().map_err(fail)?;
    drop(f);
    fs::rename(&tmp, path).map_err(fail)?;
    // Windows cannot open a directory as a file (nor needs to: NTFS journals the rename).
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        // Make the rename itself durable; a failure here only weakens that.
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

fn is_secret(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The signing secret in `<walletdir>/webhook.secret`, if there is one (never made here).
pub fn read_secret(walletdir: &Path) -> Result<Option<Zeroizing<String>>, String> {
    let path = walletdir.join(SECRET_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let text = Zeroizing::new(text);
            let s = text.trim();
            if is_secret(s) {
                return Ok(Some(Zeroizing::new(s.to_owned())));
            }
            Err(format!(
                "{} is damaged (expected 64 hex characters): delete it to make a new secret, and give the new one to the receiver",
                path.display()
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// The signing secret: 32 random bytes as 64 lower-case hex characters, made on first use and
/// kept in `<walletdir>/webhook.secret` (mode 0600). Receivers use the 64 characters as the HMAC
/// key. Never logged.
pub fn load_or_create_secret(walletdir: &Path) -> Result<Zeroizing<String>, String> {
    static CREATE: Mutex<()> = Mutex::new(());
    let _one_at_a_time = CREATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(s) = read_secret(walletdir)? {
        return Ok(s);
    }
    let path = walletdir.join(SECRET_FILE);
    let mut raw = Zeroizing::new([0u8; 32]);
    getrandom::fill(raw.as_mut()).map_err(|_| "no randomness available".to_owned())?;
    let secret = Zeroizing::new(hex::encode(raw.as_ref()));
    let mut line = Zeroizing::new(secret.as_str().to_owned());
    line.push('\n');
    write_atomic(&path, line.as_bytes())?;
    tracing::info!(file = %path.display(), "made a new webhook signing secret (ltr-wallet-cli invoice webhook-secret shows it)");
    Ok(secret)
}

/// 16 random hex characters: a part of an event's id.
pub(super) fn random_name() -> Result<String, String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|_| "no randomness available".to_owned())?;
    Ok(hex::encode(b))
}

/// What was last reported for one invoice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Seen {
    /// The status name (`unpaid`, `pending`, …).
    pub status: String,
    /// The `late` flag.
    pub late: bool,
    /// Units received.
    pub received: u64,
    /// The part of `received` in blocks.
    pub confirmed: u64,
    /// The confirmation meter stage, 0 (not in a block, or below the first step) to 3.
    pub stage: u8,
    /// Events made for this invoice so far.
    pub events: u64,
}

impl Seen {
    /// Every invoice's state when it is made: unpaid, nothing received, no confirmations.
    pub(super) fn created() -> Self {
        Self {
            status: "unpaid".into(),
            late: false,
            received: 0,
            confirmed: 0,
            stage: 0,
            events: 0,
        }
    }

    /// Whether the event that reported this said `confirmed`: settled, at the meter's "everyday"
    /// step or past it.
    pub(super) fn told_confirmed(&self) -> bool {
        matches!(self.status.as_str(), "paid" | "overpaid") && self.stage >= 2
    }

    fn to_json(&self) -> Value {
        json!({
            "status": self.status,
            "late": self.late,
            "received_units": self.received,
            "confirmed_units": self.confirmed,
            "stage": self.stage,
            "events": self.events,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let status = v.get("status")?.as_str()?.to_owned();
        let received = v.get("received_units")?.as_u64()?;
        // Written before `confirmed_units` was kept: a settled invoice's payments were in
        // blocks, an unsettled one's are counted as not.
        let confirmed = match v.get("confirmed_units") {
            Some(c) => c.as_u64()?,
            None if matches!(status.as_str(), "paid" | "overpaid" | "underpaid") => received,
            None => 0,
        };
        Some(Self {
            status,
            late: v.get("late")?.as_bool()?,
            received,
            confirmed,
            stage: u8::try_from(v.get("stage")?.as_u64()?).ok()?,
            events: v.get("events")?.as_u64()?,
        })
    }
}

/// What the webhooks remember between runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    /// A random name for this wallet's events ([`random_name`]), the first part of every event
    /// id, so ids from two wallets never collide at one receiver.
    pub instance: String,
    /// The number the next event's file gets.
    pub next_seq: u64,
    /// What was last reported, by invoice id.
    pub invoices: BTreeMap<u64, Seen>,
}

impl State {
    /// A fresh state with a random instance name.
    pub(super) fn new() -> Result<Self, String> {
        Ok(Self {
            instance: random_name()?,
            next_seq: 1,
            invoices: BTreeMap::new(),
        })
    }

    /// Take in what the queued events say was reported. Each event is written before the
    /// state that records it, so after a crash (or a state that could not be saved) between
    /// the two, the state is behind the outbox: without this the next scan would compare with
    /// the older state and make an event with an id that is already queued, and drop the change.
    pub(super) fn absorb(&mut self, queue: &[Event]) {
        for e in queue {
            if let Some(after) = &e.after
                && self
                    .invoices
                    .get(&e.invoice)
                    .is_none_or(|s| s.events < after.events)
            {
                self.invoices.insert(e.invoice, after.clone());
            }
            self.next_seq = self.next_seq.max(e.seq.saturating_add(1));
        }
    }

    fn to_json(&self) -> Value {
        let invoices: serde_json::Map<String, Value> = self
            .invoices
            .iter()
            .map(|(id, s)| (id.to_string(), s.to_json()))
            .collect();
        json!({
            "version": 1,
            "instance": self.instance,
            "next_seq": self.next_seq,
            "invoices": invoices,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        if v.get("version")?.as_u64()? != 1 {
            return None;
        }
        let mut invoices = BTreeMap::new();
        for (id, s) in v.get("invoices")?.as_object()? {
            invoices.insert(id.parse().ok()?, Seen::from_json(s)?);
        }
        Some(Self {
            instance: v.get("instance")?.as_str()?.to_owned(),
            next_seq: v.get("next_seq")?.as_u64()?,
            invoices,
        })
    }
}

/// One event, delivered or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Event {
    /// Its place in the outbox (file name).
    pub seq: u64,
    /// The id receivers dedupe on: `<instance>-<invoice>-<n>-<start>` (without `<start>` in an
    /// event file written before it was added).
    pub id: String,
    /// The invoice it is about.
    pub invoice: u64,
    /// What it reports, as the state records it once the event is queued (`None` in an event
    /// file written before this was kept).
    pub after: Option<Seen>,
    /// Failed attempts so far.
    pub attempts: u32,
    /// When to try next (Unix milliseconds).
    pub next_attempt_ms: u64,
    /// Why the last attempt failed.
    pub last_error: Option<String>,
    /// The JSON body, exactly as sent each time.
    pub body: String,
}

impl Event {
    fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "seq": self.seq,
            "id": self.id,
            "invoice": self.invoice,
            "after": self.after.as_ref().map(Seen::to_json),
            "attempts": self.attempts,
            "next_attempt_ms": self.next_attempt_ms,
            "last_error": self.last_error,
            "body": self.body,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        if v.get("version")?.as_u64()? != 1 {
            return None;
        }
        let id = v.get("id")?.as_str()?.to_owned();
        let invoice = match v.get("invoice") {
            Some(i) => i.as_u64()?,
            // `<instance>-<invoice>-…`, the instance being hex.
            None => id.split('-').nth(1)?.parse().ok()?,
        };
        let after = match v.get("after") {
            None | Some(Value::Null) => None,
            Some(s) => Some(Seen::from_json(s)?),
        };
        Some(Self {
            seq: v.get("seq")?.as_u64()?,
            id,
            invoice,
            after,
            attempts: u32::try_from(v.get("attempts")?.as_u64()?).ok()?,
            next_attempt_ms: v.get("next_attempt_ms")?.as_u64()?,
            last_error: v
                .get("last_error")
                .and_then(Value::as_str)
                .map(str::to_owned),
            body: v.get("body")?.as_str()?.to_owned(),
        })
    }

    fn file_name(&self) -> String {
        format!("{:020}.json", self.seq)
    }
}

/// The webhook directory.
pub(super) struct Store {
    root: PathBuf,
}

/// What [`Store::open`] found.
pub(super) struct Loaded {
    /// The store.
    pub store: Store,
    /// The state, or `None` the first time (nothing was reported yet).
    pub state: Option<State>,
    /// Events not delivered yet, oldest first.
    pub queue: Vec<Event>,
}

impl Store {
    /// Open (or make) `<walletdir>/webhooks` and read what is there. A damaged event file is
    /// renamed `*.bad` and skipped, with a warning.
    pub(super) fn open(walletdir: &Path) -> Result<Loaded, String> {
        let root = walletdir.join(DIR);
        for d in [root.join(OUTBOX), root.join(FAILED)] {
            fs::create_dir_all(&d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
        }
        let store = Self { root };
        let state_path = store.root.join(STATE_FILE);
        let state = match fs::read(&state_path) {
            Ok(bytes) => Some(
                serde_json::from_slice(&bytes)
                    .ok()
                    .as_ref()
                    .and_then(State::from_json)
                    .ok_or_else(|| {
                        format!(
                            "{} is damaged: move it away to start over (changes until then are not reported)",
                            state_path.display()
                        )
                    })?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", state_path.display())),
        };
        let mut queue = Vec::new();
        let outbox = store.root.join(OUTBOX);
        let entries =
            fs::read_dir(&outbox).map_err(|e| format!("cannot read {}: {e}", outbox.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            match path.extension().and_then(|x| x.to_str()) {
                Some("json") => {}
                Some("tmp") => {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                _ => continue,
            }
            let event = fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .as_ref()
                .and_then(Event::from_json);
            if let Some(e) = event {
                queue.push(e);
            } else {
                tracing::warn!(file = %path.display(), "skipping a damaged webhook event file (renamed .bad)");
                let _ = fs::rename(&path, path.with_extension("bad"));
            }
        }
        queue.sort_by_key(|e| e.seq);
        Ok(Loaded {
            store,
            state,
            queue,
        })
    }

    /// Save the state.
    pub(super) fn save_state(&self, state: &State) -> Result<(), String> {
        write_atomic(
            &self.root.join(STATE_FILE),
            state.to_json().to_string().as_bytes(),
        )
    }

    /// Write `event` to the outbox (new, or after a failed attempt).
    pub(super) fn put(&self, event: &Event) -> Result<(), String> {
        write_atomic(
            &self.root.join(OUTBOX).join(event.file_name()),
            event.to_json().to_string().as_bytes(),
        )
    }

    /// Delete a delivered event.
    pub(super) fn remove(&self, event: &Event) -> Result<(), String> {
        let path = self.root.join(OUTBOX).join(event.file_name());
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot delete {}: {e}", path.display())),
        }
    }

    /// Move an event given up on to `failed/`, keeping the newest [`MAX_FAILED`] there.
    pub(super) fn fail(&self, event: &Event) -> Result<(), String> {
        let failed = self.root.join(FAILED);
        write_atomic(
            &failed.join(event.file_name()),
            event.to_json().to_string().as_bytes(),
        )?;
        self.remove(event)?;
        let mut names = self.failed_names();
        if names.len() > MAX_FAILED {
            names.sort();
            let excess = names.len() - MAX_FAILED;
            for name in names.iter().take(excess) {
                let _ = fs::remove_file(failed.join(name));
            }
        }
        Ok(())
    }

    fn failed_names(&self) -> Vec<String> {
        fs::read_dir(self.root.join(FAILED)).map_or_else(
            |_| Vec::new(),
            |entries| {
                entries
                    .flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            },
        )
    }

    /// Events given up on and still kept.
    pub(super) fn failed_count(&self) -> usize {
        self.failed_names().len()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn event(seq: u64) -> Event {
        Event {
            seq,
            id: format!("abc-1-{seq}"),
            invoice: 1,
            after: None,
            attempts: 0,
            next_attempt_ms: 5,
            last_error: None,
            body: format!("{{\"n\":{seq}}}"),
        }
    }

    #[test]
    fn the_secret_is_made_once_private_and_stable() {
        let tmp = tempfile::tempdir().unwrap();
        let s = load_or_create_secret(tmp.path()).unwrap();
        assert!(is_secret(&s));
        #[cfg(unix)]
        {
            let mode = fs::metadata(tmp.path().join(SECRET_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(windows)]
        assert!(ltr_windows::private::is_owner_only(&tmp.path().join(SECRET_FILE)).unwrap());
        assert_eq!(*load_or_create_secret(tmp.path()).unwrap(), *s);
        fs::write(tmp.path().join(SECRET_FILE), "short\n").unwrap();
        let e = load_or_create_secret(tmp.path()).unwrap_err();
        assert!(e.contains("damaged") && !e.contains("short"), "{e}");
    }

    #[test]
    fn state_and_outbox_survive_a_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let first = Store::open(tmp.path()).unwrap();
        assert!(first.state.is_none() && first.queue.is_empty());
        let mut state = State::new().unwrap();
        state.invoices.insert(
            7,
            Seen {
                status: "paid".into(),
                late: true,
                received: 150,
                confirmed: 100,
                stage: 2,
                events: 3,
            },
        );
        state.next_seq = 12;
        first.store.save_state(&state).unwrap();
        let mut retried = event(11);
        retried.after = Some(Seen {
            status: "overpaid".into(),
            late: false,
            received: 9,
            confirmed: 9,
            stage: 1,
            events: 4,
        });
        retried.attempts = 2;
        retried.last_error = Some("HTTP 500".into());
        for e in [&event(10), &retried, &event(9)] {
            first.store.put(e).unwrap();
        }
        first.store.remove(&event(9)).unwrap();
        first.store.fail(&event(10)).unwrap();
        fs::write(tmp.path().join(DIR).join(OUTBOX).join("x.tmp"), "half").unwrap();
        fs::write(
            tmp.path()
                .join(DIR)
                .join(OUTBOX)
                .join("00000000000000000099.json"),
            "{",
        )
        .unwrap();

        let again = Store::open(tmp.path()).unwrap();
        assert_eq!(again.state, Some(state));
        assert_eq!(again.queue, vec![retried]);
        assert_eq!(again.store.failed_count(), 1);
        assert!(!tmp.path().join(DIR).join(OUTBOX).join("x.tmp").exists());
        assert!(
            tmp.path()
                .join(DIR)
                .join(OUTBOX)
                .join("00000000000000000099.bad")
                .exists()
        );
    }

    #[test]
    fn a_damaged_state_is_an_error_not_a_fresh_start() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(DIR)).unwrap();
        fs::write(tmp.path().join(DIR).join(STATE_FILE), "{\"version\":2}").unwrap();
        assert!(Store::open(tmp.path()).is_err());
    }

    /// The process ends after an event is written and before the state that records it is:
    /// on start the state takes in what the queued events report, so the next change gets the
    /// next id rather than one already queued.
    #[test]
    fn queued_events_bring_a_stale_state_up_to_date() {
        let seen = |status: &str, events| Seen {
            status: status.into(),
            late: false,
            received: 5,
            confirmed: 5,
            stage: 1,
            events,
        };
        let mut state = State::new().unwrap();
        state.next_seq = 3;
        state.invoices.insert(7, seen("pending", 1));
        state.invoices.insert(8, seen("paid", 4));
        let mut e7 = event(5);
        (e7.invoice, e7.after) = (7, Some(seen("paid", 2)));
        let mut e8 = event(6);
        (e8.invoice, e8.after) = (8, Some(seen("pending", 3)));
        let mut e9 = event(7);
        e9.invoice = 9;
        let mut e10 = event(8);
        (e10.invoice, e10.after) = (10, Some(seen("paid", 1)));

        let tmp = tempfile::tempdir().unwrap();
        let first = Store::open(tmp.path()).unwrap();
        first.store.save_state(&state).unwrap();
        for e in [&e7, &e8, &e9, &e10] {
            first.store.put(e).unwrap();
        }
        let again = Store::open(tmp.path()).unwrap();
        assert_eq!(again.queue, vec![e7, e8, e9, e10]);
        let mut state = again.state.unwrap();
        state.absorb(&again.queue);
        assert_eq!(
            state.invoices[&7],
            seen("paid", 2),
            "the queued event is newer"
        );
        assert_eq!(state.invoices[&8], seen("paid", 4), "the state is newer");
        assert!(
            !state.invoices.contains_key(&9),
            "an event without a snapshot"
        );
        assert_eq!(state.invoices[&10], seen("paid", 1), "not in the state yet");
        assert_eq!(state.next_seq, 9);
    }

    /// A state written before `confirmed_units` was kept still loads.
    #[test]
    fn an_older_state_still_loads() {
        let v = json!({ "status": "underpaid", "late": false, "received_units": 4, "stage": 1, "events": 2 });
        assert_eq!(Seen::from_json(&v).unwrap().confirmed, 4);
        let v = json!({ "status": "pending", "late": false, "received_units": 4, "stage": 0, "events": 2 });
        assert_eq!(Seen::from_json(&v).unwrap().confirmed, 0);
        let mut e = event(3).to_json();
        e.as_object_mut().unwrap().remove("invoice");
        e.as_object_mut().unwrap().remove("after");
        assert_eq!(Event::from_json(&e), Some(event(3)));
    }
}
