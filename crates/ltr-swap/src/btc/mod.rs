//! The Bitcoin side: transactions, scripts, BIP143 signing, addresses.

pub mod address;
pub mod build;
pub mod esplora;
pub mod fees;
pub mod proof;
pub mod quorum;
pub mod rpc;
pub mod script;
pub mod sighash;
pub mod sign;
pub mod source;
pub mod tx;

#[cfg(any(test, feature = "sim"))]
pub mod sim;

pub use script::HtlcParams;
pub use tx::{OutPoint, Tx, TxIn, TxOut};

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use crate::bip32::{ChildNumber, ExtendedPrivKey};

    #[test]
    fn bip84_vector_account0() {
        // BIP84: "abandon … about" (BIP39 seed below), m/84'/0'/0'/0/0 and m/84'/0'/0'/1/0.
        let seed = hex::decode(
            "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4",
        )
        .unwrap();
        let m = ExtendedPrivKey::master(&seed).unwrap();
        let acct = [
            ChildNumber::Hardened(84),
            ChildNumber::Hardened(0),
            ChildNumber::Hardened(0),
        ];
        let addr = |chain: u32| {
            let k = m
                .derive(&acct)
                .unwrap()
                .derive(&[ChildNumber::Normal(chain), ChildNumber::Normal(0)])
                .unwrap();
            super::address::from_script(
                &super::script::p2wpkh(&k.public_key()),
                crate::net::BtcNetwork::Main,
            )
            .unwrap()
        };
        assert_eq!(addr(0), "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu");
        assert_eq!(addr(1), "bc1q8c6fshw2dlwun7ekn9qwf37cu2rn755upcp6el");
    }
}
