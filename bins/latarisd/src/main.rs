//! `latarisd`: the Lataris full node.
//!
//! Opens (and locks) `<datadir>/<network>/`, loads the chainstate and saved mempool, joins the
//! peer-to-peer network (SPEC §7), and serves the RPC API on loopback with cookie authentication. Stops cleanly on SIGINT, SIGTERM or the
//! `stop` RPC: the UTXO cache is flushed and the mempool saved. After a hard kill, the next start
//! recovers from the last flushed state ([CHAIN-1] replay on open).
#![forbid(unsafe_code)]

mod config_file;
mod http_server;

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::Network;
use ltr_rpc::Auth;
use tokio::sync::Notify;
use tracing_subscriber::EnvFilter;

/// How long open connections (e.g. event streams) may delay shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

fn parse_reach(s: &str) -> Result<ltr_p2p::onlynet::Reach, String> {
    ltr_p2p::onlynet::Reach::parse(s)
        .ok_or_else(|| format!("unknown network '{s}' (expected ipv4, ipv6, onion or i2p)"))
}

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

/// `--profile` ([OPS-3]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Profile {
    /// A machine with 4–8 GB of memory, such as a Raspberry Pi 5.
    Small,
}

/// `--profile small` ([OPS-3]): what it changes. Each applies only where the setting was not
/// given (command line, environment or configuration file).
mod small {
    /// `--maxconnections` (default 125).
    pub(crate) const MAXCONNECTIONS: usize = 40;
    /// `--maxmempool`, in millions of virtual bytes (default 100).
    pub(crate) const MAXMEMPOOL: u64 = 50;
    /// `--prune`, MiB (default 0, off); not with `--txindex` or `--blockfilterindex`.
    pub(crate) const PRUNE_MIB: u64 = 4_096;
    /// Signature-cache entries ([POL-10]; default 100,000, about 6 MB).
    pub(crate) const SIG_CACHE_ENTRIES: usize = 25_000;
    /// `--randomxcaches` (default 2, 512 MiB): one 256 MiB RandomX cache.
    pub(crate) const RANDOMX_CACHES: usize = 1;
}

/// The patch number of the release files that this program goes into (`patch` in their RELEASE.txt). The files of a
/// version are replaced in place, so the version alone does not tell which ones run. For a whole new set of files,
/// `scripts/release.sh --assemble --previous` refuses a release whose number is another one.
const PATCH: u32 = 9;

/// The version with [`PATCH`], for `--version` and the log. Peers and RPC clients are told the version alone.
fn version() -> &'static str {
    static VERSION: LazyLock<String> =
        LazyLock::new(|| format!("{} (patch {PATCH})", env!("CARGO_PKG_VERSION")));
    &VERSION
}

/// Tor's usual SOCKS5 port, for `--tor-only` without `--proxy` or `--onion` ([OPS-2]).
const TOR_SOCKS: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9050);
/// i2pd's usual SOCKS5 port, for `--i2p-only` without `--proxy` or `--i2pproxy` ([OPS-2]).
const I2P_SOCKS: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4447);

#[derive(Parser, Debug)]
#[allow(clippy::struct_excessive_bools)] // independent command-line switches
#[command(name = "latarisd", version = version(), about = "Lataris full node")]
struct Args {
    /// Network: main, testnet or regtest. `devnet` is the same network as testnet, and the name
    /// its files use: its data directory is <datadir>/devnet/.
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    #[cfg_attr(
        unix,
        doc = " Base data directory (default: ~/.lataris). The node uses <datadir>/<network>/."
    )]
    #[cfg_attr(
        windows,
        doc = r" Base data directory (default: %LOCALAPPDATA%\Lataris). The node uses <datadir>/<network>/."
    )]
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Configuration file (default: <datadir>/lataris.toml, if it exists). Keys are the long flag
    /// names; `[main]`, `[testnet]` and `[regtest]` tables apply to one network. The command line and
    /// the environment win over the file.
    #[arg(long, env = "LTR_CONF")]
    conf: Option<PathBuf>,
    /// Address the RPC server binds to.
    #[arg(long, env = "LTR_RPCBIND", default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    rpcbind: IpAddr,
    /// RPC port (default: the network's RPC port).
    #[arg(long, env = "LTR_RPCPORT")]
    rpcport: Option<u16>,
    /// Fixed RPC user (with --rpcpassword) instead of the cookie file.
    #[arg(long, env = "LTR_RPCUSER", requires = "rpcpassword")]
    rpcuser: Option<String>,
    /// Fixed RPC password.
    #[arg(
        long,
        env = "LTR_RPCPASSWORD",
        hide_env_values = true,
        requires = "rpcuser"
    )]
    rpcpassword: Option<String>,
    /// An RPC user limited to a role, for a service that needs only part of the API; repeatable.
    /// `<name>:<role>:<salt-hex>$<hmac-sha256-hex>`: the HMAC-SHA256 of the user's password keyed
    /// with a 16-byte salt, so no password is stored here. `lataris-cli rpcauth <name> <role>` makes
    /// one. Roles: `read` (methods that change nothing), `mining` (read, `getblocktemplate`,
    /// `submitblock`), `wallet` (read, `sendrawtransaction`), `admin` (every method). The cookie and
    /// `--rpcuser` keep every method. In the configuration file: `rpcauth = ["…", "…"]`.
    #[arg(long, value_name = "NAME:ROLE:SALT$HMAC")]
    rpcauth: Vec<String>,
    /// Allow binding the RPC server to a non-loopback address. The API controls the node; only
    /// expose it on a network you trust completely.
    #[arg(long)]
    allow_nonloopback_rpc: bool,
    /// Do not save the mempool on shutdown or load it on start.
    #[arg(long)]
    no_persist_mempool: bool,
    /// Largest mempool, in millions of virtual bytes (SPEC [POL-7]). When full, the lowest
    /// paying transactions are evicted.
    #[arg(long, value_name = "MVB", default_value_t = 100, value_parser = clap::value_parser!(u64).range(5..=100_000))]
    maxmempool: u64,
    /// Lowest fee rate (units/vB) the node accepts and relays (SPEC [POL-1]).
    #[arg(long, value_name = "RATE", default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..=1_000))]
    minrelayfee: u64,
    /// Hours a transaction may wait in the mempool before it is dropped (SPEC [POL-11]).
    #[arg(long, value_name = "HOURS", default_value_t = 336, value_parser = clap::value_parser!(u64).range(1..=8_760))]
    mempoolexpiry: u64,
    /// Keep an index of every confirmed transaction, so `getrawtransaction` finds any of them without
    /// a block hash. Built in the background on first use; stored in `indexes/txindex.redb`.
    /// Refused while a UTXO snapshot (`loadtxoutset`) is being validated (SPEC [CHAIN-6]).
    #[arg(long, env = "LTR_TXINDEX")]
    txindex: bool,
    /// Keep compact block filters for light clients and serve them to peers (SPEC [P2P-20]).
    /// Built in the background; stored in `indexes/blockfilter.redb`. Refused while a UTXO
    /// snapshot (`loadtxoutset`) is being validated (SPEC [CHAIN-6]).
    #[arg(long, env = "LTR_BLOCKFILTERINDEX")]
    blockfilterindex: bool,
    /// Delete old block and undo files once they take more than this many MiB (SPEC [CHAIN-5]); 0
    /// keeps every block. At least 3072 on main and testnet. The last 2,880 blocks are always kept.
    /// Cannot be used with --txindex or --blockfilterindex.
    #[arg(long, env = "LTR_PRUNE", value_name = "MIB", default_value_t = 0)]
    prune: u64,
    /// Rebuild chain.redb (block index, UTXO set, undo data) from the block files in blocks/,
    /// without the network, validating every block again, then start as usual; the indexes are
    /// built again from genesis. For a node stopped with "reindex needed" (SPEC [CHAIN-7]). Give
    /// it for one start only: command line only (no environment variable, not in the
    /// configuration file). Refused with --prune, and on a data directory that pruned or runs on
    /// a UTXO snapshot not yet validated, and when blocks/ is a symbolic link or on another
    /// filesystem than the data directory. Needs free disk for the new undo data and a copy of
    /// the newest block file; stopping it midway is safe (the old state stays until it
    /// finishes). A rebuilt chain with less work than the old database had validated is not put
    /// in place: the error says how to accept it.
    #[arg(long)]
    reindex: bool,
    /// Save the mempool this often (seconds), so a hard kill loses little. 0 disables.
    #[arg(long, default_value_t = 300)]
    mempool_save_interval: u64,
    /// RandomX caches kept for checking proof of work (SPEC [POW-2]; 256 MiB each): 2 keeps the
    /// current and the next (or previous) key's, so an epoch change or a reorganisation across one
    /// costs no rebuild; 1 halves the memory (`--profile small`).
    #[arg(long, env = "LTR_RANDOMXCACHES", value_name = "N", default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=4))]
    randomxcaches: u64,
    /// Address the P2P listener binds to. Loopback by default: this build is for local
    /// networks; bind a public address only on purpose.
    #[arg(long, env = "LTR_P2PBIND", default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    p2pbind: IpAddr,
    /// P2P port (default: the network's P2P port).
    #[arg(long, env = "LTR_P2PPORT")]
    p2pport: Option<u16>,
    /// Do not accept P2P connections.
    #[arg(long)]
    nolisten: bool,
    /// Connect only to this peer (ip:port, or ip on the default port); repeatable. Disables
    /// automatic outbound connections. `ip:port#<fingerprint>` pins the peer's identity ([P2P-16]):
    /// the connection is made only if the peer proves it (`getnetworkinfo` shows a node's fingerprint).
    #[arg(long, value_name = "ADDR")]
    connect: Vec<String>,
    /// Stay connected to this peer as well as making automatic connections; repeatable.
    /// `ip:port#<fingerprint>` pins its identity, as for `--connect`.
    #[arg(long, value_name = "ADDR")]
    addnode: Vec<String>,
    /// Look up this DNS seed (`host` or `host:port`) for peer addresses when the node knows few
    /// (SPEC [P2P-23]); repeatable, replaces the network's own list. Skipped with `--proxy`.
    #[arg(long, value_name = "HOST")]
    dnsseed: Vec<String>,
    /// Use neither DNS seeds nor fixed seeds: peers come only from `--addnode`, `--connect` and
    /// what earlier runs learned.
    #[arg(long)]
    noseeds: bool,
    /// Most P2P connections in all ([P2P-11]).
    #[arg(long, default_value_t = 125)]
    maxconnections: usize,
    /// Most automatic full-relay outbound P2P connections ([P2P-11]).
    #[arg(long, default_value_t = 8)]
    maxoutbound: usize,
    /// Most automatic block-relay-only outbound P2P connections ([P2P-18]).
    #[arg(long, default_value_t = 2)]
    maxblockrelay: usize,
    /// Make every outbound P2P connection through this SOCKS5 proxy, such as Tor's `127.0.0.1:9050`
    /// (SPEC [P2P-21]). Inbound connections are then off unless `--listen` is given.
    #[arg(long, env = "LTR_PROXY")]
    proxy: Option<SocketAddr>,
    /// Accept inbound P2P connections even with `--proxy` (they reveal this node's address).
    #[arg(long, conflicts_with = "nolisten")]
    listen: bool,
    /// Reach `.onion` peers through this SOCKS5 proxy (default: `--proxy`), such as Tor's
    /// `127.0.0.1:9050` (SPEC [P2P-22]).
    #[arg(long, env = "LTR_ONION")]
    onion: Option<SocketAddr>,
    /// Reach `.b32.i2p` peers through this SOCKS5 proxy, such as i2pd's `127.0.0.1:4447`.
    #[arg(long, env = "LTR_I2PPROXY")]
    i2pproxy: Option<SocketAddr>,
    /// Advertise this onion or I2P address (`name` or `name:port`) as this node's own; repeatable.
    /// The onion service itself is set up in Tor or I2P, pointing at this node's P2P port.
    #[arg(long, value_name = "NAME")]
    externalip: Vec<String>,
    /// Dial only peers on this network: ipv4, ipv6, onion or i2p; repeatable (SPEC [P2P-26]).
    /// Covers automatic connections, feelers, seeds and `--addnode`/`--connect`; inbound
    /// connections are not affected. With only onion or i2p no DNS name is looked up.
    #[arg(long, value_name = "NET", value_parser = parse_reach)]
    onlynet: Vec<ltr_p2p::onlynet::Reach>,
    /// A second P2P listener, on loopback, for this node's onion service: point the service's
    /// `HiddenServicePort` here. Every peer arriving on it is an onion peer (SPEC [P2P-27]).
    #[arg(long, env = "LTR_ONIONBIND", value_name = "IP:PORT")]
    onionbind: Option<SocketAddr>,
    /// Publish this node's onion service through Tor's control port at this address, such as
    /// 127.0.0.1:9051 (SPEC [P2P-31]): Tor makes the service and its key on first use, the key is
    /// kept in `<datadir>/<network>/onion_v3_private_key` (owner-only) so the address stays the same,
    /// and the address is advertised as this node's own. Connections arrive on `--onionbind`, or on
    /// a loopback port of the node's choosing. Without Tor the node runs on without the service
    /// and keeps trying; with `--tor-only` it does not start.
    #[arg(long, env = "LTR_TORCONTROL", value_name = "IP:PORT", conflicts_with_all = ["i2p_only", "nolisten"])]
    torcontrol: Option<SocketAddr>,
    /// The password of Tor's control port (`HashedControlPassword`), for `--torcontrol`. Other
    /// users of the machine can read a command line: prefer `--torpasswordfile`.
    #[arg(
        long,
        env = "LTR_TORPASSWORD",
        hide_env_values = true,
        requires = "torcontrol",
        conflicts_with = "torpasswordfile"
    )]
    torpassword: Option<String>,
    /// A file whose first line is the password of Tor's control port, for `--torcontrol`.
    #[arg(
        long,
        env = "LTR_TORPASSWORDFILE",
        value_name = "FILE",
        requires = "torcontrol"
    )]
    torpasswordfile: Option<PathBuf>,
    /// Tor's authentication cookie file, for `--torcontrol`, when the one Tor names cannot be
    /// read here (Tor in another container).
    #[arg(
        long,
        env = "LTR_TORCOOKIEFILE",
        value_name = "FILE",
        requires = "torcontrol"
    )]
    torcookiefile: Option<PathBuf>,
    /// Map IP prefixes to AS numbers from this file (SPEC [P2P-28]): peers are then grouped by
    /// autonomous system rather than by /16 or /32. Format in `docs/SPEC.md` [P2P-28].
    #[arg(long, env = "LTR_ASMAP", value_name = "FILE")]
    asmap: Option<PathBuf>,
    /// Encrypt P2P connections with the post-quantum v2 transport ([P2P-12]–[P2P-14]), falling
    /// back to v1 for peers without it. `--v2transport=false` speaks only v1.
    #[arg(long, env = "LTR_V2TRANSPORT", default_value_t = true, action = clap::ArgAction::Set, value_name = "BOOL")]
    v2transport: bool,
    /// Log filter, e.g. `info` or `ltr_chain=debug,info`.
    #[arg(long, env = "LTR_LOG", default_value = "info")]
    log: String,
    /// Serve Prometheus metrics at `http://<rpcbind>:<port>/metrics` (no authentication: read-only).
    /// Off unless given.
    #[arg(long, env = "LTR_METRICSPORT")]
    metricsport: Option<u16>,
    /// Log as JSON lines.
    #[arg(long)]
    log_json: bool,
    /// Reach peers through Tor only ([OPS-2]): `--onlynet=onion` with every connection through
    /// the Tor SOCKS5 proxy (`--proxy`, else `--onion`, else 127.0.0.1:9050), no clearnet
    /// listener, no DNS lookups and no clearnet `--addnode`/`--connect`. Inbound onion peers
    /// arrive on `--onionbind`, or on the P2P port with `--listen` (loopback `--p2pbind` only).
    #[arg(long, conflicts_with_all = ["i2p_only", "onlynet", "dnsseed", "i2pproxy"])]
    tor_only: bool,
    /// Reach peers through I2P only ([OPS-2]): `--onlynet=i2p` with every connection through the
    /// I2P SOCKS5 proxy (`--proxy`, else `--i2pproxy`, else 127.0.0.1:4447), no clearnet
    /// listener, no DNS lookups and no clearnet `--addnode`/`--connect`. Inbound I2P peers arrive
    /// on the P2P port with `--listen` (loopback `--p2pbind` only), where the I2P server tunnel
    /// points.
    #[arg(long, conflicts_with_all = ["onlynet", "dnsseed", "onion", "onionbind"])]
    i2p_only: bool,
    /// Preset for a kind of machine ([OPS-3]). `small` (4–8 GB of memory, such as a Raspberry Pi
    /// 5): --maxconnections 40, --maxmempool 50, --prune 4096 (unless an index is on),
    /// --randomxcaches 1 and a signature cache of 25,000 entries. Settings given explicitly win.
    #[arg(long, env = "LTR_PROFILE", value_enum)]
    profile: Option<Profile>,
    /// Shift this node's clock by this many seconds (negative: back), for clock-skew tests
    /// ([OPS-4]). Regtest only; refused on main and testnet.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 0,
        allow_negative_numbers = true
    )]
    mocktime_offset: i64,
}

/// Parse the (merged) command line and apply `--profile` ([OPS-3]).
fn parse_args(argv: Vec<OsString>) -> Result<Args, clap::Error> {
    let m = Args::command().try_get_matches_from(argv)?;
    let mut a = Args::from_arg_matches(&m)?;
    apply_profile(&mut a, &m);
    Ok(a)
}

/// `--profile small` ([OPS-3]): lower the settings the operator left at their defaults.
fn apply_profile(a: &mut Args, m: &ArgMatches) {
    if a.profile != Some(Profile::Small) {
        return;
    }
    let default = |id: &str| matches!(m.value_source(id), None | Some(ValueSource::DefaultValue));
    if default("maxconnections") {
        a.maxconnections = small::MAXCONNECTIONS;
    }
    if default("maxmempool") {
        a.maxmempool = small::MAXMEMPOOL;
    }
    if default("prune") && !a.txindex && !a.blockfilterindex {
        a.prune = small::PRUNE_MIB;
    }
    if default("randomxcaches") {
        a.randomxcaches = small::RANDOMX_CACHES as u64;
    }
}

/// `--tor-only` or `--i2p-only` ([OPS-2]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayOnly {
    Tor,
    I2p,
}

impl OverlayOnly {
    fn of(args: &Args) -> Option<Self> {
        if args.tor_only {
            Some(Self::Tor)
        } else if args.i2p_only {
            Some(Self::I2p)
        } else {
            None
        }
    }

    const fn flag(self) -> &'static str {
        match self {
            Self::Tor => "--tor-only",
            Self::I2p => "--i2p-only",
        }
    }
}

#[cfg(unix)]
fn default_datadir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".lataris"))
}

/// Windows has no `HOME`: the data goes in the user's local application data,
/// `%LOCALAPPDATA%\Lataris`, which a roaming profile does not copy to other computers.
#[cfg(windows)]
fn default_datadir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lataris"))
}

#[cfg(unix)]
const NO_DATADIR: &str = "no --datadir given and HOME is not set";
#[cfg(windows)]
const NO_DATADIR: &str = "no --datadir given and LOCALAPPDATA is not set";

fn init_logging(args: &Args) {
    let filter = EnvFilter::try_new(&args.log).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        // Colours only on a terminal: not in log files or `docker logs`.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()));
    if args.log_json {
        builder.json().init();
    } else {
        builder.init();
    }
}

#[cfg(unix)]
async fn signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = ctrl_c.await;
        }
    }
}

/// Windows: Ctrl-C; Ctrl-Break (what the desktop app sends, as SIGTERM elsewhere); the console
/// window closing; and the system shutting down (to a service). After a close or a shutdown the
/// system ends the process within seconds, so the node has that long to flush.
#[cfg(windows)]
async fn signal() {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
    let ctrl_c = tokio::signal::ctrl_c();
    match (ctrl_break(), ctrl_close(), ctrl_shutdown()) {
        (Ok(mut brk), Ok(mut close), Ok(mut shutdown)) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = brk.recv() => {}
                _ = close.recv() => {}
                _ = shutdown.recv() => {}
            }
        }
        _ => {
            let _ = ctrl_c.await;
        }
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// `ip:port`, a bare IP on the network's default P2P port, an onion or I2P name, or (unless
/// `proxy`: a proxy is set or `--onlynet` allows no clearnet network) a host name, looked up once
/// at start ([P2P-23], [P2P-26]). Of a name's answers the first on a network `only` allows is
/// taken, so the resolver's order (AAAA before A) does not decide whether the node starts.
fn peer_addr(
    s: &str,
    network: Network,
    proxy: bool,
    only: &[ltr_p2p::onlynet::Reach],
) -> Result<SocketAddr, BoxError> {
    // An onion or I2P name stands for its internal address (SPEC [P2P-22]).
    if let Some((_, internal)) = ltr_p2p::overlay::parse_peer(s, network.default_p2p_port()) {
        return Ok(internal);
    }
    if let Ok(a) = s.parse::<SocketAddr>().or_else(|_| {
        s.parse::<IpAddr>()
            .map(|ip| SocketAddr::new(ip, network.default_p2p_port()))
    }) {
        return Ok(a);
    }
    if proxy {
        return Err(format!(
            "'{s}': with --proxy, or an --onlynet without ipv4 and ipv6, give an IP or an onion or I2P name (a host name would be looked up outside the proxy, on the clearnet)"
        )
        .into());
    }
    first_allowed(
        &ltr_p2p::seeds::resolve(s, network.default_p2p_port()),
        only,
    )
    .ok_or_else(|| {
        format!("'{s}' is not an address, and looking it up as a host name found nothing").into()
    })
}

/// The first of `answers` on a network `only` allows, else the first (which
/// [`ltr_p2p::P2pConfig::check`] then refuses with the network named) ([P2P-26]).
fn first_allowed(answers: &[SocketAddr], only: &[ltr_p2p::onlynet::Reach]) -> Option<SocketAddr> {
    answers
        .iter()
        .find(|a| ltr_p2p::onlynet::allows(only, a))
        .or_else(|| answers.first())
        .copied()
}

/// `addr` or `addr#fingerprint` ([P2P-16]).
fn pinned_peer_addr(
    s: &str,
    network: Network,
    proxy: bool,
    only: &[ltr_p2p::onlynet::Reach],
) -> Result<(SocketAddr, Option<ltr_p2p::identity::Fingerprint>), BoxError> {
    match s.split_once('#') {
        Some((a, fp)) => Ok((
            peer_addr(a, network, proxy, only)?,
            Some(ltr_p2p::identity::parse_fingerprint(fp)?),
        )),
        None => Ok((peer_addr(s, network, proxy, only)?, None)),
    }
}

#[allow(clippy::too_many_lines)] // one settings record, filled field by field
fn p2p_config(args: &Args) -> Result<ltr_p2p::P2pConfig, BoxError> {
    use ltr_p2p::onlynet::Reach;
    let mut pins = std::collections::HashMap::new();
    // [OPS-2]: the presets stand for --onlynet and the proxy settings.
    let only = OverlayOnly::of(args);
    let onlynet = match only {
        Some(OverlayOnly::Tor) => vec![Reach::Onion],
        Some(OverlayOnly::I2p) => vec![Reach::I2p],
        None => args.onlynet.clone(),
    };
    let proxy = match only {
        Some(OverlayOnly::Tor) => Some(args.proxy.or(args.onion).unwrap_or(TOR_SOCKS)),
        Some(OverlayOnly::I2p) => Some(args.proxy.or(args.i2pproxy).unwrap_or(I2P_SOCKS)),
        None => args.proxy,
    };
    let onion_proxy = match only {
        Some(OverlayOnly::Tor) => args.onion.or(proxy),
        _ => args.onion,
    };
    let i2p_proxy = match only {
        Some(OverlayOnly::I2p) => args.i2pproxy.or(proxy),
        _ => args.i2pproxy,
    };
    // No name is looked up through a proxy ([P2P-21]), nor when --onlynet leaves out the networks
    // a DNS answer belongs to ([P2P-26]).
    let no_lookup = !ltr_p2p::onlynet::dns_allowed(proxy.is_some(), &onlynet);
    let mut parse = |list: &[String]| -> Result<Vec<SocketAddr>, BoxError> {
        list.iter()
            .map(|s| {
                let (addr, pin) = pinned_peer_addr(s, args.network, no_lookup, &onlynet)?;
                if let Some(fp) = pin {
                    pins.insert(addr, fp);
                }
                Ok(addr)
            })
            .collect()
    };
    let connect = parse(&args.connect)?;
    let addnode = parse(&args.addnode)?;
    let port = args.network.default_p2p_port();
    let overlays = args
        .connect
        .iter()
        .chain(&args.addnode)
        .filter_map(|s| ltr_p2p::overlay::parse_peer(s.split('#').next().unwrap_or(s), port))
        .map(|(o, _)| o)
        .collect();
    let external = args
        .externalip
        .iter()
        .map(|s| {
            ltr_p2p::overlay::parse_peer(s, args.p2pport.unwrap_or(port))
                .map(|(o, a)| (o, a.port()))
                .ok_or_else(|| format!("--externalip '{s}' is not an onion or I2P name"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let asmap = match &args.asmap {
        Some(path) => {
            let m = ltr_p2p::asmap::Asmap::load(path)
                .map_err(|e| format!("--asmap {}: {e}", path.display()))?;
            tracing::info!(entries = m.len(), checksum = %hex_string(&m.checksum()), "asmap loaded");
            Some(Arc::new(m))
        }
        None => None,
    };
    let config = ltr_p2p::P2pConfig {
        // [OPS-2]: a preset always has a proxy, so it listens only with --listen, and only on
        // loopback (checked below): where Tor's or I2P's tunnel points, not the clearnet.
        listen: (!args.nolisten && (proxy.is_none() || args.listen)).then(|| {
            SocketAddr::new(
                args.p2pbind,
                args.p2pport
                    .unwrap_or_else(|| args.network.default_p2p_port()),
            )
        }),
        connect,
        addnode,
        pins,
        max_connections: args.maxconnections,
        max_outbound: args.maxoutbound,
        max_block_relay: args.maxblockrelay,
        proxy,
        onion_proxy,
        i2p_proxy,
        overlays,
        external,
        v2_transport: args.v2transport,
        // [P2P-31]: the onion service's connections need the onion listener; without
        // --onionbind it takes a loopback port of the system's choosing.
        onion_listen: if args.nolisten {
            None
        } else {
            args.onionbind.or_else(|| {
                args.torcontrol
                    .map(|_| SocketAddr::from(([127, 0, 0, 1], 0)))
            })
        },
        asmap,
        // [OPS-2]: a preset looks up no DNS seed (it would leave the machine outside the proxy).
        dns_seeds: if args.noseeds || only.is_some() {
            Vec::new()
        } else if args.dnsseed.is_empty() {
            ltr_p2p::seeds::dns_seeds(args.network)
        } else {
            args.dnsseed.clone()
        },
        fixed_seeds: if args.noseeds {
            Vec::new()
        } else {
            ltr_p2p::seeds::fixed_seeds(args.network)
                .into_iter()
                .filter(|a| ltr_p2p::onlynet::allows(&onlynet, a))
                .collect()
        },
        onlynet,
        ..ltr_p2p::P2pConfig::default()
    };
    // [P2P-23]: onion seeds, where onion addresses can be reached (none are listed yet).
    let mut config = config;
    if !args.noseeds {
        config.add_onion_seeds(&ltr_p2p::seeds::onion_seeds(args.network));
    }
    if let Some(only) = only {
        // [OPS-2]: the P2P listener of a preset is only ever a loopback one.
        if !args.p2pbind.is_loopback() {
            return Err(format!(
                "--p2pbind {} is not a loopback address, which {} refuses: the node would be \
                 reachable on the clearnet (point the Tor or I2P tunnel at 127.0.0.1)",
                args.p2pbind,
                only.flag()
            )
            .into());
        }
        // [OPS-2]: an advertised name must lead somewhere: to a listener.
        if let Some(name) = args.externalip.first()
            && config.listen.is_none()
            && config.onion_listen.is_none()
        {
            let how = match only {
                OverlayOnly::Tor => "--onionbind 127.0.0.1:<port> or --listen",
                OverlayOnly::I2p => "--listen",
            };
            return Err(format!(
                "--externalip {name} with {} and no listener: peers could never reach it; add \
                 {how} and point the {} tunnel there, or leave --externalip out (outbound only)",
                only.flag(),
                match only {
                    OverlayOnly::Tor => "onion service's",
                    OverlayOnly::I2p => "I2P server",
                }
            )
            .into());
        }
        // [OPS-2]: a clearnet peer given by hand is refused at start, by name.
        for (flag, list) in [
            ("--connect", &config.connect),
            ("--addnode", &config.addnode),
        ] {
            if let Some(a) = list.iter().find(|a| Reach::of(a).is_clearnet()) {
                return Err(format!(
                    "{flag} {a} is a clearnet address, which {} refuses",
                    only.flag()
                )
                .into());
            }
        }
        config.check()?;
    }
    Ok(config)
}

/// The settings of `--torcontrol` ([P2P-31]), the key kept in `dir` (the node's data directory);
/// `None` without `--torcontrol`.
fn tor_control(
    args: &Args,
    dir: &std::path::Path,
) -> Result<Option<ltr_p2p::torcontrol::Config>, BoxError> {
    let Some(control) = args.torcontrol else {
        return Ok(None);
    };
    let mut c = ltr_p2p::torcontrol::Config::new(
        control,
        dir.join(ltr_p2p::torcontrol::KEY_FILE),
        args.p2pport
            .unwrap_or_else(|| args.network.default_p2p_port()),
    );
    match (&args.torpassword, &args.torpasswordfile) {
        (Some(p), _) => c.set_password(p),
        (None, Some(f)) => {
            let text = std::fs::read_to_string(f)
                .map_err(|e| format!("--torpasswordfile {}: {e}", f.display()))?;
            let first = text.lines().next().unwrap_or_default();
            if first.is_empty() {
                return Err(
                    format!("--torpasswordfile {}: the first line is empty", f.display()).into(),
                );
            }
            c.set_password(first);
        }
        (None, None) => {}
    }
    c.cookie_file.clone_from(&args.torcookiefile);
    // Tor's SOCKS port is asked for only when the operator named none.
    c.find_socks = args.proxy.is_none() && args.onion.is_none();
    Ok(Some(c))
}

/// [P2P-31], [OPS-2]: with `--tor-only`, Tor's control port must answer before anything starts
/// (there is no clearnet to fall back to), and without `--proxy` or `--onion` its SOCKS port
/// replaces the 127.0.0.1:9050 default. The session is kept for the onion service. Without
/// `--tor-only` nothing is asked here: the node starts and keeps trying in the background.
async fn tor_start(
    args: &Args,
    tor: Option<&ltr_p2p::torcontrol::Config>,
    p2p: &mut ltr_p2p::P2pConfig,
) -> Result<Option<ltr_p2p::torcontrol::Session>, BoxError> {
    let (Some(tor), Some(OverlayOnly::Tor)) = (tor, OverlayOnly::of(args)) else {
        return Ok(None);
    };
    let refuse = |e: &dyn std::fmt::Display| {
        format!(
            "--tor-only with --torcontrol {}: {e}; not starting (a Tor-only node has no clearnet to fall back to)",
            tor.control
        )
    };
    let mut session = ltr_p2p::torcontrol::Session::connect(tor)
        .await
        .map_err(|e| refuse(&e))?;
    if tor.find_socks {
        let socks = session
            .socks_ports()
            .await
            .map_err(|e| refuse(&e))?
            .first()
            .copied()
            .ok_or_else(|| refuse(&"Tor has no SOCKS port (SocksPort in its torrc)"))?;
        tracing::info!(%socks, "Tor's SOCKS port, from its control port");
        p2p.proxy = Some(socks);
        p2p.onion_proxy = Some(socks);
    }
    Ok(Some(session))
}

/// Lower-case hex, for log lines.
fn hex_string(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Start the Prometheus endpoint if `--metricsport` asks for it.
async fn serve_metrics(
    args: &Args,
    node: &Arc<Node>,
    p2p: &Arc<ltr_p2p::P2p>,
) -> Result<Option<tokio::task::JoinHandle<()>>, BoxError> {
    let Some(port) = args.metricsport else {
        return Ok(None);
    };
    let at = SocketAddr::new(args.rpcbind, port);
    let l = tokio::net::TcpListener::bind(at)
        .await
        .map_err(|e| format!("cannot listen for metrics on {at}: {e}"))?;
    tracing::info!(addr = %at, "metrics at /metrics");
    let app = ltr_rpc::metrics::router(Arc::clone(node), Some(Arc::clone(p2p)));
    // Stopped by aborting the task at shutdown.
    Ok(Some(tokio::spawn(http_server::serve(
        l,
        app,
        http_server::METRICS_CAPS,
        http_server::HEADER_READ_TIMEOUT,
        std::future::pending(),
    ))))
}

/// The RPC credentials, checked before anything starts: `--rpcpassword` is not empty (review
/// finding L21; the configuration file's is checked as it is read), and the `--rpcauth` users'
/// format, role, salt and HMAC lengths, and that no name is given twice or is `--rpcuser`'s.
fn rpc_users(args: &Args) -> Result<Vec<ltr_rpc::auth::RpcAuthEntry>, BoxError> {
    if let Some(p) = &args.rpcpassword {
        ltr_rpc::credentials::check_rpcpassword(p)?;
    }
    let users = ltr_rpc::auth::parse_rpcauth(&args.rpcauth)?;
    if let Some(admin) = &args.rpcuser
        && users.iter().any(|u| u.name() == admin)
    {
        return Err(format!("--rpcauth: the user {admin} is already --rpcuser").into());
    }
    Ok(users)
}

/// The node's settings from the command line (checked later by `Node::open`).
fn node_config(args: &Args, datadir: PathBuf) -> NodeConfig {
    let mut config = NodeConfig::new(datadir, args.network);
    config.persist_mempool = !args.no_persist_mempool;
    config.mempool.max_vsize = args.maxmempool * 1_000_000;
    config.mempool.min_relay_fee_rate = args.minrelayfee;
    config.mempool.expiry_secs = args.mempoolexpiry * 3_600;
    config.txindex = args.txindex;
    config.blockfilterindex = args.blockfilterindex;
    // [OPS-4]: refused by `Node::open` outside regtest.
    config.clock_offset = args.mocktime_offset;
    // [OPS-3]: the profile's signature cache; the other settings were lowered in `apply_profile`.
    if args.profile == Some(Profile::Small) {
        config.chain.sig_cache_entries = small::SIG_CACHE_ENTRIES;
    }
    // Checked by `Node::open` ([CHAIN-5]: minimum size, no indexes).
    config.set_prune_mib(args.prune);
    // [CHAIN-7]: run by `Node::open` under the data directory's lock; refused with pruning.
    config.reindex = args.reindex;
    config
}

#[allow(clippy::too_many_lines)] // startup, then shutdown in reverse order: one sequence
async fn run(args: Args) -> Result<(), BoxError> {
    tracing::info!("latarisd {} starts", version());
    let datadir = args
        .datadir
        .clone()
        .or_else(default_datadir)
        .ok_or(NO_DATADIR)?;
    if !args.rpcbind.is_loopback() && !args.allow_nonloopback_rpc {
        return Err(format!(
            "refusing to bind RPC to {} (not loopback); see --allow-nonloopback-rpc",
            args.rpcbind
        )
        .into());
    }
    let users = rpc_users(&args)?;
    let p2p_config = p2p_config(&args)?;
    let config = node_config(&args, datadir);
    if args.profile == Some(Profile::Small) {
        tracing::info!(
            maxconnections = args.maxconnections,
            maxmempool_mvb = args.maxmempool,
            prune_mib = args.prune,
            sig_cache_entries = config.chain.sig_cache_entries,
            "profile small"
        );
    }
    let node = Arc::new(tokio::task::spawn_blocking(move || Node::open(config)).await??);
    let mut indexers = Vec::new();
    if args.txindex {
        let n = Arc::clone(&node);
        indexers.push(
            std::thread::Builder::new()
                .name("txindex".into())
                .spawn(move || n.run_txindex())?,
        );
    }
    if args.blockfilterindex {
        let n = Arc::clone(&node);
        indexers.push(
            std::thread::Builder::new()
                .name("blockfilterindex".into())
                .spawn(move || n.run_blockfilterindex())?,
        );
    }
    // [CHAIN-6]: validates the blocks below a UTXO snapshot's base (`loadtxoutset`) from genesis;
    // idle while none is loaded.
    {
        let n = Arc::clone(&node);
        indexers.push(
            std::thread::Builder::new()
                .name("background-validation".into())
                .spawn(move || n.run_background_validation())?,
        );
    }

    let auth = Arc::new(
        match (&args.rpcuser, &args.rpcpassword) {
            (Some(u), Some(p)) => Auth::user_password(u, p),
            _ => Auth::create_cookie(node.dir())?,
        }
        .with_users(users)?,
    );
    for u in auth.users() {
        tracing::info!(user = u.name(), role = %u.role(), "RPC user");
    }
    // [P2P-31]: --tor-only with --torcontrol refuses to start without Tor.
    let tor = tor_control(&args, node.dir())?;
    let mut p2p_config = p2p_config;
    let tor_session = tor_start(&args, tor.as_ref(), &mut p2p_config).await?;
    let p2p = match ltr_p2p::P2p::start(
        Arc::clone(&node),
        p2p_config.clone(),
        &tokio::runtime::Handle::current(),
    ) {
        Ok(p) => p,
        Err(e) => {
            auth.remove_cookie();
            let at = p2p_config
                .listen
                .map_or_else(String::new, |a| format!(" on {a}"));
            return Err(format!("cannot start p2p{at}: {e}").into());
        }
    };
    if let Some(t) = tor
        && let Err(e) = p2p.start_tor_control(t, tor_session, &tokio::runtime::Handle::current())
    {
        let p = Arc::clone(&p2p);
        let _ = tokio::task::spawn_blocking(move || p.shutdown()).await;
        auth.remove_cookie();
        return Err(format!("--torcontrol: {e}").into());
    }
    let stop = Arc::new(Notify::new());
    let app = ltr_rpc::router(
        Arc::clone(&node),
        Some(Arc::clone(&p2p)),
        Arc::clone(&auth),
        Arc::clone(&stop),
    );
    let addr = SocketAddr::new(
        args.rpcbind,
        args.rpcport
            .unwrap_or_else(|| args.network.default_rpc_port()),
    );
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            let p = Arc::clone(&p2p);
            let _ = tokio::task::spawn_blocking(move || p.shutdown()).await;
            auth.remove_cookie();
            return Err(format!("cannot listen on {addr}: {e}").into());
        }
    };
    tracing::info!(%addr, network = args.network.name(), dir = %node.dir().display(), "RPC server listening");

    let metrics = match serve_metrics(&args, &node, &p2p).await {
        Ok(m) => m,
        Err(e) => {
            let p = Arc::clone(&p2p);
            let _ = tokio::task::spawn_blocking(move || p.shutdown()).await;
            auth.remove_cookie();
            return Err(e);
        }
    };

    let saver = (args.mempool_save_interval > 0 && !args.no_persist_mempool).then(|| {
        let node = Arc::clone(&node);
        let every = Duration::from_secs(args.mempool_save_interval);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.tick().await;
            loop {
                tick.tick().await;
                let n = Arc::clone(&node);
                if let Ok(Err(e)) = tokio::task::spawn_blocking(move || n.save_mempool()).await {
                    tracing::warn!(error = %e, "periodic mempool save failed");
                }
            }
        })
    });

    let begin_shutdown = Arc::new(Notify::new());
    let graceful = {
        let b = Arc::clone(&begin_shutdown);
        async move { b.notified().await }
    };
    let server = tokio::spawn(http_server::serve(
        listener,
        app,
        http_server::RPC_CAPS,
        http_server::HEADER_READ_TIMEOUT,
        graceful,
    ));
    let mut fatal = false;
    tokio::select! {
        () = stop.notified() => tracing::info!("stop requested over RPC"),
        () = signal() => tracing::info!("signal received"),
        _ = node.fatal() => fatal = true,
    }
    // Long-polls (getblocktemplate) answer now, so the server and the runtime can stop.
    node.begin_shutdown();
    begin_shutdown.notify_one();
    if tokio::time::timeout(SHUTDOWN_GRACE, server).await.is_err() {
        tracing::info!("closing remaining connections");
    }
    if let Some(s) = saver {
        s.abort();
    }
    if let Some(m) = metrics {
        m.abort();
    }
    // Peers first (saves peers.dat and banlist.dat), then the indexes and background validation,
    // then the chainstate.
    tokio::task::spawn_blocking(move || p2p.shutdown()).await?;
    for t in indexers {
        let _ = tokio::task::spawn_blocking(move || t.join()).await;
    }
    auth.remove_cookie();
    let n = Arc::clone(&node);
    tokio::task::spawn_blocking(move || n.shutdown()).await??;
    tracing::info!("shutdown complete");
    // A storage failure, a chain the pruned (or snapshot) node cannot follow, or a UTXO snapshot
    // that failed background validation stops the daemon with an error, so a supervisor sees it
    // failed. The node logged the cause once already.
    if fatal {
        // Not repeated here: tools that watch the log (scripts/chaos.py) expect the cause once.
        return Err("stopped after a fatal error (its cause is logged above)".into());
    }
    Ok(())
}

#[allow(clippy::print_stderr)] // the last resort when logging can't say why startup failed
fn main() -> ExitCode {
    let merged = match config_file::merge(
        &Args::command(),
        std::env::args_os().collect(),
        default_datadir(),
    ) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("latarisd: configuration file: {e}");
            return ExitCode::FAILURE;
        }
    };
    let args = match parse_args(merged.argv) {
        Ok(a) => a,
        Err(e) => e.exit(),
    };
    init_logging(&args);
    // [POW-4]: RandomX-LTR checks every header's proof of work in this process.
    if let Err(other) =
        ltr_randomx::RandomxEngine::install(usize::try_from(args.randomxcaches).unwrap_or(2))
    {
        eprintln!("latarisd: another proof-of-work engine is installed: {other}");
        return ExitCode::FAILURE;
    }
    // Review finding L21: credentials other users of the machine can read, said once at start.
    for w in &merged.warnings {
        tracing::warn!("{w}");
    }
    // [CHAIN-7]: a panic inside redb (a damaged chain.redb) becomes a storage error the node stops
    // on cleanly, or, where panics abort, a logged exit with status 1; never a half-alive node.
    ltr_node::install_storage_panic_hook();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("latarisd: cannot start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(args));
    // The state is saved by now; don't let a blocking task still running hold the exit up.
    runtime.shutdown_timeout(Duration::from_secs(2));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "latarisd failed");
            eprintln!("latarisd: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_is_the_default_network() {
        // With no --network (and no LTR_NETWORK) the node runs main, and looks up main's DNS seeds.
        let a = Args::try_parse_from(["latarisd"]).expect("defaults");
        assert_eq!(a.network, Network::Main);
        assert_eq!(ltr_p2p::seeds::dns_seeds(a.network).len(), 3);
    }

    #[test]
    fn mempool_settings_have_defaults_and_bounds() {
        // covers: [POL-11]
        let a = Args::try_parse_from(["latarisd"]).expect("defaults");
        assert_eq!(
            (a.maxmempool, a.minrelayfee, a.mempoolexpiry),
            (100, 1, 336)
        );
        let a = Args::try_parse_from([
            "latarisd",
            "--maxmempool=50",
            "--minrelayfee=3",
            "--mempoolexpiry=24",
        ])
        .expect("set");
        assert_eq!((a.maxmempool, a.minrelayfee, a.mempoolexpiry), (50, 3, 24));
        for bad in [
            "--maxmempool=1",
            "--minrelayfee=0",
            "--minrelayfee=1001",
            "--mempoolexpiry=0",
        ] {
            assert!(Args::try_parse_from(["latarisd", bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn prune_is_off_by_default_and_checked() {
        // covers: [CHAIN-5]
        let a = Args::try_parse_from(["latarisd"]).expect("defaults");
        assert_eq!(a.prune, 0);
        let config = |args: &[&str]| {
            let a = Args::try_parse_from(args).expect("parse");
            let mut c = NodeConfig::new("/nonexistent", a.network);
            (c.txindex, c.blockfilterindex) = (a.txindex, a.blockfilterindex);
            c.set_prune_mib(a.prune);
            c
        };
        let c = config(&["latarisd", "--prune=3072"]);
        assert_eq!(c.chain.prune_target, 3_072 << 20);
        assert!(c.check().is_ok());
        let err = config(&["latarisd", "--prune=550"])
            .check()
            .expect_err("too small");
        assert!(err.to_string().contains("at least 3072 MiB"), "{err}");
        assert!(
            config(&["latarisd", "--network=regtest", "--prune=1"])
                .check()
                .is_ok()
        );
        for index in ["--txindex", "--blockfilterindex"] {
            let err = config(&["latarisd", "--prune=4000", index])
                .check()
                .expect_err("refused");
            assert!(err.to_string().contains(index), "{err}");
        }
    }

    #[test]
    fn onlynet_onionbind_and_asmap_reach_the_p2p_settings() {
        // covers: [P2P-26] [P2P-27] [P2P-28]
        use ltr_p2p::onlynet::Reach;
        let config = |args: &[&str]| {
            let mut v = vec!["latarisd", "--network=regtest"];
            v.extend_from_slice(args);
            p2p_config(&Args::try_parse_from(v).expect("parse"))
        };
        let c = config(&[]).expect("defaults");
        assert!(c.onlynet.is_empty() && c.onion_listen.is_none() && c.asmap.is_none());
        let c = config(&[
            "--onlynet=onion",
            "--onlynet=IPv4",
            "--onion=127.0.0.1:9050",
            "--onionbind=127.0.0.1:47334",
        ])
        .expect("set");
        assert_eq!(c.onlynet, vec![Reach::Onion, Reach::Ipv4]);
        assert_eq!(
            c.onion_listen,
            Some("127.0.0.1:47334".parse().expect("addr"))
        );
        assert!(c.check().is_ok());
        assert!(Args::try_parse_from(["latarisd", "--onlynet=tor"]).is_err());
        // With only onion, no host name is looked up on the clearnet.
        let err = config(&["--onlynet=onion", "--addnode=localhost:9"]).expect_err("refused");
        assert!(err.to_string().contains("--onlynet"), "{err}");
        // With --nolisten there is no onion listener either.
        let c = config(&["--nolisten", "--onionbind=127.0.0.1:47334"]).expect("set");
        assert_eq!(c.onion_listen, None);

        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/ltr-p2p/tests/data/asmap.txt"
        );
        let c = config(&["--asmap", fixture]).expect("asmap");
        let m = c.asmap.expect("loaded");
        assert_eq!(m.lookup(&"127.0.0.2".parse().expect("ip")), Some(64_496));
        let err = config(&["--asmap", "/nonexistent/asmap.txt"]).expect_err("missing");
        assert!(err.to_string().contains("--asmap"), "{err}");
    }

    fn preset(args: &[&str]) -> Result<ltr_p2p::P2pConfig, String> {
        let mut v = vec!["latarisd", "--network=regtest"];
        v.extend_from_slice(args);
        let a = Args::try_parse_from(v).map_err(|e| e.to_string())?;
        p2p_config(&a).map_err(|e| e.to_string())
    }

    #[test]
    fn tor_only_is_onlynet_onion_through_tor_with_no_listener_and_no_lookups() {
        // covers: [OPS-2]
        use ltr_p2p::onlynet::{Reach, dns_allowed};
        let onion = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
        let c = preset(&["--tor-only", "--addnode", onion]).expect("tor-only");
        assert_eq!(c.onlynet, vec![Reach::Onion]);
        assert_eq!(c.proxy, Some(TOR_SOCKS));
        assert_eq!(c.onion_proxy, Some(TOR_SOCKS));
        assert_eq!(c.listen, None, "no clearnet listener");
        assert!(c.dns_seeds.is_empty() && c.fixed_seeds.is_empty());
        assert!(
            !dns_allowed(c.proxy.is_some(), &c.onlynet),
            "no DNS lookups"
        );
        assert_eq!(
            c.addnode.iter().map(Reach::of).collect::<Vec<_>>(),
            [Reach::Onion]
        );
        assert!(c.check().is_ok());
        // The operator's Tor proxy is used, and the onion service's loopback listener stays.
        let c = preset(&[
            "--tor-only",
            "--proxy=127.0.0.1:9150",
            "--onionbind=127.0.0.1:47334",
        ])
        .expect("set");
        assert_eq!(
            (c.proxy, c.onion_proxy),
            (
                Some("127.0.0.1:9150".parse().unwrap()),
                Some("127.0.0.1:9150".parse().unwrap())
            )
        );
        assert_eq!(c.listen, None);
        assert_eq!(c.onion_listen, Some("127.0.0.1:47334".parse().unwrap()));
    }

    #[test]
    fn i2p_only_is_onlynet_i2p_through_the_i2p_proxy_with_no_listener() {
        // covers: [OPS-2]
        use ltr_p2p::onlynet::{Reach, dns_allowed};
        let c = preset(&["--i2p-only"]).expect("i2p-only");
        assert_eq!(c.onlynet, vec![Reach::I2p]);
        assert_eq!((c.proxy, c.i2p_proxy), (Some(I2P_SOCKS), Some(I2P_SOCKS)));
        assert_eq!((c.listen, c.onion_listen), (None, None));
        assert_eq!(c.dns_seeds, Vec::<String>::new());
        assert!(!dns_allowed(c.proxy.is_some(), &c.onlynet));
        assert!(c.check().is_ok());
        let c = preset(&["--i2p-only", "--i2pproxy=127.0.0.1:7656"]).expect("set");
        assert_eq!(c.i2p_proxy, Some("127.0.0.1:7656".parse().unwrap()));
    }

    #[test]
    fn the_presets_refuse_clearnet_peers_and_conflicting_flags() {
        // covers: [OPS-2]
        for p in ["--tor-only", "--i2p-only"] {
            for clear in ["--addnode=1.2.3.4", "--connect=[2001:db8::1]:47533"] {
                let e = preset(&[p, clear]).expect_err("clearnet peer");
                assert!(e.contains("clearnet") && e.contains(p), "{e}");
            }
            // A host name would be looked up outside the proxy.
            let e = preset(&[p, "--addnode=localhost:9"]).expect_err("host name");
            assert!(e.contains("host name"), "{e}");
            for bad in ["--onlynet=ipv4", "--dnsseed=seed.example"] {
                assert!(preset(&[p, bad]).is_err(), "{p} {bad}");
            }
        }
        assert!(preset(&["--tor-only", "--i2p-only"]).is_err());
        assert!(preset(&["--tor-only", "--i2pproxy=127.0.0.1:4447"]).is_err());
        assert!(preset(&["--i2p-only", "--onionbind=127.0.0.1:47334"]).is_err());
        assert!(preset(&["--i2p-only", "--onion=127.0.0.1:9050"]).is_err());
        // Without a preset, nothing changes.
        let c = preset(&[]).expect("defaults");
        assert!(c.onlynet.is_empty() && c.proxy.is_none() && c.listen.is_some());
    }

    #[test]
    fn the_presets_listen_only_on_loopback_and_only_with_listen() {
        // covers: [OPS-2]
        let i2p = format!("{}.b32.i2p", "a".repeat(52));
        let onion = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
        let port = Network::Regtest.default_p2p_port();
        for p in ["--tor-only", "--i2p-only"] {
            // Outbound only by default.
            assert_eq!(preset(&[p]).expect("preset").listen, None, "{p}");
            // --listen opens the P2P port on loopback, where the Tor or I2P tunnel points.
            let c = preset(&[p, "--listen"]).expect("listen");
            assert_eq!(c.listen, Some(SocketAddr::from(([127, 0, 0, 1], port))));
            let c = preset(&[p, "--listen", "--p2pbind=::1", "--p2pport=47999"]).expect("::1");
            assert_eq!(c.listen, Some("[::1]:47999".parse().expect("addr")));
            // Never on an address the clearnet reaches.
            for bind in ["--p2pbind=0.0.0.0", "--p2pbind=192.0.2.7", "--p2pbind=::"] {
                for args in [vec![p, bind], vec![p, bind, "--listen"]] {
                    let e = preset(&args).expect_err("clearnet bind");
                    assert!(e.contains("loopback") && e.contains(p), "{args:?}: {e}");
                }
            }
        }
        // An advertised name with no listener behind it is refused, by name.
        for (args, how) in [
            (vec!["--i2p-only", "--externalip", &i2p], "--listen"),
            (vec!["--tor-only", "--externalip", onion], "--onionbind"),
            (
                vec![
                    "--tor-only",
                    "--nolisten",
                    "--onionbind=127.0.0.1:47334",
                    "--externalip",
                    onion,
                ],
                "--onionbind",
            ),
        ] {
            let e = preset(&args).expect_err("unreachable name");
            assert!(
                e.contains("--externalip") && e.contains(how),
                "{args:?}: {e}"
            );
        }
        // With a listener it is taken.
        let c = preset(&["--i2p-only", "--listen", "--externalip", &i2p]).expect("i2p listener");
        assert_eq!(c.external.len(), 1);
        let c = preset(&["--tor-only", "--listen", "--externalip", onion]).expect("tor listener");
        assert_eq!(c.external.len(), 1);
        let c = preset(&[
            "--tor-only",
            "--onionbind=127.0.0.1:47334",
            "--externalip",
            onion,
        ])
        .expect("onion listener");
        assert_eq!((c.listen, c.external.len()), (None, 1));
    }

    #[test]
    fn torcontrol_opens_a_loopback_onion_listener_and_reads_its_password() {
        // covers: [P2P-31]
        let c = preset(&["--torcontrol=127.0.0.1:9051"]).expect("torcontrol");
        assert_eq!(c.onion_listen, Some("127.0.0.1:0".parse().unwrap()));
        let c = preset(&["--torcontrol=127.0.0.1:9051", "--onionbind=127.0.0.1:47334"])
            .expect("given listener");
        assert_eq!(c.onion_listen, Some("127.0.0.1:47334".parse().unwrap()));
        let c = preset(&["--tor-only", "--torcontrol=127.0.0.1:9051"]).expect("tor-only");
        assert_eq!(
            (c.listen, c.onion_listen),
            (None, Some("127.0.0.1:0".parse().unwrap()))
        );
        assert!(preset(&[]).expect("defaults").onion_listen.is_none());
        for bad in [
            &["--torcontrol=127.0.0.1:9051", "--nolisten"][..],
            &["--torcontrol=127.0.0.1:9051", "--i2p-only"],
            &["--torpassword=x"],
            &["--torpasswordfile=/x"],
            &["--torcookiefile=/x"],
            &[
                "--torcontrol=127.0.0.1:9051",
                "--torpassword=x",
                "--torpasswordfile=/x",
            ],
            &["--torcontrol=localhost:9051"],
        ] {
            assert!(preset(bad).is_err(), "{bad:?}");
        }

        let dir = tempfile::tempdir().unwrap();
        let tor = |args: &[&str]| {
            let mut v = vec![
                "latarisd",
                "--network=regtest",
                "--torcontrol=127.0.0.1:9051",
            ];
            v.extend_from_slice(args);
            tor_control(&Args::try_parse_from(v).unwrap(), dir.path())
                .map(|c| c.expect("configured"))
                .map_err(|e| e.to_string())
        };
        let c = tor(&[]).unwrap();
        assert_eq!(c.key_file, dir.path().join(ltr_p2p::torcontrol::KEY_FILE));
        assert_eq!(c.virtual_port, Network::Regtest.default_p2p_port());
        assert!(c.password.is_none() && c.find_socks);
        // The password is never shown.
        assert!(!format!("{:?}", tor(&["--torpassword=s3cret"]).unwrap()).contains("s3cret"));
        let file = dir.path().join("torpw");
        std::fs::write(&file, "first line\nsecond\n").unwrap();
        let c = tor(&["--torpasswordfile", file.to_str().unwrap()]).unwrap();
        assert_eq!(
            c.password.as_deref().map(String::as_str),
            Some("first line")
        );
        std::fs::write(&file, "\n").unwrap();
        let e = tor(&["--torpasswordfile", file.to_str().unwrap()]).unwrap_err();
        assert!(e.contains("empty"), "{e}");
        let e = tor(&["--torpasswordfile=/nonexistent/torpw"]).unwrap_err();
        assert!(e.contains("--torpasswordfile"), "{e}");
        // An operator's proxy is kept: Tor is not asked for its SOCKS port.
        assert!(!tor(&["--onion=127.0.0.1:9150"]).unwrap().find_socks);
        assert!(!tor(&["--proxy=127.0.0.1:9150"]).unwrap().find_socks);
        assert_eq!(tor(&["--p2pport=47999"]).unwrap().virtual_port, 47_999);
        let none = Args::try_parse_from(["latarisd"]).unwrap();
        assert!(tor_control(&none, dir.path()).unwrap().is_none());
    }

    #[tokio::test]
    async fn tor_only_with_torcontrol_and_no_tor_refuses_to_start() {
        // covers: [P2P-31] [OPS-2]
        // Nothing listens on the control port.
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let control = format!("--torcontrol={closed}");
        let args = Args::try_parse_from(["latarisd", "--network=regtest", "--tor-only", &control])
            .unwrap();
        let tor = tor_control(&args, dir.path()).unwrap();
        let mut p2p = p2p_config(&args).unwrap();
        let before = (p2p.proxy, p2p.onion_proxy, p2p.listen);
        let e = tor_start(&args, tor.as_ref(), &mut p2p)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("not starting") && e.contains("--tor-only"),
            "{e}"
        );
        assert_eq!(
            (p2p.proxy, p2p.onion_proxy, p2p.listen),
            before,
            "nothing changed"
        );
        // Without --tor-only nothing is asked at start: the node starts, and keeps trying.
        let args = Args::try_parse_from(["latarisd", "--network=regtest", &control]).unwrap();
        let tor = tor_control(&args, dir.path()).unwrap();
        let mut p2p = p2p_config(&args).unwrap();
        assert!(
            tor_start(&args, tor.as_ref(), &mut p2p)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn profile_small_lowers_the_defaults_but_not_what_was_given() {
        // covers: [OPS-3]
        let parse = |args: &[&str]| {
            let mut v: Vec<OsString> = vec!["latarisd".into(), "--network=regtest".into()];
            v.extend(args.iter().map(OsString::from));
            parse_args(v).expect("parse")
        };
        let a = parse(&[]);
        assert_eq!((a.maxconnections, a.maxmempool, a.prune), (125, 100, 0));
        let a = parse(&["--profile=small"]);
        assert_eq!(
            (a.maxconnections, a.maxmempool, a.prune),
            (small::MAXCONNECTIONS, small::MAXMEMPOOL, small::PRUNE_MIB)
        );
        let a = parse(&["--profile=small", "--maxconnections=60", "--prune=0"]);
        assert_eq!((a.maxconnections, a.maxmempool, a.prune), (60, 50, 0));
        // The signature cache ([POL-10]) reaches the node's settings: 25,000 entries, not the
        // default 100,000.
        let sig_cache = |args: &[&str]| {
            node_config(&parse(args), "/nonexistent".into())
                .chain
                .sig_cache_entries
        };
        assert_eq!(sig_cache(&["--profile=small"]), 25_000);
        assert_eq!(sig_cache(&[]), ltr_consensus::sigcache::DEFAULT_CAPACITY);
        assert_eq!(ltr_consensus::sigcache::DEFAULT_CAPACITY, 100_000);
        let c = node_config(&parse(&["--profile=small"]), "/nonexistent".into());
        assert_eq!(
            (c.mempool.max_vsize, c.chain.prune_target),
            (50_000_000, 4_096 << 20)
        );
        // An index needs every block: no pruning then.
        let a = parse(&["--profile=small", "--txindex"]);
        assert_eq!(a.prune, 0);
        let mut c = NodeConfig::new("/nonexistent", Network::Main);
        c.set_prune_mib(small::PRUNE_MIB);
        assert!(c.check().is_ok(), "the prune target is legal on main");
        assert!(
            Args::try_parse_from(["latarisd", "--profile=tiny"]).is_err(),
            "unknown profile"
        );
    }

    #[test]
    fn an_empty_rpcpassword_is_refused_before_anything_starts() {
        // Review finding L21.
        let users = |args: &[&str]| {
            let mut v: Vec<OsString> = vec!["latarisd".into(), "--network=regtest".into()];
            v.extend(args.iter().map(OsString::from));
            rpc_users(&parse_args(v).expect("parse")).map_err(|e| e.to_string())
        };
        for args in [
            &["--rpcuser", "a", "--rpcpassword", ""][..],
            &["--rpcuser=a", "--rpcpassword="],
            &["--rpcuser=a", "--rpcpassword= \t"],
        ] {
            let e = users(args).expect_err("refused");
            assert!(e.contains("--rpcpassword is empty"), "{args:?}: {e}");
        }
        assert!(users(&["--rpcuser=a", "--rpcpassword=correct horse"]).is_ok());
        assert!(users(&[]).is_ok(), "the cookie needs no password");
    }

    #[test]
    fn mocktime_offset_takes_negative_seconds() {
        // covers: [OPS-4]
        let a = Args::try_parse_from(["latarisd", "--mocktime-offset", "-600"]).expect("parse");
        assert_eq!(a.mocktime_offset, -600);
        assert_eq!(
            Args::try_parse_from(["latarisd"])
                .expect("parse")
                .mocktime_offset,
            0
        );
    }

    #[test]
    fn peer_addresses_take_ips_and_host_names_but_no_name_lookup_through_a_proxy() {
        // covers: [P2P-23]
        let port = Network::Regtest.default_p2p_port();
        let ip: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
        assert_eq!(
            peer_addr("127.0.0.1", Network::Regtest, false, &[]).ok(),
            Some(ip)
        );
        assert_eq!(
            peer_addr("127.0.0.1", Network::Regtest, true, &[]).ok(),
            Some(ip)
        );
        let named = peer_addr("localhost:9", Network::Regtest, false, &[]).expect("resolves");
        assert!(named.ip().is_loopback() && named.port() == 9);
        // With a proxy a host name is refused rather than looked up outside it.
        let err = peer_addr("localhost:9", Network::Regtest, true, &[]).expect_err("refused");
        assert!(err.to_string().contains("--proxy"), "{err}");
        assert!(peer_addr("no-such-host.invalid", Network::Regtest, false, &[]).is_err());
    }

    #[test]
    fn a_host_name_resolves_to_an_address_on_an_onlynet_network() {
        // Found in review: the first DNS answer was taken whatever its network, so a dual-stack
        // name whose AAAA record came first stopped a node with --onlynet=ipv4 from starting.
        // covers: [P2P-26]
        use ltr_p2p::onlynet::Reach;
        let v6: SocketAddr = "[2001:db8::5]:47333".parse().expect("addr");
        let v4: SocketAddr = "192.0.2.5:47333".parse().expect("addr");
        assert_eq!(first_allowed(&[v6, v4], &[Reach::Ipv4]), Some(v4));
        assert_eq!(first_allowed(&[v6, v4], &[Reach::Ipv6]), Some(v6));
        assert_eq!(
            first_allowed(&[v6, v4], &[]),
            Some(v6),
            "no list: the first"
        );
        assert_eq!(
            first_allowed(&[v6], &[Reach::Ipv4]),
            Some(v6),
            "none allowed: the first, for check() to refuse by name"
        );
        assert_eq!(first_allowed(&[], &[Reach::Ipv4]), None);

        // Through the real resolver: localhost often lists ::1 before 127.0.0.1 (it does on the
        // machine this was found on). Whatever the order, the allowed family is picked.
        let answers = ltr_p2p::seeds::resolve("localhost:9", 9);
        for (only, reach) in [
            ("--onlynet=ipv4", Reach::Ipv4),
            ("--onlynet=ipv6", Reach::Ipv6),
        ] {
            if !answers.iter().any(|a| Reach::of(a) == reach) {
                continue; // this resolver has no such answer for localhost
            }
            let args = Args::try_parse_from([
                "latarisd",
                "--network=regtest",
                only,
                "--addnode=localhost:9",
            ])
            .expect("parse");
            let c = p2p_config(&args).expect("resolves");
            assert_eq!(
                c.addnode.iter().map(Reach::of).collect::<Vec<_>>(),
                vec![reach]
            );
            assert!(c.check().is_ok(), "{only}: {:?}", c.addnode);
        }
    }
}
