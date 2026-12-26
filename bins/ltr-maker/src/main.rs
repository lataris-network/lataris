//! `ltr-maker`: run a swap maker (docs/MAKER.md).
//!
//! ```text
//! ltr-maker example                     print an example configuration
//! ltr-maker init     --config maker.toml [--words-file F]   make the maker's own seed (sealed, mode 0600)
//! ltr-maker identity --config maker.toml   the identity key hash for the maker list
//! ltr-maker eth-address --config maker.toml   the Ethereum inventory address (fund it)
//! ltr-maker eth-gas  --config maker.toml [--return]   where the gas of claims and refunds lies
//! ltr-maker swaps    --config maker.toml   the open swaps with their state and notes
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
use ltr_maker::gas::{Gas, eth};
use ltr_maker::guard::{demo_guard, demo_guard_evm, pause, paused, resume};
use ltr_maker::risk::RateLimiter;
use ltr_maker::server::{
    App, beat, serve, spawn_beats, spawn_evm_stepper, spawn_stepper, wait_for_bitcoind,
};
use ltr_maker::store::{ClientBook, RedbStore, read_swaps};
use ltr_maker::swaps::open_swaps;
use ltr_primitives::Network;
use ltr_swap::btc::quorum::BtcQuorum;
use ltr_swap::btc::rpc::BitcoindRpc;
use ltr_swap::clock::SystemClock;
use ltr_swap::engine::{Engine, EngineParts};
use ltr_swap::eth::engine::{EvmEngine, EvmEngineParts};
use ltr_swap::eth::keys::{EthKeys, MAKER_WALLET_INDEX, operator_index, to_checksum};
use ltr_swap::eth::patience::Patient;
use ltr_swap::eth::quorum::EthQuorum;
use ltr_swap::eth::rpc::{EthRpc, EthSource};
use ltr_swap::http::{JsonRpc, UreqHttp};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::node::NodeLataris;
use ltr_swap::lataris::{LatarisChain, NodeTreeRules};
use ltr_swap::rounds::RoundBook;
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
        /// Also write the 24 recovery words to this new file (mode 0600, JSON like the wallet
        /// service's `revealmnemonic`), for the operator to copy offline and then shred
        /// (`contrib/deploy/provision.sh` does this on the demo maker's machine). Never overwritten.
        #[arg(long)]
        words_file: Option<PathBuf>,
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
    /// Print each operator's address, which claims and refunds go out from, with the ETH it holds
    /// (while the service is stopped).
    EthGas {
        /// The configuration file.
        #[arg(long)]
        config: PathBuf,
        /// Send what they hold back to the inventory address (only while no swap is open).
        #[arg(long = "return")]
        back: bool,
    },
    /// Print the open swaps with their state and notes, changing nothing (while the service is
    /// stopped).
    Swaps {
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

fn init(c: &Config, words_file: Option<&Path>) -> Result<()> {
    if c.seed_file.exists() {
        return Err(SwapError::Config(format!(
            "{} exists: not overwriting a seed",
            c.seed_file.display()
        )));
    }
    if let Some(w) = words_file
        && w.exists()
    {
        return Err(SwapError::Config(format!(
            "{} exists: it may hold the only copy of earlier words, not overwriting it",
            w.display()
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
    if let Some(w) = words_file {
        ltr_wallet::perms::create_private_file(w).map_err(|e| SwapError::Config(e.to_string()))?;
        let body = format!(
            "{{\"mnemonic\": \"{}\", \"passphrase\": \"\"}}\n",
            m.phrase()
        );
        std::fs::write(w, body).map_err(|e| SwapError::Config(e.to_string()))?;
    }
    println!(
        "seed written to {} (mode 0600); back it up with swaps.redb",
        c.seed_file.display()
    );
    Ok(())
}

/// The maker's Lataris wallet in its node: its seed's first receive key
/// ([WAL-2] m/204'/coin'/0'/0'/0').
fn lataris(c: &Config) -> Result<Arc<NodeLataris>> {
    let network = c.networks()?.lataris;
    let wallet_key = ltr_wallet::derive::derive_key(
        &*keys_seed(c)?,
        &ltr_wallet::KeyPath::new(network, ltr_wallet::KeyChain::Receive, 0),
    );
    let auth = c.latarisd.credentials()?;
    let rpc = JsonRpc::with_auth("latarisd", &c.latarisd.url, auth, UreqHttp::new(true));
    Ok(Arc::new(NodeLataris::new(rpc, network, wallet_key, 2)))
}

fn run(c: Config) -> Result<()> {
    if let Err(e) = c.independent_ethereum() {
        tracing::error!(
            "no Ethereum pair is quoted, accepted or locked until ethereum.rpc is changed: {e}"
        );
    }
    let networks = c.networks()?;
    let keys = keys(&c)?;
    let btc = Arc::new(BitcoindRpc::with_auth(
        &c.bitcoind.url,
        c.bitcoind.credentials()?,
        networks.bitcoin,
        UreqHttp::new(true),
    ));
    let ltr = lataris(&c)?;
    std::fs::create_dir_all(&c.data_dir).map_err(|e| SwapError::Config(e.to_string()))?;
    let store = Arc::new(RedbStore::open(&c.data_dir.join("swaps.redb"))?);
    // Before anything is waited for, and before the first step: these records may be an older copy, and
    // the wait is no gap.
    let rounds: Arc<dyn RoundBook> = store.clone();
    let time = {
        let ltr = ltr.clone();
        move || ltr_swap::rounds::time(&SystemClock, &*ltr)
    };
    beat(time(), &*rounds)?;
    let _beats = spawn_beats(time, rounds.clone());
    let chain = wait_for_bitcoind(&btc, networks.bitcoin)?;
    if c.demo {
        demo_guard(&ltr.genesis(), &chain)?;
    }
    let (store_for_evm, gas_book) = (store.clone(), store.clone());
    let clients: Arc<dyn ClientBook> = store.clone();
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
    .with_rounds(rounds)
    .with_deadlines(c.risk.deadlines().0, c.risk.deadlines().1);
    let engine = Arc::new(engine);
    let _stepper = spawn_stepper(engine.clone(), c.step_secs);
    let evm = evm_engine(&c, ltr_for_evm, store_for_evm)?;
    let gas = evm_gas(&c, gas_book);
    let _evm_stepper = evm
        .as_ref()
        .zip(gas.as_ref())
        .map(|(e, g)| spawn_evm_stepper(e.clone(), g.clone(), c.step_secs));
    let listen = c.listen;
    let app = Arc::new(App {
        engine,
        evm,
        gas,
        config: c,
        limiter: Mutex::new(RateLimiter::default()),
        clock: Arc::new(SystemClock),
        clients: clients.clone(),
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

/// The gas of the Ethereum pairs' claims and refunds, when `[ethereum]` is configured.
fn evm_gas(c: &Config, book: Arc<RedbStore>) -> Option<Gas> {
    c.ethereum.as_ref().map(|e| Gas {
        plan: e.gas_plan(),
        book,
        reserve: c.evm_risk.eth_gas_reserve,
    })
}

/// `eth-gas`: where the gas of claims and refunds lies, and (`back`) its way back.
fn eth_gas(c: &Config, back: bool) -> Result<()> {
    let store = Arc::new(RedbStore::open(&c.data_dir.join("swaps.redb"))?);
    let (Some(evm), Some(gas)) = (
        evm_engine(c, lataris(c)?, store.clone())?,
        evm_gas(c, store),
    ) else {
        return Err(SwapError::Config("no [ethereum] section".into()));
    };
    let eth_keys = EthKeys::from_seed(&*keys_seed(c)?)?;
    for operator in gas.operators(&evm)? {
        let address = eth_keys.operator_key(&operator)?.address();
        println!(
            "{operator}  m/44'/60'/7'/1/{}  {}  {} ETH",
            operator_index(&operator),
            to_checksum(&address),
            eth(evm.eth().balance(&address)?)
        );
        if back {
            match evm.gas_back(&operator)? {
                Some(hash) => println!("  sent back in 0x{}", hex::encode(hash)),
                None => println!("  nothing worth sending back"),
            }
        }
    }
    Ok(())
}

/// `swaps`: the open swaps, as the service left them.
fn swaps(c: &Config) -> Result<()> {
    let (btc, evm, unread) = read_swaps(&c.data_dir.join("swaps.redb"))?;
    let mut lines = open_swaps(&btc, &evm);
    lines.extend(unread.iter().map(|u| u.error().to_string()));
    if lines.is_empty() {
        println!("no swap is open");
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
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
    let quorum = if let [one] = sources.as_slice() {
        EthQuorum::own_node(one.clone(), deployment)
    } else {
        let patient = |s| Arc::new(Patient::new(s)) as Arc<dyn EthSource>;
        EthQuorum::new(sources.into_iter().map(patient).collect(), deployment)?
    }
    .with_from_block(e.from_block);
    let engine = EvmEngine::new(EvmEngineParts {
        keys: keys(c)?,
        eth_keys: EthKeys::from_seed(&*keys_seed(c)?)?,
        counter: store.clone(),
        store: store.clone(),
        eth: Arc::new(quorum),
        ltr,
        rules: Arc::new(NodeTreeRules),
        clock: Arc::new(SystemClock),
    })?
    .with_pause(Arc::new(c.evm_paused()))
    .with_rounds(store)
    .with_deadlines(c.risk.deadlines().0, c.risk.deadlines().1);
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
        Cmd::EthGas { config, back } => load(&config).and_then(|c| eth_gas(&c, back)),
        Cmd::Swaps { config } => load(&config).and_then(|c| swaps(&c)),
        Cmd::Init { config, words_file } => {
            load(&config).and_then(|c| init(&c, words_file.as_deref()))
        }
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
