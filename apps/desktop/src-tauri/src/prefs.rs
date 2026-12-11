//! The app's own preferences: what it does around the node, not how it runs the node.
//!
//! They live in `<config dir>/preferences.json` (mode 0600), apart from `settings.json`, because
//! saving [`Settings`](crate::config::Settings) restarts both programs and these switches must not:
//! keep running in the background, start at login, payment notifications, the update check, and how
//! much of the processor "Mine testnet coins" may use.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file the preferences live in.
pub const PREFS_FILE: &str = "preferences.json";

/// The share of the processor "Mine testnet coins" starts with (percent of the cores).
pub const DEFAULT_MINE_PERCENT: u8 = 25;

const fn yes() -> bool {
    true
}

const fn default_mine_percent() -> u8 {
    DEFAULT_MINE_PERCENT
}

/// The preferences. Every field has a default, so an older file stays valid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    /// Closing the window hides it to the tray and the app keeps running. Off by default: closing
    /// the window quits.
    #[serde(default)]
    pub keep_running: bool,
    /// Start the app when this user signs in to the computer.
    #[serde(default)]
    pub start_at_login: bool,
    /// Show a system notification when a payment arrives and when it is confirmed.
    #[serde(default = "yes")]
    pub payment_notifications: bool,
    /// Ask once a day whether a newer version exists. `None`: on only when this build has release
    /// keys ([`crate::update::keys_built_in`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_check: Option<bool>,
    /// The share of the cores "Mine testnet coins" uses, 1 to 100.
    #[serde(default = "default_mine_percent")]
    pub mine_percent: u8,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            keep_running: false,
            start_at_login: false,
            payment_notifications: true,
            update_check: None,
            mine_percent: DEFAULT_MINE_PERCENT,
        }
    }
}

impl Preferences {
    /// Whether the daily update check runs: the choice made, else on only with release keys.
    pub fn update_check_on(&self, keys_built_in: bool) -> bool {
        self.update_check.unwrap_or(keys_built_in)
    }

    /// Refuse values the app cannot use.
    pub fn validate(&self) -> Result<(), String> {
        if (1..=100).contains(&self.mine_percent) {
            Ok(())
        } else {
            Err(
                "the share of the processor for mining must be between 1 and 100 percent"
                    .to_owned(),
            )
        }
    }
}

/// Read the preferences; a missing or unreadable file is the defaults (nothing in it is a secret or
/// matters for safety).
pub fn load(path: &Path) -> Preferences {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Preferences>(&b).ok())
        .filter(|p| p.validate().is_ok())
        .unwrap_or_default()
}

/// Write the preferences atomically, readable only by this user.
pub fn save(path: &Path, prefs: &Preferences) -> io::Result<()> {
    crate::config::write_private(
        path,
        &serde_json::to_vec_pretty(prefs).map_err(io::Error::other)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn the_defaults_keep_the_app_quiet_and_the_notifications_on() {
        let p = Preferences::default();
        assert!(!p.keep_running && !p.start_at_login);
        assert!(p.payment_notifications);
        assert_eq!(p.update_check, None);
        assert_eq!(p.mine_percent, 25);
        // Nothing chosen: the update check follows the release keys.
        assert!(!p.update_check_on(false));
        assert!(p.update_check_on(true));
        let off = Preferences {
            update_check: Some(false),
            ..Preferences::default()
        };
        assert!(!off.update_check_on(true));
        let on = Preferences {
            update_check: Some(true),
            ..Preferences::default()
        };
        assert!(on.update_check_on(false));
    }

    #[test]
    fn preferences_round_trip_privately_and_a_bad_file_is_the_defaults() {
        let dir = TempDir::new("prefs");
        let path = dir.path().join(PREFS_FILE);
        assert_eq!(load(&path), Preferences::default());
        let p = Preferences {
            keep_running: true,
            start_at_login: true,
            payment_notifications: false,
            update_check: Some(true),
            mine_percent: 50,
        };
        save(&path, &p).unwrap();
        assert_eq!(load(&path), p);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        for bad in [
            "not json",
            r#"{"keep_running":true,"surprise":1}"#,
            r#"{"mine_percent":0}"#,
            r#"{"mine_percent":101}"#,
        ] {
            fs::write(&path, bad).unwrap();
            assert_eq!(load(&path), Preferences::default(), "{bad}");
        }
        // An older, shorter file is read with the defaults for what it lacks.
        fs::write(&path, r#"{"keep_running":true}"#).unwrap();
        let older = load(&path);
        assert!(older.keep_running && older.payment_notifications);
    }
}
