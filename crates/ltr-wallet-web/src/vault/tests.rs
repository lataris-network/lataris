#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;

use ltr_primitives::Network;
use ltr_wallet::file::KdfParams;
use ltr_wallet::{Mnemonic, VaultChanges, VaultImage, Wallet, WalletOptions};
use serde_json::{Value, json};

use super::{BROWSER_METHODS, Code, CoreError, VaultCore};

const NET: Network = Network::Regtest;
const PW: &str = "a long test password";
const ID: [u8; 16] = [5; 16];

/// What `IndexedDB` would hold.
#[derive(Default)]
struct Idb {
    ltw: Vec<u8>,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Idb {
    fn apply(&mut self, ch: VaultChanges) {
        if let Some(l) = ch.ltw {
            self.ltw = l;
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
            rows: self.rows.clone().into_iter().collect(),
        }
    }
}

/// A created vault (words checked), stored.
fn created() -> (VaultCore, Idb, String) {
    let mut c = VaultCore::for_tests(NET);
    let words = c.new_words().unwrap().to_string();
    let q = c.quiz().unwrap();
    let all: Vec<&str> = words.split(' ').collect();
    let answer: Vec<&str> = q.iter().map(|i| all[*i as usize - 1]).collect();
    assert!(c.confirm_words(&answer).unwrap());
    c.create(ID, PW, "").unwrap();
    let mut idb = Idb::default();
    idb.apply(c.take_changes());
    (c, idb, words)
}

#[test]
fn create_needs_the_check_and_a_wrong_answer_fails_it() {
    let mut c = VaultCore::for_tests(NET);
    let words = c.new_words().unwrap().to_string();
    assert_eq!(words.split(' ').count(), 24);
    assert_eq!(
        c.create(ID, PW, "").unwrap_err().code,
        Code::OUT_OF_ORDER,
        "create before the check"
    );
    let q = c.quiz().unwrap();
    assert!(q[0] >= 1 && q[0] < q[1] && q[1] < q[2] && q[2] <= 24);
    assert_eq!(c.quiz().unwrap(), q, "the same positions until passed");
    assert!(!c.confirm_words(&["zoo", "zoo", "zoo"]).unwrap());
    assert_eq!(c.create(ID, PW, "").unwrap_err().code, Code::OUT_OF_ORDER);
    assert_eq!(
        c.show_words().unwrap().as_str(),
        words,
        "show the words again"
    );
    let all: Vec<&str> = words.split(' ').collect();
    let answer: Vec<String> = q
        .iter()
        .map(|i| format!("  {}", all[*i as usize - 1].to_uppercase()))
        .collect();
    let answer: Vec<&str> = answer.iter().map(String::as_str).collect();
    assert!(c.confirm_words(&answer).unwrap(), "case and spaces ignored");
    assert_eq!(
        c.create(ID, "short", "").unwrap_err().code,
        Code::WEAK_PASSWORD
    );
    c.create(ID, PW, "").unwrap();
    assert_eq!(c.state(), "unlocked");
    assert!(c.show_words().is_err(), "the words are dropped once sealed");
    let ch = c.take_changes();
    assert!(ch.ltw.is_some() && !ch.rows.is_empty());
    let info = c.call("getwalletinfo", &json!({})).unwrap();
    assert_eq!(info["backed_up"], json!(true));
    assert_eq!(info["vault"]["id"], json!(hex::encode(ID)));
    c.call("getreceiveaddress", &json!({})).unwrap();
}

/// Split recovery words ([WAL-16]) in the browser wallet: made and checked only while the words
/// are being created (R-11: once sealed, neither words nor sheets leave the core), and a vault
/// restored from them is the same wallet.
#[test]
fn sheets_are_made_only_while_creating_and_restore_the_same_wallet() {
    // covers: [WAL-16]
    let reason = |e: &CoreError| {
        e.data
            .as_ref()
            .and_then(|d| d["reason"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let mut c = VaultCore::for_tests(NET);
    assert_eq!(c.new_sheets(2, 3).unwrap_err().code, Code::OUT_OF_ORDER);
    let words = c.new_words().unwrap().to_string();
    assert_eq!(reason(&c.new_sheets(1, 3).unwrap_err()), "split_parameters");
    let set = c.new_sheets(2, 3).unwrap();
    assert_eq!(set.len(), 3);
    assert!(set.iter().all(|s| s.split(' ').count() == 33));
    let one = [set[0].as_str()];
    assert_eq!(
        reason(&c.confirm_sheets(&one).unwrap_err()),
        "shares_too_few"
    );
    let problem = VaultCore::sheets_problem(&one).unwrap();
    assert_eq!(problem.data.as_ref().unwrap()["needed"], json!(2));
    assert!(VaultCore::sheets_problem(&[set[0].as_str(), set[2].as_str()]).is_none());
    // Another wallet's sheets do not pass the check.
    let other = ltr_wallet::split::split_mnemonic(&Mnemonic::generate().unwrap(), 2, 2).unwrap();
    assert!(
        !c.confirm_sheets(&[other[0].as_str(), other[1].as_str()])
            .unwrap()
    );
    assert_eq!(c.create(ID, PW, "").unwrap_err().code, Code::OUT_OF_ORDER);
    assert!(
        c.confirm_sheets(&[set[2].as_str(), set[1].as_str()])
            .unwrap()
    );
    c.create(ID, PW, "").unwrap();
    assert_eq!(
        c.new_sheets(2, 3).unwrap_err().code,
        Code::OUT_OF_ORDER,
        "never once sealed"
    );
    assert!(
        c.first_address_matches_sheets(&[set[0].as_str(), set[1].as_str()], "")
            .unwrap()
    );
    let mut r = VaultCore::for_tests(NET);
    r.restore_sheets([6; 16], &[set[1].as_str(), set[0].as_str()], "", PW)
        .unwrap();
    assert_eq!(r.state(), "unlocked");
    assert!(r.first_address_matches(&words, "").unwrap());
}

#[test]
fn a_stored_vault_opens_sealed_unlocks_and_locks_to_view() {
    let (_, idb, _) = created();
    let mut c = VaultCore::for_tests(NET);
    assert_eq!(c.state(), "none");
    c.open(idb.image()).unwrap();
    assert_eq!(c.state(), "closed");
    assert!(
        c.call("getbalances", &json!({})).is_err(),
        "nothing read while sealed"
    );
    assert_eq!(
        c.unlock("wrong password here").unwrap_err().code,
        Code::WRONG_PASSWORD
    );
    assert_eq!(c.state(), "closed");
    c.unlock(PW).unwrap();
    assert_eq!(c.state(), "unlocked");
    c.lock_keys();
    assert_eq!(c.state(), "view");
    c.call("getbalances", &json!({})).unwrap();
    c.call("listtransactions", &json!({})).unwrap();
    let pslt = "cHNsdAA="; // whatever it is, signing must not even look at it while locked
    let err = c.call("signpslt", &json!({ "pslt": pslt })).unwrap_err();
    assert!(err.code == Code::LOCKED || err.code == -8, "{err:?}");
    c.close();
    assert_eq!(c.state(), "none");
}

#[test]
fn only_the_browser_methods_answer_and_they_are_walletds_browser_methods() {
    let (mut c, _, _) = created();
    for m in [
        "createinvoice",
        "migrate",
        "rescan",
        "signmessage",
        "revealmnemonic",
        "createwallet",
        "unlock",
        "freezecoins",
    ] {
        assert_eq!(c.call(m, &json!({})).unwrap_err().code, -32601, "{m}");
    }
    let web = include_str!("../../../../bins/ltr-walletd/src/web.rs");
    let start = web.find("pub const WEB_METHODS").unwrap();
    let list = &web[start..start + web[start..].find("];").unwrap()];
    for m in BROWSER_METHODS {
        assert!(
            list.contains(&format!("\"{m}\"")),
            "{m} is not one of walletd's WEB_METHODS"
        );
    }
}

#[test]
fn a_vault_without_a_checked_backup_hands_out_no_address() {
    let mut w = Wallet::create_vault(
        ID,
        NET,
        PW,
        &Mnemonic::from_entropy(&[8; 32]),
        "",
        0,
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            ..WalletOptions::default()
        },
        false,
    )
    .unwrap();
    let mut idb = Idb::default();
    idb.apply(w.take_vault_changes());
    let mut c = VaultCore::for_tests(NET);
    c.open(idb.image()).unwrap();
    c.unlock(PW).unwrap();
    for m in ["getreceiveaddress", "getnewaddress"] {
        assert_eq!(
            c.call(m, &json!({})).unwrap_err().code,
            Code::BACKUP_REQUIRED
        );
    }
    assert_eq!(
        c.call("getwalletinfo", &json!({})).unwrap()["backed_up"],
        json!(false)
    );
}

#[test]
fn another_networks_vault_is_refused() {
    // A vault of another network than the build's (the main network's, or the testnet's in a main build).
    let other = if crate::NETWORK == Network::Main {
        Network::Devnet
    } else {
        Network::Main
    };
    let mut w = Wallet::create_vault(
        ID,
        other,
        PW,
        &Mnemonic::from_entropy(&[8; 32]),
        "",
        0,
        WalletOptions {
            kdf: KdfParams::FLOOR,
            ..WalletOptions::default()
        },
        false,
    )
    .unwrap();
    let mut idb = Idb::default();
    idb.apply(w.take_vault_changes());
    let mut c = VaultCore::new();
    assert_eq!(c.network(), crate::NETWORK.name());
    assert_eq!(c.open(idb.image()).unwrap_err().code, Code::BAD_FILE);
    assert_eq!(c.state(), "none");
}

#[test]
fn the_build_network_is_chosen_by_feature() {
    // `main`: the main network's build; neither feature: the testnet's; `test-net`: regtest, for tests.
    let expect = if cfg!(feature = "test-net") {
        Network::Regtest
    } else if cfg!(feature = "main") {
        Network::Main
    } else {
        Network::Devnet
    };
    assert_eq!(crate::NETWORK, expect);
}

#[test]
fn a_main_core_refuses_a_test_networks_service_as_another_network() {
    // On main a service on another genesis is a misconfigured site, not a testnet reset.
    let mut c = VaultCore::for_tests(Network::Main);
    let devnet = ltr_wallet::genesis_hash(Network::Devnet).to_string();
    let tip = json!({ "network": "devnet", "genesis": devnet, "height": 3, "hash": "00".repeat(32), "caught_up": true });
    assert_eq!(c.set_tip(&tip).unwrap_err().code, Code::WRONG_SERVICE);
    let mut t = VaultCore::for_tests(Network::Devnet);
    let main = ltr_wallet::genesis_hash(Network::Main).to_string();
    let tip = json!({ "network": "main", "genesis": main, "height": 3, "hash": "00".repeat(32), "caught_up": true });
    assert_eq!(t.set_tip(&tip).unwrap_err().code, Code::TESTNET_RESET);
}

#[test]
fn a_service_on_another_genesis_is_refused() {
    let (mut c, _, _) = created();
    let tip = |genesis: String| json!({ "network": "regtest", "genesis": genesis, "height": 3, "hash": "00".repeat(32), "caught_up": true });
    let other = ltr_wallet::genesis_hash(Network::Devnet).to_string();
    assert_eq!(
        c.set_tip(&tip(other)).unwrap_err().code,
        Code::TESTNET_RESET
    );
    c.set_tip(&tip(ltr_wallet::genesis_hash(NET).to_string()))
        .unwrap();
    assert_eq!(
        c.call("getwalletinfo", &json!({})).unwrap()["node_height"],
        json!(3)
    );
}

#[test]
fn fees_come_from_the_service_and_nothing_is_signed_below_its_floor() {
    let (mut c, _, _) = created();
    c.set_fees(&json!({ "estimated": false, "floor": 4, "fast": 4, "normal": 4, "slow": 4 }))
        .unwrap();
    let f = c.call("estimatefees", &json!({})).unwrap();
    assert_eq!(f["estimated"], json!(false));
    assert_eq!(f["floor"], json!(4));
    assert_eq!(f["normal"]["fee_rate"], json!(4));
    let to = c.call("getreceiveaddress", &json!({})).unwrap();
    let err = c
        .call(
            "createpslt",
            &json!({ "outputs": { to.as_str().unwrap(): "1" }, "fee_rate": 3 }),
        )
        .unwrap_err();
    assert_eq!(err.code, -8);
    let err = c.call("finalizepslt", &json!({ "pslt": "x" })).unwrap_err();
    assert_eq!(
        err.code, -8,
        "finalize with broadcast goes through the worker"
    );
}

#[test]
fn a_restore_scans_a_5000_window_and_its_first_address_matches_the_words() {
    let (_, _, words) = created();
    let mut c = VaultCore::for_tests(NET);
    assert_eq!(
        c.restore(ID, "not words", "", PW).unwrap_err().code,
        Code::BAD_WORDS
    );
    c.restore(ID, &words, "", PW).unwrap();
    let info = c.call("getwalletinfo", &json!({})).unwrap();
    assert_eq!(info["restore_scanning"], json!(true));
    assert_eq!(
        info["backed_up"],
        json!(true),
        "a restored wallet counts as backed up"
    );
    assert_eq!(info["gap_window"], json!(5_000));
    assert!(c.first_address_matches(&words, "").unwrap());
    assert!(
        !c.first_address_matches(&words, "another passphrase")
            .unwrap()
    );
    assert_eq!(c.restore_summary().unwrap(), (0, None));
}

#[test]
fn the_words_check_tells_the_same_wallet_from_another() {
    // covers: review C, L1 (a replacing restore compares it with the old vault's before deleting
    // the old vault)
    let (mut c, _, words) = created();
    let old = c.words_check(&ID).unwrap();
    // The same words and passphrase, restored as a new vault: the same check for the old id.
    let mut same = VaultCore::for_tests(NET);
    same.restore([6; 16], &words, "", PW).unwrap();
    assert_eq!(same.words_check(&ID).unwrap(), old);
    assert_ne!(same.words_check(&[6; 16]).unwrap(), old, "bound to the id");
    // Another passphrase is another wallet.
    let mut other = VaultCore::for_tests(NET);
    other
        .restore([6; 16], &words, "another passphrase", PW)
        .unwrap();
    assert_ne!(other.words_check(&ID).unwrap(), old);
    // It needs the seed: refused while signing is locked.
    c.lock_keys();
    assert!(c.words_check(&ID).is_err());
}

#[test]
fn a_wallet_file_imports_once_and_a_weak_one_is_refused() {
    let (_, idb, words) = created();
    // The test core seals at the test cost: below the floor, refused.
    let mut c = VaultCore::for_tests(NET);
    assert_eq!(
        c.import([6; 16], &idb.ltw, PW, PW).unwrap_err().code,
        Code::WEAK_FILE
    );
    // A file at the default cost imports, and its words are the vault's.
    let secrets = ltr_wallet::file::Secrets::new(NET, &Mnemonic::parse(&words).unwrap(), "", 0);
    let strong = ltr_wallet::file::seal(&secrets, PW, KdfParams::FLOOR).unwrap();
    assert_eq!(
        c.import([6; 16], &strong, "wrong password!!", PW)
            .unwrap_err()
            .code,
        Code::WRONG_PASSWORD
    );
    c.import([6; 16], &strong, PW, "another long password")
        .unwrap();
    assert!(c.first_address_matches(&words, "").unwrap());
}

#[test]
fn no_method_answer_holds_the_words_or_the_seed() {
    let (mut c, _, words) = created();
    let seed = hex::encode(Mnemonic::parse(&words).unwrap().to_seed("").as_ref());
    let first = words.split(' ').take(3).collect::<Vec<_>>().join(" ");
    for m in BROWSER_METHODS {
        let out = match c.call(m, &json!({})) {
            Ok(v) => v.to_string(),
            Err(e) => e.message,
        };
        assert!(!out.contains(&first), "{m} shows the words");
        assert!(!out.contains(&seed[..32]), "{m} shows the seed");
    }
    let card: Value = c.call("getrecoverycard", &json!({})).unwrap();
    assert!(!card.to_string().contains(&first));
}
