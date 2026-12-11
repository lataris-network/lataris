//! Payments the wallet shows: what the notifications and the "Recent payments" list are made of.
//!
//! The wallet service's `listtransactions` is read on the supervisor's poll. A [`Watcher`] compares
//! each reading with the one before and says which payments are new ([`Event::Received`]) and which
//! have reached a block ([`Event::Confirmed`]). It stays quiet about everything that was already
//! there when the app started, about payments found while the wallet is still catching up with the
//! node (a restore would otherwise notify once per old payment), and about mining rewards; and it
//! folds a burst into one [`Event::Several`].

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

/// The most notifications one reading may raise by itself; more become one [`Event::Several`].
pub const MAX_EVENTS: usize = 3;
/// The most payments the screen lists.
pub const MAX_LISTED: usize = 8;
/// Units in one coin.
pub const COIN: u64 = 100_000_000;

/// Where a transaction stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Standing {
    /// Seen, not in a block yet.
    Pending,
    /// In a block.
    Confirmed,
    /// Replaced or expired.
    Dropped,
}

/// One wallet transaction, from `listtransactions`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Payment {
    /// The transaction id.
    pub txid: String,
    /// What the wallet gained (positive) or lost (negative) in units, fee included.
    pub net_units: i64,
    /// Where it stands.
    pub standing: Standing,
    /// Blocks on top, this one included (0 while pending).
    pub confirmations: u64,
    /// When the wallet first saw it (Unix seconds).
    pub time: Option<u64>,
    /// Whether it is a mining reward.
    pub coinbase: bool,
}

/// What happened since the last reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A payment arrived (not yet in a block, or just in one).
    Received {
        /// The units.
        units: u64,
    },
    /// A payment seen before reached a block.
    Confirmed {
        /// The units.
        units: u64,
    },
    /// More than [`MAX_EVENTS`] payments at once.
    Several {
        /// How many.
        count: usize,
    },
}

/// The transactions in a `listtransactions` answer; entries without an id are left out.
pub fn parse(v: &Value) -> Vec<Payment> {
    let Some(list) = v.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|t| {
            let txid = t.get("txid")?.as_str()?.to_owned();
            let units = |key: &str| t.get(key).and_then(Value::as_i64).unwrap_or(0);
            let standing = match t.get("status").and_then(Value::as_str) {
                Some("confirmed") => Standing::Confirmed,
                Some("dropped") => Standing::Dropped,
                _ => Standing::Pending,
            };
            Some(Payment {
                txid,
                net_units: units("received_units").saturating_sub(units("sent_units")),
                standing,
                confirmations: t.get("confirmations").and_then(Value::as_u64).unwrap_or(0),
                time: t.get("time").and_then(Value::as_u64),
                coinbase: t.get("coinbase").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// Compares readings of the wallet's transactions.
#[derive(Debug, Default)]
pub struct Watcher {
    seeded: bool,
    seen: HashMap<String, Standing>,
}

impl Watcher {
    /// A watcher that has seen nothing; its first reading only becomes the baseline.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget everything (the wallet changed, or the app was restarted with other settings).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Take a reading. `settled` is whether the wallet has caught up with the node: while it has
    /// not, what it finds is recorded but raises nothing.
    pub fn observe(&mut self, txs: &[Payment], settled: bool) -> Vec<Event> {
        let first = !self.seeded;
        self.seeded = true;
        let mut events = Vec::new();
        for tx in txs {
            let before = self.seen.insert(tx.txid.clone(), tx.standing);
            if first || !settled || tx.coinbase || tx.net_units <= 0 {
                continue;
            }
            let units = tx.net_units.unsigned_abs();
            match (before, tx.standing) {
                // New, and not in a block yet.
                (None, Standing::Pending) => events.push(Event::Received { units }),
                // New, and in the newest block: it arrived with that block. Deeper means it is
                // history the wallet only now learned of.
                (None, Standing::Confirmed) if tx.confirmations <= 1 => {
                    events.push(Event::Received { units });
                }
                (Some(Standing::Pending), Standing::Confirmed) => {
                    events.push(Event::Confirmed { units });
                }
                _ => {}
            }
        }
        if events.len() > MAX_EVENTS {
            return vec![Event::Several {
                count: events.len(),
            }];
        }
        events
    }
}

/// The payments the screen lists: the newest [`MAX_LISTED`] that are not dropped.
pub fn recent(txs: &[Payment]) -> Vec<Payment> {
    txs.iter()
        .filter(|t| t.standing != Standing::Dropped)
        .take(MAX_LISTED)
        .cloned()
        .collect()
}

/// `units` as coins in the shortest exact form, the whole part grouped by thin spaces:
/// `1 234.5`, `0.00000001`.
pub fn format_ltr(units: u64) -> String {
    let (whole, frac) = (units / COIN, units % COIN);
    let digits = whole.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push('\u{2009}');
        }
        grouped.push(c);
    }
    if frac == 0 {
        grouped
    } else {
        let f = format!("{frac:08}");
        format!("{grouped}.{}", f.trim_end_matches('0'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tx(id: &str, net: i64, standing: Standing, confirmations: u64) -> Payment {
        Payment {
            txid: id.to_owned(),
            net_units: net,
            standing,
            confirmations,
            time: Some(1),
            coinbase: false,
        }
    }

    #[test]
    fn listtransactions_is_read_field_by_field() {
        let v = json!([
            {"txid":"aa","status":"confirmed","confirmations":3,"received":"1.5","received_units":150_000_000,
             "sent":"0","sent_units":0,"time":1_700_000_000,"coinbase":false},
            {"txid":"bb","status":"pending","confirmations":0,"received_units":0,"sent_units":500,"fee_units":10},
            {"status":"pending"},
            {"txid":"cc","status":"dropped","received_units":9,"coinbase":true}
        ]);
        let p = parse(&v);
        assert_eq!(p.len(), 3, "an entry without an id is left out");
        assert_eq!(
            (p[0].net_units, p[0].standing, p[0].confirmations),
            (150_000_000, Standing::Confirmed, 3)
        );
        assert_eq!(p[1].net_units, -500);
        assert_eq!(p[2].standing, Standing::Dropped);
        assert!(p[2].coinbase);
        assert!(parse(&json!({"not":"a list"})).is_empty());
    }

    #[test]
    fn the_first_reading_is_only_the_baseline() {
        let mut w = Watcher::new();
        let old = [
            tx("a", 100, Standing::Pending, 0),
            tx("b", 200, Standing::Confirmed, 1),
        ];
        assert!(w.observe(&old, true).is_empty());
        // The same again: nothing is new.
        assert!(w.observe(&old, true).is_empty());
    }

    #[test]
    fn a_new_payment_is_received_then_confirmed_once() {
        let mut w = Watcher::new();
        assert!(w.observe(&[], true).is_empty());
        let pending = [tx("a", 250_000_000, Standing::Pending, 0)];
        assert_eq!(
            w.observe(&pending, true),
            [Event::Received { units: 250_000_000 }]
        );
        assert!(w.observe(&pending, true).is_empty(), "told once");
        let block = [tx("a", 250_000_000, Standing::Confirmed, 1)];
        assert_eq!(
            w.observe(&block, true),
            [Event::Confirmed { units: 250_000_000 }]
        );
        assert!(w.observe(&block, true).is_empty());
        let deeper = [tx("a", 250_000_000, Standing::Confirmed, 2)];
        assert!(w.observe(&deeper, true).is_empty());
    }

    #[test]
    fn a_payment_first_seen_in_a_block_counts_as_received_only_when_the_block_is_new() {
        let mut w = Watcher::new();
        w.observe(&[], true);
        let fresh = tx("fresh", 5, Standing::Confirmed, 1);
        let history = tx("history", 5, Standing::Confirmed, 40);
        assert_eq!(
            w.observe(&[fresh, history], true),
            [Event::Received { units: 5 }]
        );
    }

    #[test]
    fn payments_out_mining_rewards_and_a_wallet_still_syncing_raise_nothing() {
        let mut w = Watcher::new();
        w.observe(&[], true);
        let mut reward = tx("r", 5_000_000_000, Standing::Pending, 0);
        reward.coinbase = true;
        let out = tx("o", -300, Standing::Pending, 0);
        let zero = tx("z", 0, Standing::Pending, 0);
        assert!(w.observe(&[reward, out, zero], true).is_empty());
        // Found while the wallet is catching up: recorded, not announced, and not announced later.
        let found = tx("late", 77, Standing::Pending, 0);
        assert!(w.observe(std::slice::from_ref(&found), false).is_empty());
        assert!(w.observe(&[found], true).is_empty());
    }

    #[test]
    fn a_burst_becomes_one_event() {
        let mut w = Watcher::new();
        w.observe(&[], true);
        let few: Vec<Payment> = (0..3)
            .map(|i| tx(&format!("f{i}"), 1, Standing::Pending, 0))
            .collect();
        assert_eq!(w.observe(&few, true).len(), 3);
        let many: Vec<Payment> = (0..4)
            .map(|i| tx(&format!("m{i}"), 1, Standing::Pending, 0))
            .collect();
        assert_eq!(w.observe(&many, true), [Event::Several { count: 4 }]);
    }

    #[test]
    fn a_reset_forgets_the_baseline() {
        let mut w = Watcher::new();
        w.observe(&[tx("a", 1, Standing::Pending, 0)], true);
        w.reset();
        assert!(
            w.observe(&[tx("b", 1, Standing::Pending, 0)], true)
                .is_empty()
        );
    }

    #[test]
    fn the_list_leaves_out_dropped_payments_and_stops_at_eight() {
        let mut v: Vec<Payment> = (0..12)
            .map(|i| tx(&format!("t{i}"), 1, Standing::Confirmed, 5))
            .collect();
        v[0].standing = Standing::Dropped;
        let r = recent(&v);
        assert_eq!(r.len(), MAX_LISTED);
        assert_eq!(r[0].txid, "t1");
    }

    #[test]
    fn amounts_are_exact_with_thin_space_grouping() {
        assert_eq!(format_ltr(0), "0");
        assert_eq!(format_ltr(1), "0.00000001");
        assert_eq!(format_ltr(150_000_000), "1.5");
        assert_eq!(
            format_ltr(123_456_789_012_345_678),
            "1\u{2009}234\u{2009}567\u{2009}890.12345678"
        );
        assert_eq!(format_ltr(100_000_000_000), "1\u{2009}000");
        assert_eq!(format_ltr(999 * COIN), "999");
    }
}
