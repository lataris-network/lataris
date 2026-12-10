//! Compact block filters ([P2P-20]): a Golomb-coded set of the output locks a block creates and
//! spends, its hash and its header.

use ltr_crypto::{Hash256, Tag, siphash24, tagged_hash};

use crate::encode::{Reader, write_compact_size};
use crate::{Block, BlockHash, OutputLock};

/// Golomb-Rice parameter.
pub const P: u8 = 19;
/// The false-positive rate is about 1 / `M`.
pub const M: u64 = 784_931;
/// The only filter type: the basic filter.
pub const BASIC: u8 = 0;

/// The elements of a block's basic filter: the encoding of every output lock except data carriers,
/// and of every spent output's lock (`spent`, in any order), each distinct encoding once, sorted.
pub fn elements(block: &Block, spent: &[OutputLock]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = block
        .txs
        .iter()
        .flat_map(|t| t.outputs.iter().map(|o| &o.lock))
        .filter(|l| l.version != 0)
        .chain(spent)
        .map(crate::encode::Encode::encode)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Where element `e` lands in `[0, n·M)`.
fn map(key: &[u8; 16], e: &[u8], f: u64) -> u64 {
    let h = u128::from(siphash24(key, e));
    u64::try_from((h * u128::from(f)) >> 64).unwrap_or(u64::MAX)
}

fn key_of(block: &BlockHash) -> [u8; 16] {
    let mut k = [0u8; 16];
    for (d, s) in k.iter_mut().zip(block.0.as_bytes()) {
        *d = *s;
    }
    k
}

/// Bits, most significant first.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    used: u8,
}

impl BitWriter {
    fn bit(&mut self, b: bool) {
        if self.used == 0 {
            self.bytes.push(0);
        }
        if b && let Some(last) = self.bytes.last_mut() {
            *last |= 0x80 >> self.used;
        }
        self.used = (self.used + 1) % 8;
    }

    fn bits(&mut self, v: u64, n: u8) {
        for i in (0..n).rev() {
            self.bit((v >> i) & 1 == 1);
        }
    }
}

/// The filter of `block_hash` over `elements` (distinct, as [`elements`] returns them).
pub fn build(block_hash: &BlockHash, elements: &[Vec<u8>]) -> Vec<u8> {
    let n = elements.len() as u64;
    let key = key_of(block_hash);
    let f = n.saturating_mul(M);
    let mut values: Vec<u64> = elements.iter().map(|e| map(&key, e, f)).collect();
    values.sort_unstable();
    let mut out = Vec::new();
    write_compact_size(&mut out, n);
    let mut w = BitWriter::default();
    let mut last = 0;
    for v in values {
        let d = v - last;
        last = v;
        for _ in 0..(d >> P) {
            w.bit(true);
        }
        w.bit(false);
        w.bits(d, P);
    }
    out.extend(w.bytes);
    out
}

/// Whether the filter of `block_hash` may hold any of `wanted`: no false negatives, false
/// positives about once in `M` per element. `None` if the filter is malformed.
pub fn matches_any(filter: &[u8], block_hash: &BlockHash, wanted: &[Vec<u8>]) -> Option<bool> {
    let mut reader = Reader::new(filter);
    let count = reader.compact_size().ok()?;
    let body = reader.take(reader.remaining()).ok()?;
    if count == 0 || wanted.is_empty() {
        return Some(false);
    }
    let key = key_of(block_hash);
    let range = count.checked_mul(M)?;
    let mut targets: Vec<u64> = wanted.iter().map(|e| map(&key, e, range)).collect();
    targets.sort_unstable();
    let mut pos = 0usize;
    let next_bit = |pos: &mut usize| -> Option<bool> {
        let byte = body.get(*pos / 8)?;
        let set = byte & (0x80 >> (*pos % 8)) != 0;
        *pos += 1;
        Some(set)
    };
    let mut value = 0u64;
    let mut pending = targets.iter().peekable();
    for _ in 0..count {
        let mut quotient = 0u64;
        while next_bit(&mut pos)? {
            quotient += 1;
        }
        let mut remainder = 0u64;
        for _ in 0..P {
            remainder = (remainder << 1) | u64::from(next_bit(&mut pos)?);
        }
        value = value.checked_add((quotient << P) | remainder)?;
        while pending.next_if(|&&target| target < value).is_some() {}
        match pending.peek() {
            Some(&&target) if target == value => return Some(true),
            None => return Some(false),
            _ => {}
        }
    }
    Some(false)
}

/// `TaggedHash("LTR/cfilter", filter)`.
pub fn filter_hash(filter: &[u8]) -> Hash256 {
    tagged_hash(Tag::CFilter, filter)
}

/// `TaggedHash("LTR/cfheader", filter_hash ‖ previous header)`; genesis's previous is zero.
pub fn filter_header(filter_hash: &Hash256, previous: &Hash256) -> Hash256 {
    let mut msg = [0u8; 64];
    for (d, s) in msg
        .iter_mut()
        .zip(filter_hash.as_bytes().iter().chain(previous.as_bytes()))
    {
        *d = *s;
    }
    tagged_hash(Tag::CFHeader, &msg)
}
