//! The transaction history as CSV (`exporttransactions`, docs/WALLET.md, "Exporting the
//! history"), safe to open in a spreadsheet.

use std::fmt::Write as _;

use ltr_primitives::{Address, Amount, COIN};

use super::Wallet;
use crate::store::TxStatus;

/// The columns, in order: fixed, so a script reading the file can rely on them.
pub const CSV_COLUMNS: [&str; 8] = [
    "time",
    "txid",
    "kind",
    "amount",
    "fee",
    "confirmations",
    "label",
    "address",
];

/// The UTF-8 byte order mark that starts a history *file* (the CLI's and the web wallet's
/// download), so a spreadsheet that guesses the encoding (Excel opening a `.csv`) reads labels
/// as UTF-8. The text over RPC ([`Wallet::transactions_csv`]) has none.
pub const CSV_FILE_BOM: &str = "\u{FEFF}";

/// `YYYY-MM-DDTHH:MM:SSZ` (UTC) for Unix seconds `unix`.
pub fn iso8601(unix: u64) -> String {
    // Howard Hinnant's days-to-civil algorithm, on days since 1970-01-01 shifted to 0000-03-01.
    let z = unix / 86_400 + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let secs = unix % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3_600,
        secs % 3_600 / 60,
        secs % 60
    )
}

/// Characters that make a spreadsheet read a cell as a formula (or that some read past): `=`,
/// `+`, `-`, `@`, tab, carriage return, line feed, and their full-width forms.
const FORMULA_STARTS: [char; 11] = [
    '=', '+', '-', '@', '\t', '\r', '\n', '\u{FF1D}', '\u{FF0B}', '\u{FF0D}', '\u{FF20}',
];

/// One text cell: a text that a spreadsheet could take for a formula (its first character that
/// is not a space is one of [`FORMULA_STARTS`]) gets a leading `'`, which spreadsheets show as
/// text; then the cell is quoted, with `"` doubled (RFC 4180).
pub fn csv_cell(text: &str) -> String {
    let risky = text
        .trim_start_matches(' ')
        .starts_with(|c: char| FORMULA_STARTS.contains(&c));
    let body = if risky {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    format!("\"{}\"", body.replace('"', "\"\""))
}

/// A signed amount of units as an exact decimal of LTR: `-1.50000000`.
fn signed_ltr(units: i128) -> String {
    let coin = i128::from(COIN);
    let sign = if units < 0 { "-" } else { "" };
    let abs = units.unsigned_abs();
    let coin = coin.unsigned_abs();
    format!("{sign}{}.{:08}", abs / coin, abs % coin)
}

impl Wallet {
    /// The history as CSV ([`CSV_COLUMNS`], a header line, CRLF line ends), newest first,
    /// without dropped transactions (they never happened).
    ///
    /// `amount` is the change in the wallet's balance without the fee: positive for a receipt,
    /// negative for a payment, 0 for a payment to itself. `fee` is what the wallet paid in fees
    /// (empty when it paid none), so the balance changed by `amount - fee`. `label` is the
    /// transaction's label, else that of the first listed address with one. `address` is where
    /// the payment went (the outputs that leave the wallet), or for a receipt the wallet's own
    /// addresses that it paid; several are separated by spaces.
    pub fn transactions_csv(&self) -> String {
        let mut out = CSV_COLUMNS.join(",");
        out.push_str("\r\n");
        for s in self.history() {
            // Nor a claim on one of its vaults, which moves nothing in the balance the file is about.
            let moves = s.received > Amount::ZERO || s.sent > Amount::ZERO;
            if s.status == TxStatus::Dropped || (s.vault_claim.is_some() && !moves) {
                continue;
            }
            let Some(rec) = self.txs.get(&s.txid) else {
                continue;
            };
            let paid_fee = s.fee.filter(|_| s.sent > Amount::ZERO);
            let net = i128::from(s.received.units()) - i128::from(s.sent.units())
                + i128::from(paid_fee.map_or(0, Amount::units));
            let kind = if s.coinbase {
                "mined"
            } else if net < 0 {
                "send"
            } else if net == 0 && s.sent > Amount::ZERO {
                "self"
            } else {
                "receive"
            };
            // A payment lists where it went; anything else, the wallet's own addresses.
            let outgoing = kind == "send";
            let addresses: Vec<String> = rec
                .tx
                .outputs
                .iter()
                .filter(|o| self.is_mine(&o.lock) != outgoing)
                .filter_map(|o| Address::from_lock(&o.lock, self.network()))
                .map(|a| a.to_string())
                .fold(Vec::new(), |mut v, a| {
                    if !v.contains(&a) {
                        v.push(a);
                    }
                    v
                });
            let label = self
                .tx_labels
                .get(&s.txid)
                .cloned()
                .or_else(|| addresses.iter().find_map(|a| self.labels.get(a).cloned()));
            let _ = write!(
                out,
                "{},{},{},{},{},{},{},{}\r\n",
                csv_cell(&iso8601(s.time)),
                csv_cell(&s.txid.to_string()),
                csv_cell(kind),
                signed_ltr(net),
                paid_fee.map_or_default(|f| f.to_string()),
                s.confirmations,
                csv_cell(label.as_deref().unwrap_or("")),
                csv_cell(&addresses.join(" ")),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_known_dates() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso8601(1_767_225_599), "2025-12-31T23:59:59Z");
        assert_eq!(iso8601(1_767_225_600), "2026-01-01T00:00:00Z");
        assert_eq!(iso8601(4_107_542_400), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn formula_cells_are_defused_and_quotes_escaped() {
        for (input, want) in [
            (
                "=HYPERLINK(\"http://x\")",
                "\"'=HYPERLINK(\"\"http://x\"\")\"",
            ),
            ("+1", "\"'+1\""),
            ("-2+3", "\"'-2+3\""),
            ("@SUM(A1)", "\"'@SUM(A1)\""),
            ("  =1", "\"'  =1\""),
            ("\u{FF1D}1", "\"'\u{FF1D}1\""),
            ("\tx", "\"'\tx\""),
            ("Rent, March", "\"Rent, March\""),
            ("a=b", "\"a=b\""),
            ("", "\"\""),
        ] {
            assert_eq!(csv_cell(input), want, "{input:?}");
        }
    }

    #[test]
    fn signed_amounts_are_exact() {
        assert_eq!(signed_ltr(-150_000_000), "-1.50000000");
        assert_eq!(signed_ltr(1), "0.00000001");
        assert_eq!(signed_ltr(0), "0.00000000");
        assert_eq!(signed_ltr(-i128::from(u64::MAX)), "-184467440737.09551615");
    }
}
