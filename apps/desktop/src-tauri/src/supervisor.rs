//! The supervisor: one long-lived thread that starts latarisd, waits for its RPC, starts
//! ltr-walletd, waits for it, signs the wallet window in, watches both children, and stops them in
//! order (wallet service first, then the node).
//!
//! The wallet window signs in the way `ltr-wallet-cli weburl` does: the supervisor asks walletd for
//! a one-time sign-in token (`websignin`, over the cookie-authenticated API) and opens
//! `http://127.0.0.1:<port>/#token=<token>`. The page trades the token for an `HttpOnly` session
//! cookie and removes it from the address bar. The API cookie itself never leaves this process.
//!
//! The settings choose a [`Mode`]: both programs ([`Mode::Local`]); `ltr-walletd` alone against a
//! node the operator names ([`Mode::Remote`]); or nothing at all ([`Mode::Cold`], the offline
//! signer, whose `ltr-wallet-cli` runs are in [`crate::cold`]).
//!
//! A port is trusted only once the program answering there is shown to be the child the app
//! started ([`Client::check_identity`]): when each child becomes ready (so again after every
//! restart) and before each load of the wallet page. Until then no call with the child's cookie
//! goes to that port, not even the RPC `stop`. Another program there stops everything, with a
//! problem that names the port.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::args;
use crate::config::{self, Mode, Ports, Programs, SearchPath, Settings};
use crate::deeplink;
use crate::miner;
use crate::minerinstall::{self, Guard, Installed, MinerFile, Refusal};
use crate::minerstats::{self, FoundBlock, Header, MinerReport};
use crate::payments::{self, Payment};
use crate::peers::{self, PeerView};
use crate::ports;
use crate::process::{self, Logs, Proc, Source, StopPolicy, Stopped};
use crate::rpc::{self, Client, Identity};
use crate::tor;

/// What the app's windows can do; the Tauri layer implements it, tests use a fake.
pub trait Ui: Send + 'static {
    /// Whether the wallet window is open.
    fn wallet_open(&self) -> bool;
    /// Open the wallet window at `url` (an `http://127.0.0.1:<port>/` address).
    fn show_wallet(&self, url: &str, port: u16);
    /// Load `url` (an `http://127.0.0.1:<port>/#token=…` address) in the open wallet window.
    fn navigate_wallet(&self, url: &str, port: u16);
    /// Bring the wallet window to the front.
    fn focus_wallet(&self);
    /// Close the wallet window, if it is open.
    fn close_wallet(&self);
    /// A payment arrived or was confirmed (the app turns it into a notification if the person
    /// wants them).
    fn payment(&self, _event: &payments::Event) {}
    /// The path of the page the open wallet window shows (`/send`), if it can tell.
    fn wallet_page(&self) -> Option<String> {
        None
    }
    /// Ask the person whether a `lataris:` link may replace the payment they are writing on the
    /// wallet window's Send page; on yes, the app opens it with [`Supervisor::open_link_confirmed`].
    fn ask_to_replace_send(&self, _path: String) {}
}

/// Where the app is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// No settings yet: the first-run screen.
    Setup,
    /// Starting the children.
    Starting,
    /// Both children run and the wallet window is signed in.
    Running,
    /// The offline signer: nothing runs, nothing connects.
    Offline,
    /// Stopping the children.
    Stopping,
    /// Stopped on request.
    Stopped,
    /// Something went wrong: see `problem`.
    Failed,
}

/// Kinds of problem, so the screen can say what to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// The settings cannot work (or the settings file is unreadable).
    Settings,
    /// The data folder already holds the person's own files, so the app will not take it over
    /// (Windows: that would rewrite the permissions of everything in it). The problem's message is
    /// the folder's path; the screen has the sentence, in the person's language.
    FolderNotOurs,
    /// A port is held by another program.
    PortInUse,
    /// A program or the web wallet was not found.
    ProgramMissing,
    /// Windows: a program of the installed app is gone, or the system would not start it: antivirus
    /// software removes and blocks programs it does not know. Reinstalling alone would give it the
    /// same file again, so the screen says how to allow it.
    Blocked,
    /// A program could not be started.
    StartFailed,
    /// A child exited on its own.
    Exited,
}

impl ProblemKind {
    /// The kind of a program of this app that could not be started with `e`.
    fn of_start(windows: bool, e: &std::io::Error) -> Self {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        if windows
            && (minerinstall::antivirus_error(e) || matches!(e.kind(), NotFound | PermissionDenied))
        {
            Self::Blocked
        } else {
            Self::StartFailed
        }
    }

    /// The kind of a program at `path` that ended by itself: antivirus software that takes a running
    /// program away ends it too.
    fn of_exit(windows: bool, path: Option<&Path>) -> Self {
        let gone = |p: &Path| {
            std::fs::File::open(p).is_err_and(|e| {
                minerinstall::antivirus_error(&e) || e.kind() == std::io::ErrorKind::NotFound
            })
        };
        if windows && path.is_some_and(gone) {
            Self::Blocked
        } else {
            Self::Exited
        }
    }
}

/// A problem to show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// What kind.
    pub kind: ProblemKind,
    /// What happened, for the operator.
    pub message: String,
    /// The last lines the failing program wrote.
    pub log_tail: Vec<String>,
}

/// A child, as the screen sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ChildView {
    /// Its PID while it runs.
    pub pid: Option<u32>,
    /// Whether it runs.
    pub running: bool,
    /// The port it listens on.
    pub port: u16,
    /// The program's path.
    pub program: Option<PathBuf>,
}

/// The node's state, from its RPC (never from the page).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Chain {
    /// The network the node reports.
    pub chain: String,
    /// Blocks on the active chain.
    pub blocks: u64,
    /// The best header's height.
    pub headers: u64,
    /// Connected peers.
    pub peers: u64,
    /// The highest chain a connected peer has shown: its height when it connected, or the best
    /// header it has sent since (none until a peer finishes its handshake).
    pub peer_height: Option<u64>,
    /// Whether the node prunes.
    pub pruned: bool,
}

/// The wallet, as `ltr-walletd` reports it (`getwalletinfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WalletSummary {
    /// Whether a wallet is loaded (none yet: the web wallet offers to create one).
    pub loaded: bool,
    /// `hd`, `watchonly` or `multisig`.
    pub kind: Option<String>,
    /// The last block the wallet has read.
    pub synced_height: Option<u64>,
    /// The node's height, as the node reports it.
    pub node_height: Option<u64>,
    /// Why the last sync with the node failed, if it did.
    pub sync_error: Option<String>,
    /// Whether the wallet is still reading old blocks (the first scan after a restore, or a
    /// rescan): payments it finds then are not new.
    pub scanning: bool,
}

/// When the recovery words were last checked (`getwallethealth`'s `backup`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Backup {
    /// Whether the wallet has recovery words of its own (a watch-only wallet has none).
    pub has_words: bool,
    /// When they were last checked (Unix seconds), if ever.
    pub last_verified: Option<u64>,
    /// Days since then.
    pub days_since: Option<u64>,
    /// Whether a check is due (never checked, or longer ago than `reminder_days`).
    pub check_due: bool,
    /// After how many days `ltr-walletd` calls a check due.
    pub reminder_days: u64,
}

/// Everything the screen shows.
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    /// Where the app is.
    pub phase: Phase,
    /// What it is doing now, in words.
    pub step: String,
    /// The settings in use (none before the first run).
    pub settings: Option<Settings>,
    /// latarisd.
    pub node: ChildView,
    /// ltr-walletd.
    pub wallet: ChildView,
    /// The node's chain, once its RPC answers.
    pub chain: Option<Chain>,
    /// What went wrong, if anything.
    pub problem: Option<Problem>,
    /// Whether the latarisd found offers `--prune` (none: not known yet).
    pub prune_supported: Option<bool>,
    /// Whether the wallet window is open.
    pub wallet_window: bool,
    /// The wallet, once the wallet service answers.
    pub wallet_info: Option<WalletSummary>,
    /// The backup's state, when this `ltr-walletd` has `getwallethealth` and a wallet is loaded.
    pub backup: Option<Backup>,
    /// Why the backup's state is unknown, when that is worth saying.
    pub health_note: Option<String>,
    /// The offline signer's `ltr-wallet-cli`.
    pub cli: Option<PathBuf>,
    /// Whether the offline signer's wallet directory holds a wallet.
    pub cold_wallet: bool,
    /// The connected peers.
    pub peers: Vec<PeerView>,
    /// The Tor the settings name, and whether it answers (none: Tor is off).
    pub tor: Option<tor::View>,
    /// The wallet's newest payments.
    pub payments: Vec<Payment>,
    /// "Mine testnet coins".
    pub mining: MiningView,
    /// Why the last `lataris:` link was not opened.
    pub link_problem: Option<deeplink::Problem>,
    /// What the programs say their versions are.
    pub versions: Versions,
}

/// What the screen shows of "Mine testnet coins".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MiningView {
    /// Whether mining can be offered now: the build offers it, the miner is installed, the
    /// network is Testnet and the app runs its own node.
    pub offered: bool,
    /// Whether it runs, waits for the charger, or is off.
    pub state: miner::State,
    /// The threads it uses (or would use).
    pub threads: usize,
    /// Why it is off when it stopped by itself or could not start.
    pub note: Option<String>,
    /// The miner's hash rate in hashes a second, from its last report (none before the first).
    pub hashrate: Option<u64>,
    /// The blocks it found this session and the node accepted, newest first, at most 20.
    pub found: Vec<FoundBlock>,
    /// The app's own node's height.
    pub height: Option<u64>,
    /// The network's hash rate in hashes a second (the explorer's estimate over the last 120
    /// blocks), once the node has caught up with the network.
    pub network_hashrate: Option<u64>,
    /// The hashes a block takes on average over those blocks, for the expected time to a block.
    pub block_hashes: Option<u64>,
    /// The launch period, on a network that has one.
    pub launch: Option<minerstats::Launch>,
    /// The target time between blocks, in seconds.
    pub block_seconds: u64,
    /// Blocks after which a block's reward can be spent.
    pub maturity: u64,
    /// The miner's file: ready, or why the person has to choose it (Windows, where it is not in the
    /// installer; always ready elsewhere).
    pub miner_file: MinerFile,
    /// Why the last file the person chose was not taken (the copy in the app's folder, if any, is
    /// judged apart, in `miner_file`).
    pub refused: Option<MinerFile>,
}

/// The versions the programs print for `--version`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Versions {
    /// `latarisd`.
    pub node: Option<String>,
    /// `ltr-walletd`.
    pub wallet: Option<String>,
}

impl Status {
    fn new() -> Self {
        Self {
            phase: Phase::Setup,
            step: "Choose a network and a data directory".to_owned(),
            settings: None,
            node: ChildView::default(),
            wallet: ChildView::default(),
            chain: None,
            problem: None,
            prune_supported: None,
            wallet_window: false,
            wallet_info: None,
            backup: None,
            health_note: None,
            cli: None,
            cold_wallet: false,
            peers: Vec::new(),
            tor: None,
            payments: Vec::new(),
            mining: MiningView::default(),
            link_problem: None,
            versions: Versions::default(),
        }
    }
}

/// How the supervisor finds things and how patient it is.
#[derive(Clone, Debug)]
pub struct Env {
    /// Where the programs and the web wallet may be.
    pub search: SearchPath,
    /// The ports of a network (the defaults, except in tests).
    pub ports: fn(config::Network) -> Ports,
    /// How often the supervisor looks at its children.
    pub tick: Duration,
    /// How often it asks the node for its height and peers, and the wallet service for the wallet.
    pub poll: Duration,
    /// How often it asks the wallet service for the wallet's health (the backup's state).
    pub health_poll: Duration,
    /// Stopping the wallet service.
    pub wallet_stop: StopPolicy,
    /// Stopping the node.
    pub node_stop: StopPolicy,
    /// Stopping the miner.
    pub miner_stop: StopPolicy,
    /// Whether the computer runs on battery now (none: not known).
    pub power: fn() -> Option<bool>,
    /// How often it asks.
    pub power_every: Duration,
    /// How many processor cores there are.
    pub cores: fn() -> usize,
    /// Where the log is also written on disk (none: only in memory).
    pub log_dir: Option<PathBuf>,
    /// A build whose miner is not in the app's folder from the start (Windows): the person chooses
    /// it, and the app accepts only the file with the expected hash (`minerinstall.rs`).
    pub miner_guard: Option<Guard>,
    /// Mining that was on when the app last ran, to go on with: its network and share of the cores.
    pub resume_mining: Option<(config::Network, u8)>,
    /// How long after the miner stopped by itself it is started again: the first time, and at most
    /// (the pause doubles each time, until a miner has run for longer than that).
    pub miner_retry: (Duration, Duration),
    /// How many times in [`RESTARTS_WITHIN`] a node or wallet service that stopped by itself while the
    /// app ran is started again before the problem is shown.
    pub max_restarts: usize,
    /// The app started in the tray (at login): the wallet window waits until the person asks for it.
    pub in_tray: bool,
}

const RESTARTS_WITHIN: Duration = Duration::from_secs(600);

/// The pause before the miner is started again after it stopped by itself `failures` times in a row.
fn retry_pause((first, most): (Duration, Duration), failures: u32) -> Duration {
    first
        .saturating_mul(2u32.saturating_pow(failures.saturating_sub(1)))
        .min(most)
}

impl Env {
    /// The real app's settings.
    pub fn new(search: SearchPath) -> Self {
        Self {
            search,
            ports: Ports::of,
            tick: Duration::from_millis(250),
            poll: Duration::from_secs(2),
            health_poll: Duration::from_secs(60),
            wallet_stop: process::WALLET_STOP,
            node_stop: process::NODE_STOP,
            miner_stop: process::MINER_STOP,
            power: miner::power::on_battery,
            power_every: Duration::from_secs(30),
            cores: || thread::available_parallelism().map_or(1, usize::from),
            log_dir: None,
            miner_guard: minerinstall::guard(),
            resume_mining: None,
            miner_retry: (Duration::from_secs(10), Duration::from_secs(300)),
            max_restarts: 3,
            in_tray: false,
        }
    }
}

enum Cmd {
    // Boxed: Settings is the largest payload by far (over 270 bytes on Windows).
    Start(Box<Settings>),
    Restart,
    OpenWallet {
        sign_in: bool,
    },
    /// Open the wallet at a page (a `lataris:` link), signed in. `confirmed`: the person agreed to
    /// replace the Send page open in the wallet window.
    OpenLink {
        path: String,
        confirmed: bool,
    },
    SetMining {
        on: bool,
        percent: u8,
        reply: Sender<Option<config::Network>>,
    },
    LinkProblem(Option<deeplink::Problem>),
    AcceptMiner {
        /// What [`Supervisor::accept_miner`] made of the chosen file, off this thread; none when the
        /// build has no hash to check against.
        file: Option<Result<minerinstall::Accepted, Refusal>>,
        reply: Sender<Result<MinerFile, String>>,
    },
    WalletCall {
        method: &'static str,
        params: Value,
        reply: Sender<Result<Value, String>>,
    },
    Quit(Sender<()>),
}

/// How long a wallet call from the screen may take (creating a wallet writes its files).
const WALLET_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// The handle the Tauri commands use.
pub struct Supervisor {
    miner_guard: Option<Guard>,
    tx: Mutex<Sender<Cmd>>,
    status: Arc<Mutex<Status>>,
    logs: Arc<Logs>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Supervisor {
    /// Start the supervisor thread. With `settings`, it starts the children at once; with a
    /// `problem` (an unreadable settings file), it shows the first-run screen with it.
    pub fn launch(
        env: Env,
        ui: Box<dyn Ui>,
        settings: Option<Settings>,
        problem: Option<String>,
        defaults: &Settings,
    ) -> Self {
        let status = Arc::new(Mutex::new(Status::new()));
        let logs = Logs::new();
        if let Some(dir) = &env.log_dir {
            match crate::applog::RotatingLog::open(
                dir,
                crate::applog::MAX_FILES,
                crate::applog::MAX_BYTES,
            ) {
                Ok(file) => logs.set_sink(Box::new(file)),
                Err(e) => logs.push(
                    Source::App,
                    &format!("cannot write the log file in {}: {e}", dir.display()),
                ),
            }
        }
        let (tx, rx) = mpsc::channel();
        if let Some(message) = problem {
            lock(&status).problem = Some(Problem {
                kind: ProblemKind::Settings,
                message,
                log_tail: Vec::new(),
            });
        }
        if let Some(chosen) = &settings {
            // Set up already: never "choose a network" while the first start is still to come, or the
            // window would open on the first-run screen for a moment.
            let mut s = lock(&status);
            s.phase = Phase::Starting;
            "Starting".clone_into(&mut s.step);
            s.settings = Some(chosen.without_secrets());
        }
        let miner_guard = env.miner_guard.clone();
        let resume = env.resume_mining;
        let open_when_ready = !env.in_tray;
        let mut worker = Worker {
            env,
            ui,
            status: Arc::clone(&status),
            logs: Arc::clone(&logs),
            settings: None,
            programs: None,
            node: None,
            wallet: None,
            node_confirmed: false,
            wallet_confirmed: false,
            stage: Stage::Idle,
            stage_since: Instant::now(),
            last_poll: None,
            node_answers: false,
            last_wallet_poll: None,
            last_health_poll: None,
            last_unsettled: None,
            prune_help: HashMap::new(),
            version_of: HashMap::new(),
            watcher: payments::Watcher::new(),
            pending_path: None,
            open_when_ready,
            miner: None,
            mine_wanted: false,
            mine_wish: resume.map(|(n, _)| n),
            mine_resume: false,
            mine_failures: 0,
            mine_started: None,
            mine_retry_at: None,
            restarts: Vec::new(),
            mine_percent: resume.map_or(crate::prefs::DEFAULT_MINE_PERCENT, |(_, p)| p),
            mine_address: None,
            on_battery: None,
            last_power: None,
            report: MinerReport::default(),
            miner_seq: 0,
            net_rate: None,
            miner_file: MinerFile::Ready,
            miner_seen: false,
            miner_refused: None,
            tor: None,
            caught_up: false,
        };
        // Whether the latarisd that would run offers --prune, for the first-run screen.
        let probe = probe_settings(settings.as_ref(), defaults);
        let handle = thread::Builder::new()
            .name("supervisor".into())
            .spawn(move || {
                worker.probe_prune(&probe);
                if let Some(s) = settings {
                    worker.start(s);
                }
                worker.run(&rx);
            })
            .ok();
        if handle.is_none() {
            logs.push(Source::App, "cannot start the supervisor thread");
        }
        Self {
            miner_guard,
            tx: Mutex::new(tx),
            status,
            logs,
            thread: Mutex::new(handle),
        }
    }

    /// The current status.
    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    /// The log.
    pub fn logs(&self) -> &Logs {
        &self.logs
    }

    fn send(&self, cmd: Cmd) {
        let _ = lock(&self.tx).send(cmd);
    }

    /// (Re)start with `settings` (already validated and saved).
    pub fn start(&self, settings: Settings) {
        self.send(Cmd::Start(Box::new(settings)));
    }

    /// Stop both children and start them again.
    pub fn restart(&self) {
        self.send(Cmd::Restart);
    }

    /// Open the wallet window signed in, or bring the open one forward. With `sign_in`, the open
    /// window is signed in again with a new one-time token (its session may have ended: "Sign
    /// out" in the page, or 8 hours idle).
    pub fn open_wallet(&self, sign_in: bool) {
        self.send(Cmd::OpenWallet { sign_in });
    }

    /// Open the wallet at `path` (a page of the web wallet, such as `/send?uri=…`), signed in with
    /// a new one-time token. Before the wallet service runs the page waits for it.
    /// A payment being written on the wallet window's Send page is not replaced: the person is
    /// asked first ([`Ui::ask_to_replace_send`]).
    pub fn open_link(&self, path: String) {
        self.send(Cmd::OpenLink {
            path,
            confirmed: false,
        });
    }

    /// [`Self::open_link`] once the person agreed to replace the Send page.
    pub fn open_link_confirmed(&self, path: String) {
        self.send(Cmd::OpenLink {
            path,
            confirmed: true,
        });
    }

    /// Start or stop mining, with `percent` of the cores. Blocks until done; the answer is the network
    /// mining is now wanted on, which is what is to be remembered (none: it was stopped, or refused).
    pub fn set_mining(&self, on: bool, percent: u8) -> Result<Option<config::Network>, String> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::SetMining {
            on,
            percent,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(60))
            .map_err(|_| "The app did not answer in time".to_owned())
    }

    /// Take the `ltr-miner.exe` the person chose, if it is the one this build expects, and copy it
    /// into the app's folder (Windows). Blocks until done; the answer is what the card shows.
    ///
    /// The file is read and hashed here, on the caller's thread, not on the supervisor's (which
    /// also watches the node and the wallet): a path on another computer, anything but a regular
    /// file, and a file over 64 MiB are refused unread. The supervisor stops a running miner only
    /// when the file is accepted.
    pub fn accept_miner(&self, path: PathBuf) -> Result<MinerFile, String> {
        let Some(guard) = self.miner_guard.clone() else {
            return Err("this app carries its own miner".to_owned());
        };
        let file = guard
            .expected
            .map(|expected| minerinstall::vet(&path, &expected));
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::AcceptMiner { file, reply: tx });
        rx.recv_timeout(Duration::from_secs(60))
            .map_err(|_| "The app did not answer in time".to_owned())?
    }

    /// Show (or, with none, clear) why a `lataris:` link was not opened.
    pub fn set_link_problem(&self, problem: Option<deeplink::Problem>) {
        self.send(Cmd::LinkProblem(problem));
    }

    /// Call `method` of the running wallet service with its API cookie, for the app's own screen
    /// (creating a watch-only wallet, adding keys to it). Blocks until the answer.
    pub fn wallet_call(&self, method: &'static str, params: Value) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::WalletCall {
            method,
            params,
            reply: tx,
        });
        rx.recv_timeout(WALLET_CALL_TIMEOUT + Duration::from_secs(5))
            .map_err(|_| "The wallet service did not answer in time".to_owned())?
    }

    /// Stop both children in order and end the supervisor; blocks until done or `limit`.
    pub fn quit(&self, limit: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Quit(tx));
        let done = rx.recv_timeout(limit).is_ok();
        if done && let Some(h) = lock(&self.thread).take() {
            let _ = h.join();
        }
        done
    }
}

/// The settings the start-up `--prune` probe searches with: the saved ones only if they pass
/// [`Settings::validate`], so a hand-edited relative `bin_dir` never runs a program found relative
/// to the app's working directory.
fn probe_settings(settings: Option<&Settings>, defaults: &Settings) -> Settings {
    settings
        .filter(|s| s.validate().is_ok())
        .unwrap_or(defaults)
        .clone()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    WaitNode,
    WaitWallet,
    Running,
    /// The offline signer: no child, nothing to watch.
    Cold,
    Failed,
}

/// A child, as the owner of a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Child {
    Node,
    Wallet,
}

impl Child {
    /// What it is, for the operator.
    fn role(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Wallet => "wallet service",
        }
    }

    /// The call an identity check makes (one that changes nothing).
    fn probe(self) -> &'static str {
        match self {
            Self::Node => "getblockchaininfo",
            Self::Wallet => "getwalletinfo",
        }
    }
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "the worker's own flags: what is wanted, confirmed or seen"
)]
struct Worker {
    env: Env,
    ui: Box<dyn Ui>,
    status: Arc<Mutex<Status>>,
    logs: Arc<Logs>,
    settings: Option<Settings>,
    programs: Option<Programs>,
    node: Option<Proc>,
    wallet: Option<Proc>,
    /// Whether the program on the node's RPC port was shown to be the running `latarisd`
    /// ([`Client::check_identity`]); false again whenever that child stops or starts.
    node_confirmed: bool,
    /// The same for `ltr-walletd` and the wallet port.
    wallet_confirmed: bool,
    stage: Stage,
    stage_since: Instant,
    last_poll: Option<Instant>,
    /// Whether the node answered when it was last asked for its height and peers.
    node_answers: bool,
    last_wallet_poll: Option<Instant>,
    last_health_poll: Option<Instant>,
    /// The last reason logged for a port not confirmed yet (see [`Worker::confirmed`]).
    last_unsettled: Option<String>,
    prune_help: HashMap<PathBuf, bool>,
    version_of: HashMap<PathBuf, Option<String>>,
    /// Which wallet payments were told of.
    watcher: payments::Watcher,
    /// A page of the web wallet to open once the wallet service runs.
    pending_path: Option<String>,
    /// Whether the wallet window opens by itself once the wallet service runs: the person started the
    /// programs, or the window was open when one of them stopped.
    open_when_ready: bool,
    miner: Option<Proc>,
    mine_wanted: bool,
    /// The network the person started mining on and has not stopped: it outlives a restart of the
    /// programs ([`Self::mine_wanted`] does not), and another network ends it.
    mine_wish: Option<config::Network>,
    /// The wish waits for the wallet, after a start of the programs.
    mine_resume: bool,
    /// How often in a row the miner stopped by itself, when it last started, and when it is started
    /// again.
    mine_failures: u32,
    mine_started: Option<Instant>,
    mine_retry_at: Option<Instant>,
    /// When the programs were started again after one of them stopped by itself.
    restarts: Vec<Instant>,
    mine_percent: u8,
    mine_address: Option<String>,
    on_battery: Option<bool>,
    last_power: Option<Instant>,
    /// What the miner's output said this session (its hash rate, the blocks it found).
    report: MinerReport,
    /// The last log line of the miner that was read.
    miner_seq: u64,
    /// The network's rate and the tip it was measured at.
    net_rate: Option<(String, minerstats::NetRate)>,
    /// The miner's file, when the app does not carry one itself.
    miner_file: MinerFile,
    /// Whether the miner was in the app's folder, accepted or found: if it is gone later,
    /// something removed it.
    miner_seen: bool,
    /// Why the last file the person chose was not taken, until they choose again or start mining.
    miner_refused: Option<MinerFile>,
    /// Asks the Tor of the settings whether it answers (none: Tor is off).
    tor: Option<tor::Watch>,
    /// Whether the node has caught up with a peer (the network figures and the launch period are
    /// read from a chain that is complete).
    caught_up: bool,
}

/// How long an RPC call from the supervisor may take.
const RPC_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a port may stay taken before it is another program's.
const PORT_PATIENCE: Duration = Duration::from_secs(3);
/// After how long a wait for a child says more (on the screen, and why in the log).
const SLOW: Duration = Duration::from_secs(20);
/// How many log lines a problem shows.
const TAIL: usize = 40;
/// The most peers the peer list shows.
const MAX_PEERS_SHOWN: usize = 125;
/// How many of the wallet's newest transactions each reading looks at.
const PAYMENTS_READ: u64 = 20;

impl Worker {
    fn run(&mut self, rx: &Receiver<Cmd>) {
        loop {
            match rx.recv_timeout(self.env.tick) {
                Ok(Cmd::Start(s)) => {
                    self.restarts.clear();
                    self.open_when_ready = true;
                    self.start(*s);
                }
                Ok(Cmd::Restart) => match self.settings.clone() {
                    Some(s) => {
                        // The person looked at it: the count of automatic restarts begins again.
                        self.restarts.clear();
                        self.open_when_ready = true;
                        self.start(s);
                    }
                    None => self.log("nothing to restart: no settings yet"),
                },
                Ok(Cmd::OpenWallet { sign_in }) => self.open_wallet(sign_in, false, None),
                Ok(Cmd::OpenLink { path, confirmed }) => self.open_link(path, confirmed),
                Ok(Cmd::SetMining { on, percent, reply }) => {
                    self.ask_mining(on, percent);
                    let _ = reply.send(self.mine_wish);
                }
                Ok(Cmd::LinkProblem(p)) => self.update(|s| s.link_problem = p),
                Ok(Cmd::AcceptMiner { file, reply }) => {
                    let _ = reply.send(self.accept_miner(file));
                }
                Ok(Cmd::WalletCall {
                    method,
                    params,
                    reply,
                }) => {
                    let _ = reply.send(self.wallet_call(method, &params));
                }
                Ok(Cmd::Quit(reply)) => {
                    self.stop_children();
                    self.set_phase(Phase::Stopped, "Stopped");
                    let _ = reply.send(());
                    return;
                }
                Err(RecvTimeoutError::Timeout) => self.tick(),
                Err(RecvTimeoutError::Disconnected) => {
                    self.stop_children();
                    return;
                }
            }
        }
    }

    fn log(&self, text: &str) {
        self.logs.push(Source::App, text);
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut lock(&self.status));
    }

    fn set_phase(&self, phase: Phase, step: &str) {
        self.update(|s| {
            s.phase = phase;
            step.clone_into(&mut s.step);
        });
    }

    fn set_stage(&mut self, stage: Stage) {
        self.stage = stage;
        self.stage_since = Instant::now();
        self.last_unsettled = None;
    }

    fn ports(&self) -> Option<Ports> {
        self.settings.as_ref().map(|s| (self.env.ports)(s.network))
    }

    /// Show the children's PIDs and ports.
    fn publish_children(&mut self) {
        let ports = self.ports();
        let view = |p: &mut Option<Proc>, port: u16, program: Option<PathBuf>| {
            let pid = p
                .as_mut()
                .and_then(|p| p.exited().is_none().then(|| p.pid()));
            ChildView {
                pid,
                running: pid.is_some(),
                port,
                program,
            }
        };
        let node = view(
            &mut self.node,
            ports.map_or(0, |p| p.rpc),
            self.programs.as_ref().and_then(|p| p.node.clone()),
        );
        let wallet = view(
            &mut self.wallet,
            ports.map_or(0, |p| p.wallet),
            self.programs.as_ref().map(|p| p.wallet.clone()),
        );
        let window = self.ui.wallet_open();
        self.update(|s| {
            s.node = node;
            s.wallet = wallet;
            s.wallet_window = window;
        });
    }

    fn fail(&mut self, kind: ProblemKind, message: String, tail_of: Option<Source>) {
        self.log(&message);
        // The wish stays: mining goes on once the person has put things right and pressed Restart.
        self.mine_wanted = false;
        self.mine_resume = false;
        self.stop_miner();
        let log_tail = tail_of.map_or_else(Vec::new, |s| self.logs.tail(s, TAIL));
        self.set_stage(Stage::Failed);
        self.update(|s| {
            s.phase = Phase::Failed;
            "Stopped by a problem".clone_into(&mut s.step);
            s.problem = Some(Problem {
                kind,
                message,
                log_tail,
            });
        });
        self.publish_children();
        // The card must not go on saying "Mining" beside the problem.
        self.publish_mining(None);
    }

    fn node_client(&self) -> Option<Client> {
        let s = self.settings.as_ref()?;
        Some(Client::new(
            self.ports()?.rpc,
            &s.node_cookie(),
            RPC_TIMEOUT,
        ))
    }

    fn wallet_client(&self) -> Option<Client> {
        let s = self.settings.as_ref()?;
        Some(Client::new(
            self.ports()?.wallet,
            &s.wallet_cookie(),
            RPC_TIMEOUT,
        ))
    }

    /// The client for a child's RPC `stop`: only once its port is confirmed as the child's, so the
    /// cookie never goes to another program.
    fn stop_client(&self, child: Child) -> Option<Client> {
        match child {
            Child::Node if self.node_confirmed => self.node_client(),
            Child::Wallet if self.wallet_confirmed => self.wallet_client(),
            _ => None,
        }
    }

    fn set_confirmed(&mut self, child: Child, confirmed: bool) {
        match child {
            Child::Node => self.node_confirmed = confirmed,
            Child::Wallet => self.wallet_confirmed = confirmed,
        }
    }

    /// Whether `child`'s port is confirmed as the child's; checked now if it is not yet
    /// ([`Worker::check`]). While a slow start leaves it unsettled, the log says why (each new
    /// reason once).
    fn confirmed(&mut self, child: Child) -> bool {
        let done = match child {
            Child::Node => self.node_confirmed,
            Child::Wallet => self.wallet_confirmed,
        };
        if done {
            return true;
        }
        match self.check(child) {
            Identity::Confirmed => true,
            Identity::Unsettled(why) => {
                if self.stage_since.elapsed() >= SLOW && self.last_unsettled.as_ref() != Some(&why)
                {
                    self.log(&format!(
                        "the {} is not confirmed on its port yet: {why}",
                        child.role()
                    ));
                    self.last_unsettled = Some(why);
                }
                false
            }
            Identity::Impostor(_) => false,
        }
    }

    /// Check now that the program answering on `child`'s port is that child
    /// ([`Client::check_identity`]). Another program there is refused ([`Worker::refuse_impostor`]).
    fn check(&mut self, child: Child) -> Identity {
        let (client, port) = match child {
            Child::Node => (self.node_client(), self.ports().map(|p| p.rpc)),
            Child::Wallet => (self.wallet_client(), self.ports().map(|p| p.wallet)),
        };
        let (Some(client), Some(port)) = (client, port) else {
            return Identity::Unsettled("no settings".to_owned());
        };
        let found = client.check_identity(child.probe());
        match &found {
            Identity::Confirmed => {
                self.set_confirmed(child, true);
                self.log(&format!(
                    "port {port} is this app’s {}: it refused {} made-up passwords (this check, not \
                     an attack) and accepted its cookie",
                    child.role(),
                    rpc::DECOYS
                ));
            }
            Identity::Impostor(why) => self.refuse_impostor(child, port, why),
            Identity::Unsettled(_) => {}
        }
        found
    }

    /// Another program answers on `child`'s port: close the wallet window, stop the children
    /// (with no RPC `stop` to that port, which would carry the cookie), and say so.
    fn refuse_impostor(&mut self, child: Child, port: u16, why: &str) {
        self.set_confirmed(child, false);
        self.ui.close_wallet();
        self.stop_children();
        self.fail(
            ProblemKind::PortInUse,
            format!(
                "Another program answers on port {port}, not this app’s {}: {why}. The app does \
                 not use it and does not open the wallet page from it. Stop that program, then \
                 press Restart.",
                child.role()
            ),
            None,
        );
    }

    /// Whether this latarisd offers `--prune` (asked once per program).
    fn prune_supported(&mut self, node: &Path) -> Option<bool> {
        if let Some(&b) = self.prune_help.get(node) {
            return Some(b);
        }
        let mut cmd = Command::new(node);
        cmd.arg("--help");
        process::clean_env(&mut cmd);
        let out = cmd.output().ok()?;
        let b = args::help_offers_prune(&String::from_utf8_lossy(&out.stdout));
        self.prune_help.insert(node.to_path_buf(), b);
        Some(b)
    }

    /// What `program --version` prints (its first line), asked once per program.
    fn version_of(&mut self, program: &Path) -> Option<String> {
        if let Some(v) = self.version_of.get(program) {
            return v.clone();
        }
        let mut cmd = Command::new(program);
        cmd.arg("--version");
        process::clean_env(&mut cmd);
        let version = cmd
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .map(|l| l.trim().chars().take(80).collect::<String>())
            })
            .filter(|l| !l.is_empty());
        self.version_of
            .insert(program.to_path_buf(), version.clone());
        version
    }

    /// For the first-run screen: whether the `latarisd` the settings would run offers `--prune`.
    /// Only the app's own node is asked: a remote-node app and the offline signer run no
    /// `latarisd`, not even `latarisd --help`.
    fn probe_prune(&mut self, settings: &Settings) {
        if settings.mode != Mode::Local {
            return;
        }
        let dirs = self.env.search.bin_dirs(settings);
        if let Ok(node) = config::find_program(config::NODE_BIN, &dirs) {
            let b = self.prune_supported(&node);
            self.update(|s| s.prune_supported = b);
        }
    }

    fn mode(&self) -> Mode {
        self.settings.as_ref().map_or(Mode::Local, |s| s.mode)
    }

    /// [`config::check_private`], with what it changed in the log; on Windows first the rule that
    /// the folder is the app's to make private ([`config::datadir_is_ours`]).
    fn check_private(&self, settings: &Settings) -> Result<(), (ProblemKind, String)> {
        if cfg!(windows) && !config::datadir_is_ours(&settings.datadir).unwrap_or(true) {
            self.log(&config::foreign_folder_text(&settings.datadir));
            return Err((
                ProblemKind::FolderNotOurs,
                settings.datadir.display().to_string(),
            ));
        }
        for changed in config::check_private(settings).map_err(|e| (ProblemKind::Settings, e))? {
            self.log(&changed);
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one start-up sequence, read top to bottom"
    )]
    fn start(&mut self, settings: Settings) {
        // Also forgets which ports were confirmed as the children's.
        self.stop_children();
        self.settings = Some(settings.clone());
        self.programs = None;
        self.last_poll = None;
        self.last_wallet_poll = None;
        self.last_health_poll = None;
        // Mining the person started goes on once the wallet is there, on the network it was started
        // on. The next reading of the wallet's payments is a new baseline.
        self.mine_wanted = false;
        self.mine_wish = self
            .mine_wish
            .filter(|n| *n == settings.network && settings.mode == Mode::Local);
        self.mine_resume = self.mine_wish.is_some();
        self.mine_failures = 0;
        self.mine_retry_at = None;
        self.mine_address = None;
        self.tor = None;
        self.report = MinerReport::default();
        self.net_rate = None;
        self.caught_up = false;
        self.miner_refused = None;
        self.miner_seq = self.logs.after(0, 1).last().map_or(0, |l| l.seq);
        self.watcher.reset();
        self.update(|s| {
            s.settings = Some(settings.clone());
            // Of the Tor of the settings before, if any: `look_at_tor` starts again.
            s.tor = None;
            s.problem = None;
            s.mining = MiningView::default();
            s.peers.clear();
            s.payments.clear();
            s.chain = None;
            s.wallet_info = None;
            s.backup = None;
            s.health_note = None;
            s.cli = None;
            s.cold_wallet = false;
        });
        self.set_phase(Phase::Starting, "Checking the settings, programs and ports");
        self.log(&format!(
            "starting on {} with data directory {} ({}{})",
            settings.network.display_name(),
            settings.datadir.display(),
            match (settings.mode, &settings.remote) {
                (Mode::Cold, _) => "offline signer".to_owned(),
                (Mode::Remote, Some(r)) => format!("remote node at {}", r.url()),
                (Mode::Remote, None) => "remote node".to_owned(),
                (Mode::Local, _) if settings.prune_mib > 0 =>
                    format!("pruned to {} MiB", settings.prune_mib),
                (Mode::Local, _) => "full node".to_owned(),
            },
            if settings.watch_only {
                ", watch-only wallet"
            } else {
                ""
            }
        ));
        if let Err(e) = settings
            .validate()
            .and_then(|()| config::refuse_dev_settings(&self.env.search, &settings))
            .and_then(|()| config::refuse_ways_past_tor(&settings))
        {
            return self.fail(ProblemKind::Settings, e, None);
        }
        if settings.mode == Mode::Cold {
            return self.start_cold(&settings);
        }
        let programs = match config::locate(&self.env.search, &settings) {
            Ok(p) => p,
            Err(e) => return self.fail_missing(&settings, e),
        };
        if let Some(node) = &programs.node {
            let prune = self.prune_supported(node);
            self.update(|s| s.prune_supported = prune);
            if settings.prune_mib > 0 && prune == Some(false) {
                return self.fail(
                    ProblemKind::Settings,
                    format!(
                        "{} has no --prune option (an older build): build a newer latarisd, or \
                         choose a full node",
                        node.display()
                    ),
                    None,
                );
            }
        }
        let versions = Versions {
            node: programs.node.as_deref().and_then(|p| self.version_of(p)),
            wallet: self.version_of(&programs.wallet),
        };
        self.update(|s| s.versions = versions);
        self.miner_seen = programs.miner.is_some();
        self.programs = Some(programs.clone());
        self.refresh_miner_file();
        self.publish_mining(None);
        let ports = (self.env.ports)(settings.network);
        let needs = ports::needed_for(settings.mode, ports);
        if let Some(e) = ports::still_taken(&needs, PORT_PATIENCE) {
            return self.fail(ProblemKind::PortInUse, e, None);
        }
        if let Err(e) = config::claim_datadir(&settings.datadir) {
            return self.fail(
                ProblemKind::StartFailed,
                format!("Cannot create {}: {e}", settings.datadir.display()),
                None,
            );
        }
        if let Err((kind, e)) = self.check_private(&settings) {
            return self.fail(kind, e, None);
        }
        let Some(node) = programs.node else {
            // A remote node: only the wallet service runs here.
            return self.start_wallet();
        };
        let node_args = args::node_args(&settings, ports);
        self.log(&format!("running {} {}", node.display(), show(&node_args)));
        match Proc::spawn("latarisd", &node, &node_args, Source::Node, &self.logs) {
            Ok(p) => {
                self.log(&format!("latarisd started, PID {}", p.pid()));
                self.node = Some(p);
            }
            Err(e) => {
                return self.fail(
                    ProblemKind::of_start(cfg!(windows), &e),
                    format!("Cannot start {}: {e}", node.display()),
                    None,
                );
            }
        }
        self.set_stage(Stage::WaitNode);
        self.set_phase(Phase::Starting, "Waiting for the node");
        self.publish_children();
    }

    /// The programs were not all found (`why`). On Windows, one that the installer put there and is
    /// gone was most likely taken by antivirus software.
    fn fail_missing(&mut self, settings: &Settings, why: String) {
        let gone = if cfg!(windows) {
            config::missing_program(&self.env.search, settings)
        } else {
            None
        };
        match gone {
            Some(p) => self.fail(
                ProblemKind::Blocked,
                format!("{} is missing", p.display()),
                None,
            ),
            None => self.fail(ProblemKind::ProgramMissing, why, None),
        }
    }

    /// The offline signer: find `ltr-wallet-cli` and check the data directory; start nothing.
    fn start_cold(&mut self, settings: &Settings) {
        let cli = match config::locate_cli(&self.env.search, settings) {
            Ok(p) => p,
            Err(e) => return self.fail_missing(settings, e),
        };
        if let Err(e) = config::claim_datadir(&settings.datadir) {
            return self.fail(
                ProblemKind::StartFailed,
                format!("Cannot create {}: {e}", settings.datadir.display()),
                None,
            );
        }
        if let Err((kind, e)) = self.check_private(settings) {
            return self.fail(kind, e, None);
        }
        self.log(&format!(
            "offline signer: no node and no wallet service run, and nothing listens; {} reviews \
             and signs PSLTs with the wallet in {}",
            cli.display(),
            settings.wallet_dir().display()
        ));
        self.set_stage(Stage::Cold);
        self.update(|s| s.cli = Some(cli));
        self.refresh_cold();
        self.publish_children();
    }

    /// Whether the offline signer has a wallet yet (one made with `ltr-wallet-cli create` in a
    /// terminal shows up without a restart).
    fn refresh_cold(&self) {
        let exists = self.settings.as_ref().is_some_and(Settings::wallet_exists);
        self.update(|s| {
            s.cold_wallet = exists;
            s.phase = Phase::Offline;
            if exists {
                "Nothing runs and nothing connects"
            } else {
                "There is no wallet on this computer yet"
            }
            .clone_into(&mut s.step);
        });
    }

    fn start_wallet(&mut self) {
        let (Some(settings), Some(programs)) = (self.settings.clone(), self.programs.clone())
        else {
            return;
        };
        let Some(ports) = self.ports() else { return };
        let wallet_args = args::wallet_args(&settings, ports, &programs.web_dir);
        self.wallet_confirmed = false;
        // The command line is logged; a remote node's password is in the environment, never here.
        self.log(&format!(
            "running {} {}",
            programs.wallet.display(),
            show(&wallet_args)
        ));
        match Proc::spawn_with_env(
            "ltr-walletd",
            &programs.wallet,
            &wallet_args,
            &args::wallet_env(&settings),
            Source::Wallet,
            &self.logs,
        ) {
            Ok(p) => {
                self.log(&format!("ltr-walletd started, PID {}", p.pid()));
                self.wallet = Some(p);
                self.set_stage(Stage::WaitWallet);
                self.set_phase(Phase::Starting, "Waiting for the wallet service");
                self.publish_children();
            }
            Err(e) => self.fail(
                ProblemKind::of_start(cfg!(windows), &e),
                format!("Cannot start {}: {e}", programs.wallet.display()),
                None,
            ),
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one look at everything, read top to bottom"
    )]
    fn tick(&mut self) {
        self.look_at_tor();
        if self.stage == Stage::Cold {
            self.refresh_cold();
            return;
        }
        if matches!(self.stage, Stage::Idle | Stage::Failed) {
            // Keep the node's height current while it runs after a wallet failure.
            if self.stage == Stage::Failed
                && self.node.as_mut().is_some_and(|n| n.exited().is_none())
            {
                self.poll_chain(false);
            }
            self.publish_children();
            return;
        }
        let window = self.ui.wallet_open();
        if let Some(status) = self.node.as_mut().and_then(Proc::exited) {
            self.node_confirmed = false;
            self.mine_wanted = false;
            self.stop_miner();
            self.ui.close_wallet();
            let client = self.stop_client(Child::Wallet);
            self.wallet_confirmed = false;
            if let Some(w) = self.wallet.as_mut() {
                process::stop(
                    w,
                    || rpc_stop(client.as_ref()),
                    self.env.wallet_stop,
                    &self.logs,
                );
            }
            let program = self.programs.as_ref().and_then(|p| p.node.as_deref());
            let kind = ProblemKind::of_exit(cfg!(windows), program);
            if !status.success()
                && self.start_again(kind, &format!("latarisd exited ({status})"), window)
            {
                return;
            }
            return self.fail(
                kind,
                format!("latarisd exited ({status}). Its last lines are below."),
                Some(Source::Node),
            );
        }
        if let Some(status) = self.wallet.as_mut().and_then(Proc::exited) {
            self.wallet_confirmed = false;
            self.ui.close_wallet();
            let hint = if self.mode() == Mode::Remote {
                " If it could not reach the remote node, check the node’s address, port and \
                 credentials in Settings, and that the node runs."
            } else {
                ""
            };
            let program = self.programs.as_ref().map(|p| p.wallet.as_path());
            let kind = ProblemKind::of_exit(cfg!(windows), program);
            if !status.success()
                && self.start_again(kind, &format!("ltr-walletd exited ({status})"), window)
            {
                return;
            }
            return self.fail(
                kind,
                format!("ltr-walletd exited ({status}). Its last lines are below.{hint}"),
                Some(Source::Wallet),
            );
        }
        let local = self.mode() == Mode::Local;
        match self.stage {
            Stage::WaitNode => {
                // First that the port is the node's (once), then that it answers in full.
                if self.confirmed(Child::Node) && self.poll_chain(true) {
                    self.log("latarisd answers on its RPC");
                    self.start_wallet();
                } else if self.stage == Stage::WaitNode {
                    self.note_wait("Waiting for the node");
                }
            }
            Stage::WaitWallet => {
                if local {
                    self.poll_chain(false);
                }
                if self.confirmed(Child::Wallet) {
                    self.log("the wallet service answers");
                    self.set_stage(Stage::Running);
                    self.set_phase(Phase::Running, "Running");
                    // Its port was checked just now.
                    let page = self.pending_path.take();
                    if page.is_some() || self.open_when_ready {
                        self.open_wallet(false, true, page.as_deref());
                    }
                } else if self.stage == Stage::WaitWallet {
                    self.note_wait("Waiting for the wallet service");
                }
            }
            Stage::Running => {
                if local {
                    self.poll_chain(false);
                    self.drive_miner();
                }
                self.poll_wallet();
                self.resume_mining();
            }
            Stage::Idle | Stage::Cold | Stage::Failed => {}
        }
        self.publish_children();
    }

    /// A program stopped by itself while everything ran: start the programs again, so nobody has to
    /// press Restart on a computer that mines alone. Not one that ended in good order: it was asked to
    /// (`lataris-cli stop`, the system shutting down). `false` when it is not the answer: it never got to run, antivirus software took it, or it happened [`Env::max_restarts`] times already.
    /// The wallet window opens again only if it was open (`window`).
    fn start_again(&mut self, kind: ProblemKind, what: &str, window: bool) -> bool {
        self.restarts.retain(|t| t.elapsed() < RESTARTS_WITHIN);
        if self.stage != Stage::Running
            || kind != ProblemKind::Exited
            || self.restarts.len() >= self.env.max_restarts
        {
            return false;
        }
        let Some(settings) = self.settings.clone() else {
            return false;
        };
        self.restarts.push(Instant::now());
        self.open_when_ready = window;
        self.log(&format!(
            "{what}: starting the programs again ({} of at most {} times in {} minutes)",
            self.restarts.len(),
            self.env.max_restarts,
            RESTARTS_WITHIN.as_secs() / 60
        ));
        self.start(settings);
        true
    }

    /// Go on with the mining the person started before the programs were started, once the wallet can
    /// say where its reward goes.
    fn resume_mining(&mut self) {
        let loaded = lock(&self.status)
            .wallet_info
            .as_ref()
            .is_some_and(|w| w.loaded);
        if self.mine_resume && loaded {
            self.mine_resume = false;
            self.log("mining goes on: it was not stopped");
            self.begin_mining();
        }
    }

    fn note_wait(&self, what: &str) {
        let secs = self.stage_since.elapsed().as_secs();
        let step = if secs >= SLOW.as_secs() {
            format!("{what} ({secs} s, see the log)")
        } else {
            what.to_owned()
        };
        self.update(|s| s.step = step);
    }

    /// Whether the Tor of the settings answers, for the screen; a change goes to the log.
    fn look_at_tor(&mut self) {
        // The offline signer connects to nothing, through Tor or otherwise.
        let socks = self
            .settings
            .as_ref()
            .filter(|s| s.mode != Mode::Cold)
            .and_then(|s| s.tor.as_ref())
            .map(|t| t.socks);
        let Some(socks) = socks else {
            if self.tor.take().is_some() {
                self.update(|s| s.tor = None);
            }
            return;
        };
        if self.tor.as_ref().is_none_or(|w| w.addr() != socks) {
            self.tor = Some(tor::Watch::new(socks));
        }
        let every = self.env.poll;
        let answers = self.tor.as_mut().and_then(|w| w.look(every));
        let before = lock(&self.status).tor.clone();
        let found = |v: &tor::View| !matches!(v.state, tor::State::Checking | tor::State::NotFound);
        // The last known peers say nothing once the node has stopped or no longer answers. A height
        // is known of a peer once its handshake is done.
        let runs = self.node.as_mut().is_some_and(|n| n.exited().is_none());
        let has_peer = runs
            && self.node_answers
            && lock(&self.status)
                .chain
                .as_ref()
                .is_some_and(|c| c.peer_height.is_some());
        let view = tor::View {
            address: socks.to_string(),
            state: tor::state(answers, has_peer),
        };
        if before.as_ref() == Some(&view) {
            return;
        }
        match answers {
            Some(true) if !before.as_ref().is_some_and(found) => {
                self.log(&format!("Tor answers at {socks}"));
            }
            Some(false) => self.log(&format!(
                "Tor was not found at {socks}: nothing connects until it answers"
            )),
            _ => {}
        }
        self.update(|s| s.tor = Some(view));
    }

    /// Ask the node for its height and peers (every `poll`, or now with `now`); true if it
    /// answered.
    fn poll_chain(&mut self, now: bool) -> bool {
        // The cookie goes only to a port confirmed as the node's.
        if !self.node_confirmed {
            return false;
        }
        if !now && self.last_poll.is_some_and(|t| t.elapsed() < self.env.poll) {
            return true;
        }
        let Some(c) = self.node_client() else {
            return false;
        };
        self.last_poll = Some(Instant::now());
        let info = c.call("getblockchaininfo", &json!([]));
        self.node_answers = info.is_ok();
        let Ok(info) = info else {
            return false;
        };
        let mut peer_list = Vec::new();
        let (peers, peer_height) = match c.call("getpeerinfo", &json!([])) {
            Ok(Value::Array(list)) => {
                peer_list = peers::parse(&list, MAX_PEERS_SHOWN);
                peer_heights(&list)
            }
            _ => (
                c.call("getconnectioncount", &json!([]))
                    .ok()
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                None,
            ),
        };
        let chain = Chain {
            chain: info
                .get("chain")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            blocks: info.get("blocks").and_then(Value::as_u64).unwrap_or(0),
            headers: info.get("headers").and_then(Value::as_u64).unwrap_or(0),
            peers,
            peer_height,
            pruned: info.get("pruned").and_then(Value::as_bool).unwrap_or(false),
        };
        self.measure_network(&c, &info, &chain);
        self.update(|s| {
            s.chain = Some(chain);
            s.peers = peer_list;
        });
        true
    }

    /// The network's hash rate for the mining card, by the explorer's formula over the node's
    /// recent headers: the work of the last 120 blocks over the seconds they took. Only where the
    /// card is offered, only once the node has caught up with a peer (an old tip says nothing of
    /// the network now), and read again only when the tip changed.
    fn measure_network(&mut self, c: &Client, info: &Value, chain: &Chain) {
        let wanted = miner::offered()
            && self
                .settings
                .as_ref()
                .is_some_and(|s| s.mode == Mode::Local && miner::network_allowed(s.network));
        let caught_up = chain.headers <= chain.blocks + 2
            && chain.peer_height.is_some_and(|p| chain.blocks + 2 >= p);
        let tip_hash = info
            .get("bestblockhash")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.caught_up = wanted && caught_up;
        let (true, true, Some(tip_hash)) = (wanted, caught_up, tip_hash) else {
            self.net_rate = None;
            return;
        };
        if self.net_rate.as_ref().is_some_and(|(h, _)| *h == tip_hash) {
            return;
        }
        let header_of = |v: &Value| -> Option<Header> {
            Some(Header {
                time: v.get("time").and_then(Value::as_u64)?,
                chainwork: minerstats::Work::parse(v.get("chainwork").and_then(Value::as_str)?)?,
            })
        };
        let measured = (|| {
            let base_height = minerstats::rate_base_height(chain.blocks)?;
            let tip = header_of(info)?;
            let base_hash = c.call("getblockhash", &json!([base_height])).ok()?;
            let base_header = c.call("getblockheader", &json!([base_hash, true])).ok()?;
            let base = header_of(&base_header)?;
            minerstats::network_rate(chain.blocks, &tip, base_height, &base)
        })();
        self.net_rate = measured.map(|r| (tip_hash, r));
    }

    /// Read the miner's new output lines: its hash rate and the blocks it found.
    fn read_miner_output(&mut self) {
        let lines = self.logs.after(self.miner_seq, 1_000);
        if let Some(last) = lines.last() {
            self.miner_seq = last.seq;
        }
        for line in lines.iter().filter(|l| l.source == Source::Miner) {
            self.report.take(&line.text);
        }
    }

    fn status_chain(&self) -> Option<Chain> {
        lock(&self.status).chain.clone()
    }

    /// Ask the wallet service for the wallet (every `poll`) and its health (every `health_poll`).
    fn poll_wallet(&mut self) {
        if !self.wallet_confirmed
            || self
                .last_wallet_poll
                .is_some_and(|t| t.elapsed() < self.env.poll)
        {
            return;
        }
        self.last_wallet_poll = Some(Instant::now());
        let Some(c) = self.wallet_client() else {
            return;
        };
        let Ok(v) = c.call("getwalletinfo", &json!([])) else {
            return;
        };
        let info = wallet_summary(&v);
        let loaded = info.loaded;
        // The wallet is up to date with the node, and the node with the network: what it finds
        // now is new, not history it is only now reading.
        let caught_up = !info.scanning
            && info.synced_height.is_some()
            && info.synced_height >= info.node_height
            && self
                .status_chain()
                .is_none_or(|c| c.peer_height.is_none_or(|p| c.blocks + 2 >= p));
        self.update(|s| s.wallet_info = Some(info));
        if !loaded {
            self.last_health_poll = None;
            self.watcher.reset();
            self.update(|s| {
                s.backup = None;
                s.health_note = None;
                s.payments.clear();
            });
            return;
        }
        if let Ok(list) = c.call("listtransactions", &json!([PAYMENTS_READ])) {
            let txs = payments::parse(&list);
            for event in self.watcher.observe(&txs, caught_up) {
                self.ui.payment(&event);
            }
            let recent = payments::recent(&txs);
            self.update(|s| s.payments = recent);
        }
        if self
            .last_health_poll
            .is_some_and(|t| t.elapsed() < self.env.health_poll)
        {
            return;
        }
        self.last_health_poll = Some(Instant::now());
        match c.call("getwallethealth", &json!([])) {
            Ok(v) => {
                let backup = backup_from_health(&v);
                self.update(|s| {
                    s.backup = backup;
                    s.health_note = None;
                });
            }
            Err(rpc::RpcError::Rpc { code, .. }) if code == METHOD_NOT_FOUND => {
                self.update(|s| {
                    s.backup = None;
                    s.health_note = Some(
                        "This wallet service is an older version (no getwallethealth), so the app \
                         cannot tell when the recovery words were last checked."
                            .to_owned(),
                    );
                });
            }
            // Asked again after `health_poll`.
            Err(_) => {}
        }
    }

    /// A call from the app's screen to the running wallet service.
    fn wallet_call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        if self.stage != Stage::Running || !self.wallet_confirmed {
            return Err("The wallet service is not running".to_owned());
        }
        let c = self
            .wallet_client()
            .ok_or_else(|| "The wallet service is not running".to_owned())?;
        let r = c
            .with_timeout(WALLET_CALL_TIMEOUT)
            .call(method, params)
            .map_err(|e| match e {
                rpc::RpcError::Rpc { message, .. } => message,
                other => other.to_string(),
            });
        self.log(&match &r {
            Ok(_) => format!("{method}: done"),
            Err(e) => format!("{method}: {e}"),
        });
        // Show the result at once.
        self.last_wallet_poll = None;
        self.last_health_poll = None;
        self.poll_wallet();
        r
    }

    /// Open (or, with `sign_in`, sign in again) the wallet window. Before the page loads, the
    /// wallet port is checked again, unless `just_checked` (the service became ready this tick).
    fn open_wallet(&mut self, sign_in: bool, just_checked: bool, path: Option<&str>) {
        if self.stage != Stage::Running {
            self.log("the wallet window opens once the wallet service runs");
            return;
        }
        // An empty watch-only directory: the web wallet would offer to create or restore a
        // spending wallet there. The watch-only wallet is made from a bundle on the app's screen.
        if self
            .settings
            .as_ref()
            .is_some_and(|s| s.watch_only && !s.wallet_exists())
        {
            self.log(
                "no watch-only wallet yet: create it from a watch-key bundle on the app's screen; \
                 the wallet window opens after that",
            );
            return;
        }
        let open = self.ui.wallet_open();
        if open && !sign_in && path.is_none() {
            self.ui.focus_wallet();
            return;
        }
        let (Some(client), Some(ports)) = (self.wallet_client(), self.ports()) else {
            return;
        };
        if !just_checked {
            match self.check(Child::Wallet) {
                Identity::Confirmed => {}
                // Refused: everything stopped, and the problem says why.
                Identity::Impostor(_) => return,
                Identity::Unsettled(e) => {
                    self.log(&format!(
                        "cannot confirm that port {} is this app’s wallet service ({e}): the \
                         wallet page is not loaded",
                        ports.wallet
                    ));
                    return;
                }
            }
        }
        // A wallet in `watch-only/` is not watch-only because of where it is: a spending wallet
        // restored or copied there would get a window that can send coins, under a screen that
        // says this wallet cannot spend. Ask the service what it has loaded, now.
        if self.settings.as_ref().is_some_and(|s| s.watch_only) {
            let kind = client
                .call("getwalletinfo", &json!([]))
                .map(|v| wallet_summary(&v));
            if let Err(e) = watch_only_check(kind.as_ref().map_err(ToString::to_string)) {
                if open {
                    self.ui.close_wallet();
                    self.publish_children();
                }
                self.log(&e);
                return;
            }
        }
        // A fresh one-time token for each window: a used one cannot sign in again.
        let token = match client.call("websignin", &json!([])) {
            Ok(v) => v
                .get("token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            Err(e) => {
                self.log(&format!("the wallet service gave no sign-in token: {e}"));
                return;
            }
        };
        if !rpc::is_sign_in_token(&token) {
            self.log("the wallet service sent a sign-in token of an unexpected form");
            return;
        }
        // The page's own address, then the token: the page trades it for a session whatever the page.
        let url = format!(
            "http://127.0.0.1:{}{}#token={token}",
            ports.wallet,
            path.unwrap_or("/")
        );
        if open {
            self.ui.navigate_wallet(&url, ports.wallet);
            self.ui.focus_wallet();
            self.log("signed the wallet window in again (with a new one-time token)");
        } else {
            self.ui.show_wallet(&url, ports.wallet);
            self.log("opened the wallet window (signed in with a one-time token)");
        }
        self.publish_children();
    }

    /// A `lataris:` link, checked: open the wallet at its page once the wallet service runs. A
    /// payment being written on the open window's Send page is replaced only once the person agrees
    /// (`confirmed`).
    fn open_link(&mut self, path: String, confirmed: bool) {
        if self.mode() == Mode::Cold {
            self.log("the offline signer has no wallet window: the payment link was not opened");
            return;
        }
        if self.stage == Stage::Running {
            let sending = self.ui.wallet_open()
                && self
                    .ui
                    .wallet_page()
                    .is_some_and(|p| p.trim_end_matches('/') == "/send");
            if sending && !confirmed {
                self.log("a payment link arrived while a payment is being written: the person is asked first");
                self.ui.focus_wallet();
                self.ui.ask_to_replace_send(path);
                return;
            }
            self.open_wallet(false, false, Some(&path));
        } else {
            self.log("the payment link opens once the wallet service runs");
            self.pending_path = Some(path);
        }
    }

    /// The share of the processor "Mine testnet coins" would use, in threads.
    fn mine_threads(&self) -> usize {
        miner::threads((self.env.cores)(), self.mine_percent)
    }

    /// The person pressed Start or Stop.
    fn ask_mining(&mut self, on: bool, percent: u8) {
        self.mine_percent = percent.clamp(1, 100);
        self.mine_resume = false;
        self.mine_failures = 0;
        self.mine_retry_at = None;
        self.mine_wish = None;
        if !on {
            self.mine_wanted = false;
            self.stop_miner();
            self.publish_mining(None);
            return;
        }
        let possible = self.settings.as_ref().is_some_and(|s| {
            s.mode == Mode::Local && miner::offered() && miner::network_allowed(s.network)
        });
        if possible && matches!(self.stage, Stage::WaitNode | Stage::WaitWallet) {
            // The programs are just starting (again): mining starts with the wallet.
            self.mine_wish = self.settings.as_ref().map(|s| s.network);
            self.mine_resume = true;
            self.publish_mining(None);
            return;
        }
        self.begin_mining();
        // What was refused is not a wish to come back to later.
        if self.mine_wanted {
            self.mine_wish = self.settings.as_ref().map(|s| s.network);
        }
    }

    /// Start mining, or say why not.
    fn begin_mining(&mut self) {
        let refusal = match (&self.settings, &self.programs) {
            _ if self.stage != Stage::Running => Some("mining starts once the wallet service runs"),
            (Some(s), _) if s.mode != Mode::Local => Some("mining needs the app's own node"),
            (Some(s), _) if !miner::network_allowed(s.network) => {
                Some("mining is for main and Testnet")
            }
            (_, Some(p)) if p.miner.is_none() && self.env.miner_guard.is_none() => {
                Some("this app has no miner")
            }
            (Some(_), Some(_)) => None,
            _ => Some("mining needs the settings first"),
        };
        if let Some(why) = refusal {
            self.log(why);
            self.mine_wanted = false;
            self.publish_mining(Some(why.to_owned()));
            return;
        }
        if self.env.miner_guard.is_some() {
            self.refresh_miner_file();
            if self.miner_file != MinerFile::Ready {
                self.log("mining needs the miner's file: choose ltr-miner.exe first");
                self.mine_wanted = false;
                self.publish_mining(None);
                return;
            }
        }
        self.mine_wanted = true;
        let network = self
            .settings
            .as_ref()
            .map_or("", |s| s.network.display_name());
        self.log(&format!(
            "mining on {network} with {} thread(s)",
            self.mine_threads()
        ));
        // Starts (or waits for the charger) on this tick, not on the next.
        self.last_power = None;
        self.drive_miner();
    }

    /// Start or stop the miner as the wish, the network and the power say.
    fn drive_miner(&mut self) {
        self.read_miner_output();
        if let Some(status) = self.miner.as_mut().and_then(Proc::exited) {
            self.miner = None;
            // Antivirus software that removes or blocks a running miner ends it too.
            self.refresh_miner_file();
            if self.env.miner_guard.is_some() && self.miner_file != MinerFile::Ready {
                self.mine_wanted = false;
                self.log(&format!("ltr-miner exited ({status}): mining is off"));
                self.publish_mining(Some(format!("The miner stopped ({status}). See the log.")));
            } else {
                self.retry_miner(&format!("ltr-miner exited ({status})"));
            }
            return;
        }
        let Some(network) = self.settings.as_ref().map(|s| s.network) else {
            return;
        };
        if self
            .last_power
            .is_none_or(|t| t.elapsed() >= self.env.power_every)
        {
            self.on_battery = (self.env.power)();
            self.last_power = Some(Instant::now());
        }
        match miner::decide(self.mine_wanted, network, self.on_battery) {
            miner::Action::Run if self.miner.is_none() => {
                if self.mine_retry_at.is_none_or(|t| Instant::now() >= t) {
                    self.mine_retry_at = None;
                    self.start_miner();
                }
            }
            miner::Action::Run => {}
            miner::Action::Pause | miner::Action::Stop => {
                if self.miner.is_some() {
                    self.log(if self.mine_wanted {
                        "the computer runs on battery: mining waits for the charger"
                    } else {
                        "mining stopped"
                    });
                }
                self.stop_miner();
            }
        }
        self.publish_mining(None);
    }

    /// The miner stopped by itself or did not start: start it again, after a pause that grows while it
    /// keeps happening.
    fn retry_miner(&mut self, what: &str) {
        let (_, most) = self.env.miner_retry;
        if self.mine_started.take().is_some_and(|t| t.elapsed() > most) {
            self.mine_failures = 0;
        }
        self.mine_failures = self.mine_failures.saturating_add(1);
        let pause = retry_pause(self.env.miner_retry, self.mine_failures);
        self.mine_retry_at = Some(Instant::now() + pause);
        self.log(&format!(
            "{what}: it is started again in {} s",
            pause.as_secs()
        ));
        self.publish_mining(None);
    }

    fn start_miner(&mut self) {
        let (Some(settings), Some(Some(program)), Some(ports)) = (
            self.settings.clone(),
            self.programs.as_ref().map(|p| p.miner.clone()),
            self.ports(),
        ) else {
            return;
        };
        if self.mine_address.is_none() {
            let address = self.wallet_client().and_then(|c| {
                c.call("getreceiveaddress", &json!([]))
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
            });
            let loaded = lock(&self.status)
                .wallet_info
                .as_ref()
                .is_some_and(|w| w.loaded);
            if address.is_none() && loaded {
                self.retry_miner("the wallet did not give an address to mine to");
                return;
            }
            if address.is_none() {
                self.mine_wanted = false;
                self.log("mining needs a wallet: create or restore one first");
                self.publish_mining(Some(
                    "Mining pays the wallet. Create or restore a wallet first.".to_owned(),
                ));
                return;
            }
            self.mine_address = address;
        }
        let Some(address) = self.mine_address.clone() else {
            return;
        };
        let (total, free) = miner::memory();
        let mode = miner::mode(total, free);
        let miner_args = miner::args(&settings, ports, self.mine_threads(), &address, mode);
        // The copy in the app's folder is hashed again immediately before it is started (Windows),
        // after everything slow above, so what is checked is what runs.
        if self.env.miner_guard.is_some() {
            self.refresh_miner_file();
            if self.miner_file != MinerFile::Ready {
                self.mine_wanted = false;
                self.log("not starting ltr-miner: its file is missing or is not the expected one");
                self.publish_mining(None);
                return;
            }
        }
        self.log(&format!(
            "running {} (mining to this wallet, RandomX {mode} mode)",
            program.display()
        ));
        // The last run's rate is not this run's: the card shows none until the new miner reports.
        self.report.hashrate = None;
        self.miner_refused = None;
        match Proc::spawn(
            "ltr-miner",
            &program,
            &miner_args,
            Source::Miner,
            &self.logs,
        ) {
            Ok(p) => {
                self.log(&format!("ltr-miner started, PID {}", p.pid()));
                self.miner = Some(p);
                self.mine_started = Some(Instant::now());
            }
            // Gone or blocked: that needs the person.
            Err(e)
                if minerinstall::antivirus_error(&e)
                    || e.kind() == std::io::ErrorKind::NotFound =>
            {
                self.mine_wanted = false;
                self.log(&format!("cannot start {}: {e}", program.display()));
                if self.env.miner_guard.is_some() {
                    self.miner_file = MinerFile::Blocked;
                }
                self.publish_mining(Some(format!("The miner did not start: {e}")));
            }
            Err(e) => self.retry_miner(&format!("cannot start {}: {e}", program.display())),
        }
    }

    /// Stop the miner (SIGTERM, then a kill): it has no RPC and holds no state.
    fn stop_miner(&mut self) {
        if let Some(mut p) = self.miner.take() {
            let policy = self.env.miner_stop;
            if p.terminate() {
                p.wait_for(policy.after_term);
            }
            if p.exited().is_none() {
                self.log("ltr-miner did not stop in time: killing it");
                p.kill();
            }
        }
    }

    fn publish_mining(&mut self, note: Option<String>) {
        let offered = miner::offered()
            && self
                .settings
                .as_ref()
                .is_some_and(|s| s.mode == Mode::Local && miner::network_allowed(s.network))
            && self
                .programs
                .as_ref()
                .is_some_and(|p| p.miner.is_some() || self.env.miner_guard.is_some());
        let state = if self.miner.as_mut().is_some_and(|p| p.exited().is_none()) {
            miner::State::Running
        } else if self.mine_wanted && self.on_battery == Some(true) {
            miner::State::PausedOnBattery
        } else if self.mine_wanted || self.mine_wish.is_some() {
            // Wanted and not running, whatever the reason: the card must offer Stop.
            miner::State::Waiting
        } else {
            miner::State::Off
        };
        let threads = self.mine_threads();
        self.read_miner_output();
        let network = self.settings.as_ref().map(|s| s.network);
        let height = self.status_chain().map(|c| c.blocks);
        let rules = network.map(minerstats::rules);
        let hashrate = (state == miner::State::Running)
            .then_some(self.report.hashrate)
            .flatten();
        let found = self.report.found.clone();
        let net = self.net_rate.as_ref().map(|(_, r)| *r);
        let miner_file = self.miner_file;
        // The height is the chain's only once the node has caught up with a peer: before, "blocks left"
        // would count from a height the network passed long ago.
        let launch = network
            .zip(height.filter(|_| self.caught_up))
            .and_then(|(n, h)| minerstats::launch(n, h));
        let refused = self.miner_refused;
        self.update(|s| {
            let keep = s.mining.note.take();
            s.mining = MiningView {
                offered,
                state,
                threads,
                hashrate,
                found,
                height,
                network_hashrate: net.map(|r| r.hashes_per_second),
                block_hashes: net.map(|r| r.hashes_per_block),
                launch,
                block_seconds: rules.map_or(0, |r| r.block_seconds),
                maturity: rules.map_or(0, |r| r.maturity),
                miner_file,
                refused,
                // A note stays until mining is asked for again.
                note: note.or_else(|| {
                    if state == miner::State::Off {
                        keep
                    } else {
                        None
                    }
                }),
            };
        });
    }

    /// Where the miner goes in the app's folder: the first directory the programs are searched in.
    fn miner_target(&self) -> Option<PathBuf> {
        let dir = self
            .env
            .search
            .bin_dirs(self.settings.as_ref()?)
            .into_iter()
            .next()?;
        Some(dir.join(format!(
            "{}{}",
            config::MINER_BIN,
            std::env::consts::EXE_SUFFIX
        )))
    }

    /// Read the miner's file again (its hash, when the build checks one): at the start, after a
    /// file was chosen, and before every start of the miner. Builds that carry their miner are
    /// always ready.
    fn refresh_miner_file(&mut self) {
        let Some(guard) = self.env.miner_guard.clone() else {
            self.miner_file = MinerFile::Ready;
            return;
        };
        let target = self.miner_target();
        let state = match (&guard.expected, &target) {
            (None, _) => MinerFile::NotAvailable,
            (_, None) => MinerFile::Missing,
            (Some(expected), Some(path)) => match minerinstall::check(path, expected) {
                Installed::Ready => {
                    self.miner_seen = true;
                    MinerFile::Ready
                }
                Installed::Missing if self.miner_seen => MinerFile::Blocked,
                Installed::Missing => MinerFile::Missing,
                Installed::Changed => MinerFile::Changed,
                Installed::Blocked => MinerFile::Blocked,
                Installed::Unreadable(why) => {
                    self.log(&format!("cannot read {}: {why}", path.display()));
                    MinerFile::Blocked
                }
            },
        };
        if state != self.miner_file {
            self.log(&format!("the miner's file: {state:?}"));
        }
        self.miner_file = state;
        if let Some(p) = self.programs.as_mut() {
            p.miner = target.filter(|_| state == MinerFile::Ready);
        }
    }

    /// The person chose a file as the miner. [`Supervisor::accept_miner`] has already read it and
    /// compared its SHA-256 (off this thread): copy it if it was the expected one.
    fn accept_miner(
        &mut self,
        file: Option<Result<minerinstall::Accepted, Refusal>>,
    ) -> Result<MinerFile, String> {
        if self.env.miner_guard.is_none() {
            return Err("this app carries its own miner".to_owned());
        }
        let Some(file) = file else {
            // No hash in this build: nothing can be accepted.
            self.refresh_miner_file();
            self.publish_mining(None);
            return Ok(self.miner_file);
        };
        let accepted = match file {
            Ok(accepted) => accepted,
            Err(refusal) => {
                // The copy that was there (if any) is as it was, and a running miner runs on. The
                // log says only that a file was not taken, not what the path was or why.
                self.log("the chosen file was not taken");
                self.refresh_miner_file();
                self.miner_refused = Some(refusal.file());
                let detail = match &refusal {
                    Refusal::CopyFailed(e) => Some(e.clone()),
                    Refusal::Unreadable(_) | Refusal::Blocked | Refusal::WrongFile => None,
                };
                self.publish_mining(detail);
                return Ok(refusal.file());
            }
        };
        let Some(target) = self.miner_target() else {
            return Err("the app has no folder for the miner yet: start the app first".to_owned());
        };
        // The file is the miner. A running miner is a file Windows will not replace: stop it now.
        self.mine_wanted = false;
        self.stop_miner();
        match minerinstall::install(&accepted, &target) {
            Ok(()) => {
                self.log(&format!(
                    "ltr-miner.exe accepted and copied to {}",
                    target.display()
                ));
                self.miner_seen = true;
                self.miner_refused = None;
                self.refresh_miner_file();
                self.update(|s| s.mining.note = None);
                // Mining that waited for this file, or that was stopped to replace it, goes on.
                self.mine_resume = self.mine_wish.is_some();
                self.publish_mining(None);
                Ok(self.miner_file)
            }
            Err(refusal) => {
                self.log("the chosen file is the miner, but it could not be copied");
                self.refresh_miner_file();
                self.miner_refused = Some(refusal.file());
                let detail = match &refusal {
                    Refusal::CopyFailed(e) => Some(e.clone()),
                    Refusal::Unreadable(_) | Refusal::Blocked | Refusal::WrongFile => None,
                };
                self.update(|s| s.mining.note = None);
                self.publish_mining(detail);
                Ok(refusal.file())
            }
        }
    }

    /// Stop the wallet service, then the node.
    fn stop_children(&mut self) {
        self.mine_wanted = false;
        self.stop_miner();
        self.node_answers = false;
        // A child whose port is not confirmed as its own gets no RPC `stop`: SIGTERM instead.
        let wallet_client = self.stop_client(Child::Wallet);
        let node_client = self.stop_client(Child::Node);
        self.node_confirmed = false;
        self.wallet_confirmed = false;
        if self.node.is_none() && self.wallet.is_none() {
            return;
        }
        self.set_stage(Stage::Idle);
        self.ui.close_wallet();
        self.set_phase(Phase::Stopping, "Stopping the wallet service");
        let (wallet_stop, node_stop) = (self.env.wallet_stop, self.env.node_stop);
        let logs = Arc::clone(&self.logs);
        let status = Arc::clone(&self.status);
        let outcomes = stop_in_order(
            self.wallet.as_mut(),
            || rpc_stop(wallet_client.as_ref()),
            wallet_stop,
            self.node.as_mut(),
            || rpc_stop(node_client.as_ref()),
            node_stop,
            &logs,
            || "Stopping the node".clone_into(&mut lock(&status).step),
        );
        for (name, how) in outcomes {
            self.log(&format!("{name}: {}", describe(how)));
        }
        self.wallet = None;
        self.node = None;
        self.update(|s| {
            s.chain = None;
            s.wallet_info = None;
            s.backup = None;
        });
        self.publish_children();
    }
}

/// From `getpeerinfo`: how many peers, and the highest chain one that finished its handshake has
/// shown (`startingheight`, or `synced_headers` if higher).
fn peer_heights(list: &[Value]) -> (u64, Option<u64>) {
    let height = list
        .iter()
        .filter(|p| p.get("handshake").and_then(Value::as_bool) == Some(true))
        .map(|p| {
            let start = p.get("startingheight").and_then(Value::as_u64).unwrap_or(0);
            let synced = p.get("synced_headers").and_then(Value::as_u64).unwrap_or(0);
            start.max(synced)
        })
        .max();
    (list.len() as u64, height)
}

/// JSON-RPC's "method not found".
const METHOD_NOT_FOUND: i64 = -32_601;

/// The wallet, from `getwalletinfo`.
/// Whether a watch-only app may open the wallet window on this wallet: only on one the service
/// reports as `watchonly`. Otherwise, why not.
fn watch_only_check(info: Result<&WalletSummary, String>) -> Result<(), String> {
    match info {
        Ok(w) if w.loaded && w.kind.as_deref() == Some("watchonly") => Ok(()),
        Ok(w) if w.loaded => Err(format!(
            "the wallet in the watch-only directory is not a watch-only wallet (ltr-walletd says \
             its kind is {}): it may hold keys that can spend, so the wallet window does not open. \
             Move that wallet out of the watch-only directory, or turn watch-only off",
            w.kind.as_deref().unwrap_or("not given")
        )),
        Ok(_) => Err(
            "no watch-only wallet is loaded yet: create it from a watch-key bundle on the app's \
             screen; the wallet window opens after that"
                .to_owned(),
        ),
        Err(e) => Err(format!(
            "cannot ask the wallet service which wallet it has (the wallet window stays shut): {e}"
        )),
    }
}

fn wallet_summary(v: &Value) -> WalletSummary {
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    WalletSummary {
        loaded: v.get("loaded").and_then(Value::as_bool).unwrap_or(false),
        kind: text("kind"),
        synced_height: v.get("synced_height").and_then(Value::as_u64),
        node_height: v.get("node_height").and_then(Value::as_u64),
        sync_error: text("sync_error"),
        scanning: ["restore_scanning", "rescanning"]
            .iter()
            .any(|k| v.get(k).and_then(Value::as_bool).unwrap_or(false)),
    }
}

/// The backup's state, from `getwallethealth` (none if it has no `backup`).
fn backup_from_health(v: &Value) -> Option<Backup> {
    let b = v.get("backup")?;
    Some(Backup {
        has_words: b.get("has_words").and_then(Value::as_bool)?,
        last_verified: b.get("last_verified").and_then(Value::as_u64),
        days_since: b.get("days_since").and_then(Value::as_u64),
        check_due: b.get("check_due").and_then(Value::as_bool)?,
        reminder_days: b.get("reminder_days").and_then(Value::as_u64).unwrap_or(90),
    })
}

fn describe(how: Stopped) -> &'static str {
    match how {
        Stopped::AlreadyExited => "had already exited",
        Stopped::ByRpc => "stopped (RPC stop)",
        #[cfg(unix)]
        Stopped::ByTerm => "stopped after SIGTERM",
        #[cfg(windows)]
        Stopped::ByTerm => "stopped after Ctrl-Break",
        Stopped::Killed => "killed after the timeout",
    }
}

fn rpc_stop(client: Option<&Client>) -> Result<(), String> {
    client
        .ok_or_else(|| "not asked: its port is not confirmed as its own".to_owned())?
        .with_timeout(Duration::from_secs(5))
        .call("stop", &json!([]))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Stop the wallet service, then the node: the wallet follows the node, so it goes first.
#[allow(clippy::too_many_arguments)]
pub fn stop_in_order(
    wallet: Option<&mut Proc>,
    wallet_rpc_stop: impl FnOnce() -> Result<(), String>,
    wallet_policy: StopPolicy,
    node: Option<&mut Proc>,
    node_rpc_stop: impl FnOnce() -> Result<(), String>,
    node_policy: StopPolicy,
    logs: &Logs,
    between: impl FnOnce(),
) -> Vec<(&'static str, Stopped)> {
    let mut out = Vec::new();
    if let Some(w) = wallet {
        out.push((
            w.name,
            process::stop(w, wallet_rpc_stop, wallet_policy, logs),
        ));
    }
    between();
    if let Some(n) = node {
        out.push((n.name, process::stop(n, node_rpc_stop, node_policy, logs)));
    }
    out
}

fn show(args: &[std::ffi::OsString]) -> String {
    args.iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

// The fake programs are shell scripts: these tests run on unix.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::config::Network;
    use crate::testutil::{TempDir, pid_alive, write_program};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    const FAST: StopPolicy = StopPolicy {
        after_rpc: Duration::from_secs(5),
        after_term: Duration::from_millis(500),
    };

    #[derive(Default, Clone)]
    struct FakeUi {
        open: Arc<AtomicBool>,
        urls: Arc<Mutex<Vec<String>>>,
        navigations: Arc<Mutex<Vec<String>>>,
        closes: Arc<Mutex<u32>>,
        told: Arc<Mutex<Vec<payments::Event>>>,
        /// The page the wallet window shows (its path).
        page: Arc<Mutex<Option<String>>>,
        /// Links the person was asked about.
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Ui for FakeUi {
        fn payment(&self, event: &payments::Event) {
            lock(&self.told).push(event.clone());
        }
        fn wallet_page(&self) -> Option<String> {
            lock(&self.page).clone()
        }
        fn ask_to_replace_send(&self, path: String) {
            lock(&self.asked).push(path);
        }
        fn wallet_open(&self) -> bool {
            self.open.load(Ordering::SeqCst)
        }
        fn show_wallet(&self, url: &str, _port: u16) {
            self.open.store(true, Ordering::SeqCst);
            lock(&self.urls).push(url.to_owned());
        }
        fn navigate_wallet(&self, url: &str, _port: u16) {
            assert!(
                self.open.load(Ordering::SeqCst),
                "navigates only an open window"
            );
            lock(&self.navigations).push(url.to_owned());
        }
        fn focus_wallet(&self) {}
        fn close_wallet(&self) {
            self.open.store(false, Ordering::SeqCst);
            *lock(&self.closes) += 1;
        }
    }

    /// A fake latarisd and ltr-walletd in one Python script: before anything else it appends its
    /// arguments to `<bin>/<name>.ran` (so every run shows, `--help` included); it writes its cookie
    /// where the real programs do, answers the JSON-RPC calls the supervisor makes (checking the
    /// cookie: each refusal adds a line to `<datadir>/<name>.refused`), and on `stop` appends its
    /// name to `<datadir>/stops` and exits. With `<datadir>/<name>.impostor` it plays another
    /// program on the port, one that cannot read the cookie: `accept` takes any password, `refuse`
    /// none.
    const FAKE: &str = r#"#!/usr/bin/env -S python3 -I
import http.server, json, os, sys, base64
name = os.path.basename(sys.argv[0])
a = sys.argv[1:]
with open(os.path.abspath(sys.argv[0]) + ".ran", "a") as f:
    f.write(" ".join(a) + "\n")
opt = lambda k: a[a.index(k) + 1]
net, datadir, port = opt("--network"), opt("--datadir"), int(opt("--rpcport"))
if name == "latarisd":
    d = os.path.join(datadir, net)
elif "--walletdir" in a:
    d = opt("--walletdir")
else:
    d = os.path.join(datadir, net, "wallet")
os.makedirs(d, exist_ok=True)
with open(os.path.join(datadir, name + ".argv"), "w") as f:
    f.write("\n".join(a) + "\n")
with open(os.path.join(datadir, name + ".env"), "w") as f:
    f.write(os.environ.get("LTR_NODE_RPCPASSWORD", "unset"))
secret = "__cookie__:" + os.urandom(32).hex()
with open(os.path.join(d, ".cookie"), "w") as f:
    f.write(secret)
want = "Basic " + base64.b64encode(secret.encode()).decode()
role = os.path.join(datadir, name + ".impostor")
impostor = open(role).read().strip() if os.path.exists(role) else ""
def from_file(n):
    p = os.path.join(datadir, n)
    return json.load(open(p)) if os.path.exists(p) else None
def answer(m, params):
    if m == "getwalletinfo":
        return from_file("walletinfo.json") or {"loaded": False}, None
    if m == "getwallethealth":
        h = from_file("health.json")
        return (h, None) if h else (None, (-32601, "method not found: " + m))
    if m in ("createwatchonly", "importwatchkeys"):
        with open(os.path.join(datadir, "calls"), "a") as f:
            f.write(json.dumps([m, params]) + "\n")
        if params[0].get("network") != net:
            return None, (-4, "the bundle is for " + str(params[0].get("network")) + ", not " + net)
        if m == "createwatchonly":
            open(os.path.join(d, "wallet.redb"), "w").close()
        return {"keys": len(params[0]["keys"])}, None
    if m == "listtransactions":
        return (from_file("transactions.json") or []), None
    if m == "getblockhash":
        return "%064x" % params[0], None
    if m == "getblockheader":
        h = int(params[0], 16)
        return {"time": 1700000000 + 60 * h, "chainwork": "%064x" % (6000 * (h + 1))}, None
    r = {"getblockchaininfo": from_file("chaininfo.json") or {"chain": net, "blocks": 12, "headers": 15, "pruned": False},
         "getconnectioncount": 2,
         "getreceiveaddress": "tlt1qpzry9x8gf2tvdw0s3jn54khce6mua7l",
         "getpeerinfo": [{"handshake": True, "startingheight": 20, "synced_headers": None,
                          "network": "ipv4", "inbound": False, "connection_type": "outbound",
                          "transport_protocol_type": "v2", "pingtime": 0.05, "addr": "203.0.113.9:47433"},
                         {"handshake": False, "startingheight": 0, "synced_headers": None}],
         "websignin": {"token": "ab" * 32, "expires_in": 600}, "stop": "stopping"}
    return (r[m], None) if m in r else (None, (-32601, "method not found: " + m))
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *x): pass
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if not {"accept": True, "refuse": False}.get(impostor, self.headers.get("Authorization") == want):
            with open(os.path.join(datadir, name + ".refused"), "a") as f:
                f.write("refused\n")
            self.send_response(401); self.send_header("Content-Length", "0"); self.end_headers(); return
        m = body["method"]
        result, err = answer(m, body.get("params"))
        if err:
            reply = {"jsonrpc": "2.0", "id": 1, "error": {"code": err[0], "message": err[1]}}
        else:
            reply = {"jsonrpc": "2.0", "id": 1, "result": result}
        out = json.dumps(reply).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(out))); self.end_headers()
        self.wfile.write(out); self.wfile.flush()
        if m == "stop":
            with open(os.path.join(datadir, "stops"), "a") as f:
                f.write(name + "\n")
            os._exit(0)
print(name + " listening", flush=True)
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;

    /// The end-to-end tests run a fake node written in Python: without python3 they fail rather
    /// than pass without running.
    fn need_python() {
        let ok = Command::new("python3")
            .arg("-c")
            .arg("pass")
            .status()
            .is_ok_and(|s| s.success());
        assert!(
            ok,
            "python3 is needed for the supervisor's end-to-end tests (the fake latarisd and \
             ltr-walletd are a Python script); install it, or skip these tests by name"
        );
    }

    struct Fixture {
        dir: TempDir,
        settings: Settings,
        env: Env,
    }

    /// Three free ports for one test, kept apart from the networks' real ports and from every
    /// other test's.
    ///
    /// They come from below the system's ephemeral range (32768 and up on Linux, 49152 and up on
    /// macOS), never from binding `127.0.0.1:0`: a port the system hands out that way and the test
    /// then lets go of returns to the ephemeral range, where any later `bind(…:0)` in this parallel
    /// run (another test's ports, the port and RPC tests' own listeners) or elsewhere on the
    /// machine can be given it before the fake programs bind it, and the start then fails with
    /// `PortInUse`. Below that range only a program that asks for the port by number gets it.
    /// Within the run a counter hands each port out once; the counter starts at an offset from
    /// the process id, so two runs at once start apart.
    ///
    /// A port another program listens on is skipped. That is checked by connecting, not by
    /// binding as `ports::is_free` does: a listener bound for the check could be copied into a
    /// child that another test thread forks at that moment, and stay open there until the child
    /// runs its program, just when the supervisor binds the same port for its own check.
    fn free_ports() -> Ports {
        const FIRST: u32 = 20_000;
        const SPAN: u32 = 12_000;
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let start = std::process::id() % SPAN;
        let take = || {
            for _ in 0..SPAN {
                let i = NEXT.fetch_add(1, Ordering::Relaxed) % SPAN;
                let port = u16::try_from(FIRST + (start + i) % SPAN).unwrap();
                let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                if std::net::TcpStream::connect_timeout(&at, Duration::from_millis(500)).is_err() {
                    return port;
                }
            }
            panic!("no free port from {FIRST} to {}", FIRST + SPAN - 1);
        };
        Ports {
            rpc: take(),
            p2p: take(),
            wallet: take(),
        }
    }

    fn fixture(tag: &str, ports: fn(Network) -> Ports) -> Fixture {
        let dir = TempDir::new(tag);
        let bin = dir.path().join("bin");
        let web = dir.path().join("web");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
        for name in [config::NODE_BIN, config::WALLET_BIN] {
            write_program(&bin.join(name), FAKE);
        }
        // The offline signer's program: it is only looked for, never run, by the supervisor.
        let cli = bin.join(config::CLI_BIN);
        std::fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Settings {
            network: Network::Regtest,
            datadir: dir.path().join("data"),
            prune_mib: 0,
            peers: Vec::new(),
            bin_dir: Some(bin),
            web_dir: Some(web),
            mode: Mode::Local,
            remote: None,
            watch_only: false,
            accept_incoming: false,
            swap_esplora: None,
            swap_eth_rpc: None,
            swap_eth_deployment: None,
            tor: None,
        };
        let env = Env {
            search: SearchPath::default(),
            ports,
            tick: Duration::from_millis(50),
            poll: Duration::from_millis(200),
            health_poll: Duration::from_millis(200),
            wallet_stop: FAST,
            node_stop: FAST,
            miner_stop: FAST,
            power: || Some(false),
            power_every: Duration::from_millis(100),
            cores: || 8,
            log_dir: None,
            miner_guard: None,
            resume_mining: None,
            miner_retry: (Duration::from_millis(100), Duration::from_millis(400)),
            max_restarts: 3,
            in_tray: false,
        };
        Fixture { dir, settings, env }
    }

    fn wait_until(sup: &Supervisor, what: &str, f: impl Fn(&Status) -> bool) -> Status {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let s = sup.status();
            if f(&s) {
                return s;
            }
            assert!(Instant::now() < end, "timed out waiting for {what}: {s:#?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn starts_both_signs_in_and_stops_the_wallet_service_first() {
        need_python();
        // `Env::ports` is a plain function: each test takes its own ports, chosen once.
        let f = fixture("happy", |_| *HAPPY_PORTS);
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "running", |s| {
            s.phase == Phase::Running && s.wallet_window
        });
        let ports = *HAPPY_PORTS;
        assert_eq!(
            lock(&ui.urls).as_slice(),
            [format!(
                "http://127.0.0.1:{}/#token={}",
                ports.wallet,
                "ab".repeat(32)
            )]
        );
        let s = if s.chain.is_some() {
            s
        } else {
            wait_until(&sup, "chain", |s| s.chain.is_some())
        };
        let chain = s.chain.clone().unwrap();
        assert_eq!(
            (chain.blocks, chain.headers, chain.peers, chain.peer_height),
            (12, 15, 2, Some(20)),
            "the peers' heights come from the peers that finished their handshake"
        );
        let (node_pid, wallet_pid) = (s.node.pid.unwrap(), s.wallet.pid.unwrap());
        assert!(pid_alive(node_pid) && pid_alive(wallet_pid));
        // Each port was shown to be its child's before the app trusted it: each child refused the
        // check's made-up passwords.
        let data = f.settings.datadir.clone();
        assert!(refused(&data, "latarisd") >= rpc::DECOYS);
        assert!(refused(&data, "ltr-walletd") >= rpc::DECOYS);

        // Opening again focuses the open window instead of spending another token.
        sup.open_wallet(false);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(lock(&ui.urls).len(), 1);
        assert!(lock(&ui.navigations).is_empty());

        // Signing in again (the page's session ended) loads a new token in the same window, after
        // checking the wallet port again.
        let before = refused(&data, "ltr-walletd");
        sup.open_wallet(true);
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&ui.navigations).is_empty() {
            assert!(Instant::now() < end, "no new sign-in");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            lock(&ui.navigations).as_slice(),
            [format!(
                "http://127.0.0.1:{}/#token={}",
                ports.wallet,
                "ab".repeat(32)
            )]
        );
        assert_eq!(lock(&ui.urls).len(), 1, "no second window");
        assert!(refused(&data, "ltr-walletd") >= before + rpc::DECOYS);

        assert!(sup.quit(Duration::from_secs(30)));
        let stops = std::fs::read_to_string(f.settings.datadir.join("stops")).unwrap();
        assert_eq!(
            stops, "ltr-walletd\nlatarisd\n",
            "the wallet service stops first"
        );
        assert!(!pid_alive(node_pid) && !pid_alive(wallet_pid), "no orphans");
        assert_eq!(sup.status().phase, Phase::Stopped);
        assert!(!ui.wallet_open());
        // The app's own node was asked once whether it offers --prune, then started.
        let bin = f.settings.bin_dir.clone().unwrap();
        let ran = read(&bin.join(config::NODE_BIN).with_extension("ran"));
        assert_eq!(ran.lines().filter(|l| *l == "--help").count(), 1, "{ran}");
        assert_eq!(
            ran.lines().filter(|l| *l == "--version").count(),
            1,
            "{ran}"
        );
        assert_eq!(ran.lines().count(), 3, "{ran}");
        drop(f.dir);
    }

    static TOR_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    #[test]
    fn with_tor_on_both_programs_get_its_address_and_the_screen_its_state() {
        need_python();
        let f = fixture("tor", |_| *TOR_PORTS);
        let (tor, _) = tor::tests::stand_in();
        let mut settings = f.settings.clone();
        let with = |socks| {
            Some(config::TorSettings {
                socks,
                only: false,
                control: None,
            })
        };
        settings.tor = with(tor);
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(settings.clone()),
            None,
            &settings,
        );
        let state = |s: &Status, want| s.tor.as_ref().is_some_and(|t| t.state == want);
        let s = wait_until(&sup, "connected through Tor", |s| {
            state(s, tor::State::Connected)
        });
        assert_eq!(s.tor.unwrap().address, tor.to_string());
        wait_until(&sup, "running", |s| s.phase == Phase::Running);
        let data = &settings.datadir;
        for (program, flag) in [("latarisd", "--proxy"), ("ltr-walletd", "--swap-proxy")] {
            let argv = read(&data.join(format!("{program}.argv")));
            assert!(argv.contains(&format!("{flag}\n{tor}\n")), "{argv}");
        }

        // Tor is not where the settings say: the screen says so, although the node still answers.
        let nowhere = tor::tests::nothing_there();
        settings.tor = with(nowhere);
        sup.start(settings.clone());
        let s = wait_until(&sup, "Tor not found", |s| state(s, tor::State::NotFound));
        assert_eq!(s.tor.unwrap().address, nowhere.to_string());
        let said = sup.logs().after(0, 10_000);
        assert!(
            said.iter()
                .any(|l| l.text.contains(&format!("Tor was not found at {nowhere}"))),
            "the log says so"
        );

        // Off again: no state, and the programs run without it.
        settings.tor = None;
        sup.start(settings.clone());
        wait_until(&sup, "running without Tor", |s| {
            s.phase == Phase::Running && s.tor.is_none()
        });
        assert!(!read(&data.join("latarisd.argv")).contains("--proxy"));
        assert!(!read(&data.join("ltr-walletd.argv")).contains("--swap-proxy"));
        assert!(sup.quit(Duration::from_secs(30)));
        drop(f.dir);
    }

    static TOR_FILE_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static TOR_STILL_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static TOR_DEAD_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static TOR_OFF_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    /// The fixture's settings with Tor on at a stand-in, launched and connected through it.
    fn connected_through_tor(f: &Fixture) -> (Supervisor, Settings) {
        let mut settings = f.settings.clone();
        settings.tor = Some(config::TorSettings {
            socks: tor::tests::stand_in().0,
            only: false,
            control: None,
        });
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(settings.clone()),
            None,
            &settings,
        );
        wait_until(&sup, "running and connected", |s| {
            s.phase == Phase::Running && says_connected(s)
        });
        (sup, settings)
    }

    fn says_connected(s: &Status) -> bool {
        s.tor
            .as_ref()
            .is_some_and(|t| t.state == tor::State::Connected)
    }

    /// Send `signal` to the program `pid`, one the test started.
    fn signal(pid: u32, signal: &str) {
        let sent = Command::new("kill")
            .args([signal, &pid.to_string()])
            .status();
        assert!(sent.unwrap().success());
    }

    #[test]
    fn with_tor_on_a_file_that_leads_the_node_past_it_stops_the_start() {
        need_python();
        let f = fixture("tor-file", |_| *TOR_FILE_PORTS);
        let mut settings = f.settings.clone();
        settings.tor = Some(config::TorSettings {
            socks: tor::tests::stand_in().0,
            only: false,
            control: None,
        });
        std::fs::create_dir_all(&settings.datadir).unwrap();
        std::fs::set_permissions(&settings.datadir, std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let file = settings.datadir.join("lataris.toml");
        std::fs::write(&file, "listen = true\n").unwrap();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(settings.clone()),
            None,
            &settings,
        );
        let s = wait_until(&sup, "the failure", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::Settings);
        assert!(
            p.message.contains("lataris.toml sets listen,"),
            "{}",
            p.message
        );
        assert!(s.node.pid.is_none() && s.wallet.pid.is_none());
        let ran = settings.datadir.join("latarisd.argv");
        assert!(!ran.exists(), "the node was started");

        // Without that line the same settings start.
        std::fs::write(&file, "maxconnections = 40\n").unwrap();
        sup.start(settings);
        wait_until(&sup, "running", |s| s.phase == Phase::Running);
        assert!(ran.exists());
        assert!(sup.quit(Duration::from_secs(30)));
        drop(f.dir);
    }

    #[test]
    fn a_node_that_no_longer_answers_is_not_connected_through_tor() {
        need_python();
        let f = fixture("tor-still", |_| *TOR_STILL_PORTS);
        let (sup, _) = connected_through_tor(&f);
        // It runs on and its port is open, but nothing comes back.
        let pid = sup.status().node.pid.unwrap();
        signal(pid, "-STOP");
        let s = wait_until(&sup, "Tor alone", |s| !says_connected(s));
        signal(pid, "-CONT");
        assert_eq!(s.tor.unwrap().state, tor::State::Found);
        assert!(s.node.running && s.node.pid == Some(pid), "the node runs");
        wait_until(&sup, "connected again", says_connected);
        assert!(sup.quit(Duration::from_secs(30)));
        drop(f.dir);
    }

    #[test]
    fn a_node_that_has_stopped_is_not_connected_through_tor() {
        need_python();
        let mut f = fixture("tor-dead", |_| *TOR_DEAD_PORTS);
        f.env.max_restarts = 0;
        let (sup, _) = connected_through_tor(&f);
        signal(sup.status().node.pid.unwrap(), "-9");
        wait_until(&sup, "the failure", |s| s.phase == Phase::Failed);
        wait_until(&sup, "Tor alone", |s| {
            s.tor.as_ref().is_some_and(|t| t.state == tor::State::Found)
        });
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            assert!(!says_connected(&sup.status()));
            thread::sleep(Duration::from_millis(20));
        }
        assert!(sup.quit(Duration::from_secs(30)));
        drop(f.dir);
    }

    #[test]
    fn with_tor_turned_off_the_screen_never_says_connected_through_it() {
        need_python();
        let f = fixture("tor-off", |_| *TOR_OFF_PORTS);
        let (sup, mut settings) = connected_through_tor(&f);
        settings.tor = None;
        sup.start(settings);
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let s = sup.status();
            let off = s.settings.as_ref().is_some_and(|x| x.tor.is_none());
            assert!(!(off && says_connected(&s)), "{s:?}");
            if off && s.phase == Phase::Running {
                break;
            }
            assert!(Instant::now() < end, "never running: {s:?}");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(sup.quit(Duration::from_secs(30)));
        drop(f.dir);
    }

    static HAPPY_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static EXIT_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static RESTART_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static START_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static BUSY_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    #[test]
    fn a_node_that_exits_is_shown_with_its_last_lines() {
        need_python();
        let f = fixture("exit", |_| *EXIT_PORTS);
        // Fails before writing a cookie, as a node with a locked data directory would.
        let settings = f.settings.clone();
        let node = settings.bin_dir.clone().unwrap().join(config::NODE_BIN);
        write_program(
            &node,
            "#!/bin/sh\necho 'latarisd: error: the data directory is locked by another process'\nexit 3\n",
        );
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui),
            Some(settings.clone()),
            None,
            &settings,
        );
        let s = wait_until(&sup, "failure", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::Exited);
        assert!(p.message.contains("latarisd exited"), "{}", p.message);
        assert!(
            p.log_tail.iter().any(|l| l.contains("locked")),
            "{:?}",
            p.log_tail
        );
        assert!(!s.node.running && !s.wallet.running);
        assert!(sup.quit(Duration::from_secs(10)));
    }

    #[test]
    fn a_wallet_service_that_dies_is_shown_and_a_restart_brings_both_back() {
        need_python();
        let mut f = fixture("restart", |_| *RESTART_PORTS);
        // As after the last automatic restart.
        f.env.max_restarts = 0;
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "running", |s| s.phase == Phase::Running);
        let wallet_pid = s.wallet.pid.unwrap();
        let old_node = s.node.pid.unwrap();
        // The first window opens just after the phase says Running: the service must not go before it.
        let end = Instant::now() + Duration::from_secs(20);
        while !ui.wallet_open() {
            assert!(Instant::now() < end, "the first wallet window");
            thread::sleep(Duration::from_millis(20));
        }
        // Kill the wallet service behind the app's back.
        #[allow(unsafe_code)]
        // SAFETY: a PID this test's supervisor started and still holds.
        unsafe {
            libc::kill(libc::pid_t::try_from(wallet_pid).unwrap(), libc::SIGKILL);
        }
        let s = wait_until(&sup, "failure", |s| s.phase == Phase::Failed);
        assert_eq!(s.problem.unwrap().kind, ProblemKind::Exited);
        assert!(
            !ui.wallet_open(),
            "the wallet window closes with its service"
        );
        assert!(s.node.running, "the node keeps running");

        sup.restart();
        let s = wait_until(&sup, "running again", |s| {
            s.phase == Phase::Running && s.node.pid.is_some_and(|p| p != old_node)
        });
        assert!(
            !pid_alive(old_node),
            "the old node was stopped before the new one started"
        );
        // The window opens just after the phase says Running, so wait for it rather than race it.
        let end = Instant::now() + Duration::from_secs(20);
        while lock(&ui.urls).len() < 2 && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(lock(&ui.urls).len(), 2, "a new token for the new window");
        // The restarted children's ports were checked again.
        let data = &f.settings.datadir;
        assert!(refused(data, "latarisd") >= 2 * rpc::DECOYS);
        assert!(refused(data, "ltr-walletd") >= 2 * rpc::DECOYS);
        let new_node = s.node.pid.unwrap();
        assert!(sup.quit(Duration::from_secs(30)));
        assert!(!pid_alive(new_node));
    }

    #[test]
    fn on_windows_a_program_taken_or_refused_is_blocked_by_antivirus_software() {
        use std::io::{Error, ErrorKind};
        for code in [225, 226, 1260] {
            let e = Error::from_raw_os_error(code);
            assert_eq!(ProblemKind::of_start(true, &e), ProblemKind::Blocked);
            assert_eq!(ProblemKind::of_start(false, &e), ProblemKind::StartFailed);
        }
        for kind in [ErrorKind::NotFound, ErrorKind::PermissionDenied] {
            let e = Error::from(kind);
            assert_eq!(ProblemKind::of_start(true, &e), ProblemKind::Blocked);
            assert_eq!(ProblemKind::of_start(false, &e), ProblemKind::StartFailed);
        }
        let other = Error::from(ErrorKind::OutOfMemory);
        assert_eq!(
            ProblemKind::of_start(true, &other),
            ProblemKind::StartFailed
        );

        // A program that ended and is still there ended for a reason of its own.
        let dir = TempDir::new("blocked");
        let there = dir.path().join("latarisd.exe");
        std::fs::write(&there, b"x").unwrap();
        let gone = dir.path().join("ltr-walletd.exe");
        let exit = |windows, p: &Path| ProblemKind::of_exit(windows, Some(p));
        assert_eq!(exit(true, &there), ProblemKind::Exited);
        assert_eq!(exit(true, &gone), ProblemKind::Blocked);
        assert_eq!(exit(false, &gone), ProblemKind::Exited);
        assert_eq!(ProblemKind::of_exit(true, None), ProblemKind::Exited);
    }

    #[test]
    fn an_app_that_is_set_up_never_shows_the_first_run_screen_at_its_start() {
        let f = fixture("no-first-run", |_| *START_PORTS);
        let held = std::net::TcpListener::bind(("127.0.0.1", START_PORTS.wallet));
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        // The first answer the window can get, whatever the supervisor's thread has done by then.
        let first = sup.status();
        assert_ne!(first.phase, Phase::Setup);
        assert_eq!(first.settings.unwrap().network, f.settings.network);
        assert!(sup.quit(Duration::from_secs(10)));
        drop(held);

        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            None,
            None,
            &f.settings,
        );
        assert_eq!(sup.status().phase, Phase::Setup);
        assert!(sup.quit(Duration::from_secs(10)));
    }

    #[test]
    fn a_busy_port_or_a_missing_program_stops_before_anything_starts() {
        let f = fixture("busy", |_| *BUSY_PORTS);
        let held = std::net::TcpListener::bind(("127.0.0.1", BUSY_PORTS.wallet))
            .expect("the test holds the wallet port itself");
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "failure", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::PortInUse);
        assert!(
            p.message.contains(&BUSY_PORTS.wallet.to_string()),
            "{}",
            p.message
        );
        assert!(s.node.pid.is_none(), "nothing started");
        drop(held);

        let mut missing = f.settings.clone();
        missing.bin_dir = Some(f.dir.path().join("empty"));
        sup.start(missing);
        let s = wait_until(&sup, "missing program", |s| {
            s.problem
                .as_ref()
                .is_some_and(|p| p.kind == ProblemKind::ProgramMissing)
        });
        assert!(s.problem.unwrap().message.contains("latarisd not found"));

        assert!(sup.quit(Duration::from_secs(10)));
    }

    #[test]
    fn a_packaged_app_files_development_dirs_under_settings_not_a_missing_program() {
        // A settings.json left by a debug build (which reads the same file) names bin_dir. The
        // packaged app refuses it as a settings problem, whose advice is to change the settings;
        // reinstalling would not touch the file.
        let f = fixture("packaged-dev-dirs", |_| *SHARED_PORTS);
        let exe_dir = f.dir.path().join("usr/bin");
        std::fs::create_dir_all(&exe_dir).unwrap();
        let env = Env {
            search: SearchPath::packaged(exe_dir.clone(), exe_dir),
            ..f.env.clone()
        };
        let sup = Supervisor::launch(
            env,
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "failure", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::Settings, "{}", p.message);
        assert!(p.message.contains("bin_dir"), "{}", p.message);
        assert!(s.node.pid.is_none(), "nothing started");
        assert!(sup.quit(Duration::from_secs(10)));
    }

    #[test]
    fn a_data_directory_others_can_write_stops_before_anything_starts() {
        let f = fixture("shared", |_| *SHARED_PORTS);
        std::fs::create_dir_all(&f.settings.datadir).unwrap();
        std::fs::set_permissions(&f.settings.datadir, std::fs::Permissions::from_mode(0o777))
            .unwrap();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "failure", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::Settings);
        assert!(p.message.contains("other users"), "{}", p.message);
        assert!(s.node.pid.is_none(), "nothing started");
        assert!(sup.quit(Duration::from_secs(10)));
    }

    static SHARED_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    #[test]
    fn the_prune_probe_uses_saved_settings_only_when_they_are_valid() {
        let defaults = Settings::defaults(Path::new("/home/u"));
        let mut saved = defaults.clone();
        saved.network = Network::Regtest;
        saved.bin_dir = Some(PathBuf::from("/opt/lataris/bin"));
        assert_eq!(probe_settings(Some(&saved), &defaults), saved);
        // A hand-edited relative directory would be searched from the app's working directory.
        saved.bin_dir = Some(PathBuf::from("target/debug"));
        assert_eq!(probe_settings(Some(&saved), &defaults), defaults);
        assert_eq!(probe_settings(None, &defaults), defaults);
    }

    #[test]
    fn peer_heights_count_only_peers_past_their_handshake() {
        let peers = [
            json!({"handshake": true, "startingheight": 100, "synced_headers": 140}),
            json!({"handshake": true, "startingheight": 120, "synced_headers": null}),
            json!({"handshake": false, "startingheight": 9_000, "synced_headers": null}),
        ];
        assert_eq!(peer_heights(&peers), (3, Some(140)));
        assert_eq!(peer_heights(&peers[2..]), (1, None));
        assert_eq!(peer_heights(&[]), (0, None));
    }

    #[test]
    fn the_shutdown_order_is_wallet_then_node_even_without_rpc() {
        let logs = Logs::new();
        let mut wallet = Proc::spawn(
            "ltr-walletd",
            Path::new("sleep"),
            &["30"],
            Source::Wallet,
            &logs,
        )
        .unwrap();
        let mut node =
            Proc::spawn("latarisd", Path::new("sleep"), &["30"], Source::Node, &logs).unwrap();
        let wallet_pid = wallet.pid();
        let order = Mutex::new(Vec::new());
        let out = stop_in_order(
            Some(&mut wallet),
            || {
                lock(&order).push("wallet rpc");
                Err("refused".into())
            },
            FAST,
            Some(&mut node),
            || {
                assert!(
                    !pid_alive(wallet_pid),
                    "the wallet service is gone before the node is asked"
                );
                lock(&order).push("node rpc");
                Err("refused".into())
            },
            FAST,
            &logs,
            || lock(&order).push("between"),
        );
        assert_eq!(*lock(&order), ["wallet rpc", "between", "node rpc"]);
        assert_eq!(
            out,
            [
                ("ltr-walletd", Stopped::ByTerm),
                ("latarisd", Stopped::ByTerm)
            ]
        );
    }

    static REMOTE_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static WATCH_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static HEALTH_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static COLD_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static TAKES_ANY_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static TAKES_NONE_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap_or_default()
    }

    /// How many passwords the fake `name` refused.
    fn refused(datadir: &Path, name: &str) -> usize {
        read(&datadir.join(format!("{name}.refused")))
            .lines()
            .count()
    }

    /// A private data directory holding `<name>.impostor` = `role`, before the app starts.
    fn impostor(f: &Fixture, name: &str, role: &str) {
        let data = &f.settings.datadir;
        std::fs::create_dir_all(data).unwrap();
        std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(data.join(format!("{name}.impostor")), role).unwrap();
    }

    #[test]
    fn a_program_on_the_wallet_port_that_takes_any_password_is_refused() {
        need_python();
        // What answers on the wallet port is not the program whose cookie the app reads: it takes
        // any password, as a program that cannot read the cookie would have to.
        let f = fixture("takes-any", |_| *TAKES_ANY_PORTS);
        impostor(&f, "ltr-walletd", "accept");
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "refused", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::PortInUse);
        let port = TAKES_ANY_PORTS.wallet;
        assert!(
            p.message.contains(&format!(
                "Another program answers on port {port}, not this app’s wallet service: it \
                 accepted a made-up password"
            )),
            "{}",
            p.message
        );
        assert!(lock(&ui.urls).is_empty(), "no wallet page from it");
        assert!(!s.node.running && !s.wallet.running, "everything stopped");
        // The node, confirmed, was asked to stop over RPC; the other program got no RPC `stop`
        // (which would have carried the cookie).
        assert_eq!(read(&f.settings.datadir.join("stops")), "latarisd\n");
        assert!(sup.quit(Duration::from_secs(10)));
    }

    #[test]
    fn a_program_on_the_node_port_that_refuses_the_cookie_is_refused() {
        need_python();
        let f = fixture("takes-none", |_| *TAKES_NONE_PORTS);
        impostor(&f, "latarisd", "refuse");
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "refused", |s| s.phase == Phase::Failed);
        let p = s.problem.unwrap();
        assert_eq!(p.kind, ProblemKind::PortInUse);
        let port = TAKES_NONE_PORTS.rpc;
        assert!(
            p.message.contains(&format!(
                "Another program answers on port {port}, not this app’s node: it refused the \
                 cookie"
            )),
            "{}",
            p.message
        );
        let data = &f.settings.datadir;
        assert!(
            !data.join("ltr-walletd.argv").exists(),
            "the wallet service never started"
        );
        assert_eq!(read(&data.join("stops")), "", "no RPC stop to it");
        assert!(!s.node.running, "the node was stopped");
        assert!(lock(&ui.urls).is_empty());
        assert!(sup.quit(Duration::from_secs(10)));
    }

    fn log_text(sup: &Supervisor) -> Vec<String> {
        sup.logs()
            .after(0, usize::MAX)
            .into_iter()
            .map(|l| l.text)
            .collect()
    }

    #[test]
    fn a_remote_node_runs_the_wallet_service_alone_with_the_password_in_its_environment() {
        need_python();
        let mut f = fixture("remote", |_| *REMOTE_PORTS);
        f.settings.mode = Mode::Remote;
        f.settings.remote = Some(config::RemoteNode {
            host: "127.0.0.1".into(),
            rpc_port: 9,
            cookie_file: None,
            rpc_user: Some("alice".into()),
            rpc_password: Some("s3cret pw".into()),
        });
        // The node's two ports are someone else's: a remote-node app does not need them.
        let _rpc = std::net::TcpListener::bind(("127.0.0.1", REMOTE_PORTS.rpc)).unwrap();
        let _p2p = std::net::TcpListener::bind(("127.0.0.1", REMOTE_PORTS.p2p)).unwrap();
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "running", |s| {
            s.phase == Phase::Running && s.wallet_window && s.wallet_info.is_some()
        });
        assert!(s.node.pid.is_none() && !s.node.running, "no node here");
        assert!(
            s.chain.is_none(),
            "the app does not ask the remote node itself"
        );
        let data = &f.settings.datadir;
        assert!(!data.join("latarisd.argv").exists(), "latarisd never ran");
        let bin = f.settings.bin_dir.clone().unwrap();
        assert!(
            !bin.join(config::NODE_BIN).with_extension("ran").exists(),
            "no latarisd run at all, not even latarisd --help: {}",
            read(&bin.join(config::NODE_BIN).with_extension("ran"))
        );
        let argv = read(&data.join("ltr-walletd.argv"));
        assert!(
            argv.contains("--node-url\nhttp://127.0.0.1:9/\n")
                && argv.contains("--node-rpcuser\nalice\n"),
            "{argv}"
        );
        assert!(!argv.contains("s3cret"), "{argv}");
        assert_eq!(read(&data.join("ltr-walletd.env")), "s3cret pw");
        assert!(
            !log_text(&sup).iter().any(|l| l.contains("s3cret")),
            "the password is never logged"
        );
        assert!(!s.wallet_info.unwrap().loaded);
        assert!(sup.quit(Duration::from_secs(30)));
        assert_eq!(read(&data.join("stops")), "ltr-walletd\n");
    }

    #[test]
    fn a_watch_only_wallet_is_made_from_a_bundle_in_its_own_directory() {
        need_python();
        let mut f = fixture("watch", |_| *WATCH_PORTS);
        f.settings.watch_only = true;
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        wait_until(&sup, "running", |s| s.phase == Phase::Running);
        // No watch-only wallet yet: the web wallet, which would offer to create a spending wallet
        // in this directory, is not opened, not even when asked for.
        sup.open_wallet(false);
        thread::sleep(Duration::from_millis(300));
        assert!(lock(&ui.urls).is_empty(), "{:?}", lock(&ui.urls));
        let data = &f.settings.datadir;
        let argv = read(&data.join("ltr-walletd.argv"));
        assert!(
            argv.contains(&format!(
                "--walletdir\n{}\n",
                data.join("regtest/watch-only").display()
            )),
            "{argv}"
        );
        assert!(data.join("regtest/watch-only/.cookie").is_file());
        let bundle = json!({"format": "lataris-watch-keys", "version": 1, "network": "regtest", "keys": [1, 2]});
        assert_eq!(
            sup.wallet_call("createwatchonly", json!([bundle, 0])),
            Ok(json!({"keys": 2}))
        );
        let other = json!({"network": "devnet", "keys": []});
        let err = sup
            .wallet_call("importwatchkeys", json!([other]))
            .unwrap_err();
        assert!(err.contains("the bundle is for devnet"), "{err}");
        let calls = read(&data.join("calls"));
        assert!(calls.starts_with("[\"createwatchonly\", [{"), "{calls}");
        // A wallet file is there, but the service says it is a spending wallet (one restored or
        // copied into watch-only/): no window that could send coins.
        std::fs::write(
            data.join("walletinfo.json"),
            r#"{"loaded": true, "kind": "hd"}"#,
        )
        .unwrap();
        sup.open_wallet(false);
        let end = Instant::now() + Duration::from_secs(10);
        while !log_text(&sup)
            .iter()
            .any(|l| l.contains("not a watch-only wallet"))
        {
            assert!(Instant::now() < end, "{:?}", log_text(&sup));
            thread::sleep(Duration::from_millis(50));
        }
        assert!(lock(&ui.urls).is_empty(), "{:?}", lock(&ui.urls));
        // Once the service reports the watch-only wallet, the window opens.
        std::fs::write(
            data.join("walletinfo.json"),
            r#"{"loaded": true, "kind": "watchonly"}"#,
        )
        .unwrap();
        sup.open_wallet(false);
        wait_until(&sup, "wallet window", |s| s.wallet_window);
        assert_eq!(lock(&ui.urls).len(), 1);
        assert!(sup.quit(Duration::from_secs(30)));
        assert_eq!(
            sup.wallet_call("createwatchonly", json!([bundle, 0])),
            Err("The wallet service did not answer in time".to_owned()),
            "after quitting, nothing answers"
        );
    }

    #[test]
    fn the_backup_state_comes_from_wallet_health_and_its_absence_is_said() {
        need_python();
        let f = fixture("health", |_| *HEALTH_PORTS);
        let data = f.settings.datadir.clone();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            data.join("walletinfo.json"),
            r#"{"loaded": true, "kind": "hd", "synced_height": 10, "node_height": 12}"#,
        )
        .unwrap();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        // An ltr-walletd without getwallethealth: no reminder, and the screen says why.
        let s = wait_until(&sup, "health note", |s| s.health_note.is_some());
        assert!(s.backup.is_none());
        assert!(s.health_note.unwrap().contains("getwallethealth"));
        let info = s.wallet_info.unwrap();
        assert_eq!(
            (info.kind.as_deref(), info.synced_height, info.node_height),
            (Some("hd"), Some(10), Some(12))
        );
        std::fs::write(
            data.join("health.json"),
            r#"{"backup": {"has_words": true, "last_verified": 1700000000, "days_since": 120, "check_due": true, "reminder_days": 90}}"#,
        )
        .unwrap();
        let s = wait_until(&sup, "backup", |s| s.backup.is_some());
        assert_eq!(
            s.backup.unwrap(),
            Backup {
                has_words: true,
                last_verified: Some(1_700_000_000),
                days_since: Some(120),
                check_due: true,
                reminder_days: 90
            }
        );
        assert!(s.health_note.is_none());
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn the_offline_signer_starts_nothing_and_needs_no_port() {
        let mut f = fixture("cold", |_| *COLD_PORTS);
        f.settings.mode = Mode::Cold;
        // Here the node and the wallet service only record that they ran (this test needs no
        // python3, so that the record cannot fail to appear because the fake could not start).
        let bin = f.settings.bin_dir.clone().unwrap();
        for name in [config::NODE_BIN, config::WALLET_BIN] {
            write_program(&bin.join(name), "#!/bin/sh\necho \"$@\" >> \"$0.ran\"\n");
        }
        // Every port of the network is held by someone else: the offline signer listens on none.
        let _held: Vec<std::net::TcpListener> = [COLD_PORTS.rpc, COLD_PORTS.p2p, COLD_PORTS.wallet]
            .iter()
            .map(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).unwrap())
            .collect();
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "offline", |s| s.phase == Phase::Offline);
        assert_eq!(
            s.cli.as_deref(),
            Some(
                f.settings
                    .bin_dir
                    .clone()
                    .unwrap()
                    .join(config::CLI_BIN)
                    .as_path()
            )
        );
        assert!(!s.cold_wallet);
        assert!(s.node.pid.is_none() && s.wallet.pid.is_none());
        assert!(s.problem.is_none(), "{:?}", s.problem);
        // Nothing was started: no command line was run or logged.
        assert!(
            !log_text(&sup).iter().any(|l| l.starts_with("running ")),
            "{:?}",
            log_text(&sup)
        );
        let data = &f.settings.datadir;
        assert!(!data.join("latarisd.argv").exists() && !data.join("ltr-walletd.argv").exists());
        // Not even `latarisd --help` (the first-run screen's --prune probe) runs.
        for name in [config::NODE_BIN, config::WALLET_BIN] {
            let ran = bin.join(name).with_extension("ran");
            assert!(!ran.exists(), "{name} ran: {}", read(&ran));
        }
        // A wallet made in a terminal (ltr-wallet-cli create) shows up without a restart.
        std::fs::create_dir_all(f.settings.wallet_dir()).unwrap();
        std::fs::write(f.settings.wallet_dir().join(config::WALLET_DB_FILE), b"").unwrap();
        wait_until(&sup, "a wallet", |s| s.cold_wallet);
        // No wallet service to call, and no wallet window to open.
        assert!(sup.wallet_call("createwatchonly", json!([])).is_err());
        sup.open_wallet(false);
        thread::sleep(Duration::from_millis(200));
        assert!(lock(&ui.urls).is_empty());
        assert!(sup.quit(Duration::from_secs(10)));
    }

    #[test]
    fn a_watch_only_app_opens_only_a_watch_only_wallet() {
        let w = |loaded: bool, kind: Option<&str>| WalletSummary {
            loaded,
            kind: kind.map(str::to_owned),
            ..WalletSummary::default()
        };
        assert_eq!(watch_only_check(Ok(&w(true, Some("watchonly")))), Ok(()));
        for kind in [Some("hd"), Some("multisig"), None] {
            let err = watch_only_check(Ok(&w(true, kind))).unwrap_err();
            assert!(err.contains("not a watch-only wallet"), "{err}");
        }
        assert!(
            watch_only_check(Ok(&w(false, None)))
                .unwrap_err()
                .contains("no watch-only wallet")
        );
        assert!(watch_only_check(Err("refused".into())).is_err());
    }

    static PAYMENT_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static MINER_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static STATS_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static NO_MINER_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static LINK_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static BATTERY: AtomicBool = AtomicBool::new(false);

    fn write_json(dir: &Path, name: &str, v: &Value) {
        std::fs::write(dir.join(name), v.to_string()).unwrap();
    }

    #[test]
    fn peers_and_new_payments_come_from_the_nodes_and_the_wallets_answers() {
        need_python();
        let f = fixture("payments", |_| *PAYMENT_PORTS);
        let data = f.settings.datadir.clone();
        std::fs::create_dir_all(&data).unwrap();
        // The wallet is up to date with a node that is up to date with its peers.
        write_json(
            &data,
            "walletinfo.json",
            &json!({"loaded": true, "kind": "hd", "synced_height": 20, "node_height": 20}),
        );
        write_json(
            &data,
            "chaininfo.json",
            &json!({"chain": "regtest", "blocks": 20, "headers": 20, "pruned": false}),
        );
        write_json(
            &data,
            "transactions.json",
            &json!([
                {"txid": "aa", "status": "confirmed", "confirmations": 9, "received_units": 7, "sent_units": 0, "time": 5}
            ]),
        );
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "the old payment listed", |s| {
            !s.payments.is_empty() && !s.peers.is_empty()
        });
        // The peer list holds what a person can use, and the handshake-less peer is not in it.
        assert_eq!(s.peers.len(), 1);
        let p = &s.peers[0];
        assert_eq!(
            (p.class, p.inbound, p.transport, p.ping_ms),
            ("ipv4", false, "v2", Some(50))
        );
        assert!(!format!("{:?}", s.peers).contains("203.0.113.9"));
        assert!(
            lock(&ui.told).is_empty(),
            "what was there at the start is not news"
        );
        // A payment arrives, then reaches a block.
        write_json(
            &data,
            "transactions.json",
            &json!([
                {"txid": "bb", "status": "pending", "confirmations": 0, "received_units": 250_000_000, "sent_units": 0, "time": 6},
                {"txid": "aa", "status": "confirmed", "confirmations": 9, "received_units": 7, "sent_units": 0, "time": 5}
            ]),
        );
        let end = Instant::now() + Duration::from_secs(20);
        while lock(&ui.told).is_empty() {
            assert!(Instant::now() < end, "no notification");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            lock(&ui.told).as_slice(),
            [payments::Event::Received { units: 250_000_000 }]
        );
        write_json(
            &data,
            "transactions.json",
            &json!([
                {"txid": "bb", "status": "confirmed", "confirmations": 1, "received_units": 250_000_000, "sent_units": 0, "time": 6}
            ]),
        );
        while lock(&ui.told).len() < 2 {
            assert!(Instant::now() < end, "no confirmation");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            lock(&ui.told)[1],
            payments::Event::Confirmed { units: 250_000_000 }
        );
        thread::sleep(Duration::from_millis(600));
        assert_eq!(lock(&ui.told).len(), 2, "each told once");
        assert!(sup.quit(Duration::from_secs(30)));
    }

    fn miner_fixture(tag: &str, ports: fn(Network) -> Ports, network: Network) -> Fixture {
        let mut f = fixture(tag, ports);
        f.settings.network = network;
        let bin = f.settings.bin_dir.clone().unwrap();
        // A miner that says how it was started and then waits to be stopped.
        write_program(
            &bin.join(config::MINER_BIN),
            "#!/bin/sh\necho \"$@\" > \"$0.args\"\necho miner up\nexec sleep 300\n",
        );
        std::fs::create_dir_all(&f.settings.datadir).unwrap();
        write_json(
            &f.settings.datadir,
            "walletinfo.json",
            &json!({"loaded": true, "kind": "hd", "synced_height": 12, "node_height": 12}),
        );
        f
    }

    #[test]
    fn testnet_mining_starts_pauses_on_battery_and_stops() {
        need_python();
        let mut f = miner_fixture("miner", |_| *MINER_PORTS, Network::Devnet);
        f.env.power = || Some(BATTERY.load(Ordering::SeqCst));
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "running", |s| {
            s.phase == Phase::Running && s.mining.offered
        });
        assert_eq!(s.mining.state, miner::State::Off);
        assert_eq!(s.mining.threads, 2, "a quarter of 8 cores");
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "mining", |s| s.mining.state == miner::State::Running);
        assert_eq!(s.mining.threads, 2);
        // Its first line comes a moment after it runs.
        let end = Instant::now() + Duration::from_secs(10);
        while !log_text(&sup).join("\n").contains("miner up") {
            assert!(Instant::now() < end, "{:?}", log_text(&sup));
            thread::sleep(Duration::from_millis(20));
        }
        let args = read(
            &f.settings
                .bin_dir
                .clone()
                .unwrap()
                .join(config::MINER_BIN)
                .with_extension("args"),
        );
        // The miner pays this wallet, on the app's own node, with the processor only.
        assert!(
            args.contains("--address tlt1qpzry9x8gf2tvdw0s3jn54khce6mua7l"),
            "{args}"
        );
        assert!(args.contains("--threads 2"), "{args}");
        assert!(
            args.contains(&format!("--node-url http://127.0.0.1:{}/", MINER_PORTS.rpc)),
            "{args}"
        );
        assert!(!args.contains("gpu"), "{args}");
        // On battery the miner stops and mining waits; with the charger it goes on.
        BATTERY.store(true, Ordering::SeqCst);
        wait_until(&sup, "paused", |s| {
            s.mining.state == miner::State::PausedOnBattery
        });
        BATTERY.store(false, Ordering::SeqCst);
        wait_until(&sup, "mining again", |s| {
            s.mining.state == miner::State::Running
        });
        let _ = sup.set_mining(false, 25);
        wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    static RESUME_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static OTHER_NET_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static RETRY_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static AGAIN_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    fn launch(f: &Fixture) -> Supervisor {
        Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        )
    }

    /// Everything runs, and some ticks later mining is still off.
    fn stays_off(sup: &Supervisor) {
        wait_until(sup, "running", |s| s.phase == Phase::Running);
        thread::sleep(Duration::from_millis(700));
        let s = sup.status();
        assert_eq!(s.mining.state, miner::State::Off);
        assert_eq!(s.phase, Phase::Running);
    }

    #[test]
    fn mining_that_was_on_goes_on_after_a_restart_and_never_after_stop() {
        need_python();
        let mut f = miner_fixture("resume", |_| *RESUME_PORTS, Network::Devnet);
        f.env.power = || Some(false);
        f.env.resume_mining = Some((Network::Devnet, 50));
        f.env.in_tray = true;
        // The app starts in the tray, with the computer: nobody presses anything.
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "mining again", |s| {
            s.mining.state == miner::State::Running
        });
        assert_eq!(s.mining.threads, 4, "the share it had: half of 8 cores");
        assert!(!ui.wallet_open(), "no window the person did not ask for");
        // The programs are started again.
        sup.restart();
        wait_until(&sup, "the restart", |s| s.phase != Phase::Running);
        wait_until(&sup, "mining after the restart", |s| {
            s.mining.state == miner::State::Running
        });
        let _ = sup.set_mining(false, 50);
        wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        sup.restart();
        wait_until(&sup, "the second restart", |s| s.phase != Phase::Running);
        stays_off(&sup);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn mining_started_on_one_network_never_goes_on_on_another() {
        need_python();
        let mut f = miner_fixture("other-net", |_| *OTHER_NET_PORTS, Network::Main);
        f.env.power = || Some(false);
        f.env.resume_mining = Some((Network::Devnet, 25));
        let sup = launch(&f);
        stays_off(&sup);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn a_miner_that_stops_by_itself_is_started_again() {
        need_python();
        let mut f = miner_fixture("retry", |_| *RETRY_PORTS, Network::Devnet);
        f.env.power = || Some(false);
        let bin = f.settings.bin_dir.clone().unwrap().join(config::MINER_BIN);
        // It ends at once twice, and then runs.
        write_program(
            &bin,
            "#!/bin/sh\necho x >> \"$0.runs\"\n[ $(wc -l < \"$0.runs\") -ge 3 ] && exec sleep 300\nexit 1\n",
        );
        let sup = launch(&f);
        wait_until(&sup, "running", |s| {
            s.phase == Phase::Running && s.mining.offered
        });
        let _ = sup.set_mining(true, 25);
        wait_until(&sup, "the pause", |s| {
            s.mining.state == miner::State::Waiting
        });
        wait_until(&sup, "the third start", |s| {
            s.mining.state == miner::State::Running
                && read(&bin.with_extension("runs")).lines().count() == 3
        });
        // Stop during a pause ends it for good.
        write_program(&bin, "#!/bin/sh\necho x >> \"$0.runs\"\nexit 1\n");
        let _ = sup.set_mining(false, 25);
        wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        let _ = sup.set_mining(true, 25);
        wait_until(&sup, "the pause again", |s| {
            s.mining.state == miner::State::Waiting
        });
        let _ = sup.set_mining(false, 25);
        stays_off(&sup);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    static CALM_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static EARLY_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    #[test]
    fn a_node_that_was_asked_to_stop_is_not_started_again() {
        need_python();
        let mut f = miner_fixture("calm", |_| *CALM_PORTS, Network::Devnet);
        f.env.power = || Some(false);
        let sup = launch(&f);
        let s = wait_until(&sup, "running", |s| s.phase == Phase::Running);
        let client = Client::new(
            CALM_PORTS.rpc,
            &f.settings.node_cookie(),
            Duration::from_secs(5),
        );
        client.call("stop", &json!([])).unwrap();
        let s2 = wait_until(&sup, "the problem", |s| s.phase == Phase::Failed);
        assert_eq!(s2.problem.unwrap().kind, ProblemKind::Exited);
        assert!(!pid_alive(s.node.pid.unwrap()));
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn start_pressed_while_the_programs_start_waits_for_them_and_what_is_refused_is_not_remembered()
    {
        need_python();
        let mut f = miner_fixture("early", |_| *EARLY_PORTS, Network::Devnet);
        f.env.power = || Some(false);
        let sup = launch(&f);
        wait_until(&sup, "the start", |s| {
            s.phase == Phase::Starting && s.node.pid.is_some()
        });
        assert_eq!(sup.set_mining(true, 25), Ok(Some(Network::Devnet)));
        wait_until(&sup, "mining", |s| s.mining.state == miner::State::Running);
        assert_eq!(sup.set_mining(false, 25), Ok(None));
        std::fs::remove_file(f.settings.bin_dir.clone().unwrap().join(config::MINER_BIN)).unwrap();
        sup.restart();
        wait_until(&sup, "the restart", |s| s.phase != Phase::Running);
        wait_until(&sup, "running", |s| s.phase == Phase::Running);
        assert_eq!(sup.set_mining(true, 25), Ok(None), "this app has no miner");
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn the_pause_doubles_up_to_its_limit() {
        let limits = (Duration::from_secs(10), Duration::from_secs(300));
        let secs: Vec<u64> = (1..=7).map(|n| retry_pause(limits, n).as_secs()).collect();
        assert_eq!(secs, [10, 20, 40, 80, 160, 300, 300]);
        assert_eq!(retry_pause(limits, u32::MAX).as_secs(), 300);
    }

    #[test]
    fn a_node_that_dies_is_started_again_three_times_and_mining_with_it() {
        need_python();
        let mut f = miner_fixture("again", |_| *AGAIN_PORTS, Network::Devnet);
        f.env.power = || Some(false);
        f.env.resume_mining = Some((Network::Devnet, 25));
        let sup = launch(&f);
        for n in 0..=f.env.max_restarts {
            let s = wait_until(&sup, "mining", |s| {
                s.mining.state == miner::State::Running && s.node.pid.is_some()
            });
            let pid = s.node.pid.unwrap();
            assert!(
                Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status()
                    .unwrap()
                    .success()
            );
            let s = wait_until(&sup, "the node's end noticed", |s| s.node.pid != Some(pid));
            if n < f.env.max_restarts {
                assert_eq!(s.problem, None, "started again, not shown");
            }
        }
        let s = wait_until(&sup, "the problem", |s| s.phase == Phase::Failed);
        assert_eq!(s.problem.unwrap().kind, ProblemKind::Exited);
        // Not "Mining", and not "Off" either: it would go on with Restart, so Stop is offered.
        assert_eq!(s.mining.state, miner::State::Waiting);
        assert_eq!(sup.set_mining(false, 25), Ok(None));
        assert_eq!(sup.status().mining.state, miner::State::Off);
        sup.restart();
        stays_off(&sup);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    /// The main network at height 3,000: blocks of 6,000 hashes a minute apart (100 H/s) from
    /// block 0, as the fake node's `getblockhash` and `getblockheader` make them.
    #[test]
    fn the_mining_card_knows_the_miners_rate_its_blocks_the_networks_rate_and_the_launch() {
        need_python();
        let mut f = miner_fixture("miner-stats", |_| *STATS_PORTS, Network::Main);
        let bin = f.settings.bin_dir.clone().unwrap();
        let hash = format!("{:064x}", 3_001u128);
        // A miner that prints what `ltr-miner` prints, one block and one report, and waits.
        write_program(
            &bin.join(config::MINER_BIN),
            &format!(
                "#!/bin/sh\necho \"2026-12-16T10:00:00Z  INFO ltr_miner::miner: block accepted height=3001 hash={hash}\"\n\
                 echo \"2026-12-16T10:00:00Z  WARN ltr_miner::miner: block not accepted height=3002 hash={hash} result=\\\"stale\\\"\"\n\
                 echo \"2026-12-16T10:00:30Z  INFO ltr_miner::miner: progress hashrate=\\\"1.25 kH/s\\\" accepted=1 rejected=1\"\n\
                 exec sleep 300\n"
            ),
        );
        write_json(
            &f.settings.datadir,
            "chaininfo.json",
            &json!({
                "chain": "main", "blocks": 3_000, "headers": 3_000, "pruned": false,
                "bestblockhash": format!("{:064x}", 3_000u128),
                "time": 1_700_000_000u64 + 60 * 3_000,
                "chainwork": format!("{:064x}", 6_000u128 * 3_001),
            }),
        );
        f.env.power = || Some(false);
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        // Before mining: the network and the launch period are already shown.
        let s = wait_until(&sup, "the network's rate", |s| {
            s.mining.offered && s.mining.network_hashrate.is_some()
        });
        assert_eq!(s.mining.network_hashrate, Some(100));
        assert_eq!(s.mining.block_hashes, Some(6_000));
        assert_eq!(s.mining.height, Some(3_000));
        let launch = s.mining.launch.expect("main has a launch period");
        assert_eq!(
            (launch.last_free_height, launch.first_paid_height),
            (4_320, 4_321)
        );
        assert_eq!(launch.blocks_left, 1_320);
        assert_eq!(launch.seconds_left, 1_321 * 60);
        assert_eq!((s.mining.block_seconds, s.mining.maturity), (60, 1_000));
        assert_eq!(s.mining.hashrate, None);
        assert!(s.mining.found.is_empty());
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "the miner's report", |s| {
            s.mining.hashrate.is_some() && !s.mining.found.is_empty()
        });
        assert_eq!(s.mining.hashrate, Some(1_250));
        assert_eq!(
            s.mining.found.len(),
            1,
            "a block not accepted is not listed"
        );
        assert_eq!(
            (s.mining.found[0].height, s.mining.found[0].hash.as_str()),
            (3_001, hash.as_str())
        );
        // Stopped: no hash rate any more, the block stays for the session.
        let _ = sup.set_mining(false, 25);
        let s = wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        assert_eq!(s.mining.hashrate, None);
        assert_eq!(s.mining.found.len(), 1);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    static BEHIND_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    #[test]
    fn the_launch_period_and_the_networks_rate_wait_for_a_node_that_has_caught_up() {
        need_python();
        let mut f = miner_fixture("miner-behind", |_| *BEHIND_PORTS, Network::Main);
        // The node knows of headers far past its blocks: its height is not the chain's.
        write_json(
            &f.settings.datadir,
            "chaininfo.json",
            &json!({
                "chain": "main", "blocks": 3_000, "headers": 3_900, "pruned": false,
                "bestblockhash": format!("{:064x}", 3_000u128),
                "time": 1_700_000_000u64 + 60 * 3_000,
                "chainwork": format!("{:064x}", 6_000u128 * 3_001),
            }),
        );
        f.env.power = || Some(false);
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "the card", |s| {
            s.phase == Phase::Running && s.mining.offered && s.mining.height == Some(3_000)
        });
        assert_eq!(
            s.mining.launch, None,
            "blocks left would count from a stale height"
        );
        assert_eq!(s.mining.network_hashrate, None);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    static CHOOSE_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static NO_HASH_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static CARRIED_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    /// The Windows way (`minerinstall.rs`), with the build's hash injected: the miner is not in the
    /// app's folder, the person chooses a file, and only the one with the expected SHA-256 is taken.
    #[test]
    fn the_miner_is_chosen_checked_and_checked_again_before_every_start() {
        need_python();
        let miner_script = "#!/bin/sh\necho \"$@\" > \"$0.args\"\necho miner up\nexec sleep 300\n";
        let mut f = miner_fixture("miner-choose", |_| *CHOOSE_PORTS, Network::Devnet);
        let target = f.settings.bin_dir.clone().unwrap().join(config::MINER_BIN);
        std::fs::remove_file(&target).unwrap();
        let downloads = f.dir.path().join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let right = downloads.join("ltr-miner");
        std::fs::write(&right, miner_script).unwrap();
        let wrong = downloads.join("other.exe");
        std::fs::write(&wrong, "not the miner").unwrap();
        f.env.power = || Some(false);
        f.env.miner_guard = Some(Guard {
            expected: Some(minerinstall::sha256_hex(miner_script.as_bytes())),
        });
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        // Offered with no miner in the folder: the card asks for the file.
        let s = wait_until(&sup, "the card", |s| {
            s.phase == Phase::Running && s.mining.offered
        });
        assert_eq!(s.mining.miner_file, MinerFile::Missing);
        // Mining asked for anyway does not start, and says why.
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "still off", |s| s.mining.state == miner::State::Off);
        assert_eq!(s.mining.miner_file, MinerFile::Missing);
        assert!(!target.exists());
        // Another file is refused, and nothing is copied. The card keeps judging the copy in the folder
        // (none: missing) and says what was wrong with the pick.
        assert_eq!(sup.accept_miner(wrong.clone()), Ok(MinerFile::WrongFile));
        let s = sup.status();
        assert_eq!(s.mining.miner_file, MinerFile::Missing);
        assert_eq!(s.mining.refused, Some(MinerFile::WrongFile));
        assert!(!target.exists());
        // A folder, a file that is not there and a path on another computer are refused the same way.
        for bad in [
            downloads.clone(),
            downloads.join("none.exe"),
            PathBuf::from("\\\\server\\share\\ltr-miner.exe"),
        ] {
            assert_eq!(sup.accept_miner(bad), Ok(MinerFile::Unreadable));
        }
        assert!(!target.exists());
        // The right file is copied (atomically) and mining works as with a bundled miner.
        assert_eq!(sup.accept_miner(right.clone()), Ok(MinerFile::Ready));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), miner_script);
        assert!(!target.with_extension("part").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // Windows needs no execute bit; the test's own system does.
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "mining", |s| s.mining.state == miner::State::Running);
        assert_eq!(s.mining.miner_file, MinerFile::Ready);
        assert_eq!(s.mining.refused, None, "starting clears the last refusal");
        // A wrong pick while it mines changes nothing: the miner runs on, the copy stays ready, and
        // the card says the pick was refused.
        assert_eq!(sup.accept_miner(wrong.clone()), Ok(MinerFile::WrongFile));
        let s = sup.status();
        assert_eq!(s.mining.state, miner::State::Running);
        assert_eq!(s.mining.miner_file, MinerFile::Ready);
        assert_eq!(s.mining.refused, Some(MinerFile::WrongFile));
        let _ = sup.set_mining(false, 25);
        wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        // While it mines, the file chosen again is copied and mining goes on.
        let _ = sup.set_mining(true, 25);
        wait_until(&sup, "mining", |s| s.mining.state == miner::State::Running);
        assert_eq!(sup.accept_miner(right.clone()), Ok(MinerFile::Ready));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        wait_until(&sup, "mining with the new copy", |s| {
            s.mining.state == miner::State::Running
        });
        let _ = sup.set_mining(false, 25);
        wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        // The copy is changed by something else: it is not run.
        std::fs::write(&target, "#!/bin/sh\necho changed\n").unwrap();
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "refused", |s| {
            s.mining.miner_file == MinerFile::Changed
        });
        assert_eq!(s.mining.state, miner::State::Off);
        // The copy is gone (antivirus software): the card says it was blocked, not just missing.
        std::fs::remove_file(&target).unwrap();
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "blocked", |s| {
            s.mining.miner_file == MinerFile::Blocked
        });
        assert_eq!(s.mining.state, miner::State::Off);
        // Choosing the file again puts things right.
        assert_eq!(sup.accept_miner(right), Ok(MinerFile::Ready));
        assert_eq!(sup.status().mining.miner_file, MinerFile::Ready);
        assert_eq!(sup.status().mining.refused, None);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn a_build_without_a_hash_says_the_miner_is_not_available() {
        need_python();
        let mut f = miner_fixture("miner-no-hash", |_| *NO_HASH_PORTS, Network::Devnet);
        std::fs::remove_file(f.settings.bin_dir.clone().unwrap().join(config::MINER_BIN)).unwrap();
        let file = f.dir.path().join("ltr-miner.exe");
        std::fs::write(&file, "anything").unwrap();
        f.env.miner_guard = Some(Guard { expected: None });
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "the card", |s| {
            s.phase == Phase::Running && s.mining.offered
        });
        assert_eq!(s.mining.miner_file, MinerFile::NotAvailable);
        assert_eq!(sup.accept_miner(file), Ok(MinerFile::NotAvailable));
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
        assert_eq!(s.mining.miner_file, MinerFile::NotAvailable);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn a_build_that_carries_its_miner_takes_no_file() {
        need_python();
        let f = miner_fixture("miner-carried", |_| *CARRIED_PORTS, Network::Devnet);
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        let s = wait_until(&sup, "the card", |s| {
            s.phase == Phase::Running && s.mining.offered
        });
        assert_eq!(s.mining.miner_file, MinerFile::Ready);
        assert!(sup.accept_miner(PathBuf::from("ltr-miner.exe")).is_err());
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn mining_is_not_offered_off_testnet() {
        need_python();
        let f = miner_fixture("no-miner", |_| *NO_MINER_PORTS, Network::Regtest);
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(FakeUi::default()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        wait_until(&sup, "running", |s| s.phase == Phase::Running);
        let _ = sup.set_mining(true, 25);
        let s = wait_until(&sup, "a reason", |s| s.mining.note.is_some());
        assert!(!s.mining.offered);
        assert_eq!(s.mining.state, miner::State::Off);
        thread::sleep(Duration::from_millis(300));
        assert!(
            !f.settings
                .bin_dir
                .clone()
                .unwrap()
                .join(config::MINER_BIN)
                .with_extension("args")
                .exists(),
            "the miner never ran"
        );
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn a_payment_link_opens_the_wallet_at_its_page_signed_in() {
        need_python();
        let f = fixture("link", |_| *LINK_PORTS);
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        // Sent at once, before the wallet service runs: it waits for it.
        sup.open_link("/send?uri=lataris%3Atlt1abc".to_owned());
        wait_until(&sup, "the window", |s| s.wallet_window);
        let token = "ab".repeat(32);
        let port = LINK_PORTS.wallet;
        assert_eq!(
            lock(&ui.urls).as_slice(),
            [format!(
                "http://127.0.0.1:{port}/send?uri=lataris%3Atlt1abc#token={token}"
            )]
        );
        // Later, with the window open: the same window goes to the page, with a new token.
        sup.open_link("/send?uri=lataris%3Atlt1xyz".to_owned());
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&ui.navigations).is_empty() {
            assert!(Instant::now() < end, "no navigation");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            lock(&ui.navigations).as_slice(),
            [format!(
                "http://127.0.0.1:{port}/send?uri=lataris%3Atlt1xyz#token={token}"
            )]
        );
        assert_eq!(lock(&ui.urls).len(), 1);
        sup.set_link_problem(Some(deeplink::Problem::WrongNetwork));
        wait_until(&sup, "the notice", |s| {
            s.link_problem == Some(deeplink::Problem::WrongNetwork)
        });
        sup.set_link_problem(None);
        wait_until(&sup, "no notice", |s| s.link_problem.is_none());
        assert!(sup.quit(Duration::from_secs(30)));
    }

    static SEND_LINK_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);

    #[test]
    fn a_payment_link_asks_before_it_replaces_a_payment_being_written() {
        need_python();
        let f = fixture("link-send", |_| *SEND_LINK_PORTS);
        let ui = FakeUi::default();
        let sup = Supervisor::launch(
            f.env.clone(),
            Box::new(ui.clone()),
            Some(f.settings.clone()),
            None,
            &f.settings,
        );
        // The window opens once the wallet service runs.
        wait_until(&sup, "the window", |s| s.wallet_window);
        // The person is writing a payment on the Send page when a link arrives: it does not replace
        // the page, the person is asked.
        *lock(&ui.page) = Some("/send".to_owned());
        let path = "/send?uri=lataris%3Atlt1xyz".to_owned();
        sup.open_link(path.clone());
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&ui.asked).is_empty() {
            assert!(
                lock(&ui.navigations).is_empty(),
                "the Send page was replaced without asking"
            );
            assert!(Instant::now() < end, "never asked");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(lock(&ui.asked).as_slice(), std::slice::from_ref(&path));
        assert!(lock(&ui.navigations).is_empty());
        // The person said yes: the window goes to the link's page.
        sup.open_link_confirmed(path);
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&ui.navigations).is_empty() {
            assert!(Instant::now() < end, "no navigation after yes");
            thread::sleep(Duration::from_millis(50));
        }
        let port = SEND_LINK_PORTS.wallet;
        let token = "ab".repeat(32);
        assert_eq!(
            lock(&ui.navigations).as_slice(),
            [format!(
                "http://127.0.0.1:{port}/send?uri=lataris%3Atlt1xyz#token={token}"
            )]
        );
        // Any other page is replaced at once, as before.
        *lock(&ui.page) = Some("/history".to_owned());
        sup.open_link("/send?uri=lataris%3Atlt1abc".to_owned());
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&ui.navigations).len() < 2 {
            assert!(Instant::now() < end, "no navigation from another page");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(lock(&ui.asked).len(), 1);
        assert!(sup.quit(Duration::from_secs(30)));
    }

    #[test]
    fn wallet_answers_are_read_field_by_field() {
        assert_eq!(
            wallet_summary(
                &json!({"loaded": true, "kind": "watchonly", "synced_height": 5, "node_height": 7, "sync_error": null})
            ),
            WalletSummary {
                loaded: true,
                kind: Some("watchonly".into()),
                synced_height: Some(5),
                node_height: Some(7),
                sync_error: None,
                scanning: false,
            }
        );
        assert!(
            wallet_summary(&json!({"loaded": true, "restore_scanning": true})).scanning,
            "the first scan after a restore"
        );
        assert!(wallet_summary(&json!({"loaded": true, "rescanning": true})).scanning);
        assert_eq!(
            wallet_summary(&json!({"loaded": false})),
            WalletSummary::default()
        );
        assert_eq!(backup_from_health(&json!({"findings": []})), None);
        let b = backup_from_health(&json!({"backup": {"has_words": false, "last_verified": null, "days_since": null, "check_due": false, "reminder_days": 90}})).unwrap();
        assert!(!b.has_words && !b.check_due && b.days_since.is_none());
    }
}
