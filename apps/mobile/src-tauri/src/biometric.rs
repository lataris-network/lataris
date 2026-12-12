//! Unlock with fingerprint or face (docs/ANDROID.md, "Biometric unlock"): when it may be used, and
//! the file that keeps it.
//!
//! Off by default. It is turned on with the wallet password, which the wallet service checks first
//! (a wrong one counts as any other wrong password), and which the Kotlin side
//! (`BiometricPlugin.kt`) then seals with an AES-GCM key of the Android Keystore that only a strong
//! biometric opens, for each use. This module keeps the sealed password and decides when it may be
//! opened; it never sees the key, and the password it gets back goes to the wallet service's own
//! `unlock` ([`crate::biometric_unlock`]).
//!
//! - **Turned off by itself**, the sealed password deleted, when the phone has no fingerprint or face
//!   left, Android invalidated the key (one was added), the password was changed, or the wallet
//!   file is no longer the one it was turned on for (restored, replaced, removed: any change of
//!   `wallet.ltw`, whose SHA-256 is kept). [`Status::off_reason`] says why, until it is turned on
//!   again or the notice is dismissed.
//! - **The password again**, before the next fingerprint unlock, after [`MAX_FAILURES`] failed
//!   biometric attempts (counted across prompts and restarts; a fingerprint unlock that unlocked
//!   the wallet clears them) and [`PASSWORD_EVERY`] after the password was last used. That time is
//!   the longer of what the wall clock and the time since boot say, and a wall clock set back past
//!   the latest one seen counts as the time having passed, so neither setting the clock back nor
//!   restarting the app extends it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Failed biometric attempts in a row after which the password is needed.
pub const MAX_FAILURES: u32 = 5;
/// The longest time between two uses of the password.
pub const PASSWORD_EVERY: Duration = Duration::from_hours(72);
/// How far back the wall clock may go before it counts as set back (network time corrections).
const CLOCK_SLACK: u64 = 300;

/// The wallet password sealed by the Keystore key (AES-GCM, `BiometricPlugin.kt`): the IV and the
/// ciphertext with its tag, base64. Opened only by the Kotlin side, after a biometric prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    /// The IV the Keystore chose.
    pub iv: String,
    /// The sealed password.
    pub data: String,
}

/// A point in time: the wall clock, and the time since the phone started (which no setting moves).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moment {
    /// Seconds since 1970 (the wall clock).
    pub wall: u64,
    /// Seconds since boot, suspend included (`/proc/uptime`), when it can be read.
    pub since_boot: Option<u64>,
    /// Which boot of the phone this is (a hash of its boot id, or of Android's boot count): it
    /// differs after every restart, whatever the clocks say. `None` when neither can be read, and
    /// in a file written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<u64>,
}

/// A boot's key: the first eight bytes of the SHA-256 of what names it.
fn boot_key(name: &str) -> u64 {
    let d = Sha256::digest(name.as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(d.get(..8).unwrap_or(&[0; 8]));
    u64::from_be_bytes(b)
}

/// Android's boot count (`Settings.Global.BOOT_COUNT`) as the phone's side last said it; -1: not
/// known. Used when the boot id cannot be read.
static BOOT_COUNT: AtomicI64 = AtomicI64::new(-1);

/// Note the boot count the phone gave (a negative one is no answer).
pub fn note_boot_count(count: Option<i64>) {
    BOOT_COUNT.store(count.filter(|n| *n >= 0).unwrap_or(-1), Ordering::Relaxed);
}

/// This boot's key: the kernel's boot id (`/proc/sys/kernel/random/boot_id`), else Android's boot
/// count.
fn current_boot() -> Option<u64> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if let Some(id) = id {
        return Some(boot_key(&format!("id:{id}")));
    }
    let count = BOOT_COUNT.load(Ordering::Relaxed);
    (count >= 0).then(|| boot_key(&format!("count:{count}")))
}

impl Moment {
    /// Now.
    pub fn now() -> Self {
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let since_boot = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.split('.').next()?.parse().ok());
        Self {
            wall,
            since_boot,
            boot: current_boot(),
        }
    }
}

/// Why it turned itself off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OffReason {
    /// A fingerprint or face was added (Android invalidated the key), or none is left.
    BiometricsChanged,
    /// The wallet password was changed.
    PasswordChanged,
    /// The wallet file is not the one it was turned on for (restored, replaced, a new password).
    WalletChanged,
    /// The wallet file is gone.
    WalletRemoved,
}

/// Why the password is needed before the next biometric unlock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedsPassword {
    /// [`MAX_FAILURES`] failed attempts.
    Attempts,
    /// [`PASSWORD_EVERY`] passed since the password was used (or the clock was set back).
    Time,
}

/// What the phone offers (`BiometricManager.canAuthenticate(BIOMETRIC_STRONG)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sensor {
    /// A strong (class 3) fingerprint or face sensor, with one enrolled.
    Strong,
    /// No fingerprint or face is enrolled.
    NoneEnrolled,
    /// No strong sensor, or it cannot be used now.
    Unavailable,
}

/// What the page is told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Status {
    /// What the sensor offers, as the phone said (so a device test can tell the plugin answered).
    pub sensor: Sensor,
    /// The phone has a strong fingerprint or face sensor with one enrolled.
    pub available: bool,
    /// Turned on.
    pub enabled: bool,
    /// Turned on, but the password is needed first.
    pub needs_password: Option<NeedsPassword>,
    /// Failed biometric attempts left before the password is needed (0 when off).
    pub failures_left: u32,
    /// Why it turned itself off, until it is turned on again or the notice is dismissed.
    pub off_reason: Option<OffReason>,
}

/// Turned on: the sealed password and what it is bound to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct On {
    sealed: Sealed,
    /// SHA-256 of `wallet.ltw` when it was turned on, hex.
    wallet: String,
    /// Failed biometric attempts in a row.
    failures: u32,
    /// When the password was last used.
    confirmed: Moment,
    /// The latest wall clock seen.
    seen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Saved {
    Off { reason: Option<OffReason> },
    On(On),
}

/// The biometric unlock of one wallet, kept in a file of the app's private storage.
#[derive(Debug)]
pub struct Biometric {
    path: PathBuf,
    saved: Saved,
}

/// Where it is kept for `network`: beside the count of wrong passwords.
pub fn file_for(files: &Path, network: ltr_primitives::Network) -> PathBuf {
    files
        .join("wallet")
        .join(format!("{}.biometric", network.name()))
}

/// SHA-256 of the wallet file at `path` (`None`: there is none).
pub fn wallet_digest(path: &Path) -> std::io::Result<Option<[u8; 32]>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(Sha256::digest(&bytes).into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The phone restarted since the password was used at `then` (security review D, L2): a restart
/// ends the biometric unlock whatever the clocks say, because they can be set.
fn restarted(then: Moment, now: Moment) -> bool {
    match (then.boot, now.boot) {
        (Some(a), Some(b)) => a != b,
        // Kept before the boot was known: the password once, which then keeps it.
        (None, Some(_)) => true,
        // No boot to compare: a shorter time since boot than at the password is a restart.
        (_, None) => matches!((then.since_boot, now.since_boot), (Some(a), Some(b)) if b < a),
    }
}

/// The password is needed for `on` at `now`, and why.
fn needs_password(on: &On, now: Moment) -> Option<NeedsPassword> {
    if on.failures >= MAX_FAILURES {
        return Some(NeedsPassword::Attempts);
    }
    if restarted(on.confirmed, now) {
        return Some(NeedsPassword::Time);
    }
    let set_back = now.wall.saturating_add(CLOCK_SLACK) < on.seen;
    let by_wall = now.wall.saturating_sub(on.confirmed.wall);
    let by_boot = match (on.confirmed.since_boot, now.since_boot) {
        (Some(then), Some(at)) => at.saturating_sub(then),
        _ => 0,
    };
    (set_back || by_wall.max(by_boot) >= PASSWORD_EVERY.as_secs()).then_some(NeedsPassword::Time)
}

impl Biometric {
    /// What is kept at `path` (a file that is missing or does not read: off).
    pub fn open(path: &Path) -> Self {
        let saved = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Saved::Off { reason: None });
        Self {
            path: path.to_path_buf(),
            saved,
        }
    }

    /// Write the state (replaced whole, then synced).
    fn save(&self) -> std::io::Result<()> {
        use std::io::Write;
        let tmp = self.path.with_extension("tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&self.saved).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &self.path)
    }

    fn on_mut(&mut self) -> Option<&mut On> {
        match &mut self.saved {
            Saved::On(on) => Some(on),
            Saved::Off { .. } => None,
        }
    }

    /// Whether it is turned on.
    pub fn is_on(&self) -> bool {
        matches!(self.saved, Saved::On(_))
    }

    /// Check what it is bound to: the wallet file's digest now (`None`: no wallet file) and the
    /// sensor. Turns it off when either says so, and notes the wall clock. Returns whether it
    /// turned off now (the Keystore key is then to be deleted).
    pub fn refresh(
        &mut self,
        wallet: Option<[u8; 32]>,
        sensor: Sensor,
        now: Moment,
    ) -> std::io::Result<bool> {
        let Saved::On(on) = &mut self.saved else {
            return Ok(false);
        };
        let reason = match wallet {
            None => Some(OffReason::WalletRemoved),
            Some(d) if hex::encode(d) != on.wallet => Some(OffReason::WalletChanged),
            Some(_) if sensor == Sensor::NoneEnrolled => Some(OffReason::BiometricsChanged),
            Some(_) => None,
        };
        if let Some(r) = reason {
            return self.turn_off(r);
        }
        if now.wall > on.seen {
            on.seen = now.wall;
            self.save()?;
        }
        Ok(false)
    }

    /// What the page is told, with the phone's `sensor`, at `now`.
    pub fn status(&self, sensor: Sensor, now: Moment) -> Status {
        let available = sensor == Sensor::Strong;
        match &self.saved {
            Saved::Off { reason } => Status {
                sensor,
                available,
                enabled: false,
                needs_password: None,
                failures_left: 0,
                off_reason: *reason,
            },
            Saved::On(on) => Status {
                sensor,
                available,
                enabled: true,
                needs_password: needs_password(on, now),
                failures_left: MAX_FAILURES.saturating_sub(on.failures),
                off_reason: None,
            },
        }
    }

    /// The sealed password and the failed attempts left, when a biometric unlock may be tried now.
    pub fn ready(&self, now: Moment) -> Option<(&Sealed, u32)> {
        match &self.saved {
            Saved::On(on) if needs_password(on, now).is_none() => {
                Some((&on.sealed, MAX_FAILURES.saturating_sub(on.failures)))
            }
            _ => None,
        }
    }

    /// Turn it on with the password `sealed` (just checked by the wallet service) for the wallet
    /// file whose digest is `wallet`.
    pub fn enable(&mut self, sealed: Sealed, wallet: [u8; 32], now: Moment) -> std::io::Result<()> {
        self.saved = Saved::On(On {
            sealed,
            wallet: hex::encode(wallet),
            failures: 0,
            confirmed: now,
            seen: now.wall,
        });
        self.save()
    }

    /// Turned off by the user (also dismisses why it turned itself off). Returns whether it was
    /// on (the Keystore key is then to be deleted).
    pub fn disable(&mut self) -> std::io::Result<bool> {
        let was_on = self.is_on();
        self.saved = Saved::Off { reason: None };
        self.save()?;
        Ok(was_on)
    }

    /// Turned off by itself for `reason`, the sealed password deleted. Returns whether it was on.
    pub fn turn_off(&mut self, reason: OffReason) -> std::io::Result<bool> {
        if !self.is_on() {
            return Ok(false);
        }
        self.saved = Saved::Off {
            reason: Some(reason),
        };
        self.save()?;
        Ok(true)
    }

    /// A prompt is about to be shown: every attempt it allows counts as spent, saved before it
    /// opens (security review D, L1). Killing the app while it is open therefore leaves the
    /// attempts used, not handed back; [`Biometric::settle`] returns those it did not use.
    pub fn begin_prompt(&mut self) -> std::io::Result<()> {
        if let Some(on) = self.on_mut() {
            on.failures = MAX_FAILURES;
            self.save()?;
        }
        Ok(())
    }

    /// `n` more failed biometric attempts (tests: [`Biometric::settle`] is what the app uses).
    #[cfg(test)]
    pub fn failed(&mut self, n: u32) -> std::io::Result<()> {
        if let Some(on) = self.on_mut() {
            on.failures = on.failures.saturating_add(n);
            self.save()?;
        }
        Ok(())
    }

    /// The prompt ended with `n` failed attempts, after `base` failed ones before it.
    pub fn settle(&mut self, base: u32, n: u32) -> std::io::Result<()> {
        if let Some(on) = self.on_mut() {
            on.failures = base.saturating_add(n).min(MAX_FAILURES);
            self.save()?;
        }
        Ok(())
    }

    /// A biometric unlock unlocked the wallet: the failed attempts start again (the time since
    /// the password does not).
    pub fn unlocked(&mut self) -> std::io::Result<()> {
        if let Some(on) = self.on_mut() {
            on.failures = 0;
            self.save()?;
        }
        Ok(())
    }

    /// The wallet was unlocked with its password at `now`: the attempts and the time start again.
    pub fn password_confirmed(&mut self, now: Moment) -> std::io::Result<()> {
        if let Some(on) = self.on_mut() {
            on.failures = 0;
            on.confirmed = now;
            on.seen = on.seen.max(now.wall);
            self.save()?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const HOUR: u64 = 3600;

    fn sealed() -> Sealed {
        Sealed {
            iv: "aXY=".into(),
            data: "ZGF0YQ==".into(),
        }
    }

    fn at(wall: u64, since_boot: Option<u64>) -> Moment {
        Moment {
            wall,
            since_boot,
            boot: None,
        }
    }

    fn at_boot(wall: u64, since_boot: u64, boot: &str) -> Moment {
        Moment {
            wall,
            since_boot: Some(since_boot),
            boot: Some(boot_key(boot)),
        }
    }

    const WALLET: [u8; 32] = [7; 32];
    const OTHER_WALLET: [u8; 32] = [8; 32];
    const T0: u64 = 1_800_000_000;

    /// Turned on at `T0` for `WALLET`, kept in `dir`.
    fn on(dir: &Path) -> Biometric {
        let mut b = Biometric::open(&dir.join("devnet.biometric"));
        b.enable(sealed(), WALLET, at(T0, Some(100))).unwrap();
        b
    }

    #[test]
    fn off_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let b = Biometric::open(&dir.path().join("devnet.biometric"));
        let s = b.status(Sensor::Strong, at(T0, None));
        assert!(s.available);
        assert!(!s.enabled);
        assert_eq!(s.off_reason, None);
        assert_eq!(b.ready(at(T0, None)), None);
    }

    #[test]
    fn the_page_is_told_what_the_sensor_offers() {
        // So a device test can tell "no print enrolled" (the plugin answered) from "no plugin".
        let dir = tempfile::tempdir().unwrap();
        let b = Biometric::open(&dir.path().join("devnet.biometric"));
        assert_eq!(
            b.status(Sensor::NoneEnrolled, at(T0, None)).sensor,
            Sensor::NoneEnrolled
        );
        assert_eq!(
            b.status(Sensor::Strong, at(T0, None)).sensor,
            Sensor::Strong
        );
        assert_eq!(
            serde_json::to_value(b.status(Sensor::Unavailable, at(T0, None))).unwrap()["sensor"],
            "unavailable"
        );
    }

    #[test]
    fn turned_on_it_is_kept_and_ready() {
        let dir = tempfile::tempdir().unwrap();
        let b = on(dir.path());
        let s = b.status(Sensor::Strong, at(T0 + 1, Some(101)));
        assert!(s.enabled);
        assert_eq!(s.needs_password, None);
        assert_eq!(s.failures_left, MAX_FAILURES);
        assert_eq!(
            b.ready(at(T0 + 1, Some(101))),
            Some((&sealed(), MAX_FAILURES))
        );
        // A new start of the app reads it back.
        let again = Biometric::open(&dir.path().join("devnet.biometric"));
        assert_eq!(
            again.ready(at(T0 + 1, Some(101))),
            Some((&sealed(), MAX_FAILURES))
        );
    }

    #[test]
    fn turned_off_by_the_user_it_forgets_the_sealed_password() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        assert!(b.disable().unwrap(), "it was on: the key is to be deleted");
        let s = b.status(Sensor::Strong, at(T0, None));
        assert!(!s.enabled);
        assert_eq!(s.off_reason, None);
        let kept = std::fs::read_to_string(dir.path().join("devnet.biometric")).unwrap();
        assert!(
            !kept.contains("ZGF0YQ=="),
            "no sealed password is kept: {kept}"
        );
        assert!(!b.disable().unwrap(), "already off");
    }

    #[test]
    fn the_sensor_is_needed_but_a_passing_fault_does_not_turn_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        assert!(
            !b.refresh(Some(WALLET), Sensor::Unavailable, at(T0, None))
                .unwrap()
        );
        let s = b.status(Sensor::Unavailable, at(T0, None));
        assert!(!s.available);
        assert!(
            s.enabled,
            "kept: the sensor may be busy or the phone in a pocket"
        );
    }

    #[test]
    fn no_fingerprint_or_face_left_on_the_phone_turns_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        assert!(
            b.refresh(Some(WALLET), Sensor::NoneEnrolled, at(T0, None))
                .unwrap()
        );
        let s = b.status(Sensor::NoneEnrolled, at(T0, None));
        assert!(!s.enabled);
        assert_eq!(s.off_reason, Some(OffReason::BiometricsChanged));
    }

    #[test]
    fn a_new_fingerprint_invalidating_the_key_turns_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        assert!(b.turn_off(OffReason::BiometricsChanged).unwrap());
        assert_eq!(
            b.status(Sensor::Strong, at(T0, None)).off_reason,
            Some(OffReason::BiometricsChanged)
        );
        assert_eq!(b.ready(at(T0, None)), None);
    }

    #[test]
    fn another_wallet_file_turns_it_off() {
        // A password change rewrites wallet.ltw, and so do a restore and a new wallet.
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        assert!(
            !b.refresh(Some(WALLET), Sensor::Strong, at(T0, None))
                .unwrap()
        );
        assert!(
            b.refresh(Some(OTHER_WALLET), Sensor::Strong, at(T0, None))
                .unwrap()
        );
        assert_eq!(
            b.status(Sensor::Strong, at(T0, None)).off_reason,
            Some(OffReason::WalletChanged)
        );
        assert_eq!(b.ready(at(T0, None)), None);
    }

    #[test]
    fn a_removed_wallet_turns_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        assert!(b.refresh(None, Sensor::Strong, at(T0, None)).unwrap());
        assert_eq!(
            b.status(Sensor::Strong, at(T0, None)).off_reason,
            Some(OffReason::WalletRemoved)
        );
    }

    #[test]
    fn turning_it_on_again_clears_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        b.turn_off(OffReason::PasswordChanged).unwrap();
        b.enable(sealed(), OTHER_WALLET, at(T0, None)).unwrap();
        assert_eq!(b.status(Sensor::Strong, at(T0, None)).off_reason, None);
        // And so does turning it off by hand (the notice is dismissed).
        b.turn_off(OffReason::PasswordChanged).unwrap();
        b.disable().unwrap();
        assert_eq!(b.status(Sensor::Strong, at(T0, None)).off_reason, None);
    }

    #[test]
    fn five_failed_attempts_ask_for_the_password() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        b.failed(3).unwrap();
        assert_eq!(b.ready(at(T0, None)), Some((&sealed(), 2)));
        b.failed(1).unwrap();
        assert_eq!(b.ready(at(T0, None)), Some((&sealed(), 1)));
        b.failed(1).unwrap();
        assert_eq!(b.ready(at(T0, None)), None);
        let s = b.status(Sensor::Strong, at(T0, None));
        assert!(s.enabled);
        assert_eq!(s.needs_password, Some(NeedsPassword::Attempts));
        assert_eq!(s.failures_left, 0);
        // Kept across a restart of the app.
        let again = Biometric::open(&dir.path().join("devnet.biometric"));
        assert_eq!(again.ready(at(T0, None)), None);
    }

    #[test]
    fn a_password_unlock_starts_the_attempts_and_the_72_hours_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        b.failed(MAX_FAILURES).unwrap();
        let later = at(T0 + 80 * HOUR, Some(100 + 80 * HOUR));
        assert!(b.ready(later).is_none());
        b.password_confirmed(later).unwrap();
        assert_eq!(b.ready(later), Some((&sealed(), MAX_FAILURES)));
        let much_later = at(T0 + 151 * HOUR, Some(100 + 151 * HOUR));
        assert!(b.ready(much_later).is_some(), "71 h after the password");
    }

    #[test]
    fn a_fingerprint_unlock_clears_the_failures_but_not_the_72_hours() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        b.failed(4).unwrap();
        b.unlocked().unwrap();
        assert_eq!(b.ready(at(T0, Some(100))), Some((&sealed(), MAX_FAILURES)));
        let past = at(T0 + 72 * HOUR, Some(100 + 72 * HOUR));
        assert_eq!(b.ready(past), None, "only the password renews the 72 hours");
    }

    #[test]
    fn after_72_hours_without_the_password_it_asks_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let b = on(dir.path());
        let before = at(T0 + 72 * HOUR - 1, Some(100 + 72 * HOUR - 1));
        assert!(b.ready(before).is_some());
        let after = at(T0 + 72 * HOUR, Some(100 + 72 * HOUR));
        assert_eq!(b.ready(after), None);
        assert_eq!(
            b.status(Sensor::Strong, after).needs_password,
            Some(NeedsPassword::Time)
        );
    }

    #[test]
    fn the_time_since_boot_counts_when_the_wall_clock_was_set_back() {
        // Set back before the app was opened again: the wall clock says an hour, the phone's
        // own clock (time since it started, which no setting changes) says 80 hours.
        let dir = tempfile::tempdir().unwrap();
        let b = on(dir.path());
        assert_eq!(b.ready(at(T0 + HOUR, Some(100 + 80 * HOUR))), None);
    }

    #[test]
    fn a_wall_clock_behind_the_last_one_seen_asks_for_the_password() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on(dir.path());
        b.refresh(Some(WALLET), Sensor::Strong, at(T0 + 10 * HOUR, None))
            .unwrap();
        // After a reboot (no time since boot to compare), the clock is set back to just after T0.
        assert_eq!(b.ready(at(T0 + HOUR, Some(5))), None);
        assert_eq!(
            b.status(Sensor::Strong, at(T0 + HOUR, Some(5)))
                .needs_password,
            Some(NeedsPassword::Time)
        );
        // A few seconds back (a network time correction) does not.
        assert!(b.ready(at(T0 + 10 * HOUR - 30, None)).is_some());
    }

    /// Turned on at `T0` in boot `boot` of the phone.
    fn on_in_boot(dir: &Path, boot: &str) -> Biometric {
        let mut b = Biometric::open(&dir.join("devnet.biometric"));
        b.enable(sealed(), WALLET, at_boot(T0, 100, boot)).unwrap();
        b
    }

    #[test]
    fn a_restart_of_the_phone_asks_for_the_password() {
        // Security review D, L2: after a reboot the password is needed again, inside the 72 hours.
        let dir = tempfile::tempdir().unwrap();
        let b = on_in_boot(dir.path(), "boot-a");
        assert!(b.ready(at_boot(T0 + HOUR, 100 + HOUR, "boot-a")).is_some());
        let after = at_boot(T0 + HOUR, 60, "boot-b");
        assert_eq!(b.ready(after), None);
        assert_eq!(
            b.status(Sensor::Strong, after).needs_password,
            Some(NeedsPassword::Time)
        );
    }

    #[test]
    fn a_restart_and_a_clock_set_to_match_still_ask_for_the_password() {
        // Someone with the device PIN restarts the phone and sets the clock so that neither the
        // wall clock nor the time since boot shows a thing: only the boot differs.
        let dir = tempfile::tempdir().unwrap();
        let b = on_in_boot(dir.path(), "boot-a");
        let looks_like_the_same_phone = at_boot(T0 + 2 * HOUR, 100 + 2 * HOUR, "boot-b");
        assert_eq!(b.ready(looks_like_the_same_phone), None);
    }

    #[test]
    fn the_password_after_a_restart_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = on_in_boot(dir.path(), "boot-a");
        let now = at_boot(T0 + HOUR, 60, "boot-b");
        assert_eq!(b.ready(now), None);
        b.password_confirmed(now).unwrap();
        assert!(
            b.ready(at_boot(T0 + 2 * HOUR, 60 + HOUR, "boot-b"))
                .is_some()
        );
        // And it is kept across a restart of the app.
        let again = Biometric::open(&dir.path().join("devnet.biometric"));
        assert!(
            again
                .ready(at_boot(T0 + 2 * HOUR, 60 + HOUR, "boot-b"))
                .is_some()
        );
    }

    #[test]
    fn a_file_without_a_boot_asks_once_when_the_boot_is_known() {
        // Written before the boot was kept (or while it could not be read).
        let dir = tempfile::tempdir().unwrap();
        let b = on(dir.path());
        assert_eq!(b.ready(at_boot(T0 + HOUR, 100 + HOUR, "boot-a")), None);
        let old = r#"{"state":"on","sealed":{"iv":"aXY=","data":"ZGF0YQ=="},"wallet":"07","failures":0,"confirmed":{"wall":1800000000,"since_boot":100},"seen":1800000000}"#;
        let path = dir.path().join("old.biometric");
        std::fs::write(&path, old).unwrap();
        assert!(Biometric::open(&path).is_on(), "an old file still reads");
    }

    #[test]
    fn without_a_boot_a_shorter_uptime_shows_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let b = on(dir.path());
        assert!(b.ready(at(T0 + HOUR, Some(100 + HOUR))).is_some());
        assert_eq!(b.ready(at(T0 + HOUR, Some(30))), None);
    }

    #[test]
    fn an_unreadable_file_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devnet.biometric");
        std::fs::write(&path, "not json").unwrap();
        let b = Biometric::open(&path);
        assert!(!b.status(Sensor::Strong, at(T0, None)).enabled);
        assert_eq!(b.ready(at(T0, None)), None);
    }

    #[test]
    fn the_file_sits_beside_the_count_of_wrong_passwords() {
        let files = Path::new("/data/data/org.lataris.wallet/files");
        assert_eq!(
            file_for(files, ltr_primitives::Network::Devnet),
            files.join("wallet").join("devnet.biometric")
        );
    }

    #[test]
    fn the_wallet_file_is_known_by_its_digest() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(wallet_digest(&dir.path().join("wallet.ltw")).unwrap(), None);
        std::fs::write(dir.path().join("wallet.ltw"), b"sealed secrets").unwrap();
        let a = wallet_digest(&dir.path().join("wallet.ltw"))
            .unwrap()
            .unwrap();
        std::fs::write(
            dir.path().join("wallet.ltw"),
            b"sealed secrets, new password",
        )
        .unwrap();
        let b = wallet_digest(&dir.path().join("wallet.ltw"))
            .unwrap()
            .unwrap();
        assert_ne!(a, b);
    }
}
