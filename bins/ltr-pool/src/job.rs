//! Pool work: a `getblocktemplate` result turned into the parts a miner needs (docs/POOL.md §4).
//!
//! The coinbase pays the whole `coinbasevalue` to the pool's address. Its single witness item
//! ([TX-6]) is `tag ‖ job salt ‖ extranonce1 ‖ extranonce2`, so the coinbase's wire encoding is
//! `coinbase1 ‖ extranonce1 ‖ extranonce2 ‖ coinbase2`, the witness being the last field of a
//! transaction (SPEC §3), and each job's `coinbase1` ends with its own salt. A txid excludes
//! witnesses ([TX-1]), so neither the salt nor the extranonces change the header's
//! `merkle_root`: it is fixed per template and sent as is. They change the coinbase's wtxid, the
//! first leaf of the `witness_root` tree ([BLK-3]), which the miner recomputes from the coinbase
//! and a merkle branch.
//!
//! The salt gives every job sent on a connection a header space of its own: the same template
//! resent under a new job id (a new share target after a retarget) yields different headers, so
//! one hash can never be credited under two jobs judged at different targets.

use std::time::{SystemTime, UNIX_EPOCH};

use ltr_consensus::pow::{U256, target_from_compact};
use ltr_crypto::{Hash256, Tag, merkle_node, merkle_root, tagged_hash};
use ltr_primitives::encode::Encode;
use ltr_primitives::transaction::MAX_COINBASE_DATA_LEN;
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, Network, OutPoint, OutputLock, SEQUENCE_FINAL,
    Transaction, TxIn, TxOut, Witness, decode,
};
use serde_json::{Value, json};

use crate::protocol::target_hex;

/// Bytes of `extranonce1`: the pool's, one value per connection.
pub const EXTRANONCE1_SIZE: usize = 4;
/// Bytes of `extranonce2`: the miner's.
pub const EXTRANONCE2_SIZE: usize = 4;
/// Bytes of the job salt: the pool's, one value per job on a connection, at the end of the job's
/// `coinbase1`.
pub const JOB_SALT_SIZE: usize = 4;
/// Longest coinbase tag: the witness item holds at most 100 bytes ([TX-6]).
pub const MAX_TAG_LEN: usize =
    MAX_COINBASE_DATA_LEN - JOB_SALT_SIZE - EXTRANONCE1_SIZE - EXTRANONCE2_SIZE;
/// How far ahead of the pool's clock a share's `time` may be (docs/POOL.md §6). Well inside
/// the node's 2-hour limit ([BLK-8]), so a block found with it is never refused as too new.
pub const MAX_TIME_AHEAD: u64 = 600;

/// Why a template could not be used.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum JobError {
    /// The template lacks a field or has a malformed one.
    #[error("bad template: {0}")]
    Template(String),
    /// The node serves another network than the pool's.
    #[error("the node is on {found}, the pool on {expected}")]
    WrongNetwork {
        /// The pool's network.
        expected: Network,
        /// The template's.
        found: String,
    },
    /// The coinbase tag is longer than [`MAX_TAG_LEN`].
    #[error("coinbase tag is {0} bytes; at most {MAX_TAG_LEN}")]
    TagTooLong(usize),
}

fn bad(what: &str) -> JobError {
    JobError::Template(what.to_owned())
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value, JobError> {
    v.get(name)
        .filter(|f| !f.is_null())
        .ok_or_else(|| JobError::Template(format!("no {name}")))
}

fn u64_field(v: &Value, name: &str) -> Result<u64, JobError> {
    field(v, name)?
        .as_u64()
        .ok_or_else(|| JobError::Template(format!("{name} is not an integer")))
}

fn str_field<'a>(v: &'a Value, name: &str) -> Result<&'a str, JobError> {
    field(v, name)?
        .as_str()
        .ok_or_else(|| JobError::Template(format!("{name} is not a string")))
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The siblings of leaf 0 on its way to the root of `[leaf0] ++ rest` ([HASH-4]): fold them in
/// with `root = merkle_node(root, sibling)`. Leaf 0 is never the odd last element of a level of
/// two or more, so every step has a right sibling and no step is a bare carry.
pub fn branch_for_first(rest: &[Hash256]) -> Vec<Hash256> {
    let mut branch = Vec::new();
    let mut level = rest.to_vec();
    while let Some((first, tail)) = level.split_first() {
        branch.push(*first);
        // The next level, without leaf 0's own node: the pairs after it, an odd last one
        // carried up.
        level = tail
            .chunks(2)
            .map(|pair| match pair {
                [l, r] => merkle_node(l, r),
                [single, ..] => *single,
                [] => Hash256::ZERO,
            })
            .collect();
    }
    branch
}

/// Fold `leaf` up `branch` (see [`branch_for_first`]).
pub fn fold_branch(leaf: Hash256, branch: &[Hash256]) -> Hash256 {
    branch.iter().fold(leaf, |acc, b| merkle_node(&acc, b))
}

/// One block template, ready for miners.
#[derive(Debug)]
pub struct Template {
    /// Pool-local sequence number.
    pub seq: u64,
    /// Height of the block.
    pub height: u32,
    /// Header version.
    pub version: u32,
    /// The parent block.
    pub prev_hash: BlockHash,
    /// Required `bits` ([BLK-6]).
    pub bits: u32,
    /// The block target ([POW-1]).
    pub target: U256,
    /// The RandomX key of the block ([POW-2]): shares are hashed under it.
    pub seed_hash: BlockHash,
    /// The next epoch's key once known, so miners can prepare its dataset early.
    pub next_seed_hash: Option<BlockHash>,
    /// Earliest valid header time (median time past + 1, [BLK-7]).
    pub min_time: u64,
    /// The node's suggested time.
    pub cur_time: u64,
    /// What the coinbase pays.
    pub coinbase_value: Amount,
    /// Transactions after the coinbase.
    pub txs: Vec<Transaction>,
    /// The node's long-poll id.
    pub longpollid: String,
    /// Coinbase wire bytes before the job salt (a job's `coinbase1` is these and its salt).
    pub coinbase1: Vec<u8>,
    /// Coinbase wire bytes after `extranonce2`.
    pub coinbase2: Vec<u8>,
    /// The header's merkle root (fixed: txids exclude witnesses).
    pub merkle_root: Hash256,
    /// The coinbase wtxid's merkle branch to the witness root.
    pub witness_branch: Vec<Hash256>,
}

impl Template {
    /// Read a `getblocktemplate` result. The coinbase pays `payout`, its witness starts with
    /// `tag`.
    pub fn from_gbt(
        v: &Value,
        seq: u64,
        network: Network,
        payout: &OutputLock,
        tag: &[u8],
    ) -> Result<Self, JobError> {
        if let Some(net) = v.get("network").and_then(Value::as_str)
            && net != network.name()
        {
            return Err(JobError::WrongNetwork {
                expected: network,
                found: net.to_owned(),
            });
        }
        if tag.len() > MAX_TAG_LEN {
            return Err(JobError::TagTooLong(tag.len()));
        }
        let height = u32::try_from(u64_field(v, "height")?).map_err(|_| bad("height"))?;
        let prev_hash: BlockHash = str_field(v, "previousblockhash")?
            .parse()
            .map_err(|_| bad("previousblockhash"))?;
        let bits = u32::from_str_radix(str_field(v, "bits")?, 16).map_err(|_| bad("bits"))?;
        let target = target_from_compact(bits).map_err(|_| bad("bits"))?;
        let version = u32::try_from(u64_field(v, "version")?).map_err(|_| bad("version"))?;
        let mut txs = Vec::new();
        for t in field(v, "transactions")?
            .as_array()
            .ok_or_else(|| bad("transactions"))?
        {
            let bytes = hex::decode(str_field(t, "data")?).map_err(|_| bad("transaction hex"))?;
            txs.push(decode::<Transaction>(&bytes).map_err(|e| JobError::Template(e.to_string()))?);
        }
        let coinbase_value = Amount::from_units(u64_field(v, "coinbasevalue")?);
        let seed_hash: BlockHash = str_field(v, "seed_hash")?
            .parse()
            .map_err(|_| bad("seed_hash"))?;
        let next_seed_hash = match v.get("next_seed_hash") {
            None | Some(Value::Null) => None,
            Some(n) => Some(
                n.as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| bad("next_seed_hash"))?,
            ),
        };

        // A coinbase with a zeroed salt and extranonces, split around them.
        let mut data = tag.to_vec();
        data.resize(
            tag.len() + JOB_SALT_SIZE + EXTRANONCE1_SIZE + EXTRANONCE2_SIZE,
            0,
        );
        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint::NULL,
                sequence: SEQUENCE_FINAL,
                witness: Witness(vec![data.clone()]),
            }],
            outputs: vec![TxOut {
                value: coinbase_value,
                lock: payout.clone(),
            }],
            // [TX-7]
            lock_time: u64::from(height),
        };
        let wire = coinbase.encode();
        let split = wire.len() - data.len() + tag.len();
        let coinbase1 = wire.get(..split).ok_or_else(|| bad("coinbase"))?.to_vec();
        let coinbase2 = wire
            .get(split + JOB_SALT_SIZE + EXTRANONCE1_SIZE + EXTRANONCE2_SIZE..)
            .ok_or_else(|| bad("coinbase"))?
            .to_vec();

        let mut txids = Vec::with_capacity(txs.len() + 1);
        txids.push(coinbase.txid().0);
        txids.extend(txs.iter().map(|t| t.txid().0));
        let merkle_root = merkle_root(&txids).ok_or_else(|| bad("no transactions"))?;
        let wtxids: Vec<Hash256> = txs.iter().map(|t| t.wtxid().0).collect();
        Ok(Self {
            seq,
            height,
            version,
            prev_hash,
            bits,
            target,
            seed_hash,
            next_seed_hash,
            min_time: u64_field(v, "mintime")?,
            cur_time: u64_field(v, "curtime")?,
            coinbase_value,
            txs,
            longpollid: str_field(v, "longpollid")?.to_owned(),
            coinbase1,
            coinbase2,
            merkle_root,
            witness_branch: branch_for_first(&wtxids),
        })
    }

    /// A job's `coinbase1`: the template's, then the job's `salt`.
    pub fn job_coinbase1(&self, salt: &[u8; JOB_SALT_SIZE]) -> Vec<u8> {
        let mut c = Vec::with_capacity(self.coinbase1.len() + JOB_SALT_SIZE);
        c.extend_from_slice(&self.coinbase1);
        c.extend_from_slice(salt);
        c
    }

    /// The coinbase's wire encoding for a job's `salt` and these extranonces.
    pub fn coinbase_wire(
        &self,
        salt: &[u8; JOB_SALT_SIZE],
        extranonce1: &[u8],
        extranonce2: &[u8],
    ) -> Vec<u8> {
        let mut w = Vec::with_capacity(
            self.coinbase1.len()
                + JOB_SALT_SIZE
                + extranonce1.len()
                + extranonce2.len()
                + self.coinbase2.len(),
        );
        w.extend_from_slice(&self.coinbase1);
        w.extend_from_slice(salt);
        w.extend_from_slice(extranonce1);
        w.extend_from_slice(extranonce2);
        w.extend_from_slice(&self.coinbase2);
        w
    }

    /// The header for a share on the job with `salt` (docs/POOL.md §5).
    pub fn header(
        &self,
        salt: &[u8; JOB_SALT_SIZE],
        extranonce1: &[u8],
        extranonce2: &[u8],
        time: u64,
        nonce: u64,
    ) -> BlockHeader {
        let wtxid = tagged_hash(
            Tag::Wtxid,
            &self.coinbase_wire(salt, extranonce1, extranonce2),
        );
        BlockHeader {
            version: self.version,
            prev_hash: self.prev_hash,
            merkle_root: self.merkle_root,
            witness_root: fold_branch(wtxid, &self.witness_branch),
            time,
            bits: self.bits,
            nonce,
        }
    }

    /// The full block for a share whose header meets the block target.
    pub fn block(
        &self,
        salt: &[u8; JOB_SALT_SIZE],
        extranonce1: &[u8],
        extranonce2: &[u8],
        time: u64,
        nonce: u64,
    ) -> Result<Block, JobError> {
        let coinbase = decode::<Transaction>(&self.coinbase_wire(salt, extranonce1, extranonce2))
            .map_err(|e| JobError::Template(format!("coinbase: {e}")))?;
        let mut txs = Vec::with_capacity(self.txs.len() + 1);
        txs.push(coinbase);
        txs.extend(self.txs.iter().cloned());
        Ok(Block {
            header: self.header(salt, extranonce1, extranonce2, time, nonce),
            txs,
        })
    }

    /// The latest `time` a share may carry, judged at `now` by the pool's clock.
    pub fn max_time(&self, now: u64) -> u64 {
        now.max(self.cur_time).saturating_add(MAX_TIME_AHEAD)
    }

    /// The `notify` parameters for this template sent as job `job_id` with `salt`, judged at
    /// `share_target` (docs/POOL.md §4). Hashes are hex in header byte order.
    pub fn notify_params(
        &self,
        job_id: &str,
        salt: &[u8; JOB_SALT_SIZE],
        share_target: U256,
        now: u64,
        clean: bool,
    ) -> Value {
        json!({
            "job_id": job_id,
            "height": self.height,
            "version": self.version,
            "prev": self.prev_hash.to_string(),
            "coinbase1": hex::encode(self.job_coinbase1(salt)),
            "coinbase2": hex::encode(&self.coinbase2),
            "merkle_root": self.merkle_root.to_string(),
            "witness_branch": self.witness_branch.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "bits": format!("{:08x}", self.bits),
            "target": target_hex(self.target),
            "share_target": target_hex(share_target),
            "seed_hash": self.seed_hash.to_string(),
            "next_seed_hash": self.next_seed_hash.map(|h| h.to_string()),
            "min_time": self.min_time,
            "time": now.max(self.cur_time).max(self.min_time),
            "max_time_ahead": MAX_TIME_AHEAD,
            "clean": clean,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_crypto::sha256;

    #[test]
    fn the_branch_folds_to_the_merkle_root_for_every_size() {
        for n in 1u8..=40 {
            let leaves: Vec<Hash256> = (0..n).map(|i| sha256(&[i])).collect();
            let (first, rest) = leaves.split_first().unwrap_or_else(|| panic!("n ≥ 1"));
            let branch = branch_for_first(rest);
            assert_eq!(
                Some(fold_branch(*first, &branch)),
                merkle_root(&leaves),
                "{n} leaves"
            );
            // ⌈log2 n⌉ steps.
            let mut depth = 0;
            while (1usize << depth) < usize::from(n) {
                depth += 1;
            }
            assert_eq!(branch.len(), depth, "{n} leaves");
        }
    }

    #[test]
    fn the_coinbase_splits_around_the_extranonces() {
        let tmpl = json!({
            "network": "regtest", "version": 1, "height": 9, "bits": "207fffff",
            "previousblockhash": "33".repeat(32), "mintime": 10, "curtime": 20,
            "coinbasevalue": 5_000_000_000u64, "fees": 0, "transactions": [], "longpollid": "1:1",
            "seed_hash": "00".repeat(32),
        });
        let payout = ltr_consensus::testkit::TestKey::new(2).lock();
        let t = Template::from_gbt(&tmpl, 1, Network::Regtest, &payout, b"/pool/")
            .unwrap_or_else(|e| panic!("{e}"));
        let block = t
            .block(&[9, 8, 7, 6], &[1, 2, 3, 4], &[5, 6, 7, 8], 30, 99)
            .unwrap_or_else(|e| panic!("{e}"));
        let cb = block.txs.first().unwrap_or_else(|| panic!("coinbase"));
        assert_eq!(
            cb.inputs.first().map(|i| i.witness.0.clone()),
            Some(vec![
                b"/pool/\x09\x08\x07\x06\x01\x02\x03\x04\x05\x06\x07\x08".to_vec()
            ])
        );
        // The job's coinbase1 ends with its salt; the item is at most 100 bytes with the longest
        // tag.
        assert!(t.job_coinbase1(&[9, 8, 7, 6]).ends_with(&[9, 8, 7, 6]));
        assert!(
            Template::from_gbt(&tmpl, 1, Network::Regtest, &payout, &[0; MAX_TAG_LEN])
                .and_then(|t| t.block(&[0; 4], &[0; 4], &[0; 4], 30, 0))
                .is_ok()
        );
        assert!(t.coinbase2.is_empty(), "the witness item is the last field");
        assert_eq!(cb.lock_time, 9);
        assert_eq!(block.compute_merkle_root(), Some(block.header.merkle_root));
        assert_eq!(
            block.compute_witness_root(),
            Some(block.header.witness_root)
        );

        let mut other = tmpl.clone();
        other["network"] = json!("main");
        assert!(matches!(
            Template::from_gbt(&other, 1, Network::Regtest, &payout, b""),
            Err(JobError::WrongNetwork { .. })
        ));
        assert_eq!(
            Template::from_gbt(&tmpl, 1, Network::Regtest, &payout, &[0; MAX_TAG_LEN + 1]).err(),
            Some(JobError::TagTooLong(MAX_TAG_LEN + 1))
        );
    }
}
