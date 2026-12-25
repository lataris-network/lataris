//! The wallet: key pool, transaction tracking, balances, building and signing.
//!
//! State lives in memory and is written through to `wallet.redb` (or a browser vault's rows,
//! [WAL-14]) in one atomic commit per operation. Secrets are read from `wallet.ltw` only on unlock
//! and kept in memory until [`Wallet::lock`] or the unlock timeout.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(feature = "native")]
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ltr_consensus::Params;
use ltr_crypto::mldsa::PublicKey;
use ltr_primitives::lock::{VERSION_P2PQH, VERSION_P2PQMS, VERSION_POLICY_TREE, p2pqh_program};
use ltr_primitives::{
    Address, Amount, Block, BlockHash, LockKind, MultisigPolicy, Network, OutPoint, OutputLock,
    Transaction, TxIn, TxOut, Txid, Witness,
};
use zeroize::Zeroizing;

use crate::clock::Instant;
use crate::coinselect::{self, Candidate, Target, fee_for};
use crate::derive::{KeyChain, KeyPath, derive_key};
use crate::error::{Result, WalletError};
use crate::fees::FeeLimits;
use crate::file::{self, KdfParams, Secrets};
use crate::labels::{LabelFile, LabelRecord, LabelRef, outpoint_string, parse_outpoint};
use crate::mnemonic::Mnemonic;
use crate::multisig::{MULTISIG_ACCOUNT, MultisigSetup, SetupIds, multisig_path};
use crate::payreq::{
    DEFAULT_INVOICE_EXPIRY, Invoice, InvoicePayment, InvoiceStatus, MAX_INVOICE_EXPIRY, PaymentUri,
    check_text, check_uri_len, invoice_status,
};
#[cfg(feature = "native")]
use crate::perms;
use crate::pslt::{Destination, MAX_FEE_RATE, OutputRole, Pslt, PsltReview};
use crate::savings::{SavingsKey, SavingsKind, SavingsPath, derive_savings};
use crate::store::{Batch, KeyEntry, Loaded, Store, TxRecord, TxStatus};
#[cfg(feature = "native")]
use crate::store::{DB_VERSION, DB_VERSION_ENCRYPTED};
use home::Home;

mod addrsync;
mod again;
#[cfg(feature = "native")]
mod aside;
mod events;
pub mod everyday;
mod export;
pub(crate) mod home;
mod migrate;
mod reread;
mod rescue;
mod restored;
#[cfg(all(test, feature = "native"))]
mod savings_height;
mod sealed;
mod shop;
mod sign;
mod stamp;
mod swaps;
mod treevaults;
mod vault;
mod vaultchoice;
mod vaultscan;
mod verify;
mod watched;
mod window;

pub use swaps::SwapHold;
pub use treevaults::{NewVault, VaultAction, VaultCoin, VaultSpend, VaultSpendOptions, VaultState};
pub use vault::{VaultChanges, VaultImage};
pub use vaultchoice::{Evicted, MAX_EVICTED, Unconfirmed};
pub use vaultscan::VaultScan;

pub use migrate::{
    MAX_MIGRATION_BATCHES, MIGRATION_PRIVACY_NOTICE, MigrationBatch, MigrationOptions,
    MigrationPlan, MigrationSchedule, SAVINGS_NOTICE, SavingsBalances,
};

pub use events::{
    BACKUP_REMINDER_SECS, MAX_EVENTS, RECENT_EVENT_SECS, STUCK_PAYMENT_SECS, StuckPayment,
    WalletEvent, WalletEventKind,
};
pub use export::{CSV_COLUMNS, CSV_FILE_BOM, csv_cell, iso8601};
pub use rescue::{
    RESCUE_COMMIT_PREFIX, RESCUE_REVEAL_PREFIX, RescueDrill, check_rescue_vectors, commit_program,
    rescue_commitment, reveal_program,
};
pub use restored::RESTORE_SCANNING;
pub use window::{MAX_ADDRESS_SEARCH, MAX_RESCAN_GAP, RESCANNING};

/// The furthest key index a PSLT's key hint is followed to (review round 2, N1): a coin there is
/// counted as the wallet's, and signed, only if the seed derives its key at that path.
const MAX_HINTED_INDEX: u32 = 1 << 24;
/// Unused addresses kept beyond the highest used one on each chain ([WAL-5]).
pub const GAP_LIMIT: u32 = 20;
/// Smallest output the wallet creates ([POL-3]).
pub const DUST_LIMIT: u64 = 5_000;
/// Input sequence that enables `lock_time` without enabling relative locks.
pub const SEQUENCE_ENABLE_LOCKTIME: u32 = 0xFFFF_FFFE;
#[cfg(feature = "native")]
const DB_FILE: &str = "wallet.redb";
/// A database being written by a migration (encrypting, decrypting, a new password), renamed
/// over [`DB_FILE`] when complete ([WAL-13]).
#[cfg(feature = "native")]
const DB_NEW_FILE: &str = "wallet.redb.new";
#[cfg(feature = "native")]
use home::SECRETS_FILE;

/// HD (has secrets) or watch-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletKind {
    /// Keys derive from a mnemonic in the encrypted file.
    Hd,
    /// Public keys only; can build but not sign transactions.
    WatchOnly,
    /// An m-of-n multisig setup ([WAL-7]), with or without one cosigner's own key to sign with.
    Multisig,
}

/// Tunables.
#[derive(Clone, Copy, Debug)]
pub struct WalletOptions {
    /// Argon2id cost for the secrets file.
    pub kdf: KdfParams,
    /// Keys derived ahead of the next unused one on each chain (at least [`GAP_LIMIT`]).
    pub lookahead: u32,
    /// Open a wallet file whose Argon2id parameters are below [`KdfParams::FLOOR`]
    /// (`--allow-weak-kdf`). The floor applies on main and the test network (devnet); regtest
    /// wallets are never checked.
    pub allow_weak_kdf: bool,
    /// Encrypt `wallet.redb` under the wallet password when creating a wallet ([WAL-13]):
    /// addresses, history and labels are then readable only while the wallet is unlocked.
    /// Off by default; only for wallets with a password (HD, or a cosigner's multisig wallet).
    pub encrypt_db: bool,
}

impl Default for WalletOptions {
    fn default() -> Self {
        Self {
            kdf: KdfParams::DEFAULT,
            lookahead: 100,
            allow_weak_kdf: false,
            encrypt_db: false,
        }
    }
}

/// A public key exported to a watch-only wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchKey {
    /// Its derivation path in the signing wallet.
    pub path: Option<KeyPath>,
    /// The public key.
    pub public_key: PublicKey,
}

impl WatchKey {
    /// `{"path": "m/…", "public_key": "<hex>"}`.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.map(|p| p.to_string()),
            "public_key": hex::encode(self.public_key.as_bytes()),
        })
    }

    /// Parse [`WatchKey::to_json`] output.
    pub fn from_json(v: &serde_json::Value) -> Result<Self> {
        let bad = |m: &str| WalletError::Invalid(format!("watch key: {m}"));
        let path = match v.get("path") {
            None | Some(serde_json::Value::Null) => None,
            Some(p) => Some(
                p.as_str()
                    .ok_or_else(|| bad("path"))?
                    .parse::<KeyPath>()
                    .map_err(|e| bad(&e))?,
            ),
        };
        let pk_hex = v
            .get("public_key")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| bad("public_key"))?;
        let bytes = hex::decode(pk_hex).map_err(|_| bad("public_key hex"))?;
        let public_key = PublicKey::from_slice(&bytes).map_err(|_| bad("public_key length"))?;
        Ok(Self { path, public_key })
    }
}

/// The `format` of a watch-key bundle file (review finding R-15).
pub const WATCH_BUNDLE_FORMAT: &str = "lataris-watch-keys";
/// Keys per chain a signing wallet exports for a watch-only wallet by default.
pub const DEFAULT_WATCH_EXPORT: u32 = 1_000;
/// A watch-only wallet warns once fewer unused keys than this remain on a chain.
pub const KEY_POOL_WARN: u32 = 100;

/// A versioned bundle of watch keys for `network`, as a file holds it:
/// `{"format": "lataris-watch-keys", "version": 1, "network": …, "keys": [WatchKey…]}`.
pub fn watch_bundle_json(network: Network, keys: &[WatchKey]) -> serde_json::Value {
    serde_json::json!({
        "format": WATCH_BUNDLE_FORMAT,
        "version": 1,
        "network": network.name(),
        "keys": keys.iter().map(WatchKey::to_json).collect::<Vec<_>>(),
    })
}

/// The keys of a bundle from [`watch_bundle_json`] (or a bare array of keys, as earlier versions
/// exported). A bundle for another network, or of an unknown format or version, is refused.
pub fn parse_watch_keys(v: &serde_json::Value, network: Network) -> Result<Vec<WatchKey>> {
    let bad = |m: String| WalletError::Invalid(m);
    let keys = if let Some(obj) = v.as_object() {
        if obj.get("format").and_then(serde_json::Value::as_str) != Some(WATCH_BUNDLE_FORMAT) {
            return Err(bad("not a Lataris watch-key bundle".into()));
        }
        if obj.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err(bad("unsupported watch-key bundle version".into()));
        }
        let net = obj.get("network").and_then(serde_json::Value::as_str);
        if net != Some(network.name()) {
            return Err(bad(format!(
                "the bundle is for {}, not {}",
                net.unwrap_or("an unnamed network"),
                network.name()
            )));
        }
        obj.get("keys")
    } else {
        Some(v)
    }
    .and_then(serde_json::Value::as_array)
    .ok_or_else(|| bad("keys must be a list".into()))?;
    keys.iter().map(WatchKey::from_json).collect()
}

fn check_watch_key_network(k: &WatchKey, network: Network) -> Result<()> {
    if k.path
        .is_some_and(|p| p.coin != crate::derive::coin_type(network))
    {
        return Err(WalletError::Invalid(format!(
            "key {} is for another network",
            k.path.map_or_else(String::new, |p| p.to_string())
        )));
    }
    Ok(())
}

/// Balance by state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balances {
    /// Confirmed and spendable.
    pub confirmed: Amount,
    /// In unconfirmed transactions.
    pub unconfirmed: Amount,
    /// Coinbase outputs that are not yet mature ([BLK-10]).
    pub immature: Amount,
}

impl Balances {
    /// Everything.
    pub fn total(&self) -> Amount {
        Amount::checked_sum([self.confirmed, self.unconfirmed, self.immature])
            .unwrap_or(Amount::MAX_MONEY)
    }
}

/// An unspent output of the wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utxo {
    /// Where it is.
    pub outpoint: OutPoint,
    /// The output.
    pub output: TxOut,
    /// Confirmation height (`None`: unconfirmed).
    pub height: Option<u32>,
    /// From a coinbase.
    pub coinbase: bool,
    /// Key path, when known.
    pub path: Option<KeyPath>,
    /// Confirmed and mature: coin selection may use it.
    pub spendable: bool,
    /// Frozen by the user: never chosen automatically.
    pub frozen: bool,
    /// For a P2SLH or hybrid coin ([WAL-12]), where its savings key is; `None` for a P2PQH or
    /// multisig coin.
    pub savings: Option<SavingsPath>,
}

/// Which coins a payment spends (coin control).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoinControl {
    /// Coins that must be spent, in this order before any other.
    pub inputs: Vec<OutPoint>,
    /// Spend only `inputs`: never add other coins.
    pub spend_only: bool,
}

/// How [`Wallet::create_pslt_with`] builds a payment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendOptions {
    /// Which coins it spends.
    pub coins: CoinControl,
    /// The fee cap; `None` lifts it (an explicit override: [`MAX_FEE_RATE`] still applies).
    pub limits: Option<FeeLimits>,
    /// Let coin selection add savings coins (P2SLH and hybrid, [WAL-12]) where they are active.
    /// Off by default: savings move only when asked. Coins named in `coins` are spent whatever
    /// their kind.
    pub include_savings: bool,
}

impl Default for SpendOptions {
    fn default() -> Self {
        Self {
            coins: CoinControl::default(),
            limits: Some(FeeLimits::default()),
            include_savings: false,
        }
    }
}

/// A label a label file gives an address that is not this wallet's: an address-book entry
/// (a contact), which Send offers by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactLabel {
    /// The address.
    pub address: String,
    /// The label the file gives it; `None` clears it.
    pub label: Option<String>,
    /// The label it has now, if any.
    pub current: Option<String>,
}

/// What [`Wallet::import_labels`] changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LabelImport {
    /// Labels of the wallet's own addresses set or cleared.
    pub addresses: usize,
    /// Labels of other addresses (contacts) set or cleared: only when they were asked for.
    pub contacts: usize,
    /// Contacts the file would add, rename or clear, not applied because they were not asked
    /// for (the last record per address; records that change nothing are left out).
    pub held_back: Vec<ContactLabel>,
    /// Transaction labels set or cleared.
    pub transactions: usize,
    /// Output labels set or cleared.
    pub outputs: usize,
    /// Coins frozen or unfrozen.
    pub frozen: usize,
    /// Records of types this wallet does not keep.
    pub skipped: usize,
}

/// One line of history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxSummary {
    /// Transaction id.
    pub txid: Txid,
    /// Status.
    pub status: TxStatus,
    /// Confirmations (0 when unconfirmed).
    pub confirmations: u32,
    /// First seen (Unix seconds).
    pub time: u64,
    /// Paid to the wallet's addresses.
    pub received: Amount,
    /// Spent from the wallet's outputs.
    pub sent: Amount,
    /// Fee, when every input belongs to the wallet.
    pub fee: Option<Amount>,
    /// Coinbase transaction.
    pub coinbase: bool,
    /// What the holder of the recovery key takes with it out of a vault this wallet owns or watches
    /// ([WAL-15]). Vault coins are not in the balance, so `received` and `sent` do not show it.
    pub vault_claim: Option<Amount>,
}

/// Status numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent status flags, each one getwalletinfo reports
pub struct WalletInfo {
    /// Network.
    pub network: Network,
    /// HD or watch-only.
    pub kind: WalletKind,
    /// Secrets not in memory.
    pub locked: bool,
    /// Height of the last applied block.
    pub synced_height: Option<u32>,
    /// First height scanned.
    pub birth_height: u32,
    /// Derived keys per chain (receive, change).
    pub pool: [u32; 2],
    /// Next index handed out per chain.
    pub next_index: [u32; 2],
    /// Number of transactions tracked.
    pub tx_count: usize,
    /// The address gap was exceeded while the pool could not grow; unlock to extend and rescan.
    pub gap_exceeded: bool,
    /// `wallet.redb` is encrypted ([WAL-13]).
    pub encrypted_db: bool,
    /// It is encrypted and the wallet is locked: every other number here is empty (zero), not
    /// the wallet's.
    pub db_locked: bool,
    /// Unused addresses kept, and scanned, past the highest used or handed-out index on each
    /// chain ([WAL-5]): the lookahead, or the window a rescan asked for if larger.
    pub gap_window: u32,
    /// The window a rescan asked for ([`Wallet::rescan_with_gap`]), kept so it never shrinks back.
    pub gap_window_set: Option<u32>,
}

struct Unlocked {
    seed: Zeroizing<[u8; 64]>,
    until: Option<Instant>,
    /// Who made this unlock: kept with the seed, so it goes with it, and a use of the keys reads
    /// it under the same lock as the keys (finding W-1).
    origin: UnlockOrigin,
}

/// How every [`WalletError::UnlockedElsewhere`] begins.
pub const UNLOCKED_ELSEWHERE: &str = "unlock the wallet in this browser first";

/// Who made an unlock ([`Wallet::unlock_as`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnlockOrigin {
    /// The command-line client (the cookie-authenticated API), or the only user of a host that
    /// has no other.
    Cli,
    /// The browser session with this id: only that session may sign with it; every other one
    /// sees the wallet locked.
    Web(String),
}

impl UnlockOrigin {
    /// Whether `self` and `other` are the same origin. Session ids are compared in constant time.
    pub fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Cli, Self::Cli) => true,
            (Self::Web(a), Self::Web(b)) => {
                a.len() == b.len()
                    && a.bytes()
                        .zip(b.bytes())
                        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
                        == 0
            }
            _ => false,
        }
    }
}

/// A receive address handed out by the wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiveAddress {
    /// Its index on the receive chain.
    pub index: u32,
    /// The address.
    pub address: Address,
    /// Total paid to it by transactions that are not dropped.
    pub received: Amount,
    /// How many such transactions paid it.
    pub tx_count: u32,
}

/// A wallet.
pub struct Wallet {
    home: Home,
    store: Store,
    params: &'static Params,
    kind: WalletKind,
    options: WalletOptions,
    birth: u32,
    keys: HashMap<[u8; 32], KeyEntry>,
    by_path: BTreeMap<KeyPath, [u8; 32]>,
    cursors: Cursors,
    blocks: BTreeMap<u32, BlockHash>,
    txs: HashMap<Txid, TxRecord>,
    labels: BTreeMap<String, String>,
    unlocked: Option<Unlocked>,
    gap_exceeded: bool,
    mempool_seen: HashSet<Txid>,
    /// Reads of the node's mempool begun so far ([`Wallet::begin_mempool_read`]), and the newest
    /// one whose answer was used ([`Wallet::update_mempool`]).
    mempool_reads: u64,
    mempool_applied: u64,
    /// Transactions this wallet broadcast itself, by when the broadcast ended: `None` while it is
    /// under way, else how many mempool reads had begun by then. A read begun no later says
    /// nothing about such a transaction ([`Wallet::update_mempool`]). In memory only.
    own_broadcasts: HashMap<Txid, Option<u64>>,
    /// Own payments a reorganisation took out of a block, to offer the node again.
    again: again::Again,
    /// A multisig wallet's setup ([WAL-7]).
    multisig: Option<Arc<MultisigSetup>>,
    /// Its fingerprint and key ids, once asked for ([`Wallet::multisig_ids`]).
    multisig_ids: std::sync::OnceLock<SetupIds>,
    /// The fingerprint of the setup whose backup file was last saved ([`Wallet::setup_saved`]).
    setup_saved: Option<String>,
    /// The waiting key file this wallet was made from ([`Wallet::remove_taken_keys`]).
    taken_keys: Option<[u8; 32]>,
    /// Which cosigner this wallet is, when it holds that cosigner's key.
    own_slot: Option<usize>,
    /// Payment requests ([WAL-8]), by id.
    invoices: BTreeMap<u64, Invoice>,
    /// Transaction labels.
    tx_labels: BTreeMap<Txid, String>,
    /// Output labels.
    output_labels: BTreeMap<OutPoint, String>,
    /// Frozen coins.
    frozen: BTreeSet<OutPoint>,
    /// When the wallet was created (Unix seconds); unknown for wallets made before it was kept.
    created: Option<u64>,
    /// Wallet events (reorganisations that changed wallet transactions), by id.
    events: BTreeMap<u64, WalletEvent>,
    /// The highest event id stored (also of a row this version could not read).
    last_event_id: u64,
    /// Whether, and when, the recovery words were last shown to match.
    backup: events::Backup,
    /// Savings keys ([WAL-12]) by program.
    savings: HashMap<[u8; 32], SavingsKey>,
    /// Savings programs by path.
    savings_by_path: BTreeMap<SavingsPath, [u8; 32]>,
    /// Savings cursors by kind and chain.
    savings_cursors: BTreeMap<(SavingsKind, KeyChain), Cursor>,
    /// A migration split into batches over time, while batches are left.
    migration: Option<MigrationSchedule>,
    /// A wallet restored from its words ([WAL-8]): where its first scan stands.
    restore: Option<restored::RestoreScan>,
    /// The address window a rescan asked for ([WAL-5], [`Wallet::rescan_with_gap`]).
    gap: Option<u32>,
    /// A rescan has not reached the node's tip yet ([`Wallet::rescanning`]).
    rescanning: bool,
    /// Programs of keys and savings keys checked against the seed since the database was read,
    /// or derived from it here (review finding M5, [`verify`]).
    verified: HashSet<[u8; 32]>,
    /// How many of a cosigner's own keys of its multisig setup (receive, change) were checked
    /// against the seed.
    own_keys_verified: [usize; 2],
    /// Address sync ([`crate::addrsync`]): the round under way, and the keys asked so far.
    addr_sync: addrsync::AddrSync,
    /// Swap records by id, as the swap engine wrote them (docs/SWAPS.md; [`swaps`]).
    swaps: BTreeMap<[u8; 16], Vec<u8>>,
    /// The next unused swap index `n`.
    swap_next: u32,
    /// Swap settings by name (the makers a user added).
    swap_settings: BTreeMap<String, Vec<u8>>,
    /// Which swap rows an encrypted database's seal keeps in memory ([`Wallet::hold_swap_rows`]).
    swap_hold: Option<SwapHold>,
    /// The database is sealed and `swaps` holds the rows its seal kept.
    swaps_held: bool,
    /// Swap rows written while the database was sealed: in the database from the next unlock.
    swaps_unsaved: BTreeSet<[u8; 16]>,
    /// Payments sent under a caller's request id ([`Wallet::record_sent_for_request`]).
    requests: HashMap<String, SentRequest>,
    /// Vaults ([WAL-15], [`treevaults`]).
    tree_vaults: treevaults::TreeVaults,
}

/// One read of the node's mempool ([`Wallet::begin_mempool_read`]): its number among the reads
/// begun, which travels with the node's answer to [`Wallet::update_mempool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MempoolRead(u64);

/// A payment sent under a caller's request id (finding X-1): what it was asked with and what it
/// sent. Kept in the database (meta `request/<id>`) in the same commit as the transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SentRequest {
    /// SHA-256 of the request's parameters, as the caller gave them (`request_id` left out).
    pub params: [u8; 32],
    /// The transaction it sent.
    pub txid: Txid,
}

impl SentRequest {
    /// The record of a request with parameters `params` (any canonical encoding) that sent `txid`.
    pub fn new(params: &[u8], txid: Txid) -> Self {
        use sha2::Digest;
        Self {
            params: sha2::Sha256::digest(params).into(),
            txid,
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut v = self.params.to_vec();
        v.extend_from_slice(self.txid.as_bytes());
        v
    }

    fn decode(b: &[u8]) -> Option<Self> {
        let params = <[u8; 32]>::try_from(b.get(..32)?).ok()?;
        let txid = <[u8; 32]>::try_from(b.get(32..)?).ok()?;
        Some(Self {
            params,
            txid: Txid(ltr_crypto::hash::Hash256::from_bytes(txid)),
        })
    }
}

/// The meta key prefix of stored invoices ([WAL-8]).
const INVOICE_META: &str = "invoice/";
/// The meta key prefix of transaction labels.
const TX_LABEL_META: &str = "label/tx/";
/// The meta key prefix of output labels.
const OUTPUT_LABEL_META: &str = "label/output/";
/// The meta key prefix of frozen coins.
const FROZEN_META: &str = "frozen/";
/// The meta key of the creation time.
const CREATED_META: &str = "created";
/// Meta key prefix of a payment sent under a request id ([`SentRequest`]).
const REQUEST_META: &str = "request/";

/// The first receive address (`m/204'/coin'/0'/0'/0'`, [WAL-2]) of `mnemonic` with `passphrase`
/// on `network`: the self-test address of a recovery card ([WAL-9]).
pub fn first_receive_address(
    mnemonic: &Mnemonic,
    passphrase: &str,
    network: Network,
) -> Result<Address> {
    let seed = mnemonic.to_seed(passphrase);
    let pk = derive_key(&seed, &KeyPath::new(network, KeyChain::Receive, 0)).public_key();
    Address::from_lock(&p2pqh_lock(p2pqh_program(&pk).as_bytes()), network)
        .ok_or_else(|| WalletError::Invalid("address".into()))
}

/// Where a new HD wallet's words come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewWords {
    /// Words used before ([`Wallet::create_restored`]).
    Restored,
    /// New words ([`Wallet::create`]).
    New,
    /// New words not yet checked ([`Wallet::create_unchecked`], native only).
    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    NewUnchecked,
}

/// What the words of a multisig wallet's signer are ([`Wallet::create_multisig_as`]).
#[cfg(feature = "native")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultisigWords {
    /// Words the caller gives (none for a coordinator), first used with this shared wallet now.
    Given,
    /// The shared wallet was used before: it scans from its birth height and hands out no address
    /// until that scan is done, then none from before ([WAL-8], as [`Wallet::create_restored`]).
    Restored,
    /// This device's own keys, which wait in the directory ([`crate::cosigner`]).
    Own {
        /// Their words were shown and not yet checked: the wallet keeps the same record as
        /// [`Wallet::create_unchecked`] until the first check that passes.
        unchecked: bool,
        /// The key file they were read from ([`crate::cosigner::keys_file_id`]; `None`: none waits).
        /// The wallet is made only while that one waits, and only that one is removed for it.
        file: Option<[u8; 32]>,
    },
}

/// What a batch of later keys changes of a shared wallet in memory, as it was before
/// ([`Wallet::import_multisig_keys_if`]).
struct BeforeBatch {
    multisig: Option<Arc<MultisigSetup>>,
    multisig_ids: std::sync::OnceLock<SetupIds>,
    own_keys_verified: [usize; 2],
    blocks: BTreeMap<u32, BlockHash>,
    statuses: Vec<(Txid, TxStatus)>,
    rescanning: bool,
    gap_exceeded: bool,
}

impl BeforeBatch {
    fn of(w: &Wallet) -> Self {
        Self {
            multisig: w.multisig.clone(),
            multisig_ids: w.multisig_ids.clone(),
            own_keys_verified: w.own_keys_verified,
            blocks: w.blocks.clone(),
            statuses: w.txs.iter().map(|(id, r)| (*id, r.status)).collect(),
            rescanning: w.rescanning,
            gap_exceeded: w.gap_exceeded,
        }
    }

    /// Put `w` back as it was: `batch`, which was not written, added its keys.
    fn put_back(self, w: &mut Wallet, batch: &Batch) {
        for (program, entry) in &batch.keys {
            w.keys.remove(program);
            if let Some(p) = &entry.path {
                w.by_path.remove(p);
            }
        }
        for (id, status) in self.statuses {
            if let Some(r) = w.txs.get_mut(&id) {
                r.status = status;
            }
        }
        w.multisig = self.multisig;
        w.multisig_ids = self.multisig_ids;
        w.own_keys_verified = self.own_keys_verified;
        w.blocks = self.blocks;
        w.rescanning = self.rescanning;
        w.gap_exceeded = self.gap_exceeded;
    }
}

/// The meta key of [`Wallet::setup_saved`]'s record.
const SETUP_SAVED_META: &str = "multisig/saved";
/// The meta key of the waiting key file a cosigner's wallet was made from: the file's id
/// ([`crate::cosigner::keys_file_id`]), so that only that file is removed once the wallet is there.
const TAKEN_KEYS_META: &str = "multisig/keys-file";

/// Set (`Some`) or remove (`None`) a meta key in `batch`; the last change to a key wins, as it
/// does in memory (a batch writes every insert before any removal).
fn stage_meta(batch: &mut Batch, key: String, value: Option<Vec<u8>>) {
    batch.meta.retain(|(k, _)| *k != key);
    batch.meta_remove.retain(|k| *k != key);
    match value {
        Some(v) => batch.meta.push((key, v)),
        None => batch.meta_remove.push(key),
    }
}

/// The checks of a payment request before anything is built.
fn check_spend(
    payments: &[(Address, Amount)],
    fee_rate: u64,
    options: &SpendOptions,
) -> Result<()> {
    if payments.is_empty() {
        return Err(WalletError::reasoned("no_recipients", "no recipients"));
    }
    if fee_rate == 0 {
        return Err(WalletError::reasoned(
            "fee_too_low",
            "the fee rate must be at least 1 unit/vB",
        ));
    }
    if fee_rate > MAX_FEE_RATE {
        return Err(WalletError::reasoned(
            "fee_too_high",
            format!("the fee rate must be at most {MAX_FEE_RATE} units/vB"),
        )
        .with_arg("max", MAX_FEE_RATE));
    }
    check_rate_cap(fee_rate, options.limits)?;
    if options.coins.spend_only && options.coins.inputs.is_empty() {
        return Err(WalletError::Invalid(
            "spend only the chosen coins: choose at least one".into(),
        ));
    }
    Ok(())
}

/// What a build is held to: the fee cap, or with the cap lifted (`None`), [`MAX_FEE_RATE`] on
/// the rate and no limit on the fee. Lifting the cap never lifts [`MAX_FEE_RATE`].
fn build_limits(limits: Option<FeeLimits>) -> FeeLimits {
    limits.unwrap_or(FeeLimits {
        max_fee_rate: MAX_FEE_RATE,
        max_fee: Amount::MAX_MONEY,
    })
}

/// Coin selection under a fee cap. Without change, what is left over goes to the fee
/// (branch-and-bound accepts up to the cost of a change output and of spending it), which near
/// the cap can break it: then a selection with change is used instead, if there is one. If there
/// is none, the changeless one is returned and the cap check on the built payment refuses it.
/// With the cap lifted, the same holds for [`MAX_FEE_RATE`].
/// `changeless_vsize` gives the signed vsize without change with those candidates added.
fn select_within_cap(
    candidates: &[Candidate],
    target: &Target,
    limits: Option<FeeLimits>,
    changeless_vsize: impl Fn(&[usize]) -> u64,
) -> Result<coinselect::Selection> {
    let selection = coinselect::select(candidates, target, &mut rand_u64)?;
    if selection.change == 0
        && build_limits(limits)
            .exceeded(
                Amount::from_units(selection.fee),
                changeless_vsize(&selection.inputs),
            )
            .is_some()
        && let Ok(with_change) = coinselect::select_with_change(candidates, target, &mut rand_u64)
    {
        return Ok(with_change);
    }
    Ok(selection)
}

/// A built transaction's `fee` over `vsize` virtual bytes against the cap, or with the cap
/// lifted, against [`MAX_FEE_RATE`] (which no override lifts for what the wallet builds).
fn check_built_cap(limits: Option<FeeLimits>, fee: Amount, vsize: u64) -> Result<()> {
    if let Some(l) = limits {
        return match l.exceeded(fee, vsize) {
            Some(why) => Err(WalletError::FeeCap(why)),
            None => Ok(()),
        };
    }
    if build_limits(None).exceeded(fee, vsize).is_some() {
        return Err(WalletError::reasoned(
            "fee_too_high",
            format!(
                "the fee rate of {} units/vB is above the limit of {MAX_FEE_RATE} units/vB, which \
                 allowing a high fee does not lift; choose a lower rate or other coins",
                fee.units().div_ceil(vsize.max(1))
            ),
        )
        .with_arg("max", MAX_FEE_RATE));
    }
    Ok(())
}

/// The fee rate asked for against the cap's rate, if there is a cap.
fn check_rate_cap(fee_rate: u64, limits: Option<FeeLimits>) -> Result<()> {
    if let Some(l) = limits
        && fee_rate > l.max_fee_rate
    {
        return Err(WalletError::FeeCap(format!(
            "the fee rate of {fee_rate} units/vB is above this wallet's cap of {} units/vB; \
             allow a high fee explicitly if this is intended",
            l.max_fee_rate
        )));
    }
    Ok(())
}

/// The coins a payment must spend, checked, in the order given: each an unspent, confirmed,
/// mature and unfrozen coin of the wallet, named once (coin control).
fn chosen_coins(all: &[Utxo], inputs: &[OutPoint]) -> Result<Vec<Utxo>> {
    let mut preset: Vec<Utxo> = Vec::with_capacity(inputs.len());
    for o in inputs {
        let name = outpoint_string(o);
        if preset.iter().any(|u| u.outpoint == *o) {
            return Err(WalletError::Invalid(format!("{name} is chosen twice")));
        }
        let u = all.iter().find(|u| u.outpoint == *o).ok_or_else(|| {
            WalletError::Invalid(format!("{name} is not an unspent coin of this wallet"))
        })?;
        if u.frozen {
            return Err(WalletError::Invalid(format!(
                "{name} is frozen: unfreeze it before spending it"
            )));
        }
        if !u.spendable {
            return Err(WalletError::Invalid(format!(
                "{name} cannot be spent yet (unconfirmed or an immature coinbase)"
            )));
        }
        preset.push(u.clone());
    }
    Ok(preset)
}

/// The fewest characters a new wallet password may have: the same floor, and the same message,
/// as the web wallet's form (`apps/wallet-web/src/pages/common.tsx`).
pub const MIN_PASSWORD_CHARS: usize = 10;

/// Refuse a new wallet password shorter than [`MIN_PASSWORD_CHARS`] characters.
pub fn check_new_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(WalletError::Invalid(format!(
            "Use at least {MIN_PASSWORD_CHARS} characters."
        )));
    }
    Ok(())
}

/// Current Unix time.
pub fn now() -> u64 {
    crate::clock::now_secs()
}

/// Random `u64` from the operating system (0 if unavailable: only shuffles use it).
pub fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    u64::from_le_bytes(b)
}

fn shuffle<T>(v: &mut [T]) {
    for i in (1..v.len()).rev() {
        let j = usize::try_from(rand_u64() % (i as u64 + 1)).unwrap_or(0);
        v.swap(i, j);
    }
}

fn p2pqh_lock(program: &[u8; 32]) -> OutputLock {
    OutputLock {
        version: VERSION_P2PQH,
        program: program.to_vec(),
    }
}

/// The program of a P2PQH or P2PQMS lock.
fn program_of(lock: &OutputLock) -> Option<&[u8; 32]> {
    match lock.kind() {
        LockKind::P2pqh(p) | LockKind::P2pqms(p) => Some(p),
        _ => None,
    }
}

/// Fill in the policy of each multisig input whose key hint names a path of `setup` ([WAL-7]).
fn with_policies(mut pslt: Pslt, setup: Option<&MultisigSetup>) -> Pslt {
    let Some(setup) = setup else {
        return pslt;
    };
    let found: Vec<Option<MultisigPolicy>> = pslt
        .spent
        .iter()
        .zip(&pslt.key_hints)
        .map(|(spent, hint)| {
            let LockKind::P2pqms(program) = spent.lock.kind() else {
                return None;
            };
            hint.and_then(|h| setup.policy(h.chain, h.index))
                .filter(|p| p.program().as_bytes() == program)
        })
        .collect();
    for (slot, policy) in pslt.policies.iter_mut().zip(found) {
        if policy.is_some() {
            *slot = policy;
        }
    }
    pslt
}

fn meta_u32(meta: &HashMap<String, Vec<u8>>, key: &str) -> Result<u32> {
    meta.get(key)
        .and_then(|v| <[u8; 4]>::try_from(v.as_slice()).ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| WalletError::Db(format!("missing {key}")))
}

/// Address cursor of one key chain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cursor {
    /// Next index to hand out.
    next: u32,
    /// Highest index any transaction has paid.
    used: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cursors {
    receive: Cursor,
    change: Cursor,
}

impl Cursors {
    const fn get(&self, chain: KeyChain) -> Cursor {
        match chain {
            KeyChain::Receive => self.receive,
            KeyChain::Change => self.change,
        }
    }

    const fn get_mut(&mut self, chain: KeyChain) -> &mut Cursor {
        match chain {
            KeyChain::Receive => &mut self.receive,
            KeyChain::Change => &mut self.change,
        }
    }
}

/// A transaction shaped like the one being built, with full-size dummy witnesses (one input per
/// witness): its weight is exactly the signed weight ([SIG-1] signatures and keys have fixed
/// lengths).
fn weight_template(
    payments: &[TxOut],
    witnesses: &[Witness],
    change: bool,
    lock_time: u64,
) -> Transaction {
    let mut outputs = payments.to_vec();
    if change {
        outputs.push(TxOut {
            value: Amount::ZERO,
            lock: p2pqh_lock(&[0; 32]),
        });
    }
    Transaction {
        version: 2,
        inputs: witnesses
            .iter()
            .map(|witness| TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: SEQUENCE_ENABLE_LOCKTIME,
                witness: witness.clone(),
            })
            .collect(),
        outputs,
        lock_time,
    }
}

/// Whether this wallet's own broadcast of `txid` had not ended when mempool read `read` began: that
/// the read does not show the transaction proves nothing then.
fn sent_since(own: &HashMap<Txid, Option<u64>>, txid: &Txid, read: u64) -> bool {
    own.get(txid)
        .is_some_and(|ended| ended.is_none_or(|by| by >= read))
}

/// The fee a replacement of weight `weight` must pay ([POL-6] (a), (b)): its rate, and at least the
/// replaced fee plus 1 unit for each of its own vbytes.
fn bump_fee(weight: u64, rate: u64, old_fee: u64) -> u64 {
    fee_for(weight, rate).max(old_fee.saturating_add(weight.div_ceil(4)))
}

/// A replacement PSLT: `inputs` in order, `payments` and an optional change output, shuffled.
fn bump_candidate(
    genesis: BlockHash,
    old: &Transaction,
    inputs: &[(TxIn, TxOut, Option<KeyPath>)],
    payments: &[TxOut],
    change: Option<(u64, OutputLock)>,
) -> Result<Pslt> {
    let mut outputs: Vec<(TxOut, OutputRole)> = payments
        .iter()
        .map(|o| (o.clone(), OutputRole::Payment))
        .collect();
    if let Some((value, lock)) = change {
        outputs.push((
            TxOut {
                value: Amount::from_units(value),
                lock,
            },
            OutputRole::Change,
        ));
    }
    shuffle(&mut outputs);
    let tx = Transaction {
        version: old.version,
        inputs: inputs.iter().map(|(i, _, _)| i.clone()).collect(),
        outputs: outputs.iter().map(|(o, _)| o.clone()).collect(),
        lock_time: old.lock_time,
    };
    Pslt::new(
        genesis,
        tx,
        inputs.iter().map(|(_, o, _)| o.clone()).collect(),
        inputs.iter().map(|(_, _, p)| *p).collect(),
        outputs.iter().map(|(_, r)| *r).collect(),
    )
}

/// The confirmations of a transaction in block `height` when the chain's tip is `tip`.
pub const fn confirmations(tip: u32, height: u32) -> u32 {
    tip.saturating_sub(height).saturating_add(1)
}

impl Wallet {
    fn empty(
        home: Home,
        store: Store,
        network: Network,
        kind: WalletKind,
        birth: u32,
        options: WalletOptions,
    ) -> Self {
        Self {
            home,
            store,
            params: ltr_consensus::params(network),
            kind,
            options,
            birth,
            keys: HashMap::new(),
            by_path: BTreeMap::new(),
            cursors: Cursors::default(),
            blocks: BTreeMap::new(),
            txs: HashMap::new(),
            labels: BTreeMap::new(),
            unlocked: None,
            gap_exceeded: false,
            mempool_seen: HashSet::new(),
            mempool_reads: 0,
            mempool_applied: 0,
            own_broadcasts: HashMap::new(),
            again: again::Again::default(),
            multisig: None,
            multisig_ids: std::sync::OnceLock::new(),
            setup_saved: None,
            taken_keys: None,
            own_slot: None,
            invoices: BTreeMap::new(),
            tx_labels: BTreeMap::new(),
            output_labels: BTreeMap::new(),
            frozen: BTreeSet::new(),
            created: None,
            events: BTreeMap::new(),
            last_event_id: 0,
            backup: events::Backup::Never,
            savings: HashMap::new(),
            savings_by_path: BTreeMap::new(),
            savings_cursors: BTreeMap::new(),
            migration: None,
            restore: None,
            gap: None,
            rescanning: false,
            verified: HashSet::new(),
            own_keys_verified: [0, 0],
            addr_sync: addrsync::AddrSync::default(),
            swaps: BTreeMap::new(),
            swap_next: 0,
            swap_settings: BTreeMap::new(),
            swap_hold: None,
            swaps_held: false,
            swaps_unsaved: BTreeSet::new(),
            requests: HashMap::new(),
            tree_vaults: treevaults::TreeVaults::default(),
        }
    }

    /// True if `dir` holds a wallet.
    #[cfg(feature = "native")]
    pub fn exists(dir: &Path) -> bool {
        dir.join(DB_FILE).exists()
    }

    /// Make `dir` private and hold its creation lock (finding W-2) for a new wallet: refused if
    /// a wallet is there. What an interrupted creation left is removed first: its temporary
    /// files, a [`DB_NEW_FILE`] without its `wallet.ltw`, and an empty `wallet.ltw` without
    /// `wallet.redb` (the name claimed where hard links are not available,
    /// [`home::create_private`]), which holds nothing.
    /// Refused too (`multisig_keys_exist`): a directory where this device's cosigner keys wait for
    /// their shared wallet ([`crate::cosigner`]), which only that wallet is made in.
    #[cfg(feature = "native")]
    fn check_new_dir(dir: &Path) -> Result<home::CreationLock> {
        Self::check_new_dir_for(dir, false, || Ok(()))
    }

    /// [`Wallet::check_new_dir`]; with `from_waiting_keys`, for the wallet the waiting cosigner keys
    /// are for. A shared wallet whose creation stopped before its last step is finished first, and
    /// `clear_leftover` then removes what an earlier try to make this very wallet left.
    #[cfg(feature = "native")]
    fn check_new_dir_for(
        dir: &Path,
        from_waiting_keys: bool,
        clear_leftover: impl FnOnce() -> Result<()>,
    ) -> Result<home::CreationLock> {
        let lock = Self::lock_new_dir(dir, clear_leftover)?;
        if !from_waiting_keys && crate::cosigner::cosigner_keys_exist(dir) {
            return Err(WalletError::reasoned(
                "multisig_keys_exist",
                "this device's cosigner keys wait here for their shared wallet: make that wallet, \
                 or set the keys aside first",
            ));
        }
        Ok(lock)
    }

    /// [`Wallet::check_new_dir_for`] but for the waiting cosigner keys.
    #[cfg(feature = "native")]
    fn lock_new_dir(
        dir: &Path,
        clear_leftover: impl FnOnce() -> Result<()>,
    ) -> Result<home::CreationLock> {
        // Mode 0700: the files in it reveal the wallet even where they hold no key.
        if perms::create_private_dir(dir)? {
            tracing::warn!(dir = %dir.display(), "the wallet directory was readable by other users: made it private (0700)");
        }
        let lock = home::lock_creation(dir)?;
        home::remove_stale_temporaries(dir, Some(&lock));
        Self::finish_creation_locked(dir)?;
        clear_leftover()?;
        let secrets = dir.join(SECRETS_FILE);
        if !dir.join(DB_FILE).exists()
            && std::fs::symlink_metadata(&secrets).is_ok_and(|m| m.is_file() && m.len() == 0)
        {
            tracing::warn!(file = %secrets.display(), "removed an empty wallet file an interrupted creation left");
            std::fs::remove_file(&secrets)?;
        }
        if dir.join(DB_FILE).exists() || secrets.exists() {
            return Err(WalletError::AlreadyExists(dir.display().to_string()));
        }
        // Without its `wallet.ltw`, the database of a shared wallet that was never made.
        match std::fs::remove_file(dir.join(DB_NEW_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            Ok(()) => {
                tracing::warn!(dir = %dir.display(), "removed the database of a shared wallet whose creation was cut short");
            }
            Err(_) => {}
        }
        Ok(lock)
    }

    /// Finish a shared wallet's creation that stopped before its last step, the rename of its
    /// complete database into place ([`Wallet::create_multisig_as`]). The wallet is then there as
    /// if nothing had happened. Whether it did. One that stopped while it was being set aside
    /// ([`Wallet::set_unused_multisig_aside`]) is set aside whole.
    #[cfg(feature = "native")]
    pub fn finish_creation(dir: &Path) -> Result<bool> {
        if dir.join(DB_FILE).exists() {
            return Ok(false);
        }
        if !dir.join(DB_NEW_FILE).exists() {
            aside::finish(dir)?;
            return Ok(false);
        }
        let _creating = home::lock_creation(dir)?;
        Self::finish_creation_locked(dir)
    }

    /// [`Wallet::finish_creation`], with the creation lock held. Only a complete database (its
    /// version is in the commit that writes its contents) of a shared wallet with its `wallet.ltw`
    /// beside it takes its place: `wallet.ltw` is written after that database, so with both there
    /// only the rename was left.
    #[cfg(feature = "native")]
    fn finish_creation_locked(dir: &Path) -> Result<bool> {
        let (path, made) = (dir.join(DB_FILE), dir.join(DB_NEW_FILE));
        let has_words = std::fs::symlink_metadata(dir.join(SECRETS_FILE))
            .is_ok_and(|m| m.is_file() && m.len() > 0);
        if path.exists() || !made.exists() || !has_words {
            return Ok(false);
        }
        let complete = Store::open(&made).is_ok_and(|s| {
            matches!(s.plain_meta("version"), Ok(Some(_)))
                && matches!(s.plain_meta("kind"), Ok(Some(k)) if k == b"multisig")
        });
        if !complete {
            return Ok(false);
        }
        std::fs::rename(&made, &path)?;
        home::sync_dir(dir)?;
        tracing::warn!(dir = %dir.display(), "finished making a shared wallet that was cut short");
        Ok(true)
    }

    /// Remove a `wallet.ltw` without a database that an earlier try to make this very wallet left:
    /// one that opens with `password` and holds the same words, sealed again a moment later. Any
    /// other file stays, and the creation is then refused.
    #[cfg(feature = "native")]
    fn clear_own_leftover(
        dir: &Path,
        network: Network,
        (password, mnemonic, passphrase): (&str, &Mnemonic, &str),
        options: WalletOptions,
    ) -> Result<()> {
        let path = dir.join(SECRETS_FILE);
        if dir.join(DB_FILE).exists()
            || !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Ok(());
        }
        let floor = network != Network::Regtest && !options.allow_weak_kdf;
        let left = Zeroizing::new(std::fs::read(&path)?);
        let same = file::open_checked(&left, password, floor).is_ok_and(|s| {
            s.kind.as_deref() == Some("multisig")
                && s.network == network.name()
                && *s.passphrase == *passphrase
                && s.mnemonic().is_ok_and(|m| m.phrase() == mnemonic.phrase())
        });
        if same {
            tracing::warn!(file = %path.display(), "removed the wallet file of a creation that was cut short: the same words are sealed again");
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }

    /// A new wallet's database in `dir`, encrypted under `crypt` if it gives a key; never opening
    /// one that is already there (finding W-2). If it cannot be made, the secrets file this
    /// creation just made (`made_secrets`) is removed, so the directory is left as it was found.
    #[cfg(feature = "native")]
    fn create_store(
        dir: &Path,
        crypt: impl FnOnce() -> Result<Option<(crate::dbseal::DbHeader, crate::dbseal::Sealer)>>,
        made_secrets: bool,
    ) -> Result<Store> {
        let store = crypt().and_then(|c| Store::create(&dir.join(DB_FILE), c));
        if store.is_err() && made_secrets {
            let _ = std::fs::remove_file(dir.join(SECRETS_FILE));
        }
        store
    }

    /// Make the wallet directory and its files private (0700, 0600) where an earlier release, a
    /// backup tool or a hand-made directory left them readable by other users, saying so once.
    #[cfg(feature = "native")]
    fn tighten_files(dir: &Path) -> Result<()> {
        let changed = perms::tighten_wallet_dir(dir, &[DB_FILE, DB_NEW_FILE, SECRETS_FILE])?;
        if !changed.is_empty() {
            let list: Vec<String> = changed.iter().map(|p| p.display().to_string()).collect();
            tracing::warn!(
                files = %list.join(", "),
                "wallet files were readable by other users: made them private (directory 0700, files 0600)"
            );
        }
        Ok(())
    }

    fn base_meta(&self, batch: &mut Batch) {
        let kind = match self.kind {
            WalletKind::Hd => "hd",
            WalletKind::WatchOnly => "watch",
            WalletKind::Multisig => "multisig",
        };
        batch.meta.push((
            "version".into(),
            self.store.version().to_le_bytes().to_vec(),
        ));
        batch
            .meta
            .push(("network".into(), self.network().name().as_bytes().to_vec()));
        batch.meta.push(("kind".into(), kind.as_bytes().to_vec()));
        if let Some(setup) = &self.multisig {
            batch.meta.push(("multisig".into(), setup.encode()));
        }
        if let Some(slot) = self.own_slot {
            batch.meta.push((
                "multisig/own".into(),
                u32::try_from(slot)
                    .unwrap_or(u32::MAX)
                    .to_le_bytes()
                    .to_vec(),
            ));
        }
        batch
            .meta
            .push(("birth".into(), self.birth.to_le_bytes().to_vec()));
        if let Some(t) = self.created {
            batch
                .meta
                .push((CREATED_META.into(), t.to_le_bytes().to_vec()));
        }
        if self.is_vault() {
            batch.meta.push((addrsync::WHOLE_META.into(), vec![1]));
        }
        self.next_meta(batch);
    }

    fn next_meta(&self, batch: &mut Batch) {
        batch.meta.push((
            "next/0".into(),
            self.cursors.receive.next.to_le_bytes().to_vec(),
        ));
        batch.meta.push((
            "next/1".into(),
            self.cursors.change.next.to_le_bytes().to_vec(),
        ));
    }

    /// Create an HD wallet in `dir` from `mnemonic`. Scanning starts at `birth_height`. The new
    /// wallet is unlocked. A wallet restored from words that were used before should be made
    /// with [`Wallet::create_restored`] instead, so that it never hands out an old address again.
    #[cfg(feature = "native")]
    pub fn create(
        dir: &Path,
        network: Network,
        password: &str,
        mnemonic: &Mnemonic,
        passphrase: &str,
        birth_height: u32,
        options: WalletOptions,
    ) -> Result<Self> {
        Self::create_hd(
            dir,
            network,
            (password, mnemonic, passphrase),
            birth_height,
            options,
            NewWords::New,
        )
    }

    /// [`Wallet::create`], for words just made and shown to a person who has not yet checked a
    /// copy of them: the wallet keeps a record of that, from this commit until the first check
    /// that passes ([`Wallet::unchecked_since_create`], [`Wallet::record_backup_verified`]).
    /// The wallet service uses it for a wallet made from the web wallet's page, whose words it
    /// may then show that page again until they are checked (docs/WALLET.md, R-11).
    #[cfg(feature = "native")]
    pub fn create_unchecked(
        dir: &Path,
        network: Network,
        password: &str,
        mnemonic: &Mnemonic,
        passphrase: &str,
        birth_height: u32,
        options: WalletOptions,
    ) -> Result<Self> {
        Self::create_hd(
            dir,
            network,
            (password, mnemonic, passphrase),
            birth_height,
            options,
            NewWords::NewUnchecked,
        )
    }

    /// Restore an HD wallet in `dir` from `mnemonic` (scanning from `birth_height`, normally 0).
    /// It hands out no address until a sync has brought it to the node's tip, and then none from
    /// before the restore ([WAL-8]; see [`Wallet::finish_restore_scan`]). Unlocked.
    #[cfg(feature = "native")]
    pub fn create_restored(
        dir: &Path,
        network: Network,
        password: &str,
        mnemonic: &Mnemonic,
        passphrase: &str,
        birth_height: u32,
        options: WalletOptions,
    ) -> Result<Self> {
        Self::create_hd(
            dir,
            network,
            (password, mnemonic, passphrase),
            birth_height,
            options,
            NewWords::Restored,
        )
    }

    #[cfg(feature = "native")]
    fn create_hd(
        dir: &Path,
        network: Network,
        (password, mnemonic, passphrase): (&str, &Mnemonic, &str),
        birth_height: u32,
        options: WalletOptions,
        words: NewWords,
    ) -> Result<Self> {
        check_new_password(password)?;
        if options.lookahead < GAP_LIMIT {
            return Err(WalletError::Invalid(format!(
                "lookahead must be at least {GAP_LIMIT}"
            )));
        }
        let _creating = Self::check_new_dir(dir)?;
        let mut secrets = Secrets::new(network, mnemonic, passphrase, now());
        secrets.db_encrypted = Some(options.encrypt_db);
        secrets.kind = Some("hd".into());
        let sealed = file::seal(&secrets, password, options.kdf)?;
        home::create_private(&dir.join(SECRETS_FILE), &sealed)?;
        let store = Self::create_store(dir, || sealed::new_key(password, options), true)?;
        let w = Self::empty(
            Home::Dir(dir.to_owned()),
            store,
            network,
            WalletKind::Hd,
            birth_height,
            options,
        );
        w.finish_new_hd(mnemonic, passphrase, words)
    }

    /// Refuse to make a wallet from the waiting key file `file` where another waits by now
    /// (`multisig_keys_exist`), or none (`no_multisig_keys`): they were set aside since it was read.
    /// The creation lock is held.
    #[cfg(feature = "native")]
    fn check_waiting_keys(dir: &Path, file: Option<[u8; 32]>) -> Result<()> {
        match crate::cosigner::keys_file_id(dir)? {
            now if now == file => Ok(()),
            Some(_) => Err(WalletError::reasoned(
                "multisig_keys_exist",
                "other cosigner keys than the ones just read wait here for their shared wallet",
            )),
            None => Err(WalletError::reasoned(
                "no_multisig_keys",
                "the cosigner keys just read no longer wait here for their shared wallet",
            )),
        }
    }

    /// Record which waiting key file the wallet is made from ([`Wallet::remove_taken_keys`]).
    #[cfg(feature = "native")]
    fn note_waiting_keys(&mut self, file: Option<[u8; 32]>, batch: &mut Batch) {
        self.taken_keys = file;
        if let Some(id) = file {
            batch.meta.push((TAKEN_KEYS_META.into(), id.to_vec()));
        }
    }

    /// Remove the waiting key file this wallet was made from: the wallet holds those words. For the
    /// maker of the wallet, once it is there; where a stop left the file, [`Wallet::open`] removes it.
    /// Any other key file stays.
    #[cfg(feature = "native")]
    pub fn remove_taken_keys(&self) {
        let (Some(id), Some(dir)) = (self.taken_keys, self.home.dir()) else {
            return;
        };
        if !self.holds_secrets() || !self.home.has_secrets() {
            return;
        }
        match crate::cosigner::remove_keys_file(dir, id) {
            Ok(true) => {
                tracing::info!("removed the waiting key file this shared wallet was made from");
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %e, "the waiting key file this shared wallet was made from could not be removed");
            }
        }
    }

    /// Record that the wallet was restored and has its first scan to do ([WAL-8], [`restored`]).
    fn start_restore_scan(&mut self, batch: &mut Batch) {
        let scan = restored::RestoreScan::Scanning;
        self.restore = Some(scan);
        batch
            .meta
            .push((restored::RESTORE_META.into(), scan.encode()));
    }

    /// Record that the wallet's words are new and not yet checked
    /// ([`Wallet::unchecked_since_create`]).
    fn note_unchecked(&mut self, batch: &mut Batch) {
        self.backup = events::Backup::NeverSinceCreate;
        batch.meta.push((events::UNCHECKED_META.into(), vec![1]));
    }

    /// The rest of making a new HD wallet, once its file and empty database exist: unlocked,
    /// its meta records and key pool written.
    fn finish_new_hd(
        mut self,
        mnemonic: &Mnemonic,
        passphrase: &str,
        words: NewWords,
    ) -> Result<Self> {
        self.created = Some(now());
        self.unlocked = Some(Unlocked {
            seed: mnemonic.to_seed(passphrase),
            until: None,
            origin: UnlockOrigin::Cli,
        });
        let mut batch = Batch::default();
        self.base_meta(&mut batch);
        match words {
            NewWords::Restored => self.start_restore_scan(&mut batch),
            // New words, just shown: not yet on paper as far as the wallet knows.
            NewWords::NewUnchecked => self.note_unchecked(&mut batch),
            NewWords::New => {}
        }
        self.top_up(&mut batch);
        self.store.commit(&batch)?;
        Ok(self)
    }

    /// Create a watch-only wallet over `keys` (from [`Wallet::export_watch_keys`]).
    #[cfg(feature = "native")]
    pub fn create_watch_only(
        dir: &Path,
        network: Network,
        keys: &[WatchKey],
        birth_height: u32,
    ) -> Result<Self> {
        if keys.is_empty() {
            return Err(WalletError::Invalid("no keys to watch".into()));
        }
        let _creating = Self::check_new_dir(dir)?;
        let store = Self::create_store(dir, || Ok(None), false)?;
        let mut w = Self::empty(
            Home::Dir(dir.to_owned()),
            store,
            network,
            WalletKind::WatchOnly,
            birth_height,
            WalletOptions::default(),
        );
        w.created = Some(now());
        let mut batch = Batch::default();
        for k in keys {
            check_watch_key_network(k, network)?;
            let program = *p2pqh_program(&k.public_key).as_bytes();
            let entry = KeyEntry {
                path: k.path,
                public_key: Some(k.public_key.clone()),
            };
            w.insert_key(program, entry.clone());
            batch.keys.push((program, entry));
        }
        w.base_meta(&mut batch);
        w.scan_first(&mut batch);
        w.store.commit(&batch)?;
        Ok(w)
    }

    /// Create a multisig wallet ([WAL-7], review finding R-12) over each cosigner's bundle of
    /// multisig keys ([`Wallet::export_multisig_keys`]), in the order every cosigner uses.
    /// With `signer` (password, mnemonic, passphrase) it is that cosigner's wallet and can sign
    /// its share; the mnemonic's multisig keys must be one of the bundles. Without, it watches
    /// and builds (a coordinator).
    #[cfg(feature = "native")]
    pub fn create_multisig(
        dir: &Path,
        network: Network,
        threshold: u8,
        bundles: &[Vec<WatchKey>],
        signer: Option<(&str, &Mnemonic, &str)>,
        birth_height: u32,
        options: WalletOptions,
    ) -> Result<Self> {
        Self::create_multisig_as(
            dir,
            network,
            threshold,
            bundles,
            signer,
            birth_height,
            options,
            MultisigWords::Given,
        )
    }

    /// [`Wallet::create_multisig`], saying what the signer's words are ([`MultisigWords`]): this
    /// device's own waiting keys ([`crate::cosigner`], the only wallet made in a directory where
    /// such keys wait), or words the shared wallet was used with before.
    #[cfg(feature = "native")]
    #[allow(clippy::too_many_arguments)]
    pub fn create_multisig_as(
        dir: &Path,
        network: Network,
        threshold: u8,
        bundles: &[Vec<WatchKey>],
        signer: Option<(&str, &Mnemonic, &str)>,
        birth_height: u32,
        options: WalletOptions,
        words: MultisigWords,
    ) -> Result<Self> {
        let setup = MultisigSetup::new(threshold, bundles, network)?;
        let own_slot = match signer {
            None => None,
            Some((password, mnemonic, passphrase)) => {
                check_new_password(password)?;
                Some(setup.signer_slot(&mnemonic.to_seed(passphrase), network)?)
            }
        };
        if options.lookahead < GAP_LIMIT {
            return Err(WalletError::Invalid(format!(
                "lookahead must be at least {GAP_LIMIT}"
            )));
        }
        if options.encrypt_db && signer.is_none() {
            return Err(WalletError::Invalid(
                "only a wallet with a password can encrypt its database: a coordinator has none"
                    .into(),
            ));
        }
        let own = matches!(words, MultisigWords::Own { .. });
        let _creating = Self::check_new_dir_for(dir, own, || match signer {
            Some(s) => Self::clear_own_leftover(dir, network, s, options),
            None => Ok(()),
        })?;
        if let MultisigWords::Own { file, .. } = words {
            Self::check_waiting_keys(dir, file)?;
        }
        let made = Self::new_multisig(
            dir,
            (network, setup, own_slot),
            signer,
            birth_height,
            options,
            words,
        );
        if made.is_err() {
            // Nothing of a wallet that was not made stays (after the rename, it is made).
            let _ = std::fs::remove_file(dir.join(DB_NEW_FILE));
        }
        made
    }

    /// The files of a new shared wallet in `dir`, whose creation lock is held: its complete
    /// database under a name of its own ([`DB_NEW_FILE`]), then `wallet.ltw`, then the rename. A
    /// stop before `wallet.ltw` leaves no wallet, one after it a wallet that
    /// [`Wallet::finish_creation`] puts in its place.
    #[cfg(feature = "native")]
    fn new_multisig(
        dir: &Path,
        (network, setup, own_slot): (Network, MultisigSetup, Option<usize>),
        signer: Option<(&str, &Mnemonic, &str)>,
        birth_height: u32,
        options: WalletOptions,
        words: MultisigWords,
    ) -> Result<Self> {
        let crypt = match signer {
            Some((password, _, _)) => sealed::new_key(password, options)?,
            None => None,
        };
        let store = Store::create(&dir.join(DB_NEW_FILE), crypt)?;
        let mut w = Self::empty(
            Home::Dir(dir.to_owned()),
            store,
            network,
            WalletKind::Multisig,
            birth_height,
            options,
        );
        if let Some([receive, change]) = own_slot.and_then(|slot| setup.cosigners.get(slot)) {
            w.own_keys_verified = [receive.len(), change.len()];
        }
        w.multisig = Some(Arc::new(setup));
        w.own_slot = own_slot;
        w.created = Some(now());
        // Like a new HD wallet, a new cosigner's wallet starts unlocked.
        if let Some((_, mnemonic, passphrase)) = signer {
            w.unlocked = Some(Unlocked {
                seed: mnemonic.to_seed(passphrase),
                until: None,
                origin: UnlockOrigin::Cli,
            });
        }
        let mut batch = Batch::default();
        w.base_meta(&mut batch);
        match words {
            MultisigWords::Restored => w.start_restore_scan(&mut batch),
            // Another cosigner's device may have been paid on the same keys already.
            MultisigWords::Own { .. } | MultisigWords::Given => w.scan_first(&mut batch),
        }
        if let MultisigWords::Own { unchecked, file } = words {
            if unchecked {
                // New words, just shown: not yet on paper as far as the wallet knows.
                w.note_unchecked(&mut batch);
            }
            w.note_waiting_keys(file, &mut batch);
        }
        w.top_up(&mut batch);
        w.store.commit(&batch)?;
        if let Some((password, mnemonic, passphrase)) = signer {
            let mut secrets = Secrets::new(network, mnemonic, passphrase, now());
            secrets.db_encrypted = Some(options.encrypt_db);
            secrets.kind = Some("multisig".into());
            let sealed = file::seal(&secrets, password, options.kdf)?;
            home::create_private(&dir.join(SECRETS_FILE), &sealed)?;
        }
        if let Err(e) = w.place_new_db() {
            if signer.is_some() && !dir.join(DB_FILE).exists() {
                let _ = std::fs::remove_file(dir.join(SECRETS_FILE));
            }
            return Err(e);
        }
        Ok(w)
    }

    /// Add later multisig key exports, one bundle per cosigner in setup order ([WAL-7]).
    /// Returns how many keys were added. A cosigner's wallet needs to be unlocked
    /// ([`WalletError::Locked`] otherwise): it checks its own keys in the batch against its words.
    pub fn import_multisig_keys(&mut self, bundles: &[Vec<WatchKey>]) -> Result<usize> {
        match self.import_multisig_keys_if(bundles, |_| Ok::<(), std::convert::Infallible>(()))? {
            Ok(added) => Ok(added),
            Err(never) => match never {},
        }
    }

    /// [`Wallet::import_multisig_keys`], only if `agreed` accepts the setup the batch makes: given
    /// its fingerprint and key ids, before anything is changed or written. Its refusal is the inner
    /// error. After a write that failed, the wallet is as it was.
    pub fn import_multisig_keys_if<E>(
        &mut self,
        bundles: &[Vec<WatchKey>],
        agreed: impl FnOnce(&SetupIds) -> std::result::Result<(), E>,
    ) -> Result<std::result::Result<usize, E>> {
        let (setup, added) = self.extended_setup(bundles)?;
        let ids = setup.ids();
        if let Err(refused) = agreed(&ids) {
            return Ok(Err(refused));
        }
        let before = BeforeBatch::of(self);
        if let Some([receive, change]) = self.own_slot.and_then(|slot| setup.cosigners.get(slot)) {
            self.own_keys_verified = [receive.len(), change.len()];
        }
        self.multisig = Some(Arc::new(setup));
        self.multisig_ids = std::sync::OnceLock::from(ids);
        let mut batch = Batch::default();
        self.base_meta(&mut batch);
        self.stage_whole_setup(&mut batch);
        if let Err(e) = self.store.commit(&batch) {
            before.put_back(self, &batch);
            return Err(e);
        }
        Ok(Ok(added))
    }

    /// The setup [`Wallet::import_multisig_keys`] would make of `bundles`, with every check it
    /// makes, and nothing written: its [`MultisigSetup::id`] is the fingerprint the cosigners
    /// compare before the batch is added.
    pub fn preview_multisig_keys(&mut self, bundles: &[Vec<WatchKey>]) -> Result<MultisigSetup> {
        self.extended_setup(bundles).map(|(setup, _)| setup)
    }

    /// This wallet's setup with `bundles` added, checked, and how many keys they add.
    fn extended_setup(&mut self, bundles: &[Vec<WatchKey>]) -> Result<(MultisigSetup, usize)> {
        let mut setup = self
            .multisig
            .as_deref()
            .cloned()
            .ok_or_else(|| WalletError::Invalid("not a multisig wallet".into()))?;
        // Review finding M6: a cosigner's wallet takes new keys in its own slot only if its own
        // words derive them, which needs the seed.
        let seed = match self.own_slot {
            Some(_) => Some(self.seed().ok_or(WalletError::Locked)?),
            None => None,
        };
        let added = setup.extend(bundles, self.network())?;
        if let (Some(slot), Some(seed)) = (self.own_slot, seed) {
            setup.check_own_keys(slot, &seed, self.network(), self.own_keys_verified)?;
        }
        Ok((setup, added))
    }

    /// `pslt` with the policy of each input that spends one of this wallet's own multisig
    /// addresses filled in from its setup, where the PSLT does not carry it: so its signatures can
    /// be counted against the right keys ([`Pslt::signatures`]). Only a policy that hashes to the
    /// spent program is ever used.
    pub fn with_own_policies(&self, pslt: Pslt) -> Pslt {
        with_policies(pslt, self.multisig.as_deref())
    }

    /// The multisig setup, for a multisig wallet.
    pub fn multisig(&self) -> Option<&MultisigSetup> {
        self.multisig.as_deref()
    }

    /// The multisig setup's fingerprint and its cosigners' key ids, for a multisig wallet:
    /// computed once over every key it holds, and again after a later batch.
    pub fn multisig_ids(&self) -> Option<&SetupIds> {
        let setup = self.multisig.as_deref()?;
        Some(self.multisig_ids.get_or_init(|| setup.ids()))
    }

    /// Whether the setup as it is now is in a backup file the person says they saved
    /// ([`Wallet::record_setup_saved`]): not once a later batch of keys changed it.
    pub fn setup_saved(&self) -> bool {
        self.setup_saved.is_some() && self.setup_saved.as_ref() == self.setup_id()
    }

    /// Record that the person saved the shared wallet's setup file, as the setup is now. Nothing
    /// for any other wallet.
    pub fn record_setup_saved(&mut self) -> Result<()> {
        let Some(id) = self.setup_id().cloned() else {
            return Ok(());
        };
        let mut batch = Batch::default();
        stage_meta(
            &mut batch,
            SETUP_SAVED_META.to_owned(),
            Some(id.clone().into_bytes()),
        );
        self.store.commit(&batch)?;
        self.setup_saved = Some(id);
        Ok(())
    }

    fn setup_id(&self) -> Option<&String> {
        self.multisig_ids().map(|i| &i.setup)
    }

    /// Which cosigner this multisig wallet signs as, if any.
    pub fn own_slot(&self) -> Option<usize> {
        self.own_slot
    }

    /// True if the wallet has a secrets file: an HD wallet, or a multisig cosigner's. A sealed
    /// database ([WAL-13]) hides a cosigner's slot until an unlock, but only a wallet with a
    /// secrets file can have encrypted its database (under that file's password).
    fn holds_secrets(&self) -> bool {
        match self.kind {
            WalletKind::Hd => true,
            WalletKind::WatchOnly => false,
            WalletKind::Multisig => {
                self.own_slot.is_some() || (self.store.is_sealed() && self.home.has_secrets())
            }
        }
    }

    /// The wallet kind as `wallet.redb` and `wallet.ltw` name it.
    const fn kind_name(&self) -> &'static str {
        match self.kind {
            WalletKind::Hd => "hd",
            WalletKind::WatchOnly => "watch",
            WalletKind::Multisig => "multisig",
        }
    }

    /// Refuse a database that says this wallet holds no keys (watch-only, or a multisig
    /// coordinator) in a directory that has `wallet.ltw` (review round 2, M5): such a wallet never
    /// has one, and the kind in `wallet.redb` is not authenticated, so the database would skip
    /// every check against the recovery words while it hands out addresses.
    fn check_kind_against_secrets_file(&self) -> Result<()> {
        if self.holds_secrets() || !self.home.has_secrets() {
            return Ok(());
        }
        tracing::error!(
            kind = self.kind_name(),
            "wallet.redb says this wallet holds no keys, but the directory has wallet.ltw: refused"
        );
        Err(WalletError::Tampered(
            "wallet.redb says this is a wallet without keys (watch-only, or a multisig \
             coordinator), but this directory holds wallet.ltw, which only a wallet with keys has: \
             someone may have altered wallet.redb. Do not use addresses it handed out; restore the \
             wallet from its recovery words into a new wallet directory"
                .into(),
        ))
    }

    /// Refuse secrets whose recorded wallet kind is not this database's (review round 2, M5):
    /// `wallet.ltw` is authenticated by the password, the kind in `wallet.redb` is not.
    fn check_secrets_kind(&self, secrets: &Secrets) -> Result<()> {
        match secrets.kind.as_deref() {
            Some(k) if k != self.kind_name() => Err(WalletError::Tampered(format!(
                "wallet.redb says this is a {} wallet, but wallet.ltw (checked by the password) \
                 says {k}: someone may have altered wallet.redb. Restore the wallet from its \
                 recovery words into a new wallet directory",
                self.kind_name()
            ))),
            _ => Ok(()),
        }
    }

    /// The path of index `index` on `chain`: account 1 for a multisig wallet, else 0.
    fn path(&self, chain: KeyChain, index: u32) -> KeyPath {
        if self.kind == WalletKind::Multisig {
            multisig_path(self.network(), chain, index)
        } else {
            KeyPath::new(self.network(), chain, index)
        }
    }

    /// The lock paying `program`: P2PQMS in a multisig wallet, else P2PQH.
    fn lock_for(&self, program: &[u8; 32]) -> OutputLock {
        OutputLock {
            version: if self.kind == WalletKind::Multisig {
                VERSION_P2PQMS
            } else {
                VERSION_P2PQH
            },
            program: program.to_vec(),
        }
    }

    /// A signed input's witness, for sizing.
    fn input_witness_template(&self) -> Witness {
        match self
            .multisig
            .as_deref()
            .and_then(|s| s.policy(KeyChain::Receive, 0))
        {
            Some(policy) => crate::pslt::multisig_witness_template(&policy),
            None => crate::pslt::p2pqh_witness_template(),
        }
    }

    /// Open an existing wallet (locked). An encrypted database ([WAL-13]) opens with nothing
    /// read but its network and kind: addresses, history and labels load on [`Wallet::unlock`].
    #[cfg(feature = "native")]
    pub fn open(dir: &Path, network: Network, options: WalletOptions) -> Result<Self> {
        Self::finish_creation(dir)?;
        Self::tighten_files(dir)?;
        home::remove_stale_temporaries(dir, None);
        let store = Store::open(&dir.join(DB_FILE))?;
        let expected = if store.is_encrypted() {
            DB_VERSION_ENCRYPTED
        } else {
            DB_VERSION
        };
        let kind = Self::check_plain_meta(|key| store.plain_meta(key), expected, network)?;
        let encrypted = store.is_encrypted();
        let mut w = Self::empty(Home::Dir(dir.to_owned()), store, network, kind, 0, options);
        if !encrypted {
            // A migration that stopped before its rename left the old database in place.
            w.remove_stale_copy()?;
            let loaded = w.store.load()?;
            w.load_contents(loaded)?;
        }
        w.check_kind_against_secrets_file()?;
        w.remove_taken_keys();
        Ok(w)
    }

    /// Check a database's plaintext records (its format version, network and kind) and return
    /// the wallet kind.
    fn check_plain_meta(
        plain: impl Fn(&str) -> Result<Option<Vec<u8>>>,
        expected_version: u32,
        network: Network,
    ) -> Result<WalletKind> {
        let version = plain("version")?
            .and_then(|v| <[u8; 4]>::try_from(v.as_slice()).ok())
            .map(u32::from_le_bytes);
        if version != Some(expected_version) {
            return Err(WalletError::Db(
                "unsupported wallet database version".into(),
            ));
        }
        let wallet_net = plain("network")?
            .map_or_else(String::new, |v| String::from_utf8_lossy(&v).into_owned());
        if wallet_net != network.name() {
            return Err(WalletError::WrongNetwork {
                wallet: wallet_net,
                expected: network.name().to_owned(),
            });
        }
        match plain("kind")?.as_deref() {
            Some(b"hd") => Ok(WalletKind::Hd),
            Some(b"watch") => Ok(WalletKind::WatchOnly),
            Some(b"multisig") => Ok(WalletKind::Multisig),
            _ => Err(WalletError::Db("unknown wallet kind".into())),
        }
    }

    /// Fill a wallet opened by [`Wallet::open`] from its database's records.
    fn load_contents(&mut self, loaded: Loaded) -> Result<()> {
        let network = self.network();
        let meta: HashMap<String, Vec<u8>> = loaded.meta.into_iter().collect();
        let w = self;
        w.birth = meta_u32(&meta, "birth")?;
        if w.kind == WalletKind::Multisig {
            let setup = meta
                .get("multisig")
                .ok_or_else(|| WalletError::Db("multisig setup missing".into()))?;
            w.multisig = Some(Arc::new(MultisigSetup::decode(setup)?));
            w.taken_keys = meta
                .get(TAKEN_KEYS_META)
                .and_then(|v| <[u8; 32]>::try_from(v.as_slice()).ok());
            w.setup_saved = meta
                .get(SETUP_SAVED_META)
                .and_then(|v| String::from_utf8(v.clone()).ok());
            if meta.contains_key("multisig/own") {
                w.own_slot = Some(meta_u32(&meta, "multisig/own")? as usize);
            }
        }
        w.cursors.receive.next = meta_u32(&meta, "next/0")?;
        w.cursors.change.next = meta_u32(&meta, "next/1")?;
        for (key, value) in &meta {
            let text = || {
                String::from_utf8(value.clone())
                    .map_err(|_| WalletError::Db(format!("bad label under {key}")))
            };
            let corrupt = || WalletError::Db(format!("bad key {key}"));
            if let Some(id) = key.strip_prefix(INVOICE_META) {
                let id: u64 = id
                    .parse()
                    .map_err(|_| WalletError::Db(format!("bad invoice key {key}")))?;
                w.invoices
                    .insert(id, Invoice::from_bytes(id, value, network)?);
            } else if let Some(t) = key.strip_prefix(TX_LABEL_META) {
                w.tx_labels
                    .insert(t.parse().map_err(|_| corrupt())?, text()?);
            } else if let Some(o) = key.strip_prefix(OUTPUT_LABEL_META) {
                w.output_labels
                    .insert(parse_outpoint(o).map_err(|_| corrupt())?, text()?);
            } else if let Some(o) = key.strip_prefix(FROZEN_META) {
                w.frozen.insert(parse_outpoint(o).map_err(|_| corrupt())?);
            } else if let Some(id) = key.strip_prefix(REQUEST_META) {
                w.requests.insert(
                    id.to_owned(),
                    SentRequest::decode(value).ok_or_else(corrupt)?,
                );
            } else if key == restored::RESTORE_META {
                w.restore = Some(restored::RestoreScan::decode(value)?);
            } else if key == window::GAP_META {
                // Never wider than a rescan may ask for (review finding L8): an altered database
                // must not make every top-up derive keys without end.
                let gap = meta_u32(&meta, window::GAP_META)?;
                if gap > MAX_RESCAN_GAP {
                    tracing::warn!(
                        gap,
                        max = MAX_RESCAN_GAP,
                        "the address window kept in wallet.redb is wider than allowed: using the largest allowed"
                    );
                }
                w.gap = Some(gap.min(MAX_RESCAN_GAP));
            } else if key == window::RESCAN_META {
                w.rescanning = true;
            } else if key == CREATED_META {
                w.created = <[u8; 8]>::try_from(value.as_slice())
                    .ok()
                    .map(u64::from_le_bytes);
            } else if !w.load_addr_sync_meta(key, value)? && !w.load_vault_meta(key, value)? {
                w.load_savings_meta(key, value)?;
            }
        }
        let loaded_events = events::load(&meta);
        w.events = loaded_events.events;
        w.last_event_id = loaded_events.last_id;
        w.backup = loaded_events.backup;
        for (program, entry) in loaded.keys {
            w.insert_key(program, entry);
        }
        for (program, key) in loaded.savings {
            w.insert_savings(program, key);
        }
        w.load_swap_rows(loaded.swaps)?;
        w.blocks = loaded.blocks.into_iter().collect();
        w.labels = loaded.labels.into_iter().collect();
        let mut txs: Vec<TxRecord> = loaded.txs;
        txs.sort_by_key(|r| match r.status {
            TxStatus::Confirmed { height, pos } => (0, height, pos),
            _ => (1, 0, 0),
        });
        for rec in txs {
            w.txs.insert(rec.tx.txid(), rec);
        }
        let all: Vec<Transaction> = w.txs.values().map(|r| r.tx.clone()).collect();
        for tx in &all {
            w.note_used(tx);
        }
        let mut batch = Batch::default();
        w.stage_whole_setup(&mut batch);
        if !batch.keys.is_empty() {
            w.store.commit(&batch)?;
        }
        w.repair_heights()?;
        Ok(())
    }

    fn insert_key(&mut self, program: [u8; 32], entry: KeyEntry) {
        if let Some(p) = entry.path {
            self.by_path.insert(p, program);
        }
        self.keys.insert(program, entry);
    }

    // -----------------------------------------------------------------------------------------
    // Accessors
    // -----------------------------------------------------------------------------------------

    /// The network.
    pub fn network(&self) -> Network {
        self.params.network
    }

    /// The wallet directory (none for a browser vault).
    #[cfg(feature = "native")]
    pub fn dir(&self) -> Option<&Path> {
        self.home.dir()
    }

    /// HD or watch-only.
    pub fn kind(&self) -> WalletKind {
        self.kind
    }

    /// First height to scan.
    pub fn birth_height(&self) -> u32 {
        self.birth
    }

    /// Height and hash of the last applied block.
    pub fn tip(&self) -> Option<(u32, BlockHash)> {
        self.blocks.last_key_value().map(|(h, b)| (*h, *b))
    }

    /// Height of the last applied block.
    pub fn synced_height(&self) -> Option<u32> {
        self.tip().map(|(h, _)| h)
    }

    /// The block hash the wallet recorded at `height`.
    pub fn block_hash(&self, height: u32) -> Option<BlockHash> {
        self.blocks.get(&height).copied()
    }

    /// The height the next block to apply must have.
    pub fn next_sync_height(&self) -> u32 {
        self.synced_height()
            .map_or(self.birth, |h| h.saturating_add(1))
    }

    /// Lowest height recorded.
    pub fn first_synced_height(&self) -> Option<u32> {
        self.blocks.first_key_value().map(|(h, _)| *h)
    }

    /// True when secrets are not in memory (always for watch-only wallets).
    pub fn is_locked(&mut self) -> bool {
        self.seed().is_none()
    }

    /// When the current unlock ends (`None`: locked, or unlocked until [`Wallet::lock`]). The
    /// secrets are refused from that instant on; [`Wallet::lock_if_expired`] forgets them, and
    /// `ltr-walletd` calls it at that instant from a timer of its own.
    pub fn unlock_deadline(&self) -> Option<Instant> {
        self.unlocked.as_ref().and_then(|u| u.until)
    }

    /// Lock the wallet if its unlock has timed out: the secrets (and with an encrypted
    /// database, everything read from it) are wiped from memory. Returns true if it locked.
    pub fn lock_if_expired(&mut self) -> bool {
        let expired = self.unlock_deadline().is_some_and(|t| Instant::now() >= t);
        if expired {
            self.lock();
        }
        expired
    }

    /// Who made the current unlock (`None`: locked, or its time is up).
    pub fn unlock_origin(&mut self) -> Option<&UnlockOrigin> {
        if self.is_locked() {
            return None;
        }
        self.unlocked.as_ref().map(|u| &u.origin)
    }

    /// Refuse the keys to `own` (a caller who may use only an unlock of its own, finding W-1)
    /// when someone else made the current unlock: [`WalletError::UnlockedElsewhere`]. A locked
    /// wallet is left to the operation, which says so. Called under the same lock as the use of
    /// the keys, so no unlock can come in between.
    pub fn refuse_unlocked_elsewhere(&mut self, own: &UnlockOrigin) -> Result<()> {
        match self.unlock_origin() {
            None => Ok(()),
            Some(o) if o.is(own) => Ok(()),
            Some(UnlockOrigin::Web(_)) => Err(WalletError::UnlockedElsewhere(format!(
                "{UNLOCKED_ELSEWHERE}: another browser session unlocked it, and a browser signs \
                 only with an unlock of its own"
            ))),
            Some(UnlockOrigin::Cli) => Err(WalletError::UnlockedElsewhere(format!(
                "{UNLOCKED_ELSEWHERE}: it was unlocked from the command line, and a browser signs \
                 only with an unlock of its own"
            ))),
        }
    }

    /// Whether the decrypted secrets are in memory, without letting a timeout take effect
    /// first (unlike [`Wallet::is_locked`]): for tests that check what an unlock leaves behind.
    pub fn secrets_in_memory(&self) -> bool {
        self.unlocked.is_some()
    }

    /// How long the wallet stays unlocked (`None`: until locked, or already locked).
    pub fn unlocked_for(&self) -> Option<Duration> {
        self.unlocked
            .as_ref()
            .and_then(|u| u.until)
            .map(|t| t.saturating_duration_since(Instant::now()))
    }

    /// A transaction record.
    pub fn transaction(&self, txid: &Txid) -> Option<&TxRecord> {
        self.txs.get(txid)
    }

    /// Status numbers.
    pub fn info(&mut self) -> WalletInfo {
        WalletInfo {
            network: self.network(),
            kind: self.kind,
            locked: self.is_locked(),
            synced_height: self.synced_height(),
            birth_height: self.birth,
            pool: [
                self.pool_end(KeyChain::Receive),
                self.pool_end(KeyChain::Change),
            ],
            next_index: [self.cursors.receive.next, self.cursors.change.next],
            tx_count: self.txs.len(),
            gap_exceeded: self.gap_exceeded,
            encrypted_db: self.store.is_encrypted(),
            db_locked: self.store.is_sealed(),
            gap_window: self.gap_window(),
            gap_window_set: self.gap,
        }
    }

    /// Labels by address.
    pub fn labels(&self) -> &BTreeMap<String, String> {
        &self.labels
    }

    /// Set (or clear, with an empty label) the label of `address`. A label is at most 256
    /// characters, without control or text-direction characters. Savings addresses are
    /// accepted where they are offered ([`Self::active_versions`]).
    pub fn set_label(&mut self, address: &str, label: &str) -> Result<()> {
        let a = Address::parse_for_active(address, self.network(), self.active_versions())
            .map_err(|e| WalletError::Invalid(e.to_string()))?;
        self.set_labels(&[(LabelRef::Addr(a), label.to_owned())])
    }

    /// Set (or clear) the label of an address, a transaction or an output.
    pub fn set_label_of(&mut self, target: LabelRef, label: &str) -> Result<()> {
        self.set_labels(&[(target, label.to_owned())])
    }

    /// Set or clear several labels in one commit.
    fn set_labels(&mut self, list: &[(LabelRef, String)]) -> Result<()> {
        let mut batch = Batch::default();
        for (target, label) in list {
            let label = check_text("label", label)?;
            if let LabelRef::Addr(a) = target
                && a.network() != self.network()
            {
                return Err(WalletError::Invalid(format!(
                    "{a} is not a {} address",
                    self.network().name()
                )));
            }
            self.stage_label(target, label, &mut batch);
        }
        self.store.commit(&batch)
    }

    /// Change one label in memory and in `batch`.
    fn stage_label(&mut self, target: &LabelRef, label: Option<String>, batch: &mut Batch) {
        match target {
            LabelRef::Addr(a) => {
                let key = a.to_string();
                if let Some(l) = &label {
                    self.labels.insert(key.clone(), l.clone());
                } else {
                    self.labels.remove(&key);
                }
                batch.labels.push((key, label));
            }
            LabelRef::Tx(t) => {
                let key = format!("{TX_LABEL_META}{t}");
                if let Some(l) = label {
                    stage_meta(batch, key, Some(l.clone().into_bytes()));
                    self.tx_labels.insert(*t, l);
                } else {
                    stage_meta(batch, key, None);
                    self.tx_labels.remove(t);
                }
            }
            LabelRef::Output(o) => {
                let key = format!("{OUTPUT_LABEL_META}{}", outpoint_string(o));
                if let Some(l) = label {
                    stage_meta(batch, key, Some(l.clone().into_bytes()));
                    self.output_labels.insert(*o, l);
                } else {
                    stage_meta(batch, key, None);
                    self.output_labels.remove(o);
                }
            }
        }
    }

    fn stage_frozen(&mut self, o: OutPoint, frozen: bool, batch: &mut Batch) {
        let key = format!("{FROZEN_META}{}", outpoint_string(&o));
        if frozen {
            self.frozen.insert(o);
            stage_meta(batch, key, Some(Vec::new()));
        } else {
            self.frozen.remove(&o);
            stage_meta(batch, key, None);
        }
    }

    /// Labels of transactions.
    pub fn tx_labels(&self) -> &BTreeMap<Txid, String> {
        &self.tx_labels
    }

    /// Labels of outputs.
    pub fn output_labels(&self) -> &BTreeMap<OutPoint, String> {
        &self.output_labels
    }

    /// The label of a coin: its own, else its address's.
    pub fn coin_label(&self, u: &Utxo) -> Option<&String> {
        self.output_labels.get(&u.outpoint).or_else(|| {
            Address::from_lock_active(&u.output.lock, self.network(), self.active_versions())
                .and_then(|a| self.labels.get(&a.to_string()))
        })
    }

    /// Every label as BIP-329 records: addresses, transactions, then outputs; a
    /// frozen coin's record carries `"spendable": false`.
    pub fn export_labels(&self) -> Vec<LabelRecord> {
        let mut out = Vec::new();
        for (a, l) in &self.labels {
            if let Ok(a) = Address::parse_for_active(a, self.network(), self.active_versions()) {
                out.push(LabelRecord {
                    target: LabelRef::Addr(a),
                    label: Some(l.clone()),
                    spendable: None,
                });
            }
        }
        for (t, l) in &self.tx_labels {
            out.push(LabelRecord {
                target: LabelRef::Tx(*t),
                label: Some(l.clone()),
                spendable: None,
            });
        }
        let outputs: BTreeSet<OutPoint> = self
            .output_labels
            .keys()
            .chain(self.frozen.iter())
            .copied()
            .collect();
        for o in outputs {
            out.push(LabelRecord {
                target: LabelRef::Output(o),
                label: self.output_labels.get(&o).cloned(),
                spendable: self.frozen.contains(&o).then_some(false),
            });
        }
        out
    }

    /// Apply a checked label file ([`crate::labels::parse_jsonl`]) in one commit: each record
    /// sets its label (an empty one clears it), and an output's `spendable` freezes or unfreezes
    /// it, even a coin the wallet has not seen yet (an import before a rescan finds it).
    ///
    /// A label of an address that is not the wallet's own is an address-book entry, which Send
    /// offers by name: a file from elsewhere could add "Landlord" for another address, or rename
    /// the real one. Those are applied only with `include_contacts`; otherwise they are left
    /// out and listed in [`LabelImport::held_back`], with the label each has now, for the user
    /// to look at before importing them on purpose.
    pub fn import_labels(
        &mut self,
        file: &LabelFile,
        include_contacts: bool,
    ) -> Result<LabelImport> {
        let mut batch = Batch::default();
        let mut report = LabelImport {
            skipped: file.skipped,
            ..LabelImport::default()
        };
        let mut held: BTreeMap<String, Option<String>> = BTreeMap::new();
        for r in &file.records {
            if let LabelRef::Addr(a) = &r.target
                && a.network() != self.network()
            {
                return Err(WalletError::Invalid(format!(
                    "{a} is not a {} address",
                    self.network().name()
                )));
            }
            if let Some(l) = &r.label {
                let label = check_text("label", l)?;
                match &r.target {
                    LabelRef::Addr(a) if !self.is_mine_address(a) => {
                        if !include_contacts {
                            held.insert(a.to_string(), label);
                            continue;
                        }
                        report.contacts += 1;
                    }
                    LabelRef::Addr(_) => report.addresses += 1,
                    LabelRef::Tx(_) => report.transactions += 1,
                    LabelRef::Output(_) => report.outputs += 1,
                }
                self.stage_label(&r.target, label, &mut batch);
            }
            if let (Some(spendable), LabelRef::Output(o)) = (r.spendable, &r.target) {
                self.stage_frozen(*o, !spendable, &mut batch);
                report.frozen += 1;
            }
        }
        report.held_back = held
            .into_iter()
            .filter_map(|(address, label)| {
                let current = self.labels.get(&address).cloned();
                (current != label).then_some(ContactLabel {
                    address,
                    label,
                    current,
                })
            })
            .collect();
        self.store.commit(&batch)?;
        Ok(report)
    }

    /// Frozen coins.
    pub fn frozen(&self) -> &BTreeSet<OutPoint> {
        &self.frozen
    }

    /// Freeze (never choose automatically) or unfreeze coins, persistently. Only an
    /// unspent coin of the wallet can be frozen; any coin can be unfrozen.
    pub fn set_frozen(&mut self, coins: &[OutPoint], frozen: bool) -> Result<()> {
        if frozen {
            let unspent: HashSet<OutPoint> = self.utxos().iter().map(|u| u.outpoint).collect();
            if let Some(o) = coins.iter().find(|o| !unspent.contains(o)) {
                return Err(WalletError::Invalid(format!(
                    "{} is not an unspent coin of this wallet",
                    outpoint_string(o)
                )));
            }
        }
        let mut batch = Batch::default();
        for o in coins {
            self.stage_frozen(*o, frozen, &mut batch);
        }
        self.store.commit(&batch)
    }

    /// When the wallet was created, if known (Unix seconds).
    pub fn created(&self) -> Option<u64> {
        self.created
    }

    /// The self-test address of a recovery card ([WAL-9]): the receive address at index 0,
    /// `m/204'/coin'/0'/0'/0'`. Only a single-key HD wallet has one.
    pub fn self_test_address(&self) -> Option<Address> {
        if self.kind != WalletKind::Hd {
            return None;
        }
        let program = self
            .by_path
            .get(&KeyPath::new(self.network(), KeyChain::Receive, 0))?;
        Address::from_lock(&p2pqh_lock(program), self.network())
    }

    /// A restore test ([WAL-9]): the receive address at index 0 that `words` and `passphrase`
    /// give, and whether it is this wallet's [`Self::self_test_address`]. Nothing is imported or
    /// kept. Refused for a wallet without a self-test address (multisig, watch-only): there is
    /// nothing to compare with, and "no match" would wrongly say the words are not this wallet's.
    pub fn test_restore(&self, words: &str, passphrase: &str) -> Result<(Address, bool)> {
        self.test_restore_mnemonic(&Mnemonic::parse(words)?, passphrase)
    }

    /// [`Self::test_restore`] of recovery words already read (from split recovery words,
    /// [WAL-16]).
    pub fn test_restore_mnemonic(
        &self,
        mnemonic: &Mnemonic,
        passphrase: &str,
    ) -> Result<(Address, bool)> {
        let own = self.self_test_address().ok_or_else(|| {
            WalletError::Invalid(
                "only a single-key wallet with recovery words has a self-test address".into(),
            )
        })?;
        let derived = first_receive_address(mnemonic, passphrase, self.network())?;
        Ok((derived, derived == own))
    }

    // -----------------------------------------------------------------------------------------
    // Secrets
    // -----------------------------------------------------------------------------------------

    fn seed(&mut self) -> Option<Zeroizing<[u8; 64]>> {
        if self
            .unlocked
            .as_ref()
            .and_then(|u| u.until)
            .is_some_and(|t| Instant::now() >= t)
        {
            self.unlocked = None;
            // An encrypted database's contents go with the secrets ([WAL-13]).
            if self.store.is_encrypted() {
                self.reseal();
            }
        }
        self.unlocked.as_ref().map(|u| u.seed.clone())
    }

    /// Decrypt the secrets with `password` and keep them for `timeout` (`None`: until
    /// [`Wallet::lock`]). Extends the key pool, and rescans if the address gap was exceeded.
    /// The unlock is the command line's ([`UnlockOrigin::Cli`]).
    pub fn unlock(&mut self, password: &str, timeout: Option<Duration>) -> Result<()> {
        self.unlock_as(password, timeout, UnlockOrigin::Cli)
    }

    /// [`Wallet::unlock`] made by `origin`, which the wallet keeps with the secrets
    /// ([`Wallet::unlock_origin`]). A failed try leaves an earlier unlock and its origin as they
    /// were.
    pub fn unlock_as(
        &mut self,
        password: &str,
        timeout: Option<Duration>,
        origin: UnlockOrigin,
    ) -> Result<()> {
        if let Some(why) = self.store.refusal() {
            return Err(WalletError::Db(why.to_owned()));
        }
        // A sealed database ([WAL-13]) says whose keys it holds only once open; it was
        // encrypted under the secrets file's password, so that file must exist.
        if !self.store.is_sealed() && !self.holds_secrets() {
            self.check_kind_against_secrets_file()?;
            return Err(WalletError::WatchOnly);
        }
        let secrets = self.read_secrets(password)?;
        self.check_secrets_kind(&secrets)?;
        // Review finding M5: the wallet file, authenticated by the password, says whether the
        // database was encrypted when it was last saved; a plaintext one in its place is someone
        // else's (its addresses could be theirs, handed out while locked).
        if secrets.db_encrypted == Some(true) && !self.store.is_encrypted() {
            tracing::error!(
                "wallet.redb is not encrypted, but this wallet encrypted it: unlock refused"
            );
            return Err(WalletError::Tampered(
                "wallet.redb is not encrypted, but this wallet's file says it was encrypted when \
                 the password last saved it: someone may have put an unencrypted database, with \
                 addresses of theirs, in its place. Do not use addresses it handed out; restore \
                 the wallet from its recovery words into a new wallet directory"
                    .into(),
            ));
        }
        if self.store.is_sealed() {
            if self.store.is_vault() {
                self.unseal_vault(&secrets)?;
            } else {
                #[cfg(feature = "native")]
                self.unseal(password)?;
            }
        }
        let result = self.unlock_with(&secrets, timeout, origin);
        if result.is_err() && self.unlocked.is_none() && self.store.is_encrypted() {
            self.reseal();
        }
        if result.is_ok()
            && (secrets.db_encrypted != Some(self.store.is_encrypted())
                || secrets.kind.as_deref() != Some(self.kind_name()))
        {
            // A file written before these were kept (or before an encryption finished): record
            // them now, with the password at hand. A failure leaves the unlock as it is.
            if let Err(e) = self.save_db_flag(&secrets, password) {
                tracing::warn!(error = %e, "could not record the database's encryption in wallet.ltw");
            }
        }
        result
    }

    /// Write `wallet.ltw` again with `secrets` and the database's encryption flag, under
    /// `password` and the file's own Argon2id parameters.
    fn save_db_flag(&mut self, secrets: &Secrets, password: &str) -> Result<()> {
        let params = file::read_params(&self.home.read_secrets()?)?;
        let mut updated = Secrets::new(
            self.network(),
            &secrets.mnemonic()?,
            &secrets.passphrase,
            secrets.created,
        );
        updated.db_encrypted = Some(self.store.is_encrypted());
        updated.kind = Some(self.kind_name().into());
        updated.db_key.clone_from(&secrets.db_key);
        self.home
            .write_secrets(file::seal(&updated, password, params)?)
    }

    fn unlock_with(
        &mut self,
        secrets: &Secrets,
        timeout: Option<Duration>,
        origin: UnlockOrigin,
    ) -> Result<()> {
        // After an unseal, the kind and slot come from the sealed rows: checked again.
        self.check_secrets_kind(secrets)?;
        self.check_kind_against_secrets_file()?;
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        if secrets.network != self.network().name() {
            return Err(WalletError::WrongNetwork {
                wallet: secrets.network.clone(),
                expected: self.network().name().to_owned(),
            });
        }
        let seed = secrets.mnemonic()?.to_seed(&secrets.passphrase);
        // The secrets must belong to this database (guards against a swapped file). A database
        // without the first key is not this wallet's either (review finding M5).
        let first = KeyPath::new(self.network(), KeyChain::Receive, 0);
        let swapped = if let (Some(setup), Some(slot)) = (self.multisig.as_deref(), self.own_slot) {
            let pk = derive_key(&seed, &multisig_path(self.network(), KeyChain::Receive, 0))
                .public_key();
            setup
                .cosigners
                .get(slot)
                .and_then(|l| l[0].first())
                .is_none_or(|k| *k != pk)
        } else {
            self.by_path.get(&first).is_none_or(|program| {
                *p2pqh_program(&derive_key(&seed, &first).public_key()).as_bytes() != *program
            })
        };
        if swapped {
            return Err(WalletError::File(
                "the secrets file does not match this wallet: the wallet database does not match \
                 its recovery words"
                    .into(),
            ));
        }
        // Every key read from the database, receive addresses handed out while locked included,
        // must be one the seed derives (review finding M5).
        self.verify_against_seed(&seed)?;
        let until =
            match timeout {
                Some(t) => Some(Instant::now().checked_add(t).ok_or_else(|| {
                    WalletError::Invalid("the unlock timeout is too long".into())
                })?),
                None => None,
            };
        // Review finding L1: a failure from here on leaves the unlock as it was before (locked, or
        // the earlier unlock with its deadline), never the new seed in memory.
        let previous = self.unlocked.replace(Unlocked {
            seed,
            until,
            origin,
        });
        let result = (|| {
            let mut batch = Batch::default();
            let grew = self.top_up(&mut batch);
            self.store.commit(&batch)?;
            if grew && self.gap_exceeded {
                tracing::info!("key pool extended past an exceeded gap: rescanning");
                self.rescan()?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.unlocked = previous;
        }
        result
    }

    /// Forget the secrets but keep everything read from the database: the browser vault's
    /// "view" ([WAL-14]), where balances, history and handed-out addresses stay readable and
    /// nothing can be signed, nor the key pool grow, until [`Wallet::unlock`]. [`Wallet::lock`]
    /// also forgets the contents of an encrypted database.
    pub fn lock_keys(&mut self) {
        self.unlocked = None;
    }

    /// Forget the secrets, and with an encrypted database ([WAL-13]) everything read from it.
    pub fn lock(&mut self) {
        self.unlocked = None;
        if self.store.is_encrypted() {
            self.reseal();
        }
    }

    /// Re-encrypt the secrets under a new password (at least [`MIN_PASSWORD_CHARS`]
    /// characters).
    pub fn change_password(&mut self, old: &str, new: &str) -> Result<()> {
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        check_new_password(new)?;
        let mut secrets = self.read_secrets(old)?;
        self.check_secrets_kind(&secrets)?;
        // Saved with the password: the database's encryption and the wallet kind are recorded
        // with it (M5).
        secrets.db_encrypted = Some(self.store.is_encrypted());
        secrets.kind = Some(self.kind_name().into());
        let sealed = file::seal(&secrets, new, self.options.kdf)?;
        // A browser vault's row key is in the file itself: the rows stay as they are.
        #[cfg(feature = "native")]
        if let (false, true, Some(dir)) = (
            self.store.is_vault(),
            self.store.is_encrypted(),
            self.home.dir(),
        ) {
            // The database key follows the password ([WAL-13]).
            let dir = dir.to_owned();
            let path = dir.join(SECRETS_FILE);
            self.rekey_db(old, new, || home::write_private(&path, &sealed))?;
            home::remove_stale_temporaries(&dir, None);
            return Ok(());
        }
        self.home.write_secrets(sealed)?;
        // A copy under the old password must not outlive the change.
        #[cfg(feature = "native")]
        if let Some(dir) = self.home.dir() {
            home::remove_stale_temporaries(dir, None);
        }
        Ok(())
    }

    /// The mnemonic and passphrase, for backup (needs the password even when unlocked). Both are
    /// wiped from memory when dropped.
    pub fn reveal_mnemonic(&self, password: &str) -> Result<(Mnemonic, Zeroizing<String>)> {
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        let secrets = self.read_secrets(password)?;
        Ok((
            secrets.mnemonic()?,
            Zeroizing::new(secrets.passphrase.clone()),
        ))
    }

    /// Whether reading the secrets file enforces [`KdfParams::FLOOR`]: on every network but
    /// regtest (main and the public test network), unless `allow_weak_kdf`.
    pub fn enforces_kdf_floor(&self) -> bool {
        self.network() != Network::Regtest && !self.options.allow_weak_kdf
    }

    /// Decrypt the secrets file, refusing weak parameters where the floor applies ([WAL-3]).
    fn read_secrets(&self, password: &str) -> Result<Secrets> {
        file::open_checked(
            &self.home.read_secrets()?,
            password,
            self.enforces_kdf_floor(),
        )
    }

    // -----------------------------------------------------------------------------------------
    // Keys and addresses
    // -----------------------------------------------------------------------------------------

    fn account(&self) -> u32 {
        if self.kind == WalletKind::Multisig {
            MULTISIG_ACCOUNT
        } else {
            0
        }
    }

    fn pool_end(&self, chain: KeyChain) -> u32 {
        self.by_path
            .keys()
            .filter(|p| p.chain == chain && p.account == self.account())
            .map(|p| p.index + 1)
            .max()
            .unwrap_or(0)
    }

    /// Stage in `batch` every address of a multisig setup the wallet does not watch yet (all of
    /// them are watched, see [`Wallet::top_up`]: a later batch adds some, and a wallet of 0.1.1
    /// watched only a window of them). A block may already pay one, handed out by a device that
    /// watched it earlier: the wallet then scans from its birth height, again if it had scanned
    /// blocks before, and hands out no address until that is done ([`Wallet::rescanning`]).
    fn stage_whole_setup(&mut self, batch: &mut Batch) {
        if self.multisig.is_none() || !self.top_up(batch) {
            return;
        }
        if !self.blocks.is_empty() {
            self.stage_rollback(None, batch);
        }
        Self::stage_rescanning(batch);
        self.rescanning = true;
        self.gap_exceeded = false;
        tracing::info!("the shared wallet watches more addresses: scanning from its birth height");
    }

    /// Derive keys until each chain has the address window ([`Wallet::gap_window`]: the
    /// lookahead, or a larger window a rescan asked for) beyond the next and the highest used
    /// index. Returns true if any key was added. Needs the wallet unlocked, but for a multisig
    /// wallet, which watches every address its setup holds: any cosigner's device hands out any of
    /// them, however many it handed out before, and each device must see the payment and sign for it.
    fn top_up(&mut self, batch: &mut Batch) -> bool {
        let window = self.gap_window();
        if let Some(setup) = self.multisig.clone() {
            // Every cosigner's keys are in the setup: no secret is needed.
            let mut grew = false;
            for chain in KeyChain::ALL {
                let want = setup.available(chain);
                let mut end = self.pool_end(chain);
                while end < want {
                    let Some(policy) = setup.policy(chain, end) else {
                        break;
                    };
                    let program = *policy.program().as_bytes();
                    let entry = KeyEntry {
                        path: Some(self.path(chain, end)),
                        public_key: None,
                    };
                    self.insert_key(program, entry.clone());
                    batch.keys.push((program, entry));
                    end += 1;
                    grew = true;
                }
            }
            return grew;
        }
        let Some(seed) = self.seed() else {
            return false;
        };
        self.vaults_on_unlock(&seed, batch);
        let mut grew = false;
        for chain in KeyChain::ALL {
            let c = self.cursors.get(chain);
            let floor = c.next.max(c.used.map_or(0, |u| u + 1));
            let want = floor.saturating_add(window);
            let mut end = self.pool_end(chain);
            while end < want {
                let path = KeyPath::new(self.network(), chain, end);
                let pk = derive_key(&seed, &path).public_key();
                let program = *p2pqh_program(&pk).as_bytes();
                let entry = KeyEntry {
                    path: Some(path),
                    public_key: Some(pk),
                };
                // Derived here from the seed: nothing to check.
                self.verified.insert(program);
                self.insert_key(program, entry.clone());
                batch.keys.push((program, entry));
                end += 1;
                grew = true;
            }
        }
        if self.kind == WalletKind::Hd && self.top_up_savings(&seed, batch) {
            grew = true;
        }
        grew
    }

    /// Hand out the next unused address on `chain`: never one with history (any transaction the
    /// wallet knows of paying it), and in a restored wallet none until its first scan is done,
    /// then none from before the restore ([WAL-8]).
    pub fn new_address(&mut self, chain: KeyChain) -> Result<Address> {
        self.check_not_scanning()?;
        let mut index = self.cursors.get(chain).next;
        if chain == KeyChain::Receive {
            index = index.max(self.pre_restore_receive_end().unwrap_or(0));
        }
        let mut batch = Batch::default();
        let (path, program) = loop {
            let path = self.path(chain, index);
            if !self.by_path.contains_key(&path) {
                self.top_up(&mut batch);
            }
            let program = *self
                .by_path
                .get(&path)
                .ok_or_else(|| self.no_addresses_left())?;
            // Used, whatever the records say about handing it out: skip it.
            if !self.has_history(&self.lock_for(&program)) {
                break (path, program);
            }
            index = index.saturating_add(1);
            self.cursors.get_mut(chain).next = index;
        };
        // Unlocked, it is checked against the seed before it is handed out (M5); locked, at
        // the next unlock.
        self.check_own_lock(&self.lock_for(&program))?;
        self.cursors.get_mut(chain).next = path.index + 1;
        self.next_meta(&mut batch);
        self.top_up(&mut batch);
        self.store.commit(&batch)?;
        Address::from_lock(&self.lock_for(&program), self.network())
            .ok_or_else(|| WalletError::Invalid("address".into()))
    }

    /// Public keys for a watch-only copy of this wallet (review finding R-15): on each chain, from
    /// index 0 to `count` beyond the highest index used or handed out. Keys not derived yet are
    /// derived for the export (not kept), which needs the wallet unlocked. ML-DSA has no public
    /// derivation (ADR 0008), so a watch-only wallet can only use keys it was given: export
    /// enough, and export again before they run out.
    pub fn export_watch_keys_ahead(&mut self, count: u32) -> Result<Vec<WatchKey>> {
        let mut out = Vec::new();
        for chain in KeyChain::ALL {
            let c = self.cursors.get(chain);
            let end = c
                .next
                .max(c.used.map_or(0, |u| u + 1))
                .saturating_add(count);
            out.extend(self.watch_keys(chain, 0, end, 0)?);
        }
        Ok(out)
    }

    /// Public keys `start..start + count` on each chain, for adding to a watch-only wallet that
    /// already has the keys below `start` ([`Wallet::import_watch_keys`]). An offline signer does
    /// not know how many addresses the watch-only side has handed out: the watch-only wallet's
    /// `keypool` says where to start.
    pub fn export_watch_keys_range(&mut self, start: u32, count: u32) -> Result<Vec<WatchKey>> {
        let end = start.saturating_add(count);
        let mut out = self.watch_keys(KeyChain::Receive, start, end, 0)?;
        out.extend(self.watch_keys(KeyChain::Change, start, end, 0)?);
        Ok(out)
    }

    /// This wallet's multisig keys ([WAL-7]) `start..start + count` on each chain, for the
    /// cosigners' multisig wallets: account 1, apart from its single-key addresses. Needs the
    /// wallet unlocked. An HD wallet exports them, and so does a cosigner's multisig wallet (its
    /// own words, for a later batch); a coordinator, which holds no words, cannot.
    pub fn export_multisig_keys(&mut self, start: u32, count: u32) -> Result<Vec<WatchKey>> {
        if self.kind == WalletKind::Multisig && self.holds_secrets() {
            let seed = self.seed().ok_or(WalletError::Locked)?;
            return Ok(crate::multisig::multisig_keys(
                &seed,
                self.network(),
                start,
                count,
            ));
        }
        let end = start.saturating_add(count);
        let mut out = self.watch_keys(KeyChain::Receive, start, end, MULTISIG_ACCOUNT)?;
        out.extend(self.watch_keys(KeyChain::Change, start, end, MULTISIG_ACCOUNT)?);
        Ok(out)
    }

    fn watch_keys(
        &mut self,
        chain: KeyChain,
        start: u32,
        end: u32,
        account: u32,
    ) -> Result<Vec<WatchKey>> {
        if self.kind != WalletKind::Hd {
            return Err(WalletError::Invalid(
                "only an HD wallet exports keys: export them from the signing wallet".into(),
            ));
        }
        let mut seed = None;
        let mut out = Vec::new();
        let mut checked = Vec::new();
        for index in start..end {
            let path = KeyPath {
                account,
                ..KeyPath::new(self.network(), chain, index)
            };
            // A key read from wallet.redb is handed out only once it was checked against the
            // seed (review finding M5): the database is written without the password, so an
            // unchecked key could be someone else's, and a watch-only copy would then hand out
            // their addresses. A successful unlock checks every key; until then, the seed is
            // needed here.
            let known = self.by_path.get(&path).and_then(|prog| {
                let pk = self.keys.get(prog)?.public_key.clone()?;
                Some((*prog, pk))
            });
            let public_key = match known {
                Some((prog, pk)) if self.verified.contains(&prog) => pk,
                known => {
                    if seed.is_none() {
                        seed = Some(self.seed().ok_or(WalletError::Locked)?);
                    }
                    let s = seed.as_ref().ok_or(WalletError::Locked)?;
                    let derived = derive_key(s, &path).public_key();
                    if let Some((prog, pk)) = known {
                        if pk != derived || p2pqh_program(&derived).as_bytes() != &prog {
                            let shown = Address::from_lock(&self.lock_for(&prog), self.network())
                                .map_or_else(|| hex::encode(prog), |a| a.to_string());
                            tracing::error!(address = %shown, %path, "a key in wallet.redb is not derived from this wallet's recovery words: export refused");
                            return Err(WalletError::Tampered(format!(
                                "the wallet database does not match this wallet's recovery \
                                 words: the key at {path} ({shown}) is not derived from them. \
                                 Someone may have altered wallet.redb: nothing was exported. \
                                 Restore the wallet from its recovery words into a new wallet \
                                 directory"
                            )));
                        }
                        checked.push(prog);
                    }
                    derived
                }
            };
            out.push(WatchKey {
                path: Some(path),
                public_key,
            });
        }
        self.verified.extend(checked);
        Ok(out)
    }

    /// Add keys from a later, larger export to this watch-only wallet (review finding R-15).
    /// Keys it already has are skipped. Returns how many were added.
    pub fn import_watch_keys(&mut self, keys: &[WatchKey]) -> Result<usize> {
        if self.kind != WalletKind::WatchOnly {
            return Err(WalletError::Invalid(
                "only a watch-only wallet takes watch keys".into(),
            ));
        }
        let mut batch = Batch::default();
        for k in keys {
            check_watch_key_network(k, self.network())?;
            let program = *p2pqh_program(&k.public_key).as_bytes();
            if self.keys.contains_key(&program) {
                continue;
            }
            let entry = KeyEntry {
                path: k.path,
                public_key: Some(k.public_key.clone()),
            };
            self.insert_key(program, entry.clone());
            batch.keys.push((program, entry));
        }
        let added = batch.keys.len();
        self.store.commit(&batch)?;
        Ok(added)
    }

    /// Unused keys left on each chain (receive, change): derived (or, watch-only, imported) keys
    /// past the highest index used or handed out.
    pub fn keys_left(&self) -> [u32; 2] {
        KeyChain::ALL.map(|chain| {
            let c = self.cursors.get(chain);
            self.pool_end(chain)
                .saturating_sub(c.next.max(c.used.map_or(0, |u| u + 1)))
        })
    }

    /// Public keys for a watch-only copy of this wallet: every derived key, by path.
    pub fn export_watch_keys(&self) -> Vec<WatchKey> {
        self.by_path
            .iter()
            .filter_map(|(path, program)| {
                let pk = self.keys.get(program)?.public_key.clone()?;
                Some(WatchKey {
                    path: Some(*path),
                    public_key: pk,
                })
            })
            .collect()
    }

    /// Every key of the pool is used: what a shared wallet needs then is every cosigner's next keys.
    fn no_addresses_left(&self) -> WalletError {
        if self.kind == WalletKind::Multisig {
            WalletError::reasoned(
                "shared_keys_used_up",
                "every address of this shared wallet is used: add every cosigner's next keys \
                 (exportmultisigkeys, then importmultisigkeys)",
            )
        } else {
            WalletError::KeyPoolEmpty
        }
    }

    /// The address change goes to ([WAL-5]): the first change index after the highest used one,
    /// so a transaction that is never broadcast cannot push later change beyond the gap.
    fn change_address(&mut self) -> Result<Address> {
        let index = self.cursors.change.used.map_or(0, |u| u.saturating_add(1));
        let path = self.path(KeyChain::Change, index);
        let mut batch = Batch::default();
        if !self.by_path.contains_key(&path) {
            self.top_up(&mut batch);
        }
        let program = *self
            .by_path
            .get(&path)
            .ok_or_else(|| self.no_addresses_left())?;
        // The change of the payment being built: checked against the seed when unlocked (M5);
        // a locked wallet's PSLT is checked when it is signed ([`Self::review_pslt`]).
        self.check_own_lock(&self.lock_for(&program))?;
        if index >= self.cursors.change.next {
            self.cursors.change.next = index.saturating_add(1);
            self.next_meta(&mut batch);
        }
        self.store.commit(&batch)?;
        Address::from_lock(&self.lock_for(&program), self.network())
            .ok_or_else(|| WalletError::Invalid("address".into()))
    }

    /// The receive address to show ([WAL-5]): the newest one handed out if nothing has paid it
    /// yet, otherwise a new one. Showing it again does not use up addresses. Invoice addresses
    /// ([WAL-8]) are skipped: each belongs to its invoice alone.
    pub fn receive_address(&mut self) -> Result<Address> {
        self.check_not_scanning()?;
        // A restored wallet never shows an address from before the restore again.
        let first = self.pre_restore_receive_end().unwrap_or(0);
        let newest = (first..self.cursors.receive.next).rev().find_map(|index| {
            let program = self.by_path.get(&self.path(KeyChain::Receive, index))?;
            let a = Address::from_lock(&self.lock_for(program), self.network())?;
            (!self.is_invoice_address(&a)).then_some(a)
        });
        if let Some(a) = newest {
            let lock = a.lock();
            let paid = self
                .txs
                .values()
                .any(|r| r.tx.outputs.iter().any(|o| o.lock == lock));
            if !paid {
                self.check_own_lock(&lock)?;
                return Ok(a);
            }
        }
        self.new_address(KeyChain::Receive)
    }

    fn is_invoice_address(&self, a: &Address) -> bool {
        self.invoices.values().any(|i| i.address == *a)
    }

    // -----------------------------------------------------------------------------------------
    // Payment requests ([WAL-8])
    // -----------------------------------------------------------------------------------------

    /// Create an invoice for `amount` on a fresh receive address that no other invoice, and no
    /// later `receive_address`, uses. It waits `expires_in` seconds (default one day, at most a
    /// year) from `now`. A label also becomes the address's label. Refused for a multisig wallet
    /// (`invoice_shared_wallet`): each of its devices counts the addresses it hands out itself, so
    /// no device can keep an address for one invoice alone.
    pub fn create_invoice(
        &mut self,
        amount: Amount,
        label: Option<&str>,
        message: Option<&str>,
        expires_in: Option<u64>,
        now: u64,
    ) -> Result<Invoice> {
        self.create_invoice_for(amount, label, message, expires_in, None, now)
    }

    /// [`Wallet::create_invoice`] for a program that must find its own invoices again: `maker`
    /// names it ([`Invoice::maker`]).
    pub fn create_invoice_for(
        &mut self,
        amount: Amount,
        label: Option<&str>,
        message: Option<&str>,
        expires_in: Option<u64>,
        maker: Option<&str>,
        now: u64,
    ) -> Result<Invoice> {
        if self.kind == WalletKind::Multisig {
            return Err(WalletError::reasoned(
                "invoice_shared_wallet",
                "a shared (multisig) wallet makes no invoices: every device of it hands out the \
                 same addresses, so an address cannot belong to one invoice alone",
            ));
        }
        if amount.units() < DUST_LIMIT || !amount.is_valid_money() {
            return Err(WalletError::reasoned(
                "invoice_amount_out_of_range",
                format!(
                    "an invoice asks for at least {DUST_LIMIT} units (the dust limit) and at most 21,000,000 LTR"
                ),
            )
            .with_arg("dust", DUST_LIMIT));
        }
        let expires_in = expires_in.unwrap_or(DEFAULT_INVOICE_EXPIRY);
        if !(1..=MAX_INVOICE_EXPIRY).contains(&expires_in) {
            return Err(WalletError::Invalid(format!(
                "expires_in must be 1..={MAX_INVOICE_EXPIRY} seconds"
            )));
        }
        let label = check_text("label", label.unwrap_or_default())?;
        let message = check_text("message", message.unwrap_or_default())?;
        // Its link must be one the parsers read: checked before an address is handed out, with
        // a stand-in address of the same length (every address of this wallet has one).
        let stand_in = Address::from_lock(&self.lock_for(&[0; 32]), self.network())
            .ok_or_else(|| WalletError::Invalid("address".into()))?;
        check_uri_len(&PaymentUri {
            address: stand_in,
            amount: Some(amount),
            label: label.clone(),
            message: message.clone(),
        })?;
        let address = self.new_address(KeyChain::Receive)?;
        let id = self
            .invoices
            .last_key_value()
            .map_or(1, |(id, _)| id.saturating_add(1));
        let invoice = Invoice {
            id,
            address,
            amount,
            label,
            message,
            created: now,
            expires: now.saturating_add(expires_in),
            maker: maker.map(str::to_owned),
        };
        let mut batch = Batch::default();
        batch
            .meta
            .push((format!("{INVOICE_META}{id}"), invoice.to_bytes()));
        if let Some(l) = &invoice.label {
            let key = address.to_string();
            self.labels.insert(key.clone(), l.clone());
            batch.labels.push((key, Some(l.clone())));
        }
        self.store.commit(&batch)?;
        self.invoices.insert(id, invoice.clone());
        Ok(invoice)
    }

    /// Every invoice, by id.
    pub fn invoices(&self) -> &BTreeMap<u64, Invoice> {
        &self.invoices
    }

    /// The wallet transactions paying `invoice`'s address that are confirmed or pending
    /// (dropped ones never count).
    pub fn invoice_payments(&self, invoice: &Invoice) -> Vec<InvoicePayment> {
        let lock = invoice.address.lock();
        let tip = self.synced_height().unwrap_or(0);
        let mut out: Vec<InvoicePayment> = self
            .txs
            .values()
            .filter(|r| Self::is_active(r))
            .filter_map(|r| {
                let value = Amount::checked_sum(
                    r.tx.outputs
                        .iter()
                        .filter(|o| o.lock == lock)
                        .map(|o| o.value),
                )
                .unwrap_or(Amount::MAX_MONEY);
                (value > Amount::ZERO).then(|| InvoicePayment {
                    txid: r.tx.txid(),
                    value,
                    confirmations: match r.status {
                        TxStatus::Confirmed { height, .. } => confirmations(tip, height),
                        _ => 0,
                    },
                    seen: r.time,
                })
            })
            .collect();
        out.sort_by_key(|p| (p.seen, p.txid));
        out
    }

    /// Every invoice, by id, with its status at `now`: the same as [`Wallet::invoice_status`]
    /// for each, but in one pass over the wallet's transactions rather than one per invoice, so
    /// the cost grows with invoices plus transaction outputs, not their product.
    pub fn invoice_statuses(&self, now: u64) -> Vec<(Invoice, InvoiceStatus)> {
        let tip = self.synced_height().unwrap_or(0);
        let locks: HashMap<OutputLock, Vec<u64>> =
            self.invoices.values().fold(HashMap::new(), |mut m, i| {
                m.entry(i.address.lock()).or_default().push(i.id);
                m
            });
        let mut paid: HashMap<u64, Vec<InvoicePayment>> = HashMap::new();
        for (txid, r) in self.txs.iter().filter(|(_, r)| Self::is_active(r)) {
            let mut to: Vec<(&OutputLock, Amount)> = Vec::new();
            for o in &r.tx.outputs {
                let Some((lock, _)) = locks.get_key_value(&o.lock) else {
                    continue;
                };
                match to.iter_mut().find(|(l, _)| *l == lock) {
                    Some((_, v)) => *v = v.checked_add(o.value).unwrap_or(Amount::MAX_MONEY),
                    None => to.push((lock, o.value)),
                }
            }
            for (lock, value) in to.into_iter().filter(|(_, v)| *v > Amount::ZERO) {
                let payment = InvoicePayment {
                    txid: *txid,
                    value,
                    confirmations: match r.status {
                        TxStatus::Confirmed { height, .. } => confirmations(tip, height),
                        _ => 0,
                    },
                    seen: r.time,
                };
                for id in locks.get(lock).into_iter().flatten() {
                    paid.entry(*id).or_default().push(payment);
                }
            }
        }
        self.invoices
            .values()
            .map(|invoice| {
                let mut payments = paid.remove(&invoice.id).unwrap_or_default();
                payments.sort_by_key(|p| (p.seen, p.txid));
                let status = invoice_status(invoice, &payments, now);
                (invoice.clone(), status)
            })
            .collect()
    }

    /// An invoice and its status at `now`, recomputed from the wallet's transactions.
    pub fn invoice_status(&self, id: u64, now: u64) -> Option<(Invoice, InvoiceStatus)> {
        let invoice = self.invoices.get(&id)?;
        let status = invoice_status(invoice, &self.invoice_payments(invoice), now);
        Some((invoice.clone(), status))
    }

    /// The receive addresses handed out so far, oldest first, with what each has been paid by
    /// transactions that are not dropped.
    pub fn receive_addresses(&self) -> Vec<ReceiveAddress> {
        let mut paid: HashMap<[u8; 32], (Amount, u32)> = HashMap::new();
        for r in self.txs.values().filter(|r| r.status != TxStatus::Dropped) {
            let mut counted = HashSet::new();
            for o in &r.tx.outputs {
                if let Some(p) = program_of(&o.lock) {
                    let e = paid.entry(*p).or_insert((Amount::ZERO, 0));
                    e.0 = e.0.checked_add(o.value).unwrap_or(Amount::MAX_MONEY);
                    if counted.insert(*p) {
                        e.1 = e.1.saturating_add(1);
                    }
                }
            }
        }
        (0..self.cursors.receive.next)
            .filter_map(|index| {
                let program = self.by_path.get(&self.path(KeyChain::Receive, index))?;
                let (received, tx_count) = paid.get(program).copied().unwrap_or_default();
                Some(ReceiveAddress {
                    index,
                    address: Address::from_lock(&self.lock_for(program), self.network())?,
                    received,
                    tx_count,
                })
            })
            .collect()
    }

    /// Whether `address` pays one of the wallet's keys.
    pub fn is_mine_address(&self, address: &Address) -> bool {
        self.is_mine(&address.lock())
    }

    /// True if the wallet holds the key of `lock`.
    pub fn is_mine(&self, lock: &OutputLock) -> bool {
        self.entry_of(lock).is_some() || self.savings_of(lock).is_some()
    }

    /// The key entry paying `lock`: P2PQH in a single-key wallet, P2PQMS in a multisig one.
    fn entry_of(&self, lock: &OutputLock) -> Option<&KeyEntry> {
        let multisig = self.kind == WalletKind::Multisig;
        match lock.kind() {
            LockKind::P2pqh(p) if !multisig => self.keys.get(p),
            LockKind::P2pqms(p) if multisig => self.keys.get(p),
            _ => None,
        }
    }

    fn path_of(&self, lock: &OutputLock) -> Option<KeyPath> {
        self.entry_of(lock).and_then(|e| e.path)
    }

    /// Where an output paying `lock` goes, judged by the wallet's own keys alone (single-key,
    /// multisig or savings): change when its key is on the change chain.
    fn destination_of(&self, lock: &OutputLock) -> Destination {
        let chain = match self.savings_of(lock) {
            Some(k) => Some(k.path.chain),
            None => match self.entry_of(lock) {
                Some(e) => e.path.map(|p| p.chain),
                None => return Destination::External,
            },
        };
        if chain == Some(KeyChain::Change) {
            Destination::OwnChange
        } else {
            Destination::OwnReceive
        }
    }

    /// A signed input's witness spending `u`, for sizing.
    fn witness_for(&self, u: &Utxo) -> Witness {
        match u.savings {
            Some(p) => crate::savings::witness_template(p.kind),
            None => self.input_witness_template(),
        }
    }

    /// Record which key indexes `tx` pays; keep the gap ([WAL-5]).
    fn note_used(&mut self, tx: &Transaction) {
        for out in &tx.outputs {
            if let Some(path) = self.savings_of(&out.lock).map(|k| k.path) {
                self.note_savings_used(path);
                continue;
            }
            let Some(path) = self.path_of(&out.lock) else {
                continue;
            };
            let c = self.cursors.get_mut(path.chain);
            let beyond_handed_out = path.index >= c.next;
            if c.used.is_none_or(|u| path.index > u) {
                c.used = Some(path.index);
            }
            if path.index >= c.next {
                c.next = path.index + 1;
            }
            let needed = self.gap_needed(beyond_handed_out);
            // A multisig wallet watches every address there is: none can lie past them.
            if self.kind != WalletKind::Multisig
                && self.pool_end(path.chain) < path.index.saturating_add(1).saturating_add(needed)
            {
                self.gap_exceeded = true;
            }
        }
    }

    fn mark_used(&mut self, tx: &Transaction, batch: &mut Batch) {
        let before = self.cursors;
        let savings_before = self.savings_cursors.clone();
        self.note_used(tx);
        if self.top_up(batch) {
            // Unlocked: the pool kept up, so nothing could have been missed.
            self.gap_exceeded = false;
        }
        if self.cursors != before {
            self.next_meta(batch);
        }
        if self.savings_cursors != savings_before {
            self.savings_next_meta(batch);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Following the chain
    // -----------------------------------------------------------------------------------------

    fn spends_mine(&self, tx: &Transaction) -> bool {
        !tx.is_coinbase()
            && tx.inputs.iter().any(|i| {
                self.txs
                    .get(&i.prevout.txid)
                    .and_then(|r| r.tx.outputs.get(i.prevout.vout as usize))
                    .is_some_and(|o| self.is_mine(&o.lock))
            })
    }

    /// True if `tx` pays or spends the wallet.
    pub fn is_relevant(&self, tx: &Transaction) -> bool {
        tx.outputs.iter().any(|o| self.is_mine(&o.lock))
            || self.spends_mine(tx)
            || self.touches_vault(tx)
    }

    /// Mark unconfirmed transactions that spend any input of `tx` (other than `tx`) as dropped.
    fn drop_conflicts(&mut self, tx: &Transaction, batch: &mut Batch) {
        if tx.is_coinbase() {
            return;
        }
        let txid = tx.txid();
        let spent: HashSet<OutPoint> = tx.inputs.iter().map(|i| i.prevout).collect();
        let losers: Vec<Txid> = self
            .txs
            .iter()
            .filter(|(id, r)| {
                **id != txid
                    && !matches!(r.status, TxStatus::Confirmed { .. })
                    && r.tx.inputs.iter().any(|i| spent.contains(&i.prevout))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in losers {
            if let Some(r) = self.txs.get_mut(&id) {
                r.status = TxStatus::Dropped;
                batch.txs.push(r.clone());
            }
        }
    }

    /// Apply the active-chain block at `height`. It must extend the wallet's synced chain.
    /// Returns how many wallet transactions it contained.
    pub fn apply_block(&mut self, height: u32, hash: BlockHash, block: &Block) -> Result<usize> {
        if height != self.next_sync_height() {
            return Err(WalletError::Invalid(format!(
                "expected block {}, got {height}",
                self.next_sync_height()
            )));
        }
        if let Some(prev) = height.checked_sub(1).and_then(|h| self.block_hash(h))
            && block.header.prev_hash != prev
        {
            return Err(WalletError::Invalid(format!(
                "block {hash} does not extend the synced chain"
            )));
        }
        let mut batch = Batch::default();
        let mut found = 0;
        for (pos, tx) in block.txs.iter().enumerate() {
            let txid = tx.txid();
            let known = self.txs.get(&txid).map(|r| r.time);
            // A vault's memo in a transaction of this wallet ([WAL-15]): learned before its
            // outputs are looked at, so the vault's coin is found in the same pass.
            if self.spends_mine(tx) {
                self.learn_vault_memos(tx, Some(height), &mut batch);
            }
            if known.is_none() && !self.is_relevant(tx) {
                continue;
            }
            self.drop_conflicts(tx, &mut batch);
            let rec = TxRecord {
                tx: tx.clone(),
                status: TxStatus::Confirmed {
                    height,
                    pos: u32::try_from(pos).unwrap_or(u32::MAX),
                },
                time: known.unwrap_or(block.header.time),
            };
            self.txs.insert(txid, rec.clone());
            batch.txs.push(rec);
            self.mark_used(tx, &mut batch);
            self.mempool_seen.remove(&txid);
            if self.touches_vault(tx) {
                self.look_again();
            }
            found += 1;
        }
        self.blocks.insert(height, hash);
        batch.blocks.push((height, hash));
        self.store.commit(&batch)?;
        Ok(found)
    }

    /// Undo every block above `keep` (`None`: all). Their transactions become pending; the next
    /// mempool check marks those the node no longer has as dropped (after a reorganisation,
    /// [`Wallet::reorg_to`], own payments are offered again first).
    pub fn rollback_to(&mut self, keep: Option<u32>) -> Result<usize> {
        let mut batch = Batch::default();
        let (removed, _) = self.stage_rollback(keep, &mut batch);
        self.store.commit(&batch)?;
        Ok(removed)
    }

    /// Undo every block above `keep` in memory and in `batch`. Returns how many blocks went, and
    /// the wallet transactions they confirmed with their heights (now pending), by height.
    fn stage_rollback(
        &mut self,
        keep: Option<u32>,
        batch: &mut Batch,
    ) -> (usize, Vec<(Txid, u32)>) {
        let from = keep.map_or(0, |h| h.saturating_add(1));
        self.clamp_vault_scan(from, batch);
        let removed = self.blocks.split_off(&from).len();
        batch.blocks_from = Some(from);
        let mut affected = Vec::new();
        for r in self.txs.values_mut() {
            if let TxStatus::Confirmed { height, pos } = r.status
                && height >= from
            {
                affected.push((height, pos, r.tx.txid()));
                r.status = TxStatus::Pending;
                batch.txs.push(r.clone());
            }
        }
        affected.sort_unstable();
        let txids: Vec<Txid> = affected.iter().map(|(_, _, t)| *t).collect();
        self.forget_reread(&txids, batch);
        (
            removed,
            affected.into_iter().map(|(h, _, t)| (t, h)).collect(),
        )
    }

    /// Forget all synced blocks so the chain is scanned again from the birth height, with the
    /// address window kept (see [`Wallet::rescan_with_gap`] to widen it). Until the scan reaches
    /// the node's tip the wallet hands out no address ([`Wallet::rescanning`]).
    pub fn rescan(&mut self) -> Result<()> {
        let mut batch = Batch::default();
        self.begin_rescan(None, &mut batch);
        self.store.commit(&batch)?;
        self.rescanning = true;
        self.gap_exceeded = false;
        Ok(())
    }

    /// Mempool transactions the wallet has not looked at yet.
    pub fn unseen_mempool(&self, present: &HashSet<Txid>) -> Vec<Txid> {
        present
            .iter()
            .filter(|t| !self.txs.contains_key(t) && !self.mempool_seen.contains(t))
            .copied()
            .collect()
    }

    /// Say that the node is about to be asked for its mempool, and get the read's number for
    /// [`Wallet::update_mempool`]. The wallet is not held while the node answers, so a payment
    /// can be recorded and broadcast meanwhile: the answer does not show it, and must not be
    /// taken as proof that the node dropped it.
    pub fn begin_mempool_read(&mut self) -> MempoolRead {
        self.mempool_reads += 1;
        MempoolRead(self.mempool_reads)
    }

    /// Say that this wallet's own broadcast of `txid` has ended, whether the node took the
    /// transaction or refused it: a mempool read begun from now on shows whether the node has it.
    /// For a payment recorded before it is sent ([`Wallet::record_sent_for_request`]) and for a
    /// transaction sent again; [`Wallet::record_sent`] says it by itself.
    pub fn broadcast_ended(&mut self, txid: &Txid) {
        self.own_broadcasts.insert(*txid, Some(self.mempool_reads));
    }

    /// Update unconfirmed state from the node's mempool as read `read` found it: `present` is
    /// every txid in it, `fetched` the transactions from [`Wallet::unseen_mempool`].
    ///
    /// A pending transaction the node does not have becomes dropped, except one this wallet
    /// broadcast itself whose broadcast had not ended when the read began (a later read decides
    /// about it), and one a reorganisation took out of a block that is to be offered again
    /// ([`Wallet::take_payments_to_offer_again`]). An answer older than one already used is not
    /// used.
    pub fn update_mempool(
        &mut self,
        read: MempoolRead,
        present: &HashSet<Txid>,
        fetched: Vec<Transaction>,
    ) -> Result<()> {
        let read = read.0;
        if read <= self.mempool_applied {
            return Ok(());
        }
        self.mempool_applied = read;
        let mut batch = Batch::default();
        self.forget_waiting(present, &mut batch);
        let mut pending = fetched;
        // Repeat so a child is recognised after its parent was added.
        loop {
            let before = pending.len();
            let mut rest = Vec::new();
            for tx in pending {
                let txid = tx.txid();
                if self.txs.contains_key(&txid) {
                    continue;
                }
                if self.spends_mine(&tx) {
                    self.learn_vault_memos(&tx, None, &mut batch);
                }
                if self.is_relevant(&tx) {
                    let rec = TxRecord {
                        tx: tx.clone(),
                        status: TxStatus::Pending,
                        time: now(),
                    };
                    self.txs.insert(txid, rec.clone());
                    batch.txs.push(rec);
                    self.mark_used(&tx, &mut batch);
                } else {
                    rest.push(tx);
                }
            }
            pending = rest;
            if pending.len() == before || pending.is_empty() {
                break;
            }
        }
        // Pending and not there, unless it was asked for before this wallet's own broadcast of the
        // payment ended: no proof.
        let missing: HashSet<Txid> = self
            .txs
            .iter()
            .filter(|(txid, r)| {
                r.status == TxStatus::Pending
                    && !present.contains(txid)
                    && !sent_since(&self.own_broadcasts, txid, read)
            })
            .map(|(txid, _)| *txid)
            .collect();
        let kept = self.keep_to_offer_again(&missing);
        for (txid, r) in &mut self.txs {
            let new = match r.status {
                TxStatus::Pending if missing.contains(txid) && !kept.contains(txid) => {
                    TxStatus::Dropped
                }
                TxStatus::Dropped if present.contains(txid) => TxStatus::Pending,
                other => other,
            };
            if new != r.status {
                r.status = new;
                batch.txs.push(r.clone());
            }
        }
        // What this read could decide is decided: later reads need no note of those payments.
        self.own_broadcasts
            .retain(|_, ended| ended.is_none_or(|by| by >= read));
        self.mempool_seen = present
            .iter()
            .filter(|t| !self.txs.contains_key(t))
            .copied()
            .collect();
        self.store.commit(&batch)
    }

    /// Record a transaction the wallet just broadcast.
    pub fn record_sent(&mut self, tx: &Transaction) -> Result<()> {
        let txid = tx.txid();
        self.broadcast_ended(&txid);
        if self.txs.contains_key(&txid) {
            return Ok(());
        }
        let mut batch = Batch::default();
        self.drop_conflicts(tx, &mut batch);
        let rec = TxRecord {
            tx: tx.clone(),
            status: TxStatus::Pending,
            time: now(),
        };
        self.addr_sync.own.insert(txid, rec.time);
        self.txs.insert(txid, rec.clone());
        batch.txs.push(rec);
        self.mark_used(tx, &mut batch);
        self.store.commit(&batch)
    }

    /// The payment sent under request id `id`, if any ([`Wallet::record_sent_for_request`]).
    pub fn sent_request(&self, id: &str) -> Option<SentRequest> {
        self.requests.get(id).copied()
    }

    /// [`Wallet::record_sent`] for a payment made under the caller's request id `id`: the
    /// transaction and `request` are written in one commit, before the transaction is broadcast,
    /// so a repeat of the request (after a timeout, a restart or a rescan) finds it and sends
    /// nothing new (finding X-1). Refused if `id` was already used. The caller broadcasts it next
    /// and then calls [`Wallet::broadcast_ended`], whatever the node answered.
    pub fn record_sent_for_request(
        &mut self,
        tx: &Transaction,
        id: &str,
        request: SentRequest,
    ) -> Result<()> {
        if self.requests.contains_key(id) {
            return Err(WalletError::Invalid(format!(
                "request id {id} was already used"
            )));
        }
        let txid = tx.txid();
        let mut batch = Batch::default();
        let rec = (!self.txs.contains_key(&txid)).then(|| {
            self.drop_conflicts(tx, &mut batch);
            let rec = TxRecord {
                tx: tx.clone(),
                status: TxStatus::Pending,
                time: now(),
            };
            batch.txs.push(rec.clone());
            self.mark_used(tx, &mut batch);
            rec
        });
        batch
            .meta
            .push((format!("{REQUEST_META}{id}"), request.encode()));
        self.store.commit(&batch)?;
        if let Some(rec) = rec {
            // Its broadcast comes next: under way until [`Wallet::broadcast_ended`].
            self.own_broadcasts.insert(txid, None);
            self.addr_sync.own.insert(txid, rec.time);
            self.txs.insert(txid, rec);
        }
        self.requests.insert(id.to_owned(), request);
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Balances and history
    // -----------------------------------------------------------------------------------------

    fn is_active(r: &TxRecord) -> bool {
        matches!(r.status, TxStatus::Confirmed { .. } | TxStatus::Pending)
    }

    /// Unspent outputs, oldest first.
    pub fn utxos(&self) -> Vec<Utxo> {
        let spent: HashSet<OutPoint> = self
            .txs
            .values()
            .filter(|r| Self::is_active(r) && !r.tx.is_coinbase())
            .flat_map(|r| r.tx.inputs.iter().map(|i| i.prevout))
            .collect();
        let tip = self.synced_height();
        let maturity = self.params.coinbase_maturity;
        let mut out: Vec<Utxo> = Vec::new();
        for r in self.txs.values().filter(|r| Self::is_active(r)) {
            let txid = r.tx.txid();
            let height = match r.status {
                TxStatus::Confirmed { height, .. } => Some(height),
                _ => None,
            };
            let coinbase = r.tx.is_coinbase();
            for (vout, o) in r.tx.outputs.iter().enumerate() {
                let outpoint = OutPoint::new(txid, u32::try_from(vout).unwrap_or(u32::MAX));
                if !self.is_mine(&o.lock) || spent.contains(&outpoint) {
                    continue;
                }
                let mature = !coinbase
                    || matches!((height, tip), (Some(h), Some(t)) if confirmations(t, h) >= maturity);
                out.push(Utxo {
                    outpoint,
                    output: o.clone(),
                    height,
                    coinbase,
                    path: self.path_of(&o.lock),
                    spendable: height.is_some() && mature,
                    frozen: self.frozen.contains(&outpoint),
                    savings: self.savings_of(&o.lock).map(|k| k.path),
                });
            }
        }
        out.sort_by_key(|u| {
            (
                u.height.unwrap_or(u32::MAX),
                u.outpoint.txid,
                u.outpoint.vout,
            )
        });
        out
    }

    /// Balances by state, of the coins a payment spends by default: savings coins
    /// ([`Self::savings_balances`]) are not counted.
    pub fn balances(&self) -> Balances {
        let mut b = Balances::default();
        for u in self.utxos().into_iter().filter(|u| u.savings.is_none()) {
            let slot = if u.spendable {
                &mut b.confirmed
            } else if u.height.is_none() {
                &mut b.unconfirmed
            } else {
                &mut b.immature
            };
            *slot = slot
                .checked_add(u.output.value)
                .unwrap_or(Amount::MAX_MONEY);
        }
        b
    }

    fn my_prev_value(&self, op: &OutPoint) -> Option<Amount> {
        self.txs
            .get(&op.txid)
            .and_then(|r| r.tx.outputs.get(op.vout as usize))
            .filter(|o| self.is_mine(&o.lock))
            .map(|o| o.value)
    }

    /// History, newest first.
    pub fn history(&self) -> Vec<TxSummary> {
        let tip = self.synced_height().unwrap_or(0);
        let mut out: Vec<TxSummary> = self
            .txs
            .values()
            .filter_map(|r| {
                let mine_in: Vec<Option<Amount>> = if r.tx.is_coinbase() {
                    Vec::new()
                } else {
                    r.tx.inputs
                        .iter()
                        .map(|i| self.my_prev_value(&i.prevout))
                        .collect()
                };
                let sent =
                    Amount::checked_sum(mine_in.iter().flatten().copied()).unwrap_or(Amount::ZERO);
                let received = Amount::checked_sum(
                    r.tx.outputs
                        .iter()
                        .filter(|o| self.is_mine(&o.lock))
                        .map(|o| o.value),
                )
                .unwrap_or(Amount::ZERO);
                let fee = if !mine_in.is_empty() && mine_in.iter().all(Option::is_some) {
                    Amount::checked_sum(r.tx.outputs.iter().map(|o| o.value))
                        .and_then(|outs| sent.checked_sub(outs))
                } else {
                    None
                };
                let confirmations = match r.status {
                    TxStatus::Confirmed { height, .. } => confirmations(tip, height),
                    _ => 0,
                };
                // Kept only for a vault ([WAL-15]) and moving none of the wallet's own coins (a
                // vault funded by its owner, seen by the recovery key's holder; a renewal): shown
                // with the vault, not as an empty entry here. A claim that takes the coins of this
                // wallet's own vault is shown.
                let vault_claim = self.vault_claim_of(&r.tx);
                if sent == Amount::ZERO
                    && received == Amount::ZERO
                    && vault_claim.is_none()
                    && !r.tx.is_coinbase()
                    && self.touches_vault(&r.tx)
                {
                    return None;
                }
                Some(TxSummary {
                    txid: r.tx.txid(),
                    status: r.status,
                    confirmations,
                    time: r.time,
                    received,
                    sent,
                    fee,
                    coinbase: r.tx.is_coinbase(),
                    vault_claim,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            let key = |s: &TxSummary| match s.status {
                TxStatus::Confirmed { height, pos } => {
                    (1, u64::from(u32::MAX - height), u64::from(pos))
                }
                _ => (0, u64::MAX - s.time, 0),
            };
            key(a).cmp(&key(b))
        });
        out
    }

    // -----------------------------------------------------------------------------------------
    // Building and signing
    // -----------------------------------------------------------------------------------------

    /// Validate recipients and turn them into payment outputs.
    fn payment_outputs(&self, payments: &[(Address, Amount)]) -> Result<Vec<(TxOut, OutputRole)>> {
        let mut outputs = Vec::with_capacity(payments.len() + 1);
        for (addr, amount) in payments {
            if addr.network() != self.network() {
                return Err(WalletError::Invalid(format!(
                    "{addr} is not a {} address",
                    self.network().name()
                )));
            }
            // A savings address (ADR 0020) only where savings outputs are offered, with its
            // kind's dust limit ([POL-3]).
            let savings = SavingsKind::from_version(addr.kind().version());
            if savings.is_some() && !self.savings_offered() {
                return Err(WalletError::Invalid(format!(
                    "{addr}: savings addresses cannot be paid here: {}",
                    self.savings_inactive_reason()
                )));
            }
            // A policy-tree output only where the rule is active for the next block (before
            // that, version 0x05 is anyone-can-spend: swaps design §2.4).
            let tree = addr.kind() == ltr_primitives::AddressKind::PolicyTree;
            if tree {
                self.check_policy_tree_active()?;
            }
            let dust = if tree {
                swaps::DUST_LIMIT_POLICY_TREE
            } else {
                savings.map_or(DUST_LIMIT, SavingsKind::dust_limit)
            };
            if amount.units() < dust {
                return Err(WalletError::reasoned(
                    "amount_below_dust",
                    match savings {
                        None => format!("{amount} is below the dust limit of {dust} units"),
                        Some(k) => format!(
                            "{amount} is below the dust limit of {dust} units for a {} savings \
                             address",
                            k.name()
                        ),
                    },
                )
                .with_arg("dust", dust));
            }
            outputs.push((
                TxOut {
                    value: *amount,
                    lock: addr.lock(),
                },
                OutputRole::Payment,
            ));
        }
        Ok(outputs)
    }

    /// Build an unsigned PSLT paying `payments` at `fee_rate` units/vB, with change back to the
    /// wallet, under the default fee cap ([`FeeLimits::default`]). Uses confirmed, mature,
    /// unfrozen outputs only.
    pub fn create_pslt(&mut self, payments: &[(Address, Amount)], fee_rate: u64) -> Result<Pslt> {
        self.create_pslt_with(payments, fee_rate, &SpendOptions::default())
    }

    /// [`Self::create_pslt`] with coin control and a chosen fee cap (docs/WALLET.md, "Coin
    /// control" and "Fee cap"). Coins named in `options.coins` are spent first, in that order;
    /// each must be a confirmed, mature, unfrozen coin of the wallet, named once. Without
    /// `spend_only`, other coins are added if they are not enough; frozen coins never are.
    pub fn create_pslt_with(
        &mut self,
        payments: &[(Address, Amount)],
        fee_rate: u64,
        options: &SpendOptions,
    ) -> Result<Pslt> {
        check_spend(payments, fee_rate, options)?;
        if self.synced_height().is_none() {
            return Err(WalletError::Invalid("the wallet has not synced yet".into()));
        }
        let outputs = self.payment_outputs(payments)?;
        self.create_pslt_for(outputs, fee_rate, options)
    }

    /// [`Self::create_pslt_with`] for outputs already checked ([`Self::payment_outputs`] and, for
    /// a swap's funding, its data carrier): coin selection, change and the PSLT.
    fn create_pslt_for(
        &mut self,
        mut outputs: Vec<(TxOut, OutputRole)>,
        fee_rate: u64,
        options: &SpendOptions,
    ) -> Result<Pslt> {
        let tip = self.synced_height().ok_or_else(|| {
            WalletError::reasoned("wallet_not_synced", "the wallet has not synced yet")
        })?;
        let amount = Amount::checked_sum(outputs.iter().map(|(o, _)| o.value))
            .ok_or_else(|| WalletError::Invalid("amount overflow".into()))?;

        let all = self.utxos();
        let preset = chosen_coins(&all, &options.coins.inputs)?;
        let active = self.savings_active();
        if !active && preset.iter().any(|u| u.savings.is_some()) {
            return Err(WalletError::Invalid(self.savings_inactive_reason()));
        }

        let payment_outs: Vec<TxOut> = outputs.iter().map(|(o, _)| o.clone()).collect();
        // Exact weights from a template with dummy (full-size) witnesses, one per input: each
        // coin's own kind (P2PQH, multisig, P2SLH or hybrid).
        let lock_time = u64::from(tip); // discourages fee sniping
        let preset_witnesses: Vec<Witness> = preset.iter().map(|u| self.witness_for(u)).collect();
        let template = |witnesses: &[Witness], change: bool| {
            weight_template(&payment_outs, witnesses, change, lock_time)
        };
        let empty_weight = template(&[], false).weight();
        let change_weight = template(&[], true).weight() - empty_weight;
        // The chosen coins are part of the transaction before any selection.
        let base_weight = template(&preset_witnesses, false).weight();
        let utxos: Vec<Utxo> = if options.coins.spend_only {
            Vec::new()
        } else {
            all.into_iter()
                .filter(|u| {
                    u.spendable
                        && !u.frozen
                        && (u.savings.is_none() || (options.include_savings && active))
                        && !preset.iter().any(|p| p.outpoint == u.outpoint)
                })
                .collect()
        };
        let witnesses: Vec<Witness> = utxos.iter().map(|u| self.witness_for(u)).collect();
        // Change goes back to savings when any savings coin may be spent, so the later cost of
        // spending it is that of a savings input; to an ordinary address while savings are not
        // offered yet ([`Self::recommended_savings`]).
        let savings_change = active && preset.iter().chain(&utxos).any(|u| u.savings.is_some());
        let change_kind = savings_change.then(|| self.recommended_savings()).flatten();
        let change_spend_weight = change_kind.map_or_else(
            || crate::savings::weight_of(&self.input_witness_template()),
            crate::savings::input_weight,
        );
        let target = Target {
            amount: amount.units(),
            base_weight,
            change_weight,
            change_spend_weight,
            fee_rate,
            min_change: change_kind.map_or(DUST_LIMIT, SavingsKind::dust_limit),
            preset: Amount::checked_sum(preset.iter().map(|u| u.output.value))
                .ok_or_else(|| WalletError::Invalid("amount overflow".into()))?
                .units(),
        };
        let candidates: Vec<Candidate> = utxos
            .iter()
            .zip(&witnesses)
            .map(|(u, w)| Candidate {
                value: u.output.value.units(),
                weight: crate::savings::weight_of(w),
            })
            .collect();
        let selection = select_within_cap(&candidates, &target, options.limits, |picked| {
            let mut all: Vec<Witness> = preset_witnesses.clone();
            all.extend(picked.iter().filter_map(|i| witnesses.get(*i)).cloned());
            template(&all, false).weight().div_ceil(4)
        })?;

        let mut picked: Vec<&Utxo> = selection
            .inputs
            .iter()
            .filter_map(|i| utxos.get(*i))
            .collect();
        shuffle(&mut picked);
        // The chosen coins first, in the order given; the coins added after them shuffled.
        let chosen: Vec<&Utxo> = preset.iter().chain(picked).collect();
        if selection.change > 0 {
            let spends_savings = chosen.iter().any(|u| u.savings.is_some());
            let lock = match change_kind.filter(|_| spends_savings) {
                Some(kind) => self.savings_change(kind)?.lock(),
                None => self.change_address()?.lock(),
            };
            outputs.push((
                TxOut {
                    value: Amount::from_units(selection.change),
                    lock,
                },
                OutputRole::Change,
            ));
        }
        shuffle(&mut outputs);
        self.assemble_pslt(&chosen, &outputs, lock_time, fee_rate, options.limits)
    }

    /// The PSLT spending `chosen` (in that order) to `outputs`, with each input's key hint or
    /// savings path; refused unless its fee covers `fee_rate` at the exact signed size, and
    /// checked against the fee cap on that size.
    fn assemble_pslt(
        &self,
        chosen: &[&Utxo],
        outputs: &[(TxOut, OutputRole)],
        lock_time: u64,
        fee_rate: u64,
        limits: Option<FeeLimits>,
    ) -> Result<Pslt> {
        let tx = Transaction {
            version: 2,
            inputs: chosen
                .iter()
                .map(|u| TxIn {
                    prevout: u.outpoint,
                    sequence: SEQUENCE_ENABLE_LOCKTIME,
                    witness: Witness(Vec::new()),
                })
                .collect(),
            outputs: outputs.iter().map(|(o, _)| o.clone()).collect(),
            lock_time,
        };
        let mut pslt = Pslt::new(
            self.params.genesis_hash,
            tx,
            chosen.iter().map(|u| u.output.clone()).collect(),
            chosen.iter().map(|u| u.path).collect(),
            outputs.iter().map(|(_, r)| *r).collect(),
        )?;
        pslt.savings_paths = chosen.iter().map(|u| u.savings).collect();
        let pslt = with_policies(pslt, self.multisig.as_deref());
        // The signed size is known exactly; make sure the fee really covers it.
        let mut sized = pslt.tx.clone();
        for (input, u) in sized.inputs.iter_mut().zip(chosen) {
            input.witness = self.witness_for(u);
        }
        let signed_weight = sized.weight();
        let fee = pslt.fee().unwrap_or(Amount::ZERO);
        if fee.units() < fee_for(signed_weight, fee_rate) {
            return Err(WalletError::Invalid(format!(
                "internal: fee {fee} below rate for weight {signed_weight}"
            )));
        }
        // What is left over without change goes to the fee, so the cap is checked on the result.
        check_built_cap(limits, fee, signed_weight.div_ceil(4))?;
        Ok(pslt)
    }

    /// A replacement for the pending payment `txid` at `fee_rate` (SPEC [POL-6], review finding
    /// R-10): the same inputs, lock time and payments, with the extra fee taken from its change,
    /// and more confirmed coins only if the change is too small, so it spends no new unconfirmed
    /// output. Refused for a payment this wallet did not fund in full, one no longer pending, or
    /// one whose outputs a later pending payment spends (bump that one instead). The default fee
    /// cap applies ([`FeeLimits::default`]).
    pub fn create_bump_pslt(&mut self, txid: &Txid, fee_rate: u64) -> Result<Pslt> {
        self.create_bump_pslt_with(txid, fee_rate, Some(FeeLimits::default()))
    }

    /// [`Self::create_bump_pslt`] under the fee cap `limits` (`None` lifts it; [`MAX_FEE_RATE`]
    /// still applies), checked on the rate asked for and on the replacement built, as
    /// [`Self::create_pslt_with`] does (docs/WALLET.md, "Fee cap").
    pub fn create_bump_pslt_with(
        &mut self,
        txid: &Txid,
        fee_rate: u64,
        limits: Option<FeeLimits>,
    ) -> Result<Pslt> {
        if fee_rate == 0 || fee_rate > MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(MAX_FEE_RATE));
        }
        check_rate_cap(fee_rate, limits)?;
        let pslt = self.build_bump(txid, fee_rate, false)?;
        // A replacement pays at least the old fee plus its own size ([POL-6] (b)), and change
        // below the dust limit goes to the fee: the built fee is checked too.
        check_built_cap(
            limits,
            pslt.fee().unwrap_or(Amount::ZERO),
            pslt.signed_weight_with(self.signing_rules()).div_ceil(4),
        )?;
        Ok(pslt)
    }

    /// The replacement of `txid` at `fee_rate`. With `cancel`, none of its payments is kept: every
    /// coin it spends comes back to one of this wallet's change addresses (a payment to yourself,
    /// [`Wallet::create_cancel_pslt_with`]), and the replacement must keep that output: it never
    /// turns into a fee-only transaction.
    fn build_bump(&mut self, txid: &Txid, fee_rate: u64, cancel: bool) -> Result<Pslt> {
        let old = match self.txs.get(txid) {
            Some(r) if r.status == TxStatus::Pending && !r.tx.is_coinbase() => r.tx.clone(),
            Some(_) => {
                return Err(WalletError::Invalid(
                    "only a pending payment can be replaced".into(),
                ));
            }
            None => return Err(WalletError::Invalid("no such wallet transaction".into())),
        };
        if self.txs.values().any(|r| {
            r.status == TxStatus::Pending && r.tx.inputs.iter().any(|i| i.prevout.txid == *txid)
        }) {
            return Err(WalletError::Invalid(
                "a later pending payment spends its outputs: bump that one instead".into(),
            ));
        }
        // Inputs: the payment's own, then extra confirmed coins as needed.
        let mut inputs = self.bump_inputs(&old)?;
        let sum = |outs: &mut dyn Iterator<Item = &TxOut>| {
            Amount::checked_sum(outs.map(|o| o.value))
                .map(Amount::units)
                .ok_or_else(|| WalletError::Invalid("amount overflow".into()))
        };
        let old_fee = sum(&mut inputs.iter().map(|(_, o, _)| o))?
            .saturating_sub(sum(&mut old.outputs.iter())?);
        let old_vsize = old.vsize();
        // [POL-6] (a): a higher fee rate than the payment it replaces.
        if u128::from(fee_rate) * u128::from(old_vsize) <= u128::from(old_fee) {
            return Err(WalletError::Invalid(format!(
                "the fee rate must be above the payment's current {} units/vB",
                old_fee.div_ceil(old_vsize.max(1))
            )));
        }
        let is_change = |o: &TxOut| self.destination_of(&o.lock) == Destination::OwnChange;
        let mut change_lock = old
            .outputs
            .iter()
            .find(|o| is_change(o))
            .map(|o| o.lock.clone());
        let payments: Vec<TxOut> = if cancel {
            Vec::new()
        } else {
            old.outputs
                .iter()
                .filter(|o| !is_change(o))
                .cloned()
                .collect()
        };
        let paid = sum(&mut payments.iter())?;
        let (savings_kind, min_change) = self.bump_change_rules(&inputs, change_lock.as_ref());
        // Savings coins are never added on their own ([`SpendOptions::include_savings`]).
        let mut extra: Vec<Utxo> = self
            .utxos()
            .into_iter()
            .filter(|u| u.spendable && !u.frozen && u.savings.is_none())
            .collect();
        extra.sort_by_key(|u| std::cmp::Reverse(u.output.value.units()));
        let mut extra = extra.into_iter();
        // Every P2PQH output weighs the same (and as much as a savings one: a 32-byte program),
        // so a placeholder lock sizes a change output before a new change address is needed.
        let sizing_lock = p2pqh_lock(&[0; 32]);
        let genesis = self.params.genesis_hash;
        let setup = self.multisig.clone();
        let rules = self.signing_rules();
        let bump_candidate = |old: &Transaction,
                              inputs: &[(TxIn, TxOut, Option<KeyPath>)],
                              payments: &[TxOut],
                              change: Option<(u64, OutputLock)>| {
            bump_candidate(genesis, old, inputs, payments, change)
                .map(|p| with_policies(p, setup.as_deref()))
        };
        loop {
            let available = sum(&mut inputs.iter().map(|(_, o, _)| o))?.saturating_sub(paid);
            let lock = change_lock.clone().unwrap_or_else(|| sizing_lock.clone());
            let with = bump_candidate(&old, &inputs, &payments, Some((1, lock)))?;
            let need = bump_fee(with.signed_weight_with(rules), fee_rate, old_fee);
            if available >= need.saturating_add(min_change) {
                let lock = match (change_lock.take(), savings_kind) {
                    (Some(l), _) => l,
                    (None, Some(kind)) => self.savings_change(kind)?.lock(),
                    (None, None) => self.change_address()?.lock(),
                };
                return bump_candidate(&old, &inputs, &payments, Some((available - need, lock)));
            }
            if !cancel {
                let without = bump_candidate(&old, &inputs, &payments, None)?;
                if available >= bump_fee(without.signed_weight_with(rules), fee_rate, old_fee) {
                    // What would have been change is too small to keep: it goes to the fee.
                    return Ok(without);
                }
            }
            let Some(u) = extra.next() else {
                return Err(WalletError::InsufficientFunds {
                    needed: paid.saturating_add(need),
                    available: sum(&mut inputs.iter().map(|(_, o, _)| o))?,
                });
            };
            let input = TxIn {
                prevout: u.outpoint,
                sequence: SEQUENCE_ENABLE_LOCKTIME,
                witness: Witness(Vec::new()),
            };
            inputs.push((input, u.output, u.path));
        }
    }

    /// Where a replacement's new change goes and the least its change may hold. [WAL-12]: a
    /// replacement of a spend that includes a savings coin keeps its change in savings, as the
    /// spend did, so a new change output goes to a savings change lock of the returned kind (none
    /// while savings are not offered: [`Self::recommended_savings`]). The
    /// least is the change lock's own dust limit ([POL-3]): 10,000 units for a hybrid lock, not
    /// the P2PQH 5,000.
    fn bump_change_rules(
        &self,
        inputs: &[(TxIn, TxOut, Option<KeyPath>)],
        change_lock: Option<&OutputLock>,
    ) -> (Option<SavingsKind>, u64) {
        let savings_kind = self.recommended_savings().filter(|_| {
            inputs
                .iter()
                .any(|(_, o, _)| self.savings_of(&o.lock).is_some())
        });
        let min_change = change_lock
            .map_or(savings_kind, |l| SavingsKind::from_version(l.version))
            .map_or(DUST_LIMIT, SavingsKind::dust_limit);
        (savings_kind, min_change)
    }

    /// The inputs of `old` with the outputs they spend and their key paths, all this wallet's.
    fn bump_inputs(&self, old: &Transaction) -> Result<Vec<(TxIn, TxOut, Option<KeyPath>)>> {
        let mut inputs = Vec::with_capacity(old.inputs.len());
        for i in &old.inputs {
            let prev = self
                .txs
                .get(&i.prevout.txid)
                .and_then(|r| r.tx.outputs.get(usize::try_from(i.prevout.vout).ok()?))
                .filter(|o| self.is_mine(&o.lock))
                .cloned()
                .ok_or_else(|| {
                    WalletError::Invalid(
                        "it spends coins this wallet does not own: only the wallet's own payments can be bumped"
                            .into(),
                    )
                })?;
            let input = TxIn {
                prevout: i.prevout,
                sequence: i.sequence,
                witness: Witness(Vec::new()),
            };
            let path = self.path_of(&prev.lock);
            inputs.push((input, prev, path));
        }
        Ok(inputs)
    }

    /// A child that pays for the pending transaction `txid` (CPFP, SPEC [POL-8], review finding
    /// R-10), for a payment this wallet received and cannot replace: it spends the wallet's largest
    /// unspent output of `txid` to a new change address, with a fee that brings parent and child
    /// together to `fee_rate`. `parent_fee` and `parent_vsize` come from the node's mempool (the
    /// wallet may not know what an incoming payment's inputs were worth). The default fee cap
    /// applies ([`FeeLimits::default`]).
    pub fn create_cpfp_pslt(
        &mut self,
        txid: &Txid,
        parent_fee: u64,
        parent_vsize: u64,
        fee_rate: u64,
    ) -> Result<Pslt> {
        self.create_cpfp_pslt_with(
            txid,
            parent_fee,
            parent_vsize,
            fee_rate,
            Some(FeeLimits::default()),
        )
    }

    /// [`Self::create_cpfp_pslt`] under the fee cap `limits` (`None` lifts it; [`MAX_FEE_RATE`]
    /// still applies): the rate asked for against `max_fee_rate`, and the child's fee against
    /// `max_fee` and against `max_fee_rate` × the vsize of parent and child together (the most
    /// the child pays at the cap if the parent paid nothing).
    pub fn create_cpfp_pslt_with(
        &mut self,
        txid: &Txid,
        parent_fee: u64,
        parent_vsize: u64,
        fee_rate: u64,
        limits: Option<FeeLimits>,
    ) -> Result<Pslt> {
        if fee_rate == 0 || fee_rate > MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(MAX_FEE_RATE));
        }
        check_rate_cap(fee_rate, limits)?;
        let tip = self.synced_height().ok_or_else(|| {
            WalletError::reasoned("wallet_not_synced", "the wallet has not synced yet")
        })?;
        match self.txs.get(txid) {
            Some(r) if r.status == TxStatus::Pending => {}
            Some(_) => {
                return Err(WalletError::Invalid(
                    "only a pending transaction can be sped up".into(),
                ));
            }
            None => return Err(WalletError::Invalid("no such wallet transaction".into())),
        }
        let coin = self
            .utxos()
            .into_iter()
            .filter(|u| u.outpoint.txid == *txid && !u.frozen && u.savings.is_none())
            .max_by_key(|u| u.output.value.units())
            .ok_or_else(|| {
                WalletError::Invalid(
                    "none of its outputs is an unspent, unfrozen coin of this wallet".into(),
                )
            })?;
        let genesis = self.params.genesis_hash;
        let setup = self.multisig.clone();
        let build = |value: u64, lock: OutputLock| {
            let tx = Transaction {
                version: 2,
                inputs: vec![TxIn {
                    prevout: coin.outpoint,
                    sequence: SEQUENCE_ENABLE_LOCKTIME,
                    witness: Witness(Vec::new()),
                }],
                outputs: vec![TxOut {
                    value: Amount::from_units(value),
                    lock,
                }],
                lock_time: u64::from(tip),
            };
            Pslt::new(
                genesis,
                tx,
                vec![coin.output.clone()],
                vec![coin.path],
                vec![OutputRole::Change],
            )
            .map(|p| with_policies(p, setup.as_deref()))
        };
        let weight = build(1, p2pqh_lock(&[0; 32]))?.signed_weight_with(self.signing_rules());
        let child_vsize = weight.div_ceil(4);
        let package = fee_rate.saturating_mul(parent_vsize.saturating_add(child_vsize));
        let fee = fee_for(weight, fee_rate).max(package.saturating_sub(parent_fee));
        if fee.div_ceil(child_vsize.max(1)) > MAX_FEE_RATE {
            return Err(WalletError::Invalid(format!(
                "the child would pay more than {MAX_FEE_RATE} units/vB itself; choose a lower rate"
            )));
        }
        check_built_cap(
            limits,
            Amount::from_units(fee),
            parent_vsize.saturating_add(child_vsize),
        )?;
        let value = coin.output.value.units();
        if value < fee.saturating_add(DUST_LIMIT) {
            return Err(WalletError::InsufficientFunds {
                needed: fee.saturating_add(DUST_LIMIT),
                available: value,
            });
        }
        let lock = self.change_address()?.lock();
        build(value - fee, lock)
    }

    /// The fee rate (units/vB, rounded up) of the pending payment `txid`, when this wallet paid
    /// for all of it.
    pub fn fee_rate_of(&self, txid: &Txid) -> Option<u64> {
        let r = self
            .txs
            .get(txid)
            .filter(|r| r.status == TxStatus::Pending)?;
        let fee = self.history().into_iter().find(|s| s.txid == *txid)?.fee?;
        Some(fee.units().div_ceil(r.tx.vsize().max(1)))
    }

    /// What `pslt` really pays, judged by this wallet's own keys ([WAL-4]): the PSLT's change
    /// labels are only compared against it, never believed. Unlocked, an output or input counts
    /// as the wallet's only if its recovery words derive its key (review finding M5), not because
    /// the database lists it. The amounts are the wallet's own (M4): what its inputs lose to
    /// outputs that are not its own, the fee taken to be paid by it first.
    pub fn review_pslt(&self, pslt: &Pslt) -> PsltReview {
        let seed = self.seed_now().filter(|_| self.holds_secrets());
        self.review_with(pslt, seed)
    }

    /// Whether input `i` of `pslt` spends a coin of this wallet: with `seed`, exactly the inputs
    /// it would sign (review round 2, N1), whose key the seed derives at its path in the key pool
    /// or, past the pool, at the PSLT's hint (a coin of an address handed out further on, by a
    /// watch-only copy); without, the key pool's judgement.
    fn input_is_own(&self, pslt: &Pslt, i: usize, seed: Option<&[u8; 64]>) -> bool {
        let Some(spent) = pslt.spent.get(i) else {
            return false;
        };
        let lock = &spent.lock;
        if lock.version == VERSION_POLICY_TREE {
            // A vault's coin ([WAL-15]): the wallet's own when it holds the key of the branch the
            // PSLT spends it by, exactly the inputs [`Self::sign_vault_input`] signs.
            return self.vault_input_is_own(pslt, i, seed);
        }
        let Some(seed) = seed else {
            return self.is_mine(lock);
        };
        let coin = crate::derive::coin_type(self.network());
        if let Some(kind) = SavingsKind::from_version(lock.version) {
            if self.kind != WalletKind::Hd || !self.signing_rules().slh_dsa {
                return false;
            }
            let hint = pslt.savings_paths.get(i).copied().flatten();
            return self
                .savings_of(lock)
                .map(|k| k.path)
                .or(hint)
                .filter(|p| p.kind == kind && p.coin == coin && p.index < MAX_HINTED_INDEX)
                .is_some_and(|p| derive_savings(seed, &p).public(p).lock() == *lock);
        }
        match lock.kind() {
            LockKind::P2pqms(_) => {
                self.kind == WalletKind::Multisig && self.lock_matches_seed(lock, seed)
            }
            LockKind::P2pqh(program) if self.kind == WalletKind::Hd => {
                let hint = pslt.key_hints.get(i).copied().flatten();
                self.keys
                    .get(program)
                    .and_then(|e| e.path)
                    .or(hint)
                    .filter(|p| p.account == 0 && p.coin == coin && p.index < MAX_HINTED_INDEX)
                    .is_some_and(|p| {
                        p2pqh_program(&derive_key(seed, &p).public_key()).as_bytes() == program
                    })
            }
            _ => false,
        }
    }

    /// [`Self::review_pslt`] with the seed given (`None`: judged by the database alone).
    fn review_with(&self, pslt: &Pslt, seed: Option<&[u8; 64]>) -> PsltReview {
        let own = |lock: &OutputLock| match seed {
            Some(s) => self.is_mine(lock) && self.lock_matches_seed(lock, s),
            None => self.is_mine(lock),
        };
        let mut destinations = Vec::with_capacity(pslt.tx.outputs.len());
        let mut own_paths = Vec::with_capacity(pslt.tx.outputs.len());
        let mut false_change = Vec::new();
        let mut own_out = Amount::ZERO;
        let savings_in_force = self.naming_rules().slh_dsa;
        let knows_height = self.synced_height().is_some();
        let mut open_savings = Vec::new();
        for (i, out) in pslt.tx.outputs.iter().enumerate() {
            let ours = if own(&out.lock) {
                self.destination_of(&out.lock)
            } else if self.output_is_own_vault(&out.lock, seed) {
                Destination::OwnVault
            } else {
                Destination::External
            };
            // A savings lock protects nothing before its height: the output is not the wallet's.
            let open = !savings_in_force
                && ours != Destination::External
                && SavingsKind::from_version(out.lock.version).is_some();
            let dest = if open {
                open_savings.push(i);
                Destination::External
            } else {
                ours
            };
            own_paths.push(match dest {
                Destination::OwnChange | Destination::OwnReceive => self.path_of(&out.lock),
                Destination::OwnVault | Destination::External => None,
            });
            // A change label is true only on the wallet's own change: an output paying anywhere
            // else, a vault of its own (where a recovery key may claim it) or a receive address
            // included, is refused as false change. A signer that knows no height cannot call the
            // label on a change key of its savings false: it says so instead.
            let change = if knows_height { dest } else { ours };
            if pslt.roles.get(i) == Some(&OutputRole::Change) && change != Destination::OwnChange {
                false_change.push(i);
            }
            if dest != Destination::External {
                own_out = own_out.checked_add(out.value).unwrap_or(Amount::MAX_MONEY);
            }
            destinations.push(dest);
        }
        let own_inputs: Vec<bool> = (0..pslt.spent.len())
            .map(|i| self.input_is_own(pslt, i, seed))
            .collect();
        let own_in = Amount::checked_sum(
            pslt.spent
                .iter()
                .zip(&own_inputs)
                .filter(|(_, mine)| **mine)
                .map(|(o, _)| o.value),
        )
        .unwrap_or(Amount::MAX_MONEY);
        let leaves_wallet = own_in.checked_sub(own_out).unwrap_or(Amount::ZERO);
        let fee = pslt.fee();
        let wallet_fee = fee.map_or(Amount::ZERO, |f| f.min(leaves_wallet));
        PsltReview {
            destinations,
            false_change,
            own_inputs,
            leaves_wallet,
            sent_away: leaves_wallet
                .checked_sub(wallet_fee)
                .unwrap_or(Amount::ZERO),
            fee,
            signed_weight: pslt.signed_weight_with(self.signing_rules()),
            unsized_inputs: pslt.unsized_inputs(),
            verified: seed.is_some(),
            own_paths,
            open_savings,
            savings_height: (self.params.slh_dsa_activation, knows_height),
        }
    }

    /// Sign every input of `pslt` this wallet can, after [`Self::review_pslt`] finds nothing to
    /// refuse. Returns how many were signed.
    pub fn sign_pslt(&mut self, pslt: &mut Pslt) -> Result<usize> {
        self.sign_pslt_with(pslt, false)
    }

    /// [`Self::sign_pslt`]; `allow_high_fee` lifts the fee limits ([`MAX_FEE_RATE`], a fee above
    /// the amount sent), never the change check.
    pub fn sign_pslt_with(&mut self, pslt: &mut Pslt, allow_high_fee: bool) -> Result<usize> {
        if !self.holds_secrets() {
            return Err(WalletError::WatchOnly);
        }
        let seed = self.seed().ok_or(WalletError::Locked)?;
        if pslt.genesis != self.params.genesis_hash {
            return Err(WalletError::Pslt(format!(
                "made for another network (genesis {})",
                pslt.genesis
            )));
        }
        // This wallet's own multisig inputs carry their policy, so they are sized exactly.
        let filled = with_policies(pslt.clone(), self.multisig.as_deref());
        *pslt = filled;
        // A witness already on an input this wallet signs counts only if it verifies (review
        // finding M4): anything else is removed, and the input signed here.
        for i in 0..pslt.tx.inputs.len() {
            if self.input_is_own(pslt, i, Some(&seed)) && pslt.strip_invalid_witness(i)? {
                tracing::warn!(
                    input = i,
                    "removed a signature that does not verify from a PSLT input of this wallet"
                );
            }
        }
        // The review counts exactly the inputs signed below (review round 2, N1).
        let review = self.review_with(pslt, Some(&seed));
        if let Some(why) = review.refusal(allow_high_fee) {
            return Err(WalletError::Pslt(format!("not signed: {why}")));
        }
        let mut signed = 0;
        for i in 0..pslt.tx.inputs.len() {
            if pslt.is_signed(i) || !review.own_inputs.get(i).copied().unwrap_or(false) {
                continue;
            }
            let Some(spent) = pslt.spent.get(i) else {
                continue;
            };
            if spent.lock.version == VERSION_POLICY_TREE {
                // A vault's coin ([WAL-15]), counted in the review above like any other.
                signed += usize::from(self.sign_vault_input(pslt, i, &seed)?);
                continue;
            }
            if let Some(setup) = self.multisig.clone() {
                signed += usize::from(self.sign_multisig(pslt, i, &setup, &seed)?);
                continue;
            }
            if let Some(kind) = SavingsKind::from_version(spent.lock.version) {
                signed += usize::from(self.sign_savings(pslt, i, kind, &seed)?);
                continue;
            }
            let LockKind::P2pqh(program) = spent.lock.kind() else {
                continue;
            };
            let hint = pslt.key_hints.get(i).copied().flatten();
            let Some(path) = self.keys.get(program).and_then(|e| e.path).or(hint) else {
                continue;
            };
            let key = derive_key(&seed, &path);
            if p2pqh_program(&key.public_key()).as_bytes() != program {
                continue;
            }
            pslt.sign_input(i, &key)?;
            signed += 1;
        }
        Ok(signed)
    }

    /// Sign multisig input `i` as this cosigner, when it spends one of this wallet's policies
    /// and still needs signatures. Returns whether it signed.
    fn sign_multisig(
        &self,
        pslt: &mut Pslt,
        i: usize,
        setup: &MultisigSetup,
        seed: &[u8; 64],
    ) -> Result<bool> {
        let (Some(slot), Some(spent)) = (self.own_slot, pslt.spent.get(i)) else {
            return Ok(false);
        };
        let Some(path) = self.path_of(&spent.lock) else {
            return Ok(false);
        };
        let Some(policy) = setup.policy(path.chain, path.index) else {
            return Ok(false);
        };
        if pslt.policy(i).is_some_and(|p| p != policy) {
            return Err(WalletError::Pslt(format!(
                "input {i}: its policy is not this wallet's"
            )));
        }
        if let Some(p) = pslt.policies.get_mut(i) {
            *p = Some(policy);
        }
        let done = pslt
            .tx
            .inputs
            .get(i)
            .and_then(|inp| inp.witness.items().get(slot + 1))
            .is_some_and(|s| !s.is_empty());
        if done || pslt.is_signed(i) {
            return Ok(false);
        }
        pslt.sign_multisig_input(i, &derive_key(seed, &path), slot)?;
        Ok(true)
    }
}
