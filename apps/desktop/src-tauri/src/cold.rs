//! The offline signer ([`Mode::Cold`](crate::config::Mode::Cold)): no node, no wallet service, no
//! network. `ltr-wallet-cli` reviews and signs PSLTs from the wallet directory itself, with the
//! commands of [`args::cold_args`] only, each reading its input on standard input. None of them
//! connects anywhere: they take no address or port, and `call` (the one command that reaches a
//! wallet service) is never used.
//!
//! The review is the signer's own: `decode` judges each output by this wallet's keys (`mine`:
//! `receive`, `change`, or none for a payment out), and `sign` reviews again and refuses an output
//! labelled change that does not pay this wallet, or a fee above the limits, before it signs.

#[cfg(unix)]
use std::fs;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::args::{self, ColdOp};
use crate::config::Settings;
use crate::process;

/// The most PSLT (or frame) text accepted: 1 MiB, as the wallet's own transport limit, plus room
/// for the base64 or frame encoding.
pub const MAX_INPUT: usize = 2 << 20;
/// The most output read from `ltr-wallet-cli`.
const MAX_OUTPUT: u64 = 8 << 20;
/// How long one `ltr-wallet-cli` run may take (signing unlocks the wallet: Argon2id).
pub const CLI_TIMEOUT: Duration = Duration::from_secs(120);
/// The first part of an animated-QR frame (SPEC [WAL-10]).
const FRAME_PREFIX: &str = "LTRP/";

/// An PSLT read in, with the signer's review of it.
#[derive(Clone, Debug, Serialize)]
pub struct Imported {
    /// The PSLT in base64.
    pub pslt: String,
    /// `ltr-wallet-cli decode`: what it spends and pays, each output judged by this wallet's keys.
    pub review: Value,
}

/// A signed PSLT.
#[derive(Clone, Debug, Serialize)]
pub struct Signed {
    /// The PSLT in base64, with this wallet's signatures.
    pub pslt: String,
    /// What `ltr-wallet-cli` said last (`Signed 1 input(s); complete.`).
    pub note: String,
}

/// What a run of `ltr-wallet-cli` wrote.
struct Output {
    stdout: String,
    stderr: String,
}

fn read_all(r: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.take(MAX_OUTPUT).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    })
}

/// The reason a failed run gives: its last line on standard error, without the program's name.
fn failure(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("ltr-wallet-cli failed without saying why");
    line.strip_prefix("ltr-wallet-cli: ")
        .unwrap_or(line)
        .to_owned()
}

/// Run `ltr-wallet-cli` for `op` with `input` on standard input. The password, for signing only,
/// goes in `LTR_WALLET_PASSWORD` (never on the command line); the app's other `LTR_*` variables do
/// not reach it.
fn run(
    cli: &Path,
    s: &Settings,
    op: ColdOp,
    input: &str,
    password: Option<&str>,
    timeout: Duration,
) -> Result<Output, String> {
    if input.len() > MAX_INPUT {
        return Err(format!("more than {MAX_INPUT} bytes: not an PSLT"));
    }
    let mut cmd = Command::new(cli);
    cmd.args(args::cold_args(s, op))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);
    // Its own process group, and no console window flashing up for each run.
    #[cfg(windows)]
    cmd.creation_flags(process::win::creation_flags());
    process::clean_env(&mut cmd);
    if let Some(p) = password {
        cmd.env("LTR_WALLET_PASSWORD", p);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
    let out = child.stdout.take().map(read_all);
    let err = child.stderr.take().map(read_all);
    if let Some(mut stdin) = child.stdin.take() {
        // A program that stops reading early is reported by its exit status, not here.
        let _ = stdin.write_all(input.as_bytes());
    }
    let end = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{} took longer than {} s and was stopped",
                    cli.display(),
                    timeout.as_secs()
                ));
            }
            Err(e) => return Err(format!("cannot wait for {}: {e}", cli.display())),
        }
    };
    let stdout = out.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err.and_then(|h| h.join().ok()).unwrap_or_default();
    if status.success() {
        Ok(Output { stdout, stderr })
    } else {
        Err(failure(&stderr))
    }
}

/// Whether `text` holds animated-QR frames (one per line) rather than an PSLT in base64.
pub fn is_frames(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.starts_with(FRAME_PREFIX))
}

/// Whether `text` could be an PSLT in base64 (the program checks the rest).
fn looks_base64(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_INPUT
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

/// Read an PSLT (base64, or the frames of an animated QR code, one per line) and review it.
pub fn import(cli: &Path, s: &Settings, text: &str) -> Result<Imported, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("nothing to read: paste an PSLT or choose its file".to_owned());
    }
    let pslt = if is_frames(text) {
        run(cli, s, ColdOp::FramesDecode, text, None, CLI_TIMEOUT)?
            .stdout
            .trim()
            .to_owned()
    } else {
        text.to_owned()
    };
    if !looks_base64(&pslt) {
        return Err(
            "this is not an PSLT in base64, nor the frames of an animated QR code".to_owned(),
        );
    }
    let out = run(cli, s, ColdOp::Decode, &pslt, None, CLI_TIMEOUT)?;
    let review = serde_json::from_str(&out.stdout)
        .map_err(|e| format!("ltr-wallet-cli decode printed something unexpected: {e}"))?;
    Ok(Imported { pslt, review })
}

/// Sign `pslt` with the wallet's keys, unlocked with `password`.
pub fn sign(cli: &Path, s: &Settings, pslt: &str, password: &str) -> Result<Signed, String> {
    if password.is_empty() {
        return Err("enter the wallet’s password".to_owned());
    }
    if !looks_base64(pslt.trim()) {
        return Err("not an PSLT in base64".to_owned());
    }
    let out = run(
        cli,
        s,
        ColdOp::Sign,
        pslt.trim(),
        Some(password),
        CLI_TIMEOUT,
    )?;
    let signed = out.stdout.trim().to_owned();
    if !looks_base64(&signed) {
        return Err("ltr-wallet-cli sign printed something unexpected".to_owned());
    }
    Ok(Signed {
        pslt: signed,
        note: failure(&out.stderr),
    })
}

/// The frames of an animated QR code for `pslt`.
pub fn frames(cli: &Path, s: &Settings, pslt: &str) -> Result<Vec<String>, String> {
    if !looks_base64(pslt.trim()) {
        return Err("not an PSLT in base64".to_owned());
    }
    let out = run(cli, s, ColdOp::FramesEncode, pslt.trim(), None, CLI_TIMEOUT)?;
    let list: Vec<String> = out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(FRAME_PREFIX))
        .map(str::to_owned)
        .collect();
    if list.is_empty() {
        return Err("ltr-wallet-cli frames encode printed no frames".to_owned());
    }
    Ok(list)
}

/// Save a signed PSLT as `<datadir>/<network>/signed/signed-<time>.pslt` (directory mode 0700, file
/// mode 0600, never over an existing file; on Windows owner-only ACLs), for copying to the online
/// computer.
pub fn save(s: &Settings, pslt: &str, now_secs: u64) -> Result<PathBuf, String> {
    let pslt = pslt.trim();
    if !looks_base64(pslt) {
        return Err("not an PSLT in base64".to_owned());
    }
    let dir = s.signed_dir();
    #[cfg(unix)]
    let made = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir);
    #[cfg(windows)]
    let made = ltr_windows::private::create_dir_all(&dir);
    made.map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    for n in 0..100_u32 {
        let name = if n == 0 {
            format!("signed-{now_secs}.pslt")
        } else {
            format!("signed-{now_secs}-{n}.pslt")
        };
        let path = dir.join(name);
        #[cfg(unix)]
        let opened = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path);
        #[cfg(windows)]
        let opened = ltr_windows::private::create_file(&path, ltr_windows::private::Create::New);
        match opened {
            Ok(mut f) => {
                f.write_all(pslt.as_bytes())
                    .and_then(|()| f.write_all(b"\n"))
                    .and_then(|()| f.sync_all())
                    .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("cannot create {}: {e}", path.display())),
        }
    }
    Err(format!(
        "too many signed PSLTs in {} this second",
        dir.display()
    ))
}

// The fake ltr-wallet-cli is a shell script: these tests run on unix.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::config::Mode;
    use crate::testutil::{TempDir, write_program};
    use std::os::unix::fs::PermissionsExt;

    /// A fake `ltr-wallet-cli`: it records its arguments and the password it was given, and
    /// answers as the real one does (`$5` is the command after `--network n --walletdir d`).
    const FAKE: &str = r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$@" > "$here/args"
printf '%s' "${LTR_WALLET_PASSWORD-unset}" > "$here/pw"
input=$(cat)
case "$5" in
  decode)
    [ "$input" = "bad" ] && { echo "ltr-wallet-cli: not an PSLT" >&2; exit 1; }
    printf '{"txid":"t1","outputs":[{"address":"a","mine":"change"},{"address":"b","mine":null}],"input":"%s"}\n' "$input" ;;
  sign)
    [ "$LTR_WALLET_PASSWORD" = "right pw" ] || { echo "ltr-wallet-cli: wrong password" >&2; exit 1; }
    echo "Signing: ..." >&2
    echo "Signed 1 input(s); complete." >&2
    printf 'c2lnbmVk%s\n' "$input" ;;
  frames)
    if [ "$6" = encode ]; then printf 'LTRP/1/2/AAAAAAAA/X\nLTRP/2/2/AAAAAAAA/Y\n'
    else printf 'cHNsdA==\n'; fi ;;
esac
"#;

    fn fixture() -> (TempDir, PathBuf, Settings) {
        let dir = TempDir::new("cold");
        let cli = dir.path().join("ltr-wallet-cli");
        write_program(&cli, FAKE);
        let s = Settings {
            mode: Mode::Cold,
            ..Settings::defaults(&dir.path().join("home"))
        };
        (dir, cli, s)
    }

    fn recorded(dir: &TempDir, name: &str) -> String {
        fs::read_to_string(dir.path().join(name)).unwrap()
    }

    #[test]
    fn an_imported_pslt_is_reviewed_by_the_signer_itself() {
        let (dir, cli, s) = fixture();
        let got = import(&cli, &s, "  cHNsdA==\n").unwrap();
        assert_eq!(got.pslt, "cHNsdA==");
        assert_eq!(got.review["outputs"][0]["mine"], "change");
        assert_eq!(
            got.review["input"], "cHNsdA==",
            "the PSLT went in on standard input"
        );
        let args = recorded(&dir, "args");
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "--network",
                "devnet",
                "--walletdir",
                &*s.wallet_dir().to_string_lossy(),
                "decode",
                "-"
            ]
        );
        assert_eq!(recorded(&dir, "pw"), "unset", "decoding needs no password");
        assert_eq!(import(&cli, &s, "bad").unwrap_err(), "not an PSLT");
        assert!(import(&cli, &s, "not base64!").is_err());
        assert!(import(&cli, &s, "   ").is_err());
        assert!(import(&cli, &s, &"A".repeat(MAX_INPUT + 1)).is_err());
    }

    #[test]
    fn frames_of_an_animated_qr_code_are_joined_first() {
        let (dir, cli, s) = fixture();
        let text = "LTRP/2/2/AAAAAAAA/Y\nLTRP/1/2/AAAAAAAA/X\n";
        assert!(is_frames(text) && !is_frames("cHNsdA=="));
        let got = import(&cli, &s, text).unwrap();
        assert_eq!(got.pslt, "cHNsdA==");
        assert!(recorded(&dir, "args").contains("decode"));
        assert_eq!(
            frames(&cli, &s, "cHNsdA==").unwrap(),
            ["LTRP/1/2/AAAAAAAA/X", "LTRP/2/2/AAAAAAAA/Y"]
        );
        assert!(recorded(&dir, "args").ends_with("frames\nencode\n-\n"));
    }

    #[test]
    fn the_password_goes_in_the_environment_never_the_command_line() {
        let (dir, cli, s) = fixture();
        let signed = sign(&cli, &s, "cHNsdA==", "right pw").unwrap();
        assert_eq!(signed.pslt, "c2lnbmVkcHNsdA==");
        assert_eq!(signed.note, "Signed 1 input(s); complete.");
        assert_eq!(recorded(&dir, "pw"), "right pw");
        assert!(!recorded(&dir, "args").contains("right pw"));
        assert!(recorded(&dir, "args").ends_with("sign\n-\n--yes\n"));
        assert_eq!(
            sign(&cli, &s, "cHNsdA==", "wrong").unwrap_err(),
            "wrong password"
        );
        assert!(sign(&cli, &s, "cHNsdA==", "").is_err());
        // The next run of another command gets no password.
        import(&cli, &s, "cHNsdA==").unwrap();
        assert_eq!(recorded(&dir, "pw"), "unset");
    }

    #[test]
    fn a_program_that_hangs_is_stopped_and_a_missing_one_reported() {
        let (_dir, cli, s) = fixture();
        let script = cli.with_file_name("hang");
        write_program(&script, "#!/bin/sh\nsleep 30\n");
        let start = Instant::now();
        let err = run(
            &script,
            &s,
            ColdOp::Decode,
            "",
            None,
            Duration::from_millis(300),
        )
        .err()
        .unwrap_or_default();
        assert!(err.contains("was stopped"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10));
        let err = run(
            &cli.with_file_name("missing"),
            &s,
            ColdOp::Decode,
            "",
            None,
            CLI_TIMEOUT,
        )
        .err()
        .unwrap_or_default();
        assert!(err.contains("cannot run"), "{err}");
    }

    #[test]
    fn a_signed_pslt_is_saved_privately_and_never_over_another() {
        let (dir, _cli, s) = fixture();
        fs::create_dir_all(&s.datadir).unwrap();
        let a = save(&s, "c2lnbmVk\n", 1_800_000_000).unwrap();
        let b = save(&s, "c2lnbmVk", 1_800_000_000).unwrap();
        assert_ne!(a, b);
        assert_eq!(a, s.signed_dir().join("signed-1800000000.pslt"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "c2lnbmVk\n");
        assert_eq!(
            fs::metadata(&a).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(s.signed_dir()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(save(&s, "../../etc/passwd", 1).is_err());
        drop(dir);
    }
}
