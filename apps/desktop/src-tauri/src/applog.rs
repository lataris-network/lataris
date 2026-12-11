//! The log on disk: `lataris-desktop.log` in the app's data folder, rotated and capped.
//!
//! Every line the in-memory log takes ([`Logs`](crate::process::Logs)) is also appended here, as
//! `2026-12-11T10:20:30.123Z node text`. At most [`MAX_FILES`] files of [`MAX_BYTES`] each are kept
//! (`lataris-desktop.log`, then `.1.log` to `.4.log`, newest first), so the log never grows past
//! about 10 MiB. The log view reads the older sessions back from these files ([`read_tail`]).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::process::{LogLine, LogSink, Source};

/// The name of the file being written.
pub const FILE_STEM: &str = "lataris-desktop";
/// How many files are kept, the one being written included.
pub const MAX_FILES: usize = 5;
/// The most a file holds before the next line starts a new one.
pub const MAX_BYTES: u64 = 2 << 20;

/// The path of file number `n`: 0 is the one being written, 1 the one before, and so on.
fn file_path(dir: &Path, n: usize) -> PathBuf {
    if n == 0 {
        dir.join(format!("{FILE_STEM}.log"))
    } else {
        dir.join(format!("{FILE_STEM}.{n}.log"))
    }
}

/// Days since 1970-01-01 to a civil date (proleptic Gregorian), after Howard Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The inverse of [`civil_from_days`].
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-12-11T10:20:30.123Z` for Unix milliseconds.
pub fn timestamp(at_ms: u64) -> String {
    let secs = at_ms / 1_000;
    let (y, m, d) = civil_from_days(i64::try_from(secs / 86_400).unwrap_or(0));
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60,
        at_ms % 1_000
    )
}

/// Unix milliseconds for a [`timestamp`].
fn parse_timestamp(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() != 24
        || b.get(4) != Some(&b'-')
        || b.get(10) != Some(&b'T')
        || b.get(23) != Some(&b'Z')
    {
        return None;
    }
    let num = |from: usize, to: usize| s.get(from..to)?.parse::<u32>().ok();
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hour, minute, second, millis) = (num(11, 13)?, num(14, 16)?, num(17, 19)?, num(20, 23)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days = u64::try_from(days_from_civil(i64::from(year), month, day)).ok()?;
    let secs = days * 86_400 + u64::from(hour) * 3_600 + u64::from(minute) * 60 + u64::from(second);
    Some(secs * 1_000 + u64::from(millis))
}

fn source_name(s: Source) -> &'static str {
    match s {
        Source::App => "app",
        Source::Node => "node",
        Source::Wallet => "wallet",
        Source::Miner => "miner",
    }
}

fn source_from(name: &str) -> Option<Source> {
    match name {
        "app" => Some(Source::App),
        "node" => Some(Source::Node),
        "wallet" => Some(Source::Wallet),
        "miner" => Some(Source::Miner),
        _ => None,
    }
}

/// One line of the file for `line` (control characters become spaces, so a line stays one line).
pub fn format_line(line: &LogLine) -> String {
    let text: String = line
        .text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!(
        "{} {} {}\n",
        timestamp(line.at_ms),
        source_name(line.source),
        text
    )
}

/// A line of the file as a log line (`seq` is 0: it belongs to no running session); `None` for a
/// line that is not in the file's format.
pub fn parse_line(line: &str) -> Option<LogLine> {
    let line = line.trim_end_matches(['\n', '\r']);
    let (stamp, rest) = line.split_once(' ')?;
    let (source, text) = rest.split_once(' ').unwrap_or((rest, ""));
    Some(LogLine {
        seq: 0,
        at_ms: parse_timestamp(stamp)?,
        source: source_from(source)?,
        text: text.to_owned(),
    })
}

/// The log file being written, with its rotation.
#[derive(Debug)]
pub struct RotatingLog {
    dir: PathBuf,
    max_files: usize,
    max_bytes: u64,
    file: File,
    size: u64,
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    o.mode(0o600);
    o.open(path)
}

impl RotatingLog {
    /// Open the log in `dir` (created when new, private), keeping `max_files` files of at most
    /// `max_bytes` each.
    pub fn open(dir: &Path, max_files: usize, max_bytes: u64) -> io::Result<Self> {
        if !dir.is_dir() {
            if let Some(parent) = dir.parent() {
                crate::config::create_datadir(parent)?;
            }
            crate::config::create_datadir(dir)?;
        }
        let file = open_append(&file_path(dir, 0))?;
        let size = file.metadata()?.len();
        Ok(Self {
            dir: dir.to_path_buf(),
            max_files: max_files.max(1),
            max_bytes: max_bytes.max(1),
            file,
            size,
        })
    }

    /// Append `text` (one line, with its newline), starting a new file first when it would not fit.
    pub fn write_line(&mut self, text: &str) -> io::Result<()> {
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        if self.size > 0 && self.size + len > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(text.as_bytes())?;
        self.size += len;
        Ok(())
    }

    /// The current file becomes number 1, number 1 becomes 2, and so on; the oldest goes.
    fn rotate(&mut self) -> io::Result<()> {
        let oldest = self.max_files - 1;
        if oldest == 0 {
            // One file only: start it again.
            self.file = File::create(file_path(&self.dir, 0))?;
            self.size = 0;
            return Ok(());
        }
        match fs::remove_file(file_path(&self.dir, oldest)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        for n in (0..oldest).rev() {
            match fs::rename(file_path(&self.dir, n), file_path(&self.dir, n + 1)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        self.file = open_append(&file_path(&self.dir, 0))?;
        self.size = 0;
        Ok(())
    }
}

impl LogSink for RotatingLog {
    fn write(&mut self, line: &LogLine) {
        // A full disk or a removed folder must not stop the app: the in-memory log still works.
        let _ = self.write_line(&format_line(line));
    }
}

/// The last `max` lines on disk written before `before_ms`, oldest first, from every file.
pub fn read_tail(dir: &Path, before_ms: u64, max: usize) -> Vec<LogLine> {
    let mut lines: Vec<LogLine> = Vec::new();
    // Oldest file first.
    for n in (0..MAX_FILES).rev() {
        let Ok(text) = fs::read_to_string(file_path(dir, n)) else {
            continue;
        };
        lines.extend(
            text.lines()
                .filter_map(parse_line)
                .filter(|l| l.at_ms < before_ms),
        );
    }
    let skip = lines.len().saturating_sub(max);
    lines.split_off(skip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn line(at_ms: u64, source: Source, text: &str) -> LogLine {
        LogLine {
            seq: 7,
            at_ms,
            source,
            text: text.to_owned(),
        }
    }

    #[test]
    fn timestamps_are_utc_and_read_back() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        // 2026-12-11 10:20:30.123 UTC.
        let ms = 1_796_984_430_123;
        assert_eq!(timestamp(ms), "2026-12-11T10:20:30.123Z");
        assert_eq!(parse_timestamp("2026-12-11T10:20:30.123Z"), Some(ms));
        // A leap day and the end of a year.
        for ms in [951_782_400_000_u64, 1_709_164_800_999, 4_102_444_799_000] {
            assert_eq!(parse_timestamp(&timestamp(ms)), Some(ms));
        }
        for bad in [
            "",
            "2026-12-11 10:20:30.123Z",
            "2026-13-11T10:20:30.123Z",
            "x026-12-11T10:20:30.123Z",
        ] {
            assert_eq!(parse_timestamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_line_is_one_line_and_reads_back() {
        let l = line(
            1_796_984_430_123,
            Source::Node,
            "tip \u{1b}[0m moved\nto 12",
        );
        let text = format_line(&l);
        assert_eq!(text.matches('\n').count(), 1, "{text:?}");
        assert!(text.starts_with("2026-12-11T10:20:30.123Z node tip"));
        let back = parse_line(&text).unwrap();
        assert_eq!(
            (back.at_ms, back.source, back.seq),
            (l.at_ms, Source::Node, 0)
        );
        assert_eq!(back.text, "tip  [0m moved to 12");
        assert_eq!(parse_line("garbage").map(|l| l.text), None);
        assert_eq!(
            parse_line("2026-12-11T10:20:30.123Z elsewhere hi").map(|l| l.text),
            None
        );
        let empty = parse_line("2026-12-11T10:20:30.123Z app").unwrap();
        assert_eq!(empty.text, "");
    }

    #[test]
    fn the_log_rotates_and_never_exceeds_its_cap() {
        let dir = TempDir::new("applog");
        let logs = dir.path().join("logs");
        let mut log = RotatingLog::open(&logs, 3, 200).unwrap();
        for i in 0..100 {
            log.write_line(&format!(
                "line number {i:03} with some padding to fill the file\n"
            ))
            .unwrap();
        }
        let mut names: Vec<String> = fs::read_dir(&logs)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "lataris-desktop.1.log",
                "lataris-desktop.2.log",
                "lataris-desktop.log"
            ]
        );
        for n in &names {
            let len = fs::metadata(logs.join(n)).unwrap().len();
            assert!(len <= 200, "{n} holds {len} bytes");
        }
        // The newest line is in the current file, and the files run newest to oldest.
        let current = fs::read_to_string(logs.join("lataris-desktop.log")).unwrap();
        assert!(current.contains("line number 099"));
        let older = fs::read_to_string(logs.join("lataris-desktop.2.log")).unwrap();
        assert!(
            !older.contains("line number 000"),
            "the oldest lines are gone"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(logs.join("lataris-desktop.log"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn the_real_caps_are_five_files_of_two_mebibytes() {
        assert_eq!(MAX_FILES, 5);
        assert_eq!(MAX_BYTES, 2 * 1024 * 1024);
    }

    #[test]
    fn an_existing_file_is_appended_to_and_history_is_read_back_in_order() {
        let dir = TempDir::new("applog-history");
        let logs = dir.path().join("logs");
        {
            let mut log = RotatingLog::open(&logs, MAX_FILES, MAX_BYTES).unwrap();
            log.write(&line(1_000, Source::App, "first session"));
            log.write(&line(2_000, Source::Node, "still the first"));
        }
        {
            // The next session of the app.
            let mut log = RotatingLog::open(&logs, MAX_FILES, MAX_BYTES).unwrap();
            log.write(&line(5_000, Source::Wallet, "second session"));
        }
        let all = read_tail(&logs, u64::MAX, 100);
        assert_eq!(
            all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["first session", "still the first", "second session"]
        );
        // Only what came before this session started, and at most `max` of it.
        let before = read_tail(&logs, 5_000, 100);
        assert_eq!(before.len(), 2);
        let last = read_tail(&logs, 5_000, 1);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].text, "still the first");
        assert!(read_tail(&dir.path().join("nothing"), u64::MAX, 10).is_empty());
    }
}
