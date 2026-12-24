//! The address window ([WAL-5]) and the wallet's addresses by index.
//!
//! A restore finds a payment only within the window of unused addresses it scans past the last
//! used one. A rescan with a larger window ([`Wallet::rescan_with_gap`]) derives that many keys
//! ahead on each chain and scans again from the birth height; the window is kept in the wallet
//! database, so it never silently shrinks back. Until a rescan reaches the node's tip, the wallet
//! hands out no address: the scan may yet find one paid (the old wallet, or another program on
//! the same words, handed it out).
//!
//! [`Wallet::addresses`] and [`Wallet::locate_address`] give the addresses a wallet hands out at
//! given indices, and the index of a given address, offline (no node): for a multisig setup
//! ([WAL-7]) the P2PQMS address of the setup's policy at each index, exactly the one a coordinator
//! of the same setup hands out there.

use ltr_crypto::mldsa::PUBLIC_KEY_LEN;
use ltr_primitives::Address;
use ltr_primitives::lock::p2pqh_program;
use zeroize::Zeroizing;

use super::{Batch, GAP_LIMIT, Wallet, WalletKind, stage_meta};
use crate::derive::{KeyChain, KeyPath, derive_key};
use crate::error::{Result, WalletError};

/// The meta key of the window a rescan asked for.
pub(super) const GAP_META: &str = "gap";

/// The meta key kept while a rescan has not reached the node's tip.
pub(super) const RESCAN_META: &str = "rescanning";

/// Why a wallet that is rescanning, or was just made from public keys, hands out no address.
pub const RESCANNING: &str = "this wallet is scanning the chain from its birth height (a new \
     watch-only or multisig wallet, or a rescan): it hands out addresses once the scan reaches the \
     node's tip and the node has caught up with the network, so that it never hands out an address \
     the scan may yet find paid";

/// The widest window a rescan may ask for ([WAL-5]): unused addresses past the last used one
/// on each chain. Every address in the window is a key the wallet derives and keeps, on both
/// chains: for an HD wallet one ML-DSA-65 key generation each, 440 µs on the benchmark machine
/// (`docs/BENCHMARKS.md`, not measured again here), so 5,000 per chain is about 10,000 key
/// generations, some 4.4 s there (more on a slower machine) during which the wallet answers
/// nothing else, and about 20 MB of public keys (1,952 bytes each) in `wallet.redb` and in memory
/// for as long as the wallet exists. Past that, a gap of unpaid addresses is a sign of
/// something other than a restore window (another wallet on the same words, a script handing out
/// addresses), better found by asking where the addresses went.
pub const MAX_RESCAN_GAP: u32 = 5_000;

/// The most addresses [`Wallet::addresses`] lists, and the furthest index
/// [`Wallet::locate_address`] searches, in one call: an HD wallet derives each key not in its
/// pool (about half a millisecond each, see [`MAX_RESCAN_GAP`]).
pub const MAX_ADDRESS_SEARCH: u32 = 10_000;

fn chain_name(chain: KeyChain) -> &'static str {
    match chain {
        KeyChain::Receive => "receive",
        KeyChain::Change => "change",
    }
}

impl Wallet {
    /// The window of unused addresses kept, and scanned, past the highest used or handed-out
    /// index on each chain: the wallet's lookahead, or the window a rescan asked for if larger.
    pub fn gap_window(&self) -> u32 {
        self.gap
            .map_or(self.options.lookahead, |g| g.max(self.options.lookahead))
    }

    /// The window a rescan asked for ([`Wallet::rescan_with_gap`]), kept in the wallet database.
    pub fn gap_window_set(&self) -> Option<u32> {
        self.gap
    }

    /// The unused addresses a payment at `index` must have past it for the scan to keep its
    /// promise: the window a rescan asked for when the index was never handed out by this wallet
    /// (another wallet on the same words did, or the old wallet before a restore), else the
    /// [WAL-5] minimum. A payment to an address this wallet handed out while locked does not
    /// need the whole window: nothing hands out addresses past it but this wallet.
    pub(super) fn gap_needed(&self, beyond_handed_out: bool) -> u32 {
        match self.gap {
            Some(g) if beyond_handed_out => g,
            _ => GAP_LIMIT,
        }
    }

    /// True from a rescan ([`Wallet::rescan`], [`Wallet::rescan_with_gap`], the one an unlock
    /// starts after `gap_exceeded`), and from the creation of a watch-only or multisig wallet, until a sync brings it to the node's tip, with the node caught
    /// up with the network ([`Wallet::finish_rescan`]). Meanwhile the wallet hands out no address
    /// ([`RESCANNING`]): the scan may yet find a payment to the next one, which the old wallet or
    /// another program on the same words handed out, and an invoice on it would be credited with
    /// that old payment. Kept in the wallet database, so a restart does not end it.
    pub fn rescanning(&self) -> bool {
        self.rescanning
    }

    /// A wallet just made from public keys (watch-only, multisig) scans before it hands out an
    /// address, as a rescan does: its keys may have been used before it was made (a lost server
    /// set up again, a watch-only copy of a wallet with a history), and an invoice on an address
    /// paid long ago would be credited with that old payment.
    #[cfg(feature = "native")]
    pub(super) fn scan_first(&mut self, batch: &mut Batch) {
        Self::stage_rescanning(batch);
        self.rescanning = true;
    }

    /// Record in `batch` that a rescan starts; [`Wallet::rescanning`] once it is committed.
    pub(super) fn stage_rescanning(batch: &mut Batch) {
        stage_meta(batch, RESCAN_META.into(), Some(vec![1]));
    }

    /// A sync reached the node's tip, and the node has caught up with the network (the caller,
    /// [`crate::sync()`], asks it): a rescan is done, and the wallet hands out addresses again.
    /// Not while an HD wallet's scan was cut short because it was locked and could not extend its
    /// key pool (`gap_exceeded`): an unlock extends it and rescans. Returns whether it finished
    /// now.
    pub fn finish_rescan(&mut self) -> Result<bool> {
        if !self.rescanning || (self.gap_exceeded && self.kind == WalletKind::Hd) {
            return Ok(false);
        }
        let mut batch = Batch::default();
        stage_meta(&mut batch, RESCAN_META.into(), None);
        self.store.commit(&batch)?;
        self.rescanning = false;
        tracing::info!("rescan complete: handing out addresses again");
        Ok(true)
    }

    /// Look further for payments ([WAL-5]): keep `gap` unused addresses past the highest used or
    /// handed-out index on each chain (receive and change), deriving the keys now, and scan the
    /// chain again from the birth height. The window is kept: later pool top-ups keep to it,
    /// and a smaller `gap` later never shrinks it. A `gap` at or below the window already kept
    /// (the lookahead, or a window asked for before) only rescans: nothing is stored. Until the
    /// scan reaches the node's tip the wallet hands out no address ([`Wallet::rescanning`]).
    /// Refused: a gap outside `GAP_LIMIT..=MAX_RESCAN_GAP`; a watch-only wallet (it cannot derive
    /// keys); a multisig wallet whose setup has too few keys; an HD wallet that is locked.
    /// Nothing changes when it is refused. Returns the window now kept.
    pub fn rescan_with_gap(&mut self, gap: u32) -> Result<u32> {
        if !(GAP_LIMIT..=MAX_RESCAN_GAP).contains(&gap) {
            return Err(WalletError::Invalid(format!(
                "the gap must be {GAP_LIMIT} to {MAX_RESCAN_GAP} addresses: each one is a key the \
                 wallet derives and keeps, on both chains"
            )));
        }
        // Stored only when it widens the window. A smaller one (the lookahead already covers it)
        // would turn the lookahead into a window asked for, which `gap_needed` then holds every
        // payment past the handed-out addresses to.
        let widens = gap > self.gap_window();
        let window = gap.max(self.gap_window());
        match self.kind {
            WalletKind::WatchOnly => {
                return Err(WalletError::Invalid(
                    "a watch-only wallet cannot derive keys (ML-DSA keys have no public \
                     derivation): export more keys from the signing wallet (ltr-wallet-cli \
                     export-watch --start <keypool> --count <n>, or exportwatchkeys), add them \
                     here with importwatchkeys, then rescan"
                        .into(),
                ));
            }
            WalletKind::Multisig => {
                if self.store.is_sealed() {
                    return Err(WalletError::DbLocked);
                }
                let setup = self
                    .multisig
                    .clone()
                    .ok_or_else(|| WalletError::Invalid("not a multisig wallet".into()))?;
                for chain in KeyChain::ALL {
                    let c = self.cursors.get(chain);
                    let floor = c.next.max(c.used.map_or(0, |u| u.saturating_add(1)));
                    let have = setup.available(chain);
                    if have < floor.saturating_add(window) {
                        return Err(WalletError::Invalid(format!(
                            "this multisig setup has keys for {have} {} addresses, and a window \
                             of {window} past index {floor} needs {}: export more multisig keys \
                             from every cosigner (exportmultisigkeys with start {have}, or \
                             ltr-wallet-cli export-watch --multisig --start {have}), add them \
                             with importmultisigkeys in setup order, then rescan",
                            chain_name(chain),
                            floor.saturating_add(window)
                        )));
                    }
                }
            }
            WalletKind::Hd => {
                if self.seed().is_none() {
                    return Err(WalletError::Locked);
                }
            }
        }
        let before = self.gap;
        let mut batch = Batch::default();
        if widens {
            self.gap = Some(window);
            stage_meta(
                &mut batch,
                GAP_META.into(),
                Some(window.to_le_bytes().to_vec()),
            );
        }
        self.top_up(&mut batch);
        Self::stage_rescanning(&mut batch);
        let (removed, _) = self.stage_rollback(None, &mut batch);
        if let Err(e) = self.store.commit(&batch) {
            self.gap = before;
            return Err(e);
        }
        self.rescanning = true;
        self.gap_exceeded = false;
        tracing::info!(
            window,
            blocks = removed,
            "rescanning from the birth height with a larger address window"
        );
        Ok(window)
    }

    /// The program of the address at `index` on `chain`, as the wallet hands it out there: from
    /// the key pool, else a multisig setup's policy, else (HD) the key derived with `seed`, which
    /// is not kept. `Ok(None)` past the keys a multisig or watch-only wallet holds.
    fn program_at(
        &self,
        chain: KeyChain,
        index: u32,
        seed: Option<&Zeroizing<[u8; 64]>>,
    ) -> Result<Option<[u8; 32]>> {
        let path = self.path(chain, index);
        if let Some(p) = self.by_path.get(&path) {
            return Ok(Some(*p));
        }
        if let Some(setup) = self.multisig.as_deref() {
            return Ok(setup.policy(chain, index).map(|p| *p.program().as_bytes()));
        }
        if self.kind != WalletKind::Hd {
            return Ok(None);
        }
        let seed = seed.ok_or(WalletError::Locked)?;
        Ok(Some(
            *p2pqh_program(&derive_key(seed, &path).public_key()).as_bytes(),
        ))
    }

    fn address_for(&self, program: &[u8; 32]) -> Result<Address> {
        Address::from_lock(&self.lock_for(program), self.network())
            .ok_or_else(|| WalletError::Invalid("address".into()))
    }

    /// The addresses at indices `start..start + count` on `chain`, as the wallet hands them out
    /// (whether or not it has yet): for a multisig wallet the P2PQMS address of the setup's policy
    /// at each index, the same in every wallet of the setup, the coordinator's included; for an HD
    /// wallet the P2PQH address of its key there (keys not in the pool need the wallet unlocked:
    /// they are derived for this and not kept); for a watch-only wallet the keys it was given.
    /// Needs no node. At most [`MAX_ADDRESS_SEARCH`] at once.
    pub fn addresses(
        &mut self,
        chain: KeyChain,
        start: u32,
        count: u32,
    ) -> Result<Vec<(u32, Address)>> {
        if !(1..=MAX_ADDRESS_SEARCH).contains(&count) {
            return Err(WalletError::Invalid(format!(
                "list 1 to {MAX_ADDRESS_SEARCH} addresses at a time"
            )));
        }
        if self.store.is_sealed() {
            return Err(WalletError::DbLocked);
        }
        let end = start
            .checked_add(count)
            .ok_or_else(|| WalletError::Invalid("the index range is too large".into()))?;
        let seed = self.seed();
        let mut out = Vec::new();
        for index in start..end {
            let program = self
                .program_at(chain, index, seed.as_ref())?
                .ok_or_else(|| self.no_key_at(chain, index))?;
            out.push((index, self.address_for(&program)?));
        }
        Ok(out)
    }

    /// Why there is no address at `index` on `chain` (a multisig or watch-only wallet holds keys
    /// only as far as it was given them).
    fn no_key_at(&self, chain: KeyChain, index: u32) -> WalletError {
        let name = chain_name(chain);
        WalletError::Invalid(match self.multisig.as_deref() {
            Some(setup) => format!(
                "this multisig setup has keys for {} {name} addresses, not index {index}: add more \
                 multisig keys from every cosigner (importmultisigkeys, or on an offline signer \
                 a new create-multisig with the larger bundles)",
                setup.available(chain)
            ),
            None => format!(
                "this watch-only wallet holds no {name} key at index {index}: import more keys \
                 from the signing wallet (importwatchkeys)"
            ),
        })
    }

    /// Where `address` is among this wallet's single-key or multisig addresses, from the keys
    /// it already holds: its derivation path, or `None`. Needs no secret.
    pub fn address_path(&self, address: &Address) -> Option<KeyPath> {
        if address.network() != self.network() {
            return None;
        }
        self.path_of(&address.lock())
    }

    /// Whether `address` is one this wallet hands out, and where: its derivation path, or `None`
    /// when it is not one of the first `search` addresses on either chain (an address of another
    /// wallet, another multisig setup, a setup with the cosigners in another order, or another
    /// network). Keys in the pool are looked up first; an HD wallet derives the rest, which needs
    /// it unlocked ([`WalletError::Locked`] otherwise). Savings locks ([WAL-12]) are not deposit
    /// addresses and are not searched. Needs no node. `search` is at most
    /// [`MAX_ADDRESS_SEARCH`].
    pub fn locate_address(&mut self, address: &Address, search: u32) -> Result<Option<KeyPath>> {
        if search > MAX_ADDRESS_SEARCH {
            return Err(WalletError::Invalid(format!(
                "search at most {MAX_ADDRESS_SEARCH} addresses per chain"
            )));
        }
        if self.store.is_sealed() {
            return Err(WalletError::DbLocked);
        }
        if address.network() != self.network() {
            return Ok(None);
        }
        let lock = address.lock();
        if let Some(entry) = self.entry_of(&lock) {
            return entry.path.map(Some).ok_or_else(|| {
                WalletError::Invalid(
                    "this address is one of the keys this wallet watches, but its bundle gave no \
                     derivation path, so its index is not known"
                        .into(),
                )
            });
        }
        let seed = self.seed();
        for chain in KeyChain::ALL {
            for index in 0..search {
                if self.by_path.contains_key(&self.path(chain, index)) {
                    // Already looked up above.
                    continue;
                }
                let Some(program) = self.program_at(chain, index, seed.as_ref())? else {
                    break;
                };
                if self.lock_for(&program) == lock {
                    return Ok(Some(self.path(chain, index)));
                }
            }
        }
        Ok(None)
    }

    /// Whether `address` is the one this wallet hands out at `index` on either chain: its path,
    /// or `None`. One key per chain is looked up (or derived: an HD wallet needs to be unlocked
    /// for a key past its pool), however far `index` is: the check of a deposit address at the
    /// index the online service reported (`validateaddress`). Refused, with what is missing, when
    /// a multisig or watch-only wallet holds no key at `index` on a chain. Needs no node.
    pub fn address_at(&mut self, address: &Address, index: u32) -> Result<Option<KeyPath>> {
        if self.store.is_sealed() {
            return Err(WalletError::DbLocked);
        }
        if address.network() != self.network() {
            return Ok(None);
        }
        let lock = address.lock();
        let seed = self.seed();
        let mut missing = None;
        for chain in KeyChain::ALL {
            match self.program_at(chain, index, seed.as_ref())? {
                Some(program) if self.lock_for(&program) == lock => {
                    return Ok(Some(self.path(chain, index)));
                }
                Some(_) => {}
                None => missing = missing.or(Some(chain)),
            }
        }
        match missing {
            Some(chain) => Err(self.no_key_at(chain, index)),
            None => Ok(None),
        }
    }
}

/// Bytes of one public key, for the cost note of [`MAX_RESCAN_GAP`].
const _: () = assert!(PUBLIC_KEY_LEN == 1_952);

#[cfg(all(test, feature = "native"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use ltr_primitives::encode::Decode;
    use ltr_primitives::{Amount, BlockHash, Network, TxOut};
    use redb::{ReadableTable, TableDefinition};

    use crate::derive::KeyChain;
    use crate::file::KdfParams;
    use crate::mnemonic::Mnemonic;
    use crate::multisig::multisig_keys;
    use crate::store::{Batch, KeyEntry, Store};
    use crate::wallet::{DB_FILE, Wallet, WalletOptions};

    /// Later keys that could not be written (a full disk) leave the wallet as it was, in memory too:
    /// at its height, with its payment confirmed and its addresses, and the same keys fit again.
    #[test]
    fn later_keys_that_cannot_be_written_change_nothing() {
        // covers: [WAL-7]
        let net = Network::Regtest;
        let keys = |start| {
            [1, 2].map(|b| {
                multisig_keys(
                    &Mnemonic::from_entropy(&[b; 32]).to_seed(""),
                    net,
                    start,
                    25,
                )
            })
        };
        let tmp = tempfile::tempdir().unwrap();
        let options = WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 20,
            allow_weak_kdf: false,
            encrypt_db: false,
        };
        let words = Mnemonic::from_entropy(&[1; 32]);
        let mut w = Wallet::create_multisig(
            &tmp.path().join("w"),
            net,
            2,
            &keys(0),
            Some(("test password", &words, "")),
            0,
            options,
        )
        .unwrap();
        let paid = TxOut {
            value: Amount::from_units(5_000),
            lock: w.addresses(KeyChain::Receive, 0, 1).unwrap()[0].1.lock(),
        };
        let mut block = ltr_consensus::params(net).genesis.clone();
        block.txs = vec![ltr_consensus::testkit::coinbase(0, vec![paid], b"")];
        w.apply_block(0, BlockHash::ZERO, &block).unwrap();
        assert!(w.finish_rescan().unwrap());
        let state = |w: &mut Wallet| {
            (
                format!("{:?}", w.info()),
                format!("{:?}", w.history()),
                w.multisig().unwrap().id(),
                w.multisig_ids().unwrap().setup.clone(),
                (w.keys.len(), w.by_path.len(), w.own_keys_verified),
                (w.blocks.clone(), w.rescanning()),
            )
        };
        let before = state(&mut w);
        w.store.fail_commits = true;
        assert!(w.import_multisig_keys(&keys(25)).is_err());
        assert_eq!(state(&mut w), before);
        w.store.fail_commits = false;
        w.import_multisig_keys(&keys(25)).unwrap();
        assert_ne!(state(&mut w), before);
        assert_eq!(w.info().pool, [50, 50]);
        assert!(w.rescanning());
    }

    /// A shared wallet of 0.1.1 watched a window of its setup's addresses. Opened now, it watches
    /// them all, and hands out none until a scan has looked for them: one that had scanned blocks
    /// without them scans those again, and one that had scanned none waits for its first scan.
    #[test]
    fn a_shared_wallet_that_watched_a_window_watches_its_whole_setup_once_opened() {
        // covers: [WAL-7]
        const KEYS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("keys");
        let options = WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 20,
            allow_weak_kdf: false,
            encrypt_db: false,
        };
        let net = Network::Regtest;
        let bundles = [1, 2]
            .map(|b| multisig_keys(&Mnemonic::from_entropy(&[b; 32]).to_seed(""), net, 0, 30));
        for scanned in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("w");
            let mut w = Wallet::create_multisig(&dir, net, 2, &bundles, None, 0, options).unwrap();
            // As 0.1.1 left it: no scan is noted as open.
            assert!(w.finish_rescan().unwrap());
            drop(w);
            if scanned {
                let mut batch = Batch::default();
                batch.blocks.push((0, BlockHash::ZERO));
                Store::open(&dir.join(DB_FILE))
                    .unwrap()
                    .commit(&batch)
                    .unwrap();
            }
            let db = redb::Database::open(dir.join(DB_FILE)).unwrap();
            let txn = db.begin_write().unwrap();
            {
                let mut keys = txn.open_table(KEYS).unwrap();
                let past: Vec<Vec<u8>> = keys
                    .iter()
                    .unwrap()
                    .map(|r| r.unwrap())
                    .filter(|(_, v)| {
                        let mut r = ltr_primitives::encode::Reader::new(v.value());
                        let entry = KeyEntry::decode_from(&mut r).unwrap();
                        entry.path.unwrap().index >= 20
                    })
                    .map(|(k, _)| k.value().to_vec())
                    .collect();
                assert_eq!(past.len(), 20);
                for k in past {
                    keys.remove(k.as_slice()).unwrap();
                }
            }
            txn.commit().unwrap();
            drop(db);
            for _ in 0..2 {
                let mut w = Wallet::open(&dir, net, options).unwrap();
                assert_eq!(w.info().pool, [30, 30]);
                assert!(w.rescanning(), "until a sync ends the scan ({scanned})");
                assert!(w.new_address(KeyChain::Receive).is_err());
                assert_eq!(w.synced_height(), None);
            }
        }
    }
}
