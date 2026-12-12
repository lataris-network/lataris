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
use std::path::{Component, Path, PathBuf};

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

/// The CPU miner of "Mine testnet coins" (with the node and the wallet service in the bundle on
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

/// A Lataris network. Main is listed so the first-run screen can show it, but it is refused: the
/// main network has not launched. Settings name a network by its identifier; `testnet`, the name
/// people see for devnet, is read as devnet too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// The main network (not launched).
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

    /// Whether the app may run this network.
    pub const fn launched(self) -> bool {
        !matches!(self, Self::Main)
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
    /// Peers the node keeps a connection to (`--addnode`, `ip` or `ip:port`). Devnet has no
    /// public seeds, so without one a devnet node has no peers.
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
    /// Swaps (docs/SWAPS.md; testnet and regtest): the Esplora servers the wallet service reads
    /// Bitcoin from (`--swap-esplora`), none or at least two of independent operators. Absent: the
    /// network's defaults ([`default_swap_esplora`]: two signet servers on the testnet, none on
    /// regtest and main), so a later version's defaults reach whoever never chose. Present: the
    /// user's own choice, which always wins; an empty list turns swaps off. Set on the Settings
    /// screen (or by editing the file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_esplora: Option<Vec<String>>,
    /// Swaps, the Ethereum pairs: the Ethereum JSON-RPC servers (`--swap-eth-rpc`), none or at
    /// least two of independent operators. Absent: the network's defaults
    /// ([`default_swap_eth_rpc`]: two Sepolia servers on the testnet); present, the user's
    /// choice; an empty list turns the Ethereum pairs off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_eth_rpc: Option<Vec<String>>,
    /// Swaps, the Ethereum pairs: a JSON file pinning the `SwapLock` deployment
    /// (`--swap-eth-deployment`, the values `contracts/evm/script/DeploySwapLock.s.sol` prints).
    /// Absent: the release's own pin for the network ([`swaplock_deployment`], none yet), and
    /// without one the Ethereum pairs show as unavailable. Set by editing the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_eth_deployment: Option<PathBuf>,
}

impl Settings {
    /// The settings a first run proposes.
    pub fn defaults(home: &Path) -> Self {
        Self {
            network: Network::Devnet,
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

    /// The `SwapLock` deployment file the wallet service is given: the user's, else the
    /// release's own pin for the network ([`swaplock_deployment`]) written to
    /// `<datadir>/<network>/swaplock.json` when the wallet service starts; none without either.
    #[must_use]
    pub fn swap_eth_deployment_file(&self) -> Option<PathBuf> {
        if let Some(d) = &self.swap_eth_deployment {
            return Some(d.clone());
        }
        let pin = swaplock_deployment(self.network)?;
        let path = self.net_dir().join("swaplock.json");
        fs::create_dir_all(self.net_dir()).ok()?;
        fs::write(&path, pin).ok()?;
        Some(path)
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
        if !self.network.launched() {
            return Err("the main network has not launched: choose testnet or regtest".to_owned());
        }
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
            check_peer(p)?;
        }
        check_swap_esplora(&self.swap_servers())?;
        check_servers("swap_eth_rpc", "Ethereum JSON-RPC", &self.swap_eth_servers())?;
        if self
            .swap_eth_deployment
            .as_ref()
            .is_some_and(|d| !d.is_absolute())
        {
            return Err("swap_eth_deployment must be an absolute path".into());
        }
        if let Some(d) = &self.bin_dir {
            check_dir("program directory (bin_dir)", d)?;
        }
        if let Some(d) = &self.web_dir {
            check_dir("web wallet directory (web_dir)", d)?;
        }
        match (self.mode, &self.remote) {
            (Mode::Remote, Some(r)) => r.validate()?,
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
/// client uses. The user can change them on the Settings screen.
pub const TESTNET_SWAP_ESPLORA: [&str; 2] = [
    "https://mempool.space/signet/api",
    "https://blockstream.info/signet/api",
];

/// The swap Esplora servers a network starts with: the signet pair on the testnet; none on regtest
/// (its Bitcoin is the developer's own) and none on main (no swaps there).
pub fn default_swap_esplora(network: Network) -> Vec<String> {
    match network {
        Network::Devnet => TESTNET_SWAP_ESPLORA
            .iter()
            .map(|u| (*u).to_owned())
            .collect(),
        Network::Main | Network::Regtest => Vec::new(),
    }
}

/// The Sepolia JSON-RPC servers the testnet's Ethereum pairs read by default: two public
/// endpoints of independent operators (Allnodes' `PublicNode` and Tenderly), checked on 2026-12-12
/// with real read-only requests (chain id 11155111, the finalized block, Circle's USDC code,
/// `eth_getLogs` over 50 blocks). The user can change them on the Settings screen.
pub const TESTNET_SWAP_ETH_RPC: [&str; 2] = [
    "https://ethereum-sepolia-rpc.publicnode.com",
    "https://sepolia.gateway.tenderly.co",
];

/// The Ethereum JSON-RPC servers a network starts with: the Sepolia pair on the testnet; none on
/// regtest (its anvil is the developer's own) and none on main (no swaps there).
pub fn default_swap_eth_rpc(network: Network) -> Vec<String> {
    match network {
        Network::Devnet => TESTNET_SWAP_ETH_RPC
            .iter()
            .map(|u| (*u).to_owned())
            .collect(),
        Network::Main | Network::Regtest => Vec::new(),
    }
}

/// The release's own `SwapLock` deployment for a network, as the JSON the deployment script's
/// values are written in (`chain_id`, `contract`, `code_hash`, `usdc`, `from_block`). None yet:
/// the owner deploys the contract with `contracts/evm/script/DeploySwapLock.s.sol`, and its
/// values go here (or, for one computer, in a file named by [`Settings::swap_eth_deployment`]).
pub const fn swaplock_deployment(network: Network) -> Option<&'static str> {
    match network {
        Network::Devnet | Network::Main | Network::Regtest => None,
    }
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

fn check_file(what: &str, p: &Path) -> Result<(), String> {
    if !p.is_absolute() {
        return Err(format!(
            "the {what} must be an absolute path: {}",
            p.display()
        ));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("the {what} may not contain '..': {}", p.display()));
    }
    Ok(())
}

fn check_dir(what: &str, p: &Path) -> Result<(), String> {
    if !p.is_absolute() {
        return Err(format!(
            "the {what} must be an absolute path: {}",
            p.display()
        ));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("the {what} may not contain '..': {}", p.display()));
    }
    if p.components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count()
        == 0
    {
        return Err(format!("the {what} cannot be the root directory"));
    }
    Ok(())
}

/// A path typed by the operator: `~` and `~/…` start at the home directory; surrounding spaces go.
pub fn expand_home(input: &str, home: &Path) -> PathBuf {
    let t = input.trim();
    if t == "~" {
        home.to_path_buf()
    } else if let Some(rest) = t.strip_prefix("~/") {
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

/// Create the data directory (mode 0700 when new; on Windows an owner-only ACL, which what is made
/// in it inherits). An existing one is used as it is: see [`check_private`].
pub fn create_datadir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    make_private(dir)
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

/// Windows: the data directory and the wallet's directory (where it exists) must have the
/// owner-only ACL of [`ltr_windows::private`], what mode 0700 is on unix and what a data directory
/// the app creates gets ([`create_datadir`]). One with another ACL (a directory the operator made
/// inherits the one above it, which lets SYSTEM, the administrators and sometimes other users in)
/// is given the owner-only ACL, and `Ok` says so for the log. One that cannot be given it stops
/// the start, with the reason. The unix checks of owners and modes along the path have no direct
/// counterpart in ACLs and are not made here.
#[cfg(windows)]
pub fn check_private(s: &Settings) -> Result<Vec<String>, String> {
    use ltr_windows::private::{is_owner_only, restrict};
    let mut changed = Vec::new();
    for dir in [s.datadir.clone(), s.wallet_dir()] {
        // The wallet's directory is made later, inside the data directory, by the wallet service.
        if dir != s.datadir && !dir.is_dir() {
            continue;
        }
        if is_owner_only(&dir).unwrap_or(false) {
            continue;
        }
        restrict(&dir).map_err(|e| {
            format!(
                "{} is not private to your Windows account, and the app cannot make it so ({e}). \
                 Other users of this computer might read or change the wallet's files there. \
                 Choose another data directory (the default, in your user folder, works), or give \
                 this one permissions for your account only",
                dir.display()
            )
        })?;
        changed.push(format!(
            "{} could be opened by other accounts: it is now private to yours (an owner-only ACL, \
             as a data directory the app creates gets)",
            dir.display()
        ));
    }
    Ok(changed)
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
    fn defaults_are_devnet_full_in_the_home_directory() {
        let s = Settings::defaults(Path::new("/home/u"));
        assert_eq!(s.network, Network::Devnet);
        assert_eq!(s.datadir, Path::new("/home/u/.lataris-desktop"));
        assert_eq!(s.prune_mib, 0);
        assert!(s.validate().is_ok());
        assert_eq!(
            s.node_cookie(),
            Path::new("/home/u/.lataris-desktop/devnet/.cookie")
        );
        assert_eq!(
            s.wallet_cookie(),
            Path::new("/home/u/.lataris-desktop/devnet/wallet/.cookie")
        );
    }

    #[test]
    fn main_is_refused_until_it_launches() {
        let err = settings(Network::Main, 0).validate().unwrap_err();
        assert!(
            err.contains("not launched") || err.contains("has not launched"),
            "{err}"
        );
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
        assert!(
            main.validate()
                .unwrap_err()
                .contains("choose testnet or regtest")
        );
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
        // The testnet starts with the two signet servers; regtest and main with none.
        assert_eq!(settings(Network::Devnet, 0).swap_servers(), testnet);
        assert!(settings(Network::Regtest, 0).swap_servers().is_empty());
        assert!(settings(Network::Main, 0).swap_servers().is_empty());
        assert!(default_swap_esplora(Network::Main).is_empty());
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
    use ltr_windows::private::is_owner_only;

    #[test]
    fn a_data_directory_open_to_other_accounts_is_made_private() {
        let dir = TempDir::new("win-private");
        let mut s = Settings::defaults(dir.path());
        s.network = Network::Regtest;
        s.datadir = dir.path().join("ltr");
        // Made as an operator would make them: they inherit the ACL of the directory above.
        fs::create_dir_all(s.wallet_dir()).unwrap();
        assert!(!is_owner_only(&s.datadir).unwrap());
        let changed = check_private(&s).unwrap();
        assert_eq!(changed.len(), 2, "{changed:?}");
        assert!(changed[0].contains("now private"), "{changed:?}");
        assert!(is_owner_only(&s.datadir).unwrap());
        assert!(is_owner_only(&s.wallet_dir()).unwrap());
        // Already private: nothing changes, nothing to log.
        assert_eq!(check_private(&s).unwrap(), Vec::<String>::new());
        // One that cannot be made private stops the start, with the reason.
        s.datadir = dir.path().join("missing");
        let err = check_private(&s).unwrap_err();
        assert!(err.contains("cannot make it so"), "{err}");
    }
}
