//! The operator's choices (network, data directory, full or pruned) and where the programs are.
//!
//! Settings live in `<config dir>/settings.json` (on Linux `~/.config/org.lataris.desktop/`), not in
//! the data directory, because the data directory is itself one of the choices.

use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The folder name of the app's data on Windows and macOS (Linux keeps [`DEFAULT_DATADIR_NAME`]).
pub const DATA_FOLDER_NAME: &str = "Lataris Desktop";

/// The systems whose data folder differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// `~/.lataris-desktop`.
    Linux,
    /// `~/Library/Application Support/Lataris Desktop`.
    MacOs,
    /// `%LOCALAPPDATA%\Lataris Desktop`.
    Windows,
}

impl Platform {
    /// The system this build runs on.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// The data folder a first run proposes on `platform`: `%LOCALAPPDATA%\Lataris Desktop` on
/// Windows (`<home>\AppData\Local` when the variable is missing or not absolute),
/// `~/Library/Application Support/Lataris Desktop` on macOS, `~/.lataris-desktop` elsewhere.
pub fn datadir_for(platform: Platform, home: &Path, local_app_data: Option<&Path>) -> PathBuf {
    match platform {
        Platform::Linux => home.join(DEFAULT_DATADIR_NAME),
        Platform::MacOs => home
            .join("Library")
            .join("Application Support")
            .join(DATA_FOLDER_NAME),
        Platform::Windows => local_app_data
            .filter(|p| p.is_absolute())
            .map_or_else(|| home.join("AppData").join("Local"), Path::to_path_buf)
            .join(DATA_FOLDER_NAME),
    }
}

/// The data folder this system proposes (see [`datadir_for`]).
pub fn default_datadir(home: &Path) -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    datadir_for(Platform::current(), home, local.as_deref())
}

/// The node program (with [`std::env::consts::EXE_SUFFIX`], `.exe` on Windows, on its file).
pub const NODE_BIN: &str = "latarisd";
/// The wallet service program.
pub const WALLET_BIN: &str = "ltr-walletd";
/// The wallet command-line tool: the offline signer's only program (cold mode).
pub const CLI_BIN: &str = "ltr-wallet-cli";

/// The CPU miner of the Mining card (with the node and the wallet service in the bundle on
/// Linux and macOS; on Windows only in a build with the `windows-miner` feature).
pub const MINER_BIN: &str = "ltr-miner";
/// The data directory's name in the home directory, unless the operator picks another.
pub const DEFAULT_DATADIR_NAME: &str = ".lataris-desktop";
/// The smallest prune target latarisd accepts on main and devnet (SPEC [CHAIN-5]), in MiB.
pub const MIN_PRUNE_MIB: u64 = 3_072;
/// The settings file's name in the config directory.
pub const SETTINGS_FILE: &str = "settings.json";
/// The app's ports are the network's default ports plus this, so the app's node and wallet service
/// can run beside ones started by hand or by `devnet/up.sh` (which takes the defaults).
pub const APP_PORT_OFFSET: u16 = 40;
/// The most peers the operator may add (`--addnode`).
pub const MAX_PEERS: usize = 8;
/// The wallet directory's name under `<datadir>/<network>/`.
pub const WALLET_DIR: &str = "wallet";
/// The watch-only wallet's directory under `<datadir>/<network>/`: apart from the spending wallet,
/// so a watch-only copy never meets the wallet that holds the keys.
pub const WATCH_ONLY_DIR: &str = "watch-only";
/// The wallet's database file in a wallet directory (`DB_FILE` in crates/ltr-wallet).
pub const WALLET_DB_FILE: &str = "wallet.redb";
/// The longest remote RPC user name or password accepted.
const MAX_CREDENTIAL: usize = 1_024;

/// How the app runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// `latarisd` and `ltr-walletd` on this computer.
    #[default]
    Local,
    /// Only `ltr-walletd`, against a node the operator names. That node learns the wallet's
    /// addresses and balances, and could lie about the chain.
    Remote,
    /// An offline signer: no node, no wallet service, no network. PSLTs are reviewed and signed
    /// with `ltr-wallet-cli`, which opens no socket.
    Cold,
}

/// A node on another computer (or behind an SSH tunnel), for [`Mode::Remote`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteNode {
    /// Its IP address or host name.
    pub host: String,
    /// Its JSON-RPC port.
    pub rpc_port: u16,
    /// A copy of (or the path to) the node's cookie file: credentials either from this, or from
    /// `rpc_user` and `rpc_password`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_file: Option<PathBuf>,
    /// The node's `rpcuser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_user: Option<String>,
    /// The node's `rpcpassword`: kept in `settings.json` (mode 0600), passed to `ltr-walletd` in
    /// its environment (never on its command line, which other users can read), never shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_password: Option<String>,
}

impl std::fmt::Debug for RemoteNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteNode")
            .field("host", &self.host)
            .field("rpc_port", &self.rpc_port)
            .field("cookie_file", &self.cookie_file)
            .field("rpc_user", &self.rpc_user)
            .field(
                "rpc_password",
                &self.rpc_password.as_ref().map(|_| "<hidden>"),
            )
            .finish()
    }
}

impl RemoteNode {
    /// The URL `ltr-walletd` reaches it at (`--node-url`): plain HTTP, the only scheme
    /// `ltr-walletd`'s node client speaks.
    pub fn url(&self) -> String {
        if self.host.contains(':') {
            format!("http://[{}]:{}/", self.host, self.rpc_port)
        } else {
            format!("http://{}:{}/", self.host, self.rpc_port)
        }
    }

    /// Whether the node is on this computer (an SSH tunnel's local end, for example).
    pub fn is_loopback(&self) -> bool {
        self.host == "localhost" || self.host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
    }

    /// Whether the node is on this computer or in a private network, given by its address (a name
    /// would have to be looked up).
    pub fn is_near(&self) -> bool {
        self.is_loopback()
            || self
                .host
                .parse::<IpAddr>()
                .is_ok_and(|a| match a.to_canonical() {
                    IpAddr::V4(a) => a.is_private() || a.is_link_local(),
                    IpAddr::V6(a) => a.is_unique_local() || a.is_unicast_link_local(),
                })
    }

    fn validate(&self) -> Result<(), String> {
        check_host(&self.host)?;
        if self.rpc_port == 0 {
            return Err("give the remote node’s RPC port".to_owned());
        }
        match (&self.cookie_file, &self.rpc_user, &self.rpc_password) {
            (Some(c), None, None) => check_file("node cookie file", c),
            (None, Some(u), Some(p)) => {
                check_credential("RPC user", u)?;
                if u.contains(':') {
                    return Err("the RPC user may not contain ':'".to_owned());
                }
                check_credential("RPC password", p)
            }
            (None, Some(_), None) => Err("give the remote node’s RPC password".to_owned()),
            _ => Err(
                "give the remote node’s cookie file, or its RPC user and password (one of the two)"
                    .to_owned(),
            ),
        }
    }
}

/// A host name or IP address for `--node-url`: nothing that could add a path, a user or a port.
pub fn check_host(h: &str) -> Result<(), String> {
    if h.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !h.is_empty() && h.len() <= 253 && h.split('.').all(label_ok) {
        Ok(())
    } else {
        Err(format!(
            "'{h}' is not a host name or IP address, such as 192.168.1.20 or node.example.org"
        ))
    }
}

fn check_credential(what: &str, v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(format!("the {what} is empty"));
    }
    if v.len() > MAX_CREDENTIAL {
        return Err(format!("the {what} is longer than {MAX_CREDENTIAL} bytes"));
    }
    if v.chars().any(char::is_control) {
        return Err(format!("the {what} may not contain control characters"));
    }
    Ok(())
}

/// A Lataris network: main (where a new install starts), the public test network or regtest.
/// Settings name a network by its identifier; `testnet`, the name people see for devnet, is read as
/// devnet too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// The main network: real coins. A new install's network.
    Main,
    /// The public test network, shown as "Testnet": its identifier is devnet (in `--network`, the
    /// data folders and the ports). Its nodes find each other through the network's DNS seeds
    /// (latarisd's default), and through any address the operator adds (`--addnode`).
    #[serde(alias = "testnet")]
    Devnet,
    /// A private regression-test network on this machine.
    Regtest,
}

impl Network {
    /// The name the programs take in `--network`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Devnet => "devnet",
            Self::Regtest => "regtest",
        }
    }

    /// The network's name in what the app says (log lines, messages): `testnet` for devnet.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Devnet => "testnet",
            Self::Regtest => "regtest",
        }
    }

    /// The node's JSON-RPC port (`Network::default_rpc_port` in ltr-primitives).
    pub const fn rpc_port(self) -> u16 {
        match self {
            Self::Main => 47_332,
            Self::Devnet => 47_432,
            Self::Regtest => 47_532,
        }
    }

    /// The node's P2P port.
    pub const fn p2p_port(self) -> u16 {
        self.rpc_port() + 1
    }

    /// The wallet service's port: the node's RPC port plus two (docs/WALLET.md).
    pub const fn wallet_port(self) -> u16 {
        self.rpc_port() + 2
    }

    /// The smallest `--prune` value latarisd accepts here, in MiB (regtest allows tiny targets for
    /// tests).
    pub const fn min_prune_mib(self) -> u64 {
        match self {
            Self::Regtest => 1,
            Self::Main | Self::Devnet => MIN_PRUNE_MIB,
        }
    }
}

/// The three ports the app's programs listen on for one network, all on 127.0.0.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Ports {
    /// The node's JSON-RPC.
    pub rpc: u16,
    /// The node's P2P listener.
    pub p2p: u16,
    /// The wallet service (its API and the web wallet).
    pub wallet: u16,
}

impl Ports {
    /// The app's ports on `network`: the network's defaults plus [`APP_PORT_OFFSET`], so they never
    /// collide with a node or wallet service on the default ports.
    pub const fn of(network: Network) -> Self {
        Self {
            rpc: network.rpc_port() + APP_PORT_OFFSET,
            p2p: network.p2p_port() + APP_PORT_OFFSET,
            wallet: network.wallet_port() + APP_PORT_OFFSET,
        }
    }
}

/// What the operator chose at first run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// The network to run.
    pub network: Network,
    /// The data directory both programs use (`--datadir`); the node keeps `<datadir>/<network>/`,
    /// the wallet `<datadir>/<network>/wallet/`.
    pub datadir: PathBuf,
    /// 0 keeps every block (a full node); otherwise latarisd's `--prune` target in MiB.
    #[serde(default)]
    pub prune_mib: u64,
    /// Peers the node keeps a connection to (`--addnode`, `ip` or `ip:port`), besides those it finds
    /// through the network's seeds (main and the testnet have them; regtest has none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<String>,
    /// Where `latarisd` and `ltr-walletd` are (set by editing the file; the screen does not ask).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_dir: Option<PathBuf>,
    /// Where the built web wallet (`apps/wallet-web/dist`) is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_dir: Option<PathBuf>,
    /// How the app runs (a file from before the modes means [`Mode::Local`]).
    #[serde(default)]
    pub mode: Mode,
    /// The node, in [`Mode::Remote`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteNode>,
    /// Run the watch-only wallet (`<datadir>/<network>/watch-only/`) instead of the spending one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch_only: bool,
    /// Accept incoming connections from other nodes (`--listen --p2pbind 0.0.0.0` on the P2P
    /// port). Off by default: the node then only connects out, and the router needs nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accept_incoming: bool,
    /// Swaps (docs/SWAPS.md): the Esplora servers the wallet service reads Bitcoin from
    /// (`--swap-esplora`), none or at least two of independent operators. Absent: the network's
    /// defaults ([`default_swap_esplora`]: three main-network servers on main, two signet servers on
    /// the testnet, none on regtest), so a later version's defaults reach whoever never chose. Present: the
    /// user's own choice, which always wins; an empty list turns swaps off. Set on the Settings
    /// screen (or by editing the file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_esplora: Option<Vec<String>>,
    /// Swaps, the Ethereum pairs: the Ethereum JSON-RPC servers (`--swap-eth-rpc`), none or at
    /// least two of independent operators. Absent: the network's defaults
    /// ([`default_swap_eth_rpc`]: two main-network servers on main, two Sepolia servers on the
    /// testnet); present, the user's choice; an empty list turns the Ethereum pairs off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_eth_rpc: Option<Vec<String>>,
    /// Swaps, the Ethereum pairs: a JSON file naming the `SwapLock` deployment
    /// (`--swap-eth-deployment`, the values `contracts/evm/script/DeploySwapLock.s.sol` prints;
    /// it must run the code the release pins). Absent: the release's own deployment for the
    /// network (`ltr_swap::eth::release`, none deployed yet), and without one the Ethereum pairs
    /// show as unavailable. Set by editing the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_eth_deployment: Option<PathBuf>,
    /// Everything the app connects to through a Tor that is already running (docs/DESKTOP.md,
    /// "Through Tor"): the node's peers, the servers of swaps and the update check. Absent (the
    /// default): no Tor. The Settings screen sets its address; `only` and `control` are set by
    /// editing the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tor: Option<TorSettings>,
}

/// The Tor the app uses: one that is already running (the app neither installs nor starts Tor).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorSettings {
    /// Tor's SOCKS port: every connection of the node (`--proxy`), of the wallet service's swaps
    /// (`--swap-proxy`) and of the update check goes through it.
    #[serde(default = "default_tor_socks")]
    pub socks: SocketAddr,
    /// Only Tor (`--tor-only`): onion peers only, no clearnet connection and no DNS lookup, and the
    /// node does not start without Tor. Otherwise clearnet peers are reached through Tor too.
    #[serde(default)]
    pub only: bool,
    /// Tor's control port (`--torcontrol`), for the node to publish its own onion service, so
    /// other nodes can connect to it without its IP address being known. Absent: no onion service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<SocketAddr>,
}

/// Tor's usual SOCKS port.
#[must_use]
pub fn default_tor_socks() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 9050))
}

impl TorSettings {
    /// Refuse a port no Tor can be on.
    pub fn validate(&self) -> Result<(), String> {
        if self.socks.port() == 0 || self.socks.ip().is_unspecified() {
            return Err("tor.socks needs Tor's address and port, such as 127.0.0.1:9050".into());
        }
        if self.control.is_some_and(|c| c.port() == 0) {
            return Err("tor.control needs a port, such as 127.0.0.1:9051".into());
        }
        Ok(())
    }
}

impl Settings {
    /// The settings a first run proposes: main. A saved file names its own network, so an install
    /// that chose the testnet stays there.
    pub fn defaults(home: &Path) -> Self {
        Self {
            network: Network::Main,
            datadir: default_datadir(home),
            prune_mib: 0,
            peers: Vec::new(),
            bin_dir: None,
            web_dir: None,
            mode: Mode::Local,
            remote: None,
            watch_only: false,
            accept_incoming: false,
            swap_esplora: None,
            swap_eth_rpc: None,
            swap_eth_deployment: None,
            tor: None,
        }
    }

    /// The Esplora servers the wallet service is given: the user's choice, else the network's
    /// defaults.
    #[must_use]
    pub fn swap_servers(&self) -> Vec<String> {
        self.swap_esplora
            .clone()
            .unwrap_or_else(|| default_swap_esplora(self.network))
    }

    /// The Ethereum JSON-RPC servers the wallet service is given: the user's choice, else the
    /// network's defaults.
    #[must_use]
    pub fn swap_eth_servers(&self) -> Vec<String> {
        self.swap_eth_rpc
            .clone()
            .unwrap_or_else(|| default_swap_eth_rpc(self.network))
    }

    /// The `SwapLock` deployment file the wallet service is given: the user's, if any (else the
    /// wallet service uses the release's own deployment of the network).
    #[must_use]
    pub fn swap_eth_deployment_file(&self) -> Option<PathBuf> {
        self.swap_eth_deployment.clone()
    }

    /// The same settings without the remote node's password, for the screen.
    #[must_use]
    pub fn without_secrets(&self) -> Self {
        let mut s = self.clone();
        if let Some(r) = s.remote.as_mut() {
            r.rpc_password = None;
        }
        s
    }

    /// `<datadir>/<network>`: the node's directory, with its RPC cookie.
    pub fn net_dir(&self) -> PathBuf {
        self.datadir.join(self.network.name())
    }

    /// The wallet's directory (the wallet service's, with its API cookie; or the offline
    /// signer's): `<datadir>/<network>/wallet`, or `…/watch-only` for a watch-only wallet.
    pub fn wallet_dir(&self) -> PathBuf {
        self.net_dir().join(if self.watch_only {
            WATCH_ONLY_DIR
        } else {
            WALLET_DIR
        })
    }

    /// Whether a wallet exists in [`Settings::wallet_dir`].
    pub fn wallet_exists(&self) -> bool {
        self.wallet_dir().join(WALLET_DB_FILE).is_file()
    }

    /// Where the offline signer saves signed PSLTs: `<datadir>/<network>/signed`.
    pub fn signed_dir(&self) -> PathBuf {
        self.net_dir().join("signed")
    }

    /// The node's RPC cookie file.
    pub fn node_cookie(&self) -> PathBuf {
        self.net_dir().join(".cookie")
    }

    /// The wallet service's API cookie file.
    pub fn wallet_cookie(&self) -> PathBuf {
        self.wallet_dir().join(".cookie")
    }

    /// Refuse settings the app cannot run.
    pub fn validate(&self) -> Result<(), String> {
        check_dir("data directory", &self.datadir)?;
        if self.prune_mib != 0 && self.prune_mib < self.network.min_prune_mib() {
            return Err(format!(
                "a pruned node on {} keeps at least {} MiB of blocks",
                self.network.display_name(),
                self.network.min_prune_mib()
            ));
        }
        if self.peers.len() > MAX_PEERS {
            return Err(format!("at most {MAX_PEERS} peers"));
        }
        for p in &self.peers {
            // An onion service is reached through Tor only.
            if !(self.tor.is_some() && is_onion_peer(p)) {
                check_peer(p)?;
                if self.tor.as_ref().is_some_and(|t| t.only) {
                    return Err(format!(
                        "'{p}' is not an onion address: with tor.only the node connects to onion services only"
                    ));
                }
            }
        }
        check_swap_esplora(&self.swap_servers())?;
        check_servers(
            "swap_eth_rpc",
            "Ethereum JSON-RPC",
            &self.swap_eth_servers(),
        )?;
        if self
            .swap_eth_deployment
            .as_ref()
            .is_some_and(|d| !d.is_absolute())
        {
            return Err("swap_eth_deployment must be an absolute path".into());
        }
        if let Some(t) = &self.tor {
            t.validate()?;
        }
        if let Some(d) = &self.bin_dir {
            check_dir("program directory (bin_dir)", d)?;
        }
        if let Some(d) = &self.web_dir {
            check_dir("web wallet directory (web_dir)", d)?;
        }
        match (self.mode, &self.remote) {
            (Mode::Remote, Some(r)) => {
                r.validate()?;
                // The wallet service speaks plain HTTP to the node, with its password: through Tor
                // the exit would read it, and past Tor it would show this computer's address. A
                // node nearby, or the near end of an SSH tunnel, is on neither way.
                if self.tor.is_some() && !r.is_near() {
                    return Err(format!(
                        "with Tor on, the remote node must be on this computer or in your own network, by its IP address (such as 192.168.1.20), and '{}' is not: open an SSH tunnel to it and give localhost",
                        r.host
                    ));
                }
            }
            (Mode::Remote, None) => return Err("give the remote node’s address".to_owned()),
            (Mode::Local | Mode::Cold, _) => {}
        }
        if self.mode == Mode::Cold && self.watch_only {
            return Err(
                "an offline signer signs with the wallet’s own keys: a watch-only wallet has none"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

/// The Bitcoin signet servers the testnet's swaps read by default: two Esplora APIs of independent
/// operators (mempool.space and Blockstream), which answer every endpoint `ltr-swap`'s Esplora
/// client uses. No third independent operator was found on 2026-12-13 (Emzy's signet API has no
/// address index; mempool.ninja is mempool.space's), so with two a claim or refund takes the higher
/// fee estimate (`BtcQuorum::deadline_fee_estimate`, review F, L3). The user can change them on the
/// Settings screen.
pub const TESTNET_SWAP_ESPLORA: [&str; 2] = [
    "https://mempool.space/signet/api",
    "https://blockstream.info/signet/api",
];

/// The Bitcoin main-network servers main's swaps read by default: the same two operators' Esplora
/// APIs and a third, Emzy's mempool instance, each checked with real read-only requests (on
/// 2026-12-12, the third on 2026-12-13: the tip, a block, height 0's hash and header, a
/// transaction's hex, status, merkle proof and outspend, an address's outputs and payments, the fee
/// estimates). Three, so the fee median is a real middle and one operator answering low cannot set
/// it (review F, L3). The user can change them on the Settings screen.
pub const MAIN_SWAP_ESPLORA: [&str; 3] = [
    "https://mempool.space/api",
    "https://blockstream.info/api",
    "https://mempool.emzy.de/api",
];

/// The swap Esplora servers a network starts with: the three main-network servers on main, the
/// signet pair on the testnet; none on regtest (its Bitcoin is the developer's own).
pub fn default_swap_esplora(network: Network) -> Vec<String> {
    let list: &[&str] = match network {
        Network::Main => &MAIN_SWAP_ESPLORA,
        Network::Devnet => &TESTNET_SWAP_ESPLORA,
        Network::Regtest => &[],
    };
    list.iter().map(|u| (*u).to_owned()).collect()
}

/// The Sepolia JSON-RPC servers the testnet's Ethereum pairs read by default: three public
/// endpoints of independent operators (Allnodes' `PublicNode`, Tenderly and Automata's 1RPC),
/// checked on 2026-12-12 with real read-only requests (chain id 11155111, the finalized block,
/// Circle's USDC code, `eth_getLogs` over 50 blocks). Three, so the medians of fees and estimates
/// are a real middle and one operator answering nothing or nonsense leaves two (review E, M1). The
/// user can change them on the Settings screen.
pub const TESTNET_SWAP_ETH_RPC: [&str; 3] = [
    "https://ethereum-sepolia-rpc.publicnode.com",
    "https://sepolia.gateway.tenderly.co",
    "https://1rpc.io/sepolia",
];

/// The Ethereum main-network JSON-RPC servers main's Ethereum pairs read by default: three public
/// endpoints of independent operators (Allnodes' `PublicNode`, Tenderly and dRPC), checked on
/// 2026-12-12 with real read-only requests (chain id 1, the finalized block, USDC's code,
/// `eth_getLogs` over 50 blocks, the fee history). Three, as on the testnet (review E, M1). Automata's
/// 1RPC, the testnet's third, does not answer `eth_getCode` or `eth_getLogs` on main. The user can
/// change them on the Settings screen.
pub const MAIN_SWAP_ETH_RPC: [&str; 3] = [
    "https://ethereum-rpc.publicnode.com",
    "https://mainnet.gateway.tenderly.co",
    "https://eth.drpc.org",
];

/// The Ethereum JSON-RPC servers a network starts with: three main-network servers on main, three
/// Sepolia servers on the testnet; none on regtest (its anvil is the developer's own).
pub fn default_swap_eth_rpc(network: Network) -> Vec<String> {
    let list: &[&str] = match network {
        Network::Main => &MAIN_SWAP_ETH_RPC,
        Network::Devnet => &TESTNET_SWAP_ETH_RPC,
        Network::Regtest => &[],
    };
    list.iter().map(|u| (*u).to_owned()).collect()
}

/// The most Esplora servers swaps read Bitcoin from.
pub const MAX_SWAP_ESPLORA: usize = 8;

/// The swap Esplora servers ([`Settings::swap_esplora`]): none, or two to
/// [`MAX_SWAP_ESPLORA`] distinct `https://` URLs (plain `http://` only on this computer).
pub fn check_swap_esplora(urls: &[String]) -> Result<(), String> {
    check_servers("swap_esplora", "Esplora", urls)
}

/// Servers for swaps (`setting`, of `kind`): none, or two to [`MAX_SWAP_ESPLORA`] distinct
/// `https://` URLs (plain `http://` only on this computer).
pub fn check_servers(setting: &str, kind: &str, urls: &[String]) -> Result<(), String> {
    if urls.is_empty() {
        return Ok(());
    }
    if urls.len() < 2 || urls.len() > MAX_SWAP_ESPLORA {
        return Err(format!(
            "{setting} needs 2 to {MAX_SWAP_ESPLORA} {kind} servers of independent operators"
        ));
    }
    for (i, u) in urls.iter().enumerate() {
        let host = |rest: &str| {
            rest.split(['/', ':', '?', '#'])
                .next()
                .unwrap_or("")
                .to_owned()
        };
        let ok = if let Some(rest) = u.strip_prefix("https://") {
            !host(rest).is_empty()
        } else if let Some(rest) = u.strip_prefix("http://") {
            rest.starts_with("[::1]") || matches!(host(rest).as_str(), "127.0.0.1" | "localhost")
        } else {
            false
        };
        if !ok || u.chars().any(char::is_whitespace) {
            return Err(format!(
                "'{u}' is not an {kind} server's address: use https:// (plain http:// only on this computer)"
            ));
        }
        if urls.iter().take(i).any(|x| x == u) {
            return Err(format!("'{u}' is listed twice in {setting}"));
        }
    }
    Ok(())
}

/// A peer address as `--addnode` takes it here: `ip` or `ip:port` (`[v6]:port` for IPv6).
pub fn check_peer(p: &str) -> Result<(), String> {
    if p.parse::<SocketAddr>().is_ok_and(|a| a.port() != 0) || p.parse::<IpAddr>().is_ok() {
        Ok(())
    } else {
        Err(format!(
            "'{p}' is not a peer address: give an IP address and port, such as 127.0.0.1:47433"
        ))
    }
}

/// Whether `p` names an onion service (`<56 letters and digits>.onion`, with or without a port), as
/// `--addnode` takes one. The node checks the name's own checksum.
pub fn is_onion_peer(p: &str) -> bool {
    let (host, port) = p.rsplit_once(':').map_or((p, None), |(h, n)| (h, Some(n)));
    port.is_none_or(|n| {
        n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u16>().is_ok_and(|n| n != 0)
    }) && host.strip_suffix(".onion").is_some_and(|name| {
        name.len() == 56
            && name
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'2'..=b'7'))
    })
}

/// What is wrong with a full path typed or saved as text, on `platform`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathProblem {
    /// Not a full path: no drive or share on Windows (`C:\...`, `\\server\share\...`), no leading `/`
    /// elsewhere.
    Relative,
    /// A `..` step (with either separator on Windows).
    ParentDir,
    /// Only the root of a disk or share (`/`, `C:\`, `\\server\share`): a folder is needed under it.
    Root,
    /// Windows: a device path (`\\?\...`, `\\.\...`), which skips the system's own name rules.
    Device,
    /// Windows: a name the system does not allow in a path ([`bad_name`] has it).
    BadName,
}

/// The part of `text` after its root (`/` elsewhere; `C:\` or `C:/` and `\\server\share\` on
/// Windows), or `None` when `text` has no full-path root. The rule is the one
/// `Path::is_absolute` applies on that system, as a function of the text, so both systems' paths can
/// be tested on either.
fn after_root(windows: bool, text: &str) -> Option<&str> {
    if !windows {
        return text.strip_prefix('/');
    }
    if let Some(r) = text.strip_prefix(r"\\").or_else(|| text.strip_prefix("//")) {
        return after_share(r);
    }
    after_drive(text)
}

/// A Windows path separator.
fn is_win_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// `rest` of `C:\rest` (or `C:/rest`).
fn after_drive(t: &str) -> Option<&str> {
    let mut c = t.chars();
    let (letter, colon, sep) = (c.next()?, c.next()?, c.next()?);
    (letter.is_ascii_alphabetic() && colon == ':' && is_win_sep(sep)).then_some(c.as_str())
}

/// `rest` of `server\share\rest`: a server and a share are both needed.
fn after_share(t: &str) -> Option<&str> {
    let mut it = t.splitn(3, is_win_sep);
    it.next()
        .filter(|x| !x.is_empty() && *x != "?" && *x != ".")?;
    it.next().filter(|x| !x.is_empty())?;
    Some(it.next().unwrap_or(""))
}

/// Whether `text` starts as a Windows device path: two separators, then `?` or `.`, then a separator.
fn is_device_path(text: &str) -> bool {
    let mut c = text.chars();
    matches!(
        (c.next(), c.next(), c.next(), c.next()),
        (Some(a), Some(b), Some('?' | '.'), Some(d)) if is_win_sep(a) && is_win_sep(b) && is_win_sep(d)
    )
}

/// The names Windows keeps for devices, with or without an extension (`NUL.txt` is `NUL`).
fn is_reserved_name(step: &str) -> bool {
    let base = step.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = base.to_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
        .is_some_and(|d| {
            let mut c = d.chars();
            matches!(c.next(), Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'))
                && c.next().is_none()
        })
}

/// Whether Windows refuses `step` as the name of a file or folder: it ends with a dot or a space,
/// is a reserved device name, or has one of `< > : " | ? *` or a control character in it.
fn is_bad_step(step: &str) -> bool {
    step != "."
        && step != ".."
        && !step.is_empty()
        && (step.ends_with(['.', ' '])
            || is_reserved_name(step)
            || step
                .chars()
                .any(|c| c.is_control() || "<>:\"|?*".contains(c)))
}

/// The first name of `text` (a full path on Windows) that Windows does not allow, with what the root
/// of the path (`C:`, `\\server\share`) left out: none on any other system, where only `/` and
/// NUL are barred.
pub fn bad_name(platform: Platform, text: &str) -> Option<&str> {
    if platform != Platform::Windows {
        return None;
    }
    after_root(true, text)?
        .split(is_win_sep)
        .find(|s| is_bad_step(s))
}

/// What is wrong with `text` as a full path to a folder (or file) on `platform`, if anything.
pub fn path_problem(platform: Platform, text: &str) -> Option<PathProblem> {
    let windows = platform == Platform::Windows;
    if windows && is_device_path(text) {
        return Some(PathProblem::Device);
    }
    let Some(rest) = after_root(windows, text) else {
        return Some(PathProblem::Relative);
    };
    let sep = |c: char| c == '/' || (windows && c == '\\');
    let mut steps = rest.split(sep);
    if steps.clone().any(|c| c == "..") {
        return Some(PathProblem::ParentDir);
    }
    if steps.all(|c| c.is_empty() || c == ".") {
        return Some(PathProblem::Root);
    }
    if bad_name(platform, text).is_some() {
        return Some(PathProblem::BadName);
    }
    None
}

fn path_error(what: &str, p: &Path, with_root: bool) -> Result<(), String> {
    let text = p.to_string_lossy();
    let problem =
        path_problem(Platform::current(), &text).filter(|p| with_root || *p != PathProblem::Root);
    match problem {
        None => Ok(()),
        Some(PathProblem::Relative) => Err(format!(
            "the {what} must be an absolute path: {}",
            p.display()
        )),
        Some(PathProblem::ParentDir) => {
            Err(format!("the {what} may not contain '..': {}", p.display()))
        }
        Some(PathProblem::Root) => Err(format!("the {what} cannot be the root directory")),
        Some(PathProblem::Device) => Err(format!(
            "the {what} may not be a device path (starting \\\\?\\ or \\\\.\\): {}",
            p.display()
        )),
        Some(PathProblem::BadName) => Err(format!(
            "the {what} has a name Windows does not allow ('{}': a name may not end with a dot or a \
             space, be CON, PRN, AUX, NUL, COM1 to COM9 or LPT1 to LPT9, or contain : < > \" | ? *)",
            bad_name(Platform::current(), &text).unwrap_or("")
        )),
    }
}

fn check_file(what: &str, p: &Path) -> Result<(), String> {
    path_error(what, p, false)
}

fn check_dir(what: &str, p: &Path) -> Result<(), String> {
    path_error(what, p, true)
}

/// A path typed by the operator: `~` and `~/…` start at the home directory (on Windows `~\…` too);
/// surrounding spaces go.
pub fn expand_home(input: &str, home: &Path) -> PathBuf {
    expand_home_for(Platform::current(), input, home)
}

/// [`expand_home`] with the system named, so each system's way of writing a path is tested on any.
pub fn expand_home_for(platform: Platform, input: &str, home: &Path) -> PathBuf {
    let t = input.trim();
    if t == "~" {
        home.to_path_buf()
    } else if let Some(rest) = t.strip_prefix("~/") {
        home.join(rest)
    } else if let Some(rest) = t
        .strip_prefix("~\\")
        .filter(|_| platform == Platform::Windows)
    {
        home.join(rest)
    } else {
        PathBuf::from(t)
    }
}

/// Read the settings file: `Ok(None)` when there is none yet (first run).
pub fn load(path: &Path) -> Result<Option<Settings>, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{} is not valid: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Write the settings file atomically, readable only by this user (it may hold the remote node's
/// password).
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    write_private(
        path,
        &serde_json::to_vec_pretty(settings).map_err(io::Error::other)?,
    )
}

/// Write `json` to `path` atomically, mode 0600 (on Windows an owner-only ACL). The temporary file
/// is removed first, so a file another user left there (with other permissions) is never reused.
pub(crate) fn write_private(path: &Path, json: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    {
        #[cfg(unix)]
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        #[cfg(windows)]
        let mut f = ltr_windows::private::create_file(&tmp, ltr_windows::private::Create::New)?;
        f.write_all(json)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// The file the app writes in a data directory it made (or took over while it was empty): its
/// presence says the folder is the app's own, so making it private to one account is the app's to
/// do. A folder the person had before, with their own things in it (Documents, the profile), has
/// none and is left alone.
pub const DATADIR_MARKER: &str = ".lataris-datadir";

/// What the app's own log folder holds: `lataris-desktop.log` and its rotated files, nothing else.
/// `None` when it cannot be read. The log is opened at every launch, in the default data folder's
/// `logs`, before the person has set anything up (applog.rs).
fn app_log_files(logs: &Path) -> Option<usize> {
    let mut n = 0;
    for entry in fs::read_dir(logs).ok()? {
        let name = entry.ok()?.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("lataris-desktop") && name.ends_with(".log")) {
            return None;
        }
        n += 1;
    }
    Some(n)
}

/// Whether the app may take `dir` as its data directory and restrict it to this account (on
/// Windows, an ACL on the whole tree): it is the app's own (the marker), it holds nothing, or it
/// holds what the app itself keeps there before the marker existed or before setup: `lataris.toml`,
/// a network's folder, or its own `logs` folder (holding the app's log files; an empty one counts
/// only when it is all there is). A missing folder is fine (it is made). Any other folder with
/// things in it is not the app's to restrict.
pub fn datadir_is_ours(dir: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    let mut count = 0;
    let mut empty_logs = false;
    for entry in entries {
        let entry = entry?;
        count += 1;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let own_dir = [Network::Main, Network::Devnet, Network::Regtest]
            .iter()
            .any(|n| name == n.name());
        if name == DATADIR_MARKER || name == "lataris.toml" || (own_dir && entry.path().is_dir()) {
            return Ok(true);
        }
        if name == "logs" && entry.path().is_dir() {
            match app_log_files(&entry.path()) {
                Some(0) => empty_logs = true,
                Some(_) => return Ok(true),
                None => {}
            }
        }
    }
    Ok(count == 0 || (count == 1 && empty_logs))
}

/// Put the marker in a data directory the app now owns (best effort: without it, the folder still
/// passes [`datadir_is_ours`] by what it holds).
fn write_marker(dir: &Path) {
    let _ = fs::write(
        dir.join(DATADIR_MARKER),
        "This folder is the Lataris desktop app's data folder.\n",
    );
}

/// Create a directory of the app's own (mode 0700 when new; on Windows an owner-only ACL, which
/// what is made in it inherits). An existing one is used as it is: see [`check_private`].
pub fn create_datadir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    make_private(dir)
}

/// [`create_datadir`] for the data directory of the settings: a new one gets the marker at once, an
/// existing one that is the app's (empty, or with what the app keeps in it) gets it too, and any
/// other existing folder is left exactly as it is (on Windows also one that belongs to another
/// account, whatever it holds: [`check_private`] refuses it).
pub fn claim_datadir(dir: &Path) -> io::Result<()> {
    let existed = dir.is_dir();
    if existed && (!datadir_is_ours(dir)? || owned_by_another_account(dir)) {
        return Ok(());
    }
    create_datadir(dir)?;
    write_marker(dir);
    Ok(())
}

#[cfg(unix)]
fn make_private(dir: &Path) -> io::Result<()> {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

#[cfg(windows)]
fn make_private(dir: &Path) -> io::Result<()> {
    ltr_windows::private::restrict(dir)
}

/// This process's effective user and group.
#[cfg(unix)]
#[allow(unsafe_code)]
fn me() -> (u32, u32) {
    // SAFETY: geteuid and getegid cannot fail and touch no memory.
    unsafe { (libc::geteuid(), libc::getegid()) }
}

/// Whether someone other than this user (and root) may change entries in a directory, or the
/// contents of a file, with this metadata.
#[cfg(unix)]
fn others_may_write(m: &fs::Metadata, gid: u32) -> bool {
    let mode = m.mode();
    mode & 0o002 != 0 || (mode & 0o020 != 0 && m.gid() != gid)
}

/// Refuse a data directory that another local user could have prepared or could change: the node
/// reads `<datadir>/lataris.toml` (which can bind the RPC elsewhere or pin its peers), and the
/// wallet lives in `<datadir>/<network>/wallet/`. Checked before every start:
/// - every symbolic link in the path as given belongs to this user or root;
/// - the directory itself (after links) belongs to this user, and no one else may write to it;
/// - every directory above it belongs to this user or root, and one that others may write to has
///   the sticky bit (as `/tmp` does), so no one else can rename or replace what is in it;
/// - `<datadir>/lataris.toml`, `<datadir>/<network>/`, its `wallet/`, `watch-only/` and `signed/`,
///   where they exist, belong to this user and no one else may write to them;
/// - with a remote node's cookie file: see [`check_cookie_file_as`].
///
/// `Ok` holds what the check changed, for the log: on unix nothing (it only refuses).
#[cfg(unix)]
pub fn check_private(s: &Settings) -> Result<Vec<String>, String> {
    check_private_as(s, me()).map(|()| Vec::new())
}

/// Windows: refuse a data directory that another account of the computer prepared or can change,
/// and make private what is the person's own. Checked before every start, for the data directory
/// and, where they exist, `lataris.toml`, `<network>/`, its `wallet/`, `watch-only/` and `signed/`
/// (owner and entries of each, read with links followed):
/// - its owner must be this user, the Administrators (what a program run as administrator makes)
///   or `SYSTEM` ([`ltr_windows::private::access`]): any other account could change who may open
///   it at any time, so the start stops, with the reason and what to do with a wallet in it. An
///   owner that no account of this computer is (a folder from an earlier Windows installation) is
///   accepted when no entry lets a live account change it, and the folder is made the person's;
///   on a network drive the owner is not judged (the server decides who may open it; some NAS
///   name one account of their own for everyone), and the log says so;
/// - a junction or symbolic link (opened as the link) owned by another account is refused: it
///   could be pointed elsewhere at any time. Other reparse points (those of `OneDrive`) are not links;
/// - no entry may let another account change it, nor read it in the wallet's folders; the data
///   directory and the wallet's directory ([`Settings::wallet_dir`]) must even have the owner-only
///   ACL of [`ltr_windows::private`], what mode 0700 is on unix and what a data directory the app
///   creates gets ([`create_datadir`]). Anything else of the person's own is given the owner-only
///   ACL (a directory the operator made inherits the one above it, which lets other users in on
///   `C:\` and other drives), and `Ok` says so for the log; what cannot be given it stops the
///   start, with the reason;
/// - on a drive whose file system keeps no ACLs (FAT, exFAT) nothing can be private: the start
///   goes on, and `Ok` says so for the log.
///
/// The unix checks of the directories above and of links along the path have no direct
/// counterpart in ACLs and are not made here.
#[cfg(windows)]
pub fn check_private(s: &Settings) -> Result<Vec<String>, String> {
    use ltr_windows::private::{Access, access, is_owner_only, restrict};
    if !datadir_is_ours(&s.datadir)
        .map_err(|e| format!("cannot read {}: {e}", s.datadir.display()))?
    {
        return Err(foreign_folder_text(&s.datadir));
    }
    let refuse = |p: &Path, why: &str| {
        format!(
            "{} {why}. Another account of this computer could change the node's settings or the \
             wallet's files there. Choose another data directory (the default, in your user \
             folder, works). If your wallet is in this folder: make a new folder yourself, copy \
             only the wallet's folder ({}) into it at the same place (not lataris.toml), choose \
             the new folder in Settings, and keep the old one until the wallet opens there",
            p.display(),
            Path::new(s.network.name()).join(WALLET_DIR).display()
        )
    };
    let mut changed = Vec::new();
    // (path, read by others matters, the owner-only ACL itself is wanted), the data directory first:
    // making it private passes its entry on to what inherits in it.
    let (wallets, watch_only) = (
        s.net_dir().join(WALLET_DIR),
        s.net_dir().join(WATCH_ONLY_DIR),
    );
    let items = [
        (s.datadir.clone(), true, true),
        (s.datadir.join("lataris.toml"), false, false),
        (s.net_dir(), false, false),
        (wallets.clone(), true, s.wallet_dir() == wallets),
        (watch_only.clone(), true, s.wallet_dir() == watch_only),
        (s.signed_dir(), true, false),
    ];
    for (p, read, owner_only) in items {
        // What is inside is made later (the wallet's directory by the wallet service).
        if p != s.datadir && fs::symlink_metadata(&p).is_err() {
            continue;
        }
        let found = access(&p, read).map_err(|e| format!("cannot check {}: {e}", p.display()))?;
        let open = match found {
            Access::NoAcls => {
                if p == s.datadir {
                    changed.push(format!(
                        "{} is on a drive that keeps no permissions (FAT or exFAT): every account \
                         of this computer can read and change the node's settings and the \
                         wallet's files there",
                        p.display()
                    ));
                }
                continue;
            }
            Access::OtherOwner(who) => {
                return Err(refuse(&p, &format!("belongs to another account ({who})")));
            }
            Access::ForeignLink(who) => {
                return Err(refuse(
                    &p,
                    &format!(
                        "is a link (a junction or symbolic link) that another account owns ({who})"
                    ),
                ));
            }
            Access::NetworkOwner(who) => {
                changed.push(format!(
                    "{} is on a network drive and belongs to {who}: the server decides who may \
                     open it, which the app cannot check",
                    p.display()
                ));
                continue;
            }
            Access::UnknownOwner(sid) => Some(format!(
                "belonged to {sid}, an account this computer does not know (a folder from an \
                 earlier Windows installation or another computer)"
            )),
            Access::OthersMayWrite(who) => Some(format!("could be changed by {who}")),
            Access::OthersMayRead(who) => Some(format!("could be read by {who}")),
            Access::Private if owner_only && !is_owner_only(&p).unwrap_or(false) => {
                Some("could be opened by other accounts".to_owned())
            }
            Access::Private => None,
        };
        let Some(why) = open else { continue };
        restrict(&p).map_err(|e| {
            format!(
                "{} is not private to your Windows account, and the app cannot make it so ({e}). \
                 Other users of this computer might read or change the wallet's files there. \
                 Choose another data directory (the default, in your user folder, works), or give \
                 this one permissions for your account only",
                p.display()
            )
        })?;
        changed.push(format!(
            "{} {why}: it is now private to your account (an owner-only ACL, as a data directory \
             the app creates gets)",
            p.display()
        ));
    }
    Ok(changed)
}

/// Windows: whether the existing folder `dir` belongs to another account ([`check_private`] says
/// why the start stops). [`claim_datadir`] puts no marker in such a folder.
#[cfg(windows)]
fn owned_by_another_account(dir: &Path) -> bool {
    matches!(
        ltr_windows::private::access(dir, false),
        Ok(ltr_windows::private::Access::OtherOwner(_)
            | ltr_windows::private::Access::ForeignLink(_))
    )
}

#[cfg(not(windows))]
fn owned_by_another_account(_dir: &Path) -> bool {
    false
}

/// What the app says (in English; the screen has the translated sentence) when it will not take a
/// folder that already holds the person's own things.
pub fn foreign_folder_text(dir: &Path) -> String {
    format!(
        "{} already holds other files, so the app will not make it private to your account (that \
         would change who can open everything in it). Choose an empty folder or a new one, such as \
         a folder named Lataris",
        dir.display()
    )
}

#[cfg(unix)]
fn check_private_as(s: &Settings, (uid, gid): (u32, u32)) -> Result<(), String> {
    let fix = |p: &Path, why: &str| {
        format!(
            "{} {why}. Another user of this computer could change the node's settings or the \
             wallet's files there. Choose another data directory, or fix it (chmod 700, and it \
             must belong to you)",
            p.display()
        )
    };
    let ours_or_root = |m: &fs::Metadata| m.uid() == uid || m.uid() == 0;
    for p in s.datadir.ancestors() {
        let m =
            fs::symlink_metadata(p).map_err(|e| format!("cannot check {}: {e}", p.display()))?;
        if m.file_type().is_symlink() && !ours_or_root(&m) {
            return Err(fix(p, "is a link that belongs to another user"));
        }
    }
    let real = fs::canonicalize(&s.datadir)
        .map_err(|e| format!("cannot check {}: {e}", s.datadir.display()))?;
    let m = fs::metadata(&real).map_err(|e| format!("cannot check {}: {e}", real.display()))?;
    if !m.is_dir() {
        return Err(format!("{} is not a directory", real.display()));
    }
    if m.uid() != uid {
        return Err(fix(&real, "belongs to another user"));
    }
    if others_may_write(&m, gid) {
        return Err(fix(&real, "can be written by other users"));
    }
    for p in real.ancestors().skip(1) {
        let m = fs::metadata(p).map_err(|e| format!("cannot check {}: {e}", p.display()))?;
        if !ours_or_root(&m) {
            return Err(fix(
                p,
                "(a directory above the data directory) belongs to another user",
            ));
        }
        if others_may_write(&m, gid) && m.mode() & 0o1000 == 0 {
            return Err(fix(
                p,
                "(a directory above the data directory) can be written by other users",
            ));
        }
    }
    for p in [
        s.datadir.join("lataris.toml"),
        s.net_dir(),
        s.net_dir().join(WALLET_DIR),
        s.net_dir().join(WATCH_ONLY_DIR),
        s.signed_dir(),
    ] {
        let Ok(link) = fs::symlink_metadata(&p) else {
            continue;
        };
        let target = fs::metadata(&p).map_err(|e| format!("cannot check {}: {e}", p.display()))?;
        if link.uid() != uid || target.uid() != uid {
            return Err(fix(&p, "belongs to another user"));
        }
        if others_may_write(&target, gid) {
            return Err(fix(&p, "can be written by other users"));
        }
    }
    let cookie = s
        .remote
        .as_ref()
        .filter(|_| s.mode == Mode::Remote)
        .and_then(|r| r.cookie_file.as_deref());
    if let Some(cookie) = cookie {
        check_cookie_file_as(cookie, (uid, gid))?;
    }
    Ok(())
}

/// Refuse a remote node's cookie file that another local user could read (and so use the node's
/// RPC) or replace: every link in the path as given belongs to this user or root; the file itself
/// (after links) is a regular file that belongs to this user or root and that no one else may read
/// or write; every directory above it belongs to this user or root, and one that others may write
/// to has the sticky bit.
#[cfg(unix)]
fn check_cookie_file_as(p: &Path, (uid, gid): (u32, u32)) -> Result<(), String> {
    let fix = |q: &Path, why: &str| {
        format!(
            "the remote node's cookie file: {} {why}. Another user of this computer could read it \
             and use that node's RPC, or replace it. Keep the copy where only you can reach it \
             (chmod 600, in a directory of your own), or use the node's RPC user and password",
            q.display()
        )
    };
    let ours_or_root = |m: &fs::Metadata| m.uid() == uid || m.uid() == 0;
    for q in p.ancestors() {
        let m =
            fs::symlink_metadata(q).map_err(|e| format!("cannot check {}: {e}", q.display()))?;
        if m.file_type().is_symlink() && !ours_or_root(&m) {
            return Err(fix(q, "is a link that belongs to another user"));
        }
    }
    let real = fs::canonicalize(p).map_err(|e| format!("cannot check {}: {e}", p.display()))?;
    let m = fs::metadata(&real).map_err(|e| format!("cannot check {}: {e}", real.display()))?;
    if !m.is_file() {
        return Err(fix(&real, "is not a file"));
    }
    if !ours_or_root(&m) {
        return Err(fix(&real, "belongs to another user"));
    }
    let mode = m.mode();
    if mode & 0o004 != 0 || (mode & 0o040 != 0 && m.gid() != gid) {
        return Err(fix(&real, "can be read by other users"));
    }
    if others_may_write(&m, gid) {
        return Err(fix(&real, "can be written by other users"));
    }
    for q in real.ancestors().skip(1) {
        let m = fs::metadata(q).map_err(|e| format!("cannot check {}: {e}", q.display()))?;
        if !ours_or_root(&m) {
            return Err(fix(q, "(a directory above it) belongs to another user"));
        }
        if others_may_write(&m, gid) && m.mode() & 0o1000 == 0 {
            return Err(fix(
                q,
                "(a directory above it) can be written by other users",
            ));
        }
    }
    Ok(())
}

/// The directory, under the bundle's resources, that holds the built web wallet.
pub const WEB_RESOURCE: &str = "wallet-web";
/// The directory, under the bundle's resources, that holds `latarisd` and `ltr-walletd`. The
/// installers put them there (the .deb's `/usr/lib/Lataris/bin`), not next to the app's executable,
/// so they are not on anyone's `PATH`.
pub const BIN_RESOURCE: &str = "bin";

/// Where to look for the programs and the web wallet, in order.
///
/// A packaged app ([`SearchPath::packaged`], every release build) looks only inside its own bundle:
/// the programs in `<resources>/bin`, the web wallet in `<resources>/wallet-web`. Settings, environment variables and the repository are not searched.
/// A development build (debug) keeps the longer search below.
#[derive(Clone, Debug, Default)]
pub struct SearchPath {
    /// A packaged app: search the bundle only.
    pub packaged: bool,
    /// `$LTR_DESKTOP_BIN_DIR` (development builds only).
    pub env_bin_dir: Option<PathBuf>,
    /// `$LTR_DESKTOP_WEB_DIR` (development builds only).
    pub env_web_dir: Option<PathBuf>,
    /// The directory of this executable.
    pub exe_dir: Option<PathBuf>,
    /// The app's bundled resources.
    pub resource_dir: Option<PathBuf>,
    /// Development builds only: the repository this app was built in.
    pub repo: Option<PathBuf>,
}

/// The resources of a packaged app whose executable is in `exe_dir`: `<exe_dir>/../lib/<product>`
/// when it exists (the .deb's `/usr/lib/<product>`, the `AppImage`'s `usr/lib/<product>`), otherwise
/// `exe_dir` itself (a release build run from `target/release`, where Tauri's build step copies the
/// resources: `target/release/bin/`, `target/release/wallet-web/`). Worked out from the executable's own path only: unlike Tauri's `resource_dir()`, it
/// never follows `$APPDIR`.
///
/// On macOS the executable is in `<app>.app/Contents/MacOS/` and the resources in
/// `<app>.app/Contents/Resources/`; on Windows the installers put the resources next to the
/// executable (`exe_dir` itself).
#[cfg(not(target_os = "macos"))]
pub fn bundle_resource_dir(exe_dir: &Path, product: &str) -> PathBuf {
    let lib = exe_dir.join("..").join("lib").join(product);
    match lib.canonicalize() {
        Ok(d) if d.is_dir() => d,
        _ => exe_dir.to_path_buf(),
    }
}

/// The resources of a packaged app whose executable is in `exe_dir`: `<exe_dir>/../Resources`
/// (`Contents/Resources` of the `.app`) when it exists, otherwise `exe_dir` itself (a release
/// build run from `target/release`).
#[cfg(target_os = "macos")]
pub fn bundle_resource_dir(exe_dir: &Path, _product: &str) -> PathBuf {
    let res = exe_dir.join("..").join("Resources");
    match res.canonicalize() {
        Ok(d) if d.is_dir() => d,
        _ => exe_dir.to_path_buf(),
    }
}

impl SearchPath {
    /// The search of a packaged app with its executable in `exe_dir`: `resource_dir/bin` for the
    /// programs, `resource_dir/wallet-web` for the web wallet, and nothing else.
    pub fn packaged(exe_dir: PathBuf, resource_dir: PathBuf) -> Self {
        Self {
            packaged: true,
            exe_dir: Some(exe_dir),
            resource_dir: Some(resource_dir),
            ..Self::default()
        }
    }

    /// Directories that may hold `latarisd` and `ltr-walletd`, most specific first.
    pub fn bin_dirs(&self, settings: &Settings) -> Vec<PathBuf> {
        if self.packaged {
            return self
                .resource_dir
                .iter()
                .map(|d| d.join(BIN_RESOURCE))
                .collect();
        }
        let mut v: Vec<PathBuf> = Vec::new();
        v.extend(settings.bin_dir.clone());
        v.extend(self.env_bin_dir.clone());
        v.extend(self.exe_dir.clone());
        if let Some(r) = &self.repo {
            v.push(r.join("target/debug"));
            v.push(r.join("target/release"));
        }
        v
    }

    /// Directories that may hold the built web wallet.
    pub fn web_dirs(&self, settings: &Settings) -> Vec<PathBuf> {
        if self.packaged {
            return self
                .resource_dir
                .iter()
                .map(|d| d.join(WEB_RESOURCE))
                .collect();
        }
        let mut v: Vec<PathBuf> = Vec::new();
        v.extend(settings.web_dir.clone());
        v.extend(self.env_web_dir.clone());
        if let Some(d) = &self.exe_dir {
            v.push(d.join(WEB_RESOURCE));
        }
        if let Some(d) = &self.resource_dir {
            v.push(d.join(WEB_RESOURCE));
        }
        if let Some(r) = &self.repo {
            v.push(r.join("apps/wallet-web/dist"));
        }
        v
    }

    /// What to do when something is not found.
    fn hint(&self, what: &str) -> String {
        if self.packaged {
            "this packaged app runs only the copy installed with it: reinstall the app".to_owned()
        } else if what == "web" {
            "build it (pnpm --filter @ltr/wallet-web build) or set LTR_DESKTOP_WEB_DIR".to_owned()
        } else {
            format!(
                "build it (cargo build -p {what}), put it next to this app, or set \
                 LTR_DESKTOP_BIN_DIR"
            )
        }
    }
}

/// Found programs and web files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Programs {
    /// The node (none in [`Mode::Remote`], which runs no node).
    pub node: Option<PathBuf>,
    /// The wallet service.
    pub wallet: PathBuf,
    /// The built web wallet.
    pub web_dir: PathBuf,
    /// The CPU miner, when the app has one and this build offers it (see
    /// [`crate::miner::offered`]); a missing miner is not an error.
    pub miner: Option<PathBuf>,
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Windows has no execute bit: a file named `<program>.exe` is a program.
#[cfg(windows)]
fn is_executable(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file())
}

/// The first executable `name` in `dirs`.
pub fn find_program(name: &str, dirs: &[PathBuf]) -> Result<PathBuf, String> {
    find_program_or(name, dirs, &SearchPath::default().hint(name))
}

fn searched(dirs: &[PathBuf]) -> String {
    if dirs.is_empty() {
        "nowhere".to_owned()
    } else {
        let v: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        v.join(", ")
    }
}

fn find_program_or(name: &str, dirs: &[PathBuf], hint: &str) -> Result<PathBuf, String> {
    // `latarisd.exe` on Windows; the bare name elsewhere (the suffix is empty).
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.iter()
        .map(|d| d.join(&file))
        .find(|p| is_executable(p))
        .ok_or_else(|| format!("{name} not found (looked in: {}). {hint}", searched(dirs)))
}

/// The first directory in `dirs` with an `index.html`.
pub fn find_web_dir(dirs: &[PathBuf]) -> Result<PathBuf, String> {
    find_web_dir_or(dirs, &SearchPath::default().hint("web"))
}

fn find_web_dir_or(dirs: &[PathBuf], hint: &str) -> Result<PathBuf, String> {
    dirs.iter()
        .find(|d| d.join("index.html").is_file())
        .cloned()
        .ok_or_else(|| {
            format!(
                "the built web wallet was not found (looked in: {}). {hint}",
                searched(dirs)
            )
        })
}

/// A packaged app refuses settings that name `bin_dir` or `web_dir`: those are development
/// settings, and a packaged app runs only what it was installed with. This is a problem with the
/// settings (saving them again from the app's Settings screen removes both keys, see
/// [`dev_dirs_to_keep`]), not a missing program.
pub fn refuse_dev_settings(search: &SearchPath, settings: &Settings) -> Result<(), String> {
    if !search.packaged {
        return Ok(());
    }
    for (key, set) in [
        ("bin_dir", settings.bin_dir.is_some()),
        ("web_dir", settings.web_dir.is_some()),
    ] {
        if set {
            return Err(format!(
                "settings.json sets {key}, a setting for development builds only. This packaged \
                 app runs only the programs and web wallet installed with it. Open Settings and \
                 save (that removes {key}), or remove {key} from settings.json"
            ));
        }
    }
    Ok(())
}

/// Whether the setting `key` of `<datadir>/lataris.toml` with this `value` leads the node past Tor: a
/// listener that other computers reach (the RPC's address is the metrics' too), or another proxy or name
/// of the node than the app's settings give.
fn leads_past_tor(key: &str, value: &toml::Value) -> bool {
    let here = |ip: Option<IpAddr>| ip.is_some_and(|ip| ip.is_loopback());
    let text = value.as_str().unwrap_or_default();
    match key {
        "listen" | "i2p-only" => value.as_bool() != Some(false),
        "p2pbind" | "onion" | "i2pproxy" | "externalip" => true,
        "rpcbind" => !here(text.parse().ok()),
        "onionbind" => !here(text.parse::<SocketAddr>().ok().map(|a| a.ip())),
        _ => false,
    }
}

/// With Tor on, refuse to start the app's own node when `lataris.toml` in the data directory, which the
/// node reads for what the app does not say, has a setting for this network that [`leads_past_tor`] (its
/// value is not quoted). A file that cannot be read is refused too: the node would not start with it
/// either.
pub fn refuse_ways_past_tor(s: &Settings) -> Result<(), String> {
    if s.tor.is_none() || s.mode != Mode::Local {
        return Ok(());
    }
    let path = s.datadir.join("lataris.toml");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let file: toml::Table = text.parse().map_err(|e: toml::de::Error| {
        let line = e.span().map_or(0, |at| {
            text.bytes().take(at.start).filter(|b| *b == b'\n').count() + 1
        });
        format!("{} is not valid TOML (line {line})", path.display())
    })?;
    // A network's own table wins over the top level, as the node reads the file.
    let mut all = file.clone();
    for network in [s.network.name(), s.network.display_name()] {
        if let Some(own) = file.get(network).and_then(toml::Value::as_table) {
            all.extend(own.clone());
        }
    }
    let found: Vec<String> = all
        .iter()
        .map(|(k, v)| (k.replace('_', "-"), v))
        .filter(|(k, v)| leads_past_tor(k, v))
        .map(|(k, _)| k)
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} sets {}, which would lead the node past Tor. Remove it from that file, or turn Tor off in \
         Settings",
        path.display(),
        found.join(", ")
    ))
}

/// Into `tor`, chosen on the screen while the settings file at `path` cannot be read as a whole: what
/// the file says of Tor besides the address and the screen cannot show (`only`, `control`), where that
/// much of it can be read.
pub fn keep_readable_tor(path: &Path, tor: &mut TorSettings) {
    let file = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let Some(saved) = file.as_ref().and_then(|v| v.get("tor")) else {
        return;
    };
    if let Some(only) = saved.get("only").and_then(serde_json::Value::as_bool) {
        tor.only = only;
    }
    let control = saved.get("control").and_then(serde_json::Value::as_str);
    if let Some(control) = control.and_then(|c| c.parse().ok()) {
        tor.control = Some(control);
    }
}

/// The `bin_dir` and `web_dir` to keep when the settings are saved from the app's screen, which
/// has no field for them: a development build keeps what an operator wrote into the file, a
/// packaged app drops them (it would refuse them, see [`refuse_dev_settings`]).
pub fn dev_dirs_to_keep(
    saved: Option<Settings>,
    packaged: bool,
) -> (Option<PathBuf>, Option<PathBuf>) {
    match saved {
        Some(s) if !packaged => (s.bin_dir, s.web_dir),
        _ => (None, None),
    }
}

/// Find the programs and the web wallet `settings` need (after [`refuse_dev_settings`]): the node
/// only in [`Mode::Local`]. For [`Mode::Cold`], see [`locate_cli`].
pub fn locate(search: &SearchPath, settings: &Settings) -> Result<Programs, String> {
    refuse_dev_settings(search, settings)?;
    let bins = search.bin_dirs(settings);
    let node = match settings.mode {
        Mode::Local => Some(find_program_or(NODE_BIN, &bins, &search.hint(NODE_BIN))?),
        Mode::Remote | Mode::Cold => None,
    };
    let miner = if settings.mode == Mode::Local && crate::miner::offered() {
        find_program(MINER_BIN, &bins).ok()
    } else {
        None
    };
    Ok(Programs {
        node,
        wallet: find_program_or(WALLET_BIN, &bins, &search.hint(WALLET_BIN))?,
        web_dir: find_web_dir_or(&search.web_dirs(settings), &search.hint("web"))?,
        miner,
    })
}

/// The first program of an installed app that the settings need and that is not in its folder: where it
/// should be. `None` when all are there, and in a development build, which has no folder of its own.
pub fn missing_program(search: &SearchPath, settings: &Settings) -> Option<PathBuf> {
    if !search.packaged {
        return None;
    }
    let needed: &[&str] = match settings.mode {
        Mode::Local => &[NODE_BIN, WALLET_BIN],
        Mode::Remote => &[WALLET_BIN],
        Mode::Cold => &[CLI_BIN],
    };
    let dirs = search.bin_dirs(settings);
    let name = needed.iter().find(|n| find_program(n, &dirs).is_err())?;
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    Some(dirs.first()?.join(file))
}

/// Find `ltr-wallet-cli`, the offline signer's program (after [`refuse_dev_settings`]).
pub fn locate_cli(search: &SearchPath, settings: &Settings) -> Result<PathBuf, String> {
    refuse_dev_settings(search, settings)?;
    find_program_or(CLI_BIN, &search.bin_dirs(settings), &search.hint(CLI_BIN))
}

/// The remote node to save from what the screen sent. The screen never receives the saved password
/// ([`Settings::without_secrets`]), so an empty one means "keep the saved one", but only for the same
/// host, port and user: a password is never sent to a node it was not given for.
pub fn merge_remote(mut chosen: RemoteNode, saved: Option<&RemoteNode>) -> RemoteNode {
    if chosen.rpc_user.is_some() && chosen.rpc_password.as_deref().is_none_or(str::is_empty) {
        chosen.rpc_password = saved
            .filter(|s| {
                s.host == chosen.host
                    && s.rpc_port == chosen.rpc_port
                    && s.rpc_user == chosen.rpc_user
            })
            .and_then(|s| s.rpc_password.clone());
    }
    chosen
}

/// What the app remembers about its own screen, apart from the settings: `ui-state.json` in the
/// config directory (mode 0600).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiState {
    /// When the backup reminder was last put off (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_reminder_dismissed_at: Option<u64>,
    /// When the update check last got an answer (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_checked_at: Option<u64>,
    /// When the update check was last tried, answered or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_attempted_at: Option<u64>,
    /// The newer version the last check found, as `1.2.3`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_available: Option<String>,
    /// When the last check found a corrected build of this version: its file's date (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_corrected_date: Option<u64>,
}

/// The file [`UiState`] lives in.
pub const UI_STATE_FILE: &str = "ui-state.json";

/// Read the screen's state; a missing or unreadable file is an empty state (it holds nothing that
/// matters for safety: at worst a reminder shows again).
pub fn load_ui_state(path: &Path) -> UiState {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Write the screen's state atomically, readable only by this user.
pub fn save_ui_state(path: &Path, state: &UiState) -> io::Result<()> {
    write_private(
        path,
        &serde_json::to_vec_pretty(state).map_err(io::Error::other)?,
    )
}

// Unix paths, modes and owners throughout: these tests run on unix.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn settings(network: Network, prune_mib: u64) -> Settings {
        Settings {
            network,
            datadir: PathBuf::from("/home/u/.lataris-desktop"),
            prune_mib,
            peers: Vec::new(),
            bin_dir: None,
            web_dir: None,
            mode: Mode::Local,
            remote: None,
            watch_only: false,
            accept_incoming: false,
            swap_esplora: None,
            swap_eth_rpc: None,
            swap_eth_deployment: None,
            tor: None,
        }
    }

    #[test]
    fn ports_follow_the_networks() {
        assert_eq!(
            (
                Network::Devnet.rpc_port(),
                Network::Devnet.p2p_port(),
                Network::Devnet.wallet_port()
            ),
            (47_432, 47_433, 47_434)
        );
        assert_eq!(
            (
                Network::Regtest.rpc_port(),
                Network::Regtest.p2p_port(),
                Network::Regtest.wallet_port()
            ),
            (47_532, 47_533, 47_534)
        );
        assert_eq!(Network::Main.wallet_port(), 47_334);
        // The app's own ports stay clear of the defaults, which devnet/up.sh's node 1 and alice use.
        assert_eq!(
            Ports::of(Network::Devnet),
            Ports {
                rpc: 47_472,
                p2p: 47_473,
                wallet: 47_474
            }
        );
        assert_eq!(Ports::of(Network::Regtest).rpc, 47_572);
        for n in [Network::Devnet, Network::Regtest] {
            let p = Ports::of(n);
            for d in [
                n.rpc_port(),
                n.p2p_port(),
                n.wallet_port(),
                n.rpc_port() + 3,
            ] {
                assert!(![p.rpc, p.p2p, p.wallet].contains(&d), "{n:?} {d}");
            }
        }
    }

    #[test]
    fn peers_are_plain_ip_addresses() {
        let mut s = settings(Network::Devnet, 0);
        s.peers = vec![
            "127.0.0.1:47433".into(),
            "10.0.0.2".into(),
            "[::1]:47433".into(),
            "::1".into(),
        ];
        assert!(s.validate().is_ok());
        for bad in [
            "",
            "seed.example:47433",
            "127.0.0.1:",
            "127.0.0.1:0",
            "--connect=1.2.3.4",
            "1.2.3.4 5.6.7.8",
            "127.0.0.1:99999",
        ] {
            s.peers = vec![bad.into()];
            assert!(s.validate().is_err(), "{bad:?}");
        }
        s.peers = vec!["127.0.0.1".into(); MAX_PEERS + 1];
        assert!(s.validate().is_err());
    }

    #[test]
    fn the_data_folder_follows_the_system() {
        let home = Path::new("/home/u");
        assert_eq!(
            datadir_for(Platform::Linux, home, None),
            Path::new("/home/u/.lataris-desktop")
        );
        assert_eq!(
            datadir_for(Platform::MacOs, home, None),
            Path::new("/home/u/Library/Application Support/Lataris Desktop")
        );
        let local = Path::new("/c/Users/u/AppData/Local");
        assert_eq!(
            datadir_for(Platform::Windows, home, Some(local)),
            Path::new("/c/Users/u/AppData/Local/Lataris Desktop")
        );
        // %LOCALAPPDATA% missing or not a full path: the folder it normally is.
        let fallback = Path::new("/home/u/AppData/Local/Lataris Desktop");
        assert_eq!(datadir_for(Platform::Windows, home, None), fallback);
        assert_eq!(
            datadir_for(Platform::Windows, home, Some(Path::new("relative"))),
            fallback
        );
        // The first run proposes this system's folder, and it passes the settings' own checks.
        let d = Settings::defaults(home);
        assert_eq!(d.datadir, default_datadir(home));
        assert!(d.validate().is_ok());
        assert_eq!(
            Platform::current() == Platform::Linux,
            cfg!(not(any(windows, target_os = "macos")))
        );
    }

    #[test]
    fn defaults_are_main_full_in_the_home_directory() {
        let s = Settings::defaults(Path::new("/home/u"));
        assert_eq!(s.network, Network::Main);
        assert_eq!(s.datadir, Path::new("/home/u/.lataris-desktop"));
        assert_eq!(s.prune_mib, 0);
        assert!(s.validate().is_ok());
        // Each network keeps its own node data and wallets under the data folder.
        assert_eq!(
            s.node_cookie(),
            Path::new("/home/u/.lataris-desktop/main/.cookie")
        );
        assert_eq!(
            s.wallet_cookie(),
            Path::new("/home/u/.lataris-desktop/main/wallet/.cookie")
        );
        let testnet = Settings {
            network: Network::Devnet,
            ..s
        };
        assert_eq!(
            testnet.wallet_cookie(),
            Path::new("/home/u/.lataris-desktop/devnet/wallet/.cookie")
        );
    }

    #[test]
    fn main_runs_and_a_new_install_starts_there() {
        settings(Network::Main, 0).validate().unwrap();
        assert_eq!(
            Settings::defaults(Path::new("/home/u")).network,
            Network::Main
        );
        // A saved choice wins: an existing testnet install keeps the testnet.
        let saved: Settings =
            serde_json::from_str(r#"{"network":"devnet","datadir":"/home/u/.lataris-desktop"}"#)
                .unwrap();
        assert_eq!(saved.network, Network::Devnet);
    }

    #[test]
    fn prune_targets_are_checked_per_network() {
        assert!(settings(Network::Devnet, 3_072).validate().is_ok());
        let err = settings(Network::Devnet, 3_071).validate().unwrap_err();
        assert!(err.contains("3072 MiB"), "{err}");
        assert!(settings(Network::Regtest, 1).validate().is_ok());
        assert!(settings(Network::Regtest, 0).validate().is_ok());
    }

    #[test]
    fn directories_must_be_absolute_and_plain() {
        for bad in ["relative/dir", "/", "/home/u/../etc", ""] {
            let mut s = settings(Network::Regtest, 0);
            s.datadir = PathBuf::from(bad);
            assert!(s.validate().is_err(), "{bad:?}");
        }
        let mut s = settings(Network::Regtest, 0);
        s.bin_dir = Some(PathBuf::from("target/debug"));
        assert!(s.validate().is_err());
    }

    #[test]
    fn a_full_path_is_judged_by_the_systems_own_rule() {
        use PathProblem::{ParentDir, Relative, Root};
        let win = |t: &str| path_problem(Platform::Windows, t);
        let unix = |t: &str| path_problem(Platform::Linux, t);
        for good in [
            r"C:\Users\you\AppData\Local\Lataris Desktop",
            "C:/Users/you/Lataris",
            r"d:\Lataris",
            r"C:\Lataris\",
            r"\\server\share\Lataris",
            "//server/share/Lataris",
            r"C:\Users\you\.lataris-desktop",
            r"C:\Users\you\Lataris.v2\data",
            r"C:\Lataris\.\x",
            r"C:\Program Files (x86)\Lataris",
            r"C:\console\comfort\lpt10\nullable\auxiliary",
        ] {
            assert_eq!(win(good), None, "{good}");
        }
        for (bad, why) in [
            ("", Relative),
            ("Lataris", Relative),
            (r".\Lataris", Relative),
            (r"C:Lataris", Relative),
            ("C:", Relative),
            (r"\Lataris", Relative),
            ("/home/you/x", Relative),
            (r"\\server", Relative),
            (r"\\server\", Relative),
            (r"C:\a\..\b", ParentDir),
            ("C:/a/../b", ParentDir),
            (r"C:\a/..\b", ParentDir),
            (r"C:\..", ParentDir),
            (r"C:\", Root),
            ("c:/", Root),
            (r"C:\.", Root),
            (r"\\server\share", Root),
            (r"\\server\share\", Root),
        ] {
            assert_eq!(win(bad), Some(why), "{bad}");
        }
        for good in ["/data/ltr", "/home/you/.lataris", "/a/b c/d", r"/a\b"] {
            assert_eq!(unix(good), None, "{good}");
        }
        for (bad, why) in [
            ("", Relative),
            ("data", Relative),
            ("./x", Relative),
            ("~/x", Relative),
            (r"C:\Lataris", Relative),
            ("/a/../b", ParentDir),
            ("/..", ParentDir),
            ("/", Root),
            ("//", Root),
            ("/.", Root),
        ] {
            assert_eq!(unix(bad), Some(why), "{bad}");
        }
        // The Windows name rules are not a Unix system's: its names may end in a dot or hold a colon.
        for fine in [
            "/data/Lataris.",
            "/data/a b ",
            "/data/con",
            "/data/nul.txt",
            "/data/a:b",
            "/Volumes/x:y/z",
            r"/a/b?c*d",
        ] {
            assert_eq!(unix(fine), None, "{fine}");
            assert_eq!(path_problem(Platform::MacOs, fine), None, "{fine}");
        }
        // A backslash is an ordinary character in a Unix file name, so it hides no `..` there.
        assert_eq!(unix(r"/a\..\b"), None);
        assert_eq!(win(r"C:\a\..\b"), Some(ParentDir));
    }

    #[test]
    fn windows_device_paths_and_names_it_does_not_allow_are_refused() {
        use PathProblem::{BadName, Device};
        for (bad, why) in [
            (r"\\?\C:\Lataris", Device),
            (r"\\?\UNC\server\share\Lataris", Device),
            (r"\\.\C:\Lataris", Device),
            (r"\\.\PhysicalDrive0", Device),
            ("//?/C:/Lataris", Device),
            (r"\\?\C:\", Device),
            (r"C:\Lataris.", BadName),
            (r"C:\Lataris ", BadName),
            (r"C:\a.\b", BadName),
            (r"C:\a \b", BadName),
            (r"C:\...\b", BadName),
            (r"C:\CON", BadName),
            (r"C:\x\con.txt", BadName),
            (r"C:\x\Nul", BadName),
            (r"C:\x\aux.tar.gz\y", BadName),
            (r"C:\x\PRN", BadName),
            (r"C:\x\COM1", BadName),
            (r"C:\x\com9.log", BadName),
            (r"C:\x\LPT1", BadName),
            (r"C:\x\lpt9.", BadName),
            ("C:\\x\\COM\u{b9}", BadName),
            (r"C:\x\CONOUT$", BadName),
            (r"C:\a:b", BadName),
            (r"C:\a\b:c\d", BadName),
            (r"C:\a\b:stream", BadName),
            (r"C:\a\b?", BadName),
            (r"C:\a\b*c", BadName),
            (r"C:\a\<b>", BadName),
            (r"C:\a\b|c", BadName),
            ("C:\\a\\b\"c", BadName),
            (r"\\server\share\a:b", BadName),
            ("C:\\a\\b\u{1}", BadName),
        ] {
            assert_eq!(path_problem(Platform::Windows, bad), Some(why), "{bad}");
        }
    }

    #[test]
    fn the_name_that_windows_refuses_is_the_one_the_message_names() {
        let w = |t| bad_name(Platform::Windows, t);
        assert_eq!(w(r"C:\Users\you\Lataris."), Some("Lataris."));
        assert_eq!(w(r"C:\a\NUL.txt\b"), Some("NUL.txt"));
        assert_eq!(w(r"C:\a\b:c"), Some("b:c"));
        assert_eq!(w(r"C:\Users\you\Lataris"), None);
        // The drive's colon and a share's name are the root, not a name.
        assert_eq!(w(r"C:\Lataris"), None);
        assert_eq!(w(r"\\server\share\Lataris"), None);
        assert_eq!(bad_name(Platform::Linux, "/a/con."), None);
    }

    #[test]
    fn home_is_expanded_in_each_systems_way() {
        let unix = Path::new("/home/u");
        let win = Path::new(r"C:\Users\u");
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            assert_eq!(
                expand_home_for(platform, " ~/x/y ", unix),
                Path::new("/home/u/x/y")
            );
            assert_eq!(expand_home_for(platform, "~", unix), unix);
            assert_eq!(
                expand_home_for(platform, "~other/x", unix),
                Path::new("~other/x")
            );
        }
        // `~\x` is a home path on Windows only; elsewhere it is a strange relative name that validation refuses.
        assert_eq!(
            expand_home_for(Platform::Windows, r"~\Lataris", win),
            win.join("Lataris")
        );
        assert_eq!(
            expand_home_for(Platform::Linux, r"~\Lataris", unix),
            Path::new(r"~\Lataris")
        );
        assert_eq!(
            path_problem(Platform::Linux, r"~\Lataris"),
            Some(PathProblem::Relative)
        );
        assert_eq!(
            expand_home_for(Platform::Windows, r"D:\Lataris", win),
            Path::new(r"D:\Lataris")
        );
    }

    #[test]
    fn home_is_expanded() {
        let home = Path::new("/home/u");
        assert_eq!(expand_home(" ~/x/y ", home), Path::new("/home/u/x/y"));
        assert_eq!(expand_home("~", home), home);
        assert_eq!(expand_home("/data/ltr", home), Path::new("/data/ltr"));
        assert_eq!(expand_home("~other/x", home), Path::new("~other/x"));
    }

    #[test]
    fn settings_round_trip_privately_and_unknown_keys_are_refused() {
        let dir = TempDir::new("config");
        let path = dir.path().join("sub/settings.json");
        assert_eq!(load(&path).unwrap(), None, "first run");
        let mut s = settings(Network::Regtest, 5);
        s.bin_dir = Some(PathBuf::from("/opt/lataris/bin"));
        save(&path, &s).unwrap();
        assert_eq!(load(&path).unwrap(), Some(s));
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::write(
            &path,
            br#"{"network":"devnet","datadir":"/d","rpcuser":"x"}"#,
        )
        .unwrap();
        assert!(load(&path).is_err());
        fs::write(&path, br#"{"network":"devnet","datadir":"/d"}"#).unwrap();
        assert_eq!(load(&path).unwrap().unwrap().prune_mib, 0);
    }

    #[test]
    fn testnet_is_read_as_devnet_and_written_as_devnet() {
        // The name people see for the public test network is accepted where its identifier is.
        let dir = TempDir::new("testnet-name");
        let path = dir.path().join("settings.json");
        fs::write(&path, br#"{"network":"testnet","datadir":"/d"}"#).unwrap();
        let s = load(&path).unwrap().unwrap();
        assert_eq!(s.network, Network::Devnet);
        // The identifier stays devnet: in the file, the data folder and --network.
        save(&path, &s).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(r#""network": "devnet""#)
        );
        assert_eq!(s.net_dir(), Path::new("/d/devnet"));
        assert_eq!(Network::Devnet.name(), "devnet");
        assert_eq!(Network::Devnet.display_name(), "testnet");
        let main = Settings {
            network: Network::Main,
            ..s
        };
        main.validate().unwrap();
        assert_eq!(main.net_dir(), Path::new("/d/main"));
    }

    #[test]
    fn programs_are_found_in_order_and_missing_ones_named() {
        let dir = TempDir::new("bins");
        let (a, b, web) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("web"),
        );
        for d in [&a, &b, &web] {
            fs::create_dir_all(d).unwrap();
        }
        let exe = |p: &Path| {
            fs::write(p, b"#!/bin/sh\n").unwrap();
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
        };
        // Not executable: skipped.
        fs::write(a.join(NODE_BIN), b"").unwrap();
        exe(&b.join(NODE_BIN));
        exe(&a.join(WALLET_BIN));
        let mut s = settings(Network::Regtest, 0);
        s.bin_dir = Some(a.clone());
        let search = SearchPath {
            env_bin_dir: Some(b.clone()),
            env_web_dir: Some(web.clone()),
            ..SearchPath::default()
        };
        let err = locate(&search, &s).unwrap_err();
        assert!(err.contains("web wallet"), "{err}");
        fs::write(web.join("index.html"), b"<!doctype html>").unwrap();
        let p = locate(&search, &s).unwrap();
        assert_eq!(p.node, Some(b.join(NODE_BIN)));
        assert_eq!(p.wallet, a.join(WALLET_BIN));
        assert_eq!(p.web_dir, web);
        let err = find_program("no-such-program", std::slice::from_ref(&a)).unwrap_err();
        assert!(err.contains("no-such-program not found") && err.contains(&*a.to_string_lossy()));
    }

    fn executable(p: &Path) {
        fs::write(p, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A fake installed app, as the .deb and the `AppImage` lay it out: the app's executable in
    /// `<root>/usr/bin`, `<root>/usr/lib/Lataris/bin/{latarisd,ltr-walletd}` and
    /// `<root>/usr/lib/Lataris/wallet-web/index.html`. Returns the executable's directory and the
    /// resource directory.
    fn fake_bundle(root: &Path) -> (PathBuf, PathBuf) {
        let exe_dir = root.join("usr/bin");
        let res = root.join("usr/lib/Lataris");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(res.join(WEB_RESOURCE)).unwrap();
        fs::create_dir_all(res.join(BIN_RESOURCE)).unwrap();
        executable(&exe_dir.join("lataris-desktop"));
        for name in [NODE_BIN, WALLET_BIN] {
            executable(&res.join(BIN_RESOURCE).join(name));
        }
        fs::write(
            res.join(WEB_RESOURCE).join("index.html"),
            b"<!doctype html>",
        )
        .unwrap();
        (exe_dir, res)
    }

    #[test]
    fn a_packaged_app_finds_its_bundle_and_nothing_else() {
        let dir = TempDir::new("packaged");
        let (exe_dir, res) = fake_bundle(&dir.path().join("bundle"));
        let res = res.canonicalize().unwrap();
        let bin = res.join(BIN_RESOURCE);
        // Decoys next to the app's executable (where Tauri would put `externalBin` sidecars, on
        // the PATH of a .deb install): never used.
        for name in [NODE_BIN, WALLET_BIN] {
            executable(&exe_dir.join(name));
        }
        // Everything is also present outside the bundle: in a directory the environment names,
        // in a repository and in a directory the settings name.
        let (_, outside_res) = fake_bundle(&dir.path().join("outside"));
        let outside_bin = outside_res.join(BIN_RESOURCE);
        let outside_web = outside_res.join(WEB_RESOURCE);
        assert_eq!(bundle_resource_dir(&exe_dir, "Lataris"), res);
        let search = SearchPath {
            env_bin_dir: Some(outside_bin.clone()),
            env_web_dir: Some(outside_web.clone()),
            repo: Some(dir.path().join("outside")),
            ..SearchPath::packaged(exe_dir.clone(), bundle_resource_dir(&exe_dir, "Lataris"))
        };
        let s = settings(Network::Regtest, 0);
        assert_eq!(search.bin_dirs(&s), vec![bin.clone()]);
        assert!(!search.bin_dirs(&s).contains(&exe_dir));
        assert_eq!(search.web_dirs(&s), vec![res.join(WEB_RESOURCE)]);
        let p = locate(&search, &s).unwrap();
        assert_eq!(p.node, Some(bin.join(NODE_BIN)));
        assert_eq!(p.wallet, bin.join(WALLET_BIN));
        assert_eq!(p.web_dir, res.join(WEB_RESOURCE));

        // A settings file naming another directory is refused, not followed.
        let mut dev = s.clone();
        dev.bin_dir = Some(outside_bin.clone());
        let err = locate(&search, &dev).unwrap_err();
        assert!(
            err.contains("bin_dir") && err.contains("development"),
            "{err}"
        );
        assert_eq!(refuse_dev_settings(&search, &dev), Err(err.clone()));
        assert!(err.contains("Open Settings and save"), "{err}");
        assert!(!err.contains("reinstall"), "{err}");
        // The settings do not reach the search either (the --prune probe uses bin_dirs).
        assert_eq!(search.bin_dirs(&dev), vec![bin.clone()]);
        let mut dev = s.clone();
        dev.web_dir = Some(outside_web.clone());
        let err = locate(&search, &dev).unwrap_err();
        assert!(err.contains("web_dir"), "{err}");

        // A program missing from the bundle is not found elsewhere, not even next to the app.
        fs::remove_file(bin.join(WALLET_BIN)).unwrap();
        assert!(exe_dir.join(WALLET_BIN).is_file());
        let err = locate(&search, &s).unwrap_err();
        assert!(err.contains("ltr-walletd not found"), "{err}");
        assert!(err.contains("reinstall"), "{err}");
        assert!(!err.contains(&*outside_bin.to_string_lossy()), "{err}");
        assert!(!err.contains(&*exe_dir.to_string_lossy()), "{err}");
        assert!(!err.contains("LTR_DESKTOP"), "{err}");
        fake_bundle(&dir.path().join("bundle"));
        fs::remove_file(res.join(WEB_RESOURCE).join("index.html")).unwrap();
        let err = locate(&search, &s).unwrap_err();
        assert!(err.contains("web wallet was not found"), "{err}");
        assert!(!err.contains(&*outside_web.to_string_lossy()), "{err}");

        // A development search with the same directories does fall back.
        let dev_search = SearchPath {
            packaged: false,
            ..search.clone()
        };
        let p = locate(&dev_search, &s).unwrap();
        assert_eq!(p.web_dir, outside_web);
    }

    #[test]
    fn a_packaged_app_without_a_lib_directory_uses_its_own_directory() {
        // A release build run from target/release: Tauri's build step copies the sidecars and
        // the resources next to the executable.
        let dir = TempDir::new("release-dir");
        let exe_dir = dir.path().join("target/release");
        fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(bundle_resource_dir(&exe_dir, "Lataris"), exe_dir);
        let search = SearchPath::packaged(exe_dir.clone(), exe_dir.clone());
        let s = settings(Network::Regtest, 0);
        assert_eq!(search.web_dirs(&s), vec![exe_dir.join(WEB_RESOURCE)]);
        assert_eq!(search.bin_dirs(&s), vec![exe_dir.join(BIN_RESOURCE)]);
        // No executable directory at all: nothing is searched.
        let nowhere = SearchPath {
            packaged: true,
            ..SearchPath::default()
        };
        assert!(nowhere.bin_dirs(&s).is_empty() && nowhere.web_dirs(&s).is_empty());
        let err = locate(&nowhere, &s).unwrap_err();
        assert!(err.contains("looked in: nowhere"), "{err}");
    }

    #[test]
    fn an_installed_app_names_the_program_that_is_gone() {
        let dir = TempDir::new("gone");
        let search = SearchPath::packaged(dir.path().to_path_buf(), dir.path().to_path_buf());
        let s = settings(Network::Main, 0);
        let bins = search.bin_dirs(&s);
        let bin = |name: &str| bins[0].join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::create_dir_all(&bins[0]).unwrap();
        assert_eq!(missing_program(&search, &s), Some(bin(NODE_BIN)));
        let put = |name: &str| {
            fs::write(bin(name), b"").unwrap();
            fs::set_permissions(bin(name), fs::Permissions::from_mode(0o755)).unwrap();
        };
        put(NODE_BIN);
        assert_eq!(missing_program(&search, &s), Some(bin(WALLET_BIN)));
        put(WALLET_BIN);
        assert_eq!(missing_program(&search, &s), None);
        // A development build has no folder of its own: it says what to build instead.
        fs::remove_file(bin(NODE_BIN)).unwrap();
        let development = SearchPath {
            packaged: false,
            ..search
        };
        assert_eq!(missing_program(&development, &s), None);
    }

    #[test]
    fn saving_from_the_screen_drops_development_dirs_only_in_a_packaged_app() {
        let mut saved = settings(Network::Devnet, 0);
        saved.bin_dir = Some(PathBuf::from("/opt/lataris/bin"));
        saved.web_dir = Some(PathBuf::from("/opt/lataris/web"));
        assert_eq!(
            dev_dirs_to_keep(Some(saved.clone()), false),
            (
                Some(PathBuf::from("/opt/lataris/bin")),
                Some(PathBuf::from("/opt/lataris/web"))
            )
        );
        assert_eq!(dev_dirs_to_keep(Some(saved.clone()), true), (None, None));
        assert_eq!(dev_dirs_to_keep(None, false), (None, None));
        // What a packaged app saves, it accepts on the next start.
        let packaged = SearchPath::packaged(PathBuf::from("/usr/bin"), PathBuf::from("/usr/lib/L"));
        let (bin_dir, web_dir) = dev_dirs_to_keep(Some(saved.clone()), true);
        let resaved = Settings {
            bin_dir,
            web_dir,
            ..saved.clone()
        };
        assert!(refuse_dev_settings(&packaged, &resaved).is_ok());
        assert!(refuse_dev_settings(&packaged, &saved).is_err());
        assert!(refuse_dev_settings(&SearchPath::default(), &saved).is_ok());
    }

    #[test]
    fn a_new_datadir_is_private() {
        let dir = TempDir::new("datadir");
        let d = dir.path().join("ltr");
        create_datadir(&d).unwrap();
        assert_eq!(
            fs::metadata(&d).unwrap().permissions().mode() & 0o777,
            0o700
        );
        create_datadir(&d).unwrap();
    }

    #[test]
    fn the_app_takes_over_only_a_folder_that_is_its_own_or_empty() {
        let dir = TempDir::new("ours");
        // A folder that is not there is made; an empty one is taken, and marked.
        assert!(datadir_is_ours(&dir.path().join("none")).unwrap());
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(datadir_is_ours(&empty).unwrap());
        claim_datadir(&empty).unwrap();
        assert!(empty.join(DATADIR_MARKER).is_file());
        // The marker, then anything else beside it: still the app's.
        fs::write(empty.join("notes.txt"), "mine").unwrap();
        assert!(datadir_is_ours(&empty).unwrap());
        // A folder the person had (Documents, the profile) is not, and is left as it was.
        let documents = dir.path().join("Documents");
        fs::create_dir_all(documents.join("Taxes")).unwrap();
        fs::write(documents.join("cv.docx"), "x").unwrap();
        assert!(!datadir_is_ours(&documents).unwrap());
        create_datadir(&documents).unwrap();
        assert!(
            !documents.join(DATADIR_MARKER).exists(),
            "no marker in what is not ours"
        );
        assert!(!datadir_is_ours(&documents).unwrap());
        // What the app itself keeps there before the marker existed counts: the settings file, a network's folder.
        for own in ["lataris.toml", "main", "devnet", "regtest"] {
            let d = dir.path().join(format!("old-{own}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("cv.docx"), "x").unwrap();
            if own == "lataris.toml" {
                fs::write(d.join(own), "").unwrap();
            } else {
                fs::create_dir_all(d.join(own)).unwrap();
            }
            assert!(datadir_is_ours(&d).unwrap(), "{own}");
        }
        // A file named like a network's folder is not one.
        let d = dir.path().join("file-main");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("main"), "").unwrap();
        assert!(!datadir_is_ours(&d).unwrap());
        // A new folder made by the app has the marker from the start.
        let fresh = dir.path().join("fresh").join("Lataris");
        claim_datadir(&fresh).unwrap();
        assert!(fresh.join(DATADIR_MARKER).is_file());
        assert!(foreign_folder_text(&documents).contains("Documents"));
    }

    #[test]
    fn the_folder_with_only_the_apps_own_logs_is_ours() {
        let dir = TempDir::new("ours-logs");
        let logs_in = |name: &str, files: &[&str]| {
            let d = dir.path().join(name);
            fs::create_dir_all(d.join("logs")).unwrap();
            for f in files {
                fs::write(d.join("logs").join(f), "line\n").unwrap();
            }
            d
        };
        // What a fresh install has after its first launch: the log, and its rotated files.
        let fresh = logs_in(
            "fresh",
            &[
                "lataris-desktop.log",
                "lataris-desktop.1.log",
                "lataris-desktop.2.log",
            ],
        );
        assert!(datadir_is_ours(&fresh).unwrap());
        // An empty logs folder is enough when it is all there is, and not beside someone's files.
        let only_empty = logs_in("only-empty", &[]);
        assert!(datadir_is_ours(&only_empty).unwrap());
        let beside = logs_in("beside", &[]);
        fs::write(beside.join("cv.docx"), "x").unwrap();
        assert!(!datadir_is_ours(&beside).unwrap());
        // A logs folder with anything else in it is somebody else's.
        let foreign = logs_in("foreign", &["lataris-desktop.log", "server.log"]);
        assert!(!datadir_is_ours(&foreign).unwrap());
        let other = logs_in("other", &["app.log"]);
        assert!(!datadir_is_ours(&other).unwrap());
        // A file called logs is not a folder of logs.
        let file = dir.path().join("file-logs");
        fs::create_dir_all(&file).unwrap();
        fs::write(file.join("logs"), "x").unwrap();
        assert!(!datadir_is_ours(&file).unwrap());
        // Once the node has run, its network folder says so too, whatever else is there.
        fs::create_dir_all(foreign.join("main")).unwrap();
        assert!(datadir_is_ours(&foreign).unwrap());
    }

    #[test]
    fn swap_bitcoin_servers_are_checked() {
        let mut s = settings(Network::Regtest, 0);
        s.validate().unwrap();
        s.swap_esplora = Some(vec!["https://a.example/api".into()]);
        assert!(
            s.validate().unwrap_err().contains("2 to 8"),
            "one is no quorum"
        );
        s.swap_esplora
            .as_mut()
            .unwrap()
            .push("https://b.example/api".into());
        s.validate().unwrap();
        s.swap_esplora
            .as_mut()
            .unwrap()
            .push("http://esplora.example/api".into());
        assert!(s.validate().unwrap_err().contains("https://"));
        s.swap_esplora = Some(vec![
            "http://127.0.0.1:3002".into(),
            "http://localhost:3003/api".into(),
        ]);
        s.validate().unwrap();
        s.swap_esplora = Some(vec![
            "http://127.0.0.1.evil.example".into(),
            "https://b.example".into(),
        ]);
        assert!(s.validate().is_err());
        s.swap_esplora = Some(vec!["https://a.example".into(), "https://a.example".into()]);
        assert!(s.validate().unwrap_err().contains("twice"));
        // Not written when unchosen, and a file without it reads as the network's defaults.
        let v = serde_json::to_value(settings(Network::Regtest, 0)).unwrap();
        assert!(v.get("swap_esplora").is_none());
        let back: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(back.swap_esplora, None);
    }

    #[test]
    fn swap_servers_default_per_network_and_a_saved_choice_wins() {
        let testnet = [
            "https://mempool.space/signet/api",
            "https://blockstream.info/signet/api",
        ];
        // The testnet starts with the two signet servers, main with the main-network ones of the same
        // operators and a third (review F, L3); regtest with none.
        assert_eq!(settings(Network::Devnet, 0).swap_servers(), testnet);
        assert!(settings(Network::Regtest, 0).swap_servers().is_empty());
        assert_eq!(
            settings(Network::Main, 0).swap_servers(),
            [
                "https://mempool.space/api",
                "https://blockstream.info/api",
                "https://mempool.emzy.de/api"
            ]
        );
        check_swap_esplora(&default_swap_esplora(Network::Main)).unwrap();
        assert_eq!(
            settings(Network::Main, 0).swap_eth_servers(),
            [
                "https://ethereum-rpc.publicnode.com",
                "https://mainnet.gateway.tenderly.co",
                "https://eth.drpc.org"
            ]
        );
        // No SwapLock deployment is given on main either: the Ethereum pairs wait for the release's
        // pin (ltr_swap::eth::release, none on main yet) or the user's own file.
        assert_eq!(settings(Network::Main, 0).swap_eth_deployment_file(), None);
        // The defaults pass the quorum rule (two of independent operators) and are two hosts.
        check_swap_esplora(&default_swap_esplora(Network::Devnet)).unwrap();
        assert_eq!(default_swap_esplora(Network::Devnet).len(), 2);
        settings(Network::Devnet, 0).validate().unwrap();
        // A saved choice wins on every network, also an empty one (swaps off).
        let mut s = settings(Network::Devnet, 0);
        s.swap_esplora = Some(vec!["https://a.example".into(), "https://b.example".into()]);
        assert_eq!(s.swap_servers(), ["https://a.example", "https://b.example"]);
        s.swap_esplora = Some(Vec::new());
        assert!(s.swap_servers().is_empty());
        s.validate().unwrap();
        let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back.swap_esplora, Some(Vec::new()));
        let mut r = settings(Network::Regtest, 0);
        r.swap_esplora = Some(vec![
            "http://127.0.0.1:3002".into(),
            "http://localhost:3003".into(),
        ]);
        assert_eq!(r.swap_servers().len(), 2);
        // The quorum rule holds for the effective list: one server is refused whatever the network.
        s.swap_esplora = Some(vec!["https://a.example".into()]);
        assert!(s.validate().unwrap_err().contains("2 to 8"));
    }

    fn private_settings(dir: &Path) -> Settings {
        Settings {
            datadir: dir.to_path_buf(),
            ..settings(Network::Regtest, 0)
        }
    }

    fn chmod(p: &Path, mode: u32) {
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_data_directory_others_can_change_is_refused() {
        let dir = TempDir::new("private");
        let d = dir.path().join("ltr");
        create_datadir(&d).unwrap();
        let s = private_settings(&d);
        check_private(&s).unwrap();

        // An existing directory that anyone may write to (as another user could have prepared it).
        chmod(&d, 0o777);
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("can be written by other users"), "{err}");
        chmod(&d, 0o755);
        check_private(&s).unwrap();

        // Owned by someone else (checked as another user).
        let (uid, gid) = me();
        let err = check_private_as(&s, (uid + 1, gid)).unwrap_err();
        assert!(err.contains("belongs to another user"), "{err}");

        // A lataris.toml, or the wallet directory, that others may change.
        let toml = d.join("lataris.toml");
        fs::write(&toml, "rpcbind = \"0.0.0.0\"\n").unwrap();
        chmod(&toml, 0o666);
        assert!(check_private(&s).unwrap_err().contains("lataris.toml"));
        chmod(&toml, 0o600);
        fs::create_dir_all(s.wallet_dir()).unwrap();
        chmod(&s.wallet_dir(), 0o777);
        assert!(check_private(&s).unwrap_err().contains("wallet"));
        chmod(&s.wallet_dir(), 0o700);
        check_private(&s).unwrap();

        // A directory above it that others may write to, without the sticky bit.
        let open = dir.path().join("open");
        let inner = open.join("ltr");
        create_datadir(&inner).unwrap();
        chmod(&open, 0o777);
        let err = check_private(&private_settings(&inner)).unwrap_err();
        assert!(err.contains("above the data directory"), "{err}");
        // With the sticky bit (as /tmp has), no one else can replace it.
        chmod(&open, 0o1777);
        check_private(&private_settings(&inner)).unwrap();
        chmod(&open, 0o755);

        // A link to it is followed; the link's target is what is checked.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&d, &link).unwrap();
        check_private(&private_settings(&link)).unwrap();
        chmod(&d, 0o777);
        assert!(check_private(&private_settings(&link)).is_err());
    }

    #[test]
    fn a_remote_cookie_file_others_can_read_or_replace_is_refused() {
        let dir = TempDir::new("cookie");
        let d = dir.path().join("ltr");
        create_datadir(&d).unwrap();
        let keys = dir.path().join("keys");
        fs::create_dir_all(&keys).unwrap();
        chmod(&keys, 0o700);
        let cookie = keys.join("node.cookie");
        fs::write(&cookie, "__cookie__:abc").unwrap();
        chmod(&cookie, 0o600);
        let s = Settings {
            datadir: d.clone(),
            mode: Mode::Remote,
            remote: Some(RemoteNode {
                host: "203.0.113.5".to_owned(),
                rpc_port: 47_432,
                cookie_file: Some(cookie.clone()),
                rpc_user: None,
                rpc_password: None,
            }),
            ..settings(Network::Regtest, 0)
        };
        s.validate().unwrap();
        check_private(&s).unwrap();

        // Readable by everyone (0644, as a copy made under the default umask is).
        chmod(&cookie, 0o644);
        let err = check_private(&s).unwrap_err();
        assert!(
            err.contains("cookie file") && err.contains("read by other users"),
            "{err}"
        );
        // Writable by everyone.
        chmod(&cookie, 0o602);
        assert!(
            check_private(&s)
                .unwrap_err()
                .contains("written by other users")
        );
        // Readable by a group that is not this user's.
        chmod(&cookie, 0o640);
        let (uid, gid) = me();
        assert!(check_private_as(&s, (uid, gid)).is_ok());
        let err = check_cookie_file_as(&cookie, (uid, gid + 1)).unwrap_err();
        assert!(err.contains("read by other users"), "{err}");
        chmod(&cookie, 0o600);
        // Owned by someone else.
        let err = check_cookie_file_as(&cookie, (uid + 1, gid)).unwrap_err();
        assert!(err.contains("belongs to another user"), "{err}");
        // In a directory others may write to, without the sticky bit: it could be replaced.
        chmod(&keys, 0o777);
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("a directory above it"), "{err}");
        chmod(&keys, 0o1777);
        check_private(&s).unwrap();
        chmod(&keys, 0o700);
        // Missing, or a directory.
        let gone = Settings {
            remote: Some(RemoteNode {
                cookie_file: Some(keys.join("missing")),
                ..s.remote.clone().unwrap()
            }),
            ..s.clone()
        };
        assert!(check_private(&gone).unwrap_err().contains("cannot check"));
        let not_file = Settings {
            remote: Some(RemoteNode {
                cookie_file: Some(keys.clone()),
                ..s.remote.clone().unwrap()
            }),
            ..s.clone()
        };
        assert!(
            check_private(&not_file)
                .unwrap_err()
                .contains("is not a file")
        );
        // A local node's settings never look at it.
        check_private(&Settings {
            mode: Mode::Local,
            ..gone
        })
        .unwrap();
    }

    fn remote(host: &str) -> RemoteNode {
        RemoteNode {
            host: host.to_owned(),
            rpc_port: 47_432,
            cookie_file: None,
            rpc_user: Some("alice".to_owned()),
            rpc_password: Some("pw".to_owned()),
        }
    }

    fn remote_settings(r: RemoteNode) -> Settings {
        Settings {
            mode: Mode::Remote,
            remote: Some(r),
            ..settings(Network::Devnet, 0)
        }
    }

    #[test]
    fn with_tor_on_the_nodes_own_file_leads_nowhere_past_it() {
        let dir = TempDir::new("past-tor");
        let mut s = settings(Network::Devnet, 0);
        s.datadir = dir.path().to_path_buf();
        let toml = dir.path().join("lataris.toml");
        let tor = Some(TorSettings {
            socks: default_tor_socks(),
            only: false,
            control: None,
        });
        // What the file says, and which of its settings are named.
        for (file, named) in [
            ("maxconnections = 40\n", None),
            ("listen = false\nmaxconnections = 40\n", None),
            ("listen = true\n", Some("listen")),
            (
                "listen = true\np2pbind = \"0.0.0.0\"\n",
                Some("listen, p2pbind"),
            ),
            ("onion = \"127.0.0.1:19999\"\n", Some("onion")),
            ("i2p_only = true\n", Some("i2p-only")),
            ("i2pproxy = \"127.0.0.1:4447\"\n", Some("i2pproxy")),
            ("externalip = [\"x.b32.i2p\"]\n", Some("externalip")),
            // A listener for this computer alone is none of theirs; one beyond it is.
            (
                "rpcbind = \"127.0.0.1\"\nmetricsport = 47339\nonionbind = \"[::1]:47334\"\n",
                None,
            ),
            (
                "rpcbind = \"0.0.0.0\"\nallow-nonloopback-rpc = true\n",
                Some("rpcbind"),
            ),
            (
                "rpcbind = \"192.168.1.5\"\nmetricsport = 47339\n",
                Some("rpcbind"),
            ),
            ("[testnet]\nrpcbind = \"::\"\n", Some("rpcbind")),
            ("onionbind = \"0.0.0.0:47334\"\n", Some("onionbind")),
            ("onionbind = \"192.168.1.5:47334\"\n", Some("onionbind")),
            // The node takes both ways of writing a name, each from its own place.
            (
                "i2p_only = true\n[testnet]\ni2p-only = false\n",
                Some("i2p-only"),
            ),
            // This network's table counts, under either of its names, and wins over the top level.
            ("[testnet]\nlisten = true\n", Some("listen")),
            ("[devnet]\nlisten = true\n", Some("listen")),
            ("[main]\nlisten = true\n", None),
            ("listen = true\n[testnet]\nlisten = false\n", None),
            ("rpcpassword = \"s3cret\nlisten = true\n", Some("line 1")),
        ] {
            fs::write(&toml, file).unwrap();
            s.tor = None;
            assert_eq!(refuse_ways_past_tor(&s), Ok(()), "{file}");
            s.tor.clone_from(&tor);
            match (refuse_ways_past_tor(&s), named) {
                (Ok(()), None) => {}
                (Err(e), Some(named)) => {
                    assert!(e.contains(named) && e.contains("lataris.toml"), "{e}");
                    assert!(!e.contains("s3cret") && !e.contains("19999"), "{e}");
                }
                (got, _) => panic!("{file}: {got:?}"),
            }
        }
        // Another node, or no node, does not read it; nor is there anything to read without it.
        s.mode = Mode::Remote;
        assert_eq!(refuse_ways_past_tor(&s), Ok(()));
        s.mode = Mode::Local;
        fs::remove_file(&toml).unwrap();
        assert_eq!(refuse_ways_past_tor(&s), Ok(()));
    }

    #[test]
    fn what_a_damaged_file_still_says_of_tor_is_kept() {
        let dir = TempDir::new("damaged-tor");
        let path = dir.path().join("settings.json");
        let chosen = TorSettings {
            socks: default_tor_socks(),
            only: false,
            control: None,
        };
        let kept = |file: &str| {
            fs::write(&path, file).unwrap();
            assert!(load(&path).is_err(), "{file}");
            let mut tor = chosen.clone();
            keep_readable_tor(&path, &mut tor);
            tor
        };
        // One field that is not known, one that cannot be read, and no JSON at all.
        let both = kept(
            r#"{"network":"main","typo":1,"tor":{"socks":"127.0.0.1:9150","only":true,"control":"127.0.0.1:9051"}}"#,
        );
        assert!(both.only);
        assert_eq!(both.control, Some("127.0.0.1:9051".parse().unwrap()));
        assert_eq!(both.socks, chosen.socks, "the address is the screen's");
        let one = kept(r#"{"datadir":7,"tor":{"only":true,"control":"localhost"}}"#);
        assert!(one.only && one.control.is_none());
        assert_eq!(kept(r#"{"tor":{"only":true},"#), chosen);
    }

    #[test]
    fn with_tor_on_no_setting_leads_around_it() {
        const ONION: &str = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
        let mut s = settings(Network::Main, 0);
        // An onion peer needs Tor; clearnet peers are reached through it.
        s.peers = vec![ONION.to_owned(), format!("{ONION}:47333")];
        assert!(s.validate().is_err(), "an onion peer without Tor");
        s.tor = Some(TorSettings {
            socks: default_tor_socks(),
            only: false,
            control: None,
        });
        assert_eq!(s.validate(), Ok(()));
        s.peers.push("203.0.113.9:47333".to_owned());
        assert_eq!(s.validate(), Ok(()));
        // Tor only: the node itself refuses a clearnet peer, so the settings do.
        s.tor.as_mut().unwrap().only = true;
        assert!(s.validate().unwrap_err().contains("not an onion address"));
        s.peers.pop();
        assert_eq!(s.validate(), Ok(()));
        for bad in [
            "abc.onion",
            "x.onion:1",
            &format!("{ONION}:0"),
            &format!("--{ONION}"),
        ] {
            assert!(!is_onion_peer(bad), "{bad}");
        }

        // A remote node: this computer or a private network, by address.
        s.peers.clear();
        s.tor.as_mut().unwrap().only = false;
        s.mode = Mode::Remote;
        let mut node = RemoteNode {
            host: String::new(),
            rpc_port: 47_332,
            cookie_file: None,
            rpc_user: Some("u".into()),
            rpc_password: Some("p".into()),
        };
        for (host, near) in [
            ("localhost", true),
            ("127.0.0.1", true),
            ("::1", true),
            ("192.168.1.20", true),
            ("10.1.2.3", true),
            ("fd12:3456::1", true),
            ("203.0.113.9", false),
            ("2001:db8::1", false),
            ("node.example.org", false),
            ("mynode", false),
        ] {
            node.host = host.to_owned();
            s.remote = Some(node.clone());
            assert_eq!(s.validate().is_ok(), near, "{host} with Tor");
            let mut without = s.clone();
            without.tor = None;
            assert_eq!(without.validate(), Ok(()), "{host} without Tor");
        }

        // No Tor is at port 0 or at no address.
        for bad in ["127.0.0.1:0", "0.0.0.0:9050", "[::]:9050"] {
            let t = TorSettings {
                socks: bad.parse().unwrap(),
                only: false,
                control: None,
            };
            assert!(t.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_remote_node_needs_an_address_and_one_kind_of_credentials() {
        assert!(remote_settings(remote("192.168.1.20")).validate().is_ok());
        assert!(
            remote_settings(remote("node.example.org"))
                .validate()
                .is_ok()
        );
        assert!(remote_settings(remote("::1")).validate().is_ok());
        for bad in [
            "",
            "http://node",
            "node.example.org/path",
            "user@node",
            "node:47432",
            "-node",
            "no de",
            "a..b",
        ] {
            assert!(remote_settings(remote(bad)).validate().is_err(), "{bad:?}");
        }
        let mut s = settings(Network::Devnet, 0);
        s.mode = Mode::Remote;
        assert!(s.validate().unwrap_err().contains("address"));

        let cookie = RemoteNode {
            cookie_file: Some(PathBuf::from("/home/u/node.cookie")),
            rpc_user: None,
            rpc_password: None,
            ..remote("10.0.0.2")
        };
        assert!(remote_settings(cookie.clone()).validate().is_ok());
        for bad in [
            // Both kinds, or neither.
            RemoteNode {
                rpc_user: Some("alice".into()),
                rpc_password: Some("pw".into()),
                ..cookie.clone()
            },
            RemoteNode {
                cookie_file: None,
                ..cookie.clone()
            },
            RemoteNode {
                cookie_file: Some(PathBuf::from("node.cookie")),
                ..cookie.clone()
            },
            RemoteNode {
                rpc_password: None,
                ..remote("10.0.0.2")
            },
            RemoteNode {
                rpc_user: Some("al:ice".into()),
                ..remote("10.0.0.2")
            },
            RemoteNode {
                rpc_password: Some("pw\n--node-url=x".into()),
                ..remote("10.0.0.2")
            },
            RemoteNode {
                rpc_port: 0,
                ..remote("10.0.0.2")
            },
        ] {
            assert!(remote_settings(bad.clone()).validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_remote_url_is_plain_http_with_ipv6_in_brackets() {
        assert_eq!(remote("10.0.0.2").url(), "http://10.0.0.2:47432/");
        assert_eq!(remote("::1").url(), "http://[::1]:47432/");
        assert!(remote("::1").is_loopback() && remote("localhost").is_loopback());
        assert!(!remote("10.0.0.2").is_loopback());
    }

    #[test]
    fn the_remote_password_is_kept_on_disk_privately_and_never_shown() {
        let dir = TempDir::new("remote-settings");
        let path = dir.path().join("settings.json");
        let s = remote_settings(remote("10.0.0.2"));
        save(&path, &s).unwrap();
        assert_eq!(load(&path).unwrap(), Some(s.clone()));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let shown = s.without_secrets();
        assert_eq!(shown.remote.as_ref().unwrap().rpc_password, None);
        assert!(!serde_json::to_string(&shown).unwrap().contains("pw"));
        assert!(!format!("{s:?}").contains("\"pw\""), "Debug hides it");
        // A settings file from before the modes is a local node.
        fs::write(&path, br#"{"network":"devnet","datadir":"/d"}"#).unwrap();
        let old = load(&path).unwrap().unwrap();
        assert_eq!(
            (old.mode, old.watch_only, old.remote),
            (Mode::Local, false, None)
        );
    }

    #[test]
    fn an_empty_password_keeps_the_saved_one_only_for_the_same_node_and_user() {
        let saved = remote("10.0.0.2");
        let typed = RemoteNode {
            rpc_password: Some(String::new()),
            ..saved.clone()
        };
        assert_eq!(merge_remote(typed.clone(), Some(&saved)), saved);
        for other in [
            RemoteNode {
                host: "10.0.0.3".into(),
                ..typed.clone()
            },
            RemoteNode {
                rpc_port: 1,
                ..typed.clone()
            },
            RemoteNode {
                rpc_user: Some("bob".into()),
                ..typed.clone()
            },
        ] {
            assert_eq!(merge_remote(other, Some(&saved)).rpc_password, None);
        }
        let new = RemoteNode {
            rpc_password: Some("new".into()),
            ..saved.clone()
        };
        assert_eq!(merge_remote(new.clone(), Some(&saved)), new);
        assert_eq!(merge_remote(typed, None).rpc_password, None);
    }

    #[test]
    fn a_watch_only_wallet_has_its_own_directory_and_no_offline_signer() {
        let mut s = settings(Network::Devnet, 0);
        assert_eq!(
            s.wallet_dir(),
            Path::new("/home/u/.lataris-desktop/devnet/wallet")
        );
        s.watch_only = true;
        assert_eq!(
            s.wallet_dir(),
            Path::new("/home/u/.lataris-desktop/devnet/watch-only")
        );
        assert_eq!(
            s.wallet_cookie(),
            Path::new("/home/u/.lataris-desktop/devnet/watch-only/.cookie")
        );
        assert!(s.validate().is_ok());
        s.mode = Mode::Cold;
        assert!(s.validate().unwrap_err().contains("watch-only"));
        s.watch_only = false;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn each_mode_looks_for_the_programs_it_runs() {
        let dir = TempDir::new("modes");
        let (exe_dir, res) = fake_bundle(&dir.path().join("bundle"));
        let search = SearchPath::packaged(exe_dir, res.canonicalize().unwrap());
        let bin = res.canonicalize().unwrap().join(BIN_RESOURCE);
        let local = settings(Network::Regtest, 0);
        assert!(locate(&search, &local).unwrap().node.is_some());
        let mut s = remote_settings(remote("10.0.0.2"));
        // A remote-node app runs no node: one missing from the bundle does not matter.
        fs::remove_file(bin.join(NODE_BIN)).unwrap();
        let p = locate(&search, &s).unwrap();
        assert_eq!(p.node, None);
        assert_eq!(p.wallet, bin.join(WALLET_BIN));
        assert!(locate(&search, &local).is_err());
        // The offline signer runs ltr-wallet-cli alone, from the bundle like the others.
        s.mode = Mode::Cold;
        let err = locate_cli(&search, &s).unwrap_err();
        assert!(
            err.contains("ltr-wallet-cli not found") && err.contains("reinstall"),
            "{err}"
        );
        executable(&bin.join(CLI_BIN));
        assert_eq!(locate_cli(&search, &s).unwrap(), bin.join(CLI_BIN));
        let mut dev = s.clone();
        dev.bin_dir = Some(PathBuf::from("/opt/dev"));
        assert!(locate_cli(&search, &dev).unwrap_err().contains("bin_dir"));
    }

    #[test]
    fn the_reminder_state_is_private_and_a_bad_file_is_empty() {
        let dir = TempDir::new("ui-state");
        let path = dir.path().join(UI_STATE_FILE);
        assert_eq!(load_ui_state(&path), UiState::default());
        let st = UiState {
            backup_reminder_dismissed_at: Some(1_800_000_000),
            update_checked_at: Some(1_800_000_100),
            update_attempted_at: Some(1_800_000_200),
            update_available: Some("0.2.0".to_owned()),
            update_corrected_date: Some(1_797_465_600),
        };
        save_ui_state(&path, &st).unwrap();
        assert_eq!(load_ui_state(&path), st);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&path, b"{not json").unwrap();
        assert_eq!(load_ui_state(&path), UiState::default());
    }

    #[test]
    fn a_watch_only_or_signed_directory_others_can_change_is_refused() {
        let dir = TempDir::new("private-modes");
        let d = dir.path().join("ltr");
        create_datadir(&d).unwrap();
        let s = private_settings(&d);
        for sub in [WATCH_ONLY_DIR, "signed"] {
            let p = s.net_dir().join(sub);
            fs::create_dir_all(&p).unwrap();
            chmod(&p, 0o777);
            let err = check_private(&s).unwrap_err();
            assert!(err.contains(sub), "{err}");
            chmod(&p, 0o700);
        }
        check_private(&s).unwrap();
    }
}

#[cfg(test)]
#[cfg(windows)]
mod windows_tests {
    use super::*;
    use crate::testutil::TempDir;
    use ltr_windows::private::{Access, access, is_owner_only};

    fn run(program: &str, args: &[&str]) {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{program} {args:?}: {out:?}");
    }

    /// A second local account of the computer, deleted on drop. `net user /add` needs an
    /// administrator, as the CI runner is: elsewhere the test is skipped (`None`), on CI (`CI`
    /// set) it fails.
    struct OtherAccount(String);

    impl OtherAccount {
        fn new(tag: &str) -> Option<Self> {
            let name = format!("ltd{tag}{}", std::process::id() % 100_000);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos();
            // At most 14 characters: `net` asks about a longer one, and nobody answers.
            let password = format!("Lt-{nanos:08x}x9");
            let out = std::process::Command::new("net")
                .args(["user", &name, &password, "/add"])
                .output()
                .unwrap();
            if !out.status.success() {
                assert!(
                    std::env::var_os("CI").is_none(),
                    "net user /add failed: {out:?}"
                );
                return None;
            }
            Some(Self(name))
        }

        /// Make `path` this account's, as what it made itself is: its owner, with full access.
        fn plant(&self, path: &Path) {
            let p = path.to_str().unwrap();
            run("icacls", &[p, "/grant", &format!("{}:(F)", self.0)]);
            run("icacls", &[p, "/setowner", &self.0]);
        }
    }

    impl Drop for OtherAccount {
        fn drop(&mut self) {
            let _ = std::process::Command::new("net")
                .args(["user", &self.0, "/delete"])
                .output();
        }
    }

    fn settings(dir: &TempDir) -> Settings {
        let mut s = Settings::defaults(dir.path());
        s.network = Network::Regtest;
        s.datadir = dir.path().join("ltr");
        s
    }

    #[test]
    fn a_data_directory_open_to_other_accounts_is_made_private() {
        let dir = TempDir::new("win-private");
        let mut s = settings(&dir);
        // Made as an operator would make them: they inherit the ACL of the directory above (and,
        // run as administrator, belong to the Administrators, which is accepted).
        fs::create_dir_all(s.wallet_dir()).unwrap();
        assert!(!is_owner_only(&s.datadir).unwrap());
        let changed = check_private(&s).unwrap();
        assert_eq!(changed.len(), 2, "{changed:?}");
        assert!(changed[0].contains("now private"), "{changed:?}");
        assert!(is_owner_only(&s.datadir).unwrap());
        assert!(is_owner_only(&s.wallet_dir()).unwrap());
        // Already private: nothing changes, nothing to log.
        assert_eq!(check_private(&s).unwrap(), Vec::<String>::new());
        // One that cannot be checked stops the start, with the reason.
        s.datadir = dir.path().join("missing");
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("cannot check"), "{err}");
    }

    #[test]
    fn the_apps_own_folder_is_accepted_and_this_user_owns_it() {
        let dir = TempDir::new("win-own");
        let s = settings(&dir);
        claim_datadir(&s.datadir).unwrap();
        assert!(s.datadir.join(DATADIR_MARKER).is_file());
        assert!(is_owner_only(&s.datadir).unwrap());
        assert_eq!(access(&s.datadir, true).unwrap(), Access::Private);
        fs::create_dir_all(s.wallet_dir()).unwrap();
        fs::create_dir_all(s.signed_dir()).unwrap();
        fs::write(s.datadir.join("lataris.toml"), "").unwrap();
        // Only the wallet's directory changes: it gets the owner-only ACL itself.
        let changed = check_private(&s).unwrap();
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(check_private(&s).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_folder_another_account_prepared_is_refused() {
        let Some(other) = OtherAccount::new("dir") else {
            return;
        };
        let dir = TempDir::new("win-planted");
        let s = settings(&dir);
        // Another account made the folder and the node's settings in it.
        fs::create_dir_all(&s.datadir).unwrap();
        let toml = s.datadir.join("lataris.toml");
        fs::write(&toml, "rpcbind=0.0.0.0\n").unwrap();
        other.plant(&toml);
        other.plant(&s.datadir);
        assert!(datadir_is_ours(&s.datadir).unwrap(), "by what it holds");
        claim_datadir(&s.datadir).unwrap();
        assert!(
            !s.datadir.join(DATADIR_MARKER).exists(),
            "no marker in another account's folder"
        );
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("belongs to another account"), "{err}");
        assert!(err.contains(&other.0), "{err}");
        assert!(err.contains(&s.datadir.display().to_string()), "{err}");
        // What to do with a wallet in it.
        assert!(
            err.contains(r"regtest\wallet") && err.contains("copy only"),
            "{err}"
        );
    }

    #[test]
    fn a_data_folder_that_is_another_accounts_junction_is_refused() {
        let Some(other) = OtherAccount::new("jn") else {
            return;
        };
        let dir = TempDir::new("win-junction");
        let s = settings(&dir);
        let target = dir.path().join("target");
        claim_datadir(&target).unwrap();
        run(
            "cmd",
            &[
                "/c",
                "mklink",
                "/J",
                s.datadir.to_str().unwrap(),
                target.to_str().unwrap(),
            ],
        );
        // This user's own junction to its own folder is fine.
        check_private(&s).unwrap();
        run(
            "icacls",
            &[s.datadir.to_str().unwrap(), "/setowner", &other.0, "/L"],
        );
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("is a link"), "{err}");
    }

    #[test]
    fn a_folder_of_an_account_no_longer_here_is_taken_and_made_private() {
        let dir = TempDir::new("win-unknown-owner");
        let s = settings(&dir);
        claim_datadir(&s.datadir).unwrap();
        // As a drive from an earlier Windows installation: the owner is a SID nobody here has. (icacls takes no SID
        // without an account, so the account is there first and then deleted.)
        let orphan = |tag: &str| {
            let gone = OtherAccount::new(tag)?;
            gone.plant(&s.datadir);
            Some(())
        };
        if orphan("old").is_none() {
            return;
        }
        let changed = check_private(&s).unwrap();
        assert!(
            changed
                .iter()
                .any(|c| c.contains("does not know") && c.contains("now private")),
            "{changed:?}"
        );
        assert_eq!(access(&s.datadir, true).unwrap(), Access::Private);
        // With a live account that may change it, it is refused.
        orphan("old2").unwrap();
        run(
            "icacls",
            &[s.datadir.to_str().unwrap(), "/grant", "*S-1-5-11:(M)"],
        );
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("does not know"), "{err}");
    }

    #[test]
    fn what_another_account_owns_inside_the_folder_is_refused() {
        let Some(other) = OtherAccount::new("in") else {
            return;
        };
        let dir = TempDir::new("win-inside");
        let mut s = settings(&dir);
        claim_datadir(&s.datadir).unwrap();
        check_private(&s).unwrap();
        let toml = s.datadir.join("lataris.toml");
        fs::write(&toml, "").unwrap();
        other.plant(&toml);
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("lataris.toml"), "{err}");
        assert!(err.contains("belongs to another account"), "{err}");
        fs::remove_file(&toml).unwrap();
        check_private(&s).unwrap();
        for sub in [WALLET_DIR, WATCH_ONLY_DIR, "signed"] {
            let p = s.net_dir().join(sub);
            fs::create_dir_all(&p).unwrap();
            other.plant(&p);
            let err = check_private(&s).unwrap_err();
            assert!(err.contains(sub), "{err}");
            fs::remove_dir(&p).unwrap();
        }
        // The node's network folder too.
        s.network = Network::Devnet;
        fs::create_dir_all(s.net_dir()).unwrap();
        other.plant(&s.net_dir());
        let err = check_private(&s).unwrap_err();
        assert!(err.contains(Network::Devnet.name()), "{err}");
    }

    #[test]
    fn settings_another_account_may_change_are_made_private() {
        let dir = TempDir::new("win-open-toml");
        let s = settings(&dir);
        claim_datadir(&s.datadir).unwrap();
        let toml = s.datadir.join("lataris.toml");
        fs::write(&toml, "").unwrap();
        // Authenticated Users may change it, as what inherits from `C:\` may.
        run(
            "icacls",
            &[
                toml.to_str().unwrap(),
                "/inheritance:d",
                "/grant",
                "*S-1-5-11:(M)",
            ],
        );
        assert!(matches!(
            access(&toml, false).unwrap(),
            Access::OthersMayWrite(_)
        ));
        let changed = check_private(&s).unwrap();
        assert!(
            changed
                .iter()
                .any(|c| c.contains("lataris.toml") && c.contains("now private")),
            "{changed:?}"
        );
        assert_eq!(access(&toml, false).unwrap(), Access::Private);
    }
}
