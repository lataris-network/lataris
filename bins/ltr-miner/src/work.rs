//! Work units: a block template from `getblocktemplate`, turned into blocks to search.

use std::sync::atomic::{AtomicBool, Ordering};

use ltr_consensus::pow::target_from_compact;
use ltr_primitives::transaction::MAX_COINBASE_DATA_LEN;
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxIn,
    TxOut, Witness, decode,
};
use serde_json::Value;

/// One template to mine on.
#[derive(Debug)]
pub struct Job {
    /// Local sequence number.
    pub id: u64,
    /// Height of the block being mined.
    pub height: u32,
    /// Its parent.
    pub prev_hash: BlockHash,
    /// Header version.
    pub version: u32,
    /// Required bits.
    pub bits: u32,
    /// The target as big-endian bytes: a proof-of-work hash at or below it wins ([POW-3]).
    pub target: [u8; 32],
    /// The RandomX key of the block ([POW-2]).
    pub seed_hash: BlockHash,
    /// The next epoch's key, once its block exists.
    pub next_seed_hash: Option<BlockHash>,
    /// Earliest valid time.
    pub min_time: u64,
    /// What the coinbase may pay.
    pub coinbase_value: Amount,
    /// Transactions after the coinbase.
    pub txs: Vec<Transaction>,
    /// Sum of their fees.
    pub fees: Amount,
    /// The node's long-poll id for this template.
    pub longpollid: String,
    /// Set when a better job exists or this one was solved: workers move on.
    pub stale: AtomicBool,
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value, String> {
    v.get(name)
        .filter(|f| !f.is_null())
        .ok_or_else(|| format!("template has no {name}"))
}

fn u64_field(v: &Value, name: &str) -> Result<u64, String> {
    field(v, name)?
        .as_u64()
        .ok_or_else(|| format!("template {name} is not an integer"))
}

fn str_field<'a>(v: &'a Value, name: &str) -> Result<&'a str, String> {
    field(v, name)?
        .as_str()
        .ok_or_else(|| format!("template {name} is not a string"))
}

impl Job {
    /// Read a `getblocktemplate` result.
    pub fn from_template(v: &Value, id: u64) -> Result<Self, String> {
        let height = u32::try_from(u64_field(v, "height")?).map_err(|_| "height out of range")?;
        let prev_hash: BlockHash = str_field(v, "previousblockhash")?
            .parse()
            .map_err(|_| "bad previousblockhash")?;
        let bits = u32::from_str_radix(str_field(v, "bits")?, 16).map_err(|_| "bad bits")?;
        let target = target_from_compact(bits)
            .map_err(|e| format!("bad bits: {e:?}"))?
            .to_be_bytes::<32>();
        let version = u32::try_from(u64_field(v, "version")?).map_err(|_| "bad version")?;
        let mut txs = Vec::new();
        for t in field(v, "transactions")?
            .as_array()
            .ok_or("transactions is not a list")?
        {
            let bytes = hex::decode(str_field(t, "data")?).map_err(|_| "transaction is not hex")?;
            txs.push(decode::<Transaction>(&bytes).map_err(|e| format!("transaction: {e}"))?);
        }
        let seed_hash: BlockHash = str_field(v, "seed_hash")?
            .parse()
            .map_err(|_| "bad seed_hash")?;
        let next_seed_hash = match v.get("next_seed_hash") {
            None | Some(Value::Null) => None,
            Some(n) => Some(
                n.as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or("bad next_seed_hash")?,
            ),
        };
        Ok(Self {
            id,
            height,
            prev_hash,
            version,
            bits,
            target,
            seed_hash,
            next_seed_hash,
            min_time: u64_field(v, "mintime")?,
            coinbase_value: Amount::from_units(u64_field(v, "coinbasevalue")?),
            fees: Amount::from_units(u64_field(v, "fees")?),
            txs,
            longpollid: str_field(v, "longpollid")?.to_owned(),
            stale: AtomicBool::new(false),
        })
    }

    /// True once workers should drop this job.
    pub fn is_stale(&self) -> bool {
        self.stale.load(Ordering::Relaxed)
    }

    /// An unsolved block (nonce 0) at `time` paying everything to `payee`. `extra` goes in the
    /// coinbase witness (cut to 100 bytes). The txid excludes witnesses, so varying it changes
    /// the header's witness root ([BLK-3]) rather than its merkle root: the header still
    /// changes, which gives each worker and each roll a fresh nonce space.
    pub fn block(&self, payee: &OutputLock, extra: &[u8], time: u64) -> Block {
        let extra = extra.get(..MAX_COINBASE_DATA_LEN).unwrap_or(extra);
        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint::NULL,
                sequence: SEQUENCE_FINAL,
                witness: Witness(vec![extra.to_vec()]),
            }],
            outputs: vec![TxOut {
                value: self.coinbase_value,
                lock: payee.clone(),
            }],
            // [TX-7]: the coinbase commits to the height.
            lock_time: u64::from(self.height),
        };
        let mut txs = Vec::with_capacity(self.txs.len() + 1);
        txs.push(coinbase);
        txs.extend(self.txs.iter().cloned());
        let mut block = Block {
            header: BlockHeader {
                version: self.version,
                prev_hash: self.prev_hash,
                merkle_root: ltr_crypto::Hash256::ZERO,
                witness_root: ltr_crypto::Hash256::ZERO,
                time: time.max(self.min_time),
                bits: self.bits,
                nonce: 0,
            },
            txs,
        };
        if let (Some(m), Some(w)) = (block.compute_merkle_root(), block.compute_witness_root()) {
            block.header.merkle_root = m;
            block.header.witness_root = w;
        }
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_template_and_builds_a_consistent_block() {
        let tmpl = json!({
            "version": 1, "height": 7, "bits": "207fffff",
            "previousblockhash": "11".repeat(32),
            "mintime": 100, "curtime": 150, "coinbasevalue": 5_000_000_000u64, "fees": 0,
            "transactions": [], "longpollid": "3:4", "seed_hash": "33".repeat(32),
        });
        let job = Job::from_template(&tmpl, 1).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((job.height, job.bits, job.min_time), (7, 0x207f_ffff, 100));
        assert_eq!(job.target[0], 0x7f);
        let payee = ltr_consensus::testkit::TestKey::new(1).lock();
        let a = job.block(&payee, b"a", 50);
        let b = job.block(&payee, b"b", 200);
        assert_eq!(a.header.time, 100, "never before mintime");
        assert_eq!(b.header.time, 200);
        assert_eq!(
            a.header.merkle_root, b.header.merkle_root,
            "txids exclude witnesses"
        );
        assert_ne!(
            a.header.witness_root, b.header.witness_root,
            "extra changes the witness root"
        );
        assert_eq!(a.compute_witness_root(), Some(a.header.witness_root));
        assert_eq!(a.txs[0].lock_time, 7);
        let mut missing = tmpl.clone();
        missing["bits"] = json!(null);
        assert!(Job::from_template(&missing, 2).is_err());
    }
}
