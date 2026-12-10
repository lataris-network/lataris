//! HTTP Basic authentication. The node writes `__cookie__:<64 hex chars>` to
//! `<datadir>/<network>/.cookie` (mode 0600; on Windows an owner-only ACL) at start and removes it
//! on exit: anyone who can read the file can use the whole RPC; nobody else can. Fixed
//! credentials (`--rpcuser`/`--rpcpassword`) replace the cookie and have the same rights.
//!
//! Services that need only part of the API get users of their own (`--rpcauth`, [`RpcAuthEntry`]):
//! a name, a [`Role`] and a salted HMAC-SHA256 of the password, so the node's configuration never
//! holds a password. `lataris-cli rpcauth <name> <role>` makes one ([`RpcAuthEntry::generate`]).

use std::fs;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::login_limit::{Gate, LoginLimiter};

/// The cookie user name.
pub const COOKIE_USER: &str = "__cookie__";
/// The cookie file name inside the network data directory.
pub const COOKIE_FILE: &str = ".cookie";
/// Bytes of salt in an `--rpcauth` entry.
pub const RPCAUTH_SALT_LEN: usize = 16;
/// Bytes of the random password `lataris-cli rpcauth` makes.
pub const RPCAUTH_PASSWORD_LEN: usize = 32;
/// The longest `--rpcauth` user name.
pub const MAX_USER_NAME: usize = 64;

/// What an RPC user may call. Every role may call the [`Role::Read`] methods; [`Role::Mining`]
/// and [`Role::Wallet`] add their own; [`Role::Admin`] may call everything. The method table is
/// [`crate::access::METHOD_ROLES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Methods that change nothing: no node state, mempool, peers, bans or files.
    Read,
    /// Read, and block templates and block submission (`ltr-miner`, `ltr-pool`).
    Mining,
    /// Read, and transaction broadcast (`ltr-walletd`).
    Wallet,
    /// Everything: the cookie and `--rpcuser`/`--rpcpassword`.
    Admin,
}

impl Role {
    /// Every role.
    pub const ALL: [Self; 4] = [Self::Read, Self::Mining, Self::Wallet, Self::Admin];

    /// The role's name in `--rpcauth`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Mining => "mining",
            Self::Wallet => "wallet",
            Self::Admin => "admin",
        }
    }

    /// The role named `s`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name() == s)
    }

    /// Whether a user with this role may call a method that needs `needed`.
    pub const fn allows(self, needed: Self) -> bool {
        matches!(
            (self, needed),
            (Self::Admin, _)
                | (_, Self::Read)
                | (Self::Mining, Self::Mining)
                | (Self::Wallet, Self::Wallet)
        )
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Who sent an authenticated request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcUser {
    /// The user name (`__cookie__` for the cookie).
    pub name: String,
    /// What the user may call.
    pub role: Role,
}

/// One `--rpcauth` user: `<name>:<role>:<salt hex>$<HMAC-SHA256 hex>`, the HMAC keyed with the
/// salt's bytes over the password's UTF-8 bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct RpcAuthEntry {
    name: String,
    role: Role,
    salt: [u8; RPCAUTH_SALT_LEN],
    hmac: [u8; 32],
}

impl std::fmt::Debug for RpcAuthEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcAuthEntry")
            .field("name", &self.name)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

/// HMAC-SHA256 of `password` under `salt`, as `--rpcauth` stores it.
pub fn rpcauth_hmac(salt: &[u8], password: &str) -> [u8; 32] {
    // HMAC takes a key of any length: this never fails.
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(salt) else {
        return [0; 32];
    };
    mac.update(password.as_bytes());
    mac.finalize().into_bytes().into()
}

fn check_user_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_USER_NAME {
        return Err(format!(
            "an RPC user name has 1 to {MAX_USER_NAME} characters"
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "RPC user name {name:?}: use letters, digits, '-', '_' and '.' only"
        ));
    }
    if name == COOKIE_USER {
        return Err(format!("{COOKIE_USER} is the cookie's user name"));
    }
    Ok(())
}

impl RpcAuthEntry {
    /// A user `name` with `role` whose password is `password`, under a fresh random salt.
    pub fn new(name: &str, role: Role, password: &str) -> Result<Self, String> {
        check_user_name(name)?;
        let mut salt = [0u8; RPCAUTH_SALT_LEN];
        getrandom::fill(&mut salt).map_err(|e| format!("no randomness available: {e}"))?;
        Ok(Self {
            name: name.to_owned(),
            role,
            salt,
            hmac: rpcauth_hmac(&salt, password),
        })
    }

    /// A user `name` with `role` and a fresh random password of [`RPCAUTH_PASSWORD_LEN`] bytes,
    /// in hex: `(password, entry)`.
    pub fn generate(name: &str, role: Role) -> Result<(String, Self), String> {
        let mut secret = [0u8; RPCAUTH_PASSWORD_LEN];
        getrandom::fill(&mut secret).map_err(|e| format!("no randomness available: {e}"))?;
        let password = hex::encode(secret);
        let entry = Self::new(name, role, &password)?;
        Ok((password, entry))
    }

    /// The user name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The user's role.
    pub const fn role(&self) -> Role {
        self.role
    }

    /// Whether `password` is this user's, compared in constant time.
    pub fn verify(&self, password: &str) -> bool {
        #[cfg(test)]
        probe::VERIFIES.with(|v| v.set(v.get().saturating_add(1)));
        constant_time_eq(&rpcauth_hmac(&self.salt, password), &self.hmac)
    }

    /// The value of `--rpcauth` (or of an `rpcauth` entry in `lataris.toml`) for this user.
    pub fn line(&self) -> String {
        format!(
            "{}:{}:{}${}",
            self.name,
            self.role,
            hex::encode(self.salt),
            hex::encode(self.hmac)
        )
    }
}

impl std::str::FromStr for RpcAuthEntry {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        const FORM: &str = "<name>:<role>:<salt-hex>$<hmac-sha256-hex>";
        let bad = |why: String| format!("--rpcauth: {why} (expected {FORM})");
        let mut parts = s.splitn(3, ':');
        let (Some(name), Some(role), Some(secret)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(bad("missing fields".into()));
        };
        check_user_name(name).map_err(bad)?;
        let role = Role::parse(role).ok_or_else(|| {
            bad(format!(
                "unknown role {role:?} for {name} (roles: read, mining, wallet, admin)"
            ))
        })?;
        let (salt, hmac) = secret
            .split_once('$')
            .ok_or_else(|| bad(format!("no '$' between salt and HMAC for {name}")))?;
        let salt: [u8; RPCAUTH_SALT_LEN] = hex::decode(salt)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| {
            bad(format!(
                "the salt of {name} must be {} hex characters",
                RPCAUTH_SALT_LEN * 2
            ))
        })?;
        let hmac: [u8; 32] = hex::decode(hmac)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| bad(format!("the HMAC of {name} must be 64 hex characters")))?;
        Ok(Self {
            name: name.to_owned(),
            role,
            salt,
            hmac,
        })
    }
}

/// Parse every `--rpcauth` value; a name given twice is refused.
pub fn parse_rpcauth(values: &[String]) -> Result<Vec<RpcAuthEntry>, String> {
    let mut out: Vec<RpcAuthEntry> = Vec::with_capacity(values.len());
    for v in values {
        let e: RpcAuthEntry = v.parse()?;
        if out.iter().any(|o| o.name == e.name) {
            return Err(format!(
                "--rpcauth: the user {} is given more than once",
                e.name
            ));
        }
        out.push(e);
    }
    Ok(out)
}

/// Accepted credentials. Nothing secret is kept as given: each secret is held as an HMAC under
/// a key drawn at random when the [`Auth`] is made, and what a request presents is put through
/// the same HMAC before a constant-time compare of the two 32-byte results. The time a check
/// takes so reveals neither how long a secret is nor how much of a guess was right, and an
/// unknown `--rpcauth` user name costs the same work as a known one.
pub struct Auth {
    /// The key of every HMAC below (random, this process only).
    key: [u8; 32],
    /// The administrator's user name (`__cookie__`, or `--rpcuser`).
    admin_name: String,
    /// HMAC of `user:password` of the administrator; `None`: nobody signs in as the
    /// administrator (an empty `--rpcpassword`).
    admin_mac: Option<[u8; 32]>,
    /// HMAC of the administrator's password alone ([`Auth::check_password`]).
    password_mac: Option<[u8; 32]>,
    cookie_path: Option<PathBuf>,
    /// `--rpcauth` users.
    users: Vec<RpcAuthEntry>,
    /// HMAC of each user's name, in the order of `users`.
    user_name_macs: Vec<[u8; 32]>,
    /// Checked when a request names no known user, so that costs what a known user costs.
    dummy: RpcAuthEntry,
    /// Failed logins, limited per source and overall ([`crate::login_limit`]).
    logins: LoginLimiter,
}

/// The outcome of [`Auth::login`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    /// Accepted credentials, and whose they are.
    User(RpcUser),
    /// Missing or wrong credentials.
    Refused,
    /// Too many failed logins: refused without looking at the credentials; try again after this.
    Wait(std::time::Duration),
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("admin_name", &self.admin_name)
            .field("cookie_path", &self.cookie_path)
            .field("users", &self.users)
            .finish_non_exhaustive()
    }
}

/// Compare without an early exit, so timing does not reveal how much of a guess was right.
/// Slices of different lengths are unequal at once: compare fixed-length values (hashes,
/// HMACs) only when the length itself is secret.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    #[cfg(test)]
    probe::COMPARES.with(|c| c.borrow_mut().push((a.len(), b.len())));
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// HMAC-SHA256 of `data` under `key`.
fn keyed_mac(key: &[u8], data: &[u8]) -> [u8; 32] {
    // HMAC takes a key of any length: this never fails.
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
        return [0; 32];
    };
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// 32 random bytes. Without randomness the key is fixed: the compares stay constant-time (they
/// compare HMACs of a fixed length either way), only the HMACs become predictable.
fn random_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    if let Err(e) = getrandom::fill(&mut key) {
        tracing::warn!(error = %e, "no randomness for the RPC credential check's key");
    }
    key
}

impl Auth {
    /// Credentials for `user:password`; an empty password lets nobody in as the administrator.
    fn new(user: &str, password: &str, cookie_path: Option<PathBuf>) -> Self {
        let key = random_key();
        let usable = !password.is_empty();
        let (admin_mac, password_mac) = if usable {
            (
                Some(keyed_mac(&key, format!("{user}:{password}").as_bytes())),
                Some(keyed_mac(&key, password.as_bytes())),
            )
        } else {
            (None, None)
        };
        let mut salt = [0u8; RPCAUTH_SALT_LEN];
        salt.copy_from_slice(
            key.get(..RPCAUTH_SALT_LEN)
                .unwrap_or(&[0; RPCAUTH_SALT_LEN]),
        );
        Self {
            key,
            admin_name: user.to_owned(),
            admin_mac,
            password_mac,
            cookie_path,
            users: Vec::new(),
            user_name_macs: Vec::new(),
            dummy: RpcAuthEntry {
                name: String::new(),
                role: Role::Read,
                salt,
                // Never the HMAC of a password: the key's own HMAC under itself.
                hmac: keyed_mac(&key, &key),
            },
            logins: LoginLimiter::default(),
        }
    }

    fn mac(&self, data: &[u8]) -> [u8; 32] {
        keyed_mac(&self.key, data)
    }

    /// Create a fresh random cookie in `dir`, readable only by this user.
    pub fn create_cookie(dir: &Path) -> io::Result<Self> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|e| io::Error::other(e.to_string()))?;
        let password = hex::encode(secret);
        let line = format!("{COOKIE_USER}:{password}");
        let path = dir.join(COOKIE_FILE);
        let tmp = dir.join(".cookie.tmp");
        {
            #[cfg(unix)]
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            #[cfg(windows)]
            let mut f =
                ltr_windows::private::create_file(&tmp, ltr_windows::private::Create::Truncate)?;
            f.write_all(line.as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        Ok(Self::new(COOKIE_USER, &password, Some(path)))
    }

    /// Fixed credentials (tests and explicit configuration). An empty `password` is never
    /// accepted: with one, nobody signs in as the administrator (only `--rpcauth` users can),
    /// and an error is logged. A daemon should refuse it before it starts
    /// ([`crate::credentials::check_rpcpassword`]).
    pub fn user_password(user: &str, password: &str) -> Self {
        if password.is_empty() {
            tracing::error!(
                user,
                "the RPC password is empty: nobody can sign in as this user"
            );
        }
        Self::new(user, password, None)
    }

    /// The administrator's user name (`__cookie__`, or `--rpcuser`).
    fn admin_name(&self) -> &str {
        &self.admin_name
    }

    /// These credentials and the `--rpcauth` `users` too. A user named like the administrator is
    /// refused, and so is a name given twice.
    pub fn with_users(mut self, users: Vec<RpcAuthEntry>) -> Result<Self, String> {
        for u in users {
            if u.name == self.admin_name() {
                return Err(format!(
                    "--rpcauth: the user {} is already --rpcuser",
                    u.name
                ));
            }
            if self.users.iter().any(|o| o.name == u.name) {
                return Err(format!(
                    "--rpcauth: the user {} is given more than once",
                    u.name
                ));
            }
            self.user_name_macs.push(self.mac(u.name.as_bytes()));
            self.users.push(u);
        }
        Ok(self)
    }

    /// The `--rpcauth` users.
    pub fn users(&self) -> &[RpcAuthEntry] {
        &self.users
    }

    /// Who an `Authorization` header value names, if its credentials are right: the
    /// administrator (cookie or `--rpcuser`, [`Role::Admin`]) or an `--rpcauth` user.
    pub fn identify(&self, header: Option<&str>) -> Option<RpcUser> {
        let encoded = header.and_then(|h| h.strip_prefix("Basic "))?;
        let given = STANDARD.decode(encoded.trim()).ok()?;
        let given_mac = self.mac(&given);
        if self
            .admin_mac
            .is_some_and(|m| constant_time_eq(&given_mac, &m))
        {
            return Some(RpcUser {
                name: self.admin_name().to_owned(),
                role: Role::Admin,
            });
        }
        let (name, password) = std::str::from_utf8(&given)
            .ok()
            .and_then(|s| s.split_once(':'))
            .unwrap_or_default();
        // Every user's name is compared, and a password checked, whether the name is known or
        // not.
        let name_mac = self.mac(name.as_bytes());
        let mut found: Option<&RpcAuthEntry> = None;
        for (user, m) in self.users.iter().zip(&self.user_name_macs) {
            let same = constant_time_eq(&name_mac, m);
            found = found.or(same.then_some(user));
        }
        let verified = found.unwrap_or(&self.dummy).verify(password);
        let user = found.filter(|_| verified)?;
        Some(RpcUser {
            name: user.name.clone(),
            role: user.role,
        })
    }

    /// Check an `Authorization` header value from the peer `ip` (when the server passes it on),
    /// within the limit on failed logins ([`crate::login_limit`]): a credential that worked before
    /// is checked at once; any other takes a token, given back if it works, and with none left the
    /// request is refused without its credentials being looked at.
    pub fn login(&self, header: Option<&str>, ip: Option<std::net::IpAddr>) -> Login {
        let mac = self.mac(header.unwrap_or_default().as_bytes());
        let gate = self.logins.gate(&mac, ip, std::time::Instant::now());
        if let Gate::Wait(wait) = gate {
            return Login::Wait(wait);
        }
        match self.identify(header) {
            Some(user) => {
                self.logins.succeeded(&mac, &gate);
                Login::User(user)
            }
            None => Login::Refused,
        }
    }

    /// Check an `Authorization` header value: any accepted user.
    pub fn check(&self, header: Option<&str>) -> bool {
        self.identify(header).is_some()
    }

    /// Check a bare password (the part after `user:`), as the web wallet's login link carries.
    pub fn check_password(&self, password: &str) -> bool {
        let given = self.mac(password.as_bytes());
        self.password_mac
            .is_some_and(|m| constant_time_eq(&given, &m))
    }

    /// Delete the cookie file (on shutdown).
    pub fn remove_cookie(&self) {
        if let Some(p) = &self.cookie_path {
            let _ = fs::remove_file(p);
        }
    }

    /// The `Authorization` header value for `user:password` credentials read from a cookie file.
    pub fn header_from_cookie(path: &Path) -> io::Result<String> {
        let line = fs::read_to_string(path)?;
        Ok(format!("Basic {}", STANDARD.encode(line.trim())))
    }

    /// The `Authorization` header value for `user` and `password`.
    pub fn header_for(user: &str, password: &str) -> String {
        format!("Basic {}", STANDARD.encode(format!("{user}:{password}")))
    }
}

/// What the credential checks did, on this thread: the lengths each compare was given, and how
/// many `--rpcauth` passwords were checked.
#[cfg(test)]
mod probe {
    use std::cell::{Cell, RefCell};

    thread_local! {
        pub(super) static COMPARES: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
        pub(super) static VERIFIES: Cell<usize> = const { Cell::new(0) };
    }

    /// `(compares, verifies)` since the last call.
    pub(super) fn take() -> (Vec<(usize, usize)>, usize) {
        (
            COMPARES.with(|c| std::mem::take(&mut *c.borrow_mut())),
            VERIFIES.with(|v| v.replace(0)),
        )
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Whatever is presented, every compare is of two 32-byte HMACs (so neither a secret's
    /// length nor a guess's correct prefix shows in the time taken), and exactly one `--rpcauth`
    /// password is checked whether the user name exists or not.
    #[test]
    fn credentials_are_compared_as_hmacs_and_unknown_users_cost_the_same() {
        let (password, entry) = RpcAuthEntry::generate("pool", Role::Mining).unwrap();
        let auth = Auth::user_password("admin", "adminpw")
            .with_users(vec![entry])
            .unwrap();
        probe::take();
        for (user, guess) in [
            ("admin", "a"),
            ("admin", "adminpw-and-more"),
            ("admin", "adminpX"),
            ("pool", "x"),
            ("pool", ""),
            ("nobody", password.as_str()),
            ("", ""),
        ] {
            assert_eq!(auth.identify(Some(&Auth::header_for(user, guess))), None);
            let (compares, verifies) = probe::take();
            assert!(!compares.is_empty(), "{user}");
            assert!(
                compares.iter().all(|c| *c == (32, 32)),
                "{user}:{guess}: {compares:?}"
            );
            assert_eq!(verifies, 1, "one password check for {user}, known or not");
        }
        // Not even a user name: the same work.
        assert_eq!(auth.identify(Some("Basic bm9jb2xvbg==")), None);
        assert_eq!(probe::take().1, 1);
        assert!(!auth.check_password("short"));
        assert!(probe::take().0.iter().all(|c| *c == (32, 32)));
        // And the right ones still work.
        assert!(auth.check(Some(&Auth::header_for("pool", &password))));
        assert!(auth.check(Some(&Auth::header_for("admin", "adminpw"))));
        assert!(auth.check_password("adminpw"));
        assert!(!format!("{auth:?}").contains("adminpw"));
    }

    /// An empty password never signs anyone in.
    #[test]
    fn an_empty_password_lets_nobody_in() {
        let a = Auth::user_password("u", "");
        assert_eq!(a.identify(Some(&Auth::header_for("u", ""))), None);
        assert!(!a.check(Some(&Auth::header_for("u", ""))));
        assert!(!a.check_password(""));
        // `--rpcauth` users still sign in.
        let (pw, entry) = RpcAuthEntry::generate("explorer", Role::Read).unwrap();
        let a = a.with_users(vec![entry]).unwrap();
        assert!(a.check(Some(&Auth::header_for("explorer", &pw))));
        assert!(!a.check(Some(&Auth::header_for("u", ""))));
    }

    #[test]
    fn bare_password_check() {
        let a = Auth::user_password("u", "secret");
        assert!(a.check_password("secret"));
        assert!(!a.check_password("secre"));
        assert!(!a.check_password(""));
        assert!(!a.check_password("u:secret"));
        let dir = tempfile::tempdir().unwrap();
        let c = Auth::create_cookie(dir.path()).unwrap();
        let line = fs::read_to_string(dir.path().join(COOKIE_FILE)).unwrap();
        let (_, pw) = line.split_once(':').unwrap();
        assert!(c.check_password(pw));
        assert!(!c.check_password(COOKIE_USER));
    }

    #[test]
    fn rpcauth_hmac_matches_the_published_and_python_vectors() {
        // RFC 4231 test case 2.
        assert_eq!(
            hex::encode(rpcauth_hmac(b"Jefe", "what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Python: hmac.new(bytes(range(16)), password.encode(), hashlib.sha256).hexdigest()
        let line = "explorer:read:000102030405060708090a0b0c0d0e0f$\
                    104a98568e7997b3067cfbf054f4910aaed137a257c3e4c16cac96f437b91abc";
        let e: RpcAuthEntry = line.parse().unwrap();
        assert_eq!((e.name(), e.role()), ("explorer", Role::Read));
        assert!(e.verify("correct horse battery staple"));
        assert!(!e.verify("correct horse battery stapl"));
        assert!(!e.verify(""));
        assert_eq!(e.line(), line);
    }

    #[test]
    fn a_generated_rpcauth_user_signs_in_with_its_password_only() {
        let (password, entry) = RpcAuthEntry::generate("pool", Role::Mining).unwrap();
        assert_eq!(password.len(), RPCAUTH_PASSWORD_LEN * 2);
        assert!(password.bytes().all(|b| b.is_ascii_hexdigit()));
        let line = entry.line();
        assert!(line.starts_with("pool:mining:"), "{line}");
        let parsed: RpcAuthEntry = line.parse().unwrap();
        assert_eq!(parsed, entry);
        let (other, again) = RpcAuthEntry::generate("pool", Role::Mining).unwrap();
        assert_ne!(other, password, "a fresh password each time");
        assert_ne!(again.line(), line, "and a fresh salt");

        let auth = Auth::user_password("admin", "adminpw")
            .with_users(vec![parsed])
            .unwrap();
        let pool = auth.identify(Some(&Auth::header_for("pool", &password)));
        assert_eq!(
            pool,
            Some(RpcUser {
                name: "pool".into(),
                role: Role::Mining
            })
        );
        assert!(auth.check(Some(&Auth::header_for("pool", &password))));
        assert_eq!(
            auth.identify(Some(&Auth::header_for("admin", "adminpw")))
                .map(|u| u.role),
            Some(Role::Admin)
        );
        for (user, pw) in [
            ("pool", "wrong"),
            ("pool", ""),
            ("nobody", password.as_str()),
            ("admin", password.as_str()),
            ("pool", "adminpw"),
        ] {
            assert_eq!(
                auth.identify(Some(&Auth::header_for(user, pw))),
                None,
                "{user}"
            );
            assert!(!auth.check(Some(&Auth::header_for(user, pw))), "{user}");
        }
        // The cookie stays the administrator.
        let dir = tempfile::tempdir().unwrap();
        let c = Auth::create_cookie(dir.path())
            .unwrap()
            .with_users(vec![entry])
            .unwrap();
        let header = Auth::header_from_cookie(&dir.path().join(COOKIE_FILE)).unwrap();
        assert_eq!(
            c.identify(Some(&header)),
            Some(RpcUser {
                name: COOKIE_USER.into(),
                role: Role::Admin
            })
        );
    }

    #[test]
    fn malformed_or_repeated_rpcauth_users_are_refused() {
        let salt = "000102030405060708090a0b0c0d0e0f";
        let mac = "104a98568e7997b3067cfbf054f4910aaed137a257c3e4c16cac96f437b91abc";
        let ok = format!("a:read:{salt}${mac}");
        assert!(ok.parse::<RpcAuthEntry>().is_ok());
        for (bad, why) in [
            (format!("a:read:{salt}"), "'$'"),
            ("a:read".to_owned(), "missing fields"),
            (format!("a:reader:{salt}${mac}"), "unknown role"),
            (format!("a:Read:{salt}${mac}"), "unknown role"),
            (format!(":read:{salt}${mac}"), "1 to 64"),
            (format!("a b:read:{salt}${mac}"), "letters, digits"),
            (format!("{}:read:{salt}${mac}", "x".repeat(65)), "1 to 64"),
            (format!("__cookie__:admin:{salt}${mac}"), "cookie"),
            (format!("a:read:{}${mac}", &salt[2..]), "32 hex"),
            (format!("a:read:{salt}00${mac}"), "32 hex"),
            (format!("a:read:zz{}${mac}", &salt[2..]), "32 hex"),
            (format!("a:read:{salt}${}", &mac[2..]), "64 hex"),
            (format!("a:read:{salt}${mac}:x"), "64 hex"),
        ] {
            let e = bad.parse::<RpcAuthEntry>().unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
            assert!(e.starts_with("--rpcauth: "), "{e}");
        }
        let twice =
            parse_rpcauth(&[ok.clone(), format!("b:wallet:{salt}${mac}"), ok.clone()]).unwrap_err();
        assert!(twice.contains("more than once"), "{twice}");
        assert_eq!(parse_rpcauth(std::slice::from_ref(&ok)).unwrap().len(), 1);
        let clash = Auth::user_password("a", "pw")
            .with_users(parse_rpcauth(&[ok]).unwrap())
            .unwrap_err();
        assert!(clash.contains("already --rpcuser"), "{clash}");
    }

    #[test]
    fn every_role_reads_and_only_admin_does_everything() {
        use Role::{Admin, Mining, Read, Wallet};
        for role in Role::ALL {
            assert!(role.allows(Read), "{role}");
            assert!(Admin.allows(role), "{role}");
            assert_eq!(Role::parse(role.name()), Some(role));
        }
        assert!(Mining.allows(Mining) && Wallet.allows(Wallet));
        assert!(!Read.allows(Mining) && !Read.allows(Wallet) && !Read.allows(Admin));
        assert!(!Mining.allows(Wallet) && !Mining.allows(Admin));
        assert!(!Wallet.allows(Mining) && !Wallet.allows(Admin));
        assert_eq!(Role::parse("root"), None);
    }

    #[test]
    fn cookie_round_trip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Auth::create_cookie(dir.path()).unwrap();
        let path = dir.path().join(COOKIE_FILE);
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        #[cfg(windows)]
        assert!(ltr_windows::private::is_owner_only(&path).unwrap());
        let header = Auth::header_from_cookie(&path).unwrap();
        assert!(auth.check(Some(&header)));
        assert!(!auth.check(Some(&Auth::header_for(COOKIE_USER, "wrong"))));
        assert!(!auth.check(Some("Bearer x")));
        assert!(!auth.check(None));
        auth.remove_cookie();
        assert!(!path.exists());
    }
}
