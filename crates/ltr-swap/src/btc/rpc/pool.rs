//! The mempool of an own `bitcoind`, by what it pays.
//!
//! Bitcoin Core has no index of the scripts that its mempool pays, so each transaction is read once, many in
//! one request, and what it pays is kept while it waits: for every swap, not for one.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher as _, RandomState};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::BitcoindRpc;
use super::scan::lock;
use crate::btc::source::BitcoinSource as _;
use crate::btc::tx::{OutPoint, txid_from_hex, txid_to_hex};
use crate::chain::ChainTip;
use crate::error::Result;

/// Transactions read in one request ([`super::BITCOIND_MAX_BODY`]).
const BATCH: usize = 64;
/// A list of more transactions than this (a megabyte and more on the main network) is used again for
/// [`POOL_KEPT`]: a transaction needs that long to get around anyway.
const SMALL_POOL: usize = if cfg!(test) { 100 } else { 1_000 };
const POOL_KEPT: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 5_000 });

/// What the client keeps of the node's mempool.
#[derive(Default)]
pub(super) struct Pool {
    /// Makes a script's number: nobody else can find two scripts with the same one.
    keys: RandomState,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    /// When the node was asked for the list, and its tip before that.
    listed: Option<(Instant, ChainTip)>,
    /// The outputs of each transaction: the number of the script, and the value.
    txs: HashMap<[u8; 32], Vec<(u64, u64)>>,
}

impl BitcoindRpc {
    /// The outputs that the mempool pays to `script_pubkey`, with their values, and the chain's tip before it was
    /// listed: as long as that is in the chain, no transaction can have come back from a block since.
    pub(super) fn pool_pays(
        &self,
        script_pubkey: &[u8],
    ) -> Result<(Vec<(OutPoint, u64)>, ChainTip)> {
        let number = self.pool.keys.hash_one(script_pubkey);
        let mut kept = lock(&self.pool.kept);
        let at = self.read_pool(&mut kept)?;
        let mut out = Vec::new();
        for (txid, outputs) in &kept.txs {
            let pays = (0u32..).zip(outputs).filter(|(_, (n, _))| *n == number);
            out.extend(pays.map(|(vout, (_, value))| (OutPoint { txid: *txid, vout }, *value)));
        }
        Ok((out, at))
    }

    /// The next question lists the mempool again.
    pub(super) fn pool_changed(&self) {
        lock(&self.pool.kept).listed = None;
    }

    /// Bring `kept` up to the node's list: what is new is read, what is gone is dropped. The tip before that.
    fn read_pool(&self, kept: &mut Kept) -> Result<ChainTip> {
        let now = Instant::now();
        if kept.txs.len() > SMALL_POOL
            && let Some((listed, at)) = &kept.listed
            && now.duration_since(*listed) < POOL_KEPT
        {
            return Ok(*at);
        }
        let at = self.tip()?;
        let list = self.call("getrawmempool", json!([]))?;
        let list = list.as_array().ok_or_else(|| self.err("no mempool"))?;
        let ids = list.iter().map(|id| {
            let id = id.as_str().ok_or_else(|| self.err("bad mempool"))?;
            txid_from_hex(id)
        });
        let ids: HashSet<[u8; 32]> = ids.collect::<Result<_>>()?;
        kept.txs.retain(|txid, _| ids.contains(txid));
        let new = ids.into_iter().filter(|t| !kept.txs.contains_key(t));
        let new: Vec<[u8; 32]> = new.collect();
        for some in new.chunks(BATCH) {
            let asked = some.iter().map(|t| json!([txid_to_hex(t), false]));
            let answers = self.rpc.batch("getrawtransaction", asked.collect())?;
            for (txid, answer) in some.iter().zip(answers) {
                // (Gone since: mined or replaced.)
                if let Some(raw) = self.known(answer)? {
                    let outputs = self.raw_tx(&raw)?.outputs.into_iter();
                    let numbers = outputs
                        .map(|o| (self.pool.keys.hash_one(o.script_pubkey.as_slice()), o.value));
                    kept.txs.insert(*txid, numbers.collect());
                }
            }
        }
        kept.listed = Some((now, at));
        Ok(at)
    }

    /// What spends each of `outpoints` in the mempool.
    pub(super) fn pool_spends(&self, outpoints: &[OutPoint]) -> Result<Vec<Option<[u8; 32]>>> {
        if outpoints.is_empty() {
            return Ok(Vec::new());
        }
        let asked = outpoints.iter();
        let asked: Vec<_> = asked
            .map(|o| json!({"txid": o.txid_hex(), "vout": o.vout}))
            .collect();
        let answer = self.call("gettxspendingprevout", json!([asked]))?;
        let answer = answer.as_array().filter(|a| a.len() == outpoints.len());
        answer
            .ok_or_else(|| self.err("does not say what its mempool spends"))?
            .iter()
            .map(|o| {
                let by = o.get("spendingtxid").and_then(Value::as_str);
                by.map(txid_from_hex).transpose()
            })
            .collect()
    }
}
