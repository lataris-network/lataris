//! Broadcasting for the wallet service: the one place the explorer holds a node credential
//! that can send a transaction.
//!
//! The explorer's own node client has the role `read`. This credential has the role `wallet`,
//! which the node limits to `sendrawtransaction` besides what `read` may do
//! (`crates/ltr-rpc/src/access.rs`); this file calls nothing but that one method, and the test
//! there pins it. A service started without the credential answers broadcasts 503.

use ltr_primitives::Txid;
use ltr_rpc::client::{Client, ClientError};
use ltr_rpc::error::{METHOD_NOT_ALLOWED, VERIFY_ALREADY_IN_CHAIN, VERIFY_ERROR};
use serde_json::{Value, json};

/// Why the node did not take a transaction.
#[derive(Debug, PartialEq, Eq)]
pub enum BroadcastError {
    /// The node judged the transaction: `code` is its error code, `reason` a word to switch on
    /// (`already_confirmed`, `missing_inputs`, `rejected`), `message` its text.
    Rejected {
        /// The node's JSON-RPC error code.
        code: i64,
        /// A short word naming the kind of refusal.
        reason: &'static str,
        /// The node's explanation.
        message: String,
    },
    /// The node could not be asked (down, or this credential is not allowed to send).
    Unavailable,
}

/// A node client with the role `wallet`.
pub struct Broadcaster {
    client: Client,
}

impl Broadcaster {
    /// Send through `client`, whose credential has the role `wallet`.
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// Submit the transaction `hex`; the node checks it. A transaction it already holds gives
    /// its txid again, as `sendrawtransaction` does.
    pub fn send(&self, hex: &str) -> Result<Txid, BroadcastError> {
        match self.client.call("sendrawtransaction", &[json!(hex)]) {
            Ok(Value::String(s)) => s.parse().map_err(|_| BroadcastError::Unavailable),
            Ok(_) | Err(ClientError::Connection(_)) => Err(BroadcastError::Unavailable),
            Err(ClientError::Rpc { code, message }) if code == METHOD_NOT_ALLOWED => {
                tracing::warn!("the wallet credential is not allowed to send: {message}");
                Err(BroadcastError::Unavailable)
            }
            Err(ClientError::Rpc { code, message }) => {
                let reason = match code {
                    VERIFY_ALREADY_IN_CHAIN => "already_confirmed",
                    VERIFY_ERROR => "missing_inputs",
                    _ => "rejected",
                };
                Err(BroadcastError::Rejected {
                    code,
                    reason,
                    message,
                })
            }
        }
    }
}
