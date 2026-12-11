//! What the wallet keeps and builds for swaps (docs/SWAPS.md, swaps design §4.2).
//!
//! - Swap rows ([`RowKind::Swap`](crate::dbseal::RowKind), kind 8 of [WAL-13]): each swap's
//!   record by its 16-byte id, as the swap engine (`ltr-swap`) serialises it, and the swap
//!   counter `n` under the key `counter`. The wallet does not read the records; it keeps them
//!   durable (written before the engine broadcasts anything) and, in an encrypted database,
//!   sealed like every other row: readable only while the wallet is unlocked. They hold no secret.
//! - The [WAL-1] seed, for the swap keys (Bitcoin BIP84 account 7', Lataris `m/204'/coin'/4'/…`,
//!   secrets `m/206'/coin'/n'/j'`), derived by `ltr-swap`.
//! - The funding of a swap's policy-tree lock, with the swap's 78-byte memo as a data carrier.

use std::collections::BTreeMap;

use ltr_crypto::Hash256;
use ltr_primitives::lock::LockKind;
use ltr_primitives::{ActiveVersions, Address, Amount, OutputLock, Transaction, TxOut};
use zeroize::Zeroizing;

use super::{SpendOptions, Wallet, check_spend};
use crate::error::{Result, WalletError};
use crate::pslt::{OutputRole, Pslt};
use crate::store::Batch;

/// The length of a swap memo (design §4.3).
pub(crate) const SWAP_MEMO_LEN: usize = 78;
/// The dust limit of a policy-tree output ([POL-3], provisional).
pub(crate) const DUST_LIMIT_POLICY_TREE: u64 = 6_000;
/// The key of the swap counter among the swap rows.
const COUNTER_KEY: &[u8] = b"counter";
/// Swap rows are records (16-byte keys), the counter, or a setting (a named key of another
/// length, such as the makers a user added).
const RECORD_KEY_LEN: usize = 16;

impl Wallet {
    /// Read the swap rows of a database.
    pub(super) fn load_swap_rows(&mut self, rows: Vec<(Vec<u8>, Vec<u8>)>) -> Result<()> {
        let mut swaps = BTreeMap::new();
        let mut settings = BTreeMap::new();
        let mut next = 0;
        for (key, value) in rows {
            if key == COUNTER_KEY {
                next = <[u8; 4]>::try_from(value.as_slice())
                    .map(u32::from_le_bytes)
                    .map_err(|_| WalletError::Db("bad swap counter".into()))?;
            } else if let Ok(id) = <[u8; RECORD_KEY_LEN]>::try_from(key.as_slice()) {
                swaps.insert(id, value);
            } else {
                let name = String::from_utf8(key)
                    .map_err(|_| WalletError::Db("bad swap row key".into()))?;
                settings.insert(name, value);
            }
        }
        self.swaps = swaps;
        self.swap_settings = settings;
        self.swap_next = next;
        Ok(())
    }

    /// Every swap row, by id.
    pub fn swap_rows(&self) -> Vec<([u8; 16], Vec<u8>)> {
        self.swaps.iter().map(|(k, v)| (*k, v.clone())).collect()
    }

    /// The row of swap `id`.
    pub fn swap_row(&self, id: &[u8; 16]) -> Option<Vec<u8>> {
        self.swaps.get(id).cloned()
    }

    /// Store the row of swap `id`, durably, before returning (the engine broadcasts only what a
    /// stored record knows). An encrypted database refuses while it is sealed.
    pub fn put_swap_row(&mut self, id: [u8; 16], value: Vec<u8>) -> Result<()> {
        let batch = Batch {
            swaps: vec![(id.to_vec(), value.clone())],
            ..Batch::default()
        };
        self.store.commit(&batch)?;
        self.swaps.insert(id, value);
        Ok(())
    }

    /// The next unused swap index `n`, counted as used (durably) when this returns.
    pub fn next_swap_index(&mut self) -> Result<u32> {
        let n = self.swap_next;
        let next = n
            .checked_add(1)
            .ok_or_else(|| WalletError::Invalid("no swap index left".into()))?;
        self.set_swap_counter(next)?;
        Ok(n)
    }

    /// Make the swap counter at least `n + 1` (a restore found swap `n`); never lowers it.
    pub fn bump_swap_index_past(&mut self, n: u32) -> Result<()> {
        let want = n
            .checked_add(1)
            .ok_or_else(|| WalletError::Invalid("no swap index left".into()))?;
        if self.swap_next < want {
            self.set_swap_counter(want)?;
        }
        Ok(())
    }

    fn set_swap_counter(&mut self, next: u32) -> Result<()> {
        let batch = Batch {
            swaps: vec![(COUNTER_KEY.to_vec(), next.to_le_bytes().to_vec())],
            ..Batch::default()
        };
        self.store.commit(&batch)?;
        self.swap_next = next;
        Ok(())
    }

    /// A swap setting (such as the makers the user added), by name.
    pub fn swap_setting(&self, name: &str) -> Option<Vec<u8>> {
        self.swap_settings.get(name).cloned()
    }

    /// Store a swap setting, durably. `name` is not 16 bytes long and not `counter`.
    pub fn put_swap_setting(&mut self, name: &str, value: Vec<u8>) -> Result<()> {
        if name.len() == RECORD_KEY_LEN || name.as_bytes() == COUNTER_KEY || name.is_empty() {
            return Err(WalletError::Invalid(format!(
                "{name:?} is not a swap setting name"
            )));
        }
        let batch = Batch {
            swaps: vec![(name.as_bytes().to_vec(), value.clone())],
            ..Batch::default()
        };
        self.store.commit(&batch)?;
        self.swap_settings.insert(name.to_owned(), value);
        Ok(())
    }

    /// The wallet's transactions that carry a swap memo (a 78-byte data carrier starting
    /// `0x01`, design §4.3): what a restore from the words reads on Lataris (§4.4).
    pub fn swap_memo_transactions(&self) -> Vec<Transaction> {
        self.txs
            .values()
            .filter(|r| {
                r.tx.outputs.iter().any(|o| {
                    matches!(o.lock.kind(), LockKind::DataCarrier(d) if d.len() == SWAP_MEMO_LEN && d.first() == Some(&0x01))
                })
            })
            .map(|r| r.tx.clone())
            .collect()
    }

    /// The [WAL-1] seed the swap keys are derived from (docs/SWAPS.md): only while unlocked, and
    /// only for a wallet that holds its secrets.
    pub fn swap_seed(&mut self) -> Result<Zeroizing<[u8; 64]>> {
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        self.seed().ok_or(WalletError::Locked)
    }

    /// Whether policy-tree outputs (version 0x05) are active for the next block.
    pub fn policy_tree_active(&self) -> bool {
        self.params
            .policy_tree_active(self.synced_height().map_or(0, |h| h.saturating_add(1)))
    }

    /// [`WalletError::Invalid`] unless policy-tree outputs are active for the next block.
    pub(super) fn check_policy_tree_active(&self) -> Result<()> {
        if self.policy_tree_active() {
            return Ok(());
        }
        Err(WalletError::Invalid(format!(
            "policy-tree outputs (version 0x05) are not active for the next block on {} (ADR \
             0019): swaps cannot lock coins here",
            self.network().name()
        )))
    }

    /// An unsigned PSLT paying `amount` to the policy tree `root` ([PT-TREE]) with `data` (a
    /// swap's 78-byte memo, design §4.3) as a data carrier beside it, change back to the wallet,
    /// at `fee_rate`, under the default fee cap. Refused unless policy-tree outputs are active for
    /// the next block, and below their dust limit.
    pub fn create_tree_funding_pslt(
        &mut self,
        root: &[u8; 32],
        amount: Amount,
        data: &[u8],
        fee_rate: u64,
    ) -> Result<Pslt> {
        self.check_policy_tree_active()?;
        let lock = OutputLock::policy_tree(&Hash256::from_bytes(*root));
        let to = Address::from_lock_active(
            &lock,
            self.network(),
            ActiveVersions::NONE.with_policy_tree(true),
        )
        .ok_or_else(|| WalletError::Invalid("no address for the swap's lock".into()))?;
        let options = SpendOptions::default();
        check_spend(&[(to, amount)], fee_rate, &options)?;
        if self.synced_height().is_none() {
            return Err(WalletError::Invalid("the wallet has not synced yet".into()));
        }
        let mut outputs = self.payment_outputs(&[(to, amount)])?;
        let carrier = OutputLock::data(data)
            .ok_or_else(|| WalletError::Invalid("the swap memo is too long".into()))?;
        outputs.push((
            TxOut {
                value: Amount::ZERO,
                lock: carrier,
            },
            OutputRole::Payment,
        ));
        self.create_pslt_for(outputs, fee_rate, &options)
    }
}
