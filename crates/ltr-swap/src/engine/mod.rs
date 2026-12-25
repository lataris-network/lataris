//! The swap engine: one state machine for both roles, driven by [`Engine::step`].
//!
//! Every step reads the chains, decides, and if it builds a transaction it stores the record with
//! the raw transaction **before** broadcasting it; on restart the same transaction is sent again,
//! never a different one. Secrets are derived from the words each time and never stored.
//!
//! - Taker: accept terms → fund C1 (I1) → wait for the maker's lock (K confirmations, exact
//!   match) → claim C2 revealing `x` (I3) → done; or refund C1 at T1 (never revealing).
//! - Maker: sign terms → wait for the taker's lock (K confirmations, exact match) → lock C2 (I2)
//!   → read `x` (mempool or chain) → claim C1 at once (I4) → done; or refund C2 at T2.
//! - The refund watchdog (both roles, [`watchdog`]) broadcasts the refund once the chain's own
//!   MTP passes T, then bumps it (RBF, then CPFP) while it stays unconfirmed.
//!
//! **One swap, one writer.** [`Engine::step`], the maker's abort co-signature and the taker's
//! abort each hold the swap's own lock from reading its record to storing it, and every store
//! is a compare and swap on [`SwapRecord::version`]: a step that read an older record can never
//! overwrite a newer one (an abort the maker co-signed), and as the record is stored before any
//! transaction leaves, nothing is sent from a stale view.

pub mod maker;
pub mod restore;
pub mod sweep;
pub mod taker;
pub mod watchdog;
pub mod watching;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

/// What a swap's lock guards: nothing but the right to read, decide and store its record.
type SwapLock = Arc<Mutex<()>>;

use ltr_crypto::hash::{Hash256, sha256};

use crate::btc::build::{HtlcSpend, claim_vsize};
use crate::btc::fees::FeeRate;
use crate::btc::quorum::BtcQuorum;
use crate::btc::tx::Tx;
use crate::chain::{ChainId, TipView, agree_tips};
use crate::clock::Clock;
use crate::error::{Result, SwapError};
use crate::keys::SwapKeys;
use crate::lataris::bump::{Ctx, LtrTxKind, Outcome};
use crate::lataris::{
    BuiltLeaf, LatarisChain, LeafSpec, LeafSpendPlan, LtrOutPoint, TreeRules, sign_tree,
};
use crate::net::SwapNetworks;
use crate::record::{LockOutPoint, RawTx, Role, State, SwapRecord};
use crate::store::SwapStore;
use crate::terms::Terms;
use crate::timeouts::{Schedule, Views, freshness};

/// Seconds a quote is valid.
pub const QUOTE_TTL: u64 = 60;
/// The taker funds within this many seconds of acceptance on the test networks; main's time
/// depends on the pair ([`crate::timeouts::schedule`]).
pub const FUND_BY_SECS: u64 = crate::timeouts::BASE_FUND_BY;
/// The maker locks within this many seconds of acceptance on the test networks (as
/// [`FUND_BY_SECS`]).
pub const LOCK_BY_SECS: u64 = crate::timeouts::BASE_LOCK_BY;
/// Refuse a new swap on Lataris's main network, before a quote, an acceptance or a funding:
/// swaps there stay closed until what docs/lips/draft-swaps.md ("Security considerations",
/// "Before swaps open on main") requires holds. Restores, claims, refunds and sweeps of existing
/// swaps go on.
pub fn check_main_open(lataris: ltr_primitives::Network) -> Result<()> {
    if lataris == ltr_primitives::Network::Main {
        return Err(SwapError::Refused(
            "swaps are closed on the main network for now: their safety there needs more \
             independent Lataris hash rate and more confirmed testing first"
                .into(),
        ));
    }
    Ok(())
}

/// [`check_main_open`] for a Bitcoin pair's networks.
pub fn check_bitcoin_open(networks: SwapNetworks) -> Result<()> {
    check_main_open(networks.lataris)
}

/// A maker drops an acceptance this long after `fund_by` when no lock of the taker is visible at
/// all, mempool included (15 minutes: a taker's clock may run 10 minutes behind, and its lock
/// needs a moment to reach the sources).
pub const FUND_GRACE: u64 = crate::timeouts::CLOCK_SKEW + 300;
/// Blocks a claim or refund may wait unconfirmed before its fee is bumped.
pub const BUMP_AFTER_BLOCKS: u64 = 2;
/// Confirmations after which a claim counts as done.
pub const DONE_CONFIRMATIONS: u64 = 1;

/// The maker's Bitcoin wallet: builds (never broadcasts) the transaction that funds its HTLC.
pub trait BtcFunder: Send + Sync {
    /// A signed transaction paying exactly `amount` to `script_pubkey` at `rate`.
    fn fund(&self, script_pubkey: &[u8], amount: u64, rate: FeeRate) -> Result<Tx>;
}

/// What an engine is made of.
pub struct EngineParts {
    /// This wallet's swap keys (from its words).
    pub keys: SwapKeys,
    /// Where records live.
    pub store: Arc<dyn SwapStore>,
    /// Bitcoin, through a quorum of sources.
    pub btc: Arc<BtcQuorum>,
    /// The Lataris wallet and node.
    pub ltr: Arc<dyn LatarisChain>,
    /// How Lataris locks are built.
    pub rules: Arc<dyn TreeRules>,
    /// The wall clock.
    pub clock: Arc<dyn Clock>,
}

/// A predicate that is true while the maker's kill switch is on.
pub type PauseFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// The swap engine of one wallet.
pub struct Engine {
    networks: SwapNetworks,
    genesis: [u8; 32],
    keys: SwapKeys,
    store: Arc<dyn SwapStore>,
    btc: Arc<BtcQuorum>,
    ltr: Arc<dyn LatarisChain>,
    rules: Arc<dyn TreeRules>,
    clock: Arc<dyn Clock>,
    funder: Option<Arc<dyn BtcFunder>>,
    paused: PauseFn,
    locked: AtomicBool,
    fund_by_secs: u64,
    lock_by_secs: u64,
    /// One lock per swap (see the module documentation).
    swap_locks: Mutex<HashMap<[u8; 16], SwapLock>>,
    /// New swaps on main allowed: only the tests that prove main's timings.
    main_open: bool,
}

impl Engine {
    /// An engine; refuses networks the build does not allow, and a Lataris wallet or Bitcoin
    /// quorum on another network than the keys.
    pub fn new(parts: EngineParts) -> Result<Self> {
        let networks = parts.keys.networks();
        networks.check_allowed()?;
        if parts.btc.network() != networks.bitcoin {
            return Err(SwapError::Network(
                "the Bitcoin sources are on another network".into(),
            ));
        }
        let genesis = *ltr_wallet::genesis_hash(networks.lataris).as_bytes();
        if parts.ltr.genesis() != genesis {
            return Err(SwapError::Network(
                "the Lataris node is on another network".into(),
            ));
        }
        Ok(Self {
            networks,
            genesis,
            keys: parts.keys,
            store: parts.store,
            btc: parts.btc,
            ltr: parts.ltr,
            rules: parts.rules,
            clock: parts.clock,
            funder: None,
            paused: Arc::new(|| false),
            locked: AtomicBool::new(false),
            fund_by_secs: u64::MAX,
            lock_by_secs: u64::MAX,
            swap_locks: Mutex::new(HashMap::new()),
            main_open: false,
        })
    }

    /// The maker's Bitcoin wallet.
    #[must_use]
    pub fn with_funder(mut self, funder: Arc<dyn BtcFunder>) -> Self {
        self.funder = Some(funder);
        self
    }

    /// New swaps on main allowed despite [`check_main_open`]: the tests of main's timings.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn opened_on_main(mut self) -> Self {
        self.main_open = true;
        self
    }

    /// [`check_bitcoin_open`], unless [`Self::opened_on_main`].
    pub(crate) fn new_swaps_open(&self) -> Result<()> {
        if self.main_open {
            return Ok(());
        }
        check_bitcoin_open(self.networks)
    }

    /// The maker's kill switch.
    #[must_use]
    pub fn with_pause(mut self, paused: PauseFn) -> Self {
        self.paused = paused;
        self
    }

    /// The most the maker gives the taker to fund (`fund_by_secs`) and holds a swap before it
    /// locks (`lock_by_secs`), in seconds after acceptance; by default the networks' schedule.
    /// Terms take the lesser time to fund and the schedule's wait after it; a swap whose
    /// `lock_by` would pass `lock_by_secs` is refused ([`crate::timeouts::schedule`]).
    #[must_use]
    pub const fn with_deadlines(mut self, fund_by_secs: u64, lock_by_secs: u64) -> Self {
        self.fund_by_secs = fund_by_secs;
        self.lock_by_secs = lock_by_secs;
        self
    }

    /// While locked (the wallet's password not given), the watchdog can only send pre-signed
    /// refunds, and sends the highest rung of the ladder.
    pub fn set_locked(&self, locked: bool) {
        self.locked.store(locked, Ordering::SeqCst);
    }

    fn is_locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }

    /// The networks.
    pub const fn networks(&self) -> SwapNetworks {
        self.networks
    }

    /// The Lataris genesis hash terms are signed for.
    pub const fn genesis(&self) -> [u8; 32] {
        self.genesis
    }

    /// The store.
    pub fn store(&self) -> &Arc<dyn SwapStore> {
        &self.store
    }

    /// The keys.
    pub const fn keys(&self) -> &SwapKeys {
        &self.keys
    }

    /// The agreed tip of `chain`.
    pub fn view(&self, chain: ChainId) -> Result<TipView> {
        match chain {
            ChainId::Bitcoin => self.btc.tip_view(),
            ChainId::Lataris => agree_tips(ChainId::Lataris, &[self.ltr.tip()?], 1),
            ChainId::Ethereum => Err(not_ethereum()),
        }
    }

    fn views(&self, terms: &Terms) -> Result<Views> {
        let c1 = terms.direction.c1();
        let c2 = terms.direction.c2();
        Ok(Views {
            now: self.clock.now(),
            c1: self.view(c1)?,
            c2: self.view(c2)?,
            fresh_c1: freshness(c1, self.networks),
            fresh_c2: freshness(c2, self.networks),
        })
    }

    /// The lock of swap `id` (locks nobody holds are forgotten).
    fn swap_lock(&self, id: &[u8; 16]) -> SwapLock {
        let mut locks = self
            .swap_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|k, l| k == id || Arc::strong_count(l) > 1);
        Arc::clone(locks.entry(*id).or_default())
    }

    /// Hold `lock`, waiting for it.
    fn hold(lock: &SwapLock) -> MutexGuard<'_, ()> {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hold `lock` if nobody does, else refuse at once: a request from outside never queues
    /// behind a step (so a flood of them cannot pile up either).
    fn try_hold(lock: &SwapLock) -> Result<MutexGuard<'_, ()>> {
        match lock.try_lock() {
            Ok(g) => Ok(g),
            Err(TryLockError::Poisoned(p)) => Ok(p.into_inner()),
            Err(TryLockError::WouldBlock) => Err(SwapError::Refused(
                "busy: the swap is being stepped, try again".into(),
            )),
        }
    }

    /// `fund_by` and `lock_by` of a swap accepted at `now` under `schedule`, within this
    /// maker's deadlines ([`Self::with_deadlines`]).
    pub(crate) fn deadlines(&self, now: u64, schedule: &Schedule) -> Result<(u64, u64)> {
        deadlines_within(now, schedule, self.fund_by_secs, self.lock_by_secs)
    }

    /// Store `rec` as its next version (compare and swap: [`SwapError::Stale`] if the stored
    /// record moved on since `rec` was read).
    fn save(&self, rec: &mut SwapRecord) -> Result<()> {
        rec.version = rec
            .version
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("version"))?;
        self.store.put(rec)
    }

    /// Advance swap `id` as far as the chains allow now; its state afterwards.
    pub fn step(&self, id: &[u8; 16]) -> Result<State> {
        let lock = self.swap_lock(id);
        let _held = Self::hold(&lock);
        let mut rec = self
            .store
            .get(id)?
            .ok_or_else(|| SwapError::Store(format!("no swap {}", hex::encode(id))))?;
        if rec.state.is_final() {
            return Ok(rec.state);
        }
        if rec
            .watch
            .as_ref()
            .is_some_and(|w| w.rests(self.clock.now()))
        {
            return Ok(rec.state);
        }
        let before = rec.clone();
        rec.attention.clear();
        let r = match rec.role {
            Role::Taker => self.taker_step(&mut rec),
            Role::Maker => self.maker_step(&mut rec),
        };
        if let Err(e) = r {
            if !is_passing(&e) {
                return Err(e);
            }
            rec.attention.push(e.to_string());
        }
        if rec != before {
            self.save(&mut rec)?;
        }
        Ok(rec.state)
    }

    /// Step every swap that is not finished.
    pub fn step_all(&self) -> Result<Vec<([u8; 16], Result<State>)>> {
        Ok(self
            .store
            .list()?
            .into_iter()
            .filter(|r| !r.state.is_final())
            .map(|r| (r.id, self.step(&r.id)))
            .collect())
    }

    /// Persist `rec` (with the transaction it now holds), then send `raw`. A failed send is
    /// noted, not fatal: the record has the transaction and the next step sends it again.
    fn persist_then_send(&self, rec: &mut SwapRecord, raw: &RawTx, what: &str) -> Result<()> {
        rec.note(
            self.clock.now(),
            format!("{what}: {}", hex::encode(raw.txid()?)),
        );
        self.save(rec)?;
        if let Err(e) = self.send(raw) {
            rec.attention.push(format!("{what} not sent yet: {e}"));
        }
        Ok(())
    }

    fn send(&self, raw: &RawTx) -> Result<()> {
        match raw {
            RawTx::Bitcoin { .. } => self.btc.broadcast(&raw.as_bitcoin()?),
            RawTx::Lataris(t) => self.ltr.broadcast(t),
        }
    }

    /// Send `raw` again if no source knows it (a restart after persisting, a dropped
    /// transaction).
    fn resend_if_unknown(&self, rec: &mut SwapRecord, raw: &RawTx) -> Result<Option<u64>> {
        let c = self.confirmations(raw)?;
        if c.is_none()
            && let Err(e) = self.send(raw)
        {
            rec.attention.push(format!("not sent yet: {e}"));
        }
        Ok(c)
    }

    fn confirmations(&self, raw: &RawTx) -> Result<Option<u64>> {
        match raw {
            RawTx::Bitcoin { .. } => self.btc.confirmations(&raw.txid()?),
            RawTx::Lataris(t) => Ok(self.ltr.confirmations(&t.txid)?.map(u64::from)),
        }
    }

    /// The lock on `chain` paying exactly `amount` (any amount: `None`) to the swap's lock, with
    /// its confirmations and value.
    fn lock_on(
        &self,
        terms: &Terms,
        chain: ChainId,
        amount: Option<u64>,
    ) -> Result<Option<(LockOutPoint, u64, u64)>> {
        match chain {
            ChainId::Bitcoin => {
                Ok(self
                    .btc
                    .lock_fact(&terms.btc_script_pubkey, amount)?
                    .map(|f| {
                        (
                            LockOutPoint::Bitcoin {
                                outpoint: f.outpoint,
                            },
                            f.confirmations,
                            f.value,
                        )
                    }))
            }
            ChainId::Lataris => Ok(self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .into_iter()
                .filter(|o| amount.is_none_or(|a| a == o.value))
                .max_by_key(|o| o.confirmations)
                .map(|o| {
                    (
                        LockOutPoint::Lataris {
                            outpoint: o.outpoint,
                        },
                        u64::from(o.confirmations),
                        o.value,
                    )
                })),
            ChainId::Ethereum => Err(not_ethereum()),
        }
    }

    /// The lock on `chain` paying exactly `amount` to the swap's lock, with its confirmations.
    fn find_lock(
        &self,
        terms: &Terms,
        chain: ChainId,
        amount: u64,
    ) -> Result<Option<(LockOutPoint, u64)>> {
        Ok(self
            .lock_on(terms, chain, Some(amount))?
            .map(|(l, c, _)| (l, c)))
    }

    /// The largest lock on `chain` paying to the swap's lock, with its value (restore: the
    /// agreed amount is not known, and anyone can pay a few coins to the same lock).
    pub(crate) fn find_largest_lock(
        &self,
        terms: &Terms,
        chain: ChainId,
    ) -> Result<Option<(LockOutPoint, u64)>> {
        Ok(match chain {
            ChainId::Bitcoin => self
                .btc
                .lock_facts(&terms.btc_script_pubkey, None)?
                .into_iter()
                .max_by_key(|f| f.value)
                .map(|f| {
                    (
                        LockOutPoint::Bitcoin {
                            outpoint: f.outpoint,
                        },
                        f.value,
                    )
                }),
            ChainId::Lataris => self
                .ltr
                .find_tree_outputs(&terms.lataris_root)?
                .into_iter()
                .max_by_key(|o| o.value)
                .map(|o| {
                    (
                        LockOutPoint::Lataris {
                            outpoint: o.outpoint,
                        },
                        o.value,
                    )
                }),
            ChainId::Ethereum => return Err(not_ethereum()),
        })
    }

    /// The taker's leaf of the swap tree (its refund at T1 when it sells LTR, its claim with
    /// `H` when it buys) with its path: built from its own key and the sibling hash, all a
    /// restore knows; checked against the root.
    fn taker_leaf(&self, rec: &SwapRecord, terms: &Terms) -> Result<BuiltLeaf> {
        let pk = self.keys.lataris_key(rec.n)?.public_key();
        let spec = match terms.direction {
            crate::terms::Direction::SellLtrForBtc => LeafSpec {
                threshold: 1,
                keys: vec![pk],
                relative: 0,
                absolute: terms.t1,
                hash_lock: None,
            },
            crate::terms::Direction::SellBtcForLtr => LeafSpec {
                threshold: 1,
                keys: vec![pk],
                relative: 0,
                absolute: 0,
                hash_lock: Some(terms.hash_lock),
            },
        };
        let bytes = self.rules.encode_leaf(&spec)?;
        let hash = self.rules.leaf_hash(&bytes);
        let sibling = match rec.sibling {
            Some(s) => Hash256::from_bytes(s),
            None => terms.lataris_tree(&*self.rules)?.taker_sibling(),
        };
        let leaf = BuiltLeaf {
            spec,
            bytes,
            hash,
            path: vec![sibling],
        };
        if self.rules.fold(hash, &leaf.path).to_bytes() != terms.lataris_root {
            return Err(SwapError::Refused(
                "the taker's leaf does not rebuild the Lataris root".into(),
            ));
        }
        Ok(leaf)
    }

    /// The Lataris output of this wallet's own tree lock, once a source shows it.
    fn own_ltr_outpoint(&self, terms: &Terms, txid: &[u8; 32]) -> Result<Option<LtrOutPoint>> {
        Ok(self
            .ltr
            .find_tree_outputs(&terms.lataris_root)?
            .into_iter()
            .find(|o| &o.outpoint.txid == txid)
            .map(|o| o.outpoint))
    }

    /// The preimage revealed by a spend of `lock`, if it has been spent with it.
    fn find_preimage(&self, terms: &Terms, lock: &LockOutPoint) -> Result<Option<[u8; 32]>> {
        let x = match lock {
            LockOutPoint::Bitcoin { outpoint } => {
                self.btc.find_preimage(outpoint, &terms.hash_lock)?
            }
            LockOutPoint::Lataris { outpoint } => {
                self.ltr.find_spend(outpoint)?.and_then(|s| s.preimage)
            }
        };
        // Self-authenticating: one source showing it is enough to act.
        Ok(x.filter(|x| sha256(x).to_bytes() == terms.hash_lock))
    }

    /// Whether `lock` has been spent by a transaction other than `ours` (or any version of a
    /// Lataris claim or refund of `rec`: an earlier one may be mined instead of its replacement).
    fn spent_by_other(
        &self,
        rec: &SwapRecord,
        lock: &LockOutPoint,
        ours: Option<&RawTx>,
    ) -> Result<bool> {
        let ours = ours.map(RawTx::txid).transpose()?;
        let spender = match lock {
            LockOutPoint::Bitcoin { outpoint } => self.btc.find_spend(outpoint)?.map(|t| t.txid()),
            LockOutPoint::Lataris { outpoint } => self.ltr.find_spend(outpoint)?.map(|s| s.txid),
        };
        Ok(spender.is_some_and(|s| Some(s) != ours && !rec.ltr_fees.is_ours(&s)))
    }

    /// Follow the Lataris transaction `raw` this wallet just built, to be stored and sent next
    /// ([`crate::lataris::bump`]): `amount` is what it moves, `deadline` the relevant timeout on
    /// the Lataris clock. A Bitcoin transaction is not followed here.
    fn follow_ltr(
        &self,
        rec: &mut SwapRecord,
        kind: LtrTxKind,
        raw: &RawTx,
        plan: Option<&LeafSpendPlan>,
        amount: u64,
        deadline: u64,
    ) {
        let RawTx::Lataris(t) = raw else { return };
        let read = self
            .ltr
            .tip()
            .and_then(|tip| self.ltr.vsize(t).map(|v| (tip, v)));
        match read {
            Ok((tip, vsize)) => {
                rec.ltr_fees.follow(
                    kind,
                    t,
                    plan,
                    vsize,
                    amount,
                    (tip.height, tip.mtp),
                    deadline,
                );
            }
            Err(e) => rec
                .attention
                .push(format!("the fee of this {kind:?} is not followed: {e}")),
        }
    }

    /// Any version of this wallet's Lataris `kind` has `DONE_CONFIRMATIONS`.
    fn ltr_confirmed(&self, rec: &SwapRecord, kind: LtrTxKind) -> Result<bool> {
        self.ltr_confirmed_at(rec, kind, DONE_CONFIRMATIONS)
    }

    /// Any version of this wallet's Lataris `kind` has `depth` confirmations.
    pub(crate) fn ltr_confirmed_at(
        &self,
        rec: &SwapRecord,
        kind: LtrTxKind,
        depth: u64,
    ) -> Result<bool> {
        Ok(rec
            .ltr_fees
            .confirmations(kind, &*self.ltr)?
            .is_some_and(|c| u64::from(c) >= depth))
    }

    /// The depth at which a refund on `chain` is final: the confirmations a lock there needs
    /// before it is claimed (the network's, or more if the terms agreed more). A shallower
    /// reorganisation could still swap the refund for the counterparty's late claim, which
    /// reveals x: until then the swap stays in `Refunding` and keeps looking for x.
    pub(crate) fn refund_depth(&self, chain: ChainId, agreed: u32) -> u64 {
        u64::from(crate::timeouts::confirmations(chain, self.networks).max(agreed))
            .max(DONE_CONFIRMATIONS)
    }

    /// Advance the fee watch of this wallet's Lataris `kind` whose version sent last is `current`:
    /// sent again, replaced at a higher fee (stored, then sent), or a lock given a child. `x` for
    /// a claim. Returns the replacement.
    fn ltr_fee_step(
        &self,
        rec: &mut SwapRecord,
        kind: LtrTxKind,
        current: &RawTx,
        x: Option<[u8; 32]>,
    ) -> Result<Option<RawTx>> {
        let RawTx::Lataris(t) = current else {
            return Ok(None);
        };
        if rec.ltr_fees.watch(kind).is_none() {
            return Ok(None);
        }
        let tip = self.ltr.tip()?;
        let ctx = Ctx {
            ltr: &*self.ltr,
            height: tip.height,
            mtp: tip.mtp,
            now: self.clock.now(),
            key: self.keys.lataris_key(rec.n).ok(),
            preimage: x,
            wallet_locked: self.is_locked(),
        };
        match rec.ltr_fees.step(kind, t, &ctx)? {
            Outcome::Nothing | Outcome::Rebroadcast => Ok(None),
            Outcome::Stuck(why) => {
                rec.attention.push(why);
                Ok(None)
            }
            Outcome::Replaced(new) => {
                let raw = RawTx::Lataris(new);
                match kind {
                    LtrTxKind::Claim => rec.claim = Some(raw.clone()),
                    LtrTxKind::Refund => rec.refund = Some(raw.clone()),
                    LtrTxKind::Lock => {}
                }
                let what = format!("{kind:?} fee bump (RBF)");
                self.persist_then_send(rec, &raw, &what)?;
                Ok(Some(raw))
            }
            Outcome::Child(child) => {
                self.persist_then_send(rec, &RawTx::Lataris(child), "lock child (CPFP)")?;
                Ok(None)
            }
        }
    }

    /// A signed spend of this wallet's `leaf` of the swap tree, with its plan.
    fn ltr_leaf_spend(
        &self,
        rec: &SwapRecord,
        outpoint: LtrOutPoint,
        value: u64,
        leaf: &BuiltLeaf,
        preimage: Option<[u8; 32]>,
        lock_time: u64,
    ) -> Result<(RawTx, LeafSpendPlan)> {
        let key = self.keys.lataris_key(rec.n)?;
        let fee = self.ltr.leaf_spend_fee(leaf.bytes.len(), 1)?;
        let plan = LeafSpendPlan {
            outpoint,
            value,
            leaf: leaf.bytes.clone(),
            path: leaf.path_bytes(),
            preimage,
            lock_time,
            dest: rec.payout.ltr_address.clone(),
            fee,
        };
        let prepared = self.ltr.prepare_leaf_spend(&plan)?;
        let sig = sign_tree(&key, &prepared.message)?;
        Ok((
            RawTx::Lataris(self.ltr.finish_leaf_spend(&prepared, &[Some(sig)])?),
            plan,
        ))
    }

    /// This wallet's claim of the Lataris lock at `outpoint` holding `value`, through `leaf` with
    /// `x`, followed for its fee until it confirms ([`crate::lataris::bump`]): after `deadline`, that
    /// lock's refund time, the counterparty's refund competes with it.
    fn ltr_claim(
        &self,
        rec: &mut SwapRecord,
        outpoint: LtrOutPoint,
        value: u64,
        leaf: &BuiltLeaf,
        x: [u8; 32],
        deadline: u64,
    ) -> Result<RawTx> {
        let (raw, plan) = self.ltr_leaf_spend(rec, outpoint, value, leaf, Some(x), 0)?;
        self.follow_ltr(rec, LtrTxKind::Claim, &raw, Some(&plan), value, deadline);
        Ok(raw)
    }

    /// A signed claim of the Bitcoin HTLC at `outpoint` with `x`, at `rate`.
    fn btc_claim(
        &self,
        rec: &SwapRecord,
        terms: &Terms,
        outpoint: crate::btc::tx::OutPoint,
        value: u64,
        x: &[u8; 32],
        rate: FeeRate,
    ) -> Result<RawTx> {
        let key = self.keys.htlc_key(rec.n)?;
        let spend = HtlcSpend {
            outpoint,
            value,
            params: terms.htlc_params()?,
        };
        let fee = rate
            .max(FeeRate::MIN_RELAY)
            .fee_for(claim_vsize(&spend, &rec.payout.btc_script))
            .ok_or_else(|| SwapError::overflow("fee"))?;
        let fee = fee.min(crate::btc::fees::fee_cap(value));
        Ok(RawTx::bitcoin(&crate::btc::build::claim(
            &spend,
            &key,
            x,
            &rec.payout.btc_script,
            fee,
        )?))
    }

    /// Policy trees are active in the next Lataris block: before that a swap's tree lock would
    /// be anyone-can-spend, so nothing is quoted, accepted or locked.
    pub(crate) fn trees_active(&self) -> Result<()> {
        let tip = self.ltr.tip()?;
        let next = u32::try_from(tip.height.saturating_add(1)).unwrap_or(u32::MAX);
        if ltr_wallet::policy_tree_active(self.networks.lataris, next) {
            Ok(())
        } else {
            Err(SwapError::Refused(
                "policy trees are not active on this Lataris network yet".into(),
            ))
        }
    }

    /// Move the record to `state`, noting why.
    fn set_state(&self, rec: &mut SwapRecord, state: State, why: &str) {
        rec.state = state;
        rec.note(self.clock.now(), format!("{state:?}: {why}"));
    }
}

/// A source that fails or disagrees, or a refused broadcast, is not the end of a step: the record says
/// so and the next step tries again.
pub(crate) const fn is_passing(e: &SwapError) -> bool {
    matches!(
        e,
        SwapError::Source { .. }
            | SwapError::Disagree(_)
            | SwapError::Http(_)
            | SwapError::Refused(_)
    )
}

/// `fund_by` and `lock_by` of a swap accepted at `now` under `schedule` by a maker giving at
/// most `fund_by_secs` to fund and holding at most `lock_by_secs`: the lesser time to fund, then
/// the schedule's wait for K confirmations; refused when that passes `lock_by_secs`.
pub fn deadlines_within(
    now: u64,
    schedule: &Schedule,
    fund_by_secs: u64,
    lock_by_secs: u64,
) -> Result<(u64, u64)> {
    let fund = fund_by_secs.min(schedule.fund_by);
    let lock = fund.saturating_add(schedule.lock_wait);
    if lock > lock_by_secs {
        return Err(SwapError::Config(format!(
            "lock_by is {lock_by_secs} seconds; this pair needs {lock} on these networks"
        )));
    }
    Ok((now.saturating_add(fund), now.saturating_add(lock)))
}

/// This engine runs Lataris–Bitcoin swaps; Ethereum pairs run in [`crate::eth::engine::EvmEngine`].
fn not_ethereum() -> SwapError {
    SwapError::Refused("Ethereum swaps run in the EVM engine".into())
}

/// The value of the output a Bitcoin claim or refund spends, from the transaction itself.
fn spent_value(tx: &Tx, fee_paid_to: &[u8]) -> Option<u64> {
    tx.outputs
        .iter()
        .find(|o| o.script_pubkey == fee_paid_to)
        .map(|o| o.value)
}
