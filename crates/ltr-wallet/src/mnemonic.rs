//! BIP39 mnemonics, English wordlist, 24 words only ([WAL-1]).

use std::fmt;
use std::sync::OnceLock;

use sha2::{Digest, Sha256, Sha512};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::error::{Result, WalletError};

/// Words in a wallet mnemonic.
pub const WORDS: usize = 24;
const WORDLIST_TEXT: &str = include_str!("bip39-english.txt");
const PBKDF2_ROUNDS: u32 = 2048;

/// The 2,048 English words, in order.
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

/// A validated 24-word mnemonic. The phrase is wiped from memory on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct Mnemonic(Zeroizing<String>);

impl fmt::Debug for Mnemonic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mnemonic(<redacted>)")
    }
}

/// Append `c` to `s` without leaving a copy of `s` behind: when `s` is full it is copied into a
/// larger buffer and the old one is wiped as it is dropped, where `String::push` would move it
/// and leave the old bytes in freed memory (review finding L6).
fn push_wiped(s: &mut Zeroizing<String>, c: char) {
    if s.len().saturating_add(c.len_utf8()) > s.capacity() {
        let mut bigger = Zeroizing::new(String::with_capacity(
            s.capacity().saturating_mul(2).max(64),
        ));
        bigger.push_str(s);
        *s = bigger;
    }
    s.push(c);
}

/// `text` NFKD-normalized (and lower-cased with `lower`), in memory that is wiped when dropped,
/// with no intermediate copy left behind.
pub(crate) fn normalized(text: &str, lower: bool) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(text.len().saturating_add(16)));
    for c in text.nfkd() {
        if lower {
            for l in c.to_lowercase() {
                push_wiped(&mut out, l);
            }
        } else {
            push_wiped(&mut out, c);
        }
    }
    out
}

/// Words for `entropy` (16–32 bytes, a multiple of 4): entropy bits, then the first
/// `len/4` bits of SHA-256(entropy) as a checksum, read 11 bits per word.
pub(crate) fn encode_entropy(entropy: &[u8]) -> Zeroizing<String> {
    let checksum_bits = entropy.len() / 4;
    let hash = Sha256::digest(entropy);
    let total_bits = entropy.len() * 8 + checksum_bits;
    let bit = |i: usize| -> u16 {
        let byte = if i < entropy.len() * 8 {
            entropy.get(i / 8)
        } else {
            hash.get((i - entropy.len() * 8) / 8)
        };
        byte.map_or(0, |b| u16::from((b >> (7 - (i % 8))) & 1))
    };
    let list = wordlist();
    // Sized for the longest words (8 letters and a space each): it never grows (L6).
    let mut out = Zeroizing::new(String::with_capacity((total_bits / 11).saturating_mul(9)));
    for w in 0..total_bits / 11 {
        let index = (0..11).fold(0u16, |acc, j| (acc << 1) | bit(w * 11 + j));
        if !out.is_empty() {
            push_wiped(&mut out, ' ');
        }
        for c in list
            .get(usize::from(index))
            .copied()
            .unwrap_or_default()
            .chars()
        {
            push_wiped(&mut out, c);
        }
    }
    out
}

/// PBKDF2-HMAC-SHA512 seed of any phrase ([WAL-1]); `phrase` is NFKD-normalized here.
pub(crate) fn seed_from_phrase(phrase: &str, passphrase: &str) -> Zeroizing<[u8; 64]> {
    let phrase = normalized(phrase, false);
    let mut salt = Zeroizing::new(String::with_capacity(passphrase.len().saturating_add(24)));
    salt.push_str("mnemonic");
    for c in passphrase.nfkd() {
        push_wiped(&mut salt, c);
    }
    let mut seed = Zeroizing::new([0u8; 64]);
    pbkdf2::pbkdf2_hmac::<Sha512>(
        phrase.as_bytes(),
        salt.as_bytes(),
        PBKDF2_ROUNDS,
        seed.as_mut(),
    );
    seed
}

impl Mnemonic {
    /// A new mnemonic from 256 bits of operating-system randomness.
    pub fn generate() -> Result<Self> {
        let mut entropy = Zeroizing::new([0u8; 32]);
        getrandom::fill(entropy.as_mut())
            .map_err(|_| WalletError::Invalid("no randomness available".into()))?;
        Ok(Self::from_entropy(&entropy))
    }

    /// The mnemonic for 32 bytes of entropy.
    pub fn from_entropy(entropy: &[u8; 32]) -> Self {
        Self(encode_entropy(entropy))
    }

    /// Parse and validate: exactly 24 words from the list, correct checksum. Case and extra
    /// whitespace are ignored.
    pub fn parse(phrase: &str) -> Result<Self> {
        let normalized = normalized(phrase, true);
        let words: Vec<&str> = normalized.split_whitespace().collect();
        if words.len() != WORDS {
            return Err(WalletError::Mnemonic(
                "a wallet mnemonic has exactly 24 words",
            ));
        }
        let list = wordlist();
        let mut bits: Zeroizing<Vec<bool>> = Zeroizing::new(Vec::with_capacity(WORDS * 11));
        for w in &words {
            let index = list
                .binary_search(w)
                .map_err(|_| WalletError::Mnemonic("unknown word"))?;
            bits.extend((0..11).rev().map(|j| (index >> j) & 1 == 1));
        }
        let mut entropy = Zeroizing::new([0u8; 32]);
        for (i, b) in bits.iter().take(256).enumerate() {
            if *b && let Some(byte) = entropy.get_mut(i / 8) {
                *byte |= 1 << (7 - (i % 8));
            }
        }
        let checksum = bits
            .iter()
            .skip(256)
            .fold(0u8, |acc, b| (acc << 1) | u8::from(*b));
        if Sha256::digest(entropy.as_slice()).first() != Some(&checksum) {
            return Err(WalletError::Mnemonic(
                "checksum mismatch (a word is wrong or out of order)",
            ));
        }
        let mut joined = Zeroizing::new(String::with_capacity(normalized.len()));
        for (i, w) in words.iter().enumerate() {
            if i > 0 {
                joined.push(' ');
            }
            joined.push_str(w);
        }
        Ok(Self(joined))
    }

    /// The 32 bytes of entropy the words encode (the secret that split recovery words share,
    /// [WAL-16]).
    pub fn entropy(&self) -> Zeroizing<[u8; 32]> {
        let list = wordlist();
        let mut entropy = Zeroizing::new([0u8; 32]);
        let mut bit = 0usize;
        // The phrase is always 24 words of the list (it was parsed or encoded): the first 256
        // of its 264 bits are the entropy, the rest the checksum.
        for w in self.0.split(' ') {
            let index = list.binary_search(&w).unwrap_or_default();
            for j in (0..11).rev() {
                if let Some(byte) = entropy.get_mut(bit / 8) {
                    *byte |= u8::from((index >> j) & 1 == 1) << (7 - bit % 8);
                }
                bit += 1;
            }
        }
        entropy
    }

    /// The phrase: 24 lowercase words separated by single spaces.
    pub fn phrase(&self) -> &str {
        &self.0
    }

    /// The 64-byte seed for `passphrase` (may be empty).
    pub fn to_seed(&self, passphrase: &str) -> Zeroizing<[u8; 64]> {
        seed_from_phrase(&self.0, passphrase)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;

    #[derive(serde::Deserialize)]
    struct Vector {
        entropy: String,
        mnemonic: String,
        seed: String,
    }

    #[derive(serde::Deserialize)]
    struct File {
        wordlist_sha256: String,
        passphrase: String,
        vectors: Vec<Vector>,
    }

    fn load() -> File {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/wallet/bip39.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn wordlist_is_the_official_one() {
        // covers: [WAL-1]
        let f = load();
        assert_eq!(
            hex::encode(Sha256::digest(WORDLIST_TEXT.as_bytes())),
            f.wordlist_sha256
        );
        let list = wordlist();
        assert_eq!(list.len(), 2048);
        assert!(
            list.windows(2).all(|w| w[0] < w[1]),
            "sorted, so binary search is valid"
        );
    }

    #[test]
    fn trezor_vectors() {
        // covers: [WAL-1]
        let f = load();
        assert_eq!(f.vectors.len(), 24);
        for v in &f.vectors {
            let entropy = hex::decode(&v.entropy).unwrap();
            assert_eq!(
                *encode_entropy(&entropy),
                v.mnemonic,
                "entropy {}",
                v.entropy
            );
            assert_eq!(
                hex::encode(*seed_from_phrase(&v.mnemonic, &f.passphrase)),
                v.seed
            );
            if entropy.len() == 32 {
                let m = Mnemonic::parse(&v.mnemonic).unwrap();
                assert_eq!(m, Mnemonic::from_entropy(&entropy.try_into().unwrap()));
                assert_eq!(hex::encode(*m.to_seed(&f.passphrase)), v.seed);
            } else {
                assert!(
                    Mnemonic::parse(&v.mnemonic).is_err(),
                    "only 24 words are accepted"
                );
            }
        }
    }

    #[test]
    fn secret_text_never_moves_while_it_grows() {
        // Review finding L6: a buffer holding words or a passphrase is copied into a larger one
        // and wiped, never moved by the allocator with its old bytes left behind.
        let mut s = Zeroizing::new(String::with_capacity(4));
        let start = s.as_ptr();
        for c in "abcd".chars() {
            push_wiped(&mut s, c);
        }
        assert_eq!(s.as_ptr(), start, "fits: no new buffer");
        push_wiped(&mut s, 'e');
        assert_eq!(&**s, "abcde");
        assert!(s.capacity() >= 64);
        // NFKD and lower-casing as before.
        assert_eq!(&**normalized("ＡＢｃ\u{FB01}", true), "abcfi");
        assert_eq!(&**normalized("Ａé", false), "Ae\u{301}");
        // The phrase of 24 of the longest words fits the buffer it starts with.
        let m = Mnemonic::from_entropy(&[0xFF; 32]);
        assert!(m.phrase().len() <= 24 * 9);
    }

    #[test]
    fn rejections_and_normalization() {
        // covers: [WAL-1]
        let good = Mnemonic::from_entropy(&[7u8; 32]);
        let words: Vec<&str> = good.phrase().split(' ').collect();
        // Case and spacing don't matter.
        let messy = format!("  {}  ", words.join("   ").to_uppercase());
        assert_eq!(Mnemonic::parse(&messy).unwrap(), good);
        // Swapping two different words breaks the checksum (with overwhelming probability).
        let mut swapped = words.clone();
        let j = (1..24).find(|&j| swapped[j] != swapped[0]).unwrap();
        swapped.swap(0, j);
        assert!(Mnemonic::parse(&swapped.join(" ")).is_err());
        assert!(Mnemonic::parse(&words[..23].join(" ")).is_err());
        let mut unknown = words.clone();
        unknown[5] = "notaword";
        assert!(Mnemonic::parse(&unknown.join(" ")).is_err());
        assert_eq!(format!("{good:?}"), "Mnemonic(<redacted>)");
        assert_ne!(Mnemonic::generate().unwrap(), Mnemonic::generate().unwrap());
    }
}
