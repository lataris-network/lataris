//! The shared vector files, read from the repository (never copied): `packages/sdk/vectors/wal8.json`
//! (addresses, payment links, labels, amounts; the TypeScript and Python SDKs read the same file) and
//! `testdata/consensus/rules.json` (the consensus address vectors every implementation must agree on).

#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)] // test helpers outside #[test] fns

use std::fmt::Write as _;
use std::path::PathBuf;
use std::str::FromStr;

use lataris_sdk::{
    ActiveVersions, AddressKind, Error, Network, PaymentRequest, PaymentUriErrorReason,
    TextErrorReason, UriCause, active_versions, check_text, encode_address, format_ltr,
    format_payment_uri, is_payment_uri, is_valid_address, is_valid_address_with, parse_address,
    parse_address_with, parse_ltr, parse_payment_uri, version_of,
};
use serde_json::Value;

fn load(relative: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).expect("valid JSON")
}

fn wal8() -> Value {
    load("../sdk/vectors/wal8.json")
}

fn s(v: &Value) -> &str {
    v.as_str().expect("a string")
}

fn network(v: &Value) -> Network {
    Network::from_str(s(v)).expect("a network")
}

fn kind(name: &str) -> AddressKind {
    AddressKind::ALL
        .into_iter()
        .find(|k| k.name() == name)
        .unwrap_or_else(|| panic!("kind {name}"))
}

fn active_of(v: &Value) -> ActiveVersions {
    let list: Vec<u8> = v
        .get("active_versions")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| {
            a.iter()
                .map(|x| u8::try_from(x.as_u64().expect("int")).expect("u8"))
                .collect()
        });
    active_versions(&list).expect("3, 4 and/or 5")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// `{A}`, `{A_UPPER}` and `{MAIN}` filled in, as `packages/sdk/src/test-util.ts` does.
fn filler(w: &Value) -> impl Fn(&str) -> String {
    let a = s(&w["addresses"]["A"]).to_owned();
    let main = s(&w["addresses"]["MAIN"]).to_owned();
    move |t: &str| {
        t.replace("{A_UPPER}", &a.to_uppercase())
            .replace("{A}", &a)
            .replace("{MAIN}", &main)
    }
}

#[test]
fn valid_addresses_parse_and_encode_back() {
    // covers: [ADDR-1]
    let w = wal8();
    let valid = w["address_vectors"]["valid"].as_array().expect("list");
    assert!(valid.len() >= 6);
    for v in valid {
        let text = s(&v["address"]);
        let net = network(&v["network"]);
        let active = active_of(v);
        let a = parse_address_with(text, None, active).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(a.network(), net, "{text}");
        assert_eq!(a.kind().name(), s(&v["kind"]), "{text}");
        assert_eq!(hex(a.program()), s(&v["program"]), "{text}");
        assert_eq!(a.to_string(), text);
        let encoded = encode_address(net, kind(s(&v["kind"])), a.program()).expect("encodes");
        assert_eq!(encoded, text);
        let upper = parse_address_with(&text.to_uppercase(), Some(net), active).expect("upper");
        assert_eq!(
            upper.to_string(),
            text,
            "upper case is read, lower case is canonical"
        );
        assert!(is_valid_address_with(text, net, active));
        if a.kind().is_savings() {
            // Without the caller's word that it is active, the same address is refused.
            let e = parse_address(text, Some(net)).expect_err(text);
            assert_eq!(e.reason.as_str(), "inactive", "{text}");
            assert!(!is_valid_address(text, net));
        } else {
            assert!(is_valid_address(text, net));
        }
    }
}

#[test]
fn invalid_addresses_fail_with_the_expected_reason() {
    // covers: [ADDR-1]
    let w = wal8();
    let invalid = w["address_vectors"]["invalid"].as_array().expect("list");
    assert!(invalid.len() >= 9);
    for v in invalid {
        let text = s(&v["address"]);
        let e = parse_address_with(text, None, active_of(v)).expect_err(text);
        assert_eq!(e.reason.as_str(), s(&v["reason"]), "{text}: {}", v["why"]);
    }
}

#[test]
fn policy_tree_addresses_are_opt_in() {
    // covers: [ADDR-1], [PT-TREE]
    let w = wal8();
    let tree = &w["policy_tree_vectors"];
    let valid = tree["valid"].as_array().expect("list");
    assert!(valid.len() >= 3);
    for v in valid {
        let text = s(&v["address"]);
        let net = network(&v["network"]);
        let a = parse_address_with(text, Some(net), active_of(v))
            .unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(
            (a.kind().name(), hex(a.program())),
            ("p2pt", s(&v["program"]).to_owned())
        );
        assert_eq!(
            encode_address(net, kind("p2pt"), a.program()).expect("encodes"),
            text
        );
        // Not without the caller's word: an unsupported version, as the node's parser says.
        for active in [&[][..], &[3, 4][..]] {
            let on = active_versions(active).expect("savings");
            let e = parse_address_with(text, Some(net), on).expect_err(text);
            assert_eq!(e.reason.as_str(), "version", "{text}");
        }
        assert!(!is_valid_address(text, net));
    }
    for v in tree["invalid"].as_array().expect("list") {
        let text = s(&v["address"]);
        let e = parse_address_with(text, None, active_of(v)).expect_err(text);
        assert_eq!(e.reason.as_str(), s(&v["reason"]), "{text}: {}", v["why"]);
    }
}

#[test]
fn another_networks_address_names_both() {
    // covers: [ADDR-1]
    let w = wal8();
    let main = s(&w["addresses"]["MAIN"]);
    let e = parse_address(main, Some(Network::Regtest)).expect_err("main address on regtest");
    assert_eq!(
        (e.reason.as_str(), e.found, e.expected),
        ("network", Some(Network::Main), Some(Network::Regtest))
    );
    assert!(!is_valid_address(main, Network::Regtest));
}

#[test]
fn consensus_address_vectors() {
    // covers: [ADDR-1]
    let rules = load("../../testdata/consensus/rules.json");
    let vectors = rules["addresses"].as_array().expect("list");
    assert!(vectors.len() >= 18);
    for v in vectors {
        let text = s(&v["address"]);
        let net = network(&v["network"]);
        let result = parse_address(text, Some(net));
        if v["valid"].as_bool().expect("valid") {
            let a = result.unwrap_or_else(|e| panic!("{text} ({}): {e}", v["comment"]));
            assert_eq!(
                u64::from(version_of(&a)),
                v["version"].as_u64().expect("version")
            );
            assert_eq!(hex(a.program()), s(&v["program"]));
            assert_eq!(a.to_string(), text.to_lowercase());
            assert_eq!(
                encode_address(net, a.kind(), a.program()).expect("encodes"),
                a.to_string()
            );
        } else {
            assert!(result.is_err(), "{text} ({}) must be refused", v["comment"]);
        }
    }
}

#[test]
fn surrounding_space_and_non_ascii_are_refused() {
    // covers: [ADDR-1]
    let w = wal8();
    let a = s(&w["addresses"]["A"]);
    for bad in [
        format!(" {a}"),
        format!("{a}\n"),
        a.replacen('q', "q\u{301}", 1),
        format!("{a}{}", "x".repeat(60)),
    ] {
        let e = parse_address(&bad, None).expect_err(&bad);
        assert_eq!(e.reason.as_str(), "encoding", "{bad:?}");
    }
    let e = encode_address(Network::Main, AddressKind::P2pqh, &[0; 31]).expect_err("31 bytes");
    assert_eq!(e.reason.as_str(), "length");
}

#[test]
fn valid_links_and_their_canonical_form() {
    // covers: [WAL-8]
    let w = wal8();
    let fill = filler(&w);
    let default_net = network(&w["network"]);
    for v in w["uris"]["valid"].as_array().expect("list") {
        let uri = fill(s(&v["uri"]));
        let net = v.get("network").map_or(default_net, network);
        let r = parse_payment_uri(&uri, net).unwrap_or_else(|e| panic!("{uri:?}: {e}"));
        let want = &v["request"];
        assert_eq!(r.address, fill(s(&want["address"])), "{uri:?}");
        let amount = want
            .get("amount")
            .map(|a| s(a).parse::<u64>().expect("units"));
        assert_eq!(r.amount, amount, "{uri:?}");
        assert_eq!(r.label.as_deref(), want.get("label").map(s), "{uri:?}");
        assert_eq!(r.message.as_deref(), want.get("message").map(s), "{uri:?}");
        let canonical = fill(s(&v["canonical"]));
        assert_eq!(
            format_payment_uri(&r, Some(net)).expect("formats"),
            canonical
        );
        assert!(is_payment_uri(&uri), "{uri:?}");
        let again = parse_payment_uri(&canonical, net).expect("canonical parses");
        assert_eq!(again, r, "the canonical form reads back the same");
    }
}

#[test]
fn invalid_links_fail_with_the_expected_reason() {
    // covers: [WAL-8]
    let w = wal8();
    let fill = filler(&w);
    let net = network(&w["network"]);
    let invalid = w["uris"]["invalid"].as_array().expect("list");
    assert!(invalid.len() >= 40);
    for v in invalid {
        let uri = fill(s(&v["uri"]));
        let e = parse_payment_uri(&uri, net).expect_err(&uri);
        assert_eq!(e.reason.as_str(), s(&v["reason"]), "{uri:?}: {e}");
    }
}

#[test]
fn text_vectors() {
    // covers: [WAL-8]
    let w = wal8();
    for pair in w["text"]["valid"].as_array().expect("list") {
        let want = pair[1].as_str().map(str::to_owned);
        assert_eq!(check_text("label", s(&pair[0])).expect("valid"), want);
    }
    for bad in w["text"]["invalid"].as_array().expect("list") {
        let e = check_text("label", s(bad)).expect_err(s(bad));
        assert_eq!(e.reason, TextErrorReason::Characters, "{bad}");
    }
}

#[test]
fn amount_vectors() {
    let w = wal8();
    for pair in w["coins_text"].as_array().expect("list") {
        let units: u64 = s(&pair[0]).parse().expect("units");
        assert_eq!(format_ltr(units), s(&pair[1]));
        assert_eq!(parse_ltr(s(&pair[1])), Ok(units));
    }
}

#[test]
fn causes_say_which_part_was_refused() {
    // covers: [WAL-8]
    let w = wal8();
    let fill = filler(&w);
    let cause = |uri: &str| {
        parse_payment_uri(&fill(uri), Network::Regtest)
            .expect_err(uri)
            .cause
    };
    assert!(
        matches!(cause("lataris:{MAIN}"), Some(UriCause::Address(e)) if e.reason.as_str() == "network")
    );
    assert!(
        matches!(cause("lataris:{A}?amount=0"), Some(UriCause::Amount(e)) if e.reason.as_str() == "zero")
    );
    assert!(
        matches!(cause("lataris:{A}?amount=1e3"), Some(UriCause::Amount(e)) if e.reason.as_str() == "syntax")
    );
    assert!(
        matches!(cause("lataris:{A}?label=%07"), Some(UriCause::Text(e)) if e.reason.as_str() == "characters")
    );
    let e = parse_payment_uri(&fill("lataris:{A}?Req-x="), Network::Regtest).expect_err("req-");
    assert_eq!(e.key.as_deref(), Some("Req-x"));
}

#[test]
fn labels_of_256_characters_not_257() {
    // covers: [WAL-8]
    let w = wal8();
    let a = s(&w["addresses"]["A"]);
    let ok = "é".repeat(256);
    assert_eq!(check_text("label", &ok).expect("256"), Some(ok.clone()));
    let e = check_text("label", &"é".repeat(257)).expect_err("257");
    assert_eq!(e.reason, TextErrorReason::Length);
    let link = format!("lataris:{a}?label={}", "x".repeat(257));
    let e = parse_payment_uri(&link, Network::Regtest).expect_err("257");
    assert_eq!(e.reason, PaymentUriErrorReason::Text);
}

#[test]
fn links_over_4096_bytes() {
    // covers: [WAL-8]
    let w = wal8();
    let a = s(&w["addresses"]["A"]);
    let base = format!("lataris:{a}?foo=");
    let long = format!("{base}{}", "x".repeat(4_097 - base.len()));
    assert_eq!(long.len(), 4_097);
    let e = parse_payment_uri(&long, Network::Regtest).expect_err("too long to read");
    assert_eq!(e.reason, PaymentUriErrorReason::Length);
    let exact = &long[..4_096];
    assert!(
        parse_payment_uri(exact, Network::Regtest).is_ok(),
        "4,096 bytes is read"
    );
    // 256 characters of non-Latin text encode to 2,304 bytes each: the link would be too long.
    let request = PaymentRequest {
        address: a.to_owned(),
        amount: None,
        label: Some("€".repeat(256)),
        message: Some("€".repeat(256)),
    };
    match format_payment_uri(&request, None) {
        Err(Error::PaymentUri(e)) => assert_eq!(e.reason, PaymentUriErrorReason::Length),
        other => panic!("expected a length refusal, got {other:?}"),
    }
}

#[test]
fn format_refuses_zero_too_much_and_other_networks() {
    // covers: [WAL-8]
    let w = wal8();
    let a = s(&w["addresses"]["A"]);
    let with = |amount| PaymentRequest {
        address: a.to_owned(),
        amount: Some(amount),
        ..PaymentRequest::default()
    };
    assert!(matches!(
        format_payment_uri(&with(0), None),
        Err(Error::Amount(_))
    ));
    assert!(matches!(
        format_payment_uri(&with(lataris_sdk::MAX_MONEY + 1), None),
        Err(Error::Amount(_))
    ));
    assert!(matches!(
        format_payment_uri(&with(1), Some(Network::Main)),
        Err(Error::Address(e)) if e.reason.as_str() == "network"
    ));
    assert_eq!(
        format_payment_uri(&with(1), Some(Network::Regtest)).expect("one unit"),
        format!("lataris:{a}?amount=0.00000001")
    );
}
