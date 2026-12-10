//! Exact amounts.
//!
//! An amount is a `u64` number of base units (10^8 per LTR) or a decimal string of LTR; nothing here
//! passes through a floating-point number. The decimal syntax is the services' own
//! (`Amount::from_str` in `crates/ltr-primitives/src/amount.rs`, mirrored by
//! `packages/sdk/src/amount.ts`): 1 to 9 integer digits, then optionally a point and 1 to 8 decimals;
//! no sign, exponent, grouping or spaces.

use serde_json::{Map, Value};

use crate::error::{AmountError, AmountErrorReason, Error};

/// Base units in one LTR.
pub const UNITS_PER_LTR: u64 = ltr_primitives::COIN;
/// The most that can ever exist: 21,000,000 LTR, in units.
pub const MAX_MONEY: u64 = ltr_primitives::MAX_MONEY;
/// The smallest output relayed ([POL-3]), and the smallest amount an invoice may ask for.
pub const DUST_LIMIT: u64 = 5_000;

const MAX_WHOLE_DIGITS: usize = 9;
const DECIMALS: usize = 8;

fn all_digits(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}

/// `"1.5"` → `150_000_000`. Refuses anything the wallet service would refuse: more than 8 decimals
/// (reason `precision`), more than 21,000,000 LTR (`range`), a sign, an exponent, a bare point
/// (`".5"`, `"5."`), separators or spaces (`syntax`). Zero is valid here; payment links and invoices
/// refuse it separately.
pub fn parse_ltr(text: &str) -> Result<u64, AmountError> {
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (text, None),
    };
    let whole_ok = (1..=MAX_WHOLE_DIGITS).contains(&whole.len()) && all_digits(whole);
    let frac_ok = frac.is_none_or(|f| (1..=DECIMALS).contains(&f.len()) && all_digits(f));
    if !whole_ok || !frac_ok {
        let too_precise = whole_ok && frac.is_some_and(|f| f.len() > DECIMALS && all_digits(f));
        return Err(if too_precise {
            AmountError::new(
                AmountErrorReason::Precision,
                format!("{text:?} has more than 8 decimals"),
            )
        } else {
            AmountError::new(
                AmountErrorReason::Syntax,
                format!(
                    "{text:?} is not a decimal number of LTR (digits, then optionally a point and \
                     up to 8 decimals)"
                ),
            )
        });
    }
    let digits = |s: &str| {
        s.bytes()
            .fold(0_u64, |acc, b| acc * 10 + u64::from(b - b'0'))
    };
    let frac_units = frac.map_or(0, |f| {
        let mut padded = f.to_owned();
        padded.extend(std::iter::repeat_n('0', DECIMALS - f.len()));
        digits(&padded)
    });
    // At most 9 whole digits: (10^9 - 1) × 10^8 + (10^8 - 1) fits in a u64.
    let units = digits(whole) * UNITS_PER_LTR + frac_units;
    if units > MAX_MONEY {
        return Err(AmountError::new(
            AmountErrorReason::Range,
            format!("{text} LTR is more than 21,000,000 LTR"),
        ));
    }
    Ok(units)
}

/// Units as the shortest decimal of LTR: `150_000_000` → `"1.5"`, `1` → `"0.00000001"`, `0` → `"0"`.
/// The form payment links and the wallet API's parameters use.
pub fn format_ltr(units: u64) -> String {
    let whole = units / UNITS_PER_LTR;
    let frac = units % UNITS_PER_LTR;
    if frac == 0 {
        return whole.to_string();
    }
    let frac = format!("{frac:08}");
    format!("{whole}.{}", frac.trim_end_matches('0'))
}

/// Units with all 8 decimals, as the services' results show them: `150_000_000` → `"1.50000000"`.
pub fn format_ltr_fixed(units: u64) -> String {
    format!("{}.{:08}", units / UNITS_PER_LTR, units % UNITS_PER_LTR)
}

/// An amount given either as units or as a decimal string of LTR.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AmountInput {
    /// Base units.
    Units(u64),
    /// A decimal string of LTR, such as `"1.5"`.
    Ltr(String),
}

impl From<u64> for AmountInput {
    fn from(units: u64) -> Self {
        Self::Units(units)
    }
}

impl From<&str> for AmountInput {
    fn from(text: &str) -> Self {
        Self::Ltr(text.to_owned())
    }
}

impl From<String> for AmountInput {
    fn from(text: String) -> Self {
        Self::Ltr(text)
    }
}

/// Units from units or a decimal string of LTR, between 0 and 21,000,000 LTR.
pub fn to_units(amount: &AmountInput) -> Result<u64, AmountError> {
    match amount {
        AmountInput::Ltr(text) => parse_ltr(text),
        AmountInput::Units(u) if *u > MAX_MONEY => Err(AmountError::new(
            AmountErrorReason::Range,
            "more than 21,000,000 LTR",
        )),
        AmountInput::Units(u) => Ok(*u),
    }
}

/// Like [`to_units`], and more than zero.
pub fn to_positive_units(amount: &AmountInput) -> Result<u64, AmountError> {
    match to_units(amount)? {
        0 => Err(AmountError::new(
            AmountErrorReason::Zero,
            "the amount must be more than zero",
        )),
        u => Ok(u),
    }
}

/// The amount `key` of a service result, in units. Results carry each amount twice (`"fee":
/// "0.00001357"` and `"fee_units": 1357`): `<key>_units` is required, and `<key>`, when present,
/// must be a decimal string that agrees with it (as `packages/sdk/src/json.ts`, `units`).
pub fn read_amount(obj: &Map<String, Value>, key: &str) -> Result<u64, Error> {
    let units_key = format!("{key}_units");
    let units = obj
        .get(&units_key)
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Response(format!("{units_key} is not a whole number of units")))?;
    match obj.get(key) {
        None => Ok(units),
        Some(Value::String(text)) => {
            let from_text = parse_ltr(text).map_err(|e| {
                Error::Response(format!("{key} {text:?} is not a decimal of LTR: {e}"))
            })?;
            if from_text == units {
                Ok(units)
            } else {
                Err(Error::Response(format!(
                    "{key} ({text}) and {units_key} ({units}) disagree"
                )))
            }
        }
        Some(_) => Err(Error::Response(format!("{key} is not a decimal string"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_and_format() {
        // covers: [POL-3]
        assert_eq!(parse_ltr("1.5"), Ok(150_000_000));
        assert_eq!(parse_ltr("0.00000001"), Ok(1));
        assert_eq!(parse_ltr("21000000"), Ok(MAX_MONEY));
        assert_eq!(parse_ltr("12.34500000"), Ok(1_234_500_000));
        assert_eq!(parse_ltr("0"), Ok(0));
        assert_eq!(format_ltr(1_234_500_000), "12.345");
        assert_eq!(format_ltr_fixed(150_000_000), "1.50000000");
        assert_eq!(format_ltr_fixed(0), "0.00000000");
        assert_eq!(DUST_LIMIT, 5_000);
    }

    #[test]
    fn refusals_name_the_same_reason_as_the_other_sdks() {
        // The cases of packages/sdk-python/tests/test_amount.py, `test_refusals_name_a_reason`.
        let cases = [
            ("0.000000001", "precision"),
            ("21000000.00000001", "range"),
            ("999999999", "range"),
            ("-1", "syntax"),
            ("+1", "syntax"),
            ("1e3", "syntax"),
            (".5", "syntax"),
            ("5.", "syntax"),
            ("1,5", "syntax"),
            (" 1", "syntax"),
            ("1\n", "syntax"),
            ("1234567890", "syntax"),
            ("1234567890.5", "syntax"),
            ("\u{661}", "syntax"),
            ("", "syntax"),
            ("1.2.3", "syntax"),
            ("1.000000000x", "syntax"),
        ];
        for (text, reason) in cases {
            let e = parse_ltr(text).expect_err(text);
            assert_eq!(e.reason.as_str(), reason, "{text:?}");
        }
    }

    #[test]
    fn agrees_with_the_services_parser() {
        for text in [
            "1",
            "0.1",
            "1.5",
            "12.345",
            "21000000",
            "21000000.00000001",
            "0.000000001",
            ".5",
            "5.",
            "-1",
            "1e3",
            "99999999999999999999",
            "18446744073709551616",
            "000000001.1",
        ] {
            let services = text
                .parse::<ltr_primitives::Amount>()
                .ok()
                .map(ltr_primitives::Amount::units);
            assert_eq!(parse_ltr(text).ok(), services, "{text:?}");
        }
    }

    #[test]
    fn units_inputs() {
        assert_eq!(to_units(&5.into()), Ok(5));
        assert_eq!(to_units(&"5".into()), Ok(500_000_000));
        assert!(to_units(&(MAX_MONEY + 1).into()).is_err());
        let zero = to_positive_units(&0.into()).expect_err("zero");
        assert_eq!(zero.reason, AmountErrorReason::Zero);
    }

    #[test]
    fn results_carry_both_forms_and_they_must_agree() {
        let ok = json!({"fee": "0.00001357", "fee_units": 1357});
        assert_eq!(
            read_amount(ok.as_object().expect("object"), "fee"),
            Ok(1357)
        );
        for bad in [
            json!({"fee": "0.00001357", "fee_units": 1358}),
            json!({"fee": "0.00001357"}),
            json!({"fee": 0.1, "fee_units": 1}),
            json!({"fee_units": 1.5}),
            json!({"fee_units": -1}),
        ] {
            assert!(
                matches!(
                    read_amount(bad.as_object().expect("object"), "fee"),
                    Err(Error::Response(_))
                ),
                "{bad}"
            );
        }
    }
}
