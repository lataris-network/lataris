//! The node core: chainstate and mempool behind one lock, kept consistent with each other.
//!
//! Every path that changes the active chain (blocks, invalidation) goes through [`Node`], which
//! then updates the mempool (removes confirmed and conflicting transactions, re-admits those
//! from disconnected blocks, [POL-9]) and publishes [`NodeEvent`]s. The RPC server, P2P layer
//! and miner all use this type.
#![forbid(unsafe_code)]

pub mod blockfilterindex;
pub mod mining;
pub mod ops;
pub mod txindex;

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_chain::{
    BackgroundOutcome, BlockOutcome, ChainConfig, ChainError, ChainEvent, Chainstate, DumpInfo,
    HeadersOutcome, REINDEX_NEEDED, SnapshotError, SnapshotStatus,
};
use ltr_consensus::Params;
use ltr_mempool::{Accepted, Mempool, MempoolConfig, MempoolError, Verified};
use ltr_primitives::{
    Block, BlockHash, BlockHeader, Network, OutputLock, Transaction, Txid, Wtxid,
};
use tokio::sync::broadcast;

/// Install the panic hook that turns a panic inside the storage layer (redb on a damaged file)
/// into a storage error, or, in a build that aborts on panic, into a logged exit with status 1
/// ([CHAIN-7], `ltr_storage::install_panic_hook`). The daemon calls it first thing.
pub use ltr_storage::install_panic_hook as install_storage_panic_hook;

/// Node configuration.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // one switch per command-line flag
pub struct NodeConfig {
    /// Base data directory; the node uses `<datadir>/<network>/`.
    pub datadir: PathBuf,
    /// Network.
    pub network: Network,
    /// Chainstate tunables, the prune target among them ([CHAIN-5], [`NodeConfig::set_prune_mib`]).
    pub chain: ChainConfig,
    /// Mempool policy.
    pub mempool: MempoolConfig,
    /// Save the mempool on shutdown and load it on start.
    pub persist_mempool: bool,
    /// Keep a transaction index (`--txindex`); run it with [`Node::run_txindex`].
    pub txindex: bool,
    /// Keep compact block filters (`--blockfilterindex`, [P2P-20]); run the index with
    /// [`Node::run_blockfilterindex`].
    pub blockfilterindex: bool,
    /// Seconds added to the node's clock (`--mocktime-offset`, [OPS-4]): regtest only, for
    /// clock-skew tests. It shifts the whole process's clock ([`ops::set_clock_offset`]).
    pub clock_offset: i64,
    /// Rebuild the chain database from the block files before opening it (`--reindex`,
    /// [CHAIN-7], [`ltr_chain::reindex`]); the indexes are then built again from genesis.
    pub reindex: bool,
}

/// The smallest prune target on main and devnet, 3,072 MiB ([CHAIN-5]): room for the
/// [`ltr_chain::MIN_BLOCKS_TO_KEEP`] blocks always kept, and their undo data, at full size.
pub const MIN_PRUNE_TARGET: u64 = 3_072 << 20;

impl NodeConfig {
    /// Prune block and undo files to `mib` MiB (`--prune`); 0 keeps every block ([CHAIN-5]).
    pub fn set_prune_mib(&mut self, mib: u64) {
        self.chain.prune_target = mib.saturating_mul(1 << 20);
    }

    /// Refuse settings that cannot work together ([CHAIN-5]): a prune target below
    /// [`MIN_PRUNE_TARGET`] or a keep window below [`ltr_chain::MIN_BLOCKS_TO_KEEP`] (except on
    /// regtest, for tests), and pruning with `--txindex` or `--blockfilterindex`, whose indexes
    /// read old blocks in the background.
    pub fn check(&self) -> Result<(), NodeError> {
        // [OPS-4]: a shifted clock is for regtest tests only.
        if self.clock_offset != 0 && self.network != Network::Regtest {
            return Err(NodeError::Config(format!(
                "--mocktime-offset is for regtest only, not {}",
                self.network.name()
            )));
        }
        // [CHAIN-6]: which snapshots are trusted is the release's choice, except in tests.
        if self.chain.assume_utxo.is_some() && self.network != Network::Regtest {
            return Err(NodeError::Config(format!(
                "the table of trusted UTXO snapshots can only be replaced on regtest, not on {}",
                self.network.name()
            )));
        }
        let target = self.chain.prune_target;
        if target == 0 {
            return Ok(());
        }
        let regtest = self.network == Network::Regtest;
        if !regtest && target < MIN_PRUNE_TARGET {
            return Err(NodeError::Config(format!(
                "--prune must be 0 (off) or at least {} MiB on {}",
                MIN_PRUNE_TARGET >> 20,
                self.network.name()
            )));
        }
        if !regtest && self.chain.prune_keep < ltr_chain::MIN_BLOCKS_TO_KEEP {
            return Err(NodeError::Config(format!(
                "pruning must keep at least {} blocks on {}",
                ltr_chain::MIN_BLOCKS_TO_KEEP,
                self.network.name()
            )));
        }
        for (on, flag) in [
            (self.txindex, "--txindex"),
            (self.blockfilterindex, "--blockfilterindex"),
        ] {
            if on {
                return Err(NodeError::Config(format!(
                    "--prune cannot be used with {flag}: the index reads old blocks, which \
                     pruning deletes"
                )));
            }
        }
        Ok(())
    }

    /// Defaults for `network` under `datadir`.
    pub fn new(datadir: impl Into<PathBuf>, network: Network) -> Self {
        Self {
            datadir: datadir.into(),
            network,
            chain: ChainConfig::default(),
            mempool: MempoolConfig::default(),
            persist_mempool: true,
            txindex: false,
            blockfilterindex: false,
            clock_offset: 0,
            reindex: false,
        }
    }
}

/// Node-level failures.
#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    /// Filesystem error.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// Chainstate error.
    #[error(transparent)]
    Chain(#[from] ChainError),
    /// Another process holds the data directory.
    #[error("data directory {0} is in use by another process")]
    Locked(PathBuf),
    /// Mining gave up.
    #[error("no valid nonce found within {0} tries")]
    NotSolved(u64),
    /// Settings that cannot work together.
    #[error("{0}")]
    Config(String),
    /// A UTXO snapshot could not be written or loaded ([CHAIN-6]).
    #[error(transparent)]
    Snapshot(#[from] SnapshotError),
    /// `--reindex` was refused or failed ([CHAIN-7]).
    #[error(transparent)]
    Reindex(#[from] ltr_chain::ReindexError),
}

/// Something that happened on the node, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeEvent {
    /// A block joined the active chain.
    BlockConnected {
        /// Block hash.
        hash: BlockHash,
        /// Its height.
        height: u32,
    },
    /// A block left the active chain (reorg or invalidation).
    BlockDisconnected {
        /// Block hash.
        hash: BlockHash,
        /// Its height.
        height: u32,
    },
    /// A transaction entered the mempool (also when it returns after a reorganisation).
    TxAdded {
        /// Transaction id.
        txid: Txid,
        /// Witness transaction id (what peers relay by, [P2P-7]).
        wtxid: Wtxid,
    },
}

/// How many times the active chain and the mempool have changed since the node started. A
/// block template records these; a long-poll waits for them to move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangeCount {
    /// Active-chain changes (blocks connected or disconnected).
    pub chain: u64,
    /// Transactions added to the mempool.
    pub mempool: u64,
}

impl ChangeCount {
    /// The long-poll id form: `<chain>:<mempool>`.
    pub fn to_id(self) -> String {
        format!("{}:{}", self.chain, self.mempool)
    }

    /// Parse [`Self::to_id`]'s form.
    pub fn from_id(s: &str) -> Option<Self> {
        let (c, m) = s.split_once(':')?;
        Some(Self {
            chain: c.parse().ok()?,
            mempool: m.parse().ok()?,
        })
    }
}

/// The state behind the node lock.
pub struct State {
    /// The chainstate.
    pub chain: Chainstate,
    /// The mempool.
    pub mempool: Mempool,
}

/// The node.
pub struct Node {
    params: &'static Params,
    dir: PathBuf,
    persist_mempool: bool,
    state: Mutex<State>,
    events: broadcast::Sender<NodeEvent>,
    changes: Mutex<ChangeCount>,
    changed: Condvar,
    // Set once shutdown begins: long-polls return at once instead of holding the exit up.
    stopping: AtomicBool,
    // The first failure the node cannot go on from (storage, or a chain it cannot follow because
    // it pruned the blocks): the daemon stops on it.
    fatal: Mutex<Option<String>>,
    // Shared with the damage record's listener, which wakes [`Node::fatal`].
    fatal_notify: Arc<tokio::sync::Notify>,
    // Damage found in the stored data ([CHAIN-7]), by any reader on any thread: it ends the node.
    damage: Arc<ltr_storage::Damage>,
    started: u64,
    // Transactions submitted here (RPC), announced again until a peer asks for one ([P2P-24]).
    unbroadcast: Mutex<BTreeSet<Wtxid>>,
    txindex: Option<txindex::TxIndex>,
    blockfilterindex: Option<blockfilterindex::BlockFilterIndex>,
    // Set once the node has left its initial block download ([OPS-1]); it never goes back.
    left_ibd: AtomicBool,
    // The last walk of the data directory, and when it was made ([`Node::disk_usage`]).
    disk_usage: Mutex<Option<(Instant, ops::DiskUsage)>>,
    // Held for the life of the node: the OS lock on `<dir>/.lock`.
    _lock: File,
}

const MEMPOOL_FILE: &str = "mempool.dat";
/// Blocks background validation ([CHAIN-6]) connects per hold of the node lock.
const BACKGROUND_BATCH: u32 = 64;
const FEE_ESTIMATES_FILE: &str = "fee_estimates.dat";
/// How long [`Node::disk_usage`] answers from its last walk of the data directory ([OPS-1]):
/// `/metrics` and `gethealth` ask on every request, and a walk reads every directory entry.
pub const DISK_USAGE_TTL: Duration = Duration::from_secs(30);
/// How long an index or background validation waits before trying again after the process ran
/// out of file handles.
const FILE_HANDLES_RETRY: Duration = Duration::from_secs(1);
/// The transactions of at most this many blocks that left the chain are offered to the mempool again
/// ([POL-9]): about as many as a coinbase takes to mature. Reading and judging them holds the node's lock.
const MAX_REOFFERED_BLOCKS: usize = 100;

/// Whether `e` is the operating system refusing a new file handle: the process's limit (`EMFILE`)
/// or the whole system's (`ENFILE`), `ERROR_TOO_MANY_OPEN_FILES` on Windows. A shortage that
/// passes once handles close, not damage and not a full disk.
fn is_out_of_file_handles(e: &io::Error) -> bool {
    #[cfg(unix)]
    const CODES: &[i32] = &[24, 23]; // EMFILE, ENFILE
    #[cfg(windows)]
    const CODES: &[i32] = &[4]; // ERROR_TOO_MANY_OPEN_FILES
    #[cfg(not(any(unix, windows)))]
    const CODES: &[i32] = &[];
    e.raw_os_error().is_some_and(|code| CODES.contains(&code))
}

/// Whether a chainstate failure is only the process being out of file handles
/// ([`is_out_of_file_handles`]): worth trying again later, not a reason to stop.
fn chain_out_of_file_handles(e: &ChainError) -> bool {
    matches!(e, ChainError::Storage(ltr_storage::StorageError::Io(io)) if is_out_of_file_handles(io))
}

/// Current Unix time in seconds: the node's clock, which is the system's unless a regtest node
/// was started with `--mocktime-offset` ([OPS-4]).
pub fn now() -> u64 {
    ops::shifted(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        ops::clock_offset(),
    )
}

/// Write `bytes` to `path` so that a crash leaves either the old or the new file, never a mix.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    // Windows cannot open a directory as a file (nor needs to: NTFS journals the rename).
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

impl Node {
    /// Open (or create) the node's data directory, lock it, load the chain and the saved mempool.
    pub fn open(config: NodeConfig) -> Result<Self, NodeError> {
        let params = ltr_consensus::params(config.network);
        Self::open_on(config, params)
    }

    /// [`Self::open`] on a private test network: `params` (`ltr_consensus::testkit::private_network`)
    /// in place of this release's for `config.network`. Tests only: the `testkit` feature is a
    /// dev-dependency's, so no program's build has this function.
    #[cfg(any(test, feature = "testkit"))]
    pub fn open_private(config: NodeConfig, params: &'static Params) -> Result<Self, NodeError> {
        Self::open_on(config, params)
    }

    fn open_on(config: NodeConfig, params: &'static Params) -> Result<Self, NodeError> {
        config.check()?;
        if config.clock_offset != 0 {
            ops::set_clock_offset(config.clock_offset);
            tracing::warn!(
                seconds = config.clock_offset,
                "the node's clock is shifted (--mocktime-offset, regtest only)"
            );
        }
        let dir = config.datadir.join(config.network.name());
        fs::create_dir_all(&dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(NodeError::Locked(dir)),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        Self::reindex_if_asked(&config, &dir, params)?;
        let chain = Chainstate::open(&dir, params, config.chain)?;
        tracing::info!(network = %config.network.name(), height = chain.height(), tip = %chain.tip().hash, "chainstate loaded");
        // [CHAIN-7]: damage found later, by whichever thread reads it (RPC, P2P, the mempool, an
        // index), wakes `Node::fatal`, which stops the node.
        let damage = Arc::clone(chain.damage());
        let fatal_notify = Arc::new(tokio::sync::Notify::new());
        {
            let notify = Arc::clone(&fatal_notify);
            damage.on_report(move |_| notify.notify_one());
        }
        if let Some(s) = chain.snapshot() {
            if config.txindex || config.blockfilterindex {
                return Err(NodeError::Config(format!(
                    "a UTXO snapshot (base height {}) is still being validated in the background \
                     (validated up to height {}); --txindex and --blockfilterindex need every \
                     block: start without them until getchainstates shows one chainstate",
                    s.base_height, s.validated_height
                )));
            }
            tracing::warn!(
                base = %s.base,
                base_height = s.base_height,
                validated_height = s.validated_height,
                "running on an assumed-valid UTXO snapshot; background validation in progress"
            );
        }
        if (config.txindex || config.blockfilterindex) && chain.has_pruned() {
            return Err(NodeError::Config(format!(
                "this data directory was pruned (blocks below height {} are deleted); \
                 --txindex and --blockfilterindex need every block: sync again from an empty data \
                 directory",
                chain.prune_height().unwrap_or(0)
            )));
        }
        if chain.is_pruning() {
            tracing::info!(
                target_bytes = chain.prune_target(),
                prune_height = chain.prune_height(),
                "pruning block files"
            );
        }
        let txindex = if config.txindex {
            Some(txindex::TxIndex::open(&dir)?)
        } else {
            None
        };
        let blockfilterindex = if config.blockfilterindex {
            Some(blockfilterindex::BlockFilterIndex::open(&dir)?)
        } else {
            None
        };
        let (events, _) = broadcast::channel(4096);
        let node = Self {
            params,
            dir,
            persist_mempool: config.persist_mempool,
            state: Mutex::new(State {
                chain,
                mempool: Mempool::new(config.mempool),
            }),
            events,
            changes: Mutex::new(ChangeCount::default()),
            changed: Condvar::new(),
            stopping: AtomicBool::new(false),
            fatal: Mutex::new(None),
            fatal_notify,
            damage,
            started: now(),
            unbroadcast: Mutex::new(BTreeSet::new()),
            txindex,
            blockfilterindex,
            left_ibd: AtomicBool::new(false),
            disk_usage: Mutex::new(None),
            _lock: lock,
        };
        node.note_tip(&node.state());
        if node.persist_mempool {
            node.load_mempool();
        }
        Ok(node)
    }

    /// `--reindex` ([CHAIN-7]): rebuild the chain database from the block files, under the data
    /// directory's lock and before anything opens the old database.
    fn reindex_if_asked(
        config: &NodeConfig,
        dir: &Path,
        params: &'static Params,
    ) -> Result<(), NodeError> {
        if config.reindex {
            ltr_chain::reindex(dir, params, config.chain.clone(), now(), &mut |_| Ok(()))?;
        }
        Ok(())
    }

    fn load_mempool(&self) {
        // [POL-12]: the fee history first, so it is in place whatever the mempool file holds.
        if let Ok(bytes) = fs::read(self.dir.join(FEE_ESTIMATES_FILE)) {
            if let Some(e) = ltr_mempool::FeeEstimator::decode(&bytes) {
                self.state().mempool.set_estimator(e);
            } else {
                tracing::warn!("ignoring unreadable fee history");
            }
        }
        let path = self.dir.join(MEMPOOL_FILE);
        let Ok(bytes) = fs::read(&path) else { return };
        match Mempool::parse_dump(&bytes) {
            Ok(txs) => {
                let total = txs.len();
                let mut st = self.state();
                let State { chain, mempool } = &mut *st;
                // [POL-11]: what waited past the expiry while the node was down stays out.
                let cutoff = now().saturating_sub(mempool.config().expiry_secs);
                let accepted = txs
                    .into_iter()
                    .filter(|(_, time)| *time >= cutoff)
                    .filter(|(tx, time)| mempool.accept(tx.clone(), chain, *time).is_ok())
                    .count();
                tracing::info!(accepted, total, "mempool loaded");
            }
            Err(e) => tracing::warn!(error = %e, "ignoring unreadable mempool file"),
        }
    }

    /// Consensus parameters.
    pub fn params(&self) -> &'static Params {
        self.params
    }

    /// The network.
    pub fn network(&self) -> Network {
        self.params.network
    }

    /// `<datadir>/<network>`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Start time (Unix seconds).
    pub fn started(&self) -> u64 {
        self.started
    }

    /// Whether the node is in its initial block download ([OPS-1]): its tip is more than
    /// [`ops::MAX_TIP_AGE`] older than the node's clock, or has less work than the network's
    /// minimum. Once the node has left it, it stays out until restart.
    ///
    /// The latch is set wherever the tip changes (and when the node opens), not only when this
    /// is asked: a node that reached a recent tip has left, whether or not anyone looked then.
    pub fn is_initial_block_download(&self) -> bool {
        if self.left_ibd.load(Ordering::Relaxed) {
            return false;
        }
        let st = self.state();
        self.note_tip(&st)
    }

    /// Set the [OPS-1] latch if the node is out of its initial block download with `st`'s tip;
    /// whether it is still in it. Called with the state locked, after every change of the tip.
    fn note_tip(&self, st: &State) -> bool {
        if self.left_ibd.load(Ordering::Relaxed) {
            return false;
        }
        let t = st.chain.tip();
        let ibd = ops::in_initial_download(
            t.header.time,
            t.chainwork,
            self.params.minimum_chain_work,
            now(),
        );
        if !ibd {
            self.left_ibd.store(true, Ordering::Relaxed);
        }
        ibd
    }

    /// Disk space of the node's directory and its filesystem ([OPS-1]). Walks the directory at
    /// most once per [`DISK_USAGE_TTL`]; in between it answers with the last walk's figures.
    pub fn disk_usage(&self) -> ops::DiskUsage {
        self.disk_usage_at(Instant::now(), || ops::disk_usage(&self.dir))
    }

    /// [`Node::disk_usage`] at `now`, with `walk` measuring the directory when the last
    /// measurement is [`DISK_USAGE_TTL`] old or older. Callers at the same moment wait for one
    /// walk rather than each making their own.
    fn disk_usage_at(&self, now: Instant, walk: impl FnOnce() -> ops::DiskUsage) -> ops::DiskUsage {
        let mut last = self
            .disk_usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((at, usage)) = *last
            && now.saturating_duration_since(at) < DISK_USAGE_TTL
        {
            return usage;
        }
        let usage = walk();
        *last = Some((now, usage));
        usage
    }

    /// Lock and access the state. A panic while holding the lock does not make the state
    /// unusable: every mutation leaves it consistent before it can panic.
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The transaction index, if the node keeps one.
    pub fn txindex(&self) -> Option<&txindex::TxIndex> {
        self.txindex.as_ref()
    }

    /// Keep the transaction index up to date until shutdown begins. Run it on its own thread; it
    /// returns at once if the node keeps no index.
    pub fn run_txindex(&self) {
        if let Some(index) = &self.txindex {
            self.follow("txindex", ltr_storage::Store::TxIndex, |n| {
                index.sync_step(n)
            });
        }
    }

    /// The compact block filter index ([P2P-20]), if the node keeps one.
    pub fn blockfilterindex(&self) -> Option<&blockfilterindex::BlockFilterIndex> {
        self.blockfilterindex.as_ref()
    }

    /// Keep the block filter index up to date until shutdown begins, like
    /// [`Node::run_txindex`].
    pub fn run_blockfilterindex(&self) {
        if let Some(index) = &self.blockfilterindex {
            self.follow("blockfilterindex", ltr_storage::Store::FilterIndex, |n| {
                index.sync_step(n)
            });
        }
    }

    /// Run an index's `step` until shutdown: at once while it is behind, then on each change.
    /// An index that fails stops the node; when its own database (`store`) is damaged, the
    /// message says to delete that index only, not the healthy chain. Running out of file
    /// handles is not a failure: the step is tried again shortly.
    fn follow(
        &self,
        name: &str,
        store: ltr_storage::Store,
        step: impl Fn(&Self) -> Result<bool, ChainError>,
    ) {
        let mut logged_sync = false;
        while !self.stopping.load(Ordering::Acquire) {
            let seen = self.change_count();
            match step(self) {
                Ok(false) => {}
                Ok(true) => {
                    if !logged_sync {
                        tracing::info!(height = self.state().chain.height(), "{name} synced");
                        logged_sync = true;
                    }
                    self.wait_for_change(seen, Duration::MAX, Duration::from_secs(60));
                }
                // Out of file handles: not fatal (check_fatal); the index tries again shortly.
                Err(e) if chain_out_of_file_handles(&e) => {
                    tracing::warn!(error = %e, "{name} is out of file handles; trying again shortly");
                    self.wait_for_change(self.change_count(), Duration::MAX, FILE_HANDLES_RETRY);
                }
                Err(e) => {
                    tracing::error!(error = %e, "{name} stopped");
                    // [CHAIN-7]: a storage failure of an index (a panic inside redb among them)
                    // ends the node, as one of the chainstate does. Damage found in the chain's
                    // own data says so (check_fatal); damage of the index's file, with the chain
                    // intact, names that file.
                    let index_damage = match &e {
                        ChainError::Storage(s) => s.is_damage(),
                        ChainError::Corrupt(_) => true,
                        _ => false,
                    };
                    if index_damage && self.damage.get().is_none() {
                        self.stop_fatally(format!(
                            "the {name} failed ({e}): shutting down; {}",
                            store.remedy()
                        ));
                    } else {
                        let _ = self.check_fatal::<()>(Err(e));
                    }
                    return;
                }
            }
        }
    }

    /// Subscribe to node events.
    pub fn subscribe(&self) -> broadcast::Receiver<NodeEvent> {
        self.events.subscribe()
    }

    fn emit(&self, events: Vec<NodeEvent>) {
        if events.is_empty() {
            return;
        }
        {
            let mut c = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            for e in &events {
                match e {
                    NodeEvent::TxAdded { .. } => c.mempool += 1,
                    NodeEvent::BlockConnected { .. } | NodeEvent::BlockDisconnected { .. } => {
                        c.chain += 1;
                    }
                }
            }
        }
        self.changed.notify_all();
        for e in events {
            // No subscribers is fine.
            let _ = self.events.send(e);
        }
    }

    /// The current change counts.
    pub fn change_count(&self) -> ChangeCount {
        *self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Block until the chain has changed since `seen`, or the mempool has changed and at least
    /// `mempool_delay` has passed, or `timeout` is up (the getblocktemplate long-poll).
    pub fn wait_for_change(&self, seen: ChangeCount, mempool_delay: Duration, timeout: Duration) {
        let start = Instant::now();
        let mut c = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let elapsed = start.elapsed();
            if c.chain != seen.chain
                || (c.mempool != seen.mempool && elapsed >= mempool_delay)
                || elapsed >= timeout
                || self.stopping.load(Ordering::Acquire)
            {
                return;
            }
            let wake = if c.mempool == seen.mempool {
                timeout.saturating_sub(elapsed)
            } else {
                mempool_delay
                    .saturating_sub(elapsed)
                    .min(timeout.saturating_sub(elapsed))
            };
            c = self
                .changed
                .wait_timeout(c, wake)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// A storage failure ends the node: the error is logged once, shutdown begins, and
    /// [`Node::fatal`] wakes the daemon to stop. Going on would retry the same write for every
    /// block peers send, thousands of times a second (found by the chaos devnet with a full disk).
    ///
    /// [CHAIN-7]: when the failure is damage to stored data, the message says so, and that a
    /// reindex is needed.
    ///
    /// The process being out of file handles (a block file cannot be opened) does not end the
    /// node: it passes once handles close. It is logged and returned, and the caller tries again
    /// later (peers send the block again, an index or background validation retries).
    fn check_fatal<T>(&self, result: Result<T, ChainError>) -> Result<T, ChainError> {
        if result.is_err() && self.check_damage() {
            return result;
        }
        match &result {
            Err(e) if chain_out_of_file_handles(e) => {
                tracing::warn!(
                    error = %e,
                    "out of file handles: the chainstate write is tried again later; raise the \
                     open-files limit if this repeats"
                );
            }
            Err(e @ (ChainError::Storage(_) | ChainError::Corrupt(_))) => {
                self.stop_fatally(format!(
                    "cannot write the chainstate ({e}): shutting down. Free disk space or repair \
                     the data directory, then restart"
                ));
            }
            _ => {}
        }
        result
    }

    /// As [`Node::check_fatal`], and a chain with more work that forks below the pruned blocks
    /// also ends the node ([CHAIN-5]): it cannot follow that chain, and running on would serve a
    /// chain the network has left.
    fn check_fatal_or_pruned<T>(&self, result: Result<T, ChainError>) -> Result<T, ChainError> {
        if let Err(e @ ChainError::Pruned(h)) = &result {
            // [CHAIN-6]: the same refusal for a chain forking below a UTXO snapshot's base.
            if self.state().chain.snapshot_base() == Some(*h) {
                self.stop_fatally(format!(
                    "a chain with more work forks below the UTXO snapshot's base {h}, which this \
                     node cannot follow before background validation completes: shutting down"
                ));
            } else {
                self.stop_fatally(format!(
                    "a chain with more work forks below this node's pruned blocks ({e}): shutting \
                     down"
                ));
            }
        }
        self.check_fatal(result)
    }

    /// If damage to stored data was found ([CHAIN-7]), stop on it; whether it was.
    fn check_damage(&self) -> bool {
        match self.damage.get() {
            Some(d) => {
                self.stop_fatally(format!(
                    "stored data is damaged ({d}): shutting down; {REINDEX_NEEDED}"
                ));
                true
            }
            None => false,
        }
    }

    /// Stop the node on a failure it cannot go on from, found outside the node (the P2P
    /// message handler failing, say): logged once, shutdown begins, [`Node::fatal`] returns.
    pub fn stop_on_fatal(&self, msg: String) {
        if !self.check_damage() {
            self.stop_fatally(msg);
        }
    }

    fn stop_fatally(&self, msg: String) {
        let mut fatal = self.fatal.lock().unwrap_or_else(PoisonError::into_inner);
        if fatal.is_none() {
            tracing::error!("{msg}");
            *fatal = Some(msg);
            drop(fatal);
            self.begin_shutdown();
            self.fatal_notify.notify_one();
        }
    }

    /// The failure that ended the node (storage, or a chain it cannot follow), if one did.
    /// Damage to stored data found by any reader ([CHAIN-7]) counts from the moment it is found.
    pub fn fatal_error(&self) -> Option<String> {
        self.check_damage();
        self.fatal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Wait for a failure that ends the node; returns its message.
    pub async fn fatal(&self) -> String {
        loop {
            if let Some(m) = self.fatal_error() {
                return m;
            }
            self.fatal_notify.notified().await;
        }
    }

    /// Whether shutdown has begun.
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Begin shutting down: every waiting long-poll returns now, and new ones return at once.
    pub fn begin_shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        // Under the lock, so a waiter cannot miss the wake-up between its check and its wait.
        let _c = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        self.changed.notify_all();
    }

    /// Validate and store a block; update the mempool for whatever changed.
    pub fn submit_block(&self, block: &Block) -> Result<BlockOutcome, ChainError> {
        let now = now();
        self.preverify_pow(std::slice::from_ref(&block.header), now);
        let mut st = self.state();
        let result = st.chain.process_block(block, now);
        let events = Self::after_chain_change(&mut st);
        self.note_tip(&st);
        drop(st);
        self.emit(events);
        self.check_fatal_or_pruned(result)
    }

    /// Validate and store block headers ahead of their blocks ([P2P-4]). The result is
    /// [`Chainstate::process_headers`]' for the whole of `headers`; they are taken in parts, each
    /// under a key ([POW-2]) whose own header is stored by then.
    pub fn submit_headers(&self, headers: &[BlockHeader]) -> Result<HeadersOutcome, ChainError> {
        let now = now();
        let mut out = HeadersOutcome::default();
        let mut known_invalid = None;
        let mut last: Option<BlockHash> = None;
        let mut rest = headers;
        while let Some(first) = rest.first() {
            if last.is_some_and(|l| l != first.prev_hash) {
                return Err(ChainError::NotAChain(first.hash()));
            }
            let n = self.preverify_pow(rest, now).max(1);
            let (part, later) = rest.split_at(n.min(rest.len()));
            let result = self.state().chain.process_headers(part, now);
            match self.check_fatal(result) {
                Ok(o) => {
                    out.new += o.new;
                    out.last = o.last.or(out.last);
                }
                // Does not end a batch: the headers after it are looked at too.
                Err(ChainError::KnownInvalid(h)) => {
                    known_invalid.get_or_insert(h);
                }
                Err(e) => return Err(e),
            }
            last = part.last().map(BlockHeader::hash);
            rest = later;
        }
        known_invalid.map_or(Ok(out), |h| Err(ChainError::KnownInvalid(h)))
    }

    /// Check the RandomX proof of work of the next part of `headers` ([`Chainstate::next_header_part`]) on every core
    /// without holding the state lock ([POW-3]): the chainstate then finds them verified and does not hash them under
    /// the lock. Returns the length of the part.
    fn preverify_pow(&self, headers: &[BlockHeader], now: u64) -> usize {
        let (n, items, params) = {
            let st = self.state();
            let (n, items) = st.chain.next_header_part(headers, now);
            (n, items, st.chain.params())
        };
        ltr_chain::verify_pow_batch(&items, params);
        n
    }

    /// Accept a transaction into the mempool. Its signatures are verified before the node lock is
    /// taken for that ([`Node::preverify_tx`]).
    pub fn submit_tx(&self, tx: Transaction) -> Result<Accepted, MempoolError> {
        let verified = self.preverify_tx(&tx)?;
        #[cfg(test)]
        if let Some(race) = tests::BEFORE_ACCEPT.with(std::cell::RefCell::take) {
            race(self);
        }
        let mut st = self.state();
        let State { chain, mempool } = &mut *st;
        let accepted = mempool.accept_verified(tx, chain, now(), verified.as_ref())?;
        drop(st);
        self.emit(vec![NodeEvent::TxAdded {
            txid: accepted.txid,
            wtxid: accepted.wtxid,
        }]);
        Ok(accepted)
    }

    /// Verify a transaction's signatures without holding the node lock ([POL-10]). The lock is held
    /// for the other checks before that, so only a transaction that would be accepted now is
    /// verified.
    ///
    /// This accepts nothing by itself: [`Mempool::accept_verified`] then makes every other check
    /// again under the lock, against the chain and the mempool as they are by then, and verifies
    /// the signatures again if what they must be valid for has changed. A failure here is final
    /// only if it has not.
    fn preverify_tx(&self, tx: &Transaction) -> Result<Option<Verified>, MempoolError> {
        let check = || {
            let st = self.state();
            let checked = st.mempool.check(tx, &st.chain)?;
            Ok::<_, MempoolError>((checked, st.chain.shared_sig_cache()))
        };
        let (checked, cache) = check()?;
        match checked.verify(tx, self.params.genesis_hash, &cache) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                let (again, _) = check()?;
                if again.spent == checked.spent && again.rules == checked.rules {
                    return Err(e.into());
                }
                Ok(None)
            }
        }
    }

    /// Submit a transaction from this node's own user (RPC `sendrawtransaction`): as
    /// [`Node::submit_tx`], and it joins the unbroadcast set, so the P2P layer announces it again
    /// until a peer fetches or announces it ([P2P-24]). Sending one that is already in the mempool
    /// puts it back in the set.
    pub fn submit_local_tx(&self, tx: Transaction) -> Result<Accepted, MempoolError> {
        let wtxid = tx.wtxid();
        let result = self.submit_tx(tx);
        if matches!(result, Ok(_) | Err(MempoolError::AlreadyInMempool)) {
            self.unbroadcast
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(wtxid);
        }
        result
    }

    /// The unbroadcast set ([P2P-24]), less what has left the mempool.
    pub fn unbroadcast(&self) -> Vec<Wtxid> {
        let st = self.state();
        let mut set = self
            .unbroadcast
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        set.retain(|w| st.mempool.get_by_wtxid(w).is_some());
        set.iter().copied().collect()
    }

    /// A peer fetched or announced `wtxid`: it has reached the network ([P2P-24]).
    pub fn broadcast_done(&self, wtxid: &Wtxid) {
        self.unbroadcast
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(wtxid);
    }

    /// `invalidateblock`.
    pub fn invalidate_block(&self, hash: BlockHash) -> Result<(), ChainError> {
        let mut st = self.state();
        let result = st.chain.invalidate_block(hash);
        let events = Self::after_chain_change(&mut st);
        self.note_tip(&st);
        drop(st);
        self.emit(events);
        self.check_fatal(result)
    }

    /// `reconsiderblock`.
    pub fn reconsider_block(&self, hash: BlockHash) -> Result<(), ChainError> {
        let mut st = self.state();
        let result = st.chain.reconsider_block(hash);
        let events = Self::after_chain_change(&mut st);
        self.note_tip(&st);
        drop(st);
        self.emit(events);
        self.check_fatal_or_pruned(result)
    }

    /// `dumptxoutset` ([CHAIN-6]): write the UTXO set at the tip to `path`. Holds the node lock
    /// while the file is written.
    pub fn dump_tx_out_set(&self, path: &Path) -> Result<DumpInfo, NodeError> {
        let result = self.state().chain.dump_utxo_set(path);
        self.check_snapshot_fatal(result)
    }

    /// As [`Node::check_fatal`], for snapshot operations ([CHAIN-6]).
    fn check_snapshot_fatal<T>(&self, result: Result<T, SnapshotError>) -> Result<T, NodeError> {
        if let Err(SnapshotError::Chain(e @ (ChainError::Storage(_) | ChainError::Corrupt(_)))) =
            &result
        {
            self.stop_fatally(format!(
                "cannot write the chainstate ({e}): shutting down. Free disk space or repair the \
                 data directory, then restart"
            ));
        }
        Ok(result?)
    }

    /// `loadtxoutset` ([CHAIN-6]): load a trusted UTXO snapshot as the active chainstate; blocks
    /// below its base are then validated by [`Node::run_background_validation`]. Holds the node
    /// lock while the file is read. The mempool is checked again against the new UTXO set.
    pub fn load_tx_out_set(&self, path: &Path) -> Result<SnapshotStatus, NodeError> {
        if self.txindex.is_some() || self.blockfilterindex.is_some() {
            return Err(NodeError::Config(
                "loadtxoutset cannot be used with --txindex or --blockfilterindex: they need every \
                 block, which a snapshot node does not have until background validation completes"
                    .into(),
            ));
        }
        let mut st = self.state();
        let result = st.chain.load_snapshot(path);
        if result.is_ok() {
            let State { chain, mempool } = &mut *st;
            let txs = Mempool::parse_dump(&mempool.dump()).unwrap_or_default();
            let mut fresh = Mempool::new(mempool.config().clone());
            fresh.set_estimator(mempool.estimator().clone());
            let total = txs.len();
            let kept = txs
                .into_iter()
                .filter(|(tx, time)| fresh.accept(tx.clone(), chain, *time).is_ok())
                .count();
            *mempool = fresh;
            tracing::info!(
                kept,
                total,
                "mempool checked against the snapshot's UTXO set"
            );
        }
        let events = Self::after_chain_change(&mut st);
        self.note_tip(&st);
        drop(st);
        self.emit(events);
        self.bump_chain_change();
        self.check_snapshot_fatal(result)
    }

    /// One round of background validation ([CHAIN-6]): up to `max` blocks below the snapshot's
    /// base, then the comparison at the base. A rejected snapshot stops the node with its
    /// message.
    pub fn background_validation_step(&self, max: u32) -> Result<BackgroundOutcome, ChainError> {
        let mut st = self.state();
        let result = st.chain.background_step(max);
        let events = Self::after_chain_change(&mut st);
        self.note_tip(&st);
        drop(st);
        self.emit(events);
        match &result {
            Ok(BackgroundOutcome::Rejected(msg)) => {
                self.bump_chain_change();
                self.stop_fatally(msg.clone());
            }
            Ok(BackgroundOutcome::Validated(_)) => self.bump_chain_change(),
            _ => {}
        }
        self.check_fatal(result)
    }

    /// Validate the blocks below a loaded UTXO snapshot's base until shutdown ([CHAIN-6]), a
    /// batch per hold of the node lock, waiting while the next block is not stored. Idles while
    /// no snapshot is loaded (one can be loaded at any time). Run it on its own thread.
    pub fn run_background_validation(&self) {
        let mut reported = 0_u32;
        while !self.is_stopping() {
            let seen = self.change_count();
            match self.background_validation_step(BACKGROUND_BATCH) {
                Ok(BackgroundOutcome::Progress(_)) => {
                    let at = self
                        .state()
                        .chain
                        .snapshot()
                        .map_or(0, |s| s.validated_height);
                    if at >= reported.saturating_add(10_000) {
                        tracing::info!(height = at, "background validation progress");
                        reported = at;
                    }
                }
                Ok(BackgroundOutcome::Validated(_)) => reported = 0,
                Ok(BackgroundOutcome::Waiting) => {
                    self.wait_for_change(seen, Duration::MAX, Duration::from_secs(1));
                }
                Ok(BackgroundOutcome::Idle) => {
                    self.wait_for_change(seen, Duration::MAX, Duration::from_secs(5));
                }
                Ok(BackgroundOutcome::Rejected(_)) => return,
                // Out of file handles: not fatal (check_fatal); try again shortly.
                Err(e) if chain_out_of_file_handles(&e) => {
                    self.wait_for_change(self.change_count(), Duration::MAX, FILE_HANDLES_RETRY);
                }
                Err(e) => {
                    tracing::error!(error = %e, "background validation stopped");
                    return;
                }
            }
        }
    }

    /// Count a change of the active chain that produced no block events (a snapshot loaded,
    /// validated or rejected), so long-polls build a new template.
    fn bump_chain_change(&self) {
        self.changes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .chain += 1;
        self.changed.notify_all();
    }

    /// Bring the mempool in line with the chain after blocks were connected or disconnected. A
    /// block that cannot be read (no file handle left, say) and those after it are left for the next
    /// call; background validation makes one every few seconds.
    fn after_chain_change(st: &mut State) -> Vec<NodeEvent> {
        let State { chain, mempool } = st;
        let changes = chain.take_events();
        let mut out = Vec::with_capacity(changes.len());
        let mut disconnected: Vec<BlockHash> = Vec::new();
        for (i, change) in changes.iter().enumerate() {
            let hash = match change {
                ChainEvent::Connected(h) => *h,
                ChainEvent::Disconnected(h) => {
                    disconnected.push(*h);
                    let height = chain.entry(h).map_or(0, |e| e.height);
                    out.push(NodeEvent::BlockDisconnected { hash: *h, height });
                    continue;
                }
            };
            let height = chain.entry(&hash).map_or(0, |e| e.height);
            match read_for_mempool(chain, &hash) {
                Ok(Some(block)) => {
                    mempool.remove_for_block(&block, height);
                    out.push(NodeEvent::BlockConnected { hash, height });
                }
                Ok(None) => {}
                Err(OutOfFileHandles) => {
                    chain.return_events(changes.get(i..).unwrap_or_default().to_vec());
                    break;
                }
            }
        }
        if !disconnected.is_empty() {
            let later = Self::offer_disconnected(chain, mempool, &disconnected, &mut out);
            if !later.is_empty() {
                // Announced with their transactions, by the call that reads them.
                out.retain(|e| {
                    !matches!(e, NodeEvent::BlockDisconnected { hash, .. } if later.contains(hash))
                });
                chain.return_events(later.into_iter().map(ChainEvent::Disconnected).collect());
            }
        }
        let expired = mempool.expire(now());
        if !expired.is_empty() {
            tracing::info!(
                count = expired.len(),
                "expired mempool transactions dropped"
            );
        }
        out
    }

    /// Offer the mempool the transactions of the blocks that left the chain (`disconnected`, tip first) and
    /// then its own again ([POL-9]). One block is in memory at a time, and past [`MAX_REOFFERED_BLOCKS`] none
    /// is read. Returns the blocks left for the next call, tip first: from the first one that could not be
    /// read for want of a file handle on.
    fn offer_disconnected(
        chain: &Chainstate,
        mempool: &mut Mempool,
        disconnected: &[BlockHash],
        out: &mut Vec<NodeEvent>,
    ) -> Vec<BlockHash> {
        let offered = if disconnected.len() > MAX_REOFFERED_BLOCKS {
            tracing::warn!(
                blocks = disconnected.len(),
                "a deep reorganisation: the transactions of the blocks left are not offered to the mempool again"
            );
            &[]
        } else {
            disconnected
        };
        // Disconnected tip first; offered oldest first, so that parents precede children.
        let mut unread = 0;
        let mut blocks = offered.iter().enumerate().rev();
        let txs = std::iter::from_fn(|| {
            let (i, hash) = blocks.next()?;
            if unread > 0 {
                return None;
            }
            let Ok(block) = read_for_mempool(chain, hash) else {
                unread = i + 1;
                return None;
            };
            Some(block.map_or_else(Vec::new, |b| b.txs))
        });
        let r = mempool.resubmit_after_reorg(txs.flatten(), chain, now());
        tracing::info!(
            restored = r.restored.len(),
            kept = r.kept,
            "mempool updated after reorg"
        );
        out.extend(r.restored.into_iter().map(|a| NodeEvent::TxAdded {
            txid: a.txid,
            wtxid: a.wtxid,
        }));
        offered.get(..unread).unwrap_or_default().to_vec()
    }

    /// Mine `count` blocks on the tip paying `payee` (meant for regtest, where a nonce is found
    /// almost immediately). Gives up on a block after `max_tries` nonces.
    pub fn generate(
        &self,
        count: u32,
        payee: &OutputLock,
        max_tries: u64,
    ) -> Result<Vec<BlockHash>, NodeError> {
        let mut hashes = Vec::with_capacity(count as usize);
        for i in 0..count {
            let template = mining::template(&self.state(), now());
            let mut extra = template.height.to_le_bytes().to_vec();
            extra.extend_from_slice(&i.to_le_bytes());
            let mut block = mining::assemble(&template, payee, &extra);
            if !mining::solve(&mut block.header, &template.seed_hash, max_tries) {
                return Err(NodeError::NotSolved(max_tries));
            }
            self.submit_block(&block)?;
            hashes.push(block.hash());
        }
        Ok(hashes)
    }

    /// Write the mempool to disk.
    pub fn save_mempool(&self) -> io::Result<()> {
        let (bytes, history) = {
            let st = self.state();
            (st.mempool.dump(), st.mempool.estimator().encode())
        };
        write_atomic(&self.dir.join(MEMPOOL_FILE), &bytes)?;
        write_atomic(&self.dir.join(FEE_ESTIMATES_FILE), &history)
    }

    /// The fee rate (units/vB) for confirmation within `target` blocks, and where it came from:
    /// the confirmation history ([POL-12]) when it has enough data, else the mempool as it is now.
    pub fn estimate_fee(&self, target: u32) -> (u64, &'static str) {
        let st = self.state();
        match st.mempool.estimate_from_history(target, st.chain.height()) {
            Some(r) => (r, "history"),
            None => (
                st.mempool
                    .estimate_fee_rate(target, self.params.max_block_weight),
                "mempool",
            ),
        }
    }

    /// Flush the chainstate and save the mempool. Call before exit.
    ///
    /// [CHAIN-7]: after a fatal error (a failed write, damage found in the stored data) the
    /// chainstate is not written again: what is on disk is a complete earlier state, and the next
    /// start connects the stored blocks above it.
    pub fn shutdown(&self) -> Result<(), NodeError> {
        self.begin_shutdown();
        if self.fatal_error().is_some() {
            tracing::warn!("not writing the chainstate after the fatal error above");
        } else {
            self.state().chain.flush()?;
        }
        if self.persist_mempool {
            self.save_mempool()?;
        }
        tracing::info!("node state saved");
        Ok(())
    }
}

/// No file handle was left to read a block: the mempool update goes on at the next call.
struct OutOfFileHandles;

/// The block `hash` for the mempool update. Only a shortage of file handles passes by itself: any other
/// error, or a block without data, costs this block's update (`None`), not those of the others.
fn read_for_mempool(
    chain: &Chainstate,
    hash: &BlockHash,
) -> Result<Option<Block>, OutOfFileHandles> {
    match read_changed_block(chain, hash) {
        Ok(Some(b)) => Ok(Some(b)),
        Ok(None) => {
            tracing::error!(block = %hash, "no data for a block of the mempool update");
            Ok(None)
        }
        Err(e) if chain_out_of_file_handles(&e) => {
            tracing::error!(block = %hash, error = %e, "cannot read a block for the mempool update: it is made later");
            Err(OutOfFileHandles)
        }
        Err(e) => {
            tracing::error!(block = %hash, error = %e, "cannot read a block for the mempool update");
            Ok(None)
        }
    }
}

/// Read a block the active chain gained or lost. Unit tests can make it fail.
fn read_changed_block(chain: &Chainstate, hash: &BlockHash) -> Result<Option<Block>, ChainError> {
    #[cfg(test)]
    if let Some(code) = tests::READ_FAILS_WITH.with(std::cell::Cell::take) {
        return Err(ChainError::Storage(ltr_storage::StorageError::Io(
            io::Error::from_raw_os_error(code),
        )));
    }
    chain.read_block(hash)
}

#[cfg(test)]
mod tests;
