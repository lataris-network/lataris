//! The share chain's parameters (§17) and its chain id (§5.1).

use ltr_consensus::pow::{U256, compact_from_target, target_from_compact};
use ltr_crypto::Hash256;
use ltr_primitives::BlockHash;
use ltr_primitives::encode::write_compact_size;

use crate::hash;

/// The easiest share target, main's `pow_limit` (§5.3): `2^240 − 2^224`, 65,537 hashes of work.
pub const FLOOR_BITS: u32 = 0x1F00_FFFF;
/// Most transactions in the block a share describes, the coinbase included (§5.1).
pub const MAX_TXS: usize = 4_096;
/// Longest merkle branch: `ceil(log2 4,096)` (§5.1).
pub const MAX_BRANCH: usize = 12;
/// The largest share, with four uncles, a witness item of 100 bytes and branches of 12 (§5.1). A longer message is refused
/// before it is decoded.
pub const MAX_SHARE_MESSAGE: usize = 1_215;
/// Most uncles a share names (§5.1).
pub const MAX_UNCLES: usize = 4;
/// The coinbase witness item's shortest length: tag, version and commitment (§5.2).
pub const MIN_WITNESS_ITEM: usize = 37;
/// The coinbase witness item's longest length ([TX-6]).
pub const MAX_WITNESS_ITEM: usize = 100;
/// The payout lock versions (§5.1): P2PQH, P2PQMS and policy trees, each with a 32-byte program.
pub const LOCK_VERSIONS: [u8; 3] = [0x01, 0x02, 0x05];
/// The rate below which `genesis_bits` is the floor (§5.3), in hashes a second.
pub const FLOOR_RATE: u64 = 6_554;

/// One share chain's parameters, in the order of their encoding (§17).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainParams {
    /// Encoding version: 1.
    pub version: u8,
    /// ASERT's target spacing `T`, seconds.
    pub spacing: u32,
    /// ASERT's half-life `L`, seconds.
    pub half_life: u32,
    /// The floor, the easiest share target, compact.
    pub floor_bits: u32,
    /// The share at height 1's target, compact (§5.3).
    pub genesis_bits: u32,
    /// The window, in main-line shares (§6.1).
    pub window: u32,
    /// Most uncles a share names.
    pub max_uncles: u8,
    /// How many heights below a share its uncles may be.
    pub uncle_depth: u8,
    /// An uncle's penalty is `floor(w / penalty_divisor)` of its weight `w`.
    pub penalty_divisor: u8,
    /// `K`; `K_eff` is `K`, `K / 2` or `K / 4` (§6.2).
    pub k: u16,
    /// A pot below this many units goes to the finder (§6.2, step 5).
    pub pot_floor: u64,
    /// How far a share's time may be ahead of the node's clock, seconds (§5.6).
    pub future_limit: u32,
    /// How far a share's main parent may fall behind its parent's, in blocks (§5.7, rule 3).
    pub main_parent_depth: u8,
    /// The payout lock versions, ascending.
    pub lock_versions: Vec<u8>,
}

/// Parameters that cannot make a share chain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParamsError {
    /// A compact target that is not a target, or a genesis target easier than the floor.
    #[error("bad target: {0}")]
    Target(&'static str),
    /// A value outside what the design allows.
    #[error("bad parameter: {0}")]
    Value(&'static str),
}

impl ChainParams {
    /// The proposed values of §17 with the given `genesis_bits`.
    pub fn with_genesis_bits(genesis_bits: u32) -> Self {
        Self {
            version: 1,
            spacing: 10,
            half_life: 1_800,
            floor_bits: FLOOR_BITS,
            genesis_bits,
            window: 4_320,
            max_uncles: 4,
            uncle_depth: 3,
            penalty_divisor: 5,
            k: 64,
            pot_floor: 50_000,
            future_limit: 60,
            main_parent_depth: 10,
            lock_versions: LOCK_VERSIONS.to_vec(),
        }
    }

    /// The main share chain's parameters for the hash rate `r0` expected at its start (§5.3; `R0` is set when the
    /// owner approves the main genesis, so this takes it as an argument).
    pub fn main(r0: u64) -> Self {
        Self::with_genesis_bits(genesis_bits_for_rate(r0))
    }

    /// The testnet share chain's parameters: it starts at the floor.
    pub fn testnet() -> Self {
        Self::with_genesis_bits(FLOOR_BITS)
    }

    /// Checks what the rest of the library relies on: valid targets, the genesis target no easier than the floor,
    /// non-zero spacing, half-life, window and divisor, and `K` a multiple of 4 from 4 to 256.
    pub fn validate(&self) -> Result<(), ParamsError> {
        let floor =
            target_from_compact(self.floor_bits).map_err(|_| ParamsError::Target("floor"))?;
        let genesis =
            target_from_compact(self.genesis_bits).map_err(|_| ParamsError::Target("genesis"))?;
        if genesis > floor {
            return Err(ParamsError::Target(
                "the genesis target is easier than the floor",
            ));
        }
        if self.version != 1 {
            return Err(ParamsError::Value("version"));
        }
        if self.spacing == 0 || self.half_life == 0 || self.window == 0 || self.penalty_divisor == 0
        {
            return Err(ParamsError::Value(
                "spacing, half-life, window and divisor are at least 1",
            ));
        }
        if usize::from(self.max_uncles) > MAX_UNCLES || self.uncle_depth == 0 {
            return Err(ParamsError::Value("uncles"));
        }
        if self.k < 4 || self.k > 256 || !self.k.is_multiple_of(4) {
            return Err(ParamsError::Value("K"));
        }
        if self.lock_versions.as_slice() != LOCK_VERSIONS {
            return Err(ParamsError::Value("lock versions"));
        }
        Ok(())
    }

    /// The 43-byte parameter encoding (§17): every field in order, little-endian, the lock versions as a
    /// `Vec<u8>`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(43);
        out.push(self.version);
        out.extend_from_slice(&self.spacing.to_le_bytes());
        out.extend_from_slice(&self.half_life.to_le_bytes());
        out.extend_from_slice(&self.floor_bits.to_le_bytes());
        out.extend_from_slice(&self.genesis_bits.to_le_bytes());
        out.extend_from_slice(&self.window.to_le_bytes());
        out.push(self.max_uncles);
        out.push(self.uncle_depth);
        out.push(self.penalty_divisor);
        out.extend_from_slice(&self.k.to_le_bytes());
        out.extend_from_slice(&self.pot_floor.to_le_bytes());
        out.extend_from_slice(&self.future_limit.to_le_bytes());
        out.push(self.main_parent_depth);
        write_compact_size(&mut out, self.lock_versions.len() as u64);
        out.extend_from_slice(&self.lock_versions);
        out
    }

    /// The chain id: `TaggedHash("LTR/p2pchain", network genesis block id ‖ parameter encoding)` (§5.1).
    pub fn chain_id(&self, network_genesis: &BlockHash) -> Hash256 {
        hash::tagged(hash::CHAIN, &[network_genesis.0.as_bytes(), &self.encode()])
    }

    /// The floor as a target.
    pub fn floor_target(&self) -> Result<U256, ParamsError> {
        target_from_compact(self.floor_bits).map_err(|_| ParamsError::Target("floor"))
    }
}

/// `genesis_bits` for an expected starting hash rate `r0` (§5.3): `compact(floor(2^256 / (10 × r0)) − 1)`, or the
/// floor when `r0` is below 6,554 H/s (where that target would be easier than the floor).
pub fn genesis_bits_for_rate(r0: u64) -> u32 {
    if r0 < FLOOR_RATE {
        return FLOOR_BITS;
    }
    let Ok(floor) = target_from_compact(FLOOR_BITS) else {
        return FLOOR_BITS;
    };
    // floor(2^256 / d) − 1 = floor((2^256 − 1) / d) − 1 unless d divides 2^256, which 10 × r0 never does (5 | d).
    let d = U256::from(r0) * U256::from(10u8);
    let t = (U256::MAX / d) - U256::from(1u8);
    if t > floor {
        FLOOR_BITS
    } else {
        compact_from_target(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_encoding_is_43_bytes_and_the_proposed_values_are_valid() {
        let p = ChainParams::testnet();
        assert_eq!(p.encode().len(), 43);
        assert_eq!(p.validate(), Ok(()));
        assert_eq!(ChainParams::main(1_000_000).validate(), Ok(()));
        let mut bad = ChainParams::testnet();
        bad.genesis_bits = 0x2000_FFFF;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn genesis_bits_is_the_floor_below_6554_hashes_a_second() {
        assert_eq!(genesis_bits_for_rate(0), FLOOR_BITS);
        assert_eq!(genesis_bits_for_rate(6_553), FLOOR_BITS);
        assert_ne!(genesis_bits_for_rate(6_554), FLOOR_BITS);
    }
}
