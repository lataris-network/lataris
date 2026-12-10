//! Typed hash identifiers, so a txid can never be passed where a block hash is expected.

use std::fmt;
use std::str::FromStr;

use ltr_crypto::Hash256;
use ltr_crypto::hash::ParseHashError;

use crate::encode::{Decode, DecodeError, Encode, Reader};

macro_rules! hash_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
        pub struct $name(pub Hash256);

        impl $name {
            /// The all-zero value.
            pub const ZERO: Self = Self(Hash256::ZERO);

            /// The underlying hash.
            pub const fn as_hash(&self) -> &Hash256 {
                &self.0
            }

            /// The raw bytes.
            pub const fn as_bytes(&self) -> &[u8; 32] {
                self.0.as_bytes()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.0)
            }
        }

        impl FromStr for $name {
            type Err = ParseHashError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                s.parse().map(Self)
            }
        }

        impl Encode for $name {
            fn encode_to(&self, out: &mut Vec<u8>) {
                self.0.encode_to(out);
            }
        }

        impl Decode for $name {
            fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                r.hash().map(Self)
            }
        }
    };
}

hash_id!(
    /// Transaction id: `TaggedHash("LTR/txid", base encoding)` ([TX-1]).
    Txid
);
hash_id!(
    /// Witness transaction id: `TaggedHash("LTR/wtxid", wire encoding)` ([TX-1]).
    Wtxid
);
hash_id!(
    /// Block hash: `SHA256d(header)` ([HASH-3]).
    BlockHash
);
