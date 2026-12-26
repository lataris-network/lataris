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
    /// The error it holds, of a request that certainly never left this device: it failed before its first byte, while
    /// the server's name was looked up, or the connection or its TLS was set up. Every other failure may come after
    /// the server read the request, a timeout and a refusal too. It reads as the error it holds.
    #[error("{0}")]
    NeverLeft(Box<Self>),
}

/// Result with [`SwapError`].
pub type Result<T> = std::result::Result<T, SwapError>;

impl SwapError {
    /// A [`SwapError::Range`] for an arithmetic overflow in `what`.
    pub fn overflow(what: &str) -> Self {
        Self::Range(format!("{what} overflows"))
    }

    /// This error, of a request that certainly never left ([`Self::NeverLeft`]).
    #[must_use]
    pub fn never_left(self) -> Self {
        match self {
            marked @ Self::NeverLeft(_) => marked,
            e => Self::NeverLeft(Box::new(e)),
        }
    }

    /// Whether the request certainly never left ([`Self::NeverLeft`]).
    pub const fn has_never_left(&self) -> bool {
        matches!(self, Self::NeverLeft(_))
    }

    /// This error in the words of `by`, a source for instance, which knows whom it asked. That the request never left
    /// stays known.
    #[must_use]
    pub fn told(self, by: impl FnOnce(&str) -> Self) -> Self {
        let told = by(&self.to_string());
        if self.has_never_left() {
            told.never_left()
        } else {
            told
        }
    }

    /// The kind of this error, whether its request left or not.
    pub fn kind(&self) -> &Self {
        match self {
            Self::NeverLeft(e) => e.kind(),
            e => e,
        }
    }

    /// What a transaction that no server took failed with, from what each said: that it never left only if that is
    /// certain of every one. `None` without a server.
    pub(crate) fn of_all(errors: Vec<Self>) -> Option<Self> {
        let left = errors.iter().rposition(|e| !e.has_never_left());
        let last = errors.len().checked_sub(1)?;
        errors.into_iter().nth(left.unwrap_or(last))
    }
}

/// What a refusal's English text says, as a stable reason (docs/RPC.md, "Error reasons"). A text
/// that is none of the known ones is `swap_refused`; the wallet shows its words after a
/// sentence of its own. The test below keeps every text here in step with where it is raised.
fn refused_reason(text: &str) -> &'static str {
    const TABLE: &[(&str, &str)] = &[
        ("the quote has expired", "swap_quote_expired"),
        ("the quote is not signed by this maker", "swap_not_signed"),
        ("the terms are not signed by this maker", "swap_not_signed"),
        (
            "the quote is for other networks",
            "swap_quote_other_network",
        ),
        ("the terms are not the quote accepted", "swap_terms_differ"),
        ("a swap with this id exists", "swap_exists"),
        ("the quote was already accepted", "swap_exists"),
        ("paused", "swap_maker_paused"),
        ("tip is stale", "swap_chain_stale"),
        ("this wallet does not know that maker", "swap_maker_unknown"),
        ("not a maker you added", "swap_maker_unknown"),
        (
            "is not a Bitcoin address of this network",
            "swap_bitcoin_address_invalid",
        ),
        ("give no Bitcoin address", "swap_no_bitcoin_address_needed"),
        (
            "is not an Ethereum address",
            "swap_ethereum_address_invalid",
        ),
        (
            "give your Ethereum address",
            "swap_ethereum_address_invalid",
        ),
        (
            "the zero address cannot receive",
            "swap_ethereum_address_invalid",
        ),
        ("can no longer be called off", "swap_cannot_cancel"),
        ("nothing to refund", "swap_nothing_to_refund"),
        ("nothing to withdraw", "swap_nothing_to_refund"),
        ("the refund opens in about", "swap_refund_not_open"),
        ("an early abort needs", "swap_abort_unavailable"),
        ("the maker has locked", "swap_abort_unavailable"),
        ("the lock is not seen yet", "swap_abort_unavailable"),
        ("no joint leaf", "swap_abort_unavailable"),
        ("insufficient funds", "insufficient_funds"),
        ("the node refused it", "swap_node_refused"),
        ("a maker's address", "swap_maker_url_invalid"),
        ("the maker's address", "swap_maker_url_invalid"),
        ("on other networks", "swap_quote_other_network"),
        ("identity key", "swap_maker_identity"),
    ];
    TABLE
        .iter()
        .find(|(needle, _)| text.contains(needle))
        .map_or("swap_refused", |(_, reason)| reason)
}

impl SwapError {
    /// The stable name of this error, for a caller that words it in its own language
    /// (docs/RPC.md, "Error reasons").
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Network(_) => "swap_network_not_allowed",
            Self::Key(_) | Self::Decode(_) | Self::Range(_) => "swap_internal",
            Self::Source { .. } => "swap_source_unreachable",
            Self::Disagree(_) => "swap_sources_disagree",
            Self::Refused(text) => refused_reason(text),
            Self::Store(_) => "swap_storage",
            Self::Stale(_) => "swap_changed",
            Self::Http(_) => "swap_request_failed",
            Self::Config(_) => "swap_not_set_up",
            Self::Locked(_) => "wallet_locked",
            Self::NeverLeft(e) => e.reason(),
        }
    }
}

/// The reason of a refusal that is only a text (a maker's address that does not pass).
pub fn text_reason(text: &str) -> &'static str {
    refused_reason(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_refusals_have_their_own_reason() {
        let r = |t: &str| SwapError::Refused(t.into()).reason();
        assert_eq!(r("the quote has expired"), "swap_quote_expired");
        assert_eq!(
            r("the terms are not signed by this maker"),
            "swap_not_signed"
        );
        assert_eq!(r("a swap with this id exists"), "swap_exists");
        assert_eq!(r("paused"), "swap_maker_paused");
        assert_eq!(r("the Bitcoin tip is stale"), "swap_chain_stale");
        assert_eq!(
            r(
                "a maker's address starts with https:// (plain http:// only for a maker on this computer)"
            ),
            "swap_maker_url_invalid"
        );
        assert_eq!(r("something else entirely"), "swap_refused");
        assert_eq!(SwapError::Locked("x".into()).reason(), "wallet_locked");
        assert_eq!(SwapError::Http("x".into()).reason(), "swap_request_failed");
    }
}
