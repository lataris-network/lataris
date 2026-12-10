//! Header hashing for the nonce search: `SHA256d` of the 120-byte header with the first
//! 64-byte block's compression done once per work unit (the midstate).
//!
//! The header is `version ‖ prev ‖ merkle ‖ witness_root ‖ time ‖ bits ‖ nonce` (SPEC §6), so
//! bytes 0..64 hold no field the search changes. Each nonce then costs three compressions:
//! the second header block, the constant padding block, and the second SHA-256.

use sha2::block_api::compress256;

/// Header length.
pub const HEADER_LEN: usize = 120;
const TIME_AT: usize = 100 - 64;
const NONCE_AT: usize = 112 - 64;

const IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// The third block of the first hash: only padding and the length (120 bytes = 960 bits).
const PADDING_BLOCK: [u8; 64] = {
    let mut b = [0u8; 64];
    let [.., hi, lo] = (HEADER_LEN as u64 * 8).to_be_bytes();
    b[62] = hi;
    b[63] = lo;
    b
};

/// Hashes one header template under many nonces and times.
#[derive(Clone)]
pub struct HeaderHasher {
    midstate: [u32; 8],
    /// Header bytes 64..120, then `0x80`, then zeros.
    tail: [u8; 64],
}

impl HeaderHasher {
    /// Prepare for `header` (its time and nonce can be changed afterwards).
    pub fn new(header: &[u8; HEADER_LEN]) -> Self {
        let mut midstate = IV;
        let mut first = [0u8; 64];
        first.copy_from_slice(&header[..64]);
        compress256(&mut midstate, &[first]);
        let mut tail = [0u8; 64];
        tail[..HEADER_LEN - 64].copy_from_slice(&header[64..]);
        tail[HEADER_LEN - 64] = 0x80;
        Self { midstate, tail }
    }

    /// The SHA-256 state after header bytes 0..64 (the midstate).
    pub fn midstate(&self) -> [u32; 8] {
        self.midstate
    }

    /// The second message block (header bytes 64..120, `0x80`, zeros) as 16 big-endian words.
    pub fn tail_words(&self) -> [u32; 16] {
        let mut w = [0u32; 16];
        for (word, chunk) in w.iter_mut().zip(self.tail.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*chunk);
        }
        w
    }

    /// Change the header time.
    pub fn set_time(&mut self, time: u64) {
        self.tail[TIME_AT..TIME_AT + 8].copy_from_slice(&time.to_le_bytes());
    }

    /// `SHA256d(header)` with `nonce`, as the 32 digest bytes (compare them big-endian with
    /// the target, as [BLK-1] does).
    pub fn hash(&mut self, nonce: u64) -> [u8; 32] {
        self.tail[NONCE_AT..NONCE_AT + 8].copy_from_slice(&nonce.to_le_bytes());
        let mut s = self.midstate;
        compress256(&mut s, &[self.tail, PADDING_BLOCK]);
        let mut second = [0u8; 64];
        for (chunk, word) in second.as_chunks_mut::<4>().0.iter_mut().zip(s) {
            *chunk = word.to_be_bytes();
        }
        second[32] = 0x80;
        second[62..].copy_from_slice(&256u16.to_be_bytes());
        let mut d = IV;
        compress256(&mut d, &[second]);
        let mut out = [0u8; 32];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(d) {
            *chunk = word.to_be_bytes();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_primitives::encode::Encode;
    use ltr_primitives::{BlockHash, BlockHeader};

    #[test]
    fn matches_the_canonical_block_hash() {
        let mut header = BlockHeader {
            version: 1,
            prev_hash: BlockHash(ltr_crypto::Hash256::from_bytes([3; 32])),
            merkle_root: ltr_crypto::Hash256::from_bytes([4; 32]),
            witness_root: ltr_crypto::Hash256::from_bytes([5; 32]),
            time: 1_796_428_800,
            bits: 0x1e00_ffff,
            nonce: 0,
        };
        let bytes: [u8; HEADER_LEN] = header.encode().try_into().unwrap_or([0; HEADER_LEN]);
        let mut h = HeaderHasher::new(&bytes);
        for (time, nonce) in [
            (1_796_428_800, 0u64),
            (1_796_428_801, 1),
            (7, u64::MAX),
            (u64::MAX, 0xDEAD_BEEF),
        ] {
            header.time = time;
            header.nonce = nonce;
            h.set_time(time);
            assert_eq!(
                &h.hash(nonce),
                header.hash().as_bytes(),
                "time {time} nonce {nonce}"
            );
        }
        // And for every network's genesis block.
        for net in [
            ltr_primitives::Network::Main,
            ltr_primitives::Network::Devnet,
            ltr_primitives::Network::Regtest,
        ] {
            let g = &ltr_consensus::params(net).genesis.header;
            let bytes: [u8; HEADER_LEN] = g.encode().try_into().unwrap_or([0; HEADER_LEN]);
            assert_eq!(
                &HeaderHasher::new(&bytes).hash(g.nonce),
                g.hash().as_bytes()
            );
        }
    }
}
