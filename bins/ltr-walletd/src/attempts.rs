//! Wallet password guessing (docs/WALLET.md, "Password attempts"): [`PasswordGuard`], kept in
//! `ltr-wallet-api` so the browser wallet counts wrong passwords the same way.

pub use ltr_wallet_api::attempts::*;
