//! `ltr-miner` command line.
#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line tool reports on stdout and stderr"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::Parser;
use ltr_miner::hasher::Mode;
use ltr_miner::miner::{self, MinerConfig, ROLL_AFTER};
use ltr_miner::output::Lines;
use ltr_miner::pool::{self, PoolConfig};
use ltr_primitives::{Address, Network};
use ltr_rpc::client::Client;
use tracing_subscriber::EnvFilter;

#[cfg(any(windows, test))]
mod guided;

/// Longer than the node's 60 s long-poll.
const RPC_TIMEOUT: Duration = Duration::from_secs(90);

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

#[derive(Parser, Debug)]
#[command(
    name = "ltr-miner",
    version,
    about = "Lataris miner: RandomX-LTR on the CPU, solo or pool"
)]
#[allow(clippy::struct_excessive_bools, reason = "command-line flags")]
struct Args {
    /// Network: main, testnet or regtest (devnet is the same network as testnet).
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    /// Address that receives the block rewards (solo mining).
    #[arg(
        long,
        env = "LTR_MINER_ADDRESS",
        required_unless_present_any = ["bench", "pool"]
    )]
    address: Option<String>,
    /// Mine for a pool (Lataris pool protocol v2, docs/POOL.md) at host:port instead of a node.
    #[arg(long, value_name = "HOST:PORT", requires = "user")]
    pool: Option<String>,
    /// Pool mode: the payout address the pool credits.
    #[arg(long, value_name = "ADDRESS", requires = "pool")]
    user: Option<String>,
    /// Pool mode: a worker name.
    #[arg(long, default_value = "", requires = "pool")]
    worker: String,
    /// Pool mode: stop after this many accepted shares (0: run until stopped).
    #[arg(long, default_value_t = 0, requires = "pool")]
    shares: u64,
    /// Worker threads (default: all CPUs).
    #[arg(long, short = 't')]
    threads: Option<usize>,
    /// fast: the 2,080 MiB dataset (about 2.1 GB of memory, the quick way to mine); light: the
    /// 256 MiB cache only (about 8 to 15 times slower); auto: fast when 3 GiB of memory is free.
    #[arg(long, default_value = "auto")]
    mode: Mode,
    /// Ask for large pages for the dataset and scratchpads (faster where the system grants them;
    /// falls back quietly).
    #[arg(long)]
    large_pages: bool,
    /// Stop after this many accepted blocks (0: run until stopped).
    #[arg(long, default_value_t = 0)]
    blocks: u64,
    /// Coinbase tag.
    #[arg(long, default_value = "/ltr-miner/")]
    tag: String,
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
    /// Log the hash rate every this many seconds.
    #[arg(long, default_value_t = 30)]
    stats_secs: u64,
    /// Measure the hash rate for this many seconds without a node, then exit.
    #[arg(long, value_name = "SECONDS")]
    bench: Option<u64>,
    /// Log filter.
    #[arg(long, env = "LTR_LOG", default_value = "info")]
    log: String,
    /// Log as JSON lines.
    #[arg(long)]
    log_json: bool,
}

/// How long the end of the program waits for its last lines to be written.
const LAST_LINES: Duration = Duration::from_secs(2);

/// Print the run's result as the program's last line.
fn print_last(line: &str) {
    Lines::new(std::io::stdout()).finish(line, LAST_LINES);
}

/// The log, on standard error, written so that it never holds up mining ([`Lines`]).
fn init_logging(args: &Args) -> Lines {
    let log = Lines::new(std::io::stderr());
    let writer = log.clone();
    let filter = EnvFilter::try_new(&args.log).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(move || writer.clone())
        // Colours only on a terminal: not in log files or `docker logs`.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()));
    if args.log_json {
        builder.json().init();
    } else {
        builder.init();
    }
    log
}

/// Set `stop` when the program is asked to stop (Ctrl-C, SIGTERM; on Windows also Ctrl-Break, the
/// console closing and the system shutting down).
fn watch_signals(stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(ltr_rpc::shutdown::signal());
        stop.store(true, Ordering::Relaxed);
    });
}

fn run(args: &Args) -> Result<(), String> {
    let threads = args
        .threads
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from))
        .max(1);
    if let Some(secs) = args.bench {
        let b = ltr_miner::bench(threads, secs, args.mode, args.large_pages)?;
        println!(
            "{threads} threads, {} mode ({} ms to prepare): {}H/s ({}H/s per thread)",
            if b.fast { "fast" } else { "light" },
            b.prepare_ms,
            miner::si(u128::from(b.rate)),
            miner::si(u128::from(b.rate) / threads as u128)
        );
        return Ok(());
    }
    if let Some(pool_addr) = &args.pool {
        let user = args
            .user
            .as_deref()
            .ok_or("--user is required with --pool")?;
        let user = Address::parse_for(user, args.network)
            .map_err(|e| format!("invalid --user: {e}"))?
            .to_string();
        let config = PoolConfig {
            pool: pool_addr.clone(),
            user,
            worker: args.worker.clone(),
            threads,
            max_shares: args.shares,
            stats_every: Duration::from_secs(args.stats_secs.max(1)),
            roll_after: ROLL_AFTER,
            mode: args.mode,
            large_pages: args.large_pages,
        };
        let stop = Arc::new(AtomicBool::new(false));
        watch_signals(Arc::clone(&stop));
        let s = pool::run(&config, &stop)?;
        print_last(&format!(
            "pool: sent {} accepted {} rejected {} blocks {} | {} hashes in {}.{:03} s = {}H/s | connections {}",
            s.sent,
            s.accepted,
            s.rejected,
            s.blocks,
            miner::si(u128::from(s.hashes)),
            s.elapsed_ms / 1000,
            s.elapsed_ms % 1000,
            miner::si(u128::from(s.hashrate())),
            s.connections
        ));
        return Ok(());
    }
    let address = args.address.as_deref().ok_or("--address is required")?;
    let payee = Address::parse_for(address, args.network)
        .map_err(|e| format!("invalid --address: {e}"))?
        .lock();
    let node_url = args
        .node_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/", args.network.default_rpc_port()));
    let client = if let (Some(u), Some(p)) = (&args.node_rpcuser, &args.node_rpcpassword) {
        Client::with_user(&node_url, u, p, RPC_TIMEOUT)
    } else {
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
        Client::with_cookie(&node_url, &cookie, RPC_TIMEOUT)
    };
    let config = MinerConfig {
        threads,
        payee,
        tag: args.tag.as_bytes().to_vec(),
        max_blocks: args.blocks,
        stats_every: Duration::from_secs(args.stats_secs.max(1)),
        roll_after: ROLL_AFTER,
        mode: args.mode,
        large_pages: args.large_pages,
    };
    let stop = Arc::new(AtomicBool::new(false));
    watch_signals(Arc::clone(&stop));
    let s = miner::run(&Arc::new(client), &config, &stop)?;
    print_last(&format!(
        "found {} accepted {} rejected {} | {} hashes in {}.{:03} s = {}H/s | extranonce rolls {}",
        s.found,
        s.accepted,
        s.rejected,
        miner::si(u128::from(s.hashes)),
        s.elapsed_ms / 1000,
        s.elapsed_ms % 1000,
        miner::si(u128::from(s.hashrate())),
        s.rolls
    ));
    Ok(())
}

/// Opened from File Explorer: no arguments, no address in the environment, and a console window of
/// its own, which closes when the program exits.
#[cfg(windows)]
fn opened_from_explorer() -> bool {
    std::env::args_os().len() == 1
        && std::env::var_os("LTR_MINER_ADDRESS").is_none()
        && ltr_windows::process::console_is_own()
}

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    if opened_from_explorer() {
        return guided::run();
    }
    let args = Args::parse();
    let log = init_logging(&args);
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            log.finish(&format!("ltr-miner: {e}"), LAST_LINES);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testnet_is_accepted_wherever_devnet_is() {
        assert_eq!(parse_network("testnet"), Ok(Network::Devnet));
        assert_eq!(parse_network("devnet"), Ok(Network::Devnet));
        let e = parse_network("tesnet").unwrap_err();
        assert!(e.contains("main, testnet or regtest"), "{e}");
    }
}
