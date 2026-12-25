//! The Lataris wallet library (SPEC §9, ADR 0008).
//!
//! With the default `native` feature a wallet lives in a directory (`wallet.ltw`,
//! `wallet.redb`). Without it the crate builds for a browser (`wasm32-unknown-unknown`), where a
//! wallet is a vault whose file and sealed rows the host keeps ([WAL-14], ADR 0021).
#![forbid(unsafe_code)]

pub mod addrsync;
pub mod clock;
pub mod coinselect;
#[cfg(feature = "native")]
pub mod cosigner;
pub mod dbseal;
pub mod derive;
pub mod error;
pub mod fees;
pub mod file;
pub mod frames;
pub mod labels;
pub mod message;
pub mod mnemonic;
pub mod multisig;
pub mod payreq;
#[cfg(feature = "native")]
pub mod perms;
pub mod pslt;
pub mod savings;
pub mod split;
pub mod store;
pub mod sync;
pub mod treevault;
pub mod wallet;
pub mod watchframes;
pub mod work;

pub use derive::{KeyChain, KeyPath};
pub use error::{Result, WalletError};
pub use fees::{DEFAULT_MAX_FEE, DEFAULT_MAX_FEE_RATE, FeeLimits};
pub use frames::{FrameCollector, decode_frames, encode_frames, pslt_frames, pslt_from_frames};
pub use labels::{LabelFile, LabelRecord, LabelRef};
pub use message::{MessageProof, verify_message};
pub use mnemonic::Mnemonic;
pub use multisig::{MULTISIG_ACCOUNT, MultisigSetup};
pub use payreq::{Invoice, InvoiceState, InvoiceStatus, PaymentUri};
pub use pslt::{
    Destination, MAX_FEE_RATE, OutputRole, Pslt, PsltReview, Refusal, SavingsNotice, TreeInput,
    UnknownRecords,
};
pub use savings::{SavingsKey, SavingsKind, SavingsPath};
pub use store::{TxRecord, TxStatus};
pub use sync::{ChainSource, SyncReport, sync};
pub use treevault::{VaultKind, VaultRecord, VaultRole, VaultSheet};
pub use wallet::everyday::{Direction, HistoryFilter, MAX_PAST_RECIPIENTS};
pub use wallet::{
    BACKUP_REMINDER_SECS, RECENT_EVENT_SECS, RESCANNING, RESTORE_SCANNING, RescueDrill,
    STUCK_PAYMENT_SECS, StuckPayment, WalletEvent, WalletEventKind,
};
pub use wallet::{
    Balances, CoinControl, ContactLabel, DEFAULT_WATCH_EXPORT, KEY_POOL_WARN, LabelImport,
    MAX_ADDRESS_SEARCH, MAX_RESCAN_GAP, MIN_PASSWORD_CHARS, ReceiveAddress, SentRequest,
    SpendOptions, SwapHold, TxSummary, UNLOCKED_ELSEWHERE, UnlockOrigin, Utxo, VaultChanges,
    VaultImage, WATCH_BUNDLE_FORMAT, Wallet, WalletInfo, WalletKind, WalletOptions, WatchKey,
    check_new_password, first_receive_address, parse_watch_keys, watch_bundle_json,
};
pub use wallet::{
    Evicted, MAX_EVICTED, NewVault, Unconfirmed, VaultAction, VaultCoin, VaultScan, VaultSpend,
    VaultSpendOptions, VaultState,
};
pub use wallet::{
    MAX_MIGRATION_BATCHES, MIGRATION_PRIVACY_NOTICE, MigrationBatch, MigrationOptions,
    MigrationPlan, MigrationSchedule, SAVINGS_NOTICE, SavingsBalances,
};

/// The genesis hash of `network`, which every PSLT commits to ([WAL-4]).
pub fn genesis_hash(network: ltr_primitives::Network) -> ltr_primitives::BlockHash {
    ltr_consensus::params(network).genesis_hash
}

/// Whether policy-tree outputs ([PT-TREE]) are active in a block of `network` at `height`:
/// before that a version 0x05 output is anyone-can-spend, and no wallet may create one.
pub fn policy_tree_active(network: ltr_primitives::Network, height: u32) -> bool {
    ltr_consensus::params(network).policy_tree_active(height)
}
