//! The insight pages' answers (`docs/EXPLORER.md`, "Insights"): the supply check, mining and
//! security, reorganisations, output statistics, and the work behind a confirmation. All of it
//! comes from totals the index keeps as it applies blocks; nothing here scans the chain.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use ltr_consensus::Params;
use ltr_consensus::pow::{U256, U512};
use ltr_primitives::BlockHash;
use serde_json::{Value, json};

use crate::index::{
    BlockRow, CLASS_MALFORMED, OutStats, REORG_DEPTH_BUCKETS, Snapshot, bucket_blocks, decode_lock,
};
use crate::node::{AddressCounts, UtxoSetInfo};
use crate::queries::HASHRATE_WINDOW;
use crate::{Explorer, ExplorerError, Result};

/// The windows (in blocks) the mining page offers, and the only ones `/api/mining` answers: a
/// few, so its cache keeps them.
pub const WINDOWS: [u32; 4] = [30, HASHRATE_WINDOW, 500, 1_000];
/// Day buckets `/api/mining` returns at most (the newest).
pub const HISTORY_DAYS: usize = 90;
/// Reorganisations listed at most.
pub const MAX_REORG_LIST: usize = 100;
/// Blocks with an unclaimed amount listed on the supply page.
pub const UNCLAIMED_LIST: usize = 50;
/// Payout addresses listed at most for a window or a day on the network page.
pub const TOP_PAYOUTS: usize = 10;
/// Reorganisations listed at most on the network page (its summary counts them all).
pub const NETWORK_REORGS: usize = 5;
/// How often the node is asked for its address counts at most, whether it answered or not.
pub const NODE_ADDRESSES_EVERY: Duration = Duration::from_secs(60);
/// The reason `/api/network` gives for `nodes` when the operator hides the node's address counts
/// (`--no-node-counts`).
pub const NODE_COUNTS_HIDDEN: &str = "hidden";
/// The insight cache's key (with the tip) of the network page's days: they do not depend on the
/// window. A window's key is [`NETWORK_WINDOW_KEY`] plus the window.
const NETWORK_DAYS_KEY: u32 = 1_000_000;
const NETWORK_WINDOW_KEY: u32 = 2_000_000;

/// What the node said about its addresses, and when it was asked ([`Explorer::nodes_json`]).
#[derive(Debug, Default)]
pub struct NodeAddresses {
    /// The last counts the node gave, and when (this machine's clock, Unix seconds).
    last: Option<(AddressCounts, u64)>,
    /// When the node was last asked, whether it answered or not.
    attempt: Option<Instant>,
    /// Why the last attempt gave no counts.
    problem: Option<String>,
}

/// What the node said about its UTXO set, and when.
#[derive(Clone, Debug)]
pub struct NodeUtxo {
    /// The node's answer.
    pub info: UtxoSetInfo,
    /// When it was fetched (this machine's clock, Unix seconds).
    pub fetched_at: u64,
}

/// `Σ subsidy(h)` for `1 ≤ h ≤ height` ([SUBSIDY-1], with the launch's free period of ADR 0013):
/// what the schedule lets coinbases claim up to `height`, fees aside. Block 0 is not counted: the
/// genesis block pays nothing (its one output is a data carrier of value 0). Per era, so at most
/// 64 steps.
pub fn scheduled_issuance(params: &Params, height: u32) -> u64 {
    let interval = u64::from(params.halving_interval.max(1));
    let first_paid = u64::from(params.launch_free_blocks).saturating_add(1);
    let top = u64::from(height);
    let mut total: u128 = 0;
    for era in 0..64u32 {
        let start = u64::from(era).saturating_mul(interval);
        if start > top {
            break;
        }
        let end = start.saturating_add(interval - 1).min(top);
        let from = start.max(first_paid);
        if from <= end {
            let per_block = params.initial_subsidy >> era;
            total = total.saturating_add(u128::from(end - from + 1) * u128::from(per_block));
        }
    }
    u64::try_from(total).unwrap_or(u64::MAX)
}

/// The supply page's countdown ([SUBSIDY-1], ADR 0013), from the tip at `tip_height` with the
/// time `tip_time`: the next halving (the next multiple of the halving interval, while the
/// subsidy is above 0 and fewer than 64 halvings have happened), and the launch's free period
/// where the network has one. Subsidies come from [`Params::subsidy`], so the figures follow the
/// consensus rules, the free period included. A date is the tip's time plus the target spacing
/// for each block still to come: an estimate (blocks come by luck, and miners set block times).
pub fn halving_countdown(params: &Params, tip_height: u32, tip_time: u64) -> Value {
    let interval = params.halving_interval.max(1);
    let estimate = |height: u32| {
        let left = u64::from(height.saturating_sub(tip_height));
        tip_time.checked_add(left.checked_mul(params.target_spacing)?)
    };
    let era = tip_height / interval;
    let next = era
        .checked_add(1)
        .filter(|n| *n < 64 && params.initial_subsidy >> era > 0)
        .and_then(|n| Some((n, n.checked_mul(interval)?)))
        .map(|(number, height)| {
            json!({
                "height": height,
                "blocks_left": height - tip_height,
                // The how-manyth halving this is.
                "number": number,
                "subsidy_before": params.subsidy(height - 1).units(),
                "subsidy_after": params.subsidy(height).units(),
                "estimated_time": estimate(height),
                "estimate": true,
            })
        });
    let free = params.launch_free_blocks;
    let launch = (free > 0).then(|| {
        let first_paid = free.saturating_add(1);
        // Over once the first block that pays a subsidy is in the chain.
        let ended = tip_height >= first_paid;
        json!({
            "last_free_height": free,
            "first_paid_height": first_paid,
            "ended": ended,
            "blocks_left": first_paid.saturating_sub(tip_height),
            "first_subsidy": params.subsidy(first_paid).units(),
            "estimated_time": if ended { None } else { estimate(first_paid) },
            "estimate": true,
        })
    });
    json!({
        "tip_height": tip_height,
        "tip_time": tip_time,
        "target_spacing": params.target_spacing,
        "next_halving": next,
        "launch_period": launch,
    })
}

/// `num / den` as a decimal with three places (exact; "0.000" when `den` is 0).
pub(crate) fn decimal3(num: U512, den: U512) -> String {
    if den.is_zero() {
        return "0.000".into();
    }
    let thousand = U512::from(1000u16);
    let milli = num.saturating_mul(thousand) / den;
    format!("{}.{:03}", milli / thousand, milli % thousand)
}

fn wide(v: U256) -> U512 {
    ltr_consensus::pow::widen(v)
}

/// The name of an output class; `slh_dsa`: ADR 0016 is active ([LOCK-6], [LOCK-7]), so versions
/// 0x03 and 0x04 are P2SLH and hybrid rather than reserved ([LOCK-5]); `policy_tree`: ADR 0019 is
/// active ([PT-TREE]), so version 0x05 is a policy tree (`p2pt`, its address kind's name).
fn type_name(class: u16, slh_dsa: bool, policy_tree: bool) -> &'static str {
    match class {
        0 => "data",
        1 => "p2pqh",
        2 => "p2pqms",
        3 if slh_dsa => "p2slh",
        4 if slh_dsa => "p2hyb",
        5 if policy_tree => "p2pt",
        CLASS_MALFORMED => "malformed",
        _ => "reserved",
    }
}

/// The work rate over the `window` blocks below `tip`, measured from block 1 at the earliest:
/// the genesis block's time is a constant set before launch, not when it was mined, so a span
/// that started there would count the wait before launch. `None` when there is no block to
/// measure or no time between them.
pub fn rate(snap: &Snapshot, tip: &BlockRow, window: u32) -> Result<Option<Rate>> {
    let blocks = window.min(tip.height.saturating_sub(1));
    if blocks == 0 {
        return Ok(None);
    }
    let base = snap.row_at(tip.height - blocks)?;
    let seconds = tip.header.time.saturating_sub(base.header.time);
    if seconds == 0 {
        return Ok(None);
    }
    Ok(Some(Rate {
        blocks,
        work: tip.chain_work.saturating_sub(base.chain_work),
        seconds,
    }))
}

/// The window of a request: one of [`WINDOWS`], 120 when none is given.
fn check_window(window: Option<u32>) -> Result<u32> {
    let requested = window.unwrap_or(HASHRATE_WINDOW);
    if WINDOWS.contains(&requested) {
        Ok(requested)
    } else {
        Err(ExplorerError::BadRequest(format!(
            "window must be 30, 120, 500 or 1000 blocks, not {requested}"
        )))
    }
}

/// A signed amount as a JSON number (as a string if it ever left the 64-bit range).
fn signed(v: i128) -> Value {
    i64::try_from(v).map_or_else(|_| json!(v.to_string()), |n| json!(n))
}

fn pair(count: u64, value: u64) -> Value {
    json!({ "count": count, "value": value })
}

/// The network's recent work rate: `work` hashes in `seconds` over the last `blocks` blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    /// Blocks measured.
    pub blocks: u32,
    /// Their work.
    pub work: U256,
    /// From the time of the block before them to the time of the last.
    pub seconds: u64,
}

impl Rate {
    fn json(&self) -> Value {
        json!({
            "blocks": self.blocks,
            "work": self.work.to_string(),
            "seconds": self.seconds,
            "hashes_per_second": decimal3(wide(self.work), U512::from(self.seconds)),
            "estimate": true,
        })
    }
}

/// Interval buckets of the mining page, as multiples of the target spacing `t`: `(label, lowest,
/// highest)` in seconds, `None` for an open end.
fn interval_buckets(t: i64) -> [(&'static str, Option<i64>, Option<i64>); 7] {
    [
        ("0 s or less", None, Some(0)),
        ("up to ¼ of the target", Some(1), Some(t / 4)),
        ("¼ to ½", Some(t / 4 + 1), Some(t / 2)),
        ("½ to 1×", Some(t / 2 + 1), Some(t)),
        ("1× to 2×", Some(t + 1), Some(2 * t)),
        ("2× to 4×", Some(2 * t + 1), Some(4 * t)),
        ("over 4×", Some(4 * t + 1), None),
    ]
}

impl Explorer {
    /// Hashes per second over the last [`HASHRATE_WINDOW`] blocks, rounded down (0 when unknown).
    pub fn hashrate_floor(&self, tip: &BlockRow) -> Result<u64> {
        let snap = self.index.snapshot()?;
        Ok(rate(&snap, tip, HASHRATE_WINDOW)?.map_or(0, |r| {
            u64::try_from(r.work / U256::from(r.seconds)).unwrap_or(u64::MAX)
        }))
    }

    /// The work behind a confirmation of the block at `height` (review finding R-02, ADR 0014):
    /// the chain work from that block to the tip, `chainwork(tip) − chainwork(its parent)`, what
    /// a rewrite of it would have to redo; and how long the network takes for that much work at
    /// its rate over the last [`HASHRATE_WINDOW`] blocks (an estimate).
    pub fn work_behind(&self, height: u32) -> Result<Value> {
        let snap = self.index.snapshot()?;
        let Some(tip) = snap.tip_row()? else {
            return Ok(Value::Null);
        };
        if height > tip.height {
            return Ok(Value::Null);
        }
        let parent_work = match height.checked_sub(1) {
            Some(p) => snap.row_at(p)?.chain_work,
            None => U256::ZERO,
        };
        let work = tip.chain_work.saturating_sub(parent_work);
        let at_rate = rate(&snap, &tip, HASHRATE_WINDOW)?.map(|r| {
            let num = wide(work).saturating_mul(U512::from(r.seconds));
            let seconds = num / wide(r.work).max(U512::from(1u8));
            json!({
                "seconds": u64::try_from(seconds).unwrap_or(u64::MAX),
                "hours": decimal3(num, wide(r.work).saturating_mul(U512::from(3600u16))),
                "window": r.blocks,
            })
        });
        Ok(json!({
            "hashes": work.to_string(),
            "blocks": tip.height - height + 1,
            "at_current_rate": at_rate,
            "estimate": true,
        }))
    }

    /// The node's UTXO set totals: the last answer, refreshed when the explorer's tip moved and
    /// the refresh interval has passed since the last attempt, whether it worked or not
    /// (`gettxoutsetinfo` reads the node's whole UTXO set under the node's state lock, so it is
    /// never called per request, and a node that fails or times out is not asked again at once).
    /// `None` when comparing is off or the node never answered.
    pub(crate) fn node_utxo(&self, tip: Option<BlockHash>) -> Option<NodeUtxo> {
        let interval = self.node_utxo_interval?;
        let cached = self
            .node_utxo
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if cached
            .as_ref()
            .is_some_and(|c| Some(c.info.best_block) == tip)
        {
            return cached;
        }
        {
            let mut attempt = self
                .node_utxo_attempt
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if attempt.is_some_and(|at| at.elapsed() < interval) {
                return cached;
            }
            // One request fetches; the others answer with what there is.
            if self
                .node_utxo_fetching
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return cached;
            }
            *attempt = Some(Instant::now());
        }
        let answer = self.node.utxo_set_info();
        self.node_utxo_fetching.store(false, Ordering::Release);
        match answer {
            Ok(info) => {
                let n = NodeUtxo {
                    info,
                    fetched_at: crate::sync::unix_now(),
                };
                *self
                    .node_utxo
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(n.clone());
                Some(n)
            }
            Err(e) => {
                tracing::warn!(error = %e, "gettxoutsetinfo failed");
                cached
            }
        }
    }

    /// The supply check's comparison with the node's own UTXO set totals.
    fn node_comparison(&self, tip: Option<&BlockRow>, utxo_value: u64, utxo_count: u64) -> Value {
        let height = tip.map_or(0, |t| t.height);
        match (tip, self.node_utxo(tip.map(|t| t.header.hash()))) {
            (_, None) if self.node_utxo_interval.is_none() => {
                json!({ "compared": false, "reason": "comparing with the node is turned off (--node-utxo-check-secs 0)" })
            }
            (_, None) => {
                json!({ "compared": false, "reason": "the node has not answered gettxoutsetinfo yet" })
            }
            (None, Some(_)) => json!({ "compared": false, "reason": "nothing indexed yet" }),
            (Some(t), Some(n)) => {
                let same = n.info.best_block == t.header.hash();
                let mut v = json!({
                    "compared": same,
                    "height": n.info.height,
                    "hash": n.info.best_block.to_string(),
                    "utxo_value": n.info.total_units,
                    "utxo_count": n.info.txouts,
                    "fetched_at": n.fetched_at,
                });
                if same {
                    ltr_rpc::json::set(
                        &mut v,
                        "difference",
                        signed(i128::from(utxo_value) - i128::from(n.info.total_units)),
                    );
                    ltr_rpc::json::set(
                        &mut v,
                        "count_difference",
                        signed(i128::from(utxo_count) - i128::from(n.info.txouts)),
                    );
                } else {
                    ltr_rpc::json::set(
                        &mut v,
                        "reason",
                        json!(format!(
                            "the node's answer is for block {} and the index is at block {height}; \
                             it is asked again at most every {} s",
                            n.info.height,
                            self.node_utxo_interval.map_or(0, |d| d.as_secs())
                        )),
                    );
                }
                v
            }
        }
    }

    /// `GET /api/supply`: the supply check. The index's figures come from one snapshot
    /// ([`Self::supply_from`]), which is let go before the node is asked.
    pub fn supply_json(&self) -> Result<Value> {
        let (mut v, tip, utxo_value, utxo_count) = self.supply_parts(&self.index.snapshot()?)?;
        let node = self.node_comparison(tip.as_ref(), utxo_value, utxo_count);
        ltr_rpc::json::set(&mut v, "node", node);
        Ok(v)
    }

    /// The supply check's figures from the index, all read from `snap`: the check adds up only
    /// when every figure comes from the same indexed state (a block applied between two reads
    /// would show as a difference of its subsidy).
    pub fn supply_from(&self, snap: &Snapshot) -> Result<Value> {
        Ok(self.supply_parts(snap)?.0)
    }

    /// [`Self::supply_from`], with the tip and the UTXO value and count it found.
    fn supply_parts(&self, snap: &Snapshot) -> Result<(Value, Option<BlockRow>, u64, u64)> {
        let tip = snap.tip_row()?;
        let height = tip.as_ref().map_or(0, |t| t.height);
        let totals = snap.totals()?;
        let classes = snap.out_stats()?;
        let utxo_value = classes
            .iter()
            .try_fold(0u64, |a, (_, s)| a.checked_add(s.unspent_value))
            .ok_or_else(|| ExplorerError::Corrupt("UTXO value overflow".into()))?;
        let utxo_count: u64 = classes.iter().map(|(_, s)| s.unspent).sum();
        let data_value = classes
            .iter()
            .find(|(c, _)| *c == 0)
            .map_or(0, |(_, s)| s.created_value);
        let issued = if tip.is_some() {
            scheduled_issuance(self.params, height)
        } else {
            0
        };
        let expected = i128::from(issued) - i128::from(totals.unclaimed) - i128::from(data_value);
        let difference = i128::from(utxo_value) - expected;
        let unclaimed: Vec<Value> = snap
            .unclaimed(UNCLAIMED_LIST)?
            .iter()
            .map(|(h, units)| json!({ "height": h, "unclaimed": units }))
            .collect();
        let p = self.params;
        let v = json!({
            "height": tip.as_ref().map(|t| t.height),
            "hash": tip.as_ref().map(|t| t.header.hash().to_string()),
            "schedule": {
                "issued": issued,
                "next_subsidy": tip.as_ref().map(|_| p.subsidy(height.saturating_add(1)).units()),
                "initial_subsidy": p.initial_subsidy,
                "halving_interval": p.halving_interval,
                "launch_free_blocks": p.launch_free_blocks,
                // [SUBSIDY-1]'s total: all eras, less the free period and the genesis block,
                // which issue nothing.
                "most_ever": p.total_supply(),
            },
            "index": {
                "claimed": totals.coinbase,
                "fees": totals.fees,
                "unclaimed": totals.unclaimed,
                "unclaimed_blocks": totals.unclaimed_blocks,
                "data_carrier_value": data_value,
                "utxo_value": utxo_value,
                "utxo_count": utxo_count,
            },
            "check": {
                "expected_utxo_value": signed(expected),
                "difference": signed(difference),
                "ok": difference == 0,
            },
            "unclaimed": unclaimed,
            "halving": tip.as_ref().map(|t| halving_countdown(p, t.height, t.header.time)),
        });
        Ok((v, tip, utxo_value, utxo_count))
    }

    /// `GET /api/mining?window=`: hash rate, difficulty, block intervals and the newest
    /// [`HISTORY_DAYS`] days of history. `window` is one of [`WINDOWS`] (default 120).
    pub fn mining_json(&self, window: Option<u32>) -> Result<Value> {
        let requested = check_window(window)?;
        let snap = self.index.snapshot()?;
        let Some(tip) = snap.tip_row()? else {
            return Ok(json!({ "tip": null, "window": 0, "requested": requested }));
        };
        let key = (tip.header.hash(), requested);
        if let Some(v) = self
            .insight_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Ok((*v).clone());
        }
        let v = self.mining_from(&snap, &tip, requested)?;
        self.insight_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(key, Arc::new(v.clone()));
        Ok(v)
    }

    fn mining_from(&self, snap: &Snapshot, tip: &BlockRow, requested: u32) -> Result<Value> {
        // From block 2 at the earliest: block 1's interval is the wait from the genesis block's
        // fixed time to launch.
        let n = requested.min(tip.height.saturating_sub(1));
        // Newest first, `n` blocks and the one before them.
        let rows = snap.blocks_below(tip.height + 1, n.saturating_add(1))?;
        let spacing = i64::try_from(self.params.target_spacing).unwrap_or(i64::MAX);
        let mut recent = Vec::with_capacity(rows.len());
        let mut intervals = Vec::with_capacity(rows.len());
        for pair in rows.windows(2).rev() {
            let [row, prev] = pair else { continue };
            let interval = i128::from(row.header.time) - i128::from(prev.header.time);
            let interval = i64::try_from(interval).unwrap_or(i64::MAX);
            intervals.push(interval);
            recent.push(json!({
                "height": row.height,
                "time": row.header.time,
                "interval": interval,
                "difficulty": self.difficulty(row.header.bits),
                "tx_count": row.tx_count,
                "sigs": row.sigs,
            }));
        }
        let mut sorted = intervals.clone();
        sorted.sort_unstable();
        let count = i64::try_from(sorted.len()).unwrap_or(i64::MAX);
        let total = sorted.iter().fold(0i64, |a, i| a.saturating_add(*i));
        let buckets: Vec<Value> = interval_buckets(spacing)
            .iter()
            .map(|(label, lo, hi)| {
                let c = sorted
                    .iter()
                    .filter(|i| lo.is_none_or(|l| **i >= l) && hi.is_none_or(|h| **i <= h))
                    .count();
                json!({ "label": label, "min": lo, "max": hi, "count": c })
            })
            .collect();
        let size = bucket_blocks(self.params);
        let history: Vec<Value> = snap
            .buckets(HISTORY_DAYS)?
            .iter()
            .map(|b| {
                let seconds = b.bucket.last_time.saturating_sub(b.start_time);
                json!({
                    "index": b.index,
                    "from_height": b.index.saturating_mul(size).max(1),
                    "to_height": b.bucket.last_height,
                    "blocks": b.bucket.blocks,
                    "first_time": b.bucket.first_time,
                    "last_time": b.bucket.last_time,
                    "seconds": seconds,
                    "work": b.work.to_string(),
                    "hashes_per_second": decimal3(wide(b.work), U512::from(seconds)),
                    "difficulty": self.difficulty(b.bucket.last_bits),
                    "txs": b.bucket.txs,
                    "sigs": b.bucket.sigs,
                })
            })
            .collect();
        Ok(json!({
            "tip": { "height": tip.height, "hash": tip.header.hash().to_string(), "time": tip.header.time },
            "target_spacing": self.params.target_spacing,
            "requested": requested,
            "window": n,
            "hashrate": rate(snap, tip, n)?.map(|r| r.json()),
            "difficulty": self.difficulty(tip.header.bits),
            "chain_work": tip.chain_work.to_string(),
            "recent": recent,
            "intervals": {
                "count": count,
                "mean": if count > 0 { Some(total / count) } else { None },
                "median": sorted.get(sorted.len().saturating_sub(1) / 2),
                "min": sorted.first(),
                "max": sorted.last(),
                "buckets": buckets,
            },
            "history": {
                "bucket_blocks": size,
                "days": snap.bucket_count()?,
                "buckets": history,
            },
        }))
    }

    /// `GET /api/network?window=`: how the blocks of the window (one of [`WINDOWS`], default 120)
    /// and of each of the newest [`HISTORY_DAYS`] days were spread over payout addresses, the
    /// reorganisations this explorer followed, and what its node says about the addresses it knows.
    /// A block counts for the address that received the largest output of its coinbase
    /// ([`crate::index::payout_of`]). The index's figures are cached per tip; the node's counts are
    /// asked for at most every [`NODE_ADDRESSES_EVERY`].
    pub fn network_json(&self, window: Option<u32>) -> Result<Value> {
        let requested = check_window(window)?;
        let snap = self.index.snapshot()?;
        let Some(tip) = snap.tip_row()? else {
            return Ok(json!({
                "tip": null, "window": 0, "requested": requested, "nodes": self.nodes_json(),
            }));
        };
        let hash = tip.header.hash();
        let mut v = self.insight_cached((hash, NETWORK_WINDOW_KEY + requested), || {
            let days = self.insight_cached((hash, NETWORK_DAYS_KEY), || self.days_from(&snap))?;
            let n = requested.min(tip.height);
            let from = tip.height - n + 1;
            let mut miners = self.spread_of(&snap, from, tip.height, u64::from(n), true)?;
            ltr_rpc::json::set(&mut miners, "from_height", json!(from));
            ltr_rpc::json::set(&mut miners, "to_height", json!(tip.height));
            Ok(json!({
                "tip": { "height": tip.height, "hash": hash.to_string(), "time": tip.header.time },
                "requested": requested,
                "window": n,
                "miners": miners,
                "history": days,
            }))
        })?;
        // Not kept with the tip: the log is this explorer's history, and a tip seen again after a
        // reorganisation has more of it than when it was first seen. A few rows, read each time.
        ltr_rpc::json::set(
            &mut v,
            "reorgs",
            self.reorgs_from(&snap, Some(NETWORK_REORGS))?,
        );
        ltr_rpc::json::set(&mut v, "nodes", self.nodes_json());
        Ok(v)
    }

    /// `make()`'s answer, kept for the tip in `key` (the insight cache).
    fn insight_cached(
        &self,
        key: (BlockHash, u32),
        make: impl FnOnce() -> Result<Value>,
    ) -> Result<Value> {
        if let Some(v) = self
            .insight_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Ok((*v).clone());
        }
        let v = make()?;
        self.insight_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(key, Arc::new(v.clone()));
        Ok(v)
    }

    /// The payout spread of each of the newest [`HISTORY_DAYS`] day buckets, with the bucket's
    /// span as `/api/mining` gives it.
    fn days_from(&self, snap: &Snapshot) -> Result<Value> {
        let size = bucket_blocks(self.params);
        let mut buckets = Vec::new();
        for b in snap.buckets(HISTORY_DAYS)? {
            let from = b.index.saturating_mul(size).max(1);
            let mut day = self.spread_of(
                snap,
                from,
                b.bucket.last_height,
                u64::from(b.bucket.blocks),
                false,
            )?;
            for (k, v) in [
                ("index", json!(b.index)),
                ("from_height", json!(from)),
                ("to_height", json!(b.bucket.last_height)),
                ("first_time", json!(b.bucket.first_time)),
                ("last_time", json!(b.bucket.last_time)),
            ] {
                ltr_rpc::json::set(&mut day, k, v);
            }
            buckets.push(day);
        }
        Ok(json!({
            "bucket_blocks": size,
            "days": snap.bucket_count()?,
            "buckets": buckets,
        }))
    }

    /// How `blocks` blocks, the ones from height `from` to `to`, were spread over payout
    /// addresses: `blocks`, `unattributed` (blocks whose coinbase paid no spendable output),
    /// `addresses` (how many received a block), `largest_share` (three places, rounded down),
    /// and `half_count`, the fewest addresses that together found more than half of the blocks
    /// (`null` if no addresses do). With `with_top`, also the `top` [`TOP_PAYOUTS`] (`address`,
    /// `type`, `version`, `program`, `blocks`, `share`: of all `blocks`), equal counts in the
    /// order of their locks' bytes; the days leave it out, as the page never shows one.
    fn spread_of(
        &self,
        snap: &Snapshot,
        from: u32,
        to: u32,
        blocks: u64,
        with_top: bool,
    ) -> Result<Value> {
        let mut counts: HashMap<Vec<u8>, u64> = HashMap::new();
        snap.payouts(from, to, |_, lock| {
            if let Some(n) = counts.get_mut(lock) {
                *n += 1;
            } else {
                counts.insert(lock.to_vec(), 1);
            }
        })?;
        let mut rows: Vec<(&Vec<u8>, u64)> = counts.iter().map(|(l, n)| (l, *n)).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let attributed: u64 = rows.iter().map(|r| r.1).sum();
        let share = |n: u64| decimal3(U512::from(n), U512::from(blocks));
        let mut half = None;
        let mut sum = 0u64;
        for (i, (_, n)) in rows.iter().enumerate() {
            sum += n;
            if sum.saturating_mul(2) > blocks {
                half = Some(i + 1);
                break;
            }
        }
        let mut spread = json!({
            "blocks": blocks,
            "unattributed": blocks.saturating_sub(attributed),
            "addresses": rows.len(),
            "largest_share": share(rows.first().map_or(0, |r| r.1)),
            "half_count": half,
        });
        if with_top {
            let network = self.network();
            let next = snap.tip()?.map_or(0, |(h, _)| h.saturating_add(1));
            let rules = self.params.witness_rules(next);
            let mut top = Vec::new();
            for (lock, n) in rows.iter().take(TOP_PAYOUTS) {
                let l = ltr_rpc::json::lock_json(&decode_lock(lock)?, network, rules);
                top.push(json!({
                    "address": l.get("address").cloned().unwrap_or(Value::Null),
                    "type": l.get("type").cloned().unwrap_or(Value::Null),
                    "version": l.get("version").cloned().unwrap_or(Value::Null),
                    "program": l.get("program").cloned().unwrap_or(Value::Null),
                    "blocks": n,
                    "share": share(*n),
                }));
            }
            ltr_rpc::json::set(&mut spread, "top", Value::Array(top));
        }
        Ok(spread)
    }

    /// What the node says about the addresses it knows: `{available: true, known, tried,
    /// networks: {ipv4, ipv6, onion, i2p: {known, tried}}, fetched_at}`, or `{available: false,
    /// reason}`. These are counts from one node's address manager: `known` is what other nodes
    /// told it, unchecked, and `tried` the nodes it has itself connected to, a lower bound on
    /// the nodes that can be reached and no census. Asked for at most every
    /// [`NODE_ADDRESSES_EVERY`] (a failed attempt counts), by the request that finds the answer
    /// old; the others answer with what there is. When the operator hides the counts
    /// ([`Explorer::with_node_counts`]) the node is never asked and the reason is
    /// [`NODE_COUNTS_HIDDEN`].
    pub(crate) fn nodes_json(&self) -> Value {
        if !self.node_counts {
            return json!({ "available": false, "reason": NODE_COUNTS_HIDDEN });
        }
        self.refresh_node_addresses();
        let state = self
            .node_addresses
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match &state.last {
            Some((c, at)) => {
                let networks: serde_json::Map<String, Value> = c
                    .networks
                    .iter()
                    .map(|(n, known, tried)| {
                        ((*n).to_owned(), json!({ "known": known, "tried": tried }))
                    })
                    .collect();
                json!({
                    "available": true,
                    "known": c.known,
                    "tried": c.tried,
                    "networks": networks,
                    "fetched_at": at,
                })
            }
            None => json!({
                "available": false,
                "reason": state.problem.as_deref().unwrap_or("the node has not answered yet"),
            }),
        }
    }

    fn refresh_node_addresses(&self) {
        {
            let mut state = self
                .node_addresses
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state
                .attempt
                .is_some_and(|at| at.elapsed() < NODE_ADDRESSES_EVERY)
            {
                return;
            }
            // One request fetches; the others answer with what there is.
            if self
                .node_addresses_fetching
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return;
            }
            state.attempt = Some(Instant::now());
        }
        let answer = self.node.address_counts();
        self.node_addresses_fetching.store(false, Ordering::Release);
        let mut state = self
            .node_addresses
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match answer {
            Ok(Some(counts)) => {
                state.last = Some((counts, crate::sync::unix_now()));
                state.problem = None;
            }
            Ok(None) => {
                state.last = None;
                state.problem = Some("the node runs no P2P service, so it has no addresses".into());
            }
            Err(e) => {
                tracing::warn!(error = %e, "gethealth failed");
                state.problem = Some(match e {
                    ExplorerError::Node(m) if m.contains("address counts") => m,
                    _ => "the node did not answer".into(),
                });
            }
        }
    }

    /// `GET /api/reorgs?limit=`: reorganisations this explorer followed, and a histogram of
    /// their depths over the kept log ([`REORG_DEPTH_BUCKETS`]), both from one snapshot.
    pub fn reorgs_json(&self, limit: Option<usize>) -> Result<Value> {
        self.reorgs_from(&self.index.snapshot()?, limit)
    }

    /// The reorganisation log's answer, all read from `snap`.
    pub fn reorgs_from(&self, snap: &Snapshot, limit: Option<usize>) -> Result<Value> {
        let limit = limit.unwrap_or(50).clamp(1, MAX_REORG_LIST);
        let (recorded, list) = snap.reorgs(limit)?;
        let (entries, counts) = snap.reorg_depths()?;
        let histogram: Vec<Value> = REORG_DEPTH_BUCKETS
            .iter()
            .zip(counts)
            .map(|((lo, hi), count)| json!({ "min": lo, "max": hi, "count": count }))
            .collect();
        let reorgs: Vec<Value> = list
            .iter()
            .map(|r| {
                json!({
                    "seq": r.seq,
                    "time": r.time,
                    "fork_height": r.fork_height,
                    "depth": r.depth,
                    "blocks": r.blocks.iter().map(|(h, hash, t)| json!({
                        "height": h, "hash": hash.to_string(), "time": t,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let deepest = list.iter().map(|r| r.depth).max().unwrap_or(0);
        Ok(json!({
            "recorded": recorded,
            "kept": crate::index::MAX_REORGS,
            "deepest_listed": deepest,
            "max_reorg": self.max_reorg(),
            "reorgs": reorgs,
            "histogram": { "entries": entries, "buckets": histogram },
        }))
    }

    /// `GET /api/outputs`: outputs by type, and signatures.
    pub fn outputs_json(&self) -> Result<Value> {
        self.outputs_from(&self.index.snapshot()?)
    }

    /// The output statistics, all read from `snap`. Versions 0x03 and 0x04 are named by their
    /// ADR 0016 meanings where the network has them active for the next block, as every lock is.
    pub fn outputs_from(&self, snap: &Snapshot) -> Result<Value> {
        let height = snap.tip()?.map(|t| t.0);
        let next = height.map_or(0, |h| h.saturating_add(1));
        let slh = self.params.slh_dsa_active(next);
        let tree = self.params.policy_tree_active(next);
        let mut classes = snap.out_stats()?;
        let always: &[u16] = if slh { &[1, 2, 3, 4, 0] } else { &[1, 2, 0] };
        for always in always {
            if !classes.iter().any(|(c, _)| c == always) {
                classes.push((*always, OutStats::default()));
            }
        }
        classes.sort_by_key(|(c, _)| match *c {
            1 => 0,
            2 => 1,
            3 if slh => 2,
            4 if slh => 3,
            5 if tree => 4,
            0 => 5,
            other => u32::from(other) + 6,
        });
        let mut total = OutStats::default();
        let mut rows = Vec::with_capacity(classes.len());
        for (class, s) in &classes {
            total.created = total.created.saturating_add(s.created);
            total.created_value = total.created_value.saturating_add(s.created_value);
            total.unspent = total.unspent.saturating_add(s.unspent);
            total.unspent_value = total.unspent_value.saturating_add(s.unspent_value);
            let spent = |a: u64, b: u64| a.saturating_sub(b);
            // A data carrier is never spent either: it is unspendable ([LOCK-1]).
            let (spent_count, spent_value) = if *class == 0 {
                (0, 0)
            } else {
                (
                    spent(s.created, s.unspent),
                    spent(s.created_value, s.unspent_value),
                )
            };
            rows.push(json!({
                "version": (*class != CLASS_MALFORMED).then_some(*class),
                "type": type_name(*class, slh, tree),
                "created": pair(s.created, s.created_value),
                "unspent": pair(s.unspent, s.unspent_value),
                "spent": pair(spent_count, spent_value),
            }));
        }
        let t = snap.totals()?;
        Ok(json!({
            "height": height,
            "slh_dsa_active": slh,
            "classes": rows,
            "total": {
                "created": pair(total.created, total.created_value),
                "unspent": pair(total.unspent, total.unspent_value),
            },
            "txs": t.txs,
            "inputs": t.inputs,
            "signatures": t.sigs,
        }))
    }
}

/// How often the node's UTXO set is compared at most, by default.
pub const DEFAULT_NODE_UTXO_CHECK: Duration = Duration::from_secs(600);

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::index::Index;
    use crate::node::NodeClient;
    use ltr_primitives::Network;

    #[test]
    fn the_most_that_can_ever_be_issued_is_the_specs_figure_said_once() {
        // [SUBSIDY-1]'s totals already leave out the free period and the genesis block. The
        // supply page shows that one figure: it once also showed an "all eras" total (the same
        // number) and said it included block 0's subsidy.
        for (network, most) in [
            (Network::Main, 2_097_839_472_700_000u64),
            (Network::Devnet, 2_099_999_472_700_000),
            (Network::Regtest, 2_099_994_997_690_000),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let p = ltr_consensus::params(network);
            let index = Index::open(&dir.path().join("i.redb"), p).unwrap();
            let client = ltr_rpc::client::Client::with_user(
                "http://127.0.0.1:9/",
                "u",
                "p",
                Duration::from_secs(1),
            );
            let ex = Explorer::new(p, index, NodeClient::new(client)).with_node_utxo_check(None);
            let schedule = ex.supply_json().unwrap()["schedule"].clone();
            assert_eq!(schedule["most_ever"], most, "{network:?}");
            assert!(schedule.get("total").is_none(), "{network:?}");
            assert!(schedule.get("genesis_subsidy").is_none(), "{network:?}");
        }
    }

    #[test]
    fn versions_3_and_4_are_named_where_adr_0016_is_active() {
        assert_eq!(type_name(3, true, false), "p2slh");
        assert_eq!(type_name(4, true, false), "p2hyb");
        assert_eq!(type_name(3, false, false), "reserved");
        assert_eq!(type_name(4, false, false), "reserved");
        assert_eq!(type_name(5, true, false), "reserved");
        assert_eq!(type_name(CLASS_MALFORMED, true, true), "malformed");
    }

    #[test]
    fn version_5_is_named_where_policy_trees_are_active() {
        // covers: [PT-TREE] [ADDR-1] (the address kind's own name)
        assert_eq!(type_name(5, false, true), "p2pt");
        assert_eq!(
            type_name(5, true, true),
            ltr_primitives::AddressKind::PolicyTree.name()
        );
        assert_eq!(type_name(5, true, false), "reserved");
        assert_eq!(type_name(6, true, true), "reserved");
    }

    fn brute(params: &Params, height: u32) -> u64 {
        (1..=height).map(|h| params.subsidy(h).units()).sum()
    }

    #[test]
    fn scheduled_issuance_is_the_sum_of_the_subsidies() {
        for network in [Network::Main, Network::Devnet, Network::Regtest] {
            let p = ltr_consensus::params(network);
            for h in [0, 1, 2, 100, 4_319, 4_320, 4_321, 4_400, 10_000] {
                assert_eq!(scheduled_issuance(p, h), brute(p, h), "{network:?} {h}");
            }
            // Over all eras: the schedule's total, which already leaves out block 0, which the
            // genesis block does not pay.
            assert_eq!(
                scheduled_issuance(p, u32::MAX),
                p.total_supply(),
                "{network:?}"
            );
        }
        // Across a halving, where brute force is still cheap (regtest halves every 210,000).
        let r = ltr_consensus::params(Network::Regtest);
        for h in [209_999, 210_000, 210_001, 420_000] {
            assert_eq!(scheduled_issuance(r, h), brute(r, h), "{h}");
        }
        // Main: the free period issues nothing.
        let m = ltr_consensus::params(Network::Main);
        assert_eq!(scheduled_issuance(m, 4_320), 0);
        assert_eq!(scheduled_issuance(m, 4_321), 5 * ltr_primitives::COIN);
    }

    /// The first height above `tip` whose subsidy, by [`Params::subsidy`], differs from the one
    /// before it, outside the launch's free period: found by walking, not by formula.
    fn next_change_by_walking(p: &Params, tip: u32) -> Option<u32> {
        (tip.saturating_add(1)..=tip.saturating_add(p.halving_interval).min(u32::MAX - 1))
            .find(|h| *h > p.launch_free_blocks + 1 && p.subsidy(*h) != p.subsidy(h - 1))
    }

    #[test]
    fn the_halving_countdown_follows_the_subsidy_rules() {
        // Regtest: no free period, a halving every 210,000 blocks. The next halving is where the
        // subsidy actually changes, and its subsidies are the rules' own.
        let r = ltr_consensus::params(Network::Regtest);
        for tip in [0u32, 1, 102, 209_998, 209_999, 210_000, 300_000] {
            let c = halving_countdown(r, tip, 1_000);
            let next = &c["next_halving"];
            let h = u32::try_from(next["height"].as_u64().unwrap()).unwrap();
            assert_eq!(Some(h), next_change_by_walking(r, tip), "{tip}");
            assert_eq!(next["blocks_left"], h - tip, "{tip}");
            assert_eq!(next["subsidy_before"], r.subsidy(h - 1).units());
            assert_eq!(next["subsidy_after"], r.subsidy(h).units());
            assert_eq!(
                next["subsidy_after"].as_u64().unwrap() * 2,
                next["subsidy_before"].as_u64().unwrap()
            );
            assert_eq!(
                next["estimated_time"],
                1_000 + u64::from(h - tip) * r.target_spacing,
                "{tip}"
            );
            assert_eq!(next["estimate"], true);
            assert_eq!(c["launch_period"], Value::Null, "regtest has none");
        }
        let c = halving_countdown(r, 209_999, 1_000);
        assert_eq!(
            (
                &c["next_halving"]["height"],
                &c["next_halving"]["blocks_left"]
            ),
            (&json!(210_000), &json!(1))
        );
        assert_eq!(c["next_halving"]["number"], 1);
        // At the boundary itself the halving has happened: the next one is an era later.
        let c = halving_countdown(r, 210_000, 1_000);
        assert_eq!(c["next_halving"]["height"], 420_000);
        assert_eq!(c["next_halving"]["number"], 2);
        // Once the subsidy is 0 there is nothing left to halve.
        let zero_era = (0..64u32).find(|e| r.initial_subsidy >> e == 0).unwrap();
        let c = halving_countdown(r, zero_era * r.halving_interval, 1_000);
        assert_eq!(c["next_halving"], Value::Null);
        let c = halving_countdown(r, (zero_era - 1) * r.halving_interval, 1_000);
        assert_eq!(c["next_halving"]["subsidy_after"], 0);
        assert_eq!(c["next_halving"]["subsidy_before"], 1);
    }

    #[test]
    fn the_countdown_knows_the_launch_free_period() {
        // Main (ADR 0013): blocks 1 to launch_free_blocks pay nothing; the first halving is still
        // at the halving interval, with the full subsidy before it.
        let m = ltr_consensus::params(Network::Main);
        let free = m.launch_free_blocks;
        assert!(free > 0);
        let c = halving_countdown(m, 0, 50);
        let l = &c["launch_period"];
        assert_eq!(l["last_free_height"], free);
        assert_eq!(l["first_paid_height"], free + 1);
        assert_eq!(l["ended"], false);
        assert_eq!(l["blocks_left"], free + 1);
        assert_eq!(l["first_subsidy"], m.subsidy(free + 1).units());
        assert_eq!(
            m.subsidy(free).units(),
            0,
            "the last free block pays nothing"
        );
        assert!(m.subsidy(free + 1).units() > 0);
        assert_eq!(
            l["estimated_time"],
            50 + u64::from(free + 1) * m.target_spacing
        );
        let next = &c["next_halving"];
        assert_eq!(next["height"], m.halving_interval);
        assert_eq!(next["subsidy_before"], m.initial_subsidy);
        assert_eq!(next["subsidy_after"], m.initial_subsidy / 2);
        assert_eq!(
            Some(m.halving_interval),
            next_change_by_walking(m, free + 1)
        );
        // With the last free block at the tip, one block to go; once that one is in, ended.
        let c = halving_countdown(m, free - 1, 50);
        assert_eq!(c["launch_period"]["blocks_left"], 2);
        let c = halving_countdown(m, free, 50);
        assert_eq!(c["launch_period"]["blocks_left"], 1);
        assert_eq!(c["launch_period"]["ended"], false);
        let c = halving_countdown(m, free + 1, 50);
        assert_eq!(c["launch_period"]["ended"], true);
        assert_eq!(c["launch_period"]["blocks_left"], 0);
        assert_eq!(c["launch_period"]["estimated_time"], Value::Null);
        // Devnet has no free period.
        let d = ltr_consensus::params(Network::Devnet);
        assert_eq!(halving_countdown(d, 10, 0)["launch_period"], Value::Null);
    }

    #[test]
    fn decimals_are_exact() {
        assert_eq!(decimal3(U512::from(1u8), U512::from(3u8)), "0.333");
        assert_eq!(decimal3(U512::from(7u8), U512::from(2u8)), "3.500");
        assert_eq!(decimal3(U512::from(7u8), U512::ZERO), "0.000");
    }

    #[test]
    fn interval_buckets_cover_every_interval_once() {
        let b = interval_buckets(600);
        for i in [
            -5i64, 0, 1, 150, 151, 300, 301, 600, 601, 1200, 1201, 2400, 2401, 99_999,
        ] {
            let n = b
                .iter()
                .filter(|(_, lo, hi)| lo.is_none_or(|l| i >= l) && hi.is_none_or(|h| i <= h))
                .count();
            assert_eq!(n, 1, "{i}");
        }
    }
}
