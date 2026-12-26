//! Durable records of Ethereum-pair swaps: [`EvmFileStore`] keeps one JSON file per swap in
//! `<dir>/evm-swaps/`, each replaced atomically and fsynced before `put` returns (the same
//! discipline as [`crate::store::FileStore`], beside whose `swaps/` it lives). The swap-index
//! counter is the Bitcoin pairs' store's: one `n` for every chain (design §4.1).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ltr_wallet::{Wallet, WalletError};

use crate::error::{Result, SwapError};
use crate::eth::record::EvmSwapRecord;
use crate::store::{Unread, json_files, sorted_out, write_atomic};

/// The first byte of an Ethereum-pair record in the wallet's swap rows ([WAL-13] kind 8, shared
/// with the Bitcoin pairs, whose rows are JSON objects starting with `{`).
pub const EVM_ROW_TAG: u8 = b'E';

/// The JSON of an Ethereum-pair row, or `None` for another row (a Bitcoin pair's).
pub fn evm_row(row: &[u8]) -> Option<&[u8]> {
    row.split_first()
        .and_then(|(tag, json)| (*tag == EVM_ROW_TAG).then_some(json))
}

/// Where Ethereum-pair records live.
pub trait EvmSwapStore: Send + Sync {
    /// Store `record`, durably, before returning: only when no record of its id is stored or
    /// the stored one has a lower [`EvmSwapRecord::version`] (compare and swap), else
    /// [`SwapError::Stale`] and nothing is written. A new record has version 0; each update
    /// raises it by one.
    fn put(&self, record: &EvmSwapRecord) -> Result<()>;
    /// The record of swap `id`.
    fn get(&self, id: &[u8; 16]) -> Result<Option<EvmSwapRecord>>;
    /// Every record that this program can read.
    fn list(&self) -> Result<Vec<EvmSwapRecord>>;
    /// What is stored of the swaps that it cannot read (a newer version wrote them, or a file is damaged): the swap,
    /// as far as that is known, and why. They stay as they are, and hold up none of the others.
    fn unread(&self) -> Result<Vec<Unread>>;
    /// Every record; an error while one of them cannot be read. For what counts all of them, as a maker's limits do.
    fn all(&self) -> Result<Vec<EvmSwapRecord>> {
        match self.unread()?.first() {
            Some(u) => Err(u.error()),
            None => self.list(),
        }
    }
}

/// Refuse to write `new` over `stored` unless it is newer (compare and swap on the version).
pub fn check_newer_evm(stored: Option<&EvmSwapRecord>, new: &EvmSwapRecord) -> Result<()> {
    match stored {
        Some(s) if new.version <= s.version => Err(SwapError::Stale(format!(
            "swap {} is at version {}, not below {}",
            hex::encode(new.id),
            s.version,
            new.version
        ))),
        _ => Ok(()),
    }
}

/// Records as files.
pub struct EvmFileStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn io(what: &str, e: &std::io::Error) -> SwapError {
    SwapError::Store(format!("{what}: {e}"))
}

impl EvmFileStore {
    /// Open (creating) the store under `dir`.
    pub fn open(dir: &Path) -> Result<Self> {
        let d = dir.join("evm-swaps");
        std::fs::create_dir_all(&d).map_err(|e| io("create the store", &e))?;
        Ok(Self {
            dir: d,
            lock: Mutex::new(()),
        })
    }

    fn guard(&self) -> Result<MutexGuard<'_, ()>> {
        self.lock
            .lock()
            .map_err(|_| SwapError::Store("poisoned".into()))
    }

    fn path(&self, id: &[u8; 16]) -> PathBuf {
        self.dir.join(format!("{}.json", hex::encode(id)))
    }

    /// The stored record of `id` (the caller holds the lock).
    fn read(&self, id: &[u8; 16]) -> Result<Option<EvmSwapRecord>> {
        match std::fs::read(self.path(id)) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| SwapError::Store(format!("swap {}: {e}", hex::encode(id)))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io("read a swap", &e)),
        }
    }
}

impl EvmSwapStore for EvmFileStore {
    fn put(&self, record: &EvmSwapRecord) -> Result<()> {
        let _g = self.guard()?;
        check_newer_evm(self.read(&record.id)?.as_ref(), record)?;
        let bytes =
            serde_json::to_vec_pretty(record).map_err(|e| SwapError::Store(e.to_string()))?;
        write_atomic(&self.path(&record.id), &bytes)
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<EvmSwapRecord>> {
        let _g = self.guard()?;
        self.read(id)
    }

    fn list(&self) -> Result<Vec<EvmSwapRecord>> {
        let _g = self.guard()?;
        Ok(sorted_out(json_files(&self.dir)?).0)
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        let _g = self.guard()?;
        Ok(sorted_out::<EvmSwapRecord>(json_files(&self.dir)?).1)
    }
}

/// Ethereum-pair records in the wallet's database: swap rows tagged [`EVM_ROW_TAG`] beside the
/// Bitcoin pairs' ([`crate::store::WalletStore`], which also holds the one index counter and
/// the open swaps' rows at a lock), written durably before `put` returns. Sealed with an
/// encrypted database like the rest.
pub struct EvmWalletStore {
    wallet: Arc<Mutex<Wallet>>,
}

impl EvmWalletStore {
    /// The store of `wallet`.
    pub const fn new(wallet: Arc<Mutex<Wallet>>) -> Self {
        Self { wallet }
    }

    fn wallet(&self) -> MutexGuard<'_, Wallet> {
        self.wallet.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn wallet_err(e: WalletError) -> SwapError {
    match e {
        WalletError::DbLocked => {
            SwapError::Locked("the wallet database is encrypted: unlock it to read swaps".into())
        }
        other => SwapError::Store(other.to_string()),
    }
}

fn parse_row(id: &[u8; 16], row: &[u8]) -> Result<Option<EvmSwapRecord>> {
    evm_row(row)
        .map(|json| {
            serde_json::from_slice(json)
                .map_err(|e| SwapError::Store(format!("swap {}: {e}", hex::encode(id))))
        })
        .transpose()
}

impl EvmSwapStore for EvmWalletStore {
    fn put(&self, record: &EvmSwapRecord) -> Result<()> {
        // Read, compare and write under one hold of the wallet.
        let mut w = self.wallet();
        if w.is_db_sealed() && !w.swap_rows_held() {
            return Err(wallet_err(WalletError::DbLocked));
        }
        let stored = w.swap_row(&record.id);
        if stored.as_deref().is_some_and(|b| evm_row(b).is_none()) {
            return Err(SwapError::Stale(format!(
                "swap {} is a Bitcoin pair's",
                hex::encode(record.id)
            )));
        }
        let stored = stored
            .map(|b| parse_row(&record.id, &b))
            .transpose()?
            .flatten();
        check_newer_evm(stored.as_ref(), record)?;
        let mut bytes = vec![EVM_ROW_TAG];
        serde_json::to_writer(&mut bytes, record).map_err(|e| SwapError::Store(e.to_string()))?;
        w.put_swap_row(record.id, bytes).map_err(wallet_err)
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<EvmSwapRecord>> {
        let mut w = self.wallet();
        if w.is_db_sealed() && !w.swap_rows_held() {
            return Err(wallet_err(WalletError::DbLocked));
        }
        w.swap_row(id).map_or(Ok(None), |b| parse_row(id, &b))
    }

    fn list(&self) -> Result<Vec<EvmSwapRecord>> {
        let mut w = self.wallet();
        if w.is_db_sealed() && !w.swap_rows_held() {
            return Err(wallet_err(WalletError::DbLocked));
        }
        Ok(own_rows(&mut w).0)
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        let mut w = self.wallet();
        if w.is_db_sealed() && !w.swap_rows_held() {
            return Err(wallet_err(WalletError::DbLocked));
        }
        Ok(own_rows(&mut w).1)
    }
}

/// The Ethereum pairs' records among the wallet's rows, and those of them that cannot be read.
fn own_rows(w: &mut Wallet) -> (Vec<EvmSwapRecord>, Vec<Unread>) {
    let rows = w.swap_rows().into_iter();
    sorted_out(rows.filter_map(|(id, b)| Some((id, Ok(evm_row(&b)?.to_vec())))))
}

/// Records in memory (tests; a wallet keeping them in its own database).
#[derive(Default)]
pub struct EvmMemStore {
    inner: Mutex<BTreeMap<[u8; 16], EvmSwapRecord>>,
}

impl EvmMemStore {
    fn guard(&self) -> Result<MutexGuard<'_, BTreeMap<[u8; 16], EvmSwapRecord>>> {
        self.inner
            .lock()
            .map_err(|_| SwapError::Store("poisoned".into()))
    }
}

impl EvmSwapStore for EvmMemStore {
    fn put(&self, record: &EvmSwapRecord) -> Result<()> {
        let mut g = self.guard()?;
        check_newer_evm(g.get(&record.id), record)?;
        g.insert(record.id, record.clone());
        Ok(())
    }

    fn get(&self, id: &[u8; 16]) -> Result<Option<EvmSwapRecord>> {
        Ok(self.guard()?.get(id).cloned())
    }

    fn list(&self) -> Result<Vec<EvmSwapRecord>> {
        Ok(self.guard()?.values().cloned().collect())
    }

    fn unread(&self) -> Result<Vec<Unread>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
    use crate::record::{Role, State};
    use crate::terms::Signed;

    pub(crate) fn record(id: u8) -> EvmSwapRecord {
        EvmSwapRecord {
            id: [id; 16],
            role: Role::Taker,
            n: 3,
            terms: Signed {
                bytes: vec![1, 2],
                signature: vec![3],
            },
            maker_pk: vec![4],
            state: State::Accepted,
            ltr_lock: None,
            ltr_outpoint: None,
            ltr_claim: None,
            ltr_refund: None,
            eth_memo: vec![0x02; 78],
            eth_lock: None,
            eth_txs: vec![EthTx {
                kind: EthTxKind::Lock,
                raw: vec![2, 0xc0],
                hash: [5; 32],
                from: [6; 20],
                nonce: 0,
                max_fee: 7,
                priority: 1,
                gas_limit: 100_000,
                to: [0xcc; 20],
                value: 0,
                data: vec![1, 2, 3, 4],
                sent_height: 9,
                sent_at: 0,
                built_from: None,
                refused: false,
            }],
            preimage: None,
            payout_ltr: "tlt1x".into(),
            payout_eth: [8; 20],
            memo_nonce: [1, 2, 3, 4],
            maker_url: None,
            sibling: Some([7; 32]),
            restored: false,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
            ltr_fees: crate::lataris::bump::LtrFees::default(),
            sweep_to: None,
            swept: false,
            eth_from_block: None,
            owed_checked: false,
            confirmed_amount: None,
            watch: None,
        }
    }

    #[test]
    fn record_json_round_trip() {
        let r = record(1);
        let j = serde_json::to_string(&r).unwrap();
        assert!(j.contains("\"kind\":\"lock\""));
        assert_eq!(serde_json::from_str::<EvmSwapRecord>(&j).unwrap(), r);
        assert_eq!(r.latest_tx(EthTxKind::Lock).unwrap().nonce, 0);
        assert!(r.latest_tx(EthTxKind::Claim).is_none());
    }

    #[test]
    fn file_store_round_trip_and_list() {
        let dir = tempfile::tempdir().unwrap();
        let s = EvmFileStore::open(dir.path()).unwrap();
        assert_eq!(s.get(&[1; 16]).unwrap(), None);
        s.put(&record(1)).unwrap();
        s.put(&record(2)).unwrap();
        let mut r = record(1);
        r.state = State::Locked;
        r.version = 1;
        s.put(&r).unwrap();
        let again = EvmFileStore::open(dir.path()).unwrap();
        assert_eq!(again.get(&[1; 16]).unwrap().unwrap().state, State::Locked);
        assert_eq!(again.list().unwrap().len(), 2);
        // Bitcoin pairs' FileStore in the same directory does not see these records.
        let btc = crate::store::FileStore::open(dir.path()).unwrap();
        assert_eq!(crate::store::SwapStore::list(&btc).unwrap().len(), 0);
    }

    #[test]
    fn mem_store_round_trip() {
        let s = EvmMemStore::default();
        s.put(&record(1)).unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
        assert_eq!(s.get(&[1; 16]).unwrap().unwrap(), record(1));
    }

    /// As for the Bitcoin pairs: a record of a newer version is left out, named and kept.
    #[test]
    fn a_record_that_cannot_be_read_stops_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let s = EvmFileStore::open(dir.path()).unwrap();
        s.put(&record(2)).unwrap();
        let newer = serde_json::to_string(&record(3)).unwrap();
        let newer = newer.replace("\"accepted\"", "\"resting\"");
        std::fs::write(s.path(&[3; 16]), &newer).unwrap();
        let ids: Vec<_> = s.list().unwrap().iter().map(|r| r.id).collect();
        assert_eq!(ids, [[2; 16]]);
        let unread = s.unread().unwrap();
        assert_eq!((unread.len(), unread[0].id), (1, [3; 16]));
        let said = s.all().unwrap_err().to_string();
        assert!(said.contains("does not know this record"), "{said}");
        let mut over = record(3);
        over.version = 9;
        assert!(matches!(s.put(&over), Err(SwapError::Store(_))));
        let kept = std::fs::read_to_string(s.path(&[3; 16])).unwrap();
        assert_eq!(kept, newer);
    }

    #[test]
    fn a_stale_write_never_replaces_a_newer_record() {
        let dir = tempfile::tempdir().unwrap();
        let file = EvmFileStore::open(dir.path()).unwrap();
        let mem = EvmMemStore::default();
        for s in [&file as &dyn EvmSwapStore, &mem] {
            let base = record(7);
            s.put(&base).unwrap();
            assert!(
                matches!(s.put(&base), Err(SwapError::Stale(_))),
                "created once"
            );
            // A step stores Refunding as version 1; another that read version 0 tries Claiming.
            let mut refunding = base.clone();
            refunding.state = State::Refunding;
            refunding.version = 1;
            s.put(&refunding).unwrap();
            let mut claiming = base;
            claiming.state = State::Claiming;
            claiming.version = 1;
            assert!(matches!(s.put(&claiming), Err(SwapError::Stale(_))));
            assert_eq!(s.get(&[7; 16]).unwrap().unwrap().state, State::Refunding);
        }
    }

    #[test]
    fn evm_rows_live_beside_bitcoin_rows_in_the_wallet() {
        use crate::store::{SwapStore, WalletStore};
        let dir = tempfile::tempdir().unwrap();
        let options = ltr_wallet::WalletOptions {
            kdf: ltr_wallet::file::KdfParams::INSECURE_TEST,
            encrypt_db: true,
            ..ltr_wallet::WalletOptions::default()
        };
        let w = Wallet::create(
            &dir.path().join("w"),
            ltr_primitives::Network::Regtest,
            "pw for tests",
            &ltr_wallet::Mnemonic::from_entropy(&[3; 32]),
            "",
            0,
            options,
        )
        .unwrap();
        let wallet = Arc::new(Mutex::new(w));
        let btc = WalletStore::new(wallet.clone());
        let evm = EvmWalletStore::new(wallet.clone());
        btc.hold_open_swaps();
        btc.put(&crate::store::tests::record(1, 0)).unwrap();
        let mut open = record(2);
        evm.put(&open).unwrap();
        let mut ended = record(3);
        ended.state = State::Done;
        evm.put(&ended).unwrap();
        // Each store sees only its own rows.
        assert_eq!(btc.list().unwrap().len(), 1);
        assert_eq!(evm.list().unwrap().len(), 2);
        assert_eq!(btc.get(&[2; 16]).unwrap(), None);
        assert_eq!(evm.get(&[1; 16]).unwrap(), None);
        assert_eq!(evm.get(&[2; 16]).unwrap().unwrap(), open);
        // An id taken by the other kind is refused, never overwritten.
        let mut clash = record(1);
        clash.version = 5;
        assert!(matches!(evm.put(&clash), Err(SwapError::Stale(_))));
        // Versions as everywhere.
        assert!(matches!(evm.put(&open), Err(SwapError::Stale(_))));
        open.state = State::Locked;
        open.version = 1;
        evm.put(&open).unwrap();
        // Rows of a newer version, one of each kind: each store leaves out and names its own.
        {
            let mut w = wallet.lock().unwrap();
            w.put_swap_row([8; 16], b"{\"new\":1}".to_vec()).unwrap();
            let row = [&[EVM_ROW_TAG], b"{\"new\":1}".as_slice()].concat();
            w.put_swap_row([9; 16], row).unwrap();
        }
        assert_eq!(
            (btc.list().unwrap().len(), evm.list().unwrap().len()),
            (1, 2)
        );
        let named = |all: Vec<Unread>| all.iter().map(|u| u.id).collect::<Vec<_>>();
        assert_eq!(named(btc.unread().unwrap()), [[8; 16]]);
        assert_eq!(named(evm.unread().unwrap()), [[9; 16]]);
        // Locked, the encrypted database seals; the open swaps' rows (of both kinds) stay.
        wallet.lock().unwrap().lock();
        assert_eq!(btc.list().unwrap().len(), 1);
        let held = evm.list().unwrap();
        assert_eq!(held.len(), 1, "only the open Ethereum swap is held");
        assert_eq!(held[0].id, [2; 16]);
    }
}
