//! Hostile peers (§7, §9, §13): floods of forged shares, damaged copies, withheld blocks, stale main parents and an
//! eclipse attempt, against real engines on the harness of `support/cluster.rs`.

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

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use cluster::{
    Act, EASY_HEIGHT, HARD, Net, Script, Seen, forged, found, pair, pair_with, script, sender,
    shake, share, three, with_block,
};
use ltr_crypto::sha256;
use ltr_p2p::powbudget::PowLimits;
use ltr_p2pool::Share;
use ltr_p2pool::main_chain::MainTip;
use ltr_p2pool::net::engine::{MAX_PARKED_PER_PEER, desktop_budgets, phone_budgets};
use ltr_p2pool::net::message::Message;
use ltr_primitives::{Block, BlockHash};
use support::{easy, lock};

/// What a forged share costs the budget: the fast hash, and the reference path's that confirms the failure.
const FORGED: u64 = 1 + ltr_p2p::powbudget::REFERENCE_EXTRA;

/// `a` finds a share every five seconds for `secs`; the longest any took to reach `b`.
fn slowest(net: &mut Net, a: usize, b: usize, secs: u64) -> u64 {
    let mut worst = 0;
    for _ in 0..secs / 5 {
        let id = net.find(a, HARD);
        let took = net
            .until(5_000, |n| n.has(b, &id))
            .expect("an honest share arrives");
        net.run(5_000 - took.min(5_000));
        worst = worst.max(took);
    }
    worst
}

#[test]
fn the_budgets_are_the_designs_table() {
    let table = PowLimits {
        inbound_rate: 1,
        inbound_burst: 20,
        sync_rate: 20,
        sync_burst: 4_400,
        global_inbound_rate: 4,
        global_inbound_burst: 100,
        global_rate: 240,
        global_burst: 8_800,
        tip_rate: 2,
        tip_burst: 20,
    };
    assert_eq!(format!("{:?}", desktop_budgets(4)), format!("{table:?}"));
    assert_eq!(desktop_budgets(2).global_rate, 200);
    assert_eq!(phone_budgets().global_rate, 15);
}

#[test]
fn a_flood_of_forged_shares_from_inbound_peers_stays_within_the_budget() {
    let (mut net, a, b) = pair(21);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    let before = net.nodes[b].engine().stats();
    // Three hundred addresses in as many groups, five forged shares each, all at once and again when closed.
    for h in 0..300u32 {
        let junk = (0..5).map(|i| share(&forged(&base, 5 * h + i))).collect();
        let h = net.hostile(sender(junk, u64::from(h) + 100, Some(b)));
        net.connect(h, b);
    }
    let start = net.ms;
    let worst = slowest(&mut net, a, b, 60);
    let secs = (net.ms - start) / 1_000;
    let s = net.nodes[b].engine().stats();
    let spent = s.hashes_inbound - before.hashes_inbound;
    // A bucket gives nothing while it is in debt, so it is overdrawn by one share's cost at most.
    assert!(
        spent < 100 + 4 * secs + FORGED,
        "{spent} hashes in {secs} s"
    );
    assert!(spent > 100, "the flood reached the budget: {spent}");
    assert!(s.deferred > 0);
    // Each hash spent on a forged share cost an address.
    assert_eq!(FORGED * s.bad_work, spent);
    assert_eq!(s.discouraged, s.bad_work);
    assert!(worst <= 500, "an honest share took {worst} ms");
    assert!(net.linked(a, b));
}

#[test]
fn many_addresses_of_one_network_group_share_one_budget() {
    let (mut net, a, b) = pair(22);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    for h in 0..60u32 {
        let junk = vec![share(&forged(&base, h))];
        let n = net.hostile(sender(junk, u64::from(h) + 100, Some(b)));
        net.nodes[n].addr = format!("90.1.0.{}:47560", h + 1).parse().unwrap();
        net.connect(n, b);
    }
    let start = net.ms;
    net.run(20_000);
    let spent = net.nodes[b].engine().stats().hashes_inbound;
    let most = 20 + (net.ms - start) / 1_000 + FORGED;
    assert!(
        (20..most).contains(&spent),
        "{spent} hashes, at most {most}"
    );
}

/// Pushes forged shares, five a second, and gives them when it is asked for shares, so that it stays in line; comes back
/// five seconds after it is cut.
fn pusher(junk: Vec<Message>, nonce: u64, to: usize) -> Script {
    let (mut on, mut redial, mut i) = (None, None, 0);
    script(move |look, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, nonce)
            && let Seen::Got(l, _) = seen
        {
            on = Some(l);
        }
        match seen {
            Seen::Got(l, Message::GetShares { .. }) => {
                let Message::Share(s) = &junk[0] else {
                    return acts;
                };
                acts.push(Act::Send(l, Message::Shares(vec![s.id()])));
                acts.push(Act::Send(l, junk[0].clone()));
            }
            Seen::Closed(_) => {
                on = None;
                redial = Some(look.ms + 5_000);
            }
            Seen::Tick if redial.is_some_and(|t| look.ms >= t) => {
                redial = None;
                acts.push(Act::Dial(to));
            }
            Seen::Tick if look.ms / 100 % 2 == 0 => {
                i += 1;
                acts.extend(on.map(|l| Act::Send(l, junk[i % junk.len()].clone())));
            }
            _ => {}
        }
        acts
    })
}

/// `each` addresses in each of `groups` groups that push forged shares to node `to`.
fn crowd(net: &mut Net, to: usize, groups: u32, each: u32) {
    let best = net.best(to);
    let (base, _) = net.make(to, best, HARD, 9);
    for h in 0..groups * each {
        let junk = (0..3).map(|i| share(&forged(&base, 3 * h + i))).collect();
        let n = net.hostile(pusher(junk, u64::from(h) + 100, to));
        net.nodes[n].addr = format!("{}.1.0.{}:47560", 110 + h % groups, h + 1)
            .parse()
            .unwrap();
        net.connect(n, to);
    }
}

/// A node that others connect to, with twenty shares, and `n` miners that connect to it and take no connections: they
/// can bring it their shares only as inbound peers.
fn miners_behind_routers(seed: u64, n: usize) -> (Net, usize, Vec<usize>) {
    let mut net = Net::new(seed, easy(50));
    let mut config = net.config();
    let hub = net.node(config.clone());
    net.history(hub, 20);
    config.listen_port = 0;
    let miners: Vec<usize> = (0..n).map(|_| net.node(config.clone())).collect();
    for m in &miners {
        net.introduce(*m, hub);
    }
    let best = net.best(hub);
    net.until(30_000, |n| miners.iter().all(|m| n.best(*m) == best))
        .expect("synced");
    (net, hub, miners)
}

#[test]
fn inbound_miners_nobody_knows_yet_get_their_first_share_in_during_a_flood() {
    let (mut net, hub, miners) = miners_behind_routers(90, 8);
    crowd(&mut net, hub, 8, 12);
    net.run(3_000);
    let start = net.ms;
    let mut worst = 0;
    for m in miners {
        let id = net.find(m, HARD);
        let took = net.until(60_000, |n| n.has(hub, &id));
        worst = worst.max(took.expect("within a minute"));
        net.run(3_000);
    }
    // What the last forged share still owes, a second for four hashes.
    assert!(worst <= 4_000, "{worst} ms");
    let s = net.nodes[hub].engine().stats();
    let secs = (net.ms - start) / 1_000 + 3;
    assert!(s.hashes_inbound <= 100 + 4 * secs + FORGED + 8, "{s:?}");
}

#[test]
fn an_inbound_miner_whose_shares_were_valid_does_not_wait_behind_a_flood() {
    let (mut net, hub, miners) = miners_behind_routers(91, 1);
    let miner = miners[0];
    net.find(miner, HARD);
    net.run(5_000);
    crowd(&mut net, hub, 8, 12);
    net.run(3_000);
    let start = net.ms;
    let worst = slowest(&mut net, miner, hub, 240);
    assert!(worst <= 500, "{worst} ms");
    // The flood gets no more than before: the miner's own forty-nine shares come on top.
    let s = net.nodes[hub].engine().stats();
    let secs = (net.ms - start) / 1_000 + 3;
    assert!(s.hashes_inbound <= 100 + 4 * secs + FORGED + 49, "{s:?}");
}

/// Twelve shares in a row for a node that has none, and the host that sends them. `limits`: the node's, on top of an
/// inbound budget of one hash in all and no other for hours.
fn one_hash_and_twelve_shares(seed: u64, limits: impl Fn(&mut PowLimits)) -> (Net, usize, usize) {
    let mut net = Net::new(seed, easy(50));
    let mut config = net.config();
    config.budgets.global_inbound_rate = 0;
    config.budgets.global_inbound_burst = 1;
    limits(&mut config.budgets);
    let a = net.node(config);
    let mut config = net.config();
    config.listen_port = 0;
    let own = net.node(config);
    let mut chain = Vec::new();
    for _ in 0..12 {
        let id = net.find(own, HARD);
        net.run(10_000);
        chain.push(share(net.nodes[own].engine().chain().share(&id).unwrap()));
    }
    let h = net.hostile(sender(chain, 100, None));
    net.connect(h, a);
    (net, a, h)
}

#[test]
fn hashes_are_earned_by_the_share_and_lost_with_the_first_forged_one() {
    let (mut net, a, h) = one_hash_and_twelve_shares(92, |_| {});
    // Three more connections from the same host, which wait before they send.
    let genesis = *net.nodes[a].engine().chain().chain_id();
    let (base, _) = net.make(a, genesis, HARD, 9);
    let (addr, at) = (net.nodes[h].addr, net.ms + 10_000);
    for i in 0..3 {
        let junk = share(&forged(&base, i));
        let mut on = None;
        let n = net.hostile(script(move |look, seen| {
            let mut acts = Vec::new();
            if shake(&seen, &mut acts, 101 + u64::from(i))
                && let Seen::Got(l, _) = seen
            {
                on = Some(l);
            }
            if look.ms >= at
                && let Some(l) = on.take()
            {
                acts.push(Act::Send(l, junk.clone()));
            }
            acts
        }));
        net.nodes[n].addr = SocketAddr::new(addr.ip(), 50_000 + u16::try_from(i).unwrap());
        net.connect(n, a);
    }
    net.run(9_000);
    assert_eq!(net.height(a), 12, "each valid share pays for the next");
    net.run(10_000);
    let s = net.nodes[a].engine().stats();
    assert_eq!((s.bad_work, s.hashes_inbound), (1, 12 + FORGED));
}

#[test]
fn earned_hashes_count_against_what_all_shares_may_cost() {
    let (mut net, a, _) = one_hash_and_twelve_shares(93, |b| {
        b.global_rate = 0;
        b.global_burst = 7;
    });
    net.run(10_000);
    assert_eq!(net.height(a), 8);
}

/// Another host in the network group of `addr`.
fn beside(mut addr: SocketAddr) -> SocketAddr {
    let IpAddr::V4(ip) = addr.ip() else { panic!() };
    let [x, y, _, _] = ip.octets();
    addr.set_ip(Ipv4Addr::new(x, y, 200, 200).into());
    addr
}

#[test]
fn a_group_that_sent_a_forged_share_takes_turns_with_the_others_that_did() {
    let (mut net, hub, miners) = miners_behind_routers(95, 1);
    let miner = miners[0];
    // Somebody else in the miner's group did once.
    let best = net.best(hub);
    let (base, _) = net.make(hub, best, HARD, 9);
    let n = net.hostile(sender(vec![share(&forged(&base, 999))], 99, None));
    net.nodes[n].addr = beside(net.nodes[miner].addr);
    net.connect(n, hub);
    net.run(1_000);
    assert_eq!(net.nodes[hub].engine().stats().bad_work, 1);
    // Seven groups of eight, all in line before the miner's next connection.
    net.nodes[miner].discarded = true;
    net.cut(miner);
    crowd(&mut net, hub, 7, 8);
    net.run(9_000);
    net.nodes[miner].discarded = false;
    net.introduce(miner, hub);
    net.until(20_000, |n| n.linked(miner, hub)).expect("back");
    let id = net.find(miner, HARD);
    let took = net.until(200_000, |n| n.has(hub, &id)).expect("its turn");
    // One forged share for each of the seven, three seconds each.
    assert!(took <= 7 * 3_000 + 1_000, "{took} ms");
}

#[test]
fn groups_that_sent_forged_shares_stand_behind_one_that_sent_a_valid_one() {
    let (mut net, hub, miners) = miners_behind_routers(97, 1);
    // A second miner in the first one's group.
    let mut config = net.config();
    config.listen_port = 0;
    let second = net.node(config);
    net.nodes[second].addr = beside(net.nodes[miners[0]].addr);
    net.introduce(second, hub);
    let best = net.best(hub);
    net.until(30_000, |n| n.best(second) == best)
        .expect("synced");
    crowd(&mut net, hub, 8, 12);
    net.run(3_000);
    for miner in [miners[0], second] {
        let id = net.find(miner, HARD);
        let took = net.until(60_000, |n| n.has(hub, &id)).expect("its turn");
        assert!(took <= 4_000, "{took} ms");
        net.run(3_000);
    }
}

#[test]
fn an_inbound_share_that_finds_the_budget_empty_after_a_lookup_waits() {
    let budgets = PowLimits {
        global_inbound_rate: 1,
        global_inbound_burst: 1,
        ..desktop_budgets(4)
    };
    let (mut net, a, b) = pair_with(96, budgets);
    let best = net.best(b);
    let (first, _) = net.make(a, best, HARD, 8);
    // On a main block this node has not looked up yet.
    let (second, _) = net.make(a, best, HARD - 2, 9);
    let id = second.id();
    let one = net.hostile(sender(vec![share(&first)], 100, None));
    let other = net.hostile(sender(vec![share(&second)], 101, None));
    net.connect(one, b);
    net.until(5_000, |n| n.has(b, &first.id()))
        .expect("the first");
    net.connect(other, b);
    // A second for the next hash, from a peer that does not send the share again.
    net.until(5_000, |n| n.has(b, &id)).expect("the second");
    assert!(net.nodes[b].engine().stats().deferred > 0);
}

#[test]
fn a_forged_share_from_an_outbound_peer_costs_one_hash_and_the_connection() {
    let mut net = Net::new(23, easy(50));
    let mut config = net.config();
    let a = net.node(config.clone());
    config.listen_port = 0;
    let b = net.node(config);
    net.history(a, 20);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    // The node knows forty hostile addresses and one honest one.
    let mut chain = Vec::new();
    let mut at = best;
    while let Some(s) = net.nodes[a].engine().chain().share(&at) {
        chain.push(share(s));
        at = s.data.parent;
    }
    chain.reverse();
    for h in 0..40u32 {
        // Twenty valid shares first, so that the forged ones have a parent, then ten forged ones.
        let mut all = chain.clone();
        all.extend((0..10).map(|i| share(&forged(&base, 10 * h + i))));
        let n = net.hostile(sender(all, u64::from(h) + 100, None));
        net.introduce(b, n);
    }
    net.introduce(b, a);
    net.until(180_000, |n| n.linked(a, b))
        .expect("found the honest peer");
    net.run(5_000);
    let worst = slowest(&mut net, a, b, 60);
    assert!(worst <= 500, "an honest share took {worst} ms");
    let s = net.nodes[b].engine().stats();
    assert!(
        s.bad_work > 0 && s.bad_work <= 40,
        "{} forged shares hashed",
        s.bad_work
    );
    assert_eq!(s.bad_work, s.discouraged);
    assert_eq!(s.hashes_outbound, FORGED * s.bad_work + s.accepted);
}

#[test]
fn inbound_peers_never_use_the_tip_lane() {
    let mut net = Net::new(24, easy(50));
    let mut config = net.config();
    let a = net.node(config.clone());
    config.budgets.global_inbound_rate = 1;
    config.budgets.global_inbound_burst = 1;
    let b = net.node(config);
    net.introduce(b, a);
    net.run(2_000);
    net.find(a, HARD);
    net.run(2_000);
    let best = net.best(a);
    assert_eq!(net.best(b), best);
    let (base, _) = net.make(a, best, HARD, 9);
    for h in 0..15u32 {
        let n = net.hostile(sender(
            vec![share(&forged(&base, h))],
            u64::from(h) + 100,
            None,
        ));
        net.connect(n, b);
    }
    let start = net.ms;
    net.run(4_000);
    let spent = net.nodes[b].engine().stats().hashes_inbound;
    let most = 1 + (net.ms - start) / 1_000 + FORGED;
    assert!((1..most).contains(&spent), "{spent} hashes, at most {most}");
}

#[test]
fn a_valid_share_from_an_inbound_peer_waits_for_the_inbound_budget_even_on_the_tip() {
    let budgets = PowLimits {
        global_inbound_rate: 1,
        global_inbound_burst: 1,
        ..desktop_budgets(4)
    };
    let (mut net, a, b) = pair_with(27, budgets);
    net.latency = (20, 20);
    let best = net.best(b);
    let before = net.nodes[a]
        .engine()
        .chain()
        .share(&best)
        .unwrap()
        .data
        .parent;
    // A late sibling of the best share takes the only token; right after it comes a share on the tip.
    let (sibling, _) = net.make(a, before, HARD, 8);
    let (next, _) = net.make(a, best, HARD, 9);
    let (one, two) = (sibling.id(), next.id());
    let first = net.hostile(sender(vec![share(&sibling)], 100, None));
    let second = net.hostile(sender(vec![share(&next)], 101, None));
    net.connect(first, b);
    net.until(5_000, |n| n.has(b, &one)).expect("the first");
    net.run(5_000);
    let (again, _) = net.make(a, before, HARD, 7);
    let third = net.hostile(sender(vec![share(&again)], 102, None));
    net.connect(third, b);
    net.connect(second, b);
    net.run(900);
    assert!(
        net.has(b, &again.id()) != net.has(b, &two),
        "one token, one share"
    );
    assert_eq!(net.nodes[b].engine().stats().deferred, 1);
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

#[test]
fn shares_the_budget_would_refuse_cost_no_sorting_either() {
    let budgets = PowLimits {
        global_inbound_rate: 1,
        global_inbound_burst: 1,
        ..desktop_budgets(4)
    };
    let (mut net, a, b) = pair_with(30, budgets);
    net.history(a, 180);
    net.run(20_000);
    let best = net.best(a);
    assert_eq!(net.best(b), best);
    // A hundred forged shares, each on another old parent, whose window and order nobody keeps computed.
    for i in 0..20u32 {
        let junk = (0..5)
            .map(|k| {
                let parent = net.nodes[a]
                    .engine()
                    .chain()
                    .ancestor(&best, u64::from(5 * i + k + 96));
                let (s, _) = net.make(a, parent.unwrap(), HARD, 9);
                share(&forged(&s, 5 * i + k))
            })
            .collect();
        let h = net.hostile(sender(junk, u64::from(i) + 100, None));
        net.connect(h, b);
    }
    let draws = |net: &Net| net.nodes[b].engine().chain().draws_computed();
    let before = draws(&net);
    net.run(3_000);
    let done = draws(&net) - before;
    assert!((1..=5).contains(&done), "{done} parents sorted");
    assert!(net.nodes[b].engine().stats().deferred >= 50);
}

#[test]
fn made_up_main_parents_from_inbound_peers_do_not_fill_the_nodes_queue() {
    let (mut net, a, b) = pair(37);
    net.nodes[b].main_ms = 1_000;
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    for h in 0..40u32 {
        let junk = (0..10)
            .map(|i| {
                let mut s = base.clone();
                s.header.prev_hash = BlockHash(sha256(&(10 * h + i).to_le_bytes()));
                share(&s)
            })
            .collect();
        let n = net.hostile(sender(junk, u64::from(h) + 100, None));
        net.connect(n, b);
    }
    net.run(5_000);
    assert_eq!(net.nodes[b].most_looking, 8);
    // An honest outbound peer's share on a main block this node has not seen yet is looked up at once.
    let id = net.find(a, HARD - 3);
    let took = net.until(5_000, |n| n.has(b, &id)).expect("arrives");
    assert!(took <= 1_500, "{took} ms");
}

#[test]
fn one_peer_fills_a_quarter_of_the_waiting_places_at_most() {
    let (mut net, a, b) = pair(28);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    let orphans = (0..60u32)
        .map(|i| {
            let mut s = forged(&base, i);
            s.data.parent = sha256(&i.to_le_bytes());
            share(&s)
        })
        .collect();
    let h = net.hostile(sender(orphans, 100, None));
    net.connect(h, b);
    net.run(3_000);
    assert_eq!(net.nodes[b].engine().waiting().0, MAX_PARKED_PER_PEER);
}

#[test]
fn what_a_banned_peer_left_waiting_is_not_hashed() {
    let mut net = Net::new(38, easy(50));
    let config = net.config();
    let (a, b) = (net.node(config.clone()), net.node(config));
    net.history(a, 3);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    // Ten forged shares on a parent the node does not have, from a peer it chose itself.
    let junk = (0..10).map(|i| share(&forged(&base, i))).collect();
    let h = net.hostile(sender(junk, 100, None));
    net.connect(b, h);
    net.run(2_000);
    assert_eq!(net.nodes[b].engine().waiting().0, 10);
    // An honest peer brings the parent. The first forged share shows what the others are.
    net.introduce(b, a);
    net.until(60_000, |n| n.best(b) == best)
        .expect("the honest chain");
    net.run(5_000);
    let node = net.nodes[b].engine();
    assert_eq!(node.stats().bad_work, 1);
    assert_eq!(node.stats().discouraged, 1);
    assert_eq!(node.waiting(), (0, 0));
    assert!(net.linked(a, b));
}

#[test]
fn a_damaged_copy_that_waits_for_its_parent_does_not_keep_the_good_one_out() {
    let mut net = Net::new(29, easy(50));
    let config = net.config();
    let (a, b) = (net.node(config.clone()), net.node(config));
    net.history(a, 3);
    let best = net.best(a);
    let mut bad = net.nodes[a].engine().chain().share(&best).unwrap().clone();
    bad.data.payout = lock(77);
    let h = net.hostile(sender(vec![share(&bad)], 100, None));
    net.connect(h, b);
    net.run(2_000);
    assert_eq!(
        net.nodes[b].engine().waiting().0,
        1,
        "nothing shows the damage yet"
    );
    net.introduce(b, a);
    let took = net
        .until(60_000, |n| n.best(b) == best)
        .expect("the good copy");
    assert!(took < 15_000, "{took} ms");
    assert_eq!(net.nodes[b].engine().stats().discouraged, 1);
}

#[test]
fn an_empty_budget_makes_honest_shares_wait_and_scores_nobody() {
    let mut net = Net::new(25, easy(50));
    let mut config = net.config();
    let a = net.node(config.clone());
    net.history(a, 15);
    config.budgets.sync_rate = 1;
    config.budgets.sync_burst = 2;
    config.budgets.tip_rate = 1;
    config.budgets.tip_burst = 1;
    let b = net.node(config);
    net.introduce(b, a);
    let best = net.best(a);
    let took = net
        .until(60_000, |n| n.best(b) == best)
        .expect("all of them");
    assert!((4_000..30_000).contains(&took), "{took} ms");
    let s = net.nodes[b].engine().stats();
    assert!(s.deferred > 0);
    assert_eq!((s.accepted, s.invalid, s.discouraged), (15, 0, 0));
    assert!(net.linked(a, b));
    // A pushed one waits as well.
    let next = net.find(a, HARD);
    net.until(10_000, |n| n.has(b, &next)).expect("pushed");
}

#[test]
fn a_damaged_copy_sent_first_does_not_keep_a_valid_share_out() {
    let (mut net, a, b) = pair(26);
    let damage: [fn(&mut Share); 4] = [
        |s| s.txid_branch.push(sha256(b"x")),
        |s| s.cb_witness[36] ^= 1,
        |s| s.data.payout = lock(77),
        |s| s.data.coinbase_value += 1,
    ];
    for (i, f) in damage.into_iter().enumerate() {
        let best = net.best(a);
        let (good, block) = net.make(a, best, HARD, 1);
        let mut bad = good.clone();
        f(&mut bad);
        assert_eq!(bad.id(), good.id(), "the same id");
        let h = net.hostile(sender(vec![share(&bad)], i as u64 + 100, None));
        net.connect(h, b);
        net.run(2_000);
        let s = net.nodes[b].engine().stats();
        // Refused before any hash, the first as a message that does not decode.
        assert_eq!(
            (s.invalid, s.bad_work, s.discouraged),
            (i as u64, 0, i as u64 + 1)
        );
        assert!(!net.linked(h, b));
        let id = good.id();
        net.feed(
            a,
            ltr_p2pool::net::engine::Input::Mined(Box::new(good), Box::new(block)),
        );
        let took = net.until(5_000, |n| n.has(b, &id)).expect("the good copy");
        assert!(took <= 500, "{took} ms");
    }
}

#[test]
fn a_copy_that_waits_for_something_made_up_does_not_keep_a_valid_share_out() {
    let (mut net, a, b) = pair(27);
    // Everything but the header is changed freely: the copies wait for a parent and an uncle that do not exist.
    let damage: [fn(&mut Share); 2] = [
        |s| s.data.parent = sha256(b"parent"),
        |s| s.data.uncles = vec![sha256(b"uncle")],
    ];
    for (i, f) in damage.into_iter().enumerate() {
        let best = net.best(a);
        let (good, block) = net.make(a, best, HARD, 1);
        let mut bad = good.clone();
        f(&mut bad);
        assert_eq!(bad.id(), good.id(), "the same id");
        let h = net.hostile(sender(vec![share(&bad)], i as u64 + 100, None));
        net.connect(h, b);
        net.run(2_000);
        assert_eq!(net.nodes[b].engine().waiting().0, i + 1, "it waits");
        let id = good.id();
        net.feed(
            a,
            ltr_p2pool::net::engine::Input::Mined(Box::new(good), Box::new(block)),
        );
        let took = net.until(5_000, |n| n.has(b, &id)).expect("the good copy");
        assert!(took <= 500, "{took} ms");
        assert!(net.linked(a, b));
    }
}

// ----- §7.3 -----

#[test]
fn a_withheld_block_gives_its_share_no_weight_until_it_is_public() {
    let (mut net, _, b, c) = three(31);
    let best = net.best(b);
    let (s, block) = found(&mut net, b);
    let id = s.id();
    // The share without its block, from a peer that does not answer `getfullblock`.
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = std::rc::Rc::clone(&asked);
    let mut inner = sender(vec![share(&s)], 100, None);
    let h = net.hostile(script(move |look, seen| {
        if matches!(seen, Seen::Got(_, Message::GetFullBlock(_))) {
            count.set(count.get() + 1);
        }
        inner(look, seen)
    }));
    net.connect(h, b);
    net.run(60_000);
    assert!(asked.get() >= 2, "asked for the block, and again");
    let nowhere = |net: &Net| {
        for n in [b, c] {
            assert!(!net.has(n, &id));
            assert_eq!(net.best(n), best);
        }
        assert_eq!(
            net.nodes[c].engine().waiting(),
            (0, 0),
            "it was not passed on"
        );
    };
    nowhere(&net);
    assert_eq!(net.nodes[b].engine().waiting(), (0, 1), "it is held");
    assert_eq!(
        net.nodes[b].engine().stats().discouraged,
        0,
        "a silent peer may be honest"
    );
    // Once the block is public the share counts, everywhere.
    net.public.insert(BlockHash(id), Arc::new(block));
    net.run(15_000);
    for n in [b, c] {
        assert!(net.has(n, &id));
        assert_eq!(net.best(n), id);
        assert_eq!(net.nodes[n].submitted, [BlockHash(id)]);
    }
}

#[test]
fn a_block_that_is_not_the_shares_costs_the_sender_its_connection_and_the_share_nothing() {
    let (mut net, a, b, _) = three(32);
    let (s, block) = found(&mut net, a);
    let (_, other) = found(&mut net, a);
    let id = s.id();
    let wrong = with_block(&s, &other);
    let h = net.hostile(sender(vec![wrong], 100, None));
    net.connect(h, b);
    net.run(3_000);
    assert_eq!(net.nodes[b].engine().stats().discouraged, 1);
    assert!(!net.linked(h, b) && !net.has(b, &id));
    assert!(
        net.nodes[b].submitted.is_empty(),
        "nothing wrong is handed in"
    );
    net.public.insert(BlockHash(id), Arc::new(block));
    net.run(15_000);
    assert!(net.has(b, &id));
}

#[test]
fn a_found_block_and_its_share_go_on_together_and_every_node_hands_the_block_in() {
    let (mut net, a, b, c) = three(33);
    let id = net.find(a, EASY_HEIGHT);
    net.until(3_000, |n| n.has(c, &id))
        .expect("passed on twice");
    for n in [a, b, c] {
        assert_eq!(net.nodes[n].submitted, [BlockHash(id)], "node {n}");
        assert_eq!(net.best(n), id);
    }
    // A node that joins later gets the share alone and finds the block in the main chain.
    let config = net.config();
    let d = net.node(config);
    net.introduce(d, a);
    net.until(30_000, |n| n.best(d) == id).expect("synced");
}

#[test]
fn main_blocks_whose_share_never_came_are_counted() {
    use ltr_p2pool::net::engine::Input;
    let (mut net, a, b) = pair(36);
    let publish = |net: &mut Net, block: &Block| {
        let hash = block.header.hash();
        net.public.insert(hash, Arc::new(block.clone()));
        net.tip = MainTip {
            hash,
            height: EASY_HEIGHT,
            time: net.clock().unix,
        };
        let tip = net.tip;
        net.see(b, tip);
    };
    let count = |net: &Net| net.nodes[b].engine().stats().blocks_without_share;
    // Its share comes after 30 seconds: nothing to count.
    let (s, block) = found(&mut net, a);
    publish(&mut net, &block);
    net.run(30_000);
    net.feed(a, Input::Mined(Box::new(s.clone()), Box::new(block)));
    net.run(60_000);
    assert!(net.has(b, &s.id()));
    assert_eq!(count(&net), 0);
    // A block without a commitment: nothing either.
    let (_, mut plain) = found(&mut net, a);
    plain.txs[0].inputs[0].witness.0[0] = b"solo".to_vec();
    plain.header.time += 1;
    publish(&mut net, &plain);
    net.run(70_000);
    assert_eq!(count(&net), 0);
    // One whose share is kept back.
    let (_, kept) = found(&mut net, a);
    publish(&mut net, &kept);
    net.run(50_000);
    assert_eq!(count(&net), 0);
    net.run(15_000);
    assert_eq!(count(&net), 1);
}

// ----- §9 -----

#[test]
fn inbound_peers_that_fill_every_slot_do_not_cut_a_node_off_from_its_one_honest_peer() {
    let (mut net, a, b) = pair(42);
    // A private chain of valid shares with less work, whose miner connects to the node.
    let config = net.config();
    let private = net.node(config);
    net.history(private, 10);
    net.introduce(private, b);
    // Seventy peers that announce shares that do not exist and answer nothing.
    for h in 0..70u32 {
        let made_up = (0..200u32)
            .map(|i| sha256(&[h.to_le_bytes(), i.to_le_bytes()].concat()))
            .collect();
        let n = net.hostile(sender(
            vec![Message::ShareInv(made_up)],
            u64::from(h) + 100,
            Some(b),
        ));
        net.connect(n, b);
    }
    let worst = slowest(&mut net, a, b, 120);
    assert!(worst <= 500, "an honest share took {worst} ms");
    let (out, inbound) = net.nodes[b].engine().connections();
    assert!(out >= 1 && inbound <= 64, "{out} out, {inbound} in");
    assert_eq!(net.best(a), net.best(b));
}
