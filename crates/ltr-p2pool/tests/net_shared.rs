//! What one peer takes is not missing to another: places in the search for main blocks, turns at the upload limit, the
//! place of the peer asked first (§7.2, §7.3, §8.2), on the harness of `support/cluster.rs`.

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

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use cluster::{
    Act, EASY_BITS, EASY_HEIGHT, HARD, Net, Script, Seen, forged, headers, pair, script, shake,
    share, version, with_block,
};
use ltr_crypto::sha256;
use ltr_p2pool::net::engine::{Config, Input, UPLOAD};
use ltr_p2pool::net::message::{MAX_ANSWER, Message, RawBlock};
use ltr_p2pool::{Share, ShareId};
use ltr_primitives::{
    Amount, BlockHash, BlockHeader, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction,
    TxIn, TxOut, Txid, Witness,
};
use support::{easy, main_id, mine_block};

// ----- shares that wait for a main block -----

#[test]
fn a_share_of_an_answer_keeps_no_block_while_it_waits() {
    let (mut net, a, b) = pair(120);
    net.nodes[a].discarded = true;
    net.cut(b);
    // Two shares in a row that are main blocks, on a block `b`'s main chain lacks.
    let lost = net.lost(main_id(HARD - 1), &[a]);
    net.headers.get_mut(&lost).unwrap().child_bits = EASY_BITS;
    let mut both = Vec::new();
    for _ in 0..2 {
        let best = net.best(a);
        let (s, block) = net.make_at(a, best, lost, 9, Vec::new());
        net.feed(
            a,
            Input::Mined(Box::new(s.clone()), Box::new(block.clone())),
        );
        net.until(1_000, |n| n.has(a, &s.id())).expect("accepted");
        net.nodes[b].lacks.insert(BlockHash(s.id()));
        both.push((s.id(), with_block(&s, &block)));
    }
    let ids: Vec<ShareId> = both.iter().map(|(id, _)| *id).collect();
    let (last, its_header) = (ids[1], net.raw[&lost]);
    let its_block = RawBlock::new(&net.public[&lost]);
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let (mut link, mut answer_at) = (None, u64::MAX);
    let h = net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, 7)
            && let Seen::Got(l, _) = &seen
        {
            link = Some(*l);
            acts.push(Act::Send(*l, Message::ShareInv(vec![last])));
        }
        match (seen, link) {
            (Seen::Got(l, Message::GetShares { .. }), _) => {
                acts.push(Act::Send(l, Message::Shares(ids.clone())));
                acts.extend(both.iter().map(|(_, m)| Act::Send(l, m.clone())));
            }
            (Seen::Got(_, Message::GetMainHeaders { .. }), _) => answer_at = look.ms + 5_000,
            (Seen::Got(l, Message::GetMainBlock(_)), _) => {
                acts.push(Act::Send(l, Message::MainBlock(its_block.clone())));
            }
            (Seen::Got(l, Message::GetFullBlock(id)), _) => {
                count.set(count.get() + 1);
                let its = both.iter().find(|(i, _)| *i == id).unwrap();
                acts.push(Act::Send(l, its.1.clone()));
            }
            (Seen::Tick, Some(l)) if look.ms >= answer_at => {
                answer_at = u64::MAX;
                acts.push(Act::Send(l, headers(lost, vec![its_header])));
            }
            _ => {}
        }
        acts
    }));
    net.connect(h, b);
    net.until(60_000, |n| n.has(b, &last)).expect("taken in");
    assert_eq!(asked.get(), 2, "each block again when it was needed");
}

#[test]
fn two_questions_to_one_peer_are_told_apart() {
    for seed in 0..12 {
        let (mut net, a, b) = pair(1_000 + seed);
        let m1 = net.lost(main_id(HARD - 1), &[a]);
        let m2 = net.lost(main_id(HARD - 1), &[a]);
        let best = net.best(a);
        // Two miners find a share at nearly the same time, one on each of two rival main blocks.
        let ids = [(m1, 1), (m2, 2)].map(|(m, who)| {
            let (s, block) = net.make_at(a, best, m, who, Vec::new());
            let id = s.id();
            net.feed(a, Input::Mined(Box::new(s), Box::new(block)));
            id
        });
        net.run(20_000);
        let stats = net.nodes[b].engine().stats();
        assert_eq!(stats.discouraged, 0, "seed {seed}");
        assert!(ids.iter().all(|i| net.has(b, i)), "seed {seed}");
    }
}

/// `n` made-up branches of `long` headers each: the last of each branch, and all of them.
fn walks(
    n: u32,
    long: u32,
    tag: u32,
    like: &BlockHeader,
) -> (Vec<BlockHash>, HashMap<BlockHash, BlockHeader>) {
    let (mut tops, mut all) = (Vec::new(), HashMap::new());
    for i in 0..n {
        let mut prev = BlockHash(sha256(&[tag.to_le_bytes(), i.to_le_bytes()].concat()));
        for k in 0..long {
            let mut h = *like;
            (h.prev_hash, h.nonce) = (prev, u64::from(k));
            prev = h.hash();
            all.insert(prev, h);
        }
        tops.push(prev);
    }
    (tops, all)
}

/// Names `n` made-up main blocks every twenty seconds, `times` times; asked for a header it gives that one alone, nine
/// seconds later if `slow`, or never. Counts the questions.
fn walker(base: &Share, tag: u32, n: u32, times: u32, slow: bool) -> (Script, Rc<Cell<usize>>) {
    let base = base.clone();
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let (mut link, mut next, mut round) = (None, 0, 0);
    let mut known = HashMap::new();
    let mut answers: Vec<(u64, BlockHash)> = Vec::new();
    let s = script(move |look, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, 100 + u64::from(tag))
            && let Seen::Got(l, _) = &seen
        {
            link = Some(*l);
        }
        match (seen, link) {
            (Seen::Got(_, Message::GetMainHeaders { last, .. }), _) => {
                count.set(count.get() + 1);
                if slow {
                    answers.push((look.ms + 9_000, last));
                }
            }
            (Seen::Closed(_), _) => link = None,
            (Seen::Tick, Some(l)) => {
                while answers.first().is_some_and(|(t, _)| *t <= look.ms) {
                    let (_, last) = answers.remove(0);
                    acts.push(Act::Send(l, headers(last, vec![known[&last]])));
                }
                if look.ms >= next && round < times {
                    (next, round) = (look.ms + 20_000, round + 1);
                    let (tops, all) = walks(n, 130, tag * 1_000 + round, &base.header);
                    known.extend(all);
                    for t in tops {
                        let mut s = base.clone();
                        s.header.prev_hash = t;
                        acts.push(Act::Send(l, share(&s)));
                    }
                }
            }
            _ => {}
        }
        acts
    });
    (s, asked)
}

#[test]
fn searches_for_made_up_blocks_leave_room_for_a_real_one() {
    for peers in [1, 2, 4, 20] {
        let (mut net, a, b) = pair(1_100);
        let best = net.best(a);
        let (base, _) = net.make(a, best, HARD, 9);
        for p in 0..peers {
            let h = net.hostile(walker(&base, p + 1, 16, 1_000, true).0);
            net.connect(h, b);
        }
        net.run(5_000);
        let lost = net.lost(main_id(HARD - 1), &[a]);
        let id = net.find_at(a, lost);
        let took = net.until(1_500_000, |n| n.has(b, &id));
        assert!(took.is_some_and(|t| t <= 15_000), "{peers}: {took:?} ms");
    }
}

#[test]
fn one_host_has_two_places_in_the_search_and_all_inbound_ones_sixteen() {
    let (mut net, a, b) = pair(1_101);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    let mut asked = BTreeMap::new();
    // Three connections of one host, and twelve hosts with one: each names four blocks.
    for p in 0..15u32 {
        let (s, count) = walker(&base, p + 1, 4, 1, false);
        let h = net.hostile(s);
        let host = p.saturating_sub(2);
        net.nodes[h].addr = format!("100.{}.0.1:{}", 60 + host, 1_000 + p)
            .parse()
            .unwrap();
        net.connect(h, b);
        asked.entry(host).or_insert_with(Vec::new).push(count);
    }
    net.run(5_000);
    let hosts = asked.values();
    let hosts: Vec<usize> = hosts.map(|c| c.iter().map(|c| c.get()).sum()).collect();
    assert!(hosts.iter().all(|n| *n <= 2), "{hosts:?}");
    assert_eq!(hosts.iter().sum::<usize>(), 16, "{hosts:?}");
}

#[test]
fn a_search_that_only_drags_on_is_given_up() {
    let (mut net, a, b) = pair(1_102);
    let best = net.best(a);
    let (base, _) = net.make(a, best, HARD, 9);
    let (s, asked) = walker(&base, 1, 1, 1_000, true);
    let h = net.hostile(s);
    net.connect(h, b);
    net.run(20 * 60_000);
    // Two places, half a minute each time, and a pause of a minute at least: at most four headers of nine seconds each.
    let n = asked.get();
    assert!(n <= 2 * 14 * 4, "{n} questions");
}

#[test]
fn a_peer_that_gives_a_branch_by_drops_is_asked_for_half_a_minute_only() {
    let (mut net, a, b) = pair(1_103);
    let mut lost = main_id(HARD - 13);
    for _ in 0..12 {
        lost = net.lost(lost, &[a]);
    }
    let all = net.raw.clone();
    let best = net.best(a);
    let junk = forged(&net.make_at(a, best, lost, 9, Vec::new()).0, 1);
    let (mut link, mut due) = (None, None);
    let h = net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, 7)
            && let Seen::Got(l, _) = &seen
        {
            link = Some(*l);
            acts.push(Act::Send(*l, share(&junk)));
        }
        if let Seen::Got(_, Message::GetMainHeaders { last, .. }) = &seen {
            due = Some((look.ms + 9_000, *last));
        }
        if let (Some((t, last)), Some(l)) = (due, link)
            && look.ms >= t
        {
            due = None;
            acts.push(Act::Send(l, headers(last, vec![all[&last]])));
        }
        acts
    }));
    net.connect(h, b);
    net.run(2_000);
    let id = net.find_at(a, lost);
    let took = net.until(200_000, |n| n.has(b, &id));
    assert!(took.is_some_and(|t| t <= 45_000), "{took:?} ms");
}

#[test]
fn a_share_that_waits_may_come_again_in_an_answer() {
    let (mut net, a, b) = pair(1_201);
    let lost = net.lost(main_id(HARD - 1), &[a]);
    net.nodes[a].away = true;
    let id = net.find_at(a, lost);
    // For more than a minute and a half `a` cannot tell what the block is, and it finds share after share on it.
    for _ in 0..10 {
        net.run(10_000);
        net.find(a, HARD);
        assert!(net.linked(b, a) && !net.has(b, &id));
    }
    net.nodes[a].away = false;
    let took = net.until(60_000, |n| n.best(b) == n.best(a));
    assert!(took.is_some_and(|t| t <= 10_000), "{took:?} ms");
}

#[test]
fn a_block_that_one_peer_named_for_nothing_is_asked_of_the_next_at_once() {
    for before in [100, 300, 700] {
        let (mut net, a, b) = pair(1_200);
        let lost = net.lost(main_id(HARD - 1), &[a]);
        let best = net.best(a);
        let junk = forged(&net.make_at(a, best, lost, 9, Vec::new()).0, 1);
        let (mut link, mut next) = (None, 0);
        let h = net.hostile(script(move |look, seen| {
            let mut acts = Vec::new();
            if shake(&seen, &mut acts, 7)
                && let Seen::Got(l, _) = &seen
            {
                link = Some(*l);
            }
            if let (Seen::Tick, Some(l)) = (&seen, link)
                && look.ms >= next
            {
                next = look.ms + 30_000;
                acts.push(Act::Send(l, share(&junk)));
            }
            acts
        }));
        net.connect(h, b);
        net.run(before * 1_000);
        let id = net.find_at(a, lost);
        let t0 = net.ms;
        let (mut cuts, mut linked) = (0, true);
        while !net.has(b, &id) && net.ms < t0 + 2_000_000 {
            net.run(1_000);
            let now = net.linked(b, a);
            cuts += usize::from(linked && !now);
            linked = now;
            if (net.ms - t0) % 10_000 == 0 {
                net.find(a, HARD);
            }
        }
        let took = net.ms - t0;
        assert_eq!(cuts, 0, "the peer that has it was cut");
        assert!(took <= 15_000, "named {before} s before: {took} ms");
    }
}

#[test]
fn main_headers_are_metered_and_read_one_question_at_a_time() {
    let (mut net, a, _) = pair(1_300);
    let mut last = main_id(HARD - 40);
    for _ in 0..32 {
        last = net.lost(last, &[a]);
    }
    let got: Vec<Rc<Cell<usize>>> = (0..6u64)
        .map(|i| {
            let got = Rc::new(Cell::new(0));
            let count = Rc::clone(&got);
            let (mut link, mut left) = (None, 300);
            let h = net.hostile(script(move |_, seen| {
                let mut acts = Vec::new();
                if shake(&seen, &mut acts, 100 + i)
                    && let Seen::Got(l, _) = &seen
                {
                    link = Some(*l);
                }
                match (&seen, link) {
                    (Seen::Got(_, m @ Message::MainHeaders { .. }), _) if m.size() > 3_000 => {
                        count.set(count.get() + 1);
                    }
                    (Seen::Tick, Some(l)) if left > 0 => {
                        left -= 1;
                        acts.push(Act::Send(l, Message::GetMainHeaders { last, most: 32 }));
                    }
                    _ => {}
                }
                acts
            }));
            net.connect(h, a);
            got
        })
        .collect();
    net.run(31_000);
    for got in got {
        assert!((25..=47).contains(&got.get()), "{} answers", got.get());
    }
    assert_eq!(net.nodes[a].most_reading_headers, 1);
}

#[test]
fn only_so_many_parents_of_a_block_are_fetched() {
    let (mut net, a, b) = pair(1_301);
    net.nodes[a].discarded = true;
    net.cut(b);
    let mut lost = main_id(HARD - 12);
    let mut branch = Vec::new();
    for _ in 0..9 {
        lost = net.lost(lost, &[a]);
        branch.push(net.raw[&lost]);
    }
    net.headers.get_mut(&lost).unwrap().child_bits = EASY_BITS;
    let best = net.best(a);
    let (s, block) = net.make_at(a, best, lost, 9, Vec::new());
    let whole = with_block(&s, &block);
    let blocks: HashMap<BlockHash, RawBlock> = branch
        .iter()
        .map(|h| (h.hash(), RawBlock::new(&net.public[&h.hash()])))
        .collect();
    let asked = Rc::new(RefCell::new(BTreeSet::new()));
    let seen_ids = Rc::clone(&asked);
    let h = net.hostile(script(move |_, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, 7)
            && let Seen::Got(l, _) = &seen
        {
            acts.push(Act::Send(*l, whole.clone()));
        }
        match seen {
            Seen::Got(l, Message::GetFullBlock(_)) => acts.push(Act::Send(l, whole.clone())),
            Seen::Got(l, Message::GetMainHeaders { last, most }) => {
                let end = branch.iter().position(|h| h.hash() == last).unwrap() + 1;
                let from = end.saturating_sub(most.into());
                acts.push(Act::Send(l, headers(last, branch[from..end].to_vec())));
            }
            Seen::Got(l, Message::GetMainBlock(id)) => {
                seen_ids.borrow_mut().insert(id);
                acts.push(Act::Send(l, Message::MainBlock(blocks[&id].clone())));
            }
            _ => {}
        }
        acts
    }));
    net.connect(h, b);
    net.run(120_000);
    assert!(net.has(b, &s.id()));
    assert_eq!(asked.borrow().len(), 6);
}

// ----- turns at the upload limit -----

fn wide(i: usize) -> Transaction {
    Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(Txid(sha256(b"some output")), u32::try_from(i).unwrap()),
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![vec![7; 1_000]; 10]),
        }],
        outputs: vec![TxOut {
            value: Amount::from_units(1),
            lock: OutputLock {
                version: 0x10,
                program: vec![0; 32],
            },
        }],
        lock_time: 0,
    }
}

/// A share of `n` that is a main block of about 100 KB.
fn large(net: &mut Net, n: usize) -> ShareId {
    large_of(net, n, 10)
}

/// One of about ten times `txs` KB.
fn large_of(net: &mut Net, n: usize, txs: usize) -> ShareId {
    let best = net.best(n);
    let (mut s, mut b) = net.make_with(n, best, EASY_HEIGHT, 9, (0..txs).map(wide).collect());
    mine_block(&mut s);
    b.header = s.header;
    let id = s.id();
    net.feed(n, Input::Mined(Box::new(s), Box::new(b)));
    net.until(1_000, |net| net.has(n, &id)).expect("accepted");
    net.run(10_000);
    id
}

/// On a network whose largest block is main's, what a node may give in a second being `upload`.
fn limited(net: &mut Net, upload: u64) -> Config {
    let mut config = net.config();
    (config.network, config.upload) = (Network::Devnet, upload);
    let easy = net.headers.get_mut(&main_id(EASY_HEIGHT)).unwrap();
    easy.child_bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    config
}

/// Asks for these blocks, and for each again as soon as it has it.
fn hog(ids: Vec<ShareId>, nonce: u64) -> Script {
    script(move |_, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, nonce);
        match seen {
            Seen::Got(l, _) if ready => {
                let ask = |i: &ShareId| Act::Send(l, Message::GetFullBlock(*i));
                acts.extend(ids.iter().map(ask));
            }
            Seen::Got(l, Message::FullBlock(s, _)) => {
                acts.push(Act::Send(l, Message::GetFullBlock(s.id())));
            }
            _ => {}
        }
        acts
    })
}

#[test]
fn peers_that_ask_for_blocks_all_the_time_do_not_keep_a_joiner_waiting() {
    for (name, hosts, each, most) in [
        ("ten hosts", 10, 1, 200_000),
        ("one host, thirty connections", 1, 30, 40_000),
    ] {
        let mut net = Net::new(1_400, easy(300));
        let mut config = limited(&mut net, 50_000);
        let a = net.node(config.clone());
        let ids = vec![large(&mut net, a), large(&mut net, a)];
        net.history(a, 300);
        for i in 0..hosts * each {
            let h = net.hostile(hog(ids.clone(), 100 + i));
            net.nodes[h].addr = format!("100.{}.0.1:{}", 60 + i % hosts, 1_000 + i)
                .parse()
                .unwrap();
            net.connect(h, a);
        }
        net.run(20_000);
        config.listen_port = 0;
        let new = net.node(config);
        net.introduce(new, a);
        let took = net.until(1_200_000, |n| n.best(new) == n.best(a));
        assert!(took.is_some_and(|t| t <= most), "{name}: {took:?} ms");
    }
}

/// Sixty hosts ask for blocks of 760 KB all the time: one round of blocks takes 43 seconds, longer than a peer may be
/// silent. The chain is loaded beside the joiner's own, and six blocks with it.
#[test]
fn a_joiner_is_not_cut_off_beside_sixty_hosts_that_ask_for_large_blocks() {
    let mut net = Net::new(1_450, easy(300));
    let mut config = limited(&mut net, UPLOAD);
    let a = net.node(config.clone());
    net.history(a, 300);
    let ids: Vec<ShareId> = (0..6).map(|_| large_of(&mut net, a, 76)).collect();
    net.history(a, 620);
    for i in 0..60 {
        let h = net.hostile(hog(ids[..2].to_vec(), 100 + i));
        net.connect(h, a);
    }
    net.run(70_000);
    assert!(net.nodes[a].engine().chain().base() > 1);
    config.listen_port = 0;
    let new = net.node(config);
    net.nodes[new].lacks.extend(ids.into_iter().map(BlockHash));
    net.tip.time = net.clock().unix;
    let tip = net.tip;
    net.see(a, tip);
    net.see(new, tip);
    net.introduce(new, a);
    let (mut took, start) = (None, net.ms);
    while took.is_none() && net.ms < start + 900_000 {
        took = net.until(10_000, |n| n.best(new) == n.best(a));
        net.find(a, HARD);
        assert!(net.ms < start + 30_000 || net.linked(new, a), "cut off");
    }
    let secs = (net.ms - start) / 1_000;
    assert!(took.is_some() && secs <= 600, "{secs} s");
}

#[test]
fn a_host_that_waits_is_given_a_message_every_ten_seconds() {
    let mut net = Net::new(1_451, easy(300));
    let config = limited(&mut net, UPLOAD);
    let a = net.node(config);
    let ids: Vec<ShareId> = (0..2).map(|_| large_of(&mut net, a, 76)).collect();
    net.history(a, 600);
    for i in 0..60 {
        let h = net.hostile(hog(ids.clone(), 100 + i));
        net.connect(h, a);
    }
    net.run(60_000);
    // It asks for all shares, and for them again as soon as it has them. Its longest wait for a message:
    let longest = Rc::new(Cell::new(0));
    let most = Rc::clone(&longest);
    let (mut last, mut left) = (None, 0);
    let h = net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        let whole = *look.nodes[a].engine().chain().chain_id();
        if let Seen::Got(l, m) = seen {
            let ask = Message::GetShares {
                locator: vec![whole],
                stop: whole,
            };
            match m {
                Message::Shares(ids) => left = ids.len(),
                Message::Share(_) => left -= 1,
                _ if ready => {}
                _ => return acts,
            }
            most.set(most.get().max(look.ms - last.unwrap_or(look.ms)));
            last = Some(look.ms);
            if left == 0 {
                acts.push(Act::Send(l, ask));
            }
        }
        acts
    }));
    net.connect(h, a);
    net.run(300_000);
    let longest = longest.get();
    assert!((5_000..12_000).contains(&longest), "{longest} ms");
}

/// A joiner whose connection ends again and again goes on where it was: with what has come, with the proofs of work it has
/// computed, and with the blocks it waits for.
#[test]
fn a_joiner_keeps_what_it_has_loaded_when_its_connection_ends() {
    let mut net = Net::new(1_460, easy(300));
    // About 18 shares a second, after what may be given at once: a minute for the chain.
    let mut config = limited(&mut net, 6_000);
    let a = net.node(config.clone());
    net.history(a, 600);
    let blocks = [large(&mut net, a), large(&mut net, a)];
    net.history(a, 320);
    net.run(70_000);
    let kept = net.nodes[a].engine().chain().len() as u64;
    assert!(net.nodes[a].engine().chain().base() > 1);
    config.listen_port = 0;
    let new = net.node(config);
    net.nodes[new].lacks.extend(blocks.map(BlockHash));
    net.tip.time = net.clock().unix;
    let tip = net.tip;
    net.see(a, tip);
    net.see(new, tip);
    let mut cuts = 0;
    for _ in 0..60 {
        net.introduce(new, a);
        if net.until(15_000, |n| n.best(new) == n.best(a)).is_some() {
            break;
        }
        net.cut(new);
        net.run(2_000);
        cuts += 1;
    }
    assert_eq!(net.best(new), net.best(a), "never level");
    let (got, s) = (
        net.nodes[new].shares_received as u64,
        net.nodes[new].engine().stats(),
    );
    assert!(cuts >= 3, "{cuts} cuts");
    assert_eq!(net.nodes[new].blocks_received, blocks.len());
    // What was under way when it ended comes twice, and the first answer, which showed that the chain is another one.
    assert!(got <= kept + 500 + cuts * 100, "{got} shares for {kept}");
    assert!(s.hashes_joining <= kept, "{} hashes", s.hashes_joining);
}

/// A pool's node that gives a long chain slowly, and one that is to join it; the length of the chain.
fn slow_pool(seed: u64) -> (Net, usize, usize, usize) {
    let mut net = Net::new(seed, easy(300));
    let mut config = limited(&mut net, 6_000);
    let a = net.node(config.clone());
    net.history(a, 920);
    net.run(70_000);
    config.listen_port = 0;
    let new = net.node(config);
    net.tip.time = net.clock().unix;
    let tip = net.tip;
    net.see(a, tip);
    net.see(new, tip);
    let kept = net.nodes[a].engine().chain().len();
    (net, a, new, kept)
}

#[test]
fn peers_that_hang_up_in_the_middle_of_a_long_chain_do_not_cost_another_ones_part() {
    let (mut net, a, new, kept) = slow_pool(1_462);
    // Three chosen peers in turn give all but the last twenty shares of the chain at once, and are gone.
    let hosts: Vec<usize> = (0..3)
        .map(|_| {
            net.hostile(script(move |look, seen| {
                let mut acts = Vec::new();
                let ready = shake(&seen, &mut acts, 7);
                let chain = look.nodes[a].engine().chain();
                match seen {
                    Seen::Got(l, _) if ready => {
                        acts.push(Act::Send(l, Message::ShareInv(vec![chain.best()])));
                    }
                    Seen::Got(l, Message::GetShares { locator, stop }) => {
                        let ids = chain.answer(&locator, &stop, MAX_ANSWER);
                        let last = ids.last() == Some(&chain.best());
                        let given = ids.len() - if last { 20 } else { 0 };
                        acts.push(Act::Send(l, Message::Shares(ids.clone())));
                        let shares = ids[..given].iter().map(|id| chain.share(id).unwrap());
                        acts.extend(shares.map(|s| Act::Send(l, share(s))));
                        acts.extend(last.then_some(Act::Hang(l)));
                    }
                    _ => {}
                }
                acts
            }))
        })
        .collect();
    let before = net.nodes[new].shares_received;
    let (mut level, mut others) = (false, 0);
    for i in 0..30 {
        net.introduce(new, a);
        level = net.until(15_000, |n| n.best(new) == n.best(a)).is_some();
        if level {
            break;
        }
        net.cut(new);
        net.nodes[a].discarded = i < hosts.len();
        net.run(2_000);
        if let Some(h) = hosts.get(i) {
            let had = net.nodes[new].shares_received;
            net.introduce(new, *h);
            net.until(20_000, |n| n.linked(new, *h)).expect("connected");
            net.until(60_000, |n| !n.linked(new, *h)).expect("it ends");
            others += net.nodes[new].shares_received - had;
            net.nodes[a].discarded = false;
        }
    }
    assert!(level, "never level");
    assert!(others > 3 * (kept - 100), "{others} shares of the others");
    let got = net.nodes[new].shares_received - before - others;
    assert!(got <= kept + 1_000, "{got} shares for {kept}");
}

#[test]
fn nothing_is_kept_of_the_chain_of_a_peer_that_connected_by_itself() {
    // A peer is gone in the middle of its chain and comes back; both times the joiner chose it, or it came by itself.
    for chosen in [[true, true], [false, false], [false, true]] {
        let (mut net, a, new, _) = slow_pool(1_463);
        let (mut asked, from_the_start) = (0, Rc::new(Cell::new(0)));
        let count = Rc::clone(&from_the_start);
        let h = net.hostile(script(move |look, seen| {
            let mut acts = Vec::new();
            let ready = shake(&seen, &mut acts, 7);
            let chain = look.nodes[a].engine().chain();
            match seen {
                Seen::Got(l, _) if ready => {
                    acts.push(Act::Send(l, Message::ShareInv(vec![chain.best()])));
                }
                Seen::Got(l, Message::GetShares { locator, stop }) => {
                    asked += 1;
                    if locator.first() == Some(chain.chain_id()) {
                        count.set(count.get() + 1);
                    }
                    let ids = chain.answer(&locator, &stop, MAX_ANSWER);
                    let given = if asked == 3 { 200 } else { ids.len() };
                    acts.push(Act::Send(l, Message::Shares(ids.clone())));
                    let shares = ids[..given].iter().map(|id| chain.share(id).unwrap());
                    acts.extend(shares.map(|s| Act::Send(l, share(s))));
                    acts.extend((asked == 3).then_some(Act::Hang(l)));
                }
                _ => {}
            }
            acts
        }));
        for (i, chosen) in chosen.into_iter().enumerate() {
            if chosen {
                net.introduce(new, h);
            } else {
                net.connect(h, new);
            }
            net.until(20_000, |n| n.linked(new, h)).expect("connected");
            // One that came by itself waits its turn first.
            if i == 0 {
                let ends = net.until(900_000, |n| !n.linked(new, h));
                ends.expect("it hangs up");
                assert_eq!(from_the_start.replace(0), 2, "one shows where it stands");
            }
        }
        let took = net.until(900_000, |n| n.best(new) == n.best(a));
        assert!(took.is_some(), "never level");
        let goes_on = from_the_start.get() == 0;
        assert_eq!(goes_on, chosen == [true; 2], "{chosen:?}");
    }
}

#[test]
fn a_load_that_ends_between_an_uncle_and_its_share_goes_on_there() {
    let mut net = Net::new(1_462, easy(300));
    let mut config = net.config();
    let a = net.node(config.clone());
    net.history(a, 400);
    let chain = net.nodes[a].engine().chain();
    let below = chain.share(&chain.best()).unwrap().data.parent;
    let (uncle, block) = net.make(a, below, HARD, 2);
    net.feed(a, Input::Mined(Box::new(uncle.clone()), Box::new(block)));
    net.history(a, 520);
    net.run(70_000);
    let (kept, uncle) = (net.nodes[a].engine().chain().len(), uncle.id());
    // A peer whose connection ends after the uncle, when it is asked for the whole chain.
    let (mut asked, mut end) = (0, None);
    let h = net.hostile(script(move |look, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        let chain = look.nodes[a].engine().chain();
        match seen {
            Seen::Tick => {
                if let Some((l, _)) = end.take_if(|(_, at)| look.ms >= *at) {
                    acts.push(Act::Hang(l));
                }
            }
            Seen::Got(l, _) if ready => {
                acts.push(Act::Send(l, Message::ShareInv(vec![chain.best()])));
            }
            Seen::Got(l, Message::GetShares { locator, stop }) => {
                asked += 1;
                let ids = chain.answer(&locator, &stop, MAX_ANSWER);
                acts.push(Act::Send(l, Message::Shares(ids.clone())));
                for id in ids {
                    acts.push(Act::Send(l, share(chain.share(&id).unwrap())));
                    if asked == 2 && id == uncle {
                        end = Some((l, look.ms + 5_000));
                        break;
                    }
                }
            }
            _ => {}
        }
        acts
    }));
    config.listen_port = 0;
    let new = net.node(config);
    net.introduce(new, h);
    net.until(20_000, |n| n.linked(new, h)).expect("connected");
    net.until(20_000, |n| !n.linked(new, h)).expect("it ends");
    let part = net.nodes[new].shares_received;
    assert!((700..1_200).contains(&part), "{part} shares");
    let took = net.until(120_000, |n| n.best(new) == n.best(a));
    assert!(took.is_some(), "never level");
    let got = net.nodes[new].shares_received;
    assert!(got <= kept + MAX_ANSWER + 10, "{got} shares for {kept}");
}

#[test]
fn a_peer_that_follows_another_chain_when_it_is_back_is_loaded_from_the_start() {
    let mut net = Net::new(1_461, easy(300));
    let mut config = limited(&mut net, 6_000);
    // Two chains, and one host that has first the one and then the other.
    let pools = [net.node(config.clone()), net.node(config.clone())];
    for (i, n) in pools.into_iter().enumerate() {
        net.nodes[n].addr = format!("100.7.0.1:{}", 1_000 + i).parse().unwrap();
        net.history(n, 920);
    }
    net.run(70_000);
    config.listen_port = 0;
    let new = net.node(config);
    net.tip.time = net.clock().unix;
    let tip = net.tip;
    for n in [pools[0], pools[1], new] {
        net.see(n, tip);
    }
    net.introduce(new, pools[0]);
    net.run(20_000);
    assert!(
        net.nodes[new].shares_received > 550,
        "a part of the chain has come"
    );
    net.nodes[pools[0]].discarded = true;
    net.cut(new);
    net.run(2_000);
    net.introduce(new, pools[1]);
    let took = net.until(200_000, |n| n.best(new) == n.best(pools[1]));
    assert!(took.is_some(), "it waits as for a chain that was no better");
}

#[test]
fn a_block_counts_before_the_next_one_is_given() {
    let mut net = Net::new(1_401, easy(50));
    let config = limited(&mut net, 10_000);
    let a = net.node(config);
    net.history(a, 5);
    // Those the node keeps at hand are the last eight.
    let ids: Vec<ShareId> = (0..16).map(|_| large(&mut net, a)).collect();
    net.run(30_000);
    let got = Rc::new(RefCell::new(BTreeSet::new()));
    let (asks, list) = (ids[..8].to_vec(), Rc::clone(&got));
    let h = net.hostile(script(move |_, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        match seen {
            Seen::Got(l, _) if ready => {
                let ask = |i: &ShareId| Act::Send(l, Message::GetFullBlock(*i));
                acts.extend(asks.iter().map(ask));
            }
            Seen::Got(_, Message::FullBlock(s, _)) => {
                list.borrow_mut().insert(s.id());
            }
            _ => {}
        }
        acts
    }));
    net.connect(h, a);
    net.run(3_000);
    // What may be given at once is sixteen seconds' worth: the second block of 100 KB goes beyond it.
    assert_eq!(got.borrow().len(), 2);
    net.run(100_000);
    assert_eq!(got.borrow().len(), 8, "each in the end");
}

// ----- the peer that is asked first -----

/// A public peer that claims a height; silent when it is asked, from the first question (`after` 0) or a later one on.
/// Before that it gives what node 0 has.
fn silent(nonce: u64, after: usize) -> Script {
    let mut asked = 0;
    script(move |look, seen| {
        let mut acts = Vec::new();
        match seen {
            Seen::Got(l, Message::Version(_)) => {
                let mut v = version(true);
                (v.nonce, v.start_height) = (nonce, 4_000_000);
                acts.push(Act::Send(l, Message::Version(v)));
                acts.push(Act::Send(l, Message::Verack));
            }
            Seen::Got(l, Message::Ping(n)) => acts.push(Act::Send(l, Message::Pong(n))),
            Seen::Got(l, Message::GetShares { locator, stop }) => {
                asked += 1;
                if asked <= after {
                    let chain = look.nodes[0].engine().chain();
                    let ids = chain.answer(&locator, &stop, MAX_ANSWER);
                    let shares = ids.iter().map(|i| share(chain.share(i).unwrap()));
                    acts.extend(shares.map(|m| Act::Send(l, m)));
                    acts.insert(0, Act::Send(l, Message::Shares(ids.clone())));
                }
            }
            _ => {}
        }
        acts
    })
}

#[test]
fn silent_peers_that_claim_a_height_hold_a_joiner_up_for_seconds_only() {
    // The second pool is older than what a store keeps, so its chain is loaded beside the joiner's own.
    for (window, shares, after) in [(300, 900, 0), (50, 400, 0), (50, 400, 1)] {
        let mut net = Net::new(1_600, easy(window));
        let config = net.config();
        let a = net.node(config.clone());
        net.history(a, shares);
        let new = net.node(config);
        for k in 0..7 {
            let h = net.hostile(silent(900 + k, after));
            net.introduce(new, h);
        }
        net.run(20_000);
        net.introduce(new, a);
        let took = net.until(1_200_000, |n| n.best(new) == n.best(a));
        assert!(took.is_some_and(|t| t <= 60_000), "{window}: {took:?} ms");
    }
}
