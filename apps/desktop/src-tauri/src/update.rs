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
//! - a `GET` of [`LATEST_URL`], then of [`SIGNATURE_URL_PREFIX`]`<name>.sig` for each signer in
//!   turn until two keys have signed: HTTPS only (rustls with ring and the bundled Mozilla roots),
//!   no redirect followed, the `User-Agent` [`USER_AGENT`], no cookie, no compression, no other
//!   header that tells users apart, at most [`MAX_BODY`] bytes per file, a timeout per request and
//!   one for the whole check;
//! - with Tor on in the settings, all of it through Tor's SOCKS5 proxy, with credentials made up for
//!   this check (a Tor circuit of its own); `lataris.com` is then looked up by Tor, not here, and a
//!   proxy that does not answer is an error, never a direct request. The settings are read again right
//!   before each request, and before the first ones are saved none is made. No proxy that the
//!   environment names is used;
//! - **accepted** only when SSH signatures (SSHSIG, `ssh-keygen -Y sign -n lataris-update`) in the
//!   namespace [`SIGNATURE_NAMESPACE`] exactly, over the exact bytes fetched, verify for at least
//!   [`MIN_SIGNERS`] **distinct** ed25519 keys the app trusts. A key counts once however many names
//!   it is listed under or files it signed. The trusted keys are the built-in [`signer_lines`]
//!   (the lines of `contrib/release-signers`) whose `namespaces=` is absent or lists
//!   `lataris-update` exactly, plus the learned keys below. A line of another key type, with
//!   `cert-authority`, `valid-after`, `valid-before` or any other option, is not used;
//! - only then is the file read, strictly: `{"date": "YYYY-MM-DD", "version": "1.2.3"[,
//!   "signers_next": [{"key": "ssh-ed25519 …", "name": …}]]}`, no other or repeated field, a real
//!   day at most [`DATE_SKEW_SECS`] ahead of the clock, three plain numbers;
//! - what comes back is the version and the date in the file, nothing else. A refusal is described
//!   in this module's own words: no text from the file or the server reaches the log or the screen.
//!
//! **What is announced** ([`notice`]). A higher version than the app's; or the same version with a
//! later date than this build's own: a corrected build of the version (fixes are published in
//! place, without a new version number). The two dates compared are both the release commit's
//! time, in whole UTC days: the build embeds its commit time ([`build_epoch`], `SOURCE_DATE_EPOCH`,
//! which `scripts/release.sh` sets to the commit's time), and `scripts/release.sh` writes the same
//! commit time, as its UTC day, as the file's `date`. So the app built from a commit never announces
//! itself, although the release writes `latest.json` after building it, while every build of an
//! earlier day hears of it. A build without that time (a development build) never announces a
//! corrected build. Two corrected builds committed on one UTC day cannot be told apart.
//!
//! **Key rotation** (`signers_next`). The keys an accepted file names are kept in [`SIGNERS_FILE`]
//! (owner-only) and trusted from then on besides the built-in ones, under these rules:
//! - a file still needs [`MIN_SIGNERS`] distinct trusted keys, and the keys it names are taken only
//!   from an accepted file, so no single key, built in or learned, can ever add a key;
//! - they are taken only from a file whose version is at least the running app's, and replace a set
//!   learned earlier only from a strictly newer version: an old signed file served again cannot
//!   bring back keys a newer release replaced. A file without `signers_next` changes nothing;
//! - the stored set records the fingerprints of the built-in keys that vouched for it, and an app
//!   built with other keys ignores it: a release that changes the built-in keys starts afresh.
//!
//! **Replays.** A file older than one already accepted, validly signed but served again to hide a
//! newer release or a corrected build, is refused: [`SEEN_FILE`] keeps the highest version and the
//! latest date of the accepted files, and a file with an earlier date and a version that is not
//! higher is refused (the notice already shown stays). A later file that names a lower version (a
//! release withdrawn) is taken.
//!
//! With no keys built in ([`keys_built_in`] is false), [`check`] does nothing and returns
//! `Ok(None)`: the app is a development build, or no maintainer has listed a key yet.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ssh_key::public::KeyData;
use ssh_key::{Algorithm, HashAlg, PublicKey, SshSig};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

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
/// The largest body the check reads, `latest.json` or a signature.
pub const MAX_BODY: usize = 16 * 1024;
/// How many distinct keys must sign `latest.json`.
pub const MIN_SIGNERS: usize = 2;
/// The most signers asked for, and the most keys `signers_next` may name.
pub const MAX_SIGNERS: usize = 16;
/// How far in the future the file's date may be, for clocks that are behind (seconds).
pub const DATE_SKEW_SECS: u64 = 24 * 3_600;
/// The `User-Agent` of the check: the same for everyone.
pub const USER_AGENT: &str = "Lataris";
/// The file in the app's own directory that keeps the next signer keys once they are vouched for.
pub const SIGNERS_FILE: &str = "update-signers.json";
/// The file beside [`SIGNERS_FILE`] that keeps the highest version and the latest date of the
/// accepted files, so an older signed file served again is refused.
pub const SEEN_FILE: &str = "update-seen.json";
/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the whole check may take.
const CHECK_TIME_LIMIT: Duration = Duration::from_secs(30);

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
    /// suffix is not a version this app announces. The error does not quote `s`, which may come
    /// from the update file.
    fn from_str(s: &str) -> Result<Self, UpdateError> {
        let bad =
            || UpdateError::Rejected("its version is not three plain numbers (1.2.3)".to_owned());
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
    /// Nothing was asked: it is not known whether to use Tor.
    NotAsked(String),
    /// The file came, and is not accepted: too few valid signatures, a malformed file, a bad
    /// version.
    Rejected(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(m) => write!(f, "cannot reach the update file: {m}"),
            Self::NotAsked(m) => write!(f, "the update file was not asked for: {m}"),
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

/// This build's commit time (Unix seconds): `SOURCE_DATE_EPOCH` when the app was built, which
/// `scripts/release.sh` sets to the release commit's time (`build.rs` passes it on). `None` for a
/// development build, which then never announces a corrected build of its own version.
pub fn build_epoch() -> Option<u64> {
    option_env!("LATARIS_BUILD_EPOCH").and_then(|s| s.parse().ok())
}

/// What the update notice says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A higher version exists.
    Newer(Version),
    /// A corrected build of this version exists: the signed file's date (the start of its UTC day,
    /// Unix seconds) is later than this build's commit day.
    Corrected(Version, u64),
}

impl Notice {
    /// The version it names.
    pub fn version(self) -> Version {
        match self {
            Self::Newer(v) | Self::Corrected(v, _) => v,
        }
    }
}

/// What to announce, given this app's version `running` and commit time `built` ([`build_epoch`]),
/// and an accepted file's `version` and `date` (the start of its UTC day): a higher version; or the
/// same version whose date is a later UTC day than the build's commit time (see the module's
/// contract); nothing otherwise.
pub fn notice(running: Version, built: Option<u64>, version: Version, date: u64) -> Option<Notice> {
    if version > running {
        return Some(Notice::Newer(version));
    }
    let build_day = built.map(|t| t - t % 86_400);
    (version == running && build_day.is_some_and(|day| date > day))
        .then_some(Notice::Corrected(version, date))
}

/// Ask whether a version newer than this app exists. `now` is the time in Unix seconds, for the
/// file's date. `store` is the file of the next signer keys ([`SIGNERS_FILE`] in the app's own
/// directory); `route` gives the proxy to go through, if any, and is asked right before each request;
/// `log` receives what the app log should keep.
///
/// `Ok(None)`: nothing to announce, or this build has no release keys (nothing is fetched then).
/// `Ok(Some(n))`: a signed, newer version, or a corrected build of this one ([`notice`]).
pub fn check(
    now: u64,
    store: &Path,
    route: &Route<'_>,
    log: &mut dyn FnMut(&str),
) -> Result<Option<Notice>, UpdateError> {
    let signers = signer_lines();
    if signers.is_empty() {
        return Ok(None);
    }
    check_with(
        &mut Https::new(route),
        now,
        current(),
        build_epoch(),
        &signers,
        store,
        log,
    )
}

/// [`check`] with its parts given: the fetcher, the running version and commit time, and the
/// signer lines.
fn check_with(
    fetch: &mut dyn Fetch,
    now: u64,
    running: Version,
    built: Option<u64>,
    signers: &[&str],
    store: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<Option<Notice>, UpdateError> {
    let (version, date) = fetch_verified(fetch, now, running, signers, store, log)?;
    Ok(notice(running, built, version, date))
}

/// One `GET` over HTTPS (in the tests, files in memory).
trait Fetch {
    /// The body of `url`: status 200 and at most [`MAX_BODY`] bytes, or why not.
    fn get(&mut self, url: &str) -> Result<Vec<u8>, UpdateError>;
}

/// The real fetcher: HTTPS only, through rustls with ring and the bundled Mozilla roots; no
/// redirect is followed, no cookie kept, no compression asked for; the `User-Agent` is
/// [`USER_AGENT`]; a body is read up to [`MAX_BODY`] bytes; each request may take
/// [`REQUEST_TIMEOUT`] and all of them together [`CHECK_TIME_LIMIT`]. Where `route` names a SOCKS5
/// proxy (Tor's), the connection goes through it, the server asked for by name.
struct Https<'a> {
    route: &'a Route<'a>,
    until: Instant,
    /// The client for the last route, kept for the check's one circuit.
    agent: Option<(Option<SocketAddr>, ureq::Agent)>,
}

/// The proxy the next request goes through, `None` for a direct one, or why there is to be none.
pub type Route<'a> = dyn Fn() -> Result<Option<SocketAddr>, UpdateError> + 'a;

/// The SOCKS5 proxy at `addr` as ureq takes it: `socks5h` leaves the lookup to the proxy, and the
/// username and password, made up here, give this check a Tor circuit of its own.
fn socks(addr: SocketAddr) -> Result<ureq::Proxy, UpdateError> {
    let no = |why: &str| UpdateError::Network(format!("the proxy at {addr}: {why}"));
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| no("no system randomness"))?;
    let id = u128::from_be_bytes(b);
    ureq::Proxy::new(&format!("socks5h://{id:032x}:{id:032x}@{addr}")).map_err(|_| no("not usable"))
}

impl<'a> Https<'a> {
    fn new(route: &'a Route<'a>) -> Self {
        Self {
            route,
            until: Instant::now() + CHECK_TIME_LIMIT,
            agent: None,
        }
    }

    /// The client that goes through `proxy`, or directly; never through a proxy that only the
    /// environment names.
    fn agent(&mut self, proxy: Option<SocketAddr>) -> Result<ureq::Agent, UpdateError> {
        if let Some((_, agent)) = self.agent.as_ref().filter(|(p, _)| *p == proxy) {
            return Ok(agent.clone());
        }
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::WebPki)
            .unversioned_rustls_crypto_provider(tls_crypto())
            .build();
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .proxy(proxy.map(socks).transpose()?)
            .tls_config(tls)
            .build()
            .new_agent();
        self.agent = Some((proxy, agent.clone()));
        Ok(agent)
    }
}

/// `e`, of a request through `proxy`, in the app's own words; it names the proxy. No connection at all
/// means the proxy is off: what the proxy says of the server is an error of another kind.
fn error(e: ureq::Error, proxy: Option<SocketAddr>) -> UpdateError {
    let off = match &e {
        ureq::Error::Io(e) => e.kind() == io::ErrorKind::ConnectionRefused,
        ureq::Error::ConnectionFailed => true,
        _ => false,
    };
    match proxy {
        Some(addr) if off => UpdateError::Network(format!(
            "Tor was not found at {addr}, and nothing is asked without it"
        )),
        Some(addr) => UpdateError::Network(format!("{}, through Tor at {addr}", network(e))),
        None => UpdateError::Network(network(e)),
    }
}

impl Fetch for Https<'_> {
    fn get(&mut self, url: &str) -> Result<Vec<u8>, UpdateError> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(UpdateError::Network(format!(
                "the check took longer than {} s",
                CHECK_TIME_LIMIT.as_secs()
            )));
        }
        let proxy = (self.route)()?;
        let mut response = self
            .agent(proxy)?
            .get(url)
            .config()
            .timeout_global(Some(left.min(REQUEST_TIMEOUT)))
            .build()
            .call()
            .map_err(|e| error(e, proxy))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(UpdateError::Network(format!("HTTP status {status}")));
        }
        response
            .body_mut()
            .with_config()
            .limit(MAX_BODY as u64)
            .read_to_vec()
            .map_err(|e| error(e, proxy))
    }
}

/// The check's TLS crypto: ring. rustls marks ring's provider deprecated because it has no
/// post-quantum key exchange, which keeps a connection secret from a later quantum computer. This
/// connection carries a public file whose authenticity comes from its SSH signatures, not from TLS,
/// so that protects nothing here; and ring keeps `aws-lc` (C code built with `cmake`) out of the
/// build, the Windows cross-build included.
#[expect(
    deprecated,
    reason = "ring has no post-quantum key exchange; the update file is public and signed"
)]
fn tls_crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A network error in the app's own words: nothing the server sent (a certificate's names, a
/// redirect's address) reaches the log or the screen.
fn network(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(code) => format!("HTTP status {code}"),
        ureq::Error::Timeout(_) => "no answer in time".to_owned(),
        ureq::Error::HostNotFound => "the name lataris.com was not found".to_owned(),
        ureq::Error::ConnectionFailed => "no connection".to_owned(),
        ureq::Error::Io(e) => format!("a network error ({:?})", e.kind()),
        ureq::Error::BodyExceedsLimit(_) => format!("a file larger than {MAX_BODY} bytes"),
        ureq::Error::RequireHttpsOnly(_) => "an address other than https://".to_owned(),
        ureq::Error::Tls(_) | ureq::Error::Pem(_) | ureq::Error::Rustls(_) => {
            "the secure connection (TLS) failed".to_owned()
        }
        _ => "the request failed".to_owned(),
    }
}

/// A release key the update check trusts: the name its signature file carries, and the key.
#[derive(Clone, Debug)]
struct Signer {
    name: String,
    key: PublicKey,
}

/// A signer's name: what `latest.json.<name>.sig` may hold (as `release.sh --signer` allows).
fn is_signer_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Split `s` at each character `sep` accepts outside double quotes. `Err` for an unclosed quote.
fn split_unquoted(s: &str, sep: impl Fn(char) -> bool) -> Result<Vec<&str>, &'static str> {
    let mut parts = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && sep(c) {
            parts.push(s.get(start..i).unwrap_or_default());
            start = i + c.len_utf8();
        }
    }
    if quoted {
        return Err("an unclosed quote");
    }
    parts.push(s.get(start..).unwrap_or_default());
    Ok(parts)
}

/// Whether an allowed-signers field is a key type (not options).
fn is_key_type(field: &str) -> bool {
    ["ssh-", "ecdsa-", "sk-"]
        .iter()
        .any(|p| field.starts_with(p))
}

/// The `namespaces=` of an allowed-signers options field (`None`: no such option, every namespace
/// allowed). Any other option makes the line unusable: `cert-authority` (certificates are not
/// taken), `valid-after` and `valid-before` (not supported), and options `ssh-keygen` does not
/// know either.
fn parse_options(options: &str) -> Result<Option<Vec<&str>>, &'static str> {
    let mut namespaces = None;
    for option in split_unquoted(options, |c| c == ',')? {
        let (name, value) = option
            .split_once('=')
            .map_or((option, None), |(n, v)| (n, Some(v)));
        if name.eq_ignore_ascii_case("namespaces") {
            let list = value
                .and_then(|v| v.strip_prefix('"'))
                .and_then(|v| v.strip_suffix('"'))
                .filter(|v| !v.contains('"'))
                .ok_or("namespaces= without a quoted list")?;
            if namespaces.replace(list.split(',').collect()).is_some() {
                return Err("namespaces= twice");
            }
        } else if name.eq_ignore_ascii_case("cert-authority") {
            return Err("cert-authority (the update check takes plain keys only)");
        } else if name.eq_ignore_ascii_case("valid-after")
            || name.eq_ignore_ascii_case("valid-before")
        {
            return Err("valid-after or valid-before (not supported by the update check)");
        } else {
            return Err("an unknown option");
        }
    }
    Ok(namespaces)
}

/// An ed25519 public key from its two OpenSSH fields, without a comment.
fn parse_key(key_type: &str, base64: &str) -> Result<PublicKey, &'static str> {
    if key_type != Algorithm::Ed25519.as_str() {
        return Err("a key other than ssh-ed25519");
    }
    let key = PublicKey::from_openssh(&format!("{key_type} {base64}"))
        .map_err(|_| "a key that does not parse")?;
    if key.algorithm() != Algorithm::Ed25519 {
        return Err("a key other than ssh-ed25519");
    }
    Ok(PublicKey::new(key.key_data().clone(), ""))
}

/// A line of `contrib/release-signers` (the `ssh-keygen` allowed-signers format,
/// `<name> [options] ssh-ed25519 <base64> [comment]`): `Ok(Some)` a key the update check trusts,
/// `Ok(None)` a key whose `namespaces=` leaves out [`SIGNATURE_NAMESPACE`] (compared exactly; a
/// pattern is not expanded), `Err` a line it cannot use, and why. The name must be one plain name,
/// the one its signature file carries.
fn parse_signer_line(line: &str) -> Result<Option<Signer>, &'static str> {
    if line.contains('\\') {
        return Err("a backslash");
    }
    let fields: Vec<&str> = split_unquoted(line.trim(), |c| c == ' ' || c == '\t')?
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect();
    let (name, options, key_type, key) = match fields.as_slice() {
        [name, key_type, key, ..] if is_key_type(key_type) => (*name, None, *key_type, *key),
        [name, options, key_type, key, ..] => (*name, Some(*options), *key_type, *key),
        _ => return Err("no key"),
    };
    if !is_signer_name(name) {
        return Err("a name other than one of letters, digits, '.', '_' and '-'");
    }
    let namespaces = match options {
        Some(options) => parse_options(options)?,
        None => None,
    };
    let key = parse_key(key_type, key)?;
    let trusted = namespaces.is_none_or(|ns| ns.contains(&SIGNATURE_NAMESPACE));
    Ok(trusted.then(|| Signer {
        name: name.to_owned(),
        key,
    }))
}

/// The keys built into this app that may sign the update file. A line it cannot use is logged by
/// its number (the unit test `every_built_in_signer_line_is_usable` keeps that from shipping).
fn built_in_signers(lines: &[&str], log: &mut dyn FnMut(&str)) -> Vec<Signer> {
    let mut signers = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        match parse_signer_line(line) {
            Ok(Some(signer)) => signers.push(signer),
            Ok(None) => {}
            Err(why) => log(&format!(
                "update check: release signer line {} of this build is not used: {why}",
                i + 1
            )),
        }
    }
    signers
}

/// The SHA-256 fingerprints of `signers`' keys, sorted, each once.
fn fingerprints(signers: &[Signer]) -> Vec<String> {
    let set: BTreeSet<String> = signers
        .iter()
        .map(|s| s.key.fingerprint(HashAlg::Sha256).to_string())
        .collect();
    set.into_iter().collect()
}

/// A key of `signers_next`, and of [`SIGNERS_FILE`]: `{"key": "ssh-ed25519 <base64>", "name": …}`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NextSigner {
    key: String,
    name: String,
}

/// The keys of a `signers_next` list: 1 to [`MAX_SIGNERS`] ed25519 keys, each name and each key
/// once, a key as exactly `ssh-ed25519 <base64>`.
fn next_signers(list: &[NextSigner]) -> Result<Vec<Signer>, &'static str> {
    if list.is_empty() {
        return Err("no key");
    }
    if list.len() > MAX_SIGNERS {
        return Err("more keys than the check asks for");
    }
    let mut signers: Vec<Signer> = Vec::with_capacity(list.len());
    for entry in list {
        if !is_signer_name(&entry.name) {
            return Err("a name other than one of letters, digits, '.', '_' and '-'");
        }
        let (key_type, base64) = entry
            .key
            .split_once(' ')
            .filter(|(_, b)| !b.contains(char::is_whitespace))
            .ok_or("a key other than `ssh-ed25519 <base64>`")?;
        let key = parse_key(key_type, base64)?;
        if signers
            .iter()
            .any(|s| s.name == entry.name || s.key.key_data() == key.key_data())
        {
            return Err("a name or a key twice");
        }
        signers.push(Signer {
            name: entry.name.clone(),
            key,
        });
    }
    Ok(signers)
}

/// [`SIGNERS_FILE`]: the next signer keys, the built-in keys that vouched for them, and the
/// version of the signed file that named them.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Learned {
    /// The fingerprints of this app's built-in update keys ([`fingerprints`]) when it learned them.
    built_in: Vec<String>,
    /// The version of the `latest.json` that named them.
    version: String,
    /// The keys.
    signers: Vec<NextSigner>,
}

/// The learned keys and the version that named them, when [`SIGNERS_FILE`] holds a valid set
/// vouched for by exactly these built-in keys. Anything else is ignored (and logged).
fn load_learned(
    store: &Path,
    built_in: &[String],
    log: &mut dyn FnMut(&str),
) -> Option<(Version, Vec<Signer>)> {
    let bytes = match std::fs::read(store) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            log(&format!(
                "update check: cannot read {}: {e}",
                store.display()
            ));
            return None;
        }
    };
    let learned = serde_json::from_slice::<Learned>(&bytes)
        .ok()
        .and_then(|l| {
            let version = l.version.parse::<Version>().ok()?;
            let signers = next_signers(&l.signers).ok()?;
            Some((l.built_in, version, signers))
        });
    match learned {
        Some((vouched, version, signers)) if vouched == built_in => Some((version, signers)),
        Some(_) => {
            log(&format!(
                "update check: the release keys kept in {} were vouched for by keys this build \
                 does not have: ignored",
                store.display()
            ));
            None
        }
        None => {
            log(&format!(
                "update check: {} is not valid: ignored",
                store.display()
            ));
            None
        }
    }
}

/// The highest version and the latest date of the files accepted so far ([`SEEN_FILE`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    version: Version,
    date: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeenFile {
    version: String,
    date: u64,
}

/// [`SEEN_FILE`]'s values; nothing when it is missing or not valid (then any file is newer).
fn load_seen(path: &Path) -> Option<Seen> {
    let file: SeenFile = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(Seen {
        version: file.version.parse().ok()?,
        date: file.date,
    })
}

/// Keep `seen` (owner-only, written atomically).
fn save_seen(path: &Path, seen: Seen) -> io::Result<()> {
    let file = SeenFile {
        version: seen.version.to_string(),
        date: seen.date,
    };
    crate::config::write_private(
        path,
        &serde_json::to_vec_pretty(&file).map_err(io::Error::other)?,
    )
}

/// Keep the next signer keys (owner-only, written atomically).
fn save_learned(
    store: &Path,
    built_in: Vec<String>,
    version: Version,
    signers: Vec<NextSigner>,
) -> io::Result<()> {
    let learned = Learned {
        built_in,
        version: version.to_string(),
        signers,
    };
    crate::config::write_private(
        store,
        &serde_json::to_vec_pretty(&learned).map_err(io::Error::other)?,
    )
}

/// The key among `trusted` that made `sig`, a valid signature of exactly `body` in
/// [`SIGNATURE_NAMESPACE`]; `None` for anything else.
fn signed_by<'a>(body: &[u8], sig: &[u8], trusted: &'a [Signer]) -> Option<&'a KeyData> {
    if sig.len() > MAX_BODY {
        return None;
    }
    let sig = SshSig::from_pem(sig).ok()?;
    if sig.version() != SshSig::VERSION || sig.namespace() != SIGNATURE_NAMESPACE {
        return None;
    }
    let signer = trusted
        .iter()
        .find(|s| s.key.key_data() == sig.public_key())?;
    signer.key.verify(SIGNATURE_NAMESPACE, body, &sig).ok()?;
    Some(signer.key.key_data())
}

/// `latest.json`, read strictly: these fields and no other.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LatestFile {
    date: String,
    version: String,
    #[serde(default, deserialize_with = "a_list")]
    signers_next: Option<Vec<NextSigner>>,
}

/// `signers_next`, when it is there, is a list (`null` is refused).
fn a_list<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<NextSigner>>, D::Error> {
    Vec::deserialize(d).map(Some)
}

/// What a signed `latest.json` says.
struct Latest {
    /// The start of its day (Unix seconds).
    date: u64,
    version: Version,
    /// `signers_next`, as the file names them and as keys.
    next: Option<(Vec<NextSigner>, Vec<Signer>)>,
}

/// Whether `body` is a JSON object whose `signers_next`, when it is a list, holds objects only.
/// serde would also read a struct from an array, field by field; the file is objects only.
fn objects_only(body: &[u8]) -> bool {
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(file)) => file
            .get("signers_next")
            .and_then(serde_json::Value::as_array)
            .is_none_or(|list| list.iter().all(serde_json::Value::is_object)),
        _ => false,
    }
}

/// Read a signed `latest.json`. The errors quote nothing from it.
fn parse_latest(body: &[u8]) -> Result<Latest, UpdateError> {
    if !objects_only(body) {
        return Err(UpdateError::Rejected(
            "it is not a JSON object of objects".to_owned(),
        ));
    }
    // The struct is read from the bytes, not from the value above: a repeated field is refused.
    let file: LatestFile = serde_json::from_slice(body).map_err(|e| {
        UpdateError::Rejected(format!(
            "it is not {{\"date\", \"version\"[, \"signers_next\"]}} (line {}, column {})",
            e.line(),
            e.column()
        ))
    })?;
    let version = file.version.parse()?;
    let date = day_start(&file.date)
        .ok_or_else(|| UpdateError::Rejected("its date is not a day, YYYY-MM-DD".to_owned()))?;
    let next = match file.signers_next {
        None => None,
        Some(list) => {
            let signers = next_signers(&list)
                .map_err(|why| UpdateError::Rejected(format!("its signers_next holds {why}")))?;
            Some((list, signers))
        }
    };
    Ok(Latest {
        date,
        version,
        next,
    })
}

/// The start (Unix seconds, UTC) of the day `YYYY-MM-DD`: a real calendar day, from 1970 on.
fn day_start(date: &str) -> Option<u64> {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u64> {
        let part = date.get(range)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if year < 1970 || day == 0 || day > days_in_month {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's `days_from_civil`; never negative from 1970 on).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let year_of_era = y - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some((era * 146_097 + day_of_era - 719_468) * 86_400)
}

/// Fetch `latest.json` from [`LATEST_URL`] and return the version and the date (the start of its
/// UTC day) it names, if two distinct trusted keys signed it; keep the keys of its `signers_next` (see the module's contract).
/// `running` is this app's version, `signers` the built-in signer lines, `store` [`SIGNERS_FILE`].
fn fetch_verified(
    fetch: &mut dyn Fetch,
    now: u64,
    running: Version,
    signers: &[&str],
    store: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<(Version, u64), UpdateError> {
    let built_in = built_in_signers(signers, log);
    let vouched = fingerprints(&built_in);
    let learned = load_learned(store, &vouched, log);
    let mut trusted = built_in;
    if let Some((_, keys)) = &learned {
        trusted.extend(keys.iter().cloned());
    }
    if trusted.is_empty() {
        return Err(UpdateError::Rejected(
            "no key built into this app may sign it".to_owned(),
        ));
    }

    let body = fetch.get(LATEST_URL)?;
    if body.len() > MAX_BODY {
        return Err(UpdateError::Rejected(format!(
            "it is larger than {MAX_BODY} bytes"
        )));
    }
    // Each name's signature file once, until two keys have signed. One that is missing, does not
    // come or does not verify leaves the others to count.
    let mut keys = BTreeSet::new();
    let mut names = BTreeSet::new();
    for signer in &trusted {
        if keys.len() >= MIN_SIGNERS || names.len() >= MAX_SIGNERS {
            break;
        }
        if !names.insert(signer.name.as_str()) {
            continue;
        }
        let url = format!("{SIGNATURE_URL_PREFIX}{}.sig", signer.name);
        if let Some(key) = fetch
            .get(&url)
            .ok()
            .and_then(|sig| signed_by(&body, &sig, &trusted))
        {
            keys.insert(key);
        }
    }
    if keys.len() < MIN_SIGNERS {
        return Err(UpdateError::Rejected(format!(
            "valid signatures by {} distinct key(s), and {MIN_SIGNERS} are needed",
            keys.len()
        )));
    }

    let latest = parse_latest(&body)?;
    if latest.date > now.saturating_add(DATE_SKEW_SECS) {
        return Err(UpdateError::Rejected(
            "its date is in the future".to_owned(),
        ));
    }
    let seen_file = store.with_file_name(SEEN_FILE);
    let seen = load_seen(&seen_file);
    // An earlier date with a version that is not higher: also the same version's older file, which
    // would hide a corrected build.
    if let Some(s) = seen
        && latest.version <= s.version
        && latest.date < s.date
    {
        return Err(UpdateError::Rejected(format!(
            "it is older than a file this app has already accepted (version {}): an old file served \
             again",
            s.version
        )));
    }
    let highest = Seen {
        version: seen.map_or(latest.version, |s| s.version.max(latest.version)),
        date: seen.map_or(latest.date, |s| s.date.max(latest.date)),
    };
    if seen != Some(highest)
        && let Err(e) = save_seen(&seen_file, highest)
    {
        log(&format!(
            "update check: cannot keep the newest version seen in {}: {e}",
            seen_file.display()
        ));
    }
    if let Some((list, next)) = latest.next {
        let newer_than_kept = learned
            .as_ref()
            .is_none_or(|(version, _)| latest.version > *version);
        if newer_than_kept && latest.version >= running {
            let changed = learned
                .as_ref()
                .is_none_or(|(_, kept)| fingerprints(kept) != fingerprints(&next));
            match save_learned(store, vouched, latest.version, list) {
                Ok(()) if changed => log(&format!(
                    "update check: {} next release key(s), named in the signed file of version \
                     {}, are trusted from now on",
                    next.len(),
                    latest.version
                )),
                Ok(()) => {}
                Err(e) => log(&format!(
                    "update check: cannot keep the next release keys in {}: {e}",
                    store.display()
                )),
            }
        }
    }
    Ok((latest.version, latest.date))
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
    use std::path::PathBuf;

    use super::*;
    use crate::testutil::TempDir;

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn with_tor_on_the_check_asks_tor_for_the_server_by_name_and_nobody_else() {
        let (tor, asked) = crate::tor::tests::stand_in();
        for _ in 0..2 {
            let route = || Ok(Some(tor));
            let e = Https::new(&route).get(LATEST_URL).unwrap_err().to_string();
            // Tor answered and could not reach the server: that is not "Tor was not found".
            assert!(!e.contains("Tor was not found"), "{e}");
            assert!(e.contains(&format!("through Tor at {tor}")), "{e}");
        }
        let asked = asked.lock().unwrap().clone();
        let targets: Vec<&str> = asked.iter().map(|a| a.0.as_str()).collect();
        assert_eq!(targets, ["lataris.com:443", "lataris.com:443"]);
        // Each check has a circuit of its own.
        assert_ne!(asked[0].1, asked[1].1);
    }

    #[test]
    fn a_proxy_in_the_environment_is_never_used() {
        const NAME: &str = "update::tests::a_proxy_in_the_environment_is_never_used";
        // The test runs itself again with a proxy in its environment.
        if std::env::var_os("ALL_PROXY").is_none() {
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME])
                .env("ALL_PROXY", "http://127.0.0.1:9")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let usual = ureq::Agent::new_with_defaults();
        assert!(usual.config().proxy().is_some(), "ureq by itself takes it");
        let route = || Ok(None);
        let mut https = Https::new(&route);
        assert!(https.agent(None).unwrap().config().proxy().is_none());
        // With Tor on, the settings' address and not the environment's.
        let tor = "127.0.0.1:9050".parse().unwrap();
        let agent = https.agent(Some(tor)).unwrap();
        let proxy = agent.config().proxy().unwrap();
        assert_eq!((proxy.host(), proxy.port()), ("127.0.0.1", 9050));
    }

    #[test]
    fn with_tor_on_and_off_the_check_says_so_and_asks_nobody() {
        let off = crate::tor::tests::nothing_there();
        let route = || Ok(Some(off));
        let mut https = Https::new(&route);
        // An address a direct request would reach.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let near = format!("https://{}/latest.json", l.local_addr().unwrap());
        for url in [LATEST_URL, near.as_str()] {
            let e = https.get(url).unwrap_err().to_string();
            assert!(
                e.contains("Tor was not found") && e.contains(&off.to_string()),
                "{e}"
            );
        }
        assert!(l.accept().is_err(), "a direct request");
    }

    #[test]
    fn every_error_through_the_proxy_names_it() {
        use std::io::{Read as _, Write as _};
        // Another program at Tor's address: a web server, one that closes, a proxy without usernames,
        // and one that says nothing (the request's time runs out).
        for reply in [
            Some(&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..]),
            Some(b""),
            Some(&[5, 0xff]),
            None,
        ] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            std::thread::spawn(move || {
                let mut silent = Vec::new();
                for mut c in l.incoming().flatten() {
                    if let Some(reply) = reply {
                        let _ = c.read(&mut [0u8; 4]);
                        let _ = c.write_all(reply);
                    } else {
                        silent.push(c);
                    }
                }
            });
            let route = || Ok(Some(addr));
            let mut https = Https::new(&route);
            https.until = Instant::now() + Duration::from_secs(2);
            let e = https.get(LATEST_URL).unwrap_err().to_string();
            assert!(e.contains(&addr.to_string()), "{reply:?}: {e}");
        }
    }

    #[test]
    fn the_settings_are_asked_before_each_request() {
        // The first request goes through Tor; then Tor is turned off, then the settings are gone.
        let (tor, asked) = crate::tor::tests::stand_in();
        let answers = std::cell::RefCell::new(vec![
            Err(UpdateError::NotAsked("no settings".to_owned())),
            Ok(None),
            Ok(Some(tor)),
        ]);
        let route = || answers.borrow_mut().pop().unwrap();
        let mut https = Https::new(&route);
        // Refused before any connection when it is direct.
        let url = "http://127.0.0.1:9/latest.json";
        assert!(https.get(LATEST_URL).is_err());
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(https.get(url).is_err());
        assert_eq!(
            https.get(LATEST_URL),
            Err(UpdateError::NotAsked("no settings".to_owned()))
        );
        assert_eq!(asked.lock().unwrap().len(), 1);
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
            let dir = TempDir::new("update-no-keys");
            let store = dir.path().join(SIGNERS_FILE);
            assert_eq!(
                check(1_700_000_000, &store, &|| Ok(None), &mut |_| {}),
                Ok(None)
            );
            assert!(signer_lines().is_empty());
            assert!(!store.exists());
        }
    }

    #[test]
    fn every_built_in_signer_line_is_usable() {
        // A line the check cannot read would silently drop a key: a release key of another type
        // than ssh-ed25519, or an option it does not know, fails here instead.
        for line in signer_lines() {
            assert!(parse_signer_line(line).is_ok(), "{line}");
        }
    }

    #[test]
    fn the_real_fetcher_refuses_plain_http() {
        // Refused before any connection is made (and 127.0.0.1's discard port besides).
        assert_eq!(
            Https::new(&|| Ok(None)).get("http://127.0.0.1:9/latest.json"),
            Err(UpdateError::Network(
                "an address other than https://".to_owned()
            ))
        );
    }

    /// By hand: `cargo test --lib update::tests::the_real_fetcher -- --ignored`, with
    /// `LTR_UPDATE_TEST_URL` set to another `https://` file while lataris.com does not serve one.
    #[test]
    #[ignore = "network: one GET of LATEST_URL or LTR_UPDATE_TEST_URL"]
    fn the_real_fetcher_reaches_a_website_over_https() {
        let url = std::env::var("LTR_UPDATE_TEST_URL").unwrap_or_else(|_| LATEST_URL.to_owned());
        match Https::new(&|| Ok(None)).get(&url) {
            Ok(body) => assert!(!body.is_empty() && body.len() <= MAX_BODY),
            // An HTTP status means TLS worked: the certificate was checked against the roots.
            Err(UpdateError::Network(m)) => assert!(m.starts_with("HTTP status"), "{m}"),
            Err(e) => panic!("{e}"),
        }
    }

    // ---- The fetch, with throwaway keys and files in memory (no network) ----

    /// A throwaway ed25519 release key.
    struct TestKey {
        name: String,
        private: ssh_key::PrivateKey,
    }

    impl TestKey {
        fn new(name: &str) -> Self {
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).unwrap();
            Self {
                name: name.to_owned(),
                private: ssh_key::private::Ed25519Keypair::from_seed(&seed).into(),
            }
        }

        /// `ssh-ed25519 AAAA…`.
        fn public(&self) -> String {
            self.private
                .public_key()
                .to_openssh()
                .unwrap()
                .trim()
                .to_owned()
        }

        /// Its line in `contrib/release-signers`.
        fn line(&self) -> String {
            format!(
                "{} namespaces=\"lataris-release,lataris-update\" {}",
                self.name,
                self.public()
            )
        }

        fn sign_in(&self, namespace: &str, body: &[u8]) -> Vec<u8> {
            self.private
                .sign(namespace, HashAlg::Sha512, body)
                .unwrap()
                .to_pem(ssh_key::LineEnding::LF)
                .unwrap()
                .into_bytes()
        }

        /// What `ssh-keygen -Y sign -n lataris-update` makes.
        fn sign(&self, body: &[u8]) -> Vec<u8> {
            self.sign_in(SIGNATURE_NAMESPACE, body)
        }
    }

    /// The website, in memory: what is not there is a 404.
    #[derive(Default)]
    struct Site {
        files: std::collections::HashMap<String, Vec<u8>>,
        asked: Vec<String>,
    }

    impl Site {
        fn new(latest: &[u8]) -> Self {
            let mut s = Self::default();
            s.files.insert(LATEST_URL.to_owned(), latest.to_vec());
            s
        }

        /// The signature file of signer `name`.
        fn sig(mut self, name: &str, sig: Vec<u8>) -> Self {
            self.files
                .insert(format!("{SIGNATURE_URL_PREFIX}{name}.sig"), sig);
            self
        }

        /// `latest.json` signed by each of `keys`, each under its own name.
        fn signed(latest: &[u8], keys: &[&TestKey]) -> Self {
            keys.iter()
                .fold(Self::new(latest), |s, k| s.sig(&k.name, k.sign(latest)))
        }
    }

    impl Fetch for Site {
        fn get(&mut self, url: &str) -> Result<Vec<u8>, UpdateError> {
            self.asked.push(url.to_owned());
            self.files
                .get(url)
                .cloned()
                .ok_or_else(|| UpdateError::Network("HTTP status 404".into()))
        }
    }

    /// A time after every date below: 2027-01-15.
    const NOW: u64 = 1_800_000_000;

    fn latest(version: &str) -> Vec<u8> {
        format!("{{\n  \"date\": \"2026-11-23\",\n  \"version\": \"{version}\"\n}}\n").into_bytes()
    }

    fn latest_next(version: &str, next: &[&TestKey]) -> Vec<u8> {
        let next: Vec<_> = next
            .iter()
            .map(|k| serde_json::json!({"key": k.public(), "name": k.name}))
            .collect();
        serde_json::to_vec_pretty(&serde_json::json!({
            "date": "2026-11-23",
            "signers_next": next,
            "version": version,
        }))
        .unwrap()
    }

    fn lines(keys: &[&TestKey]) -> Vec<String> {
        keys.iter().map(|k| k.line()).collect()
    }

    /// A check by an app of version `running` that trusts `signers`, keeping learned keys in
    /// `store`.
    fn run_as(
        site: &mut Site,
        running: &str,
        signers: &[String],
        store: &Path,
    ) -> Result<Option<Version>, UpdateError> {
        run_built(site, running, None, signers, store).map(|n| n.map(Notice::version))
    }

    /// [`run_as`] by an app built at `built` ([`build_epoch`]), with what it would announce.
    fn run_built(
        site: &mut Site,
        running: &str,
        built: Option<u64>,
        signers: &[String],
        store: &Path,
    ) -> Result<Option<Notice>, UpdateError> {
        let signers: Vec<&str> = signers.iter().map(String::as_str).collect();
        check_with(site, NOW, v(running), built, &signers, store, &mut |_| {})
    }

    fn run(
        site: &mut Site,
        signers: &[String],
        store: &Path,
    ) -> Result<Option<Version>, UpdateError> {
        run_as(site, "0.1.0", signers, store)
    }

    fn rejected(r: Result<Option<Version>, UpdateError>) -> String {
        match r {
            Err(UpdateError::Rejected(why)) => why,
            other => panic!("expected a rejection, got {other:?}"),
        }
    }

    fn store(dir: &TempDir) -> PathBuf {
        dir.path().join(SIGNERS_FILE)
    }

    #[test]
    fn two_valid_signatures_announce_a_newer_version() {
        let dir = TempDir::new("update-two");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let body = latest("0.2.0");
        let mut site = Site::signed(&body, &[&a, &b]);
        assert_eq!(
            run(&mut site, &lines(&[&a, &b]), &store(&dir)),
            Ok(Some(v("0.2.0")))
        );
        assert_eq!(
            site.asked,
            [
                LATEST_URL.to_owned(),
                format!("{SIGNATURE_URL_PREFIX}alice.sig"),
                format!("{SIGNATURE_URL_PREFIX}bob.sig"),
            ]
        );
        assert!(!store(&dir).exists(), "no signers_next, nothing kept");
    }

    #[test]
    fn a_missing_signature_does_not_stop_the_others_and_two_are_enough() {
        let dir = TempDir::new("update-missing");
        let (a, x, b, c) = (
            TestKey::new("alice"),
            TestKey::new("xavier"),
            TestKey::new("bob"),
            TestKey::new("carol"),
        );
        let body = latest("0.2.0");
        let mut site = Site::signed(&body, &[&a, &b, &c]);
        assert_eq!(
            run(&mut site, &lines(&[&a, &x, &b, &c]), &store(&dir)),
            Ok(Some(v("0.2.0")))
        );
        assert!(
            !site.asked.iter().any(|u| u.ends_with("carol.sig")),
            "two keys are enough: {:?}",
            site.asked
        );
    }

    #[test]
    fn one_signature_is_not_enough() {
        let dir = TempDir::new("update-one");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let body = latest("0.2.0");
        let mut site = Site::signed(&body, &[&a]);
        let why = rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
        assert!(why.contains("1 distinct key"), "{why}");
    }

    #[test]
    fn a_signature_in_another_namespace_does_not_count() {
        let dir = TempDir::new("update-ns");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let body = latest("0.2.0");
        // bob's signature is one of SHA256SUMS's kind: valid, but not for the update file.
        let mut site = Site::new(&body)
            .sig("alice", a.sign(&body))
            .sig("bob", b.sign_in("lataris-release", &body));
        rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
    }

    #[test]
    fn a_key_whose_line_leaves_out_the_update_namespace_does_not_count() {
        let dir = TempDir::new("update-line-ns");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let body = latest("0.2.0");
        let release_only = format!("bob namespaces=\"lataris-release\" {}", b.public());
        let mut site = Site::signed(&body, &[&a, &b]);
        rejected(run(&mut site, &[a.line(), release_only], &store(&dir)));
        // A line without namespaces= allows every namespace, as for ssh-keygen.
        let any = format!("bob {}", b.public());
        let mut site = Site::signed(&body, &[&a, &b]);
        assert_eq!(
            run(&mut site, &[a.line(), any], &store(&dir)),
            Ok(Some(v("0.2.0")))
        );
    }

    #[test]
    fn changed_bytes_break_the_signatures() {
        let dir = TempDir::new("update-tamper");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let body = latest("0.2.0");
        for served in [
            latest("9.2.0"),
            body[..body.len() - 1].to_vec(),
            [body.as_slice(), b" "].concat(),
        ] {
            let mut site = Site::new(&served)
                .sig("alice", a.sign(&body))
                .sig("bob", b.sign(&body));
            rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
        }
        // A signature file that is not one.
        let mut site = Site::new(&body).sig("alice", a.sign(&body)).sig(
            "bob",
            b"-----BEGIN SSH SIGNATURE-----\nAAAA\n-----END SSH SIGNATURE-----\n".to_vec(),
        );
        rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
    }

    #[test]
    fn one_key_counts_once() {
        let dir = TempDir::new("update-same-key");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let body = latest("0.2.0");
        // alice signs twice, once as bob.
        let mut site = Site::new(&body)
            .sig("alice", a.sign(&body))
            .sig("bob", a.sign(&body));
        rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
        // One key listed under two names.
        let twice = [a.line(), format!("bob {}", a.public())];
        let mut site = Site::new(&body)
            .sig("alice", a.sign(&body))
            .sig("bob", a.sign(&body));
        rejected(run(&mut site, &twice, &store(&dir)));
    }

    #[test]
    fn a_key_not_built_in_does_not_count() {
        let dir = TempDir::new("update-stranger");
        let (a, b, m) = (
            TestKey::new("alice"),
            TestKey::new("bob"),
            TestKey::new("bob"),
        );
        let body = latest("0.2.0");
        // mallory signs as bob.
        let mut site = Site::new(&body)
            .sig("alice", a.sign(&body))
            .sig("bob", m.sign(&body));
        rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
    }

    #[test]
    fn a_signed_file_with_more_than_date_and_version_is_refused_without_echoing_it() {
        let dir = TempDir::new("update-fields");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        for body in [
            br#"{"date": "2026-11-23", "version": "0.2.0", "notice": "get it at https://evil.example"}"#.to_vec(),
            br#"{"date": "2026-11-23", "version": "0.2.0", "version": "9.9.9"}"#.to_vec(),
            br#"{"date": "2026-11-23", "version": "0.2.0", "signers_next": null}"#.to_vec(),
            br#"{"date": "2026-11-23", "version": "0.2.0", "signers_next": []}"#.to_vec(),
            br#"{"date": "2026-11-23"}"#.to_vec(),
            br#"["2026-11-23", "0.2.0"]"#.to_vec(),
            br#"{"date": "2026-11-23", "version": "0.2.0"} trailing"#.to_vec(),
            br#"{"date": "2026-11-23", "version": "0.2.0-evil.example"}"#.to_vec(),
            br#"{"date": "2026-11-23", "version": 2}"#.to_vec(),
        ] {
            let mut site = Site::signed(&body, &[&a, &b]);
            let why = rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
            assert!(!why.contains("evil") && !why.contains("notice"), "{why}");
        }
    }

    #[test]
    fn an_older_signed_file_served_again_is_refused_and_a_later_one_is_not() {
        let dir = TempDir::new("update-replay");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let keys = lines(&[&a, &b]);
        let dated = |d: &str, version: &str| {
            format!(r#"{{"date": "{d}", "version": "{version}"}}"#).into_bytes()
        };
        let check = |body: &[u8]| run(&mut Site::signed(body, &[&a, &b]), &keys, &store(&dir));
        assert_eq!(check(&dated("2026-12-01", "0.3.0")), Ok(Some(v("0.3.0"))));
        // The file of an older release, validly signed, served again to hide the newer one.
        let why = rejected(check(&dated("2026-11-01", "0.2.0")));
        assert!(why.contains("older"), "{why}");
        // A restart remembers it.
        let why = rejected(check(&dated("2026-11-01", "0.2.0")));
        assert!(why.contains("older"), "{why}");
        // A later file that names a lower version (a release withdrawn) is taken; the old one is not.
        assert_eq!(check(&dated("2026-12-05", "0.2.1")), Ok(Some(v("0.2.1"))));
        rejected(check(&dated("2026-11-01", "0.2.0")));
        assert_eq!(check(&dated("2026-12-05", "0.3.0")), Ok(Some(v("0.3.0"))));
    }

    /// 2026-12-14 21:30 UTC, and 2026-12-17 09:15 UTC: the commit times of two builds of one version.
    const FIRST_BUILD: u64 = 1_797_283_800;
    const CORRECTED_BUILD: u64 = 1_797_498_900;

    #[test]
    fn a_later_date_of_the_same_version_is_a_corrected_build_for_older_builds_only() {
        let dir = TempDir::new("update-corrected");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let keys = lines(&[&a, &b]);
        // What scripts/release.sh writes for the corrected build: the UTC day of its commit time.
        let body = br#"{"date": "2026-12-17", "version": "0.1.1"}"#;
        let day = day_start("2026-12-17").unwrap();
        let check = |built: Option<u64>, store: &Path| {
            run_built(
                &mut Site::signed(body, &[&a, &b]),
                "0.1.1",
                built,
                &keys,
                store,
            )
        };
        // The build of 2026-12-14 hears of it.
        assert_eq!(
            check(Some(FIRST_BUILD), &store(&dir)),
            Ok(Some(Notice::Corrected(v("0.1.1"), day)))
        );
        // The corrected build itself does not announce itself, although latest.json was written
        // after it was built: both sides are its commit time.
        let fresh = TempDir::new("update-corrected-fresh");
        assert_eq!(check(Some(CORRECTED_BUILD), &store(&fresh)), Ok(None));
        // Nor does a development build, which has no commit time.
        assert_eq!(check(None, &store(&fresh)), Ok(None));
        // A higher version is announced as before, whatever the build's time.
        let higher = br#"{"date": "2026-12-17", "version": "0.1.2"}"#;
        assert_eq!(
            run_built(
                &mut Site::signed(higher, &[&a, &b]),
                "0.1.1",
                Some(CORRECTED_BUILD),
                &keys,
                &store(&fresh)
            ),
            Ok(Some(Notice::Newer(v("0.1.2"))))
        );
    }

    #[test]
    fn the_older_file_of_the_same_version_served_again_is_refused() {
        let dir = TempDir::new("update-corrected-replay");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let keys = lines(&[&a, &b]);
        let dated = |d: &str| format!(r#"{{"date": "{d}", "version": "0.1.1"}}"#).into_bytes();
        let check = |body: &[u8]| {
            run_built(
                &mut Site::signed(body, &[&a, &b]),
                "0.1.1",
                Some(FIRST_BUILD),
                &keys,
                &store(&dir),
            )
        };
        assert!(matches!(
            check(&dated("2026-12-17")),
            Ok(Some(Notice::Corrected(..)))
        ));
        // The first build's file, validly signed, served again to hide the corrected build.
        let why = rejected(check(&dated("2026-12-14")).map(|n| n.map(Notice::version)));
        assert!(why.contains("older"), "{why}");
        // The same file again is taken.
        assert!(matches!(
            check(&dated("2026-12-17")),
            Ok(Some(Notice::Corrected(..)))
        ));
    }

    #[test]
    fn notices_compare_whole_utc_days_of_the_commit_time() {
        let day = |d: &str| day_start(d).unwrap();
        let n = |built: Option<u64>, version: &str, date: &str| {
            notice(v("0.1.1"), built, v(version), day(date))
        };
        assert_eq!(
            n(Some(FIRST_BUILD), "0.1.1", "2026-12-14"),
            None,
            "the same day"
        );
        assert_eq!(
            n(Some(FIRST_BUILD), "0.1.1", "2026-12-15"),
            Some(Notice::Corrected(v("0.1.1"), day("2026-12-15")))
        );
        assert_eq!(
            n(Some(CORRECTED_BUILD), "0.1.1", "2026-12-14"),
            None,
            "an older file"
        );
        assert_eq!(
            n(Some(FIRST_BUILD), "0.1.0", "2026-12-20"),
            None,
            "a lower version"
        );
        assert_eq!(n(None, "0.1.1", "2027-01-01"), None, "a development build");
        assert_eq!(
            n(None, "0.2.0", "2026-12-01"),
            Some(Notice::Newer(v("0.2.0")))
        );
    }

    #[test]
    fn the_date_is_a_real_day_not_in_the_future() {
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let dated = |d: &str| format!(r#"{{"date": "{d}", "version": "0.2.0"}}"#).into_bytes();
        // NOW is 2027-01-15 08:00 UTC: the next day is within the skew, the one after is not.
        for (date, ok) in [
            ("2027-01-15", true),
            ("2027-01-16", true),
            ("2027-01-17", false),
            ("2030-01-01", false),
            ("2024-02-29", true),
            ("2026-02-29", false),
            ("2026-13-01", false),
            ("2026-04-31", false),
            ("2026-1-05", false),
            ("2026-01-05T00:00", false),
            ("", false),
        ] {
            let body = dated(date);
            let mut site = Site::signed(&body, &[&a, &b]);
            // A store of its own for each: an earlier day of the same version after a later one would be
            // an old file served again.
            let fresh = TempDir::new("update-date-case");
            let r = run(&mut site, &lines(&[&a, &b]), &store(&fresh));
            assert_eq!(r.is_ok(), ok, "{date}: {r:?}");
        }
    }

    #[test]
    fn an_older_or_equal_version_gives_no_notice() {
        let dir = TempDir::new("update-older");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        for (served, running) in [("0.1.0", "0.1.0"), ("0.0.9", "0.1.0"), ("1.0.0", "1.0.1")] {
            let body = latest(served);
            let mut site = Site::signed(&body, &[&a, &b]);
            assert_eq!(
                run_as(&mut site, running, &lines(&[&a, &b]), &store(&dir)),
                Ok(None)
            );
        }
    }

    #[test]
    fn a_body_over_the_limit_is_refused_even_when_signed() {
        let dir = TempDir::new("update-size");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let pad = |n: usize| {
            let mut body = latest("0.2.0");
            body.resize(n, b' ');
            body
        };
        let mut site = Site::signed(&pad(MAX_BODY), &[&a, &b]);
        assert_eq!(
            run(&mut site, &lines(&[&a, &b]), &store(&dir)),
            Ok(Some(v("0.2.0")))
        );
        let mut site = Site::signed(&pad(MAX_BODY + 1), &[&a, &b]);
        rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
        // An oversized signature file is not read as one.
        let body = latest("0.2.0");
        let mut big = a.sign(&body);
        big.resize(MAX_BODY + 1, b'\n');
        let mut site = Site::new(&body).sig("alice", big).sig("bob", b.sign(&body));
        rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
    }

    #[test]
    fn signatures_made_by_ssh_keygen_are_accepted() {
        // Two throwaway keys, made and used once with OpenSSH 10.6:
        // `ssh-keygen -Y sign -f k -n lataris-update latest.json`.
        const ONE: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPwM8k9DhxrcU0m2dlAMzcA36ugGIQxKu5GnN6PRuy7+";
        const TWO: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAjqOM0Q3fhpGPB06Kx9fzToS2IrtSezewhfblM2K/cM";
        const SIG_ONE: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAg/AzyT0OHGtxTSbZ2UAzNwDfq6A
YhDEq7kac3o9G7Lv4AAAAObGF0YXJpcy11cGRhdGUAAAAAAAAABnNoYTUxMgAAAFMAAAAL
c3NoLWVkMjU1MTkAAABAYRyvVndsA3eFm/oiI+C3LQS0lTEMsoyxSN8QzIHORcq4T5mFgM
GFgAPOZX3UPDRLh5iNMmQLobN1vyUpCiNADQ==
-----END SSH SIGNATURE-----
";
        const SIG_TWO: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgCOo4zRDd+GkY8HTorH1/NOhLYi
u1J7N7CF9uUzYr9wwAAAAObGF0YXJpcy11cGRhdGUAAAAAAAAABnNoYTUxMgAAAFMAAAAL
c3NoLWVkMjU1MTkAAABAizQqsL3H5WT26G1MbTDEMpy1VCdS7VLhw2YT1fBYU4IrQNlKuy
75533TjuORY9Sl2jWAEUtbgqJV/FbsXBXXCg==
-----END SSH SIGNATURE-----
";
        let dir = TempDir::new("update-openssh");
        let body = latest("0.1.0");
        let signers = [
            format!("one namespaces=\"lataris-release,lataris-update\" {ONE} throwaway"),
            format!("two namespaces=\"lataris-release,lataris-update\" {TWO} throwaway2"),
        ];
        let mut site = Site::new(&body)
            .sig("one", SIG_ONE.into())
            .sig("two", SIG_TWO.into());
        assert_eq!(
            run_as(&mut site, "0.0.9", &signers, &store(&dir)),
            Ok(Some(v("0.1.0")))
        );
    }

    #[test]
    fn signer_lines_are_read_as_ssh_keygen_reads_them() {
        let k = TestKey::new("alice").public();
        let usable = |l: &str| parse_signer_line(l).map(|s| s.map(|s| s.name));
        let alice = Ok(Some("alice".to_owned()));
        assert_eq!(
            usable(&format!(
                "alice namespaces=\"lataris-release,lataris-update\" {k} a comment"
            )),
            alice
        );
        assert_eq!(usable(&format!("alice {k}")), alice);
        assert_eq!(
            usable(&format!("  alice\tNamespaces=\"lataris-update\"  {k}")),
            alice
        );
        assert_eq!(
            usable(&format!("alice namespaces=\"lataris-release\" {k}")),
            Ok(None)
        );
        assert_eq!(
            usable(&format!("alice namespaces=\"lataris-*\" {k}")),
            Ok(None),
            "no patterns"
        );
        for bad in [
            format!("alice cert-authority {k}"),
            format!("alice valid-before=\"20300101\" {k}"),
            format!("alice namespaces=\"lataris-update\",unknown {k}"),
            format!("alice namespaces=\"lataris-update\",namespaces=\"x\" {k}"),
            format!("alice namespaces=lataris-update {k}"),
            format!("alice namespaces=\"lataris-update {k}"),
            format!("alice,bob {k}"),
            format!("\"alice\" {k}"),
            format!("a/b {k}"),
            format!("{} {k}", "a".repeat(65)),
            "alice ssh-ed25519 AAAAnotakey".to_owned(),
            "alice ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC7".to_owned(),
            // The base64 of an ed25519 key under another type's name.
            format!("alice ssh-rsa {}", &k["ssh-ed25519 ".len()..]),
            "alice".to_owned(),
            String::new(),
        ] {
            assert!(parse_signer_line(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn signers_next_is_checked_like_the_rest() {
        let dir = TempDir::new("update-next-bad");
        let (a, b, c) = (
            TestKey::new("alice"),
            TestKey::new("bob"),
            TestKey::new("carol"),
        );
        let with_next = |next: serde_json::Value| {
            serde_json::to_vec(&serde_json::json!({
                "date": "2026-11-23", "version": "0.2.0", "signers_next": next
            }))
            .unwrap()
        };
        let too_many: Vec<_> = (0..=MAX_SIGNERS)
            .map(
                |i| serde_json::json!({"key": TestKey::new("k").public(), "name": format!("k{i}")}),
            )
            .collect();
        for next in [
            serde_json::json!([{"key": "ssh-ed25519 AAAAnotakey", "name": "carol"}]),
            serde_json::json!([{"key": format!("{} comment", c.public()), "name": "carol"}]),
            serde_json::json!([{"key": c.public(), "name": "carol/x"}]),
            serde_json::json!([{"key": c.public(), "name": "carol", "url": "x"}]),
            // An entry as an array: what serde would read field by field.
            serde_json::json!([[c.public(), "carol"]]),
            serde_json::json!({"key": c.public(), "name": "carol"}),
            serde_json::json!([{"key": c.public(), "name": "carol"}, {"key": c.public(), "name": "dave"}]),
            serde_json::json!([{"key": c.public(), "name": "carol"}, {"key": a.public(), "name": "carol"}]),
            serde_json::Value::Array(too_many),
        ] {
            let body = with_next(next.clone());
            let mut site = Site::signed(&body, &[&a, &b]);
            rejected(run(&mut site, &lines(&[&a, &b]), &store(&dir)));
            assert!(!store(&dir).exists(), "{next}");
        }
    }

    #[test]
    fn a_rotation_signed_by_one_key_is_refused() {
        let dir = TempDir::new("update-rotate-one");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let (c, d) = (TestKey::new("carol"), TestKey::new("dave"));
        let built_in = lines(&[&a, &b]);
        let body = latest_next("0.2.0", &[&c, &d]);
        let mut site = Site::signed(&body, &[&a]);
        rejected(run(&mut site, &built_in, &store(&dir)));
        assert!(!store(&dir).exists());
        // The keys it named are not trusted: their release is refused.
        let body = latest("0.3.0");
        let mut site = Site::signed(&body, &[&c, &d]);
        rejected(run(&mut site, &built_in, &store(&dir)));
        // Nor is one built-in key with one of them.
        let mut site = Site::signed(&body, &[&a, &c]);
        rejected(run(&mut site, &built_in, &store(&dir)));
    }

    #[test]
    fn a_rotation_signed_by_two_keys_trusts_the_next_keys() {
        let dir = TempDir::new("update-rotate");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let (c, d) = (TestKey::new("carol"), TestKey::new("dave"));
        let built_in = lines(&[&a, &b]);
        let body = latest_next("0.2.0", &[&c, &d]);
        let mut site = Site::signed(&body, &[&a, &b]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.2.0")))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store(&dir)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // The next release, signed by the new keys only.
        let body = latest("0.3.0");
        let mut site = Site::signed(&body, &[&c, &d]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.3.0")))
        );
        assert!(site.asked.iter().any(|u| u.ends_with("carol.sig")));
        // Still two keys: one new key alone is not enough, one new and one built-in key are.
        let mut site = Site::signed(&body, &[&c]);
        rejected(run(&mut site, &built_in, &store(&dir)));
        let mut site = Site::signed(&body, &[&a, &d]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.3.0")))
        );
    }

    #[test]
    fn learned_keys_are_replaced_only_by_a_newer_release() {
        let dir = TempDir::new("update-rotate-replay");
        let (alice, bob) = (TestKey::new("alice"), TestKey::new("bob"));
        let (carol, dave) = (TestKey::new("carol"), TestKey::new("dave"));
        let (erin, frank) = (TestKey::new("erin"), TestKey::new("frank"));
        let built_in = lines(&[&alice, &bob]);
        let body = latest_next("0.3.0", &[&carol, &dave]);
        let mut site = Site::signed(&body, &[&alice, &bob]);
        run(&mut site, &built_in, &store(&dir)).unwrap();
        // An older signed file, replayed, names other keys: they are not taken.
        let old = latest_next("0.2.0", &[&erin, &frank]);
        let mut site = Site::signed(&old, &[&alice, &bob]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.2.0")))
        );
        let body = latest("0.4.0");
        let mut site = Site::signed(&body, &[&erin, &frank]);
        rejected(run(&mut site, &built_in, &store(&dir)));
        let mut site = Site::signed(&body, &[&carol, &dave]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.4.0")))
        );
        // A newer release names erin and frank: they replace carol and dave.
        let body = latest_next("0.5.0", &[&erin, &frank]);
        let mut site = Site::signed(&body, &[&carol, &dave]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.5.0")))
        );
        let body = latest("0.6.0");
        let mut site = Site::signed(&body, &[&erin, &frank]);
        assert_eq!(
            run(&mut site, &built_in, &store(&dir)),
            Ok(Some(v("0.6.0")))
        );
        let mut site = Site::signed(&body, &[&carol, &dave]);
        rejected(run(&mut site, &built_in, &store(&dir)));
    }

    #[test]
    fn a_rotation_older_than_this_app_is_not_taken() {
        let dir = TempDir::new("update-rotate-old");
        let (a, b) = (TestKey::new("alice"), TestKey::new("bob"));
        let (c, d) = (TestKey::new("carol"), TestKey::new("dave"));
        let built_in = lines(&[&a, &b]);
        let body = latest_next("0.2.0", &[&c, &d]);
        let mut site = Site::signed(&body, &[&a, &b]);
        assert_eq!(
            run_as(&mut site, "0.5.0", &built_in, &store(&dir)),
            Ok(None)
        );
        assert!(!store(&dir).exists());
    }

    #[test]
    fn learned_keys_belong_to_the_built_in_keys_that_vouched_for_them() {
        let dir = TempDir::new("update-rotate-bound");
        let (alice, bob, xavier) = (
            TestKey::new("alice"),
            TestKey::new("bob"),
            TestKey::new("xavier"),
        );
        let (carol, dave) = (TestKey::new("carol"), TestKey::new("dave"));
        let body = latest_next("0.2.0", &[&carol, &dave]);
        let mut site = Site::signed(&body, &[&alice, &bob]);
        run(&mut site, &lines(&[&alice, &bob]), &store(&dir)).unwrap();
        // A build with other keys built in does not take what the old ones vouched for.
        let body = latest("0.3.0");
        let mut site = Site::signed(&body, &[&carol, &dave]);
        rejected(run(&mut site, &lines(&[&alice, &xavier]), &store(&dir)));
        // A damaged file of learned keys is ignored, not trusted.
        std::fs::write(store(&dir), b"{\"built_in\": [").unwrap();
        let mut site = Site::signed(&body, &[&carol, &dave]);
        rejected(run(&mut site, &lines(&[&alice, &bob]), &store(&dir)));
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
