//! Following the node's active chain: apply new blocks, roll back reorganised ones, track the
//! mempool. The wallet lock is never held while talking to the node.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ltr_primitives::{Block, BlockHash, Transaction, Txid};

use crate::clock::Instant;
use crate::error::{Result, WalletError};
use crate::wallet::{MempoolRead, Wallet};

/// What the wallet needs from a node.
pub trait ChainSource {
    /// Height of the active tip.
    fn tip_height(&self) -> std::result::Result<u32, String>;
    /// Hash of the active-chain block at `height` (`None` above the tip).
    fn block_hash(&self, height: u32) -> std::result::Result<Option<BlockHash>, String>;
    /// A block by hash.
    fn block(&self, hash: &BlockHash) -> std::result::Result<Block, String>;
    /// Every transaction id in the mempool.
    fn mempool_txids(&self) -> std::result::Result<Vec<Txid>, String>;
    /// A mempool transaction (`None` if it left meanwhile).
    fn mempool_tx(&self, txid: &Txid) -> std::result::Result<Option<Transaction>, String>;
    /// How long a sync that reads blocks again, or for the first time in a restored wallet, waits
    /// between two looks at the mempool for spends of the vaults' coins.
    fn mempool_pause(&self) -> Duration {
        Duration::from_secs(30)
    }
    /// Whether the node has caught up with the network: out of its initial block download
    /// ([OPS-1]), so its tip is recent. A restored wallet's first scan ends only at such a tip
    /// ([WAL-8]): a node still catching up (or back after a long stop, with an old tip) has not
    /// yet got the blocks that hold the old wallet's history. The default says yes, for a
    /// source that cannot tell (a chain in a test); the wallet service asks the node.
    fn caught_up(&self) -> std::result::Result<bool, String> {
        Ok(true)
    }
    /// A height at or below the wallet's synced tip whose block the source served without the
    /// wallet's transactions, and has since found to hold some: a light client that checks the
    /// heights it already served against locks the wallet learned later (its address window
    /// grew). [`sync`] rolls the wallet back to just below it and applies the blocks again. Each
    /// height is reported once. The default says there is none.
    fn rescan_from(&self) -> std::result::Result<Option<u32>, String> {
        Ok(None)
    }
}

/// What one sync did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Blocks applied.
    pub connected: u32,
    /// Blocks rolled back.
    pub disconnected: u32,
    /// Wallet transactions found in applied blocks.
    pub found: usize,
    /// Synced height afterwards.
    pub height: Option<u32>,
    /// Blocks the one-time vault scan read again ([`Wallet::apply_vault_scan_block`]).
    pub vault_scanned: u32,
    /// Vault transactions that scan found.
    pub vault_found: usize,
    /// The vault scan is still under way: sync again soon to go on with it.
    pub vault_scan_pending: bool,
}

fn lock(w: &Mutex<Wallet>) -> MutexGuard<'_, Wallet> {
    w.lock().unwrap_or_else(PoisonError::into_inner)
}

fn node<T>(r: std::result::Result<T, String>) -> Result<T> {
    r.map_err(WalletError::Node)
}

/// Retries after a block failed to apply (the chain moved under us) before giving up.
const MAX_RACES: u32 = 10;

/// The most blocks one sync reads for the one-time vault scan, so that a sync still ends soon
/// while a long scan is under way; the next sync goes on from there.
pub const VAULT_SCAN_STEP: u32 = 1_000;

/// What one sync does for the vaults besides following the chain.
#[derive(Default)]
struct VaultWork {
    /// The one-time vault scan had its turn: once a sync, however often the wallet's tip is moved.
    scanned: bool,
    watch: VaultWatch,
}

/// Looks at the mempool while the wallet reads its blocks again, or a restored one for the first
/// time ([`Wallet::look_at_vault_spends`]): that can take hours, and a claim of a vault's coins that
/// comes meanwhile can be answered only until a block takes it.
#[derive(Default)]
struct VaultWatch {
    last: Option<Instant>,
}

impl VaultWatch {
    /// Look, if it is time to. A failure is for the sync's own calls to report.
    fn look(&mut self, wallet: &Mutex<Wallet>, src: &(impl ChainSource + ?Sized)) {
        if (self.last).is_some_and(|t| t.elapsed() < src.mempool_pause())
            || !lock(wallet).watches_vault_spends()
        {
            return;
        }
        if let Err(e) = Self::read(wallet, src) {
            tracing::debug!(error = %e, "could not look at the mempool while reading blocks again");
        }
        self.last = Some(Instant::now());
    }

    fn read(wallet: &Mutex<Wallet>, src: &(impl ChainSource + ?Sized)) -> Result<()> {
        let read = lock(wallet).begin_mempool_read();
        let present: HashSet<Txid> = node(src.mempool_txids())?.into_iter().collect();
        let unlooked = lock(wallet).unlooked_mempool(&present);
        let mut fetched = Vec::new();
        let mut lost = None;
        for txid in unlooked {
            match node(src.mempool_tx(&txid)) {
                Ok(tx) => fetched.extend(tx),
                // What has come is looked at all the same, and the next look asks for the rest.
                Err(e) => {
                    lost = Some(e);
                    break;
                }
            }
        }
        lock(wallet).look_at_vault_spends(read, &present, fetched)?;
        lost.map_or(Ok(()), Err)
    }
}

/// The vault scan failed: the wallet keeps where, for whoever shows the vaults, and the log says so
/// once for each block it stops at.
fn vault_scan_stopped(wallet: &Mutex<Wallet>, e: &WalletError, report: &mut SyncReport) {
    let mut w = lock(wallet);
    let height = w.vault_scan_next();
    report.vault_scan_pending = height.is_some();
    if w.note_vault_scan_stop() {
        tracing::warn!(error = %e, ?height, "the one-time vault scan stopped; it is tried again at every sync");
    } else {
        tracing::debug!(error = %e, ?height, "the one-time vault scan is still stopped");
    }
}

/// Go on with the one-time vault scan ([`Wallet::vault_scan_start`]), at most
/// [`VAULT_SCAN_STEP`] blocks, each fetched without holding the wallet. Stops early, to go on at
/// the next sync, when the node's block at a height is not the one the wallet synced there (a
/// reorganisation the next sync rolls back first).
fn vault_scan(
    wallet: &Mutex<Wallet>,
    src: &(impl ChainSource + ?Sized),
    report: &mut SyncReport,
) -> Result<()> {
    if lock(wallet).vault_scan_start()?.is_none() {
        return Ok(());
    }
    for _ in 0..VAULT_SCAN_STEP {
        let Some(height) = lock(wallet).vault_scan_next() else {
            break;
        };
        let Some(hash) = node(src.block_hash(height))? else {
            break;
        };
        if lock(wallet).block_hash(height) != Some(hash) {
            break;
        }
        let block = node(src.block(&hash))?;
        let mut w = lock(wallet);
        if w.vault_scan_next() != Some(height) || w.block_hash(height) != Some(hash) {
            break;
        }
        report.vault_found += w.apply_vault_scan_block(height, hash, &block)?;
        report.vault_scanned += 1;
    }
    report.vault_scan_pending = lock(wallet).vault_scan_next().is_some();
    Ok(())
}

/// Bring the wallet to the node's tip, go on with the one-time vault scan if one is due
/// ([`Wallet::vault_scan_start`], docs/WALLET.md "Vaults on the main network"), then refresh
/// unconfirmed transactions; spends of a vault's coins are looked for before that while blocks are
/// read again, and in a restored wallet's first scan ([`VaultWatch`]). The first sync
/// that does so while the node has caught up with the network ([`ChainSource::caught_up`]) ends
/// a restored wallet's scan ([`Wallet::finish_restore_scan`]) and a rescan
/// ([`Wallet::finish_rescan`]).
///
/// A wallet whose database is encrypted and locked ([WAL-13]) waits: this returns
/// [`WalletError::DbLocked`] without asking the node anything, and the first sync after an
/// unlock catches up from the last block the wallet recorded (the node keeps the blocks, so
/// nothing needs to be buffered).
pub fn sync(wallet: &Mutex<Wallet>, src: &(impl ChainSource + ?Sized)) -> Result<SyncReport> {
    let mut report = SyncReport::default();
    let mut vaults = VaultWork::default();
    // The wallet is not held while the node answers. A rescan asked for meanwhile, or another sync, moves its tip:
    // what was read for the old one is then out of date, above all that the scan is done, and the sync goes on.
    while !settle(wallet, src, &mut report, &mut vaults)? {}
    Ok(report)
}

/// One round of [`sync`]: follow the chain to the node's tip, then bring the unconfirmed transactions up to date
/// and end a scan that is done. False if the wallet's tip was moved by someone else meanwhile: nothing was
/// concluded from what the node said about the old one.
fn settle(
    wallet: &Mutex<Wallet>,
    src: &(impl ChainSource + ?Sized),
    report: &mut SyncReport,
    vaults: &mut VaultWork,
) -> Result<bool> {
    let AtTip { tip, read, present } = follow(wallet, src, report, vaults)?;
    let unseen = lock(wallet).unseen_mempool(&present);
    let mut fetched = Vec::with_capacity(unseen.len());
    for txid in unseen {
        if let Some(tx) = node(src.mempool_tx(&txid))? {
            fetched.push(tx);
        }
    }
    let scanning = {
        let mut w = lock(wallet);
        if w.tip() != tip {
            return Ok(false);
        }
        w.update_mempool(read, &present, fetched)?;
        w.restore_scanning() || w.rescanning()
    };
    // At the node's tip, with its mempool, and the node at the network's tip: a restored
    // wallet's first scan is done ([WAL-8]). A node still catching up has not shown the wallet
    // the old wallet's history yet, so the scan waits for a later sync.
    let caught_up = scanning && node(src.caught_up())?;
    let mut w = lock(wallet);
    if w.tip() != tip {
        return Ok(false);
    }
    if caught_up {
        w.finish_restore_scan()?;
        w.finish_rescan()?;
    } else if scanning {
        tracing::debug!("the scan waits for the node to catch up with the network");
    }
    report.height = w.synced_height();
    Ok(true)
}

/// Where [`follow`] arrived.
struct AtTip {
    /// The wallet's tip, the node's own when it answered.
    tip: Option<(u32, BlockHash)>,
    /// When the read of the node's mempool began.
    read: MempoolRead,
    /// What the mempool held.
    present: HashSet<Txid>,
}

/// Follow the chain to the node's tip. There the one-time vault scan has its turn, before the mempool is read: the
/// read is then not older than the scan, and knows the vaults it found.
fn follow(
    wallet: &Mutex<Wallet>,
    src: &(impl ChainSource + ?Sized),
    report: &mut SyncReport,
    vaults: &mut VaultWork,
) -> Result<AtTip> {
    if lock(wallet).is_db_sealed() {
        return Err(WalletError::DbLocked);
    }
    let mut races = 0;
    loop {
        let (tip, first, next) = {
            let w = lock(wallet);
            (w.tip(), w.first_synced_height(), w.next_sync_height())
        };
        // A block the source served without the wallet's transactions holds some: go back to
        // just below it and apply it again ([`ChainSource::rescan_from`]).
        if let Some(h) = node(src.rescan_from())?
            && tip.is_some_and(|(t, _)| h <= t)
        {
            let removed = lock(wallet).rollback_to(h.checked_sub(1))?;
            report.disconnected += u32::try_from(removed).unwrap_or(u32::MAX);
            tracing::info!(
                height = h,
                removed,
                "the source found wallet transactions below the synced tip"
            );
            continue;
        }
        // Reorg: our tip is no longer on the node's active chain. Walk back to the fork.
        if let Some((height, hash)) = tip
            && node(src.block_hash(height))? != Some(hash)
        {
            let first = first.unwrap_or(height);
            let mut keep = None;
            let mut h = height;
            loop {
                let ours = lock(wallet).block_hash(h);
                if ours.is_some() && node(src.block_hash(h))? == ours {
                    keep = Some(h);
                    break;
                }
                if h <= first {
                    break;
                }
                h -= 1;
            }
            // Recorded as a wallet event when it takes wallet transactions out of the chain.
            let removed = lock(wallet).reorg_to(keep, crate::wallet::now())?;
            report.disconnected += u32::try_from(removed).unwrap_or(u32::MAX);
            tracing::info!(removed, fork = ?keep, "wallet rolled back a reorganisation");
            continue;
        }
        if next > node(src.tip_height())? {
            if !std::mem::replace(&mut vaults.scanned, true)
                // It never holds up the rest: a failure is retried at the next sync.
                && let Err(e) = vault_scan(wallet, src, report)
            {
                vault_scan_stopped(wallet, &e, report);
            }
            // The wallet is not held while the node answers: a payment sent meanwhile is not in
            // the answer, and the wallet is told when the read began so it is not taken for
            // dropped.
            let read = lock(wallet).begin_mempool_read();
            let present: HashSet<Txid> = node(src.mempool_txids())?.into_iter().collect();
            // A block that came since the tip was asked for took its payments out of that mempool:
            // they are not gone, they are in a block the wallet has not read. Read it first.
            let at_tip = next > node(src.tip_height())?
                && match tip {
                    Some((height, hash)) => node(src.block_hash(height))? == Some(hash),
                    None => true,
                };
            if at_tip {
                return Ok(AtTip { tip, read, present });
            }
            continue;
        }
        vaults.watch.look(wallet, src);
        let Some(hash) = node(src.block_hash(next))? else {
            continue;
        };
        let block = node(src.block(&hash))?;
        let mut w = lock(wallet);
        if w.next_sync_height() != next {
            continue;
        }
        match w.apply_block(next, hash, &block) {
            Ok(found) => {
                report.connected += 1;
                report.found += found;
            }
            Err(WalletError::Invalid(e)) if races < MAX_RACES => {
                // The node reorganised between our calls; the next round sees it.
                tracing::debug!(error = %e, "chain moved during sync; retrying");
                races += 1;
            }
            Err(e) => return Err(e),
        }
    }
}
