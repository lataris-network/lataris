//! The encrypted secrets file ([WAL-3]): Argon2id key derivation, XChaCha20-Poly1305 with the
//! header as associated data.

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use ltr_primitives::Network;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::{Result, WalletError};
use crate::mnemonic::Mnemonic;

const MAGIC: &[u8; 8] = b"LTWALLET";
const VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
/// Bytes before the ciphertext.
pub const HEADER_LEN: usize = 8 + 1 + 1 + 4 + 4 + 4 + SALT_LEN + NONCE_LEN;

/// Argon2id cost parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_kib: u32,
    /// Passes.
    pub t: u32,
    /// Lanes.
    pub p: u32,
}

impl KdfParams {
    /// The minimum writers use: 64 MiB, 3 passes, 1 lane.
    pub const DEFAULT: Self = Self {
        m_kib: 65_536,
        t: 3,
        p: 1,
    };
    /// Cheap parameters, only for tests.
    pub const INSECURE_TEST: Self = Self {
        m_kib: 64,
        t: 1,
        p: 1,
    };
    /// The least a reader accepts on the main network ([WAL-3]): 19 MiB and 2 passes (the
    /// OWASP minimum for Argon2id), 1 lane. Below it a stolen file is cheap to brute-force, so a
    /// wallet refuses to open it unless told to (`--allow-weak-kdf`) on main and on the public
    /// test network (devnet); regtest wallets, which tests make by the thousand, are not checked.
    pub const FLOOR: Self = Self {
        m_kib: 19_456,
        t: 2,
        p: 1,
    };
    /// Largest accepted memory cost (4 GiB).
    pub const MAX_M_KIB: u32 = 4 * 1024 * 1024;

    /// True when these parameters cost at least [`Self::FLOOR`] in memory and passes.
    pub const fn meets_floor(&self) -> bool {
        self.m_kib >= Self::FLOOR.m_kib && self.t >= Self::FLOOR.t && self.p >= Self::FLOOR.p
    }
    /// Largest accepted pass and lane counts.
    pub const MAX_T_P: u32 = 64;
}

/// What the file protects.
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Secrets {
    /// Format version (1).
    pub version: u32,
    /// Network name.
    pub network: String,
    /// The 24 words.
    pub mnemonic: String,
    /// The BIP39 passphrase (often empty).
    pub passphrase: String,
    /// Creation time (Unix seconds).
    pub created: u64,
    /// Whether `wallet.redb` was encrypted ([WAL-13]) when the password last saved this file:
    /// authenticated with everything else here, so a plaintext database put in place of an
    /// encrypted one is refused at unlock (review finding M5). Absent in files written before it
    /// was kept (readers then skip the check); the next save with the password writes it. Older
    /// releases ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_encrypted: Option<bool>,
    /// The kind of wallet these secrets belong to (`hd` or `multisig`), authenticated like the
    /// rest (review round 2, M5): a `wallet.redb` that names another kind is refused at unlock.
    /// Absent in older files, and written at the next save with the password, like
    /// `db_encrypted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// A browser vault's row key ([WAL-14]), 64 hex digits: kept here so that one Argon2id run
    /// per unlock opens both this file and the vault's rows. Absent from every native wallet
    /// file, and ignored by releases before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_key: Option<String>,
}

impl Secrets {
    /// Secrets for `mnemonic` on `network`.
    pub fn new(network: Network, mnemonic: &Mnemonic, passphrase: &str, created: u64) -> Self {
        Self {
            version: 1,
            network: network.name().to_owned(),
            mnemonic: mnemonic.phrase().to_owned(),
            passphrase: passphrase.to_owned(),
            created,
            db_encrypted: None,
            kind: None,
            db_key: None,
        }
    }

    /// Keep `key` as the vault's row key.
    pub fn set_db_key(&mut self, key: &[u8; 32]) {
        self.db_key = Some(hex::encode(key));
    }

    /// The vault's row key, if this file has one.
    pub fn db_key(&self) -> Result<Option<Zeroizing<[u8; 32]>>> {
        let Some(h) = &self.db_key else {
            return Ok(None);
        };
        let mut key = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(h, key.as_mut())
            .map_err(|_| WalletError::File("a malformed vault key".into()))?;
        Ok(Some(key))
    }

    /// The validated mnemonic.
    pub fn mnemonic(&self) -> Result<Mnemonic> {
        Mnemonic::parse(&self.mnemonic)
    }
}

pub(crate) fn derive_key(
    password: &[u8],
    salt: &[u8],
    params: KdfParams,
) -> Result<Zeroizing<[u8; 32]>> {
    let mut memory = argon2_memory(params)?;
    derive_key_in(password, salt, params, &mut memory)
}

/// The working memory Argon2id with `params` fills, wiped when dropped (review finding L5): the
/// crate's own allocation is freed without wiping, and its blocks are derived from the password.
fn argon2_memory(params: KdfParams) -> Result<Zeroizing<Vec<Block>>> {
    let p = Params::new(params.m_kib, params.t, params.p, Some(32))
        .map_err(|e| WalletError::File(format!("Argon2 parameters: {e}")))?;
    let mut memory = Vec::new();
    memory
        .try_reserve_exact(p.block_count())
        .map_err(|_| WalletError::File("not enough memory for Argon2".into()))?;
    memory.resize(p.block_count(), Block::new());
    Ok(Zeroizing::new(memory))
}

/// [`derive_key`] in `memory` (from [`argon2_memory`]), which the caller wipes.
fn derive_key_in(
    password: &[u8],
    salt: &[u8],
    params: KdfParams,
    memory: &mut [Block],
) -> Result<Zeroizing<[u8; 32]>> {
    let p = Params::new(params.m_kib, params.t, params.p, Some(32))
        .map_err(|e| WalletError::File(format!("Argon2 parameters: {e}")))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, p)
        .hash_password_into_with_memory(password, salt, key.as_mut(), memory)
        .map_err(|e| WalletError::File(format!("Argon2: {e}")))?;
    Ok(key)
}

fn cipher(key: &[u8; 32]) -> Result<XChaCha20Poly1305> {
    XChaCha20Poly1305::new_from_slice(key).map_err(|_| WalletError::File("key length".into()))
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|_| WalletError::File("no randomness available".into()))?;
    Ok(b)
}

/// The JSON of `secrets`, in one buffer that is wiped when dropped. It is sized up front for the
/// longest the JSON can be (every character escaped as `\uXXXX`), so it never grows: a growing
/// buffer moves, and leaves copies of the words behind in memory nobody wipes (review finding
/// L6).
fn secrets_json(secrets: &Secrets) -> Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::with_capacity(json_capacity(secrets)));
    serde_json::to_writer(&mut *out, secrets).map_err(|e| WalletError::File(e.to_string()))?;
    Ok(out)
}

/// The most bytes the JSON of `secrets` can take: each character of its strings escaped as
/// `\uXXXX` (6 bytes, at least as long as any other encoding of it), and room for the rest.
fn json_capacity(secrets: &Secrets) -> usize {
    secrets
        .network
        .len()
        .saturating_add(secrets.mnemonic.len())
        .saturating_add(secrets.passphrase.len())
        .saturating_add(secrets.db_key.as_ref().map_or(0, String::len))
        .saturating_mul(6)
        .saturating_add(256)
}

/// Encrypt `secrets` under `password`.
pub fn seal(secrets: &Secrets, password: &str, params: KdfParams) -> Result<Vec<u8>> {
    let plaintext = secrets_json(secrets)?;
    let salt: [u8; SALT_LEN] = random()?;
    let nonce: [u8; NONCE_LEN] = random()?;
    let mut out = Vec::with_capacity(HEADER_LEN + plaintext.len() + 16);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(KDF_ARGON2ID);
    out.extend_from_slice(&params.m_kib.to_le_bytes());
    out.extend_from_slice(&params.t.to_le_bytes());
    out.extend_from_slice(&params.p.to_le_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    let key = derive_key(password.as_bytes(), &salt, params)?;
    let ct = cipher(&key)?
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &plaintext,
                aad: &out,
            },
        )
        .map_err(|_| WalletError::File("encryption failed".into()))?;
    out.extend_from_slice(&ct);
    Ok(out)
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .and_then(|s| <[u8; 4]>::try_from(s).ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| WalletError::File("truncated header".into()))
}

/// The KDF parameters in a file's header (no password needed).
pub fn read_params(bytes: &[u8]) -> Result<KdfParams> {
    if bytes.len() < HEADER_LEN + 16 || bytes.get(..8) != Some(MAGIC.as_slice()) {
        return Err(WalletError::File("not a Lataris wallet file".into()));
    }
    if bytes.get(8) != Some(&VERSION) || bytes.get(9) != Some(&KDF_ARGON2ID) {
        return Err(WalletError::File(
            "unsupported wallet file version or KDF".into(),
        ));
    }
    let params = KdfParams {
        m_kib: u32_at(bytes, 10)?,
        t: u32_at(bytes, 14)?,
        p: u32_at(bytes, 18)?,
    };
    if params.m_kib > KdfParams::MAX_M_KIB
        || params.t > KdfParams::MAX_T_P
        || params.p > KdfParams::MAX_T_P
    {
        return Err(WalletError::File(format!(
            "refusing excessive Argon2 parameters {params:?}"
        )));
    }
    Ok(params)
}

/// Refuse `params` below [`KdfParams::FLOOR`], before any key derivation.
pub fn check_floor(params: KdfParams) -> Result<()> {
    if params.meets_floor() {
        return Ok(());
    }
    let f = KdfParams::FLOOR;
    Err(WalletError::WeakKdf(format!(
        "the wallet file's Argon2id parameters (m = {} KiB, t = {}, p = {}) are below the minimum \
         this wallet opens on main and testnet (m >= {} KiB, t >= {}, p >= {}): a stolen copy would be cheap to \
         guess the password of, and someone may have replaced the file. If you made it yourself, open \
         it once with --allow-weak-kdf and change the password, which re-encrypts it with the \
         defaults (64 MiB, t = 3)",
        params.m_kib, params.t, params.p, f.m_kib, f.t, f.p
    )))
}

/// Decrypt a wallet file, refusing parameters below [`KdfParams::FLOOR`] when `enforce_floor`
/// (every network but regtest, without `--allow-weak-kdf`).
pub fn open_checked(bytes: &[u8], password: &str, enforce_floor: bool) -> Result<Secrets> {
    if enforce_floor {
        check_floor(read_params(bytes)?)?;
    }
    open(bytes, password)
}

/// Decrypt a wallet file (no floor: see [`open_checked`]).
pub fn open(bytes: &[u8], password: &str) -> Result<Secrets> {
    let params = read_params(bytes)?;
    let (header, ct) = bytes.split_at(HEADER_LEN);
    let salt = header
        .get(22..22 + SALT_LEN)
        .ok_or_else(|| WalletError::File("truncated header".into()))?;
    let nonce: [u8; NONCE_LEN] = header
        .get(22 + SALT_LEN..)
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| WalletError::File("truncated header".into()))?;
    let key = derive_key(password.as_bytes(), salt, params)?;
    let plaintext = Zeroizing::new(
        cipher(&key)?
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: ct,
                    aad: header,
                },
            )
            .map_err(|_| WalletError::Decrypt)?,
    );
    let secrets: Secrets = serde_json::from_slice(&plaintext)
        .map_err(|e| WalletError::File(format!("contents: {e}")))?;
    if secrets.version != 1 {
        return Err(WalletError::File(format!(
            "unsupported secrets version {}",
            secrets.version
        )));
    }
    Ok(secrets)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;

    fn secrets() -> Secrets {
        Secrets::new(
            Network::Regtest,
            &Mnemonic::from_entropy(&[3; 32]),
            "extra words",
            1_800_000_000,
        )
    }

    #[test]
    fn round_trip_wrong_password_and_tampering() {
        // covers: [WAL-3]
        let sealed = seal(&secrets(), "correct horse", KdfParams::INSECURE_TEST).unwrap();
        let opened = open(&sealed, "correct horse").unwrap();
        assert_eq!(opened.mnemonic, secrets().mnemonic);
        assert_eq!(opened.passphrase, "extra words");
        assert_eq!(opened.network, "regtest");
        assert!(matches!(
            open(&sealed, "wrong horse"),
            Err(WalletError::Decrypt)
        ));
        // Every byte is authenticated: header (parameters, salt, nonce) and ciphertext.
        for i in [9usize, 10, 14, 25, 40, HEADER_LEN, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert!(open(&bad, "correct horse").is_err(), "byte {i}");
        }
        // Fresh salt and nonce every time.
        let again = seal(&secrets(), "correct horse", KdfParams::INSECURE_TEST).unwrap();
        assert_ne!(sealed[22..HEADER_LEN], again[22..HEADER_LEN]);
        assert_eq!(read_params(&sealed).unwrap(), KdfParams::INSECURE_TEST);
    }

    #[test]
    fn the_secrets_json_never_moves_while_it_is_written() {
        // Review finding L6: the buffer holding the words is sized once and never reallocated.
        for passphrase in ["", "extra words", &"\u{1}\"é".repeat(500)] {
            let s = Secrets::new(
                Network::Regtest,
                &Mnemonic::from_entropy(&[3; 32]),
                passphrase,
                1_800_000_000,
            );
            let json = secrets_json(&s).unwrap();
            // A buffer that grew would have a capacity other than the one it was made with.
            assert_eq!(json.capacity(), json_capacity(&s), "reallocated");
            let again: Secrets = serde_json::from_slice(&json).unwrap();
            assert_eq!(again.passphrase, passphrase);
            assert_eq!(*json, serde_json::to_vec(&s).unwrap());
        }
    }

    #[test]
    fn a_vault_key_round_trips_and_native_files_have_none() {
        // covers: [WAL-14]
        let mut s = secrets();
        assert!(s.db_key().unwrap().is_none());
        assert!(!String::from_utf8_lossy(&serde_json::to_vec(&s).unwrap()).contains("db_key"));
        s.set_db_key(&[0xab; 32]);
        let json = secrets_json(&s).unwrap();
        assert_eq!(json.capacity(), json_capacity(&s), "reallocated");
        let sealed = seal(&s, "pw", KdfParams::INSECURE_TEST).unwrap();
        assert_eq!(
            *open(&sealed, "pw").unwrap().db_key().unwrap().unwrap(),
            [0xab; 32]
        );
        s.db_key = Some("not hex".into());
        assert!(s.db_key().is_err());
    }

    #[test]
    fn the_database_flag_round_trips_and_old_files_have_none() {
        // Review finding M5: kept in the authenticated contents; absent in older files.
        let mut s = secrets();
        assert_eq!(s.db_encrypted, None);
        let old = seal(&s, "pw", KdfParams::INSECURE_TEST).unwrap();
        assert_eq!(open(&old, "pw").unwrap().db_encrypted, None);
        assert!(
            !String::from_utf8_lossy(&serde_json::to_vec(&s).unwrap()).contains("db_encrypted")
        );
        s.db_encrypted = Some(true);
        let new = seal(&s, "pw", KdfParams::INSECURE_TEST).unwrap();
        assert_eq!(open(&new, "pw").unwrap().db_encrypted, Some(true));
    }

    #[test]
    fn argon2_runs_in_memory_this_crate_wipes() {
        // Review finding L5 (round 2): the blocks Argon2id fills are ours, and wiped on drop.
        let params = KdfParams::INSECURE_TEST;
        let mut memory = argon2_memory(params).unwrap();
        let key = derive_key_in(b"pw", &[7; 16], params, &mut memory).unwrap();
        assert_eq!(
            *key,
            *derive_key(b"pw", &[7; 16], params).unwrap(),
            "the same key"
        );
        let used = |m: &[Block]| {
            m.iter()
                .any(|b| AsRef::<[u64]>::as_ref(b).iter().any(|x| *x != 0))
        };
        assert!(used(&memory), "the blocks hold the password's work");
        // What dropping the `Zeroizing` does to every block.
        for b in memory.iter_mut() {
            Zeroize::zeroize(b);
        }
        assert!(!used(&memory));
    }

    #[test]
    fn argon2_wipes_its_working_memory() {
        // Review finding L5: the `zeroize` feature of argon2 is on.
        let manifest = include_str!("../Cargo.toml");
        let line = manifest
            .lines()
            .find(|l| l.starts_with("argon2 "))
            .expect("argon2 dependency");
        assert!(line.contains("\"zeroize\""), "{line}");
    }

    #[test]
    fn hostile_headers_are_refused_before_any_work() {
        // covers: [WAL-3]
        let mut sealed = seal(&secrets(), "pw", KdfParams::INSECURE_TEST).unwrap();
        sealed[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(read_params(&sealed), Err(WalletError::File(_))));
        assert!(open(b"LTWALLET", "pw").is_err());
        assert!(
            open(
                b"not a wallet at all, definitely not one, no no no no no no no no no",
                "pw"
            )
            .is_err()
        );
    }

    #[test]
    fn weak_parameters_are_refused_where_the_floor_applies() {
        // covers: [WAL-3]
        let weak = seal(&secrets(), "pw", KdfParams::INSECURE_TEST).unwrap();
        assert!(matches!(
            open_checked(&weak, "pw", true),
            Err(WalletError::WeakKdf(_))
        ));
        // Refused before the password is even tried: a wrong one gives the same answer.
        assert!(matches!(
            open_checked(&weak, "wrong", true),
            Err(WalletError::WeakKdf(_))
        ));
        assert_eq!(
            open_checked(&weak, "pw", false).unwrap().mnemonic,
            secrets().mnemonic
        );
        // Exactly at the floor opens; one KiB or one pass less does not.
        assert!(check_floor(KdfParams::FLOOR).is_ok());
        assert!(check_floor(KdfParams::DEFAULT).is_ok());
        for below in [
            KdfParams {
                m_kib: 19_455,
                ..KdfParams::FLOOR
            },
            KdfParams {
                t: 1,
                ..KdfParams::FLOOR
            },
            KdfParams {
                p: 0,
                ..KdfParams::FLOOR
            },
        ] {
            assert!(check_floor(below).is_err(), "{below:?}");
        }
        const { assert!(KdfParams::DEFAULT.meets_floor()) };
    }

    #[test]
    fn default_parameters_are_the_specified_minimum() {
        // covers: [WAL-3]
        assert_eq!(
            KdfParams::DEFAULT,
            KdfParams {
                m_kib: 65_536,
                t: 3,
                p: 1
            }
        );
    }
}
