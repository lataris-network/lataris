//! Every lock the wallet recognises as its own, for a light client that matches compact block
//! filters against them (`crates/ltr-light`).

use ltr_primitives::OutputLock;

use super::Wallet;

impl Wallet {
    /// Every output lock this wallet recognises: one per key it holds, its whole look-ahead
    /// window included (P2PQH; P2PQMS in a multisig wallet), one per savings key and one per vault
    /// ([WAL-15]).
    pub fn watched_locks(&self) -> Vec<OutputLock> {
        let mut locks: Vec<OutputLock> = self.keys.keys().map(|p| self.lock_for(p)).collect();
        locks.extend(self.savings.values().map(crate::savings::SavingsKey::lock));
        locks.extend(self.vault_locks());
        locks
    }
}
