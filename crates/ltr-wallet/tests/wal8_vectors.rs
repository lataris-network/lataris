//! The payment-link vectors the TypeScript SDK runs (`packages/sdk/vectors/wal8.json`), run here
//! against the Rust wallet too, so the two implementations cannot drift apart unnoticed
//! (SPEC [WAL-8], [ADDR-1]).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_primitives::{ActiveVersions, Address, AddressError, AddressKind, Amount, Network};
use ltr_wallet::PaymentUri;
use ltr_wallet::payreq::{check_text, coins_text};
use serde_json::Value;

fn vectors() -> (Value, Network, impl Fn(&str) -> String) {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/sdk/vectors/wal8.json"
    );
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("wal8.json")).expect("JSON");
    let net: Network = v["network"].as_str().unwrap().parse().unwrap();
    let a = v["addresses"]["A"].as_str().unwrap().to_owned();
    let main = v["addresses"]["MAIN"].as_str().unwrap().to_owned();
    let fill = move |s: &str| {
        s.replace("{A_UPPER}", &a.to_ascii_uppercase())
            .replace("{A}", &a)
            .replace("{MAIN}", &main)
    };
    (v, net, fill)
}

/// A case may name its own network; otherwise the file's.
fn case_net(case: &Value, default: Network) -> Network {
    case["network"]
        .as_str()
        .map_or(default, |n| n.parse().unwrap())
}

fn list<'a>(v: &'a Value, path: &[&str]) -> &'a Vec<Value> {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    let items = cur
        .as_array()
        .unwrap_or_else(|| panic!("{path:?} is not a list"));
    assert!(!items.is_empty(), "{path:?} is empty");
    items
}

#[test]
fn payment_uris_match_the_sdk_vectors() {
    // covers: [WAL-8]
    let (v, net, fill) = vectors();
    for case in list(&v, &["uris", "valid"]) {
        let uri = fill(case["uri"].as_str().unwrap());
        let parsed =
            PaymentUri::parse(&uri, case_net(case, net)).unwrap_or_else(|e| panic!("{uri:?}: {e}"));
        let req = &case["request"];
        assert_eq!(
            parsed.address.to_string(),
            fill(req["address"].as_str().unwrap()),
            "{uri:?}"
        );
        assert_eq!(
            parsed.amount.map(|a| a.units().to_string()).as_deref(),
            req["amount"].as_str(),
            "{uri:?}"
        );
        assert_eq!(parsed.label.as_deref(), req["label"].as_str(), "{uri:?}");
        assert_eq!(
            parsed.message.as_deref(),
            req["message"].as_str(),
            "{uri:?}"
        );
        assert_eq!(
            parsed.to_string(),
            fill(case["canonical"].as_str().unwrap()),
            "{uri:?}"
        );
    }
    for case in list(&v, &["uris", "invalid"]) {
        let uri = fill(case["uri"].as_str().unwrap());
        assert!(
            PaymentUri::parse(&uri, case_net(case, net)).is_err(),
            "{uri:?} should be refused ({})",
            case["reason"]
        );
    }
}

/// A vector's `active_versions` (ADR 0020): the savings versions the caller says are active.
fn active_of(case: &Value) -> ActiveVersions {
    let list: Vec<u8> = case["active_versions"]
        .as_array()
        .map_or_else(Vec::new, |a| {
            a.iter()
                .map(|v| u8::try_from(v.as_u64().unwrap()).unwrap())
                .collect()
        });
    ActiveVersions::from_versions(&list).unwrap()
}

#[test]
fn addresses_match_the_sdk_vectors() {
    // covers: [ADDR-1], [WAL-8]
    let (v, _, _) = vectors();
    let mut savings = 0;
    for case in list(&v, &["address_vectors", "valid"]) {
        let s = case["address"].as_str().unwrap();
        let net: Network = case["network"].as_str().unwrap().parse().unwrap();
        let active = active_of(case);
        let addr = Address::parse_for_active(s, net, active).unwrap_or_else(|e| panic!("{s}: {e}"));
        let lock = addr.lock();
        assert_eq!(
            hex::encode(&lock.program),
            case["program"].as_str().unwrap(),
            "{s}"
        );
        assert_eq!(
            AddressKind::from_version(lock.version),
            Some(addr.kind()),
            "{s}"
        );
        assert_eq!(addr.kind().name(), case["kind"].as_str().unwrap(), "{s}");
        assert_eq!(addr.to_string(), s, "{s}");
        if addr.kind().is_savings() {
            savings += 1;
            // Refused unless the caller says savings are active.
            assert!(
                matches!(
                    Address::parse_for(s, net),
                    Err(AddressError::NotActive { .. })
                ),
                "{s}"
            );
        }
    }
    assert!(savings >= 4, "the savings vectors of ADR 0020 are there");
    for case in list(&v, &["address_vectors", "invalid"]) {
        let s = case["address"].as_str().unwrap();
        let got = Address::parse_active(s, active_of(case));
        assert!(got.is_err(), "{s} should be refused ({})", case["why"]);
        // The reasons the Rust decoder shares with the SDKs.
        match case["reason"].as_str().unwrap() {
            "inactive" => assert!(
                matches!(got, Err(AddressError::NotActive { .. })),
                "{s}: {got:?}"
            ),
            "version" => assert!(
                matches!(got, Err(AddressError::UnsupportedVersion(_))),
                "{s}: {got:?}"
            ),
            "length" => assert!(
                matches!(got, Err(AddressError::ProgramLength(_))),
                "{s}: {got:?}"
            ),
            _ => {}
        }
    }
}

#[test]
fn texts_and_amounts_match_the_sdk_vectors() {
    // covers: [WAL-8]
    let (v, _, _) = vectors();
    for case in list(&v, &["text", "valid"]) {
        let input = case[0].as_str().unwrap();
        let got = check_text("label", input).unwrap_or_else(|e| panic!("{input:?}: {e}"));
        assert_eq!(got.as_deref(), case[1].as_str(), "{input:?}");
    }
    for case in list(&v, &["text", "invalid"]) {
        let input = case.as_str().unwrap();
        assert!(
            check_text("label", input).is_err(),
            "{input:?} should be refused"
        );
    }
    for case in list(&v, &["coins_text"]) {
        let units: u64 = case[0].as_str().unwrap().parse().unwrap();
        assert_eq!(
            coins_text(Amount::from_units(units)),
            case[1].as_str().unwrap(),
            "{units}"
        );
    }
}
