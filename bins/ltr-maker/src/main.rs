//! `ltr-maker`: run a swap maker (docs/MAKER.md).
//!
//! ```text
//! ltr-maker example                     print an example configuration
//! ltr-maker init     --config maker.toml   make the maker's own seed (sealed, mode 0600)
//! ltr-maker identity --config maker.toml   the identity key hash for the maker list
//! ltr-maker eth-address --config maker.toml   the Ethereum inventory address (fund it)
//! ltr-maker run      --config maker.toml   serve quotes and run swaps
//! ltr-maker pause    --config maker.toml   kill switch on: no quotes, no new locks
//! ltr-maker resume   --config maker.toml   kill switch off
//! ```
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use clap::{Parser, Subcommand};
use ltr_maker::config::{Config, EXAMPLE, EXAMPLE_EVM};
use ltr_maker::funder::BitcoindFunder;
use ltr_maker::guard::{demo_guard, demo_guard_evm, pause, paused, resume};
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{App, serve, spawn_evm_stepper, spawn_stepper};
use ltr_maker::store::RedbStore;
use ltr_primitives::Network;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::rpc::BitcoindRpc;
use ltr_swap::clock::SystemClock;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::eth::engine::{EvmEngine, EvmEngineParts};
use ltr_swap::eth::keys::{EthKeys, MAKER_WALLET_INDEX, to_checksum};
use ltr_swap::eth::quorum::EthQuorum;
use ltr_swap::eth::rpc::{EthRpc, EthSource};
use ltr_swap::http::{JsonRpc, RpcAuth, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::lataris::{LatarisChain, NodeTreeRules};
use ltr_swap::net::BtcNetwork;
use ltr_swap::terms::key_hash;
use ltr_swap::{Result, SwapError};
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(name = "ltr-maker", version, about = "Lataris swap maker kit")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print an example configuration.
    Example,
    /// Make the maker's seed (a fresh one, used nowhere else).
    Init {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Print the identity key's hash (for `contrib/makers/<net>.json`).
    Identity {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Print the Ethereum inventory address (`m/44'/60'/7'/0/0` of the maker's seed).
    EthAddress {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Serve quotes and run swaps.
    Run {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Kill switch on.
    Pause {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Kill switch off.
    Resume {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
    },
}

fn load(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| SwapError::Config(format!("{}: {e}", path.display())))?;
    Config::from_toml(&text)
}

fn password(c: &Config) -> Result<Zeroizing<String>> {
    let p = std::fs::read_to_string(&c.passphrase_file)
        .map_err(|e| SwapError::Config(format!("{}: {e}", c.passphrase_file.display())))?;
    Ok(Zeroizing::new(p.trim_end_matches(['\r', '\n']).to_string()))
}

fn keys(c: &Config) -> Result<SwapKeys> {
    let networks = c.networks()?;
    let bytes = std::fs::read(&c.seed_file)
        .map_err(|e| SwapError::Config(format!("{}: {e}", c.seed_file.display())))?;
    let secrets =
        ltr_wallet::file::open_checked(&bytes, &password(c)?, networks.lataris != Network::Regtest)
            .map_err(|e| SwapError::Config(format!("the seed file: {e}")))?;
    let m = secrets
        .mnemonic()
        .map_err(|e| SwapError::Config(e.to_string()))?;
    SwapKeys::from_mnemonic(&m, &secrets.passphrase, networks)
}

fn init(c: &Config) -> Result<()> {
    if c.seed_file.exists() {
        return Err(SwapError::Config(format!(
            "{} exists: not overwriting a seed",
            c.seed_file.display()
        )));
    }
    let networks = c.networks()?;
    let m = ltr_wallet::Mnemonic::generate().map_err(|e| SwapError::Config(e.to_string()))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let secrets = ltr_wallet::file::Secrets::new(networks.lataris, &m, "", now);
    let sealed = ltr_wallet::file::seal(
        &secrets,
        &password(c)?,
        ltr_wallet::file::KdfParams::DEFAULT,
    )
    .map_err(|e| SwapError::Config(e.to_string()))?;
    ltr_wallet::perms::create_private_file(&c.seed_file)
        .map_err(|e| SwapError::Config(e.to_string()))?;
    std::fs::write(&c.seed_file, sealed).map_err(|e| SwapError::Config(e.to_string()))?;
    println!(
        "seed written to {} (mode 0600); back it up with swaps.redb",
        c.seed_file.display()
    );
    Ok(())
}

fn run(c: Config) -> Result<()> {
    let networks = c.networks()?;
    let keys = keys(&c)?;
    let http = UreqHttp::new(true);
    let btc = Arc::new(BitcoindRpc::new(
        &c.bitcoind.url,
        &c.bitcoind.credentials()?,
        networks.bitcoin,
        http.clone(),
    ));
    let chain = btc.chain()?;
    if BtcNetwork::from_core_chain(&chain) != Some(networks.bitcoin) {
        return Err(SwapError::Network(format!(
            "bitcoind is on {chain}, not {:?}",
            networks.bitcoin
        )));
    }
    // The maker's Lataris wallet: its seed's first receive key ([WAL-2] m/204'/coin'/0'/0'/0').
    let wallet_key = ltr_wallet::derive::derive_key(
        &*keys_seed(&c)?,
        &ltr_wallet::KeyPath::new(networks.lataris, ltr_wallet::KeyChain::Receive, 0),
    );
    let auth = match &c.latarisd.cookie {
        Some(p) => RpcAuth::Cookie(p.clone()),
        None => RpcAuth::Fixed(c.latarisd.credentials()?),
    };
    let rpc = JsonRpc::with_auth("latarisd", &c.latarisd.url, auth, http);
    let ltr = Arc::new(NodeLataris::new(rpc, networks.lataris, wallet_key, 2));
    if c.demo {
        demo_guard(&ltr.genesis(), &chain)?;
    }
    std::fs::create_dir_all(&c.data_dir).map_err(|e| SwapError::Config(e.to_string()))?;
    let store = Arc::new(RedbStore::open(&c.data_dir.join("swaps.redb"))?);
    let store_for_evm = store.clone();
    let ltr_for_evm: Arc<dyn LatarisChain> = ltr.clone();
    let kill = c.kill_switch.clone();
    let engine = Engine::new(EngineParts {
        keys,
        store,
        btc: Arc::new(BtcQuorum::own_node(btc.clone(), networks.bitcoin)),
        ltr,
        rules: Arc::new(NodeTreeRules),
        clock: Arc::new(SystemClock),
    })?
    .with_funder(Arc::new(BitcoindFunder::new(
        btc,
        networks.bitcoin,
        c.risk.btc_fee_reserve,
    )))
    .with_pause(Arc::new(move || paused(&kill)))
    .with_deadlines(c.risk.fund_by, c.risk.lock_by);
    let engine = Arc::new(engine);
    let _stepper = spawn_stepper(engine.clone(), c.step_secs);
    let evm = evm_engine(&c, ltr_for_evm, store_for_evm)?;
    let _evm_stepper = evm
        .as_ref()
        .map(|e| spawn_evm_stepper(e.clone(), c.step_secs));
    let listen = c.listen;
    let app = Arc::new(App {
        engine,
        evm,
        config: c,
        limiter: Mutex::new(RateLimiter::default()),
        clock: Arc::new(SystemClock),
    });
    let rt = tokio::runtime::Runtime::new().map_err(|e| SwapError::Config(e.to_string()))?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|e| SwapError::Config(e.to_string()))?;
        tracing::info!(%listen, "maker listening");
        serve(app, listener)
            .await
            .map_err(|e| SwapError::Config(e.to_string()))
    })
}

/// The engine of Ethereum pairs, when `[ethereum]` is configured: the maker's own node alone, or
/// several operators that must agree; the swap-index counter shared with the Bitcoin pairs.
fn evm_engine(
    c: &Config,
    ltr: Arc<dyn LatarisChain>,
    store: Arc<RedbStore>,
) -> Result<Option<Arc<EvmEngine>>> {
    let (Some(e), Some(deployment)) = (&c.ethereum, c.deployment()?) else {
        return Ok(None);
    };
    if c.demo {
        demo_guard_evm(e.chain_id)?;
    }
    let http = UreqHttp::new(true);
    let sources: Vec<Arc<dyn EthSource>> = e
        .rpc
        .iter()
        .enumerate()
        .map(|(i, url)| {
            Arc::new(EthRpc::new(&format!("ethereum {i}"), url, http.clone())) as Arc<dyn EthSource>
        })
        .collect();
    let quorum = match sources.as_slice() {
        [one] => EthQuorum::own_node(one.clone(), deployment),
        _ => EthQuorum::new(sources, deployment)?,
    }
    .with_from_block(e.from_block);
    let kill = c.kill_switch.clone();
    let engine = EvmEngine::new(EvmEngineParts {
        keys: keys(c)?,
        eth_keys: EthKeys::from_seed(&*keys_seed(c)?)?,
        counter: store.clone(),
        store,
        eth: Arc::new(quorum),
        ltr,
        rules: Arc::new(NodeTreeRules),
        clock: Arc::new(SystemClock),
    })?
    .with_pause(Arc::new(move || paused(&kill)))
    .with_deadlines(c.risk.fund_by, c.risk.lock_by);
    Ok(Some(Arc::new(engine)))
}

fn keys_seed(c: &Config) -> Result<Zeroizing<[u8; 64]>> {
    let bytes = std::fs::read(&c.seed_file).map_err(|e| SwapError::Config(e.to_string()))?;
    let net = c.networks()?.lataris;
    let secrets = ltr_wallet::file::open_checked(&bytes, &password(c)?, net != Network::Regtest)
        .map_err(|e| SwapError::Config(e.to_string()))?;
    let m = secrets
        .mnemonic()
        .map_err(|e| SwapError::Config(e.to_string()))?;
    Ok(m.to_seed(&secrets.passphrase))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let r = match cli.cmd {
        Cmd::Example => {
            print!("{EXAMPLE}{EXAMPLE_EVM}");
            Ok(())
        }
        Cmd::EthAddress { config } => load(&config).and_then(|c| {
            let k = EthKeys::from_seed(&*keys_seed(&c)?)?.key(MAKER_WALLET_INDEX)?;
            println!("{}", to_checksum(&k.address()));
            Ok(())
        }),
        Cmd::Init { config } => load(&config).and_then(|c| init(&c)),
        Cmd::Identity { config } => load(&config).and_then(|c| {
            let pk = keys(&c)?.maker_identity()?.public_key();
            println!("key_hash {}", hex::encode(key_hash(&pk)));
            Ok(())
        }),
        Cmd::Run { config } => load(&config).and_then(run),
        Cmd::Pause { config } => load(&config).and_then(|c| pause(&c.kill_switch)),
        Cmd::Resume { config } => load(&config).and_then(|c| resume(&c.kill_switch)),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ltr-maker: {e}");
            ExitCode::FAILURE
        }
    }
}
