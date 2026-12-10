//! The faucet's state in redb, so a restart neither resets the limits nor pays twice.
//!
//! - `claims`: every accepted claim by id (ascending, so also by time), as JSON.
//! - `queue`: the ids of claims not yet paid (queued or in the pending batch).
//! - `limits`: per address, per client network (IPv4 address, IPv6 /64) and per wider IPv6
//!   network (/48), the times of its claims inside the window; and per IPv4 /24, IPv6 /40 and
//!   IPv6 /32, the times of its claims inside the budget's hour, each held to a share of the
//!   hourly budget ([`Limits::share_claims`]).
//! - `meta`: the next claim id, and the **pending batch**: a signed transaction written here
//!   *before* it is broadcast, kept until a block holds it. After a crash it is broadcast again
//!   (the same transaction, so it can confirm at most once) or found in the wallet. Its claims are
//!   only ever put in a replacement that spends every coin it spends (so at most one of them can
//!   confirm), never in an unrelated transaction.
//!
//! A claim is checked against the limits and recorded in one write transaction.

use std::net::IpAddr;
use std::path::Path;

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde_json::{Value, json};

const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const CLAIMS: TableDefinition<'_, u64, &[u8]> = TableDefinition::new("claims");
const QUEUE: TableDefinition<'_, u64, ()> = TableDefinition::new("queue");
const LIMITS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("limits");

const NEXT_ID: &str = "next_id";
const BATCH: &str = "batch";
const SCHEMA: &str = "schema";
const SCHEMA_VERSION: u64 = 1;

/// The budget window: one hour.
pub const BUDGET_WINDOW: u64 = 3_600;

/// What can go wrong with the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The database failed.
    #[error("faucet database: {0}")]
    Db(String),
    /// A record does not decode.
    #[error("faucet database is inconsistent: {0}")]
    Corrupt(String),
}

macro_rules! db_errors {
    ($($t:ty),*) => {$(
        impl From<$t> for StoreError {
            fn from(e: $t) -> Self {
                Self::Db(e.to_string())
            }
        }
    )*};
}

db_errors!(
    redb::Error,
    redb::DatabaseError,
    redb::TransactionError,
    redb::TableError,
    redb::StorageError,
    redb::CommitError
);

/// Store result.
pub type Result<T> = std::result::Result<T, StoreError>;

fn corrupt(what: impl std::fmt::Display) -> StoreError {
    StoreError::Corrupt(what.to_string())
}

/// What a claim may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Units paid per claim.
    pub amount: u64,
    /// Claims per address per window.
    pub per_address: u32,
    /// Claims per client network (IPv4 address, IPv6 /64) per window.
    pub per_ip: u32,
    /// Claims per IPv6 /48 per window, whichever of its /64s they come from: one holder of a
    /// /48 has 65,536 /64s. IPv4 addresses are counted by `per_ip` alone.
    pub per_ip48: u32,
    /// The window of the two limits above (seconds).
    pub window: u64,
    /// Units all claims together may take per hour.
    pub hourly_budget: u64,
    /// Percent of the hourly budget the claims of one IPv4 /24 may take in an hour (1 to 100):
    /// one holder of a /24 has 256 addresses, each with its own `per_ip`.
    pub share_v4_24: u8,
    /// Percent of the hourly budget the claims of one IPv6 /40 may take in an hour (1 to 100).
    pub share_v6_40: u8,
    /// Percent of the hourly budget the claims of one IPv6 /32 may take in an hour (1 to 100).
    pub share_v6_32: u8,
}

/// The default share of the hourly budget one IPv4 /24 may take.
pub const DEFAULT_SHARE_V4_24: u8 = 10;
/// The default share of the hourly budget one IPv6 /40 may take.
pub const DEFAULT_SHARE_V6_40: u8 = 10;
/// The default share of the hourly budget one IPv6 /32 may take.
pub const DEFAULT_SHARE_V6_32: u8 = 25;

impl Limits {
    /// Claims one network may make in an hour when it may take `percent` of the hourly budget:
    /// the claims of `amount` that fit in that share, and at least one.
    pub fn share_claims(&self, percent: u8) -> u32 {
        let share = u128::from(self.hourly_budget)
            .saturating_mul(u128::from(percent.min(100)))
            .checked_div(100)
            .unwrap_or(0);
        let claims = share.checked_div(u128::from(self.amount)).unwrap_or(0);
        u32::try_from(claims).unwrap_or(u32::MAX).max(1)
    }

    /// The wider networks `ip` shares a part of the hourly budget with, as limit keys, with the
    /// claims each may make in an hour: its IPv4 /24 (also for IPv4-mapped IPv6), or its IPv6 /40
    /// and /32.
    fn share_keys(&self, ip: IpAddr) -> Vec<(Vec<u8>, u32)> {
        let share = |net: IpAddr, bits: u8, percent: u8| {
            (
                format!("s:{net}/{bits}").into_bytes(),
                self.share_claims(percent),
            )
        };
        match ip.to_canonical() {
            IpAddr::V4(v4) => vec![share(
                IpAddr::V4(std::net::Ipv4Addr::from(u32::from(v4) & !0xff)),
                24,
                self.share_v4_24,
            )],
            IpAddr::V6(v6) => {
                let bits = u128::from(v6);
                vec![
                    share(
                        IpAddr::V6(std::net::Ipv6Addr::from(bits & !(u128::MAX >> 40))),
                        40,
                        self.share_v6_40,
                    ),
                    share(
                        IpAddr::V6(std::net::Ipv6Addr::from(bits & !(u128::MAX >> 32))),
                        32,
                        self.share_v6_32,
                    ),
                ]
            }
        }
    }
}

/// Where a claim is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimStatus {
    /// Waiting for the next batch.
    Queued,
    /// In a signed transaction, broadcast or being broadcast, that no block holds yet.
    Sending,
    /// In a transaction a block holds (as the faucet's wallet saw it).
    Paid,
}

impl ClaimStatus {
    /// The name the API uses.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Paid => "paid",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Self::Queued, Self::Sending, Self::Paid]
            .into_iter()
            .find(|c| c.name() == s)
    }
}

/// An accepted claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// Its id.
    pub id: u64,
    /// The address paid (lowercase).
    pub address: String,
    /// Units.
    pub amount: u64,
    /// When it was accepted (Unix seconds).
    pub created: u64,
    /// Where it is.
    pub status: ClaimStatus,
    /// The paying transaction, once there is one.
    pub txid: Option<String>,
}

impl Claim {
    fn to_bytes(&self) -> Vec<u8> {
        json!({
            "id": self.id,
            "address": self.address,
            "amount": self.amount,
            "created": self.created,
            "status": self.status.name(),
            "txid": self.txid,
        })
        .to_string()
        .into_bytes()
    }

    fn from_bytes(b: &[u8]) -> Result<Self> {
        let v: Value = serde_json::from_slice(b).map_err(corrupt)?;
        let num = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| corrupt(format!("claim without {k}")))
        };
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .ok_or_else(|| corrupt(format!("claim without {k}")))
        };
        Ok(Self {
            id: num("id")?,
            address: text("address")?.to_owned(),
            amount: num("amount")?,
            created: num("created")?,
            status: ClaimStatus::parse(text("status")?)
                .ok_or_else(|| corrupt("claim with an unknown status"))?,
            txid: v.get("txid").and_then(Value::as_str).map(str::to_owned),
        })
    }
}

/// A signed transaction paying some claims, recorded before it is broadcast.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Batch {
    /// Its txid (the latest version's).
    pub txid: String,
    /// The signed PSLT (base64), from which the wallet service finalizes and broadcasts it.
    pub pslt: String,
    /// The claims it pays.
    pub claims: Vec<u64>,
    /// When it was signed.
    pub created: u64,
    /// Broadcasts of this version the node refused so far (after two, it is replaced).
    pub rejections: u32,
    /// Txids of earlier versions it replaced, oldest first. Each version spends every coin the
    /// one before it spent, so at most one of them can ever confirm, and any of them pays the
    /// same claims.
    pub replaced: Vec<String>,
    /// The latest version's fee rate (units/vB) as the wallet chose it, when known.
    pub fee_rate: Option<u64>,
    /// When the latest version was signed (Unix seconds; `created` for the first).
    pub sent: u64,
}

impl Batch {
    /// Every version's txid: the latest first.
    pub fn txids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.txid.as_str()).chain(self.replaced.iter().rev().map(String::as_str))
    }

    fn to_bytes(&self) -> Vec<u8> {
        json!({
            "txid": self.txid,
            "pslt": self.pslt,
            "claims": self.claims,
            "created": self.created,
            "rejections": self.rejections,
            "replaced": self.replaced,
            "fee_rate": self.fee_rate,
            "sent": self.sent,
        })
        .to_string()
        .into_bytes()
    }

    fn from_bytes(b: &[u8]) -> Result<Self> {
        let v: Value = serde_json::from_slice(b).map_err(corrupt)?;
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| corrupt(format!("batch without {k}")))
        };
        let created = v.get("created").and_then(Value::as_u64).unwrap_or(0);
        Ok(Self {
            txid: text("txid")?,
            pslt: text("pslt")?,
            claims: v
                .get("claims")
                .and_then(Value::as_array)
                .ok_or_else(|| corrupt("batch without claims"))?
                .iter()
                .map(|c| c.as_u64().ok_or_else(|| corrupt("bad claim id in batch")))
                .collect::<Result<_>>()?,
            created,
            rejections: v
                .get("rejections")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
            replaced: match v.get("replaced") {
                None | Some(Value::Null) => Vec::new(),
                Some(r) => r
                    .as_array()
                    .ok_or_else(|| corrupt("bad replaced list in batch"))?
                    .iter()
                    .map(|t| {
                        t.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| corrupt("bad replaced txid in batch"))
                    })
                    .collect::<Result<_>>()?,
            },
            // Records written before these fields: rate unknown, the latest version as old as
            // the batch.
            fee_rate: v.get("fee_rate").and_then(Value::as_u64),
            sent: v.get("sent").and_then(Value::as_u64).unwrap_or(created),
        })
    }
}

/// Why a claim was refused by the limits. Each says when it would next be accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The address has had its claims for this window.
    Address {
        /// Seconds until it may claim again.
        retry_after: u64,
    },
    /// The client's network has had its claims for this window.
    Network {
        /// Seconds until it may claim again.
        retry_after: u64,
    },
    /// The client's wider network (IPv4 /24, IPv6 /40 or /32) has had its share of the hourly
    /// budget.
    Share {
        /// Seconds until it may claim again.
        retry_after: u64,
    },
    /// This hour's budget is spent.
    Budget {
        /// Seconds until enough of it is free again.
        retry_after: u64,
    },
}

/// Counts for the status page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// Claims waiting or being sent.
    pub unpaid: u64,
    /// Units claimed in the last hour.
    pub claimed_last_hour: u64,
}

/// The bucket a client counts against: IPv4 (also IPv4-mapped IPv6) as it is, IPv6 by /64.
pub fn network_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(std::net::Ipv6Addr::from(
            u128::from(v6) & !u128::from(u64::MAX),
        )),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// The wider network an IPv6 client counts against too: its /48. `None` for IPv4 (also
/// IPv4-mapped IPv6), whose address is its network.
pub fn wide_network_key(ip: IpAddr) -> Option<IpAddr> {
    match ip.to_canonical() {
        IpAddr::V6(v6) => Some(IpAddr::V6(std::net::Ipv6Addr::from(
            u128::from(v6) & !(u128::MAX >> 48),
        ))),
        IpAddr::V4(_) => None,
    }
}

fn address_key(address: &str) -> Vec<u8> {
    let mut k = b"a:".to_vec();
    k.extend_from_slice(address.as_bytes());
    k
}

fn network_limit_key(ip: IpAddr) -> Vec<u8> {
    let mut k = b"n:".to_vec();
    k.extend_from_slice(network_key(ip).to_string().as_bytes());
    k
}

fn wide_network_limit_key(net: IpAddr) -> Vec<u8> {
    let mut k = b"w:".to_vec();
    k.extend_from_slice(net.to_string().as_bytes());
    k
}

fn times(bytes: &[u8]) -> Vec<u64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_le_bytes(*c))
        .collect()
}

fn times_bytes(t: &[u64]) -> Vec<u8> {
    t.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// The faucet's database.
pub struct Store {
    db: Database,
}

type Limit<'t> = redb::Table<'t, &'static [u8], &'static [u8]>;

/// The times in `key`'s list still inside `window` at `now`, and whether one more fits under
/// `max`; when it does not, also the seconds until the oldest leaves the window.
fn check_limit(
    table: &Limit<'_>,
    key: &[u8],
    max: u32,
    window: u64,
    now: u64,
) -> Result<(Vec<u64>, Option<u64>)> {
    let mut list = table.get(key)?.map_or_default(|g| times(g.value()));
    list.retain(|t| t.saturating_add(window) > now);
    list.sort_unstable();
    let full = u32::try_from(list.len()).unwrap_or(u32::MAX) >= max;
    let retry = full.then(|| {
        list.first()
            .map_or(window, |t| t.saturating_add(window).saturating_sub(now))
            .max(1)
    });
    Ok((list, retry))
}

impl Store {
    /// Open or create the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::create(path)?;
        let tx = db.begin_write()?;
        {
            let mut meta = tx.open_table(META)?;
            let schema = meta
                .get(SCHEMA)?
                .and_then(|g| g.value().try_into().ok().map(u64::from_le_bytes));
            match schema {
                None => {
                    meta.insert(SCHEMA, SCHEMA_VERSION.to_le_bytes().as_slice())?;
                }
                Some(SCHEMA_VERSION) => {}
                Some(v) => return Err(corrupt(format!("unknown schema version {v}"))),
            }
            tx.open_table(CLAIMS)?;
            tx.open_table(QUEUE)?;
            tx.open_table(LIMITS)?;
        }
        tx.commit()?;
        Ok(Self { db })
    }

    /// Check `address` and `ip` against `limits` at `now` and, if they allow it, record a claim
    /// of `limits.amount` and queue it.
    pub fn claim(
        &self,
        address: &str,
        ip: IpAddr,
        limits: &Limits,
        now: u64,
    ) -> Result<std::result::Result<Claim, Refusal>> {
        let tx = self.db.begin_write()?;
        let claim = {
            let mut meta = tx.open_table(META)?;
            let mut claims = tx.open_table(CLAIMS)?;
            let mut queue = tx.open_table(QUEUE)?;
            let mut lim = tx.open_table(LIMITS)?;

            let akey = address_key(address);
            let (mut a_list, a_full) =
                check_limit(&lim, &akey, limits.per_address, limits.window, now)?;
            if let Some(retry_after) = a_full {
                return Ok(Err(Refusal::Address { retry_after }));
            }
            let nkey = network_limit_key(ip);
            let (mut n_list, n_full) = check_limit(&lim, &nkey, limits.per_ip, limits.window, now)?;
            if let Some(retry_after) = n_full {
                return Ok(Err(Refusal::Network { retry_after }));
            }
            let wide = match wide_network_key(ip).map(wide_network_limit_key) {
                Some(wkey) => {
                    let (list, full) =
                        check_limit(&lim, &wkey, limits.per_ip48, limits.window, now)?;
                    if let Some(retry_after) = full {
                        return Ok(Err(Refusal::Network { retry_after }));
                    }
                    Some((wkey, list))
                }
                None => None,
            };
            if let Some(retry_after) = budget_wait(&claims, limits, now)? {
                return Ok(Err(Refusal::Budget { retry_after }));
            }
            // Within the budget, a wider network's share of it.
            let mut shares = Vec::new();
            for (skey, max) in limits.share_keys(ip) {
                let (list, full) = check_limit(&lim, &skey, max, BUDGET_WINDOW, now)?;
                if let Some(retry_after) = full {
                    return Ok(Err(Refusal::Share { retry_after }));
                }
                shares.push((skey, list));
            }

            let id = meta
                .get(NEXT_ID)?
                .and_then(|g| g.value().try_into().ok().map(u64::from_le_bytes))
                .unwrap_or(1);
            meta.insert(NEXT_ID, id.saturating_add(1).to_le_bytes().as_slice())?;
            let claim = Claim {
                id,
                address: address.to_owned(),
                amount: limits.amount,
                created: now,
                status: ClaimStatus::Queued,
                txid: None,
            };
            claims.insert(id, claim.to_bytes().as_slice())?;
            queue.insert(id, ())?;
            a_list.push(now);
            n_list.push(now);
            lim.insert(akey.as_slice(), times_bytes(&a_list).as_slice())?;
            lim.insert(nkey.as_slice(), times_bytes(&n_list).as_slice())?;
            if let Some((wkey, mut w_list)) = wide {
                w_list.push(now);
                lim.insert(wkey.as_slice(), times_bytes(&w_list).as_slice())?;
            }
            for (skey, mut s_list) in shares {
                s_list.push(now);
                lim.insert(skey.as_slice(), times_bytes(&s_list).as_slice())?;
            }
            claim
        };
        tx.commit()?;
        Ok(Ok(claim))
    }

    /// A claim by id.
    pub fn get(&self, id: u64) -> Result<Option<Claim>> {
        let tx = self.db.begin_read()?;
        let claims = tx.open_table(CLAIMS)?;
        claims
            .get(id)?
            .map(|g| Claim::from_bytes(g.value()))
            .transpose()
    }

    /// Up to `max` queued claims, oldest first (claims of the pending batch are not queued).
    pub fn queued(&self, max: usize) -> Result<Vec<Claim>> {
        let tx = self.db.begin_read()?;
        let queue = tx.open_table(QUEUE)?;
        let claims = tx.open_table(CLAIMS)?;
        let mut out = Vec::new();
        for entry in queue.iter()? {
            if out.len() >= max {
                break;
            }
            let (id, ()) = entry.map(|(k, v)| (k.value(), v.value()))?;
            let c = claims
                .get(id)?
                .map(|g| Claim::from_bytes(g.value()))
                .transpose()?
                .ok_or_else(|| corrupt(format!("queued claim {id} missing")))?;
            if c.status == ClaimStatus::Queued {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// The batch signed but not yet known to be accepted, if any.
    pub fn pending_batch(&self) -> Result<Option<Batch>> {
        let tx = self.db.begin_read()?;
        let meta = tx.open_table(META)?;
        meta.get(BATCH)?
            .map(|g| Batch::from_bytes(g.value()))
            .transpose()
    }

    fn set_status(
        claims: &mut redb::Table<'_, u64, &'static [u8]>,
        id: u64,
        status: ClaimStatus,
        txid: Option<&str>,
    ) -> Result<()> {
        let mut c = claims
            .get(id)?
            .map(|g| Claim::from_bytes(g.value()))
            .transpose()?
            .ok_or_else(|| corrupt(format!("claim {id} missing")))?;
        c.status = status;
        c.txid = txid.map(str::to_owned);
        claims.insert(id, c.to_bytes().as_slice())?;
        Ok(())
    }

    /// Record `batch` as pending and its claims as being sent. Refused while another batch is
    /// pending.
    pub fn begin_batch(&self, batch: &Batch) -> Result<()> {
        let tx = self.db.begin_write()?;
        {
            let mut meta = tx.open_table(META)?;
            if meta.get(BATCH)?.is_some() {
                return Err(corrupt("a batch is already pending"));
            }
            let mut claims = tx.open_table(CLAIMS)?;
            for id in &batch.claims {
                Self::set_status(&mut claims, *id, ClaimStatus::Sending, Some(&batch.txid))?;
            }
            meta.insert(BATCH, batch.to_bytes().as_slice())?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A block holds version `confirmed` of the pending batch: its claims are paid by it.
    pub fn finish_batch(&self, confirmed: &str) -> Result<Option<Batch>> {
        let tx = self.db.begin_write()?;
        let batch = {
            let mut meta = tx.open_table(META)?;
            let Some(batch) = meta
                .remove(BATCH)?
                .map(|g| Batch::from_bytes(g.value()))
                .transpose()?
            else {
                return Ok(None);
            };
            let mut claims = tx.open_table(CLAIMS)?;
            let mut queue = tx.open_table(QUEUE)?;
            for id in &batch.claims {
                Self::set_status(&mut claims, *id, ClaimStatus::Paid, Some(confirmed))?;
                queue.remove(*id)?;
            }
            batch
        };
        tx.commit()?;
        Ok(Some(batch))
    }

    /// Replace the pending batch's transaction with `txid` (`pslt`, at `fee_rate`, signed at
    /// `now`), which spends every coin the current one spends and pays the same claims: the old
    /// txid joins `replaced`, the refusal count starts again, and the claims show the new txid.
    pub fn replace_batch(
        &self,
        txid: &str,
        pslt: &str,
        fee_rate: Option<u64>,
        now: u64,
    ) -> Result<Option<Batch>> {
        let tx = self.db.begin_write()?;
        let batch = {
            let mut meta = tx.open_table(META)?;
            let Some(mut batch) = meta
                .get(BATCH)?
                .map(|g| Batch::from_bytes(g.value()))
                .transpose()?
            else {
                return Ok(None);
            };
            let old = std::mem::replace(&mut batch.txid, txid.to_owned());
            batch.replaced.push(old);
            pslt.clone_into(&mut batch.pslt);
            batch.rejections = 0;
            batch.fee_rate = fee_rate;
            batch.sent = now;
            let mut claims = tx.open_table(CLAIMS)?;
            for id in &batch.claims {
                Self::set_status(&mut claims, *id, ClaimStatus::Sending, Some(txid))?;
            }
            meta.insert(BATCH, batch.to_bytes().as_slice())?;
            batch
        };
        tx.commit()?;
        Ok(Some(batch))
    }

    /// Give up the pending batch: its claims go back to the queue. Only for the operator
    /// (`ltr-faucet --abandon-batch`), after checking that none of its versions can confirm;
    /// the payer itself never does this.
    pub fn abandon_batch(&self) -> Result<Option<Batch>> {
        let tx = self.db.begin_write()?;
        let batch = {
            let mut meta = tx.open_table(META)?;
            let Some(batch) = meta
                .remove(BATCH)?
                .map(|g| Batch::from_bytes(g.value()))
                .transpose()?
            else {
                return Ok(None);
            };
            let mut claims = tx.open_table(CLAIMS)?;
            for id in &batch.claims {
                Self::set_status(&mut claims, *id, ClaimStatus::Queued, None)?;
            }
            batch
        };
        tx.commit()?;
        Ok(Some(batch))
    }

    /// Record one more refused broadcast of the pending batch; returns the count.
    pub fn note_rejection(&self) -> Result<u32> {
        let tx = self.db.begin_write()?;
        let n = {
            let mut meta = tx.open_table(META)?;
            let Some(mut batch) = meta
                .get(BATCH)?
                .map(|g| Batch::from_bytes(g.value()))
                .transpose()?
            else {
                return Ok(0);
            };
            batch.rejections = batch.rejections.saturating_add(1);
            meta.insert(BATCH, batch.to_bytes().as_slice())?;
            batch.rejections
        };
        tx.commit()?;
        Ok(n)
    }

    /// Counts for the status page at `now`.
    pub fn counts(&self, now: u64) -> Result<Counts> {
        let tx = self.db.begin_read()?;
        let queue = tx.open_table(QUEUE)?;
        let claims = tx.open_table(CLAIMS)?;
        Ok(Counts {
            unpaid: queue.len()?,
            claimed_last_hour: claimed_since(&claims, budget_start(now))?
                .iter()
                .map(|(_, a)| *a)
                .sum(),
        })
    }

    /// Units claimed in the hour that ends at `now` (what the stamp difficulty follows).
    pub fn claimed_last_hour(&self, now: u64) -> Result<u64> {
        let tx = self.db.begin_read()?;
        let claims = tx.open_table(CLAIMS)?;
        Ok(claimed_since(&claims, budget_start(now))?
            .iter()
            .map(|(_, a)| *a)
            .sum())
    }

    /// Forget paid claims older than `keep` seconds, and limit entries that have left their
    /// window. Returns how many claims were removed.
    pub fn prune(&self, now: u64, keep: u64, window: u64) -> Result<usize> {
        let tx = self.db.begin_write()?;
        let removed = {
            let mut claims = tx.open_table(CLAIMS)?;
            let cutoff = now.saturating_sub(keep);
            let mut old = Vec::new();
            for entry in claims.iter()? {
                let (id, bytes) = entry?;
                let c = Claim::from_bytes(bytes.value())?;
                if c.created >= cutoff {
                    break;
                }
                if c.status == ClaimStatus::Paid {
                    old.push(id.value());
                }
            }
            for id in &old {
                claims.remove(*id)?;
            }
            let mut lim = tx.open_table(LIMITS)?;
            let mut stale = Vec::new();
            for entry in lim.iter()? {
                let (k, v) = entry?;
                if times(v.value())
                    .iter()
                    .all(|t| t.saturating_add(window) <= now)
                {
                    stale.push(k.value().to_vec());
                }
            }
            for k in &stale {
                lim.remove(k.as_slice())?;
            }
            old.len()
        };
        tx.commit()?;
        Ok(removed)
    }
}

/// The first second of the budget window that ends at `now`.
const fn budget_start(now: u64) -> u64 {
    now.saturating_sub(BUDGET_WINDOW).saturating_add(1)
}

/// `(created, amount)` of the claims accepted at or after `since`, oldest first.
fn claimed_since<T: ReadableTable<u64, &'static [u8]>>(
    claims: &T,
    since: u64,
) -> Result<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    for entry in claims.iter()?.rev() {
        let (_, bytes) = entry?;
        let c = Claim::from_bytes(bytes.value())?;
        if c.created < since {
            break;
        }
        out.push((c.created, c.amount));
    }
    out.reverse();
    Ok(out)
}

/// When the hourly budget leaves no room for one more claim at `now`: the seconds until enough
/// of the last hour's claims have aged out of it.
fn budget_wait<T: ReadableTable<u64, &'static [u8]>>(
    claims: &T,
    limits: &Limits,
    now: u64,
) -> Result<Option<u64>> {
    let recent = claimed_since(claims, budget_start(now))?;
    let used: u64 = recent.iter().map(|(_, a)| *a).sum();
    let Some(excess) = used
        .saturating_add(limits.amount)
        .checked_sub(limits.hourly_budget)
        .filter(|e| *e > 0)
    else {
        return Ok(None);
    };
    if limits.amount > limits.hourly_budget {
        return Ok(Some(BUDGET_WINDOW));
    }
    let mut freed = 0u64;
    for (created, amount) in &recent {
        freed = freed.saturating_add(*amount);
        if freed >= excess {
            return Ok(Some(
                created
                    .saturating_add(BUDGET_WINDOW)
                    .saturating_sub(now)
                    .max(1),
            ));
        }
    }
    Ok(Some(BUDGET_WINDOW))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    const T0: u64 = 1_800_000_000;
    const DAY: u64 = 86_400;

    fn limits() -> Limits {
        Limits {
            amount: 100,
            per_address: 1,
            per_ip: 2,
            per_ip48: 3,
            window: DAY,
            hourly_budget: 1_000,
            // No share caps here (a share of 100 is the whole budget): their own test below.
            share_v4_24: 100,
            share_v6_40: 100,
            share_v6_32: 100,
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn an_address_claims_once_per_window() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = limits();
        let c = s.claim("tlt1a", ip("192.0.2.1"), &l, T0).unwrap().unwrap();
        assert_eq!((c.id, c.amount, c.status), (1, 100, ClaimStatus::Queued));
        assert_eq!(
            s.claim("tlt1a", ip("198.51.100.7"), &l, T0 + 10).unwrap(),
            Err(Refusal::Address {
                retry_after: DAY - 10
            }),
            "same address from elsewhere"
        );
        let again = s.claim("tlt1a", ip("198.51.100.7"), &l, T0 + DAY).unwrap();
        assert_eq!(again.unwrap().id, 2, "a day later");
    }

    #[test]
    fn a_client_network_has_its_own_limit_and_ipv6_counts_per_64() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = limits();
        assert!(
            s.claim("tlt1a", ip("2001:db8:1:2::1"), &l, T0)
                .unwrap()
                .is_ok()
        );
        assert!(
            s.claim("tlt1b", ip("2001:db8:1:2:ffff::9"), &l, T0 + 1)
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            s.claim("tlt1c", ip("2001:db8:1:2::abcd"), &l, T0 + 2)
                .unwrap(),
            Err(Refusal::Network {
                retry_after: DAY - 2
            }),
            "a third claim from the same /64"
        );
        assert!(
            s.claim("tlt1c", ip("2001:db8:1:3::1"), &l, T0 + 2)
                .unwrap()
                .is_ok(),
            "another /64"
        );
        // An IPv4-mapped address counts as the IPv4 address.
        assert!(s.claim("tlt1d", ip("192.0.2.9"), &l, T0).unwrap().is_ok());
        assert!(
            s.claim("tlt1e", ip("::ffff:192.0.2.9"), &l, T0)
                .unwrap()
                .is_ok()
        );
        assert!(matches!(
            s.claim("tlt1f", ip("192.0.2.9"), &l, T0).unwrap(),
            Err(Refusal::Network { .. })
        ));
    }

    #[test]
    fn an_ipv6_48_has_its_own_limit_across_its_64s() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = limits();
        // Three /64s of one /48, one claim each: the /48's limit of 3 is reached.
        for (i, from) in ["2001:db8:1:1::1", "2001:db8:1:2::1", "2001:db8:1:3::1"]
            .into_iter()
            .enumerate()
        {
            assert!(
                s.claim(&format!("tlt1w{i}"), ip(from), &l, T0)
                    .unwrap()
                    .is_ok(),
                "{from}"
            );
        }
        assert_eq!(
            s.claim("tlt1w3", ip("2001:db8:1:ffff::1"), &l, T0 + 5)
                .unwrap(),
            Err(Refusal::Network {
                retry_after: DAY - 5
            }),
            "a fresh /64 of the same /48"
        );
        assert!(
            s.claim("tlt1w4", ip("2001:db8:2:1::1"), &l, T0 + 5)
                .unwrap()
                .is_ok(),
            "another /48"
        );
        assert!(
            s.claim("tlt1w5", ip("2001:db8:1:1::1"), &l, T0 + DAY)
                .unwrap()
                .is_ok(),
            "a day later"
        );
        // IPv4 addresses (also IPv4-mapped) have no /48: only their own limit counts.
        for (i, from) in ["192.0.2.1", "192.0.2.2", "::ffff:192.0.2.3", "192.0.2.4"]
            .into_iter()
            .enumerate()
        {
            assert!(
                s.claim(&format!("tlt1v{i}"), ip(from), &l, T0)
                    .unwrap()
                    .is_ok(),
                "{from}"
            );
        }
        assert_eq!(
            wide_network_key(ip("2001:db8:1:ffff:1:2:3:4")),
            Some(ip("2001:db8:1::"))
        );
        assert_eq!(wide_network_key(ip("::ffff:192.0.2.3")), None);
        // A refused claim recorded nothing: the address can still claim from elsewhere.
        assert!(
            s.claim("tlt1w3", ip("2001:db8:3::1"), &l, T0 + 6)
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn the_hourly_budget_caps_all_claims_together() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = Limits {
            hourly_budget: 300,
            per_ip: 100,
            ..limits()
        };
        for i in 0..3u64 {
            let a = format!("tlt1x{i}");
            assert!(
                s.claim(&a, ip("192.0.2.1"), &l, T0 + i * 60)
                    .unwrap()
                    .is_ok()
            );
        }
        assert_eq!(
            s.claim("tlt1y", ip("192.0.2.2"), &l, T0 + 600).unwrap(),
            Err(Refusal::Budget { retry_after: 3_000 }),
            "free again when the first claim is an hour old"
        );
        assert_eq!(s.counts(T0 + 600).unwrap().claimed_last_hour, 300);
        assert!(
            s.claim("tlt1y", ip("192.0.2.2"), &l, T0 + 3_600)
                .unwrap()
                .is_ok()
        );
        // A refused claim used up nothing: the address can still claim.
        assert_eq!(s.counts(T0 + 3_600).unwrap().unpaid, 4);
    }

    #[test]
    fn batches_move_claims_from_queued_to_paid_or_back() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = Limits {
            per_ip: 10,
            ..limits()
        };
        for a in ["tlt1a", "tlt1b", "tlt1c"] {
            s.claim(a, ip("192.0.2.1"), &l, T0).unwrap().unwrap();
        }
        assert_eq!(
            s.queued(2)
                .unwrap()
                .iter()
                .map(|c| c.id)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        let batch = Batch {
            txid: "aa".repeat(32),
            pslt: "cHNsdA==".into(),
            claims: vec![1, 2],
            created: T0,
            rejections: 0,
            replaced: Vec::new(),
            fee_rate: Some(2),
            sent: T0,
        };
        s.begin_batch(&batch).unwrap();
        assert!(
            s.begin_batch(&batch).is_err(),
            "one pending batch at a time"
        );
        assert_eq!(s.pending_batch().unwrap(), Some(batch.clone()));
        assert_eq!(s.get(1).unwrap().unwrap().status, ClaimStatus::Sending);
        assert_eq!(
            s.queued(10)
                .unwrap()
                .iter()
                .map(|c| c.id)
                .collect::<Vec<_>>(),
            [3],
            "claims of the pending batch are not queued again"
        );
        assert_eq!(s.note_rejection().unwrap(), 1);
        assert_eq!(s.abandon_batch().unwrap().unwrap().rejections, 1);
        assert_eq!(s.queued(10).unwrap().len(), 3);
        assert_eq!(s.get(2).unwrap().unwrap().txid, None);

        s.begin_batch(&batch).unwrap();
        assert_eq!(s.note_rejection().unwrap(), 1);
        let replaced = s
            .replace_batch(&"cc".repeat(32), "bmV3", Some(4), T0 + 60)
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                replaced.rejections,
                replaced.replaced.clone(),
                replaced.pslt.as_str(),
                replaced.fee_rate,
                replaced.sent,
                replaced.created,
            ),
            (0, vec![batch.txid.clone()], "bmV3", Some(4), T0 + 60, T0)
        );
        assert_eq!(s.pending_batch().unwrap(), Some(replaced.clone()));
        assert_eq!(
            replaced.txids().collect::<Vec<_>>(),
            ["cc".repeat(32), batch.txid.clone()]
        );
        let sending = s.get(1).unwrap().unwrap();
        assert_eq!(
            (sending.status, sending.txid),
            (ClaimStatus::Sending, Some("cc".repeat(32))),
            "the claims show the latest version"
        );
        // The first version is the one a block took: the claims are paid by it.
        s.finish_batch(&batch.txid).unwrap();
        let paid = s.get(2).unwrap().unwrap();
        assert_eq!(paid.status, ClaimStatus::Paid);
        assert_eq!(paid.txid.as_deref(), Some(batch.txid.as_str()));
        assert_eq!(s.pending_batch().unwrap(), None);
        assert_eq!(s.counts(T0).unwrap().unpaid, 1);
    }

    #[test]
    fn everything_survives_a_restart_and_old_records_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.redb");
        let l = limits();
        {
            let s = Store::open(&path).unwrap();
            s.claim("tlt1a", ip("192.0.2.1"), &l, T0).unwrap().unwrap();
            s.begin_batch(&Batch {
                txid: "bb".repeat(32),
                pslt: "x".into(),
                claims: vec![1],
                created: T0,
                rejections: 0,
                replaced: Vec::new(),
                fee_rate: None,
                sent: T0,
            })
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert!(s.pending_batch().unwrap().is_some(), "the pending batch");
        assert!(
            matches!(
                s.claim("tlt1a", ip("192.0.2.5"), &l, T0 + 5).unwrap(),
                Err(Refusal::Address { .. })
            ),
            "the address limit"
        );
        let c = s
            .claim("tlt1b", ip("192.0.2.5"), &l, T0 + 5)
            .unwrap()
            .unwrap();
        assert_eq!(c.id, 2, "ids continue");
        s.finish_batch(&"bb".repeat(32)).unwrap();
        assert_eq!(
            s.prune(T0 + 8 * DAY, 7 * DAY, DAY).unwrap(),
            1,
            "the paid one"
        );
        assert_eq!(s.get(1).unwrap(), None);
        assert_eq!(s.get(2).unwrap().unwrap().status, ClaimStatus::Queued);
        // The limit entries left their window and were dropped.
        assert!(
            s.claim("tlt1a", ip("192.0.2.1"), &l, T0 + 8 * DAY)
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn a_batch_recorded_before_the_fee_fields_reads_back() {
        let old =
            br#"{"txid":"aa","pslt":"p","claims":[1],"created":5,"rejections":0,"replaced":[]}"#;
        let b = Batch::from_bytes(old).unwrap();
        assert_eq!((b.fee_rate, b.sent, b.created), (None, 5, 5));
    }

    /// The share caps' limits: amount 1, budget 100, the default shares (10 % of the budget per
    /// IPv4 /24 and IPv6 /40, 25 % per IPv6 /32); one claim per address and per /64 or IPv4
    /// address, and no /48 cap that would get in the way.
    fn share_limits() -> Limits {
        Limits {
            amount: 1,
            per_address: 1,
            per_ip: 1,
            per_ip48: 1_000,
            window: DAY,
            hourly_budget: 100,
            share_v4_24: DEFAULT_SHARE_V4_24,
            share_v6_40: DEFAULT_SHARE_V6_40,
            share_v6_32: DEFAULT_SHARE_V6_32,
        }
    }

    #[test]
    fn the_addresses_of_one_ipv4_24_cannot_drain_the_hourly_budget() {
        // Finding M10: one holder of a /24 claimed once from each of its addresses and spent the
        // whole hour's budget. It now gets a tenth of it.
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = share_limits();
        assert_eq!(l.share_claims(l.share_v4_24), 10);
        let mut accepted = 0;
        let mut refusal = None;
        for host in 1..=254u32 {
            match s
                .claim(
                    &format!("tlt1h{host}"),
                    ip(&format!("198.51.100.{host}")),
                    &l,
                    T0,
                )
                .unwrap()
            {
                Ok(_) => accepted += 1,
                Err(r) => refusal = refusal.or(Some(r)),
            }
        }
        assert_eq!(accepted, 10, "a tenth of the budget");
        assert_eq!(refusal, Some(Refusal::Share { retry_after: 3_600 }));
        assert_eq!(s.counts(T0).unwrap().claimed_last_hour, 10);
        // Another /24 still gets its share, and the first is free again an hour later.
        assert!(s.claim("tlt1o", ip("203.0.113.1"), &l, T0).unwrap().is_ok());
        assert!(
            s.claim("tlt1later", ip("198.51.100.200"), &l, T0 + 3_600)
                .unwrap()
                .is_ok()
        );
        // IPv4-mapped IPv6 counts against the same /24.
        let s2 = Store::open(&dir.path().join("g.redb")).unwrap();
        for host in 1..=10u32 {
            s2.claim(
                &format!("tlt1m{host}"),
                ip(&format!("::ffff:192.0.2.{host}")),
                &l,
                T0,
            )
            .unwrap()
            .unwrap();
        }
        assert!(matches!(
            s2.claim("tlt1m11", ip("192.0.2.11"), &l, T0).unwrap(),
            Err(Refusal::Share { .. })
        ));
    }

    #[test]
    fn the_48s_of_one_ipv6_40_or_32_cannot_drain_the_hourly_budget() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("f.redb")).unwrap();
        let l = share_limits();
        // One /40: 2001:db8:00XX::/48 for XX in 00..ff all lie in 2001:db8::/40.
        let mut accepted = 0;
        for n in 0..256u32 {
            let from = format!("2001:db8:{n:x}::1");
            if s.claim(&format!("tlt1s{n}"), ip(&from), &l, T0)
                .unwrap()
                .is_ok()
            {
                accepted += 1;
            }
        }
        assert_eq!(accepted, 10, "a tenth of the budget per /40");
        // One /32 with many /40s: 25 claims at most, a quarter of the budget.
        let s = Store::open(&dir.path().join("g.redb")).unwrap();
        let mut accepted = 0;
        let mut last = None;
        for n in 0..256u32 {
            // Each /40 of 2001:db9::/32 (the third group's top byte), one /48 each.
            let from = format!("2001:db9:{:x}::1", n << 8);
            match s.claim(&format!("tlt1t{n}"), ip(&from), &l, T0).unwrap() {
                Ok(_) => accepted += 1,
                Err(r) => last = Some(r),
            }
        }
        assert_eq!(accepted, 25, "a quarter of the budget per /32");
        assert!(matches!(last, Some(Refusal::Share { .. })));
        assert_eq!(
            l.share_keys(ip("2001:db8:12:3456::1"))
                .into_iter()
                .map(|(k, n)| (String::from_utf8(k).unwrap(), n))
                .collect::<Vec<_>>(),
            [
                ("s:2001:db8::/40".to_owned(), 10),
                ("s:2001:db8::/32".to_owned(), 25)
            ]
        );
    }

    #[test]
    fn a_share_is_at_least_one_claim() {
        let l = Limits {
            amount: 50,
            ..share_limits()
        };
        assert_eq!(
            l.share_claims(10),
            1,
            "10 of 100 units: less than one claim"
        );
        assert_eq!(l.share_claims(100), 2);
        let l = Limits {
            hourly_budget: u64::MAX,
            amount: 1,
            ..share_limits()
        };
        assert_eq!(l.share_claims(100), u32::MAX, "no overflow");
    }
}
