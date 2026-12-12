//! EIP-1559 transactions (type 2): RLP with `alloy-rlp`, signatures with `k256` (RFC 6979,
//! low S, recovery id as the y parity). Access lists are always empty.

use alloy_rlp::{Encodable, Header};
use k256::SecretKey;
use k256::ecdsa::{Signature, SigningKey};

use crate::error::{Result, SwapError};
use crate::eth::keys::address_of_public;
use crate::eth::{Address, keccak256};

/// The type byte of EIP-1559 transactions.
pub const TX_TYPE: u8 = 0x02;

/// An unsigned EIP-1559 transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Eip1559Tx {
    /// EIP-155 chain id.
    pub chain_id: u64,
    /// The sender's nonce.
    pub nonce: u64,
    /// Tip per gas, wei.
    pub max_priority_fee_per_gas: u128,
    /// Fee cap per gas, wei.
    pub max_fee_per_gas: u128,
    /// Gas limit.
    pub gas_limit: u64,
    /// Recipient (`None`: contract creation).
    pub to: Option<Address>,
    /// Wei sent.
    pub value: u128,
    /// Calldata (or init code).
    pub data: Vec<u8>,
}

/// A signed transaction, ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedTx {
    /// `0x02 ‖ rlp([...fields, y_parity, r, s])`.
    pub raw: Vec<u8>,
    /// `keccak256(raw)`.
    pub hash: [u8; 32],
    /// The signer's address.
    pub from: Address,
    /// The nonce.
    pub nonce: u64,
}

impl Eip1559Tx {
    fn encode_fields(&self, out: &mut Vec<u8>) {
        self.chain_id.encode(out);
        self.nonce.encode(out);
        self.max_priority_fee_per_gas.encode(out);
        self.max_fee_per_gas.encode(out);
        self.gas_limit.encode(out);
        match &self.to {
            Some(a) => a.as_slice().encode(out),
            None => out.push(alloy_rlp::EMPTY_STRING_CODE),
        }
        self.value.encode(out);
        self.data.as_slice().encode(out);
        // The access list: always empty.
        out.push(alloy_rlp::EMPTY_LIST_CODE);
    }

    fn envelope(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len().saturating_add(10));
        out.push(TX_TYPE);
        Header {
            list: true,
            payload_length: payload.len(),
        }
        .encode(&mut out);
        out.extend_from_slice(payload);
        out
    }

    /// What the sender signs: `keccak256(0x02 ‖ rlp([chain_id, …, access_list]))`.
    pub fn signing_hash(&self) -> [u8; 32] {
        let mut payload = Vec::with_capacity(self.data.len().saturating_add(120));
        self.encode_fields(&mut payload);
        keccak256(&Self::envelope(&payload))
    }

    /// Sign with `key`.
    pub fn sign(&self, key: &SecretKey) -> Result<SignedTx> {
        let hash = self.signing_hash();
        let (sig, rid): (Signature, _) = SigningKey::from(key).sign_prehash_recoverable(&hash);
        if rid.is_x_reduced() {
            // Probability about 2^-127; Ethereum's y parity cannot express it.
            return Err(SwapError::Key("an unrepresentable signature".into()));
        }
        let (r, s) = sig.split_bytes();
        let mut payload = Vec::with_capacity(self.data.len().saturating_add(190));
        self.encode_fields(&mut payload);
        u8::from(rid.is_y_odd()).encode(&mut payload);
        strip(r.as_slice()).encode(&mut payload);
        strip(s.as_slice()).encode(&mut payload);
        let raw = Self::envelope(&payload);
        Ok(SignedTx {
            hash: keccak256(&raw),
            raw,
            from: address_of_public(&key.public_key()),
            nonce: self.nonce,
        })
    }
}

/// A big-endian integer without leading zero bytes (RLP's canonical scalar).
fn strip(b: &[u8]) -> &[u8] {
    let first = b.iter().position(|x| *x != 0).unwrap_or(b.len());
    b.get(first..).unwrap_or_default()
}

/// The signature and y parity at the end of a signed raw transaction (tests and checks).
pub fn signature_of(raw: &[u8]) -> Result<(Signature, bool)> {
    let bad = || SwapError::Decode("not a signed EIP-1559 transaction".into());
    let (&ty, mut body) = raw.split_first().ok_or_else(bad)?;
    if ty != TX_TYPE {
        return Err(bad());
    }
    let h = Header::decode(&mut body).map_err(|_| bad())?;
    if !h.list || h.payload_length != body.len() {
        return Err(bad());
    }
    let mut items: Vec<&[u8]> = Vec::with_capacity(12);
    while !body.is_empty() {
        let start = body;
        let ih = Header::decode(&mut body).map_err(|_| bad())?;
        let consumed = start.len().saturating_sub(body.len());
        let total = consumed.checked_add(ih.payload_length).ok_or_else(bad)?;
        let item = start.get(..total).ok_or_else(bad)?;
        body = start.get(total..).ok_or_else(bad)?;
        items.push(if ih.list {
            item
        } else {
            item.get(consumed..).ok_or_else(bad)?
        });
    }
    let [.., parity, r, s] = items.as_slice() else {
        return Err(bad());
    };
    let pad = |v: &[u8]| -> Result<[u8; 32]> {
        let mut w = [0u8; 32];
        let off = 32usize.checked_sub(v.len()).ok_or_else(bad)?;
        w.get_mut(off..).ok_or_else(bad)?.copy_from_slice(v);
        Ok(w)
    };
    let sig = Signature::from_scalars(pad(r)?, pad(s)?).map_err(|_| bad())?;
    let odd = match *parity {
        [] => false,
        [1] => true,
        _ => return Err(bad()),
    };
    Ok((sig, odd))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::eth::keys::EthKey;

    fn key() -> SecretKey {
        SecretKey::from_slice(
            &hex::decode("4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318")
                .unwrap(),
        )
        .unwrap()
    }

    /// `cast mktx --private-key 0x4c08… --chain 1 --nonce 7 --gas-limit 90000 --gas-price
    /// 30000000000 --priority-gas-price 1500000000 --value 1000000000000000000 0x1111…1111
    /// 0xa9059cbb` (Foundry 1.10.1).
    const CAST_1: &str = "02f87801078459682f008506fc23ac0083015f90941111111111111111111111111111111111111111880de0b6b3a764000084a9059cbbc080a0d58e3cf96407523c88ebbd56193ba77215241b9dc3b282ee77f63195fb3df75aa070334ac1b7bdde404135d1bc36707fbb13665075e1d7acd14fed584309dbfa41";
    /// The same tool: `--chain 31337 --nonce 0 --gas-limit 21000 --gas-price 2000000000
    /// --priority-gas-price 1000000000 0x2222…2222`.
    const CAST_2: &str = "02f86c827a6980843b9aca0084773594008252089422222222222222222222222222222222222222228080c080a08068a7ec3dfc03b7146ca3a41a03ab55049e13a022f91955ea17c354f3a7025ea059e4b400d6260f9a1513e46caca0fbb914fbc5bd59d33f24df06bdbb7d661e37";

    #[test]
    fn eip1559_matches_cast() {
        let tx = Eip1559Tx {
            chain_id: 1,
            nonce: 7,
            max_priority_fee_per_gas: 1_500_000_000,
            max_fee_per_gas: 30_000_000_000,
            gas_limit: 90_000,
            to: Some([0x11; 20]),
            value: 1_000_000_000_000_000_000,
            data: vec![0xa9, 0x05, 0x9c, 0xbb],
        };
        let s = tx.sign(&key()).unwrap();
        assert_eq!(hex::encode(&s.raw), CAST_1);
        assert_eq!(s.hash, keccak256(&s.raw));
        assert_eq!(s.from, EthKey::new(key()).address());
        assert_eq!(s.nonce, 7);
        let tx = Eip1559Tx {
            chain_id: 31_337,
            nonce: 0,
            max_priority_fee_per_gas: 1_000_000_000,
            max_fee_per_gas: 2_000_000_000,
            gas_limit: 21_000,
            to: Some([0x22; 20]),
            value: 0,
            data: Vec::new(),
        };
        assert_eq!(hex::encode(tx.sign(&key()).unwrap().raw), CAST_2);
    }

    #[test]
    fn signature_recovers_the_sender() {
        let tx = Eip1559Tx {
            chain_id: 31_337,
            nonce: 3,
            max_priority_fee_per_gas: 1,
            max_fee_per_gas: 2,
            gas_limit: 50_000,
            to: None,
            value: 0,
            data: vec![0x60, 0x00],
        };
        let s = tx.sign(&key()).unwrap();
        let (sig, parity) = signature_of(&s.raw).unwrap();
        let rid = k256::ecdsa::RecoveryId::new(parity, false);
        let vk =
            k256::ecdsa::VerifyingKey::recover_from_prehash(&tx.signing_hash(), &sig, rid).unwrap();
        assert_eq!(address_of_public(&k256::PublicKey::from(vk)), s.from);
        assert_eq!(sig.normalize_s(), sig, "low s");
    }

    #[test]
    fn contract_creation_has_an_empty_to() {
        let tx = Eip1559Tx {
            chain_id: 31_337,
            nonce: 0,
            max_priority_fee_per_gas: 1,
            max_fee_per_gas: 2,
            gas_limit: 21_000,
            to: None,
            value: 0,
            data: Vec::new(),
        };
        // 0x02, a two-byte list header (the signed payload is over 55 bytes), chain id 0x827a69,
        // nonce 0x80, fees 0x01 0x02, gas 0x825208, then `to`: the empty string 0x80.
        let raw = tx.sign(&key()).unwrap().raw;
        assert_eq!(&raw[1..3], &[0xf8, u8::try_from(raw.len() - 3).unwrap()]);
        assert_eq!(
            &raw[3..12],
            &[0x82, 0x7a, 0x69, 0x80, 0x01, 0x02, 0x82, 0x52, 0x08]
        );
        assert_eq!(raw[12], 0x80);
    }
}
