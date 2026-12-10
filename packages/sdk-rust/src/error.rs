//! Every error the SDK returns, one type per kind of failure, and [`Error`] over them all.
//!
//! The `reason` of each error is the same word as the TypeScript SDK's (`packages/sdk/src/errors.ts`)
//! and the Python SDK's, so the shared vectors in `packages/sdk/vectors/wal8.json` name one reason for
//! all three ([`AddressErrorReason::as_str`] and the like give that word).

use std::fmt;

use ltr_primitives::Network;

macro_rules! reasons {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident => $text:literal,)+ }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vdoc])* $variant,)+
        }

        impl $name {
            /// The reason as the other SDKs and the shared vectors spell it.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

reasons! {
    /// Why an amount was refused.
    AmountErrorReason {
        /// Not 1 to 9 digits, optionally a point and 1 to 8 decimals.
        Syntax => "syntax",
        /// More than 8 decimals.
        Precision => "precision",
        /// More than 21,000,000 LTR (or, for an invoice, less than the dust limit).
        Range => "range",
        /// Zero where more than zero is needed.
        Zero => "zero",
    }
}

reasons! {
    /// Why an address was refused ([ADDR-1]).
    AddressErrorReason {
        /// Empty, too long, a character Bech32m does not use, or no separator.
        Encoding => "encoding",
        /// Mixed upper and lower case.
        Case => "case",
        /// The checksum is wrong (a typo).
        Checksum => "checksum",
        /// A plain Bech32 checksum where Bech32m is required.
        Variant => "variant",
        /// The prefix names no network.
        Prefix => "prefix",
        /// The address is for another network.
        Network => "network",
        /// A version that has no address form.
        Version => "version",
        /// A savings version (3 or 4, ADR 0020) the caller has not said is active.
        Inactive => "inactive",
        /// The program is not 32 bytes.
        Length => "length",
        /// Non-zero or over-long padding.
        Padding => "padding",
    }
}

reasons! {
    /// Why a label or message was refused ([WAL-8]).
    TextErrorReason {
        /// More than 256 characters.
        Length => "length",
        /// Control or text-direction characters.
        Characters => "characters",
    }
}

reasons! {
    /// Why a payment link was refused ([WAL-8]).
    PaymentUriErrorReason {
        /// Not a `lataris:` link.
        Scheme => "scheme",
        /// Longer than 4,096 bytes.
        Length => "length",
        /// The address is invalid or for another network.
        Address => "address",
        /// A parameter without `=`.
        Parameter => "parameter",
        /// `amount`, `label` or `message` given twice.
        Duplicate => "duplicate",
        /// A `req-` parameter, which no Lataris wallet understands.
        Required => "required",
        /// A bad `%` escape, or text that is not UTF-8.
        Encoding => "encoding",
        /// A malformed, zero or too large amount.
        Amount => "amount",
        /// A label or message [`crate::check_text`] refuses.
        Text => "text",
    }
}

/// An amount that is not a valid number of LTR.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AmountError {
    /// Why.
    pub reason: AmountErrorReason,
    /// In words.
    pub message: String,
}

impl AmountError {
    pub(crate) fn new(reason: AmountErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// A string that is not a valid Lataris address, or not one for the expected network.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AddressError {
    /// Why.
    pub reason: AddressErrorReason,
    /// In words.
    pub message: String,
    /// For [`AddressErrorReason::Network`]: the network the caller expected.
    pub expected: Option<Network>,
    /// For [`AddressErrorReason::Network`]: the network the address is for.
    pub found: Option<Network>,
}

impl AddressError {
    pub(crate) fn new(reason: AddressErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            expected: None,
            found: None,
        }
    }
}

/// A label or message longer than 256 characters, or with control or text-direction characters.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TextError {
    /// Why.
    pub reason: TextErrorReason,
    /// `label`, `message`, or the caller's own name for the field.
    pub field: String,
    /// In words.
    pub message: String,
}

/// What made a payment link invalid, when another check refused part of it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum UriCause {
    /// The address.
    #[error(transparent)]
    Address(AddressError),
    /// The amount.
    #[error(transparent)]
    Amount(AmountError),
    /// The label or message.
    #[error(transparent)]
    Text(TextError),
}

/// A `lataris:` payment link that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("payment URI: {message}")]
pub struct PaymentUriError {
    /// Why.
    pub reason: PaymentUriErrorReason,
    /// In words.
    pub message: String,
    /// The parameter concerned, when there is one.
    pub key: Option<String>,
    /// The underlying error, when another check refused part of the link.
    #[source]
    pub cause: Option<UriCause>,
}

impl PaymentUriError {
    pub(crate) fn new(reason: PaymentUriErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            key: None,
            cause: None,
        }
    }

    #[must_use]
    pub(crate) fn key(mut self, key: &str) -> Self {
        self.key = Some(key.to_owned());
        self
    }

    #[must_use]
    pub(crate) fn cause(mut self, cause: UriCause) -> Self {
        self.cause = Some(cause);
        self
    }
}

/// JSON-RPC error codes the services use (docs/RPC.md, docs/WALLET.md).
pub mod codes {
    /// The request was not JSON.
    pub const PARSE_ERROR: i64 = -32_700;
    /// Not a JSON-RPC request.
    pub const INVALID_REQUEST: i64 = -32_600;
    /// No such method.
    pub const METHOD_NOT_FOUND: i64 = -32_601;
    /// Wrong parameters.
    pub const INVALID_PARAMS: i64 = -32_602;
    /// The service failed.
    pub const INTERNAL_ERROR: i64 = -32_603;
    /// Anything else.
    pub const MISC_ERROR: i64 = -1;
    /// A wallet error.
    pub const WALLET_ERROR: i64 = -4;
    /// An invalid address or key.
    pub const INVALID_ADDRESS_OR_KEY: i64 = -5;
    /// The wallet does not hold enough.
    pub const WALLET_INSUFFICIENT_FUNDS: i64 = -6;
    /// An invalid parameter.
    pub const INVALID_PARAMETER: i64 = -8;
    /// Peer-to-peer is off.
    pub const P2P_DISABLED: i64 = -9;
    /// The wallet must be unlocked first.
    pub const WALLET_UNLOCK_NEEDED: i64 = -13;
    /// Wrong wallet password.
    pub const WALLET_PASSPHRASE_INCORRECT: i64 = -14;
    /// No wallet loaded.
    pub const WALLET_NOT_FOUND: i64 = -18;
    /// The transaction could not be decoded.
    pub const DESERIALIZATION_ERROR: i64 = -22;
    /// The transaction failed verification.
    pub const VERIFY_ERROR: i64 = -25;
    /// The transaction was refused (the message names the rule).
    pub const VERIFY_REJECTED: i64 = -26;
    /// The transaction is already in the chain.
    pub const VERIFY_ALREADY_IN_CHAIN: i64 = -27;
    /// The fee is above the wallet's fee cap (a Lataris code, docs/WALLET.md).
    pub const FEE_CAP: i64 = -50;
    /// An output is worth less than spending it would cost (a Lataris code).
    pub const UNECONOMIC_OUTPUT: i64 = -51;
}

/// The wallet errors a caller usually handles, by code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RpcErrorKind {
    /// -6: the wallet does not hold enough to pay this.
    InsufficientFunds,
    /// -13: the wallet must be unlocked first.
    WalletLocked,
    /// -14: wrong wallet password.
    WrongPassword,
    /// -18: the wallet service has no wallet loaded.
    NoWallet,
    /// -50: the fee is above the wallet's fee cap.
    FeeCap,
    /// -51: an output is worth less than spending it would cost.
    UneconomicOutput,
    /// Any other code: see [`RpcError::code`] and [`codes`].
    Other,
}

/// The service answered the call with a JSON-RPC error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{method}: {message} ({code})")]
pub struct RpcError {
    /// The JSON-RPC error code (see [`codes`]).
    pub code: i64,
    /// The service's own message.
    pub message: String,
    /// The method that failed.
    pub method: String,
}

impl RpcError {
    /// The kind of error, for the codes a caller usually handles.
    pub const fn kind(&self) -> RpcErrorKind {
        match self.code {
            codes::WALLET_INSUFFICIENT_FUNDS => RpcErrorKind::InsufficientFunds,
            codes::WALLET_UNLOCK_NEEDED => RpcErrorKind::WalletLocked,
            codes::WALLET_PASSPHRASE_INCORRECT => RpcErrorKind::WrongPassword,
            codes::WALLET_NOT_FOUND => RpcErrorKind::NoWallet,
            codes::FEE_CAP => RpcErrorKind::FeeCap,
            codes::UNECONOMIC_OUTPUT => RpcErrorKind::UneconomicOutput,
            _ => RpcErrorKind::Other,
        }
    }
}

/// Every error the SDK returns.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An invalid amount.
    #[error(transparent)]
    Amount(#[from] AmountError),
    /// An invalid address.
    #[error(transparent)]
    Address(#[from] AddressError),
    /// An invalid label or message.
    #[error(transparent)]
    Text(#[from] TextError),
    /// An invalid payment link.
    #[error(transparent)]
    PaymentUri(#[from] PaymentUriError),
    /// An argument refused before anything was sent (a hash that is not hex, a fee rate out of
    /// range, a floating-point number in the parameters).
    #[error("{0}")]
    Invalid(String),
    /// A cookie file that is missing or does not hold one `user:password` line.
    #[error("{0}")]
    Credentials(String),
    /// The request got no HTTP answer: the service is down, unreachable, or too slow.
    #[error("{message}")]
    Transport {
        /// The service's URL.
        url: String,
        /// In words.
        message: String,
        /// True when the request was given up after the timeout.
        timed_out: bool,
    },
    /// HTTP 401: the credentials were refused (after re-reading the cookie once, when it is a file).
    #[error("{message}")]
    Auth {
        /// In words.
        message: String,
        /// The start of the answer (at most 500 characters).
        body: String,
    },
    /// An HTTP status other than 200 and 401.
    #[error("{message}")]
    Http {
        /// The status.
        status: u16,
        /// In words.
        message: String,
        /// The start of the answer (at most 500 characters).
        body: String,
    },
    /// An answer that is not what the API documents (not JSON, a missing field, two forms of one
    /// amount that disagree).
    #[error("{0}")]
    Response(String),
    /// A JSON-RPC error answer.
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

impl Error {
    /// The JSON-RPC error, when the service answered with one.
    pub const fn rpc(&self) -> Option<&RpcError> {
        match self {
            Self::Rpc(e) => Some(e),
            _ => None,
        }
    }
}
