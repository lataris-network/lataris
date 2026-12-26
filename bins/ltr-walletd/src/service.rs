//! The wallet service: one wallet directory, the node it follows, and the sync thread.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use ltr_primitives::Network;
use ltr_wallet::{MAX_RESCAN_GAP, SyncReport, Wallet, WalletError, WalletOptions};
use tokio::sync::{Notify, watch};

use ltr_wallet_api::Host;
use ltr_wallet_api::host::TakeWallet;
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

/// A wallet counts as following its node until this many polls have passed without a sync …
const MISSED_POLLS: u32 = 3;
/// … and for at least this long, however often the node is polled: one sync can take a while.
const FOLLOWS_AT_LEAST: Duration = Duration::from_secs(90);

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub use ltr_wallet_api::UnlockOrigin;

/// The current unlock, as the service's unlock timer tracks it: when it ends. Who made it the
/// wallet keeps with its secrets ([`Wallet::unlock_origin`]).
#[derive(Clone, Debug, Default)]
struct UnlockState {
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
    /// Rescans, later keys and wallets installed so far: each puts the wallet's view of the chain
    /// back until the next sync.
    resets: AtomicU64,
    /// Wrong wallet passwords in a row, and the wait they impose ([`crate::attempts`]).
    passwords: PasswordGuard,
    /// The current unlock's deadline; the unlock timer waits on it.
    unlock: (Mutex<UnlockState>, Condvar),
    /// Swaps (docs/SWAPS.md), when attached ([`Service::attach_swaps`]).
    swaps: OnceLock<Arc<SwapRuntime>>,
    /// Held from the check that no wallet is loaded to a new wallet's install (finding W-2).
    create_lock: Mutex<()>,
    /// Counts finished syncs: the pay page's waiting requests look again after each one.
    syncs: watch::Sender<u64>,
    /// The restore window last logged ([`Service::note_restore_gap`]).
    restore_gap_said: AtomicU32,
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
        Wallet::finish_creation(&config.dir)
            .map_err(|e| format!("cannot finish making the wallet: {e}"))?;
        let wallet = if Wallet::exists(&config.dir) {
            let w = Wallet::open(&config.dir, config.network, config.options)
                .map_err(|e| format!("cannot open the wallet: {e}"))?;
            tracing::info!(dir = %config.dir.display(), synced = ?w.synced_height(), "wallet opened (locked)");
            Some(Arc::new(Mutex::new(w)))
        } else {
            if Wallet::unfinished(&config.dir) {
                tracing::warn!(
                    dir = %config.dir.display(),
                    "wallet.ltw is here without its database: the wallet was not finished, or wallet.redb was removed. \
                     Restore the wallet with its recovery words and the password of that file to finish it; \
                     to make another wallet, first move wallet.ltw to another folder and keep it"
                );
            } else {
                tracing::info!(dir = %config.dir.display(), "no wallet yet: create or restore one over RPC");
            }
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
            create_lock: Mutex::new(()),
            syncs: watch::channel(0).0,
            restore_gap_said: AtomicU32::new(0),
            _lock: lock,
        })
    }

    /// The wallet's password attempts: every method that checks the password goes through it.
    pub fn passwords(&self) -> &PasswordGuard {
        &self.passwords
    }

    /// Record an unlock ending at `deadline` (`None`: until locked), and wake the unlock timer.
    /// Called with the wallet's lock held, right after the unlock.
    pub fn note_unlock(&self, deadline: Option<Instant>) {
        *guard(&self.unlock.0) = UnlockState { deadline };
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
    /// spend only with an unlock it made itself ([`UnlockOrigin::Web`] with its id); the methods
    /// that use the keys check it themselves, under the wallet lock of that use.
    pub fn unlock_origin(&self) -> Option<UnlockOrigin> {
        let w = self.wallet()?;
        let mut g = guard(&w);
        g.unlock_origin().cloned()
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

    /// Run `take`, which closes the wallet ([`Host::uninstall`]), on the loaded wallet as the last sync
    /// left it at the node's tip, never while one runs; then no wallet is loaded. The node is asked
    /// whether it has caught up with the network, and where its tip is now: one that was off for a
    /// while has blocks to come which the wallet has not seen.
    pub fn uninstall(
        &self,
        _creating: &MutexGuard<'_, ()>,
        take: TakeWallet<'_>,
    ) -> Result<PathBuf, WalletError> {
        let w = self
            .wallet()
            .ok_or_else(|| WalletError::Invalid("no wallet is loaded".into()))?;
        let behind = |g: &Wallet, tip: Option<u32>| {
            (g.synced_height().is_none() || g.synced_height() < tip).then(|| {
                WalletError::reasoned(
                    "wallet_not_synced",
                    "the wallet has not finished syncing: a payment may still be found",
                )
            })
        };
        // At once while a long scan runs: it is not waited for.
        if let Some(e) = behind(&guard(&w), self.status().node_height) {
            return Err(e);
        }
        let mut view = guard(&self.view);
        let tip = match self.node.caught_up() {
            Ok(true) => self.node.tip_height().ok(),
            _ => None,
        };
        let Some(tip) = tip else {
            return Err(WalletError::reasoned(
                "wallet_not_synced",
                "the node has not caught up with the network, or does not answer: a payment may \
                 still be found",
            ));
        };
        let mut g = guard(&w);
        if !view.settled || self.resets.load(Ordering::SeqCst) != view.resets {
            return Err(WalletError::reasoned(
                "wallet_not_synced",
                "the wallet's last sync did not finish: a payment may still be found",
            ));
        }
        if let Some(e) = behind(&g, Some(tip)) {
            return Err(e);
        }
        let aside = take(&mut g)?;
        self.resets.fetch_add(1, Ordering::SeqCst);
        *self.wallet.write().unwrap_or_else(PoisonError::into_inner) = None;
        *view = ChainView::default();
        drop(g);
        self.note_lock();
        Ok(aside)
    }

    /// Forget the loaded wallet's synced blocks so the chain is scanned again, and start
    /// syncing; with `gap`, first widen the address window to it ([WAL-5],
    /// [`Wallet::rescan_with_gap`]). Returns the window kept. Until that sync ends,
    /// [`Service::with_synced_wallet`] does not run. With `own` (a browser session), only while
    /// the wallet is unlocked by `own`, checked under the same lock as the rescan.
    pub fn rescan(
        &self,
        w: &Mutex<Wallet>,
        gap: Option<u32>,
        own: Option<&UnlockOrigin>,
    ) -> Result<u32, WalletError> {
        let mut g = guard(w);
        if let Some(o) = own {
            if g.is_locked() {
                return Err(WalletError::Locked);
            }
            g.refuse_unlocked_elsewhere(o)?;
        }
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

    /// Run `change` on the loaded wallet: one after which it may scan the chain again (later keys of a
    /// shared wallet, a vault's recovery sheet). Until that sync ends, [`Service::with_synced_wallet`]
    /// does not run, as after a [`Service::rescan`].
    pub fn change_watched(&self, w: &Mutex<Wallet>, change: &mut dyn FnMut(&mut Wallet)) {
        let mut g = guard(w);
        // Counted under the wallet lock, before the change, as a rescan is.
        self.resets.fetch_add(1, Ordering::SeqCst);
        change(&mut g);
        drop(g);
        self.wake();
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

    /// Whether the wallet follows the network through its node at `now` (Unix seconds): the last
    /// sync succeeded, is not longer ago than three polls (`--poll-ms`; at least 90 s), and found
    /// the node at the network's tip ([`NodeApi::at_network_tip`]). While it does not, the wallet
    /// cannot see payments: what it says of an invoice may be out of date.
    pub fn follows_the_node(&self, now: u64) -> bool {
        self.not_following(now).is_none()
    }

    /// Why [`Service::follows_the_node`] says no at `now`, for the log: the condition that failed,
    /// with its numbers; `None` when it says yes.
    pub fn not_following(&self, now: u64) -> Option<String> {
        let limit = self
            .config
            .poll
            .saturating_mul(MISSED_POLLS)
            .max(FOLLOWS_AT_LEAST)
            .as_secs();
        let st = guard(&self.status);
        if let Some(e) = &st.error {
            return Some(format!("the wallet's last sync with its node failed: {e}"));
        }
        let Some(at) = st.last_synced else {
            return Some("the wallet has not finished its first sync since the start".into());
        };
        let ago = now.saturating_sub(at);
        if ago > limit {
            return Some(format!(
                "the wallet's last sync with its node ended {ago} seconds ago (at most {limit})"
            ));
        }
        match &st.at_network_tip {
            Some(Ok(())) => None,
            Some(Err(why)) => Some(why.clone()),
            None => Some("the node was not asked whether it stands at the network's tip".into()),
        }
    }

    /// End a sync with `status`, as the sync thread does.
    #[cfg(test)]
    pub(crate) fn set_status(&self, status: SyncStatus) {
        *guard(&self.status) = status;
        self.syncs.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Ask the sync thread to run now.
    pub fn wake(&self) {
        *guard(&self.wake.0) = true;
        self.wake.1.notify_all();
    }

    /// A receiver that changes after every sync, successful or not (the pay page's waiting
    /// requests read the invoice again then, rather than on a timer).
    pub fn syncs(&self) -> watch::Receiver<u64> {
        self.syncs.subscribe()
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
        // Asked before the sync, not after it: the wallet then ends up with at least the blocks the
        // node had when it said yes. A node that cannot say counts as not at the tip.
        let at_network_tip = self.node.at_network_tip();
        let result = ltr_wallet::sync(&w, &*self.node);
        *view = ChainView {
            settled: result.is_ok(),
            resets,
        };
        // Before `view` is let go: who reads the wallet as this sync left it reads its status too.
        let mut st = guard(&self.status);
        match &result {
            Ok(r) => {
                st.node_height = r.height.or(st.node_height);
                st.last_synced = Some(ltr_wallet::wallet::now());
                st.at_network_tip = Some(at_network_tip);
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
        drop(st);
        drop(view);
        if result.is_ok() {
            self.offer_again(&w);
        }
        result.map(Some)
    }

    /// Offer the node this wallet's payments that a reorganisation took out of a block and that it
    /// does not have ([`Wallet::take_payments_to_offer_again`]).
    fn offer_again(&self, w: &Mutex<Wallet>) {
        let due = guard(w).take_payments_to_offer_again();
        for tx in due {
            let txid = tx.txid();
            let answer = self.node.rebroadcast(&tx);
            match &answer {
                Ok(_) => {
                    tracing::info!(%txid, "offered the node a payment again after a reorganisation");
                }
                Err(e) => {
                    tracing::warn!(%txid, error = %e, "the node did not take a payment offered again");
                }
            }
            let answered = matches!(
                &answer,
                Ok(_) | Err(ltr_rpc::client::ClientError::Rpc { .. })
            );
            guard(w).offered_again(&txid, answered);
        }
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

    /// Say once that a restore from the words would no longer find a payment to every address
    /// handed out, with the window it needs then ([`Wallet::restore_gap`], a full hundred; said
    /// again only when that grows, and once more when no rescan looks that far). Nothing is held
    /// back: orders go on.
    fn note_restore_gap(&self) {
        let Some(w) = self.wallet() else { return };
        let g = guard(&w);
        let gap = g.db_contents_in_memory().then(|| g.restore_gap()).flatten();
        // The widest there is may not be enough: then what is needed decides what is said.
        let gap = gap.map(|gap| {
            if gap == MAX_RESCAN_GAP {
                g.restore_gap_needed().max(gap)
            } else {
                gap
            }
        });
        drop(g);
        let Some(gap) = gap else { return };
        // Past the widest rescan the number changes nothing any more: said once.
        let said = if gap > MAX_RESCAN_GAP { u32::MAX } else { gap };
        if self.restore_gap_said.fetch_max(said, Ordering::SeqCst) < said {
            tracing::warn!(gap, "{}", restore_gap_note(gap));
        }
    }

    /// The sync thread: sync, then sleep until woken or the poll interval passes.
    pub fn run_sync_loop(&self) {
        while !self.stopping.load(Ordering::SeqCst) {
            let result = self.sync_once();
            // The one-time vault scan reads a step of blocks per sync: go on at once while it
            // moves; a step that read nothing (the node failed) waits for the poll as usual.
            let more =
                matches!(&result, Ok(Some(r)) if r.vault_scan_pending && r.vault_scanned > 0);
            if let Ok(Some(r)) = result
                && (r.connected > 0 || r.disconnected > 0 || r.vault_scanned > 0)
            {
                tracing::info!(
                    connected = r.connected,
                    disconnected = r.disconnected,
                    found = r.found,
                    height = ?r.height,
                    vault_scanned = r.vault_scanned,
                    vault_found = r.vault_found,
                    "wallet synced"
                );
            }
            self.note_restore_gap();
            // Webhooks look at the invoices on their own thread: this only wakes it.
            if let Some(h) = self.webhooks.get() {
                h.wake_scan();
            }
            self.syncs.send_modify(|n| *n = n.wrapping_add(1));
            let mut woken = guard(&self.wake.0);
            if !*woken && !more {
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

/// What the log says when a restore from the words needs a window of `gap` addresses.
fn restore_gap_note(gap: u32) -> String {
    let what = "many addresses in a row were handed out and never paid";
    let more = "(docs/PAY.md, \"If the server is lost\")";
    if gap > MAX_RESCAN_GAP {
        return format!(
            "{what}, more than a rescan looks through ({MAX_RESCAN_GAP}): note `next_index.receive` of `getwalletinfo` with the wallet's words. A restore from the words finds a payment to each of them only with that many keys in a watch-only wallet {more}"
        );
    }
    format!(
        "{what}: note this number with the wallet's words. A restore from the words finds a payment to each of them only after `ltr-wallet-cli rescan --gap {gap}` {more}"
    )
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
    fn note_unlock(&self, deadline: Option<Instant>) {
        self.note_unlock(deadline);
    }
    fn note_lock(&self) {
        self.note_lock();
    }
    fn rescan(
        &self,
        w: &Mutex<Wallet>,
        gap: Option<u32>,
        own: Option<&UnlockOrigin>,
    ) -> Result<u32, WalletError> {
        self.rescan(w, gap, own)
    }
    fn change_watched(&self, w: &Mutex<Wallet>, change: &mut dyn FnMut(&mut Wallet)) {
        self.change_watched(w, change);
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
    fn create_lock(&self) -> &Mutex<()> {
        &self.create_lock
    }
    fn uninstall(
        &self,
        creating: &MutexGuard<'_, ()>,
        take: TakeWallet<'_>,
    ) -> Result<PathBuf, WalletError> {
        self.uninstall(creating, take)
    }
    fn swaps(&self) -> Option<&SwapRuntime> {
        self.swaps.get().map(|s| &**s)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use ltr_rpc::client::Client;
    use ltr_wallet::ChainSource;
    use ltr_wallet::Mnemonic;
    use ltr_wallet::file::KdfParams;
    use serde_json::{Value, json};

    use super::*;
    use crate::methods;
    use crate::node::NodeClient;

    pub(crate) const PW: &str = "test password";

    /// A service over a new regtest wallet (locked), its node never reached.
    pub(crate) fn service(dir: &Path) -> Arc<Service> {
        service_with(dir, Wallet::create)
    }

    /// How [`service_with`] makes its wallet: [`Wallet::create`], [`Wallet::create_unchecked`]
    /// (as from the web wallet's page) or [`Wallet::create_restored`].
    pub(crate) type Create =
        fn(&Path, Network, &str, &Mnemonic, &str, u32, WalletOptions) -> ltr_wallet::Result<Wallet>;

    /// The test wallets' options.
    fn options() -> WalletOptions {
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 25,
            ..WalletOptions::default()
        }
    }

    /// A service with no wallet yet, its node never reached.
    pub(crate) fn service_without_wallet(dir: &Path) -> Arc<Service> {
        let node = NodeClient::new(Client::with_user(
            "http://127.0.0.1:9/",
            "u",
            "p",
            Duration::from_millis(100),
        ));
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.to_owned(),
            options: options(),
            poll: Duration::from_secs(60),
        };
        Arc::new(Service::open(config, node).unwrap())
    }

    /// A service over a wallet made by `create` from the words of [`words_at`] (locked).
    pub(crate) fn service_with(dir: &Path, create: Create) -> Arc<Service> {
        let svc = service_without_wallet(dir);
        let mut w = create(
            dir,
            Network::Regtest,
            PW,
            &Mnemonic::from_entropy(&[3; 32]),
            "",
            0,
            options(),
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
            ("signpslt", json!([own_pslt(&svc)])),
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

    /// A PSLT spending a made-up coin paid to the wallet's next receive address: the wallet
    /// signs its one input whenever it is unlocked.
    fn own_pslt(svc: &Service) -> String {
        use ltr_primitives::{Amount, COIN, OutPoint, TxOut, Txid};
        let lock = guard(&svc.wallet().unwrap())
            .new_address(ltr_wallet::KeyChain::Receive)
            .unwrap()
            .lock();
        let spent = vec![TxOut {
            value: Amount::from_units(COIN),
            lock: lock.clone(),
        }];
        let tx = ltr_consensus::testkit::spend(
            &[OutPoint::new(Txid::ZERO, 0)],
            vec![TxOut {
                value: Amount::from_units(COIN - 100_000),
                lock,
            }],
        );
        let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
        ltr_wallet::Pslt::new(
            genesis,
            tx,
            spent,
            vec![None],
            vec![ltr_wallet::OutputRole::Payment],
        )
        .unwrap()
        .to_base64()
    }

    /// Run `f` with [`methods::BEFORE_METHOD`] set to `hook` on this thread.
    fn with_hook<T>(hook: impl Fn() + 'static, f: impl FnOnce() -> T) -> T {
        methods::BEFORE_METHOD.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        let out = f();
        methods::BEFORE_METHOD.with(|h| *h.borrow_mut() = None);
        out
    }

    /// An unlock made in a test.
    type Unlock = fn(&Service);

    #[test]
    fn w1_an_unlock_made_between_a_browsers_check_and_its_signature_is_never_used() {
        // covers: finding W-1 (the origin was checked under one lock and the keys used under
        // another): an unlock made in between, by the command line or by another browser
        // session, must not sign for this browser session.
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let pslt = own_pslt(&svc);
        let address = guard(&svc.wallet().unwrap())
            .new_address(ltr_wallet::KeyChain::Receive)
            .unwrap()
            .to_string();
        let signs: [(&str, Value); 3] = [
            ("signpslt", json!([pslt, true])),
            ("signmessage", json!([address, "hello"])),
            ("migrate", json!({ "dry_run": false })),
        ];
        let unlocks: [(&str, Unlock); 2] = [
            ("command line", |s| {
                methods::call(s, "unlock", &json!([PW, 600])).unwrap();
            }),
            ("browser session a", |s| {
                methods::web_unlock(s, "session-a", &json!([PW]), 300).unwrap();
            }),
        ];
        for (by, unlock) in unlocks {
            for (method, params) in &signs {
                methods::call(&svc, "lock", &json!([])).unwrap();
                let s = Arc::clone(&svc);
                let answer = with_hook(
                    move || unlock(&s),
                    || methods::web_call(&svc, "session-b", method, params),
                );
                match answer {
                    Ok(v) => panic!("{method} answered session b with {by}'s unlock: {v}"),
                    Err(e) => {
                        assert_eq!(e.code, methods::WALLET_UNLOCK_NEEDED, "{method}: {e:?}");
                        assert_eq!(e.reason(), Some("unlocked_elsewhere"), "{method}: {e:?}");
                    }
                }
            }
        }
        // A browser's rescan: made with its own unlock, run under the command line's.
        methods::web_unlock(&svc, "session-b", &json!([PW]), 300).unwrap();
        let s = Arc::clone(&svc);
        let answer = with_hook(
            move || {
                methods::call(&s, "unlock", &json!([PW, 600])).unwrap();
            },
            || methods::web_rescan(&svc, "session-b", &json!({ "gap": 100 })),
        );
        let e = answer.expect_err("the rescan ran with the command line's unlock");
        assert_eq!(e.reason(), Some("unlocked_elsewhere"), "{e:?}");
        // Sequentially nothing changed: session b's own unlock signs.
        methods::web_unlock(&svc, "session-b", &json!([PW]), 300).unwrap();
        let v = methods::web_call(&svc, "session-b", "signpslt", &json!([pslt, true])).unwrap();
        assert_eq!(v["signed"], json!(1));
    }

    #[test]
    fn w1_a_swap_restore_never_runs_with_an_unlock_made_after_its_check() {
        // covers: finding W-1 for the swaps' way to the keys: `restoreswaps` from a browser
        // session on a locked wallet must not run with an unlock made by the command line
        // between the check and the use.
        let tmp = tempfile::tempdir().unwrap();
        let (svc, counts) = swap_service_over_counting_esplora(&tmp.path().join("w"), false);
        // The new wallet starts unlocked: locked first, as a browser finds it.
        methods::call(&svc, "lock", &json!([])).unwrap();
        let s = Arc::clone(&svc);
        let answer = with_hook(
            move || {
                methods::call(&s, "unlock", &json!([PW, 600])).unwrap();
            },
            || methods::web_call(&svc, "session-b", "restoreswaps", &json!([])),
        );
        assert_eq!(
            hits(&counts),
            0,
            "the seed-derived scripts left the service"
        );
        let e = answer.expect_err("restoreswaps ran with the command line's unlock");
        assert_eq!(e.reason(), Some("unlocked_elsewhere"), "{e:?}");
        // The owner's own call still runs.
        let _ = methods::call(&svc, "restoreswaps", &json!([]));
        assert!(hits(&counts) > 0);
    }

    #[test]
    fn w1_many_browser_requests_never_sign_with_an_unlock_of_someone_else() {
        // covers: finding W-1 under load: session b never unlocks, and loops signpslt while the
        // command line and session a unlock and lock; not one answer may be signed.
        const THREADS: usize = 64;
        const CYCLES: usize = 60;
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        let pslt = own_pslt(&svc);
        let stop = Arc::new(AtomicBool::new(false));
        let signed = Arc::new(AtomicU64::new(0));
        let tries = Arc::new(AtomicU64::new(0));
        let workers: Vec<_> = (0..THREADS)
            .map(|_| {
                let (svc, pslt, stop) = (Arc::clone(&svc), pslt.clone(), Arc::clone(&stop));
                let (signed, tries) = (Arc::clone(&signed), Arc::clone(&tries));
                std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        tries.fetch_add(1, Ordering::Relaxed);
                        if let Ok(v) =
                            methods::web_call(&svc, "session-b", "signpslt", &json!([pslt, true]))
                            && v["signed"] != json!(0)
                        {
                            signed.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        for i in 0..CYCLES {
            if i % 2 == 0 {
                methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
            } else {
                methods::web_unlock(&svc, "session-a", &json!([PW]), 300).unwrap();
            }
            std::thread::sleep(Duration::from_millis(5));
            methods::call(&svc, "lock", &json!([])).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Ordering::SeqCst);
        for w in workers {
            w.join().unwrap();
        }
        let (signed, tries) = (signed.load(Ordering::SeqCst), tries.load(Ordering::SeqCst));
        eprintln!("w1 load: {signed} signed answers to session b in {tries} requests");
        assert_eq!(
            signed, 0,
            "session b got {signed} signed answers in {tries} requests"
        );
    }

    #[test]
    fn w2_two_createwallet_calls_at_once_install_one_wallet_whose_words_were_shown() {
        // covers: finding W-2: two `createwallet` calls at once with different passwords; exactly
        // one succeeds, and the words it showed are the words its password reveals.
        let runs = std::env::var("LTR_W2_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10usize);
        let tmp = tempfile::tempdir().unwrap();
        for run in 0..runs {
            let svc = service_without_wallet(&tmp.path().join(format!("w{run}")));
            let barrier = std::sync::Barrier::new(2);
            let answers: Vec<(String, methods::R)> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..2)
                    .map(|i| {
                        let (svc, barrier) = (&svc, &barrier);
                        s.spawn(move || {
                            let pw = format!("password number {i}");
                            barrier.wait();
                            let r = methods::call(svc, "createwallet", &json!([pw]));
                            (pw, r)
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let won: Vec<_> = answers.iter().filter(|(_, r)| r.is_ok()).collect();
            assert_eq!(won.len(), 1, "run {run}: {answers:?}");
            let (pw, shown) = won[0];
            let shown = shown.as_ref().unwrap()["mnemonic"].clone();
            let revealed = methods::call(&svc, "revealmnemonic", &json!([pw]))
                .unwrap_or_else(|e| panic!("run {run}: the winner's password: {e:?}"));
            assert_eq!(
                revealed["mnemonic"], shown,
                "run {run}: other words than shown"
            );
            svc.stop();
        }
    }

    /// The words of the service's wallet ([`service`]) at 0-based `positions`.
    pub(crate) fn words_at(positions: &[usize]) -> Vec<String> {
        let m = Mnemonic::from_entropy(&[3; 32]);
        let all: Vec<&str> = m.phrase().split(' ').collect();
        positions.iter().map(|&i| all[i].to_owned()).collect()
    }

    /// A wallet whose creation stopped: with its database complete the service starts with it, and
    /// with only its `wallet.ltw` it starts without one, says what to do to whoever makes a wallet,
    /// and takes the wallet's own words and password.
    #[test]
    fn a_wallet_whose_creation_stopped_is_finished_at_the_start_or_by_its_own_words() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let (db, words) = (dir.join("wallet.redb"), dir.join("wallet.ltw"));
        drop(service_with(&dir, Wallet::create_unchecked));
        let sealed = std::fs::read(&words).unwrap();
        std::fs::rename(&db, dir.join("wallet.redb.new")).unwrap();
        let svc = service_without_wallet(&dir);
        assert!(svc.wallet().is_some(), "finished at the start");
        drop(svc);

        std::fs::remove_file(&db).unwrap();
        let svc = service_without_wallet(&dir);
        assert!(svc.wallet().is_none());
        let phrase = Mnemonic::from_entropy(&[3; 32]).phrase().to_string();
        for (method, params) in [
            ("createwallet", json!([PW])),
            ("createwallet", json!(["another password", phrase])),
            ("createmultisigkeys", json!([PW])),
        ] {
            let e = methods::call(&svc, method, &params).unwrap_err();
            assert_eq!(e.reason(), Some("wallet_unfinished"), "{method}: {e:?}");
            assert_eq!(e.code, methods::WALLET_ERROR);
            assert_eq!(std::fs::read(&words).unwrap(), sealed);
        }
        let v = methods::call(&svc, "createwallet", &json!([PW, phrase])).unwrap();
        assert_eq!(v["restored"], json!(true));
        assert_eq!(std::fs::read(&words).unwrap(), sealed, "the file is kept");
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
    }

    /// R-11's one opening ([`crate::web::WEB_REVEAL_RULE`]): a browser session reads the words
    /// of a wallet made from the page with its password until they are first checked, never
    /// after, and never a restored wallet's or one made from the command line. The command line
    /// is not touched by it.
    #[test]
    fn a_browser_sees_a_new_wallets_words_only_until_they_are_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service_with(&tmp.path().join("w"), Wallet::create_unchecked);
        let phrase = Mnemonic::from_entropy(&[3; 32]).phrase().to_string();
        let reveal = |pw: &str| methods::web_reveal_mnemonic(&svc, &json!([pw]));
        let v = reveal(PW).unwrap();
        assert_eq!(v["mnemonic"], json!(phrase));
        assert_eq!(v["has_passphrase"], json!(false));
        assert!(v.get("passphrase").is_none(), "never the passphrase");
        // A wrong password is refused and counted with every other password try.
        let e = reveal("wrong password").unwrap_err();
        assert_eq!(e.code, methods::WALLET_PASSPHRASE_INCORRECT);
        assert_eq!(svc.passwords().failures(), 1);
        assert_eq!(reveal(PW).unwrap()["mnemonic"], json!(phrase));
        assert_eq!(svc.passwords().failures(), 0);
        // A wrong check leaves it open; the first right one ends it for good.
        let wrong = json!([PW, ["a", "b", "c"]]);
        let r = methods::check_recovery_words(&*svc, &wrong, &[0, 1, 2]).unwrap();
        assert_eq!(r["correct"], json!(false));
        assert!(reveal(PW).is_ok());
        let right = json!([PW, words_at(&[0, 5, 23])]);
        let r = methods::check_recovery_words(&*svc, &right, &[0, 5, 23]).unwrap();
        assert_eq!(r["correct"], json!(true));
        for pw in [PW, "wrong password"] {
            let e = reveal(pw).unwrap_err();
            assert_eq!(e.code, ltr_rpc::error::METHOD_NOT_FOUND, "{pw}");
            assert_eq!(e.reason(), Some("not_available_here"));
        }
        assert_eq!(
            svc.passwords().failures(),
            0,
            "refused before any password try"
        );
        // The command line still reads them, with the password.
        let v = methods::call(&svc, "revealmnemonic", &json!([PW])).unwrap();
        assert_eq!(v["mnemonic"], json!(phrase));

        // A restored wallet, and one made from the command line: never, from the start.
        for (name, create) in [
            ("r", Wallet::create_restored as Create),
            ("c", Wallet::create as Create),
        ] {
            let svc = service_with(&tmp.path().join(name), create);
            let e = methods::web_reveal_mnemonic(&svc, &json!([PW])).unwrap_err();
            assert_eq!(e.code, ltr_rpc::error::METHOD_NOT_FOUND, "{name}");
            assert_eq!(svc.passwords().failures(), 0);
            assert!(methods::call(&svc, "revealmnemonic", &json!([PW])).is_ok());
        }
        // No wallet: the allowlist's refusal, as before.
        let svc = service_without_wallet(&tmp.path().join("none"));
        let e = methods::web_reveal_mnemonic(&svc, &json!([PW])).unwrap_err();
        assert_eq!(e.code, ltr_rpc::error::METHOD_NOT_FOUND);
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

    /// A swap's claim that the wallet's node cannot have got, because nothing listens at its address, certainly never
    /// left; one that a node took no notice of may have.
    #[test]
    fn a_swaps_claim_that_the_node_cannot_have_got_never_left() {
        use ltr_primitives::encode::Encode;
        use ltr_wallet_api::swap::glue::HostNode;
        let send = |port: u16| {
            let tmp = tempfile::tempdir().unwrap();
            let client = Client::with_user(
                &format!("http://127.0.0.1:{port}/"),
                "user",
                "password",
                Duration::from_secs(5),
            );
            let config = ServiceConfig {
                network: Network::Regtest,
                dir: tmp.path().to_owned(),
                options: options(),
                poll: Duration::from_secs(60),
            };
            let svc = Service::open(config, NodeClient::new(client)).unwrap();
            let host: Arc<dyn Host> = Arc::new(svc);
            let tx = &ltr_consensus::params(Network::Regtest).genesis.txs[0];
            let raw = ltr_swap::lataris::RawLtrTx {
                txid: *tx.txid().as_bytes(),
                bytes: tx.encode(),
            };
            let node = HostNode::new(Arc::downgrade(&host));
            let e = ltr_swap::lataris::node::LatarisNode::broadcast(&node, &raw).unwrap_err();
            assert_eq!(e.reason(), "swap_source_unreachable", "{e}");
            e.has_never_left()
        };
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let hangs_up = std::thread::spawn(move || {
            use std::io::Read;
            let _ = l.accept().unwrap().0.read(&mut [0; 4096]);
        });
        assert!(!send(port), "it was read");
        hangs_up.join().unwrap();
        assert!(send(port), "nobody listens any more");
    }

    /// The log names no window that a rescan refuses.
    #[test]
    fn the_note_on_a_long_run_of_unpaid_addresses_names_only_what_a_rescan_takes() {
        for gap in [200, MAX_RESCAN_GAP] {
            let note = restore_gap_note(gap);
            assert!(note.contains(&format!("rescan --gap {gap}`")), "{note}");
        }
        let note = restore_gap_note(MAX_RESCAN_GAP + 1);
        assert!(!note.contains("--gap"), "{note}");
        assert!(note.contains("next_index.receive"), "{note}");
        assert!(note.contains("watch-only"), "{note}");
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
            Ok(crate::node::HeaderInfo {
                height: 0,
                time: ltr_consensus::params(Network::Regtest).genesis.header.time,
                chainwork: ltr_consensus::pow::U256::from(1_u64),
                active: true,
                prev: None,
            })
        }
        fn follow_events(&self, _: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
            Err("no event stream".into())
        }
    }

    /// An in-process node, with a fee estimate a test sets and a broadcast it can cut off.
    #[derive(Clone)]
    struct LiveNode {
        node: Arc<ltr_node::Node>,
        fee: Arc<AtomicU64>,
        down: Arc<AtomicBool>,
        /// It has not caught up with the network.
        behind: Arc<AtomicBool>,
    }

    impl LiveNode {
        fn start(dir: &Path) -> Self {
            let config = ltr_node::NodeConfig::new(dir.to_owned(), Network::Regtest);
            Self {
                node: Arc::new(ltr_node::Node::open(config).unwrap()),
                fee: Arc::new(AtomicU64::new(1)),
                down: Arc::new(AtomicBool::new(false)),
                behind: Arc::new(AtomicBool::new(false)),
            }
        }
    }

    impl ChainSource for LiveNode {
        fn caught_up(&self) -> Result<bool, String> {
            Ok(!self.behind.load(Ordering::SeqCst))
        }
        fn tip_height(&self) -> Result<u32, String> {
            Ok(self.node.state().chain.height())
        }
        fn block_hash(&self, height: u32) -> Result<Option<ltr_primitives::BlockHash>, String> {
            Ok(self.node.state().chain.block_hash(height))
        }
        fn block(&self, hash: &ltr_primitives::BlockHash) -> Result<ltr_primitives::Block, String> {
            self.node
                .state()
                .chain
                .read_block(hash)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "missing".into())
        }
        fn mempool_txids(&self) -> Result<Vec<ltr_primitives::Txid>, String> {
            Ok(self
                .node
                .state()
                .mempool
                .entries()
                .iter()
                .map(|e| e.txid)
                .collect())
        }
        fn mempool_tx(
            &self,
            txid: &ltr_primitives::Txid,
        ) -> Result<Option<ltr_primitives::Transaction>, String> {
            Ok(self.node.state().mempool.get(txid).map(|e| (*e.tx).clone()))
        }
    }

    impl NodeApi for LiveNode {
        fn url(&self) -> &'static str {
            "in-process"
        }
        fn network(&self) -> Result<Network, String> {
            Ok(Network::Regtest)
        }
        fn broadcast(
            &self,
            tx: &ltr_primitives::Transaction,
        ) -> Result<ltr_primitives::Txid, ltr_rpc::client::ClientError> {
            if self.down.load(Ordering::SeqCst) {
                return Err(ltr_rpc::client::ClientError::Connection("down".into()));
            }
            match self.node.submit_tx(tx.clone()) {
                Ok(_) => Ok(tx.txid()),
                // As latarisd answers a transaction it has: with its txid.
                Err(e) if e.to_string().contains("already in the mempool") => Ok(tx.txid()),
                Err(e) => Err(ltr_rpc::client::ClientError::Rpc {
                    code: -26,
                    message: e.to_string(),
                }),
            }
        }
        fn mempool_entry(&self, _: &ltr_primitives::Txid) -> Option<(u64, u64, bool)> {
            None
        }
        fn fee_rate(&self, _: u32) -> Option<u64> {
            Some(self.fee.load(Ordering::SeqCst))
        }
        fn best_block_hash(&self) -> Result<ltr_primitives::BlockHash, String> {
            self.node
                .state()
                .chain
                .block_hash(self.node.state().chain.height())
                .ok_or_else(|| "no tip".into())
        }
        fn header(&self, _: &ltr_primitives::BlockHash) -> Result<crate::node::HeaderInfo, String> {
            Err("no headers here".into())
        }
        fn follow_events(&self, _: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
            Err("no event stream".into())
        }
    }

    /// A service over its own node, with no wallet yet.
    fn live(tmp: &Path) -> (LiveNode, Arc<Service>) {
        let node = LiveNode::start(&tmp.join("node"));
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: tmp.join("w"),
            options: options(),
            poll: Duration::from_secs(60),
        };
        let svc = Arc::new(Service::open(config, node.clone()).unwrap());
        (node, svc)
    }

    /// A service with cosigner 1's wallet of a 2-of-2, its node, and both cosigners' next key files.
    fn shared(tmp: &Path) -> (LiveNode, Arc<Service>, Value) {
        let (node, svc) = live(tmp);
        let words = |b: u8| Mnemonic::from_entropy(&[b; 32]);
        let keys = |b: u8, start: u32| {
            ltr_wallet::cosigner::multisig_keys(&words(b).to_seed(""), Network::Regtest, start, 25)
        };
        let signer = Some((PW, &words(61), ""));
        let w = Wallet::create_multisig(
            &tmp.join("w"),
            Network::Regtest,
            2,
            &[keys(61, 0), keys(62, 0)],
            signer,
            0,
            options(),
        );
        svc.install(w.unwrap());
        let later = [61, 62].map(|b| ltr_wallet::watch_bundle_json(Network::Regtest, &keys(b, 25)));
        (node, svc, json!(later))
    }

    /// The first receive address of the loaded wallet.
    fn first_address(svc: &Service) -> ltr_primitives::Address {
        guard(&svc.wallet().unwrap())
            .addresses(ltr_wallet::KeyChain::Receive, 0, 1)
            .unwrap()[0]
            .1
    }

    /// The waiting keys go with the wallet made from them, and the answer names its setup: also where
    /// the wallet's database is encrypted, of which nothing is read once the wallet is locked.
    #[test]
    fn a_shared_wallet_made_from_waiting_keys_leaves_no_key_file() {
        // covers: [WAL-7]
        for encrypt_db in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("w");
            let svc = service_without_wallet(&dir);
            let mine = methods::call(&svc, "createmultisigkeys", &json!([PW, 25])).unwrap();
            let seed = Mnemonic::from_entropy(&[62; 32]).to_seed("");
            let other = ltr_wallet::cosigner::multisig_keys(&seed, Network::Regtest, 0, 25);
            let other = ltr_wallet::watch_bundle_json(Network::Regtest, &other);
            let params = json!({ "threshold": 2, "cosigners": [mine["bundle"], other],
                                 "password": PW, "own_keys": true, "encrypt_db": encrypt_db });
            let made = methods::call(&svc, "createmultisig", &params).unwrap();
            assert_eq!(made["setup_id"].as_str().map(str::len), Some(40), "{made}");
            assert!(!ltr_wallet::cosigner::cosigner_keys_exist(&dir));
            assert_eq!(guard(&svc.wallet().unwrap()).db_encrypted(), encrypt_db);
            assert!(guard(&svc.wallet().unwrap()).is_locked());
        }
    }

    /// Later keys send the wallet back over the chain: until the next sync ends, nothing that reads it
    /// as synced (an invoice webhook, a health check) is shown one with its payments not found again.
    #[test]
    fn a_wallet_given_later_keys_is_not_shown_as_synced_before_the_next_sync() {
        // covers: [WAL-7]
        let tmp = tempfile::tempdir().unwrap();
        let (node, svc, later) = shared(tmp.path());
        node.node
            .generate(3, &first_address(&svc).lock(), 1_000_000)
            .unwrap();
        svc.sync_once().unwrap().unwrap();
        let seen = |w: &Wallet| {
            (
                w.synced_height(),
                w.rescanning(),
                w.balances().total().units() > 0,
            )
        };
        assert_eq!(svc.with_synced_wallet(seen), Some((Some(3), false, true)));
        methods::call(&svc, "importmultisigkeys", &json!([later])).unwrap();
        assert!(guard(&svc.wallet().unwrap()).rescanning());
        assert_eq!(svc.with_synced_wallet(seen), None);
        svc.sync_once().unwrap().unwrap();
        assert_eq!(svc.with_synced_wallet(seen), Some((Some(3), false, true)));
    }

    /// So does the recovery sheet of a vault. A sheet that is refused leaves the wallet at its height.
    #[test]
    fn a_wallet_given_a_recovery_sheet_is_not_shown_as_synced_before_the_next_sync() {
        // covers: [WAL-15]
        use ltr_wallet::treevault::{self, VaultKind, VaultSheet};
        let tmp = tempfile::tempdir().unwrap();
        let (node, svc) = live(tmp.path());
        let words = Mnemonic::from_entropy(&[63; 32]);
        let dir = tmp.path().join("w");
        let w = Wallet::create(&dir, Network::Regtest, PW, &words, "", 0, options());
        svc.install(w.unwrap());
        node.node
            .generate(3, &first_address(&svc).lock(), 1_000_000)
            .unwrap();
        svc.sync_once().unwrap().unwrap();
        let seen = |w: &Wallet| (w.synced_height(), w.balances().total().units() > 0);
        assert_eq!(svc.with_synced_wallet(seen), Some((Some(3), true)));
        let key = |b: u8| ltr_consensus::testkit::TestKey::new(b).pk;
        let mine = treevault::recovery_key(&words.to_seed(""), Network::Regtest, 0).public_key();
        let sheet = |recovery| VaultSheet {
            network: Network::Regtest,
            kind: VaultKind::Recovery,
            lock: 6,
            created_height: 1,
            owner_leaf: treevault::owner_leaf(VaultKind::Recovery, key(52), 6).unwrap(),
            recovery_leaf: Some(treevault::recovery_leaf(recovery, 6).unwrap()),
        };
        let import = |recovery| {
            let p = json!({ "sheet": sheet(recovery).to_json() });
            methods::call(&svc, "importvaultsheet", &p)
        };
        assert!(import(key(53)).is_err(), "no key of this wallet's");
        assert_eq!(guard(&svc.wallet().unwrap()).synced_height(), Some(3));
        assert_eq!(import(mine).unwrap()["rescan_from"], json!(0));
        assert!(guard(&svc.wallet().unwrap()).rescanning());
        assert_eq!(svc.with_synced_wallet(seen), None);
        svc.sync_once().unwrap().unwrap();
        assert_eq!(svc.with_synced_wallet(seen), Some((Some(3), true)));
    }

    /// A wallet at the tip of a node that was off for a while and has blocks to come, or with a block
    /// the wallet has not seen yet, stays: they may hold a payment to an address it gave out.
    #[test]
    fn a_shared_wallet_stays_while_its_node_has_blocks_to_come() {
        // covers: [WAL-7]
        let tmp = tempfile::tempdir().unwrap();
        let (node, svc, _) = shared(tmp.path());
        let elsewhere = ltr_consensus::testkit::TestKey::new(9).lock();
        node.node.generate(3, &elsewhere, 1_000_000).unwrap();
        svc.sync_once().unwrap().unwrap();
        let id = guard(&svc.wallet().unwrap())
            .multisig_ids()
            .unwrap()
            .setup
            .clone();
        let discard = || methods::call(&svc, "discardmultisigwallet", &json!([PW, id]));
        let stays = || {
            let e = discard().unwrap_err();
            assert!(e.to_string().contains("payment may still be found"), "{e}");
            assert!(svc.wallet().is_some());
        };
        node.behind.store(true, Ordering::SeqCst);
        svc.sync_once().unwrap().unwrap();
        stays();
        node.behind.store(false, Ordering::SeqCst);
        node.node.generate(1, &elsewhere, 1_000_000).unwrap();
        stays();
        svc.sync_once().unwrap().unwrap();
        discard().unwrap();
        assert!(svc.wallet().is_none());
    }

    /// Taking a wallet away waits for a creation that runs without keeping the password's lock, which
    /// that creation takes when it installs its wallet.
    #[test]
    fn a_wallet_taken_away_waits_for_a_creation_without_the_password() {
        // covers: [WAL-7]
        let tmp = tempfile::tempdir().unwrap();
        let (_node, svc, _) = shared(tmp.path());
        svc.sync_once().unwrap().unwrap();
        let id = guard(&svc.wallet().unwrap())
            .multisig_ids()
            .unwrap()
            .setup
            .clone();
        let creating = guard(&svc.create_lock);
        let other = Arc::clone(&svc);
        let discard = std::thread::spawn(move || {
            methods::call(&other, "discardmultisigwallet", &json!([PW, id]))
        });
        std::thread::sleep(Duration::from_secs(1));
        let (free, is_free) = std::sync::mpsc::channel();
        let other = Arc::clone(&svc);
        std::thread::spawn(move || {
            other.passwords().reset();
            free.send(()).unwrap();
        });
        assert!(is_free.recv_timeout(Duration::from_secs(10)).is_ok());
        assert!(svc.wallet().is_some());
        drop(creating);
        discard.join().unwrap().unwrap();
        assert!(svc.wallet().is_none());
    }

    #[test]
    fn x1_a_repeat_answers_the_first_payment_whatever_changed_since() {
        // covers: finding X-1, review: a repeat looked at fees (the dust check) and at the node
        // before the request id, so a payout repeated after fees rose, or while the node was
        // unreachable, was refused without its txid, and the caller paid again under a new id.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let node = LiveNode::start(&tmp.path().join("node"));
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.clone(),
            options: options(),
            poll: Duration::from_secs(60),
        };
        let svc = Service::open(config, node.clone()).unwrap();
        svc.install(
            Wallet::create(
                &dir,
                Network::Regtest,
                PW,
                &Mnemonic::from_entropy(&[3; 32]),
                "",
                0,
                options(),
            )
            .unwrap(),
        );
        let mine = guard(&svc.wallet().unwrap())
            .new_address(ltr_wallet::KeyChain::Receive)
            .unwrap();
        node.node.generate(110, &mine.lock(), 10_000_000).unwrap();
        svc.sync_once().unwrap().unwrap();
        // Worth spending at 2 units/vB, not at 500.
        let pay = json!({ "address": mine.to_string(), "amount": "0.0001", "fee_rate": 2,
                          "request_id": "payout-1" });
        let first = methods::call(&svc, "send", &pay).unwrap();
        let txid = first["txid"].clone();
        // Fees rose, the wallet locked, the node went away: the repeat still answers.
        node.fee.store(500, Ordering::SeqCst);
        methods::call(&svc, "lock", &json!([])).unwrap();
        node.down.store(true, Ordering::SeqCst);
        let again = methods::call(&svc, "send", &pay)
            .unwrap_or_else(|e| panic!("the repeat was refused: {e:?}"));
        assert_eq!(again["txid"], txid, "{again}");
        assert_eq!(again["repeated"], json!(true));
        assert_eq!(first["request_id"], json!("payout-1"), "echoed: {first}");
        assert_eq!(again["request_id"], json!("payout-1"));
        // A new payment under these conditions is refused, and the refusal names its id.
        let new = json!({ "address": mine.to_string(), "amount": "0.0001", "fee_rate": 2,
                          "request_id": "payout-2" });
        let e = methods::call(&svc, "send", &new).unwrap_err();
        assert_eq!(
            e.data.as_ref().unwrap()["request_id"],
            json!("payout-2"),
            "{e:?}"
        );
        let info = methods::call(&svc, "getwalletinfo", &json!([])).unwrap();
        assert_eq!(
            info["request_ids"],
            json!(true),
            "the service says it keeps request ids"
        );
        svc.stop();
    }

    /// The service offers the node an own payment again that a reorganisation took out of a block, once the
    /// new chain is as high as its lock time: nobody has to pay it again.
    #[test]
    fn a_payment_a_reorganisation_took_out_reaches_the_node_again() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let node = LiveNode::start(&tmp.path().join("node"));
        let config = ServiceConfig {
            network: Network::Regtest,
            dir: dir.clone(),
            options: options(),
            poll: Duration::from_secs(60),
        };
        let svc = Service::open(config, node.clone()).unwrap();
        let words = Mnemonic::from_entropy(&[3; 32]);
        let w = Wallet::create(&dir, Network::Regtest, PW, &words, "", 0, options());
        svc.install(w.unwrap());
        let mine = first_address(&svc);
        let generate = |blocks: u32, payee: &ltr_primitives::Address| {
            node.node
                .generate(blocks, &payee.lock(), 10_000_000)
                .unwrap();
            svc.sync_once().unwrap().unwrap();
        };
        let shown = |txid: &Value| {
            let list = methods::call(&svc, "listtransactions", &json!([200])).unwrap();
            let all = list.as_array().unwrap();
            let tx = all.iter().find(|t| t["txid"] == *txid).unwrap();
            tx["status"].clone()
        };
        generate(110, &mine);
        let pay = json!({ "address": mine.to_string(), "amount": "1", "fee_rate": 2 });
        let txid = methods::call(&svc, "send", &pay).unwrap()["txid"].clone();
        generate(1, &mine);
        assert_eq!(shown(&txid), "confirmed");

        let elsewhere = methods::call(&svc, "getnewaddress", &json!([])).unwrap();
        let elsewhere: ltr_primitives::Address = elsewhere.as_str().unwrap().parse().unwrap();
        let h105 = node.node.state().chain.block_hash(105).unwrap();
        node.node.invalidate_block(h105).unwrap();
        generate(5, &elsewhere); // to 109: the payment's lock time is 110
        assert_eq!(node.node.state().mempool.len(), 0);
        assert_eq!(shown(&txid), "pending");
        // Not while the node cannot be reached, and at the next sync after that.
        node.down.store(true, Ordering::SeqCst);
        generate(1, &mine);
        assert_eq!(node.node.state().mempool.len(), 0);
        node.down.store(false, Ordering::SeqCst);
        svc.sync_once().unwrap().unwrap();
        assert_eq!(node.node.state().mempool.len(), 1);
        generate(1, &mine);
        assert_eq!(shown(&txid), "confirmed");
        svc.stop();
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
            ltr_fees: ltr_swap::lataris::bump::LtrFees::default(),
            sweeps: Vec::new(),
            confirmed_amount: None,
            watch: None,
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
    fn swap_info_on_main_is_not_refused_for_the_network() {
        // Owner decision 2026-12-12: swaps are live on main, as on the testnet (docs/SWAPS.md).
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
        assert_eq!(v["network"], "main");
        assert_eq!(v["btc_hrp"], "bc");
        // Not open yet only because this service has no wallet: nothing refuses main itself.
        assert_eq!(v["reason"], "no_wallet");
    }

    #[test]
    fn swaps_are_refused_where_the_node_estimates_no_fees() {
        // covers: review C, L9 (a node whose fee rate is the relay floor, as a light client's
        // without a fee source: a swap's lock and claims could not outbid congestion, so a host
        // that says so runs no swap, whatever Bitcoin sources it is given; the Android app's
        // light client has the wallet service's rate, ltr-light's fees)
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
            r#"{"chain_id":11155111,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x8dd1579b33ef5b70c0d4f3595e13bf4ec9d0554660f95ebfca557246bf1f7693","usdc":"0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238","from_block":7}"#,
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
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        svc.attach_swaps(SwapConfig {
            bitcoin,
            ethereum: ltr_wallet_api::swap::EthereumSources {
                rpc,
                deployment: Some(anvil()),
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

    /// A service over a new wallet, or one `restored` from its words, synced to the memory node's chain.
    fn synced_service(dir: &Path, restored: bool) -> Arc<Service> {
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
        svc
    }

    /// [`synced_service`] with swaps over two counting Esplora servers, and the two counts.
    fn swap_service_over_counting_esplora(
        dir: &Path,
        restored: bool,
    ) -> (Arc<Service>, [Arc<std::sync::atomic::AtomicUsize>; 2]) {
        let svc = synced_service(dir, restored);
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

    /// A deployment on the local network.
    fn anvil() -> ltr_wallet_api::swap::EthDeployment {
        ltr_wallet_api::swap::EthDeployment::from_json(
            r#"{"chain_id":31337,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x1111111111111111111111111111111111111111111111111111111111111111"}"#,
        )
        .unwrap()
    }

    /// An Esplora server that drops every request (0), lists one made-up transaction for every address that
    /// it cannot give (1), or knows none (2), and counts the requests.
    fn moody_esplora(mood: Arc<AtomicU64>) -> (String, Arc<AtomicU64>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let taken = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&taken);
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                let mood = mood.load(Ordering::SeqCst);
                if mood == 0 {
                    continue;
                }
                let mut head = [0u8; 2_048];
                let n = std::io::Read::read(&mut s, &mut head).unwrap_or(0);
                let asked = String::from_utf8_lossy(&head[..n]).into_owned();
                let (status, body) = if asked.starts_with("GET /tx/") {
                    ("404 Not Found", String::new())
                } else if mood == 1 && asked.contains("/txs ") {
                    let id = "ab".repeat(32);
                    ("200 OK", format!("[{{\"txid\":\"{id}\"}}]"))
                } else {
                    ("200 OK", "[]".to_owned())
                };
                let len = body.len();
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}")
                        .as_bytes(),
                );
            }
        });
        (url, taken)
    }

    #[test]
    fn a_restore_that_did_not_finish_is_told_and_made_again() {
        // covers: docs/SWAPS.md (a restored wallet finds the swaps of the device it replaces): until one search
        // of its words is complete it says so, and it searches again, less and less often
        use ltr_swap::clock::ManualClock;
        let tmp = tempfile::tempdir().unwrap();
        let svc = synced_service(&tmp.path().join("w"), true);
        let (moods, clock) = (
            [Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0))],
            Arc::new(ManualClock::new(1_000)),
        );
        let servers = moods.clone().map(moody_esplora);
        let config = SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(
                servers.iter().map(|(url, _)| url.clone()).collect(),
            ),
            ..SwapConfig::none()
        };
        let host: Weak<dyn Host> = Arc::downgrade(&svc) as Weak<Service>;
        let rt = SwapRuntime::new(host, Network::Regtest, config).with_clock(clock.clone());
        assert!(svc.swaps.set(Arc::new(rt)).is_ok());
        let info =
            || methods::call(&svc, "getswapinfo", &json!([])).unwrap()["restore_note"].clone();
        // How many requests one step makes, `secs` later.
        let step = |secs| {
            let taken = || {
                servers
                    .iter()
                    .map(|(_, n)| n.load(Ordering::SeqCst))
                    .sum::<u64>()
            };
            let before = taken();
            clock.advance(secs);
            svc.swaps().unwrap().tick().unwrap();
            taken() - before
        };
        assert!(info().as_str().unwrap().contains("has not finished"));
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        assert!(step(0) > 0);
        assert_eq!(step(59), 0, "not at every step");
        assert!(step(1) > 0);
        assert!(info().as_str().unwrap().contains("has not finished"));
        // They answer; one lists something that no server has.
        moods[0].store(2, Ordering::SeqCst);
        moods[1].store(1, Ordering::SeqCst);
        assert_eq!(step(119), 0, "twice as long");
        assert!(step(1) > 0);
        let said = info().as_str().unwrap().to_owned();
        assert!(
            said.contains("no server gave") && said.contains(&servers[1].0),
            "{said}"
        );
        assert_eq!(step(239), 0);
        moods[1].store(2, Ordering::SeqCst);
        assert!(step(1) > 0);
        assert_eq!(info(), Value::Null);
        assert_eq!(step(1_000_000), 0, "done");
    }

    #[test]
    fn a_restore_says_that_the_ethereum_servers_do_not_answer() {
        // covers: docs/WALLET.md (`restoreswaps`, `getswapinfo`): what was not looked for is said, also after the
        // user's own search, which counts for the Bitcoin pairs as the wallet's would
        let tmp = tempfile::tempdir().unwrap();
        let svc = synced_service(&tmp.path().join("w"), true);
        let mood = Arc::new(AtomicU64::new(2));
        let servers = [mood.clone(), mood].map(|m| moody_esplora(m).0);
        assert!(svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(servers.to_vec()),
            ethereum: ltr_wallet_api::swap::EthereumSources {
                rpc: vec!["http://127.0.0.1:9".into(), "http://127.0.0.1:10".into()],
                deployment: Some(anvil()),
            },
            ..SwapConfig::none()
        }));
        let note = || {
            let info = methods::call(&svc, "getswapinfo", &json!([])).unwrap();
            info["restore_note"].as_str().unwrap().to_owned()
        };
        assert!(note().contains("Bitcoin swaps") && note().contains("Ethereum swaps"));
        methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
        let r = methods::call(&svc, "restoreswaps", &json!([])).unwrap();
        let said = r["note"].as_str().unwrap();
        assert!(said.contains("Ethereum servers do not answer"), "{said}");
        assert!(!note().contains("Bitcoin swaps"), "{}", note());
        assert!(note().contains("Ethereum swaps"));
        // A stored swap of a newer version is named there too.
        let w = svc.wallet().unwrap();
        guard(&w)
            .put_swap_row([9; 16], b"{\"new\":1}".to_vec())
            .unwrap();
        assert!(note().contains(&hex::encode([9; 16])), "{}", note());
        assert!(note().contains("does not know this record"));
        assert_eq!(
            methods::call(&svc, "listswaps", &json!([])).unwrap(),
            json!([])
        );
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
    fn two_addresses_of_one_server_start_no_swap() {
        // covers: docs/SWAPS.md "Chain access" (the servers must be different ones); what is open goes on
        use ltr_swap::terms::{Direction, Quote, Signed};
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(&tmp.path().join("w"));
        svc.attach_swaps(SwapConfig {
            bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![
                "http://127.0.0.1:9".into(),
                "http://localhost:9/api".into(),
            ]),
            ethereum: ltr_wallet_api::swap::EthereumSources {
                rpc: vec![
                    "http://127.0.0.1:10/a".into(),
                    "http://127.0.0.1:10/b".into(),
                ],
                ..Default::default()
            },
            ..SwapConfig::none()
        });
        methods::call(&svc, "unlock", &json!([PW, 60])).unwrap();
        for (direction, kind) in [
            ("sell_btc_for_ltr", "Bitcoin"),
            ("sell_eth_for_ltr", "Ethereum"),
        ] {
            let e = methods::call(&svc, "getswapquotes", &json!([direction, "1"])).unwrap_err();
            assert!(
                e.message.contains(&format!("the same {kind} server")),
                "{}",
                e.message
            );
        }
        let rt = svc.swaps().unwrap();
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
        let e = rt
            .start(&signed, "http://127.0.0.1:11", None, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("the same Bitcoin server"), "{e}");
        methods::call(&svc, "listswaps", &json!([])).unwrap();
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

    /// A server that answers every request with the JSON `body`.
    fn canned_server(body: String) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let _ = s.read(&mut request);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        url
    }

    /// Wait until `taken` counts a connection, then check that a call that changes a swap is answered at
    /// once.
    fn swaps_answer_while_asked(rt: &Arc<SwapRuntime>, taken: &std::sync::atomic::AtomicUsize) {
        let waited = Instant::now();
        while taken.load(Ordering::SeqCst) == 0 {
            assert!(
                waited.elapsed() < Duration::from_secs(20),
                "the Bitcoin server was never asked"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let (done, ended) = std::sync::mpsc::channel();
        let other = Arc::clone(rt);
        std::thread::spawn(move || {
            let _ = done.send(other.refund_now(&"00".repeat(16)));
        });
        let r = ended
            .recv_timeout(Duration::from_secs(10))
            .expect("the other swaps wait for the Bitcoin server");
        assert!(r.unwrap_err().message.contains("no swap with this id"));
    }

    #[test]
    fn a_silent_bitcoin_server_holds_up_no_open_swap_during_a_start_or_a_restore() {
        // covers: docs/lips/draft-swaps.md, "Chain reading" (the index of a new swap is found, and a
        // restore reads, without the lock that steps the open swaps)
        use ltr_swap::protocol::InfoResponse;
        use ltr_swap::terms::{Direction, Quote, Signed};
        let tip = ltr_swap::chain::ChainTip {
            height: 1,
            hash: [0; 32],
            time: 0,
            mtp: 0,
        };
        for restore in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (svc, _) = swap_service_over_counting_esplora(&tmp.path().join("w"), false);
            let networks = svc.swaps().unwrap().networks();
            let key = ltr_swap::keys::SwapKeys::from_seed(&[22; 64], networks)
                .unwrap()
                .maker_identity()
                .unwrap();
            let maker = canned_server(
                serde_json::to_string(&InfoResponse {
                    api_version: 1,
                    name: "m".into(),
                    identity_pk: hex::encode(key.public_key().as_bytes()),
                    networks,
                    pairs: vec![],
                    lataris_tip: tip,
                    bitcoin_tip: tip,
                    paused: false,
                })
                .unwrap(),
            );
            let (silent, taken) = silent_maker();
            let (other, _) = silent_maker();
            let host: Arc<dyn Host> = svc.clone();
            let rt = Arc::new(SwapRuntime::new(
                Arc::downgrade(&host),
                Network::Regtest,
                SwapConfig {
                    bitcoin: ltr_wallet_api::swap::BitcoinSources::Esplora(vec![silent, other]),
                    makers: vec![maker.clone()],
                    ..SwapConfig::none()
                },
            ));
            methods::call(&svc, "unlock", &json!([PW, 600])).unwrap();
            let asking = Arc::clone(&rt);
            std::thread::spawn(move || {
                if restore {
                    return asking.restore();
                }
                let quote = Quote {
                    quote_id: [1; 16],
                    networks,
                    direction: Direction::SellBtcForLtr,
                    amount_c1: 100_000,
                    amount_c2: 100_000_000,
                    expires: u64::MAX,
                    lataris_tip: tip,
                    bitcoin_tip: tip,
                };
                let genesis = *ltr_wallet::genesis_hash(Network::Regtest).as_bytes();
                let signed = Signed::sign(&key, &genesis, quote.encode()).unwrap();
                asking.start(&signed, &maker, None, None)
            });
            swaps_answer_while_asked(&rt, &taken);
        }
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
