//! Start-up checks of how the RPC credentials are given, for the daemon to run before it serves
//! anything: an empty `--rpcpassword` is refused, a password on the command line (which every
//! local user can read in the process list) is warned about, a configuration file that holds
//! credentials and is readable by other users is warned about, and a configuration file's parse
//! error is shown without the file's own text (which can hold a password).

use std::ffi::OsStr;
use std::path::Path;

/// The flag of the administrator's fixed password.
pub const RPCPASSWORD_FLAG: &str = "--rpcpassword";

/// Refuse an `--rpcpassword` nobody should sign in with: empty, or only white space.
pub fn check_rpcpassword(password: &str) -> Result<(), String> {
    if password.trim().is_empty() {
        return Err(format!(
            "{RPCPASSWORD_FLAG} is empty: give a password (for example 32 random bytes in hex), \
             or leave out --rpcuser and {RPCPASSWORD_FLAG} to use the cookie file"
        ));
    }
    Ok(())
}

/// A warning when the command line `args` (the process's own, before a configuration file is
/// merged in) carries `--rpcpassword`, as `--rpcpassword=<p>` or `--rpcpassword <p>`: every
/// local user can read a process's command line.
pub fn command_line_password_warning<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let prefix = format!("{RPCPASSWORD_FLAG}=");
    let given = args.into_iter().any(|a| {
        let a = a.as_ref().to_string_lossy();
        a == RPCPASSWORD_FLAG || a.starts_with(&prefix)
    });
    given.then(|| {
        format!(
            "{RPCPASSWORD_FLAG} is on the command line, where every user of this machine can read \
             it: put rpcpassword in the configuration file (mode 0600), the LTR_RPCPASSWORD \
             environment variable, or use the cookie file or --rpcauth users instead"
        )
    })
}

/// Whether a configuration file's `text` sets `rpcpassword` or `rpcauth` (at the top or in a
/// network's section).
pub fn holds_credentials(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        ["rpcpassword", "rpcauth"].iter().any(|key| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        })
    })
}

/// A warning when the configuration file at `path`, whose contents are `text`, holds RPC
/// credentials ([`holds_credentials`]) and users who need not may read it: on unix by its mode
/// (see [`mode_warning`]), on Windows by its ACL (`Everyone`, `Authenticated Users` or `Users`
/// may read it). `None` when it cannot be told, and on other systems.
pub fn config_file_warning(path: &Path, text: &str) -> Option<String> {
    if !holds_credentials(text) {
        return None;
    }
    file_access_warning(path)
}

#[cfg(unix)]
fn file_access_warning(path: &Path) -> Option<String> {
    let (mode, own) = file_mode_and_owner(path)?;
    mode_warning(path, mode, own)
}

#[cfg(windows)]
fn file_access_warning(path: &Path) -> Option<String> {
    ltr_windows::private::readable_by_others(path)
        .ok()?
        .then(|| acl_warning(path))
}

#[cfg(not(any(unix, windows)))]
fn file_access_warning(_path: &Path) -> Option<String> {
    None
}

/// The warning for a credentials file whose ACL lets other users read it: the fix gives the file
/// to the user running the node alone, as mode 0600 does on unix.
#[cfg(any(windows, test))]
fn acl_warning(path: &Path) -> String {
    format!(
        "{} holds RPC credentials and other users of this machine may read it: icacls \"{}\" \
         /inheritance:r /grant:r \"%USERNAME%:F\"",
        path.display(),
        path.display()
    )
}

/// The warning for a credentials file of Unix `mode`, `own`ed by the user running the node or not:
/// every user may read it (o+r), or it is the running user's own and its group may read it (that
/// user can make it 0600). A file of another user (root, as the deploy kit writes it) that only its
/// group reads is how a service is given its settings: no warning. The advice is the one that fits:
/// `chmod 600` for the running user's own file, else `chmod o-r`.
#[cfg(any(unix, test))]
fn mode_warning(path: &Path, mode: u32, own: bool) -> Option<String> {
    let others = mode & 0o004 != 0;
    let group = mode & 0o040 != 0;
    let fix = if own && (others || group) {
        "chmod 600"
    } else if others {
        "chmod o-r"
    } else {
        return None;
    };
    let who = if others {
        "every user of this machine"
    } else {
        "the file's group"
    };
    Some(format!(
        "{} holds RPC credentials and {who} may read it (mode {:04o}): {fix} {}",
        path.display(),
        mode & 0o7777,
        path.display()
    ))
}

/// The file's mode, and whether the user running this process (its effective user) owns it.
#[cfg(unix)]
fn file_mode_and_owner(path: &Path) -> Option<(u32, bool)> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let m = std::fs::metadata(path).ok()?;
    Some((
        m.permissions().mode(),
        m.uid() == rustix::process::geteuid().as_raw(),
    ))
}

/// A configuration file's error `message` without the file's own text: the lines a parser
/// quotes from the file (`12 | rpcpassword = "…`) are replaced, and so is every double-quoted
/// string, either of which can hold a password. Line and column numbers and the parser's
/// explanation stay.
pub fn redact_config_error(message: &str) -> String {
    let mut out = Vec::new();
    for line in message.lines() {
        let trimmed = line.trim_start();
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        let quotes_file = digits > 0
            && trimmed
                .get(digits..)
                .is_some_and(|rest| rest.trim_start().starts_with('|'));
        if quotes_file {
            let number = trimmed.get(..digits).unwrap_or_default();
            out.push(format!(
                "{number} | (the line is not shown: it may hold a secret)"
            ));
        } else if trimmed.starts_with('|') {
            // The gutter and the caret under the quoted line: nothing of the file.
            out.push(line.to_owned());
        } else {
            out.push(redact_quoted(line));
        }
    }
    out.join("\n")
}

/// `line` with the text of every `"…"` replaced.
fn redact_quoted(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut inside = false;
    for c in line.chars() {
        if c == '"' {
            if inside {
                out.push_str("…\"");
            } else {
                out.push('"');
            }
            inside = !inside;
        } else if !inside {
            out.push(c);
        }
    }
    if inside {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn an_empty_password_is_refused() {
        assert!(check_rpcpassword("").is_err());
        assert!(check_rpcpassword("  \t").is_err());
        assert!(check_rpcpassword("correct horse").is_ok());
    }

    #[test]
    fn a_password_on_the_command_line_is_warned_about() {
        for args in [
            vec!["latarisd", "--rpcuser", "a", "--rpcpassword", "pw"],
            vec!["latarisd", "--rpcpassword=pw"],
        ] {
            let w = command_line_password_warning(&args).unwrap();
            assert!(w.contains("--rpcpassword"), "{w}");
            assert!(!w.contains("pw "), "the warning never repeats the password");
        }
        assert_eq!(
            command_line_password_warning(["latarisd", "--rpcuser=a", "--rpcpasswordx"]),
            None
        );
        assert_eq!(command_line_password_warning(["latarisd"]), None);
    }

    #[test]
    fn credentials_in_the_file_are_recognised() {
        assert!(holds_credentials("rpcpassword = \"x\"\n"));
        assert!(holds_credentials(
            "[testnet]\n  rpcauth=[\"a:read:00$00\"]\n"
        ));
        assert!(!holds_credentials(
            "rpcuser = \"a\"\n# rpcpassword is not set\n"
        ));
        assert!(!holds_credentials("rpcpasswordfile = \"x\"\n"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_credentials_others_can_read_is_warned_about() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lataris.toml");
        let text = "rpcauth = [\"explorer:read:00$00\"]\n";
        std::fs::write(&path, text).unwrap();
        // The file is this test's own: group or other readers are warned about, with chmod 600.
        for (mode, warned) in [(0o600, false), (0o640, true), (0o644, true), (0o400, false)] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let w = config_file_warning(&path, text);
            assert_eq!(w.is_some(), warned, "{mode:o}: {w:?}");
            if let Some(w) = w {
                assert!(w.contains("chmod 600"), "{w}");
            }
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(config_file_warning(&path, "network = \"testnet\"\n"), None);
    }

    #[test]
    fn the_windows_warning_names_the_file_and_the_fix() {
        let w = acl_warning(Path::new(r"C:\ProgramData\Lataris\lataris.toml"));
        assert!(
            w.starts_with(r"C:\ProgramData\Lataris\lataris.toml holds RPC credentials"),
            "{w}"
        );
        assert!(w.contains("other users of this machine may read it"), "{w}");
        assert!(
            w.ends_with(r#"icacls "C:\ProgramData\Lataris\lataris.toml" /inheritance:r /grant:r "%USERNAME%:F""#),
            "{w}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_file_with_credentials_others_can_read_is_warned_about_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lataris.toml");
        let text = "rpcauth = [\"explorer:read:00$00\"]\n";
        drop(ltr_windows::private::create_file(&path, ltr_windows::private::Create::New).unwrap());
        std::fs::write(&path, text).unwrap();
        // Owner-only: no warning.
        assert_eq!(config_file_warning(&path, text), None);
        // Everyone may read it: warned, with the fix; and not when the file holds no credentials.
        let granted = std::process::Command::new("icacls")
            .arg(&path)
            .args(["/grant", "*S-1-1-0:R"])
            .output()
            .unwrap();
        assert!(granted.status.success(), "{granted:?}");
        let w = config_file_warning(&path, text).unwrap();
        assert!(w.contains("icacls"), "{w}");
        assert_eq!(config_file_warning(&path, "network = \"testnet\"\n"), None);
        // Restricted again: quiet.
        ltr_windows::private::restrict(&path).unwrap();
        assert_eq!(config_file_warning(&path, text), None);
    }

    #[test]
    fn another_users_file_only_its_group_reads_is_not_warned_about() {
        // Review finding L21: the deploy kit's root:lataris 0640 file is how the node reads its
        // settings; a file every user reads is warned about whoever owns it.
        let path = Path::new("/etc/lataris/lataris.toml");
        for (mode, own, advice) in [
            (0o640, false, None),
            (0o600, false, None),
            (0o440, false, None),
            (
                0o644,
                false,
                Some("every user of this machine may read it (mode 0644): chmod o-r"),
            ),
            (0o604, false, Some("chmod o-r")),
            (
                0o640,
                true,
                Some("the file's group may read it (mode 0640): chmod 600"),
            ),
            (
                0o644,
                true,
                Some("every user of this machine may read it (mode 0644): chmod 600"),
            ),
            (0o600, true, None),
            (0o100_640, false, None),
        ] {
            let w = mode_warning(path, mode, own);
            match advice {
                None => assert_eq!(w, None, "{mode:o} own={own}"),
                Some(a) => {
                    let w = w.unwrap();
                    assert!(w.contains(a), "{mode:o} own={own}: {w}");
                    assert!(w.ends_with("/etc/lataris/lataris.toml"), "{w}");
                }
            }
        }
    }

    #[test]
    fn a_parse_error_never_shows_the_files_text() {
        // The form of the TOML parser's messages.
        let message = "/etc/lataris/lataris.toml: TOML parse error at line 3, column 15\n  |\n\
                       3 | rpcpassword = \"hunter2-secret\n  |               ^\n\
                       invalid basic string, expected `\"`";
        let shown = redact_config_error(message);
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("line 3, column 15"), "{shown}");
        assert!(shown.contains("invalid basic string"), "{shown}");
        assert!(shown.contains("3 | (the line is not shown"), "{shown}");
        let typed = redact_config_error("invalid type: string \"hunter2\", expected an integer");
        assert!(!typed.contains("hunter2"), "{typed}");
        assert!(typed.contains("expected an integer"), "{typed}");
    }
}
