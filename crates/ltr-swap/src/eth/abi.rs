//! The ABI encoding of the calls this crate makes (Solidity ABI v2: 32-byte words, dynamic
//! values after the head at their offsets). Only the types the contract and ERC-20 calls use.

use crate::error::{Result, SwapError};
use crate::eth::{Address, keccak256};

/// One argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `address`.
    Address(Address),
    /// `uint256` (values above `u128` are never needed).
    Uint(u128),
    /// `bytes32`.
    B32([u8; 32]),
    /// `bytes`.
    Bytes(Vec<u8>),
    /// `address[]`.
    AddressArray(Vec<Address>),
    /// `uint256[]`.
    UintArray(Vec<u128>),
}

/// The 4-byte selector of a function signature such as `approve(address,uint256)`.
pub fn selector(signature: &str) -> [u8; 4] {
    let h = keccak256(signature.as_bytes());
    [h[0], h[1], h[2], h[3]]
}

/// An address as a word.
pub fn word_of_address(a: &Address) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[12..].copy_from_slice(a);
    w
}

/// A `u128` as a word.
pub fn word_of_u128(v: u128) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[16..].copy_from_slice(&v.to_be_bytes());
    w
}

fn usize_word(v: usize) -> [u8; 32] {
    word_of_u128(u128::try_from(v).unwrap_or(u128::MAX))
}

fn padded(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    let rem = b.len() % 32;
    if rem != 0 {
        v.resize(b.len().saturating_add(32 - rem), 0);
    }
    v
}

/// The ABI encoding of `tokens` as one tuple.
pub fn encode(tokens: &[Token]) -> Vec<u8> {
    let head_len = tokens.len().saturating_mul(32);
    let mut head = Vec::with_capacity(head_len);
    let mut tail: Vec<u8> = Vec::new();
    for t in tokens {
        let dynamic: Option<Vec<u8>> = match t {
            Token::Address(a) => {
                head.extend_from_slice(&word_of_address(a));
                None
            }
            Token::Uint(v) => {
                head.extend_from_slice(&word_of_u128(*v));
                None
            }
            Token::B32(b) => {
                head.extend_from_slice(b);
                None
            }
            Token::Bytes(b) => {
                let mut d = usize_word(b.len()).to_vec();
                d.extend_from_slice(&padded(b));
                Some(d)
            }
            Token::AddressArray(v) => {
                let mut d = usize_word(v.len()).to_vec();
                for a in v {
                    d.extend_from_slice(&word_of_address(a));
                }
                Some(d)
            }
            Token::UintArray(v) => {
                let mut d = usize_word(v.len()).to_vec();
                for x in v {
                    d.extend_from_slice(&word_of_u128(*x));
                }
                Some(d)
            }
        };
        if let Some(d) = dynamic {
            head.extend_from_slice(&usize_word(head_len.saturating_add(tail.len())));
            tail.extend_from_slice(&d);
        }
    }
    head.extend_from_slice(&tail);
    head
}

/// Calldata: the selector of `signature`, then the encoded arguments.
pub fn encode_call(signature: &str, tokens: &[Token]) -> Vec<u8> {
    let mut out = selector(signature).to_vec();
    out.extend_from_slice(&encode(tokens));
    out
}

fn decode_err(what: &str) -> SwapError {
    SwapError::Decode(format!("ABI: {what}"))
}

/// Word `index` of `data`.
pub fn word(data: &[u8], index: usize) -> Result<&[u8]> {
    let start = index.checked_mul(32).ok_or_else(|| decode_err("offset"))?;
    data.get(start..start.saturating_add(32))
        .filter(|w| w.len() == 32)
        .ok_or_else(|| decode_err("truncated"))
}

/// A word as `u128`; refuses larger values.
pub fn word_u128(w: &[u8]) -> Result<u128> {
    let w: &[u8; 32] = w.try_into().map_err(|_| decode_err("a word is 32 bytes"))?;
    if w[..16].iter().any(|b| *b != 0) {
        return Err(decode_err("a value above 2^128"));
    }
    let mut b = [0u8; 16];
    b.copy_from_slice(&w[16..]);
    Ok(u128::from_be_bytes(b))
}

/// A word as `u64`; refuses larger values.
pub fn word_u64(w: &[u8]) -> Result<u64> {
    u64::try_from(word_u128(w)?).map_err(|_| decode_err("a value above 2^64"))
}

/// A word as an address; refuses nonzero high bytes.
pub fn word_address(w: &[u8]) -> Result<Address> {
    let w: &[u8; 32] = w.try_into().map_err(|_| decode_err("a word is 32 bytes"))?;
    if w[..12].iter().any(|b| *b != 0) {
        return Err(decode_err("not an address"));
    }
    let mut a = [0u8; 20];
    a.copy_from_slice(&w[12..]);
    Ok(a)
}

/// A word as a `bool` (0 or 1 only).
pub fn word_bool(w: &[u8]) -> Result<bool> {
    match word_u128(w)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(decode_err("not a bool")),
    }
}

/// The dynamic `bytes` whose offset is word `index` of `data`, at most `max` long, with zero
/// padding to a whole word.
pub fn read_bytes(data: &[u8], index: usize, max: usize) -> Result<Vec<u8>> {
    let offset =
        usize::try_from(word_u64(word(data, index)?)?).map_err(|_| decode_err("offset"))?;
    if offset % 32 != 0 {
        return Err(decode_err("unaligned offset"));
    }
    let len_word = data
        .get(offset..offset.saturating_add(32))
        .filter(|w| w.len() == 32)
        .ok_or_else(|| decode_err("truncated length"))?;
    let len = usize::try_from(word_u64(len_word)?).map_err(|_| decode_err("length"))?;
    if len > max {
        return Err(decode_err("bytes too long"));
    }
    let start = offset.checked_add(32).ok_or_else(|| decode_err("offset"))?;
    let end = start.checked_add(len).ok_or_else(|| decode_err("length"))?;
    let body = data
        .get(start..end)
        .ok_or_else(|| decode_err("truncated bytes"))?;
    let padded_end = start
        .checked_add(len.div_ceil(32).saturating_mul(32))
        .ok_or_else(|| decode_err("length"))?;
    let pad = data
        .get(end..padded_end)
        .ok_or_else(|| decode_err("truncated padding"))?;
    if pad.iter().any(|b| *b != 0) {
        return Err(decode_err("dirty padding"));
    }
    Ok(body.to_vec())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn abi_selectors() {
        for (sig, sel) in [
            ("transfer(address,uint256)", "a9059cbb"),
            ("approve(address,uint256)", "095ea7b3"),
            ("balanceOf(address)", "70a08231"),
            ("allowance(address,address)", "dd62ed3e"),
            (
                "lock(address,uint256,address,address,bytes32,uint256,bytes)",
                "7359f75a",
            ),
            (
                "claim(address,uint256,address,address,bytes32,uint256,bytes32,bytes32)",
                "a2588b5f",
            ),
            (
                "refund(address,uint256,address,address,bytes32,uint256,bytes32)",
                "60db313c",
            ),
            ("withdraw(address,address)", "f940e385"),
            ("status(bytes32)", "52ad0d5e"),
        ] {
            assert_eq!(hex::encode(selector(sig)), sel, "{sig}");
        }
    }

    #[test]
    fn static_words() {
        let data = encode_call(
            "approve(address,uint256)",
            &[Token::Address([0xab; 20]), Token::Uint(5)],
        );
        assert_eq!(data.len(), 4 + 64);
        assert_eq!(&data[..4], &selector("approve(address,uint256)"));
        assert_eq!(&data[4..16], &[0; 12]);
        assert_eq!(&data[16..36], &[0xab; 20]);
        assert_eq!(&data[36..67], &[0; 31]);
        assert_eq!(data[67], 5);
        let w = encode(&[Token::Uint(u128::MAX), Token::B32([7; 32])]);
        assert_eq!(&w[..16], &[0; 16]);
        assert_eq!(&w[16..32], &[0xff; 16]);
        assert_eq!(&w[32..], &[7; 32]);
    }

    #[test]
    fn dynamic_bytes_layout() {
        // `cast abi-encode "f(address,uint256,address,uint256,bytes)" 0x1111…11 5000000
        // 0x2222…22 1800000000 0x0102030405`.
        let want = "000000000000000000000000111111111111111111111111111111111111111100000000000000000000000000000000000000000000000000000000004c4b400000000000000000000000002222222222222222222222222222222222222222000000000000000000000000000000000000000000000000000000006b49d20000000000000000000000000000000000000000000000000000000000000000a000000000000000000000000000000000000000000000000000000000000000050102030405000000000000000000000000000000000000000000000000000000";
        let got = encode(&[
            Token::Address([0x11; 20]),
            Token::Uint(5_000_000),
            Token::Address([0x22; 20]),
            Token::Uint(1_800_000_000),
            Token::Bytes(vec![1, 2, 3, 4, 5]),
        ]);
        assert_eq!(hex::encode(got), want);
    }

    #[test]
    fn arrays_layout() {
        // `cast abi-encode "f(address[],uint256[],uint256[])" "[0x0…0,0x1111…11]" "[1,2]" "[3,4]"`.
        let want = "000000000000000000000000000000000000000000000000000000000000006000000000000000000000000000000000000000000000000000000000000000c00000000000000000000000000000000000000000000000000000000000000120000000000000000000000000000000000000000000000000000000000000000200000000000000000000000000000000000000000000000000000000000000000000000000000000000000001111111111111111111111111111111111111111000000000000000000000000000000000000000000000000000000000000000200000000000000000000000000000000000000000000000000000000000000010000000000000000000000000000000000000000000000000000000000000002000000000000000000000000000000000000000000000000000000000000000200000000000000000000000000000000000000000000000000000000000000030000000000000000000000000000000000000000000000000000000000000004";
        let got = encode(&[
            Token::AddressArray(vec![[0; 20], [0x11; 20]]),
            Token::UintArray(vec![1, 2]),
            Token::UintArray(vec![3, 4]),
        ]);
        assert_eq!(hex::encode(got), want);
    }

    #[test]
    fn word_decoders() {
        let mut w = [0u8; 32];
        w[31] = 5;
        assert_eq!(word_u128(&w).unwrap(), 5);
        assert!(word_u128(&[0xff; 32]).is_err(), "above u128");
        assert!(word_u128(&w[..31]).is_err(), "short");
        assert_eq!(word_u64(&w).unwrap(), 5);
        let mut big = [0u8; 32];
        big[23] = 1;
        assert!(word_u64(&big).is_err(), "above u64");
        let mut a = [0u8; 32];
        a[12..].copy_from_slice(&[0x33; 20]);
        assert_eq!(word_address(&a).unwrap(), [0x33; 20]);
        a[0] = 1;
        assert!(word_address(&a).is_err(), "dirty high bytes");
        assert!(word_bool(&w).is_err(), "5 is not a bool");
        w[31] = 1;
        assert!(word_bool(&w).unwrap());
        // A dynamic `bytes` at word `index` of `data`.
        let data = encode(&[Token::Uint(1), Token::Bytes(vec![9; 40])]);
        assert_eq!(read_bytes(&data, 1, 128).unwrap(), vec![9; 40]);
        assert!(read_bytes(&data, 1, 39).is_err(), "longer than allowed");
        assert!(read_bytes(&data[..100], 1, 128).is_err(), "truncated");
    }
}
