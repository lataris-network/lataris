//! Consensus errors. Every variant names the SPEC rule it enforces.

use ltr_primitives::{OutPoint, Txid};

/// A consensus rule violation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConsensusError {
    // ----- transactions (context-free) -----
    /// [TX-3]
    #[error("[TX-3] transaction has no inputs")]
    NoInputs,
    /// [TX-3]
    #[error("[TX-3] transaction has no outputs")]
    NoOutputs,
    /// [TX-4]
    #[error("[TX-4] output value above MAX_MONEY")]
    OutputTooLarge,
    /// [TX-4]
    #[error("[TX-4] sum of outputs above MAX_MONEY")]
    OutputSumTooLarge,
    /// [TX-5]
    #[error("[TX-5] input {0:?} spent twice in one transaction")]
    DuplicateInput(OutPoint),
    /// [TX-6]
    #[error("[TX-6] malformed coinbase: {0}")]
    BadCoinbase(&'static str),
    /// [TX-6]
    #[error("[TX-6] non-coinbase input spends the null prevout")]
    NullPrevout,
    /// [LOCK-1]
    #[error("[LOCK-1] data-carrier output with non-zero value")]
    DataCarrierValue,
    /// [LOCK-4]
    #[error("[LOCK-4] version 1/2 output lock with a program that is not 32 bytes")]
    MalformedLock,
    /// [BLK-4] (a single transaction heavier than a block)
    #[error("[BLK-4] transaction weight {0} exceeds the block limit")]
    TxTooHeavy(u64),

    // ----- transactions (contextual) -----
    /// [TX-7]
    #[error("[TX-7] coinbase lock_time {found} must equal block height {expected}")]
    CoinbaseHeight {
        /// Block height.
        expected: u64,
        /// The coinbase's lock time.
        found: u64,
    },
    /// [TX-8]
    #[error("[TX-8] transaction {0} is not final")]
    NonFinal(Txid),
    /// [TX-9]
    #[error("[TX-9] relative lock time of transaction {0} not yet satisfied")]
    SequenceLocked(Txid),
    /// [BLK-10]
    #[error("[BLK-10] input {0:?} is missing or already spent")]
    MissingInput(OutPoint),
    /// [BLK-10]
    #[error("[BLK-10] coinbase output {0:?} spent before maturity")]
    ImmatureCoinbase(OutPoint),
    /// [BLK-11]
    #[error("[BLK-11] transaction {0} spends more than its inputs")]
    InsufficientInputs(Txid),
    /// [BLK-11]
    #[error("[BLK-11] input values overflow")]
    InputOverflow,
    /// [BLK-11]
    #[error("[BLK-11] coinbase pays {paid} but at most {allowed} is allowed")]
    CoinbaseTooLarge {
        /// Coinbase output total.
        paid: u64,
        /// Subsidy plus fees.
        allowed: u64,
    },
    /// [BLK-13]
    #[error("[BLK-13] output {0:?} already exists unspent")]
    OutputOverwrite(OutPoint),

    // ----- witnesses -----
    /// [LOCK-1]
    #[error("[LOCK-1] input {input} spends an unspendable output")]
    SpendUnspendable {
        /// Input index.
        input: usize,
    },
    /// [LOCK-2]
    #[error("[LOCK-2] input {input}: {reason}")]
    BadP2pqhWitness {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [LOCK-3]
    #[error("[LOCK-3] input {input}: {reason}")]
    BadMultisigWitness {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [LOCK-2]/[LOCK-3]/[LOCK-7]: an ML-DSA-65 signature
    #[error("[SIG-2] input {input}: signature does not verify")]
    BadSignature {
        /// Input index.
        input: usize,
    },
    /// [LOCK-6]
    #[error("[LOCK-6] input {input}: {reason}")]
    BadP2slhWitness {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [LOCK-7]
    #[error("[LOCK-7] input {input}: {reason}")]
    BadHybridWitness {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [LOCK-6]/[LOCK-7]: a SLH-DSA signature
    #[error("[SIG-5] input {input}: SLH-DSA signature does not verify")]
    BadSlhSignature {
        /// Input index.
        input: usize,
    },
    /// [PT-LEAF]: the leaf, or the signature slots
    #[error("[PT-LEAF] input {input}: {reason}")]
    BadTreeLeaf {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [PT-TREE]: the path does not lead from the leaf to the output's root
    #[error("[PT-TREE] input {input}: {reason}")]
    BadTreePath {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [PT-TIME]: the transaction does not meet the leaf's locks
    #[error("[PT-TIME] input {input}: {reason}")]
    TreeLockNotMet {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [PT-HASH]: the preimage of a version 1 leaf
    #[error("[PT-HASH] input {input}: {reason}")]
    BadHashLock {
        /// Input index.
        input: usize,
        /// What was wrong.
        reason: &'static str,
    },
    /// [PT-SIG]: a policy-tree signature
    #[error("[PT-SIG] input {input}: policy-tree signature does not verify")]
    BadTreeSignature {
        /// Input index.
        input: usize,
    },

    // ----- blocks -----
    /// [POW-1]
    #[error("[POW-1] invalid bits: {0}")]
    BadBits(crate::pow::CompactError),
    /// [POW-1]
    #[error("[POW-1] target above the proof-of-work limit")]
    TargetAboveLimit,
    /// [POW-3]
    #[error("[POW-3] the proof-of-work hash does not meet the target")]
    InsufficientWork,
    /// [POW-3] could not be checked now (no engine, or no memory for a cache). Temporary: never a verdict.
    #[error("[POW-3] proof of work not checked: {0}")]
    PowUnavailable(crate::pow::PowError),
    /// [BLK-2]
    #[error("[BLK-2] block has no transactions")]
    NoTransactions,
    /// [BLK-2]
    #[error("[BLK-2] first transaction is not a coinbase")]
    FirstNotCoinbase,
    /// [BLK-2]
    #[error("[BLK-2] more than one coinbase")]
    ExtraCoinbase,
    /// [BLK-3]
    #[error("[BLK-3] merkle root mismatch")]
    BadMerkleRoot,
    /// [BLK-3]
    #[error("[BLK-3] witness root mismatch")]
    BadWitnessRoot,
    /// [BLK-4]
    #[error("[BLK-4] block weight {0} exceeds the limit")]
    BlockTooHeavy(u64),
    /// [BLK-5]
    #[error("[BLK-5] duplicate transaction {0}")]
    DuplicateTx(Txid),
    /// [BLK-6]
    #[error("[BLK-6] bits {found:#010x}, expected {expected:#010x}")]
    WrongBits {
        /// Required bits.
        expected: u32,
        /// Bits in the header.
        found: u32,
    },
    /// [BLK-7]
    #[error("[BLK-7] block time {time} not after median time past {mtp}")]
    TimeTooOld {
        /// Block time.
        time: u64,
        /// Parent's MTP.
        mtp: u64,
    },
    /// [BLK-8] (temporary: may become valid later)
    #[error("[BLK-8] block time {time} is more than 2 hours ahead of {now}")]
    TimeTooNew {
        /// Block time.
        time: u64,
        /// Local adjusted time.
        now: u64,
    },
}

impl ConsensusError {
    /// Whether the transaction may become valid at a later tip: it is early (non-final, sequence
    /// locked, or spending a coinbase not yet mature), not invalid. A peer one block ahead relays such
    /// transactions honestly, so they are not misbehaviour ([P2P-10]).
    pub fn depends_on_tip(&self) -> bool {
        matches!(
            self,
            Self::NonFinal(_) | Self::SequenceLocked(_) | Self::ImmatureCoinbase(_)
        )
    }

    /// Whether the witness is at fault: the same txid with other witnesses may be valid, so only
    /// the wtxid may be remembered as rejected ([P2P-7]).
    pub fn is_witness_failure(&self) -> bool {
        matches!(
            self,
            Self::BadP2pqhWitness { .. }
                | Self::BadMultisigWitness { .. }
                | Self::BadSignature { .. }
                | Self::BadP2slhWitness { .. }
                | Self::BadHybridWitness { .. }
                | Self::BadSlhSignature { .. }
                // A policy-tree spend picks its leaf in the witness, so even a [PT-TIME]
                // failure is the witness's: another leaf may spend the same txid.
                | Self::BadTreeLeaf { .. }
                | Self::BadTreePath { .. }
                | Self::TreeLockNotMet { .. }
                | Self::BadHashLock { .. }
                | Self::BadTreeSignature { .. }
        )
    }

    /// The SPEC rule identifier, e.g. `"TX-3"`.
    pub fn rule(&self) -> &'static str {
        use ConsensusError as E;
        match self {
            E::NoInputs | E::NoOutputs => "TX-3",
            E::OutputTooLarge | E::OutputSumTooLarge => "TX-4",
            E::DuplicateInput(_) => "TX-5",
            E::BadCoinbase(_) | E::NullPrevout => "TX-6",
            E::CoinbaseHeight { .. } => "TX-7",
            E::NonFinal(_) => "TX-8",
            E::SequenceLocked(_) => "TX-9",
            E::DataCarrierValue | E::SpendUnspendable { .. } => "LOCK-1",
            E::BadP2pqhWitness { .. } => "LOCK-2",
            E::BadMultisigWitness { .. } => "LOCK-3",
            E::MalformedLock => "LOCK-4",
            E::BadSignature { .. } => "SIG-2",
            E::BadP2slhWitness { .. } => "LOCK-6",
            E::BadHybridWitness { .. } => "LOCK-7",
            E::BadSlhSignature { .. } => "SIG-5",
            E::BadTreeLeaf { .. } => "PT-LEAF",
            E::BadTreePath { .. } => "PT-TREE",
            E::TreeLockNotMet { .. } => "PT-TIME",
            E::BadHashLock { .. } => "PT-HASH",
            E::BadTreeSignature { .. } => "PT-SIG",
            E::BadBits(_) | E::TargetAboveLimit => "POW-1",
            E::InsufficientWork | E::PowUnavailable(_) => "POW-3",
            E::NoTransactions | E::FirstNotCoinbase | E::ExtraCoinbase => "BLK-2",
            E::BadMerkleRoot | E::BadWitnessRoot => "BLK-3",
            E::TxTooHeavy(_) | E::BlockTooHeavy(_) => "BLK-4",
            E::DuplicateTx(_) => "BLK-5",
            E::WrongBits { .. } => "BLK-6",
            E::TimeTooOld { .. } => "BLK-7",
            E::TimeTooNew { .. } => "BLK-8",
            E::MissingInput(_) | E::ImmatureCoinbase(_) => "BLK-10",
            E::InsufficientInputs(_) | E::InputOverflow | E::CoinbaseTooLarge { .. } => "BLK-11",
            E::OutputOverwrite(_) => "BLK-13",
        }
    }

    /// True when the failure shows the data doesn't match its header (bad proof of work, missing
    /// transactions, merkle or witness root mismatch). The header hash must not be marked
    /// invalid for these: the same header with the right transactions may be valid.
    pub fn is_mutation(&self) -> bool {
        matches!(
            self,
            Self::BadBits(_)
                | Self::TargetAboveLimit
                | Self::InsufficientWork
                | Self::PowUnavailable(_)
                | Self::NoTransactions
                | Self::BadMerkleRoot
                | Self::BadWitnessRoot
        )
    }

    /// False for failures that may pass later ([BLK-8]); a block failing those must not be
    /// marked permanently invalid.
    pub fn is_permanent(&self) -> bool {
        !matches!(self, Self::TimeTooNew { .. } | Self::PowUnavailable(_))
    }
}

#[cfg(test)]
mod tests {
    use super::ConsensusError as E;
    use super::*;
    use crate::pow::CompactError;

    /// One value of every variant, with the four classifications it must have, in the order
    /// `(error, depends_on_tip, is_witness_failure, is_mutation, is_permanent)`.
    #[allow(clippy::too_many_lines)] // one entry per variant, and every variant is listed
    fn every_variant() -> Vec<(E, bool, bool, bool, bool)> {
        let op = OutPoint::new(Txid::ZERO, 0);
        let (t, w, m, p) = (true, true, true, true);
        let (no_t, no_w, no_m, no_p) = (false, false, false, false);
        vec![
            (E::NoInputs, no_t, no_w, no_m, p),
            (E::NoOutputs, no_t, no_w, no_m, p),
            (E::OutputTooLarge, no_t, no_w, no_m, p),
            (E::OutputSumTooLarge, no_t, no_w, no_m, p),
            (E::DuplicateInput(op), no_t, no_w, no_m, p),
            (E::BadCoinbase("x"), no_t, no_w, no_m, p),
            (E::NullPrevout, no_t, no_w, no_m, p),
            (E::DataCarrierValue, no_t, no_w, no_m, p),
            (E::MalformedLock, no_t, no_w, no_m, p),
            (E::TxTooHeavy(1), no_t, no_w, no_m, p),
            (
                E::CoinbaseHeight {
                    expected: 1,
                    found: 2,
                },
                no_t,
                no_w,
                no_m,
                p,
            ),
            (E::NonFinal(Txid::ZERO), t, no_w, no_m, p),
            (E::SequenceLocked(Txid::ZERO), t, no_w, no_m, p),
            (E::MissingInput(op), no_t, no_w, no_m, p),
            (E::ImmatureCoinbase(op), t, no_w, no_m, p),
            (E::InsufficientInputs(Txid::ZERO), no_t, no_w, no_m, p),
            (E::InputOverflow, no_t, no_w, no_m, p),
            (
                E::CoinbaseTooLarge {
                    paid: 2,
                    allowed: 1,
                },
                no_t,
                no_w,
                no_m,
                p,
            ),
            (E::OutputOverwrite(op), no_t, no_w, no_m, p),
            (E::SpendUnspendable { input: 0 }, no_t, no_w, no_m, p),
            (
                E::BadP2pqhWitness {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (
                E::BadMultisigWitness {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (E::BadSignature { input: 0 }, no_t, w, no_m, p),
            (
                E::BadP2slhWitness {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (
                E::BadHybridWitness {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (E::BadSlhSignature { input: 0 }, no_t, w, no_m, p),
            (
                E::BadTreeLeaf {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (
                E::BadTreePath {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (
                E::TreeLockNotMet {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (
                E::BadHashLock {
                    input: 0,
                    reason: "x",
                },
                no_t,
                w,
                no_m,
                p,
            ),
            (E::BadTreeSignature { input: 0 }, no_t, w, no_m, p),
            (E::BadBits(CompactError::Zero), no_t, no_w, m, p),
            (E::TargetAboveLimit, no_t, no_w, m, p),
            (E::InsufficientWork, no_t, no_w, m, p),
            // Not checked is not a verdict: never stored as failed, tried again later.
            (
                E::PowUnavailable(crate::pow::PowError::Busy("x")),
                no_t,
                no_w,
                m,
                no_p,
            ),
            (E::NoTransactions, no_t, no_w, m, p),
            (E::FirstNotCoinbase, no_t, no_w, no_m, p),
            (E::ExtraCoinbase, no_t, no_w, no_m, p),
            (E::BadMerkleRoot, no_t, no_w, m, p),
            (E::BadWitnessRoot, no_t, no_w, m, p),
            (E::BlockTooHeavy(1), no_t, no_w, no_m, p),
            (E::DuplicateTx(Txid::ZERO), no_t, no_w, no_m, p),
            (
                E::WrongBits {
                    expected: 1,
                    found: 2,
                },
                no_t,
                no_w,
                no_m,
                p,
            ),
            (E::TimeTooOld { time: 1, mtp: 2 }, no_t, no_w, no_m, p),
            (E::TimeTooNew { time: 2, now: 1 }, no_t, no_w, no_m, no_p),
        ]
    }

    #[test]
    fn every_variant_is_classified_exactly() {
        let all = every_variant();
        assert_eq!(all.len(), 45, "one entry per ConsensusError variant");
        for (e, tip, witness, mutation, permanent) in all {
            assert_eq!(e.depends_on_tip(), tip, "depends_on_tip of {e}");
            assert_eq!(e.is_witness_failure(), witness, "is_witness_failure of {e}");
            assert_eq!(e.is_mutation(), mutation, "is_mutation of {e}");
            assert_eq!(e.is_permanent(), permanent, "is_permanent of {e}");
        }
    }
}
