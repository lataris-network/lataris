//! The user's (or the maker's) own `bitcoind` over JSON-RPC: the best single source (design §6).
//! It needs `txindex=1` to find any transaction by id.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::btc::fees::FeeRate;
use crate::btc::proof::{MerkleProof, merkle_branch};
use crate::btc::source::{BitcoinSource, ScriptUtxo, TxStatus};
use crate::btc::tx::{OutPoint, Tx, txid_from_hex, txid_to_hex};
use crate::chain::ChainTip;
use crate::error::{Result, SwapError};
use crate::http::{Http, JsonRpc};
use crate::net::BtcNetwork;

/// Most blocks scanned for a confirmed spend.
pub const MAX_SPEND_SCAN: u64 = 2_016;

/// Largest answer read from `bitcoind`: 16 MiB. The largest is a raw block (`getblock <hash> 0`):
/// a block weighs at most 4,000,000 weight units and each serialised byte weighs at least one, so
/// it is at most 4,000,000 bytes, 8,000,000 characters as hex, plus a JSON envelope of under 100
/// bytes. 16 MiB (16,777,216) is twice that with room to spare. A block read with verbosity 2
/// (every transaction decoded, witnesses as hex) can be several times larger, so blocks are read
/// raw and decoded here.
pub const BITCOIND_MAX_BODY: u64 = 16 << 20;

/// A `bitcoind` JSON-RPC endpoint.
pub struct BitcoindRpc {
    rpc: JsonRpc,
    network: BtcNetwork,
    /// The node was seen on `network` ([`Self::check_network`]).
    on_network: std::sync::OnceLock<()>,
}

impl BitcoindRpc {
    /// A client of `url` (for example `http://127.0.0.1:18443/wallet/maker`) with `user:password`.
    /// Nothing is read from it before the node shows it is on `network`.
    pub fn new(url: &str, auth: &str, network: BtcNetwork, http: Arc<dyn Http>) -> Self {
        Self {
            rpc: JsonRpc::new("bitcoind", url, auth, http).with_max_body(BITCOIND_MAX_BODY),
            network,
            on_network: std::sync::OnceLock::new(),
        }
    }

    /// Refuse a node on another chain than the swap's (`getblockchaininfo`, asked once): its
    /// tips, locks and spends say nothing about the swap's network. Every view of the chain
    /// starts with the tip, which asks this first.
    pub fn check_network(&self) -> Result<()> {
        if self.on_network.get().is_some() {
            return Ok(());
        }
        let chain = self.chain()?;
        if BtcNetwork::from_core_chain(&chain) != Some(self.network) {
            return Err(SwapError::Network(format!(
                "bitcoind is on {chain}, not {:?}",
                self.network
            )));
        }
        let _ = self.on_network.set(());
        Ok(())
    }

    fn err(&self, detail: &str) -> SwapError {
        SwapError::Source {
            source_name: self.rpc.name().to_string(),
            detail: detail.to_string(),
        }
    }

    fn call_raw(
        &self,
        method: &str,
        params: Value,
    ) -> Result<std::result::Result<Value, (i64, String)>> {
        self.rpc.call_raw(method, params)
    }

    /// Call `method` with `params`; the `result`, or the node's error.
    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.rpc.call(method, params)
    }

    /// The node's chain (`getblockchaininfo`'s `chain`): `main`, `test`, `signet`, `regtest`.
    pub fn chain(&self) -> Result<String> {
        self.call("getblockchaininfo", json!([]))?
            .get("chain")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| self.err("no chain in getblockchaininfo"))
    }

    fn str_field(&self, v: &Value, key: &str) -> Result<String> {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| self.err(&format!("no {key}")))
    }

    fn u64_field(&self, v: &Value, key: &str) -> Result<u64> {
        v.get(key)
            .and_then(Value::as_u64)
            .ok_or_else(|| self.err(&format!("no {key}")))
    }

    fn height_of(&self, block_hash: &str) -> Result<u64> {
        let h = self.call("getblockheader", json!([block_hash, true]))?;
        self.u64_field(&h, "height")
    }
}

/// Blocks back from the tip that a script's history is looked for in.
pub const HISTORY_WINDOW: u64 = 4_032;
/// How much younger than its own time a block may be, seconds.
const BLOCK_TIME_SLACK: u64 = 7_200;

/// The transactions of a serialized block.
fn block_txs(bytes: &[u8]) -> Result<Vec<Tx>> {
    let mut pos = 80usize;
    let n = crate::btc::tx::read_compact(bytes, &mut pos)?;
    let mut out = Vec::new();
    let mut rest = bytes
        .get(pos..)
        .ok_or_else(|| SwapError::Decode("block".into()))?;
    for _ in 0..n {
        let (tx, used) = Tx::deserialize_prefix(rest)?;
        out.push(tx);
        rest = rest
            .get(used..)
            .ok_or_else(|| SwapError::Decode("block".into()))?;
    }
    Ok(out)
}

/// Satoshis from a BTC amount as JSON gives it (`0.001`), with no floating point.
pub fn btc_to_sats(s: &str) -> Result<u64> {
    let plain = crate::btc::fees::plain_decimal(s)?;
    let s = plain.as_str();
    if s.starts_with('-') {
        return Err(SwapError::Decode(format!("amount {s}")));
    }
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if frac.len() > 8
        || int.is_empty()
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(SwapError::Decode(format!("amount {s}")));
    }
    let int: u64 = int
        .parse()
        .map_err(|_| SwapError::Decode(format!("amount {s}")))?;
    let mut f = frac.to_string();
    while f.len() < 8 {
        f.push('0');
    }
    let frac: u64 = f
        .parse()
        .map_err(|_| SwapError::Decode(format!("amount {s}")))?;
    int.checked_mul(100_000_000)
        .and_then(|v| v.checked_add(frac))
        .ok_or_else(|| SwapError::overflow("amount"))
}

impl BitcoinSource for BitcoindRpc {
    fn name(&self) -> &str {
        self.rpc.name()
    }

    fn tip(&self) -> Result<ChainTip> {
        self.check_network()?;
        let hash = self.call("getbestblockhash", json!([]))?;
        let hash = hash
            .as_str()
            .ok_or_else(|| self.err("bad best block hash"))?
            .to_string();
        let h = self.call("getblockheader", json!([hash, true]))?;
        Ok(ChainTip {
            height: self.u64_field(&h, "height")?,
            hash: txid_from_hex(&hash)?,
            time: self.u64_field(&h, "time")?,
            mtp: self.u64_field(&h, "mediantime")?,
        })
    }

    fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
        let v = self.call("getblockhash", json!([height]))?;
        txid_from_hex(v.as_str().ok_or_else(|| self.err("bad block hash"))?)
    }

    fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
        let v = self.call("getblockheader", json!([txid_to_hex(hash), false]))?;
        let mut out = [0u8; 80];
        hex::decode_to_slice(v.as_str().ok_or_else(|| self.err("bad header"))?, &mut out)
            .map_err(|_| self.err("bad header"))?;
        Ok(out)
    }

    fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
        match self.call_raw("getrawtransaction", json!([txid_to_hex(txid), false]))? {
            Ok(v) => {
                let bytes = hex::decode(v.as_str().ok_or_else(|| self.err("bad transaction"))?)
                    .map_err(|_| self.err("bad hex"))?;
                Ok(Some(Tx::deserialize(&bytes)?))
            }
            Err((-5, _)) => Ok(None),
            Err((code, msg)) => Err(self.err(&format!("getrawtransaction: {code} {msg}"))),
        }
    }

    fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<TxStatus>> {
        match self.call_raw("getrawtransaction", json!([txid_to_hex(txid), true]))? {
            Ok(v) => match v.get("blockhash").and_then(Value::as_str) {
                Some(bh) => Ok(Some(TxStatus {
                    confirmed: true,
                    block_height: Some(self.height_of(bh)?),
                    block_hash: Some(txid_from_hex(bh)?),
                })),
                None => Ok(Some(TxStatus {
                    confirmed: false,
                    block_height: None,
                    block_hash: None,
                })),
            },
            Err((-5, _)) => Ok(None),
            Err((code, msg)) => Err(self.err(&format!("getrawtransaction: {code} {msg}"))),
        }
    }

    fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<MerkleProof>> {
        let Some(status) = self.tx_status(txid)? else {
            return Ok(None);
        };
        let (Some(height), Some(hash)) = (status.block_height, status.block_hash) else {
            return Ok(None);
        };
        let block = self.call("getblock", json!([txid_to_hex(&hash), 1]))?;
        let txids: Vec<[u8; 32]> = block
            .get("tx")
            .and_then(Value::as_array)
            .ok_or_else(|| self.err("no tx list"))?
            .iter()
            .map(|t| txid_from_hex(t.as_str().unwrap_or_default()))
            .collect::<Result<_>>()?;
        let Some(pos) = txids.iter().position(|t| t == txid) else {
            return Ok(None);
        };
        Ok(merkle_branch(&txids, pos).map(|merkle| MerkleProof {
            block_height: height,
            pos: u32::try_from(pos).unwrap_or(u32::MAX),
            merkle,
        }))
    }

    fn script_utxos(&self, script_pubkey: &[u8]) -> Result<Vec<ScriptUtxo>> {
        let desc = format!("raw({})", hex::encode(script_pubkey));
        let v = self.call("scantxoutset", json!(["start", [desc]]))?;
        let list = v
            .get("unspents")
            .and_then(Value::as_array)
            .ok_or_else(|| self.err("no unspents"))?;
        list.iter()
            .map(|u| {
                let amount = u
                    .get("amount")
                    .map(ToString::to_string)
                    .ok_or_else(|| self.err("no amount"))?;
                Ok(ScriptUtxo {
                    outpoint: OutPoint {
                        txid: txid_from_hex(&self.str_field(u, "txid")?)?,
                        vout: u32::try_from(self.u64_field(u, "vout")?)
                            .map_err(|_| self.err("vout"))?,
                    },
                    value: btc_to_sats(&amount)?,
                    height: u.get("height").and_then(Value::as_u64),
                })
            })
            .collect()
    }

    fn script_history(&self, script_pubkey: &[u8]) -> Result<Vec<[u8; 32]>> {
        // Blocks through the compact block filters (`-blockfilterindex=1`), over the last
        // HISTORY_WINDOW blocks (a swap lives hours), then the mempool.
        let tip = self.tip()?.height;
        let from = tip.saturating_sub(HISTORY_WINDOW);
        let desc = format!("raw({})", hex::encode(script_pubkey));
        let scan = self.call("scanblocks", json!(["start", [desc], from]))?;
        let mut out: Vec<[u8; 32]> = Vec::new();
        let mut paying: Vec<OutPoint> = Vec::new();
        let consider = |tx: &Tx, out: &mut Vec<[u8; 32]>, paying: &mut Vec<OutPoint>| {
            let txid = tx.txid();
            let mut hit = tx.inputs.iter().any(|i| paying.contains(&i.prevout));
            for (vout, o) in tx.outputs.iter().enumerate() {
                if o.script_pubkey == script_pubkey {
                    hit = true;
                    paying.push(OutPoint {
                        txid,
                        vout: u32::try_from(vout).unwrap_or(u32::MAX),
                    });
                }
            }
            if hit && !out.contains(&txid) {
                out.push(txid);
            }
        };
        for hash in scan
            .get("relevant_blocks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let raw = self.call("getblock", json!([hash, 0]))?;
            let bytes =
                hex::decode(raw.as_str().unwrap_or_default()).map_err(|_| self.err("bad block"))?;
            for tx in block_txs(&bytes)? {
                consider(&tx, &mut out, &mut paying);
            }
        }
        let pool = self.call("getrawmempool", json!([]))?;
        for id in pool.as_array().into_iter().flatten() {
            let Some(id) = id.as_str() else { continue };
            if let Some(tx) = self.tx(&txid_from_hex(id)?)? {
                consider(&tx, &mut out, &mut paying);
            }
        }
        Ok(out)
    }

    fn history_since(&self, time: u64) -> Result<bool> {
        let from = self.tip()?.height.saturating_sub(HISTORY_WINDOW);
        if from == 0 {
            return Ok(true);
        }
        let first = self.call(
            "getblockheader",
            json!([txid_to_hex(&self.block_hash(from)?), true]),
        )?;
        // A block may be younger than its own time says.
        Ok(self
            .u64_field(&first, "time")?
            .saturating_add(BLOCK_TIME_SLACK)
            < time)
    }

    fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
        let op = json!([[{"txid": outpoint.txid_hex(), "vout": outpoint.vout}]]);
        if let Ok(v) = self.call("gettxspendingprevout", op)
            && let Some(s) = v
                .get(0)
                .and_then(|e| e.get("spendingtxid"))
                .and_then(Value::as_str)
        {
            return Ok(Some(txid_from_hex(s)?));
        }
        // Unspent: nothing to find.
        if !self
            .call(
                "gettxout",
                json!([outpoint.txid_hex(), outpoint.vout, true]),
            )?
            .is_null()
        {
            return Ok(None);
        }
        // Spent in a block: scan forward from the output's block.
        let Some(status) = self.tx_status(&outpoint.txid)? else {
            return Ok(None);
        };
        let Some(from) = status.block_height else {
            return Ok(None);
        };
        let tip = self.tip()?.height;
        let to = tip.min(from.saturating_add(MAX_SPEND_SCAN));
        for h in from..=to {
            let hash = txid_to_hex(&self.block_hash(h)?);
            // Raw (verbosity 0) and decoded here: [`BITCOIND_MAX_BODY`] holds any block that way.
            let raw = self.call("getblock", json!([hash, 0]))?;
            let bytes = hex::decode(raw.as_str().ok_or_else(|| self.err("bad block"))?)
                .map_err(|_| self.err("bad block"))?;
            if let Some(tx) = block_txs(&bytes)?
                .into_iter()
                .find(|tx| tx.inputs.iter().any(|i| i.prevout == *outpoint))
            {
                return Ok(Some(tx.txid()));
            }
        }
        Ok(None)
    }

    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        match self.call_raw("sendrawtransaction", json!([hex::encode(tx.serialize())]))? {
            Ok(_) => Ok(tx.txid()),
            Err((_, msg))
                if msg.contains("already in block chain")
                    || msg.contains("txn-already-known")
                    || msg.contains("txn-already-in-mempool") =>
            {
                Ok(tx.txid())
            }
            Err((code, msg)) => Err(self.err(&format!("sendrawtransaction: {code} {msg}"))),
        }
    }

    fn fee_estimate(&self, target_blocks: u16) -> Result<FeeRate> {
        let v = self.call("estimatesmartfee", json!([target_blocks.max(1)]))?;
        let rate = v
            .get("feerate")
            .map(ToString::to_string)
            .ok_or_else(|| self.err("no fee estimate"))?;
        crate::btc::fees::parse_btc_per_kvb(&rate)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::btc::tx::txid_to_hex;
    use crate::testutil::CannedHttp;

    const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000abc";

    fn rpc() -> (Arc<CannedHttp>, BitcoindRpc) {
        let http = Arc::new(CannedHttp::default());
        (
            http.clone(),
            BitcoindRpc::new("http://127.0.0.1:18443", "u:p", BtcNetwork::Regtest, http),
        )
    }

    #[test]
    fn tip_and_chain() {
        let (http, r) = rpc();
        http.on_rpc(
            "getblockchaininfo",
            r#"{"chain":"regtest","blocks":150}"#,
            None,
        );
        http.on_rpc("getbestblockhash", &format!("\"{HASH}\""), None);
        http.on_rpc(
            "getblockheader",
            r#"{"hash":"0000000000000000000000000000000000000000000000000000000000000abc","height":150,"time":1800000300,"mediantime":1800000000}"#,
            None,
        );
        let t = r.tip().unwrap();
        assert_eq!(
            (t.height, t.time, t.mtp),
            (150, 1_800_000_300, 1_800_000_000)
        );
        assert_eq!(txid_to_hex(&t.hash), HASH);
        assert_eq!(r.chain().unwrap(), "regtest");
    }

    #[test]
    fn a_node_on_another_network_is_refused() {
        let (http, r) = rpc();
        http.on_rpc("getbestblockhash", &format!("\"{HASH}\""), None);
        http.on_rpc(
            "getblockheader",
            r#"{"hash":"0000000000000000000000000000000000000000000000000000000000000abc","height":150,"time":1800000300,"mediantime":1800000000}"#,
            None,
        );
        http.on_rpc(
            "getblockchaininfo",
            r#"{"chain":"main","blocks":150}"#,
            None,
        );
        assert!(
            matches!(r.tip(), Err(SwapError::Network(_))),
            "a regtest swap reading a main node"
        );
        http.on_rpc(
            "getblockchaininfo",
            r#"{"chain":"regtest","blocks":150}"#,
            None,
        );
        assert_eq!(r.tip().unwrap().height, 150);
    }

    /// Only the newest blocks are read: "never paid" holds for what is younger than the oldest of them.
    #[test]
    fn the_history_goes_back_to_the_oldest_block_read() {
        const T: u64 = 1_800_000_300;
        let (http, r) = rpc();
        http.on_rpc("getbestblockhash", &format!("\"{HASH}\""), None);
        http.on_rpc("getblockhash", &format!("\"{HASH}\""), None);
        let at = |height: u64| {
            http.on_rpc(
                "getblockchaininfo",
                &format!(r#"{{"chain":"regtest","blocks":{height}}}"#),
                None,
            );
            http.on_rpc(
                "getblockheader",
                &format!(
                    r#"{{"hash":"{HASH}","height":{height},"time":{T},"mediantime":1800000000}}"#
                ),
                None,
            );
        };
        at(HISTORY_WINDOW);
        assert!(r.history_since(0).unwrap(), "the whole chain is read");
        at(HISTORY_WINDOW + 1);
        assert!(r.history_since(T + BLOCK_TIME_SLACK + 1).unwrap());
        assert!(!r.history_since(T + BLOCK_TIME_SLACK).unwrap());
        assert!(!r.history_since(T).unwrap());
    }

    #[test]
    fn unknown_tx_is_none_and_errors_are_errors() {
        let (http, r) = rpc();
        http.on_rpc(
            "getrawtransaction",
            "null",
            Some((-5, "No such mempool or blockchain transaction")),
        );
        assert_eq!(r.tx(&[1; 32]).unwrap(), None);
        http.on_rpc(
            "getbestblockhash",
            "null",
            Some((-28, "Loading block index")),
        );
        assert!(r.tip().is_err());
    }

    #[test]
    fn amounts_and_fees_without_floats() {
        assert_eq!(btc_to_sats("0.001").unwrap(), 100_000);
        assert_eq!(btc_to_sats("50").unwrap(), 5_000_000_000);
        assert_eq!(btc_to_sats("0.00000001").unwrap(), 1);
        assert_eq!(btc_to_sats("1e-8").unwrap(), 1, "JSON prints a satoshi so");
        assert!(btc_to_sats("0.000000001").is_err(), "below a satoshi");
        assert!(btc_to_sats("-1").is_err());
        let (http, r) = rpc();
        http.on_rpc(
            "estimatesmartfee",
            r#"{"feerate":0.00012,"blocks":2}"#,
            None,
        );
        assert_eq!(r.fee_estimate(2).unwrap(), FeeRate(12_000));
        http.on_rpc(
            "estimatesmartfee",
            r#"{"errors":["Insufficient data or no feerate found"],"blocks":0}"#,
            None,
        );
        assert!(r.fee_estimate(2).is_err());
    }

    #[test]
    fn scantxoutset_utxos() {
        let (http, r) = rpc();
        http.on_rpc(
            "scantxoutset",
            &format!(r#"{{"success":true,"unspents":[{{"txid":"{HASH}","vout":2,"amount":0.0005,"height":120}}]}}"#),
            None,
        );
        let u = r
            .script_utxos(&[
                0x00, 0x14, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
            ])
            .unwrap();
        assert_eq!(u.len(), 1);
        assert_eq!(
            (u[0].value, u[0].height, u[0].outpoint.vout),
            (50_000, Some(120), 2)
        );
    }

    #[test]
    fn broadcast_of_a_known_tx_is_not_an_error() {
        let (http, r) = rpc();
        let tx = Tx {
            version: 2,
            inputs: vec![],
            outputs: vec![],
            lock_time: 0,
        };
        http.on_rpc(
            "sendrawtransaction",
            "null",
            Some((-27, "Transaction already in block chain")),
        );
        assert_eq!(r.broadcast(&tx).unwrap(), tx.txid());
        http.on_rpc("sendrawtransaction", "null", Some((-26, "non-final")));
        assert!(r.broadcast(&tx).is_err());
    }

    #[test]
    fn a_spend_in_a_block_larger_than_any_other_answer_is_found() {
        use crate::btc::tx::{TxIn, TxOut, write_compact};
        let (http, r) = rpc();
        http.on_rpc(
            "getblockchaininfo",
            r#"{"chain":"regtest","blocks":150}"#,
            None,
        );
        let lock = OutPoint {
            txid: [7; 32],
            vout: 0,
        };
        let spend = |prevout: OutPoint, witness: Vec<Vec<u8>>| Tx {
            version: 2,
            inputs: vec![TxIn {
                prevout,
                script_sig: vec![],
                sequence: 0xFFFF_FFFD,
                witness,
            }],
            outputs: vec![TxOut {
                value: 1_000,
                script_pubkey: [vec![0x00, 0x14], vec![3; 20]].concat(),
            }],
            lock_time: 0,
        };
        // A claim carrying a large witness, as blocks near the weight limit do. The block is over
        // 4 MiB raw (more than any real block's 4,000,000 bytes), so its hex is over the 8 MiB that
        // bounds every other answer: the client reads any block raw, with room to spare.
        let other = spend(
            OutPoint {
                txid: [8; 32],
                vout: 1,
            },
            vec![vec![1; 72]],
        );
        let claim = spend(
            lock,
            vec![vec![1; 72], vec![0xAB; 2_150_000], vec![0xCD; 2_150_000]],
        );
        let mut block = vec![0u8; 80];
        write_compact(&mut block, 2);
        block.extend(other.serialize());
        block.extend(claim.serialize());
        let block_hex = hex::encode(&block);
        assert!(block_hex.len() as u64 > crate::http::MAX_BODY);
        http.on_rpc("gettxspendingprevout", r#"[{"txid":"07","vout":0}]"#, None);
        http.on_rpc("gettxout", "null", None);
        http.on_rpc(
            "getrawtransaction",
            &format!(r#"{{"blockhash":"{HASH}"}}"#),
            None,
        );
        http.on_rpc("getbestblockhash", &format!("\"{HASH}\""), None);
        http.on_rpc(
            "getblockheader",
            r#"{"hash":"0000000000000000000000000000000000000000000000000000000000000abc","height":150,"time":1800000300,"mediantime":1800000000}"#,
            None,
        );
        http.on_rpc("getblockhash", &format!("\"{HASH}\""), None);
        http.on_rpc("getblock", &format!("\"{block_hex}\""), None);
        assert_eq!(r.outspend(&lock).unwrap(), Some(claim.txid()));
    }
}
