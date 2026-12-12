//! The child processes: start them so they cannot outlive the app, keep their output, and stop
//! them in order (RPC `stop`, then wait, then SIGTERM, then SIGKILL by PID).
//!
//! What keeps a child from outliving the app, however the app ends:
//! - Linux: `PR_SET_PDEATHSIG` (SIGTERM when the thread that started it ends).
//! - Windows: the app's job object, which the system closes, ending the children, when the app
//!   ends; and Ctrl-Break stands in for SIGTERM, `TerminateProcess` for SIGKILL.
//! - macOS (and other unix systems): an exit watch, a small shell that sends the child SIGTERM when
//!   the app's end of a pipe closes ([`exit_watch`]).

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// What the stop sequence's second step is called in the log.
#[cfg(unix)]
pub const TERM: &str = "SIGTERM";
/// What the stop sequence's second step is called in the log.
#[cfg(windows)]
pub const TERM: &str = "Ctrl-Break";

/// Lines kept in memory, across all sources.
pub const LOG_CAPACITY: usize = 5_000;
/// The longest line kept (a longer one is cut).
const MAX_LINE: usize = 4_096;

/// Where a log line came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The desktop app itself.
    App,
    /// latarisd.
    Node,
    /// ltr-walletd.
    Wallet,
    /// ltr-miner ("Mine testnet coins").
    Miner,
}

/// One line of output.
#[derive(Clone, Debug, Serialize)]
pub struct LogLine {
    /// Increasing number, for reading only new lines.
    pub seq: u64,
    /// Unix time in milliseconds.
    pub at_ms: u64,
    /// Who wrote it.
    pub source: Source,
    /// The text.
    pub text: String,
}

/// Where every line is also written (the log file on disk, [`crate::applog`]).
pub trait LogSink: Send + std::fmt::Debug {
    /// Write one line. A sink that cannot write drops the line: it must never stop the app.
    fn write(&mut self, line: &LogLine);
}

/// The last [`LOG_CAPACITY`] lines of output.
#[derive(Debug, Default)]
pub struct Logs {
    inner: Mutex<(u64, VecDeque<LogLine>)>,
    sink: Mutex<Option<Box<dyn LogSink>>>,
}

impl Logs {
    /// An empty log.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Also write every line from now on to `sink`.
    pub fn set_sink(&self, sink: Box<dyn LogSink>) {
        *self.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    /// Add a line.
    pub fn push(&self, source: Source, text: &str) {
        let mut text = text.trim_end().to_owned();
        if text.len() > MAX_LINE {
            let mut cut = MAX_LINE;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
        }
        let at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        g.0 += 1;
        let seq = g.0;
        if g.1.len() >= LOG_CAPACITY {
            g.1.pop_front();
        }
        let line = LogLine {
            seq,
            at_ms,
            source,
            text,
        };
        g.1.push_back(line.clone());
        drop(g);
        if let Some(sink) = self
            .sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            sink.write(&line);
        }
    }

    /// Lines after `seq`, at most `max`, oldest first (the newest `max` if more are waiting).
    pub fn after(&self, seq: u64, max: usize) -> Vec<LogLine> {
        let g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let newer: Vec<&LogLine> = g.1.iter().filter(|l| l.seq > seq).collect();
        let skip = newer.len().saturating_sub(max);
        newer.into_iter().skip(skip).cloned().collect()
    }

    /// The last `n` lines of one source, as text.
    pub fn tail(&self, source: Source, n: usize) -> Vec<String> {
        let g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut v: Vec<String> =
            g.1.iter()
                .rev()
                .filter(|l| l.source == source)
                .take(n)
                .map(|l| l.text.clone())
                .collect();
        v.reverse();
        v
    }
}

/// Read `r` line by line into `logs`.
fn pump(r: impl Read + Send + 'static, source: Source, logs: Arc<Logs>) {
    let reader_logs = Arc::clone(&logs);
    let spawned = thread::Builder::new()
        .name(format!("{source:?}-output").to_lowercase())
        .spawn(move || {
            let mut r = BufReader::new(r);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => reader_logs.push(source, &String::from_utf8_lossy(&buf)),
                }
            }
        });
    if let Err(e) = spawned {
        logs.push(
            Source::App,
            &format!("cannot read the output of {source:?}: {e}"),
        );
    }
}

/// A started child.
#[derive(Debug)]
pub struct Proc {
    /// Its name, for messages.
    pub name: &'static str,
    child: Child,
    exit: Option<ExitStatus>,
    /// Sends the child SIGTERM if the app ends first (no `PR_SET_PDEATHSIG` here).
    #[cfg(all(unix, not(target_os = "linux")))]
    watch: Option<exit_watch::ExitWatch>,
}

/// The `LTR_*` names among `names`: variables the children must not inherit from the app.
fn ltr_vars(names: impl Iterator<Item = OsString>) -> Vec<OsString> {
    names
        .filter(|k| k.to_string_lossy().starts_with("LTR_"))
        .collect()
}

/// Remove the app's own `LTR_*` variables from `cmd`'s environment.
pub fn clean_env(cmd: &mut Command) {
    for k in ltr_vars(std::env::vars_os().map(|(k, _)| k)) {
        cmd.env_remove(k);
    }
}

impl Proc {
    /// Start `program` with `args`; its stdout and stderr go to `logs` as `source`.
    ///
    /// The child gets its own process group (a Ctrl-C in the app's terminal is the app's to handle)
    /// and, on Linux, SIGTERM when the thread that started it ends, so it cannot outlive a killed
    /// app. Start children from a thread that lives as long as the app (the supervisor's). On
    /// Windows it starts suspended, joins the app's job, then runs, without a console window; on
    /// macOS an exit watch starts with it (see the module's notes).
    pub fn spawn(
        name: &'static str,
        program: &Path,
        args: &[impl AsRef<OsStr>],
        source: Source,
        logs: &Arc<Logs>,
    ) -> io::Result<Self> {
        Self::spawn_with_env(name, program, args, &[], source, logs)
    }

    /// [`Proc::spawn`], with `env` set in the child's environment (after the app's own `LTR_*`
    /// variables are removed): for a secret that must not be on the command line.
    pub fn spawn_with_env(
        name: &'static str,
        program: &Path,
        args: &[impl AsRef<OsStr>],
        env: &[(&str, String)],
        source: Source,
        logs: &Arc<Logs>,
    ) -> io::Result<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(win::creation_flags() | ltr_windows::process::CREATE_SUSPENDED);
        clean_env(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        #[cfg(unix)]
        set_parent_death_signal(&mut cmd);
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        win::adopt(&mut child)?;
        #[cfg(all(unix, not(target_os = "linux")))]
        let watch = match exit_watch::ExitWatch::start(child.id()) {
            Ok(w) => Some(w),
            Err(e) => {
                // As on Linux, where a failed prctl fails the start: no child without its watch.
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        if let Some(out) = child.stdout.take() {
            pump(out, source, Arc::clone(logs));
        }
        if let Some(err) = child.stderr.take() {
            pump(err, source, Arc::clone(logs));
        }
        Ok(Self {
            name,
            child,
            exit: None,
            #[cfg(all(unix, not(target_os = "linux")))]
            watch,
        })
    }

    /// The process id.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The exit status, if it has exited (reaping it).
    pub fn exited(&mut self) -> Option<ExitStatus> {
        if self.exit.is_none() {
            self.exit = self.child.try_wait().ok().flatten();
            #[cfg(all(unix, not(target_os = "linux")))]
            if self.exit.is_some() {
                self.retire_watch();
            }
        }
        self.exit
    }

    /// The child is reaped: stop its exit watch before its PID can be given to another process.
    #[cfg(all(unix, not(target_os = "linux")))]
    fn retire_watch(&mut self) {
        if let Some(w) = self.watch.take() {
            w.retire();
        }
    }

    /// Wait up to `limit` for the exit.
    pub fn wait_for(&mut self, limit: Duration) -> Option<ExitStatus> {
        let end = Instant::now() + limit;
        loop {
            if let Some(s) = self.exited() {
                return Some(s);
            }
            if Instant::now() >= end {
                return None;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    /// Send SIGTERM to the child (on Windows, Ctrl-Break to its process group). Whether the signal
    /// was sent: on Windows it cannot be when the child has no console this process can reach, and
    /// then waiting for it to act on it is pointless.
    pub fn terminate(&mut self) -> bool {
        if self.exited().is_some() {
            return true;
        }
        #[cfg(unix)]
        {
            signal(self.pid(), libc::SIGTERM, false);
            true
        }
        // Best effort, as a signal is: if it cannot be sent, the stop goes on to the kill.
        #[cfg(windows)]
        {
            ltr_windows::process::send_ctrl_break(self.pid()).is_ok()
        }
    }

    /// Send SIGKILL to the child's process group and reap it (on Windows, `TerminateProcess` the
    /// child).
    pub fn kill(&mut self) -> Option<ExitStatus> {
        if self.exited().is_none() {
            #[cfg(unix)]
            signal(self.pid(), libc::SIGKILL, true);
            #[cfg(windows)]
            let _ = self.child.kill();
            self.exit = self.child.wait().ok();
            #[cfg(all(unix, not(target_os = "linux")))]
            self.retire_watch();
        }
        self.exit
    }
}

impl Drop for Proc {
    /// Never leave a child behind: a `Proc` dropped while running is killed.
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn signal(pid: u32, sig: libc::c_int, group: bool) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pid <= 0 {
        return;
    }
    let target = if group { -pid } else { pid };
    // SAFETY: kill(2) with a PID this process started and has not reaped (so it cannot have been
    // reused) or, for SIGKILL, that PID's own process group (created by `process_group(0)`).
    unsafe {
        libc::kill(target, sig);
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn set_parent_death_signal(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: runs in the child between fork and exec and calls only async-signal-safe
        // functions (prctl, getppid).
        unsafe {
            let parent = libc::getpid();
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // The parent may have died before prctl: then nobody would ever signal us.
                if libc::getppid() != parent {
                    return Err(io::Error::other(
                        "the app exited while starting this program",
                    ));
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

/// Windows: the app's job object and the children's creation flags.
#[cfg(windows)]
pub(crate) mod win {
    use std::io;
    use std::process::Child;
    use std::sync::OnceLock;

    use ltr_windows::process::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, Job, has_console};

    /// The flags every child starts with: its own process group (Ctrl-Break reaches it alone, and
    /// a Ctrl-C in the app's console is the app's), and no console window, except that a
    /// development build's children share the app's console (so Ctrl-Break reaches them).
    pub(crate) fn creation_flags() -> u32 {
        if has_console() {
            CREATE_NEW_PROCESS_GROUP
        } else {
            CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        }
    }

    /// The app's job. Nothing else holds its handle, so the system closes it when the app ends,
    /// however it ends, and ends every child in it.
    fn job() -> io::Result<&'static Job> {
        static JOB: OnceLock<Job> = OnceLock::new();
        if let Some(j) = JOB.get() {
            return Ok(j);
        }
        let j = Job::kill_on_close()?;
        Ok(JOB.get_or_init(|| j))
    }

    /// Put `child` (started suspended) in the app's job and let it run. If that fails the child is
    /// killed: no child runs outside the job (as on Linux, where a failed prctl fails the start).
    pub(crate) fn adopt(child: &mut Child) -> io::Result<()> {
        let r = job().and_then(|j| j.adopt(child));
        if r.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        r
    }
}

/// The parent-exit watch where there is no `PR_SET_PDEATHSIG` (macOS): a small `/bin/sh` that
/// waits on a pipe whose other end only the app holds, then sends the child SIGTERM, as
/// `PR_SET_PDEATHSIG` does on Linux. The app's end closes when the app ends, however it ends (a
/// crash, SIGKILL), and the shell's `read` returns. The app's end is close-on-exec, so no child
/// keeps it open. Compiled on Linux for its tests only.
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
pub(crate) mod exit_watch {
    use std::io::{self, PipeWriter};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    /// `$1` is the child's PID. `read` returns at the end of the pipe (the app is gone); nothing
    /// is ever written to it.
    const SCRIPT: &str = "read -r unused; kill -TERM \"$1\" 2>/dev/null";

    /// A running watch over one child.
    #[derive(Debug)]
    pub(crate) struct ExitWatch {
        shell: Child,
        app_end: PipeWriter,
    }

    impl ExitWatch {
        /// Watch the child `pid`. The shell has its own process group, so a Ctrl-C in the app's
        /// terminal does not end it.
        pub(crate) fn start(pid: u32) -> io::Result<Self> {
            let (watch_end, app_end) = io::pipe()?;
            let shell = Command::new("/bin/sh")
                .args(["-c", SCRIPT, "lataris-exit-watch", &pid.to_string()])
                .stdin(watch_end)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()?;
            Ok(Self { shell, app_end })
        }

        /// Stop watching (the child was reaped): the shell is ended before the pipe closes, so it
        /// never signals the PID once the system may have given it to another process.
        pub(crate) fn retire(mut self) {
            let _ = self.shell.kill();
            let _ = self.shell.wait();
            drop(self.app_end);
        }

        /// The app's end closes as if the app had died; the shell, returned, does its work.
        #[cfg(test)]
        pub(crate) fn app_gone(self) -> Child {
            drop(self.app_end);
            self.shell
        }
    }
}

/// How long each step of a stop may take.
#[derive(Clone, Copy, Debug)]
pub struct StopPolicy {
    /// After the RPC `stop` was accepted.
    pub after_rpc: Duration,
    /// After SIGTERM.
    pub after_term: Duration,
}

/// The wallet service: it saves its state quickly.
pub const WALLET_STOP: StopPolicy = StopPolicy {
    after_rpc: Duration::from_secs(20),
    after_term: Duration::from_secs(10),
};
/// The node: it flushes the chain state, which may take a while.
pub const NODE_STOP: StopPolicy = StopPolicy {
    after_rpc: Duration::from_secs(60),
    after_term: Duration::from_secs(20),
};

/// The miner: it holds no state, so it only gets the time to leave.
pub const MINER_STOP: StopPolicy = StopPolicy {
    after_rpc: Duration::from_secs(0),
    after_term: Duration::from_secs(10),
};

/// How a child ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// It had already exited.
    AlreadyExited,
    /// It exited after the RPC `stop`.
    ByRpc,
    /// It exited after SIGTERM.
    ByTerm,
    /// It had to be killed.
    Killed,
}

/// Stop `p`: ask over RPC (`rpc_stop`), wait; then SIGTERM, wait; then SIGKILL (on Windows
/// Ctrl-Break, then `TerminateProcess`).
pub fn stop(
    p: &mut Proc,
    rpc_stop: impl FnOnce() -> Result<(), String>,
    policy: StopPolicy,
    logs: &Logs,
) -> Stopped {
    stop_with(p, rpc_stop, Proc::terminate, policy, logs)
}

/// [`stop`], with `terminate` as the SIGTERM (Ctrl-Break) step: it says whether the signal was
/// sent. A signal that could not be sent is not waited for, unless the child took the RPC stop:
/// then it is still stopping (a node writing its chain state, on Windows without a console for
/// Ctrl-Break), and it keeps the signal's time too before the kill, as it did before the signal
/// step could fail (security review C, L8: the node's 60 s and 20 s, within the app's quit limit).
fn stop_with(
    p: &mut Proc,
    rpc_stop: impl FnOnce() -> Result<(), String>,
    terminate: impl FnOnce(&mut Proc) -> bool,
    policy: StopPolicy,
    logs: &Logs,
) -> Stopped {
    if p.exited().is_some() {
        return Stopped::AlreadyExited;
    }
    let pid = p.pid();
    let mut stopping = false;
    match rpc_stop() {
        Ok(()) => {
            stopping = true;
            logs.push(
                Source::App,
                &format!("asked {} (PID {pid}) to stop", p.name),
            );
            if p.wait_for(policy.after_rpc).is_some() {
                return Stopped::ByRpc;
            }
            logs.push(
                Source::App,
                &format!(
                    "{} did not stop within {:?}: sending {TERM}",
                    p.name, policy.after_rpc
                ),
            );
        }
        Err(e) => logs.push(
            Source::App,
            &format!("{} did not take the RPC stop ({e}): sending {TERM}", p.name),
        ),
    }
    if terminate(p) {
        if p.wait_for(policy.after_term).is_some() {
            return Stopped::ByTerm;
        }
    } else {
        logs.push(
            Source::App,
            &format!("{TERM} could not be sent to {} (PID {pid})", p.name),
        );
        if stopping && p.wait_for(policy.after_term).is_some() {
            return Stopped::ByRpc;
        }
    }
    logs.push(
        Source::App,
        &format!(
            "{} (PID {pid}) did not exit after {TERM}: killing it",
            p.name
        ),
    );
    p.kill();
    Stopped::Killed
}

// The fakes are shell scripts: these tests run on unix.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::testutil::{TempDir, pid_alive};
    use std::path::PathBuf;

    const FAST: StopPolicy = StopPolicy {
        after_rpc: Duration::from_secs(3),
        after_term: Duration::from_millis(400),
    };

    fn sh(script: &str, logs: &Arc<Logs>) -> Proc {
        Proc::spawn(
            "fake",
            Path::new("/bin/sh"),
            &["-c", script],
            Source::Node,
            logs,
        )
        .unwrap()
    }

    /// A fake service that exits when its "RPC stop" (a flag file) arrives, and ignores SIGTERM
    /// until then.
    fn obedient(dir: &Path, logs: &Arc<Logs>) -> (Proc, PathBuf) {
        let flag = dir.join("stop");
        let p = sh(
            &format!(
                "trap '' TERM; echo started; while [ ! -e '{}' ]; do sleep 0.02; done; echo bye",
                flag.display()
            ),
            logs,
        );
        (p, flag)
    }

    #[test]
    fn output_is_logged() {
        let logs = Logs::new();
        let mut p = sh("echo one; echo two >&2; printf 'no newline'", &logs);
        assert!(p.wait_for(Duration::from_secs(5)).unwrap().success());
        thread::sleep(Duration::from_millis(100));
        let mut lines = logs.tail(Source::Node, 10);
        lines.sort();
        assert_eq!(lines, ["no newline", "one", "two"]);
        let all = logs.after(0, 2);
        assert_eq!(all.len(), 2, "the newest two");
        assert!(logs.after(all[1].seq, 10).is_empty());
    }

    #[test]
    fn the_log_is_bounded() {
        let logs = Logs::new();
        for i in 0..LOG_CAPACITY + 10 {
            logs.push(Source::App, &format!("{i}"));
        }
        let all = logs.after(0, usize::MAX);
        assert_eq!(all.len(), LOG_CAPACITY);
        assert_eq!(all[0].text, "10");
        logs.push(Source::App, &"é".repeat(MAX_LINE));
        assert!(logs.tail(Source::App, 1)[0].len() <= MAX_LINE + '…'.len_utf8());
    }

    #[test]
    fn ltr_variables_do_not_reach_children() {
        let names = ["LTR_RPCUSER", "PATH", "XLTR_A", "LTR_TXINDEX", "HOME"].map(OsString::from);
        assert_eq!(ltr_vars(names.into_iter()), ["LTR_RPCUSER", "LTR_TXINDEX"]);
    }

    #[test]
    fn a_secret_reaches_the_child_in_its_environment_only() {
        let logs = Logs::new();
        let mut p = Proc::spawn_with_env(
            "fake",
            Path::new("/bin/sh"),
            &[
                "-c",
                "echo \"pw=$LTR_NODE_RPCPASSWORD args=$*\"",
                "sh",
                "--node-rpcuser",
                "u",
            ],
            &[("LTR_NODE_RPCPASSWORD", "s3cret".to_owned())],
            Source::Wallet,
            &logs,
        )
        .unwrap();
        assert!(p.wait_for(Duration::from_secs(5)).unwrap().success());
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            logs.tail(Source::Wallet, 1),
            ["pw=s3cret args=--node-rpcuser u"]
        );
    }

    #[test]
    fn an_rpc_stop_is_tried_first() {
        let dir = TempDir::new("stop-rpc");
        let logs = Logs::new();
        let (mut p, flag) = obedient(dir.path(), &logs);
        let pid = p.pid();
        let how = stop(
            &mut p,
            || std::fs::write(&flag, b"").map_err(|e| e.to_string()),
            FAST,
            &logs,
        );
        assert_eq!(how, Stopped::ByRpc);
        assert!(!pid_alive(pid));
    }

    #[test]
    fn sigterm_follows_a_refused_rpc_stop() {
        let logs = Logs::new();
        let mut p =
            Proc::spawn("sleeper", Path::new("sleep"), &["30"], Source::Node, &logs).unwrap();
        let pid = p.pid();
        let how = stop(&mut p, || Err("connection refused".into()), FAST, &logs);
        assert_eq!(how, Stopped::ByTerm);
        assert!(!pid_alive(pid));
    }

    #[test]
    fn without_an_rpc_stop_a_signal_that_cannot_be_sent_is_not_waited_for() {
        let dir = TempDir::new("stop-nosignal");
        let logs = Logs::new();
        let (mut p, _flag) = obedient(dir.path(), &logs);
        let pid = p.pid();
        let slow = StopPolicy {
            after_rpc: Duration::from_millis(100),
            after_term: Duration::from_secs(30),
        };
        let started = Instant::now();
        let how = stop_with(
            &mut p,
            || Err("connection refused".into()),
            |_| false,
            slow,
            &logs,
        );
        assert_eq!(how, Stopped::Killed);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the kill did not wait out the time for the signal"
        );
        assert!(!pid_alive(pid));
        assert!(
            logs.tail(Source::App, 5)
                .iter()
                .any(|l| l.contains("could not be sent"))
        );
    }

    #[test]
    fn an_accepted_rpc_stop_keeps_its_grace_when_no_signal_can_be_sent() {
        // Review C, L8: a node that took the RPC stop and is still flushing (Windows, no console
        // for Ctrl-Break) gets the signal's time too before the kill, as it did before.
        let dir = TempDir::new("stop-grace");
        let logs = Logs::new();
        let flag = dir.path().join("stop");
        let mut p = sh(
            &format!(
                "trap '' TERM; while [ ! -e '{}' ]; do sleep 0.02; done; sleep 0.7; echo bye",
                flag.display()
            ),
            &logs,
        );
        let pid = p.pid();
        let policy = StopPolicy {
            after_rpc: Duration::from_millis(100),
            after_term: Duration::from_secs(5),
        };
        let how = stop_with(
            &mut p,
            || std::fs::write(&flag, b"").map_err(|e| e.to_string()),
            |_| false,
            policy,
            &logs,
        );
        assert_eq!(how, Stopped::ByRpc, "the flush was cut short");
        assert!(!pid_alive(pid));
    }

    #[test]
    fn a_child_that_ignores_everything_is_killed() {
        let dir = TempDir::new("stop-kill");
        let logs = Logs::new();
        let (mut p, _flag) = obedient(dir.path(), &logs);
        let pid = p.pid();
        let started = Instant::now();
        // The RPC "works" but the flag never appears, and SIGTERM is ignored.
        let how = stop(&mut p, || Ok(()), FAST, &logs);
        assert_eq!(how, Stopped::Killed);
        assert!(started.elapsed() >= FAST.after_rpc + FAST.after_term);
        assert!(!pid_alive(pid));
        assert!(
            logs.tail(Source::App, 5)
                .iter()
                .any(|l| l.contains("killing it"))
        );
    }

    #[test]
    fn an_exited_child_is_left_alone() {
        let logs = Logs::new();
        let mut p = sh("exit 3", &logs);
        p.wait_for(Duration::from_secs(5)).unwrap();
        assert_eq!(p.exited().unwrap().code(), Some(3));
        let how = stop(&mut p, || panic!("no RPC for a dead child"), FAST, &logs);
        assert_eq!(how, Stopped::AlreadyExited);
    }

    #[test]
    fn dropping_a_proc_kills_it() {
        let logs = Logs::new();
        let p = Proc::spawn("sleeper", Path::new("sleep"), &["30"], Source::Node, &logs).unwrap();
        let pid = p.pid();
        drop(p);
        assert!(!pid_alive(pid));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn children_die_with_the_thread_that_started_them() {
        // PR_SET_PDEATHSIG: a child started from a thread gets SIGTERM when that thread ends,
        // as it would if the app were killed. The Proc is leaked so Drop does not kill it.
        let logs = Logs::new();
        let l = Arc::clone(&logs);
        let pid = thread::spawn(move || {
            let p = Proc::spawn("orphan", Path::new("sleep"), &["30"], Source::Node, &l).unwrap();
            let pid = p.pid();
            std::mem::forget(p);
            pid
        })
        .join()
        .unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        // The child is a zombie until reaped; reap it by PID.
        let mut gone = false;
        while Instant::now() < end {
            if crate::testutil::reap(pid) {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(gone, "the child outlived the thread that started it");
    }

    /// macOS's stand-in for `PR_SET_PDEATHSIG`, run here too: the app's death is played by its end
    /// of the pipe closing.
    #[test]
    fn the_exit_watch_ends_a_child_whose_app_is_gone() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let watch = exit_watch::ExitWatch::start(child.id()).unwrap();
        let mut shell = watch.app_gone();
        let end = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < end, "the child outlived its app");
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert!(shell.wait().unwrap().success());
    }

    #[test]
    fn a_retired_exit_watch_sends_nothing() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        exit_watch::ExitWatch::start(child.id()).unwrap().retire();
        thread::sleep(Duration::from_millis(300));
        assert!(
            child.try_wait().unwrap().is_none(),
            "the child was signalled"
        );
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_missing_program_fails_to_start() {
        let logs = Logs::new();
        let e = Proc::spawn(
            "x",
            Path::new("/nonexistent/latarisd"),
            &["--help"],
            Source::Node,
            &logs,
        )
        .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }
}
