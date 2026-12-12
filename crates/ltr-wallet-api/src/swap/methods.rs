//! The swap methods (docs/WALLET.md, "Swaps") over a [`SwapRuntime`].

use ltr_json::Params;
use ltr_json::error::RpcError;
use ltr_swap::terms::{Direction, Signed};
use serde_json::Value;

use super::runtime::{SwapRuntime, rpc_err};
use crate::methods::R;

/// A direction of `getswapquotes`: a Bitcoin pair's, or an Ethereum pair's.
enum AnyDirection {
    Bitcoin(Direction),
    Ethereum(ltr_swap::eth::terms::EvmPair),
}

fn direction(p: &Params<'_>) -> Result<AnyDirection, RpcError> {
    match p.str(0, "direction")? {
        "sell_ltr_for_btc" => Ok(AnyDirection::Bitcoin(Direction::SellLtrForBtc)),
        "sell_btc_for_ltr" => Ok(AnyDirection::Bitcoin(Direction::SellBtcForLtr)),
        other => super::evm::pair_of(other).map(AnyDirection::Ethereum).ok_or_else(|| {
            RpcError::params(format!(
                "direction must be one of sell_ltr_for_btc, sell_btc_for_ltr, sell_ltr_for_eth, \
                 sell_eth_for_ltr, sell_ltr_for_usdc, sell_usdc_for_ltr; not {other:?}"
            ))
        }),
    }
}

/// Run swap method `method`.
pub fn call(rt: &SwapRuntime, method: &str, params: &Value) -> R {
    let p = Params(params);
    match method {
        "getswapinfo" => Ok(rt.info()),
        "getswapquotes" => match direction(&p)? {
            AnyDirection::Bitcoin(d) => {
                let amount = p.amount(1, "amount")?;
                rt.quotes(d, amount.units()).map_err(|e| rpc_err(&e))
            }
            AnyDirection::Ethereum(pair) => {
                let text = match p.get(1, "amount") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err(RpcError::params("amount must be given as decimal text")),
                };
                let amount = super::evm::parse_amount(pair, &text)?;
                rt.quotes_evm(pair, amount).map_err(|e| rpc_err(&e))
            }
        },
        "startswap" => {
            let quote: Signed = p
                .get(0, "quote")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .ok_or_else(|| {
                    RpcError::params("quote must be a quote as getswapquotes gave it")
                })?;
            let url = p.str(1, "maker_url")?;
            let address = p.opt_str(2, "btc_address")?;
            let eth = p.opt_str(3, "eth_address")?;
            rt.start(&quote, url, address, eth).map_err(|e| rpc_err(&e))
        }
        "getswap" => rt.swap(p.str(0, "id")?),
        "listswaps" => rt.list().map_err(|e| rpc_err(&e)),
        "cancelswap" => rt.cancel(p.str(0, "id")?),
        "refundswap" => rt.refund_now(p.str(0, "id")?),
        "restoreswaps" => rt.restore().map_err(|e| rpc_err(&e)),
        "addswapmaker" => rt
            .add_maker(p.str(0, "url")?, p.opt_str(1, "name")?)
            .map_err(|e| rpc_err(&e)),
        "removeswapmaker" => {
            rt.remove_maker(p.str(0, "url")?).map_err(|e| rpc_err(&e))?;
            Ok(Value::Null)
        }
        _ => Err(RpcError::new(
            ltr_json::error::METHOD_NOT_FOUND,
            format!("no swap method {method}"),
        )),
    }
}
