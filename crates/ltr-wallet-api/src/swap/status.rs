//! A swap as the screens show it (swaps design §8): its state, the step under way, the next
//! automatic action, both legs with their confirmations, the time left in each chain's own time,
//! and what needs the user's attention. Built from the stored record and what the last step read
//! of the chains ([`ChainFacts`]); no chain is read here.

use ltr_json::json::put_amount;
use ltr_primitives::Amount;
use ltr_swap::chain::ChainId;
use ltr_swap::lataris::bump::LtrFees;
use ltr_swap::net::SwapNetworks;
use ltr_swap::record::{LockOutPoint, RawTx, Role, State, SwapRecord};
use ltr_swap::terms::{Direction, Terms};
use ltr_swap::timeouts::{Timeouts, confirmations};
use serde_json::{Value, json};

/// What the chains said of one swap at its last step.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChainFacts {
    /// Confirmations of this wallet's lock (`None`: not seen).
    pub own_lock: Option<u64>,
    /// Confirmations of the maker's lock.
    pub maker_lock: Option<u64>,
    /// The maker's lock seen on chain before the record names it (its transaction id).
    pub maker_lock_txid: Option<String>,
    /// Confirmations of this wallet's claim.
    pub claim: Option<u64>,
    /// Confirmations of the refund.
    pub refund: Option<u64>,
    /// C1's median time past: the lesser and the greater of the sources.
    pub mtp_c1: Option<(u64, u64)>,
    /// C2's median time past.
    pub mtp_c2: Option<(u64, u64)>,
    /// Selling BTC: the swap's deposit address and what it holds (satoshis).
    pub deposit: Option<(String, u64)>,
    /// Selling BTC: the funding transaction's fee to allow for (satoshis).
    pub funding_fee: u64,
    /// What the swap's Bitcoin deposit address holds: its address, everything there, what
    /// `sweepswapdeposit` may move now (satoshis), and why the rest waits.
    pub deposit_left: Option<(String, u64, u64, Option<&'static str>)>,
    /// When this was read (wall clock).
    pub read_at: u64,
}

/// What else the status needs.
#[derive(Clone, Debug, Default)]
pub struct StatusContext {
    /// The wall clock now.
    pub now: u64,
    /// The networks.
    pub networks: Option<SwapNetworks>,
    /// The maker's name and where it came from (`list`, `added`).
    pub maker: Option<(String, String)>,
    /// The keys of this swap are in memory (else: unlock to continue).
    pub keys_in_memory: bool,
    /// The last step's error, if it failed.
    pub step_error: Option<String>,
    /// The Bitcoin address the claim or refund pays (from the record's script).
    pub btc_payout: Option<String>,
}

/// The display form of a transaction id.
fn txid_text(raw: &RawTx) -> String {
    match raw {
        RawTx::Bitcoin { txid, .. } => txid.clone(),
        RawTx::Lataris(t) => {
            ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes(t.txid)).to_string()
        }
    }
}

fn outpoint_txid(o: &LockOutPoint) -> String {
    match o {
        LockOutPoint::Bitcoin { outpoint } => ltr_swap::btc::tx::txid_to_hex(&outpoint.txid),
        LockOutPoint::Lataris { outpoint } => {
            ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes(outpoint.txid)).to_string()
        }
    }
}

const fn chain_name(c: ChainId) -> &'static str {
    match c {
        ChainId::Lataris => "lataris",
        ChainId::Bitcoin => "bitcoin",
        ChainId::Ethereum => "ethereum",
    }
}

const fn asset(c: ChainId) -> &'static str {
    match c {
        ChainId::Lataris => "LTR",
        ChainId::Bitcoin => "BTC",
        ChainId::Ethereum => "ETH",
    }
}

fn leg(chain: ChainId, txid: &str, confirmations: Option<u64>, needed: u64) -> Value {
    json!({
        "chain": chain_name(chain),
        "txid": txid,
        "confirmations": confirmations.unwrap_or(0),
        "needed": needed,
    })
}

/// The fee bumps of a swap's Lataris transactions, oldest first, for the swap's details
/// (`ltr_swap::lataris::bump`): what was done to which, the fee before and after, and what the
/// wallet's other coins paid.
pub fn fees_json(fees: &LtrFees) -> Value {
    let txid = |t: &[u8; 32]| ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes(*t)).to_string();
    Value::Array(
        fees.bumps
            .iter()
            .map(|b| {
                json!({
                    "time": b.time,
                    "kind": b.kind,
                    "action": b.action,
                    "txid": txid(&b.txid),
                    "replaces": b.replaces.as_ref().map(txid),
                    "fee_units": b.fee,
                    "fee_before_units": b.fee_before,
                    "from_wallet_units": b.from_wallet,
                })
            })
            .collect(),
    )
}

/// A short code for an engine note (the screens show their own words for it).
pub fn attention_code(note: &str) -> &'static str {
    let n = note.to_lowercase();
    if n.contains("confirm the amount") {
        "confirm_amount"
    } else if n.contains("at the cap") {
        "fee_capped"
    } else if n.contains("disagree") {
        "sources_disagree"
    } else if n.contains("stale") {
        "tip_stale"
    } else if n.contains("waiting for a confirmed deposit") {
        "waiting_for_deposit"
    } else if n.contains("has not locked") {
        "maker_late"
    } else if n.contains("not sent yet") {
        "not_sent"
    } else if n.contains("stuck") {
        "refund_stuck"
    } else if n.contains("spent") {
        "lock_spent"
    } else if n.contains("locked") || n.contains("unlock") {
        "unlock_needed"
    } else if n.contains("clock") {
        "clock_off"
    } else {
        "other"
    }
}

/// The step under way (1 this wallet's lock, 2 the maker's, 3 the claim).
pub const fn step_of(state: State) -> u8 {
    match state {
        State::Accepted | State::Abandoned | State::Watching => 1,
        State::Locked | State::RefundPending | State::Refunding | State::Refunded => 2,
        State::Claiming | State::Done | State::Lost => 3,
    }
}

/// The next automatic action, or what the user must do.
pub fn next_of(rec: &SwapRecord, terms: &Terms, facts: &ChainFacts, keys: bool) -> &'static str {
    let needs_keys = matches!(
        rec.state,
        State::Accepted | State::Locked | State::RefundPending
    );
    if needs_keys && !keys && rec.own_lock.is_none() {
        return "unlock";
    }
    match rec.state {
        State::Accepted => match terms.direction {
            Direction::SellBtcForLtr => {
                let have = facts.deposit.as_ref().map_or(0, |(_, v)| *v);
                if have < terms.amount_c1.saturating_add(facts.funding_fee) {
                    "send_deposit"
                } else {
                    "fund"
                }
            }
            Direction::SellLtrForBtc => "fund",
        },
        State::Locked => match facts.maker_lock {
            None => "wait_maker_lock",
            Some(_) if keys && rec.awaits_amount(terms) => "confirm_amount",
            Some(c) if c < needed_c2(terms) => "wait_confirmations",
            Some(_) if !keys => "unlock",
            Some(_) => "claim",
        },
        State::Claiming => "wait_claim",
        State::RefundPending => "wait_refund_time",
        State::Refunding => "wait_refund",
        State::Done | State::Refunded | State::Lost | State::Abandoned | State::Watching => "none",
    }
}

/// The confirmations of the maker's lock before the claim (as the engine counts them).
fn needed_c2(terms: &Terms) -> u64 {
    u64::from(confirmations(terms.direction.c2(), terms.networks).max(terms.confirmations_c2))
}

/// Whether the swap can be called off now: before this wallet locks anything (and, buying LTR,
/// before any BTC reached its deposit address, which only the swap moves on), or (selling LTR)
/// after its lock while the maker has not locked (the joint leaf, co-signed by the maker).
pub fn can_cancel(rec: &SwapRecord, terms: &Terms, deposit_received: u64) -> bool {
    if rec.role != Role::Taker {
        return false;
    }
    match rec.state {
        State::Accepted => rec.own_lock.is_none() && deposit_received == 0,
        State::Locked => {
            terms.direction == Direction::SellLtrForBtc
                && !rec.restored
                && rec.other_outpoint.is_none()
                && matches!(rec.own_outpoint, Some(LockOutPoint::Lataris { .. }))
        }
        _ => false,
    }
}

/// The status of `rec` (a taker's swap) for the screens.
#[allow(clippy::too_many_lines)] // one field after the other, as the screens read them
pub fn status_json(rec: &SwapRecord, facts: &ChainFacts, ctx: &StatusContext) -> Value {
    let Ok(terms) = rec.terms() else {
        return json!({ "id": hex::encode(rec.id), "error": "the stored terms do not decode" });
    };
    let (c1, c2) = (terms.direction.c1(), terms.direction.c2());
    let t = Timeouts::for_direction(terms.direction);
    let refund_open = facts.mtp_c1.is_some_and(|(min, _)| min > terms.t1);
    let refund_in = facts
        .mtp_c1
        .map_or(0, |(min, _)| terms.t1.saturating_sub(min));
    let claim_window_in = match rec.state {
        State::Accepted | State::Locked => facts
            .mtp_c2
            .map(|(_, max)| terms.t2.saturating_sub(t.r).saturating_sub(max)),
        _ => None,
    };
    let needed_c1 = u64::from(terms.confirmations_c1.max(1));
    // A refund is final at the depth a claim of the lock needs, as a claim is.
    let final_c1 = u64::from(confirmations(c1, terms.networks)).max(needed_c1);
    let own_lock = rec
        .own_lock
        .as_ref()
        .map(|raw| leg(c1, &txid_text(raw), facts.own_lock, needed_c1))
        .or_else(|| {
            rec.own_outpoint
                .as_ref()
                .map(|o| leg(c1, &outpoint_txid(o), facts.own_lock, needed_c1))
        });
    let maker_lock = rec
        .other_outpoint
        .as_ref()
        .map(outpoint_txid)
        .or_else(|| facts.maker_lock_txid.clone())
        .map(|txid| leg(c2, &txid, facts.maker_lock, needed_c2(&terms)));
    let payout_address = match c2 {
        ChainId::Bitcoin => ctx.btc_payout.clone().unwrap_or_default(),
        ChainId::Lataris => rec.payout.ltr_address.clone(),
        // A Bitcoin pair's record never names Ethereum.
        ChainId::Ethereum => String::new(),
    };
    let claim = rec.claim.as_ref().map(|raw| {
        let mut v = leg(c2, &txid_text(raw), facts.claim, needed_c2(&terms));
        ltr_json::json::set(&mut v, "to", json!(payout_address));
        v
    });
    let refund = rec
        .refund
        .as_ref()
        .map(|raw| leg(c1, &txid_text(raw), facts.refund, final_c1));
    let deposit = match (terms.direction, rec.state, &facts.deposit) {
        (Direction::SellBtcForLtr, State::Accepted, Some((address, have))) => {
            let mut d = json!({ "address": address });
            put_amount(
                &mut d,
                "at_least",
                Amount::from_units(terms.amount_c1.saturating_add(facts.funding_fee)),
            );
            put_amount(&mut d, "received", Amount::from_units(*have));
            d
        }
        _ => Value::Null,
    };
    let deposit_left =
        facts
            .deposit_left
            .as_ref()
            .map_or(Value::Null, |(address, total, sweepable, held)| {
                let mut d = json!({ "address": address, "held": held });
                put_amount(&mut d, "total", Amount::from_units(*total));
                put_amount(&mut d, "sweepable", Amount::from_units(*sweepable));
                d
            });
    let can_sweep = facts
        .deposit_left
        .as_ref()
        .is_some_and(|(_, _, sweepable, _)| *sweepable > 0);
    let mut attention: Vec<Value> = rec
        .attention
        .iter()
        .map(|n| json!({ "code": attention_code(n), "detail": n }))
        .collect();
    if let Some(e) = &ctx.step_error {
        attention.push(json!({ "code": attention_code(e), "detail": e }));
    }
    let can_refund_now = refund_open && matches!(rec.state, State::Locked | State::RefundPending);
    let (maker_name, maker_source) = ctx
        .maker
        .clone()
        .unwrap_or_else(|| (String::new(), String::new()));
    let mut v = json!({
        "id": hex::encode(rec.id),
        "direction": terms.direction,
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
        "pay_asset": asset(c1),
        "get_asset": asset(c2),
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
        "deposit_left": deposit_left,
        "can_sweep": can_sweep,
        "payout_address": payout_address,
        "attention": attention,
        "can_cancel": can_cancel(rec, &terms, facts.deposit.as_ref().map_or(0, |(_, v)| *v)),
        "can_refund_now": can_refund_now,
        "keys_in_memory": ctx.keys_in_memory,
        "read_at": facts.read_at,
        "ltr_fees": fees_json(&rec.ltr_fees),
    });
    put_amount(&mut v, "pay", Amount::from_units(terms.amount_c1));
    put_amount(&mut v, "get", Amount::from_units(terms.amount_c2));
    v
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn attention_codes_from_engine_notes() {
        for (note, code) in [
            ("sources disagree: tips 3 blocks apart", "sources_disagree"),
            ("not funding: the Bitcoin tip is stale", "tip_stale"),
            (
                "waiting for a confirmed deposit: 0 of at least 100000 sats",
                "waiting_for_deposit",
            ),
            (
                "the maker has not locked: the refund opens at T1",
                "maker_late",
            ),
            ("claim not sent yet: http: timeout", "not_sent"),
            ("the lock is already spent", "lock_spent"),
            (
                "the refund is stuck and pays elsewhere: no CPFP possible",
                "refund_stuck",
            ),
            (
                "the wallet is locked: unlock it to derive the keys",
                "unlock_needed",
            ),
            (
                "the recovery words do not hold the amount this swap agreed on: confirm the amount \
                 found in the maker's lock to claim it",
                "confirm_amount",
            ),
            ("something else", "other"),
        ] {
            assert_eq!(attention_code(note), code, "{note}");
        }
    }

    use ltr_crypto::mldsa::SecretKey;
    use ltr_primitives::Network;
    use ltr_swap::net::BtcNetwork;
    use ltr_swap::record::{Payout, Role};
    use ltr_swap::terms::Signed;

    fn terms(direction: Direction) -> Terms {
        Terms {
            swap_id: [1; 16],
            networks: SwapNetworks {
                lataris: Network::Regtest,
                bitcoin: BtcNetwork::Regtest,
            },
            direction,
            amount_c1: 100_000,
            amount_c2: 41_000_000_000,
            hash_lock: [9; 32],
            t1: 2_000_000_000,
            t2: 1_999_000_000,
            fund_by: 1_000_600,
            lock_by: 1_001_800,
            confirmations_c1: 2,
            confirmations_c2: 3,
            taker_ltr_pk: SecretKey::from_seed(&[1; 32]).public_key(),
            maker_ltr_pk: SecretKey::from_seed(&[2; 32]).public_key(),
            taker_btc_pk: [2; 33],
            maker_btc_pk: [3; 33],
            lataris_root: [4; 32],
            btc_script_pubkey: vec![0; 34],
        }
    }

    fn record(direction: Direction, state: State) -> SwapRecord {
        SwapRecord {
            id: [1; 16],
            role: Role::Taker,
            n: 0,
            terms: Signed {
                bytes: terms(direction).encode(),
                signature: vec![],
            },
            maker_pk: vec![],
            state,
            own_lock: None,
            own_outpoint: None,
            other_outpoint: None,
            claim: None,
            refund_ladder: vec![],
            refund: None,
            cpfp: None,
            bumped_at: None,
            preimage: None,
            payout: Payout {
                btc_script: vec![],
                ltr_address: "lt1…".into(),
            },
            memo_nonce: [0; 4],
            maker_url: Some("https://halden.example".into()),
            sibling: None,
            restored: false,
            attention: vec![],
            log: vec![],
            version: 0,
            ltr_fees: LtrFees::default(),
            sweeps: Vec::new(),
            confirmed_amount: None,
            watch: None,
        }
    }

    #[test]
    fn status_shows_what_the_deposit_address_holds() {
        let ctx = StatusContext {
            now: 1_000_000,
            keys_in_memory: true,
            ..StatusContext::default()
        };
        let rec = record(Direction::SellBtcForLtr, State::Abandoned);
        let v = status_json(&rec, &ChainFacts::default(), &ctx);
        assert_eq!(v["deposit_left"], Value::Null);
        assert_eq!(v["can_sweep"], false);
        let left = ChainFacts {
            deposit_left: Some(("bcrt1q…".into(), 50_000, 30_000, Some("unconfirmed"))),
            ..ChainFacts::default()
        };
        let v = status_json(&rec, &left, &ctx);
        assert_eq!(v["deposit_left"]["total_units"], 50_000);
        assert_eq!(v["deposit_left"]["sweepable_units"], 30_000);
        assert_eq!(v["deposit_left"]["held"], "unconfirmed");
        assert_eq!(v["can_sweep"], true);
    }

    /// A restored swap whose maker lock is there asks for its amount until it is confirmed; one
    /// under the restore minimum has nothing to confirm.
    #[test]
    fn a_restored_swap_asks_for_its_amount() {
        let ctx = StatusContext {
            keys_in_memory: true,
            ..StatusContext::default()
        };
        let facts = ChainFacts {
            maker_lock: Some(0),
            ..ChainFacts::default()
        };
        let mut rec = record(Direction::SellBtcForLtr, State::Locked);
        assert_eq!(status_json(&rec, &facts, &ctx)["can_confirm"], false);
        rec.restored = true;
        let v = status_json(&rec, &facts, &ctx);
        assert_eq!(v["can_confirm"], true);
        assert_eq!(v["next"], "confirm_amount");
        assert_eq!(v["get"], "410.00000000");
        assert_eq!(
            status_json(&rec, &ChainFacts::default(), &ctx)["next"],
            "wait_maker_lock"
        );
        rec.confirmed_amount = Some(1);
        assert_eq!(status_json(&rec, &facts, &ctx)["can_confirm"], true);
        rec.confirmed_amount = Some(41_000_000_000);
        let v = status_json(&rec, &facts, &ctx);
        assert_eq!(v["can_confirm"], false);
        assert_eq!(v["next"], "wait_confirmations");
        rec.confirmed_amount = None;
        let mut small = terms(Direction::SellBtcForLtr);
        small.amount_c2 = 599_999;
        rec.terms.bytes = small.encode();
        assert_eq!(status_json(&rec, &facts, &ctx)["can_confirm"], false);
    }

    #[test]
    fn status_maps_every_state_to_a_step_and_next_action() {
        let ctx = StatusContext {
            now: 1_000_000,
            keys_in_memory: true,
            maker: Some(("Halden".into(), "added".into())),
            ..StatusContext::default()
        };
        let sell_btc = Direction::SellBtcForLtr;
        let t = terms(sell_btc);
        // Buying LTR: first the deposit, then the funding from it.
        let rec = record(sell_btc, State::Accepted);
        let short = ChainFacts {
            deposit: Some(("bcrt1q…".into(), 50_000)),
            funding_fee: 700,
            mtp_c1: Some((1_999_990_000, 1_999_990_100)),
            ..ChainFacts::default()
        };
        let v = status_json(&rec, &short, &ctx);
        assert_eq!(v["next"], "send_deposit");
        assert_eq!(v["step"], 1);
        assert_eq!(v["deposit"]["at_least_units"], 100_700);
        assert_eq!(v["deposit"]["received_units"], 50_000);

        assert_eq!(v["pay_asset"], "BTC");
        assert_eq!(v["get_asset"], "LTR");
        assert_eq!(v["refund_in"], 10_000);
        assert_eq!(v["refund_open"], false);
        assert_eq!(
            v["can_cancel"], false,
            "BTC already reached the deposit address"
        );
        assert_eq!(v["maker"]["name"], "Halden");
        let empty = ChainFacts {
            deposit: Some(("bcrt1q…".into(), 0)),
            ..short.clone()
        };
        assert_eq!(status_json(&rec, &empty, &ctx)["can_cancel"], true);
        assert_eq!(v["fund_by_in"], 600);
        // Known before the maker locks: what its lock must reach before the claim.
        assert_eq!(v["maker_lock_needed"], 3);
        assert_eq!(v["own_lock_needed"], 2);
        let enough = ChainFacts {
            deposit: Some(("bcrt1q…".into(), 100_700)),
            funding_fee: 700,
            ..ChainFacts::default()
        };
        assert_eq!(next_of(&rec, &t, &enough, true), "fund");
        // Waiting for the maker, then for its confirmations, then the claim.
        let rec = record(sell_btc, State::Locked);
        let mut f = ChainFacts::default();
        assert_eq!(next_of(&rec, &t, &f, true), "wait_maker_lock");
        f.maker_lock = Some(1);
        assert_eq!(next_of(&rec, &t, &f, true), "wait_confirmations");
        f.maker_lock = Some(3);
        assert_eq!(next_of(&rec, &t, &f, true), "claim");
        assert_eq!(next_of(&rec, &t, &f, false), "unlock");
        assert_eq!(step_of(rec.state), 2);
        for (state, next) in [
            (State::Claiming, "wait_claim"),
            (State::Done, "none"),
            (State::RefundPending, "wait_refund_time"),
            (State::Refunding, "wait_refund"),
            (State::Refunded, "none"),
            (State::Lost, "none"),
            (State::Abandoned, "none"),
        ] {
            let rec = record(sell_btc, state);
            assert_eq!(next_of(&rec, &t, &f, true), next, "{state:?}");
            assert!(!can_cancel(&rec, &t, 0), "{state:?}");
        }
        // Open: the refund can be sent now.
        let open = ChainFacts {
            mtp_c1: Some((2_000_000_001, 2_000_000_100)),
            ..ChainFacts::default()
        };
        let v = status_json(&record(sell_btc, State::RefundPending), &open, &ctx);
        assert_eq!(v["refund_open"], true);
        assert_eq!(v["refund_in"], 0);
        assert_eq!(v["can_refund_now"], true);
        // Selling LTR after the own lock: cancel only through the joint leaf, while the maker has
        // not locked.
        let mut rec = record(Direction::SellLtrForBtc, State::Locked);
        let tl = terms(Direction::SellLtrForBtc);
        assert!(!can_cancel(&rec, &tl, 0), "the lock is not seen yet");
        rec.own_outpoint = Some(LockOutPoint::Lataris {
            outpoint: ltr_swap::lataris::LtrOutPoint {
                txid: [5; 32],
                vout: 0,
            },
        });
        assert!(can_cancel(&rec, &tl, 0));
        rec.other_outpoint = Some(LockOutPoint::Bitcoin {
            outpoint: ltr_swap::btc::tx::OutPoint {
                txid: [6; 32],
                vout: 0,
            },
        });
        assert!(!can_cancel(&rec, &tl, 0), "the maker has locked");
        let v = status_json(&rec, &ChainFacts::default(), &ctx);
        assert_eq!(v["maker_lock"]["chain"], "bitcoin");
        assert_eq!(v["own_lock"]["chain"], "lataris");
    }

    #[test]
    fn the_fee_bumps_of_the_lataris_side_are_listed() {
        use ltr_swap::lataris::bump::{BumpAction, LtrBump, LtrTxKind};
        let ctx = StatusContext::default();
        let mut rec = record(Direction::SellBtcForLtr, State::Claiming);
        assert_eq!(
            status_json(&rec, &ChainFacts::default(), &ctx)["ltr_fees"],
            json!([])
        );
        rec.ltr_fees.bumps = vec![
            LtrBump {
                time: 1_000,
                height: 50,
                kind: LtrTxKind::Claim,
                action: BumpAction::Replaced,
                txid: [7; 32],
                replaces: Some([6; 32]),
                fee_before: 1_600,
                fee: 3_200,
                from_wallet: 0,
            },
            LtrBump {
                time: 900,
                height: 40,
                kind: LtrTxKind::Lock,
                action: BumpAction::Child,
                txid: [8; 32],
                replaces: None,
                fee_before: 2_400,
                fee: 4_800,
                from_wallet: 2_400,
            },
        ];
        let v = status_json(&rec, &ChainFacts::default(), &ctx);
        let b = &v["ltr_fees"];
        assert_eq!(b[0]["kind"], "claim");
        assert_eq!(b[0]["action"], "replaced");
        assert_eq!(b[0]["fee_units"], 3_200);
        assert_eq!(b[0]["fee_before_units"], 1_600);
        assert_eq!(b[0]["from_wallet_units"], 0);
        assert_eq!(b[0]["time"], 1_000);
        assert_eq!(
            b[0]["txid"],
            ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes([7; 32])).to_string()
        );
        assert_eq!(
            b[0]["replaces"],
            ltr_primitives::Txid(ltr_crypto::Hash256::from_bytes([6; 32])).to_string()
        );
        assert_eq!(b[1]["action"], "child");
        assert_eq!(b[1]["from_wallet_units"], 2_400);
        assert_eq!(b[1]["replaces"], Value::Null);
        assert_eq!(
            attention_code("claim: the fee is at the cap (100000 units): not raised further"),
            "fee_capped"
        );
    }

    #[test]
    fn every_state_has_a_step() {
        assert_eq!(step_of(State::Accepted), 1);
        assert_eq!(step_of(State::Locked), 2);
        assert_eq!(step_of(State::Claiming), 3);
        assert_eq!(step_of(State::Done), 3);
        assert_eq!(step_of(State::RefundPending), 2);
        assert_eq!(step_of(State::Refunded), 2);
        assert_eq!(step_of(State::Abandoned), 1);
    }
}
