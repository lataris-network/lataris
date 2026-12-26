//! What the miner says of its own accord: a line when something begins that costs its shares, and one when that is over,
//! however often it looks. The rules of the share chain say nothing to a miner whose shares do not count.

use std::io;
use std::time::{Duration, Instant};

use ltr_p2pool::net::engine::{ClockOff, OwnShares};

use super::status::Status;

/// So long without a peer is worth a warning: connections come and go.
pub(super) const ALONE: Duration = Duration::from_mins(2);
/// Fewer own shares in the last hour say nothing: a few are always lost to chance.
const ENOUGH: u32 = 20;

/// What it means.
const LOST: &str = "Shares that this miner finds alone are lost when it meets the pool again.";

/// A line for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Line {
    Info(String),
    Warn(String),
    Error(String),
}

impl Line {
    pub(super) fn log(&self) {
        match self {
            Self::Info(s) => tracing::info!("{s}"),
            Self::Warn(s) => tracing::warn!("{s}"),
            Self::Error(s) => tracing::error!("{s}"),
        }
    }
}

/// What was said last.
#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one for each thing that is said once"
)]
pub(super) struct Notices {
    /// The status could not be written.
    unwritten: bool,
    /// The share chain could not be written.
    disk: bool,
    /// Since when there is no peer, and whether that was said as something that lasts.
    alone: Option<(Instant, bool)>,
    /// There was one before.
    had_peers: bool,
    /// The clock is off, and whether it is ahead.
    clock: Option<bool>,
    /// Many of the miner's shares do not count.
    lost: bool,
    /// Whether it mines in fast mode.
    fast: Option<bool>,
}

impl Notices {
    /// What is new in `status` at `now`; what only time shows is added to it.
    pub(super) fn look(&mut self, status: &mut Status, now: Instant) -> Vec<Line> {
        let (outbound, inbound) = status.peers;
        let alone = self.peers(outbound + inbound, now);
        status.alone = (self.alone.filter(|(_, said)| *said))
            .map(|(since, _)| now.duration_since(since).as_secs());
        let (clock, own) = (self.clock(status.clock), self.own(status.last_hour));
        let mode = self.mode(status.fast);
        let disk = self.disk(status.disk_error.as_deref());
        [disk, mode, alone, clock, own]
            .into_iter()
            .flatten()
            .collect()
    }

    /// The share chain is on the disk, or cannot be written there.
    fn disk(&mut self, error: Option<&str>) -> Option<Line> {
        let was = std::mem::replace(&mut self.disk, error.is_some());
        match error {
            Some(e) if !was => Some(Line::Error(format!(
                "the share chain cannot be written to the disk: {e}. The miner goes on from memory, and it is tried again \
                 every minute"
            ))),
            None if was => Some(Line::Info(
                "the share chain is written to the disk again".to_owned(),
            )),
            _ => None,
        }
    }

    /// How it hashes: whether in fast mode, and whether it decided that itself.
    fn mode(&mut self, fast: Option<(bool, bool)>) -> Option<Line> {
        let (fast, itself) = fast?;
        if self.fast.replace(fast) == Some(fast) {
            return None;
        }
        Some(match (fast, itself) {
            (true, _) => Line::Info("mining in fast mode".to_owned()),
            (false, false) => Line::Info("mining in light mode, as asked for".to_owned()),
            (false, true) => Line::Warn(
                "mining in light mode, which is 8 to 15 times slower: the 3 GB of memory that fast mode wants are not free. \
                 The miner looks again when the RandomX key changes, or when it is started again"
                    .to_owned(),
            ),
        })
    }

    /// What has become of the shares of the last hour. It begins above a quarter that is lost, and is over at an eighth.
    fn own(&mut self, own: OwnShares) -> Option<Line> {
        let lost = own.not_counted;
        let all = own.shares.saturating_add(own.uncles).saturating_add(lost);
        if !self.lost && all >= ENOUGH && lost.saturating_mul(4) > all {
            self.lost = true;
            return Some(Line::Warn(format!(
                "{lost} of the {all} shares that this miner found in the last hour do not count: the pool's chain went on \
                 without them. That comes from a time without the other miners, a slow connection to them, a clock \
                 that is off, or a Lataris node that is behind"
            )));
        }
        (self.lost && lost.saturating_mul(8) <= all).then(|| {
            self.lost = false;
            Line::Info("nearly all shares of this miner count again".to_owned())
        })
    }

    /// The clock is right, or off by so much.
    fn clock(&mut self, off: Option<ClockOff>) -> Option<Line> {
        let was = std::mem::replace(&mut self.clock, off.map(|o| o.ahead));
        let Some(off) = off else {
            return was.map(|_| {
                Line::Info("this computer's clock agrees with its peers' again".to_owned())
            });
        };
        (was != Some(off.ahead)).then(|| {
            Line::Warn(format!(
                "this computer's clock is {} s {}, by the clocks of {} of the {} peers it chose. Above a minute, the further \
                 it is off, the fewer of this miner's shares count: set it",
                off.seconds,
                if off.ahead { "ahead" } else { "behind" },
                off.said_by,
                off.of
            ))
        })
    }

    /// So many peers are connected, whoever connected to whom.
    fn peers(&mut self, peers: usize, now: Instant) -> Option<Line> {
        if peers > 0 {
            let first = !std::mem::replace(&mut self.had_peers, true);
            let was = self.alone.take();
            return was.filter(|(_, said)| *said || !first).map(|_| {
                Line::Info("connected to other nodes of the share chain again".to_owned())
            });
        }
        let Some((since, said)) = &mut self.alone else {
            self.alone = Some((now, false));
            return self.had_peers.then(|| {
                Line::Warn(format!(
                    "the last connection to another node of the share chain is gone. {LOST}"
                ))
            });
        };
        if *said || now.duration_since(*since) < ALONE {
            return None;
        }
        *said = true;
        Some(Line::Warn(format!(
            "no connection to another node of the share chain for {} minutes. {LOST} If this is not the only miner of its \
             pool, give it the address of another one (--p2pool-peer)",
            ALONE.as_secs() / 60
        )))
    }

    /// The status was written, or not.
    pub(super) fn written(&mut self, result: &io::Result<()>) -> Option<Line> {
        let was = std::mem::replace(&mut self.unwritten, result.is_err());
        match result {
            Err(e) if !was => Some(Line::Warn(format!(
                "status.json cannot be written, and programs that read it see an old one: {e}. It is tried again every few \
                 seconds"
            ))),
            Ok(()) if was => Some(Line::Info("status.json is written again".to_owned())),
            _ => None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// The text of a warning.
    fn warned(line: Option<Line>) -> String {
        match line {
            Some(Line::Warn(s)) => s,
            other => panic!("no warning: {other:?}"),
        }
    }

    /// The text of a line that says that something is over.
    fn told(line: Option<Line>) -> String {
        match line {
            Some(Line::Info(s)) => s,
            other => panic!("not told: {other:?}"),
        }
    }

    #[test]
    fn a_miner_without_peers_is_warned_and_told_when_it_has_some() {
        let began = Instant::now();
        let mut n = Notices::default();
        let mut s = Status::new(ltr_primitives::Network::Devnet);
        let mut look = |peers, secs| {
            s.peers = peers;
            let mut lines = n.look(&mut s, began + Duration::from_secs(secs));
            assert!(lines.len() < 2, "{lines:?}");
            (lines.pop(), s.alone)
        };
        // At the start a connection takes its time.
        assert_eq!(look((0, 0), 0), (None, None));
        assert_eq!(look((0, 0), 119), (None, None));
        let (line, alone) = look((0, 0), 120);
        let line = warned(line);
        assert!(
            line.contains("for 2 minutes") && line.contains("are lost"),
            "{line}"
        );
        assert_eq!(alone, Some(120));
        assert_eq!(look((0, 0), 500), (None, Some(500)));
        // One that connected to it is a peer too.
        let (line, alone) = look((0, 1), 505);
        assert!(told(line).contains("again"));
        assert_eq!((alone, look((3, 0), 510)), (None, (None, None)));
        // The last one goes: at once, and once more when that lasts.
        let (line, alone) = look((0, 0), 1_000);
        let line = warned(line);
        assert!(
            line.contains("is gone") && line.contains("are lost"),
            "{line}"
        );
        assert_eq!((alone, look((0, 0), 1_119)), (None, (None, None)));
        assert!(warned(look((0, 0), 1_121).0).contains("for 2 minutes"));
        assert!(told(look((1, 0), 1_200).0).contains("again"));
        // Back soon, it is told too.
        assert!(warned(look((0, 0), 1_300).0).contains("is gone"));
        assert!(told(look((1, 0), 1_305).0).contains("again"));
    }

    #[test]
    fn peers_that_come_at_the_start_are_as_it_should_be() {
        let began = Instant::now();
        let mut n = Notices::default();
        assert_eq!(n.peers(0, began), None);
        assert_eq!(n.peers(2, began + Duration::from_secs(5)), None);
    }

    #[test]
    fn a_clock_that_is_off_is_said_once_with_its_size_and_direction() {
        let off = |ahead, seconds, said_by| {
            Some(ClockOff {
                ahead,
                seconds,
                said_by,
                of: 3,
            })
        };
        let mut n = Notices::default();
        assert_eq!(n.clock(None), None);
        let line = warned(n.clock(off(false, 90, 2)));
        assert!(
            line.contains("90 s behind") && line.contains("2 of the 3 peers"),
            "{line}"
        );
        assert_eq!(n.clock(off(false, 95, 3)), None);
        assert!(warned(n.clock(off(true, 40, 3))).contains("40 s ahead"));
        assert!(told(n.clock(None)).contains("again"));
        assert_eq!(n.clock(None), None);
        // It is looked at with the rest.
        let mut s = Status::new(ltr_primitives::Network::Devnet);
        s.clock = off(true, 100, 3);
        let mut lines = n.look(&mut s, Instant::now());
        assert!(warned(lines.pop()).contains("100 s ahead"));
    }

    #[test]
    fn shares_that_do_not_count_are_said_when_they_are_more_than_a_quarter_of_enough() {
        let own = |shares, uncles, not_counted| OwnShares {
            shares,
            uncles,
            not_counted,
        };
        let mut n = Notices::default();
        for well in [own(0, 0, 0), own(0, 0, 19), own(10, 5, 5), own(400, 0, 100)] {
            assert_eq!(n.own(well), None, "{well:?}");
        }
        let line = warned(n.own(own(10, 4, 6)));
        assert!(line.contains("6 of the 20 shares"), "{line}");
        // Once, and not over with the next share that counts.
        for still in [own(0, 0, 90), own(12, 4, 6), own(20, 10, 5)] {
            assert_eq!(n.own(still), None, "{still:?}");
        }
        assert!(told(n.own(own(25, 10, 5))).contains("again"));
        assert!(warned(n.own(own(0, 0, 20))).contains("20 of the 20"));
        // It is looked at with the rest.
        let mut s = Status::new(ltr_primitives::Network::Devnet);
        s.last_hour = own(1, 1, 30);
        let mut lines = Notices::default().look(&mut s, Instant::now());
        assert!(warned(lines.pop()).contains("30 of the 32"));
    }

    #[test]
    fn a_disk_that_fails_is_said_once_until_it_works() {
        let mut n = Notices::default();
        assert_eq!(n.disk(None), None);
        let line = n.disk(Some("No space left"));
        assert!(matches!(&line, Some(Line::Error(s)) if s.contains("No space left")));
        assert_eq!(n.disk(Some("No space left")), None);
        assert!(told(n.disk(None)).contains("again"));
        assert_eq!(n.disk(None), None);
    }

    #[test]
    fn the_mode_is_said_when_it_is_known_and_when_it_changes() {
        let mut n = Notices::default();
        assert_eq!(n.mode(None), None);
        assert!(warned(n.mode(Some((false, true)))).contains("light mode"));
        assert_eq!(n.mode(Some((false, true))), None);
        // While a new key's is not decided, nothing is new.
        assert_eq!(n.mode(None), None);
        assert!(told(n.mode(Some((true, true)))).contains("fast mode"));
        assert!(told(Notices::default().mode(Some((false, false)))).contains("as asked"));
        let mut s = Status::new(ltr_primitives::Network::Devnet);
        s.fast = Some((false, true));
        let mut lines = Notices::default().look(&mut s, Instant::now());
        assert!(warned(lines.pop()).contains("light mode"));
    }

    #[test]
    fn a_status_that_cannot_be_written_is_said_once_until_it_can() {
        let mut n = Notices::default();
        let failed = || Err(io::Error::other("no space left"));
        assert_eq!(n.written(&Ok(())), None);
        for _ in 0..2 {
            assert!(warned(n.written(&failed())).contains("no space left"));
            assert_eq!(n.written(&failed()), None);
            assert!(told(n.written(&Ok(()))).contains("again"));
            assert_eq!(n.written(&Ok(())), None);
        }
    }
}
