//! Signed payment links (docs/PAY.md, "Payment links"): what a link carries, the exact bytes its
//! signature covers, and the checks a link passes before the pay listener makes anything.
//!
//! A link is `<public URL>/pay?v=1&units=<units>&ref=<reference>&exp=<unix seconds>[&text=<text>]&sig=<hex>`.
//! The signature is lower-case hex HMAC-SHA256, keyed with the pay key's 64 characters as text (as
//! the webhook secret is used, but a different key in a different file), of [`message`]:
//!
//! ```text
//! "lataris-pay-link-v1" 0x00
//! len(units) units      // decimal, no leading zero
//! len(ref)   ref        // as given, UTF-8
//! len(exp)   exp        // decimal Unix seconds, no leading zero
//! len(text)  text       // UTF-8; length 0 when the link has no text
//! ```
//!
//! where each `len` is the field's length in bytes as four bytes, big-endian. The domain string
//! keeps a link's signature from ever being valid as a webhook signature or anything else signed
//! with HMAC-SHA256, and the lengths keep one field from running into the next.

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit, Mac};
use ltr_primitives::amount::MAX_MONEY;
use sha2::Sha256;

/// The domain string that starts every signed message.
pub const DOMAIN: &str = "lataris-pay-link-v1";
/// The only link version.
pub const VERSION: &str = "1";
/// The path a link opens.
pub const PATH: &str = "/pay";
/// The longest shop reference, in bytes.
pub const MAX_REFERENCE: usize = 64;
/// The longest text, in characters.
pub const MAX_TEXT_CHARS: usize = 100;
/// The latest expiry a link may carry, counted from the moment it is opened: 30 days.
pub const MAX_LIFETIME: u64 = 30 * 86_400;
/// The smallest amount (the wallet's dust limit, as `createinvoice` asks).
pub const MIN_UNITS: u64 = ltr_wallet::wallet::DUST_LIMIT;
/// The longest query a link may have, in bytes (every field at its longest, percent-encoded).
pub const MAX_QUERY: usize = 2_048;

/// What a link asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The amount, in units (1 LTR = 100,000,000 units).
    pub units: u64,
    /// The shop's reference for the order (its order number): one invoice per reference.
    pub reference: String,
    /// When the link stops working, and the time to pay of the invoice it makes (Unix seconds).
    pub expires: u64,
    /// A short note for the payer, shown on the page and kept as the invoice's message.
    pub text: Option<String>,
}

/// Why a link is refused. Nothing is made for a refused link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// Not a link this service reads: a field missing, unknown, repeated or badly formed.
    Malformed(String),
    /// A field longer than allowed.
    TooLong(&'static str),
    /// The signature is missing or does not match.
    BadSignature,
    /// The expiry has passed.
    Expired,
    /// The expiry is further away than [`MAX_LIFETIME`].
    TooFar,
    /// The amount is below the dust limit or above 21,000,000 LTR.
    Amount,
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "this payment link is not valid: {why}"),
            Self::TooLong(field) => {
                write!(f, "this payment link is not valid: its {field} is too long")
            }
            Self::BadSignature => f.write_str(
                "this payment link is not valid: it was not signed by this shop, or it was changed",
            ),
            Self::Expired => {
                f.write_str("this payment link has expired: ask the shop for a new one")
            }
            Self::TooFar => {
                f.write_str("this payment link is not valid: its expiry is more than 30 days away")
            }
            Self::Amount => {
                f.write_str("this payment link is not valid: its amount is out of range")
            }
        }
    }
}

/// The bytes a link's signature covers ([`DOMAIN`], then each field with its length).
pub fn message(link: &Link) -> Vec<u8> {
    let units = link.units.to_string();
    let expires = link.expires.to_string();
    let text = link.text.as_deref().unwrap_or("");
    let mut m = Vec::with_capacity(DOMAIN.len() + 1 + 16 + 64 + units.len() + expires.len());
    m.extend_from_slice(DOMAIN.as_bytes());
    m.push(0);
    for field in [
        units.as_bytes(),
        link.reference.as_bytes(),
        expires.as_bytes(),
        text.as_bytes(),
    ] {
        // Every field is bounded far below 4 GiB.
        let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
        m.extend_from_slice(&len.to_be_bytes());
        m.extend_from_slice(field);
    }
    m
}

fn mac(key: &str) -> Hmac<Sha256> {
    // HMAC takes a key of any length: this never fails.
    <Hmac<Sha256> as KeyInit>::new_from_slice(key.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"))
}

/// The signature of `link` under `key` (the pay key's 64 characters): lower-case hex.
pub fn sign(key: &str, link: &Link) -> String {
    let mut m = mac(key);
    m.update(&message(link));
    hex::encode(m.finalize().into_bytes())
}

#[cfg(test)]
thread_local! {
    /// Signatures compared through [`signature_matches`], for the tests.
    pub(crate) static COMPARES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether `given` (64 hex characters) is the signature of `link` under `key`, compared in constant
/// time (`hmac`'s `verify_slice`): how much of a guess was right never shows in the time taken.
fn signature_matches(key: &str, link: &Link, given: &str) -> bool {
    #[cfg(test)]
    COMPARES.with(|c| c.set(c.get() + 1));
    let Ok(bytes) = hex::decode(given) else {
        return false;
    };
    let mut m = mac(key);
    m.update(&message(link));
    m.verify_slice(&bytes).is_ok()
}

/// The query of a signed link for `link` (without the `?`), fields in their usual order.
pub fn query(key: &str, link: &Link) -> String {
    let mut q = format!(
        "v={VERSION}&units={}&ref={}&exp={}",
        link.units,
        encode(&link.reference),
        link.expires
    );
    if let Some(t) = &link.text {
        q.push_str("&text=");
        q.push_str(&encode(t));
    }
    q.push_str("&sig=");
    q.push_str(&sign(key, link));
    q
}

/// Percent-encode everything but the unreserved characters (RFC 3986).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Decode one query value: `%XX` escapes and `+` as a space (as `URLSearchParams` writes them),
/// into UTF-8 text.
fn decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3)?;
                if !hex.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// A decimal number without sign, leading zero or anything else, as signed.
fn number(s: &str, what: &str) -> Result<u64, LinkError> {
    let canonical = !s.is_empty()
        && s.len() <= 20
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'));
    canonical
        .then(|| s.parse().ok())
        .flatten()
        .ok_or_else(|| LinkError::Malformed(format!("{what} must be a whole number")))
}

/// Whether `c` may appear in a reference: letters, digits and `- _ . : / #`.
fn reference_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '#')
}

/// The fields of a link's query, checked for form and length only (no signature yet).
fn fields(query: &str) -> Result<(Link, String), LinkError> {
    if query.len() > MAX_QUERY {
        return Err(LinkError::TooLong("address"));
    }
    let (mut v, mut units, mut reference, mut exp, mut text, mut sig) =
        (None, None, None, None, None, None);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, raw) = pair.split_once('=').unwrap_or((pair, ""));
        let value =
            decode(raw).ok_or_else(|| LinkError::Malformed("a field is not valid text".into()))?;
        let slot = match k {
            "v" => &mut v,
            "units" => &mut units,
            "ref" => &mut reference,
            "exp" => &mut exp,
            "text" => &mut text,
            "sig" => &mut sig,
            // Not named: a stranger's words must not appear on the shop's page or in its log.
            _ => return Err(LinkError::Malformed("it has an unknown field".into())),
        };
        if slot.replace(value).is_some() {
            return Err(LinkError::Malformed(format!("{k} is given twice")));
        }
    }
    if v.as_deref() != Some(VERSION) {
        return Err(LinkError::Malformed("v must be 1".into()));
    }
    let missing = |k: &str| LinkError::Malformed(format!("{k} is missing"));
    let units = number(&units.ok_or_else(|| missing("units"))?, "units")?;
    let reference = reference.ok_or_else(|| missing("ref"))?;
    if reference.len() > MAX_REFERENCE {
        return Err(LinkError::TooLong("reference"));
    }
    if reference.is_empty() || !reference.chars().all(reference_char) {
        return Err(LinkError::Malformed(
            "ref must be 1 to 64 letters, digits or - _ . : / #".into(),
        ));
    }
    let expires = number(&exp.ok_or_else(|| missing("exp"))?, "exp")?;
    let text = match text {
        Some(t) if t.chars().count() > MAX_TEXT_CHARS => return Err(LinkError::TooLong("text")),
        Some(t) if t.is_empty() => {
            return Err(LinkError::Malformed(
                "text is empty: leave it out instead".into(),
            ));
        }
        Some(t) => Some(
            ltr_wallet::payreq::check_text("text", &t)
                .map_err(|e| LinkError::Malformed(e.to_string()))?
                .unwrap_or_default(),
        ),
        None => None,
    };
    let sig = sig.ok_or(LinkError::BadSignature)?;
    if sig.len() != 64
        || !sig
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(LinkError::BadSignature);
    }
    Ok((
        Link {
            units,
            reference,
            expires,
            text,
        },
        sig,
    ))
}

/// Read and check a link's query at `now`: its form and lengths, then its signature under `key`
/// (constant time), then its expiry and amount. Only a link that passes all of them is returned.
pub fn verify(key: &str, query: &str, now: u64) -> Result<Link, LinkError> {
    let (link, sig) = fields(query)?;
    if !signature_matches(key, &link, &sig) {
        return Err(LinkError::BadSignature);
    }
    if link.expires <= now {
        return Err(LinkError::Expired);
    }
    if link.expires - now > MAX_LIFETIME {
        return Err(LinkError::TooFar);
    }
    if !(MIN_UNITS..=MAX_MONEY).contains(&link.units) {
        return Err(LinkError::Amount);
    }
    Ok(link)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )]

    use super::*;
    use serde_json::Value;

    /// The known-answer vectors shared with the TypeScript SDK (`signPayLink`).
    fn vectors() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/sdk/vectors/pay-link.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("pay-link.json")).expect("JSON")
    }

    fn link_of(v: &Value) -> Link {
        Link {
            units: v["units"].as_u64().unwrap(),
            reference: v["reference"].as_str().unwrap().to_owned(),
            expires: v["expires"].as_u64().unwrap(),
            text: v["text"].as_str().map(str::to_owned),
        }
    }

    #[test]
    fn known_answers_shared_with_the_sdk() {
        let v = vectors();
        let key = v["key"].as_str().unwrap();
        let now = v["now"].as_u64().unwrap();
        let cases = v["cases"].as_array().unwrap();
        assert!(cases.len() >= 3);
        for case in cases {
            let link = link_of(case);
            assert_eq!(
                hex::encode(message(&link)),
                case["message_hex"].as_str().unwrap(),
                "{case}"
            );
            assert_eq!(sign(key, &link), case["sig"].as_str().unwrap(), "{case}");
            assert_eq!(query(key, &link), case["query"].as_str().unwrap(), "{case}");
            assert_eq!(
                verify(key, case["query"].as_str().unwrap(), now),
                Ok(link),
                "{case}"
            );
        }
    }

    #[test]
    fn the_message_is_the_domain_then_each_field_with_its_length() {
        let link = Link {
            units: 150_000_000,
            reference: "A-1".into(),
            expires: 1_767_225_600,
            text: None,
        };
        let mut want = b"lataris-pay-link-v1\0".to_vec();
        want.extend_from_slice(&[0, 0, 0, 9]);
        want.extend_from_slice(b"150000000");
        want.extend_from_slice(&[0, 0, 0, 3]);
        want.extend_from_slice(b"A-1");
        want.extend_from_slice(&[0, 0, 0, 10]);
        want.extend_from_slice(b"1767225600");
        want.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(message(&link), want);
        // Fields cannot run into each other: moving a character from one to the next changes
        // the message.
        let shifted = Link {
            reference: "A-11".into(),
            expires: 767_225_600,
            ..link.clone()
        };
        assert_ne!(message(&link), message(&shifted));
        // No text and an empty text are the same message; an empty text is refused in a link.
        assert_eq!(
            message(&link),
            message(&Link {
                text: Some(String::new()),
                ..link
            })
        );
    }

    const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
    const NOW: u64 = 1_767_225_600;

    fn good() -> Link {
        Link {
            units: 250_000_000,
            reference: "order-1042".into(),
            expires: NOW + 3_600,
            text: Some("Two coffees + cake".into()),
        }
    }

    /// Replace one field's value in a signed query, keeping the signature.
    fn tamper(q: &str, field: &str, value: &str) -> String {
        q.split('&')
            .map(|p| {
                if p.split('=').next() == Some(field) {
                    format!("{field}={value}")
                } else {
                    p.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("&")
    }

    #[test]
    fn every_field_is_covered_by_the_signature() {
        let q = query(KEY, &good());
        assert_eq!(verify(KEY, &q, NOW), Ok(good()));
        for (field, value) in [
            ("units", "250000001"),
            ("ref", "order-1043"),
            ("exp", &(NOW + 3_601).to_string()),
            ("text", "Two%20coffees"),
        ] {
            assert_eq!(
                verify(KEY, &tamper(&q, field, value), NOW),
                Err(LinkError::BadSignature),
                "{field}"
            );
        }
        // The text left out, or added to a link without one.
        let without: String = q
            .split('&')
            .filter(|p| !p.starts_with("text="))
            .collect::<Vec<_>>()
            .join("&");
        assert_eq!(verify(KEY, &without, NOW), Err(LinkError::BadSignature));
        let plain = query(
            KEY,
            &Link {
                text: None,
                ..good()
            },
        );
        assert_eq!(
            verify(KEY, &format!("{plain}&text=hi"), NOW),
            Err(LinkError::BadSignature)
        );
        // Another key, a flipped signature character, upper case, no signature.
        let other = "1".repeat(64);
        assert_eq!(verify(&other, &q, NOW), Err(LinkError::BadSignature));
        let sig = sign(KEY, &good());
        let flipped = format!(
            "{}{}",
            if sig.starts_with('0') { '1' } else { '0' },
            &sig[1..]
        );
        assert_eq!(
            verify(KEY, &tamper(&q, "sig", &flipped), NOW),
            Err(LinkError::BadSignature)
        );
        assert_eq!(
            verify(KEY, &tamper(&q, "sig", &sig.to_uppercase()), NOW),
            Err(LinkError::BadSignature)
        );
        assert_eq!(
            verify(KEY, &tamper(&q, "sig", &sig[..62]), NOW),
            Err(LinkError::BadSignature)
        );
        let unsigned: String = q
            .split('&')
            .filter(|p| !p.starts_with("sig="))
            .collect::<Vec<_>>()
            .join("&");
        assert_eq!(verify(KEY, &unsigned, NOW), Err(LinkError::BadSignature));
    }

    #[test]
    fn the_signature_is_compared_in_constant_time() {
        let q = query(KEY, &good());
        let wrong = tamper(&q, "sig", &"a".repeat(64));
        COMPARES.with(|c| c.set(0));
        assert_eq!(verify(KEY, &wrong, NOW), Err(LinkError::BadSignature));
        assert_eq!(verify(KEY, &q, NOW), Ok(good()));
        assert_eq!(
            COMPARES.with(std::cell::Cell::get),
            2,
            "both went through signature_matches"
        );
    }

    #[test]
    fn expiry_amount_and_lengths() {
        let at = |link: &Link, now| verify(KEY, &query(KEY, link), now);
        assert_eq!(at(&good(), NOW + 3_599), Ok(good()));
        assert_eq!(
            at(&good(), NOW + 3_600),
            Err(LinkError::Expired),
            "expired at exp"
        );
        assert_eq!(at(&good(), NOW + 10_000), Err(LinkError::Expired));
        let far = Link {
            expires: NOW + MAX_LIFETIME + 1,
            ..good()
        };
        assert_eq!(at(&far, NOW), Err(LinkError::TooFar));
        assert!(
            at(
                &Link {
                    expires: NOW + MAX_LIFETIME,
                    ..good()
                },
                NOW
            )
            .is_ok()
        );
        for units in [0, MIN_UNITS - 1, MAX_MONEY + 1] {
            assert_eq!(
                at(&Link { units, ..good() }, NOW),
                Err(LinkError::Amount),
                "{units}"
            );
        }
        for units in [MIN_UNITS, MAX_MONEY] {
            assert!(at(&Link { units, ..good() }, NOW).is_ok(), "{units}");
        }
        let long_ref = Link {
            reference: "r".repeat(MAX_REFERENCE + 1),
            ..good()
        };
        assert_eq!(at(&long_ref, NOW), Err(LinkError::TooLong("reference")));
        assert!(
            at(
                &Link {
                    reference: "r".repeat(MAX_REFERENCE),
                    ..good()
                },
                NOW
            )
            .is_ok()
        );
        let long_text = Link {
            text: Some("é".repeat(MAX_TEXT_CHARS + 1)),
            ..good()
        };
        assert_eq!(at(&long_text, NOW), Err(LinkError::TooLong("text")));
        assert!(
            at(
                &Link {
                    text: Some("é".repeat(MAX_TEXT_CHARS)),
                    ..good()
                },
                NOW
            )
            .is_ok()
        );
        let padded = format!("{}&{}", query(KEY, &good()), "x".repeat(MAX_QUERY));
        assert_eq!(
            verify(KEY, &padded, NOW),
            Err(LinkError::TooLong("address"))
        );
    }

    #[test]
    fn malformed_links_are_refused_before_the_signature() {
        let q = query(KEY, &good());
        let bad = |q: &str| matches!(verify(KEY, q, NOW), Err(LinkError::Malformed(_)));
        assert!(bad(&tamper(&q, "v", "2")));
        assert!(bad(&q.replacen("v=1&", "", 1)), "no version");
        assert!(bad(&format!("{q}&units=1")), "repeated");
        assert!(bad(&format!("{q}&extra=1")), "unknown field");
        for units in ["0250000000", "+250000000", "2.5", "", "25e7"] {
            assert!(bad(&tamper(&q, "units", units)), "{units}");
        }
        for r in ["", "order%201", "order%3F1", "%E2%80%AEevil", "a%26b"] {
            assert!(bad(&tamper(&q, "ref", r)), "{r}");
        }
        assert!(bad(&tamper(&q, "text", "")), "empty text");
        assert!(bad(&tamper(&q, "text", "a%0Ab")), "control character");
        assert!(
            bad(&tamper(&q, "text", "%E2%80%AEevil")),
            "text-direction character"
        );
        assert!(bad(&tamper(&q, "text", "%ZZ")), "bad escape");
        assert!(bad(&tamper(&q, "text", "%FF")), "not UTF-8");
    }

    #[test]
    fn plus_and_percent_twenty_both_read_as_a_space() {
        let link = Link {
            text: Some("a b+c".into()),
            ..good()
        };
        let q = query(KEY, &link);
        assert!(q.contains("text=a%20b%2Bc"), "{q}");
        assert_eq!(verify(KEY, &tamper(&q, "text", "a+b%2Bc"), NOW), Ok(link));
    }
}
