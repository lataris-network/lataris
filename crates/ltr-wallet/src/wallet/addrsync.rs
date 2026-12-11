//! [`crate::addrsync`] on the wallet: one round's state, and what each answer does to the wallet.

use std::collections::{HashMap, HashSet, VecDeque};

use ltr_consensus::WitnessRules;
use ltr_consensus::validation::verify_input;
use ltr_primitives::{BlockHash, SighashCache, Transaction, TxOut, Txid, decode};

use super::{Batch, Wallet, now, rand_u64, shuffle, stage_meta};
use crate::addrsync::{
    FetchedStatus, FetchedTx, HistoryReply, MAX_ANCHORS, MAX_KEYS_PER_REQUEST,
    MIN_KEYS_PER_REQUEST, OWN_BROADCAST_GRACE_SECS, SyncRequest, SyncStep, index_key,
};
use crate::derive::KeyChain;
use crate::error::{Result, WalletError};
use crate::store::{TxRecord, TxStatus};

/// Meta key prefix: per chain, how many of the pool's keys a finished round asked about from
/// genesis (the rest are asked from genesis by the next round).
pub(super) const SCANNED_META: &str = "addrsync/scanned/";

/// A batch of keys to ask: the keys, the height after which, and the service's continuation.
type Ask = (Vec<[u8; 32]>, Option<u32>, Option<String>);

/// Address sync's state. Only `scanned` is kept in the database; a round cut short starts over.
#[derive(Default)]
pub(super) struct AddrSync {
    /// A round is under way.
    active: bool,
    /// Batches left in this round.
    queue: VecDeque<Ask>,
    /// The batch asked last, until its answer comes.
    asked: Option<Ask>,
    /// Every key this round asks.
    keys: HashSet<[u8; 32]>,
    /// The lowest tip this round's answers were taken at.
    low_tip: Option<(u32, BlockHash)>,
    /// Every answer of this round said the service's node had caught up.
    caught_up: bool,
    /// Txids this round listed, confirmed or pending.
    listed: HashSet<Txid>,
    /// Txids this round listed as confirmed.
    confirmed: HashSet<Txid>,
    /// Txids to fetch, with the status their listing gave.
    awaited: HashMap<Txid, FetchedStatus>,
    /// Transactions this wallet broadcast, and when (in memory only).
    pub(super) own: HashMap<Txid, u64>,
    /// Per chain (receive, change), pool keys asked about from genesis.
    pub(super) scanned: [u32; 2],
}

/// `keys` shuffled, in batches of [`MIN_KEYS_PER_REQUEST`] to [`MAX_KEYS_PER_REQUEST`] (the last
/// may be smaller), each asked after `since`.
fn batches(mut keys: Vec<[u8; 32]>, since: Option<u32>) -> Vec<Ask> {
    shuffle(&mut keys);
    let spread = u64::try_from(MAX_KEYS_PER_REQUEST - MIN_KEYS_PER_REQUEST + 1).unwrap_or(1);
    let mut out = Vec::new();
    while !keys.is_empty() {
        let size = MIN_KEYS_PER_REQUEST + usize::try_from(rand_u64() % spread).unwrap_or(0);
        let rest = keys.split_off(size.min(keys.len()));
        out.push((std::mem::replace(&mut keys, rest), since, None));
    }
    out
}

impl Wallet {
    /// Whether `tx`'s spends of this wallet's coins carry valid witnesses. The wallet service is not
    /// trusted: taken unchecked, a transaction the wallet never signed, spending the coin of a payment
    /// still pending, would make that payment read as dropped while it can still confirm, and the user
    /// would pay again. `Ok(true)`: every input spending an output this wallet holds verifies (the
    /// wallet knows every output it spends, which the signature message covers), or it spends none
    /// the wallet knows of. `Ok(false)`: it spends this wallet's coins but an output it spends is not
    /// known yet, so it cannot be checked. `Err`: a witness that does not verify.
    fn own_spends_verified(&self, tx: &Transaction) -> Result<bool> {
        if tx.is_coinbase() {
            return Ok(true);
        }
        let spent: Vec<Option<TxOut>> = tx
            .inputs
            .iter()
            .map(|i| {
                self.txs
                    .get(&i.prevout.txid)
                    .and_then(|r| r.tx.outputs.get(i.prevout.vout as usize))
                    .cloned()
            })
            .collect();
        if !spent.iter().flatten().any(|o| self.is_mine(&o.lock)) {
            return Ok(true);
        }
        let Some(spent) = spent.into_iter().collect::<Option<Vec<TxOut>>>() else {
            return Ok(false);
        };
        let forged = || {
            WalletError::Invalid(format!(
                "the wallet service sent {}, which spends this wallet's coins without a valid \
                 signature of this wallet",
                tx.txid()
            ))
        };
        let cache =
            SighashCache::new(tx, &spent, self.params.genesis_hash).map_err(|_| forged())?;
        // Every rule there is: a lock of a newer kind is checked as what it is, never as
        // anyone-can-spend, whatever height the service claims.
        let rules = WitnessRules {
            slh_dsa: true,
            policy_tree: true,
        };
        for (i, out) in spent.iter().enumerate() {
            if self.is_mine(&out.lock) && verify_input(tx, i, out, &cache, rules).is_err() {
                return Err(forged());
            }
        }
        Ok(true)
    }

    /// The index key of the pool key with `program`.
    fn index_key_of(&self, program: &[u8; 32]) -> [u8; 32] {
        index_key(&self.lock_for(program))
    }

    /// The pool's index keys: those asked about from genesis by an earlier round, and the rest.
    /// Savings keys are not followed by address sync (they are inactive where it is used).
    ///
    /// Outside a restore scan or a rescan, a key more than the lookahead past the last used or
    /// next index of its chain is not asked: a restore's 5,000-address window stays derived, but
    /// asking it every round would spend the wallet service's key budget (20,000 per visitor in
    /// 10 minutes) in two rounds. The scan itself asks the whole window.
    fn pool_index_keys(&self) -> (Vec<[u8; 32]>, Vec<[u8; 32]>) {
        let anchored = self.tip().is_some();
        let (mut known, mut fresh) = (Vec::new(), Vec::new());
        for (program, entry) in &self.keys {
            if entry
                .path
                .is_some_and(|p| p.index >= self.sync_reach(p.chain))
            {
                continue;
            }
            let scanned = entry.path.is_none_or(|p| {
                let i = usize::from(p.chain == KeyChain::Change);
                self.addr_sync.scanned.get(i).is_some_and(|s| p.index < *s)
            });
            let k = self.index_key_of(program);
            if anchored && scanned {
                known.push(k);
            } else {
                fresh.push(k);
            }
        }
        (known, fresh)
    }

    /// The end (exclusive) of the indices of `chain` a round asks: every derived key during a
    /// restore scan or a rescan, else the lookahead past the next and the last used index. A key
    /// past it counts as not yet asked about from genesis (`scanned`), so it is asked from genesis
    /// once it comes within reach.
    fn sync_reach(&self, chain: KeyChain) -> u32 {
        if self.restore_scanning() || self.rescanning() {
            return u32::MAX;
        }
        let c = self.cursors.get(chain);
        c.next
            .max(c.used.map_or(0, |u| u.saturating_add(1)))
            .saturating_add(self.options.lookahead)
            .saturating_add(1)
    }

    /// The recorded tips a request carries, newest first.
    fn anchors(&self) -> Vec<(u32, BlockHash)> {
        self.blocks
            .iter()
            .rev()
            .take(MAX_ANCHORS)
            .map(|(h, b)| (*h, *b))
            .collect()
    }

    /// The next history request of this round, starting a round if none is under way; `None`
    /// when the round has ended (the next call starts another). Asked again after a failed
    /// request, it gives the same one. `now` (Unix seconds) decides which of the wallet's own
    /// broadcasts are still kept pending when the round ends.
    pub fn addr_sync_request(&mut self, now: u64) -> Result<Option<SyncRequest>> {
        if self.store.is_sealed() {
            return Err(WalletError::DbLocked);
        }
        if !self.addr_sync.active {
            let (known, fresh) = self.pool_index_keys();
            let since = self.tip().map(|(h, _)| h);
            let s = &mut self.addr_sync;
            s.active = true;
            s.queue = batches(fresh.clone(), None).into();
            s.queue.extend(batches(known.clone(), since));
            s.keys = known.into_iter().chain(fresh).collect();
            s.asked = None;
            s.low_tip = None;
            s.caught_up = true;
            s.listed.clear();
            s.confirmed.clear();
            s.awaited.clear();
        }
        if self.addr_sync.asked.is_none() {
            self.addr_sync.asked = self.addr_sync.queue.pop_front();
        }
        if let Some((keys, since, after)) = self.addr_sync.asked.clone() {
            return Ok(Some(SyncRequest {
                keys,
                since,
                anchors: self.anchors(),
                after,
            }));
        }
        self.finish_addr_sync_round(now)?;
        Ok(None)
    }

    /// Take the answer to the last request: the txids to fetch (`POST /txs`, at most 50 at a
    /// time) and give to [`Wallet::addr_sync_apply_txs`]. On a reorganisation the wallet rolls
    /// back to below the lowest anchor off the service's chain and starts the round over.
    pub fn addr_sync_apply_history(&mut self, reply: HistoryReply) -> Result<Vec<Txid>> {
        let (keys, since, _) = self
            .addr_sync
            .asked
            .take()
            .ok_or_else(|| WalletError::Invalid("no history request is open".into()))?;
        if let Some(h) = reply.reorg {
            self.addr_sync.active = false;
            let removed = self.reorg_to(h.checked_sub(1), now())?;
            tracing::info!(
                removed,
                from = h,
                "the wallet service is on another chain: rolled back"
            );
            return Ok(Vec::new());
        }
        if let Some(next) = reply.next {
            self.addr_sync.queue.push_front((keys, since, Some(next)));
        }
        let s = &mut self.addr_sync;
        if s.low_tip.is_none_or(|(h, _)| reply.tip.0 < h) {
            s.low_tip = Some(reply.tip);
        }
        s.caught_up &= reply.caught_up;
        let mut batch = Batch::default();
        let mut missing = Vec::new();
        for e in &reply.history {
            let status = TxStatus::Confirmed {
                height: e.height,
                pos: e.pos,
            };
            self.addr_sync.listed.insert(e.txid);
            self.addr_sync.confirmed.insert(e.txid);
            match self.txs.get(&e.txid).map(|r| r.status) {
                Some(s) if s == status => {}
                Some(_) => {
                    let tx = self.txs.get(&e.txid).map(|r| r.tx.clone());
                    if let Some(tx) = tx {
                        // Kept before the outputs it spends were known: checked now, before it
                        // drops anything.
                        match self.own_spends_verified(&tx) {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(e) => {
                                self.store.commit(&batch)?;
                                return Err(e);
                            }
                        }
                        self.drop_conflicts(&tx, &mut batch);
                    }
                    if let Some(r) = self.txs.get_mut(&e.txid) {
                        r.status = status;
                        batch.txs.push(r.clone());
                    }
                }
                None => {
                    self.addr_sync.awaited.insert(
                        e.txid,
                        FetchedStatus::Confirmed {
                            height: e.height,
                            pos: e.pos,
                        },
                    );
                    missing.push(e.txid);
                }
            }
        }
        for txid in &reply.pending {
            // A confirmed listing wins over a pending one.
            if self.addr_sync.confirmed.contains(txid) {
                continue;
            }
            self.addr_sync.listed.insert(*txid);
            match self.txs.get_mut(txid) {
                Some(r) if r.status == TxStatus::Dropped => {
                    r.status = TxStatus::Pending;
                    batch.txs.push(r.clone());
                }
                Some(_) => {}
                None => {
                    if !self.addr_sync.awaited.contains_key(txid) {
                        self.addr_sync.awaited.insert(*txid, FetchedStatus::Pending);
                        missing.push(*txid);
                    }
                }
            }
        }
        self.store.commit(&batch)?;
        let mut seen = HashSet::new();
        missing.retain(|t| seen.insert(*t));
        Ok(missing)
    }

    /// Take fetched transactions. Each must be the transaction asked for (its txid is that of
    /// its bytes), and one that spends this wallet's coins must carry the wallet's valid
    /// signatures for them, or the whole answer is refused; those that neither pay nor spend the
    /// wallet are not kept, nor one whose spent outputs the wallet cannot check. [`SyncStep::More`]
    /// when the window grew: the new keys are asked this round.
    pub fn addr_sync_apply_txs(&mut self, fetched: &[FetchedTx]) -> Result<SyncStep> {
        let mut items = Vec::with_capacity(fetched.len());
        for f in fetched {
            let tx: Transaction = decode(&f.bytes).map_err(|e| {
                WalletError::Invalid(format!(
                    "the wallet service sent an undecodable transaction for {}: {e}",
                    f.txid
                ))
            })?;
            if tx.txid() != f.txid {
                return Err(WalletError::Invalid(format!(
                    "the wallet service sent another transaction for {}",
                    f.txid
                )));
            }
            items.push(tx);
        }
        let mut items: Vec<(Transaction, FetchedStatus)> = items
            .into_iter()
            .zip(fetched)
            .map(|(tx, f)| {
                let listed = self.addr_sync.awaited.remove(&f.txid);
                (tx, listed.unwrap_or(f.status))
            })
            .collect();
        // Confirmed in chain order, then pending; again for a child seen before its parent.
        items.sort_by_key(|(_, s)| match s {
            FetchedStatus::Confirmed { height, pos } => (0, *height, *pos),
            FetchedStatus::Pending => (1, 0, 0),
        });
        let pool: HashSet<[u8; 32]> = self.keys.keys().copied().collect();
        let mut batch = Batch::default();
        loop {
            let before = items.len();
            let mut rest = Vec::new();
            for (tx, status) in items {
                let txid = tx.txid();
                if self.txs.contains_key(&txid) {
                    continue;
                }
                if !self.is_relevant(&tx) {
                    rest.push((tx, status));
                    continue;
                }
                // Its spends of this wallet's coins are checked before it is kept; one whose spent
                // outputs are not all known waits for them (a parent later in this answer).
                match self.own_spends_verified(&tx) {
                    Ok(true) => {}
                    Ok(false) => {
                        rest.push((tx, status));
                        continue;
                    }
                    Err(e) => {
                        self.store.commit(&batch)?;
                        return Err(e);
                    }
                }
                let status = match status {
                    FetchedStatus::Confirmed { height, pos } => {
                        self.drop_conflicts(&tx, &mut batch);
                        TxStatus::Confirmed { height, pos }
                    }
                    FetchedStatus::Pending => TxStatus::Pending,
                };
                let rec = TxRecord {
                    tx: tx.clone(),
                    status,
                    time: now(),
                };
                self.txs.insert(txid, rec.clone());
                batch.txs.push(rec);
                self.mark_used(&tx, &mut batch);
                self.mempool_seen.remove(&txid);
            }
            if rest.len() == before || rest.is_empty() {
                break;
            }
            items = rest;
        }
        self.store.commit(&batch)?;
        let new: Vec<[u8; 32]> = self
            .keys
            .keys()
            .filter(|p| !pool.contains(*p))
            .map(|p| self.index_key_of(p))
            .filter(|k| !self.addr_sync.keys.contains(k))
            .collect();
        if new.is_empty() {
            return Ok(SyncStep::Done);
        }
        self.addr_sync.keys.extend(new.iter().copied());
        self.addr_sync.queue.extend(batches(new.clone(), None));
        Ok(SyncStep::More(new))
    }

    /// End a round: record the lowest tip its answers came from (keeping the newest
    /// [`MAX_ANCHORS`] tips), count the keys asked from genesis, drop pending transactions the
    /// service no longer lists (but the wallet's own broadcasts younger than
    /// [`OWN_BROADCAST_GRACE_SECS`]), and end a restore scan or rescan when the service's node had
    /// caught up.
    fn finish_addr_sync_round(&mut self, now: u64) -> Result<()> {
        if !self.addr_sync.active {
            return Ok(());
        }
        self.addr_sync.active = false;
        let mut batch = Batch::default();
        if let Some((h, hash)) = self.addr_sync.low_tip
            && self.blocks.get(&h) != Some(&hash)
        {
            self.blocks.insert(h, hash);
            batch.blocks.push((h, hash));
        }
        while self.blocks.len() > MAX_ANCHORS {
            if let Some((h, _)) = self.blocks.pop_first() {
                batch.blocks_remove.push(h);
            }
        }
        for chain in KeyChain::ALL {
            let i = usize::from(chain == KeyChain::Change);
            let end = self.pool_end(chain).min(self.sync_reach(chain));
            if self.addr_sync.scanned.get(i) != Some(&end) {
                if let Some(s) = self.addr_sync.scanned.get_mut(i) {
                    *s = end;
                }
                stage_meta(
                    &mut batch,
                    format!("{SCANNED_META}{}", chain.index()),
                    Some(end.to_le_bytes().to_vec()),
                );
            }
        }
        let own = &mut self.addr_sync.own;
        own.retain(|_, t| now < t.saturating_add(OWN_BROADCAST_GRACE_SECS));
        for r in self.txs.values_mut() {
            let txid = r.tx.txid();
            if r.status == TxStatus::Pending
                && !self.addr_sync.listed.contains(&txid)
                && !own.contains_key(&txid)
            {
                r.status = TxStatus::Dropped;
                batch.txs.push(r.clone());
            }
        }
        self.store.commit(&batch)?;
        if self.addr_sync.caught_up {
            self.finish_restore_scan()?;
            self.finish_rescan()?;
        }
        Ok(())
    }

    /// Load the count of keys a round asked about from genesis.
    pub(super) fn load_addr_sync_meta(&mut self, key: &str, value: &[u8]) -> Result<bool> {
        let Some(chain) = key.strip_prefix(SCANNED_META) else {
            return Ok(false);
        };
        let i = match chain {
            "0" => 0,
            "1" => 1,
            _ => return Err(WalletError::Db(format!("bad record {key}"))),
        };
        let n = <[u8; 4]>::try_from(value)
            .map(u32::from_le_bytes)
            .map_err(|_| WalletError::Db(format!("bad record {key}")))?;
        if let Some(s) = self.addr_sync.scanned.get_mut(i) {
            *s = n;
        }
        Ok(true)
    }
}
