//! Following the node's active chain: apply new blocks, roll back reorganised ones, track the
//! mempool. The wallet lock is never held while talking to the node.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ltr_primitives::{Block, BlockHash, Transaction, Txid};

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
}

fn lock(w: &Mutex<Wallet>) -> MutexGuard<'_, Wallet> {
    w.lock().unwrap_or_else(PoisonError::into_inner)
}

fn node<T>(r: std::result::Result<T, String>) -> Result<T> {
    r.map_err(WalletError::Node)
}

/// Retries after a block failed to apply (the chain moved under us) before giving up.
const MAX_RACES: u32 = 10;

/// Bring the wallet to the node's tip, then refresh unconfirmed transactions. The first sync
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
    // The wallet is not held while the node answers. A rescan asked for meanwhile, or another sync, moves its tip:
    // what was read for the old one is then out of date, above all that the scan is done, and the sync goes on.
    while !settle(wallet, src, &mut report)? {}
    Ok(report)
}

/// One round of [`sync`]: follow the chain to the node's tip, then bring the unconfirmed transactions up to date
/// and end a scan that is done. False if the wallet's tip was moved by someone else meanwhile: nothing was
/// concluded from what the node said about the old one.
fn settle(
    wallet: &Mutex<Wallet>,
    src: &(impl ChainSource + ?Sized),
    report: &mut SyncReport,
) -> Result<bool> {
    let AtTip { tip, read, present } = follow(wallet, src, report)?;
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

/// Follow the chain to the node's tip.
fn follow(
    wallet: &Mutex<Wallet>,
    src: &(impl ChainSource + ?Sized),
    report: &mut SyncReport,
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
