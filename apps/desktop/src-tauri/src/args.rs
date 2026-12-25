//! The command lines the app gives `latarisd` and `ltr-walletd`.
//!
//! Every port is given explicitly, and the children get no `LTR_*` variables from the app's own
//! environment (see [`process`](crate::process)), so a variable such as `LTR_RPCUSER` or
//! `LTR_TXINDEX` in the operator's shell cannot change how the app reaches its own node.

use std::ffi::OsString;
use std::path::Path;

use crate::config::{Mode, Ports, Settings};

/// `latarisd`'s arguments.
pub fn node_args(s: &Settings, ports: Ports) -> Vec<OsString> {
    let n = s.network;
    let mut v: Vec<OsString> = vec![
        "--network".into(),
        n.name().into(),
        "--datadir".into(),
        s.datadir.clone().into_os_string(),
        "--rpcport".into(),
        ports.rpc.to_string().into(),
        "--p2pport".into(),
        ports.p2p.to_string().into(),
    ];
    if s.prune_mib > 0 {
        v.push("--prune".into());
        v.push(s.prune_mib.to_string().into());
    }
    // Through Tor (docs/NODE.md, "Tor and I2P"): a clearnet listener would show the node's IP
    // address, so with Tor other nodes connect in only through its onion service.
    if let Some(t) = &s.tor {
        v.push("--proxy".into());
        v.push(t.socks.to_string().into());
        if t.only {
            v.push("--tor-only".into());
        }
        if let Some(c) = t.control {
            v.push("--torcontrol".into());
            v.push(c.to_string().into());
        }
    }
    // Other nodes may connect in: listen on every address, on the app's own P2P port (the router
    // has to forward it, which the app's Settings screen explains).
    if s.accept_incoming && s.tor.is_none() {
        v.push("--listen".into());
        v.push("--p2pbind".into());
        v.push("0.0.0.0".into());
    }
    // Checked by `Settings::validate` to be IP addresses or onion names, so none can pass as another
    // flag.
    for p in &s.peers {
        v.push("--addnode".into());
        v.push(p.into());
    }
    v
}

/// `ltr-walletd`'s arguments. With the app's own node ([`Mode::Local`]): the same data directory
/// (so it finds the node's cookie) and the node's RPC port. With a remote node ([`Mode::Remote`]):
/// its URL and its cookie file or RPC user; the password goes in the environment
/// ([`wallet_env`]), never here, because any local user can read a command line (`ps`). A
/// watch-only wallet runs from its own directory (`--walletdir`).
pub fn wallet_args(s: &Settings, ports: Ports, web_dir: &Path) -> Vec<OsString> {
    let n = s.network;
    let mut v: Vec<OsString> = vec![
        "--network".into(),
        n.name().into(),
        "--datadir".into(),
        s.datadir.clone().into_os_string(),
    ];
    if s.watch_only {
        v.push("--walletdir".into());
        v.push(s.wallet_dir().into_os_string());
    }
    v.push("--rpcport".into());
    v.push(ports.wallet.to_string().into());
    if let (Mode::Remote, Some(r)) = (s.mode, &s.remote) {
        v.push("--node-url".into());
        v.push(r.url().into());
        if let Some(c) = &r.cookie_file {
            v.push("--node-cookie".into());
            v.push(c.clone().into_os_string());
        }
        if let Some(u) = &r.rpc_user {
            v.push("--node-rpcuser".into());
            v.push(u.into());
        }
    } else {
        v.push("--node-url".into());
        v.push(format!("http://127.0.0.1:{}/", ports.rpc).into());
    }
    v.push("--web-dir".into());
    v.push(web_dir.as_os_str().to_owned());
    // Swaps: Bitcoin through the Esplora servers the settings name (docs/SWAPS.md).
    for u in &s.swap_servers() {
        v.push("--swap-esplora".into());
        v.push(u.into());
    }
    // The Ethereum pairs: the JSON-RPC servers, and the user's SwapLock deployment file if any
    // (else the wallet service uses the release's own deployment of the network; without one
    // it shows the Ethereum pairs as unavailable).
    for u in &s.swap_eth_servers() {
        v.push("--swap-eth-rpc".into());
        v.push(u.into());
    }
    if let Some(d) = s.swap_eth_deployment_file() {
        v.push("--swap-eth-deployment".into());
        v.push(d.into_os_string());
    }
    // Those servers and the makers are the only ones elsewhere that the wallet service connects to
    // (the node is this computer's, or nearby: `Settings::validate`): with Tor on, through Tor.
    if let Some(t) = &s.tor {
        v.push("--swap-proxy".into());
        v.push(t.socks.to_string().into());
    }
    v
}

/// The variables `ltr-walletd` gets besides its arguments: the remote node's RPC password, which
/// ltr-walletd reads from `LTR_NODE_RPCPASSWORD`. A process's environment is readable only by its
/// own user (`/proc/<pid>/environ` is mode 0400), unlike its command line.
pub fn wallet_env(s: &Settings) -> Vec<(&'static str, String)> {
    match (s.mode, &s.remote) {
        (Mode::Remote, Some(r)) => r
            .rpc_password
            .iter()
            .map(|p| ("LTR_NODE_RPCPASSWORD", p.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// What the offline signer asks `ltr-wallet-cli` to do. Each reads its input on standard input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColdOp {
    /// Show what an PSLT spends and pays, judged by this wallet's own keys.
    Decode,
    /// Sign an PSLT (after its own review, which refuses a false change output or a fee above the
    /// limits); the password comes in `LTR_WALLET_PASSWORD`.
    Sign,
    /// The frames of an animated QR code for an PSLT.
    FramesEncode,
    /// An PSLT from the frames of an animated QR code.
    FramesDecode,
}

/// `ltr-wallet-cli`'s arguments for the offline signer. Only commands that work on the wallet
/// directory and standard input: none of them takes an address, a port or `call` (which would
/// reach a wallet service), so the program has nothing to connect to.
pub fn cold_args(s: &Settings, op: ColdOp) -> Vec<OsString> {
    let mut v: Vec<OsString> = vec![
        "--network".into(),
        s.network.name().into(),
        "--walletdir".into(),
        s.wallet_dir().into_os_string(),
    ];
    let rest: &[&str] = match op {
        ColdOp::Decode => &["decode", "-"],
        ColdOp::Sign => &["sign", "-", "--yes"],
        ColdOp::FramesEncode => &["frames", "encode", "-"],
        ColdOp::FramesDecode => &["frames", "decode"],
    };
    v.extend(rest.iter().map(OsString::from));
    v
}

/// Whether a `latarisd --help` text offers `--prune`.
pub fn help_offers_prune(help: &str) -> bool {
    help.lines().any(|l| l.trim_start().starts_with("--prune"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Network, RemoteNode};
    use std::path::PathBuf;

    fn s(network: Network, prune_mib: u64) -> Settings {
        Settings {
            network,
            datadir: PathBuf::from("/data/my ltr"),
            prune_mib,
            peers: Vec::new(),
            bin_dir: None,
            web_dir: None,
            mode: Mode::Local,
            remote: None,
            watch_only: false,
            accept_incoming: false,
            swap_esplora: None,
            swap_eth_rpc: None,
            swap_eth_deployment: None,
            tor: None,
        }
    }

    fn strings(v: &[OsString]) -> Vec<String> {
        v.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn tor_is_off_by_default_and_passes_its_three_options_when_set() {
        use crate::config::{Settings, TorSettings, default_tor_socks};
        let ports = Ports::of(Network::Main);
        let mut st = s(Network::Main, 0);
        st.accept_incoming = true;
        let plain = strings(&node_args(&st, ports));
        assert!(plain.contains(&"--listen".to_owned()));
        for flag in ["--proxy", "--tor-only", "--torcontrol"] {
            assert!(!plain.contains(&flag.to_owned()), "{flag}");
        }
        // A file from before the setting, or one without it: no Tor.
        let file: Settings =
            serde_json::from_str(r#"{"network":"main","datadir":"/data/my ltr"}"#).unwrap();
        assert_eq!(file.tor, None);
        let with: Settings =
            serde_json::from_str(r#"{"network":"main","datadir":"/data/my ltr","tor":{}}"#)
                .unwrap();
        assert_eq!(
            with.tor,
            Some(TorSettings {
                socks: default_tor_socks(),
                only: false,
                control: None,
            })
        );
        // Through Tor, clearnet peers too: no clearnet listener, whatever accept_incoming says.
        st.tor = with.tor;
        let v = strings(&node_args(&st, ports));
        assert!(v.windows(2).any(|w| w == ["--proxy", "127.0.0.1:9050"]));
        assert!(!v.contains(&"--listen".to_owned()) && !v.contains(&"0.0.0.0".to_owned()));
        assert!(!v.contains(&"--tor-only".to_owned()));
        // Tor only, with an onion service through the control port.
        st.tor = Some(TorSettings {
            socks: "127.0.0.1:9150".parse().unwrap(),
            only: true,
            control: Some("127.0.0.1:9151".parse().unwrap()),
        });
        assert_eq!(st.tor.as_ref().unwrap().validate(), Ok(()));
        let v = strings(&node_args(&st, ports));
        assert!(v.windows(2).any(|w| w == ["--proxy", "127.0.0.1:9150"]));
        assert!(v.contains(&"--tor-only".to_owned()));
        assert!(
            v.windows(2)
                .any(|w| w == ["--torcontrol", "127.0.0.1:9151"])
        );
        // A port of 0 is refused, and unknown fields are not taken silently.
        st.tor = Some(TorSettings {
            socks: "127.0.0.1:0".parse().unwrap(),
            only: false,
            control: None,
        });
        assert!(st.tor.as_ref().unwrap().validate().is_err());
        assert!(
            serde_json::from_str::<Settings>(
                r#"{"network":"main","datadir":"/d","tor":{"sock":"127.0.0.1:9050"}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn with_tor_on_no_program_is_started_without_it() {
        for mode in [Mode::Local, Mode::Remote] {
            let mut st = s(Network::Main, 0);
            st.mode = mode;
            let wallet = |st: &Settings| {
                strings(&wallet_args(
                    st,
                    Ports::of(st.network),
                    Path::new("/w/dist"),
                ))
            };
            assert!(!wallet(&st).contains(&"--swap-proxy".to_owned()));
            st.tor = Some(crate::config::TorSettings {
                socks: "127.0.0.1:9150".parse().unwrap(),
                only: false,
                control: None,
            });
            let v = wallet(&st);
            assert!(
                v.windows(2)
                    .any(|w| w == ["--swap-proxy", "127.0.0.1:9150"])
            );
            assert!(v.contains(&"--swap-esplora".to_owned()), "swaps stay on");
            let v = strings(&node_args(&st, Ports::of(st.network)));
            assert!(v.windows(2).any(|w| w == ["--proxy", "127.0.0.1:9150"]));
        }
    }

    #[test]
    fn a_full_devnet_node() {
        assert_eq!(
            strings(&node_args(
                &s(Network::Devnet, 0),
                Ports::of(Network::Devnet)
            )),
            [
                "--network",
                "devnet",
                "--datadir",
                "/data/my ltr",
                "--rpcport",
                "47472",
                "--p2pport",
                "47473"
            ]
        );
    }

    #[test]
    fn added_peers_become_addnode() {
        let mut settings = s(Network::Devnet, 0);
        settings.peers = vec!["127.0.0.1:47433".into(), "10.0.0.2".into()];
        let a = strings(&node_args(&settings, Ports::of(Network::Devnet)));
        assert_eq!(
            a[a.len() - 4..],
            ["--addnode", "127.0.0.1:47433", "--addnode", "10.0.0.2"]
        );
    }

    #[test]
    fn a_pruned_node() {
        let a = strings(&node_args(
            &s(Network::Devnet, 4_000),
            Ports::of(Network::Devnet),
        ));
        assert_eq!(a[a.len() - 2..], ["--prune", "4000"]);
        let a = strings(&node_args(
            &s(Network::Regtest, 0),
            Ports::of(Network::Regtest),
        ));
        assert!(!a.contains(&"--prune".to_owned()));
        assert!(a.contains(&"47572".to_owned()));
    }

    #[test]
    fn the_wallet_service_follows_this_node() {
        assert_eq!(
            strings(&wallet_args(
                &s(Network::Regtest, 0),
                Ports::of(Network::Regtest),
                Path::new("/w/dist")
            )),
            [
                "--network",
                "regtest",
                "--datadir",
                "/data/my ltr",
                "--rpcport",
                "47574",
                "--node-url",
                "http://127.0.0.1:47572/",
                "--web-dir",
                "/w/dist"
            ]
        );
    }

    #[test]
    fn swap_bitcoin_servers_go_to_the_wallet_service() {
        let mut settings = s(Network::Regtest, 0);
        settings.swap_esplora = Some(vec![
            "https://esplora-a.example/api".into(),
            "https://esplora-b.example/api".into(),
        ]);
        let a = strings(&wallet_args(
            &settings,
            Ports::of(Network::Regtest),
            Path::new("/w/dist"),
        ));
        assert_eq!(
            a[a.len() - 4..],
            [
                "--swap-esplora",
                "https://esplora-a.example/api",
                "--swap-esplora",
                "https://esplora-b.example/api"
            ]
        );
        // The node is never told.
        assert!(
            !strings(&node_args(&settings, Ports::of(Network::Regtest)))
                .contains(&"--swap-esplora".to_owned())
        );
    }

    #[test]
    fn the_ethereum_pairs_get_the_default_sepolia_servers_and_a_deployment_file() {
        let wallet = |settings: &Settings| {
            strings(&wallet_args(
                settings,
                Ports::of(settings.network),
                Path::new("/w/dist"),
            ))
        };
        let after = |a: &[String], flag: &str| -> Vec<String> {
            a.windows(2)
                .filter(|w| w[0] == flag)
                .map(|w| w[1].clone())
                .collect()
        };
        let testnet = wallet(&s(Network::Devnet, 0));
        assert_eq!(
            after(&testnet, "--swap-eth-rpc"),
            [
                "https://ethereum-sepolia-rpc.publicnode.com",
                "https://sepolia.gateway.tenderly.co",
                "https://1rpc.io/sepolia"
            ]
        );
        // No deployment is pinned yet: the wallet service shows the Ethereum pairs as unavailable.
        assert!(after(&testnet, "--swap-eth-deployment").is_empty());
        assert!(after(&wallet(&s(Network::Regtest, 0)), "--swap-eth-rpc").is_empty());
        assert_eq!(
            after(&wallet(&s(Network::Main, 0)), "--swap-eth-rpc"),
            [
                "https://ethereum-rpc.publicnode.com",
                "https://mainnet.gateway.tenderly.co",
                "https://eth.drpc.org"
            ]
        );
        assert!(after(&wallet(&s(Network::Main, 0)), "--swap-eth-deployment").is_empty());
        let mut own = s(Network::Devnet, 0);
        own.swap_eth_rpc = Some(Vec::new());
        // An absolute path on this system ("/home/u" has no drive letter on Windows).
        let deployment = PathBuf::from(if cfg!(windows) {
            r"C:\home\u\swaplock.json"
        } else {
            "/home/u/swaplock.json"
        });
        own.swap_eth_deployment = Some(deployment.clone());
        let a = wallet(&own);
        assert!(after(&a, "--swap-eth-rpc").is_empty(), "turned off");
        assert_eq!(
            after(&a, "--swap-eth-deployment"),
            [deployment.display().to_string()]
        );
        // One server alone is refused, as for Bitcoin (with a data directory that is absolute on
        // this system, so the check reaches the servers).
        own.datadir = PathBuf::from(if cfg!(windows) {
            r"C:\data\my ltr"
        } else {
            "/data/my ltr"
        });
        own.swap_eth_rpc = Some(vec!["https://a.example".into()]);
        assert!(own.validate().unwrap_err().contains("swap_eth_rpc"));
    }

    #[test]
    fn the_testnets_wallet_service_gets_the_default_signet_servers_and_a_choice_replaces_them() {
        let wallet = |settings: &Settings| {
            strings(&wallet_args(
                settings,
                Ports::of(settings.network),
                Path::new("/w/dist"),
            ))
        };
        let servers = |a: &[String]| -> Vec<String> {
            a.windows(2)
                .filter(|w| w[0] == "--swap-esplora")
                .map(|w| w[1].clone())
                .collect()
        };
        // Testnet: the two defaults, with nothing chosen.
        let testnet = wallet(&s(Network::Devnet, 0));
        assert_eq!(
            servers(&testnet),
            [
                "https://mempool.space/signet/api",
                "https://blockstream.info/signet/api"
            ]
        );
        // Regtest has none; main has the three main-network servers.
        assert!(servers(&wallet(&s(Network::Regtest, 0))).is_empty());
        assert_eq!(
            servers(&wallet(&s(Network::Main, 0))),
            [
                "https://mempool.space/api",
                "https://blockstream.info/api",
                "https://mempool.emzy.de/api"
            ]
        );
        // A saved choice wins: its own list, or none at all.
        let mut own = s(Network::Devnet, 0);
        own.swap_esplora = Some(vec!["https://a.example".into(), "https://b.example".into()]);
        assert_eq!(
            servers(&wallet(&own)),
            ["https://a.example", "https://b.example"]
        );
        own.swap_esplora = Some(Vec::new());
        assert!(servers(&wallet(&own)).is_empty());
    }

    #[test]
    fn prune_support_is_read_from_help() {
        let new = "Options:\n      --txindex\n      --prune <MIB>\n          Delete old block…";
        let old =
            "Options:\n      --txindex\n          Keep an index (pruned nodes are not supported)";
        assert!(help_offers_prune(new));
        assert!(!help_offers_prune(old));
    }

    fn remote_settings(cookie: bool) -> Settings {
        Settings {
            mode: Mode::Remote,
            remote: Some(RemoteNode {
                host: "192.168.1.20".into(),
                rpc_port: 47_432,
                cookie_file: cookie.then(|| PathBuf::from("/home/u/node.cookie")),
                rpc_user: (!cookie).then(|| "alice".to_owned()),
                rpc_password: (!cookie).then(|| "s3cret pass".to_owned()),
            }),
            // These tests are about the node's credentials: no swap servers on the line.
            swap_esplora: Some(Vec::new()),
            swap_eth_rpc: Some(Vec::new()),
            ..s(Network::Devnet, 0)
        }
    }

    #[test]
    fn a_remote_node_with_a_password_keeps_it_off_the_command_line() {
        let settings = remote_settings(false);
        let a = strings(&wallet_args(
            &settings,
            Ports::of(Network::Devnet),
            Path::new("/w/dist"),
        ));
        assert_eq!(
            a,
            [
                "--network",
                "devnet",
                "--datadir",
                "/data/my ltr",
                "--rpcport",
                "47474",
                "--node-url",
                "http://192.168.1.20:47432/",
                "--node-rpcuser",
                "alice",
                "--web-dir",
                "/w/dist"
            ]
        );
        assert!(!a.iter().any(|x| x.contains("s3cret")));
        assert_eq!(
            wallet_env(&settings),
            [("LTR_NODE_RPCPASSWORD", "s3cret pass".to_owned())]
        );
        // The app's own node needs no password.
        assert_eq!(
            wallet_env(&s(Network::Devnet, 0)),
            Vec::<(&str, String)>::new()
        );
    }

    #[test]
    fn a_remote_node_with_a_cookie_file() {
        let a = strings(&wallet_args(
            &remote_settings(true),
            Ports::of(Network::Devnet),
            Path::new("/w/dist"),
        ));
        let at = a.iter().position(|x| x == "--node-url").unwrap();
        assert_eq!(
            a[at..at + 4],
            [
                "--node-url",
                "http://192.168.1.20:47432/",
                "--node-cookie",
                "/home/u/node.cookie"
            ]
        );
        assert!(!a.contains(&"--node-rpcuser".to_owned()));
        assert_eq!(
            wallet_env(&remote_settings(true)),
            Vec::<(&str, String)>::new()
        );
    }

    #[test]
    fn a_watch_only_wallet_runs_from_its_own_directory() {
        let mut settings = s(Network::Regtest, 0);
        settings.watch_only = true;
        let a = strings(&wallet_args(
            &settings,
            Ports::of(Network::Regtest),
            Path::new("/w/dist"),
        ));
        // The directory is joined with the platform's separator ("\\" on Windows).
        let dir = Path::new("/data/my ltr").join("regtest").join("watch-only");
        assert_eq!(a[4..6], ["--walletdir", &*dir.to_string_lossy()]);
    }

    #[test]
    fn the_offline_signer_runs_only_commands_without_a_network() {
        let mut settings = s(Network::Devnet, 0);
        settings.mode = Mode::Cold;
        // The directory is joined with the platform's separator ("\\" on Windows).
        let dir = Path::new("/data/my ltr").join("devnet").join("wallet");
        let head = [
            "--network",
            "devnet",
            "--walletdir",
            &*dir.to_string_lossy(),
        ];
        for (op, tail) in [
            (ColdOp::Decode, &["decode", "-"][..]),
            (ColdOp::Sign, &["sign", "-", "--yes"][..]),
            (ColdOp::FramesEncode, &["frames", "encode", "-"][..]),
            (ColdOp::FramesDecode, &["frames", "decode"][..]),
        ] {
            let a = strings(&cold_args(&settings, op));
            assert_eq!(a[..4], head, "{op:?}");
            assert_eq!(a[4..], *tail, "{op:?}");
            // Nothing that names a host, a port or a running service.
            for word in [
                "call",
                "weburl",
                "health",
                "events",
                "send",
                "--rpcconnect",
                "--rpcport",
                "--node-url",
                "--datadir",
            ] {
                assert!(!a.contains(&word.to_owned()), "{op:?}: {word}");
            }
        }
    }
}
