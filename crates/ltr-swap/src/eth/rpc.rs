//! Ethereum JSON-RPC: the calls the swap needs, from one operator ([`EthRpc`]) behind the
//! [`EthSource`] trait. Several sources are read as one by [`crate::eth::quorum::EthQuorum`].
//!
//! Quantities are `0x`-hex without leading zeros; data is `0x`-hex. A reverted `eth_call` or
//! `eth_estimateGas` is an answer (`Ok(Err(reason))`), not a source failure.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::error::{Result, SwapError};
use crate::eth::keys::to_checksum;
use crate::eth::{Address, Log, keccak256};
use crate::http::{Http, Request};

/// Which block a read is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockTag {
    /// The tip.
    Latest,
    /// The latest finalized block (main network decisions).
    Finalized,
    /// A height.
    Number(u64),
}

impl BlockTag {
    fn json(self) -> Value {
        match self {
            Self::Latest => json!("latest"),
            Self::Finalized => json!("finalized"),
            Self::Number(n) => json!(quantity(u128::from(n))),
        }
    }
}

/// A block header, as far as a swap needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// Height.
    pub number: u64,
    /// Hash.
    pub hash: [u8; 32],
    /// Timestamp (the chain's time, design §3.3).
    pub timestamp: u64,
    /// EIP-1559 base fee per gas.
    pub base_fee: u128,
}

/// A transaction's receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// The transaction.
    pub tx_hash: [u8; 32],
    /// It did not revert.
    pub success: bool,
    /// Its block.
    pub block_number: u64,
    /// Its block's hash.
    pub block_hash: [u8; 32],
    /// Gas it used.
    pub gas_used: u64,
    /// Its logs.
    pub logs: Vec<Log>,
}

/// An `eth_getLogs` filter on one contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFilter {
    /// The contract.
    pub address: Address,
    /// Topics by position (`None`: any).
    pub topics: Vec<Option<[u8; 32]>>,
    /// First block.
    pub from_block: u64,
    /// Last block.
    pub to_block: BlockTag,
}

/// A call or a gas estimate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRequest {
    /// The sender (`None`: any).
    pub from: Option<Address>,
    /// The contract.
    pub to: Address,
    /// Wei sent.
    pub value: u128,
    /// Calldata.
    pub data: Vec<u8>,
}

impl CallRequest {
    fn json(&self) -> Value {
        let mut o = serde_json::Map::new();
        if let Some(f) = &self.from {
            o.insert("from".into(), json!(to_checksum(f)));
        }
        o.insert("to".into(), json!(to_checksum(&self.to)));
        if self.value != 0 {
            o.insert("value".into(), json!(quantity(self.value)));
        }
        o.insert(
            "data".into(),
            json!(format!("0x{}", hex::encode(&self.data))),
        );
        Value::Object(o)
    }
}

/// One source of Ethereum chain data.
pub trait EthSource: Send + Sync {
    /// A name for messages.
    fn name(&self) -> &str;
    /// Who runs it: the same after a restart, wherever it stands in the settings.
    fn operator(&self) -> &str {
        self.name()
    }
    /// A round of a maker starts ([`crate::eth::patience`]): whether the source is asked again after it
    /// was not for a while.
    fn new_round(&self) -> bool {
        false
    }
    /// Whether it is not asked for the rest of this round.
    fn cut_off(&self) -> bool {
        false
    }
    /// `eth_chainId`.
    fn chain_id(&self) -> Result<u64>;
    /// `eth_getBlockByNumber` (`None`: no such block).
    fn block(&self, tag: BlockTag) -> Result<Option<Block>>;
    /// `eth_getCode` at the tip.
    fn code(&self, address: &Address) -> Result<Vec<u8>>;
    /// `eth_getLogs`.
    fn logs(&self, filter: &LogFilter) -> Result<Vec<Log>>;
    /// `eth_call`: the return data, or the revert reason.
    fn call(
        &self,
        req: &CallRequest,
        tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>>;
    /// `eth_estimateGas`: the gas, or the revert reason.
    fn estimate_gas(&self, req: &CallRequest) -> Result<std::result::Result<u64, String>>;
    /// `eth_getTransactionCount` at `pending` (or `latest`).
    fn nonce(&self, address: &Address, pending: bool) -> Result<u64>;
    /// `eth_getBalance` at the tip, wei.
    fn balance(&self, address: &Address) -> Result<u128>;
    /// `eth_getTransactionReceipt` (`None`: not mined, or unknown).
    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>>;
    /// `eth_sendRawTransaction`; one the source already has is not an error. [`SwapError::Refused`]
    /// if the source answered that it does not take it, another error if it did not answer.
    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]>;
    /// `eth_maxPriorityFeePerGas`.
    fn priority_fee(&self) -> Result<u128>;
}

/// `0x`-hex of a quantity.
pub fn quantity(v: u128) -> String {
    format!("{v:#x}")
}

/// Whether a node says by this error that it has the transaction already (each kind in its own words).
fn has_it(message: &str) -> bool {
    let words = message.to_ascii_lowercase().replace([' ', '_'], "");
    ["alreadyknown", "knowntransaction", "alreadyimported"]
        .iter()
        .any(|w| words.contains(w))
}

/// One JSON-RPC operator over HTTPS (plain HTTP only to loopback, as [`Http`] allows).
pub struct EthRpc {
    name: String,
    /// The host of `url`.
    operator: String,
    url: String,
    http: Arc<dyn Http>,
    next_id: AtomicU64,
}

impl EthRpc {
    /// `name` for messages; `url` may carry the operator's key in its path.
    pub fn new(name: &str, url: &str, http: Arc<dyn Http>) -> Self {
        Self {
            name: name.to_string(),
            operator: crate::net::server_of(url),
            url: url.to_string(),
            http,
            next_id: AtomicU64::new(1),
        }
    }

    fn err(&self, detail: &str) -> SwapError {
        SwapError::Source {
            source_name: self.name.clone(),
            detail: detail.to_string(),
        }
    }

    /// Call `method`: the `result`, or the node's error as `(code, message)`.
    fn call_raw(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<std::result::Result<Value, (i64, String)>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let body = serde_json::to_vec(&body).map_err(|e| self.err(&e.to_string()))?;
        let resp = self
            .http
            .send(&Request::post(&self.url, &body, "application/json"))
            .map_err(|e| e.told(|why| self.err(why)))?;
        let v: Value = serde_json::from_slice(&resp.body)
            .map_err(|_| self.err(&format!("{method}: status {} and no JSON", resp.status)))?;
        match v.get("error") {
            Some(e) if !e.is_null() => Ok(Err((
                e.get("code").and_then(Value::as_i64).unwrap_or(0),
                e.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ))),
            _ => Ok(Ok(v.get("result").cloned().unwrap_or(Value::Null))),
        }
    }

    fn call_ok(&self, method: &str, params: &Value) -> Result<Value> {
        self.call_raw(method, params)?
            .map_err(|(code, msg)| self.err(&format!("{method}: {code} {msg}")))
    }

    fn q(&self, v: &Value, what: &str) -> Result<u128> {
        parse_quantity(v).ok_or_else(|| self.err(&format!("{what}: not a quantity")))
    }

    fn q64(&self, v: &Value, what: &str) -> Result<u64> {
        u64::try_from(self.q(v, what)?).map_err(|_| self.err(&format!("{what}: too large")))
    }

    fn h32(&self, v: &Value, what: &str) -> Result<[u8; 32]> {
        parse_data(v)
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
            .ok_or_else(|| self.err(&format!("{what}: not 32 bytes")))
    }

    fn log(&self, v: &Value) -> Result<Log> {
        let f = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
        let address = parse_data(&f("address"))
            .and_then(|b| Address::try_from(b.as_slice()).ok())
            .ok_or_else(|| self.err("log address"))?;
        let topics = f("topics")
            .as_array()
            .ok_or_else(|| self.err("log topics"))?
            .iter()
            .map(|t| self.h32(t, "topic"))
            .collect::<Result<Vec<_>>>()?;
        Ok(Log {
            address,
            topics,
            data: parse_data(&f("data")).ok_or_else(|| self.err("log data"))?,
            block_number: self.q64(&f("blockNumber"), "log block")?,
            block_hash: self.h32(&f("blockHash"), "log block hash")?,
            tx_hash: self.h32(&f("transactionHash"), "log transaction")?,
            log_index: self.q64(&f("logIndex"), "log index")?,
        })
    }
}

/// A quantity (`0x…`, at most 128 bits).
fn parse_quantity(v: &Value) -> Option<u128> {
    let s = v.as_str()?.strip_prefix("0x")?;
    if s.is_empty() || s.len() > 32 {
        return None;
    }
    u128::from_str_radix(s, 16).ok()
}

/// Data (`0x…`, even length).
fn parse_data(v: &Value) -> Option<Vec<u8>> {
    hex::decode(v.as_str()?.strip_prefix("0x")?).ok()
}

/// Whether a JSON-RPC error is a revert (geth code 3, or a message saying so).
fn is_revert(code: i64, msg: &str) -> bool {
    code == 3 || msg.contains("revert")
}

impl EthSource for EthRpc {
    fn name(&self) -> &str {
        &self.name
    }

    fn operator(&self) -> &str {
        &self.operator
    }

    fn chain_id(&self) -> Result<u64> {
        let v = self.call_ok("eth_chainId", &json!([]))?;
        self.q64(&v, "chain id")
    }

    fn block(&self, tag: BlockTag) -> Result<Option<Block>> {
        let v = self.call_ok("eth_getBlockByNumber", &json!([tag.json(), false]))?;
        if v.is_null() {
            return Ok(None);
        }
        let f = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
        Ok(Some(Block {
            number: self.q64(&f("number"), "block number")?,
            hash: self.h32(&f("hash"), "block hash")?,
            timestamp: self.q64(&f("timestamp"), "timestamp")?,
            base_fee: parse_quantity(&f("baseFeePerGas")).unwrap_or(0),
        }))
    }

    fn code(&self, address: &Address) -> Result<Vec<u8>> {
        let v = self.call_ok("eth_getCode", &json!([to_checksum(address), "latest"]))?;
        parse_data(&v).ok_or_else(|| self.err("code"))
    }

    fn logs(&self, f: &LogFilter) -> Result<Vec<Log>> {
        let topics: Vec<Value> = f
            .topics
            .iter()
            .map(|t| t.map_or(Value::Null, |t| json!(format!("0x{}", hex::encode(t)))))
            .collect();
        let filter = json!({
            "address": format!("0x{}", hex::encode(f.address)),
            "topics": topics,
            "fromBlock": quantity(u128::from(f.from_block)),
            "toBlock": f.to_block.json(),
        });
        let v = self.call_ok("eth_getLogs", &json!([filter]))?;
        v.as_array()
            .ok_or_else(|| self.err("logs"))?
            .iter()
            // A log marked removed belongs to a block that is no longer canonical.
            .filter(|l| l.get("removed").and_then(Value::as_bool) != Some(true))
            .map(|l| self.log(l))
            .collect()
    }

    fn call(
        &self,
        req: &CallRequest,
        tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>> {
        match self.call_raw("eth_call", &json!([req.json(), tag.json()]))? {
            Ok(v) => Ok(Ok(parse_data(&v).ok_or_else(|| self.err("call result"))?)),
            Err((code, msg)) if is_revert(code, &msg) => Ok(Err(msg)),
            Err((code, msg)) => Err(self.err(&format!("eth_call: {code} {msg}"))),
        }
    }

    fn estimate_gas(&self, req: &CallRequest) -> Result<std::result::Result<u64, String>> {
        match self.call_raw("eth_estimateGas", &json!([req.json()]))? {
            Ok(v) => Ok(Ok(self.q64(&v, "gas")?)),
            Err((code, msg)) if is_revert(code, &msg) => Ok(Err(msg)),
            Err((code, msg)) => Err(self.err(&format!("eth_estimateGas: {code} {msg}"))),
        }
    }

    fn nonce(&self, address: &Address, pending: bool) -> Result<u64> {
        let tag = if pending { "pending" } else { "latest" };
        let v = self.call_ok(
            "eth_getTransactionCount",
            &json!([to_checksum(address), tag]),
        )?;
        self.q64(&v, "nonce")
    }

    fn balance(&self, address: &Address) -> Result<u128> {
        let v = self.call_ok("eth_getBalance", &json!([to_checksum(address), "latest"]))?;
        self.q(&v, "balance")
    }

    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>> {
        let v = self.call_ok(
            "eth_getTransactionReceipt",
            &json!([format!("0x{}", hex::encode(hash))]),
        )?;
        if v.is_null() {
            return Ok(None);
        }
        let f = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
        // A receipt of a pending transaction (some nodes) has no block yet.
        if f("blockNumber").is_null() {
            return Ok(None);
        }
        let logs = f("logs")
            .as_array()
            .map(|a| a.iter().map(|l| self.log(l)).collect::<Result<Vec<_>>>())
            .transpose()?
            .unwrap_or_default();
        Ok(Some(Receipt {
            tx_hash: self.h32(&f("transactionHash"), "receipt hash")?,
            success: self.q(&f("status"), "status")? == 1,
            block_number: self.q64(&f("blockNumber"), "receipt block")?,
            block_hash: self.h32(&f("blockHash"), "receipt block hash")?,
            gas_used: self.q64(&f("gasUsed"), "gas used")?,
            logs,
        }))
    }

    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        let hash = keccak256(raw);
        match self.call_raw(
            "eth_sendRawTransaction",
            &json!([format!("0x{}", hex::encode(raw))]),
        )? {
            Ok(_) => Ok(hash),
            Err((_, msg)) if has_it(&msg) => Ok(hash),
            // It answered: the transaction is not in its mempool.
            Err((code, msg)) => Err(SwapError::Refused(format!(
                "{}: eth_sendRawTransaction: {code} {msg}",
                self.name
            ))),
        }
    }

    fn priority_fee(&self) -> Result<u128> {
        let v = self.call_ok("eth_maxPriorityFeePerGas", &json!([]))?;
        self.q(&v, "priority fee")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::testutil::CannedHttp;

    fn rpc(http: &Arc<CannedHttp>) -> EthRpc {
        EthRpc::new("node", "https://eth.example/rpc", http.clone())
    }

    #[test]
    fn rpc_parses_quantities_blocks_and_receipts() {
        let http = Arc::new(CannedHttp::default());
        http.on_rpc("eth_chainId", r#""0x7a69""#, None);
        http.on_rpc(
            "eth_getBlockByNumber",
            r#"{"number":"0x1b4","hash":"0x0101010101010101010101010101010101010101010101010101010101010101","parentHash":"0x0202020202020202020202020202020202020202020202020202020202020202","timestamp":"0x6b49d200","baseFeePerGas":"0x3b9aca00","transactions":[]}"#,
            None,
        );
        http.on_rpc(
            "eth_getTransactionReceipt",
            r#"{"transactionHash":"0x0303030303030303030303030303030303030303030303030303030303030303","status":"0x1","blockNumber":"0x1b4","blockHash":"0x0101010101010101010101010101010101010101010101010101010101010101","gasUsed":"0x5208","logs":[{"address":"0xcccccccccccccccccccccccccccccccccccccccc","topics":["0x38d6042dbdae8e73a7f6afbabd3fbe0873f9f5ed3cd71294591c3908c2e65fee","0x0404040404040404040404040404040404040404040404040404040404040404"],"data":"0x0909090909090909090909090909090909090909090909090909090909090909","blockNumber":"0x1b4","blockHash":"0x0101010101010101010101010101010101010101010101010101010101010101","transactionHash":"0x0303030303030303030303030303030303030303030303030303030303030303","logIndex":"0x0","removed":false}]}"#,
            None,
        );
        let r = rpc(&http);
        assert_eq!(r.chain_id().unwrap(), 31_337);
        let b = r.block(BlockTag::Latest).unwrap().unwrap();
        assert_eq!(
            (b.number, b.hash, b.timestamp, b.base_fee),
            (436, [1; 32], 1_800_000_000, 1_000_000_000)
        );
        let rc = r.receipt(&[3; 32]).unwrap().unwrap();
        assert!(rc.success);
        assert_eq!(
            (rc.block_number, rc.block_hash, rc.gas_used),
            (436, [1; 32], 21_000)
        );
        assert_eq!(rc.logs.len(), 1);
        assert_eq!(rc.logs[0].address, [0xcc; 20]);
        assert_eq!(rc.logs[0].data, vec![9; 32]);
    }

    #[test]
    fn rpc_unknown_things_are_none() {
        let http = Arc::new(CannedHttp::default());
        http.on_rpc("eth_getTransactionReceipt", "null", None);
        http.on_rpc("eth_getBlockByNumber", "null", None);
        let r = rpc(&http);
        assert_eq!(r.receipt(&[3; 32]).unwrap(), None);
        assert_eq!(r.block(BlockTag::Number(9)).unwrap(), None);
    }

    #[test]
    fn rpc_reverts_are_answers_not_failures() {
        let http = Arc::new(CannedHttp::default());
        http.on_rpc("eth_call", "", Some((3, "execution reverted")));
        http.on_rpc(
            "eth_estimateGas",
            "",
            Some((-32000, "execution reverted: NotLocked")),
        );
        let r = rpc(&http);
        let req = CallRequest {
            from: None,
            to: [0xcc; 20],
            value: 0,
            data: vec![1, 2, 3, 4],
        };
        assert!(
            matches!(r.call(&req, BlockTag::Latest).unwrap(), Err(m) if m.contains("reverted"))
        );
        assert!(r.estimate_gas(&req).unwrap().is_err());
        http.on_rpc(
            "eth_call",
            r#""0x0000000000000000000000000000000000000000000000000000000000000001""#,
            None,
        );
        assert_eq!(r.call(&req, BlockTag::Latest).unwrap().unwrap().len(), 32);
        http.on_rpc("eth_estimateGas", r#""0xc350""#, None);
        assert_eq!(r.estimate_gas(&req).unwrap().unwrap(), 50_000);
    }

    #[test]
    fn rpc_other_errors_fail_the_source() {
        let http = Arc::new(CannedHttp::default());
        http.on_rpc("eth_chainId", "", Some((-32601, "method not found")));
        http.on_rpc("eth_getBalance", r#""0xzz""#, None);
        let r = rpc(&http);
        assert!(matches!(r.chain_id(), Err(SwapError::Source { .. })));
        assert!(r.balance(&[1; 20]).is_err(), "bad hex");
    }

    #[test]
    fn send_raw_known_transaction_is_success() {
        let http = Arc::new(CannedHttp::default());
        http.on_rpc(
            "eth_sendRawTransaction",
            "",
            Some((-32000, "already known")),
        );
        let r = rpc(&http);
        let raw = vec![2, 0xc0];
        assert_eq!(r.send_raw(&raw).unwrap(), keccak256(&raw));
        for known in [
            "AlreadyKnown",
            "Known transaction",
            "ALREADY_EXISTS: already known",
        ] {
            http.on_rpc("eth_sendRawTransaction", "", Some((-32000, known)));
            assert!(r.send_raw(&raw).is_ok(), "{known}");
        }
        http.on_rpc(
            "eth_sendRawTransaction",
            "",
            Some((-32000, "nonce too low")),
        );
        assert!(matches!(r.send_raw(&raw), Err(SwapError::Refused(_))));
    }

    #[test]
    fn logs_filter_is_sent_as_json() {
        let http = Arc::new(CannedHttp::default());
        http.on_rpc("eth_getLogs", "[]", None);
        let r = rpc(&http);
        let f = LogFilter {
            address: [0xcc; 20],
            topics: vec![Some([1; 32]), None, Some([2; 32])],
            from_block: 5,
            to_block: BlockTag::Latest,
        };
        assert_eq!(r.logs(&f).unwrap().len(), 0);
        let posted = http.posted.lock().unwrap();
        let body: Value = serde_json::from_slice(&posted.last().unwrap().1).unwrap();
        assert_eq!(body["jsonrpc"], "2.0");
        let p = &body["params"][0];
        assert_eq!(p["fromBlock"], "0x5");
        assert_eq!(p["toBlock"], "latest");
        assert_eq!(p["address"], "0xcccccccccccccccccccccccccccccccccccccccc");
        assert!(p["topics"][1].is_null());
    }
}
