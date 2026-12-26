//! What a node of the share network tells its miner beside the shares: signs that something costs it work.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[path = "support/cluster.rs"]
mod cluster;
mod support;

use cluster::HARD;
use cluster::Net;
use ltr_p2pool::net::engine::{ClockOff, OwnShares};
use support::easy;

/// A node whose clock is `own` seconds behind the true time, connected to nodes whose clocks are so far `behind` it.
fn with_clocks(own: u64, behind: &[u64]) -> (Net, usize) {
    let mut net = Net::new(41, easy(50));
    let config = net.config();
    let n = net.node(config.clone());
    net.nodes[n].slow = own;
    for b in behind {
        let peer = net.node(config.clone());
        net.nodes[peer].slow = *b;
        net.introduce(n, peer);
    }
    let all = behind.len();
    let met = net.until(30_000, |net| net.nodes[n].engine().connections().0 == all);
    assert!(met.is_some());
    (net, n)
}

/// How far the clock is off as the node says, and by how many of how many peers: positive if it is ahead.
fn said(net: &Net, n: usize) -> Option<(i64, usize, usize)> {
    let off: ClockOff = net.nodes[n].engine().clock_off()?;
    let seconds = i64::try_from(off.seconds).unwrap();
    let signed = if off.ahead { seconds } else { -seconds };
    Some((signed, off.said_by, off.of))
}

#[test]
fn a_clock_that_is_off_is_told_by_the_peers_the_node_chose_and_stops_nothing() {
    for (own, others, want) in [
        (0, vec![0, 0, 0], None),
        (0, vec![25, 25, 25], None),
        (0, vec![90, 90, 90], Some((90_i64, 3, 3))),
        (90, vec![0, 0, 0], Some((-90, 3, 3))),
        // One peer is wrong itself.
        (0, vec![0, 5_000, 0], None),
        (90, vec![0, 5_000, 0], Some((-90, 2, 3))),
        // Few peers say it too.
        (90, vec![0], Some((-90, 1, 1))),
    ] {
        let (mut net, n) = with_clocks(own, &others);
        // It stays what it is while time passes.
        for wait in [0, 600_000] {
            net.run(wait);
            match (said(&net, n), want) {
                (Some((s, by, of)), Some((seconds, said_by, all))) => {
                    assert!((s - seconds).abs() <= 2, "{own} {others:?}: {s}");
                    assert_eq!((by, of), (said_by, all), "{own} {others:?}");
                }
                (got, want) => assert_eq!(got, want, "{own} {others:?}"),
            }
        }
        assert!(net.nodes[n].engine().mine_on().is_some());
    }
}

#[test]
fn whoever_connected_to_a_node_says_nothing_about_its_clock() {
    let mut net = Net::new(42, easy(50));
    let config = net.config();
    let n = net.node(config.clone());
    let peer = net.node(config);
    net.nodes[peer].slow = 90;
    net.introduce(peer, n);
    let met = |net: &Net| net.nodes[n].engine().connections() == (0, 1);
    assert!(net.until(30_000, met).is_some());
    assert_eq!(said(&net, n), None);
    assert!(said(&net, peer).is_some());
}

#[test]
fn a_clock_that_was_set_and_a_computer_that_slept_are_not_called_off() {
    // Behind, and set right.
    let (mut net, n) = with_clocks(90, &[0, 0]);
    assert!(said(&net, n).is_some());
    net.nodes[n].slow = 0;
    net.run(1_000);
    assert_eq!(said(&net, n), None);
    // Ahead, and set right; then set back too far, which the same peers' clocks show.
    let (mut net, n) = with_clocks(0, &[90, 90]);
    net.nodes[n].slow = 90;
    net.run(1_000);
    assert_eq!(said(&net, n), None);
    net.nodes[n].slow = 200;
    net.run(1_000);
    assert!(said(&net, n).is_some_and(|(s, ..)| (-112..=-108).contains(&s)));
    // Asleep for some minutes, during which the steady clock stood still.
    let (mut net, n) = with_clocks(500, &[500, 500]);
    net.nodes[n].slow = 0;
    net.run(1_000);
    assert_eq!(said(&net, n), None);
}

#[test]
fn a_miner_is_told_which_of_its_shares_of_the_last_hour_count() {
    let mut net = Net::new(43, easy(50));
    let config = net.config();
    let [a, b] = [(); 2].map(|()| net.node(config.clone()));
    let own = |net: &Net, n: usize| -> (u32, u32, u32) {
        let OwnShares {
            shares,
            uncles,
            not_counted,
        } = net.nodes[n].engine().own_shares();
        (shares, uncles, not_counted)
    };
    let find = |net: &mut Net, n: usize, times: usize| {
        for _ in 0..times {
            net.find(n, HARD);
            net.run(5_000);
        }
    };
    assert_eq!(own(&net, a), (0, 0, 0));
    net.introduce(a, b);
    net.run(5_000);
    find(&mut net, a, 3);
    find(&mut net, b, 1);
    assert_eq!((own(&net, a), own(&net, b)), ((3, 0, 0), (1, 0, 0)));
    // Two miners find a share at the same time, and one builds on its own: the other's is not lost yet, and then named.
    let link_gone = |net: &mut Net| {
        net.nodes[b].discarded = true;
        net.cut(b);
        net.run(1_000);
    };
    let link_back = |net: &mut Net| {
        net.nodes[b].discarded = false;
        net.introduce(a, b);
        assert!(net.until(90_000, |n| n.linked(a, b)).is_some());
        net.run(10_000);
        assert_eq!(net.best(a), net.best(b));
    };
    link_gone(&mut net);
    find(&mut net, a, 1);
    find(&mut net, b, 2);
    assert_eq!(own(&net, a), (4, 0, 0), "it knows of nothing better");
    link_back(&mut net);
    assert_eq!(own(&net, a), (3, 0, 0), "nobody can say yet");
    find(&mut net, b, 1);
    assert_eq!(own(&net, a), (3, 1, 0));
    // Alone for longer, only the first can be named, and that no more when the others are too far ahead.
    link_gone(&mut net);
    find(&mut net, a, 4);
    find(&mut net, b, 6);
    link_back(&mut net);
    find(&mut net, b, 1);
    assert_eq!(own(&net, a), (3, 1, 4));
    assert_eq!(own(&net, b), (11, 0, 0));
    // After an hour it is over.
    net.ticks_slowly(true);
    net.run(3_600_000);
    assert_eq!(own(&net, a), (0, 0, 0));
}
