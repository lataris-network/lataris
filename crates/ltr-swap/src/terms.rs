//! Quotes and terms (design §3.2): what a maker offers and what both sides lock, in a canonical
//! byte encoding signed with the maker's ML-DSA-65 identity key over
//! `TaggedHash("LTR/swapterms", genesis ‖ bytes)`, context `"LATARIS/swap/v1"`.
//!
//! The taker never stores terms whose locks it cannot rebuild from their fields: the Lataris root
//! from all three leaves and the Bitcoin P2WSH from the HTLC template.

use ltr_crypto::hash::sha256;
use ltr_crypto::mldsa::{PublicKey, SecretKey, Signature, verify};
use ltr_primitives::Network;

use crate::btc::script::{HtlcParams, LOCKTIME_THRESHOLD, htlc, p2wsh};
use crate::chain::{ChainId, ChainTip};
use crate::error::{Result, SwapError};
use crate::lataris::{SwapTree, TreeRules};
use crate::net::{BtcNetwork, SwapNetworks};
use crate::tags::{SwapTag, TaggedWriter};

/// The context of quote and terms signatures.
pub const SWAP_SIGNING_CONTEXT: &[u8] = b"LATARIS/swap/v1";
/// Encoding version.
pub const VERSION: u8 = 1;
/// Type byte of an encoded quote.
pub const TYPE_QUOTE: u8 = b'Q';
/// Type byte of encoded terms.
pub const TYPE_TERMS: u8 = b'T';

/// Which way the taker swaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// The taker sells LTR for BTC: it locks on Lataris (C1), the maker on Bitcoin (C2).
    SellLtrForBtc,
    /// The taker sells BTC for LTR: it locks on Bitcoin (C1), the maker on Lataris (C2).
    SellBtcForLtr,
}

impl Direction {
    /// The chain the taker locks on.
    pub const fn c1(self) -> ChainId {
        match self {
            Self::SellLtrForBtc => ChainId::Lataris,
            Self::SellBtcForLtr => ChainId::Bitcoin,
        }
    }

    /// The chain the maker locks on.
    pub const fn c2(self) -> ChainId {
        match self {
            Self::SellLtrForBtc => ChainId::Bitcoin,
            Self::SellBtcForLtr => ChainId::Lataris,
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::SellLtrForBtc => 1,
            Self::SellBtcForLtr => 2,
        }
    }

    const fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(Self::SellLtrForBtc),
            2 => Some(Self::SellBtcForLtr),
            _ => None,
        }
    }
}

/// A maker's offer, valid until `expires` (60 s after it is made).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quote {
    /// Its id (the swap's id if accepted).
    pub quote_id: [u8; 16],
    /// The networks.
    pub networks: SwapNetworks,
    /// Which way.
    pub direction: Direction,
    /// What the taker locks on C1 (LTR units or satoshis).
    pub amount_c1: u64,
    /// What the maker locks on C2.
    pub amount_c2: u64,
    /// Unix time after which the maker refuses to accept it.
    pub expires: u64,
    /// The maker's view of the Lataris tip.
    pub lataris_tip: ChainTip,
    /// The maker's view of the Bitcoin tip.
    pub bitcoin_tip: ChainTip,
}

/// What both sides lock (design §3.2, step 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    /// The swap's id (the quote's).
    pub swap_id: [u8; 16],
    /// The networks.
    pub networks: SwapNetworks,
    /// Which way.
    pub direction: Direction,
    /// What the taker locks on C1.
    pub amount_c1: u64,
    /// What the maker locks on C2.
    pub amount_c2: u64,
    /// `H = SHA256(x)`.
    pub hash_lock: [u8; 32],
    /// The taker's refund time on C1 (Unix seconds, C1's chain time).
    pub t1: u64,
    /// The maker's refund time on C2.
    pub t2: u64,
    /// The taker funds C1 by this Unix time.
    pub fund_by: u64,
    /// The maker locks C2 by this Unix time.
    pub lock_by: u64,
    /// Confirmations of the taker's lock before the maker locks.
    pub confirmations_c1: u32,
    /// Confirmations of the maker's lock before the taker claims.
    pub confirmations_c2: u32,
    /// The taker's Lataris leaf key.
    pub taker_ltr_pk: PublicKey,
    /// The maker's Lataris leaf key.
    pub maker_ltr_pk: PublicKey,
    /// The taker's Bitcoin HTLC key.
    pub taker_btc_pk: [u8; 33],
    /// The maker's Bitcoin HTLC key.
    pub maker_btc_pk: [u8; 33],
    /// The Lataris tree's root.
    pub lataris_root: [u8; 32],
    /// The Bitcoin lock's `script_pubkey` (P2WSH).
    pub btc_script_pubkey: Vec<u8>,
}

/// Bytes and the maker's signature over them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Signed {
    /// The canonical encoding (a quote or terms).
    #[serde(with = "hex_bytes")]
    pub bytes: Vec<u8>,
    /// ML-DSA-65 signature.
    #[serde(with = "hex_bytes")]
    pub signature: Vec<u8>,
}

/// Serde for bytes as lowercase hex.
pub mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    /// As hex.
    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(b))
    }

    /// From hex.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(s).map_err(serde::de::Error::custom)
    }
}

/// `TaggedHash("LTR/swapterms", genesis ‖ bytes)`.
pub fn signing_message(genesis: &[u8; 32], bytes: &[u8]) -> [u8; 32] {
    let mut w = TaggedWriter::new(SwapTag::SwapTerms);
    w.update(genesis);
    w.update(bytes);
    w.finalize().to_bytes()
}

impl Signed {
    /// Sign `bytes` with a maker's identity `key` for the Lataris network of `genesis`.
    pub fn sign(key: &SecretKey, genesis: &[u8; 32], bytes: Vec<u8>) -> Result<Self> {
        let sig = key
            .sign(&signing_message(genesis, &bytes), SWAP_SIGNING_CONTEXT)
            .map_err(|e| SwapError::Key(format!("signing: {e}")))?;
        Ok(Self {
            bytes,
            signature: sig.as_bytes().to_vec(),
        })
    }

    /// Whether the signature is `pk`'s over these bytes for `genesis`.
    pub fn verify(&self, pk: &PublicKey, genesis: &[u8; 32]) -> bool {
        Signature::from_slice(&self.signature).is_ok_and(|s| {
            verify(
                pk,
                &signing_message(genesis, &self.bytes),
                SWAP_SIGNING_CONTEXT,
                &s,
            )
        })
    }
}

/// `SHA256(pk)`: how a maker list names a maker's identity key.
pub fn key_hash(pk: &PublicKey) -> [u8; 32] {
    sha256(pk.as_bytes()).to_bytes()
}

/// Writes the canonical encoding.
struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    fn tip(&mut self, t: &ChainTip) {
        self.u64(t.height);
        self.bytes(&t.hash);
        self.u64(t.time);
        self.u64(t.mtp);
    }
    fn networks(&mut self, n: SwapNetworks) {
        self.u8(ltr_net_code(n.lataris));
        self.u8(btc_net_code(n.bitcoin));
    }
}

/// Reads the canonical encoding.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(SwapError::Decode("truncated".into()));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        <[u8; N]>::try_from(self.take(N)?).map_err(|_| SwapError::Decode("truncated".into()))
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn tip(&mut self) -> Result<ChainTip> {
        Ok(ChainTip {
            height: self.u64()?,
            hash: self.array()?,
            time: self.u64()?,
            mtp: self.u64()?,
        })
    }
    fn networks(&mut self) -> Result<SwapNetworks> {
        let lataris = match self.u8()? {
            0 => Network::Main,
            1 => Network::Devnet,
            2 => Network::Regtest,
            _ => return Err(SwapError::Decode("Lataris network".into())),
        };
        let bitcoin = match self.u8()? {
            0 => BtcNetwork::Main,
            1 => BtcNetwork::Testnet,
            2 => BtcNetwork::Signet,
            3 => BtcNetwork::Regtest,
            _ => return Err(SwapError::Decode("Bitcoin network".into())),
        };
        Ok(SwapNetworks { lataris, bitcoin })
    }
    fn direction(&mut self) -> Result<Direction> {
        Direction::from_code(self.u8()?).ok_or_else(|| SwapError::Decode("direction".into()))
    }
    fn pk(&mut self) -> Result<PublicKey> {
        PublicKey::from_slice(self.take(ltr_crypto::mldsa::PUBLIC_KEY_LEN)?)
            .map_err(|e| SwapError::Decode(format!("key: {e}")))
    }
    fn header(&mut self, kind: u8) -> Result<()> {
        if self.u8()? != kind || self.u8()? != VERSION {
            return Err(SwapError::Decode(
                "not this kind or version of message".into(),
            ));
        }
        Ok(())
    }
    fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(SwapError::Decode("bytes left over".into()))
        }
    }
}

impl Quote {
    /// The canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::with_capacity(160));
        w.u8(TYPE_QUOTE);
        w.u8(VERSION);
        w.bytes(&self.quote_id);
        w.networks(self.networks);
        w.u8(self.direction.code());
        w.u64(self.amount_c1);
        w.u64(self.amount_c2);
        w.u64(self.expires);
        w.tip(&self.lataris_tip);
        w.tip(&self.bitcoin_tip);
        w.0
    }

    /// Decode the canonical encoding (every byte used).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        r.header(TYPE_QUOTE)?;
        let q = Self {
            quote_id: r.array()?,
            networks: r.networks()?,
            direction: r.direction()?,
            amount_c1: r.u64()?,
            amount_c2: r.u64()?,
            expires: r.u64()?,
            lataris_tip: r.tip()?,
            bitcoin_tip: r.tip()?,
        };
        r.end()?;
        Ok(q)
    }
}

/// How long before the refund time of its Bitcoin lock a swap may have begun, at the most (3 days): D and
/// [`crate::timeouts::TERMS_SLACK`] are less than a day.
pub const BITCOIN_LEG: u64 = 3 * 86_400;

impl Terms {
    /// A time before this swap's Bitcoin lock can have been paid, by the chain's median time past.
    pub const fn bitcoin_since(&self) -> u64 {
        let refund = match self.direction {
            Direction::SellBtcForLtr => self.t1,
            Direction::SellLtrForBtc => self.t2,
        };
        refund.saturating_sub(BITCOIN_LEG)
    }

    /// The canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::with_capacity(4_200));
        w.u8(TYPE_TERMS);
        w.u8(VERSION);
        w.bytes(&self.swap_id);
        w.networks(self.networks);
        w.u8(self.direction.code());
        w.u64(self.amount_c1);
        w.u64(self.amount_c2);
        w.bytes(&self.hash_lock);
        w.u64(self.t1);
        w.u64(self.t2);
        w.u64(self.fund_by);
        w.u64(self.lock_by);
        w.u32(self.confirmations_c1);
        w.u32(self.confirmations_c2);
        w.bytes(self.taker_ltr_pk.as_bytes());
        w.bytes(self.maker_ltr_pk.as_bytes());
        w.bytes(&self.taker_btc_pk);
        w.bytes(&self.maker_btc_pk);
        w.bytes(&self.lataris_root);
        w.u8(u8::try_from(self.btc_script_pubkey.len()).unwrap_or(u8::MAX));
        w.bytes(
            self.btc_script_pubkey
                .get(..usize::from(u8::MAX))
                .unwrap_or(&self.btc_script_pubkey),
        );
        w.0
    }

    /// Decode the canonical encoding (every byte used).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        r.header(TYPE_TERMS)?;
        let mut t = Self {
            swap_id: r.array()?,
            networks: r.networks()?,
            direction: r.direction()?,
            amount_c1: r.u64()?,
            amount_c2: r.u64()?,
            hash_lock: r.array()?,
            t1: r.u64()?,
            t2: r.u64()?,
            fund_by: r.u64()?,
            lock_by: r.u64()?,
            confirmations_c1: r.u32()?,
            confirmations_c2: r.u32()?,
            taker_ltr_pk: r.pk()?,
            maker_ltr_pk: r.pk()?,
            taker_btc_pk: r.array()?,
            maker_btc_pk: r.array()?,
            lataris_root: r.array()?,
            btc_script_pubkey: Vec::new(),
        };
        let n = r.u8()?;
        t.btc_script_pubkey = r.take(usize::from(n))?.to_vec();
        r.end()?;
        Ok(t)
    }

    /// The Bitcoin HTLC: the taker claims when the maker locks Bitcoin, else the maker does;
    /// the locker refunds at its own time.
    pub fn htlc_params(&self) -> Result<HtlcParams> {
        let t = self.lock_time_on(ChainId::Bitcoin);
        let lock_time =
            u32::try_from(t).map_err(|_| SwapError::Range("T does not fit nLockTime".into()))?;
        if lock_time < LOCKTIME_THRESHOLD {
            return Err(SwapError::Refused(
                "a Bitcoin refund time must be a Unix time".into(),
            ));
        }
        let (claim_pk, refund_pk) = match self.direction {
            Direction::SellLtrForBtc => (self.taker_btc_pk, self.maker_btc_pk),
            Direction::SellBtcForLtr => (self.maker_btc_pk, self.taker_btc_pk),
        };
        Ok(HtlcParams {
            hash_lock: self.hash_lock,
            claim_pk,
            refund_pk,
            lock_time,
        })
    }

    /// The Lataris tree.
    pub fn lataris_tree(&self, rules: &dyn TreeRules) -> Result<SwapTree> {
        let t = self.lock_time_on(ChainId::Lataris);
        if t < u64::from(LOCKTIME_THRESHOLD) {
            return Err(SwapError::Refused(
                "a Lataris refund time must be a Unix time".into(),
            ));
        }
        match self.direction {
            Direction::SellLtrForBtc => SwapTree::sells_ltr(
                rules,
                &self.taker_ltr_pk,
                &self.maker_ltr_pk,
                &self.hash_lock,
                t,
            ),
            Direction::SellBtcForLtr => SwapTree::buys_ltr(
                rules,
                &self.taker_ltr_pk,
                &self.maker_ltr_pk,
                &self.hash_lock,
                t,
            ),
        }
    }

    /// Fill `lataris_root` and `btc_script_pubkey` from the other fields (the maker).
    pub fn seal_locks(&mut self, rules: &dyn TreeRules) -> Result<()> {
        self.lataris_root = self.lataris_tree(rules)?.root.to_bytes();
        self.btc_script_pubkey = p2wsh(&htlc(&self.htlc_params()?));
        Ok(())
    }

    /// Refuse terms whose locks do not rebuild from their fields.
    pub fn rebuild_check(&self, rules: &dyn TreeRules) -> Result<()> {
        if self.lataris_tree(rules)?.root.to_bytes() != self.lataris_root {
            return Err(SwapError::Refused(
                "the Lataris lock does not rebuild from its three leaves".into(),
            ));
        }
        if p2wsh(&htlc(&self.htlc_params()?)) != self.btc_script_pubkey {
            return Err(SwapError::Refused(
                "the Bitcoin lock does not rebuild from the HTLC template".into(),
            ));
        }
        // The memo carries T1 and T2 as u32.
        if u32::try_from(self.t1).is_err() || u32::try_from(self.t2).is_err() {
            return Err(SwapError::Refused(
                "a lock time does not fit the memo".into(),
            ));
        }
        Ok(())
    }

    /// The refund time of the lock on `chain`.
    pub const fn lock_time_on(&self, chain: ChainId) -> u64 {
        if matches!(chain, ChainId::Lataris) == matches!(self.direction, Direction::SellLtrForBtc) {
            self.t1
        } else {
            self.t2
        }
    }
}

/// What the taker asked for, to check the maker's terms against.
#[derive(Clone, Debug)]
pub struct TakerExpectation {
    /// The quote accepted.
    pub quote: Quote,
    /// The taker's hash lock.
    pub hash_lock: [u8; 32],
    /// The taker's Lataris key.
    pub taker_ltr_pk: PublicKey,
    /// The taker's Bitcoin key.
    pub taker_btc_pk: [u8; 33],
}

/// Refuse terms that are not what the taker asked for or whose locks do not rebuild.
pub fn check_terms_for_taker(
    terms: &Terms,
    want: &TakerExpectation,
    rules: &dyn TreeRules,
) -> Result<()> {
    let q = &want.quote;
    let same = terms.swap_id == q.quote_id
        && terms.networks == q.networks
        && terms.direction == q.direction
        && terms.amount_c1 == q.amount_c1
        && terms.amount_c2 == q.amount_c2
        && terms.hash_lock == want.hash_lock
        && terms.taker_ltr_pk == want.taker_ltr_pk
        && terms.taker_btc_pk == want.taker_btc_pk;
    if !same {
        return Err(SwapError::Refused(
            "the terms are not the quote accepted".into(),
        ));
    }
    if terms.fund_by >= terms.lock_by {
        return Err(SwapError::Refused(
            "fund_by must come before lock_by".into(),
        ));
    }
    if k256::PublicKey::from_sec1_bytes(&terms.maker_btc_pk).is_err() {
        return Err(SwapError::Refused(
            "the maker's Bitcoin key is not a point".into(),
        ));
    }
    terms.rebuild_check(rules)
}

/// The code of a Lataris network in the encoding.
const fn ltr_net_code(n: Network) -> u8 {
    match n {
        Network::Main => 0,
        Network::Devnet => 1,
        Network::Regtest => 2,
    }
}

/// The code of a Bitcoin network in the encoding.
const fn btc_net_code(n: BtcNetwork) -> u8 {
    match n {
        BtcNetwork::Main => 0,
        BtcNetwork::Testnet => 1,
        BtcNetwork::Signet => 2,
        BtcNetwork::Regtest => 3,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::lataris::SpecTreeRules;

    pub(crate) fn ltr_key(i: u8) -> SecretKey {
        SecretKey::from_seed(&[i; 32])
    }

    pub(crate) fn btc_pk(i: u8) -> [u8; 33] {
        crate::bip32::compressed_public_key(&k256::SecretKey::from_slice(&[i; 32]).unwrap())
    }

    fn tip(h: u64) -> ChainTip {
        ChainTip {
            height: h,
            hash: [3; 32],
            time: 1_800_000_000,
            mtp: 1_799_999_000,
        }
    }

    pub(crate) fn quote(direction: Direction) -> Quote {
        Quote {
            quote_id: [4; 16],
            networks: SwapNetworks {
                lataris: Network::Regtest,
                bitcoin: BtcNetwork::Regtest,
            },
            direction,
            amount_c1: 1_000_000,
            amount_c2: 50_000,
            expires: 1_800_000_060,
            lataris_tip: tip(10),
            bitcoin_tip: tip(200),
        }
    }

    pub(crate) fn terms(direction: Direction) -> Terms {
        let q = quote(direction);
        let mut t = Terms {
            swap_id: q.quote_id,
            networks: q.networks,
            direction,
            amount_c1: q.amount_c1,
            amount_c2: q.amount_c2,
            hash_lock: [9; 32],
            t1: 1_800_043_200,
            t2: 1_800_021_600,
            fund_by: 1_800_000_600,
            lock_by: 1_800_001_800,
            confirmations_c1: 1,
            confirmations_c2: 1,
            taker_ltr_pk: ltr_key(1).public_key(),
            maker_ltr_pk: ltr_key(2).public_key(),
            taker_btc_pk: btc_pk(1),
            maker_btc_pk: btc_pk(2),
            lataris_root: [0; 32],
            btc_script_pubkey: Vec::new(),
        };
        t.seal_locks(&SpecTreeRules).unwrap();
        t
    }

    fn want(direction: Direction) -> TakerExpectation {
        TakerExpectation {
            quote: quote(direction),
            hash_lock: [9; 32],
            taker_ltr_pk: ltr_key(1).public_key(),
            taker_btc_pk: btc_pk(1),
        }
    }

    #[test]
    fn encodings_round_trip() {
        for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
            let q = quote(d);
            assert_eq!(Quote::decode(&q.encode()).unwrap(), q);
            let t = terms(d);
            let b = t.encode();
            assert_eq!(b[0], TYPE_TERMS);
            assert_eq!(Terms::decode(&b).unwrap(), t);
            let mut long = b.clone();
            long.push(0);
            assert!(Terms::decode(&long).is_err());
            assert!(Terms::decode(&b[..b.len() - 1]).is_err());
            assert!(
                Quote::decode(&b).is_err(),
                "a terms encoding is not a quote"
            );
        }
    }

    #[test]
    fn sign_verify_round_trip() {
        let k = ltr_key(7);
        let s = Signed::sign(&k, &[1; 32], terms(Direction::SellLtrForBtc).encode()).unwrap();
        assert!(s.verify(&k.public_key(), &[1; 32]));
        assert!(
            !s.verify(&k.public_key(), &[2; 32]),
            "another network's genesis"
        );
        assert!(!s.verify(&ltr_key(8).public_key(), &[1; 32]));
        let mut t = s.clone();
        t.bytes[10] ^= 1;
        assert!(!t.verify(&k.public_key(), &[1; 32]));
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Signed>(&json).unwrap(), s);
    }

    #[test]
    fn locks_follow_the_direction() {
        let t = terms(Direction::SellLtrForBtc);
        let p = t.htlc_params().unwrap();
        assert_eq!(
            (p.claim_pk, p.refund_pk),
            (btc_pk(1), btc_pk(2)),
            "the taker claims BTC"
        );
        assert_eq!(u64::from(p.lock_time), t.t2);
        assert_eq!(t.lock_time_on(ChainId::Lataris), t.t1);
        let tree = t.lataris_tree(&SpecTreeRules).unwrap();
        assert_eq!(tree.taker.spec.absolute, t.t1);
        let t = terms(Direction::SellBtcForLtr);
        let p = t.htlc_params().unwrap();
        assert_eq!(
            (p.claim_pk, p.refund_pk),
            (btc_pk(2), btc_pk(1)),
            "the maker claims BTC"
        );
        assert_eq!(u64::from(p.lock_time), t.t1);
        assert_eq!(t.lock_time_on(ChainId::Lataris), t.t2);
        let tree = t.lataris_tree(&SpecTreeRules).unwrap();
        assert_eq!(tree.maker.spec.absolute, t.t2);
        assert_eq!(tree.root.to_bytes(), t.lataris_root);
        assert_eq!(t.btc_script_pubkey, p2wsh(&htlc(&p)));
    }

    #[test]
    fn taker_rejects_terms_whose_locks_do_not_rebuild() {
        let r = SpecTreeRules;
        for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
            let good = terms(d);
            check_terms_for_taker(&good, &want(d), &r).unwrap();
            let mut t = good.clone();
            t.lataris_root[0] ^= 1;
            assert!(
                check_terms_for_taker(&t, &want(d), &r).is_err(),
                "hidden leaf"
            );
            let mut t = good.clone();
            t.btc_script_pubkey[5] ^= 1;
            assert!(
                check_terms_for_taker(&t, &want(d), &r).is_err(),
                "other script"
            );
            let mut t = good.clone();
            t.hash_lock = [8; 32];
            t.seal_locks(&r).unwrap();
            assert!(
                check_terms_for_taker(&t, &want(d), &r).is_err(),
                "another hash lock"
            );
            let mut t = good.clone();
            t.taker_btc_pk = btc_pk(3);
            t.seal_locks(&r).unwrap();
            assert!(
                check_terms_for_taker(&t, &want(d), &r).is_err(),
                "not my key"
            );
            let mut t = good.clone();
            t.amount_c2 -= 1;
            assert!(
                check_terms_for_taker(&t, &want(d), &r).is_err(),
                "not the quote"
            );
            let mut t = good.clone();
            t.t2 = 100;
            t.seal_locks(&r).unwrap_or(());
            assert!(
                check_terms_for_taker(&t, &want(d), &r).is_err(),
                "height lock"
            );
        }
    }
}
