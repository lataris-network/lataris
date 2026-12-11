//! Automatic payouts (docs/POOL.md §8.4): off unless asked for.
//!
//! The ledger says what each address earned from the blocks the pool found. [`Payer::round`]
//! pays what a mature block owes, from the pool's own wallet (`ltr-walletd`), in this order of
//! caution:
//!
//! - **Mode.** `off` (the default) does nothing. `dry-run` works out each round's batch and
//!   writes it to the journal as a `dry_run` record, but never touches the wallet. `on` pays.
//! - **Kill switch.** While the kill file exists, or cannot be looked for, nothing is paid and the
//!   wallet is not asked anything: create the file to stop, delete it to go on. It is checked at
//!   the start of every round, so a payout the file stops is a batch not yet started.
//! - **Threshold.** An address is paid only once it is owed at least the threshold; less waits
//!   and adds up.
//! - **Caps.** One batch pays at most `batch_cap` units to at most `max_outputs` addresses, and
//!   all batches in any 24 hours pay at most `daily_limit`. What does not fit waits.
//! - **At most once.** A batch is signed first, and written to the journal (flushed to disk)
//!   before it is broadcast, with its txid and signed transaction; what a journaled batch pays
//!   counts as paid from then on. One batch is in flight at a time: the next one waits until
//!   the last is confirmed or refused by the node. A batch whose broadcast has an unknown
//!   outcome is looked up in the wallet before it is broadcast again (the same signed
//!   transaction, which can confirm only once). The pool never writes an `abandoned` line on a
//!   guess: only the node refusing a batch's first broadcast does. A batch refused later may
//!   have gone out already (even confirmed, its outputs spent): it is `unresolved`, still paid,
//!   and counts against the daily limit until the wallet sees it confirmed.
//! - Only blocks in the active chain whose coinbase is mature count, and the pool's own address
//!   (the fee) is never paid: those coins stay in the wallet.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use ltr_rpc::client::{Client, ClientError};
use serde_json::{Value, json};

use crate::ledger::{BlockEntry, BlockStatus, block_status};

/// Seconds in the window of the daily limit.
pub const DAY_SECS: u64 = 86_400;
/// A sent batch the wallet does not know is broadcast again after this long.
pub const REBROADCAST_SECS: u64 = 600;

/// How the pool pays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// Never (the default).
    #[default]
    Off,
    /// Work out each batch and record it in the journal; send nothing.
    DryRun,
    /// Pay.
    On,
}

impl std::str::FromStr for Mode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "dry-run" => Ok(Self::DryRun),
            "on" => Ok(Self::On),
            _ => Err(format!("'{s}': expected off, dry-run or on")),
        }
    }
}

/// The payout rules.
#[derive(Clone, Debug)]
pub struct PayoutConfig {
    /// Off, dry-run or on.
    pub mode: Mode,
    /// The pool's own address: the fee's, never paid out.
    pub pool_address: String,
    /// An address is paid once it is owed this much (units).
    pub threshold: u64,
    /// Units in one batch, at most.
    pub batch_cap: u64,
    /// Addresses in one batch, at most.
    pub max_outputs: usize,
    /// Units paid in any 24 hours, at most.
    pub daily_limit: u64,
    /// The network's coinbase maturity.
    pub maturity: u32,
    /// While this file exists, nothing is paid.
    pub kill_file: PathBuf,
}

/// The node's chain, for telling which recorded blocks count.
pub trait Chain {
    /// The tip's height.
    fn tip(&self) -> Result<u32, String>;
    /// The hash of the active chain at `height` (`None` above the tip).
    fn hash_at(&self, height: u32) -> Result<Option<String>, String>;
}

impl Chain for Client {
    fn tip(&self) -> Result<u32, String> {
        self.call("getblockcount", &[])
            .map_err(|e| e.to_string())?
            .as_u64()
            .and_then(|h| u32::try_from(h).ok())
            .ok_or_else(|| "getblockcount: not a height".to_owned())
    }

    fn hash_at(&self, height: u32) -> Result<Option<String>, String> {
        match self.call("getblockhash", &[json!(height)]) {
            Ok(v) => Ok(v.as_str().map(str::to_owned)),
            Err(ClientError::Rpc { code, .. }) if code == ltr_rpc::error::INVALID_PARAMETER => {
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// A transaction signed and not yet broadcast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    /// Its txid.
    pub txid: String,
    /// The signed PSLT (base64), which the wallet broadcasts.
    pub pslt: String,
}

/// Why a broadcast did not succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BroadcastError {
    /// The transaction is in a block already.
    AlreadyConfirmed,
    /// The node refused it: it is not in the mempool and was never sent on.
    Rejected(String),
    /// No answer, or one that does not say: it may have been sent.
    Unknown(String),
}

/// Where the wallet sees a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxState {
    /// In a block.
    Confirmed,
    /// In the mempool.
    Mempool,
    /// Neither.
    Unknown,
}

/// What the pool needs of its wallet.
pub trait PayWallet {
    /// Unlock the wallet for one batch.
    fn prepare(&self) -> Result<(), String>;
    /// A signed transaction paying `outputs` (address to units); nothing is broadcast.
    fn create_signed(&self, outputs: &BTreeMap<String, u64>) -> Result<Signed, String>;
    /// Broadcast a signed PSLT: its txid (also when the node held it already).
    fn broadcast(&self, pslt: &str) -> Result<String, BroadcastError>;
    /// Where the wallet sees `txid`.
    fn tx_state(&self, txid: &str) -> Result<TxState, String>;
}

impl<T: PayWallet + ?Sized> PayWallet for Box<T> {
    fn prepare(&self) -> Result<(), String> {
        (**self).prepare()
    }
    fn create_signed(&self, outputs: &BTreeMap<String, u64>) -> Result<Signed, String> {
        (**self).create_signed(outputs)
    }
    fn broadcast(&self, pslt: &str) -> Result<String, BroadcastError> {
        (**self).broadcast(pslt)
    }
    fn tx_state(&self, txid: &str) -> Result<TxState, String> {
        (**self).tx_state(txid)
    }
}

/// The wallet of a dry run: there is none, and a dry run never asks for one.
pub struct NoWallet;

impl PayWallet for NoWallet {
    fn prepare(&self) -> Result<(), String> {
        Err("a dry run has no wallet".into())
    }
    fn create_signed(&self, _: &BTreeMap<String, u64>) -> Result<Signed, String> {
        Err("a dry run has no wallet".into())
    }
    fn broadcast(&self, _: &str) -> Result<String, BroadcastError> {
        Err(BroadcastError::Unknown("a dry run has no wallet".into()))
    }
    fn tx_state(&self, _: &str) -> Result<TxState, String> {
        Err("a dry run has no wallet".into())
    }
}

/// Where a batch stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchState {
    /// Signed and journaled; the broadcast has not been confirmed to succeed.
    Prepared,
    /// Broadcast.
    Sent,
    /// In a block.
    Confirmed,
    /// The node refused its first broadcast: it never reached the network, so it counts as unpaid
    /// again. (Or an operator wrote so, having checked it can never confirm.)
    Abandoned,
    /// The node refused it after a broadcast whose outcome was not known: it may have been sent,
    /// even confirmed (a confirmed transaction whose outputs are all spent reads as spending
    /// missing inputs). It counts as paid, and against the daily limit whatever its age, until
    /// the wallet sees it confirmed; it does not hold up the next batch.
    Unresolved,
}

impl BatchState {
    fn name(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Sent => "sent",
            Self::Confirmed => "confirmed",
            Self::Abandoned => "abandoned",
            Self::Unresolved => "unresolved",
        }
    }

    fn open(self) -> bool {
        matches!(self, Self::Prepared | Self::Sent)
    }
}

/// One payout transaction, as the journal tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    /// Its number, from 1.
    pub id: u64,
    /// When it was prepared (Unix seconds).
    pub time: u64,
    /// When it was last sent (Unix seconds; 0 before the first broadcast).
    pub sent: u64,
    /// The transaction's id.
    pub txid: String,
    /// The signed transaction (base64 PSLT).
    pub pslt: String,
    /// Address to units.
    pub outputs: BTreeMap<String, u64>,
    /// Where it stands.
    pub state: BatchState,
}

impl Batch {
    /// What it pays in all.
    pub fn total(&self) -> u64 {
        self.outputs.values().fold(0, |a, v| a.saturating_add(*v))
    }
}

/// The journal: JSON lines, appended and flushed one at a time, never rewritten. It is the
/// pool's record of what it paid; the ledger records what was earned.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    batches: Vec<Batch>,
    last_dry_run: Option<BTreeMap<String, u64>>,
}

fn outputs_json(o: &BTreeMap<String, u64>) -> Value {
    Value::Object(o.iter().map(|(a, u)| (a.clone(), json!(u))).collect())
}

fn outputs_of(v: &Value) -> Option<BTreeMap<String, u64>> {
    v.as_object()?
        .iter()
        .map(|(a, u)| Some((a.clone(), u.as_u64()?)))
        .collect()
}

impl Journal {
    /// Read the journal at `path` (it need not exist).
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut j = Self {
            path: path.to_owned(),
            batches: Vec::new(),
            last_dry_run: None,
        };
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(j),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        for (n, line) in BufReader::new(file).lines().enumerate() {
            let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
            if line.trim().is_empty() {
                continue;
            }
            let bad = || format!("{} line {}: not a payout record", path.display(), n + 1);
            let v: Value = serde_json::from_str(&line).map_err(|_| bad())?;
            if let Some(d) = v.get("dry_run") {
                j.last_dry_run =
                    Some(outputs_of(d.get("outputs").ok_or_else(bad)?).ok_or_else(bad)?);
                continue;
            }
            let id = v.get("batch").and_then(Value::as_u64).ok_or_else(bad)?;
            let time = v.get("time").and_then(Value::as_u64).ok_or_else(bad)?;
            match v.get("state").and_then(Value::as_str).ok_or_else(bad)? {
                "prepared" => j.batches.push(Batch {
                    id,
                    time,
                    sent: 0,
                    txid: v
                        .get("txid")
                        .and_then(Value::as_str)
                        .ok_or_else(bad)?
                        .to_owned(),
                    pslt: v
                        .get("pslt")
                        .and_then(Value::as_str)
                        .ok_or_else(bad)?
                        .to_owned(),
                    outputs: outputs_of(v.get("outputs").ok_or_else(bad)?).ok_or_else(bad)?,
                    state: BatchState::Prepared,
                }),
                s @ ("sent" | "confirmed" | "abandoned" | "unresolved") => {
                    let b = j.batches.iter_mut().find(|b| b.id == id).ok_or_else(bad)?;
                    b.state = match s {
                        "sent" => BatchState::Sent,
                        "confirmed" => BatchState::Confirmed,
                        "unresolved" => BatchState::Unresolved,
                        _ => BatchState::Abandoned,
                    };
                    if s == "sent" {
                        b.sent = time;
                    }
                }
                _ => return Err(bad()),
            }
        }
        Ok(j)
    }

    /// Append one record and flush it to disk.
    fn append(&self, v: &Value) -> Result<(), String> {
        let mut line = v.to_string();
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        f.write_all(line.as_bytes())
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// Every batch, oldest first.
    pub fn batches(&self) -> &[Batch] {
        &self.batches
    }

    /// What has been paid to each address: every batch the node did not refuse.
    pub fn paid(&self) -> BTreeMap<&str, u64> {
        let mut out: BTreeMap<&str, u64> = BTreeMap::new();
        for b in self
            .batches
            .iter()
            .filter(|b| b.state != BatchState::Abandoned)
        {
            for (a, u) in &b.outputs {
                let e = out.entry(a.as_str()).or_insert(0);
                *e = e.saturating_add(*u);
            }
        }
        out
    }

    /// What counts against the daily limit at `now`: the batches not refused of the 24 hours before
    /// it, and every unresolved batch, however old.
    pub fn paid_in_a_day(&self, now: u64) -> u64 {
        self.batches
            .iter()
            .filter(|b| match b.state {
                BatchState::Abandoned => false,
                BatchState::Unresolved => true,
                _ => b.time > now.saturating_sub(DAY_SECS),
            })
            .fold(0, |a, b| a.saturating_add(b.total()))
    }

    fn get(&self, at: usize) -> Result<&Batch, String> {
        self.batches
            .get(at)
            .ok_or_else(|| "no such batch".to_owned())
    }

    fn in_flight(&self) -> Option<usize> {
        self.batches.iter().position(|b| b.state.open())
    }

    fn set_state(
        &mut self,
        at: usize,
        state: BatchState,
        now: u64,
        why: Option<&str>,
    ) -> Result<(), String> {
        let Some(b) = self.batches.get(at) else {
            return Err("no such batch".into());
        };
        self.append(&json!({ "batch": b.id, "state": state.name(), "time": now, "reason": why }))?;
        if let Some(b) = self.batches.get_mut(at) {
            b.state = state;
            if state == BatchState::Sent {
                b.sent = now;
            }
        }
        Ok(())
    }
}

/// What one round did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Round {
    /// Mode off.
    Off,
    /// The kill file exists.
    Killed,
    /// A batch is still unconfirmed: nothing new until it is.
    InFlight(u64),
    /// A batch in flight reached the end of its life this round (confirmed or refused).
    Settled(u64, BatchState),
    /// Nothing is owed that passes the threshold and the caps.
    Nothing,
    /// Dry run: this batch would have been paid.
    DryRun(BTreeMap<String, u64>),
    /// A batch was signed, journaled and handed to the network.
    Paid(u64, BTreeMap<String, u64>),
}

/// The payer: rules, journal, node and wallet.
pub struct Payer<C, W> {
    cfg: PayoutConfig,
    journal: Journal,
    chain: C,
    wallet: W,
}

impl<C: Chain, W: PayWallet> Payer<C, W> {
    /// A payer with its journal read from `journal`.
    pub fn new(cfg: PayoutConfig, journal: &Path, chain: C, wallet: W) -> Result<Self, String> {
        Ok(Self {
            cfg,
            journal: Journal::open(journal)?,
            chain,
            wallet,
        })
    }

    /// The journal.
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// What each address is owed and has not been paid, from the blocks of the ledger that
    /// count (active chain, mature coinbase).
    pub fn owed(&self, blocks: &[BlockEntry]) -> Result<BTreeMap<String, u64>, String> {
        let tip = self.chain.tip()?;
        let mut earned: BTreeMap<String, u64> = BTreeMap::new();
        for b in blocks {
            let active = if b.height <= tip {
                self.chain.hash_at(b.height)?
            } else {
                None
            };
            if block_status(b, active.as_deref(), tip, self.cfg.maturity) != BlockStatus::Mature {
                continue;
            }
            for p in &b.payouts {
                let e = earned.entry(p.address.clone()).or_insert(0);
                *e = e.saturating_add(p.units);
            }
        }
        let paid = self.journal.paid();
        earned.retain(|a, earned| {
            *earned = earned.saturating_sub(paid.get(a.as_str()).copied().unwrap_or(0));
            *earned > 0 && *a != self.cfg.pool_address
        });
        Ok(earned)
    }

    /// The batch to pay now: addresses owed at least the threshold, the most owed first, within
    /// the batch cap, the output cap and what is left of the daily limit.
    pub fn plan(&self, owed: &BTreeMap<String, u64>, now: u64) -> BTreeMap<String, u64> {
        let day_left = self
            .cfg
            .daily_limit
            .saturating_sub(self.journal.paid_in_a_day(now));
        let mut room = self.cfg.batch_cap.min(day_left);
        let mut due: Vec<(&String, u64)> = owed
            .iter()
            .filter(|(_, u)| **u >= self.cfg.threshold.max(1))
            .map(|(a, u)| (a, *u))
            .collect();
        due.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mut plan = BTreeMap::new();
        for (address, units) in due {
            if plan.len() >= self.cfg.max_outputs {
                break;
            }
            // What does not fit in the room left waits, up to what does fit.
            let pay = units.min(room);
            if pay < self.cfg.threshold.max(1) {
                continue;
            }
            room -= pay;
            plan.insert(address.clone(), pay);
        }
        plan
    }

    /// One round: settle a batch in flight, or pay the next. `blocks` are the ledger's blocks;
    /// `now` is Unix seconds.
    pub fn round(&mut self, blocks: &[BlockEntry], now: u64) -> Result<Round, String> {
        if self.cfg.mode == Mode::Off {
            return Ok(Round::Off);
        }
        // Fails closed: a kill file that cannot be looked for (a directory it cannot read) stops
        // the round as surely as one that is there.
        match self.cfg.kill_file.try_exists() {
            Ok(true) => return Ok(Round::Killed),
            Ok(false) => {}
            Err(e) => {
                return Err(format!(
                    "cannot tell whether the kill file {} exists ({e}): nothing is paid",
                    self.cfg.kill_file.display()
                ));
            }
        }
        if self.cfg.mode == Mode::On {
            self.resolve(now)?;
        }
        if let Some(at) = self.journal.in_flight() {
            let id = self.journal.get(at)?.id;
            if self.cfg.mode == Mode::DryRun {
                return Ok(Round::InFlight(id));
            }
            return self.settle(at, now);
        }
        let owed = self.owed(blocks)?;
        let plan = self.plan(&owed, now);
        if plan.is_empty() {
            return Ok(Round::Nothing);
        }
        if self.cfg.mode == Mode::DryRun {
            if self.journal.last_dry_run.as_ref() != Some(&plan) {
                let total: u64 = plan.values().sum();
                self.journal.append(&json!({
                    "dry_run": { "time": now, "total": total, "outputs": outputs_json(&plan) }
                }))?;
                self.journal.last_dry_run = Some(plan.clone());
            }
            return Ok(Round::DryRun(plan));
        }
        self.wallet.prepare()?;
        let signed = self.wallet.create_signed(&plan)?;
        let id = self.journal.batches.last().map_or(1, |b| b.id + 1);
        // Journaled and flushed before anything is sent: from here on it counts as paid.
        self.journal.append(&json!({
            "batch": id, "state": "prepared", "time": now, "txid": signed.txid,
            "pslt": signed.pslt, "outputs": outputs_json(&plan),
        }))?;
        self.journal.batches.push(Batch {
            id,
            time: now,
            sent: 0,
            txid: signed.txid,
            pslt: signed.pslt,
            outputs: plan.clone(),
            state: BatchState::Prepared,
        });
        let at = self.journal.batches.len() - 1;
        self.broadcast(at, now, true)?;
        Ok(Round::Paid(id, plan))
    }

    /// Ask the wallet about each unresolved batch: one it sees confirmed is settled.
    fn resolve(&mut self, now: u64) -> Result<(), String> {
        let open: Vec<usize> = self
            .journal
            .batches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.state == BatchState::Unresolved)
            .map(|(i, _)| i)
            .collect();
        for at in open {
            let (id, txid) = {
                let b = self.journal.get(at)?;
                (b.id, b.txid.clone())
            };
            if self.wallet.tx_state(&txid)? == TxState::Confirmed {
                self.journal
                    .set_state(at, BatchState::Confirmed, now, None)?;
                tracing::info!(batch = id, "an unresolved payout batch is confirmed");
            }
        }
        Ok(())
    }

    /// Broadcast the batch at `at` and record the outcome. `first`: its first broadcast, right
    /// after it was journaled, so nothing of it can have been sent before.
    fn broadcast(
        &mut self,
        at: usize,
        now: u64,
        first: bool,
    ) -> Result<Option<BatchState>, String> {
        let (id, pslt) = {
            let b = self.journal.get(at)?;
            (b.id, b.pslt.clone())
        };
        match self.wallet.broadcast(&pslt) {
            Ok(_) => {
                self.journal.set_state(at, BatchState::Sent, now, None)?;
                Ok(Some(BatchState::Sent))
            }
            Err(BroadcastError::AlreadyConfirmed) => {
                self.journal
                    .set_state(at, BatchState::Confirmed, now, None)?;
                Ok(Some(BatchState::Confirmed))
            }
            Err(BroadcastError::Rejected(why)) if first => {
                tracing::error!(batch = id, %why, "the node refused a payout batch: it counts as unpaid");
                self.journal
                    .set_state(at, BatchState::Abandoned, now, Some(&why))?;
                Ok(Some(BatchState::Abandoned))
            }
            Err(BroadcastError::Rejected(why)) => {
                tracing::error!(
                    batch = id,
                    %why,
                    "the node refused a payout batch that may have been sent already: it stays paid and \
                     counts against the daily limit until the wallet sees it confirmed (docs/POOL.md §8.4)"
                );
                self.journal
                    .set_state(at, BatchState::Unresolved, now, Some(&why))?;
                Ok(Some(BatchState::Unresolved))
            }
            Err(BroadcastError::Unknown(why)) => {
                tracing::warn!(batch = id, %why, "a payout batch may or may not have been sent: it is tried again");
                Ok(None)
            }
        }
    }

    /// Move the batch in flight on.
    fn settle(&mut self, at: usize, now: u64) -> Result<Round, String> {
        let (id, state, txid, sent) = {
            let b = self.journal.get(at)?;
            (b.id, b.state, b.txid.clone(), b.sent)
        };
        let tx_state = self.wallet.tx_state(&txid)?;
        if state == BatchState::Prepared {
            // Its broadcast had no answer: it may have gone out, and even confirmed. Ask first.
            match tx_state {
                TxState::Confirmed => {
                    self.journal
                        .set_state(at, BatchState::Confirmed, now, None)?;
                    return Ok(Round::Settled(id, BatchState::Confirmed));
                }
                TxState::Mempool => {
                    self.journal.set_state(at, BatchState::Sent, now, None)?;
                    return Ok(Round::InFlight(id));
                }
                TxState::Unknown => {}
            }
            self.wallet.prepare()?;
            return Ok(match self.broadcast(at, now, false)? {
                Some(s @ (BatchState::Confirmed | BatchState::Unresolved)) => Round::Settled(id, s),
                _ => Round::InFlight(id),
            });
        }
        match tx_state {
            TxState::Confirmed => {
                self.journal
                    .set_state(at, BatchState::Confirmed, now, None)?;
                Ok(Round::Settled(id, BatchState::Confirmed))
            }
            TxState::Mempool => Ok(Round::InFlight(id)),
            TxState::Unknown => {
                // Not seen anywhere: broadcast the same transaction again once it has had time.
                if now.saturating_sub(sent) < REBROADCAST_SECS {
                    return Ok(Round::InFlight(id));
                }
                self.wallet.prepare()?;
                Ok(match self.broadcast(at, now, false)? {
                    Some(s @ (BatchState::Confirmed | BatchState::Unresolved)) => {
                        Round::Settled(id, s)
                    }
                    _ => Round::InFlight(id),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;
    use crate::ledger::Payout;

    const COIN: u64 = 100_000_000;
    const POOL: &str = "pool";

    fn block(height: u32, payouts: &[(&str, u64)]) -> BlockEntry {
        BlockEntry {
            height,
            hash: format!("h{height}"),
            reward: payouts.iter().map(|p| p.1).sum(),
            finder: "x".into(),
            time: 1,
            payouts: payouts
                .iter()
                .map(|(a, u)| Payout {
                    address: (*a).to_owned(),
                    units: *u,
                })
                .collect(),
        }
    }

    /// A chain whose active blocks are `h<height>` up to `tip`, except `forked` heights.
    struct FakeChain {
        tip: u32,
        forked: Vec<u32>,
    }

    impl Chain for FakeChain {
        fn tip(&self) -> Result<u32, String> {
            Ok(self.tip)
        }
        fn hash_at(&self, h: u32) -> Result<Option<String>, String> {
            Ok((h <= self.tip).then(|| {
                if self.forked.contains(&h) {
                    "other".to_owned()
                } else {
                    format!("h{h}")
                }
            }))
        }
    }

    #[derive(Default)]
    struct FakeWallet {
        calls: RefCell<Vec<String>>,
        broadcasts: RefCell<VecDeque<Result<String, BroadcastError>>>,
        states: RefCell<VecDeque<TxState>>,
        signed: RefCell<u32>,
    }

    impl PayWallet for &FakeWallet {
        fn prepare(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("prepare".into());
            Ok(())
        }
        fn create_signed(&self, outputs: &BTreeMap<String, u64>) -> Result<Signed, String> {
            *self.signed.borrow_mut() += 1;
            self.calls
                .borrow_mut()
                .push(format!("sign {}", outputs.len()));
            let n = *self.signed.borrow();
            Ok(Signed {
                txid: format!("tx{n}"),
                pslt: format!("pslt{n}"),
            })
        }
        fn broadcast(&self, pslt: &str) -> Result<String, BroadcastError> {
            self.calls.borrow_mut().push(format!("broadcast {pslt}"));
            self.broadcasts
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Ok("sent".into()))
        }
        fn tx_state(&self, _: &str) -> Result<TxState, String> {
            Ok(self
                .states
                .borrow_mut()
                .pop_front()
                .unwrap_or(TxState::Mempool))
        }
    }

    struct Env {
        dir: tempfile::TempDir,
        wallet: FakeWallet,
    }

    impl Env {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
                wallet: FakeWallet::default(),
            }
        }

        fn cfg(&self, mode: Mode) -> PayoutConfig {
            PayoutConfig {
                mode,
                pool_address: POOL.into(),
                threshold: 10 * COIN,
                batch_cap: 1_000 * COIN,
                max_outputs: 50,
                daily_limit: 10_000 * COIN,
                maturity: 100,
                kill_file: self.dir.path().join("payouts.stop"),
            }
        }

        fn payer(&self, cfg: PayoutConfig, tip: u32) -> Payer<FakeChain, &FakeWallet> {
            Payer::new(
                cfg,
                &self.dir.path().join("payouts.jsonl"),
                FakeChain {
                    tip,
                    forked: vec![],
                },
                &self.wallet,
            )
            .unwrap()
        }
    }

    /// Two mature blocks: a is owed 60, b 5, c 30, and the pool's own fee 10.
    fn blocks() -> Vec<BlockEntry> {
        vec![
            block(
                1,
                &[
                    ("a", 40 * COIN),
                    ("b", 3 * COIN),
                    ("pool", 5 * COIN),
                    ("c", 2 * COIN),
                ],
            ),
            block(
                2,
                &[
                    ("a", 20 * COIN),
                    ("b", 2 * COIN),
                    ("pool", 5 * COIN),
                    ("c", 28 * COIN),
                ],
            ),
        ]
    }

    #[test]
    fn off_is_the_default_and_touches_nothing() {
        let env = Env::new();
        assert_eq!(Mode::default(), Mode::Off);
        let mut p = env.payer(env.cfg(Mode::Off), 500);
        assert_eq!(p.round(&blocks(), 1_000).unwrap(), Round::Off);
        assert!(env.wallet.calls.borrow().is_empty());
        assert!(!env.dir.path().join("payouts.jsonl").exists());
        assert_eq!("dry-run".parse::<Mode>(), Ok(Mode::DryRun));
        assert!("yes".parse::<Mode>().is_err());
    }

    #[test]
    fn it_pays_what_passes_the_threshold_and_never_the_pools_own_address() {
        let env = Env::new();
        let mut p = env.payer(env.cfg(Mode::On), 500);
        let Round::Paid(1, plan) = p.round(&blocks(), 1_000).unwrap() else {
            panic!("not paid");
        };
        // a 60 and c 30; b has 5, below the threshold of 10; the pool's 10 is its own fee.
        assert_eq!(
            plan,
            BTreeMap::from([("a".to_owned(), 60 * COIN), ("c".to_owned(), 30 * COIN)])
        );
        assert_eq!(
            *env.wallet.calls.borrow(),
            ["prepare", "sign 2", "broadcast pslt1"]
        );
        let j = &p.journal().batches()[0];
        assert_eq!((j.state, j.txid.as_str()), (BatchState::Sent, "tx1"));
        // What is paid is not owed again; one batch at a time.
        assert_eq!(p.round(&blocks(), 1_001).unwrap(), Round::InFlight(1));
        assert_eq!(p.owed(&blocks()).unwrap().get("a"), None);
        assert_eq!(p.owed(&blocks()).unwrap().get("b"), Some(&(5 * COIN)));
    }

    #[test]
    fn only_mature_blocks_in_the_active_chain_count() {
        let env = Env::new();
        let bs = vec![
            block(1, &[("a", 50 * COIN)]),   // mature
            block(50, &[("b", 50 * COIN)]),  // forked off
            block(450, &[("c", 50 * COIN)]), // tip 500: 51 deep, immature
            block(600, &[("d", 50 * COIN)]), // beyond the tip
        ];
        let mut p = env.payer(env.cfg(Mode::On), 500);
        p.chain.forked = vec![50];
        let owed = p.owed(&bs).unwrap();
        assert_eq!(owed.keys().collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn the_caps_hold_back_what_does_not_fit() {
        let env = Env::new();
        let mut cfg = env.cfg(Mode::On);
        cfg.batch_cap = 70 * COIN;
        cfg.max_outputs = 2;
        let mut p = env.payer(cfg, 500);
        let bs = vec![block(
            1,
            &[
                ("a", 50 * COIN),
                ("b", 40 * COIN),
                ("c", 30 * COIN),
                ("d", 20 * COIN),
            ],
        )];
        let Round::Paid(_, plan) = p.round(&bs, 1_000).unwrap() else {
            panic!("not paid");
        };
        // The batch cap of 70: a (50) and what is left for b (20); the rest waits.
        assert_eq!(
            plan,
            BTreeMap::from([("a".to_owned(), 50 * COIN), ("b".to_owned(), 20 * COIN)])
        );
        assert_eq!(p.owed(&bs).unwrap().get("b"), Some(&(20 * COIN)));
    }

    #[test]
    fn at_most_the_daily_limit_is_paid_in_any_24_hours() {
        let env = Env::new();
        let mut cfg = env.cfg(Mode::On);
        cfg.daily_limit = 80 * COIN;
        let mut p = env.payer(cfg, 500);
        let bs = vec![block(
            1,
            &[("a", 50 * COIN), ("b", 40 * COIN), ("c", 30 * COIN)],
        )];
        let Round::Paid(1, first) = p.round(&bs, 1_000).unwrap() else {
            panic!()
        };
        assert_eq!(first.values().sum::<u64>(), 80 * COIN, "a 50 and 30 of b");
        env.wallet.states.borrow_mut().push_back(TxState::Confirmed);
        assert_eq!(
            p.round(&bs, 2_000).unwrap(),
            Round::Settled(1, BatchState::Confirmed)
        );
        // The window is full: nothing more for a day.
        assert_eq!(p.round(&bs, 3_000).unwrap(), Round::Nothing);
        assert_eq!(
            p.round(&bs, 999 + DAY_SECS).unwrap(),
            Round::Nothing,
            "a day to the second"
        );
        let Round::Paid(2, second) = p.round(&bs, 1_000 + DAY_SECS).unwrap() else {
            panic!("a day later")
        };
        assert_eq!(
            second.values().sum::<u64>(),
            40 * COIN,
            "what was left: 10 of b and c's 30"
        );
    }

    #[test]
    fn a_dry_run_says_what_it_would_pay_and_sends_nothing() {
        let env = Env::new();
        let mut p = env.payer(env.cfg(Mode::DryRun), 500);
        let Round::DryRun(plan) = p.round(&blocks(), 1_000).unwrap() else {
            panic!()
        };
        assert_eq!(plan.len(), 2);
        assert!(
            env.wallet.calls.borrow().is_empty(),
            "the wallet is never asked"
        );
        assert_eq!(p.journal().batches(), []);
        // The plan is written once, not every round.
        p.round(&blocks(), 1_100).unwrap();
        let text = std::fs::read_to_string(env.dir.path().join("payouts.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        let rec: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(rec["dry_run"]["total"], 90 * COIN);
        assert_eq!(rec["dry_run"]["outputs"]["a"], 60 * COIN);
        // It is still unpaid when the mode turns on, and a restart reads the same journal.
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert!(matches!(
            p.round(&blocks(), 1_200).unwrap(),
            Round::Paid(1, _)
        ));
    }

    #[test]
    fn the_kill_file_stops_everything_at_once_and_deleting_it_goes_on() {
        let env = Env::new();
        let mut p = env.payer(env.cfg(Mode::On), 500);
        std::fs::write(env.dir.path().join("payouts.stop"), "").unwrap();
        assert_eq!(p.round(&blocks(), 1_000).unwrap(), Round::Killed);
        assert!(env.wallet.calls.borrow().is_empty());
        std::fs::remove_file(env.dir.path().join("payouts.stop")).unwrap();
        assert!(matches!(
            p.round(&blocks(), 1_001).unwrap(),
            Round::Paid(..)
        ));
        // Killed while a batch is half done: not even its broadcast is retried.
        let bs = vec![block(1, &[("z", 50 * COIN)])];
        let env2 = Env::new();
        let mut p2 = env2.payer(env2.cfg(Mode::On), 500);
        env2.wallet
            .broadcasts
            .borrow_mut()
            .push_back(Err(BroadcastError::Unknown("timeout".into())));
        assert!(matches!(p2.round(&bs, 1_000).unwrap(), Round::Paid(1, _)));
        assert_eq!(p2.journal().batches()[0].state, BatchState::Prepared);
        let calls = env2.wallet.calls.borrow().len();
        std::fs::write(env2.dir.path().join("payouts.stop"), "").unwrap();
        assert_eq!(p2.round(&bs, 1_100).unwrap(), Round::Killed);
        assert_eq!(env2.wallet.calls.borrow().len(), calls);
    }

    #[test]
    fn a_batch_is_journaled_before_it_is_sent_and_never_paid_twice_after_a_crash() {
        let env = Env::new();
        // The broadcast has no answer: the batch stays "prepared", counted as paid.
        env.wallet
            .broadcasts
            .borrow_mut()
            .push_back(Err(BroadcastError::Unknown("timeout".into())));
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert!(matches!(
            p.round(&blocks(), 1_000).unwrap(),
            Round::Paid(1, _)
        ));
        assert_eq!(p.journal().batches()[0].state, BatchState::Prepared);
        drop(p);
        // The pool restarts: the journal says a batch is out and the wallet does not know it, so it
        // sends the same transaction again and signs nothing new.
        env.wallet.states.borrow_mut().push_back(TxState::Unknown);
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert_eq!(p.journal().batches().len(), 1);
        assert_eq!(p.round(&blocks(), 1_100).unwrap(), Round::InFlight(1));
        assert_eq!(*env.wallet.signed.borrow(), 1, "signed once");
        let sent: Vec<String> = env
            .wallet
            .calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("broadcast"))
            .cloned()
            .collect();
        assert_eq!(sent, ["broadcast pslt1", "broadcast pslt1"]);
        assert_eq!(p.journal().batches()[0].state, BatchState::Sent);
        assert_eq!(p.owed(&blocks()).unwrap().get("a"), None, "not owed again");
    }

    #[test]
    fn a_batch_the_node_refuses_is_owed_again_and_one_that_vanishes_is_sent_again() {
        let env = Env::new();
        env.wallet
            .broadcasts
            .borrow_mut()
            .push_back(Err(BroadcastError::Rejected("-26: fee too low".into())));
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert!(matches!(
            p.round(&blocks(), 1_000).unwrap(),
            Round::Paid(1, _)
        ));
        assert_eq!(p.journal().batches()[0].state, BatchState::Abandoned);
        assert_eq!(p.owed(&blocks()).unwrap().get("a"), Some(&(60 * COIN)));
        assert_eq!(
            p.journal().paid_in_a_day(1_000),
            0,
            "a refused batch is not in the daily total"
        );
        // The next round pays them, as batch 2.
        assert!(matches!(
            p.round(&blocks(), 1_001).unwrap(),
            Round::Paid(2, _)
        ));
        // Sent, then not found anywhere: left alone for ten minutes, then the same transaction
        // goes out again.
        env.wallet
            .states
            .borrow_mut()
            .extend([TxState::Unknown, TxState::Unknown]);
        assert_eq!(p.round(&blocks(), 1_100).unwrap(), Round::InFlight(2));
        let before = env
            .wallet
            .calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("broadcast"))
            .count();
        assert_eq!(
            p.round(&blocks(), 1_001 + REBROADCAST_SECS).unwrap(),
            Round::InFlight(2)
        );
        let after = env
            .wallet
            .calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("broadcast"))
            .count();
        assert_eq!(after, before + 1);
        assert_eq!(*env.wallet.signed.borrow(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_kill_file_that_cannot_be_looked_for_stops_payouts() {
        use std::os::unix::fs::PermissionsExt as _;
        let env = Env::new();
        let locked = env.dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        let mut cfg = env.cfg(Mode::On);
        cfg.kill_file = locked.join("payouts.stop");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut p = env.payer(cfg, 500);
        let r = p.round(&blocks(), 1_000);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(r.as_ref().is_err_and(|e| e.contains("kill file")), "{r:?}");
        assert!(
            env.wallet.calls.borrow().is_empty(),
            "the wallet is not asked"
        );
    }

    fn broadcasts(w: &FakeWallet) -> usize {
        w.calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("broadcast"))
            .count()
    }

    #[test]
    fn a_batch_whose_first_send_had_no_answer_is_never_paid_twice() {
        // The first broadcast times out, but the transaction went out and confirmed. The payee of
        // output 0 spends it before the next round, so the node refuses the same transaction as
        // spending missing inputs (-25). The batch may have been paid: its amounts must not be owed
        // again, and no second batch may pay them.
        let env = Env::new();
        env.wallet.broadcasts.borrow_mut().extend([
            Err(BroadcastError::Unknown("timeout".into())),
            Err(BroadcastError::Rejected("-25: missing inputs".into())),
        ]);
        // The wallet has not seen it yet.
        env.wallet.states.borrow_mut().push_back(TxState::Unknown);
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert!(matches!(
            p.round(&blocks(), 1_000).unwrap(),
            Round::Paid(1, _)
        ));
        p.round(&blocks(), 1_600).unwrap();
        assert_ne!(p.journal().batches()[0].state, BatchState::Abandoned);
        assert_eq!(p.owed(&blocks()).unwrap().get("a"), None, "not owed again");
        assert_eq!(p.owed(&blocks()).unwrap().get("c"), None, "not owed again");
        for t in [2_200, 2_800, 3_400] {
            assert!(
                !matches!(p.round(&blocks(), t).unwrap(), Round::Paid(..)),
                "paid again at {t}"
            );
        }
        assert_eq!(*env.wallet.signed.borrow(), 1, "signed once");
        // A restart reads the same journal and does not pay it again either.
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert_eq!(p.owed(&blocks()).unwrap().get("a"), None);
        assert!(!matches!(
            p.round(&blocks(), 4_000).unwrap(),
            Round::Paid(..)
        ));
        assert_eq!(*env.wallet.signed.borrow(), 1);
    }

    #[test]
    fn a_batch_whose_send_had_no_answer_is_looked_up_before_it_is_sent_again() {
        let env = Env::new();
        env.wallet
            .broadcasts
            .borrow_mut()
            .push_back(Err(BroadcastError::Unknown("timeout".into())));
        let mut p = env.payer(env.cfg(Mode::On), 500);
        assert!(matches!(
            p.round(&blocks(), 1_000).unwrap(),
            Round::Paid(1, _)
        ));
        assert_eq!(broadcasts(&env.wallet), 1);
        // The wallet sees it confirmed: settled, not sent again.
        env.wallet.states.borrow_mut().push_back(TxState::Confirmed);
        assert_eq!(
            p.round(&blocks(), 1_600).unwrap(),
            Round::Settled(1, BatchState::Confirmed)
        );
        assert_eq!(broadcasts(&env.wallet), 1, "not sent again");
        // In the mempool: it was sent, and it is not sent again either.
        let env = Env::new();
        env.wallet
            .broadcasts
            .borrow_mut()
            .push_back(Err(BroadcastError::Unknown("timeout".into())));
        let mut p = env.payer(env.cfg(Mode::On), 500);
        p.round(&blocks(), 1_000).unwrap();
        env.wallet.states.borrow_mut().push_back(TxState::Mempool);
        assert_eq!(p.round(&blocks(), 1_600).unwrap(), Round::InFlight(1));
        assert_eq!(broadcasts(&env.wallet), 1, "not sent again");
        assert_eq!(p.journal().batches()[0].state, BatchState::Sent);
    }

    #[test]
    fn a_batch_refused_after_a_send_counts_against_the_daily_limit_until_it_is_resolved() {
        let env = Env::new();
        let mut cfg = env.cfg(Mode::On);
        cfg.daily_limit = 100 * COIN;
        // Batch 1 (a 60, c 30) is sent, vanishes from the wallet, and its resend is refused.
        env.wallet.broadcasts.borrow_mut().extend([
            Ok("sent".into()),
            Err(BroadcastError::Rejected("-25: missing inputs".into())),
        ]);
        env.wallet.states.borrow_mut().push_back(TxState::Unknown);
        let mut p = env.payer(cfg.clone(), 500);
        assert!(matches!(
            p.round(&blocks(), 1_000).unwrap(),
            Round::Paid(1, _)
        ));
        p.round(&blocks(), 1_000 + REBROADCAST_SECS).unwrap();
        let b = &p.journal().batches()[0];
        assert_eq!(b.state, BatchState::Unresolved);
        // Two days later it still counts against the limit, and it is not owed again.
        let later = 1_000 + 2 * DAY_SECS;
        env.wallet.states.borrow_mut().push_back(TxState::Unknown);
        assert_eq!(p.journal().paid_in_a_day(later), 90 * COIN);
        let more = vec![
            block(1, &[("a", 60 * COIN), ("c", 30 * COIN)]),
            block(2, &[("d", 50 * COIN)]),
        ];
        let Round::Paid(2, plan) = p.round(&more, later).unwrap() else {
            panic!("d is owed and fits");
        };
        assert_eq!(
            plan,
            BTreeMap::from([("d".to_owned(), 10 * COIN)]),
            "only the 10 left of the 100 limit"
        );
        // The wallet finds it confirmed at last: resolved, and only the day's window counts it.
        env.wallet
            .states
            .borrow_mut()
            .extend([TxState::Confirmed, TxState::Confirmed]);
        p.round(&more, later + 1).unwrap();
        assert_eq!(p.journal().batches()[0].state, BatchState::Confirmed);
        // A restart reads the same states from the journal.
        let p = env.payer(cfg, 500);
        assert_eq!(p.journal().batches()[0].state, BatchState::Confirmed);
        assert_eq!(p.journal().paid_in_a_day(later + 1), 10 * COIN);
    }

    #[test]
    fn a_journal_that_is_not_a_journal_stops_the_payer() {
        let env = Env::new();
        let path = env.dir.path().join("payouts.jsonl");
        std::fs::write(&path, "{\"batch\":1,\"state\":\"sent\",\"time\":1}\n").unwrap();
        assert!(Journal::open(&path).unwrap_err().contains("line 1"));
        std::fs::write(&path, "not json\n").unwrap();
        assert!(Journal::open(&path).is_err());
    }
}
