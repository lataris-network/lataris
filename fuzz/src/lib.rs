//! Shared oracles for the fuzz targets.
#![forbid(unsafe_code)]

use ltr_primitives::encode::{Decode, Encode, decode};

/// The canonical-encoding rule (SPEC [SER-6]): whatever decodes must encode back to exactly the
/// same bytes. A failure means two byte strings decode to one value (malleability).
pub fn round_trip<T: Decode + Encode + std::fmt::Debug>(data: &[u8]) -> Option<T> {
    let value: T = decode(data).ok()?;
    assert_eq!(
        value.encode(),
        data,
        "non-canonical encoding accepted: {value:?}"
    );
    Some(value)
}

/// Split the first byte off as a selector.
pub fn select(data: &[u8]) -> Option<(u8, &[u8])> {
    data.split_first().map(|(s, rest)| (*s, rest))
}

/// A cursor over fuzz input for stateful targets: each read takes the next bytes, and reads past
/// the end give zero (so every input is a complete program of operations).
pub struct Bytes<'a> {
    data: &'a [u8],
}

impl<'a> Bytes<'a> {
    /// Over `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    /// True when every byte was read.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The next byte.
    pub fn u8(&mut self) -> u8 {
        match self.data.split_first() {
            Some((b, rest)) => {
                self.data = rest;
                *b
            }
            None => 0,
        }
    }

    /// The next two bytes, little-endian.
    pub fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    /// The next four bytes, little-endian.
    pub fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    /// The next eight bytes, little-endian.
    pub fn u64(&mut self) -> u64 {
        u64::from(self.u32()) | (u64::from(self.u32()) << 32)
    }

    /// An index below `n` (0 when `n` is 0).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            usize::from(self.u16()) % n
        }
    }

    /// Everything not read yet (taken: the cursor is empty afterwards).
    pub fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.data)
    }
}
