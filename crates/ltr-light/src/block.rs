//! Checking a fetched block against the header the client holds for its height, and counting
//! confirmations.

use ltr_consensus::validation::check_block;
use ltr_consensus::{ConsensusError, Params};
use ltr_primitives::{Block, BlockHeader};

/// Why a fetched block was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlockError {
    /// It is not the block of the header asked for.
    #[error("a block other than the one asked for")]
    OtherBlock,
    /// Its transactions are not those its header commits to, or break a context-free rule
    /// ([BLK-1]–[BLK-5], [HASH-4]).
    #[error("invalid block: {0}")]
    Invalid(ConsensusError),
    /// Its coinbase does not name its height ([TX-7]).
    #[error("[TX-7] coinbase lock time {found}, expected the height {expected}")]
    CoinbaseHeight {
        /// The height.
        expected: u64,
        /// The coinbase's lock time.
        found: u64,
    },
}

/// Check that `block` is the block of `header` at `height`: same header, merkle and witness roots
/// that commit to its transactions, and the context-free rules a full node applies first.
pub fn verify_block(
    block: &Block,
    header: &BlockHeader,
    height: u32,
    params: &Params,
) -> Result<(), BlockError> {
    if block.header != *header {
        return Err(BlockError::OtherBlock);
    }
    check_block(block, params).map_err(BlockError::Invalid)?;
    let expected = u64::from(height);
    match block.txs.first() {
        Some(cb) if cb.lock_time != expected => Err(BlockError::CoinbaseHeight {
            expected,
            found: cb.lock_time,
        }),
        _ => Ok(()),
    }
}

/// Where a wallet transaction stands, by its confirmations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaymentState {
    /// In the chain with this many confirmations, fewer than the confirmed depth. A light client
    /// sees a payment from its first confirmation on.
    Confirming(u32),
    /// At or past the confirmed depth.
    Confirmed(u32),
}

impl PaymentState {
    /// The state of a transaction in the block at `tx_height` when the tip is at `tip`, counting
    /// it confirmed from `confirmed_at` confirmations.
    pub fn of(tx_height: u32, tip: u32, confirmed_at: u32) -> Self {
        let n = tip
            .checked_sub(tx_height)
            .map_or(0, |d| d.saturating_add(1));
        if n >= confirmed_at.max(1) {
            Self::Confirmed(n)
        } else {
            Self::Confirming(n)
        }
    }

    /// Its confirmations.
    pub const fn confirmations(self) -> u32 {
        match self {
            Self::Confirming(n) | Self::Confirmed(n) => n,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_consensus::testkit::{TestKey, build_block, mine};
    use ltr_primitives::{Amount, Network};

    fn params() -> &'static Params {
        ltr_consensus::params(Network::Regtest)
    }

    fn block(height: u32) -> Block {
        let p = params();
        build_block(
            p,
            &p.genesis.header,
            height,
            p.genesis.header.time + 600,
            &TestKey::new(1).lock(),
            Amount::ZERO,
            vec![],
        )
    }

    #[test]
    fn the_block_of_its_header_passes() {
        let b = block(1);
        assert_eq!(verify_block(&b, &b.header, 1, params()), Ok(()));
    }

    #[test]
    fn a_block_for_another_header_fails() {
        let b = block(1);
        let mut other = b.header;
        other.nonce += 1;
        assert_eq!(
            verify_block(&b, &other, 1, params()),
            Err(BlockError::OtherBlock)
        );
    }

    #[test]
    fn transactions_the_header_does_not_commit_to_fail() {
        let mut b = block(1);
        b.txs[0].outputs[0].value = Amount::from_units(1);
        assert_eq!(
            verify_block(&b, &b.header.clone(), 1, params()),
            Err(BlockError::Invalid(ConsensusError::BadMerkleRoot))
        );
        let mut b = block(1);
        b.txs[0].inputs[0].witness = ltr_primitives::Witness(vec![b"other".to_vec()]);
        assert_eq!(
            verify_block(&b, &b.header.clone(), 1, params()),
            Err(BlockError::Invalid(ConsensusError::BadWitnessRoot))
        );
    }

    #[test]
    fn a_coinbase_for_another_height_fails() {
        let mut b = block(1);
        b.header.prev_hash = ltr_primitives::BlockHash::ZERO;
        mine(&mut b);
        assert_eq!(
            verify_block(&b, &b.header.clone(), 2, params()),
            Err(BlockError::CoinbaseHeight {
                expected: 2,
                found: 1
            })
        );
    }

    #[test]
    fn one_confirmation_counts_and_three_confirm() {
        assert_eq!(PaymentState::of(10, 10, 3), PaymentState::Confirming(1));
        assert_eq!(PaymentState::of(10, 11, 3), PaymentState::Confirming(2));
        assert_eq!(PaymentState::of(10, 12, 3), PaymentState::Confirmed(3));
        assert_eq!(PaymentState::of(10, 40, 3).confirmations(), 31);
        assert_eq!(PaymentState::of(10, 9, 3), PaymentState::Confirming(0));
        assert_eq!(PaymentState::of(10, 10, 1), PaymentState::Confirmed(1));
    }
}
