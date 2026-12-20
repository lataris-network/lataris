//! The node, through its JSON-RPC API.

use ltr_primitives::encode::Decode;
use ltr_primitives::{Block, BlockHash, Network, Transaction, Txid, decode};
use ltr_rpc::client::{Client, ClientError};
use ltr_rpc::error::{INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER};
use serde_json::{Value, json};

use crate::error::{ExplorerError, Result};

/// One mempool entry as the node reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MempoolEntry {
    /// Its txid.
    pub txid: Txid,
    /// Fee (units).
    pub fee: u64,
    /// Virtual size.
    pub vsize: u64,
    /// When the node accepted it (Unix seconds).
    pub time: u64,
}

/// The node's UTXO set totals (`gettxoutsetinfo`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtxoSetInfo {
    /// The node's tip height they are for.
    pub height: u32,
    /// The node's tip they are for.
    pub best_block: BlockHash,
    /// Unspent outputs.
    pub txouts: u64,
    /// Their value (units).
    pub total_units: u64,
}

/// What the node's address manager holds, as counts (`gethealth`'s `peers`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressCounts {
    /// Addresses known.
    pub known: u64,
    /// Of those, addresses the node has connected to itself.
    pub tried: u64,
    /// The same for each network: (name, known, tried), IPv4, IPv6, Tor, I2P.
    pub networks: [(&'static str, u64, u64); 4],
}

/// The networks `gethealth` counts addresses for, in the order they are shown.
const NETWORKS: [&str; 4] = ["ipv4", "ipv6", "onion", "i2p"];

/// A latarisd JSON-RPC endpoint.
pub struct NodeClient {
    client: Client,
}

fn node_err(method: &str, e: impl std::fmt::Display) -> ExplorerError {
    ExplorerError::Node(format!("{method}: {e}"))
}

fn parse<T: std::str::FromStr>(v: &Value, what: &str) -> Result<T> {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ExplorerError::Node(format!("bad {what}: {v}")))
}

fn decode_hex<T: Decode>(v: &Value, what: &str) -> Result<T> {
    let bytes = v
        .as_str()
        .and_then(|s| hex::decode(s).ok())
        .ok_or_else(|| ExplorerError::Node(format!("bad {what} hex")))?;
    decode(&bytes).map_err(|e| ExplorerError::Node(format!("undecodable {what}: {e}")))
}

impl NodeClient {
    /// Talk to the node through `client`.
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    fn call(&self, method: &str, params: &[Value]) -> Result<Value> {
        self.client
            .call(method, params)
            .map_err(|e| node_err(method, e))
    }

    /// The node's network.
    pub fn network(&self) -> Result<Network> {
        let info = self.call("getblockchaininfo", &[])?;
        parse(info.get("chain").unwrap_or(&Value::Null), "chain name")
    }

    /// The node's best block.
    pub fn best_hash(&self) -> Result<BlockHash> {
        parse(&self.call("getbestblockhash", &[])?, "block hash")
    }

    /// The node's height.
    pub fn height(&self) -> Result<u32> {
        let v = self.call("getblockcount", &[])?;
        v.as_u64()
            .and_then(|h| u32::try_from(h).ok())
            .ok_or_else(|| ExplorerError::Node(format!("bad height {v}")))
    }

    /// The node's active-chain block at `height` (`None` above its tip).
    pub fn hash_at(&self, height: u32) -> Result<Option<BlockHash>> {
        match self.client.call("getblockhash", &[json!(height)]) {
            Ok(v) => parse(&v, "block hash").map(Some),
            Err(ClientError::Rpc { code, .. }) if code == INVALID_PARAMETER => Ok(None),
            Err(e) => Err(node_err("getblockhash", e)),
        }
    }

    /// A block by hash (active or not), checked against the hash.
    pub fn block(&self, hash: &BlockHash) -> Result<Block> {
        let v = self.call("getblock", &[json!(hash.to_string()), json!(0)])?;
        let block: Block = decode_hex(&v, "block")?;
        if block.header.hash() != *hash {
            return Err(ExplorerError::Node(format!(
                "sent the wrong block for {hash}"
            )));
        }
        Ok(block)
    }

    /// A transaction from the mempool, or from `block` when given. `None` if it is not there.
    pub fn tx(&self, txid: &Txid, block: Option<&BlockHash>) -> Result<Option<Transaction>> {
        let mut params = vec![json!(txid.to_string()), json!(false)];
        if let Some(b) = block {
            params.push(json!(b.to_string()));
        }
        match self.client.call("getrawtransaction", &params) {
            Ok(v) => {
                let tx: Transaction = decode_hex(&v, "transaction")?;
                if tx.txid() != *txid {
                    return Err(ExplorerError::Node(format!(
                        "sent the wrong transaction for {txid}"
                    )));
                }
                Ok(Some(tx))
            }
            Err(ClientError::Rpc { code, .. }) if code == INVALID_ADDRESS_OR_KEY => Ok(None),
            Err(e) => Err(node_err("getrawtransaction", e)),
        }
    }

    /// The node's UTXO set totals. The node reads its whole UTXO set for this: call it rarely.
    pub fn utxo_set_info(&self) -> Result<UtxoSetInfo> {
        let v = self.call("gettxoutsetinfo", &[])?;
        let num = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| ExplorerError::Node(format!("gettxoutsetinfo has no {k}")))
        };
        Ok(UtxoSetInfo {
            height: u32::try_from(num("height")?)
                .map_err(|_| ExplorerError::Node("gettxoutsetinfo: bad height".into()))?,
            best_block: parse(v.get("bestblock").unwrap_or(&Value::Null), "best block")?,
            txouts: num("txouts")?,
            total_units: num("total_amount_units")?,
        })
    }

    /// How many addresses the node's address manager knows, and has connected to, in all and on
    /// each network: the counts of `gethealth`'s `peers`, which the `read` role may call (no
    /// address is in them). `None` when the node runs no P2P service.
    pub fn address_counts(&self) -> Result<Option<AddressCounts>> {
        let v = self.call("gethealth", &[])?;
        let peers = match v.get("peers") {
            Some(Value::Null) => return Ok(None),
            Some(p) => p,
            None => return Err(ExplorerError::Node("gethealth has no peers".into())),
        };
        let missing = || {
            ExplorerError::Node(
                "the node does not report its address counts (it is older than this explorer)"
                    .into(),
            )
        };
        let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).ok_or_else(missing);
        let by_net = peers.get("address_networks").ok_or_else(missing)?;
        let mut networks = [("", 0, 0); 4];
        for (row, name) in networks.iter_mut().zip(NETWORKS) {
            let n = by_net.get(name).ok_or_else(missing)?;
            *row = (name, num(n, "known")?, num(n, "tried")?);
        }
        Ok(Some(AddressCounts {
            known: num(peers, "known_addresses")?,
            tried: num(peers, "tried_addresses")?,
            networks,
        }))
    }

    /// The node's fee-rate estimate (units per virtual byte) for confirmation within `target`
    /// blocks, and whether it comes from the confirmation history (`true`) or only from the
    /// mempool as it is now.
    pub fn fee_estimate(&self, target: u32) -> Result<(u64, bool)> {
        let v = self.call("estimatesmartfee", &[json!(target)])?;
        let rate = v
            .get("feerate")
            .and_then(Value::as_u64)
            .ok_or_else(|| ExplorerError::Node("estimatesmartfee has no feerate".into()))?;
        Ok((
            rate,
            v.get("source").and_then(Value::as_str) == Some("history"),
        ))
    }

    /// The least fee rate (units per virtual byte) the node's mempool accepts.
    pub fn min_relay_fee_rate(&self) -> Result<u64> {
        let v = self.call("getmempoolinfo", &[])?;
        v.get("minrelayfeerate")
            .and_then(Value::as_u64)
            .ok_or_else(|| ExplorerError::Node("getmempoolinfo has no minrelayfeerate".into()))
    }

    /// The mempool.
    pub fn mempool(&self) -> Result<Vec<MempoolEntry>> {
        let v = self.call("getrawmempool", &[json!(true)])?;
        let map = v
            .as_object()
            .ok_or_else(|| ExplorerError::Node("getrawmempool: not an object".into()))?;
        map.iter()
            .map(|(txid, e)| {
                let num = |k: &str| {
                    e.get(k)
                        .and_then(Value::as_u64)
                        .ok_or_else(|| ExplorerError::Node(format!("mempool entry has no {k}")))
                };
                Ok(MempoolEntry {
                    txid: txid
                        .parse()
                        .map_err(|_| ExplorerError::Node(format!("bad txid {txid}")))?,
                    fee: num("fee_units")?,
                    vsize: num("vsize")?,
                    time: num("time")?,
                })
            })
            .collect()
    }
}
