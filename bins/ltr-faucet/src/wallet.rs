//! The wallet that pays: `ltr-walletd`, over its JSON-RPC API.
//!
//! A batch is built in three steps so its txid is known, and recorded, before anything reaches the
//! network: `createpslt` (the wallet picks coins and adds change), `signpslt`, and `finalizepslt`
//! without broadcasting. Only then is it broadcast with `finalizepslt` again. Broadcasting the
//! same signed PSLT twice sends the same transaction, which can confirm only once. A replacement
//! names the coins it must spend (`createpslt` coin control), so it conflicts with the
//! transaction it replaces.

use std::collections::BTreeMap;
use std::time::Duration;

use ltr_primitives::{Amount, Network};
use ltr_rpc::client::{Client, ClientError};
use ltr_rpc::error::{
    DESERIALIZATION_ERROR, INVALID_ADDRESS_OR_KEY, VERIFY_ALREADY_IN_CHAIN, VERIFY_ERROR,
    VERIFY_REJECTED,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

/// How long the wallet stays unlocked after each unlock (seconds): long enough to sign one batch.
const UNLOCK_SECS: u64 = 120;

/// A signed transaction, not yet broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    /// Its txid.
    pub txid: String,
    /// The signed PSLT (base64).
    pub pslt: String,
    /// The fee rate it pays (units/vB), as the wallet reported it.
    pub fee_rate: Option<u64>,
}

/// Why a broadcast did not succeed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BroadcastError {
    /// The transaction is already in a block: it was sent before.
    #[error("already in the block chain")]
    AlreadyConfirmed,
    /// The node refused it (missing or spent inputs, policy, fee).
    #[error("refused: {0}")]
    Rejected(String),
    /// No answer, or one that does not say what happened: it may have been sent.
    #[error("unknown outcome: {0}")]
    Unknown(String),
}

/// Where a transaction is, as the wallet service sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxState {
    /// In a block.
    Confirmed,
    /// In the node's mempool (as of the wallet's last look).
    Mempool,
    /// Neither: never sent, refused, or dropped from the mempool. It may still be in other
    /// nodes' mempools, or in a block the wallet has not seen yet.
    Unknown,
}

/// Anything else that failed in the wallet.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("wallet service: {0}")]
pub struct WalletError(pub String);

/// What the faucet needs from a wallet.
pub trait PayWallet: Send + Sync {
    /// Make the wallet ready to sign (unlock it).
    fn prepare(&self) -> Result<(), WalletError>;
    /// A signed transaction paying `outputs` (address → units) at `fee_rate` units/vB (the
    /// wallet's estimate when `None`), spending every coin in `spend` (`"<txid>:<vout>"`) and
    /// more if needed. Nothing is broadcast.
    fn create_signed(
        &self,
        outputs: &BTreeMap<String, u64>,
        fee_rate: Option<u64>,
        spend: &[String],
    ) -> Result<Signed, WalletError>;
    /// The coins a signed PSLT spends, as `"<txid>:<vout>"`.
    fn inputs(&self, pslt: &str) -> Result<Vec<String>, WalletError>;
    /// Broadcast a signed PSLT; its txid on success (also when the node already held it).
    fn broadcast(&self, pslt: &str) -> Result<String, BroadcastError>;
    /// Where the wallet sees `txid`.
    fn tx_state(&self, txid: &str) -> Result<TxState, WalletError>;
    /// Confirmed balance (units).
    fn balance(&self) -> Result<u64, WalletError>;
    /// An address that pays the faucet, to show for returning coins.
    fn address(&self) -> Result<String, WalletError>;
}

/// `ltr-walletd` over JSON-RPC.
pub struct RpcWallet {
    client: Client,
    password: Zeroizing<String>,
}

fn err(method: &str, e: &ClientError) -> WalletError {
    WalletError(format!("{method}: {e}"))
}

impl RpcWallet {
    /// Talk to the wallet service through `client`; unlock with `password`.
    pub fn new(client: Client, password: Zeroizing<String>) -> Self {
        Self { client, password }
    }

    /// The default request timeout: signing a large batch takes a while.
    pub const TIMEOUT: Duration = Duration::from_secs(120);

    fn call(&self, method: &str, params: &Value) -> Result<Value, WalletError> {
        self.client
            .request(method, params)
            .map_err(|e| err(method, &e))
    }

    /// Check that a wallet is loaded, can sign alone, and is on `network`.
    pub fn check(&self, network: Network) -> Result<(), WalletError> {
        let info = self.call("getwalletinfo", &json!([]))?;
        let on = info.get("network").and_then(Value::as_str).unwrap_or("");
        if on != network.name() {
            return Err(WalletError(format!(
                "the wallet service is on {on}, not {}",
                network.name()
            )));
        }
        if info.get("loaded") != Some(&Value::Bool(true)) {
            return Err(WalletError(
                "no wallet loaded: create the faucet's wallet first (docs/TESTNET.md)".into(),
            ));
        }
        if info.get("kind").and_then(Value::as_str) != Some("hd") {
            return Err(WalletError(
                "the faucet needs a wallet that signs alone (not watch-only or multisig)".into(),
            ));
        }
        Ok(())
    }
}

/// A decimal string of `units` for the wallet's amount parameters.
fn coins(units: u64) -> String {
    Amount::from_units(units).to_string()
}

impl PayWallet for RpcWallet {
    fn prepare(&self) -> Result<(), WalletError> {
        self.call("unlock", &json!([self.password.as_str(), UNLOCK_SECS]))
            .map(|_| ())
    }

    fn create_signed(
        &self,
        outputs: &BTreeMap<String, u64>,
        fee_rate: Option<u64>,
        spend: &[String],
    ) -> Result<Signed, WalletError> {
        let outs: serde_json::Map<String, Value> = outputs
            .iter()
            .map(|(a, u)| (a.clone(), Value::String(coins(*u))))
            .collect();
        // `inputs` are spent first; `add_inputs` lets the wallet add coins for a higher fee.
        let created = self.call("createpslt", &json!([outs, fee_rate, spend, true]))?;
        let pslt = created
            .get("pslt")
            .and_then(Value::as_str)
            .ok_or_else(|| WalletError("createpslt: no pslt in the answer".into()))?;
        let rate = created.get("fee_rate").and_then(Value::as_u64).or(fee_rate);
        let signed = self.call("signpslt", &json!([pslt]))?;
        if signed.get("complete") != Some(&Value::Bool(true)) {
            return Err(WalletError(
                "signpslt: the transaction is not fully signed".into(),
            ));
        }
        let pslt = signed
            .get("pslt")
            .and_then(Value::as_str)
            .ok_or_else(|| WalletError("signpslt: no pslt in the answer".into()))?
            .to_owned();
        let fin = self.call("finalizepslt", &json!([pslt, false]))?;
        let txid = fin
            .get("txid")
            .and_then(Value::as_str)
            .ok_or_else(|| WalletError("finalizepslt: no txid in the answer".into()))?
            .to_owned();
        Ok(Signed {
            txid,
            pslt,
            fee_rate: rate,
        })
    }

    fn broadcast(&self, pslt: &str) -> Result<String, BroadcastError> {
        match self.client.request("finalizepslt", &json!([pslt, true])) {
            Ok(v) => v
                .get("txid")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| BroadcastError::Unknown("finalizepslt: no txid".into())),
            Err(ClientError::Rpc { code, .. }) if code == VERIFY_ALREADY_IN_CHAIN => {
                Err(BroadcastError::AlreadyConfirmed)
            }
            Err(ClientError::Rpc { code, message })
                if [VERIFY_ERROR, VERIFY_REJECTED, DESERIALIZATION_ERROR].contains(&code) =>
            {
                Err(BroadcastError::Rejected(format!("{code}: {message}")))
            }
            // Anything else, "node unreachable" included, may have reached the network.
            Err(e) => Err(BroadcastError::Unknown(e.to_string())),
        }
    }

    fn inputs(&self, pslt: &str) -> Result<Vec<String>, WalletError> {
        let d = self.call("decodepslt", &json!([pslt]))?;
        d.get("inputs")
            .and_then(Value::as_array)
            .ok_or_else(|| WalletError("decodepslt: no inputs".into()))?
            .iter()
            .map(|i| {
                match (
                    i.get("txid").and_then(Value::as_str),
                    i.get("vout").and_then(Value::as_u64),
                ) {
                    (Some(t), Some(n)) => Ok(format!("{t}:{n}")),
                    _ => Err(WalletError(
                        "decodepslt: an input without txid or vout".into(),
                    )),
                }
            })
            .collect()
    }

    fn tx_state(&self, txid: &str) -> Result<TxState, WalletError> {
        match self.client.request("gettransaction", &json!([txid])) {
            Ok(v) => match v.get("status").and_then(Value::as_str) {
                Some("confirmed") => Ok(TxState::Confirmed),
                Some("pending") => Ok(TxState::Mempool),
                Some("dropped") => Ok(TxState::Unknown),
                other => Err(WalletError(format!(
                    "gettransaction: unknown status {other:?}"
                ))),
            },
            Err(ClientError::Rpc { code, .. }) if code == INVALID_ADDRESS_OR_KEY => {
                Ok(TxState::Unknown)
            }
            Err(e) => Err(err("gettransaction", &e)),
        }
    }

    fn balance(&self) -> Result<u64, WalletError> {
        let b = self.call("getbalances", &json!([]))?;
        b.get("confirmed_units")
            .and_then(Value::as_u64)
            .ok_or_else(|| WalletError("getbalances: no confirmed_units".into()))
    }

    fn address(&self) -> Result<String, WalletError> {
        self.call("getreceiveaddress", &json!(["faucet"]))?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| WalletError("getreceiveaddress: not a string".into()))
    }
}
