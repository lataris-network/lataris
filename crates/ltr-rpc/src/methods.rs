//! RPC method implementations. Each runs on a blocking thread and takes the node lock briefly.

mod message;
mod net;

pub(crate) use net::NET_METHODS;

use std::collections::HashSet;
use std::str::FromStr;
use std::time::Duration;

use ltr_chain::{BlockEntry, BlockOutcome, ChainError, SnapshotError};
use ltr_mempool::MempoolError;
use ltr_node::{ChangeCount, Node, NodeError, mining, now};
use ltr_p2p::P2p;
use ltr_primitives::encode::Encode;
use ltr_primitives::lock::{VERSION_P2HYB, VERSION_P2SLH};
use ltr_primitives::{
    Address, Amount, Block, BlockHash, Network, OutPoint, Transaction, Txid, decode,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::error::{
    DESERIALIZATION_ERROR, INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER, METHOD_NOT_FOUND, MISC_ERROR,
    RpcError, VERIFY_ALREADY_IN_CHAIN, VERIFY_ERROR, VERIFY_REJECTED,
};
use crate::json::{
    bits_hex, block_json, header_json, lock_json, mempool_entry_json, next_rules, set, target_hex,
    template_json, tx_json,
};

type R = Result<Value, RpcError>;

/// Every method but the network ones, for `help`. Each also needs a role in
/// [`crate::access::METHOD_ROLES`].
pub const METHODS: &[&str] = &[
    "decoderawtransaction",
    "dumptxoutset",
    "estimatesmartfee",
    "generatetoaddress",
    "getbestblockhash",
    "getblock",
    "getblockchaininfo",
    "getblockcount",
    "getblockfilter",
    "getblockhash",
    "getblockheader",
    "getblocktemplate",
    "getchainstates",
    "gethealth",
    "getindexinfo",
    "getmempoolentry",
    "getmempoolinfo",
    "getrawmempool",
    "getrawtransaction",
    "gettxout",
    "gettxoutproof",
    "gettxoutsetinfo",
    "help",
    "invalidateblock",
    "loadtxoutset",
    "reconsiderblock",
    "savemempool",
    "sendrawtransaction",
    "stop",
    "submitblock",
    "uptime",
    "validateaddress",
    "verifymessage",
    "verifytxoutproof",
];

/// Positional parameters.
struct Params<'a>(&'a [Value]);

impl Params<'_> {
    fn get(&self, i: usize) -> Option<&Value> {
        self.0.get(i).filter(|v| !v.is_null())
    }

    fn str(&self, i: usize, name: &str) -> Result<&str, RpcError> {
        self.get(i).and_then(Value::as_str).ok_or_else(|| {
            RpcError::params(format!("parameter {} ({name}) must be a string", i + 1))
        })
    }

    fn u64(&self, i: usize, name: &str) -> Result<u64, RpcError> {
        self.get(i).and_then(Value::as_u64).ok_or_else(|| {
            RpcError::params(format!(
                "parameter {} ({name}) must be a non-negative integer",
                i + 1
            ))
        })
    }

    fn u64_or(&self, i: usize, name: &str, default: u64) -> Result<u64, RpcError> {
        if self.get(i).is_none() {
            Ok(default)
        } else {
            self.u64(i, name)
        }
    }

    fn bool_or(&self, i: usize, name: &str, default: bool) -> Result<bool, RpcError> {
        match self.get(i) {
            None => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            // Many JSON-RPC clients send verbosity as 0/1 too.
            Some(Value::Number(n)) => Ok(n.as_u64().is_some_and(|n| n != 0)),
            Some(_) => Err(RpcError::params(format!(
                "parameter {} ({name}) must be a boolean",
                i + 1
            ))),
        }
    }

    fn parse<T: FromStr>(&self, i: usize, name: &str) -> Result<T, RpcError> {
        self.str(i, name)?.parse().map_err(|_| {
            RpcError::new(
                INVALID_PARAMETER,
                format!("{name} must be 64 hex characters"),
            )
        })
    }

    fn hex(&self, i: usize, name: &str) -> Result<Vec<u8>, RpcError> {
        hex::decode(self.str(i, name)?)
            .map_err(|_| RpcError::new(DESERIALIZATION_ERROR, format!("{name} is not valid hex")))
    }

    fn u32(&self, i: usize, name: &str) -> Result<u32, RpcError> {
        u32::try_from(self.u64(i, name)?)
            .map_err(|_| RpcError::params(format!("{name} out of range")))
    }
}

fn not_found(what: &str) -> RpcError {
    RpcError::new(INVALID_ADDRESS_OR_KEY, format!("{what} not found"))
}

fn chain_err(e: &ChainError) -> RpcError {
    RpcError::internal(e.to_string())
}

/// A block whose header is known but whose data is not stored: deleted by pruning ([CHAIN-5]), or
/// never downloaded.
fn block_unavailable(e: &BlockEntry) -> RpcError {
    if e.is_pruned() {
        RpcError::new(
            MISC_ERROR,
            "block not available (pruned data): this node prunes old blocks",
        )
    } else {
        RpcError::new(MISC_ERROR, "block not available (header only)")
    }
}

/// Run `method` with `params`. `p2p` is the network service, if it runs.
#[allow(clippy::too_many_lines)] // one flat dispatch table reads better than several split ones
pub fn call(
    node: &Node,
    p2p: Option<&P2p>,
    shutdown: &Notify,
    method: &str,
    params: &[Value],
) -> R {
    // A method without a role in the table is served to nobody ([`crate::access`]).
    if crate::access::required_role(method).is_none() {
        return Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        ));
    }
    let p = Params(params);
    if let Some(r) = net::call(node, p2p, method, &p) {
        return r;
    }
    match method {
        "help" => {
            let mut all: Vec<&str> = METHODS.iter().chain(NET_METHODS).copied().collect();
            all.sort_unstable();
            Ok(json!(all))
        }
        "uptime" => Ok(json!(now().saturating_sub(node.started()))),
        "stop" => {
            shutdown.notify_one();
            Ok(json!("latarisd stopping"))
        }
        "getblockchaininfo" => Ok(blockchain_info(node)),
        "getbestblockhash" => Ok(json!(node.state().chain.tip().hash.to_string())),
        "getblockcount" => Ok(json!(node.state().chain.height())),
        "getblockhash" => {
            let h = p.u32(0, "height")?;
            node.state()
                .chain
                .block_hash(h)
                .map(|b| json!(b.to_string()))
                .ok_or_else(|| RpcError::new(INVALID_PARAMETER, "block height out of range"))
        }
        "getblockheader" => {
            let hash: BlockHash = p.parse(0, "blockhash")?;
            let verbose = p.bool_or(1, "verbose", true)?;
            let st = node.state();
            let e = st.chain.entry(&hash).ok_or_else(|| not_found("block"))?;
            Ok(if verbose {
                header_json(e, &st.chain)
            } else {
                json!(hex::encode(e.header.to_bytes()))
            })
        }
        "getblock" => get_block(node, &p),
        "getrawtransaction" => get_raw_transaction(node, &p),
        "getindexinfo" => {
            let mut v = json!({});
            if let Some(index) = node.txindex() {
                let i = index.info(node);
                set(
                    &mut v,
                    "txindex",
                    json!({"synced": i.synced, "best_block_height": i.best_height}),
                );
            }
            if let Some(index) = node.blockfilterindex() {
                let best = index.best();
                let synced = best.is_some_and(|(h, _)| h == node.state().chain.tip().hash);
                set(
                    &mut v,
                    "basic block filter index",
                    json!({"synced": synced, "best_block_height": best.map(|b| b.1)}),
                );
            }
            Ok(v)
        }
        "getblockfilter" => get_block_filter(node, &p),
        "dumptxoutset" => dump_tx_out_set(node, &p),
        "loadtxoutset" => load_tx_out_set(node, &p),
        "getchainstates" => Ok(chainstates(node)),
        "gethealth" => Ok(crate::health::check(node, p2p).to_json()),
        "decoderawtransaction" => {
            let tx = decode_tx(&p.hex(0, "hexstring")?)?;
            Ok(tx_json(
                &tx,
                node.network(),
                next_rules(&node.state().chain),
            ))
        }
        "sendrawtransaction" => send_raw_transaction(node, &p),
        "gettxout" => get_tx_out(node, &p),
        "gettxoutproof" => get_tx_out_proof(node, &p),
        "verifytxoutproof" => verify_tx_out_proof(node, &p),
        "gettxoutsetinfo" => utxo_set_info(node).map(|(_, v)| v),
        "getmempoolinfo" => {
            let i = node.state().mempool.info();
            Ok(json!({
                "loaded": true,
                "size": i.count,
                "bytes": i.vsize,
                "total_fee_units": i.total_fee,
                "maxmempool": i.max_vsize,
                "minrelayfeerate": i.min_relay_fee_rate,
            }))
        }
        "getrawmempool" => {
            let verbose = p.bool_or(0, "verbose", false)?;
            let st = node.state();
            let entries = st.mempool.entries();
            Ok(if verbose {
                let mut m = serde_json::Map::new();
                for e in entries {
                    m.insert(e.txid.to_string(), mempool_entry_json(e, &st.mempool));
                }
                Value::Object(m)
            } else {
                json!(
                    entries
                        .iter()
                        .map(|e| e.txid.to_string())
                        .collect::<Vec<_>>()
                )
            })
        }
        "getmempoolentry" => {
            let txid: Txid = p.parse(0, "txid")?;
            let st = node.state();
            let e = st
                .mempool
                .get(&txid)
                .ok_or_else(|| not_found("transaction in mempool"))?;
            Ok(mempool_entry_json(e, &st.mempool))
        }
        "savemempool" => {
            node.save_mempool()
                .map_err(|e| RpcError::new(MISC_ERROR, e.to_string()))?;
            Ok(Value::Null)
        }
        "getblocktemplate" => get_block_template(node, &p),
        "submitblock" => submit_block(node, &p),
        "generatetoaddress" => generate(node, &p),
        "estimatesmartfee" => {
            let target = p.u32(0, "conf_target")?.clamp(1, ltr_mempool::MAX_TARGET);
            let (rate, source) = node.estimate_fee(target);
            Ok(json!({ "feerate": rate, "unit": "units/vB", "blocks": target, "source": source }))
        }
        "validateaddress" => Ok(validate_address(node, p.str(0, "address")?)),
        "verifymessage" => message::verify_message(node.network(), &p),
        "invalidateblock" => {
            let hash: BlockHash = p.parse(0, "blockhash")?;
            node.invalidate_block(hash)
                .map_err(|e| block_change_err(node, &e))?;
            Ok(Value::Null)
        }
        "reconsiderblock" => {
            let hash: BlockHash = p.parse(0, "blockhash")?;
            node.reconsider_block(hash)
                .map_err(|e| block_change_err(node, &e))?;
            Ok(Value::Null)
        }
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        )),
    }
}

fn block_change_err(node: &Node, e: &ChainError) -> RpcError {
    match e {
        ChainError::UnknownBlock(_) => not_found("block"),
        // [CHAIN-6]: the chainstate refuses with the snapshot's base.
        ChainError::Pruned(h) if node.state().chain.snapshot_base() == Some(*h) => RpcError::new(
            MISC_ERROR,
            format!(
                "the active chain cannot move at or below the UTXO snapshot's base {h} until \
                 background validation completes"
            ),
        ),
        other => RpcError::new(MISC_ERROR, other.to_string()),
    }
}

/// Where `dumptxoutset` writes: a name relative to the node's data directory
/// (`<datadir>/<network>/`), resolved there. An absolute path or a `..` component is refused
/// (-8), so no RPC caller can make the node write a file anywhere else.
fn dump_path(node: &Node, p: &Params<'_>) -> Result<std::path::PathBuf, RpcError> {
    use std::path::Component;
    let given = std::path::Path::new(p.str(0, "path")?);
    let inside = given
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && given
            .components()
            .any(|c| matches!(c, Component::Normal(_)));
    if !inside {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            format!(
                "dumptxoutset writes only inside the node's data directory: give a file name \
                 relative to it, without '..' (not {:?})",
                given.display().to_string()
            ),
        ));
    }
    Ok(node.dir().join(given))
}

/// A file path given to `loadtxoutset`: relative paths are under the node's data directory
/// (`<datadir>/<network>/`).
fn snapshot_path(node: &Node, p: &Params<'_>) -> Result<std::path::PathBuf, RpcError> {
    let given = std::path::Path::new(p.str(0, "path")?);
    if given.as_os_str().is_empty() {
        return Err(RpcError::params("path must not be empty"));
    }
    Ok(if given.is_absolute() {
        given.to_path_buf()
    } else {
        node.dir().join(given)
    })
}

fn snapshot_err(e: &NodeError) -> RpcError {
    match e {
        NodeError::Snapshot(SnapshotError::Chain(c)) => chain_err(c),
        other => RpcError::new(MISC_ERROR, other.to_string()),
    }
}

/// `dumptxoutset <path>` ([CHAIN-6]): the UTXO set at the tip, in the snapshot format, written
/// inside the data directory ([`dump_path`]).
fn dump_tx_out_set(node: &Node, p: &Params<'_>) -> R {
    let path = dump_path(node, p)?;
    let d = node.dump_tx_out_set(&path).map_err(|e| snapshot_err(&e))?;
    Ok(json!({
        "coins_written": d.coin_count,
        "base_hash": d.base.to_string(),
        "base_height": d.height,
        "path": d.path.display().to_string(),
        "txoutset_hash": d.utxo_hash.to_string(),
    }))
}

/// `loadtxoutset <path>` ([CHAIN-6]): load a trusted snapshot as the active chainstate.
fn load_tx_out_set(node: &Node, p: &Params<'_>) -> R {
    let path = snapshot_path(node, p)?;
    let s = node.load_tx_out_set(&path).map_err(|e| snapshot_err(&e))?;
    Ok(json!({
        "coins_loaded": s.coin_count,
        "tip_hash": s.base.to_string(),
        "base_height": s.base_height,
        "path": path.display().to_string(),
        "status": SNAPSHOT_STATUS,
    }))
}

/// How an unvalidated snapshot chainstate is described ([CHAIN-6]).
const SNAPSHOT_STATUS: &str = "assumed-valid snapshot, background validation in progress";

/// `getchainstates` ([CHAIN-6]): the chainstate validated from genesis, then, while a snapshot is
/// being validated, the snapshot chainstate (the active one).
fn chainstates(node: &Node) -> Value {
    let st = node.state();
    let c = &st.chain;
    let tip = c.tip();
    let mut list = Vec::new();
    if let Some(s) = c.snapshot() {
        list.push(json!({
            "blocks": s.validated_height,
            "bestblockhash": s.validated_tip.to_string(),
            "validated": true,
            "status": "background validation from genesis",
            "progress": progress(s.validated_height, s.base_height),
        }));
        list.push(json!({
            "blocks": tip.height,
            "bestblockhash": tip.hash.to_string(),
            "snapshot_blockhash": s.base.to_string(),
            "validated": false,
            "status": SNAPSHOT_STATUS,
        }));
    } else {
        let mut v = json!({
            "blocks": tip.height,
            "bestblockhash": tip.hash.to_string(),
            "validated": true,
            "status": "fully validated",
        });
        if let Some(base) = c.validated_snapshot() {
            set(&mut v, "snapshot_blockhash", json!(base.to_string()));
        }
        list.push(v);
    }
    json!({ "headers": c.best_header().height, "chainstates": list })
}

/// `done / of`, as a fraction with 4 decimals, from integers ([CHAIN-6] progress).
pub(crate) fn progress(done: u32, of: u32) -> String {
    if of == 0 {
        return "1.0000".into();
    }
    let per_10k = u64::from(done.min(of)) * 10_000 / u64::from(of);
    format!("{}.{:04}", per_10k / 10_000, per_10k % 10_000)
}

/// `getblockchaininfo.savings`: from which height savings outputs ([LOCK-6], [LOCK-7]) are active,
/// whether they are in the block at `next`, from which height wallets offer and pay them ([WAL-12]),
/// and the address versions ([ADDR-1]) to accept at `next` by that: what a caller of the SDKs passes
/// as the active versions, as they know no height of their own.
fn savings_state(p: &ltr_consensus::Params, next: u32) -> Value {
    let versions: &[u8] = if p.savings_offered(next) {
        &[VERSION_P2SLH, VERSION_P2HYB]
    } else {
        &[]
    };
    json!({
        "activation_height": p.slh_dsa_activation,
        "active": p.slh_dsa_active(next),
        "offered_from": p.savings_offered_from(),
        "address_versions": versions,
    })
}

fn blockchain_info(node: &Node) -> Value {
    // Before the lock: it takes the node lock itself.
    let ibd = node.is_initial_block_download();
    let st = node.state();
    let c = &st.chain;
    let tip = c.tip();
    let mut v = json!({
        "chain": node.network().name(),
        "blocks": tip.height,
        "bestblockhash": tip.hash.to_string(),
        "bits": bits_hex(tip.header.bits),
        "target": target_hex(tip.header.bits),
        "nextbits": bits_hex(c.next_bits()),
        "time": tip.header.time,
        "mediantime": c.median_time_past(&tip.hash),
        "chainwork": hex::encode(tip.chainwork.to_be_bytes::<32>()),
        "headers": c.best_header().height,
        "genesishash": node.params().genesis_hash.to_string(),
        // [OPS-1]: the tip is more than a day old, or has less work than the minimum.
        "initialblockdownload": ibd,
        // [POW-4]: the engine checking proof of work in this process, and the key of the next block ([POW-2]).
        "pow": ltr_consensus::pow::engine().map_or("none", |e| e.name()),
        "pow_key": c.seed_for_child(tip).map(|k| k.to_string()),
        "savings": savings_state(node.params(), tip.height.saturating_add(1)),
    });
    // [CHAIN-5]: the lowest height from which every block up to the tip is stored.
    let pruned = c.is_pruning() || c.has_pruned();
    set(&mut v, "pruned", json!(pruned));
    if pruned {
        set(&mut v, "pruneheight", json!(c.prune_height().unwrap_or(0)));
    }
    if c.is_pruning() {
        set(&mut v, "prune_target_size", json!(c.prune_target()));
    }
    // [CHAIN-6]: the active chain rests on an assumed-valid UTXO snapshot.
    if let Some(s) = c.snapshot() {
        set(
            &mut v,
            "snapshot",
            json!({
                "status": SNAPSHOT_STATUS,
                "base_hash": s.base.to_string(),
                "base_height": s.base_height,
                "validated_height": s.validated_height,
                "progress": progress(s.validated_height, s.base_height),
            }),
        );
    }
    v
}

fn get_block(node: &Node, p: &Params<'_>) -> R {
    let hash: BlockHash = p.parse(0, "blockhash")?;
    let verbosity = match p.get(1) {
        Some(Value::Bool(b)) => u64::from(*b),
        _ => p.u64_or(1, "verbosity", 1)?,
    };
    let st = node.state();
    let e = st.chain.entry(&hash).ok_or_else(|| not_found("block"))?;
    let block = st
        .chain
        .read_block(&hash)
        .map_err(|e| chain_err(&e))?
        .ok_or_else(|| block_unavailable(e))?;
    Ok(if verbosity == 0 {
        json!(hex::encode(block.encode()))
    } else {
        block_json(&block, e, &st.chain, verbosity)
    })
}

fn decode_tx(bytes: &[u8]) -> Result<Transaction, RpcError> {
    decode::<Transaction>(bytes).map_err(|e| {
        RpcError::new(
            DESERIALIZATION_ERROR,
            format!("transaction decode failed: {e}"),
        )
    })
}

/// `getblockfilter <blockhash> [filtertype]` ([P2P-20]): the block's basic filter and its header.
fn get_block_filter(node: &Node, p: &Params<'_>) -> R {
    let hash: BlockHash = p.parse(0, "blockhash")?;
    if p.get(1).is_some() && p.str(1, "filtertype")? != "basic" {
        return Err(RpcError::new(INVALID_ADDRESS_OR_KEY, "unknown filtertype"));
    }
    let index = node
        .blockfilterindex()
        .ok_or_else(|| RpcError::new(MISC_ERROR, "index is not enabled for filtertype basic"))?;
    if node.state().chain.entry(&hash).is_none() {
        return Err(not_found("block"));
    }
    let filter = index
        .get(&hash)
        .map_err(|e| chain_err(&e))?
        .ok_or_else(|| {
            RpcError::new(
                MISC_ERROR,
                "filter not found: the index has not reached this block",
            )
        })?;
    Ok(json!({
        "filter": hex::encode(&filter.filter),
        "header": filter.header.to_string(),
    }))
}

fn get_raw_transaction(node: &Node, p: &Params<'_>) -> R {
    let txid: Txid = p.parse(0, "txid")?;
    let verbose = p.bool_or(1, "verbose", false)?;
    let given: Option<BlockHash> = if p.get(2).is_some() {
        Some(p.parse(2, "blockhash")?)
    } else {
        None
    };
    let network = node.network();
    if given.is_none() {
        let st = node.state();
        if let Some(e) = st.mempool.get(&txid) {
            if !verbose {
                return Ok(json!(hex::encode(e.tx.encode())));
            }
            let mut v = tx_json(&e.tx, network, next_rules(&st.chain));
            set(&mut v, "confirmations", json!(0));
            return Ok(v);
        }
    }
    // Not in the mempool: the given block, or the one the transaction index knows.
    let hash = match (given, node.txindex()) {
        (Some(h), _) => h,
        (None, Some(index)) => {
            index
                .lookup(&txid)
                .map_err(|e| chain_err(&e))?
                .ok_or_else(|| {
                    RpcError::new(
                        INVALID_ADDRESS_OR_KEY,
                        "no such mempool or blockchain transaction",
                    )
                })?
        }
        (None, None) => {
            return Err(RpcError::new(
                INVALID_ADDRESS_OR_KEY,
                "no such mempool transaction; give the block hash to look in a block, or start the \
                 node with --txindex",
            ));
        }
    };
    let st = node.state();
    let e = st.chain.entry(&hash).ok_or_else(|| not_found("block"))?;
    let block = st
        .chain
        .read_block(&hash)
        .map_err(|e| chain_err(&e))?
        .ok_or_else(|| block_unavailable(e))?;
    let tx = block.txs.iter().find(|t| t.txid() == txid).ok_or_else(|| {
        RpcError::new(
            INVALID_ADDRESS_OR_KEY,
            "no such transaction in the given block",
        )
    })?;
    if !verbose {
        return Ok(json!(hex::encode(tx.encode())));
    }
    let mut v = tx_json(tx, network, next_rules(&st.chain));
    set(&mut v, "blockhash", json!(hash.to_string()));
    set(&mut v, "blockheight", json!(e.height));
    set(&mut v, "blocktime", json!(e.header.time));
    set(
        &mut v,
        "confirmations",
        header_json(e, &st.chain)
            .get("confirmations")
            .cloned()
            .unwrap_or(Value::Null),
    );
    Ok(v)
}

/// The most txids one `gettxoutproof` call proves.
pub const MAX_TXOUTPROOF_TXIDS: usize = 100;

/// `gettxoutproof ["txid", …] (blockhash)` ([RPC-1]): a proof that the transactions are in one
/// block (at most [`MAX_TXOUTPROOF_TXIDS`]). Without `blockhash` the transaction index
/// (`--txindex`) names the block of the first.
fn get_tx_out_proof(node: &Node, p: &Params<'_>) -> R {
    use crate::txoutproof::{PartialTree, TxOutProof};
    let list = p
        .get(0)
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::params("parameter 1 (txids) must be an array of txids"))?;
    if list.is_empty() {
        return Err(RpcError::new(INVALID_PARAMETER, "give at least one txid"));
    }
    if list.len() > MAX_TXOUTPROOF_TXIDS {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            format!("at most {MAX_TXOUTPROOF_TXIDS} txids in one proof"),
        ));
    }
    let mut txids: Vec<Txid> = Vec::with_capacity(list.len());
    let mut wanted: HashSet<ltr_crypto::Hash256> = HashSet::with_capacity(list.len());
    for v in list {
        let t: Txid = v
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| RpcError::new(INVALID_PARAMETER, "txid must be 64 hex characters"))?;
        if !wanted.insert(t.0) {
            return Err(RpcError::new(
                INVALID_PARAMETER,
                format!("duplicated txid: {t}"),
            ));
        }
        txids.push(t);
    }
    let hash: BlockHash = if p.get(1).is_some() {
        p.parse(1, "blockhash")?
    } else {
        let index = node.txindex().ok_or_else(|| {
            RpcError::new(
                INVALID_ADDRESS_OR_KEY,
                "give the block hash, or start the node with --txindex",
            )
        })?;
        let first = txids.first().copied().unwrap_or(Txid::ZERO);
        index
            .lookup(&first)
            .map_err(|e| chain_err(&e))?
            .ok_or_else(|| {
                RpcError::new(INVALID_ADDRESS_OR_KEY, "transaction not yet in a block")
            })?
    };
    let st = node.state();
    let e = st.chain.entry(&hash).ok_or_else(|| not_found("block"))?;
    let block = st
        .chain
        .read_block(&hash)
        .map_err(|e| chain_err(&e))?
        .ok_or_else(|| block_unavailable(e))?;
    let ids: Vec<ltr_crypto::Hash256> = block.txs.iter().map(|t| t.txid().0).collect();
    let matched: Vec<bool> = ids.iter().map(|h| wanted.contains(h)).collect();
    if matched.iter().filter(|m| **m).count() != wanted.len() {
        return Err(RpcError::new(
            INVALID_ADDRESS_OR_KEY,
            "not all transactions found in the block",
        ));
    }
    let proof = TxOutProof {
        header: block.header,
        tree: PartialTree::build(&ids, &matched),
    };
    Ok(json!(hex::encode(proof.encode())))
}

/// `verifytxoutproof proof` ([RPC-1]): the txids the proof commits to, only for a block of the
/// active chain whose transaction count the proof matches. Needs no block data, so it works on a
/// pruned node.
fn verify_tx_out_proof(node: &Node, p: &Params<'_>) -> R {
    use crate::txoutproof::TxOutProof;
    let proof = decode::<TxOutProof>(&p.hex(0, "proof")?)
        .map_err(|e| RpcError::new(DESERIALIZATION_ERROR, format!("proof decode failed: {e}")))?;
    let (root, matches) = proof
        .tree
        .extract()
        .map_err(|e| RpcError::new(DESERIALIZATION_ERROR, format!("invalid proof: {e}")))?;
    if root != proof.header.merkle_root {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "invalid proof: its merkle root is not its header's",
        ));
    }
    let hash = proof.header.hash();
    let st = node.state();
    let e = st
        .chain
        .entry(&hash)
        .filter(|_| st.chain.is_active(&hash))
        .ok_or_else(|| {
            RpcError::new(
                INVALID_ADDRESS_OR_KEY,
                "block not found in the active chain",
            )
        })?;
    if e.tx_count != proof.tree.total {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "invalid proof: its transaction count is not the block's",
        ));
    }
    Ok(json!(
        matches
            .iter()
            .map(|(_, h)| h.to_string())
            .collect::<Vec<_>>()
    ))
}

fn send_raw_transaction(node: &Node, p: &Params<'_>) -> R {
    let tx = decode_tx(&p.hex(0, "hexstring")?)?;
    let txid = tx.txid();
    match node.submit_local_tx(tx) {
        Ok(a) => Ok(json!(a.txid.to_string())),
        // Re-sending a known transaction is not an error.
        Err(MempoolError::AlreadyInMempool) => Ok(json!(txid.to_string())),
        Err(MempoolError::AlreadyConfirmed) => Err(RpcError::new(
            VERIFY_ALREADY_IN_CHAIN,
            "transaction already in block chain",
        )),
        Err(MempoolError::MissingInputs(m)) => Err(RpcError::new(
            VERIFY_ERROR,
            format!("missing or spent inputs: {m:?}"),
        )),
        Err(MempoolError::Chain(e)) => Err(RpcError::internal(e)),
        Err(e) => Err(RpcError::new(VERIFY_REJECTED, e.to_string())),
    }
}

fn get_tx_out(node: &Node, p: &Params<'_>) -> R {
    let txid: Txid = p.parse(0, "txid")?;
    let vout = p.u32(1, "n")?;
    let include_mempool = p.bool_or(2, "include_mempool", true)?;
    let op = OutPoint::new(txid, vout);
    let st = node.state();
    let network = node.network();
    let rules = next_rules(&st.chain);
    let best = st.chain.tip().hash.to_string();
    if include_mempool {
        if st.mempool.spender(&op).is_some() {
            return Ok(Value::Null);
        }
        if let Some(out) = st.mempool.output(&op) {
            return Ok(json!({
                "bestblock": best, "confirmations": 0, "value": out.value.to_string(),
                "value_units": out.value.units(), "lock": lock_json(&out.lock, network, rules), "coinbase": false,
            }));
        }
    }
    match st.chain.coin(&op).map_err(|e| chain_err(&e))? {
        Some(c) => Ok(json!({
            "bestblock": best,
            "confirmations": st.chain.height().saturating_sub(c.height) + 1,
            "value": c.output.value.to_string(),
            "value_units": c.output.value.units(),
            "lock": lock_json(&c.output.lock, network, rules),
            "coinbase": c.is_coinbase,
            "height": c.height,
        })),
        None => Ok(Value::Null),
    }
}

/// `gettxoutsetinfo`: the active UTXO set's totals and hash, and the block they are at. Flushes
/// the coin cache and reads every coin under the node lock.
pub(crate) fn utxo_set_info(node: &Node) -> Result<(BlockHash, Value), RpcError> {
    let info = node
        .state()
        .chain
        .utxo_set_info()
        .map_err(|e| chain_err(&e))?;
    let mut v = json!({
        "height": info.height,
        "bestblock": info.best_block.to_string(),
        "txouts": info.txouts,
        "hash_serialized": info.hash.to_string(),
    });
    let total =
        u64::try_from(info.total_units).map_err(|_| RpcError::internal("total above u64"))?;
    crate::json::put_amount(&mut v, "total_amount", Amount::from_units(total));
    Ok((info.best_block, v))
}

/// Whether a call is a `getblocktemplate` long-poll (it names a `longpollid`), which may wait
/// up to [`LONGPOLL_TIMEOUT`] on a blocking thread.
pub(crate) fn is_long_poll(method: &str, params: &[Value]) -> bool {
    method == "getblocktemplate"
        && match params.first() {
            Some(Value::Object(o)) => o.get("longpollid").is_some_and(Value::is_string),
            Some(Value::String(_)) => true,
            _ => false,
        }
}

/// How long a `getblocktemplate` long-poll waits at most.
pub const LONGPOLL_TIMEOUT: Duration = Duration::from_secs(60);
/// A long-poll returns for new mempool transactions only after this long (a new block returns
/// it at once), so a busy mempool does not make miners rebuild work continually.
pub const LONGPOLL_MEMPOOL_DELAY: Duration = Duration::from_secs(5);

/// `getblocktemplate [{"longpollid": id}]`: with a `longpollid` from an earlier template,
/// wait until that template is out of date (or [`LONGPOLL_TIMEOUT`]), then answer.
fn get_block_template(node: &Node, p: &Params<'_>) -> R {
    let longpoll = match p.get(0) {
        Some(Value::Object(o)) => o.get("longpollid").and_then(Value::as_str),
        Some(Value::String(s)) => Some(s.as_str()),
        None => None,
        Some(_) => {
            return Err(RpcError::params(
                "parameter 1 must be a template request object",
            ));
        }
    };
    if let Some(id) = longpoll {
        let seen = ChangeCount::from_id(id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMETER, "malformed longpollid"))?;
        node.wait_for_change(seen, LONGPOLL_MEMPOOL_DELAY, LONGPOLL_TIMEOUT);
    }
    // Counts first: a change after this point makes the template's id stale, never missed.
    let id = node.change_count().to_id();
    let t = mining::template(&node.state(), now());
    Ok(template_json(&t, node.network(), &id))
}

fn submit_block(node: &Node, p: &Params<'_>) -> R {
    let block = decode::<Block>(&p.hex(0, "hexdata")?)
        .map_err(|e| RpcError::new(DESERIALIZATION_ERROR, format!("block decode failed: {e}")))?;
    Ok(match node.submit_block(&block) {
        Ok(BlockOutcome::NewTip) => Value::Null,
        Ok(BlockOutcome::Stored) => json!("inconclusive"),
        Ok(BlockOutcome::AlreadyHave) => json!("duplicate"),
        Err(ChainError::KnownInvalid(_)) => json!("duplicate-invalid"),
        Err(ChainError::Orphan { .. }) => json!("prev-blk-not-found"),
        Err(ChainError::InvalidAncestor(_)) => json!("bad-prevblk"),
        Err(ChainError::Invalid(e)) => json!(format!("rejected: {e}")),
        Err(e) => return Err(chain_err(&e)),
    })
}

fn generate(node: &Node, p: &Params<'_>) -> R {
    if node.network() != Network::Regtest {
        return Err(RpcError::new(
            MISC_ERROR,
            "generatetoaddress is only available on regtest",
        ));
    }
    let count = p.u32(0, "nblocks")?;
    if count > 10_000 {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "at most 10,000 blocks per call",
        ));
    }
    let addr = Address::parse_for(p.str(1, "address")?, node.network())
        .map_err(|e| RpcError::new(INVALID_ADDRESS_OR_KEY, format!("invalid address: {e}")))?;
    let max_tries = p.u64_or(2, "maxtries", 1_000_000)?;
    match node.generate(count, &addr.lock(), max_tries) {
        Ok(hashes) => Ok(json!(
            hashes.iter().map(ToString::to_string).collect::<Vec<_>>()
        )),
        Err(NodeError::Chain(e)) => Err(chain_err(&e)),
        Err(e) => Err(RpcError::new(MISC_ERROR, e.to_string())),
    }
}

fn validate_address(node: &Node, s: &str) -> Value {
    let network = node.network();
    match Address::parse_for(s, network) {
        Ok(a) => json!({
            "isvalid": true,
            "address": a.to_string(),
            "network": network.name(),
            "lock": lock_json(&a.lock(), network, next_rules(&node.state().chain)),
        }),
        Err(e) => json!({ "isvalid": false, "error": e.to_string() }),
    }
}
