//! `lataris:` links: a payment request a web page, a message or a QR code hands to this app.
//!
//! The operating system starts the app with the link (or forwards it to the app that runs), and the
//! app opens the wallet at `/send?uri=<the link>`. The link is untrusted input, so it is checked
//! here first, with the rules of the wallet service's parser (`crates/ltr-wallet/src/payreq.rs`,
//! SPEC [WAL-8]): a link that breaks them never reaches the wallet window, and the screen says
//! why. The wallet page and the service check it once more (the address checksum included) before
//! anything is paid, and nothing is paid without the person pressing Send.

use std::fmt::Write as _;

use serde::Serialize;

use crate::config::Network;

/// The URI scheme (compared without regard to case).
pub const SCHEME: &str = "lataris";
/// The longest link read, in bytes.
pub const MAX_LEN: usize = 4_096;
/// The longest label or message, in characters.
const MAX_TEXT_CHARS: usize = 256;
/// The largest amount, in coins.
const MAX_COINS: u64 = 21_000_000;
/// The bech32 characters after the separator.
const BECH32: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// Why a link is not opened. The screen has a sentence for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// Not a `lataris:` link, or empty, or with spaces or control characters in it.
    NotALink,
    /// Longer than [`MAX_LEN`] bytes.
    TooLong,
    /// No address, or one that cannot be an address.
    BadAddress,
    /// An address of another network than the one this app runs.
    WrongNetwork,
    /// The amount is not a decimal of at most 8 places, is zero, or is above the supply.
    BadAmount,
    /// A label or message that is too long or holds control or text-direction characters.
    BadText,
    /// A parameter this app does not understand and the link requires (`req-…`), a repeated
    /// parameter, a parameter without `=`, or a broken `%` escape.
    BadParameter,
}

/// A link that passed: what the wallet window opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendLink {
    /// The link as it was given (trimmed, without a `//` after the scheme).
    pub uri: String,
    /// The wallet page to open: `/send?uri=<the link, percent-encoded as a whole>`.
    pub path: String,
}

/// The address prefix of `network` (bech32m human-readable part, SPEC [ADDR-1]).
const fn hrp(network: Network) -> &'static str {
    match network {
        Network::Main => "lt",
        Network::Devnet => "tlt",
        Network::Regtest => "rlt",
    }
}

fn percent_decode(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%' {
            let hex = b
                .get(i + 1..i + 3)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())?;
            out.push(hex);
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Percent-encode everything but RFC 3986 unreserved characters.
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

fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// An amount of coins as written (`1`, `0.5`, `12.34500000`): more than zero, at most 8 decimals,
/// no sign or exponent, at most the supply.
fn amount_ok(s: &str) -> bool {
    let (whole, frac) = s.split_once('.').map_or((s, ""), |(w, f)| (w, f));
    if whole.is_empty() && frac.is_empty() {
        return false;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if frac.len() > 8 || (s.contains('.') && frac.is_empty()) {
        return false;
    }
    let Ok(w) = (if whole.is_empty() {
        Ok(0)
    } else {
        whole.parse::<u64>()
    }) else {
        return false;
    };
    let any = w > 0 || frac.bytes().any(|b| b != b'0');
    any && (w < MAX_COINS || (w == MAX_COINS && frac.bytes().all(|b| b == b'0')))
}

/// A structurally possible address of `network`: its prefix, the separator `1`, then bech32
/// characters. The checksum is the wallet service's to check.
fn address_ok(addr: &str, network: Network) -> Result<(), Problem> {
    if addr.is_empty() || !addr.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Problem::BadAddress);
    }
    let lower = addr.to_ascii_lowercase();
    // Mixed case is not an address (bech32 allows all lower or all upper only).
    if addr != lower && addr != addr.to_ascii_uppercase() {
        return Err(Problem::BadAddress);
    }
    let own = format!("{}1", hrp(network));
    let Some(data) = lower.strip_prefix(own.as_str()) else {
        // Another network's prefix, or no known prefix at all.
        let other = [Network::Main, Network::Devnet, Network::Regtest]
            .into_iter()
            .any(|n| lower.starts_with(&format!("{}1", hrp(n))));
        return Err(if other {
            Problem::WrongNetwork
        } else {
            Problem::BadAddress
        });
    };
    if data.len() < 8 || lower.len() > 200 || !data.chars().all(|c| BECH32.contains(c)) {
        return Err(Problem::BadAddress);
    }
    Ok(())
}

/// Check `text` as a payment link for `network`.
pub fn parse(text: &str, network: Network) -> Result<SendLink, Problem> {
    let s = text.trim();
    if s.len() > MAX_LEN {
        return Err(Problem::TooLong);
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Problem::NotALink);
    }
    let (scheme, rest) = s.split_once(':').ok_or(Problem::NotALink)?;
    if !scheme.eq_ignore_ascii_case(SCHEME) {
        return Err(Problem::NotALink);
    }
    // `lataris://<address>` is what some browsers make of `lataris:<address>`.
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let (addr, query) = match rest.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        None => (rest, None),
    };
    address_ok(addr, network)?;
    let mut seen = [false; 3];
    for pair in query.into_iter().flat_map(|q| q.split('&')) {
        let (key, raw) = pair.split_once('=').ok_or(Problem::BadParameter)?;
        let slot = match key {
            "amount" => 0,
            "label" => 1,
            "message" => 2,
            k if k.to_ascii_lowercase().starts_with("req-") => return Err(Problem::BadParameter),
            _ => continue,
        };
        if let Some(done) = seen.get_mut(slot) {
            if *done {
                return Err(Problem::BadParameter);
            }
            *done = true;
        }
        let value = percent_decode(raw).ok_or(Problem::BadParameter)?;
        if slot == 0 {
            if !amount_ok(&value) {
                return Err(Problem::BadAmount);
            }
        } else if value.chars().count() > MAX_TEXT_CHARS || value.chars().any(forbidden) {
            return Err(Problem::BadText);
        }
    }
    let uri = format!("{SCHEME}:{rest}");
    let path = format!("/send?uri={}", percent_encode(&uri));
    Ok(SendLink { uri, path })
}

/// The link among the arguments the app was started with (`args[0]` is the program).
pub fn from_args(args: &[String]) -> Option<&str> {
    args.iter().skip(1).map(String::as_str).find(|a| {
        a.get(..SCHEME.len() + 1)
            .is_some_and(|p| p.eq_ignore_ascii_case("lataris:"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A well-formed testnet address body (the checksum is not checked here).
    const ADDR: &str = "tlt1qpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3";

    fn ok(s: &str) -> SendLink {
        parse(s, Network::Devnet).unwrap_or_else(|p| panic!("{s}: {p:?}"))
    }

    fn refused(s: &str) -> Problem {
        parse(s, Network::Devnet).expect_err(s)
    }

    #[test]
    fn a_payment_link_opens_the_send_page_with_the_whole_link() {
        let link = ok(&format!(
            "lataris:{ADDR}?amount=1.5&label=Rent&message=June%20%26%20July"
        ));
        assert_eq!(
            link.uri,
            format!("lataris:{ADDR}?amount=1.5&label=Rent&message=June%20%26%20July")
        );
        assert_eq!(
            link.path,
            format!(
                "/send?uri=lataris%3A{ADDR}%3Famount%3D1.5%26label%3DRent%26message%3DJune%2520%2526%2520July"
            )
        );
        // Just an address; the scheme in capitals; the double slash a browser adds.
        assert_eq!(
            ok(&format!("lataris:{ADDR}")).path,
            format!("/send?uri=lataris%3A{ADDR}")
        );
        assert_eq!(
            ok(&format!("LATARIS:{ADDR}")).uri,
            format!("lataris:{ADDR}")
        );
        assert_eq!(
            ok(&format!("lataris://{ADDR}?amount=2")).uri,
            format!("lataris:{ADDR}?amount=2")
        );
        // An address in capitals (a QR code) and surrounding spaces from a pasted argument.
        let up = ADDR.to_ascii_uppercase();
        assert!(parse(&format!("  lataris:{up}\n"), Network::Devnet).is_ok());
        // Parameters this app does not know are passed on to the wallet, which ignores them.
        assert!(parse(&format!("lataris:{ADDR}?foo=bar&amount=1"), Network::Devnet).is_ok());
    }

    #[test]
    fn what_is_not_a_link_is_refused() {
        for s in [
            "",
            "lataris",
            "https://lataris.com",
            "bitcoin:x",
            "lataris :x",
            &format!("lataris:{ADDR} x"),
        ] {
            assert_eq!(refused(s), Problem::NotALink, "{s:?}");
        }
        assert_eq!(refused(&format!("lataris:{ADDR}\u{0}")), Problem::NotALink);
        let long = format!("lataris:{ADDR}?label={}", "a".repeat(MAX_LEN));
        assert_eq!(refused(&long), Problem::TooLong);
    }

    #[test]
    fn the_address_must_be_this_networks() {
        assert_eq!(refused("lataris:"), Problem::BadAddress);
        assert_eq!(refused("lataris:xyz1abc"), Problem::BadAddress);
        assert_eq!(refused("lataris:tlt1short"), Problem::BadAddress);
        assert_eq!(
            refused(&format!("lataris:{}", ADDR.replace("qpzry9", "qpzrb9"))),
            Problem::BadAddress
        );
        // Mixed case, and a character outside bech32 (b, i, o and 1 in the data part).
        assert_eq!(
            refused(&format!("lataris:Tlt1{}", &ADDR[4..])),
            Problem::BadAddress
        );
        // Another network's address.
        let main = ADDR.replacen("tlt1", "lt1", 1);
        let regtest = ADDR.replacen("tlt1", "rlt1", 1);
        assert_eq!(refused(&format!("lataris:{main}")), Problem::WrongNetwork);
        assert_eq!(
            refused(&format!("lataris:{regtest}")),
            Problem::WrongNetwork
        );
        assert!(parse(&format!("lataris:{regtest}"), Network::Regtest).is_ok());
        assert!(parse(&format!("lataris:{main}"), Network::Main).is_ok());
        assert_eq!(
            parse(&format!("lataris:{ADDR}"), Network::Regtest),
            Err(Problem::WrongNetwork)
        );
        // `rlt1` also ends in `lt1`: the longer prefix is not read as the shorter one.
        assert_eq!(
            parse(&format!("lataris:{regtest}"), Network::Main),
            Err(Problem::WrongNetwork)
        );
    }

    #[test]
    fn amounts_are_exact_decimals() {
        for good in [
            "1",
            "0.1",
            "0.00000001",
            "21000000",
            "12.34500000",
            "007",
            ".5",
        ] {
            ok(&format!("lataris:{ADDR}?amount={good}"));
        }
        for bad in [
            "",
            "0",
            "0.0",
            "0.000000001",
            "21000000.00000001",
            "21000001",
            "-1",
            "+1",
            "1e3",
            "1.",
            "1,5",
            "abc",
            "0x10",
            "1%2E5x",
        ] {
            assert_eq!(
                refused(&format!("lataris:{ADDR}?amount={bad}")),
                Problem::BadAmount,
                "{bad}"
            );
        }
    }

    #[test]
    fn parameters_follow_the_wallets_rules() {
        for bad in [
            "amount=1&amount=2",
            "label=a&label=b",
            "message=a&message=b",
            "req-x=1",
            "REQ-Foo=1",
            "amount",
            "label=%zz",
            "label=%4",
            "label=%ff",
        ] {
            assert_eq!(
                refused(&format!("lataris:{ADDR}?{bad}")),
                Problem::BadParameter,
                "{bad}"
            );
        }
        // Control and text-direction characters, and a text that is too long.
        for bad in ["%00", "%0A", "%E2%80%AE", "%D8%9C", "%E2%81%A6"] {
            assert_eq!(
                refused(&format!("lataris:{ADDR}?label=x{bad}")),
                Problem::BadText,
                "{bad}"
            );
        }
        assert_eq!(
            refused(&format!("lataris:{ADDR}?message={}", "a".repeat(257))),
            Problem::BadText
        );
        ok(&format!("lataris:{ADDR}?message={}", "a".repeat(256)));
        // `+` is a plus sign, not a space.
        ok(&format!("lataris:{ADDR}?label=a+b"));
    }

    #[test]
    fn the_link_is_found_among_the_arguments() {
        let args: Vec<String> = [
            "/usr/bin/lataris-desktop",
            "--background",
            "lataris:tlt1abc",
            "other",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(from_args(&args), Some("lataris:tlt1abc"));
        let none: Vec<String> = ["lataris:not-the-program", "--background"]
            .map(String::from)
            .to_vec();
        assert_eq!(from_args(&none), None, "the first argument is the program");
        assert_eq!(from_args(&[]), None);
        let upper: Vec<String> = ["x", "LATARIS:abc"].map(String::from).to_vec();
        assert_eq!(from_args(&upper), Some("LATARIS:abc"));
        // A multi-byte character at the prefix boundary does not panic.
        let odd: Vec<String> = ["x", "lataris\u{e9}"].map(String::from).to_vec();
        assert_eq!(from_args(&odd), None);
    }
}
