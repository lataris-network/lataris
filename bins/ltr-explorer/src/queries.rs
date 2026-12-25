//! The API's answers (`docs/EXPLORER.md`), built from the index, the node and the mempool view.
//! Blocking: the HTTP layer runs them on blocking threads.

use std::sync::{Arc, PoisonError};

use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, BlockHash, OutPoint, OutputLock, Transaction, Txid};
use ltr_rpc::json::{bits_hex, lock_json};
use serde_json::{Value, json};

use crate::index::{AddrCursor, AddrTx, BlockRow, TxLoc, addr_key};
use crate::{Explorer, ExplorerError, MempoolView, Result, shown_name};

/// Transactions per page on block and address pages.
pub const PAGE: usize = 25;
/// Mempool transactions listed.
pub const MEMPOOL_LIST: usize = 50;
/// Unspent outputs listed on an address page.
pub const UTXO_LIST: usize = 100;
/// Mempool transactions listed on an address page (the newest; `pending_count` says how many
/// there are).
pub const PENDING_LIST: usize = 100;
/// Blocks the hash-rate estimate looks back over.
pub const HASHRATE_WINDOW: u32 = 120;
/// Stamps listed for one digest (docs/EXPLORER.md, "File stamps"): the earliest confirmed, then
/// those waiting in the mempool; `more` says when there are more confirmed ones.
pub const STAMP_LIST: usize = 20;
/// Fee-rate histogram bucket floors (units/vB).
pub const FEE_BUCKETS: [u64; 11] = [0, 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000];

/// One transaction of a block, as block pages list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxSummary {
    /// Its txid.
    pub txid: Txid,
    /// Fee (units); `None` for the coinbase.
    pub fee: Option<u64>,
    /// Sum of its outputs.
    pub value_out: u64,
    /// Inputs.
    pub inputs: usize,
    /// Outputs.
    pub outputs: usize,
}

fn not_found(what: impl Into<String>) -> ExplorerError {
    ExplorerError::NotFound(what.into())
}

fn bad(what: impl Into<String>) -> ExplorerError {
    ExplorerError::BadRequest(what.into())
}

fn pages(total: usize) -> usize {
    total.div_ceil(PAGE).max(1)
}

impl Explorer {
    /// Difficulty of `bits`: the pow limit's target divided by this target.
    pub fn difficulty(&self, bits: u32) -> String {
        ltr_consensus::pow::difficulty(self.params.pow_limit, bits)
    }

    fn tip_height(&self) -> Result<u32> {
        Ok(self.index.tip()?.map_or(0, |t| t.0))
    }

    fn confirmations(&self, height: u32) -> Result<u32> {
        Ok(self.tip_height()?.saturating_sub(height) + 1)
    }

    fn block_list_json(r: &BlockRow) -> Value {
        json!({
            "height": r.height,
            "hash": r.header.hash().to_string(),
            "time": r.header.time,
            "tx_count": r.tx_count,
            "size": r.size,
            "weight": r.weight,
            "fees": r.fees,
            "reward": r.reward,
        })
    }

    /// `GET /api/summary`.
    pub fn summary(&self) -> Result<Value> {
        let tip = self.index.tip()?;
        let pool = self.mempool();
        let (tip_json, difficulty, hashrate, blocks) = match tip {
            Some((h, hash)) => {
                let row = self
                    .index
                    .block(&hash)?
                    .ok_or_else(|| ExplorerError::Corrupt("tip without block".into()))?;
                let blocks: Vec<Value> = self
                    .index
                    .blocks_below(h + 1, 10)?
                    .iter()
                    .map(Self::block_list_json)
                    .collect();
                (
                    json!({ "height": h, "hash": hash.to_string(), "time": row.header.time }),
                    self.difficulty(row.header.bits),
                    self.hashrate_floor(&row)?,
                    blocks,
                )
            }
            None => (Value::Null, "0.000".into(), 0, Vec::new()),
        };
        Ok(json!({
            "network": self.network().name(),
            "synced": self.is_synced(),
            "tip": tip_json,
            "difficulty": difficulty,
            "hashrate": hashrate,
            "supply": self.index.supply()?,
            "mempool": { "count": pool.txs.len(), "vsize": pool.vsize(), "fees": pool.fees() },
            "blocks": blocks,
            "trust": self.trust_json(),
        }))
    }

    /// What this explorer is, for the notice on every page (review finding R-16).
    fn trust_json(&self) -> Value {
        let operator = self.operator();
        json!({
            "operator": if operator.is_empty() { Value::Null } else { Value::from(operator) },
            "notice": format!(
                "This explorer shows one node’s view of the chain. It checks each block’s proof \
                 of work, required difficulty, time, merkle roots and coinbase amount, and undoes \
                 at most {} blocks when the node changes chains, but it does not check \
                 signatures or spends. To be sure, check with your own node.",
                self.max_reorg()
            ),
            "rejected": self.rejected(),
        })
    }

    /// `GET /api/blocks`.
    pub fn blocks(&self, before: Option<u32>, limit: u32) -> Result<Value> {
        let limit = limit.clamp(1, 100);
        let top = self.tip_height()?.saturating_add(1);
        let before = before.unwrap_or(top).min(top);
        let rows = self.index.blocks_below(before, limit)?;
        let next = rows
            .last()
            .map(|r| r.height)
            .filter(|h| *h > 0)
            .map_or(Value::Null, |h| json!(h));
        Ok(json!({
            "blocks": rows.iter().map(Self::block_list_json).collect::<Vec<_>>(),
            "next": next,
        }))
    }

    fn resolve_block(&self, id: &str) -> Result<BlockRow> {
        let hash = if id.len() < 64 && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            let height: u32 = id.parse().map_err(|_| bad("height out of range"))?;
            self.index
                .hash_at(height)?
                .ok_or_else(|| not_found(format!("no block at height {height}")))?
        } else {
            id.parse::<BlockHash>()
                .map_err(|_| bad("expected a block height or hash"))?
        };
        self.index
            .block(&hash)?
            .ok_or_else(|| not_found(format!("block {hash} is not on the active chain")))
    }

    /// The transactions of an indexed block, with fees (cached). One read of the block at a
    /// time, within the room for node reads ([`Explorer::with_node_reads`]).
    fn block_txs(&self, row: &BlockRow) -> Result<Arc<Vec<TxSummary>>> {
        let hash = row.header.hash();
        let cached = || {
            self.block_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&hash)
        };
        self.block_reads.get(&hash, cached, || {
            let _room = self.node_reads.reserve(crate::block_read_cost(row.size))?;
            let block = self.node.block(&hash)?;
            let mut out = Vec::with_capacity(block.txs.len());
            for tx in &block.txs {
                let value_out = tx.outputs.iter().map(|o| o.value.units()).sum::<u64>();
                let fee = if tx.is_coinbase() {
                    None
                } else {
                    let mut value_in = 0u64;
                    for i in &tx.inputs {
                        let prev = self.index.output(&i.prevout)?.ok_or_else(|| {
                            ExplorerError::Corrupt(format!(
                                "unknown prevout {}:{}",
                                i.prevout.txid, i.prevout.vout
                            ))
                        })?;
                        value_in = value_in.saturating_add(prev.value);
                    }
                    Some(value_in.saturating_sub(value_out))
                };
                out.push(TxSummary {
                    txid: tx.txid(),
                    fee,
                    value_out,
                    inputs: tx.inputs.len(),
                    outputs: tx.outputs.len(),
                });
            }
            let out = Arc::new(out);
            self.block_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .put(hash, Arc::clone(&out));
            Ok(out)
        })
    }

    /// `GET /api/block/<id>`.
    pub fn block(&self, id: &str, page: usize) -> Result<Value> {
        let row = self.resolve_block(id)?;
        let hash = row.header.hash();
        let txs = self.block_txs(&row)?;
        let total_pages = pages(txs.len());
        let page = page.min(total_pages - 1);
        let list: Vec<Value> = txs
            .iter()
            .skip(page * PAGE)
            .take(PAGE)
            .map(|t| {
                json!({
                    "txid": t.txid.to_string(),
                    "fee": t.fee,
                    "value_out": t.value_out,
                    "inputs": t.inputs,
                    "outputs": t.outputs,
                    "coinbase": t.fee.is_none(),
                })
            })
            .collect();
        let next = self.index.hash_at(row.height + 1)?;
        let h = &row.header;
        Ok(json!({
            "hash": hash.to_string(),
            "height": row.height,
            "confirmations": self.confirmations(row.height)?,
            "version": h.version,
            "previousblockhash": (row.height > 0).then(|| h.prev_hash.to_string()),
            "nextblockhash": next.map(|n| n.to_string()),
            "merkleroot": h.merkle_root.to_string(),
            "witnessroot": h.witness_root.to_string(),
            "time": h.time,
            "bits": bits_hex(h.bits),
            "nonce": h.nonce,
            "difficulty": self.difficulty(h.bits),
            "size": row.size,
            "weight": row.weight,
            "tx_count": row.tx_count,
            "fees": row.fees,
            "reward": row.reward,
            "unclaimed": row.unclaimed,
            "sigs": row.sigs,
            "work_behind": self.work_behind(row.height)?,
            "txs": list,
            "page": page,
            "pages": total_pages,
        }))
    }

    /// A confirmed transaction from the cache, if there.
    pub(crate) fn cached_tx(&self, txid: &Txid) -> Option<Arc<Transaction>> {
        self.tx_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(txid)
    }

    /// A confirmed transaction at `loc`, in a block of `block_size` bytes (cached). One read of
    /// it at a time, within the room for node reads ([`Explorer::with_node_reads`]).
    pub(crate) fn confirmed_tx(
        &self,
        txid: &Txid,
        loc: &TxLoc,
        block_size: u32,
    ) -> Result<Arc<Transaction>> {
        self.tx_reads.get(
            txid,
            || self.cached_tx(txid),
            || {
                let _room = self
                    .node_reads
                    .reserve(crate::tx_read_cost(loc.size, block_size))?;
                let tx = Arc::new(self.node.tx(txid, Some(&loc.block))?.ok_or_else(|| {
                    ExplorerError::Node(format!("{txid} is not in block {}", loc.block))
                })?);
                self.tx_cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .put(*txid, Arc::clone(&tx));
                Ok(tx)
            },
        )
    }

    /// The output `op` spends: from the index, or from a mempool parent.
    fn prevout(&self, op: &OutPoint, pool: &MempoolView) -> Result<Option<(u64, OutputLock)>> {
        if let Some(row) = self.index.output(op)? {
            return Ok(Some((row.value, row.lock)));
        }
        Ok(pool
            .txs
            .get(&op.txid)
            .and_then(|p| {
                usize::try_from(op.vout)
                    .ok()
                    .and_then(|n| p.tx.outputs.get(n))
            })
            .map(|o| (o.value.units(), o.lock.clone())))
    }

    /// `GET /api/tx/<txid>`.
    pub fn tx(&self, txid: &str) -> Result<Value> {
        let txid: Txid = txid.parse().map_err(|_| bad("expected a txid"))?;
        let pool = self.mempool();
        let (tx, status) = if let Some(loc) = self.index.tx(&txid)? {
            let row = self
                .index
                .block(&loc.block)?
                .ok_or_else(|| ExplorerError::Corrupt("tx in an unindexed block".into()))?;
            (
                self.confirmed_tx(&txid, &loc, row.size)?,
                json!({
                    "confirmed": true,
                    "block_hash": loc.block.to_string(),
                    "block_height": loc.height,
                    "block_time": row.header.time,
                    "confirmations": self.confirmations(loc.height)?,
                    "work_behind": self.work_behind(loc.height)?,
                }),
            )
        } else if let Some(m) = pool.txs.get(&txid) {
            (
                Arc::clone(&m.tx),
                json!({ "confirmed": false, "first_seen": m.time }),
            )
        } else {
            return Err(not_found(format!("no transaction {txid}")));
        };
        // The answer takes memory in proportion to the transaction: room is reserved as for a
        // read.
        let _room = self
            .node_reads
            .reserve(crate::answer_cost(tx.total_size()))?;
        let network = self.network();
        let rules = self.next_rules()?;
        let coinbase = tx.is_coinbase();
        let mut value_in = 0u64;
        let mut vin = Vec::with_capacity(tx.inputs.len());
        for (n, i) in tx.inputs.iter().enumerate() {
            if coinbase {
                let data = i
                    .witness
                    .items()
                    .first()
                    .map_or_else(String::new, hex::encode);
                vin.push(json!({ "n": n, "coinbase": data }));
                continue;
            }
            let mut v =
                json!({ "n": n, "txid": i.prevout.txid.to_string(), "vout": i.prevout.vout });
            if let Some((value, lock)) = self.prevout(&i.prevout, &pool)? {
                value_in = value_in.saturating_add(value);
                ltr_rpc::json::set(&mut v, "value", json!(value));
                ltr_rpc::json::set(&mut v, "lock", lock_json(&lock, network, rules));
            }
            vin.push(v);
        }
        let mut value_out = 0u64;
        let mut vout = Vec::with_capacity(tx.outputs.len());
        for (n, o) in tx.outputs.iter().enumerate() {
            let n32 = u32::try_from(n).map_err(|_| bad("too many outputs"))?;
            value_out = value_out.saturating_add(o.value.units());
            let mut v = json!({ "n": n, "value": o.value.units(), "lock": lock_json(&o.lock, network, rules) });
            let spent = self
                .index
                .output(&OutPoint::new(txid, n32))?
                .and_then(|r| r.spent_by)
                .map(|(t, i)| json!({ "txid": t.to_string(), "vin": i, "confirmed": true }))
                .or_else(|| {
                    // A mempool spender, from the view's spender table (worked out once per
                    // mempool refresh).
                    pool.spender(&OutPoint::new(txid, n32)).map(
                        |(t, i)| json!({ "txid": t.to_string(), "vin": i, "confirmed": false }),
                    )
                });
            if let Some(s) = spent {
                ltr_rpc::json::set(&mut v, "spent_by", s);
            }
            vout.push(v);
        }
        let fee = (!coinbase).then(|| value_in.saturating_sub(value_out));
        let vsize = tx.vsize();
        Ok(json!({
            "txid": txid.to_string(),
            "wtxid": tx.wtxid().to_string(),
            "version": tx.version,
            "locktime": tx.lock_time,
            "size": tx.total_size(),
            "vsize": vsize,
            "weight": tx.weight(),
            "coinbase": coinbase,
            "fee": fee,
            "fee_rate": fee.map(|f| f.saturating_mul(1000) / vsize.max(1)),
            "value_out": value_out,
            "status": status,
            "vin": vin,
            "vout": vout,
            "hex_size": tx.encode().len(),
        }))
    }

    /// `GET /api/address/<address>`: its totals, a page of its confirmed history (the newest,
    /// or older or newer than a cursor: [`AddrCursor`], `older`/`newer` in the answer), its
    /// mempool transactions (the newest [`PENDING_LIST`]) and unspent outputs.
    pub fn address(&self, address: &str, at: Option<AddrCursor>) -> Result<Value> {
        let addr = Address::parse_for(address, self.network())
            .map_err(|e| bad(format!("not a {} address: {e}", shown_name(self.network()))))?;
        let lock = addr.lock();
        let key = addr_key(&lock);
        let stats = self.index.addr_stats(&key)?;
        let total = usize::try_from(stats.tx_count).unwrap_or(usize::MAX);
        let page = self.index.addr_txs(&key, at, PAGE)?;
        let cursor = |t: &AddrTx| format!("{}.{}", t.height, t.position);
        let older = page
            .more_older
            .then(|| page.txs.last().map(cursor))
            .flatten();
        let newer = page
            .more_newer
            .then(|| page.txs.first().map(cursor))
            .flatten();
        let txs: Vec<Value> = page
            .txs
            .iter()
            .map(|t| {
                json!({
                    "txid": t.txid.to_string(),
                    "height": t.height,
                    "time": t.time,
                    "received": t.received,
                    "sent": t.sent,
                })
            })
            .collect();
        let pool = self.mempool();
        let pending = pool.of_address(&key);
        let utxos: Vec<Value> = self
            .index
            .addr_utxos(&key, UTXO_LIST)?
            .iter()
            .map(|(op, row)| {
                json!({
                    "txid": op.txid.to_string(),
                    "vout": op.vout,
                    "value": row.value,
                    "height": row.height,
                    "coinbase": row.coinbase,
                })
            })
            .collect();
        Ok(json!({
            "address": addr.to_string(),
            "type": lock_json(&lock, self.network(), self.next_rules()?).get("type").cloned(),
            "balance": stats.balance,
            "received": stats.received,
            "sent": stats.sent,
            "tx_count": stats.tx_count,
            "utxo_count": stats.utxo_count,
            "txs": txs,
            "pages": pages(total),
            "older": older,
            "newer": newer,
            "pending_count": pending.len(),
            "pending": pending
                .iter()
                .take(PENDING_LIST)
                .map(|p| json!({
                    "txid": p.txid.to_string(), "time": p.time, "received": p.received, "sent": p.sent,
                }))
                .collect::<Vec<_>>(),
            "utxos": utxos,
        }))
    }

    /// `GET /api/mempool`, from the view as worked out at the last mempool refresh.
    pub fn mempool_json(&self) -> Value {
        let pool = self.mempool();
        json!({
            "count": pool.txs.len(),
            "vsize": pool.vsize(),
            "fees": pool.fees(),
            "histogram": pool
                .histogram()
                .iter()
                .map(|(floor, count, vsize)| json!({ "min_fee_rate": floor, "count": count, "vsize": vsize }))
                .collect::<Vec<_>>(),
            "txs": pool
                .newest()
                .take(MEMPOOL_LIST)
                .map(|(txid, m)| json!({
                    "txid": txid.to_string(),
                    "fee": m.fee,
                    "vsize": m.vsize,
                    "fee_rate": m.fee.saturating_mul(1000) / m.vsize.max(1),
                    "time": m.time,
                }))
                .collect::<Vec<_>>(),
        })
    }

    /// `GET /api/search?q=`.
    pub fn search(&self, q: &str) -> Result<Value> {
        let q = q.trim();
        if q.is_empty() {
            return Err(bad("empty search"));
        }
        if q.len() <= 10 && q.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(h) = q.parse::<u32>()
                && let Some(hash) = self.index.hash_at(h)?
            {
                return Ok(json!({ "type": "block", "id": hash.to_string() }));
            }
            return Err(not_found(format!("no block at height {q}")));
        }
        if q.len() == 64 && q.bytes().all(|b| b.is_ascii_hexdigit()) {
            let lower = q.to_ascii_lowercase();
            if let Ok(hash) = lower.parse::<BlockHash>()
                && self.index.block(&hash)?.is_some()
            {
                return Ok(json!({ "type": "block", "id": lower }));
            }
            if let Ok(txid) = lower.parse::<Txid>()
                && (self.index.tx(&txid)?.is_some() || self.mempool().txs.contains_key(&txid))
            {
                return Ok(json!({ "type": "tx", "id": lower }));
            }
            return Err(not_found("no block or transaction with that hash"));
        }
        match Address::parse_for(q, self.network()) {
            Ok(a) => Ok(json!({ "type": "address", "id": a.to_string() })),
            Err(_) => Err(not_found(format!(
                "nothing matches: expected a height, block hash, txid or {} address",
                self.network().name()
            ))),
        }
    }

    /// `GET /api/stamp/<digest>` (docs/EXPLORER.md, "File stamps"): the transactions carrying
    /// the stamp of `digest` (a file's `TaggedHash("LTR/stamp", file)`, worked out where the file
    /// is: the page hashes it in the browser): the earliest confirmed first, with their blocks,
    /// then those waiting in the mempool; at most [`STAMP_LIST`].
    pub fn stamp(&self, digest: &str) -> Result<Value> {
        let digest = digest.trim();
        let parsed: ltr_primitives::stamp::Hash256 = (digest.len() == 64)
            .then(|| digest.parse().ok())
            .flatten()
            .ok_or_else(|| bad("expected a stamp digest: 64 hex characters"))?;
        let snap = self.index.snapshot()?;
        let tip = snap.tip()?.map_or(0, |t| t.0);
        let (rows, more) = snap.stamps(&parsed, STAMP_LIST)?;
        let mut stamps = Vec::with_capacity(rows.len());
        for r in &rows {
            let hash = snap
                .hash_at(r.height)?
                .ok_or_else(|| ExplorerError::Corrupt("a stamp in an unindexed block".into()))?;
            let row = snap
                .block(&hash)?
                .ok_or_else(|| ExplorerError::Corrupt("a stamp in an unindexed block".into()))?;
            stamps.push(json!({
                "txid": r.txid.to_string(),
                "vout": r.vout,
                "confirmed": true,
                "block_height": r.height,
                "block_hash": hash.to_string(),
                "block_time": row.header.time,
                "confirmations": tip.saturating_sub(r.height) + 1,
            }));
        }
        let pool = self.mempool();
        // Oldest first; a transaction the index already holds (the mempool view not yet
        // refreshed after its block) is listed once, as confirmed.
        for (txid, vout) in pool.stamps_of(&parsed).iter().rev() {
            if stamps.len() >= STAMP_LIST {
                break;
            }
            if snap.tx(txid)?.is_some() {
                continue;
            }
            let first_seen = pool.txs.get(txid).map(|m| m.time);
            stamps.push(json!({
                "txid": txid.to_string(),
                "vout": vout,
                "confirmed": false,
                "first_seen": first_seen,
                "confirmations": 0,
            }));
        }
        Ok(json!({
            "digest": parsed.to_string(),
            "found": !stamps.is_empty(),
            "stamps": stamps,
            "more": more,
            "tip_height": tip,
        }))
    }

    /// `GET /api/health`.
    pub fn health(&self) -> Result<Value> {
        Ok(json!({
            "ok": self.is_synced() && self.rejected().is_none(),
            "rejected": self.rejected(),
            "height": self.index.tip()?.map(|t| t.0),
            "node_height": self.node_height(),
        }))
    }
}
