//! The store's two windows and its file (§5.5, §10): what is dropped changes no result, and a crash, a damaged byte or
//! a full disk at any point leaves a file that opens to a chain that was once there, with the weights it had.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ltr_consensus::testkit::Sha256dPow;
use ltr_p2pool::disk::{AS_IT_WAS, Ahead, Disk, RealDisk, ShareFile};
use ltr_p2pool::main_chain::{MainTip, Newest};
use ltr_p2pool::{ChainParams, Rejection, Share, ShareChain, ShareId};
use ltr_primitives::BlockHash;
use support::{H, NOW, T0, easy, lock};

fn genesis() -> BlockHash {
    ltr_consensus::params(ltr_primitives::Network::Devnet).genesis_hash
}

fn open(path: &Path, params: &ChainParams) -> (ShareFile, ShareChain) {
    ShareFile::open(path, params.clone(), &genesis(), NOW).expect("opens")
}

/// `n` more shares on the best one, every fifth with a sibling that the next one names; in the order received.
fn grow(h: &mut H, n: u16, first: u16) -> Vec<Share> {
    let mut out = Vec::new();
    for i in 0..n {
        let parent = h.chain.best();
        let uncles = h.chain.eligible_uncles(&parent);
        let id = h.child(parent, lock(first + i % 7), uncles);
        out.push(h.chain.share(&id).unwrap().clone());
        if i % 5 == 4 {
            let id = h.child(parent, lock(100 + i), Vec::new());
            out.push(h.chain.share(&id).unwrap().clone());
        }
    }
    out
}

fn feed(chain: &mut ShareChain, h: &H, shares: &[Share]) {
    for s in shares {
        match chain.accept(s.clone(), &h.main, &h.pow, NOW) {
            Ok(_) | Err(Rejection::Duplicate) => {}
            Err(e) => panic!("{e:?}"),
        }
    }
}

/// What the next share on the best one would pay: it depends on every credit in the window.
fn next_payouts(c: &mut ShareChain) -> Vec<(ltr_p2pool::PayoutLock, u64)> {
    let best = c.best();
    let w = c.weight(&best).unwrap();
    c.payouts(&best, lock(1), w, 5_000_000_000).unwrap()
}

/// Every share in `c` is one of `real`'s, with the same work, and the best of `c` is the best of those.
fn is_a_beginning_of(c: &ShareChain, real: &ShareChain, order: &[ShareId]) -> usize {
    let n = order.iter().take_while(|id| c.contains(id)).count();
    assert_eq!(n, c.len(), "a beginning, without a gap");
    let mut best = *c.chain_id();
    for id in &order[..n] {
        assert_eq!(c.cumulative_work(id), real.cumulative_work(id));
        assert_eq!(c.weight(id), real.weight(id));
        if c.cumulative_work(id) > c.cumulative_work(&best) {
            best = *id;
        }
    }
    assert_eq!(c.best(), best);
    n
}

#[test]
fn a_store_of_three_windows_gives_the_results_of_a_whole_one() {
    let params = easy(20);
    let mut h = H::new(params.clone());
    let mut small = ShareChain::new(params, &genesis());
    let mut dropped = 0;
    for round in 0..8 {
        let shares = grow(&mut h, 15, round * 3);
        for s in &shares {
            feed(&mut small, &h, std::slice::from_ref(s));
            dropped += small.prune();
        }
        assert_eq!(small.best(), h.chain.best());
        assert_eq!(next_payouts(&mut small), next_payouts(&mut h.chain));
        let best = small.best();
        assert_eq!(small.k_eff_after(&best), h.chain.k_eff_after(&best));
        assert_eq!(
            small.share_bits_after(&best, support::MAIN_BITS),
            h.chain.share_bits_after(&best, support::MAIN_BITS)
        );
        assert_eq!(small.locator().first(), h.chain.locator().first());
    }
    assert!(dropped > 50, "{dropped} dropped");
    assert_eq!(small.base(), 120 - 65 + 1);
    // A share on the oldest parent that can still be checked is checked; one further back is too old, not invalid.
    let best = small.best();
    for (back, fits) in [(44, true), (45, false)] {
        let parent = h.chain.ancestor(&best, 120 - back).unwrap();
        let t = h.template(parent, 10, lock(50), T0 + 10_000);
        let s = h.make(&t);
        let got = small.accept(s, &h.main, &h.pow, NOW);
        assert_eq!(got.is_ok(), fits, "{back} back: {got:?}");
        assert!(fits || got == Err(Rejection::TooOld));
    }
}

#[test]
fn an_answer_to_a_node_that_has_nothing_begins_with_the_lowest_share_kept() {
    let params = easy(20);
    let mut h = H::new(params.clone());
    let mut small = ShareChain::new(params, &genesis());
    let shares = grow(&mut h, 120, 3);
    feed(&mut small, &h, &shares);
    while small.prune() > 0 {}
    let (top, from) = (small.best(), [*small.chain_id()]);
    let lowest = small.base();
    assert!(lowest > 1);
    // However little goes into one answer.
    for most in [10, 500] {
        let ids = small.answer(&from, &top, most);
        assert!(!ids.is_empty() && ids.len() <= most, "{} shares", ids.len());
        assert_eq!(small.height(&ids[0]), Some(lowest));
    }
}

#[test]
fn a_chain_comes_back_from_its_file_with_every_result_and_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(20);
    let mut h = H::new(params.clone());
    let (mut file, mut chain) = open(&path, &params);
    let mut anew = 0;
    let mut size = 0;
    for round in 0..40 {
        let shares = grow(&mut h, 15, round);
        feed(&mut chain, &h, &shares);
        if round > 2 {
            chain.prune();
        }
        file.save(&mut chain).unwrap();
        let now = std::fs::metadata(&path).unwrap().len();
        anew += usize::from(now < size);
        size = now;
        // Closed and opened: the same chain.
        (file, chain) = open(&path, &params);
        assert_eq!(chain.best(), h.chain.best(), "round {round}");
        assert_eq!(next_payouts(&mut chain), next_payouts(&mut h.chain));
    }
    assert!(
        anew >= 1,
        "the file was written anew without what was dropped"
    );
    // The file keeps a dropped share until it is written anew; the store drops it again.
    chain.prune();
    assert!(chain.len() <= 65 + 15, "{} kept", chain.len());
    // Another share chain's file is refused and left as it is.
    let mut other = params;
    other.pot_floor += 1;
    let before = std::fs::read(&path).unwrap();
    let refused = ShareFile::open(&path, other, &genesis(), NOW);
    assert_eq!(refused.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn shares_ahead_of_the_clock_wait_in_their_file_until_the_clock_is_right() {
    // Stored while the clock was ahead, or read before the clock was set after a start.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(50);
    let mut h = H::new(params.clone());
    let (mut file, _) = open(&path, &params);
    grow(&mut h, 20, 1);
    file.save(&mut h.chain).unwrap();
    let before = std::fs::read(&path).unwrap();
    let last = h.chain.share(&h.chain.best()).unwrap().header.time;
    let at = |now| ShareFile::open(&path, params.clone(), &genesis(), now);
    for (now, by) in [(last - 61, 1), (0, last - 60)] {
        let refused = at(now).err().unwrap();
        let ahead = refused.get_ref().and_then(|e| e.downcast_ref::<Ahead>());
        assert_eq!(ahead, Some(&Ahead(by)));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    let (_, chain) = at(last - 60).unwrap();
    assert_eq!(chain.best(), h.chain.best());
}

fn ahead_by<T>(r: io::Result<T>) -> Option<u64> {
    r.err().as_ref().and_then(Ahead::of).map(|a| a.0)
}

/// A main chain whose newest block has this time.
fn tip(time: u64) -> MainTip {
    MainTip {
        hash: BlockHash::ZERO,
        height: 10,
        time,
    }
}

#[test]
fn shares_from_while_the_clock_was_ahead_are_left_out_once_the_main_chain_shows_that_it_is_right() {
    const DAY: u64 = 86_400;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(50);
    let mut h = H::new(params.clone());
    let (mut file, _) = open(&path, &params);
    let mut good = grow(&mut h, 20, 1);
    // The node's own find while its clock was a day ahead, and another on top of it. The pool takes neither.
    let base = h.chain.best();
    let t = h.template(base, 10, lock(60), T0 + 210 + DAY);
    let own = h.make(&t);
    let own_id = h.add(own).unwrap().id;
    let on_top = h.child(own_id, lock(60), Vec::new());
    // The pool goes on without it, but for one share that names it as an uncle, and one more on that.
    let next = h.child(base, lock(1), Vec::new());
    let names_it = h.child(next, lock(60), vec![own_id]);
    let on_that = h.child(names_it, lock(60), Vec::new());
    let mut last = h.child(next, lock(2), Vec::new());
    good.extend([next, last].map(|id| h.chain.share(&id).unwrap().clone()));
    for i in 0..5 {
        last = h.child(last, lock(3 + i), Vec::new());
        good.push(h.chain.share(&last).unwrap().clone());
    }
    assert_eq!(h.chain.best(), last);
    file.save(&mut h.chain).unwrap();
    let before = std::fs::read(&path).unwrap();
    let as_it_was = path.with_extension(AS_IT_WAS);

    // Twelve hours later the clock is right, and the share is still ahead of it.
    let now = T0 + 300 + DAY / 2;
    let at = |n: Newest<'_>| ShareFile::open_at(&path, params.clone(), &genesis(), now, n);
    let by = DAY / 2 - 150;
    assert_eq!(ahead_by(at(Newest::Unknown)), Some(by));
    // A clock that is behind sees the newest block in the future, and one that is ahead sees an old one.
    for time in [now + 61, now + DAY / 2, now - 3_601, 0, u64::MAX] {
        assert_eq!(ahead_by(at(Newest::Is(&tip(time)))), Some(by), "{time}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!as_it_was.exists());
    }
    // One of the last hour shows that it is right; and if the main chain stands still, nothing ever will.
    let right = [now + 60, now, now - 3_600].map(tip);
    let right = right.iter().map(Newest::Is);
    for newest in right.chain([Newest::StandsStill]) {
        std::fs::write(&path, &before).unwrap();
        let (file, mut chain) = at(newest).unwrap();
        assert_eq!(file.left_out(), 4);
        for id in [own_id, on_top, names_it, on_that] {
            assert!(!chain.contains(&id));
        }
        // The rest is what a node has that never saw them.
        let mut other = ShareChain::new(params.clone(), &genesis());
        feed(&mut other, &h, &good);
        assert_eq!((chain.best(), chain.len()), (last, other.len()));
        assert_eq!(chain.cumulative_work(&last), other.cumulative_work(&last));
        assert_eq!(next_payouts(&mut chain), next_payouts(&mut other));
        // The file holds that now, and opens without being asked twice.
        let (file, again) = at(Newest::Unknown).unwrap();
        assert_eq!((file.left_out(), again.best()), (0, last));
        assert_eq!(again.len(), chain.len());
        // What was left out is not lost: the file as it was stays, in the place of the one from the last time.
        assert_eq!(std::fs::read(&as_it_was).unwrap(), before);
        assert_ne!(std::fs::read(&path).unwrap(), before);
        std::fs::write(&as_it_was, "from an earlier time").unwrap();
    }
    // Where it cannot be kept, nothing is left out either.
    std::fs::write(&path, &before).unwrap();
    let full = Box::new(Small {
        room: Arc::new(Mutex::new(0)),
    });
    let newest = Newest::StandsStill;
    let refused = ShareFile::open_on(full, &path, params.clone(), &genesis(), now, newest);
    assert_eq!(
        refused.err().map(|e| e.kind()),
        Some(io::ErrorKind::StorageFull)
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    // Where a file has one name only, the copy is whole or not there, and without it the file stays as it was.
    std::fs::remove_file(&as_it_was).unwrap();
    for (room, whole) in [(0, false), (before.len() / 2, false), (usize::MAX, true)] {
        let disk = Box::new(OneName(Small {
            room: Arc::new(Mutex::new(room)),
        }));
        let opened = ShareFile::open_on(disk, &path, params.clone(), &genesis(), now, newest);
        assert_eq!(opened.is_ok(), whole, "room for {room} bytes");
        assert_eq!(std::fs::read(&path).unwrap() == before, !whole);
        let kept = std::fs::read(&as_it_was).ok();
        assert_eq!(kept, whole.then(|| before.clone()), "room for {room} bytes");
    }
    std::fs::write(&path, &before).unwrap();
    // A program that ended right after keeping it has one file under both names, and keeps it again.
    std::fs::remove_file(&as_it_was).unwrap();
    for _ in 0..2 {
        RealDisk.keep(&path, &as_it_was).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read(&as_it_was).unwrap(), before);
    }
}

#[test]
fn a_chain_that_began_while_the_clock_was_ahead_begins_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(10);
    let mut h = H::new(params.clone());
    let (mut file, _) = open(&path, &params);
    // One share a day ahead, and so many with the right time after it that it is no longer kept: what they carry of the
    // latest time is still its.
    let mut best = *h.chain.chain_id();
    for i in 1..=60 {
        let time = T0 + 10 * i + if i == 5 { 86_400 } else { 0 };
        let t = h.template(best, 10, lock(1), time);
        let s = h.make(&t);
        best = h.add(s).unwrap().id;
    }
    h.chain.prune();
    file.save(&mut h.chain).unwrap();
    assert!(h.chain.base() > 5);
    let now = T0 + 600;
    let at = |n: Newest<'_>| ShareFile::open_at(&path, params.clone(), &genesis(), now, n);
    assert_eq!(ahead_by(at(Newest::Unknown)), Some(86_400 + 50 - 600 - 60));
    let (file, chain) = at(Newest::Is(&tip(now))).unwrap();
    assert_eq!((chain.len(), chain.best()), (0, *chain.chain_id()));
    assert_eq!((file.left_out(), chain.base()), (h.chain.len(), 1));
    assert_eq!(at(Newest::Unknown).unwrap().1.len(), 0);
}

#[test]
fn a_share_that_came_late_stands_back_after_a_restart_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(50);
    let (mut file, mut chain) = open(&path, &params);
    let mut h = H::new(params.clone());
    h.chain.set_main_tip(500);
    chain.set_main_tip(500);
    // Main parent 490 is in time, 489 is late.
    let add = |h: &mut H, chain: &mut ShareChain, parent, main_h, time| {
        let s = h.make(&h.template(parent, main_h, lock(1), time));
        let id = h.add(s.clone()).unwrap().id;
        chain.accept(s, &h.main, &h.pow, NOW).unwrap();
        id
    };
    let g = h.genesis();
    let first = add(&mut h, &mut chain, g, 490, T0);
    let late = add(&mut h, &mut chain, first, 489, T0 + 10);
    file.save(&mut chain).unwrap();
    assert!(chain.is_late(&late) && !chain.is_late(&first));
    assert_eq!(chain.best(), first);
    let (_, again) = open(&path, &params);
    assert!(again.contains(&late) && again.is_late(&late));
    assert_eq!(again.best(), first);
    // Built on, by another late one: it counts, and that one stands back.
    let later = add(&mut h, &mut chain, late, 489, T0 + 20);
    assert_eq!(chain.best(), late);
    file.save(&mut chain).unwrap();
    let (_, again) = open(&path, &params);
    assert!(again.contains(&later));
    assert_eq!(again.best(), late);
}

#[test]
fn a_file_cut_short_at_any_byte_opens_to_a_beginning_of_the_chain_and_catches_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(20);
    let mut h = H::new(params.clone());
    let shares = grow(&mut h, 12, 1);
    let order: Vec<ShareId> = shares.iter().map(Share::id).collect();
    let (mut file, mut chain) = open(&path, &params);
    feed(&mut chain, &h, &shares);
    file.save(&mut chain).unwrap();
    let whole = std::fs::read(&path).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    // Every byte of the head and of the end of the last record, and every 31st between.
    let cuts = (0..whole.len()).filter(|c| c % 31 == 0 || *c < 80 || *c + 200 > whole.len());
    for cut in cuts {
        std::fs::write(&path, &whole[..cut]).unwrap();
        let (mut file, mut chain) = open(&path, &params);
        seen.insert(is_a_beginning_of(&chain, &h.chain, &order));
        if cut % 97 == 0 {
            feed(&mut chain, &h, &shares);
            file.save(&mut chain).unwrap();
            assert_eq!(open(&path, &params).1.best(), h.chain.best());
        }
    }
    assert_eq!(
        seen.len(),
        shares.len(),
        "every length from none to all but one"
    );
}

#[test]
fn a_damaged_byte_never_gives_a_wrong_weight() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(20);
    let mut h = H::new(params.clone());
    let shares = grow(&mut h, 12, 1);
    let order: Vec<ShareId> = shares.iter().map(Share::id).collect();
    let (mut file, mut chain) = open(&path, &params);
    feed(&mut chain, &h, &shares);
    file.save(&mut chain).unwrap();
    let whole = std::fs::read(&path).unwrap();
    // The first 40 bytes name the file: with another name it is refused.
    for at in (40..whole.len()).step_by(13) {
        let mut bad = whole.clone();
        bad[at] ^= 1 << (at % 8);
        std::fs::write(&path, &bad).unwrap();
        let (_, chain) = open(&path, &params);
        let n = is_a_beginning_of(&chain, &h.chain, &order);
        assert!(n < order.len(), "byte {at} was noticed");
    }
}

/// A disk with room for so many more bytes; what does not fit is cut off, as a real one does.
struct Small {
    room: Arc<Mutex<usize>>,
}

impl Small {
    fn fits(&self, bytes: &[u8]) -> (usize, bool) {
        let mut room = self.room.lock().unwrap();
        let n = bytes.len().min(*room);
        *room -= n;
        (n, n == bytes.len())
    }
}

impl Disk for Small {
    fn append(&mut self, path: &Path, at: u64, bytes: &[u8]) -> io::Result<()> {
        let (n, all) = self.fits(bytes);
        RealDisk.append(path, at, &bytes[..n])?;
        all.then_some(())
            .ok_or_else(|| io::ErrorKind::StorageFull.into())
    }

    fn replace(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if self.fits(bytes).1 {
            RealDisk.replace(path, bytes)
        } else {
            Err(io::ErrorKind::StorageFull.into())
        }
    }

    fn keep(&mut self, path: &Path, kept: &Path) -> io::Result<()> {
        if self.fits(&std::fs::read(path)?).1 {
            RealDisk.keep(path, kept)
        } else {
            Err(io::ErrorKind::StorageFull.into())
        }
    }
}

/// The same on a file system that knows no second names.
struct OneName(Small);

impl Disk for OneName {
    fn append(&mut self, path: &Path, at: u64, bytes: &[u8]) -> io::Result<()> {
        self.0.append(path, at, bytes)
    }

    fn replace(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.0.replace(path, bytes)
    }

    fn link(&mut self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[test]
fn a_disk_that_fills_up_at_any_point_leaves_a_file_that_opens_and_is_whole_again_later() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(20);
    let mut h = H::new(params.clone());
    let shares = grow(&mut h, 12, 1);
    let order: Vec<ShareId> = shares.iter().map(Share::id).collect();
    let size: usize = {
        let (mut file, mut chain) = open(&path, &params);
        feed(&mut chain, &h, &shares);
        file.save(&mut chain).unwrap();
        std::fs::metadata(&path).unwrap().len().try_into().unwrap()
    };
    let mut failed = 0;
    for free in (60..size + 100).step_by(61) {
        std::fs::remove_file(&path).unwrap();
        let room = Arc::new(Mutex::new(free));
        let disk = Box::new(Small {
            room: Arc::clone(&room),
        });
        let (mut file, mut chain) = ShareFile::open_on(
            disk,
            &path,
            params.clone(),
            &genesis(),
            NOW,
            Newest::Unknown,
        )
        .unwrap();
        for s in &shares {
            feed(&mut chain, &h, std::slice::from_ref(s));
            // The node goes on whatever the disk says.
            failed += usize::from(file.save(&mut chain).is_err());
        }
        assert_eq!(chain.best(), h.chain.best());
        is_a_beginning_of(&open(&path, &params).1, &h.chain, &order);
        // Somebody made room.
        *room.lock().unwrap() = usize::MAX;
        file.save(&mut chain).unwrap();
        assert!(!file.is_behind());
        let (_, back) = open(&path, &params);
        assert_eq!(is_a_beginning_of(&back, &h.chain, &order), order.len());
    }
    assert!(failed > 100, "{failed} writes failed");
}

#[test]
fn a_chain_with_too_little_left_begins_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.dat");
    let params = easy(20);
    let mut h = H::new(params.clone());
    let (mut file, mut chain) = open(&path, &params);
    // Enough that the file is written anew, with a lowest height above 1.
    for round in 0..40 {
        let shares = grow(&mut h, 15, round);
        feed(&mut chain, &h, &shares);
        if round > 2 {
            chain.prune();
        }
        file.save(&mut chain).unwrap();
    }
    let whole = std::fs::read(&path).unwrap();
    for part in 1..=20 {
        std::fs::write(&path, &whole[..whole.len() * part / 20]).unwrap();
        let (_, mut chain) = open(&path, &params);
        // Either nothing, or enough to go on from.
        if !chain.is_empty() {
            let parent = chain.best();
            let mut t = h.template(parent, 10, lock(1), T0 + 100_000);
            t.uncles = Vec::new();
            let (mut s, _) = chain.build(&t).expect("the next share can be made");
            support::mine(&mut s);
            chain
                .accept(s, &h.main, &Sha256dPow, NOW)
                .expect("and checked");
        }
    }
}
