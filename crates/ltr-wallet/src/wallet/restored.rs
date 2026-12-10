//! A wallet restored from its words ([WAL-8], [WAL-5]). Invoices and the record of which
//! addresses were handed out are not in the words, so a restored wallet cannot know which unused
//! addresses the old wallet gave to payers. It therefore hands out no address at all until its
//! first scan reaches the node's tip while the node has caught up with the network (out of its
//! initial block download), and then none from before the restore: not the used ones
//! (any address with history counts as used, whatever the wallet's records say), and not the
//! `GAP_LIMIT − 1` unused receive addresses after the last used one, which the old wallet may
//! have handed out for invoices that were never paid. The first address it hands out is the last
//! one a restore with the [WAL-5] window still scans, so a later restore finds a payment to it;
//! but if nothing pays it, a later restore of the same words computes the same first address and
//! hands it out again (nothing on the chain shows it was handed out).
//! A payment to an address from before the restore is an ordinary receipt and never counts
//! towards an invoice: an invoice is credited only with payments to the address this wallet
//! handed out for it.

use ltr_primitives::{OutputLock, Transaction};

use super::{Batch, GAP_LIMIT, Wallet};
use crate::derive::KeyChain;
use crate::error::{Result, WalletError};

/// The meta key of a restored wallet's scan state.
pub(super) const RESTORE_META: &str = "restore";

/// Where a restored wallet's first scan stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RestoreScan {
    /// Scanning the chain for the history from before the restore: no address is handed out.
    Scanning,
    /// The scan reached the node's tip, with the node caught up with the network. Receive
    /// indexes below `end` are from before the restore:
    /// the used ones, and the unused ones after the last used one that the old wallet may have
    /// handed out.
    Done {
        /// The first receive index this wallet hands out itself.
        end: u32,
    },
}

impl RestoreScan {
    pub(super) fn encode(self) -> Vec<u8> {
        match self {
            Self::Scanning => vec![0],
            Self::Done { end } => {
                let mut v = vec![1];
                v.extend_from_slice(&end.to_le_bytes());
                v
            }
        }
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<Self> {
        match bytes {
            [0] => Ok(Self::Scanning),
            [1, rest @ ..] => <[u8; 4]>::try_from(rest)
                .map(|b| Self::Done {
                    end: u32::from_le_bytes(b),
                })
                .map_err(|_| WalletError::Db("bad restore record".into())),
            _ => Err(WalletError::Db("bad restore record".into())),
        }
    }
}

/// Why a restored wallet that is still scanning hands out no address.
pub const RESTORE_SCANNING: &str = "this wallet was restored from its words and is still scanning the chain for \
     the addresses it used before: it hands out addresses once the scan reaches the node's tip and \
     the node has caught up with the network";

impl Wallet {
    /// True while a wallet restored from its words ([`Wallet::create_restored`]) has not
    /// finished its first scan: it hands out no address until then.
    pub fn restore_scanning(&self) -> bool {
        self.restore == Some(RestoreScan::Scanning)
    }

    /// For a restored wallet whose scan is done, the first receive index it handed out itself:
    /// those below are from before the restore. `None` for a wallet that was not restored, or
    /// is still scanning.
    pub fn pre_restore_receive_end(&self) -> Option<u32> {
        match self.restore {
            Some(RestoreScan::Done { end }) => Some(end),
            _ => None,
        }
    }

    /// Whether the receive address at `index` is from before the restore: always while a
    /// restored wallet is scanning, never for a wallet that was not restored.
    pub fn is_pre_restore_receive_index(&self, index: u32) -> bool {
        match self.restore {
            None => false,
            Some(RestoreScan::Scanning) => true,
            Some(RestoreScan::Done { end }) => index < end,
        }
    }

    /// Whether `tx` pays one of this wallet's receive addresses from before the restore: a
    /// payment to an old address (an old payment link, perhaps), shown as an ordinary receipt.
    pub fn pays_pre_restore_address(&self, tx: &Transaction) -> bool {
        self.restore.is_some()
            && tx.outputs.iter().any(|o| {
                self.path_of(&o.lock).is_some_and(|p| {
                    p.chain == KeyChain::Receive && self.is_pre_restore_receive_index(p.index)
                })
            })
    }

    /// Whether any transaction the wallet knows of (dropped ones included) pays `lock`.
    pub(super) fn has_history(&self, lock: &OutputLock) -> bool {
        self.txs
            .values()
            .any(|r| r.tx.outputs.iter().any(|o| o.lock == *lock))
    }

    /// Refuse to hand out an address while a restored wallet is scanning, or while a rescan
    /// has not reached the node's tip ([`Wallet::rescanning`]).
    pub(super) fn check_not_scanning(&self) -> Result<()> {
        if self.restore_scanning() {
            return Err(WalletError::Invalid(RESTORE_SCANNING.into()));
        }
        if self.rescanning() {
            return Err(WalletError::Invalid(super::RESCANNING.into()));
        }
        Ok(())
    }

    /// A sync reached the node's tip, and the node has caught up with the network (the caller,
    /// [`crate::sync()`], asks it). For a restored wallet still scanning, the scan is done
    /// (unless the address gap was exceeded while the key pool could not grow: then it is not
    /// complete, and the wallet keeps waiting for an unlock and the rescan it starts): receive
    /// addresses are handed out from the last one a [WAL-5] restore scans, `GAP_LIMIT` past the
    /// last used one. Returns whether it finished now.
    pub fn finish_restore_scan(&mut self) -> Result<bool> {
        if !self.restore_scanning() || self.gap_exceeded {
            return Ok(false);
        }
        let floor = self.cursors.receive.used.map_or(0, |u| u.saturating_add(1));
        let end = floor.saturating_add(GAP_LIMIT.saturating_sub(1));
        let mut batch = Batch::default();
        if self.cursors.receive.next < end {
            self.cursors.receive.next = end;
            self.next_meta(&mut batch);
        }
        let done = RestoreScan::Done { end };
        batch.meta.push((RESTORE_META.into(), done.encode()));
        self.top_up(&mut batch);
        self.store.commit(&batch)?;
        self.restore = Some(done);
        tracing::info!(
            first_index = end,
            "restore scan complete: addresses from before the restore are not handed out again"
        );
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_scan_state_round_trips() {
        for s in [
            RestoreScan::Scanning,
            RestoreScan::Done { end: 0 },
            RestoreScan::Done { end: 39 },
        ] {
            assert_eq!(RestoreScan::decode(&s.encode()).unwrap(), s);
        }
        assert!(RestoreScan::decode(&[]).is_err());
        assert!(RestoreScan::decode(&[1, 2]).is_err());
        assert!(RestoreScan::decode(&[2]).is_err());
    }
}
