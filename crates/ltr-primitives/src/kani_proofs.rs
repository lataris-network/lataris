//! Kani proof harnesses (bounded model checking) for amounts and `CompactSize` (docs/FORMAL.md).
//!
//! Compiled only by `cargo kani` (`cfg(kani)`); normal builds, clippy and tests never see this
//! file. Run them all with `scripts/formal.sh`. Every harness states its bounds: a property is
//! proved for every input inside them, and says nothing outside them.

use crate::amount::{Amount, COIN, MAX_MONEY};
use crate::encode::{DecodeError, Reader, compact_size_len, write_compact_size};

// ---------------------------------------------------------------------------------------------
// Amount ([TX-4])
// ---------------------------------------------------------------------------------------------

/// `checked_add` is exact: `Some` holds the true sum, `None` means the true sum exceeds `u64`.
/// Bounds: none (every pair of `u64`).
#[kani::proof]
fn amount_checked_add_is_exact() {
    let (a, b): (u64, u64) = (kani::any(), kani::any());
    let exact = u128::from(a) + u128::from(b);
    match Amount::from_units(a).checked_add(Amount::from_units(b)) {
        Some(r) => assert!(u128::from(r.units()) == exact),
        None => assert!(exact > u128::from(u64::MAX)),
    }
}

/// Two valid amounts (≤ `MAX_MONEY`) always add without overflow, to at most `2 × MAX_MONEY`.
/// `checked_add` itself does not cap at `MAX_MONEY`: callers that need the cap use
/// `checked_sum` or `is_valid_money` (proved below). Bounds: none.
#[kani::proof]
fn amount_checked_add_of_valid_money_never_overflows() {
    let (a, b): (u64, u64) = (kani::any(), kani::any());
    kani::assume(a <= MAX_MONEY && b <= MAX_MONEY);
    let r = Amount::from_units(a).checked_add(Amount::from_units(b));
    assert!(r.is_some_and(|r| r.units() <= 2 * MAX_MONEY && r.units() == a + b));
}

/// `checked_sub` is exact and never negative: `Some(r)` means `r + b = a` (so `r ≤ a`, and a valid
/// `a` gives a valid `r`); `None` means `b > a`. Bounds: none.
#[kani::proof]
fn amount_checked_sub_is_exact() {
    let (a, b): (u64, u64) = (kani::any(), kani::any());
    match Amount::from_units(a).checked_sub(Amount::from_units(b)) {
        Some(r) => {
            assert!(u128::from(r.units()) + u128::from(b) == u128::from(a));
            assert!(r.units() <= a);
            assert!(a > MAX_MONEY || r.is_valid_money());
        }
        None => assert!(b > a),
    }
}

/// `checked_sum` returns `Some` exactly when the true total is ≤ `MAX_MONEY`, and then it is the
/// true total. Bounds: lists of 0 to 4 amounts, each any `u64`.
#[kani::proof]
#[kani::unwind(6)]
fn amount_checked_sum_is_capped_and_exact() {
    let values: [u64; 4] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 4);
    let items = values.get(..len).unwrap_or_default();
    let exact: u128 = items.iter().map(|v| u128::from(*v)).sum();
    match Amount::checked_sum(items.iter().map(|v| Amount::from_units(*v))) {
        Some(t) => {
            assert!(t.units() <= MAX_MONEY);
            assert!(u128::from(t.units()) == exact);
        }
        None => assert!(exact > u128::from(MAX_MONEY)),
    }
}

/// `from_coins` is exact or `None`. Bounds: none.
#[kani::proof]
fn amount_from_coins_is_exact() {
    let c: u64 = kani::any();
    match Amount::from_coins(c) {
        Some(a) => assert!(u128::from(a.units()) == u128::from(c) * u128::from(COIN)),
        None => assert!(u128::from(c) * u128::from(COIN) > u128::from(u64::MAX)),
    }
}

/// `Display` never panics on any valid amount, and writes `<whole>.<8 digits>`: 1 to 8 digits, a
/// point, exactly 8 digits, with no leading zero in the whole part unless it is `0`. Bounds: every
/// amount ≤ `MAX_MONEY`.
#[kani::proof]
#[kani::unwind(21)]
#[kani::solver(cadical)]
fn amount_display_shape() {
    let units: u64 = kani::any();
    kani::assume(units <= MAX_MONEY);
    let s = Amount::from_units(units).to_string();
    let b = s.as_bytes();
    assert!(b.len() >= 10 && b.len() <= 17);
    let point = b.len() - 9;
    for (i, c) in b.iter().enumerate() {
        if i == point {
            assert!(*c == b'.');
        } else {
            assert!(c.is_ascii_digit());
        }
    }
    assert!(point == 1 || b.first() != Some(&b'0'));
}

/// Display then parse gives the same amount, and Display never panics. Bounds: every amount below
/// 100 coins (Display output of at most 11 bytes, the parse harnesses' bound). Larger amounts are
/// not covered here (docs/FORMAL.md).
#[kani::proof]
#[kani::unwind(13)]
#[kani::solver(cadical)]
fn amount_display_parse_round_trip_below_100() {
    let units: u64 = kani::any();
    kani::assume(units < 100 * COIN);
    let a = Amount::from_units(units);
    let s = a.to_string();
    assert!(s.parse::<Amount>() == Ok(a));
}

/// Parsing `input` never panics, and `Ok` is always a valid amount that displays and parses back
/// to itself. Strings that are not UTF-8 cannot be a `&str`, so they are skipped.
fn check_parse_never_panics(input: &[u8]) {
    let Ok(s) = std::str::from_utf8(input) else {
        return;
    };
    if let Ok(a) = s.parse::<Amount>() {
        assert!(a.is_valid_money());
        assert!(a.to_string().parse::<Amount>() == Ok(a));
    }
}

/// `FromStr` agrees with an independent decimal model on `input` (digits and points only):
/// `whole.frac` is `whole × 10^8 + frac × 10^(8 − len(frac))`, accepted only when `whole` has 1 to
/// 9 digits, a present point has 1 to 8 digits after it and no second point, and the value is
/// ≤ `MAX_MONEY`. The model is one pass over the bytes in `u64` (9 whole digits and 8 decimals
/// stay below 10^17), so it adds little to the formula.
fn check_parse_matches_model(input: &[u8]) {
    // 10^(7 − i): the place value of the i-th decimal digit, in units.
    const PLACE: [u64; 8] = [10_000_000, 1_000_000, 100_000, 10_000, 1_000, 100, 10, 1];
    let mut whole_len: usize = 0;
    let mut frac_len: usize = 0;
    let mut points: usize = 0;
    let mut whole: u64 = 0;
    let mut frac: u64 = 0;
    for &b in input {
        if b == b'.' {
            points += 1;
        } else if points == 0 {
            whole_len += 1;
            if whole_len <= 9 {
                whole = whole * 10 + u64::from(b - b'0');
            }
        } else {
            if let Some(place) = PLACE.get(frac_len) {
                frac += u64::from(b - b'0') * place;
            }
            frac_len += 1;
        }
    }
    let valid_shape = (1..=9).contains(&whole_len)
        && points <= 1
        && frac_len <= 8
        && (points == 0 || frac_len >= 1);
    let value = whole * COIN + frac;
    let model = (valid_shape && value <= MAX_MONEY).then_some(value);
    let Ok(s) = std::str::from_utf8(input) else {
        return;
    };
    let parsed = s.parse::<Amount>().ok().map(Amount::units);
    assert!(parsed == model);
}

/// One harness per input length, so the length is concrete: a string of symbolic length makes
/// CBMC's formula (and memory) grow far faster than the sum of the fixed-length cases.
macro_rules! parse_harnesses {
    ($($len:literal => $any:ident, $model:ident;)*) => {$(
        /// `check_parse_never_panics` on every byte string of this length. Bounds: this length.
        #[kani::proof]
        #[kani::unwind(13)]
        #[kani::solver(cadical)]
        fn $any() {
            let bytes: [u8; $len] = kani::any();
            check_parse_never_panics(&bytes);
        }

        /// `check_parse_matches_model` on every string of this length over `0-9` and `.`.
        /// Bounds: this length.
        #[kani::proof]
        #[kani::unwind(13)]
        #[kani::solver(cadical)]
        fn $model() {
            let mut bytes: [u8; $len] = kani::any();
            for b in &mut bytes {
                let digit: u8 = kani::any();
                kani::assume(digit <= 10);
                *b = if digit == 10 { b'.' } else { b'0' + digit };
            }
            check_parse_matches_model(&bytes);
        }
    )*};
}

parse_harnesses! {
    0 => amount_parse_any_len00, amount_parse_model_len00;
    1 => amount_parse_any_len01, amount_parse_model_len01;
    2 => amount_parse_any_len02, amount_parse_model_len02;
    3 => amount_parse_any_len03, amount_parse_model_len03;
    4 => amount_parse_any_len04, amount_parse_model_len04;
    5 => amount_parse_any_len05, amount_parse_model_len05;
    6 => amount_parse_any_len06, amount_parse_model_len06;
    7 => amount_parse_any_len07, amount_parse_model_len07;
    8 => amount_parse_any_len08, amount_parse_model_len08;
    9 => amount_parse_any_len09, amount_parse_model_len09;
    10 => amount_parse_any_len10, amount_parse_model_len10;
    11 => amount_parse_any_len11, amount_parse_model_len11;
}

// ---------------------------------------------------------------------------------------------
// CompactSize ([SER-1], [SER-2])
// ---------------------------------------------------------------------------------------------

/// Decoding a `CompactSize` never panics on any input, and whatever it accepts is canonical: it
/// consumed exactly `compact_size_len(v)` bytes, and those bytes are what the encoder writes for
/// `v`. So every non-minimal encoding is rejected ([SER-2]). Bounds: every input of 0 to 10
/// bytes.
#[kani::proof]
#[kani::unwind(12)]
fn compact_size_decode_is_canonical() {
    let bytes: [u8; 10] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 10);
    let Some(input) = bytes.get(..len) else {
        return;
    };
    let mut r = Reader::new(input);
    let result = r.compact_size();
    let consumed = len - r.remaining();
    if let Ok(v) = result {
        assert!(consumed == compact_size_len(v));
        let mut out = Vec::new();
        write_compact_size(&mut out, v);
        assert!(input.get(..consumed) == Some(out.as_slice()));
    }
}

/// A non-minimal encoding is rejected with `NonMinimalCompactSize`, never read: a prefix
/// `0xFD`/`0xFE`/`0xFF` followed by a value that fits a shorter form. Bounds: every value of each
/// width.
#[kani::proof]
#[kani::unwind(12)]
fn compact_size_rejects_non_minimal() {
    let prefix: u8 = kani::any();
    kani::assume(prefix >= 0xFD);
    let v: u64 = kani::any();
    let (width, min) = match prefix {
        0xFD => (2_usize, 0xFD_u64),
        0xFE => (4, 0x1_0000),
        _ => (8, 0x1_0000_0000),
    };
    kani::assume(width == 8 || v < (1_u64 << (8 * width)));
    kani::assume(v < min);
    let mut input = vec![prefix];
    input.extend_from_slice(v.to_le_bytes().get(..width).unwrap_or_default());
    let mut r = Reader::new(&input);
    assert!(r.compact_size() == Err(DecodeError::NonMinimalCompactSize));
}

/// Encode then decode returns the value and consumes exactly the encoding. Bounds: none (every
/// `u64`).
#[kani::proof]
#[kani::unwind(12)]
fn compact_size_round_trip() {
    let n: u64 = kani::any();
    let mut out = Vec::new();
    write_compact_size(&mut out, n);
    assert!(out.len() == compact_size_len(n));
    let mut r = Reader::new(&out);
    assert!(r.compact_size() == Ok(n));
    assert!(r.finish().is_ok());
}

/// `Reader::length` never panics and never returns a length over its cap ([SER-4]). Bounds:
/// every input of 0 to 10 bytes, every cap.
#[kani::proof]
#[kani::unwind(12)]
fn length_respects_cap() {
    let bytes: [u8; 10] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 10);
    let cap: usize = kani::any();
    let Some(input) = bytes.get(..len) else {
        return;
    };
    let mut r = Reader::new(input);
    if let Ok(l) = r.length("x", cap) {
        assert!(l <= cap);
    }
}
