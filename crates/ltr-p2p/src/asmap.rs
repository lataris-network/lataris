//! IP prefix to AS number maps (`--asmap`, [P2P-28]).
//!
//! With a map loaded, an address that the map covers takes its autonomous system as its address
//! group ([P2P-9]): one operator holding many /16s is then one group, not many. The file is text:
//!
//! ```text
//! # comments and blank lines are ignored
//! 198.51.100.0/24 64496
//! 203.0.113.0/24 64496
//! 2001:db8::/32 64497
//! sha256 <64 hex digits>
//! ```
//!
//! Each entry line is `prefix/length AS-number`: the prefix in its canonical form, host bits zero,
//! IPv4 before IPv6, and in strictly increasing order of (family, address, length); AS numbers are
//! 1 to 4,294,967,295. The last line is the SHA-256 of the entry lines, each followed by `\n`, so a
//! truncated or edited file is refused. A lookup takes the longest prefix that covers the address.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Largest file accepted.
pub const MAX_FILE: u64 = 64 << 20;

/// Why a map was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AsmapError {
    /// The file could not be read.
    #[error("cannot read the asmap file: {0}")]
    Io(String),
    /// The file is larger than [`MAX_FILE`].
    #[error("the asmap file is larger than 64 MiB")]
    TooLarge,
    /// A line is not `prefix/length AS`.
    #[error("asmap line {0}: {1}")]
    Line(usize, &'static str),
    /// Entries are not in strictly increasing order.
    #[error("asmap line {0}: entries must be sorted, each after the one before")]
    Order(usize),
    /// The `sha256` line is missing.
    #[error("the asmap file has no sha256 line")]
    NoChecksum,
    /// Something follows the `sha256` line.
    #[error("asmap line {0}: nothing may follow the sha256 line")]
    AfterChecksum(usize),
    /// The checksum does not match the entries.
    #[error("the asmap checksum does not match its entries (truncated or edited file)")]
    Checksum,
    /// No entries.
    #[error("the asmap file has no entries")]
    Empty,
}

/// A loaded map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asmap {
    /// (family 4 or 6, prefix length, prefix bits) → AS number.
    map: HashMap<(u8, u8, u128), u32>,
    /// The prefix lengths present, longest first, per family.
    lens4: Vec<u8>,
    lens6: Vec<u8>,
    checksum: [u8; 32],
}

/// The family and the address bits of `ip`, IPv4-mapped IPv6 as IPv4.
fn bits(ip: &IpAddr) -> (u8, u128) {
    match ip.to_canonical() {
        IpAddr::V4(v4) => (4, u128::from(u32::from(v4))),
        IpAddr::V6(v6) => (6, u128::from(v6)),
    }
}

/// `v` with all but the top `len` of `width` bits cleared.
fn mask(v: u128, len: u8, width: u8) -> u128 {
    let host = u32::from(width.saturating_sub(len));
    if host >= 128 { 0 } else { (v >> host) << host }
}

impl Asmap {
    /// Read and check the map at `path`.
    pub fn load(path: &Path) -> Result<Self, AsmapError> {
        let size = std::fs::metadata(path)
            .map_err(|e| AsmapError::Io(e.to_string()))?
            .len();
        if size > MAX_FILE {
            return Err(AsmapError::TooLarge);
        }
        let text = std::fs::read_to_string(path).map_err(|e| AsmapError::Io(e.to_string()))?;
        Self::parse(&text)
    }

    /// Parse and check a map.
    pub fn parse(text: &str) -> Result<Self, AsmapError> {
        let mut hasher = Sha256::new();
        let mut map = HashMap::new();
        let mut checksum = None;
        let mut last: Option<(u8, u128, u8)> = None;
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            let line = raw.trim_end_matches('\r');
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            if checksum.is_some() {
                return Err(AsmapError::AfterChecksum(n));
            }
            if let Some(hex_sum) = line.strip_prefix("sha256 ") {
                if hex_sum.bytes().any(|b| b.is_ascii_uppercase()) {
                    return Err(AsmapError::Line(n, "the checksum is not lowercase hex"));
                }
                let mut sum = [0u8; 32];
                hex::decode_to_slice(hex_sum, &mut sum)
                    .map_err(|_| AsmapError::Line(n, "the checksum is not 64 hex digits"))?;
                checksum = Some(sum);
                continue;
            }
            let (prefix, asn) = line
                .split_once(' ')
                .ok_or(AsmapError::Line(n, "expected `prefix/length AS-number`"))?;
            let (ip_text, len_text) = prefix
                .split_once('/')
                .ok_or(AsmapError::Line(n, "the prefix has no /length"))?;
            let ip: IpAddr = ip_text
                .parse()
                .map_err(|_| AsmapError::Line(n, "not an IP address"))?;
            if ip.to_string() != ip_text {
                return Err(AsmapError::Line(n, "the address is not in canonical form"));
            }
            if let IpAddr::V6(v6) = ip
                && v6.to_ipv4_mapped().is_some()
            {
                return Err(AsmapError::Line(n, "write IPv4 prefixes as IPv4"));
            }
            let len: u8 = len_text
                .parse()
                .map_err(|_| AsmapError::Line(n, "the length is not a number"))?;
            if len.to_string() != len_text {
                return Err(AsmapError::Line(n, "the length is not in canonical form"));
            }
            let asn_text = asn;
            let asn: u32 = asn_text
                .parse()
                .map_err(|_| AsmapError::Line(n, "the AS number is not 1 to 4294967295"))?;
            if asn == 0 || asn.to_string() != asn_text {
                return Err(AsmapError::Line(n, "the AS number is not 1 to 4294967295"));
            }
            let (family, v) = bits(&ip);
            let width = if family == 4 { 32 } else { 128 };
            if len > width {
                return Err(AsmapError::Line(n, "the prefix length is too long"));
            }
            if mask(v, len, width) != v {
                return Err(AsmapError::Line(n, "host bits are set after the prefix"));
            }
            let key = (family, v, len);
            if last.is_some_and(|l| l >= key) {
                return Err(AsmapError::Order(n));
            }
            last = Some(key);
            hasher.update(line.as_bytes());
            hasher.update(b"\n");
            map.insert((family, len, v), asn);
        }
        let want = checksum.ok_or(AsmapError::NoChecksum)?;
        let got: [u8; 32] = hasher.finalize().into();
        if got != want {
            return Err(AsmapError::Checksum);
        }
        if map.is_empty() {
            return Err(AsmapError::Empty);
        }
        let lens = |family: u8| {
            let mut l: Vec<u8> = map
                .keys()
                .filter(|(f, _, _)| *f == family)
                .map(|(_, len, _)| *len)
                .collect();
            l.sort_unstable_by(|a, b| b.cmp(a));
            l.dedup();
            l
        };
        Ok(Self {
            lens4: lens(4),
            lens6: lens(6),
            map,
            checksum: want,
        })
    }

    /// The AS number of the longest prefix covering `ip`, if any.
    pub fn lookup(&self, ip: &IpAddr) -> Option<u32> {
        let (family, v) = bits(ip);
        let (lens, width) = if family == 4 {
            (&self.lens4, 32)
        } else {
            (&self.lens6, 128)
        };
        lens.iter()
            .find_map(|len| self.map.get(&(family, *len, mask(v, *len, width))))
            .copied()
    }

    /// The file's checksum (its `sha256` line), shown by `getnetworkinfo`.
    pub fn checksum(&self) -> [u8; 32] {
        self.checksum
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// True with no entries (never, for a map that loaded).
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// The text of a map with `entries` (written in the order given) and its checksum: for tools and
/// tests that make maps.
pub fn write(entries: &[(&str, u32)]) -> String {
    let body = entries.iter().fold(String::new(), |s, (p, a)| {
        s + p + " " + &a.to_string() + "\n"
    });
    let sum = Sha256::digest(body.as_bytes());
    format!("{body}sha256 {}\n", hex::encode(sum))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn the_longest_covering_prefix_names_the_as() {
        // covers: [P2P-28]
        let m = Asmap::parse(&write(&[
            ("10.0.0.0/8", 1),
            ("10.1.0.0/16", 2),
            ("10.1.2.0/24", 3),
            ("2001:db8::/32", 4),
            ("2001:db8:1::/48", 5),
        ]))
        .unwrap();
        assert_eq!(m.len(), 5);
        assert_eq!(m.lookup(&ip("10.9.9.9")), Some(1));
        assert_eq!(m.lookup(&ip("10.1.9.9")), Some(2));
        assert_eq!(m.lookup(&ip("10.1.2.3")), Some(3));
        assert_eq!(m.lookup(&ip("::ffff:10.1.2.3")), Some(3), "mapped as IPv4");
        assert_eq!(m.lookup(&ip("11.0.0.1")), None);
        assert_eq!(m.lookup(&ip("2001:db8:2::1")), Some(4));
        assert_eq!(m.lookup(&ip("2001:db8:1::1")), Some(5));
        assert_eq!(m.lookup(&ip("2001:db9::1")), None);
    }

    #[test]
    fn the_fixture_loads() {
        // covers: [P2P-28]
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/asmap.txt");
        let m = Asmap::load(&path).unwrap();
        assert_eq!(m.lookup(&ip("127.0.0.2")), m.lookup(&ip("127.0.0.3")));
        assert!(m.lookup(&ip("127.0.0.2")).is_some());
        assert_ne!(m.lookup(&ip("127.0.0.2")), m.lookup(&ip("127.0.0.4")));
        assert_eq!(m.lookup(&ip("127.0.0.1")), None);
        assert_eq!(m.lookup(&ip("198.51.100.4")), m.lookup(&ip("203.0.113.4")));
        assert_eq!(m.lookup(&ip("2001:db8::7")), Some(64_499));
        assert_eq!(
            hex::encode(m.checksum()),
            std::fs::read_to_string(&path)
                .unwrap()
                .lines()
                .last()
                .unwrap()
                .trim_start_matches("sha256 ")
        );
    }

    #[test]
    fn bad_files_are_refused() {
        // covers: [P2P-28]
        let good = write(&[("1.2.0.0/16", 7), ("1.3.0.0/16", 7)]);
        assert!(Asmap::parse(&good).is_ok());
        // An edited entry, a dropped line or a missing checksum.
        assert_eq!(
            Asmap::parse(&good.replacen(" 7", " 8", 1)),
            Err(AsmapError::Checksum)
        );
        let dropped = good
            .lines()
            .skip(1)
            .fold(String::new(), |s, l| s + l + "\n");
        assert_eq!(Asmap::parse(&dropped), Err(AsmapError::Checksum));
        let unsummed = good
            .lines()
            .take(2)
            .fold(String::new(), |s, l| s + l + "\n");
        assert_eq!(Asmap::parse(&unsummed), Err(AsmapError::NoChecksum));
        assert_eq!(
            Asmap::parse(&format!("{good}1.4.0.0/16 7\n")),
            Err(AsmapError::AfterChecksum(4))
        );
        // Order, host bits, lengths, AS numbers, forms.
        assert_eq!(
            Asmap::parse(&write(&[("1.3.0.0/16", 7), ("1.2.0.0/16", 7)])),
            Err(AsmapError::Order(2))
        );
        assert_eq!(
            Asmap::parse(&write(&[("1.2.0.0/16", 7), ("1.2.0.0/16", 8)])),
            Err(AsmapError::Order(2))
        );
        for (prefix, asn) in [
            ("1.2.3.0/16", 7),
            ("1.2.0.0/33", 7),
            ("1.2.0.0/16", 0),
            ("::ffff:1.2.0.0/112", 7),
            ("2001:0db8::/32", 7),
            ("1.2.0.0/016", 7),
            ("1.2.0.0", 7),
        ] {
            assert!(
                matches!(
                    Asmap::parse(&write(&[(prefix, asn)])),
                    Err(AsmapError::Line(1, _))
                ),
                "{prefix} {asn}"
            );
        }
        assert!(matches!(
            Asmap::parse("1.2.0.0/16 +7\nsha256 00\n"),
            Err(AsmapError::Line(..))
        ));
        assert_eq!(Asmap::parse(&write(&[])), Err(AsmapError::Empty));
        assert!(matches!(
            Asmap::parse(&good.to_uppercase().replace("SHA256", "sha256")),
            Err(AsmapError::Line(3, _))
        ));
    }
}
