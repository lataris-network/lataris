//! The memo of an Ethereum pair (design §4.3; LIP draft, Ethereum revision): 78 bytes, the
//! keystream of the Bitcoin pairs' memo, version byte `0x02` so a Bitcoin-pair restore (which
//! reads only `0x01`) never takes an Ethereum swap for one of its own.
//!
//! ```text
//! memo = 0x02 ‖ nonce[4] ‖ (T1 u32 ‖ T2 u32 ‖ sibling[32] ‖ asset u8 ‖ maker_eth[20] ‖ 0[12]) ⊕ ks
//! ks   = first 73 bytes of TaggedHash("LTR/swapmemo", k_memo ‖ H ‖ nonce ‖ ctr), ctr = 0, 1, 2
//! ```
//!
//! It travels next to the taker's lock: a Lataris data carrier when the taker sells LTR, the
//! `memo` of its `SwapLock` lock when it sells ETH or a token. It counts only when its fields
//! rebuild that lock (the Lataris root, or the contract's lock id).

use crate::eth::{Address, Asset};
use crate::memo::{BODY_LEN, MEMO_LEN};
use crate::tags::{SwapTag, TaggedWriter};

/// The memo version of Ethereum pairs.
pub const EVM_MEMO_VERSION: u8 = 0x02;

/// What the memo of an Ethereum pair carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvmMemoFields {
    /// The taker's lock time on C1.
    pub t1: u32,
    /// The maker's lock time on C2.
    pub t2: u32,
    /// The hash the taker's Lataris leaf needs to reach the root.
    pub sibling: [u8; 32],
    /// The Ethereum leg's asset.
    pub asset: Asset,
    /// The maker's Ethereum address (its lock's `refundTo`, or the taker's lock's recipient).
    pub maker_eth: Address,
}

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

/// Encrypt `fields` for swap `h` under `k_memo` with `nonce`.
pub fn seal_evm(
    k_memo: &[u8; 32],
    h: &[u8; 32],
    nonce: [u8; 4],
    fields: &EvmMemoFields,
) -> [u8; MEMO_LEN] {
    let mut body = [0u8; BODY_LEN];
    body[..4].copy_from_slice(&fields.t1.to_le_bytes());
    body[4..8].copy_from_slice(&fields.t2.to_le_bytes());
    body[8..40].copy_from_slice(&fields.sibling);
    body[40] = fields.asset.code();
    body[41..61].copy_from_slice(&fields.maker_eth);
    let ks = keystream(k_memo, h, nonce);
    let mut memo = [0u8; MEMO_LEN];
    memo[0] = EVM_MEMO_VERSION;
    memo[1..5].copy_from_slice(&nonce);
    for ((m, b), k) in memo[5..].iter_mut().zip(body).zip(ks) {
        *m = b ^ k;
    }
    memo
}

/// Decrypt a memo; `None` unless it is version 2, its asset code is known and its padding is
/// zero (a filter: the lock rebuild decides).
pub fn open_evm(k_memo: &[u8; 32], h: &[u8; 32], memo: &[u8; MEMO_LEN]) -> Option<EvmMemoFields> {
    if memo[0] != EVM_MEMO_VERSION {
        return None;
    }
    let nonce: [u8; 4] = memo[1..5].try_into().ok()?;
    let ks = keystream(k_memo, h, nonce);
    let mut body = [0u8; BODY_LEN];
    for ((b, m), k) in body.iter_mut().zip(&memo[5..]).zip(ks) {
        *b = m ^ k;
    }
    if body[61..].iter().any(|b| *b != 0) {
        return None;
    }
    Some(EvmMemoFields {
        t1: u32::from_le_bytes(body[..4].try_into().ok()?),
        t2: u32::from_le_bytes(body[4..8].try_into().ok()?),
        sibling: body[8..40].try_into().ok()?,
        asset: Asset::from_code(body[40])?,
        maker_eth: body[41..61].try_into().ok()?,
    })
}

/// [`open_evm`] of a memo of any length (a contract event's `bytes`): only 78 bytes open.
pub fn open_evm_slice(k_memo: &[u8; 32], h: &[u8; 32], memo: &[u8]) -> Option<EvmMemoFields> {
    open_evm(k_memo, h, memo.try_into().ok()?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::eth::Asset;

    fn fields() -> EvmMemoFields {
        EvmMemoFields {
            t1: 1_800_025_200,
            t2: 1_800_010_800,
            sibling: [5; 32],
            asset: Asset::Usdc,
            maker_eth: [0x44; 20],
        }
    }

    #[test]
    fn evm_memo_round_trip() {
        let m = seal_evm(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        assert_eq!(m.len(), 78);
        assert_eq!(&m[..5], &[0x02, 9, 8, 7, 6]);
        assert_eq!(open_evm(&[1; 32], &[2; 32], &m), Some(fields()));
        assert_eq!(open_evm(&[3; 32], &[2; 32], &m), None, "another memo key");
        assert_eq!(open_evm(&[1; 32], &[4; 32], &m), None, "another H");
    }

    #[test]
    fn bitcoin_restore_ignores_evm_memos() {
        let m = seal_evm(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        assert_eq!(crate::memo::open(&[1; 32], &[2; 32], &m), None);
        let btc = crate::memo::seal(
            &[1; 32],
            &[2; 32],
            [9, 8, 7, 6],
            &crate::memo::MemoFields {
                t1: 1,
                t2: 2,
                sibling: [5; 32],
                maker_btc_pk: [2; 33],
            },
        );
        assert_eq!(
            open_evm(&[1; 32], &[2; 32], &btc),
            None,
            "a Bitcoin pair's memo"
        );
    }

    #[test]
    fn evm_memo_keystream_equals_bitcoin_memo() {
        // Same key, H, nonce and 73 body bytes: the two versions differ only in byte 0.
        let f = fields();
        let mut pk = [0u8; 33];
        pk[0] = Asset::Usdc.code();
        pk[1..21].copy_from_slice(&f.maker_eth);
        let btc = crate::memo::seal(
            &[1; 32],
            &[2; 32],
            [9, 8, 7, 6],
            &crate::memo::MemoFields {
                t1: f.t1,
                t2: f.t2,
                sibling: f.sibling,
                maker_btc_pk: pk,
            },
        );
        let evm = seal_evm(&[1; 32], &[2; 32], [9, 8, 7, 6], &f);
        assert_eq!(&btc[1..], &evm[1..]);
    }

    #[test]
    fn malformed_memos_do_not_open() {
        let mut m = seal_evm(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        m[77] ^= 1;
        assert_eq!(
            open_evm(&[1; 32], &[2; 32], &m),
            None,
            "padding must be zero"
        );
        assert_eq!(
            open_evm_slice(&[1; 32], &[2; 32], &[0x02; 77]),
            None,
            "77 bytes"
        );
        let m = seal_evm(&[1; 32], &[2; 32], [9, 8, 7, 6], &fields());
        assert_eq!(open_evm_slice(&[1; 32], &[2; 32], &m), Some(fields()));
    }
}
