//! A JSON-RPC client's failure, whatever carries the call.

use std::fmt;

/// Why a call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The server could not be reached, refused the credentials or sent garbage.
    Connection(String),
    /// The server answered with a JSON-RPC error.
    Rpc {
        /// JSON-RPC error code.
        code: i64,
        /// Error message.
        message: String,
    },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(m) => f.write_str(m),
            Self::Rpc { code, message } => write!(f, "RPC error {code}: {message}"),
        }
    }
}

impl std::error::Error for ClientError {}
