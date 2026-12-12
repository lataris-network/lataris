//! `lataris-cli`: command-line client for the latarisd RPC API.
//!
//! `lataris-cli [options] <method> [params...]`. Each parameter is sent as JSON if it is
//! `true`, `false`, `null`, a decimal integer without leading zeros (at most 15 digits), or starts
//! with `[`, `{` or `"`; otherwise as a string. So hashes and hex data are always strings.
//!
//! `lataris-cli rpcauth <name> <role>` asks no node: it makes a new RPC user for a service
//! (`--rpcauth` of latarisd) with a fresh random password, and prints both.
#![forbid(unsafe_code)]
// Printing results and errors is this program's job.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;
use ltr_primitives::Network;
use ltr_rpc::Role;
use ltr_rpc::auth::RpcAuthEntry;
use ltr_rpc::client::{Client, ClientError, param};
use serde_json::Value;

/// Longest a call may take (generating many regtest blocks can be slow).
const TIMEOUT: Duration = Duration::from_secs(600);

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

#[derive(Parser, Debug)]
#[command(name = "lataris-cli", version, about = "Lataris RPC client")]
struct Args {
    /// Network: main, testnet or regtest (devnet is the same network as testnet).
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    #[cfg_attr(
        unix,
        doc = " Base data directory, to find the cookie file (default: ~/.lataris)."
    )]
    #[cfg_attr(
        windows,
        doc = r" Base data directory, to find the cookie file (default: %LOCALAPPDATA%\Lataris)."
    )]
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Node address.
    #[arg(long, env = "LTR_RPCCONNECT", default_value = "127.0.0.1")]
    rpcconnect: String,
    /// RPC port (default: the network's RPC port).
    #[arg(long, env = "LTR_RPCPORT")]
    rpcport: Option<u16>,
    /// RPC user (instead of the cookie).
    #[arg(long, env = "LTR_RPCUSER", requires = "rpcpassword")]
    rpcuser: Option<String>,
    /// RPC password.
    #[arg(
        long,
        env = "LTR_RPCPASSWORD",
        hide_env_values = true,
        requires = "rpcuser"
    )]
    rpcpassword: Option<String>,
    /// Wait up to this many seconds for the node to come up.
    #[arg(long, default_value_t = 0)]
    rpcwait: u64,
    /// Method name, or `rpcauth <name> <role>` to make a new RPC user for latarisd's `--rpcauth`
    /// (no node is asked; roles: read, mining, wallet, admin).
    method: String,
    /// Method parameters.
    params: Vec<String>,
}

fn run(args: &Args) -> Result<Value, ClientError> {
    let port = args
        .rpcport
        .unwrap_or_else(|| args.network.default_rpc_port());
    let url = format!("http://{}:{port}/", args.rpcconnect);
    let client = if let (Some(u), Some(p)) = (&args.rpcuser, &args.rpcpassword) {
        Client::with_user(&url, u, p, TIMEOUT)
    } else {
        #[cfg(unix)]
        let datadir = args
            .datadir
            .clone()
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".lataris")))
            .ok_or_else(|| {
                ClientError::Connection("no --datadir given and HOME is not set".into())
            })?;
        // Windows has no `HOME`: latarisd's default there, `%LOCALAPPDATA%\Lataris`.
        #[cfg(windows)]
        let datadir = args
            .datadir
            .clone()
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lataris")))
            .ok_or_else(|| {
                ClientError::Connection("no --datadir given and LOCALAPPDATA is not set".into())
            })?;
        Client::with_cookie(
            &url,
            &datadir
                .join(args.network.name())
                .join(ltr_rpc::auth::COOKIE_FILE),
            TIMEOUT,
        )
    };
    let params: Vec<Value> = args.params.iter().map(|p| param(p)).collect();
    let deadline = Instant::now() + Duration::from_secs(args.rpcwait);
    loop {
        match client.call(&args.method, &params) {
            Err(ClientError::Connection(_)) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(250));
            }
            other => return other,
        }
    }
}

/// `rpcauth <name> <role>`: a new `--rpcauth` user with a random 32-byte password, as text for
/// standard output. The password is on a line of its own, after the line that labels it; the
/// option is on the line starting with `--rpcauth=`.
fn rpcauth(params: &[String]) -> Result<String, String> {
    const USAGE: &str =
        "usage: lataris-cli rpcauth <name> <role> (roles: read, mining, wallet, admin)";
    let [name, role] = params else {
        return Err(USAGE.to_owned());
    };
    let role = Role::parse(role).ok_or_else(|| format!("unknown role '{role}'; {USAGE}"))?;
    let (password, entry) = RpcAuthEntry::generate(name, role)?;
    let line = entry.line();
    Ok(format!(
        "# RPC user {name}, role {role}\n\
         # Password (shown only once; give it to the service that connects as {name}):\n\
         {password}\n\
         # For latarisd: this option (single-quote it in a shell: it contains $), or the value in\n\
         # lataris.toml as rpcauth = [\"{line}\"]\n\
         --rpcauth={line}"
    ))
}

fn main() -> ExitCode {
    let args = Args::parse();
    if args.method == "rpcauth" {
        return match rpcauth(&args.params) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("lataris-cli: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match run(&args) {
        Ok(Value::Null) => ExitCode::SUCCESS,
        Ok(Value::String(s)) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Ok(v) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string())
            );
            ExitCode::SUCCESS
        }
        Err(ClientError::Rpc { code, message }) => {
            eprintln!("error code: {code}\nerror message:\n{message}");
            ExitCode::FAILURE
        }
        Err(ClientError::Connection(msg)) => {
            eprintln!("lataris-cli: {msg}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_is_the_default_network() {
        let a = Args::try_parse_from(["lataris-cli", "getblockcount"]).unwrap();
        assert_eq!(a.network, Network::Main);
        assert_eq!(a.network.default_rpc_port(), 47_332);
    }

    #[test]
    fn testnet_is_accepted_wherever_devnet_is() {
        for name in ["testnet", "devnet"] {
            let a =
                Args::try_parse_from(["lataris-cli", "--network", name, "getblockcount"]).unwrap();
            assert_eq!(a.network, Network::Devnet);
            // The cookie stays in <datadir>/devnet/.
            assert_eq!(a.network.name(), "devnet");
        }
        let e = Args::try_parse_from(["lataris-cli", "--network", "tesnet", "x"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("main, testnet or regtest"), "{e}");
    }

    #[test]
    fn rpcauth_prints_a_password_and_the_matching_option() {
        let text = rpcauth(&["explorer".into(), "read".into()]).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let label = lines
            .iter()
            .position(|l| l.starts_with("# Password"))
            .unwrap();
        let password = lines[label + 1];
        assert_eq!(password.len(), 64);
        assert!(password.bytes().all(|b| b.is_ascii_hexdigit()));
        let option = lines
            .iter()
            .find_map(|l| l.strip_prefix("--rpcauth="))
            .unwrap();
        let entry: RpcAuthEntry = option.parse().unwrap();
        assert_eq!((entry.name(), entry.role()), ("explorer", Role::Read));
        assert!(entry.verify(password));
        assert!(text.contains(&format!("rpcauth = [\"{option}\"]")));
        for bad in [
            vec![],
            vec!["x"],
            vec!["x", "root"],
            vec!["a b", "read"],
            vec!["x", "read", "y"],
        ] {
            let p: Vec<String> = bad.iter().map(|s| (*s).to_owned()).collect();
            assert!(rpcauth(&p).is_err(), "{bad:?}");
        }
    }
}
