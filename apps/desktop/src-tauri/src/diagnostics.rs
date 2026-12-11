//! "Save diagnostics": a plain text file a person can read, check and send with a bug report.
//!
//! It is built from a short list of facts the app knows (versions, system, the choices that matter
//! for support, peer count, height, the last log lines) and nothing else: no file of the data
//! directory is opened, so the wallet files and the cookies are not there to leak. The log lines
//! are the one free text in it, so they pass through [`scrub`], which removes what must never
//! leave the computer: addresses, recovery words, passwords and tokens, long hexadecimal strings
//! (cookies, keys, transaction ids), peers' IP addresses and the user's name in a path.

use std::fmt::Write as _;
use std::io;
use std::net::Ipv6Addr;
use std::path::Path;

use crate::config::{Mode, Settings};
use crate::prefs::Preferences;
use crate::supervisor::Chain;

/// How many of the last log lines go in.
pub const LOG_LINES: usize = 200;

/// What the report is made from.
pub struct Report<'a> {
    /// The app's version.
    pub app_version: &'a str,
    /// The system, `linux x86_64`.
    pub os: String,
    /// What `latarisd --version` printed, if it ran.
    pub node_version: Option<String>,
    /// What `ltr-walletd --version` printed, if it ran.
    pub wallet_version: Option<String>,
    /// The settings in use.
    pub settings: Option<&'a Settings>,
    /// The app's preferences.
    pub prefs: &'a Preferences,
    /// Whether this build has release keys (so the update check can run).
    pub update_keys: bool,
    /// The app's state in a word (`running`, `failed`, …).
    pub phase: String,
    /// The node's chain, when it answers.
    pub chain: Option<&'a Chain>,
    /// The newest log lines, oldest first.
    pub log_tail: Vec<String>,
    /// The user's home directory, to keep it out of paths.
    pub home: &'a Path,
    /// The time in Unix seconds.
    pub now: u64,
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// The report's text.
pub fn build(r: &Report<'_>) -> String {
    let mut o = String::new();
    let line = |o: &mut String, k: &str, v: &str| {
        let _ = writeln!(o, "{k}: {}", scrub(v, r.home));
    };
    o.push_str("Lataris Desktop diagnostics\n");
    o.push_str(
        "Made by the app on request. It holds no wallet files, passwords, recovery words, cookies or\n\
         addresses. Read it before you send it.\n\n",
    );
    line(&mut o, "Made at (Unix time)", &r.now.to_string());
    line(&mut o, "App version", r.app_version);
    line(&mut o, "System", &r.os);
    line(
        &mut o,
        "Node program",
        r.node_version.as_deref().unwrap_or("not known"),
    );
    line(
        &mut o,
        "Wallet service",
        r.wallet_version.as_deref().unwrap_or("not known"),
    );
    line(&mut o, "State", &r.phase);
    match r.settings {
        Some(s) => {
            line(&mut o, "Network", s.network.display_name());
            line(
                &mut o,
                "Mode",
                match s.mode {
                    Mode::Local => "node and wallet service on this computer",
                    Mode::Remote => "wallet service with a node on another computer",
                    Mode::Cold => "offline signer",
                },
            );
            line(
                &mut o,
                "Storage",
                &if s.prune_mib > 0 {
                    format!("pruned to {} MiB", s.prune_mib)
                } else {
                    "full node".to_owned()
                },
            );
            line(&mut o, "Watch-only wallet", yes(s.watch_only));
            line(
                &mut o,
                "Accept incoming connections",
                yes(s.accept_incoming),
            );
            line(&mut o, "Added peers", &s.peers.len().to_string());
            line(&mut o, "Remote node set", yes(s.remote.is_some()));
            line(
                &mut o,
                "Data folder",
                if s.datadir == crate::config::default_datadir(r.home) {
                    "the default one"
                } else {
                    "another one"
                },
            );
        }
        None => line(&mut o, "Settings", "none yet (first run)"),
    }
    line(
        &mut o,
        "Keep running in the background",
        yes(r.prefs.keep_running),
    );
    line(&mut o, "Start at login", yes(r.prefs.start_at_login));
    line(
        &mut o,
        "Payment notifications",
        yes(r.prefs.payment_notifications),
    );
    line(
        &mut o,
        "Update check",
        yes(r.prefs.update_check_on(r.update_keys)),
    );
    if let Some(c) = r.chain {
        line(&mut o, "Peers connected", &c.peers.to_string());
        line(&mut o, "Blocks", &c.blocks.to_string());
        line(&mut o, "Best header", &c.headers.to_string());
        line(&mut o, "Pruned", yes(c.pruned));
    }
    o.push_str("\nLast log lines\n");
    if r.log_tail.is_empty() {
        o.push_str("(none)\n");
    }
    for l in &r.log_tail {
        o.push_str(&scrub(l, r.home));
        o.push('\n');
    }
    o
}

/// Write `text` to the file the person chose.
pub fn save(path: &Path, text: &str) -> io::Result<()> {
    std::fs::write(path, text)
}

// -- scrubbing ------------------------------------------------------------------------------------

/// Words that name a secret: what follows `word=`, `word:` or `word": "` is removed.
const SECRET_WORDS: [&str; 12] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "cookie",
    "mnemonic",
    "seed",
    "apikey",
    "api_key",
    "rpcpassword",
    "authorization",
];

/// Remove from `text` what must not leave the computer (see the module's notes).
pub fn scrub(text: &str, home: &Path) -> String {
    let t = strip_home(text, home);
    let t = strip_secret_values(&t);
    let t = strip_word_runs(&t);
    let t = strip_runs(&t);
    strip_ips(&t)
}

fn strip_home(text: &str, home: &Path) -> String {
    let mut t = text.to_owned();
    let h = home.to_string_lossy();
    if h.len() > 1 {
        t = t.replace(h.as_ref(), "~");
    }
    // Any user's folder: the app may be run by a user whose home the system reports otherwise.
    // A Windows user name may hold spaces; a Unix one does not.
    for (prefix, spaces) in [
        ("/home/", false),
        ("/Users/", false),
        ("C:\\Users\\", true),
        ("c:\\users\\", true),
        ("C:/Users/", true),
    ] {
        let mut out = String::with_capacity(t.len());
        let mut rest = t.as_str();
        while let Some(at) = rest.find(prefix) {
            out.push_str(rest.get(..at).unwrap_or(""));
            out.push('~');
            let after = rest.get(at + prefix.len()..).unwrap_or("");
            let end = after
                .find(|c: char| {
                    matches!(c, '/' | '\\' | '"' | '\'')
                        || (!spaces && c.is_whitespace())
                        || c == '\n'
                })
                .unwrap_or(after.len());
            rest = after.get(end..).unwrap_or("");
        }
        out.push_str(rest);
        t = out;
    }
    t
}

fn is_value_end(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '&' | ')' | '}' | ']')
}

fn strip_secret_values(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        // The nearest secret word from here.
        let found = SECRET_WORDS
            .iter()
            .filter_map(|w| {
                lower
                    .get(at..)
                    .and_then(|l| l.find(w))
                    .map(|i| (at + i, w.len()))
            })
            .min();
        let Some((start, len)) = found else { break };
        let mut i = start + len;
        out.push_str(text.get(at..i).unwrap_or(""));
        // `word`, optional closing quote, then `=` or `:`, optional spaces and opening quote.
        let bytes = text.as_bytes();
        let mut j = i;
        while bytes.get(j).is_some_and(|b| matches!(b, b'"' | b'\'')) {
            j += 1;
        }
        // `--rpcpassword value` on a command line is separated by a space.
        let flag = text.get(..start).is_some_and(|b| b.ends_with("--"));
        if bytes
            .get(j)
            .is_some_and(|b| matches!(b, b'=' | b':') || (flag && *b == b' '))
        {
            j += 1;
            while bytes
                .get(j)
                .is_some_and(|b| matches!(b, b' ' | b'"' | b'\''))
            {
                j += 1;
            }
            // A header takes the rest of its line (`Authorization: Basic <credentials>`).
            let whole_line = lower.get(start..i) == Some("authorization");
            let end = text
                .get(j..)
                .and_then(|r| {
                    if whole_line {
                        r.find('\n')
                    } else {
                        r.find(is_value_end)
                    }
                })
                .map_or(text.len(), |e| j + e);
            if end > j {
                out.push_str(text.get(i..j).unwrap_or(""));
                out.push_str("[removed]");
                i = end;
            }
        }
        at = i;
    }
    out.push_str(text.get(at..).unwrap_or(""));
    out
}

/// Twelve or more words in a row that could be recovery words (3 to 8 lowercase letters each,
/// single spaces between).
fn strip_word_runs(text: &str) -> String {
    let is_word = |w: &str| (3..=8).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    for (n, raw) in text.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        let words: Vec<&str> = raw.split(' ').collect();
        let mut i = 0;
        while i < words.len() {
            let mut j = i;
            while words.get(j).is_some_and(|w| is_word(w)) {
                j += 1;
            }
            if j - i >= 12 {
                out.push_str("[words removed]");
                i = j;
            } else {
                out.push_str(words.get(i).copied().unwrap_or(""));
                i += 1;
            }
            if i < words.len() {
                out.push(' ');
            }
        }
    }
    out
}

/// Hexadecimal runs of 32 or more digits, and addresses (`lt1…`, `tlt1…`, `rlt1…`).
fn strip_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let lower = run.to_ascii_lowercase();
        let hex = run.len() >= 32 && run.bytes().all(|b| b.is_ascii_hexdigit());
        let address = ["lt1", "tlt1", "rlt1"]
            .iter()
            .any(|p| lower.starts_with(p) && lower.len() >= p.len() + 8);
        if hex {
            out.push_str("[hex removed]");
        } else if address {
            out.push_str("[address removed]");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn is_ipv4(s: &str) -> bool {
    let (ip, port) = s.split_once(':').map_or((s, None), |(a, p)| (a, Some(p)));
    let parts: Vec<&str> = ip.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
        && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Peers' IP addresses, IPv4 (with an optional port) and IPv6.
fn strip_ips(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let token = run.trim_end_matches(['.', ':']);
        let tail = run.get(token.len()..).unwrap_or("");
        if is_ipv4(token)
            || (token.contains("::") || token.matches(':').count() >= 3)
                && token.parse::<Ipv6Addr>().is_ok()
        {
            out.push_str("[ip removed]");
            out.push_str(tail);
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_hexdigit() || c == ':' || c == '.' {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Network, RemoteNode};
    use crate::testutil::TempDir;

    const ADDR: &str = "tlt1qpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3";
    const COOKIE: &str =
        "__cookie__:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    const WORDS: &str = "abandon ability able about above absent absorb abstract absurd abuse access accident account accuse achieve acid acoustic acquire across act action actor actress";
    const HOME: &str = "/home/alice";

    fn home() -> &'static Path {
        Path::new(HOME)
    }

    #[test]
    fn addresses_hex_words_passwords_and_ips_are_removed_from_text() {
        let cases = [
            (format!("paid to {ADDR} just now"), ADDR),
            (
                format!("receive address: {}", ADDR.to_ascii_uppercase()),
                "TLT1QPZRY9",
            ),
            (format!("rlt1{}", &ADDR[4..]), "qpzry9x8gf2tvdw0s3"),
            (format!("cookie file says {COOKIE}"), "9f86d081884c7d65"),
            (
                "txid 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
                "0123456789abcdef0123456789abcdef",
            ),
            (format!("restore words: {WORDS}"), "abandon ability able"),
            ("rpc_password=hunter2hunter2 and more".to_owned(), "hunter2"),
            (r#"{"rpc_password": "correct horse"}"#.to_owned(), "correct"),
            (
                "rpcpassword s3cr3t! next".to_owned() + " --rpcpassword s3cr3t2! x",
                "s3cr3t2",
            ),
            (
                "Authorization: Basic dXNlcjpwYXNz".to_owned(),
                "dXNlcjpwYXNz",
            ),
            (
                "connected to 203.0.113.9:47433 (outbound)".to_owned(),
                "203.0.113.9",
            ),
            ("peer [2001:db8::1]:47433 hello".to_owned(), "2001:db8::1"),
            ("peer fe80::1ff:fe23:4567:890a gone".to_owned(), "fe80::1ff"),
            (
                "opened /home/alice/.lataris-desktop/devnet/wallet/wallet.redb".to_owned(),
                "alice",
            ),
            (
                "C:\\Users\\Bob Smith\\AppData\\Local\\Lataris Desktop".to_owned(),
                "Bob",
            ),
            (
                "/Users/carol/Library/Application Support".to_owned(),
                "carol",
            ),
        ];
        for (input, secret) in cases {
            let out = scrub(&input, home());
            assert!(!out.contains(secret), "{input:?} -> {out:?}");
        }
    }

    #[test]
    fn ordinary_log_lines_stay_readable() {
        for keep in [
            "2026-12-11T10:20:30.123Z node tip moved to height 12 (headers 12)",
            "latarisd started, PID 4242",
            "the wallet service answers",
            "starting on Testnet with data directory ~/.lataris-desktop (full node)",
            "ltr-walletd 0.1.0",
            "WARN bad or missing credentials",
            "peers: 8 blocks: 1200 headers: 1200",
        ] {
            assert_eq!(scrub(keep, home()), keep);
        }
    }

    fn chain() -> Chain {
        Chain {
            chain: "devnet".into(),
            blocks: 1_200,
            headers: 1_201,
            peers: 8,
            peer_height: Some(1_201),
            pruned: false,
        }
    }

    fn report<'a>(
        settings: Option<&'a Settings>,
        prefs: &'a Preferences,
        chain: Option<&'a Chain>,
        log: Vec<String>,
    ) -> Report<'a> {
        Report {
            app_version: "0.1.0",
            os: "linux x86_64".into(),
            node_version: Some("latarisd 0.1.0".into()),
            wallet_version: Some("ltr-walletd 0.1.0".into()),
            settings,
            prefs,
            update_keys: false,
            phase: "running".into(),
            chain,
            log_tail: log,
            home: home(),
            now: 1_796_984_430,
        }
    }

    #[test]
    fn the_report_holds_the_facts_and_never_a_secret() {
        let dir = TempDir::new("diag");
        let datadir = dir.path().join("data");
        let net = datadir.join("devnet");
        let wallet = net.join("wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        // The files that must never be read into a report.
        std::fs::write(wallet.join("wallet.redb"), "WALLET-FILE-SECRET-BYTES").unwrap();
        std::fs::write(wallet.join(".cookie"), COOKIE).unwrap();
        std::fs::write(net.join(".cookie"), COOKIE).unwrap();
        let mut s = Settings::defaults(home());
        s.network = Network::Devnet;
        s.datadir = datadir;
        s.peers = vec!["203.0.113.9:47433".into(), "198.51.100.7".into()];
        s.mode = Mode::Remote;
        s.remote = Some(RemoteNode {
            host: "10.9.8.7".into(),
            rpc_port: 47_432,
            cookie_file: Some("/home/alice/node.cookie".into()),
            rpc_user: Some("alice-rpc".into()),
            rpc_password: Some("correct-horse-battery".into()),
        });
        let prefs = Preferences::default();
        let log = vec![
            format!("received payment to {ADDR}"),
            format!("restore words {WORDS}"),
            format!("cookie {COOKIE}"),
            "node password=correct-horse-battery".to_owned(),
            "peer 203.0.113.9:47433 connected".to_owned(),
            "data /home/alice/.lataris-desktop/devnet".to_owned(),
        ];
        let c = chain();
        let text = build(&report(Some(&s), &prefs, Some(&c), log));
        for secret in [
            ADDR,
            "qpzry9x8gf2tvdw0s3",
            "abandon",
            "accident",
            "9f86d081884c7d65",
            "WALLET-FILE-SECRET-BYTES",
            "correct-horse-battery",
            "alice",
            "10.9.8.7",
            "203.0.113.9",
            "198.51.100.7",
            "wallet.redb",
            "node.cookie",
        ] {
            assert!(!text.contains(secret), "{secret} is in:\n{text}");
        }
        for fact in [
            "App version: 0.1.0",
            "System: linux x86_64",
            "Node program: latarisd 0.1.0",
            "Network: testnet",
            "Mode: wallet service with a node on another computer",
            "Added peers: 2",
            "Peers connected: 8",
            "Blocks: 1200",
            "Best header: 1201",
            "Accept incoming connections: no",
            "Last log lines",
        ] {
            assert!(text.contains(fact), "{fact} missing from:\n{text}");
        }
    }

    #[test]
    fn a_first_run_and_an_empty_log_still_make_a_report() {
        let prefs = Preferences::default();
        let r = report(None, &prefs, None, Vec::new());
        let text = build(&r);
        assert!(text.contains("Settings: none yet"));
        assert!(text.contains("(none)"));
    }

    #[test]
    fn the_report_is_written_where_the_person_chose() {
        let dir = TempDir::new("diag-save");
        let path = dir.path().join("lataris-diagnostics.txt");
        save(&path, "hello\n").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "hello\n");
        assert!(save(&dir.path().join("no/such/dir.txt"), "x").is_err());
    }
}
