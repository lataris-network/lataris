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
use crate::payments::{self, Payment};
use crate::peers::{self, PeerView};
use crate::ports;
use crate::process::{self, Logs, Proc, Source, StopPolicy, Stopped};
use crate::rpc::{self, Client, Identity};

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
    /// A port is held by another program.
    PortInUse,
    /// A program or the web wallet was not found.
    ProgramMissing,
    /// A program could not be started.
    StartFailed,
    /// A child exited on its own.
    Exited,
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
    },
    LinkProblem(Option<deeplink::Problem>),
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
            last_wallet_poll: None,
            last_health_poll: None,
            last_unsettled: None,
            prune_help: HashMap::new(),
            version_of: HashMap::new(),
            watcher: payments::Watcher::new(),
            pending_path: None,
            miner: None,
            mine_wanted: false,
            mine_percent: crate::prefs::DEFAULT_MINE_PERCENT,
            mine_address: None,
            on_battery: None,
            last_power: None,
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

    /// Start or stop "Mine testnet coins", with `percent` of the cores.
    pub fn set_mining(&self, on: bool, percent: u8) {
        self.send(Cmd::SetMining { on, percent });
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
    miner: Option<Proc>,
    mine_wanted: bool,
    mine_percent: u8,
    mine_address: Option<String>,
    on_battery: Option<bool>,
    last_power: Option<Instant>,
}

/// How long an RPC call from the supervisor may take.
const RPC_TIMEOUT: Duration = Duration::from_secs(3);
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
                Ok(Cmd::Start(s)) => self.start(*s),
                Ok(Cmd::Restart) => match self.settings.clone() {
                    Some(s) => self.start(s),
                    None => self.log("nothing to restart: no settings yet"),
                },
                Ok(Cmd::OpenWallet { sign_in }) => self.open_wallet(sign_in, false, None),
                Ok(Cmd::OpenLink { path, confirmed }) => self.open_link(path, confirmed),
                Ok(Cmd::SetMining { on, percent }) => self.set_mining(on, percent),
                Ok(Cmd::LinkProblem(p)) => self.update(|s| s.link_problem = p),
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
        self.mine_wanted = false;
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

    /// [`config::check_private`], with what it changed in the log.
    fn check_private(&self, settings: &Settings) -> Result<(), String> {
        for changed in config::check_private(settings)? {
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
        // Mining never starts again by itself after a restart, and the next reading of the
        // wallet's payments is a new baseline.
        self.mine_wanted = false;
        self.mine_address = None;
        self.watcher.reset();
        self.update(|s| {
            s.settings = Some(settings.clone());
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
        {
            return self.fail(ProblemKind::Settings, e, None);
        }
        if settings.mode == Mode::Cold {
            return self.start_cold(&settings);
        }
        let programs = match config::locate(&self.env.search, &settings) {
            Ok(p) => p,
            Err(e) => return self.fail(ProblemKind::ProgramMissing, e, None),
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
        self.programs = Some(programs.clone());
        self.publish_mining(None);
        let ports = (self.env.ports)(settings.network);
        if let Some(e) = ports::first_taken(&ports::needed_for(settings.mode, ports)) {
            return self.fail(ProblemKind::PortInUse, e, None);
        }
        if let Err(e) = config::create_datadir(&settings.datadir) {
            return self.fail(
                ProblemKind::StartFailed,
                format!("Cannot create {}: {e}", settings.datadir.display()),
                None,
            );
        }
        if let Err(e) = self.check_private(&settings) {
            return self.fail(ProblemKind::Settings, e, None);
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
                    ProblemKind::StartFailed,
                    format!("Cannot start {}: {e}", node.display()),
                    None,
                );
            }
        }
        self.set_stage(Stage::WaitNode);
        self.set_phase(Phase::Starting, "Waiting for the node");
        self.publish_children();
    }

    /// The offline signer: find `ltr-wallet-cli` and check the data directory; start nothing.
    fn start_cold(&mut self, settings: &Settings) {
        let cli = match config::locate_cli(&self.env.search, settings) {
            Ok(p) => p,
            Err(e) => return self.fail(ProblemKind::ProgramMissing, e, None),
        };
        if let Err(e) = config::create_datadir(&settings.datadir) {
            return self.fail(
                ProblemKind::StartFailed,
                format!("Cannot create {}: {e}", settings.datadir.display()),
                None,
            );
        }
        if let Err(e) = self.check_private(settings) {
            return self.fail(ProblemKind::Settings, e, None);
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
                ProblemKind::StartFailed,
                format!("Cannot start {}: {e}", programs.wallet.display()),
                None,
            ),
        }
    }

    fn tick(&mut self) {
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
            return self.fail(
                ProblemKind::Exited,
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
            return self.fail(
                ProblemKind::Exited,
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
                    self.open_wallet(false, true, page.as_deref());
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
            }
            Stage::Idle | Stage::Cold | Stage::Failed => {}
        }
        self.publish_children();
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
        let Ok(info) = c.call("getblockchaininfo", &json!([])) else {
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
        self.update(|s| {
            s.chain = Some(chain);
            s.peers = peer_list;
        });
        true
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

    fn set_mining(&mut self, on: bool, percent: u8) {
        self.mine_percent = percent.clamp(1, 100);
        if !on {
            self.mine_wanted = false;
            self.stop_miner();
            self.publish_mining(None);
            return;
        }
        let refusal = match (&self.settings, &self.programs) {
            _ if self.stage != Stage::Running => Some("mining starts once the wallet service runs"),
            (Some(s), _) if s.mode != Mode::Local => Some("mining needs the app's own node"),
            (Some(s), _) if !miner::network_allowed(s.network) => {
                Some("mining is for Testnet only")
            }
            (_, Some(p)) if p.miner.is_none() => Some("this app has no miner"),
            (Some(_), Some(_)) => None,
            _ => Some("mining needs the settings first"),
        };
        if let Some(why) = refusal {
            self.log(why);
            self.mine_wanted = false;
            self.publish_mining(Some(why.to_owned()));
            return;
        }
        self.mine_wanted = true;
        self.log(&format!(
            "mining testnet coins with {} thread(s)",
            self.mine_threads()
        ));
        // Starts (or waits for the charger) on this tick, not on the next.
        self.last_power = None;
        self.drive_miner();
    }

    /// Start or stop the miner as the wish, the network and the power say.
    fn drive_miner(&mut self) {
        if let Some(status) = self.miner.as_mut().and_then(Proc::exited) {
            self.miner = None;
            self.mine_wanted = false;
            self.log(&format!("ltr-miner exited ({status}): mining is off"));
            self.publish_mining(Some(format!("The miner stopped ({status}). See the log.")));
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
            miner::Action::Run if self.miner.is_none() => self.start_miner(),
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
        self.log(&format!(
            "running {} (mining to this wallet, RandomX {mode} mode)",
            program.display()
        ));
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
            }
            Err(e) => {
                self.mine_wanted = false;
                self.log(&format!("cannot start {}: {e}", program.display()));
                self.publish_mining(Some(format!("The miner did not start: {e}")));
            }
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
            && self.programs.as_ref().is_some_and(|p| p.miner.is_some());
        let state = if self.miner.as_mut().is_some_and(|p| p.exited().is_none()) {
            miner::State::Running
        } else if self.mine_wanted {
            miner::State::PausedOnBattery
        } else {
            miner::State::Off
        };
        let threads = self.mine_threads();
        self.update(|s| {
            let keep = s.mining.note.take();
            s.mining = MiningView {
                offered,
                state,
                threads,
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

    /// Stop the wallet service, then the node.
    fn stop_children(&mut self) {
        self.mine_wanted = false;
        self.stop_miner();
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

    static HAPPY_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static EXIT_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
    static RESTART_PORTS: std::sync::LazyLock<Ports> = std::sync::LazyLock::new(free_ports);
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
        let f = fixture("restart", |_| *RESTART_PORTS);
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

        let mut main = f.settings.clone();
        main.network = Network::Main;
        sup.start(main);
        let s = wait_until(&sup, "main refused", |s| {
            s.problem
                .as_ref()
                .is_some_and(|p| p.kind == ProblemKind::Settings)
        });
        assert!(s.problem.unwrap().message.contains("main network"));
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
        sup.set_mining(true, 25);
        let s = wait_until(&sup, "mining", |s| s.mining.state == miner::State::Running);
        assert_eq!(s.mining.threads, 2);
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
        let logged = log_text(&sup).join("\n");
        assert!(logged.contains("miner up"), "{logged}");
        // On battery the miner stops and mining waits; with the charger it goes on.
        BATTERY.store(true, Ordering::SeqCst);
        wait_until(&sup, "paused", |s| {
            s.mining.state == miner::State::PausedOnBattery
        });
        BATTERY.store(false, Ordering::SeqCst);
        wait_until(&sup, "mining again", |s| {
            s.mining.state == miner::State::Running
        });
        sup.set_mining(false, 25);
        wait_until(&sup, "off", |s| s.mining.state == miner::State::Off);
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
        sup.set_mining(true, 25);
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
