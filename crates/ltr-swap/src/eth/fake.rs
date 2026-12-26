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
#[allow(clippy::struct_excessive_bools)] // independent fault switches of a test source
pub(crate) struct FakeState {
    pub(crate) chain_id: u64,
    pub(crate) code: Vec<u8>,
    pub(crate) blocks: BTreeMap<u64, Block>,
    pub(crate) finalized: Option<u64>,
    pub(crate) logs: Vec<Log>,
    pub(crate) receipts: BTreeMap<[u8; 32], Receipt>,
    pub(crate) status: BTreeMap<[u8; 32], Status>,
    /// A lock whose status (in `status`) holds from block `n` on, and the status it had in the
    /// blocks before: what a read at an older block sees.
    pub(crate) status_before: BTreeMap<[u8; 32], (u64, Status)>,
    pub(crate) reverts: bool,
    /// It says of every call it is asked to simulate that it would fail; the rest it answers.
    pub(crate) calls_off: bool,
    pub(crate) gas: u64,
    pub(crate) priority: u128,
    /// The nonce and balance of every address [`Self::nonces`] and [`Self::balances`] do not name.
    pub(crate) nonce: u64,
    pub(crate) balance: u128,
    pub(crate) nonces: BTreeMap<Address, u64>,
    pub(crate) balances: BTreeMap<Address, u128>,
    pub(crate) sent: Vec<Vec<u8>>,
    /// What it does with a transaction it is given.
    pub(crate) takes: crate::engine::tests::table::Takes,
    /// Every call it was asked to simulate.
    pub(crate) simulated: Vec<CallRequest>,
    /// The block with this lock comes in when a nonce is asked for.
    pub(crate) mined_with_nonce: Option<[u8; 32]>,
    pub(crate) down: bool,
    /// Every answer takes so many seconds of this clock.
    pub(crate) slow: Option<(std::sync::Arc<crate::clock::ManualClock>, u64)>,
    /// It gives no more answers than that: a test in which it is asked without an end fails, and does not hang.
    pub(crate) most: Option<u32>,
    /// `eth_getLogs` fails (a provider's range cap, a timeout), the rest answers.
    pub(crate) logs_fail: bool,
    /// `eth_getTransactionReceipt` fails, the rest answers.
    pub(crate) receipts_fail: bool,
    /// `eth_getLogs` refuses a range of more blocks than this (public providers cap it).
    pub(crate) max_log_range: Option<u64>,
    /// What `owed(owner, token)` answers (a failed push credited it).
    pub(crate) owed: u128,
    /// What `balanceOf(owner)` of a token answers.
    pub(crate) token_balance: u128,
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

impl FakeState {
    pub(crate) fn nonce_of(&self, a: &Address) -> u64 {
        self.nonces.get(a).copied().unwrap_or(self.nonce)
    }

    pub(crate) fn balance_of(&self, a: &Address) -> u128 {
        self.balances.get(a).copied().unwrap_or(self.balance)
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
        let mut s = self.state.lock().unwrap();
        if let Some(most) = &mut s.most {
            assert!(*most > 0, "{} is asked without an end", self.name);
            *most -= 1;
        }
        if let Some((clock, secs)) = &s.slow {
            clock.set(crate::clock::Clock::now(&**clock) + secs);
        }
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
        if s.logs_fail {
            return Err(SwapError::Source {
                source_name: self.name.clone(),
                detail: "logs: range too large".into(),
            });
        }
        let tip = s.blocks.keys().next_back().copied().unwrap_or(0);
        let to = match f.to_block {
            BlockTag::Number(n) => n,
            BlockTag::Latest | BlockTag::Finalized => tip,
        };
        if s.max_log_range
            .is_some_and(|cap| to.saturating_sub(f.from_block) >= cap)
        {
            return Err(SwapError::Source {
                source_name: self.name.clone(),
                detail: "logs: block range too large".into(),
            });
        }
        Ok(s.logs
            .iter()
            .filter(|l| {
                l.address == f.address && l.block_number >= f.from_block && l.block_number <= to
            })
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
        tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>> {
        let s = self.up()?;
        if s.reverts {
            return Ok(Err("execution reverted".into()));
        }
        // owed(owner, token): the scripted credit.
        if req.data.get(..4) == Some(&crate::eth::abi::selector(crate::eth::contract::OWED_SIG)[..])
        {
            let mut w = [0u8; 32];
            w[16..].copy_from_slice(&s.owed.to_be_bytes());
            return Ok(Ok(w.to_vec()));
        }
        // balanceOf(owner): the scripted balance.
        if req.data.get(..4) == Some(&crate::eth::contract::erc20_balance_data(&[0; 20])[..4]) {
            let mut w = [0u8; 32];
            w[16..].copy_from_slice(&s.token_balance.to_be_bytes());
            return Ok(Ok(w.to_vec()));
        }
        // status(id): the scripted status, else None.
        if req.data.len() == 36 {
            let id: [u8; 32] = req.data[4..].try_into().unwrap();
            let st = match (s.status_before.get(&id), tag) {
                (Some((from, earlier)), BlockTag::Number(n)) if n < *from => *earlier,
                _ => s.status.get(&id).copied().unwrap_or(Status::None),
            };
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

    fn estimate_gas(&self, req: &CallRequest) -> Result<std::result::Result<u64, String>> {
        let mut s = self.up()?;
        s.simulated.push(req.clone());
        Ok(if s.reverts || s.calls_off {
            Err("execution reverted".into())
        } else {
            Ok(s.gas)
        })
    }

    fn nonce(&self, address: &Address, _pending: bool) -> Result<u64> {
        let mut s = self.up()?;
        if let Some(lock) = s.mined_with_nonce.take() {
            s.status.insert(lock, Status::Locked);
        }
        Ok(s.nonce_of(address))
    }

    fn balance(&self, address: &Address) -> Result<u128> {
        Ok(self.up()?.balance_of(address))
    }

    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>> {
        if self.up()?.receipts_fail {
            return Err(SwapError::Source {
                source_name: self.name.clone(),
                detail: "receipt: timeout".into(),
            });
        }
        Ok(self.up()?.receipts.get(hash).cloned())
    }

    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        let takes = self.up()?.takes;
        takes.given(|| self.with(|s| s.sent.push(raw.to_vec())))?;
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

/// A `Claimed(id, preimage)` log in `blk`.
pub(crate) fn claimed_log(contract: Address, id: [u8; 32], preimage: [u8; 32], blk: &Block) -> Log {
    Log {
        address: contract,
        topics: vec![crate::eth::contract::CLAIMED_TOPIC, id],
        data: preimage.to_vec(),
        block_number: blk.number,
        block_hash: blk.hash,
        tx_hash: [0x78; 32],
        log_index: 1,
    }
}
