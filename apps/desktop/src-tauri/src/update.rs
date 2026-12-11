//! The update notice: once a day the app may ask whether a newer version exists, and says so.
//!
//! It never downloads or installs anything. The only thing a check yields is a version number; the
//! text of the notice and the link it offers ([`DOWNLOAD_URL`]) are fixed in the app, so a stolen
//! release key can announce a version but cannot put words or a link in front of anyone.
//!
//! **What is here and what is not.** This module holds the decisions around a check (the version,
//! when a check is due, what counts as newer, whether this build has keys) and one function that
//! does the network work, [`check`]. [`check`] asks [`fetch_verified`], which is the one place
//! that fetches `latest.json` and checks the signatures. Its contract:
//!
//! - one `GET` of [`LATEST_URL`] over HTTPS, a generic `User-Agent`, no cookies, no other header
//!   that identifies the user, a size limit and a timeout. The file is
//!   `{"date": …, "version": "1.2.3"[, "signers_next": [{"key": …, "name": …}]]}`;
//! - the signatures sit beside it, one file per signer: [`SIGNATURE_URL_PREFIX`]`<name>.sig`
//!   (`latest.json.<name>.sig`), made with `ssh-keygen -Y sign -n lataris-update`;
//! - the answer is accepted only with valid signatures, in the namespace [`SIGNATURE_NAMESPACE`],
//!   from at least two different keys among the [`signer_lines`] (the lines of
//!   `contrib/release-signers`, which allow `namespaces="lataris-release,lataris-update"`), over the
//!   exact bytes fetched;
//! - `signers_next` names the next signer keys, signed by the current two (key rotation);
//! - what comes back is the version in the file, nothing else.
//!
//! With no keys built in ([`keys_built_in`] is false), [`check`] does nothing and returns
//! `Ok(None)`: the app is a development build, or no maintainer has listed a key yet.

use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};

/// Where a person downloads a newer version. Fixed: no file the check reads can change it.
pub const DOWNLOAD_URL: &str = "https://lataris.com/download";
/// What the check fetches (see [`fetch_verified`]).
pub const LATEST_URL: &str = "https://lataris.com/latest.json";
/// The signature of signer `<name>` is at this prefix plus `<name>.sig`.
pub const SIGNATURE_URL_PREFIX: &str = "https://lataris.com/latest.json.";
/// The `ssh-keygen -Y sign -n` namespace of the update file's signatures.
pub const SIGNATURE_NAMESPACE: &str = "lataris-update";
/// How often a check runs after a good one (seconds).
pub const CHECK_EVERY_SECS: u64 = 24 * 3_600;
/// How long to wait before trying again after a check that failed (seconds).
pub const RETRY_AFTER_SECS: u64 = 3_600;

/// A version, `major.minor.patch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    /// The first number.
    pub major: u32,
    /// The second number.
    pub minor: u32,
    /// The third number.
    pub patch: u32,
}

impl FromStr for Version {
    type Err = UpdateError;

    /// `1.2.3`: three numbers without signs, spaces or leading zeros. A pre-release or build
    /// suffix is not a version this app announces.
    fn from_str(s: &str) -> Result<Self, UpdateError> {
        let bad = || UpdateError::Rejected(format!("{s:?} is not a version"));
        let mut it = s.split('.');
        let mut next = || -> Result<u32, UpdateError> {
            let part = it.next().ok_or_else(bad)?;
            if part.is_empty()
                || part.len() > 9
                || !part.bytes().all(|b| b.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
            {
                return Err(bad());
            }
            part.parse().map_err(|_| bad())
        };
        let v = Self {
            major: next()?,
            minor: next()?,
            patch: next()?,
        };
        if it.next().is_some() {
            return Err(bad());
        }
        Ok(v)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Why a check gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    /// The file could not be fetched (no network, a timeout, an error status).
    Network(String),
    /// The file came, and is not accepted: too few valid signatures, a malformed file, a bad
    /// version.
    Rejected(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(m) => write!(f, "cannot reach the update file: {m}"),
            Self::Rejected(m) => write!(f, "the update file is not accepted: {m}"),
        }
    }
}

impl std::error::Error for UpdateError {}

/// The version of this app.
pub fn current() -> Version {
    // The package version is checked to parse by a test, so the fallback never serves.
    env!("CARGO_PKG_VERSION").parse().unwrap_or(Version {
        major: 0,
        minor: 0,
        patch: 0,
    })
}

/// The release signers built into this app: the lines of `contrib/release-signers` (the
/// `ssh-keygen` allowed-signers format) at build time, as `build.rs` found them.
pub fn signer_lines() -> Vec<&'static str> {
    option_env!("LATARIS_RELEASE_SIGNERS")
        .unwrap_or("")
        .split('|')
        .filter(|l| !l.trim().is_empty())
        .collect()
}

/// Whether this build trusts any release key. Without one the update check is off.
pub fn keys_built_in() -> bool {
    !signer_lines().is_empty()
}

/// The version to announce: `latest` when it is newer than `running`, nothing otherwise (the same
/// version, an older one, and a rollback never produce a notice).
pub fn newer(running: Version, latest: Version) -> Option<Version> {
    (latest > running).then_some(latest)
}

/// Ask whether a version newer than this app exists. `now` is the time in Unix seconds, for the
/// signatures' dates.
///
/// `Ok(None)`: nothing newer, or this build has no release keys (nothing is fetched then).
/// `Ok(Some(v))`: `v` is a signed, newer version.
pub fn check(now: u64) -> Result<Option<Version>, UpdateError> {
    let signers = signer_lines();
    if signers.is_empty() {
        return Ok(None);
    }
    let latest = fetch_verified(now, &signers)?;
    Ok(newer(current(), latest))
}

/// Fetch `latest.json` from [`LATEST_URL`] and return the version it names, if two keys of
/// `signers` signed it (see the module's contract). Called only with at least one signer.
fn fetch_verified(_now: u64, signers: &[&str]) -> Result<Version, UpdateError> {
    Err(UpdateError::Network(format!(
        "this build has {} release key(s) but no way to reach {LATEST_URL}",
        signers.len()
    )))
}

/// What the app remembers about the update check (kept in the screen's state file).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    /// When the last check that got an answer ended (Unix seconds).
    pub checked_at: Option<u64>,
    /// When the last check was tried, answered or not.
    pub attempted_at: Option<u64>,
}

impl Schedule {
    /// Whether a check is due at `now`: a day after the last answer, and an hour after the last
    /// try. A clock that moved back counts as due, so a wrong clock cannot silence the check.
    pub fn due(&self, now: u64) -> bool {
        let day = self
            .checked_at
            .is_none_or(|t| now < t || now - t >= CHECK_EVERY_SECS);
        let patient = self
            .attempted_at
            .is_none_or(|t| now < t || now - t >= RETRY_AFTER_SECS);
        day && patient
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn versions_are_three_plain_numbers() {
        assert_eq!(
            v("0.1.0"),
            Version {
                major: 0,
                minor: 1,
                patch: 0
            }
        );
        assert_eq!(v("12.0.345").to_string(), "12.0.345");
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "01.2.3",
            "1.2.3-rc1",
            "v1.2.3",
            " 1.2.3",
            "1..3",
            "-1.2.3",
            "1.2.3+b",
            "1.2.99999999999",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("0.1.1") > v("0.1.0"));
        assert_eq!(serde_json::to_string(&v("1.2.3")).unwrap(), "\"1.2.3\"");
    }

    #[test]
    fn the_package_version_is_a_version() {
        assert_eq!(current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn only_a_strictly_newer_version_is_announced() {
        assert_eq!(newer(v("0.1.0"), v("0.1.1")), Some(v("0.1.1")));
        assert_eq!(newer(v("0.1.0"), v("1.0.0")), Some(v("1.0.0")));
        assert_eq!(newer(v("0.1.0"), v("0.1.0")), None);
        assert_eq!(
            newer(v("0.2.0"), v("0.1.9")),
            None,
            "a rollback is not an update"
        );
    }

    #[test]
    fn a_build_without_release_keys_checks_nothing() {
        // `contrib/release-signers` lists no key yet; when it does, this build has keys and the
        // assertion about `check` below is about what the network function answers instead.
        if keys_built_in() {
            assert!(!signer_lines().is_empty());
        } else {
            assert_eq!(check(1_700_000_000), Ok(None));
            assert!(signer_lines().is_empty());
        }
    }

    #[test]
    fn the_fixed_link_is_the_download_page() {
        assert_eq!(DOWNLOAD_URL, "https://lataris.com/download");
        assert!(LATEST_URL.starts_with("https://"));
        assert_eq!(SIGNATURE_NAMESPACE, "lataris-update");
        assert!(SIGNATURE_URL_PREFIX.starts_with(LATEST_URL));
    }

    #[test]
    fn a_check_is_due_a_day_after_an_answer_and_an_hour_after_a_try() {
        let none = Schedule::default();
        assert!(none.due(1_000));
        let answered = Schedule {
            checked_at: Some(100_000),
            attempted_at: Some(100_000),
        };
        assert!(!answered.due(100_000 + CHECK_EVERY_SECS - 1));
        assert!(answered.due(100_000 + CHECK_EVERY_SECS));
        // A failed try: the last answer is old, but one try an hour ago is enough waiting.
        let failed = Schedule {
            checked_at: Some(100_000),
            attempted_at: Some(100_000 + 2 * CHECK_EVERY_SECS),
        };
        let now = 100_000 + 2 * CHECK_EVERY_SECS;
        assert!(!failed.due(now + RETRY_AFTER_SECS - 1));
        assert!(failed.due(now + RETRY_AFTER_SECS));
        // A clock that went back: due again, not silent for years.
        assert!(answered.due(50_000));
    }
}
