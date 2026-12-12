//! The wallet service: one wallet directory, the node it follows, and the sync thread.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use ltr_primitives::Network;
use ltr_wallet::{SyncReport, Wallet, WalletError, WalletOptions};
use tokio::sync::Notify;

use ltr_wallet_api::Host;
use ltr_wallet_api::swap::{SwapConfig, SwapRuntime};

use crate::attempts::PasswordGuard;
use crate::node::NodeApi;
use crate::webhook::Hub;

/// How the service runs.
#[derive(Clone, Debug)]
pub struct ServiceConfig {
    /// Network the wallet and node must be on.
    pub network: Network,
    /// The wallet directory (holds `wallet.ltw`, `wallet.redb`, the cookie and the lock).
    pub dir: PathBuf,
    /// Wallet tunables.
    pub options: WalletOptions,
    /// How often to poll the node when nothing wakes the sync thread earlier.
    pub poll: Duration,
}

pub use ltr_wallet_api::SyncStatus;

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub use ltr_wallet_api::UnlockOrigin;

/// The current unlock, as the service tracks it: who made it, and when it ends.
#[derive(Clone, Debug, Default)]
struct UnlockState {
    origin: Option<UnlockOrigin>,
    deadline: Option<Instant>,
}

/// How far the wallet's view of the chain can be trusted as it stands (see
/// [`Service::with_synced_wallet`]).
#[derive(Clone, Copy, Debug, Default)]
struct ChainView {
    /// The last sync succeeded.
    settled: bool,
    /// [`Service::resets`] when that sync started.
    resets: u64,
}

/// The running service.
pub struct Service {
    config: ServiceConfig,
    node: Box<dyn NodeApi>,
    wallet: RwLock<Option<Arc<Mutex<Wallet>>>>,
    /// Held from building a transaction to recording it, so two sends never pick the same coins.
    pub(crate) send_lock: Mutex<()>,
    status: Mutex<SyncStatus>,
    wake: (Mutex<bool>, Condvar),
    stopping: AtomicBool,
    /// Notified by the `stop` method.
    pub shutdown: Arc<Notify>,
    /// Invoice webhooks, when `--webhook-url` is set: woken after each sync, never waited for.
    webhooks: OnceLock<Arc<Hub>>,
    /// Held for the whole of each sync, so nothing reading through
    /// [`Service::with_synced_wallet`] sees a sync half done: a reorganisation rolled back
    /// while its replacement blocks are still being fetched.
    view: Mutex<ChainView>,
    /// Rescans and wallets installed so far: each puts the wallet's view of the chain back
    /// until the next sync.
    resets: AtomicU64,
    /// Wrong wallet passwords in a row, and the wait they impose ([`crate::attempts`]).
    passwords: PasswordGuard,
    /// The current unlock's origin and deadline; the unlock timer waits on it.
    unlock: (Mutex<UnlockState>, Condvar),
    /// Swaps (docs/SWAPS.md), when attached ([`Service::attach_swaps`]).
    swaps: OnceLock<Arc<SwapRuntime>>,
    _lock: File,
}

impl Service {
    /// Lock the wallet directory and open the wallet in it, if there is one; follow `node`.
    pub fn open(config: ServiceConfig, node: impl NodeApi + 'static) -> Result<Self, String> {
        // Mode 0700: the cookie, the wallet files and the webhook secret are in it.
        if ltr_wallet::perms::create_private_dir(&config.dir)
            .map_err(|e| format!("cannot create {}: {e}", config.dir.display()))?
        {
            tracing::warn!(dir = %config.dir.display(), "the wallet directory was readable by other users: made it private (0700)");
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(config.dir.join(".lock"))
            .map_err(|e| format!("cannot open the lock file: {e}"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "{} is in use by another ltr-walletd",
                    config.dir.display()
                ));
            }
            Err(TryLockError::Error(e)) => return Err(format!("cannot lock the wallet dir: {e}")),
        }
        let wallet = if Wallet::exists(&config.dir) {
            let w = Wallet::open(&config.dir, config.network, config.options)
                .map_err(|e| format!("cannot open the wallet: {e}"))?;
            tracing::info!(dir = %config.dir.display(), synced = ?w.synced_height(), "wallet opened (locked)");
            Some(Arc::new(Mutex::new(w)))
        } else {
            tracing::info!(dir = %config.dir.display(), "no wallet yet: create or restore one over RPC");
            None
        };
        Ok(Self {
            config,
            node: Box::new(node),
            wallet: RwLock::new(wallet),
            send_lock: Mutex::new(()),
            status: Mutex::new(SyncStatus::default()),
            wake: (Mutex::new(false), Condvar::new()),
            stopping: AtomicBool::new(false),
            shutdown: Arc::new(Notify::new()),
            webhooks: OnceLock::new(),
            view: Mutex::new(ChainView::default()),
            resets: AtomicU64::new(0),
            passwords: PasswordGuard::default(),
            unlock: (Mutex::new(UnlockState::default()), Condvar::new()),
            swaps: OnceLock::new(),
            _lock: lock,
        })
    }

    /// The wallet's password attempts: every method that checks the password goes through it.
    pub fn passwords(&self) -> &PasswordGuard {
        &self.passwords
    }

    /// Record an unlock by `origin` ending at `deadline` (`None`: until locked), and wake the
    /// unlock timer. Called with the wallet's lock held, right after the unlock.
    pub fn note_unlock(&self, origin: UnlockOrigin, deadline: Option<Instant>) {
        *guard(&self.unlock.0) = UnlockState {
            origin: Some(origin),
            deadline,
        };
        self.unlock.1.notify_all();
    }

    /// Record that the wallet was locked (or is about to be unlocked again). The swaps drop
    /// every key but their open swaps' at once, and a start or a quote waiting on a maker gives
    /// up, letting go of the seed.
    pub fn note_lock(&self) {
        *guard(&self.unlock.0) = UnlockState::default();
        self.unlock.1.notify_all();
        if let Some(s) = self.swaps.get() {
            s.revoke_keys();
        }
    }

    /// Who made the current unlock, if the wallet is unlocked. A browser session may sign and
    /// spend only with an unlock it made itself ([`UnlockOrigin::Web`] with its id).
    pub fn unlock_origin(&self) -> Option<UnlockOrigin> {
        let w = self.wallet()?;
        let unlocked = !guard(&w).is_locked();
        let origin = guard(&self.unlock.0).origin.clone();
        unlocked.then_some(origin).flatten()
    }

    /// The unlock timer: locks the wallet, wiping its keys (and with an encrypted database
    /// everything read from it) from memory, at the instant its unlock ends, whether or not any
    /// request comes then. The wallet already refuses its keys from that instant
    /// ([`Wallet::lock_if_expired`]); this makes sure they do not stay in memory. Runs until
    /// [`Service::stop`].
    pub fn run_unlock_timer(&self) {
        let (lock, cv) = &self.unlock;
        let mut st = guard(lock);
        while !self.stopping.load(Ordering::SeqCst) {
            let now = Instant::now();
            match st.deadline {
                Some(at) if now >= at => {
                    *st = UnlockState::default();
                    // Never hold the timer's lock while waiting for the wallet's: an unlock
                    // takes them the other way round.
                    drop(st);
                    if let Some(w) = self.wallet()
                        && guard(&w).lock_if_expired()
                    {
                        tracing::info!(
                            "the unlock timed out: wallet locked, keys wiped from memory"
                        );
                        if let Some(s) = self.swaps.get() {
                            s.revoke_keys();
                        }
                    }
                    st = guard(lock);
                }
                Some(at) => {
                    st = cv
                        .wait_timeout(st, at.saturating_duration_since(now))
                        .map_or_else(|e| e.into_inner().0, |(g, _)| g);
                }
                None => {
                    st = cv.wait(st).unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    /// The network.
    pub fn network(&self) -> Network {
        self.config.network
    }

    /// The wallet directory.
    pub fn dir(&self) -> &Path {
        &self.config.dir
    }

    /// Wallet tunables.
    pub fn options(&self) -> WalletOptions {
        self.config.options
    }

    /// The node.
    pub fn node(&self) -> &dyn NodeApi {
        &*self.node
    }

    /// The loaded wallet.
    pub fn wallet(&self) -> Option<Arc<Mutex<Wallet>>> {
        self.wallet
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Make `w` the loaded wallet (after create or restore) and start syncing it.
    pub fn install(&self, w: Wallet) {
        self.resets.fetch_add(1, Ordering::SeqCst);
        // A new wallet: its own count of wrong passwords, and no unlock yet.
        self.passwords.reset();
        self.note_lock();
        *self.wallet.write().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::new(Mutex::new(w)));
        self.wake();
    }

    /// Forget the loaded wallet's synced blocks so the chain is scanned again, and start
    /// syncing; with `gap`, first widen the address window to it ([WAL-5],
    /// [`Wallet::rescan_with_gap`]). Returns the window kept. Until that sync ends,
    /// [`Service::with_synced_wallet`] does not run.
    pub fn rescan(&self, w: &Mutex<Wallet>, gap: Option<u32>) -> Result<u32, WalletError> {
        let mut g = guard(w);
        // Counted under the wallet lock, before the rollback: a reader holding the lock sees
        // either neither or both.
        self.resets.fetch_add(1, Ordering::SeqCst);
        let result = match gap {
            None => g.rescan().map(|()| g.gap_window()),
            Some(n) => g.rescan_with_gap(n),
        };
        drop(g);
        // Also after a refusal (which changed nothing): the next sync settles the view again.
        self.wake();
        result
    }

    /// Run `f` on the wallet as the last sync left it: never while a sync runs (this waits for
    /// it to end), and not at all (`None`) when that sync failed, a rescan came since, or there
    /// is no wallet. A sync that fails can leave a reorganisation rolled back and not yet
    /// replaced, which is not the chain the node follows.
    pub fn with_synced_wallet<T>(&self, f: impl FnOnce(&Wallet) -> T) -> Option<T> {
        let gate = guard(&self.view);
        let view = *gate;
        let w = self.wallet()?;
        let g = guard(&w);
        (view.settled && self.resets.load(Ordering::SeqCst) == view.resets).then(|| f(&g))
    }

    /// The sync thread's last observations.
    pub fn status(&self) -> SyncStatus {
        guard(&self.status).clone()
    }

    /// Ask the sync thread to run now.
    pub fn wake(&self) {
        *guard(&self.wake.0) = true;
        self.wake.1.notify_all();
    }

    /// The invoice webhooks, if they run.
    pub fn webhooks(&self) -> Option<&Arc<Hub>> {
        self.webhooks.get()
    }

    /// The swaps, if they run here.
    pub fn swaps(&self) -> Option<&Arc<SwapRuntime>> {
        self.swaps.get()
    }

    /// Run swaps with `config` (once; false if they already run). Their thread is
    /// [`Service::run_swap_loop`].
    pub fn attach_swaps(self: &Arc<Self>, config: SwapConfig) -> bool {
        let host: Weak<dyn Host> = Arc::downgrade(self) as Weak<Self>;
        self.swaps
            .set(Arc::new(SwapRuntime::new(
                host,
                self.config.network,
                config,
            )))
            .is_ok()
    }

    /// The swap thread: step open swaps until the service stops.
    pub fn run_swap_loop(&self) {
        if let Some(s) = self.swaps.get() {
            s.run(&|| self.stopping.load(Ordering::SeqCst));
        }
    }

    /// Attach the invoice webhooks (once; false if they already are).
    pub fn attach_webhooks(&self, hub: Arc<Hub>) -> bool {
        self.webhooks.set(hub).is_ok()
    }

    /// Stop the sync thread (and the webhook threads).
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(h) = self.webhooks.get() {
            h.stop();
        }
        self.wake();
        if let Some(s) = self.swaps.get() {
            s.wake();
        }
        // Wake the unlock timer so it sees `stopping` (under its lock, so the wake is not lost).
        let _st = guard(&self.unlock.0);
        self.unlock.1.notify_all();
    }

    /// Sync the loaded wallet with the node once.
    pub fn sync_once(&self) -> Result<Option<SyncReport>, WalletError> {
        let mut view = guard(&self.view);
        let resets = self.resets.load(Ordering::SeqCst);
        let Some(w) = self.wallet() else {
            *view = ChainView::default();
            return Ok(None);
        };
        // The node's tip before catching up, which may take minutes: until then the wallet is
        // known to be behind. A failure here shows in the sync's own error just below.
        if let Ok(tip) = self.node.tip_height() {
            guard(&self.status).node_height = Some(tip);
        }
        let result = ltr_wallet::sync(&w, &*self.node);
        *view = ChainView {
            settled: result.is_ok(),
            resets,
        };
        drop(view);
        let mut st = guard(&self.status);
        match &result {
            Ok(r) => {
                st.node_height = r.height.or(st.node_height);
                st.last_synced = Some(ltr_wallet::wallet::now());
                if let Some(e) = st.error.take() {
                    tracing::info!(previous = %e, "wallet sync recovered");
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if st.error.as_deref() != Some(msg.as_str()) {
                    tracing::warn!(error = %msg, "wallet sync failed");
                }
                st.error = Some(msg);
            }
        }
        result.map(Some)
    }

    /// The push thread: follow the node's event stream and wake the sync thread on every block,
    /// disconnected block or mempool transaction, so the wallet follows the node at once instead of
    /// at the next poll. On failure it reconnects every second (and wakes a sync, since events may
    /// have been missed meanwhile); the poll interval remains as a fallback. Never joined: it may be
    /// blocked reading the stream when the service stops.
    pub fn run_event_loop(&self) {
        let mut failing = false;
        while !self.stopping.load(Ordering::SeqCst) {
            let result = self.node().follow_events(&mut |name| {
                if failing {
                    tracing::info!("following the node's events again");
                    failing = false;
                }
                if !name.is_empty() {
                    self.wake();
                }
                !self.stopping.load(Ordering::SeqCst)
            });
            if let Err(e) = result {
                if !failing {
                    tracing::warn!(error = %e, "node event stream lost; polling until it is back");
                }
                failing = true;
            }
            std::thread::sleep(Duration::from_secs(1));
            self.wake();
        }
    }

    /// The sync thread: sync, then sleep until woken or the poll interval passes.
    pub fn run_sync_loop(&self) {
        while !self.stopping.load(Ordering::SeqCst) {
            if let Ok(Some(r)) = self.sync_once()
                && (r.connected > 0 || r.disconnected > 0)
            {
                tracing::info!(
                    connected = r.connected,
                    disconnected = r.disconnected,
                    found = r.found,
                    height = ?r.height,
                    "wallet synced"
                );
            }
            // Webhooks look at the invoices on their own thread: this only wakes it.
            if let Some(h) = self.webhooks.get() {
                h.wake_scan();
            }
            let mut woken = guard(&self.wake.0);
            if !*woken {
                woken = self
                    .wake
                    .1
                    .wait_timeout(woken, self.config.poll)
                    .map_or_else(|e| e.into_inner().0, |(g, _)| g);
            }
            *woken = false;
        }
    }
}

/// How long an address request waits for a restored wallet's scan to end once the wallet is at
/// the node's tip, before it is refused.
const RESTORE_SCAN_WAIT: Duration = Duration::from_secs(1);

/// The method bodies (`ltr-wallet-api`) run over the service.
impl Host for Service {
    fn network(&self) -> Network {
        self.network()
    }
    fn wallet(&self) -> Option<Arc<Mutex<Wallet>>> {
        self.wallet()
    }
    fn node(&self) -> &dyn NodeApi {
        self.node()
    }
    fn options(&self) -> WalletOptions {
        self.options()
    }
    fn status(&self) -> SyncStatus {
        self.status()
    }
    fn wake(&self) {
        self.wake();
    }
    fn send_lock(&self) -> &Mutex<()> {
        &self.send_lock
    }
    fn passwords(&self) -> &PasswordGuard {
        self.passwords()
    }
    fn unlock_origin(&self) -> Option<UnlockOrigin> {
        self.unlock_origin()
    }
    fn note_unlock(&self, origin: UnlockOrigin, deadline: Option<Instant>) {
        self.note_unlock(origin, deadline);
    }
    fn note_lock(&self) {
        self.note_lock();
    }
    fn rescan(&self, w: &Mutex<Wallet>, gap: Option<u32>) -> Result<u32, WalletError> {
        self.rescan(w, gap)
    }
    fn webhook_info(&self) -> Option<serde_json::Value> {
        Some(crate::webhook::info(self))
    }
    /// A restored wallet hands out addresses once its scan is done ([WAL-8]), and a wallet that
    /// is rescanning once the rescan is done ([WAL-5]). When the wallet is at the node's tip as
    /// last read, only the end of that sync may be left (its mempool check), so wait for the
    /// scan to end, at most [`RESTORE_SCAN_WAIT`], so that a caller who saw the wallet at the tip
    /// is not refused; otherwise do not wait. Never waits for the sync itself: a sync that goes
    /// on (the node's tip grew meanwhile, or the node is still catching up) can take minutes, and
    /// the caller is refused (-8) and can ask again.
    fn wait_for_restore_scan(&self, w: &Mutex<Wallet>) {
        let deadline = Instant::now() + RESTORE_SCAN_WAIT;
        loop {
            let (scanning, synced) = {
                let g = guard(w);
                (g.restore_scanning() || g.rescanning(), g.synced_height())
            };
            let at_tip = synced.is_some() && synced >= self.status().node_height;
            if !scanning || !at_tip || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn dir(&self) -> &Path {
        self.dir()
    }
    fn install(&self, w: Wallet) {
        self.install(w);
    }
    fn swaps(&self) -> Option<&SwapRuntime> {
        self.swaps.get().map(|s| &**s)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use ltr_rpc::client::Client;
    use ltr_wallet::ChainSource;
    use ltr_wallet::Mnemonic;
    use ltr_wallet::file::KdfParams;
    use serde_json::json;

    use super::*;
    use crate::methods;
    use crate::node::NodeClient;

    const PW: &str = "test password";

    /// A service over a new regtest wallet (locked), its node never reached.
    fn service(dir: &Path) -> Arc<Service> {
        let options = WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 25,
            ..WalletOptions::default()
        };
        let node = NodeClient::new(Client::with_user(
            "http://127.0.0.1:9/",
            "u",
            "p",
            Duration::from_millis(100),
        ));
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.to_owned(),
            options,
            poll: Duration::from_secs(60),
        };
        let svc = Arc::new(Service::open(config, node).unwrap());
        let mut w = Wallet::create(
            dir,
            Network::Regtest,
            PW,
            &Mnemonic::from_entropy(&[3; 32]),
            "",
            0,
            options,
        )
        .unwrap();
        w.lock();
        svc.install(w);
        svc
    }

    fn in_memory(svc: &Service) -> bool {
        guard(&svc.wallet().unwrap()).secrets_in_memory()
    }

    #[test]
    fn the_keys_leave_memory_at_the_unlock_deadline_without_any_request() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let timer = {
            let s = Arc::clone(&svc);
            std::thread::spawn(move || s.run_unlock_timer())
        };
        methods::call(&svc, "unlock", &json!([PW, 1])).unwrap();
        let deadline = guard(&svc.wallet().unwrap()).unlock_deadline().unwrap();
        assert_eq!(svc.unlock_origin(), Some(UnlockOrigin::Cli));
        assert!(in_memory(&svc));
        // Nothing asks the service anything; the seed is wiped at the deadline all the same.
        while Instant::now() + Duration::from_millis(50) < deadline {
            assert!(in_memory(&svc), "not before the deadline");
            std::thread::sleep(Duration::from_millis(50));
        }
        let wiped = deadline + Duration::from_millis(500);
        while in_memory(&svc) {
            assert!(
                Instant::now() < wiped,
                "the seed is still in memory after the deadline"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(svc.unlock_origin(), None);
        // A new unlock with a longer timeout replaces the deadline the timer waits for.
        methods::call(&svc, "unlock", &json!([PW, 1])).unwrap();
        methods::call(&svc, "unlock", &json!([PW, 3])).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(in_memory(&svc), "the later deadline counts");
        methods::call(&svc, "lock", &json!([])).unwrap();
        assert!(!in_memory(&svc));
        svc.stop();
        timer.join().unwrap();
    }

    #[test]
    fn a_browser_signs_only_with_an_unlock_made_in_that_browser_session() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let address = methods::call(&svc, "getnewaddress", &json!([])).unwrap();
        let (me, other) = ("session-a", "session-b");
        let sign =
            |id: &str| methods::web_call(&svc, id, "signmessage", &json!([address, "hello"]));
        let web_locked = |id: &str| {
            methods::web_call(&svc, id, "getwalletinfo", &json!([])).unwrap()["locked"].clone()
        };
        // Locked: the method itself says so.
        assert_eq!(sign(me).unwrap_err().code, methods::WALLET_UNLOCK_NEEDED);
        // Unlocked from the command line: the browser sees a locked wallet and cannot sign.
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        assert_eq!(
            methods::call(&svc, "getwalletinfo", &json!([])).unwrap()["locked"],
            json!(false)
        );
        assert_eq!(web_locked(me), json!(true));
        let e = sign(me).unwrap_err();
        assert_eq!(e.code, methods::WALLET_UNLOCK_NEEDED);
        assert!(e.message.contains("command line"), "{}", e.message);
        for (method, params) in [
            ("signpslt", json!(["x"])),
            ("migrate", json!({ "dry_run": false })),
            ("rescan", json!({ "gap": 100 })),
        ] {
            let e = if method == "rescan" {
                methods::web_rescan(&svc, me, &params)
            } else {
                methods::web_call(&svc, me, method, &params)
            }
            .unwrap_err();
            assert!(
                e.message.contains("command line"),
                "{method}: {}",
                e.message
            );
        }
        // A dry run of a migration signs nothing: not refused for the unlock's origin.
        let dry = methods::web_call(&svc, me, "migrate", &json!({ "dry_run": true }));
        assert!(
            dry.err()
                .is_none_or(|e| !e.message.contains("command line"))
        );
        // Unlocked in this browser session (at most 300 s): it signs.
        methods::web_unlock(&svc, me, &json!([PW]), crate::web::MAX_WEB_UNLOCK_SECS).unwrap();
        assert_eq!(web_locked(me), json!(false));
        sign(me).unwrap();
        // Review finding M1: another browser session (a page on another port of this host can be
        // handed the cookie) sees the wallet locked and cannot sign with that unlock.
        assert_eq!(web_locked(other), json!(true));
        let e = sign(other).unwrap_err();
        assert_eq!(e.code, methods::WALLET_UNLOCK_NEEDED);
        assert!(
            e.message.contains("another browser session"),
            "{}",
            e.message
        );
        assert!(methods::web_rescan(&svc, other, &json!({ "gap": 100 })).is_err());
        // Signing out locks a browser's unlock.
        assert!(methods::lock_web_unlock(&svc));
        assert_eq!(svc.unlock_origin(), None);
        assert!(!methods::lock_web_unlock(&svc), "nothing left to lock");
        // The command line unlocking again takes a browser's unlock away.
        methods::web_unlock(&svc, me, &json!([PW]), 300).unwrap();
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        assert_eq!(sign(me).unwrap_err().code, methods::WALLET_UNLOCK_NEEDED);
        assert!(
            !methods::lock_web_unlock(&svc),
            "a command-line unlock stays"
        );
        // A wrong password from the browser leaves the command line's unlock as it was.
        assert_eq!(
            methods::web_unlock(&svc, me, &json!(["wrong password"]), 300)
                .unwrap_err()
                .code,
            methods::WALLET_PASSPHRASE_INCORRECT
        );
        assert_eq!(svc.unlock_origin(), Some(UnlockOrigin::Cli));
    }

    #[test]
    fn every_password_check_shares_one_count_of_wrong_passwords() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let wrong = "wrong password";
        // One wrong password through each method, then a fourth anywhere is held back.
        assert_eq!(
            methods::call(&svc, "revealmnemonic", &json!([wrong]))
                .unwrap_err()
                .code,
            -14
        );
        assert_eq!(
            methods::call(&svc, "changepassword", &json!([wrong, "a new password"]))
                .unwrap_err()
                .code,
            -14
        );
        assert_eq!(
            methods::web_unlock(&svc, "s", &json!([wrong]), 300)
                .unwrap_err()
                .code,
            -14
        );
        assert_eq!(svc.passwords().failures(), 3);
        for (method, params) in [
            ("unlock", json!([PW])),
            ("encryptwalletdb", json!([PW])),
            ("revealmnemonic", json!([PW])),
        ] {
            let e = methods::call(&svc, method, &params).unwrap_err();
            assert_eq!(e.code, methods::WALLET_TOO_MANY_ATTEMPTS, "{method}");
            assert_eq!(e.message, "too many attempts, try again in 1 s");
        }
        let e = methods::check_recovery_words(&*svc, &json!([PW, ["a", "b", "c"]]), &[0, 1, 2])
            .unwrap_err();
        assert_eq!(e.code, methods::WALLET_TOO_MANY_ATTEMPTS);
        // A new password below the floor is refused before the old one is tried, uncounted.
        let e = methods::call(&svc, "changepassword", &json!([PW, "short"])).unwrap_err();
        assert_eq!(e.message, "Use at least 10 characters.");
        std::thread::sleep(Duration::from_millis(1100));
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
        assert_eq!(
            svc.passwords().failures(),
            0,
            "a right password resets the count"
        );
    }

    /// A node answering from memory: a regtest chain of the genesis block alone, a fixed fee
    /// estimate, and every broadcast refused with the node's code.
    struct MemoryNode;

    impl ChainSource for MemoryNode {
        fn tip_height(&self) -> Result<u32, String> {
            Ok(0)
        }
        fn block_hash(&self, height: u32) -> Result<Option<ltr_primitives::BlockHash>, String> {
            Ok((height == 0).then(|| ltr_wallet::genesis_hash(Network::Regtest)))
        }
        fn block(&self, _: &ltr_primitives::BlockHash) -> Result<ltr_primitives::Block, String> {
            Ok(ltr_consensus::params(Network::Regtest).genesis.clone())
        }
        fn mempool_txids(&self) -> Result<Vec<ltr_primitives::Txid>, String> {
            Ok(Vec::new())
        }
        fn mempool_tx(
            &self,
            _: &ltr_primitives::Txid,
        ) -> Result<Option<ltr_primitives::Transaction>, String> {
            Ok(None)
        }
    }

    impl NodeApi for MemoryNode {
        fn url(&self) -> &'static str {
            "memory"
        }
        fn network(&self) -> Result<Network, String> {
            Ok(Network::Regtest)
        }
        fn broadcast(
            &self,
            _: &ltr_primitives::Transaction,
        ) -> Result<ltr_primitives::Txid, ltr_rpc::client::ClientError> {
            Err(ltr_rpc::client::ClientError::Rpc {
                code: -26,
                message: "refused by the memory node".into(),
            })
        }
        fn mempool_entry(&self, _: &ltr_primitives::Txid) -> Option<(u64, u64, bool)> {
            None
        }
        fn fee_rate(&self, _: u32) -> Option<u64> {
            Some(7)
        }
        fn best_block_hash(&self) -> Result<ltr_primitives::BlockHash, String> {
            Ok(ltr_wallet::genesis_hash(Network::Regtest))
        }
        fn header(&self, _: &ltr_primitives::BlockHash) -> Result<crate::node::HeaderInfo, String> {
            Err("no headers here".into())
        }
        fn follow_events(&self, _: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
            Err("no event stream".into())
        }
    }

    #[test]
    fn the_service_follows_any_node_api() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.clone(),
            options: WalletOptions {
                kdf: KdfParams::INSECURE_TEST,
                ..WalletOptions::default()
            },
            poll: Duration::from_secs(60),
        };
        let svc = Service::open(config, MemoryNode).unwrap();
        assert_eq!(svc.node().url(), "memory");
        let w = Wallet::create(
            &dir,
            Network::Regtest,
            PW,
            &Mnemonic::from_entropy(&[3; 32]),
            "",
            0,
            WalletOptions {
                kdf: KdfParams::INSECURE_TEST,
                ..WalletOptions::default()
            },
        )
        .unwrap();
        svc.install(w);
        let report = svc.sync_once().unwrap().unwrap();
        assert_eq!((report.connected, report.height), (1, Some(0)));
        assert_eq!(svc.status().node_height, Some(0));
        let fees = methods::call(&svc, "estimatefees", &json!([])).unwrap();
        assert!(fees.to_string().contains('7'), "{fees}");
        // A node's refusal comes back with the node's code.
        let e = methods::call(&svc, "finalizepslt", &json!(["not a pslt"])).unwrap_err();
        assert_ne!(e.code, -26, "a bad PSLT is refused before any broadcast");
    }

    #[cfg(unix)]
    #[test]
    fn the_wallet_directory_is_made_private_when_the_service_opens_it() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let svc = service(&dir);
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("wallet.redb")), 0o600);
        drop(svc);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(dir.join("wallet.redb"), fs::Permissions::from_mode(0o640)).unwrap();
        let node = NodeClient::new(Client::with_user(
            "http://127.0.0.1:9/",
            "u",
            "p",
            Duration::from_millis(100),
        ));
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.clone(),
            options: WalletOptions::default(),
            poll: Duration::from_secs(60),
        };
        let reopened = Service::open(config, node).unwrap();
        assert!(reopened.wallet().is_some());
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("wallet.redb")), 0o600);
    }

    fn swap_record(n: u32, state: ltr_swap::record::State) -> ltr_swap::record::SwapRecord {
        use ltr_swap::record::{Payout, Role, SwapRecord};
        SwapRecord {
            id: [u8::try_from(n).unwrap(); 16],
            role: Role::Taker,
            n,
            terms: ltr_swap::terms::Signed {
                bytes: vec![1],
                signature: vec![],
            },
            maker_pk: vec![],
            state,
            own_lock: None,
            own_outpoint: None,
            other_outpoint: None,
            claim: None,
            refund_ladder: vec![],
            refund: None,
            cpfp: None,
            bumped_at: None,
            preimage: None,
            payout: Payout {
                btc_script: vec![0, 20],
                ltr_address: String::new(),
            },
            memo_nonce: [0; 4],
            maker_url: None,
            sibling: None,
            restored: false,
            attention: vec![],
            log: vec![],
            version: 0,
        }
    }

    #[test]
    fn swap_methods_refused_without_a_runtime() {
        // covers: docs/SWAPS.md (the browser wallet and any host without swaps refuse them)
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        for m in ltr_wallet_api::methods::SWAP_METHODS {
            let e = methods::call(&svc, m, &json!([])).unwrap_err();
            assert_eq!(e.code, ltr_rpc::error::METHOD_NOT_FOUND, "{m}");
            assert!(
                e.message.contains("desktop and Android"),
                "{m}: {}",
                e.message
            );
        }
    }

    #[test]
    fn swap_info_without_bitcoin_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        assert!(svc.attach_swaps(SwapConfig::none()));
        let v = methods::call(&svc, "getswapinfo", &json!([])).unwrap();
        assert_eq!(v["available"], false);
        assert_eq!(v["reason"], "no_bitcoin_sources");
        assert_eq!(v["network"], "regtest");
        assert_eq!(v["btc_hrp"], "bcrt");
        assert_eq!(v["locked"], true);
        // The other methods say why.
        let e = methods::call(&svc, "listswaps", &json!([])).unwrap_err();
        assert!(e.message.contains("no_bitcoin_sources"), "{}", e.message);
    }

    #[test]
    fn swap_info_on_main_is_refused() {
        // covers: swaps design §1 (the legal gate: main is refused in code)
        let tmp = tempfile::tempdir().unwrap();
        let node = NodeClient::new(Client::with_user(
            "http://127.0.0.1:9/",
            "u",
            "p",
            Duration::from_millis(100),
        ));
        let config = ServiceConfig {
            network: Network::Main,
            dir: tmp.path().join("w"),
            options: WalletOptions::default(),
            poll: Duration::from_secs(60),
        };
        let svc = Arc::new(Service::open(config, node).unwrap());
        svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
                "https://a.example".into(),
                "https://b.example".into(),
            ]),
            ..SwapConfig::none()
        });
        let v = methods::call(&svc, "getswapinfo", &json!([])).unwrap();
        assert_eq!(v["available"], false);
        assert_eq!(v["reason"], "main_network");
    }

    #[test]
    fn swaps_are_refused_where_the_node_estimates_no_fees() {
        // covers: review C, L9 (a light client's fee rate is the relay floor: a swap's lock and
        // claims could not outbid congestion, so the Android app runs no swap until it has a
        // fee source, whatever Bitcoin sources it is given)
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
                "http://127.0.0.1:9".into(),
                "http://127.0.0.1:10".into(),
            ]),
            lataris_fee_estimates: false,
            ..SwapConfig::none()
        });
        let v = methods::call(&svc, "getswapinfo", &json!([])).unwrap();
        assert_eq!(v["available"], false);
        assert_eq!(v["reason"], "no_fee_estimates");
        let e = methods::call(&svc, "listswaps", &json!([])).unwrap_err();
        assert!(e.message.contains("no_fee_estimates"), "{}", e.message);
    }

    #[test]
    fn the_ethereum_pairs_say_why_they_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let bitcoin = ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
            "http://127.0.0.1:9".into(),
            "http://127.0.0.1:10".into(),
        ]);
        let pairs = |svc: &Arc<Service>| {
            methods::call(svc, "getswapinfo", &json!([])).unwrap()["pairs"].clone()
        };
        svc.attach_swaps(SwapConfig {
            bitcoin: bitcoin.clone(),
            ..SwapConfig::none()
        });
        let p = pairs(&svc);
        assert_eq!(p[0]["id"], "btc");
        assert_eq!(p[1]["id"], "eth");
        assert_eq!(p[1]["available"], false);
        assert_eq!(p[1]["reason"], "no_ethereum_sources");
        assert_eq!(p[2]["id"], "usdc");
        assert_eq!(p[2]["reason"], "no_ethereum_sources");

        // Two operators, no deployment published: unavailable until one is configured.
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let rpc = vec![
            "http://127.0.0.1:9".to_owned(),
            "http://127.0.0.1:10".to_owned(),
        ];
        svc.attach_swaps(SwapConfig {
            bitcoin: bitcoin.clone(),
            ethereum: ltr_wallet_api::swap::EthereumSources {
                rpc: rpc.clone(),
                deployment: None,
            },
            ..SwapConfig::none()
        });
        assert_eq!(pairs(&svc)[1]["reason"], "no_ethereum_deployment");

        // A deployment for another network (Sepolia beside regtest) does not count.
        let sepolia = ltr_wallet_api::swap::EthDeployment::from_json(
            r#"{"chain_id":11155111,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x1111111111111111111111111111111111111111111111111111111111111111","usdc":"0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"}"#,
        )
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        svc.attach_swaps(SwapConfig {
            bitcoin: bitcoin.clone(),
            ethereum: ltr_wallet_api::swap::EthereumSources {
                rpc: rpc.clone(),
                deployment: Some(sepolia),
            },
            ..SwapConfig::none()
        });
        assert_eq!(pairs(&svc)[1]["reason"], "no_ethereum_deployment");

        // The local network's deployment, but its operators do not answer.
        let anvil = ltr_wallet_api::swap::EthDeployment::from_json(
            r#"{"chain_id":31337,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x1111111111111111111111111111111111111111111111111111111111111111"}"#,
        )
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        svc.attach_swaps(SwapConfig {
            bitcoin,
            ethereum: ltr_wallet_api::swap::EthereumSources {
                rpc,
                deployment: Some(anvil),
            },
            ..SwapConfig::none()
        });
        let _ = methods::call(&svc, "listswaps", &json!([]));
        let p = pairs(&svc);
        assert_eq!(p[1]["reason"], "ethereum_unreachable");
        assert_eq!(p[2]["reason"], "ethereum_unreachable");
        // A quote for an Ethereum pair says why.
        let e = methods::call(
            &svc,
            "getswapquotes",
            &json!({"direction": "sell_ltr_for_eth", "amount": "10"}),
        )
        .unwrap_err();
        assert!(e.message.contains("ethereum_unreachable"), "{}", e.message);
        let e = methods::call(
            &svc,
            "getswapquotes",
            &json!({"direction": "sell_eth_for_ltr", "amount": "0.000000001"}),
        )
        .unwrap_err();
        assert!(e.message.contains("8 decimals"), "{}", e.message);
    }

    /// A server that counts the connections it takes and drops each at once: an Esplora that
    /// never answers usefully, so every request to it is counted and fails fast.
    fn counting_esplora() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&taken);
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                drop(s);
            }
        });
        (url, taken)
    }

    /// A service over a new wallet, synced to the memory node's chain, with swaps over two counting
    /// Esplora servers. Returns it with the two counts.
    fn swap_service_over_counting_esplora(
        dir: &Path,
        restored: bool,
    ) -> (Arc<Service>, [Arc<std::sync::atomic::AtomicUsize>; 2]) {
        let options = WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 25,
            ..WalletOptions::default()
        };
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.to_owned(),
            options,
            poll: Duration::from_secs(60),
        };
        let svc = Arc::new(Service::open(config, MemoryNode).unwrap());
        let create = if restored {
            Wallet::create_restored
        } else {
            Wallet::create
        };
        svc.install(
            create(
                dir,
                Network::Regtest,
                PW,
                &Mnemonic::from_entropy(&[3; 32]),
                "",
                0,
                options,
            )
            .unwrap(),
        );
        svc.sync_once().unwrap().unwrap();
        let (a, hits_a) = counting_esplora();
        let (b, hits_b) = counting_esplora();
        assert!(svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![a, b]),
            ..SwapConfig::none()
        }));
        (svc, [hits_a, hits_b])
    }

    fn hits(h: &[Arc<std::sync::atomic::AtomicUsize>; 2]) -> usize {
        h.iter().map(|c| c.load(Ordering::SeqCst)).sum()
    }

    #[test]
    fn an_unlock_without_swap_records_asks_no_esplora_server() {
        // covers: security review D, L4 (a wallet that never swapped sent its seed-derived
        // deposit scripts to the default Esplora servers at its first unlock)
        let tmp = tempfile::tempdir().unwrap();
        let (svc, counts) = swap_service_over_counting_esplora(&tmp.path().join("w"), false);
        let rt = Arc::clone(svc.swaps().unwrap());
        assert_eq!(rt.unavailable(), None);
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        rt.tick().unwrap();
        rt.tick().unwrap();
        assert_eq!(hits(&counts), 0, "no request to any Esplora server");
        // Opening the Swap screen (its info, its list) asks none either.
        methods::call(&svc, "getswapinfo", &json!([])).unwrap();
        methods::call(&svc, "listswaps", &json!([])).unwrap();
        assert_eq!(hits(&counts), 0);
    }

    #[test]
    fn a_wallet_restored_from_its_words_still_looks_for_its_swaps_by_itself() {
        // covers: docs/SWAPS.md (a restored wallet finds the swaps of the device it replaces); the
        // restore is what asks, and a wallet made here never has any
        let tmp = tempfile::tempdir().unwrap();
        let (svc, counts) = swap_service_over_counting_esplora(&tmp.path().join("w"), true);
        assert!(
            !svc.wallet().unwrap().lock().unwrap().restore_scanning(),
            "the first scan is done (the test's premise)"
        );
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        svc.swaps().unwrap().tick().unwrap();
        assert!(hits(&counts) > 0, "the restored wallet looked");
    }

    #[test]
    fn looking_for_swaps_in_the_words_is_an_explicit_request() {
        // covers: security review D, L4 ("Look for swaps in the recovery words" still reads the chains)
        let tmp = tempfile::tempdir().unwrap();
        let (svc, counts) = swap_service_over_counting_esplora(&tmp.path().join("w"), false);
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        let _ = methods::call(&svc, "restoreswaps", &json!([]));
        assert!(hits(&counts) > 0, "the request reached the servers");
    }

    #[test]
    fn locked_runtime_keeps_open_swap_keys_only() {
        // covers: docs/SWAPS.md "Keys while locked"
        use ltr_swap::record::State;
        use ltr_swap::store::{SwapStore, WalletStore};
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
                "http://127.0.0.1:9".into(),
                "http://127.0.0.1:10".into(),
            ]),
            ..SwapConfig::none()
        });
        let rt = svc.swaps().unwrap();
        assert_eq!(rt.unavailable(), None);
        // Locked from the start: no key at all.
        assert_eq!(rt.keys_held().unwrap(), Some(vec![]));
        let store = WalletStore::new(svc.wallet().unwrap());
        store.put(&swap_record(5, State::Locked)).unwrap();
        store.put(&swap_record(2, State::Done)).unwrap();
        store.put(&swap_record(7, State::RefundPending)).unwrap();
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
        assert_eq!(rt.keys_held().unwrap(), None, "every key while unlocked");
        methods::call(&svc, "lock", &json!([])).unwrap();
        assert_eq!(
            rt.keys_held().unwrap(),
            Some(vec![5, 7]),
            "locked: only the open swaps' keys"
        );
        // A swap finished while locked drops out at the next lock.
        let mut done = swap_record(5, State::Done);
        done.version = 1;
        store.put(&done).unwrap();
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
        assert_eq!(rt.keys_held().unwrap(), None);
        methods::call(&svc, "lock", &json!([])).unwrap();
        assert_eq!(rt.keys_held().unwrap(), Some(vec![7]));
    }

    /// A maker that takes connections and never answers; the count of connections it took.
    fn silent_maker() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&taken);
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for s in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                held.push(s);
            }
        });
        (url, taken)
    }

    #[test]
    fn a_lock_ends_an_in_flight_swap_request_and_drops_the_seed() {
        // covers: docs/SWAPS.md "Keys while locked" (review C: a start or a quote request in
        // flight kept the engine, seed included, alive past the lock)
        use ltr_swap::terms::{Direction, Quote, Signed};
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let (maker, taken) = silent_maker();
        svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
                "http://127.0.0.1:9".into(),
                "http://127.0.0.1:10".into(),
            ]),
            makers: vec![maker.clone()],
            ..SwapConfig::none()
        });
        let rt = Arc::clone(svc.swaps().unwrap());
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        assert_eq!(rt.keys_held().unwrap(), None);
        let tip = ltr_swap::chain::ChainTip {
            height: 1,
            hash: [0; 32],
            time: 0,
            mtp: 0,
        };
        let quote = Quote {
            quote_id: [1; 16],
            networks: rt.networks(),
            direction: Direction::SellBtcForLtr,
            amount_c1: 100_000,
            amount_c2: 100_000_000,
            expires: u64::MAX,
            lataris_tip: tip,
            bitcoin_tip: tip,
        };
        let signed = Signed {
            bytes: quote.encode(),
            signature: vec![],
        };
        let (done, ended) = std::sync::mpsc::channel();
        {
            let rt = Arc::clone(&rt);
            std::thread::spawn(move || {
                let _ = done.send(rt.start(&signed, &maker, None, None));
            });
        }
        let waited = Instant::now();
        while taken.load(Ordering::SeqCst) == 0 {
            assert!(
                waited.elapsed() < Duration::from_secs(20),
                "the start never asked the maker"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // The maker never answers (a request's own timeout is 30 s): the lock ends the start.
        methods::call(&svc, "lock", &json!([])).unwrap();
        let r = ended
            .recv_timeout(Duration::from_secs(10))
            .expect("the start still holds the engine after the lock");
        assert!(matches!(r, Err(ltr_swap::SwapError::Locked(_))), "{r:?}");
        assert_eq!(rt.keys_held().unwrap(), Some(vec![]));
        assert!(
            !rt.full_keys_in_memory(),
            "the seed left memory with the lock"
        );
    }

    #[test]
    fn an_encrypted_database_keeps_its_open_swaps_while_locked() {
        // covers: docs/SWAPS.md "Keys while locked" (review C, M2: the records and keys of open
        // swaps outlive the seal, so claims, refunds and fee bumps go on)
        use ltr_swap::record::State;
        use ltr_swap::store::{SwapStore, WalletStore};
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let w = svc.wallet().unwrap();
        guard(&w).unlock(PW, None).unwrap();
        guard(&w).encrypt_db(PW).unwrap();
        guard(&w).lock();
        assert!(guard(&w).is_db_sealed());
        svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
                "http://127.0.0.1:9".into(),
                "http://127.0.0.1:10".into(),
            ]),
            ..SwapConfig::none()
        });
        let rt = svc.swaps().unwrap();
        assert_eq!(rt.keys_held().unwrap(), Some(vec![]));
        let store = WalletStore::new(w.clone());
        assert!(store.list().is_err(), "sealed since the start: unreadable");
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
        store.put(&swap_record(5, State::Locked)).unwrap();
        store.put(&swap_record(2, State::Done)).unwrap();
        store.put(&swap_record(7, State::RefundPending)).unwrap();
        assert_eq!(rt.keys_held().unwrap(), None);
        methods::call(&svc, "lock", &json!([])).unwrap();
        assert!(guard(&w).is_db_sealed());
        assert_eq!(
            rt.keys_held().unwrap(),
            Some(vec![5, 7]),
            "sealed: the open swaps' keys are kept"
        );
        // Their records are readable and a step's write is taken while sealed.
        let ids: Vec<u32> = store.list().unwrap().iter().map(|r| r.n).collect();
        assert_eq!(ids, vec![5, 7]);
        let mut done = swap_record(5, State::Done);
        done.version = 1;
        store.put(&done).unwrap();
        assert_eq!(store.get(&[5; 16]).unwrap().unwrap().state, State::Done);
        // The unlock writes it to the database; the next lock keeps only swap 7.
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
        assert_eq!(store.get(&[5; 16]).unwrap().unwrap().version, 1);
        assert_eq!(rt.keys_held().unwrap(), None);
        methods::call(&svc, "lock", &json!([])).unwrap();
        assert_eq!(rt.keys_held().unwrap(), Some(vec![7]));
    }
}
