//! `lataris:` payment links (BIP21-style, [WAL-8]) typed, pasted or scanned from a QR code.
//!
//! Two modes, chosen by the first byte. Even: the rest is a string given to `PaymentUri::parse`
//! on every network. Odd: a `PaymentUri` is built from fields, formatted, and parsed back.
#![no_main]
use libfuzzer_sys::fuzz_target;
use ltr_primitives::{Address, Amount, COIN, MAX_MONEY, Network, OutputLock};
use ltr_wallet::PaymentUri;
use ltr_wallet::payreq::{MAX_TEXT_CHARS, MAX_URI_LEN, check_text, check_uri_len, coins_text};

const NETS: [Network; 3] = [Network::Main, Network::Devnet, Network::Regtest];

/// `amount` as an independent reading of the grammar "1 to 9 digits, optionally a dot and 1 to 8
/// digits" (no sign, no exponent): its value in units, or `None` when the text is outside it.
fn units_of(text: &str) -> Option<u64> {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let dot = text.contains('.');
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || whole.len() > 9 || !digits(whole) || !digits(frac) || frac.len() > 8 {
        return None;
    }
    if dot && frac.is_empty() {
        return None;
    }
    let w: u64 = whole.parse().ok()?;
    let mut f: u64 = 0;
    for i in 0..8 {
        f = f * 10 + frac.as_bytes().get(i).map_or(0, |b| u64::from(b - b'0'));
    }
    Some(w * COIN + f)
}

/// The raw (not percent-decoded) value of the first `amount=` parameter, as the parser sees it.
fn raw_amount(text: &str) -> Option<&str> {
    let (_, rest) = text.trim().split_once(':')?;
    let (_, query) = rest.split_once('?')?;
    query.split('&').find_map(|p| p.strip_prefix("amount="))
}

fn check_parsed(u: &PaymentUri, net: Network) {
    let shown = u.to_string();
    // Display is canonical: lowercase scheme, and parse takes it back to the same value, unless
    // the encoded label and message together are past the length cap (check_uri_len says so).
    if shown.len() <= MAX_URI_LEN {
        assert!(check_uri_len(u).is_ok());
        let back = PaymentUri::parse(&shown, net).expect("own canonical form parses");
        assert_eq!(&back, u, "round trip changed the value: {shown}");
        assert_eq!(back.to_string(), shown, "the canonical form is not stable");
    } else {
        assert!(check_uri_len(u).is_err());
        assert!(
            PaymentUri::parse(&shown, net).is_err(),
            "over-long form was accepted"
        );
    }
    let _ = u.to_json();
    if let Some(a) = u.amount {
        assert!(
            a.units() > 0 && a.units() <= MAX_MONEY,
            "amount out of range: {a}"
        );
        assert_eq!(
            coins_text(a).parse::<Amount>().ok(),
            Some(a),
            "amount text does not read back"
        );
    }
    for t in [&u.label, &u.message].into_iter().flatten() {
        assert!(!t.is_empty() && t.chars().count() <= MAX_TEXT_CHARS);
        assert_eq!(
            check_text("text", t).ok().flatten().as_deref(),
            Some(t.as_str())
        );
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = ltr_fuzz::select(data) else {
        return;
    };
    if mode % 2 == 0 {
        let text = String::from_utf8_lossy(rest);
        for net in NETS {
            let Ok(u) = PaymentUri::parse(&text, net) else {
                continue;
            };
            check_parsed(&u, net);
            // Amounts are exact: wherever the amount text is within the plain decimal grammar,
            // the parsed value is the integer reading of that text, never a float's.
            let mine = raw_amount(&text).and_then(units_of);
            match (mine, u.amount) {
                (Some(m), Some(a)) => assert_eq!(a.units(), m, "amount {m} read as {a}"),
                (Some(m), None) => panic!("amount {m} lost"),
                (None, Some(a)) => {
                    // Only a percent-escaped amount can be outside the plain grammar in the raw
                    // text and still parse.
                    assert!(
                        raw_amount(&text).is_some_and(|r| r.contains('%')),
                        "amount {a} from {text:?}"
                    );
                }
                (None, None) => {}
            }
        }
        return;
    }
    // Build mode: selector, network, program (32 bytes), amount (8), label length, then text.
    let mut r = ltr_fuzz::Bytes::new(rest);
    let net = NETS[usize::from(r.u8()) % 3];
    let mut program = vec![0u8; 32];
    for b in &mut program {
        *b = r.u8();
    }
    let lock = OutputLock {
        version: 1 + (mode >> 1) % 2,
        program,
    };
    let Some(address) = Address::from_lock(&lock, net) else {
        return;
    };
    let raw = r.u64();
    let amount = match mode >> 4 & 3 {
        0 => None,
        1 => Some(Amount::from_units(raw % MAX_MONEY + 1)),
        2 => Some(Amount::from_units(raw)),
        _ => Some(Amount::from_units(1 + raw % 1000 * (COIN / 1000))),
    };
    let split = usize::from(r.u8());
    let tail = r.rest();
    let text = String::from_utf8_lossy(tail).into_owned();
    let cut = split.min(text.chars().count());
    let label: String = text.chars().take(cut).collect();
    let message: String = text.chars().skip(cut).collect();
    let u = PaymentUri {
        address,
        amount,
        label: check_text("label", &label).ok().flatten(),
        message: check_text("message", &message).ok().flatten(),
    };
    // A value the wallet itself could have built (amount in range) must survive its own format.
    if amount.is_some_and(|a| a.units() == 0 || a.units() > MAX_MONEY) {
        // Zero and out-of-range amounts are never parsed back: the link must be refused.
        assert!(PaymentUri::parse(&u.to_string(), net).is_err());
        return;
    }
    check_parsed(&u, net);
});
