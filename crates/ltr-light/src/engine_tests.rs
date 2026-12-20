//! The engine against simulated peers serving a synthetic regtest chain: honest ones, liars of
//! several kinds, silent ones, and ones without filters.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ltr_consensus::testkit::{TestKey, coinbase, finalize, mine, spend};
use ltr_crypto::Hash256;
use ltr_p2p::wire::{
    FilterRange, Inv, InvKind, Message, PROTOCOL_VERSION, SERVICE_FILTERS, Version,
};
use ltr_primitives::filter::{BASIC, build, elements, filter_hash};
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, Encode, Network, OutPoint, OutputLock, Transaction,
    TxOut, Wtxid,
};

use super::*;
use crate::cfheaders::chain as fh_chain;

const NET: Network = Network::Regtest;

fn params() -> &'static Params {
    ltr_consensus::params(NET)
}

fn lock(n: u8) -> OutputLock {
    TestKey::new(n).lock()
}

fn enc(n: u8) -> Vec<u8> {
    lock(n).encode()
}

fn addr(id: PeerId) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], u16::try_from(id).unwrap()))
}

/// A chain of blocks from genesis with their true filters.
struct SimChain {
    blocks: Vec<Block>,
    spent: Vec<Vec<OutputLock>>,
    by_hash: HashMap<BlockHash, u32>,
}

impl SimChain {
    fn hash(&self, h: u32) -> BlockHash {
        self.blocks[h as usize].hash()
    }

    fn tip(&self) -> u32 {
        u32::try_from(self.blocks.len() - 1).unwrap()
    }

    fn headers(&self, from: u32, to: u32) -> Vec<BlockHeader> {
        (from..=to)
            .map(|h| self.blocks[h as usize].header)
            .collect()
    }

    fn filter(&self, h: u32) -> Vec<u8> {
        let b = &self.blocks[h as usize];
        build(&b.hash(), &elements(b, &self.spent[h as usize]))
    }

    /// Its blocks up to `tip`.
    fn prefix(&self, tip: u32) -> Self {
        let blocks = self.blocks[..=tip as usize].to_vec();
        let by_hash = blocks
            .iter()
            .zip(0u32..)
            .map(|(b, h)| (b.hash(), h))
            .collect();
        Self {
            blocks,
            spent: self.spent[..=tip as usize].to_vec(),
            by_hash,
        }
    }
}

/// What a chain's blocks hold beyond a coinbase to key `tag`.
#[derive(Default, Clone)]
struct Spec {
    /// Extra coinbase outputs, by height.
    pays: Vec<(u32, OutputLock)>,
    /// A transaction spending block 1's coinbase at this height.
    spend_at: Option<u32>,
}

/// `base`'s blocks up to `fork`, then new blocks up to `tip`.
fn grow(base: Option<&SimChain>, fork: u32, tip: u32, spec: &Spec, tag: u8) -> SimChain {
    let mut blocks = vec![params().genesis.clone()];
    let mut spent = vec![Vec::new()];
    if let Some(b) = base {
        blocks = b.blocks[..=fork as usize].to_vec();
        spent = b.spent[..=fork as usize].to_vec();
    }
    for h in (fork + 1)..=tip {
        let parent = blocks[h as usize - 1].header;
        let mut outs = vec![TxOut {
            value: params().subsidy(h),
            lock: lock(tag),
        }];
        if h == 1 {
            // An output for `spend_at` to spend, under a lock no block creates again.
            outs.push(TxOut {
                value: Amount::ZERO,
                lock: lock(61),
            });
        }
        for (at, l) in &spec.pays {
            if *at == h {
                outs.push(TxOut {
                    value: Amount::ZERO,
                    lock: l.clone(),
                });
            }
        }
        let mut txs = vec![coinbase(h, outs, &[tag])];
        let mut s = Vec::new();
        if spec.spend_at == Some(h) {
            let one = &blocks[1];
            txs.push(spend(
                &[OutPoint::new(one.txs[0].txid(), 1)],
                vec![TestKey::new(60).out(1)],
            ));
            s.push(lock(61));
        }
        let mut b = Block {
            header: BlockHeader {
                version: 1,
                prev_hash: parent.hash(),
                merkle_root: Hash256::ZERO,
                witness_root: Hash256::ZERO,
                time: parent.time + 600,
                bits: params().pow_limit_bits,
                nonce: 0,
            },
            txs,
        };
        finalize(&mut b);
        mine(&mut b);
        blocks.push(b);
        spent.push(s);
    }
    let by_hash = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.hash(), u32::try_from(i).unwrap()))
        .collect();
    SimChain {
        blocks,
        spent,
        by_hash,
    }
}

fn chain(tip: u32, spec: &Spec) -> Arc<SimChain> {
    Arc::new(grow(None, 0, tip, spec, 1))
}

/// How a simulated peer lies about filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lie {
    /// Honest.
    None,
    /// From this height on, its filter headers commit to filters it does not have.
    WrongHashesFrom(u32),
    /// At this height, a filter without the coinbase's lock, consistently.
    Implausible(u32),
    /// At this height, the filter without the spent lock, consistently: plausible.
    Alternative(u32),
    /// Its checkpoint at this height is wrong; everything else it serves is true.
    Checkpoint(u32),
}

/// How a simulated peer lies about a block it is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockLie {
    /// The block's header with other transactions: its merkle root does not match.
    WrongTxs,
    /// Another block, whose hash is not on the header chain.
    Other,
    /// From this height on, `notfound`.
    NotFound,
    /// From this height on, no answer.
    Silent,
}

#[allow(clippy::struct_excessive_bools)] // independent switches of one simulated peer
struct SimPeer {
    chain: Arc<SimChain>,
    lie: Lie,
    /// At this height, the block it serves is not the one asked for.
    block_lie: Option<(u32, BlockLie)>,
    filters: bool,
    silent_cf: bool,
    relay_invs: bool,
    hold: bool,
    held: Vec<Message>,
    mempool: BTreeMap<Wtxid, Transaction>,
    sent: Vec<Message>,
    /// The height its `version` claims, when not its chain's.
    claims: Option<u32>,
    /// The clock its `version` carries.
    time: u64,
}

impl SimPeer {
    fn honest(chain: &Arc<SimChain>) -> Self {
        Self {
            chain: Arc::clone(chain),
            lie: Lie::None,
            block_lie: None,
            filters: true,
            silent_cf: false,
            relay_invs: true,
            hold: false,
            held: Vec::new(),
            mempool: BTreeMap::new(),
            sent: Vec::new(),
            claims: None,
            time: 0,
        }
    }

    fn lying(chain: &Arc<SimChain>, lie: Lie) -> Self {
        Self {
            lie,
            ..Self::honest(chain)
        }
    }

    fn version(&self) -> Version {
        Version {
            protocol: PROTOCOL_VERSION,
            services: 1 | if self.filters { SERVICE_FILTERS } else { 0 },
            time: self.time,
            receiver: addr(1),
            listen_port: 0,
            nonce: 7,
            user_agent: "/sim/".into(),
            start_height: self.claims.unwrap_or(self.chain.tip()),
            relay: true,
        }
    }

    fn served_filter(&self, h: u32) -> Vec<u8> {
        let b = &self.chain.blocks[h as usize];
        match self.lie {
            Lie::Implausible(at) if at == h => {
                let mut els = elements(b, &self.chain.spent[h as usize]);
                let cb = b.txs[0].outputs[0].lock.encode();
                els.retain(|e| *e != cb);
                els.push(enc(99));
                els.sort_unstable();
                build(&b.hash(), &els)
            }
            Lie::Alternative(at) if at == h => build(&b.hash(), &elements(b, &[])),
            _ => self.chain.filter(h),
        }
    }

    fn served_hash(&self, h: u32) -> Hash256 {
        match self.lie {
            Lie::WrongHashesFrom(from) if h >= from => filter_hash(&h.to_le_bytes()),
            _ => filter_hash(&self.served_filter(h)),
        }
    }

    /// Its `cfcheckpt` answer up to `stop`.
    fn served_checkpoints(&self, stop: u32) -> Vec<Hash256> {
        let fh = self.served_headers(stop);
        (1..=stop / 1_000)
            .map(|k| match self.lie {
                Lie::Checkpoint(at) if at == k * 1_000 => filter_hash(b"not this"),
                _ => fh[(k * 1_000) as usize],
            })
            .collect()
    }

    fn served_headers(&self, to: u32) -> Vec<Hash256> {
        let hashes: Vec<Hash256> = (0..=to).map(|h| self.served_hash(h)).collect();
        fh_chain(Hash256::ZERO, &hashes)
    }

    /// The block it serves at `h`.
    fn served_block(&self, h: u32) -> Block {
        let mut b = self.chain.blocks[h as usize].clone();
        match self.block_lie {
            Some((at, BlockLie::WrongTxs)) if at == h => b.txs.push(some_tx(77)),
            Some((at, BlockLie::Other)) if at == h => {
                b.header.nonce = b.header.nonce.wrapping_add(1);
            }
            _ => {}
        }
        b
    }

    /// The answer to a request for the block at `h` (`inv`), if any.
    fn answer_block(&self, h: u32, inv: &Inv) -> Option<Message> {
        match self.block_lie {
            Some((at, BlockLie::NotFound)) if h >= at => Some(Message::NotFound(vec![*inv])),
            Some((at, BlockLie::Silent)) if h >= at => None,
            _ => Some(Message::Block(Box::new(self.served_block(h)))),
        }
    }

    /// The answers to `msg`, and whether the peer hangs up.
    fn answer(&mut self, msg: &Message) -> (Vec<Message>, bool) {
        let c = Arc::clone(&self.chain);
        let height = |h: &BlockHash| c.by_hash.get(h).copied();
        match msg {
            Message::Ping(n) => (vec![Message::Pong(*n)], false),
            Message::GetHeaders { locator, .. } => {
                let fork = locator.iter().find_map(&height).unwrap_or(0);
                let to = c.tip().min(fork + 2_000);
                let hs = if fork < to {
                    c.headers(fork + 1, to)
                } else {
                    vec![]
                };
                (vec![Message::Headers(hs)], false)
            }
            Message::GetCFCheckpt { stop, .. }
            | Message::GetCFHeaders(FilterRange { stop, .. })
            | Message::GetCFilters(FilterRange { stop, .. })
                if !self.filters =>
            {
                let _ = stop;
                (vec![], true)
            }
            Message::GetCFCheckpt { .. } | Message::GetCFHeaders(_) | Message::GetCFilters(_)
                if self.silent_cf =>
            {
                (vec![], false)
            }
            Message::GetCFCheckpt { stop, .. } => {
                let Some(s) = height(stop) else {
                    return (vec![], false);
                };
                let headers = self.served_checkpoints(s);
                (
                    vec![Message::CFCheckpt {
                        filter_type: BASIC,
                        stop: *stop,
                        headers,
                    }],
                    false,
                )
            }
            Message::GetCFHeaders(r) => {
                let Some(s) = height(&r.stop) else {
                    return (vec![], false);
                };
                let fh = self.served_headers(s);
                let previous = r
                    .start
                    .checked_sub(1)
                    .map_or(Hash256::ZERO, |p| fh[p as usize]);
                let hashes = (r.start..=s).map(|h| self.served_hash(h)).collect();
                (
                    vec![Message::CFHeaders {
                        filter_type: BASIC,
                        stop: r.stop,
                        previous,
                        hashes,
                    }],
                    false,
                )
            }
            Message::GetCFilters(r) => {
                let Some(s) = height(&r.stop) else {
                    return (vec![], false);
                };
                let out = (r.start..=s)
                    .map(|h| Message::CFilter {
                        filter_type: BASIC,
                        block: c.hash(h),
                        filter: self.served_filter(h),
                    })
                    .collect();
                (out, false)
            }
            Message::GetData(invs) => {
                let mut out = Vec::new();
                for i in invs {
                    match i.kind {
                        InvKind::Block => {
                            if let Some(h) = height(&BlockHash(i.hash)) {
                                out.extend(self.answer_block(h, i));
                            }
                        }
                        InvKind::Tx => match self.mempool.get(&Wtxid(i.hash)) {
                            Some(t) => out.push(Message::Tx(Box::new(t.clone()))),
                            None => out.push(Message::NotFound(vec![*i])),
                        },
                        _ => {}
                    }
                }
                (out, false)
            }
            Message::Tx(t) => {
                self.mempool.insert(t.wtxid(), (**t).clone());
                (vec![], false)
            }
            _ => (vec![], false),
        }
    }
}

struct Sim {
    engine: Engine,
    peers: BTreeMap<PeerId, SimPeer>,
    now: Clock,
    disconnected: Vec<(PeerId, String)>,
    /// Every dial, with the identity the driver would require of it ([`Engine::pin_of`] right
    /// after the input that asked for it, as the driver reads it).
    dialled: Vec<(SocketAddr, Option<Fingerprint>)>,
    _dir: tempfile::TempDir,
}

impl Sim {
    fn new(tweak: impl FnOnce(&mut LightConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = LightConfig::new(NET, dir.path());
        cfg.dns_seeds.clear();
        cfg.fixed_seeds.clear();
        cfg.request_timeout = Duration::from_secs(5);
        tweak(&mut cfg);
        Self {
            engine: Engine::new(cfg).unwrap(),
            peers: BTreeMap::new(),
            now: Clock {
                unix: ltr_consensus::params::TEST_GENESIS_TIME + 600 * 5_000,
                ms: 1_000,
            },
            disconnected: Vec::new(),
            dialled: Vec::new(),
            _dir: dir,
        }
    }

    fn add(&mut self, id: PeerId, peer: SimPeer) {
        let version = peer.version();
        self.peers.insert(id, peer);
        self.feed(Input::Connected {
            id,
            addr: addr(id),
            version,
            authenticated: false,
        });
    }

    /// [`Sim::add`] at `at` instead of the loopback address of `id`.
    fn add_at(&mut self, id: PeerId, at: SocketAddr, peer: SimPeer) {
        let version = peer.version();
        self.peers.insert(id, peer);
        self.feed(Input::Connected {
            id,
            addr: at,
            version,
            authenticated: false,
        });
    }

    fn feed(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        let mut steps = 0u32;
        while let Some(i) = queue.pop_front() {
            // An engine and peers that keep answering each other forever fail here, fast.
            steps += 1;
            assert!(steps < 200_000, "the simulation does not settle");
            let outs = self.engine.handle(i, self.now);
            for a in dials(&outs) {
                self.dialled.push((a, self.engine.pin_of(&a)));
            }
            for o in outs {
                match o {
                    Output::Send { id, msg } => {
                        let Some(p) = self.peers.get_mut(&id) else {
                            continue;
                        };
                        p.sent.push(msg.clone());
                        let (replies, hang_up) = p.answer(&msg);
                        if p.hold {
                            p.held.extend(replies);
                        } else {
                            queue.extend(replies.into_iter().map(|msg| Input::Message { id, msg }));
                        }
                        if hang_up {
                            self.peers.remove(&id);
                            self.disconnected.push((id, "hung up".into()));
                            queue.push_back(Input::Disconnected { id });
                        }
                        if let Message::Tx(t) = &msg {
                            // The network relays it: every other peer gets it, and those that
                            // announce transactions announce it.
                            for (other, q) in &mut self.peers {
                                if *other != id
                                    && q.mempool.insert(t.wtxid(), (**t).clone()).is_none()
                                    && q.relay_invs
                                {
                                    queue.push_back(Input::Message {
                                        id: *other,
                                        msg: Message::Inv(vec![Inv {
                                            kind: InvKind::Tx,
                                            hash: t.wtxid().0,
                                        }]),
                                    });
                                }
                            }
                        }
                    }
                    Output::Disconnect { id, reason } => {
                        if self.peers.remove(&id).is_some() {
                            self.disconnected.push((id, reason));
                            queue.push_back(Input::Disconnected { id });
                        }
                    }
                    Output::Dial(_) => {}
                }
            }
        }
    }

    fn release(&mut self, id: PeerId) {
        let p = self.peers.get_mut(&id).unwrap();
        p.hold = false;
        let held = std::mem::take(&mut p.held);
        for msg in held {
            self.feed(Input::Message { id, msg });
        }
    }

    fn tick(&mut self, secs: u64) {
        self.now.unix += secs;
        self.now.ms += secs * 1_000;
        self.feed(Input::Tick);
    }

    fn settle(&mut self) {
        for _ in 0..40 {
            self.tick(1);
        }
    }

    fn banned(&self, id: PeerId) -> bool {
        self.engine.is_banned(&addr(id))
    }

    fn status(&self) -> Status {
        self.engine.status()
    }
}

fn tip_height(s: &Status) -> Option<u32> {
    s.tip.map(|t| t.height)
}

#[test]
fn syncs_headers_and_cross_checked_filters_to_the_tip() {
    let c = chain(
        2_500,
        &Spec {
            pays: vec![(5, lock(10)), (1_500, lock(10)), (2_400, lock(11))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10), enc(11)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(tip_height(&st), Some(2_500));
    assert_eq!(st.tip.unwrap().hash, c.hash(2_500));
    assert_eq!(st.filter_headers, Some(2_500));
    assert_eq!(st.decided, Some(2_500));
    assert_eq!((st.peers, st.filter_peers), (2, 2));
    for h in [5, 1_500, 2_400] {
        assert!(sim.engine.is_matched(h), "height {h}");
        assert_eq!(sim.engine.block(h).unwrap().hash(), c.hash(h));
    }
    assert!(!sim.engine.is_matched(6));
    assert!(
        sim.engine.block(6).is_none(),
        "non-matching blocks are not fetched"
    );
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
    for id in [1, 2] {
        assert!(
            sim.peers[&id]
                .sent
                .iter()
                .any(|m| matches!(m, Message::GetCFCheckpt { .. })),
            "checkpoints are asked of every filter peer"
        );
    }
}

#[test]
fn a_liar_outvoted_by_two_honest_peers_is_dropped() {
    let c = chain(
        2_500,
        &Spec {
            pays: vec![(1_300, lock(10))],
            spend_at: Some(1_300),
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    // All three connect before any has sent its headers, so the rounds ask all three.
    for (id, p) in [
        (1, SimPeer::honest(&c)),
        (2, SimPeer::honest(&c)),
        (3, SimPeer::lying(&c, Lie::Alternative(1_300))),
    ] {
        sim.add(id, SimPeer { hold: true, ..p });
    }
    for id in [1, 2, 3] {
        sim.release(id);
    }
    sim.settle();
    // The liar's filter at 1,300 is plausible, so only the vote settles it: the side outvoted
    // is dropped, not banned (it might have been the honest one).
    assert!(!sim.peers.contains_key(&3), "{:?}", sim.disconnected);
    assert!(!sim.banned(1) && !sim.banned(2) && !sim.banned(3));
    let st = sim.status();
    assert_eq!(st.filter_headers, Some(2_500));
    assert_eq!(st.decided, Some(2_500));
    assert!(sim.engine.is_matched(1_300));
}

#[test]
fn a_liar_whose_filter_misses_its_claim_is_banned_one_to_one() {
    let c = chain(2_500, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::WrongHashesFrom(1_200)));
    sim.settle();
    assert!(sim.banned(3), "{:?}", sim.disconnected);
    assert!(!sim.banned(1));
    // One filter peer is not enough to go on: the agreed part is kept.
    let st = sim.status();
    assert_eq!(st.filter_headers, Some(1_199));
    assert_eq!(st.conflict, None);
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(sim.status().filter_headers, Some(2_500));
}

#[test]
fn an_implausible_filter_loses_one_to_one() {
    let c = chain(600, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Implausible(300)));
    sim.settle();
    assert!(sim.banned(3), "{:?}", sim.disconnected);
    assert!(!sim.banned(1));
    assert_eq!(sim.status().filter_headers, Some(299));
}

#[test]
fn a_plausible_tie_is_an_unresolved_conflict_until_a_third_peer_breaks_it() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    // Without block mode the scan waits at the conflict.
    let mut sim = Sim::new(|cfg| cfg.block_scan = false);
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, Some(300));
    assert_eq!(st.filter_headers, Some(299), "the agreed part is kept");
    assert_eq!(
        st.decided,
        Some(299),
        "nothing past the conflict is scanned"
    );
    assert!(!sim.engine.is_matched(400));
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, None);
    assert!(!sim.peers.contains_key(&3), "outvoted and dropped");
    assert_eq!(st.decided, Some(600));
    assert!(sim.engine.is_matched(400));
}

#[test]
fn an_unsettled_conflict_hands_the_scan_to_blocks_until_a_third_peer_settles_it() {
    let a = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let b = Arc::new(grow(
        Some(&a),
        600,
        640,
        &Spec {
            pays: vec![(620, lock(10))],
            spend_at: None,
        },
        1,
    ));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&a));
    sim.add(3, SimPeer::lying(&a, Lie::Alternative(300)));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, Some(300));
    assert_eq!(st.filter_headers, Some(299), "the agreed part is kept");
    assert_eq!(st.scan, ScanMode::Blocks, "the cross-check cannot be made");
    assert_eq!(st.decided, Some(600), "the scan goes on from whole blocks");
    for h in 300..=600 {
        assert!(sim.engine.scan.is_whole(h), "{h} was decided by its block");
    }
    assert!(
        sim.engine.is_matched(300),
        "the spend the liar hid is found"
    );
    assert!(sim.engine.is_matched(400));
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
    // A third group settles it: back to filters, from where blocks left the scan.
    sim.add(2, SimPeer::honest(&a));
    let st = sim.status();
    assert_eq!(st.conflict, None, "at once");
    assert_eq!(st.scan, ScanMode::Filters);
    assert!(!sim.peers.contains_key(&3), "outvoted and dropped");
    for id in [1, 2] {
        sim.peers.get_mut(&id).unwrap().chain = Arc::clone(&b);
        sim.feed(Input::Message {
            id,
            msg: Message::Headers(b.headers(601, 640)),
        });
    }
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, None);
    assert_eq!(st.scan, ScanMode::Filters);
    assert_eq!(st.filter_headers, Some(640));
    assert_eq!(st.decided, Some(640));
    for h in 601..=640 {
        assert!(
            !sim.engine.scan.is_whole(h),
            "{h} was decided by its filter"
        );
    }
    assert!(sim.engine.is_matched(620));
}

#[test]
fn a_liar_reconnecting_does_not_end_the_tie_a_new_network_group_does() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    sim.settle();
    assert_eq!(sim.status().conflict, Some(300));
    assert_eq!(sim.status().scan, ScanMode::Blocks);
    // The liar comes back from the same network group, again and again.
    for id in 5..8 {
        let gone = if id == 5 { 3 } else { id - 1 };
        disconnect(&mut sim, gone);
        sim.add_at(id, addr(3), SimPeer::lying(&c, Lie::Alternative(300)));
        sim.tick(1);
        assert!(matches!(sim.engine.round, Round::Conflict { .. }), "{id}");
        assert_eq!(sim.status().scan, ScanMode::Blocks, "{id}");
    }
    sim.settle();
    assert_eq!(sim.status().conflict, Some(300));
    assert_eq!(sim.status().decided, Some(600));
    // A filter peer from another group ends it.
    sim.add(2, SimPeer::honest(&c));
    assert!(!matches!(sim.engine.round, Round::Conflict { .. }));
    assert_eq!(sim.status().scan, ScanMode::Filters);
    sim.settle();
    assert_eq!(sim.status().conflict, None);
    assert_eq!(sim.status().filter_headers, Some(600));
}

#[test]
fn a_peer_of_a_new_group_that_could_not_take_part_ends_the_tie_once_it_has_the_tip() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let short = Arc::new(SimChain::prefix(&c, 250));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    // Honest, in a third group, connected before the tie but without block 300 yet: it cannot
    // take part in the round at 300.
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&short));
    sim.tick(1);
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    sim.settle();
    assert_eq!(sim.status().conflict, Some(300));
    assert!(sim.peers.contains_key(&2), "{:?}", sim.disconnected);
    assert!(matches!(sim.engine.round, Round::Conflict { .. }));
    // It learns of the rest of the chain: the tie ends and the vote settles it.
    sim.peers.get_mut(&2).unwrap().chain = Arc::clone(&c);
    sim.feed(Input::Message {
        id: 2,
        msg: Message::Headers(c.headers(251, 600)),
    });
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, None);
    assert!(!sim.peers.contains_key(&3), "outvoted and dropped");
    assert_eq!(st.filter_headers, Some(600));
    assert_eq!(st.scan, ScanMode::Filters);
}

/// The `getcfheaders` messages `id` was sent.
fn cfheaders_asks(sim: &Sim, id: PeerId) -> usize {
    sim.peers[&id]
        .sent
        .iter()
        .filter(|m| matches!(m, Message::GetCFHeaders(_)))
        .count()
}

#[test]
fn a_peer_of_a_new_group_short_of_the_tip_neither_restarts_the_tie_nor_holds_the_scan() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    // Honest, in a third group, with the block the tie is about but not the tip: a round to the
    // tip cannot ask it.
    let short = Arc::new(SimChain::prefix(&c, 450));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&short));
    sim.tick(1);
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, Some(300));
    assert!(matches!(sim.engine.round, Round::Conflict { .. }));
    assert_eq!(st.scan, ScanMode::Blocks, "the tie holds the cross-check");
    assert_eq!(st.decided, Some(600), "the scan goes on from whole blocks");
    assert!(sim.engine.is_matched(300));
    assert!(sim.engine.is_matched(400));
    let asked = cfheaders_asks(&sim, 1);
    sim.settle();
    assert_eq!(cfheaders_asks(&sim, 1), asked, "no round runs again");
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
    // Once it has the tip it takes part: the vote settles it.
    sim.peers.get_mut(&2).unwrap().chain = Arc::clone(&c);
    sim.feed(Input::Message {
        id: 2,
        msg: Message::Headers(c.headers(451, 600)),
    });
    sim.settle();
    let st = sim.status();
    assert_eq!(st.conflict, None);
    assert!(!sim.peers.contains_key(&3), "outvoted and dropped");
    assert_eq!(st.filter_headers, Some(600));
    assert_eq!(st.scan, ScanMode::Filters);
}

#[test]
fn a_mute_filter_peer_of_a_new_group_does_not_hold_the_scan_at_a_tie() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    assert_eq!(sim.status().conflict, Some(300));
    // In a third group, with the tip, it never answers about filters; dropped for that, it is
    // dialled again.
    let mute = || SimPeer {
        silent_cf: true,
        ..SimPeer::honest(&c)
    };
    let mut id = 10;
    sim.add_at(id, addr(2), mute());
    for _ in 0..120 {
        sim.tick(1);
        if !sim.peers.contains_key(&id) {
            id += 1;
            sim.add_at(id, addr(2), mute());
        }
    }
    assert!(id > 10, "it was dropped and came back");
    let st = sim.status();
    assert_eq!(st.conflict, Some(300));
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.decided, Some(600), "the scan goes on from whole blocks");
    assert!(sim.engine.is_matched(400));
}

#[test]
fn a_filter_peer_of_a_new_group_hanging_up_mid_round_does_not_hold_the_scan_at_a_tie() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    assert_eq!(sim.status().conflict, Some(300));
    // In a third group, with the tip: it starts a round, never answers, hangs up and comes back.
    for id in 10..70 {
        sim.add_at(
            id,
            addr(2),
            SimPeer {
                silent_cf: true,
                ..SimPeer::honest(&c)
            },
        );
        disconnect(&mut sim, id);
        sim.tick(1);
        sim.tick(1);
    }
    let st = sim.status();
    assert_eq!(st.conflict, Some(300));
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.decided, Some(600), "the scan goes on from whole blocks");
}

#[test]
fn a_reorganisation_above_a_tie_keeps_the_tie_and_block_mode() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let b = Arc::new(grow(Some(&c), 590, 612, &Spec::default(), 2));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Alternative(300)));
    for _ in 0..20 {
        sim.tick(1);
    }
    assert_eq!(sim.status().scan, ScanMode::Blocks);
    // Both move to a heavier chain that forks at 590, above the tie at 300.
    let mut seen = Vec::new();
    for id in [1, 3] {
        sim.peers.get_mut(&id).unwrap().chain = Arc::clone(&b);
        sim.feed(Input::Message {
            id,
            msg: Message::Headers(b.headers(591, 612)),
        });
        seen.push(sim.status().scan);
    }
    for _ in 0..20 {
        sim.tick(1);
        seen.push(sim.status().scan);
    }
    let st = sim.status();
    assert!(seen.iter().all(|m| *m == ScanMode::Blocks), "{seen:?}");
    assert_eq!(st.reorgs, 1);
    assert_eq!(st.conflict, Some(300));
    assert_eq!(tip_height(&st), Some(612));
    assert_eq!(st.decided, Some(612));
}

#[test]
fn a_conflict_that_can_be_settled_never_hands_the_scan_to_blocks() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    // A majority of network groups settles it; the block settles an impossible filter.
    for liar in [Lie::Alternative(300), Lie::Implausible(300)] {
        let mut sim = Sim::new(|_| {});
        sim.feed(Input::Watch(vec![enc(10)]));
        // All three connect before any has sent its headers, so the rounds ask all three.
        for (id, p) in [
            (1, SimPeer::honest(&c)),
            (2, SimPeer::honest(&c)),
            (3, SimPeer::lying(&c, liar)),
        ] {
            sim.add(id, SimPeer { hold: true, ..p });
        }
        for id in [1, 2, 3] {
            sim.release(id);
        }
        for _ in 0..60 {
            sim.tick(1);
            assert_ne!(sim.status().scan, ScanMode::Blocks, "{liar:?}");
        }
        let st = sim.status();
        assert_eq!(st.conflict, None, "{liar:?}");
        assert_eq!(st.decided, Some(600), "{liar:?}");
        assert!(
            !sim.peers.contains_key(&3),
            "{liar:?}: {:?}",
            sim.disconnected
        );
        assert!((0..=600).all(|h| !sim.engine.scan.is_whole(h)), "{liar:?}");
    }
    // With the tie, a liar's filter that the block shows impossible is settled too.
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(3, SimPeer::lying(&c, Lie::Implausible(300)));
    for _ in 0..60 {
        sim.tick(1);
        if sim.peers.contains_key(&3) {
            assert_ne!(sim.status().scan, ScanMode::Blocks);
        }
    }
    assert!(sim.banned(3));
}

#[test]
fn a_silent_peer_is_dropped_from_the_round_not_banned() {
    let c = chain(1_500, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    let mut silent = SimPeer::honest(&c);
    silent.silent_cf = true;
    sim.add(3, silent);
    sim.settle();
    assert_eq!(sim.status().filter_headers, Some(1_500));
    assert!(!sim.banned(3));
}

#[test]
fn stale_cfheaders_after_a_reorg_are_ignored() {
    let a = chain(600, &Spec::default());
    let b = Arc::new(grow(Some(&a), 550, 620, &Spec::default(), 2));
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&a));
    assert_eq!(tip_height(&sim.status()), Some(600));
    // Peer 1's answers to the compare round are held back; peer 2 answers at once.
    sim.peers.get_mut(&1).unwrap().hold = true;
    sim.add(2, SimPeer::honest(&a));
    assert!(
        sim.peers[&1]
            .held
            .iter()
            .any(|m| matches!(m, Message::CFHeaders { .. }))
    );
    // Peer 2 moves to a longer chain forking at 550 and announces it.
    sim.peers.get_mut(&2).unwrap().chain = Arc::clone(&b);
    sim.feed(Input::Message {
        id: 2,
        msg: Message::Headers(b.headers(551, 620)),
    });
    assert_eq!(sim.status().tip.unwrap().hash, b.hash(620));
    assert_eq!(sim.status().reorgs, 1);
    // The answer about the old chain arrives late: ignored, no ban.
    sim.release(1);
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
    sim.peers.get_mut(&1).unwrap().chain = Arc::clone(&b);
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(b.headers(551, 620)),
    });
    sim.settle();
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
    assert_eq!(sim.status().filter_headers, Some(620));
}

#[test]
fn a_peer_without_filters_is_never_asked_for_them() {
    let c = chain(50, &Spec::default());
    let mut sim = Sim::new(|_| {});
    let mut plain = SimPeer::honest(&c);
    plain.filters = false;
    sim.add(4, plain);
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(50));
    assert!(sim.peers.contains_key(&4), "still connected");
    assert!(!sim.peers[&4].sent.iter().any(|m| matches!(
        m,
        Message::GetCFCheckpt { .. } | Message::GetCFHeaders(_) | Message::GetCFilters(_)
    )));
}

fn some_tx(n: u8) -> Transaction {
    spend(
        &[OutPoint::new(Txid(Hash256::from_bytes([n; 32])), 0)],
        vec![TestKey::new(n).out(5)],
    )
}

fn sent_tx(sim: &Sim, id: PeerId) -> bool {
    sim.peers[&id]
        .sent
        .iter()
        .any(|m| matches!(m, Message::Tx(_)))
}

#[test]
fn with_two_peers_one_is_sent_the_transaction_and_the_other_confirms() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    let tx = some_tx(3);
    sim.feed(Input::Broadcast(Box::new(tx.clone())));
    let st = sim.engine.broadcast_state(&tx.wtxid()).unwrap();
    assert_eq!(st.sent_to, 1);
    assert_eq!(st.txid, tx.txid());
    let other = if sent_tx(&sim, 1) { 2 } else { 1 };
    assert!(!sent_tx(&sim, other));
    assert_eq!(st.confirmed_by, Some(addr(other)));
}

#[test]
fn with_three_peers_two_are_sent_and_the_third_confirms() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|_| {});
    for id in 1..=3 {
        sim.add(id, SimPeer::honest(&c));
    }
    let tx = some_tx(4);
    sim.feed(Input::Broadcast(Box::new(tx.clone())));
    let st = sim.engine.broadcast_state(&tx.wtxid()).unwrap();
    assert_eq!(st.sent_to, 2);
    let silent: Vec<PeerId> = (1..=3).filter(|id| !sent_tx(&sim, *id)).collect();
    assert_eq!(silent.len(), 1);
    assert_eq!(st.confirmed_by, Some(addr(silent[0])));
    assert_eq!(sim.engine.unmined(), vec![tx]);
}

/// A swap's stuck claim or refund is sent again to every connected peer, not only the two a first
/// send reaches (docs/SWAPS.md, "Fees of the Lataris side").
#[test]
fn a_rebroadcast_goes_to_every_peer_at_once() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|_| {});
    for id in 1..=4 {
        sim.add(id, SimPeer::honest(&c));
    }
    let tx = some_tx(6);
    sim.feed(Input::Broadcast(Box::new(tx.clone())));
    assert_eq!(sim.engine.broadcast_state(&tx.wtxid()).unwrap().sent_to, 2);
    for id in 1..=4 {
        sim.peers.get_mut(&id).unwrap().sent.clear();
    }
    sim.feed(Input::Rebroadcast(Box::new(tx.clone())));
    for id in 1..=4 {
        assert!(sent_tx(&sim, id), "peer {id}");
    }
    assert_eq!(sim.engine.broadcast_state(&tx.wtxid()).unwrap().sent_to, 4);
    // One never sent before is sent to every peer as well.
    let fresh = some_tx(7);
    for id in 1..=4 {
        sim.peers.get_mut(&id).unwrap().sent.clear();
    }
    sim.feed(Input::Rebroadcast(Box::new(fresh.clone())));
    assert!((1..=4).all(|id| sent_tx(&sim, id)));
    assert_eq!(
        sim.engine.broadcast_state(&fresh.wtxid()).unwrap().sent_to,
        4
    );
}

#[test]
fn without_announcements_a_probe_of_another_peer_confirms() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.confirm_probe = Duration::from_secs(10));
    for id in 1..=3 {
        let mut p = SimPeer::honest(&c);
        p.relay_invs = false;
        sim.add(id, p);
    }
    let tx = some_tx(5);
    sim.feed(Input::Broadcast(Box::new(tx.clone())));
    assert_eq!(
        sim.engine
            .broadcast_state(&tx.wtxid())
            .unwrap()
            .confirmed_by,
        None
    );
    sim.tick(11);
    let st = sim.engine.broadcast_state(&tx.wtxid()).unwrap();
    let third = (1..=3).find(|id| !sent_tx(&sim, *id)).unwrap();
    assert!(
        sim.peers[&third]
            .sent
            .iter()
            .any(|m| matches!(m, Message::GetData(_)))
    );
    assert_eq!(st.confirmed_by, Some(addr(third)));
}

#[test]
fn a_reorg_across_non_matching_blocks_rescans_the_new_ones() {
    let a = chain(
        40,
        &Spec {
            pays: vec![(10, lock(10))],
            spend_at: None,
        },
    );
    let b = Arc::new(grow(
        Some(&a),
        20,
        45,
        &Spec {
            pays: vec![(44, lock(10))],
            spend_at: None,
        },
        2,
    ));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&a));
    sim.add(2, SimPeer::honest(&a));
    sim.settle();
    assert_eq!(sim.status().decided, Some(40));
    assert_eq!(sim.engine.hash_at(30), Some(a.hash(30)));
    for id in [1, 2] {
        sim.peers.get_mut(&id).unwrap().chain = Arc::clone(&b);
    }
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(b.headers(21, 45)),
    });
    sim.settle();
    let st = sim.status();
    assert_eq!(st.reorgs, 1);
    assert_eq!(st.tip.unwrap().hash, b.hash(45));
    assert_eq!(st.decided, Some(45));
    assert_eq!(sim.engine.hash_at(30), Some(b.hash(30)));
    assert!(sim.engine.is_matched(10));
    assert!(sim.engine.is_matched(44));
    assert_eq!(sim.engine.block(44).unwrap().hash(), b.hash(44));
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
}

#[test]
fn grown_locks_recheck_the_heights_already_scanned() {
    let c = chain(
        50,
        &Spec {
            pays: vec![(5, lock(10)), (30, lock(11))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(50));
    assert!(!sim.engine.is_matched(30));
    assert_eq!(sim.engine.take_late(), None);
    sim.feed(Input::Watch(vec![enc(10), enc(11)]));
    sim.settle();
    assert!(!sim.engine.rechecking());
    assert!(sim.engine.is_matched(30));
    assert_eq!(sim.engine.take_late(), Some(30));
    assert_eq!(sim.engine.block(30).unwrap().hash(), c.hash(30));
}

#[test]
fn an_invalid_header_bans_its_sender() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let mut bad = grow(Some(&c), 10, 11, &Spec::default(), 3).blocks[11].header;
    bad.bits = 0x207F_FFFE;
    let mut blk = Block {
        header: bad,
        txs: vec![],
    };
    mine(&mut blk);
    sim.feed(Input::Message {
        id: 2,
        msg: Message::Headers(vec![blk.header]),
    });
    assert!(sim.banned(2));
    assert!(!sim.banned(1));
    assert_eq!(tip_height(&sim.status()), Some(10));
}

#[test]
fn headers_the_engine_could_not_check_are_asked_for_again() {
    // Blocks 73 to 80 are keyed by block 64's id ([POW-2]), on a chain only this test makes (tag 98).
    let c = Arc::new(grow(None, 0, 80, &Spec::default(), 98));
    let key = c.hash(64);
    ltr_consensus::testkit::hold_key_busy(key, true);
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.tick(1);
    assert_eq!(
        tip_height(&sim.status()),
        Some(0),
        "nothing is kept from a batch whose window could not be checked"
    );
    ltr_consensus::testkit::hold_key_busy(key, false);
    sim.settle();
    assert_eq!(
        tip_height(&sim.status()),
        Some(80),
        "the headers are asked for again"
    );
    assert!(!sim.banned(1));
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
}

#[test]
fn a_header_that_failed_is_refused_unchecked_when_sent_again_and_its_sender_banned() {
    // Blocks 73 to 82 are keyed by block 64's id ([POW-2]), on a chain only this test makes (tag 97).
    let c = Arc::new(grow(None, 0, 80, &Spec::default(), 97));
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(tip_height(&sim.status()), Some(80));
    // Two headers on the tip, the second without proof of work: in the window, so it is checked.
    let ext = grow(Some(&c), 80, 82, &Spec::default(), 5);
    let mut bad = ext.blocks[82].header;
    let target = ltr_consensus::pow::target_from_compact(bad.bits).unwrap();
    while ltr_consensus::pow::hash_meets_target(bad.hash().as_hash(), target) {
        bad.nonce += 1;
    }
    let batch = vec![ext.blocks[81].header, bad];
    sim.add(2, SimPeer::honest(&c));
    sim.feed(Input::Message {
        id: 2,
        msg: Message::Headers(batch.clone()),
    });
    assert!(sim.banned(2));
    // Sent again by another peer while the engine could hash nothing under the batch's key: refused and banned
    // all the same, so no RandomX was asked for (a check would have been "try again later", not a verdict).
    let key = c.hash(64);
    ltr_consensus::testkit::hold_key_busy(key, true);
    sim.add(3, SimPeer::honest(&c));
    sim.feed(Input::Message {
        id: 3,
        msg: Message::Headers(batch),
    });
    let banned = sim.banned(3);
    ltr_consensus::testkit::hold_key_busy(key, false);
    assert!(banned, "{:?}", sim.disconnected);
    // A header built on the failed one is refused as well.
    let mut on_bad = Block {
        header: BlockHeader {
            prev_hash: bad.hash(),
            time: bad.time + 600,
            ..bad
        },
        txs: vec![],
    };
    mine(&mut on_bad);
    sim.add(4, SimPeer::honest(&c));
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(vec![on_bad.header]),
    });
    assert!(sim.banned(4), "{:?}", sim.disconnected);
    assert!(!sim.banned(1));
    assert_eq!(tip_height(&sim.status()), Some(80));
}

#[test]
fn headers_that_never_connect_drop_the_peer_without_a_ban() {
    let c = chain(10, &Spec::default());
    let other = grow(None, 0, 20, &Spec::default(), 7);
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    // Headers of another chain, from its middle: their parent is unknown here. Its answers to
    // the client's `getheaders` are held back, so nothing in between connects.
    sim.peers.get_mut(&2).unwrap().hold = true;
    for _ in 0..=8 {
        assert!(sim.peers.contains_key(&2));
        sim.feed(Input::Message {
            id: 2,
            msg: Message::Headers(other.headers(15, 16)),
        });
    }
    assert!(!sim.peers.contains_key(&2), "dropped after 9 in a row");
    assert!(
        !sim.banned(2),
        "not banned: it may only be on another branch"
    );
    assert_eq!(tip_height(&sim.status()), Some(10));
}

#[test]
fn an_unconfirmed_broadcast_leaves_the_mempool_view_after_its_grace() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|_| {});
    // One peer: it is sent the transaction, and nobody else can confirm it.
    sim.add(1, SimPeer::honest(&c));
    let tx = some_tx(6);
    sim.feed(Input::Broadcast(Box::new(tx.clone())));
    let st = sim.engine.broadcast_state(&tx.wtxid()).unwrap();
    assert_eq!((st.sent_to, st.confirmed_by), (1, None));
    assert_eq!(sim.engine.unmined(), vec![tx.clone()], "pending for now");
    sim.tick(UNCONFIRMED_GRACE_SECS + 1);
    assert!(
        sim.engine.unmined().is_empty(),
        "nobody showed they have it"
    );
    assert!(sim.engine.broadcast_state(&tx.wtxid()).is_some());
}

#[test]
fn a_peer_contradicting_a_verified_checkpoint_is_banned_and_sync_goes_on() {
    let a = chain(1_500, &Spec::default());
    let b = Arc::new(grow(Some(&a), 1_500, 2_500, &Spec::default(), 1));
    let mut sim = Sim::new(|_| {});
    for id in 1..=3 {
        sim.add(id, SimPeer::honest(&a));
    }
    sim.settle();
    assert_eq!(sim.status().filter_headers, Some(1_500));
    // The chain grows past the next checkpoint; peer 3 now lies about the one at 1,000, which
    // the client verified already.
    for id in 1..=3 {
        sim.peers.get_mut(&id).unwrap().chain = Arc::clone(&b);
    }
    sim.peers.get_mut(&3).unwrap().lie = Lie::Checkpoint(1_000);
    for id in 1..=3 {
        sim.feed(Input::Message {
            id,
            msg: Message::Headers(b.headers(1_501, 2_500)),
        });
    }
    sim.settle();
    assert!(sim.banned(3), "{:?}", sim.disconnected);
    assert!(!sim.banned(1) && !sim.banned(2), "{:?}", sim.disconnected);
    assert_eq!(sim.status().filter_headers, Some(2_500), "never stuck");
}

fn routable(a: u8, b: u8, c: u8) -> SocketAddr {
    SocketAddr::from(([a, b, c, 1], 9_333))
}

fn gossip(list: impl IntoIterator<Item = SocketAddr>) -> Message {
    Message::Addr(
        list.into_iter()
            .map(|addr| ltr_p2p::wire::TimedAddr {
                time: 0,
                services: SERVICE_NETWORK,
                addr,
            })
            .collect(),
    )
}

fn dials(outs: &[Output]) -> Vec<SocketAddr> {
    outs.iter()
        .filter_map(|o| match o {
            Output::Dial(a) => Some(*a),
            _ => None,
        })
        .collect()
}

fn group16(a: &SocketAddr) -> (u8, u8) {
    match a.ip() {
        std::net::IpAddr::V4(v) => (v.octets()[0], v.octets()[1]),
        std::net::IpAddr::V6(_) => (0, 0),
    }
}

/// Handle `input`, then fail every dial it leads to (and those that follow) until none is left:
/// the network just changed and nothing answers.
fn handle_failing_dials(sim: &mut Sim, input: Input) {
    let mut outs = sim.engine.handle(input, sim.now);
    loop {
        let d = dials(&outs);
        if d.is_empty() {
            return;
        }
        outs = Vec::new();
        for addr in d {
            outs.extend(sim.engine.handle(Input::DialFailed { addr }, sim.now));
        }
    }
}

#[test]
fn one_peers_addr_flood_cannot_fill_the_table_or_the_dials() {
    let mut sim = Sim::new(|cfg| cfg.max_peers = 8);
    // Twenty addresses from the DNS seeds, each in a /16 of its own.
    let good: Vec<SocketAddr> = (0..20).map(|i| routable(20 + i, 1, 0)).collect();
    handle_failing_dials(&mut sim, Input::Addresses(good.clone()));
    // One connected peer floods: 5,000 addresses over twenty /16s, and some that are not
    // routable at all.
    sim.add(1, SimPeer::honest(&chain(5, &Spec::default())));
    for round in 0..5u16 {
        let list = (0..1_000u16).map(|i| {
            let n = round * 1_000 + i;
            routable(
                30,
                u8::try_from(n / 250).unwrap(),
                u8::try_from(n % 250).unwrap(),
            )
        });
        let msg = gossip(list);
        handle_failing_dials(&mut sim, Input::Message { id: 1, msg });
    }
    let msg = gossip([
        SocketAddr::from(([10, 0, 0, 1], 9_333)),
        SocketAddr::from(([192, 168, 1, 1], 9_333)),
        SocketAddr::from(([127, 0, 0, 9], 9_333)),
    ]);
    handle_failing_dials(&mut sim, Input::Message { id: 1, msg });
    for a in &good {
        assert!(sim.engine.addrs.contains(a), "{a} was pushed out");
    }
    let flood = sim
        .engine
        .addrs
        .iter()
        .filter(|a| group16(a).0 == 30)
        .count();
    assert!(flood <= 64, "one peer placed {flood} addresses");
    assert!(
        !sim.engine.addrs.iter().any(|a| match a.ip() {
            std::net::IpAddr::V4(v) => v.is_private() || v.is_loopback(),
            std::net::IpAddr::V6(_) => false,
        }),
        "non-routable gossip is refused"
    );
    // Once the retries are due, the dials spread over network groups and the seeds' addresses
    // get at least half of them.
    sim.now.ms += 10_000;
    sim.now.unix += 10;
    let picked = dials(&sim.engine.handle(Input::Tick, sim.now));
    assert_ne!(picked, Vec::<SocketAddr>::new());
    let groups: BTreeSet<(u8, u8)> = picked.iter().map(group16).collect();
    assert_eq!(groups.len(), picked.len(), "one dial per /16: {picked:?}");
    let honest = picked.iter().filter(|a| good.contains(a)).count();
    assert!(2 * honest >= picked.len(), "{picked:?}");
}

#[test]
fn a_ban_covers_the_peers_ip_on_any_port() {
    let c = chain(5, &Spec::default());
    let mut sim = Sim::new(|_| {});
    let peer = SimPeer::honest(&c);
    let version = peer.version();
    sim.peers.insert(9, peer);
    sim.feed(Input::Connected {
        id: 9,
        addr: routable(30, 1, 0),
        version,
        authenticated: false,
    });
    sim.engine.ban(9, "test");
    assert!(sim.engine.is_banned(&routable(30, 1, 0)));
    assert!(
        sim.engine
            .is_banned(&SocketAddr::from(([30, 1, 0, 1], 9_444)))
    );
    assert!(!sim.engine.is_banned(&routable(30, 1, 1)));
}

#[test]
fn two_sybils_in_one_network_cannot_outvote_an_honest_peer() {
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    // Two connections from one /16 agree on a plausible lie at 300; one honest peer elsewhere.
    let peers = [
        (1, routable(40, 1, 0), SimPeer::honest(&c)),
        (
            2,
            routable(30, 1, 0),
            SimPeer::lying(&c, Lie::Alternative(300)),
        ),
        (
            3,
            routable(30, 1, 1),
            SimPeer::lying(&c, Lie::Alternative(300)),
        ),
    ];
    for (id, at, p) in peers {
        sim.add_at(id, at, SimPeer { hold: true, ..p });
    }
    for id in [1, 2, 3] {
        sim.release(id);
    }
    sim.settle();
    assert!(!sim.banned(1), "{:?}", sim.disconnected);
    let st = sim.status();
    assert!(
        st.filter_headers.is_some_and(|h| h < 300),
        "the sybils' headers are not taken: {st:?}"
    );
}

#[test]
fn nothing_is_decided_below_the_minimum_chain_work() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.min_chain_work = ltr_consensus::pow::u256(u64::MAX));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.filter_headers, Some(20));
    assert_eq!(
        st.decided, None,
        "a chain this light is not shown to the wallet"
    );
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(20));
}

#[test]
fn a_broadcast_is_announced_again_until_it_is_mined() {
    let c = chain(10, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    let tx = some_tx(7);
    sim.feed(Input::Broadcast(Box::new(tx.clone())));
    assert!(
        sim.engine
            .broadcast_state(&tx.wtxid())
            .unwrap()
            .confirmed_by
            .is_some()
    );
    let wtxid = tx.wtxid();
    let sent = |sim: &Sim| -> usize {
        sim.peers
            .values()
            .map(|p| {
                p.sent
                    .iter()
                    .filter(|m| matches!(m, Message::Tx(t) if t.wtxid() == wtxid))
                    .count()
            })
            .sum()
    };
    let first = sent(&sim);
    // Ten minutes pass with the peers alive (they ping) and no block holding it: the
    // transaction may have left their mempools, so it is sent again.
    for _ in 0..11 {
        sim.tick(60);
        for id in [1, 2] {
            sim.feed(Input::Message {
                id,
                msg: Message::Ping(1),
            });
        }
    }
    assert!(sent(&sim) > first, "announced again");
}

// ---------------------------------------------------------------------------------------------
// Block mode: fewer filter peers than the cross-check needs
// ---------------------------------------------------------------------------------------------

/// A peer that serves blocks and no filters.
fn plain(chain: &Arc<SimChain>) -> SimPeer {
    SimPeer {
        filters: false,
        ..SimPeer::honest(chain)
    }
}

/// Whether `id` was asked for the block `hash`.
fn asked_block(sim: &Sim, id: PeerId, hash: BlockHash) -> bool {
    sim.peers[&id].sent.iter().any(|m| {
        matches!(m, Message::GetData(invs)
            if invs.iter().any(|i| i.kind == InvKind::Block && i.hash == hash.0))
    })
}

/// Whether `id` was asked anything about filters.
fn asked_filters(sim: &Sim, id: PeerId) -> bool {
    sim.peers[&id].sent.iter().any(|m| {
        matches!(
            m,
            Message::GetCFCheckpt { .. } | Message::GetCFHeaders(_) | Message::GetCFilters(_)
        )
    })
}

/// Whether `b` pays `l`.
fn pays(b: &Block, l: &OutputLock) -> bool {
    b.txs.iter().any(|t| t.outputs.iter().any(|o| o.lock == *l))
}

fn disconnect(sim: &mut Sim, id: PeerId) {
    sim.peers.remove(&id);
    sim.feed(Input::Disconnected { id });
}

#[test]
fn one_filter_peer_is_scanned_from_whole_blocks() {
    let c = chain(
        60,
        &Spec {
            pays: vec![(5, lock(10)), (42, lock(10))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.tick(1);
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::WaitingForFilterPeers, "{st:?}");
    assert_eq!(
        st.decided, None,
        "block mode waits a moment for more filter peers"
    );
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!((st.peers, st.filter_peers), (1, 1));
    assert_eq!(st.decided, Some(60));
    assert_eq!(
        st.filter_headers, None,
        "no filter header is taken from one peer"
    );
    assert!(!asked_filters(&sim, 1), "nor any filter");
    for h in 0..=60 {
        assert!(sim.engine.scan.is_whole(h), "{h}");
        assert!(sim.engine.is_matched(h), "{h}: the wallet reads it whole");
        assert_eq!(sim.engine.block(h).unwrap().hash(), c.hash(h), "{h}");
    }
    for h in [5, 42] {
        assert!(pays(&sim.engine.block(h).unwrap(), &lock(10)), "{h}");
    }
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
}

#[test]
fn with_no_filter_peer_one_block_peer_is_enough() {
    let c = chain(
        30,
        &Spec {
            pays: vec![(12, lock(10))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(4, plain(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!((st.peers, st.filter_peers), (1, 0));
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.decided, Some(30));
    assert!(pays(&sim.engine.block(12).unwrap(), &lock(10)));
    assert!(!asked_filters(&sim, 4));
}

#[test]
fn a_block_that_does_not_match_its_header_is_refused_and_its_peer_banned() {
    let c = chain(
        50,
        &Spec {
            pays: vec![(30, lock(10))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(
        4,
        SimPeer {
            block_lie: Some((30, BlockLie::WrongTxs)),
            ..plain(&c)
        },
    );
    sim.settle();
    assert!(
        sim.banned(4),
        "as a filter round bans a peer for a false block"
    );
    assert_eq!(
        sim.status().decided,
        Some(29),
        "nothing from the false block on"
    );
    assert!(!sim.engine.scan.is_whole(30));
    sim.add(5, plain(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.decided, Some(50));
    let b = sim.engine.block(30).unwrap();
    assert_eq!(b.hash(), c.hash(30));
    assert_eq!(
        b.txs.len(),
        c.blocks[30].txs.len(),
        "the true block, not the false one"
    );
    assert!(pays(&b, &lock(10)));
    assert!(!sim.banned(5));
}

#[test]
fn a_block_off_the_header_chain_is_never_taken() {
    let c = chain(50, &Spec::default());
    let mut sim = Sim::new(|_| {});
    sim.add(
        4,
        SimPeer {
            block_lie: Some((30, BlockLie::Other)),
            ..plain(&c)
        },
    );
    sim.settle();
    // As a filter round treats a block it did not ask for: ignored, and the peer that does
    // not deliver the one asked for is dropped, not banned.
    assert_eq!(sim.status().decided, Some(29));
    assert!(!sim.engine.scan.is_whole(30));
    assert!(!sim.banned(4));
    sim.add(5, plain(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(50));
    assert_eq!(sim.engine.block(30).unwrap().hash(), c.hash(30));
}

#[test]
fn a_filter_peer_leaving_mid_round_hands_the_scan_to_blocks_without_a_gap() {
    let a = chain(
        40,
        &Spec {
            pays: vec![(10, lock(10))],
            spend_at: None,
        },
    );
    let b = Arc::new(grow(
        Some(&a),
        40,
        80,
        &Spec {
            pays: vec![(60, lock(10))],
            spend_at: None,
        },
        1,
    ));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&a));
    sim.add(2, SimPeer::honest(&a));
    sim.settle();
    assert_eq!(sim.status().scan, ScanMode::Filters);
    assert_eq!(sim.status().decided, Some(40));
    // The chain grows; peer 2's answers to the round that follows are held back, and it leaves
    // while the round waits for them.
    for id in [1, 2] {
        sim.peers.get_mut(&id).unwrap().chain = Arc::clone(&b);
    }
    sim.peers.get_mut(&2).unwrap().hold = true;
    for id in [1, 2] {
        sim.feed(Input::Message {
            id,
            msg: Message::Headers(b.headers(41, 80)),
        });
    }
    assert!(
        sim.peers[&2]
            .held
            .iter()
            .any(|m| matches!(m, Message::CFHeaders { .. })),
        "a round is under way"
    );
    disconnect(&mut sim, 2);
    assert_eq!(sim.status().decided, Some(40), "nothing is decided at once");
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.decided, Some(80));
    assert_eq!(
        st.filter_headers,
        Some(40),
        "peer 1's answer alone was not taken"
    );
    for h in 0..=40 {
        assert!(
            !sim.engine.scan.is_whole(h),
            "{h} was decided by its filter"
        );
    }
    for h in 41..=80 {
        assert!(sim.engine.scan.is_whole(h), "{h}");
        assert!(
            asked_block(&sim, 1, b.hash(h)),
            "{h} was decided by its block"
        );
    }
    assert!(sim.engine.is_matched(10) && sim.engine.is_matched(60));
    assert!(pays(&sim.engine.block(60).unwrap(), &lock(10)));
}

#[test]
fn a_second_filter_peer_takes_the_scan_back_to_filters_where_blocks_left_it() {
    let a = chain(
        40,
        &Spec {
            pays: vec![(10, lock(10))],
            spend_at: None,
        },
    );
    let b = Arc::new(grow(
        Some(&a),
        40,
        80,
        &Spec {
            pays: vec![(60, lock(10))],
            spend_at: None,
        },
        1,
    ));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&a));
    sim.settle();
    assert_eq!(sim.status().scan, ScanMode::Blocks);
    assert_eq!(sim.status().decided, Some(40));
    sim.peers.get_mut(&1).unwrap().chain = Arc::clone(&b);
    sim.add(2, SimPeer::honest(&b));
    assert_eq!(sim.status().scan, ScanMode::Filters, "at once");
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(b.headers(41, 80)),
    });
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::Filters);
    assert_eq!(st.filter_headers, Some(80));
    assert_eq!(st.decided, Some(80));
    for h in 0..=40 {
        assert!(sim.engine.scan.is_whole(h), "{h} was decided by its block");
    }
    for h in 41..=80 {
        assert!(
            !sim.engine.scan.is_whole(h),
            "{h} was decided by its filter"
        );
    }
    assert!(sim.engine.is_matched(60));
    assert!(!sim.engine.is_matched(50));
    for id in [1, 2] {
        assert!(
            !asked_block(&sim, id, b.hash(50)),
            "filter mode fetches no other block"
        );
    }
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
}

/// The `getdata` messages `id` was sent for `hash`.
fn block_asks(sim: &Sim, id: PeerId, hash: BlockHash) -> usize {
    sim.peers[&id]
        .sent
        .iter()
        .filter(|m| {
            matches!(m, Message::GetData(invs)
                if invs.iter().any(|i| i.kind == InvKind::Block && i.hash == hash.0))
        })
        .count()
}

#[test]
fn a_block_peer_answering_notfound_is_not_asked_again_at_once() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.request_timeout = Duration::from_secs(30));
    sim.add(
        4,
        SimPeer {
            block_lie: Some((15, BlockLie::NotFound)),
            ..plain(&c)
        },
    );
    // A simulated minute and a half: block mode from 15 s on, then asked at most once a
    // request timeout (30 s).
    for _ in 0..90 {
        sim.tick(1);
    }
    assert_eq!(sim.status().scan, ScanMode::Blocks);
    assert_eq!(sim.status().decided, Some(14));
    let asks = block_asks(&sim, 4, c.hash(15));
    assert!((1..=3).contains(&asks), "{asks} requests");
    // The wallet's own requests do not hurry it either.
    for _ in 0..10 {
        sim.feed(Input::WantBlock(15));
    }
    assert_eq!(block_asks(&sim, 4, c.hash(15)), asks);
    assert!(sim.peers.contains_key(&4), "notfound is no offence");
}

#[test]
fn a_reorg_frees_the_slots_of_the_block_requests_it_drops() {
    let a = chain(40, &Spec::default());
    let b = Arc::new(grow(Some(&a), 20, 45, &Spec::default(), 2));
    let mut sim = Sim::new(|_| {});
    // It does not answer for blocks past 20, so their requests are in flight at the reorg.
    sim.add(
        4,
        SimPeer {
            block_lie: Some((21, BlockLie::Silent)),
            ..plain(&a)
        },
    );
    for _ in 0..20 {
        sim.tick(1);
    }
    assert_eq!(sim.status().decided, Some(20));
    let in_flight = |sim: &Sim| sim.engine.peers[&4].blocks_in_flight;
    let asked = |sim: &Sim| {
        sim.engine
            .fetch
            .values()
            .filter(|f| f.peer == Some(4))
            .count()
    };
    assert_eq!(in_flight(&sim), asked(&sim));
    assert!(in_flight(&sim) > 0);
    let p = sim.peers.get_mut(&4).unwrap();
    p.chain = Arc::clone(&b);
    p.block_lie = None;
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(b.headers(21, 45)),
    });
    assert_eq!(sim.status().reorgs, 1);
    assert_eq!(
        in_flight(&sim),
        asked(&sim),
        "no slot is held by a dropped request"
    );
    sim.settle();
    assert_eq!(in_flight(&sim), 0);
    assert_eq!(sim.status().decided, Some(45));
}

#[test]
fn a_reorg_in_block_mode_scans_the_new_blocks() {
    let a = chain(
        40,
        &Spec {
            pays: vec![(10, lock(10)), (30, lock(10))],
            spend_at: None,
        },
    );
    let b = Arc::new(grow(
        Some(&a),
        20,
        45,
        &Spec {
            pays: vec![(44, lock(10))],
            spend_at: None,
        },
        2,
    ));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(4, plain(&a));
    sim.settle();
    assert_eq!(sim.status().decided, Some(40));
    assert!(pays(&sim.engine.block(30).unwrap(), &lock(10)));
    sim.peers.get_mut(&4).unwrap().chain = Arc::clone(&b);
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(b.headers(21, 45)),
    });
    sim.settle();
    let st = sim.status();
    assert_eq!(st.reorgs, 1);
    assert_eq!(st.tip.unwrap().hash, b.hash(45));
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.decided, Some(45));
    for h in 21..=45 {
        assert_eq!(sim.engine.block(h).unwrap().hash(), b.hash(h), "{h}");
        assert!(sim.engine.scan.is_whole(h), "{h}");
    }
    assert!(
        !pays(&sim.engine.block(30).unwrap(), &lock(10)),
        "a's block 30 is gone"
    );
    assert!(pays(&sim.engine.block(44).unwrap(), &lock(10)));
    assert!(
        pays(&sim.engine.block(10).unwrap(), &lock(10)),
        "below the fork, kept"
    );
    assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
}

#[test]
fn a_heavier_chain_without_the_checkpoint_block_decides_nothing() {
    let a = chain(30, &Spec::default());
    // More work than `a`, forking below the checkpoint.
    let b = Arc::new(grow(Some(&a), 10, 60, &Spec::default(), 2));
    let cp = ScanCheckpoint {
        height: 20,
        hash: a.hash(20),
        work: U256::ZERO,
    };
    let mut sim = Sim::new(|cfg| cfg.scan_checkpoint = Some(cp));
    sim.add(4, plain(&b));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.tip.unwrap().hash, b.hash(60));
    assert_eq!(st.decided, None);
    assert_eq!(st.scan, ScanMode::WaitingForCheckpoint);
    assert!(
        !sim.peers[&4]
            .sent
            .iter()
            .any(|m| matches!(m, Message::GetData(_))),
        "no block is fetched for it"
    );
    // In filter mode as well.
    let mut sim = Sim::new(|cfg| cfg.scan_checkpoint = Some(cp));
    sim.add(1, SimPeer::honest(&b));
    sim.add(2, SimPeer::honest(&b));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.filter_headers, Some(60));
    assert_eq!(st.decided, None);
    assert_eq!(st.scan, ScanMode::WaitingForCheckpoint);
    // The chain holding the checkpoint block, with its work, is scanned.
    let mut sim = Sim::new(|cfg| cfg.scan_checkpoint = Some(cp));
    sim.add(4, plain(&a));
    sim.settle();
    assert_eq!(sim.status().scan, ScanMode::Blocks);
    assert_eq!(sim.status().decided, Some(30));
    // Holding the block is not enough without the work.
    let mut sim = Sim::new(|cfg| {
        cfg.scan_checkpoint = Some(ScanCheckpoint {
            work: ltr_consensus::pow::u256(u64::MAX),
            ..cp
        });
    });
    sim.add(4, plain(&a));
    sim.settle();
    assert_eq!(sim.status().decided, None);
    assert_eq!(sim.status().scan, ScanMode::WaitingForCheckpoint);
}

#[test]
fn main_has_its_own_scan_checkpoint_and_the_other_networks_none() {
    let cp = scan_checkpoint(Network::Main).unwrap();
    assert_eq!(cp.height, 640);
    assert_eq!(
        cp.hash.to_string(),
        "aeec757434c4a2c58dab2ff3489a7f4dd14f7b20f51aa63fc214aead2b4e66f7"
    );
    assert_eq!(cp.work, U256::from(0x064a_f806_u64));
    assert_eq!(scan_checkpoint(Network::Devnet), None);
    assert_eq!(scan_checkpoint(Network::Regtest), None);
    let dir = tempfile::tempdir().unwrap();
    let cfg = LightConfig::new(Network::Main, dir.path());
    assert_eq!(cfg.scan_checkpoint, Some(cp));
    assert!(cfg.block_scan);
    assert_eq!(cfg.min_filter_peers, 2);
}

#[test]
fn with_block_scan_off_one_filter_peer_decides_nothing() {
    let c = chain(
        30,
        &Spec {
            pays: vec![(5, lock(10))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|cfg| cfg.block_scan = false);
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(4, plain(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::WaitingForFilterPeers);
    assert_eq!(st.decided, None);
    for id in [1, 4] {
        assert!(
            !sim.peers[&id]
                .sent
                .iter()
                .any(|m| matches!(m, Message::GetData(_))),
            "{id}"
        );
    }
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::Filters);
    assert_eq!(st.decided, Some(30));
    assert!(!sim.engine.scan.is_whole(6));
}

#[test]
fn grown_locks_with_no_filter_peer_left_are_read_whole() {
    let c = chain(
        50,
        &Spec {
            pays: vec![(5, lock(10)), (30, lock(11))],
            spend_at: None,
        },
    );
    // Only the latest filter is kept: a re-check would need the others downloaded again.
    let mut sim = Sim::new(|cfg| cfg.filter_cache_bytes = 1);
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(50));
    disconnect(&mut sim, 1);
    disconnect(&mut sim, 2);
    sim.add(4, plain(&c));
    sim.feed(Input::Watch(vec![enc(10), enc(11)]));
    assert_eq!(sim.status().decided, None, "the re-check holds the scan");
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.decided, Some(50), "the wait ends without filters");
    assert!(!sim.engine.rechecking());
    assert_eq!(
        sim.engine.take_late(),
        Some(0),
        "the wallet reads again from 0"
    );
    assert!(sim.engine.is_matched(30));
    sim.feed(Input::WantBlock(30));
    assert!(pays(&sim.engine.block(30).unwrap(), &lock(11)));
}

#[test]
fn block_mode_runs_at_most_half_the_block_cache_ahead_of_a_reading_wallet() {
    let c = chain(60, &Spec::default());
    let size = c.blocks.iter().map(block_size).max().unwrap();
    let budget = size * 40;
    let mut sim = Sim::new(|cfg| cfg.block_cache_bytes = budget);
    sim.add(4, plain(&c));
    // A wallet that reads from the start, slowly.
    sim.feed(Input::WantBlock(0));
    for _ in 0..20 {
        sim.tick(1);
        sim.feed(Input::WantBlock(0));
    }
    let first = sim.status().decided.unwrap();
    assert!(first < 60, "it waits for the wallet at {first}");
    // The wallet reads every decided height in turn, as the light source does.
    for h in 0..=60 {
        for _ in 0..20 {
            if sim.status().decided >= Some(h) {
                break;
            }
            sim.tick(1);
        }
        assert!(sim.status().decided >= Some(h), "{h}");
        sim.feed(Input::WantBlock(h));
        assert_eq!(
            sim.engine.block(h).map(|b| b.hash()),
            Some(c.hash(h)),
            "{h}"
        );
        let ahead: usize = sim
            .engine
            .blocks
            .range(h + 1..)
            .map(|(_, b)| block_size(b))
            .sum();
        let most = budget / 2 + BLOCK_SCAN_AHEAD as usize * size;
        assert!(ahead <= most, "{h}: {ahead} bytes ahead");
    }
    assert_eq!(sim.status().decided, Some(60));
}

#[test]
fn a_wallet_that_reads_nothing_below_its_tip_never_holds_the_scan() {
    // After a restart the wallet asks for no block until the scan passes its own tip, far past
    // what the block cache holds.
    let c = chain(150, &Spec::default());
    let size = c.blocks.iter().map(block_size).max().unwrap();
    let budget = size * 8;
    let mut sim = Sim::new(|cfg| cfg.block_cache_bytes = budget);
    sim.add(4, plain(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(150));
    assert!(
        sim.engine.block_bytes <= budget,
        "the cache stays within its budget"
    );
    assert!(
        sim.engine.block(10).is_none(),
        "early blocks left the cache"
    );
    // The wallet's next height, and an early one (a rollback): fetched again, checked.
    for h in [141, 10] {
        sim.feed(Input::WantBlock(h));
        assert_eq!(
            sim.engine.block(h).map(|b| b.hash()),
            Some(c.hash(h)),
            "{h}"
        );
    }
    // A wallet that read a little and then stopped holds nothing back for long either.
    let mut sim = Sim::new(|cfg| cfg.block_cache_bytes = budget);
    sim.add(4, plain(&c));
    sim.feed(Input::WantBlock(0));
    sim.tick(1);
    sim.feed(Input::WantBlock(1));
    sim.settle();
    assert_eq!(sim.status().decided, Some(150));
}

#[test]
fn the_scan_starts_where_the_wallet_needs_it() {
    let c = chain(
        60,
        &Spec {
            pays: vec![(10, lock(10)), (50, lock(10))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::ScanFrom(41));
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(4, plain(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.scan_from, 41);
    assert_eq!(st.decided, Some(60));
    assert!(!asked_block(&sim, 4, c.hash(10)), "nothing below is read");
    assert!(asked_block(&sim, 4, c.hash(41)));
    assert!(!sim.engine.is_matched(10) && sim.engine.is_matched(50));
    // A start above the scan does nothing once it has passed it.
    sim.feed(Input::ScanFrom(55));
    assert_eq!(sim.status().scan_from, 41);
    // Another wallet needs more: the scan starts again lower.
    sim.feed(Input::ScanFrom(5));
    assert_eq!(sim.status().scan_from, 5);
    sim.settle();
    assert_eq!(sim.status().decided, Some(60));
    assert!(asked_block(&sim, 4, c.hash(10)), "read now");
    assert!(sim.engine.is_matched(10));
    // A scan asked to start above the tip has nothing to decide yet: the wallet's progress
    // below its start counts.
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::ScanFrom(61));
    sim.add(4, plain(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(60));
    assert_eq!(sim.status().scan_from, 61);
}

#[test]
fn the_scan_s_start_is_raised_once_and_then_only_lowered() {
    let c = chain(
        60,
        &Spec {
            pays: vec![(10, lock(10)), (50, lock(10))],
            spend_at: None,
        },
    );
    // The wallet's next height after a restart, then a swap's index from below the wallet's
    // birth, then the wallet's refresh again: the scan reads from the lowest once and goes on.
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.feed(Input::ScanFrom(41));
    sim.add(4, plain(&c));
    sim.feed(Input::ScanFrom(5));
    assert_eq!(sim.status().scan_from, 5);
    for _ in 0..18 {
        sim.tick(1);
        sim.feed(Input::ScanFrom(41));
        assert_eq!(sim.status().scan_from, 5, "never raised again");
    }
    sim.settle();
    sim.feed(Input::ScanFrom(41));
    let st = sim.status();
    assert_eq!(st.scan_from, 5);
    assert_eq!(st.decided, Some(60));
    assert!(sim.engine.is_matched(10) && sim.engine.is_matched(50));
    // A first start the scan has already passed changes nothing.
    let mut sim = Sim::new(|_| {});
    sim.add(4, plain(&c));
    sim.settle();
    assert_eq!(sim.status().decided, Some(60));
    sim.feed(Input::ScanFrom(41));
    assert_eq!(sim.status().scan_from, 0);
    assert_eq!(sim.status().decided, Some(60));
}

#[test]
fn a_restart_at_the_tip_is_at_the_tip_at_once() {
    let c = chain(
        60,
        &Spec {
            pays: vec![(10, lock(10)), (50, lock(10))],
            spend_at: None,
        },
    );
    let d = Arc::new(grow(Some(&c), 60, 61, &Spec::default(), 1));
    // The wallet's stored progress reaches the tip: it needs every height from 61 on.
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.feed(Input::ScanFrom(61));
    assert_eq!(sim.status().decided, None, "no header chain yet");
    sim.add(4, plain(&c));
    let st = sim.status();
    assert_eq!(st.scan_from, 61);
    assert_eq!(st.decided, Some(60), "at once, with no block read");
    sim.settle();
    assert_eq!(sim.status().decided, Some(60));
    for h in [10, 50, 60] {
        assert!(
            !asked_block(&sim, 4, c.hash(h)),
            "nothing below is read: {h}"
        );
    }
    // The next block is decided by the scan.
    sim.peers.get_mut(&4).unwrap().chain = Arc::clone(&d);
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(d.headers(61, 61)),
    });
    sim.settle();
    assert_eq!(sim.status().decided, Some(61));
    assert!(sim.engine.scan.is_whole(61));
    // A start the scan was lowered to counts nothing below it.
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::ScanFrom(61));
    sim.feed(Input::ScanFrom(5));
    sim.add(4, plain(&c));
    assert_eq!(tip_height(&sim.status()), Some(60));
    assert_eq!(sim.status().decided, None);
}

#[test]
fn a_restart_above_the_header_tip_claims_no_tip() {
    let c = chain(60, &Spec::default());
    // The wallet stands at 60; the light client's header chain reaches 40 only (its files were
    // lost, or it has not caught up yet).
    let short = Arc::new(SimChain::prefix(&c, 40));
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::ScanFrom(61));
    sim.add(4, plain(&short));
    sim.settle();
    let st = sim.status();
    assert_eq!(tip_height(&st), Some(40));
    assert_eq!(st.scan_from, 61);
    assert_eq!(st.decided, None, "nothing above the header tip");
    // One below: still none.
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(c.headers(41, 59)),
    });
    assert_eq!(tip_height(&sim.status()), Some(59));
    assert_eq!(sim.status().decided, None);
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(c.headers(60, 60)),
    });
    assert_eq!(sim.status().decided, Some(60));
}

#[test]
fn a_late_first_start_still_raises_a_scan_that_has_not_reached_it() {
    let c = chain(
        60,
        &Spec {
            pays: vec![(10, lock(10)), (50, lock(10))],
            spend_at: None,
        },
    );
    // The scan decides heights from 0 before the wallet gives its start: its one block peer
    // goes quiet at 20, with requests for 20.. in flight.
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(
        4,
        SimPeer {
            block_lie: Some((20, BlockLie::Silent)),
            ..plain(&c)
        },
    );
    for _ in 0..20 {
        sim.tick(1);
    }
    assert_eq!(sim.status().decided, Some(19));
    assert!(sim.engine.is_matched(10));
    sim.feed(Input::ScanFrom(41));
    let st = sim.status();
    assert_eq!(st.scan_from, 41);
    assert_eq!(
        st.decided,
        Some(40),
        "of the scan's own heights none below the start: the wallet's progress below it, no gap"
    );
    assert!(
        !sim.engine.is_matched(10),
        "heights below the start are forgotten"
    );
    // Requests below it dropped, their slots free; the scan asks for 41.. now.
    assert!(sim.engine.fetch.keys().all(|h| *h >= 41));
    let asked = sim
        .engine
        .fetch
        .values()
        .filter(|f| f.peer == Some(4))
        .count();
    assert_eq!(sim.engine.peers[&4].blocks_in_flight, asked);
    // Another block peer: the scan goes on from 41, nothing between is read.
    sim.add(5, plain(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.decided, Some(60));
    assert!((20..41).all(|h| !asked_block(&sim, 5, c.hash(h))));
    assert!(sim.engine.is_matched(50));
    // It is never raised again.
    sim.feed(Input::ScanFrom(55));
    assert_eq!(sim.status().scan_from, 41);
}

#[test]
fn a_late_height_survives_a_restart_of_the_scan() {
    let c = chain(
        50,
        &Spec {
            pays: vec![(20, lock(10)), (30, lock(11))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::ScanFrom(10));
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    sim.feed(Input::Watch(vec![enc(11)]));
    sim.settle();
    // The re-check found 30; before the wallet is told, a caller needs height 3.
    sim.feed(Input::ScanFrom(3));
    assert_eq!(sim.status().scan_from, 3);
    sim.settle();
    assert_eq!(sim.status().decided, Some(50));
    assert_eq!(sim.engine.take_late(), Some(30), "still told");
    assert!(sim.engine.is_matched(20) && sim.engine.is_matched(30));
}

#[test]
fn the_scan_does_not_skip_ahead_while_a_late_height_is_untold() {
    let c = chain(
        50,
        &Spec {
            pays: vec![(5, lock(10)), (30, lock(11))],
            spend_at: None,
        },
    );
    let mut sim = Sim::new(|_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    sim.feed(Input::Watch(vec![enc(11)]));
    sim.settle();
    // The re-check found 30; the wallet has not been told. A new start above the scan waits.
    sim.feed(Input::ScanFrom(70));
    assert_eq!(sim.status().scan_from, 0);
    assert_eq!(sim.engine.take_late(), Some(30));
}

#[test]
fn headers_only_follows_the_header_chain_and_asks_for_nothing_else() {
    let c = chain(300, &Spec::default());
    // Two filter peers (the filter cross-check could run), then one alone for long enough that
    // block mode would start: neither asks for a filter header, a filter or a block.
    for peers in [2, 1] {
        let mut sim = Sim::new(|cfg| cfg.headers_only = true);
        for id in 1..=peers {
            sim.add(id, SimPeer::honest(&c));
        }
        sim.settle();
        sim.settle();
        assert_eq!(tip_height(&sim.status()), Some(300));
        for p in sim.peers.values() {
            assert!(
                !p.sent.iter().any(|m| matches!(
                    m,
                    Message::GetCFCheckpt { .. }
                        | Message::GetCFHeaders(_)
                        | Message::GetCFilters(_)
                        | Message::GetData(_)
                )),
                "{peers} peers: {:?}",
                p.sent
            );
        }
    }
}

#[test]
fn a_submitted_block_goes_to_every_peer_and_its_header_comes_back() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(tip_height(&sim.status()), Some(20));
    assert_eq!(sim.engine.best_peer_height(), Some(20));
    let next = sim.engine.next_block().unwrap();
    assert_eq!((next.height, next.prev_hash), (21, c.hash(20)));
    // The miner's block at 21. The nodes take it when it arrives (a node does not announce a
    // block back to the peer that sent it): the `getheaders` after it brings its header.
    let grown = Arc::new(grow(Some(&c), 20, 21, &Spec::default(), 9));
    let block = grown.blocks[21].clone();
    for p in sim.peers.values_mut() {
        p.chain = Arc::clone(&grown);
        p.sent.clear();
    }
    sim.feed(Input::SubmitBlock(Box::new(block.clone())));
    for (id, p) in &sim.peers {
        assert!(
            matches!(p.sent.first(), Some(Message::Block(b)) if b.hash() == block.hash()),
            "peer {id}: {:?}",
            p.sent
        );
        assert!(
            matches!(p.sent.get(1), Some(Message::GetHeaders { .. })),
            "peer {id}"
        );
    }
    let tip = sim.status().tip.unwrap();
    assert_eq!((tip.height, tip.hash), (21, block.hash()));
    assert_eq!(sim.engine.submitted(&block.hash()), Some(2));
}

#[test]
fn a_submitted_block_goes_only_on_the_tip_and_only_to_peers_that_have_it() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    sim.add(1, SimPeer::honest(&c));
    sim.settle();
    // Peer 2 has not shown the tip yet (its answers are held).
    let mut behind = SimPeer::honest(&c);
    behind.hold = true;
    sim.add(2, behind);
    let grown = Arc::new(grow(Some(&c), 20, 22, &Spec::default(), 9));
    for p in sim.peers.values_mut() {
        p.sent.clear();
    }
    // A block on a parent that is not the tip (the tip moved meanwhile) goes nowhere.
    let stale = grown.blocks[22].clone();
    sim.feed(Input::SubmitBlock(Box::new(stale.clone())));
    assert_eq!(sim.engine.submitted(&stale.hash()), Some(0));
    assert!(sim.peers.values().all(|p| p.sent.is_empty()));
    // A block on the tip goes to the peer that has it, not to the one that has shown nothing.
    let block = grown.blocks[21].clone();
    sim.feed(Input::SubmitBlock(Box::new(block.clone())));
    assert_eq!(sim.engine.submitted(&block.hash()), Some(1));
    assert!(matches!(
        sim.peers[&1].sent.first(),
        Some(Message::Block(_))
    ));
    assert!(
        !sim.peers[&2]
            .sent
            .iter()
            .any(|m| matches!(m, Message::Block(_)))
    );
    assert_eq!(
        sim.engine.submitted(&stale.hash()),
        None,
        "only the last block is told"
    );
}

#[test]
fn a_peer_that_claims_a_height_it_never_shows_holds_no_one_back() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    sim.add(1, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(tip_height(&sim.status()), Some(20));
    // Its `version` claims 1,000 blocks; its headers stop at 20, as everyone's.
    let mut liar = SimPeer::honest(&c);
    liar.claims = Some(1_000);
    liar.hold = true;
    sim.add(2, liar);
    // Until it has answered, its claim counts: the chain may be behind it.
    assert_eq!(sim.engine.best_peer_height(), Some(1_000));
    sim.release(2);
    assert!(sim.peers.contains_key(&2));
    // It has sent everything it had: what it showed counts, not what it claimed.
    assert_eq!(sim.engine.best_peer_height(), Some(20));
}

#[test]
fn the_clock_offset_is_this_clock_minus_the_peers_median() {
    let c = chain(5, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    assert_eq!(sim.engine.clock_offset(), None, "no peer, no network clock");
    let at = |sim: &Sim, ahead: i64| sim.now.unix.checked_add_signed(ahead).unwrap();
    // One peer three hours ahead of this clock: this clock is three hours behind.
    let mut p = SimPeer::honest(&c);
    p.time = at(&sim, 3 * 3_600);
    sim.add(1, p);
    assert_eq!(sim.engine.clock_offset(), Some(-3 * 3_600));
    // Two more on this clock's time, give or take a minute: the median is theirs.
    for (id, ahead) in [(2, 60), (3, -30)] {
        let mut p = SimPeer::honest(&c);
        p.time = at(&sim, ahead);
        sim.add(id, p);
    }
    assert_eq!(sim.engine.clock_offset(), Some(-60));
}

/// Review finding P-1: a block goes only to peers whose newest shown block is the tip itself,
/// not merely a block at the tip's height. A peer that moved to another block at that height
/// (equal work, so the client keeps its tip) is skipped: to it the block would add no work.
#[test]
fn a_submitted_block_skips_a_peer_on_another_branch_at_the_same_height() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(tip_height(&sim.status()), Some(20));
    // Peer 2 now has another block 20, and shows it.
    let other = Arc::new(grow(Some(&c), 19, 20, &Spec::default(), 7));
    sim.peers.get_mut(&2).unwrap().chain = Arc::clone(&other);
    sim.feed(Input::Message {
        id: 2,
        msg: Message::Headers(other.headers(20, 20)),
    });
    assert_eq!(
        sim.status().tip.unwrap().hash,
        c.hash(20),
        "equal work keeps the tip"
    );
    for p in sim.peers.values_mut() {
        p.sent.clear();
    }
    let grown = Arc::new(grow(Some(&c), 20, 21, &Spec::default(), 9));
    let block = grown.blocks[21].clone();
    sim.feed(Input::SubmitBlock(Box::new(block.clone())));
    assert_eq!(sim.engine.submitted(&block.hash()), Some(1));
    assert!(matches!(
        sim.peers[&1].sent.first(),
        Some(Message::Block(b)) if b.hash() == block.hash()
    ));
    assert!(
        !sim.peers[&2]
            .sent
            .iter()
            .any(|m| matches!(m, Message::Block(_))),
        "{:?}",
        sim.peers[&2].sent
    );
}

/// On a network with no block yet, the first block found goes out at once: an empty answer from a
/// peer says it is at genesis too (there is no block below the tip to ask from).
#[test]
fn the_first_block_of_a_network_is_sent_at_once() {
    let c = chain(0, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    sim.add(1, SimPeer::honest(&c));
    sim.settle();
    assert_eq!(tip_height(&sim.status()), Some(0));
    let grown = Arc::new(grow(Some(&c), 0, 1, &Spec::default(), 9));
    let block = grown.blocks[1].clone();
    sim.feed(Input::SubmitBlock(Box::new(block.clone())));
    assert_eq!(sim.engine.submitted(&block.hash()), Some(1));
    assert!(
        sim.peers[&1]
            .sent
            .iter()
            .any(|m| matches!(m, Message::Block(b) if b.hash() == block.hash())),
        "{:?}",
        sim.peers[&1].sent
    );
}

/// A found block that no peer can take yet (none has shown the tip) is kept, and goes to the
/// first peer that shows the tip while the block still builds on it: it is not lost.
#[test]
fn a_submitted_block_waits_for_a_peer_that_shows_the_tip() {
    let c = chain(20, &Spec::default());
    let mut sim = Sim::new(|cfg| cfg.headers_only = true);
    sim.add(1, SimPeer::honest(&c));
    sim.settle();
    // Peer 2 has not shown the tip yet (its answers are held), and peer 1 leaves.
    let mut behind = SimPeer::honest(&c);
    behind.hold = true;
    sim.add(2, behind);
    sim.peers.remove(&1);
    sim.feed(Input::Disconnected { id: 1 });
    let grown = Arc::new(grow(Some(&c), 20, 21, &Spec::default(), 9));
    let block = grown.blocks[21].clone();
    sim.feed(Input::SubmitBlock(Box::new(block.clone())));
    assert_eq!(sim.engine.submitted(&block.hash()), Some(0));
    assert!(
        !sim.peers[&2]
            .sent
            .iter()
            .any(|m| matches!(m, Message::Block(_)))
    );
    // Peer 2 shows the tip: the block goes to it.
    sim.release(2);
    assert!(
        sim.peers[&2]
            .sent
            .iter()
            .any(|m| matches!(m, Message::Block(b) if b.hash() == block.hash())),
        "{:?}",
        sim.peers[&2].sent
    );
    assert_eq!(sim.engine.submitted(&block.hash()), Some(1));
}

// ---------------------------------------------------------------------------------------------
// Pinned seeds ([P2P-16], docs/LIGHT.md "Who it trusts")
// ---------------------------------------------------------------------------------------------

/// The fingerprint the simulated seed is pinned to.
const SEED_FP: [u8; 32] = [0x5e; 32];

/// A simulation whose peer `id`'s address is a pinned seed.
fn pinned_sim(id: PeerId, tweak: impl FnOnce(&mut LightConfig)) -> Sim {
    Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(addr(id).to_string(), SEED_FP)];
        tweak(cfg);
    })
}

impl Sim {
    /// [`Sim::add`], the peer saying whether it proved its pinned identity (the driver dials a
    /// pinned address with its pin, [`Engine::pin_of`]).
    fn add_proved(&mut self, id: PeerId, peer: SimPeer, authenticated: bool) {
        let version = peer.version();
        self.peers.insert(id, peer);
        self.feed(Input::Connected {
            id,
            addr: addr(id),
            version,
            authenticated,
        });
    }
}

#[test]
fn an_authenticated_pinned_seed_that_shows_the_tip_backs_the_chain() {
    // covers: [P2P-16]
    let c = chain(30, &Spec::default());
    let mut sim = pinned_sim(1, |_| {});
    assert_eq!(sim.engine.pin_of(&addr(1)), Some(SEED_FP));
    assert_eq!(sim.engine.pin_of(&addr(2)), None);
    assert_eq!(sim.status().trust, Trust::Unverified, "no seed yet");
    sim.add_proved(1, SimPeer::honest(&c), true);
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(tip_height(&st), Some(30));
    assert_eq!(st.trust, Trust::Verified);
    assert_eq!(st.verified_height, Some(30));
    let info = sim.engine.peer_info();
    let seed = info.iter().find(|p| p.addr == addr(1)).unwrap();
    assert!(seed.authenticated && seed.pinned);
    let other = info.iter().find(|p| p.addr == addr(2)).unwrap();
    assert!(!other.authenticated && !other.pinned);
    // The seed leaves: nothing backs the chain, and the client goes on as before.
    disconnect(&mut sim, 1);
    sim.settle();
    let st = sim.status();
    assert_eq!(st.trust, Trust::Unverified);
    assert_eq!(st.verified_height, None);
    assert_eq!(st.decided, Some(30), "the client still syncs");
}

#[test]
fn no_authenticated_pinned_seed_means_unverified() {
    // covers: [P2P-16]
    let c = chain(30, &Spec::default());
    // Two honest peers, neither pinned: synced, cross-checked, and unverified.
    let mut sim = pinned_sim(9, |_| {});
    sim.add(1, SimPeer::honest(&c));
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!((st.decided, st.filter_headers), (Some(30), Some(30)));
    assert_eq!(st.trust, Trust::Unverified);
    // A peer that claims to be authenticated at an address that is not pinned counts for nothing.
    let mut sim = pinned_sim(9, |_| {});
    sim.add_proved(1, SimPeer::honest(&c), true);
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Unverified);
    assert!(!sim.engine.peer_info()[0].authenticated);
    // Nor does a peer at the pinned address that did not prove the identity.
    let mut sim = pinned_sim(1, |_| {});
    sim.add_proved(1, SimPeer::honest(&c), false);
    sim.settle();
    let st = sim.status();
    assert_eq!(st.trust, Trust::Unverified);
    assert_eq!(
        st.decided,
        Some(30),
        "it is still used, as an unauthenticated peer"
    );
}

#[test]
fn a_heavier_branch_the_seed_does_not_follow_is_unverified() {
    // covers: [P2P-16]
    let a = chain(30, &Spec::default());
    let b = Arc::new(grow(Some(&a), 20, 36, &Spec::default(), 2));
    let mut sim = pinned_sim(1, |_| {});
    sim.add_proved(1, SimPeer::honest(&a), true);
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Verified);
    // An unauthenticated peer shows a heavier branch (a chain of its own, from block 20): the
    // client follows it, as before, but the seed's newest block is not on it.
    sim.add(2, SimPeer::honest(&b));
    sim.settle();
    let st = sim.status();
    assert_eq!(st.tip.unwrap().hash, b.hash(36), "the most work still wins");
    assert_eq!(st.trust, Trust::Unverified);
    assert_eq!(st.verified_height, None);
}

#[test]
fn a_seed_behind_the_tip_backs_only_the_blocks_it_has_shown() {
    // covers: [P2P-16]
    let c = chain(30, &Spec::default());
    let mut sim = pinned_sim(1, |_| {});
    sim.add_proved(1, SimPeer::honest(&Arc::new(c.prefix(25))), true);
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    let st = sim.status();
    assert_eq!(tip_height(&st), Some(30));
    assert_eq!(
        st.trust,
        Trust::Verified,
        "its newest block is on the chain"
    );
    assert_eq!(
        st.verified_height,
        Some(25),
        "a payment above 25 is not on a chain the seed has shown"
    );
}

#[test]
fn an_authenticated_seed_alone_is_no_filter_cross_check() {
    // covers: [P2P-16], [P2P-20]
    // The cross-check needs filter peers in two network groups, authenticated or not: one
    // authenticated seed that serves filters is still one, so the scan reads whole blocks.
    let c = chain(
        60,
        &Spec {
            pays: vec![(42, lock(10))],
            spend_at: None,
        },
    );
    let mut sim = pinned_sim(1, |_| {});
    sim.feed(Input::Watch(vec![enc(10)]));
    sim.add_proved(1, SimPeer::honest(&c), true);
    sim.settle();
    let st = sim.status();
    assert_eq!(st.trust, Trust::Verified);
    assert_eq!(st.scan, ScanMode::Blocks);
    assert_eq!(st.filter_headers, None, "no filter header from one peer");
    assert!(!asked_filters(&sim, 1), "nor any filter");
    assert_eq!(st.decided, Some(60));
}

#[test]
fn an_authenticated_seed_neither_settles_a_tie_nor_outvotes_anyone() {
    // covers: [P2P-16], [P2P-20]
    // The tie of `a_plausible_tie_is_an_unresolved_conflict_until_a_third_peer_breaks_it`, with
    // the liar an authenticated seed and then with the honest peer one: the same conflict either
    // way, and only a peer of a third network group settles it.
    let c = chain(
        600,
        &Spec {
            pays: vec![(400, lock(10))],
            spend_at: Some(300),
        },
    );
    for seed_lies in [true, false] {
        let mut sim = pinned_sim(1, |cfg| cfg.block_scan = false);
        sim.feed(Input::Watch(vec![enc(10)]));
        let (seed, other) = if seed_lies {
            (
                SimPeer::lying(&c, Lie::Alternative(300)),
                SimPeer::honest(&c),
            )
        } else {
            (
                SimPeer::honest(&c),
                SimPeer::lying(&c, Lie::Alternative(300)),
            )
        };
        sim.add_proved(1, seed, true);
        sim.add(3, other);
        sim.settle();
        let st = sim.status();
        assert_eq!(st.trust, Trust::Verified, "seed lies: {seed_lies}");
        assert_eq!(st.conflict, Some(300), "seed lies: {seed_lies}");
        assert_eq!(st.filter_headers, Some(299), "seed lies: {seed_lies}");
        assert_eq!(st.decided, Some(299), "seed lies: {seed_lies}");
        assert!(sim.disconnected.is_empty(), "{:?}", sim.disconnected);
        sim.add(2, SimPeer::honest(&c));
        sim.settle();
        let st = sim.status();
        assert_eq!(st.conflict, None, "seed lies: {seed_lies}");
        assert_eq!(st.decided, Some(600));
        // The two honest network groups win: an authenticated liar is outvoted like any other.
        let liar = if seed_lies { 1 } else { 3 };
        assert!(!sim.peers.contains_key(&liar), "seed lies: {seed_lies}");
    }
}

#[test]
fn pinned_seeds_are_dialled_first_and_kept_like_addnode() {
    // covers: [P2P-16]
    let seed = routable(169, 58, 90);
    let named: SocketAddr = "198.51.100.7:18444".parse().unwrap();
    let mut sim = Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
        cfg.max_peers = 2;
    });
    // A pinned name's addresses come from its lookup.
    let mut d = dials(
        &sim.engine
            .handle(Input::Pinned(vec![(named, [7; 32])]), sim.now),
    );
    assert_eq!(sim.engine.pin_of(&named), Some([7; 32]));
    // An address already pinned keeps its first identity.
    d.extend(dials(
        &sim.engine
            .handle(Input::Pinned(vec![(seed, [8; 32])]), sim.now),
    ));
    assert_eq!(sim.engine.pin_of(&seed), Some(SEED_FP));
    // Gossip from the same network groups: the pinned seeds are dialled anyway, first.
    d.extend(dials(&sim.engine.handle(
        Input::Addresses(vec![routable(169, 58, 1), routable(198, 51, 1)]),
        sim.now,
    )));
    d.extend(dials(&sim.engine.handle(Input::Tick, sim.now)));
    assert_eq!(d.first(), Some(&seed), "{d:?}");
    assert!(d.contains(&named), "{d:?}");
}

/// Fail every dial `sim` has made since `from` (nothing answered); returns how many.
fn fail_dials_since(sim: &mut Sim, from: usize) -> usize {
    let pending: Vec<SocketAddr> = sim.dialled[from..].iter().map(|(a, _)| *a).collect();
    for addr in &pending {
        sim.feed(Input::DialFailed { addr: *addr });
    }
    pending.len()
}

/// `id` connected at `at`, having proved its pinned identity or not.
fn connect_at(sim: &mut Sim, id: PeerId, at: SocketAddr, peer: SimPeer, authenticated: bool) {
    let version = peer.version();
    sim.peers.insert(id, peer);
    sim.feed(Input::Connected {
        id,
        addr: at,
        version,
        authenticated,
    });
}

#[test]
fn a_seed_that_cannot_prove_its_identity_is_used_unauthenticated_once_no_peer_is_left() {
    // covers: [P2P-16]
    // Every seed name and the fixed seed are the one pinned server: if its identity check fails
    // (key lost, v2 broken on the path), refusing it forever would leave the app with no peer at
    // all. After 60 s without any peer the pinned address is dialled without the pin, as any
    // other peer; the pinned dial goes on in the background and the state comes back.
    let c = chain(30, &Spec::default());
    let seed = routable(169, 58, 90);
    let mut sim = Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    // The first minute: only pinned dials, each refused (here: nothing answers).
    let mut seen = 0;
    for _ in 0..59 {
        sim.tick(1);
        fail_dials_since(&mut sim, seen);
        seen = sim.dialled.len();
    }
    assert_ne!(sim.dialled.len(), 0);
    assert!(
        sim.dialled.iter().all(|d| *d == (seed, Some(SEED_FP))),
        "{:?}",
        sim.dialled
    );
    // Past 60 s with no peer: one dial without the pin.
    for _ in 0..120 {
        sim.tick(1);
        if sim.dialled[seen..].contains(&(seed, None)) {
            break;
        }
        fail_dials_since(&mut sim, seen);
        seen = sim.dialled.len();
    }
    assert_eq!(sim.dialled.last(), Some(&(seed, None)), "{:?}", sim.dialled);
    // It answers as an ordinary peer: used, synced, never authenticated, so unverified.
    let before = sim.dialled.len();
    connect_at(&mut sim, 1, seed, SimPeer::honest(&c), false);
    sim.settle();
    let st = sim.status();
    assert_eq!(st.decided, Some(30), "the wallet syncs");
    assert_eq!(st.trust, Trust::Unverified);
    assert!(!sim.engine.peer_info()[0].authenticated);
    // With a peer again, the seed's address is dialled with its pin again, beside the
    // unauthenticated connection, which stays.
    assert_eq!(
        sim.dialled[before..].first(),
        Some(&(seed, Some(SEED_FP))),
        "{:?}",
        sim.dialled
    );
    assert!(sim.peers.contains_key(&1));
    // The seed proves itself on that connection: verified, and the unauthenticated duplicate
    // is closed.
    connect_at(&mut sim, 2, seed, SimPeer::honest(&c), true);
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Verified);
    assert_eq!(sim.status().verified_height, Some(30));
    assert!(!sim.peers.contains_key(&1), "{:?}", sim.disconnected);
    assert!(sim.peers.contains_key(&2));
}

#[test]
fn a_connection_open_before_its_address_is_pinned_stays_unauthenticated() {
    // covers: [P2P-16]
    // The address book dialled the seed's address before its pinned name resolved: that
    // connection proved nothing and never counts, and the pinned dial is made beside it.
    let c = chain(30, &Spec::default());
    let seed = routable(169, 58, 90);
    let mut sim = Sim::new(|_| {});
    connect_at(&mut sim, 1, seed, SimPeer::honest(&c), false);
    sim.settle();
    let before = sim.dialled.len();
    sim.feed(Input::Pinned(vec![(seed, SEED_FP)]));
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Unverified);
    let info = sim.engine.peer_info();
    assert!(info[0].pinned && !info[0].authenticated, "{info:?}");
    assert!(
        sim.dialled[before..].contains(&(seed, Some(SEED_FP))),
        "{:?}",
        sim.dialled
    );
    // A later Connected claiming authentication on the old connection's id changes nothing:
    // only a new pinned dial can prove it.
    connect_at(&mut sim, 2, seed, SimPeer::honest(&c), true);
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Verified);
    assert!(!sim.peers.contains_key(&1));
}

#[test]
fn back_on_the_seed_s_chain_the_client_is_verified_again() {
    // covers: [P2P-16]
    let a = chain(30, &Spec::default());
    let b = Arc::new(grow(Some(&a), 20, 36, &Spec::default(), 2));
    let a2 = Arc::new(grow(Some(&a), 30, 45, &Spec::default(), 1));
    let mut sim = pinned_sim(1, |_| {});
    sim.add_proved(1, SimPeer::honest(&a), true);
    sim.add(2, SimPeer::honest(&b));
    sim.settle();
    assert_eq!(sim.status().tip.unwrap().hash, b.hash(36));
    assert_eq!(sim.status().trust, Trust::Unverified);
    // The seed's chain grows past the other branch's work: the client goes back to it.
    sim.peers.get_mut(&1).unwrap().chain = Arc::clone(&a2);
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(a2.headers(31, 45)),
    });
    sim.settle();
    let st = sim.status();
    assert_eq!(st.tip.unwrap().hash, a2.hash(45));
    assert_eq!(st.trust, Trust::Verified);
    assert_eq!(st.verified_height, Some(45));
}

#[test]
fn a_pinned_name_pins_at_most_four_addresses_and_they_keep_the_group_rule() {
    // covers: [P2P-16]
    // Hostile DNS for a pinned name cannot pin a crowd of addresses that would be dialled first
    // and skip the one-connection-per-network-group rule.
    let mut sim = Sim::new(|cfg| cfg.max_peers = 8);
    let crowd: Vec<SocketAddr> = (0..10).map(|i| routable(203, 0, i)).collect();
    sim.feed(Input::Pinned(crowd.iter().map(|a| (*a, SEED_FP)).collect()));
    let pinned: Vec<&SocketAddr> = crowd
        .iter()
        .filter(|a| sim.engine.pin_of(a).is_some())
        .collect();
    assert_eq!(pinned.len(), 4, "{pinned:?}");
    // All four are in 203.0.0.0/16: only one is dialled at a time.
    sim.tick(1);
    let dialled: Vec<SocketAddr> = sim.dialled.iter().map(|(a, _)| *a).collect();
    assert_eq!(
        dialled.iter().filter(|a| crowd.contains(a)).count(),
        1,
        "{dialled:?}"
    );
    // A pinned address the release names (a literal) is exempt, as `addnode` is.
    let seed = routable(203, 0, 200);
    let mut sim = Sim::new(|cfg| {
        cfg.max_peers = 8;
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    sim.feed(Input::Pinned(vec![(crowd[0], SEED_FP)]));
    sim.tick(1);
    let dialled: Vec<SocketAddr> = sim.dialled.iter().map(|(a, _)| *a).collect();
    assert!(
        dialled.contains(&seed) && dialled.contains(&crowd[0]),
        "{dialled:?}"
    );
}

#[test]
fn a_pinned_address_is_matched_in_any_form() {
    // covers: [P2P-16]
    // `[::ffff:a.b.c.d]:port` is the same address as `a.b.c.d:port`: it must prove the same
    // identity, and once it does it counts.
    let c = chain(30, &Spec::default());
    let seed: SocketAddr = "169.58.90.29:47333".parse().unwrap();
    let mapped: SocketAddr = "[::ffff:169.58.90.29]:47333".parse().unwrap();
    let mut sim = Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    assert_eq!(sim.engine.pin_of(&mapped), Some(SEED_FP));
    let named: SocketAddr = "[::ffff:198.51.100.7]:47333".parse().unwrap();
    sim.feed(Input::Pinned(vec![(named, [7; 32])]));
    assert_eq!(
        sim.engine.pin_of(&"198.51.100.7:47333".parse().unwrap()),
        Some([7; 32])
    );
    connect_at(&mut sim, 1, mapped, SimPeer::honest(&c), true);
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Verified);
    assert!(sim.engine.peer_info()[0].pinned);
}

/// A header a peer cannot send without being banned (wrong difficulty bits on `c`'s tip).
fn invalid_header(c: &SimChain) -> BlockHeader {
    let tip = u32::try_from(c.blocks.len() - 1).unwrap();
    let mut bad = grow(Some(c), tip, tip + 1, &Spec::default(), 3).blocks[tip as usize + 1].header;
    bad.bits = 0x207F_FFFE;
    let mut blk = Block {
        header: bad,
        txs: vec![],
    };
    mine(&mut blk);
    blk.header
}

#[test]
fn an_unauthenticated_connection_at_a_seed_s_address_cannot_get_the_seed_banned() {
    // covers: [P2P-16]
    // A man in the middle answers the fallback connection to the seed's address and misbehaves: that
    // connection is dropped, as any other, but the address is not banned, and the pinned dial goes on.
    let c = chain(10, &Spec::default());
    let seed = routable(169, 58, 90);
    let mut sim = Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    connect_at(&mut sim, 1, seed, SimPeer::honest(&c), false);
    sim.add(2, SimPeer::honest(&c));
    sim.settle();
    // The pinned dial made beside it fails this time.
    fail_dials_since(&mut sim, 0);
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(vec![invalid_header(&c)]),
    });
    assert!(!sim.peers.contains_key(&1), "dropped");
    assert!(
        !sim.engine.is_banned(&seed),
        "the seed's address is not banned"
    );
    let before = sim.dialled.len();
    for _ in 0..120 {
        sim.tick(1);
        if sim.dialled[before..].contains(&(seed, Some(SEED_FP))) {
            break;
        }
        fail_dials_since(&mut sim, before);
    }
    assert!(
        sim.dialled[before..].contains(&(seed, Some(SEED_FP))),
        "{:?}",
        &sim.dialled[before..]
    );
    connect_at(&mut sim, 3, seed, SimPeer::honest(&c), true);
    sim.settle();
    assert!(
        sim.peers.contains_key(&3),
        "the seed proves itself and is kept"
    );
    assert_eq!(sim.status().trust, Trust::Verified);
    // Another port of the seed's IP answered by the man in the middle earns that IP a ban, which still
    // never blocks the pinned dial.
    let other_port = SocketAddr::new(seed.ip(), seed.port() + 1);
    connect_at(&mut sim, 4, other_port, SimPeer::honest(&c), false);
    sim.feed(Input::Message {
        id: 4,
        msg: Message::Headers(vec![invalid_header(&c)]),
    });
    assert!(sim.engine.is_banned(&other_port));
    disconnect(&mut sim, 3);
    let before = sim.dialled.len();
    for _ in 0..120 {
        sim.tick(1);
        if sim.dialled[before..].contains(&(seed, Some(SEED_FP))) {
            break;
        }
    }
    assert!(
        sim.dialled[before..].contains(&(seed, Some(SEED_FP))),
        "{:?}",
        &sim.dialled[before..]
    );
    connect_at(&mut sim, 5, seed, SimPeer::honest(&c), true);
    sim.settle();
    assert!(sim.peers.contains_key(&5));
    assert_eq!(sim.status().trust, Trust::Verified);
}

#[test]
fn an_authenticated_seed_that_misbehaves_is_banned_as_before() {
    // covers: [P2P-16]
    let c = chain(10, &Spec::default());
    let mut sim = pinned_sim(1, |_| {});
    sim.add_proved(1, SimPeer::honest(&c), true);
    sim.settle();
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(vec![invalid_header(&c)]),
    });
    assert!(sim.banned(1));
    let before = sim.dialled.len();
    for _ in 0..120 {
        sim.tick(1);
    }
    assert!(
        !sim.dialled[before..].iter().any(|(a, _)| *a == addr(1)),
        "{:?}",
        &sim.dialled[before..]
    );
}

#[test]
fn the_pinned_dial_is_not_starved_by_the_peer_limit() {
    // covers: [P2P-16]
    // The unauthenticated connection to the seed's address and another peer fill the limit: the pinned
    // dial still goes out, one above it, and replaces the duplicate.
    let c = chain(10, &Spec::default());
    let seed = routable(169, 58, 90);
    let mut sim = Sim::new(|cfg| {
        cfg.max_peers = 2;
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    connect_at(&mut sim, 1, seed, SimPeer::honest(&c), false);
    // The pinned dial made beside it fails (nothing answers this time); then a second peer fills the
    // limit before the next attempt.
    assert!(
        sim.dialled.contains(&(seed, Some(SEED_FP))),
        "{:?}",
        sim.dialled
    );
    fail_dials_since(&mut sim, 0);
    sim.add(2, SimPeer::honest(&c));
    let before = sim.dialled.len();
    for _ in 0..120 {
        sim.tick(1);
        if sim.dialled[before..].contains(&(seed, Some(SEED_FP))) {
            break;
        }
    }
    assert!(
        sim.dialled[before..].contains(&(seed, Some(SEED_FP))),
        "{:?}",
        &sim.dialled[before..]
    );
    // Only one above the limit, and nothing else is dialled meanwhile.
    sim.feed(Input::Addresses(vec![
        routable(40, 1, 1),
        routable(41, 1, 1),
    ]));
    sim.tick(1);
    let extra: Vec<_> = sim.dialled[before..]
        .iter()
        .filter(|(a, _)| *a != seed)
        .collect();
    assert_eq!(extra, Vec::<&(SocketAddr, Option<Fingerprint>)>::new());
    connect_at(&mut sim, 3, seed, SimPeer::honest(&c), true);
    sim.settle();
    assert_eq!(sim.status().trust, Trust::Verified);
    assert!(!sim.peers.contains_key(&1), "the duplicate is closed");
    assert_eq!(sim.engine.peer_info().len(), 2, "back at the limit");
}

/// Tick `sim` for `secs` seconds, failing every dial (nothing answers).
fn tick_failing(sim: &mut Sim, secs: u64) {
    for _ in 0..secs {
        let from = sim.dialled.len();
        sim.tick(1);
        fail_dials_since(sim, from);
    }
}

/// The first dial without the pin (the fallback) to `seed`, after ticking with every dial failing.
fn until_fallback(sim: &mut Sim, seed: SocketAddr) {
    for _ in 0..300 {
        let from = sim.dialled.len();
        sim.tick(1);
        if sim.dialled[from..].contains(&(seed, None)) {
            return;
        }
        fail_dials_since(sim, from);
    }
    panic!("no dial without the pin: {:?}", sim.dialled);
}

#[test]
fn a_fallback_connection_that_misbehaves_is_not_dialled_again_and_the_pinned_dial_goes_on() {
    // covers: [P2P-16]
    // connect -> misbehave -> drop at the seed's address must not loop: the fallback (unpinned) dial to that
    // address is held back, the pinned dial is not.
    let c = chain(10, &Spec::default());
    let seed = routable(169, 58, 90);
    let mut sim = Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    until_fallback(&mut sim, seed);
    // It connects; the pinned dial made beside it fails.
    let from = sim.dialled.len();
    connect_at(&mut sim, 1, seed, SimPeer::honest(&c), false);
    sim.settle();
    fail_dials_since(&mut sim, from);
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(vec![invalid_header(&c)]),
    });
    assert!(!sim.peers.contains_key(&1));
    let from = sim.dialled.len();
    tick_failing(&mut sim, 1_200);
    let after = &sim.dialled[from..];
    assert!(
        !after.contains(&(seed, None)),
        "dialled without the pin again: {after:?}"
    );
    assert!(
        after.contains(&(seed, Some(SEED_FP))),
        "the pinned dial stopped: {after:?}"
    );
    // Its wait grows as its own attempts fail: a handful in twenty minutes, not one every few seconds.
    assert!(after.len() <= 8, "{after:?}");
}

#[test]
fn only_a_pinned_dial_takes_the_slot_above_the_limit() {
    // covers: [P2P-16]
    let seed = routable(169, 58, 90);
    let other = routable(40, 1, 1);
    let mut sim = Sim::new(|cfg| {
        cfg.max_peers = 1;
        cfg.addnode = vec![other];
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    // The seed's dials fail; the other address's dial never ends, so it holds the one slot.
    let mut seen = 0;
    for _ in 0..400 {
        sim.tick(1);
        let failing: Vec<SocketAddr> = sim.dialled[seen..]
            .iter()
            .map(|(a, _)| *a)
            .filter(|a| *a == seed)
            .collect();
        seen = sim.dialled.len();
        for addr in failing {
            sim.feed(Input::DialFailed { addr });
        }
    }
    assert!(sim.dialled.contains(&(other, None)));
    let to_seed: Vec<_> = sim.dialled.iter().filter(|(a, _)| *a == seed).collect();
    assert!(to_seed.len() > 2, "{to_seed:?}");
    assert!(
        to_seed.iter().all(|d| d.1 == Some(SEED_FP)),
        "a dial without the pin took the slot above the limit: {to_seed:?}"
    );
}

#[test]
fn no_fallback_dial_to_a_seed_whose_ip_is_banned() {
    // covers: [P2P-16]
    // An unauthenticated connection would be refused at a banned IP: the fallback is not dialled there, while
    // the pinned dial goes on.
    let c = chain(10, &Spec::default());
    let seed = routable(169, 58, 90);
    let mut sim = Sim::new(|cfg| {
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    let other_port = SocketAddr::new(seed.ip(), seed.port() + 1);
    connect_at(&mut sim, 1, other_port, SimPeer::honest(&c), false);
    sim.feed(Input::Message {
        id: 1,
        msg: Message::Headers(vec![invalid_header(&c)]),
    });
    assert!(sim.engine.is_banned(&seed));
    // The pinned dial made when it connected fails.
    fail_dials_since(&mut sim, 0);
    let from = sim.dialled.len();
    tick_failing(&mut sim, 600);
    let after = &sim.dialled[from..];
    assert!(!after.contains(&(seed, None)), "{after:?}");
    assert!(after.contains(&(seed, Some(SEED_FP))), "{after:?}");
}

#[test]
fn an_addnode_address_at_the_limit_does_not_keep_the_pinned_dial_back() {
    // covers: [P2P-16]
    let c = chain(10, &Spec::default());
    let seed = routable(169, 58, 90);
    let named = routable(40, 1, 1);
    let mut sim = Sim::new(|cfg| {
        cfg.max_peers = 1;
        cfg.addnode = vec![named];
        cfg.pinned = vec![crate::pins::PinnedSeed::new(seed.to_string(), SEED_FP)];
    });
    sim.tick(1);
    // The seed's first dial fails; the named peer connects and fills the limit.
    let seed_dials: Vec<SocketAddr> = sim
        .dialled
        .iter()
        .map(|(a, _)| *a)
        .filter(|a| *a == seed)
        .collect();
    for addr in seed_dials {
        sim.feed(Input::DialFailed { addr });
    }
    connect_at(&mut sim, 1, named, SimPeer::honest(&c), false);
    let from = sim.dialled.len();
    for _ in 0..60 {
        sim.tick(1);
    }
    assert!(
        sim.dialled[from..].contains(&(seed, Some(SEED_FP))),
        "{:?}",
        &sim.dialled[from..]
    );
}
