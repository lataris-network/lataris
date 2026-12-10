//! Errors.

/// What can go wrong in the explorer.
#[derive(Debug, thiserror::Error)]
pub enum ExplorerError {
    /// The index database failed.
    #[error("index database: {0}")]
    Db(String),
    /// The index disagrees with itself or with the node: rebuild it.
    #[error("index is inconsistent: {0}")]
    Corrupt(String),
    /// The node could not be reached or sent something unusable.
    #[error("node: {0}")]
    Node(String),
    /// No such block, transaction or address.
    #[error("{0}")]
    NotFound(String),
    /// The node served a block that fails the explorer's own checks, or a reorganisation deeper
    /// than it accepts (review finding R-16): nothing of it is indexed.
    #[error("refused what the node served: {0}")]
    Rejected(String),
    /// Too many requests from one address.
    #[error("too many requests: slow down")]
    TooMany,
    /// A malformed request.
    #[error("{0}")]
    BadRequest(String),
}

/// Explorer result.
pub type Result<T> = std::result::Result<T, ExplorerError>;

macro_rules! db_errors {
    ($($t:ty),*) => {$(
        impl From<$t> for ExplorerError {
            fn from(e: $t) -> Self {
                Self::Db(e.to_string())
            }
        }
    )*};
}

db_errors!(
    redb::Error,
    redb::DatabaseError,
    redb::TransactionError,
    redb::TableError,
    redb::StorageError,
    redb::CommitError
);
