//! Consensus validation (SPEC §3–§6).
//!
//! Validation runs in three stages, in this order:
//! 1. **context-free** ([`check_transaction`], [`check_block`]): needs nothing but the data;
//! 2. **header-contextual** ([`check_header_contextual`], [`check_block_contextual`]): needs the
//!    parent (height, expected bits, median time past);
//! 3. **connect** ([`check_tx_inputs`], [`verify_tx_witnesses`], sequence locks): needs the UTXO set.

use std::collections::HashSet;

use ltr_crypto::{
    Hash256, PublicKey, SIGNATURE_LEN, Signature, SlhPublicKey, SlhSignature, TREE_SIGNING_CONTEXT,
    TX_SIGNING_CONTEXT, sha256, slh_verify, verify,
};
use ltr_primitives::lock::{
    PolicyError, VERSION_P2HYB, VERSION_P2SLH, VERSION_POLICY_TREE, p2hyb_program, p2slh_program,
};
use ltr_primitives::ptree::{
    HASH_LOCK_LEN, LeafError, PolicyLeaf, RELATIVE_TIME_FLAG, RELATIVE_VALUE_MASK, fold_path,
    leaf_hash, tree_message,
};
use ltr_primitives::transaction::{LOCKTIME_THRESHOLD, MAX_COINBASE_DATA_LEN};
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, LockKind, MultisigPolicy, SEQUENCE_FINAL, SighashCache,
    Transaction, TxOut,
};

use crate::coin::Coin;
use crate::error::ConsensusError;
use crate::params::{MAX_FUTURE_BLOCK_TIME, Params, WitnessRules};
use crate::pow::{PowError, PowHasher, U256, hash_meets_target, target_from_compact};

type Result<T = ()> = std::result::Result<T, ConsensusError>;

// ---------------------------------------------------------------------------------------------
// Stage 1: context-free
// ---------------------------------------------------------------------------------------------

/// Context-free transaction checks: [TX-3]–[TX-6], [LOCK-1], [LOCK-4], weight.
pub fn check_transaction(tx: &Transaction, max_weight: u64) -> Result {
    if tx.inputs.is_empty() {
        return Err(ConsensusError::NoInputs);
    }
    if tx.outputs.is_empty() {
        return Err(ConsensusError::NoOutputs);
    }
    let weight = tx.weight();
    if weight > max_weight {
        return Err(ConsensusError::TxTooHeavy(weight));
    }
    let mut total = Amount::ZERO;
    for out in &tx.outputs {
        if !out.value.is_valid_money() {
            return Err(ConsensusError::OutputTooLarge);
        }
        total = total
            .checked_add(out.value)
            .ok_or(ConsensusError::OutputSumTooLarge)?;
        if !total.is_valid_money() {
            return Err(ConsensusError::OutputSumTooLarge);
        }
        match out.lock.kind() {
            LockKind::DataCarrier(_) if out.value != Amount::ZERO => {
                return Err(ConsensusError::DataCarrierValue);
            }
            LockKind::Malformed => return Err(ConsensusError::MalformedLock),
            _ => {}
        }
    }
    if tx.is_coinbase() {
        let input = tx.inputs.first().ok_or(ConsensusError::NoInputs)?;
        if input.sequence != SEQUENCE_FINAL {
            return Err(ConsensusError::BadCoinbase("sequence must be 0xFFFFFFFF"));
        }
        match input.witness.items() {
            [data] if data.len() <= MAX_COINBASE_DATA_LEN => {}
            [_] => {
                return Err(ConsensusError::BadCoinbase(
                    "witness item longer than 100 bytes",
                ));
            }
            _ => {
                return Err(ConsensusError::BadCoinbase(
                    "witness must have exactly one item",
                ));
            }
        }
    } else {
        let mut seen = HashSet::with_capacity(tx.inputs.len());
        for input in &tx.inputs {
            if input.prevout.is_null() {
                return Err(ConsensusError::NullPrevout);
            }
            if !seen.insert(input.prevout) {
                return Err(ConsensusError::DuplicateInput(input.prevout));
            }
        }
    }
    Ok(())
}

/// [POW-1]: `bits` is a valid compact target no easier than the network's `pow_limit`. Returns the target. Costs
/// nothing; checked before any hash.
pub fn check_bits(
    header: &BlockHeader,
    params: &Params,
) -> std::result::Result<U256, ConsensusError> {
    let target = target_from_compact(header.bits).map_err(ConsensusError::BadBits)?;
    if target > params.pow_limit {
        return Err(ConsensusError::TargetAboveLimit);
    }
    Ok(target)
}

/// [POW-1] and [POW-3] with the program's engine ([`crate::pow::engine`]): `bits` is valid and RandomX-LTR of the
/// header under the key `seed` ([POW-2], the id of the block's ancestor at [`Params::seed_height`]) meets the target.
/// Without an engine the check fails as [`ConsensusError::PowUnavailable`] (temporary).
///
/// A header decided once under the same key is not hashed again ([`check_pow_using`]).
pub fn check_pow(header: &BlockHeader, seed: &BlockHash, params: &Params) -> Result {
    let Some(engine) = crate::pow::engine() else {
        check_bits(header, params)?;
        return Err(ConsensusError::PowUnavailable(PowError::NoEngine));
    };
    check_pow_using(header, seed, params, engine.as_ref())
}

/// [`check_pow`] with a given engine, remembering verdicts: a header that passed under `seed`
/// ([`crate::pow::already_verified`]) or that the reference path found short of its target under `seed`
/// ([`crate::pow::already_failed`]) is not hashed again. The same (header, key) pair always gives the same hash, so the
/// verdict is the one hashing would give; temporary failures ([`ConsensusError::PowUnavailable`]) are not remembered.
pub fn check_pow_using(
    header: &BlockHeader,
    seed: &BlockHash,
    params: &Params,
    engine: &dyn PowHasher,
) -> Result {
    let id = header.hash();
    if crate::pow::already_verified(&id, seed) {
        check_bits(header, params)?;
        return Ok(());
    }
    if crate::pow::already_failed(&id, seed) {
        check_bits(header, params)?;
        return Err(ConsensusError::InsufficientWork);
    }
    match check_pow_with(header, seed, params, engine) {
        Ok(()) => {
            crate::pow::note_verified(id, *seed);
            Ok(())
        }
        Err(ConsensusError::InsufficientWork) => {
            // Only the reference path's verdict gives this error.
            crate::pow::note_failed(id, *seed);
            Err(ConsensusError::InsufficientWork)
        }
        Err(e) => Err(e),
    }
}

/// [`check_pow`] with a given engine and no memo. The fast path decides a pass; a miss is hashed again by the reference
/// path ([`PowHasher::hash_reference`]), which decides, so a JIT fault cannot make the node reject a valid header.
pub fn check_pow_with(
    header: &BlockHeader,
    seed: &BlockHash,
    params: &Params,
    engine: &dyn PowHasher,
) -> Result {
    let target = check_bits(header, params)?;
    let bytes = header.to_bytes();
    let fast = engine
        .hash(seed, &bytes)
        .map_err(ConsensusError::PowUnavailable)?;
    if hash_meets_target(&fast, target) {
        return Ok(());
    }
    crate::pow::count_reference_hash();
    let reference = engine
        .hash_reference(seed, &bytes)
        .map_err(ConsensusError::PowUnavailable)?;
    if reference != fast {
        engine.report_mismatch(seed, &bytes);
    }
    if hash_meets_target(&reference, target) {
        Ok(())
    } else {
        Err(ConsensusError::InsufficientWork)
    }
}

/// Context-free block checks: [BLK-2]–[BLK-5] and [`check_transaction`] for each transaction. Proof of work is not
/// among them: it needs the block's ancestry for its key ([POW-2]), and a block's header is checked once, when it
/// joins the header tree ([`check_pow`]).
///
/// The merkle roots are checked before any rule about the transactions themselves. A failure
/// before that point ([`ConsensusError::is_mutation`]) means the data doesn't match its header,
/// so the header must not be marked invalid: a peer could otherwise get a valid block rejected
/// for good by sending it with reordered or altered transactions.
pub fn check_block(block: &Block, params: &Params) -> Result {
    check_bits(&block.header, params)?;
    if block.txs.is_empty() {
        return Err(ConsensusError::NoTransactions);
    }
    let txids: Vec<_> = block.txs.iter().map(Transaction::txid).collect();
    let leaves: Vec<_> = txids.iter().map(|t| t.0).collect();
    if ltr_crypto::merkle_root(&leaves) != Some(block.header.merkle_root) {
        return Err(ConsensusError::BadMerkleRoot);
    }
    if block.compute_witness_root() != Some(block.header.witness_root) {
        return Err(ConsensusError::BadWitnessRoot);
    }
    // From here on the transactions are exactly what the header commits to.
    if block.txs.first().is_some_and(|t| !t.is_coinbase()) {
        return Err(ConsensusError::FirstNotCoinbase);
    }
    if block.txs.iter().skip(1).any(Transaction::is_coinbase) {
        return Err(ConsensusError::ExtraCoinbase);
    }
    let weight = block.weight();
    if weight > params.max_block_weight {
        return Err(ConsensusError::BlockTooHeavy(weight));
    }
    let mut seen = HashSet::with_capacity(txids.len());
    for txid in &txids {
        if !seen.insert(*txid) {
            return Err(ConsensusError::DuplicateTx(*txid));
        }
    }
    for tx in &block.txs {
        check_transaction(tx, params.max_block_weight)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Stage 2: header-contextual
// ---------------------------------------------------------------------------------------------

/// What a header check needs to know about its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderContext {
    /// Height of the block being checked.
    pub height: u32,
    /// Required bits ([DIFF-1]).
    pub expected_bits: u32,
    /// Median time past of the parent ([BLK-7]).
    pub parent_mtp: u64,
}

/// [BLK-6], [BLK-7], [BLK-8]. A [BLK-8] failure is temporary (see [`ConsensusError::is_permanent`]).
pub fn check_header_contextual(
    header: &BlockHeader,
    ctx: &HeaderContext,
    adjusted_time: u64,
) -> Result {
    if header.bits != ctx.expected_bits {
        return Err(ConsensusError::WrongBits {
            expected: ctx.expected_bits,
            found: header.bits,
        });
    }
    if header.time <= ctx.parent_mtp {
        return Err(ConsensusError::TimeTooOld {
            time: header.time,
            mtp: ctx.parent_mtp,
        });
    }
    if header.time > adjusted_time.saturating_add(MAX_FUTURE_BLOCK_TIME) {
        return Err(ConsensusError::TimeTooNew {
            time: header.time,
            now: adjusted_time,
        });
    }
    Ok(())
}

/// Median time past ([BLK-7]): the median of the last up-to-11 `times` (oldest first), taken as
/// element `n / 2` of the sorted window.
pub fn median_time_past(times: &[u64]) -> u64 {
    let start = times.len().saturating_sub(crate::params::MTP_WINDOW);
    let mut window: Vec<u64> = times.get(start..).unwrap_or_default().to_vec();
    window.sort_unstable();
    window.get(window.len() / 2).copied().unwrap_or(0)
}

/// [TX-7] coinbase height and [TX-8] finality of every transaction ([BLK-9]).
pub fn check_block_contextual(block: &Block, ctx: &HeaderContext) -> Result {
    let height = u64::from(ctx.height);
    if let Some(coinbase) = block.txs.first()
        && coinbase.lock_time != height
    {
        return Err(ConsensusError::CoinbaseHeight {
            expected: height,
            found: coinbase.lock_time,
        });
    }
    for tx in block.txs.iter().skip(1) {
        if !is_final(tx, ctx.height, ctx.parent_mtp) {
            return Err(ConsensusError::NonFinal(tx.txid()));
        }
    }
    Ok(())
}

/// [TX-8]: is `tx` final in a block at `height` whose parent has MTP `mtp`?
pub fn is_final(tx: &Transaction, height: u32, mtp: u64) -> bool {
    if tx.lock_time == 0 {
        return true;
    }
    let cutoff = if tx.lock_time < LOCKTIME_THRESHOLD {
        u64::from(height)
    } else {
        mtp
    };
    tx.lock_time < cutoff || tx.inputs.iter().all(|i| i.sequence == SEQUENCE_FINAL)
}

// ---------------------------------------------------------------------------------------------
// Stage 3: connect (needs the coins being spent)
// ---------------------------------------------------------------------------------------------

/// BIP68: sequence bit 31 disables the relative lock.
pub const SEQUENCE_DISABLE_FLAG: u32 = 1 << 31;
/// BIP68: sequence bit 22 selects time (512-second units) rather than height.
pub const SEQUENCE_TYPE_FLAG: u32 = 1 << 22;
/// BIP68: low 16 bits hold the value.
pub const SEQUENCE_MASK: u32 = 0xFFFF;

/// The latest height and time a transaction's relative locks require ([TX-9]).
/// Satisfied when `min_height < block height` and `min_time < parent MTP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceLock {
    /// Last height at which the transaction is still locked (-1: none).
    pub min_height: i64,
    /// Last MTP at which the transaction is still locked (-1: none).
    pub min_time: i64,
}

/// Compute [TX-9] locks. `coins[i]` is the coin spent by input `i`; `mtp_at(h)` is the median time
/// past of the active-chain block at height `h`.
pub fn sequence_lock(
    tx: &Transaction,
    coins: &[Coin],
    mtp_at: impl Fn(u32) -> u64,
) -> SequenceLock {
    let mut lock = SequenceLock {
        min_height: -1,
        min_time: -1,
    };
    if tx.version < 2 {
        return lock;
    }
    for (input, coin) in tx.inputs.iter().zip(coins) {
        let seq = input.sequence;
        if seq & SEQUENCE_DISABLE_FLAG != 0 {
            continue;
        }
        let value = i64::from(seq & SEQUENCE_MASK);
        if seq & SEQUENCE_TYPE_FLAG != 0 {
            let coin_time =
                i64::try_from(mtp_at(coin.height.saturating_sub(1))).unwrap_or(i64::MAX);
            lock.min_time = lock
                .min_time
                .max(coin_time.saturating_add((value << 9) - 1));
        } else {
            lock.min_height = lock.min_height.max(i64::from(coin.height) + value - 1);
        }
    }
    lock
}

/// True when `lock` permits inclusion in a block at `height` whose parent has MTP `parent_mtp`.
pub fn sequence_lock_satisfied(lock: SequenceLock, height: u32, parent_mtp: u64) -> bool {
    let mtp = i64::try_from(parent_mtp).unwrap_or(i64::MAX);
    lock.min_height < i64::from(height) && lock.min_time < mtp
}

/// [BLK-10] maturity and [BLK-11] value checks for a non-coinbase transaction. Returns the fee.
pub fn check_tx_inputs(
    tx: &Transaction,
    coins: &[Coin],
    spend_height: u32,
    maturity: u32,
) -> Result<Amount> {
    let mut total_in = Amount::ZERO;
    for (input, coin) in tx.inputs.iter().zip(coins) {
        if coin.is_coinbase && spend_height.saturating_sub(coin.height) < maturity {
            return Err(ConsensusError::ImmatureCoinbase(input.prevout));
        }
        total_in = total_in
            .checked_add(coin.output.value)
            .ok_or(ConsensusError::InputOverflow)?;
        if !coin.output.value.is_valid_money() || !total_in.is_valid_money() {
            return Err(ConsensusError::InputOverflow);
        }
    }
    let total_out = Amount::checked_sum(tx.outputs.iter().map(|o| o.value))
        .ok_or(ConsensusError::OutputSumTooLarge)?;
    total_in
        .checked_sub(total_out)
        .ok_or_else(|| ConsensusError::InsufficientInputs(tx.txid()))
}

/// Verify the witness of input `index` against the output it spends ([LOCK-1]–[LOCK-7],
/// [SIG-1]–[SIG-5]) under `rules` (whether [LOCK-6] and [LOCK-7] are active).
pub fn verify_input(
    tx: &Transaction,
    index: usize,
    spent: &TxOut,
    cache: &SighashCache,
    rules: WitnessRules,
) -> Result {
    let input = tx
        .inputs
        .get(index)
        .ok_or(ConsensusError::MissingInput(ltr_primitives::OutPoint::NULL))?;
    let items = input.witness.items();
    let message = || {
        cache
            .sighash(index)
            .map_err(|_| ConsensusError::BadP2pqhWitness {
                input: index,
                reason: "sighash",
            })
    };
    match spent.lock.kind() {
        LockKind::DataCarrier(_) | LockKind::Malformed => {
            Err(ConsensusError::SpendUnspendable { input: index })
        }
        LockKind::Reserved => match spent.lock.version {
            VERSION_P2SLH if rules.slh_dsa => {
                verify_p2slh(index, &spent.lock.program, items, &message()?)
            }
            VERSION_P2HYB if rules.slh_dsa => {
                verify_p2hyb(index, &spent.lock.program, items, &message()?)
            }
            // [PT-TREE]: only a 32-byte program is a tree; other lengths stay [LOCK-5].
            VERSION_POLICY_TREE if rules.policy_tree => {
                match <&[u8; 32]>::try_from(spent.lock.program.as_slice()) {
                    Ok(program) => verify_policy_tree(tx, index, program, items, message),
                    Err(_) => Ok(()),
                }
            }
            _ => Ok(()), // [LOCK-5]: anyone-can-spend by consensus
        },
        LockKind::P2pqh(program) => {
            let bad = |reason| ConsensusError::BadP2pqhWitness {
                input: index,
                reason,
            };
            let [pk_bytes, sig_bytes] = items else {
                return Err(bad("witness must be [public key, signature]"));
            };
            let pk = PublicKey::from_slice(pk_bytes)
                .map_err(|_| bad("public key must be 1,952 bytes"))?;
            let sig = Signature::from_slice(sig_bytes)
                .map_err(|_| bad("signature must be 3,309 bytes"))?;
            if ltr_primitives::lock::p2pqh_program(&pk).as_bytes() != program {
                return Err(bad("public key does not match the output"));
            }
            if verify(&pk, message()?.as_bytes(), TX_SIGNING_CONTEXT, &sig) {
                Ok(())
            } else {
                Err(ConsensusError::BadSignature { input: index })
            }
        }
        LockKind::P2pqms(program) => {
            let bad = |reason| ConsensusError::BadMultisigWitness {
                input: index,
                reason,
            };
            let [policy_bytes, sigs @ ..] = items else {
                return Err(bad("witness must start with the policy"));
            };
            // [LOCK-3]: the keys must be distinct, on every network and at every height.
            let policy = MultisigPolicy::from_bytes(policy_bytes).map_err(|e| {
                bad(match e {
                    PolicyError::Shape => "malformed policy",
                    PolicyError::DuplicateKey => "policy lists the same key twice",
                })
            })?;
            if policy.program().as_bytes() != program {
                return Err(bad("policy does not match the output"));
            }
            if sigs.len() != policy.keys().len() {
                return Err(bad("need one signature slot per key"));
            }
            let present = sigs.iter().filter(|s| !s.is_empty()).count();
            if present != usize::from(policy.threshold()) {
                return Err(bad("exactly m signatures are required"));
            }
            let msg = message()?;
            for (slot, key) in sigs.iter().zip(policy.keys()) {
                if slot.is_empty() {
                    continue;
                }
                let sig = Signature::from_slice(slot)
                    .map_err(|_| bad("signature must be 3,309 bytes"))?;
                if !verify(key, msg.as_bytes(), TX_SIGNING_CONTEXT, &sig) {
                    return Err(ConsensusError::BadSignature { input: index });
                }
            }
            Ok(())
        }
    }
}

/// [LOCK-6]: a P2SLH spend. The program may have any length up to 80 bytes ([LOCK-4] does not
/// cover version 0x03, at any height); only a 32-byte one can equal the key's hash.
fn verify_p2slh(index: usize, program: &[u8], items: &[Vec<u8>], message: &Hash256) -> Result {
    let bad = |reason| ConsensusError::BadP2slhWitness {
        input: index,
        reason,
    };
    let [pk_bytes, sig_bytes] = items else {
        return Err(bad("witness must be [public key, signature]"));
    };
    let pk = SlhPublicKey::from_slice(pk_bytes).map_err(|_| bad("public key must be 32 bytes"))?;
    let sig =
        SlhSignature::from_slice(sig_bytes).map_err(|_| bad("signature must be 7,856 bytes"))?;
    if p2slh_program(&pk).as_bytes() != program {
        return Err(bad("public key does not match the output"));
    }
    if slh_verify(&pk, message.as_bytes(), TX_SIGNING_CONTEXT, &sig) {
        Ok(())
    } else {
        Err(ConsensusError::BadSlhSignature { input: index })
    }
}

/// [LOCK-7]: a hybrid spend. Both signatures, over the same message and context.
fn verify_p2hyb(index: usize, program: &[u8], items: &[Vec<u8>], message: &Hash256) -> Result {
    let bad = |reason| ConsensusError::BadHybridWitness {
        input: index,
        reason,
    };
    let [ml_pk, slh_pk, ml_sig, slh_sig] = items else {
        return Err(bad(
            "witness must be [ML-DSA key, SLH-DSA key, ML-DSA signature, SLH-DSA signature]",
        ));
    };
    let ml_pk =
        PublicKey::from_slice(ml_pk).map_err(|_| bad("ML-DSA public key must be 1,952 bytes"))?;
    let slh_pk =
        SlhPublicKey::from_slice(slh_pk).map_err(|_| bad("SLH-DSA public key must be 32 bytes"))?;
    let ml_sig =
        Signature::from_slice(ml_sig).map_err(|_| bad("ML-DSA signature must be 3,309 bytes"))?;
    let slh_sig = SlhSignature::from_slice(slh_sig)
        .map_err(|_| bad("SLH-DSA signature must be 7,856 bytes"))?;
    if p2hyb_program(&ml_pk, &slh_pk).as_bytes() != program {
        return Err(bad("public keys do not match the output"));
    }
    // The cheaper check first; both must pass.
    if !verify(&ml_pk, message.as_bytes(), TX_SIGNING_CONTEXT, &ml_sig) {
        return Err(ConsensusError::BadSignature { input: index });
    }
    if !slh_verify(&slh_pk, message.as_bytes(), TX_SIGNING_CONTEXT, &slh_sig) {
        return Err(ConsensusError::BadSlhSignature { input: index });
    }
    Ok(())
}

/// [PT-TREE]–[PT-SIG]: a policy-tree spend of the output whose root is `program`, checked in the
/// SPEC's order (decode, fold, time, hash, slots, signatures); the first check that fails names
/// the rule. `sighash` is computed only once every cheaper check has passed.
fn verify_policy_tree(
    tx: &Transaction,
    index: usize,
    program: &[u8; 32],
    items: &[Vec<u8>],
    sighash: impl Fn() -> Result<Hash256>,
) -> Result {
    let bad_leaf = |reason| ConsensusError::BadTreeLeaf {
        input: index,
        reason,
    };
    let bad_path = |reason| ConsensusError::BadTreePath {
        input: index,
        reason,
    };
    let bad_hash = |reason| ConsensusError::BadHashLock {
        input: index,
        reason,
    };
    // (1) The leaf ([PT-LEAF]).
    let leaf_bytes = items
        .first()
        .ok_or_else(|| bad_leaf("the witness has no leaf"))?;
    let leaf = PolicyLeaf::from_bytes(leaf_bytes).map_err(|e| bad_leaf(leaf_error(e)))?;
    // (2) The path, from the leaf to the program ([PT-TREE]).
    let path = items
        .get(1)
        .ok_or_else(|| bad_path("the witness has no path"))?;
    let lh = leaf_hash(leaf_bytes);
    let root =
        fold_path(lh, path).ok_or_else(|| bad_path("the path is not 0 to 8 hashes of 32 bytes"))?;
    if root.as_bytes() != program {
        return Err(bad_path("the leaf and path do not give the output's root"));
    }
    // (3) The locks ([PT-TIME]).
    check_tree_locks(tx, index, &leaf).map_err(|reason| ConsensusError::TreeLockNotMet {
        input: index,
        reason,
    })?;
    // (4) The preimage of a version 1 leaf ([PT-HASH]); the signature slots follow it.
    let slots = if let Some(lock) = leaf.hash_lock() {
        let preimage = items
            .get(2)
            .ok_or_else(|| bad_hash("the witness has no preimage"))?;
        if preimage.len() != HASH_LOCK_LEN {
            return Err(bad_hash("the preimage must be 32 bytes"));
        }
        if sha256(preimage) != lock {
            return Err(bad_hash(
                "the preimage does not hash to the leaf's hash lock",
            ));
        }
        items.get(3..)
    } else {
        items.get(2..)
    }
    .unwrap_or_default();
    // (5) The slots ([PT-LEAF]).
    if slots.len() != leaf.keys().len() {
        return Err(bad_leaf("need one signature slot per key of the leaf"));
    }
    if slots
        .iter()
        .any(|s| !s.is_empty() && s.len() != SIGNATURE_LEN)
    {
        return Err(bad_leaf("a signature must be 3,309 bytes"));
    }
    if slots.iter().filter(|s| !s.is_empty()).count() != usize::from(leaf.threshold()) {
        return Err(bad_leaf("exactly m signatures are required"));
    }
    // (6) The signatures, over the sighash and the leaf hash ([PT-SIG]).
    let msg = tree_message(&sighash()?, &lh);
    for (slot, key) in slots.iter().zip(leaf.keys()) {
        if slot.is_empty() {
            continue;
        }
        let sig =
            Signature::from_slice(slot).map_err(|_| bad_leaf("a signature must be 3,309 bytes"))?;
        if !verify(key, msg.as_bytes(), TREE_SIGNING_CONTEXT, &sig) {
            return Err(ConsensusError::BadTreeSignature { input: index });
        }
    }
    Ok(())
}

/// The [PT-LEAF] reason for a leaf that does not decode.
const fn leaf_error(e: LeafError) -> &'static str {
    match e {
        LeafError::Version(_) => "the leaf version is not 0 or 1",
        LeafError::Threshold => "the leaf does not have 1 ≤ m ≤ n ≤ 16",
        LeafError::Length => "the leaf is not exactly as long as its version and keys say",
        LeafError::KeyType(_) => "a key type of the leaf is not 0x01 (ML-DSA-65)",
        LeafError::DuplicateKey => "the leaf lists the same key twice",
        LeafError::Relative(_) => "the leaf's relative lock is malformed",
    }
}

/// [PT-TIME]: whether input `index` of `tx` meets `leaf`'s locks, and why not. Zero means no
/// lock. [TX-8] and [TX-9] then enforce the waits themselves; this only makes sure the
/// transaction asks for them. Every input is checked against the one `lock_time`, so the largest
/// absolute lock wins and absolutes of different kinds can never be met together.
pub fn check_tree_locks(
    tx: &Transaction,
    index: usize,
    leaf: &PolicyLeaf,
) -> std::result::Result<(), &'static str> {
    let sequence = tx
        .inputs
        .get(index)
        .map(|i| i.sequence)
        .ok_or("no such input")?;
    let relative = leaf.relative();
    if relative != 0 {
        if tx.version < 2 {
            return Err("a relative lock needs transaction version 2 or more");
        }
        if sequence & SEQUENCE_DISABLE_FLAG != 0 {
            return Err("a relative lock needs the input's sequence bit 31 clear");
        }
        if sequence & SEQUENCE_TYPE_FLAG != relative & RELATIVE_TIME_FLAG {
            return Err("the sequence's relative lock is not of the leaf's kind (bit 22)");
        }
        if sequence & SEQUENCE_MASK < relative & RELATIVE_VALUE_MASK {
            return Err("the sequence's relative lock is shorter than the leaf's");
        }
    }
    let absolute = leaf.absolute();
    if absolute != 0 {
        let lt = tx.lock_time;
        if (lt < LOCKTIME_THRESHOLD) != (absolute < LOCKTIME_THRESHOLD) {
            return Err(
                "lock_time is not of the kind (height or time) of the leaf's absolute lock",
            );
        }
        if lt < absolute {
            return Err("lock_time is below the leaf's absolute lock");
        }
        if sequence == SEQUENCE_FINAL {
            return Err("an absolute lock needs the input's sequence below 0xFFFFFFFF");
        }
    }
    Ok(())
}

/// Verify every input of a non-coinbase transaction under the rules of the network whose genesis
/// hash is `genesis` **at height 0** ([`WitnessRules::for_genesis`]). Block connection and the
/// mempool use [`verify_tx_witnesses_with`] and the rules of the block's height.
pub fn verify_tx_witnesses(tx: &Transaction, spent: &[TxOut], genesis: BlockHash) -> Result {
    verify_tx_witnesses_with(tx, spent, genesis, WitnessRules::for_genesis(genesis))
}

/// Verify every input of a non-coinbase transaction under explicit `rules`.
pub fn verify_tx_witnesses_with(
    tx: &Transaction,
    spent: &[TxOut],
    genesis: BlockHash,
    rules: WitnessRules,
) -> Result {
    let cache =
        SighashCache::new(tx, spent, genesis).map_err(|_| ConsensusError::BadP2pqhWitness {
            input: 0,
            reason: "spent outputs do not match inputs",
        })?;
    for (index, out) in spent.iter().enumerate() {
        verify_input(tx, index, out, &cache, rules)?;
    }
    Ok(())
}
