//! A share chain over a made-up main header tree, mined with the test stand-in for RandomX (`SHA256d`).

#![allow(
    dead_code,
    unreachable_pub,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

use std::collections::HashMap;

use ltr_consensus::pow::{PowHasher, hash_meets_target, target_from_compact};
use ltr_consensus::testkit::Sha256dPow;
use ltr_crypto::sha256;
use ltr_p2pool::chain::Template;
use ltr_p2pool::{
    Accepted, ChainParams, MainParent, MainView, PayoutLock, Rejection, Share, ShareChain, ShareId,
};
use ltr_primitives::BlockHash;

/// The first share's time in these tests.
pub const T0: u64 = 1_800_000_000;
/// The clock: far after every test chain.
pub const NOW: u64 = 2_000_000_000;
/// Main bits harder than the share target, so shares are not blocks unless a test says so.
pub const MAIN_BITS: u32 = 0x1D00_FFFF;

/// The share chain's parameters with a target of about two hashes, so tests mine at once.
pub fn easy(window: u32) -> ChainParams {
    let mut p = ChainParams::testnet();
    p.floor_bits = 0x207F_FFFF;
    p.genesis_bits = 0x207F_FFFF;
    p.window = window;
    p
}

/// The subsidy after every main block of these tests, the test network's first.
pub const SUBSIDY: u64 = 500_000_000;

pub fn lock(i: u16) -> PayoutLock {
    let mut program = [0u8; 32];
    program[..2].copy_from_slice(&i.to_le_bytes());
    PayoutLock::new(1, program).unwrap()
}

pub fn main_id(height: u32) -> BlockHash {
    BlockHash(sha256(&[&b"main"[..], &height.to_le_bytes()].concat()))
}

/// A made-up main header tree: header `main_id(h)` at height `h`.
#[derive(Default)]
pub struct Main {
    pub headers: HashMap<BlockHash, MainParent>,
}

impl Main {
    pub fn up_to(top: u32, child_bits: u32) -> Self {
        let mut m = Self::default();
        for h in 0..=top {
            m.headers.insert(
                main_id(h),
                MainParent {
                    height: h,
                    mtp: T0 - 1_000,
                    child_bits,
                    child_seed: BlockHash::ZERO,
                    child_subsidy: SUBSIDY,
                    after_start: true,
                },
            );
        }
        m
    }
}

impl MainView for Main {
    fn main_parent(&self, id: &BlockHash) -> Option<MainParent> {
        self.headers.get(id).copied()
    }
}

/// Search nonces until the share's id meets its share target under `SHA256d`.
pub fn mine(share: &mut Share) {
    let target = target_from_compact(share.data.share_bits).unwrap();
    while !hash_meets_target(&share.id(), target) {
        share.header.nonce += 1;
    }
}

/// Search nonces until the share is a main block.
pub fn mine_block(share: &mut Share) {
    let target = target_from_compact(share.header.bits).unwrap();
    while !hash_meets_target(&share.id(), target) {
        share.header.nonce += 1;
    }
}

/// Search nonces with a given engine and key.
pub fn mine_with(share: &mut Share, pow: &dyn PowHasher, seed: &BlockHash) {
    let target = target_from_compact(share.data.share_bits).unwrap();
    while !hash_meets_target(&pow.hash(seed, &share.header.to_bytes()).unwrap(), target) {
        share.header.nonce += 1;
    }
}

pub struct H {
    pub chain: ShareChain,
    pub main: Main,
    pub pow: Sha256dPow,
}

impl H {
    pub fn new(params: ChainParams) -> Self {
        Self::with_main(params, Main::up_to(1_000, MAIN_BITS))
    }

    pub fn with_main(params: ChainParams, main: Main) -> Self {
        let genesis = ltr_consensus::params(ltr_primitives::Network::Devnet).genesis_hash;
        Self {
            chain: ShareChain::new(params, &genesis),
            main,
            pow: Sha256dPow,
        }
    }

    pub fn genesis(&self) -> ShareId {
        *self.chain.chain_id()
    }

    /// A template on `parent` at main height `main_h`, paying `payout`, at time `time`.
    pub fn template(
        &self,
        parent: ShareId,
        main_h: u32,
        payout: PayoutLock,
        time: u64,
    ) -> Template {
        Template {
            parent,
            main_parent: main_id(main_h),
            main: self
                .main
                .main_parent(&main_id(main_h))
                .expect("main header"),
            payout,
            uncles: Vec::new(),
            time,
            coinbase_value: SUBSIDY,
            extranonce: vec![0; 8],
            txs: Vec::new(),
        }
    }

    /// Build and mine a share.
    pub fn make(&mut self, t: &Template) -> Share {
        let (mut s, _) = self.chain.build(t).expect("build");
        mine(&mut s);
        s
    }

    pub fn add(&mut self, s: Share) -> Result<Accepted, Rejection> {
        self.chain.accept(s, &self.main, &self.pow, NOW)
    }

    /// Build, mine and accept a share on `parent` with `uncles`; returns its id.
    pub fn child(&mut self, parent: ShareId, payout: PayoutLock, uncles: Vec<ShareId>) -> ShareId {
        let h = self.chain.height(&parent).unwrap() + 1;
        let mut t = self.template(parent, 10, payout, T0 + 10 * h);
        t.uncles = uncles;
        let s = self.make(&t);
        self.add(s).expect("accepted").id
    }

    /// A main line of `n` shares on `parent`, each paying `lock(first + i)`.
    pub fn line(&mut self, parent: ShareId, n: u16, first: u16) -> Vec<ShareId> {
        let mut out = Vec::new();
        let mut p = parent;
        for i in 0..n {
            p = self.child(p, lock(first + i), Vec::new());
            out.push(p);
        }
        out
    }
}
