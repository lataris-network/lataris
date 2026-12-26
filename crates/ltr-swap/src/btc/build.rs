//! The swap's Bitcoin transactions: funding an HTLC from the deposit address, the claim with the
//! preimage, the refund after `T` (pre-signed as a fee ladder), and a CPFP child.

use ltr_crypto::hash::sha256;

use crate::btc::fees::FeeRate;
use crate::btc::script::{
    HtlcParams, MEMO_LEN, htlc, op_return, p2wpkh, p2wpkh_script_code, p2wsh,
};
use crate::btc::sighash::bip143_all;
use crate::btc::sign::sign_low_s;
use crate::btc::tx::{OutPoint, Tx, TxIn, TxOut, Witness};
use crate::error::{Result, SwapError};
use crate::keys::BtcKey;

/// `nSequence` of every input this crate signs: final for nothing, replaceable (BIP125), and
/// never 0xFFFFFFFF so `nLockTime` is enforced.
pub const SEQ_RBF: u32 = 0xFFFF_FFFD;
/// Transaction version (2: BIP68 semantics, as Bitcoin Core builds).
pub const TX_VERSION: u32 = 2;
/// Dust limit of a P2WPKH output at 3 sat/vB (Bitcoin Core's `GetDustThreshold`).
pub const DUST_P2WPKH: u64 = 294;
/// Dust limit of a P2WSH output.
pub const DUST_P2WSH: u64 = 330;

/// A UTXO of a deposit address (P2WPKH of the deposit key).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DepositUtxo {
    /// The output.
    pub outpoint: OutPoint,
    /// Its value.
    pub value: u64,
}

/// An HTLC output to spend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtlcSpend {
    /// The P2WSH output.
    pub outpoint: OutPoint,
    /// Its value.
    pub value: u64,
    /// What its witness script commits to.
    pub params: HtlcParams,
}

/// A placeholder signature of the longest DER length, for sizing.
const MAX_SIG: [u8; 73] = [0; 73];

fn input(prevout: OutPoint) -> TxIn {
    TxIn {
        prevout,
        script_sig: Vec::new(),
        sequence: SEQ_RBF,
        witness: Witness::default(),
    }
}

/// The dust limit of an output paying `script_pubkey` (P2WSH and longer: 330; P2WPKH: 294).
fn dust(script_pubkey: &[u8]) -> u64 {
    if script_pubkey.len() <= 22 {
        DUST_P2WPKH
    } else {
        DUST_P2WSH
    }
}

/// The funding transaction: every `utxo` of the deposit address of `key`, paying `amount` to the
/// HTLC of `params`, the memo in an `OP_RETURN`, change (above dust) to `change_script`, at
/// `rate`.
pub fn funding(
    utxos: &[DepositUtxo],
    key: &BtcKey,
    params: &HtlcParams,
    amount: u64,
    memo: &[u8; MEMO_LEN],
    change_script: &[u8],
    rate: FeeRate,
) -> Result<Tx> {
    if utxos.is_empty() {
        return Err(SwapError::Range("no deposit to spend".into()));
    }
    let total = utxos
        .iter()
        .try_fold(0u64, |s, u| s.checked_add(u.value))
        .ok_or_else(|| SwapError::overflow("deposits"))?;
    let mut tx = Tx {
        version: TX_VERSION,
        inputs: utxos.iter().map(|u| input(u.outpoint)).collect(),
        outputs: vec![
            TxOut {
                value: amount,
                script_pubkey: p2wsh(&htlc(params)),
            },
            TxOut {
                value: 0,
                script_pubkey: op_return(memo),
            },
            TxOut {
                value: 0,
                script_pubkey: change_script.to_vec(),
            },
        ],
        lock_time: 0,
    };
    for i in &mut tx.inputs {
        i.witness = vec![MAX_SIG.to_vec(), key.public().to_vec()].into();
    }
    let fee_with_change = rate
        .fee_for(tx.vsize())
        .ok_or_else(|| SwapError::overflow("fee"))?;
    let change = total
        .checked_sub(amount)
        .and_then(|r| r.checked_sub(fee_with_change));
    match change {
        Some(c) if c >= dust(change_script) => {
            if let Some(o) = tx.outputs.get_mut(2) {
                o.value = c;
            }
        }
        _ => {
            tx.outputs.truncate(2);
            let fee = rate
                .fee_for(tx.vsize())
                .ok_or_else(|| SwapError::overflow("fee"))?;
            let need = amount
                .checked_add(fee)
                .ok_or_else(|| SwapError::overflow("amount"))?;
            if total < need {
                return Err(SwapError::Range(format!(
                    "deposits of {total} sats do not cover {amount} and the fee"
                )));
            }
        }
    }
    let code = p2wpkh_script_code(key.public());
    for (index, u) in utxos.iter().enumerate() {
        let digest = bip143_all(&tx, index, &code, u.value)?;
        if let Some(i) = tx.inputs.get_mut(index) {
            i.witness = vec![sign_low_s(key.secret(), &digest), key.public().to_vec()].into();
        }
    }
    Ok(tx)
}

fn htlc_spend(htlc_in: &HtlcSpend, dest_script: &[u8], fee: u64, lock_time: u32) -> Result<Tx> {
    let out = htlc_in
        .value
        .checked_sub(fee)
        .filter(|v| *v >= dust(dest_script))
        .ok_or_else(|| SwapError::Range("the output would be dust".into()))?;
    Ok(Tx {
        version: TX_VERSION,
        inputs: vec![input(htlc_in.outpoint)],
        outputs: vec![TxOut {
            value: out,
            script_pubkey: dest_script.to_vec(),
        }],
        lock_time,
    })
}

/// The claim: spends `htlc` with `preimage` and `key` (the claim key), paying `value − fee` to
/// `dest_script`.
pub fn claim(
    htlc_in: &HtlcSpend,
    key: &BtcKey,
    preimage: &[u8; 32],
    dest_script: &[u8],
    fee: u64,
) -> Result<Tx> {
    if sha256(preimage).to_bytes() != htlc_in.params.hash_lock {
        return Err(SwapError::Refused(
            "not the preimage of the hash lock".into(),
        ));
    }
    if key.public() != &htlc_in.params.claim_pk {
        return Err(SwapError::Refused("not the claim key".into()));
    }
    let script = htlc(&htlc_in.params);
    let mut tx = htlc_spend(htlc_in, dest_script, fee, 0)?;
    let digest = bip143_all(&tx, 0, &script, htlc_in.value)?;
    if let Some(i) = tx.inputs.get_mut(0) {
        i.witness = vec![
            sign_low_s(key.secret(), &digest),
            preimage.to_vec(),
            vec![1],
            script,
        ]
        .into();
    }
    Ok(tx)
}

/// The refund: spends `htlc` with `key` (the refund key) and `nLockTime = T`, paying
/// `value − fee` to `dest_script`.
pub fn refund(htlc_in: &HtlcSpend, key: &BtcKey, dest_script: &[u8], fee: u64) -> Result<Tx> {
    if key.public() != &htlc_in.params.refund_pk {
        return Err(SwapError::Refused("not the refund key".into()));
    }
    let script = htlc(&htlc_in.params);
    let mut tx = htlc_spend(htlc_in, dest_script, fee, htlc_in.params.lock_time)?;
    let digest = bip143_all(&tx, 0, &script, htlc_in.value)?;
    if let Some(i) = tx.inputs.get_mut(0) {
        i.witness = vec![sign_low_s(key.secret(), &digest), Vec::new(), script].into();
    }
    Ok(tx)
}

fn sized(htlc_in: &HtlcSpend, dest_script: &[u8], witness: Vec<Vec<u8>>) -> u64 {
    let mut tx = Tx {
        version: TX_VERSION,
        inputs: vec![input(htlc_in.outpoint)],
        outputs: vec![TxOut {
            value: htlc_in.value,
            script_pubkey: dest_script.to_vec(),
        }],
        lock_time: htlc_in.params.lock_time,
    };
    if let Some(i) = tx.inputs.get_mut(0) {
        i.witness = witness.into();
    }
    tx.vsize()
}

/// The virtual size of a claim of `htlc` paying to `dest_script` (signature at its longest).
pub fn claim_vsize(htlc_in: &HtlcSpend, dest_script: &[u8]) -> u64 {
    sized(
        htlc_in,
        dest_script,
        vec![
            MAX_SIG.to_vec(),
            vec![0; 32],
            vec![1],
            htlc(&htlc_in.params),
        ],
    )
}

/// The virtual size of a refund of `htlc` paying to `dest_script`.
pub fn refund_vsize(htlc_in: &HtlcSpend, dest_script: &[u8]) -> u64 {
    sized(
        htlc_in,
        dest_script,
        vec![MAX_SIG.to_vec(), Vec::new(), htlc(&htlc_in.params)],
    )
}

/// A transaction moving every `utxo` (a P2WPKH of `key`) to `dest_script` at `rate`: what it pays
/// and its fee. Refused when what is left after the fee is dust.
pub fn sweep(
    utxos: &[DepositUtxo],
    key: &BtcKey,
    dest_script: &[u8],
    rate: FeeRate,
) -> Result<(Tx, u64)> {
    if utxos.is_empty() {
        return Err(SwapError::Range("nothing to move".into()));
    }
    let total = utxos
        .iter()
        .try_fold(0u64, |s, u| s.checked_add(u.value))
        .ok_or_else(|| SwapError::overflow("deposits"))?;
    let mut tx = Tx {
        version: TX_VERSION,
        inputs: utxos.iter().map(|u| input(u.outpoint)).collect(),
        outputs: vec![TxOut {
            value: 0,
            script_pubkey: dest_script.to_vec(),
        }],
        lock_time: 0,
    };
    for i in &mut tx.inputs {
        i.witness = vec![MAX_SIG.to_vec(), key.public().to_vec()].into();
    }
    let fee = rate
        .fee_for(tx.vsize())
        .ok_or_else(|| SwapError::overflow("fee"))?;
    let value = total
        .checked_sub(fee)
        .filter(|v| *v >= dust(dest_script))
        .ok_or_else(|| {
            SwapError::Range(format!(
                "{total} sats less a fee of {fee} would be dust: nothing worth moving"
            ))
        })?;
    if let Some(o) = tx.outputs.get_mut(0) {
        o.value = value;
    }
    let code = p2wpkh_script_code(key.public());
    for (index, u) in utxos.iter().enumerate() {
        let digest = bip143_all(&tx, index, &code, u.value)?;
        if let Some(i) = tx.inputs.get_mut(index) {
            i.witness = vec![sign_low_s(key.secret(), &digest), key.public().to_vec()].into();
        }
    }
    Ok((tx, fee))
}

/// A child spending output `vout` of `parent` (a P2WPKH of `key`) to `dest_script` with `fee`:
/// child pays for parent when the parent is stuck.
pub fn cpfp(parent: &Tx, vout: u32, key: &BtcKey, dest_script: &[u8], fee: u64) -> Result<Tx> {
    let out = parent
        .outputs
        .get(usize::try_from(vout).map_err(|_| SwapError::overflow("vout"))?)
        .ok_or_else(|| SwapError::Range("no such output".into()))?;
    if out.script_pubkey != p2wpkh(key.public()) {
        return Err(SwapError::Refused("the output is not this key's".into()));
    }
    let value = out
        .value
        .checked_sub(fee)
        .filter(|v| *v >= dust(dest_script))
        .ok_or_else(|| SwapError::Range("the child would be dust".into()))?;
    let mut tx = Tx {
        version: TX_VERSION,
        inputs: vec![input(OutPoint {
            txid: parent.txid(),
            vout,
        })],
        outputs: vec![TxOut {
            value,
            script_pubkey: dest_script.to_vec(),
        }],
        lock_time: 0,
    };
    let digest = bip143_all(&tx, 0, &p2wpkh_script_code(key.public()), out.value)?;
    if let Some(i) = tx.inputs.get_mut(0) {
        i.witness = vec![sign_low_s(key.secret(), &digest), key.public().to_vec()].into();
    }
    Ok(tx)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::btc::script::{htlc, op_return, p2wpkh, p2wpkh_script_code, p2wsh};
    use crate::btc::sighash::bip143_all;
    use crate::btc::sign::verify;
    use crate::tags::hash_lock_of;

    fn key(b: u8) -> BtcKey {
        BtcKey::new(k256::SecretKey::from_slice(&[b; 32]).unwrap())
    }

    fn params(x: &[u8; 32]) -> HtlcParams {
        HtlcParams {
            hash_lock: hash_lock_of(x),
            claim_pk: *key(1).public(),
            refund_pk: *key(2).public(),
            lock_time: 1_800_000_000,
        }
    }

    fn spend(x: &[u8; 32]) -> HtlcSpend {
        HtlcSpend {
            outpoint: OutPoint {
                txid: [5; 32],
                vout: 0,
            },
            value: 100_000,
            params: params(x),
        }
    }

    #[test]
    fn claim_witness_shape() {
        let x = [9u8; 32];
        let s = spend(&x);
        let dest = p2wpkh(key(3).public());
        let tx = claim(&s, &key(1), &x, &dest, 500).unwrap();
        assert_eq!(tx.inputs.len(), 1);
        assert_eq!(tx.outputs[0].value, 99_500);
        assert_eq!(tx.outputs[0].script_pubkey, dest);
        let w = &tx.inputs[0].witness;
        assert_eq!(w.len(), 4);
        let w: Vec<&[u8]> = w.iter().collect();
        assert_eq!(w[1], x);
        assert_eq!(w[2], [0x01]);
        assert_eq!(w[3], htlc(&s.params));
        let digest = bip143_all(&tx, 0, w[3], s.value).unwrap();
        assert!(verify(key(1).public(), &digest, w[0]));
        assert!(tx.vsize() <= claim_vsize(&s, &dest));
        assert!(
            claim(&s, &key(1), &[8; 32], &dest, 500).is_err(),
            "wrong preimage"
        );
        assert!(
            claim(&s, &key(2), &x, &dest, 500).is_err(),
            "not the claim key"
        );
        assert!(
            claim(&s, &key(1), &x, &dest, 99_900).is_err(),
            "output below dust"
        );
    }

    #[test]
    fn refund_sets_locktime_and_rbf_sequence() {
        let s = spend(&[9; 32]);
        let dest = p2wpkh(key(2).public());
        let tx = refund(&s, &key(2), &dest, 300).unwrap();
        assert_eq!(tx.lock_time, 1_800_000_000);
        assert_eq!(tx.inputs[0].sequence, SEQ_RBF);
        assert_eq!(tx.version, TX_VERSION);
        let w = &tx.inputs[0].witness;
        assert_eq!(w.len(), 3);
        let w: Vec<&[u8]> = w.iter().collect();
        assert_eq!(w[1].len(), 0);
        let digest = bip143_all(&tx, 0, w[2], s.value).unwrap();
        assert!(verify(key(2).public(), &digest, w[0]));
        assert!(tx.vsize() <= refund_vsize(&s, &dest));
        assert!(
            refund(&s, &key(1), &dest, 300).is_err(),
            "not the refund key"
        );
    }

    #[test]
    fn funding_spends_only_given_deposit_utxos() {
        let k = key(4);
        let utxos = [
            DepositUtxo {
                outpoint: OutPoint {
                    txid: [1; 32],
                    vout: 3,
                },
                value: 60_000,
            },
            DepositUtxo {
                outpoint: OutPoint {
                    txid: [2; 32],
                    vout: 0,
                },
                value: 70_000,
            },
        ];
        let p = params(&[9; 32]);
        let memo = [0x01; MEMO_LEN];
        let change = p2wpkh(k.public());
        let tx = funding(&utxos, &k, &p, 100_000, &memo, &change, FeeRate(2_000)).unwrap();
        let spent: Vec<_> = tx.inputs.iter().map(|i| i.prevout).collect();
        assert_eq!(spent, vec![utxos[0].outpoint, utxos[1].outpoint]);
        assert_eq!(tx.outputs[0].script_pubkey, p2wsh(&htlc(&p)));
        assert_eq!(tx.outputs[0].value, 100_000);
        assert_eq!(tx.outputs[1].script_pubkey, op_return(&memo));
        assert_eq!(tx.outputs[1].value, 0);
        assert_eq!(tx.outputs[2].script_pubkey, change);
        let fee = 130_000 - 100_000 - tx.outputs[2].value;
        assert!(
            fee >= tx.vsize() * 2 && fee <= tx.vsize() * 2 + 4,
            "fee {fee}"
        );
        for (i, u) in utxos.iter().enumerate() {
            let d = bip143_all(&tx, i, &p2wpkh_script_code(k.public()), u.value).unwrap();
            let w: Vec<&[u8]> = tx.inputs[i].witness.iter().collect();
            assert!(verify(k.public(), &d, w[0]));
            assert_eq!(w[1], k.public());
        }
        assert!(funding(&utxos, &k, &p, 130_000, &memo, &change, FeeRate(2_000)).is_err());
        assert!(funding(&[], &k, &p, 1, &memo, &change, FeeRate(2_000)).is_err());
    }

    #[test]
    fn funding_drops_dust_change() {
        let k = key(4);
        let utxos = [DepositUtxo {
            outpoint: OutPoint {
                txid: [1; 32],
                vout: 0,
            },
            value: 100_400,
        }];
        let p = params(&[9; 32]);
        let tx = funding(
            &utxos,
            &k,
            &p,
            100_000,
            &[1; MEMO_LEN],
            &p2wpkh(k.public()),
            FeeRate(1_000),
        )
        .unwrap();
        assert_eq!(tx.outputs.len(), 2, "change below dust goes to the fee");
    }

    #[test]
    fn cpfp_spends_refund_output() {
        let s = spend(&[9; 32]);
        let owner = key(2);
        let dest = p2wpkh(owner.public());
        let parent = refund(&s, &owner, &dest, 300).unwrap();
        let child = cpfp(&parent, 0, &owner, &dest, 2_000).unwrap();
        assert_eq!(child.inputs[0].prevout.txid, parent.txid());
        assert_eq!(child.outputs[0].value, parent.outputs[0].value - 2_000);
        let d = bip143_all(
            &child,
            0,
            &p2wpkh_script_code(owner.public()),
            parent.outputs[0].value,
        )
        .unwrap();
        let sig = child.inputs[0].witness.get(0).unwrap();
        assert!(verify(owner.public(), &d, sig));
        assert!(
            cpfp(&parent, 0, &key(7), &dest, 2_000).is_err(),
            "not the output's key"
        );
        assert!(
            cpfp(&parent, 1, &owner, &dest, 2_000).is_err(),
            "no such output"
        );
    }
}
