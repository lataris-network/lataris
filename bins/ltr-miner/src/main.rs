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
use ltr_miner::miner::{self, MinerConfig, ROLL_AFTER};
use ltr_miner::pool::{self, PoolConfig};
use ltr_miner::search::Search;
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
    name = "ltr-miner",
    version,
    about = "Lataris miner: solo or pool, CPU (and GPU with the gpu feature)"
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
        required_unless_present_any = ["bench", "pool", "gpu_list", "gpu_bench", "gpu_verify"]
    )]
    address: Option<String>,
    /// Mine for a pool (Lataris pool protocol v1, docs/POOL.md) at host:port instead of a node.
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
    /// CPU worker threads (default: all CPUs; 0 with --gpu unless given).
    #[arg(long, short = 't')]
    threads: Option<usize>,
    /// Mine on every hardware Vulkan GPU too (needs the `gpu` feature).
    #[arg(long)]
    gpu: bool,
    /// Mine on this Vulkan device (repeatable; see --gpu-list).
    #[arg(long, value_name = "INDEX")]
    gpu_device: Vec<usize>,
    /// Nonces per GPU dispatch.
    #[arg(long, default_value_t = 1 << 24)]
    gpu_batch: u64,
    /// List the Vulkan devices and exit.
    #[arg(long)]
    gpu_list: bool,
    /// Measure each selected GPU (default: every hardware device) for this many seconds, then exit.
    #[arg(long, value_name = "SECONDS")]
    gpu_bench: Option<u64>,
    /// Compare each selected GPU with the CPU hasher on this many random headers (4,096
    /// nonces each), then exit.
    #[arg(long, value_name = "HEADERS")]
    gpu_verify: Option<u32>,
    /// Stop after this many accepted blocks (0: run until stopped).
    #[arg(long, default_value_t = 0)]
    blocks: u64,
    /// Coinbase tag.
    #[arg(long, default_value = "/ltr-miner/")]
    tag: String,
    /// Base data directory (default: ~/.lataris), to find the node's cookie.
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

/// Set `stop` on Ctrl-C or SIGTERM.
fn watch_signals(stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async {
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
        });
        stop.store(true, Ordering::Relaxed);
    });
}

#[cfg(feature = "gpu")]
fn gpu_indices(args: &Args) -> Vec<usize> {
    if args.gpu_device.is_empty() {
        ltr_miner::gpu::devices()
            .into_iter()
            .filter(|d| d.hardware)
            .map(|d| d.index)
            .collect()
    } else {
        args.gpu_device.clone()
    }
}

/// The GPU backends asked for. `Ok(None)`: a GPU-only command ran and the program should exit.
#[cfg(feature = "gpu")]
fn gpus(args: &Args) -> Result<Option<Vec<Box<dyn Search>>>, String> {
    use ltr_miner::gpu;
    if args.gpu_list {
        let devices = gpu::devices();
        if devices.is_empty() {
            println!("no Vulkan devices (is a Vulkan driver installed?)");
        }
        for d in devices {
            println!(
                "{}: {} [{}{}] driver {}",
                d.index,
                d.name,
                d.kind,
                if d.hardware {
                    ""
                } else {
                    ", software: not used by --gpu"
                },
                d.driver
            );
        }
        return Ok(None);
    }
    if let Some(secs) = args.gpu_bench {
        for i in gpu_indices(args) {
            match gpu::Gpu::open(i, args.gpu_batch).and_then(|mut g| {
                let name = g.name();
                gpu::bench(&mut g, secs).map(|r| (name, r))
            }) {
                Ok((name, rate)) => println!(
                    "gpu {i} {name}: {}H/s over {secs} s, batch {}",
                    miner::si(u128::from(rate)),
                    args.gpu_batch
                ),
                Err(e) => println!("gpu {i}: failed: {e}"),
            }
        }
        return Ok(None);
    }
    if let Some(headers) = args.gpu_verify {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| {
                u64::try_from(d.as_nanos() % u128::from(u64::MAX)).unwrap_or(1)
            });
        let mut failed = false;
        for i in gpu_indices(args) {
            match gpu::Gpu::open(i, args.gpu_batch).and_then(|mut g| {
                let name = g.name();
                gpu::verify_against_cpu(&mut g, headers, 4096, seed).map(|n| (name, n))
            }) {
                Ok((name, n)) => {
                    println!("gpu {i} {name}: {n} digests match the CPU (seed {seed})");
                }
                Err(e) => {
                    failed = true;
                    println!("gpu {i}: MISMATCH or failure: {e}");
                }
            }
        }
        return if failed {
            Err("GPU verification failed".into())
        } else {
            Ok(None)
        };
    }
    if !args.gpu && args.gpu_device.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut out: Vec<Box<dyn Search>> = Vec::new();
    for i in gpu_indices(args) {
        let g = gpu::Gpu::open(i, args.gpu_batch)?;
        tracing::info!(gpu = i, name = %g.name(), "GPU ready");
        out.push(Box::new(g));
    }
    if out.is_empty() {
        return Err("--gpu: no hardware Vulkan device found (see --gpu-list)".into());
    }
    Ok(Some(out))
}

#[cfg(not(feature = "gpu"))]
fn gpus(args: &Args) -> Result<Option<Vec<Box<dyn Search>>>, String> {
    if args.gpu
        || !args.gpu_device.is_empty()
        || args.gpu_list
        || args.gpu_bench.is_some()
        || args.gpu_verify.is_some()
    {
        return Err("this ltr-miner was built without GPU support (cargo feature `gpu`)".into());
    }
    Ok(Some(Vec::new()))
}

fn run(args: &Args) -> Result<(), String> {
    let Some(gpus) = gpus(args)? else {
        return Ok(());
    };
    let threads = match args.threads {
        Some(t) => t,
        None if !gpus.is_empty() => 0,
        None => std::thread::available_parallelism().map_or(1, usize::from),
    };
    if let Some(secs) = args.bench {
        let threads = threads.max(1);
        let rate = ltr_miner::bench(threads, secs);
        println!(
            "{threads} threads: {}H/s ({}H/s per thread)",
            miner::si(u128::from(rate)),
            miner::si(u128::from(rate) / threads as u128)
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
        };
        let stop = Arc::new(AtomicBool::new(false));
        watch_signals(Arc::clone(&stop));
        let s = pool::run(&config, gpus, &stop)?;
        println!(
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
        );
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
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".lataris")))
            .ok_or("no --datadir given and HOME is not set")?;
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
    };
    let stop = Arc::new(AtomicBool::new(false));
    watch_signals(Arc::clone(&stop));
    let s = miner::run_with(&Arc::new(client), &config, gpus, &stop);
    println!(
        "found {} accepted {} rejected {} | {} hashes in {}.{:03} s = {}H/s | extranonce rolls {}",
        s.found,
        s.accepted,
        s.rejected,
        miner::si(u128::from(s.hashes)),
        s.elapsed_ms / 1000,
        s.elapsed_ms % 1000,
        miner::si(u128::from(s.hashrate())),
        s.rolls
    );
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    init_logging(&args);
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ltr-miner: {e}");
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
