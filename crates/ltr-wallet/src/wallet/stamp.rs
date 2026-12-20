//! File stamps (docs/WALLET.md, "File stamps"): a payment of nothing to anyone, with a stamp's
//! data carrier (`ltr_primitives::stamp`) as its one other output and the change back to the
//! wallet. The fee is the only cost.

use ltr_crypto::Hash256;
use ltr_primitives::{Amount, TxOut};

use super::{SpendOptions, Wallet, check_rate_cap};
use crate::error::{Result, WalletError};
use crate::pslt::{MAX_FEE_RATE, OutputRole, Pslt};

impl Wallet {
    /// An unsigned PSLT carrying the stamp of `digest` (a value-0 data carrier, inside [LOCK-1]
    /// and [POL-2]), paid for from the wallet's coins at `fee_rate`, under `options` (coin control
    /// and the fee cap, as for a payment).
    pub fn create_stamp_pslt(
        &mut self,
        digest: &Hash256,
        fee_rate: u64,
        options: &SpendOptions,
    ) -> Result<Pslt> {
        if fee_rate == 0 {
            return Err(WalletError::reasoned(
                "fee_too_low",
                "the fee rate must be at least 1 unit/vB",
            ));
        }
        if fee_rate > MAX_FEE_RATE {
            return Err(WalletError::reasoned(
                "fee_too_high",
                format!("the fee rate must be at most {MAX_FEE_RATE} units/vB"),
            )
            .with_arg("max", MAX_FEE_RATE));
        }
        check_rate_cap(fee_rate, options.limits)?;
        if options.coins.spend_only && options.coins.inputs.is_empty() {
            return Err(WalletError::Invalid(
                "spend only the chosen coins: choose at least one".into(),
            ));
        }
        if self.synced_height().is_none() {
            return Err(WalletError::Invalid("the wallet has not synced yet".into()));
        }
        let carrier = TxOut {
            value: Amount::ZERO,
            lock: ltr_primitives::stamp::lock(digest),
        };
        self.create_pslt_for(vec![(carrier, OutputRole::Payment)], fee_rate, options)
    }
}
