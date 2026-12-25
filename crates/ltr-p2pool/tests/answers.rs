//! `getshares` (§8.2): the locator, and which shares answer it, on any branch, with uncles, in pieces of at most 500.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use ltr_crypto::{Hash256, sha256};
use ltr_p2pool::ShareId;
use ltr_p2pool::net::message::{MAX_ANSWER, MAX_SHARE_LOCATOR};
use support::{H, T0, easy, lock};

/// `n` shares in a row on `parent`; every third names the sibling of its parent as an uncle.
fn grow(h: &mut H, mut parent: ShareId, n: u16, who: u16) -> Vec<ShareId> {
    let mut out = Vec::new();
    for _ in 0..n {
        let height = h.chain.height(&parent).unwrap() + 1;
        let mut t = h.template(parent, 10, lock(who), T0 + 10 * height);
        t.uncles = h.chain.eligible_uncles(&parent);
        let s = h.make(&t);
        if height % 3 == 2 {
            t.payout = lock(who + 1_000);
            let sibling = h.make(&t);
            h.add(sibling).unwrap();
        }
        parent = h.add(s).unwrap().id;
        out.push(parent);
    }
    out
}

/// Every answer until the last, as an asker with `mine` would get them, checked for order and size.
fn sync(from: &H, to: &mut H, stop: ShareId) -> usize {
    let mut rounds = 0;
    loop {
        let ids = from.chain.answer(&to.chain.locator(), &stop, MAX_ANSWER);
        if ids.is_empty() {
            return rounds;
        }
        rounds += 1;
        assert!(ids.len() <= MAX_ANSWER);
        for id in ids {
            // Every parent and uncle comes before the share that needs it.
            match to.add(from.chain.share(&id).unwrap().clone()) {
                Ok(_) | Err(ltr_p2pool::Rejection::Duplicate) => {}
                Err(e) => unreachable!("{e:?}"),
            }
        }
    }
}

#[test]
fn a_locator_is_ten_shares_then_doubling_steps_then_the_chain_id() {
    let mut h = H::new(easy(50));
    assert_eq!(h.chain.locator(), vec![h.genesis()], "an empty chain");
    let g = h.genesis();
    grow(&mut h, g, 700, 1);
    let l = h.chain.locator();
    let heights: Vec<u64> = l.iter().map(|id| h.chain.height(id).unwrap()).collect();
    assert_eq!(
        heights,
        [
            700, 699, 698, 697, 696, 695, 694, 693, 692, 691, 689, 685, 677, 661, 629, 565, 437,
            181, 0
        ]
    );
    assert!(l.len() <= MAX_SHARE_LOCATOR);
}

#[test]
fn an_answer_gives_uncles_first_and_goes_on_where_the_last_one_ended() {
    let mut a = H::new(easy(400));
    let g = a.genesis();
    grow(&mut a, g, 900, 1);
    let mut b = H::new(easy(400));
    let best = a.chain.best();
    let rounds = sync(&a, &mut b, g);
    assert!(rounds >= 3, "1,200 shares with uncles: {rounds}");
    assert_eq!(b.chain.best(), best);
    assert_eq!(
        b.chain.cumulative_work(&best),
        a.chain.cumulative_work(&best)
    );
    // Nothing to add for one who has it all, and an id nobody has stands for the best share.
    assert_eq!(
        a.chain.answer(&b.chain.locator(), &g, MAX_ANSWER),
        Vec::new()
    );
    assert_eq!(
        a.chain.answer(&[g], &sha256(b"unknown"), 7),
        a.chain.answer(&[g], &Hash256::ZERO, 7)
    );
}

#[test]
fn an_answer_ends_at_the_share_asked_for_on_whatever_branch_it_is() {
    let mut a = H::new(easy(50));
    let g = a.genesis();
    let main = grow(&mut a, g, 40, 1);
    let mut b = H::new(easy(50));
    sync(&a, &mut b, g);
    // A branch from height 20 the asker does not have, shorter than the best chain.
    let side = grow(&mut a, main[19], 12, 7);
    assert_eq!(a.chain.best(), main[39]);
    let ids = a.chain.answer(&b.chain.locator(), &side[8], MAX_ANSWER);
    assert_eq!(ids.last(), Some(&side[8]));
    assert!(ids.contains(&side[0]) && !ids.contains(&side[9]) && !ids.contains(&main[25]));
    for id in ids {
        b.add(a.chain.share(&id).unwrap().clone()).ok();
    }
    assert!(b.chain.contains(&side[8]));
}

#[test]
fn an_answer_is_never_longer_than_asked_and_never_leaves_an_uncle_behind() {
    let mut a = H::new(easy(50));
    let g = a.genesis();
    grow(&mut a, g, 60, 1);
    for most in 0..30 {
        let ids = a.chain.answer(&[g], &g, most);
        assert!(ids.len() <= most);
        for (i, id) in ids.iter().enumerate() {
            for u in &a.chain.share(id).unwrap().data.uncles {
                assert!(ids[..i].contains(u), "{most}: an uncle before its share");
            }
        }
    }
}
