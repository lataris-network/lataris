//! `ltr-pool` command line.
#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line tool reports on stdout and stderr"
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use ltr_pool::job::MAX_TAG_LEN;
use ltr_pool::ledger::{BlockEntry, BlockStatus, Ledger, balances, block_status};
use ltr_pool::metrics::Metrics;
use ltr_pool::payout::{self, Mode, NoWallet, PayWallet, Payer, PayoutConfig};
use ltr_pool::payout_wallet::RpcWallet;
use ltr_pool::server::{Pool, PoolConfig, spawn_template_poller};
use ltr_pool::share::work_of;
use ltr_pool::vardiff::VarDiffConfig;
use ltr_primitives::{Address, Network};
use ltr_rpc::client::Client;
use tracing_subscriber::EnvFilter;

/// Longer than the node's 60 s long-poll.
const RPC_TIMEOUT: Duration = Duration::from_secs(90);

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

#[derive(Parser, Debug)]
#[command(
    name = "ltr-pool",
    version,
    about = "Lataris reference mining pool (Lataris pool protocol v1, PPLNS)"
)]
#[allow(clippy::struct_excessive_bools, reason = "command-line flags")]
struct Args {
    /// Network: main, testnet or regtest (devnet is the same network as testnet).
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    /// The pool's address: every block pays it; the pool owes miners from there.
    #[arg(long, env = "LTR_POOL_ADDRESS", required_unless_present = "balances")]
    address: Option<String>,
    /// Miner port (default: 0.0.0.0:<47350 main, 47450 testnet, 47550 regtest>).
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Prometheus metrics, `/stats` (JSON) and a dashboard page (`/`), loopback addresses only
    /// (default: 127.0.0.1:<miner port + 1>); "off" to disable.
    #[arg(long)]
    metrics: Option<String>,
    /// Show worker names (as miners send them) in `/stats` and on the dashboard. Off by default;
    /// miners' addresses are never shown.
    #[arg(long)]
    stats_worker_names: bool,
    /// PPLNS ledger file (JSON lines).
    #[arg(long, env = "LTR_POOL_LEDGER")]
    ledger: PathBuf,
    /// Print what the ledger owes each address and exit: blocks are checked against the node
    /// (active chain, coinbase maturity) and totalled as payable, immature or orphaned.
    #[arg(long)]
    balances: bool,
    /// With --balances: do not ask the node; print one total over every recorded block,
    /// marked unchecked.
    #[arg(long, requires = "balances")]
    unchecked: bool,
    /// Run the automatic payouts and nothing else (docs/POOL.md §8.4): no miner port, no metrics.
    /// The pool that miners reach never pays and never holds the wallet's login; this process,
    /// run as a user of its own, does.
    #[arg(long, conflicts_with_all = ["listen", "metrics", "balances", "stats_worker_names"])]
    payouts_only: bool,
    /// Pool fee, basis points (100 = 1%).
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=10_000))]
    fee_bps: u32,
    /// PPLNS window, in multiples of the block's work.
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=1000))]
    window_factor: u64,
    /// Coinbase tag (at most 88 bytes).
    #[arg(long, default_value = "/ltr-pool/")]
    tag: String,
    /// Wanted seconds between one miner's shares (vardiff).
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..=600))]
    share_secs: u64,
    /// Starting share work (expected RandomX hashes per share).
    #[arg(long, default_value_t = 1 << 14)]
    start_work: u64,
    /// Easiest share work.
    #[arg(long, default_value_t = 1 << 10)]
    min_work: u64,
    /// Most miner connections.
    #[arg(long, default_value_t = 1024)]
    max_connections: usize,
    /// Most miner connections per IPv4 address or IPv6 /64 (each share costs the pool a RandomX hash).
    #[arg(long, default_value_t = 4)]
    max_per_ip: usize,
    /// Most miner connections per IPv4 /24 or IPv6 /48.
    #[arg(long, default_value_t = 64)]
    max_per_subnet: usize,
    #[cfg_attr(
        unix,
        doc = " Base data directory (default: ~/.lataris), to find the node's cookie."
    )]
    #[cfg_attr(
        windows,
        doc = r" Base data directory (default: %LOCALAPPDATA%\Lataris), to find the node's cookie."
    )]
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Automatic payouts (docs/POOL.md §8.4), with --payouts-only: `off` (the default), `dry-run`
    /// (work out each batch and record it in the payout journal, send nothing) or `on`. Paying
    /// needs the pool's own wallet service (--payout-wallet-*).
    #[arg(long, env = "LTR_POOL_AUTO_PAYOUT", default_value = "off")]
    auto_payout: Mode,
    /// An address is paid once it is owed at least this much (base units; 1 LTR = 100000000).
    #[arg(long, default_value_t = 1_000_000_000)]
    payout_threshold: u64,
    /// One payout transaction pays at most this much in all (base units).
    #[arg(long, default_value_t = 100_000_000_000)]
    payout_batch_cap: u64,
    /// One payout transaction pays at most this many addresses.
    #[arg(long, default_value_t = 50)]
    payout_max_outputs: usize,
    /// Payouts add up to at most this much in any 24 hours (base units).
    #[arg(long, default_value_t = 1_000_000_000_000)]
    payout_daily_limit: u64,
    /// Seconds between payout rounds.
    #[arg(long, default_value_t = 600, value_parser = clap::value_parser!(u64).range(10..))]
    payout_interval_secs: u64,
    /// The payout journal (default: `payouts.jsonl` beside the ledger).
    #[arg(long)]
    payout_journal: Option<PathBuf>,
    /// While this file exists nothing is paid (default: `payouts.stop` beside the ledger).
    #[arg(long)]
    payout_kill_file: Option<PathBuf>,
    /// The pool's wallet service (default: `http://127.0.0.1:<the network's RPC port + 2>/`).
    #[arg(long, env = "LTR_POOL_WALLET_URL")]
    payout_wallet_url: Option<String>,
    /// The wallet service's cookie file (`user:password`).
    #[arg(long, env = "LTR_POOL_WALLET_COOKIE")]
    payout_wallet_cookie: Option<PathBuf>,
    /// A file holding the pool wallet's password, to unlock it for each batch.
    #[arg(long, env = "LTR_POOL_WALLET_PASSWORD_FILE")]
    payout_wallet_password_file: Option<PathBuf>,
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

fn client(args: &Args) -> Result<Client, String> {
    let url = args
        .node_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/", args.network.default_rpc_port()));
    if let (Some(u), Some(p)) = (&args.node_rpcuser, &args.node_rpcpassword) {
        return Ok(Client::with_user(&url, u, p, RPC_TIMEOUT));
    }
    let datadir = args
        .datadir
        .clone()
        .or_else(ltr_rpc::datadir::default_datadir)
        .ok_or(ltr_rpc::datadir::NO_DATADIR)?;
    let cookie = args.node_cookie.clone().unwrap_or_else(|| {
        datadir
            .join(args.network.name())
            .join(ltr_rpc::auth::COOKIE_FILE)
    });
    Ok(Client::with_cookie(&url, &cookie, RPC_TIMEOUT))
}

/// The payer the settings describe: its journal and kill file beside the ledger unless named, and
/// the pool's wallet service when it is to pay (a dry run needs none).
fn payer(
    args: &Args,
    pool_address: &str,
    node: Client,
) -> Result<Payer<Client, Box<dyn PayWallet + Send>>, String> {
    let beside = |name: &str| {
        args.ledger
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(name)
    };
    let cfg = PayoutConfig {
        mode: args.auto_payout,
        pool_address: pool_address.to_owned(),
        threshold: args.payout_threshold,
        batch_cap: args.payout_batch_cap,
        max_outputs: args.payout_max_outputs,
        daily_limit: args.payout_daily_limit,
        maturity: ltr_consensus::params(args.network).coinbase_maturity,
        kill_file: args
            .payout_kill_file
            .clone()
            .unwrap_or_else(|| beside("payouts.stop")),
    };
    let wallet: Box<dyn PayWallet + Send> = if args.auto_payout == Mode::On {
        let cookie = args
            .payout_wallet_cookie
            .as_ref()
            .ok_or("--auto-payout on needs --payout-wallet-cookie")?;
        let pw_file = args
            .payout_wallet_password_file
            .as_ref()
            .ok_or("--auto-payout on needs --payout-wallet-password-file")?;
        let password = std::fs::read_to_string(pw_file)
            .map_err(|e| format!("cannot read {}: {e}", pw_file.display()))?;
        let url = args.payout_wallet_url.clone().unwrap_or_else(|| {
            format!(
                "http://127.0.0.1:{}/",
                args.network.default_rpc_port().saturating_add(2)
            )
        });
        Box::new(RpcWallet::new(
            Client::with_cookie(&url, cookie, RpcWallet::TIMEOUT),
            zeroize::Zeroizing::new(password.trim_end_matches(['\r', '\n']).to_owned()),
        ))
    } else {
        Box::new(NoWallet)
    };
    let journal = args
        .payout_journal
        .clone()
        .unwrap_or_else(|| beside("payouts.jsonl"));
    Payer::new(cfg, &journal, node, wallet)
}

/// Run payout rounds until the process ends. Each round reads the ledger afresh (the pool
/// appends to it and compacts it by renaming), so it never holds the pool up.
async fn pay_loop(
    mut payer: Payer<Client, Box<dyn PayWallet + Send>>,
    ledger: PathBuf,
    interval: Duration,
) {
    tracing::info!(secs = interval.as_secs(), "automatic payouts: rounds begin");
    loop {
        tokio::time::sleep(interval).await;
        let path = ledger.clone();
        let done = tokio::task::spawn_blocking(move || {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let result = Ledger::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|l| payer.round(l.blocks(), now));
            (payer, result)
        })
        .await;
        match done {
            Ok((p, result)) => {
                payer = p;
                match result {
                    Ok(payout::Round::Paid(id, outputs)) => tracing::info!(
                        batch = id,
                        addresses = outputs.len(),
                        units = outputs.values().sum::<u64>(),
                        "payout batch signed and sent"
                    ),
                    Ok(payout::Round::DryRun(plan)) => tracing::info!(
                        addresses = plan.len(),
                        units = plan.values().sum::<u64>(),
                        "payout dry run: this batch would be paid (see the journal)"
                    ),
                    Ok(payout::Round::Killed) => {
                        tracing::warn!("payouts are stopped: the kill file exists");
                    }
                    Ok(payout::Round::Settled(id, state)) => {
                        tracing::info!(batch = id, ?state, "payout batch settled");
                    }
                    Ok(_) => {}
                    Err(e) => tracing::error!(error = %e, "payout round failed"),
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "the payout task stopped");
                return;
            }
        }
    }
}

fn print_totals<'a>(blocks: impl IntoIterator<Item = &'a BlockEntry>) {
    for (address, units) in balances(blocks) {
        println!("  {address} {units}");
    }
}

fn print_balances(args: &Args) -> Result<(), String> {
    let ledger = Ledger::read(&args.ledger).map_err(|e| e.to_string())?;
    let blocks = ledger.blocks();
    println!(
        "{} blocks recorded; amounts in base units (1 LTR = 100000000)",
        blocks.len()
    );
    println!(
        "Payments are not recorded in the ledger: subtract what you already paid (docs/POOL.md §8.3)."
    );
    if args.unchecked {
        println!(
            "UNCHECKED against the chain: orphaned and immature blocks are included. Do not pay from these totals."
        );
        print_totals(blocks);
        return Ok(());
    }
    let node = client(args)?;
    let failed = |e: String| {
        format!(
            "cannot check the blocks against the node at {}: {e} (start the node, or add --unchecked)",
            node.url()
        )
    };
    let tip = node
        .call("getblockcount", &[])
        .map_err(|e| failed(e.to_string()))?
        .as_u64()
        .and_then(|h| u32::try_from(h).ok())
        .ok_or_else(|| failed("getblockcount: not a height".into()))?;
    let maturity = ltr_consensus::params(args.network).coinbase_maturity;
    let mut by_status: Vec<(BlockStatus, &BlockEntry)> = Vec::with_capacity(blocks.len());
    for b in blocks {
        let active = if b.height <= tip {
            let h = node
                .call("getblockhash", &[serde_json::json!(b.height)])
                .map_err(|e| failed(e.to_string()))?;
            Some(
                h.as_str()
                    .ok_or_else(|| failed("getblockhash: not a hash".into()))?
                    .to_owned(),
            )
        } else {
            None
        };
        by_status.push((block_status(b, active.as_deref(), tip, maturity), b));
    }
    let of = |want: BlockStatus| {
        by_status
            .iter()
            .filter(move |(s, _)| *s == want)
            .map(|(_, b)| *b)
    };
    println!("node tip {tip}; coinbase maturity {maturity} blocks");
    println!(
        "payable (in the active chain, coinbase mature): {} blocks",
        of(BlockStatus::Mature).count()
    );
    print_totals(of(BlockStatus::Mature));
    println!(
        "immature (in the active chain, coinbase not yet spendable; do not pay yet): {} blocks",
        of(BlockStatus::Immature).count()
    );
    print_totals(of(BlockStatus::Immature));
    println!(
        "orphaned (no longer in the active chain; the pool was never paid for these): {} blocks",
        of(BlockStatus::Orphaned).count()
    );
    for b in of(BlockStatus::Orphaned) {
        println!("  height {} {}", b.height, b.hash);
    }
    Ok(())
}

/// Which process this is, and whether the options fit it. The pool that miners reach (internet
/// facing) neither pays nor is given the wallet's login: code run in it could otherwise pay past
/// the caps. `--payouts-only`, a process with no listener, does both.
fn check_role(args: &Args) -> Result<(), String> {
    if args.balances {
        return Ok(());
    }
    if args.payouts_only {
        if args.auto_payout == Mode::Off {
            return Err("--payouts-only needs --auto-payout dry-run or on".into());
        }
        return Ok(());
    }
    if args.auto_payout != Mode::Off {
        return Err(
            "automatic payouts run in a process of their own, with no listener: ltr-pool \
             --payouts-only (docs/POOL.md §8.4); the pool that miners reach never pays"
                .into(),
        );
    }
    if args.payout_wallet_cookie.is_some()
        || args.payout_wallet_password_file.is_some()
        || args.payout_wallet_url.is_some()
    {
        return Err(
            "the wallet's login is for ltr-pool --payouts-only alone (docs/POOL.md §8.4): give the \
             pool that miners reach no --payout-wallet-* option"
                .into(),
        );
    }
    Ok(())
}

/// `--payouts-only`: payout rounds until the process is told to stop; nothing listens.
async fn run_payouts(args: &Args, pool_address: &str) -> Result<(), String> {
    let p = payer(args, pool_address, client(args)?)?;
    tracing::info!(
        mode = ?args.auto_payout,
        "payouts only: no miner port, no metrics"
    );
    tokio::select! {
        () = pay_loop(p, args.ledger.clone(), Duration::from_secs(args.payout_interval_secs)) => {
            Err("the payout rounds stopped".into())
        }
        () = ltr_rpc::shutdown::signal() => Ok(()),
    }
}

async fn run(args: Args) -> Result<(), String> {
    if args.balances {
        return print_balances(&args);
    }
    check_role(&args)?;
    let address = args.address.as_deref().ok_or("--address is required")?;
    let address =
        Address::parse_for(address, args.network).map_err(|e| format!("invalid --address: {e}"))?;
    if args.payouts_only {
        return run_payouts(&args, &address.to_string()).await;
    }
    if args.tag.len() > MAX_TAG_LEN {
        return Err(format!("--tag is longer than {MAX_TAG_LEN} bytes"));
    }
    let listen = args
        .listen
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], ltr_pool::default_port(args.network))));
    let metrics_addr: Option<SocketAddr> = match args.metrics.as_deref() {
        Some("off") => None,
        Some(a) => Some(
            a.parse()
                .map_err(|_| format!("bad --metrics address '{a}'"))?,
        ),
        None => Some(SocketAddr::from((
            [127, 0, 0, 1],
            listen.port().saturating_add(1),
        ))),
    };
    if let Some(m) = metrics_addr
        && !m.ip().is_loopback()
    {
        return Err(format!("--metrics {m} is not a loopback address"));
    }
    let mut cfg = PoolConfig::new(address, args.network);
    cfg.fee_bps = args.fee_bps;
    cfg.window_factor = args.window_factor;
    cfg.vardiff = VarDiffConfig {
        share_secs: args.share_secs,
        min_work: args.min_work.max(1),
        start_work: args.start_work.max(1),
        ..VarDiffConfig::default()
    };
    cfg.max_connections = args.max_connections;
    cfg.max_per_ip = args.max_per_ip;
    cfg.max_per_subnet = args.max_per_subnet;

    let node = Arc::new(client(&args)?);
    let metrics = Arc::new(Metrics::default());
    let mut templates = spawn_template_poller(
        Arc::clone(&node),
        args.network,
        address.lock(),
        args.tag.as_bytes().to_vec(),
        Arc::clone(&metrics),
    )
    .map_err(|e| format!("cannot start the template poller: {e}"))?;
    // The PPLNS window depends on the block target: open (and compact) the ledger once the
    // first template has arrived.
    tracing::info!(node = node.url(), "waiting for the first block template");
    let first = tokio::select! {
        r = templates.wait_for(Option::is_some) => r.ok().and_then(|t| t.clone()),
        () = ltr_rpc::shutdown::signal() => return Ok(()),
    };
    let first = first.ok_or("the template poller stopped")?;
    let window = work_of(first.target).saturating_mul(u128::from(args.window_factor));
    let path = args.ledger.clone();
    let ledger = tokio::task::spawn_blocking(move || Ledger::open(&path, window))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let pool = Pool::new(cfg, templates, node, ledger, Arc::clone(&metrics))
        .map_err(|e| format!("cannot start the ledger thread: {e}"))?;
    let stats_pool = Arc::clone(&pool);
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    tracing::info!(%listen, network = args.network.name(), pool = %address, "pool listening");
    if let Some(m) = metrics_addr {
        let l = tokio::net::TcpListener::bind(m)
            .await
            .map_err(|e| format!("cannot listen on {m}: {e}"))?;
        tracing::info!(metrics = %m, "metrics, /stats and the dashboard listening");
        let metrics = Arc::clone(&metrics);
        let names = args.stats_worker_names;
        tokio::spawn(async move {
            let served =
                ltr_pool::stats::serve(l, metrics, Some(stats_pool), names, std::future::pending());
            if let Err(e) = served.await {
                tracing::error!(error = %e, "metrics server stopped");
            }
        });
    }
    Arc::clone(&pool)
        .serve(listener, ltr_rpc::shutdown::signal())
        .await;
    // The shares of the current ledger period are written before the process ends.
    pool.flush_ledger().await;
    tracing::info!("pool stopped");
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    init_logging(&args);
    // [POW-4]: shares are checked with RandomX-LTR; one cache follows the chain's key.
    if let Err(other) = ltr_randomx::RandomxEngine::install(2) {
        eprintln!("ltr-pool: another proof-of-work engine is installed: {other}");
        return std::process::ExitCode::FAILURE;
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ltr-pool: cannot start the runtime: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let result = rt.block_on(run(args));
    // The template poller may sit in a 60 s long-poll: do not wait for it.
    rt.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ltr-pool: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(extra: &[&str]) -> Result<Args, clap::Error> {
        let base = [
            "ltr-pool",
            "--address",
            "tlt1qexample",
            "--ledger",
            "/x/ledger.jsonl",
        ];
        Args::try_parse_from(base.iter().chain(extra))
    }

    #[test]
    fn the_pool_that_miners_reach_never_holds_the_wallet() {
        // The internet-facing pool neither pays nor reads the wallet's login: that is the payer's,
        // a process of its own with no listener.
        let wallet = [
            "--payout-wallet-cookie",
            "/x/cookie",
            "--payout-wallet-password-file",
            "/x/pw",
        ];
        for extra in [
            &["--auto-payout", "on"][..],
            &["--auto-payout", "dry-run"],
            &wallet[..2],
            &wallet[2..],
        ] {
            let e = check_role(&parse(extra).unwrap()).unwrap_err();
            assert!(e.contains("--payouts-only"), "{extra:?}: {e}");
        }
        assert_eq!(check_role(&parse(&[]).unwrap()), Ok(()));
        // The payer: payouts on, the wallet's login, and nothing that listens.
        let payer: Vec<&str> = ["--payouts-only", "--auto-payout", "on"]
            .into_iter()
            .chain(wallet)
            .collect();
        assert_eq!(check_role(&parse(&payer).unwrap()), Ok(()));
        let e = check_role(&parse(&["--payouts-only"]).unwrap()).unwrap_err();
        assert!(e.contains("--auto-payout"), "{e}");
        for listens in [
            &["--listen", "0.0.0.0:47450"][..],
            &["--metrics", "127.0.0.1:47451"],
        ] {
            let args: Vec<&str> = payer
                .iter()
                .copied()
                .chain(listens.iter().copied())
                .collect();
            assert!(parse(&args).is_err(), "{listens:?}");
        }
    }

    #[test]
    fn testnet_is_accepted_wherever_devnet_is() {
        assert_eq!(parse_network("testnet"), Ok(Network::Devnet));
        assert_eq!(parse_network("devnet"), Ok(Network::Devnet));
        let e = parse_network("tesnet").unwrap_err();
        assert!(e.contains("main, testnet or regtest"), "{e}");
    }
}
