//! A wallet whose creation stops half way, at every point: what the next start finds, what finishes
//! it, and that no wallet file (the recovery words under the password) is ever removed or written
//! over. The files of each point are put together from finished wallets.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use ltr_primitives::{Address, Network};
use ltr_wallet::cosigner::create_cosigner_keys;
use ltr_wallet::file::KdfParams;
use ltr_wallet::{KeyChain, Mnemonic, Wallet, WalletError, WalletOptions};
use redb::{ReadableDatabase, ReadableTable, TableDefinition};

const NET: Network = Network::Regtest;
const PW: &str = "test password";
const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const CREATION: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("creation");
const DB: &str = "wallet.redb";
const NEW: &str = "wallet.redb.new";
const WORDS: &str = "wallet.ltw";
/// The words' own temporary file, before (and just after) it is linked to its name.
const TMP: &str = "wallet.0123456789abcdef.tmp";

fn opts(encrypt_db: bool) -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db,
    }
}

fn mnemonic(b: u8) -> Mnemonic {
    Mnemonic::from_entropy(&[b; 32])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    New,
    Unchecked,
    Restored,
}

fn make(how: How, dir: &Path, words: u8, pw: &str, encrypt: bool) -> Result<Wallet, WalletError> {
    let create = match how {
        How::New => Wallet::create,
        How::Unchecked => Wallet::create_unchecked,
        How::Restored => Wallet::create_restored,
    };
    create(dir, NET, pw, &mnemonic(words), "", 0, opts(encrypt))
}

/// Every way to make a wallet from words, and both kinds of database. Not each with each: making a
/// wallet takes seconds in a debug build.
const WAYS: [(How, bool); 4] = [
    (How::New, false),
    (How::New, true),
    (How::Unchecked, true),
    (How::Restored, false),
];

/// The files of a finished wallet, taken apart: its words, its database, and that database as it is
/// before a wallet is written to it.
struct Parts {
    words: Vec<u8>,
    db: Vec<u8>,
    blank: Vec<u8>,
    first: Address,
}

fn first_address(mut w: Wallet) -> Address {
    w.unlock(PW, None).unwrap();
    // A restored wallet hands out no address yet: the key at the first place is what it watches.
    let (words, passphrase) = w.reveal_mnemonic(PW).unwrap();
    let first = ltr_wallet::first_receive_address(&words, &passphrase, NET).unwrap();
    assert!(
        w.is_mine_address(&first),
        "the database has the words' keys"
    );
    first
}

fn parts(tmp: &Path, how: How, encrypt: bool, words: u8) -> Parts {
    let dir = tmp.join(format!("whole-{how:?}-{encrypt}-{words}"));
    drop(make(how, &dir, words, PW, encrypt).unwrap());
    let header = {
        let db = redb::Database::open(dir.join(DB)).unwrap();
        let txn = db.begin_read().unwrap();
        let meta = txn.open_table(META).unwrap();
        meta.get("dbcrypt").unwrap().map(|v| v.value().to_vec())
    };
    assert_eq!(header.is_some(), encrypt);
    let blank = tmp.join("blank.redb");
    {
        let db = redb::Database::create(&blank).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut meta = txn.open_table(META).unwrap();
            if let Some(h) = &header {
                meta.insert("dbcrypt", h.as_slice()).unwrap();
            }
        }
        for name in ["keys", "txs", "savings"] {
            let table: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new(name);
            txn.open_table(table).unwrap();
        }
        txn.commit().unwrap();
    }
    let read = |p: PathBuf| std::fs::read(p).unwrap();
    let out = Parts {
        words: read(dir.join(WORDS)),
        db: read(dir.join(DB)),
        blank: read(blank.clone()),
        first: first_address(Wallet::open(&dir, NET, opts(false)).unwrap()),
    };
    std::fs::remove_file(blank).unwrap();
    out
}

/// A wallet directory holding `files`.
fn stopped(tmp: &Path, files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir_in(tmp).unwrap();
    for (name, bytes) in files {
        std::fs::write(dir.path().join(name), bytes).unwrap();
    }
    dir
}

/// The names in `dir`, but for the lock files.
fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.contains("lock"))
        .collect();
    v.sort();
    v
}

fn is_unfinished<T>(r: Result<T, WalletError>) -> bool {
    match r {
        Err(e @ WalletError::Reasoned { reason, .. }) => {
            let text = e.to_string();
            assert!(text.contains("restore the wallet"), "{text}");
            assert!(text.contains("move wallet.ltw to another folder"), "{text}");
            reason == "wallet_unfinished"
        }
        _ => false,
    }
}

#[test]
fn a_creation_that_stops_before_its_words_are_written_leaves_no_wallet() {
    let tmp = tempfile::tempdir().unwrap();
    let second = ltr_wallet::first_receive_address(&mnemonic(2), "", NET).unwrap();
    for (how, encrypt) in [(How::New, false), (How::Restored, true)] {
        let p = parts(tmp.path(), how, encrypt, 1);
        let points: [&[(&str, &[u8])]; 6] = [
            &[],
            &[(NEW, b"")],
            &[(NEW, &p.blank)],
            &[(NEW, &p.db)],
            &[(NEW, &p.db), (TMP, &p.words)],
            // Without hard links, the name is claimed by an empty file first.
            &[(NEW, &p.db), (TMP, &p.words), (WORDS, b"")],
        ];
        for (i, point) in points.into_iter().enumerate() {
            let at = format!("{how:?}, encrypted {encrypt}, point {i}");
            let dir = stopped(tmp.path(), point);
            let dir = dir.path();
            assert!(!Wallet::finish_creation(dir).unwrap(), "{at}");
            assert!(!Wallet::exists(dir), "{at}");
            // The next one is made as in a new directory, with words of its own.
            let w = make(how, dir, 2, PW, encrypt).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert!(w.is_mine_address(&second), "{at}");
            assert!(!w.is_mine_address(&p.first), "{at}");
            assert_eq!(files(dir), [WORDS, DB], "{at}");
        }
    }
}

#[test]
fn a_creation_that_stops_after_its_words_are_written_is_finished_at_the_next_start() {
    let tmp = tempfile::tempdir().unwrap();
    for (how, encrypt) in WAYS {
        let p = parts(tmp.path(), how, encrypt, 1);
        let points: [&[(&str, &[u8])]; 2] = [
            &[(NEW, &p.db), (TMP, &p.words), (WORDS, &p.words)],
            &[(NEW, &p.db), (WORDS, &p.words)],
        ];
        for (i, point) in points.into_iter().enumerate() {
            let at = format!("{how:?}, encrypted {encrypt}, point {i}");
            // Opened: the wallet as it would have been.
            let dir = stopped(tmp.path(), point);
            let mut w =
                Wallet::open(dir.path(), NET, opts(false)).unwrap_or_else(|e| panic!("{at}: {e}"));
            w.unlock(PW, None).unwrap();
            assert_eq!(w.db_encrypted(), encrypt, "{at}");
            assert_eq!(w.restore_scanning(), how == How::Restored, "{at}");
            assert_eq!(w.unchecked_since_create(), how == How::Unchecked, "{at}");
            if how != How::Restored {
                assert_eq!(w.new_address(KeyChain::Receive).unwrap(), p.first, "{at}");
            }
            assert_eq!(first_address(w), p.first, "{at}");
            assert_eq!(files(dir.path()), [WORDS, DB], "{at}");
            // Another creation instead: the wallet is there, and stays.
            let dir = stopped(tmp.path(), point);
            assert!(
                matches!(
                    make(how, dir.path(), 2, PW, encrypt),
                    Err(WalletError::AlreadyExists(_))
                ),
                "{at}"
            );
            assert!(Wallet::exists(dir.path()), "{at}");
            assert_eq!(
                std::fs::read(dir.path().join(WORDS)).unwrap(),
                p.words,
                "{at}"
            );
        }
    }
}

#[test]
fn a_wallet_file_without_its_database_is_kept_and_its_own_words_finish_the_wallet() {
    // Earlier releases wrote the words first and the database in its place after them.
    let tmp = tempfile::tempdir().unwrap();
    for (how, encrypt) in [(How::New, true), (How::Restored, false)] {
        let p = parts(tmp.path(), how, encrypt, 1);
        let points: [&[(&str, &[u8])]; 5] = [
            &[(WORDS, &p.words)],
            &[(WORDS, &p.words), (TMP, &p.words)],
            &[(WORDS, &p.words), (DB, b"")],
            &[(WORDS, &p.words), (DB, &p.blank)],
            // Finishing it stopped in its turn.
            &[(WORDS, &p.words), (NEW, &p.blank)],
        ];
        for (i, point) in points.into_iter().enumerate() {
            let at = format!("{how:?}, encrypted {encrypt}, point {i}");
            let dir = stopped(tmp.path(), point);
            let dir = dir.path();
            let kept = || std::fs::read(dir.join(WORDS)).unwrap() == p.words;
            assert!(!Wallet::finish_creation(dir).unwrap(), "{at}");
            assert!(!Wallet::exists(dir), "{at}");
            assert!(is_unfinished(Wallet::open(dir, NET, opts(false))), "{at}");
            // Other words, another password, or no words at all: refused, saying what to do.
            for (words, pw) in [(2, PW), (1, "another password"), (2, "another password")] {
                for other in [How::New, How::Unchecked, How::Restored] {
                    assert!(is_unfinished(make(other, dir, words, pw, encrypt)), "{at}");
                    assert!(kept(), "{at}");
                }
            }
            let passphrase = Wallet::create(dir, NET, PW, &mnemonic(1), "x", 0, opts(encrypt));
            assert!(is_unfinished(passphrase), "{at}");
            let cosigner =
                create_cosigner_keys(dir, NET, PW, &mnemonic(9), "", 25, opts(false).kdf);
            assert!(is_unfinished(cosigner), "{at}");
            assert!(kept() && !Wallet::exists(dir), "{at}");
            // Its own words and password: the wallet, beside the file that was there, with the kind
            // of database that file names even where another was asked for.
            drop(make(How::Restored, dir, 1, PW, false).unwrap_or_else(|e| panic!("{at}: {e}")));
            assert!(kept(), "{at}");
            assert_eq!(files(dir), [WORDS, DB], "{at}");
            let mut w = Wallet::open(dir, NET, opts(false)).unwrap();
            w.unlock(PW, None).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(w.db_encrypted(), encrypt, "{at}");
            assert!(w.restore_scanning(), "{at}");
            assert_eq!(first_address(w), p.first, "{at}");
        }
    }
}

#[test]
fn a_database_never_joins_another_wallets_words() {
    let tmp = tempfile::tempdir().unwrap();
    for encrypt in [false, true] {
        let a = parts(tmp.path(), How::New, encrypt, 1);
        let b = parts(tmp.path(), How::New, encrypt, 2);
        // The same words, sealed another time: another file.
        let again = parts(tmp.path(), How::Restored, encrypt, 1);
        assert_ne!(a.words, again.words);
        // A's database, as if it did not say which file it belongs to.
        let unnamed = {
            let path = tmp.path().join("unnamed.redb");
            std::fs::write(&path, &a.db).unwrap();
            let db = redb::Database::open(&path).unwrap();
            let txn = db.begin_write().unwrap();
            assert!(txn.delete_table(CREATION).unwrap(), "it is recorded");
            txn.commit().unwrap();
            drop(db);
            std::fs::read(&path).unwrap()
        };
        for (db, words, own) in [
            (&a.db, &b.words, 2),
            (&a.db, &again.words, 1),
            (&unnamed, &a.words, 1),
        ] {
            let dir = stopped(tmp.path(), &[(NEW, db), (WORDS, words)]);
            let dir = dir.path();
            assert!(!Wallet::finish_creation(dir).unwrap());
            assert!(is_unfinished(Wallet::open(dir, NET, opts(false))));
            drop(make(How::Restored, dir, own, PW, encrypt).unwrap());
            assert_eq!(&std::fs::read(dir.join(WORDS)).unwrap(), words);
            assert_eq!(
                first_address(Wallet::open(dir, NET, opts(false)).unwrap()),
                if own == 1 { a.first } else { b.first }
            );
        }
    }
}

#[test]
fn a_database_file_that_holds_none_is_left_alone_and_says_what_to_do() {
    // What a power cut can leave of a database file: its length, and zeros.
    let tmp = tempfile::tempdir().unwrap();
    let p = parts(tmp.path(), How::New, false, 1);
    let zeros = vec![0; p.blank.len()];
    let dir = stopped(tmp.path(), &[(WORDS, &p.words), (DB, &zeros)]);
    let dir = dir.path();
    let text = match Wallet::open(dir, NET, opts(false)) {
        Ok(_) => panic!("opened"),
        Err(e) => e.to_string(),
    };
    assert!(text.contains("Move it to another folder"), "{text}");
    assert!(matches!(
        make(How::Restored, dir, 1, PW, false),
        Err(WalletError::AlreadyExists(_))
    ));
    assert_eq!(std::fs::read(dir.join(WORDS)).unwrap(), p.words);
    assert_eq!(std::fs::read(dir.join(DB)).unwrap(), zeros);
    // Moved away, the words finish the wallet.
    std::fs::rename(dir.join(DB), tmp.path().join("moved.redb")).unwrap();
    drop(make(How::Restored, dir, 1, PW, false).unwrap());
    assert_eq!(
        first_address(Wallet::open(dir, NET, opts(false)).unwrap()),
        p.first
    );
}

#[test]
fn a_watch_only_wallet_that_stops_half_way_is_made_again() {
    let tmp = tempfile::tempdir().unwrap();
    let whole = tmp.path().join("whole");
    let keys = make(How::New, &whole, 1, PW, false)
        .unwrap()
        .export_watch_keys();
    let watch = tmp.path().join("watch");
    drop(Wallet::create_watch_only(&watch, NET, &keys, 0).unwrap());
    assert_eq!(files(&watch), [DB]);
    let db = std::fs::read(watch.join(DB)).unwrap();
    let blank = parts(tmp.path(), How::New, false, 3).blank;
    for point in [
        &[(DB, &b""[..])],
        &[(DB, &blank[..])],
        &[(NEW, &b""[..])],
        &[(NEW, &blank[..])],
        &[(NEW, &db[..])],
    ] {
        let dir = stopped(tmp.path(), point);
        assert!(!Wallet::finish_creation(dir.path()).unwrap());
        assert!(!Wallet::exists(dir.path()));
        drop(Wallet::create_watch_only(dir.path(), NET, &keys, 0).unwrap());
        assert_eq!(files(dir.path()), [DB]);
        Wallet::open(dir.path(), NET, opts(false)).unwrap();
    }
}
