//! Canonical binary encoding (SPEC §2).
//!
//! Decoding is strict: non-minimal `CompactSize` values, lengths over their cap and trailing bytes are
//! all errors, and caps are checked before anything is allocated ([SER-2], [SER-4], [SER-5]).

use ltr_crypto::Hash256;

/// Errors from decoding consensus objects.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The input ended early.
    #[error("unexpected end of input: needed {needed} more bytes, {remaining} left")]
    UnexpectedEnd {
        /// Bytes required by the field being read.
        needed: usize,
        /// Bytes that were left.
        remaining: usize,
    },
    /// A `CompactSize` used more bytes than necessary ([SER-2]).
    #[error("non-minimal CompactSize encoding")]
    NonMinimalCompactSize,
    /// A length or count exceeded its cap ([SER-4]).
    #[error("{what} of {len} exceeds the cap of {cap}")]
    OverCap {
        /// What was being read.
        what: &'static str,
        /// Value found.
        len: u64,
        /// Maximum allowed.
        cap: u64,
    },
    /// Bytes remained after the object ([SER-5]).
    #[error("{0} trailing bytes after the object")]
    TrailingBytes(usize),
    /// A field held a value its type does not allow.
    #[error("invalid value: {0}")]
    Invalid(&'static str),
}

/// Types with a canonical encoding.
pub trait Encode {
    /// Append the encoding to `out`.
    fn encode_to(&self, out: &mut Vec<u8>);

    /// The encoding as a new vector.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_to(&mut out);
        out
    }
}

/// Types that decode from their canonical encoding.
pub trait Decode: Sized {
    /// Read one value, advancing the reader.
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// Decode exactly one `T` from `bytes`; trailing bytes are an error ([SER-5]).
pub fn decode<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut r = Reader::new(bytes);
    let value = T::decode_from(&mut r)?;
    r.finish()?;
    Ok(value)
}

/// A cursor over input bytes.
#[derive(Debug)]
pub struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    /// Start reading `buf`.
    pub const fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    /// Bytes not yet consumed.
    pub const fn remaining(&self) -> usize {
        self.buf.len()
    }

    /// Error unless every byte has been consumed.
    pub const fn finish(&self) -> Result<(), DecodeError> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes(self.buf.len()))
        }
    }

    /// Take the next `n` bytes.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if n > self.buf.len() {
            return Err(DecodeError::UnexpectedEnd {
                needed: n,
                remaining: self.buf.len(),
            });
        }
        let (head, tail) = self.buf.split_at(n);
        self.buf = tail;
        Ok(head)
    }

    /// Take a fixed-size array.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let bytes = self.take(N)?;
        <[u8; N]>::try_from(bytes).map_err(|_| DecodeError::Invalid("array length"))
    }

    /// Read a `u8`.
    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.array::<1>()?[0])
    }

    /// Read a little-endian `u16`.
    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    /// Read a little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// Read a little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    /// Read a 32-byte hash.
    pub fn hash(&mut self) -> Result<Hash256, DecodeError> {
        Ok(Hash256::from_bytes(self.array()?))
    }

    /// Read a minimal `CompactSize` ([SER-1], [SER-2]).
    pub fn compact_size(&mut self) -> Result<u64, DecodeError> {
        let (value, min) = match self.u8()? {
            0xFD => (u64::from(self.u16()?), 0xFD),
            0xFE => (u64::from(self.u32()?), 0x1_0000),
            0xFF => (self.u64()?, 0x1_0000_0000),
            small => return Ok(u64::from(small)),
        };
        if value < min {
            Err(DecodeError::NonMinimalCompactSize)
        } else {
            Ok(value)
        }
    }

    /// Read a `CompactSize` length or count that must not exceed `cap`.
    pub fn length(&mut self, what: &'static str, cap: usize) -> Result<usize, DecodeError> {
        let len = self.compact_size()?;
        let cap64 = u64::try_from(cap).unwrap_or(u64::MAX);
        if len > cap64 {
            return Err(DecodeError::OverCap {
                what,
                len,
                cap: cap64,
            });
        }
        usize::try_from(len).map_err(|_| DecodeError::OverCap {
            what,
            len,
            cap: cap64,
        })
    }

    /// Read `Bytes` ([SER-3]) of at most `cap` bytes.
    pub fn var_bytes(&mut self, what: &'static str, cap: usize) -> Result<Vec<u8>, DecodeError> {
        let len = self.length(what, cap)?;
        Ok(self.take(len)?.to_vec())
    }

    /// Read `Vec<T>` ([SER-3]) of at most `cap` elements. `min_size` is the smallest encoding of a
    /// `T`; it bounds the pre-allocation by the input actually left, so a forged count can't
    /// make the decoder allocate more than the input justifies.
    pub fn vec<T: Decode>(
        &mut self,
        what: &'static str,
        cap: usize,
        min_size: usize,
    ) -> Result<Vec<T>, DecodeError> {
        let count = self.length(what, cap)?;
        let plausible = self.remaining() / min_size.max(1);
        let mut out = Vec::with_capacity(count.min(plausible));
        for _ in 0..count {
            out.push(T::decode_from(self)?);
        }
        Ok(out)
    }
}

/// Append a `CompactSize` ([SER-1]).
pub fn write_compact_size(out: &mut Vec<u8>, n: u64) {
    match n {
        0..=0xFC => out.push(u8::try_from(n).unwrap_or_else(|_| unreachable!())),
        0xFD..=0xFFFF => {
            out.push(0xFD);
            out.extend_from_slice(
                &u16::try_from(n)
                    .unwrap_or_else(|_| unreachable!())
                    .to_le_bytes(),
            );
        }
        0x1_0000..=0xFFFF_FFFF => {
            out.push(0xFE);
            out.extend_from_slice(
                &u32::try_from(n)
                    .unwrap_or_else(|_| unreachable!())
                    .to_le_bytes(),
            );
        }
        _ => {
            out.push(0xFF);
            out.extend_from_slice(&n.to_le_bytes());
        }
    }
}

/// Length of the `CompactSize` encoding of `n`.
pub const fn compact_size_len(n: u64) -> usize {
    match n {
        0..=0xFC => 1,
        0xFD..=0xFFFF => 3,
        0x1_0000..=0xFFFF_FFFF => 5,
        _ => 9,
    }
}

/// Append `Bytes` ([SER-3]).
pub fn write_var_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    write_compact_size(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// Append `Vec<T>` ([SER-3]).
pub fn write_vec<T: Encode>(out: &mut Vec<u8>, items: &[T]) {
    write_compact_size(out, items.len() as u64);
    for item in items {
        item.encode_to(out);
    }
}

impl Encode for Hash256 {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.as_bytes());
    }
}

impl Decode for Hash256 {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.hash()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn cs(bytes: &[u8]) -> Result<u64, DecodeError> {
        let mut r = Reader::new(bytes);
        let v = r.compact_size()?;
        r.finish()?;
        Ok(v)
    }

    #[test]
    fn compact_size_boundaries() {
        // covers: [SER-1] [CONV-1]
        for (n, len) in [
            (0u64, 1),
            (0xFC, 1),
            (0xFD, 3),
            (0xFFFF, 3),
            (0x1_0000, 5),
            (0xFFFF_FFFF, 5),
            (0x1_0000_0000, 9),
            (u64::MAX, 9),
        ] {
            let mut out = Vec::new();
            write_compact_size(&mut out, n);
            assert_eq!(out.len(), len, "{n:#x}");
            assert_eq!(compact_size_len(n), len);
            assert_eq!(cs(&out), Ok(n));
        }
    }

    #[test]
    fn non_minimal_compact_size_rejected() {
        // covers: [SER-2]
        // [SER-2] invalid vectors.
        assert_eq!(
            cs(&[0xFD, 0xFC, 0x00]),
            Err(DecodeError::NonMinimalCompactSize)
        );
        assert_eq!(
            cs(&[0xFE, 0xFF, 0xFF, 0x00, 0x00]),
            Err(DecodeError::NonMinimalCompactSize)
        );
        assert_eq!(
            cs(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]),
            Err(DecodeError::NonMinimalCompactSize)
        );
        // [SER-2] valid: smallest value of each width.
        assert_eq!(cs(&[0xFD, 0xFD, 0x00]), Ok(0xFD));
    }

    #[test]
    fn caps_checked_before_reading() {
        // covers: [SER-3] [SER-4]
        // A forged count of 2^32 with no data: rejected by the cap, no allocation attempted.
        let mut r = Reader::new(&[0xFE, 0, 0, 0, 1]);
        assert!(matches!(
            r.var_bytes("x", 1000),
            Err(DecodeError::OverCap { .. })
        ));
        // Within cap but the data is missing.
        let mut r = Reader::new(&[0x05, 1, 2]);
        assert!(matches!(
            r.var_bytes("x", 10),
            Err(DecodeError::UnexpectedEnd { .. })
        ));
    }

    #[test]
    fn trailing_bytes_rejected() {
        // covers: [SER-5]
        assert_eq!(
            decode::<Hash256>(&[0u8; 33]),
            Err(DecodeError::TrailingBytes(1))
        );
        assert!(decode::<Hash256>(&[0u8; 32]).is_ok());
    }

    proptest! {
        #[test]
        fn compact_size_round_trip(n in any::<u64>()) {
            let mut out = Vec::new();
            write_compact_size(&mut out, n);
            prop_assert_eq!(cs(&out), Ok(n));
        }

        #[test]
        fn reader_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let mut r = Reader::new(&bytes);
            let _ = r.var_bytes("x", 16);
            let _ = r.compact_size();
            let _ = r.u64();
        }
    }
}
