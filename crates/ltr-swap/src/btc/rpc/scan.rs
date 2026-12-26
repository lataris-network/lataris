//! What the blocks of an own `bitcoind` show of one script, through its compact block filters
//! (`scanblocks`, `-blockfilterindex=1`).
//!
//! The filters cover the scripts that a block pays and those that it spends from: a scan from a script's
//! first possible block shows all of it, spent or not. What was read is kept, so the next question reads the
//! new blocks only. A scan passes over a block whose filter is not there yet without a word: the filters have
//! to reach the chain's tip first.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{BitcoindRpc, each_tx};
use crate::btc::source::{BitcoinSource as _, ScriptUtxo};
use crate::btc::tx::{OutPoint, Tx};
use crate::chain::ChainTip;
use crate::error::{Result, SwapError};

/// Blocks that one `scanblocks` covers: few enough for an answer within the client's time, and for other
/// questions to get their turn between two of them.
const SCAN_BLOCKS: u64 = 2_016;
/// How long the filters may be behind the tip, or somebody else's scan take, before a question fails.
const SCAN_WAIT: Duration = Duration::from_secs(5);
const SCAN_PAUSE: Duration = Duration::from_millis(50);
/// Most scripts kept.
const KEPT_SCRIPTS: usize = 1_000;

/// `m`, whatever a thread that held it before did.
pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the client keeps of its scans.
pub(super) struct Scans {
    /// [`SCAN_WAIT`]; the tests choose it.
    wait: Duration,
    /// By script.
    seen: Mutex<BTreeMap<Vec<u8>, Seen>>,
    /// The first block whose median time past is not before a time.
    first: Mutex<BTreeMap<u64, u64>>,
    /// The node makes one scan at a time.
    turn: Mutex<()>,
}

impl Default for Scans {
    fn default() -> Self {
        Self {
            wait: SCAN_WAIT,
            seen: Mutex::default(),
            first: Mutex::default(),
            turn: Mutex::default(),
        }
    }
}

/// What the blocks show of one script.
#[derive(Clone, Debug, Default)]
pub(super) struct Seen {
    /// The first block looked at.
    from: u64,
    /// The first block not looked at yet, and the hash of the one before it.
    next: u64,
    last: [u8; 32],
    /// The script's outputs: the value, and the height of the block.
    paid: BTreeMap<OutPoint, (u64, u64)>,
    /// The transactions that spent them.
    spent: BTreeMap<OutPoint, [u8; 32]>,
    /// All of these transactions, the oldest first.
    txids: Vec<[u8; 32]>,
}

/// What the chain shows of one script.
pub(super) struct Shown {
    /// The outputs that no block spends, each with what spends it in the mempool.
    pub(super) open: Vec<(ScriptUtxo, Option<[u8; 32]>)>,
    /// The transactions of the blocks, the oldest first.
    pub(super) mined: Vec<[u8; 32]>,
}

impl Seen {
    /// Take in `tx`, in the block at `height`.
    fn add(&mut self, tx: &Tx, script_pubkey: &[u8], height: u64) {
        let spends = tx.inputs.iter().map(|i| i.prevout);
        let spends: Vec<_> = spends.filter(|o| self.paid.contains_key(o)).collect();
        let mut pays = (0u32..)
            .zip(&tx.outputs)
            .filter(|(_, o)| o.script_pubkey == script_pubkey)
            .peekable();
        if spends.is_empty() && pays.peek().is_none() {
            return;
        }
        let txid = tx.txid();
        self.txids.push(txid);
        self.spent.extend(spends.into_iter().map(|o| (o, txid)));
        self.paid
            .extend(pays.map(|(vout, o)| (OutPoint { txid, vout }, (o.value, height))));
    }
}

impl BitcoindRpc {
    /// What the mempool and the blocks show of `script_pubkey`, but for blocks whose median time past is
    /// before `since`.
    pub(super) fn shown(&self, script_pubkey: &[u8], since: u64) -> Result<Shown> {
        // The mempool first: what is mined in between is in the blocks then.
        let (pool, listed_at) = self.pool_pays(script_pubkey)?;
        let tip = self.tip()?;
        let seen = self.blocks_of(script_pubkey, self.first_block(since, &tip)?, &tip)?;
        if self.block_hash(listed_at.height)? != listed_at.hash {
            // What was in a block may be back in the mempool, and is in neither.
            self.pool_changed();
            return Err(self.err("its chain changed since its mempool was read"));
        }
        let mined = seen.paid.iter().map(|(op, (v, h))| (*op, *v, Some(*h)));
        let mined = mined.filter(|(op, ..)| !seen.spent.contains_key(op));
        let waiting = pool.into_iter().map(|(op, value)| (op, value, None));
        let waiting = waiting.filter(|(op, ..)| !seen.paid.contains_key(op));
        let open: Vec<ScriptUtxo> = mined
            .chain(waiting)
            .map(|(outpoint, value, height)| ScriptUtxo {
                outpoint,
                value,
                height,
            })
            .collect();
        let outpoints: Vec<_> = open.iter().map(|u| u.outpoint).collect();
        let by = self.pool_spends(&outpoints)?;
        Ok(Shown {
            open: open.into_iter().zip(by).collect(),
            mined: seen.txids,
        })
    }

    /// The first block whose median time past, which never falls along a chain, is not before `since`; the
    /// tip if there is none yet.
    fn first_block(&self, since: u64, tip: &ChainTip) -> Result<u64> {
        if since == 0 {
            return Ok(0);
        }
        if tip.mtp < since {
            return Ok(tip.height);
        }
        if let Some(height) = lock(&self.scans_kept.first).get(&since) {
            return Ok(*height);
        }
        let (mut low, mut high) = (0, tip.height);
        while low < high {
            let mid = low.midpoint(high);
            let hash = self.call("getblockhash", json!([mid]))?;
            let header = self.call("getblockheader", json!([hash, true]))?;
            if self.u64_field(&header, "mediantime")? >= since {
                high = mid;
            } else {
                low = mid.saturating_add(1);
            }
        }
        let mut first = lock(&self.scans_kept.first);
        if first.len() >= KEPT_SCRIPTS {
            first.clear();
        }
        first.insert(since, high);
        Ok(high)
    }

    /// Everything the blocks from `from` to `tip` show of `script_pubkey`.
    fn blocks_of(&self, script_pubkey: &[u8], from: u64, tip: &ChainTip) -> Result<Seen> {
        let from = from.min(tip.height);
        let end = tip.height.saturating_add(1);
        let kept = lock(&self.scans_kept.seen).get(script_pubkey).cloned();
        let mut seen = match kept {
            // Still in the chain.
            Some(s)
                if s.from <= from
                    && s.next <= end
                    && self.block_hash(s.next.saturating_sub(1))? == s.last =>
            {
                s
            }
            _ => Seen {
                from,
                next: from,
                ..Seen::default()
            },
        };
        if seen.next < end {
            self.filters_reach(tip.height)?;
        }
        while seen.next < end {
            let to = seen
                .next
                .saturating_add(SCAN_BLOCKS)
                .min(end)
                .saturating_sub(1);
            let last = self.block_hash(to)?;
            for hash in self.scan(script_pubkey, seen.next, to)? {
                let height = self.height_of(&hash)?;
                let raw = self.call("getblock", json!([hash, 0]))?;
                let bytes = hex::decode(raw.as_str().ok_or_else(|| self.err("bad block"))?)
                    .map_err(|_| self.err("bad block"))?;
                each_tx(&bytes, |tx| seen.add(tx, script_pubkey, height))?;
            }
            // (With the tip of before still there, so are all blocks below it, and the filters that reached it.)
            if self.block_hash(to)? != last || self.block_hash(tip.height)? != tip.hash {
                return Err(self.err("its chain changed while it was read"));
            }
            seen.next = to.saturating_add(1);
            seen.last = last;
            let mut all = lock(&self.scans_kept.seen);
            if all.len() >= KEPT_SCRIPTS && !all.contains_key(script_pubkey) {
                all.clear();
            }
            all.insert(script_pubkey.to_vec(), seen.clone());
        }
        Ok(seen)
    }

    /// What spent `outpoint`, an output with `script_pubkey` in the block at `height`, in a block; an error if
    /// that is not found.
    pub(super) fn spent_by(
        &self,
        outpoint: &OutPoint,
        script_pubkey: &[u8],
        height: u64,
    ) -> Result<[u8; 32]> {
        let seen = self.blocks_of(script_pubkey, height, &self.tip()?)?;
        seen.spent.get(outpoint).copied().ok_or_else(|| {
            // Looked for from the start the next time.
            lock(&self.scans_kept.seen).remove(script_pubkey);
            self.err("an output is spent, but what spent it was not found")
        })
    }

    /// Wait until the block filters reach `height`.
    fn filters_reach(&self, height: u64) -> Result<()> {
        const INDEX: &str = "basic block filter index";
        let started = Instant::now();
        loop {
            let info = self.call("getindexinfo", json!([INDEX]))?;
            let index = info
                .get(INDEX)
                .ok_or_else(|| self.err("has no block filters (blockfilterindex=1)"))?;
            let at = self.u64_field(index, "best_block_height")?;
            if at >= height {
                return Ok(());
            }
            let building = index.get("synced").and_then(Value::as_bool) == Some(false);
            if building || started.elapsed() >= self.scans_kept.wait {
                return Err(self.err(&format!(
                    "its block filters reach height {at} of {height}: what they do not cover is not known"
                )));
            }
            std::thread::sleep(SCAN_PAUSE);
        }
    }

    /// The hashes of the blocks `from` to `to` that may pay `script_pubkey` or spend from it, the lowest first.
    fn scan(&self, script_pubkey: &[u8], from: u64, to: u64) -> Result<Vec<String>> {
        let _turn = lock(&self.scans_kept.turn);
        let script = format!("raw({})", hex::encode(script_pubkey));
        let started = Instant::now();
        let answer = loop {
            match self.call_raw("scanblocks", json!(["start", [script], from, to]))? {
                Ok(v) => break v,
                Err((-8, m))
                    if m.contains("in progress") && started.elapsed() < self.scans_kept.wait =>
                {
                    std::thread::sleep(SCAN_PAUSE);
                }
                Err((code, m)) => return Err(self.err(&format!("scanblocks: {code} {m}"))),
            }
        };
        if answer.get("completed").and_then(Value::as_bool) == Some(false) {
            return Err(self.err("a scan of its blocks was stopped"));
        }
        answer
            .get("relevant_blocks")
            .and_then(Value::as_array)
            .ok_or_else(|| self.err("no relevant_blocks"))?
            .iter()
            .map(|h| h.as_str().map(str::to_string))
            .collect::<Option<_>>()
            .ok_or_else(|| SwapError::Decode("block hash".into()))
    }
}

#[cfg(test)]
mod tests;
