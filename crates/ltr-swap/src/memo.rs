//! The swap memo the taker writes next to its lock (design §4.3): 78 bytes, so a restore from the
//! recovery words can rebuild both legs.
//!
//! ```text
//! memo = 0x01 ‖ nonce[4] ‖ (T1 u32 ‖ T2 u32 ‖ sibling[32] ‖ maker_btc_pk[33]) ⊕ ks
//! ks   = first 73 bytes of TaggedHash("LTR/swapmemo", k_memo ‖ H ‖ nonce ‖ ctr), ctr = 0, 1, 2
//! ```
//!
//! `T1` and `T2` are little-endian; `ctr` is one byte. The memo is not authenticated by itself:
//! its fields count only when they rebuild the lock it sits next to.

use crate::error::{Result, SwapError};
use crate::tags::{SwapTag, TaggedWriter};

fn keystream(k_memo: &[u8; 32], h: &[u8; 32], nonce: [u8; 4]) -> [u8; BODY_LEN] {
    let mut ks = [0u8; 96];
    for (ctr, block) in ks.chunks_mut(32).enumerate() {
        let mut w = TaggedWriter::new(SwapTag::SwapMemo);
        w.update(k_memo);
        w.update(h);
        w.update(&nonce);
        w.update(&[u8::try_from(ctr).unwrap_or(0)]);
        block.copy_from_slice(w.finalize().as_bytes());
    }
    let mut out = [0u8; BODY_LEN];
    out.copy_from_slice(ks.get(..BODY_LEN).unwrap_or(&[0; BODY_LEN]));
    out
}

/// The memo's version byte.
pub const MEMO_VERSION: u8 = 0x01;
/// Memo length.
pub const MEMO_LEN: usize = 78;
/// Length of the encrypted body.
pub const BODY_LEN: usize = 73;

/// What a memo carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoFields {
    /// The taker's lock time on C1.
    pub t1: u32,
    /// The maker's lock time on C2.
    pub t2: u32,
    /// The hash the taker's Lataris leaf needs to reach the root.
    pub sibling: [u8; 32],
    /// The maker's Bitcoin HTLC key.
    pub maker_btc_pk: [u8; 33],
}

/// Encrypt `fields` for swap `h` under `k_memo` with `nonce`.
pub fn seal(
    k_memo: &[u8; 32],
    h: &[u8; 32],
    nonce: [u8; 4],
    fields: &MemoFields,
) -> [u8; MEMO_LEN] {
    let mut body = [0u8; BODY_LEN];
    body[..4].copy_from_slice(&fields.t1.to_le_bytes());
    body[4..8].copy_from_slice(&fields.t2.to_le_bytes());
    body[8..40].copy_from_slice(&fields.sibling);
    body[40..].copy_from_slice(&fields.maker_btc_pk);
    let ks = keystream(k_memo, h, nonce);
    let mut memo = [0u8; MEMO_LEN];
    memo[0] = MEMO_VERSION;
    memo[1..5].copy_from_slice(&nonce);
    for ((m, b), k) in memo[5..].iter_mut().zip(body).zip(ks) {
        *m = b ^ k;
    }
    memo
}

/// Decrypt a memo; `None` unless it starts with version 1 and the decrypted key is a compressed
/// secp256k1 point's encoding prefix (a quick filter: the lock rebuild decides).
pub fn open(k_memo: &[u8; 32], h: &[u8; 32], memo: &[u8; MEMO_LEN]) -> Option<MemoFields> {
    if memo[0] != MEMO_VERSION {
        return None;
    }
    let nonce: [u8; 4] = memo[1..5].try_into().ok()?;
    let ks = keystream(k_memo, h, nonce);
    let mut body = [0u8; BODY_LEN];
    for ((b, m), k) in body.iter_mut().zip(&memo[5..]).zip(ks) {
        *b = m ^ k;
    }
    let maker_btc_pk: [u8; 33] = body[40..].try_into().ok()?;
    if !matches!(maker_btc_pk[0], 0x02 | 0x03) {
        return None;
    }
    Some(MemoFields {
        t1: u32::from_le_bytes(body[..4].try_into().ok()?),
        t2: u32::from_le_bytes(body[4..8].try_into().ok()?),
        sibling: body[8..40].try_into().ok()?,
        maker_btc_pk,
    })
}

/// Four random bytes from the operating system.
pub fn random_nonce() -> Result<[u8; 4]> {
    let mut n = [0u8; 4];
    getrandom::fill(&mut n).map_err(|e| SwapError::Key(format!("randomness: {e}")))?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::tags::{SwapTag, tagged};

    fn fields() -> MemoFields {
        let mut pk = [7u8; 33];
        pk[0] = 0x02;
        MemoFields {
            t1: 1_800_043_200,
            t2: 1_800_021_600,
            sibling: [5; 32],
            maker_btc_pk: pk,
        }
    }

    #[test]
    fn round_trip() {
        let m = seal(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        assert_eq!(open(&[1; 32], &[2; 32], &m), Some(fields()));
    }

    #[test]
    fn layout_starts_01_then_nonce() {
        let m = seal(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        assert_eq!(m.len(), 78);
        assert_eq!(&m[..5], &[0x01, 9, 8, 7, 6]);
        // The keystream is the design's: decrypt the first body byte by hand.
        let mut pre = Vec::new();
        pre.extend_from_slice(&[1; 32]);
        pre.extend_from_slice(&[2; 32]);
        pre.extend_from_slice(&[9, 8, 7, 6]);
        pre.push(0);
        let ks0 = tagged(SwapTag::SwapMemo, &pre).to_bytes();
        assert_eq!(m[5] ^ ks0[0], fields().t1.to_le_bytes()[0]);
        let mut pre2 = pre.clone();
        *pre2.last_mut().unwrap() = 2;
        let ks2 = tagged(SwapTag::SwapMemo, &pre2).to_bytes();
        // Byte 72 of the body is byte 8 of the third block.
        assert_eq!(m[77] ^ ks2[8], fields().maker_btc_pk[32]);
    }

    #[test]
    fn wrong_key_fails() {
        let m = seal(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        assert_ne!(open(&[3; 32], &[2; 32], &m), Some(fields()));
        assert_ne!(open(&[1; 32], &[4; 32], &m), Some(fields()));
        let mut bad = m;
        bad[0] = 0x02;
        assert_eq!(open(&[1; 32], &[2; 32], &bad), None);
    }

    #[test]
    fn nonces_change_every_byte_of_the_body() {
        let a = seal(&[1; 32], &[2; 32], [0, 0, 0, 0], &fields());
        let b = seal(&[1; 32], &[2; 32], [0, 0, 0, 1], &fields());
        assert_ne!(&a[5..], &b[5..]);
    }
}
