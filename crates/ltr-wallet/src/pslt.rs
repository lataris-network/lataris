//! PSLT: unsigned and partly signed transactions ([WAL-4]).
//!
//! An PSLT carries everything a signer needs and nothing it must trust: the spent outputs are
//! committed to by every signature ([SIG-1]), so a lying creator only produces invalid signatures.

use ltr_consensus::WitnessRules;
use ltr_consensus::validation::{check_tree_locks, verify_input, verify_tx_witnesses_with};
use ltr_crypto::mldsa::{SecretKey, Signature, TREE_SIGNING_CONTEXT, TX_SIGNING_CONTEXT};
use ltr_crypto::{Hash256, SlhSecretKey};
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader, write_compact_size};
use ltr_primitives::lock::VERSION_POLICY_TREE;
use ltr_primitives::ptree::{MAX_PATH_LEN, PolicyLeaf, branch_hash, tree_message};
use ltr_primitives::{
    Amount, BlockHash, LockKind, MultisigPolicy, OutputLock, SighashCache, Transaction, TxOut,
    Witness, decode,
};

use crate::derive::KeyPath;
use crate::error::{Result, WalletError};
use crate::savings::{SavingsKind, SavingsPath, witness_template};

const MAGIC: &[u8; 5] = b"pslt\xff";
/// The version written. Version 1 (no records) is still read.
const VERSION: u8 = 2;
/// Input record: the P2PQMS policy the input spends ([LOCK-3]).
const RECORD_POLICY: u64 = 1;
/// Input record: the savings key path of a P2SLH or hybrid input ([WAL-12]): the SLH-DSA path
/// `m/205'/coin'/account'/chain'/index'` as 5 × u32, little-endian.
const RECORD_SAVINGS_PATH: u64 = 2;
/// Input record: the policy-tree leaf the input spends ([PT-LEAF]), with record 4.
const RECORD_TREE_LEAF: u64 = 3;
/// Input record: that leaf's path to the root ([PT-TREE]): 0 to 8 hashes of 32 bytes.
const RECORD_TREE_PATH: u64 = 4;
/// Most records of one kind a PSLT may carry.
const MAX_RECORDS: usize = 1_000;

/// The branch of a policy tree a PSLT input spends ([WAL-4] input records 3 and 4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeInput {
    /// The leaf ([PT-LEAF]).
    pub leaf: PolicyLeaf,
    /// The sibling hashes from the leaf up to the root ([PT-TREE]), at most 8.
    pub path: Vec<Hash256>,
}

impl TreeInput {
    /// The root the leaf and path give; `None` for a path of more than 8 hashes.
    pub fn root(&self) -> Option<Hash256> {
        (self.path.len() <= MAX_PATH_LEN / 32).then(|| {
            self.path
                .iter()
                .fold(self.leaf.hash(), |h, s| branch_hash(&h, s))
        })
    }

    /// The path as the witness carries it: the hashes one after the other.
    pub fn path_bytes(&self) -> Vec<u8> {
        self.path.iter().flat_map(|h| h.to_bytes()).collect()
    }

    /// Witness items before the signature slots: the leaf, the path and, for a version 1 leaf,
    /// the preimage.
    fn slot_offset(&self) -> usize {
        if self.leaf.hash_lock().is_some() {
            3
        } else {
            2
        }
    }

    /// The witness with no signature and no preimage: `[leaf, path, (empty), n empty slots]`.
    fn empty_witness(&self) -> Vec<Vec<u8>> {
        let mut items = vec![self.leaf.to_bytes(), self.path_bytes()];
        items.resize(self.slot_offset() + self.leaf.keys().len(), Vec::new());
        items
    }

    /// Whether `items` is shaped as this branch's witness: its leaf, its path, the right number
    /// of items.
    fn shapes(&self, items: &[Vec<u8>]) -> bool {
        items.len() == self.slot_offset() + self.leaf.keys().len()
            && items.first().is_some_and(|l| *l == self.leaf.to_bytes())
            && items.get(1).is_some_and(|p| *p == self.path_bytes())
    }
}

/// The 32-byte program of a policy-tree output (version 0x05), the only kind [PT-TREE] gives a
/// meaning; `None` for anything else.
fn tree_program(out: &TxOut) -> Option<&[u8; 32]> {
    (out.lock.version == VERSION_POLICY_TREE)
        .then(|| <&[u8; 32]>::try_from(out.lock.program.as_slice()).ok())
        .flatten()
}

/// The [WAL-4] rules for policy-tree inputs: records only on an input that spends a policy tree,
/// whose root they rebuild, and never a preimage in a version 1 leaf's witness. The input index
/// and what is wrong, if anything is.
fn check_tree_inputs(
    tx: &Transaction,
    spent: &[TxOut],
    trees: &[Option<TreeInput>],
) -> std::result::Result<(), (usize, &'static str)> {
    for (i, ((input, out), tree)) in tx.inputs.iter().zip(spent).zip(trees).enumerate() {
        let program = tree_program(out);
        if let Some(t) = tree {
            let Some(program) = program else {
                return Err((
                    i,
                    "a policy-tree record on an input that does not spend a policy tree",
                ));
            };
            if t.root().as_ref().map(Hash256::as_bytes) != Some(program) {
                return Err((
                    i,
                    "the policy-tree leaf and path do not give the output it spends",
                ));
            }
        }
        if program.is_some() {
            let items = input.witness.items();
            let leaf = tree
                .as_ref()
                .map(|t| t.leaf.clone())
                .or_else(|| items.first().and_then(|b| PolicyLeaf::from_bytes(b).ok()));
            if leaf.is_some_and(|l| l.hash_lock().is_some())
                && items.get(2).is_some_and(|p| !p.is_empty())
            {
                return Err((i, "a PSLT never carries a hash-lock preimage"));
            }
        }
    }
    Ok(())
}

/// What an output is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputRole {
    /// Pays someone.
    Payment = 0,
    /// Returns change to the creating wallet.
    Change = 1,
}

/// An unsigned or partly signed transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pslt {
    /// Network the transaction is for.
    pub genesis: BlockHash,
    /// The transaction; a missing signature is an empty witness.
    pub tx: Transaction,
    /// The output each input spends.
    pub spent: Vec<TxOut>,
    /// Where the signing key of each input is, if known.
    pub key_hints: Vec<Option<KeyPath>>,
    /// The role of each output.
    pub roles: Vec<OutputRole>,
    /// For each input that spends a P2PQMS output, its policy ([LOCK-3]): what signers sign
    /// for and the witness carries. A multisig input's partial signatures travel in its witness,
    /// `[policy, s_1, …, s_n]` with empty items for the keys that have not signed.
    pub policies: Vec<Option<MultisigPolicy>>,
    /// For each input that spends a P2SLH or hybrid output, where its savings key is
    /// ([WAL-12]), if known: a hint like `key_hints`, never believed by a signer.
    pub savings_paths: Vec<Option<SavingsPath>>,
    /// For each input that spends a policy-tree output, the branch it spends ([WAL-4] records 3
    /// and 4), if known: the leaf and path must rebuild the spent root. Its partial signatures
    /// travel in its witness, `[leaf, path, s_1, …, s_n]` (`[leaf, path, empty, s_1, …, s_n]` for
    /// a version 1 leaf: a preimage never travels in a PSLT).
    pub tree_inputs: Vec<Option<TreeInput>>,
    /// Records this version does not know (forward compatibility): kept, combined and written
    /// back unchanged.
    pub unknown: UnknownRecords,
}

/// Records of a later PSLT version, by where they appeared: `(type, value)` pairs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnknownRecords {
    /// Records about the whole PSLT.
    pub global: Vec<(u64, Vec<u8>)>,
    /// Per input.
    pub inputs: Vec<Vec<(u64, Vec<u8>)>>,
    /// Per output.
    pub outputs: Vec<Vec<(u64, Vec<u8>)>>,
}

/// Highest fee rate a wallet builds or signs at without an explicit override, in units per vB:
/// 1,000 times the minimum relay rate ([POL-1]). A typo in a custom rate cannot burn the payment.
pub const MAX_FEE_RATE: u64 = 1_000;

/// Where an output goes, as the signer determines it from its own keys. Never taken from the
/// PSLT's roles, which the (possibly compromised) machine that built it wrote ([WAL-4]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Pays a lock this wallet does not hold: the money leaves the wallet.
    External,
    /// Pays one of this wallet's change keys.
    OwnChange,
    /// Pays one of this wallet's receive keys.
    OwnReceive,
    /// Pays a vault whose owner key this wallet holds ([WAL-15]).
    OwnVault,
}

/// What a PSLT really does, from the signer's point of view. The amounts are the wallet's own
/// (review finding M4): an input and an output of someone else's passing through the same
/// transaction change neither what leaves the wallet nor what it pays others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PsltReview {
    /// The verified destination of each output, in order.
    pub destinations: Vec<Destination>,
    /// Outputs labelled change that do not pay this wallet: the label is false.
    pub false_change: Vec<usize>,
    /// Which inputs spend this wallet's own coins, in order.
    pub own_inputs: Vec<bool>,
    /// What leaves the wallet: its own inputs less its own outputs (zero when it gets back as
    /// much as it spends, or more).
    pub leaves_wallet: Amount,
    /// What of that goes to others: [`Self::leaves_wallet`] less the fee, which the wallet is
    /// taken to pay first (the review never assumes someone else pays it).
    pub sent_away: Amount,
    /// Inputs minus outputs of the whole transaction; `None` if the outputs exceed the inputs.
    pub fee: Option<Amount>,
    /// Weight once every input carries its signature, each sized from the lock it spends (never
    /// from a witness already in the PSLT).
    pub signed_weight: u64,
    /// Multisig inputs whose policy the PSLT does not carry: their signed size, and so the fee
    /// rate, is not known ([`Pslt::unsized_inputs`]).
    pub unsized_inputs: Vec<usize>,
    /// The wallet's own outputs and inputs were derived again from its recovery words (it was
    /// unlocked): `false` when it judged them from its database alone.
    pub verified: bool,
    /// The key path of each output that pays one of the wallet's own single-key change or
    /// receive keys, in order (`None` for every other output): a signer shows the index, and
    /// says when a restore with the default address window may not find it (docs/SIGNER.md,
    /// section 11).
    pub own_paths: Vec<Option<KeyPath>>,
    /// Outputs that pay one of this wallet's own savings keys where, for all it knows, the savings
    /// rules are not in force yet: anybody could spend them ([LOCK-5]), so they count as leaving
    /// the wallet ([`Self::notices`]).
    pub open_savings: Vec<usize>,
    /// For the words about [`Self::open_savings`]: the height the savings rules apply from in this
    /// release, and whether the wallet knows the chain's (an offline signer does not).
    pub savings_height: (Option<u32>, bool),
}

/// One of [`PsltReview::notices`] by its parts, for a screen that words it in its own language: an output
/// that pays a savings key of this wallet where savings outputs are not, or are not known to be, protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavingsNotice {
    /// The output's place in the transaction.
    pub output: usize,
    /// The height the savings rules apply from in this release, if it sets one.
    pub from: Option<u32>,
    /// `true`: the wallet follows the chain and knows that height is not reached; `false`: it follows no
    /// chain (an offline signer) and cannot tell.
    pub known: bool,
}

impl PsltReview {
    /// [`Self::notices`] by their parts, one for each, in the same order.
    pub fn savings_notices(&self) -> Vec<SavingsNotice> {
        let (from, known) = self.savings_height;
        self.open_savings
            .iter()
            .map(|&output| SavingsNotice {
                output,
                from,
                known,
            })
            .collect()
    }

    /// What the signer should know before it signs, though it is no reason to refuse: for each of
    /// [`Self::open_savings`], who could take it.
    pub fn notices(&self) -> Vec<String> {
        let text = |n: SavingsNotice| {
            let i = n.output;
            let from = n
                .from
                .map_or_else(|| "a later height".to_owned(), |h| format!("height {h}"));
            if n.known {
                format!(
                    "output {i} pays a savings key of this wallet, but savings outputs are \
                     protected only from {from} on, which the chain has not reached: until then \
                     anybody can take it. It counts as leaving this wallet"
                )
            } else {
                format!(
                    "output {i} pays a savings key of this wallet. This signer follows no chain, \
                     so it cannot tell whether the chain has reached {from}, from which on savings \
                     outputs are protected: from then on the output is this wallet's own, before \
                     that anybody can take it. It counts as leaving this wallet here; check the \
                     chain's height elsewhere before you sign"
                )
            }
        };
        self.savings_notices().into_iter().map(text).collect()
    }

    /// The fee rate in units per vB, rounded up.
    pub fn fee_rate(&self) -> Option<u64> {
        let vsize = self.signed_weight.div_ceil(4).max(1);
        self.fee.map(|f| f.units().div_ceil(vsize))
    }

    /// The part of the fee the wallet pays: all of it, up to what leaves the wallet.
    pub fn wallet_fee(&self) -> Option<Amount> {
        self.fee.map(|f| f.min(self.leaves_wallet))
    }

    /// Why this PSLT must not be signed, if it must not. `allow_high_fee` lifts only the fee
    /// limits: a false change label is never accepted.
    pub fn refusal(&self, allow_high_fee: bool) -> Option<String> {
        self.refusal_kind(allow_high_fee)
            .map(|r| self.refusal_text(r))
    }

    /// [`Self::refusal`] by name: what a screen words in its own language, and whether a separate,
    /// deliberate override (`allow_high_fee`) lifts it (docs/SIGNER.md, section 6).
    pub fn refusal_kind(&self, allow_high_fee: bool) -> Option<Refusal> {
        if let Some(i) = self.false_change.first() {
            return Some(Refusal::FalseChange(*i));
        }
        let Some(fee) = self.fee else {
            return Some(Refusal::OutputsExceedInputs);
        };
        if allow_high_fee {
            return None;
        }
        if let Some(i) = self.unsized_inputs.first() {
            return Some(Refusal::UnsizedInput(*i));
        }
        let rate = self.fee_rate().unwrap_or(0);
        if rate > MAX_FEE_RATE {
            return Some(Refusal::FeeRate(rate));
        }
        let wallet_fee = fee.min(self.leaves_wallet);
        if self.sent_away > Amount::ZERO && wallet_fee > self.sent_away {
            return Some(Refusal::FeeAboveSent);
        }
        None
    }

    fn refusal_text(&self, r: Refusal) -> String {
        match r {
            Refusal::FalseChange(i) => format!(
                "output {i} is labelled change but does not pay this wallet; the PSLT may have \
                 been altered to send that amount elsewhere"
            ),
            Refusal::OutputsExceedInputs => "the outputs exceed the inputs".into(),
            Refusal::UnsizedInput(i) => format!(
                "input {i} spends a multisig output whose policy the PSLT does not carry, so its \
                 signed size and the fee rate cannot be known; allow a high fee explicitly to \
                 sign anyway"
            ),
            Refusal::FeeRate(rate) => format!(
                "the fee rate of {rate} units/vB is above the limit of {MAX_FEE_RATE}; allow a \
                 high fee explicitly if this is intended"
            ),
            Refusal::FeeAboveSent => format!(
                "the fee ({}) is larger than the amount sent ({}); allow a high fee \
                 explicitly if this is intended",
                self.wallet_fee().unwrap_or(Amount::ZERO),
                self.sent_away
            ),
        }
    }
}

/// Why a signer refuses a PSLT ([`PsltReview::refusal_kind`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// This output is labelled change but does not pay the wallet. Never overridden.
    FalseChange(usize),
    /// The outputs exceed the inputs: a negative fee. Never overridden.
    OutputsExceedInputs,
    /// This multisig input's policy is not in the PSLT, so the fee rate is not known.
    UnsizedInput(usize),
    /// The fee rate (units/vB) is above [`MAX_FEE_RATE`].
    FeeRate(u64),
    /// The fee the wallet pays is larger than what it sends to others.
    FeeAboveSent,
}

impl Refusal {
    /// Its stable `snake_case` name.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::FalseChange(_) => "false_change",
            Self::OutputsExceedInputs => "outputs_exceed_inputs",
            Self::UnsizedInput(_) => "unsized_multisig_input",
            Self::FeeRate(_) => "fee_rate_above_limit",
            Self::FeeAboveSent => "fee_above_amount_sent",
        }
    }

    /// Whether `allow_high_fee` lifts it: only the fee limits, never a false change label or a
    /// negative fee.
    pub const fn overridable(self) -> bool {
        !matches!(self, Self::FalseChange(_) | Self::OutputsExceedInputs)
    }
}

fn pslt_err(e: impl std::fmt::Display) -> WalletError {
    WalletError::Pslt(e.to_string())
}

impl Pslt {
    /// Assemble; the lists must match the transaction's inputs and outputs.
    pub fn new(
        genesis: BlockHash,
        tx: Transaction,
        spent: Vec<TxOut>,
        key_hints: Vec<Option<KeyPath>>,
        roles: Vec<OutputRole>,
    ) -> Result<Self> {
        let n = tx.inputs.len();
        let m = tx.outputs.len();
        let f = Self {
            genesis,
            tx,
            spent,
            key_hints,
            roles,
            policies: vec![None; n],
            savings_paths: vec![None; n],
            tree_inputs: vec![None; n],
            unknown: UnknownRecords {
                global: Vec::new(),
                inputs: vec![Vec::new(); n],
                outputs: vec![Vec::new(); m],
            },
        };
        f.check_shape()?;
        Ok(f)
    }

    /// Record the policy-tree branch input `i` spends ([WAL-4] records 3 and 4); it must rebuild
    /// the spent root.
    pub fn set_tree_input(&mut self, i: usize, tree: TreeInput) -> Result<()> {
        let slot = self
            .tree_inputs
            .get_mut(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        let old = slot.replace(tree);
        if let Err(e) = self.check_shape() {
            if let Some(s) = self.tree_inputs.get_mut(i) {
                *s = old;
            }
            return Err(e);
        }
        Ok(())
    }

    fn check_shape(&self) -> Result<()> {
        let n = self.tx.inputs.len();
        if n == 0
            || self.spent.len() != n
            || self.key_hints.len() != n
            || self.policies.len() != n
            || self.savings_paths.len() != n
            || self.tree_inputs.len() != n
            || self.unknown.inputs.len() != n
            || self.roles.len() != self.tx.outputs.len()
            || self.unknown.outputs.len() != self.tx.outputs.len()
        {
            return Err(WalletError::Pslt(
                "input or output lists do not match the transaction".into(),
            ));
        }
        for (i, (policy, spent)) in self.policies.iter().zip(&self.spent).enumerate() {
            match (policy, spent.lock.kind()) {
                (None, _) => {}
                (Some(p), LockKind::P2pqms(program)) if p.program().as_bytes() == program => {}
                (Some(_), _) => {
                    return Err(pslt_err(format!(
                        "input {i}: the policy does not match the output it spends"
                    )));
                }
            }
        }
        for (i, (path, spent)) in self.savings_paths.iter().zip(&self.spent).enumerate() {
            if let Some(p) = path
                && SavingsKind::from_version(spent.lock.version) != Some(p.kind)
            {
                return Err(pslt_err(format!(
                    "input {i}: the savings path is not of the kind of output it spends"
                )));
            }
        }
        check_tree_inputs(&self.tx, &self.spent, &self.tree_inputs)
            .map_err(|(i, why)| pslt_err(format!("input {i}: {why}")))
    }

    /// The policy-tree branch input `i` spends: its records, or else its witness's leaf and path
    /// when they rebuild the spent root. `None` for an input that does not spend a policy tree.
    pub fn tree_input(&self, i: usize) -> Option<TreeInput> {
        let program = tree_program(self.spent.get(i)?)?;
        if let Some(t) = self.tree_inputs.get(i).cloned().flatten() {
            return Some(t);
        }
        let items = self.tx.inputs.get(i)?.witness.items();
        let leaf = PolicyLeaf::from_bytes(items.first()?).ok()?;
        let path_bytes = items.get(1)?;
        let (hashes, rest) = path_bytes.as_chunks::<32>();
        if !rest.is_empty() {
            return None;
        }
        let t = TreeInput {
            leaf,
            path: hashes.iter().map(|h| Hash256::from_bytes(*h)).collect(),
        };
        (t.root().as_ref().map(Hash256::as_bytes) == Some(program)).then_some(t)
    }

    /// Sum of spent values.
    pub fn input_value(&self) -> Option<Amount> {
        Amount::checked_sum(self.spent.iter().map(|o| o.value))
    }

    /// Sum of output values.
    pub fn output_value(&self) -> Option<Amount> {
        Amount::checked_sum(self.tx.outputs.iter().map(|o| o.value))
    }

    /// The fee (inputs minus outputs); `None` if the outputs exceed the inputs.
    pub fn fee(&self) -> Option<Amount> {
        self.input_value()?.checked_sub(self.output_value()?)
    }

    /// The transaction's weight once every input is signed (exact: ML-DSA-65 and SLH-DSA keys
    /// and signatures have fixed sizes). Each input is sized from the lock it spends, whatever
    /// witness the PSLT already carries (review finding M4: an unverified witness of any size
    /// must not move the fee rate a signer checks). A multisig input counts once its policy is
    /// known; a P2SLH or hybrid input where the witness `rules` of the block the transaction is for
    /// (the node's next block) make it one ([LOCK-6], [LOCK-7]): below their activation height it is
    /// spent with an empty witness ([LOCK-5]).
    pub fn signed_weight_with(&self, rules: WitnessRules) -> u64 {
        let mut tx = self.tx.clone();
        for (i, (input, spent)) in tx.inputs.iter_mut().zip(&self.spent).enumerate() {
            input.witness = match spent.lock.kind() {
                LockKind::P2pqh(_) => p2pqh_witness_template(),
                // Without its policy a multisig input cannot be sized: counted at its least (an
                // empty witness), which can only raise the fee rate a signer checks, and named in
                // [`Self::unsized_inputs`] (review round 2).
                LockKind::P2pqms(_) => self
                    .policy(i)
                    .map_or_else(|| Witness(Vec::new()), |p| multisig_witness_template(&p)),
                // A policy-tree input whose branch is known ([PT-TREE]); a savings lock where
                // active; anything else under a reserved version is spent with an empty witness
                // ([LOCK-5]), as are locks no witness can spend.
                LockKind::Reserved => match self.tree_input(i) {
                    Some(t) => tree_witness_template(&t),
                    None => SavingsKind::from_version(spent.lock.version)
                        .filter(|_| rules.slh_dsa)
                        .map_or_else(|| Witness(Vec::new()), witness_template),
                },
                LockKind::DataCarrier(_) | LockKind::Malformed => Witness(Vec::new()),
            };
        }
        tx.weight()
    }

    /// [`Self::signed_weight_with`] under the strictest rules of this PSLT's network, for a caller
    /// that knows no height: every activation its release schedules, as [`Self::finalize`] checks
    /// them. The size of a spend that is valid at any height.
    pub fn signed_weight(&self) -> u64 {
        self.signed_weight_with(self.strictest_rules())
    }

    /// The multisig inputs whose policy is not known (no record, no policy as the witness's first
    /// item): their signed size cannot be.
    pub fn unsized_inputs(&self) -> Vec<usize> {
        (0..self.spent.len())
            .filter(|&i| {
                matches!(
                    self.spent.get(i).map(|o| o.lock.kind()),
                    Some(LockKind::P2pqms(_))
                ) && self.policy(i).is_none()
            })
            .collect()
    }

    /// The policy of multisig input `i`: the record, or the first witness item, if it is the
    /// policy of the output the input spends.
    pub fn policy(&self, i: usize) -> Option<MultisigPolicy> {
        let LockKind::P2pqms(program) = self.spent.get(i)?.lock.kind() else {
            return None;
        };
        let p = if let Some(p) = self.policies.get(i).cloned().flatten() {
            p
        } else {
            let item = self.tx.inputs.get(i)?.witness.items().first()?;
            MultisigPolicy::from_bytes(item).ok()?
        };
        (p.program().as_bytes() == program).then_some(p)
    }

    /// Remove from input `i` every signature that does not verify (review finding M4): a
    /// single-key or savings input's whole witness unless it is valid; a multisig input's
    /// signatures one by one against their keys of the policy (a partial witness may be valid),
    /// or all of it when it is not shaped `[policy, s_1, …, s_n]` for the policy it spends.
    /// Returns whether anything was removed. A signer calls it on the inputs it signs before
    /// counting what is signed: a witness that is only there is not a signature.
    pub fn strip_invalid_witness(&mut self, i: usize) -> Result<bool> {
        let Some(spent) = self.spent.get(i).cloned() else {
            return Err(pslt_err(format!("no input {i}")));
        };
        let Some(input) = self.tx.inputs.get(i) else {
            return Err(pslt_err(format!("no input {i}")));
        };
        if input.witness.items().is_empty() {
            return Ok(false);
        }
        if tree_program(&spent).is_some() {
            return self.strip_invalid_tree_witness(i);
        }
        if let LockKind::P2pqms(program) = spent.lock.kind() {
            let items = input.witness.items().to_vec();
            let policy = items
                .first()
                .and_then(|b| MultisigPolicy::from_bytes(b).ok())
                .filter(|p| p.program().as_bytes() == program)
                .filter(|p| items.len() == p.keys().len() + 1);
            let Some(policy) = policy else {
                self.set_witness(i, Witness(Vec::new()))?;
                return Ok(true);
            };
            let msg = self.sighash(i)?;
            let mut kept = items.clone();
            let mut removed = false;
            for (slot, key) in kept.iter_mut().skip(1).zip(policy.keys()) {
                if slot.is_empty() {
                    continue;
                }
                let valid = Signature::from_slice(slot).is_ok_and(|sig| {
                    ltr_crypto::mldsa::verify(key, msg.as_bytes(), TX_SIGNING_CONTEXT, &sig)
                });
                if !valid {
                    slot.clear();
                    removed = true;
                }
            }
            if removed {
                self.set_witness(i, Witness(kept))?;
            }
            return Ok(removed);
        }
        let cache = SighashCache::new(&self.tx, &self.spent, self.genesis).map_err(pslt_err)?;
        let rules = self.strictest_rules();
        if verify_input(&self.tx, i, &spent, &cache, rules).is_ok() {
            return Ok(false);
        }
        self.set_witness(i, Witness(Vec::new()))?;
        Ok(true)
    }

    /// [`Self::strip_invalid_witness`] for a policy-tree input: each slot against its key of the
    /// leaf over the tree message ([PT-SIG]); the whole witness when it is not shaped
    /// `[leaf, path, (empty), s_1, …, s_n]` for the branch the input spends; and a preimage,
    /// which never belongs in a PSLT.
    fn strip_invalid_tree_witness(&mut self, i: usize) -> Result<bool> {
        let items = self
            .tx
            .inputs
            .get(i)
            .map_or_else(Vec::new, |input| input.witness.items().to_vec());
        let Some(tree) = self.tree_input(i).filter(|t| t.shapes(&items)) else {
            self.set_witness(i, Witness(Vec::new()))?;
            return Ok(true);
        };
        let msg = tree_message(&self.sighash(i)?, &tree.leaf.hash());
        let offset = tree.slot_offset();
        let mut kept = items;
        let mut removed = false;
        if offset == 3
            && let Some(p) = kept.get_mut(2)
            && !p.is_empty()
        {
            p.clear();
            removed = true;
        }
        for (slot, key) in kept.iter_mut().skip(offset).zip(tree.leaf.keys()) {
            if slot.is_empty() {
                continue;
            }
            let valid = Signature::from_slice(slot).is_ok_and(|sig| {
                ltr_crypto::mldsa::verify(key, msg.as_bytes(), TREE_SIGNING_CONTEXT, &sig)
            });
            if !valid {
                slot.clear();
                removed = true;
            }
        }
        if removed {
            self.set_witness(i, Witness(kept))?;
        }
        Ok(removed)
    }

    /// Sign policy-tree input `i` with `key`, one of the keys of the leaf its records name
    /// ([PT-SIG], [WAL-4]), under the witness `rules` of the block the transaction is for (the
    /// node's next block): only where [PT-TREE] is active, and only when the transaction meets
    /// the leaf's locks ([PT-TIME]), since a signature for a spend that can never be valid is no
    /// use to anyone. The witness becomes `[leaf, path, (empty), s_1, …, s_n]`, keeping
    /// signatures already there. Signing is hedged ([SIG-2]).
    pub fn sign_tree_input(
        &mut self,
        i: usize,
        key: &SecretKey,
        rules: WitnessRules,
    ) -> Result<()> {
        if !rules.policy_tree {
            return Err(pslt_err(
                "policy-tree outputs are not active for the next block on this PSLT's network \
                 (ADR 0019)",
            ));
        }
        let tree =
            self.tree_inputs.get(i).cloned().flatten().ok_or_else(|| {
                pslt_err(format!("input {i}: no policy-tree leaf and path records"))
            })?;
        let pk = key.public_key();
        let slot = tree
            .leaf
            .keys()
            .iter()
            .position(|k| *k == pk)
            .ok_or_else(|| pslt_err(format!("input {i}: this key is not in the leaf")))?;
        check_tree_locks(&self.tx, i, &tree.leaf)
            .map_err(|why| pslt_err(format!("input {i}: [PT-TIME] {why}")))?;
        let msg = tree_message(&self.sighash(i)?, &tree.leaf.hash());
        let sig = key
            .sign(msg.as_bytes(), TREE_SIGNING_CONTEXT)
            .map_err(pslt_err)?;
        let input = self
            .tx
            .inputs
            .get_mut(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        let mut items = input.witness.items().to_vec();
        if !tree.shapes(&items) {
            items = tree.empty_witness();
        }
        if let Some(s) = items.get_mut(tree.slot_offset() + slot) {
            *s = sig.as_bytes().to_vec();
        }
        input.witness = Witness(items);
        Ok(())
    }

    /// Signatures input `i` carries (a single-key input: 0 or 1).
    pub fn signatures(&self, i: usize) -> usize {
        let Some(input) = self.tx.inputs.get(i) else {
            return 0;
        };
        if let Some(t) = self.tree_input(i) {
            return input
                .witness
                .items()
                .iter()
                .skip(t.slot_offset())
                .filter(|s| !s.is_empty())
                .count();
        }
        match self.spent.get(i).map(|o| o.lock.kind()) {
            Some(LockKind::P2pqms(_)) => input
                .witness
                .items()
                .iter()
                .skip(1)
                .filter(|s| !s.is_empty())
                .count(),
            _ => usize::from(!input.witness.items().is_empty()),
        }
    }

    /// Signatures input `i` needs: a multisig policy's or a policy-tree leaf's threshold,
    /// otherwise 1.
    pub fn signatures_needed(&self, i: usize) -> usize {
        if let Some(t) = self.tree_input(i) {
            return usize::from(t.leaf.threshold());
        }
        match self.spent.get(i).map(|o| o.lock.kind()) {
            Some(LockKind::P2pqms(_)) => self.policy(i).map_or(1, |p| usize::from(p.threshold())),
            _ => 1,
        }
    }

    /// True when input `i` has every signature it needs.
    pub fn is_signed(&self, i: usize) -> bool {
        self.signatures(i) >= self.signatures_needed(i)
    }

    /// True when every input has a witness.
    pub fn is_complete(&self) -> bool {
        (0..self.tx.inputs.len()).all(|i| self.is_signed(i))
    }

    /// Sign input `i` with `key`, which must own the spent P2PQH output.
    pub fn sign_input(&mut self, i: usize, key: &SecretKey) -> Result<()> {
        let pk = key.public_key();
        let spent = self
            .spent
            .get(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        if spent.lock != OutputLock::p2pqh(&pk) {
            return Err(pslt_err(format!("input {i} is not locked to this key")));
        }
        let cache = SighashCache::new(&self.tx, &self.spent, self.genesis).map_err(pslt_err)?;
        let msg = cache.sighash(i).map_err(pslt_err)?;
        let sig = key
            .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
            .map_err(pslt_err)?;
        let input = self
            .tx
            .inputs
            .get_mut(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        input.witness = Witness(vec![pk.as_bytes().to_vec(), sig.as_bytes().to_vec()]);
        Ok(())
    }

    /// Sign input `i`, which spends a P2SLH output of `slh` ([LOCK-6]): witness `[pk, sig]`, under
    /// the witness `rules` of the block the transaction is for (the node's next block), and only
    /// where they make the output a P2SLH one. Signing is hedged ([SIG-5]) and takes a fraction of a
    /// second.
    pub fn sign_p2slh_input(
        &mut self,
        i: usize,
        slh: &SlhSecretKey,
        rules: WitnessRules,
    ) -> Result<()> {
        let pk = slh.public_key();
        self.check_savings_lock(i, &OutputLock::p2slh(&pk), rules)?;
        let msg = self.sighash(i)?;
        let sig = slh
            .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
            .map_err(pslt_err)?;
        self.set_witness(
            i,
            Witness(vec![pk.as_bytes().to_vec(), sig.as_bytes().to_vec()]),
        )
    }

    /// Sign input `i`, which spends a hybrid output of `ml` and `slh` ([LOCK-7]): both keys sign
    /// the same sighash, witness `[pk_ml, pk_slh, sig_ml, sig_slh]`, under `rules` as in
    /// [`Self::sign_p2slh_input`].
    pub fn sign_hybrid_input(
        &mut self,
        i: usize,
        ml: &SecretKey,
        slh: &SlhSecretKey,
        rules: WitnessRules,
    ) -> Result<()> {
        let (pk_ml, pk_slh) = (ml.public_key(), slh.public_key());
        self.check_savings_lock(i, &OutputLock::p2hyb(&pk_ml, &pk_slh), rules)?;
        let msg = self.sighash(i)?;
        let sig_ml = ml
            .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
            .map_err(pslt_err)?;
        let sig_slh = slh
            .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
            .map_err(pslt_err)?;
        self.set_witness(
            i,
            Witness(vec![
                pk_ml.as_bytes().to_vec(),
                pk_slh.as_bytes().to_vec(),
                sig_ml.as_bytes().to_vec(),
                sig_slh.as_bytes().to_vec(),
            ]),
        )
    }

    /// Input `i` spends exactly `lock`, under `rules` that make it a savings lock.
    fn check_savings_lock(&self, i: usize, lock: &OutputLock, rules: WitnessRules) -> Result<()> {
        let spent = self
            .spent
            .get(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        if spent.lock != *lock {
            return Err(pslt_err(format!("input {i} is not locked to this key")));
        }
        if !rules.slh_dsa {
            return Err(pslt_err(
                "P2SLH and hybrid outputs are not active for the next block on this PSLT's network \
                 (ADR 0016)",
            ));
        }
        Ok(())
    }

    fn sighash(&self, i: usize) -> Result<Hash256> {
        let cache = SighashCache::new(&self.tx, &self.spent, self.genesis).map_err(pslt_err)?;
        cache.sighash(i).map_err(pslt_err)
    }

    fn set_witness(&mut self, i: usize, witness: Witness) -> Result<()> {
        let input = self
            .tx
            .inputs
            .get_mut(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        input.witness = witness;
        Ok(())
    }

    /// Sign multisig input `i` with `key`, the policy's key number `slot` ([LOCK-3]). The
    /// witness becomes `[policy, s_1, …, s_n]`, keeping signatures already there.
    pub fn sign_multisig_input(&mut self, i: usize, key: &SecretKey, slot: usize) -> Result<()> {
        let policy = self
            .policy(i)
            .ok_or_else(|| pslt_err(format!("input {i}: no multisig policy")))?;
        if policy.keys().get(slot) != Some(&key.public_key()) {
            return Err(pslt_err(format!(
                "input {i}: key {slot} of the policy is not this key"
            )));
        }
        let cache = SighashCache::new(&self.tx, &self.spent, self.genesis).map_err(pslt_err)?;
        let msg = cache.sighash(i).map_err(pslt_err)?;
        let sig = key
            .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
            .map_err(pslt_err)?;
        let input = self
            .tx
            .inputs
            .get_mut(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        let mut items = input.witness.items().to_vec();
        if items.len() != policy.keys().len() + 1 {
            items = vec![Vec::new(); policy.keys().len() + 1];
            if let Some(first) = items.first_mut() {
                *first = policy.to_bytes();
            }
        }
        if let Some(s) = items.get_mut(slot + 1) {
            *s = sig.as_bytes().to_vec();
        }
        input.witness = Witness(items);
        Ok(())
    }

    /// Take the witnesses from `other`, an PSLT of the same transaction signed elsewhere. A
    /// multisig input's signatures are merged only where they verify ([`Self::strip_multisig`]):
    /// a blob in a cosigner's place, in either copy, never keeps out that cosigner's signature.
    pub fn combine(&mut self, other: &Self) -> Result<()> {
        if other.genesis != self.genesis
            || other.tx.txid() != self.tx.txid()
            || other.spent != self.spent
        {
            return Err(WalletError::Pslt("not the same transaction".into()));
        }
        let mut other = other.clone();
        self.strip_multisig()?;
        other.strip_multisig()?;
        let other = &other;
        // Where an input's signature slots start: after the policy (multisig), after the leaf,
        // the path and the empty preimage item (policy tree); `None` for a single signature.
        let slots_from: Vec<Option<usize>> = (0..self.spent.len())
            .map(|i| match self.spent.get(i).map(|o| o.lock.kind()) {
                Some(LockKind::P2pqms(_)) => Some(1),
                _ => self
                    .tree_input(i)
                    .or_else(|| other.tree_input(i))
                    .map(|t| t.slot_offset()),
            })
            .collect();
        for ((mine, theirs), from) in self
            .tx
            .inputs
            .iter_mut()
            .zip(&other.tx.inputs)
            .zip(slots_from)
        {
            if mine.witness.items().is_empty() {
                mine.witness = theirs.witness.clone();
            } else if let Some(from) = from
                && mine.witness.items().len() == theirs.witness.items().len()
                && mine.witness.items().get(..from) == theirs.witness.items().get(..from)
            {
                // Each cosigner's signature fills its own slot.
                let mut items = mine.witness.items().to_vec();
                for (m, t) in items.iter_mut().zip(theirs.witness.items()).skip(from) {
                    if m.is_empty() {
                        m.clone_from(t);
                    }
                }
                mine.witness = Witness(items);
            }
        }
        for (mine, theirs) in self.policies.iter_mut().zip(&other.policies) {
            if mine.is_none() {
                mine.clone_from(theirs);
            }
        }
        for (mine, theirs) in self.tree_inputs.iter_mut().zip(&other.tree_inputs) {
            if mine.is_none() {
                mine.clone_from(theirs);
            }
        }
        for (mine, theirs) in self.savings_paths.iter_mut().zip(&other.savings_paths) {
            if mine.is_none() {
                *mine = *theirs;
            }
        }
        merge_records(&mut self.unknown.global, &other.unknown.global);
        for (m, t) in self.unknown.inputs.iter_mut().zip(&other.unknown.inputs) {
            merge_records(m, t);
        }
        for (m, t) in self.unknown.outputs.iter_mut().zip(&other.unknown.outputs) {
            merge_records(m, t);
        }
        Ok(())
    }

    /// The network transaction, once every witness verifies ([LOCK-2], [SIG-2]) under the
    /// strictest rules of its network: every activation it has scheduled, whatever the height
    /// the transaction is spent at ([`strictest_rules`]). Each activation only tightens what a
    /// witness must satisfy, so a transaction that passes is valid at any height; the rules of
    /// genesis alone would skip the checks of an output kind activated later. A PSLT with a
    /// version 1 policy-tree input is finalized with [`Self::finalize_with`] (its preimage).
    pub fn finalize(&self) -> Result<Transaction> {
        self.finalize_with(self.strictest_rules(), &[])
    }

    /// [`strictest_rules`] of this PSLT's network ([`WitnessRules::BASE`] for an unknown one).
    fn strictest_rules(&self) -> WitnessRules {
        ltr_primitives::Network::ALL
            .iter()
            .map(|&n| ltr_consensus::params(n))
            .find(|p| p.genesis_hash == self.genesis)
            .map_or(WitnessRules::BASE, strictest_rules)
    }

    /// The network transaction under the witness `rules` of the block it is for (the node's next
    /// block), once every witness verifies. Each policy-tree input keeps its first `m`
    /// signatures, and a version 1 leaf's input gets its preimage from `preimages`, `(input,
    /// preimage)` pairs held by the finalizer: a preimage never travels in a PSLT ([WAL-4]).
    /// A multisig input's signatures are counted, and its first `m` kept, only among those that
    /// verify ([`Self::strip_multisig`]).
    pub fn finalize_with(
        &self,
        rules: WitnessRules,
        preimages: &[(usize, [u8; 32])],
    ) -> Result<Transaction> {
        let mut checked = self.clone();
        checked.strip_multisig()?;
        checked.finalize_checked(rules, preimages)
    }

    /// [`Self::strip_invalid_witness`] on every multisig input: what is left in each cosigner's
    /// place is a signature that verifies, or nothing.
    pub fn strip_multisig(&mut self) -> Result<()> {
        for i in 0..self.spent.len() {
            let multisig = matches!(
                self.spent.get(i).map(|o| o.lock.kind()),
                Some(LockKind::P2pqms(_))
            );
            if multisig && self.tree_input(i).is_none() {
                self.strip_invalid_witness(i)?;
            }
        }
        Ok(())
    }

    /// [`Self::finalize_with`] once the multisig inputs hold only signatures that verify.
    fn finalize_checked(
        &self,
        rules: WitnessRules,
        preimages: &[(usize, [u8; 32])],
    ) -> Result<Transaction> {
        if !self.is_complete() {
            return Err(WalletError::Pslt("not every input is signed".into()));
        }
        let mut tx = self.tx.clone();
        for (i, input) in tx.inputs.iter_mut().enumerate() {
            let Some(tree) = self.tree_input(i) else {
                continue;
            };
            let from = tree.slot_offset();
            let mut left = usize::from(tree.leaf.threshold());
            let mut items = input.witness.items().to_vec();
            for s in items.iter_mut().skip(from) {
                if !s.is_empty() {
                    if left == 0 {
                        s.clear();
                    } else {
                        left -= 1;
                    }
                }
            }
            if tree.leaf.hash_lock().is_some() {
                let preimage = preimages
                    .iter()
                    .find(|(at, _)| *at == i)
                    .map(|(_, p)| p.to_vec())
                    .ok_or_else(|| {
                        pslt_err(format!("input {i}: the hash-lock preimage is missing"))
                    })?;
                if let Some(slot) = items.get_mut(2) {
                    *slot = preimage;
                }
            }
            input.witness = Witness(items);
        }
        // A multisig witness carries exactly m signatures ([LOCK-3]): drop any beyond.
        for (i, input) in tx.inputs.iter_mut().enumerate() {
            if !matches!(
                self.spent.get(i).map(|o| o.lock.kind()),
                Some(LockKind::P2pqms(_))
            ) {
                continue;
            }
            let mut left = self.signatures_needed(i);
            let mut items = input.witness.items().to_vec();
            for s in items.iter_mut().skip(1) {
                if !s.is_empty() {
                    if left == 0 {
                        s.clear();
                    } else {
                        left -= 1;
                    }
                }
            }
            input.witness = Witness(items);
        }
        verify_tx_witnesses_with(&tx, &self.spent, self.genesis, rules).map_err(pslt_err)?;
        Ok(tx)
    }

    /// Base64 text form, for copying between machines.
    pub fn to_base64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(self.encode())
    }

    /// Parse the base64 text form.
    pub fn from_base64(s: &str) -> Result<Self> {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .map_err(|_| pslt_err("not base64"))?;
        let f: Self = decode(&bytes).map_err(pslt_err)?;
        f.check_shape()?;
        Ok(f)
    }
}

impl Encode for Pslt {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(self.genesis.as_bytes());
        self.tx.encode_to(out);
        for (spent, hint) in self.spent.iter().zip(&self.key_hints) {
            spent.encode_to(out);
            match hint {
                None => out.push(0),
                Some(path) => {
                    out.push(1);
                    for e in path.elements() {
                        out.extend_from_slice(&e.to_le_bytes());
                    }
                }
            }
        }
        for role in &self.roles {
            out.push(*role as u8);
        }
        // Version 2: records, global, then per input, then per output.
        write_records(out, &self.unknown.global);
        for (((policy, savings), tree), unknown) in self
            .policies
            .iter()
            .zip(&self.savings_paths)
            .zip(&self.tree_inputs)
            .zip(&self.unknown.inputs)
        {
            let mut records: Vec<(u64, Vec<u8>)> = Vec::new();
            if let Some(p) = policy {
                records.push((RECORD_POLICY, p.to_bytes()));
            }
            if let Some(p) = savings {
                let value: Vec<u8> = p.elements().iter().flat_map(|e| e.to_le_bytes()).collect();
                records.push((RECORD_SAVINGS_PATH, value));
            }
            if let Some(t) = tree {
                records.push((RECORD_TREE_LEAF, t.leaf.to_bytes()));
                records.push((RECORD_TREE_PATH, t.path_bytes()));
            }
            records.extend(unknown.iter().cloned());
            records.sort_by_key(|(k, _)| *k);
            write_records(out, &records);
        }
        for unknown in &self.unknown.outputs {
            write_records(out, unknown);
        }
    }
}

fn write_records(out: &mut Vec<u8>, records: &[(u64, Vec<u8>)]) {
    write_compact_size(out, records.len() as u64);
    for (kind, value) in records {
        write_compact_size(out, *kind);
        write_compact_size(out, value.len() as u64);
        out.extend_from_slice(value);
    }
}

fn read_records(r: &mut Reader<'_>) -> std::result::Result<Vec<(u64, Vec<u8>)>, DecodeError> {
    let n = r.length("PSLT records", MAX_RECORDS)?;
    let mut out = Vec::with_capacity(n);
    let mut last = None;
    for _ in 0..n {
        let kind = r.compact_size()?;
        if last.is_some_and(|l| kind <= l) {
            return Err(DecodeError::Invalid("PSLT records out of order"));
        }
        last = Some(kind);
        let len = r.length("PSLT record", 64 << 20)?;
        out.push((kind, r.take(len)?.to_vec()));
    }
    Ok(out)
}

/// Add `theirs`' records that `mine` lacks, keeping type order.
fn merge_records(mine: &mut Vec<(u64, Vec<u8>)>, theirs: &[(u64, Vec<u8>)]) {
    for (k, v) in theirs {
        if !mine.iter().any(|(m, _)| m == k) {
            mine.push((*k, v.clone()));
        }
    }
    mine.sort_by_key(|(k, _)| *k);
}

/// A signed P2PQH input's witness, for sizing.
pub fn p2pqh_witness_template() -> Witness {
    Witness(vec![
        vec![0; ltr_crypto::mldsa::PUBLIC_KEY_LEN],
        vec![0; ltr_crypto::mldsa::SIGNATURE_LEN],
    ])
}

/// A signed multisig input's witness for `policy`, for sizing: the policy, `m` signatures and
/// `n - m` empty items.
pub fn multisig_witness_template(policy: &MultisigPolicy) -> Witness {
    let m = usize::from(policy.threshold());
    let mut items = vec![policy.to_bytes()];
    for j in 0..policy.keys().len() {
        items.push(if j < m {
            vec![0; ltr_crypto::mldsa::SIGNATURE_LEN]
        } else {
            Vec::new()
        });
    }
    Witness(items)
}

impl Decode for Pslt {
    fn decode_from(r: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        if r.take(5)? != MAGIC {
            return Err(DecodeError::Invalid("PSLT magic"));
        }
        let version = r.u8()?;
        if version != 1 && version != VERSION {
            return Err(DecodeError::Invalid("PSLT version"));
        }
        let genesis = BlockHash(Hash256::from_bytes(r.array()?));
        let tx = Transaction::decode_from(r)?;
        // The same rule as `check_shape`, so every way in (binary or base64) agrees.
        if tx.inputs.is_empty() {
            return Err(DecodeError::Invalid("PSLT without inputs"));
        }
        let mut spent = Vec::with_capacity(tx.inputs.len());
        let mut key_hints = Vec::with_capacity(tx.inputs.len());
        for _ in &tx.inputs {
            spent.push(TxOut::decode_from(r)?);
            key_hints.push(match r.u8()? {
                0 => None,
                1 => {
                    let mut e = [0u32; 5];
                    for x in &mut e {
                        *x = r.u32()?;
                    }
                    Some(KeyPath::from_elements(e).ok_or(DecodeError::Invalid("PSLT key path"))?)
                }
                _ => return Err(DecodeError::Invalid("PSLT key hint")),
            });
        }
        let mut roles = Vec::with_capacity(tx.outputs.len());
        for _ in &tx.outputs {
            roles.push(match r.u8()? {
                0 => OutputRole::Payment,
                1 => OutputRole::Change,
                _ => return Err(DecodeError::Invalid("PSLT output role")),
            });
        }
        let n = tx.inputs.len();
        let mut policies = vec![None; n];
        let mut savings_paths = vec![None; n];
        let mut tree_inputs = vec![None; n];
        let mut unknown = UnknownRecords {
            global: Vec::new(),
            inputs: vec![Vec::new(); n],
            outputs: vec![Vec::new(); tx.outputs.len()],
        };
        if version >= 2 {
            unknown.global = read_records(r)?;
            for (((policy, savings), tree), rest) in policies
                .iter_mut()
                .zip(&mut savings_paths)
                .zip(&mut tree_inputs)
                .zip(&mut unknown.inputs)
            {
                let (mut leaf, mut path) = (None, None);
                for (kind, value) in read_records(r)? {
                    if kind == RECORD_POLICY {
                        *policy = Some(
                            MultisigPolicy::from_bytes(&value)
                                .map_err(|_| DecodeError::Invalid("PSLT policy"))?,
                        );
                    } else if kind == RECORD_SAVINGS_PATH {
                        *savings = Some(decode_savings_path(&value)?);
                    } else if kind == RECORD_TREE_LEAF {
                        leaf = Some(
                            PolicyLeaf::from_bytes(&value)
                                .map_err(|_| DecodeError::Invalid("PSLT policy-tree leaf"))?,
                        );
                    } else if kind == RECORD_TREE_PATH {
                        path = Some(decode_tree_path(&value)?);
                    } else {
                        rest.push((kind, value));
                    }
                }
                *tree = match (leaf, path) {
                    (Some(leaf), Some(path)) => Some(TreeInput { leaf, path }),
                    (None, None) => None,
                    _ => {
                        return Err(DecodeError::Invalid(
                            "PSLT policy-tree leaf and path records come together",
                        ));
                    }
                };
            }
            for rest in &mut unknown.outputs {
                *rest = read_records(r)?;
            }
        }
        // The same rule as `check_shape`, so every way in (binary or base64) agrees.
        check_tree_inputs(&tx, &spent, &tree_inputs)
            .map_err(|(_, why)| DecodeError::Invalid(why))?;
        Ok(Self {
            genesis,
            tx,
            spent,
            key_hints,
            roles,
            policies,
            savings_paths,
            tree_inputs,
            unknown,
        })
    }
}

/// A policy-tree path record: 0 to 8 hashes of 32 bytes ([PT-TREE]).
fn decode_tree_path(value: &[u8]) -> std::result::Result<Vec<Hash256>, DecodeError> {
    let (hashes, rest) = value.as_chunks::<32>();
    if !rest.is_empty() || value.len() > MAX_PATH_LEN {
        return Err(DecodeError::Invalid("PSLT policy-tree path"));
    }
    Ok(hashes.iter().map(|h| Hash256::from_bytes(*h)).collect())
}

/// A signed policy-tree input's witness, for sizing: the leaf, the path, a 32-byte preimage for
/// a version 1 leaf, `m` signatures and `n - m` empty items.
pub fn tree_witness_template(tree: &TreeInput) -> Witness {
    let mut items = vec![tree.leaf.to_bytes(), tree.path_bytes()];
    if tree.leaf.hash_lock().is_some() {
        items.push(vec![0; ltr_primitives::ptree::HASH_LOCK_LEN]);
    }
    let m = usize::from(tree.leaf.threshold());
    for j in 0..tree.leaf.keys().len() {
        items.push(if j < m {
            vec![0; ltr_crypto::mldsa::SIGNATURE_LEN]
        } else {
            Vec::new()
        });
    }
    Witness(items)
}

/// A savings path record: exactly 5 × u32 forming a [WAL-12] path.
fn decode_savings_path(value: &[u8]) -> std::result::Result<SavingsPath, DecodeError> {
    let mut r = Reader::new(value);
    let mut e = [0u32; 5];
    for x in &mut e {
        *x = r.u32()?;
    }
    r.finish()?;
    SavingsPath::from_elements(e).ok_or(DecodeError::Invalid("PSLT savings path"))
}

/// The witness rules of `params` once every activation it schedules has passed: what a spend
/// must satisfy to be valid at any height.
pub fn strictest_rules(params: &ltr_consensus::Params) -> WitnessRules {
    params.witness_rules(u32::MAX)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use crate::derive::{KeyChain, derive_key};
    use crate::mnemonic::Mnemonic;
    use ltr_consensus::testkit::spend;
    use ltr_primitives::{COIN, Network, OutPoint, Txid};

    fn setup() -> (Pslt, SecretKey, SecretKey) {
        let seed = Mnemonic::from_entropy(&[9; 32]).to_seed("");
        let p0 = KeyPath::new(Network::Regtest, KeyChain::Receive, 0);
        let p1 = KeyPath::new(Network::Regtest, KeyChain::Receive, 1);
        let (k0, k1) = (derive_key(&seed, &p0), derive_key(&seed, &p1));
        let spent = vec![
            TxOut {
                value: Amount::from_units(2 * COIN),
                lock: OutputLock::p2pqh(&k0.public_key()),
            },
            TxOut {
                value: Amount::from_units(COIN),
                lock: OutputLock::p2pqh(&k1.public_key()),
            },
        ];
        let ops = [OutPoint::new(Txid::ZERO, 0), OutPoint::new(Txid::ZERO, 1)];
        let tx = spend(
            &ops,
            vec![TxOut {
                value: Amount::from_units(3 * COIN - 10_000),
                lock: OutputLock::p2pqh(&k1.public_key()),
            }],
        );
        let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
        let f = Pslt::new(
            genesis,
            tx,
            spent,
            vec![Some(p0), None],
            vec![OutputRole::Payment],
        )
        .unwrap();
        (f, k0, k1)
    }

    /// Found by `fuzz/fuzz_targets/pslt.rs`: an PSLT without inputs decoded from binary but was
    /// refused in base64.
    #[test]
    fn no_inputs_is_refused_by_every_decoder() {
        use base64::Engine;
        let bytes = hex::decode("66637074ff017df0e156c6f2efe4427587637074ff01007df0e1951c56c6f2efe4427580cfc917025d000000000000005d000000").unwrap();
        assert!(decode::<Pslt>(&bytes).is_err());
        let text = base64::engine::general_purpose::STANDARD.encode(&bytes);
        assert!(Pslt::from_base64(&text).is_err());
    }

    #[test]
    fn version_1_still_reads_and_unknown_records_survive() {
        // covers: [WAL-4]
        let (f, _, _) = setup();
        let v2 = f.encode();
        // Version 1 is version 2 without the records (global, two inputs, one output: 4 empty
        // lists).
        assert_eq!(&v2[v2.len() - 4..], &[0, 0, 0, 0]);
        let mut v1 = v2[..v2.len() - 4].to_vec();
        v1[5] = 1;
        assert_eq!(decode::<Pslt>(&v1).unwrap(), f);
        let mut v3 = v2.clone();
        v3[5] = 3;
        assert!(decode::<Pslt>(&v3).is_err(), "a later version is refused");

        // Records of a later minor revision are kept, written back and combined.
        let mut g = f.clone();
        g.unknown.global = vec![(99, b"future".to_vec())];
        g.unknown.inputs[1] = vec![(7, b"x".to_vec())];
        g.unknown.outputs[0] = vec![(5, vec![1, 2, 3])];
        let again: Pslt = decode(&g.encode()).unwrap();
        assert_eq!(again, g);
        let mut h = f.clone();
        h.combine(&g).unwrap();
        assert_eq!(h.unknown, g.unknown);
        // Records out of type order are malformed.
        let mut bad = f.clone();
        bad.unknown.global = vec![(9, vec![]), (8, vec![])];
        assert!(decode::<Pslt>(&bad.encode()).is_err());
        // A policy must match the output its input spends.
        let mut wrong = f.clone();
        wrong.policies[0] = Some(
            MultisigPolicy::new(
                1,
                vec![
                    derive_key(
                        &[1; 64],
                        &KeyPath::new(Network::Regtest, KeyChain::Receive, 0),
                    )
                    .public_key(),
                ],
            )
            .unwrap(),
        );
        assert!(Pslt::from_base64(&wrong.to_base64()).is_err());
    }

    #[test]
    fn encode_sign_combine_finalize() {
        // covers: [WAL-4]
        let (f, k0, k1) = setup();
        assert_eq!(f.fee(), Some(Amount::from_units(10_000)));
        assert_eq!(Pslt::from_base64(&f.to_base64()).unwrap(), f);
        assert!(f.finalize().is_err(), "unsigned");

        // Two signers sign separate copies; combining gives a final transaction.
        let mut a = f.clone();
        a.sign_input(0, &k0).unwrap();
        assert!(a.sign_input(1, &k0).is_err(), "wrong key for input 1");
        let mut b = Pslt::from_base64(&f.to_base64()).unwrap();
        b.sign_input(1, &k1).unwrap();
        assert!(!a.is_complete());
        a.combine(&b).unwrap();
        assert!(a.is_complete());
        let tx = a.finalize().unwrap();
        assert_eq!(tx.txid(), f.tx.txid(), "signing never changes the txid");
        assert_eq!(
            Pslt::from_base64(&a.to_base64()).unwrap(),
            a,
            "signed PSLTs round-trip"
        );

        // A creator lying about a spent value only gets an invalid signature.
        let mut lie = f.clone();
        lie.spent[0].value = Amount::from_units(COIN);
        lie.sign_input(0, &k0).unwrap();
        lie.sign_input(1, &k1).unwrap();
        lie.spent[0].value = Amount::from_units(2 * COIN);
        assert!(lie.finalize().is_err());
    }

    #[test]
    fn inputs_are_sized_from_their_locks_and_bad_witnesses_are_stripped() {
        // Review finding M4: a pre-filled witness is neither sized as it is nor taken for a
        // signature until it verifies.
        let (f, k0, k1) = setup();
        let estimate = f.signed_weight();
        for junk in [
            vec![vec![0u8; 3]],
            vec![vec![1u8; 20_000], vec![2u8; 20_000]],
        ] {
            let mut g = f.clone();
            g.tx.inputs[0].witness = Witness(junk);
            assert_eq!(
                g.signed_weight(),
                estimate,
                "sized from the lock, not the witness"
            );
            assert!(
                g.is_signed(0),
                "a witness counts as present before it is checked"
            );
            assert!(g.strip_invalid_witness(0).unwrap(), "removed");
            assert!(!g.is_signed(0));
            assert!(
                !g.strip_invalid_witness(0).unwrap(),
                "nothing left to remove"
            );
        }
        // A valid signature stays.
        let mut g = f.clone();
        g.sign_input(0, &k0).unwrap();
        assert!(!g.strip_invalid_witness(0).unwrap());
        assert!(g.is_signed(0));
        // A signature over another transaction (made before an output changed) goes.
        let mut other = f.clone();
        other.tx.outputs[0].value = Amount::from_units(COIN);
        other.sign_input(1, &k1).unwrap();
        g.tx.inputs[1].witness = other.tx.inputs[1].witness.clone();
        assert!(g.strip_invalid_witness(1).unwrap());
        g.sign_input(1, &k1).unwrap();
        g.finalize().unwrap();
    }

    #[test]
    fn every_input_is_sized_from_its_lock_whatever_witness_it_carries() {
        // Review round 2 (M4): a multisig input without its policy, and a reserved-version
        // input, were sized from the witness the PSLT brought.
        let seed = Mnemonic::from_entropy(&[6; 32]).to_seed("");
        let keys: Vec<SecretKey> = (0..2)
            .map(|i| derive_key(&seed, &KeyPath::new(Network::Regtest, KeyChain::Receive, i)))
            .collect();
        let policy =
            MultisigPolicy::new(2, keys.iter().map(SecretKey::public_key).collect()).unwrap();
        let reserved = OutputLock {
            version: 0x09,
            program: vec![1; 32],
        };
        let spent = vec![
            TxOut {
                value: Amount::from_units(COIN),
                lock: OutputLock::p2pqms(&policy),
            },
            TxOut {
                value: Amount::from_units(COIN),
                lock: reserved,
            },
        ];
        let tx = spend(
            &[OutPoint::new(Txid::ZERO, 0), OutPoint::new(Txid::ZERO, 1)],
            vec![TxOut {
                value: Amount::from_units(COIN),
                lock: OutputLock::p2pqh(&keys[0].public_key()),
            }],
        );
        let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
        let f = Pslt::new(
            genesis,
            tx,
            spent,
            vec![None, None],
            vec![OutputRole::Payment],
        )
        .unwrap();
        let bare = f.signed_weight();
        let mut padded = f.clone();
        for input in &mut padded.tx.inputs {
            input.witness = Witness(vec![vec![9; 50_000]]);
        }
        assert_eq!(
            padded.signed_weight(),
            bare,
            "the witnesses brought are not counted"
        );
        assert_eq!(
            f.unsized_inputs(),
            vec![0],
            "no policy: its size is unknown"
        );
        let mut known = f.clone();
        known.policies[0] = Some(policy.clone());
        assert_eq!(known.unsized_inputs(), Vec::<usize>::new());
        assert!(known.signed_weight() > bare);
    }

    #[test]
    fn a_multisig_witness_keeps_only_signatures_that_verify() {
        let seed = Mnemonic::from_entropy(&[5; 32]).to_seed("");
        let keys: Vec<SecretKey> = (0..3)
            .map(|i| derive_key(&seed, &KeyPath::new(Network::Regtest, KeyChain::Receive, i)))
            .collect();
        let policy =
            MultisigPolicy::new(2, keys.iter().map(SecretKey::public_key).collect()).unwrap();
        let spent = vec![TxOut {
            value: Amount::from_units(COIN),
            lock: OutputLock::p2pqms(&policy),
        }];
        let tx = spend(
            &[OutPoint::new(Txid::ZERO, 0)],
            vec![TxOut {
                value: Amount::from_units(COIN - 50_000),
                lock: OutputLock::p2pqh(&keys[0].public_key()),
            }],
        );
        let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
        let mut f = Pslt::new(genesis, tx, spent, vec![None], vec![OutputRole::Payment]).unwrap();
        f.policies[0] = Some(policy.clone());
        f.sign_multisig_input(0, &keys[0], 0).unwrap();
        // A forged second "signature": two present, so it looked complete.
        let mut items = f.tx.inputs[0].witness.items().to_vec();
        items[2] = vec![7; ltr_crypto::mldsa::SIGNATURE_LEN];
        f.tx.inputs[0].witness = Witness(items);
        assert!(f.is_signed(0), "two items present");
        assert!(f.strip_invalid_witness(0).unwrap());
        assert_eq!(f.signatures(0), 1, "the real one stays");
        f.sign_multisig_input(0, &keys[2], 2).unwrap();
        f.finalize().unwrap();
        // A witness not shaped for the policy goes whole.
        f.tx.inputs[0].witness = Witness(vec![vec![1, 2, 3], vec![4]]);
        assert!(f.strip_invalid_witness(0).unwrap());
        assert_eq!(f.signatures(0), 0);
    }

    #[test]
    fn savings_inputs_records_sizes_and_signatures() {
        // covers: [WAL-4] [WAL-12]
        use crate::savings::{SavingsKind, SavingsPath, derive_savings};
        let seed = Mnemonic::from_entropy(&[7; 32]).to_seed("");
        let path = SavingsPath::new(Network::Regtest, SavingsKind::Hybrid, KeyChain::Receive, 0);
        let secret = derive_savings(&seed, &path);
        let key = secret.public(path);
        let spent = vec![TxOut {
            value: Amount::from_units(COIN),
            lock: key.lock(),
        }];
        let tx = spend(
            &[OutPoint::new(Txid::ZERO, 0)],
            vec![TxOut {
                value: Amount::from_units(COIN - 20_000),
                lock: key.lock(),
            }],
        );
        let make = |net: Network| {
            let mut f = Pslt::new(
                ltr_consensus::params(net).genesis_hash,
                tx.clone(),
                spent.clone(),
                vec![None],
                vec![OutputRole::Change],
            )
            .unwrap();
            f.savings_paths[0] = Some(path);
            f
        };
        let mut f = make(Network::Regtest);
        let active = regtest_rules();
        assert!(active.slh_dsa);
        // The record round-trips, after the policy record's type (1) and before unknown ones.
        let mut with_unknown = f.clone();
        with_unknown.unknown.inputs[0] = vec![(9, b"later".to_vec())];
        assert_eq!(
            Pslt::from_base64(&with_unknown.to_base64()).unwrap(),
            with_unknown
        );
        let bytes = f.encode();
        let elements: Vec<u8> = path
            .elements()
            .iter()
            .flat_map(|e| e.to_le_bytes())
            .collect();
        let record = [&[1u8, 2, 20][..], &elements].concat();
        assert!(
            bytes.windows(record.len()).any(|w| w == record.as_slice()),
            "input records: one record, type 2, 20 bytes"
        );
        // Signing gives exactly the size estimated before, and a final transaction.
        let estimate = f.signed_weight();
        let ml = secret.ml.as_ref().unwrap();
        assert!(
            f.sign_hybrid_input(
                0,
                &derive_key(&seed, &path.ml_path().unwrap()),
                &derive_savings(&seed, &SavingsPath { index: 1, ..path }).slh,
                active
            )
            .is_err(),
            "the wrong SLH-DSA key is refused"
        );
        assert!(
            f.sign_p2slh_input(0, &secret.slh, active).is_err(),
            "not a P2SLH input"
        );
        assert_eq!(f.signed_weight_with(active), estimate);
        f.sign_hybrid_input(0, ml, &secret.slh, active).unwrap();
        assert!(f.is_complete());
        let done = f.finalize().unwrap();
        assert_eq!(done.weight(), estimate);
        assert_eq!(done.inputs[0].witness.items().len(), 4);

        // Where this release sets no height (devnet, main), nothing is sized or signed as savings.
        let mut d = make(Network::Devnet);
        let never = strictest_rules(ltr_consensus::params(Network::Devnet));
        assert!(!never.slh_dsa);
        assert_eq!(d.signed_weight(), tx.weight());
        let err = d.sign_hybrid_input(0, ml, &secret.slh, never).unwrap_err();
        assert!(err.to_string().contains("not active"), "{err}");
        // Where a later height activates them, the block's rules decide, not the genesis hash: below
        // the height the input is still anyone-can-spend ([LOCK-5]); at it, it is sized and signed.
        let later = ltr_consensus::testkit::private_network(Network::Devnet, Some(500));
        let (before, at) = (later.witness_rules(499), later.witness_rules(500));
        assert_eq!(d.signed_weight_with(before), tx.weight());
        assert!(d.sign_hybrid_input(0, ml, &secret.slh, before).is_err());
        assert_eq!(d.signed_weight_with(at), estimate);
        d.sign_hybrid_input(0, ml, &secret.slh, at).unwrap();
        assert_eq!(d.finalize_with(at, &[]).unwrap().weight(), estimate);

        // A savings path on an input of another kind, or of the other savings kind, is refused.
        let (mut p2pqh, _, _) = setup();
        p2pqh.savings_paths[0] = Some(path);
        assert!(Pslt::from_base64(&p2pqh.to_base64()).is_err());
        let mut other_kind = make(Network::Regtest);
        other_kind.savings_paths[0] = Some(SavingsPath {
            kind: SavingsKind::P2slh,
            ..path
        });
        assert!(Pslt::from_base64(&other_kind.to_base64()).is_err());
        // A record of type 2 that is not a savings path is malformed.
        let mut bad = make(Network::Regtest);
        bad.savings_paths[0] = None;
        bad.unknown.inputs[0] = vec![(2, vec![0; 20])];
        assert!(decode::<Pslt>(&bad.encode()).is_err());
    }

    #[test]
    fn rejects_malformed() {
        // covers: [WAL-4]
        let (f, _, _) = setup();
        let bytes = f.encode();
        assert!(decode::<Pslt>(&bytes[..bytes.len() - 1]).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(decode::<Pslt>(&extra).is_err(), "trailing bytes");
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'x';
        assert!(decode::<Pslt>(&bad_magic).is_err());
        let mut bad_role = bytes.clone();
        *bad_role.last_mut().unwrap() = 2;
        assert!(decode::<Pslt>(&bad_role).is_err());
        let mut other = f.clone();
        other.genesis = ltr_consensus::params(Network::Main).genesis_hash;
        assert!(f.clone().combine(&other).is_err(), "other network");
        assert!(Pslt::new(f.genesis, f.tx.clone(), vec![], vec![], vec![]).is_err());
    }

    /// The swap tree `B(refund[T], B(claim[H], joint))` of keys 2 (claimer) and 3 (refunder),
    /// and a PSLT spending it to key 9 with the given lock time and sequence.
    struct TreeCase {
        keys: [SecretKey; 4],
        claim: TreeInput,
        refund: TreeInput,
        joint: TreeInput,
        pslt: Pslt,
    }

    const PREIMAGE: [u8; 32] = [0x42; 32];
    const T: u64 = 1_800_000_000;

    fn tree_case(lock_time: u64, sequence: u32) -> TreeCase {
        let keys: [SecretKey; 4] =
            core::array::from_fn(|i| SecretKey::from_seed(&[u8::try_from(i).unwrap() + 1; 32]));
        let pk = |i: usize| keys[i].public_key();
        let lock = ltr_crypto::sha256(&PREIMAGE);
        let claim = PolicyLeaf::new(1, vec![pk(1)], 0, 0, Some(lock)).unwrap();
        let refund = PolicyLeaf::new(1, vec![pk(2)], 0, T, None).unwrap();
        let joint = PolicyLeaf::new(2, vec![pk(1), pk(2)], 0, 0, None).unwrap();
        let inner = branch_hash(&claim.hash(), &joint.hash());
        let root = branch_hash(&refund.hash(), &inner);
        let spent = vec![TxOut {
            value: Amount::from_units(COIN),
            lock: OutputLock::policy_tree(&root),
        }];
        let mut tx = spend(
            &[OutPoint::new(Txid::ZERO, 0)],
            vec![TxOut {
                value: Amount::from_units(COIN - 10_000),
                lock: OutputLock::p2pqh(&pk(3)),
            }],
        );
        tx.lock_time = lock_time;
        tx.inputs[0].sequence = sequence;
        let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
        let pslt = Pslt::new(genesis, tx, spent, vec![None], vec![OutputRole::Payment]).unwrap();
        let (claim_hash, refund_hash, joint_hash) = (claim.hash(), refund.hash(), joint.hash());
        TreeCase {
            claim: TreeInput {
                path: vec![joint_hash, refund_hash],
                leaf: claim,
            },
            refund: TreeInput {
                path: vec![inner],
                leaf: refund,
            },
            joint: TreeInput {
                path: vec![claim_hash, refund_hash],
                leaf: joint,
            },
            keys,
            pslt,
        }
    }

    fn regtest_rules() -> WitnessRules {
        ltr_consensus::params(Network::Regtest).witness_rules(1)
    }

    #[test]
    fn finalize_checks_an_output_kind_activated_after_genesis() {
        // The public testnet once policy trees activate at a later height: the rules at
        // genesis do not check trees, the rules finalize uses do.
        let mut later = ltr_consensus::params(Network::Devnet).clone();
        later.policy_tree_activation = Some(20_160);
        assert!(!later.witness_rules(0).policy_tree);
        assert!(strictest_rules(&later).policy_tree);
        later.policy_tree_activation = None;
        assert_eq!(strictest_rules(&later), later.witness_rules(0));
        // Where trees are active (regtest), finalize checks them: an unsigned claim is refused.
        let c = tree_case(0, 0xFFFF_FFFF);
        let mut f = c.pslt.clone();
        f.set_tree_input(0, c.claim.clone()).unwrap();
        assert!(f.finalize().is_err());
        assert_eq!(f.strictest_rules(), regtest_rules());
    }

    #[test]
    fn tree_records_round_trip_and_must_rebuild_the_spent_root() {
        // covers: [WAL-4] [PT-TREE]
        let c = tree_case(0, 0xFFFF_FFFF);
        let mut f = c.pslt.clone();
        f.set_tree_input(0, c.claim.clone()).unwrap();
        assert_eq!(f.tree_input(0), Some(c.claim.clone()));
        assert_eq!(decode::<Pslt>(&f.encode()), Ok(f.clone()));
        assert_eq!(Pslt::from_base64(&f.to_base64()).unwrap(), f);
        // Another leaf's path does not give the root: refused, and the PSLT is unchanged.
        let wrong = TreeInput {
            leaf: c.claim.leaf.clone(),
            path: c.refund.path.clone(),
        };
        let mut g = c.pslt.clone();
        assert!(g.set_tree_input(0, wrong.clone()).is_err());
        assert_eq!(g.tree_inputs[0], None);
        g.tree_inputs[0] = Some(wrong);
        assert!(decode::<Pslt>(&g.encode()).is_err());
        assert!(Pslt::from_base64(&g.to_base64()).is_err());
        // A leaf without its path, or a path without its leaf (written as unknown records).
        for (kind, value) in [(3u64, c.claim.leaf.to_bytes()), (4, c.claim.path_bytes())] {
            let mut h = c.pslt.clone();
            h.unknown.inputs[0] = vec![(kind, value)];
            assert!(decode::<Pslt>(&h.encode()).is_err(), "record {kind} alone");
        }
        // A path of 33 bytes, and a malformed leaf.
        let mut h = c.pslt.clone();
        h.unknown.inputs[0] = vec![
            (3, c.claim.leaf.to_bytes()),
            (4, [c.claim.path_bytes(), vec![0]].concat()),
        ];
        assert!(decode::<Pslt>(&h.encode()).is_err());
        let mut h = c.pslt.clone();
        h.unknown.inputs[0] = vec![(3, vec![9; 40]), (4, Vec::new())];
        assert!(decode::<Pslt>(&h.encode()).is_err());
        // Records on an input that spends a P2PQH output.
        let (mut p2pqh, _, _) = setup();
        p2pqh.tree_inputs[0] = Some(c.claim.clone());
        assert!(decode::<Pslt>(&p2pqh.encode()).is_err());
        // A preimage never travels in a PSLT: in the witness of a version 1 leaf, refused.
        let mut pre = f.clone();
        let mut items = c.claim.empty_witness();
        items[2] = PREIMAGE.to_vec();
        pre.tx.inputs[0].witness = Witness(items.clone());
        assert!(decode::<Pslt>(&pre.encode()).is_err());
        assert!(Pslt::from_base64(&pre.to_base64()).is_err());
        // Without the records too: the leaf in the witness says it is version 1.
        pre.tree_inputs[0] = None;
        assert!(decode::<Pslt>(&pre.encode()).is_err());
        // An empty preimage item is how it travels.
        items[2].clear();
        pre.tx.inputs[0].witness = Witness(items);
        assert!(decode::<Pslt>(&pre.encode()).is_ok());
        assert_eq!(
            pre.tree_input(0),
            Some(c.claim),
            "known from its witness too"
        );
    }

    #[test]
    #[allow(clippy::many_single_char_names)] // c, f, e, r, a, b: one short name per case
    fn sign_and_finalize_claim_refund_and_joint() {
        // covers: [WAL-4] [PT-SIG] [PT-HASH] [PT-TIME]
        let rules = regtest_rules();
        // The claim: key 2 signs, the finalizer adds the preimage.
        let c = tree_case(0, 0xFFFF_FFFF);
        let mut f = c.pslt.clone();
        f.set_tree_input(0, c.claim.clone()).unwrap();
        let weight = f.signed_weight();
        assert!(
            f.sign_tree_input(0, &c.keys[1], WitnessRules::BASE)
                .is_err(),
            "not active"
        );
        assert!(
            f.sign_tree_input(0, &c.keys[2], rules).is_err(),
            "not in the leaf"
        );
        assert_eq!((f.signatures(0), f.signatures_needed(0)), (0, 1));
        f.sign_tree_input(0, &c.keys[1], rules).unwrap();
        assert!(f.is_complete());
        assert_eq!(
            f.tx.inputs[0].witness.items()[2],
            Vec::<u8>::new(),
            "no preimage"
        );
        let back = Pslt::from_base64(&f.to_base64()).unwrap();
        assert!(
            back.finalize_with(rules, &[]).is_err(),
            "the preimage is missing"
        );
        assert!(
            back.finalize_with(rules, &[(0, [0x43; 32])]).is_err(),
            "a wrong one"
        );
        let tx = back.finalize_with(rules, &[(0, PREIMAGE)]).unwrap();
        assert_eq!(tx.weight(), weight, "sized exactly from the records");
        assert_eq!(
            verify_tx_witnesses_with(&tx, &f.spent, f.genesis, rules),
            Ok(())
        );
        // A forged slot is stripped; then the input needs its signature again.
        let mut forged = f.clone();
        forged.tx.inputs[0].witness.0[3][100] ^= 1;
        assert!(forged.strip_invalid_witness(0).unwrap());
        assert_eq!(forged.signatures(0), 0);
        assert!(!f.clone().strip_invalid_witness(0).unwrap());

        // The refund: refused before its lock time is in the transaction ([PT-TIME]).
        let early = tree_case(T - 1, 0xFFFF_FFFE);
        let mut e = early.pslt.clone();
        e.set_tree_input(0, early.refund.clone()).unwrap();
        let err = e.sign_tree_input(0, &early.keys[2], rules).unwrap_err();
        assert!(err.to_string().contains("[PT-TIME]"), "{err}");
        let on_time = tree_case(T, 0xFFFF_FFFE);
        let mut r = on_time.pslt.clone();
        r.set_tree_input(0, on_time.refund.clone()).unwrap();
        r.sign_tree_input(0, &on_time.keys[2], rules).unwrap();
        r.finalize_with(rules, &[]).unwrap();

        // The joint leaf: each key signs its own copy; combined, finalized.
        let c = tree_case(0, 0xFFFF_FFFF);
        let mut a = c.pslt.clone();
        a.set_tree_input(0, c.joint.clone()).unwrap();
        let mut b = a.clone();
        a.sign_tree_input(0, &c.keys[1], rules).unwrap();
        b.sign_tree_input(0, &c.keys[2], rules).unwrap();
        assert!(!a.is_complete() && !b.is_complete());
        a.combine(&b).unwrap();
        assert!(a.is_complete());
        assert_eq!(a.signatures(0), 2);
        a.finalize_with(rules, &[]).unwrap();
        // A signature made for the claim leaf does not count for the joint leaf: it is stripped.
        let mut cross = b.clone();
        let mut claim_signed = c.pslt.clone();
        claim_signed.set_tree_input(0, c.claim.clone()).unwrap();
        claim_signed.sign_tree_input(0, &c.keys[1], rules).unwrap();
        cross.tx.inputs[0].witness.0[2] = claim_signed.tx.inputs[0].witness.0[3].clone();
        assert_eq!(cross.signatures(0), 2);
        assert!(cross.strip_invalid_witness(0).unwrap());
        assert_eq!(cross.signatures(0), 1);
    }

    /// The named refusal ([`PsltReview::refusal_kind`]) is the English one's, in the same order, and only
    /// the fee limits are lifted by an override (docs/SIGNER.md, section 6).
    #[test]
    fn a_refusal_has_a_name_and_only_fee_limits_are_overridable() {
        // covers: [WAL-4]
        let units = Amount::from_units;
        let review =
            |false_change: Vec<usize>, fee: Option<u64>, sent: u64, leaves: u64, weight: u64| {
                PsltReview {
                    destinations: Vec::new(),
                    false_change,
                    own_inputs: Vec::new(),
                    leaves_wallet: units(leaves),
                    sent_away: units(sent),
                    fee: fee.map(units),
                    signed_weight: weight,
                    unsized_inputs: Vec::new(),
                    verified: true,
                    own_paths: Vec::new(),
                    open_savings: Vec::new(),
                    savings_height: (None, true),
                }
            };
        // A false change label wins over everything, and no override lifts it.
        let r = review(vec![2], Some(10), 0, 10, 4_000);
        assert_eq!(r.refusal_kind(true), Some(Refusal::FalseChange(2)));
        assert_eq!(Refusal::FalseChange(2).reason(), "false_change");
        assert!(!Refusal::FalseChange(2).overridable());
        assert!(r.refusal(true).unwrap().contains("labelled change"));
        // A negative fee: neither.
        let r = review(Vec::new(), None, 0, 0, 4_000);
        assert_eq!(r.refusal_kind(true), Some(Refusal::OutputsExceedInputs));
        assert!(!Refusal::OutputsExceedInputs.overridable());
        // 1,000 units/vB signs; 1,001 is refused unless overridden (vsize 1,000).
        let r = review(Vec::new(), Some(1_000_000), 5_000_000, 6_000_000, 4_000);
        assert_eq!(r.refusal_kind(false), None);
        let r = review(Vec::new(), Some(1_001_000), 5_000_000, 6_001_000, 4_000);
        assert_eq!(r.refusal_kind(false), Some(Refusal::FeeRate(1_001)));
        assert!(Refusal::FeeRate(1_001).overridable());
        assert_eq!(r.refusal_kind(true), None);
        assert_eq!(
            r.refusal(false).unwrap(),
            "the fee rate of 1001 units/vB is above the limit of 1000; allow a high fee explicitly if this is intended"
        );
        // A fee equal to the amount sent signs; one unit more is refused unless overridden.
        let r = review(Vec::new(), Some(500), 500, 1_000, 40_000);
        assert_eq!(r.refusal_kind(false), None);
        let r = review(Vec::new(), Some(501), 500, 1_001, 40_000);
        assert_eq!(r.refusal_kind(false), Some(Refusal::FeeAboveSent));
        assert_eq!(Refusal::FeeAboveSent.reason(), "fee_above_amount_sent");
        assert!(
            r.refusal(false)
                .unwrap()
                .starts_with("the fee (0.00000501) is larger than the amount sent (0.00000500)")
        );
        // Nothing leaves the wallet: only the rate limit applies.
        let r = review(Vec::new(), Some(800), 0, 800, 40_000);
        assert_eq!(r.refusal_kind(false), None);
    }
}
