//! [`crate::addrsync`] on the wallet: one round's state, and what each answer does to the wallet.

use std::collections::{HashMap, HashSet, VecDeque};

use ltr_consensus::WitnessRules;
use ltr_consensus::validation::verify_input;
use ltr_primitives::{BlockHash, SighashCache, Transaction, TxOut, Txid, decode};

use super::{Batch, Wallet, now, rand_u64, shuffle, stage_meta};
use crate::addrsync::{
    FetchedStatus, FetchedTx, HistoryReply, MAX_ANCHORS, MAX_CONTINUED, MAX_HEIGHT,
    MAX_KEYS_PER_REQUEST, MAX_LISTED, MIN_KEYS_PER_REQUEST, OWN_BROADCAST_GRACE_SECS, SyncRequest,
    SyncStep, index_key,
};
use crate::derive::KeyChain;
use crate::error::{Result, WalletError};
use crate::store::{TxRecord, TxStatus};

/// Meta key prefix: per chain, how many of the pool's keys a finished round asked about from
/// genesis (the rest are asked from genesis by the next round).
pub(super) const SCANNED_META: &str = "addrsync/scanned/";
/// Present once the vault was asked about the whole chain by a version that records only complete rounds.
pub(super) const WHOLE_META: &str = "addrsync/whole";

/// A batch of keys to ask: the keys, the height after which, and the service's continuation.
type Ask = (Vec<[u8; 32]>, Option<u32>, Option<String>);

/// Where an answer ended: the height and position of its last transaction.
type Place = (u32, u32);

/// Refuse an answer of the wallet service that cannot be true.
fn refused(what: &str) -> WalletError {
    WalletError::Invalid(format!("the wallet service sent {what}"))
}

/// Refuse a height no chain reaches ([`MAX_HEIGHT`]).
fn check_height(height: u32) -> Result<()> {
    if height < MAX_HEIGHT {
        Ok(())
    } else {
        Err(refused(&format!(
            "block height {height}, which no chain reaches"
        )))
    }
}

/// Address sync's state. Only `scanned` is kept in the database; a round cut short starts over.
#[derive(Default)]
pub(super) struct AddrSync {
    /// A round is under way.
    active: bool,
    /// Batches left in this round.
    queue: VecDeque<Ask>,
    /// The batch asked last, until its answer comes.
    asked: Option<Ask>,
    /// Where the last answer to the same keys ended, when the batch asked is its continuation.
    ended: Option<Place>,
    /// Answers of this round that said there was more to come.
    continued: u32,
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
    /// [`WHOLE_META`] is stored.
    whole: bool,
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
            s.ended = None;
            s.continued = 0;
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

    /// Refuse an answer to the last request that cannot be true: a height at or above
    /// [`MAX_HEIGHT`], a reorganisation at none of the wallet's anchors, or a continuation after an answer that did not
    /// go on from the one before.
    fn check_history(&self, reply: &HistoryReply) -> Result<()> {
        check_height(reply.tip.0)?;
        if let Some(h) = reply.reorg {
            check_height(h)?;
            if !self.anchors().iter().any(|(a, _)| *a == h) {
                return Err(refused(&format!(
                    "a reorganisation at height {h}, which it was not asked about"
                )));
            }
            return Ok(());
        }
        for e in &reply.history {
            check_height(e.height)?;
        }
        if reply.next.is_some() {
            let end = reply.history.iter().map(|e| (e.height, e.pos)).max();
            if end.is_none() || end <= self.addr_sync.ended {
                return Err(refused("a history that does not go on"));
            }
        }
        let more = reply.history.len().saturating_add(reply.pending.len());
        if self.addr_sync.listed.len().saturating_add(more) > MAX_LISTED {
            return Err(refused("more transactions than a wallet can have"));
        }
        Ok(())
    }

    /// Take the answer to the last request: the txids to fetch (`POST /txs`, at most 50 at a
    /// time) and give to [`Wallet::addr_sync_apply_txs`]. On a reorganisation the wallet rolls
    /// back to below the lowest anchor off the service's chain and starts the round over. An answer
    /// that cannot be true is refused whole, and the same request is asked again.
    pub fn addr_sync_apply_history(&mut self, reply: HistoryReply) -> Result<Vec<Txid>> {
        if self.addr_sync.asked.is_some() {
            self.check_history(&reply)?;
            // One transaction at ever higher places would pass every check above for ever.
            if reply.next.is_some() {
                self.addr_sync.continued = self.addr_sync.continued.saturating_add(1);
                if self.addr_sync.continued > MAX_CONTINUED {
                    self.addr_sync.active = false;
                    return Err(refused("a history that does not end"));
                }
            }
        }
        let (keys, since, _) = self
            .addr_sync
            .asked
            .take()
            .ok_or_else(|| WalletError::Invalid("no history request is open".into()))?;
        self.addr_sync.ended = None;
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
            self.addr_sync.ended = reply.history.iter().map(|e| (e.height, e.pos)).max();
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
            if let FetchedStatus::Confirmed { height, .. } = f.status {
                check_height(height)?;
            }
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
        // A listed transaction that never came (its answer was refused, or lost on the way): the round
        // records nothing, so the next one lists it again. A pending one is listed in every round anyway.
        let missing = |s: &FetchedStatus| matches!(s, FetchedStatus::Confirmed { .. });
        if self.addr_sync.awaited.values().any(missing) {
            return Ok(());
        }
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

    /// Put right a height above [`MAX_HEIGHT`] in the database: every recorded tip is forgotten, so
    /// the chain is asked about again from genesis (or the birth height), and the transactions at such
    /// heights are pending until it says where they are. Keys, labels and payments stay. Returns whether
    /// there was anything to put right.
    pub(super) fn repair_heights(&mut self) -> Result<bool> {
        let at_fault = |r: &TxRecord| matches!(r.status, TxStatus::Confirmed { height, .. } if height >= MAX_HEIGHT);
        let mut batch = Batch::default();
        if self.birth >= MAX_HEIGHT {
            self.birth = 0;
            stage_meta(&mut batch, "birth".to_owned(), Some(vec![0; 4]));
        }
        for r in self.txs.values_mut().filter(|r| at_fault(r)) {
            r.status = TxStatus::Pending;
            batch.txs.push(r.clone());
        }
        let blocks = self
            .blocks
            .keys()
            .next_back()
            .is_some_and(|h| *h >= MAX_HEIGHT);
        if batch.is_empty() && !blocks {
            return Ok(false);
        }
        self.blocks.clear();
        batch.blocks_from = Some(0);
        tracing::warn!(
            transactions = batch.txs.len(),
            "the wallet held block heights no chain reaches: asking about the chain again"
        );
        self.store.commit(&batch)?;
        Ok(true)
    }

    /// Once for each vault: forget the recorded tips, so the next round asks about the chain from genesis
    /// (or the birth height). Transactions, keys and labels stay.
    pub(super) fn ask_whole_chain_once(&mut self) -> Result<()> {
        if self.addr_sync.whole {
            return Ok(());
        }
        let mut batch = Batch {
            blocks_from: Some(0),
            ..Batch::default()
        };
        stage_meta(&mut batch, WHOLE_META.to_owned(), Some(vec![1]));
        self.store.commit(&batch)?;
        self.blocks.clear();
        self.addr_sync.whole = true;
        Ok(())
    }

    /// Load the count of keys a round asked about from genesis.
    pub(super) fn load_addr_sync_meta(&mut self, key: &str, value: &[u8]) -> Result<bool> {
        if key == WHOLE_META {
            self.addr_sync.whole = true;
            return Ok(true);
        }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use std::collections::BTreeMap;

    use ltr_consensus::testkit::{build_block, spend};
    use ltr_crypto::Hash256;
    use ltr_primitives::{Amount, Network, OutPoint, OutputLock};

    use super::*;
    use crate::file::KdfParams;
    use crate::{Mnemonic, VaultImage, WalletOptions};

    const PW: &str = "test password";
    const ID: [u8; 16] = [3; 16];

    fn options() -> WalletOptions {
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            ..WalletOptions::default()
        }
    }

    /// The vault's stored file and rows, as a browser keeps them.
    #[derive(Default)]
    struct Stored {
        ltw: Vec<u8>,
        rows: BTreeMap<Vec<u8>, Vec<u8>>,
    }

    impl Stored {
        fn save(&mut self, w: &mut Wallet) {
            let ch = w.take_vault_changes();
            if let Some(l) = ch.ltw {
                self.ltw = l;
            }
            for (k, v) in ch.rows {
                match v {
                    Some(v) => self.rows.insert(k, v),
                    None => self.rows.remove(&k),
                };
            }
        }

        fn open(&self) -> Wallet {
            let image = VaultImage {
                id: ID,
                ltw: self.ltw.clone(),
                rows: self.rows.clone().into_iter().collect(),
            };
            let mut w = Wallet::open_vault(image, Network::Regtest, options()).unwrap();
            w.unlock(PW, None).unwrap();
            w
        }
    }

    #[test]
    fn a_wallet_that_stored_a_height_no_chain_reaches_opens_and_asks_again_from_genesis() {
        // covers: [WAL-14]
        let words = Mnemonic::from_entropy(&[44; 32]);
        let mut w = Wallet::create_vault(
            ID,
            Network::Regtest,
            PW,
            &words,
            "",
            u32::MAX,
            options(),
            false,
        )
        .unwrap();
        let lock = w.addresses(KeyChain::Receive, 0, 1).unwrap()[0].1.lock();
        let params = ltr_consensus::params(Network::Regtest);
        let genesis = params.genesis.header;
        let coinbase = |lock: &OutputLock| {
            build_block(
                params,
                &genesis,
                1,
                genesis.time + 60,
                lock,
                Amount::ZERO,
                vec![],
            )
            .txs[0]
                .clone()
        };
        let paid = |n: u8| {
            let from = OutPoint::new(Txid(Hash256::from_bytes([n; 32])), 0);
            spend(
                &[from],
                vec![TxOut {
                    value: Amount::from_units(500),
                    lock: lock.clone(),
                }],
            )
        };
        let hash = |n: u8| BlockHash(Hash256::from_bytes([n; 32]));
        let mut batch = Batch {
            blocks: vec![(7, hash(7)), (u32::MAX - 1, hash(8)), (u32::MAX, hash(9))],
            ..Batch::default()
        };
        for (tx, height) in [
            (coinbase(&lock), u32::MAX),
            (paid(1), u32::MAX - 1),
            (paid(2), 7),
        ] {
            batch.txs.push(TxRecord {
                tx,
                status: TxStatus::Confirmed { height, pos: 0 },
                time: 1,
            });
        }
        w.store.commit(&batch).unwrap();
        let mut stored = Stored::default();
        stored.save(&mut w);

        // Twice: what the first opening put right is stored.
        for _ in 0..2 {
            let mut w = stored.open();
            assert_eq!(w.synced_height(), None);
            assert_eq!(w.birth_height(), 0);
            assert_eq!(w.next_sync_height(), 0);
            assert_eq!(w.utxos().len(), 3);
            assert_eq!(w.history().len(), 3);
            assert_eq!(w.balances().confirmed, Amount::from_units(500));
            let pending = w.txs.values().filter(|r| r.status == TxStatus::Pending);
            assert_eq!(pending.count(), 2, "their real heights are asked for");
            let req = w.addr_sync_request(1).unwrap().unwrap();
            assert_eq!((req.since, req.anchors.len()), (None, 0));
            stored.save(&mut w);
        }
        assert!(stored.open().take_vault_changes().is_empty());
    }

    #[test]
    fn a_vault_asks_about_the_whole_chain_once() {
        // covers: [WAL-14]
        let words = Mnemonic::from_entropy(&[45; 32]);
        let mut w = Wallet::create_vault(
            ID,
            Network::Regtest,
            PW,
            &words,
            "",
            u32::MAX,
            options(),
            false,
        )
        .unwrap();
        let mut stored = Stored::default();
        stored.save(&mut w);
        let tip = (7, BlockHash(Hash256::from_bytes([7; 32])));
        // The tip recorded before the first opening is forgotten, the one recorded after it stays.
        for since in [None, Some(7), Some(7)] {
            let batch = || Batch {
                blocks: vec![tip],
                ..Batch::default()
            };
            let mut w = stored.open();
            if since.is_none() {
                w.addr_sync.whole = false;
                w.store
                    .commit(&Batch {
                        meta_remove: vec![WHOLE_META.to_owned()],
                        ..batch()
                    })
                    .unwrap();
                stored.save(&mut w);
                w = stored.open();
            }
            let req = w.addr_sync_request(1).unwrap().unwrap();
            assert_eq!(req.anchors.first().map(|(h, _)| *h), since);
            w.store.commit(&batch()).unwrap();
            stored.save(&mut w);
        }
    }
}
