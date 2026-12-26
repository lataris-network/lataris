//! What a miner in the pool says about itself while it runs: a file for programs, written anew every few seconds, and a
//! line for the terminal. Both show what the share chain holds and what may be *expected* from it; neither is a promise.
//! docs/P2POOL.md describes the file.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io};

use ltr_p2pool::Figures;
use ltr_p2pool::net::engine::{ClockOff, OwnShares, Stats};
use ltr_primitives::{Amount, Network};
use serde_json::{Value, json};

use super::P2poolSummary;
use crate::miner::si;

/// The file, in the directory of the share chain.
pub const FILE: &str = "status.json";
/// The next one, until it is whole.
const NEW_FILE: &str = "status.json.new";
/// How often it is written.
pub(super) const EVERY: Duration = Duration::from_secs(5);
/// The version of its layout: it goes up when something in it changes its meaning or goes.
const VERSION: u32 = 1;

/// What is known at one moment.
#[derive(Clone, Debug)]
pub(super) struct Status {
    pub(super) network: Network,
    /// When this was, Unix seconds.
    pub(super) time: u64,
    /// False once the run is over.
    pub(super) running: bool,
    /// Why there is no work, if there is none.
    pub(super) idle: Option<String>,
    /// Whether it hashes in fast mode, and whether it decided that itself; `None` before the first key.
    pub(super) fast: Option<(bool, bool)>,
    /// This miner's hashes a second since the status before.
    pub(super) hashrate: u64,
    /// What this run found.
    pub(super) found: P2poolSummary,
    /// Peers this node connected to, and those that connected to it.
    pub(super) peers: (usize, usize),
    /// For how many seconds it has had none, once that is long.
    pub(super) alone: Option<u64>,
    /// How the clock differs from its peers', if it does.
    pub(super) clock: Option<ClockOff>,
    /// What has become of its shares of the last hour.
    pub(super) last_hour: OwnShares,
    /// The pool, and this miner's part of it.
    pub(super) pool: Figures,
    /// What the share-chain node counted since the start.
    pub(super) node: Stats,
    /// What the block is worth that is being mined, in units; 0 while there was none yet.
    pub(super) value: u64,
    /// Why the share chain cannot be written to the disk, if it cannot.
    pub(super) disk_error: Option<String>,
}

impl Status {
    /// The start of a run.
    pub(super) fn new(network: Network) -> Self {
        Self {
            network,
            time: 0,
            running: true,
            idle: Some("starting".to_owned()),
            fast: None,
            hashrate: 0,
            found: P2poolSummary::default(),
            peers: (0, 0),
            alone: None,
            clock: None,
            last_hour: OwnShares::default(),
            pool: Figures::default(),
            node: Stats::default(),
            value: 0,
            disk_error: None,
        }
    }

    /// What this miner's part of the pool's next block is on average, in units.
    fn expected(&self) -> Option<u64> {
        (self.value > 0).then(|| self.pool.expected_pay(self.value))
    }

    /// The file's contents.
    pub(super) fn json(&self) -> Value {
        let (pool, node, found) = (&self.pool, &self.node, &self.found);
        json!({
            "version": VERSION,
            "program": concat!("ltr-miner ", env!("CARGO_PKG_VERSION")),
            "network": self.network.name(),
            "time": self.time,
            "running": self.running,
            "mining": self.running && self.idle.is_none(),
            "not_mining_because": self.idle,
            "mode": self.fast.map(|(fast, _)| if fast { "fast" } else { "light" }),
            "hashrate": self.hashrate,
            "found": {
                "shares": found.shares,
                "shares_taken": found.taken,
                "blocks": found.blocks,
                "blocks_accepted": found.accepted,
                "blocks_refused": found.refused,
            },
            "pool": {
                "hashrate": pool.rate,
                "height": pool.height,
                "last_share_time": pool.time,
                "peers_outbound": self.peers.0,
                "peers_inbound": self.peers.1,
                "seconds_without_peers": self.alone,
                "expected_seconds_a_block": pool.seconds_a_block(),
                "window": { "shares": pool.shares, "uncles": pool.uncles, "blocks": pool.blocks },
            },
            "own": {
                "shares": pool.own_shares,
                "uncles": pool.own_uncles,
                "part_ppm": pool.part_ppm(),
                "expected_units_of_next_block": self.expected(),
                "found_in_last_hour": {
                    "shares": self.last_hour.shares,
                    "uncles": self.last_hour.uncles,
                    "not_counted": self.last_hour.not_counted,
                },
            },
            "node": {
                "shares_accepted": node.accepted,
                "shares_invalid": node.invalid,
                "blocks_refused": node.refused_blocks,
                "blocks_without_share": node.blocks_without_share,
            },
            "clock_off": self.clock.map(|c| json!({
                "seconds": c.seconds,
                "direction": if c.ahead { "ahead" } else { "behind" },
                "peers_saying_so": c.said_by,
                "peers_asked": c.of,
            })),
            "disk_error": self.disk_error,
        })
    }

    /// The line, with this miner's `hashrate` since the last one.
    pub(super) fn line(&self, hashrate: u64) -> String {
        let pool = &self.pool;
        let mut s = match &self.idle {
            None => format!("{}H/s", si(hashrate.into())),
            Some(_) => "not mining".to_owned(),
        };
        let peers = self.peers.0 + self.peers.1;
        // Writing to a string cannot fail.
        let _ = write!(
            s,
            ", {}, {} | pool: ",
            count(self.found.taken, "share"),
            count(self.found.accepted, "block")
        );
        let shares = u64::from(pool.shares) + u64::from(pool.uncles);
        if shares == 0 {
            let _ = write!(s, "{}, no shares yet", count(peers as u64, "peer"));
            return s;
        }
        let _ = write!(
            s,
            "{}H/s, {}, height {}",
            si(pool.rate.into()),
            count(peers as u64, "peer"),
            pool.height
        );
        if let Some(t) = pool.seconds_a_block() {
            let _ = write!(s, ", a block expected every {}", about(t));
        }
        let own = u64::from(pool.own_shares) + u64::from(pool.own_uncles);
        if own == 0 {
            let _ = write!(s, " | yours: none of the last {shares} shares yet");
            self.add_last_hour(&mut s);
            return s;
        }
        let ppm = pool.part_ppm();
        let part = if ppm < 100 {
            "under 0.01 %".to_owned()
        } else {
            format!("{}.{:02} %", ppm / 10_000, ppm % 10_000 / 100)
        };
        let _ = write!(s, " | yours: {own} of the last {shares} shares, {part}");
        if let Some(units) = self.expected() {
            let pay = Amount::from_units(units);
            let _ = write!(s, ", {pay} LTR of the next block expected");
        }
        self.add_last_hour(&mut s);
        s
    }

    /// Whether the shares that this miner finds count.
    fn add_last_hour(&self, s: &mut String) {
        let own = self.last_hour;
        if own != OwnShares::default() {
            let (shares, uncles) = (own.shares.into(), own.uncles.into());
            let _ = write!(
                s,
                " | found in the last hour: {}, {}, {} not counted",
                count(shares, "share"),
                count(uncles, "uncle"),
                own.not_counted
            );
        }
    }

    /// Write [`FILE`] in `dir`. Whoever reads it finds the old one or the new one, never a part.
    pub(super) fn write(&self, dir: &Path) -> io::Result<()> {
        let new = dir.join(NEW_FILE);
        // Not forced to the disk: after a crash it is of no use anyway.
        fs::write(&new, format!("{:#}\n", self.json()))?;
        fs::rename(&new, dir.join(FILE))
    }
}

/// `1 share`, `2 shares`.
fn count(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Seconds, as exactly as an expectation deserves.
fn about(seconds: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    match seconds {
        _ if seconds < 2 * MIN => format!("{} s", seconds.max(1)),
        _ if seconds < 2 * HOUR => format!("{} min", seconds / MIN),
        _ if seconds < 2 * DAY => format!("{} h", seconds / HOUR),
        _ if seconds <= 1_000 * DAY => format!("{} days", seconds / DAY),
        _ => "over 1000 days".to_owned(),
    }
}

/// Hashes a second since it was asked last.
#[derive(Clone, Copy, Debug)]
pub(super) struct Meter {
    at: Instant,
    hashes: u64,
}

impl Meter {
    pub(super) fn new() -> Self {
        Self {
            at: Instant::now(),
            hashes: 0,
        }
    }

    /// How long ago that was.
    pub(super) fn age(&self) -> Duration {
        self.at.elapsed()
    }

    /// The rate, `hashes` being all so far.
    pub(super) fn read(&mut self, hashes: u64) -> u64 {
        let ms = self.at.elapsed().as_millis().max(1);
        let rate = u128::from(hashes.saturating_sub(self.hashes)) * 1_000 / ms;
        (self.at, self.hashes) = (Instant::now(), hashes);
        u64::try_from(rate).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ltr_consensus::pow::{U512, u256, widen};

    use super::*;

    fn status() -> Status {
        let n = |n| -> U512 { widen(u256(n)) };
        Status {
            time: 1_900_000_000,
            idle: None,
            fast: Some((true, true)),
            hashrate: 1_800,
            found: P2poolSummary {
                shares: 13,
                taken: 12,
                blocks: 3,
                accepted: 1,
                refused: 1,
                ..P2poolSummary::default()
            },
            peers: (8, 2),
            last_hour: OwnShares {
                shares: 9,
                uncles: 2,
                not_counted: 1,
            },
            pool: Figures {
                height: 77_000,
                time: 1_899_999_990,
                shares: 4_320,
                uncles: 80,
                blocks: 4,
                own_shares: 11,
                own_uncles: 1,
                own: n(28),
                all: n(10_000),
                rate: 1_200_000,
                main_bits: 0x1D00_FFFF,
            },
            node: Stats {
                accepted: 500,
                invalid: 7,
                refused_blocks: 1,
                blocks_without_share: 2,
                ..Stats::default()
            },
            value: 5_000_010_000,
            ..Status::new(Network::Devnet)
        }
    }

    #[test]
    fn the_file_says_what_is_known_and_calls_the_rest_expected() {
        let want = json!({
            "version": 1,
            "program": concat!("ltr-miner ", env!("CARGO_PKG_VERSION")),
            "network": "devnet",
            "time": 1_900_000_000_u64,
            "running": true,
            "mining": true,
            "not_mining_because": null,
            "mode": "fast",
            "hashrate": 1_800,
            "found": {
                "shares": 13,
                "shares_taken": 12,
                "blocks": 3,
                "blocks_accepted": 1,
                "blocks_refused": 1,
            },
            "pool": {
                "hashrate": 1_200_000,
                "height": 77_000,
                "last_share_time": 1_899_999_990_u64,
                "peers_outbound": 8,
                "peers_inbound": 2,
                "seconds_without_peers": null,
                "expected_seconds_a_block": 4_295_032_833_u64 / 1_200_000,
                "window": { "shares": 4_320, "uncles": 80, "blocks": 4 },
            },
            "own": {
                "shares": 11,
                "uncles": 1,
                "part_ppm": 2_800,
                "expected_units_of_next_block": 14_000_028,
                "found_in_last_hour": { "shares": 9, "uncles": 2, "not_counted": 1 },
            },
            "node": {
                "shares_accepted": 500,
                "shares_invalid": 7,
                "blocks_refused": 1,
                "blocks_without_share": 2,
            },
            "clock_off": null,
            "disk_error": null,
        });
        assert_eq!(status().json(), want);
        // Not mining, or no more; and what is not known is not said.
        let mut s = status();
        s.idle = Some("the Lataris node has no connection to other nodes".into());
        s.disk_error = Some("No space left".into());
        s.alone = Some(130);
        s.fast = Some((false, true));
        s.clock = Some(ClockOff {
            ahead: false,
            seconds: 90,
            said_by: 2,
            of: 3,
        });
        s.value = 0;
        s.pool = Figures::default();
        let v = s.json();
        assert_eq!(v["mining"], false);
        assert_eq!(v["not_mining_because"], json!(s.idle));
        assert_eq!(v["disk_error"], "No space left");
        assert_eq!(v["mode"], "light");
        assert_eq!(v["pool"]["seconds_without_peers"], 130);
        let clock = json!({
            "seconds": 90, "direction": "behind", "peers_saying_so": 2, "peers_asked": 3,
        });
        assert_eq!(v["clock_off"], clock);
        assert_eq!(v["pool"]["expected_seconds_a_block"], Value::Null);
        assert_eq!(v["own"]["expected_units_of_next_block"], Value::Null);
        s.running = false;
        s.idle = None;
        assert_eq!(
            (&s.json()["running"], &s.json()["mining"]),
            (&json!(false), &json!(false))
        );
    }

    #[test]
    fn the_line_fits_a_terminal_and_promises_nothing() {
        assert_eq!(
            status().line(1_750),
            "1.75 kH/s, 12 shares, 1 block | pool: 1.20 MH/s, 10 peers, height 77000, a block expected every 59 min | \
             yours: 12 of the last 4400 shares, 0.28 %, 0.14000028 LTR of the next block expected | \
             found in the last hour: 9 shares, 2 uncles, 1 not counted"
        );
        let mut s = status();
        s.idle = Some("starting".into());
        s.value = 0;
        s.pool = Figures::default();
        s.peers = (1, 0);
        s.last_hour = OwnShares::default();
        s.found = P2poolSummary::default();
        assert_eq!(
            s.line(0),
            "not mining, 0 shares, 0 blocks | pool: 1 peer, no shares yet"
        );
        // A part that is there is not called none.
        let mut s = status();
        s.pool.own = widen(u256(1));
        s.pool.all = widen(u256(1_000_000));
        assert!(s.line(1).contains(" under 0.01 %,"), "{}", s.line(1));
        s.pool.own = U512::ZERO;
        (s.pool.own_shares, s.pool.own_uncles) = (0, 0);
        let none = "yours: none of the last 4400 shares yet | found in the last hour: 9 shares";
        assert!(s.line(1).contains(none), "{}", s.line(1));
        s.last_hour = OwnShares::default();
        assert!(s.line(1).ends_with("shares yet"), "{}", s.line(1));
    }

    #[test]
    fn a_time_is_rounded_to_what_can_be_said() {
        for (seconds, said) in [
            (0, "1 s"),
            (59, "59 s"),
            (119, "119 s"),
            (120, "2 min"),
            (7_199, "119 min"),
            (7_200, "2 h"),
            (172_799, "47 h"),
            (172_800, "2 days"),
            (u64::MAX, "over 1000 days"),
        ] {
            assert_eq!(about(seconds), said);
        }
    }

    #[test]
    fn the_file_is_replaced_whole() {
        let dir = tempfile::tempdir().unwrap();
        let read = || {
            let bytes = fs::read(dir.path().join(FILE)).unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        let mut s = status();
        s.write(dir.path()).unwrap();
        assert_eq!(read(), s.json());
        s.hashrate = 9;
        s.write(dir.path()).unwrap();
        assert_eq!(read()["hashrate"], 9);
        // Nothing is left beside it.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
