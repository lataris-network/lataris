//! `ltr-wallet-cli stamp` and `verify-stamp` (docs/WALLET.md, "File stamps"): the file's digest
//! is worked out here, on this machine, and only the digest is sent (to the wallet service, which
//! pays for the stamp) or looked up (on a node, by transaction id, or on an explorer, by digest or
//! transaction id). The file itself never leaves the machine.

use std::path::Path;

use ltr_primitives::encode::decode;
use ltr_primitives::stamp::{self, Hash256};
use ltr_primitives::{Transaction, Txid};
use ltr_rpc::client::{Client, ClientError};
use ltr_swap::http::{Http, Request};
use serde_json::{Value, json};

/// The most stamps an explorer lists for one digest (its own limit, docs/EXPLORER.md).
pub const EXPLORER_LIST: usize = 20;

/// The stamp digest of the file at `path`, read in pieces.
pub fn digest_file(path: &Path) -> Result<Hash256, String> {
    let f =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    stamp::digest_reader(std::io::BufReader::new(f))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// The default `request_id` of a stamp: the same file stamped again from the same wallet is the
/// same request, so a repeat after a timeout (or by mistake) sends nothing new and answers with the
/// first transaction (docs/WALLET.md, "Paying once"). 64 characters: `stamp:` and 58 hex digits
/// of the digest.
pub fn default_request_id(digest: &Hash256) -> String {
    let hex = digest.to_string();
    format!("stamp:{}", hex.get(..58).unwrap_or(&hex))
}

/// A block holding a stamp: its height, hash and time.
pub type BlockPlace = (u32, String, u64);

/// A transaction carrying a stamp, and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The transaction.
    pub txid: Txid,
    /// Its stamp output.
    pub vout: u32,
    /// Its block, when it is in one.
    pub block: Option<BlockPlace>,
    /// Confirmations: 0 while it waits in the mempool.
    pub confirmations: u64,
}

impl Found {
    /// As JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "txid": self.txid.to_string(),
            "vout": self.vout,
            "confirmations": self.confirmations,
            "block_height": self.block.as_ref().map(|b| b.0),
            "block_hash": self.block.as_ref().map(|b| b.1.clone()),
            "block_time": self.block.as_ref().map(|b| b.2),
        })
    }
}

/// The first output of `tx` that stamps `digest`, if any.
fn stamp_output(tx: &Transaction, digest: &Hash256) -> Option<u32> {
    tx.outputs.iter().enumerate().find_map(|(n, o)| {
        (stamp::of_lock(&o.lock) == Some(*digest))
            .then(|| u32::try_from(n).ok())
            .flatten()
    })
}

/// Look for the stamp of `digest` in transaction `txid` on a node (`getrawtransaction`, with the
/// block hash when given; without one the node needs `--txindex`, or the transaction in its
/// mempool). The transaction's bytes are checked here: their txid, and an output carrying the
/// stamp. `Ok(None)`: the node has the transaction but it carries no stamp of this digest, or
/// the node does not know the transaction.
pub fn verify_by_node(
    node: &Client,
    digest: &Hash256,
    txid: &Txid,
    blockhash: Option<&str>,
) -> Result<Option<Found>, String> {
    let mut params = vec![json!(txid.to_string()), json!(true)];
    if let Some(h) = blockhash {
        params.push(json!(h));
    }
    let v = match node.call("getrawtransaction", &params) {
        Ok(v) => v,
        // -5: no such transaction (or not in the given block).
        Err(ClientError::Rpc { code: -5, message }) => {
            if message.contains("--txindex") {
                return Err(format!(
                    "the node cannot look this transaction up: {message} (or ask an explorer: \
                     --explorer)"
                ));
            }
            return Ok(None);
        }
        Err(ClientError::Rpc { code, message }) => {
            return Err(format!("the node refused: {message} (code {code})"));
        }
        Err(ClientError::Connection(m)) => return Err(format!("cannot reach the node: {m}")),
    };
    let tx = v
        .get("hex")
        .and_then(Value::as_str)
        .and_then(|h| hex::decode(h).ok())
        .and_then(|b| decode::<Transaction>(&b).ok())
        .ok_or("the node's answer has no transaction")?;
    if tx.txid() != *txid {
        return Err("the node answered with another transaction".into());
    }
    let Some(vout) = stamp_output(&tx, digest) else {
        return Ok(None);
    };
    let (block, confirmations) = node_place(&v)?;
    Ok(Some(Found {
        txid: *txid,
        vout,
        block,
        confirmations,
    }))
}

/// Where a node's `getrawtransaction` answer puts the transaction: in a block of the active chain
/// (height, hash, time and confirmations), or in the mempool (no `blockhash`: none, 0). A block
/// the node holds off the active chain (a reorganisation took it off; the node answers
/// `confirmations` -1) is an error, never a stamp waiting for a block: the transaction may be in
/// no block and no mempool at all.
fn node_place(v: &Value) -> Result<(Option<BlockPlace>, u64), String> {
    let Some(hash) = v.get("blockhash").and_then(Value::as_str) else {
        return Ok((None, 0));
    };
    let confirmations = v.get("confirmations").and_then(Value::as_i64).unwrap_or(0);
    let confirmations = u64::try_from(confirmations)
        .ok()
        .filter(|c| *c >= 1)
        .ok_or_else(|| {
            format!(
                "block {hash} is not on the active chain (a reorganisation took it off), so it \
                 proves nothing: look again without --blockhash, on a node with --txindex, or ask \
                 an explorer (--explorer)"
            )
        })?;
    let height = v
        .get("blockheight")
        .and_then(Value::as_u64)
        .and_then(|h| u32::try_from(h).ok())
        .ok_or("the node's answer has no block height")?;
    let time = v
        .get("blocktime")
        .and_then(Value::as_u64)
        .ok_or("the node's answer has no block time")?;
    Ok((Some((height, hash.to_owned(), time)), confirmations))
}

/// GET `url` and read JSON; 404 is `None`.
fn get_json(http: &dyn Http, url: &str) -> Result<Option<Value>, String> {
    let r = http.send(&Request::get(url)).map_err(|e| e.to_string())?;
    if r.status == 404 {
        return Ok(None);
    }
    let body = r.ok().map_err(|e| e.to_string())?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|_| format!("{url}: the answer is not JSON"))
}

fn base(explorer: &str) -> &str {
    explorer.trim_end_matches('/')
}

/// One stamp of an explorer's answer (`/api/stamp/<digest>`, docs/EXPLORER.md).
fn found_of(s: &Value) -> Option<Found> {
    let txid: Txid = s.get("txid")?.as_str()?.parse().ok()?;
    let vout = u32::try_from(s.get("vout")?.as_u64()?).ok()?;
    let confirmations = s.get("confirmations").and_then(Value::as_u64).unwrap_or(0);
    let block = match (
        s.get("block_height").and_then(Value::as_u64),
        s.get("block_hash").and_then(Value::as_str),
        s.get("block_time").and_then(Value::as_u64),
    ) {
        (Some(h), Some(hash), Some(t)) => Some((u32::try_from(h).ok()?, hash.to_owned(), t)),
        _ => None,
    };
    Some(Found {
        txid,
        vout,
        block,
        confirmations,
    })
}

/// Look for the stamp of `digest` on an explorer: in transaction `txid` (`/api/tx/<txid>`, its
/// outputs checked here), or without one, every transaction the explorer lists for the digest
/// (`/api/stamp/<digest>`, earliest first).
pub fn verify_by_explorer(
    http: &dyn Http,
    explorer: &str,
    digest: &Hash256,
    txid: Option<&Txid>,
) -> Result<Vec<Found>, String> {
    let base = base(explorer);
    if let Some(txid) = txid {
        let Some(v) = get_json(http, &format!("{base}/api/tx/{txid}"))? else {
            return Ok(Vec::new());
        };
        let want = hex::encode(stamp::payload(digest));
        let vout = v
            .get("vout")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|o| {
                o.pointer("/lock/version").and_then(Value::as_u64) == Some(0)
                    && o.pointer("/lock/program").and_then(Value::as_str) == Some(want.as_str())
            })
            .and_then(|o| o.get("n").and_then(Value::as_u64))
            .and_then(|n| u32::try_from(n).ok());
        let Some(vout) = vout else {
            return Ok(Vec::new());
        };
        let status = v.get("status").cloned().unwrap_or(Value::Null);
        let confirmed = status.get("confirmed").and_then(Value::as_bool) == Some(true);
        let block = confirmed
            .then(|| {
                Some((
                    u32::try_from(status.get("block_height")?.as_u64()?).ok()?,
                    status.get("block_hash")?.as_str()?.to_owned(),
                    status.get("block_time")?.as_u64()?,
                ))
            })
            .flatten();
        let confirmations = if block.is_some() {
            status
                .get("confirmations")
                .and_then(Value::as_u64)
                .unwrap_or(0)
        } else {
            0
        };
        return Ok(vec![Found {
            txid: *txid,
            vout,
            block,
            confirmations,
        }]);
    }
    let Some(v) = get_json(http, &format!("{base}/api/stamp/{digest}"))? else {
        return Ok(Vec::new());
    };
    if v.get("digest").and_then(Value::as_str) != Some(digest.to_string().as_str()) {
        return Err("the explorer answered for another digest".into());
    }
    Ok(v.get("stamps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(EXPLORER_LIST)
        .filter_map(found_of)
        .collect())
}

/// Whether the earliest stamp in `found` has at least `min` confirmations (`verify-stamp
/// --min-confirmations`, default 0: any stamp found, even one still waiting for a block).
pub fn enough(found: &[Found], min: u64) -> bool {
    found.first().is_some_and(|f| f.confirmations >= min)
}

/// What `verify-stamp` prints, and whether the check passed: the stamp was found with at least
/// `min` confirmations. `found` is earliest first; the first is reported, as the earliest proof.
pub fn report(digest: &Hash256, found: &[Found], min: u64) -> (String, bool) {
    let Some(first) = found.first() else {
        return (format!("not found\ndigest  {digest}"), false);
    };
    let head = match first.confirmations {
        0 => "found, 0 confirmations (waiting for a block)".to_owned(),
        1 => "found, 1 confirmation".to_owned(),
        n => format!("found, {n} confirmations"),
    };
    let mut lines = vec![
        head,
        format!("digest  {digest}"),
        format!("txid    {} (output {})", first.txid, first.vout),
    ];
    if let Some((height, hash, time)) = &first.block {
        lines.push(format!(
            "block   {height} ({hash}), time {}",
            ltr_wallet::wallet::iso8601(*time)
        ));
    }
    if let Some(more) = found.len().checked_sub(1).filter(|m| *m > 0) {
        lines.push(format!(
            "The same digest is in {more} more transaction(s); the earliest is shown."
        ));
    }
    let ok = enough(found, min);
    if !ok {
        lines.push(format!(
            "That is fewer than {min} confirmation(s) (--min-confirmations)."
        ));
    }
    (lines.join("\n"), ok)
}

/// `report` as JSON (`--json`); `enough` is whether the check passed (found, with at least
/// `min_confirmations`).
pub fn report_json(digest: &Hash256, found: &[Found], min: u64) -> Value {
    let first = found.first();
    json!({
        "found": first.is_some(),
        "enough": enough(found, min),
        "min_confirmations": min,
        "digest": digest.to_string(),
        "confirmations": first.map(|f| f.confirmations),
        "stamp": first.map(Found::to_json),
        "stamps": found.iter().map(Found::to_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_is_sent_from_the_command_line_only() {
        assert!(ltr_wallet_api::methods::METHODS.contains(&"sendstamp"));
        assert!(!crate::web::WEB_METHODS.contains(&"sendstamp"));
        assert!(!crate::web::WEB_SIGNING_METHODS.contains(&"sendstamp"));
    }

    #[test]
    fn the_default_request_id_fits_and_names_the_file() {
        let d = stamp::digest(b"file");
        let id = default_request_id(&d);
        assert_eq!(id.len(), ltr_wallet_api::methods::MAX_REQUEST_ID);
        assert!(id.starts_with("stamp:"));
        assert!(d.to_string().starts_with(&id["stamp:".len()..]));
        assert_ne!(id, default_request_id(&stamp::digest(b"file2")));
    }

    #[test]
    fn the_report_says_found_or_not_found() {
        let d = stamp::digest(b"x");
        let (text, ok) = report(&d, &[], 0);
        assert!(!ok);
        assert!(text.starts_with("not found"), "{text}");
        let f = Found {
            txid: Txid::ZERO,
            vout: 1,
            block: Some((7, "ab".into(), 1_766_000_000)),
            confirmations: 3,
        };
        let (text, ok) = report(&d, std::slice::from_ref(&f), 0);
        assert!(ok);
        assert!(text.starts_with("found, 3 confirmations"), "{text}");
        assert!(text.contains("block   7"), "{text}");
        assert!(!text.contains("fewer"), "{text}");
        assert!(report(&d, std::slice::from_ref(&f), 3).1);
        let (text, ok) = report(&d, std::slice::from_ref(&f), 4);
        assert!(!ok);
        assert!(text.starts_with("found, 3 confirmations"), "{text}");
        assert!(text.contains("fewer than 4"), "{text}");
        let pending = Found {
            block: None,
            confirmations: 0,
            ..f.clone()
        };
        let (text, ok) = report(&d, std::slice::from_ref(&pending), 0);
        assert!(ok && text.starts_with("found, 0 confirmations"), "{text}");
        assert!(!report(&d, &[pending], 1).1);
        let j = report_json(&d, std::slice::from_ref(&f), 0);
        assert_eq!(j["found"], true);
        assert_eq!(j["enough"], true);
        assert_eq!(j["confirmations"], 3);
        assert_eq!(j["stamp"]["block_height"], 7);
        let j = report_json(&d, &[f], 6);
        assert_eq!(
            (j["found"].clone(), j["enough"].clone()),
            (json!(true), json!(false))
        );
        assert_eq!(report_json(&d, &[], 0)["enough"], false);
    }

    #[test]
    fn a_node_answer_from_a_stale_block_is_an_error_not_a_pending_stamp() {
        // From the mempool: no block, 0 confirmations.
        assert_eq!(
            node_place(&json!({ "confirmations": 0 })).unwrap(),
            (None, 0)
        );
        // In a block of the active chain.
        let active = json!({
            "blockhash": "ab", "blockheight": 9, "blocktime": 5, "confirmations": 2
        });
        assert_eq!(node_place(&active).unwrap(), (Some((9, "ab".into(), 5)), 2));
        // In a block a reorganisation took off the active chain (the node says -1), or with no
        // confirmations at all: refused, and the message says so.
        for c in [json!(-1), json!(0), Value::Null] {
            let mut v = active.clone();
            v["confirmations"] = c;
            let e = node_place(&v).unwrap_err();
            assert!(e.contains("not on the active chain"), "{e}");
        }
        // A block without its height is not taken as a stamp in no block.
        let mut v = active;
        v.as_object_mut().unwrap().remove("blockheight");
        assert!(node_place(&v).is_err());
    }

    #[test]
    fn an_explorer_stamp_is_read_whole_or_skipped() {
        let s = json!({
            "txid": "00".repeat(32), "vout": 1, "confirmations": 2,
            "block_height": 9, "block_hash": "cd", "block_time": 5
        });
        let f = found_of(&s).unwrap();
        assert_eq!((f.vout, f.confirmations), (1, 2));
        assert_eq!(f.block, Some((9, "cd".into(), 5)));
        assert!(found_of(&json!({ "txid": "zz", "vout": 1 })).is_none());
    }
}
