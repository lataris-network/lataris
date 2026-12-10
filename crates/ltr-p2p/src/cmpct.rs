//! Compact block relay ([P2P-17], ADR 0012): a block announced by 6-byte short ids of its
//! transactions, rebuilt by the receiver from its own mempool.
//!
//! A one-minute block is up to about 1.5 MB, nearly all ML-DSA witnesses, and a peer has usually
//! seen every transaction already. A compact block of 300 payments is about 2 KB.

use std::collections::HashMap;
use std::sync::Arc;

use ltr_crypto::hash::{Tag, TaggedHasher};
use ltr_primitives::block::MAX_BLOCK_TXS;
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader, write_compact_size, write_vec};
use ltr_primitives::{Block, BlockHash, BlockHeader, Transaction, Wtxid};

/// The compact-block version this node speaks (`sendcmpct.version`).
pub const CMPCT_VERSION: u64 = 1;
/// Length of a short id.
pub const SHORT_ID_LEN: usize = 6;
/// Most transactions a compact block, `getblocktxn` or `blocktxn` may name ([P2P-17]).
pub const MAX_CMPCT_TXS: usize = MAX_BLOCK_TXS;
/// Smallest transaction encoding: version, two empty counts, lock time.
const MIN_TX_SIZE: usize = 4 + 1 + 1 + 8;

/// A transaction's short id in one compact block.
pub type ShortId = [u8; SHORT_ID_LEN];

/// Computes short ids for one compact block: the first 6 bytes of
/// `TaggedHash("LTR/cmpct", header ‖ nonce ‖ wtxid)`.
///
/// `header ‖ nonce` is 128 bytes, two SHA-256 blocks after the 64-byte tag prefix, so the state
/// after them is kept and each short id costs one more compression.
#[derive(Clone)]
pub struct ShortIdHasher(TaggedHasher);

impl ShortIdHasher {
    /// The hasher of the compact block with `header` and `nonce`.
    pub fn new(header: &BlockHeader, nonce: u64) -> Self {
        let mut h = TaggedHasher::new(Tag::Cmpct);
        h.update(&header.to_bytes());
        h.update(&nonce.to_le_bytes());
        Self(h)
    }

    /// The short id of the transaction with `wtxid`.
    pub fn id(&self, wtxid: &Wtxid) -> ShortId {
        let mut h = self.0.clone();
        h.update(wtxid.0.as_bytes());
        let full = h.finalize();
        let mut id = [0u8; SHORT_ID_LEN];
        id.copy_from_slice(
            full.as_bytes()
                .get(..SHORT_ID_LEN)
                .unwrap_or(&[0; SHORT_ID_LEN]),
        );
        id
    }
}

/// A transaction sent in full inside a compact block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefilledTx {
    /// Its position in the block (absolute; differentially encoded on the wire).
    pub index: u32,
    /// The transaction.
    pub tx: Transaction,
}

/// The `cmpctblock` message ([P2P-17]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactBlock {
    /// The block header.
    pub header: BlockHeader,
    /// Chosen at random by the sender for each block it sends.
    pub nonce: u64,
    /// Short ids of the transactions not prefilled, in block order.
    pub short_ids: Vec<ShortId>,
    /// Transactions sent in full, by increasing index; always the coinbase at index 0.
    pub prefilled: Vec<PrefilledTx>,
}

impl CompactBlock {
    /// The compact form of `block`, with only the coinbase prefilled.
    pub fn from_block(block: &Block, nonce: u64) -> Self {
        let hasher = ShortIdHasher::new(&block.header, nonce);
        let mut txs = block.txs.iter();
        let prefilled = txs
            .next()
            .map(|cb| PrefilledTx {
                index: 0,
                tx: cb.clone(),
            })
            .into_iter()
            .collect();
        let short_ids = txs.map(|tx| hasher.id(&tx.wtxid())).collect();
        Self {
            header: block.header,
            nonce,
            short_ids,
            prefilled,
        }
    }

    /// The hash of the block.
    pub fn hash(&self) -> BlockHash {
        self.header.hash()
    }

    /// The number of transactions in the block.
    pub fn tx_count(&self) -> usize {
        self.short_ids.len() + self.prefilled.len()
    }
}

/// Write strictly increasing indexes as gaps: the first as is, each next as the difference from
/// the previous minus one ([P2P-17]).
fn write_indexes(
    out: &mut Vec<u8>,
    indexes: impl Iterator<Item = u32>,
    mut each: impl FnMut(&mut Vec<u8>, usize),
) {
    let mut prev: Option<u32> = None;
    for (n, i) in indexes.enumerate() {
        let gap = prev.map_or(i, |p| i.wrapping_sub(p).wrapping_sub(1));
        write_compact_size(out, u64::from(gap));
        each(out, n);
        prev = Some(i);
    }
}

/// Read one differentially encoded index after `prev`, which must stay below `bound`.
fn read_index(r: &mut Reader<'_>, prev: Option<u32>, bound: usize) -> Result<u32, DecodeError> {
    let gap = r.compact_size()?;
    let next = match prev {
        None => gap,
        Some(p) => u64::from(p)
            .checked_add(gap)
            .and_then(|v| v.checked_add(1))
            .ok_or(DecodeError::Invalid("index overflows"))?,
    };
    if next >= bound as u64 {
        return Err(DecodeError::Invalid("index past the end of the block"));
    }
    u32::try_from(next).map_err(|_| DecodeError::Invalid("index overflows"))
}

impl Encode for CompactBlock {
    fn encode_to(&self, out: &mut Vec<u8>) {
        self.header.encode_to(out);
        out.extend_from_slice(&self.nonce.to_le_bytes());
        write_compact_size(out, self.short_ids.len() as u64);
        for id in &self.short_ids {
            out.extend_from_slice(id);
        }
        write_compact_size(out, self.prefilled.len() as u64);
        write_indexes(out, self.prefilled.iter().map(|p| p.index), |out, n| {
            if let Some(p) = self.prefilled.get(n) {
                p.tx.encode_to(out);
            }
        });
    }
}

impl Decode for CompactBlock {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let header = BlockHeader::decode_from(r)?;
        let nonce = r.u64()?;
        let n_ids = r.length("short ids", MAX_CMPCT_TXS)?;
        let mut short_ids = Vec::with_capacity(n_ids.min(r.remaining() / SHORT_ID_LEN));
        for _ in 0..n_ids {
            short_ids.push(r.array::<SHORT_ID_LEN>()?);
        }
        let n_pre = r.length("prefilled transactions", MAX_CMPCT_TXS)?;
        let total = n_ids
            .checked_add(n_pre)
            .filter(|t| *t <= MAX_CMPCT_TXS)
            .ok_or(DecodeError::Invalid(
                "too many transactions in a compact block",
            ))?;
        let mut prefilled = Vec::with_capacity(n_pre.min(r.remaining() / (1 + MIN_TX_SIZE)));
        let mut prev = None;
        for _ in 0..n_pre {
            let index = read_index(r, prev, total)?;
            prev = Some(index);
            prefilled.push(PrefilledTx {
                index,
                tx: Transaction::decode_from(r)?,
            });
        }
        if prefilled.first().is_none_or(|p| p.index != 0) {
            return Err(DecodeError::Invalid("the coinbase must be prefilled"));
        }
        Ok(Self {
            header,
            nonce,
            short_ids,
            prefilled,
        })
    }
}

/// The `getblocktxn` message: the transactions of `block` at `indexes` ([P2P-17]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GetBlockTxn {
    /// The block.
    pub block: BlockHash,
    /// Strictly increasing positions (differentially encoded on the wire).
    pub indexes: Vec<u32>,
}

impl Encode for GetBlockTxn {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.block.as_bytes());
        write_compact_size(out, self.indexes.len() as u64);
        write_indexes(out, self.indexes.iter().copied(), |_, _| {});
    }
}

impl Decode for GetBlockTxn {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let block = BlockHash(r.hash()?);
        let n = r.length("indexes", MAX_CMPCT_TXS)?;
        let mut indexes = Vec::with_capacity(n.min(r.remaining()));
        let mut prev = None;
        for _ in 0..n {
            let i = read_index(r, prev, MAX_CMPCT_TXS)?;
            prev = Some(i);
            indexes.push(i);
        }
        if indexes.is_empty() {
            return Err(DecodeError::Invalid("getblocktxn names no transaction"));
        }
        Ok(Self { block, indexes })
    }
}

/// The `blocktxn` message: the transactions a `getblocktxn` asked for, in its order ([P2P-17]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockTxn {
    /// The block.
    pub block: BlockHash,
    /// The transactions.
    pub txs: Vec<Transaction>,
}

impl Encode for BlockTxn {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.block.as_bytes());
        write_vec(out, &self.txs);
    }
}

impl Decode for BlockTxn {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            block: BlockHash(r.hash()?),
            txs: r.vec("block transactions", MAX_CMPCT_TXS, MIN_TX_SIZE)?,
        })
    }
}

/// A block being rebuilt from a compact block ([P2P-17] step 4).
#[derive(Clone, Debug)]
pub struct PartialBlock {
    header: BlockHeader,
    slots: Vec<Option<Arc<Transaction>>>,
}

impl PartialBlock {
    /// Fill what `cb` and `candidates` (the mempool and recently seen transactions) allow. Two
    /// candidates with the same short id, or two slots with the same short id, leave those
    /// slots empty, to be fetched with `getblocktxn`.
    pub fn new(
        cb: &CompactBlock,
        candidates: impl IntoIterator<Item = (Wtxid, Arc<Transaction>)>,
    ) -> Self {
        let mut slots: Vec<Option<Arc<Transaction>>> = vec![None; cb.tx_count()];
        for p in &cb.prefilled {
            if let Some(s) = slots.get_mut(p.index as usize) {
                *s = Some(Arc::new(p.tx.clone()));
            }
        }
        // Positions not prefilled take the short ids in order.
        let open: Vec<usize> = (0..slots.len())
            .filter(|i| slots.get(*i).is_some_and(Option::is_none))
            .collect();
        // short id -> slot; `None`: the id is ambiguous.
        let mut by_id: HashMap<ShortId, Option<usize>> = HashMap::with_capacity(open.len());
        for (slot, id) in open.iter().zip(&cb.short_ids) {
            by_id
                .entry(*id)
                .and_modify(|v| *v = None)
                .or_insert(Some(*slot));
        }
        let hasher = ShortIdHasher::new(&cb.header, cb.nonce);
        let mut filled_by: HashMap<usize, Wtxid> = HashMap::new();
        let mut ambiguous: Vec<usize> = Vec::new();
        for (wtxid, tx) in candidates {
            let Some(Some(slot)) = by_id.get(&hasher.id(&wtxid)) else {
                continue;
            };
            match filled_by.get(slot) {
                None => {
                    filled_by.insert(*slot, wtxid);
                    if let Some(s) = slots.get_mut(*slot) {
                        *s = Some(tx);
                    }
                }
                Some(w) if *w == wtxid => {}
                Some(_) => ambiguous.push(*slot),
            }
        }
        for slot in ambiguous {
            if let Some(s) = slots.get_mut(slot) {
                *s = None;
            }
        }
        Self {
            header: cb.header,
            slots,
        }
    }

    /// The hash of the block.
    pub fn hash(&self) -> BlockHash {
        self.header.hash()
    }

    /// Positions still empty, increasing.
    pub fn missing(&self) -> Vec<u32> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_none())
            .filter_map(|(i, _)| u32::try_from(i).ok())
            .collect()
    }

    /// Fill the empty positions with `txs`, in order. False if the count does not match.
    pub fn fill(&mut self, txs: Vec<Transaction>) -> bool {
        let missing = self.missing();
        if missing.len() != txs.len() {
            return false;
        }
        for (i, tx) in missing.into_iter().zip(txs) {
            if let Some(s) = self.slots.get_mut(i as usize) {
                *s = Some(Arc::new(tx));
            }
        }
        true
    }

    /// The block, once every position is filled. Its merkle roots are not checked here: a
    /// short-id collision shows as a root mismatch, and the caller then fetches the full block.
    pub fn into_block(self) -> Option<Block> {
        let txs = self
            .slots
            .into_iter()
            .map(|s| s.map(Arc::unwrap_or_clone))
            .collect::<Option<Vec<_>>>()?;
        Some(Block {
            header: self.header,
            txs,
        })
    }
}

/// True if `block`'s transactions match its header's merkle and witness roots ([BLK-3]).
pub fn roots_match(block: &Block) -> bool {
    block.compute_merkle_root() == Some(block.header.merkle_root)
        && block.compute_witness_root() == Some(block.header.witness_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_primitives::encode::decode;
    use ltr_primitives::{Amount, OutPoint, OutputLock, TxIn, TxOut, Witness};

    fn tx(n: u8) -> Transaction {
        Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(
                    ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes([n; 32])),
                    u32::from(n),
                ),
                sequence: 0,
                witness: Witness(vec![vec![n; 100]]),
            }],
            outputs: vec![TxOut {
                value: Amount::from_units(u64::from(n) * 1_000),
                lock: OutputLock::data(&[n]).expect("data"),
            }],
            lock_time: 0,
        }
    }

    fn block(n: u8) -> Block {
        let mut coinbase = tx(0);
        coinbase.inputs[0].prevout = OutPoint::NULL;
        let txs: Vec<Transaction> = std::iter::once(coinbase).chain((1..=n).map(tx)).collect();
        let mut b = Block {
            header: BlockHeader {
                version: 1,
                prev_hash: BlockHash::ZERO,
                merkle_root: ltr_crypto::Hash256::ZERO,
                witness_root: ltr_crypto::Hash256::ZERO,
                time: 1,
                bits: 0x207F_FFFF,
                nonce: 7,
            },
            txs,
        };
        b.header.merkle_root = b.compute_merkle_root().expect("root");
        b.header.witness_root = b.compute_witness_root().expect("root");
        b
    }

    fn pool(b: &Block, skip: &[usize]) -> Vec<(Wtxid, Arc<Transaction>)> {
        b.txs
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(i, _)| !skip.contains(i))
            .map(|(_, t)| (t.wtxid(), Arc::new(t.clone())))
            .collect()
    }

    #[test]
    fn round_trips_and_rebuilds_from_the_mempool() {
        let b = block(20);
        let cb = CompactBlock::from_block(&b, 42);
        assert_eq!(cb.tx_count(), 21);
        assert_eq!(decode::<CompactBlock>(&cb.encode()).expect("decode"), cb);
        let p = PartialBlock::new(&cb, pool(&b, &[]));
        assert_eq!(p.missing(), Vec::<u32>::new());
        let rebuilt = p.into_block().expect("complete");
        assert!(roots_match(&rebuilt));
        assert_eq!(rebuilt, b);
        // A compact block is a few bytes per transaction.
        assert!(cb.encode().len() < 120 + 8 + 2 + 21 * SHORT_ID_LEN + 400);
    }

    #[test]
    fn missing_transactions_are_fetched_by_index() {
        let b = block(10);
        let cb = CompactBlock::from_block(&b, 1);
        let mut p = PartialBlock::new(&cb, pool(&b, &[3, 7, 8]));
        assert_eq!(p.missing(), vec![3, 7, 8]);
        let req = GetBlockTxn {
            block: cb.hash(),
            indexes: p.missing(),
        };
        assert_eq!(decode::<GetBlockTxn>(&req.encode()).expect("decode"), req);
        let resp = BlockTxn {
            block: cb.hash(),
            txs: req
                .indexes
                .iter()
                .map(|i| b.txs[*i as usize].clone())
                .collect(),
        };
        let resp: BlockTxn = decode(&resp.encode()).expect("decode");
        assert!(
            !p.clone().fill(resp.txs[..2].to_vec()),
            "a short answer is refused"
        );
        assert!(p.fill(resp.txs));
        assert_eq!(p.into_block().expect("complete"), b);
    }

    #[test]
    fn colliding_candidates_leave_the_slot_empty() {
        let b = block(4);
        let mut cb = CompactBlock::from_block(&b, 9);
        // Force a collision: slot 2's id equals an unrelated transaction's id.
        let stranger = tx(99);
        let hasher = ShortIdHasher::new(&cb.header, cb.nonce);
        cb.short_ids[1] = hasher.id(&stranger.wtxid());
        let mut candidates = pool(&b, &[]);
        candidates.push((stranger.wtxid(), Arc::new(stranger.clone())));
        // The real transaction at slot 2 no longer matches; the stranger does, so the block is
        // complete but wrong, and the roots catch it.
        let p = PartialBlock::new(&cb, candidates.clone());
        let wrong = p.into_block().expect("complete");
        assert!(!roots_match(&wrong));
        // Two candidates for one id: the slot stays empty.
        let twin = (stranger.wtxid(), Arc::new(stranger));
        let mut dup = cb.clone();
        dup.short_ids[2] = dup.short_ids[1];
        let p = PartialBlock::new(&dup, candidates.into_iter().chain([twin]));
        assert_eq!(
            p.missing(),
            vec![2, 3],
            "the two slots sharing an id are fetched"
        );
    }

    #[test]
    fn malformed_compact_blocks_are_rejected() {
        let b = block(3);
        let good = CompactBlock::from_block(&b, 5);
        // No coinbase prefilled.
        let mut no_cb = good.clone();
        no_cb.prefilled[0].index = 1;
        assert!(decode::<CompactBlock>(&no_cb.encode()).is_err());
        // An index past the end.
        let mut past = good.clone();
        past.prefilled.push(PrefilledTx {
            index: 9,
            tx: tx(1),
        });
        assert!(decode::<CompactBlock>(&past.encode()).is_err());
        // Repeated indexes are not strictly increasing: 0 then 0 decodes as 0 then 1, so a
        // forged gap cannot repeat a slot. An empty getblocktxn is malformed.
        let empty = GetBlockTxn {
            block: b.hash(),
            indexes: vec![],
        };
        assert!(decode::<GetBlockTxn>(&empty.encode()).is_err());
        // Forged huge counts fail without allocating.
        let mut forged = Vec::new();
        b.header.encode_to(&mut forged);
        forged.extend_from_slice(&0u64.to_le_bytes());
        write_compact_size(&mut forged, MAX_CMPCT_TXS as u64);
        assert!(decode::<CompactBlock>(&forged).is_err());
        write_compact_size(&mut forged, MAX_CMPCT_TXS as u64 + 1);
        assert!(decode::<CompactBlock>(&forged).is_err());
    }

    #[test]
    fn short_ids_depend_on_the_nonce() {
        let b = block(1);
        let w = b.txs[1].wtxid();
        assert_ne!(
            ShortIdHasher::new(&b.header, 1).id(&w),
            ShortIdHasher::new(&b.header, 2).id(&w)
        );
    }
}
