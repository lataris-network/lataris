//! `sendstamp`: a file stamp (docs/WALLET.md, "File stamps"). The caller hashes the file
//! (`ltr_primitives::stamp`) and gives only the digest; the wallet pays the fee of a transaction
//! whose one other output is the stamp's data carrier, signed and sent like a payment: the same
//! unlock, fee cap, coin control and `request_id` as `sendmany`.

use std::sync::Mutex;

use ltr_json::error::{INVALID_PARAMETER, RpcError};
use ltr_json::json::put_amount;
use ltr_primitives::Amount;
use ltr_primitives::stamp::{self, Hash256};
use ltr_wallet::{Wallet, WalletError, WalletKind};
use serde_json::json;

use super::{
    Params, PaymentRequest, R, WALLET_ERROR, broadcast_payment, control, fee_rate, lock, wallet_err,
};
use crate::host::Host;

/// The stamp digest at position `i` (`digest`): 64 hex characters.
fn digest_param(p: &Params<'_>, i: usize) -> Result<Hash256, RpcError> {
    p.str(i, "digest")?.parse().map_err(|_| {
        RpcError::new(
            INVALID_PARAMETER,
            "digest must be 64 hex characters: the file's stamp digest (ltr-wallet-cli stamp \
             computes it)",
        )
        .with_reason("invalid_digest")
    })
}

/// `sendstamp` (`digest`, `fee_rate`?, then the spending options of `sendmany`, then
/// `request_id`), with the send lock held.
pub(super) fn send(
    svc: &dyn Host,
    w: &Mutex<Wallet>,
    p: &Params<'_>,
    request: Option<&PaymentRequest>,
) -> R {
    let digest = digest_param(p, 0)?;
    let rate = fee_rate(svc, p.opt_u64(1, "fee_rate")?);
    let spend = control::Spend::parse(p, 2)?;
    let tx = {
        let mut g = lock(w);
        if g.kind() != WalletKind::Hd {
            return Err(RpcError::new(
                WALLET_ERROR,
                "this wallet cannot sign alone: a stamp is sent from a wallet that holds its keys",
            ));
        }
        if g.is_locked() {
            return Err(wallet_err(&WalletError::Locked));
        }
        let mut f = g
            .create_stamp_pslt(&digest, rate, &spend.options)
            .map_err(|e| wallet_err(&e))?;
        g.sign_pslt_with(&mut f, spend.options.limits.is_none())
            .map_err(|e| wallet_err(&e))?;
        let tx = f.finalize().map_err(|e| wallet_err(&e))?;
        if let Some(r) = request {
            r.record(&mut g, &tx)?;
        }
        tx
    };
    let txid = broadcast_payment(svc, w, &tx, request)?;
    let fee = lock(w)
        .history()
        .into_iter()
        .find(|s| s.txid == txid)
        .and_then(|s| s.fee)
        .unwrap_or(Amount::ZERO);
    let vout = stamp::first_in(&tx).map(|(n, _)| n);
    let mut v = json!({
        "txid": txid.to_string(),
        "digest": digest.to_string(),
        "payload": hex::encode(stamp::payload(&digest)),
        "vout": vout,
        "vsize": tx.vsize(),
        "fee_rate": rate,
    });
    put_amount(&mut v, "fee", fee);
    Ok(v)
}
