//! Two share chains that part below what a node keeps (§5.5): joining, going over, and staying.
//!
//! A window is 36 shares here and `N`, the main blocks in which it comes, 12: a main block every 30 seconds and a share
//! every ten. So twelve main blocks stand for twelve hours of the real chain.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names
)]

#[path = "support/cluster.rs"]
mod cluster;
mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use cluster::{Act, Net, Seen, forged, script, shake};
use ltr_consensus::pow::{PowError, PowHasher};
use ltr_crypto::Hash256;
use ltr_p2pool::disk::ShareFile;
use ltr_p2pool::net::engine::{Config, Input, Stats};
use ltr_p2pool::net::message::Message;
use ltr_p2pool::share::witness_item;
use ltr_p2pool::{ChainParams, Share, ShareId};
use ltr_primitives::{BlockHash, Encode, HEADER_SIZE, Network, Transaction};
use support::{easy, lock, main_id, mine_block};

const N: u32 = 12;

/// The pool's own network, whose main chain grows while time passes.
struct World {
    net: Net,
    /// The main height now.
    at: u32,
    /// Who hears of new main blocks.
    sees: Vec<usize>,
}

impl World {
    fn new(seed: u64) -> Self {
        Self::with(seed, easy(36))
    }

    fn with(seed: u64, chain: ChainParams) -> Self {
        let mut net = Net::new(seed, chain);
        net.tip.hash = main_id(20);
        net.tip.height = 20;
        Self {
            net,
            at: 20,
            sees: Vec::new(),
        }
    }

    fn config(&self) -> Config {
        let mut c = self.net.config();
        c.network = Network::Devnet;
        // Nobody passes its address on: who knows whom is the test's choice.
        c.listen_port = 0;
        c
    }

    fn node(&mut self) -> usize {
        self.node_with(self.config(), Arc::new(ltr_consensus::testkit::Sha256dPow))
    }

    fn node_with(&mut self, config: Config, pow: Arc<dyn PowHasher>) -> usize {
        self.net.tip.time = self.net.clock().unix;
        let n = self.net.node_with(config, pow);
        self.sees.push(n);
        n
    }

    /// So many main blocks, in each of which each miner finds its number of shares, and `then` is done.
    fn pass_with(
        &mut self,
        blocks: u32,
        miners: &[(usize, u32)],
        mut then: impl FnMut(&mut Net, usize, u32) -> Option<()>,
    ) {
        for _ in 0..blocks {
            self.at += 1;
            self.net.tip.hash = main_id(self.at);
            self.net.tip.height = self.at;
            self.net.tip.time = self.net.clock().unix;
            for n in self.sees.clone() {
                self.net.see_tip(n, self.at);
            }
            for i in 0..6 {
                self.net.run(5_000);
                for (n, shares) in miners {
                    if i % (6 / shares) == 0 && then(&mut self.net, *n, self.at).is_none() {
                        self.net.find(*n, self.at);
                    }
                }
            }
        }
    }

    fn pass(&mut self, blocks: u32, miners: &[(usize, u32)]) {
        self.pass_with(blocks, miners, |_, _, _| None);
    }

    /// The same with nobody connected, which takes less of this computer's time.
    fn pass_alone(&mut self, blocks: u32, miners: &[(usize, u32)]) {
        self.net.ticks_slowly(true);
        self.pass(blocks, miners);
        self.net.ticks_slowly(false);
    }

    /// A node on its own connects to `to`.
    fn meet(&mut self, from: usize, to: usize) {
        self.net.introduce(from, to);
        assert!(
            self.net.until(20_000, |n| n.linked(from, to)).is_some(),
            "{from} and {to} never met"
        );
    }

    fn stats(&self, n: usize) -> Stats {
        self.net.nodes[n].engine().stats()
    }

    fn follows(&self, n: usize, of: usize) -> bool {
        let chain = self.net.nodes[of].engine().chain();
        let best = self.net.best(n);
        // Its best share is on the other's chain, or a share or two ahead of it.
        chain.contains(&best) || self.net.has(n, &chain.best())
    }
}

/// A pool of two connected nodes that ran for four windows, and a private chain made at the same time by a third with a
/// third of its rate.
fn pool_and_private(seed: u64) -> (World, usize, usize, usize) {
    let mut w = World::new(seed);
    let (a, b, x) = (w.node(), w.node(), w.node());
    w.meet(b, a);
    w.net.ticks_slowly(true);
    w.pass(4 * N, &[(a, 3), (x, 1)]);
    w.net.ticks_slowly(false);
    w.net.run(5_000);
    assert_eq!(w.net.best(a), w.net.best(b));
    assert!(w.net.nodes[a].engine().chain().base() > 1);
    (w, a, b, x)
}

/// Another node that offers the chain of `x`.
fn copy_of(w: &mut World, x: usize) -> usize {
    let y = w.node();
    w.meet(y, x);
    let best = w.net.best(x);
    w.net.until(60_000, |n| n.best(y) == best).unwrap();
    w.net.cut(y);
    w.net.run(1_000);
    y
}

#[test]
fn a_private_chain_does_not_take_a_running_node_over_after_a_pause() {
    let (mut w, a, b, x) = pool_and_private(1);
    let pools = w.net.best(a);
    // A pause of a window and a half. The private chain goes on at a third of the pool's rate: 24 shares' worth against
    // the 18 the pool's chain still shows, and the 28.8 its nodes remember.
    w.pass(3 * N / 2, &[(x, 1)]);
    w.meet(a, x);
    w.net.run(20_000);
    assert_eq!(w.net.best(a), pools, "at the end of the pause");
    // The pool is back. Its first share does not begin the comparison anew, nor do the next.
    let mut y = copy_of(&mut w, x);
    for shares in 1..=4 {
        w.net.find(b, w.at);
        w.net.run(2_000);
        w.meet(a, y);
        w.net.run(20_000);
        assert_eq!(w.stats(a).joined, 0, "after {shares} shares");
        assert!(w.net.has(a, &pools));
        assert_eq!(w.net.height(a), w.net.height(b));
        y = copy_of(&mut w, x);
    }
    // Nor hours later.
    w.pass(N, &[(b, 3), (x, 1)]);
    w.net.run(20_000);
    assert_eq!((w.stats(a).joined, w.stats(b).joined), (0, 0));
    assert_eq!(w.net.best(a), w.net.best(b));
    // It was weighed and found lighter each time: nothing of it was hashed.
    assert_eq!(w.stats(a).hashes_joining, 0);
    assert_eq!(w.stats(a).discouraged, 0);
}

#[test]
fn a_chain_with_more_work_takes_a_node_over_and_once_only() {
    let mut w = World::new(2);
    let (a, x) = (w.node(), w.node());
    w.pass_alone(4 * N, &[(a, 1), (x, 3)]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
    let (mut file, _) = ShareFile::open(&path, easy(36), &genesis, w.net.clock().unix).unwrap();
    file.save(w.net.nodes[a].engine_mut().chain_mut()).unwrap();
    w.meet(a, x);
    w.net.run(20_000);
    assert_eq!(w.net.best(a), w.net.best(x));
    assert_eq!((w.stats(a).joined, w.stats(x).joined), (1, 0));
    // What the chain it left was worth is no measure for the next one: it remembers what it sees of the new one.
    let past = &w.net.nodes[a].engine().memory().past;
    assert!(past.len() <= 2 * N as usize, "{} parts", past.len());
    // Three windows were hashed, each share once.
    let kept = w.net.nodes[a].engine().chain().len() as u64;
    assert_eq!(w.stats(a).hashes_joining, kept);
    // What it was given is enough to go on from, and to give on.
    w.pass(3, &[(a, 1), (x, 2)]);
    w.net.run(2_000);
    assert_eq!(w.net.best(a), w.net.best(x));
    let j = w.node();
    w.meet(j, a);
    w.net.run(20_000);
    assert_eq!(w.net.best(j), w.net.best(x));
    // The file holds the new chain alone.
    file.save(w.net.nodes[a].engine_mut().chain_mut()).unwrap();
    let (_, back) = ShareFile::open(&path, easy(36), &genesis, w.net.clock().unix).unwrap();
    assert_eq!(back.best(), w.net.best(a));
    assert_eq!(back.len(), w.net.nodes[a].engine().chain().len());
}

#[test]
fn a_node_that_joins_after_a_pause_finds_the_pools_chain_among_others() {
    // A pause of one window: the pool's chain still shows 36 shares' worth, the private one 24.
    for private_first in [true, false] {
        let (mut w, a, _, x) = pool_and_private(3);
        w.pass(N, &[(x, 1)]);
        let j = w.node();
        let (first, second) = if private_first { (x, a) } else { (a, x) };
        w.meet(j, first);
        w.net.run(20_000);
        assert_eq!(w.net.best(j), w.net.best(first));
        w.meet(j, second);
        w.net.run(20_000);
        assert_eq!(w.net.best(j), w.net.best(a));
        assert_eq!(
            w.stats(j).joined,
            1,
            "the private chain begins with its first share"
        );
        assert_eq!(w.stats(j).discouraged, 0);
    }
}

#[test]
fn a_node_that_joins_takes_a_chain_that_has_rested_for_long() {
    // Nothing of it is in the last two windows any more, so it is worth nothing; an empty chain gives way to it.
    let (mut w, a, _, _) = pool_and_private(17);
    w.pass_alone(2 * N + 3, &[]);
    let j = w.node();
    w.meet(j, a);
    w.net.run(20_000);
    assert_eq!(w.net.best(j), w.net.best(a));
    assert_eq!(w.stats(j).joined, 1);
}

#[test]
fn a_node_whose_clock_is_behind_takes_the_pools_chain_once_the_clock_is_right() {
    let (mut w, a, _, _) = pool_and_private(18);
    let j = w.node();
    w.net.nodes[j].slow = 2 * 3_600;
    w.net.run(200);
    w.meet(j, a);
    w.net.run(20_000);
    let nothing = *w.net.nodes[j].engine().chain().chain_id();
    assert_eq!(w.net.best(j), nothing, "all of it is in the future");
    w.net.nodes[j].slow = 0;
    // It asks again after ten minutes, and has held nothing against the peer.
    w.pass(21, &[(a, 3)]);
    w.net.run(5_000);
    assert_eq!(w.net.best(j), w.net.best(a));
    assert_eq!((w.stats(j).joined, w.stats(j).discouraged), (1, 0));
}

#[test]
fn a_node_that_was_away_goes_on_or_over_by_what_it_missed() {
    for (missed, joins) in [(2 * N - 2, 0), (5 * N, 1)] {
        let (mut w, a, b, x) = pool_and_private(4);
        // `b` is switched off, and the pool goes on with two thirds of its rate.
        w.net.cut(b);
        w.net.nodes[b].discarded = true;
        w.sees.retain(|n| *n != b);
        w.pass(missed, &[(a, 2), (x, 1)]);
        w.sees.push(b);
        w.net.nodes[b].discarded = false;
        w.pass(1, &[(a, 2)]);
        for other in [x, a] {
            w.meet(b, other);
            w.net.run(20_000);
        }
        assert_eq!(w.net.best(b), w.net.best(a), "{missed} missed");
        assert_eq!(w.stats(b).joined, joins, "{missed} missed");
        assert_eq!(w.stats(b).discouraged, 0);
    }
}

#[test]
fn a_restart_in_a_pause_does_not_make_a_node_one_that_was_away() {
    let dir = tempfile::tempdir().unwrap();
    let (mut w, a, _, x) = pool_and_private(5);
    let pools = w.net.best(a);
    w.pass(N, &[(x, 1)]);
    let config = w.config();
    w.sees.retain(|n| *n != a);
    w.net.restart(a, config, dir.path());
    w.pass(N / 2 - 1, &[(x, 1)]);
    w.sees.push(a);
    w.pass(1, &[(x, 1)]);
    w.meet(a, x);
    w.net.run(20_000);
    assert_eq!((w.net.best(a), w.stats(a).joined), (pools, 0));
    assert_eq!(w.net.nodes[a].engine().mine_on(), Some(pools));
}

#[test]
fn two_halves_of_a_pool_come_together_again() {
    for (left, right) in [(2, 1), (1, 1)] {
        let (mut w, a, b, _) = pool_and_private(6);
        let (c, d) = (w.node(), w.node());
        w.meet(c, a);
        w.meet(d, b);
        w.net.run(30_000);
        assert_eq!(w.net.best(c), w.net.best(d));
        // Two parts, `a` with `c` and `b` with `d`, that see nothing of each other for three windows.
        for n in [a, b, c, d] {
            let config = w.config();
            let dir = tempfile::tempdir().unwrap();
            w.net.restart(n, config, dir.path());
            w.net.see_tip(n, w.at);
        }
        w.meet(c, a);
        w.meet(d, b);
        w.pass(5 * N, &[(a, left), (b, right)]);
        assert_ne!(w.net.best(a), w.net.best(b));
        w.meet(a, b);
        let mut passed = 0;
        while !(w.follows(b, a) && w.follows(c, a) && w.follows(d, a)) {
            w.pass(1, &[(a, left), (b, right)]);
            passed += 1;
            assert!(passed < 4 * N, "{left} and {right}: still two chains");
        }
        w.net.run(30_000);
        assert!(w.follows(a, d) && w.follows(b, c), "{left} and {right}");
        for n in [a, b, c, d] {
            assert!(
                w.stats(n).joined <= 2,
                "{left}, {right}: {n} went to and fro"
            );
            assert_eq!(w.stats(n).discouraged, 0);
        }
    }
}

#[test]
fn a_node_whose_main_chain_is_behind_decides_nothing() {
    let mut w = World::new(7);
    let (a, x) = (w.node(), w.node());
    w.pass_alone(4 * N, &[(a, 1), (x, 3)]);
    // The main chain of `a` stands still for more than an hour.
    w.sees.retain(|n| *n != a);
    w.pass_alone(125, &[(a, 1), (x, 3)]);
    let own = w.net.best(a);
    w.meet(a, x);
    w.net.run(60_000);
    assert_eq!((w.net.best(a), w.stats(a).joined), (own, 0));
    // Then it catches up.
    w.net.see_tip(a, w.at);
    w.net.run(30_000);
    assert_eq!(w.net.best(a), w.net.best(x));
}

#[test]
fn work_on_main_blocks_that_are_not_on_the_active_chain_counts_for_nothing() {
    let (mut w, a, _, x) = pool_and_private(8);
    let pools = w.net.best(a);
    // Side blocks at every height, which every node's main chain knows: `x` finds three shares on each.
    let side = |h: u32| {
        BlockHash(ltr_crypto::sha256(
            &[&b"side"[..], &h.to_le_bytes()].concat(),
        ))
    };
    for h in 0..200 {
        let same = w.net.headers[&main_id(h)];
        w.net.headers.insert(side(h), same);
    }
    let miners = [(x, 3)];
    w.pass_with(N, &miners, |net, n, h| {
        net.find_at(n, side(h)).ne(&pools).then_some(())
    });
    w.meet(a, x);
    w.net.run(20_000);
    assert_eq!((w.net.best(a), w.stats(a).joined), (pools, 0));
    // For a node whose main chain has them, they do count.
    let b = w.node();
    w.net.nodes[b].branch = (0..200).map(|h| (h, side(h))).collect();
    let mut tip = w.net.tip;
    tip.hash = side(w.at);
    w.net.see(b, tip);
    w.meet(b, a);
    w.net.run(20_000);
    w.meet(b, x);
    w.net.run(20_000);
    assert_eq!(w.net.best(b), w.net.best(x));
}

/// Every hash meets every share target, and none a main block's: whoever uses it believes any share.
struct Anything;

impl PowHasher for Anything {
    fn name(&self) -> &'static str {
        "anything"
    }

    fn hash(&self, _: &BlockHash, _: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        Ok(Hash256::from_bytes([0x11; 32]))
    }
}

#[test]
fn a_forged_share_in_a_loaded_chain_costs_few_hashes_and_its_peers_address() {
    // Only the newest shares of the private chain have a proof of work; what it claims is twice as much as the pool has.
    // Shares are proved in random order, or it would cost a hash for each of those first.
    let mut w = World::new(9);
    let (a, x) = (w.node(), w.node_with(w.config(), Arc::new(Anything)));
    let (mut i, last) = (0, w.at + 4 * N);
    w.net.ticks_slowly(true);
    w.pass_with(4 * N, &[(a, 3), (x, 6)], |net, n, h| {
        if n != x || h > last - 8 {
            return None;
        }
        i += 1;
        let best = net.best(x);
        let (s, b) = net.make(x, best, h, 9);
        net.feed(x, Input::Mined(Box::new(forged(&s, i)), Box::new(b)));
        Some(())
    });
    w.net.ticks_slowly(false);
    let own = w.net.best(a);
    // Nothing is left of what both began with, so the other chain is loaded.
    assert!(w.net.nodes[a].engine().chain().base() > 1);
    w.meet(a, x);
    w.net.run(20_000);
    assert_eq!((w.net.best(a), w.stats(a).joined), (own, 0));
    assert_eq!((w.stats(a).discouraged, w.stats(a).bad_work), (1, 1));
    let hashes = w.stats(a).hashes_joining;
    assert!(hashes < 24, "{hashes} hashes before a forged one");
    assert!(!w.net.linked(a, x));
}

/// RandomX as its engine keeps it: two caches, one key each. To make one takes a second.
#[derive(Default)]
struct Caches(Mutex<Keys>);

#[derive(Default)]
struct Keys {
    held: Vec<BlockHash>,
    pinned: Vec<BlockHash>,
    /// Caches made, and those of them for a key that nobody had pinned, which the real one makes every ten seconds at most.
    made: usize,
    not_pinned: usize,
}

impl PowHasher for Caches {
    fn name(&self) -> &'static str {
        "two caches"
    }

    fn hash(&self, key: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        let mut all = self.0.lock().unwrap();
        if let Some(i) = all.held.iter().position(|k| k == key) {
            all.held.remove(i);
        } else {
            all.made += 1;
            all.not_pinned += usize::from(!all.pinned.contains(key));
            if all.held.len() == 2 {
                all.held.remove(0);
            }
        }
        all.held.push(*key);
        ltr_consensus::testkit::Sha256dPow.hash(key, header)
    }

    fn pin(&self, keys: &[BlockHash]) {
        self.0.lock().unwrap().pinned = keys.to_vec();
    }
}

#[test]
fn a_joiner_proves_a_chain_of_many_randomx_keys_one_key_after_the_other() {
    let mut w = World::new(14);
    // A key for ten main blocks, so a chain of three windows has four or five.
    for m in w.net.headers.values_mut() {
        m.child_seed = main_id(m.height / 10 * 10);
    }
    let a = w.node();
    w.pass_alone(4 * N, &[(a, 3)]);
    let pow = Arc::new(Caches::default());
    let j = w.node_with(w.config(), Arc::clone(&pow) as Arc<dyn PowHasher>);
    w.meet(j, a);
    w.net.run(30_000);
    assert_eq!((w.net.best(j), w.stats(j).joined), (w.net.best(a), 1));
    let hashes = w.stats(j).hashes_joining;
    assert!(hashes > 100, "{hashes}");
    let all = pow.0.lock().unwrap();
    // Some of each key first, then the rest of each.
    assert!((4..=9).contains(&all.made), "{} caches", all.made);
    assert_eq!(all.not_pinned, 0);
}

/// `s` with another payout lock under the same header. The commitment is made to fit, so only the coinbase can tell.
fn with_other_data(s: &Share, chain_id: &Hash256) -> Share {
    let mut s = s.clone();
    s.data.payout = lock(666);
    recommit(&mut s, chain_id);
    s
}

fn recommit(s: &mut Share, chain_id: &Hash256) {
    let extra = s.cb_witness[37..].to_vec();
    s.cb_witness = witness_item(chain_id, &s.data, &extra).unwrap();
}

/// The data that a hostile peer changes under the pool's own headers.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    Nothing,
    /// The payout lock of every twentieth share, which every coinbase of the next window depends on.
    Locks,
    /// What the coinbase of this one share, counted down from the best one, has to give out. No other depends on it.
    Value(u64),
    /// The height of every share, by so many: only the coinbases can tell, or the clock.
    Higher(u64),
}

/// A peer that offers the chain of node `of` with this change in it, and with `top` as its last share. Asked for what
/// comes after a share, it first gives one whose parent nobody has, so that its chain is loaded apart. Counts the shares it
/// has changed.
fn offers(of: usize, change: Change, top: Option<Share>) -> (cluster::Script, Rc<Cell<u32>>) {
    let changed = Rc::new(Cell::new(0));
    let count = Rc::clone(&changed);
    let offers = script(move |look, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        let chain = look.nodes[of].engine().chain();
        let whole = *chain.chain_id();
        let Seen::Got(l, m) = seen else {
            return acts;
        };
        if ready {
            let best = top.as_ref().map_or_else(|| chain.best(), Share::id);
            acts.push(Act::Send(l, Message::ShareInv(vec![best])));
        }
        let Message::GetShares { locator, stop } = m else {
            return acts;
        };
        if locator.first() != Some(&whole) && locator.get(1) != Some(&whole) {
            let mut s = top.clone().expect("a share the node does not know");
            s.data.parent = Hash256::from_bytes([0x42; 32]);
            recommit(&mut s, &whole);
            acts.push(Act::Send(l, Message::Shares(vec![s.id()])));
            acts.push(Act::Send(l, Message::Share(Box::new(s))));
            return acts;
        }
        let top_height = chain.height(&chain.best()).unwrap();
        let mut given: Vec<Share> = chain
            .answer(&locator, &stop, 500)
            .iter()
            .map(|id| match chain.share(id).unwrap() {
                s if change == Change::Locks && s.data.height.is_multiple_of(20) => {
                    count.set(count.get() + 1);
                    with_other_data(s, &whole)
                }
                s if matches!(change, Change::Value(n) if s.data.height + n == top_height) => {
                    let mut s = s.clone();
                    s.data.coinbase_value += 1;
                    recommit(&mut s, &whole);
                    count.set(count.get() + 1);
                    s
                }
                s => match change {
                    Change::Higher(by) => {
                        let mut s = s.clone();
                        s.data.height += by;
                        recommit(&mut s, &whole);
                        count.set(count.get() + 1);
                        s
                    }
                    _ => s.clone(),
                },
            })
            .collect();
        given.extend(top.clone().filter(|t| locator.first() != Some(&t.id())));
        let ids = given.iter().map(Share::id).collect();
        acts.push(Act::Send(l, Message::Shares(ids)));
        acts.extend(
            given
                .into_iter()
                .map(|s| Act::Send(l, Message::Share(Box::new(s)))),
        );
        acts
    });
    (offers, changed)
}

#[test]
fn the_pools_own_headers_with_other_data_are_not_taken() {
    let (mut w, a, _, _) = pool_and_private(10);
    let (script, changed) = offers(a, Change::Locks, None);
    let h = w.net.hostile(script);
    let j = w.node();
    w.meet(j, h);
    w.net.run(30_000);
    assert!(changed.get() > 0);
    let empty: ShareId = *w.net.nodes[j].engine().chain().chain_id();
    assert_eq!((w.net.best(j), w.stats(j).joined), (empty, 0));
    assert_eq!(w.stats(j).discouraged, 1);
    // The next peer is honest.
    w.meet(j, a);
    w.net.run(20_000);
    assert_eq!(w.net.best(j), w.net.best(a));
}

/// The height of the oldest share is on trust, up to what a chain can have reached by now (§8.6). One that is beyond it is
/// too early, which can be this node's clock's fault. One within it is looked at, and there the coinbases tell.
#[test]
fn a_chain_that_begins_too_high_for_the_clock_is_not_taken_and_not_held_against_its_peer() {
    for (after, is_early) in [(3_600, true), (-3_600, false)] {
        let (mut w, a, b, _) = pool_and_private(10);
        let now = w.net.clock().unix;
        let (script, changed) = offers(a, Change::Higher(now.strict_add_signed(after)), None);
        let h = w.net.hostile(script);
        let j = w.node();
        w.meet(j, h);
        w.net.run(30_000);
        assert!(changed.get() > 0);
        let s = w.stats(j);
        assert_eq!((s.joined, s.hashes_joining), (0, 0));
        assert_eq!(s.discouraged, u64::from(!is_early));
        assert_eq!(w.net.linked(j, h), is_early);
        // And it does not keep the pool's own chain out.
        w.meet(j, b);
        w.net.run(20_000);
        assert_eq!(w.net.best(j), w.net.best(b));
    }
}

#[test]
fn a_joiner_hashes_nothing_of_a_chain_whose_headers_are_not_for_its_data() {
    let (mut w, a, b, _) = pool_and_private(10);
    let j = w.node();
    for i in 0..4 {
        let (script, changed) = offers(a, Change::Locks, None);
        let h = w.net.hostile(script);
        w.meet(j, h);
        w.net.run(30_000);
        assert!(changed.get() > 0);
        let s = w.stats(j);
        assert_eq!((s.discouraged, s.joined, s.hashes_joining), (i + 1, 0, 0));
    }
    // An honest peer costs what a chain costs: all but its first four shares, which only lead in.
    w.meet(j, b);
    w.net.run(20_000);
    assert_eq!(w.net.best(j), w.net.best(b));
    let kept = w.net.nodes[b].engine().chain().len() as u64;
    let s = w.stats(j);
    assert_eq!((s.joined, s.hashes_joining), (1, kept - 4));
}

#[test]
fn a_joiner_takes_a_pool_however_many_of_its_shares_are_blocks() {
    // The number of lots in a coinbase depends on that (`K_eff`), and a joiner does not know it before the hashes. With 36
    // payout locks of the same weight each number gives another coinbase.
    let bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    for (every, lots) in [(u16::MAX, 64), (7, 32), (3, 16)] {
        let mut w = World::new(12);
        let a = w.node();
        for h in 21..21 + 4 * N {
            w.net.headers.get_mut(&main_id(h)).unwrap().child_bits = bits;
        }
        w.net.ticks_slowly(true);
        let mut made = 0;
        w.pass_with(4 * N, &[(a, 3)], |net, n, at| {
            made += 1;
            let (mut s, mut b) = net.make(n, net.best(n), at, made % 36);
            if made.is_multiple_of(every) {
                mine_block(&mut s);
                b.header = s.header;
            }
            net.feed(n, Input::Mined(Box::new(s), Box::new(b)));
            Some(())
        });
        w.net.ticks_slowly(false);
        let best = w.net.best(a);
        let chain = w.net.nodes[a].engine_mut().chain_mut();
        let mut at = best;
        for _ in 0..36 {
            assert_eq!(chain.k_eff_after(&at), Some(lots));
            at = chain.share(&at).unwrap().data.parent;
        }
        assert!(chain.base() > 1);
        let j = w.node();
        w.meet(j, a);
        w.net.run(30_000);
        assert_eq!((w.net.best(j), w.stats(j).joined), (best, 1), "{lots} lots");
    }
}

#[test]
fn headers_that_a_joiner_has_hashed_are_not_hashed_again_for_the_next_peer() {
    let (mut w, a, b, _) = pool_and_private(10);
    let j = w.node();
    let kept = w.net.nodes[a].engine().chain().len() as u64;
    let (mut before, mut late) = (0, 0);
    for i in 0..8 {
        // One share among the two windows checked in full, which a sample of the coinbases can miss.
        let (script, changed) = offers(a, Change::Value(i), None);
        let h = w.net.hostile(script);
        w.meet(j, h);
        w.net.run(30_000);
        assert!(changed.get() > 0);
        assert_eq!((w.stats(j).discouraged, w.stats(j).joined), (i + 1, 0));
        let hashes = w.stats(j).hashes_joining;
        match hashes - before {
            0 => {}
            // All but the first four, which only lead in, and once for all of these peers.
            n => assert_eq!((before, n), (0, kept - 4), "peer {i}"),
        }
        late += u32::from(hashes > 0);
        before = hashes;
    }
    assert!(late > 1, "the sample found all but {late}");
    // The pool goes on, and an honest peer costs what is new since.
    w.pass(1, &[(a, 3)]);
    w.meet(j, b);
    w.net.run(20_000);
    assert_eq!(w.net.best(j), w.net.best(b));
    let new = w.stats(j).hashes_joining - before;
    assert!((1..=3).contains(&new), "{new} hashes");
}

#[test]
fn a_running_node_does_not_hash_its_own_chain_again() {
    // What is computed is the proof of work of the one share it does not know.
    for (change, forge, done, failed) in [
        (true, false, 0, 0),
        (false, true, 0, 1),
        (false, false, 1, 0),
    ] {
        let (mut w, a, b, _) = pool_and_private(10);
        // A share more on the pool's chain, which makes it worth more than the node's own; the node does not know it.
        w.net.cut(b);
        w.net.run(1_000);
        let own = w.net.best(a);
        let (mut top, _) = w.net.make(b, own, w.at, 9);
        if forge {
            top = forged(&top, 1);
        }
        let data = [Change::Nothing, Change::Locks][usize::from(change)];
        let (script, changed) = offers(a, data, Some(top.clone()));
        let h = w.net.hostile(script);
        w.meet(a, h);
        w.net.run(30_000);
        let s = w.stats(a);
        assert_eq!((s.hashes_joining, s.bad_work), (done, failed));
        // Whoever made up a share, or changed one, is gone; a true chain is taken.
        let bad = u64::from(change || forge);
        assert_eq!((s.discouraged, s.joined), (bad, 1 - bad));
        assert_eq!(changed.get() > 0, change);
        assert_eq!(w.net.linked(a, h), bad == 0);
        let best = if bad == 0 { top.id() } else { own };
        assert_eq!(w.net.best(a), best);
    }
}

#[test]
fn a_running_node_looks_at_the_coinbases_of_the_shares_it_does_not_know() {
    // The pool's own chain, and on it a real header over other data: that one share is what the sample has to be of.
    for seed in 10..14 {
        let (mut w, a, b, _) = pool_and_private(seed);
        w.net.cut(b);
        w.net.run(1_000);
        let (mut top, _) = w.net.make(b, w.net.best(a), w.at, 9);
        top.data.coinbase_value += 1;
        recommit(&mut top, w.net.nodes[a].engine().chain().chain_id());
        let h = w.net.hostile(offers(a, Change::Nothing, Some(top)).0);
        w.meet(a, h);
        w.net.run(30_000);
        let s = w.stats(a);
        assert_eq!((s.discouraged, s.joined, s.hashes_joining), (1, 0, 0));
    }
}

#[test]
fn a_main_block_the_node_has_seen_is_not_asked_for_again() {
    let (mut w, a, b, _) = pool_and_private(10);
    let bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    let head = w.net.headers.get_mut(&main_id(w.at + 1)).unwrap();
    head.child_bits = bits;
    w.pass(1, &[]);
    let (mut s, mut block) = w.net.make(a, w.net.best(a), w.at, 9);
    mine_block(&mut s);
    block.header = s.header;
    let id = s.id();
    w.net.feed(a, Input::Mined(Box::new(s), Box::new(block)));
    w.net.run(1_000);
    assert_eq!((w.net.best(a), w.net.best(b)), (id, id));
    w.net.cut(b);
    w.net.run(1_000);
    let (top, _) = w.net.make(b, id, w.at, 9);
    // The peer says nothing when it is asked for the block, and it is not on the node's main chain any more.
    w.net.nodes[a].lacks.insert(BlockHash(id));
    let h = w
        .net
        .hostile(offers(a, Change::Nothing, Some(top.clone())).0);
    w.meet(a, h);
    w.net.run(30_000);
    assert_eq!((w.net.best(a), w.stats(a).joined), (top.id(), 1));
    assert_eq!(w.net.nodes[a].engine().chain().is_block(&id), Some(true));
}

/// Each names four uncles, and a node keeps five times as many shares as heights. Cheap uncles are enough for that (§9),
/// so it is the pool's chain as any other.
#[test]
fn a_joiner_takes_a_chain_with_every_uncle_there_can_be() {
    let mut w = World::new(21);
    w.net = Net::new(21, easy(130));
    (w.net.tip.hash, w.net.tip.height) = (main_id(w.at), w.at);
    let a = w.node();
    w.net.ticks_slowly(true);
    for round in 0..440 {
        if round % 3 == 0 {
            w.at += 1;
            w.net.see_tip(a, w.at);
        }
        let parent = w.net.best(a);
        for who in 0..5 {
            let (s, b) = w.net.make(a, parent, w.at, who);
            w.net.feed(a, Input::Mined(Box::new(s), Box::new(b)));
        }
        w.net.run(10_000);
    }
    w.net.ticks_slowly(false);
    let chain = w.net.nodes[a].engine().chain();
    let heights = usize::try_from(w.net.height(a) - chain.base()).unwrap() + 1;
    assert!(chain.base() > 1 && heights >= 395, "{heights} heights kept");
    // The newest five have no share yet that names them.
    assert!(chain.len() >= 5 * (heights - 1), "{} shares", chain.len());
    let j = w.node();
    w.meet(j, a);
    let took = w.net.until(300_000, |n| n.best(j) == n.best(a));
    let s = w.stats(j);
    assert!(took.is_some() && s.joined == 1, "{s:?}");
}

#[test]
fn an_inbound_peers_chain_has_a_limit_in_bytes() {
    // Every share of a chain that is ten times as long as what a node keeps, from the eleventh on, each with the paths of
    // a block of 65 transactions.
    let mut all = std::collections::BTreeMap::new();
    let mut w = World::new(15);
    let a = w.node();
    let tx = |lock_time| Transaction {
        version: 2,
        inputs: Vec::new(),
        outputs: Vec::new(),
        lock_time,
    };
    let txs: Vec<Transaction> = (0..64).map(tx).collect();
    while all.len() < 1_200 {
        w.net.ticks_slowly(true);
        w.pass_with(N, &[(a, 3)], |net, n, at| {
            let (s, b) = net.make_with(n, net.best(n), at, 1, txs.clone());
            net.feed(n, Input::Mined(Box::new(s), Box::new(b)));
            Some(())
        });
        w.net.ticks_slowly(false);
        let chain = w.net.nodes[a].engine().chain();
        let mut id = chain.best();
        while let Some(s) = chain.share(&id) {
            assert_eq!(s.encoded_len(), s.encode().len());
            all.insert(s.data.height, s.clone());
            id = s.data.parent;
        }
    }
    let all: Vec<Share> = all.into_values().skip(10).collect();
    let size: usize = all.iter().map(Share::encoded_len).sum();
    // A node keeps 113 heights, with four uncles each at most, and takes in 1,024 shares more; from an inbound peer so many
    // of 500 bytes.
    let most = 113 * 5 + 1_024;
    assert!(size > most * 500 && all.len() < most, "{size} bytes");
    for inbound in [true, false] {
        let all = all.clone();
        let h = w.net.hostile(script(move |_, seen| {
            let mut acts = Vec::new();
            let ready = shake(&seen, &mut acts, 7);
            if let Seen::Got(l, m) = seen {
                if ready {
                    let last = all.last().unwrap().id();
                    acts.push(Act::Send(l, Message::ShareInv(vec![last])));
                }
                if let Message::GetShares { locator, .. } = m {
                    let after = all.iter().position(|s| locator.contains(&s.id()));
                    let next = all.iter().skip(after.map_or(0, |i| i + 1)).take(500);
                    let ids = next.clone().map(Share::id).collect();
                    acts.push(Act::Send(l, Message::Shares(ids)));
                    acts.extend(next.map(|s| Act::Send(l, cluster::share(s))));
                }
            }
            acts
        }));
        let j = w.node();
        if inbound {
            w.net.connect(h, j);
        } else {
            w.meet(j, h);
        }
        for _ in 0..7 {
            w.net.see_tip(j, w.at);
            w.net.run(60_000);
        }
        let s = w.stats(j);
        assert_eq!(s.joined, u64::from(!inbound), "inbound: {inbound}, {s:?}");
        assert_eq!((s.hashes_joining == 0, s.discouraged), (inbound, 0));
    }
}

/// Follows node `a`. Asked for the second time, for its whole chain, it names the pool's shares and gives one every 20
/// seconds. Counts how often it was asked and how often its connection was ended.
fn by_drops(a: usize) -> (cluster::Script, Rc<Cell<(u32, u32)>>) {
    let mut left: Vec<ShareId> = Vec::new();
    let seen_by_it = Rc::new(Cell::new((0, 0)));
    let count = Rc::clone(&seen_by_it);
    let mut next = 0;
    let mut link = 0;
    let drops = script(move |look, seen| {
        let (asked, closed) = count.get();
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        let chain = look.nodes[a].engine().chain();
        if let Seen::Got(l, m) = seen {
            link = l;
            if ready {
                acts.push(Act::Send(l, Message::ShareInv(vec![chain.best()])));
            }
            if let Message::GetShares { locator, stop } = m {
                left = chain.answer(&locator, &stop, 500);
                acts.push(Act::Send(l, Message::Shares(left.clone())));
                count.set((asked + 1, closed));
                if asked == 0 {
                    let all = left.drain(..).map(|id| chain.share(&id).unwrap().clone());
                    acts.extend(all.map(|s| Act::Send(l, Message::Share(Box::new(s)))));
                }
                left.reverse();
            }
        } else if let Seen::Closed(_) = seen {
            count.set((asked, closed + 1));
        } else if look.ms >= next
            && let Some(s) = left.pop().and_then(|id| chain.share(&id))
        {
            next = look.ms + 20_000;
            acts.push(Act::Send(link, Message::Share(Box::new(s.clone()))));
        }
        acts
    });
    (drops, seen_by_it)
}

#[test]
fn a_peer_that_gives_its_chain_by_drops_does_not_keep_the_others_out() {
    let (mut w, a, _, _) = pool_and_private(11);
    let (drops, count) = by_drops(a);
    let h = w.net.hostile(drops);
    let j = w.node();
    w.meet(j, h);
    w.net.run(30_000);
    w.meet(j, a);
    let took = w.net.until(60_000, |n| n.best(j) == n.best(a));
    assert!(took.is_some(), "it never joined");
    assert_eq!(count.get().1, 1, "the slow one is cut");
}

/// A node that joins, with `peers` inbound peers of `groups` network groups that give the chain of node `a` by drops; and
/// how many of them were asked for the whole of it so far.
fn besieged(peers: usize, groups: usize) -> (World, usize, usize, impl Fn() -> usize) {
    let (mut w, a, _, _) = pool_and_private(11);
    let j = w.node();
    let mut counts = Vec::new();
    for i in 0..peers {
        let (drops, count) = by_drops(a);
        let h = w.net.hostile(drops);
        let addr = format!("100.{}.{i}.1:1000", 1 + i % groups);
        w.net.nodes[h].addr = addr.parse().unwrap();
        w.net.connect(h, j);
        counts.push(count);
    }
    w.net.run(1_000);
    let tried = move || counts.iter().filter(|c| c.get().0 > 1).count();
    (w, a, j, tried)
}

#[test]
fn the_chains_of_some_inbound_groups_do_not_keep_anothers_out() {
    // The honest peer connects last. Every other group has one turn before it, of a minute and a minute's rest.
    for (peers, groups, most) in [(8, 1, 8), (3, 3, 12), (44, 11, 28)] {
        let (mut w, a, j, tried) = besieged(peers, groups);
        w.net.connect(a, j);
        let mut minutes = 0;
        while w.net.best(j) != w.net.best(a) && minutes < 90 {
            w.net.see_tip(j, w.at);
            w.net.see_tip(a, w.at);
            w.net.run(60_000);
            minutes += 1;
        }
        assert!(minutes <= most, "{peers} of {groups} groups: {minutes} min");
        assert_eq!(tried(), groups);
    }
}

#[test]
fn a_group_of_inbound_peers_takes_a_tenth_of_the_time_and_all_together_a_half() {
    // In the hour after the first five minutes, with a turn a minute long.
    for (peers, groups, turns) in [(12, 1, 6..=7), (50, 25, 25..=31)] {
        let (mut w, _, j, tried) = besieged(peers, groups);
        for _ in 0..65 {
            w.net.see_tip(j, w.at);
            w.net.run(60_000);
        }
        assert!(turns.contains(&tried()), "{groups}: {} turns", tried());
    }
}

#[test]
fn a_joiner_loads_from_a_peer_it_chose_before_one_that_connected_to_it() {
    // The peer it chose comes after so many seconds: before the other's chain is asked for, and while it is loaded.
    for (after, asked) in [(10, 1), (310, 2)] {
        let (mut w, a, _, _) = pool_and_private(11);
        let (drops, count) = by_drops(a);
        let h = w.net.hostile(drops);
        let j = w.node();
        w.net.connect(h, j);
        w.net.run(after * 1_000);
        assert_eq!(count.get().0, asked);
        w.net.see_tip(j, w.at);
        w.net.see_tip(a, w.at);
        w.meet(j, a);
        let took = w.net.until(10_000, |n| n.best(j) == n.best(a));
        assert!(took.is_some(), "it waits for the one that connected to it");
        assert_eq!((count.get().0, w.stats(j).joined), (asked, 1));
    }
}

#[test]
fn a_node_that_joined_hears_three_groups_before_it_mines() {
    let (mut w, a, b, _) = pool_and_private(12);
    let c = w.node();
    w.meet(c, a);
    w.net.run(20_000);
    let mut config = w.config();
    config.hear = 3;
    let mines = |w: &World, n: usize| w.net.nodes[n].engine().mine_on();
    let j = w.node_with(config.clone(), Arc::new(ltr_consensus::testkit::Sha256dPow));
    for peer in [a, b] {
        w.meet(j, peer);
        w.net.run(20_000);
        assert_eq!(w.net.best(j), w.net.best(a));
        assert_eq!(mines(&w, j), None, "one or two groups are not enough");
    }
    w.meet(j, c);
    w.net.run(5_000);
    assert_eq!(mines(&w, j), Some(w.net.best(a)));
    // With fewer in reach it waits two minutes, and the first node of a pool too.
    let (k, alone) = (
        w.node_with(config.clone(), Arc::new(ltr_consensus::testkit::Sha256dPow)),
        w.node_with(config, Arc::new(ltr_consensus::testkit::Sha256dPow)),
    );
    w.meet(k, a);
    w.net.run(90_000);
    assert_eq!((mines(&w, k), mines(&w, alone)), (None, None));
    w.net.run(60_000);
    assert_eq!(mines(&w, k), Some(w.net.best(a)));
    assert_eq!(
        mines(&w, alone),
        Some(*w.net.nodes[alone].engine().chain().chain_id())
    );
}

#[test]
fn peers_heard_while_the_main_chain_stood_still_are_not_heard_again() {
    let (mut w, a, ..) = pool_and_private(31);
    let mut config = w.config();
    config.hear = 3;
    // Two nodes begin beside a main chain whose newest block is two hours old; one knows a peer.
    w.net.tip.time = w.net.clock().unix - 7_200;
    let [alone, j] = [(); 2].map(|()| {
        let pow = Arc::new(ltr_consensus::testkit::Sha256dPow);
        w.net.node_with(config.clone(), pow)
    });
    w.meet(j, a);
    let mines = |w: &World, n: usize| w.net.nodes[n].engine().mine_on();
    let own = Some(*w.net.nodes[alone].engine().chain().chain_id());
    w.net.run(90_000);
    assert_eq!(mines(&w, alone), None);
    w.net.run(60_000);
    assert_eq!((mines(&w, alone), mines(&w, j)), (own, None));
    // The other cannot weigh the pool's chain without the main chain, and waits for that half an hour.
    w.net.ticks_slowly(true);
    w.net.run(1_800_000);
    w.net.ticks_slowly(false);
    assert_eq!(mines(&w, j), own);
    // There is a block. The first goes on; the second can load that chain now, and does so before it mines any more.
    w.net.see_tip(alone, w.at + 1);
    assert_eq!(mines(&w, alone), own);
    w.net.see_tip(j, w.at + 1);
    assert_eq!(mines(&w, j), None);
    let best = w.net.best(a);
    assert!(w.net.until(60_000, |n| n.best(j) == best).is_some());
}

#[test]
fn a_peer_that_offers_the_same_poor_chain_again_and_again_is_not_loaded_each_time() {
    // `x` serves its own chain, and says every second that it has the pool's best share too.
    let (mut w, a, _, x) = pool_and_private(13);
    let asked = Rc::new(Cell::new(0));
    for inbound in [false, true] {
        let count = Rc::clone(&asked);
        let (mut link, mut next) = (None, 0);
        count.set(0);
        let h = w.net.hostile(script(move |look, seen| {
            let mut acts = Vec::new();
            let ready = shake(&seen, &mut acts, 7 + u64::from(inbound));
            let own = look.nodes[x].engine().chain();
            match seen {
                Seen::Got(l, _) if ready => link = Some(l),
                Seen::Got(l, Message::GetShares { locator, stop }) => {
                    count.set(count.get() + usize::from(locator.len() == 1));
                    let ids = own.answer(&locator, &stop, 500);
                    acts.push(Act::Send(l, Message::Shares(ids.clone())));
                    let share = |id| Message::Share(Box::new(own.share(id).unwrap().clone()));
                    acts.extend(ids.iter().map(|id| Act::Send(l, share(id))));
                }
                Seen::Tick if look.ms >= next => {
                    next = look.ms + 1_000;
                    let pools = look.nodes[a].engine().chain().best();
                    let both = Message::ShareInv(vec![pools, own.best()]);
                    acts.extend(link.map(|l| Act::Send(l, both)));
                }
                _ => {}
            }
            acts
        }));
        if inbound {
            w.net.connect(h, a);
        } else {
            w.meet(a, h);
        }
        // Forty minutes: at once (or after five minutes), ten and thirty minutes later.
        for _ in 0..39 {
            w.net.see_tip(a, w.at);
            w.net.run(60_000);
        }
        assert_eq!(asked.get(), 3, "inbound: {inbound}");
        assert_eq!(w.stats(a).joined, 0);
        w.net.cut(h);
        w.net.nodes[h].discarded = true;
        w.net.run(1_000);
    }
}

#[test]
fn of_two_chains_of_equal_worth_each_node_keeps_its_own() {
    let mut w = World::new(14);
    let (a, x) = (w.node(), w.node());
    w.pass_alone(7 * N, &[(a, 2), (x, 2)]);
    w.meet(a, x);
    w.net.run(60_000);
    assert_eq!((w.stats(a).joined, w.stats(x).joined), (0, 0));
    assert_ne!(w.net.best(a), w.net.best(x));
    // One share more decides, for both.
    w.net.find(x, w.at);
    w.net.run(12 * 60_000);
    assert_eq!((w.stats(a).joined, w.stats(x).joined), (1, 0));
    assert_eq!(w.net.best(a), w.net.best(x));
}

#[test]
fn a_main_block_in_a_loaded_chain_counts_only_with_its_block() {
    let (mut w, a, _, _) = pool_and_private(15);
    let bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    let head = w.net.headers.get_mut(&main_id(w.at + 1)).unwrap();
    head.child_bits = bits;
    w.pass(1, &[]);
    let best = w.net.best(a);
    let (mut s, mut b) = w.net.make(a, best, w.at, 9);
    mine_block(&mut s);
    b.header = s.header;
    let id = s.id();
    w.net.feed(a, Input::Mined(Box::new(s), Box::new(b)));
    w.net.run(1_000);
    assert_eq!(w.net.best(a), id);
    // A peer gives the whole chain and keeps quiet when asked for the block.
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let h = w.net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        let chain = look.nodes[a].engine().chain();
        match seen {
            Seen::Got(l, _) if ready => {
                acts.push(Act::Send(l, Message::ShareInv(vec![chain.best()])));
            }
            Seen::Got(l, Message::GetShares { locator, stop }) => {
                let ids = chain.answer(&locator, &stop, 500);
                acts.push(Act::Send(l, Message::Shares(ids.clone())));
                let share = |id| Message::Share(Box::new(chain.share(id).unwrap().clone()));
                acts.extend(ids.iter().map(|id| Act::Send(l, share(id))));
            }
            Seen::Got(_, Message::GetFullBlock(_)) => count.set(count.get() + 1),
            _ => {}
        }
        acts
    }));
    // The joining node's own main chain does not have the block either.
    let j = w.node();
    w.net.nodes[j].lacks.insert(BlockHash(id));
    w.meet(j, h);
    w.net.run(90_000);
    assert_eq!((asked.get(), w.stats(j).joined), (1, 0));
    assert_eq!(w.stats(j).discouraged, 0, "it may not have it any more");
    // An honest peer has it.
    w.meet(j, a);
    w.net.run(20_000);
    assert_eq!((w.net.best(j), w.stats(j).joined), (id, 1));
}

#[test]
fn a_joiner_whose_own_copy_of_a_block_is_damaged_asks_its_peer() {
    let (mut w, a, _, _) = pool_and_private(17);
    let bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    let head = w.net.headers.get_mut(&main_id(w.at + 1)).unwrap();
    head.child_bits = bits;
    w.pass(1, &[]);
    let (mut s, mut b) = w.net.make(a, w.net.best(a), w.at, 9);
    mine_block(&mut s);
    b.header = s.header;
    let id = s.id();
    let mut damaged = b.clone();
    damaged.txs[0].outputs[0].value = ltr_primitives::Amount::from_units(1);
    w.net.feed(a, Input::Mined(Box::new(s), Box::new(b)));
    w.net.run(1_000);
    assert_eq!(w.net.best(a), id);
    // The pool's node has the block among its newest ones; what the other one finds on its disk is not it.
    w.net.public.insert(BlockHash(id), Arc::new(damaged));
    let j = w.node();
    w.meet(j, a);
    w.net.run(20_000);
    assert_eq!((w.net.best(j), w.stats(j).joined), (id, 1));
    assert_eq!(
        (w.stats(j).discouraged, w.net.nodes[j].blocks_received),
        (0, 1)
    );
}

#[test]
fn a_node_that_joined_gives_the_next_one_the_blocks_it_was_given() {
    let (mut w, a, _, _) = pool_and_private(16);
    let bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    // Two main blocks among the pool's shares, one after the other; nobody else's Lataris node has them.
    let mut ids = Vec::new();
    for _ in 0..2 {
        w.net
            .headers
            .get_mut(&main_id(w.at + 1))
            .unwrap()
            .child_bits = bits;
        w.pass(1, &[]);
        let (mut s, mut b) = w.net.make(a, w.net.best(a), w.at, 9);
        mine_block(&mut s);
        b.header = s.header;
        ids.push(BlockHash(s.id()));
        w.net.feed(a, Input::Mined(Box::new(s), Box::new(b)));
        w.net.run(1_000);
    }
    let (j, k) = (w.node(), w.node());
    for n in [j, k] {
        w.net.nodes[n].lacks.extend(ids.clone());
    }
    w.meet(j, a);
    w.net.run(20_000);
    assert_eq!((w.net.best(j), w.stats(j).joined), (ids[1].0, 1));
    // It handed them in, a block before the one that may stand on it.
    assert_eq!(w.net.nodes[j].submitted, ids);
    w.net.nodes[a].discarded = true;
    w.net.cut(a);
    w.meet(k, j);
    w.net.run(20_000);
    assert_eq!((w.net.best(k), w.stats(k).joined), (ids[1].0, 1));
}

/// The Lataris node of a share-chain node is off for so many main blocks. The share-chain node keeps its peers, and goes
/// on by itself when the Lataris node is back.
#[test]
fn a_node_whose_lataris_node_was_off_catches_up_by_itself() {
    for blocks in [4, 20, 60, 120] {
        // Two hours are far less than what is kept, as on the test network.
        let mut w = World::with(21, easy(240));
        let (a, b) = (w.node(), w.node());
        w.meet(b, a);
        w.pass(8, &[(a, 3)]);
        w.net.run(5_000);
        let old = w.net.best(b);
        assert_eq!(w.net.best(a), old);
        // Off: it answers no question, and says nothing of its tip.
        w.sees.retain(|n| *n != b);
        let new = (w.at + 1..=w.at + blocks).map(main_id);
        w.net.nodes[b].lacks.extend(new);
        w.net.nodes[b].away = true;
        w.pass(blocks, &[(a, 3)]);
        assert_eq!(w.net.best(b), old, "it can check nothing");
        // Back.
        w.net.nodes[b].lacks.clear();
        w.net.nodes[b].away = false;
        w.sees.push(b);
        w.net.see_tip(b, w.at);
        let there = w.net.until(60_000, |n| n.best(b) == n.best(a));
        assert!(
            there.is_some_and(|ms| ms <= 8_000),
            "after {blocks} blocks: {there:?} ms"
        );
        assert_eq!(w.stats(b).discouraged, 0);
        // Its miner's shares count again.
        w.pass(4, &[(b, 3)]);
        w.net.run(5_000);
        assert_eq!(w.net.best(a), w.net.best(b));
    }
}
