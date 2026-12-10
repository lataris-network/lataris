//! Lataris SDK for Rust: addresses ([ADDR-1]), exact amounts, `lataris:` payment links ([WAL-8]),
//! and a blocking JSON-RPC client for `latarisd` and `ltr-walletd`, with the same surface and the
//! same rules as the TypeScript SDK (`packages/sdk`) and the Python SDK (`packages/sdk-python`),
//! tested against the same vector files.
//!
//! Addresses are parsed by `ltr-primitives`, the node's own code, and re-exported from it
//! ([`Address`], [`AddressKind`], [`ActiveVersions`], [`Network`]); savings addresses (versions 3
//! and 4, ADR 0020) are accepted only where the caller passes them as active.
//!
//! Lataris is pre-launch and unaudited; so is this SDK. Do not secure real value with it.
//!
//! ```
//! use lataris_sdk::{Network, format_ltr, parse_ltr, parse_payment_uri};
//!
//! let link = "lataris:rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz?amount=1.25";
//! let request = parse_payment_uri(link, Network::Regtest)?;
//! assert_eq!(request.amount, Some(125_000_000));
//! assert_eq!(parse_ltr("1.25")?, 125_000_000);
//! assert_eq!(format_ltr(125_000_000), "1.25");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod address;
mod amount;
mod error;
mod json;
mod network;
mod node;
mod rpc;
mod uri;
mod wallet;

pub use address::{
    ActiveVersions, Address, AddressKind, MAX_LENGTH as MAX_ADDRESS_LENGTH, active_versions,
    encode_address, is_valid_address, is_valid_address_with, parse_address, parse_address_with,
    version_of,
};
pub use amount::{
    AmountInput, DUST_LIMIT, MAX_MONEY, UNITS_PER_LTR, format_ltr, format_ltr_fixed, parse_ltr,
    read_amount, to_positive_units, to_units,
};
pub use error::{
    AddressError, AddressErrorReason, AmountError, AmountErrorReason, Error, PaymentUriError,
    PaymentUriErrorReason, RpcError, RpcErrorKind, TextError, TextErrorReason, UriCause, codes,
};
pub use json::JsonObject;
pub use network::{NETWORKS, Network, default_rpc_port, default_wallet_port, hrp, target_spacing};
pub use node::{BlockchainInfo, FeeEstimate, MempoolInfo, NodeAddressCheck, NodeClient, TxOut};
pub use rpc::{
    CredentialFn, CredentialSource, Credentials, DEFAULT_TIMEOUT, JsonRpcClient,
    MAX_RESPONSE_BYTES, default_data_dir, local_url, node_cookie_path, node_rpc, parse_cookie,
    read_cookie, read_response, wallet_cookie_path, wallet_rpc,
};
pub use uri::{
    MAX_TEXT_CHARS, MAX_URI_LEN, PaymentRequest, URI_SCHEME, check_text, format_payment_uri,
    format_payment_uri_with, is_payment_uri, parse_payment_uri, parse_payment_uri_with,
    percent_encode,
};
pub use wallet::{
    AddressCheck, Balances, DEFAULT_INVOICE_EXPIRY, FeeChoice, FeeEstimates, Invoice,
    InvoiceRequest, InvoiceState, LoadedWallet, MAX_FEE_RATE, MAX_INVOICE_EXPIRY, SendRequest,
    SendResult, SpendOptions, TxStatus, WalletClient, WalletInfo, WalletKind, WalletTransaction,
    invoice_params, read_invoice,
};
