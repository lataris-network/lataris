//! Payment links (SPEC [WAL-8]): `lataris:<address>?amount=<LTR>&label=<text>&message=<text>`.
//!
//! The same steps, in the same order, as `PaymentUri::parse` and its `Display` in
//! `crates/ltr-wallet/src/payreq.rs`, `packages/sdk/src/uri.ts` and
//! `packages/sdk-python/lataris_sdk/uri.py`, so a link one accepts the others accept, and the
//! canonical text is byte for byte the same. Vectors: `packages/sdk/vectors/wal8.json`.

use std::fmt::Write as _;

use ltr_primitives::{ActiveVersions, Network};

use crate::address::parse_address_with;
use crate::amount::{MAX_MONEY, format_ltr, parse_ltr};
use crate::error::{
    AmountError, AmountErrorReason, Error, PaymentUriError, PaymentUriErrorReason as Reason,
    TextError, TextErrorReason, UriCause,
};

/// The URI scheme (compared without regard to ASCII case).
pub const URI_SCHEME: &str = "lataris";
/// The longest link the wallets read, in UTF-8 bytes.
pub const MAX_URI_LEN: usize = 4_096;
/// The longest label or message, in characters (Unicode code points).
pub const MAX_TEXT_CHARS: usize = 256;

/// What a payment link asks for. Label and message are shown to the payer, never trusted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaymentRequest {
    /// The address, canonical (lowercase) once parsed.
    pub address: String,
    /// The exact amount, in units.
    pub amount: Option<u64>,
    /// Who or what the payment is for.
    pub label: Option<String>,
    /// A note from the payee.
    pub message: Option<String>,
}

/// Control characters (Unicode Cc) and the text-direction controls (Unicode `Bidi_Control`), which
/// can make text display in another order than stored.
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// A label or message checked as the services check it: `None` when empty; [`TextError`] when longer
/// than 256 characters or holding control or text-direction characters (U+061C, U+200E, U+200F,
/// U+202A–U+202E, U+2066–U+2069).
pub fn check_text(field: &str, text: &str) -> Result<Option<String>, TextError> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(TextError {
            reason: TextErrorReason::Length,
            field: field.to_owned(),
            message: format!("the {field} is longer than {MAX_TEXT_CHARS} characters"),
        });
    }
    if text.chars().any(forbidden) {
        return Err(TextError {
            reason: TextErrorReason::Characters,
            field: field.to_owned(),
            message: format!("the {field} contains control or text-direction characters"),
        });
    }
    Ok(Some(text.to_owned()))
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `%XX` escapes decoded into UTF-8 text; `+` stays a plus sign (RFC 3986, not form encoding).
fn percent_decode(raw: &str, key: &str) -> Result<String, PaymentUriError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hi = bytes.get(i + 1).copied().and_then(hex_value);
            let lo = bytes.get(i + 2).copied().and_then(hex_value);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err(PaymentUriError::new(
                    Reason::Encoding,
                    "a % must be followed by two hex digits",
                )
                .key(key));
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| {
        PaymentUriError::new(Reason::Encoding, "percent-encoded text is not UTF-8").key(key)
    })
}

/// Percent-encode every UTF-8 byte except the RFC 3986 unreserved characters `A–Z a–z 0–9 - . _ ~`.
pub fn percent_encode(text: &str) -> String {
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

fn scheme_of(s: &str) -> Option<(&str, &str)> {
    s.split_once(':')
}

/// True when `text` is meant as a payment link (its scheme is `lataris:`); it may still be invalid.
pub fn is_payment_uri(text: &str) -> bool {
    scheme_of(text.trim()).is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(URI_SCHEME))
}

const KEYS: [&str; 3] = ["amount", "label", "message"];

/// Parse a payment link for `network` ([WAL-8]), with addresses of versions 1 and 2. See
/// [`parse_payment_uri_with`].
pub fn parse_payment_uri(text: &str, network: Network) -> Result<PaymentRequest, PaymentUriError> {
    parse_payment_uri_with(text, network, ActiveVersions::NONE)
}

/// Parse a payment link for `network` ([WAL-8]); `active` as in
/// [`crate::parse_address_with`]. Refused, with the reason in brackets: another scheme (`scheme`); a
/// link longer than 4,096 bytes (`length`); an address that is invalid or for another network, never
/// "converted" (`address`); a parameter without `=` (`parameter`); `amount`, `label` or `message`
/// given twice (`duplicate`); bad `%` escapes or UTF-8 (`encoding`); an amount that is malformed,
/// zero or above 21,000,000 LTR (`amount`); a label or message [`check_text`] refuses (`text`); any
/// parameter whose name starts with `req-`, in any case: none is understood (`required`). Other
/// parameters are ignored, and so is surrounding white space.
pub fn parse_payment_uri_with(
    text: &str,
    network: Network,
    active: ActiveVersions,
) -> Result<PaymentRequest, PaymentUriError> {
    // Rust's `str::trim` removes Unicode White_Space, as payreq.rs does.
    let s = text.trim();
    if s.len() > MAX_URI_LEN {
        return Err(PaymentUriError::new(
            Reason::Length,
            format!("longer than {MAX_URI_LEN} bytes"),
        ));
    }
    let Some((_, rest)) = scheme_of(s).filter(|(sc, _)| sc.eq_ignore_ascii_case(URI_SCHEME)) else {
        return Err(PaymentUriError::new(Reason::Scheme, "not a lataris: URI"));
    };
    let (address_text, query) = match rest.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        None => (rest, None),
    };
    let address = parse_address_with(address_text, Some(network), active).map_err(|e| {
        PaymentUriError::new(Reason::Address, format!("address: {}", e.message))
            .cause(UriCause::Address(e))
    })?;
    let mut out = PaymentRequest {
        address: address.to_string(),
        ..PaymentRequest::default()
    };
    let Some(query) = query else {
        return Ok(out);
    };
    let mut seen: Vec<&str> = Vec::new();
    for pair in query.split('&') {
        let Some((name, raw)) = pair.split_once('=') else {
            return Err(PaymentUriError::new(
                Reason::Parameter,
                format!("parameter {pair:?} has no '='"),
            ));
        };
        let Some(key) = KEYS.into_iter().find(|k| *k == name) else {
            if name
                .as_bytes()
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"req-"))
            {
                return Err(PaymentUriError::new(
                    Reason::Required,
                    format!("it requires {name:?}, which this wallet does not understand"),
                )
                .key(name));
            }
            continue;
        };
        if seen.contains(&key) {
            return Err(
                PaymentUriError::new(Reason::Duplicate, format!("{key} is given twice")).key(key),
            );
        }
        seen.push(key);
        let value = percent_decode(raw, key)?;
        if key == "amount" {
            let units = parse_ltr(&value).map_err(|e| {
                PaymentUriError::new(
                    Reason::Amount,
                    "amount must be a decimal number of LTR with at most 8 decimals",
                )
                .key(key)
                .cause(UriCause::Amount(e))
            })?;
            if units == 0 {
                return Err(
                    PaymentUriError::new(Reason::Amount, "amount must be more than zero")
                        .key(key)
                        .cause(UriCause::Amount(AmountError::new(
                            AmountErrorReason::Zero,
                            "the amount must be more than zero",
                        ))),
                );
            }
            out.amount = Some(units);
        } else {
            let checked = check_text(key, &value).map_err(|e| {
                PaymentUriError::new(Reason::Text, e.message.clone())
                    .key(key)
                    .cause(UriCause::Text(e))
            })?;
            if key == "label" {
                out.label = checked;
            } else {
                out.message = checked;
            }
        }
    }
    Ok(out)
}

/// The canonical link: lowercase scheme and address, then `amount` (shortest decimal), `label` and
/// `message` (percent-encoded), each only when present, exactly as the wallet service writes it. With
/// `network`, the address must be for that network. Refused: an invalid address
/// ([`Error::Address`]), an amount of zero or above 21,000,000 LTR ([`Error::Amount`]), a label or
/// message [`check_text`] refuses ([`Error::Text`]), or a link longer than 4,096 bytes once encoded,
/// which wallets refuse to read ([`Error::PaymentUri`], reason `length`).
pub fn format_payment_uri(
    request: &PaymentRequest,
    network: Option<Network>,
) -> Result<String, Error> {
    format_payment_uri_with(request, network, ActiveVersions::NONE)
}

/// [`format_payment_uri`] for an address of a savings version in `active`.
pub fn format_payment_uri_with(
    request: &PaymentRequest,
    network: Option<Network>,
    active: ActiveVersions,
) -> Result<String, Error> {
    let address = parse_address_with(&request.address, network, active)?;
    let mut out = format!("{URI_SCHEME}:{address}");
    let mut sep = '?';
    let mut put = |out: &mut String, key: &str, value: &str| {
        out.push(sep);
        out.push_str(key);
        out.push('=');
        out.push_str(value);
        sep = '&';
    };
    if let Some(amount) = request.amount {
        if amount == 0 {
            return Err(AmountError::new(
                AmountErrorReason::Zero,
                "the amount must be more than zero",
            )
            .into());
        }
        if amount > MAX_MONEY {
            return Err(
                AmountError::new(AmountErrorReason::Range, "more than 21,000,000 LTR").into(),
            );
        }
        put(&mut out, "amount", &format_ltr(amount));
    }
    for (key, value) in [("label", &request.label), ("message", &request.message)] {
        if let Some(v) = value
            && let Some(checked) = check_text(key, v)?
        {
            put(&mut out, key, &percent_encode(&checked));
        }
    }
    if out.len() > MAX_URI_LEN {
        return Err(PaymentUriError::new(
            Reason::Length,
            format!(
                "the label and message make the payment link {} bytes long once encoded; at most \
                 {MAX_URI_LEN} are allowed",
                out.len()
            ),
        )
        .into());
    }
    Ok(out)
}
