//! A scripted Ethereum source for unit tests (no EVM: blocks, logs, receipts and call answers
//! are set by the test).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::error::{Result, SwapError};
use crate::eth::contract::{LOCKED_TOPIC, Status};
use crate::eth::rpc::{Block, BlockTag, CallRequest, EthSource, LogFilter, Receipt};
use crate::eth::{Address, Log, keccak256};

/// What a [`FakeSource`] holds.
#[derive(Default)]
pub(crate) struct FakeState {
    pub(crate) chain_id: u64,
    pub(crate) code: Vec<u8>,
    pub(crate) blocks: BTreeMap<u64, Block>,
    pub(crate) finalized: Option<u64>,
    pub(crate) logs: Vec<Log>,
    pub(crate) receipts: BTreeMap<[u8; 32], Receipt>,
    pub(crate) status: BTreeMap<[u8; 32], Status>,
    pub(crate) reverts: bool,
    pub(crate) gas: u64,
    pub(crate) priority: u128,
    pub(crate) nonce: u64,
    pub(crate) balance: u128,
    pub(crate) sent: Vec<Vec<u8>>,
    pub(crate) down: bool,
}

/// A scripted source.
pub(crate) struct FakeSource {
    pub(crate) name: String,
    pub(crate) state: Mutex<FakeState>,
}

/// A block of height `n` with hash byte `tag`, timestamp `t0 + 12 n`.
pub(crate) fn block(n: u64, tag: u8, t0: u64) -> Block {
    let mut hash = [tag; 32];
    hash[..8].copy_from_slice(&n.to_be_bytes());
    Block {
        number: n,
        hash,
        timestamp: t0 + 12 * n,
        base_fee: 1_000_000_000,
    }
}

impl FakeSource {
    /// A source on `chain_id` serving `code`, with blocks `0..=height` (hash byte 0xaa).
    pub(crate) fn new(name: &str, chain_id: u64, code: &[u8], height: u64, t0: u64) -> Self {
        let mut s = FakeState {
            chain_id,
            code: code.to_vec(),
            gas: 60_000,
            priority: 1_000_000_000,
            ..FakeState::default()
        };
        for n in 0..=height {
            s.blocks.insert(n, block(n, 0xaa, t0));
        }
        Self {
            name: name.into(),
            state: Mutex::new(s),
        }
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }

    fn up(&self) -> Result<std::sync::MutexGuard<'_, FakeState>> {
        let s = self.state.lock().unwrap();
        if s.down {
            return Err(SwapError::Source {
                source_name: self.name.clone(),
                detail: "down".into(),
            });
        }
        Ok(s)
    }
}

impl EthSource for FakeSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn chain_id(&self) -> Result<u64> {
        Ok(self.up()?.chain_id)
    }

    fn block(&self, tag: BlockTag) -> Result<Option<Block>> {
        let s = self.up()?;
        Ok(match tag {
            BlockTag::Latest => s.blocks.values().next_back().copied(),
            BlockTag::Finalized => s.finalized.and_then(|n| s.blocks.get(&n).copied()),
            BlockTag::Number(n) => s.blocks.get(&n).copied(),
        })
    }

    fn code(&self, _address: &Address) -> Result<Vec<u8>> {
        Ok(self.up()?.code.clone())
    }

    fn logs(&self, f: &LogFilter) -> Result<Vec<Log>> {
        let s = self.up()?;
        Ok(s.logs
            .iter()
            .filter(|l| l.address == f.address && l.block_number >= f.from_block)
            .filter(|l| {
                f.topics
                    .iter()
                    .enumerate()
                    .all(|(i, t)| t.is_none_or(|t| l.topics.get(i) == Some(&t)))
            })
            .cloned()
            .collect())
    }

    fn call(
        &self,
        req: &CallRequest,
        _tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>> {
        let s = self.up()?;
        if s.reverts {
            return Ok(Err("execution reverted".into()));
        }
        // status(id): the scripted status, else None.
        if req.data.len() == 36 {
            let id: [u8; 32] = req.data[4..].try_into().unwrap();
            let st = s.status.get(&id).copied().unwrap_or(Status::None);
            let mut w = [0u8; 32];
            w[31] = match st {
                Status::None => 0,
                Status::Locked => 1,
                Status::Claimed => 2,
                Status::Refunded => 3,
            };
            return Ok(Ok(w.to_vec()));
        }
        Ok(Ok(vec![0; 32]))
    }

    fn estimate_gas(&self, _req: &CallRequest) -> Result<std::result::Result<u64, String>> {
        let s = self.up()?;
        Ok(if s.reverts {
            Err("execution reverted".into())
        } else {
            Ok(s.gas)
        })
    }

    fn nonce(&self, _address: &Address, _pending: bool) -> Result<u64> {
        Ok(self.up()?.nonce)
    }

    fn balance(&self, _address: &Address) -> Result<u128> {
        Ok(self.up()?.balance)
    }

    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>> {
        Ok(self.up()?.receipts.get(hash).cloned())
    }

    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        drop(self.up()?);
        self.state.lock().unwrap().sent.push(raw.to_vec());
        Ok(keccak256(raw))
    }

    fn priority_fee(&self) -> Result<u128> {
        Ok(self.up()?.priority)
    }
}

/// A `Locked` log of `event`'s fields in block `n` (hash from `blocks`).
pub(crate) fn locked_log(
    contract: Address,
    id: [u8; 32],
    p: &crate::eth::contract::LockParams,
    memo: &[u8],
    blk: &Block,
) -> Log {
    use crate::eth::abi::{Token, encode};
    let mut recipient = [0u8; 32];
    recipient[12..].copy_from_slice(&p.recipient);
    Log {
        address: contract,
        topics: vec![LOCKED_TOPIC, id, p.hash_lock, recipient],
        data: encode(&[
            Token::Address(p.token),
            Token::Uint(p.amount),
            Token::Address(p.refund_to),
            Token::Uint(u128::from(p.timelock)),
            Token::Bytes(memo.to_vec()),
        ]),
        block_number: blk.number,
        block_hash: blk.hash,
        tx_hash: [0x77; 32],
        log_index: 0,
    }
}
