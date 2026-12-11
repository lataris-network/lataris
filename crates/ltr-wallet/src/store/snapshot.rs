//! The browser vault's rows ([WAL-14], ADR 0021): the wallet database as sealed rows held in
//! memory, with every change queued for the host to write (in a browser, one `IndexedDB`
//! transaction).
//!
//! Every record is a [WAL-13] sealed row, block hashes included; only the four [`PLAIN_META`]
//! records are plaintext. The rows' key comes from the wallet file (`Secrets::db_key`), so one
//! Argon2id run per unlock opens both.
//!
//! **Epoch.** Each commit increments the vault's epoch. A row is stored as its write epoch
//! followed by the sealed bytes, and its associated data binds the vault id, the row id and that
//! epoch. A sealed epoch row holds the current epoch and `acc`, the sum modulo 2^256 of
//! SHA-256(row id ‖ write epoch) over every other row, kept up to date on each write and delete.
//! Opening recomputes `acc`: an older copy of a row, a deleted row, an injected row or another
//! epoch row makes it differ, and the vault is refused ([`WalletError::Inconsistent`]). A copy of
//! the whole vault taken at one moment stays consistent; that rollback is not detectable here
//! (docs/WALLET.md).

use std::collections::BTreeMap;

use ltr_crypto::sha256;
use ltr_primitives::BlockHash;

use super::{Batch, DBCRYPT_META, Loaded, PLAIN_META, corrupt};
use crate::dbseal::{Binding, ROW_ID_LEN, RowKind, Sealer};
use crate::error::{Result, WalletError};

/// Key prefix of the plaintext records among the host's rows; sealed rows are keyed by their
/// 32-byte id.
pub(crate) const PLAIN_PREFIX: &str = "plain/";
/// The plaintext key of the epoch row (sealed like any other, under its own id).
const EPOCH_KEY: &[u8] = b"epoch";

/// A row change: its id and its stored bytes, or `None` to delete it.
type RowChange = ([u8; ROW_ID_LEN], Option<Vec<u8>>);

/// A 256-bit sum, as four little-endian 64-bit limbs.
type Acc = [u64; 4];

fn limbs(h: &[u8; 32]) -> Acc {
    let (chunks, _) = h.as_chunks::<8>();
    let mut out = [0u64; 4];
    for (limb, chunk) in out.iter_mut().zip(chunks) {
        *limb = u64::from_le_bytes(*chunk);
    }
    out
}

fn acc_add(acc: &mut Acc, x: &Acc) {
    let mut carry = false;
    for (a, b) in acc.iter_mut().zip(x) {
        let (s1, c1) = a.overflowing_add(*b);
        let (s2, c2) = s1.overflowing_add(u64::from(carry));
        *a = s2;
        carry = c1 || c2;
    }
}

fn acc_sub(acc: &mut Acc, x: &Acc) {
    let mut borrow = false;
    for (a, b) in acc.iter_mut().zip(x) {
        let (d1, b1) = a.overflowing_sub(*b);
        let (d2, b2) = d1.overflowing_sub(u64::from(borrow));
        *a = d2;
        borrow = b1 || b2;
    }
}

/// A row's share of `acc`.
fn term(id: &[u8; ROW_ID_LEN], epoch: u64) -> Acc {
    limbs(sha256(&[id.as_slice(), &epoch.to_le_bytes()].concat()).as_bytes())
}

fn acc_bytes(acc: &Acc) -> [u8; 32] {
    let mut out = [0u8; 32];
    let (chunks, _) = out.as_chunks_mut::<8>();
    for (chunk, limb) in chunks.iter_mut().zip(acc) {
        *chunk = limb.to_le_bytes();
    }
    out
}

fn inconsistent() -> WalletError {
    WalletError::Inconsistent(
        "this browser's wallet data is inconsistent (a part of it is older, missing or not its \
         own): restore the wallet from its recovery words"
            .into(),
    )
}

/// A stored row's write epoch and sealed bytes.
fn split(stored: &[u8]) -> Result<(u64, &[u8])> {
    let (e, sealed) = stored
        .split_at_checked(8)
        .ok_or_else(|| corrupt("vault row", "too short"))?;
    let mut b = [0u8; 8];
    b.copy_from_slice(e);
    Ok((u64::from_le_bytes(b), sealed))
}

/// What only an unlocked vault has.
struct Open {
    sealer: Sealer,
    /// The last commit's epoch (0 before the first).
    epoch: u64,
    acc: Acc,
    /// Ids of the block-hash rows by height, to remove a reorganised range.
    blocks: BTreeMap<u32, [u8; ROW_ID_LEN]>,
}

/// The rows of a browser vault.
#[derive(Default)]
pub(crate) struct SnapshotStore {
    id: [u8; 16],
    plain: BTreeMap<String, Vec<u8>>,
    rows: BTreeMap<[u8; ROW_ID_LEN], Vec<u8>>,
    open: Option<Open>,
    /// Changes not yet taken by the host, by key: `None` deletes.
    outbox: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
}

impl SnapshotStore {
    /// A new, empty vault `id`, open under `sealer`: its key check is its first record.
    pub(crate) fn create(id: [u8; 16], sealer: Sealer) -> Result<Self> {
        let check = sealer.vault_check(&id)?;
        let mut s = Self {
            id,
            open: Some(Open {
                sealer,
                epoch: 0,
                acc: [0; 4],
                blocks: BTreeMap::new(),
            }),
            ..Self::default()
        };
        s.put_plain(DBCRYPT_META, check);
        Ok(s)
    }

    /// The vault `id` from the rows its host kept, sealed.
    pub(crate) fn from_rows(id: [u8; 16], rows: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Self> {
        let mut s = Self {
            id,
            ..Self::default()
        };
        for (k, v) in rows {
            if let Ok(rid) = <[u8; ROW_ID_LEN]>::try_from(k.as_slice()) {
                s.rows.insert(rid, v);
                continue;
            }
            let name = std::str::from_utf8(&k)
                .ok()
                .and_then(|k| k.strip_prefix(PLAIN_PREFIX))
                .filter(|n| PLAIN_META.contains(n))
                .ok_or_else(|| corrupt("vault row", "a key that is neither a row id nor plain"))?;
            s.plain.insert(name.to_owned(), v);
        }
        Ok(s)
    }

    /// The vault's id.
    pub(crate) const fn id(&self) -> [u8; 16] {
        self.id
    }

    /// A plaintext record.
    pub(crate) fn plain_meta(&self, key: &str) -> Option<Vec<u8>> {
        self.plain.get(key).cloned()
    }

    /// True while no key is in memory.
    pub(crate) const fn is_sealed(&self) -> bool {
        self.open.is_none()
    }

    /// The last commit's epoch, while unlocked.
    pub(crate) fn epoch(&self) -> Option<u64> {
        self.open.as_ref().map(|o| o.epoch)
    }

    /// Forget the key and everything derived from it; the sealed rows stay.
    pub(crate) fn forget_keys(&mut self) {
        self.open = None;
    }

    /// Open the vault with `sealer` (from the wallet file): [`WalletError::Tampered`] when its
    /// key check does not open (rows of another wallet file), [`WalletError::Inconsistent`] when
    /// the epoch does not account for exactly these rows. On failure it stays sealed.
    pub(crate) fn unseal(&mut self, sealer: Sealer) -> Result<Loaded> {
        let check = self
            .plain
            .get(DBCRYPT_META)
            .ok_or_else(|| corrupt("vault", "no key check"))?;
        if !sealer.vault_check_opens(&self.id, check) {
            return Err(WalletError::Tampered(
                "this browser's wallet data does not belong to its wallet file: restore the wallet \
                 from its recovery words"
                    .into(),
            ));
        }
        let epoch_id = sealer.row_id(RowKind::Epoch, EPOCH_KEY);
        let (loaded, open) = self.read_all(sealer, epoch_id)?;
        self.open = Some(open);
        Ok(loaded)
    }

    /// Everything in the rows, checked against the epoch row, for an unlocked vault.
    #[cfg(feature = "native")]
    pub(crate) fn load(&self) -> Result<Loaded> {
        let o = self.open.as_ref().ok_or(WalletError::DbLocked)?;
        let epoch_id = o.sealer.row_id(RowKind::Epoch, EPOCH_KEY);
        self.read_all(o.sealer.clone(), epoch_id).map(|(l, _)| l)
    }

    fn read_all(&self, sealer: Sealer, epoch_id: [u8; ROW_ID_LEN]) -> Result<(Loaded, Open)> {
        let mut out = Loaded::default();
        for (k, v) in &self.plain {
            out.meta.push((k.clone(), v.clone()));
        }
        let mut acc = [0u64; 4];
        let mut newest = 0u64;
        let mut stated: Option<(u64, Acc)> = None;
        let mut blocks = BTreeMap::new();
        for (id, stored) in &self.rows {
            let (epoch, sealed) = split(stored)?;
            let binding = Binding::Vault {
                id: &self.id,
                epoch,
            };
            // A row that does not open under its id, its vault and its epoch was changed, moved
            // or copied from elsewhere.
            let (kind, key, value) = sealer
                .open_row_bound(id, sealed, binding)
                .map_err(|_| inconsistent())?;
            if *id == epoch_id {
                let (e, a) = value
                    .split_at_checked(8)
                    .filter(|(_, a)| a.len() == 32)
                    .ok_or_else(inconsistent)?;
                let e = u64::from_le_bytes(e.try_into().map_err(|_| inconsistent())?);
                // Written by the commit it names.
                if e != epoch {
                    return Err(inconsistent());
                }
                stated = Some((e, limbs(a.try_into().map_err(|_| inconsistent())?)));
                continue;
            }
            newest = newest.max(epoch);
            acc_add(&mut acc, &term(id, epoch));
            if kind == RowKind::Block {
                let height = u32::from_le_bytes(
                    key.as_slice()
                        .try_into()
                        .map_err(|e| corrupt("block height", e))?,
                );
                let hash: [u8; 32] = value
                    .as_slice()
                    .try_into()
                    .map_err(|e| corrupt("block hash", e))?;
                blocks.insert(height, *id);
                out.blocks
                    .push((height, BlockHash(ltr_crypto::Hash256::from_bytes(hash))));
            } else {
                out.push_row(kind, key, &value)?;
            }
        }
        let (epoch, stated_acc) = match stated {
            Some(s) => s,
            // Only a vault never committed has no epoch row, and then no rows at all.
            None if self.rows.is_empty() => (0, [0; 4]),
            None => return Err(inconsistent()),
        };
        if stated_acc != acc || newest > epoch {
            return Err(inconsistent());
        }
        Ok((
            out,
            Open {
                sealer,
                epoch,
                acc,
                blocks,
            },
        ))
    }

    fn put_plain(&mut self, key: &str, value: Vec<u8>) {
        self.outbox.insert(
            format!("{PLAIN_PREFIX}{key}").into_bytes(),
            Some(value.clone()),
        );
        self.plain.insert(key.to_owned(), value);
    }

    fn remove_plain(&mut self, key: &str) {
        if self.plain.remove(key).is_some() {
            self.outbox
                .insert(format!("{PLAIN_PREFIX}{key}").into_bytes(), None);
        }
    }

    /// Apply `b` as one new epoch: every record sealed, the epoch row rewritten, and the changes
    /// queued for the host. Nothing changes if sealing fails.
    pub(crate) fn commit(&mut self, b: &Batch) -> Result<()> {
        use ltr_primitives::encode::Encode;
        let o = self.open.as_ref().ok_or(WalletError::DbLocked)?;
        let epoch = o
            .epoch
            .checked_add(1)
            .ok_or_else(|| corrupt("vault epoch", "exhausted"))?;
        let binding = Binding::Vault {
            id: &self.id,
            epoch,
        };
        let seal = |kind: RowKind, key: &[u8], value: &[u8]| -> Result<RowChange> {
            let (id, sealed) = o.sealer.seal_row_bound(kind, key, value, binding)?;
            let mut stored = Vec::with_capacity(8 + sealed.len());
            stored.extend_from_slice(&epoch.to_le_bytes());
            stored.extend_from_slice(&sealed);
            Ok((id, Some(stored)))
        };
        // Every change in redb's order, sealed before anything is applied: a reorganised range
        // of block hashes out, the new ones in, the records, the labels in the batch's order (the
        // last change to an address wins), removed meta records last.
        let mut ordered: Vec<RowChange> = Vec::new();
        let mut plain: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        let mut blocks = o.blocks.clone();
        if let Some(from) = b.blocks_from {
            ordered.extend(blocks.split_off(&from).into_values().map(|id| (id, None)));
        }
        for h in &b.blocks_remove {
            if let Some(id) = blocks.remove(h) {
                ordered.push((id, None));
            }
        }
        for (h, hash) in &b.blocks {
            let change = seal(RowKind::Block, &h.to_le_bytes(), hash.as_bytes())?;
            blocks.insert(*h, change.0);
            ordered.push(change);
        }
        for (k, v) in &b.meta {
            if PLAIN_META.contains(&k.as_str()) {
                plain.push((k.clone(), Some(v.clone())));
            } else {
                ordered.push(seal(RowKind::Meta, k.as_bytes(), v)?);
            }
        }
        for (program, entry) in &b.keys {
            ordered.push(seal(RowKind::Key, program, &entry.encode())?);
        }
        for rec in &b.txs {
            ordered.push(seal(RowKind::Tx, rec.tx.txid().as_bytes(), &rec.encode())?);
        }
        for (program, key) in &b.savings {
            ordered.push(seal(RowKind::Savings, program, &key.encode())?);
        }
        if !b.swaps.is_empty() {
            return Err(WalletError::Invalid(
                "swaps run in the Lataris desktop and Android apps, not in a browser vault".into(),
            ));
        }
        for (k, v) in &b.labels {
            ordered.push(match v {
                Some(v) => seal(RowKind::Label, k.as_bytes(), v.as_bytes())?,
                None => (o.sealer.row_id(RowKind::Label, k.as_bytes()), None),
            });
        }
        for k in &b.meta_remove {
            if PLAIN_META.contains(&k.as_str()) {
                plain.push((k.clone(), None));
            } else {
                ordered.push((o.sealer.row_id(RowKind::Meta, k.as_bytes()), None));
            }
        }
        let (acc, mut after) = self.sums_after(o.acc, epoch, ordered)?;
        let mut value = epoch.to_le_bytes().to_vec();
        value.extend_from_slice(&acc_bytes(&acc));
        let (epoch_id, row) = seal(RowKind::Epoch, EPOCH_KEY, &value)?;
        after.insert(epoch_id, row);
        // Everything is sealed: apply.
        for (id, row) in after {
            match row {
                Some(r) => {
                    self.outbox.insert(id.to_vec(), Some(r.clone()));
                    self.rows.insert(id, r);
                }
                None => {
                    if self.rows.remove(&id).is_some() {
                        self.outbox.insert(id.to_vec(), None);
                    }
                }
            }
        }
        for (k, v) in plain {
            match v {
                Some(v) => self.put_plain(&k, v),
                None => self.remove_plain(&k),
            }
        }
        if let Some(o) = &mut self.open {
            o.epoch = epoch;
            o.acc = acc;
            o.blocks = blocks;
        }
        Ok(())
    }

    /// The sum after `ordered` is applied at `epoch` (each row counted at its write epoch), and
    /// the last change to each row.
    #[allow(clippy::type_complexity)] // a map of row changes, as everywhere in this module
    fn sums_after(
        &self,
        mut acc: Acc,
        epoch: u64,
        ordered: Vec<RowChange>,
    ) -> Result<(Acc, BTreeMap<[u8; ROW_ID_LEN], Option<Vec<u8>>>)> {
        let mut after: BTreeMap<[u8; ROW_ID_LEN], Option<Vec<u8>>> = BTreeMap::new();
        for (id, row) in ordered {
            let before = match after.get(&id) {
                Some(Some(r)) => Some(split(r)?.0),
                Some(None) => None,
                None => self
                    .rows
                    .get(&id)
                    .map(|r| split(r).map(|(e, _)| e))
                    .transpose()?,
            };
            if let Some(e) = before {
                acc_sub(&mut acc, &term(&id, e));
            }
            if row.is_some() {
                acc_add(&mut acc, &term(&id, epoch));
            }
            after.insert(id, row);
        }
        Ok((acc, after))
    }

    /// The changes since the last call, for one host transaction: (key, new value or `None` to
    /// delete), in key order.
    pub(crate) fn take_changes(&mut self) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
        std::mem::take(&mut self.outbox).into_iter().collect()
    }
}
