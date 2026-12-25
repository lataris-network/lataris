//! `ltr-miner.exe` opened from File Explorer: no arguments, and a console window of its own that closes when
//! the program exits. Without this, the window would show only that `--address` is missing and close at
//! once, so the program seems not to start. Instead it says what it is, finds the node of this computer (the
//! desktop app's, or one started from the program zip), asks for the address to mine to, mines, and keeps
//! the window open until Enter is pressed.
// Compiled on every system for its tests; only Windows opens it.
#![cfg_attr(not(windows), allow(dead_code))]

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ltr_miner::hasher::Mode;
use ltr_miner::miner::{self, MinerConfig, ROLL_AFTER};
use ltr_miner::output::Lines;
use ltr_primitives::{Address, Network};
use ltr_rpc::client::Client;

/// The desktop app's ports are the network's plus this (`APP_PORT_OFFSET` in
/// apps/desktop/src-tauri/src/config.rs), so they never collide with a node on the default ports.
const DESKTOP_PORT_OFFSET: u16 = 40;
/// The desktop app's settings, under the roaming application data folder (`%APPDATA%`): Tauri's
/// configuration folder for the app's identifier.
const DESKTOP_SETTINGS: [&str; 2] = ["org.lataris.desktop", "settings.json"];
/// The desktop app's data folder, under `%LOCALAPPDATA%`, when its settings name none.
const DESKTOP_FOLDER: &str = "Lataris Desktop";
/// latarisd's data folder, under `%LOCALAPPDATA%` (`ltr_rpc::datadir::default_datadir`).
const NODE_FOLDER: &str = "Lataris";
/// Where the last address is kept, under the roaming application data folder.
const MEMORY_FOLDER: &str = "Lataris Miner";
/// How often a node is looked for while none runs.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
/// How long the check for a node may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Longer than the node's 60 s long-poll (as `RPC_TIMEOUT` in main.rs).
const RPC_TIMEOUT: Duration = Duration::from_secs(90);

/// Where a node of this computer may answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    /// What runs it, as the window says it.
    pub(crate) what: &'static str,
    pub(crate) network: Network,
    pub(crate) url: String,
    pub(crate) cookie: PathBuf,
}

impl Spot {
    fn new(what: &'static str, network: Network, port: u16, datadir: &Path) -> Self {
        Self {
            what,
            network,
            url: format!("http://127.0.0.1:{port}/"),
            cookie: datadir
                .join(network.name())
                .join(ltr_rpc::auth::COOKIE_FILE),
        }
    }
}

/// The places to look for a node, the desktop app's first: `appdata` and `local` are `%APPDATA%` and
/// `%LOCALAPPDATA%`.
pub(crate) fn spots(appdata: Option<&Path>, local: Option<&Path>) -> Vec<Spot> {
    let mut out = Vec::new();
    let settings = appdata.map_or(DesktopNode::Unknown, |a| {
        desktop_node(&DESKTOP_SETTINGS.iter().fold(a.to_owned(), |p, s| p.join(s)))
    });
    let app = "the Lataris desktop app's node";
    match settings {
        DesktopNode::At(network, datadir) => {
            out.push(Spot::new(
                app,
                network,
                network.default_rpc_port() + DESKTOP_PORT_OFFSET,
                &datadir,
            ));
        }
        DesktopNode::NoneOfItsOwn => {}
        // No settings (yet): the app's defaults.
        DesktopNode::Unknown => {
            if let Some(l) = local {
                let network = Network::Main;
                out.push(Spot::new(
                    app,
                    network,
                    network.default_rpc_port() + DESKTOP_PORT_OFFSET,
                    &l.join(DESKTOP_FOLDER),
                ));
            }
        }
    }
    if let Some(l) = local {
        let network = Network::Main;
        out.push(Spot::new(
            "latarisd.exe",
            network,
            network.default_rpc_port(),
            &l.join(NODE_FOLDER),
        ));
    }
    out
}

/// What the desktop app's settings say about its node.
enum DesktopNode {
    /// No settings file, or one not understood.
    Unknown,
    /// The app runs no node of its own (a remote node, or offline signing).
    NoneOfItsOwn,
    /// Its node's network and data folder.
    At(Network, PathBuf),
}

/// The desktop app's node, from its settings file at `path`.
fn desktop_node(path: &Path) -> DesktopNode {
    let read = || -> Option<DesktopNode> {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        if v.get("mode")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|m| m != "local")
        {
            return Some(DesktopNode::NoneOfItsOwn);
        }
        let network = v.get("network")?.as_str()?.parse::<Network>().ok()?;
        let datadir = PathBuf::from(v.get("datadir")?.as_str()?);
        Some(DesktopNode::At(network, datadir))
    };
    read().unwrap_or(DesktopNode::Unknown)
}

/// The first spot whose node answers.
fn find_node(spots: &[Spot]) -> Option<&Spot> {
    spots.iter().find(|s| {
        s.cookie.is_file()
            && Client::with_cookie(&s.url, &s.cookie, PROBE_TIMEOUT)
                .call("getblockcount", &[])
                .is_ok()
    })
}

/// How the window names a network.
fn network_name(n: Network) -> &'static str {
    match n {
        Network::Devnet => "testnet",
        other => other.name(),
    }
}

/// One line from `input`, trimmed; `None` at its end (the window is closing).
fn read_line(input: &mut impl BufRead) -> Option<String> {
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_owned()),
    }
}

/// Where the address of the last time on `network` is kept, in the folder `dir` ([`MEMORY_FOLDER`]).
fn memory(dir: &Path, network: Network) -> PathBuf {
    dir.join(format!("address-{}.txt", network_name(network)))
}

/// The address mined to the last time on `network`; none when there is no such file or it holds
/// anything else.
fn remembered(dir: &Path, network: Network) -> Option<Address> {
    let text = std::fs::read_to_string(memory(dir, network)).ok()?;
    Address::parse_for(text.trim(), network).ok()
}

/// Keep `address` for the next time (best effort: without it the window asks again).
fn remember(dir: &Path, network: Network, address: &Address) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(memory(dir, network), format!("{address}\n"));
}

/// Ask for the address that receives the rewards until one of `network` is given; Enter alone takes
/// `last`, the one of the last time.
pub(crate) fn ask_address(
    input: &mut impl BufRead,
    out: &mut impl Write,
    network: Network,
    last: Option<Address>,
) -> Option<Address> {
    if let Some(a) = &last {
        let _ = writeln!(
            out,
            "\nLast time you mined to {a}\nPress Enter to mine to it again, or paste another address."
        );
    }
    loop {
        let _ = write!(
            out,
            "\nPaste the address that receives the block rewards and press Enter.\n\
             (In the desktop app, Receive shows yours. On the main network it starts with lt1.)\n> "
        );
        let _ = out.flush();
        let line = read_line(input)?;
        if line.is_empty() {
            if last.is_some() {
                return last;
            }
            continue;
        }
        match Address::parse_for(&line, network) {
            Ok(a) => return Some(a),
            Err(e) => {
                let _ = writeln!(
                    out,
                    "That is not an address of the {} network: {e}",
                    network_name(network)
                );
            }
        }
    }
}

const INTRO: &str = "\
Lataris miner
=============
This program mines Lataris with the processor of this computer. It has no window of its own:
it runs in this one.

The simplest way to mine on Windows is the Lataris desktop app (https://lataris.com/download):
open its dashboard, press \"Choose ltr-miner.exe\" in the mining card, and choose this file.
The app then mines to your wallet by itself, and goes on after the computer restarts.

To mine from this window instead, a Lataris node must be running on this computer: the desktop
app's, or latarisd.exe from the program zip.
";

/// The guided start, reading from `input` and writing to `out`: `true` when it mined.
fn guide(input: &mut impl BufRead, out: &mut impl Write) -> bool {
    let _ = writeln!(out, "{INTRO}");
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let _ = writeln!(out, "Looking for a Lataris node on this computer...");
    let look = || find_node(&spots(appdata.as_deref(), local.as_deref())).cloned();
    let mut found = look();
    if found.is_none() {
        let _ = writeln!(
            out,
            "No Lataris node is running on this computer. Start the Lataris desktop app (or latarisd.exe):\n\
             this window goes on by itself once it runs. To stop, close this window."
        );
        let _ = out.flush();
    }
    let spot = loop {
        if let Some(s) = found {
            break s;
        }
        std::thread::sleep(LOOK_AGAIN);
        found = look();
    };
    let network = spot.network;
    let _ = writeln!(
        out,
        "Found {} on the {} network.",
        spot.what,
        network_name(network)
    );
    // An Enter pressed while the window waited is no answer to the question below.
    #[cfg(windows)]
    ltr_windows::console::discard_typed();
    let kept = appdata.map(|a| a.join(MEMORY_FOLDER));
    let last = kept.as_deref().and_then(|d| remembered(d, network));
    let Some(address) = ask_address(input, out, network, last) else {
        return false;
    };
    if let Some(d) = &kept {
        remember(d, network, &address);
    }
    let all = std::thread::available_parallelism().map_or(1, usize::from);
    // One thread left for the rest of the computer.
    let threads = all.saturating_sub(1).max(1);
    let _ = writeln!(
        out,
        "\nMining to {address} with {threads} of {all} processor threads.\n\
         Blocks 1 to 4,320 pay no reward: the first reward is in block 4,321, and a reward can be spent\n\
         1,000 blocks after its block. How often this computer finds a block depends on its share of\n\
         the network's hash rate. The lines below show the hash rate and every block found.\n\
         To stop, press Ctrl+C or close this window.\n"
    );
    let _ = out.flush();
    let client = Client::with_cookie(&spot.url, &spot.cookie, RPC_TIMEOUT);
    let config = MinerConfig {
        threads,
        payee: address.lock(),
        tag: b"/ltr-miner/".to_vec(),
        max_blocks: 0,
        stats_every: Duration::from_secs(30),
        roll_after: ROLL_AFTER,
        mode: Mode::Auto,
        large_pages: false,
    };
    let stop = Arc::new(AtomicBool::new(false));
    crate::watch_signals(Arc::clone(&stop));
    let s = match miner::run(&Arc::new(client), &config, &stop) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(out, "\nThe miner stopped: {e}.");
            return false;
        }
    };
    let _ = writeln!(
        out,
        "\nStopped: {} blocks found, {} accepted by the node, {}H/s on average.",
        s.found,
        s.accepted,
        miner::si(u128::from(s.hashrate()))
    );
    true
}

/// Run the guided start in this window, then wait for Enter so the window stays open to be read.
pub(crate) fn run() -> std::process::ExitCode {
    let filter = tracing_subscriber::EnvFilter::new("info");
    // A selection in the window holds its output: it must not hold up the mining (src/output.rs).
    let log = Lines::new(io::stderr());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(move || log.clone())
        .with_ansi(false)
        .init();
    let mut input = io::stdin().lock();
    let mut out = io::stdout();
    let mined = guide(&mut input, &mut out);
    let _ = write!(out, "\nPress Enter to close this window.");
    let _ = out.flush();
    let _ = read_line(&mut input);
    if mined {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_apps_node_comes_first_from_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let appdata = dir.path().join("Roaming");
        let local = dir.path().join("Local");
        let settings = appdata.join("org.lataris.desktop");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join("settings.json"),
            r#"{"network":"regtest","datadir":"D:\\Lataris\\Lataris","prune_mib":0,"mode":"local"}"#,
        )
        .unwrap();
        let s = spots(Some(&appdata), Some(&local));
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].network, Network::Regtest);
        // 47_572: the regtest port the desktop smoke test's node listens on (apps/desktop/scripts/smoke.mjs).
        assert_eq!(s[0].url, "http://127.0.0.1:47572/");
        assert_eq!(
            s[0].cookie,
            PathBuf::from("D:\\Lataris\\Lataris")
                .join("regtest")
                .join(".cookie")
        );
        assert_eq!(s[1].what, "latarisd.exe");
        assert_eq!(s[1].url, "http://127.0.0.1:47332/");
        assert_eq!(
            s[1].cookie,
            local.join("Lataris").join("main").join(".cookie")
        );
    }

    #[test]
    fn without_settings_the_desktop_apps_defaults_are_tried() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("Local");
        let s = spots(Some(&dir.path().join("Roaming")), Some(&local));
        assert_eq!(s[0].url, "http://127.0.0.1:47372/");
        assert_eq!(
            s[0].cookie,
            local.join("Lataris Desktop").join("main").join(".cookie")
        );
        assert_eq!(s[1].url, "http://127.0.0.1:47332/");
    }

    #[test]
    fn a_desktop_app_without_a_node_of_its_own_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("org.lataris.desktop");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join("settings.json"),
            r#"{"network":"main","datadir":"C:\\x","mode":"remote"}"#,
        )
        .unwrap();
        let s = spots(Some(dir.path()), Some(&dir.path().join("Local")));
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].what, "latarisd.exe");
    }

    #[test]
    fn testnet_settings_are_read_as_devnet() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("org.lataris.desktop");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join("settings.json"),
            r#"{"network":"testnet","datadir":"C:\\x"}"#,
        )
        .unwrap();
        let s = spots(Some(dir.path()), None);
        assert_eq!(
            s,
            vec![Spot::new(
                "the Lataris desktop app's node",
                Network::Devnet,
                47_472,
                Path::new("C:\\x")
            )]
        );
    }

    #[test]
    fn the_address_is_asked_again_until_it_is_one_of_the_network() {
        let main = Address::from_lock(
            &ltr_consensus::testkit::TestKey::new(3).lock(),
            Network::Main,
        )
        .unwrap()
        .to_string();
        let test = Address::from_lock(
            &ltr_consensus::testkit::TestKey::new(3).lock(),
            Network::Devnet,
        )
        .unwrap()
        .to_string();
        let mut input = io::Cursor::new(format!("\nnot an address\n{test}\n  {main}  \n"));
        let mut out = Vec::new();
        let got = ask_address(&mut input, &mut out, Network::Main, None).unwrap();
        assert_eq!(got.to_string(), main);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text.matches("That is not an address of the main network")
                .count(),
            2,
            "{text}"
        );
        // The window closing (the end of the input) ends the question.
        assert!(
            ask_address(
                &mut io::Cursor::new(""),
                &mut Vec::new(),
                Network::Main,
                None
            )
            .is_none()
        );
    }

    #[test]
    fn the_last_address_is_offered_and_enter_takes_it() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join(MEMORY_FOLDER);
        let address = |n: u8, network| {
            Address::from_lock(&ltr_consensus::testkit::TestKey::new(n).lock(), network).unwrap()
        };
        let (one, two) = (address(3, Network::Main), address(4, Network::Main));
        assert!(remembered(&kept, Network::Main).is_none());
        remember(&kept, Network::Main, &one);
        let last = remembered(&kept, Network::Main).unwrap();
        assert_eq!(last.to_string(), one.to_string());
        // Each network has its own.
        assert!(remembered(&kept, Network::Devnet).is_none());

        let ask = |typed: &str| {
            let mut out = Vec::new();
            let got = ask_address(
                &mut io::Cursor::new(typed.to_owned()),
                &mut out,
                Network::Main,
                remembered(&kept, Network::Main),
            );
            (got.map(|a| a.to_string()), String::from_utf8(out).unwrap())
        };
        let (got, text) = ask("\n");
        assert_eq!(got, Some(one.to_string()));
        assert!(text.contains(&one.to_string()), "{text}");
        assert_eq!(ask(&format!("{two}\n")).0, Some(two.to_string()));
        // A file that holds anything else is not offered.
        std::fs::write(memory(&kept, Network::Main), "lt1nonsense").unwrap();
        assert!(remembered(&kept, Network::Main).is_none());
    }
}
