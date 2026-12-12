//! What the engine of Ethereum pairs persists per swap (design §4.2): the signed terms, the
//! state, every transaction it built (persisted before broadcast), payout addresses. No secret:
//! keys and `x` are derived again from the words.

use crate::error::Result;
use crate::eth::contract::LockParams;
use crate::eth::terms::EvmTerms;
use crate::eth::{Address, address_hex, opt_address_hex};
use crate::lataris::{LtrOutPoint, RawLtrTx};
use crate::record::{LogEntry, Role, State};
use crate::terms::{Signed, hex_bytes};

/// What an Ethereum transaction does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EthTxKind {
    /// An ERC-20 `approve` of the contract.
    Approve,
    /// `lock`.
    Lock,
    /// `claim` (reveals `x` when this wallet is the taker).
    Claim,
    /// `refund`.
    Refund,
    /// `withdraw` of what a failed push credited.
    Withdraw,
    /// What the swap left at its address (claimed coins, a refund, unspent gas), sent on to the
    /// user's own Ethereum address.
    Sweep,
}

/// An Ethereum transaction this wallet built, as broadcast.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EthTx {
    /// What it does.
    pub kind: EthTxKind,
    /// The signed raw transaction.
    #[serde(with = "hex_bytes")]
    pub raw: Vec<u8>,
    /// Its hash.
    #[serde(with = "crate::eth::hex32")]
    pub hash: [u8; 32],
    /// The sender.
    #[serde(with = "address_hex")]
    pub from: Address,
    /// The sender's nonce.
    pub nonce: u64,
    /// `maxFeePerGas`.
    #[serde(with = "crate::eth::contract::u128_string")]
    pub max_fee: u128,
    /// `maxPriorityFeePerGas`.
    #[serde(with = "crate::eth::contract::u128_string")]
    pub priority: u128,
    /// Gas limit.
    pub gas_limit: u64,
    /// The contract called.
    #[serde(with = "address_hex")]
    pub to: Address,
    /// Wei sent.
    #[serde(with = "crate::eth::contract::u128_string")]
    pub value: u128,
    /// Calldata.
    #[serde(with = "hex_bytes")]
    pub data: Vec<u8>,
    /// Ethereum height when it was last sent or replaced.
    pub sent_height: u64,
}

/// Everything the engine keeps about one Ethereum-pair swap.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvmSwapRecord {
    /// The swap's id.
    pub id: [u8; 16],
    /// This wallet's side.
    pub role: Role,
    /// This wallet's key index `n`.
    pub n: u32,
    /// The maker-signed terms.
    pub terms: Signed,
    /// The maker's identity key.
    #[serde(with = "hex_bytes")]
    pub maker_pk: Vec<u8>,
    /// Where it stands.
    pub state: State,
    /// This wallet's Lataris lock (taker selling LTR, maker selling LTR).
    pub ltr_lock: Option<RawLtrTx>,
    /// The Lataris lock's output (this wallet's or the counterparty's), once seen.
    pub ltr_outpoint: Option<LtrOutPoint>,
    /// This wallet's claim of a Lataris lock.
    pub ltr_claim: Option<RawLtrTx>,
    /// This wallet's refund of its Lataris lock.
    pub ltr_refund: Option<RawLtrTx>,
    /// The memo of the Ethereum lock (the taker's 78 bytes; empty for the maker's).
    #[serde(with = "hex_bytes")]
    pub eth_memo: Vec<u8>,
    /// The Ethereum lock's fields (this wallet's or the counterparty's), once known.
    pub eth_lock: Option<LockParams>,
    /// Every Ethereum transaction built, replacements after what they replace.
    pub eth_txs: Vec<EthTx>,
    /// The preimage, once read from a chain (the maker learns it there).
    pub preimage: Option<[u8; 32]>,
    /// Lataris claims and refunds pay here.
    pub payout_ltr: String,
    /// The Ethereum address of this wallet in the swap (taker: `m/44'/60'/7'/0/n`).
    #[serde(with = "address_hex")]
    pub payout_eth: Address,
    /// The memo nonce (taker).
    pub memo_nonce: [u8; 4],
    /// The maker's URL (taker).
    pub maker_url: Option<String>,
    /// The hash the taker's Lataris leaf needs to reach the root (taker).
    pub sibling: Option<[u8; 32]>,
    /// Rebuilt from the words.
    pub restored: bool,
    /// Things the user should look at.
    pub attention: Vec<String>,
    /// History.
    pub log: Vec<LogEntry>,
    /// How many times the record was stored: a store refuses a write that is not newer than
    /// what it holds, so a step that read an older record never overwrites a newer one.
    #[serde(default)]
    pub version: u64,
    /// The taker's own Ethereum address: once the swap has ended, what its swap address holds
    /// (the claimed coins, a refund, the unspent gas) is sent there.
    #[serde(default, with = "opt_address_hex")]
    pub sweep_to: Option<Address>,
    /// Everything worth sending was sent to `sweep_to`.
    #[serde(default)]
    pub swept: bool,
}

impl EvmSwapRecord {
    /// The decoded terms.
    pub fn terms(&self) -> Result<EvmTerms> {
        EvmTerms::decode(&self.terms.bytes)
    }

    /// The last transaction of `kind`.
    pub fn latest_tx(&self, kind: EthTxKind) -> Option<&EthTx> {
        self.eth_txs.iter().rev().find(|t| t.kind == kind)
    }

    /// Whether the engine still has to send what the swap address holds to `sweep_to`: a
    /// taker's swap that has ended. An abandoned swap whose lock was ever sent is left alone (its
    /// lock might still be mined; the swap address then waits for the user).
    pub fn needs_sweep(&self) -> bool {
        self.role == Role::Taker
            && self.sweep_to.is_some()
            && !self.swept
            && match self.state {
                State::Done | State::Refunded => true,
                State::Abandoned => !self.eth_txs.iter().any(|t| t.kind == EthTxKind::Lock),
                _ => false,
            }
    }

    /// Append to the history.
    pub fn note(&mut self, time: u64, event: impl Into<String>) {
        self.log.push(LogEntry {
            time,
            event: event.into(),
        });
    }
}
