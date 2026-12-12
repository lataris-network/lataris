//! Optional encryption of `wallet.redb` (docs/WALLET.md, "Encrypted wallet database"; [WAL-13]).
//!
//! The key is derived from the wallet password with the same Argon2id as `wallet.ltw` ([WAL-3]),
//! under a salt of its own. The database keeps only that salt, the cost parameters and a check
//! value (a fixed string sealed under the key), never the key. From the 32-byte Argon2id output
//! two keys are made with HMAC-SHA256: one seals rows with XChaCha20-Poly1305, the other names
//! them (a row's id is a keyed hash of its kind and its plaintext key, so an update replaces the
//! row without the plaintext key being stored). Each row's plaintext (kind, key, value) is padded
//! with zeros to a multiple of [`PAD`] bytes, and its id is the associated data.
//!
//! A browser vault ([WAL-14], [`crate::store::snapshot`]) seals its rows the same way, under a
//! key kept in the wallet file instead of one derived from the password, and its associated data
//! also binds the vault's id and the row's write epoch ([`Binding::Vault`]).

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{Result, WalletError};
use crate::file;
#[cfg(feature = "native")]
use crate::file::KdfParams;

#[cfg(feature = "native")]
const HEADER_VERSION: u8 = 1;
#[cfg(feature = "native")]
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// What the check value seals.
const CHECK: &[u8; 32] = b"lataris wallet.redb key check v1";
/// Header bytes before the nonce: version, the three cost parameters, salt.
#[cfg(feature = "native")]
const PREFIX_LEN: usize = 1 + 12 + SALT_LEN;
/// The encoded header's length.
#[cfg(feature = "native")]
pub(crate) const HEADER_LEN: usize = PREFIX_LEN + NONCE_LEN + CHECK.len() + TAG_LEN;
/// Row plaintexts are padded to a multiple of this many bytes, so a row's size tells only
/// roughly how large the record is.
pub const PAD: usize = 256;
/// Associated data of every row, before its id.
#[cfg(feature = "native")]
const ROW_AAD: &[u8] = b"lataris wallet.redb row v1";
/// Associated data of a browser vault's rows, before the vault id, the row id and the epoch.
const VAULT_ROW_AAD: &[u8] = b"lataris vault row v1";
/// Associated data of a browser vault's key check, before the vault id.
const VAULT_CHECK_AAD: &[u8] = b"lataris vault key check v1";
/// Length of a row id.
pub(crate) const ROW_ID_LEN: usize = 32;
/// Largest row plaintext accepted (a wallet transaction is at most a block, 4 MB).
const MAX_ROW: usize = 8 << 20;

/// Which table a sealed row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowKind {
    /// A meta record (cursors, labels of transactions and outputs, invoices, events, ...).
    Meta = 1,
    /// A key-pool entry, by program.
    Key = 2,
    /// A wallet transaction, by txid.
    Tx = 3,
    /// An address label, by address.
    Label = 4,
    /// A savings key, by program.
    Savings = 5,
    /// A synced block hash, by height (a browser vault; `wallet.redb` keeps them in plaintext).
    Block = 6,
    /// A browser vault's epoch and row sum ([`crate::store::snapshot`]).
    Epoch = 7,
    /// A swap's record (by its 16-byte id) or the swap counter (key `counter`), docs/SWAPS.md.
    /// Native wallets only: a browser vault runs no swaps.
    Swap = 8,
}

impl RowKind {
    const fn from_u8(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Meta),
            2 => Some(Self::Key),
            3 => Some(Self::Tx),
            4 => Some(Self::Label),
            5 => Some(Self::Savings),
            6 => Some(Self::Block),
            7 => Some(Self::Epoch),
            8 => Some(Self::Swap),
            _ => None,
        }
    }
}

/// What a row's associated data binds besides its id.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Binding<'a> {
    /// Nothing more: a row of `wallet.redb`.
    #[cfg(feature = "native")]
    Db,
    /// A browser vault's row: the vault and the commit that wrote it.
    Vault {
        /// The vault's id.
        id: &'a [u8; 16],
        /// The commit that wrote the row.
        epoch: u64,
    },
}

impl Binding<'_> {
    fn aad(self, row_id: &[u8]) -> Vec<u8> {
        match self {
            #[cfg(feature = "native")]
            Self::Db => [ROW_AAD, row_id].concat(),
            Self::Vault { id, epoch } => [VAULT_ROW_AAD, id, row_id, &epoch.to_le_bytes()].concat(),
        }
    }
}

/// What an encrypted database keeps in plaintext about its key.
#[cfg(feature = "native")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DbHeader {
    /// Argon2id cost.
    pub(crate) params: KdfParams,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
    /// [`CHECK`] sealed under the row key.
    check: Vec<u8>,
}

fn bad(what: &str) -> WalletError {
    WalletError::Db(format!("encrypted wallet database: {what}"))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .and_then(|s| <[u8; 4]>::try_from(s).ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| bad("truncated header"))
}

#[cfg(feature = "native")]
impl DbHeader {
    fn prefix(params: KdfParams, salt: &[u8; SALT_LEN]) -> Vec<u8> {
        let mut out = Vec::with_capacity(PREFIX_LEN);
        out.push(HEADER_VERSION);
        out.extend_from_slice(&params.m_kib.to_le_bytes());
        out.extend_from_slice(&params.t.to_le_bytes());
        out.extend_from_slice(&params.p.to_le_bytes());
        out.extend_from_slice(salt);
        out
    }

    /// The bytes stored under the plaintext meta key `dbcrypt`.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Self::prefix(self.params, &self.salt);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.check);
        out
    }

    /// Parse a header, refusing excessive cost parameters before any work.
    pub(crate) fn decode(b: &[u8]) -> Result<Self> {
        if b.len() != HEADER_LEN || b.first() != Some(&HEADER_VERSION) {
            return Err(bad("unsupported key header"));
        }
        let params = KdfParams {
            m_kib: u32_at(b, 1)?,
            t: u32_at(b, 5)?,
            p: u32_at(b, 9)?,
        };
        if params.m_kib > KdfParams::MAX_M_KIB
            || params.t > KdfParams::MAX_T_P
            || params.p > KdfParams::MAX_T_P
        {
            return Err(bad(&format!(
                "refusing excessive Argon2 parameters {params:?}"
            )));
        }
        let salt = b
            .get(13..PREFIX_LEN)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| bad("truncated header"))?;
        let nonce = b
            .get(PREFIX_LEN..PREFIX_LEN + NONCE_LEN)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| bad("truncated header"))?;
        let check = b
            .get(PREFIX_LEN + NONCE_LEN..)
            .ok_or_else(|| bad("truncated header"))?
            .to_vec();
        Ok(Self {
            params,
            salt,
            nonce,
            check,
        })
    }
}

/// The keys of an unlocked encrypted database. Zeroed when dropped: the row cipher, made once
/// here and used for every row, wipes its copy of the sealing key itself (the `zeroize` feature
/// of `chacha20poly1305`), so sealing or opening a row leaves no copy of the key behind.
#[derive(Clone)]
pub(crate) struct Sealer {
    aead: XChaCha20Poly1305,
    id: Zeroizing<[u8; 32]>,
}

// Both fields wipe themselves when dropped.
impl zeroize::ZeroizeOnDrop for Sealer {}

pub(crate) fn hmac(key: &[u8], label: &[u8], parts: &[&[u8]]) -> Zeroizing<[u8; 32]> {
    // HMAC accepts keys of any length, so this cannot fail.
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    mac.update(label);
    for p in parts {
        mac.update(p);
    }
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

fn cipher(key: &[u8; 32]) -> Result<XChaCha20Poly1305> {
    XChaCha20Poly1305::new_from_slice(key).map_err(|_| bad("key length"))
}

impl Sealer {
    #[cfg(feature = "native")]
    fn from_master(master: &[u8; 32]) -> Result<Self> {
        let enc = hmac(master, b"lataris wallet.redb seal v1", &[]);
        Ok(Self {
            aead: cipher(&enc)?,
            id: hmac(master, b"lataris wallet.redb row id v1", &[]),
        })
    }

    /// The keys of a browser vault, from the key in its wallet file ([WAL-14]).
    pub(crate) fn from_vault_key(key: &[u8; 32]) -> Result<Self> {
        let enc = hmac(key, b"lataris vault seal v1", &[]);
        Ok(Self {
            aead: cipher(&enc)?,
            id: hmac(key, b"lataris vault row id v1", &[]),
        })
    }

    /// A browser vault's key check: [`CHECK`] sealed under this key for vault `id` (nonce, then
    /// ciphertext).
    pub(crate) fn vault_check(&self, id: &[u8; 16]) -> Result<Vec<u8>> {
        let nonce: [u8; NONCE_LEN] = file::random()?;
        let ct = self
            .aead
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: CHECK,
                    aad: &[VAULT_CHECK_AAD, id].concat(),
                },
            )
            .map_err(|_| bad("encryption failed"))?;
        Ok([nonce.as_slice(), &ct].concat())
    }

    /// True when `check` is this key's check for vault `id`.
    pub(crate) fn vault_check_opens(&self, id: &[u8; 16], check: &[u8]) -> bool {
        let Some((nonce, ct)) = check.split_at_checked(NONCE_LEN) else {
            return false;
        };
        let Ok(nonce) = <[u8; NONCE_LEN]>::try_from(nonce) else {
            return false;
        };
        self.aead
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: ct,
                    aad: &[VAULT_CHECK_AAD, id].concat(),
                },
            )
            .is_ok_and(|p| p.as_slice() == CHECK)
    }

    /// A new key for `password`: the header to store and the keys to use.
    #[cfg(feature = "native")]
    pub(crate) fn create(password: &str, params: KdfParams) -> Result<(DbHeader, Self)> {
        let salt: [u8; SALT_LEN] = file::random()?;
        let nonce: [u8; NONCE_LEN] = file::random()?;
        let master = file::derive_key(password.as_bytes(), &salt, params)?;
        let sealer = Self::from_master(&master)?;
        let prefix = DbHeader::prefix(params, &salt);
        let check = sealer
            .aead
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: CHECK,
                    aad: &prefix,
                },
            )
            .map_err(|_| bad("encryption failed"))?;
        Ok((
            DbHeader {
                params,
                salt,
                nonce,
                check,
            },
            sealer,
        ))
    }

    /// The keys `password` gives for `header`: [`WalletError::Decrypt`] when the check value
    /// does not open (wrong password, or a changed header).
    #[cfg(feature = "native")]
    pub(crate) fn unlock(header: &DbHeader, password: &str) -> Result<Self> {
        let master = file::derive_key(password.as_bytes(), &header.salt, header.params)?;
        let sealer = Self::from_master(&master)?;
        let prefix = DbHeader::prefix(header.params, &header.salt);
        let opened = Zeroizing::new(
            sealer
                .aead
                .decrypt(
                    &XNonce::from(header.nonce),
                    Payload {
                        msg: &header.check,
                        aad: &prefix,
                    },
                )
                .map_err(|_| WalletError::Decrypt)?,
        );
        if opened.as_slice() != CHECK {
            return Err(WalletError::Decrypt);
        }
        Ok(sealer)
    }

    /// The id of the row holding `key` of `kind`.
    pub(crate) fn row_id(&self, kind: RowKind, key: &[u8]) -> [u8; ROW_ID_LEN] {
        *hmac(self.id.as_slice(), &[kind as u8], &[key])
    }

    /// Seal a row of `wallet.redb`: its id and the stored bytes (nonce, then ciphertext).
    #[cfg(feature = "native")]
    pub(crate) fn seal_row(
        &self,
        kind: RowKind,
        key: &[u8],
        value: &[u8],
    ) -> Result<([u8; ROW_ID_LEN], Vec<u8>)> {
        self.seal_row_bound(kind, key, value, Binding::Db)
    }

    /// Seal a row bound to `binding`: its id and the sealed bytes (nonce, then ciphertext).
    pub(crate) fn seal_row_bound(
        &self,
        kind: RowKind,
        key: &[u8],
        value: &[u8],
        binding: Binding<'_>,
    ) -> Result<([u8; ROW_ID_LEN], Vec<u8>)> {
        let id = self.row_id(kind, key);
        let len = 1 + 4 + key.len() + 4 + value.len();
        let padded = len.div_ceil(PAD).max(1) * PAD;
        let mut plain = Zeroizing::new(Vec::with_capacity(padded));
        plain.push(kind as u8);
        plain.extend_from_slice(
            &u32::try_from(key.len())
                .map_err(|_| bad("key too long"))?
                .to_le_bytes(),
        );
        plain.extend_from_slice(key);
        plain.extend_from_slice(
            &u32::try_from(value.len())
                .map_err(|_| bad("value too long"))?
                .to_le_bytes(),
        );
        plain.extend_from_slice(value);
        plain.resize(padded, 0);
        let nonce: [u8; NONCE_LEN] = file::random()?;
        let aad = binding.aad(&id);
        let ct = self
            .aead
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &plain,
                    aad: &aad,
                },
            )
            .map_err(|_| bad("encryption failed"))?;
        let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok((id, out))
    }

    /// Open the `wallet.redb` row stored under `id`: its kind, key and value. A row moved to
    /// another id, or changed in any byte, is refused.
    #[cfg(feature = "native")]
    pub(crate) fn open_row(&self, id: &[u8], stored: &[u8]) -> Result<(RowKind, Vec<u8>, Vec<u8>)> {
        self.open_row_bound(id, stored, Binding::Db)
    }

    /// Open a row bound to `binding` stored under `id`. A row moved to another id or binding,
    /// or changed in any byte, is refused.
    pub(crate) fn open_row_bound(
        &self,
        id: &[u8],
        stored: &[u8],
        binding: Binding<'_>,
    ) -> Result<(RowKind, Vec<u8>, Vec<u8>)> {
        if stored.len() < NONCE_LEN + TAG_LEN + PAD || stored.len() > NONCE_LEN + TAG_LEN + MAX_ROW
        {
            return Err(bad("row of a wrong size"));
        }
        let (nonce, ct) = stored.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| bad("row nonce"))?;
        let aad = binding.aad(id);
        let plain = Zeroizing::new(
            self.aead
                .decrypt(&XNonce::from(nonce), Payload { msg: ct, aad: &aad })
                .map_err(|_| bad("a row does not open under this key (damaged or moved)"))?,
        );
        let kind = plain
            .first()
            .copied()
            .and_then(RowKind::from_u8)
            .ok_or_else(|| bad("row kind"))?;
        let field = |at: usize| -> Result<(&[u8], usize)> {
            let len = u32_at(&plain, at)? as usize;
            let body = plain
                .get(at + 4..at + 4 + len)
                .ok_or_else(|| bad("truncated row"))?;
            Ok((body, at + 4 + len))
        };
        let (key, next) = field(1)?;
        let (value, end) = field(next)?;
        if plain
            .get(end..)
            .is_none_or(|pad| pad.iter().any(|b| *b != 0))
        {
            return Err(bad("row padding"));
        }
        if self.row_id(kind, key).as_slice() != id {
            return Err(bad("a row is stored under another row's id"));
        }
        Ok((kind, key.to_vec(), value.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;

    /// Compiles only while the cipher wipes its copy of the key when dropped: without the
    /// `zeroize` feature of `chacha20poly1305`, the sealing key (and wallet.ltw's file key, same
    /// cipher) would stay in freed memory after a lock.
    #[test]
    fn the_ciphers_wipe_their_keys_when_dropped() {
        // covers: [WAL-13]
        fn wipes_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        wipes_on_drop::<XChaCha20Poly1305>();
        wipes_on_drop::<Sealer>();
    }

    #[test]
    fn rows_round_trip_and_are_bound_to_their_id() {
        // covers: [WAL-13]
        let (header, s) = Sealer::create("pw", KdfParams::INSECURE_TEST).unwrap();
        let back = DbHeader::decode(&header.encode()).unwrap();
        assert_eq!(back, header);
        assert!(Sealer::unlock(&back, "pw").is_ok());
        assert!(matches!(
            Sealer::unlock(&back, "not pw"),
            Err(WalletError::Decrypt)
        ));
        let (id, row) = s.seal_row(RowKind::Label, b"addr", b"Landlord").unwrap();
        assert_eq!(row.len(), NONCE_LEN + PAD + TAG_LEN);
        assert_eq!(
            s.open_row(&id, &row).unwrap(),
            (RowKind::Label, b"addr".to_vec(), b"Landlord".to_vec())
        );
        // Same key, same id; fresh nonce each time.
        let (id2, row2) = s.seal_row(RowKind::Label, b"addr", b"Landlord").unwrap();
        assert_eq!(id, id2);
        assert_ne!(row, row2);
        // Another kind is another id.
        assert_ne!(s.row_id(RowKind::Meta, b"addr"), id);
        // Moved to another id, or one flipped byte: refused.
        let (other, _) = s.seal_row(RowKind::Label, b"other", b"x").unwrap();
        assert!(s.open_row(&other, &row).is_err());
        for i in [0, NONCE_LEN, row.len() - 1] {
            let mut bad = row.clone();
            bad[i] ^= 1;
            assert!(s.open_row(&id, &bad).is_err(), "byte {i}");
        }
        // A changed cost parameter in the header makes the check fail.
        let mut enc = header.encode();
        enc[5] ^= 1;
        assert!(Sealer::unlock(&DbHeader::decode(&enc).unwrap(), "pw").is_err());
        // Excessive parameters are refused before any work.
        enc[1..5].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(DbHeader::decode(&enc).is_err());
    }
}
