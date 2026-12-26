//! What a miner hashes for its next share: one header with two targets, the share's and the main block's (§5.3, §7.3).
//!
//! A [`Job`] is made of a [`Stock`], the node's template with what every job on it has in common, and a [`Plan`], what
//! the share chain decides: the share data, the split and how much of the template fits beside it (§6.2, §6.3). Only the
//! plan needs the chain. From a job each miner's thread makes headers of its own by its extranonces ([`Job::work`]),
//! without either.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ltr_consensus::pow::target_from_compact;
use ltr_crypto::Hash256;
use ltr_primitives::{Block, BlockHash, BlockHeader, Transaction, Witness};

use crate::ShareId;
use crate::chain::{Invalid, ShareChain};
use crate::coinbase;
use crate::main_chain::MainTemplate;
use crate::params::MAX_WITNESS_ITEM;
use crate::share::{PayoutLock, Share, ShareData, witness_item};
use crate::target;

/// Why there is nothing to mine on now. All of them pass by themselves, or say what is wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Why {
    /// Nothing was made yet.
    #[error("starting")]
    Starting,
    /// The main chain cannot be asked.
    #[error("the Lataris node gives no work ({0})")]
    NoNode(String),
    /// The node has headers whose blocks it does not have yet, or says that it is in its first download.
    #[error("the Lataris node is catching up (block {blocks} of {headers})")]
    CatchingUp {
        /// The height of its best block.
        blocks: u32,
        /// The height of its best header.
        headers: u32,
    },
    /// The node's best block is old, and it has not had the time to hear of newer ones.
    #[error("the Lataris node's last block is {0} s old: it may still hear of newer ones")]
    OldBlock(u64),
    /// The node says that it is in its first download, but nothing comes. It says so after a restart when nobody has found
    /// a block for a day, until there is one.
    #[error(
        "the Lataris node waits for a newer block: its last one is {} h old. If nobody has found one since, a block has to \
         be mined without --p2pool first, by anyone; then this goes on by itself",
        .0 / 3_600
    )]
    NoBlockForADay(u64),
    /// The node is connected to no other.
    #[error("the Lataris node has no connection to other nodes")]
    Alone,
    /// The best share's main parent is well above the node's best main block (§5.7): the node is behind, or that block is on
    /// a side branch with more blocks and less work.
    #[error(
        "waiting for the main chain: the Lataris node is at block {node}, and the pool's best share was made at {pool}"
    )]
    BelowPool {
        /// The height of the block the node would have mined next.
        node: u32,
        /// The height the best share has as a block.
        pool: u32,
    },
    /// The node's best block comes before the one the share chain starts at (§5.7, rule 4).
    #[error("the pool starts at block {start}, and the Lataris node is at block {node}")]
    BeforeStart {
        /// The height of the node's best block.
        node: u32,
        /// The height of the block the share chain starts at.
        start: u32,
    },
    /// §5.5: the node hears what its peers have first.
    #[error("asking the pool's other nodes for their shares first")]
    Hearing,
    /// A share must be later than the shares before it, and no more than §5.6's limit ahead of the clock.
    #[error("this computer's clock is {0} s behind the times of the pool's shares")]
    Clock(u64),
    /// The block would pay nothing, and a share names a value of 1 or more (§5.1).
    #[error("the next block pays nothing")]
    NoValue,
    /// The chain refuses what was planned.
    #[error("no share can be made: {0}")]
    Invalid(#[from] Invalid),
    /// The share-chain node has stopped.
    #[error("stopped")]
    Stopped,
}

/// A template of the main chain, with what every job on it has in common.
#[derive(Debug)]
pub struct Stock {
    template: MainTemplate,
    weights: Vec<u64>,
    txids: Vec<Hash256>,
    wtxids: Vec<Hash256>,
}

impl Stock {
    /// Make `template` ready.
    pub fn new(template: MainTemplate) -> Self {
        // A place for the coinbase, whose own id no path to the root needs.
        let ids = |id: fn(&Transaction) -> Hash256| {
            let of = template.txs.iter().map(|(tx, _)| id(tx));
            std::iter::once(Hash256::ZERO).chain(of).collect()
        };
        Self {
            weights: template.txs.iter().map(|(tx, _)| tx.weight()).collect(),
            txids: ids(|tx| tx.txid().0),
            wtxids: ids(|tx| tx.wtxid().0),
            template,
        }
    }

    /// The template.
    pub const fn template(&self) -> &MainTemplate {
        &self.template
    }

    /// What a block with the first `kept` of the transactions may pay.
    fn value(&self, kept: usize) -> u64 {
        let left_out = self.template.txs.iter().skip(kept);
        left_out.fold(self.template.coinbase_value, |v, (_, fee)| {
            v.saturating_sub(*fee)
        })
    }
}

/// What the share chain decides for a share on one parent.
#[derive(Debug)]
pub struct Plan {
    chain_id: ShareId,
    data: ShareData,
    outputs: Vec<(PayoutLock, u64)>,
    /// How many of the template's transactions fit.
    kept: usize,
    min_time: u64,
}

impl Plan {
    /// A share on `parent` naming `uncles`, at `now`.
    pub fn new(
        chain: &mut ShareChain,
        parent: ShareId,
        uncles: &[ShareId],
        stock: &Stock,
        payout: PayoutLock,
        now: u64,
    ) -> Result<Self, Why> {
        let t = &stock.template;
        let after = chain.median_time_after(&parent).map_or(0, |m| m + 1);
        let min_time = t.min_time.max(after);
        let limit = now.saturating_add(u64::from(chain.params().future_limit));
        if min_time > limit {
            return Err(Why::Clock(min_time.saturating_sub(now)));
        }
        if !t.main.after_start {
            let (node, start) = (t.main.height, chain.params().start);
            let start = start.map_or(0, |s| s.height);
            return Err(Why::BeforeStart { node, start });
        }
        let mh = t.main.height.checked_add(1).ok_or(Invalid::Height)?;
        // The longest prefix that fits beside the coinbase, whose size follows from the value, and so from the prefix.
        let mut kept = stock.weights.len();
        let (data, outputs) = loop {
            let value = stock.value(kept);
            if value == 0 {
                return Err(Why::NoValue);
            }
            let share = chain.next_share(
                parent,
                &t.main,
                payout,
                uncles.to_vec(),
                now.max(min_time),
                value,
            );
            let (data, outputs) = share.map_err(|e| match e {
                Invalid::MainParentTooOld { mh, parent_mh } => Why::BelowPool {
                    node: mh,
                    pool: parent_mh,
                },
                e => Why::Invalid(e),
            })?;
            let weight = coinbase::build(&outputs, &[0; MAX_WITNESS_ITEM], mh).weight();
            let weights = stock.weights.get(..kept).unwrap_or_default();
            let fit = coinbase::trim(weights, weight, t.max_weight);
            if fit == kept {
                break (data, outputs);
            }
            kept = fit;
        };
        Ok(Self {
            chain_id: *chain.chain_id(),
            data,
            outputs,
            kept,
            min_time,
        })
    }
}

/// One header to search, of one thread and one extranonce. The search sets its time ([`Job::time`]) and its nonce.
#[derive(Debug, Clone)]
pub struct Work {
    /// The header.
    pub header: BlockHeader,
    item: Vec<u8>,
}

/// What a miner works on until there is something better.
#[derive(Debug)]
pub struct Job {
    chain_id: ShareId,
    data: ShareData,
    stock: Arc<Stock>,
    kept: usize,
    coinbase: Transaction,
    txid_branch: Vec<Hash256>,
    wtxid_branch: Vec<Hash256>,
    merkle_root: Hash256,
    min_time: u64,
    share_target: [u8; 32],
    main_target: [u8; 32],
    stale: AtomicBool,
}

impl Job {
    /// The job of `plan`, which was made with the same `stock`.
    pub fn new(plan: Plan, stock: Arc<Stock>) -> Result<Self, Why> {
        let bytes = |bits| {
            let target = target_from_compact(bits).map_err(|_| target::TargetError::Bits(bits));
            target
                .map(|t| t.to_be_bytes::<32>())
                .map_err(Invalid::Target)
        };
        let main = &stock.template.main;
        let mh = main.height.checked_add(1).ok_or(Invalid::Height)?;
        let coinbase = coinbase::build(&plan.outputs, &[], mh);
        let path = |ids: &[Hash256]| coinbase::branch(ids.get(..=plan.kept).unwrap_or(ids));
        let txid_branch = path(&stock.txids);
        Ok(Self {
            chain_id: plan.chain_id,
            merkle_root: coinbase::fold(&coinbase.txid().0, &txid_branch),
            coinbase,
            txid_branch,
            wtxid_branch: path(&stock.wtxids),
            share_target: bytes(plan.data.share_bits)?,
            main_target: bytes(main.child_bits)?,
            data: plan.data,
            kept: plan.kept,
            min_time: plan.min_time,
            stock,
            stale: AtomicBool::new(false),
        })
    }

    /// What the share says.
    pub const fn data(&self) -> &ShareData {
        &self.data
    }

    /// The main parent.
    pub fn main_parent(&self) -> BlockHash {
        self.stock.template.parent
    }

    /// The height it has as a main block.
    pub fn main_height(&self) -> u32 {
        self.stock.template.main.height.saturating_add(1)
    }

    /// The template it is made of.
    pub const fn stock(&self) -> &Arc<Stock> {
        &self.stock
    }

    /// The RandomX key ([POW-2]).
    pub fn seed(&self) -> BlockHash {
        self.stock.template.main.child_seed
    }

    /// A hash at or below it, as big-endian bytes, is a share. It is never harder than [`Self::main_target`] (§5.3).
    pub const fn share_target(&self) -> &[u8; 32] {
        &self.share_target
    }

    /// A hash at or below it is a main block as well.
    pub const fn main_target(&self) -> &[u8; 32] {
        &self.main_target
    }

    /// The header time to use at `now`. The first share of a chain commits to its own (§5.3), so there it stands still.
    pub fn time(&self, now: u64) -> u64 {
        if self.data.parent == self.chain_id {
            self.data.latest_time
        } else {
            now.max(self.min_time)
        }
    }

    /// Whether to stop working on it: there is something better, or a share was found with it.
    pub fn is_stale(&self) -> bool {
        self.stale.load(Ordering::Relaxed)
    }

    /// Stop everybody who works on it.
    pub fn retire(&self) {
        self.stale.store(true, Ordering::Relaxed);
    }

    /// A header for `extranonce`, which nobody else uses; `None` if it is longer than
    /// [`crate::share::MAX_EXTRANONCE`].
    pub fn work(&self, extranonce: &[u8], now: u64) -> Option<Work> {
        let item = witness_item(&self.chain_id, &self.data, extranonce)?;
        let wtxid = self.coinbase_with(&item).wtxid().0;
        let t = &self.stock.template;
        let header = BlockHeader {
            version: 1,
            prev_hash: t.parent,
            merkle_root: self.merkle_root,
            witness_root: coinbase::fold(&wtxid, &self.wtxid_branch),
            time: self.time(now),
            bits: t.main.child_bits,
            nonce: 0,
        };
        Some(Work { header, item })
    }

    fn coinbase_with(&self, item: &[u8]) -> Transaction {
        let mut coinbase = self.coinbase.clone();
        if let Some(input) = coinbase.inputs.first_mut() {
            input.witness = Witness(vec![item.to_vec()]);
        }
        coinbase
    }

    /// The share, and the block it describes, of a `work` of this job whose header meets the share target.
    pub fn solved(&self, work: &Work) -> (Share, Block) {
        let share = Share {
            header: work.header,
            data: self.data.clone(),
            cb_witness: work.item.clone(),
            txid_branch: self.txid_branch.clone(),
            wtxid_branch: self.wtxid_branch.clone(),
        };
        let kept = self.stock.template.txs.iter().take(self.kept);
        let txs = std::iter::once(self.coinbase_with(&work.item))
            .chain(kept.map(|(tx, _)| tx.clone()))
            .collect();
        let header = work.header;
        (share, Block { header, txs })
    }
}
