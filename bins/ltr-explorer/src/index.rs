//! The explorer's index (`docs/EXPLORER.md`): the node's active chain in redb, applied and undone
//! one block per write transaction.

use std::collections::BTreeMap;
use std::path::Path;

use ltr_consensus::pow::{U256, block_work, target_from_compact};
use ltr_consensus::{Params, WitnessRules};
use ltr_crypto::sha256;
use ltr_primitives::encode::{Decode, Encode, Reader};
use ltr_primitives::lock::{VERSION_P2HYB, VERSION_P2SLH, VERSION_POLICY_TREE};
use ltr_primitives::{
    Block, BlockHash, BlockHeader, LockKind, OutPoint, OutputLock, Transaction, Txid,
};
use redb::{
    Database, ReadTransaction, ReadableDatabase, ReadableTable, ReadableTableMetadata, Table,
    TableDefinition,
};

use crate::error::{ExplorerError, Result};

const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const HEIGHTS: TableDefinition<'_, u32, &[u8]> = TableDefinition::new("heights");
const BLOCKS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("blocks");
const TXS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("txs");
const OUTPUTS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("outputs");
const ADDR_STATS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("addr_stats");
const ADDR_TXS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("addr_txs");
const ADDR_UTXOS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("addr_utxos");
/// Output statistics by class ([`output_class`]).
const OUT_STATS: TableDefinition<'_, u16, &[u8]> = TableDefinition::new("out_stats");
/// Blocks whose coinbase claimed less than it could: height → units left unclaimed.
const UNCLAIMED: TableDefinition<'_, u32, u64> = TableDefinition::new("unclaimed");
/// Day buckets of blocks ([`Bucket`]).
const BUCKETS: TableDefinition<'_, u32, &[u8]> = TableDefinition::new("buckets");
/// Reorganisations the explorer followed ([`Reorg`]), by sequence number: when, the fork height
/// and how many blocks were undone.
const REORGS: TableDefinition<'_, u64, &[u8]> = TableDefinition::new("reorgs");
/// The blocks each reorganisation undid: (sequence number, n) → height ‖ hash ‖ block time, n = 0
/// for the first undone (the highest).
const REORG_BLOCKS: TableDefinition<'_, (u64, u32), &[u8]> = TableDefinition::new("reorg_blocks");
/// File stamps (docs/EXPLORER.md, "File stamps"): digest ‖ height ‖ place in the block ‖ txid ‖
/// vout (the numbers big-endian, so a digest's stamps read in chain order) → nothing. One row per
/// transaction at most, for its first stamp output ([`ltr_primitives::stamp::first_in`]), so the
/// table never has more rows than the transaction table.
const STAMPS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("stamps");
/// Who each block paid: height → the encoded lock of the output that received the most from its
/// coinbase ([`payout_of`]); no row for a block whose coinbase has no spendable output. One row a
/// block, about 40 bytes.
const PAYOUTS: TableDefinition<'_, u32, &[u8]> = TableDefinition::new("payouts");

const TIP: &str = "tip";
const TOTALS: &str = "totals";
const SCHEMA: &str = "schema";
/// The sequence number of the reorganisation being undone, until the next block is applied.
const REORG_OPEN: &str = "reorg_open";
/// The tip the stamp table is complete for (as [`TIP`], empty for an index without blocks), written
/// with the tip by every block applied or undone. An explorer from before stamps were indexed moves
/// the tip without it, so when the two differ on opening (or the mark is missing) the stamp table
/// is rebuilt from the outputs: no stamp of a block that binary applied is missed, and none of a
/// block it undid is left behind.
const STAMPS_DONE: &str = "stamps";
/// The tip the payout table is complete for: kept and checked exactly as [`STAMPS_DONE`], so an
/// index from before payouts were kept, or moved by an older explorer, has the table rebuilt from
/// its outputs when it is opened.
const PAYOUTS_DONE: &str = "payouts";
/// 2: chain work, signatures and unclaimed amounts per block; totals, output statistics, day
/// buckets and the reorganisation log. 3: the blocks of a reorganisation are rows of their own,
/// written with each undo; P2SLH and hybrid spends count their signatures where active.
const SCHEMA_VERSION: u32 = 3;
/// Reorganisations kept in the log (the oldest go first).
pub const MAX_REORGS: u64 = 1_000;
/// Blocks listed per reorganisation at most ([`Reorg::blocks`]); its depth counts them all.
pub const MAX_REORG_BLOCKS_LISTED: u32 = 100;
/// The depth ranges of the reorganisation histogram ([`Snapshot::reorg_depths`]): (fewest,
/// most) blocks undone, `None` for an open end. Fixed, so the histogram takes the same memory
/// however many reorganisations there were.
pub const REORG_DEPTH_BUCKETS: [(u32, Option<u32>); 9] = [
    (1, Some(1)),
    (2, Some(2)),
    (3, Some(3)),
    (4, Some(6)),
    (7, Some(10)),
    (11, Some(20)),
    (21, Some(50)),
    (51, Some(100)),
    (101, None),
];

/// The bucket of [`REORG_DEPTH_BUCKETS`] that `depth` falls in (`None` for 0, which no entry has).
pub fn reorg_depth_bucket(depth: u32) -> Option<usize> {
    REORG_DEPTH_BUCKETS
        .iter()
        .position(|(lo, hi)| depth >= *lo && hi.is_none_or(|h| depth <= h))
}

/// The key of a stamp row ([`STAMPS`]).
fn stamp_key(
    digest: &ltr_crypto::Hash256,
    (height, position): (u32, u32),
    txid: &Txid,
    vout: u32,
) -> [u8; 76] {
    let mut k = [0u8; 76];
    k[..32].copy_from_slice(digest.as_bytes());
    k[32..36].copy_from_slice(&height.to_be_bytes());
    k[36..40].copy_from_slice(&position.to_be_bytes());
    k[40..72].copy_from_slice(txid.as_bytes());
    k[72..].copy_from_slice(&vout.to_be_bytes());
    k
}

/// One stamp the index holds: the block height, the transaction and its stamp output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StampRow {
    /// The block's height.
    pub height: u32,
    /// The transaction's place in the block.
    pub position: u32,
    /// The transaction.
    pub txid: Txid,
    /// Its stamp output.
    pub vout: u32,
}

fn stamp_row(k: &[u8]) -> Result<StampRow> {
    let num = |at: std::ops::Range<usize>| {
        k.get(at)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_be_bytes)
            .ok_or_else(|| corrupt("stamp key"))
    };
    let txid = k
        .get(40..72)
        .and_then(ltr_crypto::Hash256::from_slice)
        .ok_or_else(|| corrupt("stamp key"))?;
    Ok(StampRow {
        height: num(32..36)?,
        position: num(36..40)?,
        txid: Txid(txid),
        vout: num(72..76)?,
    })
}

/// The lock a block paid: the spendable output of its coinbase with the largest value, the first of
/// them when two are equal. A data carrier receives nothing and is never chosen; `None` when the
/// coinbase has no other output. The explorer's network page counts each block for the payout
/// address this names.
pub fn payout_of(coinbase: &Transaction) -> Option<&OutputLock> {
    let mut best: Option<&ltr_primitives::TxOut> = None;
    for o in &coinbase.outputs {
        if o.lock.is_unspendable() {
            continue;
        }
        if best.is_none_or(|b| o.value.units() > b.value.units()) {
            best = Some(o);
        }
    }
    best.map(|o| &o.lock)
}

/// The lock behind a payout row ([`Snapshot::payouts`]).
pub fn decode_lock(bytes: &[u8]) -> Result<OutputLock> {
    let mut r = Reader::new(bytes);
    let lock = OutputLock::decode_from(&mut r).map_err(corrupt)?;
    r.finish().map_err(corrupt)?;
    Ok(lock)
}

/// The class [`output_class`] gives a malformed lock (versions take 0–255).
pub const CLASS_MALFORMED: u16 = 256;

/// How outputs are counted in the output statistics: by lock version (0x00 data carrier, 0x01
/// P2PQH, 0x02 P2PQMS, 0x03 P2SLH and 0x04 hybrid where the network has activated them, otherwise
/// reserved like 0x05–0xFF), and [`CLASS_MALFORMED`] for a version 0x01 or 0x02 lock whose program
/// is not 32 bytes ([LOCK-4], which no valid block holds).
pub fn output_class(lock: &OutputLock) -> u16 {
    match lock.kind() {
        LockKind::Malformed => CLASS_MALFORMED,
        _ => u16::from(lock.version),
    }
}

/// Signatures an input carries, by the lock of the output it spends and the witness rules of the
/// spending block: one for P2PQH ([LOCK-2]), the non-empty signature slots for P2PQMS ([LOCK-3]),
/// where ADR 0016 is active one SLH-DSA signature for P2SLH ([LOCK-6]) and two (ML-DSA-65 and
/// SLH-DSA) for hybrid ([LOCK-7]); none for a reserved version (which consensus does not check,
/// [LOCK-5]).
pub fn signatures(
    spent: &OutputLock,
    witness: &ltr_primitives::Witness,
    rules: WitnessRules,
) -> u64 {
    match spent.kind() {
        LockKind::P2pqh(_) => 1,
        LockKind::P2pqms(_) => {
            let n = witness
                .items()
                .iter()
                .skip(1)
                .filter(|s| !s.is_empty())
                .count();
            u64::try_from(n).unwrap_or(u64::MAX)
        }
        LockKind::Reserved if rules.slh_dsa && spent.version == VERSION_P2SLH => 1,
        LockKind::Reserved if rules.slh_dsa && spent.version == VERSION_P2HYB => 2,
        // [PT-TREE]: the filled slots after the leaf, the path and (version 1) the preimage.
        LockKind::Reserved
            if rules.policy_tree
                && spent.version == VERSION_POLICY_TREE
                && spent.program.len() == 32 =>
        {
            let items = witness.items();
            let from = if items.first().and_then(|l| l.first()) == Some(&1) {
                3
            } else {
                2
            };
            let n = items.iter().skip(from).filter(|s| !s.is_empty()).count();
            u64::try_from(n).unwrap_or(u64::MAX)
        }
        LockKind::DataCarrier(_) | LockKind::Reserved | LockKind::Malformed => 0,
    }
}

/// Blocks per day bucket: a day of blocks at the network's target spacing (main 1,440, devnet
/// 2,880, regtest 144).
pub fn bucket_blocks(params: &Params) -> u32 {
    u32::try_from(86_400 / params.target_spacing.max(1))
        .unwrap_or(u32::MAX)
        .max(1)
}

/// The work of a block with `bits` ([CHAIN-1]).
pub fn work_of(bits: u32) -> Result<U256> {
    target_from_compact(bits)
        .map(block_work)
        .map_err(|e| corrupt(format!("bits {bits:#010x}: {e}")))
}

/// `SHA-256(encoded lock)`: the key every address table uses.
pub type AddrKey = [u8; 32];

/// The address key of `lock`.
pub fn addr_key(lock: &OutputLock) -> AddrKey {
    *sha256(&lock.encode()).as_bytes()
}

fn corrupt(what: impl std::fmt::Display) -> ExplorerError {
    ExplorerError::Corrupt(what.to_string())
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b).ok_or_else(|| corrupt("amount overflow"))
}

fn sub(a: u64, b: u64) -> Result<u64> {
    a.checked_sub(b).ok_or_else(|| corrupt("amount underflow"))
}

fn u32_of(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| corrupt("count overflow"))
}

fn u64_of(n: usize) -> Result<u64> {
    u64::try_from(n).map_err(|_| corrupt("count overflow"))
}

fn add32(a: u32, b: u32) -> Result<u32> {
    a.checked_add(b).ok_or_else(|| corrupt("count overflow"))
}

fn sub32(a: u32, b: u32) -> Result<u32> {
    a.checked_sub(b).ok_or_else(|| corrupt("count underflow"))
}

fn add_work(a: U256, b: U256) -> Result<U256> {
    a.checked_add(b)
        .ok_or_else(|| corrupt("chain work overflow"))
}

fn sub_work(a: U256, b: U256) -> Result<U256> {
    a.checked_sub(b)
        .ok_or_else(|| corrupt("chain work underflow"))
}

/// A block as the index keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockRow {
    /// The header.
    pub header: BlockHeader,
    /// Height.
    pub height: u32,
    /// Serialized size in bytes.
    pub size: u32,
    /// Weight.
    pub weight: u64,
    /// Number of transactions.
    pub tx_count: u32,
    /// Sum of the fees of its transactions (units).
    pub fees: u64,
    /// What its coinbase pays (units).
    pub reward: u64,
    /// What its coinbase could have claimed and did not: subsidy plus fees, less `reward`
    /// ([BLK-11] allows claiming less; the difference is never issued).
    pub unclaimed: u64,
    /// Inputs of its non-coinbase transactions.
    pub inputs: u32,
    /// Signatures in those inputs ([`signatures`]).
    pub sigs: u32,
    /// The work of the chain up to and including this block ([CHAIN-1]).
    pub chain_work: U256,
}

impl BlockRow {
    fn encode(&self) -> Vec<u8> {
        let mut out = self.header.encode();
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.weight.to_le_bytes());
        out.extend_from_slice(&self.tx_count.to_le_bytes());
        out.extend_from_slice(&self.fees.to_le_bytes());
        out.extend_from_slice(&self.reward.to_le_bytes());
        out.extend_from_slice(&self.unclaimed.to_le_bytes());
        out.extend_from_slice(&self.inputs.to_le_bytes());
        out.extend_from_slice(&self.sigs.to_le_bytes());
        out.extend_from_slice(&self.chain_work.to_be_bytes::<32>());
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let row = Self {
            header: BlockHeader::decode_from(&mut r).map_err(corrupt)?,
            height: r.u32().map_err(corrupt)?,
            size: r.u32().map_err(corrupt)?,
            weight: r.u64().map_err(corrupt)?,
            tx_count: r.u32().map_err(corrupt)?,
            fees: r.u64().map_err(corrupt)?,
            reward: r.u64().map_err(corrupt)?,
            unclaimed: r.u64().map_err(corrupt)?,
            inputs: r.u32().map_err(corrupt)?,
            sigs: r.u32().map_err(corrupt)?,
            chain_work: U256::from_be_bytes(r.array::<32>().map_err(corrupt)?),
        };
        r.finish().map_err(corrupt)?;
        Ok(row)
    }
}

/// What the index adds up as it applies blocks, and takes off as it undoes them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Everything the coinbases paid out (units).
    pub coinbase: u64,
    /// Every fee paid (units).
    pub fees: u64,
    /// What coinbases could have claimed and did not (units).
    pub unclaimed: u64,
    /// Blocks whose coinbase left something unclaimed.
    pub unclaimed_blocks: u64,
    /// Transactions, coinbases included.
    pub txs: u64,
    /// Inputs of non-coinbase transactions.
    pub inputs: u64,
    /// Signatures in them.
    pub sigs: u64,
}

impl Totals {
    const FIELDS: usize = 7;

    fn fields(&self) -> [u64; Self::FIELDS] {
        [
            self.coinbase,
            self.fees,
            self.unclaimed,
            self.unclaimed_blocks,
            self.txs,
            self.inputs,
            self.sigs,
        ]
    }

    fn encode(&self) -> Vec<u8> {
        self.fields().iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let mut f = [0u64; Self::FIELDS];
        for v in &mut f {
            *v = r.u64().map_err(corrupt)?;
        }
        r.finish().map_err(corrupt)?;
        let [
            coinbase,
            fees,
            unclaimed,
            unclaimed_blocks,
            txs,
            inputs,
            sigs,
        ] = f;
        Ok(Self {
            coinbase,
            fees,
            unclaimed,
            unclaimed_blocks,
            txs,
            inputs,
            sigs,
        })
    }

    /// Add (`undo` false) or take off (`undo` true) one block.
    fn apply(&mut self, row: &BlockRow, undo: bool) -> Result<()> {
        let f = if undo { sub } else { add };
        self.coinbase = f(self.coinbase, row.reward)?;
        self.fees = f(self.fees, row.fees)?;
        self.unclaimed = f(self.unclaimed, row.unclaimed)?;
        self.unclaimed_blocks = f(self.unclaimed_blocks, u64::from(row.unclaimed > 0))?;
        self.txs = f(self.txs, u64::from(row.tx_count))?;
        self.inputs = f(self.inputs, u64::from(row.inputs))?;
        self.sigs = f(self.sigs, u64::from(row.sigs))?;
        Ok(())
    }
}

/// Outputs of one class ([`output_class`]): every one created, and those still unspent. Data
/// carriers are never unspent: they never enter the UTXO set ([LOCK-1]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutStats {
    /// Outputs created.
    pub created: u64,
    /// Their value (units).
    pub created_value: u64,
    /// Outputs unspent.
    pub unspent: u64,
    /// Their value (units).
    pub unspent_value: u64,
}

impl OutStats {
    fn encode(&self) -> Vec<u8> {
        [
            self.created,
            self.created_value,
            self.unspent,
            self.unspent_value,
        ]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let s = Self {
            created: r.u64().map_err(corrupt)?,
            created_value: r.u64().map_err(corrupt)?,
            unspent: r.u64().map_err(corrupt)?,
            unspent_value: r.u64().map_err(corrupt)?,
        };
        r.finish().map_err(corrupt)?;
        Ok(s)
    }
}

/// The blocks of one day bucket: heights `index × B` to `index × B + B − 1`, B =
/// [`bucket_blocks`] (bucket 0 starts at block 1: the genesis block is not mined against the
/// clock, and its time is a constant set before launch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bucket {
    /// Blocks in it so far.
    pub blocks: u32,
    /// Their work.
    pub work: U256,
    /// Time of its first block.
    pub first_time: u64,
    /// Time of its last block.
    pub last_time: u64,
    /// Height of its last block.
    pub last_height: u32,
    /// Bits of its last block.
    pub last_bits: u32,
    /// Transactions in its blocks, coinbases included.
    pub txs: u64,
    /// Signatures in its blocks.
    pub sigs: u64,
}

impl Bucket {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(80);
        out.extend_from_slice(&self.blocks.to_le_bytes());
        out.extend_from_slice(&self.work.to_be_bytes::<32>());
        out.extend_from_slice(&self.first_time.to_le_bytes());
        out.extend_from_slice(&self.last_time.to_le_bytes());
        out.extend_from_slice(&self.last_height.to_le_bytes());
        out.extend_from_slice(&self.last_bits.to_le_bytes());
        out.extend_from_slice(&self.txs.to_le_bytes());
        out.extend_from_slice(&self.sigs.to_le_bytes());
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let b = Self {
            blocks: r.u32().map_err(corrupt)?,
            work: U256::from_be_bytes(r.array::<32>().map_err(corrupt)?),
            first_time: r.u64().map_err(corrupt)?,
            last_time: r.u64().map_err(corrupt)?,
            last_height: r.u32().map_err(corrupt)?,
            last_bits: r.u32().map_err(corrupt)?,
            txs: r.u64().map_err(corrupt)?,
            sigs: r.u64().map_err(corrupt)?,
        };
        r.finish().map_err(corrupt)?;
        Ok(b)
    }
}

/// A day bucket as [`Index::buckets`] returns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BucketRow {
    /// Bucket number.
    pub index: u32,
    /// Its blocks.
    pub bucket: Bucket,
    /// Where its span starts: when the block before its first block was mined; for bucket 0,
    /// when block 1 was (the genesis block's time is a constant set before launch, not a mining
    /// time). Its blocks took `last_time − start_time`.
    pub start_time: u64,
    /// The work done in that span: the bucket's work, less block 1's for bucket 0.
    pub work: U256,
}

/// A reorganisation the explorer followed: blocks it undid because the node's active chain no
/// longer held them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reorg {
    /// Sequence number (0 for the first one this index recorded).
    pub seq: u64,
    /// When the explorer undid the first of them (its clock, Unix seconds).
    pub time: u64,
    /// The last block both chains share: the tip after the undo.
    pub fork_height: u32,
    /// Blocks undone.
    pub depth: u32,
    /// The first [`MAX_REORG_BLOCKS_LISTED`] blocks undone, highest first: (height, hash, the
    /// block's own time).
    pub blocks: Vec<(u32, BlockHash, u64)>,
}

impl Reorg {
    /// `time ‖ fork_height ‖ depth`; the blocks are rows of their own ([`REORG_BLOCKS`]).
    fn encode_head(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&self.time.to_le_bytes());
        out.extend_from_slice(&self.fork_height.to_le_bytes());
        out.extend_from_slice(&self.depth.to_le_bytes());
        out
    }

    fn decode_head(seq: u64, bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let reorg = Self {
            seq,
            time: r.u64().map_err(corrupt)?,
            fork_height: r.u32().map_err(corrupt)?,
            depth: r.u32().map_err(corrupt)?,
            blocks: Vec::new(),
        };
        r.finish().map_err(corrupt)?;
        Ok(reorg)
    }
}

fn encode_undone(block: &(u32, BlockHash, u64)) -> Vec<u8> {
    let (h, hash, t) = block;
    let mut out = Vec::with_capacity(44);
    out.extend_from_slice(&h.to_le_bytes());
    out.extend_from_slice(hash.as_bytes());
    out.extend_from_slice(&t.to_le_bytes());
    out
}

fn decode_undone(bytes: &[u8]) -> Result<(u32, BlockHash, u64)> {
    let mut r = Reader::new(bytes);
    let b = (
        r.u32().map_err(corrupt)?,
        BlockHash(r.hash().map_err(corrupt)?),
        r.u64().map_err(corrupt)?,
    );
    r.finish().map_err(corrupt)?;
    Ok(b)
}

/// Note in the reorganisation log that `block` (height, hash, its time) was undone, in the write
/// transaction that undoes it, so the log never disagrees with the index, even after a crash part
/// way through a reorganisation. Blocks undone with no block applied between them make one entry:
/// [`REORG_OPEN`] names it until [`Index::connect`] applies the next block.
fn note_undone(
    txn: &redb::WriteTransaction,
    meta: &mut Table<'_, &'static str, &'static [u8]>,
    block: &(u32, BlockHash, u64),
    now: u64,
) -> Result<()> {
    let mut reorgs = txn.open_table(REORGS)?;
    let mut blocks = txn.open_table(REORG_BLOCKS)?;
    let open = meta
        .get(REORG_OPEN)?
        .map(|v| decode_u64(v.value()))
        .transpose()?;
    let current = match open {
        Some(seq) => reorgs
            .get(seq)?
            .map(|v| Reorg::decode_head(seq, v.value()))
            .transpose()?,
        None => None,
    };
    let mut reorg = if let Some(r) = current {
        r
    } else {
        let seq = reorgs
            .last()?
            .map_or(0, |(k, _)| k.value().saturating_add(1));
        if let Some(old) = seq.checked_sub(MAX_REORGS) {
            reorgs.remove(old)?;
            blocks.retain_in((old, 0u32)..=(old, u32::MAX), |_, _| false)?;
        }
        meta.insert(REORG_OPEN, seq.to_le_bytes().as_slice())?;
        Reorg {
            seq,
            time: now,
            fork_height: 0,
            depth: 0,
            blocks: Vec::new(),
        }
    };
    blocks.insert((reorg.seq, reorg.depth), encode_undone(block).as_slice())?;
    reorg.depth = add32(reorg.depth, 1)?;
    reorg.fork_height = block.0.saturating_sub(1);
    reorgs.insert(reorg.seq, reorg.encode_head().as_slice())?;
    Ok(())
}

fn decode_u64(bytes: &[u8]) -> Result<u64> {
    let mut r = Reader::new(bytes);
    let v = r.u64().map_err(corrupt)?;
    r.finish().map_err(corrupt)?;
    Ok(v)
}

/// Where a confirmed transaction is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxLoc {
    /// Its block.
    pub block: BlockHash,
    /// That block's height.
    pub height: u32,
    /// Its position in the block (0: coinbase).
    pub position: u32,
    /// Its serialized size in bytes; `None` in rows written before the index kept it (their
    /// block's size bounds it).
    pub size: Option<u32>,
}

impl TxLoc {
    fn encode(&self) -> Vec<u8> {
        let mut out = self.block.as_bytes().to_vec();
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.position.to_le_bytes());
        if let Some(size) = self.size {
            out.extend_from_slice(&size.to_le_bytes());
        }
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let mut loc = Self {
            block: BlockHash(r.hash().map_err(corrupt)?),
            height: r.u32().map_err(corrupt)?,
            position: r.u32().map_err(corrupt)?,
            size: None,
        };
        if r.remaining() > 0 {
            loc.size = Some(r.u32().map_err(corrupt)?);
        }
        r.finish().map_err(corrupt)?;
        Ok(loc)
    }
}

/// A transaction output, spent or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRow {
    /// Value (units).
    pub value: u64,
    /// Height of the block that created it.
    pub height: u32,
    /// Created by a coinbase.
    pub coinbase: bool,
    /// The input that spends it, once spent: (txid, input index).
    pub spent_by: Option<(Txid, u32)>,
    /// Its lock.
    pub lock: OutputLock,
}

impl OutputRow {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&self.value.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.push(u8::from(self.coinbase));
        match &self.spent_by {
            None => out.push(0),
            Some((txid, vin)) => {
                out.push(1);
                out.extend_from_slice(txid.as_bytes());
                out.extend_from_slice(&vin.to_le_bytes());
            }
        }
        self.lock.encode_to(&mut out);
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let value = r.u64().map_err(corrupt)?;
        let height = r.u32().map_err(corrupt)?;
        let coinbase = r.u8().map_err(corrupt)? == 1;
        let spent_by = match r.u8().map_err(corrupt)? {
            0 => None,
            1 => Some((Txid(r.hash().map_err(corrupt)?), r.u32().map_err(corrupt)?)),
            other => return Err(corrupt(format!("output spent flag {other}"))),
        };
        let lock = OutputLock::decode_from(&mut r).map_err(corrupt)?;
        r.finish().map_err(corrupt)?;
        Ok(Self {
            value,
            height,
            coinbase,
            spent_by,
            lock,
        })
    }
}

/// Totals for one address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddrStats {
    /// Unspent value (units).
    pub balance: u64,
    /// Everything ever received.
    pub received: u64,
    /// Everything ever spent.
    pub sent: u64,
    /// Confirmed transactions touching it.
    pub tx_count: u32,
    /// Unspent outputs.
    pub utxo_count: u32,
}

impl AddrStats {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        for v in [self.balance, self.received, self.sent] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.tx_count.to_le_bytes());
        out.extend_from_slice(&self.utxo_count.to_le_bytes());
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let s = Self {
            balance: r.u64().map_err(corrupt)?,
            received: r.u64().map_err(corrupt)?,
            sent: r.u64().map_err(corrupt)?,
            tx_count: r.u32().map_err(corrupt)?,
            utxo_count: r.u32().map_err(corrupt)?,
        };
        r.finish().map_err(corrupt)?;
        Ok(s)
    }
}

/// One confirmed transaction in an address's history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddrTx {
    /// The transaction.
    pub txid: Txid,
    /// Its block's height.
    pub height: u32,
    /// Its place in the block.
    pub position: u32,
    /// Its block's time.
    pub time: u64,
    /// Paid to the address (units).
    pub received: u64,
    /// Spent from the address (units).
    pub sent: u64,
}

/// Where a page of an address's history starts: after a transaction (older ones), or before
/// one (newer ones), named by its block height and its place in the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrCursor {
    /// Transactions older than this one.
    Older(u32, u32),
    /// Transactions newer than this one.
    Newer(u32, u32),
}

/// A page of an address's history, newest first, and whether there is more on either side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddrTxPage {
    /// The transactions.
    pub txs: Vec<AddrTx>,
    /// Older transactions exist.
    pub more_older: bool,
    /// Newer transactions exist.
    pub more_newer: bool,
}

fn addr_tx_key(key: &AddrKey, height: u32, position: u32) -> [u8; 40] {
    let mut k = [0u8; 40];
    k[..32].copy_from_slice(key);
    k[32..36].copy_from_slice(&height.to_be_bytes());
    k[36..].copy_from_slice(&position.to_be_bytes());
    k
}

fn addr_utxo_key(key: &AddrKey, outpoint: &[u8]) -> Vec<u8> {
    let mut k = key.to_vec();
    k.extend_from_slice(outpoint);
    k
}

/// What one transaction did to one address.
#[derive(Default)]
struct Touch {
    received: u64,
    sent: u64,
    utxos_created: u32,
    utxos_spent: u32,
}

type T<'t> = Table<'t, &'static [u8], &'static [u8]>;

fn read_totals(meta: &impl ReadableTable<&'static str, &'static [u8]>) -> Result<Totals> {
    meta.get(TOTALS)?
        .map(|v| Totals::decode(v.value()))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// What one transaction did, as [`Tables::apply_tx`] reports it.
struct Applied {
    value_in: u64,
    value_out: u64,
    sigs: u64,
}

/// The tables one block touches, open in one write transaction.
struct Tables<'t> {
    outputs: T<'t>,
    txs: T<'t>,
    stats: T<'t>,
    addr_txs: T<'t>,
    addr_utxos: T<'t>,
    stamps: T<'t>,
    out_stats: Table<'t, u16, &'static [u8]>,
    /// Output statistics changed by this block, written back by [`Tables::finish`].
    classes: BTreeMap<u16, OutStats>,
}

impl<'t> Tables<'t> {
    fn open(txn: &'t redb::WriteTransaction) -> Result<Self> {
        Ok(Self {
            outputs: txn.open_table(OUTPUTS)?,
            txs: txn.open_table(TXS)?,
            stats: txn.open_table(ADDR_STATS)?,
            addr_txs: txn.open_table(ADDR_TXS)?,
            addr_utxos: txn.open_table(ADDR_UTXOS)?,
            stamps: txn.open_table(STAMPS)?,
            out_stats: txn.open_table(OUT_STATS)?,
            classes: BTreeMap::new(),
        })
    }

    /// Change the statistics of `lock`'s class; `f` fails on overflow or underflow.
    fn bump(
        &mut self,
        lock: &OutputLock,
        f: impl FnOnce(&mut OutStats) -> Option<()>,
    ) -> Result<()> {
        let class = output_class(lock);
        let current = match self.classes.get(&class) {
            Some(s) => *s,
            None => self
                .out_stats
                .get(class)?
                .map(|v| OutStats::decode(v.value()))
                .transpose()?
                .unwrap_or_default(),
        };
        let mut next = current;
        f(&mut next).ok_or_else(|| corrupt("output statistics out of range"))?;
        self.classes.insert(class, next);
        Ok(())
    }

    /// Write back the output statistics.
    fn finish(mut self) -> Result<()> {
        for (class, s) in std::mem::take(&mut self.classes) {
            if s == OutStats::default() {
                self.out_stats.remove(class)?;
            } else {
                self.out_stats.insert(class, s.encode().as_slice())?;
            }
        }
        Ok(())
    }

    fn output(&self, key: &[u8]) -> Result<Option<OutputRow>> {
        self.outputs
            .get(key)?
            .map(|v| OutputRow::decode(v.value()))
            .transpose()
    }

    fn stats(&self, key: &AddrKey) -> Result<AddrStats> {
        Ok(self
            .stats
            .get(key.as_slice())?
            .map(|v| AddrStats::decode(v.value()))
            .transpose()?
            .unwrap_or_default())
    }

    /// Mark the outputs a non-coinbase transaction spends as spent; returns (value in,
    /// signatures under `rules`, the spending block's).
    fn spend_inputs(
        &mut self,
        tx: &Transaction,
        txid: Txid,
        rules: WitnessRules,
        touched: &mut BTreeMap<AddrKey, Touch>,
    ) -> Result<(u64, u64)> {
        let mut value_in = 0u64;
        let mut sigs = 0u64;
        for (vin, input) in tx.inputs.iter().enumerate() {
            let key = input.prevout.encode();
            let mut out = self.output(&key)?.ok_or_else(|| {
                corrupt(format!(
                    "{txid} spends unknown output {}:{}",
                    input.prevout.txid, input.prevout.vout
                ))
            })?;
            if out.spent_by.is_some() {
                return Err(corrupt(format!(
                    "{}:{} spent twice",
                    input.prevout.txid, input.prevout.vout
                )));
            }
            out.spent_by = Some((txid, u32_of(vin)?));
            self.outputs
                .insert(key.as_slice(), out.encode().as_slice())?;
            value_in = add(value_in, out.value)?;
            sigs = add(sigs, signatures(&out.lock, &input.witness, rules))?;
            self.bump(&out.lock, |s| {
                s.unspent = s.unspent.checked_sub(1)?;
                s.unspent_value = s.unspent_value.checked_sub(out.value)?;
                Some(())
            })?;
            if !out.lock.is_unspendable() {
                let k = addr_key(&out.lock);
                let t = touched.entry(k).or_default();
                t.sent = add(t.sent, out.value)?;
                t.utxos_spent += 1;
                self.addr_utxos.remove(addr_utxo_key(&k, &key).as_slice())?;
            }
        }
        Ok((value_in, sigs))
    }

    /// Apply one transaction, in a block with witness rules `rules`.
    fn apply_tx(
        &mut self,
        tx: &Transaction,
        at: TxLoc,
        time: u64,
        rules: WitnessRules,
    ) -> Result<Applied> {
        let txid = tx.txid();
        let coinbase = tx.is_coinbase();
        let mut touched: BTreeMap<AddrKey, Touch> = BTreeMap::new();
        let (value_in, sigs) = if coinbase {
            (0, 0)
        } else {
            self.spend_inputs(tx, txid, rules, &mut touched)?
        };
        let mut value_out = 0u64;
        for (n, o) in tx.outputs.iter().enumerate() {
            let value = o.value.units();
            value_out = add(value_out, value)?;
            let key = OutPoint::new(txid, u32_of(n)?).encode();
            let out = OutputRow {
                value,
                height: at.height,
                coinbase,
                spent_by: None,
                lock: o.lock.clone(),
            };
            self.outputs
                .insert(key.as_slice(), out.encode().as_slice())?;
            let spendable = !o.lock.is_unspendable();
            self.bump(&o.lock, |s| {
                s.created = s.created.checked_add(1)?;
                s.created_value = s.created_value.checked_add(value)?;
                if spendable {
                    s.unspent = s.unspent.checked_add(1)?;
                    s.unspent_value = s.unspent_value.checked_add(value)?;
                }
                Some(())
            })?;
            if spendable {
                let k = addr_key(&o.lock);
                let t = touched.entry(k).or_default();
                t.received = add(t.received, value)?;
                t.utxos_created += 1;
                self.addr_utxos
                    .insert(addr_utxo_key(&k, &key).as_slice(), [].as_slice())?;
            }
        }
        self.txs
            .insert(txid.as_bytes().as_slice(), at.encode().as_slice())?;
        if let Some((vout, digest)) = ltr_primitives::stamp::first_in(tx) {
            self.stamps.insert(
                stamp_key(&digest, (at.height, at.position), &txid, vout).as_slice(),
                [].as_slice(),
            )?;
        }
        for (k, t) in touched {
            let mut s = self.stats(&k)?;
            s.received = add(s.received, t.received)?;
            s.sent = add(s.sent, t.sent)?;
            s.balance = sub(add(s.balance, t.received)?, t.sent)?;
            s.tx_count = s
                .tx_count
                .checked_add(1)
                .ok_or_else(|| corrupt("tx count"))?;
            s.utxo_count = s
                .utxo_count
                .checked_add(t.utxos_created)
                .and_then(|c| c.checked_sub(t.utxos_spent))
                .ok_or_else(|| corrupt("utxo count"))?;
            self.stats.insert(k.as_slice(), s.encode().as_slice())?;
            let mut v = txid.as_bytes().to_vec();
            v.extend_from_slice(&time.to_le_bytes());
            v.extend_from_slice(&t.received.to_le_bytes());
            v.extend_from_slice(&t.sent.to_le_bytes());
            self.addr_txs.insert(
                addr_tx_key(&k, at.height, at.position).as_slice(),
                v.as_slice(),
            )?;
        }
        Ok(Applied {
            value_in,
            value_out,
            sigs,
        })
    }

    /// Undo one transaction (the last applied one still in place).
    fn undo_tx(&mut self, tx: &Transaction, height: u32, position: u32) -> Result<()> {
        let txid = tx.txid();
        let mut touched: BTreeMap<AddrKey, Touch> = BTreeMap::new();
        for n in 0..tx.outputs.len() {
            let key = OutPoint::new(txid, u32_of(n)?).encode();
            let out = self
                .output(&key)?
                .ok_or_else(|| corrupt("undoing an output that is not indexed"))?;
            if out.spent_by.is_some() {
                return Err(corrupt("undoing an output that is still spent"));
            }
            self.outputs.remove(key.as_slice())?;
            let spendable = !out.lock.is_unspendable();
            self.bump(&out.lock, |s| {
                s.created = s.created.checked_sub(1)?;
                s.created_value = s.created_value.checked_sub(out.value)?;
                if spendable {
                    s.unspent = s.unspent.checked_sub(1)?;
                    s.unspent_value = s.unspent_value.checked_sub(out.value)?;
                }
                Some(())
            })?;
            if spendable {
                let k = addr_key(&out.lock);
                let t = touched.entry(k).or_default();
                t.received = add(t.received, out.value)?;
                t.utxos_created += 1;
                self.addr_utxos.remove(addr_utxo_key(&k, &key).as_slice())?;
            }
        }
        if !tx.is_coinbase() {
            for (vin, input) in tx.inputs.iter().enumerate() {
                let key = input.prevout.encode();
                let mut out = self
                    .output(&key)?
                    .ok_or_else(|| corrupt("undoing a spend of an unknown output"))?;
                if out.spent_by != Some((txid, u32_of(vin)?)) {
                    return Err(corrupt("undoing a spend recorded differently"));
                }
                out.spent_by = None;
                self.outputs
                    .insert(key.as_slice(), out.encode().as_slice())?;
                self.bump(&out.lock, |s| {
                    s.unspent = s.unspent.checked_add(1)?;
                    s.unspent_value = s.unspent_value.checked_add(out.value)?;
                    Some(())
                })?;
                if !out.lock.is_unspendable() {
                    let k = addr_key(&out.lock);
                    let t = touched.entry(k).or_default();
                    t.sent = add(t.sent, out.value)?;
                    t.utxos_spent += 1;
                    self.addr_utxos
                        .insert(addr_utxo_key(&k, &key).as_slice(), [].as_slice())?;
                }
            }
        }
        self.txs.remove(txid.as_bytes().as_slice())?;
        if let Some((vout, digest)) = ltr_primitives::stamp::first_in(tx) {
            self.stamps
                .remove(stamp_key(&digest, (height, position), &txid, vout).as_slice())?;
        }
        for (k, t) in touched {
            let mut s = self.stats(&k)?;
            s.received = sub(s.received, t.received)?;
            s.sent = sub(s.sent, t.sent)?;
            s.balance = sub(add(s.balance, t.sent)?, t.received)?;
            s.tx_count = s
                .tx_count
                .checked_sub(1)
                .ok_or_else(|| corrupt("tx count"))?;
            s.utxo_count = s
                .utxo_count
                .checked_add(t.utxos_spent)
                .and_then(|c| c.checked_sub(t.utxos_created))
                .ok_or_else(|| corrupt("utxo count"))?;
            if s.tx_count == 0 {
                self.stats.remove(k.as_slice())?;
            } else {
                self.stats.insert(k.as_slice(), s.encode().as_slice())?;
            }
            self.addr_txs
                .remove(addr_tx_key(&k, height, position).as_slice())?;
        }
        Ok(())
    }
}

/// The index.
pub struct Index {
    db: Database,
    params: &'static Params,
}

impl Index {
    /// Open or create the index of a chain with `params` at `path`.
    pub fn open(path: &Path, params: &'static Params) -> Result<Self> {
        let db = Database::create(path)?;
        let txn = db.begin_write()?;
        {
            let mut meta = txn.open_table(META)?;
            let version = meta.get(SCHEMA)?.map(|v| v.value().to_vec());
            match version {
                None => {
                    meta.insert(SCHEMA, SCHEMA_VERSION.to_le_bytes().as_slice())?;
                    meta.insert(STAMPS_DONE, [].as_slice())?;
                    meta.insert(PAYOUTS_DONE, [].as_slice())?;
                }
                Some(v) if v == SCHEMA_VERSION.to_le_bytes() => {}
                Some(_) => {
                    return Err(corrupt(format!(
                        "{} has another index format: delete it to rebuild",
                        path.display()
                    )));
                }
            }
            txn.open_table(HEIGHTS)?;
            txn.open_table(BLOCKS)?;
            txn.open_table(TXS)?;
            txn.open_table(OUTPUTS)?;
            txn.open_table(ADDR_STATS)?;
            txn.open_table(ADDR_TXS)?;
            txn.open_table(ADDR_UTXOS)?;
            txn.open_table(OUT_STATS)?;
            txn.open_table(UNCLAIMED)?;
            txn.open_table(BUCKETS)?;
            txn.open_table(REORGS)?;
            txn.open_table(REORG_BLOCKS)?;
            txn.open_table(STAMPS)?;
            txn.open_table(PAYOUTS)?;
            let tip = meta.get(TIP)?.map_or_else(Vec::new, |v| v.value().to_vec());
            let mark = meta.get(STAMPS_DONE)?.map(|v| v.value().to_vec());
            if mark.as_deref() != Some(tip.as_slice()) {
                txn.delete_table(STAMPS)?;
                txn.open_table(STAMPS)?;
                backfill_stamps(&txn)?;
                meta.insert(STAMPS_DONE, tip.as_slice())?;
            }
            let mark = meta.get(PAYOUTS_DONE)?.map(|v| v.value().to_vec());
            if mark.as_deref() != Some(tip.as_slice()) {
                txn.delete_table(PAYOUTS)?;
                txn.open_table(PAYOUTS)?;
                backfill_payouts(&txn)?;
                meta.insert(PAYOUTS_DONE, tip.as_slice())?;
            }
        }
        txn.commit()?;
        Ok(Self { db, params })
    }

    /// The stamps of `digest`, earliest first, at most `limit`, and whether there are more.
    pub fn stamps(
        &self,
        digest: &ltr_crypto::Hash256,
        limit: usize,
    ) -> Result<(Vec<StampRow>, bool)> {
        self.snapshot()?.stamps(digest, limit)
    }

    /// A consistent view of the index for several reads: whatever the sync thread commits
    /// meanwhile, every read through it sees the same indexed state.
    pub fn snapshot(&self) -> Result<Snapshot> {
        Ok(Snapshot {
            txn: self.db.begin_read()?,
            params: self.params,
        })
    }

    /// Height and hash of the last indexed block.
    pub fn tip(&self) -> Result<Option<(u32, BlockHash)>> {
        self.snapshot()?.tip()
    }

    /// Coins issued so far (units): coinbase payouts minus the fees they collected. A coinbase
    /// that claims less than the fees destroys the rest, so this is counted over the whole
    /// chain, not block by block.
    pub fn supply(&self) -> Result<u64> {
        let t = self.totals()?;
        sub(t.coinbase, t.fees)
    }

    /// The running totals.
    pub fn totals(&self) -> Result<Totals> {
        self.snapshot()?.totals()
    }

    /// Output statistics by class ([`output_class`]), for every class that has outputs.
    pub fn out_stats(&self) -> Result<Vec<(u16, OutStats)>> {
        self.snapshot()?.out_stats()
    }

    /// Up to `limit` blocks whose coinbase claimed less than it could, newest first:
    /// (height, units unclaimed).
    pub fn unclaimed(&self, limit: usize) -> Result<Vec<(u32, u64)>> {
        self.snapshot()?.unclaimed(limit)
    }

    /// The newest `limit` day buckets, oldest first.
    pub fn buckets(&self, limit: usize) -> Result<Vec<BucketRow>> {
        self.snapshot()?.buckets(limit)
    }

    /// Up to `limit` recorded reorganisations, newest first, and how many were ever recorded.
    pub fn reorgs(&self, limit: usize) -> Result<(u64, Vec<Reorg>)> {
        self.snapshot()?.reorgs(limit)
    }

    /// The active-chain block at `height`.
    pub fn block_at(&self, height: u32) -> Result<Option<BlockRow>> {
        self.snapshot()?.block_at(height)
    }

    /// The active-chain block at `height`.
    pub fn hash_at(&self, height: u32) -> Result<Option<BlockHash>> {
        self.snapshot()?.hash_at(height)
    }

    /// A block of the active chain, by hash.
    pub fn block(&self, hash: &BlockHash) -> Result<Option<BlockRow>> {
        self.snapshot()?.block(hash)
    }

    /// Blocks at heights `below - 1` down to `below - limit` (newest first).
    pub fn blocks_below(&self, below: u32, limit: u32) -> Result<Vec<BlockRow>> {
        self.snapshot()?.blocks_below(below, limit)
    }

    /// Where a confirmed transaction is.
    pub fn tx(&self, txid: &Txid) -> Result<Option<TxLoc>> {
        let txn = self.db.begin_read()?;
        let txs = txn.open_table(TXS)?;
        let v = txs.get(txid.as_bytes().as_slice())?;
        v.map(|v| TxLoc::decode(v.value())).transpose()
    }

    /// An output by outpoint.
    pub fn output(&self, outpoint: &OutPoint) -> Result<Option<OutputRow>> {
        let txn = self.db.begin_read()?;
        let outputs = txn.open_table(OUTPUTS)?;
        let v = outputs.get(outpoint.encode().as_slice())?;
        v.map(|v| OutputRow::decode(v.value())).transpose()
    }

    /// Totals for an address.
    pub fn addr_stats(&self, key: &AddrKey) -> Result<AddrStats> {
        let txn = self.db.begin_read()?;
        let stats = txn.open_table(ADDR_STATS)?;
        let v = stats.get(key.as_slice())?;
        Ok(v.map(|v| AddrStats::decode(v.value()))
            .transpose()?
            .unwrap_or_default())
    }

    /// A page of at most `limit` entries of an address's history, newest first: the newest
    /// (`at` is `None`), or those older or newer than a cursor. Keyed: the cost is the page,
    /// however deep in the history it is.
    pub fn addr_txs(
        &self,
        key: &AddrKey,
        at: Option<AddrCursor>,
        limit: usize,
    ) -> Result<AddrTxPage> {
        use std::ops::Bound::{Excluded, Included};
        let txn = self.db.begin_read()?;
        let table = txn.open_table(ADDR_TXS)?;
        let first = addr_tx_key(key, 0, 0);
        let last = addr_tx_key(key, u32::MAX, u32::MAX);
        let take = limit.saturating_add(1);
        let mut rows = Vec::new();
        let (more_older, more_newer) = match at {
            None => {
                for item in table
                    .range(first.as_slice()..=last.as_slice())?
                    .rev()
                    .take(take)
                {
                    rows.push(Self::addr_tx(item?)?);
                }
                (rows.len() > limit, false)
            }
            Some(AddrCursor::Older(h, p)) => {
                let cursor = addr_tx_key(key, h, p);
                let range = (Included(first.as_slice()), Excluded(cursor.as_slice()));
                for item in table.range(range)?.rev().take(take) {
                    rows.push(Self::addr_tx(item?)?);
                }
                let newer = table
                    .range((Included(cursor.as_slice()), Included(last.as_slice())))?
                    .next()
                    .is_some();
                (rows.len() > limit, newer)
            }
            Some(AddrCursor::Newer(h, p)) => {
                let cursor = addr_tx_key(key, h, p);
                let range = (Excluded(cursor.as_slice()), Included(last.as_slice()));
                for item in table.range(range)?.take(take) {
                    rows.push(Self::addr_tx(item?)?);
                }
                let older = table
                    .range((Included(first.as_slice()), Included(cursor.as_slice())))?
                    .next_back()
                    .is_some();
                let newer = rows.len() > limit;
                rows.truncate(limit);
                rows.reverse();
                (older, newer)
            }
        };
        rows.truncate(limit);
        Ok(AddrTxPage {
            txs: rows,
            more_older,
            more_newer,
        })
    }

    /// One entry of an address's history from its key and value.
    fn addr_tx(
        (k, v): (
            redb::AccessGuard<'_, &'static [u8]>,
            redb::AccessGuard<'_, &'static [u8]>,
        ),
    ) -> Result<AddrTx> {
        let place = |at: std::ops::Range<usize>| {
            k.value()
                .get(at)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_be_bytes)
                .ok_or_else(|| corrupt("address history key"))
        };
        let (height, position) = (place(32..36)?, place(36..40)?);
        let mut r = Reader::new(v.value());
        Ok(AddrTx {
            txid: Txid(r.hash().map_err(corrupt)?),
            height,
            position,
            time: r.u64().map_err(corrupt)?,
            received: r.u64().map_err(corrupt)?,
            sent: r.u64().map_err(corrupt)?,
        })
    }

    /// Up to `limit` unspent outputs of an address.
    pub fn addr_utxos(&self, key: &AddrKey, limit: usize) -> Result<Vec<(OutPoint, OutputRow)>> {
        let txn = self.db.begin_read()?;
        let table = txn.open_table(ADDR_UTXOS)?;
        let outputs = txn.open_table(OUTPUTS)?;
        let from = addr_utxo_key(key, &[0u8; 36]);
        let to = addr_utxo_key(key, &[0xFFu8; 36]);
        let mut out = Vec::new();
        for item in table.range(from.as_slice()..=to.as_slice())?.take(limit) {
            let (k, _) = item?;
            let op_bytes = k.value().get(32..).ok_or_else(|| corrupt("utxo key"))?;
            let op: OutPoint = ltr_primitives::decode(op_bytes).map_err(corrupt)?;
            let row = outputs
                .get(op_bytes)?
                .ok_or_else(|| corrupt("address utxo without output"))?;
            out.push((op, OutputRow::decode(row.value())?));
        }
        Ok(out)
    }

    /// Apply `block` at `height` on top of the tip. Atomic.
    pub fn connect(&self, block: &Block, height: u32) -> Result<BlockRow> {
        let hash = block.hash();
        let txn = self.db.begin_write()?;
        let row;
        {
            let mut meta = txn.open_table(META)?;
            let tip = meta.get(TIP)?.map(|v| decode_tip(v.value())).transpose()?;
            let extends = match tip {
                None => height == 0,
                Some((h, t)) => h.checked_add(1) == Some(height) && t == block.header.prev_hash,
            };
            if !extends {
                return Err(corrupt(format!(
                    "block {hash} at {height} does not extend the index tip"
                )));
            }
            let mut blocks = txn.open_table(BLOCKS)?;
            let parent_work = match tip {
                None => U256::ZERO,
                Some((_, parent)) => {
                    blocks
                        .get(parent.as_bytes().as_slice())?
                        .map(|v| BlockRow::decode(v.value()))
                        .transpose()?
                        .ok_or_else(|| corrupt("tip without block row"))?
                        .chain_work
                }
            };
            let mut tables = Tables::open(&txn)?;
            let rules = self.params.witness_rules(height);
            let (mut fees, mut reward, mut inputs, mut sigs) = (0u64, 0u64, 0u64, 0u64);
            for (pos, tx) in block.txs.iter().enumerate() {
                let at = TxLoc {
                    block: hash,
                    height,
                    position: u32_of(pos)?,
                    size: Some(u32_of(tx.total_size())?),
                };
                let a = tables.apply_tx(tx, at, block.header.time, rules)?;
                if tx.is_coinbase() {
                    reward = a.value_out;
                } else {
                    fees = add(fees, sub(a.value_in, a.value_out)?)?;
                    inputs = add(inputs, u64_of(tx.inputs.len())?)?;
                    sigs = add(sigs, a.sigs)?;
                }
            }
            tables.finish()?;
            // [BLK-11]: the coinbase pays at most the subsidy plus the fees. The genesis block
            // is not mined under that rule (it is this network's own, compared whole).
            let allowed = if height == 0 {
                reward
            } else {
                add(self.params.subsidy(height).units(), fees)?
            };
            let unclaimed = allowed.checked_sub(reward).ok_or_else(|| {
                corrupt(format!(
                    "its coinbase claims {reward} units, more than the subsidy and fees allow \
                     ({allowed}) [BLK-11]"
                ))
            })?;
            row = BlockRow {
                header: block.header,
                height,
                size: u32_of(block.encode().len())?,
                weight: block.weight(),
                tx_count: u32_of(block.txs.len())?,
                fees,
                reward,
                unclaimed,
                inputs: u32::try_from(inputs).map_err(|_| corrupt("input count"))?,
                sigs: u32::try_from(sigs).map_err(|_| corrupt("signature count"))?,
                chain_work: add_work(parent_work, work_of(block.header.bits)?)?,
            };
            txn.open_table(HEIGHTS)?
                .insert(height, hash.as_bytes().as_slice())?;
            blocks.insert(hash.as_bytes().as_slice(), row.encode().as_slice())?;
            if unclaimed > 0 {
                txn.open_table(UNCLAIMED)?.insert(height, unclaimed)?;
            }
            if let Some(lock) = block
                .txs
                .first()
                .filter(|t| t.is_coinbase())
                .and_then(payout_of)
            {
                txn.open_table(PAYOUTS)?
                    .insert(height, lock.encode().as_slice())?;
            }
            if height > 0 {
                self.bucket_add(&txn, &row)?;
            }
            let mut totals = read_totals(&meta)?;
            totals.apply(&row, false)?;
            meta.insert(TOTALS, totals.encode().as_slice())?;
            meta.insert(TIP, encode_tip(height, &hash).as_slice())?;
            meta.insert(STAMPS_DONE, encode_tip(height, &hash).as_slice())?;
            meta.insert(PAYOUTS_DONE, encode_tip(height, &hash).as_slice())?;
            // A block applied ends the reorganisation being undone, if any.
            meta.remove(REORG_OPEN)?;
        }
        txn.commit()?;
        Ok(row)
    }

    /// Undo `block`, the tip at `height`, because the node's active chain no longer holds it,
    /// and note it in the reorganisation log (`now`: this machine's clock). Atomic: the undo and
    /// the log entry are one write transaction.
    pub fn disconnect(&self, block: &Block, height: u32, now: u64) -> Result<()> {
        let hash = block.hash();
        let txn = self.db.begin_write()?;
        {
            let mut meta = txn.open_table(META)?;
            let tip = meta.get(TIP)?.map(|v| decode_tip(v.value())).transpose()?;
            if tip != Some((height, hash)) {
                return Err(corrupt(format!("block {hash} at {height} is not the tip")));
            }
            let mut blocks = txn.open_table(BLOCKS)?;
            let row = blocks
                .get(hash.as_bytes().as_slice())?
                .map(|v| BlockRow::decode(v.value()))
                .transpose()?
                .ok_or_else(|| corrupt("tip without block row"))?;
            let mut tables = Tables::open(&txn)?;
            for (pos, tx) in block.txs.iter().enumerate().rev() {
                tables.undo_tx(tx, height, u32_of(pos)?)?;
            }
            tables.finish()?;
            if height > 0 {
                let parent = blocks
                    .get(block.header.prev_hash.as_bytes().as_slice())?
                    .map(|v| BlockRow::decode(v.value()))
                    .transpose()?
                    .ok_or_else(|| corrupt("block without parent row"))?;
                self.bucket_undo(&txn, &row, &parent)?;
            }
            txn.open_table(HEIGHTS)?.remove(height)?;
            blocks.remove(hash.as_bytes().as_slice())?;
            txn.open_table(UNCLAIMED)?.remove(height)?;
            txn.open_table(PAYOUTS)?.remove(height)?;
            let mut totals = read_totals(&meta)?;
            totals.apply(&row, true)?;
            meta.insert(TOTALS, totals.encode().as_slice())?;
            if height == 0 {
                meta.remove(TIP)?;
                meta.insert(STAMPS_DONE, [].as_slice())?;
                meta.insert(PAYOUTS_DONE, [].as_slice())?;
            } else {
                let tip = encode_tip(height - 1, &block.header.prev_hash);
                meta.insert(TIP, tip.as_slice())?;
                meta.insert(STAMPS_DONE, tip.as_slice())?;
                meta.insert(PAYOUTS_DONE, tip.as_slice())?;
            }
            note_undone(&txn, &mut meta, &(height, hash, block.header.time), now)?;
        }
        txn.commit()?;
        Ok(())
    }
}

impl Index {
    /// Add the block of `row` to its day bucket.
    fn bucket_add(&self, txn: &redb::WriteTransaction, row: &BlockRow) -> Result<()> {
        let mut table = txn.open_table(BUCKETS)?;
        let index = row.height / bucket_blocks(self.params);
        let mut b = table
            .get(index)?
            .map(|v| Bucket::decode(v.value()))
            .transpose()?
            .unwrap_or_default();
        if b.blocks == 0 {
            b.first_time = row.header.time;
        }
        b.blocks = add32(b.blocks, 1)?;
        b.work = add_work(b.work, work_of(row.header.bits)?)?;
        b.last_time = row.header.time;
        b.last_height = row.height;
        b.last_bits = row.header.bits;
        b.txs = add(b.txs, u64::from(row.tx_count))?;
        b.sigs = add(b.sigs, u64::from(row.sigs))?;
        table.insert(index, b.encode().as_slice())?;
        Ok(())
    }

    /// Take the block of `row`, the tip, off its day bucket; `parent` becomes the bucket's last
    /// block if the bucket keeps any.
    fn bucket_undo(
        &self,
        txn: &redb::WriteTransaction,
        row: &BlockRow,
        parent: &BlockRow,
    ) -> Result<()> {
        let mut table = txn.open_table(BUCKETS)?;
        let index = row.height / bucket_blocks(self.params);
        let mut b = table
            .get(index)?
            .map(|v| Bucket::decode(v.value()))
            .transpose()?
            .ok_or_else(|| corrupt("block without bucket"))?;
        b.blocks = sub32(b.blocks, 1)?;
        if b.blocks == 0 {
            table.remove(index)?;
            return Ok(());
        }
        b.work = sub_work(b.work, work_of(row.header.bits)?)?;
        b.txs = sub(b.txs, u64::from(row.tx_count))?;
        b.sigs = sub(b.sigs, u64::from(row.sigs))?;
        b.last_time = parent.header.time;
        b.last_height = parent.height;
        b.last_bits = parent.header.bits;
        table.insert(index, b.encode().as_slice())?;
        Ok(())
    }
}

/// A consistent view of the index ([`Index::snapshot`]): one redb read transaction.
pub struct Snapshot {
    txn: ReadTransaction,
    params: &'static Params,
}

impl Snapshot {
    /// Height and hash of the last indexed block.
    pub fn tip(&self) -> Result<Option<(u32, BlockHash)>> {
        let meta = self.txn.open_table(META)?;
        let v = meta.get(TIP)?;
        v.map(|v| decode_tip(v.value())).transpose()
    }

    /// The last indexed block.
    pub fn tip_row(&self) -> Result<Option<BlockRow>> {
        match self.tip()? {
            Some((_, hash)) => self
                .block(&hash)?
                .ok_or_else(|| corrupt("tip without block"))
                .map(Some),
            None => Ok(None),
        }
    }

    /// The running totals.
    pub fn totals(&self) -> Result<Totals> {
        read_totals(&self.txn.open_table(META)?)
    }

    /// Output statistics by class ([`output_class`]), for every class that has outputs.
    pub fn out_stats(&self) -> Result<Vec<(u16, OutStats)>> {
        let table = self.txn.open_table(OUT_STATS)?;
        let mut out = Vec::new();
        for item in table.iter()? {
            let (k, v) = item?;
            out.push((k.value(), OutStats::decode(v.value())?));
        }
        Ok(out)
    }

    /// Up to `limit` blocks whose coinbase claimed less than it could, newest first:
    /// (height, units unclaimed).
    pub fn unclaimed(&self, limit: usize) -> Result<Vec<(u32, u64)>> {
        let table = self.txn.open_table(UNCLAIMED)?;
        let mut out = Vec::new();
        for item in table.iter()?.rev().take(limit) {
            let (k, v) = item?;
            out.push((k.value(), v.value()));
        }
        Ok(out)
    }

    /// Day buckets the chain has.
    pub fn bucket_count(&self) -> Result<u64> {
        Ok(self.txn.open_table(BUCKETS)?.len()?)
    }

    /// The newest `limit` day buckets, oldest first.
    pub fn buckets(&self, limit: usize) -> Result<Vec<BucketRow>> {
        let table = self.txn.open_table(BUCKETS)?;
        let size = bucket_blocks(self.params);
        let mut out = Vec::new();
        for item in table.iter()?.rev().take(limit) {
            let (k, v) = item?;
            let index = k.value();
            let bucket = Bucket::decode(v.value())?;
            let (start_time, work) = if index == 0 {
                // From block 1: the genesis block's time is a constant set before launch, so
                // the span and its work start with block 1.
                let first = self.row_at(1)?;
                let work = sub_work(bucket.work, work_of(first.header.bits)?)?;
                (first.header.time, work)
            } else {
                // The block before the bucket's first.
                let before = index
                    .checked_mul(size)
                    .and_then(|h| h.checked_sub(1))
                    .ok_or_else(|| corrupt("bucket out of range"))?;
                (self.row_at(before)?.header.time, bucket.work)
            };
            out.push(BucketRow {
                index,
                bucket,
                start_time,
                work,
            });
        }
        out.reverse();
        Ok(out)
    }

    /// Up to `limit` recorded reorganisations, newest first, and how many were ever recorded.
    pub fn reorgs(&self, limit: usize) -> Result<(u64, Vec<Reorg>)> {
        let table = self.txn.open_table(REORGS)?;
        let undone = self.txn.open_table(REORG_BLOCKS)?;
        let total = table
            .last()?
            .map_or(0, |(k, _)| k.value().saturating_add(1));
        let mut out = Vec::new();
        for item in table.iter()?.rev().take(limit) {
            let (k, v) = item?;
            let mut reorg = Reorg::decode_head(k.value(), v.value())?;
            for b in undone.range((reorg.seq, 0u32)..(reorg.seq, MAX_REORG_BLOCKS_LISTED))? {
                let (_, v) = b?;
                reorg.blocks.push(decode_undone(v.value())?);
            }
            out.push(reorg);
        }
        Ok((total, out))
    }

    /// How many of the kept reorganisations ([`MAX_REORGS`] at most) fall in each range of
    /// [`REORG_DEPTH_BUCKETS`], and how many were counted. Reads each entry's head only (16
    /// bytes, never its blocks) and keeps nothing but the counts.
    pub fn reorg_depths(&self) -> Result<(u64, [u64; REORG_DEPTH_BUCKETS.len()])> {
        let table = self.txn.open_table(REORGS)?;
        let mut counts = [0u64; REORG_DEPTH_BUCKETS.len()];
        let mut entries = 0u64;
        for item in table.iter()? {
            let (k, v) = item?;
            let reorg = Reorg::decode_head(k.value(), v.value())?;
            entries = entries.saturating_add(1);
            if let Some(n) = reorg_depth_bucket(reorg.depth).and_then(|i| counts.get_mut(i)) {
                *n = n.saturating_add(1);
            }
        }
        Ok((entries, counts))
    }

    /// The active-chain block at `height`.
    pub fn block_at(&self, height: u32) -> Result<Option<BlockRow>> {
        match self.hash_at(height)? {
            Some(hash) => self.block(&hash),
            None => Ok(None),
        }
    }

    /// The active-chain block at `height`, which must exist.
    pub fn row_at(&self, height: u32) -> Result<BlockRow> {
        self.block_at(height)?
            .ok_or_else(|| corrupt(format!("no block {height}")))
    }

    /// Where a confirmed transaction is.
    pub fn tx(&self, txid: &Txid) -> Result<Option<TxLoc>> {
        let txs = self.txn.open_table(TXS)?;
        let v = txs.get(txid.as_bytes().as_slice())?;
        v.map(|v| TxLoc::decode(v.value())).transpose()
    }

    /// The stamps of `digest`, earliest first, at most `limit`, and whether there are more: a
    /// range scan, so the cost is the rows returned however often the digest was stamped.
    pub fn stamps(
        &self,
        digest: &ltr_crypto::Hash256,
        limit: usize,
    ) -> Result<(Vec<StampRow>, bool)> {
        let table = self.txn.open_table(STAMPS)?;
        let first = stamp_key(digest, (0, 0), &Txid::ZERO, 0);
        let last = stamp_key(
            digest,
            (u32::MAX, u32::MAX),
            &Txid(ltr_crypto::Hash256::from_bytes([0xFF; 32])),
            u32::MAX,
        );
        let mut out = Vec::new();
        for item in table
            .range(first.as_slice()..=last.as_slice())?
            .take(limit.saturating_add(1))
        {
            let (k, _) = item?;
            out.push(stamp_row(k.value())?);
        }
        let more = out.len() > limit;
        out.truncate(limit);
        Ok((out, more))
    }

    /// The hash of the active-chain block at `height`.
    pub fn hash_at(&self, height: u32) -> Result<Option<BlockHash>> {
        let heights = self.txn.open_table(HEIGHTS)?;
        let v = heights.get(height)?;
        v.map(|v| hash_from(v.value())).transpose()
    }

    /// A block of the active chain, by hash.
    pub fn block(&self, hash: &BlockHash) -> Result<Option<BlockRow>> {
        let blocks = self.txn.open_table(BLOCKS)?;
        let v = blocks.get(hash.as_bytes().as_slice())?;
        v.map(|v| BlockRow::decode(v.value())).transpose()
    }

    /// The confirmed transactions of the address `key` from the place `(height, position)` on,
    /// oldest first, at most `limit`: a range scan of the history table, so the cost is the
    /// entries returned, however long the history is. Each is `(height, position, txid, block
    /// time)`.
    pub fn addr_history_from(
        &self,
        key: &AddrKey,
        from: (u32, u32),
        limit: usize,
    ) -> Result<Vec<(u32, u32, Txid, u64)>> {
        let table = self.txn.open_table(ADDR_TXS)?;
        let first = addr_tx_key(key, from.0, from.1);
        let last = addr_tx_key(key, u32::MAX, u32::MAX);
        let mut out = Vec::new();
        for item in table.range(first.as_slice()..=last.as_slice())?.take(limit) {
            let a = Index::addr_tx(item?)?;
            out.push((a.height, a.position, a.txid, a.time));
        }
        Ok(out)
    }

    /// The payout of each block from `from` to `to` (both included) that has one, oldest first:
    /// `each(height, lock)` gets the lock encoded as the table keeps it ([`decode_lock`] reads
    /// it). A range scan, so the cost is the rows read; a block whose coinbase had no spendable
    /// output has no row.
    pub fn payouts(&self, from: u32, to: u32, mut each: impl FnMut(u32, &[u8])) -> Result<()> {
        if from > to {
            return Ok(());
        }
        let table = self.txn.open_table(PAYOUTS)?;
        for item in table.range(from..=to)? {
            let (k, v) = item?;
            each(k.value(), v.value());
        }
        Ok(())
    }

    /// Blocks at heights `below - 1` down to `below - limit` (newest first).
    pub fn blocks_below(&self, below: u32, limit: u32) -> Result<Vec<BlockRow>> {
        let heights = self.txn.open_table(HEIGHTS)?;
        let blocks = self.txn.open_table(BLOCKS)?;
        let mut out = Vec::new();
        for item in heights.range(below.saturating_sub(limit)..below)?.rev() {
            let (_, hash) = item?;
            let row = blocks
                .get(hash.value())?
                .ok_or_else(|| corrupt("height without block"))?;
            out.push(BlockRow::decode(row.value())?);
        }
        Ok(out)
    }
}

/// Fill the (empty) stamp table from the indexed blocks: one pass over the outputs
/// (data carriers are never spent, so every stamp of the indexed blocks is there), keeping the
/// first stamp output of each transaction as [`Tables::apply_tx`] does, at the place the
/// transaction table gives it.
fn backfill_stamps(txn: &redb::WriteTransaction) -> Result<()> {
    let outputs = txn.open_table(OUTPUTS)?;
    let mut first: BTreeMap<Txid, (u32, ltr_crypto::Hash256)> = BTreeMap::new();
    for item in outputs.iter()? {
        let (k, v) = item?;
        let row = OutputRow::decode(v.value())?;
        let Some(digest) = ltr_primitives::stamp::of_lock(&row.lock) else {
            continue;
        };
        let op: OutPoint = ltr_primitives::decode(k.value()).map_err(corrupt)?;
        let e = first.entry(op.txid).or_insert((op.vout, digest));
        if op.vout < e.0 {
            *e = (op.vout, digest);
        }
    }
    drop(outputs);
    let txs = txn.open_table(TXS)?;
    let mut stamps = txn.open_table(STAMPS)?;
    for (txid, (vout, digest)) in first {
        let loc = txs
            .get(txid.as_bytes().as_slice())?
            .map(|v| TxLoc::decode(v.value()))
            .transpose()?
            .ok_or_else(|| corrupt(format!("output of {txid} without its transaction")))?;
        stamps.insert(
            stamp_key(&digest, (loc.height, loc.position), &txid, vout).as_slice(),
            [].as_slice(),
        )?;
    }
    Ok(())
}

/// Fill the (empty) payout table from the indexed blocks: one pass over the outputs, keeping for
/// each coinbase the spendable output of the largest value, the lowest output number among equals,
/// as [`payout_of`] chooses when a block is applied, at the height the transaction table gives.
fn backfill_payouts(txn: &redb::WriteTransaction) -> Result<()> {
    let outputs = txn.open_table(OUTPUTS)?;
    let mut best: BTreeMap<Txid, (u64, u32)> = BTreeMap::new();
    for item in outputs.iter()? {
        let (k, v) = item?;
        let row = OutputRow::decode(v.value())?;
        if !row.coinbase || row.lock.is_unspendable() {
            continue;
        }
        let op: OutPoint = ltr_primitives::decode(k.value()).map_err(corrupt)?;
        let e = best.entry(op.txid).or_insert((row.value, op.vout));
        if row.value > e.0 || (row.value == e.0 && op.vout < e.1) {
            *e = (row.value, op.vout);
        }
    }
    let txs = txn.open_table(TXS)?;
    let mut payouts = txn.open_table(PAYOUTS)?;
    for (txid, (_, vout)) in best {
        let loc = txs
            .get(txid.as_bytes().as_slice())?
            .map(|v| TxLoc::decode(v.value()))
            .transpose()?
            .ok_or_else(|| corrupt(format!("output of {txid} without its transaction")))?;
        let row = outputs
            .get(OutPoint::new(txid, vout).encode().as_slice())?
            .map(|v| OutputRow::decode(v.value()))
            .transpose()?
            .ok_or_else(|| corrupt(format!("output {txid}:{vout} vanished")))?;
        payouts.insert(loc.height, row.lock.encode().as_slice())?;
    }
    Ok(())
}

fn hash_from(bytes: &[u8]) -> Result<BlockHash> {
    let b: [u8; 32] = bytes.try_into().map_err(|_| corrupt("hash length"))?;
    Ok(BlockHash(ltr_crypto::Hash256::from_bytes(b)))
}

fn encode_tip(height: u32, hash: &BlockHash) -> Vec<u8> {
    let mut v = height.to_le_bytes().to_vec();
    v.extend_from_slice(hash.as_bytes());
    v
}

fn decode_tip(bytes: &[u8]) -> Result<(u32, BlockHash)> {
    let mut r = Reader::new(bytes);
    let h = r.u32().map_err(corrupt)?;
    let hash = BlockHash(r.hash().map_err(corrupt)?);
    r.finish().map_err(corrupt)?;
    Ok((h, hash))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use ltr_primitives::{Network, Witness};

    fn index() -> (tempfile::TempDir, Index) {
        let dir = tempfile::tempdir().unwrap();
        let index = Index::open(
            &dir.path().join("i.redb"),
            ltr_consensus::params(Network::Regtest),
        )
        .unwrap();
        (dir, index)
    }

    fn hash(n: u32) -> BlockHash {
        let mut b = [0u8; 32];
        b[..4].copy_from_slice(&n.to_le_bytes());
        BlockHash(ltr_crypto::Hash256::from_bytes(b))
    }

    #[test]
    fn a_transaction_row_keeps_its_size_and_rows_from_before_still_read() {
        let loc = TxLoc {
            block: hash(5),
            height: 5,
            position: 2,
            size: Some(1_234),
        };
        let bytes = loc.encode();
        assert_eq!(bytes.len(), 44);
        assert_eq!(TxLoc::decode(&bytes).unwrap(), loc);
        // A row written before the index kept sizes: no size, its block's bounds it.
        let old = TxLoc::decode(&bytes[..40]).unwrap();
        assert_eq!(old, TxLoc { size: None, ..loc });
        assert!(TxLoc::decode(&bytes[..42]).is_err());
    }

    #[test]
    fn a_reorganisation_deeper_than_ten_thousand_blocks_is_logged_and_read_back() {
        // Its blocks are rows of their own: any depth --max-reorg allows reads back (an entry
        // holding them inline was cut at 10,000 and then failed to decode).
        let (_dir, index) = index();
        let txn = index.db.begin_write().unwrap();
        {
            let mut meta = txn.open_table(META).unwrap();
            for i in 0..10_001u32 {
                let h = 20_000 - i;
                note_undone(&txn, &mut meta, &(h, hash(h), u64::from(h)), 77).unwrap();
            }
        }
        txn.commit().unwrap();
        let (recorded, list) = index.reorgs(10).unwrap();
        assert_eq!(recorded, 1);
        let r = &list[0];
        assert_eq!(
            (r.seq, r.time, r.depth, r.fork_height),
            (0, 77, 10_001, 9_999)
        );
        assert_eq!(r.blocks.len(), 100, "the first 100 undone are listed");
        assert_eq!(r.blocks[0], (20_000, hash(20_000), 20_000));
        assert_eq!(r.blocks[99], (19_901, hash(19_901), 19_901));
    }

    #[test]
    fn the_reorganisation_log_keeps_the_newest_thousand() {
        let (_dir, index) = index();
        let txn = index.db.begin_write().unwrap();
        {
            let mut meta = txn.open_table(META).unwrap();
            for i in 0..1_001u32 {
                note_undone(&txn, &mut meta, &(i + 1, hash(i), 0), u64::from(i)).unwrap();
                meta.remove(REORG_OPEN).unwrap(); // as a block applied would
            }
        }
        txn.commit().unwrap();
        let (recorded, list) = index.reorgs(2_000).unwrap();
        assert_eq!(recorded, 1_001);
        assert_eq!(list.len(), 1_000);
        // The histogram counts the kept entries only: 1,000 of depth 1.
        let (entries, counts) = index.snapshot().unwrap().reorg_depths().unwrap();
        assert_eq!(entries, 1_000);
        assert_eq!(counts, [1_000, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(list.last().unwrap().seq, 1, "the oldest went first");
        let snap = index.snapshot().unwrap();
        let undone = snap.txn.open_table(REORG_BLOCKS).unwrap();
        assert!(
            undone.get((0u64, 0u32)).unwrap().is_none(),
            "with its blocks"
        );
        assert_eq!(undone.len().unwrap(), 1_000);
    }

    #[test]
    fn the_reorganisation_histogram_counts_each_entry_by_its_depth() {
        // Entries of depth 1, 1, 2, 5, 100, 101 and 150: each in the range that holds it, the
        // ranges' edges included.
        let (_dir, index) = index();
        let txn = index.db.begin_write().unwrap();
        {
            let mut meta = txn.open_table(META).unwrap();
            let mut n = 0u32;
            for depth in [1u32, 1, 2, 5, 100, 101, 150] {
                for i in 0..depth {
                    n += 1;
                    note_undone(&txn, &mut meta, &(10_000 - i, hash(n), 0), 5).unwrap();
                }
                meta.remove(REORG_OPEN).unwrap(); // as a block applied would
            }
        }
        txn.commit().unwrap();
        let (entries, counts) = index.snapshot().unwrap().reorg_depths().unwrap();
        assert_eq!(entries, 7);
        assert_eq!(counts, [2, 1, 0, 1, 0, 0, 0, 1, 2]);
    }

    #[test]
    fn every_depth_falls_in_one_bucket() {
        assert_eq!(reorg_depth_bucket(0), None);
        for (i, (lo, hi)) in REORG_DEPTH_BUCKETS.iter().enumerate() {
            assert_eq!(reorg_depth_bucket(*lo), Some(i), "{lo}");
            if let Some(h) = hi {
                assert_eq!(reorg_depth_bucket(*h), Some(i), "{h}");
                assert_eq!(reorg_depth_bucket(h + 1), Some(i + 1), "{h} + 1");
            }
        }
        assert_eq!(
            reorg_depth_bucket(u32::MAX),
            Some(REORG_DEPTH_BUCKETS.len() - 1)
        );
    }

    #[test]
    fn signatures_follow_the_spending_blocks_rules() {
        // ADR 0016: where active, a P2SLH spend carries one (SLH-DSA) signature and a hybrid
        // spend two (ML-DSA-65 and SLH-DSA); elsewhere versions 0x03 and 0x04 are reserved, and
        // their spends carry none that consensus checks ([LOCK-5]).
        let lock = |version: u8| OutputLock {
            version,
            program: vec![7; 32],
        };
        let w = Witness(vec![vec![1], vec![2]]);
        let active = WitnessRules {
            slh_dsa: true,
            ..WitnessRules::BASE
        };
        let base = WitnessRules::BASE;
        assert_eq!(signatures(&lock(VERSION_P2SLH), &w, active), 1);
        assert_eq!(signatures(&lock(VERSION_P2HYB), &w, active), 2);
        assert_eq!(signatures(&lock(VERSION_P2SLH), &w, base), 0);
        assert_eq!(signatures(&lock(VERSION_P2HYB), &w, base), 0);
        assert_eq!(signatures(&lock(0x05), &w, active), 0);
        assert_eq!(signatures(&lock(0x01), &w, base), 1);
    }

    #[test]
    fn policy_tree_signatures_are_the_filled_slots() {
        // covers: [PT-TREE] [PT-SIG]
        // Where [PT-TREE] is active: the filled slots after the leaf and path, and after the
        // preimage for a version 1 leaf. Elsewhere version 0x05 is reserved: none.
        let tree = OutputLock {
            version: VERSION_POLICY_TREE,
            program: vec![7; 32],
        };
        let rules = WitnessRules {
            policy_tree: true,
            ..WitnessRules::BASE
        };
        let v0 = Witness(vec![vec![0], vec![], vec![1], vec![], vec![2]]);
        let v1 = Witness(vec![vec![1], vec![], vec![9; 32], vec![1], vec![]]);
        assert_eq!(signatures(&tree, &v0, rules), 2);
        assert_eq!(
            signatures(&tree, &v1, rules),
            1,
            "the preimage is no signature"
        );
        assert_eq!(signatures(&tree, &v0, WitnessRules::BASE), 0);
        let short = OutputLock {
            version: VERSION_POLICY_TREE,
            program: vec![7; 31],
        };
        assert_eq!(signatures(&short, &v0, rules), 0, "[LOCK-5]: not a tree");
    }
}
