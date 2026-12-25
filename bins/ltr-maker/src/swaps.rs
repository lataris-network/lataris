//! What an operator reads of the open swaps: `ltr-maker swaps`, and the log line of a swap that goes
//! into watching. Neither shows a key or an x.

use std::collections::HashSet;

use ltr_swap::chain::ChainId;
use ltr_swap::eth::record::EvmSwapRecord;
use ltr_swap::record::{LogEntry, State, SwapRecord, Watch};

/// One open swap.
struct Line<'a> {
    id: [u8; 16],
    gives: String,
    gets: String,
    state: State,
    watch: Option<&'a Watch>,
    attention: &'a [String],
    log: &'a [LogEntry],
}

/// The open swaps, one after the other: id, what the maker gives and gets (in the smallest units), the
/// state, the last event and the notes of the last step.
pub fn open_swaps(btc: &[SwapRecord], evm: &[EvmSwapRecord]) -> Vec<String> {
    let mut lines: Vec<Line<'_>> = Vec::new();
    for r in btc.iter().filter(|r| !r.state.is_final()) {
        let t = r.terms().ok();
        let amount = |c2: bool| {
            t.as_ref().map_or_else(unread, |t| {
                let (chain, amount) = if c2 {
                    (t.direction.c2(), t.amount_c2)
                } else {
                    (t.direction.c1(), t.amount_c1)
                };
                format!(
                    "{amount} {}",
                    if chain == ChainId::Bitcoin {
                        "BTC"
                    } else {
                        "LTR"
                    }
                )
            })
        };
        lines.push(Line {
            id: r.id,
            gives: amount(true),
            gets: amount(false),
            state: r.state,
            watch: r.watch.as_ref(),
            attention: &r.attention,
            log: &r.log,
        });
    }
    for r in evm.iter().filter(|r| !r.state.is_final()) {
        let t = r.terms().ok();
        let amount = |c2: bool| {
            t.as_ref().map_or_else(unread, |t| {
                let (chain, amount) = if c2 {
                    (t.pair.direction.c2(), t.amount_c2)
                } else {
                    (t.pair.direction.c1(), t.amount_c1)
                };
                let unit = if chain == ChainId::Ethereum {
                    t.pair.asset.symbol()
                } else {
                    "LTR"
                };
                format!("{amount} {unit}")
            })
        };
        lines.push(Line {
            id: r.id,
            gives: amount(true),
            gets: amount(false),
            state: r.state,
            watch: r.watch.as_ref(),
            attention: &r.attention,
            log: &r.log,
        });
    }
    lines.iter().flat_map(shown).collect()
}

fn unread() -> String {
    "?".into()
}

fn shown(l: &Line<'_>) -> Vec<String> {
    let mut state = format!("{:?}", l.state).to_lowercase();
    if let Some(w) = l.watch {
        state.push_str(if w.at_risk {
            ", watched: coins of this maker may be at risk"
        } else {
            ", watched: nothing at risk seen"
        });
    }
    let mut out = vec![format!(
        "{}  gives {} for {}  {state}",
        hex::encode(l.id),
        l.gives,
        l.gets
    )];
    if let Some(e) = l.log.last() {
        out.push(format!("  last: {}", plain(&e.event)));
    }
    out.extend(l.attention.iter().map(|a| format!("  note: {}", plain(a))));
    out
}

/// `s` on one line, without control characters: a note can hold what a server answered.
fn plain(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The swaps seen going into watching, so that each is logged once.
#[derive(Debug, Default)]
pub struct Watched(HashSet<[u8; 16]>);

impl Watched {
    /// Whether swap `id`, in `state` after a step, is to be logged now.
    pub fn is_new(&mut self, id: [u8; 16], state: State) -> bool {
        state == State::Watching && self.0.insert(id)
    }
}

/// What the operator should know of a swap that goes into watching: why nothing is locked (its last
/// event), what the kit does, where to look.
pub fn watching_line(own: ChainId, log: &[LogEntry]) -> String {
    let why = log
        .iter()
        .rev()
        .find_map(|e| e.event.strip_prefix("Watching: "))
        .unwrap_or("not locking");
    format!(
        "{}. This maker's lock would be on {own:?}. The swap stays open: the kit claims the taker's lock \
         if x is shown, and takes back after T2 what is unspent at its own. If you put an older copy of \
         swaps.redb back, this is expected; `ltr-maker swaps` shows the open swaps",
        plain(why)
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn record(id: u8, state: &str, extra: &str) -> EvmSwapRecord {
        serde_json::from_str(&format!(
            r#"{{"id":[{id},1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"role":"maker","n":0,"terms":{{"bytes":"01","signature":"02"}},"maker_pk":"03","state":"{state}","ltr_lock":null,"ltr_outpoint":null,"ltr_claim":null,"ltr_refund":null,"eth_memo":"","eth_lock":null,"eth_txs":[],"preimage":[9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9],"payout_ltr":"x","payout_eth":"0x0000000000000000000000000000000000000001","memo_nonce":[0,0,0,0],"maker_url":null,"sibling":null,"restored":false,"attention":["one answer:\u001b[31m\nred"],"log":[{{"time":1,"event":"terms signed"}},{{"time":2,"event":"Watching: paused: not locking"}}]{extra}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn open_swaps_are_listed_with_state_and_notes() {
        let watch = r#","watch":{"next":5,"at_risk":true,"busy":true,"found":[],"refunding":null}"#;
        let book = [
            record(1, "done", ""),
            record(2, "watching", watch),
            record(3, "locked", ""),
        ];
        let out = open_swaps(&[], &book);
        assert_eq!(out.len(), 6, "two of three are open: {out:?}");
        assert!(out[0].starts_with("0201"), "{}", out[0]);
        assert!(out[0].contains("watching, watched: coins of this maker may be at risk"));
        assert_eq!(out[1], "  last: Watching: paused: not locking");
        assert_eq!(
            out[2], "  note: one answer: [31m red",
            "no control characters"
        );
        assert!(out[3].ends_with("  locked"), "{}", out[3]);
        let all = out.join("\n");
        assert!(
            !all.contains("09090909") && !all.contains("9, 9"),
            "no x: {all}"
        );
    }

    #[test]
    fn a_swap_that_goes_into_watching_is_logged_once() {
        let mut seen = Watched::default();
        assert!(!seen.is_new([1; 16], State::Locked));
        assert!(seen.is_new([1; 16], State::Watching));
        assert!(!seen.is_new([1; 16], State::Watching));
        assert!(seen.is_new([2; 16], State::Watching));
        let line = watching_line(ChainId::Bitcoin, &record(1, "watching", "").log);
        assert!(line.starts_with("paused: not locking. "), "{line}");
        assert!(
            line.contains("on Bitcoin") && !line.contains('\n'),
            "{line}"
        );
    }
}
