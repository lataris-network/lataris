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
//!   (design §6).
//! - **Steps** happen in [`SwapRuntime::run`] every few seconds and at once after a change; every
//!   change to a swap holds one lock, so a user's cancel never races a step.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use ltr_crypto::mldsa::PublicKey;
use ltr_json::error::RpcError;
use ltr_primitives::{Amount, Network};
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
use ltr_swap::http::{Http, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::lataris::{LatarisChain, NodeTreeRules};
use ltr_swap::net::SwapNetworks;
use ltr_swap::protocol::{MakerApi, QuoteRequest};
use ltr_swap::record::{LockOutPoint, RawTx, State, SwapRecord};
use ltr_swap::store::{SwapStore, WalletStore};
use ltr_swap::terms::{Direction, Quote, Signed};
use ltr_swap::{Result, SwapError};
use ltr_wallet::{Wallet, WalletError, WalletKind};
use serde_json::{Value, json};

use super::config::{BitcoinSources, SwapConfig, networks_for};
use super::glue::{HostNode, WalletFunds, host, wallet_err};
use super::quotes::{self, Fees, Maker, MakerSource};
use super::revoke::Revocable;
use super::status::{ChainFacts, StatusContext, can_cancel, status_json};
use crate::host::Host;
use crate::methods::lock;

/// The wallet's swap setting holding the makers the user added.
const ADDED_MAKERS: &str = "makers";
/// The wallet's swap setting set once its swaps were looked for in its recovery words.
const RESTORE_CHECKED: &str = "restore-checked";
/// Fee target (blocks) of a Bitcoin funding, as the engine uses it.
const FUND_TARGET: u16 = 6;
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
struct Parts {
    wallet: Arc<Mutex<Wallet>>,
    store: Arc<WalletStore>,
    btc: Arc<BtcQuorum>,
    ltr: Arc<NodeLataris>,
}

/// The engine of the loaded wallet with the keys it holds now.
struct Live {
    parts: Arc<Parts>,
    engine: Arc<Engine>,
    keys: KeysHeld,
}

/// The swaps of a wallet service.
pub struct SwapRuntime {
    host: Weak<dyn Host>,
    config: SwapConfig,
    networks: SwapNetworks,
    http: Arc<dyn Http>,
    clock: Arc<dyn Clock>,
    live: Mutex<Option<Arc<Live>>>,
    /// Held by every change to a swap (a step, a start, a cancel, a restore).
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
    RpcError::new(code, e.to_string()).with_reason(e.reason())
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
        Self {
            host,
            config,
            networks: networks_for(network),
            http: UreqHttp::new(true),
            clock: Arc::new(SystemClock),
            live: Mutex::new(None),
            step_lock: Mutex::new(()),
            facts: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            identities: Mutex::new(HashMap::new()),
            wake: (Mutex::new(false), Condvar::new()),
            locks: Arc::new(AtomicU64::new(0)),
            full_engines: Mutex::new(Vec::new()),
        }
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
        !engines.is_empty()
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
        if self.networks.check_allowed().is_err() {
            return Some("main_network");
        }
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
            wallet,
            btc: Arc::new(self.quorum()?),
            ltr,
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
        if self.unavailable().is_some() {
            *guard(&self.live) = None;
            return Ok(None);
        }
        let h = host(&self.host)?;
        let Some(wallet) = h.wallet() else {
            return Ok(None);
        };
        let locked = lock(&wallet).is_locked();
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
        });
        if live.keys == KeysHeld::Full {
            guard(&self.full_engines).push(Arc::downgrade(&live.engine));
        }
        *slot = Some(live.clone());
        Ok(Some(live))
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
        self.refresh()?.ok_or_else(|| {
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
        {
            let _g = guard(&self.step_lock);
            match live.engine.step_all() {
                Ok(results) => {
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
                // Sealed records (an encrypted database locked since the start): nothing to
                // step until the first unlock.
                Err(SwapError::Locked(_)) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        self.restore_once(&live);
        let records = live.parts.store.list()?;
        let known: Vec<[u8; 16]> = guard(&self.facts).keys().copied().collect();
        for rec in records
            .iter()
            .filter(|r| !r.state.is_final() || !known.contains(&r.id))
        {
            let f = self.read_facts(&live, rec);
            guard(&self.facts).insert(rec.id, f);
        }
        Ok(())
    }

    /// Once per wallet restored from its recovery words, at its first unlock here after its first
    /// scan: look for its swaps in those words (design §4.4), so a restored wallet finds and
    /// finishes the swaps of the device it replaces without being asked. A wallet that was never
    /// restored (made here, from new words) has no swaps this device does not know, and asks no
    /// Esplora server anything until its owner opens the Swap screen or asks for the words to be
    /// searched (`restoreswaps`): the scan sends 20 seed-derived deposit scripts (security review D,
    /// L4). A failure is tried again at the next step.
    fn restore_once(&self, live: &Live) {
        if live.keys != KeysHeld::Full {
            return;
        }
        {
            let g = lock(&live.parts.wallet);
            if g.swap_setting(RESTORE_CHECKED).is_some()
                || g.restore_scanning()
                || g.pre_restore_receive_end().is_none()
                || g.synced_height().is_none()
            {
                return;
            }
        }
        let report = {
            let _g = guard(&self.step_lock);
            live.engine.restore(GAP)
        };
        match report {
            Ok(r) => {
                if !r.restored.is_empty() {
                    tracing::info!(
                        swaps = r.restored.len(),
                        "swaps restored from the recovery words"
                    );
                }
                if let Err(e) = lock(&live.parts.wallet).put_swap_setting(RESTORE_CHECKED, vec![1])
                {
                    tracing::warn!(error = %e, "swaps: could not note the restore");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "swaps: looking for swaps in the recovery words failed");
            }
        }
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
                let have = live.parts.btc.script_utxos(&script).map_or(0, |u| {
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
                    .lock_fact(&terms.btc_script_pubkey, Some(terms.amount_c2))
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
        json!({
            "available": reason.is_none(),
            "reason": reason,
            "network": self.networks.lataris.to_string(),
            "bitcoin_network": self.networks.bitcoin,
            "btc_hrp": self.networks.bitcoin.hrp(),
            "pairs": [{ "id": "btc", "asset": "BTC", "chain": "bitcoin", "available": reason.is_none() }],
            "makers": self.makers().iter().map(Maker::json).collect::<Vec<_>>(),
            "locked": locked,
            "encrypted_db": encrypted_db,
        })
    }

    /// `getswapquotes`: every maker's quote for locking `amount` (C1 units) in `direction`,
    /// best first, and the makers that gave none.
    pub fn quotes(&self, direction: Direction, amount: u64) -> Result<Value> {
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

    /// The network fees of a swap in `direction`: this wallet's lock and its claim.
    fn fees(&self, live: &Live, direction: Direction) -> Result<Fees> {
        Ok(match direction {
            Direction::SellLtrForBtc => Fees {
                pay: quotes::ltr_funding_vsize().saturating_mul(self.ltr_fee_rate()),
                get: quotes::btc_claim_fee(live.parts.btc.fee_estimate(CLAIM_TARGET)),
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
    /// deposit address in the wallet's swap account).
    pub fn start(
        &self,
        quote: &Signed,
        maker_url: &str,
        btc_address: Option<&str>,
    ) -> Result<Value> {
        let http = self.revocable();
        let live = self.live()?;
        if live.keys != KeysHeld::Full {
            return Err(SwapError::Locked(
                "unlock the wallet to start a swap".into(),
            ));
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
        let stepping = guard(&self.step_lock);
        let id = live
            .engine
            .taker_accept(&client, &pk, quote, Some(maker.url.clone()))?;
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
        let rec = live
            .parts
            .store
            .get(&id)
            .map_err(|e| rpc_err(&e))?
            .ok_or_else(|| {
                RpcError::params("no swap with this id").with_reason("swap_not_found")
            })?;
        Ok(self.status(&live, &rec))
    }

    /// `listswaps`: newest first.
    pub fn list(&self) -> Result<Value> {
        let live = self.live()?;
        let mut records = live.parts.store.list()?;
        records.sort_by_key(|r| std::cmp::Reverse(r.log.first().map_or(0, |l| l.time)));
        Ok(Value::Array(
            records.iter().map(|r| self.status(&live, r)).collect(),
        ))
    }

    /// `cancelswap`: before this wallet locks, simply drop the swap; selling LTR after its lock
    /// and before the maker's, take the LTR back early through the joint leaf (the maker
    /// co-signs).
    pub fn cancel(&self, id: &str) -> std::result::Result<Value, RpcError> {
        let id = parse_id(id)?;
        let live = self.live().map_err(|e| rpc_err(&e))?;
        let stepping = guard(&self.step_lock);
        let store = &live.parts.store;
        let mut rec = store.get(&id).map_err(|e| rpc_err(&e))?.ok_or_else(|| {
            RpcError::params("no swap with this id").with_reason("swap_not_found")
        })?;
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
        let rec = live
            .parts
            .store
            .get(&id)
            .map_err(|e| rpc_err(&e))?
            .ok_or_else(|| {
                RpcError::params("no swap with this id").with_reason("swap_not_found")
            })?;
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

    /// `restoreswaps`: rebuild every swap of this wallet from its words and the chains.
    pub fn restore(&self) -> Result<Value> {
        let live = self.live()?;
        if live.keys != KeysHeld::Full {
            return Err(SwapError::Locked(
                "unlock the wallet to look for swaps in its recovery words".into(),
            ));
        }
        let report = {
            let _g = guard(&self.step_lock);
            live.engine.restore(GAP)?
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
        Ok(json!({ "restored": report.restored.len(), "deposits": deposits }))
    }
}
