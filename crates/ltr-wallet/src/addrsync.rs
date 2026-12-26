//! Address sync ([WAL-14], ADR 0021): following the chain through a wallet service that answers
//! by address (`/api/wallet/v1/*` of `ltr-explorer`), for a wallet that cannot run a node or
//! fetch whole blocks: the browser vault. Sans-IO: the wallet says what to ask
//! ([`crate::Wallet::addr_sync_request`]) and takes the answers
//! ([`crate::Wallet::addr_sync_apply_history`], [`crate::Wallet::addr_sync_apply_txs`]); the host
//! does the requests.
//!
//! One round asks the history of every key the wallet watches, in shuffled batches of 100 to 200
//! keys: keys already scanned since the last recorded tip, keys new since then (derived after an
//! unlock, ADR 0008, or by a wider window) from genesis. The service names the lowest of the
//! wallet's anchors (recent tips it recorded) that is off its active chain, and the wallet rolls
//! back to below it. Transactions are fetched by txid, checked against their bytes, and kept only
//! when they pay or spend the wallet; one that spends the wallet's coins only with the wallet's
//! valid signatures for them, or it would mark a payment still pending as dropped. A round ends by recording the lowest tip its answers were
//! taken at, and dropping pending transactions the service no longer lists (the wallet's own
//! broadcasts are kept for [`OWN_BROADCAST_GRACE_SECS`]).
//!
//! An answer that cannot be true is refused before anything of it is taken, and the same request is
//! asked again: a height no chain reaches ([`MAX_HEIGHT`]), a reorganisation at a height that is not one
//! of the request's anchors, a continuation that does not go on from the last answer. A history that goes on for
//! more than [`MAX_CONTINUED`] answers is refused too, and the round given up: the next one starts over.
//!
//! The service is trusted for what it shows (balances and history), not with any key: it can
//! hide a payment or show one that is not confirmed, never move funds (docs/WALLET.md).

use ltr_crypto::sha256;
use ltr_primitives::encode::Encode;
use ltr_primitives::{BlockHash, OutputLock, Txid};

/// The service's limit of keys per history request.
pub const MAX_KEYS_PER_REQUEST: usize = 200;
/// The smallest batch of keys asked together (but the last of a group).
pub const MIN_KEYS_PER_REQUEST: usize = 100;
/// The most anchors a request carries.
pub const MAX_ANCHORS: usize = 50;
/// Every height is below this (`LOCKTIME_THRESHOLD`: a lock time from here on is a time, not a
/// height), so sums of a height and the numbers of blocks the wallet adds to it stay in range. At a
/// block a minute it is some 950 years away.
pub const MAX_HEIGHT: u32 = 500_000_000;
/// The most transactions one round may list, confirmed and pending.
pub const MAX_LISTED: usize = 1_000_000;
/// Most answers of a round that say there is more to come. The service puts 1,000 transactions in each of those, so
/// it is twice what [`MAX_LISTED`] needs.
pub const MAX_CONTINUED: u32 = 2_000;
/// How long a transaction the wallet broadcast itself stays pending when the service does not
/// list it (it may not have reached the service's node yet).
pub const OWN_BROADCAST_GRACE_SECS: u64 = 600;

/// The key the wallet service indexes an output lock by: SHA-256 of its encoding (the explorer's
/// address index).
pub fn index_key(lock: &OutputLock) -> [u8; 32] {
    *sha256(&lock.encode()).as_bytes()
}

/// One history request (`POST /api/wallet/v1/history`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRequest {
    /// Index keys ([`index_key`]), at most [`MAX_KEYS_PER_REQUEST`].
    pub keys: Vec<[u8; 32]>,
    /// History after this height (`None`: from genesis).
    pub since: Option<u32>,
    /// Recent tips the wallet recorded, newest first, at most [`MAX_ANCHORS`].
    pub anchors: Vec<(u32, BlockHash)>,
    /// The service's continuation of a long answer to the same keys.
    pub after: Option<String>,
}

/// A confirmed transaction in a history answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The transaction.
    pub txid: Txid,
    /// Its block's height.
    pub height: u32,
    /// Its position in the block.
    pub pos: u32,
}

/// A history answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryReply {
    /// The service's tip when it answered.
    pub tip: (u32, BlockHash),
    /// The lowest anchor height off the service's active chain, if any.
    pub reorg: Option<u32>,
    /// Confirmed transactions touching the keys after `since`.
    pub history: Vec<HistoryEntry>,
    /// Mempool transactions touching the keys.
    pub pending: Vec<Txid>,
    /// The service's node has caught up with the network.
    pub caught_up: bool,
    /// More answers to the same keys follow: ask again with this as `after`.
    pub next: Option<String>,
}

/// Where a fetched transaction stands, as the service says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchedStatus {
    /// In a block.
    Confirmed {
        /// The block's height.
        height: u32,
        /// The position in the block.
        pos: u32,
    },
    /// In the mempool.
    Pending,
}

/// A transaction from `POST /api/wallet/v1/txs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedTx {
    /// The txid it was asked for.
    pub txid: Txid,
    /// Its serialization.
    pub bytes: Vec<u8>,
    /// Its status.
    pub status: FetchedStatus,
}

/// What a batch of fetched transactions did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncStep {
    /// The window grew: these index keys are new, and this round asks for them too.
    More(Vec<[u8; 32]>),
    /// Nothing new to ask.
    Done,
}
