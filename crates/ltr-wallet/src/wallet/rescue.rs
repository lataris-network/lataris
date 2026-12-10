//! A drill of the dormant hash-preimage rescue (ADR 0015, docs/lips/draft-rescue.md): for one of
//! the wallet's coins on a test network, the commitment and reveal data the draft rule would
//! need. Nothing is signed or broadcast. The rule is a draft, not part of consensus, and revealing
//! ξ of a coin gives away its secret key, so the drill is refused on the main network.

use ltr_crypto::mldsa::{PublicKey, SecretKey};
use ltr_crypto::{Sha256Writer, sha256};
use ltr_primitives::encode::Encode;
use ltr_primitives::lock::p2pqh_program;
use ltr_primitives::{
    Amount, LockKind, Network, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
};
use serde_json::Value;
use zeroize::Zeroizing;

use super::{DUST_LIMIT, SEQUENCE_ENABLE_LOCKTIME, Wallet, WalletKind};
use crate::coinselect::fee_for;
use crate::derive::{KeyPath, derive_xi};
use crate::error::{Result, WalletError};
use crate::mnemonic::Mnemonic;

/// The data-carrier prefix of a rescue commitment ([RESCUE-1], draft): `"LTRR" ‖ C`.
pub const RESCUE_COMMIT_PREFIX: &[u8; 4] = b"LTRR";
/// The data-carrier prefix of a reveal ([RESCUE-2], draft): `"LTRX" ‖ u32le(i) ‖ u8(j) ‖ ξ`.
pub const RESCUE_REVEAL_PREFIX: &[u8; 4] = b"LTRX";
/// The tag of the commitment.
const RESCUE_TAG: &str = "LTR/rescue";
/// The vectors of `scripts/vectors/rescue_ref.py`, checked before every drill.
const VECTORS: &str = include_str!("../../../../testdata/wallet/rescue.json");

/// `C = TaggedHash("LTR/rescue", ξ ‖ outpoint ‖ txid)` ([RESCUE-3] 2, draft): `outpoint` is the
/// spent output's 36-byte encoding and `txid` the spending transaction's id.
pub fn rescue_commitment(xi: &[u8; 32], outpoint: &OutPoint, spend_txid: &Txid) -> [u8; 32] {
    let tag = sha256(RESCUE_TAG.as_bytes());
    let mut h = Sha256Writer::new();
    h.update(tag.as_bytes());
    h.update(tag.as_bytes());
    h.update(xi);
    h.update(&outpoint.encode());
    h.update(spend_txid.as_bytes());
    h.finalize().to_bytes()
}

/// The commitment's data-carrier program, `"LTRR" ‖ C` (36 bytes).
pub fn commit_program(commitment: &[u8; 32]) -> Vec<u8> {
    [RESCUE_COMMIT_PREFIX.as_slice(), commitment].concat()
}

/// The reveal's data-carrier program for input `input` and key `key` (0 for P2PQH, the policy
/// slot for P2PQMS): `"LTRX" ‖ u32le(input) ‖ u8(key) ‖ ξ` (41 bytes).
pub fn reveal_program(input: u32, key: u8, xi: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(41);
    out.extend_from_slice(RESCUE_REVEAL_PREFIX);
    out.extend_from_slice(&input.to_le_bytes());
    out.push(key);
    out.extend_from_slice(xi);
    out
}

/// `v` at JSON pointer `path` (`Null` when absent).
fn at<'a>(v: &'a Value, path: &str) -> &'a Value {
    v.pointer(path).unwrap_or(&Value::Null)
}

fn hex_field(case: &Value, name: &str) -> Result<Vec<u8>> {
    case.get(name)
        .and_then(Value::as_str)
        .and_then(|s| hex::decode(s).ok())
        .ok_or_else(|| WalletError::Invalid(format!("rescue vectors: bad {name}")))
}

/// Recompute every case of `testdata/wallet/rescue.json` (written by the independent Python
/// references, `scripts/vectors/rescue_ref.py`) with the functions the drill uses, and fail on
/// any difference. Returns how many cases agree.
pub fn check_rescue_vectors() -> Result<usize> {
    let bad = |what: &str| WalletError::Invalid(format!("rescue vectors: {what}"));
    let v: Value = serde_json::from_str(VECTORS).map_err(|e| bad(&e.to_string()))?;
    let words = at(&v, "/mnemonic")
        .as_str()
        .ok_or_else(|| bad("mnemonic"))?;
    let seed = Mnemonic::parse(words)?.to_seed(at(&v, "/passphrase").as_str().unwrap_or(""));
    let txid = |s: &Value| -> Result<Txid> {
        s.as_str()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad("txid"))
    };
    let outpoint = OutPoint::new(
        txid(at(&v, "/outpoint/txid"))?,
        at(&v, "/outpoint/vout")
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| bad("vout"))?,
    );
    let spend = txid(at(&v, "/spend_txid"))?;
    let cases = at(&v, "/cases").as_array().ok_or_else(|| bad("cases"))?;
    for (n, case) in cases.iter().enumerate() {
        let elements: Vec<u32> = at(case, "/path")
            .as_array()
            .ok_or_else(|| bad("path"))?
            .iter()
            .map(|e| e.as_u64().and_then(|e| u32::try_from(e).ok()))
            .collect::<Option<_>>()
            .ok_or_else(|| bad("path"))?;
        let xi = derive_xi(&seed, &elements);
        let pk = SecretKey::from_seed(&xi).public_key();
        let c = rescue_commitment(&xi, &outpoint, &spend);
        let ok = hex_field(case, "xi")? == xi.as_slice()
            && hex_field(case, "public_key")? == pk.as_bytes().as_slice()
            && hex_field(case, "program")? == p2pqh_program(&pk).as_bytes().as_slice()
            && hex_field(case, "commitment")? == c.as_slice()
            && hex_field(case, "carrier_program")? == commit_program(&c);
        if !ok {
            return Err(bad(&format!("case {n} differs from the Python reference")));
        }
    }
    Ok(cases.len())
}

/// What a rescue would need for one coin ([`Wallet::rescue_drill`]).
pub struct RescueDrill {
    /// The coin.
    pub outpoint: OutPoint,
    /// Its value.
    pub value: Amount,
    /// The key's [WAL-2] path.
    pub path: KeyPath,
    /// The key-generation seed of the coin's key: it gives the key's secret key.
    pub xi: Zeroizing<[u8; 32]>,
    /// `KeyGen(ξ).pk`, whose hash is the coin's program.
    pub public_key: PublicKey,
    /// The coin's P2PQH program.
    pub program: [u8; 32],
    /// The spend the commitment binds: the coin back to its own address (less a fee of 1 unit
    /// per vbyte), plus the reveal output. Unsigned (empty witness): its txid does not cover
    /// witnesses, so it is known before signing.
    pub spend: Transaction,
    /// `TaggedHash("LTR/rescue", ξ ‖ outpoint ‖ txid)`.
    pub commitment: [u8; 32],
    /// `"LTRR" ‖ C`, for a data-carrier output of an earlier transaction.
    pub commit_program: Vec<u8>,
    /// `"LTRX" ‖ u32le(0) ‖ u8(0) ‖ ξ`, the spend's reveal output.
    pub reveal_program: Vec<u8>,
    /// Cases of `testdata/wallet/rescue.json` the functions agreed with before the drill.
    pub vectors_checked: usize,
}

impl Wallet {
    /// Build the commitment and reveal data of the draft rescue rule for `outpoint`, an unspent
    /// P2PQH coin of this single-key wallet, which must be unlocked. Refused on the main network.
    /// Nothing is signed, stored or broadcast.
    pub fn rescue_drill(&mut self, outpoint: OutPoint) -> Result<RescueDrill> {
        if self.network() == Network::Main {
            return Err(WalletError::Invalid(
                "rescue-drill is refused on main: it prints the coin's xi, which gives away its secret key; run it on regtest or testnet".into(),
            ));
        }
        if self.kind != WalletKind::Hd {
            return Err(WalletError::Invalid(
                "the drill covers single-key (P2PQH) coins of a wallet with recovery words".into(),
            ));
        }
        let vectors_checked = check_rescue_vectors()?;
        let coin = self
            .utxos()
            .into_iter()
            .find(|u| u.outpoint == outpoint)
            .ok_or_else(|| {
                WalletError::Invalid(format!(
                    "{}:{} is not an unspent coin of this wallet",
                    outpoint.txid, outpoint.vout
                ))
            })?;
        let program = match coin.output.lock.kind() {
            LockKind::P2pqh(p) => *p,
            _ => return Err(WalletError::Invalid("not a P2PQH coin".into())),
        };
        let path = coin
            .path
            .ok_or_else(|| WalletError::Invalid("the coin's key has no derivation path".into()))?;
        let seed = self.seed().ok_or(WalletError::Locked)?;
        let xi = derive_xi(&seed, &path.elements());
        let public_key = SecretKey::from_seed(&xi).public_key();
        if *p2pqh_program(&public_key).as_bytes() != program {
            return Err(WalletError::Invalid(
                "KeyGen(xi) does not give this coin's key: the coin cannot be rescued".into(),
            ));
        }
        let reveal = reveal_program(0, 0, &xi);
        let reveal_lock = OutputLock::data(&reveal)
            .ok_or_else(|| WalletError::Invalid("reveal program too long".into()))?;
        let build = |value: u64, witness: Witness| Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: outpoint,
                sequence: SEQUENCE_ENABLE_LOCKTIME,
                witness,
            }],
            outputs: vec![
                TxOut {
                    value: Amount::from_units(value),
                    lock: coin.output.lock.clone(),
                },
                TxOut {
                    value: Amount::ZERO,
                    lock: reveal_lock.clone(),
                },
            ],
            lock_time: 0,
        };
        let fee = fee_for(build(0, crate::pslt::p2pqh_witness_template()).weight(), 1);
        let value = coin
            .output
            .value
            .units()
            .checked_sub(fee)
            .filter(|v| *v >= DUST_LIMIT)
            .ok_or_else(|| {
                WalletError::Invalid(format!(
                    "the coin is too small to pay its own fee of {fee} units"
                ))
            })?;
        let spend = build(value, Witness::default());
        let commitment = rescue_commitment(&xi, &outpoint, &spend.txid());
        Ok(RescueDrill {
            outpoint,
            value: coin.output.value,
            path,
            commit_program: commit_program(&commitment),
            reveal_program: reveal,
            xi,
            public_key,
            program,
            spend,
            commitment,
            vectors_checked,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn the_drill_functions_agree_with_the_python_reference() {
        // covers: [WAL-2]
        assert_eq!(check_rescue_vectors().unwrap(), 5);
    }

    #[test]
    fn the_reveal_program_has_the_draft_layout() {
        let xi = [0xAB; 32];
        let p = reveal_program(0x0102_0304, 7, &xi);
        assert_eq!(p.len(), 41, "within the 80-byte data-carrier limit");
        assert_eq!(&p[..4], b"LTRX");
        assert_eq!(&p[4..8], &[4, 3, 2, 1], "u32 little-endian");
        assert_eq!(p[8], 7);
        assert_eq!(&p[9..], &xi);
        assert_eq!(commit_program(&[1; 32]).len(), 36);
    }
}
