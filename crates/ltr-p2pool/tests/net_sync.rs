//! Sync and relay (§8.2, §7.1 step 3): nodes with latency and loss between them end on the same chain; one that joins
//! late catches up; what is missing is fetched; peers that stall, answer nothing or answer rubbish cost little.

#![allow(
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
use std::collections::BTreeSet;
use std::rc::Rc;

use cluster::{Act, EASY_HEIGHT, HARD, Net, Seen, pair, script, shake, share};
use ltr_crypto::sha256;
use ltr_p2pool::ShareId;
use ltr_p2pool::net::engine::{ANSWER_STALL, MAX_PARKED, MAX_PARKED_PER_PEER};
use ltr_p2pool::net::message::Message;
use ltr_primitives::BlockHash;
use support::{easy, main_id};

/// A share every ten seconds on average at a random node, for `shares` shares, then a quiet minute.
fn mine_for(net: &mut Net, miners: &[usize], shares: usize) -> Vec<ShareId> {
    let mut made = Vec::new();
    for _ in 0..shares {
        let wait = 1 + net.rng.next_u64() % 20_000;
        net.run(wait);
        let who = miners[net.rng.below(miners.len())];
        made.push(net.find(who, HARD));
    }
    net.run(60_000);
    made
}

#[test]
fn nodes_with_latency_and_loss_end_on_one_chain_with_every_share() {
    let mut forks = 0;
    for seed in 1..=3 {
        let mut net = Net::new(seed, easy(50));
        net.latency = (50, 1_500);
        net.loss_ppm = 50_000;
        let config = net.config();
        let nodes: Vec<usize> = (0..7).map(|_| net.node(config.clone())).collect();
        // Each knows only the one before it; the rest they learn from each other.
        for w in nodes.windows(2) {
            net.introduce(w[1], w[0]);
        }
        let mut made = mine_for(&mut net, &nodes, 120);
        // Two last shares of equal work: each node keeps the one it received first (§5.5), until the next share.
        let work = |net: &Net, n: usize| {
            let c = net.nodes[n].engine().chain();
            c.cumulative_work(&c.best())
        };
        for n in &nodes {
            assert_eq!(work(&net, *n), work(&net, 0), "seed {seed}, node {n}");
        }
        made.push(net.find(0, HARD));
        net.run(20_000);
        let best = net.best(0);
        for n in &nodes {
            assert_eq!(net.best(*n), best, "seed {seed}, node {n}");
            for id in &made {
                assert!(net.has(*n, id), "seed {seed}: node {n} lacks a share");
            }
            assert!(
                net.nodes[*n].engine().connections().0 >= 2,
                "gossip found more peers"
            );
            assert_eq!(net.nodes[*n].engine().stats().invalid, 0);
            assert_eq!(net.nodes[*n].engine().waiting(), (0, 0));
        }
        // A share beside the best chain is named as an uncle, so its work is counted and paid. Two kinds cannot be: one
        // whose parent is beside the chain itself (§5.4, rule 3), and one so late that three more shares were made
        // before their makers could know it.
        let chain = net.nodes[0].engine().chain();
        let (mut on, mut named) = (BTreeSet::from([*chain.chain_id()]), BTreeSet::new());
        let mut at = best;
        while let Some(share) = chain.share(&at) {
            on.insert(at);
            named.extend(share.data.uncles.iter().copied());
            at = share.data.parent;
        }
        let time = |id: &ShareId| chain.share(id).unwrap().header.time;
        for id in made
            .iter()
            .filter(|m| !on.contains(*m) && !named.contains(*m))
        {
            let last_chance = chain
                .ancestor(&best, chain.height(id).unwrap() + 3)
                .unwrap_or(best);
            assert!(
                !on.contains(&chain.share(id).unwrap().data.parent)
                    || time(&last_chance) < time(id) + 15,
                "seed {seed}: a share could have been named as an uncle"
            );
        }
        let named = named.len();
        forks += named;
    }
    assert!(forks > 0, "the latency made forks");
}

#[test]
fn a_run_depends_on_its_seed_and_on_nothing_else() {
    let run = |seed| {
        let mut net = Net::new(seed, easy(50));
        net.loss_ppm = 50_000;
        // Each node only ever knows one address to dial, so it has no choice to make (`support/cluster.rs`).
        let mut config = net.config();
        config.outbound = 1;
        config.listen_port = 0;
        let nodes: Vec<usize> = (0..5).map(|_| net.node(config.clone())).collect();
        for w in nodes.windows(2) {
            net.introduce(w[1], w[0]);
        }
        mine_for(&mut net, &nodes, 30);
        net.digest
    };
    assert_eq!(run(11), run(11));
    assert_ne!(run(11), run(12));
}

#[test]
fn a_node_that_joins_late_catches_up_without_fetching_everything_from_everybody() {
    let mut net = Net::new(4, easy(500));
    let config = net.config();
    let old: Vec<usize> = (0..4).map(|_| net.node(config.clone())).collect();
    net.history(old[0], 1_300);
    for n in &old[1..] {
        net.introduce(*n, old[0]);
    }
    let best = net.best(old[0]);
    // Three nodes at once, each also connected to the others, which are as far behind and come in as inbound peers.
    let took = net
        .until(120_000, |n| old.iter().all(|o| n.best(*o) == best))
        .expect("the old nodes agree");
    assert!(took < 30_000, "{took} ms");
    for o in &old[1..] {
        let got = net.nodes[*o].shares_received;
        assert!(
            (1_300..2_600).contains(&got),
            "{got} shares received for 1,300"
        );
    }
    assert!(
        net.nodes[old[0]].shares_received < 50,
        "history is not pushed"
    );
    let new = net.node(config);
    for o in &old {
        net.introduce(new, *o);
    }
    let took = net
        .until(60_000, |n| n.best(new) == best)
        .expect("caught up");
    assert!(took < 20_000, "{took} ms");
    let got = net.nodes[new].shares_received;
    assert!(
        (1_300..1_400).contains(&got),
        "{got} shares received for 1,300"
    );
}

#[test]
fn a_missing_main_parent_is_waited_for_and_never_held_against_the_peer() {
    let mut net = Net::new(5, easy(50));
    let config = net.config();
    let (a, b) = (net.node(config.clone()), net.node(config));
    net.introduce(b, a);
    net.run(5_000);
    let first = net.find(a, HARD);
    net.run(5_000);
    assert!(net.has(b, &first));
    // `b`'s Lataris node is behind: it does not have the block the next shares are made on.
    net.nodes[b].lacks.insert(main_id(HARD - 1));
    let late = net.find(a, HARD - 1);
    net.run(2_000);
    let later = net.find(a, HARD);
    net.run(30_000);
    assert!(!net.has(b, &late) && !net.has(b, &later));
    assert_eq!(net.nodes[b].engine().waiting(), (2, 0), "both wait");
    net.nodes[b].lacks.clear();
    net.run(10_000);
    assert_eq!(net.best(b), later);
    assert_eq!(net.nodes[b].engine().waiting(), (0, 0));
    assert!(net.linked(a, b));
    // The same in the middle of an answer to a node that joins.
    let config = net.config();
    let c = net.node(config);
    net.nodes[c].lacks.insert(main_id(HARD - 1));
    net.introduce(c, a);
    net.run(20_000);
    assert!(net.has(c, &first) && !net.has(c, &late));
    net.nodes[c].lacks.clear();
    net.run(120_000);
    assert_eq!(net.best(c), later);
}

/// Shares nobody has the parent of: free to make.
fn orphan(net: &mut Net, n: usize, i: u32) -> ltr_p2pool::Share {
    let g = *net.nodes[n].engine().chain().chain_id();
    let (mut s, _) = net.make(n, g, HARD, 9);
    s.data.parent = sha256(&i.to_le_bytes());
    s.data.height = 5;
    s.header.nonce += u64::from(i);
    s
}

#[test]
fn a_flood_of_orphans_fills_neither_the_pool_nor_the_way_of_honest_shares() {
    let mut net = Net::new(6, easy(50));
    let config = net.config();
    let (a, b) = (net.node(config.clone()), net.node(config));
    net.introduce(b, a);
    net.history(a, 20);
    net.run(20_000);
    // Six hostile peers with a thousand orphans each, a hundred every tick.
    for h in 0..6u32 {
        let junk: Vec<_> = (0..1_000)
            .map(|i| orphan(&mut net, a, h * 1_000 + i))
            .collect();
        let mut left = junk.into_iter();
        let mut on = None;
        let flood = script(move |_, seen| {
            let mut acts = Vec::new();
            if shake(&seen, &mut acts, u64::from(h) + 7)
                && let Seen::Got(l, _) = seen
            {
                on = Some(l);
            }
            if let (Some(l), Seen::Tick) = (on, &seen) {
                acts.extend(
                    left.by_ref()
                        .take(100)
                        .map(|s| Act::Send(l, Message::Share(Box::new(s)))),
                );
            }
            acts
        });
        let h = net.hostile(flood);
        net.connect(h, b);
    }
    let mut most = 0;
    for _ in 0..60 {
        net.run(1_000);
        most = most.max(net.nodes[b].engine().waiting().0);
    }
    assert!(
        most > MAX_PARKED_PER_PEER && most <= MAX_PARKED,
        "{most} parked"
    );
    assert!(net.nodes[b].engine().stats().flooded > 0);
    let made = net.find(a, HARD);
    let took = net
        .until(5_000, |n| n.has(b, &made))
        .expect("an honest share arrives");
    assert!(took <= 500, "{took} ms");
    // After twenty minutes nothing of it is left.
    net.run(21 * 60_000);
    assert_eq!(net.nodes[b].engine().waiting().0, 0);
}

/// A peer that shows a share and then answers every `getshares` with what `answer` makes of it.
fn teaser(
    shown: ShareId,
    nonce: u64,
    mut answer: impl FnMut(usize) -> Vec<Act> + 'static,
) -> cluster::Script {
    Box::new(move |_, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, nonce)
            && let Seen::Got(l, _) = seen
        {
            acts.push(Act::Send(l, Message::ShareInv(vec![shown])));
        }
        if let Seen::Got(l, Message::GetShares { .. }) = seen {
            acts.extend(answer(l));
        }
        acts
    })
}

#[test]
fn a_peer_that_never_answers_or_stops_halfway_is_left_for_another() {
    let mut net = Net::new(7, easy(50));
    let mut config = net.config();
    let a = net.node(config.clone());
    net.history(a, 200);
    let shown = net.best(a);
    let silent = net.hostile(teaser(shown, 1, |_| Vec::new()));
    let half = net.hostile(teaser(shown, 2, move |l| {
        vec![Act::Send(l, Message::Shares(vec![shown; 1]))]
    }));
    config.outbound = 3;
    let b = net.node(config);
    net.introduce(b, silent);
    net.introduce(b, half);
    net.until(3_000, |n| n.linked(b, silent) && n.linked(b, half))
        .expect("connected");
    net.run(1_000);
    net.introduce(b, a);
    let took = net
        .until(120_000, |n| n.best(b) == shown)
        .expect("from the honest peer");
    assert!(took <= 2 * 10_000 + 5_000, "{took} ms");
    let stall = u64::try_from(ANSWER_STALL.as_millis()).unwrap();
    net.run(stall + 10_000);
    // Given up without a score: a slow peer is not a hostile one.
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

#[test]
fn a_peer_whose_answers_bring_nothing_is_given_up() {
    let mut net = Net::new(8, easy(50));
    let config = net.config();
    let b = net.node(config);
    let mut n = 0u32;
    let tease = script(move |_, seen| {
        let mut acts = Vec::new();
        let mut show = shake(&seen, &mut acts, 3);
        if let Seen::Got(l, Message::GetShares { .. }) = &seen {
            acts.push(Act::Send(*l, Message::Shares(Vec::new())));
            show = true;
        }
        if show && let Seen::Got(l, _) = seen {
            n += 1;
            acts.push(Act::Send(
                l,
                Message::ShareInv(vec![sha256(&n.to_le_bytes())]),
            ));
        }
        acts
    });
    let h = net.hostile(tease);
    net.connect(h, b);
    net.until(5_000, |n| n.linked(h, b)).unwrap();
    net.until(10_000, |n| !n.linked(h, b))
        .expect("disconnected");
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

#[test]
fn rubbish_is_scored_as_p2p_10_does() {
    let ids = vec![sha256(b"x")];
    // (what it sends, how often until it is discouraged)
    let cases: Vec<(Message, usize)> = vec![
        (Message::Shares(ids), 5),
        (Message::Verack, 10),
        (Message::Version(cluster::version(true)), 10),
    ];
    for (i, (m, times)) in cases.into_iter().enumerate() {
        for (send, gone) in [(times - 1, false), (times, true)] {
            let mut net = Net::new(9, easy(50));
            let config = net.config();
            let b = net.node(config);
            let m = m.clone();
            let h = net.hostile(Box::new(move |_, seen| {
                let mut acts = Vec::new();
                if shake(&seen, &mut acts, 4)
                    && let Seen::Got(l, _) = seen
                {
                    acts.extend((0..send).map(|_| Act::Send(l, m.clone())));
                }
                acts
            }));
            net.connect(h, b);
            net.run(5_000);
            assert_eq!(!net.linked(h, b), gone, "case {i}, {send} times");
            assert_eq!(net.nodes[b].engine().stats().discouraged, u64::from(gone));
            // A discouraged address does not get in again.
            net.connect(h, b);
            net.run(5_000);
            assert_eq!(!net.linked(h, b), gone);
        }
    }
}

#[test]
fn a_node_whose_connections_break_comes_back_and_catches_up() {
    let mut net = Net::new(10, easy(50));
    let config = net.config();
    let (a, b) = (net.node(config.clone()), net.node(config));
    net.introduce(b, a);
    net.run(5_000);
    let one = net.find(a, HARD);
    net.run(2_000);
    assert!(net.has(b, &one));
    // `a` is away for five minutes.
    net.nodes[a].discarded = true;
    net.cut(a);
    net.run(2_000);
    assert!(!net.linked(a, b));
    let mine = net.find(b, HARD);
    for _ in 0..30 {
        net.run(10_000);
        net.find(a, HARD);
    }
    net.nodes[a].discarded = false;
    let best = net.best(a);
    // The longest wait between two dials is a minute ([P2P-9]).
    let took = net.until(90_000, |n| n.best(b) == best && n.has(a, &mine));
    assert!(took.is_some(), "both have both branches");
}

/// Every sixth share is a main block.
fn one_in_six(i: usize) -> u32 {
    if i % 6 == 5 { EASY_HEIGHT } else { HARD }
}

#[test]
fn catching_up_over_many_main_blocks_fetches_each_share_once() {
    let mut net = Net::new(21, easy(300));
    let mut config = net.config();
    let a = net.node(config.clone());
    net.history_on(a, 901, one_in_six);
    // One connection between the two: over a second one each new share would be pushed a second time.
    config.listen_port = 0;
    let c = net.node(config);
    net.introduce(c, a);
    // The chain grows meanwhile, a block every sixth time too.
    for i in 0..18 {
        net.run(10_000);
        net.find(a, one_in_six(i));
    }
    net.run(2_000);
    assert_eq!(net.best(c), net.best(a), "{} of 919", net.height(c));
    let n = &net.nodes[c];
    assert!(
        (919..=930).contains(&n.shares_received),
        "{} shares received for 919",
        n.shares_received
    );
    // Its own main chain has the blocks: only the new ones come from the peer.
    assert!(n.blocks_received <= 4, "{} blocks", n.blocks_received);
    assert_eq!(n.engine().stats().discouraged, 0);
}

#[test]
fn blocks_that_only_the_peer_has_hold_an_answer_up_and_do_not_end_it() {
    let mut net = Net::new(22, easy(50));
    let config = net.config();
    let a = net.node(config.clone());
    net.history_on(a, 60, one_in_six);
    let c = net.node(config);
    let blocks: Vec<BlockHash> = net.public.keys().copied().collect();
    assert_eq!(blocks.len(), 10);
    net.nodes[c].lacks.extend(blocks);
    net.introduce(c, a);
    let best = net.best(a);
    let took = net.until(60_000, |n| n.best(c) == best).expect("caught up");
    assert!(took < 20_000, "{took} ms");
    let n = &net.nodes[c];
    assert_eq!((n.shares_received, n.blocks_received), (70, 10));
    assert_eq!(n.submitted.len(), 10, "each is handed in");
}

/// Claims a chain of height `height` in its version and shows no share; `answer`: to each `getshares`.
fn quiet(height: u32, mut answer: impl FnMut(usize) -> Vec<Act> + 'static) -> cluster::Script {
    script(move |_, seen| {
        let mut acts = Vec::new();
        shake(&seen, &mut acts, 6);
        for a in &mut acts {
            if let Act::Send(_, Message::Version(v)) = a {
                v.start_height = height;
            }
        }
        if let Seen::Got(l, Message::GetShares { .. }) = seen {
            acts.extend(answer(l));
        }
        acts
    })
}

#[test]
fn a_peer_with_a_higher_chain_is_asked_though_it_shows_no_share() {
    let (mut net, a, b) = pair(23);
    net.cut(b);
    net.nodes[a].discarded = true;
    net.history(a, 10);
    let chain = net.nodes[a].engine().chain();
    let ids: Vec<ShareId> = (21..=30)
        .map(|h| chain.ancestor(&chain.best(), h).unwrap())
        .collect();
    let shares: Vec<Message> = ids.iter().map(|i| share(chain.share(i).unwrap())).collect();
    let best = net.best(a);
    let h = net.hostile(quiet(30, move |l| {
        std::iter::once(Message::Shares(ids.clone()))
            .chain(shares.iter().cloned())
            .map(|m| Act::Send(l, m))
            .collect()
    }));
    net.connect(h, b);
    net.until(5_000, |n| n.best(b) == best)
        .expect("asked and answered");
}

#[test]
fn a_height_with_nothing_behind_it_is_believed_once() {
    let (mut net, _, b) = pair(24);
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let h = net.hostile(quiet(1_000_000, move |l| {
        count.set(count.get() + 1);
        vec![Act::Send(l, Message::Shares(Vec::new()))]
    }));
    net.connect(h, b);
    net.run(10 * 60_000);
    assert!(net.linked(h, b), "it may have lost them");
    assert_eq!(asked.get(), 1);
}

#[test]
fn a_named_peer_is_tried_at_all_its_addresses_and_at_the_new_one_when_it_has_moved() {
    let mut net = Net::new(51, easy(50));
    let mut config = net.config();
    // Nobody passes an address on.
    config.listen_port = 0;
    let [a, b, moved] = [(); 3].map(|()| net.node(config.clone()));
    let at = |net: &Net, n: usize| net.nodes[n].addr;
    let nobody = ["203.0.113.1:47560", "203.0.113.2:47560"].map(|x| x.parse().unwrap());
    let addrs = [nobody[0], at(&net, b), nobody[1]];
    net.nodes[a].engine_mut().name_peer("b.example", &addrs);
    let connected = |net: &Net| net.nodes[a].engine().is_connected_to("b.example");
    assert!(!connected(&net));
    assert!(net.until(5_000, connected).is_some());
    // For a moment it is gone. The address that worked is the first to be tried.
    net.run(1_000);
    let dials = net.nodes[a].dials;
    net.cut(b);
    net.run(100);
    assert!(net.until(5_000, connected).is_some());
    assert_eq!(net.nodes[a].dials, dials + 1);
    // It has gone for good. That is no reason to dial it all the time.
    net.nodes[b].discarded = true;
    net.cut(b);
    net.run(600_000);
    assert!(!connected(&net));
    let tried = net.nodes[a].dials - dials;
    assert!((150..250).contains(&tried), "{tried} times in ten minutes");
    // Its name has another address now.
    let addr = at(&net, moved);
    net.nodes[a].engine_mut().name_peer("b.example", &[addr]);
    assert!(net.until(5_000, connected).is_some());
    assert!(net.linked(a, moved));
}
