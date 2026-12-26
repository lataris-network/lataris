//! The swaps of the loaded wallet: one engine, its keys, and a loop that steps open swaps.
//!
//! - **Keys.** While the wallet is unlocked the engine has every swap key, from the wallet's seed.
//!   Once it locks, the engine keeps only the keys of the swaps still open
//!   ([`SwapKeys::retain`]: no seed, no account key), so those swaps still claim and refund while
//!   the wallet is locked (a browser session unlocks it for at most five minutes; a swap takes
//!   longer). Starting a swap, restoring from the words and any new index need an unlock. After a
//!   restart the engine has no key until the first unlock, and sends only what its records hold
//!   (the pre-signed Bitcoin refunds). A start or a quote waiting on a maker gives up at the lock
//!   ([`SwapRuntime::revoke_keys`]), so the engine holding the seed goes with it.
//! - **Records** are rows of the wallet's database ([`WalletStore`]). With an encrypted database
//!   the open swaps' records stay in memory when it seals at a lock (they hold no secret,
//!   [`WalletStore::hold_open_swaps`]), so those swaps go on; their changes reach the database at
//!   the next unlock. After a restart the records are sealed until the first unlock.
//! - **Chains.** Lataris is the wallet service's own node; Bitcoin is the configured quorum
//!   (design §6); Ethereum, for the Ethereum pairs ([`super::evm`]), the configured JSON-RPC
//!   operators and the pinned `SwapLock` deployment.
//! - **Steps** happen in [`SwapRuntime::run`] every few seconds and at once after a change; every
//!   change to a swap holds one lock, so a user's cancel never races a step.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use ltr_crypto::mldsa::PublicKey;
use ltr_json::error::RpcError;
use ltr_primitives::{Amount, Network};
use ltr_swap::allowance;
use ltr_swap::btc::esplora::Esplora;
use ltr_swap::btc::fees::FeeRate;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::rpc::BitcoindRpc;
use ltr_swap::btc::script::p2wpkh;
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::chain::ChainId;
use ltr_swap::client::MakerClient;
use ltr_swap::clock::{Clock, SystemClock};
use ltr_swap::engine::restore::GAP;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::eth::engine::EvmEngine;
use ltr_swap::eth::keys::EthKeys;
use ltr_swap::eth::store::{EvmSwapStore, EvmWalletStore};
use ltr_swap::http::{Http, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::lataris::{LatarisChain, NodeTreeRules};
use ltr_swap::net::{SwapNetworks, distinct_servers};
use ltr_swap::protocol::{MakerApi, QuoteRequest};
use ltr_swap::record::{LockOutPoint, RawTx, Role, State, SwapRecord};
use ltr_swap::store::{SwapStore, WalletStore};
use ltr_swap::terms::{Direction, Quote, Signed};
use ltr_swap::{Result, SwapError};
use ltr_wallet::{Wallet, WalletError, WalletKind};
use serde_json::{Value, json};

use super::config::{BitcoinSources, SwapConfig, evm_network_for, networks_for};
use super::evm::{EvmFacts, evm_config_unavailable, evm_deployment};
use super::glue::{HostNode, WalletFunds, host, wallet_err};
use super::quotes::{self, Fees, Maker, MakerSource};
use super::revoke::Revocable;
use super::status::{ChainFacts, StatusContext, can_cancel, status_json};
use crate::host::{Host, UnlockOrigin};
use crate::methods::lock;

/// The wallet's swap setting holding the makers the user added.
const ADDED_MAKERS: &str = "makers";
/// The wallet's swap setting set once its swaps were looked for in its recovery words.
const RESTORE_CHECKED: &str = "restore-checked";
/// The same for its Ethereum-pair swaps (looked for once the Ethereum operators answer).
const RESTORE_CHECKED_EVM: &str = "restore-checked-evm";
/// Seconds until a restore that did not end well is made again, twice as long each time, up to the second.
const RESTORE_PAUSE_SECS: (u64, u64) = (60, 6 * 3_600);
/// Seconds between attempts to reach the Ethereum operators while they do not answer.
const EVM_RETRY_SECS: u64 = 60;
/// Fee target (blocks) of a Bitcoin funding, as the engine uses it.
const FUND_TARGET: u16 = 2;
/// Fee target (blocks) of a Bitcoin claim.
const CLAIM_TARGET: u16 = 2;

/// Which keys the engine holds.
#[derive(Clone, Debug, PartialEq, Eq)]
enum KeysHeld {
    /// Every key: the wallet is unlocked.
    Full,
    /// Only those of these swap indices: the wallet is locked.
    Retained(BTreeSet<u32>),
}

/// The parts made once per loaded wallet.
pub(super) struct Parts {
    pub(super) wallet: Arc<Mutex<Wallet>>,
    pub(super) store: Arc<WalletStore>,
    pub(super) evm_store: Arc<EvmWalletStore>,
    pub(super) btc: Arc<BtcQuorum>,
    pub(super) ltr: Arc<NodeLataris>,
    /// The restores the wallet makes by itself, of the Bitcoin pairs and of the Ethereum pairs.
    own_restores: [Mutex<OwnRestore>; 2],
}

impl Parts {
    const fn own_restore(&self, evm: bool) -> &Mutex<OwnRestore> {
        let [btc, eth] = &self.own_restores;
        if evm { eth } else { btc }
    }
}

/// A restore the wallet makes by itself, since the start ([`SwapRuntime::restore_once`]).
#[derive(Default)]
struct OwnRestore {
    /// Not made before this time.
    next: u64,
    /// The last pause, seconds.
    pause: u64,
    /// What the last one left out ([`partial`]).
    left_out: Option<String>,
}

impl OwnRestore {
    /// One ended at `now` and has to be made again.
    fn again(&mut self, now: u64, left_out: Option<String>) {
        let (first, longest) = RESTORE_PAUSE_SECS;
        self.pause = self.pause.saturating_mul(2).clamp(first, longest);
        self.next = now.saturating_add(self.pause);
        self.left_out = left_out;
    }
}

/// The wallet's swap setting for the restore of its Ethereum pairs, or of the others.
const fn restore_setting(evm: bool) -> &'static str {
    if evm {
        RESTORE_CHECKED_EVM
    } else {
        RESTORE_CHECKED
    }
}

/// Whether `w` was restored from its words and that restore has yet to be done (as far as `w` shows: a
/// sealed database does not say).
fn restore_pending(w: &Wallet, evm: bool) -> bool {
    w.db_contents_in_memory()
        && (w.restore_scanning() || w.pre_restore_receive_end().is_some())
        && w.swap_setting(restore_setting(evm)).is_none()
}

/// The engine of the loaded wallet with the keys it holds now.
pub(super) struct Live {
    pub(super) parts: Arc<Parts>,
    engine: Arc<Engine>,
    keys: KeysHeld,
    /// The engine of Ethereum pairs, once the Ethereum operators answered.
    evm: Mutex<EvmSlot>,
}

impl Live {
    /// Whether every key is in memory (the wallet is unlocked).
    pub(super) fn full_keys(&self) -> bool {
        self.keys == KeysHeld::Full
    }
}

/// The engine of Ethereum pairs of a [`Live`]: built with the keys it waits with once the
/// operators answer (tried again every [`EVM_RETRY_SECS`] while they do not).
#[derive(Default)]
struct EvmSlot {
    engine: Option<Arc<EvmEngine>>,
    pending: Option<(SwapKeys, EthKeys)>,
    error: Option<String>,
    tried: u64,
}

/// The swaps of a wallet service.
pub struct SwapRuntime {
    host: Weak<dyn Host>,
    config: SwapConfig,
    networks: SwapNetworks,
    http: Arc<dyn Http>,
    clock: Arc<dyn Clock>,
    live: Mutex<Option<Arc<Live>>>,
    /// Held by every change to a swap (a step, a start, a cancel); a restore only adds records.
    step_lock: Mutex<()>,
    facts: Mutex<HashMap<[u8; 16], ChainFacts>>,
    errors: Mutex<HashMap<[u8; 16], String>>,
    /// Identity keys of makers, by URL, as their `/v1/info` showed them and checked.
    identities: Mutex<HashMap<String, PublicKey>>,
    wake: (Mutex<bool>, Condvar),
    /// Moves on at every lock: maker requests made before it give up ([`Revocable`]).
    locks: Arc<AtomicU64>,
    /// Every engine built with every key (the seed's): alive while loaded and unlocked, or while a
    /// request holds it.
    full_engines: Mutex<Vec<Weak<Engine>>>,
    /// The same for the engines of Ethereum pairs.
    full_evm: Mutex<Vec<Weak<EvmEngine>>>,
    /// What the last step read of each Ethereum-pair swap.
    evm_facts: Mutex<HashMap<[u8; 16], EvmFacts>>,
}

/// What a restore says that left out something the `chain` servers `names` listed.
fn partial(chain: &str, names: &[String]) -> String {
    format!(
        "{} listed more for this wallet's swap addresses than was read, or transactions that no \
         server gave: a swap that only it shows may be missing. Look again later, or set another \
         {chain} server",
        names.join(", ")
    )
}

/// Why a maker gave no quote: its English text, the stable reason, and the amounts a maker takes.
struct QuoteFail {
    reason: &'static str,
    message: String,
    range: Option<(u64, u64)>,
}

impl QuoteFail {
    fn new(reason: &'static str, message: &str) -> Self {
        Self {
            reason,
            message: message.to_owned(),
            range: None,
        }
    }

    /// The row of `quotes`' `errors`: the maker and why it gave no quote.
    fn json(&self, maker: &Maker) -> Value {
        let mut v = json!({ "maker": maker.json(), "error": self.message, "reason": self.reason });
        if let (Some((min, max)), Some(o)) = (self.range, v.as_object_mut()) {
            o.insert("min_units".to_owned(), json!(min));
            o.insert("max_units".to_owned(), json!(max));
        }
        v
    }
}

impl From<SwapError> for QuoteFail {
    fn from(e: SwapError) -> Self {
        Self::new(e.reason(), &e.to_string())
    }
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A swap error as a method's error.
pub fn rpc_err(e: &SwapError) -> RpcError {
    let code = match e {
        SwapError::Locked(_) => crate::methods::WALLET_UNLOCK_NEEDED,
        SwapError::Refused(_) | SwapError::Range(_) | SwapError::Decode(_) => {
            crate::methods::WALLET_ERROR
        }
        _ => ltr_json::error::MISC_ERROR,
    };
    let reason = match e {
        SwapError::Locked(t) if t.starts_with(ltr_wallet::UNLOCKED_ELSEWHERE) => {
            "unlocked_elsewhere"
        }
        _ => e.reason(),
    };
    RpcError::new(code, e.to_string()).with_reason(reason)
}

/// Raise `rec`'s version for its next store (the stores refuse a write that is not newer).
fn next_version(rec: &mut SwapRecord) -> Result<()> {
    rec.version = rec
        .version
        .checked_add(1)
        .ok_or_else(|| SwapError::overflow("version"))?;
    Ok(())
}

fn parse_id(id: &str) -> std::result::Result<[u8; 16], RpcError> {
    let mut out = [0u8; 16];
    hex::decode_to_slice(id, &mut out).map_err(|_| {
        RpcError::params("id must be a swap id (32 hex digits)").with_reason("swap_not_found")
    })?;
    Ok(out)
}

impl SwapRuntime {
    /// The swaps of the wallet service `host` on `network`.
    pub fn new(host: Weak<dyn Host>, network: Network, config: SwapConfig) -> Self {
        let http = config
            .proxy
            .map_or_else(|| UreqHttp::new(true), |p| UreqHttp::through(true, p));
        Self {
            host,
            config,
            networks: networks_for(network),
            http,
            clock: Arc::new(SystemClock),
            live: Mutex::new(None),
            step_lock: Mutex::new(()),
            facts: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            identities: Mutex::new(HashMap::new()),
            wake: (Mutex::new(false), Condvar::new()),
            locks: Arc::new(AtomicU64::new(0)),
            full_engines: Mutex::new(Vec::new()),
            full_evm: Mutex::new(Vec::new()),
            evm_facts: Mutex::new(HashMap::new()),
        }
    }

    /// With `clock` in place of the system's. For tests.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The wallet locked (or is about to): every maker request of a start or a quote under way
    /// gives up at once, and the engine holding the seed is rebuilt without it at the next step,
    /// which this wakes. Takes no lock but the wake's: callable with the wallet's held.
    pub fn revoke_keys(&self) {
        self.locks.fetch_add(1, Ordering::SeqCst);
        self.wake();
    }

    /// Whether an engine holding every swap key (from the seed) is still in memory: the loaded
    /// one while the wallet is unlocked, or one a request under way holds. For tests.
    pub fn full_keys_in_memory(&self) -> bool {
        let mut engines = guard(&self.full_engines);
        engines.retain(|e| e.strong_count() > 0);
        let mut evm = guard(&self.full_evm);
        evm.retain(|e| e.strong_count() > 0);
        !engines.is_empty() || !evm.is_empty()
    }

    /// The HTTP of a start's or a quote's maker requests: they end at the next lock. Made before
    /// the engine is taken, so a lock in between ends them too.
    fn revocable(&self) -> Arc<Revocable> {
        Revocable::new(self.http.clone(), Arc::clone(&self.locks))
    }

    /// The networks swaps run on.
    pub const fn networks(&self) -> SwapNetworks {
        self.networks
    }

    /// Why swaps cannot run here now, if they cannot.
    pub fn unavailable(&self) -> Option<&'static str> {
        if !self.config.lataris_fee_estimates {
            return Some("no_fee_estimates");
        }
        if self.config.bitcoin == BitcoinSources::None {
            return Some("no_bitcoin_sources");
        }
        let Some(w) = self.host.upgrade().and_then(|h| h.wallet()) else {
            return Some("no_wallet");
        };
        let g = lock(&w);
        if g.kind() != WalletKind::Hd {
            return Some("watch_only");
        }
        if !g.policy_tree_active() {
            return Some("not_active");
        }
        None
    }

    /// Step now rather than at the next interval (a lock, an unlock, a new swap).
    pub fn wake(&self) {
        let (m, cv) = &self.wake;
        *guard(m) = true;
        cv.notify_all();
    }

    /// Step open swaps every [`SwapConfig::step_every`] (and when woken) until `stopping`.
    pub fn run(&self, stopping: &dyn Fn() -> bool) {
        loop {
            if stopping() {
                return;
            }
            if let Err(e) = self.tick() {
                tracing::warn!(error = %e, "swaps: a step failed");
            }
            let (m, cv) = &self.wake;
            let mut woken = guard(m);
            if !*woken {
                woken = cv
                    .wait_timeout(woken, self.config.step_every)
                    .map_or_else(|e| e.into_inner().0, |r| r.0);
            }
            *woken = false;
        }
    }

    /// Refuses a new swap while two addresses of the servers it reads name one server (the open
    /// ones go on with what is configured: stopping them would cost more).
    fn independent_servers(&self, evm: bool) -> Result<()> {
        if evm {
            return distinct_servers("Ethereum", &self.config.ethereum.rpc);
        }
        match &self.config.bitcoin {
            BitcoinSources::Esplora(urls) => distinct_servers("Bitcoin", urls),
            BitcoinSources::None | BitcoinSources::Bitcoind { .. } => Ok(()),
        }
    }

    fn quorum(&self) -> Result<BtcQuorum> {
        let net = self.networks.bitcoin;
        match &self.config.bitcoin {
            BitcoinSources::None => Err(SwapError::Config("no Bitcoin source".into())),
            BitcoinSources::Esplora(urls) => BtcQuorum::new(
                urls.iter()
                    .map(|u| {
                        Arc::new(Esplora::new(u, net, self.http.clone())) as Arc<dyn BitcoinSource>
                    })
                    .collect(),
                net,
            ),
            BitcoinSources::Bitcoind { url, auth } => Ok(BtcQuorum::own_node(
                Arc::new(BitcoindRpc::new(url, auth, net, self.http.clone())),
                net,
            )),
        }
    }

    fn parts(&self, h: &Arc<dyn Host>, wallet: Arc<Mutex<Wallet>>) -> Result<Parts> {
        let birth = u64::from(lock(&wallet).birth_height());
        let activation = ltr_consensus::params(self.networks.lataris)
            .policy_tree_activation
            .map_or(0, u64::from);
        let start = birth.saturating_sub(10).max(activation);
        let funds = Arc::new(WalletFunds::new(Arc::downgrade(h), wallet.clone()));
        let ltr = Arc::new(NodeLataris::with_wallet(
            Arc::new(HostNode::new(Arc::downgrade(h))),
            self.networks.lataris,
            funds,
            start,
        ));
        let store = Arc::new(WalletStore::new(wallet.clone()));
        store.hold_open_swaps();
        Ok(Parts {
            store,
            evm_store: Arc::new(EvmWalletStore::new(wallet.clone())),
            wallet,
            btc: Arc::new(self.quorum()?),
            ltr,
            own_restores: Default::default(),
        })
    }

    fn engine(&self, parts: &Parts, keys: SwapKeys, locked: bool) -> Result<Engine> {
        let e = Engine::new(EngineParts {
            keys,
            store: parts.store.clone(),
            btc: parts.btc.clone(),
            ltr: parts.ltr.clone(),
            rules: Arc::new(NodeTreeRules),
            clock: self.clock.clone(),
        })?;
        e.set_locked(locked);
        Ok(e)
    }

    /// The indices of swaps not finished (none while the records are sealed and none were kept
    /// at the seal).
    fn open_indices(store: &WalletStore) -> BTreeSet<u32> {
        store.list().map_or_else(
            |_| BTreeSet::new(),
            |l| {
                l.into_iter()
                    .filter(|r| !r.state.is_final())
                    .map(|r| r.n)
                    .collect()
            },
        )
    }

    /// The engine for the loaded wallet with the keys its lock state allows: built for a new
    /// wallet, rebuilt when the wallet locks (keeping only open swaps' keys) or unlocks.
    fn refresh(&self) -> Result<Option<Arc<Live>>> {
        self.refresh_as(None)
    }

    /// [`Self::refresh`] for a caller who may use the keys only with an unlock of its own, `own`
    /// (a browser session; `None`: any unlock, as the owner's calls and the background steps):
    /// refused when someone else made the unlock, read under the same wallet lock that decides
    /// whether the engine gets every key (finding W-1).
    fn refresh_as(&self, own: Option<&UnlockOrigin>) -> Result<Option<Arc<Live>>> {
        if self.unavailable().is_some() {
            *guard(&self.live) = None;
            return Ok(None);
        }
        let h = host(&self.host)?;
        let Some(wallet) = h.wallet() else {
            return Ok(None);
        };
        let locked = {
            let mut g = lock(&wallet);
            if let Some(o) = own {
                g.refuse_unlocked_elsewhere(o)
                    .map_err(|e| SwapError::Locked(e.to_string()))?;
            }
            g.is_locked()
        };
        let mut slot = guard(&self.live);
        if slot
            .as_ref()
            .is_some_and(|l| !Arc::ptr_eq(&l.parts.wallet, &wallet))
        {
            *slot = None;
        }
        if let Some(l) = slot.as_ref()
            && (l.keys == KeysHeld::Full) != locked
        {
            return Ok(Some(l.clone()));
        }
        if locked && slot.as_ref().is_some_and(|l| l.keys == KeysHeld::Full) {
            // Locked since the last look (a timeout, say): requests holding the old engine end.
            self.locks.fetch_add(1, Ordering::SeqCst);
        }
        let parts = match slot.as_ref() {
            Some(l) => l.parts.clone(),
            None => Arc::new(self.parts(&h, wallet.clone())?),
        };
        let evm_keys = self.evm_keys(slot.as_ref(), &parts, &wallet, locked)?;
        let (keys, held) = if locked {
            let open = Self::open_indices(&parts.store);
            match slot.as_ref() {
                // Locked just now: keep what the open swaps need, drop the seed.
                Some(l) => {
                    let keep: Vec<u32> = match &l.keys {
                        KeysHeld::Full => open.iter().copied().collect(),
                        KeysHeld::Retained(had) => open.intersection(had).copied().collect(),
                    };
                    (
                        l.engine.keys().retain(&keep)?,
                        KeysHeld::Retained(keep.into_iter().collect()),
                    )
                }
                None => (
                    SwapKeys::without_keys(self.networks),
                    KeysHeld::Retained(BTreeSet::new()),
                ),
            }
        } else {
            let seed = lock(&wallet).swap_seed().map_err(wallet_err)?;
            (SwapKeys::from_seed(&seed, self.networks)?, KeysHeld::Full)
        };
        let live = Arc::new(Live {
            engine: Arc::new(self.engine(&parts, keys, locked)?),
            parts,
            keys: held,
            evm: Mutex::new(EvmSlot {
                pending: evm_keys,
                ..EvmSlot::default()
            }),
        });
        if live.keys == KeysHeld::Full {
            guard(&self.full_engines).push(Arc::downgrade(&live.engine));
        }
        *slot = Some(live.clone());
        Ok(Some(live))
    }

    /// The keys the engine of Ethereum pairs of a new [`Live`] waits with: every key while
    /// unlocked; locked, those of the open (or not yet swept) Ethereum-pair swaps the previous
    /// engine held. `None` when Ethereum is not configured.
    fn evm_keys(
        &self,
        prev: Option<&Arc<Live>>,
        parts: &Parts,
        wallet: &Arc<Mutex<Wallet>>,
        locked: bool,
    ) -> Result<Option<(SwapKeys, EthKeys)>> {
        if evm_config_unavailable(&self.config, evm_network_for(self.networks.lataris)).is_some() {
            return Ok(None);
        }
        if !locked {
            let seed = lock(wallet).swap_seed().map_err(wallet_err)?;
            return Ok(Some((
                SwapKeys::from_seed(&seed, self.networks)?,
                EthKeys::from_seed(&seed)?,
            )));
        }
        let prev_engine = prev.and_then(|l| guard(&l.evm).engine.clone());
        let Some(prev) = prev_engine else {
            return Ok(Some((
                SwapKeys::without_keys(self.networks),
                EthKeys::without_keys(),
            )));
        };
        let keep: Vec<u32> = parts
            .evm_store
            .list()
            .map_or_else(
                |_| Vec::new(),
                |l| {
                    l.into_iter()
                        .filter(|r| !r.state.is_final() || r.needs_settling())
                        .map(|r| r.n)
                        .collect()
                },
            )
            .into_iter()
            .filter(|n| prev.eth_keys().key(*n).is_ok())
            .collect::<BTreeSet<u32>>()
            .into_iter()
            .collect();
        Ok(Some((
            prev.keys().retain(&keep)?,
            prev.eth_keys().retain(&keep)?,
        )))
    }

    /// The engine of Ethereum pairs of `live`: built now if it waits for the operators and the
    /// last attempt is old enough. `None` while they do not answer, or Ethereum is not set up.
    pub(super) fn evm_engine(&self, live: &Live) -> Option<Arc<EvmEngine>> {
        let mut slot = guard(&live.evm);
        if let Some(e) = &slot.engine {
            return Some(e.clone());
        }
        let now = self.clock.now();
        if slot.pending.is_none()
            || (slot.tried != 0 && now.saturating_sub(slot.tried) < EVM_RETRY_SECS)
        {
            return None;
        }
        slot.tried = now;
        if let Err(e) = self.eth_quorum().and_then(|q| q.verify()) {
            slot.error = Some(e.to_string());
            return None;
        }
        let (keys, eth_keys) = slot.pending.take()?;
        match self.build_evm(live, keys, eth_keys) {
            Ok(e) => {
                let e = Arc::new(e);
                if live.keys == KeysHeld::Full {
                    guard(&self.full_evm).push(Arc::downgrade(&e));
                }
                slot.engine = Some(e.clone());
                slot.error = None;
                Some(e)
            }
            Err(err) => {
                tracing::warn!(error = %err, "swaps: the Ethereum pairs cannot run");
                slot.error = Some(err.to_string());
                None
            }
        }
    }

    /// Why the Ethereum pairs cannot run now, if they cannot.
    pub(super) fn evm_reason(&self) -> Option<&'static str> {
        if let Some(r) = self.unavailable() {
            return Some(r);
        }
        if let Some(r) =
            evm_config_unavailable(&self.config, evm_network_for(self.networks.lataris))
        {
            return Some(r);
        }
        let live = guard(&self.live).clone();
        if let Some(l) = live {
            let s = guard(&l.evm);
            if s.engine.is_none() && s.error.is_some() {
                return Some("ethereum_unreachable");
            }
        }
        None
    }

    // Small accessors for the Ethereum pairs' module.

    pub(super) const fn config(&self) -> &SwapConfig {
        &self.config
    }

    pub(super) fn http_client(&self) -> Arc<dyn Http> {
        self.http.clone()
    }

    pub(super) fn clock_arc(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    pub(super) fn now(&self) -> u64 {
        self.clock.now()
    }

    pub(super) fn revocable_http(&self) -> Arc<Revocable> {
        self.revocable()
    }

    pub(super) fn live_engine(&self) -> Result<Arc<Live>> {
        self.live()
    }

    pub(super) fn ltr_rate(&self) -> u64 {
        self.ltr_fee_rate()
    }

    pub(super) fn maker_by_url(&self, url: &str) -> Result<Maker> {
        self.maker(url)
    }

    pub(super) fn step_guard(&self) -> MutexGuard<'_, ()> {
        guard(&self.step_lock)
    }

    pub(super) fn note_error(&self, id: [u8; 16], e: String) {
        guard(&self.errors).insert(id, e);
    }

    pub(super) fn error_of(&self, id: &[u8; 16]) -> Option<String> {
        guard(&self.errors).get(id).cloned()
    }

    pub(super) fn keep_evm_facts(&self, id: [u8; 16], f: EvmFacts) {
        guard(&self.evm_facts).insert(id, f);
    }

    pub(super) fn evm_facts_of(&self, id: &[u8; 16]) -> Option<EvmFacts> {
        guard(&self.evm_facts).get(id).cloned()
    }

    /// The maker's name and where it came from, by its URL.
    pub(super) fn maker_label(&self, url: Option<&str>) -> Option<(String, String)> {
        url.map(|url| {
            self.makers()
                .into_iter()
                .find(|m| m.url == url)
                .map_or_else(
                    || (url.to_owned(), "added".to_owned()),
                    |m| {
                        let src = match m.source {
                            MakerSource::List => "list",
                            MakerSource::Added => "added",
                        };
                        (m.name, src.to_owned())
                    },
                )
        })
    }

    /// Which swaps' keys the engine holds: `None` every key (the wallet is unlocked), else the
    /// indices it kept. For diagnostics and tests.
    pub fn keys_held(&self) -> Result<Option<Vec<u32>>> {
        Ok(self.refresh()?.and_then(|l| match &l.keys {
            KeysHeld::Full => None,
            KeysHeld::Retained(s) => Some(s.iter().copied().collect()),
        }))
    }

    /// The engine, or why swaps cannot run.
    fn live(&self) -> Result<Arc<Live>> {
        self.live_as(None)
    }

    /// [`Self::live`] for `own` ([`Self::refresh_as`]).
    fn live_as(&self, own: Option<&UnlockOrigin>) -> Result<Arc<Live>> {
        self.refresh_as(own)?.ok_or_else(|| {
            SwapError::Config(format!(
                "swaps are not available here: {}",
                self.unavailable().unwrap_or("no wallet")
            ))
        })
    }

    /// Step every open swap and read what the screens show of them.
    pub fn tick(&self) -> Result<()> {
        let Some(live) = self.refresh()? else {
            return Ok(());
        };
        if !self.step_bitcoin(&live)? {
            return Ok(());
        }
        self.restore_once(&live);
        let records = live.parts.store.list()?;
        let known: Vec<[u8; 16]> = guard(&self.facts).keys().copied().collect();
        for rec in records
            .iter()
            .filter(|r| !r.state.is_final() || !known.contains(&r.id))
        {
            let f = allowance::step(&self.clock, || self.read_facts(&live, rec));
            guard(&self.facts).insert(rec.id, f);
        }
        self.tick_evm(&live);
        Ok(())
    }

    /// Step every open Bitcoin-pair swap; `false` while the records are sealed (an encrypted
    /// database locked since the start: nothing to step until the first unlock).
    fn step_bitcoin(&self, live: &Live) -> Result<bool> {
        let _g = guard(&self.step_lock);
        match live.engine.step_all() {
            Ok(results) => {
                self.note_steps(results);
                Ok(true)
            }
            Err(SwapError::Locked(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The same for the Ethereum pairs.
    fn step_ethereum(&self, evm: &EvmEngine) -> bool {
        let _g = guard(&self.step_lock);
        match evm.step_all() {
            Ok(results) => self.note_steps(results),
            Err(SwapError::Locked(_)) => return false,
            Err(e) => tracing::warn!(error = %e, "swaps: an Ethereum step failed"),
        }
        true
    }

    fn note_steps(&self, results: Vec<([u8; 16], Result<State>)>) {
        let mut errors = guard(&self.errors);
        for (id, r) in results {
            match r {
                Ok(_) => {
                    errors.remove(&id);
                }
                Err(e) => {
                    errors.insert(id, e.to_string());
                }
            }
        }
    }

    /// Between two indices of a restore the stepping thread makes itself: the open swaps are due
    /// as ever. `last` is when they were stepped.
    fn step_between(&self, last: &mut std::time::Instant) {
        if last.elapsed() < self.config.step_every {
            return;
        }
        match self.refresh() {
            Ok(Some(live)) => {
                if let Err(e) = self.step_bitcoin(&live) {
                    tracing::warn!(error = %e, "swaps: a step failed");
                }
                if let Some(evm) = self.evm_engine(&live) {
                    self.step_ethereum(&evm);
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "swaps: a step failed"),
        }
        *last = std::time::Instant::now();
    }

    /// Step the open Ethereum-pair swaps (and send on what ended ones left), restore them once
    /// for a wallet restored from its words, and read what the screens show of them.
    fn tick_evm(&self, live: &Live) {
        let Some(evm) = self.evm_engine(live) else {
            return;
        };
        if !self.step_ethereum(&evm) {
            return;
        }
        self.restore_evm_once(live, &evm);
        let Ok(records) = evm.store().list() else {
            return;
        };
        let known: Vec<[u8; 16]> = guard(&self.evm_facts).keys().copied().collect();
        for rec in records
            .iter()
            .filter(|r| !r.state.is_final() || r.needs_settling() || !known.contains(&r.id))
        {
            let f = allowance::step(&self.clock, || {
                super::evm::evm_facts(live, &evm, rec, self.clock.now())
            });
            guard(&self.evm_facts).insert(rec.id, f);
        }
    }

    /// [`Self::restore_once`] for the Ethereum pairs (its own setting: the Ethereum operators
    /// may answer later than the first scan).
    fn restore_evm_once(&self, live: &Live, evm: &EvmEngine) {
        if !self.restore_due(live, true) {
            return;
        }
        let mut last = std::time::Instant::now();
        let r = evm.restore_with(GAP, &mut || self.step_between(&mut last));
        self.restore_ended(live, true, r.map(|r| (r.restored.len(), r.incomplete)));
    }

    /// Once per wallet restored from its recovery words, at its first unlock here after its first
    /// scan: look for its swaps in those words (design §4.4), so a restored wallet finds and
    /// finishes the swaps of the device it replaces without being asked. A wallet that was never
    /// restored (made here, from new words) has no swaps this device does not know, and asks no
    /// Esplora server anything until its owner opens the Swap screen or asks for the words to be
    /// searched (`restoreswaps`): the scan sends [`GAP`] seed-derived deposit
    /// scripts or more. One that failed or had to leave something out ([`partial`]) is made again after a pause that
    /// grows ([`OwnRestore`]); until one is complete `getswapinfo` says so.
    fn restore_once(&self, live: &Live) {
        if !self.restore_due(live, false) {
            return;
        }
        let mut last = std::time::Instant::now();
        let between = &mut || self.step_between(&mut last);
        let r = live.engine.restore_with(GAP, between);
        self.restore_ended(live, false, r.map(|r| (r.restored.len(), r.incomplete)));
    }

    /// Whether the restore a wallet makes by itself is due, of its Ethereum pairs or the others.
    fn restore_due(&self, live: &Live, evm: bool) -> bool {
        if live.keys != KeysHeld::Full || guard(live.parts.own_restore(evm)).next > self.clock.now()
        {
            return false;
        }
        let g = lock(&live.parts.wallet);
        restore_pending(&g, evm) && !g.restore_scanning() && g.synced_height().is_some()
    }

    /// Notes how that restore ended: how many swaps it found, and the servers that listed more than was read.
    fn restore_ended(&self, live: &Live, evm: bool, r: Result<(usize, Vec<String>)>) {
        let left_out = match r {
            Ok((swaps, left_out)) => {
                if swaps > 0 {
                    tracing::info!(swaps, evm, "swaps restored from the recovery words");
                }
                if left_out.is_empty() {
                    Self::restore_done(live, evm);
                    return;
                }
                let note = partial(if evm { "Ethereum" } else { "Bitcoin" }, &left_out);
                tracing::warn!("swaps: {note}");
                Some(note)
            }
            Err(e) => {
                tracing::warn!(error = %e, evm, "swaps: looking for swaps in the recovery words failed");
                None
            }
        };
        guard(live.parts.own_restore(evm)).again(self.clock.now(), left_out);
    }

    /// The swaps of the wallet's words were all looked for.
    fn restore_done(live: &Live, evm: bool) {
        if let Err(e) = lock(&live.parts.wallet).put_swap_setting(restore_setting(evm), vec![1]) {
            tracing::warn!(error = %e, "swaps: could not note the restore");
        }
    }

    /// What a wallet restored from its words is told until its swaps were all looked for.
    fn restore_note(&self, wallet: &Mutex<Wallet>) -> Option<String> {
        let live = guard(&self.live).clone();
        let mut notes = Vec::new();
        for (evm, chain) in [(false, "Bitcoin"), (true, "Ethereum")] {
            let off = if evm {
                evm_config_unavailable(&self.config, evm_network_for(self.networks.lataris))
            } else {
                None
            };
            if off.is_some() || !restore_pending(&lock(wallet), evm) {
                continue;
            }
            let left_out = live
                .as_ref()
                .and_then(|l| guard(l.parts.own_restore(evm)).left_out.clone());
            notes.push(left_out.unwrap_or_else(|| {
                format!(
                    "This wallet was restored from its recovery words, and the search for its {chain} \
                     swaps has not finished: one may be missing here. It goes on by itself while the \
                     wallet is unlocked"
                )
            }));
        }
        if let Some(parts) = live.map(|l| l.parts.clone()) {
            let (btc, evm) = (parts.store.unread(), parts.evm_store.unread());
            let unread = btc.into_iter().chain(evm).flatten();
            notes.extend(unread.map(|u| u.error().to_string()));
        }
        (!notes.is_empty()).then(|| notes.join(". "))
    }

    fn confirmations(live: &Live, raw: &RawTx) -> Option<u64> {
        match raw {
            RawTx::Bitcoin { .. } => live
                .parts
                .btc
                .confirmations(&raw.txid().ok()?)
                .ok()
                .flatten(),
            RawTx::Lataris(t) => live
                .parts
                .ltr
                .confirmations(&t.txid)
                .ok()
                .flatten()
                .map(u64::from),
        }
    }

    fn outpoint_confirmations(live: &Live, o: &LockOutPoint) -> Option<u64> {
        match o {
            LockOutPoint::Bitcoin { outpoint } => {
                live.parts.btc.confirmations(&outpoint.txid).ok().flatten()
            }
            LockOutPoint::Lataris { outpoint } => live
                .parts
                .ltr
                .confirmations(&outpoint.txid)
                .ok()
                .flatten()
                .map(u64::from),
        }
    }

    /// What the chains say of `rec` now (each fact `None` when it cannot be read).
    fn read_facts(&self, live: &Live, rec: &SwapRecord) -> ChainFacts {
        let Ok(terms) = rec.terms() else {
            return ChainFacts::default();
        };
        let mtp = |c: ChainId| live.engine.view(c).ok().map(|v| (v.mtp_min, v.mtp_max));
        let own_lock = rec
            .own_lock
            .as_ref()
            .and_then(|r| Self::confirmations(live, r))
            .or_else(|| {
                rec.own_outpoint
                    .as_ref()
                    .and_then(|o| Self::outpoint_confirmations(live, o))
            });
        let deposit = (terms.direction == Direction::SellBtcForLtr && rec.state == State::Accepted)
            .then(|| {
                let key = live.engine.keys().deposit_key(rec.n).ok()?;
                let script = p2wpkh(key.public());
                let address =
                    ltr_swap::btc::address::from_script(&script, self.networks.bitcoin).ok()?;
                let since = self.networks.bitcoin_since();
                let have = live.parts.btc.script_utxos(&script, since).map_or(0, |u| {
                    u.iter().map(|x| x.value).fold(0, u64::saturating_add)
                });
                Some((address, have))
            })
            .flatten();
        let funding_fee = if terms.direction == Direction::SellBtcForLtr {
            Self::btc_funding_fee(&live.parts.btc)
        } else {
            0
        };
        let (maker_lock, maker_lock_txid) = match &rec.other_outpoint {
            Some(o) => (Self::outpoint_confirmations(live, o), None),
            None if matches!(rec.state, State::Locked) => {
                Self::find_maker_lock(live, &terms).unwrap_or((None, None))
            }
            None => (None, None),
        };
        // Every coin at the swap's deposit address (late, short, change, a refund, a claim paid
        // there): `sweepswapdeposit` moves what the swap does not need.
        let deposit_left = (rec.role == Role::Taker)
            .then(|| live.engine.deposit_holdings(rec).ok())
            .flatten()
            .map(|h| (h.address, h.total, h.sweepable, h.held));
        ChainFacts {
            own_lock,
            maker_lock,
            maker_lock_txid,
            claim: rec
                .claim
                .as_ref()
                .and_then(|r| Self::confirmations(live, r)),
            refund: rec
                .refund
                .as_ref()
                .and_then(|r| Self::confirmations(live, r)),
            mtp_c1: mtp(terms.direction.c1()),
            mtp_c2: mtp(terms.direction.c2()),
            deposit,
            funding_fee,
            deposit_left,
            read_at: self.clock.now(),
        }
    }

    /// The maker's lock as the chains show it (exact amount), before the engine records it.
    fn find_maker_lock(
        live: &Live,
        terms: &ltr_swap::terms::Terms,
    ) -> Option<(Option<u64>, Option<String>)> {
        match terms.direction.c2() {
            ChainId::Bitcoin => {
                let f = live
                    .parts
                    .btc
                    .lock_fact(
                        &terms.btc_script_pubkey,
                        Some(terms.amount_c2),
                        terms.bitcoin_since(),
                    )
                    .ok()??;
                Some((
                    Some(f.confirmations),
                    Some(ltr_swap::btc::tx::txid_to_hex(&f.outpoint.txid)),
                ))
            }
            ChainId::Lataris => {
                let o = live
                    .parts
                    .ltr
                    .find_tree_outputs(&terms.lataris_root)
                    .ok()?
                    .into_iter()
                    .filter(|o| o.value == terms.amount_c2)
                    .max_by_key(|o| o.confirmations)?;
                Some((
                    Some(u64::from(o.confirmations)),
                    Some(
                        ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes(o.outpoint.txid))
                            .to_string(),
                    ),
                ))
            }
            // A Bitcoin pair's terms never name Ethereum.
            ChainId::Ethereum => None,
        }
    }

    /// The fee to allow for when funding from a deposit: twice the estimate, for a rise.
    fn btc_funding_fee(btc: &BtcQuorum) -> u64 {
        btc.fee_estimate(FUND_TARGET)
            .max(FeeRate::MIN_RELAY)
            .scaled(2, 1)
            .and_then(|r| r.fee_for(quotes::BTC_FUNDING_VSIZE))
            .unwrap_or(0)
    }

    // ------------------------------------------------------------------------------------------
    // Makers
    // ------------------------------------------------------------------------------------------

    fn added_makers(&self) -> Vec<Maker> {
        let Some(w) = self.host.upgrade().and_then(|h| h.wallet()) else {
            return Vec::new();
        };
        let bytes = lock(&w).swap_setting(ADDED_MAKERS);
        quotes::parse_added(bytes.as_deref())
    }

    /// Every maker: the release's list, those given to the service, those the user added.
    pub fn makers(&self) -> Vec<Maker> {
        let mut all: Vec<Maker> =
            ltr_swap::makerlist::builtin(self.networks.lataris, self.clock.now()).map_or_else(
                |_| Vec::new(),
                |l| {
                    l.makers
                        .into_iter()
                        .map(|m| Maker {
                            name: m.name,
                            url: m.url,
                            source: MakerSource::List,
                            key_hash: Some(m.key_hash),
                        })
                        .collect()
                },
            );
        for url in &self.config.makers {
            if let Ok(url) = quotes::check_url(url) {
                all.push(Maker {
                    name: url.clone(),
                    url,
                    source: MakerSource::Added,
                    key_hash: None,
                });
            }
        }
        all.extend(self.added_makers());
        let mut seen = BTreeSet::new();
        all.retain(|m| seen.insert(m.url.clone()));
        all
    }

    fn maker(&self, url: &str) -> Result<Maker> {
        let url = quotes::check_url(url).map_err(SwapError::Refused)?;
        self.makers()
            .into_iter()
            .find(|m| m.url == url)
            .ok_or_else(|| {
                SwapError::Refused("this wallet does not know that maker: add it first".into())
            })
    }

    /// The maker at `url`'s info and identity key (asked over `http`), checked against what the
    /// wallet knows.
    fn identity(
        &self,
        maker: &Maker,
        http: Arc<dyn Http>,
    ) -> Result<(ltr_swap::protocol::InfoResponse, PublicKey)> {
        let client = MakerClient::new(&maker.url, http);
        let info = client.info()?;
        if info.networks != self.networks {
            return Err(SwapError::Refused(format!(
                "maker {}: on other networks",
                maker.url
            )));
        }
        let pk = quotes::identity_of(maker, &info)
            .map_err(|e| SwapError::Refused(format!("maker {}: {e}", maker.url)))?;
        guard(&self.identities).insert(maker.url.clone(), pk.clone());
        Ok((info, pk))
    }

    /// Add the maker at `url` (named `name`, or as it names itself), pinned to the identity key
    /// it shows now.
    pub fn add_maker(&self, url: &str, name: Option<&str>) -> Result<Value> {
        let url = quotes::check_url(url).map_err(SwapError::Refused)?;
        let probe = Maker {
            name: String::new(),
            url: url.clone(),
            source: MakerSource::Added,
            key_hash: None,
        };
        let (info, pk) = self.identity(&probe, self.http.clone())?;
        let maker = Maker {
            name: name
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map_or_else(|| info.name.clone(), str::to_owned),
            url,
            source: MakerSource::Added,
            key_hash: Some(hex::encode(ltr_swap::terms::key_hash(&pk))),
        };
        let mut added = self.added_makers();
        added.retain(|m| m.url != maker.url);
        added.push(maker.clone());
        self.save_added(&added)?;
        Ok(maker.json())
    }

    /// Forget a maker the user added.
    pub fn remove_maker(&self, url: &str) -> Result<()> {
        let url = quotes::check_url(url).map_err(SwapError::Refused)?;
        let mut added = self.added_makers();
        let before = added.len();
        added.retain(|m| m.url != url);
        if added.len() == before {
            return Err(SwapError::Refused("not a maker you added".into()));
        }
        self.save_added(&added)
    }

    fn save_added(&self, added: &[Maker]) -> Result<()> {
        let w = host(&self.host)?
            .wallet()
            .ok_or_else(|| SwapError::Config("no wallet".into()))?;
        let bytes = serde_json::to_vec(added).map_err(|e| SwapError::Store(e.to_string()))?;
        lock(&w)
            .put_swap_setting(ADDED_MAKERS, bytes)
            .map_err(|e| match e {
                WalletError::DbLocked => SwapError::Locked(e.to_string()),
                other => SwapError::Store(other.to_string()),
            })
    }

    // ------------------------------------------------------------------------------------------
    // What the methods do
    // ------------------------------------------------------------------------------------------

    /// `getswapinfo`.
    pub fn info(&self) -> Value {
        let reason = self.unavailable();
        let wallet = self.host.upgrade().and_then(|h| h.wallet());
        let (locked, encrypted_db) = wallet.as_ref().map_or((true, false), |w| {
            let mut g = lock(w);
            (g.is_locked(), g.db_encrypted())
        });
        let evm_reason = self.evm_reason();
        let usdc = evm_deployment(&self.config, evm_network_for(self.networks.lataris))
            .is_some_and(|(d, _)| d.token(ltr_swap::eth::Asset::Usdc).is_ok());
        let usdc_reason = evm_reason.or((!usdc).then_some("no_ethereum_deployment"));
        let restore_note = wallet
            .filter(|_| reason.is_none())
            .and_then(|w| self.restore_note(&w));
        // New swaps are closed on main ([`ltr_swap::engine::check_main_open`]): each pair says so
        // with the existing reason; open swaps, restores and sweeps go on.
        let closed = ltr_swap::engine::check_main_open(self.networks.lataris)
            .is_err()
            .then_some("not_active");
        let (btc_reason, evm_reason, usdc_reason) = (
            reason.or(closed),
            evm_reason.or(closed),
            usdc_reason.or(closed),
        );
        json!({
            "available": reason.is_none(),
            "reason": reason,
            "network": self.networks.lataris.to_string(),
            "bitcoin_network": self.networks.bitcoin,
            "btc_hrp": self.networks.bitcoin.hrp(),
            "ethereum_network": evm_network_for(self.networks.lataris),
            "pairs": [
                { "id": "btc", "asset": "BTC", "chain": "bitcoin", "available": btc_reason.is_none(), "reason": btc_reason },
                { "id": "eth", "asset": "ETH", "chain": "ethereum", "available": evm_reason.is_none(), "reason": evm_reason },
                { "id": "usdc", "asset": "USDC", "chain": "ethereum", "available": usdc_reason.is_none(), "reason": usdc_reason },
            ],
            "makers": self.makers().iter().map(Maker::json).collect::<Vec<_>>(),
            "locked": locked,
            "encrypted_db": encrypted_db,
            "restore_note": restore_note,
        })
    }

    /// `getswapquotes`: every maker's quote for locking `amount` (C1 units) in `direction`,
    /// best first, and the makers that gave none.
    pub fn quotes(&self, direction: Direction, amount: u64) -> Result<Value> {
        ltr_swap::engine::check_bitcoin_open(self.networks)?;
        self.independent_servers(false)?;
        let http = self.revocable();
        let live = self.live()?;
        let fees = self.fees(&live, direction)?;
        let genesis = live.engine.genesis();
        // The makers are asked without the engine: a slow one keeps no key in memory.
        drop(live);
        let makers = self.makers();
        let now = self.clock.now();
        let results: Vec<(Maker, std::result::Result<Value, QuoteFail>)> =
            std::thread::scope(|s| {
                let handles: Vec<_> = makers
                    .iter()
                    .map(|m| {
                        let http = Arc::clone(&http);
                        s.spawn(move || {
                            let r = (|| {
                                let (info, pk) =
                                    self.identity(m, http.clone()).map_err(QuoteFail::from)?;
                                if info.paused {
                                    return Err(QuoteFail::new("swap_maker_paused", "paused"));
                                }
                                let pair = info
                                    .pairs
                                    .iter()
                                    .find(|p| p.direction == direction)
                                    .ok_or_else(|| {
                                        QuoteFail::new(
                                            "swap_pair_not_traded",
                                            "does not trade this way",
                                        )
                                    })?;
                                if amount < pair.min_c1 || amount > pair.max_c1 {
                                    return Err(QuoteFail {
                                        reason: "swap_amount_range",
                                        message: format!(
                                            "takes from {} to {}",
                                            Amount::from_units(pair.min_c1),
                                            Amount::from_units(pair.max_c1)
                                        ),
                                        range: Some((pair.min_c1, pair.max_c1)),
                                    });
                                }
                                let client = MakerClient::new(&m.url, http);
                                let signed = client
                                    .quote(&QuoteRequest {
                                        direction,
                                        amount_c1: amount,
                                    })
                                    .map_err(QuoteFail::from)?;
                                if !signed.verify(&pk, &genesis) {
                                    return Err(QuoteFail::new(
                                        "swap_not_signed",
                                        "the quote is not signed by this maker",
                                    ));
                                }
                                let q = Quote::decode(&signed.bytes).map_err(QuoteFail::from)?;
                                if q.direction != direction
                                    || q.amount_c1 != amount
                                    || q.networks != self.networks
                                {
                                    return Err(QuoteFail::new(
                                        "swap_quote_mismatch",
                                        "the quote is not the one asked for",
                                    ));
                                }
                                quotes::quote_row(
                                    m,
                                    &signed,
                                    &q,
                                    fees,
                                    (pair.min_c1, pair.max_c1),
                                    now,
                                )
                                .ok_or_else(|| {
                                    QuoteFail::new(
                                        "swap_fees_exceed",
                                        "the network fees are more than the swap",
                                    )
                                })
                            })();
                            (m.clone(), r)
                        })
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        for (m, r) in results {
            match r {
                Ok(v) => rows.push(v),
                Err(e) => errors.push(e.json(&m)),
            }
        }
        quotes::rank(&mut rows);
        let mut v = json!({ "direction": direction, "quotes": rows, "errors": errors });
        ltr_json::json::put_amount(&mut v, "amount", Amount::from_units(amount));
        Ok(v)
    }

    /// `getswapquotes` of an Ethereum pair: `amount` in C1's base units.
    pub fn quotes_evm(&self, pair: ltr_swap::eth::terms::EvmPair, amount: u128) -> Result<Value> {
        ltr_swap::engine::check_main_open(self.networks.lataris)?;
        self.independent_servers(true)?;
        self.evm_quotes(pair, amount)
    }

    /// The network fees of a swap in `direction`: this wallet's lock and its claim.
    fn fees(&self, live: &Live, direction: Direction) -> Result<Fees> {
        Ok(match direction {
            Direction::SellLtrForBtc => Fees {
                pay: quotes::ltr_funding_vsize().saturating_mul(self.ltr_fee_rate()),
                // The rate the engine's claim pays (`deadline_fee_estimate`).
                get: quotes::btc_claim_fee(live.parts.btc.deadline_fee_estimate(CLAIM_TARGET)),
            },
            Direction::SellBtcForLtr => Fees {
                pay: live
                    .parts
                    .btc
                    .fee_estimate(FUND_TARGET)
                    .max(FeeRate::MIN_RELAY)
                    .fee_for(quotes::BTC_FUNDING_VSIZE)
                    .unwrap_or(0),
                get: live
                    .parts
                    .ltr
                    .leaf_spend_fee(quotes::LTR_CLAIM_LEAF_LEN, 1)?,
            },
        })
    }

    fn ltr_fee_rate(&self) -> u64 {
        self.host
            .upgrade()
            .and_then(|h| h.node().fee_rate(crate::node::DEFAULT_CONF_TARGET))
            .unwrap_or(1)
            .max(1)
    }

    /// `startswap`: accept `quote` from the maker at `maker_url`, store the swap and fund it at
    /// once. Selling LTR, `btc_address` is where the claimed BTC goes (else the swap's own
    /// deposit address in the wallet's swap account). An Ethereum-pair quote needs
    /// `eth_address`, where what the swap address receives is sent on.
    pub fn start(
        &self,
        quote: &Signed,
        maker_url: &str,
        btc_address: Option<&str>,
        eth_address: Option<&str>,
    ) -> Result<Value> {
        self.start_as(quote, maker_url, btc_address, eth_address, None)
    }

    /// [`Self::start`] for a caller who may use the keys only with an unlock of its own, `own`
    /// ([`Self::refresh_as`]).
    pub fn start_as(
        &self,
        quote: &Signed,
        maker_url: &str,
        btc_address: Option<&str>,
        eth_address: Option<&str>,
        own: Option<&UnlockOrigin>,
    ) -> Result<Value> {
        let http = self.revocable();
        let live = self.live_as(own)?;
        if live.keys != KeysHeld::Full {
            return Err(SwapError::Locked(
                "unlock the wallet to start a swap".into(),
            ));
        }
        let evm = ltr_swap::eth::terms::EvmQuote::decode(&quote.bytes).is_ok();
        self.independent_servers(evm)?;
        if evm {
            drop(live);
            return self.evm_start(quote, maker_url, eth_address);
        }
        let q = Quote::decode(&quote.bytes)?;
        let payout = match (
            q.direction,
            btc_address.map(str::trim).filter(|a| !a.is_empty()),
        ) {
            (Direction::SellLtrForBtc, Some(a)) => Some(
                ltr_swap::btc::address::to_script(a, self.networks.bitcoin).map_err(|_| {
                    SwapError::Refused(format!(
                        "{a} is not a Bitcoin address of this network ({}…)",
                        self.networks.bitcoin.hrp()
                    ))
                })?,
            ),
            (Direction::SellBtcForLtr, Some(_)) => {
                return Err(SwapError::Refused(
                    "buying LTR, the LTR come to this wallet: give no Bitcoin address".into(),
                ));
            }
            (_, None) => None,
        };
        let maker = self.maker(maker_url)?;
        // Bound first: the guard must not live into `identity`, which takes it again.
        let cached = guard(&self.identities).get(&maker.url).cloned();
        let pk = match cached {
            Some(pk) if maker.is_identity(&pk) => pk,
            _ => self.identity(&maker, http.clone())?.1,
        };
        let client = MakerClient::new(&maker.url, http.clone());
        // The index first: finding one asks the chains, and the open swaps are due meanwhile.
        let index = live.engine.taker_index(&pk, quote)?;
        let stepping = guard(&self.step_lock);
        let url = Some(maker.url.clone());
        let id = live
            .engine
            .taker_accept_at(index, &client, &pk, quote, url)?;
        if let Some(script) = payout {
            let store = &live.parts.store;
            let mut rec = store
                .get(&id)?
                .ok_or_else(|| SwapError::Store("the swap just stored is gone".into()))?;
            rec.payout.btc_script = script;
            rec.note(self.clock.now(), "the claim pays the Bitcoin address given");
            next_version(&mut rec)?;
            store.put(&rec)?;
        }
        // Fund at once (I1 holds now; it may not in a minute).
        let state = match live.engine.step(&id) {
            Ok(s) => s,
            Err(e) => {
                guard(&self.errors).insert(id, e.to_string());
                State::Accepted
            }
        };
        if let Ok(Some(rec)) = live.parts.store.get(&id) {
            let f = self.read_facts(&live, &rec);
            guard(&self.facts).insert(id, f);
        }
        drop(stepping);
        self.wake();
        Ok(json!({ "id": hex::encode(id), "state": state }))
    }

    fn context(&self, live: &Live, rec: &SwapRecord) -> StatusContext {
        let maker = rec.maker_url.as_ref().map(|url| {
            self.makers()
                .into_iter()
                .find(|m| &m.url == url)
                .map_or_else(
                    || (url.clone(), "added".to_owned()),
                    |m| {
                        let src = match m.source {
                            MakerSource::List => "list",
                            MakerSource::Added => "added",
                        };
                        (m.name, src.to_owned())
                    },
                )
        });
        StatusContext {
            now: self.clock.now(),
            networks: Some(self.networks),
            maker,
            keys_in_memory: live.engine.keys().htlc_key(rec.n).is_ok(),
            step_error: guard(&self.errors).get(&rec.id).cloned(),
            btc_payout: ltr_swap::btc::address::from_script(
                &rec.payout.btc_script,
                self.networks.bitcoin,
            )
            .ok(),
        }
    }

    fn status(&self, live: &Live, rec: &SwapRecord) -> Value {
        let facts = guard(&self.facts).get(&rec.id).cloned();
        let facts = facts.unwrap_or_else(|| {
            let f = self.read_facts(live, rec);
            guard(&self.facts).insert(rec.id, f.clone());
            f
        });
        status_json(rec, &facts, &self.context(live, rec))
    }

    /// `getswap`.
    pub fn swap(&self, id: &str) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live().map_err(|e| rpc_err(&e))?;
        if let Some(rec) = live.parts.store.get(&id).map_err(|e| rpc_err(&e))? {
            return Ok(self.status(&live, &rec));
        }
        if let Some(evm) = self.evm_engine(&live)
            && let Some(rec) = evm.store().get(&id).map_err(|e| rpc_err(&e))?
        {
            return Ok(self.evm_status(&live, &evm, &rec));
        }
        Err(RpcError::params("no swap with this id").with_reason("swap_not_found"))
    }

    /// `listswaps`: newest first.
    pub fn list(&self) -> Result<Value> {
        let live = self.live()?;
        let mut rows: Vec<(u64, Value)> = live
            .parts
            .store
            .list()?
            .iter()
            .map(|r| (r.log.first().map_or(0, |l| l.time), self.status(&live, r)))
            .collect();
        if let Some(evm) = self.evm_engine(&live) {
            for r in evm.store().list()? {
                rows.push((
                    r.log.first().map_or(0, |l| l.time),
                    self.evm_status(&live, &evm, &r),
                ));
            }
        }
        rows.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        Ok(Value::Array(rows.into_iter().map(|(_, v)| v).collect()))
    }

    /// `cancelswap`: before this wallet locks, simply drop the swap; selling LTR after its lock
    /// and before the maker's, take the LTR back early through the joint leaf (the maker
    /// co-signs).
    pub fn cancel(&self, id: &str) -> std::result::Result<Value, RpcError> {
        self.cancel_as(id, None)
    }

    /// [`Self::cancel`] for `own` ([`Self::refresh_as`]).
    pub fn cancel_as(
        &self,
        id: &str,
        own: Option<&UnlockOrigin>,
    ) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live_as(own).map_err(|e| rpc_err(&e))?;
        let stepping = guard(&self.step_lock);
        let store = &live.parts.store;
        let found = store.get(&id).map_err(|e| rpc_err(&e))?;
        let Some(mut rec) = found else {
            let evm = self.evm_engine(&live);
            let rec = match &evm {
                Some(e) => e.store().get(&id).map_err(|e| rpc_err(&e))?,
                None => None,
            };
            let (Some(evm), Some(rec)) = (evm, rec) else {
                return Err(RpcError::params("no swap with this id").with_reason("swap_not_found"));
            };
            let r = self.evm_cancel(&evm, rec)?;
            guard(&self.evm_facts).remove(&id);
            drop(stepping);
            self.wake();
            return Ok(r);
        };
        let terms = rec.terms().map_err(|e| rpc_err(&e))?;
        // Read now, not from the last step: BTC may have reached the deposit address meanwhile.
        let deposit = self.read_facts(&live, &rec).deposit.map_or(0, |(_, v)| v);
        if !can_cancel(&rec, &terms, deposit) {
            return Err(rpc_err(&SwapError::Refused(
                "this swap can no longer be called off: it finishes or refunds by itself".into(),
            )));
        }
        let state = if rec.state == State::Accepted {
            rec.state = State::Abandoned;
            rec.note(
                self.clock.now(),
                "Abandoned: cancelled before anything was locked",
            );
            // A compare and swap: a step that moved the swap on meanwhile wins, and this fails.
            next_version(&mut rec).map_err(|e| rpc_err(&e))?;
            store.put(&rec).map_err(|e| rpc_err(&e))?;
            State::Abandoned
        } else {
            let url = rec.maker_url.clone().unwrap_or_default();
            let client = MakerClient::new(&url, self.http.clone());
            live.engine
                .taker_abort(&id, &client)
                .map_err(|e| rpc_err(&e))?
        };
        guard(&self.facts).remove(&id);
        drop(stepping);
        self.wake();
        Ok(json!({ "state": state }))
    }

    /// `refundswap`: send the refund now, once it is open.
    pub fn refund_now(&self, id: &str) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live().map_err(|e| rpc_err(&e))?;
        let _g = guard(&self.step_lock);
        let found = live.parts.store.get(&id).map_err(|e| rpc_err(&e))?;
        let Some(rec) = found else {
            let evm = self.evm_engine(&live);
            let rec = match &evm {
                Some(e) => e.store().get(&id).map_err(|e| rpc_err(&e))?,
                None => None,
            };
            let (Some(evm), Some(rec)) = (evm, rec) else {
                return Err(RpcError::params("no swap with this id").with_reason("swap_not_found"));
            };
            let r = Self::evm_refund_now(&evm, &rec)?;
            self.read_evm_facts(&live, &evm, &id);
            return Ok(r);
        };
        let terms = rec.terms().map_err(|e| rpc_err(&e))?;
        let view = live
            .engine
            .view(terms.direction.c1())
            .map_err(|e| rpc_err(&e))?;
        if !matches!(rec.state, State::Locked | State::RefundPending) {
            return Err(rpc_err(&SwapError::Refused(format!(
                "nothing to refund: the swap is {:?}",
                rec.state
            ))));
        }
        if !ltr_swap::timeouts::refund_open(terms.t1, &view) {
            let left = terms.t1.saturating_sub(view.mtp_min);
            return Err(rpc_err(&SwapError::Refused(format!(
                "the refund opens in about {} minutes of the chain's time",
                left.div_ceil(60)
            ))));
        }
        let state = live.engine.step(&id).map_err(|e| rpc_err(&e))?;
        if let Ok(Some(rec)) = live.parts.store.get(&id) {
            let f = self.read_facts(&live, &rec);
            guard(&self.facts).insert(id, f);
        }
        Ok(json!({ "state": state }))
    }

    /// `confirmswap`: the user says the amount a swap rebuilt from the words found in the maker's
    /// lock (`getswap`'s `get`) is the one agreed on; the next step claims it. Needs the wallet
    /// unlocked (by `own`, for a browser session), since the claim reveals `x`.
    pub fn confirm_as(
        &self,
        id: &str,
        amount: &str,
        own: Option<&UnlockOrigin>,
    ) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live_as(own).map_err(|e| rpc_err(&e))?;
        if live.keys != KeysHeld::Full {
            return Err(rpc_err(&SwapError::Locked(
                "unlock the wallet to confirm a swap's amount".into(),
            )));
        }
        let stepping = guard(&self.step_lock);
        let known = live.parts.store.get(&id).map_err(|e| rpc_err(&e))?;
        if known.is_some() {
            let units = super::evm::parse_decimal(amount, 8)
                .and_then(|a| u64::try_from(a).ok())
                .ok_or_else(|| {
                    RpcError::params("amount must be the swap's get, as decimal text")
                })?;
            live.engine
                .confirm_restored(&id, units)
                .map_err(|e| rpc_err(&e))?;
        } else if let Some(evm) = self.evm_engine(&live) {
            Self::evm_confirm(&evm, &id, amount)?;
        } else {
            return Err(RpcError::params("no swap with this id").with_reason("swap_not_found"));
        }
        drop(stepping);
        self.wake();
        Ok(json!({ "confirmed": amount }))
    }

    /// `sweepswapdeposit`: move what swap `id`'s Bitcoin deposit address holds and the swap does
    /// not need to `btc_address` (an address of this network), at `fee_rate` (sat/vB; default the
    /// sources' estimate for 6 blocks). Needs the wallet unlocked (by `own`, for a browser
    /// session: finding W-1); stored before it is sent, and sent again rather than built anew.
    pub fn sweep_deposit_as(
        &self,
        id: &str,
        btc_address: &str,
        fee_rate: Option<FeeRate>,
        own: Option<&UnlockOrigin>,
    ) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live_as(own).map_err(|e| rpc_err(&e))?;
        if live.keys != KeysHeld::Full {
            return Err(rpc_err(&SwapError::Locked(
                "unlock the wallet to move a swap's deposit".into(),
            )));
        }
        let _g = guard(&self.step_lock);
        let Some(rec) = live.parts.store.get(&id).map_err(|e| rpc_err(&e))? else {
            let evm = self.evm_engine(&live);
            if let Some(e) = evm
                && e.store().get(&id).map_err(|e| rpc_err(&e))?.is_some()
            {
                return Err(rpc_err(&SwapError::Refused(
                    "an Ethereum-pair swap sends what its address holds on by itself".into(),
                )));
            }
            return Err(RpcError::params("no swap with this id").with_reason("swap_not_found"));
        };
        let s = live
            .engine
            .sweep_deposit(&id, btc_address, fee_rate)
            .map_err(|e| rpc_err(&e))?;
        if let Ok(Some(rec)) = live.parts.store.get(&rec.id) {
            let f = self.read_facts(&live, &rec);
            guard(&self.facts).insert(id, f);
        }
        let mut v = json!({
            "txid": s.txid,
            "sent": s.not_sent.is_none(),
            "again": s.again,
            "not_sent": s.not_sent,
        });
        ltr_json::json::put_amount(&mut v, "amount", Amount::from_units(s.amount));
        ltr_json::json::put_amount(&mut v, "fee", Amount::from_units(s.fee));
        Ok(v)
    }

    /// `withdrawswap`: withdraw now what the contract owes an ended Ethereum-pair swap (a payment
    /// that failed and was credited); the service also does it by itself.
    pub fn withdraw_now(&self, id: &str) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live().map_err(|e| rpc_err(&e))?;
        let _g = guard(&self.step_lock);
        let evm = self.evm_engine(&live);
        let rec = match &evm {
            Some(e) => e.store().get(&id).map_err(|e| rpc_err(&e))?,
            None => None,
        };
        let (Some(evm), Some(rec)) = (evm, rec) else {
            return Err(RpcError::params("no Ethereum-pair swap with this id")
                .with_reason("swap_not_found"));
        };
        let r = Self::evm_withdraw_now(&evm, &rec)?;
        self.read_evm_facts(&live, &evm, &id);
        Ok(r)
    }

    /// `restoreswaps`: rebuild every swap of this wallet from its words and the chains.
    pub fn restore(&self) -> Result<Value> {
        self.restore_as(None)
    }

    /// [`Self::restore`] for `own` ([`Self::refresh_as`]).
    pub fn restore_as(&self, own: Option<&UnlockOrigin>) -> Result<Value> {
        let live = self.live_as(own)?;
        if live.keys != KeysHeld::Full {
            return Err(SwapError::Locked(
                "unlock the wallet to look for swaps in its recovery words".into(),
            ));
        }
        // Not under `step_lock`: this asks for minutes, and the engines store a restored swap only
        // where there is no record of it.
        let report = live.engine.restore(GAP)?;
        // As good as the one the wallet makes by itself, if that would be due but for its pause.
        let scanned = {
            let g = lock(&live.parts.wallet);
            !g.restore_scanning() && g.synced_height().is_some()
        };
        if scanned && report.incomplete.is_empty() {
            Self::restore_done(&live, false);
        }
        let mut notes = Vec::new();
        if !report.incomplete.is_empty() {
            notes.push(partial("Bitcoin", &report.incomplete));
        }
        let evm_restored = if let Some(evm) = self.evm_engine(&live) {
            let r = evm.restore(GAP)?;
            if scanned && r.incomplete.is_empty() {
                Self::restore_done(&live, true);
            }
            if !r.incomplete.is_empty() {
                notes.push(partial("Ethereum", &r.incomplete));
            }
            r.restored.len()
        } else {
            if self.evm_reason() == Some("ethereum_unreachable") {
                notes.push("The Ethereum servers do not answer: swaps with ETH or tokens were not looked for".into());
            }
            0
        };
        self.wake();
        let deposits: Vec<Value> = report
            .deposits
            .iter()
            .map(|d| {
                let mut v = json!({ "address": d.address, "attached": d.attached });
                ltr_json::json::put_amount(&mut v, "value", Amount::from_units(d.value));
                v
            })
            .collect();
        let mut out = json!({
            "restored": report.restored.len().saturating_add(evm_restored),
            "deposits": deposits,
        });
        if !notes.is_empty()
            && let Some(o) = out.as_object_mut()
        {
            o.insert("note".into(), notes.join(". ").into());
        }
        Ok(out)
    }
}
