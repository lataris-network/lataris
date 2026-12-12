//! The nonce search: one worker's RandomX virtual machine hashing one 120-byte header ([POW-3]) under a range of
//! nonces, with the pipelined calls (each hash starts the next input's scratchpad), reporting the nonces whose hash
//! is at or below a target.

use std::sync::Arc;

use crate::hasher::{HEADER_LEN, Prepared, Vm};

/// Byte offset of the header's `time` ([HASH-3], SPEC §6).
pub const TIME_AT: usize = 100;
/// Byte offset of the header's `nonce`.
pub const NONCE_AT: usize = 112;
/// Most hits one call returns. Large enough that a pool share target far easier than the miner's speed still has
/// every share sent: vardiff then sees the real share rate.
pub const MAX_HITS: usize = 1024;

/// A nonce whose hash met the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The nonce.
    pub nonce: u64,
    /// The RandomX-LTR hash with it, as 32 bytes (compare big-endian, [CONV-3]).
    pub hash: [u8; 32],
}

/// The result of one call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Hits, lowest nonce first, at most the caller's limit.
    pub hits: Vec<Hit>,
    /// Nonces tried.
    pub tried: u64,
}

/// Set `time` in a header's bytes.
pub fn set_time(header: &mut [u8; HEADER_LEN], time: u64) {
    if let Some(field) = header.get_mut(TIME_AT..TIME_AT + 8) {
        field.copy_from_slice(&time.to_le_bytes());
    }
}

/// Set `nonce` in a header's bytes.
pub fn set_nonce(header: &mut [u8; HEADER_LEN], nonce: u64) {
    if let Some(field) = header.get_mut(NONCE_AT..NONCE_AT + 8) {
        field.copy_from_slice(&nonce.to_le_bytes());
    }
}

/// One worker's search: its machine, on one key's preparation.
pub struct RxSearch {
    prepared: Arc<Prepared>,
    vm: Vm,
}

impl RxSearch {
    /// A machine on `prepared`.
    pub fn new(prepared: Arc<Prepared>, large_pages: bool) -> Result<Self, String> {
        let vm = prepared.vm(large_pages)?;
        Ok(Self { prepared, vm })
    }

    /// The preparation it uses.
    pub fn prepared(&self) -> &Arc<Prepared> {
        &self.prepared
    }

    /// How many nonces one call should cover: about a tenth of a second.
    pub fn batch(&self) -> u64 {
        if self.prepared.is_fast() { 64 } else { 8 }
    }

    /// Hash `header` (its nonce field is ignored) with the nonces `start .. start + count` (cut short before
    /// `u64::MAX`, which is never tried) and return those whose hash is at or below `target` (32 bytes, big-endian).
    /// Stops after `limit` hits (at most [`MAX_HITS`]); `tried` then ends at the last hit, so no hit among the nonces
    /// counted as tried is left out.
    pub fn search(
        &mut self,
        header: &[u8; HEADER_LEN],
        start: u64,
        count: u64,
        target: &[u8; 32],
        limit: usize,
    ) -> Result<Outcome, String> {
        let end = start.saturating_add(count);
        let mut out = Outcome::default();
        if start >= end {
            return Ok(out);
        }
        let limit = limit.clamp(1, MAX_HITS);
        let mut bytes = *header;
        set_nonce(&mut bytes, start);
        self.vm.hash_first(&bytes)?;
        for nonce in start..end {
            let hash = if nonce + 1 < end {
                set_nonce(&mut bytes, nonce + 1);
                self.vm.hash_next(&bytes)?
            } else {
                self.vm.hash_last()?
            };
            out.tried += 1;
            if hash <= *target {
                out.hits.push(Hit { nonce, hash });
                if out.hits.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }
}

/// Hash `header` with `nonce` once on `vm` (for checks).
pub fn hash_with(vm: &mut Vm, header: &[u8; HEADER_LEN], nonce: u64) -> Result<[u8; 32], String> {
    let mut bytes = *header;
    set_nonce(&mut bytes, nonce);
    vm.hash(&bytes)
}

#[cfg(test)]
mod tests {
    use ltr_crypto::Hash256;
    use ltr_primitives::BlockHash;

    use super::*;
    use crate::hasher::Mode;

    #[test]
    fn the_search_finds_exactly_the_nonces_at_or_below_the_target() {
        let seed = BlockHash(Hash256::from_bytes([5; 32]));
        let prepared = Arc::new(
            Prepared::build(seed, Mode::Light, 1, false).unwrap_or_else(|e| panic!("{e}")),
        );
        let mut s = RxSearch::new(Arc::clone(&prepared), false).unwrap_or_else(|e| panic!("{e}"));
        let mut header = [7u8; HEADER_LEN];
        set_time(&mut header, 1_800_000_000);
        // Half of all hashes start with a bit 0.
        let mut target = [0xFF; 32];
        target[0] = 0x7F;
        let out = s
            .search(&header, 1000, 24, &target, MAX_HITS)
            .unwrap_or_default();
        assert_eq!(out.tried, 24);
        let mut vm = prepared.vm(false).unwrap_or_else(|e| panic!("{e}"));
        let expect: Vec<Hit> = (1000u64..1024)
            .map(|n| Hit {
                nonce: n,
                hash: hash_with(&mut vm, &header, n).unwrap_or([0xFF; 32]),
            })
            .filter(|h| h.hash <= target)
            .collect();
        assert_eq!(
            out.hits, expect,
            "the pipelined search equals one hash at a time"
        );
        assert_ne!(expect.len(), 0, "the search finds hits at this target");
        // With a limit of one: the first hit, and `tried` ends there.
        let one = s.search(&header, 1000, 24, &target, 1).unwrap_or_default();
        assert_eq!(one.hits.first(), expect.first());
        assert_eq!(Some(one.tried), expect.first().map(|h| h.nonce - 999));
        // The hash is RandomX-LTR under the key, the same as the engine nodes use.
        let first = expect.first().copied().unwrap_or(Hit {
            nonce: 0,
            hash: [0; 32],
        });
        let mut bytes = header;
        set_nonce(&mut bytes, first.nonce);
        assert_eq!(
            ltr_randomx::hash_once(seed.0.as_bytes(), &bytes, true).unwrap_or([0; 32]),
            first.hash
        );
        // The range is cut at u64::MAX.
        let end = s
            .search(&header, u64::MAX - 1, 10, &[0; 32], 1)
            .unwrap_or_default();
        assert_eq!(end.tried, 1);
    }
}
