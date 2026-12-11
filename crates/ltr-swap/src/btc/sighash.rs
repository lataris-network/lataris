//! BIP143 signature hashes (segwit v0), `SIGHASH_ALL` only.

use ltr_crypto::hash::{Sha256Writer, sha256};

use crate::btc::tx::{Tx, write_compact};
use crate::error::{Result, SwapError};

/// `SIGHASH_ALL`.
pub const SIGHASH_ALL: u32 = 1;

fn sha256d_of(data: &[u8]) -> [u8; 32] {
    sha256(sha256(data).as_bytes()).to_bytes()
}

/// The BIP143 `SIGHASH_ALL` hash of input `index` of `tx`, spending an output of `value` whose
/// script code is `script_code` (the witness script for P2WSH, [`super::script::p2wpkh_script_code`]
/// for P2WPKH).
pub fn bip143_all(tx: &Tx, index: usize, script_code: &[u8], value: u64) -> Result<[u8; 32]> {
    let input = tx
        .inputs
        .get(index)
        .ok_or_else(|| SwapError::Range(format!("no input {index}")))?;
    let mut prevouts = Vec::with_capacity(tx.inputs.len().saturating_mul(36));
    let mut sequences = Vec::with_capacity(tx.inputs.len().saturating_mul(4));
    for i in &tx.inputs {
        prevouts.extend_from_slice(&i.prevout.txid);
        prevouts.extend_from_slice(&i.prevout.vout.to_le_bytes());
        sequences.extend_from_slice(&i.sequence.to_le_bytes());
    }
    let mut outputs = Vec::new();
    for o in &tx.outputs {
        outputs.extend_from_slice(&o.value.to_le_bytes());
        write_compact(
            &mut outputs,
            u64::try_from(o.script_pubkey.len()).unwrap_or(u64::MAX),
        );
        outputs.extend_from_slice(&o.script_pubkey);
    }
    let mut w = Sha256Writer::new();
    w.update(&tx.version.to_le_bytes());
    w.update(&sha256d_of(&prevouts));
    w.update(&sha256d_of(&sequences));
    w.update(&input.prevout.txid);
    w.update(&input.prevout.vout.to_le_bytes());
    let mut code = Vec::with_capacity(script_code.len().saturating_add(9));
    write_compact(
        &mut code,
        u64::try_from(script_code.len()).unwrap_or(u64::MAX),
    );
    code.extend_from_slice(script_code);
    w.update(&code);
    w.update(&value.to_le_bytes());
    w.update(&input.sequence.to_le_bytes());
    w.update(&sha256d_of(&outputs));
    w.update(&tx.lock_time.to_le_bytes());
    w.update(&SIGHASH_ALL.to_le_bytes());
    Ok(sha256(w.finalize().as_bytes()).to_bytes())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn bip143_native_p2wpkh_vector() {
        // BIP143, "Native P2WPKH": the second input spends 6 BTC from a P2WPKH output.
        let unsigned = hex::decode(
            "0100000002fff7f7881a8099afa6940d42d1e7f6362bec38171ea3edf433541db4e4ad969f0000000000eeffffffef51e1b804cc89d182d279655c3aa89e815b1b309fe287d9b2b55d57b90ec68a0100000000ffffffff02202cb206000000001976a9148280b37df378db99f66f85c95a783a76ac7a6d5988ac9093510d000000001976a9143bde42dbee7e4dbe6a21b2d50ce2f0167faa815988ac11000000",
        )
        .unwrap();
        let tx = Tx::deserialize(&unsigned).unwrap();
        let code = hex::decode("76a9141d0f172a0ecb48aee1be1f2687d2963ae33f71a188ac").unwrap();
        let h = bip143_all(&tx, 1, &code, 600_000_000).unwrap();
        assert_eq!(
            hex::encode(h),
            "c37af31116d1b27caf68aae9e3ac82f1477929014d5b917657d0eb49478cb670"
        );
    }

    #[test]
    fn index_out_of_range_is_an_error() {
        let tx = Tx {
            version: 2,
            inputs: Vec::new(),
            outputs: Vec::new(),
            lock_time: 0,
        };
        assert!(bip143_all(&tx, 0, &[], 1).is_err());
    }
}
