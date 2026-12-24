//! Payment requests ([WAL-8]): `lataris:` payment URIs (BIP21-style) and invoices.
//!
//! A URI names the address to pay and, optionally, an exact amount, a label and a message:
//! `lataris:<address>?amount=<LTR>&label=<text>&message=<text>`. Amounts are parsed into integer
//! units (never floats). Invoices are payment requests the wallet remembers, each on a fresh
//! receive address; their status is recomputed from the wallet's own transactions every time it
//! is asked for, so it follows reorganisations and survives restarts.

use std::fmt::{self, Write as _};

use ltr_primitives::{Address, Amount, COIN, Network, Txid};
use serde_json::{Value, json};

use crate::error::{Result, WalletError};

/// The URI scheme (compared without regard to case when parsing).
pub const URI_SCHEME: &str = "lataris";
/// The longest URI the wallet reads, in bytes.
pub const MAX_URI_LEN: usize = 4_096;
/// The longest label or message, in characters.
pub const MAX_TEXT_CHARS: usize = 256;
/// How long an invoice waits for payment when no expiry is given (seconds).
pub const DEFAULT_INVOICE_EXPIRY: u64 = 86_400;
/// The longest expiry an invoice may have (seconds): a year.
pub const MAX_INVOICE_EXPIRY: u64 = 365 * 86_400;

/// A parsed `lataris:` URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaymentUri {
    /// The address to pay, valid for the network the URI was parsed for.
    pub address: Address,
    /// The exact amount asked for.
    pub amount: Option<Amount>,
    /// Who or what the payment is for (shown, never trusted).
    pub label: Option<String>,
    /// A note from the payee (shown, never trusted).
    pub message: Option<String>,
}

fn bad(m: impl fmt::Display) -> WalletError {
    WalletError::Invalid(format!("payment URI: {m}"))
}

/// `%XX` escapes decoded into UTF-8 text. `+` stays a plus sign (RFC 3986, not form encoding).
fn percent_decode(raw: &str) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            // Two hex digits exactly (`from_str_radix` alone would take a sign).
            let hex = bytes
                .get(i + 1..i + 3)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| bad("a % must be followed by two hex digits"))?;
            out.push(hex);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| bad("percent-encoded text is not UTF-8"))
}

/// Percent-encode everything but RFC 3986 unreserved characters.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Characters a label or message may not hold: control characters, and the bidirectional
/// controls (Unicode `Bidi_Control`) that can make text display in another order than it is
/// stored: the marks U+061C, U+200E and U+200F, the embeddings and overrides U+202A–U+202E, and
/// the isolates U+2066–U+2069.
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Check a label or message: `None` when empty; refused when too long or holding forbidden
/// characters.
pub fn check_text(what: &str, text: &str) -> Result<Option<String>> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(WalletError::Invalid(format!(
            "the {what} is longer than {MAX_TEXT_CHARS} characters"
        )));
    }
    if text.chars().any(forbidden) {
        return Err(WalletError::Invalid(format!(
            "the {what} contains control or text-direction characters"
        )));
    }
    Ok(Some(text.to_owned()))
}

/// Refuse a URI that [`PaymentUri::parse`] would refuse for its length (longer than
/// [`MAX_URI_LEN`] bytes once its text is percent-encoded). A label and a message within
/// [`MAX_TEXT_CHARS`] characters each can still exceed it: one CJK character encodes to 9 bytes.
pub fn check_uri_len(uri: &PaymentUri) -> Result<()> {
    let len = uri.to_string().len();
    if len > MAX_URI_LEN {
        return Err(WalletError::Invalid(format!(
            "the label and message make the payment link {len} bytes long once encoded; at most {MAX_URI_LEN} are allowed"
        )));
    }
    Ok(())
}

/// An amount as the shortest decimal of coins: `1.5`, `0.00000001`, `21000000`.
pub fn coins_text(a: Amount) -> String {
    let whole = a.units() / COIN;
    let frac = a.units() % COIN;
    if frac == 0 {
        return whole.to_string();
    }
    let digits = format!("{frac:08}");
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

impl PaymentUri {
    /// Parse `text` ([WAL-8]) for `network`. Refused: another scheme, an address that is not
    /// valid for `network`, a malformed or zero amount (more than 8 decimals, a sign, an
    /// exponent, above 21,000,000), a repeated `amount`, `label` or `message`, bad percent
    /// escapes, and any `req-` parameter (none is understood). Other parameters are ignored.
    pub fn parse(text: &str, network: Network) -> Result<Self> {
        let s = text.trim();
        if s.len() > MAX_URI_LEN {
            return Err(bad(format!("longer than {MAX_URI_LEN} bytes")));
        }
        let (scheme, rest) = s.split_once(':').ok_or_else(|| bad("not a lataris: URI"))?;
        if !scheme.eq_ignore_ascii_case(URI_SCHEME) {
            return Err(bad("not a lataris: URI"));
        }
        let (addr, query) = match rest.split_once('?') {
            Some((a, q)) => (a, Some(q)),
            None => (rest, None),
        };
        let address =
            Address::parse_for(addr, network).map_err(|e| bad(format!("address: {e}")))?;
        let mut out = Self {
            address,
            amount: None,
            label: None,
            message: None,
        };
        let mut seen = [false; 3];
        for pair in query.into_iter().flat_map(|q| q.split('&')) {
            let (key, raw) = pair
                .split_once('=')
                .ok_or_else(|| bad(format!("parameter {pair:?} has no '='")))?;
            let slot = match key {
                "amount" => 0,
                "label" => 1,
                "message" => 2,
                k if k.to_ascii_lowercase().starts_with("req-") => {
                    return Err(bad(format!(
                        "it requires {k:?}, which this wallet does not understand"
                    )));
                }
                _ => continue,
            };
            if let Some(s) = seen.get_mut(slot) {
                if *s {
                    return Err(bad(format!("{key} is given twice")));
                }
                *s = true;
            }
            let value = percent_decode(raw)?;
            match slot {
                0 => {
                    let a: Amount = value.parse().map_err(|_| {
                        bad("amount must be a decimal number of LTR with at most 8 decimals")
                    })?;
                    if a == Amount::ZERO {
                        return Err(bad("amount must be more than zero"));
                    }
                    out.amount = Some(a);
                }
                1 => out.label = check_text("label", &value)?,
                _ => out.message = check_text("message", &value)?,
            }
        }
        Ok(out)
    }

    /// `{address, amount?, amount_units?, label?, message?}`.
    pub fn to_json(&self) -> Value {
        let mut v = json!({ "address": self.address.to_string() });
        if let Some(map) = v.as_object_mut() {
            if let Some(a) = self.amount {
                map.insert("amount".into(), json!(a.to_string()));
                map.insert("amount_units".into(), json!(a.units()));
            }
            if let Some(l) = &self.label {
                map.insert("label".into(), json!(l));
            }
            if let Some(m) = &self.message {
                map.insert("message".into(), json!(m));
            }
        }
        v
    }
}

impl fmt::Display for PaymentUri {
    /// The canonical form: lowercase scheme and address, then `amount` (shortest decimal),
    /// `label` and `message` (percent-encoded), each only when present.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{URI_SCHEME}:{}", self.address)?;
        let mut sep = '?';
        let mut put = |f: &mut fmt::Formatter<'_>, k: &str, v: &str| {
            let r = write!(f, "{sep}{k}={v}");
            sep = '&';
            r
        };
        if let Some(a) = self.amount {
            put(f, "amount", &coins_text(a))?;
        }
        if let Some(l) = &self.label {
            put(f, "label", &percent_encode(l))?;
        }
        if let Some(m) = &self.message {
            put(f, "message", &percent_encode(m))?;
        }
        Ok(())
    }
}

/// A payment request the wallet remembers ([WAL-8]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invoice {
    /// Its number in this wallet (from 1).
    pub id: u64,
    /// A receive address handed out for this invoice alone.
    pub address: Address,
    /// The amount asked for.
    pub amount: Amount,
    /// Who or what it is for.
    pub label: Option<String>,
    /// A note for the payer.
    pub message: Option<String>,
    /// When it was created (Unix seconds).
    pub created: u64,
    /// When it stops waiting for payment (Unix seconds).
    pub expires: u64,
    /// The program that made it for itself (the pay listener), so that it finds its own invoices
    /// again. Kept in the wallet database, given out nowhere; `None` for every other invoice.
    pub maker: Option<String>,
}

impl Invoice {
    /// Its payment URI.
    pub fn uri(&self) -> PaymentUri {
        PaymentUri {
            address: self.address,
            amount: Some(self.amount),
            label: self.label.clone(),
            message: self.message.clone(),
        }
    }

    /// The form kept in the wallet database.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut v = json!({
            "version": 1,
            "address": self.address.to_string(),
            "amount_units": self.amount.units(),
            "label": self.label,
            "message": self.message,
            "created": self.created,
            "expires": self.expires,
        });
        if let (Some(m), Some(o)) = (&self.maker, v.as_object_mut()) {
            o.insert("maker".into(), json!(m));
        }
        v.to_string().into_bytes()
    }

    /// Read [`Invoice::to_bytes`].
    pub(crate) fn from_bytes(id: u64, bytes: &[u8], network: Network) -> Result<Self> {
        let corrupt = |m: &str| WalletError::Db(format!("invoice {id}: {m}"));
        let v: Value = serde_json::from_slice(bytes).map_err(|_| corrupt("not JSON"))?;
        if v.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(corrupt("unknown version"));
        }
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let num = |k: &str| v.get(k).and_then(Value::as_u64).ok_or_else(|| corrupt(k));
        let address = Address::parse_for(&text("address").unwrap_or_default(), network)
            .map_err(|_| corrupt("address"))?;
        let amount = Amount::from_units(num("amount_units")?);
        if !amount.is_valid_money() {
            return Err(corrupt("amount"));
        }
        Ok(Self {
            id,
            address,
            amount,
            label: text("label"),
            message: text("message"),
            created: num("created")?,
            expires: num("expires")?,
            maker: text("maker"),
        })
    }
}

/// Where an invoice stands, from the wallet's own view of the chain. Whether the payments came
/// after the expiry is [`InvoiceStatus::late`], apart from this: a late payment is still judged
/// by its amount and confirmations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvoiceState {
    /// Nothing has paid it yet, and it has not expired.
    Unpaid,
    /// Payments in blocks do not make up the amount, and at least one payment is not in a block
    /// yet.
    Pending,
    /// Payments in blocks make up exactly the amount.
    Paid,
    /// Every payment is in a block, and together they are less than asked.
    Underpaid,
    /// Payments in blocks make up more than the amount.
    Overpaid,
    /// Nothing paid it before it expired.
    Expired,
}

impl InvoiceState {
    /// The name the API uses.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unpaid => "unpaid",
            Self::Pending => "pending",
            Self::Paid => "paid",
            Self::Underpaid => "underpaid",
            Self::Overpaid => "overpaid",
            Self::Expired => "expired",
        }
    }
}

/// One wallet transaction paying an invoice's address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvoicePayment {
    /// The transaction.
    pub txid: Txid,
    /// What it pays the address.
    pub value: Amount,
    /// Confirmations (0: not in a block yet).
    pub confirmations: u32,
    /// When the wallet first saw it (Unix seconds).
    pub seen: u64,
}

/// An invoice's status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvoiceStatus {
    /// The state.
    pub state: InvoiceState,
    /// Everything paid to the address by transactions that are not dropped.
    pub received: Amount,
    /// The part of `received` that is not in a block yet.
    pub unconfirmed: Amount,
    /// For `paid` and `overpaid`, the fewest confirmations among the deepest payments that make
    /// up the amount; for `underpaid`, the fewest of all payments; otherwise 0.
    pub confirmations: u32,
    /// Some payment arrived, and the wallet first saw every one after the expiry.
    pub late: bool,
    /// Those transactions.
    pub txids: Vec<Txid>,
}

fn sum<'a>(payments: impl IntoIterator<Item = &'a InvoicePayment>) -> Amount {
    Amount::checked_sum(payments.into_iter().map(|p| p.value)).unwrap_or(Amount::MAX_MONEY)
}

/// The status of `invoice` at `now`, given the transactions paying its address that are in the
/// active chain or the mempool ([WAL-8]). Only payments in blocks can make it `paid` or
/// `overpaid`, so a payment that is not in a block yet is never called paid, and one more such
/// payment does not take a settled invoice back to `pending`. Lateness is reported beside the
/// state, never instead of it.
pub fn invoice_status(invoice: &Invoice, payments: &[InvoicePayment], now: u64) -> InvoiceStatus {
    // Deepest first, so the confirmations reported are those of the payments that settle it.
    let mut in_blocks: Vec<&InvoicePayment> =
        payments.iter().filter(|p| p.confirmations > 0).collect();
    in_blocks.sort_by_key(|p| std::cmp::Reverse(p.confirmations));
    let confirmed = sum(in_blocks.iter().copied());
    let (state, confirmations) = if payments.is_empty() {
        let state = if now >= invoice.expires {
            InvoiceState::Expired
        } else {
            InvoiceState::Unpaid
        };
        (state, 0)
    } else if confirmed >= invoice.amount {
        let mut total = Amount::ZERO;
        let mut fewest = 0;
        for p in &in_blocks {
            total = total.checked_add(p.value).unwrap_or(Amount::MAX_MONEY);
            fewest = p.confirmations;
            if total >= invoice.amount {
                break;
            }
        }
        let state = if confirmed == invoice.amount {
            InvoiceState::Paid
        } else {
            InvoiceState::Overpaid
        };
        (state, fewest)
    } else if payments.iter().any(|p| p.confirmations == 0) {
        (InvoiceState::Pending, 0)
    } else {
        let fewest = in_blocks.iter().map(|p| p.confirmations).min().unwrap_or(0);
        (InvoiceState::Underpaid, fewest)
    };
    InvoiceStatus {
        state,
        received: sum(payments),
        unconfirmed: sum(payments.iter().filter(|p| p.confirmations == 0)),
        confirmations,
        // The same boundary as `Expired`: an invoice is open for the seconds before `expires`.
        late: !payments.is_empty() && payments.iter().all(|p| p.seen >= invoice.expires),
        txids: payments.iter().map(|p| p.txid).collect(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    const NET: Network = Network::Regtest;

    fn addr(net: Network) -> Address {
        let lock = ltr_primitives::OutputLock {
            version: ltr_primitives::lock::VERSION_P2PQH,
            program: vec![7; 32],
        };
        Address::from_lock(&lock, net).unwrap()
    }

    fn parse(s: &str) -> Result<PaymentUri> {
        PaymentUri::parse(s, NET)
    }

    // covers: [WAL-8]
    #[test]
    fn uris_round_trip_in_canonical_form() {
        let a = addr(NET);
        let uri = PaymentUri {
            address: a,
            amount: Some(Amount::from_units(125_000_000)),
            label: Some("Coffee & cake".into()),
            message: Some("Order #12: 2× flat white, ünïcode".into()),
        };
        let text = uri.to_string();
        assert_eq!(
            text,
            format!(
                "lataris:{a}?amount=1.25&label=Coffee%20%26%20cake&message=Order%20%2312%3A%202%C3%97%20flat%20white%2C%20%C3%BCn%C3%AFcode"
            )
        );
        assert_eq!(parse(&text).unwrap(), uri);
        let bare = PaymentUri {
            address: a,
            amount: None,
            label: None,
            message: None,
        };
        assert_eq!(bare.to_string(), format!("lataris:{a}"));
        assert_eq!(parse(&format!("  LATARIS:{a}\n")).unwrap(), bare);
        // Upper-case addresses (QR alphanumeric mode) are the same address.
        let upper = format!("LATARIS:{}", a.to_string().to_uppercase());
        assert_eq!(parse(&upper).unwrap(), bare);
    }

    // covers: [WAL-8]
    #[test]
    fn amounts_are_exact_integers() {
        let a = addr(NET);
        let amount = |q: &str| parse(&format!("lataris:{a}?amount={q}")).map(|u| u.amount);
        assert_eq!(amount("1").unwrap(), Some(Amount::from_units(COIN)));
        assert_eq!(amount("0.1").unwrap(), Some(Amount::from_units(10_000_000)));
        assert_eq!(amount("0.00000001").unwrap(), Some(Amount::from_units(1)));
        assert_eq!(amount("21000000").unwrap(), Some(Amount::MAX_MONEY));
        // Values are percent-decoded before they are read, amounts too.
        assert_eq!(
            amount("1%2E5").unwrap(),
            Some(Amount::from_units(150_000_000))
        );
        assert_eq!(
            amount("12.34500000").unwrap(),
            Some(Amount::from_units(1_234_500_000))
        );
        for bad in [
            "",
            "0",
            "0.0",
            "-1",
            "+1",
            "1e3",
            "1.5e0",
            "0.000000001",
            "21000000.00000001",
            "99999999999999999999",
            "18446744073709551616",
            "1,5",
            ".5",
            "5.",
            "1%2E5x",
            " 1",
            "0x10",
        ] {
            assert!(amount(bad).is_err(), "{bad:?} must be refused");
        }
        assert_eq!(coins_text(Amount::from_units(1)), "0.00000001");
        assert_eq!(coins_text(Amount::from_units(150_000_000)), "1.5");
        assert_eq!(coins_text(Amount::MAX_MONEY), "21000000");
        assert_eq!(coins_text(Amount::ZERO), "0");
    }

    // covers: [WAL-8]
    #[test]
    fn required_parameters_unknown_to_the_wallet_make_it_invalid() {
        let a = addr(NET);
        let ok = parse(&format!("lataris:{a}?amount=2&foo=bar&exp=99&label=x")).unwrap();
        assert_eq!(ok.amount, Some(Amount::from_units(2 * COIN)));
        assert_eq!(ok.label.as_deref(), Some("x"));
        for q in ["req-exp=99", "amount=1&req-foo=1", "REQ-foo=1", "Req-x="] {
            let e = parse(&format!("lataris:{a}?{q}")).unwrap_err().to_string();
            assert!(e.contains("does not understand"), "{q}: {e}");
        }
    }

    // covers: [WAL-8]
    #[test]
    fn the_address_must_be_for_the_wallets_network() {
        let main = addr(Network::Main);
        let e = parse(&format!("lataris:{main}?amount=1"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("address is for main"), "{e}");
        assert!(PaymentUri::parse(&format!("lataris:{main}"), Network::Main).is_ok());
        // A one-character change breaks the checksum.
        let s = addr(NET).to_string();
        let last = s.chars().last().unwrap();
        let typo = format!(
            "{}{}",
            &s[..s.len() - 1],
            if last == 'q' { 'p' } else { 'q' }
        );
        assert!(parse(&format!("lataris:{typo}")).is_err());
        for bad in [
            "",
            "lataris:",
            "lataris:?amount=1",
            "othercoin:rlt1abc",
            "rlt1abc",
            "lataris://x",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(parse(&format!("othercoin:{}", addr(NET))).is_err());
        assert!(parse(&format!("lataris://{}", addr(NET))).is_err());
    }

    // covers: [WAL-8]
    #[test]
    fn text_is_percent_decoded_and_checked() {
        let a = addr(NET);
        let label = |q: &str| parse(&format!("lataris:{a}?label={q}")).map(|u| u.label);
        assert_eq!(
            label("a+b").unwrap().as_deref(),
            Some("a+b"),
            "+ is a plus sign"
        );
        assert_eq!(label("a%20b").unwrap().as_deref(), Some("a b"));
        assert_eq!(label("%e2%82%ac").unwrap().as_deref(), Some("€"));
        assert_eq!(label("").unwrap(), None);
        for bad in [
            "%",
            "%2",
            "%zz",
            "%+1",
            "%ff",
            "a%0Ab",
            "%E2%80%AEevil",
            "%07",
            "Order%20%D8%9C12-34",
        ] {
            assert!(label(bad).is_err(), "{bad:?}");
        }
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(label(&long).is_err());
        assert!(label(&"x".repeat(MAX_TEXT_CHARS)).is_ok());
        for dup in [
            "amount=1&amount=2",
            "label=a&label=b",
            "message=a&message=a",
        ] {
            assert!(parse(&format!("lataris:{a}?{dup}")).is_err(), "{dup}");
        }
        assert!(parse(&format!("lataris:{a}?label")).is_err());
        assert!(
            parse(&format!("lataris:{a}?amount=1&")).is_err(),
            "an empty parameter"
        );
        let long = format!("lataris:{a}?x={}", "y".repeat(MAX_URI_LEN));
        assert!(
            parse(&long)
                .unwrap_err()
                .to_string()
                .contains("longer than")
        );
    }

    fn invoice() -> Invoice {
        Invoice {
            id: 1,
            address: addr(NET),
            amount: Amount::from_units(5 * COIN),
            label: Some("Rent".into()),
            message: None,
            created: 1_000,
            expires: 2_000,
            maker: None,
        }
    }

    fn pay(units: u64, confirmations: u32, seen: u64) -> InvoicePayment {
        InvoicePayment {
            txid: Txid::ZERO,
            value: Amount::from_units(units),
            confirmations,
            seen,
        }
    }

    // covers: [WAL-8]
    #[test]
    fn invoice_states() {
        let inv = invoice();
        let state = |p: &[InvoicePayment], now| invoice_status(&inv, p, now).state;
        let five = 5 * COIN;
        assert_eq!(state(&[], 1_500), InvoiceState::Unpaid);
        assert_eq!(state(&[], 2_000), InvoiceState::Expired);
        assert_eq!(state(&[pay(five, 0, 1_500)], 1_600), InvoiceState::Pending);
        // Seen before expiry, confirmed after: still on time.
        assert_eq!(state(&[pay(five, 0, 1_500)], 9_000), InvoiceState::Pending);
        assert_eq!(state(&[pay(five, 3, 1_500)], 9_000), InvoiceState::Paid);
        assert_eq!(
            state(&[pay(five - 1, 1, 1_500)], 1_600),
            InvoiceState::Underpaid
        );
        assert_eq!(
            state(&[pay(five + 1, 1, 1_500)], 1_600),
            InvoiceState::Overpaid
        );
        // Two payments make up the amount; the fewer confirmations count.
        let two = [pay(COIN, 4, 1_100), pay(4 * COIN, 1, 1_900)];
        let s = invoice_status(&inv, &two, 1_950);
        assert_eq!(
            (s.state, s.confirmations, s.received.units()),
            (InvoiceState::Paid, 1, five)
        );
        let partly = [pay(COIN, 4, 1_100), pay(4 * COIN, 0, 1_900)];
        assert_eq!(state(&partly, 1_950), InvoiceState::Pending);
        // Late: every payment arrived after expiry. Still judged by amount and confirmations.
        let late = |p: &[InvoicePayment]| {
            let s = invoice_status(&inv, p, 9_000);
            (s.state, s.late)
        };
        assert_eq!(late(&[pay(five, 0, 2_001)]), (InvoiceState::Pending, true));
        assert_eq!(late(&[pay(five, 6, 2_001)]), (InvoiceState::Paid, true));
        assert_eq!(
            late(&[pay(five + 1, 6, 2_001)]),
            (InvoiceState::Overpaid, true)
        );
        // An on-time part and a late rest: judged as a whole, not late.
        let mixed = [pay(COIN, 2, 1_100), pay(4 * COIN, 1, 2_500)];
        assert_eq!(late(&mixed), (InvoiceState::Paid, false));
        assert!(!invoice_status(&inv, &[pay(five, 1, 1_500)], 9_000).late);
        assert!(!invoice_status(&inv, &[], 9_000).late);
        // One boundary for both: the invoice is open before second 2,000, and closed from it.
        assert_eq!(invoice_status(&inv, &[], 1_999).state, InvoiceState::Unpaid);
        assert_eq!(
            invoice_status(&inv, &[], 2_000).state,
            InvoiceState::Expired
        );
        assert!(!late(&[pay(five, 6, 1_999)]).1);
        assert!(late(&[pay(five, 6, 2_000)]).1);
        let r = invoice_status(&inv, &[pay(five + 7, 2, 1_500)], 0);
        assert_eq!(r.received.units(), five + 7);
    }

    // covers: [WAL-8]
    #[test]
    fn a_late_dust_payment_is_never_called_paid() {
        // Review finding: an expired invoice paid dust by anyone holding the link was
        // `paid_late`, shown as "Paid after it expired", even while not in a block.
        let inv = invoice();
        let dust = 5_000;
        let s = invoice_status(&inv, &[pay(dust, 0, 2_500)], 3_000);
        assert_eq!((s.state, s.late), (InvoiceState::Pending, true));
        assert_eq!((s.confirmations, s.unconfirmed.units()), (0, dust));
        let s = invoice_status(&inv, &[pay(dust, 1, 2_500)], 3_000);
        assert_eq!((s.state, s.late), (InvoiceState::Underpaid, true));
        assert_eq!((s.received.units(), s.unconfirmed.units()), (dust, 0));
    }

    // covers: [WAL-8]
    #[test]
    fn an_extra_unconfirmed_payment_does_not_unsettle_an_invoice() {
        // Review finding: one more payment not in a block took a paid invoice back to
        // `pending` with 0 confirmations.
        let inv = invoice();
        let five = 5 * COIN;
        let extra = [pay(five, 6, 1_500), pay(5_000, 0, 1_700)];
        let s = invoice_status(&inv, &extra, 1_800);
        assert_eq!(
            (
                s.state,
                s.confirmations,
                s.received.units(),
                s.unconfirmed.units()
            ),
            (InvoiceState::Paid, 6, five + 5_000, 5_000)
        );
        // Once the extra payment is in a block: overpaid, with the confirmations of the
        // payment that makes up the amount.
        let mined = [pay(five, 7, 1_500), pay(5_000, 1, 1_700)];
        let s = invoice_status(&inv, &mined, 1_800);
        assert_eq!(
            (s.state, s.confirmations, s.unconfirmed.units()),
            (InvoiceState::Overpaid, 7, 0)
        );
        // Payments in blocks that do not make up the amount, and one that is not in a block:
        // pending.
        let short = [pay(4 * COIN, 6, 1_500), pay(COIN, 0, 1_700)];
        let s = invoice_status(&inv, &short, 1_800);
        assert_eq!((s.state, s.confirmations), (InvoiceState::Pending, 0));
        // Several payments make up the amount: the fewest confirmations among the deepest
        // that do.
        let three = [
            pay(3 * COIN, 9, 1_100),
            pay(2 * COIN, 4, 1_200),
            pay(COIN, 1, 1_300),
        ];
        let s = invoice_status(&inv, &three, 1_800);
        assert_eq!((s.state, s.confirmations), (InvoiceState::Overpaid, 4));
    }

    // covers: [WAL-8]
    #[test]
    fn a_link_longer_than_the_parsers_allow_is_refused() {
        // Review finding: 256 characters each are within the text limits, but 256 CJK
        // characters encode to 2,304 bytes, so a label and a message made a URI that
        // `PaymentUri::parse` refuses.
        let long = "付".repeat(MAX_TEXT_CHARS);
        assert!(check_text("label", &long).is_ok());
        let uri = PaymentUri {
            address: addr(NET),
            amount: Some(Amount::from_units(COIN)),
            label: Some(long.clone()),
            message: Some(long.clone()),
        };
        assert!(uri.to_string().len() > MAX_URI_LEN);
        assert!(parse(&uri.to_string()).is_err());
        let e = check_uri_len(&uri).unwrap_err().to_string();
        assert!(e.contains("at most 4096"), "{e}");
        let one = PaymentUri {
            message: None,
            ..uri
        };
        check_uri_len(&one).unwrap();
        assert_eq!(parse(&one.to_string()).unwrap(), one);
    }

    // covers: [WAL-8]
    #[test]
    fn invoices_are_stored_and_read_back() {
        let inv = invoice();
        let back = Invoice::from_bytes(1, &inv.to_bytes(), NET).unwrap();
        assert_eq!(back, inv);
        assert!(
            !String::from_utf8(inv.to_bytes()).unwrap().contains("maker"),
            "written as before when no program made it"
        );
        let made = Invoice {
            maker: Some("pay".into()),
            ..invoice()
        };
        assert_eq!(Invoice::from_bytes(1, &made.to_bytes(), NET).unwrap(), made);
        assert!(Invoice::from_bytes(1, &inv.to_bytes(), Network::Main).is_err());
        assert!(Invoice::from_bytes(1, b"{}", NET).is_err());
        assert!(Invoice::from_bytes(1, b"\xff", NET).is_err());
        let uri = inv.uri().to_string();
        assert!(uri.ends_with("?amount=5&label=Rent"), "{uri}");
    }

    #[test]
    fn text_checks() {
        assert_eq!(check_text("label", "").unwrap(), None);
        assert!(check_text("label", "tab\there").is_err());
        assert!(check_text("label", "rtl\u{202E}").is_err());
        assert!(check_text("label", "isolate\u{2066}").is_err());
        // U+061C ARABIC LETTER MARK reorders the digits after it: "Order 12-34" shows as
        // "Order 34-12".
        assert!(check_text("message", "Order \u{061C}12-34").is_err());
        for c in [
            '\u{200E}', '\u{200F}', '\u{202A}', '\u{202E}', '\u{2069}', '\u{061C}',
        ] {
            assert!(check_text("label", &format!("a{c}b")).is_err(), "{c:?}");
        }
        assert_eq!(
            check_text("label", "Café ☕").unwrap().as_deref(),
            Some("Café ☕")
        );
    }
}
