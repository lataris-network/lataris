//! Wallet events (reorganisations that changed wallet transactions), the time the backup was last
//! verified, and the other facts a health check reports (docs/WALLET.md, "Wallet health").

use std::collections::{BTreeMap, HashMap};

use ltr_primitives::Txid;
use serde_json::{Value, json};

use super::{Wallet, stage_meta};
use crate::error::{Result, WalletError};
use crate::store::{Batch, TxStatus};

/// The meta key prefix of wallet events.
pub(super) const EVENT_META: &str = "event/";
/// The meta key of the last verified backup (Unix seconds).
pub(super) const BACKUP_META: &str = "backup/verified";
/// The meta key present from the creation of a new wallet by [`Wallet::create_unchecked`] (the web
/// wallet's page) until its recovery words are first shown to match: only until then may a
/// browser session read the words again.
pub(super) const UNCHECKED_META: &str = "backup/unchecked-since-create";
/// At most this many events are kept; the oldest go first.
pub const MAX_EVENTS: usize = 1_000;
/// A backup verified longer ago than this (90 days) is due for another check.
pub const BACKUP_REMINDER_SECS: u64 = 90 * 86_400;
/// A payment not in a block after this long (24 hours) is reported.
pub const STUCK_PAYMENT_SECS: u64 = 86_400;
/// Events this recent (7 days) are reported by the health check and shown by the web wallet.
pub const RECENT_EVENT_SECS: u64 = 7 * 86_400;

/// Something that happened to the wallet's transactions, kept so it can be shown later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletEvent {
    /// Sequence number, from 1.
    pub id: u64,
    /// When the wallet noticed it (Unix seconds, its own clock).
    pub time: u64,
    /// What happened.
    pub kind: WalletEventKind,
}

/// The kinds of [`WalletEvent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalletEventKind {
    /// A reorganisation rolled back blocks that confirmed wallet transactions: they were taken
    /// out of the chain (they may be in the replacing blocks again, pending, or dropped). The
    /// wallet offers its own payments among them to the node again.
    Reorg {
        /// The last block kept (`None`: everything synced was rolled back).
        fork_height: Option<u32>,
        /// Blocks rolled back.
        blocks: u32,
        /// The wallet transactions those blocks confirmed, with the height each had.
        txs: Vec<(Txid, u32)>,
    },
}

impl WalletEvent {
    fn key(id: u64) -> String {
        format!("{EVENT_META}{id:020}")
    }

    /// The stored form (JSON).
    fn to_bytes(&self) -> Vec<u8> {
        let WalletEventKind::Reorg {
            fork_height,
            blocks,
            txs,
        } = &self.kind;
        json!({
            "time": self.time,
            "kind": "reorg",
            "fork_height": fork_height,
            "blocks": blocks,
            "txs": txs.iter().map(|(t, h)| json!([t.to_string(), h])).collect::<Vec<_>>(),
        })
        .to_string()
        .into_bytes()
    }

    pub(super) fn from_meta(key: &str, value: &[u8]) -> Result<Self> {
        let bad = || WalletError::Db(format!("bad wallet event {key}"));
        let id: u64 = key
            .strip_prefix(EVENT_META)
            .and_then(|s| s.parse().ok())
            .ok_or_else(bad)?;
        let v: Value = serde_json::from_slice(value).map_err(|_| bad())?;
        if at(&v, "/kind") != "reorg" {
            return Err(bad());
        }
        let fork_height = match &at(&v, "/fork_height") {
            Value::Null => None,
            h => Some(
                h.as_u64()
                    .and_then(|h| u32::try_from(h).ok())
                    .ok_or_else(bad)?,
            ),
        };
        let txs = at(&v, "/txs")
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|pair| {
                let txid: Txid = at(pair, "/0")
                    .as_str()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(bad)?;
                let height = at(pair, "/1")
                    .as_u64()
                    .and_then(|h| u32::try_from(h).ok())
                    .ok_or_else(bad)?;
                Ok((txid, height))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            id,
            time: at(&v, "/time").as_u64().ok_or_else(bad)?,
            kind: WalletEventKind::Reorg {
                fork_height,
                blocks: at(&v, "/blocks")
                    .as_u64()
                    .and_then(|b| u32::try_from(b).ok())
                    .ok_or_else(bad)?,
                txs,
            },
        })
    }
}

/// `v` at JSON pointer `path` (`Null` when absent).
fn at<'a>(v: &'a Value, path: &str) -> &'a Value {
    v.pointer(path).unwrap_or(&Value::Null)
}

/// A payment of the wallet that has waited for a block a long time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StuckPayment {
    /// The transaction.
    pub txid: Txid,
    /// Since when it has waited (Unix seconds): when the wallet first saw it, or, when a
    /// reorganisation took it out of a block later, when the wallet recorded that.
    pub since: u64,
    /// The wallet paid it (it spends the wallet's coins), so `bumpfee` can replace it; otherwise
    /// it is an incoming payment, which only the sender can replace (the wallet can still add a
    /// child, `cpfp`).
    pub outgoing: bool,
}

impl Wallet {
    /// Undo every block above `keep` because the node's chain no longer has them (a
    /// reorganisation), as [`Wallet::rollback_to`] does; when they confirmed wallet transactions,
    /// also record a [`WalletEventKind::Reorg`] event at `now`, in the same commit. Returns how many
    /// blocks were rolled back.
    pub fn reorg_to(&mut self, keep: Option<u32>, now: u64) -> Result<usize> {
        let mut batch = Batch::default();
        let (removed, txs) = self.stage_rollback(keep, &mut batch);
        self.forget_offers();
        if !txs.is_empty() {
            // After every id ever stored, also of rows this version could not read.
            let id = self.last_event_id.saturating_add(1);
            self.last_event_id = id;
            let event = WalletEvent {
                id,
                time: now,
                kind: WalletEventKind::Reorg {
                    fork_height: keep,
                    blocks: u32::try_from(removed).unwrap_or(u32::MAX),
                    txs,
                },
            };
            stage_meta(&mut batch, WalletEvent::key(id), Some(event.to_bytes()));
            tracing::warn!(
                id,
                ?keep,
                "a reorganisation took wallet transactions out of the chain"
            );
            self.events.insert(id, event);
            while self.events.len() > MAX_EVENTS {
                if let Some((old, _)) = self.events.pop_first() {
                    stage_meta(&mut batch, WalletEvent::key(old), None);
                }
            }
        }
        self.store.commit(&batch)?;
        Ok(removed)
    }

    /// Every kept event, oldest first.
    pub fn events(&self) -> impl DoubleEndedIterator<Item = &WalletEvent> {
        self.events.values()
    }

    /// Events at or after `since` (Unix seconds), oldest first.
    pub fn events_since(&self, since: u64) -> Vec<&WalletEvent> {
        self.events.values().filter(|e| e.time >= since).collect()
    }

    /// When the recovery words were last shown to match this wallet (a three-word check or a
    /// restore test), if ever.
    pub fn backup_verified(&self) -> Option<u64> {
        match self.backup {
            Backup::Verified(t) => Some(t),
            Backup::Never | Backup::NeverSinceCreate => None,
        }
    }

    /// Record that the recovery words were just shown to match this wallet.
    pub fn record_backup_verified(&mut self, now: u64) -> Result<()> {
        let mut batch = Batch::default();
        stage_meta(
            &mut batch,
            BACKUP_META.to_owned(),
            Some(now.to_le_bytes().to_vec()),
        );
        stage_meta(&mut batch, UNCHECKED_META.to_owned(), None);
        self.store.commit(&batch)?;
        self.backup = Backup::Verified(now);
        Ok(())
    }

    /// A wallet made by [`Wallet::create_unchecked`] (new words, from the web wallet's page; never
    /// a restored, watch-only or multisig wallet, nor one made before this record existed) whose
    /// recovery words have not yet been shown to match: they were shown at creation and may not be
    /// on paper yet. Kept in the wallet's database (sealed with it when it is encrypted: unknown,
    /// so false, while that is locked); ends at the first check that passes.
    pub fn unchecked_since_create(&self) -> bool {
        self.backup == Backup::NeverSinceCreate
    }

    /// Whether a backup check is due at `now`: never verified, or not within
    /// [`BACKUP_REMINDER_SECS`]. Only a wallet with recovery words has one to check.
    pub fn backup_check_due(&self, now: u64) -> bool {
        self.holds_secrets()
            && self
                .backup_verified()
                .is_none_or(|t| now.saturating_sub(t) > BACKUP_REMINDER_SECS)
    }

    /// Wallet transactions not in a block (pending) that have waited more than `age` seconds
    /// before `now`, oldest first. A transaction waits from when the wallet first saw it, or,
    /// when a recorded reorganisation took it out of a block, from that event: a payment that
    /// confirmed days ago and left the chain a minute ago has waited a minute.
    pub fn stuck_payments(&self, now: u64, age: u64) -> Vec<StuckPayment> {
        let mut reorged: HashMap<Txid, u64> = HashMap::new();
        for e in self.events.values() {
            let WalletEventKind::Reorg { txs, .. } = &e.kind;
            for (txid, _) in txs {
                let t = reorged.entry(*txid).or_insert(e.time);
                *t = (*t).max(e.time);
            }
        }
        let mut out: Vec<StuckPayment> = self
            .txs
            .values()
            .filter(|r| r.status == TxStatus::Pending)
            .map(|r| {
                let txid = r.tx.txid();
                let since = reorged.get(&txid).map_or(r.time, |t| r.time.max(*t));
                let outgoing = !r.tx.is_coinbase()
                    && r.tx
                        .inputs
                        .iter()
                        .any(|i| self.my_prev_value(&i.prevout).is_some());
                StuckPayment {
                    txid,
                    since,
                    outgoing,
                }
            })
            .filter(|s| now.saturating_sub(s.since) > age)
            .collect();
        out.sort_by_key(|s| (s.since, s.txid));
        out
    }
}

/// What [`load`] reads from the meta table.
pub(super) struct Loaded {
    /// The events this version can read, by id.
    pub(super) events: BTreeMap<u64, WalletEvent>,
    /// The highest event id stored, also of a row that could not be read (so a new event never
    /// takes its key).
    pub(super) last_id: u64,
    /// Whether, and when, the backup was last verified.
    pub(super) backup: Backup,
}

/// Whether, and when, a wallet's recovery words were last shown to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backup {
    /// Never (or not known: a sealed database not yet open).
    Never,
    /// Never, and the wallet was made by [`Wallet::create_unchecked`] ([`UNCHECKED_META`]).
    NeverSinceCreate,
    /// Last at this time (Unix seconds).
    Verified(u64),
}

/// Load the events and the backup time from the meta table. Events are notices: a row this
/// version cannot read (a kind added later, or damage) is skipped with a warning and left as it
/// is, never a reason to refuse to open the wallet.
pub(super) fn load(meta: &HashMap<String, Vec<u8>>) -> Loaded {
    let mut events = BTreeMap::new();
    let mut last_id = 0;
    for (k, v) in meta {
        let Some(id) = k.strip_prefix(EVENT_META) else {
            continue;
        };
        if let Ok(id) = id.parse::<u64>() {
            last_id = last_id.max(id);
        }
        match WalletEvent::from_meta(k, v) {
            Ok(e) => {
                events.insert(e.id, e);
            }
            Err(e) => {
                tracing::warn!(key = %k, error = %e, "skipping a wallet event this version cannot read");
            }
        }
    }
    let backup = meta
        .get(BACKUP_META)
        .and_then(|v| <[u8; 8]>::try_from(v.as_slice()).ok())
        .map(u64::from_le_bytes);
    // A check removes the record in the same commit that writes its time; a time wins.
    let backup = match (backup, meta.contains_key(UNCHECKED_META)) {
        (Some(t), _) => Backup::Verified(t),
        (None, true) => Backup::NeverSinceCreate,
        (None, false) => Backup::Never,
    };
    Loaded {
        events,
        last_id,
        backup,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use crate::file::KdfParams;
    use crate::{Mnemonic, WalletOptions};
    use ltr_primitives::Network;

    fn reorg_row(id: u64) -> (String, Vec<u8>) {
        let e = WalletEvent {
            id,
            time: 1_000 + id,
            kind: WalletEventKind::Reorg {
                fork_height: Some(9),
                blocks: 2,
                txs: vec![("07".repeat(32).parse().unwrap(), 10)],
            },
        };
        (WalletEvent::key(id), e.to_bytes())
    }

    #[test]
    fn unreadable_event_rows_are_skipped_not_fatal() {
        let mut meta: HashMap<String, Vec<u8>> = HashMap::new();
        meta.extend([reorg_row(1)]);
        // A kind from a later version, and a damaged row.
        meta.insert(
            WalletEvent::key(5),
            br#"{"time":7,"kind":"replaced","txid":"00"}"#.to_vec(),
        );
        meta.insert(WalletEvent::key(3), b"not json".to_vec());
        let loaded = load(&meta);
        assert_eq!(loaded.events.keys().copied().collect::<Vec<_>>(), [1]);
        assert_eq!(
            loaded.last_id, 5,
            "a new event must not take the key of a skipped row"
        );
    }

    #[test]
    fn a_wallet_with_an_event_of_an_unknown_kind_still_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w");
        let options = WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 25,
            allow_weak_kdf: false,
            encrypt_db: false,
        };
        let mut w = Wallet::create(
            &path,
            Network::Regtest,
            "test password",
            &Mnemonic::from_entropy(&[9; 32]),
            "",
            0,
            options,
        )
        .unwrap();
        let mut batch = Batch::default();
        let (k, v) = reorg_row(1);
        stage_meta(&mut batch, k, Some(v));
        stage_meta(
            &mut batch,
            WalletEvent::key(2),
            Some(br#"{"time":8,"kind":"replaced"}"#.to_vec()),
        );
        w.store.commit(&batch).unwrap();
        drop(w);
        let w = Wallet::open(&path, Network::Regtest, options).unwrap();
        assert_eq!(w.events().map(|e| e.id).collect::<Vec<_>>(), [1]);
        assert_eq!(w.last_event_id, 2);
    }
}
