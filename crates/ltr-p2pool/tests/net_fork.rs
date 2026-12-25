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
use std::sync::Arc;

use cluster::{Act, Net, Seen, forged, script, shake};
use ltr_consensus::pow::{PowError, PowHasher};
use ltr_crypto::Hash256;
use ltr_p2pool::disk::ShareFile;
use ltr_p2pool::net::engine::{Config, Input, Stats};
use ltr_p2pool::net::message::Message;
use ltr_p2pool::share::witness_item;
use ltr_p2pool::{Share, ShareId};
use ltr_primitives::{BlockHash, HEADER_SIZE, Network};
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
        let mut net = Net::new(seed, easy(36));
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
    let (mut file, _) = ShareFile::open(&path, easy(36), &genesis).unwrap();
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
    let (_, back) = ShareFile::open(&path, easy(36), &genesis).unwrap();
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
    assert!((1..24).contains(&hashes), "{hashes} hashes");
    assert!(!w.net.linked(a, x));
}

/// The honest pool's chain, as a peer gives it that has put other data under the same headers.
#[test]
fn the_pools_own_headers_with_other_data_are_not_taken() {
    let (mut w, a, _, _) = pool_and_private(10);
    let changed = Rc::new(Cell::new(0));
    let count = Rc::clone(&changed);
    let h = w.net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        let chain = look.nodes[a].engine().chain();
        if let Seen::Got(l, m) = seen {
            if ready {
                acts.push(Act::Send(l, Message::ShareInv(vec![chain.best()])));
            }
            if let Message::GetShares { locator, stop } = m {
                let ids = chain.answer(&locator, &stop, 500);
                acts.push(Act::Send(l, Message::Shares(ids.clone())));
                for id in ids {
                    let mut s: Share = chain.share(&id).unwrap().clone();
                    // The commitment is made to fit, so only the coinbase can tell.
                    if s.data.height.is_multiple_of(20) {
                        s.data.payout = lock(666);
                        let extra = s.cb_witness[37..].to_vec();
                        s.cb_witness = witness_item(chain.chain_id(), &s.data, &extra).unwrap();
                        count.set(count.get() + 1);
                    }
                    acts.push(Act::Send(l, Message::Share(Box::new(s))));
                }
            }
        }
        acts
    }));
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

#[test]
fn a_peer_that_gives_its_chain_by_drops_does_not_keep_the_others_out() {
    let (mut w, a, _, _) = pool_and_private(11);
    // Asked for the second time, for its whole chain, it names the pool's shares and gives one every 20 seconds.
    let mut left: Vec<ShareId> = Vec::new();
    let mut asked = 0;
    let closed = Rc::new(Cell::new(0));
    let count = Rc::clone(&closed);
    let mut next = 0;
    let mut link = 0;
    let h = w.net.hostile(script(move |look, seen| {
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
                asked += 1;
                if asked == 1 {
                    let all = left.drain(..).map(|id| chain.share(&id).unwrap().clone());
                    acts.extend(all.map(|s| Act::Send(l, Message::Share(Box::new(s)))));
                }
                left.reverse();
            }
        } else if let Seen::Closed(_) = seen {
            count.set(count.get() + 1);
        } else if look.ms >= next
            && let Some(s) = left.pop().and_then(|id| chain.share(&id))
        {
            next = look.ms + 20_000;
            acts.push(Act::Send(link, Message::Share(Box::new(s.clone()))));
        }
        acts
    }));
    let j = w.node();
    w.meet(j, h);
    w.net.run(30_000);
    w.meet(j, a);
    let took = w.net.until(60_000, |n| n.best(j) == n.best(a));
    assert!(took.is_some(), "it never joined");
    assert_eq!(closed.get(), 1, "the slow one is cut");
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
