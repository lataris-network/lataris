//! The pool's wallet for automatic payouts: `ltr-walletd` over its JSON-RPC API (not the node's:
//! the node-role test in `crates/ltr-rpc/src/access.rs` leaves this file out).

use std::collections::BTreeMap;
use std::time::Duration;

use ltr_primitives::Amount;
use ltr_rpc::client::{Client, ClientError};
use ltr_rpc::error::{
    DESERIALIZATION_ERROR, INVALID_ADDRESS_OR_KEY, VERIFY_ALREADY_IN_CHAIN, VERIFY_ERROR,
    VERIFY_REJECTED,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::payout::{BroadcastError, PayWallet, Signed, TxState};

/// `ltr-walletd` over JSON-RPC. A batch is built in the order that makes its txid known before
/// anything is sent: `createpslt`, `signpslt`, `finalizepslt` without broadcasting; broadcasting
/// is `finalizepslt` again, which sends the same transaction.
pub struct RpcWallet {
    client: Client,
    password: Zeroizing<String>,
}

/// How long the wallet stays unlocked after each unlock (seconds).
const UNLOCK_SECS: u64 = 120;

impl RpcWallet {
    /// The default request timeout: signing takes a while.
    pub const TIMEOUT: Duration = Duration::from_secs(120);

    /// Talk to the wallet service through `client`; unlock it with `password`.
    pub fn new(client: Client, password: Zeroizing<String>) -> Self {
        Self { client, password }
    }

    fn call(&self, method: &str, params: &Value) -> Result<Value, String> {
        self.client
            .request(method, params)
            .map_err(|e| format!("{method}: {e}"))
    }
}

impl PayWallet for RpcWallet {
    fn prepare(&self) -> Result<(), String> {
        self.call("unlock", &json!([self.password.as_str(), UNLOCK_SECS]))
            .map(|_| ())
    }

    fn create_signed(&self, outputs: &BTreeMap<String, u64>) -> Result<Signed, String> {
        let outs: serde_json::Map<String, Value> = outputs
            .iter()
            .map(|(a, u)| (a.clone(), Value::String(Amount::from_units(*u).to_string())))
            .collect();
        let created = self.call("createpslt", &json!([outs, Value::Null, [], true]))?;
        let pslt = created
            .get("pslt")
            .and_then(Value::as_str)
            .ok_or("createpslt: no pslt in the answer")?;
        let signed = self.call("signpslt", &json!([pslt]))?;
        if signed.get("complete") != Some(&Value::Bool(true)) {
            return Err("signpslt: the transaction is not fully signed".into());
        }
        let pslt = signed
            .get("pslt")
            .and_then(Value::as_str)
            .ok_or("signpslt: no pslt in the answer")?
            .to_owned();
        let fin = self.call("finalizepslt", &json!([pslt, false]))?;
        let txid = fin
            .get("txid")
            .and_then(Value::as_str)
            .ok_or("finalizepslt: no txid in the answer")?
            .to_owned();
        Ok(Signed { txid, pslt })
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
            Err(e) => Err(BroadcastError::Unknown(e.to_string())),
        }
    }

    fn tx_state(&self, txid: &str) -> Result<TxState, String> {
        match self.client.request("gettransaction", &json!([txid])) {
            Ok(v) => match v.get("status").and_then(Value::as_str) {
                Some("confirmed") => Ok(TxState::Confirmed),
                Some("pending") => Ok(TxState::Mempool),
                Some("dropped") => Ok(TxState::Unknown),
                other => Err(format!("gettransaction: unknown status {other:?}")),
            },
            Err(ClientError::Rpc { code, .. }) if code == INVALID_ADDRESS_OR_KEY => {
                Ok(TxState::Unknown)
            }
            Err(e) => Err(format!("gettransaction: {e}")),
        }
    }
}
