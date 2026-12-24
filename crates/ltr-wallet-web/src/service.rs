//! The wallet service's JSON (`ltr-explorer`'s `/api/wallet/v1/*`, docs/EXPLORER.md "The wallet
//! service") to and from the wallet's address-sync types ([`ltr_wallet::addrsync`]).
//!
//! The service's continuation `{height, pos}` is carried in the wallet as the string
//! `"<height>:<pos>"`; a pending listing's `time` and a history entry's `time` are not used (the
//! wallet keeps its own first-seen time).

use std::str::FromStr;

use ltr_primitives::{BlockHash, Txid};
use ltr_wallet::addrsync::{
    FetchedStatus, FetchedTx, HistoryEntry, HistoryReply, MAX_HEIGHT, SyncRequest,
};
use serde_json::{Value, json};

/// A refused answer: what was wrong with it.
pub type Bad = String;

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value, Bad> {
    v.get(name)
        .ok_or_else(|| format!("the answer has no {name}"))
}

fn u32_of(v: &Value, name: &str) -> Result<u32, Bad> {
    field(v, name)?
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("{name} is not a height or position"))
}

/// A block height: below [`MAX_HEIGHT`], which no chain reaches.
fn height_of(v: &Value, name: &str) -> Result<u32, Bad> {
    let h = u32_of(v, name)?;
    if h < MAX_HEIGHT {
        Ok(h)
    } else {
        Err(format!("{name} is not a block height"))
    }
}

fn u64_of(v: &Value, name: &str) -> Result<u64, Bad> {
    field(v, name)?
        .as_u64()
        .ok_or_else(|| format!("{name} is not a whole number"))
}

fn str_of<'a>(v: &'a Value, name: &str) -> Result<&'a str, Bad> {
    field(v, name)?
        .as_str()
        .ok_or_else(|| format!("{name} is not text"))
}

fn parsed<T: FromStr>(v: &Value, name: &str) -> Result<T, Bad> {
    T::from_str(str_of(v, name)?).map_err(|_| format!("{name} is not a hash"))
}

fn bool_of(v: &Value, name: &str) -> Result<bool, Bad> {
    field(v, name)?
        .as_bool()
        .ok_or_else(|| format!("{name} is not true or false"))
}

/// `GET /tip`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tip {
    /// The service's network name.
    pub network: String,
    /// Its genesis block (a reset test network has another).
    pub genesis: BlockHash,
    /// Its tip.
    pub height: u32,
    /// Its tip's hash.
    pub hash: BlockHash,
    /// Its node has caught up with the network.
    pub caught_up: bool,
}

impl Tip {
    /// Read a `/tip` answer.
    pub fn from_json(v: &Value) -> Result<Self, Bad> {
        Ok(Self {
            network: str_of(v, "network")?.to_owned(),
            genesis: parsed(v, "genesis")?,
            height: height_of(v, "height")?,
            hash: parsed(v, "hash")?,
            caught_up: bool_of(v, "caught_up")?,
        })
    }
}

/// `GET /fees`, in units per virtual byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fees {
    /// The node had confirmation history to estimate from; otherwise the rates are the mempool's
    /// (the floor while it is empty).
    pub estimated: bool,
    /// The node's least relay fee rate: the wallet never signs below it.
    pub floor: u64,
    /// About 2 blocks.
    pub fast: u64,
    /// About 6 blocks.
    pub normal: u64,
    /// About 24 blocks.
    pub slow: u64,
}

impl Fees {
    /// Read a `/fees` answer (each rate at least the floor, and at least 1).
    pub fn from_json(v: &Value) -> Result<Self, Bad> {
        let floor = u64_of(v, "floor")?.max(1);
        Ok(Self {
            estimated: bool_of(v, "estimated")?,
            floor,
            fast: u64_of(v, "fast")?.max(floor),
            normal: u64_of(v, "normal")?.max(floor),
            slow: u64_of(v, "slow")?.max(floor),
        })
    }

    /// The rate for confirmation within `target` blocks (the methods' targets are 1, 6 and 144).
    pub fn for_target(&self, target: u32) -> u64 {
        match target {
            0..=2 => self.fast,
            3..=6 => self.normal,
            _ => self.slow,
        }
    }
}

/// A `POST /history` body for `req`.
pub fn history_request(req: &SyncRequest) -> Value {
    let after = req.after.as_deref().and_then(|a| {
        let (h, p) = a.split_once(':')?;
        Some(json!({ "height": h.parse::<u32>().ok()?, "pos": p.parse::<u32>().ok()? }))
    });
    json!({
        "keys": req.keys.iter().map(hex::encode).collect::<Vec<_>>(),
        "since": req.since,
        "anchors": req.anchors.iter().map(|(h, hash)| json!({ "height": h, "hash": hash.to_string() })).collect::<Vec<_>>(),
        "after": after,
    })
}

/// Read a `/history` answer.
pub fn history_reply(v: &Value) -> Result<HistoryReply, Bad> {
    let tip = field(v, "tip")?;
    let list = |name: &str| -> Result<&Vec<Value>, Bad> {
        field(v, name)?
            .as_array()
            .ok_or_else(|| format!("{name} is not a list"))
    };
    let history = list("history")?
        .iter()
        .map(|e| {
            Ok(HistoryEntry {
                txid: parsed::<Txid>(e, "txid")?,
                height: height_of(e, "height")?,
                pos: u32_of(e, "pos")?,
            })
        })
        .collect::<Result<Vec<_>, Bad>>()?;
    let pending = list("pending")?
        .iter()
        .map(|e| parsed::<Txid>(e, "txid"))
        .collect::<Result<Vec<_>, Bad>>()?;
    let next = match v.get("next") {
        None | Some(Value::Null) => None,
        Some(n) => Some(format!("{}:{}", height_of(n, "height")?, u32_of(n, "pos")?)),
    };
    let reorg = match v.get("reorg") {
        None | Some(Value::Null) => None,
        Some(r) => Some(
            r.as_u64()
                .and_then(|h| u32::try_from(h).ok())
                .filter(|h| *h < MAX_HEIGHT)
                .ok_or("reorg is not a height")?,
        ),
    };
    Ok(HistoryReply {
        tip: (height_of(tip, "height")?, parsed(tip, "hash")?),
        reorg,
        history,
        pending,
        caught_up: bool_of(v, "caught_up")?,
        next,
    })
}

/// Read a `/txs` answer: the transactions it holds (`unknown` ones are left out: the service
/// does not have them now, and the next round asks again).
pub fn fetched_txs(v: &Value) -> Result<Vec<FetchedTx>, Bad> {
    let txs = field(v, "txs")?.as_array().ok_or("txs is not a list")?;
    let mut out = Vec::with_capacity(txs.len());
    for t in txs {
        let status = match str_of(t, "status")? {
            "unknown" => continue,
            "mempool" => FetchedStatus::Pending,
            "confirmed" => FetchedStatus::Confirmed {
                height: height_of(t, "height")?,
                pos: u32_of(t, "pos")?,
            },
            other => return Err(format!("unknown status {other}")),
        };
        out.push(FetchedTx {
            txid: parsed(t, "txid")?,
            bytes: hex::decode(str_of(t, "hex")?).map_err(|_| "hex is not hexadecimal")?,
            status,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    const H: &str = "00000000000000000000000000000000000000000000000000000000000000aa";

    #[test]
    fn a_height_no_chain_reaches_is_refused() {
        // covers: [WAL-14]
        for h in [500_000_000u64, u64::from(u32::MAX), u64::MAX] {
            let tip = json!({
                "network": "regtest", "genesis": H, "height": h, "hash": H, "caught_up": true,
            });
            assert!(Tip::from_json(&tip).is_err());
            let reply = json!({
                "tip": { "height": 20, "hash": H }, "reorg": null, "history": [],
                "next": { "height": h, "pos": 3 }, "pending": [], "caught_up": true,
            });
            assert!(history_reply(&reply).is_err());
        }
    }

    #[test]
    fn the_cursor_travels_as_height_and_position() {
        let req = SyncRequest {
            keys: vec![[1; 32]],
            since: Some(9),
            anchors: vec![(9, H.parse().unwrap())],
            after: Some("12:3".into()),
        };
        let body = history_request(&req);
        assert_eq!(body["after"], json!({ "height": 12, "pos": 3 }));
        assert_eq!(body["since"], json!(9));
        assert_eq!(body["keys"][0], json!(hex::encode([1u8; 32])));
        assert_eq!(body["anchors"][0]["height"], json!(9));
        let reply = history_reply(&json!({
            "tip": { "height": 20, "hash": H },
            "reorg": null,
            "history": [{ "txid": H, "height": 12, "pos": 3, "time": 1 }],
            "next": { "height": 12, "pos": 3 },
            "pending": [{ "txid": H, "time": 2 }],
            "caught_up": true,
        }))
        .unwrap();
        assert_eq!(reply.next.as_deref(), Some("12:3"));
        assert_eq!(reply.history[0].pos, 3);
        assert_eq!(reply.pending.len(), 1);
        assert_eq!(reply.tip.0, 20);
    }

    #[test]
    fn unknown_transactions_are_left_out_and_a_bad_status_is_refused() {
        let got = fetched_txs(&json!({ "txs": [
            { "txid": H, "status": "unknown" },
            { "txid": H, "status": "mempool", "hex": "00" },
        ], "truncated": false }))
        .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].status, FetchedStatus::Pending);
        assert!(
            fetched_txs(&json!({ "txs": [{ "txid": H, "status": "lost", "hex": "00" }] })).is_err()
        );
    }

    #[test]
    fn fee_rates_never_fall_below_the_floor() {
        let f = Fees::from_json(
            &json!({ "estimated": false, "floor": 3, "fast": 1, "normal": 2, "slow": 0 }),
        )
        .unwrap();
        assert_eq!((f.fast, f.normal, f.slow), (3, 3, 3));
        assert_eq!(f.for_target(1), 3);
        assert_eq!(f.for_target(144), 3);
    }
}
