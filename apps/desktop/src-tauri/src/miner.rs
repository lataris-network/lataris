//! "Mine testnet coins": the bundled CPU miner (`ltr-miner`) mining to the wallet's own address.
//!
//! Rules, each of them checked here and not only by the screen:
//! - Testnet only. The main network has not launched, and regtest has its own instant mining.
//! - The CPU only, a share of the cores (25 % to begin with), at least one.
//! - RandomX-LTR fast mode (about 2.1 GB of memory) only on a computer with 8 GB or more and 3 GB
//!   free when mining starts; light mode (256 MB, slower) otherwise ([`mode`]).
//! - It pauses while the computer runs on battery, where the system says so ([`power`]), and goes
//!   on when the charger is back.
//! - Windows shows it only in a build whose miner is code-signed (`windows-miner` feature); Linux
//!   and macOS builds always may.
//!
//! The supervisor owns the process (it stops with the node and with the app); this module decides.

use std::ffi::OsString;

use serde::Serialize;

use crate::config::{Network, Ports, Settings};

/// What a build offers: Windows builds only with the `windows-miner` feature, once the miner is
/// code-signed.
pub const fn offered() -> bool {
    !cfg!(windows) || cfg!(feature = "windows-miner")
}

/// Whether `network` may be mined from the app.
pub const fn network_allowed(network: Network) -> bool {
    matches!(network, Network::Devnet)
}

/// The threads for `percent` of `cores`: rounded to the nearest, at least one, at most all.
pub fn threads(cores: usize, percent: u8) -> usize {
    let cores = cores.max(1);
    let share = (cores * usize::from(percent.clamp(1, 100)) + 50) / 100;
    share.clamp(1, cores)
}

/// What the screen may show about mining.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not mining.
    #[default]
    Off,
    /// The miner runs.
    Running,
    /// Wanted, and waiting for the charger.
    PausedOnBattery,
}

/// What the supervisor should do with the miner now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Have the miner running.
    Run,
    /// Have no miner running, and keep wanting one (battery).
    Pause,
    /// Have no miner running.
    Stop,
}

/// The decision: mining is wanted and possible, and the power is not battery.
pub fn decide(wanted: bool, network: Network, on_battery: Option<bool>) -> Action {
    if !wanted || !offered() || !network_allowed(network) {
        Action::Stop
    } else if on_battery == Some(true) {
        Action::Pause
    } else {
        Action::Run
    }
}

/// Memory a computer needs in all before the app mines in fast mode.
pub const FAST_MODE_MIN_TOTAL: u64 = 8 << 30;
/// Memory that must be free when mining starts for fast mode.
pub const FAST_MODE_MIN_FREE: u64 = 3 << 30;

/// The miner's mode (`--mode`) for a computer with `total` memory and `free` of it available, where the system
/// says: `fast` with at least [`FAST_MODE_MIN_TOTAL`] and [`FAST_MODE_MIN_FREE`], `light` otherwise, and `auto`
/// (the miner tries the dataset and falls back) where the system does not say.
pub fn mode(total: Option<u64>, free: Option<u64>) -> &'static str {
    match (total, free) {
        (Some(t), Some(f)) if t >= FAST_MODE_MIN_TOTAL && f >= FAST_MODE_MIN_FREE => "fast",
        (Some(_), Some(_)) => "light",
        _ => "auto",
    }
}

/// This computer's memory in all and available now, from Linux's `/proc/meminfo` (`None` elsewhere).
pub fn memory() -> (Option<u64>, Option<u64>) {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    let field = |name: &str| {
        text.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|kib| kib.parse::<u64>().ok())
            .and_then(|kib| kib.checked_mul(1024))
    };
    (field("MemTotal:"), field("MemAvailable:"))
}

/// `ltr-miner`'s arguments: solo mining to `address` against the app's own node, in `mode` ([`mode`]).
pub fn args(
    s: &Settings,
    ports: Ports,
    threads: usize,
    address: &str,
    mode: &str,
) -> Vec<OsString> {
    vec![
        "--mode".into(),
        mode.into(),
        "--network".into(),
        s.network.name().into(),
        "--address".into(),
        address.into(),
        "--threads".into(),
        threads.to_string().into(),
        "--node-url".into(),
        format!("http://127.0.0.1:{}/", ports.rpc).into(),
        "--node-cookie".into(),
        s.node_cookie().into_os_string(),
        "--tag".into(),
        "/lataris-desktop/".into(),
    ]
}

/// Whether the computer runs on battery.
pub mod power {
    use std::path::Path;

    /// One entry of Linux's `/sys/class/power_supply`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Supply {
        /// `type`: `Battery`, `Mains`, `USB`, …
        pub kind: String,
        /// `status` (a battery): `Charging`, `Discharging`, `Full`, `Not charging`, …
        pub status: Option<String>,
        /// `online` (a charger): whether it is plugged in.
        pub online: Option<bool>,
    }

    /// `Some(true)` on battery, `Some(false)` on a charger or a computer with no battery, `None`
    /// when the system's answer cannot be read.
    pub fn from_supplies(supplies: &[Supply]) -> Option<bool> {
        if supplies
            .iter()
            .any(|s| s.kind != "Battery" && s.online == Some(true))
        {
            return Some(false);
        }
        let batteries: Vec<&Supply> = supplies.iter().filter(|s| s.kind == "Battery").collect();
        if batteries.is_empty() {
            return Some(false);
        }
        let mut known = false;
        for b in &batteries {
            match b.status.as_deref() {
                Some("Discharging") => return Some(true),
                Some("Charging" | "Full" | "Not charging") => known = true,
                _ => {}
            }
        }
        known.then_some(false)
    }

    /// Read the entries under `root` (`/sys/class/power_supply`).
    pub fn read_supplies(root: &Path) -> Vec<Supply> {
        let Ok(entries) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let p = e.path();
                let text = |f: &str| {
                    std::fs::read_to_string(p.join(f))
                        .ok()
                        .map(|t| t.trim().to_owned())
                };
                Some(Supply {
                    kind: text("type")?,
                    status: text("status"),
                    online: text("online").map(|o| o == "1"),
                })
            })
            .collect()
    }

    /// `pmset -g batt` on macOS: `Now drawing from 'Battery Power'` or `'AC Power'`.
    pub fn from_pmset(out: &str) -> Option<bool> {
        if out.contains("'Battery Power'") {
            Some(true)
        } else if out.contains("'AC Power'") {
            Some(false)
        } else {
            None
        }
    }

    /// Whether this computer runs on battery now, where the system says.
    #[cfg(target_os = "linux")]
    pub fn on_battery() -> Option<bool> {
        let supplies = read_supplies(Path::new("/sys/class/power_supply"));
        // A sysfs without the directory (a container) tells nothing.
        if supplies.is_empty() && !Path::new("/sys/class/power_supply").is_dir() {
            return None;
        }
        from_supplies(&supplies)
    }

    /// Whether this computer runs on battery now, where the system says.
    #[cfg(target_os = "macos")]
    pub fn on_battery() -> Option<bool> {
        let out = std::process::Command::new("pmset")
            .args(["-g", "batt"])
            .output()
            .ok()?;
        from_pmset(&String::from_utf8_lossy(&out.stdout))
    }

    /// Windows does not say here: the miner is not paused (and is shown only in a signed build).
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn on_battery() -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::power::{Supply, from_pmset, from_supplies};
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn a_quarter_of_the_cores_and_never_none() {
        assert_eq!(threads(8, 25), 2);
        assert_eq!(threads(4, 25), 1);
        assert_eq!(threads(2, 25), 1);
        assert_eq!(threads(1, 25), 1);
        assert_eq!(threads(16, 25), 4);
        assert_eq!(threads(6, 25), 2, "1.5 rounds to 2");
        assert_eq!(threads(8, 100), 8);
        assert_eq!(threads(8, 0), 1);
        assert_eq!(threads(0, 50), 1);
        assert_eq!(threads(4, 255), 4);
    }

    fn settings(network: Network) -> Settings {
        let mut s = Settings::defaults(std::path::Path::new("/home/u"));
        s.network = network;
        s.datadir = "/data".into();
        s
    }

    #[test]
    fn mining_is_for_the_test_network_only() {
        assert!(network_allowed(Network::Devnet));
        assert!(!network_allowed(Network::Main));
        assert!(!network_allowed(Network::Regtest));
        for n in [Network::Main, Network::Regtest] {
            assert_eq!(decide(true, n, Some(false)), Action::Stop, "{n:?}");
        }
        assert_eq!(
            decide(true, Network::Devnet, Some(false)),
            if offered() { Action::Run } else { Action::Stop }
        );
    }

    #[test]
    fn the_miner_pauses_on_battery_and_goes_on_with_the_charger() {
        if !offered() {
            return;
        }
        assert_eq!(decide(true, Network::Devnet, Some(true)), Action::Pause);
        assert_eq!(decide(true, Network::Devnet, Some(false)), Action::Run);
        // Not detectable: it is not paused.
        assert_eq!(decide(true, Network::Devnet, None), Action::Run);
        assert_eq!(decide(false, Network::Devnet, Some(false)), Action::Stop);
        assert_eq!(decide(false, Network::Devnet, Some(true)), Action::Stop);
    }

    #[test]
    fn windows_builds_offer_the_miner_only_with_the_feature() {
        assert_eq!(offered(), !cfg!(windows) || cfg!(feature = "windows-miner"));
    }

    #[test]
    fn the_miner_mines_to_the_wallet_on_the_apps_own_node_with_the_cpu_only() {
        let s = settings(Network::Devnet);
        let ports = Ports::of(Network::Devnet);
        let a: Vec<String> = args(&s, ports, 2, "tlt1qpzry9", "light")
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let at = |flag: &str| a.iter().position(|x| x == flag).map(|i| a[i + 1].clone());
        assert_eq!(at("--network").as_deref(), Some("devnet"));
        assert_eq!(at("--address").as_deref(), Some("tlt1qpzry9"));
        assert_eq!(at("--threads").as_deref(), Some("2"));
        assert_eq!(
            at("--node-url"),
            Some(format!("http://127.0.0.1:{}/", ports.rpc))
        );
        // Joined with the platform's separator ("\\" on Windows).
        let cookie = std::path::Path::new("/data").join("devnet").join(".cookie");
        assert_eq!(
            at("--node-cookie").as_deref(),
            Some(&*cookie.to_string_lossy())
        );
        assert!(!a.iter().any(|x| x.contains("gpu")), "{a:?}");
        assert_eq!(at("--mode").as_deref(), Some("light"));
    }

    #[test]
    fn fast_mode_only_with_8_gb_and_3_gb_free() {
        const GB: u64 = 1 << 30;
        assert_eq!(mode(Some(16 * GB), Some(6 * GB)), "fast");
        assert_eq!(mode(Some(8 * GB), Some(3 * GB)), "fast");
        assert_eq!(
            mode(Some(8 * GB), Some(3 * GB - 1)),
            "light",
            "too little free"
        );
        assert_eq!(
            mode(Some(8 * GB - 1), Some(6 * GB)),
            "light",
            "too small a computer"
        );
        assert_eq!(mode(Some(4 * GB), Some(3 * GB)), "light");
        assert_eq!(mode(None, Some(6 * GB)), "auto", "the system does not say");
        assert_eq!(mode(None, None), "auto");
    }

    fn supply(kind: &str, status: Option<&str>, online: Option<bool>) -> Supply {
        Supply {
            kind: kind.into(),
            status: status.map(Into::into),
            online,
        }
    }

    #[test]
    fn linux_power_supplies_say_whether_the_computer_is_on_battery() {
        let discharging = supply("Battery", Some("Discharging"), None);
        let charging = supply("Battery", Some("Charging"), None);
        assert_eq!(
            from_supplies(&[discharging.clone(), supply("Mains", None, Some(false))]),
            Some(true)
        );
        assert_eq!(
            from_supplies(&[charging.clone(), supply("Mains", None, Some(true))]),
            Some(false)
        );
        // A charger that is plugged in wins over a battery that reads oddly.
        assert_eq!(
            from_supplies(&[discharging.clone(), supply("Mains", None, Some(true))]),
            Some(false)
        );
        assert_eq!(from_supplies(&[charging]), Some(false));
        assert_eq!(
            from_supplies(&[supply("Battery", Some("Full"), None)]),
            Some(false)
        );
        assert_eq!(
            from_supplies(&[supply("Battery", Some("Not charging"), None)]),
            Some(false)
        );
        // A desktop has no battery.
        assert_eq!(
            from_supplies(&[supply("Mains", None, Some(true))]),
            Some(false)
        );
        assert_eq!(from_supplies(&[]), Some(false));
        // A battery that says nothing readable.
        assert_eq!(
            from_supplies(&[supply("Battery", Some("Unknown"), None)]),
            None
        );
        assert_eq!(from_supplies(&[supply("Battery", None, None)]), None);
    }

    #[test]
    fn power_supplies_are_read_from_their_files() {
        let dir = TempDir::new("power");
        let bat = dir.path().join("BAT0");
        let ac = dir.path().join("AC");
        std::fs::create_dir_all(&bat).unwrap();
        std::fs::create_dir_all(&ac).unwrap();
        std::fs::write(bat.join("type"), "Battery\n").unwrap();
        std::fs::write(bat.join("status"), "Discharging\n").unwrap();
        std::fs::write(ac.join("type"), "Mains\n").unwrap();
        std::fs::write(ac.join("online"), "0\n").unwrap();
        // An entry without a type is skipped.
        std::fs::create_dir_all(dir.path().join("odd")).unwrap();
        let supplies = power::read_supplies(dir.path());
        assert_eq!(supplies.len(), 2);
        assert_eq!(from_supplies(&supplies), Some(true));
        std::fs::write(ac.join("online"), "1\n").unwrap();
        assert_eq!(
            from_supplies(&power::read_supplies(dir.path())),
            Some(false)
        );
        assert!(power::read_supplies(&dir.path().join("none")).is_empty());
    }

    #[test]
    fn pmset_says_battery_or_charger() {
        assert_eq!(
            from_pmset(
                "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t87%; discharging"
            ),
            Some(true)
        );
        assert_eq!(from_pmset("Now drawing from 'AC Power'\n"), Some(false));
        assert_eq!(from_pmset(""), None);
        assert_eq!(from_pmset("Now drawing from 'UPS Power'"), None);
    }
}
