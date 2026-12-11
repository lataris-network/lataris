//! The browser vault ([WAL-14], ADR 0021): a wallet kept as sealed rows the host stores (in a
//! browser, `IndexedDB`), opened with one Argon2id run, and refused when rows were rolled back,
//! deleted or injected one by one.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;

use ltr_consensus::testkit::build_block;
use ltr_primitives::{Amount, Network};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{
    KeyChain, Mnemonic, VaultChanges, VaultImage, Wallet, WalletError, WalletOptions,
};

const NET: Network = Network::Regtest;
const PW: &str = "test password";
const ID: [u8; 16] = [9; 16];
const LABEL: &str = "Landlord rent account zq7";

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        ..WalletOptions::default()
    }
}

fn mnemonic() -> Mnemonic {
    Mnemonic::from_entropy(&[21; 32])
}

/// What a browser keeps: the wallet file and the rows, as `IndexedDB` would.
#[derive(Clone, Default)]
struct Idb {
    ltw: Vec<u8>,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Idb {
    fn apply(&mut self, ch: VaultChanges) {
        if let Some(ltw) = ch.ltw {
            self.ltw = ltw;
        }
        for (k, v) in ch.rows {
            match v {
                Some(v) => self.rows.insert(k, v),
                None => self.rows.remove(&k),
            };
        }
    }

    fn image(&self) -> VaultImage {
        VaultImage {
            id: ID,
            ltw: self.ltw.clone(),
            rows: self
                .rows
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    fn open(&self) -> Wallet {
        Wallet::open_vault(self.image(), NET, opts()).unwrap()
    }

    fn unlock(&self) -> Result<Wallet, WalletError> {
        let mut w = Wallet::open_vault(self.image(), NET, opts())?;
        w.unlock(PW, None)?;
        Ok(w)
    }
}

/// A new vault with a labelled receive address and one block paying it, written to `idb`.
fn funded(idb: &mut Idb) -> Wallet {
    let mut w = Wallet::create_vault(ID, NET, PW, &mnemonic(), "", 0, opts(), false).unwrap();
    let a = w.receive_address().unwrap();
    w.set_label(&a.to_string(), LABEL).unwrap();
    let params = ltr_consensus::params(NET);
    let genesis = &params.genesis;
    w.apply_block(0, genesis.header.hash(), genesis).unwrap();
    let b1 = build_block(
        params,
        &genesis.header,
        1,
        genesis.header.time + 60,
        &a.lock(),
        Amount::ZERO,
        vec![],
    );
    w.apply_block(1, b1.header.hash(), &b1).unwrap();
    idb.apply(w.take_vault_changes());
    w
}

/// The id of the epoch row: the one sealed row that two commits touching different rows both
/// rewrite. Makes two receive addresses with a label each, writing everything to `idb`.
fn epoch_id(w: &mut Wallet, idb: &mut Idb) -> Vec<u8> {
    let mut sets = Vec::new();
    for label in ["first", "second"] {
        let a = w.new_address(KeyChain::Receive).unwrap();
        idb.apply(w.take_vault_changes());
        w.set_label(&a.to_string(), label).unwrap();
        let ch = w.take_vault_changes();
        sets.push(written(&ch));
        idb.apply(ch);
    }
    let common: Vec<_> = sets[0]
        .iter()
        .filter(|k| sets[1].contains(k))
        .cloned()
        .collect();
    assert_eq!(common.len(), 1, "one row is in every commit: {common:?}");
    common.into_iter().next().unwrap()
}

/// The sealed rows a change writes.
fn written(ch: &VaultChanges) -> Vec<Vec<u8>> {
    ch.rows
        .iter()
        .filter(|(k, v)| k.len() == 32 && v.is_some())
        .map(|(k, _)| k.clone())
        .collect()
}

fn refused_as_inconsistent(idb: &Idb, what: &str) {
    match idb.unlock() {
        Err(WalletError::Inconsistent(_)) => {}
        Err(e) => panic!("{what}: refused, but as {e:?}"),
        Ok(_) => panic!("{what}: opened"),
    }
}

#[test]
fn a_vault_round_trips_through_its_rows() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    let mut w = funded(&mut idb);
    assert!(!idb.ltw.is_empty(), "the wallet file is written at create");
    let before = (
        w.receive_addresses(),
        w.labels().clone(),
        w.balances(),
        w.synced_height(),
        w.vault_epoch(),
    );
    let mut back = idb.open();
    assert!(back.is_locked());
    assert!(
        !back.db_contents_in_memory(),
        "nothing readable before the password"
    );
    back.unlock(PW, None).unwrap();
    assert_eq!(
        (
            back.receive_addresses(),
            back.labels().clone(),
            back.balances(),
            back.synced_height(),
            back.vault_epoch(),
        ),
        before
    );
    assert!(back.balances().total() > Amount::ZERO);
    // Further changes land in the next commit's rows.
    let a = w.new_address(KeyChain::Receive).unwrap();
    w.set_label(&a.to_string(), "second").unwrap();
    idb.apply(w.take_vault_changes());
    assert_eq!(
        idb.unlock()
            .unwrap()
            .labels()
            .get(&a.to_string())
            .map(String::as_str),
        Some("second")
    );
}

#[test]
fn a_wrong_password_leaves_the_vault_sealed() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    drop(funded(&mut idb));
    let mut w = idb.open();
    assert!(matches!(
        w.unlock("not the password", None),
        Err(WalletError::Decrypt)
    ));
    assert!(w.is_locked());
    assert!(!w.db_contents_in_memory());
    assert!(w.labels().is_empty());
    assert!(
        w.take_vault_changes().is_empty(),
        "a refused unlock writes nothing"
    );
}

#[test]
fn locking_forgets_everything_read_from_the_rows() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    drop(funded(&mut idb));
    let mut w = idb.unlock().unwrap();
    assert!(w.db_contents_in_memory());
    w.lock();
    assert!(!w.db_contents_in_memory());
    assert!(w.labels().is_empty());
    assert_eq!(w.balances().total(), Amount::ZERO);
    // And it opens again with the password.
    w.unlock(PW, None).unwrap();
    assert_eq!(w.labels().len(), 1);
}

#[test]
fn only_four_records_are_plain() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    let w = funded(&mut idb);
    let address = w.receive_addresses()[0].address.to_string();
    let plain: Vec<String> = idb
        .rows
        .keys()
        .filter(|k| k.len() != 32)
        .map(|k| String::from_utf8(k.clone()).unwrap())
        .collect();
    assert_eq!(
        plain,
        [
            "plain/dbcrypt",
            "plain/kind",
            "plain/network",
            "plain/version"
        ]
    );
    let all: Vec<u8> = idb.rows.values().flatten().copied().collect();
    for secret in [LABEL.as_bytes(), address.as_bytes()] {
        assert!(
            !all.windows(secret.len()).any(|x| x == secret),
            "a row holds {} in plaintext",
            String::from_utf8_lossy(secret)
        );
    }
}

#[test]
fn a_password_change_rewrites_only_the_wallet_file() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    let mut w = funded(&mut idb);
    w.change_password(PW, "a new password").unwrap();
    let ch = w.take_vault_changes();
    assert!(ch.ltw.is_some());
    assert!(
        ch.rows.is_empty(),
        "the rows' key is in the wallet file: no row changes"
    );
    idb.apply(ch);
    let mut back = idb.open();
    assert!(matches!(back.unlock(PW, None), Err(WalletError::Decrypt)));
    back.unlock("a new password", None).unwrap();
    assert_eq!(back.labels().len(), 1);
}

#[test]
fn rows_of_another_wallet_file_are_refused() {
    // covers: [WAL-14]
    // Two vaults under the same password: the rows' key comes from the wallet file, so one
    // vault's file does not open the other's rows.
    let (mut a, mut b) = (Idb::default(), Idb::default());
    drop(funded(&mut a));
    drop(funded(&mut b));
    a.ltw = b.ltw.clone();
    match a.unlock() {
        Err(WalletError::Tampered(_)) => {}
        other => panic!("expected Tampered, got {:?}", other.err()),
    }
}

#[test]
fn another_network_is_refused() {
    let mut idb = Idb::default();
    drop(funded(&mut idb));
    assert!(matches!(
        Wallet::open_vault(idb.image(), Network::Devnet, opts()),
        Err(WalletError::WrongNetwork { .. })
    ));
}

#[test]
fn an_older_copy_of_a_row_is_refused() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    let mut w = funded(&mut idb);
    let epoch = epoch_id(&mut w, &mut idb);
    let address = w.receive_addresses()[0].address.to_string();
    w.set_label(&address, "one").unwrap();
    let first = w.take_vault_changes();
    let (id, old) = first
        .rows
        .iter()
        .find(|(k, v)| k.len() == 32 && *k != epoch && v.is_some())
        .map(|(k, v)| (k.clone(), v.clone().unwrap()))
        .unwrap();
    idb.apply(first);
    w.set_label(&address, "two").unwrap();
    idb.apply(w.take_vault_changes());
    assert!(idb.unlock().is_ok());
    let mut rolled = idb.clone();
    rolled.rows.insert(id, old);
    refused_as_inconsistent(&rolled, "an older row");
}

#[test]
fn a_deleted_row_is_refused() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    let mut w = funded(&mut idb);
    let epoch = epoch_id(&mut w, &mut idb);
    assert!(idb.unlock().is_ok());
    for victim in idb.rows.keys().filter(|k| k.len() == 32).cloned() {
        let mut cut = idb.clone();
        cut.rows.remove(&victim);
        let what = if victim == epoch {
            "a deleted epoch row"
        } else {
            "a deleted row"
        };
        refused_as_inconsistent(&cut, what);
    }
}

#[test]
fn an_injected_row_is_refused() {
    // covers: [WAL-14]
    // A label set, then cleared: the cleared row, written back, is a genuine sealed row of this
    // vault that is not part of its current state.
    let mut idb = Idb::default();
    let mut w = funded(&mut idb);
    let epoch = epoch_id(&mut w, &mut idb);
    let a = w.new_address(KeyChain::Receive).unwrap();
    idb.apply(w.take_vault_changes());
    w.set_label(&a.to_string(), "temporary").unwrap();
    let set = w.take_vault_changes();
    let (id, row) = set
        .rows
        .iter()
        .find(|(k, v)| k.len() == 32 && *k != epoch && v.is_some())
        .map(|(k, v)| (k.clone(), v.clone().unwrap()))
        .unwrap();
    idb.apply(set);
    w.set_label(&a.to_string(), "").unwrap();
    let cleared = w.take_vault_changes();
    assert!(
        cleared.rows.iter().any(|(k, v)| *k == id && v.is_none()),
        "clearing the label deletes its row"
    );
    idb.apply(cleared);
    assert!(idb.unlock().is_ok());
    let mut injected = idb.clone();
    injected.rows.insert(id, row);
    refused_as_inconsistent(&injected, "an injected row");
}

#[test]
fn an_older_epoch_row_is_refused() {
    // covers: [WAL-14]
    let mut idb = Idb::default();
    let mut w = funded(&mut idb);
    let epoch = epoch_id(&mut w, &mut idb);
    let older = idb.rows[&epoch].clone();
    let address = w.receive_addresses()[0].address.to_string();
    w.set_label(&address, "changed").unwrap();
    idb.apply(w.take_vault_changes());
    assert_ne!(idb.rows[&epoch], older);
    let mut swapped = idb.clone();
    swapped.rows.insert(epoch, older);
    refused_as_inconsistent(&swapped, "an older epoch row");
}
