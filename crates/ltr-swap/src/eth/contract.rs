//! The `SwapLock` contract (`contracts/evm/src/SwapLock.sol`): lock ids, calldata, events.
//!
//! The contract keeps only `status[id]`; every call after `lock` passes the lock's fields back
//! (with `keccak256(memo)` instead of the memo), and the contract recomputes the id:
//! `keccak256(abi.encode(block.chainid, address(this), token, amount, recipient, refundTo,
//! hashlock, timelock, memoHash))`.

use crate::error::{Result, SwapError};
use crate::eth::abi::{
    Token, encode, encode_call, read_bytes, word, word_address, word_u64, word_u128,
};
use crate::eth::{Address, Log, keccak256};

/// The longest memo the contract takes.
pub const MAX_MEMO: usize = 128;
/// `lock(…)`.
pub const LOCK_SIG: &str = "lock(address,uint256,address,address,bytes32,uint256,bytes)";
/// `claim(…)`.
pub const CLAIM_SIG: &str =
    "claim(address,uint256,address,address,bytes32,uint256,bytes32,bytes32)";
/// `refund(…)`.
pub const REFUND_SIG: &str = "refund(address,uint256,address,address,bytes32,uint256,bytes32)";
/// `release(…)`.
pub const RELEASE_SIG: &str = "release(address,uint256,address,address,bytes32,uint256,bytes32)";
/// `withdraw(token, to)`.
pub const WITHDRAW_SIG: &str = "withdraw(address)";
/// `status(id)`.
pub const STATUS_SIG: &str = "status(bytes32)";
/// `owed(owner, token)`.
pub const OWED_SIG: &str = "owed(address,address)";

/// Gas limits used before a call can be simulated (the gas report in `contracts/evm/README.md`
/// with a margin): what the screen shows as the ETH a swap needs.
pub const LOCK_GAS_ETH: u64 = 120_000;
/// Locking a token (transferFrom and the balance check).
pub const LOCK_GAS_TOKEN: u64 = 160_000;
/// A claim, the push to the recipient included (the gas report's maximum is 170,274: a token
/// push that burns its 100,000-gas cap and is credited).
pub const CLAIM_GAS: u64 = 180_000;
/// What a claim may cost over a `release` of the same lock: the first payment of a token to an address (17,100), the
/// preimage and its hash (under 1,500).
pub const CLAIM_OVER_RELEASE: u64 = 20_000;
/// A refund, the push included.
pub const REFUND_GAS: u64 = 160_000;
/// A claim or refund that pays a plain address, as every swap's does (the gas report's median for a
/// claim is 92,000): the least one is ever sent with.
pub const PLAIN_PAY_GAS: u64 = 110_000;
/// An ERC-20 `approve`.
pub const APPROVE_GAS: u64 = 70_000;

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => 0,
    }
}

// Evaluated at compile time only (the topic constants): the loop keeps every index in bounds, and
// an out-of-bounds index would fail the build, never a running wallet.
#[allow(clippy::indexing_slicing)]
const fn hex32(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 && 2 * i + 1 < b.len() {
        out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

/// `keccak256("Locked(bytes32,bytes32,address,address,uint256,address,uint256,bytes)")`.
pub const LOCKED_TOPIC: [u8; 32] =
    hex32("0780ee74f6000f5daa85b2e3dab369df27f97980bbaf8fb438f540778a52dcda");
/// `keccak256("Claimed(bytes32,bytes32)")`.
pub const CLAIMED_TOPIC: [u8; 32] =
    hex32("38d6042dbdae8e73a7f6afbabd3fbe0873f9f5ed3cd71294591c3908c2e65fee");
/// `keccak256("Refunded(bytes32)")`.
pub const REFUNDED_TOPIC: [u8; 32] =
    hex32("fe509803c09416b28ff3d8f690c8b0c61462a892c46d5430c8fb20abe472daf0");
/// `keccak256("Released(bytes32)")`.
pub const RELEASED_TOPIC: [u8; 32] =
    hex32("6eec2dd2382427616d4ea7ef183b16091feac4e2e63c8b55f25215f132df8d14");

/// A lock's fields, as every call after `lock` passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LockParams {
    /// The token (`address(0)`: ETH).
    #[serde(with = "crate::eth::address_hex")]
    pub token: Address,
    /// The amount, in the token's base unit.
    #[serde(with = "u128_string")]
    pub amount: u128,
    /// Who a claim pays.
    #[serde(with = "crate::eth::address_hex")]
    pub recipient: Address,
    /// Who a refund pays.
    #[serde(with = "crate::eth::address_hex")]
    pub refund_to: Address,
    /// `H = SHA256(x)`.
    #[serde(with = "crate::eth::hex32")]
    pub hash_lock: [u8; 32],
    /// The refund opens at this block timestamp.
    pub timelock: u64,
    /// `keccak256(memo)`.
    #[serde(with = "crate::eth::hex32")]
    pub memo_hash: [u8; 32],
}

/// Serde for a `u128` as a decimal string (JSON numbers lose precision above 2^53).
pub mod u128_string {
    use serde::{Deserialize, Deserializer, Serializer};

    /// As a decimal string.
    pub fn serialize<S: Serializer>(v: &u128, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(v)
    }

    /// From a decimal string.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Serde for an optional `u128` as a decimal string.
pub mod opt_u128_string {
    use serde::{Deserialize, Deserializer, Serializer};

    /// As a decimal string, or null.
    pub fn serialize<S: Serializer>(v: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(v) => s.collect_str(v),
            None => s.serialize_none(),
        }
    }

    /// From a decimal string, or null.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u128>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|v| v.parse().map_err(serde::de::Error::custom))
            .transpose()
    }
}

/// `keccak256(memo)`.
pub fn memo_hash(memo: &[u8]) -> [u8; 32] {
    keccak256(memo)
}

/// The lock's id on chain `chain_id` in the contract at `contract`.
pub fn lock_id(chain_id: u64, contract: &Address, p: &LockParams) -> [u8; 32] {
    keccak256(&encode(&[
        Token::Uint(u128::from(chain_id)),
        Token::Address(*contract),
        Token::Address(p.token),
        Token::Uint(p.amount),
        Token::Address(p.recipient),
        Token::Address(p.refund_to),
        Token::B32(p.hash_lock),
        Token::Uint(u128::from(p.timelock)),
        Token::B32(p.memo_hash),
    ]))
}

fn fields(p: &LockParams) -> Vec<Token> {
    vec![
        Token::Address(p.token),
        Token::Uint(p.amount),
        Token::Address(p.recipient),
        Token::Address(p.refund_to),
        Token::B32(p.hash_lock),
        Token::Uint(u128::from(p.timelock)),
        Token::B32(p.memo_hash),
    ]
}

/// `lock(token, amount, recipient, refundTo, hashlock, timelock, memo)`; `p.memo_hash` must be
/// `keccak256(memo)`.
pub fn lock_data(p: &LockParams, memo: &[u8]) -> Vec<u8> {
    encode_call(
        LOCK_SIG,
        &[
            Token::Address(p.token),
            Token::Uint(p.amount),
            Token::Address(p.recipient),
            Token::Address(p.refund_to),
            Token::B32(p.hash_lock),
            Token::Uint(u128::from(p.timelock)),
            Token::Bytes(memo.to_vec()),
        ],
    )
}

/// `claim(…, preimage)`.
pub fn claim_data(p: &LockParams, preimage: &[u8; 32]) -> Vec<u8> {
    let mut t = fields(p);
    t.push(Token::B32(*preimage));
    encode_call(CLAIM_SIG, &t)
}

/// `refund(…)`.
pub fn refund_data(p: &LockParams) -> Vec<u8> {
    encode_call(REFUND_SIG, &fields(p))
}

/// The id of the lock that `claim(…)` or `refund(…)` with this `data` is for: both begin with the lock's
/// fields. `None` if it is too short for one.
pub(crate) fn called_lock(chain_id: u64, contract: &Address, data: &[u8]) -> Option<[u8; 32]> {
    let fields = data.get(4..4 + 7 * 32)?;
    let mut all = encode(&[Token::Uint(u128::from(chain_id)), Token::Address(*contract)]);
    all.extend_from_slice(fields);
    Some(keccak256(&all))
}

/// The amount of the lock that `claim(…)` or `refund(…)` with this `data` is for.
pub(crate) fn called_amount(data: &[u8]) -> Option<u128> {
    let word = data.get(4 + 32..4 + 2 * 32)?;
    Some(u128::from_be_bytes(word.get(16..)?.try_into().ok()?))
}

/// `release(…)` (the recipient returns the lock early).
pub fn release_data(p: &LockParams) -> Vec<u8> {
    encode_call(RELEASE_SIG, &fields(p))
}

/// `withdraw(token)`: what a failed push credited to the caller, paid to the caller.
pub fn withdraw_data(token: &Address) -> Vec<u8> {
    encode_call(WITHDRAW_SIG, &[Token::Address(*token)])
}

/// `status(id)`.
pub fn status_data(id: &[u8; 32]) -> Vec<u8> {
    encode_call(STATUS_SIG, &[Token::B32(*id)])
}

/// `owed(owner, token)`.
pub fn owed_data(owner: &Address, token: &Address) -> Vec<u8> {
    encode_call(OWED_SIG, &[Token::Address(*owner), Token::Address(*token)])
}

/// ERC-20 `approve(spender, amount)`.
pub fn erc20_approve_data(spender: &Address, amount: u128) -> Vec<u8> {
    encode_call(
        "approve(address,uint256)",
        &[Token::Address(*spender), Token::Uint(amount)],
    )
}

/// ERC-20 `allowance(owner, spender)`.
pub fn erc20_allowance_data(owner: &Address, spender: &Address) -> Vec<u8> {
    encode_call(
        "allowance(address,address)",
        &[Token::Address(*owner), Token::Address(*spender)],
    )
}

/// ERC-20 `balanceOf(owner)`.
pub fn erc20_balance_data(owner: &Address) -> Vec<u8> {
    encode_call("balanceOf(address)", &[Token::Address(*owner)])
}

/// ERC-20 `transfer(to, amount)`.
pub fn erc20_transfer_data(to: &Address, amount: u128) -> Vec<u8> {
    encode_call(
        "transfer(address,uint256)",
        &[Token::Address(*to), Token::Uint(amount)],
    )
}

/// A lock's state in the contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// No such lock.
    None,
    /// Locked: claimable with the preimage, refundable from `timelock`.
    Locked,
    /// Claimed (the preimage is in the `Claimed` event).
    Claimed,
    /// Refunded or released.
    Refunded,
}

impl Status {
    /// From `status(id)`'s return word.
    pub fn from_word(w: &[u8]) -> Result<Self> {
        match word_u128(w)? {
            0 => Ok(Self::None),
            1 => Ok(Self::Locked),
            2 => Ok(Self::Claimed),
            3 => Ok(Self::Refunded),
            v => Err(SwapError::Decode(format!("status {v}"))),
        }
    }
}

/// A `Locked` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedEvent {
    /// The lock's id (as the contract computed it).
    pub id: [u8; 32],
    /// Its fields.
    pub params: LockParams,
    /// The memo.
    pub memo: Vec<u8>,
    /// The emitting contract.
    pub contract: Address,
    /// Its block.
    pub block_number: u64,
    /// Its block's hash.
    pub block_hash: [u8; 32],
    /// Its transaction.
    pub tx_hash: [u8; 32],
}

impl LockedEvent {
    /// Whether the id the contract emitted is the one its fields give on `chain_id`.
    pub fn id_rebuilds(&self, chain_id: u64) -> bool {
        lock_id(chain_id, &self.contract, &self.params) == self.id
    }
}

/// A `Locked` log, decoded strictly (exact topics, exact data length, a memo of at most
/// [`MAX_MEMO`] bytes).
pub fn parse_locked(log: &Log) -> Option<LockedEvent> {
    let [topic, id, hash_lock, recipient] = log.topics.as_slice() else {
        return None;
    };
    if *topic != LOCKED_TOPIC {
        return None;
    }
    let d = &log.data;
    let memo = read_bytes(d, 4, MAX_MEMO).ok()?;
    let expected = 6usize
        .checked_mul(32)?
        .checked_add(memo.len().div_ceil(32).checked_mul(32)?)?;
    if d.len() != expected || word_u64(word(d, 4).ok()?).ok()? != 160 {
        return None;
    }
    let params = LockParams {
        token: word_address(word(d, 0).ok()?).ok()?,
        amount: word_u128(word(d, 1).ok()?).ok()?,
        recipient: word_address(recipient).ok()?,
        refund_to: word_address(word(d, 2).ok()?).ok()?,
        hash_lock: *hash_lock,
        timelock: word_u64(word(d, 3).ok()?).ok()?,
        memo_hash: memo_hash(&memo),
    };
    Some(LockedEvent {
        id: *id,
        params,
        memo,
        contract: log.address,
        block_number: log.block_number,
        block_hash: log.block_hash,
        tx_hash: log.tx_hash,
    })
}

/// A `Claimed` log: the id and the preimage.
pub fn parse_claimed(log: &Log) -> Option<([u8; 32], [u8; 32])> {
    let [topic, id] = log.topics.as_slice() else {
        return None;
    };
    if *topic != CLAIMED_TOPIC || log.data.len() != 32 {
        return None;
    }
    Some((*id, log.data.as_slice().try_into().ok()?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::eth::abi::{Token, encode};

    const H: &str = "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925";
    const CONTRACT: [u8; 20] = [
        0x5f, 0xbd, 0xb2, 0x31, 0x56, 0x78, 0xaf, 0xec, 0xb3, 0x67, 0xf0, 0x32, 0xd9, 0x3f, 0x64,
        0x2f, 0x64, 0x18, 0x0a, 0xa3,
    ];

    fn params() -> LockParams {
        LockParams {
            token: [0; 20],
            amount: 1_000_000_000_000_000_000,
            recipient: crate::eth::keys::parse_address(
                "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf",
            )
            .unwrap(),
            refund_to: [0x22; 20],
            hash_lock: hex::decode(H).unwrap().try_into().unwrap(),
            timelock: 1_800_000_000,
            memo_hash: memo_hash(&[]),
        }
    }

    #[test]
    fn lock_id_matches_solidity() {
        // `cast keccak (cast abi-encode "f(uint256,address,address,uint256,address,address,
        // bytes32,uint256,bytes32)" 31337 <contract> 0x0 1e18 0x7E5F… 0x2222… H 1800000000
        // keccak(0x))`: SwapLock's `keccak256(abi.encode(block.chainid, address(this), …))`.
        assert_eq!(
            hex::encode(lock_id(31_337, &CONTRACT, &params())),
            "4058ff0cd3ac2df2a19a8f3a3972139d786cc38c404de9e7f1e88aa329538c8b"
        );
        let mut p = params();
        p.memo_hash = memo_hash(&[1]);
        assert_ne!(
            lock_id(31_337, &CONTRACT, &p),
            lock_id(31_337, &CONTRACT, &params())
        );
        assert_ne!(
            lock_id(1, &CONTRACT, &params()),
            lock_id(31_337, &CONTRACT, &params())
        );
    }

    #[test]
    fn lock_calldata_matches_cast() {
        // `cast calldata "lock(address,uint256,address,address,bytes32,uint256,bytes)" … 0x0102030405`.
        let want = "7359f75a00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000de0b6b3a76400000000000000000000000000007e5f4552091a69125d5dfcb7b8c2659029395bdf000000000000000000000000222222222222222222222222222222222222222266687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925000000000000000000000000000000000000000000000000000000006b49d20000000000000000000000000000000000000000000000000000000000000000e000000000000000000000000000000000000000000000000000000000000000050102030405000000000000000000000000000000000000000000000000000000";
        assert_eq!(hex::encode(lock_data(&params(), &[1, 2, 3, 4, 5])), want);
        let claim = claim_data(&params(), &[0; 32]);
        assert_eq!(&claim[..4], &[0xa2, 0x58, 0x8b, 0x5f]);
        assert_eq!(claim.len(), 4 + 8 * 32);
        assert_eq!(refund_data(&params()).len(), 4 + 7 * 32);
    }

    #[test]
    fn event_topics() {
        assert_eq!(
            hex::encode(LOCKED_TOPIC),
            "0780ee74f6000f5daa85b2e3dab369df27f97980bbaf8fb438f540778a52dcda"
        );
        assert_eq!(
            hex::encode(CLAIMED_TOPIC),
            "38d6042dbdae8e73a7f6afbabd3fbe0873f9f5ed3cd71294591c3908c2e65fee"
        );
        assert_eq!(
            hex::encode(REFUNDED_TOPIC),
            "fe509803c09416b28ff3d8f690c8b0c61462a892c46d5430c8fb20abe472daf0"
        );
        assert_eq!(
            hex::encode(RELEASED_TOPIC),
            "6eec2dd2382427616d4ea7ef183b16091feac4e2e63c8b55f25215f132df8d14"
        );
    }

    fn locked_log(p: &LockParams, memo: &[u8]) -> Log {
        let id = lock_id(31_337, &CONTRACT, p);
        let mut recipient = [0u8; 32];
        recipient[12..].copy_from_slice(&p.recipient);
        Log {
            address: CONTRACT,
            topics: vec![LOCKED_TOPIC, id, p.hash_lock, recipient],
            data: encode(&[
                Token::Address(p.token),
                Token::Uint(p.amount),
                Token::Address(p.refund_to),
                Token::Uint(u128::from(p.timelock)),
                Token::Bytes(memo.to_vec()),
            ]),
            block_number: 7,
            block_hash: [5; 32],
            tx_hash: [6; 32],
            log_index: 0,
        }
    }

    #[test]
    fn a_call_names_its_lock() {
        let p = params();
        let id = Some(lock_id(31_337, &CONTRACT, &p));
        for data in [claim_data(&p, &[9; 32]), refund_data(&p)] {
            assert_eq!(called_lock(31_337, &CONTRACT, &data), id);
            assert_eq!(called_lock(31_337, &CONTRACT, &data[..227]), None);
        }
    }

    #[test]
    fn parse_locked_round_trip() {
        let memo = vec![0x02; 78];
        let mut p = params();
        p.memo_hash = memo_hash(&memo);
        let log = locked_log(&p, &memo);
        let e = parse_locked(&log).unwrap();
        assert_eq!(e.params, p);
        assert_eq!(e.memo, memo);
        assert_eq!(e.id, lock_id(31_337, &CONTRACT, &p));
        assert_eq!(
            (e.block_number, e.block_hash, e.tx_hash),
            (7, [5; 32], [6; 32])
        );
        let mut bad = log.clone();
        bad.topics[0] = CLAIMED_TOPIC;
        assert!(parse_locked(&bad).is_none(), "another event");
        let mut bad = log.clone();
        bad.topics.pop();
        assert!(parse_locked(&bad).is_none(), "missing topic");
        let mut bad = log.clone();
        bad.data.truncate(100);
        assert!(parse_locked(&bad).is_none(), "truncated data");
        let long = vec![1; MAX_MEMO + 1];
        assert!(
            parse_locked(&locked_log(&params(), &long)).is_none(),
            "memo too long"
        );
    }

    #[test]
    fn parse_claimed_event() {
        let log = Log {
            address: CONTRACT,
            topics: vec![CLAIMED_TOPIC, [4; 32]],
            data: vec![9; 32],
            block_number: 1,
            block_hash: [0; 32],
            tx_hash: [0; 32],
            log_index: 0,
        };
        assert_eq!(parse_claimed(&log), Some(([4; 32], [9; 32])));
        let mut bad = log;
        bad.data.push(0);
        assert_eq!(parse_claimed(&bad), None);
    }

    #[test]
    fn status_words() {
        for (v, s) in [
            (0, Status::None),
            (1, Status::Locked),
            (2, Status::Claimed),
            (3, Status::Refunded),
        ] {
            let mut w = [0u8; 32];
            w[31] = v;
            assert_eq!(Status::from_word(&w).unwrap(), s);
        }
        let mut w = [0u8; 32];
        w[31] = 4;
        assert!(Status::from_word(&w).is_err());
    }
}
