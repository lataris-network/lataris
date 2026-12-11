//! The node the wallet service follows: [`NodeApi`] (from `ltr-wallet-api`), what the service
//! needs of any node (the wallet's [`ChainSource`], plus broadcasting, fee estimates and header
//! facts), and [`NodeClient`], latarisd seen through its JSON-RPC API. Another implementation
//! (the Android app's light client) runs the same [`crate::service::Service`].

use ltr_primitives::encode::{Decode, Encode};
use ltr_primitives::{Block, BlockHash, Network, Transaction, Txid, decode};
use ltr_rpc::client::{Client, ClientError};
use ltr_rpc::error::{INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER};
use ltr_wallet::ChainSource;
use serde_json::{Value, json};

pub use ltr_wallet_api::node::{DEFAULT_CONF_TARGET, HeaderInfo, NodeApi};

/// A latarisd JSON-RPC endpoint.
pub struct NodeClient {
    client: Client,
}

fn decode_hex<T: Decode>(v: &Value, what: &str) -> Result<T, String> {
    let s = v
        .as_str()
        .ok_or_else(|| format!("node sent a non-string {what}"))?;
    let bytes = hex::decode(s).map_err(|e| format!("node sent bad {what} hex: {e}"))?;
    decode(&bytes).map_err(|e| format!("node sent an undecodable {what}: {e}"))
}

fn parse<T: std::str::FromStr>(v: &Value, what: &str) -> Result<T, String> {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("node sent a bad {what}: {v}"))
}

impl NodeClient {
    /// Talk to the node through `client`.
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    fn call(&self, method: &str, params: &[Value]) -> Result<Value, String> {
        self.client
            .call(method, params)
            .map_err(|e| format!("{method}: {e}"))
    }
}

impl NodeApi for NodeClient {
    fn url(&self) -> &str {
        self.client.url()
    }

    /// See [`Client::follow_events`].
    fn follow_events(&self, on_event: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
        self.client
            .follow_events(on_event)
            .map_err(|e| e.to_string())
    }

    /// The node's network.
    fn network(&self) -> Result<Network, String> {
        let info = self.call("getblockchaininfo", &[])?;
        parse(info.get("chain").unwrap_or(&Value::Null), "chain name")
    }

    /// Submit `tx`. Node errors (policy, conflicts) come back with the node's code.
    fn broadcast(&self, tx: &Transaction) -> Result<Txid, ClientError> {
        let v = self
            .client
            .call("sendrawtransaction", &[json!(hex::encode(tx.encode()))])?;
        parse(&v, "txid").map_err(ClientError::Connection)
    }

    /// A mempool transaction's fee (units), virtual size, and whether it has unconfirmed parents;
    /// `None` if the node does not hold it.
    fn mempool_entry(&self, txid: &Txid) -> Option<(u64, u64, bool)> {
        let v = self
            .call("getmempoolentry", &[json!(txid.to_string())])
            .ok()?;
        let fee = v.get("fee_units").and_then(Value::as_u64)?;
        let vsize = v.get("vsize").and_then(Value::as_u64)?;
        let parents = v
            .get("depends")
            .and_then(Value::as_array)
            .is_some_and(|d| !d.is_empty());
        Some((fee, vsize, parents))
    }

    /// The node's fee-rate estimate for confirmation within `target` blocks (units/vB).
    fn fee_rate(&self, target: u32) -> Option<u64> {
        let v = self.call("estimatesmartfee", &[json!(target)]).ok()?;
        v.get("feerate").and_then(Value::as_u64)
    }

    /// The hash of the node's active tip (`getbestblockhash`).
    fn best_block_hash(&self) -> Result<BlockHash, String> {
        parse(&self.call("getbestblockhash", &[])?, "block hash")
    }

    /// What the work figures need of the header of `hash` (`getblockheader`), as the node says
    /// it: nothing here is checked against proof of work.
    fn header(&self, hash: &BlockHash) -> Result<HeaderInfo, String> {
        let v = self.call("getblockheader", &[json!(hash.to_string()), json!(true)])?;
        let field = |k: &str| v.get(k).unwrap_or(&Value::Null);
        let bad = |k: &str| format!("node sent a bad {k} for block {hash}: {}", field(k));
        let height = field("height")
            .as_u64()
            .and_then(|h| u32::try_from(h).ok())
            .ok_or_else(|| bad("height"))?;
        let time = field("time").as_u64().ok_or_else(|| bad("time"))?;
        let chainwork = field("chainwork")
            .as_str()
            .and_then(ltr_wallet::work::parse_chainwork)
            .ok_or_else(|| bad("chainwork"))?;
        let active = field("confirmations").as_i64().is_some_and(|c| c >= 1);
        let prev = match field("previousblockhash") {
            Value::Null => None,
            p => Some(parse(p, "previous block hash")?),
        };
        if height > 0 && prev.is_none() {
            return Err(bad("previousblockhash"));
        }
        Ok(HeaderInfo {
            height,
            time,
            chainwork,
            active,
            prev,
        })
    }
}

impl ChainSource for NodeClient {
    fn tip_height(&self) -> Result<u32, String> {
        let v = self.call("getblockcount", &[])?;
        v.as_u64()
            .and_then(|h| u32::try_from(h).ok())
            .ok_or_else(|| format!("node sent a bad height: {v}"))
    }

    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        match self.client.call("getblockhash", &[json!(height)]) {
            Ok(v) => parse(&v, "block hash").map(Some),
            Err(ClientError::Rpc { code, .. }) if code == INVALID_PARAMETER => Ok(None),
            Err(e) => Err(format!("getblockhash: {e}")),
        }
    }

    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        let v = self.call("getblock", &[json!(hash.to_string()), json!(0)])?;
        let block: Block = decode_hex(&v, "block")?;
        if block.header.hash() != *hash {
            return Err(format!("node sent the wrong block for {hash}"));
        }
        Ok(block)
    }

    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        let v = self.call("getrawmempool", &[])?;
        v.as_array()
            .ok_or_else(|| "node sent a non-array mempool".to_owned())?
            .iter()
            .map(|t| parse(t, "txid"))
            .collect()
    }

    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        match self
            .client
            .call("getrawtransaction", &[json!(txid.to_string())])
        {
            Ok(v) => {
                let tx: Transaction = decode_hex(&v, "transaction")?;
                if tx.txid() != *txid {
                    return Err(format!("node sent the wrong transaction for {txid}"));
                }
                Ok(Some(tx))
            }
            Err(ClientError::Rpc { code, .. }) if code == INVALID_ADDRESS_OR_KEY => Ok(None),
            Err(e) => Err(format!("getrawtransaction: {e}")),
        }
    }

    /// `getblockchaininfo`'s `initialblockdownload` is false ([OPS-1]). A node that does not
    /// say counts as still catching up.
    fn caught_up(&self) -> Result<bool, String> {
        let info = self.call("getblockchaininfo", &[])?;
        Ok(info.get("initialblockdownload").and_then(Value::as_bool) == Some(false))
    }
}
