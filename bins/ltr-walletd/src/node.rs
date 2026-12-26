//! The node the wallet service follows: [`NodeApi`] (from `ltr-wallet-api`), what the service
//! needs of any node (the wallet's [`ChainSource`], plus broadcasting, fee estimates and header
//! facts), and [`NodeClient`], latarisd seen through its JSON-RPC API. Another implementation
//! (the Android app's light client) runs the same [`crate::service::Service`].

use ltr_primitives::encode::{Decode, Encode};
use ltr_primitives::{Block, BlockHash, Network, Transaction, Txid, decode};
use ltr_rpc::client::{Client, ClientError};
use ltr_rpc::error::{INVALID_ADDRESS_OR_KEY, INVALID_PARAMETER};
use ltr_rpc::health::STALE_TIP_SPACINGS;
use ltr_wallet::{ChainSource, Evicted, MAX_EVICTED, Unconfirmed};
use serde_json::{Value, json};

pub use ltr_wallet_api::node::{DEFAULT_CONF_TARGET, HeaderInfo, NodeApi};

/// Blocks a node may lack below its best header and still stand at the network's tip: the newest
/// ones are announced by their header first.
const BLOCKS_ON_THEIR_WAY: u64 = 2;

/// A latarisd JSON-RPC endpoint.
pub struct NodeClient {
    client: Client,
    /// The node is meant to have no peers ([`NodeClient::without_peers`]).
    without_peers: bool,
}

/// `Ok` when a node that answers `info` to `getblockchaininfo` at `now` (Unix seconds) stands at the
/// network's tip: it is out of its initial block download, has the blocks of the headers it knows,
/// and, on main, its tip is not older than `gethealth` allows (`stale_tip`, 30 minutes). The first
/// alone does not tell: it allows a tip a day old, and stays as it is once a node has left it. The
/// other networks can be without a block for longer, so the tip's age says nothing there. An answer
/// without one of these counts as no.
///
/// Else the condition that failed, with the node's numbers. When only the age of its newest block
/// speaks against it, a clock that is fast looks the same as a node without new blocks: the reason
/// then names the clock too.
fn at_network_tip(info: &Value, now: u64) -> Result<(), String> {
    let missing = |k: &str| format!("the node's answer to getblockchaininfo has no usable {k}");
    let number = |k: &str| {
        let v = info.get(k).and_then(Value::as_u64);
        v.ok_or_else(|| missing(k))
    };
    let (blocks, headers, time) = (number("blocks")?, number("headers")?, number("time")?);
    let network: Network = parse(info.get("chain").unwrap_or(&Value::Null), "chain name")?;
    let downloading = info.get("initialblockdownload").and_then(Value::as_bool);
    let downloading = downloading.ok_or_else(|| missing("initialblockdownload"))?;
    let lacks_blocks = headers > blocks.saturating_add(BLOCKS_ON_THEIR_WAY);
    let oldest = STALE_TIP_SPACINGS.saturating_mul(ltr_consensus::params(network).target_spacing);
    let age = now.saturating_sub(time);
    let why = if downloading {
        "the node is still in its initial block download"
    } else if lacks_blocks {
        "the node lacks blocks that it has the headers of"
    } else if network == Network::Main && age > oldest {
        "the node has had no new block for too long"
    } else {
        return Ok(());
    };
    let clock = if !lacks_blocks && age > oldest {
        "; if that block is not so old, check this computer's clock"
    } else {
        ""
    };
    Err(format!(
        "{why} (blocks {blocks}, headers {headers}, newest block {} old){clock}",
        span(age)
    ))
}

/// `Ok` when a node that answers `health` to `gethealth` has an outbound or manual peer that finished
/// its handshake (`clock.peers`): without one, nobody has told it of newer blocks since it started,
/// and a tip a few minutes old may be behind. Inbound peers do not count: whoever connects chooses
/// them, and a node just started has none it can rely on.
fn has_a_peer(health: &Value) -> Result<(), String> {
    let count = |at: &str| health.pointer(at).and_then(Value::as_u64);
    match count("/clock/peers") {
        None => Err("the node's answer to gethealth has no usable count of its peers".into()),
        Some(0) => Err(format!(
            "the node has no outbound or manual peer, so it cannot know of newer blocks (inbound \
             peers: {}); for a node that is meant to have none there is --node-without-peers",
            count("/peers/connections_in").unwrap_or(0)
        )),
        Some(_) => Ok(()),
    }
}

/// `seconds` for a person to read, in the largest unit that gives at least two.
fn span(seconds: u64) -> String {
    for (unit, name) in [(86_400, "days"), (3_600, "hours"), (60, "minutes")] {
        let n = seconds / unit;
        if n >= 2 {
            return format!("{n} {name}");
        }
    }
    format!("{seconds} seconds")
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
        Self {
            client,
            without_peers: false,
        }
    }

    /// Whether the node is meant to have no outbound or manual peers (`--node-without-peers`): it
    /// then stands at the network's tip without one. A regtest node always does.
    #[must_use]
    pub const fn without_peers(mut self, yes: bool) -> Self {
        self.without_peers = yes;
        self
    }

    fn call(&self, method: &str, params: &[Value]) -> Result<Value, String> {
        self.client
            .call(method, params)
            .map_err(|e| format!("{method}: {e}"))
    }

    /// A mempool transaction's fee (units), virtual size, and the transactions in the mempool that
    /// spend its outputs; `None` if the node does not hold it.
    fn fee_and_children(&self, txid: &Txid) -> Option<(u64, u64, Vec<Txid>)> {
        let v = self
            .call("getmempoolentry", &[json!(txid.to_string())])
            .ok()?;
        let children = v
            .get("spentby")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |a| {
                a.iter().filter_map(|t| parse(t, "txid").ok()).collect()
            });
        Some((
            v.get("fee_units").and_then(Value::as_u64)?,
            v.get("vsize").and_then(Value::as_u64)?,
            children,
        ))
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

    /// See [`at_network_tip`] and, but on regtest, [`has_a_peer`].
    fn at_network_tip(&self) -> Result<(), String> {
        let info = self.call("getblockchaininfo", &[]).map_err(|e| {
            format!("the node did not say whether it stands at the network's tip: {e}")
        })?;
        at_network_tip(&info, ltr_wallet::wallet::now())?;
        // A regtest chain is its user's own nodes: there is no network to be behind of.
        if self.without_peers
            || info.get("chain").and_then(Value::as_str) == Some(Network::Regtest.name())
        {
            return Ok(());
        }
        let health = self
            .call("gethealth", &[])
            .map_err(|e| format!("the node did not say whether it has peers: {e}"))?;
        has_a_peer(&health)
    }

    /// Submit `tx`. Node errors (policy, conflicts) come back with the node's code.
    fn broadcast(&self, tx: &Transaction) -> Result<Txid, ClientError> {
        let v = self
            .client
            .call("sendrawtransaction", &[json!(hex::encode(tx.encode()))])?;
        parse(&v, "txid").map_err(ClientError::Connection)
    }

    fn broadcast_or_unsent(&self, tx: &Transaction) -> Result<Txid, (ClientError, bool)> {
        let raw = json!(hex::encode(tx.encode()));
        let v = self.client.call_or_unsent("sendrawtransaction", &[raw])?;
        parse(&v, "txid").map_err(|e| (ClientError::Connection(e), true))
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

    /// Asks for the block itself: what counts is that the node gives it. A height above the tip has
    /// no block to miss.
    fn has_block(&self, height: u32) -> Result<bool, String> {
        let Some(hash) = self.block_hash(height)? else {
            return Ok(true);
        };
        match self
            .client
            .call("getblock", &[json!(hash.to_string()), json!(0)])
        {
            Ok(_) => Ok(true),
            Err(ClientError::Rpc { .. }) => Ok(false),
            Err(e) => Err(format!("getblock: {e}")),
        }
    }

    /// Follows `spentby` from `txid` to everything built on it. A replacement may evict at most
    /// [`MAX_EVICTED`] transactions, so nothing is asked about past the first one too many. One that
    /// left the mempool meanwhile is not evicted.
    fn evicted(&self, txid: &Txid) -> Option<Evicted> {
        let (fee, vsize, mut next) = self.fee_and_children(txid)?;
        let mut evicted = Evicted::from([(*txid, Unconfirmed { fee, vsize })]);
        while let Some(child) = next.pop() {
            if evicted.len() > MAX_EVICTED {
                break;
            }
            if !evicted.contains_key(&child)
                && let Some((fee, vsize, children)) = self.fee_and_children(&child)
            {
                evicted.insert(child, Unconfirmed { fee, vsize });
                next.extend(children);
            }
        }
        Some(evicted)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The answer of a node on `chain` with `blocks` blocks and `headers` headers, whose tip has
    /// the time `time`.
    fn info(chain: &str, blocks: u64, headers: u64, time: u64) -> Value {
        json!({
            "chain": chain,
            "blocks": blocks,
            "headers": headers,
            "time": time,
            "initialblockdownload": false,
        })
    }

    #[test]
    fn a_node_is_at_the_networks_tip_with_its_blocks_and_on_main_a_recent_one() {
        const NOW: u64 = 1_800_000_000;
        let half_an_hour = NOW - 30 * 60;
        for (what, info) in [
            ("a new block", info("main", 900, 900, NOW - 40)),
            ("a tip ahead of the clock", info("main", 900, 900, NOW + 60)),
            ("two blocks on their way", info("main", 900, 902, NOW - 40)),
            ("30 minutes old", info("main", 900, 900, half_an_hour)),
            // The test networks can be quiet for hours.
            ("a quiet devnet", info("devnet", 900, 900, NOW - 80_000)),
            ("a quiet regtest", info("regtest", 1, 1, NOW - 80_000)),
        ] {
            assert_eq!(at_network_tip(&info, NOW), Ok(()), "{what}");
        }
    }

    /// The log names what failed, with the node's numbers, and the clock only where the age of the
    /// newest block is all that speaks against the node.
    #[test]
    fn a_node_that_is_not_at_the_networks_tip_says_why() {
        const NOW: u64 = 1_800_000_000;
        const CLOCK: &str = "; if that block is not so old, check this computer's clock";
        let downloading = |chain: &str, blocks: u64, headers: u64, age: u64| {
            let mut v = info(chain, blocks, headers, NOW - age);
            if let Some(o) = v.as_object_mut() {
                o.insert("initialblockdownload".into(), json!(true));
            }
            v
        };
        for (info, expected) in [
            (
                info("main", 900, 900, NOW - 30 * 60 - 1),
                format!(
                    "the node has had no new block for too long (blocks 900, headers 900, newest block 30 minutes old){CLOCK}"
                ),
            ),
            (
                info("main", 900, 902, NOW - 3 * 3_600),
                format!(
                    "the node has had no new block for too long (blocks 900, headers 902, newest block 3 hours old){CLOCK}"
                ),
            ),
            (
                info("main", 900, 903, NOW - 40),
                "the node lacks blocks that it has the headers of (blocks 900, headers 903, newest block 40 seconds old)".into(),
            ),
            (
                info("devnet", 900, 990, NOW - 7_200),
                "the node lacks blocks that it has the headers of (blocks 900, headers 990, newest block 2 hours old)".into(),
            ),
            (
                downloading("main", 900, 5_000, 3 * 86_400),
                "the node is still in its initial block download (blocks 900, headers 5000, newest block 3 days old)".into(),
            ),
            (
                downloading("main", 900, 900, 90_000),
                format!(
                    "the node is still in its initial block download (blocks 900, headers 900, newest block 25 hours old){CLOCK}"
                ),
            ),
            (
                info("other", 900, 900, NOW - 40),
                "node sent a bad chain name: \"other\"".into(),
            ),
        ] {
            assert_eq!(at_network_tip(&info, NOW), Err(expected));
        }
    }

    /// A node that gives `info` and `health` as its answers: its URL.
    fn stand_in(info: Value, health: Value) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut wr = stream.unwrap();
                let mut rd = BufReader::new(wr.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    rd.read_line(&mut line).unwrap();
                    let line = line.trim_end().to_ascii_lowercase();
                    if let Some(n) = line.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                rd.read_exact(&mut body).unwrap();
                let call: Value = serde_json::from_slice(&body).unwrap_or_default();
                let result = match call["method"].as_str() {
                    Some("getblockchaininfo") => &info,
                    Some("gethealth") => &health,
                    _ => &Value::Null,
                };
                let answer =
                    json!({ "jsonrpc": "2.0", "id": call["id"], "result": result, "error": null });
                let answer = answer.to_string();
                write!(
                    wr,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
        });
        url
    }

    /// `gethealth`'s counts of a node's peers, as far as they are read.
    fn health(inbound: u64, outbound: u64, outbound_handshaken: u64) -> Value {
        json!({
            "peers": {
                "connections": inbound + outbound,
                "connections_in": inbound,
                "connections_out": outbound,
                "handshaken": inbound + outbound_handshaken,
            },
            "clock": { "offset_secs": null, "peers": outbound_handshaken },
        })
    }

    #[test]
    fn a_node_without_a_peer_of_its_own_is_at_the_tip_only_where_it_is_meant_to_be_alone() {
        let now = ltr_wallet::wallet::now();
        let ask = |chain: &str, health: Value, alone: bool| {
            let url = stand_in(info(chain, 900, 900, now - 60), health);
            let client = Client::with_user(&url, "u", "p", std::time::Duration::from_secs(5));
            NodeClient::new(client)
                .without_peers(alone)
                .at_network_tip()
        };
        // Restarted a moment ago: its newest block is recent, and nobody has told it of a newer one.
        for chain in ["main", "devnet"] {
            for health in [health(0, 0, 0), health(3, 0, 0), health(0, 2, 0)] {
                let why = ask(chain, health.clone(), false).unwrap_err();
                assert!(why.contains("no outbound or manual peer"), "{why}");
                assert!(why.contains("--node-without-peers"), "{why}");
                assert_eq!(
                    ask(chain, health, true),
                    Ok(()),
                    "{chain}: meant to be alone"
                );
            }
            assert_eq!(ask(chain, health(0, 1, 1), false), Ok(()), "{chain}");
            // An answer without the count, or none.
            for unknown in [json!({}), json!({ "clock": null }), Value::Null] {
                assert!(ask(chain, unknown, false).is_err(), "{chain}");
            }
        }
        assert_eq!(ask("regtest", health(0, 0, 0), false), Ok(()));
        // Meant to be alone, it still has to have its blocks.
        let url = stand_in(info("main", 900, 990, now - 60), health(0, 0, 0));
        let client = Client::with_user(&url, "u", "p", std::time::Duration::from_secs(5));
        let why = NodeClient::new(client).without_peers(true).at_network_tip();
        assert!(why.unwrap_err().contains("lacks blocks"));
    }

    #[test]
    fn a_node_that_cannot_be_asked_says_so() {
        // Nothing listens there: the port was free a moment ago.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}");
        let client = Client::with_user(&url, "u", "p", std::time::Duration::from_secs(5));
        let why = NodeClient::new(client).at_network_tip().unwrap_err();
        assert!(
            why.starts_with(
                "the node did not say whether it stands at the network's tip: getblockchaininfo: "
            ),
            "{why}"
        );
    }

    #[test]
    fn a_node_that_leaves_a_field_out_is_not_at_the_networks_tip() {
        const NOW: u64 = 1_800_000_000;
        let full = info("main", 900, 900, NOW - 40);
        assert_eq!(at_network_tip(&full, NOW), Ok(()));
        for field in ["chain", "blocks", "headers", "time", "initialblockdownload"] {
            let mut less = full.clone();
            if let Some(o) = less.as_object_mut() {
                o.remove(field);
            }
            let why = at_network_tip(&less, NOW).unwrap_err();
            assert!(why.contains(field), "without {field}: {why}");
        }
        assert!(at_network_tip(&Value::Null, NOW).is_err());
    }
}
