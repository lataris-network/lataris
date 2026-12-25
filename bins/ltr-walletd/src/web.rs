//! The web wallet's side of the server: browser sessions, CSRF and origin checks, and the
//! method allowlist (docs/WALLET.md, "The web wallet").
//!
//! A browser starts with nothing. `ltr-wallet-cli weburl` asks the service (over the cookie-
//! authenticated API) for a sign-in token: random, valid for ten minutes and good for one sign-in,
//! never the API cookie itself. The page sends it once to `POST /api/session`, which sets an
//! `HttpOnly; SameSite=Strict` session cookie and returns a CSRF token: that answer is the only one
//! that ever carries the token, and the page keeps it in its own `sessionStorage`. Every request
//! under `/api` then needs that cookie and the token in `X-CSRF-Token` (reads included), and every
//! state-changing one an `Origin` equal to the server's own. Browsers send a host's cookies to all
//! its ports, so a program on another port of this machine can be handed the cookie; without the
//! token, which only this origin's page holds, the cookie gives it nothing. Every request, the
//! JSON-RPC API's included, must name a loopback host (or the bind address) in `Host`, which
//! defeats DNS rebinding.
//!
//! A browser session may unlock the wallet for at most [`MAX_WEB_UNLOCK_SECS`], and never sees the
//! recovery words after the wallet is created: it can only check a paper copy against a challenge
//! of three positions the server picks (review finding R-11). It signs and spends only with an
//! unlock made in that same browser session: while the command line or another browser session
//! has unlocked the wallet, it sees the wallet locked ([`WEB_SIGNING_METHODS`]).
//!
//! A session ends after [`SESSION_IDLE`] unused or [`SESSION_LIFETIME`] after sign-in, whichever
//! comes first; signing out ends every session, and a password change every other one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ltr_rpc::auth::constant_time_eq;
use serde_json::{Value, json};

/// The session cookie's name, before the port: `ltr_wallet_session_<port>`. Browsers send a
/// host's cookies to all its ports, so wallet services on one machine need cookies of their own,
/// or signing in to one would sign out of another.
pub const SESSION_COOKIE: &str = "ltr_wallet_session";
/// The header that carries the CSRF token.
pub const CSRF_HEADER: &str = "x-csrf-token";
/// A session unused this long expires.
pub const SESSION_IDLE: Duration = Duration::from_hours(8);
/// A session ends this long after sign-in, however busy.
pub const SESSION_LIFETIME: Duration = Duration::from_hours(12);
/// The header by which a call of one of [`WEB_BUNDLE_METHODS`] names its method before its body is
/// read; any other call has no use for it.
pub const METHOD_HEADER: &str = "x-ltr-method";
/// The largest request body a signed-in browser may send (`/api/rpc`), but for a call that names
/// one of [`WEB_BUNDLE_METHODS`] in its [`METHOD_HEADER`]. Every body is read only once the session
/// and its CSRF token have been checked, and a body declared larger is refused unread.
pub const WEB_MAX_BODY: usize = 1 << 20;
/// The largest body of a call of one of [`WEB_BUNDLE_METHODS`]: a shared wallet's setup in one
/// `createmultisig`, with four cosigners two bundles each of 1,000 keys per chain (about 7.9 MB a
/// bundle as JSON). The pages prepare fewer keys for more cosigners, so that every new setup they
/// offer takes at most half of it, and add keys only while the setup file still fits (`fileKeys`
/// and `nextKeys` in `apps/wallet-web/src/shared.ts`).
/// A body past [`WEB_MAX_BODY`] (or of no declared length) is read only in the service's one turn
/// for large calls, so however many requests a page sends at once, the service holds at most one
/// such body (and what it parses into) at a time.
pub const WEB_MAX_BUNDLE_BODY: usize = 64 << 20;
/// How long the body of such a call may take to arrive, counted from its turn: the largest one in
/// this time is about 5 Mbit/s, and one that stalls frees the turn.
pub const WEB_BUNDLE_BODY_TIME: Duration = Duration::from_mins(2);
/// The most JSON structure marks ([`json_tokens`]) a body past [`WEB_MAX_BODY`] may hold, one per
/// 256 bytes of [`WEB_MAX_BUNDLE_BODY`]. A bundle's key takes about 3,960 bytes in 4 marks, so an
/// honest setup is far below it; a body of tiny values (2 bytes of text each, 32 bytes or more
/// once parsed) is refused before it is parsed, so what a large body parses into stays a few MB.
pub const WEB_MAX_BUNDLE_TOKENS: usize = WEB_MAX_BUNDLE_BODY / 256;
/// The methods whose call may carry more than [`WEB_MAX_BODY`]: the two that take every
/// cosigner's key bundle.
pub const WEB_BUNDLE_METHODS: &[&str] = &["createmultisig", "importmultisigkeys"];
/// The methods a browser session runs in the one turn for large calls (as every body past
/// [`WEB_MAX_BODY`] is read): they take, make or answer key bundles of many megabytes, so a page
/// that calls them many times at once has them run one after another.
pub const WEB_HEAVY_METHODS: &[&str] = &[
    "createmultisig",
    "createmultisigkeys",
    "exportmultisigkeys",
    "exportmultisigsetup",
    "importmultisigkeys",
];

/// The JSON structure marks of `body` outside its strings (`[`, `{`, `,` and `:`): a bound on
/// the number of values and keys it parses into, counted without parsing it.
pub fn json_tokens(body: &[u8]) -> usize {
    let mut marks = 0;
    let mut in_string = false;
    let mut escaped = false;
    for &b in body {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'[' | b'{' | b',' | b':' => marks += 1,
                _ => {}
            }
        }
    }
    marks
}

/// The `method` of a JSON-RPC call `body`, if it parses as one.
pub fn call_method(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<Value>(body)
        .ok()?
        .get("method")?
        .as_str()
        .map(str::to_owned)
}

/// The method of [`WEB_BUNDLE_METHODS`] the request's [`METHOD_HEADER`] names, if it names one.
pub fn bundle_method(headers: &HeaderMap) -> Option<&'static str> {
    let named = headers.get(METHOD_HEADER)?.to_str().ok()?;
    WEB_BUNDLE_METHODS.iter().copied().find(|m| *m == named)
}

/// The most bytes read of the body of a browser's call that names `large` in its header
/// ([`bundle_method`]), or none; `Err` (the message of the 413 to answer) if it declares more.
pub fn body_limit(large: Option<&str>, declared: Option<usize>) -> Result<usize, String> {
    let limit = match large {
        Some(_) => WEB_MAX_BUNDLE_BODY,
        None => WEB_MAX_BODY,
    };
    match declared {
        Some(n) if n > limit => Err(format!(
            "the request body is larger than {limit} bytes{}",
            if large.is_none() {
                format!(
                    ": only {} take more, up to {WEB_MAX_BUNDLE_BODY}, named in {METHOD_HEADER}",
                    WEB_BUNDLE_METHODS.join(" and ")
                )
            } else {
                String::new()
            }
        )),
        _ => Ok(limit),
    }
}

/// Refuse (the message of the 413 to answer) a browser body past [`WEB_MAX_BODY`] that is not a
/// call of `large`, the method its header named, or holds more than [`WEB_MAX_BUNDLE_TOKENS`]
/// marks.
pub fn check_large_body(body: &[u8], large: Option<&str>) -> Result<(), String> {
    if body.len() <= WEB_MAX_BODY {
        return Ok(());
    }
    if json_tokens(body) > WEB_MAX_BUNDLE_TOKENS {
        return Err(format!(
            "a call of more than {WEB_MAX_BODY} bytes holds at most {WEB_MAX_BUNDLE_TOKENS} JSON values"
        ));
    }
    match (call_method(body), large) {
        (Some(called), Some(named)) if called == named => Ok(()),
        _ => Err(format!(
            "a call of more than {WEB_MAX_BODY} bytes must be of the method its {METHOD_HEADER} names"
        )),
    }
}
/// The largest sign-in body (`POST /api/session`, `{"token": "<64 hex>"}`): read before any
/// credential is known, so kept small.
pub const SIGN_IN_MAX_BODY: usize = 1 << 10;
/// At most this many sessions; the least recently used goes first.
pub const MAX_SESSIONS: usize = 32;

/// The longest a browser session may unlock the wallet for.
pub const MAX_WEB_UNLOCK_SECS: u64 = 300;
/// How long a sign-in token is valid.
pub const SIGN_IN_TTL: Duration = Duration::from_mins(10);
/// At most this many unused sign-in tokens; the oldest goes first.
const MAX_SIGN_INS: usize = 16;
/// Positions of the recovery words a backup check asks for.
pub const CHALLENGE_WORDS: usize = 3;

/// The one method off [`WEB_METHODS`] a browser session may still call, and only under this rule
/// (R-11's single opening, [`crate::methods::web_reveal_mnemonic`]): `revealmnemonic` answers a
/// browser session only while the wallet was made from the web wallet's page (`createwallet` from a
/// browser session, [`ltr_wallet_api::methods::web_create_wallet`], or a shared wallet made from this
/// device's own new cosigner keys, if their words were not checked before,
/// [`ltr_wallet_api::methods::web_create_multisig`]) and its
/// recovery words have never been checked ([`ltr_wallet::Wallet::unchecked_since_create`]: written in the commit that
/// creates the wallet, removed by the first check that passes, a browser's `checkrecoverywords` or
/// the command line's `testrestore`), and only with the right wallet password, counted like every
/// other password try. It answers the words and `has_passphrase`, never the passphrase. So a person
/// whose creation was cut short before the words were on paper (a reload, a change of language,
/// the app closed) can see them again and check them. The words of this device's cosigner keys that
/// wait for their shared wallet (`createmultisigkeys`, [`ltr_wallet::cosigner`]) are under the same
/// rule, with no wallet loaded and the password they were made with, until they are checked
/// ([`ltr_wallet::cosigner::CosignerKeysState`]). A restored or watch-only wallet, a shared
/// wallet made from words given to it or for a coordinator, a wallet made from the command line or
/// before this record existed, and any wallet or waiting keys once their words are checked get the
/// same refusal as any method off the allowlist. The Android app's in-process
/// bridge goes through the same router, so the same rule.
pub const WEB_REVEAL_RULE: &str = "revealmnemonic";

/// Split recovery words ([WAL-16], docs/WALLET.md, "Split recovery words") under the same rule as
/// [`WEB_REVEAL_RULE`]: sheets are as secret as the words (any threshold of them is the wallet), so
/// a browser session may make them (`splitrecoverywords`) only while the wallet was made from the
/// web wallet's page and its recovery words have never been checked, with the wallet password,
/// counted like every other password try. A check that passes, of the sheets or of the words, ends
/// it. Any other wallet gets the refusal of a method off the allowlist, before the password is
/// tried ([`ltr_wallet_api::methods::WordsAccess`]). It is not in [`WEB_METHODS`].
///
/// Checking sheets (`checkrecoverysheets`) is not under this rule: it is in [`WEB_METHODS`], as
/// checking the words (`checkrecoverywords`) is. It takes the wallet password, counted like every
/// try, and answers only whether the sheets given restore the wallet's 32 bytes, so it tells a
/// caller nothing a guess of the whole secret would not (`checkrecoverywords` tells more: three
/// words at a time). Every refusal it gives before the password (a word, a checksum, the set's
/// count, size, iteration exponent or digest) depends on the sheets given alone, as any SLIP-39
/// tool would say offline. A browser may also restore a wallet from sheets with `createwallet`, as
/// it may from the words: the person types them into the page that restores.
pub const WEB_SHEETS_RULE: &[&str] = &["splitrecoverywords"];

/// The wallet methods a browser session may call. Not `stop`, the key-export methods, adding
/// keys to a watch-only wallet (`importwatchkeys`: a key given for an index it already holds would
/// replace its address there), nor `revealmnemonic` and `testrestore` (a browser never handles the recovery words
/// once they are checked, review finding R-11): those stay with the command-line client, but for
/// [`WEB_REVEAL_RULE`]. `rescan` is here for Settings, "Look further for payments" ([WAL-5]): it
/// changes no coin or key a session could not already use, and a browser may call it only with
/// `gap` and with the wallet unlocked ([`crate::methods::web_rescan`]; a plain rescan stays with the command line).
/// `createwatchonly` makes a watch-only wallet only where none is loaded, as `createwallet` makes
/// one (docs/SIGNER.md, "A phone as offline signer": from an offline signer's frames, read by
/// `decodewatchframes` first). `createsendallpslt` and `createcancelpslt` only build a PSLT, as
/// `createpslt` does; the browser signs it with `signpslt` (an unlock of its own) and sends it
/// with `finalizepslt`, so
/// `sendall`, `cancelpayment` and `sendmany`, which sign in the same call, stay with the command
/// line. `getrecoverychallenge` and `checkrecoverywords` exist only here.
///
/// Shared (multisig) wallets ([WAL-7], docs/WALLET.md, "Shared wallets"), against a page that
/// runs script of its own and does not know the password (R-11):
/// - `createmultisigkeys` makes this device's cosigner words, sealed under a password, only where
///   no wallet is loaded, as `createwallet` makes a wallet: what it gives a page is what
///   `createwallet` gives, the new words once.
/// - `discardmultisigkeys` sets those words aside while no wallet is loaded: their file stays in
///   the wallet directory under another name, sealed, so nothing a page does loses them.
/// - `discardmultisigwallet` takes a shared wallet away only with its password and fingerprint, and
///   only while no payment ever reached it: its words are sealed again under that password as
///   waiting keys, and its files stay in the wallet directory, so nothing is lost.
/// - `createmultisig` only where no wallet is loaded, and from a browser only as one of the
///   cosigners, from the device's own keys (`own_keys`, with their password) or its words (a
///   restore: [`ltr_wallet_api::methods::web_create_multisig`]); a coordinator, which holds no key, is the
///   command line's (a dry run may describe any setup). The page gives the other cosigners'
///   bundles, so it could give keys of its own: the library refuses a setup in which this
///   device's words are not one of the cosigners, a key given twice, or keys of another account
///   or network, and every answer carries the fingerprint the service computed from the keys it
///   holds (`setup_id`, 40 digits, over every key of every cosigner in order). Other keys in a
///   cosigner's place give a fingerprint that differs from every other device's: the user compares
///   it on every device before any address is used, and a `setup_id` given with the call (a
///   backup's) must match in all 40 digits; from a page the wallet is written only with one (`setup_id_needed`),
///   so what is written is the setup the screen showed. A page that runs script of its own can
///   still show a false fingerprint: the command line's `getwalletinfo` prints the real one.
/// - `exportmultisigkeys` gives public keys only: the device's multisig keys, which let whoever
///   holds the other cosigners' keys recognise the setup's addresses, and nothing that spends.
///   They are derived from the words, so with a wallet loaded only under this session's own
///   unlock ([`WEB_SIGNING_METHODS`]); with no wallet, from the waiting keys with their password.
/// - `importmultisigkeys` adds keys at new indexes, which become the next addresses: a page that
///   could call it freely could append keys of its own for two cosigners and own every later
///   address. A browser session calls it only with the wallet unlocked by that same session
///   ([`WEB_SIGNING_METHODS`]; a coordinator, which never unlocks, never), and the answer (and a
///   `dry_run` before it) gives the new fingerprint for the cosigners to compare.
/// - `exportmultisigsetup` (the setup as a backup: public keys), `combinepslt` and `decodepslt`
///   use no key. A co-signer reads what a payment pays from `decodepslt`, decoded by the service
///   against its own setup (an output is the wallet's change only when it pays one of the
///   setup's own policies, whatever the PSLT claims), before it signs with `signpslt`.
pub const WEB_METHODS: &[&str] = &[
    "addswapmaker",
    "cancelswap",
    "changepassword",
    "checkrecoverysheets",
    "checkrecoverywords",
    "combinepslt",
    "confirmswap",
    "createbumppslt",
    "createcancelpslt",
    "createcpfppslt",
    "createinvoice",
    "createmultisig",
    "createmultisigkeys",
    "createpslt",
    "createsendallpslt",
    "createvault",
    "createwallet",
    "createwatchonly",
    "decodepslt",
    "decodepsltframes",
    "decodewatchframes",
    "discardmultisigkeys",
    "discardmultisigwallet",
    "encodepsltframes",
    "estimatefees",
    "exportlabels",
    "exportmultisigkeys",
    "exportmultisigsetup",
    "exporttransactions",
    "finalizepslt",
    "freezecoins",
    "getbalances",
    "getinvoice",
    "getnewaddress",
    "getreceiveaddress",
    "getrecoverycard",
    "getrecoverychallenge",
    "getsavingsinfo",
    "getsavingslock",
    "getswap",
    "getswapinfo",
    "getswapquotes",
    "gettransaction",
    "gettransactionwork",
    "getvaultinfo",
    "getvaultrecoverykey",
    "getvaultsheet",
    "getwallethealth",
    "getwalletinfo",
    "importlabels",
    "importmultisigkeys",
    "importvaultsheet",
    "listaddressbook",
    "listinvoices",
    "listreceiveaddresses",
    "listrecipients",
    "listswaps",
    "listtransactions",
    "listunspent",
    "listwalletevents",
    "lock",
    "migrate",
    "recordsetupsaved",
    "refundswap",
    "removeswapmaker",
    "rescan",
    "restoreswaps",
    "setlabel",
    "signmessage",
    "signpslt",
    "spendvault",
    "startswap",
    "sweepswapdeposit",
    "unfreezecoins",
    "unlock",
    "validateaddress",
    "verifymessage",
    "withdrawswap",
];

/// The browser's methods that sign or spend: a browser session may call them only while the
/// wallet is locked (they then refuse with -13) or unlocked by that same browser session, never on
/// an unlock made from the command line or by another browser session ([`crate::methods::web_call`], [`crate::methods::web_rescan`];
/// `migrate`, `createvault` and `spendvault` only for a run, not a dry run; `getvaultrecoverykey`,
/// `getvaultsheet` and `importvaultsheet` derive vault keys; `exportmultisigkeys` derives
/// multisig keys from a loaded wallet's words; `importmultisigkeys` adds a shared wallet's next
/// addresses, and refuses a browser session while the wallet is locked).
pub const WEB_SIGNING_METHODS: &[&str] = &[
    "cancelswap",
    "confirmswap",
    "createvault",
    "exportmultisigkeys",
    "getvaultrecoverykey",
    "getvaultsheet",
    "importmultisigkeys",
    "importvaultsheet",
    "migrate",
    "rescan",
    "restoreswaps",
    "signmessage",
    "signpslt",
    "spendvault",
    "startswap",
    "sweepswapdeposit",
];

/// How the web side is configured.
#[derive(Clone, Debug, Default)]
pub struct WebConfig {
    /// The built web app (`apps/wallet-web/dist`); without it only the APIs are served.
    pub dir: Option<PathBuf>,
    /// Host names accepted in `Host` besides the loopback names (the bind address, if not
    /// loopback).
    pub extra_hosts: Vec<String>,
    /// The port the service listens on; it names the session cookie.
    pub port: u16,
}

struct Session {
    csrf: String,
    /// When it signed in: it ends [`SESSION_LIFETIME`] later.
    created: Instant,
    last_seen: Instant,
    /// The word positions (0-based) of an open backup check; one answer closes it.
    challenge: Option<[usize; CHALLENGE_WORDS]>,
}

/// Browser sessions and unused sign-in tokens, in memory: a restart of the service ends them all.
pub struct Sessions {
    map: Mutex<HashMap<String, Session>>,
    sign_ins: Mutex<Vec<(String, Instant)>>,
    cookie: String,
}

fn random_token() -> Option<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).ok()?;
    Some(hex::encode(b))
}

impl Sessions {
    /// The sessions of the service listening on `port`.
    pub fn new(port: u16) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            sign_ins: Mutex::new(Vec::new()),
            cookie: format!("{SESSION_COOKIE}_{port}"),
        }
    }

    /// The session cookie's name.
    pub fn cookie_name(&self) -> &str {
        &self.cookie
    }

    /// The session id in the request's cookies.
    pub fn id_in(&self, headers: &HeaderMap) -> Option<String> {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .find(|(k, _)| *k == self.cookie)
            .map(|(_, v)| v.to_owned())
    }

    /// The `Set-Cookie` value that starts (or, with `None`, ends) a session.
    pub fn set_cookie(&self, id: Option<&str>) -> HeaderValue {
        let name = &self.cookie;
        let v = match id {
            Some(id) => format!("{name}={id}; Path=/; HttpOnly; SameSite=Strict"),
            None => format!("{name}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"),
        };
        HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static(""))
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new session: `(id, csrf token)`.
    pub fn create(&self) -> Option<(String, String)> {
        self.create_at(Instant::now())
    }

    fn create_at(&self, now: Instant) -> Option<(String, String)> {
        let (id, csrf) = (random_token()?, random_token()?);
        let mut m = self.map();
        m.retain(|_, s| s.live_at(now));
        while m.len() >= MAX_SESSIONS {
            let oldest = m
                .iter()
                .min_by_key(|(_, s)| s.last_seen)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => m.remove(&k),
                None => break,
            };
        }
        m.insert(
            id.clone(),
            Session {
                csrf: csrf.clone(),
                created: now,
                last_seen: now,
                challenge: None,
            },
        );
        Some((id, csrf))
    }

    /// The CSRF token of a live session (and mark it used).
    pub fn csrf(&self, id: &str) -> Option<String> {
        self.csrf_at(id, Instant::now())
    }

    fn csrf_at(&self, id: &str, now: Instant) -> Option<String> {
        let csrf = self.peek_at(id, now)?;
        self.touch_at(id, now);
        Some(csrf)
    }

    /// The CSRF token of a live session, without marking it used: a request counts as the
    /// session's only once its token is checked (review round 2), so one carrying the cookie
    /// alone never keeps an idle session alive.
    fn peek_at(&self, id: &str, now: Instant) -> Option<String> {
        let mut m = self.map();
        let s = m.get(id)?;
        if !s.live_at(now) {
            m.remove(id);
            return None;
        }
        Some(s.csrf.clone())
    }

    /// Mark session `id` used at `now`.
    fn touch_at(&self, id: &str, now: Instant) {
        if let Some(s) = self.map().get_mut(id) {
            s.last_seen = now;
        }
    }

    /// End a session.
    pub fn remove(&self, id: &str) {
        self.map().remove(id);
    }

    /// End every session but `keep` (with `None`, every one). Returns how many ended.
    pub fn remove_all_but(&self, keep: Option<&str>) -> usize {
        let mut m = self.map();
        let before = m.len();
        m.retain(|id, _| keep.is_some_and(|k| constant_time_eq(id.as_bytes(), k.as_bytes())));
        before.saturating_sub(m.len())
    }

    fn sign_ins(&self) -> MutexGuard<'_, Vec<(String, Instant)>> {
        self.sign_ins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new sign-in token, good for one sign-in within [`SIGN_IN_TTL`].
    pub fn issue_sign_in(&self) -> Option<String> {
        let token = random_token()?;
        let mut t = self.sign_ins();
        let now = Instant::now();
        t.retain(|(_, made)| now.duration_since(*made) < SIGN_IN_TTL);
        if t.len() >= MAX_SIGN_INS {
            t.remove(0);
        }
        t.push((token.clone(), now));
        Some(token)
    }

    /// Use up `token`: true if it was issued, unused and not expired.
    pub fn take_sign_in(&self, token: &str) -> bool {
        let mut t = self.sign_ins();
        let now = Instant::now();
        t.retain(|(_, made)| now.duration_since(*made) < SIGN_IN_TTL);
        // Compare against every token, in constant time each, so timing tells nothing.
        let mut found = None;
        for (i, (known, _)) in t.iter().enumerate() {
            if constant_time_eq(known.as_bytes(), token.as_bytes()) {
                found = Some(i);
            }
        }
        found.is_some_and(|i| {
            t.remove(i);
            true
        })
    }

    /// Open a backup check for session `id` at `positions`, replacing any open one.
    pub fn set_challenge(&self, id: &str, positions: [usize; CHALLENGE_WORDS]) -> bool {
        self.map()
            .get_mut(id)
            .map(|s| s.challenge = Some(positions))
            .is_some()
    }

    /// Close session `id`'s backup check and return its positions.
    pub fn take_challenge(&self, id: &str) -> Option<[usize; CHALLENGE_WORDS]> {
        self.map().get_mut(id).and_then(|s| s.challenge.take())
    }
}

impl Session {
    /// Not idle for [`SESSION_IDLE`], nor older than [`SESSION_LIFETIME`].
    fn live_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_seen) < SESSION_IDLE
            && now.saturating_duration_since(self.created) < SESSION_LIFETIME
    }
}

/// [`CHALLENGE_WORDS`] distinct random positions among `words`, in order.
pub fn random_positions(words: usize) -> Option<[usize; CHALLENGE_WORDS]> {
    let mut picked = Vec::with_capacity(CHALLENGE_WORDS);
    while picked.len() < CHALLENGE_WORDS {
        let mut b = [0u8; 1];
        getrandom::fill(&mut b).ok()?;
        let i = usize::from(b[0]);
        // Rejection sampling keeps every position equally likely.
        if i < 256 - 256 % words && !picked.contains(&(i % words)) {
            picked.push(i % words);
        }
    }
    picked.sort_unstable();
    picked.try_into().ok()
}

/// A JSON error response.
pub fn error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({ "error": message }))).into_response()
}

/// The host name of a `Host` header value (without the port; IPv6 without brackets).
pub fn host_name(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("");
    }
    host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            name
        } else {
            host
        }
    })
}

/// Whether `Host` names this server: a loopback name or an extra (bind) address.
pub fn host_allowed(headers: &HeaderMap, extra: &[String]) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let name = host_name(host).to_ascii_lowercase();
    matches!(name.as_str(), "127.0.0.1" | "localhost" | "::1") || extra.contains(&name)
}

/// Whether a state-changing request comes from the server's own pages: `Origin` must be
/// `http://<Host>`, and `Sec-Fetch-Site` (when sent) `same-origin`.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let get = |h: &str| headers.get(h).and_then(|v| v.to_str().ok());
    let (Some(origin), Some(host)) = (get("origin"), get("host")) else {
        return false;
    };
    if get("sec-fetch-site").is_some_and(|s| s != "same-origin") {
        return false;
    }
    origin
        .strip_prefix("http://")
        .is_some_and(|o| o.eq_ignore_ascii_case(host))
}

/// Why a web request is refused, if it is: no live session in the cookies (401), a missing or
/// wrong CSRF token (403, reads included: the cookie alone gives nothing), or a state-changing
/// request from another origin (403). Otherwise the session's id.
pub fn check(
    sessions: &Sessions,
    method: &Method,
    headers: &HeaderMap,
) -> Result<String, Response> {
    check_at(sessions, method, headers, Instant::now())
}

/// [`check`] at `now`; only a request that passes every check marks the session used.
fn check_at(
    sessions: &Sessions,
    method: &Method,
    headers: &HeaderMap,
    now: Instant,
) -> Result<String, Response> {
    let Some((id, csrf)) = sessions
        .id_in(headers)
        .and_then(|id| sessions.peek_at(&id, now).map(|c| (id, c)))
    else {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "not signed in: open the link ltr-wallet-cli weburl prints",
        ));
    };
    if method != Method::GET && method != Method::HEAD && !same_origin(headers) {
        return Err(error(StatusCode::FORBIDDEN, "cross-origin request refused"));
    }
    let given = headers
        .get(CSRF_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_eq(given.as_bytes(), csrf.as_bytes()) {
        return Err(error(StatusCode::FORBIDDEN, "missing or wrong CSRF token"));
    }
    sessions.touch_at(&id, now);
    Ok(id)
}

/// [`check`], for a caller that needs only the refusal.
pub fn refuse(sessions: &Sessions, method: &Method, headers: &HeaderMap) -> Option<Response> {
    check(sessions, method, headers).err()
}

/// The body of a sign-in's answer: the only one that carries the CSRF token.
pub fn session_json(csrf: &str, network: &str) -> Value {
    json!({ "csrf": csrf, "network": network })
}

/// The body of `GET /api/session`: never the CSRF token, which the page already holds.
pub fn session_info_json(network: &str) -> Value {
    json!({ "network": network })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    /// A body of about `size` bytes calling `method` with one long string.
    fn padded(method: &str, size: usize) -> Vec<u8> {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{"cosigners":["{}"]}}}}"#,
            "A".repeat(size)
        )
        .into_bytes()
    }

    /// A body past [`WEB_MAX_BODY`] is read only of a call whose header names one of the methods
    /// that carry key bundles; every other call is refused by what it declares.
    #[test]
    fn a_large_body_is_read_only_of_a_call_whose_header_names_a_bundle_method() {
        assert_eq!(WEB_MAX_BODY, 1 << 20);
        assert_eq!(WEB_MAX_BUNDLE_BODY, 64 << 20);
        let named = |m: &str| bundle_method(&headers(&[(METHOD_HEADER, m)]));
        assert_eq!(named("createmultisig"), Some("createmultisig"));
        assert_eq!(named("importmultisigkeys"), Some("importmultisigkeys"));
        assert_eq!(named("signpslt"), None);
        assert_eq!(bundle_method(&headers(&[])), None);
        // Without the header, at most 1 MiB, declared or not; with it, at most 64 MiB.
        assert_eq!(body_limit(None, Some(WEB_MAX_BODY)), Ok(WEB_MAX_BODY));
        assert_eq!(body_limit(None, None), Ok(WEB_MAX_BODY));
        assert!(body_limit(None, Some(WEB_MAX_BODY + 1)).is_err());
        let large = named("createmultisig");
        assert_eq!(body_limit(large, Some(2 << 20)), Ok(WEB_MAX_BUNDLE_BODY));
        assert_eq!(body_limit(large, None), Ok(WEB_MAX_BUNDLE_BODY));
        assert!(body_limit(large, Some(WEB_MAX_BUNDLE_BODY + 1)).is_err());
    }

    /// Past [`WEB_MAX_BODY`], only the method the header named, and only a body that parses into a
    /// bounded number of JSON values.
    #[test]
    fn a_large_browser_body_is_only_the_named_bundle_call() {
        let create = Some("createmultisig");
        // Up to the general limit, any method, whatever the header names.
        assert!(check_large_body(&padded("getwalletinfo", 1000), None).is_ok());
        assert!(check_large_body(&padded("getwalletinfo", WEB_MAX_BODY - 200), create).is_ok());
        // Past it: the method that was named, and no other.
        assert!(check_large_body(&padded("getwalletinfo", 2 << 20), create).is_err());
        assert!(check_large_body(&padded("signpslt", 2 << 20), create).is_err());
        assert!(check_large_body(&padded("importmultisigkeys", 2 << 20), create).is_err());
        assert!(check_large_body(&padded("createmultisig", 2 << 20), create).is_ok());
        assert!(check_large_body(&padded("createmultisig", 2 << 20), None).is_err());
        assert!(
            check_large_body(
                &padded("importmultisigkeys", 2 << 20),
                Some("importmultisigkeys")
            )
            .is_ok()
        );
        // Not JSON, or without a method: refused.
        assert!(check_large_body(&vec![b'x'; 2 << 20], create).is_err());
        // Many tiny values (each a 32-byte node or more once parsed, from 2 bytes of body) are
        // refused before any parse, whatever the method.
        let tiny = format!(
            r#"{{"method":"createmultisig","params":{{"cosigners":[{}0]}}}}"#,
            "0,".repeat(1 << 20)
        );
        assert!(check_large_body(tiny.as_bytes(), create).is_err());
        // Commas and brackets inside strings are text, not values.
        assert_eq!(json_tokens(br#"{"a":"[,{\",]"}"#), 2);
        assert_eq!(json_tokens(br#"[1,2,{"b":[3]}]"#), 6);
    }

    /// Every setup the pages offer fits: for each number of cosigners, that many bundles of the
    /// keys per chain the pages prepare for it (`fileKeys` in `apps/wallet-web/src/shared.ts`,
    /// whose test has the same table), at the real size of a bundle; and so does its setup file
    /// once as many keys again were added.
    #[test]
    fn every_setup_the_pages_offer_fits_in_one_call() {
        use ltr_wallet::multisig::multisig_keys;
        use ltr_wallet::{Mnemonic, watch_bundle_json};
        let offered: [(usize, usize); 15] = [
            (2, 1000),
            (3, 1000),
            (4, 1000),
            (5, 800),
            (6, 600),
            (7, 500),
            (8, 500),
            (9, 400),
            (10, 400),
            (11, 300),
            (12, 300),
            (13, 300),
            (14, 250),
            (15, 250),
            (16, 250),
        ];
        // The size of a bundle is its keys' sizes: a key's grows with the digits of its index only.
        let seed = Mnemonic::from_entropy(&[7; 32]).to_seed("");
        let net = ltr_primitives::Network::Main;
        let size = |keys: &[ltr_wallet::WatchKey]| watch_bundle_json(net, keys).to_string().len();
        let one = multisig_keys(&seed, net, 999, 1);
        let two = multisig_keys(&seed, net, 998, 2);
        let per_key = (size(&two) - size(&one)).div_ceil(2);
        let around = size(&one) - 2 * per_key + 100; // and its key id
        assert!((3_900..4_100).contains(&per_key), "{per_key} bytes a key");
        for (n, count) in offered {
            for keys in [count, 2 * count] {
                let body = 1000 + n * (around + 2 * keys * per_key);
                assert!(
                    body < WEB_MAX_BUNDLE_BODY,
                    "{n} cosigners of {keys} keys: {body} bytes"
                );
                assert!(n * 2 * keys * 5 + 100 < WEB_MAX_BUNDLE_TOKENS);
            }
        }
        // The largest, built whole.
        let (n, count) = (16, 250);
        let mut key = watch_bundle_json(net, &one)["keys"][0].clone();
        key["public_key"] = serde_json::json!("ab".repeat(1952));
        let bundle = serde_json::json!({
            "format": "lataris-watch-keys", "version": 1, "network": "main",
            "keys": vec![key; 2 * count], "key_id": "0".repeat(40),
        });
        let body = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "createmultisig",
            "params": { "threshold": 9, "cosigners": vec![bundle; n], "own_keys": true,
                        "password": "x".repeat(200), "setup_id": "0".repeat(40) },
        })
        .to_string();
        assert!(body.len() < WEB_MAX_BUNDLE_BODY, "{}", body.len());
        assert!(check_large_body(body.as_bytes(), Some("createmultisig")).is_ok());
    }

    #[test]
    fn host_names() {
        assert_eq!(host_name("127.0.0.1:47534"), "127.0.0.1");
        assert_eq!(host_name("[::1]:47534"), "::1");
        assert_eq!(host_name("localhost"), "localhost");
        let ok = |h: &str| host_allowed(&headers(&[("host", h)]), &["10.0.0.2".into()]);
        assert!(ok("127.0.0.1:47534"));
        assert!(ok("LOCALHOST:1"));
        assert!(ok("[::1]:2"));
        assert!(ok("10.0.0.2:47534"));
        assert!(!ok("evil.example:47534"), "DNS rebinding");
        assert!(!ok("127.0.0.1.evil.example"));
        assert!(!host_allowed(&HeaderMap::new(), &[]));
    }

    #[test]
    fn origins() {
        let h = |o: &str, site: Option<&str>| {
            let mut v = vec![("host", "127.0.0.1:47534"), ("origin", o)];
            if let Some(s) = site {
                v.push(("sec-fetch-site", s));
            }
            same_origin(&headers(&v))
        };
        assert!(h("http://127.0.0.1:47534", None));
        assert!(h("http://127.0.0.1:47534", Some("same-origin")));
        assert!(!h("http://127.0.0.1:47534", Some("cross-site")));
        assert!(!h("http://localhost:47534", None), "another origin");
        assert!(!h("https://127.0.0.1:47534", None));
        assert!(!h("null", None));
        assert!(
            !same_origin(&headers(&[("host", "127.0.0.1:1")])),
            "no Origin"
        );
    }

    #[test]
    fn sessions_and_csrf() {
        let s = Sessions::new(9);
        let (id, csrf) = s.create().unwrap();
        assert_eq!(s.cookie_name(), "ltr_wallet_session_9");
        let cookie = format!("other=1; {SESSION_COOKIE}_8=x; {SESSION_COOKIE}_9={id}");
        let base = [
            ("host", "127.0.0.1:9"),
            ("origin", "http://127.0.0.1:9"),
            ("cookie", cookie.as_str()),
        ];
        // A read needs the token too: the cookie alone (which browsers send to every port of
        // this host) gives nothing.
        assert_eq!(
            refuse(&s, &Method::GET, &headers(&base)).map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );
        let mut with_token = base.to_vec();
        with_token.push((CSRF_HEADER, csrf.as_str()));
        assert_eq!(
            check(&s, &Method::GET, &headers(&with_token)).ok(),
            Some(id.clone())
        );
        let status = |m: &Method, extra: &[(&str, &str)]| {
            let mut v = base.to_vec();
            v.extend_from_slice(extra);
            refuse(&s, m, &headers(&v)).map(|r| r.status())
        };
        assert_eq!(status(&Method::POST, &[]), Some(StatusCode::FORBIDDEN));
        assert_eq!(
            status(&Method::POST, &[(CSRF_HEADER, "wrong")]),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(status(&Method::POST, &[(CSRF_HEADER, csrf.as_str())]), None);
        let no_cookie = headers(&[("host", "127.0.0.1:9"), (CSRF_HEADER, csrf.as_str())]);
        assert_eq!(
            refuse(&s, &Method::POST, &no_cookie).map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );
        // The same id under another service's cookie name (another port on this host), or
        // under the old unsuffixed name, is not this service's session.
        for name in [format!("{SESSION_COOKIE}_8"), SESSION_COOKIE.to_owned()] {
            let other = format!("{name}={id}");
            let h = headers(&[("host", "127.0.0.1:9"), ("cookie", other.as_str())]);
            assert_eq!(
                refuse(&s, &Method::GET, &h).map(|r| r.status()),
                Some(StatusCode::UNAUTHORIZED),
                "{name}"
            );
        }
        let set = s.set_cookie(Some(&id));
        assert!(
            set.to_str()
                .unwrap()
                .starts_with(&format!("{SESSION_COOKIE}_9={id};"))
        );
        s.remove(&id);
        assert_eq!(
            status(&Method::GET, &[(CSRF_HEADER, csrf.as_str())]),
            Some(StatusCode::UNAUTHORIZED),
            "signed out"
        );
    }

    #[test]
    fn sign_in_tokens_are_single_use_and_bounded() {
        let s = Sessions::new(9);
        let a = s.issue_sign_in().unwrap();
        let b = s.issue_sign_in().unwrap();
        assert_ne!(a, b);
        assert!(!s.take_sign_in("wrong"));
        assert!(!s.take_sign_in(""));
        assert!(s.take_sign_in(&a));
        assert!(!s.take_sign_in(&a), "used up");
        assert!(s.take_sign_in(&b));
        // Past the limit the oldest unused token goes.
        let first = s.issue_sign_in().unwrap();
        for _ in 0..MAX_SIGN_INS {
            s.issue_sign_in().unwrap();
        }
        assert!(!s.take_sign_in(&first));
    }

    #[test]
    fn challenges_are_three_distinct_positions_answered_once() {
        for _ in 0..200 {
            let p = random_positions(24).unwrap();
            assert!(p[0] < p[1] && p[1] < p[2] && p[2] < 24, "{p:?}");
        }
        let s = Sessions::new(9);
        let (id, _) = s.create().unwrap();
        assert_eq!(s.take_challenge(&id), None);
        assert!(s.set_challenge(&id, [1, 5, 9]));
        assert_eq!(s.take_challenge(&id), Some([1, 5, 9]));
        assert_eq!(s.take_challenge(&id), None, "one answer per challenge");
        assert!(!s.set_challenge("no such session", [1, 2, 3]));
    }

    #[test]
    fn a_session_ends_after_twelve_hours_however_busy_and_after_eight_idle() {
        let s = Sessions::new(9);
        let t0 = Instant::now();
        let (busy, _) = s.create_at(t0).unwrap();
        let (idle, _) = s.create_at(t0).unwrap();
        // Used every hour: alive until 12 hours after sign-in, then gone for good.
        for h in 1..12 {
            assert!(
                s.csrf_at(&busy, t0 + Duration::from_hours(h)).is_some(),
                "hour {h}"
            );
        }
        assert!(
            s.csrf_at(
                &busy,
                t0 + Duration::from_secs(SESSION_LIFETIME.as_secs() - 1)
            )
            .is_some()
        );
        assert!(s.csrf_at(&busy, t0 + SESSION_LIFETIME).is_none(), "12 h");
        assert!(s.csrf_at(&busy, t0).is_none(), "removed");
        // Unused for 8 hours: gone, however young.
        assert!(s.csrf_at(&idle, t0 + SESSION_IDLE).is_none(), "8 h idle");
        // A new sign-in drops expired ones from the table.
        let (_a, _) = s.create_at(t0).unwrap();
        let (_b, _) = s.create_at(t0 + SESSION_LIFETIME).unwrap();
        assert_eq!(s.map().len(), 1);
    }

    #[test]
    fn only_a_request_with_the_token_keeps_a_session_alive() {
        // Review round 2: a request with the cookie alone (which a page on another port can make
        // the browser send) used to reset the idle timer.
        let s = Sessions::new(9);
        let t0 = Instant::now();
        let request = |id: &str, token: Option<&str>| {
            let cookie = format!("{SESSION_COOKIE}_9={id}");
            let mut h = vec![("host", "127.0.0.1:9"), ("cookie", cookie.as_str())];
            if let Some(t) = token {
                h.push((CSRF_HEADER, t));
            }
            headers(&h)
        };
        let late = t0 + SESSION_IDLE.checked_sub(Duration::from_secs(60)).unwrap();
        let (id, csrf) = s.create_at(t0).unwrap();
        assert_eq!(
            check_at(&s, &Method::GET, &request(&id, None), late).map_err(|r| r.status()),
            Err(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_at(
                &s,
                &Method::GET,
                &request(&id, Some(&csrf)),
                t0 + SESSION_IDLE
            )
            .map_err(|r| r.status()),
            Err(StatusCode::UNAUTHORIZED),
            "idle since sign-in: the request without the token did not count"
        );
        // A request with the token does count.
        let (id, csrf) = s.create_at(t0).unwrap();
        assert!(check_at(&s, &Method::GET, &request(&id, Some(&csrf)), late).is_ok());
        assert!(
            check_at(
                &s,
                &Method::GET,
                &request(&id, Some(&csrf)),
                t0 + SESSION_IDLE
            )
            .is_ok()
        );
    }

    #[test]
    fn signing_out_ends_every_session_and_a_password_change_every_other() {
        let s = Sessions::new(9);
        let ids: Vec<String> = (0..4).map(|_| s.create().unwrap().0).collect();
        assert_eq!(s.remove_all_but(Some(&ids[1])), 3);
        assert!(
            s.csrf(&ids[1]).is_some(),
            "the session that changed it stays"
        );
        for id in [&ids[0], &ids[2], &ids[3]] {
            assert!(s.csrf(id).is_none());
        }
        s.create().unwrap();
        assert_eq!(s.remove_all_but(None), 2);
        assert!(s.csrf(&ids[1]).is_none());
        assert_eq!(s.remove_all_but(Some("no such session")), 0);
    }

    #[test]
    fn session_limit_evicts_the_oldest() {
        let s = Sessions::new(9);
        let (first, _) = s.create().unwrap();
        for _ in 0..MAX_SESSIONS {
            s.create().unwrap();
        }
        assert!(s.csrf(&first).is_none());
        assert_eq!(s.map().len(), MAX_SESSIONS);
    }
}
