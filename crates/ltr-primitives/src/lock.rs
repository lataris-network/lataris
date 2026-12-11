//! Typed, versioned output locks (SPEC §4, ADR 0004).

use ltr_crypto::{
    Hash256, PUBLIC_KEY_LEN, PublicKey, SlhPublicKey, Tag, TaggedHasher, tagged_hash,
};

use crate::encode::{Decode, DecodeError, Encode, Reader, write_var_bytes};

/// Maximum program length of any output lock.
pub const MAX_PROGRAM_LEN: usize = 80;
/// Data-carrier output (unspendable).
pub const VERSION_DATA: u8 = 0x00;
/// Pay to post-quantum public-key hash.
pub const VERSION_P2PQH: u8 = 0x01;
/// Pay to post-quantum M-of-N multisig policy hash.
pub const VERSION_P2PQMS: u8 = 0x02;
/// Pay to SLH-DSA public-key hash ([LOCK-6], ADR 0016). A reserved version ([LOCK-5]) until the
/// network activates it: [`OutputLock::kind`] calls it [`LockKind::Reserved`] whatever the network;
/// `ltr-consensus` applies its meaning where it is active.
pub const VERSION_P2SLH: u8 = 0x03;
/// Pay to hybrid (ML-DSA-65 and SLH-DSA) public-key hash ([LOCK-7], ADR 0016). Reserved until
/// activated, like [`VERSION_P2SLH`].
pub const VERSION_P2HYB: u8 = 0x04;
/// Pay to a policy tree ([PT-TREE], ADR 0019): the program is the root of a tree of leaves
/// ([`crate::ptree`]). A reserved version ([LOCK-5]) until the network activates it, like
/// [`VERSION_P2SLH`].
pub const VERSION_POLICY_TREE: u8 = 0x05;
/// Maximum number of keys in a multisig policy ([LOCK-3]).
pub const MAX_MULTISIG_KEYS: usize = 16;

/// The lock on an output: a version byte and a program ([SER] encoding: `u8 ‖ Bytes`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OutputLock {
    /// Lock version; selects how `program` is interpreted.
    pub version: u8,
    /// Version-specific program, at most [`MAX_PROGRAM_LEN`] bytes.
    pub program: Vec<u8>,
}

/// What an output lock means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKind<'a> {
    /// Unspendable data carrier ([LOCK-1]).
    DataCarrier(&'a [u8]),
    /// Single ML-DSA-65 key ([LOCK-2]).
    P2pqh(&'a [u8; 32]),
    /// M-of-N ML-DSA-65 policy ([LOCK-3]).
    P2pqms(&'a [u8; 32]),
    /// Reserved version 0x03–0xFF: anyone-can-spend by consensus, non-standard ([LOCK-5]).
    /// Versions 0x03, 0x04 and 0x05 are here too: their meanings ([LOCK-6], [LOCK-7],
    /// [PT-TREE]) apply only on a network that has activated them, which this crate does not know.
    Reserved,
    /// Version 0x01/0x02 with a program that is not 32 bytes ([LOCK-4]): makes the output invalid.
    Malformed,
}

impl OutputLock {
    /// P2PQH lock for a public key: program `TaggedHash("LTR/p2pqh", pk)`.
    pub fn p2pqh(pk: &PublicKey) -> Self {
        Self {
            version: VERSION_P2PQH,
            program: p2pqh_program(pk).as_bytes().to_vec(),
        }
    }

    /// P2PQMS lock for a policy.
    pub fn p2pqms(policy: &MultisigPolicy) -> Self {
        Self {
            version: VERSION_P2PQMS,
            program: policy.program().as_bytes().to_vec(),
        }
    }

    /// P2SLH lock for a SLH-DSA public key: program `TaggedHash("LTR/p2slh", pk)` ([LOCK-6]).
    pub fn p2slh(pk: &SlhPublicKey) -> Self {
        Self {
            version: VERSION_P2SLH,
            program: p2slh_program(pk).as_bytes().to_vec(),
        }
    }

    /// Hybrid lock: program `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)` ([LOCK-7]).
    pub fn p2hyb(pk_ml: &PublicKey, pk_slh: &SlhPublicKey) -> Self {
        Self {
            version: VERSION_P2HYB,
            program: p2hyb_program(pk_ml, pk_slh).as_bytes().to_vec(),
        }
    }

    /// Policy-tree lock: version 0x05, program the tree's root ([PT-TREE]). Anyone can spend it
    /// on a network that has not activated [PT-TREE] ([LOCK-5]): wallets build it only where the
    /// rule is active for the next block.
    pub fn policy_tree(root: &Hash256) -> Self {
        Self {
            version: VERSION_POLICY_TREE,
            program: root.as_bytes().to_vec(),
        }
    }

    /// Data-carrier lock. `None` if `data` is longer than [`MAX_PROGRAM_LEN`].
    pub fn data(data: &[u8]) -> Option<Self> {
        (data.len() <= MAX_PROGRAM_LEN).then(|| Self {
            version: VERSION_DATA,
            program: data.to_vec(),
        })
    }

    /// Classify the lock.
    pub fn kind(&self) -> LockKind<'_> {
        match self.version {
            VERSION_DATA => LockKind::DataCarrier(&self.program),
            VERSION_P2PQH | VERSION_P2PQMS => {
                let Ok(program) = <&[u8; 32]>::try_from(self.program.as_slice()) else {
                    return LockKind::Malformed;
                };
                if self.version == VERSION_P2PQH {
                    LockKind::P2pqh(program)
                } else {
                    LockKind::P2pqms(program)
                }
            }
            _ => LockKind::Reserved,
        }
    }

    /// True for provably unspendable outputs, which never enter the UTXO set.
    pub fn is_unspendable(&self) -> bool {
        matches!(self.kind(), LockKind::DataCarrier(_))
    }
}

impl Encode for OutputLock {
    fn encode_to(&self, out: &mut Vec<u8>) {
        out.push(self.version);
        write_var_bytes(out, &self.program);
    }
}

impl Decode for OutputLock {
    fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let version = r.u8()?;
        let program = r.var_bytes("output program", MAX_PROGRAM_LEN)?;
        Ok(Self { version, program })
    }
}

/// `TaggedHash("LTR/p2pqh", pk)` ([LOCK-2]).
pub fn p2pqh_program(pk: &PublicKey) -> Hash256 {
    tagged_hash(Tag::P2pqh, pk.as_bytes())
}

/// `TaggedHash("LTR/p2slh", pk)` ([LOCK-6]).
pub fn p2slh_program(pk: &SlhPublicKey) -> Hash256 {
    tagged_hash(Tag::P2slh, pk.as_bytes())
}

/// `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)` ([LOCK-7]): 1,952 + 32 bytes hashed.
pub fn p2hyb_program(pk_ml: &PublicKey, pk_slh: &SlhPublicKey) -> Hash256 {
    let mut h = TaggedHasher::new(Tag::P2hyb);
    h.update(pk_ml.as_bytes());
    h.update(pk_slh.as_bytes());
    h.finalize()
}

/// An M-of-N multisig policy ([LOCK-3]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultisigPolicy {
    threshold: u8,
    keys: Vec<PublicKey>,
}

/// Error building or decoding a multisig policy ([LOCK-3]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PolicyError {
    /// Not `1 ≤ m ≤ n ≤ 16` with exactly `n` public keys of 1,952 bytes.
    #[error("a multisig policy needs 1 ≤ m ≤ n ≤ 16 and exactly n public keys of 1,952 bytes")]
    Shape,
    /// Two of the keys are the same bytes: one key would count as two signers.
    #[error("a multisig policy lists the same public key twice")]
    DuplicateKey,
}

impl MultisigPolicy {
    /// A policy requiring `threshold` of `keys`. Key order matters: signatures are given in it.
    /// Every key must be different ([LOCK-3]): a policy listing one key twice could never be a
    /// valid lock, so it cannot be built.
    pub fn new(threshold: u8, keys: Vec<PublicKey>) -> Result<Self, PolicyError> {
        let n = keys.len();
        if threshold == 0 || usize::from(threshold) > n || n > MAX_MULTISIG_KEYS {
            return Err(PolicyError::Shape);
        }
        // At most 16 keys: 120 comparisons of 1,952 bytes in the worst case.
        if keys
            .iter()
            .enumerate()
            .any(|(i, k)| keys.iter().skip(i + 1).any(|other| other == k))
        {
            return Err(PolicyError::DuplicateKey);
        }
        Ok(Self { threshold, keys })
    }

    /// Signatures required (m).
    pub const fn threshold(&self) -> u8 {
        self.threshold
    }

    /// The keys (n of them), in signing order.
    pub fn keys(&self) -> &[PublicKey] {
        &self.keys
    }

    /// Encoding `m ‖ n ‖ pk_1 ‖ … ‖ pk_n`, as it appears in the witness.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + self.keys.len() * PUBLIC_KEY_LEN);
        out.push(self.threshold);
        out.push(u8::try_from(self.keys.len()).unwrap_or_else(|_| unreachable!("n ≤ 16")));
        for k in &self.keys {
            out.extend_from_slice(k.as_bytes());
        }
        out
    }

    /// Parse a policy from a witness item; the encoding must be exact and the keys distinct
    /// ([LOCK-3]).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PolicyError> {
        let [m, n, rest @ ..] = bytes else {
            return Err(PolicyError::Shape);
        };
        let n = usize::from(*n);
        if rest.len() != n * PUBLIC_KEY_LEN {
            return Err(PolicyError::Shape);
        }
        let (chunks, _) = rest.as_chunks::<PUBLIC_KEY_LEN>();
        let keys = chunks
            .iter()
            .map(|c| PublicKey::from_slice(c).map_err(|_| PolicyError::Shape))
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(*m, keys)
    }

    /// `TaggedHash("LTR/p2pqms", encoding)`.
    pub fn program(&self) -> Hash256 {
        let mut h = TaggedHasher::new(Tag::P2pqms);
        h.update(&self.to_bytes());
        h.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_crypto::SecretKey;

    fn pk(i: u8) -> PublicKey {
        SecretKey::from_seed(&[i; 32]).public_key()
    }

    #[test]
    fn kinds() {
        let lock = OutputLock::p2pqh(&pk(1));
        assert!(matches!(lock.kind(), LockKind::P2pqh(_)));
        assert!(OutputLock::data(&[0; 80]).is_some());
        assert!(OutputLock::data(&[0; 81]).is_none());
        // [LOCK-4]: version 1 with a 31-byte program is malformed.
        let bad = OutputLock {
            version: VERSION_P2PQH,
            program: vec![0; 31],
        };
        assert_eq!(bad.kind(), LockKind::Malformed);
        let reserved = OutputLock {
            version: 7,
            program: vec![],
        };
        assert_eq!(reserved.kind(), LockKind::Reserved);
        assert!(OutputLock::data(b"hi").is_some_and(|l| l.is_unspendable()));
    }

    #[test]
    fn slh_and_hybrid_programs() {
        // covers: [LOCK-6] [LOCK-7]
        let slh = ltr_crypto::SlhSecretKey::from_seeds(&[1; 16], &[2; 16], &[3; 16]).public_key();
        let p2slh = OutputLock::p2slh(&slh);
        assert_eq!(p2slh.version, 0x03);
        assert_eq!(
            p2slh.program,
            tagged_hash(Tag::P2slh, slh.as_bytes()).as_bytes()
        );
        let hyb = OutputLock::p2hyb(&pk(1), &slh);
        assert_eq!(hyb.version, 0x04);
        let mut both = pk(1).as_bytes().to_vec();
        both.extend_from_slice(slh.as_bytes());
        assert_eq!(hyb.program, tagged_hash(Tag::P2hyb, &both).as_bytes());
        // The two halves are not interchangeable, and the tags keep the program kinds apart.
        assert_ne!(OutputLock::p2hyb(&pk(2), &slh).program, hyb.program);
        assert_ne!(
            tagged_hash(Tag::P2pqh, slh.as_bytes()).as_bytes(),
            &p2slh.program[..]
        );
        // Whatever the network, this crate classifies both versions as reserved ([LOCK-5]).
        assert_eq!(p2slh.kind(), LockKind::Reserved);
        assert_eq!(hyb.kind(), LockKind::Reserved);
    }

    #[test]
    fn policy_rules() {
        assert!(MultisigPolicy::new(0, vec![pk(1)]).is_err());
        assert!(MultisigPolicy::new(2, vec![pk(1)]).is_err());
        let p = MultisigPolicy::new(2, vec![pk(1), pk(2), pk(3)]).expect("valid");
        assert_eq!(MultisigPolicy::from_bytes(&p.to_bytes()), Ok(p.clone()));
        let mut extra = p.to_bytes();
        extra.push(0);
        assert!(MultisigPolicy::from_bytes(&extra).is_err());
        // Key order is part of the policy.
        let q = MultisigPolicy::new(2, vec![pk(2), pk(1), pk(3)]).expect("valid");
        assert_ne!(p.program(), q.program());
    }

    /// The encoding of a policy, built by hand so that it may break [LOCK-3].
    fn raw_policy(m: u8, keys: &[PublicKey]) -> Vec<u8> {
        let mut out = vec![m, u8::try_from(keys.len()).expect("n ≤ 255")];
        for k in keys {
            out.extend_from_slice(k.as_bytes());
        }
        out
    }

    #[test]
    fn policy_keys_must_be_distinct() {
        // covers: [LOCK-3]
        // Valid: distinct keys, including a 1-of-1 and the 16-key maximum.
        let distinct = MultisigPolicy::new(2, vec![pk(1), pk(2), pk(3)]).expect("distinct");
        assert_eq!(
            MultisigPolicy::from_bytes(&raw_policy(2, &[pk(1), pk(2), pk(3)])),
            Ok(distinct)
        );
        assert!(MultisigPolicy::new(1, vec![pk(1)]).is_ok());
        let sixteen: Vec<_> = (1..=16).map(pk).collect();
        assert!(MultisigPolicy::new(16, sixteen.clone()).is_ok());
        // Invalid: the same key in adjacent slots, in non-adjacent slots, first and last of
        // sixteen, and every slot; whatever m is.
        let mut first_last = sixteen;
        first_last[15] = pk(1);
        let cases: [(u8, Vec<PublicKey>); 6] = [
            (2, vec![pk(1), pk(1)]),
            (1, vec![pk(1), pk(1)]),
            (2, vec![pk(1), pk(2), pk(2)]),
            (2, vec![pk(1), pk(2), pk(1)]),
            (3, first_last),
            (3, vec![pk(4), pk(4), pk(4)]),
        ];
        for (m, keys) in cases {
            assert_eq!(
                MultisigPolicy::from_bytes(&raw_policy(m, &keys)),
                Err(PolicyError::DuplicateKey)
            );
            assert_eq!(MultisigPolicy::new(m, keys), Err(PolicyError::DuplicateKey));
        }
        // A shape error is reported as such, before any key is compared.
        assert_eq!(
            MultisigPolicy::new(3, vec![pk(1), pk(1)]),
            Err(PolicyError::Shape)
        );
    }
}
