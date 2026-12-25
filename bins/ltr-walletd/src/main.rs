//! `ltr-walletd`: the Lataris wallet service (see the library docs).
#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::builder::TypedValueParser as _;
use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches};
use ltr_primitives::Network;
use ltr_rpc::Auth;
use ltr_rpc::client::Client;
use ltr_wallet::WalletOptions;
use ltr_wallet_api::swap::{BitcoinSources, SwapConfig};
use ltr_walletd::node::{NodeApi, NodeClient};
use ltr_walletd::service::{Service, ServiceConfig};
use ltr_walletd::web::WebConfig;
use ltr_walletd::webhook::{self, Target, WebhookConfig};
use tracing_subscriber::EnvFilter;
use zeroize::Zeroizing;

/// Longest a node call may take (a full block fetch included).
const NODE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long open connections may delay shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

#[derive(clap::Parser, Debug)]
#[allow(clippy::struct_excessive_bools)] // command-line switches
#[command(name = "ltr-walletd", version, about = "Lataris wallet service")]
#[command(group = clap::ArgGroup::new("node_password").args(["node_rpcpassword", "node_rpcpassword_file"]))]
#[command(group = clap::ArgGroup::new("webhook").args(["webhook_url", "webhook_url_file"]))]
struct Args {
    /// Network: main, testnet or regtest (`devnet` is accepted for testnet, and names its
    /// directories).
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    #[cfg_attr(
        unix,
        doc = " Base data directory (default: ~/.lataris), to find the node's cookie and the"
    )]
    #[cfg_attr(
        windows,
        doc = r" Base data directory (default: %LOCALAPPDATA%\Lataris), to find the node's cookie and the"
    )]
    /// default wallet directory <datadir>/<network>/wallet.
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Wallet directory (default: <datadir>/<network>/wallet).
    #[arg(long, env = "LTR_WALLETDIR")]
    walletdir: Option<PathBuf>,
    /// Address the wallet RPC server binds to.
    #[arg(long, env = "LTR_WALLET_RPCBIND", default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    rpcbind: IpAddr,
    /// Wallet RPC port (default: the node's RPC port plus two).
    #[arg(long, env = "LTR_WALLET_RPCPORT")]
    rpcport: Option<u16>,
    /// Allow binding to a non-loopback address. The API spends funds: don't.
    #[arg(long)]
    allow_nonloopback_rpc: bool,
    /// Also accept requests that name this host in `Host` (repeatable), besides the loopback
    /// names and the bind address: for example the service's address on a container network.
    /// Every other name is refused, which defeats DNS rebinding.
    #[arg(long = "allow-host", value_name = "NAME")]
    allow_hosts: Vec<String>,
    /// Node RPC URL (default: `http://127.0.0.1:<the network's RPC port>/`).
    #[arg(long, env = "LTR_NODE_URL")]
    node_url: Option<String>,
    /// Node cookie file (default: <datadir>/<network>/.cookie).
    #[arg(long, env = "LTR_NODE_COOKIE")]
    node_cookie: Option<PathBuf>,
    /// Node RPC user (instead of the cookie), with --node-rpcpassword-file (or
    /// `LTR_NODE_RPCPASSWORD`).
    #[arg(long, env = "LTR_NODE_RPCUSER", requires = "node_password")]
    node_rpcuser: Option<String>,
    /// Node RPC password. Prefer --node-rpcpassword-file or `LTR_NODE_RPCPASSWORD`: any user of
    /// this machine can read a command line (`ps`), and the service warns when it is given there.
    #[arg(
        long,
        env = "LTR_NODE_RPCPASSWORD",
        hide_env_values = true,
        requires = "node_rpcuser"
    )]
    node_rpcpassword: Option<String>,
    /// File holding the node RPC password (its first line; a file only you can read).
    #[arg(
        long,
        env = "LTR_NODE_RPCPASSWORD_FILE",
        value_name = "PATH",
        requires = "node_rpcuser"
    )]
    node_rpcpassword_file: Option<PathBuf>,
    /// The node is meant to have no outbound or manual peers (a network of one, or a node only
    /// others connect to). Otherwise it counts as not at the network's tip until it has one, and
    /// the pay page asks nobody for money. Not needed on regtest.
    #[arg(long)]
    node_without_peers: bool,
    /// Serve the web wallet from this directory (the built `apps/wallet-web/dist`).
    #[arg(long, env = "LTR_WALLET_WEB_DIR")]
    web_dir: Option<PathBuf>,
    /// Also poll the node this often (milliseconds). The wallet follows the node's event stream and
    /// syncs as soon as a block or transaction arrives; polling is the fallback.
    #[arg(long, default_value_t = 30_000)]
    poll_ms: u64,
    /// POST a signed JSON event to this URL (http or https) when an invoice's status changes or
    /// its confirmations reach a step of the confirmation meter (docs/WALLET.md, "Webhooks").
    /// Set here only, never over the API. Loopback and private addresses are refused unless
    /// --webhook-allow-private.
    /// The URL can carry a secret (a token in its path or query): prefer --webhook-url-file or
    /// `LTR_WALLET_WEBHOOK_URL`, which other users cannot read; given here, the service warns.
    #[arg(long, env = "LTR_WALLET_WEBHOOK_URL", hide_env_values = true)]
    webhook_url: Option<String>,
    /// File holding the webhook URL (its first line), instead of --webhook-url.
    #[arg(long, env = "LTR_WALLET_WEBHOOK_URL_FILE", value_name = "PATH")]
    webhook_url_file: Option<PathBuf>,
    /// Allow a webhook URL on loopback or a private network (a receiver on this machine or LAN).
    #[arg(long, requires = "webhook")]
    webhook_allow_private: bool,
    /// Wait before the first webhook retry (milliseconds); it doubles each time, up to an hour.
    #[arg(long, default_value_t = 5_000, value_parser = clap::value_parser!(u64).range(100..=3_600_000))]
    webhook_retry_ms: u64,
    /// Open a main or testnet wallet file whose Argon2id parameters are below the minimum
    /// (19 MiB, 2 passes; docs/WALLET.md, "Files"). Only for a file you made yourself: change its
    /// password afterwards, which re-encrypts it with the defaults. Regtest wallets are never
    /// checked.
    #[arg(long)]
    allow_weak_kdf: bool,
    /// Swaps (docs/SWAPS.md): an Esplora server to read Bitcoin from
    /// (repeat; at least two of independent operators, checked against each other).
    #[arg(
        long = "swap-esplora",
        value_name = "URL",
        conflicts_with = "swap_bitcoind"
    )]
    swap_esplora: Vec<String>,
    /// Swaps: your own `bitcoind` (`txindex=1`, `blockfilterindex=1`) instead of Esplora, with
    /// --swap-bitcoind-auth-file.
    #[arg(long, value_name = "URL", requires = "swap_bitcoind_auth_file")]
    swap_bitcoind: Option<String>,
    /// Swaps: a file holding `user:password` of --swap-bitcoind (its first line).
    #[arg(long, value_name = "PATH", requires = "swap_bitcoind")]
    swap_bitcoind_auth_file: Option<PathBuf>,
    /// Swaps, the Ethereum pairs (ETH and USDC): an Ethereum JSON-RPC server to read Ethereum
    /// from (repeat; at least two of independent operators, checked against each other).
    #[arg(long = "swap-eth-rpc", value_name = "URL")]
    swap_eth_rpc: Vec<String>,
    /// Swaps, the Ethereum pairs: a JSON file pinning the `SwapLock` deployment (`chain_id`,
    /// `contract`, `code_hash`, `usdc`, `from_block`: what `contracts/evm/script/DeploySwapLock.s.sol`
    /// prints). Without it the Ethereum pairs are unavailable.
    #[arg(long, value_name = "PATH")]
    swap_eth_deployment: Option<PathBuf>,
    /// Swaps: a maker to ask for quotes besides the built-in list and those added in the wallet
    /// (repeat; https, or http on this computer).
    #[arg(long = "swap-maker", value_name = "URL")]
    swap_makers: Vec<String>,
    /// Swaps: reach the Bitcoin and Ethereum servers and the makers through this SOCKS5 proxy, such
    /// as Tor's 127.0.0.1:9050 (`ip:port`), each by name and on a circuit of its own; those on this
    /// computer directly. While the proxy does not answer, none of them is reached. The node
    /// (--node-url) and --webhook are not swaps and do not use it.
    #[arg(long, value_name = "IP:PORT")]
    swap_proxy: Option<SocketAddr>,
    /// Swaps: step open swaps this often (seconds).
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u64).range(1..=3_600))]
    swap_step_secs: u64,
    /// Serve the pay page (docs/PAY.md) on this address and port, a listener of its own for
    /// customers, behind the shop's TLS reverse proxy. Off unless given; needs --pay-public-url.
    #[arg(
        long,
        env = "LTR_WALLET_PAY_BIND",
        value_name = "ADDR:PORT",
        requires = "pay_public_url"
    )]
    pay_bind: Option<SocketAddr>,
    /// Allow --pay-bind on an address that is not loopback (a container network). The listener
    /// does not terminate TLS: put a reverse proxy with TLS in front of it.
    #[arg(long, requires = "pay_bind")]
    pay_allow_nonloopback: bool,
    /// A reverse proxy on another machine or container (an address, or a network as
    /// `address/prefix`) whose `X-Forwarded-For` the pay listener trusts, as it trusts a loopback
    /// proxy's: clients are then counted one by one rather than all as the proxy. Repeatable.
    #[arg(
        long,
        env = "LTR_WALLET_PAY_TRUSTED_PROXY",
        value_name = "ADDR[/PREFIX]",
        value_delimiter = ',',
        requires = "pay_bind"
    )]
    pay_trusted_proxy: Vec<String>,
    /// Where customers reach the pay listener through the reverse proxy: the site's root, such as
    /// `https://pay.example.com` (accepted in `Host`).
    #[arg(
        long,
        env = "LTR_WALLET_PAY_PUBLIC_URL",
        value_name = "URL",
        requires = "pay_bind"
    )]
    pay_public_url: Option<String>,
    /// The pay key that signs payment links (default: <walletdir>/pay.key, made on first start,
    /// mode 0600).
    #[arg(
        long,
        env = "LTR_WALLET_PAY_KEY_FILE",
        value_name = "PATH",
        requires = "pay_bind"
    )]
    pay_key_file: Option<PathBuf>,
    /// The shop's name, shown on the pay page.
    #[arg(
        long,
        env = "LTR_WALLET_PAY_SHOP_NAME",
        value_name = "TEXT",
        requires = "pay_bind"
    )]
    pay_shop_name: Option<String>,
    /// The pay page's link back to the shop (https; `{reference}` is replaced by the order's
    /// reference).
    #[arg(
        long,
        env = "LTR_WALLET_PAY_RETURN_URL",
        value_name = "URL",
        requires = "pay_bind"
    )]
    pay_return_url: Option<String>,
    /// One https origin allowed to show the pay page in a frame (none by default).
    #[arg(
        long,
        env = "LTR_WALLET_PAY_FRAME_ANCESTOR",
        value_name = "ORIGIN",
        requires = "pay_bind"
    )]
    pay_frame_ancestor: Option<String>,
    /// Open invoices the pay listener may have made at once.
    #[arg(long, env = "LTR_WALLET_PAY_MAX_OPEN", default_value_t = ltr_walletd::pay::DEFAULT_MAX_OPEN,
          value_parser = clap::value_parser!(u64).range(1..=10_000).map(|n| usize::try_from(n).unwrap_or(usize::MAX)))]
    pay_max_open: usize,
    /// New invoices the pay listener may make per minute.
    #[arg(long, env = "LTR_WALLET_PAY_INVOICES_PER_MINUTE", default_value_t = ltr_walletd::pay::DEFAULT_PER_MINUTE,
          value_parser = clap::value_parser!(u64).range(1..=1_000).map(|n| usize::try_from(n).unwrap_or(usize::MAX)))]
    pay_invoices_per_minute: usize,
    /// Connections the pay listener holds at once; more wait to be accepted.
    #[arg(long, env = "LTR_WALLET_PAY_MAX_CONNECTIONS", default_value_t = ltr_walletd::pay::DEFAULT_MAX_CONNECTIONS,
          value_parser = clap::value_parser!(u64).range(1..=10_000).map(|n| usize::try_from(n).unwrap_or(usize::MAX)))]
    pay_max_connections: usize,
    /// The longest request target (path and query) the pay listener reads, in bytes; no request
    /// there may carry a body.
    #[arg(long, env = "LTR_WALLET_PAY_MAX_REQUEST_BYTES", default_value_t = ltr_walletd::pay::DEFAULT_MAX_REQUEST,
          value_parser = clap::value_parser!(u64).range(512..=65_536).map(|n| usize::try_from(n).unwrap_or(usize::MAX)))]
    pay_max_request_bytes: usize,
    /// Regtest only, for trying a shop's integration: the confirmations the pay page and the
    /// webhook's `confirmed` wait for (one block there otherwise). Refused on every other network.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=100))]
    regtest_confirmations: Option<u32>,
    /// Log filter.
    #[arg(long, env = "LTR_LOG", default_value = "info")]
    log: String,
    /// Log as JSON lines.
    #[arg(long)]
    log_json: bool,
}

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
/// system ends the process within seconds, so the service has that long to save.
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

#[cfg(unix)]
fn default_datadir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".lataris"))
}

/// Windows has no `HOME`: latarisd's default, `%LOCALAPPDATA%\Lataris`.
#[cfg(windows)]
fn default_datadir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lataris"))
}

#[cfg(unix)]
const NO_DATADIR: &str = "no --datadir given and HOME is not set";
#[cfg(windows)]
const NO_DATADIR: &str = "no --datadir given and LOCALAPPDATA is not set";

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The first line of the secret file `path` (its line end removed), in memory wiped when dropped.
/// An empty one is refused.
fn read_secret_file(path: &std::path::Path, what: &str) -> Result<Zeroizing<String>, BoxError> {
    let text = Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read the {what} file {}: {e}", path.display()))?,
    );
    let first = text.lines().next().unwrap_or("").trim_end_matches('\r');
    if first.is_empty() {
        return Err(format!("the {what} file {} is empty", path.display()).into());
    }
    Ok(Zeroizing::new(first.to_owned()))
}

/// The secrets given as command-line arguments (review finding L2), which any user of this
/// machine can read: their flags, for a warning.
fn secrets_on_command_line(matches: &ArgMatches) -> Vec<&'static str> {
    [
        ("node_rpcpassword", "--node-rpcpassword"),
        ("webhook_url", "--webhook-url"),
    ]
    .into_iter()
    .filter(|(id, _)| matches.value_source(id) == Some(ValueSource::CommandLine))
    .map(|(_, flag)| flag)
    .collect()
}

async fn run(args: Args) -> Result<(), BoxError> {
    if !args.rpcbind.is_loopback() && !args.allow_nonloopback_rpc {
        return Err(format!(
            "refusing to bind the wallet RPC to {} (not loopback); see --allow-nonloopback-rpc",
            args.rpcbind
        )
        .into());
    }
    if args.regtest_confirmations.is_some() && args.network != Network::Regtest {
        return Err(format!(
            "--regtest-confirmations is for regtest only: {} keeps its own number of confirmations",
            args.network.user_name()
        )
        .into());
    }
    // Checked before anything starts, so a bad URL stops the service at once.
    let webhook_url = match (&args.webhook_url, &args.webhook_url_file) {
        (_, Some(path)) => Some(read_secret_file(path, "webhook URL")?),
        (Some(u), None) => Some(Zeroizing::new(u.clone())),
        (None, None) => None,
    };
    let webhook = webhook_url
        .as_deref()
        .map(|u| Target::parse(u, args.webhook_allow_private))
        .transpose()?;
    let datadir = args
        .datadir
        .clone()
        .or_else(default_datadir)
        .ok_or(NO_DATADIR)?;
    let net_dir = datadir.join(args.network.name());
    let walletdir = args
        .walletdir
        .clone()
        .unwrap_or_else(|| net_dir.join("wallet"));
    let node_url = args
        .node_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/", args.network.default_rpc_port()));
    let password = match (&args.node_rpcpassword, &args.node_rpcpassword_file) {
        (_, Some(path)) => Some(read_secret_file(path, "node RPC password")?),
        (Some(p), None) => Some(Zeroizing::new(p.clone())),
        (None, None) => None,
    };
    let client = if let (Some(u), Some(p)) = (&args.node_rpcuser, &password) {
        Client::with_user(&node_url, u, p, NODE_TIMEOUT)
    } else {
        let cookie = args
            .node_cookie
            .clone()
            .unwrap_or_else(|| net_dir.join(ltr_rpc::auth::COOKIE_FILE));
        Client::with_cookie(&node_url, &cookie, NODE_TIMEOUT)
    };
    let node = NodeClient::new(client).without_peers(args.node_without_peers);
    let network = args.network;
    match tokio::task::spawn_blocking(move || node.network().map(|n| (n, node))).await? {
        Ok((n, node)) if n == network => start(args, walletdir, node, webhook).await,
        Ok((n, _)) => Err(format!(
            "the node at {node_url} is on {}, not {}",
            n.name(),
            network.name()
        )
        .into()),
        Err(e) => Err(format!("cannot reach the node at {node_url}: {e}").into()),
    }
}

async fn start(
    args: Args,
    walletdir: PathBuf,
    node: NodeClient,
    webhook: Option<Target>,
) -> Result<(), BoxError> {
    let config = ServiceConfig {
        network: args.network,
        dir: walletdir,
        options: WalletOptions {
            allow_weak_kdf: args.allow_weak_kdf,
            ..WalletOptions::default()
        },
        poll: Duration::from_millis(args.poll_ms.max(50)),
    };
    let service =
        Arc::new(tokio::task::spawn_blocking(move || Service::open(config, node)).await??);
    let swaps = swap_config(&args)?;
    service.attach_swaps(swaps);
    if let Some(why) = service.swaps().and_then(|s| s.unavailable()) {
        tracing::info!(why, "swaps not available");
    }
    if let Some(target) = webhook {
        if let Some(w) = target.plaintext_warning() {
            tracing::warn!(origin = %target.origin(), "{w}");
        }
        let hub = webhook::start(
            &service,
            WebhookConfig {
                target,
                retry_base: Duration::from_millis(args.webhook_retry_ms),
                regtest_confirmations: args.regtest_confirmations,
            },
        )?;
        tracing::info!(origin = %hub.origin(), "invoice webhooks on");
    }
    let auth = Arc::new(Auth::create_cookie(service.dir())?);
    let addr = SocketAddr::new(
        args.rpcbind,
        args.rpcport
            .unwrap_or_else(|| ltr_walletd::default_port(args.network)),
    );
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            auth.remove_cookie();
            return Err(format!("cannot listen on {addr}: {e}").into());
        }
    };
    tracing::info!(%addr, network = args.network.name(), dir = %service.dir().display(), node = service.node().url(), "wallet RPC listening");
    if let Some(dir) = &args.web_dir {
        if !dir.join("index.html").is_file() {
            tracing::warn!(dir = %dir.display(), "no index.html in --web-dir: build apps/wallet-web first");
        }
        tracing::info!(
            "web wallet at http://{addr}/ : sign in with the link `ltr-wallet-cli --network {} weburl` prints",
            args.network.name()
        );
    }
    let web = WebConfig {
        dir: args.web_dir.clone(),
        extra_hosts: {
            let mut h: Vec<String> = args
                .allow_hosts
                .iter()
                .map(|n| n.to_ascii_lowercase())
                .collect();
            if !args.rpcbind.is_loopback() {
                h.push(args.rpcbind.to_string());
            }
            h
        },
        port: listener.local_addr()?.port(),
    };

    let pay = start_pay(&args, &service).await?;
    let syncer = spawn_threads(&service)?;
    let begin_shutdown = Arc::new(tokio::sync::Notify::new());
    let graceful = {
        let b = Arc::clone(&begin_shutdown);
        async move { b.notified().await }
    };
    let server = tokio::spawn(
        axum::serve(
            listener,
            ltr_walletd::router(Arc::clone(&service), Arc::clone(&auth), web),
        )
        .with_graceful_shutdown(graceful)
        .into_future(),
    );
    tokio::select! {
        () = service.shutdown.notified() => tracing::info!("stop requested over RPC"),
        () = signal() => tracing::info!("signal received"),
    }
    begin_shutdown.notify_one();
    stop_pay(pay).await;
    if tokio::time::timeout(SHUTDOWN_GRACE, server).await.is_err() {
        tracing::info!("closing remaining connections");
    }
    auth.remove_cookie();
    service.stop();
    let svc = Arc::clone(&service);
    tokio::task::spawn_blocking(move || join_threads(&svc, syncer)).await??;
    tracing::info!("shutdown complete");
    Ok(())
}

/// The running pay listener: what stops it, and its task.
type PayServer = (
    Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<std::io::Result<()>>,
);

/// Start the pay listener (docs/PAY.md) when `--pay-bind` is given: its key, its records and its
/// own socket. Off otherwise.
async fn start_pay(args: &Args, service: &Arc<Service>) -> Result<Option<PayServer>, BoxError> {
    use ltr_walletd::pay::{self, Pay, PayConfig};
    let (Some(addr), Some(url)) = (args.pay_bind, &args.pay_public_url) else {
        return Ok(None);
    };
    pay::files::check()?;
    if service.webhooks().is_none() {
        tracing::warn!(
            "--pay-bind without --webhook-url: nothing tells the shop that an order is paid (docs/PAY.md, \"When to ship\")"
        );
    }
    if !addr.ip().is_loopback() && !args.pay_allow_nonloopback {
        return Err(format!(
            "refusing to bind the pay listener to {addr} (not loopback): put it behind a TLS reverse proxy on this computer, or see --pay-allow-nonloopback"
        )
        .into());
    }
    let mut config = PayConfig::new(url)?;
    if let Some(n) = &args.pay_shop_name {
        config = config.with_shop_name(n)?;
    }
    if let Some(u) = &args.pay_return_url {
        config = config.with_return_url(u)?;
    }
    if let Some(o) = &args.pay_frame_ancestor {
        config = config.with_frame_ancestor(o)?;
    }
    for p in &args.pay_trusted_proxy {
        config = config.with_trusted_proxy(p)?;
    }
    config.max_open = args.pay_max_open;
    config.per_minute = args.pay_invoices_per_minute;
    config.max_connections = args.pay_max_connections;
    config.max_request = args.pay_max_request_bytes;
    config.regtest_confirmations = args.regtest_confirmations;
    let key_file = args
        .pay_key_file
        .clone()
        .unwrap_or_else(|| service.dir().join(pay::KEY_FILE));
    let key = pay::load_or_create_key(&key_file, service.dir())?;
    let public = config.public_url.clone();
    let state = Arc::new(Pay::new(Arc::clone(service), key, config)?);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("cannot listen on {addr} for the pay page: {e}"))?;
    let stop = Arc::new(tokio::sync::Notify::new());
    let graceful = {
        let s = Arc::clone(&stop);
        async move { s.notified().await }
    };
    let task = tokio::spawn(pay::serve(listener, state, graceful));
    tracing::info!(%addr, public = %public, "pay listener on: payment links open at {public}/pay");
    Ok(Some((stop, task)))
}

/// Stop the pay listener, if it runs, giving its connections [`SHUTDOWN_GRACE`].
async fn stop_pay(pay: Option<PayServer>) {
    if let Some((stop, server)) = pay {
        stop.notify_one();
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, server).await;
    }
}

/// Start the service's threads: the sync thread (returned, to be joined at shutdown), the node
/// event follower, and the unlock timer, which locks the wallet at the instant an unlock ends,
/// request or not.
fn spawn_threads(service: &Arc<Service>) -> std::io::Result<std::thread::JoinHandle<()>> {
    let syncer = {
        let s = Arc::clone(service);
        std::thread::Builder::new()
            .name("wallet-sync".into())
            .spawn(move || s.run_sync_loop())?
    };
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-events".into())
        .spawn(move || s.run_event_loop())?;
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-unlock-timer".into())
        .spawn(move || s.run_unlock_timer())?;
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-swaps".into())
        .spawn(move || s.run_swap_loop())?;
    Ok(syncer)
}

/// The swap settings from the command line: Bitcoin and Ethereum sources, extra makers, the step
/// interval.
fn swap_config(args: &Args) -> Result<SwapConfig, BoxError> {
    let bitcoin = if let (Some(url), Some(file)) =
        (&args.swap_bitcoind, &args.swap_bitcoind_auth_file)
    {
        let text = std::fs::read_to_string(file)
            .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let auth = text.lines().next().unwrap_or("").trim().to_owned();
        if !auth.contains(':') {
            return Err(format!("{} must hold user:password", file.display()).into());
        }
        BitcoinSources::Bitcoind {
            url: url.clone(),
            auth,
        }
    } else if args.swap_esplora.is_empty() {
        BitcoinSources::None
    } else if args.swap_esplora.len() < 2 {
        return Err("--swap-esplora needs at least two servers of independent operators (or your own --swap-bitcoind)".into());
    } else {
        BitcoinSources::Esplora(args.swap_esplora.clone())
    };
    if args.swap_eth_rpc.len() == 1 {
        return Err("--swap-eth-rpc needs at least two servers of independent operators".into());
    }
    let deployment = match &args.swap_eth_deployment {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            Some(
                ltr_wallet_api::swap::EthDeployment::from_json(&text)
                    .map_err(|e| format!("{}: {e}", path.display()))?,
            )
        }
        None => None,
    };
    Ok(SwapConfig {
        bitcoin,
        ethereum: ltr_wallet_api::swap::EthereumSources {
            rpc: args.swap_eth_rpc.clone(),
            deployment,
        },
        makers: args.swap_makers.clone(),
        step_every: Duration::from_secs(args.swap_step_secs),
        // The service's node is a full node: it estimates fee rates.
        lataris_fee_estimates: true,
        proxy: args.swap_proxy,
    })
}

/// Wait for the sync thread, then for the webhook scan (which waits for a sync under way), so a
/// stop never ends the process between a webhook event and the state that records it.
fn join_threads(service: &Service, syncer: std::thread::JoinHandle<()>) -> Result<(), BoxError> {
    syncer.join().map_err(|_| "the sync thread panicked")?;
    if let Some(hub) = service.webhooks() {
        hub.join_scan();
    }
    Ok(())
}

#[allow(clippy::print_stderr)] // the last resort when logging can't say why startup failed
fn main() -> ExitCode {
    let matches = Args::command().get_matches();
    let args = match Args::from_arg_matches(&matches) {
        Ok(a) => a,
        Err(e) => e.exit(),
    };
    init_logging(&args);
    for flag in secrets_on_command_line(&matches) {
        tracing::warn!(
            "{flag} was given on the command line, where any user of this machine can read it: \
             give it in a file ({flag}-file) or the environment instead (docs/WALLET.md)"
        );
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ltr-walletd: cannot start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "ltr-walletd failed");
            eprintln!("ltr-walletd: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn the_swap_proxy_is_an_address_and_reaches_the_swap_settings() {
        let parse = |argv: &[&str]| {
            Args::try_parse_from(std::iter::once("ltr-walletd").chain(argv.iter().copied()))
        };
        let args = parse(&["--swap-proxy", "127.0.0.1:9050"]).unwrap();
        assert_eq!(
            swap_config(&args).unwrap().proxy,
            Some("127.0.0.1:9050".parse().unwrap())
        );
        assert_eq!(swap_config(&parse(&[]).unwrap()).unwrap().proxy, None);
        // A name would have to be looked up.
        for bad in ["localhost:9050", "127.0.0.1", "socks5://127.0.0.1:9050"] {
            assert!(parse(&["--swap-proxy", bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_node_needs_peers_unless_told_otherwise() {
        let alone = |argv: &[&str]| Args::try_parse_from(argv).unwrap().node_without_peers;
        assert!(!alone(&["ltr-walletd"]));
        assert!(alone(&["ltr-walletd", "--node-without-peers"]));
    }

    #[test]
    fn secrets_come_from_files_and_the_command_line_ones_are_named() {
        let tmp = tempfile::tempdir().unwrap();
        let pw = tmp.path().join("pw");
        std::fs::write(&pw, "s3cret\r\nignored\n").unwrap();
        assert_eq!(read_secret_file(&pw, "x").unwrap().as_str(), "s3cret");
        std::fs::write(&pw, "\n").unwrap();
        assert!(read_secret_file(&pw, "x").is_err(), "empty");
        assert!(read_secret_file(&tmp.path().join("none"), "x").is_err());

        let parse = |argv: &[&str]| {
            Args::command()
                .try_get_matches_from(std::iter::once("ltr-walletd").chain(argv.iter().copied()))
        };
        let m = parse(&[
            "--node-rpcuser",
            "u",
            "--node-rpcpassword",
            "p",
            "--webhook-url",
            "http://x/",
        ])
        .unwrap();
        assert_eq!(
            secrets_on_command_line(&m),
            ["--node-rpcpassword", "--webhook-url"]
        );
        let m = parse(&[
            "--node-rpcuser",
            "u",
            "--node-rpcpassword-file",
            "/p",
            "--webhook-url-file",
            "/w",
            "--webhook-allow-private",
        ])
        .unwrap();
        assert_eq!(secrets_on_command_line(&m), Vec::<&str>::new());
        let a = Args::from_arg_matches(&m).unwrap();
        assert_eq!(
            a.node_rpcpassword_file.as_deref(),
            Some(std::path::Path::new("/p"))
        );
        // A user needs a password, in one form only.
        assert!(parse(&["--node-rpcuser", "u"]).is_err());
        assert!(
            parse(&[
                "--node-rpcuser",
                "u",
                "--node-rpcpassword",
                "p",
                "--node-rpcpassword-file",
                "/p"
            ])
            .is_err()
        );
        assert!(parse(&["--webhook-allow-private"]).is_err());
    }
}
