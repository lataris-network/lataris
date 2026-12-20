//! The wallet database checked against the recovery words (review finding M5).
//!
//! `wallet.redb` holds no secret and is written without the password, so whoever can write it
//! can put an address of theirs where the wallet keeps one of its own: a receive address the
//! wallet then hands out while locked, or the change address of the next payment. The wallet
//! therefore derives every key it keeps again from the seed whenever it has the seed:
//!
//! - at each unlock, every key, savings key and (multisig) this wallet's own keys of the setup not
//!   checked since the database was read: one that does not match refuses the unlock, naming the
//!   addresses, so a receive address handed out while locked is caught at the next unlock;
//! - when it hands out an address or a change lock while unlocked;
//! - when it reviews a PSLT unlocked: an output counts as its own only if the seed derives it.
//!
//! Keys the wallet derives itself from the seed are recorded as checked; everything read from the
//! database starts unchecked.

use ltr_primitives::OutputLock;
use ltr_primitives::lock::p2pqh_program;

use super::{Wallet, WalletKind, program_of};
use crate::derive::{KeyChain, KeyPath, coin_type, derive_key};
use crate::error::{Result, WalletError};
use crate::multisig::{MULTISIG_ACCOUNT, multisig_path};
use crate::savings::derive_savings;
use crate::store::KeyEntry;

/// Mismatches named in the message at most (the count is always given).
const NAMED: usize = 5;

impl Wallet {
    /// The seed while the wallet is unlocked and its unlock has not run out, without locking it
    /// (for readers holding only `&Wallet`).
    pub(super) fn seed_now(&self) -> Option<&[u8; 64]> {
        self.unlocked
            .as_ref()
            .filter(|u| u.until.is_none_or(|t| crate::clock::Instant::now() < t))
            .map(|u| &*u.seed)
    }

    /// Whether `entry`, kept for `program`, is the key `seed` derives at its path: an HD
    /// wallet's P2PQH key on account 0, or the policy of a multisig setup at that index with this
    /// cosigner's own key in its slot. A watch-only wallet, or an entry without a path, never
    /// matches.
    pub(super) fn entry_matches_seed(
        &self,
        program: &[u8; 32],
        entry: &KeyEntry,
        seed: &[u8; 64],
    ) -> bool {
        let Some(path) = entry.path else {
            return false;
        };
        if path.coin != coin_type(self.network()) {
            return false;
        }
        match self.kind {
            WalletKind::Hd => {
                if path.account != 0 {
                    return false;
                }
                let pk = derive_key(seed, &path).public_key();
                p2pqh_program(&pk).as_bytes() == program
                    && entry.public_key.as_ref().is_none_or(|k| *k == pk)
            }
            WalletKind::Multisig => {
                let (Some(setup), Some(slot)) = (self.multisig.as_deref(), self.own_slot) else {
                    return false;
                };
                if path.account != MULTISIG_ACCOUNT {
                    return false;
                }
                let Some(policy) = setup.policy(path.chain, path.index) else {
                    return false;
                };
                let own = derive_key(seed, &multisig_path(self.network(), path.chain, path.index))
                    .public_key();
                policy.program().as_bytes() == program && policy.keys().get(slot) == Some(&own)
            }
            WalletKind::WatchOnly => false,
        }
    }

    /// Whether `seed` derives the key paying `lock`, one of this wallet's (single-key, multisig
    /// or savings).
    pub(super) fn lock_matches_seed(&self, lock: &OutputLock, seed: &[u8; 64]) -> bool {
        if let Some(k) = self.savings_of(lock) {
            return derive_savings(seed, &k.path).public(k.path).lock() == *lock;
        }
        let Some(program) = program_of(lock) else {
            return false;
        };
        let Some(entry) = self.entry_of(lock) else {
            return false;
        };
        self.lock_for(program) == *lock && self.entry_matches_seed(program, entry, seed)
    }

    /// Check `lock`, which the wallet is about to hand out or pay change to, against the seed
    /// when it is unlocked (a locked wallet's are checked at its next unlock). Refused, and not
    /// handed out, when the seed does not derive it.
    pub(super) fn check_own_lock(&mut self, lock: &OutputLock) -> Result<()> {
        let Some(program) = <[u8; 32]>::try_from(lock.program.as_slice()).ok() else {
            return Err(WalletError::Invalid("address".into()));
        };
        if self.verified.contains(&program) {
            return Ok(());
        }
        let Some(seed) = self.seed() else {
            return Ok(());
        };
        if !self.lock_matches_seed(lock, &seed) {
            let shown = ltr_primitives::Address::from_lock(lock, self.network())
                .map_or_else(|| hex::encode(program), |a| a.to_string());
            tracing::error!(address = %shown, "a key in wallet.redb is not derived from this wallet's recovery words");
            return Err(tampered(&[shown], 1));
        }
        self.verified.insert(program);
        Ok(())
    }

    /// This cosigner's own keys in the multisig setup from index `from` on each chain that `seed`
    /// does not derive: their paths.
    pub(super) fn own_slot_mismatches(&self, seed: &[u8; 64], from: [usize; 2]) -> Vec<KeyPath> {
        let (Some(setup), Some(slot)) = (self.multisig.as_deref(), self.own_slot) else {
            return Vec::new();
        };
        let Some(lists) = setup.cosigners.get(slot) else {
            return vec![multisig_path(self.network(), KeyChain::Receive, 0)];
        };
        let mut bad = Vec::new();
        for (chain, (list, start)) in KeyChain::ALL.into_iter().zip(lists.iter().zip(from)) {
            for (i, pk) in list.iter().enumerate().skip(start) {
                let path =
                    multisig_path(self.network(), chain, u32::try_from(i).unwrap_or(u32::MAX));
                if derive_key(seed, &path).public_key() != *pk {
                    bad.push(path);
                }
            }
        }
        bad
    }

    /// Check every key read from the database and not checked since against `seed` (an unlock):
    /// key-pool entries, savings keys, and a cosigner's own keys of its multisig setup. Refused
    /// with [`WalletError::Tampered`], naming the addresses, when any does not match; nothing is
    /// recorded as checked then.
    pub(super) fn verify_against_seed(&mut self, seed: &[u8; 64]) -> Result<()> {
        let mut bad: Vec<String> = Vec::new();
        let mut count = 0usize;
        let mut note = |what: String| {
            count = count.saturating_add(1);
            if bad.len() < NAMED {
                bad.push(what);
            }
        };
        let own = self.own_slot_mismatches(seed, self.own_keys_verified);
        for path in &own {
            note(format!("this cosigner's own multisig key at {path}"));
        }
        let mut checked = Vec::new();
        for (program, entry) in &self.keys {
            if self.verified.contains(program) {
                continue;
            }
            if self.entry_matches_seed(program, entry, seed) {
                checked.push(*program);
            } else {
                let address =
                    ltr_primitives::Address::from_lock(&self.lock_for(program), self.network())
                        .map_or_else(|| hex::encode(program), |a| a.to_string());
                note(match entry.path {
                    Some(p) => format!("{address} (at {p})"),
                    None => format!("{address} (no derivation path)"),
                });
            }
        }
        for (program, key) in &self.savings {
            if self.verified.contains(program) {
                continue;
            }
            if derive_savings(seed, &key.path).public(key.path) == *key && key.program() == *program
            {
                checked.push(*program);
            } else {
                note(format!("the savings lock at {}", key.path));
            }
        }
        if count > 0 {
            tracing::error!(
                count,
                first = %bad.join("; "),
                "wallet.redb holds keys the recovery words do not derive: unlock refused"
            );
            return Err(tampered(&bad, count));
        }
        self.verified.extend(checked);
        if let Some([receive, change]) = self
            .multisig
            .as_deref()
            .zip(self.own_slot)
            .and_then(|(s, slot)| s.cosigners.get(slot))
        {
            self.own_keys_verified = [receive.len(), change.len()];
        }
        Ok(())
    }
}

/// The error for keys the seed does not derive: `named` of `count` named.
fn tampered(named: &[String], count: usize) -> WalletError {
    WalletError::Tampered(format!(
        "the wallet database does not match this wallet's recovery words: {count} of the keys it \
         holds {} not derived from them ({}). Someone may have altered wallet.redb: an address \
         among these, handed out while the wallet was locked, may pay someone else, so do not \
         use it. Restore the wallet from its recovery words into a new wallet directory",
        if count == 1 { "is" } else { "are" },
        named.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use std::path::Path;

    use ltr_consensus::testkit::TestKey;
    use ltr_primitives::{
        Amount, Network, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
    };
    use redb::TableDefinition;

    use super::*;
    use crate::file::KdfParams;
    use crate::mnemonic::Mnemonic;
    use crate::pslt::{Destination, OutputRole, Pslt};
    use crate::store::{Batch, Store};
    use crate::wallet::{DB_FILE, WalletOptions};

    const PW: &str = "test password";

    fn opts(encrypt_db: bool) -> WalletOptions {
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 20,
            allow_weak_kdf: false,
            encrypt_db,
        }
    }

    fn create(dir: &Path, m: u8, encrypt_db: bool) -> Wallet {
        Wallet::create(
            dir,
            Network::Regtest,
            PW,
            &Mnemonic::from_entropy(&[m; 32]),
            "",
            0,
            opts(encrypt_db),
        )
        .unwrap()
    }

    fn open(dir: &Path) -> Wallet {
        Wallet::open(dir, Network::Regtest, opts(false)).unwrap()
    }

    #[test]
    fn a_key_put_into_the_database_refuses_the_next_unlock() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let mut w = create(&dir, 1, false);
        w.lock();
        drop(w);
        // Someone with write access to wallet.redb puts their keys at receive indices 3 and 4
        // (index 0 has a check of its own, which says the secrets do not match).
        let mut store = Store::open(&dir.join(DB_FILE)).unwrap();
        let mut batch = Batch::default();
        for (index, key) in [(3, 201u8), (4, 202)] {
            let pk = TestKey::new(key).pk;
            let program = *p2pqh_program(&pk).as_bytes();
            batch.keys.push((
                program,
                KeyEntry {
                    path: Some(KeyPath::new(Network::Regtest, KeyChain::Receive, index)),
                    public_key: Some(pk),
                },
            ));
        }
        store.commit(&batch).unwrap();
        drop(store);
        let mut w = open(&dir);
        let err = w.unlock(PW, None).unwrap_err();
        assert!(matches!(err, WalletError::Tampered(_)), "{err}");
        assert!(err.to_string().contains("2 of the keys"), "{err}");
        assert!(w.is_locked(), "a refused unlock keeps no seed");
        assert!(!w.secrets_in_memory());
    }

    #[test]
    fn a_watch_only_export_hands_out_no_key_unchecked_against_the_seed() {
        // Review finding (A4): the export copied the public keys stored in wallet.redb, so a
        // database with someone else's keys made a watch-only copy hand out their addresses.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let mut w = create(&dir, 15, false);
        let honest = w.export_watch_keys_range(0, 10).unwrap();
        w.lock();
        // Derived here: checked, so a locked export of them still works in this process.
        assert_eq!(w.export_watch_keys_range(0, 10).unwrap(), honest);
        drop(w);
        // Read again, nothing is checked yet: the export needs the seed.
        let mut w = open(&dir);
        assert!(matches!(
            w.export_watch_keys_range(0, 10),
            Err(WalletError::Locked)
        ));
        w.unlock(PW, None).unwrap();
        assert_eq!(w.export_watch_keys_range(0, 10).unwrap(), honest);
        drop(w);
        // Someone puts their key at receive index 3.
        let mut store = Store::open(&dir.join(DB_FILE)).unwrap();
        let theirs = TestKey::new(205).pk;
        let mut batch = Batch::default();
        batch.keys.push((
            *p2pqh_program(&theirs).as_bytes(),
            KeyEntry {
                path: Some(KeyPath::new(Network::Regtest, KeyChain::Receive, 3)),
                public_key: Some(theirs.clone()),
            },
        ));
        store.commit(&batch).unwrap();
        drop(store);
        let mut w = open(&dir);
        // Locked: refused, never their key.
        assert!(matches!(
            w.export_watch_keys_range(0, 10),
            Err(WalletError::Locked)
        ));
        // The unlock itself refuses that database.
        assert!(matches!(w.unlock(PW, None), Err(WalletError::Tampered(_))));
        // A key that comes in while the seed is at hand is checked at the export.
        let mut w = create(&tmp.path().join("v"), 16, false);
        let program = *p2pqh_program(&theirs).as_bytes();
        let path = KeyPath::new(Network::Regtest, KeyChain::Change, 4);
        let own = *w.by_path.get(&path).unwrap();
        w.keys.remove(&own);
        w.verified.remove(&own);
        w.insert_key(
            program,
            KeyEntry {
                path: Some(path),
                public_key: Some(theirs),
            },
        );
        let err = w.export_watch_keys_range(0, 10).unwrap_err();
        assert!(matches!(err, WalletError::Tampered(_)), "{err}");
        assert!(err.to_string().contains("nothing was exported"), "{err}");
    }

    #[test]
    fn a_database_missing_the_first_key_is_not_this_wallets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let mut w = create(&dir, 2, false);
        let first = *w
            .by_path
            .get(&KeyPath::new(Network::Regtest, KeyChain::Receive, 0))
            .unwrap();
        w.lock();
        drop(w);
        // The entry at index 0 removed: the index-0 check used to pass when it was missing.
        let db = redb::Database::open(dir.join(DB_FILE)).unwrap();
        let keys: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("keys");
        let txn = db.begin_write().unwrap();
        txn.open_table(keys)
            .unwrap()
            .remove(first.as_slice())
            .unwrap();
        txn.commit().unwrap();
        drop(db);
        let mut w = open(&dir);
        let err = w.unlock(PW, None).unwrap_err();
        assert!(err.to_string().contains("does not match"), "{err}");
        assert!(w.is_locked());
    }

    #[test]
    fn a_plaintext_database_cannot_replace_an_encrypted_one() {
        let tmp = tempfile::tempdir().unwrap();
        // The same words, one wallet with an encrypted database and one without: the keys in the
        // plaintext one all match the seed, only the encryption differs.
        let plain = tmp.path().join("plain");
        drop(create(&plain, 3, false));
        let enc = tmp.path().join("enc");
        drop(create(&enc, 3, true));
        std::fs::copy(plain.join(DB_FILE), enc.join(DB_FILE)).unwrap();
        let mut w = open(&enc);
        assert!(!w.db_encrypted());
        let err = w.unlock(PW, None).unwrap_err();
        assert!(matches!(err, WalletError::Tampered(_)), "{err}");
        assert!(err.to_string().contains("not encrypted"), "{err}");
        assert!(w.is_locked());
        // The wallet that really is plaintext opens as before.
        let mut p = open(&plain);
        p.unlock(PW, None).unwrap();
    }

    #[test]
    fn a_change_label_on_a_key_the_seed_does_not_derive_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = create(&tmp.path().join("w"), 4, false);
        // A key slipped into the pool at a change path (in memory, as after reading a tampered
        // database while unlocked).
        let attacker = TestKey::new(203);
        let pk = attacker.pk.clone();
        let program = *p2pqh_program(&pk).as_bytes();
        let path = KeyPath::new(Network::Regtest, KeyChain::Change, 7);
        w.insert_key(
            program,
            KeyEntry {
                path: Some(path),
                public_key: Some(pk),
            },
        );
        let own = TestKey::new(9);
        let spent_program = *w
            .by_path
            .get(&KeyPath::new(Network::Regtest, KeyChain::Receive, 0))
            .unwrap();
        let spent = TxOut {
            value: Amount::from_units(100_000_000),
            lock: w.lock_for(&spent_program),
        };
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: 0,
                witness: Witness(Vec::new()),
            }],
            outputs: vec![
                TxOut {
                    value: Amount::from_units(10_000_000),
                    lock: own.lock(),
                },
                TxOut {
                    value: Amount::from_units(89_990_000),
                    lock: attacker.lock(),
                },
            ],
            lock_time: 0,
        };
        let pslt = Pslt::new(
            w.params.genesis_hash,
            tx,
            vec![spent],
            vec![None],
            vec![OutputRole::Payment, OutputRole::Change],
        )
        .unwrap();
        // Unlocked: the seed does not derive it, so it leaves the wallet and the label is false.
        let review = w.review_pslt(&pslt);
        assert!(review.verified);
        assert_eq!(review.destinations[1], Destination::External);
        assert_eq!(review.false_change, vec![1]);
        assert!(review.refusal(true).is_some());
        // Locked, the database alone is all there is: shown as not verified.
        w.lock();
        let review = w.review_pslt(&pslt);
        assert!(!review.verified);
        assert_eq!(review.destinations[1], Destination::OwnChange);
        // And the next unlock refuses that database.
        assert!(matches!(w.unlock(PW, None), Err(WalletError::Tampered(_))));
    }

    #[test]
    fn the_review_gives_the_key_path_of_each_own_output() {
        // Review finding (A4): an offline signer shows the index of its own change and receive
        // outputs, so a far index can be pointed out.
        let tmp = tempfile::tempdir().unwrap();
        let w = create(&tmp.path().join("w"), 17, false);
        let at = |chain, index| {
            let path = KeyPath::new(Network::Regtest, chain, index);
            (path, w.lock_for(w.by_path.get(&path).unwrap()))
        };
        let (spent_path, spent_lock) = at(KeyChain::Receive, 0);
        let (change_path, change_lock) = at(KeyChain::Change, 17);
        let (receive_path, receive_lock) = at(KeyChain::Receive, 2);
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(Txid::ZERO, 0),
                sequence: 0,
                witness: Witness(Vec::new()),
            }],
            outputs: vec![
                TestKey::new(206).out(10_000_000),
                TxOut {
                    value: Amount::from_units(50_000_000),
                    lock: change_lock,
                },
                TxOut {
                    value: Amount::from_units(39_990_000),
                    lock: receive_lock,
                },
            ],
            lock_time: 0,
        };
        let pslt = Pslt::new(
            w.params.genesis_hash,
            tx,
            vec![TxOut {
                value: Amount::from_units(100_000_000),
                lock: spent_lock,
            }],
            vec![Some(spent_path)],
            vec![OutputRole::Payment, OutputRole::Change, OutputRole::Payment],
        )
        .unwrap();
        let review = w.review_pslt(&pslt);
        assert_eq!(
            review.destinations,
            [
                Destination::External,
                Destination::OwnChange,
                Destination::OwnReceive
            ]
        );
        assert_eq!(
            review.own_paths,
            [None, Some(change_path), Some(receive_path)]
        );
    }

    #[test]
    fn an_address_window_kept_in_the_database_is_capped() {
        // Review finding L8: a gap of u32::MAX read from wallet.redb would make every top-up
        // derive keys without end.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        drop(create(&dir, 5, false));
        let mut store = Store::open(&dir.join(DB_FILE)).unwrap();
        let mut batch = Batch::default();
        batch.meta.push((
            super::super::window::GAP_META.into(),
            u32::MAX.to_le_bytes().to_vec(),
        ));
        store.commit(&batch).unwrap();
        drop(store);
        let w = open(&dir);
        assert_eq!(w.gap_window(), crate::wallet::MAX_RESCAN_GAP);
        assert_eq!(w.gap_window_set(), Some(crate::wallet::MAX_RESCAN_GAP));
    }

    #[cfg(unix)]
    #[test]
    fn the_secrets_file_is_written_through_a_new_private_file_never_a_link() {
        use std::os::unix::fs::PermissionsExt;
        // Review finding L7: a file or a symbolic link left at the temporary name is neither
        // followed nor reused with its mode.
        let tmp = tempfile::tempdir().unwrap();
        let victim = tmp.path().join("victim");
        std::fs::write(&victim, b"do not touch").unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
        let target = tmp.path().join("wallet.ltw");
        std::os::unix::fs::symlink(&victim, tmp.path().join("wallet.tmp")).unwrap();
        crate::wallet::home::write_private(&target, b"secret").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"do not touch");
        let meta = std::fs::symlink_metadata(&target).unwrap();
        assert!(meta.file_type().is_file(), "not a link");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&target).unwrap(), b"secret");
        // A readable file left at the name: replaced by a private one.
        let left = tmp.path().join("wallet.tmp");
        std::fs::write(&left, b"old").unwrap();
        std::fs::set_permissions(&left, std::fs::Permissions::from_mode(0o644)).unwrap();
        crate::wallet::home::write_private(&target, b"again").unwrap();
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"again");
    }

    #[test]
    fn a_failed_unlock_leaves_the_wallet_as_it_was() {
        // Review finding L1: an unlock that fails after reading the secrets (here: the key pool
        // cannot be written) keeps no seed, and an earlier unlock keeps its deadline.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let mut w = create(&dir, 6, false);
        w.lock();
        // Room for one more key: the unlock tops the pool up and must write it.
        w.options.lookahead = 21;
        w.store.fail_commits = true;
        assert!(w.unlock(PW, None).is_err());
        assert!(w.is_locked(), "no seed kept");
        assert!(!w.secrets_in_memory());
    }

    fn multisig_bundle(m: u8, count: u32) -> Vec<crate::wallet::WatchKey> {
        let seed = Mnemonic::from_entropy(&[m; 32]).to_seed("");
        KeyChain::ALL
            .into_iter()
            .flat_map(|chain| (0..count).map(move |i| (chain, i)))
            .map(|(chain, i)| {
                let path = multisig_path(Network::Regtest, chain, i);
                crate::wallet::WatchKey {
                    path: Some(path),
                    public_key: derive_key(&seed, &path).public_key(),
                }
            })
            .collect()
    }

    #[test]
    fn a_bundle_whose_own_slot_was_altered_is_refused() {
        // Review finding M6: every key of this cosigner's own slot is checked, not only index 0.
        let tmp = tempfile::tempdir().unwrap();
        let words = Mnemonic::from_entropy(&[7; 32]);
        let make = |name: &str, bundles: &[Vec<crate::wallet::WatchKey>]| {
            Wallet::create_multisig(
                &tmp.path().join(name),
                Network::Regtest,
                2,
                bundles,
                Some((PW, &words, "")),
                0,
                opts(false),
            )
        };
        let mut altered = multisig_bundle(7, 2);
        altered[1].public_key = TestKey::new(9).pk.clone();
        let err = make("a", &[altered, multisig_bundle(8, 2)]).err().unwrap();
        assert!(
            err.to_string().contains("recovery words do not derive"),
            "{err}"
        );
        let mut w = make("b", &[multisig_bundle(7, 2), multisig_bundle(8, 2)]).unwrap();
        // A later batch: checked too, which needs the wallet unlocked.
        w.lock();
        let later = [multisig_bundle(7, 3), multisig_bundle(8, 3)];
        let err = w.import_multisig_keys(&later).unwrap_err();
        assert!(err.to_string().contains("unlock the wallet first"), "{err}");
        w.unlock(PW, None).unwrap();
        let mut bad = multisig_bundle(7, 3);
        bad[2].public_key = TestKey::new(10).pk.clone();
        let err = w
            .import_multisig_keys(&[bad, multisig_bundle(8, 3)])
            .unwrap_err();
        assert!(
            err.to_string().contains("recovery words do not derive"),
            "{err}"
        );
        assert_eq!(w.import_multisig_keys(&later).unwrap(), 4);
    }

    #[test]
    fn a_coin_past_the_key_pool_is_counted_and_checked_like_any_other() {
        // Review round 2, N1: a coin of an address past the signer's pool (handed out by a
        // watch-only copy) was signed through the PSLT's key hint while the review counted it
        // as someone else's, so "sends 0 LTR" and no fee check.
        let tmp = tempfile::tempdir().unwrap();
        let mut w = create(&tmp.path().join("w"), 11, false);
        let path = KeyPath::new(Network::Regtest, KeyChain::Receive, 50);
        assert!(!w.by_path.contains_key(&path), "past the pool");
        let seed = Mnemonic::from_entropy(&[11; 32]).to_seed("");
        let key = derive_key(&seed, &path);
        let spent = TxOut {
            value: Amount::from_units(2_200_000),
            lock: OutputLock::p2pqh(&key.public_key()),
        };
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(Txid::ZERO, 1),
                sequence: 0,
                witness: Witness(Vec::new()),
            }],
            // A sweep: 1,000,000 units to someone, 1,200,000 to the fee (under 1,000 units/vB).
            outputs: vec![TestKey::new(204).out(1_000_000)],
            lock_time: 0,
        };
        let mut pslt = Pslt::new(
            w.params.genesis_hash,
            tx,
            vec![spent],
            vec![Some(path)],
            vec![OutputRole::Payment],
        )
        .unwrap();
        let review = w.review_pslt(&pslt);
        assert_eq!(review.own_inputs, vec![true]);
        assert_eq!(review.sent_away, Amount::from_units(1_000_000));
        let why = review.refusal(false).unwrap();
        assert!(why.contains("larger than the amount sent"), "{why}");
        assert!(w.sign_pslt(&mut pslt).is_err());
        // A hint the seed does not derive is neither counted nor signed.
        let mut wrong = pslt.clone();
        wrong.key_hints[0] = Some(KeyPath::new(Network::Regtest, KeyChain::Receive, 51));
        assert_eq!(w.review_pslt(&wrong).own_inputs, vec![false]);
        assert_eq!(w.sign_pslt_with(&mut wrong, true).unwrap(), 0);
        // With the fee allowed, the counted input is the one signed.
        assert_eq!(w.sign_pslt_with(&mut pslt, true).unwrap(), 1);
        pslt.finalize().unwrap();
    }

    fn set_meta(dir: &Path, key: &str, value: &[u8]) {
        let db = redb::Database::open(dir.join(DB_FILE)).unwrap();
        let meta: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
        let txn = db.begin_write().unwrap();
        txn.open_table(meta).unwrap().insert(key, value).unwrap();
        txn.commit().unwrap();
    }

    #[test]
    fn a_database_that_says_watch_only_beside_a_wallet_file_is_refused() {
        // Review round 2, M5: kind = watch in wallet.redb skipped every check.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        drop(create(&dir, 12, false));
        set_meta(&dir, "kind", b"watch");
        let err = Wallet::open(&dir, Network::Regtest, opts(false))
            .err()
            .unwrap();
        assert!(matches!(err, WalletError::Tampered(_)), "{err}");
        // The same database with an encrypted one: refused before any password.
        let enc = tmp.path().join("enc");
        drop(create(&enc, 12, true));
        set_meta(&enc, "kind", b"watch");
        assert!(matches!(
            Wallet::open(&enc, Network::Regtest, opts(false)),
            Err(WalletError::Tampered(_))
        ));
    }

    #[test]
    fn the_wallet_file_records_the_kind_and_a_database_of_another_kind_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        drop(create(&dir, 13, false));
        let bytes = std::fs::read(dir.join(crate::wallet::SECRETS_FILE)).unwrap();
        assert_eq!(
            crate::file::open(&bytes, PW).unwrap().kind.as_deref(),
            Some("hd")
        );
        // A wallet whose file names another kind than its database: refused at unlock.
        let mut w = open(&dir);
        w.kind = WalletKind::Multisig;
        let secrets = crate::file::open(&bytes, PW).unwrap();
        assert!(matches!(
            w.check_secrets_kind(&secrets),
            Err(WalletError::Tampered(_))
        ));
    }

    #[test]
    fn plaintext_records_in_an_encrypted_database_are_ignored() {
        // Review round 2, M5: only the records an encrypted database keeps in plaintext on
        // purpose are read from its plaintext table; the rest come from sealed rows.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        let mut w = create(&dir, 14, true);
        w.lock();
        drop(w);
        set_meta(&dir, "gap", &3_000u32.to_le_bytes());
        set_meta(&dir, "next/0", &90u32.to_le_bytes());
        let mut w = open(&dir);
        w.unlock(PW, None).unwrap();
        assert_eq!(w.gap_window_set(), None);
        assert_eq!(w.info().next_index[0], 0);
    }
}
