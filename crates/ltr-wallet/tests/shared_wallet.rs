//! What a shared-wallet screen needs from the library ([WAL-7]): a device's own cosigner keys
//! before its shared wallet exists, a setup's fingerprint before anything is written, a cosigner's
//! wallet that exports its own later batches, the setup as a backup, and key bundles as frames.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::sync::Mutex;

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{BlockHash, Network, Transaction, Txid};
use ltr_wallet::cosigner::{
    COSIGNER_KEYS_FILE, COSIGNER_STATE_FILE, CosignerKeysState, cosigner_keys_exist,
    cosigner_keys_state, create_cosigner_keys, keys_file_id, multisig_keys, open_cosigner_keys,
    open_keys_file, record_cosigner_words_checked, remove_cosigner_keys, set_cosigner_keys_aside,
};
use ltr_wallet::file::KdfParams;
use ltr_wallet::multisig::bundle_key_id;
use ltr_wallet::wallet::MultisigWords;
use ltr_wallet::watchframes::{
    keys_from_multisig_frames, keys_from_watch_frames, multisig_frames, watch_frames,
};
use ltr_wallet::{
    ChainSource, KeyChain, Mnemonic, MultisigSetup, Wallet, WalletError, WalletKind, WalletOptions,
    WatchKey, sync,
};

const NET: Network = Network::Regtest;
const PW: &str = "test password";

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

fn mnemonic(b: u8) -> Mnemonic {
    Mnemonic::from_entropy(&[b; 32])
}

/// Cosigner `b`'s keys `start..start + count` on each chain.
fn bundle(b: u8, start: u32, count: u32) -> Vec<WatchKey> {
    multisig_keys(&mnemonic(b).to_seed(""), NET, start, count)
}

fn coordinator(dir: &Path, bundles: &[Vec<WatchKey>]) -> Wallet {
    Wallet::create_multisig(dir, NET, 2, bundles, None, 0, opts()).unwrap()
}

/// A new shared wallet whose first scan has ended with nothing found: until then it hands out no
/// address.
fn scanned(mut w: Wallet) -> Wallet {
    assert!(w.rescanning(), "a new shared wallet scans first");
    assert!(w.new_address(KeyChain::Receive).is_err());
    assert!(w.finish_rescan().unwrap());
    w
}

#[test]
fn a_device_makes_its_cosigner_keys_before_the_shared_wallet() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("device");
    let words = mnemonic(41);
    assert!(!cosigner_keys_exist(&dir));
    create_cosigner_keys(&dir, NET, PW, &words, "", 30, KdfParams::INSECURE_TEST).unwrap();
    assert!(cosigner_keys_exist(&dir));
    assert!(dir.join(COSIGNER_KEYS_FILE).exists());
    // Never a second set over the first: its bundle may already be with the other cosigners.
    assert!(matches!(
        create_cosigner_keys(
            &dir,
            NET,
            PW,
            &mnemonic(42),
            "",
            30,
            KdfParams::INSECURE_TEST
        ),
        Err(WalletError::AlreadyExists(_))
    ));
    // A short password is refused, as for any wallet.
    let other = tmp.path().join("other");
    assert!(
        create_cosigner_keys(
            &other,
            NET,
            "short",
            &words,
            "",
            30,
            KdfParams::INSECURE_TEST
        )
        .is_err()
    );
    assert!(!cosigner_keys_exist(&other));

    // The password opens them; a wrong one does not; another network's reader refuses them.
    assert!(matches!(
        open_cosigner_keys(&dir, NET, "wrong password"),
        Err(WalletError::Decrypt)
    ));
    assert!(open_cosigner_keys(&dir, Network::Main, PW).is_err());
    let (m, passphrase) = open_cosigner_keys(&dir, NET, PW).unwrap();
    assert_eq!(m.phrase(), words.phrase());
    assert_eq!(passphrase.as_str(), "");

    // The bundle is what an HD wallet of the same words exports as its multisig keys.
    let mut hd = Wallet::create(&tmp.path().join("hd"), NET, PW, &words, "", 0, opts()).unwrap();
    let own = multisig_keys(&m.to_seed(""), NET, 0, 30);
    assert_eq!(own, hd.export_multisig_keys(0, 30).unwrap());
    assert_eq!(own.len(), 60);

    // The setup made from the device's own bundle and two others: the device signs as its slot.
    let bundles = vec![bundle(40, 0, 30), own.clone(), bundle(43, 0, 30)];
    let w = Wallet::create_multisig_as(
        &dir,
        NET,
        2,
        &bundles,
        Some((PW, &m, "")),
        0,
        opts(),
        MultisigWords::Own {
            unchecked: false,
            file: keys_file_id(&dir).unwrap(),
        },
    )
    .unwrap();
    assert_eq!(w.own_slot(), Some(1));
    // The keys file stays until the caller removes it once the wallet is made.
    assert!(cosigner_keys_exist(&dir));
    remove_cosigner_keys(&dir).unwrap();
    assert!(!cosigner_keys_exist(&dir));
    assert!(!dir.join(COSIGNER_STATE_FILE).exists());
    assert!(
        !w.unchecked_since_create(),
        "words checked before: no record"
    );

    // Key ids: the same for a bundle and its place in the setup, different per cosigner.
    let setup = w.multisig().unwrap();
    let ids = setup.key_ids();
    assert_eq!(ids.len(), 3);
    assert_eq!(Some(ids[1].clone()), bundle_key_id(&own));
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert_eq!(ids[1].len(), 40);
}

#[test]
fn setups_that_differ_only_in_later_keys_have_other_ids() {
    // covers: [WAL-7]
    // The same keys at index 0 for every cosigner, so the same first address; from index 1 on,
    // cosigner 1's keys are other keys.
    let n = 5;
    let mixed: Vec<WatchKey> = bundle(62, 0, n)
        .into_iter()
        .zip(bundle(64, 0, n))
        .map(|(own, other)| {
            if own.path.unwrap().index == 0 {
                own
            } else {
                other
            }
        })
        .collect();
    let setup = |second: &[WatchKey]| {
        MultisigSetup::new(
            2,
            &[bundle(61, 0, n), second.to_vec(), bundle(63, 0, n)],
            NET,
        )
        .unwrap()
    };
    let (a, b) = (setup(&bundle(62, 0, n)), setup(&mixed));
    assert_eq!(
        a.policy(KeyChain::Receive, 0),
        b.policy(KeyChain::Receive, 0),
        "the first address is the same"
    );
    assert_ne!(
        a.policy(KeyChain::Receive, 1),
        b.policy(KeyChain::Receive, 1)
    );
    assert_ne!(a.id(), b.id());
    assert_eq!(a.id().len(), 40);
    assert_ne!(a.key_ids()[1], b.key_ids()[1], "the cosigner's key id too");
    assert_eq!(a.key_ids()[0], b.key_ids()[0]);
    assert_eq!(a.key_ids()[2], b.key_ids()[2]);
}

/// The reason of a refusal.
fn reason<T>(r: Result<T, WalletError>) -> String {
    match r {
        Err(WalletError::Reasoned { reason, .. }) => reason.to_owned(),
        Err(e) => panic!("refused without a reason: {e}"),
        Ok(_) => panic!("not refused"),
    }
}

#[test]
fn no_other_wallet_is_made_where_cosigner_keys_wait() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("device");
    let (own, other) = (mnemonic(71), mnemonic(72));
    create_cosigner_keys(&dir, NET, PW, &own, "", 25, KdfParams::INSECURE_TEST).unwrap();
    let bundles = vec![bundle(71, 0, 25), bundle(72, 0, 25), bundle(73, 0, 25)];
    let refused = "multisig_keys_exist";
    assert_eq!(
        reason(Wallet::create(&dir, NET, PW, &other, "", 0, opts())),
        refused
    );
    assert_eq!(
        reason(Wallet::create_unchecked(
            &dir,
            NET,
            PW,
            &other,
            "",
            0,
            opts()
        )),
        refused
    );
    assert_eq!(
        reason(Wallet::create_restored(
            &dir,
            NET,
            PW,
            &other,
            "",
            0,
            opts()
        )),
        refused
    );
    assert_eq!(
        reason(Wallet::create_watch_only(&dir, NET, &bundles[0], 0)),
        refused
    );
    let signer = Some((PW, &other, ""));
    assert_eq!(
        reason(Wallet::create_multisig(
            &dir,
            NET,
            2,
            &bundles,
            signer,
            0,
            opts()
        )),
        refused
    );
    assert_eq!(
        reason(Wallet::create_multisig(
            &dir,
            NET,
            2,
            &bundles,
            None,
            0,
            opts()
        )),
        refused
    );
    assert!(!Wallet::exists(&dir), "nothing was written");
    let (kept, _) = open_cosigner_keys(&dir, NET, PW).unwrap();
    assert_eq!(kept.phrase(), own.phrase(), "the keys still wait");

    // Set aside, they are kept under another name and any wallet can be made.
    let aside = set_cosigner_keys_aside(&dir).unwrap().unwrap();
    assert!(!cosigner_keys_exist(&dir));
    assert_eq!(cosigner_keys_state(&dir), None);
    assert_eq!(set_cosigner_keys_aside(&dir).unwrap(), None);
    // A second set at the same second gets a name of its own.
    create_cosigner_keys(&dir, NET, PW, &other, "", 25, KdfParams::INSECURE_TEST).unwrap();
    let second = set_cosigner_keys_aside(&dir).unwrap().unwrap();
    assert_ne!(aside, second);
    drop(Wallet::create(&dir, NET, PW, &other, "", 0, opts()).unwrap());
    // Their file is what it was: put back where they are looked for, they open with the password.
    let back = tmp.path().join("back");
    std::fs::create_dir(&back).unwrap();
    std::fs::copy(&aside, back.join(COSIGNER_KEYS_FILE)).unwrap();
    assert_eq!(
        open_cosigner_keys(&back, NET, PW).unwrap().0.phrase(),
        own.phrase()
    );
    // Without the record of their size and check: the default size, and the words are unchecked.
    assert_eq!(
        cosigner_keys_state(&back),
        Some(CosignerKeysState {
            count: 1000,
            unchecked: true
        })
    );
    // The record is beside the file, under its name: put back too, they wait as they did.
    std::fs::copy(aside.with_extension("json"), back.join(COSIGNER_STATE_FILE)).unwrap();
    let as_made = Some(CosignerKeysState {
        count: 25,
        unchecked: true,
    });
    assert_eq!(cosigner_keys_state(&back), as_made);
}

#[test]
fn waiting_keys_remember_their_size_and_whether_their_words_were_checked() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("device");
    assert_eq!(cosigner_keys_state(&dir), None);
    create_cosigner_keys(
        &dir,
        NET,
        PW,
        &mnemonic(74),
        "",
        250,
        KdfParams::INSECURE_TEST,
    )
    .unwrap();
    let state = |unchecked| {
        Some(CosignerKeysState {
            count: 250,
            unchecked,
        })
    };
    assert_eq!(cosigner_keys_state(&dir), state(true));
    record_cosigner_words_checked(&dir).unwrap();
    assert_eq!(cosigner_keys_state(&dir), state(false));
    // Set aside and put back, both files: the same.
    let aside = set_cosigner_keys_aside(&dir).unwrap().unwrap();
    assert!(!dir.join(COSIGNER_STATE_FILE).exists());
    std::fs::rename(&aside, dir.join(COSIGNER_KEYS_FILE)).unwrap();
    std::fs::rename(aside.with_extension("json"), dir.join(COSIGNER_STATE_FILE)).unwrap();
    assert_eq!(cosigner_keys_state(&dir), state(false));
}

#[test]
fn a_restored_shared_wallet_hands_out_no_address_before_its_scan() {
    // covers: [WAL-7], [WAL-8]
    let tmp = tempfile::tempdir().unwrap();
    let words = mnemonic(75);
    let bundles = vec![bundle(75, 0, 25), bundle(76, 0, 25), bundle(77, 0, 25)];
    let dir = tmp.path().join("w");
    let mut w = Wallet::create_multisig_as(
        &dir,
        NET,
        2,
        &bundles,
        Some((PW, &words, "")),
        0,
        opts(),
        MultisigWords::Restored,
    )
    .unwrap();
    assert!(w.restore_scanning());
    assert!(!w.unchecked_since_create());
    assert!(w.new_address(KeyChain::Receive).is_err());
    assert!(w.receive_address().is_err());
    drop(w);
    let mut w = Wallet::open(&dir, NET, opts()).unwrap();
    assert!(w.restore_scanning(), "kept across a restart");
    // The scan done, with nothing found: from the end of the window an earlier device of the same
    // wallet may have handed out.
    assert!(w.finish_restore_scan().unwrap());
    assert_eq!(w.pre_restore_receive_end(), Some(19));
    let first = w.new_address(KeyChain::Receive).unwrap();
    let mut coord = scanned(coordinator(&tmp.path().join("coord"), &bundles));
    let all: Vec<_> = (0..20)
        .map(|_| coord.new_address(KeyChain::Receive).unwrap())
        .collect();
    assert_eq!(first, all[19]);
}

#[test]
fn a_shared_wallet_without_addresses_asks_for_every_cosigner_s_next_keys() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(84, 0, 2), bundle(85, 0, 2)];
    let mut w = scanned(coordinator(&tmp.path().join("w"), &bundles));
    for _ in 0..2 {
        w.new_address(KeyChain::Receive).unwrap();
    }
    assert_eq!(
        reason(w.new_address(KeyChain::Receive)),
        "shared_keys_used_up"
    );
}

#[test]
fn every_device_counts_its_own_addresses_and_none_makes_an_invoice() {
    // covers: [WAL-7], [WAL-8]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(78, 0, 25), bundle(79, 0, 25)];
    let device = |name: &str, b: u8| {
        let words = mnemonic(b);
        let signer = Some((PW, &words, ""));
        let dir = tmp.path().join(name);
        scanned(Wallet::create_multisig(&dir, NET, 2, &bundles, signer, 0, opts()).unwrap())
    };
    let (mut a, mut b) = (device("a", 78), device("b", 79));
    // What the Receive page says: two devices hand out the same next address, of either chain.
    for chain in KeyChain::ALL {
        assert_eq!(a.new_address(chain).unwrap(), b.new_address(chain).unwrap());
    }
    // So no address of a shared wallet is one invoice's alone, whoever the wallet belongs to.
    let amount = ltr_primitives::Amount::from_units(ltr_primitives::COIN);
    let now = ltr_wallet::wallet::now();
    let before = a.info().next_index;
    assert_eq!(
        reason(a.create_invoice(amount, Some("order 1"), None, None, now)),
        "invoice_shared_wallet"
    );
    assert_eq!(a.info().next_index, before, "no address was handed out");
    let mut coord = coordinator(&tmp.path().join("coord"), &bundles);
    assert_eq!(
        reason(coord.create_invoice(amount, None, None, None, now)),
        "invoice_shared_wallet"
    );
}

/// A restored shared wallet watches every address its setup holds, however many were handed out: no
/// wider rescan is ever named for it, as it is for a wallet whose restore looks past the last payment
/// it has found.
#[test]
fn a_shared_wallet_needs_no_wider_rescan_after_a_restore() {
    // covers: [WAL-5] [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = [bundle(1, 0, 110), bundle(2, 0, 110)];
    let mut w = scanned(coordinator(&tmp.path().join("w"), &bundles));
    for _ in 0..105 {
        w.new_address(KeyChain::Receive).unwrap();
    }
    assert!(w.restore_gap_needed() > WalletOptions::default().lookahead);
    assert_eq!(w.restore_gap(), None);
}

#[test]
fn a_cosigner_wallet_made_from_new_words_keeps_the_unchecked_record() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let words = mnemonic(51);
    let bundles = vec![bundle(51, 0, 25), bundle(52, 0, 25), bundle(53, 0, 25)];
    let w = Wallet::create_multisig_as(
        &tmp.path().join("w"),
        NET,
        2,
        &bundles,
        Some((PW, &words, "")),
        0,
        opts(),
        MultisigWords::Own {
            unchecked: true,
            file: None,
        },
    )
    .unwrap();
    assert_eq!(w.own_slot(), Some(0));
    assert!(w.unchecked_since_create());
    let (shown, _) = w.reveal_mnemonic(PW).unwrap();
    assert_eq!(shown.phrase(), words.phrase());
    drop(w);
    let w = Wallet::open(&tmp.path().join("w"), NET, opts()).unwrap();
    assert!(w.unchecked_since_create(), "kept across a restart");
}

#[test]
fn a_cosigner_wallet_exports_its_own_next_batch_and_a_coordinator_cannot() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25), bundle(63, 0, 25)];
    let m = mnemonic(62);
    let mut w = Wallet::create_multisig(
        &tmp.path().join("w"),
        NET,
        2,
        &bundles,
        Some((PW, &m, "")),
        0,
        opts(),
    )
    .unwrap();
    assert_eq!(w.kind(), WalletKind::Multisig);
    w.lock();
    assert!(matches!(
        w.export_multisig_keys(25, 10),
        Err(WalletError::Locked)
    ));
    w.unlock(PW, None).unwrap();
    assert_eq!(w.export_multisig_keys(25, 10).unwrap(), bundle(62, 25, 10));
    let mut coord = coordinator(&tmp.path().join("coord"), &bundles);
    assert!(coord.export_multisig_keys(25, 10).is_err());
}

#[test]
fn an_extension_is_previewed_with_its_new_fingerprint_before_it_is_written() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(71, 0, 25), bundle(72, 0, 25), bundle(73, 0, 25)];
    let mut coord = coordinator(&tmp.path().join("coord"), &bundles);
    let before = coord.multisig().unwrap().id();
    let later = vec![bundle(71, 25, 20), bundle(72, 25, 20), bundle(73, 25, 20)];
    let preview = coord.preview_multisig_keys(&later).unwrap();
    assert_ne!(preview.id(), before, "every batch is in the fingerprint");
    assert_eq!(preview.available(KeyChain::Receive), 45);
    assert_eq!(coord.multisig().unwrap().id(), before, "nothing written");
    assert_eq!(coord.import_multisig_keys(&later).unwrap(), 120);
    assert_eq!(coord.multisig().unwrap().id(), preview.id());

    // Other keys in one cosigner's place give another fingerprint than the other devices compute.
    let mut coord2 = coordinator(&tmp.path().join("coord2"), &bundles);
    let changed = vec![bundle(71, 25, 20), bundle(79, 25, 20), bundle(73, 25, 20)];
    assert_ne!(
        coord2.preview_multisig_keys(&changed).unwrap().id(),
        preview.id()
    );

    // A cosigner's wallet previews only unlocked: it checks its own keys in the batch.
    let m = mnemonic(73);
    let mut carol = Wallet::create_multisig(
        &tmp.path().join("carol"),
        NET,
        2,
        &bundles,
        Some((PW, &m, "")),
        0,
        opts(),
    )
    .unwrap();
    carol.lock();
    assert!(matches!(
        carol.preview_multisig_keys(&later),
        Err(WalletError::Locked)
    ));
    assert!(matches!(
        carol.import_multisig_keys(&later),
        Err(WalletError::Locked)
    ));
    carol.unlock(PW, None).unwrap();
    assert_eq!(
        carol.preview_multisig_keys(&later).unwrap().id(),
        preview.id()
    );
    let not_hers = vec![bundle(71, 25, 20), bundle(72, 25, 20), bundle(78, 25, 20)];
    assert!(carol.preview_multisig_keys(&not_hers).is_err());
}

#[test]
fn the_setup_backup_rebuilds_the_same_setup() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(81, 0, 25), bundle(82, 0, 25), bundle(83, 0, 25)];
    let coord = coordinator(&tmp.path().join("coord"), &bundles);
    let setup = coord.multisig().unwrap();
    let again: Vec<Vec<WatchKey>> = (0..setup.n())
        .map(|slot| setup.bundle(slot, NET).unwrap())
        .collect();
    assert_eq!(again[1], bundles[1]);
    let rebuilt = MultisigSetup::new(setup.threshold, &again, NET).unwrap();
    assert_eq!(rebuilt.id(), setup.id());
    assert!(setup.bundle(3, NET).is_none());
}

#[test]
fn multisig_bundles_travel_as_frames_apart_from_watch_only_exports() {
    // covers: [WAL-7], [WAL-10]
    let keys = bundle(91, 0, 3);
    let frames = multisig_frames(NET, &keys, 1_000).unwrap();
    assert!(frames.iter().all(|f| f.starts_with("LTRW/")));
    let read = keys_from_multisig_frames(frames.iter().map(String::as_str), NET).unwrap();
    assert_eq!(read, keys);
    // A watch-only reader refuses multisig keys, and the multisig reader single-key ones.
    assert!(keys_from_watch_frames(frames.iter().map(String::as_str), NET).is_err());
    let single: Vec<WatchKey> = keys
        .iter()
        .map(|k| WatchKey {
            path: k.path.map(|p| ltr_wallet::KeyPath { account: 0, ..p }),
            public_key: k.public_key.clone(),
        })
        .collect();
    let single_frames = watch_frames(NET, &single, 1_000).unwrap();
    assert!(keys_from_multisig_frames(single_frames.iter().map(String::as_str), NET).is_err());
    assert!(multisig_frames(NET, &single, 1_000).is_err());
    assert!(watch_frames(NET, &keys, 1_000).is_err());
}

/// Cosigner `b`'s wallet of a 2-of-n setup, made from its own waiting keys (which stay: the caller
/// removes them).
fn made_from_waiting(dir: &Path, b: u8, bundles: &[Vec<WatchKey>], o: WalletOptions) -> Wallet {
    Wallet::create_multisig_as(
        dir,
        NET,
        2,
        bundles,
        Some((PW, &mnemonic(b), "")),
        0,
        o,
        MultisigWords::Own {
            unchecked: false,
            file: keys_file_id(dir).unwrap(),
        },
    )
    .unwrap()
}

fn cosigner(dir: &Path, b: u8, bundles: &[Vec<WatchKey>]) -> Wallet {
    let m = mnemonic(b);
    Wallet::create_multisig(dir, NET, 2, bundles, Some((PW, &m, "")), 0, opts()).unwrap()
}

/// The files of a wallet directory but for its locks.
fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.contains("lock"))
        .collect();
    v.sort();
    v
}

#[test]
fn every_address_of_the_setup_is_watched() {
    // covers: [WAL-7] (one device hands out more unpaid addresses than the lookahead)
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(61, 0, 60), bundle(62, 0, 60)];
    let mut a = scanned(cosigner(&tmp.path().join("a"), 61, &bundles));
    let mut b = scanned(cosigner(&tmp.path().join("b"), 62, &bundles));
    let mut last = b.new_address(KeyChain::Receive).unwrap();
    for _ in 1..60 {
        last = b.new_address(KeyChain::Receive).unwrap();
    }
    assert!(a.is_mine_address(&last), "the other device knows it too");
    assert_eq!(a.info().pool, [60, 60]);
    assert_eq!(a.keys_left(), [60, 60]);
    assert_eq!(b.keys_left(), [0, 60]);
    assert_eq!(
        reason(b.new_address(KeyChain::Receive)),
        "shared_keys_used_up"
    );
}

struct Src<'a>(&'a Node);

impl ChainSource for Src<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.0.state().chain.height())
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Ok(self.0.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        let block = self.0.state().chain.read_block(hash);
        block
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing".into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(Vec::new())
    }
    fn mempool_tx(&self, _: &Txid) -> Result<Option<Transaction>, String> {
        Ok(None)
    }
}

/// One device adds the next batch and hands out an address of it, which is paid; the other adds the
/// batch later: it scans again, finds the payment, and only then hands out an address.
#[test]
fn a_batch_added_late_finds_what_its_addresses_were_paid_before() {
    // covers: [WAL-7], [WAL-5]
    let tmp = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(tmp.path().join("node"), NET)).unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let later = vec![bundle(61, 25, 25), bundle(62, 25, 25)];
    let first = Mutex::new(cosigner(&tmp.path().join("a"), 61, &bundles));
    let dir = tmp.path().join("b");
    let second = Mutex::new(cosigner(&dir, 62, &bundles));
    // Added before the first scan: that scan looks for the batch's addresses too.
    let mut fresh = cosigner(&tmp.path().join("c"), 62, &bundles);
    fresh.import_multisig_keys(&later).unwrap();
    assert!(fresh.rescanning());
    let fresh = Mutex::new(fresh);

    let far = {
        let mut a = first.lock().unwrap();
        a.import_multisig_keys(&later).unwrap();
        a.addresses(KeyChain::Receive, 40, 1).unwrap()[0].1
    };
    node.generate(3, &far.lock(), 1_000_000).unwrap();
    for w in [&first, &second, &fresh] {
        sync(w, &Src(&node)).unwrap();
        assert!(!w.lock().unwrap().rescanning(), "one sync ends the scan");
    }
    let total = |w: &Mutex<Wallet>| w.lock().unwrap().balances().total();
    assert!(total(&first).units() > 0);
    assert_eq!(total(&fresh), total(&first));
    assert_eq!(total(&second).units(), 0, "its setup has no such address");

    {
        let mut b = second.lock().unwrap();
        assert_eq!(b.import_multisig_keys(&later).unwrap(), 100);
        assert!(b.rescanning(), "the blocks it scanned are scanned again");
        assert!(b.new_address(KeyChain::Receive).is_err());
        // The same batch again adds nothing, and nothing is scanned again for it.
        assert_eq!(b.import_multisig_keys(&later).unwrap(), 0);
    }
    // A restart in between does not end the scan.
    drop(second);
    let second = Mutex::new(Wallet::open(&dir, NET, opts()).unwrap());
    assert!(second.lock().unwrap().rescanning());
    sync(&second, &Src(&node)).unwrap();
    assert_eq!(total(&second), total(&first));
    let next = |w: &Mutex<Wallet>| w.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let address = next(&first);
    assert_eq!(next(&second), address);
    assert_eq!(next(&fresh), address);
    second.lock().unwrap().unlock(PW, None).unwrap();
    second.lock().unwrap().import_multisig_keys(&later).unwrap();
    assert!(!second.lock().unwrap().rescanning());
}

/// [`Src`], and what happens once while the node answers for its mempool, as a sync ends.
struct AsItEnds<'a, F: FnOnce()>(Src<'a>, std::cell::RefCell<Option<F>>);

impl<F: FnOnce()> ChainSource for AsItEnds<'_, F> {
    fn tip_height(&self) -> Result<u32, String> {
        self.0.tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        self.0.block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        self.0.block(hash)
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        if let Some(happens) = self.1.take() {
            happens();
        }
        self.0.mempool_txids()
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        self.0.mempool_tx(txid)
    }
}

/// A batch added while a sync is ending is looked for by that sync: it does not take the scan for
/// done, and the wallet hands out no address that another device's payer has used.
#[test]
fn a_batch_added_as_a_sync_ends_is_scanned_before_an_address() {
    // covers: [WAL-7], [WAL-5]
    let tmp = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(tmp.path().join("node"), NET)).unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let later = vec![bundle(61, 25, 25), bundle(62, 25, 25)];
    let first = Mutex::new(cosigner(&tmp.path().join("a"), 61, &bundles));
    let second = Mutex::new(cosigner(&tmp.path().join("b"), 62, &bundles));
    first.lock().unwrap().import_multisig_keys(&later).unwrap();
    // Every address of the first batch is paid, and the first one of the next.
    let all = {
        let mut a = first.lock().unwrap();
        a.addresses(KeyChain::Receive, 0, 27).unwrap()
    };
    for (_, address) in &all[..26] {
        node.generate(1, &address.lock(), 1_000_000).unwrap();
    }
    sync(&first, &Src(&node)).unwrap();
    sync(&second, &Src(&node)).unwrap();
    let total = |w: &Mutex<Wallet>| w.lock().unwrap().balances().total();
    assert!(total(&second) < total(&first), "one payment is not its yet");

    let add = || {
        let mut b = second.lock().unwrap();
        assert_eq!(b.import_multisig_keys(&later).unwrap(), 100);
        assert!(b.rescanning());
    };
    let src = AsItEnds(Src(&node), Some(add).into());
    sync(&second, &src).unwrap();
    assert_eq!(total(&second), total(&first));
    let mut b = second.lock().unwrap();
    assert!(!b.rescanning());
    assert_eq!(b.synced_height(), first.lock().unwrap().synced_height());
    assert_eq!(b.new_address(KeyChain::Receive).unwrap(), all[26].1);
}

/// A cosigner's device made after the shared wallet was paid already, on an address another device
/// gave out: its first scan finds the payment, and it hands out the next address, not the paid one.
#[test]
fn a_device_made_after_the_first_payment_sees_it_before_it_hands_out_an_address() {
    // covers: [WAL-7], [WAL-5]
    let tmp = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(tmp.path().join("node"), NET)).unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let elsewhere = coordinator(
        &tmp.path().join("other"),
        &[bundle(63, 0, 1), bundle(64, 0, 1)],
    )
    .addresses(KeyChain::Receive, 0, 1)
    .unwrap()[0]
        .1;
    node.generate(1, &elsewhere.lock(), 1_000_000).unwrap();
    let first = Mutex::new(cosigner(&tmp.path().join("a"), 61, &bundles));
    sync(&first, &Src(&node)).unwrap();
    let current = |w: &Mutex<Wallet>| w.lock().unwrap().receive_address();
    let paid = current(&first).unwrap();
    node.generate(1, &paid.lock(), 1_000_000).unwrap();
    sync(&first, &Src(&node)).unwrap();

    let second = Mutex::new(cosigner(&tmp.path().join("b"), 62, &bundles));
    {
        let mut w = second.lock().unwrap();
        assert!(w.is_mine_address(&paid));
        assert_eq!(w.balances().total().units(), 0, "nothing is scanned yet");
        assert!(w.receive_address().is_err());
        assert!(w.new_address(KeyChain::Receive).is_err());
    }
    sync(&second, &Src(&node)).unwrap();
    let total = |w: &Mutex<Wallet>| w.lock().unwrap().balances().total();
    assert!(total(&second).units() > 0);
    assert_eq!(total(&second), total(&first));
    let next = current(&second).unwrap();
    assert_ne!(next, paid);
    let index_1 = second
        .lock()
        .unwrap()
        .addresses(KeyChain::Receive, 1, 1)
        .unwrap()[0]
        .1;
    assert_eq!(next, index_1);
    assert_eq!(current(&first).unwrap(), next, "as the first device does");
}

/// A restored shared wallet whose last addresses are used ends its scan: past its setup's keys
/// there is no address to look for.
#[test]
fn a_restore_ends_its_scan_when_the_last_addresses_of_the_setup_are_used() {
    // covers: [WAL-8], [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(tmp.path().join("node"), NET)).unwrap();
    let bundles = vec![bundle(61, 0, 60), bundle(62, 0, 60)];
    let m = mnemonic(62);
    let restored = Mutex::new(
        Wallet::create_multisig_as(
            &tmp.path().join("w"),
            NET,
            2,
            &bundles,
            Some((PW, &m, "")),
            0,
            opts(),
            MultisigWords::Restored,
        )
        .unwrap(),
    );
    let paid = {
        let mut w = restored.lock().unwrap();
        w.addresses(KeyChain::Receive, 55, 1).unwrap()[0].1
    };
    node.generate(1, &paid.lock(), 1_000_000).unwrap();
    sync(&restored, &Src(&node)).unwrap();
    let mut w = restored.lock().unwrap();
    assert!(!w.restore_scanning());
    assert!(!w.info().gap_exceeded);
    assert_eq!(
        reason(w.new_address(KeyChain::Receive)),
        "shared_keys_used_up",
        "the rest may have been handed out before the restore"
    );
}

/// A creation that stops at any point leaves a folder in which it can be finished or made again.
#[test]
fn a_creation_cut_short_can_be_finished() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25), bundle(63, 0, 25)];
    let id = MultisigSetup::new(2, &bundles, NET).unwrap().id();
    let keys = |dir: &Path| {
        create_cosigner_keys(
            dir,
            NET,
            PW,
            &mnemonic(61),
            "",
            25,
            KdfParams::INSECURE_TEST,
        )
        .unwrap();
        record_cosigner_words_checked(dir).unwrap();
    };
    let (db, new, words) = ("wallet.redb", "wallet.redb.new", "wallet.ltw");

    // Stopped before the words were sealed again: the database alone is made over.
    let dir = tmp.path().join("a");
    keys(&dir);
    drop(made_from_waiting(&dir, 61, &bundles, opts()));
    assert_eq!(
        files(&dir),
        [COSIGNER_STATE_FILE, COSIGNER_KEYS_FILE, words, db],
        "a creation leaves its wallet and nothing else"
    );
    std::fs::rename(dir.join(db), dir.join(new)).unwrap();
    std::fs::remove_file(dir.join(words)).unwrap();
    assert!(!Wallet::finish_creation(&dir).unwrap());
    drop(made_from_waiting(&dir, 61, &bundles, opts()));
    assert!(!dir.join(new).exists());

    // Stopped before the rename: opening the wallet finishes it. The same with an encrypted database,
    // and with one an earlier release made, which does not say which words it belongs to.
    for (encrypt_db, unnamed) in [(false, false), (true, false), (false, true)] {
        let dir = tmp.path().join(format!("b{encrypt_db}{unnamed}"));
        let o = WalletOptions {
            encrypt_db,
            ..opts()
        };
        keys(&dir);
        drop(made_from_waiting(&dir, 61, &bundles, o));
        std::fs::rename(dir.join(db), dir.join(new)).unwrap();
        if unnamed {
            let made = redb::Database::open(dir.join(new)).unwrap();
            let txn = made.begin_write().unwrap();
            let creation = redb::TableDefinition::<&str, &[u8]>::new("creation");
            assert!(txn.delete_table(creation).unwrap());
            txn.commit().unwrap();
        }
        assert!(!Wallet::exists(&dir));
        assert!(Wallet::finish_creation(&dir).unwrap());
        assert!(Wallet::exists(&dir) && !dir.join(new).exists());
        let mut w = Wallet::open(&dir, NET, o).unwrap();
        w.unlock(PW, None).unwrap();
        assert_eq!(w.multisig().unwrap().id(), id);
        assert_eq!(w.own_slot(), Some(0));
        assert_eq!(w.db_encrypted(), encrypt_db);
    }
    // An unfinished database is never taken for a wallet.
    let dir = tmp.path().join("c");
    keys(&dir);
    drop(made_from_waiting(&dir, 61, &bundles, opts()));
    std::fs::remove_file(dir.join(db)).unwrap();
    std::fs::write(dir.join(new), b"").unwrap();
    assert!(!Wallet::finish_creation(&dir).unwrap());
    assert!(!Wallet::exists(&dir));

    // Only the sealed words are there: the same words and password make the wallet...
    drop(made_from_waiting(&dir, 61, &bundles, opts()));
    let mut w = Wallet::open(&dir, NET, opts()).unwrap();
    w.unlock(PW, None).unwrap();
    assert_eq!(w.multisig().unwrap().id(), id);
    drop(w);
    // ...beside the file that is there, which is not written again; any other stays as it is and is
    // refused: another password's, other words, a single-key wallet's.
    let dir = tmp.path().join("d");
    drop(cosigner(&dir, 61, &bundles));
    std::fs::remove_file(dir.join(db)).unwrap();
    let sealed = std::fs::read(dir.join(words)).unwrap();
    let unfinished = |r: Result<Wallet, WalletError>| matches!(r, Err(WalletError::Reasoned { reason, .. }) if reason == "wallet_unfinished");
    let try_with = |dir: &Path, pw: &str, b: u8| {
        let m = mnemonic(b);
        Wallet::create_multisig(dir, NET, 2, &bundles, Some((pw, &m, "")), 0, opts())
    };
    for (pw, b) in [("another password", 61), (PW, 62)] {
        assert!(unfinished(try_with(&dir, pw, b)));
        assert_eq!(std::fs::read(dir.join(words)).unwrap(), sealed);
    }
    try_with(&dir, PW, 61).unwrap();
    assert_eq!(std::fs::read(dir.join(words)).unwrap(), sealed);
    let hd = tmp.path().join("hd");
    drop(Wallet::create(&hd, NET, PW, &mnemonic(61), "", 0, opts()).unwrap());
    std::fs::remove_file(hd.join(db)).unwrap();
    assert!(unfinished(try_with(&hd, PW, 61)));
    assert_eq!(files(&hd), [words]);
}

/// The waiting key file a stop left beside the wallet made from it goes when the wallet is opened
/// (with an encrypted database: unlocked); another key file never does.
#[test]
fn a_waiting_key_file_left_beside_its_wallet_is_removed_on_open() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    for encrypt_db in [false, true] {
        let dir = tmp.path().join(format!("w{encrypt_db}"));
        let o = WalletOptions {
            encrypt_db,
            ..opts()
        };
        let kdf = KdfParams::INSECURE_TEST;
        create_cosigner_keys(&dir, NET, PW, &mnemonic(61), "", 25, kdf).unwrap();
        let taken = std::fs::read(dir.join(COSIGNER_KEYS_FILE)).unwrap();
        drop(made_from_waiting(&dir, 61, &bundles, o));
        assert!(cosigner_keys_exist(&dir));
        let open = || {
            let mut w = Wallet::open(&dir, NET, o).unwrap();
            w.unlock(PW, None).unwrap();
        };
        open();
        assert_eq!(files(&dir), ["wallet.ltw", "wallet.redb"]);
        // Other keys of the same words, sealed again: not the file the wallet was made from.
        let elsewhere = tmp.path().join(format!("other{encrypt_db}"));
        create_cosigner_keys(&elsewhere, NET, PW, &mnemonic(61), "", 25, kdf).unwrap();
        std::fs::copy(
            elsewhere.join(COSIGNER_KEYS_FILE),
            dir.join(COSIGNER_KEYS_FILE),
        )
        .unwrap();
        open();
        assert!(cosigner_keys_exist(&dir));
        std::fs::write(dir.join(COSIGNER_KEYS_FILE), &taken).unwrap();
        open();
        assert!(!cosigner_keys_exist(&dir));
    }
}

#[test]
fn a_key_file_names_each_key_once_and_a_later_one_keeps_the_keys_held() {
    // covers: [WAL-7]
    let mut twice = bundle(61, 0, 3);
    twice.push(twice[0].clone());
    let other = bundle(62, 0, 3);
    let refused = MultisigSetup::new(2, &[twice, other.clone()], NET);
    assert_eq!(reason(refused), "multisig_key_twice");

    // A later file may start at keys the setup holds, if they are the same.
    let mut setup = MultisigSetup::new(2, &[bundle(61, 0, 3), other], NET).unwrap();
    let id = setup.id();
    let mut differs = bundle(62, 1, 4);
    differs[1].public_key = bundle(99, 2, 1)[0].public_key.clone();
    assert_eq!(
        reason(setup.extend(&[bundle(61, 1, 4), differs], NET)),
        "multisig_key_differs"
    );
    assert_eq!(setup.id(), id, "a refused batch changes nothing");
    let added = setup.extend(&[bundle(61, 1, 4), bundle(62, 1, 4)], NET);
    assert_eq!(added.unwrap(), 8);
}

#[test]
fn an_extension_not_agreed_to_changes_nothing() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("w");
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let later = vec![bundle(61, 25, 5), bundle(62, 25, 5)];
    let mut w = cosigner(&dir, 61, &bundles);
    let before = w.multisig().unwrap().id();
    let shown = w.preview_multisig_keys(&later).unwrap().id();
    let mut seen = String::new();
    let r = w.import_multisig_keys_if(&later, |ids| {
        seen.clone_from(&ids.setup);
        Err::<(), _>("not what the cosigners compared")
    });
    assert_eq!(r.unwrap(), Err("not what the cosigners compared"));
    assert_eq!(seen, shown);
    assert_eq!(w.multisig().unwrap().id(), before);
    drop(w);
    let mut w = Wallet::open(&dir, NET, opts()).unwrap();
    assert_eq!(w.multisig().unwrap().id(), before);
    w.unlock(PW, None).unwrap();
    let r = w.import_multisig_keys_if(
        &later,
        |ids| {
            if ids.setup == shown { Ok(()) } else { Err(()) }
        },
    );
    assert_eq!(r.unwrap(), Ok(20));
    assert_eq!(w.multisig_ids().unwrap().setup, shown);
}

/// A shared wallet whose creation stopped before its words were sealed leaves a database that no
/// wallet will use: it goes with the next wallet made there, whichever kind that is.
#[test]
fn a_database_whose_wallet_was_never_made_goes_with_the_next_wallet() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let left = |name: &str| {
        let dir = tmp.path().join(name);
        drop(cosigner(&dir, 61, &bundles));
        std::fs::rename(dir.join("wallet.redb"), dir.join("wallet.redb.new")).unwrap();
        std::fs::remove_file(dir.join("wallet.ltw")).unwrap();
        dir
    };
    let made = ["wallet.ltw", "wallet.redb"];
    let dir = left("single");
    drop(Wallet::create(&dir, NET, PW, &mnemonic(64), "", 0, opts()).unwrap());
    assert_eq!(files(&dir), made);
    let dir = left("shared");
    drop(cosigner(&dir, 61, &bundles));
    assert_eq!(files(&dir), made);
    // With its words beside it, it is a wallet: finished, and never removed for another.
    let dir = tmp.path().join("whole");
    drop(cosigner(&dir, 61, &bundles));
    std::fs::rename(dir.join("wallet.redb"), dir.join("wallet.redb.new")).unwrap();
    assert!(Wallet::create(&dir, NET, PW, &mnemonic(64), "", 0, opts()).is_err());
    assert_eq!(files(&dir), made);
    Wallet::open(&dir, NET, opts()).unwrap();
}

/// The waiting keys may be set aside, and others made, while their wallet is being made: the wallet is
/// then not made, and the other keys, whose words this wallet does not hold, are never removed for it.
#[test]
fn a_shared_wallet_is_made_only_from_the_key_file_that_was_read() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("w");
    let keys = |b| {
        create_cosigner_keys(
            &dir,
            NET,
            PW,
            &mnemonic(b),
            "",
            25,
            KdfParams::INSECURE_TEST,
        )
        .unwrap();
    };
    let waiting = || {
        open_cosigner_keys(&dir, NET, PW)
            .unwrap()
            .0
            .phrase()
            .to_owned()
    };
    let make = |file| {
        Wallet::create_multisig_as(
            &dir,
            NET,
            2,
            &[bundle(61, 0, 25), bundle(62, 0, 25)],
            Some((PW, &mnemonic(61), "")),
            0,
            opts(),
            MultisigWords::Own {
                unchecked: true,
                file: Some(file),
            },
        )
    };
    keys(61);
    let ((words, _), file) = open_keys_file(&dir, NET, PW).unwrap();
    assert_eq!(words.phrase(), mnemonic(61).phrase());
    assert_eq!(keys_file_id(&dir).unwrap(), Some(file));
    let aside = set_cosigner_keys_aside(&dir).unwrap().unwrap();
    assert_eq!(reason(make(file)), "no_multisig_keys");
    keys(63);
    let before = files(&dir);
    assert_eq!(reason(make(file)), "multisig_keys_exist");
    assert_eq!(files(&dir), before, "nothing is made or removed");
    assert_eq!(waiting(), mnemonic(63).phrase());

    // The file that was read, back in its place, makes the wallet, and goes for it.
    let other = set_cosigner_keys_aside(&dir).unwrap().unwrap();
    std::fs::rename(&aside, dir.join(COSIGNER_KEYS_FILE)).unwrap();
    let w = make(file).unwrap();
    std::fs::rename(dir.join(COSIGNER_KEYS_FILE), &aside).unwrap();
    std::fs::rename(&other, dir.join(COSIGNER_KEYS_FILE)).unwrap();
    w.remove_taken_keys();
    assert_eq!(waiting(), mnemonic(63).phrase(), "another file stays");
    std::fs::rename(&aside, dir.join(COSIGNER_KEYS_FILE)).unwrap();
    w.remove_taken_keys();
    assert!(!cosigner_keys_exist(&dir));
}

/// A shared wallet made from a wrong setup goes, with nothing lost: its keys wait again as they did,
/// make the right wallet, and the first one still opens where its files are put back.
#[test]
fn a_shared_wallet_no_payment_reached_is_set_aside_and_its_keys_wait_again() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let wrong = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let right = vec![bundle(61, 0, 25), bundle(63, 0, 25)];
    let id = |b: &[Vec<WatchKey>]| MultisigSetup::new(2, b, NET).unwrap().id();
    let (db, words) = ("wallet.redb", "wallet.ltw");
    for encrypt_db in [false, true] {
        let dir = tmp.path().join(format!("w{encrypt_db}"));
        let o = WalletOptions {
            encrypt_db,
            ..opts()
        };
        let m = mnemonic(61);
        let mut w = Wallet::create_multisig_as(
            &dir,
            NET,
            2,
            &wrong,
            Some((PW, &m, "")),
            0,
            o,
            MultisigWords::Own {
                unchecked: true,
                file: None,
            },
        )
        .unwrap();
        assert_eq!(
            reason(w.set_unused_multisig_aside(PW)),
            "wallet_not_synced",
            "its first scan may still find a payment"
        );
        assert_eq!(files(&dir), [words, db]);
        let mut w = scanned(w);
        assert!(matches!(
            w.set_unused_multisig_aside("another password"),
            Err(WalletError::Decrypt)
        ));
        assert_eq!(files(&dir), [words, db], "a refusal changes nothing");
        w.new_address(KeyChain::Receive).unwrap();
        if encrypt_db {
            w.lock();
            assert!(matches!(
                w.set_unused_multisig_aside(PW),
                Err(WalletError::DbLocked)
            ));
            w.unlock(PW, None).unwrap();
        }
        let aside = w.set_unused_multisig_aside(PW).unwrap();
        assert!(!Wallet::exists(&dir));
        assert!(w.new_address(KeyChain::Receive).is_err(), "it is closed");
        drop(w);

        assert_eq!(
            cosigner_keys_state(&dir),
            Some(CosignerKeysState {
                count: 25,
                unchecked: true
            })
        );
        let (again, passphrase) = open_cosigner_keys(&dir, NET, PW).unwrap();
        assert_eq!((again.phrase(), passphrase.as_str()), (m.phrase(), ""));
        drop(made_from_waiting(&dir, 61, &right, o));
        remove_cosigner_keys(&dir).unwrap();
        let mut w = Wallet::open(&dir, NET, o).unwrap();
        w.unlock(PW, None).unwrap();
        assert_eq!(w.multisig().unwrap().id(), id(&right));

        let back = tmp.path().join(format!("back{encrypt_db}"));
        std::fs::create_dir(&back).unwrap();
        std::fs::copy(&aside, back.join(db)).unwrap();
        std::fs::copy(aside.with_extension("ltw"), back.join(words)).unwrap();
        let mut w = Wallet::open(&back, NET, o).unwrap();
        w.unlock(PW, None).unwrap();
        assert_eq!(w.multisig().unwrap().id(), id(&wrong));
        assert!(w.unchecked_since_create());
    }
}

/// Wherever setting a wallet aside stops, either the wallet is there or its keys wait, never both.
#[test]
fn setting_a_shared_wallet_aside_can_stop_anywhere() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("w");
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let mut w = scanned(cosigner(&dir, 61, &bundles));
    let aside = w.set_unused_multisig_aside(PW).unwrap();
    drop(w);
    let all = files(&dir);

    // Between the two renames: the second follows at the next start.
    std::fs::rename(aside.with_extension("ltw"), dir.join("wallet.ltw")).unwrap();
    assert!(!Wallet::finish_creation(&dir).unwrap());
    assert_eq!(files(&dir), all);
    assert!(cosigner_keys_exist(&dir));

    // Before them: the wallet is there, and the key file goes when it opens.
    std::fs::rename(aside.with_extension("ltw"), dir.join("wallet.ltw")).unwrap();
    std::fs::rename(&aside, dir.join("wallet.redb")).unwrap();
    assert!(!Wallet::finish_creation(&dir).unwrap());
    let mut w = Wallet::open(&dir, NET, opts()).unwrap();
    w.unlock(PW, None).unwrap();
    assert_eq!(files(&dir), ["wallet.ltw", "wallet.redb"]);

    // Keys that wait for another wallet are not replaced.
    std::fs::write(dir.join(COSIGNER_KEYS_FILE), b"other keys").unwrap();
    assert_eq!(
        reason(w.set_unused_multisig_aside(PW)),
        "multisig_keys_exist"
    );
    assert_eq!(
        std::fs::read(dir.join(COSIGNER_KEYS_FILE)).unwrap(),
        b"other keys"
    );
    w.new_address(KeyChain::Receive).unwrap();
}

/// A wallet that a payment reached, or may have reached, is never set aside; nor one of another kind.
#[test]
fn only_an_unused_cosigner_wallet_is_set_aside() {
    // covers: [WAL-7]
    let tmp = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(tmp.path().join("node"), NET)).unwrap();
    let bundles = vec![bundle(61, 0, 25), bundle(62, 0, 25)];
    let m = mnemonic(62);
    let dir = tmp.path().join("w");
    let restored = Mutex::new(
        Wallet::create_multisig_as(
            &dir,
            NET,
            2,
            &bundles,
            Some((PW, &m, "")),
            0,
            opts(),
            MultisigWords::Restored,
        )
        .unwrap(),
    );
    let aside = |w: &Mutex<Wallet>| reason(w.lock().unwrap().set_unused_multisig_aside(PW));
    assert_eq!(aside(&restored), "wallet_not_synced");
    let paid = {
        let mut w = restored.lock().unwrap();
        w.addresses(KeyChain::Receive, 0, 1).unwrap()[0].1
    };
    node.generate(1, &paid.lock(), 1_000_000).unwrap();
    sync(&restored, &Src(&node)).unwrap();
    assert_eq!(aside(&restored), "wallet_has_history");
    assert_eq!(files(&dir), ["wallet.ltw", "wallet.redb"]);
    assert!(restored.lock().unwrap().balances().total().units() > 0);

    let watching = Mutex::new(coordinator(&tmp.path().join("c"), &bundles));
    assert_eq!(aside(&watching), "not_multisig");
    let hd = Wallet::create(&tmp.path().join("hd"), NET, PW, &m, "", 0, opts()).unwrap();
    assert_eq!(aside(&Mutex::new(hd)), "not_multisig");
}
