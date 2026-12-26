//! What the main chain does to a share network: tips that move and stop, blocks one node takes and another does not,
//! blocks that lost their race (§5.7, §7.3), on the harness of `support/cluster.rs`.

#![allow(
    clippy::many_single_char_names,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

#[path = "support/cluster.rs"]
mod cluster;
mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use cluster::{
    Act, EASY_BITS, EASY_HEIGHT, HARD, Net, Seen, found, headers, pair, script, sender, share,
    three, with_block,
};
use ltr_consensus::pow::{PowError, PowHasher, hash_meets_target, target_from_compact};
use ltr_consensus::testkit::Sha256dPow;
use ltr_crypto::Hash256;
use ltr_p2pool::main_chain::Submitted;
use ltr_p2pool::net::engine::Input;
use ltr_p2pool::net::message::{Message, RawBlock};
use ltr_p2pool::{Share, ShareId};
use ltr_primitives::{Amount, BlockHash, BlockHeader, HEADER_SIZE};
use support::{T0, easy, main_id};

// ----- §5.7: where to mine -----

/// `n` nodes, each connected to the first, whose main chains have the tip `height`.
fn at_tip(seed: u64, n: usize, height: u32) -> (Net, Vec<usize>) {
    let mut net = Net::new(seed, easy(50));
    let config = net.config();
    let nodes: Vec<usize> = (0..n).map(|_| net.node(config.clone())).collect();
    for m in &nodes {
        net.see_tip(*m, height);
        if *m != nodes[0] {
            net.introduce(*m, nodes[0]);
        }
    }
    net.run(5_000);
    (net, nodes)
}

/// The nodes find `shares` shares in turn, ten seconds apart, at main height `height`.
fn in_turn(net: &mut Net, nodes: &[usize], shares: usize, height: u32) {
    for i in 0..shares {
        net.find(nodes[i % nodes.len()], height);
        net.run(10_000);
    }
}

#[test]
fn after_a_pause_of_many_main_blocks_the_pool_goes_on_where_it_stopped() {
    let (mut net, nodes) = at_tip(50, 3, 300);
    in_turn(&mut net, &nodes, 10, 300);
    let before = net.best(nodes[0]);
    // Eleven main blocks and more without a share.
    for h in 301..=320 {
        for n in &nodes {
            net.see_tip(*n, h);
        }
        net.run(60_000);
    }
    for n in &nodes {
        assert_eq!(net.nodes[*n].engine().mine_on(), Some(before));
    }
    in_turn(&mut net, &nodes, 10, 320);
    for n in &nodes {
        assert_eq!(net.height(*n), 20);
    }
}

#[test]
fn a_share_that_is_late_for_one_node_only_does_not_split_the_pool() {
    let (mut net, nodes) = at_tip(51, 4, 310);
    in_turn(&mut net, &nodes, 8, 310);
    // Ten blocks back: in time for the first two nodes, late for the others, which have heard of one block more.
    for n in &nodes[2..] {
        net.see_tip(*n, 311);
    }
    let edge = net.find(nodes[0], 300);
    net.run(3_000);
    assert!(nodes[..2].iter().all(|n| net.best(*n) == edge));
    for n in &nodes[2..] {
        assert_ne!(net.best(*n), edge, "kept, and not built on");
    }
    for n in &nodes {
        net.see_tip(*n, 311);
    }
    // Whoever is first to build decides; the other side's shares become uncles.
    in_turn(&mut net, &nodes[2..], 1, 311);
    in_turn(&mut net, &nodes, 12, 311);
    let best = net.best(nodes[0]);
    for n in &nodes {
        assert_eq!(net.best(*n), best);
        assert!(net.height(*n) >= 8 + 1 + 11, "{}", net.height(*n));
    }
}

#[test]
fn a_share_on_a_stale_main_parent_is_kept_and_not_passed_on_until_others_build_on_it() {
    let mut net = Net::new(41, easy(50));
    let config = net.config();
    let (a, b, c) = (
        net.node(config.clone()),
        net.node(config.clone()),
        net.node(config),
    );
    net.introduce(b, a);
    net.introduce(c, b);
    net.run(5_000);
    let ten_back = net.find(a, HARD - 10);
    net.run(3_000);
    assert!(
        net.has(b, &ten_back) && net.has(c, &ten_back),
        "ten blocks back is allowed"
    );
    // Eleven back, sent to `b` by its finder.
    let (s, _) = net.make(a, ten_back, HARD - 11, 9);
    let stale: ShareId = s.id();
    let h = net.hostile(sender(vec![share(&s)], 100, None));
    net.connect(h, b);
    net.run(5_000);
    assert!(net.has(b, &stale), "kept");
    assert!(!net.has(c, &stale), "not passed on");
    assert_eq!(net.best(b), ten_back, "its parent, not itself");
    assert_eq!(
        net.nodes[b].engine().mine_on(),
        Some(ten_back),
        "nor mined on"
    );
    // Somebody builds on it: now everybody needs it, and gets it.
    let (s, block) = net.make(b, stale, HARD, 9);
    let next = s.id();
    net.feed(b, Input::Mined(Box::new(s), Box::new(block)));
    net.run(5_000);
    for n in [a, b, c] {
        assert!(net.has(n, &stale) && net.has(n, &next));
        assert_eq!(net.nodes[n].engine().mine_on(), Some(next));
    }
}

// ----- §7.3: a share that is a block -----

#[test]
fn a_miners_own_block_is_handed_in_before_its_share_is_checked() {
    let (mut net, a, b) = pair(52);
    // `b` has not heard of the uncle its miner's share names.
    net.cut(b);
    net.nodes[a].discarded = true;
    let best = net.best(a);
    let (aside, block) = net.make(a, best, HARD, 7);
    net.feed(a, Input::Mined(Box::new(aside.clone()), Box::new(block)));
    let (first, block) = net.make(a, best, HARD, 8);
    let parent = first.id();
    for n in [a, b] {
        net.feed(
            n,
            Input::Mined(Box::new(first.clone()), Box::new(block.clone())),
        );
    }
    let (s, block) = net.make(a, parent, EASY_HEIGHT, 8);
    assert_eq!(s.data.uncles, [aside.id()]);
    let id = s.id();
    net.feed(b, Input::Mined(Box::new(s), Box::new(block)));
    net.run(10);
    assert_eq!(
        net.nodes[b].submitted,
        [BlockHash(id)],
        "as soon as its main parent is looked up"
    );
    net.run(1_000);
    assert!(!net.has(b, &id), "the share itself waits for the uncle");
    assert_eq!(net.nodes[b].submitted.len(), 1, "and only once");
    // Now the main parent is known: the next one goes at once.
    let (s, block) = net.make(a, parent, EASY_HEIGHT, 8);
    let next = s.id();
    net.feed(b, Input::Mined(Box::new(s), Box::new(block)));
    assert_eq!(net.nodes[b].submitted, [BlockHash(id), BlockHash(next)]);
}

#[test]
fn a_miners_own_share_that_is_no_block_is_not_handed_in() {
    let (mut net, a, _) = pair(53);
    net.find(a, HARD);
    net.run(1_000);
    assert_eq!(net.nodes[a].submitted, []);
}

#[test]
fn nodes_whose_main_chains_judge_a_block_differently_keep_one_share_chain() {
    let (mut net, a, b, c) = three(34);
    // `b`'s node has another tip and refuses what the others take; `c`'s stores it on a branch.
    net.nodes[b].verdict = Submitted::Refused("rejected: [BLK-11]".into());
    net.nodes[c].verdict = Submitted::Stored;
    let id = net.find(a, EASY_HEIGHT);
    net.run(3_000);
    for n in [a, b, c] {
        assert!(net.has(n, &id), "node {n}");
        assert_eq!(net.best(n), id);
        assert_eq!(net.nodes[n].submitted, [BlockHash(id)]);
    }
    for i in 0..9 {
        net.find([a, b, c][i % 3], HARD);
        net.run(10_000);
    }
    assert!(net.best(a) == net.best(b) && net.best(b) == net.best(c));
    let s = net.nodes[b].engine().stats();
    assert_eq!((s.refused_blocks, s.invalid, s.discouraged), (1, 0, 0));
}

#[test]
fn a_block_that_breaks_a_rule_of_its_own_makes_its_share_invalid_everywhere() {
    let (mut net, a, b, c) = three(54);
    let best = net.best(b);
    // Its roots are the header's, and it has two coinbases.
    let (_, other) = found(&mut net, a);
    let (s, block) = net.make_with(a, best, EASY_HEIGHT, 9, vec![other.txs[0].clone()]);
    let id = s.id();
    let mut child = s.clone();
    child.data.parent = id;
    child.data.height += 1;
    child.header.nonce = 1 << 40;
    let send = vec![share(&child), with_block(&s, &block)];
    let h = net.hostile(sender(send, 100, None));
    net.connect(h, b);
    net.run(10_000);
    let e = net.nodes[b].engine();
    assert!(e.chain().is_known_invalid(&id) && !net.has(b, &id) && !net.has(c, &id));
    assert_eq!(net.best(b), best);
    assert_eq!(e.stats().discouraged, 1, "every node can see that");
    assert_eq!(e.waiting(), (0, 0));
    assert_eq!(net.nodes[b].submitted, [], "nor is it handed in");
}

#[test]
fn a_block_the_node_cannot_judge_yet_is_handed_in_again_and_its_share_counts() {
    let (mut net, a, b, _) = three(35);
    net.nodes[b].verdict = Submitted::NotYet("its time is ahead".into());
    let id = net.find(a, EASY_HEIGHT);
    net.run(25_000);
    assert_eq!(net.best(b), id, "the share has all it needs");
    assert!(net.nodes[b].submitted.len() >= 2);
    net.nodes[b].verdict = Submitted::Tip;
    net.run(15_000);
    let handed_in = net.nodes[b].submitted.len();
    net.run(60_000);
    assert_eq!(net.nodes[b].submitted.len(), handed_in, "once it is taken");
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

// ----- §5.7, rule 1: main blocks that lost their race -----

/// Every node finds shares in turn on main blocks of height 400 and later but one: node 0 finds one on a block that
/// only its own Lataris node ever saw, after `before` shares.
fn on_a_lost_block(net: &mut Net, nodes: &[usize], before: usize, after: usize) -> ShareId {
    let lost = net.lost(main_id(398), &nodes[..1]);
    around(net, nodes, before, after, lost)
}

fn around(net: &mut Net, nodes: &[usize], before: usize, after: usize, on: BlockHash) -> ShareId {
    in_turn(net, nodes, before, 400);
    let id = net.find_at(nodes[0], on);
    net.run(10_000);
    in_turn(net, nodes, after, 401);
    id
}

#[test]
fn a_share_on_a_main_block_that_lost_its_race_stops_no_node() {
    let received = |net: &Net| -> usize { net.nodes.iter().map(|n| n.shares_received).sum() };
    let (mut net, nodes) = at_tip(60, 4, 400);
    around(&mut net, &nodes, 10, 20, main_id(400));
    let usual = received(&net);
    let (mut net, nodes) = at_tip(60, 4, 400);
    let id = on_a_lost_block(&mut net, &nodes, 10, 20);
    let more = received(&net).saturating_sub(usual);
    assert!(more <= 40, "{more} more shares sent than the usual {usual}");
    for n in &nodes {
        assert!(net.has(*n, &id), "node {n}");
        assert_eq!(net.height(*n), 31);
        let e = net.nodes[*n].engine();
        assert_eq!((e.stats().discouraged, e.waiting()), (0, (0, 0)));
    }
}

#[test]
fn a_node_that_joins_passes_a_main_block_that_lost_its_race() {
    let (mut net, nodes) = at_tip(61, 2, 400);
    let id = on_a_lost_block(&mut net, &nodes, 30, 90);
    let config = net.config();
    let c = net.node(config);
    let lost = net.nodes[nodes[0]]
        .engine()
        .chain()
        .share(&id)
        .unwrap()
        .header
        .prev_hash;
    net.nodes[c].lacks.insert(lost);
    net.see_tip(c, 401);
    // It knows only the node that learned of that block from the other.
    net.introduce(c, nodes[1]);
    net.nodes[nodes[0]].discarded = true;
    let best = net.best(nodes[1]);

    let took = net.until(60_000, |n| n.best(c) == best).expect("synced");
    assert!(took < 20_000, "{took} ms");
    let got = net.nodes[c].shares_received;
    assert!(got <= 130, "{got} shares received for 121");
}

#[test]
fn a_branch_of_several_lost_blocks_is_followed_back_to_the_chain() {
    let (mut net, nodes) = at_tip(62, 3, 400);
    in_turn(&mut net, &nodes, 6, 400);
    // Forty blocks, of which only the last is a share's main parent.
    let mut lost = main_id(395);
    for _ in 0..40 {
        lost = net.lost(lost, &nodes[..1]);
    }
    for n in &nodes {
        net.see_tip(*n, 436);
    }
    let id = net.find_at(nodes[0], lost);
    // Forty hashes for an inbound peer whose budget is twenty and one a second.
    net.run(30_000);
    for n in &nodes {
        assert!(net.has(*n, &id), "node {n}");
        assert_eq!(net.best(*n), id);
    }
}

/// `pair`, and a valid share on a main block that only `a`'s Lataris node has, for a script to give or not. `change` is
/// made to that block's header first.
fn a_share_only_a_peer_can_explain(
    seed: u64,
    change: fn(&mut BlockHeader),
) -> (Net, usize, Share, BlockHeader) {
    let (mut net, a, b) = pair(seed);
    net.cut(b);
    net.nodes[a].discarded = true;
    let lost = net.lost(main_id(HARD - 2), &[a]);
    let mut header = net.raw[&lost];
    change(&mut header);
    let named = header.hash();
    net.headers.insert(named, net.headers[&lost]);
    net.nodes[b].lacks.insert(named);
    let best = net.best(a);
    let (s, _) = net.make_at(a, best, named, 9, Vec::new());
    (net, b, s, header)
}

#[test]
fn the_parent_of_a_shares_block_is_fetched_when_the_nodes_own_chain_lacks_it() {
    let (mut net, nodes) = at_tip(63, 3, 400);
    in_turn(&mut net, &nodes, 3, 400);
    // Two lost blocks, and a share on them that is a block itself: a branch with more work than the others' chain.
    let first = net.lost(main_id(398), &nodes[..1]);
    let second = net.lost(first, &nodes[..1]);
    net.headers.get_mut(&second).unwrap().child_bits = EASY_BITS;
    let id = net.find_at(nodes[0], second);
    net.run(30_000);
    for n in &nodes[1..] {
        assert!(net.has(*n, &id));
        let handed_in = &net.nodes[*n].submitted;
        let at = |b: BlockHash| handed_in.iter().rposition(|x| *x == b).expect("handed in");
        assert!(at(first) < at(second) && at(second) < at(BlockHash(id)));
        assert!(
            net.nodes[*n].lacks.is_empty(),
            "its main chain has them all"
        );
        assert_eq!(net.nodes[*n].engine().stats().discouraged, 0);
    }
}

#[test]
fn a_main_block_nobody_asked_for_is_scored_and_only_named_ones_are_given() {
    let (mut net, a, b) = pair(78);
    let lost = net.lost(main_id(HARD - 2), &[a]);
    let block = (*net.public[&lost]).clone();
    let got = Rc::new(Cell::new(0));
    let count = Rc::clone(&got);
    let mut inner = sender(vec![Message::GetMainBlock(lost)], 100, None);
    let h = net.hostile(script(move |look, seen| {
        if matches!(seen, Seen::Got(_, Message::MainBlock(_))) {
            count.set(count.get() + 1);
        }
        inner(look, seen)
    }));
    net.connect(h, a);
    net.run(3_000);
    assert_eq!(got.get(), 0, "no share names it");
    let id = net.find_at(a, lost);
    net.until(5_000, |n| n.has(b, &id)).expect("passed on");
    let give = vec![Message::MainBlock(RawBlock::new(&block)); 5];
    let h = net.hostile(sender(give, 101, None));
    net.connect(h, b);
    net.run(3_000);
    assert!(!net.linked(h, b));
}

#[test]
fn a_damaged_copy_of_a_block_is_not_given_to_a_peer() {
    let (mut net, a, _) = pair(79);
    let lost = net.lost(main_id(HARD - 2), &[a]);
    net.find_at(a, lost);
    net.run(5_000);
    let good = Arc::clone(&net.public[&lost]);
    let mut damaged = (*good).clone();
    damaged.txs[0].outputs[0].value = Amount::from_units(1);
    for (nonce, (block, given)) in (100..).zip([(Arc::new(damaged), 0), (good, 1)]) {
        net.public.insert(lost, block);
        let got = Rc::new(Cell::new(0));
        let count = Rc::clone(&got);
        let mut inner = sender(vec![Message::GetMainBlock(lost)], nonce, None);
        let h = net.hostile(script(move |look, seen| {
            if matches!(seen, Seen::Got(_, Message::MainBlock(_))) {
                count.set(count.get() + 1);
            }
            inner(look, seen)
        }));
        net.connect(h, a);
        net.run(3_000);
        assert_eq!(got.get(), given);
    }
}

fn work(h: &mut BlockHeader, enough: bool) {
    let target = target_from_compact(h.bits).unwrap();
    while hash_meets_target(h.hash().as_hash(), target) != enough {
        h.nonce += 1;
    }
}

fn without_work(h: &mut BlockHeader) {
    work(h, false);
}

fn wrong_bits(h: &mut BlockHeader) {
    h.bits = EASY_BITS - 1;
    work(h, true);
}

fn too_old(h: &mut BlockHeader) {
    h.time = T0 - 1_000;
    work(h, true);
}

#[test]
fn a_peer_that_gives_wrong_headers_is_cut_and_one_that_gives_none_is_asked_no_more() {
    type Change = fn(&mut BlockHeader);
    let wrong: [(&str, Change, bool); 5] = [
        ("another header", |h| h.time += 1, false),
        ("without work", without_work, true),
        ("wrong bits", wrong_bits, true),
        ("too old", too_old, true),
        ("nothing", |_| {}, true),
    ];
    for (i, (what, change, named)) in wrong.into_iter().enumerate() {
        // If the share names the changed header, only the header itself shows what is wrong with it.
        let none: fn(&mut BlockHeader) = |_| {};
        let (mut net, b, s, mut header) =
            a_share_only_a_peer_can_explain(70 + i as u64, if named { change } else { none });
        if !named {
            change(&mut header);
        }
        let before = net.nodes[b].engine().stats();
        let asked = Rc::new(Cell::new(0));
        let count = Rc::clone(&asked);
        let mut inner = sender(vec![share(&s)], 100, None);
        let h = net.hostile(script(move |look, seen| {
            let mut acts = Vec::new();
            if let Seen::Got(l, Message::GetMainHeaders { last, .. }) = &seen {
                count.set(count.get() + 1);
                let give = if what == "nothing" {
                    vec![]
                } else {
                    vec![header]
                };
                acts.push(Act::Send(*l, headers(*last, give)));
            }
            acts.extend(inner(look, seen));
            acts
        }));
        net.connect(h, b);
        net.run(20 * 60_000);
        let after = net.nodes[b].engine().stats();
        let hashes = after.hashes_inbound - before.hashes_inbound;
        assert!(!net.has(b, &s.id()), "{what}");
        if what == "nothing" {
            assert!(
                net.linked(h, b),
                "it may be honest and not have it any more"
            );
            assert!(
                (2..=5).contains(&asked.get()),
                "asked {} times",
                asked.get()
            );
        } else {
            assert_eq!(after.discouraged - before.discouraged, 1, "{what}");
            assert_eq!(asked.get(), 1, "{what}");
        }
        assert!(
            hashes <= 1 + ltr_p2p::powbudget::REFERENCE_EXTRA,
            "{what}: {hashes} hashes"
        );
    }
}

#[test]
fn a_branch_that_never_meets_the_chain_is_followed_only_so_far() {
    let (mut net, a, b) = pair(76);
    net.cut(b);
    net.nodes[a].discarded = true;
    // Two thousand headers in a row that begin nowhere, made for nothing.
    let mut chain = Vec::new();
    let mut prev = BlockHash::ZERO;
    for i in 0..2_000 {
        let h = BlockHeader {
            version: 1,
            prev_hash: prev,
            merkle_root: Hash256::ZERO,
            witness_root: Hash256::ZERO,
            time: T0 + i,
            bits: EASY_BITS,
            nonce: 0,
        };
        prev = h.hash();
        chain.push(h);
    }
    let best = net.best(a);
    let (mut s, _) = net.make(a, best, HARD, 9);
    s.header.prev_hash = prev;
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let mut inner = sender(vec![share(&s)], 100, None);
    let h = net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        if let Seen::Got(l, Message::GetMainHeaders { last, most }) = &seen {
            count.set(count.get() + 1);
            let end = chain.iter().position(|h| h.hash() == *last).unwrap() + 1;
            let from = end.saturating_sub(usize::from(*most));
            acts.push(Act::Send(*l, headers(*last, chain[from..end].to_vec())));
        }
        acts.extend(inner(look, seen));
        acts
    }));
    net.connect(h, b);
    net.run(60_000);
    assert!(
        (5..=6).contains(&asked.get()),
        "asked {} times",
        asked.get()
    );
    net.run(19 * 60_000);
    assert!(asked.get() <= 30, "asked {} times", asked.get());
    let e = net.nodes[b].engine();
    assert_eq!(e.stats().hashes_inbound, 0, "nothing of it is worth a hash");
}

#[test]
fn headers_nobody_asked_for_are_scored() {
    let (mut net, _, b) = pair(77);
    let h = net.hostile(sender(vec![headers(main_id(HARD), vec![]); 5], 100, None));
    net.connect(h, b);
    net.run(3_000);
    assert!(!net.linked(h, b));
    assert_eq!(net.nodes[b].engine().stats().discouraged, 1);
}

#[test]
fn a_peer_that_cannot_tell_now_is_asked_again_and_one_that_has_none_is_not() {
    let (mut net, a, b) = pair(79);
    // Node `a` has the share before its Lataris node goes away for five seconds.
    let lost = net.lost(main_id(HARD - 1), &[a]);
    net.nodes[a].away = true;
    let id = net.find_at(a, lost);
    net.run(5_000);
    assert!(net.has(a, &id) && !net.has(b, &id));
    net.nodes[a].away = false;
    let took = net.until(60_000, |n| n.has(b, &id)).expect("fetched");
    assert!(took <= 3_000, "{took} ms");
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

#[test]
fn an_answer_that_comes_too_late_is_ignored() {
    let (mut net, b, s, header) = a_share_only_a_peer_can_explain(80, |_| {});
    let last = header.hash();
    let (mut link, mut due) = (None, Vec::new());
    let mut inner = sender(vec![share(&s)], 100, None);
    let answers = Rc::new(Cell::new(0));
    let count = Rc::clone(&answers);
    // Every answer takes twelve seconds: by then the node has stopped waiting.
    let h = net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        if let Seen::Got(l, Message::GetMainHeaders { .. }) = &seen {
            link = Some(*l);
            due.push(look.ms + 12_000);
        }
        if due.first().is_some_and(|t| look.ms >= *t) {
            due.remove(0);
            count.set(count.get() + 1);
            let l = link.unwrap();
            acts.push(Act::Send(l, headers(last, vec![header])));
        }
        acts.extend(inner(look, seen));
        acts
    }));
    net.connect(h, b);
    net.run(15 * 60_000);
    assert!((2..=5).contains(&answers.get()), "{}", answers.get());
    assert!(net.linked(h, b));
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

/// A chain with a share on a main block that only peers have, at a node that has started again since, and the file of
/// main headers it had, changed by `side`; and a node that joins and knows no other.
fn joined_after_a_restart(
    seed: u64,
    side: impl FnOnce(Vec<u8>) -> Vec<u8>,
) -> (Net, usize, usize, BlockHash) {
    let (mut net, a, b) = pair(seed);
    let lost = net.lost(main_id(HARD - 1), &[a]);
    let id = net.find_at(a, lost);
    net.until(10_000, |n| n.has(b, &id)).expect("passed on");
    for _ in 0..5 {
        net.run(10_000);
        net.find(a, HARD);
    }
    net.run(2_000);
    net.nodes[a].discarded = true;
    net.cut(b);
    let dir = tempfile::tempdir().unwrap();
    let mut config = net.config();
    net.restart_with(b, config.clone(), dir.path(), side);
    net.see_tip(b, HARD);
    config.listen_port = 0;
    let new = net.node(config);
    net.nodes[new].lacks.insert(lost);
    net.introduce(new, b);
    (net, b, new, lost)
}

#[test]
fn main_headers_from_peers_are_still_there_after_a_restart() {
    let (mut net, b, new, _) = joined_after_a_restart(81, |side| side);
    let took = net.until(60_000, |n| n.best(new) == n.best(b));
    assert!(took.is_some_and(|t| t <= 20_000), "{took:?} ms");
    assert_eq!(net.nodes[b].engine().stats().hashes_inbound, 0);
}

/// RandomX as its engine keeps it: a key that nobody has pinned gets a cache only after another such one has had its time,
/// which is longer than a test takes.
#[derive(Default)]
struct OneOtherKey(Mutex<Keys>);

#[derive(Default)]
struct Keys {
    pinned: Vec<BlockHash>,
    made: Vec<BlockHash>,
    others: Vec<BlockHash>,
}

impl PowHasher for OneOtherKey {
    fn name(&self) -> &'static str {
        "one other key"
    }

    fn hash(&self, key: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        let mut all = self.0.lock().unwrap();
        if !all.made.contains(key) {
            if !all.pinned.contains(key) {
                if !all.others.is_empty() {
                    return Err(PowError::Busy("another one was made moments ago"));
                }
                all.others.push(*key);
            }
            all.made.push(*key);
        }
        Sha256dPow.hash(key, header)
    }

    fn pin(&self, keys: &[BlockHash]) {
        self.0.lock().unwrap().pinned = keys.to_vec();
    }
}

#[test]
fn an_old_main_header_on_the_disk_does_not_keep_a_node_from_its_own_chain_after_a_restart() {
    let (mut net, a, b) = pair(84);
    // The keys change between the main block that lost its race and those the pool is at.
    let (old, new) = (main_id(1), main_id(2));
    for m in net.headers.values_mut() {
        m.child_seed = if m.height + 1 < HARD { old } else { new };
    }
    for n in [a, b] {
        net.see_tip(n, HARD - 1);
    }
    let lost = net.lost(main_id(HARD - 2), &[a]);
    let id = net.find_at(a, lost);
    net.until(10_000, |n| n.has(b, &id)).expect("passed on");
    for _ in 0..3 {
        net.run(10_000);
        net.find(a, HARD - 1);
    }
    net.run(2_000);
    let dir = tempfile::tempdir().unwrap();
    let pow = Arc::new(OneOtherKey::default());
    let config = net.config();
    net.restart_under(b, config, dir.path(), |s| s, Arc::clone(&pow) as _);
    net.see_tip(b, HARD - 1);
    net.run(1_000);
    // The first thing it does is to check the old header again.
    assert_eq!(pow.0.lock().unwrap().others, [old]);
    // The pool goes on, on another main block than the last share that the node has.
    for n in [a, b] {
        net.see_tip(n, HARD);
    }
    let next = net.find(a, HARD);
    net.introduce(b, a);
    let took = net.until(20_000, |n| n.has(b, &next));
    assert!(took.is_some_and(|t| t <= 2_000), "{took:?} ms");
    assert_eq!(pow.0.lock().unwrap().made, [old, new]);
}

#[test]
fn a_flood_of_main_headers_does_not_push_out_one_that_a_share_needs() {
    // The needed one is the oldest of as many as are kept before some are given up.
    let mut others = Vec::new();
    let (mut net, b, new, lost) = joined_after_a_restart(83, |mut side| {
        let end = side.len() - 32;
        side.truncate(end);
        let one = side[end - 120..].to_vec();
        for i in 0..4_351_u32 {
            let mut h = ltr_primitives::decode::<BlockHeader>(&one).unwrap();
            h.prev_hash = BlockHash(ltr_crypto::sha256(&i.to_le_bytes()));
            others.push(h.hash());
            side.extend_from_slice(&h.to_bytes());
        }
        side.extend_from_slice(ltr_crypto::sha256d(&side).as_bytes());
        side
    });
    let joined = net.until(60_000, |n| n.best(new) == n.best(b));
    joined.expect("joined");
    let another = net.lost(main_id(HARD - 1), &[new]);
    let id = net.find_at(new, another);
    net.until(60_000, |n| n.has(b, &id)).expect("passed on");
    let chain = *net.nodes[b].engine().chain().chain_id();
    let file = net.nodes[b].engine().memory().side.serialize(&chain);
    let kept: Vec<BlockHash> = file[40..file.len() - 32]
        .chunks(120)
        .map(|h| BlockHash(ltr_crypto::sha256d(h)))
        .collect();
    assert_eq!(kept.len(), 4_096);
    assert!(kept.contains(&lost) && kept.contains(&another));
    assert!(!kept.contains(&others[0]) && kept.contains(&others[4_000]));
}

#[test]
fn a_header_on_the_disk_that_does_not_hold_is_neither_used_nor_given() {
    // The last header in the file has another nonce, which misses the target, and the file's own check fits it.
    let (mut net, b, new, _) = joined_after_a_restart(82, |mut side| {
        let end = side.len() - 32;
        let mut h = ltr_primitives::decode::<BlockHeader>(&side[end - 120..end]).unwrap();
        without_work(&mut h);
        side.truncate(end - 120);
        side.extend_from_slice(&h.to_bytes());
        side.extend_from_slice(ltr_crypto::sha256d(&side).as_bytes());
        side
    });
    let id = *net.nodes[b].engine().chain().chain_id();
    assert_eq!(
        net.nodes[b].engine().memory().side.serialize(&id).len(),
        192
    );
    net.run(60_000);
    assert_ne!(net.best(new), net.best(b));
    assert_eq!(net.nodes[b].engine().memory().side.serialize(&id).len(), 72);
    assert!(
        net.linked(new, b),
        "it is told that the header is not there"
    );
}
