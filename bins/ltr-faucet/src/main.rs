//! `ltr-faucet` command line.
#![forbid(unsafe_code)]
#![allow(clippy::print_stderr, reason = "start-up errors go to stderr")]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use clap::Parser;
use ltr_explorer::api::RateLimit;
use ltr_explorer::serve::{ConnLimits, serve};
use ltr_faucet::api::{self, ClientIp, DEFAULT_MAX_OPEN_PER_VISITOR};
use ltr_faucet::payer::{DEFAULT_BUMP_AFTER_SECS, DEFAULT_MAX_FEE_RATE, Outcome, Payer};
use ltr_faucet::stamp::{MAX_BITS, MIN_BITS, Stamps};
use ltr_faucet::store::{
    DEFAULT_SHARE_V4_24, DEFAULT_SHARE_V6_32, DEFAULT_SHARE_V6_40, Limits, Store,
};
use ltr_faucet::wallet::RpcWallet;
use ltr_faucet::{Faucet, check_network, default_port, now};
use ltr_primitives::{Amount, Network};
use ltr_rpc::client::Client;
use tracing_subscriber::EnvFilter;
use zeroize::Zeroizing;

/// Paid claims are kept this long (for `GET /api/claim/{id}`), then forgotten.
const KEEP_PAID_SECS: u64 = 7 * 86_400;
/// The window of the per-address and per-network limits.
const LIMIT_WINDOW_SECS: u64 = 86_400;

fn parse_network(s: &str) -> Result<Network, String> {
    let n: Network = s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected testnet, also called devnet, or regtest)")
    })?;
    check_network(n).map(|()| n)
}

fn parse_coins(s: &str) -> Result<u64, String> {
    let a: Amount = s.parse().map_err(|e| format!("{e}"))?;
    if a.units() == 0 {
        return Err("must be more than 0".into());
    }
    Ok(a.units())
}

#[derive(Parser, Debug)]
#[command(
    name = "ltr-faucet",
    version,
    about = "Lataris testnet faucet: pays small amounts of testnet or regtest coins"
)]
struct Args {
    /// Network: testnet (the public test network, also called devnet) or regtest. Main is
    /// refused.
    #[arg(long, env = "LTR_NETWORK", default_value = "testnet", value_parser = parse_network)]
    network: Network,
    #[cfg_attr(
        unix,
        doc = " Base data directory (default: ~/.lataris). The faucet keeps its state in"
    )]
    #[cfg_attr(
        windows,
        doc = r" Base data directory (default: %LOCALAPPDATA%\Lataris). The faucet keeps its state in"
    )]
    /// <datadir>/<network>/faucet/ and finds the wallet service's cookie in
    /// <datadir>/<network>/wallet/.cookie.
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Address to serve on.
    #[arg(long, env = "LTR_FAUCET_BIND", default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    bind: IpAddr,
    /// Port (default: the node's RPC port plus five: testnet 47437).
    #[arg(long, env = "LTR_FAUCET_PORT")]
    port: Option<u16>,
    /// Allow serving on a non-loopback address.
    #[arg(long)]
    allow_public: bool,
    /// The built web app (apps/faucet-web/dist). Without it only /api/ is served.
    #[arg(long, env = "LTR_FAUCET_WEB_DIR")]
    web_dir: Option<PathBuf>,
    /// Wallet service RPC URL (default: `http://127.0.0.1:<the network's RPC port + 2>/`).
    #[arg(long, env = "LTR_WALLET_URL")]
    wallet_url: Option<String>,
    /// Wallet service cookie file (default: <datadir>/<network>/wallet/.cookie).
    #[arg(long, env = "LTR_WALLET_COOKIE")]
    wallet_cookie: Option<PathBuf>,
    /// Wallet service RPC user, instead of the cookie (for a wallet service behind a proxy that
    /// checks it: ltr-walletd itself accepts only its cookie).
    #[arg(long, env = "LTR_WALLET_RPCUSER", requires = "wallet_rpcpassword")]
    wallet_rpcuser: Option<String>,
    /// Wallet service RPC password.
    #[arg(
        long,
        env = "LTR_WALLET_RPCPASSWORD",
        hide_env_values = true,
        requires = "wallet_rpcuser"
    )]
    wallet_rpcpassword: Option<String>,
    /// File holding the faucet wallet's password (to unlock it for each batch). Required.
    #[arg(long, env = "LTR_FAUCET_WALLET_PASSWORD_FILE")]
    wallet_password_file: PathBuf,
    /// LTR paid per claim.
    #[arg(long, env = "LTR_FAUCET_AMOUNT", default_value = "1", value_parser = parse_coins)]
    amount: u64,
    /// Leading zero bits the proof-of-work stamp needs while the faucet is quiet. Each bit
    /// doubles the work: 22 is about four million SHA-256 hashes on average; how long that
    /// takes depends on the visitor's device (not measured yet).
    #[arg(long, env = "LTR_FAUCET_POW_BITS", default_value_t = 22, value_parser = clap::value_parser!(u8).range(i64::from(MIN_BITS)..=i64::from(MAX_BITS)))]
    pow_bits: u8,
    /// The most the stamp's difficulty rises to while the hourly budget runs hot: 2 bits more
    /// for each quarter of the budget the last hour's claims used, falling back as they age out
    /// of the hour. Equal to --pow-bits: a fixed difficulty.
    #[arg(long, env = "LTR_FAUCET_POW_MAX_BITS", default_value_t = 28, value_parser = clap::value_parser!(u8).range(i64::from(MIN_BITS)..=i64::from(MAX_BITS)))]
    pow_max_bits: u8,
    /// Seconds a challenge stays valid.
    #[arg(long, default_value_t = 600, value_parser = clap::value_parser!(u64).range(30..=86_400))]
    challenge_secs: u64,
    /// Claims per address per 24 hours.
    #[arg(long, env = "LTR_FAUCET_PER_ADDRESS", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    per_address: u32,
    /// Claims per client network (an IPv4 address, or an IPv6 /64) per 24 hours.
    #[arg(long, env = "LTR_FAUCET_PER_NETWORK", default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    per_network: u32,
    /// Claims per IPv6 /48 per 24 hours, from all its /64s together (default: four times
    /// --per-network). One holder of a /48 has 65,536 /64s. IPv4 clients are counted by
    /// --per-network alone.
    #[arg(long = "per-ipv6-48", env = "LTR_FAUCET_PER_IPV6_48", value_parser = clap::value_parser!(u32).range(1..))]
    per_ipv6_48: Option<u32>,
    /// LTR all claims together may take per hour.
    #[arg(long, env = "LTR_FAUCET_HOURLY_BUDGET", default_value = "30", value_parser = parse_coins)]
    hourly_budget: u64,
    /// Percent of the hourly budget the claims of one IPv4 /24 may take in an hour (at least
    /// one claim). One holder of a /24 has 256 addresses, each with its own --per-network.
    #[arg(long = "share-ipv4-24", env = "LTR_FAUCET_SHARE_IPV4_24", default_value_t = DEFAULT_SHARE_V4_24, value_parser = clap::value_parser!(u8).range(1..=100))]
    share_ipv4_24: u8,
    /// Percent of the hourly budget the claims of one IPv6 /40 may take in an hour.
    #[arg(long = "share-ipv6-40", env = "LTR_FAUCET_SHARE_IPV6_40", default_value_t = DEFAULT_SHARE_V6_40, value_parser = clap::value_parser!(u8).range(1..=100))]
    share_ipv6_40: u8,
    /// Percent of the hourly budget the claims of one IPv6 /32 may take in an hour.
    #[arg(long = "share-ipv6-32", env = "LTR_FAUCET_SHARE_IPV6_32", default_value_t = DEFAULT_SHARE_V6_32, value_parser = clap::value_parser!(u8).range(1..=100))]
    share_ipv6_32: u8,
    /// Seconds between payout rounds; each round pays every queued claim in one transaction.
    #[arg(long, env = "LTR_FAUCET_BATCH_SECS", default_value_t = 60, value_parser = clap::value_parser!(u64).range(5..=3_600))]
    batch_secs: u64,
    /// Claims paid at most by one transaction.
    #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u64).range(1..=500))]
    batch_max: u64,
    /// Fee rate of the payouts in units/vB (default: the wallet's estimate).
    #[arg(long)]
    fee_rate: Option<u64>,
    /// Seconds a payout may wait in the mempool before it is replaced by one at twice its fee
    /// rate (at most --max-fee-rate, three times at most per batch).
    #[arg(long, env = "LTR_FAUCET_BUMP_AFTER_SECS", default_value_t = DEFAULT_BUMP_AFTER_SECS, value_parser = clap::value_parser!(u64).range(60..=86_400))]
    bump_after_secs: u64,
    /// The highest fee rate (units/vB) a replaced payout pays. Equal to --fee-rate: never
    /// replaced for its fee.
    #[arg(long, env = "LTR_FAUCET_MAX_FEE_RATE", default_value_t = DEFAULT_MAX_FEE_RATE, value_parser = clap::value_parser!(u64).range(1..=100))]
    max_fee_rate: u64,
    /// An explorer the web app links transactions to (for example `https://explorer.example/`).
    /// Empty: no links.
    #[arg(long, env = "LTR_FAUCET_EXPLORER_URL")]
    explorer_url: Option<String>,
    /// The web wallet the page offers beside a claim (for example `https://wallet.example/`).
    /// Empty: no link.
    #[arg(long, env = "LTR_FAUCET_WEB_WALLET_URL")]
    web_wallet_url: Option<String>,
    /// The page the page offers for downloading the desktop wallet (for example
    /// `https://lataris.example/download`). Empty: no link.
    #[arg(long, env = "LTR_FAUCET_DOWNLOAD_URL")]
    download_url: Option<String>,
    /// Who runs this faucet, shown on the page (a name and a contact address).
    #[arg(long, env = "LTR_FAUCET_OPERATOR", default_value = "")]
    operator: String,
    /// Take the visitor's address from this header (for example `X-Forwarded-For`, whose last
    /// entry is used), when the connection comes from a --trusted-proxy. Without it, behind a
    /// reverse proxy every visitor shares the proxy's address and its limits.
    #[arg(long, env = "LTR_FAUCET_REAL_IP_HEADER")]
    real_ip_header: Option<String>,
    /// A reverse proxy's address allowed to set --real-ip-header (repeatable, or a comma-separated
    /// list in the environment; default the loopback addresses).
    #[arg(
        long = "trusted-proxy",
        value_name = "IP",
        env = "LTR_FAUCET_TRUSTED_PROXIES",
        value_delimiter = ','
    )]
    trusted_proxies: Vec<String>,
    /// API requests a second per visitor (0: no limit).
    #[arg(long, default_value_t = 5)]
    rate_limit: u32,
    /// API requests one visitor may make at once before the limit applies.
    #[arg(long, default_value_t = 20)]
    rate_burst: u32,
    /// API requests one visitor (an IPv4 address, an IPv6 /64) may have open at once; one IPv4
    /// /24 or IPv6 /48 four times that (0: no cap). Behind a reverse proxy this needs
    /// --real-ip-header, or every visitor shares the proxy's count.
    #[arg(long, env = "LTR_FAUCET_MAX_OPEN_PER_VISITOR", default_value_t = DEFAULT_MAX_OPEN_PER_VISITOR)]
    max_open_per_visitor: usize,
    /// Seconds a claim's request body may take to arrive.
    #[arg(long, env = "LTR_FAUCET_BODY_SECS", default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..=120))]
    body_secs: u64,
    /// Open connections at most.
    #[arg(long, default_value_t = 256)]
    max_connections: usize,
    /// Open connections from one address (IPv6: one /64) at most (0: no cap). Behind a reverse
    /// proxy every connection comes from the proxy: set 0 there.
    #[arg(
        long,
        env = "LTR_FAUCET_MAX_CONNECTIONS_PER_ADDRESS",
        default_value_t = 16
    )]
    max_connections_per_address: usize,
    /// Give up the pending batch whose txid (or an earlier version's) this is, and queue its
    /// claims again, before starting. Only after checking that none of its versions can confirm
    /// (docs/TESTNET.md): the faucet never does this by itself.
    #[arg(long, value_name = "TXID")]
    abandon_batch: Option<String>,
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
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()));
    if args.log_json {
        builder.json().init();
    } else {
        builder.init();
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn read_password(path: &PathBuf) -> Result<Zeroizing<String>, BoxError> {
    let raw = Zeroizing::new(std::fs::read_to_string(path).map_err(|e| {
        format!(
            "cannot read the wallet password from {}: {e}",
            path.display()
        )
    })?);
    let pw = Zeroizing::new(raw.trim_end_matches(['\r', '\n']).to_owned());
    if pw.is_empty() {
        return Err(format!("{} is empty", path.display()).into());
    }
    Ok(pw)
}

/// Where visitors' addresses come from; empty settings (as compose passes them) count as unset.
fn client_ip(args: &Args) -> Result<ClientIp, BoxError> {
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
    Ok(ClientIp {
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

/// The payout loop: a round every `every`, until `stop` sends or closes.
fn run_payer(payer: &Payer<RpcWallet>, store: &Store, every: Duration, stop: &mpsc::Receiver<()>) {
    let mut last_prune = 0u64;
    loop {
        let t = now();
        match payer.round(t) {
            Ok(Outcome::Idle | Outcome::Paid { .. } | Outcome::Sent { .. }) => {}
            Ok(Outcome::Pending { txid, reason }) => {
                tracing::warn!(%txid, %reason, "payout pending");
            }
            Err(e) => tracing::warn!(error = %e, "payout round failed"),
        }
        if t.saturating_sub(last_prune) >= 3_600 {
            match store.prune(t, KEEP_PAID_SECS, LIMIT_WINDOW_SECS) {
                Ok(n) if n > 0 => tracing::info!(removed = n, "old paid claims forgotten"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "pruning failed"),
            }
            last_prune = t;
        }
        match stop.recv_timeout(every) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// A link the page shows: an empty setting (a compose default) means none.
fn link(url: Option<&str>) -> Result<Option<String>, BoxError> {
    match url.map(str::trim).filter(|u| !u.is_empty()) {
        None => Ok(None),
        Some(u) if u.starts_with("https://") || u.starts_with("http://") => Ok(Some(u.to_owned())),
        Some(u) => Err(format!("'{u}' is not an http(s) address").into()),
    }
}

/// The explorer the page links to; an empty setting (a compose default) means none.
fn explorer_url(args: &Args) -> Option<String> {
    link(args.explorer_url.as_deref()).ok().flatten()
}

/// Claims per IPv6 /48: as set, or four times the per-network limit.
fn per_ipv6_48(args: &Args) -> u32 {
    args.per_ipv6_48
        .unwrap_or_else(|| args.per_network.saturating_mul(4))
}

/// What one claim gets and what limits it.
fn limits_of(args: &Args) -> Limits {
    Limits {
        amount: args.amount,
        per_address: args.per_address,
        per_ip: args.per_network,
        per_ip48: per_ipv6_48(args),
        window: LIMIT_WINDOW_SECS,
        hourly_budget: args.hourly_budget,
        share_v4_24: args.share_ipv4_24,
        share_v6_40: args.share_ipv6_40,
        share_v6_32: args.share_ipv6_32,
    }
}

/// Settings that parse but cannot work together.
fn check_settings(args: &Args) -> Result<(), String> {
    if args.pow_max_bits < args.pow_bits {
        return Err(format!(
            "--pow-max-bits ({}) is below --pow-bits ({}): the difficulty would never reach its \
             base (LTR_FAUCET_POW_MAX_BITS, LTR_FAUCET_POW_BITS)",
            args.pow_max_bits, args.pow_bits
        ));
    }
    if args.amount > args.hourly_budget {
        return Err(format!(
            "--amount ({} LTR) is more than --hourly-budget ({} LTR): every claim would be refused \
             (LTR_FAUCET_AMOUNT, LTR_FAUCET_HOURLY_BUDGET)",
            Amount::from_units(args.amount),
            Amount::from_units(args.hourly_budget)
        ));
    }
    if let Some(rate) = args.fee_rate
        && rate > args.max_fee_rate
    {
        return Err(format!(
            "--fee-rate ({rate}) is above --max-fee-rate ({}) (LTR_FAUCET_MAX_FEE_RATE)",
            args.max_fee_rate
        ));
    }
    Ok(())
}

/// `--abandon-batch`: requeue the claims of the pending batch named by one of its txids.
fn abandon_batch(store: &Store, txid: &str) -> Result<(), BoxError> {
    let txid = txid.trim().to_ascii_lowercase();
    match store.pending_batch()? {
        Some(b) if b.txids().any(|t| t == txid) => {
            store.abandon_batch()?;
            tracing::warn!(
                %txid,
                versions = ?b.txids().collect::<Vec<_>>(),
                claims = b.claims.len(),
                "pending batch abandoned by the operator: its claims are queued again"
            );
            Ok(())
        }
        Some(b) => Err(format!(
            "--abandon-batch {txid}: the pending batch is {} (earlier versions: {:?})",
            b.txid, b.replaced
        )
        .into()),
        None => {
            tracing::warn!(%txid, "--abandon-batch: no batch is pending; remove the setting");
            Ok(())
        }
    }
}

/// The wallet service, checked: a wallet is loaded, signs alone and is on the faucet's network.
async fn connect_wallet(args: &Args, net_dir: &std::path::Path) -> Result<RpcWallet, BoxError> {
    let password = read_password(&args.wallet_password_file)?;
    let wallet_url = args
        .wallet_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/", args.network.default_rpc_port() + 2));
    let client = if let (Some(u), Some(p)) = (&args.wallet_rpcuser, &args.wallet_rpcpassword) {
        Client::with_user(&wallet_url, u, p, RpcWallet::TIMEOUT)
    } else {
        let cookie = args
            .wallet_cookie
            .clone()
            .unwrap_or_else(|| net_dir.join("wallet").join(ltr_rpc::auth::COOKIE_FILE));
        Client::with_cookie(&wallet_url, &cookie, RpcWallet::TIMEOUT)
    };
    let wallet = RpcWallet::new(client, password);
    let network = args.network;
    let wallet = tokio::task::spawn_blocking(move || wallet.check(network).map(|()| wallet))
        .await?
        .map_err(|e| format!("{e} (at {wallet_url})"))?;
    Ok(wallet)
}

async fn run(args: Args) -> Result<(), BoxError> {
    check_network(args.network)?;
    check_settings(&args)?;
    if !args.bind.is_loopback() && !args.allow_public {
        return Err(format!(
            "refusing to serve on {} (not loopback); see --allow-public",
            args.bind
        )
        .into());
    }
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
            "--web-dir {}: no index.html (build apps/faucet-web first)",
            dir.display()
        )
        .into());
    }
    let wallet = connect_wallet(&args, &net_dir).await?;

    let dir = net_dir.join("faucet");
    std::fs::create_dir_all(&dir)?;
    let store = Arc::new(Store::open(&dir.join("faucet.redb"))?);
    if let Some(txid) = &args.abandon_batch {
        abandon_batch(&store, txid)?;
    }
    let limits = limits_of(&args);
    let payer = Payer::new(
        Arc::clone(&store),
        wallet,
        usize::try_from(args.batch_max).unwrap_or(50),
        args.fee_rate,
    )
    .with_bump(args.bump_after_secs, args.max_fee_rate);
    let stamps = Stamps::new(args.pow_bits, args.challenge_secs)
        .map_err(|e| format!("no randomness available: {e}"))?
        .with_max_bits(args.pow_max_bits);
    let mut faucet = Faucet::new(
        args.network,
        stamps,
        Arc::clone(&store),
        limits,
        payer.status(),
    )?;
    faucet.batch_secs = args.batch_secs;
    faucet.explorer_url = explorer_url(&args);
    faucet.web_wallet_url = link(args.web_wallet_url.as_deref())?;
    faucet.download_url = link(args.download_url.as_deref())?;
    faucet.operator = args.operator.clone();
    faucet.client_ip = client_ip(&args)?;
    faucet.max_open_per_visitor = args.max_open_per_visitor;
    faucet.body_deadline = Duration::from_secs(args.body_secs);
    let faucet = Arc::new(faucet);

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let payer_thread = {
        let store = Arc::clone(&store);
        let every = Duration::from_secs(args.batch_secs);
        std::thread::Builder::new()
            .name("faucet-payer".into())
            .spawn(move || run_payer(&payer, &store, every, &stop_rx))?
    };

    let addr = SocketAddr::new(args.bind, args.port.unwrap_or(default_port(args.network)));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(
        %addr,
        network = args.network.name(),
        amount = %Amount::from_units(args.amount),
        pow_bits = args.pow_bits,
        pow_max_bits = args.pow_max_bits,
        web = args.web_dir.is_some(),
        "faucet listening"
    );
    let limit = (args.rate_limit > 0).then(|| RateLimit::new(args.rate_limit, args.rate_burst));
    let app = api::router(Arc::clone(&faucet), args.web_dir.clone(), limit);
    let limits = ConnLimits {
        total: args.max_connections,
        per_address: args.max_connections_per_address,
        ..ConnLimits::default()
    };
    serve(listener, app, limits, ltr_rpc::shutdown::signal()).await?;
    drop(stop_tx);
    tokio::task::spawn_blocking(move || payer_thread.join())
        .await?
        .map_err(|_| "the payer thread panicked")?;
    tracing::info!("faucet stopped");
    Ok(())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args = Args::parse();
    init_logging(&args);
    match run(args).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ltr-faucet: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn an_empty_explorer_url_means_no_link() {
        let args = |url: &str| {
            Args::try_parse_from([
                "ltr-faucet",
                "--wallet-password-file",
                "pw",
                "--explorer-url",
                url,
            ])
            .unwrap()
        };
        assert_eq!(explorer_url(&args("")), None);
        assert_eq!(explorer_url(&args("  ")), None);
        assert_eq!(
            explorer_url(&args("https://explorer.example/")).as_deref(),
            Some("https://explorer.example/")
        );
    }

    #[test]
    fn the_wallet_and_download_links_are_web_addresses_or_nothing() {
        assert_eq!(link(None).unwrap(), None);
        assert_eq!(link(Some("")).unwrap(), None);
        assert_eq!(link(Some("  ")).unwrap(), None);
        assert_eq!(
            link(Some("https://wallet.example/")).unwrap().as_deref(),
            Some("https://wallet.example/")
        );
        for bad in ["javascript:alert(1)", "wallet.example", "ftp://x/"] {
            assert!(link(Some(bad)).is_err(), "{bad}");
        }
        let a = Args::try_parse_from([
            "ltr-faucet",
            "--wallet-password-file",
            "pw",
            "--web-wallet-url",
            "https://wallet.example/",
        ])
        .unwrap();
        assert_eq!(a.web_wallet_url.as_deref(), Some("https://wallet.example/"));
        assert_eq!(a.download_url, None);
    }

    #[test]
    fn testnet_names_the_network_and_the_new_limits_have_defaults() {
        let parse = |extra: &[&str]| {
            let mut v = vec!["ltr-faucet", "--wallet-password-file", "pw"];
            v.extend_from_slice(extra);
            Args::try_parse_from(v)
        };
        let a = parse(&[]).unwrap();
        assert_eq!(a.network, Network::Devnet, "testnet is the default");
        assert_eq!(
            parse(&["--network", "testnet"]).unwrap().network,
            Network::Devnet
        );
        assert_eq!(
            parse(&["--network", "devnet"]).unwrap().network,
            Network::Devnet
        );
        assert_eq!(
            parse(&["--network", "regtest"]).unwrap().network,
            Network::Regtest
        );
        let err = parse(&["--network", "main"]).unwrap_err().to_string();
        assert!(err.contains("never main"), "{err}");
        let err = parse(&["--network", "test"]).unwrap_err().to_string();
        assert!(err.contains("expected testnet"), "{err}");
        assert_eq!((a.pow_bits, a.pow_max_bits), (22, 28));
        assert_eq!(per_ipv6_48(&a), 12, "four times --per-network");
        let a = parse(&["--per-network", "5"]).unwrap();
        assert_eq!(per_ipv6_48(&a), 20);
        let a = parse(&["--per-ipv6-48", "7"]).unwrap();
        assert_eq!(per_ipv6_48(&a), 7);
        assert!(check_settings(&a).is_ok());
        let a = parse(&["--pow-bits", "24", "--pow-max-bits", "20"]).unwrap();
        assert!(check_settings(&a).unwrap_err().contains("--pow-max-bits"));
        let a = parse(&[]).unwrap();
        assert_eq!(
            (a.share_ipv4_24, a.share_ipv6_40, a.share_ipv6_32),
            (10, 10, 25)
        );
        assert_eq!((a.max_open_per_visitor, a.body_secs), (4, 10));
        assert_eq!((a.bump_after_secs, a.max_fee_rate), (1_800, 50));
        assert!(parse(&["--share-ipv4-24", "0"]).is_err());
        assert!(parse(&["--share-ipv6-32", "101"]).is_err());
        let a = parse(&["--fee-rate", "60"]).unwrap();
        assert!(check_settings(&a).unwrap_err().contains("--max-fee-rate"));
    }
}
