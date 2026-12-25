//! A device's own cosigner keys before its shared wallet exists ([WAL-7]).
//!
//! A shared (multisig) wallet needs every cosigner's key bundle, and a device that is one of the
//! cosigners has to hand its own bundle out before it has the others'. Its recovery words are made
//! first and kept in [`COSIGNER_KEYS_FILE`] in the wallet directory, sealed under the password
//! exactly as a wallet file is ([WAL-3]: the same format, `kind` `multisig-keys`), so the device
//! can export its bundle again, and make its shared wallet once the other bundles are in, after a
//! restart. The file holds no wallet: it is not `wallet.ltw`, and a directory with only this file
//! has no wallet loaded. Making the shared wallet from it leaves it to the caller to remove; no
//! other wallet is made in the directory while it waits.
//!
//! Beside it, [`COSIGNER_STATE_FILE`] says without the password how many keys the device's bundle
//! has and whether a person has yet shown that they hold the words ([`CosignerKeysState`]). It goes
//! with the key file when that is set aside, under the same name.

use std::path::{Path, PathBuf};

use ltr_primitives::Network;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::{Result, WalletError};
use crate::file::{self, KdfParams, Secrets};
use crate::mnemonic::Mnemonic;
pub use crate::multisig::multisig_keys;
use crate::wallet::{DEFAULT_WATCH_EXPORT, Wallet, check_new_password};

/// The file of a device's own cosigner keys, in the wallet directory.
pub const COSIGNER_KEYS_FILE: &str = "multisig-keys.ltw";
/// What is known of them without their password, in the wallet directory (JSON; nothing secret).
pub const COSIGNER_STATE_FILE: &str = "multisig-keys.json";
/// The `kind` its sealed secrets carry.
const KIND: &str = "multisig-keys";

/// A device's waiting cosigner keys, as far as they are known without their password.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CosignerKeysState {
    /// Keys per chain of the bundle made with them: the bundle given again has as many.
    pub count: u32,
    /// The words were shown when they were made, and nobody has shown since that they hold them.
    pub unchecked: bool,
}

/// The state of `dir`'s cosigner keys, if any wait there. Without a readable
/// [`COSIGNER_STATE_FILE`] (the key file alone was put back, or copied from elsewhere) nothing says
/// that anyone holds the words: they are unchecked, and the count is the default.
pub fn cosigner_keys_state(dir: &Path) -> Option<CosignerKeysState> {
    if !cosigner_keys_exist(dir) {
        return None;
    }
    let read = std::fs::read(dir.join(COSIGNER_STATE_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<CosignerKeysState>(&b).ok())
        .filter(|s| s.count > 0);
    Some(read.unwrap_or(CosignerKeysState {
        count: DEFAULT_WATCH_EXPORT,
        unchecked: true,
    }))
}

/// Whether `dir` holds cosigner keys not yet made into a shared wallet.
pub fn cosigner_keys_exist(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(COSIGNER_KEYS_FILE)).is_ok_and(|m| m.is_file())
}

/// Seal `mnemonic` (and `passphrase`) under `password` in `dir`'s [`COSIGNER_KEYS_FILE`]; their
/// bundle has `count` keys per chain, and their words are not yet checked.
/// Refused: a password below the floor, a wallet already in `dir`, or keys already there (their
/// bundle may be with the other cosigners already; they are never replaced).
pub fn create_cosigner_keys(
    dir: &Path,
    network: Network,
    password: &str,
    mnemonic: &Mnemonic,
    passphrase: &str,
    count: u32,
    kdf: KdfParams,
) -> Result<()> {
    check_new_password(password)?;
    if crate::perms::create_private_dir(dir)? {
        tracing::warn!(dir = %dir.display(), "the wallet directory was readable by other users: made it private (0700)");
    }
    let _creating = crate::wallet::home::lock_creation(dir)?;
    if Wallet::exists(dir) {
        return Err(WalletError::AlreadyExists(dir.display().to_string()));
    }
    if dir.join(crate::wallet::home::SECRETS_FILE).exists() {
        return Err(crate::wallet::making::unfinished(dir));
    }
    let path = dir.join(COSIGNER_KEYS_FILE);
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(WalletError::AlreadyExists(path.display().to_string()));
    }
    let sealed = seal_keys(network, (mnemonic, passphrase), password, kdf)?;
    put_keys(
        dir,
        &sealed,
        CosignerKeysState {
            count,
            unchecked: true,
        },
    )
}

/// The contents of a [`COSIGNER_KEYS_FILE`]: the words (and passphrase) sealed under `password`.
pub(crate) fn seal_keys(
    network: Network,
    (mnemonic, passphrase): (&Mnemonic, &str),
    password: &str,
    kdf: KdfParams,
) -> Result<Vec<u8>> {
    let mut secrets = Secrets::new(network, mnemonic, passphrase, crate::wallet::now());
    secrets.kind = Some(KIND.into());
    file::seal(&secrets, password, kdf)
}

/// Put `sealed` keys ([`seal_keys`]) in `dir`, which has none and whose creation lock is held, with
/// what is known of them. The state first: keys that wait always have theirs.
pub(crate) fn put_keys(dir: &Path, sealed: &[u8], state: CosignerKeysState) -> Result<()> {
    write_state(dir, state)?;
    crate::wallet::home::create_private(&dir.join(COSIGNER_KEYS_FILE), sealed)
}

/// Write `dir`'s [`COSIGNER_STATE_FILE`] in place of what is there.
fn write_state(dir: &Path, state: CosignerKeysState) -> Result<()> {
    let path = dir.join(COSIGNER_STATE_FILE);
    remove_if_there(&path)?;
    let json = serde_json::to_vec(&state).map_err(|e| WalletError::File(e.to_string()))?;
    crate::wallet::home::create_private(&path, &json)
}

fn remove_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Record that a person showed they hold the words of `dir`'s cosigner keys.
pub fn record_cosigner_words_checked(dir: &Path) -> Result<()> {
    let Some(state) = cosigner_keys_state(dir) else {
        return Ok(());
    };
    write_state(
        dir,
        CosignerKeysState {
            unchecked: false,
            ..state
        },
    )
}

/// Set `dir`'s cosigner keys aside, so that the directory can hold another wallet or new keys:
/// their file, still sealed under its password, gets a name of its own, which is returned, and their
/// state file the same name ending in `.json`. `None` when no keys wait. Both renamed back to
/// [`COSIGNER_KEYS_FILE`] and [`COSIGNER_STATE_FILE`], they wait again as they did.
pub fn set_cosigner_keys_aside(dir: &Path) -> Result<Option<PathBuf>> {
    let _creating = crate::wallet::home::lock_creation(dir)?;
    if !cosigner_keys_exist(dir) {
        return Ok(None);
    }
    let now = crate::wallet::now();
    let free = |p: &Path| std::fs::symlink_metadata(p).is_err();
    let aside = (0..1_000_u32)
        .map(|n| match n {
            0 => dir.join(format!("multisig-keys-{now}.ltw")),
            n => dir.join(format!("multisig-keys-{now}-{n}.ltw")),
        })
        .find(|p| free(p) && free(&p.with_extension("json")))
        .ok_or_else(|| WalletError::File("no free name".into()))?;
    std::fs::rename(dir.join(COSIGNER_KEYS_FILE), &aside)?;
    match std::fs::rename(dir.join(COSIGNER_STATE_FILE), aside.with_extension("json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    crate::wallet::home::sync_dir(dir)?;
    Ok(Some(aside))
}

/// The id of `dir`'s waiting key file (the hash of the sealed file, which nothing else has), if one
/// is there: which one a shared wallet is made from ([`crate::wallet::MultisigWords::Own`]).
pub fn keys_file_id(dir: &Path) -> Result<Option<[u8; 32]>> {
    if !cosigner_keys_exist(dir) {
        return Ok(None);
    }
    Ok(Some(sealed_id(&std::fs::read(
        dir.join(COSIGNER_KEYS_FILE),
    )?)))
}

/// The id of a key file with these contents.
pub(crate) fn sealed_id(sealed: &[u8]) -> [u8; 32] {
    *ltr_crypto::hash::sha256(sealed).as_bytes()
}

/// Remove `dir`'s waiting key file, and its state file, if it is the one with this `id`. Whether it
/// was.
pub(crate) fn remove_keys_file(dir: &Path, id: [u8; 32]) -> Result<bool> {
    let same = keys_file_id(dir)? == Some(id);
    if same {
        remove_cosigner_keys(dir)?;
    }
    Ok(same)
}

/// The words (and passphrase) of `dir`'s cosigner keys, with `password`. Refused below the
/// [`KdfParams::FLOOR`] on every network but regtest, as a wallet file is.
pub fn open_cosigner_keys(
    dir: &Path,
    network: Network,
    password: &str,
) -> Result<(Mnemonic, Zeroizing<String>)> {
    open_keys_file(dir, network, password).map(|(words, _)| words)
}

/// [`open_cosigner_keys`], with the id ([`keys_file_id`]) of the file they were read from.
#[allow(clippy::type_complexity)]
pub fn open_keys_file(
    dir: &Path,
    network: Network,
    password: &str,
) -> Result<((Mnemonic, Zeroizing<String>), [u8; 32])> {
    let path = dir.join(COSIGNER_KEYS_FILE);
    if !cosigner_keys_exist(dir) {
        return Err(WalletError::Invalid(
            "no cosigner keys here: make them first (createmultisigkeys)".into(),
        ));
    }
    let bytes = Zeroizing::new(std::fs::read(&path)?);
    let secrets = file::open_checked(&bytes, password, network != Network::Regtest)?;
    if secrets.kind.as_deref() != Some(KIND) {
        return Err(WalletError::File(format!(
            "{} does not hold cosigner keys",
            path.display()
        )));
    }
    if secrets.network != network.name() {
        return Err(WalletError::WrongNetwork {
            wallet: secrets.network.clone(),
            expected: network.name().into(),
        });
    }
    let words = (
        secrets.mnemonic()?,
        Zeroizing::new(secrets.passphrase.clone()),
    );
    Ok((words, sealed_id(&bytes)))
}

/// Remove `dir`'s cosigner keys (once its shared wallet holds them).
pub fn remove_cosigner_keys(dir: &Path) -> Result<()> {
    remove_if_there(&dir.join(COSIGNER_KEYS_FILE))?;
    remove_if_there(&dir.join(COSIGNER_STATE_FILE))?;
    crate::wallet::home::sync_dir(dir)
}
