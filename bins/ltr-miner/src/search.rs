//! Nonce search backends: the CPU here, the GPU in `gpu.rs` (feature `gpu`).
//!
//! A backend hashes one 120-byte header ([HASH-3]) under a range of nonces and reports the
//! nonces whose `SHA256d` is at or below a target. Every hit is re-hashed on the CPU before it
//! is returned, so a faulty backend can waste time but never send a wrong share or block.

use crate::hasher::{HEADER_LEN, HeaderHasher};

/// Byte offset of the header's `time` ([HASH-3], SPEC §6).
pub const TIME_AT: usize = 100;
/// Byte offset of the header's `nonce`.
pub const NONCE_AT: usize = 112;
/// Most hits one call returns (and the GPU kernel's hit slots per dispatch). Large enough that
/// a pool share target far easier than the miner's speed still has every share sent: vardiff
/// then sees the real share rate.
pub const MAX_HITS: usize = 1024;

/// A nonce whose hash met the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The nonce.
    pub nonce: u64,
    /// `SHA256d(header)` with it, as the digest bytes (compare big-endian).
    pub hash: [u8; 32],
}

/// The result of one call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Hits, in no particular order, at most the caller's limit.
    pub hits: Vec<Hit>,
    /// Nonces tried.
    pub tried: u64,
}

/// A nonce search backend.
pub trait Search: Send {
    /// A label for logs ("cpu", or the GPU's name).
    fn name(&self) -> String;
    /// How many nonces one call should cover.
    fn batch(&self) -> u64;
    /// Hash `header` (its nonce field is ignored) with the nonces `start .. start + count`
    /// (cut short before `u64::MAX`, which is never tried) and return the ones whose hash is
    /// at or below `target` (32 bytes, big-endian). A backend may stop after `limit` hits (at
    /// most [`MAX_HITS`]); `tried` then ends at the last hit returned, so no hit in the nonces
    /// it counts as tried is ever left out.
    fn search(
        &mut self,
        header: &[u8; HEADER_LEN],
        start: u64,
        count: u64,
        target: &[u8; 32],
        limit: usize,
    ) -> Result<Outcome, String>;
}

/// Set `time` in a header's bytes.
pub fn set_time(header: &mut [u8; HEADER_LEN], time: u64) {
    if let Some(field) = header.get_mut(TIME_AT..TIME_AT + 8) {
        field.copy_from_slice(&time.to_le_bytes());
    }
}

/// Re-hash `nonce` on the CPU: `Some(hit)` if it really meets `target`.
pub fn verify(header: &[u8; HEADER_LEN], nonce: u64, target: &[u8; 32]) -> Option<Hit> {
    let hash = HeaderHasher::new(header).hash(nonce);
    (hash <= *target).then_some(Hit { nonce, hash })
}

/// The CPU backend: one thread, the midstate hasher of `hasher.rs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cpu;

impl Search for Cpu {
    fn name(&self) -> String {
        "cpu".into()
    }

    fn batch(&self) -> u64 {
        crate::miner::CHUNK
    }

    fn search(
        &mut self,
        header: &[u8; HEADER_LEN],
        start: u64,
        count: u64,
        target: &[u8; 32],
        limit: usize,
    ) -> Result<Outcome, String> {
        let mut h = HeaderHasher::new(header);
        let end = start.saturating_add(count);
        let mut out = Outcome::default();
        for nonce in start..end {
            out.tried += 1;
            let hash = h.hash(nonce);
            if hash <= *target {
                out.hits.push(Hit { nonce, hash });
                if out.hits.len() >= limit.clamp(1, MAX_HITS) {
                    break;
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cpu_backend_finds_exactly_the_nonces_at_or_below_the_target() {
        let mut header = [7u8; HEADER_LEN];
        set_time(&mut header, 1_800_000_000);
        // Half of all hashes start with a bit 0.
        let mut target = [0xFF; 32];
        target[0] = 0x7F;
        let out = Cpu
            .search(&header, 1000, 64, &target, MAX_HITS)
            .unwrap_or_default();
        assert!(!out.hits.is_empty() && out.hits.len() <= MAX_HITS);
        for hit in &out.hits {
            assert_eq!(verify(&header, hit.nonce, &target), Some(*hit));
        }
        // The first hit is the lowest nonce that meets the target.
        let first = (1000u64..1064).find(|&n| verify(&header, n, &target).is_some());
        assert_eq!(out.hits.first().map(|h| h.nonce), first);
        let one = Cpu
            .search(&header, 1000, 64, &target, 1)
            .unwrap_or_default();
        assert_eq!(one.hits.len(), 1);
        assert_eq!(Some(one.tried), first.map(|f| f - 999));
        // Exactly at the target counts; one below does not.
        let hit = out.hits.first().copied().unwrap_or(Hit {
            nonce: 0,
            hash: [0; 32],
        });
        assert!(verify(&header, hit.nonce, &hit.hash).is_some());
        let mut below = hit.hash;
        if let Some(last) = below.iter_mut().rev().find(|b| **b > 0) {
            *last -= 1;
            assert!(verify(&header, hit.nonce, &below).is_none());
        }
        // The range is cut at u64::MAX.
        let end = Cpu
            .search(&header, u64::MAX - 1, 10, &[0; 32], 1)
            .unwrap_or_default();
        assert_eq!(end.tried, 1);
    }
}
