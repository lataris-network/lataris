//! Split recovery words ([WAL-16]): the wallet's 32 bytes of BIP39 entropy ([WAL-1]) split into
//! sheets of SLIP-39 words, any `T` of `N` of which give the entropy back, and so the same 24 words
//! and the same wallet.
//!
//! This is SLIP-39 (`SatoshiLabs`, "Shamir's Secret-Sharing for Mnemonic Codes") as published:
//! Shamir's scheme over GF(256) with the secret at x = 255 and a digest at x = 254, the RS1024
//! checksum, the four-round Feistel encryption with PBKDF2-HMAC-SHA256, its own 1,024-word list.
//! A Lataris wallet makes one group (group threshold 1, group count 1) of `T` of `N` member shares,
//! with the extendable backup flag set, iteration exponent 1 and an empty SLIP-39 passphrase; a
//! 32-byte secret gives 33 words per sheet. Combining follows the whole specification (several
//! groups, either value of the extendable flag, any length), so a set made by another SLIP-39 tool
//! is read too: up to iteration exponent [`MAX_ITERATION_EXPONENT`] unless the caller lifts the
//! limit, since the exponent is written on the sheets and each step doubles the key stretching
//! done before anything else (a wallet's set is also refused by its size first).
//!
//! The field arithmetic uses no table indexed by secret data, and the checksum no branch on it.
//! Every secret byte lives in memory that is wiped when dropped.

use std::fmt;
use std::sync::OnceLock;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::WalletError;
use crate::mnemonic::Mnemonic;

const WORDLIST_TEXT: &str = include_str!("slip39-english.txt");

/// Words on a sheet of a 32-byte secret: 4 of fields, 26 of share value, 3 of checksum.
pub const SHEET_WORDS: usize = 33;
/// The most sheets in a set (and the highest threshold): 4 bits of member index.
pub const MAX_SHEETS: u8 = 16;
/// The iteration exponent of the sets a Lataris wallet makes: 4 × 5,000 PBKDF2 iterations.
pub const ITERATION_EXPONENT: u8 = 1;
/// The highest iteration exponent read unless the caller lifts the limit (4 × 40,000 PBKDF2
/// iterations). The exponent is written on the sheets by whoever made them, and the key stretching
/// runs before any password is asked: exponent 15 is 4 × 81,920,000 iterations, minutes of a
/// processor, for sheets anyone can write.
pub const MAX_ITERATION_EXPONENT: u8 = 4;
/// Every exponent the format holds (4 bits): for a caller who chose to wait (the command line's
/// `--allow-slow-sheets`).
pub const ANY_ITERATION_EXPONENT: u8 = 15;
/// The default split: any 2 of 3 sheets.
pub const DEFAULT_THRESHOLD: u8 = 2;
/// The default number of sheets.
pub const DEFAULT_COUNT: u8 = 3;

/// The 1,024 SLIP-39 words, in order.
pub fn wordlist() -> &'static [&'static str] {
    static LIST: OnceLock<Vec<&'static str>> = OnceLock::new();
    LIST.get_or_init(|| {
        WORDLIST_TEXT
            .lines()
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .collect()
    })
}

/// Why sheets could not be made or combined. Sheets are numbered from 1 in the order given, words
/// from 1 within a sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitError {
    /// Unsupported threshold or count: `1 ≤ T ≤ N ≤ 16`, and `T = 1` only with `N = 1`.
    Parameters {
        /// The threshold asked for.
        threshold: u8,
        /// The count asked for.
        count: u8,
    },
    /// A secret of `bytes` bytes cannot be split: at least 16, and an even number.
    SecretLength {
        /// Its length.
        bytes: usize,
    },
    /// No sheet was given.
    NoShares,
    /// Word `position` of sheet `share` is not a SLIP-39 word.
    UnknownWord {
        /// The sheet.
        share: usize,
        /// The word.
        position: usize,
    },
    /// Sheet `share` has a number of words no sheet has.
    Length {
        /// The sheet.
        share: usize,
        /// How many words it has.
        words: usize,
    },
    /// Sheet `share` fails its checksum: a word is wrong or out of order.
    Checksum {
        /// The sheet.
        share: usize,
    },
    /// Sheet `share` passes its checksum but its share value is not well formed.
    Padding {
        /// The sheet.
        share: usize,
    },
    /// Sheet `share` names more groups needed than its set has.
    GroupThreshold {
        /// The sheet.
        share: usize,
    },
    /// Sheet `share` is not of the same set as the sheets before it.
    MixedSets {
        /// The sheet.
        share: usize,
    },
    /// Sheet `share` has the same number in its set as sheet `first`.
    Duplicate {
        /// The sheet.
        share: usize,
        /// The earlier sheet with that number.
        first: usize,
    },
    /// Fewer sheets than the set needs.
    TooFew {
        /// The set's threshold.
        needed: usize,
        /// Sheets given.
        got: usize,
    },
    /// More sheets than the set needs.
    TooMany {
        /// The set's threshold.
        needed: usize,
        /// Sheets given.
        got: usize,
    },
    /// The sheets come from a set of several groups and do not complete the groups it needs.
    Groups {
        /// The groups the set needs.
        needed: usize,
        /// The groups given.
        got: usize,
    },
    /// The set's iteration exponent is above the highest this reader takes.
    IterationExponent {
        /// The set's exponent.
        exponent: u8,
        /// The highest taken.
        max: u8,
    },
    /// The set holds a secret of another size than the one needed.
    SecretSize {
        /// The size it holds.
        bytes: usize,
    },
    /// The sheets pass every check but do not combine: one of them was altered or forged.
    Digest,
    /// No randomness was available.
    Random,
}

impl fmt::Display for SplitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameters { threshold, count } => write!(
                f,
                "cannot split into {count} sheets with {threshold} needed: the number needed is 1 to \
                 the number of sheets, at most {MAX_SHEETS}, and 1 only for a single sheet"
            ),
            Self::SecretLength { bytes } => write!(
                f,
                "a secret of {bytes} bytes cannot be split: it needs at least 16, an even number"
            ),
            Self::NoShares => f.write_str("no sheet was given"),
            Self::UnknownWord { share, position } => write!(
                f,
                "sheet {share}: word {position} is not a word of the sheets' list"
            ),
            Self::Length { share, words } => write!(
                f,
                "sheet {share} has {words} words: a sheet of a Lataris wallet has {SHEET_WORDS}"
            ),
            Self::Checksum { share } => write!(
                f,
                "sheet {share} fails its checksum: a word is wrong or out of order"
            ),
            Self::Padding { share } => {
                write!(f, "sheet {share} is not well formed: a word is wrong")
            }
            Self::GroupThreshold { share } => write!(
                f,
                "sheet {share} is not well formed: it needs more groups than its set has"
            ),
            Self::MixedSets { share } => write!(
                f,
                "sheet {share} is from another set than the sheets before it: every sheet of a set \
                 starts with the same two words"
            ),
            Self::Duplicate { share, first } => {
                write!(
                    f,
                    "sheet {share} is the same sheet of the set as sheet {first}"
                )
            }
            Self::TooFew { needed, got } => {
                write!(f, "this set needs {needed} sheets, {got} given")
            }
            Self::TooMany { needed, got } => {
                write!(f, "this set needs exactly {needed} sheets, {got} given")
            }
            Self::Groups { needed, got } => {
                write!(f, "this set needs sheets from {needed} groups, {got} given")
            }
            Self::IterationExponent { exponent, max } => write!(
                f,
                "these sheets were made with iteration exponent {exponent}, which makes them slow to \
                 read: at most {max} is read here (the command line reads them with \
                 --allow-slow-sheets)"
            ),
            Self::SecretSize { bytes } => write!(
                f,
                "these sheets hold a secret of {bytes} bytes: the sheets of a Lataris wallet hold 32"
            ),
            Self::Digest => f.write_str(
                "the sheets do not combine: one of them was altered or is not from this set",
            ),
            Self::Random => f.write_str("no randomness available"),
        }
    }
}

impl std::error::Error for SplitError {}

/// Figures as `u64`, for the error's `data`.
fn figure(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

impl From<SplitError> for WalletError {
    fn from(e: SplitError) -> Self {
        let message = e.to_string();
        let r = |reason| WalletError::reasoned(reason, message.clone());
        match e {
            SplitError::Parameters { threshold, count } => r("split_parameters")
                .with_arg("threshold", u64::from(threshold))
                .with_arg("count", u64::from(count))
                .with_arg("max", u64::from(MAX_SHEETS)),
            SplitError::SecretLength { .. } => r("split_parameters"),
            SplitError::NoShares => r("shares_too_few").with_arg("needed", 1).with_arg("got", 0),
            SplitError::UnknownWord { share, position } => r("share_unknown_word")
                .with_arg("share", figure(share))
                .with_arg("position", figure(position)),
            SplitError::Length { share, words } => r("share_length")
                .with_arg("share", figure(share))
                .with_arg("words", figure(words)),
            SplitError::Checksum { share } => r("share_checksum").with_arg("share", figure(share)),
            SplitError::Padding { share } | SplitError::GroupThreshold { share } => {
                r("share_invalid").with_arg("share", figure(share))
            }
            SplitError::MixedSets { share } => {
                r("shares_mixed_sets").with_arg("share", figure(share))
            }
            SplitError::Duplicate { share, first } => r("share_duplicate")
                .with_arg("share", figure(share))
                .with_arg("first", figure(first)),
            SplitError::TooFew { needed, got } => r("shares_too_few")
                .with_arg("needed", figure(needed))
                .with_arg("got", figure(got)),
            SplitError::TooMany { needed, got } => r("shares_too_many")
                .with_arg("needed", figure(needed))
                .with_arg("got", figure(got)),
            SplitError::Groups { needed, got } => r("shares_groups")
                .with_arg("needed", figure(needed))
                .with_arg("got", figure(got)),
            SplitError::IterationExponent { exponent, max } => r("shares_iteration_exponent")
                .with_arg("exponent", u64::from(exponent))
                .with_arg("max", u64::from(max)),
            SplitError::SecretSize { bytes } => {
                r("shares_not_wallet").with_arg("bytes", figure(bytes))
            }
            SplitError::Digest => r("shares_digest"),
            SplitError::Random => WalletError::Invalid(message),
        }
    }
}

/// One sheet: a SLIP-39 member share. Its value is wiped when dropped.
pub struct Share {
    identifier: u16,
    extendable: bool,
    iteration_exponent: u8,
    group_index: u8,
    group_threshold: u8,
    group_count: u8,
    member_index: u8,
    member_threshold: u8,
    value: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Share(<redacted>)")
    }
}

impl Share {
    /// The set's random identifier (15 bits).
    pub fn identifier(&self) -> u16 {
        self.identifier
    }

    /// Whether the extendable backup flag is set.
    pub fn extendable(&self) -> bool {
        self.extendable
    }

    /// The iteration exponent `e` (`2,500 << e` PBKDF2 iterations a round).
    pub fn iteration_exponent(&self) -> u8 {
        self.iteration_exponent
    }

    /// The sheet's number in its group, from 0.
    pub fn member_index(&self) -> u8 {
        self.member_index
    }

    /// How many sheets of its group are needed.
    pub fn member_threshold(&self) -> u8 {
        self.member_threshold
    }
}

/// Bits per word.
const RADIX_BITS: usize = 10;
/// Words of fields before the share value: identifier, flag, exponent, group and member fields.
const HEADER_WORDS: usize = 4;
/// Words of checksum at the end.
const CHECKSUM_WORDS: usize = 3;
/// The shortest sheet: a 16-byte secret.
const MIN_WORDS: usize = 20;
/// The shortest secret, in bytes.
const MIN_SECRET: usize = 16;
/// Bytes of digest at x = 254.
const DIGEST_LEN: usize = 4;
/// Where the secret is on the polynomial.
const SECRET_INDEX: u8 = 255;
/// Where the digest is.
const DIGEST_INDEX: u8 = 254;
/// RS1024's customization strings, by the extendable backup flag.
const CUSTOMIZATION: &[u8] = b"shamir";
const CUSTOMIZATION_EXTENDABLE: &[u8] = b"shamir_extendable";
/// The generator of RS1024 (the specification's `GEN`).
const GEN: [u32; 10] = [
    0x00e0_e040,
    0x01c1_c080,
    0x0383_8100,
    0x0707_0200,
    0x0e0e_0009,
    0x1c0c_2412,
    0x3808_6c24,
    0x3090_fc48,
    0x21b1_f890,
    0x03f3_f120,
];

/// Shares as (x, value) pairs.
type Points = Vec<(u8, Zeroizing<Vec<u8>>)>;

/// A source of random bytes.
type Rand<'a> = dyn FnMut(&mut [u8]) -> Result<(), SplitError> + 'a;

fn low10(v: u64) -> u16 {
    u16::try_from(v & 0x3ff).unwrap_or_default()
}

fn mask(bits: usize) -> u32 {
    (1u32 << bits).wrapping_sub(1)
}

fn customization(extendable: bool) -> &'static [u8] {
    if extendable {
        CUSTOMIZATION_EXTENDABLE
    } else {
        CUSTOMIZATION
    }
}

/// RS1024's polymod over `cs` then `data`, without branches on the data.
fn polymod(cs: &[u8], data: &[u16]) -> u32 {
    let mut chk: u32 = 1;
    for v in cs
        .iter()
        .map(|&c| u32::from(c))
        .chain(data.iter().map(|&w| u32::from(w)))
    {
        let b = chk >> 20;
        chk = ((chk & 0x000f_ffff) << 10) ^ v;
        for (i, g) in GEN.iter().enumerate() {
            chk ^= g & ((b >> i) & 1).wrapping_neg();
        }
    }
    chk
}

/// The three checksum words of `data`.
fn create_checksum(cs: &[u8], data: &[u16]) -> [u16; CHECKSUM_WORDS] {
    let mut values = Zeroizing::new(Vec::with_capacity(data.len() + CHECKSUM_WORDS));
    values.extend_from_slice(data);
    values.extend_from_slice(&[0; CHECKSUM_WORDS]);
    let pm = u64::from(polymod(cs, &values) ^ 1);
    [low10(pm >> 20), low10(pm >> 10), low10(pm)]
}

/// `bytes` as `words` 10-bit words, big-endian, after enough zero bits to fill the first.
fn bytes_to_words(bytes: &[u8], words: usize) -> Zeroizing<Vec<u16>> {
    let mut out = Zeroizing::new(Vec::with_capacity(words));
    let mut acc: u32 = 0;
    // The padding: zero bits already in `acc`.
    let mut n = (words * RADIX_BITS).saturating_sub(bytes.len() * 8);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        n += 8;
        while n >= RADIX_BITS {
            n -= RADIX_BITS;
            out.push(low10(u64::from(acc >> n)));
        }
        acc &= mask(n);
    }
    out
}

/// 10-bit `words` as bytes, after `pad` leading bits; `None` if a padding bit is set.
fn words_to_bytes(words: &[u16], pad: usize) -> Option<Zeroizing<Vec<u8>>> {
    let bytes = (words.len() * RADIX_BITS).saturating_sub(pad) / 8;
    let mut out = Zeroizing::new(Vec::with_capacity(bytes));
    let (mut acc, mut n, mut skip, mut padding) = (0u32, 0usize, pad, 0u32);
    for &w in words {
        acc = (acc << RADIX_BITS) | u32::from(w);
        n += RADIX_BITS;
        let take = skip.min(n);
        if take > 0 {
            padding |= acc >> (n - take);
            n -= take;
            acc &= mask(n);
            skip -= take;
        }
        while n >= 8 {
            n -= 8;
            out.push(u8::try_from((acc >> n) & 0xff).unwrap_or_default());
        }
        acc &= mask(n);
    }
    (padding == 0).then_some(out)
}

impl Share {
    /// Read sheet number `number` (for errors) from its words: case and spacing are ignored.
    pub fn parse(words: &str, number: usize) -> Result<Self, SplitError> {
        let text = crate::mnemonic::normalized(words, true);
        let list = wordlist();
        let mut data = Zeroizing::new(Vec::with_capacity(text.split_whitespace().count()));
        for (i, w) in text.split_whitespace().enumerate() {
            let index = list
                .binary_search(&w)
                .map_err(|_| SplitError::UnknownWord {
                    share: number,
                    position: i + 1,
                })?;
            data.push(u16::try_from(index).unwrap_or_default());
        }
        let length = SplitError::Length {
            share: number,
            words: data.len(),
        };
        if data.len() < MIN_WORDS {
            return Err(length);
        }
        let value_words = data.len() - HEADER_WORDS - CHECKSUM_WORDS;
        let pad = (value_words * RADIX_BITS) % 16;
        if pad > 8 {
            return Err(length);
        }
        let extendable = data.get(1).is_some_and(|w| (w >> 4) & 1 == 1);
        if polymod(customization(extendable), &data) != 1 {
            return Err(SplitError::Checksum { share: number });
        }
        let head = data
            .iter()
            .take(HEADER_WORDS)
            .fold(0u64, |acc, &w| (acc << RADIX_BITS) | u64::from(w));
        let field = |shift: u32| u8::try_from((head >> shift) & 0xf).unwrap_or_default();
        let group_threshold = field(12) + 1;
        let group_count = field(8) + 1;
        if group_threshold > group_count {
            return Err(SplitError::GroupThreshold { share: number });
        }
        let value = data
            .get(HEADER_WORDS..data.len() - CHECKSUM_WORDS)
            .and_then(|v| words_to_bytes(v, pad))
            .ok_or(SplitError::Padding { share: number })?;
        Ok(Self {
            identifier: u16::try_from((head >> 25) & 0x7fff).unwrap_or_default(),
            extendable,
            iteration_exponent: field(20),
            group_index: field(16),
            group_threshold,
            group_count,
            member_index: field(4),
            member_threshold: field(0) + 1,
            value,
        })
    }

    /// The sheet's words, lower case, separated by single spaces.
    pub fn words(&self) -> Zeroizing<String> {
        let value_words = (self.value.len() * 8).div_ceil(RADIX_BITS);
        let mut data = Zeroizing::new(Vec::with_capacity(
            HEADER_WORDS + value_words + CHECKSUM_WORDS,
        ));
        let head = (u64::from(self.identifier & 0x7fff) << 25)
            | (u64::from(self.extendable) << 24)
            | (u64::from(self.iteration_exponent & 0xf) << 20)
            | (u64::from(self.group_index & 0xf) << 16)
            | (u64::from(self.group_threshold.saturating_sub(1) & 0xf) << 12)
            | (u64::from(self.group_count.saturating_sub(1) & 0xf) << 8)
            | (u64::from(self.member_index & 0xf) << 4)
            | u64::from(self.member_threshold.saturating_sub(1) & 0xf);
        for shift in [30, 20, 10, 0] {
            data.push(low10(head >> shift));
        }
        data.extend_from_slice(&bytes_to_words(&self.value, value_words));
        let checksum = create_checksum(customization(self.extendable), &data);
        data.extend_from_slice(&checksum);
        let list = wordlist();
        // Sized for the longest words (8 letters and a space each): it never grows.
        let mut out = Zeroizing::new(String::with_capacity(data.len() * 9));
        for (i, &w) in data.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(list.get(usize::from(w)).copied().unwrap_or_default());
        }
        out
    }
}

/// `a · b` in GF(256) modulo x⁸ + x⁴ + x³ + x + 1, in constant time: no table, no branch.
fn gf_mul(a: u8, b: u8) -> u8 {
    let (mut a, mut b, mut p) = (a, b, 0u8);
    for _ in 0..8 {
        p ^= a & (b & 1).wrapping_neg();
        let carry = (a >> 7).wrapping_neg();
        a = (a << 1) ^ (carry & 0x1b);
        b >>= 1;
    }
    p
}

/// `1 / a` in GF(256) as `a²⁵⁴` (0 for 0), in constant time.
fn gf_inv(a: u8) -> u8 {
    let (mut square, mut out) = (a, 1u8);
    for _ in 0..7 {
        square = gf_mul(square, square);
        out = gf_mul(out, square);
    }
    out
}

/// Interpolate: the value at `x` of the polynomials through `points` (distinct x, equal lengths).
fn interpolate(points: &[(u8, &[u8])], x: u8) -> Zeroizing<Vec<u8>> {
    if let Some((_, y)) = points.iter().find(|(xi, _)| *xi == x) {
        return Zeroizing::new(y.to_vec());
    }
    let len = points.first().map_or(0, |(_, y)| y.len());
    let mut out = Zeroizing::new(vec![0u8; len]);
    for (i, (xi, yi)) in points.iter().enumerate() {
        let mut basis = 1u8;
        for (j, (xj, _)) in points.iter().enumerate() {
            if i != j {
                basis = gf_mul(basis, gf_mul(x ^ xj, gf_inv(xi ^ xj)));
            }
        }
        for (o, y) in out.iter_mut().zip(yi.iter()) {
            *o ^= gf_mul(*y, basis);
        }
    }
    out
}

/// The first 4 bytes of HMAC-SHA256(key = `r`, `s`).
fn digest(r: &[u8], s: &[u8]) -> Zeroizing<[u8; DIGEST_LEN]> {
    // HMAC accepts keys of any length, so this cannot fail.
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(r)
        .unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    mac.update(s);
    let full = Zeroizing::new(mac.finalize().into_bytes());
    let mut out = Zeroizing::new([0u8; DIGEST_LEN]);
    for (o, b) in out.iter_mut().zip(full.iter()) {
        *o = *b;
    }
    out
}

/// `SplitSecret`: `count` shares of `secret` (indices 0..count), any `threshold` of which give it.
fn split_secret(
    threshold: u8,
    count: u8,
    secret: &[u8],
    rand: &mut Rand<'_>,
) -> Result<Points, SplitError> {
    if threshold == 1 {
        return Ok((0..count)
            .map(|i| (i, Zeroizing::new(secret.to_vec())))
            .collect());
    }
    let mut r = Zeroizing::new(vec![0u8; secret.len().saturating_sub(DIGEST_LEN)]);
    rand(&mut r)?;
    let mut d = Zeroizing::new(Vec::with_capacity(secret.len()));
    d.extend_from_slice(digest(&r, secret).as_slice());
    d.extend_from_slice(&r);
    let mut shares = Vec::with_capacity(usize::from(count));
    for i in 0..threshold - 2 {
        let mut y = Zeroizing::new(vec![0u8; secret.len()]);
        rand(&mut y)?;
        shares.push((i, y));
    }
    let rest: Points = {
        let base: Vec<(u8, &[u8])> = shares
            .iter()
            .map(|(x, y)| (*x, y.as_slice()))
            .chain([(DIGEST_INDEX, d.as_slice()), (SECRET_INDEX, secret)])
            .collect();
        (threshold - 2..count)
            .map(|i| (i, interpolate(&base, i)))
            .collect()
    };
    shares.extend(rest);
    Ok(shares)
}

/// `RecoverSecret`: the secret of threshold `t` from `points`, its digest checked.
fn recover_secret(t: u8, points: &[(u8, &[u8])]) -> Result<Zeroizing<Vec<u8>>, SplitError> {
    if t == 1 {
        return points
            .first()
            .map(|(_, y)| Zeroizing::new(y.to_vec()))
            .ok_or(SplitError::NoShares);
    }
    let secret = interpolate(points, SECRET_INDEX);
    let d = interpolate(points, DIGEST_INDEX);
    let (want, r) = d.split_at_checked(DIGEST_LEN).ok_or(SplitError::Digest)?;
    let got = digest(r, &secret);
    let diff = want
        .iter()
        .zip(got.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    if diff == 0 {
        Ok(secret)
    } else {
        Err(SplitError::Digest)
    }
}

/// The Feistel network over `input` with rounds `rounds` (0, 1, 2, 3 encrypts; 3, 2, 1, 0
/// decrypts), PBKDF2-HMAC-SHA256 as its round function.
fn feistel(
    input: &[u8],
    passphrase: &[u8],
    e: u8,
    identifier: u16,
    extendable: bool,
    rounds: [u8; 4],
) -> Zeroizing<Vec<u8>> {
    let half = input.len() / 2;
    let (l, r) = input.split_at(half);
    let mut left = Zeroizing::new(l.to_vec());
    let mut right = Zeroizing::new(r.to_vec());
    // Sized once, so they never grow and leave a copy behind.
    let mut password = Zeroizing::new(Vec::with_capacity(1 + passphrase.len()));
    let mut salt = Zeroizing::new(Vec::with_capacity(CUSTOMIZATION.len() + 2 + half));
    let mut f = Zeroizing::new(vec![0u8; half]);
    let iterations = 2500u32 << (e & 0xf);
    for i in rounds {
        password.clear();
        password.push(i);
        password.extend_from_slice(passphrase);
        salt.clear();
        if !extendable {
            salt.extend_from_slice(CUSTOMIZATION);
            salt.extend_from_slice(&identifier.to_be_bytes());
        }
        salt.extend_from_slice(&right);
        pbkdf2::pbkdf2_hmac::<Sha256>(&password, &salt, iterations, &mut f);
        for (a, b) in left.iter_mut().zip(f.iter()) {
            *a ^= b;
        }
        std::mem::swap(&mut left, &mut right);
    }
    let mut out = Zeroizing::new(Vec::with_capacity(input.len()));
    out.extend_from_slice(&right);
    out.extend_from_slice(&left);
    out
}

/// Whether `threshold` of `count` is a set SLIP-39 allows.
fn check_parameters(threshold: u8, count: u8) -> Result<(), SplitError> {
    if threshold == 0 || threshold > count || count > MAX_SHEETS || (threshold == 1 && count > 1) {
        return Err(SplitError::Parameters { threshold, count });
    }
    Ok(())
}

/// `GenerateShares` for one group of `threshold` of `count`, extendable, empty passphrase, with
/// iteration exponent `e` and random bytes from `rand`, drawn in this order: the identifier (2
/// bytes, big-endian, top bit cleared), then for a threshold of 2 or more the digest's random part
/// and the `threshold - 2` random share values.
fn split_with(
    secret: &[u8],
    threshold: u8,
    count: u8,
    e: u8,
    rand: &mut Rand<'_>,
) -> Result<Vec<Share>, SplitError> {
    check_parameters(threshold, count)?;
    if secret.len() < MIN_SECRET || !secret.len().is_multiple_of(2) {
        return Err(SplitError::SecretLength {
            bytes: secret.len(),
        });
    }
    let mut id = [0u8; 2];
    rand(&mut id)?;
    let identifier = u16::from_be_bytes(id) & 0x7fff;
    let ems = feistel(secret, b"", e, identifier, true, [0, 1, 2, 3]);
    // One group of one: the group share is the encrypted secret itself.
    let group = split_secret(1, 1, &ems, rand)?;
    let (_, group_share) = group.first().ok_or(SplitError::NoShares)?;
    let members = split_secret(threshold, count, group_share, rand)?;
    Ok(members
        .into_iter()
        .map(|(member_index, value)| Share {
            identifier,
            extendable: true,
            iteration_exponent: e,
            group_index: 0,
            group_threshold: 1,
            group_count: 1,
            member_index,
            member_threshold: threshold,
            value,
        })
        .collect())
}

/// Split `secret` into `count` sheets, any `threshold` of which restore it, with the operating
/// system's randomness (the generator the wallet's mnemonics come from): the words of each sheet.
pub fn split(
    secret: &[u8],
    threshold: u8,
    count: u8,
) -> Result<Vec<Zeroizing<String>>, SplitError> {
    let mut rand = |out: &mut [u8]| getrandom::fill(out).map_err(|_| SplitError::Random);
    Ok(
        split_with(secret, threshold, count, ITERATION_EXPONENT, &mut rand)?
            .iter()
            .map(Share::words)
            .collect(),
    )
}

/// What a reader takes beyond the specification's own checks, both checked before any key
/// stretching.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// The highest iteration exponent.
    max_exponent: u8,
    /// The size of secret needed, if one is.
    secret_len: Option<usize>,
}

/// Combine sheets (each a string of words) with SLIP-39 passphrase `passphrase`: every check of
/// the specification and `limits`, then the secret.
fn combine_with(
    sheets: &[&str],
    passphrase: &[u8],
    limits: Limits,
) -> Result<Zeroizing<Vec<u8>>, SplitError> {
    let shares = sheets
        .iter()
        .enumerate()
        .map(|(i, s)| Share::parse(s, i + 1))
        .collect::<Result<Vec<Share>, SplitError>>()?;
    let first = shares.first().ok_or(SplitError::NoShares)?;
    let common = |s: &Share| {
        (
            s.identifier,
            s.extendable,
            s.iteration_exponent,
            s.group_threshold,
            s.group_count,
            s.value.len(),
        )
    };
    for (i, s) in shares.iter().enumerate() {
        if common(s) != common(first) {
            return Err(SplitError::MixedSets { share: i + 1 });
        }
        if let Some(j) = shares
            .iter()
            .take(i)
            .position(|o| o.group_index == s.group_index && o.member_index == s.member_index)
        {
            return Err(SplitError::Duplicate {
                share: i + 1,
                first: j + 1,
            });
        }
    }
    // Every sheet has the set's size and exponent: both are refused here, before the digest is
    // computed and the encryption undone.
    if let Some(len) = limits.secret_len
        && first.value.len() != len
    {
        return Err(SplitError::SecretSize {
            bytes: first.value.len(),
        });
    }
    if first.iteration_exponent > limits.max_exponent {
        return Err(SplitError::IterationExponent {
            exponent: first.iteration_exponent,
            max: limits.max_exponent,
        });
    }
    // The groups, in the order their first sheet was given.
    let mut groups: Vec<(u8, Vec<&Share>)> = Vec::new();
    for (i, s) in shares.iter().enumerate() {
        match groups.iter_mut().find(|(g, _)| *g == s.group_index) {
            Some((_, members)) => {
                if members
                    .first()
                    .is_some_and(|m| m.member_threshold != s.member_threshold)
                {
                    return Err(SplitError::MixedSets { share: i + 1 });
                }
                members.push(s);
            }
            None => groups.push((s.group_index, vec![s])),
        }
    }
    let needed_groups = usize::from(first.group_threshold);
    if groups.len() != needed_groups {
        return Err(SplitError::Groups {
            needed: needed_groups,
            got: groups.len(),
        });
    }
    let mut group_shares: Points = Vec::with_capacity(groups.len());
    for (index, members) in &groups {
        let t = members.first().map_or(1, |m| m.member_threshold);
        let (needed, got) = (usize::from(t), members.len());
        if got < needed {
            return Err(SplitError::TooFew { needed, got });
        }
        if got > needed {
            return Err(SplitError::TooMany { needed, got });
        }
        let points: Vec<(u8, &[u8])> = members
            .iter()
            .map(|m| (m.member_index, m.value.as_slice()))
            .collect();
        group_shares.push((*index, recover_secret(t, &points)?));
    }
    let points: Vec<(u8, &[u8])> = group_shares
        .iter()
        .map(|(x, y)| (*x, y.as_slice()))
        .collect();
    let ems = recover_secret(first.group_threshold, &points)?;
    Ok(feistel(
        &ems,
        passphrase,
        first.iteration_exponent,
        first.identifier,
        first.extendable,
        [3, 2, 1, 0],
    ))
}

/// Combine sheets (each a string of words) back into the secret; the SLIP-39 passphrase is empty,
/// the iteration exponent at most [`MAX_ITERATION_EXPONENT`].
pub fn combine(sheets: &[&str]) -> Result<Zeroizing<Vec<u8>>, SplitError> {
    combine_with(
        sheets,
        b"",
        Limits {
            max_exponent: MAX_ITERATION_EXPONENT,
            secret_len: None,
        },
    )
}

/// A wallet's sheets: its recovery words' entropy split `threshold` of `count`
/// (`2 ≤ threshold ≤ count ≤ 16`): the words of each sheet.
pub fn split_mnemonic(
    mnemonic: &Mnemonic,
    threshold: u8,
    count: u8,
) -> Result<Vec<Zeroizing<String>>, WalletError> {
    check_wallet_parameters(threshold, count)?;
    Ok(split(mnemonic.entropy().as_slice(), threshold, count)?)
}

/// Whether a wallet may split its words `threshold` of `count`: `2 ≤ threshold ≤ count ≤ 16` (a
/// sheet that alone restores the wallet would only be the recovery words written another way).
pub fn check_wallet_parameters(threshold: u8, count: u8) -> Result<(), WalletError> {
    if threshold < 2 || check_parameters(threshold, count).is_err() {
        return Err(WalletError::reasoned(
            "split_parameters",
            format!(
                "cannot split into {count} sheets with {threshold} needed: a wallet's sheets need \
                 2 or more to restore it, at most as many as there are sheets, and at most \
                 {MAX_SHEETS} sheets"
            ),
        )
        .with_arg("threshold", u64::from(threshold))
        .with_arg("count", u64::from(count))
        .with_arg("max", u64::from(MAX_SHEETS)));
    }
    Ok(())
}

/// The recovery words that `sheets` restore: they must hold 32 bytes, a wallet's entropy, with an
/// iteration exponent of at most [`MAX_ITERATION_EXPONENT`].
pub fn mnemonic_from_sheets(sheets: &[&str]) -> Result<Mnemonic, WalletError> {
    mnemonic_from_sheets_up_to(sheets, MAX_ITERATION_EXPONENT)
}

/// [`mnemonic_from_sheets`] reading sets up to iteration exponent `max_exponent`
/// ([`ANY_ITERATION_EXPONENT`] for every set: only on an explicit choice of whoever waits).
pub fn mnemonic_from_sheets_up_to(
    sheets: &[&str],
    max_exponent: u8,
) -> Result<Mnemonic, WalletError> {
    let mut entropy = Zeroizing::new([0u8; 32]);
    let secret = combine_with(
        sheets,
        b"",
        Limits {
            max_exponent,
            secret_len: Some(entropy.len()),
        },
    )?;
    if secret.len() != entropy.len() {
        return Err(SplitError::SecretSize {
            bytes: secret.len(),
        }
        .into());
    }
    for (e, s) in entropy.iter_mut().zip(secret.iter()) {
        *e = *s;
    }
    Ok(Mnemonic::from_entropy(&entropy))
}

#[cfg(test)]
mod tests;
