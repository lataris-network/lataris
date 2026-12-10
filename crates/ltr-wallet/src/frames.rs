//! Animated-QR transport of PSLTs (SPEC [WAL-10]).
//!
//! A signed P2PQH input carries an ML-DSA-65 signature and public key (about 5 KB), so a PSLT is
//! far too large for one QR code. It travels as a sequence of frames, each small enough for one
//! QR code, shown one after another:
//!
//! ```text
//! LTRP/<seq>/<total>/<checksum8>/<payload>
//! ```
//!
//! `seq` is 1..=`total` (decimal, no leading zeros), `checksum8` the first 4 bytes of SHA-256 over
//! the whole PSLT as 8 uppercase hex digits, and `payload` that frame's slice of the PSLT bytes in
//! RFC 4648 base32 (uppercase, no padding). Every character is in the QR alphanumeric set, the
//! densest mode a text QR code has. Frames are read in any order; a copy of a frame already read
//! is ignored; the PSLT is the slices joined in `seq` order, and it is refused unless its
//! checksum matches.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::error::{Result, WalletError};
use crate::pslt::Pslt;

/// The first field of every frame.
pub const FRAME_PREFIX: &str = "LTRP";
/// PSLT bytes per frame an encoder uses by default: 480 base32 characters, a frame of about 500
/// characters, which fits a QR code of version 15 at error correction level M.
pub const DEFAULT_FRAME_BYTES: usize = 300;
/// The most PSLT bytes one frame may carry (a QR code holds at most 4,296 alphanumeric characters).
pub const MAX_FRAME_BYTES: usize = 2_500;
/// The most frames one PSLT may take.
pub const MAX_FRAMES: usize = 4_096;
/// The largest PSLT the transport carries, in bytes.
pub const MAX_TRANSPORT_BYTES: usize = 1 << 20;

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn bad(m: impl Into<String>) -> WalletError {
    WalletError::Invalid(format!("PSLT frame: {}", m.into()))
}

/// RFC 4648 base32, uppercase, without padding.
pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let i = usize::try_from((buffer >> bits) & 31).unwrap_or(0);
            out.push(char::from(B32.get(i).copied().unwrap_or(b'A')));
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        let i = usize::try_from((buffer << (5 - bits)) & 31).unwrap_or(0);
        out.push(char::from(B32.get(i).copied().unwrap_or(b'A')));
    }
    out
}

/// Strict [`base32_encode`] decoding: only `A–Z 2–7`, no padding, a length a byte string can
/// have, and the unused low bits of the last character zero (one text per byte string).
pub fn base32_decode(text: &str) -> Result<Vec<u8>> {
    if matches!(text.len() % 8, 1 | 3 | 6) {
        return Err(bad("base32 of an impossible length"));
    }
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return Err(bad("a character outside base32 (A–Z, 2–7)")),
        };
        buffer = (buffer << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xFF).unwrap_or(0));
        }
        buffer &= (1 << bits) - 1;
    }
    if buffer != 0 {
        return Err(bad("base32 with stray bits at the end"));
    }
    Ok(out)
}

/// The checksum of `bytes`: the first 4 bytes of SHA-256.
pub fn checksum(bytes: &[u8]) -> [u8; 4] {
    let d = Sha256::digest(bytes);
    let mut c = [0u8; 4];
    for (slot, b) in c.iter_mut().zip(d.iter()) {
        *slot = *b;
    }
    c
}

/// Split `bytes` into frames of at most `frame_bytes` bytes each (the last may be shorter).
pub fn encode_frames(bytes: &[u8], frame_bytes: usize) -> Result<Vec<String>> {
    if bytes.is_empty() {
        return Err(bad("nothing to send"));
    }
    if bytes.len() > MAX_TRANSPORT_BYTES {
        return Err(bad(format!(
            "{} bytes is more than the {MAX_TRANSPORT_BYTES} the transport carries",
            bytes.len()
        )));
    }
    if !(1..=MAX_FRAME_BYTES).contains(&frame_bytes) {
        return Err(bad(format!(
            "frame size must be 1..={MAX_FRAME_BYTES} bytes"
        )));
    }
    let total = bytes.len().div_ceil(frame_bytes);
    if total > MAX_FRAMES {
        return Err(bad(format!(
            "{total} frames is more than {MAX_FRAMES}: use larger frames"
        )));
    }
    let sum = hex::encode_upper(checksum(bytes));
    Ok(bytes
        .chunks(frame_bytes)
        .enumerate()
        .map(|(i, chunk)| {
            format!(
                "{FRAME_PREFIX}/{}/{total}/{sum}/{}",
                i + 1,
                base32_encode(chunk)
            )
        })
        .collect())
}

/// The frames of `pslt`, `frame_bytes` PSLT bytes each.
pub fn pslt_frames(pslt: &Pslt, frame_bytes: usize) -> Result<Vec<String>> {
    encode_frames(&ltr_primitives::encode::Encode::encode(pslt), frame_bytes)
}

/// A decimal without sign or leading zeros, 1..=`max`.
fn number(s: &str, what: &str, max: usize) -> Result<usize> {
    let ok = !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    let n: usize = s
        .parse()
        .ok()
        .filter(|_| ok && !s.starts_with('0'))
        .ok_or_else(|| bad(format!("{what} is not a number from 1 to {max}")))?;
    if n > max {
        return Err(bad(format!("{what} is not a number from 1 to {max}")));
    }
    Ok(n)
}

/// One frame, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Its place, 1-based.
    pub seq: usize,
    /// How many frames the PSLT takes.
    pub total: usize,
    /// The checksum of the whole PSLT.
    pub checksum: [u8; 4],
    /// Its slice of the PSLT.
    pub payload: Vec<u8>,
}

impl Frame {
    /// Parse one frame (surrounding white space is ignored).
    pub fn parse(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.trim().split('/').collect();
        let [prefix, seq, total, sum, payload] = parts.as_slice() else {
            return Err(bad("not LTRP/<seq>/<total>/<checksum>/<data>"));
        };
        if *prefix != FRAME_PREFIX {
            return Err(bad("it does not start with LTRP/"));
        }
        let total = number(total, "the frame count", MAX_FRAMES)?;
        let seq = number(seq, "the frame number", total)?;
        if sum.len() != 8 || !sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')) {
            return Err(bad("the checksum is not 8 uppercase hex digits"));
        }
        let mut checksum = [0u8; 4];
        hex::decode_to_slice(sum, &mut checksum).map_err(|_| bad("checksum"))?;
        let payload = base32_decode(payload)?;
        if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
            return Err(bad(format!("a frame carries 1..={MAX_FRAME_BYTES} bytes")));
        }
        Ok(Self {
            seq,
            total,
            checksum,
            payload,
        })
    }
}

/// What [`FrameCollector::add`] did with a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    /// A frame not seen before.
    New,
    /// A copy of a frame already read: ignored.
    Duplicate,
}

/// Frames read so far, in any order, toward one PSLT.
#[derive(Clone, Debug, Default)]
pub struct FrameCollector {
    /// `(total, checksum)` of the PSLT being read, from its first frame.
    of: Option<(usize, [u8; 4])>,
    parts: BTreeMap<usize, Vec<u8>>,
}

impl FrameCollector {
    /// Nothing read yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read one frame. A frame of another PSLT (another count or checksum) or a frame that
    /// differs from an earlier copy with the same number is refused, and what was read stays.
    pub fn add(&mut self, text: &str) -> Result<Added> {
        let f = Frame::parse(text)?;
        if let Some(of) = self.of
            && of != (f.total, f.checksum)
        {
            return Err(bad(
                "it belongs to another PSLT (another frame count or checksum)",
            ));
        }
        if let Some(seen) = self.parts.get(&f.seq) {
            return if *seen == f.payload {
                Ok(Added::Duplicate)
            } else {
                Err(bad(format!(
                    "frame {} differs from an earlier copy of it",
                    f.seq
                )))
            };
        }
        let size: usize = self.parts.values().map(Vec::len).sum();
        if size.saturating_add(f.payload.len()) > MAX_TRANSPORT_BYTES {
            return Err(bad("more data than the transport carries"));
        }
        self.of = Some((f.total, f.checksum));
        self.parts.insert(f.seq, f.payload);
        Ok(Added::New)
    }

    /// Frames read, and how many there are (once one is read).
    pub fn progress(&self) -> (usize, Option<usize>) {
        (self.parts.len(), self.of.map(|(t, _)| t))
    }

    /// The numbers of the frames still missing.
    pub fn missing(&self) -> Vec<usize> {
        self.of.map_or_else(Vec::new, |(total, _)| {
            (1..=total)
                .filter(|s| !self.parts.contains_key(s))
                .collect()
        })
    }

    /// Every frame is read.
    pub fn is_complete(&self) -> bool {
        self.of.is_some_and(|(total, _)| self.parts.len() == total)
    }

    /// The PSLT bytes, once every frame is read and the checksum matches.
    pub fn finish(&self) -> Result<Vec<u8>> {
        let Some((_, sum)) = self.of else {
            return Err(bad("no frame read"));
        };
        let missing = self.missing();
        if let Some(first) = missing.first() {
            return Err(bad(format!(
                "{} of {} frames missing (frame {first} first)",
                missing.len(),
                self.of.map_or(0, |(t, _)| t)
            )));
        }
        let bytes: Vec<u8> = self.parts.values().flatten().copied().collect();
        if checksum(&bytes) != sum {
            return Err(bad(
                "the checksum does not match: the frames do not make up the PSLT they claim",
            ));
        }
        Ok(bytes)
    }
}

/// The bytes the frames carry: every frame of one PSLT, in any order, copies allowed.
pub fn decode_frames<'a>(frames: impl IntoIterator<Item = &'a str>) -> Result<Vec<u8>> {
    let mut c = FrameCollector::new();
    for f in frames {
        c.add(f)?;
    }
    c.finish()
}

/// The PSLT the frames carry.
pub fn pslt_from_frames<'a>(frames: impl IntoIterator<Item = &'a str>) -> Result<Pslt> {
    let bytes = decode_frames(frames)?;
    ltr_primitives::encode::decode::<Pslt>(&bytes).map_err(|e| WalletError::Pslt(e.to_string()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn base32_matches_rfc_4648() {
        // covers: [WAL-10]
        for (raw, enc) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32_encode(raw.as_bytes()), enc);
            assert_eq!(base32_decode(enc).unwrap(), raw.as_bytes());
        }
        for bad in ["M", "MZX", "MZXW6Y", "mzxq", "MZ=Q", "MZ1Q", "MZ"] {
            assert!(base32_decode(bad).is_err(), "{bad}");
        }
        // "MY" is "f"; "MZ" would be "f" with a stray bit set after it.
        assert!(base32_decode("MY").is_ok());
        assert!(base32_decode("MZ").is_err());
    }

    fn sample(n: usize) -> Vec<u8> {
        (0..n).map(|i| u8::try_from(i * 7 % 251).unwrap()).collect()
    }

    #[test]
    fn the_shared_vector() {
        // covers: [WAL-10]
        // The same vector is in apps/wallet-web/src/frames.test.ts.
        let frames = encode_frames(b"Lataris PSLT frames", 8).unwrap();
        assert_eq!(
            frames,
            [
                "LTRP/1/3/78C05E60/JRQXIYLSNFZSA",
                "LTRP/2/3/78C05E60/KBJUYVBAMZZGC",
                "LTRP/3/3/78C05E60/NVSXG",
            ]
        );
    }

    #[test]
    fn frames_in_any_order_with_copies() {
        // covers: [WAL-10]
        let data = sample(1_000);
        let frames = encode_frames(&data, 64).unwrap();
        assert_eq!(frames.len(), 16);
        assert!(frames.iter().all(|f| {
            f.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'/')
        }));
        // Reversed, interleaved, with every frame twice.
        let mut shuffled: Vec<&str> = frames.iter().rev().map(String::as_str).collect();
        shuffled.extend(frames.iter().step_by(3).map(String::as_str));
        shuffled.rotate_left(5);
        let mut c = FrameCollector::new();
        let mut dupes = 0;
        for f in &shuffled {
            if c.add(f).unwrap() == Added::Duplicate {
                dupes += 1;
            }
        }
        assert_eq!(dupes, frames.len().div_ceil(3));
        assert!(c.is_complete());
        assert_eq!(c.finish().unwrap(), data);
        assert_eq!(decode_frames(shuffled.iter().copied()).unwrap(), data);
    }

    #[test]
    fn missing_frames_are_named() {
        // covers: [WAL-10]
        let frames = encode_frames(&sample(500), 100).unwrap();
        let mut c = FrameCollector::new();
        for (i, f) in frames.iter().enumerate() {
            if i != 1 && i != 3 {
                c.add(f).unwrap();
            }
        }
        assert_eq!(c.progress(), (3, Some(5)));
        assert_eq!(c.missing(), vec![2, 4]);
        assert!(!c.is_complete());
        let e = c.finish().unwrap_err().to_string();
        assert!(e.contains("2 of 5 frames missing"), "{e}");
    }

    #[test]
    fn wrong_checksum_and_foreign_frames_are_refused() {
        // covers: [WAL-10]
        let a = encode_frames(&sample(300), 100).unwrap();
        let b = encode_frames(&sample(301), 100).unwrap();
        // A frame of another PSLT is refused; what was read stays.
        let mut c = FrameCollector::new();
        c.add(&a[0]).unwrap();
        assert!(c.add(&b[1]).is_err());
        assert_eq!(c.progress(), (1, Some(3)));
        // A frame whose data was changed, under the original checksum: read, then refused at the end.
        let mut tampered = a.clone();
        let other =
            encode_frames(&sample(300).iter().map(|x| x ^ 1).collect::<Vec<_>>(), 100).unwrap();
        let payload = other[1].rsplit('/').next().unwrap();
        let head: Vec<&str> = a[1].split('/').take(4).collect();
        tampered[1] = format!("{}/{payload}", head.join("/"));
        let e = decode_frames(tampered.iter().map(String::as_str))
            .unwrap_err()
            .to_string();
        assert!(e.contains("checksum does not match"), "{e}");
        // A frame that differs from an earlier copy with the same number.
        let mut c = FrameCollector::new();
        c.add(&a[1]).unwrap();
        assert!(c.add(&tampered[1]).is_err());
    }

    #[test]
    fn malformed_frames_are_refused() {
        // covers: [WAL-10]
        for f in [
            "",
            "LTRP/1/1/2A2C1A9A",
            "LTRQ/1/1/2A2C1A9A/MY",
            "LTRP/0/1/2A2C1A9A/MY",
            "LTRP/2/1/2A2C1A9A/MY",
            "LTRP/01/2/2A2C1A9A/MY",
            "LTRP/1/+1/2A2C1A9A/MY",
            "LTRP/1/4097/2A2C1A9A/MY",
            "LTRP/1/1/2a2c1a9a/MY",
            "LTRP/1/1/2A2C1A9/MY",
            "LTRP/1/1/2A2C1A9A/",
            "LTRP/1/1/2A2C1A9A/my",
            "LTRP/1/1/2A2C1A9A/MY/X",
        ] {
            assert!(Frame::parse(f).is_err(), "{f:?}");
        }
        assert_eq!(
            Frame::parse("  LTRP/1/1/2A2C1A9A/MY\n").unwrap().payload,
            b"f"
        );
        assert!(encode_frames(&[], 10).is_err());
        assert!(encode_frames(&[1], 0).is_err());
        assert!(encode_frames(&[1], MAX_FRAME_BYTES + 1).is_err());
        assert!(encode_frames(&sample(MAX_FRAMES + 1), 1).is_err());
        assert!(FrameCollector::new().finish().is_err());
    }
}
