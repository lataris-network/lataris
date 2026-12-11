//! Scripts: the swap HTLC (design §3.1), P2WSH, P2WPKH and the memo's `OP_RETURN`.
//!
//! ```text
//! OP_IF OP_SIZE 32 OP_EQUALVERIFY OP_SHA256 <H> OP_EQUALVERIFY <claim_pk>
//! OP_ELSE <T> OP_CHECKLOCKTIMEVERIFY OP_DROP <refund_pk>
//! OP_ENDIF OP_CHECKSIG
//! ```

use ltr_crypto::hash::sha256;

use crate::bip32::hash160;

/// `OP_0`.
pub const OP_0: u8 = 0x00;
/// `OP_PUSHDATA1`.
pub const OP_PUSHDATA1: u8 = 0x4c;
/// `OP_RETURN`.
pub const OP_RETURN: u8 = 0x6a;
/// `OP_IF`.
pub const OP_IF: u8 = 0x63;
/// `OP_ELSE`.
pub const OP_ELSE: u8 = 0x67;
/// `OP_ENDIF`.
pub const OP_ENDIF: u8 = 0x68;
/// `OP_DROP`.
pub const OP_DROP: u8 = 0x75;
/// `OP_DUP`.
pub const OP_DUP: u8 = 0x76;
/// `OP_SIZE`.
pub const OP_SIZE: u8 = 0x82;
/// `OP_EQUAL`.
pub const OP_EQUAL: u8 = 0x87;
/// `OP_EQUALVERIFY`.
pub const OP_EQUALVERIFY: u8 = 0x88;
/// `OP_HASH160`.
pub const OP_HASH160: u8 = 0xa9;
/// `OP_SHA256`.
pub const OP_SHA256: u8 = 0xa8;
/// `OP_CHECKSIG`.
pub const OP_CHECKSIG: u8 = 0xac;
/// `OP_CHECKLOCKTIMEVERIFY`.
pub const OP_CLTV: u8 = 0xb1;

/// The memo's length (design §4.3).
pub const MEMO_LEN: usize = 78;
/// The memo's `OP_RETURN` script length: `OP_RETURN OP_PUSHDATA1 78 <memo>`.
pub const MEMO_SCRIPT_LEN: usize = 81;
/// Unix times start here in `nLockTime` (smaller values are heights).
pub const LOCKTIME_THRESHOLD: u32 = 500_000_000;

/// What an HTLC script commits to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HtlcParams {
    /// `H = SHA256(x)`.
    pub hash_lock: [u8; 32],
    /// The key that claims with `x`.
    pub claim_pk: [u8; 33],
    /// The key that refunds after `lock_time`.
    pub refund_pk: [u8; 33],
    /// `T`: a Unix time (at least 500,000,000).
    pub lock_time: u32,
}

/// The HTLC witness script.
pub fn htlc(p: &HtlcParams) -> Vec<u8> {
    let mut s = Vec::with_capacity(110);
    s.extend_from_slice(&[OP_IF, OP_SIZE, 0x01, 0x20, OP_EQUALVERIFY, OP_SHA256, 0x20]);
    s.extend_from_slice(&p.hash_lock);
    s.extend_from_slice(&[OP_EQUALVERIFY, 0x21]);
    s.extend_from_slice(&p.claim_pk);
    s.push(OP_ELSE);
    push_int(&mut s, p.lock_time);
    s.extend_from_slice(&[OP_CLTV, OP_DROP, 0x21]);
    s.extend_from_slice(&p.refund_pk);
    s.extend_from_slice(&[OP_ENDIF, OP_CHECKSIG]);
    s
}

/// The parameters of an HTLC script, `None` unless `script` is exactly the template (with a
/// time-based `T` in minimal encoding).
pub fn parse_htlc(script: &[u8]) -> Option<HtlcParams> {
    let hash_lock: [u8; 32] = script.get(7..39)?.try_into().ok()?;
    let claim_pk: [u8; 33] = script.get(41..74)?.try_into().ok()?;
    let n = usize::from(*script.get(75)?);
    if !(1..=5).contains(&n) {
        return None;
    }
    let t = script.get(76..76 + n)?;
    let mut le = [0u8; 8];
    le.get_mut(..n)?.copy_from_slice(t);
    let lock_time = u32::try_from(u64::from_le_bytes(le)).ok()?;
    let rest = 76 + n;
    let refund_pk: [u8; 33] = script.get(rest + 3..rest + 36)?.try_into().ok()?;
    let p = HtlcParams {
        hash_lock,
        claim_pk,
        refund_pk,
        lock_time,
    };
    // Canonical: the parsed values rebuild exactly these bytes, and T is a time.
    (lock_time >= LOCKTIME_THRESHOLD && htlc(&p) == script).then_some(p)
}

/// A minimal script-number push of `n` (for `n > 16`).
pub fn push_int(out: &mut Vec<u8>, n: u32) {
    let mut bytes: Vec<u8> = n.to_le_bytes().to_vec();
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.last().is_some_and(|b| b & 0x80 != 0) {
        bytes.push(0);
    }
    out.push(u8::try_from(bytes.len()).unwrap_or(0));
    out.extend_from_slice(&bytes);
}

/// `OP_0 <SHA256(script)>`.
pub fn p2wsh(witness_script: &[u8]) -> Vec<u8> {
    let mut s = vec![OP_0, 0x20];
    s.extend_from_slice(sha256(witness_script).as_bytes());
    s
}

/// `OP_0 <HASH160(pk)>`.
pub fn p2wpkh(pk: &[u8; 33]) -> Vec<u8> {
    let mut s = vec![OP_0, 0x14];
    s.extend_from_slice(&hash160(pk));
    s
}

/// The BIP143 script code of a P2WPKH input: `OP_DUP OP_HASH160 <HASH160(pk)> OP_EQUALVERIFY OP_CHECKSIG`.
pub fn p2wpkh_script_code(pk: &[u8; 33]) -> Vec<u8> {
    let mut s = vec![OP_DUP, OP_HASH160, 0x14];
    s.extend_from_slice(&hash160(pk));
    s.extend_from_slice(&[OP_EQUALVERIFY, OP_CHECKSIG]);
    s
}

/// The memo output's script.
pub fn op_return(memo: &[u8; MEMO_LEN]) -> Vec<u8> {
    let mut s = Vec::with_capacity(MEMO_SCRIPT_LEN);
    s.extend_from_slice(&[OP_RETURN, OP_PUSHDATA1, 78]);
    s.extend_from_slice(memo);
    s
}

/// The memo of an `OP_RETURN` script of exactly [`MEMO_SCRIPT_LEN`] bytes.
pub fn memo_from_script(script: &[u8]) -> Option<[u8; MEMO_LEN]> {
    if script.len() != MEMO_SCRIPT_LEN || script.get(..3)? != [OP_RETURN, OP_PUSHDATA1, 78] {
        return None;
    }
    script.get(3..)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn params() -> HtlcParams {
        HtlcParams {
            hash_lock: [0x11; 32],
            claim_pk: [0x02; 33],
            refund_pk: [0x03; 33],
            lock_time: 1_800_000_000,
        }
    }

    #[test]
    fn htlc_layout_is_exact() {
        let s = htlc(&params());
        let mut want = vec![OP_IF, OP_SIZE, 0x01, 0x20, OP_EQUALVERIFY, OP_SHA256, 0x20];
        want.extend_from_slice(&[0x11; 32]);
        want.push(OP_EQUALVERIFY);
        want.push(0x21);
        want.extend_from_slice(&[0x02; 33]);
        want.push(OP_ELSE);
        // 1,800,000,000 = 0x6B49D200, little-endian, high bit clear: 4 bytes.
        want.extend_from_slice(&[0x04, 0x00, 0xD2, 0x49, 0x6B]);
        want.extend_from_slice(&[OP_CLTV, OP_DROP, 0x21]);
        want.extend_from_slice(&[0x03; 33]);
        want.extend_from_slice(&[OP_ENDIF, OP_CHECKSIG]);
        assert_eq!(s, want);
        assert_eq!(parse_htlc(&s), Some(params()));
    }

    #[test]
    fn script_numbers_are_minimal() {
        let mut v = Vec::new();
        push_int(&mut v, 0x8000_0000);
        assert_eq!(v, [0x05, 0x00, 0x00, 0x00, 0x80, 0x00], "sign byte added");
        let mut v = Vec::new();
        push_int(&mut v, 500_000_000);
        assert_eq!(v, [0x04, 0x00, 0x65, 0xCD, 0x1D]);
    }

    #[test]
    fn parse_rejects_other_templates() {
        let s = htlc(&params());
        for i in 0..s.len() {
            let mut t = s.clone();
            t[i] ^= 0x01;
            // A changed key or hash is still a valid template with other values; everything
            // else must fail.
            if let Some(p) = parse_htlc(&t) {
                assert_ne!(p, params(), "byte {i}");
                assert_eq!(htlc(&p), t);
            }
        }
        let mut long = s.clone();
        long.push(OP_CHECKSIG);
        assert_eq!(parse_htlc(&long), None);
        let mut height = params();
        height.lock_time = 100;
        assert_eq!(parse_htlc(&htlc(&height)), None, "height locks are refused");
    }

    #[test]
    fn output_scripts() {
        let s = htlc(&params());
        let w = p2wsh(&s);
        assert_eq!(w.len(), 34);
        assert_eq!(&w[..2], &[OP_0, 0x20]);
        assert_eq!(&w[2..], sha256(&s).as_bytes());
        let k = p2wpkh(&[0x02; 33]);
        assert_eq!(&k[..2], &[OP_0, 0x14]);
        assert_eq!(&k[2..], &hash160(&[0x02; 33]));
        let code = p2wpkh_script_code(&[0x02; 33]);
        assert_eq!(code.len(), 25);
        assert_eq!(&code[..3], &[OP_DUP, OP_HASH160, 0x14]);
    }

    #[test]
    fn memo_script_is_81_bytes() {
        let memo = [0x01; MEMO_LEN];
        let s = op_return(&memo);
        assert_eq!(s.len(), MEMO_SCRIPT_LEN);
        assert_eq!(&s[..3], &[OP_RETURN, OP_PUSHDATA1, 78]);
        assert_eq!(memo_from_script(&s), Some(memo));
        assert_eq!(memo_from_script(&s[..80]), None);
    }
}
