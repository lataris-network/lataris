//! [`VaultCore`]: one browser vault's wallet, its create and restore flows, its methods and its
//! address sync. Everything secret stays here: the host gets sealed rows, method results (which
//! never hold the words, the seed or a key) and the words only while a wallet is being created.

use ltr_json::Params;
use ltr_json::error::{INVALID_PARAMETER, METHOD_NOT_FOUND, RpcError};
use ltr_primitives::encode::Encode;
use ltr_primitives::{Network, Transaction, decode};
use ltr_wallet::addrsync::SyncStep;
use ltr_wallet::file::{self, KdfParams};
use ltr_wallet::split;
use ltr_wallet::{
    KeyChain, MAX_RESCAN_GAP, Mnemonic, VaultChanges, VaultImage, Wallet, WalletError,
    WalletOptions, check_new_password, first_receive_address,
};
use ltr_wallet_api::methods::{check_recovery_words, wallet_err};
use ltr_wallet_api::{Host, call};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::NETWORK;
use crate::host::WebHost;
use crate::service::{Fees, Tip, fetched_txs, history_reply, history_request};

/// The wallet methods the browser wallet answers: the everyday subset of walletd's browser
/// methods (`WEB_METHODS`, tested). Unlock, lock, the password change, create and restore are
/// the vault's own operations; invoices, savings, multisig, watch-only, coin control, message
/// signing, transfer frames, the work figures and rescans stay with the desktop wallet.
pub const BROWSER_METHODS: &[&str] = &[
    "checkrecoverywords",
    "createbumppslt",
    "createcancelpslt",
    "createpslt",
    "createsendallpslt",
    "decodepslt",
    "estimatefees",
    "exportlabels",
    "exporttransactions",
    "finalizepslt",
    "getbalances",
    "getnewaddress",
    "getreceiveaddress",
    "getrecoverycard",
    "getrecoverychallenge",
    "gettransaction",
    "getwallethealth",
    "getwalletinfo",
    "importlabels",
    "listaddressbook",
    "listreceiveaddresses",
    "listrecipients",
    "listtransactions",
    "listunspent",
    "listwalletevents",
    "setlabel",
    "signpslt",
    "validateaddress",
];

/// The codes of the vault's own refusals (beside the wallet methods' codes, docs/WALLET.md).
pub struct Code;

impl Code {
    /// The wallet is locked: unlock first.
    pub const LOCKED: i64 = -13;
    /// Wrong password.
    pub const WRONG_PASSWORD: i64 = -14;
    /// A created wallet whose words were not checked hands out no address.
    pub const BACKUP_REQUIRED: i64 = -53;
    /// No vault is open.
    pub const CLOSED: i64 = -60;
    /// The stored rows do not add up, or are not this vault's: restore from the words.
    pub const INCONSISTENT: i64 = -61;
    /// The wallet service is on another test network (the testnet was reset).
    pub const TESTNET_RESET: i64 = -62;
    /// A wallet file sealed below the least key-derivation cost.
    pub const WEAK_FILE: i64 = -63;
    /// A main-network wallet's service is on another network (a misconfigured site).
    pub const WRONG_SERVICE: i64 = -70;
    /// Not a wallet file, or another network's.
    pub const BAD_FILE: i64 = -65;
    /// Not 24 words of the list with a matching checksum.
    pub const BAD_WORDS: i64 = -66;
    /// The new password is too short.
    pub const WEAK_PASSWORD: i64 = -67;
    /// Create before the words were checked, or a check before the words were made.
    pub const OUT_OF_ORDER: i64 = -68;
}

/// A refusal: a code ([`Code`] or a wallet RPC code) and English text for logs and the
/// desktop's messages (the browser's pages show their own text by code).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreError {
    /// The code.
    pub code: i64,
    /// What happened.
    pub message: String,
    /// The error's `data` (docs/RPC.md, "Error reasons"): a stable `reason` and the figures of
    /// a sentence in the page's language.
    pub data: Option<Value>,
}

impl CoreError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn with_reason(self, reason: &'static str) -> Self {
        self.with_data_member("reason", json!(reason))
    }

    fn with_data_member(mut self, key: &str, value: Value) -> Self {
        let mut m = match self.data.take() {
            Some(Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        m.insert(key.to_owned(), value);
        self.data = Some(Value::Object(m));
        self
    }
}

impl From<RpcError> for CoreError {
    fn from(e: RpcError) -> Self {
        Self {
            code: e.code,
            message: e.message,
            data: e.data,
        }
    }
}

impl From<WalletError> for CoreError {
    fn from(e: WalletError) -> Self {
        let code = match &e {
            WalletError::Inconsistent(_) | WalletError::Tampered(_) => Code::INCONSISTENT,
            WalletError::WrongNetwork { .. } | WalletError::File(_) => Code::BAD_FILE,
            WalletError::WeakKdf(_) => Code::WEAK_FILE,
            WalletError::Mnemonic(_) => Code::BAD_WORDS,
            _ => wallet_err(&e).code,
        };
        let data = wallet_err(&e).data;
        Self {
            code,
            message: e.to_string(),
            data,
        }
    }
}

type Result<T> = std::result::Result<T, CoreError>;

/// The words of a wallet being created, until it is sealed.
struct Pending {
    words: Mnemonic,
    /// The positions (0-based, ascending) of the check, once asked.
    quiz: Option<[usize; 3]>,
    /// The check was passed.
    passed: bool,
}

/// Three distinct word positions, 0-based and ascending, from the operating system's (the
/// browser's) randomness.
fn three_positions() -> Result<[usize; 3]> {
    let mut picked: Vec<usize> = Vec::with_capacity(3);
    while picked.len() < 3 {
        let mut b = [0u8; 1];
        getrandom::fill(&mut b).map_err(|_| CoreError::new(INVALID_PARAMETER, "no randomness"))?;
        // 240 is the largest multiple of 24 below 256: no position is likelier than another.
        let n = usize::from(b[0]);
        if n < 240 && !picked.contains(&(n % 24)) {
            picked.push(n % 24);
        }
    }
    picked.sort_unstable();
    match picked.as_slice() {
        [a, b, c] => Ok([*a, *b, *c]),
        _ => Err(CoreError::new(INVALID_PARAMETER, "no randomness")),
    }
}

/// The browser vault's wallet. One per worker.
pub struct VaultCore {
    host: WebHost,
    network: Network,
    pending: Option<Pending>,
    /// The positions of an open backup check (`getrecoverychallenge`).
    challenge: Option<[usize; 3]>,
}

impl Default for VaultCore {
    fn default() -> Self {
        Self::new()
    }
}

impl VaultCore {
    /// The core of this build's network ([`NETWORK`]), sealing at [`KdfParams::DEFAULT`].
    pub fn new() -> Self {
        Self::with(NETWORK, KdfParams::DEFAULT)
    }

    fn with(network: Network, kdf: KdfParams) -> Self {
        let options = WalletOptions {
            kdf,
            ..WalletOptions::default()
        };
        Self {
            host: WebHost::new(network, options),
            network,
            pending: None,
            challenge: None,
        }
    }

    /// The network's name (`main` or `devnet`, or `regtest` in a test build).
    pub fn network(&self) -> &'static str {
        self.network.name()
    }

    fn wallet<T>(&self, f: impl FnOnce(&mut Wallet) -> T) -> Result<T> {
        self.host
            .with_wallet(f)
            .ok_or_else(|| CoreError::new(Code::CLOSED, "vault_closed"))
    }

    fn require_none(&self) -> Result<()> {
        if self.host.wallet().is_some() {
            return Err(CoreError::new(INVALID_PARAMETER, "a vault is open"));
        }
        Ok(())
    }

    /// `none` (no vault open), `closed` (opened sealed: nothing read yet), `view` (open, signing
    /// locked) or `unlocked`.
    pub fn state(&self) -> &'static str {
        self.host
            .with_wallet(|w| {
                if w.is_db_sealed() {
                    "closed"
                } else if w.is_locked() {
                    "view"
                } else {
                    "unlocked"
                }
            })
            .unwrap_or("none")
    }

    // --- Create: words, check, password (the comps' order). ---

    /// Make 24 new words for a wallet to create; they stay here until [`VaultCore::create`]
    /// (or the next call), and are the only secret that ever leaves the core.
    pub fn new_words(&mut self) -> Result<Zeroizing<String>> {
        self.require_none()?;
        let words = Mnemonic::generate().map_err(CoreError::from)?;
        let phrase = Zeroizing::new(words.phrase().to_owned());
        self.pending = Some(Pending {
            words,
            quiz: None,
            passed: false,
        });
        Ok(phrase)
    }

    /// The words of the wallet being created, again ("Show the words again").
    pub fn show_words(&self) -> Result<Zeroizing<String>> {
        self.pending
            .as_ref()
            .map(|p| Zeroizing::new(p.words.phrase().to_owned()))
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no words to show"))
    }

    /// The check's three positions, 1-based (the same until the check is passed).
    pub fn quiz(&mut self) -> Result<[u32; 3]> {
        let p = self
            .pending
            .as_mut()
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no words to check"))?;
        let q = match p.quiz {
            Some(q) => q,
            None => *p.quiz.insert(three_positions()?),
        };
        Ok(q.map(|i| u32::try_from(i + 1).unwrap_or(u32::MAX)))
    }

    /// Whether `words` are the words at the check's positions, in order (case and spaces
    /// ignored). A pass lets [`VaultCore::create`] seal them.
    pub fn confirm_words(&mut self, words: &[&str]) -> Result<bool> {
        let p = self
            .pending
            .as_mut()
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no words to check"))?;
        let q = p
            .quiz
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "ask the check first"))?;
        let have: Vec<&str> = p.words.phrase().split(' ').collect();
        let ok = words.len() == q.len()
            && q.iter().zip(words).all(|(i, w)| {
                have.get(*i)
                    .is_some_and(|h| *h == w.trim().to_lowercase().as_str())
            });
        p.passed |= ok;
        Ok(ok)
    }

    /// The words of the wallet being created as split recovery words ([WAL-16]): `count` sheets,
    /// any `threshold` of which restore it (`2 ≤ threshold ≤ count ≤ 16`). Only while the words
    /// are being created, as [`VaultCore::show_words`]: once the vault is sealed neither the words
    /// nor sheets ever leave the core again (review finding R-11). Every call makes a new set.
    pub fn new_sheets(&self, threshold: u8, count: u8) -> Result<Vec<Zeroizing<String>>> {
        let p = self
            .pending
            .as_ref()
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no words to split"))?;
        Ok(split::split_mnemonic(&p.words, threshold, count)?)
    }

    /// Whether `sheets` restore the words being created (a check in place of the three words):
    /// a pass lets [`VaultCore::create`] seal them. A damaged sheet is refused with its reason.
    pub fn confirm_sheets(&mut self, sheets: &[&str]) -> Result<bool> {
        let p = self
            .pending
            .as_mut()
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no words to check"))?;
        let given = split::mnemonic_from_sheets(sheets)?;
        let (want, got) = (p.words.entropy(), given.entropy());
        let ok = want
            .iter()
            .zip(got.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
        p.passed |= ok;
        Ok(ok)
    }

    /// `None` when `sheets` restore a wallet; else the refusal (its reason and figures) that
    /// [`VaultCore::restore_sheets`] would give, so a page can name the sheet and word at fault
    /// before it asks for a password.
    pub fn sheets_problem(sheets: &[&str]) -> Option<CoreError> {
        split::mnemonic_from_sheets(sheets)
            .err()
            .map(CoreError::from)
    }

    /// Seal the checked words under `password` (and `passphrase`) as vault `id`: open and
    /// unlocked, counted as backed up. The words are dropped.
    pub fn create(&mut self, id: [u8; 16], password: &str, passphrase: &str) -> Result<()> {
        self.require_none()?;
        if !self.pending.as_ref().is_some_and(|p| p.passed) {
            return Err(CoreError::new(Code::OUT_OF_ORDER, "check the words first"));
        }
        check_new_password(password)
            .map_err(|e| CoreError::new(Code::WEAK_PASSWORD, e.to_string()))?;
        let pending = self
            .pending
            .take()
            .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no words"))?;
        let birth = self.host.service().tip().map_or(0, |t| t.height);
        let mut w = Wallet::create_vault(
            id,
            self.network,
            password,
            &pending.words,
            passphrase,
            birth,
            self.host.options(),
            false,
        )?;
        w.record_backup_verified(ltr_wallet::wallet::now())?;
        self.install_unlocked(w);
        Ok(())
    }

    /// Restore from `words` as a new vault `id`: open, unlocked, counted as backed up, and
    /// scanning the chain with a [`MAX_RESCAN_GAP`] window until the service has nothing more.
    pub fn restore(
        &mut self,
        id: [u8; 16],
        words: &str,
        passphrase: &str,
        password: &str,
    ) -> Result<()> {
        self.require_none()?;
        let m = Mnemonic::parse(words).map_err(CoreError::from)?;
        self.restore_from(id, &m, passphrase, password)
    }

    /// Restore from split recovery words ([WAL-16]) as a new vault `id`, as
    /// [`VaultCore::restore`]: the 24 words they restore never leave the core.
    pub fn restore_sheets(
        &mut self,
        id: [u8; 16],
        sheets: &[&str],
        passphrase: &str,
        password: &str,
    ) -> Result<()> {
        self.require_none()?;
        let m = split::mnemonic_from_sheets(sheets)?;
        self.restore_from(id, &m, passphrase, password)
    }

    fn restore_from(
        &mut self,
        id: [u8; 16],
        m: &Mnemonic,
        passphrase: &str,
        password: &str,
    ) -> Result<()> {
        check_new_password(password)
            .map_err(|e| CoreError::new(Code::WEAK_PASSWORD, e.to_string()))?;
        let mut w = Wallet::create_vault(
            id,
            self.network,
            password,
            m,
            passphrase,
            0,
            self.host.options(),
            true,
        )?;
        w.record_backup_verified(ltr_wallet::wallet::now())?;
        w.rescan_with_gap(MAX_RESCAN_GAP)?;
        self.install_unlocked(w);
        Ok(())
    }

    /// Open a wallet file (`.ltw`, [WAL-3]) with its `password` (refused below
    /// [`KdfParams::FLOOR`] and on another network), and restore its words as vault `id`
    /// sealed under `new_password` here.
    pub fn import(
        &mut self,
        id: [u8; 16],
        ltw: &[u8],
        password: &str,
        new_password: &str,
    ) -> Result<()> {
        self.require_none()?;
        let secrets = file::open_checked(ltw, password, true)?;
        if secrets.network != self.network.name() {
            return Err(CoreError::new(Code::BAD_FILE, "wrong_network"));
        }
        let m = secrets.mnemonic()?;
        let passphrase = Zeroizing::new(secrets.passphrase.clone());
        drop(secrets);
        self.restore_from(id, &m, &passphrase, new_password)
    }

    fn install_unlocked(&mut self, w: Wallet) {
        self.host.install(Some(w));
        self.host.note_unlock(None);
    }

    /// Open the stored vault `image`, sealed: nothing in its rows is read before
    /// [`VaultCore::unlock`].
    pub fn open(&mut self, image: VaultImage) -> Result<()> {
        self.require_none()?;
        let w = Wallet::open_vault(image, self.network, self.host.options())?;
        self.host.install(Some(w));
        Ok(())
    }

    /// Unlock with `password`: one Argon2id run opens the file and the rows (from `closed`), or
    /// the keys again (from `view`). The worker counts wrong tries before calling this.
    pub fn unlock(&mut self, password: &str) -> Result<()> {
        self.wallet(|w| w.unlock(password, None))??;
        self.host.note_unlock(None);
        Ok(())
    }

    /// Lock signing: the keys are forgotten, balances and history stay readable (`view`).
    pub fn lock_keys(&mut self) {
        let _ = self.wallet(Wallet::lock_keys);
        self.host.note_lock();
    }

    /// Close the vault: the wallet and everything read from it are dropped (and wiped).
    pub fn close(&mut self) {
        self.host.install(None);
        self.challenge = None;
        self.pending = None;
    }

    /// The changes to store, in one transaction, before the host answers.
    pub fn take_changes(&mut self) -> VaultChanges {
        self.wallet(Wallet::take_vault_changes).unwrap_or_default()
    }

    /// A new password for the wallet file (the rows' key is kept inside it, so only the file
    /// changes).
    pub fn change_password(&mut self, old: &str, new: &str) -> Result<()> {
        check_new_password(new).map_err(|e| CoreError::new(Code::WEAK_PASSWORD, e.to_string()))?;
        self.wallet(|w| w.change_password(old, new))??;
        Ok(())
    }

    /// The vault's epoch (About), while open.
    pub fn epoch(&self) -> Option<u64> {
        self.host.with_wallet(|w| w.vault_epoch()).flatten()
    }

    /// Whether the open vault's first receive address is the one `words` (with `passphrase`)
    /// derive: the check before a restored vault replaces the old one.
    pub fn first_address_matches(&self, words: &str, passphrase: &str) -> Result<bool> {
        let m = Mnemonic::parse(words).map_err(CoreError::from)?;
        let want = first_receive_address(&m, passphrase, self.network)?;
        let have = self.wallet(|w| w.addresses(KeyChain::Receive, 0, 1))??;
        Ok(have.first().is_some_and(|(_, a)| *a == want))
    }

    /// [`VaultCore::first_address_matches`] for split recovery words ([WAL-16]).
    pub fn first_address_matches_sheets(&self, sheets: &[&str], passphrase: &str) -> Result<bool> {
        let m = split::mnemonic_from_sheets(sheets)?;
        let want = first_receive_address(&m, passphrase, self.network)?;
        let have = self.wallet(|w| w.addresses(KeyChain::Receive, 0, 1))??;
        Ok(have.first().is_some_and(|(_, a)| *a == want))
    }

    /// The words check of the open, unlocked vault for the vault `id` ([`Wallet::words_check`]):
    /// kept beside each vault, and compared with the old vault's before a replacing restore
    /// deletes it (review C, L1).
    pub fn words_check(&self, id: &[u8; 16]) -> Result<[u8; 32]> {
        Ok(self.wallet(|w| w.words_check(id))??)
    }

    /// What a restore found: receive addresses with a payment, and the last such index.
    pub fn restore_summary(&self) -> Result<(u32, Option<u32>)> {
        self.wallet(|w| {
            let used: Vec<u32> = w
                .receive_addresses()
                .iter()
                .filter(|a| a.tx_count > 0)
                .map(|a| a.index)
                .collect();
            (
                u32::try_from(used.len()).unwrap_or(u32::MAX),
                used.iter().copied().max(),
            )
        })
    }

    // --- Methods. ---

    fn backed_up(&self) -> bool {
        self.host
            .with_wallet(|w| w.backup_verified().is_some())
            .unwrap_or(false)
    }

    /// Run wallet method `method` (walletd's names and JSON) on the open vault.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        if !BROWSER_METHODS.contains(&method) {
            return Err(CoreError::new(
                METHOD_NOT_FOUND,
                format!("{method} is not available in the browser wallet"),
            )
            .with_reason("not_available_here")
            .with_data_member("method", json!(method)));
        }
        let p = Params(params);
        match method {
            "getrecoverychallenge" => {
                let q = three_positions()?;
                self.challenge = Some(q);
                return Ok(json!({ "positions": q.map(|i| i + 1) }));
            }
            "checkrecoverywords" => {
                let q = self
                    .challenge
                    .take()
                    .ok_or_else(|| CoreError::new(Code::OUT_OF_ORDER, "no open check"))?;
                return Ok(check_recovery_words(&self.host, params, &q)?);
            }
            "getreceiveaddress" | "getnewaddress" if !self.backed_up() => {
                return Err(CoreError::new(Code::BACKUP_REQUIRED, "backup_required"));
            }
            "createpslt" | "createsendallpslt" => {
                let floor = self.host.service().fees().map_or(1, |f| f.floor);
                if p.opt_u64(1, "fee_rate")?.is_some_and(|r| r < floor) {
                    return Err(CoreError::new(
                        INVALID_PARAMETER,
                        format!("the fee rate is below the network's least, {floor} units/vB"),
                    ));
                }
            }
            "finalizepslt" if p.opt_bool(1, "broadcast")?.unwrap_or(true) => {
                return Err(CoreError::new(
                    INVALID_PARAMETER,
                    "the browser wallet broadcasts through finalize and record_broadcast",
                ));
            }
            _ => {}
        }
        let mut v = call(&self.host, method, params)?;
        match method {
            "getwalletinfo" => {
                let vault = self
                    .host
                    .with_wallet(|w| (w.vault_id(), w.vault_epoch()))
                    .map(|(id, epoch)| json!({ "id": id.map(hex::encode), "epoch": epoch }));
                if let Some(o) = v.as_object_mut() {
                    o.insert("vault".into(), vault.unwrap_or(Value::Null));
                    o.insert("backed_up".into(), json!(self.backed_up()));
                    o.insert("unlocked_for".into(), Value::Null);
                }
            }
            "gettransaction" => {
                if let Some(o) = v.as_object_mut() {
                    o.remove("work");
                }
            }
            "estimatefees" => {
                if let (Some(f), Some(o)) = (self.host.service().fees(), v.as_object_mut()) {
                    o.insert("estimated".into(), json!(f.estimated));
                    o.insert("floor".into(), json!(f.floor));
                }
            }
            _ => {}
        }
        Ok(v)
    }

    /// Finalize a fully signed PSLT without sending it: `(txid, hex)` for the worker to send
    /// through the service.
    pub fn finalize(&mut self, pslt: &str) -> Result<(String, String)> {
        let v = call(
            &self.host,
            "finalizepslt",
            &json!({ "pslt": pslt, "broadcast": false }),
        )?;
        let s = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok((s("txid"), s("hex")))
    }

    /// Record a transaction the service accepted: pending at once, and kept pending for a while
    /// even before the service lists it.
    pub fn record_broadcast(&mut self, hex_tx: &str) -> Result<()> {
        let bytes = hex::decode(hex_tx).map_err(|_| CoreError::new(INVALID_PARAMETER, "hex"))?;
        let tx: Transaction =
            decode(&bytes).map_err(|e| CoreError::new(INVALID_PARAMETER, e.to_string()))?;
        debug_assert_eq!(tx.encode(), bytes);
        self.wallet(|w| {
            if w.is_relevant(&tx) {
                w.record_sent(&tx)
            } else {
                Ok(())
            }
        })??;
        self.host.wake();
        Ok(())
    }

    // --- The wallet service. ---

    /// Take a `/tip` answer. A service on another genesis (a reset test network) is refused.
    pub fn set_tip(&mut self, v: &Value) -> Result<()> {
        let tip = Tip::from_json(v).map_err(|e| CoreError::new(INVALID_PARAMETER, e))?;
        if tip.genesis != ltr_wallet::genesis_hash(self.network) {
            // A test network is reset by starting a new chain; main never is.
            return Err(if self.network == Network::Main {
                CoreError::new(Code::WRONG_SERVICE, "service_network")
            } else {
                CoreError::new(Code::TESTNET_RESET, "testnet_reset")
            });
        }
        let height = tip.height;
        self.host.service().set_tip(tip);
        self.host.set_status(|s| s.node_height = Some(height));
        Ok(())
    }

    /// Take a `/fees` answer.
    pub fn set_fees(&mut self, v: &Value) -> Result<()> {
        let fees = Fees::from_json(v).map_err(|e| CoreError::new(INVALID_PARAMETER, e))?;
        self.host.service().set_fees(fees);
        Ok(())
    }

    /// The next `/history` body of this round (`None`: the round is over; the next call starts
    /// another). `now`: Unix seconds.
    pub fn sync_request(&mut self, now: u64) -> Result<Option<Value>> {
        let req = self.wallet(|w| w.addr_sync_request(now))??;
        if req.is_none() {
            self.host.set_status(|s| {
                s.last_synced = Some(now);
                s.error = None;
            });
        }
        Ok(req.as_ref().map(history_request))
    }

    /// Take a `/history` answer: the txids to fetch with `/txs` (50 at a time).
    pub fn sync_apply_history(&mut self, v: &Value) -> Result<Vec<String>> {
        let reply = history_reply(v).map_err(|e| CoreError::new(INVALID_PARAMETER, e))?;
        let txids = self.wallet(|w| w.addr_sync_apply_history(reply))??;
        Ok(txids.iter().map(ToString::to_string).collect())
    }

    /// Take a `/txs` answer: how many new keys the window grew by (0: nothing more).
    pub fn sync_apply_txs(&mut self, v: &Value) -> Result<usize> {
        let fetched = fetched_txs(v).map_err(|e| CoreError::new(INVALID_PARAMETER, e))?;
        let step = self.wallet(|w| w.addr_sync_apply_txs(&fetched))??;
        Ok(match step {
            SyncStep::More(keys) => keys.len(),
            SyncStep::Done => 0,
        })
    }

    /// Record a failed sync (shown by `getwalletinfo`'s `sync_error`).
    pub fn sync_failed(&mut self, what: &str) {
        let what = what.to_owned();
        self.host.set_status(|s| s.error = Some(what));
    }

    /// Whether a method asked for a sync since the last call.
    pub fn take_woken(&self) -> bool {
        self.host.take_woken()
    }

    /// A core on `network` with a fast key derivation, for tests.
    #[cfg(test)]
    pub(crate) fn for_tests(network: Network) -> Self {
        Self::with(network, KdfParams::INSECURE_TEST)
    }
}

#[cfg(test)]
mod tests;
