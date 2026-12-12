//! The steps of a biometric unlock (docs/ANDROID.md, "Biometric unlock"): the rules of
//! [`crate::biometric`], the phone's prompt and Keystore key ([`Device`]: `BiometricPlugin.kt`), and
//! the wallet service's own `unlock` in the page's session ([`Wallet`]: the bridge). The password
//! the prompt opens goes to the wallet service only; the page gets an [`Answer`].
//!
//! The wallet service checks each password through its count of wrong passwords, so a biometric
//! unlock waits as a typed password would, and only an unlock that unlocked the wallet clears that
//! count and the failed biometric attempts.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::biometric::{
    Biometric, MAX_FAILURES, Moment, OffReason, Sealed, Sensor, Status, wallet_digest,
};
use crate::bridge::{Bridge, Watched};

/// The longest a browser session may unlock the wallet for (walletd's `MAX_WEB_UNLOCK_SECS`).
const MAX_UNLOCK_SECS: u64 = ltr_walletd::web::MAX_WEB_UNLOCK_SECS;
/// `RPC_WALLET_PASSPHRASE_INCORRECT`.
const WRONG_PASSWORD: i64 = -14;

/// The prompt's words, in the page's language.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PromptTexts {
    /// The title.
    pub title: String,
    /// The button that closes it (Android requires one: "Use the password").
    pub cancel: String,
}

/// The phone's side.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct DeviceState {
    /// What the sensor offers.
    pub sensor: Sensor,
    /// Whether the Keystore key exists.
    pub has_key: bool,
    /// Android's boot count (`Settings.Global.BOOT_COUNT`), when the phone says it: which boot
    /// this is, for a phone whose boot id the app cannot read.
    #[serde(default)]
    pub boot_count: Option<i64>,
}

/// How a biometric prompt ended.
#[derive(Debug, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Prompted<T> {
    /// Recognised: the key did its work.
    Done {
        /// What it gave.
        value: T,
        /// Failed attempts before.
        #[serde(default)]
        failures: u32,
    },
    /// Closed by the person (or by Android).
    Cancelled {
        /// Failed attempts before.
        #[serde(default)]
        failures: u32,
    },
    /// Closed by the app at the failed attempts it allowed.
    TooMany {
        /// Failed attempts.
        #[serde(default)]
        failures: u32,
    },
    /// Android locked the sensor after too many attempts.
    Lockout {
        /// Failed attempts before.
        #[serde(default)]
        failures: u32,
    },
    /// Android invalidated the key (a fingerprint or face was added).
    Invalidated,
    /// The prompt or the Keystore failed.
    Failed {
        /// What failed.
        message: String,
        /// Failed attempts before.
        #[serde(default)]
        failures: u32,
    },
}

impl<T> Prompted<T> {
    /// The same ending with `f` applied to what it gave.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Prompted<U> {
        match self {
            Self::Done { value, failures } => Prompted::Done {
                value: f(value),
                failures,
            },
            Self::Cancelled { failures } => Prompted::Cancelled { failures },
            Self::TooMany { failures } => Prompted::TooMany { failures },
            Self::Lockout { failures } => Prompted::Lockout { failures },
            Self::Invalidated => Prompted::Invalidated,
            Self::Failed { message, failures } => Prompted::Failed { message, failures },
        }
    }
}

/// The phone: its sensor, the Keystore key and the prompt (`BiometricPlugin.kt`).
pub trait Device: Sync {
    /// The sensor, and whether the key exists.
    fn state(&self) -> impl Future<Output = Result<DeviceState, String>> + Send;
    /// Make a new key and seal `secret` with it, after a prompt.
    fn seal(
        &self,
        secret: &str,
        texts: &PromptTexts,
    ) -> impl Future<Output = Result<Prompted<Sealed>, String>> + Send;
    /// Open `sealed`, after a prompt that closes itself after `failures_left` failed attempts.
    fn open(
        &self,
        sealed: &Sealed,
        failures_left: u32,
        texts: &PromptTexts,
    ) -> impl Future<Output = Result<Prompted<Zeroizing<String>>, String>> + Send;
    /// Delete the key.
    fn forget(&self) -> impl Future<Output = Result<(), String>> + Send;
}

/// The wallet service, in the page's session.
pub trait Wallet: Sync {
    /// `getwalletinfo`.
    fn info(&self) -> impl Future<Output = Result<Value, Value>> + Send;
    /// `unlock` with `password` for `secs`.
    fn unlock(&self, password: &str, secs: u64) -> impl Future<Output = Result<(), Value>> + Send;
}

impl Wallet for Bridge {
    async fn info(&self) -> Result<Value, Value> {
        self.app_rpc("getwalletinfo", json!([])).await
    }

    async fn unlock(&self, password: &str, secs: u64) -> Result<(), Value> {
        self.app_rpc("unlock", json!([password, secs]))
            .await
            .map(drop)
    }
}

/// How a step ended, for the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Done as asked.
    Done,
    /// The prompt was closed.
    Cancelled,
    /// The password is needed first ([`Status::needs_password`] says why).
    NeedsPassword,
    /// It turned itself off ([`Status::off_reason`] says why).
    TurnedOff,
    /// Not possible here: no strong sensor with a fingerprint or face, no wallet, or not on.
    Unavailable,
    /// The wallet service refused (`error`: its JSON-RPC error).
    Refused,
    /// The prompt or the Keystore failed (`error.message`).
    Failed,
}

/// What the page is told after each step.
#[derive(Clone, Debug, Serialize)]
pub struct Answer {
    /// How it ended.
    pub outcome: Outcome,
    /// The state now.
    pub status: Status,
    /// The wallet service's error ([`Outcome::Refused`]) or what failed ([`Outcome::Failed`]).
    pub error: Option<Value>,
}

/// The biometric unlock of the app's wallet.
pub struct BiometricUnlock {
    policy: Mutex<Biometric>,
    wallet_file: PathBuf,
    /// One step at a time (one prompt at a time).
    one_at_a_time: tokio::sync::Mutex<()>,
}

/// A failure as an error object for the page.
fn failure(message: impl std::fmt::Display) -> Value {
    json!({ "message": message.to_string() })
}

impl BiometricUnlock {
    /// Kept in `policy_file`, bound to the wallet file at `wallet_file`.
    pub fn new(policy_file: &Path, wallet_file: PathBuf) -> Self {
        Self {
            policy: Mutex::new(Biometric::open(policy_file)),
            wallet_file,
            one_at_a_time: tokio::sync::Mutex::new(()),
        }
    }

    fn policy(&self) -> MutexGuard<'_, Biometric> {
        self.policy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer(&self, outcome: Outcome, sensor: Sensor, error: Option<Value>) -> Answer {
        Answer {
            outcome,
            status: self.policy().status(sensor, Moment::now()),
            error,
        }
    }

    /// Delete the key, saying so in the log if that fails (it protects nothing any more).
    async fn forget<D: Device>(device: &D) {
        if let Err(e) = device.forget().await {
            log::warn!("biometric unlock: the Keystore key could not be deleted: {e}");
        }
    }

    /// The phone's state, with the rules applied to it and to the wallet file: turned off if
    /// either says so, and a key that seals nothing deleted.
    async fn checked<D: Device>(&self, device: &D) -> Result<DeviceState, Answer> {
        let state = device
            .state()
            .await
            .map_err(|e| self.answer(Outcome::Failed, Sensor::Unavailable, Some(failure(e))))?;
        crate::biometric::note_boot_count(state.boot_count);
        let digest = wallet_digest(&self.wallet_file)
            .map_err(|e| self.answer(Outcome::Failed, state.sensor, Some(failure(e))))?;
        let (turned_off, on) = {
            let mut p = self.policy();
            let turned = p
                .refresh(digest, state.sensor, Moment::now())
                .map_err(failure);
            (turned, p.is_on())
        };
        let turned_off =
            turned_off.map_err(|e| self.answer(Outcome::Failed, state.sensor, Some(e)))?;
        if (turned_off || !on) && state.has_key {
            Self::forget(device).await;
        }
        if turned_off {
            return Err(self.answer(Outcome::TurnedOff, state.sensor, None));
        }
        Ok(state)
    }

    /// The state, for the page.
    pub async fn status<D: Device>(&self, device: &D) -> Answer {
        let _one = self.one_at_a_time.lock().await;
        match self.checked(device).await {
            Ok(state) => self.answer(Outcome::Done, state.sensor, None),
            Err(a) => a,
        }
    }

    /// Turn it on with `password`: the wallet must be unlocked by the page's session; the wallet
    /// service checks the password (keeping that unlock's time), then the phone seals it.
    pub async fn enable<D: Device, W: Wallet>(
        &self,
        device: &D,
        wallet: &W,
        password: &str,
        texts: &PromptTexts,
    ) -> Answer {
        let _one = self.one_at_a_time.lock().await;
        let state = match self.checked(device).await {
            Ok(s) => s,
            Err(a) => return a,
        };
        let sensor = state.sensor;
        if sensor != Sensor::Strong {
            return self.answer(Outcome::Unavailable, sensor, None);
        }
        let info = match wallet.info().await {
            Ok(i) => i,
            Err(e) => return self.answer(Outcome::Refused, sensor, Some(e)),
        };
        if info.get("loaded") != Some(&Value::Bool(true)) {
            return self.answer(Outcome::Unavailable, sensor, None);
        }
        let left = info.get("unlocked_for").and_then(Value::as_u64);
        let (Some(false), Some(left)) = (info.get("locked").and_then(Value::as_bool), left) else {
            let locked = json!({
                "code": -13,
                "message": "unlock the wallet with its password first",
                "data": { "reason": "wallet_locked" },
            });
            return self.answer(Outcome::Refused, sensor, Some(locked));
        };
        if let Err(e) = wallet
            .unlock(password, left.clamp(1, MAX_UNLOCK_SECS))
            .await
        {
            return self.answer(Outcome::Refused, sensor, Some(e));
        }
        // Read after the unlock, which may have written the file again (an older file's records).
        let digest = match wallet_digest(&self.wallet_file) {
            Ok(Some(d)) => d,
            Ok(None) => return self.answer(Outcome::Unavailable, sensor, None),
            Err(e) => return self.answer(Outcome::Failed, sensor, Some(failure(e))),
        };
        match device.seal(password, texts).await {
            Ok(Prompted::Done { value, .. }) => {
                let kept = self.policy().enable(value, digest, Moment::now());
                match kept {
                    Ok(()) => self.answer(Outcome::Done, sensor, None),
                    Err(e) => {
                        Self::forget(device).await;
                        self.answer(Outcome::Failed, sensor, Some(failure(e)))
                    }
                }
            }
            Ok(
                Prompted::Cancelled { .. } | Prompted::TooMany { .. } | Prompted::Lockout { .. },
            ) => {
                Self::forget(device).await;
                self.answer(Outcome::Cancelled, sensor, None)
            }
            Ok(Prompted::Invalidated) => {
                Self::forget(device).await;
                self.answer(
                    Outcome::Failed,
                    sensor,
                    Some(failure("the new key was invalidated")),
                )
            }
            Ok(Prompted::Failed { message, .. }) | Err(message) => {
                Self::forget(device).await;
                self.answer(Outcome::Failed, sensor, Some(failure(message)))
            }
        }
    }

    /// Turn it off (and dismiss why it turned itself off): the sealed password and the key go.
    pub async fn disable<D: Device>(&self, device: &D) -> Answer {
        let _one = self.one_at_a_time.lock().await;
        let done = self.policy().disable();
        Self::forget(device).await;
        let sensor = device
            .state()
            .await
            .map_or(Sensor::Unavailable, |s| s.sensor);
        match done {
            Ok(_) => self.answer(Outcome::Done, sensor, None),
            Err(e) => self.answer(Outcome::Failed, sensor, Some(failure(e))),
        }
    }

    /// Unlock the wallet for `secs` with the password the prompt opens.
    pub async fn unlock<D: Device, W: Wallet>(
        &self,
        device: &D,
        wallet: &W,
        secs: u64,
        texts: &PromptTexts,
    ) -> Answer {
        let _one = self.one_at_a_time.lock().await;
        let state = match self.checked(device).await {
            Ok(s) => s,
            Err(a) => return a,
        };
        let sensor = state.sensor;
        let (on, ready) = {
            let p = self.policy();
            (
                p.is_on(),
                p.ready(Moment::now()).map(|(s, left)| (s.clone(), left)),
            )
        };
        if !on || sensor != Sensor::Strong {
            return self.answer(Outcome::Unavailable, sensor, None);
        }
        let Some((sealed, left)) = ready else {
            return self.answer(Outcome::NeedsPassword, sensor, None);
        };
        // The attempts the prompt allows are saved as spent before it opens, so that killing the
        // app while it is open does not hand them back (security review D, L1).
        let base = MAX_FAILURES.saturating_sub(left);
        if let Err(e) = self.policy().begin_prompt() {
            return self.answer(Outcome::Failed, sensor, Some(failure(e)));
        }
        let prompted = match device.open(&sealed, left, texts).await {
            Ok(p) => p,
            Err(e) => {
                self.note_failures(base, 0);
                return self.answer(Outcome::Failed, sensor, Some(failure(e)));
            }
        };
        let (outcome, error) = match prompted {
            Prompted::Done { value, failures } => {
                self.note_failures(base, failures);
                if self.policy().ready(Moment::now()).is_none() {
                    (Outcome::NeedsPassword, None)
                } else {
                    self.unlock_with(device, wallet, &value, secs).await
                }
            }
            Prompted::Cancelled { failures } => {
                self.note_failures(base, failures);
                (Outcome::Cancelled, None)
            }
            Prompted::TooMany { failures } => {
                self.note_failures(base, failures);
                (Outcome::NeedsPassword, None)
            }
            Prompted::Lockout { .. } => {
                self.note_failures(base, MAX_FAILURES);
                (Outcome::NeedsPassword, None)
            }
            Prompted::Invalidated => {
                self.turn_off(device, OffReason::BiometricsChanged).await;
                (Outcome::TurnedOff, None)
            }
            Prompted::Failed { message, failures } => {
                self.note_failures(base, failures);
                (Outcome::Failed, Some(failure(message)))
            }
        };
        self.answer(outcome, sensor, error)
    }

    /// The wallet service's unlock with the opened `password`.
    async fn unlock_with<D: Device, W: Wallet>(
        &self,
        device: &D,
        wallet: &W,
        password: &str,
        secs: u64,
    ) -> (Outcome, Option<Value>) {
        match wallet
            .unlock(password, secs.clamp(1, MAX_UNLOCK_SECS))
            .await
        {
            Ok(()) => {
                if let Err(e) = self.policy().unlocked() {
                    log::warn!("biometric unlock: could not keep its state: {e}");
                }
                (Outcome::Done, None)
            }
            Err(e) if e.get("code").and_then(Value::as_i64) == Some(WRONG_PASSWORD) => {
                // Not the wallet's password any more: the sealed one is of no use.
                self.turn_off(device, OffReason::PasswordChanged).await;
                (Outcome::TurnedOff, None)
            }
            Err(e) => (Outcome::Refused, Some(e)),
        }
    }

    /// The prompt, which began after `base` failed attempts, ended with `n` more.
    fn note_failures(&self, base: u32, n: u32) {
        if let Err(e) = self.policy().settle(base, n) {
            log::warn!("biometric unlock: could not keep the failed attempts: {e}");
        }
    }

    async fn turn_off<D: Device>(&self, device: &D, reason: OffReason) {
        let done = self.policy().turn_off(reason);
        if let Err(e) = done {
            log::warn!("biometric unlock: could not keep its state: {e}");
        }
        Self::forget(device).await;
    }

    /// One of the page's own calls ([`Bridge::watch`]): a password unlock starts the failed
    /// attempts and the time again; a password change turns it off (the key goes at the next
    /// step, when the phone is asked).
    pub fn watched(&self, event: Watched) {
        let mut p = self.policy();
        let done = match event {
            Watched::PasswordUnlock => p.password_confirmed(Moment::now()),
            Watched::PasswordChanged => p.turn_off(OffReason::PasswordChanged).map(drop),
        };
        if let Err(e) = done {
            log::warn!("biometric unlock: could not keep its state: {e}");
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unused_async_trait_impl
)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::json;

    use super::*;
    use crate::biometric::{MAX_FAILURES, NeedsPassword, OffReason, Sealed, Sensor};

    const PASSWORD: &str = "the wallet password";

    fn sealed() -> Sealed {
        Sealed {
            iv: "aXY=".into(),
            data: "c2VhbGVk".into(),
        }
    }

    fn texts() -> PromptTexts {
        PromptTexts {
            title: "Unlock".into(),
            cancel: "Use the password".into(),
        }
    }

    /// The phone, scripted.
    struct FakeDevice {
        sensor: Mutex<Sensor>,
        has_key: Mutex<bool>,
        seals: Mutex<VecDeque<Prompted<Sealed>>>,
        opens: Mutex<VecDeque<Prompted<String>>>,
        /// Prompts shown to open the password, and the failures each allowed.
        opened: Mutex<Vec<u32>>,
        sealed_secrets: Mutex<Vec<String>>,
        forgot: AtomicU32,
        /// The policy file the app keeps, to read while a prompt is open (what a killed app
        /// leaves behind).
        policy_file: Mutex<Option<PathBuf>>,
        /// The failures left, as that file says, while each prompt was open.
        left_in_file: Mutex<Vec<u32>>,
    }

    impl FakeDevice {
        fn new() -> Self {
            Self {
                sensor: Mutex::new(Sensor::Strong),
                has_key: Mutex::new(false),
                seals: Mutex::new(VecDeque::from([Prompted::Done {
                    value: sealed(),
                    failures: 0,
                }])),
                opens: Mutex::new(VecDeque::new()),
                opened: Mutex::new(Vec::new()),
                sealed_secrets: Mutex::new(Vec::new()),
                forgot: AtomicU32::new(0),
                policy_file: Mutex::new(None),
                left_in_file: Mutex::new(Vec::new()),
            }
        }

        fn will_open(&self, p: Prompted<String>) {
            self.opens.lock().unwrap().push_back(p);
        }

        fn prompts(&self) -> usize {
            self.opened.lock().unwrap().len()
        }
    }

    impl Device for FakeDevice {
        async fn state(&self) -> Result<DeviceState, String> {
            Ok(DeviceState {
                sensor: *self.sensor.lock().unwrap(),
                has_key: *self.has_key.lock().unwrap(),
                boot_count: None,
            })
        }

        async fn seal(&self, secret: &str, _: &PromptTexts) -> Result<Prompted<Sealed>, String> {
            *self.has_key.lock().unwrap() = true;
            self.sealed_secrets.lock().unwrap().push(secret.to_owned());
            Ok(self.seals.lock().unwrap().pop_front().unwrap())
        }

        async fn open(
            &self,
            got: &Sealed,
            failures_left: u32,
            _: &PromptTexts,
        ) -> Result<Prompted<Zeroizing<String>>, String> {
            assert_eq!(*got, sealed());
            self.opened.lock().unwrap().push(failures_left);
            if let Some(file) = &*self.policy_file.lock().unwrap() {
                let left = Biometric::open(file)
                    .status(Sensor::Strong, Moment::now())
                    .failures_left;
                self.left_in_file.lock().unwrap().push(left);
            }
            let next = self.opens.lock().unwrap().pop_front().unwrap();
            Ok(next.map(Zeroizing::new))
        }

        async fn forget(&self) -> Result<(), String> {
            *self.has_key.lock().unwrap() = false;
            self.forgot.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// The wallet service, as the page's session sees it.
    struct FakeWallet {
        locked: Mutex<bool>,
        unlocked_for: Option<u64>,
        refuse_next: Mutex<Option<Value>>,
        unlocks: Mutex<Vec<(String, u64)>>,
    }

    impl FakeWallet {
        fn unlocked() -> Self {
            Self {
                locked: Mutex::new(false),
                unlocked_for: Some(240),
                refuse_next: Mutex::new(None),
                unlocks: Mutex::new(Vec::new()),
            }
        }
    }

    impl Wallet for FakeWallet {
        async fn info(&self) -> Result<Value, Value> {
            let locked = *self.locked.lock().unwrap();
            Ok(json!({
                "loaded": true,
                "locked": locked,
                "unlocked_for": if locked { None } else { self.unlocked_for },
            }))
        }

        async fn unlock(&self, password: &str, secs: u64) -> Result<(), Value> {
            self.unlocks
                .lock()
                .unwrap()
                .push((password.to_owned(), secs));
            if let Some(e) = self.refuse_next.lock().unwrap().take() {
                return Err(e);
            }
            if password != PASSWORD {
                return Err(
                    json!({"code": -14, "message": "wrong password", "data": {"reason": "wrong_password"}}),
                );
            }
            *self.locked.lock().unwrap() = false;
            Ok(())
        }
    }

    struct Setup {
        _dir: tempfile::TempDir,
        bio: BiometricUnlock,
        device: FakeDevice,
        wallet: FakeWallet,
        wallet_file: PathBuf,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let wallet_file = dir.path().join("wallet.ltw");
        std::fs::write(&wallet_file, b"sealed secrets").unwrap();
        let device = FakeDevice::new();
        *device.policy_file.lock().unwrap() = Some(dir.path().join("devnet.biometric"));
        Setup {
            bio: BiometricUnlock::new(&dir.path().join("devnet.biometric"), wallet_file.clone()),
            _dir: dir,
            device,
            wallet: FakeWallet::unlocked(),
            wallet_file,
        }
    }

    /// Turned on, then the wallet locked.
    async fn turned_on() -> Setup {
        let s = setup();
        let a = s.bio.enable(&s.device, &s.wallet, PASSWORD, &texts()).await;
        assert_eq!(a.outcome, Outcome::Done, "{a:?}");
        *s.wallet.locked.lock().unwrap() = true;
        s
    }

    #[tokio::test]
    async fn turning_it_on_checks_the_password_with_the_wallet_first() {
        let s = setup();
        let a = s
            .bio
            .enable(&s.device, &s.wallet, "not the password", &texts())
            .await;
        assert_eq!(a.outcome, Outcome::Refused);
        assert_eq!(a.error.unwrap()["code"], -14);
        assert!(
            s.device.sealed_secrets.lock().unwrap().is_empty(),
            "no prompt"
        );
        assert!(!a.status.enabled);
    }

    #[tokio::test]
    async fn turning_it_on_seals_the_password_and_keeps_the_unlock_time() {
        let s = setup();
        let a = s.bio.enable(&s.device, &s.wallet, PASSWORD, &texts()).await;
        assert_eq!(a.outcome, Outcome::Done);
        assert!(a.status.enabled);
        assert_eq!(*s.device.sealed_secrets.lock().unwrap(), vec![PASSWORD]);
        assert_eq!(
            *s.wallet.unlocks.lock().unwrap(),
            vec![(PASSWORD.to_owned(), 240)],
            "the wallet stays unlocked as long as it was"
        );
    }

    #[tokio::test]
    async fn turning_it_on_needs_a_strong_sensor() {
        let s = setup();
        *s.device.sensor.lock().unwrap() = Sensor::NoneEnrolled;
        let a = s.bio.enable(&s.device, &s.wallet, PASSWORD, &texts()).await;
        assert_eq!(a.outcome, Outcome::Unavailable);
        assert!(s.wallet.unlocks.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn turning_it_on_needs_the_wallet_unlocked_with_the_password_first() {
        let s = setup();
        *s.wallet.locked.lock().unwrap() = true;
        let a = s.bio.enable(&s.device, &s.wallet, PASSWORD, &texts()).await;
        assert_eq!(a.outcome, Outcome::Refused);
        assert_eq!(a.error.unwrap()["data"]["reason"], "wallet_locked");
        assert!(s.wallet.unlocks.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_cancelled_prompt_to_turn_it_on_leaves_it_off_without_a_key() {
        let s = setup();
        *s.device.seals.lock().unwrap() = VecDeque::from([Prompted::Cancelled { failures: 1 }]);
        let a = s.bio.enable(&s.device, &s.wallet, PASSWORD, &texts()).await;
        assert_eq!(a.outcome, Outcome::Cancelled);
        assert!(!a.status.enabled);
        assert!(!*s.device.has_key.lock().unwrap());
    }

    #[tokio::test]
    async fn a_fingerprint_unlocks_the_wallet_with_the_sealed_password() {
        let s = turned_on().await;
        s.device.will_open(Prompted::Done {
            value: PASSWORD.into(),
            failures: 1,
        });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::Done, "{a:?}");
        assert_eq!(*s.device.opened.lock().unwrap(), vec![MAX_FAILURES]);
        assert_eq!(
            s.wallet.unlocks.lock().unwrap().last().unwrap(),
            &(PASSWORD.to_owned(), 300)
        );
        assert!(!*s.wallet.locked.lock().unwrap());
        assert_eq!(
            a.status.failures_left, MAX_FAILURES,
            "cleared by the unlock"
        );
    }

    #[tokio::test]
    async fn a_closed_prompt_keeps_it_on_and_counts_the_failures() {
        let s = turned_on().await;
        s.device.will_open(Prompted::Cancelled { failures: 2 });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::Cancelled);
        assert!(a.status.enabled);
        assert_eq!(a.status.failures_left, MAX_FAILURES - 2);
        assert!(*s.wallet.locked.lock().unwrap());
    }

    #[tokio::test]
    async fn a_prompt_is_counted_as_spent_before_it_is_shown() {
        // Security review D, L1: killing the app while the prompt is open must not hand back the
        // attempts it was allowed. The file says no attempts are left while the prompt is open,
        // and the answer gives back those it did not use.
        let s = turned_on().await;
        s.device.will_open(Prompted::Cancelled { failures: 1 });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(*s.device.left_in_file.lock().unwrap(), vec![0]);
        assert_eq!(a.status.failures_left, MAX_FAILURES - 1);
        // A success clears them, and not before.
        s.device.will_open(Prompted::Done {
            value: PASSWORD.into(),
            failures: 0,
        });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::Done);
        assert_eq!(*s.device.left_in_file.lock().unwrap(), vec![0, 0]);
        assert_eq!(a.status.failures_left, MAX_FAILURES);
    }

    #[tokio::test]
    async fn five_failures_ask_for_the_password_and_a_password_unlock_renews_it() {
        let s = turned_on().await;
        s.device.will_open(Prompted::Cancelled { failures: 3 });
        s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        s.device.will_open(Prompted::TooMany { failures: 2 });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(
            *s.device.opened.lock().unwrap(),
            vec![5, 2],
            "the prompt stops at the limit"
        );
        assert_eq!(a.outcome, Outcome::NeedsPassword);
        assert_eq!(a.status.needs_password, Some(NeedsPassword::Attempts));
        // No prompt until the password is used.
        let again = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(again.outcome, Outcome::NeedsPassword);
        assert_eq!(s.device.prompts(), 2);
        s.bio.watched(Watched::PasswordUnlock);
        s.device.will_open(Prompted::Done {
            value: PASSWORD.into(),
            failures: 0,
        });
        assert_eq!(
            s.bio
                .unlock(&s.device, &s.wallet, 300, &texts())
                .await
                .outcome,
            Outcome::Done
        );
    }

    #[tokio::test]
    async fn a_locked_out_sensor_asks_for_the_password() {
        let s = turned_on().await;
        s.device.will_open(Prompted::Lockout { failures: 1 });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::NeedsPassword);
        assert_eq!(a.status.needs_password, Some(NeedsPassword::Attempts));
    }

    #[tokio::test]
    async fn an_invalidated_key_turns_it_off_and_deletes_the_key() {
        let s = turned_on().await;
        s.device.will_open(Prompted::Invalidated);
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::TurnedOff);
        assert_eq!(a.status.off_reason, Some(OffReason::BiometricsChanged));
        assert!(!*s.device.has_key.lock().unwrap());
    }

    #[tokio::test]
    async fn a_refused_unlock_leaves_the_failures_counted() {
        // The wrong-password count's wait (-52): the wallet did not unlock, so nothing is cleared.
        let s = turned_on().await;
        s.device.will_open(Prompted::Cancelled { failures: 2 });
        s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        *s.wallet.refuse_next.lock().unwrap() = Some(
            json!({"code": -52, "message": "too many attempts, try again in 4 s", "data": {"reason": "too_many_attempts"}}),
        );
        s.device.will_open(Prompted::Done {
            value: PASSWORD.into(),
            failures: 1,
        });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::Refused);
        assert_eq!(a.error.unwrap()["code"], -52);
        assert_eq!(a.status.failures_left, MAX_FAILURES - 3);
        assert!(*s.wallet.locked.lock().unwrap());
    }

    #[tokio::test]
    async fn a_sealed_password_the_wallet_refuses_turns_it_off() {
        let s = turned_on().await;
        s.device.will_open(Prompted::Done {
            value: "an old password".into(),
            failures: 0,
        });
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::TurnedOff);
        assert_eq!(a.status.off_reason, Some(OffReason::PasswordChanged));
        assert!(!*s.device.has_key.lock().unwrap());
    }

    #[tokio::test]
    async fn a_password_change_on_the_page_turns_it_off_and_the_key_goes_at_the_next_look() {
        let s = turned_on().await;
        s.bio.watched(Watched::PasswordChanged);
        let a = s.bio.status(&s.device).await;
        assert!(!a.status.enabled);
        assert_eq!(a.status.off_reason, Some(OffReason::PasswordChanged));
        assert_eq!(s.device.forgot.load(Ordering::SeqCst), 1);
        assert!(!*s.device.has_key.lock().unwrap());
    }

    #[tokio::test]
    async fn another_wallet_file_turns_it_off_before_any_prompt() {
        let s = turned_on().await;
        std::fs::write(&s.wallet_file, b"a restored wallet").unwrap();
        let a = s.bio.unlock(&s.device, &s.wallet, 300, &texts()).await;
        assert_eq!(a.outcome, Outcome::TurnedOff);
        assert_eq!(a.status.off_reason, Some(OffReason::WalletChanged));
        assert_eq!(s.device.prompts(), 0);
        assert!(!*s.device.has_key.lock().unwrap());
    }

    #[tokio::test]
    async fn turned_off_by_hand_the_key_is_deleted() {
        let s = turned_on().await;
        let a = s.bio.disable(&s.device).await;
        assert_eq!(a.outcome, Outcome::Done);
        assert!(!a.status.enabled);
        assert!(!*s.device.has_key.lock().unwrap());
        assert_eq!(
            s.bio
                .unlock(&s.device, &s.wallet, 300, &texts())
                .await
                .outcome,
            Outcome::Unavailable
        );
    }

    #[tokio::test]
    async fn a_key_left_without_a_sealed_password_is_deleted() {
        let s = setup();
        *s.device.has_key.lock().unwrap() = true;
        s.bio.status(&s.device).await;
        assert!(!*s.device.has_key.lock().unwrap());
    }

    /// The real wallet service: a biometric unlock goes through the same count of wrong passwords
    /// and does not clear it unless the wallet unlocked.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_wrong_password_count_is_cleared_only_by_an_unlock_that_unlocked() {
        use crate::bridge::tests::{PASSWORD, rpc_with, with_wallet};
        let dir = tempfile::tempdir().unwrap();
        let (br, service) = with_wallet(dir.path()).await;
        let file = crate::node::wallet_file(dir.path(), ltr_primitives::Network::Regtest);
        let bio = BiometricUnlock::new(&dir.path().join("regtest.biometric"), file);
        let device = FakeDevice::new();
        br.call(rpc_with("unlock", json!([PASSWORD, 300]))).await;
        let a = bio.enable(&device, &br, PASSWORD, &texts()).await;
        assert_eq!(a.outcome, Outcome::Done, "{a:?}");
        br.call(rpc_with("lock", json!([]))).await;
        for _ in 0..3 {
            br.call(rpc_with("unlock", json!(["not the password", 300])))
                .await;
        }
        assert_eq!(service.passwords().failures(), 3);
        // The fourth try waits a second: refused, and the count stays.
        device.will_open(Prompted::Done {
            value: PASSWORD.into(),
            failures: 0,
        });
        let early = bio.unlock(&device, &br, 300, &texts()).await;
        assert_eq!(early.outcome, Outcome::Refused, "{early:?}");
        assert_eq!(early.error.unwrap()["code"], -52);
        assert_eq!(service.passwords().failures(), 3);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        device.will_open(Prompted::Done {
            value: PASSWORD.into(),
            failures: 0,
        });
        let later = bio.unlock(&device, &br, 300, &texts()).await;
        assert_eq!(later.outcome, Outcome::Done, "{later:?}");
        assert_eq!(service.passwords().failures(), 0, "the wallet unlocked");
        let info = br.app_rpc("getwalletinfo", json!([])).await.unwrap();
        assert_eq!(
            info["locked"], false,
            "unlocked for the page's session: {info}"
        );
    }
}
