//! PSLT: unsigned and partly signed transactions ([WAL-4]).
//!
//! An PSLT carries everything a signer needs and nothing it must trust: the spent outputs are
//! committed to by every signature ([SIG-1]), so a lying creator only produces invalid signatures.

use ltr_consensus::WitnessRules;
use ltr_consensus::validation::{verify_input, verify_tx_witnesses};
use ltr_crypto::SlhSecretKey;
use ltr_crypto::mldsa::{SecretKey, Signature, TX_SIGNING_CONTEXT};
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader, write_compact_size};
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
/// Most records of one kind a PSLT may carry.
const MAX_RECORDS: usize = 1_000;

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
}

impl PsltReview {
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
        if let Some(i) = self.false_change.first() {
            return Some(format!(
                "output {i} is labelled change but does not pay this wallet; the PSLT may have \
                 been altered to send that amount elsewhere"
            ));
        }
        let Some(fee) = self.fee else {
            return Some("the outputs exceed the inputs".into());
        };
        if allow_high_fee {
            return None;
        }
        if let Some(i) = self.unsized_inputs.first() {
            return Some(format!(
                "input {i} spends a multisig output whose policy the PSLT does not carry, so its \
                 signed size and the fee rate cannot be known; allow a high fee explicitly to \
                 sign anyway"
            ));
        }
        let rate = self.fee_rate().unwrap_or(0);
        if rate > MAX_FEE_RATE {
            return Some(format!(
                "the fee rate of {rate} units/vB is above the limit of {MAX_FEE_RATE}; allow a \
                 high fee explicitly if this is intended"
            ));
        }
        let wallet_fee = fee.min(self.leaves_wallet);
        if self.sent_away > Amount::ZERO && wallet_fee > self.sent_away {
            return Some(format!(
                "the fee ({wallet_fee}) is larger than the amount sent ({}); allow a high fee \
                 explicitly if this is intended",
                self.sent_away
            ));
        }
        None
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
            unknown: UnknownRecords {
                global: Vec::new(),
                inputs: vec![Vec::new(); n],
                outputs: vec![Vec::new(); m],
            },
        };
        f.check_shape()?;
        Ok(f)
    }

    fn check_shape(&self) -> Result<()> {
        let n = self.tx.inputs.len();
        if n == 0
            || self.spent.len() != n
            || self.key_hints.len() != n
            || self.policies.len() != n
            || self.savings_paths.len() != n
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
        Ok(())
    }

    /// Whether this PSLT's network gives versions 0x03 and 0x04 their meanings ([LOCK-6],
    /// [LOCK-7]): regtest today.
    pub fn savings_active(&self) -> bool {
        WitnessRules::for_genesis(self.genesis).slh_dsa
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
    /// known; a P2SLH or hybrid input where those outputs are active ([LOCK-6], [LOCK-7]).
    pub fn signed_weight(&self) -> u64 {
        let active = self.savings_active();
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
                // A savings lock where active; anything else under a reserved version is spent
                // with an empty witness ([LOCK-5]), as are locks no witness can spend.
                LockKind::Reserved => SavingsKind::from_version(spent.lock.version)
                    .filter(|_| active)
                    .map_or_else(|| Witness(Vec::new()), witness_template),
                LockKind::DataCarrier(_) | LockKind::Malformed => Witness(Vec::new()),
            };
        }
        tx.weight()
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
        let rules = WitnessRules::for_genesis(self.genesis);
        if verify_input(&self.tx, i, &spent, &cache, rules).is_ok() {
            return Ok(false);
        }
        self.set_witness(i, Witness(Vec::new()))?;
        Ok(true)
    }

    /// Signatures input `i` carries (a single-key input: 0 or 1).
    pub fn signatures(&self, i: usize) -> usize {
        let Some(input) = self.tx.inputs.get(i) else {
            return 0;
        };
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

    /// Signatures input `i` needs: a multisig policy's threshold, otherwise 1.
    pub fn signatures_needed(&self, i: usize) -> usize {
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

    /// Sign input `i`, which spends a P2SLH output of `slh` ([LOCK-6]): witness `[pk, sig]`.
    /// Signing is hedged ([SIG-5]) and takes a fraction of a second.
    pub fn sign_p2slh_input(&mut self, i: usize, slh: &SlhSecretKey) -> Result<()> {
        let pk = slh.public_key();
        self.check_savings_lock(i, &OutputLock::p2slh(&pk))?;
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
    /// the same sighash, witness `[pk_ml, pk_slh, sig_ml, sig_slh]`.
    pub fn sign_hybrid_input(
        &mut self,
        i: usize,
        ml: &SecretKey,
        slh: &SlhSecretKey,
    ) -> Result<()> {
        let (pk_ml, pk_slh) = (ml.public_key(), slh.public_key());
        self.check_savings_lock(i, &OutputLock::p2hyb(&pk_ml, &pk_slh))?;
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

    /// Input `i` spends exactly `lock`, on a network where it means a savings lock.
    fn check_savings_lock(&self, i: usize, lock: &OutputLock) -> Result<()> {
        let spent = self
            .spent
            .get(i)
            .ok_or_else(|| pslt_err(format!("no input {i}")))?;
        if spent.lock != *lock {
            return Err(pslt_err(format!("input {i} is not locked to this key")));
        }
        if !self.savings_active() {
            return Err(pslt_err(
                "P2SLH and hybrid outputs are not active on this PSLT's network (ADR 0016)",
            ));
        }
        Ok(())
    }

    fn sighash(&self, i: usize) -> Result<ltr_crypto::Hash256> {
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

    /// Take the witnesses from `other`, an PSLT of the same transaction signed elsewhere.
    pub fn combine(&mut self, other: &Self) -> Result<()> {
        if other.genesis != self.genesis
            || other.tx.txid() != self.tx.txid()
            || other.spent != self.spent
        {
            return Err(WalletError::Pslt("not the same transaction".into()));
        }
        let multisig: Vec<bool> = self
            .spent
            .iter()
            .map(|o| matches!(o.lock.kind(), LockKind::P2pqms(_)))
            .collect();
        for ((mine, theirs), is_multisig) in self
            .tx
            .inputs
            .iter_mut()
            .zip(&other.tx.inputs)
            .zip(multisig)
        {
            if mine.witness.items().is_empty() {
                mine.witness = theirs.witness.clone();
            } else if is_multisig && mine.witness.items().len() == theirs.witness.items().len() {
                // Each cosigner's signature fills its own slot.
                let mut items = mine.witness.items().to_vec();
                for (m, t) in items.iter_mut().zip(theirs.witness.items()).skip(1) {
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

    /// The network transaction, once every witness verifies ([LOCK-2], [SIG-2]).
    pub fn finalize(&self) -> Result<Transaction> {
        if !self.is_complete() {
            return Err(WalletError::Pslt("not every input is signed".into()));
        }
        let mut tx = self.tx.clone();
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
        verify_tx_witnesses(&tx, &self.spent, self.genesis).map_err(pslt_err)?;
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
        for ((policy, savings), unknown) in self
            .policies
            .iter()
            .zip(&self.savings_paths)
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
        let genesis = BlockHash(ltr_crypto::Hash256::from_bytes(r.array()?));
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
        let mut unknown = UnknownRecords {
            global: Vec::new(),
            inputs: vec![Vec::new(); n],
            outputs: vec![Vec::new(); tx.outputs.len()],
        };
        if version >= 2 {
            unknown.global = read_records(r)?;
            for ((policy, savings), rest) in policies
                .iter_mut()
                .zip(&mut savings_paths)
                .zip(&mut unknown.inputs)
            {
                for (kind, value) in read_records(r)? {
                    if kind == RECORD_POLICY {
                        *policy = Some(
                            MultisigPolicy::from_bytes(&value)
                                .map_err(|_| DecodeError::Invalid("PSLT policy"))?,
                        );
                    } else if kind == RECORD_SAVINGS_PATH {
                        *savings = Some(decode_savings_path(&value)?);
                    } else {
                        rest.push((kind, value));
                    }
                }
            }
            for rest in &mut unknown.outputs {
                *rest = read_records(r)?;
            }
        }
        Ok(Self {
            genesis,
            tx,
            spent,
            key_hints,
            roles,
            policies,
            savings_paths,
            unknown,
        })
    }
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
        assert!(f.savings_active());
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
                &derive_savings(&seed, &SavingsPath { index: 1, ..path }).slh
            )
            .is_err(),
            "the wrong SLH-DSA key is refused"
        );
        assert!(
            f.sign_p2slh_input(0, &secret.slh).is_err(),
            "not a P2SLH input"
        );
        f.sign_hybrid_input(0, ml, &secret.slh).unwrap();
        assert!(f.is_complete());
        let done = f.finalize().unwrap();
        assert_eq!(done.weight(), estimate);
        assert_eq!(done.inputs[0].witness.items().len(), 4);

        // Where the outputs are not active (devnet, main), nothing is sized or signed as savings.
        let mut d = make(Network::Devnet);
        assert!(!d.savings_active());
        assert_eq!(d.signed_weight(), tx.weight());
        let err = d.sign_hybrid_input(0, ml, &secret.slh).unwrap_err();
        assert!(err.to_string().contains("not active"), "{err}");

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
}
