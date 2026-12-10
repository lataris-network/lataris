//! The configuration file: `--conf <file>`, or `<datadir>/lataris.toml` when it exists.
//!
//! Keys are the long flag names (`maxconnections = 40`, `addnode = ["10.0.0.2"]`, `log-json = true`,
//! `rpcauth = ["explorer:read:…"]`). A table named after a network (`[regtest]`, `[testnet]`,
//! `[main]`; `[devnet]` is the same as `[testnet]`) applies only on that network and wins over the
//! top level. The command line wins over the environment, which wins over the file:
//! the file only fills in settings given neither way. `conf`, `datadir` and `reindex` (one start only)
//! cannot be set in the file, and an unknown key is an error, so a typo never passes silently.
//!
//! The file can hold the RPC credentials (`rpcpassword`, `rpcauth`), so (review finding L21) an
//! error about it never quotes its text, an empty `rpcpassword` is refused, and a file holding
//! credentials that other users may read is warned about.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::parser::ValueSource;
use clap::{ArgAction, ArgMatches, Command};
use ltr_primitives::Network;
use ltr_rpc::credentials;
use toml::{Table, Value};

/// The default file name, in the base data directory.
pub(crate) const FILE_NAME: &str = "lataris.toml";
/// Table names: each network's identifier, and `testnet`, the name users know devnet by.
const NETWORKS: [&str; 4] = ["main", "devnet", "testnet", "regtest"];
// `reindex` is for one start: in the file it would rebuild the chain database at every start.
const NOT_IN_FILE: [&str; 5] = ["conf", "datadir", "help", "version", "reindex"];

/// The command line with the configuration file's settings added.
pub(crate) struct Merged {
    /// The process's arguments, then the file's settings.
    pub(crate) argv: Vec<OsString>,
    /// How the RPC credentials are given, when other users of the machine can read them (review
    /// finding L21): to log once, when logging is up.
    pub(crate) warnings: Vec<String>,
}

/// `argv` with the file's settings added for whatever the command line and the environment leave
/// unset. If `argv` itself does not parse, it is returned unchanged for clap to report.
pub(crate) fn merge(
    cmd: &Command,
    argv: Vec<OsString>,
    default_datadir: Option<PathBuf>,
) -> Result<Merged, String> {
    // L21: the process's own command line, before the file's settings join it.
    let mut warnings: Vec<String> = credentials::command_line_password_warning(&argv)
        .into_iter()
        .collect();
    let Ok(m) = cmd.clone().try_get_matches_from(&argv) else {
        return Ok(Merged { argv, warnings });
    };
    let explicit = m.get_one::<PathBuf>("conf").cloned();
    let path = match explicit.clone() {
        Some(p) => p,
        None => match m.get_one::<PathBuf>("datadir").cloned().or(default_datadir) {
            Some(d) => d.join(FILE_NAME),
            None => return Ok(Merged { argv, warnings }),
        },
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && explicit.is_none() => {
            return Ok(Merged { argv, warnings });
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let extra = settings(cmd, &m, &text, &path)?;
    warnings.extend(credentials::config_file_warning(&path, &text));
    let mut argv = argv;
    argv.extend(extra);
    Ok(Merged { argv, warnings })
}

/// A parse error of the file at `path`, whose contents are `text`, without the file's own text
/// (L21: the line can hold a password): its line and column, the parser's explanation, and the
/// setting the line sets when that is one of `cmd`'s.
fn parse_error(cmd: &Command, path: &Path, text: &str, e: &toml::de::Error) -> String {
    let shown = credentials::redact_config_error(&e.to_string());
    match e.span().and_then(|s| setting_on_line(cmd, text, s.start)) {
        Some(key) => format!("{}: {shown}\nin the setting `{key}`", path.display()),
        None => format!("{}: {shown}", path.display()),
    }
}

/// The key of the line of `text` that holds byte `at`, when it is one of `cmd`'s settings
/// (nothing else of the line is ever shown, nor a key that is not a setting's name).
fn setting_on_line(cmd: &Command, text: &str, at: usize) -> Option<String> {
    let start = text.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let line = text.get(start..)?.lines().next()?;
    let key = line.split_once('=')?.0.trim();
    let long = key.replace('_', "-");
    cmd.get_arguments()
        .any(|a| a.get_long() == Some(long.as_str()))
        .then(|| key.to_owned())
}

fn given(m: &ArgMatches, id: &str) -> bool {
    matches!(
        m.value_source(id),
        Some(ValueSource::CommandLine | ValueSource::EnvVariable)
    )
}

/// The flags the file adds, in `--name=value` form.
fn settings(
    cmd: &Command,
    m: &ArgMatches,
    text: &str,
    path: &Path,
) -> Result<Vec<OsString>, String> {
    let file: Table = text.parse().map_err(|e| parse_error(cmd, path, text, &e))?;
    let (mut top, mut sections) = (Table::new(), Vec::new());
    for (k, v) in file {
        if NETWORKS.contains(&k.as_str()) {
            let Value::Table(t) = v else {
                return Err(format!("{}: [{k}] must be a table", path.display()));
            };
            sections.push((k, t));
        } else {
            top.insert(k, v);
        }
    }
    // The network: command line or environment, else the file's top level, else the default.
    let network = if given(m, "network") {
        m.get_raw("network")
            .and_then(|mut v| v.next())
            .map(|v| v.to_string_lossy().into_owned())
    } else {
        top.get("network")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }
    .unwrap_or_else(|| "main".to_owned());
    // `[testnet]` and `[devnet]` name one network: one of them, not both.
    if sections.iter().any(|(k, _)| k == "testnet") && sections.iter().any(|(k, _)| k == "devnet") {
        return Err(format!(
            "{}: [testnet] and [devnet] are the same network: keep one of them",
            path.display()
        ));
    }
    let network = network.parse::<Network>().ok();
    let mut merged = top;
    for (name, t) in sections {
        if network.is_some() && name.parse::<Network>().ok() == network {
            merged.extend(t);
        }
    }
    let mut out = Vec::new();
    for (key, value) in merged {
        let long = key.replace('_', "-");
        let arg = cmd
            .get_arguments()
            .find(|a| {
                a.get_long() == Some(long.as_str()) && !NOT_IN_FILE.contains(&a.get_id().as_str())
            })
            .ok_or_else(|| format!("{}: unknown setting `{key}`", path.display()))?;
        if given(m, arg.get_id().as_str()) {
            continue;
        }
        let bad = |what: &str| format!("{}: `{key}` must be {what}", path.display());
        // L21: a password nobody should sign in with is refused before the node starts.
        if arg.get_id() == "rpcpassword"
            && scalar(&value).is_some_and(|p| credentials::check_rpcpassword(&p).is_err())
        {
            return Err(format!(
                "{}: `{key}` is empty: give a password (for example 32 random bytes in hex), or \
                 leave out rpcuser and {key} to use the cookie file",
                path.display()
            ));
        }
        match arg.get_action() {
            ArgAction::SetTrue => match value {
                Value::Boolean(true) => out.push(format!("--{long}").into()),
                Value::Boolean(false) => {}
                _ => return Err(bad("true or false")),
            },
            ArgAction::Append => {
                let items = match value {
                    Value::Array(a) => a,
                    v => vec![v],
                };
                for v in items {
                    out.push(
                        format!(
                            "--{long}={}",
                            scalar(&v).ok_or_else(|| bad("a list of values"))?
                        )
                        .into(),
                    );
                }
            }
            _ => {
                let s = scalar(&value).ok_or_else(|| bad("a single value"))?;
                out.push(format!("--{long}={s}").into());
            }
        }
    }
    Ok(out)
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        Value::Float(f) => Some(f.to_string()),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::Args;
    use clap::{CommandFactory, Parser};

    fn parse(file: &str, cli: &[&str]) -> Result<Args, String> {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("c.toml");
        std::fs::write(&conf, file).unwrap();
        let mut argv: Vec<OsString> = vec!["latarisd".into(), "--conf".into(), conf.into()];
        argv.extend(cli.iter().map(OsString::from));
        let merged = merge(&Args::command(), argv, None)?;
        Args::try_parse_from(merged.argv).map_err(|e| e.to_string())
    }

    #[test]
    fn the_file_fills_in_and_the_command_line_wins() {
        let a = parse(
            "maxconnections = 40\naddnode = [\"10.0.0.2\", \"10.0.0.3:9\"]\nlog-json = true\nnolisten = false\nv2transport = false\n",
            &["--maxconnections", "7"],
        )
        .unwrap();
        assert_eq!(a.maxconnections, 7, "the command line wins");
        assert_eq!(a.addnode, ["10.0.0.2", "10.0.0.3:9"]);
        assert!(a.log_json);
        assert!(!a.nolisten);
        assert!(!a.v2transport);
    }

    #[test]
    fn network_sections_apply_to_their_network_only() {
        let file = "network = \"regtest\"\nmaxoutbound = 3\n[regtest]\nmaxoutbound = 1\ntxindex = true\n[devnet]\nmaxoutbound = 5\n";
        let a = parse(file, &[]).unwrap();
        assert_eq!((a.maxoutbound, a.txindex), (1, true));
        let a = parse(file, &["--network", "devnet"]).unwrap();
        assert_eq!((a.maxoutbound, a.txindex), (5, false));
        let a = parse(file, &["--network", "main"]).unwrap();
        assert_eq!(a.maxoutbound, 3);
    }

    #[test]
    fn testnet_is_devnet_on_the_command_line_and_in_the_file() {
        let file = "maxoutbound = 3\n[testnet]\nmaxoutbound = 5\n[regtest]\nmaxoutbound = 1\n";
        for cli in [["--network", "testnet"], ["--network", "devnet"]] {
            let a = parse(file, &cli).unwrap();
            assert_eq!((a.network, a.maxoutbound), (Network::Devnet, 5));
        }
        let a = parse("network = \"testnet\"\n[devnet]\nmaxoutbound = 4\n", &[]).unwrap();
        assert_eq!((a.network, a.maxoutbound), (Network::Devnet, 4));
        assert_eq!(
            a.network.name(),
            "devnet",
            "files and folders keep the identifier"
        );
        let both = parse(
            "[testnet]\nmaxoutbound = 4\n[devnet]\nmaxoutbound = 5\n",
            &[],
        )
        .unwrap_err();
        assert!(both.contains("same network"), "{both}");
        let e = parse("", &["--network", "test"]).unwrap_err();
        assert!(e.contains("main, testnet or regtest"), "{e}");
    }

    #[test]
    fn rpcauth_users_come_from_the_command_line_or_the_file() {
        let salt = "000102030405060708090a0b0c0d0e0f";
        let mac = "104a98568e7997b3067cfbf054f4910aaed137a257c3e4c16cac96f437b91abc";
        let a = parse(
            &format!("rpcauth = [\"explorer:read:{salt}${mac}\", \"pool:mining:{salt}${mac}\"]\n"),
            &[],
        )
        .unwrap();
        assert_eq!(
            a.rpcauth,
            [
                format!("explorer:read:{salt}${mac}"),
                format!("pool:mining:{salt}${mac}")
            ]
        );
        let users = crate::rpc_users(&a).unwrap();
        assert_eq!(
            users
                .iter()
                .map(|u| (u.name(), u.role()))
                .collect::<Vec<_>>(),
            [
                ("explorer", ltr_rpc::Role::Read),
                ("pool", ltr_rpc::Role::Mining)
            ]
        );
        // One user as a single string, in a network's table.
        let a = parse(
            &format!("[regtest]\nrpcauth = \"w:wallet:{salt}${mac}\"\n"),
            &["--network", "regtest"],
        )
        .unwrap();
        assert_eq!(a.rpcauth.len(), 1);
        // Refused before the node starts.
        for (file, cli, why) in [
            (
                format!("rpcauth = [\"a:read:{salt}${mac}\", \"a:mining:{salt}${mac}\"]"),
                vec![],
                "more than once",
            ),
            (
                format!("rpcauth = [\"a:root:{salt}${mac}\"]"),
                vec![],
                "unknown role",
            ),
            (format!("rpcauth = [\"a:read:{salt}\"]"), vec![], "'$'"),
            (
                format!("rpcauth = [\"admin:read:{salt}${mac}\"]"),
                vec!["--rpcuser", "admin", "--rpcpassword", "pw"],
                "already --rpcuser",
            ),
        ] {
            let a = parse(&file, &cli).unwrap();
            let e = crate::rpc_users(&a).unwrap_err().to_string();
            assert!(e.contains(why), "{file}: {e}");
        }
    }

    #[test]
    fn the_shipped_pi5_file_selects_profile_small() {
        // covers: [OPS-3]
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contrib/configs/pi5.toml"
        );
        let argv: Vec<OsString> = vec!["latarisd".into(), "--conf".into(), file.into()];
        let merged = merge(&Args::command(), argv, None).unwrap();
        let a = crate::parse_args(merged.argv).unwrap();
        assert_eq!(a.profile, Some(crate::Profile::Small));
        assert_eq!((a.maxconnections, a.maxmempool, a.prune), (40, 50, 4_096));
        // The section of docs/BENCHMARKS.md it sends the operator to exists.
        let text: String = std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|l| l.trim_start_matches('#').trim())
            .collect::<Vec<_>>()
            .join(" ");
        let benchmarks = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/BENCHMARKS.md"
        ))
        .unwrap();
        let cited: Vec<&str> = text
            .split("docs/BENCHMARKS.md (\"")
            .skip(1)
            .filter_map(|rest| rest.split("\")").next())
            .collect();
        assert!(
            !cited.is_empty(),
            "pi5.toml cites a section of docs/BENCHMARKS.md"
        );
        for title in cited {
            assert!(
                benchmarks
                    .lines()
                    .any(|l| l.strip_prefix("## ").is_some_and(|h| h.starts_with(title))),
                "no section \"{title}\" in docs/BENCHMARKS.md"
            );
        }
    }

    #[test]
    fn mistakes_are_errors() {
        assert!(
            parse("maxconections = 4\n", &[])
                .unwrap_err()
                .contains("unknown setting `maxconections`")
        );
        assert!(
            parse("datadir = \"/tmp/x\"\n", &[])
                .unwrap_err()
                .contains("unknown setting")
        );
        assert!(
            parse("conf = \"/tmp/x\"\n", &[])
                .unwrap_err()
                .contains("unknown setting")
        );
        // [CHAIN-7]: a reindex is for one start, never every start.
        assert!(
            parse("reindex = true\n", &[])
                .unwrap_err()
                .contains("unknown setting `reindex`")
        );
        assert!(parse("", &["--reindex"]).unwrap().reindex);
        assert!(
            parse("txindex = \"yes\"\n", &[])
                .unwrap_err()
                .contains("true or false")
        );
        assert!(
            parse("maxconnections = [1, 2]\n", &[])
                .unwrap_err()
                .contains("a single value")
        );
        assert!(parse("[regtest]\n[regtest.x]\n", &["--network", "regtest"]).is_err());
        assert!(parse("not toml at all =", &[]).is_err());
        // A value clap refuses is reported by clap.
        assert!(parse("maxconnections = -1\n", &[]).is_err());
        // An explicit --conf that does not exist is an error; a missing default file is not.
        let argv = vec![
            "latarisd".into(),
            "--conf".into(),
            "/nonexistent/x.toml".into(),
        ];
        assert!(merge(&Args::command(), argv, None).is_err());
        let dir = tempfile::tempdir().unwrap();
        let argv: Vec<OsString> = vec!["latarisd".into()];
        assert_eq!(
            merge(&Args::command(), argv.clone(), Some(dir.path().into()))
                .unwrap()
                .argv,
            argv
        );
    }

    /// The command line `cli` merged with a file holding `file` at Unix mode `mode`.
    fn merge_with(file: &str, mode: u32, cli: &[&str]) -> Result<Merged, String> {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join(FILE_NAME);
        std::fs::write(&conf, file).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut argv: Vec<OsString> = vec!["latarisd".into(), "--conf".into(), conf.into()];
        argv.extend(cli.iter().map(OsString::from));
        merge(&Args::command(), argv, None)
    }

    #[test]
    fn an_empty_rpcpassword_in_the_file_is_refused() {
        // Review finding L21.
        for (file, cli) in [
            ("rpcuser = \"a\"\nrpcpassword = \"\"\n", vec![]),
            ("rpcuser = \"a\"\nrpcpassword = \"  \"\n", vec![]),
            (
                "rpcuser = \"a\"\n[regtest]\nrpcpassword = \"\"\n",
                vec!["--network", "regtest"],
            ),
        ] {
            let e = parse(file, &cli).unwrap_err();
            assert!(e.contains("`rpcpassword` is empty"), "{file}: {e}");
            assert!(e.contains("cookie"), "{e}");
        }
        // A password given on the command line wins, and the file's is never used.
        let a = parse(
            "rpcuser = \"a\"\nrpcpassword = \"\"\n",
            &["--rpcuser", "a", "--rpcpassword", "pw"],
        )
        .unwrap();
        assert_eq!(a.rpcpassword.as_deref(), Some("pw"));
        let a = parse("rpcuser = \"a\"\nrpcpassword = \"pw\"\n", &[]).unwrap();
        assert_eq!(a.rpcpassword.as_deref(), Some("pw"));
    }

    #[test]
    fn a_password_on_the_command_line_is_warned_about_once() {
        // Review finding L21: the process list shows it to every user of the machine.
        for cli in [
            vec!["--rpcuser", "a", "--rpcpassword", "hunter2"],
            vec!["--rpcuser=a", "--rpcpassword=hunter2"],
        ] {
            let m = merge_with("", 0o600, &cli).unwrap();
            assert_eq!(m.warnings.len(), 1, "{cli:?}: {:?}", m.warnings);
            let w = m.warnings.first().unwrap();
            assert!(w.contains("--rpcpassword"), "{w}");
            assert!(
                w.contains("configuration file") && w.contains("cookie"),
                "{w}"
            );
            assert!(!w.contains("hunter2"), "{w}");
        }
        // Without a configuration file too.
        let argv: Vec<OsString> = ["latarisd", "--rpcuser", "a", "--rpcpassword", "pw"]
            .iter()
            .map(OsString::from)
            .collect();
        assert_eq!(
            merge(&Args::command(), argv, None).unwrap().warnings.len(),
            1
        );
        // The file's password (mode 0600) and the environment's are not on the command line.
        let m = merge_with("rpcuser = \"a\"\nrpcpassword = \"pw\"\n", 0o600, &[]).unwrap();
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        assert!(
            m.argv.iter().any(|a| a == "--rpcpassword=pw"),
            "the file's setting is merged"
        );
        let m = merge_with("", 0o600, &["--rpcuser", "a"]).unwrap();
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_credentials_others_can_read_is_warned_about() {
        // Review finding L21. The file is this test's own, so a group that may read it is warned
        // about too (chmod 600 fixes it); another user's file only its group reads is not
        // (ltr_rpc::credentials' tests: the deploy kit's root:lataris 0640).
        let salt = "000102030405060708090a0b0c0d0e0f";
        let mac = "104a98568e7997b3067cfbf054f4910aaed137a257c3e4c16cac96f437b91abc";
        let auth = format!("rpcauth = [\"explorer:read:{salt}${mac}\"]\n");
        let password = "rpcuser = \"a\"\nrpcpassword = \"hunter2\"\n";
        for (file, mode, warned) in [
            (password, 0o644, Some("every user")),
            (password, 0o640, Some("the file's group")),
            (password, 0o600, None),
            (password, 0o400, None),
            (auth.as_str(), 0o604, Some("every user")),
            (auth.as_str(), 0o640, Some("the file's group")),
            (auth.as_str(), 0o600, None),
            ("maxconnections = 40\n", 0o644, None),
        ] {
            let m = merge_with(file, mode, &[]).unwrap();
            assert_eq!(
                m.warnings.len(),
                usize::from(warned.is_some()),
                "{mode:o} {file}"
            );
            if let (Some(w), Some(who)) = (m.warnings.first(), warned) {
                assert!(w.contains(FILE_NAME) && w.contains(who), "{w}");
                assert!(w.contains("chmod 600"), "{w}");
                assert!(!w.contains("hunter2") && !w.contains(mac), "{w}");
            }
        }
    }

    #[test]
    fn a_parse_error_names_the_line_and_setting_but_never_the_value() {
        // Review finding L21: the TOML parser quotes the line it stopped on.
        let e = parse(
            "network = \"regtest\"\nrpcuser = \"a\"\nrpcpassword = \"hunter2-secret\n",
            &[],
        )
        .unwrap_err();
        assert!(!e.contains("hunter2"), "{e}");
        assert!(e.contains("line 3"), "{e}");
        assert!(e.contains("in the setting `rpcpassword`"), "{e}");
        let e = parse("rpcpassword = \"hunter2\" \"x\"\n", &[]).unwrap_err();
        assert!(!e.contains("hunter2"), "{e}");
        assert!(e.contains("line 1") && e.contains("`rpcpassword`"), "{e}");
        // A line that is not a setting's (here the inside of a string) is named by number only.
        let e = parse("rpcpassword = \"\"\"\nhunter2 = 5", &[]).unwrap_err();
        assert!(!e.contains("hunter2"), "{e}");
        assert!(e.contains("TOML parse error at line"), "{e}");
    }
}
