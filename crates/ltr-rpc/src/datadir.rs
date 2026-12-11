//! The default base data directory of the programs that find the node's cookie or keep their own
//! files next to it: `$HOME/.lataris` on unix, `%LOCALAPPDATA%\Lataris` on Windows (which has no
//! `HOME`, and where a roaming profile does not copy the local application data to other
//! computers). `latarisd` uses the same place.

use std::ffi::OsString;
use std::path::PathBuf;

/// What a program says when it has no `--datadir` and [`default_datadir`] finds nothing.
#[cfg(unix)]
pub const NO_DATADIR: &str = "no --datadir given and HOME is not set";
/// What a program says when it has no `--datadir` and [`default_datadir`] finds nothing.
#[cfg(windows)]
pub const NO_DATADIR: &str = "no --datadir given and LOCALAPPDATA is not set";

/// The default base data directory, from the environment; `None` when the variable that names its
/// parent is not set.
pub fn default_datadir() -> Option<PathBuf> {
    datadir_in(|name| std::env::var_os(name))
}

/// [`default_datadir`] over a lookup of environment variables.
#[cfg(unix)]
fn datadir_in(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    env("HOME").map(|h| PathBuf::from(h).join(".lataris"))
}

/// [`default_datadir`] over a lookup of environment variables.
#[cfg(windows)]
fn datadir_in(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    env("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lataris"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::path::Path;

    #[cfg(unix)]
    #[test]
    fn the_default_is_dot_lataris_under_home() {
        let env = |name: &str| (name == "HOME").then(|| OsString::from("/home/ann"));
        assert_eq!(
            datadir_in(env).as_deref(),
            Some(Path::new("/home/ann/.lataris"))
        );
        // Another system's variable does not stand in for HOME.
        let windows_only = |name: &str| (name == "LOCALAPPDATA").then(|| OsString::from("/x"));
        assert_eq!(datadir_in(windows_only), None);
        assert_eq!(NO_DATADIR, "no --datadir given and HOME is not set");
    }

    #[cfg(windows)]
    #[test]
    fn the_default_is_lataris_under_the_local_application_data() {
        let env = |name: &str| {
            (name == "LOCALAPPDATA").then(|| OsString::from(r"C:\Users\ann\AppData\Local"))
        };
        assert_eq!(
            datadir_in(env).as_deref(),
            Some(Path::new(r"C:\Users\ann\AppData\Local\Lataris"))
        );
        // Windows has no HOME to fall back on (a Git Bash or MSYS shell sets one for its own use).
        let home_only = |name: &str| (name == "HOME").then(|| OsString::from(r"C:\Users\ann"));
        assert_eq!(datadir_in(home_only), None);
        assert!(NO_DATADIR.contains("LOCALAPPDATA"));
    }

    #[test]
    fn the_real_environment_gives_a_directory_named_lataris() {
        if let Some(d) = default_datadir() {
            let name = d.file_name().unwrap().to_string_lossy().to_lowercase();
            assert!(name == ".lataris" || name == "lataris", "{d:?}");
        }
    }
}
