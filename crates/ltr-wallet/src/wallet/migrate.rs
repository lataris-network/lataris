//! Savings accounts ([WAL-12], ADR 0016): the pool of P2SLH and hybrid keys, handing out a lock
//! to receive into, balances, signing savings inputs, and migrating coins to the lock the
//! network recommends (hybrid where it is active: regtest only today).
//!
//! These outputs have no address ([ADDR-1] gives addresses to versions 0x01 and 0x02 only), so
//! a savings lock is shown as its version and program, and the wallet pays into it itself
//! (migration, or change of a savings spend).

use ltr_consensus::WitnessRules;
use ltr_primitives::{
    ActiveVersions, Amount, OutPoint, OutputLock, Transaction, TxIn, TxOut, Witness,
};

use super::{
    Balances, Batch, Cursor, Utxo, Wallet, WalletKind, check_built_cap, check_rate_cap,
    weight_template,
};
use crate::coinselect::fee_for;
use crate::derive::{KeyChain, coin_type};
use crate::error::{Result, WalletError};
use crate::fees::FeeLimits;
use crate::pslt::{MAX_FEE_RATE, OutputRole, Pslt, strictest_rules};
use crate::savings::{
    MAX_STANDARD_WEIGHT, SAVINGS_GAP, SavingsKey, SavingsKind, SavingsPath, derive_savings,
    weight_of,
};
use crate::wallet::SEQUENCE_ENABLE_LOCKTIME;

/// What every savings view says: where these outputs work and what they rest on.
pub const SAVINGS_NOTICE: &str = "P2SLH and hybrid outputs are active on regtest only. Their \
     SLH-DSA half uses the slh-dsa 0.2.0 crate, which is new (ADR 0016). Not for real funds.";
/// What a migration plan says about privacy: spending coins together links them on chain.
pub const MIGRATION_PRIVACY_NOTICE: &str = "Privacy: each batch spends its coins together, so \
     anyone watching the chain can tell that the addresses those coins were paid to belong to one \
     wallet; batches sent at about the same time look like one person's too. To keep groups of \
     coins apart, freeze the others and migrate one group at a time, with time between them.";
/// The meta key prefix of savings cursors: `savings/next/<kind>/<chain>`.
const SAVINGS_NEXT_META: &str = "savings/next/";
/// The meta key of a migration in progress.
const MIGRATION_META: &str = "savings/migration";
/// The most batches one migration is split into.
pub const MAX_MIGRATION_BATCHES: u32 = 100;

/// Savings coins by state.
pub type SavingsBalances = Balances;

/// How to migrate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigrationOptions {
    /// Fee rate, units/vB.
    pub fee_rate: u64,
    /// Into how many transactions to split the coins (1: one transaction). Ignored while a
    /// migration is in progress: it keeps its own.
    pub batches: u32,
    /// Blocks between two batches (0: every batch at once). Ignored while a migration is in
    /// progress.
    pub spacing_blocks: u32,
    /// The fee cap; `None` lifts it ([`MAX_FEE_RATE`] still applies).
    pub limits: Option<FeeLimits>,
}

/// One transaction of a migration: its coins into one new savings lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationBatch {
    /// The coins it spends.
    pub coins: Vec<Utxo>,
    /// Their total.
    pub input_value: Amount,
    /// The fee at the plan's rate, for the exact signed size.
    pub fee: Amount,
    /// What the savings output receives.
    pub output_value: Amount,
    /// Signed virtual size.
    pub vsize: u64,
    /// The first block height it may be sent for (the next block's height).
    pub not_before: u32,
    /// Why the fee cap refuses it, if it does.
    pub over_cap: Option<String>,
}

/// What a migration would do. Building it changes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationPlan {
    /// The lock the coins move to.
    pub target: SavingsKind,
    /// Fee rate, units/vB.
    pub fee_rate: u64,
    /// The batches, in the order they are sent.
    pub batches: Vec<MigrationBatch>,
    /// Coins left where they are because moving them costs more than they hold: each is worth
    /// less than the fee of spending it at the plan's rate.
    pub skipped_dust: Vec<Utxo>,
    /// Coins left where they are because their batch together would leave less than the
    /// target's dust limit ([POL-3]), though each pays its own spend: fewer batches may move them.
    pub skipped_small: Vec<Utxo>,
    /// Frozen coins, left alone.
    pub skipped_frozen: usize,
    /// Unconfirmed coins and immature coinbases: moved by a later run.
    pub skipped_waiting: usize,
    /// Blocks between batches.
    pub spacing_blocks: u32,
    /// The wallet's tip when planned.
    pub tip: u32,
    /// A migration in progress, whose next batch this plan's first one is.
    pub continuing: bool,
}

impl MigrationPlan {
    /// The batches that may be sent now (their `not_before` is the next block or earlier).
    pub fn due(&self) -> usize {
        self.batches
            .iter()
            .take_while(|b| b.not_before <= self.tip.saturating_add(1))
            .count()
    }
}

/// A migration split over time: what is left of it ([`Wallet::record_migration`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigrationSchedule {
    /// The lock it moves coins to.
    pub kind: SavingsKind,
    /// Batches still to send.
    pub batches_left: u32,
    /// Blocks between batches.
    pub spacing_blocks: u32,
    /// The next batch may be sent for a block at this height or later.
    pub next_height: u32,
}

impl MigrationSchedule {
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.kind.version()];
        for x in [self.batches_left, self.spacing_blocks, self.next_height] {
            out.extend_from_slice(&x.to_le_bytes());
        }
        out
    }

    fn decode(b: &[u8]) -> Option<Self> {
        let (&version, rest) = b.split_first()?;
        if rest.len() != 12 {
            return None;
        }
        let word = |i: usize| -> Option<u32> {
            rest.get(i * 4..i * 4 + 4)
                .and_then(|w| <[u8; 4]>::try_from(w).ok())
                .map(u32::from_le_bytes)
        };
        Some(Self {
            kind: SavingsKind::from_version(version)?,
            batches_left: word(0)?,
            spacing_blocks: word(1)?,
            next_height: word(2)?,
        })
    }
}

/// Deal `coins` (largest first) round-robin into `wanted` groups, or more when one would be
/// heavier than a standard transaction whose other parts weigh `empty`; never an empty group.
fn deal(coins: Vec<(Utxo, Witness)>, wanted: u32, empty: u64) -> Vec<Vec<(Utxo, Witness)>> {
    let heaviest = coins
        .iter()
        .map(|(_, w)| weight_of(w))
        .max()
        .unwrap_or(1)
        .max(1);
    // 16 WU of room for the input count's own growth.
    let per_batch =
        usize::try_from(MAX_STANDARD_WEIGHT.saturating_sub(empty).saturating_sub(16) / heaviest)
            .unwrap_or(usize::MAX)
            .max(1);
    let wanted = usize::try_from(wanted).unwrap_or(usize::MAX).max(1);
    let n = wanted
        .max(coins.len().div_ceil(per_batch))
        .min(coins.len())
        .max(1);
    let mut groups: Vec<Vec<(Utxo, Witness)>> = vec![Vec::new(); n];
    for (i, c) in coins.into_iter().enumerate() {
        if let Some(g) = groups.get_mut(i % n) {
            g.push(c);
        }
    }
    groups
}

fn kind_key(kind: SavingsKind, chain: KeyChain) -> String {
    format!("{SAVINGS_NEXT_META}{}/{}", kind.name(), chain.index())
}

impl Wallet {
    // -----------------------------------------------------------------------------------------
    // Loading and storing
    // -----------------------------------------------------------------------------------------

    /// Read a savings meta record at open; other keys are ignored.
    pub(super) fn load_savings_meta(&mut self, key: &str, value: &[u8]) -> Result<()> {
        let corrupt = || WalletError::Db(format!("bad savings record {key}"));
        if key == MIGRATION_META {
            self.migration = Some(MigrationSchedule::decode(value).ok_or_else(corrupt)?);
        } else if let Some(rest) = key.strip_prefix(SAVINGS_NEXT_META) {
            let (kind, chain) = rest.split_once('/').ok_or_else(corrupt)?;
            let kind = SavingsKind::from_name(kind).ok_or_else(corrupt)?;
            let chain = chain
                .parse()
                .ok()
                .and_then(KeyChain::from_index)
                .ok_or_else(corrupt)?;
            let next = <[u8; 4]>::try_from(value)
                .map(u32::from_le_bytes)
                .map_err(|_| corrupt())?;
            self.savings_cursors.entry((kind, chain)).or_default().next = next;
        }
        Ok(())
    }

    pub(super) fn insert_savings(&mut self, program: [u8; 32], key: SavingsKey) {
        self.savings_by_path.insert(key.path, program);
        self.savings.insert(program, key);
    }

    /// Stage every savings cursor.
    pub(super) fn savings_next_meta(&self, batch: &mut Batch) {
        for ((kind, chain), c) in &self.savings_cursors {
            super::stage_meta(
                batch,
                kind_key(*kind, *chain),
                Some(c.next.to_le_bytes().to_vec()),
            );
        }
    }

    fn stage_migration(&self, batch: &mut Batch) {
        super::stage_meta(
            batch,
            MIGRATION_META.into(),
            self.migration.map(|m| m.encode()),
        );
    }

    // -----------------------------------------------------------------------------------------
    // Where savings work
    // -----------------------------------------------------------------------------------------

    /// Whether this network gives versions 0x03 and 0x04 their meanings in the next block
    /// ([LOCK-6], [LOCK-7]): regtest only today.
    pub fn savings_active(&self) -> bool {
        self.naming_rules().slh_dsa
    }

    /// The witness rules this wallet names locks by: the next block's. A wallet that follows no chain
    /// (an offline signer) goes by those at genesis: it cannot tell whether a later height has been
    /// reached, and below it a savings output is anyone-can-spend ([LOCK-5]), so it must not read as
    /// a savings lock on the word of the machine that made the PSLT.
    pub fn naming_rules(&self) -> WitnessRules {
        let next = self.synced_height().map_or(0, |h| h.saturating_add(1));
        self.params.witness_rules(next)
    }

    /// Whether this wallet offers savings now: hands out savings locks, pays savings addresses and
    /// keeps change in them. From the activation height and a wait after it, both on the next block
    /// ([`ltr_consensus::Params::savings_offered`]). A savings coin it holds can be spent as soon as
    /// they are [active](Self::savings_active), offered or not.
    pub fn savings_offered(&self) -> bool {
        self.params
            .savings_offered(self.synced_height().map_or(0, |h| h.saturating_add(1)))
    }

    /// The savings address versions this wallet accepts and hands out (ADR 0020): 0x03 and
    /// 0x04 where [`Self::savings_offered`], none elsewhere.
    pub fn active_versions(&self) -> ActiveVersions {
        ActiveVersions::savings(self.savings_offered())
    }

    /// The witness rules this wallet sizes and signs its inputs under: the next block's. A wallet
    /// that follows no chain (an offline signer) knows no height, so it goes by the strictest rules
    /// its release schedules ([`strictest_rules`]): a signature made under them is valid at any
    /// height, and without them it could never sign a savings input activated after genesis.
    pub fn signing_rules(&self) -> WitnessRules {
        self.synced_height().map_or_else(
            || strictest_rules(self.params),
            |h| self.params.witness_rules(h.saturating_add(1)),
        )
    }

    /// Why savings are refused here, in words for the user.
    pub fn savings_inactive_reason(&self) -> String {
        let net = self.network().name();
        let tip = self
            .synced_height()
            .map_or_else(|| "none (not synced)".to_owned(), |t| t.to_string());
        let wait = self.params.savings_wait;
        match self.params.slh_dsa_activation {
            None => format!(
                "P2SLH and hybrid outputs (versions 0x03 and 0x04) are not active on {net}: no \
                 activation height is set (ADR 0016; whether and when is not decided). \
                 Savings accounts work on regtest only"
            ),
            Some(h) if wait > 0 => format!(
                "P2SLH and hybrid outputs are active on {net} from height {h}, and wallets offer \
                 them from height {}, {wait} blocks later, so that no short reorganisation can \
                 take a new one back below the height, where anyone could spend it; this wallet \
                 is at height {tip}",
                h.saturating_add(wait)
            ),
            Some(h) => format!(
                "P2SLH and hybrid outputs are active on {net} from height {h}; this wallet is at \
                 height {tip}"
            ),
        }
    }

    /// Savings can be used now: an HD wallet on a network where they are offered.
    pub fn check_savings(&self) -> Result<()> {
        if self.kind != WalletKind::Hd {
            return Err(WalletError::Invalid(
                "only an HD wallet has savings keys: watch-only and multisig wallets do not".into(),
            ));
        }
        if !self.savings_offered() {
            return Err(WalletError::Invalid(self.savings_inactive_reason()));
        }
        Ok(())
    }

    /// The lock this network recommends for savings: hybrid where it is offered, otherwise none
    /// (P2PQH, which every coin already is).
    pub fn recommended_savings(&self) -> Option<SavingsKind> {
        self.savings_offered().then_some(SavingsKind::Hybrid)
    }

    // -----------------------------------------------------------------------------------------
    // The key pool
    // -----------------------------------------------------------------------------------------

    fn savings_pool_end(&self, kind: SavingsKind, chain: KeyChain) -> u32 {
        self.savings_by_path
            .keys()
            .filter(|p| p.kind == kind && p.chain == chain)
            .map(|p| p.index + 1)
            .max()
            .unwrap_or(0)
    }

    fn savings_cursor(&self, kind: SavingsKind, chain: KeyChain) -> Cursor {
        self.savings_cursors
            .get(&(kind, chain))
            .copied()
            .unwrap_or_default()
    }

    /// Derive savings keys until each kind and chain has [`SAVINGS_GAP`] beyond the next and the
    /// highest used index. Only where the network has an activation height (regtest): elsewhere
    /// no SLH-DSA key is ever generated. Returns true if any key was added.
    pub(super) fn top_up_savings(&mut self, seed: &[u8; 64], batch: &mut Batch) -> bool {
        if self.params.slh_dsa_activation.is_none() {
            return false;
        }
        let mut grew = false;
        for kind in SavingsKind::ALL {
            for chain in KeyChain::ALL {
                let c = self.savings_cursor(kind, chain);
                let floor = c.next.max(c.used.map_or(0, |u| u + 1));
                let want = floor.saturating_add(SAVINGS_GAP);
                let mut end = self.savings_pool_end(kind, chain);
                while end < want {
                    let path = SavingsPath::new(self.network(), kind, chain, end);
                    let key = derive_savings(seed, &path).public(path);
                    let program = key.program();
                    // Derived here from the seed: nothing to check (review finding M5).
                    self.verified.insert(program);
                    self.insert_savings(program, key.clone());
                    batch.savings.push((program, key));
                    end += 1;
                    grew = true;
                }
            }
        }
        grew
    }

    /// The savings key paying `lock`, if it is one of this wallet's.
    pub(super) fn savings_of(&self, lock: &OutputLock) -> Option<&SavingsKey> {
        let kind = SavingsKind::from_version(lock.version)?;
        let program = <&[u8; 32]>::try_from(lock.program.as_slice()).ok()?;
        self.savings.get(program).filter(|k| k.path.kind == kind)
    }

    /// Where the savings key paying `lock` is, if it is one of this wallet's.
    pub fn savings_path_of(&self, lock: &OutputLock) -> Option<SavingsPath> {
        self.savings_of(lock).map(|k| k.path)
    }

    /// Record that a transaction pays `path`; keep the gap.
    pub(super) fn note_savings_used(&mut self, path: SavingsPath) {
        let c = self
            .savings_cursors
            .entry((path.kind, path.chain))
            .or_default();
        if c.used.is_none_or(|u| path.index > u) {
            c.used = Some(path.index);
        }
        if path.index >= c.next {
            c.next = path.index + 1;
        }
        if self.savings_pool_end(path.kind, path.chain) < path.index + 1 + SAVINGS_GAP {
            self.gap_exceeded = true;
        }
    }

    /// Hand out the key at `index` of `kind` on `chain`, deriving the pool if needed.
    fn savings_key_at(
        &mut self,
        kind: SavingsKind,
        chain: KeyChain,
        index: u32,
        batch: &mut Batch,
    ) -> Result<SavingsKey> {
        let path = SavingsPath::new(self.network(), kind, chain, index);
        if !self.savings_by_path.contains_key(&path) {
            self.top_up(batch);
        }
        let program = self
            .savings_by_path
            .get(&path)
            .ok_or(WalletError::KeyPoolEmpty)?;
        self.savings
            .get(program)
            .cloned()
            .ok_or(WalletError::KeyPoolEmpty)
    }

    fn is_paid(&self, lock: &OutputLock) -> bool {
        self.txs
            .values()
            .any(|r| r.tx.outputs.iter().any(|o| o.lock == *lock))
    }

    /// The savings lock of `kind` to receive into: the newest one handed out while nothing has
    /// paid it, otherwise (or with `fresh`) a new one ([WAL-12], as [WAL-5] for addresses).
    pub fn savings_lock(&mut self, kind: SavingsKind, fresh: bool) -> Result<SavingsKey> {
        self.check_savings()?;
        let c = self.savings_cursor(kind, KeyChain::Receive);
        if !fresh && let Some(index) = c.next.checked_sub(1) {
            let path = SavingsPath::new(self.network(), kind, KeyChain::Receive, index);
            if let Some(key) = self
                .savings_by_path
                .get(&path)
                .and_then(|p| self.savings.get(p))
                && !self.is_paid(&key.lock())
            {
                let key = key.clone();
                self.check_own_lock(&key.lock())?;
                return Ok(key);
            }
        }
        let mut batch = Batch::default();
        let key = self.savings_key_at(kind, KeyChain::Receive, c.next, &mut batch)?;
        self.check_own_lock(&key.lock())?;
        self.savings_cursors
            .entry((kind, KeyChain::Receive))
            .or_default()
            .next = c.next + 1;
        self.savings_next_meta(&mut batch);
        self.top_up(&mut batch);
        self.store.commit(&batch)?;
        Ok(key)
    }

    /// The savings lock change of a savings spend goes to: the first change index after the
    /// highest used one, as [WAL-5] does for change addresses.
    pub(super) fn savings_change(&mut self, kind: SavingsKind) -> Result<SavingsKey> {
        let c = self.savings_cursor(kind, KeyChain::Change);
        let index = c.used.map_or(0, |u| u.saturating_add(1));
        let mut batch = Batch::default();
        let key = self.savings_key_at(kind, KeyChain::Change, index, &mut batch)?;
        // Checked against the seed before change goes to it (review finding M5).
        self.check_own_lock(&key.lock())?;
        if index >= c.next {
            self.savings_cursors
                .entry((kind, KeyChain::Change))
                .or_default()
                .next = index.saturating_add(1);
            self.savings_next_meta(&mut batch);
        }
        self.store.commit(&batch)?;
        Ok(key)
    }

    /// The savings locks handed out to receive into, oldest first, each with what transactions
    /// that are not dropped paid it and how many did.
    pub fn savings_receive_locks(&self) -> Vec<(SavingsKey, Amount, u32)> {
        let mut out = Vec::new();
        for kind in SavingsKind::ALL {
            let next = self.savings_cursor(kind, KeyChain::Receive).next;
            for index in 0..next {
                let path = SavingsPath::new(self.network(), kind, KeyChain::Receive, index);
                let Some(key) = self
                    .savings_by_path
                    .get(&path)
                    .and_then(|p| self.savings.get(p))
                else {
                    continue;
                };
                let lock = key.lock();
                let (mut sum, mut count) = (Amount::ZERO, 0u32);
                for r in self
                    .txs
                    .values()
                    .filter(|r| r.status != crate::store::TxStatus::Dropped)
                {
                    let paid: Vec<Amount> =
                        r.tx.outputs
                            .iter()
                            .filter(|o| o.lock == lock)
                            .map(|o| o.value)
                            .collect();
                    if !paid.is_empty() {
                        count = count.saturating_add(1);
                        sum = paid
                            .into_iter()
                            .try_fold(sum, Amount::checked_add)
                            .unwrap_or(Amount::MAX_MONEY);
                    }
                }
                out.push((key.clone(), sum, count));
            }
        }
        out
    }

    /// Balances of the savings coins (P2SLH and hybrid), by state.
    pub fn savings_balances(&self) -> SavingsBalances {
        let mut b = Balances::default();
        for u in self.utxos().into_iter().filter(|u| u.savings.is_some()) {
            let slot = if u.spendable {
                &mut b.confirmed
            } else if u.height.is_none() {
                &mut b.unconfirmed
            } else {
                &mut b.immature
            };
            *slot = slot
                .checked_add(u.output.value)
                .unwrap_or(Amount::MAX_MONEY);
        }
        b
    }

    /// Sign savings input `i` when it spends one of this wallet's savings locks (found from its
    /// own keys; the PSLT's savings path is only where to look, [WAL-4]). Returns whether it
    /// signed.
    pub(super) fn sign_savings(
        &self,
        pslt: &mut Pslt,
        i: usize,
        kind: SavingsKind,
        seed: &[u8; 64],
    ) -> Result<bool> {
        let rules = self.signing_rules();
        if self.kind != WalletKind::Hd || !rules.slh_dsa {
            return Ok(false);
        }
        let Some(spent) = pslt.spent.get(i) else {
            return Ok(false);
        };
        let hint = pslt.savings_paths.get(i).copied().flatten();
        let Some(path) = self
            .savings_of(&spent.lock)
            .map(|k| k.path)
            .or(hint)
            .filter(|p| p.kind == kind && p.coin == coin_type(self.network()))
        else {
            return Ok(false);
        };
        let secret = derive_savings(seed, &path);
        if secret.public(path).lock() != spent.lock {
            return Ok(false);
        }
        match (kind, &secret.ml) {
            (SavingsKind::P2slh, _) => pslt.sign_p2slh_input(i, &secret.slh, rules)?,
            (SavingsKind::Hybrid, Some(ml)) => {
                pslt.sign_hybrid_input(i, ml, &secret.slh, rules)?;
            }
            (SavingsKind::Hybrid, None) => return Ok(false),
        }
        Ok(true)
    }

    // -----------------------------------------------------------------------------------------
    // Migration
    // -----------------------------------------------------------------------------------------

    /// A migration in progress, if any.
    pub fn migration_schedule(&self) -> Option<MigrationSchedule> {
        self.migration
    }

    /// Plan moving every spendable coin that is not already of the recommended savings kind
    /// into new locks of that kind ([WAL-12]): which coins, in how many transactions, the
    /// fee and what arrives, and when each batch may go. Changes nothing.
    ///
    /// Dust-aware: a coin worth less than the fee of spending it at this rate stays where it is,
    /// and so do the coins of a batch that would leave less than the target's dust limit. The
    /// coins are dealt to the batches largest first, round-robin, so the batches are about equal;
    /// more batches are made if one would be heavier than nodes relay ([POL-2]).
    pub fn plan_migration(&self, o: &MigrationOptions) -> Result<MigrationPlan> {
        self.check_savings()?;
        let target = self
            .recommended_savings()
            .ok_or_else(|| WalletError::Invalid(self.savings_inactive_reason()))?;
        if o.fee_rate == 0 || o.fee_rate > MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(MAX_FEE_RATE));
        }
        check_rate_cap(o.fee_rate, o.limits)?;
        let tip = self.synced_height().ok_or_else(|| {
            WalletError::reasoned("wallet_not_synced", "the wallet has not synced yet")
        })?;
        let next_block = tip.saturating_add(1);
        let (wanted, spacing, first, continuing) = if let Some(m) = self.migration {
            (
                m.batches_left,
                m.spacing_blocks,
                m.next_height.max(next_block),
                true,
            )
        } else {
            if o.batches == 0 || o.batches > MAX_MIGRATION_BATCHES {
                return Err(WalletError::Invalid(format!(
                    "batches must be 1..={MAX_MIGRATION_BATCHES}"
                )));
            }
            (o.batches, o.spacing_blocks, next_block, false)
        };
        let mut plan = MigrationPlan {
            target,
            fee_rate: o.fee_rate,
            batches: Vec::new(),
            skipped_dust: Vec::new(),
            skipped_small: Vec::new(),
            skipped_frozen: 0,
            skipped_waiting: 0,
            spacing_blocks: spacing,
            tip,
            continuing,
        };
        let coins = self.migration_coins(&mut plan);
        if coins.is_empty() {
            return Ok(plan);
        }
        let sizing = TxOut {
            value: Amount::ZERO,
            lock: OutputLock {
                version: target.version(),
                program: vec![0; 32],
            },
        };
        let lock_time = u64::from(tip);
        let empty = weight_template(std::slice::from_ref(&sizing), &[], false, lock_time).weight();
        let groups = deal(coins, wanted, empty);
        let mut sent = 0u32;
        for group in groups {
            let witnesses: Vec<Witness> = group.iter().map(|(_, w)| w.clone()).collect();
            let weight =
                weight_template(std::slice::from_ref(&sizing), &witnesses, false, lock_time)
                    .weight();
            let vsize = weight.div_ceil(4);
            let fee = fee_for(weight, o.fee_rate);
            let input_value = Amount::checked_sum(group.iter().map(|(u, _)| u.output.value))
                .ok_or_else(|| WalletError::Invalid("amount overflow".into()))?;
            let coins: Vec<Utxo> = group.into_iter().map(|(u, _)| u).collect();
            let Some(output) = input_value
                .units()
                .checked_sub(fee)
                .filter(|v| *v >= target.dust_limit())
            else {
                plan.skipped_small.extend(coins);
                continue;
            };
            let fee = Amount::from_units(fee);
            let over_cap = match o.limits {
                Some(l) => l.exceeded(fee, vsize),
                None => FeeLimits {
                    max_fee_rate: MAX_FEE_RATE,
                    max_fee: Amount::MAX_MONEY,
                }
                .exceeded(fee, vsize),
            };
            plan.batches.push(MigrationBatch {
                coins,
                input_value,
                fee,
                output_value: Amount::from_units(output),
                vsize,
                not_before: first.saturating_add(sent.saturating_mul(spacing)),
                over_cap,
            });
            sent += 1;
        }
        Ok(plan)
    }

    /// The coins `plan` moves, largest first, each with its signed-input witness for sizing;
    /// the others are counted in `plan` as skipped. A coin worth less than the fee of spending it
    /// at the plan's rate is dust here.
    fn migration_coins(&self, plan: &mut MigrationPlan) -> Vec<(Utxo, Witness)> {
        let mut coins: Vec<(Utxo, Witness)> = Vec::new();
        for u in self.utxos() {
            if u.savings.map(|p| p.kind) == Some(plan.target) {
                continue;
            }
            if u.frozen {
                plan.skipped_frozen += 1;
                continue;
            }
            if !u.spendable {
                plan.skipped_waiting += 1;
                continue;
            }
            let w = self.witness_for(&u);
            if u.output.value.units() < fee_for(weight_of(&w), plan.fee_rate) {
                plan.skipped_dust.push(u);
                continue;
            }
            coins.push((u, w));
        }
        coins.sort_by(|(a, _), (b, _)| {
            b.output
                .value
                .cmp(&a.output.value)
                .then(a.outpoint.txid.cmp(&b.outpoint.txid))
                .then(a.outpoint.vout.cmp(&b.outpoint.vout))
        });
        coins
    }

    /// The unsigned transaction of `batch` (from [`Self::plan_migration`]): its coins into a new
    /// savings lock of `plan.target`, handed out for it alone. Refused when the fee cap refuses
    /// it, or when the batch is not due yet.
    pub fn build_migration(
        &mut self,
        plan: &MigrationPlan,
        batch: &MigrationBatch,
        limits: Option<FeeLimits>,
    ) -> Result<Pslt> {
        self.check_savings()?;
        if self.synced_height() != Some(plan.tip) {
            return Err(WalletError::Invalid(
                "the wallet moved on since the plan was made: plan again".into(),
            ));
        }
        if batch.not_before > plan.tip.saturating_add(1) {
            return Err(WalletError::Invalid(format!(
                "this batch is due at height {}, not before",
                batch.not_before
            )));
        }
        let key = self.savings_lock(plan.target, true)?;
        let tx = Transaction {
            version: 2,
            inputs: batch
                .coins
                .iter()
                .map(|u| TxIn {
                    prevout: u.outpoint,
                    sequence: SEQUENCE_ENABLE_LOCKTIME,
                    witness: Witness(Vec::new()),
                })
                .collect(),
            outputs: vec![TxOut {
                value: batch.output_value,
                lock: key.lock(),
            }],
            lock_time: u64::from(plan.tip),
        };
        let mut pslt = Pslt::new(
            self.params.genesis_hash,
            tx,
            batch.coins.iter().map(|u| u.output.clone()).collect(),
            batch.coins.iter().map(|u| u.path).collect(),
            vec![OutputRole::Payment],
        )?;
        pslt.savings_paths = batch.coins.iter().map(|u| u.savings).collect();
        let fee = pslt.fee().unwrap_or(Amount::ZERO);
        let weight = pslt.signed_weight_with(self.signing_rules());
        if fee.units() < fee_for(weight, plan.fee_rate) || weight > MAX_STANDARD_WEIGHT {
            return Err(WalletError::Invalid(format!(
                "internal: migration batch of weight {weight} with fee {fee}"
            )));
        }
        check_built_cap(limits, fee, weight.div_ceil(4))?;
        Ok(pslt)
    }

    /// Record that the first `sent` batches of `plan` went out: what is left becomes the
    /// migration in progress (its next batch due `spacing_blocks` after this one), or the
    /// migration ends. A new migration of which nothing went out is not recorded: nothing is in
    /// progress, and the next run plans afresh with the batches and spacing it is given.
    pub fn record_migration(&mut self, plan: &MigrationPlan, sent: usize) -> Result<()> {
        if sent == 0 && !plan.continuing {
            return Ok(());
        }
        let left = plan.batches.len().saturating_sub(sent);
        self.migration = (left > 0).then(|| MigrationSchedule {
            kind: plan.target,
            batches_left: u32::try_from(left).unwrap_or(u32::MAX),
            spacing_blocks: plan.spacing_blocks,
            next_height: plan.tip.saturating_add(1).saturating_add(if sent > 0 {
                plan.spacing_blocks
            } else {
                0
            }),
        });
        let mut batch = Batch::default();
        self.stage_migration(&mut batch);
        self.store.commit(&batch)
    }

    /// The next receive index of `kind`: where a new savings lock, such as a migration batch's
    /// ([`Self::build_migration`]), comes from.
    pub fn savings_receive_next(&self, kind: SavingsKind) -> u32 {
        self.savings_cursor(kind, KeyChain::Receive).next
    }

    /// Give back the receive locks of `kind` handed out from index `from` on, when the batches
    /// they were built for were never sent (a refused broadcast, a signing error), so that a failed
    /// migration run cannot push the wallet's savings beyond the restore gap ([WAL-12],
    /// [`SAVINGS_GAP`]): the next run uses the same indexes. Done only while the cursor is still at
    /// `expected_next` (no lock was handed out since) and no transaction the wallet knows pays one of
    /// them. Returns whether it did.
    pub fn release_savings_receive(
        &mut self,
        kind: SavingsKind,
        from: u32,
        expected_next: u32,
    ) -> Result<bool> {
        let c = self.savings_cursor(kind, KeyChain::Receive);
        let from = from.max(c.used.map_or(0, |u| u.saturating_add(1)));
        if c.next != expected_next || from >= c.next {
            return Ok(false);
        }
        for index in from..c.next {
            let path = SavingsPath::new(self.network(), kind, KeyChain::Receive, index);
            let paid = self
                .savings_by_path
                .get(&path)
                .and_then(|p| self.savings.get(p))
                .is_some_and(|k| self.is_paid(&k.lock()));
            if paid {
                return Ok(false);
            }
        }
        self.savings_cursors
            .entry((kind, KeyChain::Receive))
            .or_default()
            .next = from;
        let mut batch = Batch::default();
        self.savings_next_meta(&mut batch);
        self.store.commit(&batch)?;
        Ok(true)
    }

    /// Stop a migration in progress. Returns whether there was one.
    pub fn cancel_migration(&mut self) -> Result<bool> {
        let had = self.migration.take().is_some();
        let mut batch = Batch::default();
        self.stage_migration(&mut batch);
        self.store.commit(&batch)?;
        Ok(had)
    }

    /// The outpoints of every savings coin, for tests and views.
    pub fn savings_coins(&self) -> Vec<OutPoint> {
        self.utxos()
            .into_iter()
            .filter(|u| u.savings.is_some())
            .map(|u| u.outpoint)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_round_trips() {
        let s = MigrationSchedule {
            kind: SavingsKind::Hybrid,
            batches_left: 3,
            spacing_blocks: 144,
            next_height: 1_000,
        };
        assert_eq!(MigrationSchedule::decode(&s.encode()), Some(s));
        assert_eq!(MigrationSchedule::decode(&s.encode()[..12]), None);
        let mut bad = s.encode();
        bad[0] = 1;
        assert_eq!(MigrationSchedule::decode(&bad), None);
    }
}
