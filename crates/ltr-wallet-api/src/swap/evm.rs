//! The Ethereum pairs in the apps (docs/SWAPS.md, "Ethereum pairs"): ETH and USDC against LTR,
//! through the engine of Ethereum pairs ([`EvmEngine`]) beside the Bitcoin pairs' engine, with
//! the same wallet, Lataris node, index counter, keys by lock state and step lock.
//!
//! - **Chain access.** At least two independent JSON-RPC operators and the pinned `SwapLock`
//!   deployment ([`EthereumSources`]); without both the pairs show as unavailable. The engine is
//!   built once the operators answer (chain id and code hash checked), and tried again while
//!   they do not.
//! - **Amounts.** The screens get every amount as an exact decimal string, and as `_units` with 8
//!   decimals as for LTR and BTC (wei / 10^10 for ETH, USDC base units × 100): what JavaScript
//!   numbers hold exactly. Signed quotes carry the exact amounts.
//! - **The user's Ethereum address.** The claim pays the swap's own address (`m/44'/60'/7'/0/n`);
//!   once the swap ends, what that address holds is sent on to the address the user gave at the
//!   start (the claimed coins, a refund, the unspent gas).

use std::sync::Arc;

use ltr_json::error::RpcError;
use ltr_swap::chain::ChainId;
use ltr_swap::eth::contract::{APPROVE_GAS, CLAIM_GAS, LOCK_GAS_ETH, LOCK_GAS_TOKEN, REFUND_GAS};
use ltr_swap::eth::engine::{EvmEngine, EvmEngineParts, GAS_SHOWN_FACTOR, GasNeed};
use ltr_swap::eth::keys::{EthKeys, parse_address, to_checksum};
use ltr_swap::eth::protocol::{EvmMakerApi, EvmMakerClient, EvmQuoteRequest};
use ltr_swap::eth::quorum::EthQuorum;
use ltr_swap::eth::record::{EthTxKind, EvmSwapRecord};
use ltr_swap::eth::rpc::{EthRpc, EthSource};
use ltr_swap::eth::terms::{EvmDirection, EvmPair, EvmQuote, EvmTerms, TIMEOUTS_EVM};
use ltr_swap::eth::{Asset, ZERO_ADDRESS};
use ltr_swap::http::Http;
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::{LatarisChain, NodeTreeRules};
use ltr_swap::record::{Role, State};
use ltr_swap::terms::Signed;
use ltr_swap::{Result, SwapError};
use serde_json::{Value, json};

use super::config::evm_network_for;
use super::quotes::{self, Maker};
use super::runtime::{Live, SwapRuntime, rpc_err};
use super::status::{attention_code, fees_json, step_of};

/// Decimals of the `_units` the screens get (as LTR and BTC).
const SHOWN_DECIMALS: u32 = 8;

/// The asset of a pair's other side, as the screens name it.
pub const fn asset_name(a: Asset) -> &'static str {
    a.symbol()
}

/// The direction's name in the methods: `sell_ltr_for_eth`, `sell_usdc_for_ltr`, …
pub const fn direction_name(p: EvmPair) -> &'static str {
    match (p.direction, p.asset) {
        (EvmDirection::SellLtr, Asset::Eth) => "sell_ltr_for_eth",
        (EvmDirection::BuyLtr, Asset::Eth) => "sell_eth_for_ltr",
        (EvmDirection::SellLtr, Asset::Usdc) => "sell_ltr_for_usdc",
        (EvmDirection::BuyLtr, Asset::Usdc) => "sell_usdc_for_ltr",
        (EvmDirection::SellLtr, Asset::Usdt) => "sell_ltr_for_usdt",
        (EvmDirection::BuyLtr, Asset::Usdt) => "sell_usdt_for_ltr",
    }
}

/// The pair a direction's name stands for (USDT is never offered: main only).
pub fn pair_of(name: &str) -> Option<EvmPair> {
    let (asset, direction) = match name {
        "sell_ltr_for_eth" => (Asset::Eth, EvmDirection::SellLtr),
        "sell_eth_for_ltr" => (Asset::Eth, EvmDirection::BuyLtr),
        "sell_ltr_for_usdc" => (Asset::Usdc, EvmDirection::SellLtr),
        "sell_usdc_for_ltr" => (Asset::Usdc, EvmDirection::BuyLtr),
        _ => return None,
    };
    Some(EvmPair { asset, direction })
}

/// `base` units with `decimals` decimals as exact decimal text (`"0.015"`).
pub fn decimal(base: u128, decimals: u32) -> String {
    let scale = 10u128.pow(decimals);
    let whole = base / scale;
    let frac = format!("{:0>width$}", base % scale, width = decimals as usize);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{frac}")
    }
}

/// Decimal text with at most `decimals` decimals as base units (no sign, no exponent, above 0).
pub fn parse_decimal(text: &str, decimals: u32) -> Option<u128> {
    let text = text.trim();
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if (whole.is_empty() && frac.is_empty())
        || !whole.chars().all(|c| c.is_ascii_digit())
        || !frac.chars().all(|c| c.is_ascii_digit())
        || frac.len() > decimals as usize
    {
        return None;
    }
    let w: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let f: u128 = if frac.is_empty() {
        0
    } else {
        format!("{frac:0<width$}", width = decimals as usize)
            .parse()
            .ok()?
    };
    let units = w.checked_mul(10u128.pow(decimals))?.checked_add(f)?;
    (units > 0).then_some(units)
}

/// `base` units of an asset with `decimals` decimals as 8-decimal units for the screens
/// (rounded down; saturating).
pub fn shown_units(base: u128, decimals: u32) -> u64 {
    let v = if decimals >= SHOWN_DECIMALS {
        base / 10u128.pow(decimals - SHOWN_DECIMALS)
    } else {
        base.saturating_mul(10u128.pow(SHOWN_DECIMALS - decimals))
    };
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// Put `key` (exact decimal text) and `key_units` (8 decimals) into `v`.
fn put(v: &mut Value, key: &str, base: u128, decimals: u32) {
    if let Some(o) = v.as_object_mut() {
        o.insert(key.to_owned(), json!(decimal(base, decimals)));
        o.insert(format!("{key}_units"), json!(shown_units(base, decimals)));
    }
}

/// LTR units per one whole unit of the other asset, from two amounts (rounded).
fn ltr_per(ltr: u128, other: u128, decimals: u32) -> u128 {
    if other == 0 {
        return 0;
    }
    ltr.saturating_mul(10u128.pow(decimals))
        .saturating_mul(2)
        .saturating_add(other)
        / other.saturating_mul(2)
}

/// The fees around one Ethereum-pair quote: what the wallet pays on the side it locks, on the
/// side it claims, and the ETH its swap address must hold for gas when the coins are a token
/// (the gas cannot be taken from them). In the asset of each side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvmFees {
    /// On the side the wallet locks (LTR units, or wei when it locks ETH).
    pub pay: u128,
    /// On the side it claims (wei when it claims ETH, or LTR units).
    pub get: u128,
    /// Wei for gas beside a token's amount (0 with ETH: the gas comes from the ETH).
    pub gas_eth: u128,
}

/// The fees of `pair` at `max_fee` wei per gas, with the Lataris funding and claim fees.
pub fn evm_fees(pair: EvmPair, max_fee: u128, ltr_funding: u64, ltr_claim: u64) -> EvmFees {
    let wei = |gas: u64| u128::from(gas).saturating_mul(max_fee);
    let token = pair.asset != Asset::Eth;
    match pair.direction {
        EvmDirection::SellLtr => {
            // The claim's gas; the swap address holds the claim's gas times 3 beforehand.
            let claim = wei(CLAIM_GAS);
            EvmFees {
                pay: u128::from(ltr_funding),
                get: if token { 0 } else { claim },
                gas_eth: if token {
                    claim.saturating_mul(GAS_SHOWN_FACTOR)
                } else {
                    0
                },
            }
        }
        EvmDirection::BuyLtr => {
            let lock = if token {
                wei(LOCK_GAS_TOKEN.saturating_add(APPROVE_GAS.saturating_mul(2)))
            } else {
                wei(LOCK_GAS_ETH)
            };
            EvmFees {
                pay: if token { 0 } else { lock },
                get: u128::from(ltr_claim),
                gas_eth: if token {
                    wei(LOCK_GAS_TOKEN
                        .saturating_add(REFUND_GAS)
                        .saturating_add(APPROVE_GAS.saturating_mul(2)))
                    .saturating_mul(GAS_SHOWN_FACTOR)
                } else {
                    0
                },
            }
        }
    }
}

/// The row of `getswapquotes` for one maker's Ethereum-pair quote (the Bitcoin pairs' fields,
/// plus `gas_eth` with a token and the assets' decimals). `None` when the fees exceed the swap.
pub fn evm_quote_row(
    maker: &Maker,
    signed: &Signed,
    q: &EvmQuote,
    fees: EvmFees,
    limits: (u128, u128),
    now: u64,
) -> Option<Value> {
    let other = u32::from(q.pair.asset.decimals());
    let get = q.amount_c2.checked_sub(fees.get)?;
    let (pay_d, get_d, rate, effective) = match q.pair.direction {
        EvmDirection::SellLtr => (
            8,
            other,
            ltr_per(q.amount_c1, q.amount_c2, other),
            ltr_per(q.amount_c1.saturating_add(fees.pay), get, other),
        ),
        EvmDirection::BuyLtr => (
            other,
            8,
            ltr_per(q.amount_c2, q.amount_c1, other),
            ltr_per(get, q.amount_c1.saturating_add(fees.pay), other),
        ),
    };
    let (pay_asset, get_asset) = match q.pair.direction {
        EvmDirection::SellLtr => ("LTR", asset_name(q.pair.asset)),
        EvmDirection::BuyLtr => (asset_name(q.pair.asset), "LTR"),
    };
    let mut v = json!({
        "maker": maker.json(),
        "quote": signed,
        "pay_asset": pay_asset,
        "get_asset": get_asset,
        "pay_decimals": pay_d,
        "get_decimals": get_d,
        "expires": q.expires,
        "expires_in": q.expires.saturating_sub(now),
    });
    put(&mut v, "pay", q.amount_c1, pay_d);
    put(&mut v, "pay_fee", fees.pay, pay_d);
    put(&mut v, "maker_locks", q.amount_c2, get_d);
    put(&mut v, "get_fee", fees.get, get_d);
    put(&mut v, "get", get, get_d);
    put(&mut v, "rate", rate, 8);
    put(&mut v, "effective_rate", effective, 8);
    put(&mut v, "min", limits.0, pay_d);
    put(&mut v, "max", limits.1, pay_d);
    put(&mut v, "gas_eth", fees.gas_eth, 18);
    Some(v)
}

/// What the chains said of one Ethereum-pair swap at its last step.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvmFacts {
    /// Confirmations of this wallet's lock.
    pub own_lock: Option<u64>,
    /// Confirmations of the maker's lock, and its transaction.
    pub maker_lock: Option<(u64, String)>,
    /// Confirmations of this wallet's claim.
    pub claim: Option<u64>,
    /// Confirmations of the refund.
    pub refund: Option<u64>,
    /// C1's and C2's tip time: the lesser and the greater of the sources.
    pub mtp_c1: Option<(u64, u64)>,
    /// C2's.
    pub mtp_c2: Option<(u64, u64)>,
    /// What the swap address holds and needs (before its lock or claim).
    pub need: Option<GasNeed>,
    /// When this was read.
    pub read_at: u64,
}

/// The display form of a Lataris transaction id.
fn ltr_txid(txid: &[u8; 32]) -> String {
    ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes(*txid)).to_string()
}

fn leg(chain: &str, txid: &str, confirmations: Option<u64>, needed: u64) -> Value {
    json!({
        "chain": chain,
        "txid": txid,
        "confirmations": confirmations.unwrap_or(0),
        "needed": needed,
    })
}

fn chain_name(c: ChainId) -> &'static str {
    match c {
        ChainId::Lataris => "lataris",
        ChainId::Bitcoin => "bitcoin",
        ChainId::Ethereum => "ethereum",
    }
}

/// The confirmations of the maker's lock the engine waits for.
fn needed_c2(terms: &EvmTerms) -> u64 {
    u64::from(terms.confirmations_c2.max(1))
}

/// The next automatic action of an Ethereum-pair swap, or what the user must do.
fn next_of(rec: &EvmSwapRecord, terms: &EvmTerms, facts: &EvmFacts, keys: bool) -> &'static str {
    let sent = rec.ltr_lock.is_some() || !rec.eth_txs.is_empty();
    if matches!(
        rec.state,
        State::Accepted | State::Locked | State::RefundPending
    ) && !keys
        && !sent
    {
        return "unlock";
    }
    match rec.state {
        State::Accepted => match facts.need {
            Some(n) if !n.met() => "send_deposit",
            _ => "fund",
        },
        State::Locked => match &facts.maker_lock {
            None => "wait_maker_lock",
            Some(_) if keys && rec.awaits_amount(terms) => "confirm_amount",
            Some((c, _)) if *c < needed_c2(terms) => "wait_confirmations",
            Some(_) if !keys => "unlock",
            Some(_) => "claim",
        },
        State::Claiming => "wait_claim",
        State::RefundPending => "wait_refund_time",
        State::Refunding => "wait_refund",
        State::Done | State::Refunded | State::Lost | State::Abandoned | State::Watching => {
            if rec.needs_withdraw() {
                "withdraw"
            } else if rec.needs_sweep() {
                "send_on"
            } else {
                "none"
            }
        }
    }
}

/// What else an Ethereum-pair status needs.
#[derive(Clone, Debug, Default)]
pub struct EvmContext {
    /// The wall clock.
    pub now: u64,
    /// The maker's name and source.
    pub maker: Option<(String, String)>,
    /// The swap's keys are in memory.
    pub keys_in_memory: bool,
    /// The last step's error.
    pub step_error: Option<String>,
    /// The swap address (`m/44'/60'/7'/0/n`).
    pub swap_address: Option<String>,
}

/// The status of an Ethereum-pair swap (a taker's) for the screens: the Bitcoin pairs' fields,
/// with Ethereum legs, the swap address's deposit and gas, and the sending on.
#[allow(clippy::too_many_lines)] // one field after the other, as the screens read them
pub fn evm_status_json(rec: &EvmSwapRecord, facts: &EvmFacts, ctx: &EvmContext) -> Value {
    let Ok(terms) = rec.terms() else {
        return json!({ "id": hex::encode(rec.id), "error": "the stored terms do not decode" });
    };
    let pair = terms.pair;
    let (c1, c2) = (pair.direction.c1(), pair.direction.c2());
    let other = u32::from(pair.asset.decimals());
    let (pay_d, get_d) = match pair.direction {
        EvmDirection::SellLtr => (8, other),
        EvmDirection::BuyLtr => (other, 8),
    };
    let refund_open = facts.mtp_c1.is_some_and(|(min, _)| min > terms.t1);
    let refund_in = facts
        .mtp_c1
        .map_or(0, |(min, _)| terms.t1.saturating_sub(min));
    let claim_window_in = match rec.state {
        State::Accepted | State::Locked => facts
            .mtp_c2
            .map(|(_, max)| terms.t2.saturating_sub(TIMEOUTS_EVM.r).saturating_sub(max)),
        _ => None,
    };
    let eth_tx = |kind: EthTxKind| {
        rec.latest_tx(kind)
            .map(|t| format!("0x{}", hex::encode(t.hash)))
    };
    let needed_c1 = u64::from(terms.confirmations_c1.max(1));
    let own_lock = match pair.direction {
        EvmDirection::SellLtr => rec.ltr_lock.as_ref().map(|t| ltr_txid(&t.txid)),
        EvmDirection::BuyLtr => eth_tx(EthTxKind::Lock),
    }
    .map(|txid| leg(chain_name(c1), &txid, facts.own_lock, needed_c1));
    let maker_lock = match (&facts.maker_lock, pair.direction, &rec.ltr_outpoint) {
        (Some((c, txid)), _, _) => Some(leg(chain_name(c2), txid, Some(*c), needed_c2(&terms))),
        (None, EvmDirection::BuyLtr, Some(op)) => Some(leg(
            chain_name(c2),
            &ltr_txid(&op.txid),
            None,
            needed_c2(&terms),
        )),
        _ => None,
    };
    let payout_address = match pair.direction {
        EvmDirection::SellLtr => rec.sweep_to.as_ref().map_or_else(String::new, to_checksum),
        EvmDirection::BuyLtr => rec.payout_ltr.clone(),
    };
    let claim = match pair.direction {
        EvmDirection::SellLtr => eth_tx(EthTxKind::Claim),
        EvmDirection::BuyLtr => rec.ltr_claim.as_ref().map(|t| ltr_txid(&t.txid)),
    }
    .map(|txid| {
        let mut v = leg(chain_name(c2), &txid, facts.claim, 1);
        ltr_json::json::set(&mut v, "to", json!(payout_address));
        v
    });
    let refund = match pair.direction {
        EvmDirection::SellLtr => rec.ltr_refund.as_ref().map(|t| ltr_txid(&t.txid)),
        EvmDirection::BuyLtr => eth_tx(EthTxKind::Refund),
    }
    .map(|txid| leg(chain_name(c1), &txid, facts.refund, 1));
    let deposit = match (rec.state, facts.need, &ctx.swap_address) {
        (State::Accepted, Some(n), Some(address)) => {
            let mut d = json!({ "address": address, "asset": asset_name(pair.asset) });
            put(&mut d, "at_least", n.eth_needed, 18);
            put(&mut d, "received", n.eth_balance, 18);
            if let Some((have, want)) = n.token {
                put(&mut d, "token_at_least", want, other);
                put(&mut d, "token_received", have, other);
            }
            d
        }
        _ => Value::Null,
    };
    let sweep = rec.sweep_to.as_ref().map(|to| {
        json!({
            "to": to_checksum(to),
            "txid": eth_tx(EthTxKind::Sweep),
            "done": rec.swept,
        })
    });
    let mut attention: Vec<Value> = rec
        .attention
        .iter()
        .map(|n| json!({ "code": evm_attention_code(n), "detail": n }))
        .collect();
    if let Some(e) = &ctx.step_error {
        attention.push(json!({ "code": evm_attention_code(e), "detail": e }));
    }
    let nothing_sent = rec.ltr_lock.is_none() && rec.eth_txs.is_empty();
    let (maker_name, maker_source) = ctx.maker.clone().unwrap_or_default();
    let mut v = json!({
        "id": hex::encode(rec.id),
        "direction": direction_name(pair),
        "state": rec.state,
        "step": step_of(rec.state),
        "next": next_of(rec, &terms, facts, ctx.keys_in_memory),
        "maker": {
            "name": maker_name,
            "url": rec.maker_url.clone().unwrap_or_default(),
            "source": maker_source,
        },
        "restored": rec.restored,
        "can_confirm": rec.awaits_amount(&terms),
        "created": rec.log.first().map(|l| l.time),
        "pay_asset": match pair.direction {
            EvmDirection::SellLtr => "LTR",
            EvmDirection::BuyLtr => asset_name(pair.asset),
        },
        "get_asset": match pair.direction {
            EvmDirection::SellLtr => asset_name(pair.asset),
            EvmDirection::BuyLtr => "LTR",
        },
        "pay_decimals": pay_d,
        "get_decimals": get_d,
        "own_lock": own_lock,
        "own_lock_needed": needed_c1,
        "maker_lock": maker_lock,
        "maker_lock_needed": needed_c2(&terms),
        "claim": claim,
        "refund": refund,
        "refund_at": terms.t1,
        "refund_in": refund_in,
        "refund_open": refund_open,
        "claim_window_in": claim_window_in,
        "lock_by": terms.lock_by,
        "lock_by_in": terms.lock_by.saturating_sub(ctx.now),
        "fund_by": terms.fund_by,
        "fund_by_in": terms.fund_by.saturating_sub(ctx.now),
        "deposit": deposit,
        "swap_address": ctx.swap_address,
        "payout_address": payout_address,
        "sweep": sweep,
        "attention": attention,
        "can_cancel": rec.role == Role::Taker && rec.state == State::Accepted && nothing_sent,
        "can_refund_now": refund_open
            && matches!(rec.state, State::Locked | State::RefundPending | State::Claiming),
        "can_withdraw": rec.needs_withdraw(),
        "keys_in_memory": ctx.keys_in_memory,
        "read_at": facts.read_at,
        "ltr_fees": fees_json(&rec.ltr_fees),
    });
    put(&mut v, "pay", terms.amount_c1, pay_d);
    put(&mut v, "get", terms.amount_c2, get_d);
    v
}

/// A short code for an engine note of an Ethereum-pair swap (the Bitcoin pairs' codes, and the
/// deposit and gas notes of the swap address).
pub fn evm_attention_code(note: &str) -> &'static str {
    let n = note.to_lowercase();
    if n.contains("waiting for the deposit") || n.contains("for the claim to") {
        "waiting_for_deposit"
    } else if n.contains("lower fees") {
        "fees_high"
    } else if n.contains("too small to claim") {
        "lock_too_small"
    } else if n.contains("the contract holds") || n.contains("contract still holds") {
        "owed"
    } else {
        attention_code(note)
    }
}

/// The `SwapLock` deployment the Ethereum pairs use on `network`, with its first block: the
/// configured file's (checked against the release's pin), else the release's own pinned
/// deployment (review E, L5).
pub fn evm_deployment(
    rt_config: &super::config::SwapConfig,
    network: ltr_swap::eth::EvmNetwork,
) -> Option<(ltr_swap::eth::Deployment, u64)> {
    match &rt_config.ethereum.deployment {
        Some(d) => d
            .deployment()
            .ok()
            .filter(|dep| dep.network == network)
            .map(|dep| (dep, d.from_block)),
        None => ltr_swap::eth::release::pinned_deployment(network),
    }
}

/// Why the Ethereum pairs cannot run with this configuration on `network`, if they cannot.
pub fn evm_config_unavailable(
    rt_config: &super::config::SwapConfig,
    network: ltr_swap::eth::EvmNetwork,
) -> Option<&'static str> {
    if rt_config.ethereum.rpc.len() < 2 {
        return Some("no_ethereum_sources");
    }
    if evm_deployment(rt_config, network).is_none() {
        return Some("no_ethereum_deployment");
    }
    None
}

/// One maker's quote row, or why it gave none (the stable reason and the words).
type QuoteResult = std::result::Result<Value, (String, String)>;

/// What every maker is asked, and what its answer is checked against.
struct Ask {
    pair: EvmPair,
    amount: u128,
    fees: EvmFees,
    genesis: [u8; 32],
    deployment: ltr_swap::eth::Deployment,
    lataris: ltr_primitives::Network,
    now: u64,
}

/// Ask maker `m` for a quote: its info (same networks and deployment, the identity key the wallet
/// knows, not paused, the pair traded, the amount within its limits), then the signed quote,
/// checked to be the one asked for.
fn ask_maker(m: &Maker, http: Arc<dyn Http>, ask: &Ask) -> QuoteResult {
    let fail = |reason: &str, e: String| (reason.to_owned(), e);
    let client = EvmMakerClient::new(&m.url, http);
    let info = client.info().map_err(|e| fail(e.reason(), e.to_string()))?;
    if info.lataris != ask.lataris
        || info.deployment.contract != ask.deployment.contract
        || info.deployment.network != ask.deployment.network
    {
        return Err(fail("swap_quote_other_network", "on other networks".into()));
    }
    let pk = evm_identity(m, &info.identity_pk).map_err(|e| fail("swap_maker_identity", e))?;
    if info.paused {
        return Err(fail("swap_maker_paused", "paused".into()));
    }
    let limits = info
        .pairs
        .iter()
        .find(|p| p.pair == ask.pair)
        .map(|p| (p.min_c1, p.max_c1))
        .ok_or_else(|| fail("swap_pair_not_traded", "does not trade this way".into()))?;
    if ask.amount < limits.0 || ask.amount > limits.1 {
        return Err(fail(
            "swap_amount_range",
            format!("takes from {} to {}", limits.0, limits.1),
        ));
    }
    let signed = client
        .quote(&EvmQuoteRequest {
            pair: ask.pair,
            amount_c1: ask.amount,
        })
        .map_err(|e| fail(e.reason(), e.to_string()))?;
    if !signed.verify(&pk, &ask.genesis) {
        return Err(fail(
            "swap_not_signed",
            "the quote is not signed by this maker".into(),
        ));
    }
    let q = EvmQuote::decode(&signed.bytes).map_err(|e| fail(e.reason(), e.to_string()))?;
    if q.pair != ask.pair
        || q.amount_c1 != ask.amount
        || q.lataris != ask.lataris
        || q.contract != ask.deployment.contract
    {
        return Err(fail(
            "swap_quote_mismatch",
            "the quote is not the one asked for".into(),
        ));
    }
    evm_quote_row(m, &signed, &q, ask.fees, limits, ask.now).ok_or_else(|| {
        fail(
            "swap_fees_exceed",
            "the network fees are more than the swap".into(),
        )
    })
}

impl SwapRuntime {
    /// The Ethereum quorum of the configuration (no request made).
    pub(super) fn eth_quorum(&self) -> Result<EthQuorum> {
        let cfg = &self.config().ethereum;
        let (d, from_block) =
            evm_deployment(self.config(), evm_network_for(self.networks().lataris)).ok_or_else(
                || SwapError::Config("no SwapLock deployment for this network".into()),
            )?;
        let sources: Vec<Arc<dyn EthSource>> = cfg
            .rpc
            .iter()
            .enumerate()
            .map(|(i, url)| {
                Arc::new(EthRpc::new(
                    &format!("ethereum {i}"),
                    url,
                    self.http_client(),
                )) as Arc<dyn EthSource>
            })
            .collect();
        Ok(EthQuorum::new(sources, d)?.with_from_block(from_block))
    }

    /// The engine of Ethereum pairs over `parts` with `keys` (the operators answer, the chain id
    /// and the pinned code are checked by [`EvmEngine::new`]).
    pub(super) fn build_evm(
        &self,
        live: &Live,
        keys: SwapKeys,
        eth_keys: EthKeys,
    ) -> Result<EvmEngine> {
        let ltr: Arc<dyn LatarisChain> = live.parts.ltr.clone();
        EvmEngine::new(EvmEngineParts {
            keys,
            eth_keys,
            counter: live.parts.store.clone(),
            store: live.parts.evm_store.clone(),
            eth: Arc::new(self.eth_quorum()?),
            ltr,
            rules: Arc::new(NodeTreeRules),
            clock: self.clock_arc(),
        })
    }

    /// The quotes of the makers for `pair`, `amount` (C1 base units): rows and errors.
    pub(super) fn evm_quotes(&self, pair: EvmPair, amount: u128) -> Result<Value> {
        let http = self.revocable_http();
        let live = self.live_engine()?;
        let evm = self.evm_engine(&live).ok_or_else(|| {
            SwapError::Config(self.evm_reason().unwrap_or("no_ethereum_sources").into())
        })?;
        let max_fee = evm.eth().fees()?.max_fee;
        let ltr_funding = quotes::ltr_funding_vsize().saturating_mul(self.ltr_rate());
        let ltr_claim = live
            .parts
            .ltr
            .leaf_spend_fee(quotes::LTR_CLAIM_LEAF_LEN, 1)?;
        let ask = Ask {
            pair,
            amount,
            fees: evm_fees(pair, max_fee, ltr_funding, ltr_claim),
            genesis: evm.genesis(),
            deployment: evm.deployment().clone(),
            lataris: evm.lataris(),
            now: self.now(),
        };
        // The makers are asked without the engine: a slow one keeps no key in memory.
        drop(evm);
        drop(live);
        let makers = self.makers();
        let results: Vec<(Maker, QuoteResult)> = std::thread::scope(|s| {
            let handles: Vec<_> = makers
                .iter()
                .map(|m| {
                    let http: Arc<dyn Http> = http.clone();
                    let ask = &ask;
                    s.spawn(move || (m.clone(), ask_maker(m, http, ask)))
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        for (m, r) in results {
            match r {
                Ok(v) => rows.push(v),
                Err((reason, message)) => {
                    errors.push(json!({ "maker": m.json(), "error": message, "reason": reason }));
                }
            }
        }
        quotes::rank(&mut rows);
        let in_decimals = match pair.direction {
            EvmDirection::SellLtr => 8,
            EvmDirection::BuyLtr => u32::from(pair.asset.decimals()),
        };
        let mut v = json!({ "direction": direction_name(pair), "quotes": rows, "errors": errors });
        put(&mut v, "amount", amount, in_decimals);
        Ok(v)
    }

    /// `startswap` of an Ethereum-pair quote: accept it, note the user's Ethereum address, and
    /// step at once.
    pub(super) fn evm_start(
        &self,
        quote: &Signed,
        maker_url: &str,
        eth_address: Option<&str>,
    ) -> Result<Value> {
        let http = self.revocable_http();
        let live = self.live_engine()?;
        if !live.full_keys() {
            return Err(SwapError::Locked(
                "unlock the wallet to start a swap".into(),
            ));
        }
        let to = eth_address
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                SwapError::Refused(
                    "give your Ethereum address: the swap sends the coins there".into(),
                )
            })?;
        let to = parse_address(to)
            .map_err(|_| SwapError::Refused(format!("{to} is not an Ethereum address")))?;
        if to == ZERO_ADDRESS {
            return Err(SwapError::Refused("the zero address cannot receive".into()));
        }
        let evm = self.evm_engine(&live).ok_or_else(|| {
            SwapError::Config(self.evm_reason().unwrap_or("no_ethereum_sources").into())
        })?;
        let maker = self.maker_by_url(maker_url)?;
        let client = EvmMakerClient::new(&maker.url, http);
        let info = client.info()?;
        let pk = evm_identity(&maker, &info.identity_pk).map_err(SwapError::Refused)?;
        // The index first: finding one asks the chains, and the open swaps are due meanwhile.
        let index = evm.taker_index(&pk, quote)?;
        let stepping = self.step_guard();
        let id = evm.taker_accept_at(index, &client, &pk, quote, Some(maker.url.clone()))?;
        let store = evm.store();
        let mut rec = store
            .get(&id)?
            .ok_or_else(|| SwapError::Store("the swap just stored is gone".into()))?;
        rec.sweep_to = Some(to);
        rec.note(
            self.now(),
            format!(
                "what the swap address receives goes on to {}",
                to_checksum(&to)
            ),
        );
        rec.version = rec
            .version
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("version"))?;
        store.put(&rec)?;
        let state = match evm.step(&id) {
            Ok(s) => s,
            Err(e) => {
                self.note_error(id, e.to_string());
                State::Accepted
            }
        };
        self.read_evm_facts(&live, &evm, &id);
        drop(stepping);
        self.wake();
        Ok(json!({ "id": hex::encode(id), "state": state }))
    }

    /// Read what the screens show of Ethereum-pair swap `id` now, and keep it.
    pub(super) fn read_evm_facts(&self, live: &Live, evm: &EvmEngine, id: &[u8; 16]) {
        if let Ok(Some(rec)) = evm.store().get(id) {
            let f = evm_facts(live, evm, &rec, self.now());
            self.keep_evm_facts(*id, f);
        }
    }

    /// The status of Ethereum-pair record `rec`.
    pub(super) fn evm_status(&self, live: &Live, evm: &EvmEngine, rec: &EvmSwapRecord) -> Value {
        let facts = self.evm_facts_of(&rec.id).unwrap_or_else(|| {
            let f = evm_facts(live, evm, rec, self.now());
            self.keep_evm_facts(rec.id, f.clone());
            f
        });
        let ctx = EvmContext {
            now: self.now(),
            maker: self.maker_label(rec.maker_url.as_deref()),
            keys_in_memory: evm.eth_keys().key(rec.n).is_ok(),
            step_error: self.error_of(&rec.id),
            swap_address: evm
                .eth_keys()
                .key(rec.n)
                .ok()
                .map(|k| to_checksum(&k.address())),
        };
        evm_status_json(rec, &facts, &ctx)
    }

    /// `cancelswap` of an Ethereum-pair swap: only before anything was sent.
    pub(super) fn evm_cancel(
        &self,
        evm: &EvmEngine,
        mut rec: EvmSwapRecord,
    ) -> std::result::Result<Value, RpcError> {
        if rec.role != Role::Taker
            || rec.state != State::Accepted
            || rec.ltr_lock.is_some()
            || !rec.eth_txs.is_empty()
        {
            return Err(rpc_err(&SwapError::Refused(
                "this swap can no longer be called off: it finishes or refunds by itself".into(),
            )));
        }
        rec.state = State::Abandoned;
        rec.note(
            self.now(),
            "Abandoned: cancelled before anything was locked",
        );
        rec.version = rec.version.saturating_add(1);
        evm.store().put(&rec).map_err(|e| rpc_err(&e))?;
        Ok(json!({ "state": State::Abandoned }))
    }

    /// `confirmswap` of an Ethereum-pair swap: `amount` in whole units of what it gets, as
    /// `getswap` gives it.
    pub(super) fn evm_confirm(
        evm: &EvmEngine,
        id: &[u8; 16],
        amount: &str,
    ) -> std::result::Result<(), RpcError> {
        let rec = evm
            .store()
            .get(id)
            .map_err(|e| rpc_err(&e))?
            .ok_or_else(|| {
                RpcError::params("no swap with this id").with_reason("swap_not_found")
            })?;
        let pair = rec.terms().map_err(|e| rpc_err(&e))?.pair;
        let decimals = match pair.direction {
            EvmDirection::SellLtr => u32::from(pair.asset.decimals()),
            EvmDirection::BuyLtr => 8,
        };
        let amount = parse_decimal(amount, decimals)
            .ok_or_else(|| RpcError::params("amount must be the swap's get, as decimal text"))?;
        evm.confirm_restored(id, amount).map_err(|e| rpc_err(&e))
    }

    /// `withdrawswap` of an Ethereum-pair swap: withdraw what the contract owes for it now (the
    /// engine also does it by itself at its steps, review E, M4).
    pub(super) fn evm_withdraw_now(
        evm: &EvmEngine,
        rec: &EvmSwapRecord,
    ) -> std::result::Result<Value, RpcError> {
        if !rec.needs_withdraw() {
            return Err(rpc_err(&SwapError::Refused(
                "nothing to withdraw: the contract owes this swap nothing".into(),
            )));
        }
        let state = evm.step(&rec.id).map_err(|e| rpc_err(&e))?;
        Ok(json!({ "state": state }))
    }

    /// `refundswap` of an Ethereum-pair swap: step it once its refund is open.
    pub(super) fn evm_refund_now(
        evm: &EvmEngine,
        rec: &EvmSwapRecord,
    ) -> std::result::Result<Value, RpcError> {
        let terms = rec.terms().map_err(|e| rpc_err(&e))?;
        // Claiming too: a claim that never mined leaves the own refund due (review E, H2).
        if !matches!(
            rec.state,
            State::Locked | State::RefundPending | State::Claiming
        ) {
            return Err(rpc_err(&SwapError::Refused(format!(
                "nothing to refund: the swap is {:?}",
                rec.state
            ))));
        }
        let view = evm
            .view(terms.pair.direction.c1())
            .map_err(|e| rpc_err(&e))?;
        if !ltr_swap::timeouts::refund_open(terms.t1, &view) {
            let left = terms.t1.saturating_sub(view.mtp_min);
            return Err(rpc_err(&SwapError::Refused(format!(
                "the refund opens in about {} minutes of the chain's time",
                left.div_ceil(60)
            ))));
        }
        let state = evm.step(&rec.id).map_err(|e| rpc_err(&e))?;
        Ok(json!({ "state": state }))
    }
}

/// The maker's identity key from its info, checked against what the wallet knows of it.
fn evm_identity(
    maker: &Maker,
    identity_pk: &str,
) -> std::result::Result<ltr_crypto::mldsa::PublicKey, String> {
    let bytes = hex::decode(identity_pk).map_err(|_| "a bad identity key".to_owned())?;
    let pk = ltr_crypto::mldsa::PublicKey::from_slice(&bytes)
        .map_err(|_| "a bad identity key".to_owned())?;
    if !maker.is_identity(&pk) {
        return Err("its identity key is not the one this wallet knows for it".into());
    }
    Ok(pk)
}

/// What the chains say of `rec` now (each fact `None` when it cannot be read).
pub(super) fn evm_facts(live: &Live, evm: &EvmEngine, rec: &EvmSwapRecord, now: u64) -> EvmFacts {
    let Ok(terms) = rec.terms() else {
        return EvmFacts::default();
    };
    let ltr_conf = |txid: &[u8; 32]| {
        live.parts
            .ltr
            .confirmations(txid)
            .ok()
            .flatten()
            .map(u64::from)
    };
    let eth_conf = |kind: EthTxKind| {
        rec.latest_tx(kind)
            .and_then(|t| evm.eth().receipt(&t.hash).ok().flatten().map(|(_, c)| c))
    };
    let mtp = |c: ChainId| evm.view(c).ok().map(|v| (v.mtp_min, v.mtp_max));
    let (own_lock, claim, refund) = match terms.pair.direction {
        EvmDirection::SellLtr => (
            rec.ltr_lock.as_ref().and_then(|t| ltr_conf(&t.txid)),
            eth_conf(EthTxKind::Claim),
            rec.ltr_refund.as_ref().and_then(|t| ltr_conf(&t.txid)),
        ),
        EvmDirection::BuyLtr => (
            eth_conf(EthTxKind::Lock),
            rec.ltr_claim.as_ref().and_then(|t| ltr_conf(&t.txid)),
            eth_conf(EthTxKind::Refund),
        ),
    };
    let maker_lock = if rec.state == State::Locked {
        match terms.pair.direction {
            EvmDirection::SellLtr => evm
                .eth()
                .locks_from(&terms.hash_lock, evm.search_from(rec))
                .ok()
                .and_then(|facts| {
                    let want = terms.eth_lock(&[]);
                    facts.into_iter().find(|f| f.event.params == want).map(|f| {
                        (
                            f.confirmations,
                            format!("0x{}", hex::encode(f.event.tx_hash)),
                        )
                    })
                }),
            EvmDirection::BuyLtr => terms.ltr_amount().ok().and_then(|amount| {
                live.parts
                    .ltr
                    .find_tree_outputs(&terms.lataris_root)
                    .ok()?
                    .into_iter()
                    .filter(|o| o.value == amount)
                    .max_by_key(|o| o.confirmations)
                    .map(|o| (u64::from(o.confirmations), ltr_txid(&o.outpoint.txid)))
            }),
        }
    } else {
        None
    };
    let need = (rec.state == State::Accepted)
        .then(|| evm.gas_needed(&rec.id).ok())
        .flatten();
    EvmFacts {
        own_lock,
        maker_lock,
        claim,
        refund,
        mtp_c1: mtp(terms.pair.direction.c1()),
        mtp_c2: mtp(terms.pair.direction.c2()),
        need,
        read_at: now,
    }
}

/// An Ethereum-pair amount for `getswapquotes`: decimal text in C1's asset.
pub fn parse_amount(pair: EvmPair, text: &str) -> std::result::Result<u128, RpcError> {
    let decimals = match pair.direction {
        EvmDirection::SellLtr => 8,
        EvmDirection::BuyLtr => u32::from(pair.asset.decimals()),
    };
    let shown = decimals.min(SHOWN_DECIMALS);
    parse_decimal(text, shown).map_or_else(
        || {
            Err(RpcError::params(format!(
                "amount must be a positive number with at most {shown} decimals"
            ))
            .with_reason("amount_invalid"))
        },
        |v| {
            // Typed with at most 8 decimals, held in the asset's own base units.
            Ok(v.saturating_mul(10u128.pow(decimals - shown)))
        },
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn decimals_round_trip_exactly() {
        assert_eq!(decimal(15_000_000_000_000_000, 18), "0.015");
        assert_eq!(decimal(5_000_000, 6), "5");
        assert_eq!(decimal(0, 6), "0");
        assert_eq!(parse_decimal("0.015", 18), Some(15_000_000_000_000_000));
        assert_eq!(parse_decimal(".5", 6), Some(500_000));
        assert_eq!(parse_decimal("5.", 6), Some(5_000_000));
        for bad in ["", ".", "0", "1.0000001", "-1", "1e3", "1,5", " 1 2"] {
            assert_eq!(parse_decimal(bad, 6), None, "{bad:?}");
        }
        // 8-decimal units for the screens.
        assert_eq!(shown_units(15_000_000_000_000_000, 18), 1_500_000);
        assert_eq!(shown_units(5_000_000, 6), 500_000_000);
        assert_eq!(shown_units(123, 8), 123);
    }

    #[test]
    fn amounts_are_typed_with_at_most_eight_decimals() {
        let eth = pair_of("sell_eth_for_ltr").unwrap();
        assert_eq!(parse_amount(eth, "0.01").unwrap(), 10_000_000_000_000_000);
        assert!(parse_amount(eth, "0.000000001").is_err(), "nine decimals");
        let usdc = pair_of("sell_usdc_for_ltr").unwrap();
        assert_eq!(parse_amount(usdc, "5.25").unwrap(), 5_250_000);
        assert!(parse_amount(usdc, "5.0000001").is_err(), "seven decimals");
        let ltr = pair_of("sell_ltr_for_usdc").unwrap();
        assert_eq!(parse_amount(ltr, "10").unwrap(), 1_000_000_000);
        assert_eq!(pair_of("sell_ltr_for_usdt"), None, "USDT is never offered");
        for name in [
            "sell_ltr_for_eth",
            "sell_eth_for_ltr",
            "sell_ltr_for_usdc",
            "sell_usdc_for_ltr",
        ] {
            assert_eq!(direction_name(pair_of(name).unwrap()), name);
        }
    }

    #[test]
    fn fees_of_a_token_are_gas_beside_it() {
        let gwei = 1_000_000_000u128;
        let usdc = pair_of("sell_ltr_for_usdc").unwrap();
        let f = evm_fees(usdc, 3 * gwei, 500, 900);
        assert_eq!(f.pay, 500);
        assert_eq!(f.get, 0, "the USDC are not cut for gas");
        assert_eq!(
            f.gas_eth,
            u128::from(CLAIM_GAS) * 3 * gwei * GAS_SHOWN_FACTOR
        );
        let eth = pair_of("sell_ltr_for_eth").unwrap();
        let f = evm_fees(eth, 3 * gwei, 500, 900);
        assert_eq!(f.get, u128::from(CLAIM_GAS) * 3 * gwei);
        assert_eq!(f.gas_eth, 0);
        let buy = pair_of("sell_eth_for_ltr").unwrap();
        let f = evm_fees(buy, gwei, 500, 900);
        assert_eq!(f.pay, u128::from(LOCK_GAS_ETH) * gwei);
        assert_eq!(f.get, 900);
    }

    #[test]
    fn rates_are_ltr_per_whole_unit() {
        // 10 LTR for 0.01 ETH: 1,000 LTR per ETH.
        assert_eq!(
            ltr_per(1_000_000_000, 10_000_000_000_000_000, 18),
            100_000_000_000
        );
        // 10 LTR for 5 USDC: 2 LTR per USDC.
        assert_eq!(ltr_per(1_000_000_000, 5_000_000, 6), 200_000_000);
        assert_eq!(ltr_per(1, 0, 6), 0);
    }

    fn record(pair: EvmPair, state: State) -> EvmSwapRecord {
        let nets = ltr_swap::net::SwapNetworks {
            lataris: ltr_primitives::Network::Regtest,
            bitcoin: ltr_swap::net::BtcNetwork::Regtest,
        };
        let keys = SwapKeys::from_seed(&[1; 64], nets).unwrap();
        let mut terms = EvmTerms {
            swap_id: [4; 16],
            lataris: ltr_primitives::Network::Regtest,
            chain_id: 31_337,
            contract: [0xcc; 20],
            pair,
            token: ZERO_ADDRESS,
            amount_c1: 1_000_000_000,
            amount_c2: 15_000_000_000_000_000,
            hash_lock: [9; 32],
            t1: 1_800_025_200,
            t2: 1_800_010_800,
            fund_by: 1_800_000_600,
            lock_by: 1_800_001_800,
            confirmations_c1: 1,
            confirmations_c2: 2,
            taker_ltr_pk: keys.lataris_key(0).unwrap().public_key(),
            maker_ltr_pk: keys.lataris_key(1).unwrap().public_key(),
            taker_eth: [0x11; 20],
            maker_eth: [0x22; 20],
            lataris_root: [0; 32],
        };
        terms.seal_locks(&ltr_swap::lataris::SpecTreeRules).unwrap();
        EvmSwapRecord {
            id: [4; 16],
            role: Role::Taker,
            n: 0,
            terms: Signed {
                bytes: terms.encode(),
                signature: vec![1],
            },
            maker_pk: vec![2],
            state,
            ltr_lock: None,
            ltr_outpoint: None,
            ltr_claim: None,
            ltr_refund: None,
            eth_memo: Vec::new(),
            eth_lock: None,
            eth_txs: Vec::new(),
            preimage: None,
            payout_ltr: "bcrt1x".into(),
            payout_eth: [0x11; 20],
            memo_nonce: [0; 4],
            maker_url: Some("https://maker.example".into()),
            sibling: None,
            restored: false,
            attention: vec!["send at least 1 wei of ETH for the claim to 0x11".into()],
            log: Vec::new(),
            version: 0,
            ltr_fees: ltr_swap::lataris::bump::LtrFees::default(),
            sweep_to: Some([0x77; 20]),
            swept: false,
            eth_from_block: None,
            owed_checked: false,
            confirmed_amount: None,
            watch: None,
        }
    }

    #[test]
    fn the_status_of_an_ethereum_pair_swap() {
        let pair = pair_of("sell_ltr_for_eth").unwrap();
        let rec = record(pair, State::Accepted);
        let facts = EvmFacts {
            need: Some(GasNeed {
                address: [0x11; 20],
                eth_balance: 0,
                eth_needed: 1_620_000_000_000_000,
                token: None,
            }),
            ..EvmFacts::default()
        };
        let ctx = EvmContext {
            now: 1_800_000_000,
            keys_in_memory: true,
            swap_address: Some(to_checksum(&[0x11; 20])),
            ..EvmContext::default()
        };
        let v = evm_status_json(&rec, &facts, &ctx);
        assert_eq!(v["direction"], "sell_ltr_for_eth");
        assert_eq!(v["pay_asset"], "LTR");
        assert_eq!(v["get_asset"], "ETH");
        assert_eq!(v["get"], "0.015");
        assert_eq!(v["get_units"], 1_500_000);
        assert_eq!(v["get_decimals"], 18);
        assert_eq!(v["next"], "send_deposit");
        assert_eq!(v["deposit"]["at_least"], "0.00162");
        assert_eq!(v["attention"][0]["code"], "waiting_for_deposit");
        assert_eq!(v["can_cancel"], true);
        assert_eq!(v["payout_address"], to_checksum(&[0x77; 20]));
        // Done, not sent on yet: the next action is the sending on.
        let done = record(pair, State::Done);
        let v = evm_status_json(&done, &EvmFacts::default(), &ctx);
        assert_eq!(v["next"], "send_on");
        assert_eq!(v["sweep"]["done"], false);
        assert_eq!(v["can_cancel"], false);
        assert_eq!(v["deposit"], Value::Null);
    }
}
