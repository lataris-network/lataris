//! JSON-RPC errors. The codes and their numbering are listed in docs/RPC.md: the JSON-RPC 2.0
//! codes for malformed requests, and small negative codes for the node's own errors.

use serde_json::{Value, json};

/// A JSON-RPC error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    /// Error code.
    pub code: i64,
    /// Human-readable message.
    pub message: String,
}

/// Invalid JSON.
pub const PARSE_ERROR: i64 = -32700;
/// Not a valid request object.
pub const INVALID_REQUEST: i64 = -32600;
/// Unknown method.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Wrong parameters.
pub const INVALID_PARAMS: i64 = -32602;
/// Internal failure.
pub const INTERNAL_ERROR: i64 = -32603;
/// The method exists but the caller's role does not allow it (`--rpcauth` users).
pub const METHOD_NOT_ALLOWED: i64 = -32001;
/// The answer would pass the size limit of the caller's role; the call (or the rest of the
/// batch) was not answered.
pub const RESPONSE_TOO_LARGE: i64 = -32002;
/// Too many requests of this kind are being served; try again later.
pub const BUSY: i64 = -32003;
/// Generic failure.
pub const MISC_ERROR: i64 = -1;
/// Unknown block, transaction or address.
pub const INVALID_ADDRESS_OR_KEY: i64 = -5;
/// A parameter has a bad value.
pub const INVALID_PARAMETER: i64 = -8;
/// Data could not be decoded.
pub const DESERIALIZATION_ERROR: i64 = -22;
/// Transaction or block failed validation.
pub const VERIFY_ERROR: i64 = -25;
/// Rejected by mempool policy or consensus.
pub const VERIFY_REJECTED: i64 = -26;
/// Already confirmed.
pub const VERIFY_ALREADY_IN_CHAIN: i64 = -27;
/// Peer-to-peer networking is not running.
pub const P2P_DISABLED: i64 = -9;
/// `addnode add` of an address already added.
pub const CLIENT_NODE_ALREADY_ADDED: i64 = -23;
/// `addnode remove` of an address never added.
pub const CLIENT_NODE_NOT_ADDED: i64 = -24;
/// `disconnectnode` of a peer that is not connected.
pub const CLIENT_NODE_NOT_CONNECTED: i64 = -29;
/// A malformed IP address.
pub const CLIENT_INVALID_IP_OR_SUBNET: i64 = -30;

impl RpcError {
    /// An error with `code` and `message`.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// `INVALID_PARAMS`.
    pub fn params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    /// `INTERNAL_ERROR`.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }

    /// The `error` member of a response.
    pub fn to_json(&self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}
