//! Wallet errors.

use ltr_primitives::OutPoint;

/// Why a wallet operation failed.
#[derive(Debug, thiserror::Error)]
pub enum WalletError {
    /// The mnemonic is not 24 valid words with a correct checksum ([WAL-1]).
    #[error("invalid mnemonic: {0}")]
    Mnemonic(&'static str),
    /// The operation needs the secrets, and the wallet is locked.
    #[error("the wallet is locked")]
    Locked,
    /// The wallet database is encrypted ([WAL-13]) and the wallet is locked: its addresses,
    /// history and labels cannot be read or changed until it is unlocked.
    #[error(
        "the wallet database is encrypted and the wallet is locked: unlock it to read or change addresses, history or labels"
    )]
    DbLocked,
    /// The operation needs private keys, and this is a watch-only wallet.
    #[error("this is a watch-only wallet")]
    WatchOnly,
    /// Wrong password, or the wallet file was modified.
    #[error("wrong password or corrupted wallet file")]
    Decrypt,
    /// The wallet file is malformed or uses unsupported parameters ([WAL-3]).
    #[error("bad wallet file: {0}")]
    File(String),
    /// The wallet file's key-derivation parameters are below the floor a reader accepts
    /// ([WAL-3]); `--allow-weak-kdf` opens it anyway.
    #[error("{0}")]
    WeakKdf(String),
    /// The wallet belongs to another network.
    #[error("wallet is for {wallet}, not {expected}")]
    WrongNetwork {
        /// The wallet's network.
        wallet: String,
        /// The network asked for.
        expected: String,
    },
    /// A wallet already exists in that directory.
    #[error("a wallet already exists in {0}")]
    AlreadyExists(String),
    /// Not enough spendable funds.
    #[error("insufficient funds: need {needed} units, {available} spendable")]
    InsufficientFunds {
        /// Amount plus fee needed.
        needed: u64,
        /// Spendable total.
        available: u64,
    },
    /// A browser vault's rows do not match its epoch: a row is older, missing or not its own
    /// ([WAL-14]). The vault is refused; the recovery words restore the wallet.
    #[error("{0}")]
    Inconsistent(String),
    /// The wallet database does not match the recovery words (review finding M5): it holds a key
    /// they do not derive, or it is unencrypted where the wallet file says it was encrypted.
    /// Someone may have altered `wallet.redb`; the wallet refuses to unlock with it.
    #[error("{0}")]
    Tampered(String),
    /// Bad user input (address, amount, fee rate, ...).
    #[error("{0}")]
    Invalid(String),
    /// A refusal with a stable `reason` (docs/RPC.md, "Error reasons"): the English `message`
    /// and the figures (`args`, units or counts) a sentence in another language needs.
    #[error("{message}")]
    Reasoned {
        /// The stable `snake_case` name of the refusal.
        reason: &'static str,
        /// What happened, in English.
        message: String,
        /// Named figures of the message (`dust`, `max`, ...).
        args: Vec<(&'static str, u64)>,
    },
    /// The payment would pay more fee than the wallet's fee cap allows (docs/WALLET.md, "Fee
    /// cap"); it can be built with the cap raised or lifted explicitly.
    #[error("{0}")]
    FeeCap(String),
    /// An PSLT is malformed or does not fit this wallet ([WAL-4]).
    #[error("PSLT: {0}")]
    Pslt(String),
    /// A coin this wallet expected is missing.
    #[error("unknown output {0:?}")]
    UnknownOutput(OutPoint),
    /// No more keys can be handed out (locked HD wallet with an empty pool, or a watch-only list
    /// that is used up).
    #[error(
        "no unused keys left: unlock the wallet, or for a watch-only wallet export more keys from the signing wallet and import them (importwatchkeys)"
    )]
    KeyPoolEmpty,
    /// The chain source (node) failed.
    #[error("node: {0}")]
    Node(String),
    /// Database failure.
    #[error("wallet database: {0}")]
    Db(String),
    /// Filesystem failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl WalletError {
    /// A refusal named `reason` with English `message`.
    pub fn reasoned(reason: &'static str, message: impl Into<String>) -> Self {
        Self::Reasoned {
            reason,
            message: message.into(),
            args: Vec::new(),
        }
    }

    /// This refusal with the figure `name`.
    #[must_use]
    pub fn with_arg(mut self, name: &'static str, value: u64) -> Self {
        if let Self::Reasoned { args, .. } = &mut self {
            args.push((name, value));
        }
        self
    }

    /// A fee rate outside `1..=max` units/vB.
    pub fn fee_rate_range(max: u64) -> Self {
        Self::reasoned(
            "fee_rate_out_of_range",
            format!("the fee rate must be 1..={max} units/vB"),
        )
        .with_arg("max", max)
    }
}

#[cfg(feature = "native")]
macro_rules! db_err {
    ($($t:ty),*) => {$(
        impl From<$t> for WalletError {
            fn from(e: $t) -> Self {
                Self::Db(e.to_string())
            }
        }
    )*};
}
#[cfg(feature = "native")]
db_err!(
    redb::Error,
    redb::DatabaseError,
    redb::TransactionError,
    redb::TableError,
    redb::StorageError,
    redb::CommitError,
    redb::SetDurabilityError
);

/// Shorthand.
pub type Result<T> = std::result::Result<T, WalletError>;
