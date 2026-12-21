//! Coin control, labels, the fee cap and dust warning, the recovery card ([WAL-9]) and the
//! animated-QR PSLT transport ([WAL-10]): docs/WALLET.md and docs/RPC.md.

use ltr_json::error::{INVALID_PARAMETER, RpcError};
use ltr_json::json::put_amount;
use ltr_primitives::{Address, Amount, OutPoint};
use ltr_wallet::fees::{self, FeeLimits};
use ltr_wallet::frames::{self, DEFAULT_FRAME_BYTES, MAX_FRAME_BYTES, MAX_FRAMES};
use ltr_wallet::labels::{self, LabelRef, outpoint_string, parse_outpoint};
use ltr_wallet::{CoinControl, Pslt, SpendOptions, WalletKind};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{
    Params, R, WALLET_UNECONOMIC_OUTPUT, active_versions, fee_rate, lock, required, wallet_err,
};
use crate::host::Host;

/// How a payment is built: which coins, the fee cap, and whether an uneconomic output was
/// confirmed. Read from the parameters that follow a method's own, from position `at`:
/// `inputs`, `add_inputs`, `allow_uneconomic`, `allow_high_fee`, `max_fee_rate`, `max_fee`,
/// `include_savings`.
pub(super) struct Spend {
    pub(super) options: SpendOptions,
    pub(super) allow_uneconomic: bool,
}

/// `["<txid>:<vout>", …]` or `[{"txid", "vout"}, …]`.
fn coin_list(v: Option<&Value>, name: &str) -> Result<Vec<OutPoint>, RpcError> {
    let Some(v) = v else {
        return Ok(Vec::new());
    };
    let list = v
        .as_array()
        .ok_or_else(|| RpcError::params(format!("{name} must be a list of \"<txid>:<vout>\"")))?;
    if list.len() > 1_000 {
        return Err(RpcError::params(format!("{name}: at most 1,000 coins")));
    }
    list.iter()
        .map(|c| {
            let text = match c {
                Value::String(s) => s.clone(),
                Value::Object(o) => match (
                    o.get("txid").and_then(Value::as_str),
                    o.get("vout").and_then(Value::as_u64),
                ) {
                    (Some(t), Some(n)) => format!("{t}:{n}"),
                    _ => return Err(RpcError::params(format!("{name}: {{\"txid\", \"vout\"}}"))),
                },
                _ => {
                    return Err(RpcError::params(format!(
                        "{name} must be a list of \"<txid>:<vout>\""
                    )));
                }
            };
            parse_outpoint(&text).map_err(|e| wallet_err(&e))
        })
        .collect()
}

/// The fee cap a method applies, from `allow_high_fee`, `max_fee_rate` and `max_fee` at positions
/// `at`, `at + 1` and `at + 2` (or by name): the default, raised or lowered for this call, or
/// lifted (`None`, `allow_high_fee`). Lifting and setting at once is refused as ambiguous.
pub(super) fn fee_limits(p: &Params<'_>, at: usize) -> Result<Option<FeeLimits>, RpcError> {
    let allow_high_fee = p.opt_bool(at, "allow_high_fee")?.unwrap_or(false);
    let defaults = FeeLimits::default();
    let max_fee_rate = p.opt_u64(at + 1, "max_fee_rate")?;
    let max_fee = p
        .get(at + 2, "max_fee")
        .map(|v| super::parse_amount(v, "max_fee"))
        .transpose()?;
    if allow_high_fee {
        if max_fee_rate.is_some() || max_fee.is_some() {
            return Err(RpcError::params(
                "allow_high_fee lifts the fee cap: do not also set max_fee_rate or max_fee",
            ));
        }
        return Ok(None);
    }
    FeeLimits::new(
        max_fee_rate.unwrap_or(defaults.max_fee_rate),
        max_fee.unwrap_or(defaults.max_fee),
    )
    .map(Some)
    .map_err(|e| wallet_err(&e))
}

impl Spend {
    pub(super) fn parse(p: &Params<'_>, at: usize) -> Result<Self, RpcError> {
        let inputs = coin_list(p.get(at, "inputs"), "inputs")?;
        let add_inputs = p
            .opt_bool(at + 1, "add_inputs")?
            .unwrap_or(inputs.is_empty());
        let allow_uneconomic = p.opt_bool(at + 2, "allow_uneconomic")?.unwrap_or(false);
        let limits = fee_limits(p, at + 3)?;
        let include_savings = p.opt_bool(at + 6, "include_savings")?.unwrap_or(false);
        Ok(Self {
            options: SpendOptions {
                coins: CoinControl {
                    inputs,
                    spend_only: !add_inputs,
                },
                limits,
                include_savings,
            },
            allow_uneconomic,
        })
    }

    /// Refuse, unless confirmed, a payment output worth less than spending it later costs: at
    /// the node's current estimate, or at the payment's own `rate` when that is higher
    /// ([`fees::is_uneconomic`]).
    pub(super) fn check_dust(
        &self,
        svc: &dyn Host,
        outs: &[(Address, Amount)],
        rate: u64,
    ) -> Result<(), RpcError> {
        if self.allow_uneconomic {
            return Ok(());
        }
        let rate = fee_rate(svc, None).max(rate);
        if let Some((a, v)) = outs.iter().find(|(_, v)| fees::is_uneconomic(*v, rate)) {
            return Err(RpcError::new(
                WALLET_UNECONOMIC_OUTPUT,
                format!(
                    "the payment of {v} LTR to {a} is worth less than the {} units it would cost \
                     to spend later at {rate} units/vB (the current fee estimate, or this \
                     payment's own rate if higher); confirm to send it anyway (allow_uneconomic)",
                    fees::spend_cost(rate)
                ),
            )
            .with_reason("uneconomic_output")
            .with_data(
                "spend_cost_units",
                serde_json::json!(fees::spend_cost(rate)),
            )
            .with_data("fee_rate", serde_json::json!(rate)));
        }
        Ok(())
    }
}

/// What spending one P2PQH output costs at the node's normal estimate, and the fee cap.
pub(super) fn spend_cost_json(svc: &dyn Host, v: &mut Value) {
    let rate = fee_rate(svc, None);
    let mut cost = json!({
        "fee_rate": rate,
        "input_weight": fees::p2pqh_input_weight(),
    });
    put_amount(
        &mut cost,
        "amount",
        Amount::from_units(fees::spend_cost(rate)),
    );
    super::set(v, "spend_cost", cost);
    let d = FeeLimits::default();
    let mut cap = json!({ "max_fee_rate": d.max_fee_rate });
    put_amount(&mut cap, "max_fee", d.max_fee);
    super::set(v, "fee_cap", cap);
}

/// `freezecoins` / `unfreezecoins` (`coins`).
pub(super) fn set_frozen(svc: &dyn Host, p: &Params<'_>, frozen: bool) -> R {
    let coins = coin_list(p.get(0, "coins"), "coins")?;
    if coins.is_empty() {
        return Err(RpcError::params(
            "coins: name at least one \"<txid>:<vout>\"",
        ));
    }
    let w = required(svc)?;
    let mut g = lock(&w);
    g.set_frozen(&coins, frozen).map_err(|e| wallet_err(&e))?;
    Ok(json!({ "frozen": g.frozen().iter().map(outpoint_string).collect::<Vec<_>>() }))
}

/// `setlabel` (`ref`: an address, a txid or `<txid>:<vout>`; `label`, empty to clear). The
/// first parameter is also read under its older name, `address`.
pub(super) fn set_label(svc: &dyn Host, p: &Params<'_>) -> R {
    let reference = match p.opt_str(0, "ref")? {
        Some(r) => r,
        None => p.str(0, "address")?,
    };
    let label = p.str(1, "label")?;
    let target = LabelRef::parse_active(reference, svc.network(), active_versions(svc))
        .map_err(|e| wallet_err(&e))?;
    let w = required(svc)?;
    lock(&w)
        .set_label_of(target, label)
        .map_err(|e| wallet_err(&e))?;
    Ok(Value::Null)
}

/// `exportlabels`: every label as BIP-329 JSON Lines (one string).
pub(super) fn export_labels(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let records = lock(&w).export_labels();
    Ok(json!(labels::to_jsonl(&records)))
}

/// `importlabels` (`jsonl`, `include_contacts`?): checked as a whole, then applied in one
/// commit. Labels of addresses that are not the wallet's own (address-book entries) are applied
/// only with `include_contacts`; otherwise they are listed in `held_back`, unapplied.
pub(super) fn import_labels(svc: &dyn Host, p: &Params<'_>) -> R {
    let text = p.str(0, "jsonl")?;
    let include_contacts = p.opt_bool(1, "include_contacts")?.unwrap_or(false);
    let file = labels::parse_jsonl_active(text, svc.network(), active_versions(svc))
        .map_err(|e| wallet_err(&e))?;
    let w = required(svc)?;
    let r = lock(&w)
        .import_labels(&file, include_contacts)
        .map_err(|e| wallet_err(&e))?;
    let held_back: Vec<Value> = r
        .held_back
        .iter()
        .map(|c| json!({ "address": c.address, "label": c.label, "current": c.current }))
        .collect();
    Ok(json!({
        "addresses": r.addresses,
        "contacts": r.contacts,
        "held_back": held_back,
        "transactions": r.transactions,
        "outputs": r.outputs,
        "frozen": r.frozen,
        "skipped": r.skipped,
    }))
}

/// `getrecoverycard` ([WAL-9]): the non-secret fields of a recovery card. Never the words.
pub(super) fn recovery_card(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    if g.kind() != WalletKind::Hd {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "only a single-key wallet with recovery words has a recovery card",
        ));
    }
    let net = svc.network();
    Ok(json!({
        "network": net.name(),
        "words": ltr_wallet::mnemonic::WORDS,
        "scheme": "BIP39 English, 24 words (SPEC [WAL-1]); hardened ML-DSA-65 derivation (SPEC [WAL-2])",
        "derivation": format!(
            "m/204'/{}'/0'/change'/index'",
            ltr_wallet::derive::coin_type(net)
        ),
        "wallet_file_version": 1,
        "software": format!("ltr-walletd {}", env!("CARGO_PKG_VERSION")),
        "created": g.created(),
        "birth_height": g.birth_height(),
        "self_test_address": g.self_test_address().map(|a| a.to_string()),
        "self_test_path": format!("m/204'/{}'/0'/0'/0'", ltr_wallet::derive::coin_type(net)),
    }))
}

/// `testrestore` (`words`, `passphrase`?): the receive address at index 0 the words give, and
/// whether it is this wallet's self-test address. In place of `words`, `shares` (positionally a
/// list): split recovery words that restore them ([WAL-16]). The words are only used for this:
/// not kept, not imported. Refused (-8) for a wallet without one (multisig, watch-only), as
/// `getrecoverycard` is.
pub(super) fn test_restore(svc: &dyn Host, p: &Params<'_>) -> R {
    // Well-formed words (or sheets) are checked before the wallet is touched.
    let mnemonic = super::sheets::words_or_sheets(p, 0, "words")?
        .ok_or_else(|| RpcError::params("missing parameter: words (or shares)"))?;
    let passphrase = Zeroizing::new(p.opt_str(1, "passphrase")?.unwrap_or("").to_owned());
    let w = required(svc)?;
    let mut g = lock(&w);
    let (address, matches) = g
        .test_restore_mnemonic(&mnemonic, &passphrase)
        .map_err(|e| wallet_err(&e))?;
    if matches {
        // For the health check's backup reminder (docs/WALLET.md, "Wallet health").
        g.record_backup_verified(ltr_wallet::wallet::now())
            .map_err(|e| wallet_err(&e))?;
    }
    Ok(json!({ "address": address.to_string(), "matches": matches }))
}

/// `encodepsltframes` (`pslt`, `frame_bytes`?): the frames of an animated QR code ([WAL-10]).
pub(super) fn encode_frames(p: &Params<'_>) -> R {
    let f = Pslt::from_base64(p.str(0, "pslt")?).map_err(|e| wallet_err(&e))?;
    let size = p
        .opt_u64(1, "frame_bytes")?
        .map_or(Ok(DEFAULT_FRAME_BYTES), usize::try_from)
        .map_err(|_| RpcError::params(format!("frame_bytes must be 1..={MAX_FRAME_BYTES}")))?;
    let list = frames::pslt_frames(&f, size).map_err(|e| wallet_err(&e))?;
    Ok(json!({ "frames": list }))
}

/// `decodepsltframes` (`frames`): the PSLT the frames carry, in any order, copies ignored.
pub(super) fn decode_frames(p: &Params<'_>) -> R {
    let list = p
        .get(0, "frames")
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::params("frames must be a list of LTRP/… texts"))?;
    // Copies are allowed, so a few more texts than frames.
    if list.len() > 2 * MAX_FRAMES {
        return Err(RpcError::params("too many frames"));
    }
    let texts = list
        .iter()
        .map(|v| {
            v.as_str()
                .ok_or_else(|| RpcError::params("each frame is a text"))
        })
        .collect::<Result<Vec<&str>, _>>()?;
    let f = frames::pslt_from_frames(texts).map_err(|e| wallet_err(&e))?;
    Ok(json!({ "pslt": f.to_base64() }))
}
