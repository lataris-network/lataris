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
}

#[allow(clippy::struct_excessive_bools)] // independent switches of one simulated peer
struct SimPeer {
    chain: Arc<SimChain>,
    lie: Lie,
    filters: bool,
    silent_cf: bool,
    relay_invs: bool,
    hold: bool,
    held: Vec<Message>,
    mempool: BTreeMap<Wtxid, Transaction>,
    sent: Vec<Message>,
}

impl SimPeer {
    fn honest(chain: &Arc<SimChain>) -> Self {
        Self {
            chain: Arc::clone(chain),
            lie: Lie::None,
            filters: true,
            silent_cf: false,
            relay_invs: true,
            hold: false,
            held: Vec::new(),
            mempool: BTreeMap::new(),
            sent: Vec::new(),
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
            time: 0,
            receiver: addr(1),
            listen_port: 0,
            nonce: 7,
            user_agent: "/sim/".into(),
            start_height: self.chain.tip(),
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

    fn served_headers(&self, to: u32) -> Vec<Hash256> {
        let hashes: Vec<Hash256> = (0..=to).map(|h| self.served_hash(h)).collect();
        fh_chain(Hash256::ZERO, &hashes)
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
                let fh = self.served_headers(s);
                let headers = (1..=s / 1_000).map(|k| fh[(k * 1_000) as usize]).collect();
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
                                out.push(Message::Block(Box::new(c.blocks[h as usize].clone())));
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
                unix: ltr_consensus::params::GENESIS_TIME + 600 * 5_000,
                ms: 1_000,
            },
            disconnected: Vec::new(),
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
        });
    }

    fn feed(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        let mut steps = 0u32;
        while let Some(i) = queue.pop_front() {
            // An engine and peers that keep answering each other forever fail here, fast.
            steps += 1;
            assert!(steps < 200_000, "the simulation does not settle");
            for o in self.engine.handle(i, self.now) {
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
fn a_liar_outvoted_by_two_honest_peers_is_banned() {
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
    // The liar's filter at 1,300 is plausible, so only the vote settles it.
    assert!(sim.banned(3), "{:?}", sim.disconnected);
    assert!(!sim.banned(1) && !sim.banned(2));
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
    let mut sim = Sim::new(|_| {});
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
    assert!(sim.banned(3));
    assert_eq!(st.decided, Some(600));
    assert!(sim.engine.is_matched(400));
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
