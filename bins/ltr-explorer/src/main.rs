//! `ltr-explorer` command line.
#![forbid(unsafe_code)]
#![allow(clippy::print_stderr, reason = "start-up errors go to stderr")]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::Parser;
use ltr_explorer::broadcast::Broadcaster;
use ltr_explorer::index::Index;
use ltr_explorer::node::NodeClient;
use ltr_explorer::region::Region;
use ltr_explorer::serve::{ConnLimits, serve};
use ltr_explorer::wallet::{WalletConfig, WalletService};
use ltr_explorer::{Explorer, api, default_port, sync};
use ltr_primitives::Network;
use ltr_rpc::client::Client;
use tracing_subscriber::EnvFilter;

const NODE_TIMEOUT: Duration = Duration::from_secs(30);

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

#[derive(Parser, Debug)]
#[command(name = "ltr-explorer", version, about = "Lataris block explorer")]
#[allow(clippy::struct_excessive_bools)] // independent command-line switches
struct Args {
    /// Network: main, testnet (the public test network, also called devnet) or regtest.
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    #[cfg_attr(
        unix,
        doc = " Base data directory (default: ~/.lataris): the index goes in"
    )]
    #[cfg_attr(
        windows,
        doc = r" Base data directory (default: %LOCALAPPDATA%\Lataris): the index goes in"
    )]
    /// <datadir>/<network>/explorer/ and the node's cookie is read from <datadir>/<network>/.cookie.
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Address to serve on.
    #[arg(long, env = "LTR_EXPLORER_BIND", default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    bind: IpAddr,
    /// Port (default: the node's RPC port plus three).
    #[arg(long, env = "LTR_EXPLORER_PORT")]
    port: Option<u16>,
    /// Allow serving on a non-loopback address.
    #[arg(long)]
    allow_public: bool,
    /// The built web app (apps/explorer-web/dist). Without it only /api/ is served.
    #[arg(long, env = "LTR_EXPLORER_WEB_DIR")]
    web_dir: Option<PathBuf>,
    /// Node RPC URL (default: `http://127.0.0.1:<the network's RPC port>/`).
    #[arg(long, env = "LTR_NODE_URL")]
    node_url: Option<String>,
    /// Node cookie file (default: <datadir>/<network>/.cookie).
    #[arg(long, env = "LTR_NODE_COOKIE")]
    node_cookie: Option<PathBuf>,
    /// Node RPC user (instead of the cookie).
    #[arg(long, env = "LTR_NODE_RPCUSER", requires = "node_rpcpassword")]
    node_rpcuser: Option<String>,
    /// Node RPC password.
    #[arg(
        long,
        env = "LTR_NODE_RPCPASSWORD",
        hide_env_values = true,
        requires = "node_rpcuser"
    )]
    node_rpcpassword: Option<String>,
    /// Who runs this explorer, shown in the notice on every page (for example a name and a
    /// contact address).
    #[arg(long, env = "LTR_EXPLORER_OPERATOR", default_value = "")]
    operator: String,
    /// API requests a second per visiting address (0: no limit, for example behind a reverse
    /// proxy that limits instead).
    #[arg(long, default_value_t = 20)]
    rate_limit: u32,
    /// API requests one address may make at once before the limit applies.
    #[arg(long, default_value_t = 100)]
    rate_burst: u32,
    /// A site whose pages may read /api/stats from a browser (CORS), as its origin, for example
    /// `https://lataris.example` (repeat, or separate with commas, for several). None by default.
    #[arg(
        long = "cors-origin",
        env = "LTR_EXPLORER_CORS_ORIGIN",
        value_delimiter = ','
    )]
    cors_origins: Vec<String>,
    /// Open connections at most; further ones wait until one closes.
    #[arg(long, default_value_t = 512)]
    max_connections: usize,
    /// Take the visitor's address from this header (for example `X-Forwarded-For`, whose last
    /// entry is used), when the connection comes from a --trusted-proxy, for the rate limit.
    /// Without it, behind a reverse proxy every visitor shares the proxy's address and its limit.
    /// The per-address connection cap still counts the connecting socket (a connection is
    /// counted before it sends any header): set --max-connections-per-address 0 behind a proxy.
    #[arg(long, env = "LTR_EXPLORER_REAL_IP_HEADER")]
    real_ip_header: Option<String>,
    /// A reverse proxy's address allowed to set --real-ip-header (repeatable, or a comma-separated
    /// list in the environment; default the loopback addresses).
    #[arg(
        long = "trusted-proxy",
        value_name = "IP",
        env = "LTR_EXPLORER_TRUSTED_PROXIES",
        value_delimiter = ','
    )]
    trusted_proxies: Vec<String>,
    /// Open connections from one address (IPv6: one /64) at most (0: no cap, for example behind
    /// a reverse proxy). It counts the connecting socket, never --real-ip-header.
    #[arg(long, default_value_t = 32)]
    max_connections_per_address: usize,
    /// API requests one visitor may have being answered at once; more are answered 429 (0: no
    /// cap). A visitor is an address (IPv6: one /64), the one --real-ip-header gives behind a
    /// --trusted-proxy.
    #[arg(
        long,
        env = "LTR_EXPLORER_MAX_REQUESTS_PER_VISITOR",
        default_value_t = api::DEFAULT_REQUESTS_PER_VISITOR
    )]
    max_requests_per_visitor: usize,
    /// Live streams (/api/events) one visitor may hold open at once; more are answered 429 (0: no
    /// cap). Counted like --max-requests-per-visitor.
    #[arg(
        long,
        env = "LTR_EXPLORER_MAX_STREAMS_PER_VISITOR",
        default_value_t = api::DEFAULT_STREAMS_PER_VISITOR
    )]
    max_streams_per_visitor: usize,
    /// Live streams one IPv6 /48 may hold open at once, all its /64s together (0: no cap).
    #[arg(
        long,
        env = "LTR_EXPLORER_MAX_STREAMS_PER_48",
        default_value_t = api::DEFAULT_STREAMS_PER_48
    )]
    max_streams_per_48: usize,
    /// Live streams open at once from every visitor together; more are answered 503. It must be
    /// below --max-connections, so streams never hold every connection.
    #[arg(long, env = "LTR_EXPLORER_MAX_STREAMS", default_value_t = api::DEFAULT_TOTAL_STREAMS)]
    max_streams: usize,
    /// A live stream is ended after this many seconds; the page opens a new one (0: never).
    #[arg(long, default_value_t = api::DEFAULT_STREAM_LIFETIME.as_secs())]
    max_stream_secs: u64,
    /// API queries answered at once; a request waits up to five seconds for its turn, then is
    /// answered 503 (/api/health is never held up).
    #[arg(long, env = "LTR_EXPLORER_MAX_QUERIES", default_value_t = ltr_explorer::DEFAULT_MAX_QUERIES)]
    max_queries: usize,
    /// Blocks undone at most in one reorganisation; the node's chain leaving the index further
    /// down is refused.
    #[arg(long, default_value_t = ltr_explorer::DEFAULT_MAX_REORG)]
    max_reorg: u32,
    /// For the supply check, ask the node for its UTXO set totals (gettxoutsetinfo, which reads
    /// the node's whole UTXO set) at most this often, in seconds, and only when the tip moved
    /// (0: never).
    #[arg(long, default_value_t = 600)]
    node_utxo_check_secs: u64,
    /// Do not ask the node for the counts of the addresses it knows, and do not publish them on
    /// `/api/network` (which then says `nodes` are hidden). Without it the explorer publishes
    /// them, counts only, never an address; docs/EXPLORER.md.
    #[arg(long, env = "LTR_EXPLORER_NO_NODE_COUNTS")]
    no_node_counts: bool,
    /// Serve the wallet service for web wallets (`/api/wallet/v1/…`, docs/EXPLORER.md): history and
    /// raw transactions for batches of address keys, the tip, fee rates and broadcasting.
    #[arg(long, env = "LTR_EXPLORER_WALLET_API")]
    wallet_api: bool,
    /// The node credential of role `wallet` the wallet service broadcasts with, as a file holding
    /// `user:password` (the explorer's own credential has the role `read`, which cannot send).
    /// Without it broadcasting is answered 503. Needs --wallet-api.
    #[arg(long, env = "LTR_EXPLORER_WALLET_NODE_COOKIE", requires = "wallet_api")]
    wallet_node_cookie: Option<PathBuf>,
    /// Address keys one visitor may ask about per 10 minutes (a restore's 5,000-address window on
    /// both chains is about 10,000). Needs --wallet-api.
    #[arg(
        long,
        env = "LTR_EXPLORER_WALLET_KEY_BUDGET",
        default_value_t = 20_000,
        requires = "wallet_api"
    )]
    wallet_key_budget: u64,
    /// The DB-IP Lite country file (`.mmdb`) behind `/api/region`, the language hint of the
    /// website and the web wallet. Without it the answer is always `null`. The file is
    /// CC BY 4.0, from <https://db-ip.com>; docs/EXPLORER.md.
    #[arg(long, env = "LTR_EXPLORER_REGION_DB")]
    region_db: Option<PathBuf>,
    /// How often to check the node (milliseconds).
    #[arg(long, default_value_t = 500)]
    poll_ms: u64,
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

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Where visitors' addresses come from; empty settings (as compose passes them) count as unset.
fn client_ip(args: &Args) -> Result<api::ClientIp, BoxError> {
    let trusted = args
        .trusted_proxies
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<IpAddr>()
                .map_err(|_| format!("--trusted-proxy {s}: not an IP address"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(api::ClientIp {
        header: args.real_ip_header.clone().filter(|h| !h.trim().is_empty()),
        trusted: if trusted.is_empty() {
            vec![
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::V6(Ipv6Addr::LOCALHOST),
            ]
        } else {
            trusted
        },
    })
}

/// The caps on what visitors hold open, checked against the connection cap: live streams must
/// leave connections for everything else.
fn visitor_caps(args: &Args) -> Result<api::VisitorCaps, BoxError> {
    if args.max_streams == 0 || args.max_streams >= args.max_connections {
        return Err(format!(
            "--max-streams {} must be at least 1 and below --max-connections {}, so live streams \
             never hold every connection",
            args.max_streams, args.max_connections
        )
        .into());
    }
    Ok(api::VisitorCaps {
        requests: args.max_requests_per_visitor,
        streams: args.max_streams_per_visitor,
        streams_per_48: args.max_streams_per_48,
        total_streams: args.max_streams,
        stream_lifetime: (args.max_stream_secs > 0)
            .then(|| Duration::from_secs(args.max_stream_secs)),
    })
}

/// The explorer with the services the settings switch on: the wallet service (with the node
/// credential it broadcasts with) and the region hint's country file.
fn with_services(
    args: &Args,
    node_url: &str,
    mut explorer: Explorer,
) -> Result<Explorer, BoxError> {
    if args.wallet_api {
        // A path an environment file leaves empty counts as not given.
        let broadcaster = args
            .wallet_node_cookie
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|cookie| Broadcaster::new(Client::with_cookie(node_url, cookie, NODE_TIMEOUT)));
        if broadcaster.is_none() {
            tracing::warn!("no --wallet-node-cookie: the wallet service cannot broadcast");
        }
        let cfg = WalletConfig {
            key_budget: args.wallet_key_budget,
            ..WalletConfig::default()
        };
        explorer = explorer.with_wallet_api(WalletService::new(cfg, broadcaster));
    }
    if let Some(path) = args
        .region_db
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty())
    {
        explorer = explorer.with_region(Region::open(path)?);
    }
    Ok(explorer)
}

#[allow(clippy::too_many_lines, reason = "start-up, step by step")]
async fn run(args: Args) -> Result<(), BoxError> {
    let caps = visitor_caps(&args)?;
    if !args.bind.is_loopback() && !args.allow_public {
        return Err(format!(
            "refusing to serve on {} (not loopback); see --allow-public",
            args.bind
        )
        .into());
    }
    let site_origins = api::SiteOrigins::parse(&args.cors_origins)?;
    let client_ip = client_ip(&args)?;
    let datadir = args
        .datadir
        .clone()
        .or_else(ltr_rpc::datadir::default_datadir)
        .ok_or(ltr_rpc::datadir::NO_DATADIR)?;
    let net_dir = datadir.join(args.network.name());
    if let Some(dir) = &args.web_dir
        && !dir.join("index.html").is_file()
    {
        return Err(format!(
            "--web-dir {}: no index.html (build the app first)",
            dir.display()
        )
        .into());
    }
    let node_url = args
        .node_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/", args.network.default_rpc_port()));
    let client = if let (Some(u), Some(p)) = (&args.node_rpcuser, &args.node_rpcpassword) {
        Client::with_user(&node_url, u, p, NODE_TIMEOUT)
    } else {
        let cookie = args
            .node_cookie
            .clone()
            .unwrap_or_else(|| net_dir.join(ltr_rpc::auth::COOKIE_FILE));
        Client::with_cookie(&node_url, &cookie, NODE_TIMEOUT)
    };
    let node = NodeClient::new(client);
    match node.network() {
        Ok(n) if n == args.network => {}
        Ok(n) => {
            return Err(format!(
                "the node at {node_url} is on {}, not {}",
                n.name(),
                args.network.name()
            )
            .into());
        }
        Err(e) => tracing::warn!(error = %e, "node not reachable yet; will keep trying"),
    }
    let index_dir = net_dir.join("explorer");
    std::fs::create_dir_all(&index_dir)?;
    let params = ltr_consensus::params(args.network);
    let index = Index::open(&index_dir.join("explorer.redb"), params)?;
    let explorer = with_services(&args, &node_url, Explorer::new(params, index, node))?;
    let ex = Arc::new(
        explorer
            .with_operator(args.operator.clone())
            .with_max_reorg(args.max_reorg)
            .with_node_utxo_check(
                (args.node_utxo_check_secs > 0)
                    .then(|| Duration::from_secs(args.node_utxo_check_secs)),
            )
            .with_node_counts(!args.no_node_counts)
            .with_max_queries(args.max_queries, ltr_explorer::DEFAULT_QUERY_WAIT),
    );

    let stop = Arc::new(AtomicBool::new(false));
    let syncer = {
        let ex = Arc::clone(&ex);
        let stop = Arc::clone(&stop);
        let poll = Duration::from_millis(args.poll_ms.max(50));
        std::thread::spawn(move || sync::run(&ex, poll, &stop))
    };

    let addr = SocketAddr::new(args.bind, args.port.unwrap_or(default_port(args.network)));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(
        %addr,
        network = args.network.name(),
        web = args.web_dir.is_some(),
        wallet_api = ex.wallet().is_some(),
        region = ex.region().map(Region::is_loaded),
        "explorer listening"
    );
    let limit =
        (args.rate_limit > 0).then(|| api::RateLimit::new(args.rate_limit, args.rate_burst));
    let app = api::router_with(
        Arc::clone(&ex),
        args.web_dir.clone(),
        limit,
        site_origins,
        client_ip,
        caps,
    );
    let limits = ConnLimits {
        total: args.max_connections,
        per_address: args.max_connections_per_address,
        ..ConnLimits::default()
    };
    serve(listener, app, limits, ltr_rpc::shutdown::signal()).await?;
    stop.store(true, Ordering::Relaxed);
    let _ = syncer.join();
    tracing::info!("explorer stopped");
    Ok(())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args = Args::parse();
    init_logging(&args);
    // [POW-4]: the explorer checks each block's proof of work itself (review finding R-16); one
    // cache is enough for a chain read in order.
    if let Err(other) = ltr_randomx::RandomxEngine::install(1) {
        eprintln!("ltr-explorer: another proof-of-work engine is installed: {other}");
        return std::process::ExitCode::FAILURE;
    }
    match run(args).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ltr-explorer: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn testnet_is_accepted_and_the_visitor_caps_have_defaults() {
        let args = |extra: &[&str]| {
            let mut v = vec!["ltr-explorer"];
            v.extend_from_slice(extra);
            Args::try_parse_from(v).unwrap()
        };
        assert_eq!(args(&["--network", "testnet"]).network, Network::Devnet);
        assert_eq!(args(&["--network", "devnet"]).network, Network::Devnet);
        let err = Args::try_parse_from(["ltr-explorer", "--network", "test"])
            .unwrap_err()
            .to_string();
        assert!(err.contains("main, testnet or regtest"), "{err}");
        let a = args(&[]);
        assert_eq!(
            (a.max_requests_per_visitor, a.max_streams_per_visitor),
            (16, 4)
        );
        let a = args(&[
            "--max-requests-per-visitor",
            "0",
            "--max-streams-per-visitor",
            "2",
        ]);
        assert_eq!(
            (a.max_requests_per_visitor, a.max_streams_per_visitor),
            (0, 2)
        );
    }

    #[test]
    fn live_streams_stay_below_the_connection_cap_and_end() {
        // Review finding M9: 128 /64s holding four streams each used to fill all 512
        // connections, and a stream never ended.
        let args = |extra: &[&str]| {
            let mut v = vec!["ltr-explorer"];
            v.extend_from_slice(extra);
            Args::try_parse_from(v).unwrap()
        };
        let caps = visitor_caps(&args(&[])).unwrap();
        assert_eq!(caps.total_streams, 256);
        assert!(caps.total_streams < args(&[]).max_connections);
        assert_eq!(caps.streams_per_48, 16);
        assert_eq!(caps.stream_lifetime, Some(Duration::from_mins(30)));
        for bad in [
            &["--max-streams", "512"][..],
            &["--max-streams", "0"],
            &["--max-connections", "100", "--max-streams", "100"],
        ] {
            let err = visitor_caps(&args(bad)).unwrap_err().to_string();
            assert!(err.contains("below --max-connections"), "{bad:?}: {err}");
        }
        let caps = visitor_caps(&args(&["--max-stream-secs", "0", "--max-streams", "10"])).unwrap();
        assert_eq!((caps.stream_lifetime, caps.total_streams), (None, 10));
    }
}
