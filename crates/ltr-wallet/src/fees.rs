//! Spending limits (docs/WALLET.md, "Fee cap" and "Dust warning"): a fee cap the wallet applies
//! to what it builds, and the dynamic dust check: an output worth less than the fee of spending
//! it later.

use ltr_primitives::{Amount, OutPoint, Transaction, TxIn, Txid};

use crate::coinselect::fee_for;
use crate::error::{Result, WalletError};
use crate::pslt::{MAX_FEE_RATE, p2pqh_witness_template};
use crate::wallet::SEQUENCE_ENABLE_LOCKTIME;

/// Default highest fee rate the wallet builds at without an explicit override (units/vB).
pub const DEFAULT_MAX_FEE_RATE: u64 = 100;
/// Default highest fee the wallet builds without an explicit override: 0.01 LTR.
pub const DEFAULT_MAX_FEE: u64 = 1_000_000;

/// The weight one signed P2PQH input adds to a transaction: its outpoint, sequence and full-size
/// witness (an ML-DSA-65 public key and signature), measured on a transaction, not assumed.
pub fn p2pqh_input_weight() -> u64 {
    let tx = |inputs: usize| Transaction {
        version: 2,
        inputs: (0..inputs)
            .map(|_| TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: SEQUENCE_ENABLE_LOCKTIME,
                witness: p2pqh_witness_template(),
            })
            .collect(),
        outputs: Vec::new(),
        lock_time: 0,
    };
    tx(2).weight().saturating_sub(tx(1).weight())
}

/// What spending one P2PQH output later costs at `fee_rate` units/vB: the fee for the weight of
/// its input, in units.
pub fn spend_cost(fee_rate: u64) -> u64 {
    fee_for(p2pqh_input_weight(), fee_rate)
}

/// Whether an output of `value` is worth less than the fee of spending it at `fee_rate`: it
/// would cost more to spend than it holds. Equal is not uneconomic.
pub fn is_uneconomic(value: Amount, fee_rate: u64) -> bool {
    value.units() < spend_cost(fee_rate)
}

/// The fee cap the wallet applies to transactions it builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeLimits {
    /// The highest fee rate, units/vB (at most [`MAX_FEE_RATE`]).
    pub max_fee_rate: u64,
    /// The highest fee.
    pub max_fee: Amount,
}

impl Default for FeeLimits {
    fn default() -> Self {
        Self {
            max_fee_rate: DEFAULT_MAX_FEE_RATE,
            max_fee: Amount::from_units(DEFAULT_MAX_FEE),
        }
    }
}

impl FeeLimits {
    /// Limits with a rate of 1..=[`MAX_FEE_RATE`] units/vB and a fee of at least one unit.
    pub fn new(max_fee_rate: u64, max_fee: Amount) -> Result<Self> {
        if !(1..=MAX_FEE_RATE).contains(&max_fee_rate) {
            return Err(WalletError::Invalid(format!(
                "the fee-rate cap must be 1..={MAX_FEE_RATE} units/vB"
            )));
        }
        if max_fee == Amount::ZERO || !max_fee.is_valid_money() {
            return Err(WalletError::Invalid(
                "the fee cap must be more than zero".into(),
            ));
        }
        Ok(Self {
            max_fee_rate,
            max_fee,
        })
    }

    /// Why a transaction of `vsize` virtual bytes paying `fee` is over the cap, if it is. The
    /// rate is compared exactly (`fee > max_fee_rate × vsize`), so a payment built at exactly
    /// the cap passes; so does a fee of exactly `max_fee`.
    pub fn exceeded(&self, fee: Amount, vsize: u64) -> Option<String> {
        let vsize = vsize.max(1);
        if u128::from(fee.units()) > u128::from(self.max_fee_rate) * u128::from(vsize) {
            return Some(format!(
                "the fee rate of {} units/vB is above this wallet's cap of {} units/vB; allow a \
                 high fee explicitly if this is intended",
                fee.units().div_ceil(vsize),
                self.max_fee_rate
            ));
        }
        if fee > self.max_fee {
            return Some(format!(
                "the fee of {fee} LTR is above this wallet's cap of {} LTR; allow a high fee \
                 explicitly if this is intended",
                self.max_fee
            ));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn input_weight_is_measured() {
        // 36 bytes of outpoint + 4 of sequence at 4 WU each, then the witness at 1 WU each.
        let w = p2pqh_witness_template();
        let witness: u64 = ltr_primitives::encode::Encode::encode(&w).len() as u64;
        assert_eq!(p2pqh_input_weight(), 40 * 4 + witness);
        assert_eq!(spend_cost(1), p2pqh_input_weight().div_ceil(4));
    }

    #[test]
    fn uneconomic_at_exact_boundaries() {
        for rate in [1, 2, 10, 37, 1_000] {
            let cost = spend_cost(rate);
            assert!(is_uneconomic(Amount::from_units(cost - 1), rate), "{rate}");
            assert!(!is_uneconomic(Amount::from_units(cost), rate), "{rate}");
            assert!(!is_uneconomic(Amount::from_units(cost + 1), rate), "{rate}");
        }
    }

    #[test]
    fn fee_cap_at_exact_boundaries() {
        let l = FeeLimits::new(100, Amount::from_units(1_000_000)).unwrap();
        // Rate: exactly 100 units/vB passes, one unit more over the whole transaction does not.
        assert_eq!(l.exceeded(Amount::from_units(100 * 1_400), 1_400), None);
        let e = l
            .exceeded(Amount::from_units(100 * 1_400 + 1), 1_400)
            .unwrap();
        assert!(
            e.contains("101 units/vB") && e.contains("cap of 100"),
            "{e}"
        );
        // Fee: exactly the cap passes, one unit more does not.
        assert_eq!(l.exceeded(Amount::from_units(1_000_000), 20_000), None);
        let e = l.exceeded(Amount::from_units(1_000_001), 20_000).unwrap();
        assert!(e.contains("cap of 0.01"), "{e}");
        assert_eq!(FeeLimits::default(), l);
        assert!(FeeLimits::new(0, Amount::from_units(1)).is_err());
        assert!(FeeLimits::new(MAX_FEE_RATE + 1, Amount::from_units(1)).is_err());
        assert!(FeeLimits::new(MAX_FEE_RATE, Amount::ZERO).is_err());
        assert!(FeeLimits::new(MAX_FEE_RATE, Amount::from_units(1)).is_ok());
    }
}
