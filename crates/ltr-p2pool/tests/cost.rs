//! What step 6 of §7.1 costs, in time and memory, when every share of the window pays a different lock (§18.12). The
//! measurement is `#[ignore]`d: it prints figures of the machine it runs on and asserts none of them.
//!
//!     cargo test --release -p ltr-p2pool --test cost -- --ignored --nocapture

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use std::time::{Duration, Instant};

use support::{H, T0, easy, lock};

/// The process's resident memory in KiB (0 where `/proc` does not tell it).
fn resident_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(0)
}

#[test]
fn the_seed_order_is_computed_once_per_parent_however_many_shares_it_gets() {
    let mut h = H::new(easy(8));
    let mut r = H::new(easy(8));
    let mut parent = h.genesis();
    for i in 0..20u16 {
        let t = h.template(parent, 10, lock(i), T0 + 10 * (u64::from(i) + 1));
        let main_line = h.make(&t);
        for j in 0..5u16 {
            let mut other = h.template(parent, 10, lock(100 + j), T0 + 10 * (u64::from(i) + 1));
            other.extranonce = vec![u8::try_from(j).unwrap(); 8];
            let sibling = h.make(&other);
            r.add(sibling).expect("accepted");
            // The genesis' children have no draw; every other parent has one.
            assert_eq!(
                r.chain.draws_computed(),
                u64::from(i),
                "share {i}, sibling {j}"
            );
        }
        r.add(main_line.clone()).expect("accepted");
        parent = h.add(main_line).expect("accepted").id;
    }
    assert_eq!(r.chain.draws_computed(), 19);
}

#[test]
#[ignore = "a measurement, not a check"]
fn the_cost_of_step_6_with_4320_different_locks() {
    const WINDOW: u16 = 4_320;
    const MORE: u16 = 600;
    let mut h = H::new(easy(u32::from(WINDOW)));
    let mut parent = h.genesis();
    let mut made = Vec::new();
    let mut at_window = 0;
    for i in 0..WINDOW + MORE {
        let height = u64::from(i) + 1;
        let mut t = h.template(parent, 10, lock(i), T0 + 10 * height);
        t.extranonce = vec![0; 8];
        let s = h.make(&t);
        // A second share on the same parent, as a late uncle or a forged share would be.
        t.payout = lock(i.wrapping_add(10_000));
        let sibling = h.make(&t);
        parent = h.add(s.clone()).expect("accepted").id;
        h.add(sibling.clone()).expect("accepted");
        made.push((s, sibling));
        if i + 1 == WINDOW {
            at_window = resident_kib();
        }
    }
    println!(
        "memory, 4,320 different locks: resident {} MiB when the window filled, {} MiB after {MORE} more",
        at_window / 1024,
        resident_kib() / 1024
    );

    // The time of a node that only receives: building a share above already worked out its parent's window and split,
    // so the same store would show `accept` too cheap.
    let mut r = H::new(easy(u32::from(WINDOW)));
    let (mut first, mut second) = (Duration::ZERO, Duration::ZERO);
    for (i, (s, sibling)) in made.iter().enumerate() {
        let start = Instant::now();
        r.add(s.clone()).expect("accepted");
        let between = Instant::now();
        r.add(sibling.clone()).expect("accepted");
        if i >= usize::from(WINDOW) {
            first += between - start;
            second += between.elapsed();
        }
    }
    let ms = |d: Duration| d.as_secs_f64() * 1e3 / f64::from(MORE);
    println!(
        "time in `accept`: {:.3} ms for the first share on a parent, {:.3} ms for the second",
        ms(first),
        ms(second)
    );

    // A parent far from anything kept: the window is added up again from its shares.
    let mut far = Duration::ZERO;
    for (s, _) in made.iter().skip(usize::from(WINDOW)).step_by(60) {
        let start = Instant::now();
        r.chain.window(&s.id()).expect("stored");
        far += start.elapsed();
    }
    println!(
        "time for the window of an old parent: {:.3} ms",
        far.as_secs_f64() * 1e3 / 10.0
    );
}
