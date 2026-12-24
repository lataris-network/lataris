//! What a shop that makes a payment request for every order asks of its wallet ([WAL-5],
//! [WAL-8]): the address window a restore from the words would need, now that many addresses in a
//! row were handed out and never paid; and whether a payment seen for an invoice is gone again.

use std::collections::{HashMap, HashSet};

use ltr_primitives::OutPoint;

use super::{MAX_RESCAN_GAP, Wallet, WalletKind, WalletOptions, program_of};
use crate::derive::KeyChain;
use crate::payreq::Invoice;
use crate::store::{TxRecord, TxStatus};

/// [`Wallet::restore_gap`] is given in steps of this many addresses, so that a number noted once
/// stays right for a while.
const RESTORE_GAP_STEP: u32 = 100;

/// The window to rescan with when a restore needs `needed` and looks through `window` by itself.
fn rescan_window(needed: u32, window: u32) -> Option<u32> {
    (needed > window).then(|| {
        needed
            .div_ceil(RESTORE_GAP_STEP)
            .saturating_mul(RESTORE_GAP_STEP)
            .min(MAX_RESCAN_GAP)
    })
}

impl Wallet {
    /// The smallest window ([WAL-5]) with which a restore from the words finds a payment to any
    /// receive address handed out so far, the unpaid ones included. A restore reads the chain
    /// from its start and looks this far past the highest address it has found paid *by then*:
    /// the payments count in the order of the chain, not in the order of the addresses, and all
    /// outputs of one transaction are looked at with the window from before it.
    pub fn restore_gap_needed(&self) -> u32 {
        let next = self.cursors.receive.next;
        let index_of: HashMap<&[u8; 32], u32> = (0..next)
            .filter_map(|i| Some((self.by_path.get(&self.path(KeyChain::Receive, i))?, i)))
            .collect();
        let mut paid: Vec<(u32, u32, u32)> = Vec::new();
        for r in self.txs.values() {
            if let TxStatus::Confirmed { height, pos } = r.status {
                let programs = r.tx.outputs.iter().filter_map(|o| program_of(&o.lock));
                paid.extend(programs.filter_map(|p| Some((height, pos, *index_of.get(p)?))));
            }
        }
        paid.sort_unstable();
        // The first address past every one the scan has found paid.
        let (mut from, mut needed) = (0u32, 0u32);
        for tx in paid.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            // Sorted, so its last output is the furthest one: a window that reaches it reaches all.
            if let Some(&(_, _, furthest)) = tx.last()
                && furthest >= from
            {
                needed = needed.max(furthest.saturating_sub(from).saturating_add(1));
                from = furthest.saturating_add(1);
            }
        }
        // And an address handed out and not paid yet may still be paid.
        needed.max(next.saturating_sub(from))
    }

    /// The window to give a rescan after a restore from the words, when the one a restore looks
    /// through by itself ([`WalletOptions::lookahead`]'s default) is no longer enough for the
    /// addresses handed out: [`Wallet::restore_gap_needed`], rounded up to a full hundred, and at
    /// most the widest a rescan takes ([`MAX_RESCAN_GAP`]): when more is needed, one rescan with it
    /// does not reach every address. `None` while a plain restore finds everything, and always in a
    /// shared wallet: made again from its setup file, it watches every address of the setup.
    pub fn restore_gap(&self) -> Option<u32> {
        let window = WalletOptions::default().lookahead;
        if self.kind == WalletKind::Multisig || self.cursors.receive.next <= window {
            return None;
        }
        rescan_window(self.restore_gap_needed(), window)
    }

    /// Whether a payment to `invoice`'s address was seen and is gone: neither in a block nor in
    /// the mempool any more, and not replaced by another payment to the same address that spends
    /// one of the same coins (a raised fee). Its payer may believe that they have paid.
    pub fn invoice_payment_dropped(&self, invoice: &Invoice) -> bool {
        let lock = invoice.address.lock();
        let pays = |r: &TxRecord| r.tx.outputs.iter().any(|o| o.lock == lock);
        let spent: HashSet<OutPoint> = self
            .txs
            .values()
            .filter(|r| Self::is_active(r) && pays(r))
            .flat_map(|r| r.tx.inputs.iter().map(|i| i.prevout))
            .collect();
        self.txs.values().any(|r| {
            r.status == TxStatus::Dropped
                && pays(r)
                && !r.tx.inputs.iter().any(|i| spent.contains(&i.prevout))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_named_is_a_full_hundred_that_a_rescan_takes() {
        // covers: [WAL-5]
        for (needed, named) in [
            (0, None),
            (100, None),
            (101, Some(200)),
            (200, Some(200)),
            (4_901, Some(5_000)),
            (5_000, Some(5_000)),
            (5_001, Some(MAX_RESCAN_GAP)),
            (u32::MAX, Some(MAX_RESCAN_GAP)),
        ] {
            assert_eq!(rescan_window(needed, 100), named, "{needed}");
        }
    }
}
