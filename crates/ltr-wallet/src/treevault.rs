//! Vaults: coins in a policy-tree output (version 0x05, [PT-TREE], LIP-2) that wait before they
//! can be spent ([WAL-15], docs/WALLET.md "Vaults").
//!
//! Two kinds, both built from the leaves of LIP-2 alone (no rule of their own):
//! - **locked** (until a block height `H`): one leaf, the owner's key with `absolute = H`. The
//!   root is that leaf's hash. The owner spends once block `H` is mined ([TX-8]: `lock_time = H`
//!   is final in block `H + 1`).
//! - **recovery** (a recovery key after `N` blocks): two leaves, the owner's key with no lock, and
//!   the recovery key with `relative = N` blocks. The root is `B(owner_leaf_hash,
//!   recovery_leaf_hash)`. The owner spends at any time; the recovery key from `N` blocks after
//!   the coin's confirmation ([TX-9]), counted again for each new coin (a renewal pays the coins
//!   back to the same root).
//!
//! The owner's keys come from the [WAL-1] seed, so the 24 words find a vault again: the owner key
//! of vault `i` is the [WAL-2] key at `m/204'/coin'/5'/0'/i'`, a recovery key the wallet hands to
//! someone else's vault is at `m/204'/coin'/5'/1'/j'`, and the memo key (below) is
//! `SHA-256("LTR/vaultmemokey" ‖ ξ(m/204'/coin'/5'/2'/0'))`. Account 5 keeps vault keys apart from
//! every other key (0 single-key, 1 multisig, 2 and 3 savings, 4 swaps).
//!
//! The funding transaction carries a 54-byte memo as a data carrier, so a restore from the words
//! finds the vault's terms in the wallet's own transactions:
//!
//! ```text
//! memo = 0x10 ‖ nonce[4] ‖ (index u32 ‖ kind u8 ‖ lock u32 ‖ recovery_leaf_hash[32]) ⊕ ks ‖ mac[8]
//! ks   = SHA-256("LTR/vaultmemo" ‖ k ‖ nonce ‖ 0x00) ‖ SHA-256("LTR/vaultmemo" ‖ k ‖ nonce ‖ 0x01), first 41 bytes
//! mac  = first 8 bytes of SHA-256("LTR/vaultmac" ‖ k ‖ memo[0..46] ‖ root)
//! ```
//!
//! Integers are little-endian; `kind` is 0 (locked) or 1 (recovery); the recovery leaf hash is
//! zero for a locked vault. The memo is readable only with the memo key and binds the root of the
//! output beside it. A recovery key's own public key (1,952 bytes) does not fit in a memo: the
//! wallet writes a recovery sheet ([`VaultSheet`]) with both leaves, which the recovery key's
//! holder imports to claim, and which a watch-only wallet imports to follow the vault.

use std::fmt;

use base64::Engine;
pub use ltr_crypto::PublicKey;
use ltr_crypto::SecretKey;
pub use ltr_crypto::hash::Hash256;
use ltr_crypto::hash::sha256;
use ltr_primitives::ptree::{PolicyLeaf, branch_hash};
use ltr_primitives::{ActiveVersions, Address, Network, OutputLock};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::derive::{PURPOSE, coin_type, derive_xi};
use crate::error::{Result, WalletError};

/// **The switch for the main network.** `false`: on main every vault screen and API method is
/// present but refused with [`MAIN_REFUSAL`]; regtest and the testnet (devnet) work. The owner
/// turns it on in a release that opens vaults on main (docs/WALLET.md, "Vaults").
pub const VAULTS_ON_MAIN: bool = false;

/// The refusal on the main network while [`VAULTS_ON_MAIN`] is off.
pub const MAIN_REFUSAL: &str =
    "Vaults are not available on the main network. They work on the testnet and on regtest.";

/// The account of vault keys (purpose 204').
pub const VAULT_ACCOUNT: u32 = 5;
/// The chain of the owner keys, one per vault (index = the vault's index).
pub const OWNER_CHAIN: u32 = 0;
/// The chain of the recovery keys this wallet hands to other people's vaults.
pub const RECOVERY_CHAIN: u32 = 1;
/// The chain of the memo key (index 0).
pub const MEMO_KEY_CHAIN: u32 = 2;
/// The memo's version byte (a swap memo starts 0x01 or 0x02 and is 78 bytes long).
pub const MEMO_VERSION: u8 = 0x10;
/// Memo length.
pub const MEMO_LEN: usize = 54;
/// Length of the encrypted body.
const BODY_LEN: usize = 41;
/// Length of the memo's check.
const MAC_LEN: usize = 8;
/// The longest delay a recovery key waits: a [TX-9] height lock has 16 bits.
pub const MAX_DELAY_BLOCKS: u32 = 0xFFFF;
/// The shortest delay a recovery vault accepts.
pub const MIN_DELAY_BLOCKS: u32 = 1;
/// Indexes past the last one handed out that an import or a signature searches for a key of
/// this wallet.
pub const KEY_SEARCH: u32 = 100;
/// The recovery sheet's `format`.
pub const SHEET_FORMAT: &str = "lataris-vault-sheet";
/// The recovery sheet's `version`.
pub const SHEET_VERSION: u64 = 1;
/// How many hex digits of a hash people compare: a recovery key's fingerprint, a sheet's check.
pub const COMPARE_DIGITS: usize = 40;
/// How many of them earlier versions wrote as a sheet's check: such a sheet still opens.
pub const SHORT_CHECK_DIGITS: usize = 16;
/// The first part of a recovery key's text form.
pub const RECOVERY_KEY_PREFIX: &str = "ltrkey1";
/// Heights at and above this are Unix times in an absolute lock ([TX-8]): a vault locks by height.
const LOCKTIME_THRESHOLD: u32 = 500_000_000;

/// What every vault view and the command line say before a vault is made ([`VAULT_NOTICE_CODE`]
/// names it for a translated screen): the rescue rule of ADR 0015 covers the keys of ordinary
/// addresses only (`docs/KNOWN_ISSUES.md`).
pub const VAULT_NOTICE: &str = "The rescue rule for a break of ML-DSA-65 (ADR 0015) does not \
     cover vault keys yet: if that signature scheme were ever broken, the coins in a vault, an \
     inheritance vault included, would be frozen rather than rescued, while coins at ordinary \
     addresses could be rescued once the rule is activated.";

/// The machine-readable name of [`VAULT_NOTICE`].
pub const VAULT_NOTICE_CODE: &str = "vault_keys_not_rescuable";

/// The most blocks ahead of the tip a new locked vault may be locked for: 30 calendar years, with
/// at most 8 leap days, at one-minute blocks. Nobody can open a locked vault early, so a height or a
/// year typed wrong would keep the coins from their owner for generations. A limit on what this
/// wallet makes, not on what it reads: a memo or a sheet with a later height is still followed.
pub const MAX_LOCK_AHEAD: u32 = 10_958 * 1_440;

/// How far below the height a recovery sheet names its import looks for the vault's coins: a day of
/// blocks. The height is the maker's tip; when the blocks up to it are replaced by others, the
/// funding can confirm in one of the new blocks, below that height.
pub const SHEET_SCAN_MARGIN: u32 = 1_440;

/// The most blocks the import of a recovery sheet reads again without being told to: some thirty
/// days of them. A sheet names its height itself, so one that names the first block would otherwise
/// have the wallet read its whole chain again unasked.
pub const SHEET_SCAN_UNASKED: u32 = 30 * SHEET_SCAN_MARGIN;

/// The first block of the main network in which an output can hold value: the genesis output is
/// worth 0 ([GEN-1]) and blocks 1 to 4,320 pay no subsidy (ADR 0013), and with nothing to spend
/// there are no fees either. So no vault coin of value, and no transaction of a wallet's coins
/// that could fund one, exists below it: the one-time vault scan ([`crate::Wallet`],
/// docs/WALLET.md "Vaults on the main network") never starts lower.
pub const MAIN_VAULT_SCAN_FLOOR: u32 = 4_321;

/// A test's own position of the switch, on its own thread: `Some(on)` makes regtest stand for the
/// main network with the switch at `on`, so the switch-on path runs in tests while
/// [`VAULTS_ON_MAIN`] stays as committed. It exists only in this crate's own test build.
#[cfg(test)]
pub(crate) mod test_switch {
    use std::cell::Cell;

    thread_local! {
        static SWITCH: Cell<Option<bool>> = const { Cell::new(None) };
    }

    /// Set (or, with `None`, clear) this thread's switch.
    pub(crate) fn set(on: Option<bool>) {
        SWITCH.with(|s| s.set(on));
    }

    pub(super) fn get() -> Option<bool> {
        SWITCH.with(Cell::get)
    }
}

/// Whether the switch is on: [`VAULTS_ON_MAIN`] (in this crate's tests, the test's own position).
pub fn main_switch() -> bool {
    #[cfg(test)]
    if let Some(on) = test_switch::get() {
        return on;
    }
    VAULTS_ON_MAIN
}

/// Whether vaults on `network` wait for the switch: the main network (in this crate's tests, also
/// regtest while a test sets the switch).
pub fn behind_switch(network: Network) -> bool {
    #[cfg(test)]
    if test_switch::get().is_some() && network == Network::Regtest {
        return true;
    }
    network == Network::Main
}

/// Refused on `network` unless vaults are open there: always on regtest and the testnet, on main
/// only with [`VAULTS_ON_MAIN`].
pub fn check_network(network: Network) -> Result<()> {
    if behind_switch(network) && !main_switch() {
        return Err(WalletError::reasoned("vaults_unavailable", MAIN_REFUSAL));
    }
    Ok(())
}

/// Whether vaults are open on `network` ([`check_network`]).
pub fn available(network: Network) -> bool {
    check_network(network).is_ok()
}

/// Which kind of vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VaultKind {
    /// Only the owner, only from a block height.
    Locked,
    /// The owner at any time; a recovery key after a delay without movement.
    Recovery,
}

impl VaultKind {
    /// The name in the API and on the sheet.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::Recovery => "recovery",
        }
    }

    /// From [`Self::name`].
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "locked" => Some(Self::Locked),
            "recovery" => Some(Self::Recovery),
            _ => None,
        }
    }

    const fn byte(self) -> u8 {
        match self {
            Self::Locked => 0,
            Self::Recovery => 1,
        }
    }

    const fn from_byte(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Locked),
            1 => Some(Self::Recovery),
            _ => None,
        }
    }
}

impl fmt::Display for VaultKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What this wallet is to a vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VaultRole {
    /// It made the vault: it holds the owner key.
    Owner,
    /// It holds the recovery key (it imported the vault's sheet).
    Recovery,
    /// A watch-only wallet that imported the sheet: it follows the vault and builds unsigned
    /// spends for the owner's wallet to sign.
    Watch,
}

impl VaultRole {
    /// The name in the API.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Recovery => "recovery",
            Self::Watch => "watch",
        }
    }

    const fn byte(self) -> u8 {
        match self {
            Self::Owner => 0,
            Self::Recovery => 1,
            Self::Watch => 2,
        }
    }

    const fn from_byte(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Owner),
            1 => Some(Self::Recovery),
            2 => Some(Self::Watch),
            _ => None,
        }
    }
}

/// The [WAL-2] path elements of vault key `index` on `chain`.
pub fn key_elements(network: Network, chain: u32, index: u32) -> [u32; 5] {
    [PURPOSE, coin_type(network), VAULT_ACCOUNT, chain, index]
}

/// The path of vault key `index` on `chain`, written out.
pub fn key_path_string(network: Network, chain: u32, index: u32) -> String {
    format!(
        "m/{PURPOSE}'/{}'/{VAULT_ACCOUNT}'/{chain}'/{index}'",
        coin_type(network)
    )
}

/// The owner key of vault `index`.
pub fn owner_key(seed: &[u8; 64], network: Network, index: u32) -> SecretKey {
    SecretKey::from_seed(&derive_xi(seed, &key_elements(network, OWNER_CHAIN, index)))
}

/// Recovery key `index`, which this wallet hands to someone else's vault.
pub fn recovery_key(seed: &[u8; 64], network: Network, index: u32) -> SecretKey {
    SecretKey::from_seed(&derive_xi(
        seed,
        &key_elements(network, RECOVERY_CHAIN, index),
    ))
}

/// The memo key: it reads and checks the memos of this wallet's vaults.
pub fn memo_key(seed: &[u8; 64], network: Network) -> Zeroizing<[u8; 32]> {
    let xi = derive_xi(seed, &key_elements(network, MEMO_KEY_CHAIN, 0));
    let mut data = Zeroizing::new(Vec::with_capacity(16 + 32));
    data.extend_from_slice(b"LTR/vaultmemokey");
    data.extend_from_slice(xi.as_slice());
    Zeroizing::new(sha256(&data).to_bytes())
}

/// The owner's leaf of a vault of `kind` with `lock` (the height of a locked vault; a recovery
/// vault's owner leaf has no lock).
pub fn owner_leaf(kind: VaultKind, owner: PublicKey, lock: u32) -> Result<PolicyLeaf> {
    let absolute = match kind {
        VaultKind::Locked => u64::from(lock),
        VaultKind::Recovery => 0,
    };
    PolicyLeaf::new(1, vec![owner], 0, absolute, None)
        .map_err(|e| WalletError::Invalid(format!("vault leaf: {e}")))
}

/// The recovery key's leaf: `key` after `delay` blocks.
pub fn recovery_leaf(key: PublicKey, delay: u32) -> Result<PolicyLeaf> {
    PolicyLeaf::new(1, vec![key], delay, 0, None)
        .map_err(|e| WalletError::Invalid(format!("vault leaf: {e}")))
}

/// Check the terms: a locked vault's height, a recovery vault's delay.
pub fn check_terms(kind: VaultKind, lock: u32) -> Result<()> {
    match kind {
        VaultKind::Locked if lock == 0 || lock >= LOCKTIME_THRESHOLD => Err(WalletError::reasoned(
            "vault_height_out_of_range",
            format!("the unlock height must be 1 to {}", LOCKTIME_THRESHOLD - 1),
        )),
        VaultKind::Recovery if !(MIN_DELAY_BLOCKS..=MAX_DELAY_BLOCKS).contains(&lock) => {
            Err(WalletError::reasoned(
                "vault_delay_out_of_range",
                format!(
                    "the delay must be {MIN_DELAY_BLOCKS} to {MAX_DELAY_BLOCKS} blocks (a relative \
                     lock has 16 bits)"
                ),
            )
            .with_arg("max", u64::from(MAX_DELAY_BLOCKS)))
        }
        _ => Ok(()),
    }
}

/// The root of a vault: the owner leaf's hash alone, or with the recovery leaf's.
pub fn root_of(owner_leaf_hash: &Hash256, recovery_leaf_hash: Option<&Hash256>) -> Hash256 {
    recovery_leaf_hash.map_or(*owner_leaf_hash, |r| branch_hash(owner_leaf_hash, r))
}

/// The output lock of the vault with `root`.
pub fn lock_of(root: &Hash256) -> OutputLock {
    OutputLock::policy_tree(root)
}

/// The address of the vault with `root` (version 5, [ADDR-1]).
pub fn address_of(root: &Hash256, network: Network) -> Option<Address> {
    Address::from_lock_active(
        &lock_of(root),
        network,
        ActiveVersions::NONE.with_policy_tree(true),
    )
}

// -------------------------------------------------------------------------------------------------
// The memo
// -------------------------------------------------------------------------------------------------

/// What a vault's memo carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoFields {
    /// The vault's index (its owner key).
    pub index: u32,
    /// Its kind.
    pub kind: VaultKind,
    /// The unlock height (locked) or the delay in blocks (recovery).
    pub lock: u32,
    /// The recovery leaf's hash (zero for a locked vault).
    pub recovery_leaf_hash: [u8; 32],
}

fn keystream(key: &[u8; 32], nonce: [u8; 4]) -> [u8; BODY_LEN] {
    let mut out = [0u8; BODY_LEN];
    for (ctr, chunk) in out.chunks_mut(32).enumerate() {
        let mut data = Vec::with_capacity(13 + 32 + 4 + 1);
        data.extend_from_slice(b"LTR/vaultmemo");
        data.extend_from_slice(key);
        data.extend_from_slice(&nonce);
        data.push(u8::try_from(ctr).unwrap_or(u8::MAX));
        let block = sha256(&data);
        for (o, b) in chunk.iter_mut().zip(block.as_bytes()) {
            *o = *b;
        }
    }
    out
}

fn memo_mac(key: &[u8; 32], head: &[u8], root: &Hash256) -> [u8; MAC_LEN] {
    let mut data = Vec::with_capacity(12 + 32 + head.len() + 32);
    data.extend_from_slice(b"LTR/vaultmac");
    data.extend_from_slice(key);
    data.extend_from_slice(head);
    data.extend_from_slice(root.as_bytes());
    let h = sha256(&data);
    let mut mac = [0u8; MAC_LEN];
    for (m, b) in mac.iter_mut().zip(h.as_bytes()) {
        *m = *b;
    }
    mac
}

/// Encrypt `fields` for the vault with `root` under the memo key `key`.
pub fn seal_memo(
    key: &[u8; 32],
    nonce: [u8; 4],
    fields: &MemoFields,
    root: &Hash256,
) -> [u8; MEMO_LEN] {
    let mut body = Vec::with_capacity(BODY_LEN);
    body.extend_from_slice(&fields.index.to_le_bytes());
    body.push(fields.kind.byte());
    body.extend_from_slice(&fields.lock.to_le_bytes());
    body.extend_from_slice(&fields.recovery_leaf_hash);
    let ks = keystream(key, nonce);
    let mut memo = Vec::with_capacity(MEMO_LEN);
    memo.push(MEMO_VERSION);
    memo.extend_from_slice(&nonce);
    memo.extend(body.iter().zip(ks).map(|(b, k)| b ^ k));
    let mac = memo_mac(key, &memo, root);
    memo.extend_from_slice(&mac);
    let mut out = [0u8; MEMO_LEN];
    for (o, m) in out.iter_mut().zip(memo) {
        *o = m;
    }
    out
}

/// Whether `data` has a vault memo's shape (its length and version byte): the cheap test before
/// [`open_memo`].
pub fn looks_like_memo(data: &[u8]) -> bool {
    data.len() == MEMO_LEN && data.first() == Some(&MEMO_VERSION)
}

/// Decrypt and check a memo beside the output with `root`: `None` unless it is one of this
/// wallet's (its check holds under `key`) for exactly that root, with a valid kind and terms.
pub fn open_memo(key: &[u8; 32], memo: &[u8], root: &Hash256) -> Option<MemoFields> {
    if !looks_like_memo(memo) {
        return None;
    }
    let (head, mac) = memo.split_at_checked(MEMO_LEN - MAC_LEN)?;
    if memo_mac(key, head, root).as_slice() != mac {
        return None;
    }
    let nonce: [u8; 4] = head.get(1..5)?.try_into().ok()?;
    let ks = keystream(key, nonce);
    let body: Vec<u8> = head.get(5..)?.iter().zip(ks).map(|(c, k)| c ^ k).collect();
    let index = u32::from_le_bytes(body.get(0..4)?.try_into().ok()?);
    let kind = VaultKind::from_byte(*body.get(4)?)?;
    let lock = u32::from_le_bytes(body.get(5..9)?.try_into().ok()?);
    let recovery_leaf_hash: [u8; 32] = body.get(9..41)?.try_into().ok()?;
    check_terms(kind, lock).ok()?;
    Some(MemoFields {
        index,
        kind,
        lock,
        recovery_leaf_hash,
    })
}

/// Four random bytes from the operating system.
pub fn random_nonce() -> Result<[u8; 4]> {
    let mut n = [0u8; 4];
    getrandom::fill(&mut n).map_err(|e| WalletError::Invalid(format!("randomness: {e}")))?;
    Ok(n)
}

// -------------------------------------------------------------------------------------------------
// A recovery key's text form
// -------------------------------------------------------------------------------------------------

fn check_hex(text: &str) -> String {
    hex::encode(sha256(text.as_bytes()).as_bytes().get(..4).unwrap_or(&[]))
}

/// A recovery key as text: `ltrkey1.<network>.<index>.<base64url public key>.<check>`, the check
/// the first 4 bytes of SHA-256 of everything before it, in hex. The person who will hold the
/// recovery key copies it from their wallet and gives it to the vault's owner.
pub fn encode_recovery_key(network: Network, index: u32, key: &PublicKey) -> String {
    let body = format!(
        "{RECOVERY_KEY_PREFIX}.{}.{index}.{}",
        network.name(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.as_bytes())
    );
    let check = check_hex(&body);
    format!("{body}.{check}")
}

/// Read a recovery key's text form for `network`: its index in the giver's wallet and the key.
pub fn decode_recovery_key(text: &str, network: Network) -> Result<(u32, PublicKey)> {
    let bad = |why: &str| {
        WalletError::reasoned(
            "vault_recovery_key_invalid",
            format!("this is not a valid recovery key: {why}"),
        )
    };
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let (body, check) = text
        .rsplit_once('.')
        .ok_or_else(|| bad("it is cut short"))?;
    let parts: Vec<&str> = body.split('.').collect();
    let [prefix, net, index, key] = parts.as_slice() else {
        return Err(bad("it is cut short"));
    };
    if *prefix != RECOVERY_KEY_PREFIX {
        return Err(bad("it does not start with ltrkey1"));
    }
    if check_hex(body) != check.to_ascii_lowercase() {
        return Err(bad(
            "its check does not match (a character is wrong or missing)",
        ));
    }
    if *net != network.name() {
        return Err(WalletError::reasoned(
            "vault_recovery_key_network",
            format!(
                "this recovery key is for {}, not {}",
                net,
                network.user_name()
            ),
        ));
    }
    let index: u32 = index
        .parse()
        .map_err(|_| bad("its index is not a number"))?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(key)
        .map_err(|_| bad("its key is not base64url"))?;
    let key = PublicKey::from_slice(&bytes).map_err(|_| bad("its key is not an ML-DSA-65 key"))?;
    Ok((index, key))
}

/// The first 40 hex digits (160 bits) of SHA-256 of `data`, for people to compare: two keys, or two
/// sheets, with the same 40 digits are out of reach to make. Earlier versions showed the first 16
/// only.
fn compare_digits(data: &[u8]) -> String {
    let mut h = hex::encode(sha256(data).as_bytes());
    h.truncate(COMPARE_DIGITS);
    h
}

/// A fingerprint of a public key, for people to compare: the first 20 bytes of its SHA-256, in hex,
/// in ten groups of four.
pub fn fingerprint(key: &PublicKey) -> String {
    compare_digits(key.as_bytes())
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

// -------------------------------------------------------------------------------------------------
// The recovery sheet
// -------------------------------------------------------------------------------------------------

/// Everything needed to find and spend a vault, without either wallet's database: the network,
/// the kind and terms, both leaves, the height the vault was made at (where to start looking),
/// its address and a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultSheet {
    /// The network.
    pub network: Network,
    /// The kind.
    pub kind: VaultKind,
    /// The unlock height (locked) or the delay in blocks (recovery).
    pub lock: u32,
    /// The chain height when the vault was made: its coins are at or above it.
    pub created_height: u32,
    /// The owner's leaf.
    pub owner_leaf: PolicyLeaf,
    /// The recovery key's leaf (a recovery vault).
    pub recovery_leaf: Option<PolicyLeaf>,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl VaultSheet {
    /// The vault's root.
    pub fn root(&self) -> Hash256 {
        root_of(
            &self.owner_leaf.hash(),
            self.recovery_leaf.as_ref().map(PolicyLeaf::hash).as_ref(),
        )
    }

    /// The check: the first 20 bytes of SHA-256 over the sheet's fields, in hex.
    pub fn checksum(&self) -> String {
        let mut data = Vec::new();
        data.extend_from_slice(SHEET_FORMAT.as_bytes());
        data.push(0);
        data.extend_from_slice(&SHEET_VERSION.to_le_bytes());
        data.extend_from_slice(self.network.name().as_bytes());
        data.push(0);
        data.extend_from_slice(self.kind.name().as_bytes());
        data.push(0);
        data.extend_from_slice(&self.lock.to_le_bytes());
        data.extend_from_slice(&self.created_height.to_le_bytes());
        data.extend_from_slice(&self.owner_leaf.to_bytes());
        if let Some(r) = &self.recovery_leaf {
            data.extend_from_slice(&r.to_bytes());
        }
        compare_digits(&data)
    }

    /// Whether the sheet `v` has only the short check of an earlier version, the first
    /// [`SHORT_CHECK_DIGITS`] digits of [`Self::checksum`]. [`Self::from_json`] takes both.
    pub fn has_short_check(v: &Value) -> bool {
        v.get("checksum")
            .and_then(Value::as_str)
            .is_some_and(|c| c.len() == SHORT_CHECK_DIGITS)
    }

    /// The sheet as JSON (docs/WALLET.md, "Vaults").
    pub fn to_json(&self) -> Value {
        let root = self.root();
        let mut v = json!({
            "format": SHEET_FORMAT,
            "version": SHEET_VERSION,
            "network": self.network.name(),
            "kind": self.kind.name(),
            "address": address_of(&root, self.network).map(|a| a.to_string()),
            "root": hex::encode(root.as_bytes()),
            "created_height": self.created_height,
            "owner_leaf": b64(&self.owner_leaf.to_bytes()),
        });
        if let Some(o) = v.as_object_mut() {
            match self.kind {
                VaultKind::Locked => {
                    o.insert("unlock_height".into(), json!(self.lock));
                }
                VaultKind::Recovery => {
                    o.insert("delay_blocks".into(), json!(self.lock));
                }
            }
            if let Some(r) = &self.recovery_leaf {
                o.insert("recovery_leaf".into(), json!(b64(&r.to_bytes())));
            }
            o.insert("checksum".into(), json!(self.checksum()));
        }
        v
    }

    /// Read a sheet for `network`; every part must agree with the others (the leaves with the
    /// kind and terms, the root and address with the leaves, the check with all of it).
    pub fn from_json(v: &Value, network: Network) -> Result<Self> {
        let bad = |why: String| {
            WalletError::reasoned(
                "vault_sheet_invalid",
                format!("this is not a valid vault sheet: {why}"),
            )
        };
        let text = |k: &str| v.get(k).and_then(Value::as_str);
        let num = |k: &str| v.get(k).and_then(Value::as_u64);
        if text("format") != Some(SHEET_FORMAT) {
            return Err(bad("it is not a Lataris vault sheet".into()));
        }
        if num("version") != Some(SHEET_VERSION) {
            return Err(bad("it is of a version this wallet does not read".into()));
        }
        let net = text("network").unwrap_or_default();
        if net != network.name() {
            return Err(WalletError::reasoned(
                "vault_sheet_network",
                format!("this vault sheet is for {net}, not {}", network.user_name()),
            ));
        }
        let kind = text("kind")
            .and_then(VaultKind::from_name)
            .ok_or_else(|| bad("its kind is missing".into()))?;
        let lock_field = match kind {
            VaultKind::Locked => "unlock_height",
            VaultKind::Recovery => "delay_blocks",
        };
        let lock = num(lock_field)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| bad(format!("{lock_field} is missing")))?;
        check_terms(kind, lock)?;
        let created_height = num("created_height")
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| bad("created_height is missing".into()))?;
        let leaf = |k: &str| -> Result<Option<PolicyLeaf>> {
            let Some(s) = text(k) else {
                return Ok(None);
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(s.trim())
                .map_err(|_| bad(format!("{k} is not base64")))?;
            PolicyLeaf::from_bytes(&bytes)
                .map(Some)
                .map_err(|e| bad(format!("{k}: {e}")))
        };
        let owner_leaf = leaf("owner_leaf")?.ok_or_else(|| bad("owner_leaf is missing".into()))?;
        let recovery_leaf = leaf("recovery_leaf")?;
        let sheet = Self {
            network,
            kind,
            lock,
            created_height,
            owner_leaf,
            recovery_leaf,
        };
        sheet.check_shape().map_err(bad)?;
        let check = sheet.checksum();
        let given = text("checksum").map(str::to_ascii_lowercase);
        if given.as_deref() != Some(check.as_str())
            && given.as_deref() != check.get(..SHORT_CHECK_DIGITS)
        {
            return Err(bad(
                "its check does not match (it was changed or copied wrong)".into(),
            ));
        }
        let root = sheet.root();
        if text("root").map(str::to_ascii_lowercase) != Some(hex::encode(root.as_bytes())) {
            return Err(bad("its root does not match its leaves".into()));
        }
        if let Some(a) = text("address")
            && address_of(&root, network).map(|x| x.to_string()).as_deref() != Some(a)
        {
            return Err(bad("its address does not match its leaves".into()));
        }
        Ok(sheet)
    }

    /// The leaves are those of the kind and terms ([WAL-15]).
    fn check_shape(&self) -> std::result::Result<(), String> {
        let one_key =
            |l: &PolicyLeaf| l.threshold() == 1 && l.keys().len() == 1 && l.hash_lock().is_none();
        if !one_key(&self.owner_leaf) {
            return Err("the owner leaf is not one key".into());
        }
        match (self.kind, &self.recovery_leaf) {
            (VaultKind::Locked, None) => {
                if self.owner_leaf.relative() != 0
                    || self.owner_leaf.absolute() != u64::from(self.lock)
                {
                    return Err("the owner leaf does not lock until the unlock height".into());
                }
            }
            (VaultKind::Recovery, Some(r)) => {
                if self.owner_leaf.relative() != 0 || self.owner_leaf.absolute() != 0 {
                    return Err("the owner leaf of a recovery vault has a lock".into());
                }
                if !one_key(r) || r.relative() != self.lock || r.absolute() != 0 {
                    return Err("the recovery leaf does not wait the delay".into());
                }
            }
            (VaultKind::Locked, Some(_)) => {
                return Err("a locked vault has no recovery leaf".into());
            }
            (VaultKind::Recovery, None) => return Err("recovery_leaf is missing".into()),
        }
        Ok(())
    }

    /// The owner's public key.
    pub fn owner_key(&self) -> Option<&PublicKey> {
        self.owner_leaf.keys().first()
    }

    /// The recovery key's public key.
    pub fn recovery_key(&self) -> Option<&PublicKey> {
        self.recovery_leaf.as_ref().and_then(|l| l.keys().first())
    }
}

// -------------------------------------------------------------------------------------------------
// What the wallet keeps of a vault
// -------------------------------------------------------------------------------------------------

/// A vault as the wallet keeps it (meta record `treevault/<root hex>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultRecord {
    /// What this wallet is to it.
    pub role: VaultRole,
    /// Its kind.
    pub kind: VaultKind,
    /// The owner key's index (owner role) or the recovery key's (recovery role); 0 for a watch.
    pub index: u32,
    /// The unlock height (locked) or the delay in blocks (recovery).
    pub lock: u32,
    /// The chain height when it was made (or the sheet's).
    pub created_height: u32,
    /// Its root.
    pub root: Hash256,
    /// The owner leaf's hash: unknown for a recovery vault found from its memo while the wallet was
    /// locked, until an unlock derives the owner key again.
    pub owner_leaf_hash: Option<Hash256>,
    /// The recovery leaf's hash (a recovery vault).
    pub recovery_leaf_hash: Option<Hash256>,
    /// The owner's leaf, where known (the owner derives it again when unlocked).
    pub owner_leaf: Option<PolicyLeaf>,
    /// The recovery leaf, where known (not after the owner's restore from the words alone).
    pub recovery_leaf: Option<PolicyLeaf>,
    /// The user's name for it.
    pub label: String,
}

const RECORD_VERSION: u8 = 1;

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&u32::try_from(b.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(b);
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn hash(&mut self) -> Option<Hash256> {
        Hash256::from_slice(self.take(32)?)
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        self.take(n)
    }
}

impl VaultRecord {
    /// The record of the vault `sheet` describes, for `role` with key `index`.
    pub fn from_sheet(sheet: &VaultSheet, role: VaultRole, index: u32) -> Self {
        Self {
            role,
            kind: sheet.kind,
            index,
            lock: sheet.lock,
            created_height: sheet.created_height,
            root: sheet.root(),
            owner_leaf_hash: Some(sheet.owner_leaf.hash()),
            recovery_leaf_hash: sheet.recovery_leaf.as_ref().map(PolicyLeaf::hash),
            owner_leaf: Some(sheet.owner_leaf.clone()),
            recovery_leaf: sheet.recovery_leaf.clone(),
            label: String::new(),
        }
    }

    /// The sheet, when both leaves are known.
    pub fn sheet(&self, network: Network) -> Option<VaultSheet> {
        let owner_leaf = self.owner_leaf.clone()?;
        if self.kind == VaultKind::Recovery && self.recovery_leaf.is_none() {
            return None;
        }
        Some(VaultSheet {
            network,
            kind: self.kind,
            lock: self.lock,
            created_height: self.created_height,
            owner_leaf,
            recovery_leaf: self.recovery_leaf.clone(),
        })
    }

    /// The path from the owner leaf to the root.
    pub fn owner_path(&self) -> Vec<Hash256> {
        self.recovery_leaf_hash.into_iter().collect()
    }

    /// The path from the recovery leaf to the root, once the owner leaf's hash is known.
    pub fn recovery_path(&self) -> Option<Vec<Hash256>> {
        self.owner_leaf_hash.map(|h| vec![h])
    }

    /// Encode for the database.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![RECORD_VERSION, self.role.byte(), self.kind.byte()];
        out.extend_from_slice(&self.index.to_le_bytes());
        out.extend_from_slice(&self.lock.to_le_bytes());
        out.extend_from_slice(&self.created_height.to_le_bytes());
        out.extend_from_slice(self.root.as_bytes());
        for h in [&self.owner_leaf_hash, &self.recovery_leaf_hash] {
            match h {
                Some(h) => {
                    out.push(1);
                    out.extend_from_slice(h.as_bytes());
                }
                None => out.push(0),
            }
        }
        put_bytes(
            &mut out,
            &self
                .owner_leaf
                .as_ref()
                .map_or_else(Vec::new, PolicyLeaf::to_bytes),
        );
        put_bytes(
            &mut out,
            &self
                .recovery_leaf
                .as_ref()
                .map_or_else(Vec::new, PolicyLeaf::to_bytes),
        );
        put_bytes(&mut out, self.label.as_bytes());
        out
    }

    /// Decode a database record; the leaves, where present, must give the hashes and the root.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let bad = || WalletError::Db("bad vault record".into());
        let mut c = Cursor(bytes);
        if c.byte() != Some(RECORD_VERSION) {
            return Err(bad());
        }
        let role = c.byte().and_then(VaultRole::from_byte).ok_or_else(bad)?;
        let kind = c.byte().and_then(VaultKind::from_byte).ok_or_else(bad)?;
        let index = c.u32().ok_or_else(bad)?;
        let lock = c.u32().ok_or_else(bad)?;
        let created_height = c.u32().ok_or_else(bad)?;
        let root = c.hash().ok_or_else(bad)?;
        let mut hash = || match c.byte() {
            Some(0) => Ok(None),
            Some(1) => c.hash().map(Some).ok_or_else(bad),
            _ => Err(bad()),
        };
        let owner_leaf_hash = hash()?;
        let recovery_leaf_hash = hash()?;
        let leaf = |b: &[u8]| -> Result<Option<PolicyLeaf>> {
            if b.is_empty() {
                return Ok(None);
            }
            PolicyLeaf::from_bytes(b).map(Some).map_err(|_| bad())
        };
        let owner_leaf = leaf(c.bytes().ok_or_else(bad)?)?;
        let recovery_leaf = leaf(c.bytes().ok_or_else(bad)?)?;
        let label = String::from_utf8(c.bytes().ok_or_else(bad)?.to_vec()).map_err(|_| bad())?;
        let r = Self {
            role,
            kind,
            index,
            lock,
            created_height,
            root,
            owner_leaf_hash,
            recovery_leaf_hash,
            owner_leaf,
            recovery_leaf,
            label,
        };
        let fits = r
            .owner_leaf_hash
            .is_none_or(|o| root_of(&o, r.recovery_leaf_hash.as_ref()) == r.root)
            && (r.owner_leaf_hash.is_some() || kind == VaultKind::Recovery)
            && r.owner_leaf
                .as_ref()
                .is_none_or(|l| Some(l.hash()) == r.owner_leaf_hash)
            && r.recovery_leaf
                .as_ref()
                .is_none_or(|l| Some(l.hash()) == r.recovery_leaf_hash)
            && (kind == VaultKind::Recovery) == r.recovery_leaf_hash.is_some();
        if !fits {
            return Err(bad());
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use crate::mnemonic::Mnemonic;

    fn seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_entropy(&[7; 32]).to_seed("")
    }

    #[test]
    fn keys_are_hardened_paths_of_account_5() {
        // covers: [WAL-15]
        let s = seed();
        let n = Network::Regtest;
        assert_eq!(key_path_string(n, OWNER_CHAIN, 3), "m/204'/1'/5'/0'/3'");
        assert_eq!(
            owner_key(&s, n, 3).public_key(),
            SecretKey::from_seed(&derive_xi(&s, &[204, 1, 5, 0, 3])).public_key()
        );
        assert_ne!(
            owner_key(&s, n, 0).public_key(),
            owner_key(&s, n, 1).public_key()
        );
        assert_ne!(
            owner_key(&s, n, 0).public_key(),
            recovery_key(&s, n, 0).public_key()
        );
        // The same words give the same keys and memo key (a restore finds them).
        let again = Mnemonic::from_entropy(&[7; 32]).to_seed("");
        assert_eq!(*memo_key(&s, n), *memo_key(&again, n));
        assert_ne!(*memo_key(&s, n), *memo_key(&s, Network::Main));
        let other = Mnemonic::from_entropy(&[8; 32]).to_seed("");
        assert_ne!(*memo_key(&s, n), *memo_key(&other, n));
    }

    #[test]
    fn roots_follow_lip_2() {
        // covers: [WAL-15] [PT-TREE]
        let words = seed();
        let net = Network::Regtest;
        let owner = owner_key(&words, net, 0).public_key();
        let heir = recovery_key(&words, net, 0).public_key();
        let locked = owner_leaf(VaultKind::Locked, owner.clone(), 1_000).unwrap();
        assert_eq!((locked.relative(), locked.absolute()), (0, 1_000));
        assert_eq!(root_of(&locked.hash(), None), locked.hash());
        let own = owner_leaf(VaultKind::Recovery, owner, 1_000).unwrap();
        assert_eq!((own.relative(), own.absolute()), (0, 0));
        let rec = recovery_leaf(heir, 144).unwrap();
        assert_eq!((rec.relative(), rec.absolute()), (144, 0));
        let root = root_of(&own.hash(), Some(&rec.hash()));
        assert_eq!(root, branch_hash(&rec.hash(), &own.hash()));
        assert_eq!(
            ltr_primitives::ptree::fold_path(own.hash(), rec.hash().as_bytes()),
            Some(root)
        );
        let addr = address_of(&root, net).unwrap();
        assert_eq!(addr.lock(), lock_of(&root));
    }

    #[test]
    fn terms_are_checked() {
        // covers: [WAL-15]
        assert!(check_terms(VaultKind::Locked, 1).is_ok());
        assert!(check_terms(VaultKind::Locked, 0).is_err());
        assert!(check_terms(VaultKind::Locked, 500_000_000).is_err());
        assert!(check_terms(VaultKind::Recovery, 1).is_ok());
        assert!(check_terms(VaultKind::Recovery, 0xFFFF).is_ok());
        assert!(check_terms(VaultKind::Recovery, 0).is_err());
        assert!(check_terms(VaultKind::Recovery, 0x1_0000).is_err());
    }

    #[test]
    fn memo_round_trips_and_binds_its_root() {
        // covers: [WAL-15]
        let k = *memo_key(&seed(), Network::Regtest);
        let root = sha256(b"root");
        let f = MemoFields {
            index: 7,
            kind: VaultKind::Recovery,
            lock: 4_320,
            recovery_leaf_hash: [9; 32],
        };
        let memo = seal_memo(&k, [1, 2, 3, 4], &f, &root);
        assert_eq!(memo.len(), MEMO_LEN);
        assert_eq!(memo[0], MEMO_VERSION);
        assert!(looks_like_memo(&memo));
        assert_eq!(open_memo(&k, &memo, &root), Some(f));
        // Another root, another key, any changed byte: nothing.
        assert_eq!(open_memo(&k, &memo, &sha256(b"other")), None);
        let other = *memo_key(
            &Mnemonic::from_entropy(&[8; 32]).to_seed(""),
            Network::Regtest,
        );
        assert_eq!(open_memo(&other, &memo, &root), None);
        for i in 0..MEMO_LEN {
            let mut m = memo;
            m[i] ^= 1;
            assert_eq!(open_memo(&k, &m, &root), None, "byte {i}");
        }
        // The terms are not in the clear.
        assert!(!memo.windows(4).any(|w| w == 4_320u32.to_le_bytes()));
        // A swap memo is never taken for one.
        assert!(!looks_like_memo(&[0x01; 78]));
    }

    #[test]
    fn recovery_key_text_round_trips() {
        // covers: [WAL-15]
        let pk = recovery_key(&seed(), Network::Regtest, 2).public_key();
        let text = encode_recovery_key(Network::Regtest, 2, &pk);
        assert!(text.starts_with("ltrkey1.regtest.2."));
        assert_eq!(
            decode_recovery_key(&text, Network::Regtest).unwrap(),
            (2, pk.clone())
        );
        // Line breaks and spaces from a copy are ignored.
        let wrapped: String = text
            .as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join("\n ");
        assert_eq!(
            decode_recovery_key(&wrapped, Network::Regtest).unwrap().1,
            pk
        );
        // One character changed: refused by the check.
        let mut chars: Vec<char> = text.chars().collect();
        let i = text.len() / 2;
        chars[i] = if chars[i] == 'A' { 'B' } else { 'A' };
        let changed: String = chars.into_iter().collect();
        assert!(decode_recovery_key(&changed, Network::Regtest).is_err());
        // Another network's.
        let e = decode_recovery_key(&text, Network::Devnet).unwrap_err();
        assert!(e.to_string().contains("regtest"), "{e}");
        assert!(decode_recovery_key("lt1qxyz", Network::Regtest).is_err());
    }

    #[test]
    fn what_people_compare_has_forty_digits_and_begins_as_before() {
        // covers: [WAL-15]
        let digits = |s: &str| s.replace(' ', "");
        let key = recovery_key(&seed(), Network::Regtest, 7).public_key();
        let shown = fingerprint(&key);
        assert_eq!(digits(&shown).len(), COMPARE_DIGITS);
        assert!(shown.split(' ').all(|g| g.len() == 4), "{shown}");
        // The 16 digits an earlier version showed of this key and of these sheets.
        assert!(digits(&shown).starts_with("d77d2fb68b7472ef"), "{shown}");
        for (kind, before) in [
            (VaultKind::Locked, "b7f77f01efbcd359"),
            (VaultKind::Recovery, "a8eb9f05ff830a5d"),
        ] {
            let check = sheet(kind).checksum();
            assert_eq!(check.len(), COMPARE_DIGITS);
            assert!(check.starts_with(before), "{kind} {check}");
        }
        // Another key, or a sheet with anything changed, differs in the first 16 digits too.
        let other = recovery_key(&seed(), Network::Regtest, 8).public_key();
        assert_ne!(digits(&fingerprint(&other))[..16], digits(&shown)[..16]);
        let s = sheet(VaultKind::Recovery);
        let changed = [
            VaultSheet {
                created_height: s.created_height + 1,
                ..s.clone()
            },
            VaultSheet {
                recovery_leaf: Some(recovery_leaf(other, s.lock).unwrap()),
                ..s.clone()
            },
        ];
        for c in changed {
            assert_ne!(c.checksum()[..16], s.checksum()[..16]);
        }
    }

    #[test]
    fn a_sheet_of_an_earlier_version_opens_and_a_wrong_check_is_refused() {
        // covers: [WAL-15]
        for kind in [VaultKind::Locked, VaultKind::Recovery] {
            let s = sheet(kind);
            let v = s.to_json();
            let full = s.checksum();
            assert_eq!(v["checksum"], json!(full));
            assert!(!VaultSheet::has_short_check(&v));
            let with = |check: &str| {
                let mut w = v.clone();
                w["checksum"] = json!(check);
                w
            };
            // An earlier version wrote the first 16 digits only.
            let old = with(&full[..16]);
            assert!(VaultSheet::has_short_check(&old));
            let read = VaultSheet::from_json(&old, Network::Regtest).unwrap();
            assert_eq!(read, s);
            assert_eq!(read.to_json(), v, "written again with all 40");
            // Any other length, and one digit that is wrong, wherever it is.
            let wrong = |at: usize| {
                let mut c: Vec<char> = full.chars().collect();
                c[at] = if c[at] == '0' { '1' } else { '0' };
                c.into_iter().collect::<String>()
            };
            for check in [
                String::new(),
                full[..15].to_owned(),
                full[..17].to_owned(),
                full[..39].to_owned(),
                format!("{full}0"),
                wrong(0),
                wrong(16),
                wrong(39),
                wrong(15)[..16].to_owned(),
            ] {
                assert!(
                    VaultSheet::from_json(&with(&check), Network::Regtest).is_err(),
                    "{kind} {check}"
                );
            }
        }
    }

    fn sheet(kind: VaultKind) -> VaultSheet {
        let s = seed();
        let n = Network::Regtest;
        let owner = owner_key(&s, n, 0).public_key();
        let lock = if kind == VaultKind::Locked { 500 } else { 20 };
        VaultSheet {
            network: n,
            kind,
            lock,
            created_height: 110,
            owner_leaf: owner_leaf(kind, owner, lock).unwrap(),
            recovery_leaf: (kind == VaultKind::Recovery)
                .then(|| recovery_leaf(recovery_key(&s, n, 0).public_key(), lock).unwrap()),
        }
    }

    #[test]
    fn sheet_round_trips_and_refuses_changes() {
        // covers: [WAL-15]
        for kind in [VaultKind::Locked, VaultKind::Recovery] {
            let s = sheet(kind);
            let v = s.to_json();
            assert_eq!(VaultSheet::from_json(&v, Network::Regtest).unwrap(), s);
            // Through text, as a saved file.
            let text = serde_json::to_string_pretty(&v).unwrap();
            let back: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(VaultSheet::from_json(&back, Network::Regtest).unwrap(), s);
            // Another network.
            assert!(VaultSheet::from_json(&v, Network::Devnet).is_err());
            // Any field changed.
            let lock_field = if kind == VaultKind::Locked {
                "unlock_height"
            } else {
                "delay_blocks"
            };
            for (k, val) in [
                ("created_height", json!(111)),
                (lock_field, json!(21)),
                ("checksum", json!("0000000000000000")),
                ("root", json!(hex::encode([0u8; 32]))),
                (
                    "kind",
                    json!(if kind == VaultKind::Locked {
                        "recovery"
                    } else {
                        "locked"
                    }),
                ),
            ] {
                let mut w = v.clone();
                w[k] = val;
                assert!(
                    VaultSheet::from_json(&w, Network::Regtest).is_err(),
                    "{kind} {k}"
                );
            }
        }
        // A recovery sheet with the recovery leaf's delay changed is refused for its shape.
        let mut s = sheet(VaultKind::Recovery);
        s.recovery_leaf = Some(recovery_leaf(s.recovery_key().unwrap().clone(), 21).unwrap());
        let v = s.to_json();
        assert!(VaultSheet::from_json(&v, Network::Regtest).is_err());
    }

    #[test]
    fn record_round_trips() {
        // covers: [WAL-15]
        for kind in [VaultKind::Locked, VaultKind::Recovery] {
            let s = sheet(kind);
            let mut r = VaultRecord::from_sheet(&s, VaultRole::Owner, 0);
            r.label = "Savings for 2030".into();
            assert_eq!(VaultRecord::decode(&r.encode()).unwrap(), r);
            assert_eq!(r.sheet(Network::Regtest), Some(s.clone()));
            // Restored from words: no recovery leaf, so no sheet for a recovery vault.
            r.recovery_leaf = None;
            assert_eq!(VaultRecord::decode(&r.encode()).unwrap(), r);
            assert_eq!(
                r.sheet(Network::Regtest).is_some(),
                kind == VaultKind::Locked
            );
            let mut bad = r.encode();
            bad[20] ^= 1;
            assert!(VaultRecord::decode(&bad).is_err());
        }
    }

    #[test]
    fn main_is_refused_by_the_one_switch() {
        // covers: [WAL-15]
        assert!(available(Network::Regtest));
        assert!(available(Network::Devnet));
        assert_eq!(available(Network::Main), VAULTS_ON_MAIN);
        if !VAULTS_ON_MAIN {
            assert_eq!(
                check_network(Network::Main).unwrap_err().to_string(),
                MAIN_REFUSAL
            );
        }
    }

    #[test]
    fn a_tests_switch_stands_regtest_in_for_main_on_its_own_thread_only() {
        // covers: [WAL-15]
        test_switch::set(Some(false));
        assert!(behind_switch(Network::Regtest) && !available(Network::Regtest));
        assert!(!behind_switch(Network::Devnet) && available(Network::Devnet));
        assert!(!available(Network::Main));
        let other = std::thread::spawn(|| available(Network::Regtest))
            .join()
            .unwrap();
        assert!(other, "another thread keeps the committed switch");
        test_switch::set(Some(true));
        assert!(available(Network::Regtest) && available(Network::Main));
        test_switch::set(None);
        assert!(!behind_switch(Network::Regtest) && available(Network::Regtest));
        assert_eq!(main_switch(), VAULTS_ON_MAIN);
    }

    #[test]
    fn no_output_on_main_holds_value_below_the_vault_scan_floor() {
        // covers: [WAL-15]
        let p = ltr_consensus::params(Network::Main);
        assert_eq!(MAIN_VAULT_SCAN_FLOOR, p.launch_free_blocks + 1);
        for h in 1..MAIN_VAULT_SCAN_FLOOR {
            assert_eq!(p.subsidy(h), ltr_primitives::Amount::ZERO, "{h}");
        }
        assert!(p.subsidy(MAIN_VAULT_SCAN_FLOOR) > ltr_primitives::Amount::ZERO);
        assert!(
            p.genesis.txs[0]
                .outputs
                .iter()
                .all(|o| o.value == ltr_primitives::Amount::ZERO)
        );
    }
}
