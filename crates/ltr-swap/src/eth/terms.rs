//! Quotes and terms of Ethereum pairs (LIP draft, Ethereum revision): canonical little-endian
//! encodings with their own type bytes (`q` quote, `t` terms, version 1), signed by the maker's
//! ML-DSA-65 identity key exactly as Bitcoin pairs' ([`crate::terms::Signed`]).
//!
//! The Lataris leg is the same three-leaf tree as the Bitcoin pairs'. The Ethereum leg is a
//! `SwapLock` lock: the taker's (it sells ETH or a token) to the maker's address at `T1` with the
//! memo, or the maker's (it buys them) to the taker's swap address at `T2` with an empty memo.

use ltr_crypto::mldsa::PublicKey;
use ltr_primitives::Network;

use crate::btc::script::LOCKTIME_THRESHOLD;
use crate::chain::{ChainId, ChainTip};
use crate::error::{Result, SwapError};
use crate::eth::contract::{LockParams, memo_hash};
use crate::eth::{Address, Asset, Deployment, ZERO_ADDRESS};
use crate::lataris::{SwapTree, TreeRules};
use crate::timeouts::{CLOCK_SKEW, Refusal, TERMS_SLACK, Timeouts, Views};

/// Encoding version.
pub const VERSION: u8 = 1;
/// Type byte of an encoded quote of an Ethereum pair.
pub const TYPE_EVM_QUOTE: u8 = b'q';
/// Type byte of encoded terms of an Ethereum pair.
pub const TYPE_EVM_TERMS: u8 = b't';

const HOUR: u64 = 3_600;

/// D1 7 h, M 4 h, D2 3 h, R 1 h, both directions (design §7); time on Ethereum is the latest
/// block's timestamp.
pub const TIMEOUTS_EVM: Timeouts = Timeouts {
    d1: 7 * HOUR,
    m: 4 * HOUR,
    d2: 3 * HOUR,
    r: HOUR,
};

/// Which way the taker swaps, against an Ethereum asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvmDirection {
    /// The taker sells LTR: it locks on Lataris (C1), the maker on Ethereum (C2).
    SellLtr,
    /// The taker buys LTR: it locks ETH or a token on Ethereum (C1), the maker LTR (C2).
    BuyLtr,
}

impl EvmDirection {
    /// The chain the taker locks on.
    pub const fn c1(self) -> ChainId {
        match self {
            Self::SellLtr => ChainId::Lataris,
            Self::BuyLtr => ChainId::Ethereum,
        }
    }

    /// The chain the maker locks on.
    pub const fn c2(self) -> ChainId {
        match self {
            Self::SellLtr => ChainId::Ethereum,
            Self::BuyLtr => ChainId::Lataris,
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::SellLtr => 1,
            Self::BuyLtr => 2,
        }
    }

    const fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(Self::SellLtr),
            2 => Some(Self::BuyLtr),
            _ => None,
        }
    }
}

/// An asset and a direction: what a maker quotes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct EvmPair {
    /// ETH, USDC or USDT.
    pub asset: Asset,
    /// Which way.
    pub direction: EvmDirection,
}

impl EvmPair {
    /// The maker kit's name of the pair (`sell_ltr_for_eth`, `sell_usdc_for_ltr`, …).
    pub fn key(self) -> String {
        let a = self.asset.symbol().to_ascii_lowercase();
        match self.direction {
            EvmDirection::SellLtr => format!("sell_ltr_for_{a}"),
            EvmDirection::BuyLtr => format!("sell_{a}_for_ltr"),
        }
    }
}

/// A maker's offer on an Ethereum pair, valid until `expires`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvmQuote {
    /// Its id (the swap's id if accepted).
    pub quote_id: [u8; 16],
    /// The Lataris network.
    pub lataris: Network,
    /// The Ethereum chain id.
    pub chain_id: u64,
    /// The `SwapLock` deployment.
    pub contract: Address,
    /// What and which way.
    pub pair: EvmPair,
    /// What the taker locks on C1 (LTR units, wei or token base units).
    pub amount_c1: u128,
    /// What the maker locks on C2.
    pub amount_c2: u128,
    /// Unix time after which the maker refuses it.
    pub expires: u64,
    /// The maker's view of the Lataris tip.
    pub lataris_tip: ChainTip,
    /// The maker's view of the Ethereum tip (`mtp` is the latest block's timestamp).
    pub eth_tip: ChainTip,
}

/// What both sides lock on an Ethereum pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvmTerms {
    /// The swap's id (the quote's).
    pub swap_id: [u8; 16],
    /// The Lataris network.
    pub lataris: Network,
    /// The Ethereum chain id.
    pub chain_id: u64,
    /// The `SwapLock` deployment.
    pub contract: Address,
    /// What and which way.
    pub pair: EvmPair,
    /// The token's address (`address(0)` for ETH).
    pub token: Address,
    /// What the taker locks on C1.
    pub amount_c1: u128,
    /// What the maker locks on C2.
    pub amount_c2: u128,
    /// `H = SHA256(x)`.
    pub hash_lock: [u8; 32],
    /// The taker's refund time on C1 (C1's chain time).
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
    /// The taker's swap address (`m/44'/60'/7'/0/n`).
    pub taker_eth: Address,
    /// The maker's address.
    pub maker_eth: Address,
    /// The Lataris tree's root.
    pub lataris_root: [u8; 32],
}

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
    fn u128(&mut self, v: u128) {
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
    fn head(
        &mut self,
        kind: u8,
        id: &[u8; 16],
        lataris: Network,
        chain_id: u64,
        contract: &Address,
        pair: EvmPair,
    ) {
        self.u8(kind);
        self.u8(VERSION);
        self.bytes(id);
        self.u8(ltr_net_code(lataris));
        self.u64(chain_id);
        self.bytes(contract);
        self.u8(pair.direction.code());
        self.u8(pair.asset.code());
    }
}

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
        Ok(u8::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn u128(&mut self) -> Result<u128> {
        Ok(u128::from_le_bytes(self.array()?))
    }
    fn tip(&mut self) -> Result<ChainTip> {
        Ok(ChainTip {
            height: self.u64()?,
            hash: self.array()?,
            time: self.u64()?,
            mtp: self.u64()?,
        })
    }
    fn pk(&mut self) -> Result<PublicKey> {
        PublicKey::from_slice(self.take(ltr_crypto::mldsa::PUBLIC_KEY_LEN)?)
            .map_err(|e| SwapError::Decode(format!("key: {e}")))
    }
    /// Type, version, id, Lataris network, chain id, contract, direction, asset.
    fn head(&mut self, kind: u8) -> Result<([u8; 16], Network, u64, Address, EvmPair)> {
        if self.u8()? != kind || self.u8()? != VERSION {
            return Err(SwapError::Decode(
                "not this kind or version of message".into(),
            ));
        }
        let id = self.array()?;
        let lataris = match self.u8()? {
            0 => Network::Main,
            1 => Network::Devnet,
            2 => Network::Regtest,
            _ => return Err(SwapError::Decode("Lataris network".into())),
        };
        let chain_id = self.u64()?;
        let contract = self.array()?;
        let direction = EvmDirection::from_code(self.u8()?)
            .ok_or_else(|| SwapError::Decode("direction".into()))?;
        let asset =
            Asset::from_code(self.u8()?).ok_or_else(|| SwapError::Decode("asset".into()))?;
        Ok((
            id,
            lataris,
            chain_id,
            contract,
            EvmPair { asset, direction },
        ))
    }
    fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(SwapError::Decode("bytes left over".into()))
        }
    }
}

const fn ltr_net_code(n: Network) -> u8 {
    match n {
        Network::Main => 0,
        Network::Devnet => 1,
        Network::Regtest => 2,
    }
}

impl EvmQuote {
    /// The canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::with_capacity(200));
        w.head(
            TYPE_EVM_QUOTE,
            &self.quote_id,
            self.lataris,
            self.chain_id,
            &self.contract,
            self.pair,
        );
        w.u128(self.amount_c1);
        w.u128(self.amount_c2);
        w.u64(self.expires);
        w.tip(&self.lataris_tip);
        w.tip(&self.eth_tip);
        w.0
    }

    /// Decode the canonical encoding (every byte used).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        let (quote_id, lataris, chain_id, contract, pair) = r.head(TYPE_EVM_QUOTE)?;
        let q = Self {
            quote_id,
            lataris,
            chain_id,
            contract,
            pair,
            amount_c1: r.u128()?,
            amount_c2: r.u128()?,
            expires: r.u64()?,
            lataris_tip: r.tip()?,
            eth_tip: r.tip()?,
        };
        r.end()?;
        Ok(q)
    }
}

impl EvmTerms {
    /// The canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::with_capacity(4_200));
        w.head(
            TYPE_EVM_TERMS,
            &self.swap_id,
            self.lataris,
            self.chain_id,
            &self.contract,
            self.pair,
        );
        w.bytes(&self.token);
        w.u128(self.amount_c1);
        w.u128(self.amount_c2);
        w.bytes(&self.hash_lock);
        w.u64(self.t1);
        w.u64(self.t2);
        w.u64(self.fund_by);
        w.u64(self.lock_by);
        w.u32(self.confirmations_c1);
        w.u32(self.confirmations_c2);
        w.bytes(self.taker_ltr_pk.as_bytes());
        w.bytes(self.maker_ltr_pk.as_bytes());
        w.bytes(&self.taker_eth);
        w.bytes(&self.maker_eth);
        w.bytes(&self.lataris_root);
        w.0
    }

    /// Decode the canonical encoding (every byte used).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        let (swap_id, lataris, chain_id, contract, pair) = r.head(TYPE_EVM_TERMS)?;
        let t = Self {
            swap_id,
            lataris,
            chain_id,
            contract,
            pair,
            token: r.array()?,
            amount_c1: r.u128()?,
            amount_c2: r.u128()?,
            hash_lock: r.array()?,
            t1: r.u64()?,
            t2: r.u64()?,
            fund_by: r.u64()?,
            lock_by: r.u64()?,
            confirmations_c1: r.u32()?,
            confirmations_c2: r.u32()?,
            taker_ltr_pk: r.pk()?,
            maker_ltr_pk: r.pk()?,
            taker_eth: r.array()?,
            maker_eth: r.array()?,
            lataris_root: r.array()?,
        };
        r.end()?;
        Ok(t)
    }

    /// The LTR amount (C1 when the taker sells LTR, else C2), in units.
    pub fn ltr_amount(&self) -> Result<u64> {
        let a = match self.pair.direction {
            EvmDirection::SellLtr => self.amount_c1,
            EvmDirection::BuyLtr => self.amount_c2,
        };
        u64::try_from(a).map_err(|_| SwapError::Range("an LTR amount above 2^64".into()))
    }

    /// The Ethereum amount (wei or token base units).
    pub const fn evm_amount(&self) -> u128 {
        match self.pair.direction {
            EvmDirection::SellLtr => self.amount_c2,
            EvmDirection::BuyLtr => self.amount_c1,
        }
    }

    /// The refund time of the lock on `chain`.
    pub const fn lock_time_on(&self, chain: ChainId) -> u64 {
        if matches!(chain, ChainId::Lataris) == matches!(self.pair.direction, EvmDirection::SellLtr)
        {
            self.t1
        } else {
            self.t2
        }
    }

    /// Whether the taker locks on Ethereum.
    pub const fn taker_locks_eth(&self) -> bool {
        matches!(self.pair.direction, EvmDirection::BuyLtr)
    }

    /// The Lataris tree.
    pub fn lataris_tree(&self, rules: &dyn TreeRules) -> Result<SwapTree> {
        let t = self.lock_time_on(ChainId::Lataris);
        if t < u64::from(LOCKTIME_THRESHOLD) {
            return Err(SwapError::Refused(
                "a Lataris refund time must be a Unix time".into(),
            ));
        }
        match self.pair.direction {
            EvmDirection::SellLtr => SwapTree::sells_ltr(
                rules,
                &self.taker_ltr_pk,
                &self.maker_ltr_pk,
                &self.hash_lock,
                t,
            ),
            EvmDirection::BuyLtr => SwapTree::buys_ltr(
                rules,
                &self.taker_ltr_pk,
                &self.maker_ltr_pk,
                &self.hash_lock,
                t,
            ),
        }
    }

    /// The Ethereum lock with `memo` (the taker's: the 78-byte memo; the maker's: empty).
    pub fn eth_lock(&self, memo: &[u8]) -> LockParams {
        let (amount, recipient, refund_to, timelock) = match self.pair.direction {
            EvmDirection::SellLtr => (self.amount_c2, self.taker_eth, self.maker_eth, self.t2),
            EvmDirection::BuyLtr => (self.amount_c1, self.maker_eth, self.taker_eth, self.t1),
        };
        LockParams {
            token: self.token,
            amount,
            recipient,
            refund_to,
            hash_lock: self.hash_lock,
            timelock,
            memo_hash: memo_hash(memo),
        }
    }

    /// Fill `lataris_root` from the other fields (the maker).
    pub fn seal_locks(&mut self, rules: &dyn TreeRules) -> Result<()> {
        self.lataris_root = self.lataris_tree(rules)?.root.to_bytes();
        Ok(())
    }

    /// Refuse terms whose Lataris lock does not rebuild, whose amounts are zero or do not fit,
    /// or whose times do not fit the memo.
    pub fn rebuild_check(&self, rules: &dyn TreeRules) -> Result<()> {
        if self.amount_c1 == 0 || self.amount_c2 == 0 {
            return Err(SwapError::Refused("a zero amount".into()));
        }
        self.ltr_amount()?;
        if self.lataris_tree(rules)?.root.to_bytes() != self.lataris_root {
            return Err(SwapError::Refused(
                "the Lataris lock does not rebuild from its three leaves".into(),
            ));
        }
        if u32::try_from(self.t1).is_err() || u32::try_from(self.t2).is_err() {
            return Err(SwapError::Refused(
                "a lock time does not fit the memo".into(),
            ));
        }
        if self.taker_eth == ZERO_ADDRESS || self.maker_eth == ZERO_ADDRESS {
            return Err(SwapError::Refused("a zero Ethereum address".into()));
        }
        Ok(())
    }
}

/// What the taker asked for, to check the maker's terms against.
#[derive(Clone, Debug)]
pub struct EvmTakerExpectation {
    /// The quote accepted.
    pub quote: EvmQuote,
    /// The taker's hash lock.
    pub hash_lock: [u8; 32],
    /// The taker's Lataris key.
    pub taker_ltr_pk: PublicKey,
    /// The taker's swap address.
    pub taker_eth: Address,
}

/// Refuse terms that are not what the taker asked for, not on the pinned deployment, or whose
/// locks do not rebuild.
pub fn check_evm_terms_for_taker(
    terms: &EvmTerms,
    want: &EvmTakerExpectation,
    rules: &dyn TreeRules,
    deployment: &Deployment,
) -> Result<()> {
    let q = &want.quote;
    let same = terms.swap_id == q.quote_id
        && terms.lataris == q.lataris
        && terms.chain_id == q.chain_id
        && terms.contract == q.contract
        && terms.pair == q.pair
        && terms.amount_c1 == q.amount_c1
        && terms.amount_c2 == q.amount_c2
        && terms.hash_lock == want.hash_lock
        && terms.taker_ltr_pk == want.taker_ltr_pk
        && terms.taker_eth == want.taker_eth;
    if !same {
        return Err(SwapError::Refused(
            "the terms are not the quote accepted".into(),
        ));
    }
    if terms.chain_id != deployment.network.chain_id() || terms.contract != deployment.contract {
        return Err(SwapError::Refused(
            "the terms name another SwapLock deployment".into(),
        ));
    }
    if terms.token != deployment.token(terms.pair.asset)? {
        return Err(SwapError::Refused("the terms name another token".into()));
    }
    if terms.fund_by >= terms.lock_by {
        return Err(SwapError::Refused(
            "fund_by must come before lock_by".into(),
        ));
    }
    terms.rebuild_check(rules)
}

/// K of `chain` in Ethereum-pair terms on these networks: Lataris by its network, Ethereum by
/// the chain id's (`None` for a chain id no deployment uses).
pub fn evm_confirmations(chain: ChainId, lataris: Network, chain_id: u64) -> Option<u32> {
    match chain {
        ChainId::Lataris => Some(crate::timeouts::confirmations(
            ChainId::Lataris,
            crate::net::SwapNetworks {
                lataris,
                bitcoin: crate::net::BtcNetwork::Regtest,
            },
        )),
        ChainId::Ethereum => crate::eth::EvmNetwork::from_chain_id(chain_id)
            .map(crate::eth::EvmNetwork::confirmations),
        ChainId::Bitcoin => None,
    }
}

/// The taker's bounds on signed Ethereum-pair terms at acceptance, from its own view of both
/// chains and its clock (as [`crate::timeouts::bounded`] for the Bitcoin pairs): on each chain
/// `T_c − MTP_c,max ≤ D_c + 1 h` (and T fits the memo's 32 bits); each lock's confirmations
/// exactly the network's K; `fund_by` at most 10 minutes and `lock_by` at most 30 minutes ahead
/// (plus the clock tolerance), and `lock_by − fund_by` at most 30 minutes. Without them a maker
/// could sign a refund time decades away and never lock, freezing the taker's coins.
pub fn bounded_evm(terms: &EvmTerms, v: &Views) -> std::result::Result<(), Refusal> {
    use crate::engine::{FUND_BY_SECS, LOCK_BY_SECS};
    let (c1, c2) = (terms.pair.direction.c1(), terms.pair.direction.c2());
    let too_far = |t: u64, mtp: u64, d: u64| {
        u32::try_from(t).is_err() || t.saturating_sub(mtp) > d.saturating_add(TERMS_SLACK)
    };
    if too_far(terms.t1, v.c1.mtp_max, TIMEOUTS_EVM.d1) {
        return Err(Refusal::TooFar(c1));
    }
    if too_far(terms.t2, v.c2.mtp_max, TIMEOUTS_EVM.d2) {
        return Err(Refusal::TooFar(c2));
    }
    if Some(terms.confirmations_c1) != evm_confirmations(c1, terms.lataris, terms.chain_id) {
        return Err(Refusal::Confirmations(c1));
    }
    if Some(terms.confirmations_c2) != evm_confirmations(c2, terms.lataris, terms.chain_id) {
        return Err(Refusal::Confirmations(c2));
    }
    let fund_max = v
        .now
        .saturating_add(FUND_BY_SECS)
        .saturating_add(CLOCK_SKEW);
    let lock_max = v
        .now
        .saturating_add(LOCK_BY_SECS)
        .saturating_add(CLOCK_SKEW);
    if terms.fund_by > fund_max
        || terms.lock_by > lock_max
        || terms.lock_by.saturating_sub(terms.fund_by) > LOCK_BY_SECS
    {
        return Err(Refusal::Deadline);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::eth::contract::memo_hash;
    use crate::eth::{Deployment, EvmNetwork};
    use crate::lataris::SpecTreeRules;
    use crate::terms::tests::ltr_key;

    pub(crate) fn deployment() -> Deployment {
        Deployment {
            network: EvmNetwork::Anvil,
            contract: [0xcc; 20],
            code_hash: [1; 32],
            tokens: vec![(Asset::Usdc, [0xdd; 20])],
        }
    }

    fn tip(h: u64) -> ChainTip {
        ChainTip {
            height: h,
            hash: [3; 32],
            time: 1_800_000_000,
            mtp: 1_799_999_000,
        }
    }

    pub(crate) fn quote(pair: EvmPair) -> EvmQuote {
        EvmQuote {
            quote_id: [4; 16],
            lataris: Network::Regtest,
            chain_id: 31_337,
            contract: [0xcc; 20],
            pair,
            amount_c1: 1_000_000_000,
            amount_c2: 5_000_000,
            expires: 1_800_000_060,
            lataris_tip: tip(10),
            eth_tip: tip(200),
        }
    }

    pub(crate) fn terms(pair: EvmPair) -> EvmTerms {
        let q = quote(pair);
        let mut t = EvmTerms {
            swap_id: q.quote_id,
            lataris: q.lataris,
            chain_id: q.chain_id,
            contract: q.contract,
            pair,
            token: deployment().token(pair.asset).unwrap(),
            amount_c1: q.amount_c1,
            amount_c2: q.amount_c2,
            hash_lock: [9; 32],
            t1: 1_800_025_200,
            t2: 1_800_010_800,
            fund_by: 1_800_000_600,
            lock_by: 1_800_001_800,
            confirmations_c1: 1,
            confirmations_c2: 2,
            taker_ltr_pk: ltr_key(1).public_key(),
            maker_ltr_pk: ltr_key(2).public_key(),
            taker_eth: [0x11; 20],
            maker_eth: [0x22; 20],
            lataris_root: [0; 32],
        };
        t.seal_locks(&SpecTreeRules).unwrap();
        t
    }

    fn pairs() -> Vec<EvmPair> {
        let mut v = Vec::new();
        for asset in [Asset::Eth, Asset::Usdc] {
            for direction in [EvmDirection::SellLtr, EvmDirection::BuyLtr] {
                v.push(EvmPair { asset, direction });
            }
        }
        v
    }

    fn want(pair: EvmPair) -> EvmTakerExpectation {
        EvmTakerExpectation {
            quote: quote(pair),
            hash_lock: [9; 32],
            taker_ltr_pk: ltr_key(1).public_key(),
            taker_eth: [0x11; 20],
        }
    }

    #[test]
    fn evm_terms_round_trip() {
        for p in pairs() {
            let q = quote(p);
            assert_eq!(EvmQuote::decode(&q.encode()).unwrap(), q);
            let t = terms(p);
            let b = t.encode();
            assert_eq!(EvmTerms::decode(&b).unwrap(), t);
            let mut long = b.clone();
            long.push(0);
            assert!(EvmTerms::decode(&long).is_err());
            assert!(EvmTerms::decode(&b[..b.len() - 1]).is_err());
            assert!(EvmQuote::decode(&b).is_err(), "terms are not a quote");
        }
    }

    #[test]
    fn evm_type_bytes_differ_from_bitcoin() {
        let p = pairs()[0];
        let t = terms(p).encode();
        let q = quote(p).encode();
        assert_eq!((t[0], q[0]), (TYPE_EVM_TERMS, TYPE_EVM_QUOTE));
        assert!(crate::terms::Terms::decode(&t).is_err());
        assert!(crate::terms::Quote::decode(&q).is_err());
        let btc = crate::terms::tests::terms(crate::terms::Direction::SellLtrForBtc).encode();
        assert!(EvmTerms::decode(&btc).is_err());
    }

    #[test]
    fn eth_lock_follows_direction() {
        let t = terms(EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::SellLtr,
        });
        assert_eq!(t.pair.direction.c1(), ChainId::Lataris);
        let l = t.eth_lock(&[]);
        assert_eq!(l.token, [0; 20]);
        assert_eq!(l.amount, t.amount_c2);
        assert_eq!((l.recipient, l.refund_to), (t.taker_eth, t.maker_eth));
        assert_eq!(l.timelock, t.t2);
        assert_eq!(l.memo_hash, memo_hash(&[]));
        assert_eq!(t.ltr_amount().unwrap(), 1_000_000_000);
        assert_eq!(t.lock_time_on(ChainId::Lataris), t.t1);
        let t = terms(EvmPair {
            asset: Asset::Usdc,
            direction: EvmDirection::BuyLtr,
        });
        assert_eq!(t.pair.direction.c1(), ChainId::Ethereum);
        let l = t.eth_lock(&[7; 78]);
        assert_eq!(l.token, [0xdd; 20]);
        assert_eq!(l.amount, t.amount_c1);
        assert_eq!((l.recipient, l.refund_to), (t.maker_eth, t.taker_eth));
        assert_eq!(l.timelock, t.t1);
        assert_eq!(l.memo_hash, memo_hash(&[7; 78]));
        assert_eq!(t.ltr_amount().unwrap(), 5_000_000);
        assert_eq!(t.lock_time_on(ChainId::Lataris), t.t2);
        let tree = t.lataris_tree(&SpecTreeRules).unwrap();
        assert_eq!(tree.root.to_bytes(), t.lataris_root);
        assert_eq!(tree.maker.spec.absolute, t.t2);
    }

    #[test]
    fn taker_rejects_bad_evm_terms() {
        let r = SpecTreeRules;
        let d = deployment();
        for p in pairs() {
            let good = terms(p);
            check_evm_terms_for_taker(&good, &want(p), &r, &d).unwrap();
            let mut t = good.clone();
            t.lataris_root[0] ^= 1;
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "hidden leaf"
            );
            let mut t = good.clone();
            t.contract = [0xee; 20];
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "contract"
            );
            let mut t = good.clone();
            t.token = [0xee; 20];
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "token"
            );
            let mut t = good.clone();
            t.amount_c2 -= 1;
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "amount"
            );
            let mut t = good.clone();
            t.hash_lock = [8; 32];
            t.seal_locks(&r).unwrap();
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "hash lock"
            );
            let mut t = good.clone();
            t.taker_eth = [0x33; 20];
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "not my address"
            );
            let mut t = good.clone();
            t.maker_eth = [0; 20];
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "zero address"
            );
            let mut t = good.clone();
            t.fund_by = t.lock_by;
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "deadlines"
            );
            let mut t = good.clone();
            t.chain_id = 1;
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "chain"
            );
            let mut t = good.clone();
            t.t1 = u64::from(u32::MAX) + 1;
            t.seal_locks(&r).unwrap_or(());
            assert!(
                check_evm_terms_for_taker(&t, &want(p), &r, &d).is_err(),
                "memo range"
            );
        }
    }

    #[test]
    fn ltr_amount_must_fit_u64() {
        let mut t = terms(EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::SellLtr,
        });
        t.amount_c1 = u128::from(u64::MAX) + 1;
        assert!(t.ltr_amount().is_err());
        assert!(t.rebuild_check(&SpecTreeRules).is_err());
    }

    #[test]
    fn evm_timeouts_are_the_designs() {
        assert_eq!(
            TIMEOUTS_EVM,
            Timeouts {
                d1: 7 * 3_600,
                m: 4 * 3_600,
                d2: 3 * 3_600,
                r: 3_600
            }
        );
    }

    fn views(lataris_mtp: u64, eth_mtp: u64, now: u64) -> Views {
        let view = |chain: ChainId, mtp: u64| crate::chain::TipView {
            chain,
            height_min: 10,
            height_max: 10,
            mtp_min: mtp,
            mtp_max: mtp,
            time_oldest: mtp,
            time_newest: mtp,
            sources: 2,
        };
        Views {
            now,
            c1: view(ChainId::Lataris, lataris_mtp),
            c2: view(ChainId::Ethereum, eth_mtp),
            fresh_c1: 600,
            fresh_c2: 300,
        }
    }

    #[test]
    fn taker_bounds_signed_evm_terms() {
        const T0: u64 = 1_800_000_000;
        let pair = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::SellLtr,
        };
        let v = views(T0, T0, T0);
        let good = terms(pair);
        assert_eq!(bounded_evm(&good, &v), Ok(()));
        // A refund time the maker pushed past D + 1 h, or past the memo's 32 bits.
        let mut t = good.clone();
        t.t1 = T0 + 7 * HOUR + HOUR + 1;
        assert_eq!(bounded_evm(&t, &v), Err(Refusal::TooFar(ChainId::Lataris)));
        let mut t = good.clone();
        t.t2 = u64::from(u32::MAX) + 1;
        assert_eq!(bounded_evm(&t, &v), Err(Refusal::TooFar(ChainId::Ethereum)));
        // Confirmations other than the networks' K (Lataris regtest 1, anvil 2).
        let mut t = good.clone();
        t.confirmations_c2 = 1;
        assert_eq!(
            bounded_evm(&t, &v),
            Err(Refusal::Confirmations(ChainId::Ethereum))
        );
        let mut t = good.clone();
        t.confirmations_c1 = 0;
        assert_eq!(
            bounded_evm(&t, &v),
            Err(Refusal::Confirmations(ChainId::Lataris))
        );
        // Deadlines too late, or too far apart.
        let mut t = good.clone();
        t.lock_by = T0 + 1_800 + 600 + 1;
        assert_eq!(bounded_evm(&t, &v), Err(Refusal::Deadline));
        let mut t = good.clone();
        t.fund_by = T0 + 600 + 600 + 1;
        assert_eq!(bounded_evm(&t, &v), Err(Refusal::Deadline));
        let mut t = good;
        t.fund_by = T0;
        t.lock_by = T0 + 1_801;
        assert_eq!(bounded_evm(&t, &v), Err(Refusal::Deadline));
    }
}
