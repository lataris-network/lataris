//! Errors of the swap engine.

/// Why a swap operation failed or was refused.
#[derive(Debug, thiserror::Error)]
pub enum SwapError {
    /// A network pairing or a main-network swap the build does not allow.
    #[error("network refused: {0}")]
    Network(String),
    /// Key derivation failed (an invalid BIP32 child, a bad index).
    #[error("key derivation: {0}")]
    Key(String),
    /// Bytes that do not decode (a transaction, a script, an address, a message).
    #[error("decode: {0}")]
    Decode(String),
    /// A value out of range (an amount, a fee, a time) or an arithmetic overflow.
    #[error("out of range: {0}")]
    Range(String),
    /// A chain source failed or answered something unusable.
    #[error("chain source {source_name}: {detail}")]
    Source {
        /// The source's name.
        source_name: String,
        /// What went wrong.
        detail: String,
    },
    /// Chain sources disagree on a fact the engine would act on.
    #[error("sources disagree: {0}")]
    Disagree(String),
    /// A protocol check refused to go on (I1–I3, a lock that does not rebuild, a bad signature).
    #[error("refused: {0}")]
    Refused(String),
    /// The swap store failed.
    #[error("store: {0}")]
    Store(String),
    /// The record changed since it was read (another step or an abort moved it on): nothing
    /// was written, and nothing must be sent.
    #[error("stale record: {0}")]
    Stale(String),
    /// An HTTP request failed.
    #[error("http: {0}")]
    Http(String),
    /// Configuration that cannot be used.
    #[error("config: {0}")]
    Config(String),
    /// The keys this needs are not in memory: the wallet is locked (it keeps only the keys of
    /// its open swaps, [`crate::keys::SwapKeys::retain`]).
    #[error("the wallet is locked: {0}")]
    Locked(String),
}

/// Result with [`SwapError`].
pub type Result<T> = std::result::Result<T, SwapError>;

impl SwapError {
    /// A [`SwapError::Range`] for an arithmetic overflow in `what`.
    pub fn overflow(what: &str) -> Self {
        Self::Range(format!("{what} overflows"))
    }
}
