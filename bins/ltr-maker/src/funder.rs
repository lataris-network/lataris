//! The maker's Bitcoin wallet in `bitcoind`: builds (never broadcasts) the transaction that
//! funds an HTLC, keeping `btc_fee_reserve` satoshis aside for refund fee bumps.

use std::sync::Arc;

use ltr_swap::btc::fees::FeeRate;
use ltr_swap::btc::rpc::{BitcoindRpc, btc_to_sats};
use ltr_swap::btc::tx::Tx;
use ltr_swap::engine::BtcFunder;
use ltr_swap::net::BtcNetwork;
use ltr_swap::{Result, SwapError};
use serde_json::{Value, json};

/// `bitcoind`'s wallet as the maker's [`BtcFunder`].
pub struct BitcoindFunder {
    rpc: Arc<BitcoindRpc>,
    network: BtcNetwork,
    fee_reserve: u64,
}

/// A satoshi amount as the decimal string `bitcoind` takes (no floating point).
pub fn sats_to_btc(sats: u64) -> String {
    format!("{}.{:08}", sats / 100_000_000, sats % 100_000_000)
}

impl BitcoindFunder {
    /// The wallet behind `rpc` (a `/wallet/<name>` URL).
    pub fn new(rpc: Arc<BitcoindRpc>, network: BtcNetwork, fee_reserve: u64) -> Self {
        Self {
            rpc,
            network,
            fee_reserve,
        }
    }

    /// The wallet's trusted balance in satoshis.
    pub fn balance(&self) -> Result<u64> {
        let b = self.rpc.call("getbalances", json!([]))?;
        let trusted = b
            .get("mine")
            .and_then(|m| m.get("trusted"))
            .map(ToString::to_string)
            .ok_or_else(|| SwapError::Source {
                source_name: "bitcoind wallet".into(),
                detail: "no balance".into(),
            })?;
        btc_to_sats(&trusted)
    }
}

impl BtcFunder for BitcoindFunder {
    fn fund(&self, script_pubkey: &[u8], amount: u64, rate: FeeRate) -> Result<Tx> {
        let need = amount
            .checked_add(self.fee_reserve)
            .ok_or_else(|| SwapError::overflow("amount"))?;
        if self.balance()? < need {
            return Err(SwapError::Refused(
                "the Bitcoin wallet cannot lock this and keep its fee reserve".into(),
            ));
        }
        let address = ltr_swap::btc::address::from_script(script_pubkey, self.network)?;
        // sat/vB with three decimals, from sat/kvB.
        let fee_rate = format!("{}.{:03}", rate.0 / 1_000, rate.0 % 1_000);
        let mut output = serde_json::Map::new();
        output.insert(address, Value::String(sats_to_btc(amount)));
        let created = self.rpc.call(
            "walletcreatefundedpsbt",
            json!([[], [Value::Object(output)], 0, { "fee_rate": fee_rate, "replaceable": true }]),
        )?;
        let psbt = created
            .get("psbt")
            .and_then(Value::as_str)
            .ok_or_else(|| SwapError::Refused("no PSBT".into()))?;
        let signed = self.rpc.call("walletprocesspsbt", json!([psbt, true]))?;
        let psbt = signed
            .get("psbt")
            .and_then(Value::as_str)
            .ok_or_else(|| SwapError::Refused("not signed".into()))?;
        let fin = self.rpc.call("finalizepsbt", json!([psbt, true]))?;
        if fin.get("complete").and_then(Value::as_bool) != Some(true) {
            return Err(SwapError::Refused(
                "the wallet could not sign the lock".into(),
            ));
        }
        let hex_tx = fin
            .get("hex")
            .and_then(Value::as_str)
            .ok_or_else(|| SwapError::Refused("no transaction".into()))?;
        Tx::deserialize(&hex::decode(hex_tx).map_err(|e| SwapError::Decode(e.to_string()))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn btc_strings() {
        assert_eq!(sats_to_btc(1), "0.00000001");
        assert_eq!(sats_to_btc(150_000_000), "1.50000000");
    }
}
