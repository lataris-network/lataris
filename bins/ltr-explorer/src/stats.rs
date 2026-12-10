//! `GET /api/stats` (`docs/EXPLORER.md`, "Live stats"): a small, stable summary of the network for
//! pages on another origin (the website's live figures). Every figure comes from the node this
//! explorer follows: from the blocks it served (indexed and checked, `verify_block`) or from its
//! RPC answers. Nothing is estimated from constants, and a figure that is not known is `null`,
//! with the reason under `missing`.

use std::sync::{Arc, PoisonError};

use ltr_consensus::pow::{U512, block_work, target_from_compact, widen};
use serde_json::{Map, Value, json};

use crate::index::{BlockRow, Snapshot};
use crate::insights::{decimal3, rate};
use crate::queries::HASHRATE_WINDOW;
use crate::{Explorer, Result};

/// The version of `/api/stats`'s layout. A change that removes or renames a field raises it.
pub const STATS_SCHEMA: u32 = 1;

/// Blocks the hash rate and the interval summary are measured over: the newest
/// [`HASHRATE_WINDOW`], from block 1 at the earliest.
pub const STATS_WINDOW: u32 = HASHRATE_WINDOW;

/// The insight cache's key for the index part of `/api/stats` (the mining windows use 30 and up).
const CACHE_KEY: u32 = 0;

/// The intervals between the newest `window` blocks (from block 2 at the earliest: block 1's
/// interval is the wait from the genesis block's fixed time to launch), newest last.
fn intervals(snap: &Snapshot, tip: &BlockRow, window: u32) -> Result<Vec<i64>> {
    let n = window.min(tip.height.saturating_sub(1));
    let rows = snap.blocks_below(tip.height + 1, n.saturating_add(1))?;
    Ok(rows
        .windows(2)
        .rev()
        .filter_map(|pair| match pair {
            [row, prev] => {
                let d = i128::from(row.header.time) - i128::from(prev.header.time);
                Some(i64::try_from(d).unwrap_or(i64::MAX))
            }
            _ => None,
        })
        .collect())
}

/// `{blocks, target_spacing, mean, median, min, max}` of `intervals`, or `None` when empty.
fn interval_summary(intervals: &[i64], target_spacing: u64) -> Option<Value> {
    let mut sorted = intervals.to_vec();
    sorted.sort_unstable();
    let count = i64::try_from(sorted.len()).ok().filter(|c| *c > 0)?;
    let total = sorted.iter().fold(0i64, |a, i| a.saturating_add(*i));
    Some(json!({
        "blocks": count,
        "target_spacing": target_spacing,
        "mean": total / count,
        "median": sorted.get(sorted.len().saturating_sub(1) / 2),
        "min": sorted.first(),
        "max": sorted.last(),
    }))
}

/// Sets `key` to `value`, or to `null` with `why` under `missing`.
fn put(
    out: &mut Map<String, Value>,
    missing: &mut Map<String, Value>,
    key: &str,
    value: std::result::Result<Value, String>,
) {
    match value {
        Ok(v) => {
            out.insert(key.into(), v);
        }
        Err(why) => {
            out.insert(key.into(), Value::Null);
            missing.insert(key.into(), Value::String(why));
        }
    }
}

const NOTHING_INDEXED: &str = "no block is indexed yet: the explorer has not reached the node, or \
                               the node has no chain";

/// `/api/stats`'s chain figures before any block is indexed: all `null`, with the reason.
fn stats_without_tip() -> Value {
    let mut out = Map::new();
    let mut missing = Map::new();
    out.insert("schema".into(), json!(STATS_SCHEMA));
    for key in ["tip", "supply", "difficulty", "hashrate", "intervals"] {
        put(&mut out, &mut missing, key, Err(NOTHING_INDEXED.into()));
    }
    out.insert("missing".into(), Value::Object(missing));
    Value::Object(out)
}

impl Explorer {
    /// `GET /api/stats`. The index's figures come from one snapshot and are cached per tip; the
    /// mempool and the node's UTXO set totals are added per request (the latter at most as
    /// often as `--node-utxo-check-secs` allows).
    pub fn stats_json(&self) -> Result<Value> {
        let snap = self.index.snapshot()?;
        let tip = snap.tip_row()?;
        let mut v = match &tip {
            Some(t) => self.stats_from_cached(&snap, t)?,
            None => stats_without_tip(),
        };
        drop(snap);
        let mut missing = v
            .get("missing")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let Some(out) = v.as_object_mut() else {
            return Ok(v);
        };
        out.insert("network".into(), json!(self.network().name()));
        out.insert("as_of".into(), json!(crate::sync::unix_now()));
        out.insert("synced".into(), json!(self.is_synced()));
        out.insert("node_height".into(), json!(self.node_height()));
        out.insert("rejected".into(), json!(self.rejected()));
        let (view, read_at) = self.mempool_read();
        put(
            out,
            &mut missing,
            "mempool",
            match read_at {
                Some(at) => {
                    Ok(json!({ "count": view.txs.len(), "vsize": view.vsize(), "as_of": at }))
                }
                None => Err("the node's mempool has not been read yet".into()),
            },
        );
        put(
            out,
            &mut missing,
            "utxo_set",
            self.stats_utxo_set(tip.as_ref()),
        );
        out.insert("missing".into(), Value::Object(missing));
        Ok(v)
    }

    /// The node's own UTXO set totals (`gettxoutsetinfo`), as last fetched.
    fn stats_utxo_set(&self, tip: Option<&BlockRow>) -> std::result::Result<Value, String> {
        let Some(tip) = tip else {
            return Err(NOTHING_INDEXED.into());
        };
        match self.node_utxo(Some(tip.header.hash())) {
            Some(n) => Ok(json!({
                "total": n.info.total_units,
                "count": n.info.txouts,
                "height": n.info.height,
                "hash": n.info.best_block.to_string(),
                "fetched_at": n.fetched_at,
            })),
            None if self.node_utxo_interval.is_none() => Err(
                "asking the node is turned off on this explorer (--node-utxo-check-secs 0)".into(),
            ),
            None => Err("the node has not answered gettxoutsetinfo yet".into()),
        }
    }

    fn stats_from_cached(&self, snap: &Snapshot, tip: &BlockRow) -> Result<Value> {
        let key = (tip.header.hash(), CACHE_KEY);
        if let Some(v) = self
            .insight_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Ok((*v).clone());
        }
        let v = self.stats_from(snap, tip)?;
        self.insight_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(key, Arc::new(v.clone()));
        Ok(v)
    }

    /// The index's part of `/api/stats` at `tip`, all read from `snap`.
    pub fn stats_from(&self, snap: &Snapshot, tip: &BlockRow) -> Result<Value> {
        let mut out = Map::new();
        let mut missing = Map::new();
        out.insert("schema".into(), json!(STATS_SCHEMA));
        out.insert(
            "tip".into(),
            json!({ "height": tip.height, "hash": tip.header.hash().to_string(), "time": tip.header.time }),
        );
        let totals = snap.totals()?;
        // New coins: what the coinbases paid out, less the fees they passed on.
        let issued = i128::from(totals.coinbase) - i128::from(totals.fees);
        put(
            &mut out,
            &mut missing,
            "supply",
            u64::try_from(issued)
                .map(|issued| json!({ "issued": issued, "height": tip.height }))
                .map_err(|_| {
                    "the coinbases paid out less than the fees of their blocks (fees left \
                     unclaimed are destroyed), so coinbases less fees is negative: no supply is \
                     shown"
                        .into()
                }),
        );
        let bits = tip.header.bits;
        put(
            &mut out,
            &mut missing,
            "difficulty",
            target_from_compact(bits)
                .map(|t| {
                    json!({
                        "value": self.difficulty(bits),
                        "bits": format!("{bits:08x}"),
                        "hashes_per_block": block_work(t).to_string(),
                    })
                })
                .map_err(|e| format!("the tip's bits {bits:08x} do not decode: {e}")),
        );
        put(
            &mut out,
            &mut missing,
            "hashrate",
            match rate(snap, tip, STATS_WINDOW)? {
                Some(r) => Ok(json!({
                    "hashes_per_second": decimal3(widen(r.work), U512::from(r.seconds)),
                    "blocks": r.blocks,
                    "seconds": r.seconds,
                    "work": r.work.to_string(),
                    "estimate": true,
                })),
                None if tip.height < 2 => Err(
                    "measuring starts at block 1 (the genesis time is fixed before launch): \
                     there is no later block yet"
                        .into(),
                ),
                None => Err("the measured blocks have the same time: no rate can be given".into()),
            },
        );
        put(
            &mut out,
            &mut missing,
            "intervals",
            interval_summary(
                &intervals(snap, tip, STATS_WINDOW)?,
                self.params.target_spacing,
            )
            .ok_or_else(|| {
                "intervals are measured from block 2 (block 1's is the wait for launch): there is \
                 none yet"
                    .into()
            }),
        );
        out.insert("missing".into(), Value::Object(missing));
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_summary_is_exact_and_empty_is_none() {
        assert_eq!(interval_summary(&[], 60), None);
        assert_eq!(
            interval_summary(&[70, -5, 60, 10], 60),
            Some(
                json!({ "blocks": 4, "target_spacing": 60, "mean": 33, "median": 10, "min": -5, "max": 70 })
            )
        );
    }
}
