//! Wallet password guessing (docs/WALLET.md, "Password attempts").
//!
//! Every method that checks the wallet password (`unlock` from the command line or a browser,
//! `changepassword`, `revealmnemonic`, `checkrecoverywords`, `encryptwalletdb`,
//! `decryptwalletdb`) goes through one [`PasswordGuard`] per wallet. Three wrong passwords in a
//! row cost nothing more than the key derivation; after that each wrong one makes the next try
//! wait 1 s, then 2 s, 4 s … up to 60 s, and a right one starts the count again. A try made
//! while a wait is pending is refused with [`WALLET_TOO_MANY_ATTEMPTS`] without looking at the
//! password, and checks run one at a time, so parallel requests cannot try more than one
//! password per wait. Each wrong password is logged with the method and the count, never the
//! password or words.
//!
//! The count lives in memory: a restart of the service (which needs the cookie or the user's
//! account) starts it again. A host whose process anyone holding the device can end (the Android
//! app: a force-stop) keeps it in a file of its private storage instead ([`PasswordGuard::keep_in`],
//! security review C, L6): each try is written there before its key derivation runs, and the wait
//! starts again in full when the file is read back, so neither a restart nor a clock moved
//! forward shortens it. Offline commands of `ltr-wallet-cli` read the wallet file directly and are
//! not counted: whoever can read the file can guess against it anyway, at the cost of the key
//! derivation, which is what [WAL-3]'s Argon2id parameters are for.

#[cfg(feature = "native")]
use std::path::{Path, PathBuf};
#[cfg(feature = "native")]
use std::sync::OnceLock;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ltr_wallet::clock::Instant;

use ltr_json::RpcError;
use ltr_wallet::WalletError;

use crate::methods::wallet_err;

/// Too many wrong passwords in a row: wait before the next try (Lataris; docs/WALLET.md,
/// "Password attempts").
pub const WALLET_TOO_MANY_ATTEMPTS: i64 = -52;
/// Wrong passwords in a row that cost no wait.
pub const FREE_ATTEMPTS: u32 = 3;
/// The wait after the first wrong password past [`FREE_ATTEMPTS`]; it doubles with each one.
pub const FIRST_WAIT: Duration = Duration::from_secs(1);
/// The longest wait.
pub const MAX_WAIT: Duration = Duration::from_mins(1);

/// How long the next try waits after `failures` wrong passwords in a row (`None`: not at all).
pub fn wait_after(failures: u32) -> Option<Duration> {
    let doublings = failures.checked_sub(FREE_ATTEMPTS)?;
    let secs = FIRST_WAIT
        .as_secs()
        .checked_shl(doublings)
        .filter(|s| *s <= MAX_WAIT.as_secs())
        .unwrap_or(MAX_WAIT.as_secs());
    Some(Duration::from_secs(secs))
}

#[derive(Debug, Default)]
struct State {
    /// Wrong passwords in a row.
    failures: u32,
    /// No password is tried before this.
    wait_until: Option<Instant>,
}

/// The password attempts of one wallet.
#[derive(Debug, Default)]
pub struct PasswordGuard {
    /// Held for the whole of each check: checks run one at a time and see each other's result.
    state: Mutex<State>,
    /// Where the count is kept across restarts ([`PasswordGuard::keep_in`]), if anywhere.
    #[cfg(feature = "native")]
    file: OnceLock<PathBuf>,
}

/// Whole seconds from `now` to `until`, rounded up (at least 1).
fn secs_until(until: Instant, now: Instant) -> u64 {
    let left = until.saturating_duration_since(now);
    left.as_secs()
        .saturating_add(u64::from(left.subsec_nanos() > 0))
        .max(1)
}

impl PasswordGuard {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep the count in the file `path` from now on (a host whose process can be ended at will:
    /// the Android app). A count already there is read back, with its wait started again in full.
    #[cfg(feature = "native")]
    pub fn keep_in(&self, path: &Path) -> std::io::Result<()> {
        let failures = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("failures")?.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                // A file that does not read is a count of more than the free tries.
                .unwrap_or(FREE_ATTEMPTS + 1),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e),
        };
        {
            let mut st = self.state();
            st.failures = st.failures.max(failures);
            st.wait_until = wait_after(st.failures).map(|w| Instant::now() + w);
        }
        self.file
            .set(path.to_path_buf())
            .map_err(|_| std::io::Error::other("the count is kept in a file already"))
    }

    /// Write `failures` to the kept file, if there is one (replaced whole, then synced).
    #[cfg(feature = "native")]
    fn save(&self, failures: u32) -> Result<(), RpcError> {
        let Some(path) = self.file.get() else {
            return Ok(());
        };
        let tmp = path.with_extension("tmp");
        let write = || -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(
                serde_json::json!({ "failures": failures })
                    .to_string()
                    .as_bytes(),
            )?;
            f.sync_all()?;
            std::fs::rename(&tmp, path)
        };
        write().map_err(|e| {
            tracing::warn!(error = %e, "could not keep the count of wrong passwords");
            RpcError::new(
                ltr_json::error::MISC_ERROR,
                "could not keep the count of wrong passwords".to_owned(),
            )
        })
    }

    /// Nowhere to keep the count without a file system.
    #[cfg(not(feature = "native"))]
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    const fn save(&self, _failures: u32) -> Result<(), RpcError> {
        Ok(())
    }

    /// Run `check`, which verifies the wallet password for `method`, unless a wait is pending
    /// (then [`WALLET_TOO_MANY_ATTEMPTS`], and `check` does not run). A wrong password
    /// ([`WalletError::Decrypt`]) counts; success clears the count; any other error leaves it.
    pub fn check<T>(
        &self,
        method: &str,
        check: impl FnOnce() -> Result<T, WalletError>,
    ) -> Result<T, RpcError> {
        self.check_with(method, Instant::now, check)
    }

    /// [`PasswordGuard::check`] on the clock `now` (tests move it).
    fn check_with<T>(
        &self,
        method: &str,
        now: impl Fn() -> Instant,
        check: impl FnOnce() -> Result<T, WalletError>,
    ) -> Result<T, RpcError> {
        let mut st = self.state();
        let at = now();
        if let Some(until) = st.wait_until.filter(|u| at < *u) {
            let secs = secs_until(until, at);
            tracing::warn!(
                method,
                failures = st.failures,
                wait_secs = secs,
                "a wallet password try refused: too many wrong passwords in a row"
            );
            return Err(RpcError::new(
                WALLET_TOO_MANY_ATTEMPTS,
                format!("too many attempts, try again in {secs} s"),
            )
            .with_reason("too_many_attempts")
            .with_data("wait_secs", serde_json::json!(secs)));
        }
        // Kept as spent before the key derivation runs: a process ended during it has used its try.
        self.save(st.failures.saturating_add(1))?;
        match check() {
            Ok(v) => {
                if st.failures > 0 {
                    tracing::info!(
                        method,
                        after = st.failures,
                        "the wallet password was right after wrong ones"
                    );
                }
                *st = State::default();
                self.save(0)?;
                Ok(v)
            }
            Err(WalletError::Decrypt) => {
                st.failures = st.failures.saturating_add(1);
                let wait = wait_after(st.failures);
                st.wait_until = wait.map(|w| now() + w);
                tracing::warn!(
                    method,
                    failures = st.failures,
                    wait_secs = wait.map(|w| w.as_secs()),
                    "wrong wallet password"
                );
                Err(wallet_err(&WalletError::Decrypt))
            }
            Err(e) => {
                // Not a wrong password: the count is as it was.
                self.save(st.failures)?;
                Err(wallet_err(&e))
            }
        }
    }

    /// Wrong passwords in a row so far.
    pub fn failures(&self) -> u32 {
        self.state().failures
    }

    /// Start again (a new wallet was installed).
    pub fn reset(&self) {
        *self.state() = State::default();
        let _ = self.save(0);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn waits_double_from_the_fourth_wrong_password_up_to_a_minute() {
        assert_eq!(wait_after(0), None);
        assert_eq!(wait_after(FREE_ATTEMPTS - 1), None);
        let secs: Vec<u64> = (FREE_ATTEMPTS..FREE_ATTEMPTS + 9)
            .map(|n| wait_after(n).unwrap().as_secs())
            .collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(wait_after(u32::MAX), Some(MAX_WAIT));
    }

    /// A clock the test moves.
    struct Clock(Mutex<Instant>);

    impl Clock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
        fn pass(&self, d: Duration) {
            *self.0.lock().unwrap() += d;
        }
    }

    #[test]
    fn three_wrong_passwords_are_free_then_each_waits_and_a_right_one_resets() {
        let g = PasswordGuard::default();
        let clock = Clock(Mutex::new(Instant::now()));
        let wrong = || Err::<(), _>(WalletError::Decrypt);
        let right = || Ok::<(), WalletError>(());
        let tried = AtomicU32::new(0);
        let attempt = |ok: bool| {
            g.check_with(
                "unlock",
                || clock.now(),
                || {
                    tried.fetch_add(1, Ordering::SeqCst);
                    if ok { right() } else { wrong() }
                },
            )
        };
        for n in 1..=3 {
            assert_eq!(attempt(false).unwrap_err().code, -14, "wrong password {n}");
        }
        assert_eq!(g.failures(), 3);
        // From now on each try waits: the first 1 s, refused without trying the password.
        for (wait, label) in [(1, "4th"), (2, "5th"), (4, "6th")] {
            let before = tried.load(Ordering::SeqCst);
            let e = attempt(true).unwrap_err();
            assert_eq!(e.code, WALLET_TOO_MANY_ATTEMPTS, "{label}");
            assert_eq!(
                e.message,
                format!("too many attempts, try again in {wait} s")
            );
            // A right password is refused too while the wait is pending: no free guess.
            assert_eq!(tried.load(Ordering::SeqCst), before, "not tried");
            clock.pass(Duration::from_millis(wait * 1000 - 1));
            assert_eq!(attempt(false).unwrap_err().code, WALLET_TOO_MANY_ATTEMPTS);
            clock.pass(Duration::from_millis(1));
            assert_eq!(
                attempt(false).unwrap_err().code,
                -14,
                "{label} tried after {wait} s"
            );
        }
        assert_eq!(g.failures(), 6);
        clock.pass(Duration::from_secs(8));
        attempt(true).unwrap();
        assert_eq!(g.failures(), 0, "a right password resets the count");
        for _ in 0..3 {
            attempt(false).unwrap_err();
        }
        assert_eq!(attempt(true).unwrap_err().code, WALLET_TOO_MANY_ATTEMPTS);
        // Other errors (a refused new password, a watch-only wallet) are not wrong passwords.
        clock.pass(Duration::from_secs(1));
        let other = g.check_with(
            "changepassword",
            || clock.now(),
            || Err::<(), _>(WalletError::Invalid("Use at least 10 characters.".into())),
        );
        assert_eq!(other.unwrap_err().code, -8);
        assert_eq!(g.failures(), 3);
        // The cap: never more than a minute.
        for _ in 0..20 {
            clock.pass(MAX_WAIT);
            attempt(false).unwrap_err();
        }
        let e = attempt(false).unwrap_err();
        assert_eq!(e.message, "too many attempts, try again in 60 s");
    }

    #[cfg(feature = "native")]
    #[test]
    fn a_kept_count_and_its_wait_survive_a_restart() {
        // covers: review C, L6 (the Android app keeps the count in its private storage, so a
        // force-stop does not start it again)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attempts");
        let g = PasswordGuard::default();
        g.keep_in(&path).unwrap();
        // The free tries, then the next one is already refused (a wait of 1 s).
        for _ in 0..FREE_ATTEMPTS {
            g.check("unlock", || Err::<(), _>(WalletError::Decrypt))
                .unwrap_err();
        }
        assert_eq!(g.failures(), FREE_ATTEMPTS);
        drop(g);
        // The process ends; the next one reads the count, and the wait runs again.
        let again = PasswordGuard::default();
        again.keep_in(&path).unwrap();
        assert_eq!(again.failures(), FREE_ATTEMPTS);
        let tried = AtomicU32::new(0);
        let e = again
            .check("unlock", || {
                tried.fetch_add(1, Ordering::SeqCst);
                Ok::<(), WalletError>(())
            })
            .unwrap_err();
        assert_eq!(e.code, WALLET_TOO_MANY_ATTEMPTS);
        assert_eq!(tried.load(Ordering::SeqCst), 0, "not tried during the wait");
        // The wait starts again in full at each start: no clock (set forward, or reset by a
        // reboot) can shorten it.
        std::fs::write(&path, "{\"failures\":9}").unwrap();
        let long = PasswordGuard::default();
        long.keep_in(&path).unwrap();
        let e = long
            .check("unlock", || Ok::<(), WalletError>(()))
            .unwrap_err();
        assert_eq!(e.message, "too many attempts, try again in 60 s");
    }

    #[cfg(feature = "native")]
    #[test]
    fn a_try_is_kept_before_the_password_is_checked() {
        // covers: review C, L6 (an app stopped during the key derivation has spent its try)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attempts");
        let g = PasswordGuard::default();
        g.keep_in(&path).unwrap();
        g.check("unlock", || {
            let during = PasswordGuard::default();
            during.keep_in(&path).unwrap();
            assert_eq!(during.failures(), 1, "counted while the check runs");
            Ok::<(), WalletError>(())
        })
        .unwrap();
        let after = PasswordGuard::default();
        after.keep_in(&path).unwrap();
        assert_eq!(after.failures(), 0, "a right password clears it");
    }

    #[test]
    fn parallel_requests_cannot_try_more_passwords_than_the_waits_allow() {
        // 32 threads guessing at once, each check taking a while (as the key derivation does),
        // on a clock that stands still: checks run one at a time, so the three free tries reach
        // the password and every other one is refused while the first wait is pending.
        let g = Arc::new(PasswordGuard::default());
        let tried = Arc::new(AtomicU32::new(0));
        let t0 = Instant::now();
        let threads: Vec<_> = (0..32)
            .map(|_| {
                let (g, tried) = (Arc::clone(&g), Arc::clone(&tried));
                std::thread::spawn(move || {
                    g.check_with(
                        "unlock",
                        || t0,
                        || {
                            tried.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(20));
                            Err::<(), _>(WalletError::Decrypt)
                        },
                    )
                    .unwrap_err()
                    .code
                })
            })
            .collect();
        let codes: Vec<i64> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(tried.load(Ordering::SeqCst), FREE_ATTEMPTS);
        assert_eq!(codes.iter().filter(|c| **c == -14).count(), 3);
        assert_eq!(
            codes
                .iter()
                .filter(|c| **c == WALLET_TOO_MANY_ATTEMPTS)
                .count(),
            29
        );
    }
}
