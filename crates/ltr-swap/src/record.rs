//! What the engine persists per swap (design §4.2): the signed terms, the state, every
//! transaction it built (persisted before broadcast), payout addresses and fee bumps. No secret:
//! the preimage and keys are derived again from the words.

use crate::btc::tx::{OutPoint, Tx};
use crate::error::{Result, SwapError};
use crate::lataris::bump::LtrFees;
use crate::lataris::{LtrOutPoint, RawLtrTx};
use crate::terms::{Signed, Terms};

/// Which side of the swap this wallet is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Holds the secret, locks first on C1.
    Taker,
    /// Signs the terms, locks second on C2.
    Maker,
}

/// Where a swap stands (UI states, design §8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Terms signed and checked; the taker has not locked yet (waiting for a Bitcoin deposit,
    /// or about to fund Lataris). The maker waits for the taker's lock.
    Accepted,
    /// The own lock is built, persisted and broadcast.
    Locked,
    /// The taker's claim of C2 (revealing x) is broadcast; or the maker's claim of C1.
    Claiming,
    /// The claim confirmed: done.
    Done,
    /// The own lock's refund is not open yet; nothing will be revealed.
    RefundPending,
    /// A refund (or a joint early abort) is broadcast.
    Refunding,
    /// The refund confirmed.
    Refunded,
    /// The other side took this one's lock with x, and its own lock came back to it before this side's claim was
    /// mined: both for good, nothing is left to claim or to refund.
    Lost,
    /// Nothing was locked and nothing will be (`fund_by` passed, a check failed, the maker
    /// declined before locking, an abort was signed).
    Abandoned,
    /// The maker locks nothing (any more), but coins were paid to one of the swap's locks: it watches
    /// them until the taker's lock is settled ([`Watch`]).
    Watching,
}

impl State {
    /// No further step changes anything.
    pub const fn is_final(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Refunded | Self::Lost | Self::Abandoned
        )
    }
}

/// An output found at the address of a maker's lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Found {
    /// The output.
    pub lock: LockOutPoint,
    /// What it holds.
    pub value: u64,
}

/// What a maker keeps of a swap whose record names no lock of its own, while one may exist all the same:
/// an older copy of the records was put back, or somebody paid the lock's address.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[allow(clippy::struct_excessive_bools)] // independent facts
pub struct Watch {
    /// The addresses are looked at again at this device's time.
    pub next: u64,
    /// An unspent output as large as the maker's lock is at its address (on Ethereum: the contract
    /// shows that lock open), and the taker's lock is not settled. Only then coins of the maker may be in
    /// the swap.
    pub at_risk: bool,
    /// The last look saw that the taker never paid.
    #[serde(default)]
    pub unpaid: bool,
    /// Something is claimed, refunded or at risk: every step goes on with it.
    pub busy: bool,
    /// What the last look found at the address of the maker's lock.
    pub found: Vec<Found>,
    /// The output whose refund was sent last.
    pub refunding: Option<LockOutPoint>,
    /// The taker may have its early way out ([`crate::engine::Engine::maker_cosign_abort`]): the maker signed
    /// it before, or its service stood still since the swap was accepted and the chain of the taker's lock
    /// showed that it cannot have locked.
    #[serde(default)]
    pub never_locked: bool,
}

impl Watch {
    /// Nothing to do at `now`.
    pub const fn rests(&self, now: u64) -> bool {
        !self.busy && now < self.next
    }
}

/// The state a maker's limits count a swap in: one that is only watched holds nothing of the maker
/// unless coins of it may be at risk there; then it counts like a locked one. One that claims the taker's
/// lock counts as that.
pub(crate) const fn counted_state(state: State, watch: Option<&Watch>) -> State {
    match watch {
        Some(w) if !state.is_final() => match state {
            _ if w.at_risk => State::Locked,
            State::Claiming => State::Claiming,
            _ => State::Abandoned,
        },
        _ => state,
    }
}

/// A transaction this wallet built, as broadcast.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "chain", rename_all = "lowercase")]
pub enum RawTx {
    /// A Bitcoin transaction (hex).
    Bitcoin {
        /// Display-order txid.
        txid: String,
        /// Serialized transaction.
        hex: String,
    },
    /// A Lataris transaction.
    Lataris(RawLtrTx),
}

impl RawTx {
    /// From a Bitcoin transaction.
    pub fn bitcoin(tx: &Tx) -> Self {
        Self::Bitcoin {
            txid: tx.txid_hex(),
            hex: hex::encode(tx.serialize()),
        }
    }

    /// The Bitcoin transaction.
    pub fn as_bitcoin(&self) -> Result<Tx> {
        match self {
            Self::Bitcoin { hex, .. } => {
                Tx::deserialize(&hex::decode(hex).map_err(|e| SwapError::Decode(e.to_string()))?)
            }
            Self::Lataris(_) => Err(SwapError::Decode("not a Bitcoin transaction".into())),
        }
    }

    /// The txid in internal byte order.
    pub fn txid(&self) -> Result<[u8; 32]> {
        match self {
            Self::Bitcoin { txid, .. } => crate::btc::tx::txid_from_hex(txid),
            Self::Lataris(t) => Ok(t.txid),
        }
    }
}

/// A lock output on either chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "chain", rename_all = "lowercase")]
pub enum LockOutPoint {
    /// A P2WSH output.
    Bitcoin {
        /// The output.
        outpoint: OutPoint,
    },
    /// A policy-tree output.
    Lataris {
        /// The output.
        outpoint: LtrOutPoint,
    },
}

/// Where this wallet's coins go.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Payout {
    /// Bitcoin claims and refunds (default: the swap's derived deposit address, so a restore
    /// finds them).
    pub btc_script: Vec<u8>,
    /// Lataris claims and refunds.
    pub ltr_address: String,
}

/// One event in a swap's history.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LogEntry {
    /// Wall-clock time.
    pub time: u64,
    /// What happened.
    pub event: String,
}

/// Everything the engine keeps about one swap.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SwapRecord {
    /// The swap's id.
    pub id: [u8; 16],
    /// This wallet's side.
    pub role: Role,
    /// This wallet's key index `n`.
    pub n: u32,
    /// The maker-signed terms.
    pub terms: Signed,
    /// The maker's identity key.
    #[serde(with = "crate::terms::hex_bytes")]
    pub maker_pk: Vec<u8>,
    /// Where it stands.
    pub state: State,
    /// This wallet's lock (C1 for the taker, C2 for the maker), as built.
    pub own_lock: Option<RawTx>,
    /// Its output.
    pub own_outpoint: Option<LockOutPoint>,
    /// The counterparty's lock output, once seen.
    pub other_outpoint: Option<LockOutPoint>,
    /// This wallet's claim of the counterparty's lock.
    pub claim: Option<RawTx>,
    /// Pre-signed refunds (Bitcoin: the fee ladder, lowest fee first).
    pub refund_ladder: Vec<RawTx>,
    /// The refund broadcast (a rung, or one signed at the time).
    pub refund: Option<RawTx>,
    /// A CPFP child of the refund.
    pub cpfp: Option<RawTx>,
    /// Chain height at which the current claim or refund was last broadcast or bumped.
    pub bumped_at: Option<u64>,
    /// The preimage, once revealed on chain (the maker learns it there).
    pub preimage: Option<[u8; 32]>,
    /// Payout destinations.
    pub payout: Payout,
    /// The memo nonce (taker).
    pub memo_nonce: [u8; 4],
    /// The maker's URL (taker), for status and abort.
    pub maker_url: Option<String>,
    /// The hash the taker's Lataris leaf needs to reach the root (taker; all a restore knows of
    /// the maker's leaves).
    pub sibling: Option<[u8; 32]>,
    /// Rebuilt from the words: the terms are not the maker's signed ones.
    pub restored: bool,
    /// Things the user should look at (sources disagree, tip stale, clock off, …).
    pub attention: Vec<String>,
    /// History.
    pub log: Vec<LogEntry>,
    /// How many times the record was stored: a store refuses a write that is not newer than
    /// what it holds, so a step that read an older record never overwrites a newer one.
    #[serde(default)]
    pub version: u64,
    /// The fees of its Lataris transactions: what is followed until it confirms, and every
    /// rebroadcast, replacement and child ([`crate::lataris::bump`]).
    #[serde(default)]
    pub ltr_fees: LtrFees,
    /// Transactions moving what the swap's deposit address holds elsewhere (`sweepswapdeposit`),
    /// each stored before it is sent, oldest first ([`crate::engine::Engine::sweep_deposit`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sweeps: Vec<RawTx>,
    /// The amount of the maker's lock the user confirmed, for a swap rebuilt from the words
    /// ([`crate::engine::Engine::confirm_restored`]): neither they nor the chains hold the
    /// agreed amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_amount: Option<u64>,
    /// Set while (and after) this maker's swap is only watched ([`State::Watching`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Watch>,
}

impl SwapRecord {
    /// The decoded terms.
    pub fn terms(&self) -> Result<Terms> {
        Terms::decode(&self.terms.bytes)
    }

    /// Whether the claim of this swap, rebuilt from the words, waits for the user to confirm the
    /// amount found in the maker's lock (`terms.amount_c2`; one under the restore minimum is
    /// never claimed, so there is nothing to confirm).
    pub fn awaits_amount(&self, terms: &Terms) -> bool {
        self.restored
            && self.role == Role::Taker
            && self.state == State::Locked
            && terms.amount_c2 >= crate::engine::restore::min_restored_lock(terms.direction.c2())
            && self.confirmed_amount != Some(terms.amount_c2)
    }

    /// The state a maker's limits count this swap in.
    pub const fn counted_state(&self) -> State {
        counted_state(self.state, self.watch.as_ref())
    }

    /// Append to the history.
    pub fn note(&mut self, time: u64, event: impl Into<String>) {
        self.log.push(LogEntry {
            time,
            event: event.into(),
        });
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

    /// Set the attention list to `items` (deduplicated).
    pub fn set_attention(&mut self, items: Vec<String>) {
        let mut items = items;
        items.dedup();
        self.attention = items;
    }
}
