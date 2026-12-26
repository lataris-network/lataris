//! The main chain over a full node's RPC (`docs/RPC.md`): `getblockheader`, `getblockhash`, `getblock`,
//! `getblocktemplate`, `submitblock`, `getblockchaininfo` and `getconnectioncount`, which the RPC role `mining` covers.
//! How a call travels is the caller's ([`RpcCall`]), so this crate needs neither the node nor its HTTP client.
//!
//! The node's `getblockheader` gives a header's own fields; what its *child* must carry (§5.7, rule 2) is computed
//! here with the chain's own code: [DIFF-1]'s bits from the anchor, [POW-2]'s key from the header's own ancestor. A
//! wrong value would make a valid share invalid and its sender a wrongdoer, so whatever could have changed between two
//! calls (a reorganisation of the main chain) is asked again before the answer is used.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use ltr_consensus::Params;
use ltr_consensus::asert::{Anchor, next_bits};
use ltr_consensus::params::MTP_WINDOW;
use ltr_consensus::validation::median_time_past;
use ltr_json::ClientError;
use ltr_json::error::{INVALID_ADDRESS_OR_KEY, P2P_DISABLED};
use ltr_primitives::{Block, BlockHash, BlockHeader, Encode, Transaction, decode};
use serde_json::{Value, json};

use crate::chain::{MainParent, MainView, is_whole};
use crate::main_chain::{MainChain, MainError, MainState, MainTemplate, MainTip, Submitted};
use crate::params::{ChainParams, StartBlock};

/// One JSON-RPC call to a node.
pub trait RpcCall: Send + Sync {
    /// The result of `method`, or the node's error.
    fn call(&self, method: &str, params: Value) -> Result<Value, ClientError>;
}

/// How many main parents are remembered: more than the three windows of a store span, 4,320 main blocks on the testnet.
const MAX_KNOWN: usize = 8_192;

/// How far a side branch is walked back to the active chain. Every step of it is a block's work on main.
const MAX_WALK: u32 = 10_000;

#[derive(Default)]
struct Known {
    parents: HashMap<BlockHash, MainParent>,
    order: VecDeque<BlockHash>,
}

/// The main chain of a node reached through `C`.
pub struct RpcMain<C> {
    rpc: C,
    params: &'static Params,
    start: Option<StartBlock>,
    known: Mutex<Known>,
    /// The node has shown this network's first block since it was reached last. It may be another node afterwards.
    is_ours: AtomicBool,
}

/// Headers of a branch the node does not have, by id.
type Branch = HashMap<BlockHash, Header>;

/// The fields of `getblockheader` used here.
#[derive(Clone, Copy, Debug)]
struct Header {
    height: u32,
    time: u64,
    mtp: u64,
    bits: u32,
    active: bool,
    prev: Option<BlockHash>,
}

fn bad(what: &str) -> MainError {
    MainError(format!("the node's answer has a bad {what}"))
}

fn uint(v: &Value, name: &str) -> Result<u64, MainError> {
    v.get(name).and_then(Value::as_u64).ok_or_else(|| bad(name))
}

fn text<'a>(v: &'a Value, name: &str) -> Result<&'a str, MainError> {
    v.get(name).and_then(Value::as_str).ok_or_else(|| bad(name))
}

fn hash(v: &Value, name: &str) -> Result<BlockHash, MainError> {
    text(v, name)?.parse().map_err(|_| bad(name))
}

fn bits(v: &Value) -> Result<u32, MainError> {
    u32::from_str_radix(text(v, "bits")?, 16).map_err(|_| bad("bits"))
}

impl Header {
    fn read(v: &Value) -> Result<Self, MainError> {
        let height = u32::try_from(uint(v, "height")?).map_err(|_| bad("height"))?;
        let confirmations = v
            .get("confirmations")
            .and_then(Value::as_i64)
            .ok_or_else(|| bad("confirmations"))?;
        Ok(Self {
            height,
            time: uint(v, "time")?,
            mtp: uint(v, "mediantime")?,
            bits: bits(v)?,
            active: confirmations > 0,
            prev: if height == 0 {
                None
            } else {
                Some(hash(v, "previousblockhash")?)
            },
        })
    }
}

/// Whether the node says it does not have what was asked for (as opposed to failing).
fn not_there(e: &ClientError) -> bool {
    matches!(e, ClientError::Rpc { code, .. } if *code == INVALID_ADDRESS_OR_KEY)
}

/// How much of a node's error is shown, in characters. It is said in the log and in every status that is written.
const SHOWN: usize = 300;

fn failed(method: &str, e: &ClientError) -> MainError {
    let mut text = e.to_string();
    if let Some((end, _)) = text.char_indices().nth(SHOWN) {
        text.truncate(end);
        text.push_str(" ...");
    }
    MainError(format!("{method}: {text}"))
}

impl<C: RpcCall> RpcMain<C> {
    /// The main chain with `params` of the node `rpc` reaches, for the share chain with the parameters `chain`: they name
    /// the main block it starts at, if there is one.
    pub fn new(rpc: C, params: &'static Params, chain: &ChainParams) -> Self {
        Self {
            rpc,
            params,
            start: chain.start,
            known: Mutex::new(Known::default()),
            is_ours: AtomicBool::new(false),
        }
    }

    /// One call to the node.
    fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let answer = self.rpc.call(method, params);
        if matches!(answer, Err(ClientError::Connection(_))) {
            self.is_ours.store(false, Ordering::Relaxed);
        }
        answer
    }

    /// An error unless the node is one of this network: the port may be another's node's, and what is mined on that one's
    /// chain is worth nothing in this pool.
    fn check_network(&self) -> Result<(), MainError> {
        if self.is_ours.load(Ordering::Relaxed) {
            return Ok(());
        }
        let first = self.active_at(0)?;
        if first != self.params.genesis_hash {
            return Err(MainError(format!(
                "the node is not one of the network {}: its first block is {first}",
                self.params.network.name()
            )));
        }
        self.is_ours.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn header(&self, id: &BlockHash) -> Result<Option<Header>, MainError> {
        match self.call("getblockheader", json!([id.to_string(), true])) {
            Ok(v) => Header::read(&v).map(Some),
            Err(e) if not_there(&e) => Ok(None),
            Err(e) => Err(failed("getblockheader", &e)),
        }
    }

    fn needed(&self, id: &BlockHash) -> Result<Header, MainError> {
        self.header(id)?
            .ok_or_else(|| MainError(format!("the node lost header {id}")))
    }

    /// [`Self::needed`], for a header of `branch` or one the node has.
    fn on_branch(&self, branch: &Branch, id: &BlockHash) -> Result<Header, MainError> {
        branch.get(id).map_or_else(|| self.needed(id), |h| Ok(*h))
    }

    fn active_at(&self, height: u32) -> Result<BlockHash, MainError> {
        let v = self
            .call("getblockhash", json!([height]))
            .map_err(|e| failed("getblockhash", &e))?;
        v.as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad("block hash"))
    }

    /// Whether `id`, a header the node has, is the block the share chain starts at or comes after it.
    fn is_after_start(&self, id: &BlockHash, own: &Header) -> Result<bool, MainError> {
        let Some(start) = self.start else {
            return Ok(true);
        };
        if own.height < start.height {
            return Ok(false);
        }
        self.has_start()?;
        // The start is on the active chain: whatever meets that chain above it comes after it.
        let mut h = *own;
        for _ in 0..=MAX_WALK {
            if h.active || h.height <= start.height {
                return Ok(h.active);
            }
            let prev = h.prev.ok_or_else(|| bad("previousblockhash"))?;
            h = self.needed(&prev)?;
        }
        Err(MainError(format!("{id} is too far from the active chain")))
    }

    /// An error unless the start is on the node's active chain. As long as it is not, as while the node is still behind,
    /// nothing can be said of what comes after it, and a share waits.
    fn has_start(&self) -> Result<(), MainError> {
        match self.start {
            Some(s) if self.active_at(s.height)? != s.id => Err(MainError(
                "the main block the share chain starts at is not on the node's chain".into(),
            )),
            _ => Ok(()),
        }
    }

    /// What the child of `id` must carry, for a header the node has or one of `branch`.
    fn work_out(
        &self,
        id: &BlockHash,
        own: &Header,
        branch: &Branch,
        after_start: bool,
    ) -> Result<MainParent, MainError> {
        let anchor_height = self.params.asert_anchor_height(own.height).min(own.height);
        let seed_height = self.params.seed_height(own.height.saturating_add(1));
        // The branch from `id` down to where it meets the active chain, noting the two ancestors wanted.
        let (mut at, mut h) = (*id, *own);
        let (mut anchor, mut seed) = (None, None);
        for _ in 0..=MAX_WALK {
            if h.height == anchor_height {
                anchor = Some(h);
            }
            if h.height == seed_height {
                seed = Some(at);
            }
            if h.active || (anchor.is_some() && seed.is_some()) {
                break;
            }
            at = h
                .prev
                .ok_or_else(|| MainError("a branch without a genesis".into()))?;
            h = self.on_branch(branch, &at)?;
        }
        let met = anchor.is_some() && seed.is_some();
        if !met && !h.active {
            return Err(MainError(format!("{id} is too far from the active chain")));
        }
        // Below the meeting point both chains are the same.
        let anchor = match anchor {
            Some(a) => a,
            None => self.needed(&self.active_at(anchor_height)?)?,
        };
        let child_seed = match seed {
            Some(s) => s,
            None => self.active_at(seed_height)?,
        };
        // The heights were read from the active chain: still the one the branch meets?
        if !met && !self.needed(&at)?.active {
            return Err(MainError("the main chain reorganised meanwhile".into()));
        }
        // [DIFF-1]: the first anchor, block 1, counts with the genesis bits.
        let anchor_bits = if anchor_height <= 1 {
            self.params.genesis.header.bits
        } else {
            anchor.bits
        };
        Ok(MainParent {
            height: own.height,
            mtp: own.mtp,
            child_bits: next_bits(
                self.params,
                own.height,
                own.time,
                Anchor {
                    time: anchor.time,
                    bits: anchor_bits,
                },
            ),
            child_seed,
            child_subsidy: self.params.subsidy(own.height.saturating_add(1)).units(),
            after_start,
        })
    }
}

impl<C: RpcCall> MainView for RpcMain<C> {
    /// `None` also when the node does not answer: the share waits, and nothing is held against it.
    fn main_parent(&self, id: &BlockHash) -> Option<MainParent> {
        MainChain::main_parent(self, id).ok().flatten()
    }
}

impl<C: RpcCall> MainChain for RpcMain<C> {
    fn tip(&self) -> Result<MainTip, MainError> {
        let v = self
            .call("getbestblockhash", json!([]))
            .map_err(|e| failed("getbestblockhash", &e))?;
        let hash: BlockHash = v
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad("block hash"))?;
        let header = self.needed(&hash)?;
        Ok(MainTip {
            hash,
            height: header.height,
            time: header.time,
        })
    }

    fn state(&self) -> Result<MainState, MainError> {
        let v = self
            .call("getblockchaininfo", json!([]))
            .map_err(|e| failed("getblockchaininfo", &e))?;
        let height = |name| u32::try_from(uint(&v, name)?).map_err(|_| bad(name));
        // A node without a network of its own, as on regtest, has no peers either.
        let peers = match self.call("getconnectioncount", json!([])) {
            Err(ClientError::Rpc { code, .. }) if code == P2P_DISABLED => Some(0),
            answer => answer
                .map_err(|e| failed("getconnectioncount", &e))?
                .as_u64(),
        };
        Ok(MainState {
            blocks: height("blocks")?,
            headers: height("headers")?,
            time: uint(&v, "time")?,
            peers: peers
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| bad("connection count"))?,
            first_download: (v.get("initialblockdownload"))
                .and_then(Value::as_bool)
                .ok_or_else(|| bad("initialblockdownload"))?,
        })
    }

    fn active(&self, from: u32, most: u32) -> Result<Vec<BlockHash>, MainError> {
        let mut out = Vec::new();
        for height in from..from.saturating_add(most) {
            match self.active_at(height) {
                Ok(id) => out.push(id),
                // The chain ends here, or the node fails: what there is will do.
                Err(e) if out.is_empty() => return Err(e),
                Err(_) => break,
            }
        }
        Ok(out)
    }

    fn main_parent(&self, id: &BlockHash) -> Result<Option<MainParent>, MainError> {
        // A header's child is fixed by the header and its ancestors, so an answer never changes.
        if let Some(p) = self.known().parents.get(id) {
            return Ok(Some(*p));
        }
        let Some(own) = self.header(id)? else {
            return Ok(None);
        };
        let after = self.is_after_start(id, &own)?;
        let p = self.work_out(id, &own, &Branch::new(), after)?;
        let mut known = self.known();
        if known.parents.insert(*id, p).is_none() {
            known.order.push_back(*id);
            if known.order.len() > MAX_KNOWN
                && let Some(old) = known.order.pop_front()
            {
                known.parents.remove(&old);
            }
        }
        Ok(Some(p))
    }

    fn headers(&self, id: &BlockHash, most: usize) -> Result<Vec<BlockHeader>, MainError> {
        let mut out: Vec<BlockHeader> = Vec::new();
        while out.len() < most {
            let want = out.last().map_or(*id, |h| h.prev_hash);
            let v = match self.call("getblockheader", json!([want.to_string(), false])) {
                Ok(v) => v,
                Err(e) if not_there(&e) => break,
                Err(e) => return Err(failed("getblockheader", &e)),
            };
            let header = v
                .as_str()
                .and_then(|s| hex::decode(s).ok())
                .and_then(|b| decode::<BlockHeader>(&b).ok())
                .filter(|h| h.hash() == want)
                .ok_or_else(|| bad("header"))?;
            out.push(header);
        }
        out.reverse();
        Ok(out)
    }

    fn branch(&self, headers: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError> {
        let Some(first) = headers.first() else {
            return Ok(None);
        };
        let Some(met) = self.header(&first.prev_hash)? else {
            return Ok(None);
        };
        // The times [BLK-7]'s median counts, the newest last: ten before the first header are enough.
        let mut times = vec![met.time];
        let mut at = met;
        while times.len() < MTP_WINDOW - 1
            && let Some(prev) = at.prev
        {
            at = self.needed(&prev)?;
            times.push(at.time);
        }
        times.reverse();
        let mut after = self.is_after_start(&first.prev_hash, &met)?;
        if !after {
            self.has_start()?;
        }
        let mut out = vec![self.work_out(&first.prev_hash, &met, &Branch::new(), after)?];
        let mut branch = Branch::new();
        let mut height = met.height;
        for h in headers {
            height = height.checked_add(1).ok_or_else(|| bad("height"))?;
            times.push(h.time);
            let own = Header {
                height,
                time: h.time,
                mtp: median_time_past(&times),
                bits: h.bits,
                active: false,
                prev: Some(h.prev_hash),
            };
            let id = h.hash();
            after |= self.start.is_some_and(|s| s.id == id);
            branch.insert(id, own);
            out.push(self.work_out(&id, &own, &branch, after)?);
        }
        Ok(Some(out))
    }

    fn block(&self, id: &BlockHash) -> Result<Option<Block>, MainError> {
        let v = match self.call("getblock", json!([id.to_string(), 0])) {
            Ok(v) => v,
            // Unknown, or known without its transactions (a header alone, or pruned).
            Err(ClientError::Rpc { .. }) => return Ok(None),
            Err(e) => return Err(failed("getblock", &e)),
        };
        let bytes = v
            .as_str()
            .and_then(|s| hex::decode(s).ok())
            .ok_or_else(|| bad("block"))?;
        let block = decode::<Block>(&bytes).map_err(|_| bad("block"))?;
        // One with other transactions would cost this node a peer that joins and is given it.
        if block.header.hash() == *id && is_whole(&block) {
            Ok(Some(block))
        } else {
            Err(bad("block"))
        }
    }

    fn template(&self, after: Option<&str>) -> Result<MainTemplate, MainError> {
        self.check_network()?;
        let request = after.map_or_else(|| json!([]), |id| json!([{ "longpollid": id }]));
        let v = self
            .call("getblocktemplate", request)
            .map_err(|e| failed("getblocktemplate", &e))?;
        let (network, ours) = (text(&v, "network")?, self.params.network.name());
        if network != ours {
            return Err(MainError(format!(
                "the node's template is for the network {network}, and this miner is on {ours}"
            )));
        }
        let parent = hash(&v, "previousblockhash")?;
        let main = MainChain::main_parent(self, &parent)?
            .ok_or_else(|| MainError("the node does not know its template's parent".into()))?;
        // The node and this computation must agree, or no share made here would be valid anywhere.
        if bits(&v)? != main.child_bits || hash(&v, "seed_hash")? != main.child_seed {
            return Err(MainError(
                "the node's template has other bits or another key than its chain gives".into(),
            ));
        }
        let mut txs = Vec::new();
        let mut value = Some(main.child_subsidy);
        for t in v
            .get("transactions")
            .and_then(Value::as_array)
            .ok_or_else(|| bad("transactions"))?
        {
            let bytes = hex::decode(text(t, "data")?).map_err(|_| bad("transactions"))?;
            let tx = decode::<Transaction>(&bytes).map_err(|_| bad("transactions"))?;
            let fee = uint(t, "fee")?;
            value = value.and_then(|v| v.checked_add(fee));
            txs.push((tx, fee));
        }
        // One more, and the main chain refuses every block made here; one less, and somebody's pay is lost.
        let coinbase_value = uint(&v, "coinbasevalue")?;
        if value != Some(coinbase_value) {
            return Err(MainError(format!(
                "the node's template pays {coinbase_value} units, and the subsidy with the fees of its transactions is {}",
                value.map_or_else(|| "too much".to_owned(), |v| v.to_string())
            )));
        }
        Ok(MainTemplate {
            parent,
            main,
            min_time: uint(&v, "mintime")?,
            coinbase_value,
            max_weight: uint(&v, "weightlimit")?,
            txs,
            id: text(&v, "longpollid")?.to_owned(),
        })
    }

    fn submit(&self, block: &Block) -> Result<Submitted, MainError> {
        let v = self
            .call("submitblock", json!([hex::encode(block.encode())]))
            .map_err(|e| failed("submitblock", &e))?;
        submitted(&v)
    }
}

/// Reads `submitblock`'s answer (`docs/RPC.md`). Only what is wrong for good is [`Submitted::Refused`]; after an answer
/// this code does not know, the block is handed in again.
fn submitted(v: &Value) -> Result<Submitted, MainError> {
    let Some(s) = v.as_str() else {
        return if v.is_null() {
            Ok(Submitted::Tip)
        } else {
            Err(bad("submitblock result"))
        };
    };
    Ok(match s {
        "inconclusive" => Submitted::Stored,
        "duplicate" => Submitted::Known,
        "duplicate-invalid" | "bad-prevblk" => Submitted::Refused(s.to_owned()),
        "prev-blk-not-found" => Submitted::NoParent,
        // The two failures that pass by themselves (`ConsensusError::is_permanent`).
        _ if s.starts_with("rejected: [BLK-8]")
            || s.starts_with("rejected: [POW-3] proof of work not checked") =>
        {
            Submitted::NotYet(s.to_owned())
        }
        _ if s.starts_with("rejected: ") => Submitted::Refused(s.to_owned()),
        _ => return Err(bad("submitblock result")),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn a_long_error_of_the_node_is_cut_between_two_characters() {
        let said = |message: String| failed("x", &ClientError::Connection(message)).0;
        // Of one, two, three and four bytes each, so that no cut by bytes would do for all of them.
        for c in ['a', 'ä', '€', '𝄞'] {
            let text = |n| c.to_string().repeat(n);
            assert_eq!(said(text(SHOWN)), format!("x: {}", text(SHOWN)));
            let cut = format!("x: {} ...", text(SHOWN));
            assert_eq!(said(text(SHOWN + 1)), cut);
            assert_eq!(said(text(3_000_000)), cut);
        }
    }

    /// A node whose only chain has a block every minute, each named by its height.
    struct Line;

    impl RpcCall for Line {
        fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
            let of = |height: u64| format!("{height:064x}");
            Ok(match (method, &params[0]) {
                ("getblockhash", height) => json!(of(height.as_u64().unwrap())),
                ("getblockheader", id) => {
                    let height = u64::from_str_radix(id.as_str().unwrap(), 16).unwrap();
                    json!({
                        "height": height, "time": 60 * height, "mediantime": 60 * height, "bits": "1f00ffff",
                        "confirmations": 1, "previousblockhash": of(height.saturating_sub(1)),
                    })
                }
                (other, _) => panic!("{other}"),
            })
        }
    }

    /// What the child of a main block may claim is the subsidy at the child's height, not at the block's own.
    #[test]
    fn a_main_parent_says_the_subsidy_of_its_child() {
        let params = ltr_consensus::params(ltr_primitives::Network::Main);
        let main = RpcMain::new(Line, params, &ChainParams::testnet());
        let first = params.initial_subsidy;
        let halving = u64::from(params.halving_interval);
        for (height, subsidy) in [
            (4_319, 0),
            (4_320, first),
            (halving - 2, first),
            (halving - 1, first / 2),
        ] {
            let id = format!("{height:064x}").parse().unwrap();
            let parent = MainChain::main_parent(&main, &id).unwrap().unwrap();
            assert_eq!(parent.child_subsidy, subsidy, "after block {height}");
        }
    }

    #[test]
    fn only_a_permanent_failure_refuses_a_block() {
        use ltr_consensus::ConsensusError as E;
        let of = |v: Value| submitted(&v).unwrap();
        assert_eq!(of(Value::Null), Submitted::Tip);
        assert_eq!(of(json!("inconclusive")), Submitted::Stored);
        assert_eq!(of(json!("duplicate")), Submitted::Known);
        // The node writes `rejected: ` and the error, so the texts are checked against the errors themselves.
        for (e, refused) in [
            (E::TimeTooNew { time: 9, now: 1 }, false),
            (
                E::PowUnavailable(ltr_consensus::pow::PowError::NoEngine),
                false,
            ),
            (E::InsufficientWork, true),
            (E::BadMerkleRoot, true),
            (E::TimeTooOld { time: 1, mtp: 9 }, true),
        ] {
            assert_eq!(e.is_permanent(), refused, "{e}");
            let got = of(json!(format!("rejected: {e}")));
            assert_eq!(
                matches!(got, Submitted::Refused(_)),
                refused,
                "{e}: {got:?}"
            );
        }
        for (s, refused) in [
            ("duplicate-invalid", true),
            ("bad-prevblk", true),
            ("prev-blk-not-found", false),
        ] {
            assert_eq!(
                matches!(of(json!(s)), Submitted::Refused(_)),
                refused,
                "{s}"
            );
        }
        for v in [json!("something new"), json!(1), json!({})] {
            assert!(submitted(&v).is_err(), "{v}");
        }
    }
}
