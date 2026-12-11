//! `ltr-explorer`: a block explorer for one node (`docs/EXPLORER.md`). It follows the node over
//! JSON-RPC into its own index and serves the web app and a JSON API from one origin.
#![forbid(unsafe_code)]

pub mod api;
pub mod broadcast;
pub mod error;
pub mod index;
pub mod insights;
pub mod node;
pub mod queries;
pub mod region;
pub mod serve;
pub mod stats;
pub mod sync;
pub mod wallet;

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use ltr_consensus::Params;
use ltr_primitives::{BlockHash, Transaction, Txid};
use serde_json::Value;
use tokio::sync::broadcast as chan;

pub use error::{ExplorerError, Result};
use index::Index;
use node::NodeClient;

/// The default port: the network's RPC port plus three (main 47335, devnet 47435, regtest 47535).
pub const fn default_port(network: ltr_primitives::Network) -> u16 {
    network.default_rpc_port() + 3
}

/// A network's name in what people read (messages, not the API's fields): the public test
/// network, whose identifier `devnet` the API keeps, is called testnet.
pub fn shown_name(network: ltr_primitives::Network) -> &'static str {
    match network {
        ltr_primitives::Network::Devnet => ltr_primitives::network::TESTNET_NAME,
        n => n.name(),
    }
}

/// Blocks the explorer undoes at most in one reorganisation, unless told otherwise
/// (`--max-reorg`). A node that leaves the indexed chain further down is refused: without this
/// bound, a node could undo the whole index and serve a cheaply mined chain from block 1.
pub const DEFAULT_MAX_REORG: u32 = 100;

/// What the explorer tells browsers about (`/api/events`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A block was indexed; the tip is now this.
    Block {
        /// Height.
        height: u32,
        /// Hash.
        hash: BlockHash,
    },
    /// Blocks were undone; the chain now forks off after this height.
    Reorg {
        /// The fork point.
        height: u32,
    },
    /// The mempool changed.
    Mempool {
        /// Transactions in it.
        count: usize,
        /// Their total virtual size.
        vsize: u64,
    },
}

/// A mempool transaction.
#[derive(Clone, Debug)]
pub struct MempoolTx {
    /// The transaction.
    pub tx: Arc<Transaction>,
    /// Fee (units).
    pub fee: u64,
    /// Virtual size.
    pub vsize: u64,
    /// When the node accepted it.
    pub time: u64,
    /// What it pays to and spends from each address, once worked out ([`MempoolView::new`]);
    /// kept from one mempool refresh to the next while complete.
    pub(crate) effects: Option<Arc<TxEffects>>,
}

impl MempoolTx {
    /// A transaction the node reports, with its fee, virtual size and arrival time.
    pub fn new(tx: Arc<Transaction>, fee: u64, vsize: u64, time: u64) -> Self {
        Self {
            tx,
            fee,
            vsize,
            time,
            effects: None,
        }
    }
}

/// What one mempool transaction does to each address it touches.
#[derive(Debug, Default)]
pub(crate) struct TxEffects {
    /// Per address: paid to it and spent from it (units).
    by_addr: Vec<(index::AddrKey, u64, u64)>,
    /// False when an input's output was not known (neither indexed nor in the mempool) when
    /// this was worked out: it is worked out again at the next refresh.
    complete: bool,
}

/// A mempool transaction as an address page lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingTx {
    /// Its txid.
    pub txid: Txid,
    /// When the node accepted it.
    pub time: u64,
    /// Paid to the address (units).
    pub received: u64,
    /// Spent from the address (units).
    pub sent: u64,
}

/// The node's mempool as last seen, with what the API reads from it worked out once per
/// refresh rather than per request: the order it is listed in, the totals, the fee-rate
/// histogram, which transaction spends each output, and each address's transactions.
#[derive(Clone, Debug, Default)]
pub struct MempoolView {
    /// By txid.
    pub txs: HashMap<Txid, MempoolTx>,
    /// Newest first, then by txid.
    newest: Vec<Txid>,
    vsize: u64,
    fees: u64,
    /// Per [`queries::FEE_BUCKETS`] floor: transactions and their virtual size.
    histogram: Vec<(u64, u64, u64)>,
    /// The mempool transaction spending each output: its txid and input index.
    spenders: HashMap<ltr_primitives::OutPoint, (Txid, usize)>,
    /// Each address's mempool transactions, newest first.
    by_addr: HashMap<index::AddrKey, Vec<PendingTx>>,
    /// Transactions whose effects could not be worked out whole.
    incomplete: usize,
}

impl MempoolView {
    /// The view of `txs`. Each transaction's effects on addresses are kept when already worked
    /// out whole, and otherwise worked out here: an input's output is looked up in the mempool,
    /// then with `indexed` (the explorer's index).
    pub fn new(
        mut txs: HashMap<Txid, MempoolTx>,
        mut indexed: impl FnMut(
            &ltr_primitives::OutPoint,
        ) -> Result<Option<(u64, ltr_primitives::OutputLock)>>,
    ) -> Result<Self> {
        let mut todo = Vec::new();
        for (txid, m) in &txs {
            if !m.effects.as_ref().is_some_and(|e| e.complete) {
                todo.push(*txid);
            }
        }
        for txid in todo {
            let Some(tx) = txs.get(&txid).map(|m| Arc::clone(&m.tx)) else {
                continue;
            };
            let effects = Arc::new(Self::effects(&tx, &txs, &mut indexed)?);
            if let Some(m) = txs.get_mut(&txid) {
                m.effects = Some(effects);
            }
        }
        let mut newest: Vec<(u64, Txid)> = txs.iter().map(|(t, m)| (m.time, *t)).collect();
        newest.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let newest: Vec<Txid> = newest.into_iter().map(|(_, t)| t).collect();
        let mut histogram: Vec<(u64, u64, u64)> =
            queries::FEE_BUCKETS.iter().map(|b| (*b, 0, 0)).collect();
        let (mut vsize, mut fees, mut incomplete) = (0u64, 0u64, 0usize);
        let mut spenders = HashMap::new();
        let mut by_addr: HashMap<index::AddrKey, Vec<PendingTx>> = HashMap::new();
        for txid in &newest {
            let Some(m) = txs.get(txid) else { continue };
            vsize = vsize.saturating_add(m.vsize);
            fees = fees.saturating_add(m.fee);
            let rate = m.fee / m.vsize.max(1);
            if let Some(bucket) = histogram
                .iter_mut()
                .rev()
                .find(|(floor, _, _)| rate >= *floor)
            {
                bucket.1 = bucket.1.saturating_add(1);
                bucket.2 = bucket.2.saturating_add(m.vsize);
            }
            for (n, i) in m.tx.inputs.iter().enumerate() {
                spenders.insert(i.prevout, (*txid, n));
            }
            if let Some(e) = &m.effects {
                if !e.complete {
                    incomplete = incomplete.saturating_add(1);
                }
                for (key, received, sent) in &e.by_addr {
                    if *received > 0 || *sent > 0 {
                        by_addr.entry(*key).or_default().push(PendingTx {
                            txid: *txid,
                            time: m.time,
                            received: *received,
                            sent: *sent,
                        });
                    }
                }
            }
        }
        Ok(Self {
            txs,
            newest,
            vsize,
            fees,
            histogram,
            spenders,
            by_addr,
            incomplete,
        })
    }

    /// What `tx` pays to and spends from each address.
    fn effects(
        tx: &Transaction,
        pool: &HashMap<Txid, MempoolTx>,
        indexed: &mut impl FnMut(
            &ltr_primitives::OutPoint,
        ) -> Result<Option<(u64, ltr_primitives::OutputLock)>>,
    ) -> Result<TxEffects> {
        let mut by_addr: HashMap<index::AddrKey, (u64, u64)> = HashMap::new();
        for o in &tx.outputs {
            let e = by_addr.entry(index::addr_key(&o.lock)).or_default();
            e.0 = e.0.saturating_add(o.value.units());
        }
        let mut complete = true;
        if !tx.is_coinbase() {
            for i in &tx.inputs {
                let parent = pool
                    .get(&i.prevout.txid)
                    .and_then(|p| {
                        usize::try_from(i.prevout.vout)
                            .ok()
                            .and_then(|n| p.tx.outputs.get(n))
                    })
                    .map(|o| (o.value.units(), o.lock.clone()));
                let spent = match parent {
                    Some(p) => Some(p),
                    None => indexed(&i.prevout)?,
                };
                match spent {
                    Some((value, lock)) => {
                        let e = by_addr.entry(index::addr_key(&lock)).or_default();
                        e.1 = e.1.saturating_add(value);
                    }
                    None => complete = false,
                }
            }
        }
        Ok(TxEffects {
            by_addr: by_addr.into_iter().map(|(k, (r, s))| (k, r, s)).collect(),
            complete,
        })
    }

    /// Total virtual size.
    pub fn vsize(&self) -> u64 {
        self.vsize
    }

    /// Total fees (units).
    pub fn fees(&self) -> u64 {
        self.fees
    }

    /// Transactions newest first (then by txid), with their txids.
    pub fn newest(&self) -> impl Iterator<Item = (&Txid, &MempoolTx)> {
        self.newest
            .iter()
            .filter_map(|t| self.txs.get(t).map(|m| (t, m)))
    }

    /// Per fee-rate bucket floor (units/vB): transactions and their virtual size.
    pub fn histogram(&self) -> &[(u64, u64, u64)] {
        &self.histogram
    }

    /// The mempool transaction spending `op`, and its input index.
    pub fn spender(&self, op: &ltr_primitives::OutPoint) -> Option<(Txid, usize)> {
        self.spenders.get(op).copied()
    }

    /// The mempool transactions paying to or spending from the address `key`, newest first.
    pub fn of_address(&self, key: &index::AddrKey) -> &[PendingTx] {
        self.by_addr.get(key).map_or(&[], Vec::as_slice)
    }

    /// Whether some transaction's effects could not be worked out whole.
    pub fn incomplete(&self) -> bool {
        self.incomplete > 0
    }
}

/// A small bounded cache: the oldest insertion goes first.
pub struct Cache<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
    capacity: usize,
}

impl<K: Eq + Hash + Clone, V: Clone> Cache<K, V> {
    /// A cache of at most `capacity` entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// A cached value.
    pub fn get(&self, k: &K) -> Option<V> {
        self.map.get(k).cloned()
    }

    /// Cache a value.
    pub fn put(&mut self, k: K, v: V) {
        if self.map.insert(k.clone(), v).is_none() {
            self.order.push_back(k);
            while self.order.len() > self.capacity {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }

    /// Entries cached.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Everything the explorer shares between its sync thread and its HTTP handlers.
pub struct Explorer {
    /// Network parameters.
    pub params: &'static Params,
    /// The index.
    pub index: Index,
    /// The node.
    pub node: NodeClient,
    /// The mempool as last read, and when (this machine's clock, Unix seconds; `None`: never).
    mempool: RwLock<(Arc<MempoolView>, Option<u64>)>,
    /// Per-block transaction summaries (immutable once a block exists).
    pub(crate) block_cache: Mutex<Cache<BlockHash, Arc<Vec<queries::TxSummary>>>>,
    /// Confirmed transactions (immutable).
    pub(crate) tx_cache: Mutex<Cache<Txid, Arc<Transaction>>>,
    events: chan::Sender<Event>,
    synced: AtomicBool,
    node_height: AtomicU32,
    /// Why the last block offered by the node was refused, while it is still refused.
    rejected: Mutex<Option<String>>,
    /// Who runs this explorer, as the operator wrote it (`--operator`).
    operator: String,
    /// Blocks undone at most in one reorganisation.
    max_reorg: u32,
    /// Insight answers by (tip, request), valid as long as the tip is.
    pub(crate) insight_cache: Mutex<Cache<(BlockHash, u32), Arc<Value>>>,
    /// The node's UTXO set totals, as last fetched.
    pub(crate) node_utxo: Mutex<Option<insights::NodeUtxo>>,
    pub(crate) node_utxo_fetching: AtomicBool,
    /// When the node's UTXO set was last asked for, whether the answer came or not.
    pub(crate) node_utxo_attempt: Mutex<Option<std::time::Instant>>,
    /// How often the node's UTXO set is fetched at most (`None`: never).
    pub(crate) node_utxo_interval: Option<Duration>,
    /// Queries answered at once ([`DEFAULT_MAX_QUERIES`]); a request waits at most
    /// `query_wait` for its turn, then is answered 503.
    pub(crate) queries: Arc<tokio::sync::Semaphore>,
    pub(crate) query_wait: Duration,
    /// The wallet service (`--wallet-api`), when on.
    wallet: Option<wallet::WalletService>,
    /// The country file behind `/api/region` (`--region-db`), when given.
    region: Option<region::Region>,
}

/// API queries (anything but `/api/health`) answered at once by default: each runs on a
/// blocking thread and reads the index, and some ask the node.
pub const DEFAULT_MAX_QUERIES: usize = 32;
/// How long a query waits for its turn by default before it is answered 503.
pub const DEFAULT_QUERY_WAIT: Duration = Duration::from_secs(5);

impl Explorer {
    /// An explorer over `index`, following `node`.
    pub fn new(params: &'static Params, index: Index, node: NodeClient) -> Self {
        let (events, _) = chan::channel(256);
        Self {
            params,
            index,
            node,
            mempool: RwLock::new((Arc::new(MempoolView::default()), None)),
            block_cache: Mutex::new(Cache::new(64)),
            tx_cache: Mutex::new(Cache::new(1024)),
            events,
            synced: AtomicBool::new(false),
            node_height: AtomicU32::new(0),
            rejected: Mutex::new(None),
            operator: String::new(),
            max_reorg: DEFAULT_MAX_REORG,
            insight_cache: Mutex::new(Cache::new(16)),
            node_utxo: Mutex::new(None),
            node_utxo_fetching: AtomicBool::new(false),
            node_utxo_attempt: Mutex::new(None),
            node_utxo_interval: Some(insights::DEFAULT_NODE_UTXO_CHECK),
            queries: Arc::new(tokio::sync::Semaphore::new(DEFAULT_MAX_QUERIES)),
            query_wait: DEFAULT_QUERY_WAIT,
            wallet: None,
            region: None,
        }
    }

    /// Serve the wallet service (`/api/wallet/v1/…`, [`wallet`]).
    #[must_use]
    pub fn with_wallet_api(mut self, service: wallet::WalletService) -> Self {
        self.wallet = Some(service);
        self
    }

    /// The wallet service, when on.
    pub fn wallet(&self) -> Option<&wallet::WalletService> {
        self.wallet.as_ref()
    }

    /// Answer `/api/region` from this country file ([`region`]).
    #[must_use]
    pub fn with_region(mut self, region: region::Region) -> Self {
        self.region = Some(region);
        self
    }

    /// The country file, when given.
    pub fn region(&self) -> Option<&region::Region> {
        self.region.as_ref()
    }

    /// Answer at most `n` API queries at once (at least 1); a request waits at most `wait` for
    /// its turn, then is answered 503 with `Retry-After` (default [`DEFAULT_MAX_QUERIES`],
    /// [`DEFAULT_QUERY_WAIT`]).
    #[must_use]
    pub fn with_max_queries(mut self, n: usize, wait: Duration) -> Self {
        self.queries = Arc::new(tokio::sync::Semaphore::new(n.max(1)));
        self.query_wait = wait;
        self
    }

    /// Ask the node for its UTXO set totals (for the supply check) at most every `interval`,
    /// and only when the explorer's tip has moved; `None` never asks (default: 10 minutes).
    #[must_use]
    pub fn with_node_utxo_check(mut self, interval: Option<Duration>) -> Self {
        self.node_utxo_interval = interval;
        self
    }

    /// Undo at most `blocks` blocks in one reorganisation (default [`DEFAULT_MAX_REORG`]).
    #[must_use]
    pub fn with_max_reorg(mut self, blocks: u32) -> Self {
        self.max_reorg = blocks;
        self
    }

    /// Blocks undone at most in one reorganisation.
    pub fn max_reorg(&self) -> u32 {
        self.max_reorg
    }

    /// Name who runs this explorer, for the notice every page shows.
    #[must_use]
    pub fn with_operator(mut self, operator: impl Into<String>) -> Self {
        self.operator = operator.into();
        self
    }

    /// Who runs this explorer (empty when not given).
    pub fn operator(&self) -> &str {
        &self.operator
    }

    /// Why the node's next block is refused, if it is.
    pub fn rejected(&self) -> Option<String> {
        self.rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_rejected(&self, why: Option<String>) {
        *self.rejected.lock().unwrap_or_else(PoisonError::into_inner) = why;
    }

    /// The network.
    pub fn network(&self) -> ltr_primitives::Network {
        self.params.network
    }

    /// The mempool as last seen.
    pub fn mempool(&self) -> Arc<MempoolView> {
        self.mempool_read().0
    }

    /// The mempool as last seen, and when it was read from the node (`None`: not yet).
    pub fn mempool_read(&self) -> (Arc<MempoolView>, Option<u64>) {
        let m = self.mempool.read().unwrap_or_else(PoisonError::into_inner);
        (Arc::clone(&m.0), m.1)
    }

    pub(crate) fn set_mempool(&self, view: Arc<MempoolView>) {
        *self.mempool.write().unwrap_or_else(PoisonError::into_inner) =
            (view, Some(sync::unix_now()));
    }

    /// Subscribe to events.
    pub fn subscribe(&self) -> chan::Receiver<Event> {
        self.events.subscribe()
    }

    pub(crate) fn emit(&self, e: Event) {
        // No subscribers is fine.
        let _ = self.events.send(e);
    }

    /// True once the index has caught up with the node.
    pub fn is_synced(&self) -> bool {
        self.synced.load(Ordering::Relaxed)
    }

    pub(crate) fn set_synced(&self, synced: bool, node_height: u32) {
        self.synced.store(synced, Ordering::Relaxed);
        self.node_height.store(node_height, Ordering::Relaxed);
    }

    /// The node's height when last seen.
    pub fn node_height(&self) -> u32 {
        self.node_height.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Cache, MempoolTx, MempoolView, index, shown_name};
    use ltr_primitives::{
        Amount, Network, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
    };
    use std::collections::HashMap;
    use std::sync::Arc;

    fn lock(n: u8) -> OutputLock {
        OutputLock {
            version: 1,
            program: vec![n; 32],
        }
    }

    fn tx(spends: &[OutPoint], pays: &[(u8, u64)]) -> Transaction {
        Transaction {
            version: 2,
            inputs: spends
                .iter()
                .map(|p| TxIn {
                    prevout: *p,
                    sequence: 0,
                    witness: Witness::default(),
                })
                .collect(),
            outputs: pays
                .iter()
                .map(|(l, v)| TxOut {
                    value: Amount::from_units(*v),
                    lock: lock(*l),
                })
                .collect(),
            lock_time: 0,
        }
    }

    #[test]
    fn the_mempool_view_is_worked_out_once_per_refresh() {
        // Review finding M11: every address page scanned the whole mempool (and looked up
        // every input), every transaction page scanned it for spenders, and the mempool list
        // hashed transactions inside its sort. The view now holds all of it, and a refresh
        // keeps what it worked out before.
        let confirmed = OutPoint::new(Txid(ltr_crypto::Hash256::from_bytes([7; 32])), 0);
        let parent = tx(&[confirmed], &[(1, 60), (2, 30)]);
        let pid = parent.txid();
        let child = tx(&[OutPoint::new(pid, 1)], &[(3, 25)]);
        let cid = child.txid();
        let orphan = tx(
            &[OutPoint::new(
                Txid(ltr_crypto::Hash256::from_bytes([9; 32])),
                0,
            )],
            &[(1, 5)],
        );
        let oid = orphan.txid();
        let mut txs = HashMap::new();
        txs.insert(pid, MempoolTx::new(Arc::new(parent), 10, 100, 1_000));
        txs.insert(cid, MempoolTx::new(Arc::new(child), 5, 100, 2_000));
        txs.insert(oid, MempoolTx::new(Arc::new(orphan), 1, 100, 1_500));
        let mut lookups = 0;
        let view = MempoolView::new(txs, |op| {
            lookups += 1;
            Ok((*op == confirmed).then(|| (100, lock(2))))
        })
        .unwrap();
        assert_eq!(
            lookups, 2,
            "the confirmed output and the unknown one; the parent is in the pool"
        );
        assert_eq!(
            view.newest().map(|(t, _)| *t).collect::<Vec<_>>(),
            [cid, oid, pid]
        );
        assert_eq!((view.vsize(), view.fees()), (300, 16));
        assert_eq!(view.spender(&OutPoint::new(pid, 1)), Some((cid, 0)));
        assert_eq!(view.spender(&confirmed), Some((pid, 0)));
        assert_eq!(view.spender(&OutPoint::new(pid, 0)), None);
        // Lock 2 received 30 in the parent and spent 100 (confirmed) there, and spent the 30
        // in the child.
        let two = view.of_address(&index::addr_key(&lock(2)));
        assert_eq!(
            two.iter()
                .map(|p| (p.txid, p.received, p.sent))
                .collect::<Vec<_>>(),
            [(cid, 0, 30), (pid, 30, 100)]
        );
        assert_eq!(view.of_address(&index::addr_key(&lock(3)))[0].received, 25);
        assert_eq!(view.of_address(&index::addr_key(&lock(4))), []);
        assert!(view.incomplete(), "the orphan's input is unknown");
        assert_eq!(view.histogram().iter().map(|h| h.1).sum::<u64>(), 3);

        // The next refresh keeps the complete effects and looks up only what was missing.
        let again = view.txs.clone();
        let mut lookups = 0;
        let next = MempoolView::new(again, |op| {
            lookups += 1;
            Ok((*op == confirmed).then(|| (100, lock(2))))
        })
        .unwrap();
        assert_eq!(lookups, 1, "only the orphan's input, looked up again");
        assert_eq!(next.of_address(&index::addr_key(&lock(2))).len(), 2);
    }

    #[test]
    fn devnet_is_shown_as_testnet() {
        assert_eq!(shown_name(Network::Devnet), "testnet");
        assert_eq!(shown_name(Network::Main), "main");
        assert_eq!(shown_name(Network::Regtest), "regtest");
    }

    #[test]
    fn cache_is_bounded() {
        let mut c = Cache::new(2);
        c.put(1, "a");
        c.put(2, "b");
        c.put(1, "a2"); // replacing does not reorder or grow
        c.put(3, "c");
        assert_eq!(c.len(), 2);
        assert_eq!(c.get(&1), None);
        assert_eq!(c.get(&2), Some("b"));
        assert_eq!(c.get(&3), Some("c"));
    }
}
