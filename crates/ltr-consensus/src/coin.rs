//! Unspent outputs as stored in the UTXO set and in undo data.

use ltr_primitives::TxOut;
use ltr_primitives::encode::{Decode, DecodeError, Encode, Reader};

/// An unspent output together with where it was created.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Coin {
    /// The output.
    pub output: TxOut,
    /// Height of the block that created it.
    pub height: u32,
    /// True if created by a coinbase (subject to maturity, [BLK-10]).
    pub is_coinbase: bool,
}

impl Encode for Coin {
    /// `height u32 ‖ is_coinbase u8 ‖ TxOut`.
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.height.to_le_bytes());
        out.push(u8::from(self.is_coinbase));
        self.output.encode_to(out);
    }
}

impl Decode for Coin {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let height = r.u32()?;
        let is_coinbase = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(DecodeError::Invalid("coinbase flag")),
        };
        Ok(Self {
            output: TxOut::decode_from(r)?,
            height,
            is_coinbase,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_primitives::{Amount, OutputLock, decode};

    #[test]
    fn round_trip_and_strict_flag() {
        let c = Coin {
            output: TxOut {
                value: Amount::from_units(5),
                lock: OutputLock {
                    version: 1,
                    program: vec![9; 32],
                },
            },
            height: 77,
            is_coinbase: true,
        };
        let bytes = c.encode();
        assert_eq!(decode::<Coin>(&bytes), Ok(c));
        let mut bad = bytes.clone();
        bad[4] = 2;
        assert_eq!(
            decode::<Coin>(&bad),
            Err(DecodeError::Invalid("coinbase flag"))
        );
    }

    #[test]
    fn a_non_coinbase_coin_round_trips() {
        let c = Coin {
            output: TxOut {
                value: Amount::from_units(1),
                lock: OutputLock {
                    version: 1,
                    program: vec![3; 32],
                },
            },
            height: 5,
            is_coinbase: false,
        };
        let bytes = c.encode();
        assert_eq!(bytes[4], 0, "the flag byte of a non-coinbase coin is 0");
        assert_eq!(decode::<Coin>(&bytes), Ok(c));
    }
}
