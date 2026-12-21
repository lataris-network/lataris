#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]
use super::*;
use proptest::prelude::*;
use sha2::Digest as _;

const VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testdata/wallet/slip39_vectors.json"
);
const VECTORS_SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testdata/wallet/slip39_vectors.json.source"
);
const WORDLIST_SOURCE: &str = include_str!("../slip39-english.txt.source");
const LATARIS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testdata/wallet/split.json"
);

/// The `sha256:` line of a `.source` record.
fn recorded_sha256(source: &str) -> String {
    source
        .lines()
        .find_map(|l| l.strip_prefix("sha256:"))
        .unwrap()
        .trim()
        .to_owned()
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// A random-byte source that hands out `bytes` in order and fails past their end.
fn replay(bytes: &[u8]) -> impl FnMut(&mut [u8]) -> Result<(), SplitError> + '_ {
    let mut at = 0usize;
    move |out: &mut [u8]| {
        let end = at + out.len();
        out.copy_from_slice(bytes.get(at..end).ok_or(SplitError::Random)?);
        at = end;
        Ok(())
    }
}

fn sheets(secret: &[u8], t: u8, n: u8) -> Vec<String> {
    split(secret, t, n)
        .unwrap()
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect()
}

#[test]
fn wordlist_is_the_official_one() {
    // covers: [WAL-16]
    assert_eq!(
        hex::encode(Sha256::digest(WORDLIST_TEXT.as_bytes())),
        recorded_sha256(WORDLIST_SOURCE)
    );
    let list = wordlist();
    assert_eq!(list.len(), 1024);
    assert!(list.windows(2).all(|w| w[0] < w[1]), "sorted");
    assert!(list.iter().all(|w| (4..=8).contains(&w.len())));
    let prefixes: std::collections::BTreeSet<&str> = list.iter().map(|w| &w[..4]).collect();
    assert_eq!(prefixes.len(), 1024, "unique in the first four letters");
}

#[test]
fn official_vectors() {
    // covers: [WAL-16]
    let raw = std::fs::read(VECTORS).unwrap();
    assert_eq!(
        hex::encode(Sha256::digest(&raw)),
        recorded_sha256(&std::fs::read_to_string(VECTORS_SOURCE).unwrap())
    );
    let vectors: Vec<(String, Vec<String>, String, String)> = serde_json::from_slice(&raw).unwrap();
    assert_eq!(vectors.len(), 45);
    let (mut valid, mut invalid) = (0, 0);
    for (desc, mnemonics, secret, _xprv) in &vectors {
        // The whole specification: any iteration exponent, any length.
        let any = Limits {
            max_exponent: ANY_ITERATION_EXPONENT,
            secret_len: None,
        };
        let got = combine_with(&refs(mnemonics), b"TREZOR", any);
        if secret.is_empty() {
            // Refused, and for the reason the vector names.
            let e = got
                .err()
                .unwrap_or_else(|| panic!("{desc}: an invalid set was accepted"));
            assert!(refused_as_described(desc, &e), "{desc}: refused as {e:?}");
            invalid += 1;
        } else {
            assert_eq!(hex::encode(got.unwrap().as_slice()), *secret, "{desc}");
            valid += 1;
        }
    }
    assert_eq!((valid, invalid), (15, 30));
}

/// Whether `e` is the refusal the official vector `desc` describes.
fn refused_as_described(desc: &str, e: &SplitError) -> bool {
    use SplitError as E;
    let has = |s: &str| desc.contains(s);
    if has("invalid checksum") {
        matches!(e, E::Checksum { share: 1 })
    } else if has("invalid padding") {
        matches!(e, E::Padding { share: 1 })
    } else if has("Basic sharing 2-of-3") {
        // One sheet of a 2-of-3 set.
        *e == E::TooFew { needed: 2, got: 1 }
    } else if has("different identifiers")
        || has("different iteration exponents")
        || has("mismatching group thresholds")
        || has("mismatching group counts")
        || has("mismatching member thresholds")
    {
        matches!(e, E::MixedSets { .. })
    } else if has("greater group threshold than group counts") {
        matches!(e, E::GroupThreshold { .. })
    } else if has("duplicate member indices") {
        matches!(e, E::Duplicate { share: 2, first: 1 })
    } else if has("invalid digest") {
        *e == E::Digest
    } else if has("Insufficient number of groups") {
        matches!(e, E::Groups { .. })
    } else if has("insufficient number of members") {
        matches!(e, E::TooFew { .. })
    } else if has("insufficient length") || has("invalid master secret length") {
        matches!(e, E::Length { share: 1, .. })
    } else {
        false
    }
}

#[derive(serde::Deserialize)]
struct Lataris {
    name: String,
    entropy: String,
    mnemonic: String,
    threshold: u8,
    count: u8,
    iteration_exponent: u8,
    randomness: String,
    shares: Vec<String>,
    restoring_subsets: Vec<Vec<usize>>,
}

#[derive(serde::Deserialize)]
struct LatarisFile {
    slip39_wordlist_sha256: String,
    vectors: Vec<Lataris>,
}

#[test]
fn lataris_vectors_match_the_python_reference() {
    // covers: [WAL-16]
    let f: LatarisFile = serde_json::from_str(&std::fs::read_to_string(LATARIS).unwrap()).unwrap();
    assert_eq!(f.slip39_wordlist_sha256, recorded_sha256(WORDLIST_SOURCE));
    assert!(f.vectors.len() >= 5);
    for v in &f.vectors {
        let entropy = hex::decode(&v.entropy).unwrap();
        let randomness = hex::decode(&v.randomness).unwrap();
        let mut rand = replay(&randomness);
        let made = split_with(
            &entropy,
            v.threshold,
            v.count,
            v.iteration_exponent,
            &mut rand,
        )
        .unwrap();
        let words: Vec<String> = made.iter().map(|s| s.words().as_str().to_owned()).collect();
        assert_eq!(
            words, v.shares,
            "{}: the same sheets from the same randomness",
            v.name
        );
        let mut rest = [0u8; 1];
        assert!(
            rand(&mut rest).is_err(),
            "every recorded random byte is used, no more"
        );
        let entropy32: [u8; 32] = entropy.as_slice().try_into().unwrap();
        assert!(
            Mnemonic::from_entropy(&entropy32).phrase() == v.mnemonic,
            "{}",
            v.name
        );
        for subset in &v.restoring_subsets {
            let given: Vec<&str> = subset.iter().map(|&i| v.shares[i].as_str()).collect();
            assert!(*combine(&given).unwrap() == entropy, "{}", v.name);
            assert!(
                mnemonic_from_sheets(&given).unwrap().phrase() == v.mnemonic,
                "{}",
                v.name
            );
        }
    }
}

#[test]
fn field_multiply_is_the_rijndael_field() {
    // A plain, branching multiply as the reference for the constant-time one.
    fn slow(mut a: u8, mut b: u8) -> u8 {
        let mut p = 0u8;
        while b != 0 {
            if b & 1 == 1 {
                p ^= a;
            }
            let carry = a & 0x80 != 0;
            a <<= 1;
            if carry {
                a ^= 0x1b;
            }
            b >>= 1;
        }
        p
    }
    for a in 0..=255u8 {
        for b in 0..=255u8 {
            assert_eq!(gf_mul(a, b), slow(a, b), "{a} * {b}");
        }
        if a != 0 {
            assert_eq!(gf_mul(a, gf_inv(a)), 1, "{a} * 1/{a}");
        }
    }
}

#[test]
fn split_words_round_trip_and_name_their_set() {
    // covers: [WAL-16]
    let secret = [7u8; 32];
    let set = sheets(&secret, 2, 3);
    assert_eq!(set.len(), 3);
    for (i, s) in set.iter().enumerate() {
        assert_eq!(s.split(' ').count(), SHEET_WORDS);
        let share = Share::parse(s, i + 1).unwrap();
        assert_eq!(share.words().as_str(), s.as_str());
        assert_eq!(share.member_threshold(), 2);
        assert_eq!(usize::from(share.member_index()), i);
        assert!(share.extendable());
        assert_eq!(share.iteration_exponent(), ITERATION_EXPONENT);
    }
    // One set: the same first three words (identifier, exponent, group); another set differs.
    let first3 = |s: &str| s.split(' ').take(3).collect::<Vec<_>>().join(" ");
    assert!(set.iter().all(|s| first3(s) == first3(&set[0])));
    // Case and extra spaces do not matter.
    let loud = format!("  {}  ", set[1].to_uppercase().replace(' ', "   "));
    assert_eq!(
        combine(&[set[0].as_str(), loud.as_str()])
            .unwrap()
            .as_slice(),
        &secret
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn any_t_of_n_restore_and_fewer_do_not(
        (t, n) in (2u8..=16).prop_flat_map(|t| (Just(t), t..=16)),
        secret in prop::array::uniform32(any::<u8>()),
        order in Just((0..16).collect::<Vec<usize>>()).prop_shuffle(),
    ) {
        // covers: [WAL-16]
        let set = sheets(&secret, t, n);
        let picked: Vec<&str> = order
            .iter()
            .filter(|&&i| i < usize::from(n))
            .take(usize::from(t))
            .map(|&i| set[i].as_str())
            .collect();
        let restored = combine(&picked).unwrap();
        prop_assert_eq!(restored.as_slice(), &secret);
        let fewer = &picked[..picked.len() - 1];
        prop_assert_eq!(
            combine(fewer).unwrap_err(),
            SplitError::TooFew { needed: usize::from(t), got: usize::from(t) - 1 }
        );
        // Below the count check: T - 1 points of the polynomial do not give the secret.
        let shares: Vec<Share> = fewer
            .iter()
            .enumerate()
            .map(|(i, s)| Share::parse(s, i + 1).unwrap())
            .collect();
        let points: Vec<(u8, &[u8])> =
            shares.iter().map(|s| (s.member_index(), s.value.as_slice())).collect();
        prop_assert!(recover_secret(t, &points).is_err());
    }
}

#[test]
fn every_kind_of_damage_is_named() {
    // covers: [WAL-16]
    let secret = [0x42u8; 32];
    let set = sheets(&secret, 2, 3);
    // Another set of the same secret, with another identifier (the first two words).
    let first2 = |s: &str| s.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let other = loop {
        let o = sheets(&secret, 2, 3);
        if first2(&o[0]) != first2(&set[0]) {
            break o;
        }
    };

    // A word not on the list: its sheet and position.
    let mut words: Vec<&str> = set[1].split(' ').collect();
    words[4] = "abandon";
    let bad = words.join(" ");
    assert_eq!(
        combine(&[set[0].as_str(), bad.as_str()]).unwrap_err(),
        SplitError::UnknownWord {
            share: 2,
            position: 5
        }
    );
    // A word of the list in the wrong place: the checksum of that sheet.
    let mut words: Vec<&str> = set[0].split(' ').collect();
    words.swap(10, 11);
    let swapped = words.join(" ");
    if swapped != set[0] {
        assert_eq!(
            combine(&[swapped.as_str(), set[1].as_str()]).unwrap_err(),
            SplitError::Checksum { share: 1 }
        );
    }
    // A missing word: the sheet's length.
    let short: String = set[0].split(' ').skip(1).collect::<Vec<_>>().join(" ");
    assert_eq!(
        combine(&[set[1].as_str(), short.as_str()]).unwrap_err(),
        SplitError::Length {
            share: 2,
            words: SHEET_WORDS - 1
        }
    );
    // Sheets of two different sets.
    assert_eq!(
        combine(&[set[0].as_str(), other[1].as_str()]).unwrap_err(),
        SplitError::MixedSets { share: 2 }
    );
    // The same sheet twice.
    assert_eq!(
        combine(&[set[2].as_str(), set[2].as_str()]).unwrap_err(),
        SplitError::Duplicate { share: 2, first: 1 }
    );
    // Too few and too many.
    assert_eq!(
        combine(&[set[0].as_str()]).unwrap_err(),
        SplitError::TooFew { needed: 2, got: 1 }
    );
    assert_eq!(
        combine(&refs(&set)).unwrap_err(),
        SplitError::TooMany { needed: 2, got: 3 }
    );
    assert_eq!(combine(&[]).unwrap_err(), SplitError::NoShares);
    // A sheet whose value was changed and given a valid checksum again: the digest finds it.
    let mut forged = Share::parse(&set[1], 2).unwrap();
    forged.value[0] ^= 1;
    let forged = forged.words();
    assert_eq!(
        combine(&[set[0].as_str(), forged.as_str()]).unwrap_err(),
        SplitError::Digest
    );
    // 24 recovery words are not a sheet.
    let bip39 = Mnemonic::from_entropy(&secret);
    assert!(matches!(
        combine(&[bip39.phrase()]).unwrap_err(),
        SplitError::UnknownWord { share: 1, .. } | SplitError::Length { share: 1, .. }
    ));
    assert_eq!(
        combine(&["abandon ability able"]).unwrap_err(),
        SplitError::UnknownWord {
            share: 1,
            position: 1
        }
    );
}

#[test]
fn parameters_and_secret_sizes_are_checked() {
    // covers: [WAL-16]
    let s = [1u8; 32];
    for (t, n) in [(0, 3), (3, 2), (2, 17), (1, 3), (17, 17)] {
        assert_eq!(
            split(&s, t, n).unwrap_err(),
            SplitError::Parameters {
                threshold: t,
                count: n
            }
        );
    }
    assert!(split(&s, 1, 1).is_ok());
    assert_eq!(
        split(&[1u8; 15], 2, 3).unwrap_err(),
        SplitError::SecretLength { bytes: 15 }
    );
    assert_eq!(
        split(&[1u8; 17], 2, 3).unwrap_err(),
        SplitError::SecretLength { bytes: 17 }
    );
    // A wallet's sheets: at least 2 of them needed, at most 16 made.
    let m = Mnemonic::from_entropy(&s);
    assert!(matches!(
        split_mnemonic(&m, 1, 1),
        Err(WalletError::Reasoned {
            reason: "split_parameters",
            ..
        })
    ));
    let set = split_mnemonic(&m, 3, 5).unwrap();
    assert_eq!(set.len(), 5);
    let given: Vec<&str> = set.iter().skip(1).take(3).map(|s| s.as_str()).collect();
    assert_eq!(mnemonic_from_sheets(&given).unwrap(), m);
    // A 128-bit set restores a secret, but not a wallet's 32 bytes.
    let small = sheets(&[3u8; 16], 2, 2);
    assert_eq!(combine(&refs(&small)).unwrap().as_slice(), &[3u8; 16]);
    assert!(matches!(
        mnemonic_from_sheets(&refs(&small)),
        Err(WalletError::Reasoned {
            reason: "shares_not_wallet",
            ..
        })
    ));
}

/// A 2-of-3 set over a `bytes`-byte value with iteration exponent `e`, made without the
/// encryption (whose cost is what is being tested): a well-formed set another tool could write.
fn set_with_exponent(e: u8, bytes: usize) -> Vec<String> {
    let value = vec![5u8; bytes];
    let mut rand = |out: &mut [u8]| getrandom::fill(out).map_err(|_| SplitError::Random);
    split_secret(2, 3, &value, &mut rand)
        .unwrap()
        .into_iter()
        .map(|(member_index, value)| {
            Share {
                identifier: 77,
                extendable: true,
                iteration_exponent: e,
                group_index: 0,
                group_threshold: 1,
                group_count: 1,
                member_index,
                member_threshold: 2,
                value,
            }
            .words()
            .as_str()
            .to_owned()
        })
        .collect()
}

fn reason_of(r: Result<Mnemonic, WalletError>) -> (&'static str, Vec<(&'static str, u64)>) {
    match r {
        Err(WalletError::Reasoned { reason, args, .. }) => (reason, args),
        Err(other) => panic!("not reasoned: {other}"),
        Ok(_) => panic!("accepted"),
    }
}

#[test]
fn a_slow_or_wrong_sized_set_is_refused_before_any_key_stretching() {
    // covers: [WAL-16]
    // Up to the cap: read (iteration exponent 4 is 4 × 40,000 PBKDF2 iterations).
    let four = set_with_exponent(MAX_ITERATION_EXPONENT, 32);
    assert!(mnemonic_from_sheets(&refs(&four[..2])).is_ok());
    // Above it: refused by its exponent before the encryption is undone. Exponent 15 would cost
    // 4 × 81,920,000 iterations, minutes of a processor, for sheets anyone can write.
    for e in [MAX_ITERATION_EXPONENT + 1, 15] {
        let slow = set_with_exponent(e, 32);
        assert_eq!(
            reason_of(mnemonic_from_sheets(&refs(&slow[1..]))),
            (
                "shares_iteration_exponent",
                vec![
                    ("exponent", u64::from(e)),
                    ("max", u64::from(MAX_ITERATION_EXPONENT))
                ]
            )
        );
        // The command line's explicit choice lifts the cap.
        if e <= 5 {
            assert!(mnemonic_from_sheets_up_to(&refs(&slow[1..]), e).is_ok());
        }
    }
    // A set whose secret is not 32 bytes is no wallet's: refused by its size, also before.
    let long = set_with_exponent(15, 64);
    assert_eq!(long[0].split(' ').count(), 59);
    assert_eq!(
        reason_of(mnemonic_from_sheets(&refs(&long[..2]))),
        ("shares_not_wallet", vec![("bytes", 64)])
    );
    assert_eq!(
        reason_of(mnemonic_from_sheets_up_to(&refs(&long[..2]), 15)),
        ("shares_not_wallet", vec![("bytes", 64)])
    );
}

#[test]
fn errors_carry_stable_reasons_and_figures() {
    // covers: [WAL-16]
    let reason = |e: SplitError| match WalletError::from(e) {
        WalletError::Reasoned { reason, args, .. } => (reason, args),
        other => panic!("not reasoned: {other}"),
    };
    assert_eq!(
        reason(SplitError::UnknownWord {
            share: 2,
            position: 7
        }),
        ("share_unknown_word", vec![("share", 2), ("position", 7)])
    );
    assert_eq!(
        reason(SplitError::Checksum { share: 3 }),
        ("share_checksum", vec![("share", 3)])
    );
    assert_eq!(
        reason(SplitError::TooFew { needed: 3, got: 2 }),
        ("shares_too_few", vec![("needed", 3), ("got", 2)])
    );
    assert_eq!(
        reason(SplitError::Duplicate { share: 2, first: 1 }),
        ("share_duplicate", vec![("share", 2), ("first", 1)])
    );
    assert_eq!(reason(SplitError::Digest).0, "shares_digest");
    assert_eq!(
        reason(SplitError::MixedSets { share: 2 }).0,
        "shares_mixed_sets"
    );
}

#[test]
fn mnemonic_entropy_round_trips() {
    let e: [u8; 32] = core::array::from_fn(|i| (i * 37 + 5) as u8);
    let m = Mnemonic::from_entropy(&e);
    assert_eq!(*m.entropy(), e);
    assert_eq!(*Mnemonic::parse(m.phrase()).unwrap().entropy(), e);
}
