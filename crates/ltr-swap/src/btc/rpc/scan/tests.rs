//! The client against a node that answers as Bitcoin Core does.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::struct_excessive_bools
)]

use std::sync::Arc;

use super::*;
use crate::btc::tx::{TxIn, TxOut, txid_to_hex, write_compact};
use crate::http::{Http, Request, Response};
use crate::net::BtcNetwork;

/// The median time past of block 0; each block is 10 minutes later.
const T0: u64 = 1_800_000_000;

/// A `bitcoind` on regtest.
#[derive(Default)]
struct Chain {
    /// The transactions of each block, with a number that tells it from another at its height.
    blocks: Vec<(u8, Vec<Tx>)>,
    pool: Vec<Tx>,
    /// The blocks that the filters are behind; with `catches_up`, one less after each look.
    behind: u64,
    catches_up: bool,
    /// So many scans meet somebody else's.
    busy: u32,
    /// Scans are stopped before their end.
    stopped: bool,
    /// Scans show nothing.
    blind: bool,
    /// No transaction can be read.
    loading: bool,
    /// Once a request of this method is answered: what happens to the chain.
    then: Option<(&'static str, Change)>,
    /// Each request: the methods and parameters in it.
    asked: Vec<Vec<(String, Value)>>,
}

type Answer = std::result::Result<Value, (i64, &'static str)>;
type Change = Box<dyn FnOnce(&mut Chain) + Send>;

impl Chain {
    fn tip(&self) -> u64 {
        self.blocks.len() as u64 - 1
    }

    fn hash(&self, height: u64) -> String {
        format!("{:048x}{height:016x}", self.blocks[height as usize].0)
    }

    fn height(&self, hash: &Value) -> std::result::Result<u64, (i64, &'static str)> {
        let height = u64::from_str_radix(&hash.as_str().unwrap()[48..], 16).unwrap();
        if height > self.tip() || self.hash(height) != hash.as_str().unwrap() {
            return Err((-5, "Block not found"));
        }
        Ok(height)
    }

    /// Every transaction with its block.
    fn all(&self) -> impl Iterator<Item = (&Tx, Option<u64>)> {
        let mined = (0u64..).zip(&self.blocks);
        mined
            .flat_map(|(h, (_, txs))| txs.iter().map(move |t| (t, Some(h))))
            .chain(self.pool.iter().map(|t| (t, None)))
    }

    /// The unspent outputs, with the mempool or without it.
    fn unspent(&self, pool: bool) -> Vec<(OutPoint, TxOut, Option<u64>)> {
        let seen = || self.all().filter(|(_, h)| pool || h.is_some());
        let spent: Vec<_> = seen()
            .flat_map(|(t, _)| t.inputs.iter().map(|i| i.prevout))
            .collect();
        seen()
            .flat_map(|(t, h)| outputs(t).map(move |(op, o)| (op, o, h)))
            .filter(|(op, ..)| !spent.contains(op))
            .collect()
    }

    fn touches(&self, height: u64, script: &str) -> bool {
        let is = |o: &TxOut| hex::encode(&o.script_pubkey) == script;
        self.blocks[height as usize].1.iter().any(|t| {
            t.outputs.iter().any(is)
                || t.inputs.iter().any(|i| {
                    let mut all = self.all().flat_map(|(t, _)| outputs(t));
                    all.any(|(op, o)| op == i.prevout && is(&o))
                })
        })
    }

    fn answer(&mut self, method: &str, p: &Value) -> Answer {
        let raw = |t: &Tx| json!(hex::encode(t.serialize()));
        let script = |d: &Value| {
            let d = d[0].as_str().unwrap();
            d["raw(".len()..d.len() - 1].to_string()
        };
        Ok(match method {
            "getblockchaininfo" => json!({"chain": "regtest", "blocks": self.tip()}),
            "getbestblockhash" => json!(self.hash(self.tip())),
            "getblockhash" => match p[0].as_u64().unwrap() {
                h if h > self.tip() => return Err((-8, "Block height out of range")),
                h => json!(self.hash(h)),
            },
            "getblockheader" => {
                let h = self.height(&p[0])?;
                let mtp = T0 + 600 * h;
                json!({"height": h, "mediantime": mtp, "time": mtp + 3_600})
            }
            "getblock" => {
                let h = self.height(&p[0])?;
                let txs = &self.blocks[h as usize].1;
                let mut out = vec![0u8; 80];
                write_compact(&mut out, txs.len() as u64);
                out.extend(txs.iter().flat_map(Tx::serialize));
                json!(hex::encode(out))
            }
            "getindexinfo" => {
                let at = self.tip() - self.behind;
                self.behind -= u64::from(self.catches_up && self.behind > 0);
                json!({"basic block filter index": {"synced": true, "best_block_height": at}})
            }
            "scanblocks" => {
                if self.busy > 0 {
                    self.busy -= 1;
                    return Err((-8, "Scan already in progress, use action \"abort\""));
                }
                let (from, to) = (p[2].as_u64().unwrap(), p[3].as_u64().unwrap_or(self.tip()));
                if to > self.tip() {
                    return Err((-1, "Invalid stop_height"));
                }
                // (A block without a filter is passed over.)
                let filtered = to.min(self.tip() - self.behind);
                let hits = (from..=filtered).filter(|h| self.touches(*h, &script(&p[1])));
                let hits: Vec<_> = hits.filter(|_| !self.blind).map(|h| self.hash(h)).collect();
                json!({"relevant_blocks": hits, "to_height": to, "completed": !self.stopped})
            }
            "gettxspendingprevout" => {
                let one = |o: &Value| {
                    let spends = |t: &&Tx| t.inputs.iter().any(|i| is(o, &i.prevout));
                    let mut o = o.clone();
                    if let Some(t) = self.pool.iter().find(spends) {
                        o["spendingtxid"] = json!(txid_to_hex(&t.txid()));
                    }
                    o
                };
                p[0].as_array().unwrap().iter().map(one).collect()
            }
            "gettxout" => {
                let o = json!({"txid": p[0], "vout": p[1]});
                let mut all = self.unspent(p[2] == true).into_iter();
                all.find(|(op, ..)| is(&o, op))
                    .map_or(Value::Null, |(_, t, _)| json!({"value": t.value}))
            }
            "getrawtransaction" if self.loading => return Err((-28, "Loading")),
            "getrawtransaction" => {
                let mut all = self.all();
                let found = all.find(|(t, _)| p[0] == json!(txid_to_hex(&t.txid())));
                match found {
                    None => return Err((-5, "No such mempool or blockchain transaction")),
                    Some((_, h)) if p[1] == true => {
                        json!({"blockhash": h.map(|h| self.hash(h))})
                    }
                    Some((t, _)) => raw(t),
                }
            }
            "getrawmempool" => {
                let ids = self.pool.iter().map(|t| json!(txid_to_hex(&t.txid())));
                ids.collect()
            }
            other => panic!("{other} is not answered"),
        })
    }
}

fn is(o: &Value, op: &OutPoint) -> bool {
    o["txid"] == json!(op.txid_hex()) && o["vout"] == json!(op.vout)
}

fn outputs(tx: &Tx) -> impl Iterator<Item = (OutPoint, TxOut)> {
    let txid = tx.txid();
    let all: Vec<_> = (0u32..).zip(tx.outputs.clone()).collect();
    all.into_iter()
        .map(move |(vout, o)| (OutPoint { txid, vout }, o))
}

struct Node(Mutex<Chain>);

impl Node {
    fn with<T>(&self, f: impl FnOnce(&mut Chain) -> T) -> T {
        f(&mut lock(&self.0))
    }

    /// Mine `txs`, and then `empty` blocks.
    fn mine(&self, txs: Vec<Tx>, empty: usize) {
        self.with(|c| {
            c.blocks.push((0, txs));
            c.blocks.extend(vec![(0, vec![]); empty]);
        });
    }

    /// The calls of `method` since the last look, those before it forgotten.
    fn asked(&self, method: &str) -> Vec<Value> {
        let asked = self.with(|c| std::mem::take(&mut c.asked)).into_iter();
        let all = asked.flatten().filter(|(m, _)| m == method);
        all.map(|(_, p)| p).collect()
    }
}

impl Http for Node {
    fn send(&self, req: &Request<'_>) -> Result<Response> {
        let body: Value = serde_json::from_slice(req.body.unwrap()).unwrap();
        let calls = body.as_array().cloned().unwrap_or(vec![body.clone()]);
        let mut chain = lock(&self.0);
        let named = |c: &Value| {
            (
                c["method"].as_str().unwrap().to_string(),
                c["params"].clone(),
            )
        };
        chain.asked.push(calls.iter().map(named).collect());
        let mut answers: Vec<Value> = calls
            .iter()
            .map(|c| match chain.answer(&named(c).0, &c["params"]) {
                Ok(v) => json!({"result": v, "error": null, "id": c["id"]}),
                Err((code, m)) => {
                    json!({"result": null, "error": {"code": code, "message": m}, "id": c["id"]})
                }
            })
            .collect();
        let asked = |m: &str| calls.iter().any(|c| c["method"] == m);
        if let Some((_, change)) = chain.then.take_if(|(m, _)| asked(m)) {
            change(&mut chain);
        }
        // (The answers to a batch come in any order.)
        answers.reverse();
        let answer = if body.is_array() {
            json!(answers)
        } else {
            answers[0].clone()
        };
        let body = answer.to_string().into_bytes();
        assert!(
            body.len() as u64 <= req.max_body,
            "an answer too long to read"
        );
        Ok(Response { status: 200, body })
    }
}

/// A node with one block.
fn node() -> (Arc<Node>, BitcoindRpc) {
    let node = Arc::new(Node(Mutex::default()));
    node.mine(vec![], 0);
    let url = "http://127.0.0.1:18443";
    let rpc = BitcoindRpc::new(url, "u:p", BtcNetwork::Regtest, node.clone());
    (node, rpc)
}

/// How long `rpc` waits for the node: as long as it takes, also on a slow machine, where the node gets there, and not
/// at all where it never does.
fn waits(rpc: &mut BitcoindRpc, gets_there: bool) {
    rpc.scans_kept.wait = Duration::from_secs(if gets_there { 600 } else { 0 });
}

fn script(n: u8) -> Vec<u8> {
    [vec![0x00, 0x20], vec![n; 32]].concat()
}

/// A transaction that spends `from` (an output of nobody's if there is none) and pays each script a value.
fn tx(from: Option<OutPoint>, to: &[(&[u8], u64)]) -> Tx {
    let nowhere = OutPoint {
        txid: [0xEE; 32],
        vout: u32::from(to[0].0[2]),
    };
    Tx {
        version: 2,
        inputs: vec![TxIn {
            prevout: from.unwrap_or(nowhere),
            script_sig: vec![],
            sequence: 0xFFFF_FFFD,
            witness: vec![vec![1; 72]].into(),
        }],
        outputs: to
            .iter()
            .map(|(script, value)| TxOut {
                value: *value,
                script_pubkey: script.to_vec(),
            })
            .collect(),
        lock_time: 0,
    }
}

fn first_output(tx: &Tx) -> OutPoint {
    OutPoint {
        txid: tx.txid(),
        vout: 0,
    }
}

/// A lock may be claimed or refunded weeks after it was made: its spend is found all the same.
#[test]
fn a_spend_far_from_its_output_is_found() {
    let (node, rpc) = node();
    let lock = tx(None, &[(&script(1), 50_000)]);
    let op = first_output(&lock);
    node.with(|c| c.pool.push(lock.clone()));
    assert_eq!(rpc.outspend(&op).unwrap(), None, "in the mempool");
    node.with(|c| c.pool.clear());
    node.mine(vec![lock], 5_000);
    assert_eq!(rpc.outspend(&op).unwrap(), None, "mined");
    let claim = tx(Some(op), &[(&script(2), 49_000)]);
    node.with(|c| c.pool.push(claim.clone()));
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
    node.with(|c| c.pool.clear());
    node.mine(vec![tx(None, &[(&script(3), 1)]), claim.clone()], 3);
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
}

/// An output that the node does not know, or whose spend it does not show, is never "unspent".
#[test]
fn what_is_not_known_is_not_unspent() {
    let (node, rpc) = node();
    let lock = tx(None, &[(&script(1), 50_000)]);
    let op = first_output(&lock);
    assert!(rpc.outspend(&op).is_err(), "not known");
    let claim = tx(Some(op), &[(&script(2), 49_000)]);
    node.mine(vec![lock], 0);
    node.mine(vec![claim.clone()], 0);
    node.with(|c| c.blind = true);
    assert!(rpc.outspend(&op).is_err(), "spent, by what is not shown");
    node.with(|c| c.blind = false);
    assert_eq!(
        rpc.outspend(&op).unwrap(),
        Some(claim.txid()),
        "looked for again"
    );
}

/// The filters are made after a block is connected, and a scan does not say which blocks have none yet.
#[test]
fn a_scan_waits_for_the_filters_of_the_newest_blocks() {
    for catches_up in [true, false] {
        let (node, mut rpc) = node();
        waits(&mut rpc, catches_up);
        let lock = tx(None, &[(&script(1), 50_000)]);
        let op = first_output(&lock);
        let claim = tx(Some(op), &[(&script(2), 49_000)]);
        node.mine(vec![lock], 5);
        node.mine(vec![claim.clone()], 0);
        node.with(|c| (c.behind, c.catches_up) = (3, catches_up));
        let found = rpc.outspend(&op);
        if catches_up {
            assert_eq!(found.unwrap(), Some(claim.txid()));
        } else {
            let why = found.unwrap_err().to_string();
            assert!(why.contains("block filters reach height 4 of 7"), "{why}");
        }
    }
}

/// The filters reach the tip, and then other blocks take its place, which have none yet. What a scan of them shows
/// is not taken for all there is, and not kept.
#[test]
fn a_chain_that_changes_after_the_look_at_its_filters_is_read_again() {
    let (node, mut rpc) = node();
    waits(&mut rpc, false);
    node.mine(vec![], 2);
    let pay = tx(None, &[(&script(1), 50_000)]);
    let op = first_output(&pay);
    let paid = vec![pay];
    let reorganise: Change = Box::new(|c| {
        c.blocks.pop();
        c.blocks.extend([(1, paid), (1, vec![])]);
        c.behind = 2;
    });
    node.with(|c| c.then = Some(("getindexinfo", reorganise)));
    assert!(rpc.script_utxos(&script(1), 0).is_err(), "it changed");
    // The filters are there, and blocks go on.
    node.with(|c| c.behind = 0);
    assert_eq!(unspent(&rpc, &script(1), 0), [(op, 50_000, Some(3))]);
    node.mine(vec![], 20);
    assert_eq!(unspent(&rpc, &script(1), 0), [(op, 50_000, Some(3))]);
}

/// A payment that goes from a block back to the mempool, after that was listed, is in neither: the answer is not
/// "nothing was paid". That also holds while the list of a large mempool is used again.
#[test]
fn a_payment_that_returns_to_the_mempool_is_not_missed() {
    for others in [0u32, 150] {
        let (node, rpc) = node();
        let pay = tx(None, &[(&script(1), 50_000)]);
        let op = first_output(&pay);
        let crowd = (0..others).map(|n| {
            let mut t = tx(None, &[(&script(3), 1)]);
            t.lock_time = n;
            t
        });
        let crowd: Vec<Tx> = crowd.collect();
        node.with(|c| c.pool = crowd);
        node.mine(vec![pay.clone()], 0);
        let reorganise: Change = Box::new(|c| {
            c.blocks.pop();
            c.blocks.extend([(1, vec![]), (1, vec![])]);
            c.pool.push(pay);
        });
        node.with(|c| c.then = Some(("getrawmempool", reorganise)));
        assert!(rpc.script_utxos(&script(1), 0).is_err(), "{others}");
        assert_eq!(
            unspent(&rpc, &script(1), 0),
            [(op, 50_000, None)],
            "{others}"
        );
    }
}

/// The node makes one scan at a time, and says when one was stopped.
#[test]
fn a_scan_that_did_not_end_says_nothing() {
    let (node, mut rpc) = node();
    waits(&mut rpc, false);
    let lock = tx(None, &[(&script(1), 50_000)]);
    let op = first_output(&lock);
    let claim = tx(Some(op), &[(&script(2), 49_000)]);
    node.mine(vec![lock], 0);
    node.mine(vec![claim.clone()], 0);
    node.with(|c| c.stopped = true);
    assert!(rpc.outspend(&op).is_err(), "stopped");
    node.with(|c| (c.stopped, c.busy) = (false, u32::MAX));
    assert!(rpc.outspend(&op).is_err(), "somebody else's goes on");
    node.with(|c| c.busy = 2);
    waits(&mut rpc, true);
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
}

/// Each block is looked at once for a script, unless another takes its place.
#[test]
fn a_block_is_scanned_once() {
    let (node, rpc) = node();
    let lock = tx(None, &[(&script(1), 50_000)]);
    let op = first_output(&lock);
    let claim = tx(Some(op), &[(&script(2), 49_000)]);
    node.mine(vec![lock], 2_500);
    node.mine(vec![claim.clone()], 0);
    let ranges = || {
        let scans = node.asked("scanblocks").into_iter();
        let ranges: Vec<_> = scans.map(|p| (p[2].clone(), p[3].clone())).collect();
        ranges
    };
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
    let whole = vec![(json!(1), json!(2_016)), (json!(2_017), json!(2_502))];
    assert_eq!(ranges(), whole);
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
    assert_eq!(ranges(), []);
    node.mine(vec![], 1);
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
    assert_eq!(ranges(), [(json!(2_503), json!(2_504))]);
    // A refund in the place of the claim.
    let refund = tx(Some(op), &[(&script(3), 48_000)]);
    node.with(|c| {
        c.blocks.truncate(2_502);
        let others = [vec![refund.clone()], vec![], vec![], vec![]];
        c.blocks.extend(others.map(|txs| (1, txs)));
    });
    assert_eq!(rpc.outspend(&op).unwrap(), Some(refund.txid()));
    assert_eq!(ranges()[0], whole[0]);
}

/// A claim carrying a large witness, as blocks near the weight limit do. The block is over 4 MiB raw (more
/// than any real block's 4,000,000 bytes), so its hex is over the 8 MiB that bounds every other answer: the
/// client reads any block raw, with room to spare.
#[test]
fn a_spend_in_a_block_larger_than_any_other_answer_is_found() {
    let (node, rpc) = node();
    let lock = tx(None, &[(&script(1), 50_000)]);
    let op = first_output(&lock);
    let mut claim = tx(Some(op), &[(&script(2), 49_000)]);
    claim.inputs[0].witness =
        vec![vec![1; 72], vec![0xAB; 2_150_000], vec![0xCD; 2_150_000]].into();
    assert!(claim.serialize().len() as u64 * 2 > crate::http::MAX_BODY);
    node.mine(vec![lock], 0);
    node.mine(vec![tx(None, &[(&script(3), 1)]), claim.clone()], 0);
    assert_eq!(rpc.outspend(&op).unwrap(), Some(claim.txid()));
}

/// A miner puts whatever is valid beside a claim: transactions of a hundred thousand and of millions of witness
/// items, and of as many outputs as a block has room for. What spent the lock is found all the same, with its x.
#[test]
fn nothing_beside_a_claim_hides_it() {
    let x = [9u8; 32];
    let h = ltr_crypto::hash::sha256(&x).to_bytes();
    let with = |items: Vec<Vec<u8>>| {
        let mut tx = tx(None, &[(&script(3), 1)]);
        tx.inputs[0].witness = items.into();
        tx
    };
    let third = script(3);
    let mut many = vec![(&[][..], 0); 111_000];
    many[0] = (&third, 1);
    let beside = [
        with(vec![vec![]; 100_001]),
        with(vec![vec![]; 3_900_000]),
        with(vec![vec![0xAB; 3_900_000]]),
        tx(None, &many),
    ];
    for (n, junk) in beside.into_iter().enumerate() {
        for claim_first in [true, false] {
            let (node, rpc) = node();
            let lock = tx(None, &[(&script(1), 50_000)]);
            let op = first_output(&lock);
            node.mine(vec![lock], 0);
            let mut claim = tx(Some(op), &[(&script(2), 49_000)]);
            claim.inputs[0].witness = vec![vec![1; 72], x.to_vec(), vec![1], vec![0x63]].into();
            // The claim itself may carry more than it needs, for another input.
            let mut other = junk.inputs[0].clone();
            other.prevout.vout = 77;
            claim.inputs.push(other);
            let both = if claim_first {
                vec![claim.clone(), junk.clone()]
            } else {
                vec![junk.clone(), claim.clone()]
            };
            node.mine(both, 0);
            let btc = crate::btc::quorum::BtcQuorum::own_node(Arc::new(rpc), BtcNetwork::Regtest);
            let shown = btc.spend_shown(&op, &h).unwrap();
            assert_eq!(shown, Some((claim.txid(), Some(true))), "{n}");
            assert_eq!(btc.find_preimage(&op, &h).unwrap(), Some(x), "{n}");
        }
    }
}

/// The median time past of the block at `height`.
fn mtp(height: u64) -> u64 {
    T0 + 600 * height
}

fn history(rpc: &BitcoindRpc, script: &[u8], since: u64) -> Vec<[u8; 32]> {
    rpc.script_history(script, since).unwrap()
}

fn unspent(rpc: &BitcoindRpc, script: &[u8], since: u64) -> Vec<(OutPoint, u64, Option<u64>)> {
    let all = rpc.script_utxos(script, since).unwrap().into_iter();
    all.map(|u| (u.outpoint, u.value, u.height)).collect()
}

/// What a script did is read from its first possible block on, however long ago that is, spent or not, and
/// with the mempool.
#[test]
fn a_script_is_read_from_its_first_possible_block() {
    let (node, rpc) = node();
    let s = script(1);
    let pays = |n: u8, value| tx(None, &[(&script(n), 700), (&s, value)]);
    let at = |tx: &Tx| OutPoint {
        txid: tx.txid(),
        vout: 1,
    };
    let (spent, open, later) = (pays(3, 50_000), pays(4, 60_000), pays(5, 70_000));
    let claim = tx(Some(at(&spent)), &[(&script(2), 49_000)]);
    node.mine(vec![pays(6, 1)], 8);
    node.mine(vec![spent.clone(), open.clone()], 5_000);
    node.mine(vec![claim.clone()], 200);
    node.with(|c| c.pool = vec![later.clone(), pays(7, 5)]);
    node.with(|c| c.pool[1].outputs.truncate(1));
    let since = mtp(10);
    node.asked("");
    let all = history(&rpc, &s, since);
    let mined = [open.txid(), spent.txid()];
    assert_eq!(all[..2], [later.txid(), claim.txid()], "the newest first");
    assert!(all.len() == 4 && mined.iter().all(|t| all.contains(t)));
    let both = [(at(&open), 60_000, Some(10)), (at(&later), 70_000, None)];
    assert_eq!(unspent(&rpc, &s, since), both);
    assert_eq!(rpc.outspend(&at(&spent)).unwrap(), Some(claim.txid()));
    // Each block was looked at once, and none of before.
    let scans = node.asked("scanblocks");
    let ranges: Vec<_> = scans.iter().map(|p| (p[2].clone(), p[3].clone())).collect();
    let once = [(10, 2_025), (2_026, 4_041), (4_042, 5_211)];
    assert_eq!(ranges, once.map(|(a, b)| (json!(a), json!(b))));
    // The mempool spends one of them; the other is mined.
    let refund = tx(Some(at(&open)), &[(&script(8), 59_000)]);
    node.with(|c| c.pool = vec![refund.clone()]);
    node.mine(vec![later.clone()], 0);
    assert_eq!(
        unspent(&rpc, &s, since),
        [(at(&later), 70_000, Some(5_212))]
    );
    let all = history(&rpc, &s, since);
    assert_eq!(all[..3], [refund.txid(), later.txid(), claim.txid()]);
}

/// While the chain is older than the time asked about, there is nothing to see, and nothing is missed later.
#[test]
fn a_chain_that_has_not_come_so_far_shows_nothing_yet() {
    let (node, rpc) = node();
    let s = script(1);
    node.mine(vec![tx(None, &[(&s, 1)])], 20);
    let since = mtp(30);
    assert_eq!(history(&rpc, &s, since), Vec::<[u8; 32]>::new());
    node.mine(vec![], 15);
    let lock = tx(None, &[(&s, 50_000)]);
    node.mine(vec![lock.clone()], 0);
    assert_eq!(history(&rpc, &s, since), [lock.txid()]);
}

/// A full mempool: each transaction is read once, many in one request, for all scripts.
#[test]
fn the_mempool_is_read_once_for_all_scripts() {
    let (node, rpc) = node();
    let other = |vout: u32| {
        let from = OutPoint {
            txid: [0xDD; 32],
            vout,
        };
        tx(Some(from), &[(&script(200), u64::from(vout) + 1)])
    };
    let lock = tx(None, &[(&script(7), 1), (&script(1), 50_000)]);
    node.with(|c| c.pool = (0..300).map(other).chain([lock.clone()]).collect());
    // How many transactions each request reads.
    let reads = || {
        let asked = node.with(|c| std::mem::take(&mut c.asked)).into_iter();
        let is = |c: &&(String, Value)| c.0 == "getrawtransaction";
        let reads = asked.map(|r| r.iter().filter(is).count());
        reads.filter(|n| *n > 0).collect::<Vec<_>>()
    };
    let show = || (1..=5).map(|n| unspent(&rpc, &script(n), 0));
    let paid = OutPoint {
        txid: lock.txid(),
        vout: 1,
    };
    reads();
    let round: Vec<_> = show().collect();
    assert_eq!(round[0], [(paid, 50_000, None)]);
    assert!(round[1..].iter().all(Vec::is_empty));
    let first = reads();
    assert_eq!(first.iter().sum::<usize>(), 301, "each once");
    assert!(first.len() <= 5, "{} requests", first.len());
    // A new one, and one that is gone, a moment later.
    let next = tx(None, &[(&script(2), 60_000)]);
    node.with(|c| c.pool.truncate(300));
    node.with(|c| c.pool.push(next.clone()));
    std::thread::sleep(Duration::from_millis(600));
    let round: Vec<_> = show().collect();
    assert_eq!(round[0], []);
    assert_eq!(round[1], [(first_output(&next), 60_000, None)]);
    assert_eq!(reads(), [1]);
}

/// Transactions that wait and cannot be read are not "nothing there".
#[test]
fn a_mempool_that_cannot_be_read_is_an_error() {
    let (node, rpc) = node();
    let lock = tx(None, &[(&script(1), 50_000)]);
    node.with(|c| (c.pool, c.loading) = (vec![lock.clone()], true));
    assert!(rpc.script_history(&script(1), 0).is_err());
    assert!(rpc.script_utxos(&script(1), 0).is_err());
    node.with(|c| c.loading = false);
    assert_eq!(history(&rpc, &script(1), 0), [lock.txid()]);
}
