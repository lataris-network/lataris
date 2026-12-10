//! Signing a message with the key of one of the wallet's addresses ([WAL-11]).

use ltr_primitives::lock::p2pqh_program;

use super::{Wallet, WalletKind};
use crate::derive::derive_key;
use crate::error::{Result, WalletError};
use crate::message::{self, MessageProof};

impl Wallet {
    /// Sign `message` with the key of `address`, one of this single-key wallet's P2PQH
    /// addresses ([WAL-11]); the wallet must be unlocked. Signing is hedged (randomised), so two
    /// signatures of one message differ; both verify. The proof carries the address's public key,
    /// which an address alone keeps hidden until its coins are spent.
    pub fn sign_message(&mut self, address: &str, text: &str) -> Result<MessageProof> {
        match self.kind {
            WalletKind::Hd => {}
            WalletKind::WatchOnly => return Err(WalletError::WatchOnly),
            WalletKind::Multisig => {
                return Err(WalletError::Invalid(
                    "a multisig address has no single key to sign a message with".into(),
                ));
            }
        }
        let program = message::p2pqh_address_program(self.network(), address)?;
        let path = self
            .keys
            .get(&program)
            .and_then(|e| e.path)
            .ok_or_else(|| {
                WalletError::Invalid(format!("{address} is not an address of this wallet"))
            })?;
        let seed = self.seed().ok_or(WalletError::Locked)?;
        let key = derive_key(&seed, &path);
        if *p2pqh_program(&key.public_key()).as_bytes() != program {
            return Err(WalletError::Invalid(format!(
                "the key at {path} does not match {address}"
            )));
        }
        message::sign_with_key(&key, self.network(), text, false)
    }
}
