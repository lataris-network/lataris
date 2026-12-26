//! The real Lataris side: a node (a [`LatarisNode`]) and a wallet (a [`LatarisWallet`]), with
//! policy-tree outputs as the consensus code defines them (`ltr_primitives::ptree`, [PT-*]).
//!
//! The node is the one trusted source (design §6: the local node on desktop). Blocks are read
//! whole and indexed for every policy-tree output and every spend of one (from a start height:
//! the wallet's birth, or genesis); the mempool is read on every call. [`RpcNode`] reads
//! `latarisd` over JSON-RPC; the apps read their wallet service's own node.
//!
//! The wallet funds the swap's lock and receives claims and refunds: the apps' own wallet (a
//! [`LatarisWallet`] over its PSLT machinery, `ltr-wallet-api`), or for the maker kit a single
//! P2PQH key ([`NodeLataris::new`]: its seed's first receive key). Leaf spends are assembled and
//! finished as PSLTs ([WAL-4] records 3 and 4): every signature, the leaf's locks and the preimage
//! are checked ([`Pslt::finalize_with`]) before anything is broadcast.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use ltr_crypto::TX_SIGNING_CONTEXT;
use ltr_crypto::hash::Hash256;
use ltr_crypto::mldsa::SecretKey;
use ltr_primitives::encode::Encode;
use ltr_primitives::lock::{LockKind, VERSION_POLICY_TREE};
use ltr_primitives::ptree::{PolicyLeaf, fold_path, leaf_hash, tree_message};
use ltr_primitives::{
    Address, Amount, Block, BlockHash, Network, OutPoint, OutputLock, SEQUENCE_FINAL, SighashCache,
    Transaction, TxIn, TxOut, Witness, decode,
};
use ltr_wallet::{OutputRole, Pslt, TreeInput};
use serde_json::{Value, json};

use crate::chain::ChainTip;
use crate::error::{Result, SwapError};
use crate::http::JsonRpc;
use crate::lataris::bump::LockChild;
use crate::lataris::{
    CarrierTx, LatarisChain, LeafSpendPlan, LtrOutPoint, LtrOutput, LtrSpend, MEMO_LEN,
    PreparedSpend, RawLtrTx,
};

/// What the index reads of a Lataris node, and the broadcast.
pub trait LatarisNode: Send + Sync {
    /// The tip, with its median time past.
    fn tip(&self) -> Result<ChainTip>;
    /// Whether the node has every block it knows of. The apps' own light client is taken to be at its
    /// tip.
    fn at_tip(&self) -> Result<bool> {
        Ok(true)
    }
    /// The tip's height.
    fn height(&self) -> Result<u64>;
    /// The hash of the active chain's block at `height`.
    fn block_hash(&self, height: u64) -> Result<Option<[u8; 32]>>;
    /// The block `hash`.
    fn block(&self, hash: &[u8; 32]) -> Result<Block>;
    /// The mempool's txids.
    fn mempool(&self) -> Result<Vec<[u8; 32]>>;
    /// A mempool transaction.
    fn mempool_tx(&self, txid: &[u8; 32]) -> Result<Option<Transaction>>;
    /// Send `tx` (one already known is not an error).
    fn broadcast(&self, tx: &RawLtrTx) -> Result<()>;
    /// Send `tx` again, to as many peers as the node reaches (a light client: every peer).
    fn rebroadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.broadcast(tx)
    }
}

/// The wallet that funds a swap's lock and receives its claims and refunds.
pub trait LatarisWallet: Send + Sync {
    /// A signed transaction paying `amount` to the tree `root`, with `memo` as a data carrier;
    /// not broadcast (the engine stores it first), but its coins are no longer offered.
    fn fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx>;
    /// A receive address of the wallet.
    fn payout_address(&self) -> Result<String>;
    /// The wallet's own transactions (a restore reads their memos, design §4.4).
    fn transactions(&self) -> Result<Vec<Transaction>>;
    /// The fee rate of leaf spends, units per virtual byte.
    fn fee_rate(&self) -> u64;
    /// A child of the wallet's pending lock `lock` (its change, back to the wallet) bringing both
    /// to `rate` for at most `budget` units: signed, recorded as sent, not broadcast. `None` when
    /// the lock pays no change of the wallet's or the budget buys no child; refused while locked.
    fn lock_child(&self, lock: &RawLtrTx, rate: u64, budget: u64) -> Result<Option<LockChild>> {
        let _ = (lock, rate, budget);
        Ok(None)
    }
}

/// `latarisd` over JSON-RPC.
pub struct RpcNode {
    rpc: JsonRpc,
}

/// Largest answer read from `latarisd`: a block as hex. Each byte of it weighs at least one unit, and no block
/// weighs more than [`ltr_consensus::params::MAX_BLOCK_WEIGHT`] on any network.
const MAX_ANSWER: u64 = 2 * ltr_consensus::params::MAX_BLOCK_WEIGHT + (1 << 20);

impl RpcNode {
    /// The node at `rpc`.
    pub const fn new(rpc: JsonRpc) -> Self {
        Self {
            rpc: rpc.with_max_body(MAX_ANSWER),
        }
    }
}

fn hex32(v: &Value, what: &str) -> Result<[u8; 32]> {
    let mut h = [0u8; 32];
    hex::decode_to_slice(v.as_str().ok_or_else(|| err(what))?, &mut h).map_err(err)?;
    Ok(h)
}

impl LatarisNode for RpcNode {
    fn tip(&self) -> Result<ChainTip> {
        let v = self.rpc.call("getblockchaininfo", json!([]))?;
        let num = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| err(format!("no {k}")))
        };
        Ok(ChainTip {
            height: num("blocks")?,
            hash: hex32(v.get("bestblockhash").unwrap_or(&Value::Null), "best block")?,
            time: num("time")?,
            mtp: num("mediantime")?,
        })
    }

    fn at_tip(&self) -> Result<bool> {
        let info = self.rpc.call("getblockchaininfo", json!([]))?;
        crate::chain::info_at_tip(&info)
            .ok_or_else(|| err("latarisd does not say whether it is synced"))
    }

    fn height(&self) -> Result<u64> {
        self.rpc
            .call("getblockcount", json!([]))?
            .as_u64()
            .ok_or_else(|| err("block count"))
    }

    fn block_hash(&self, height: u64) -> Result<Option<[u8; 32]>> {
        match self.rpc.call_raw("getblockhash", json!([height]))? {
            Ok(v) => hex32(&v, "block hash").map(Some),
            Err(_) => Ok(None),
        }
    }

    fn block(&self, hash: &[u8; 32]) -> Result<Block> {
        let v = self.rpc.call("getblock", json!([hex::encode(hash), 0]))?;
        let bytes = hex::decode(v.as_str().ok_or_else(|| err("block"))?).map_err(err)?;
        decode(&bytes).map_err(err)
    }

    fn mempool(&self) -> Result<Vec<[u8; 32]>> {
        Ok(self
            .rpc
            .call("getrawmempool", json!([]))?
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| hex32(v, "txid").ok())
            .collect())
    }

    fn mempool_tx(&self, txid: &[u8; 32]) -> Result<Option<Transaction>> {
        let Ok(Ok(raw)) = self
            .rpc
            .call_raw("getrawtransaction", json!([hex::encode(txid), false]))
        else {
            return Ok(None);
        };
        let Some(bytes) = raw.as_str().and_then(|h| hex::decode(h).ok()) else {
            return Ok(None);
        };
        Ok(decode::<Transaction>(&bytes).ok())
    }

    fn broadcast(&self, tx: &RawLtrTx) -> Result<()> {
        match self
            .rpc
            .call_raw("sendrawtransaction", json!([hex::encode(&tx.bytes)]))?
        {
            Ok(_) => Ok(()),
            Err((_, m)) if m.contains("already") => Ok(()),
            Err((code, m)) => Err(SwapError::Refused(format!("latarisd: {code} {m}"))),
        }
    }
}

/// A transaction this adapter follows: the wallet's, a tree output's, a tree spend.
struct Seen {
    tx: Transaction,
    height: Option<u64>,
}

#[derive(Default)]
struct Index {
    /// Next height to read.
    next: u64,
    /// The hash of the last block read (a reorg starts the index again).
    last: Option<[u8; 32]>,
    txs: HashMap<[u8; 32], Seen>,
    trees: HashMap<[u8; 32], Vec<(LtrOutPoint, u64)>>,
    spends: HashMap<LtrOutPoint, [u8; 32]>,
    /// The one-key wallet's coins.
    wallet: BTreeMap<LtrOutPoint, u64>,
    /// The one-key wallet's transactions with a swap memo.
    carriers: Vec<[u8; 32]>,
    /// Mempool transactions read and found unrelated (not read again).
    unrelated: HashSet<[u8; 32]>,
}

/// Who funds and receives.
enum Funds {
    /// The maker kit's single P2PQH key.
    OneKey {
        key: SecretKey,
        lock: OutputLock,
        fee_rate: u64,
    },
    /// A wallet.
    Wallet(Arc<dyn LatarisWallet>),
}

/// A Lataris node and a wallet, as the swap engine needs them ([`LatarisChain`]).
pub struct NodeLataris {
    node: Arc<dyn LatarisNode>,
    network: Network,
    genesis: [u8; 32],
    funds: Funds,
    /// The first height indexed.
    start: u64,
    index: Mutex<Index>,
}

fn err(e: impl std::fmt::Display) -> SwapError {
    SwapError::Source {
        source_name: "latarisd".into(),
        detail: e.to_string(),
    }
}

/// The virtual size of a one-key transaction of `inputs` P2PQH inputs and `outputs` outputs.
fn estimate_vsize(inputs: usize, outputs: usize) -> Result<u64> {
    // Each input's witness: a 1,952-byte key and a 3,309-byte signature.
    let witness = inputs
        .checked_mul(ltr_crypto::PUBLIC_KEY_LEN + ltr_crypto::SIGNATURE_LEN + 8)
        .ok_or_else(|| SwapError::overflow("fee"))?;
    let base = inputs
        .saturating_mul(41)
        .saturating_add(outputs.saturating_mul(120))
        .saturating_add(16);
    let weight = base.saturating_mul(4).saturating_add(witness);
    u64::try_from(weight.div_ceil(4)).map_err(|_| SwapError::overflow("fee"))
}

fn op(o: &OutPoint) -> LtrOutPoint {
    LtrOutPoint {
        txid: *o.txid.as_bytes(),
        vout: o.vout,
    }
}

fn to_op(o: &LtrOutPoint) -> OutPoint {
    OutPoint::new(ltr_primitives::Txid(Hash256::from_bytes(o.txid)), o.vout)
}

/// The memo of `tx` (a 78-byte data carrier starting `0x01`) and its policy-tree outputs.
fn carrier_of(tx: &Transaction) -> Option<CarrierTx> {
    let txid = *tx.txid().as_bytes();
    let mut memo = None;
    let mut trees = Vec::new();
    for (vout, o) in tx.outputs.iter().enumerate() {
        let Ok(vout) = u32::try_from(vout) else {
            continue;
        };
        if let LockKind::DataCarrier(d) = o.lock.kind()
            && d.len() == MEMO_LEN
            && d.first() == Some(&0x01)
        {
            memo = <[u8; MEMO_LEN]>::try_from(d).ok();
        }
        if o.lock.version == VERSION_POLICY_TREE
            && let Ok(root) = <[u8; 32]>::try_from(o.lock.program.as_slice())
        {
            trees.push((LtrOutPoint { txid, vout }, root, o.value.units()));
        }
    }
    memo.map(|memo| CarrierTx {
        txid,
        memo,
        tree_outputs: trees,
    })
}

impl NodeLataris {
    /// The node at `rpc` on `network`, with the one-key wallet `key` (the maker kit), paying
    /// `fee_rate` units/vB. The whole chain is indexed.
    pub fn new(rpc: JsonRpc, network: Network, key: SecretKey, fee_rate: u64) -> Self {
        let lock = OutputLock::p2pqh(&key.public_key());
        Self::with_funds(
            Arc::new(RpcNode::new(rpc)),
            network,
            Funds::OneKey {
                key,
                lock,
                fee_rate: fee_rate.max(1),
            },
            0,
        )
    }

    /// `node` and `wallet` on `network`, indexing tree outputs from `start_height` (no swap of
    /// this wallet locked anything before it was made).
    pub fn with_wallet(
        node: Arc<dyn LatarisNode>,
        network: Network,
        wallet: Arc<dyn LatarisWallet>,
        start_height: u64,
    ) -> Self {
        Self::with_funds(node, network, Funds::Wallet(wallet), start_height)
    }

    fn with_funds(node: Arc<dyn LatarisNode>, network: Network, funds: Funds, start: u64) -> Self {
        Self {
            node,
            network,
            genesis: *ltr_wallet::genesis_hash(network).as_bytes(),
            funds,
            start,
            index: Mutex::new(Index {
                next: start,
                ..Index::default()
            }),
        }
    }

    fn one_key(&self) -> Result<(&SecretKey, &OutputLock)> {
        match &self.funds {
            Funds::OneKey { key, lock, .. } => Ok((key, lock)),
            Funds::Wallet(_) => Err(SwapError::Config(
                "a wallet's own coins are its own: ask the wallet".into(),
            )),
        }
    }

    const fn own_lock(&self) -> Option<&OutputLock> {
        match &self.funds {
            Funds::OneKey { lock, .. } => Some(lock),
            Funds::Wallet(_) => None,
        }
    }

    fn fee_rate(&self) -> u64 {
        match &self.funds {
            Funds::OneKey { fee_rate, .. } => *fee_rate,
            Funds::Wallet(w) => w.fee_rate().max(1),
        }
    }

    /// The one-key wallet's address.
    pub fn address(&self) -> Result<String> {
        let (_, lock) = self.one_key()?;
        Address::from_lock(lock, self.network)
            .map(|a| a.to_string())
            .ok_or_else(|| SwapError::Range("no address for the wallet key".into()))
    }

    /// The one-key wallet's confirmed and unconfirmed coins.
    pub fn balance(&self) -> Result<u64> {
        self.one_key()?;
        let ix = self.sync()?;
        Ok(ix.wallet.values().fold(0u64, |a, v| a.saturating_add(*v)))
    }

    fn guard(&self) -> Result<MutexGuard<'_, Index>> {
        self.index.lock().map_err(|_| err("poisoned"))
    }

    fn index_tx(ix: &mut Index, lock: Option<&OutputLock>, tx: Transaction, height: Option<u64>) {
        let txid = *tx.txid().as_bytes();
        if let Some(seen) = ix.txs.get_mut(&txid) {
            if height.is_some() {
                seen.height = height;
            }
            return;
        }
        if height.is_some() {
            ix.unrelated.remove(&txid);
        }
        let mut relevant = false;
        let mut wallet_spend = false;
        for i in &tx.inputs {
            let p = op(&i.prevout);
            if ix.wallet.remove(&p).is_some() {
                relevant = true;
                wallet_spend = true;
            }
            if ix.trees.values().any(|v| v.iter().any(|(o, _)| *o == p)) {
                ix.spends.insert(p, txid);
                relevant = true;
            }
        }
        for (vout, out) in tx.outputs.iter().enumerate() {
            let Ok(vout) = u32::try_from(vout) else {
                continue;
            };
            let o = LtrOutPoint { txid, vout };
            if lock.is_some_and(|l| &out.lock == l) {
                ix.wallet.insert(o, out.value.units());
                relevant = true;
            }
            if out.lock.version == VERSION_POLICY_TREE
                && let Ok(root) = <[u8; 32]>::try_from(out.lock.program.as_slice())
            {
                ix.trees
                    .entry(root)
                    .or_default()
                    .push((o, out.value.units()));
                relevant = true;
            }
        }
        if wallet_spend && carrier_of(&tx).is_some() {
            ix.carriers.push(txid);
        }
        if relevant {
            ix.txs.insert(txid, Seen { tx, height });
        } else if height.is_none() {
            ix.unrelated.insert(txid);
        }
    }

    /// Read new blocks and the mempool into the index.
    fn sync(&self) -> Result<MutexGuard<'_, Index>> {
        let mut ix = self.guard()?;
        // A reorg below what was read: start again (regtest and testnet scale). A node that does not answer says
        // nothing of the kind, and what was read stays.
        if let Some(last) = ix.last
            && ix.next > self.start
            && self.node.block_hash(ix.next - 1)? != Some(last)
        {
            *ix = Index {
                next: self.start,
                ..Index::default()
            };
        }
        let tip = self.node.height()?;
        let lock = self.own_lock().cloned();
        while ix.next <= tip {
            let h = ix.next;
            let hash = self
                .node
                .block_hash(h)?
                .ok_or_else(|| err(format!("no block at {h}")))?;
            let block = self.node.block(&hash)?;
            for tx in block.txs {
                Self::index_tx(&mut ix, lock.as_ref(), tx, Some(h));
            }
            ix.next = h.saturating_add(1);
            ix.last = Some(hash);
        }
        for id in self.node.mempool()? {
            if ix.txs.contains_key(&id) || ix.unrelated.contains(&id) {
                continue;
            }
            if let Ok(Some(tx)) = self.node.mempool_tx(&id) {
                Self::index_tx(&mut ix, lock.as_ref(), tx, None);
            }
        }
        Ok(ix)
    }

    fn confirmations_at(ix: &Index, height: Option<u64>) -> u32 {
        height.map_or(0, |h| {
            u32::try_from(ix.next.saturating_sub(h)).unwrap_or(u32::MAX)
        })
    }

    /// Sign every input of `tx` with the one key (P2PQH: `[pk, sig]`).
    fn sign_wallet_inputs(&self, tx: &mut Transaction, spent: &[TxOut]) -> Result<()> {
        let (key, _) = self.one_key()?;
        let cache = SighashCache::new(tx, spent, BlockHash(Hash256::from_bytes(self.genesis)))
            .map_err(err)?;
        let pk = key.public_key().as_bytes().to_vec();
        let mut witnesses = Vec::new();
        for i in 0..tx.inputs.len() {
            let msg = cache.sighash(i).map_err(err)?;
            let sig = key.sign(msg.as_bytes(), TX_SIGNING_CONTEXT).map_err(err)?;
            witnesses.push(Witness(vec![pk.clone(), sig.as_bytes().to_vec()]));
        }
        for (i, w) in tx.inputs.iter_mut().zip(witnesses) {
            i.witness = w;
        }
        Ok(())
    }

    /// The one-key wallet's funding of a tree output.
    fn one_key_fund(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
        let (_, lock) = self.one_key()?;
        let lock = lock.clone();
        let coins: Vec<(LtrOutPoint, u64)> = {
            let ix = self.sync()?;
            let mut c: Vec<_> = ix.wallet.iter().map(|(o, v)| (*o, *v)).collect();
            c.sort_unstable_by_key(|x| std::cmp::Reverse(x.1));
            c
        };
        let mut outputs = vec![TxOut {
            value: Amount::from_units(amount),
            lock: OutputLock::policy_tree(&Hash256::from_bytes(*root)),
        }];
        if let Some(m) = memo {
            outputs.push(TxOut {
                value: Amount::from_units(0),
                lock: OutputLock::data(m).ok_or_else(|| SwapError::Range("memo".into()))?,
            });
        }
        let mut picked = Vec::new();
        let mut total = 0u64;
        for (o, v) in coins {
            picked.push((o, v));
            total = total.saturating_add(v);
            // Each input's witness: a 1,952-byte key and a 3,309-byte signature.
            let fee = self.estimate_fee(picked.len(), outputs.len().saturating_add(1))?;
            if total >= amount.saturating_add(fee) {
                break;
            }
        }
        let fee = self.estimate_fee(picked.len(), outputs.len().saturating_add(1))?;
        let change = total
            .checked_sub(amount)
            .and_then(|r| r.checked_sub(fee))
            .ok_or_else(|| SwapError::Refused("the Lataris wallet has too little".into()))?;
        if change >= 5_000 {
            outputs.push(TxOut {
                value: Amount::from_units(change),
                lock: lock.clone(),
            });
        }
        let mut tx = Transaction {
            version: 2,
            inputs: picked
                .iter()
                .map(|(o, _)| TxIn {
                    prevout: to_op(o),
                    sequence: SEQUENCE_FINAL,
                    witness: Witness(Vec::new()),
                })
                .collect(),
            outputs,
            lock_time: 0,
        };
        let spent: Vec<TxOut> = picked
            .iter()
            .map(|(_, v)| TxOut {
                value: Amount::from_units(*v),
                lock: lock.clone(),
            })
            .collect();
        self.sign_wallet_inputs(&mut tx, &spent)?;
        Ok(RawLtrTx {
            txid: *tx.txid().as_bytes(),
            bytes: tx.encode(),
        })
    }

    fn estimate_fee(&self, inputs: usize, outputs: usize) -> Result<u64> {
        estimate_vsize(inputs, outputs)?
            .checked_mul(self.fee_rate())
            .ok_or_else(|| SwapError::overflow("fee"))
    }

    /// The one-key wallet's child of its pending lock `lock`: its change back to the key, paying
    /// so that both reach `rate`, at most `budget`.
    fn one_key_child(&self, lock: &RawLtrTx, rate: u64, budget: u64) -> Result<Option<LockChild>> {
        let (_, own) = self.one_key()?;
        let own = own.clone();
        let parent: Transaction = decode(&lock.bytes).map_err(err)?;
        let (change, parent_fee) = {
            let ix = self.sync()?;
            let change = parent
                .outputs
                .iter()
                .enumerate()
                .find(|(_, o)| o.lock == own)
                .and_then(|(v, o)| u32::try_from(v).ok().map(|v| (v, o.value.units())));
            // The lock's inputs are the key's own coins: their values are in the index.
            let spent = parent.inputs.iter().try_fold(0u64, |s, i| {
                ix.txs
                    .get(i.prevout.txid.as_bytes())
                    .and_then(|seen| seen.tx.outputs.get(usize::try_from(i.prevout.vout).ok()?))
                    .map(|o| s.saturating_add(o.value.units()))
            });
            let paid = parent
                .outputs
                .iter()
                .fold(0u64, |s, o| s.saturating_add(o.value.units()));
            (change, spent.map(|s| s.saturating_sub(paid)))
        };
        let (Some((vout, value)), Some(parent_fee)) = (change, parent_fee) else {
            return Ok(None);
        };
        let child_vsize = estimate_vsize(1, 1)?;
        let fee = rate
            .saturating_mul(parent.vsize().saturating_add(child_vsize))
            .saturating_sub(parent_fee)
            .max(child_vsize)
            .min(budget);
        if fee < child_vsize || value < fee.saturating_add(5_000) {
            return Ok(None);
        }
        let mut tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(parent.txid(), vout),
                sequence: SEQUENCE_FINAL,
                witness: Witness(Vec::new()),
            }],
            outputs: vec![TxOut {
                value: Amount::from_units(value - fee),
                lock: own.clone(),
            }],
            lock_time: 0,
        };
        let spent = [TxOut {
            value: Amount::from_units(value),
            lock: own,
        }];
        self.sign_wallet_inputs(&mut tx, &spent)?;
        Ok(Some(LockChild {
            tx: RawLtrTx {
                txid: *tx.txid().as_bytes(),
                bytes: tx.encode(),
            },
            fee,
            parent_fee,
        }))
    }

    /// The PSLT of a leaf spend: the transaction, the tree output it spends and the branch
    /// ([WAL-4] records 3 and 4), which must rebuild the root.
    fn leaf_pslt(&self, plan: &LeafSpendPlan, tx: Transaction) -> Result<(Pslt, Hash256)> {
        let leaf = PolicyLeaf::from_bytes(&plan.leaf)
            .map_err(|e| SwapError::Range(format!("leaf: {e}")))?;
        let lh = leaf_hash(&plan.leaf);
        let path: Vec<u8> = plan.path.iter().flatten().copied().collect();
        let root = fold_path(lh, &path).ok_or_else(|| SwapError::Range("path".into()))?;
        let spent = vec![TxOut {
            value: Amount::from_units(plan.value),
            lock: OutputLock::policy_tree(&root),
        }];
        let mut pslt = Pslt::new(
            BlockHash(Hash256::from_bytes(self.genesis)),
            tx,
            spent,
            vec![None],
            vec![OutputRole::Payment],
        )
        .map_err(|e| SwapError::Refused(format!("leaf spend: {e}")))?;
        pslt.set_tree_input(
            0,
            TreeInput {
                leaf,
                path: plan.path.iter().map(|h| Hash256::from_bytes(*h)).collect(),
            },
        )
        .map_err(|e| SwapError::Refused(format!("leaf spend: {e}")))?;
        Ok((pslt, lh))
    }

    /// The witness rules of the node's next block.
    fn next_rules(&self) -> Result<ltr_consensus::WitnessRules> {
        let next = self.node.height()?.saturating_add(1);
        Ok(ltr_consensus::params(self.network)
            .witness_rules(u32::try_from(next).map_err(|_| SwapError::overflow("height"))?))
    }
}

impl LatarisChain for NodeLataris {
    fn genesis(&self) -> [u8; 32] {
        self.genesis
    }

    fn tip(&self) -> Result<ChainTip> {
        self.node.tip()
    }

    fn at_tip(&self) -> Result<bool> {
        self.node.at_tip()
    }

    fn build_fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
        match &self.funds {
            Funds::OneKey { .. } => self.one_key_fund(root, amount, memo),
            Funds::Wallet(w) => w.fund_tree(root, amount, memo),
        }
    }

    fn find_tree_outputs(&self, root: &[u8; 32]) -> Result<Vec<LtrOutput>> {
        let ix = self.sync()?;
        Ok(ix
            .trees
            .get(root)
            .into_iter()
            .flatten()
            .map(|(o, v)| LtrOutput {
                outpoint: *o,
                value: *v,
                confirmations: Self::confirmations_at(
                    &ix,
                    ix.txs.get(&o.txid).and_then(|s| s.height),
                ),
            })
            .collect())
    }

    fn leaf_spend_fee(&self, leaf_len: usize, signers: usize) -> Result<u64> {
        // Witness: the leaf, up to 8 path hashes, a preimage, the signatures; base: one input,
        // one output.
        let witness = signers
            .checked_mul(ltr_crypto::SIGNATURE_LEN)
            .and_then(|s| s.checked_add(leaf_len))
            .and_then(|s| s.checked_add(8 * 32 + 32 + 64))
            .ok_or_else(|| SwapError::overflow("fee"))?;
        let weight = u64::try_from(witness)
            .map_err(|_| SwapError::overflow("fee"))?
            .saturating_add(4 * 160);
        weight
            .div_ceil(4)
            .checked_mul(self.fee_rate())
            .ok_or_else(|| SwapError::overflow("fee"))
    }

    fn prepare_leaf_spend(&self, plan: &LeafSpendPlan) -> Result<PreparedSpend> {
        let dest = Address::parse_for(&plan.dest, self.network).map_err(err)?;
        let value = plan
            .value
            .checked_sub(plan.fee)
            .ok_or_else(|| SwapError::Range("fee above value".into()))?;
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: to_op(&plan.outpoint),
                sequence: if plan.lock_time == 0 {
                    SEQUENCE_FINAL
                } else {
                    SEQUENCE_FINAL - 1
                },
                witness: Witness(Vec::new()),
            }],
            outputs: vec![TxOut {
                value: Amount::from_units(value),
                lock: dest.lock(),
            }],
            lock_time: plan.lock_time,
        };
        let (pslt, lh) = self.leaf_pslt(plan, tx)?;
        let cache = SighashCache::new(
            &pslt.tx,
            &pslt.spent,
            BlockHash(Hash256::from_bytes(self.genesis)),
        )
        .map_err(err)?;
        let message = tree_message(&cache.sighash(0).map_err(err)?, &lh);
        Ok(PreparedSpend {
            plan: plan.clone(),
            message: message.to_bytes(),
            unsigned: pslt.tx.encode(),
        })
    }

    fn finish_leaf_spend(
        &self,
        prepared: &PreparedSpend,
        sigs: &[Option<Vec<u8>>],
    ) -> Result<RawLtrTx> {
        let mut tx: Transaction = decode(&prepared.unsigned).map_err(err)?;
        let plan = &prepared.plan;
        // `[leaf, path, (empty: the preimage's place), s_1 … s_n]`: a preimage never travels
        // in a PSLT; the finalizer puts it in.
        let mut items = vec![
            plan.leaf.clone(),
            plan.path.iter().flatten().copied().collect(),
        ];
        if plan.preimage.is_some() {
            items.push(Vec::new());
        }
        items.extend(sigs.iter().map(|s| s.clone().unwrap_or_default()));
        tx.inputs
            .first_mut()
            .ok_or_else(|| SwapError::Range("no input".into()))?
            .witness = Witness(items);
        let (pslt, _) = self.leaf_pslt(plan, tx)?;
        let preimages: Vec<(usize, [u8; 32])> = plan.preimage.map(|x| (0, x)).into_iter().collect();
        let tx = pslt
            .finalize_with(self.next_rules()?, &preimages)
            .map_err(|e| SwapError::Refused(format!("leaf spend: {e}")))?;
        Ok(RawLtrTx {
            txid: *tx.txid().as_bytes(),
            bytes: tx.encode(),
        })
    }

    fn broadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.node.broadcast(tx)
    }

    fn find_spend(&self, outpoint: &LtrOutPoint) -> Result<Option<LtrSpend>> {
        let ix = self.sync()?;
        let Some(txid) = ix.spends.get(outpoint).copied() else {
            return Ok(None);
        };
        let Some(seen) = ix.txs.get(&txid) else {
            return Ok(None);
        };
        let preimage = seen
            .tx
            .inputs
            .iter()
            .find(|i| op(&i.prevout) == *outpoint)
            .and_then(|i| {
                let w = i.witness.items();
                // [leaf, path, preimage, sigs…] for a version-1 leaf.
                (w.first().and_then(|l| l.first()) == Some(&0x01))
                    .then(|| {
                        w.get(2)
                            .and_then(|p| <[u8; 32]>::try_from(p.as_slice()).ok())
                    })
                    .flatten()
            });
        Ok(Some(LtrSpend {
            txid,
            preimage,
            confirmations: Self::confirmations_at(&ix, seen.height),
        }))
    }

    fn confirmations(&self, txid: &[u8; 32]) -> Result<Option<u32>> {
        let ix = self.sync()?;
        Ok(ix
            .txs
            .get(txid)
            .map(|s| Self::confirmations_at(&ix, s.height)))
    }

    fn carriers(&self) -> Result<Vec<CarrierTx>> {
        match &self.funds {
            Funds::Wallet(w) => Ok(w.transactions()?.iter().filter_map(carrier_of).collect()),
            Funds::OneKey { .. } => {
                let ix = self.sync()?;
                Ok(ix
                    .carriers
                    .iter()
                    .filter_map(|t| ix.txs.get(t))
                    .filter_map(|seen| carrier_of(&seen.tx))
                    .collect())
            }
        }
    }

    fn payout_address(&self) -> Result<String> {
        match &self.funds {
            Funds::OneKey { .. } => self.address(),
            Funds::Wallet(w) => w.payout_address(),
        }
    }

    fn fee_rate_now(&self) -> u64 {
        self.fee_rate()
    }

    fn vsize(&self, tx: &RawLtrTx) -> Result<u64> {
        Ok(decode::<Transaction>(&tx.bytes).map_err(err)?.vsize())
    }

    fn rebroadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.node.rebroadcast(tx)
    }

    fn lock_child(&self, lock: &RawLtrTx, rate: u64, budget: u64) -> Result<Option<LockChild>> {
        match &self.funds {
            Funds::OneKey { .. } => self.one_key_child(lock, rate, budget),
            Funds::Wallet(w) => w.lock_child(lock, rate, budget),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use ltr_consensus::params::build_genesis;

    use super::*;
    use crate::testutil::CannedHttp;

    /// The heaviest block of any network is read to its end: what is said of this one comes from the decoder.
    #[test]
    fn the_heaviest_block_is_read() {
        let http = Arc::new(CannedHttp::default());
        let bytes = usize::try_from(ltr_consensus::params::MAX_BLOCK_WEIGHT).unwrap();
        http.on_rpc("getblock", &format!("\"{}\"", "00".repeat(bytes)), None);
        let node = RpcNode::new(JsonRpc::new("latarisd", "http://127.0.0.1:1", "u:p", http));
        let e = node.block(&[7; 32]).unwrap_err();
        assert!(matches!(e, SwapError::Source { .. }), "{e}");
    }

    /// A node with six blocks, which counts how often it was asked for one, and can be silent.
    #[derive(Default)]
    struct SixBlocks {
        read: AtomicUsize,
        silent: AtomicBool,
    }

    impl LatarisNode for SixBlocks {
        fn tip(&self) -> Result<ChainTip> {
            Err(err("not asked"))
        }
        fn height(&self) -> Result<u64> {
            Ok(5)
        }
        fn block_hash(&self, height: u64) -> Result<Option<[u8; 32]>> {
            if self.silent.load(Ordering::SeqCst) {
                return Err(err("no answer"));
            }
            Ok(u8::try_from(height).ok().map(|h| [h; 32]))
        }
        fn block(&self, _: &[u8; 32]) -> Result<Block> {
            self.read.fetch_add(1, Ordering::SeqCst);
            Ok(build_genesis(Network::Regtest, 0, 0))
        }
        fn mempool(&self) -> Result<Vec<[u8; 32]>> {
            Ok(vec![])
        }
        fn mempool_tx(&self, _: &[u8; 32]) -> Result<Option<Transaction>> {
            Ok(None)
        }
        fn broadcast(&self, _: &RawLtrTx) -> Result<()> {
            Err(err("not asked"))
        }
    }

    /// A node that does not answer once says nothing of a reorganisation: the chain is not read again from its start.
    #[test]
    fn a_node_that_was_silent_is_not_read_again() {
        let node = Arc::new(SixBlocks::default());
        let key = SecretKey::from_seed(&[1; 32]);
        let lock = OutputLock::p2pqh(&key.public_key());
        let funds = Funds::OneKey {
            key,
            lock,
            fee_rate: 1,
        };
        let ltr = NodeLataris::with_funds(node.clone(), Network::Regtest, funds, 0);
        assert!(ltr.sync().is_ok());
        node.silent.store(true, Ordering::SeqCst);
        assert!(ltr.sync().is_err());
        node.silent.store(false, Ordering::SeqCst);
        assert!(ltr.sync().is_ok());
        assert_eq!(node.read.load(Ordering::SeqCst), 6);
    }
}
