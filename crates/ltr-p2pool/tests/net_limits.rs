//! What one peer, and all of them together, can make a node send, keep and read (§7.2, §8.2, §10).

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

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use cluster::{
    Act, EASY_HEIGHT, HARD, Net, Script, Seen, pair, script, sender, shake, share, with_block,
};
use ltr_crypto::sha256;
use ltr_p2pool::main_chain::Submitted;
use ltr_p2pool::net::engine::Input;
use ltr_p2pool::net::message::Message;
use ltr_p2pool::{Share, ShareId};
use ltr_primitives::{
    Amount, Block, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxIn, TxOut, Txid,
    Witness,
};
use support::{easy, main_id, mine_block};

/// Asks a question every 100 ms once the handshake is done, `n` in all, and counts what comes back for which `count` is
/// true.
fn asker(
    question: Message,
    n: usize,
    mut count: impl FnMut(&Message) -> bool + 'static,
) -> (Script, Rc<Cell<usize>>) {
    let got = Rc::new(Cell::new(0));
    let answers = Rc::clone(&got);
    let (mut link, mut asked) = (None, 0);
    let s = script(move |_, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, 7)
            && let Seen::Got(l, _) = &seen
        {
            link = Some(*l);
        }
        match (&seen, link) {
            (Seen::Got(_, m), _) if count(m) => answers.set(answers.get() + 1),
            (Seen::Tick, Some(l)) if asked < n => {
                asked += 1;
                acts.push(Act::Send(l, question.clone()));
            }
            _ => {}
        }
        acts
    });
    (s, got)
}

#[test]
fn pushed_shares_count_as_messages_and_an_answers_do_not() {
    let (mut net, a, b) = pair(80);
    let best = net.best(a);
    let (s, _) = net.make(a, best, HARD, 9);
    let h = net.hostile(sender(vec![share(&s); 2_500], 100, None));
    net.connect(h, b);
    net.run(5_000);
    assert!(!net.linked(h, b));
    assert!(net.has(b, &s.id()), "the first was as good as any");
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);

    // Three thousand shares that were asked for are no flood.
    let mut net = Net::new(82, easy(1_000));
    let config = net.config();
    let a = net.node(config.clone());
    net.history(a, 3_000);
    let b = net.node(config);
    net.introduce(b, a);
    let best = net.best(a);
    let took = net.until(60_000, |n| n.best(b) == best).expect("synced");
    assert!(took < 20_000, "{took} ms");
}

#[test]
fn too_many_messages_end_the_connection() {
    let (mut net, _, b) = pair(83);
    let h = net.hostile(sender(vec![Message::Ping(1); 2_500], 100, None));
    net.connect(h, b);
    net.run(5_000);
    assert!(!net.linked(h, b));
    assert_eq!(net.nodes[b].engine().stats().discouraged, 0);
}

#[test]
fn answers_to_getshares_are_metered() {
    let (mut net, a, _) = pair(84);
    let question = Message::GetShares {
        locator: vec![net.best(a)],
        stop: net.best(a),
    };
    let (s, got) = asker(question, 300, |m| matches!(m, Message::Shares(_)));
    let h = net.hostile(s);
    net.connect(h, a);
    net.run(31_000);
    // Thirty at once, then one in two seconds.
    assert!((30..=46).contains(&got.get()), "{} answers", got.get());
    assert!(net.linked(h, a));
}

/// Asks for the whole chain again whenever it has it; `got`: every share it is sent.
fn greedy(chain_id: ShareId, nonce: u64, got: Rc<RefCell<Vec<ShareId>>>) -> Script {
    let mut left = 0;
    script(move |_, seen| {
        let mut acts = Vec::new();
        let mut ask = shake(&seen, &mut acts, nonce);
        let Seen::Got(l, m) = seen else {
            return acts;
        };
        match m {
            Message::Shares(ids) => left = ids.len(),
            Message::Share(s) => {
                got.borrow_mut().push(s.id());
                left = left.saturating_sub(1);
                ask = left == 0;
            }
            _ => {}
        }
        if ask {
            let (locator, stop) = (vec![chain_id], chain_id);
            acts.push(Act::Send(l, Message::GetShares { locator, stop }));
        }
        acts
    })
}

#[test]
fn all_answers_together_stay_within_the_upload_limit_and_every_peer_gets_its_part() {
    let mut net = Net::new(81, easy(300));
    let mut config = net.config();
    config.upload = 20_000;
    let a = net.node(config);
    net.history(a, 500);
    let chain_id = *net.nodes[a].engine().chain().chain_id();
    let got = Rc::new(RefCell::new(Vec::new()));
    let peers: Vec<usize> = (0..6)
        .map(|i| net.hostile(greedy(chain_id, 100 + i, Rc::clone(&got))))
        .collect();
    for h in &peers {
        net.connect(*h, a);
    }
    // What may be sent at once goes to those that ask first.
    net.run(5_000);
    let received = |n: &Net| -> Vec<usize> { peers.iter().map(|h| n.nodes[*h].received).collect() };
    let before = received(&net);
    net.run(55_000);
    let after = received(&net);
    let all: usize = after.iter().sum();
    // Sixteen seconds' worth at once, and sixty seconds.
    let allowed = 76 * 20_000;
    assert!(
        (allowed * 8 / 10..=allowed + 50_000).contains(&all),
        "{all} bytes for {allowed}"
    );
    let bytes: Vec<usize> = after.iter().zip(before).map(|(a, b)| a - b).collect();
    let (least, most) = (bytes.iter().min().unwrap(), bytes.iter().max().unwrap());
    assert!(most - least <= 20_000, "{bytes:?}");
    // What is new does not wait for that.
    let id = net.find(a, HARD);
    net.run(1_000);
    let new = got.borrow().iter().filter(|s| **s == id).count();
    assert_eq!(new, 6);
}

/// A share of `n` that is a main block of about `bytes`, on its best share.
fn large(net: &mut Net, n: usize, bytes: usize) -> (Share, Block) {
    let tx = |i: usize| Transaction {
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
    };
    let best = net.best(n);
    let txs = (0..bytes / 10_000).map(tx).collect();
    let (mut share, mut block) = net.make_with(n, best, EASY_HEIGHT, 9, txs);
    mine_block(&mut share);
    block.header = share.header;
    (share, block)
}

fn mined(net: &mut Net, n: usize, bytes: usize) -> ShareId {
    let (s, b) = large(net, n, bytes);
    let id = s.id();
    net.feed(n, Input::Mined(Box::new(s), Box::new(b)));
    net.until(1_000, |net| net.has(n, &id)).expect("accepted");
    id
}

/// A node on a network whose largest block is main's.
fn node(net: &mut Net) -> usize {
    let mut config = net.config();
    config.network = Network::Devnet;
    // The easiest target there.
    let easy = net.headers.get_mut(&main_id(EASY_HEIGHT)).unwrap();
    easy.child_bits = ltr_consensus::params(Network::Devnet).pow_limit_bits;
    net.node(config)
}

#[test]
fn answers_to_getfullblock_are_metered() {
    let mut net = Net::new(85, easy(50));
    let a = node(&mut net);
    let id = mined(&mut net, a, 10_000);
    let (s, got) = asker(Message::GetFullBlock(id), 300, |m| {
        matches!(m, Message::FullBlock(..))
    });
    let h = net.hostile(s);
    net.connect(h, a);
    net.run(31_000);
    assert!((30..=47).contains(&got.get()), "{} answers", got.get());
}

#[test]
fn what_a_peer_does_not_read_is_not_added_to() {
    let mut net = Net::new(86, easy(300));
    let a = node(&mut net);
    net.history(a, 600);
    let block = mined(&mut net, a, 100_000);
    let chain_id = *net.nodes[a].engine().chain().chain_id();
    for question in [
        Message::GetShares {
            locator: vec![chain_id],
            stop: chain_id,
        },
        Message::GetFullBlock(block),
    ] {
        let (s, _) = asker(question, 100, |_| false);
        let h = net.hostile(s);
        net.connect(h, a);
        net.until(5_000, |n| n.linked(h, a)).unwrap();
        net.run(1_000);
        net.nodes[h].deaf = true;
        net.run(20_000);
        let unread = net.nodes[h].unread;
        assert!(
            (100_000..=(256 << 10) + 101_000).contains(&unread),
            "{unread} bytes"
        );
        net.nodes[h].discarded = true;
        net.cut(h);
        net.run(1_000);
    }
}

#[test]
fn a_peer_that_reads_nothing_is_cut_and_so_is_the_slowest_when_all_queues_are_full() {
    let mut net = Net::new(87, easy(50));
    let a = node(&mut net);
    net.history(a, 5);
    let deaf = |net: &mut Net, n: u64| -> Vec<usize> {
        let peers: Vec<usize> = (0..n)
            .map(|i| net.hostile(sender(vec![], 200 + i, None)))
            .collect();
        for h in &peers {
            net.connect(*h, a);
        }
        net.run(3_000);
        for h in &peers {
            assert!(net.linked(*h, a));
            net.nodes[*h].deaf = true;
        }
        peers
    };
    // One: four megabytes and a message.
    let one = deaf(&mut net, 1)[0];
    let mut most = 0;
    for _ in 0..10 {
        mined(&mut net, a, 700_000);
        net.run(1_000);
        most = most.max(net.nodes[a].engine().queued());
        if !net.linked(one, a) {
            break;
        }
    }
    assert!(!net.linked(one, a));
    assert!(
        ((4 << 20) - 750_000..=(4 << 20) + 950_000).contains(&most),
        "{most} bytes"
    );
    assert_eq!(net.nodes[a].engine().queued(), 0);
    // Forty: none of them has that much when all of them together have a hundred.
    let many = deaf(&mut net, 40);
    for _ in 0..4 {
        mined(&mut net, a, 700_000);
        net.run(1_000);
        let queued = net.nodes[a].engine().queued();
        assert!(queued <= 96 << 20, "{queued} bytes");
    }
    let left = many.iter().filter(|h| net.linked(**h, a)).count();
    assert!((30..40).contains(&left), "{left} left");
    assert_eq!(net.nodes[a].engine().stats().discouraged, 0);
}

#[test]
fn a_parked_share_keeps_no_block() {
    let (mut net, a, b) = pair(88);
    net.nodes[a].discarded = true;
    net.cut(a);
    let id = net.find(a, HARD);
    let parent = net.nodes[a].engine().chain().share(&id).unwrap().clone();
    let (child, block) = large(&mut net, a, 50_000);
    let whole = with_block(&child, &block);
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let h = net.hostile(script(move |_, seen| {
        let mut acts = Vec::new();
        let ready = shake(&seen, &mut acts, 7);
        if let Seen::Got(l, m) = seen {
            let answer = match m {
                _ if ready => vec![whole.clone()],
                Message::GetShares { .. } => vec![Message::Shares(vec![id]), share(&parent)],
                Message::GetFullBlock(_) => {
                    count.set(count.get() + 1);
                    vec![whole.clone()]
                }
                _ => vec![],
            };
            acts.extend(answer.into_iter().map(|m| Act::Send(l, m)));
        }
        acts
    }));
    net.connect(h, b);
    net.run(3_000);
    assert!(net.has(b, &child.id()));
    assert_eq!(asked.get(), 1, "the block was fetched when it was needed");
}

#[test]
fn a_miners_own_share_keeps_its_block_while_it_waits() {
    let mut net = Net::new(94, easy(50));
    let a = node(&mut net);
    net.history(a, 5);
    // It is on a main block the node has yet to look up, and the main chain does not keep the block.
    net.nodes[a].verdict = Submitted::Refused("spends what is not there".into());
    let id = mined(&mut net, a, 20_000);
    assert_eq!(net.best(a), id);
}

#[test]
fn blocks_for_peers_are_read_one_at_a_time() {
    let mut net = Net::new(89, easy(50));
    let a = node(&mut net);
    net.history(a, 5);
    // The first four are not among the eight the node keeps.
    let ids: Vec<ShareId> = (0..12).map(|_| mined(&mut net, a, 10_000)).collect();
    net.run(1_000);
    net.nodes[a].most_reading = 0;
    let peers: Vec<_> = (0..4)
        .map(|i| {
            let (s, got) = asker(Message::GetFullBlock(ids[i]), 3, |m| {
                matches!(m, Message::FullBlock(..))
            });
            let h = net.hostile(s);
            net.connect(h, a);
            got
        })
        .collect();
    net.run(5_000);
    for got in peers {
        assert!((1..=3).contains(&got.get()), "{} answers", got.get());
    }
    assert_eq!(net.nodes[a].most_reading, 1);
}
