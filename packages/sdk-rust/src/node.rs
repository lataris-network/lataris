//! A typed client for `latarisd`'s JSON-RPC API (docs/RPC.md): the calls
//! `packages/sdk/src/node-rpc.ts` and `packages/sdk-python/lataris_sdk/clients.py` wrap. Any other
//! method is reachable through [`NodeClient::call`]. Parameters are positional.

use std::path::Path;
use std::str::FromStr;

use ltr_primitives::{ActiveVersions, Network};
use serde_json::{Value, json};

use crate::address::parse_address_with;
use crate::error::{Error, RpcError};
use crate::json::{
    JsonObject, boolean, check_hash, check_hex, hash, int, obj, opt_int, string, units,
};
use crate::rpc::{JsonRpcClient, node_rpc};

/// `getblockchaininfo`, the fields every caller needs; the rest are in `raw`.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockchainInfo {
    /// The node's network.
    pub chain: Network,
    /// Height of the active chain's tip.
    pub blocks: u64,
    /// Height of the best header known.
    pub headers: u64,
    /// The tip's hash.
    pub best_block_hash: String,
    /// Unix seconds: the tip's time.
    pub time: u64,
    /// Unix seconds: the tip's median time past.
    pub median_time: u64,
    /// True when old blocks are deleted.
    pub pruned: bool,
    /// The lowest height whose block is stored, when pruned.
    pub prune_height: Option<u64>,
    /// The whole answer.
    pub raw: JsonObject,
}

/// `getmempoolinfo`.
#[derive(Clone, Debug, PartialEq)]
pub struct MempoolInfo {
    /// Transactions.
    pub size: u64,
    /// Total virtual size.
    pub bytes: u64,
    /// Their fees, in units.
    pub total_fee: u64,
    /// Units per virtual byte.
    pub min_relay_fee_rate: u64,
    /// The whole answer.
    pub raw: JsonObject,
}

/// `estimatesmartfee`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeEstimate {
    /// Units per virtual byte.
    pub fee_rate: u64,
    /// The target it is for, in blocks.
    pub blocks: u64,
    /// `history`: from how fast transactions confirmed ([POL-12]); `mempool` while there is too
    /// little.
    pub source: String,
}

/// The node's verdict on an address (`validateaddress`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeAddressCheck {
    /// Valid for the node's network.
    Valid {
        /// The address.
        address: String,
        /// Its network.
        network: Network,
        /// The lock type (`p2pqh`, `p2pqms`, …).
        lock_type: String,
    },
    /// Refused, with the node's reason.
    Invalid {
        /// The node's reason.
        error: String,
    },
}

/// `gettxout`: an unspent output.
#[derive(Clone, Debug, PartialEq)]
pub struct TxOut {
    /// Its value, in units.
    pub value: u64,
    /// Confirmations (0 in the mempool).
    pub confirmations: u64,
    /// True for a mining reward.
    pub coinbase: bool,
    /// The address it pays, when its lock has one.
    pub address: Option<String>,
    /// The whole answer.
    pub raw: JsonObject,
}

fn network(text: &str, what: &str) -> Result<Network, Error> {
    Network::from_str(text)
        .map_err(|_| Error::Response(format!("{what}: unknown network {text:?}")))
}

/// A client for `latarisd`.
#[derive(Debug)]
pub struct NodeClient {
    rpc: JsonRpcClient,
    active: ActiveVersions,
}

impl NodeClient {
    /// A client over `rpc`.
    pub const fn new(rpc: JsonRpcClient) -> Self {
        Self {
            rpc,
            active: ActiveVersions::NONE,
        }
    }

    /// A client for the local node of `network`, authenticated by its cookie file (in `data_dir`, by
    /// default `~/.lataris`), on `port` (by default the network's).
    pub fn local(
        network: Network,
        data_dir: Option<&Path>,
        port: Option<u16>,
    ) -> Result<Self, Error> {
        Ok(Self::new(node_rpc(network, data_dir, port)?))
    }

    /// The same client accepting the savings address versions in `active` (ADR 0020), where the
    /// caller knows them to be active.
    #[must_use]
    pub const fn with_active_versions(mut self, active: ActiveVersions) -> Self {
        self.active = active;
        self
    }

    /// The transport, for batches and timeouts.
    pub const fn rpc(&self) -> &JsonRpcClient {
        &self.rpc
    }

    /// Any method, unchecked: the raw JSON result.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        self.rpc.call(method, params)
    }

    /// Several calls in one request.
    pub fn batch(
        &self,
        calls: Vec<(String, Value)>,
    ) -> Result<Vec<Result<Value, RpcError>>, Error> {
        self.rpc.batch(calls)
    }

    /// `getblockchaininfo`.
    pub fn get_blockchain_info(&self) -> Result<BlockchainInfo, Error> {
        let what = "getblockchaininfo";
        let o = obj(self.call(what, json!([]))?, what)?;
        Ok(BlockchainInfo {
            chain: network(&string(&o, "chain", what)?, what)?,
            blocks: int(&o, "blocks", what)?,
            headers: int(&o, "headers", what)?,
            best_block_hash: hash(o.get("bestblockhash").unwrap_or(&Value::Null), what)?,
            time: int(&o, "time", what)?,
            median_time: int(&o, "mediantime", what)?,
            pruned: if o.contains_key("pruned") {
                boolean(&o, "pruned", what)?
            } else {
                false
            },
            prune_height: opt_int(&o, "pruneheight", what)?,
            raw: o,
        })
    }

    /// `getblockcount`: the active chain's height.
    pub fn get_block_count(&self) -> Result<u64, Error> {
        self.call("getblockcount", json!([]))?
            .as_u64()
            .ok_or_else(|| Error::Response("getblockcount: not a height".into()))
    }

    /// `getbestblockhash`.
    pub fn get_best_block_hash(&self) -> Result<String, Error> {
        hash(
            &self.call("getbestblockhash", json!([]))?,
            "getbestblockhash",
        )
    }

    /// `getblockhash`: the active chain's block at `height`.
    pub fn get_block_hash(&self, height: u64) -> Result<String, Error> {
        hash(&self.call("getblockhash", json!([height]))?, "getblockhash")
    }

    /// The header as JSON (`confirmations` is -1 off the active chain).
    pub fn get_block_header(&self, block_hash: &str) -> Result<JsonObject, Error> {
        let h = check_hash(block_hash, "the block hash")?;
        obj(
            self.call("getblockheader", json!([h, true]))?,
            "getblockheader",
        )
    }

    /// The block as JSON: verbosity 1 lists txids, 2 whole transactions.
    pub fn get_block(&self, block_hash: &str, verbosity: u8) -> Result<JsonObject, Error> {
        if !matches!(verbosity, 1 | 2) {
            return Err(Error::Invalid("the verbosity is 1 or 2".into()));
        }
        let h = check_hash(block_hash, "the block hash")?;
        obj(self.call("getblock", json!([h, verbosity]))?, "getblock")
    }

    /// A transaction as JSON (from the mempool, the given block, or the transaction index).
    pub fn get_raw_transaction(
        &self,
        txid: &str,
        block_hash: Option<&str>,
    ) -> Result<JsonObject, Error> {
        let mut params = vec![json!(check_hash(txid, "the txid")?), json!(true)];
        if let Some(b) = block_hash {
            params.push(json!(check_hash(b, "the block hash")?));
        }
        obj(
            self.call("getrawtransaction", Value::Array(params))?,
            "getrawtransaction",
        )
    }

    /// Broadcast a signed transaction; its txid. A refusal is [`Error::Rpc`] (-26 names the rule).
    pub fn send_raw_transaction(&self, tx_hex: &str) -> Result<String, Error> {
        let tx = check_hex(tx_hex, "the transaction")?;
        hash(
            &self.call("sendrawtransaction", json!([tx]))?,
            "sendrawtransaction",
        )
    }

    /// An unspent output, or `None` when spent or unknown.
    pub fn get_tx_out(
        &self,
        txid: &str,
        vout: u32,
        include_mempool: bool,
    ) -> Result<Option<TxOut>, Error> {
        let what = "gettxout";
        let v = self.call(
            what,
            json!([check_hash(txid, "the txid")?, vout, include_mempool]),
        )?;
        if v.is_null() {
            return Ok(None);
        }
        let o = obj(v, what)?;
        let address = o
            .get("lock")
            .and_then(|l| l.get("address"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Some(TxOut {
            value: units(&o, "value", what)?,
            confirmations: int(&o, "confirmations", what)?,
            coinbase: boolean(&o, "coinbase", what)?,
            address,
            raw: o,
        }))
    }

    /// `getmempoolinfo`.
    pub fn get_mempool_info(&self) -> Result<MempoolInfo, Error> {
        let what = "getmempoolinfo";
        let o = obj(self.call(what, json!([]))?, what)?;
        Ok(MempoolInfo {
            size: int(&o, "size", what)?,
            bytes: int(&o, "bytes", what)?,
            total_fee: int(&o, "total_fee_units", what)?,
            min_relay_fee_rate: int(&o, "minrelayfeerate", what)?,
            raw: o,
        })
    }

    /// The fee rate to confirm within `conf_target` blocks (1 to 1,008).
    pub fn estimate_smart_fee(&self, conf_target: u32) -> Result<FeeEstimate, Error> {
        if !(1..=1_008).contains(&conf_target) {
            return Err(Error::Invalid(
                "the confirmation target is 1 to 1,008 blocks".into(),
            ));
        }
        let what = "estimatesmartfee";
        let o = obj(self.call(what, json!([conf_target]))?, what)?;
        Ok(FeeEstimate {
            fee_rate: int(&o, "feerate", what)?,
            blocks: int(&o, "blocks", what)?,
            source: string(&o, "source", what)?,
        })
    }

    /// The node's verdict on an address for its network. A valid verdict must agree with this SDK's
    /// own parser (with this client's active versions), or the answer is refused.
    pub fn validate_address(&self, address: &str) -> Result<NodeAddressCheck, Error> {
        let what = "validateaddress";
        let o = obj(self.call(what, json!([address]))?, what)?;
        if !boolean(&o, "isvalid", what)? {
            return Ok(NodeAddressCheck::Invalid {
                error: string(&o, "error", what)?,
            });
        }
        let net = network(&string(&o, "network", what)?, what)?;
        let a = string(&o, "address", what)?;
        let lock = o
            .get("lock")
            .and_then(Value::as_object)
            .ok_or_else(|| Error::Response(format!("{what}: lock is not an object")))?;
        let lock_type = string(lock, "type", what)?;
        parse_address_with(&a, Some(net), self.active).map_err(|e| {
            Error::Response(format!(
                "{what}: the node accepts {a}, this SDK does not: {e}"
            ))
        })?;
        Ok(NodeAddressCheck::Valid {
            address: a,
            network: net,
            lock_type,
        })
    }

    /// `getconnectioncount`.
    pub fn get_connection_count(&self) -> Result<u64, Error> {
        self.call("getconnectioncount", json!([]))?
            .as_u64()
            .ok_or_else(|| Error::Response("getconnectioncount: not a count".into()))
    }

    /// `gethealth`, raw.
    pub fn get_health(&self) -> Result<JsonObject, Error> {
        obj(self.call("gethealth", json!([]))?, "gethealth")
    }
}
