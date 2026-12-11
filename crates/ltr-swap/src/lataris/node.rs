//! The real Lataris side: a `latarisd` over JSON-RPC and a one-key wallet, with policy-tree
//! outputs as the consensus code defines them (`ltr_primitives::ptree`, [PT-*]).
//!
//! The wallet is a single P2PQH key (ML-DSA-65): the desktop app's wallet takes its place when
//! the swap screen lands; the maker kit uses its own seed's first receive key. The node is the one
//! trusted source (design §6: the local node on desktop). Blocks are read whole (`getblock`
//! verbosity 0) and indexed for the wallet's coins, every policy-tree output and every spend of
//! one; the mempool is read on every call.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use ltr_crypto::TX_SIGNING_CONTEXT;
use ltr_crypto::hash::Hash256;
use ltr_crypto::mldsa::SecretKey;
use ltr_primitives::encode::Encode;
use ltr_primitives::lock::{LockKind, VERSION_POLICY_TREE};
use ltr_primitives::ptree::{fold_path, leaf_hash, tree_message};
use ltr_primitives::{
    Address, Amount, Block, BlockHash, Network, OutPoint, OutputLock, SEQUENCE_FINAL, SighashCache,
    Transaction, TxIn, TxOut, Witness, decode,
};
use serde_json::{Value, json};

use crate::chain::ChainTip;
use crate::error::{Result, SwapError};
use crate::http::JsonRpc;
use crate::lataris::{
    CarrierTx, LatarisChain, LeafSpendPlan, LtrOutPoint, LtrOutput, LtrSpend, MEMO_LEN,
    PreparedSpend, RawLtrTx,
};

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
    last: Option<String>,
    txs: HashMap<[u8; 32], Seen>,
    trees: HashMap<[u8; 32], Vec<(LtrOutPoint, u64)>>,
    spends: HashMap<LtrOutPoint, [u8; 32]>,
    wallet: BTreeMap<LtrOutPoint, u64>,
    carriers: Vec<[u8; 32]>,
    /// Mempool transactions read and found unrelated (not read again).
    unrelated: HashSet<[u8; 32]>,
}

/// `latarisd` and a one-key wallet.
pub struct NodeLataris {
    rpc: JsonRpc,
    network: Network,
    genesis: [u8; 32],
    key: SecretKey,
    lock: OutputLock,
    /// Fee rate in units per virtual byte.
    fee_rate: u64,
    index: Mutex<Index>,
}

fn err(e: impl std::fmt::Display) -> SwapError {
    SwapError::Source {
        source_name: "latarisd".into(),
        detail: e.to_string(),
    }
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

impl NodeLataris {
    /// The node at `rpc` on `network`, with the wallet key `key`, paying `fee_rate` units/vB.
    pub fn new(rpc: JsonRpc, network: Network, key: SecretKey, fee_rate: u64) -> Self {
        let lock = OutputLock::p2pqh(&key.public_key());
        Self {
            rpc,
            network,
            genesis: *ltr_wallet::genesis_hash(network).as_bytes(),
            key,
            lock,
            fee_rate: fee_rate.max(1),
            index: Mutex::new(Index::default()),
        }
    }

    /// The wallet's address.
    pub fn address(&self) -> Result<String> {
        Address::from_lock(&self.lock, self.network)
            .map(|a| a.to_string())
            .ok_or_else(|| SwapError::Range("no address for the wallet key".into()))
    }

    /// The wallet's confirmed and unconfirmed coins.
    pub fn balance(&self) -> Result<u64> {
        let ix = self.sync()?;
        Ok(ix.wallet.values().fold(0u64, |a, v| a.saturating_add(*v)))
    }

    fn guard(&self) -> Result<MutexGuard<'_, Index>> {
        self.index.lock().map_err(|_| err("poisoned"))
    }

    fn index_tx(ix: &mut Index, lock: &OutputLock, tx: Transaction, height: Option<u64>) {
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
        let mut carrier = false;
        for (vout, out) in tx.outputs.iter().enumerate() {
            let Ok(vout) = u32::try_from(vout) else {
                continue;
            };
            let o = LtrOutPoint { txid, vout };
            if &out.lock == lock {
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
            if let LockKind::DataCarrier(d) = out.lock.kind()
                && d.len() == MEMO_LEN
                && d.first() == Some(&0x01)
            {
                carrier = true;
            }
        }
        if carrier && wallet_spend {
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
        // A reorg below what was read: start again (regtest and testnet scale).
        if let Some(last) = ix.last.clone()
            && ix.next > 0
        {
            let at = self.rpc.call("getblockhash", json!([ix.next - 1]));
            if at.ok().and_then(|v| v.as_str().map(str::to_string)) != Some(last) {
                *ix = Index::default();
            }
        }
        let tip = self
            .rpc
            .call("getblockcount", json!([]))?
            .as_u64()
            .ok_or_else(|| err("block count"))?;
        while ix.next <= tip {
            let h = ix.next;
            let hash = self.rpc.call("getblockhash", json!([h]))?;
            let hash = hash.as_str().ok_or_else(|| err("block hash"))?.to_string();
            let hex_block = self.rpc.call("getblock", json!([hash, 0]))?;
            let bytes =
                hex::decode(hex_block.as_str().ok_or_else(|| err("block"))?).map_err(err)?;
            let block: Block = decode(&bytes).map_err(err)?;
            for tx in block.txs {
                Self::index_tx(&mut ix, &self.lock, tx, Some(h));
            }
            ix.next = h.saturating_add(1);
            ix.last = Some(hash);
        }
        for id in self
            .rpc
            .call("getrawmempool", json!([]))?
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(id) = id.as_str() else { continue };
            let mut key = [0u8; 32];
            if hex::decode_to_slice(id, &mut key).is_err()
                || ix.txs.contains_key(&key)
                || ix.unrelated.contains(&key)
            {
                continue;
            }
            let Ok(raw) = self.rpc.call("getrawtransaction", json!([id, false])) else {
                continue;
            };
            let Some(hex_tx) = raw.as_str() else { continue };
            let Ok(bytes) = hex::decode(hex_tx) else {
                continue;
            };
            if let Ok(tx) = decode::<Transaction>(&bytes) {
                Self::index_tx(&mut ix, &self.lock, tx, None);
            }
        }
        Ok(ix)
    }

    fn confirmations_at(ix: &Index, height: Option<u64>) -> u32 {
        height.map_or(0, |h| {
            u32::try_from(ix.next.saturating_sub(h)).unwrap_or(u32::MAX)
        })
    }

    /// Sign every wallet input of `tx` (P2PQH: `[pk, sig]`).
    fn sign_wallet_inputs(&self, tx: &mut Transaction, spent: &[TxOut]) -> Result<()> {
        let cache = SighashCache::new(tx, spent, BlockHash(Hash256::from_bytes(self.genesis)))
            .map_err(err)?;
        let pk = self.key.public_key().as_bytes().to_vec();
        let mut witnesses = Vec::new();
        for i in 0..tx.inputs.len() {
            let msg = cache.sighash(i).map_err(err)?;
            let sig = self
                .key
                .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
                .map_err(err)?;
            witnesses.push(Witness(vec![pk.clone(), sig.as_bytes().to_vec()]));
        }
        for (i, w) in tx.inputs.iter_mut().zip(witnesses) {
            i.witness = w;
        }
        Ok(())
    }
}

impl LatarisChain for NodeLataris {
    fn genesis(&self) -> [u8; 32] {
        self.genesis
    }

    fn tip(&self) -> Result<ChainTip> {
        let v = self.rpc.call("getblockchaininfo", json!([]))?;
        let num = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| err(format!("no {k}")))
        };
        let hash = v
            .get("bestblockhash")
            .and_then(Value::as_str)
            .ok_or_else(|| err("no best block"))?;
        let mut h = [0u8; 32];
        hex::decode_to_slice(hash, &mut h).map_err(err)?;
        Ok(ChainTip {
            height: num("blocks")?,
            hash: h,
            time: num("time")?,
            mtp: num("mediantime")?,
        })
    }

    fn build_fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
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
                lock: self.lock.clone(),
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
                lock: self.lock.clone(),
            })
            .collect();
        self.sign_wallet_inputs(&mut tx, &spent)?;
        Ok(RawLtrTx {
            txid: *tx.txid().as_bytes(),
            bytes: tx.encode(),
        })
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
            .checked_mul(self.fee_rate)
            .ok_or_else(|| SwapError::overflow("fee"))
    }

    fn prepare_leaf_spend(&self, plan: &LeafSpendPlan) -> Result<PreparedSpend> {
        let dest = Address::parse_for(&plan.dest, self.network).map_err(err)?;
        let value = plan
            .value
            .checked_sub(plan.fee)
            .ok_or_else(|| SwapError::Range("fee above value".into()))?;
        let lh = leaf_hash(&plan.leaf);
        let path: Vec<u8> = plan.path.iter().flatten().copied().collect();
        let root = fold_path(lh, &path).ok_or_else(|| SwapError::Range("path".into()))?;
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
        let spent = [TxOut {
            value: Amount::from_units(plan.value),
            lock: OutputLock::policy_tree(&root),
        }];
        let cache = SighashCache::new(&tx, &spent, BlockHash(Hash256::from_bytes(self.genesis)))
            .map_err(err)?;
        let message = tree_message(&cache.sighash(0).map_err(err)?, &lh);
        Ok(PreparedSpend {
            plan: plan.clone(),
            message: message.to_bytes(),
            unsigned: tx.encode(),
        })
    }

    fn finish_leaf_spend(
        &self,
        prepared: &PreparedSpend,
        sigs: &[Option<Vec<u8>>],
    ) -> Result<RawLtrTx> {
        let mut tx: Transaction = decode(&prepared.unsigned).map_err(err)?;
        let plan = &prepared.plan;
        let mut items = vec![
            plan.leaf.clone(),
            plan.path.iter().flatten().copied().collect(),
        ];
        if let Some(x) = plan.preimage {
            items.push(x.to_vec());
        }
        items.extend(sigs.iter().map(|s| s.clone().unwrap_or_default()));
        let input = tx
            .inputs
            .first_mut()
            .ok_or_else(|| SwapError::Range("no input".into()))?;
        input.witness = Witness(items);
        Ok(RawLtrTx {
            txid: *tx.txid().as_bytes(),
            bytes: tx.encode(),
        })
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
        let ix = self.sync()?;
        let mut out = Vec::new();
        for txid in &ix.carriers {
            let Some(seen) = ix.txs.get(txid) else {
                continue;
            };
            let mut memo = None;
            let mut trees = Vec::new();
            for (vout, o) in seen.tx.outputs.iter().enumerate() {
                let Ok(vout) = u32::try_from(vout) else {
                    continue;
                };
                if let LockKind::DataCarrier(d) = o.lock.kind() {
                    memo = <[u8; MEMO_LEN]>::try_from(d).ok();
                }
                if o.lock.version == VERSION_POLICY_TREE
                    && let Ok(root) = <[u8; 32]>::try_from(o.lock.program.as_slice())
                {
                    trees.push((LtrOutPoint { txid: *txid, vout }, root, o.value.units()));
                }
            }
            if let Some(memo) = memo {
                out.push(CarrierTx {
                    txid: *txid,
                    memo,
                    tree_outputs: trees,
                });
            }
        }
        Ok(out)
    }

    fn payout_address(&self) -> Result<String> {
        self.address()
    }
}

impl NodeLataris {
    fn estimate_fee(&self, inputs: usize, outputs: usize) -> Result<u64> {
        let witness = inputs
            .checked_mul(ltr_crypto::PUBLIC_KEY_LEN + ltr_crypto::SIGNATURE_LEN + 8)
            .ok_or_else(|| SwapError::overflow("fee"))?;
        let base = inputs
            .saturating_mul(41)
            .saturating_add(outputs.saturating_mul(120))
            .saturating_add(16);
        let weight = base.saturating_mul(4).saturating_add(witness);
        u64::try_from(weight.div_ceil(4))
            .ok()
            .and_then(|v| v.checked_mul(self.fee_rate))
            .ok_or_else(|| SwapError::overflow("fee"))
    }
}
