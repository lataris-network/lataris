//! What the engine of Ethereum pairs persists per swap (design §4.2): the signed terms, the
//! state, every transaction it built (persisted before broadcast), payout addresses. No secret:
//! keys and `x` are derived again from the words.

use crate::error::Result;
use crate::eth::contract::LockParams;
use crate::eth::terms::EvmTerms;
use crate::eth::{Address, address_hex, opt_address_hex};
use crate::lataris::bump::LtrFees;
use crate::lataris::{LtrOutPoint, RawLtrTx};
use crate::record::{LogEntry, Role, State, Watch, counted_state};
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
    /// Gas a maker moves between its inventory address and an operator's (`engine::gas`; not part of
    /// a swap).
    Gas,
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
    /// This device's time when it was signed (0: signed before it was kept).
    #[serde(default)]
    pub sent_at: u64,
    /// The one operator it was built for, from that operator's answers (a claim whose x is public, a
    /// refund: `engine::claim`); none when enough operators agreed on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_from: Option<String>,
    /// The operator it was last sent through refused it (`engine::claim`): it waits nowhere, and holds
    /// its nonce for nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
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
    /// The Ethereum block the swap's logs are searched from (a little under the tip when the
    /// swap began; none for a restored swap: the deployment's block).
    #[serde(default)]
    pub eth_from_block: Option<u64>,
    /// After the swap ended, the contract was seen to owe this wallet nothing (what a failed
    /// payment credited was withdrawn, review E, M4).
    #[serde(default)]
    pub owed_checked: bool,
    /// The fees of its Lataris transactions: what is followed until it confirms, and every
    /// rebroadcast, replacement and child ([`crate::lataris::bump`]).
    #[serde(default)]
    pub ltr_fees: LtrFees,
    /// The amount of the maker's lock the user confirmed, for a swap rebuilt from the words
    /// ([`crate::eth::engine::EvmEngine::confirm_restored`]): neither they nor the chains hold
    /// the agreed amount.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::eth::contract::opt_u128_string"
    )]
    pub confirmed_amount: Option<u128>,
    /// Set while (and after) this maker's swap is only watched ([`State::Watching`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Watch>,
}

impl EvmSwapRecord {
    /// The decoded terms.
    pub fn terms(&self) -> Result<EvmTerms> {
        EvmTerms::decode(&self.terms.bytes)
    }

    /// Whether the claim of this swap, rebuilt from the words, waits for the user to confirm the
    /// amount found in the maker's lock (`terms.amount_c2`; one under the restore minimum is
    /// never claimed, so there is nothing to confirm).
    pub fn awaits_amount(&self, terms: &EvmTerms) -> bool {
        self.restored
            && self.role == Role::Taker
            && self.state == State::Locked
            && terms.amount_c2 >= crate::eth::engine::restore::least_restored(terms.pair)
            && self.confirmed_amount != Some(terms.amount_c2)
    }

    /// The last transaction of `kind`.
    pub fn latest_tx(&self, kind: EthTxKind) -> Option<&EthTx> {
        self.eth_txs.iter().rev().find(|t| t.kind == kind)
    }

    /// Whether the engine still has to send what the swap address holds to `sweep_to`: a
    /// taker's swap that has ended. An abandoned swap whose lock was ever sent is left alone (its
    /// lock might still be mined; the swap address then waits for the user).
    pub fn needs_sweep(&self) -> bool {
        !self.needs_withdraw()
            && self.role == Role::Taker
            && self.sweep_to.is_some()
            && !self.swept
            && match self.state {
                State::Done | State::Refunded | State::Lost => true,
                State::Abandoned => !self.eth_txs.iter().any(|t| t.kind == EthTxKind::Lock),
                _ => false,
            }
    }

    /// Whether the engine still has to read what the contract owes this wallet for the swap,
    /// and withdraw it: a swap done or refunded through an Ethereum lock (a failed payment of its
    /// claim or refund is credited, not lost). An abandoned swap paid nothing out.
    pub fn needs_withdraw(&self) -> bool {
        matches!(self.state, State::Done | State::Refunded)
            && self.eth_lock.is_some()
            && !self.owed_checked
    }

    /// Whether an ended swap still has something for the engine to do (withdraw, send on).
    pub fn needs_settling(&self) -> bool {
        self.needs_withdraw() || self.needs_sweep()
    }

    /// The state a maker's limits count this swap in.
    pub const fn counted_state(&self) -> State {
        counted_state(self.state, self.watch.as_ref())
    }

    /// The first claim, which this record holds, certainly reached no server: it is again as it was `before` that, with
    /// x known to nobody, and the claim is made only after all checks once more. What the user is told of it stays.
    pub(crate) fn put_back(&mut self, before: Self) {
        let (version, attention) = (self.version, std::mem::take(&mut self.attention));
        *self = Self {
            attention,
            version,
            ..before
        };
    }

    /// Append to the history.
    pub fn note(&mut self, time: u64, event: impl Into<String>) {
        self.log.push(LogEntry {
            time,
            event: event.into(),
        });
    }
}
