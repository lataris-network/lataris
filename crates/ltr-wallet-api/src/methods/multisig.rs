//! The shared (multisig) wallet's methods ([WAL-7], docs/WALLET.md, "Shared wallets"): a device's
//! own cosigner keys before the wallet exists, the setup and its fingerprint before anything is
//! written, the setup as a backup file, and later key batches.
//!
//! Every answer that describes a setup carries the fingerprint the service computed itself
//! ([`ltr_wallet::MultisigSetup::id`]) from the keys it holds or would hold: what each cosigner's
//! screen shows, and what the cosigners compare by eye before any address is used.

use ltr_json::error::{INVALID_PARAMETER, RpcError};
use ltr_json::json::set;
use ltr_primitives::{Address, Network, OutputLock};
use ltr_wallet::multisig::{SetupIds, bundle_key_id};
use ltr_wallet::watchframes::{keys_from_multisig_frames, multisig_frames};
use ltr_wallet::{
    DEFAULT_WATCH_EXPORT, KeyChain, MultisigSetup, Wallet, WalletError, WalletKind, WatchKey,
    parse_watch_keys, watch_bundle_json,
};
#[cfg(feature = "native")]
use ltr_wallet::{Mnemonic, wallet::MultisigWords};
use serde_json::{Value, json};

use super::{
    MAX_WATCH_EXPORT, Params, R, WALLET_ERROR, lock, refuse_unlocked_elsewhere, required,
    wallet_err,
};
use crate::host::{Host, UnlockOrigin};

/// The `format` of a setup backup file ([`export_setup`]).
pub const SETUP_BACKUP_FORMAT: &str = "lataris-multisig-setup";

/// The most keys per chain `createmultisigkeys` makes, and a browser session's
/// `exportmultisigkeys` derives, in one call: 2,000 ML-DSA-65 keys, about 7.9 MB of JSON, a few
/// seconds on a phone. Later keys come in later batches (`start`).
pub const MAX_MULTISIG_BATCH: u32 = DEFAULT_WATCH_EXPORT;

/// `count` (keys per chain, default 1,000, at most `max`) at parameter `i`.
fn count_param(p: &Params<'_>, i: usize, max: u32) -> Result<u32, RpcError> {
    let count = p
        .opt_u64(i, "count")?
        .unwrap_or(u64::from(DEFAULT_WATCH_EXPORT.min(max)));
    u32::try_from(count)
        .ok()
        .filter(|c| (1..=max).contains(c))
        .ok_or_else(|| RpcError::params(format!("count must be 1..={max}")))
}

/// `frame_bytes` at parameter `i`: with it, an answer carries the bundle as frames too.
fn frame_bytes_param(p: &Params<'_>, i: usize) -> Result<Option<usize>, RpcError> {
    p.opt_u64(i, "frame_bytes")?
        .map(|b| usize::try_from(b).map_err(|_| RpcError::params("frame_bytes too large")))
        .transpose()
}

/// A bundle answer: the bundle file's own fields ([WAL-6], so the answer saved as it is is the
/// file), its `key_id`, and with `frame_bytes` its `frames` (`LTRW/…`; refused past what one export
/// carries).
fn bundle_answer(network: Network, keys: &[WatchKey], frame_bytes: Option<usize>) -> R {
    let mut v = watch_bundle_json(network, keys);
    set(&mut v, "key_id", json!(bundle_key_id(keys)));
    if let Some(bytes) = frame_bytes {
        let frames = multisig_frames(network, keys, bytes).map_err(|e| wallet_err(&e))?;
        set(&mut v, "frames", json!(frames));
    }
    Ok(v)
}

/// A setup as the screens show it: the threshold, the number of cosigners and each one's key id
/// and keys per chain (and which is this wallet's, `own_slot`), the keys every cosigner has on
/// each chain (`keys`: the addresses the setup can hand out), the service's own fingerprint
/// (`setup_id`) and the first receive address.
pub fn setup_json(
    setup: &MultisigSetup,
    ids: &SetupIds,
    own_slot: Option<usize>,
    network: Network,
) -> Value {
    let cosigners: Vec<Value> = ids
        .cosigners
        .iter()
        .zip(&setup.cosigners)
        .enumerate()
        .map(|(slot, (key_id, [receive, change]))| {
            json!({
                "slot": slot,
                "key_id": key_id,
                "keys": { "receive": receive.len(), "change": change.len() },
                "own": own_slot == Some(slot),
            })
        })
        .collect();
    let first = setup
        .policy(KeyChain::Receive, 0)
        .and_then(|p| Address::from_lock(&OutputLock::p2pqms(&p), network))
        .map(|a| a.to_string());
    json!({
        "threshold": setup.threshold,
        "cosigners": setup.n(),
        "own_slot": own_slot,
        "setup_id": ids.setup,
        "keys": {
            "receive": setup.available(KeyChain::Receive),
            "change": setup.available(KeyChain::Change),
        },
        "cosigner_keys": cosigners,
        "first_address": first,
    })
}

/// [`setup_json`] of a wallet's own setup, if it is a multisig wallet.
pub(super) fn wallet_setup_json(w: &Wallet) -> Option<Value> {
    let ids = w.multisig_ids()?;
    let setup = w.multisig()?;
    Some(setup_json(setup, ids, w.own_slot(), w.network()))
}

/// The list of cosigner bundles at parameter `i` ([WAL-7]): each a bundle file ([WAL-6]), a bare
/// list of its keys, or the `LTRW/` frames of a cosigner's multisig bundle.
pub(super) fn cosigner_bundles(
    svc: &dyn Host,
    p: &Params<'_>,
    i: usize,
) -> Result<Vec<Vec<WatchKey>>, RpcError> {
    p.get(i, "cosigners")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RpcError::params(
                "cosigners must be a list of each cosigner's exportmultisigkeys bundle",
            )
        })?
        .iter()
        .map(|b| match frames(b) {
            Some(list) => {
                if list.len() > 2 * ltr_wallet::frames::MAX_FRAMES {
                    return Err(RpcError::params("too many frames"));
                }
                keys_from_multisig_frames(list.iter().filter_map(Value::as_str), svc.network())
                    .map_err(|e| wallet_err(&e))
            }
            None => parse_watch_keys(b, svc.network()).map_err(|e| wallet_err(&e)),
        })
        .collect()
}

/// A non-empty list of texts: frames (a bundle's keys are objects).
fn frames(v: &Value) -> Option<&Vec<Value>> {
    v.as_array()
        .filter(|l| !l.is_empty() && l.iter().all(Value::is_string))
}

/// `createmultisigkeys` (`password`, `count`? at most [`MAX_MULTISIG_BATCH`], `frame_bytes`?):
/// this device's own cosigner keys, made before its shared wallet exists, only where no wallet is
/// loaded. New recovery words are sealed under `password` in the wallet directory
/// ([`ltr_wallet::cosigner`]); the answer carries them once (`mnemonic`, as `createwallet` does),
/// and the bundle of their multisig keys `0..count` on each chain to hand to the other cosigners
/// (`bundle`, `key_id`, and with `frame_bytes` its `frames`). The whole answer is made before the
/// words are sealed, so a call refused (frames that cannot carry the bundle) leaves nothing
/// behind: sealed words are always words that were shown. Refused while keys made earlier wait
/// for their wallet (`multisig_keys_exist`): their bundle may be with the other cosigners already.
#[cfg(feature = "native")]
pub(super) fn create_keys(svc: &dyn Host, p: &Params<'_>) -> R {
    if svc.wallet().is_some() {
        return Err(
            RpcError::new(WALLET_ERROR, "a wallet is already loaded").with_reason("wallet_exists")
        );
    }
    let password = p.str(0, "password")?;
    ltr_wallet::check_new_password(password).map_err(|e| wallet_err(&e))?;
    let count = count_param(p, 1, MAX_MULTISIG_BATCH)?;
    let frame_bytes = frame_bytes_param(p, 2)?;
    if ltr_wallet::cosigner::cosigner_keys_exist(svc.dir()) {
        return Err(keys_exist());
    }
    let mnemonic = Mnemonic::generate().map_err(|e| wallet_err(&e))?;
    let keys = ltr_wallet::multisig::multisig_keys(&mnemonic.to_seed(""), svc.network(), 0, count);
    let bundle = bundle_answer(svc.network(), &keys, frame_bytes)?;
    let creating = super::creation(svc)?;
    ltr_wallet::cosigner::create_cosigner_keys(
        svc.dir(),
        svc.network(),
        password,
        &mnemonic,
        "",
        count,
        svc.options().kdf,
    )
    .map_err(|e| match e {
        WalletError::AlreadyExists(_) => keys_exist(),
        e => wallet_err(&e),
    })?;
    drop(creating);
    tracing::info!("cosigner keys made: waiting for the shared wallet");
    let mut v = json!({
        "mnemonic": mnemonic.phrase(),
        "key_id": bundle_key_id(&keys),
    });
    if let Some(f) = bundle.get("frames") {
        set(&mut v, "frames", f.clone());
    }
    let mut file = bundle;
    if let Some(o) = file.as_object_mut() {
        o.remove("frames");
        o.remove("key_id");
    }
    set(&mut v, "bundle", file);
    Ok(v)
}

#[cfg(feature = "native")]
fn keys_exist() -> RpcError {
    RpcError::new(
        WALLET_ERROR,
        "this device's cosigner keys are already made and wait for their shared wallet: export \
         their bundle again (exportmultisigkeys with the password), make the wallet \
         (createmultisig with own_keys), or set the keys aside (discardmultisigkeys)",
    )
    .with_reason("multisig_keys_exist")
}

/// `exportmultisigkeys` (`count`?, `start`?, `password`?, `frame_bytes`?): this device's multisig
/// keys `start..start + count` on each chain, as a bundle ([`bundle_answer`]; for a caller with an
/// unlock of its own, a browser session, at most [`MAX_MULTISIG_BATCH`] per call). From the loaded
/// wallet (an HD wallet, or a cosigner's shared wallet for a later batch), unlocked, and for a
/// caller with an unlock of its own (`own`) only that unlock; with no wallet loaded, from the
/// cosigner keys waiting for their wallet, with their `password`. From a shared wallet the bundle
/// also names its cosigner's place (`cosigner`) and the setup it belongs to (`setup_id`).
pub(super) fn export_keys(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let max = if own.is_some() {
        MAX_MULTISIG_BATCH
    } else {
        MAX_WATCH_EXPORT
    };
    // Waiting keys give the bundle they were made with, unless asked for another size.
    let count = match (p.get(0, "count"), made_count(svc)) {
        (None, Some(made)) => made,
        _ => count_param(p, 0, max)?,
    };
    let start = u32::try_from(p.opt_u64(1, "start")?.unwrap_or(0))
        .map_err(|_| RpcError::params("start too large"))?;
    if start.checked_add(count).is_none_or(|end| end > 1 << 31) {
        return Err(RpcError::params("start too large"));
    }
    let frame_bytes = frame_bytes_param(p, 3)?;
    let Some(w) = svc.wallet() else {
        let keys = waiting_keys(svc, p, start, count)?;
        return bundle_answer(svc.network(), &keys, frame_bytes);
    };
    let mut g = lock(&w);
    refuse_unlocked_elsewhere(&mut g, own)?;
    let keys = g
        .export_multisig_keys(start, count)
        .map_err(|e| wallet_err(&e))?;
    let place = g
        .own_slot()
        .zip(g.multisig_ids().map(|ids| ids.setup.clone()));
    drop(g);
    let mut v = bundle_answer(svc.network(), &keys, frame_bytes)?;
    // The next keys of a shared wallet say whose they are, so that a page puts them in their place.
    if let Some((slot, id)) = place {
        set(&mut v, "cosigner", json!(slot));
        set(&mut v, "setup_id", json!(id));
    }
    Ok(v)
}

/// The keys per chain of the bundle this device's waiting keys were made with.
#[cfg(feature = "native")]
fn made_count(svc: &dyn Host) -> Option<u32> {
    if svc.wallet().is_some() {
        return None;
    }
    ltr_wallet::cosigner::cosigner_keys_state(svc.dir()).map(|s| s.count.min(MAX_MULTISIG_BATCH))
}

#[cfg(not(feature = "native"))]
fn made_count(_: &dyn Host) -> Option<u32> {
    None
}

/// The recovery words (and passphrase) of this device's waiting cosigner keys, with `password`,
/// counted as a password attempt of `method`; `None` when a wallet is loaded or no keys wait.
#[cfg(feature = "native")]
pub fn waiting_words(
    svc: &dyn Host,
    method: &str,
    password: &str,
) -> Result<Option<(Mnemonic, zeroize::Zeroizing<String>)>, RpcError> {
    if svc.wallet().is_some() || !ltr_wallet::cosigner::cosigner_keys_exist(svc.dir()) {
        return Ok(None);
    }
    svc.passwords()
        .check(method, || {
            ltr_wallet::cosigner::open_cosigner_keys(svc.dir(), svc.network(), password)
        })
        .map(Some)
}

/// `discardmultisigkeys`: this device's cosigner keys that wait for their shared wallet are set
/// aside, so that a wallet or new keys can be made. Their file stays in the wallet directory under
/// another name (`kept_as`), sealed under its password. Only where no wallet is loaded and keys
/// wait (`no_multisig_keys`).
#[cfg(feature = "native")]
pub(super) fn discard_keys(svc: &dyn Host) -> R {
    if svc.wallet().is_some() {
        return Err(
            RpcError::new(WALLET_ERROR, "a wallet is already loaded").with_reason("wallet_exists")
        );
    }
    let creating = super::creation(svc)?;
    let aside = ltr_wallet::cosigner::set_cosigner_keys_aside(svc.dir())
        .map_err(|e| wallet_err(&e))?
        .ok_or_else(|| {
            RpcError::new(
                WALLET_ERROR,
                "no cosigner keys wait for their shared wallet",
            )
            .with_reason("no_multisig_keys")
        })?;
    drop(creating);
    tracing::info!(file = %aside.display(), "cosigner keys set aside");
    Ok(json!({ "kept_as": aside.file_name().and_then(|n| n.to_str()) }))
}

/// `discardmultisigwallet` (`password`, `setup_id`): a shared wallet made from a wrong setup is taken
/// away, only while no payment ever reached it ([`Wallet::set_unused_multisig_aside`]): its cosigner
/// keys wait again for their shared wallet, with the same words, password and bundle, and its own
/// files stay in the wallet directory under another name (`kept_as`). `setup_id`: the fingerprint of
/// the wallet meant, all 40 digits.
#[cfg(feature = "native")]
pub(super) fn discard_wallet(svc: &dyn Host, p: &Params<'_>) -> R {
    let password = p.str(0, "password")?;
    let expected = p.str(1, "setup_id")?;
    // Before the password is checked, as [`Host::create_lock`] says, and before the wallet is looked
    // at: the one named is the one taken away.
    let creating = super::creating(svc);
    let w = required(svc)?;
    let id = lock(&w).multisig_ids().map(|i| i.setup.clone());
    drop(w);
    check_setup_id(&id.ok_or_else(not_multisig)?, Some(expected))?;
    let aside = svc.passwords().check("discardmultisigwallet", || {
        svc.uninstall(&creating, &mut |w: &mut Wallet| {
            w.set_unused_multisig_aside(password)
        })
    })?;
    drop(creating);
    tracing::info!(file = %aside.display(), "a shared wallet was taken away: its cosigner keys wait again");
    Ok(json!({ "kept_as": aside.file_name().and_then(|n| n.to_str()) }))
}

fn not_multisig() -> RpcError {
    RpcError::new(WALLET_ERROR, "not a shared (multisig) wallet").with_reason("not_multisig")
}

/// The keys of the cosigner keys waiting for their wallet, opened with `password` (parameter 2).
#[cfg(feature = "native")]
fn waiting_keys(
    svc: &dyn Host,
    p: &Params<'_>,
    start: u32,
    count: u32,
) -> Result<Vec<WatchKey>, RpcError> {
    if !ltr_wallet::cosigner::cosigner_keys_exist(svc.dir()) {
        return Err(required(svc)
            .err()
            .unwrap_or_else(|| RpcError::internal("no wallet")));
    }
    let password = p.str(2, "password")?;
    let (m, passphrase) = svc.passwords().check("exportmultisigkeys", || {
        ltr_wallet::cosigner::open_cosigner_keys(svc.dir(), svc.network(), password)
    })?;
    Ok(ltr_wallet::multisig::multisig_keys(
        &m.to_seed(&passphrase),
        svc.network(),
        start,
        count,
    ))
}

#[cfg(not(feature = "native"))]
fn waiting_keys(svc: &dyn Host, _: &Params<'_>, _: u32, _: u32) -> Result<Vec<WatchKey>, RpcError> {
    Err(required(svc)
        .err()
        .unwrap_or_else(|| RpcError::internal("no wallet")))
}

/// The digits of a setup's fingerprint ([`MultisigSetup::id`]).
const SETUP_ID_DIGITS: usize = 40;

/// Refuse a setup whose fingerprint `id` is not `expected`: a setup backup's, or the one the other
/// cosigners read out (its groups may be apart). All 40 digits are compared: any other length is
/// refused as such (`setup_id_length`, with the `digits` given and `needed`), never compared with a
/// part of the fingerprint. Another setup's is `setup_id_mismatch`, with both fingerprints.
fn check_setup_id(id: &str, expected: Option<&str>) -> Result<(), RpcError> {
    let Some(want) = expected else {
        return Ok(());
    };
    let want: String = want.split_whitespace().collect();
    let digits = want.chars().count();
    if digits != SETUP_ID_DIGITS {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            format!(
                "a setup's fingerprint has {SETUP_ID_DIGITS} digits, and the one given has \
                 {digits}: use the current version on every device and compare all \
                 {SETUP_ID_DIGITS}"
            ),
        )
        .with_reason("setup_id_length")
        .with_data("digits", json!(digits))
        .with_data("needed", json!(SETUP_ID_DIGITS)));
    }
    if want.eq_ignore_ascii_case(id) {
        return Ok(());
    }
    Err(RpcError::new(
        INVALID_PARAMETER,
        format!(
            "the setup's fingerprint is {id}, not {want}: the bundles, their order or the threshold \
             differ from the setup that fingerprint names"
        ),
    )
    .with_reason("setup_id_mismatch")
    .with_data("setup_id", json!(id))
    .with_data("expected", json!(want)))
}

/// A page writes a setup only with the fingerprint its screen showed and the cosigners compared.
fn setup_id_needed() -> RpcError {
    RpcError::new(
        INVALID_PARAMETER,
        "give setup_id, the fingerprint the cosigners compared (the dry run's): the web wallet \
         writes a shared wallet only for the setup its screen showed",
    )
    .with_reason("setup_id_needed")
}

/// Words and their passphrase.
#[cfg(feature = "native")]
type Signer = (Mnemonic, zeroize::Zeroizing<String>);

/// The words a cosigner's wallet signs with: this device's waiting keys (`own_keys`, opened with
/// their password, counted as a password attempt), or the `words` given; none for a coordinator.
/// `words.kind` then names the key file they were read from.
#[cfg(feature = "native")]
fn open_signer(
    svc: &dyn Host,
    own_keys: bool,
    password: Option<&str>,
    words: &mut Words,
    passphrase: &str,
) -> Result<Option<Signer>, RpcError> {
    if own_keys {
        let password = password
            .ok_or_else(|| RpcError::params("own_keys needs the password they were made with"))?;
        let network = svc.network();
        let (signer, id) = svc.passwords().check("createmultisig", || {
            ltr_wallet::cosigner::open_keys_file(svc.dir(), network, password)
        })?;
        if let MultisigWords::Own { file, .. } = &mut words.kind {
            *file = Some(id);
        }
        return Ok(Some(signer));
    }
    Ok(words
        .given
        .take()
        .map(|m| (m, zeroize::Zeroizing::new(passphrase.to_owned()))))
}

/// The order the wallet's cosigners stand in.
#[cfg(feature = "native")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    /// As their bundles were given.
    Given,
    /// By their key ids ([`bundle_key_id`]): the same on every device given the same bundles.
    ByKeyId,
}

/// The setup `createmultisig` makes of the bundles given.
#[cfg(feature = "native")]
struct Made {
    /// The setup in the order the bundles were given: what refusals and [`Made::own_slot`] count by.
    given: MultisigSetup,
    /// The setup of the wallet, and its bundles in its order.
    setup: MultisigSetup,
    bundles: Vec<Vec<WatchKey>>,
    /// The place each of the wallet's cosigners had among the bundles given.
    order: Vec<usize>,
}

#[cfg(feature = "native")]
impl Made {
    /// The setup of `bundles`, its cosigners standing as `stand` says.
    fn new(
        threshold: u8,
        mut bundles: Vec<Vec<WatchKey>>,
        stand: Order,
        network: Network,
    ) -> Result<Self, WalletError> {
        let given = MultisigSetup::new(threshold, &bundles, network)?;
        let mut order: Vec<usize> = (0..bundles.len()).collect();
        if stand == Order::Given {
            return Ok(Self {
                setup: given.clone(),
                given,
                bundles,
                order,
            });
        }
        let ids: Vec<Option<String>> = bundles.iter().map(|b| bundle_key_id(b)).collect();
        order.sort_by(|a, b| ids.get(*a).cmp(&ids.get(*b)));
        let bundles: Vec<Vec<WatchKey>> = order
            .iter()
            .filter_map(|&i| bundles.get_mut(i).map(std::mem::take))
            .collect();
        Ok(Self {
            setup: MultisigSetup::new(threshold, &bundles, network)?,
            given,
            bundles,
            order,
        })
    }

    /// The place in the wallet's setup of the cosigner whose words are `seed`'s.
    fn own_slot(&self, seed: &[u8; 64], network: Network) -> Result<Option<usize>, WalletError> {
        let slot = self.given.signer_slot(seed, network)?;
        Ok(self.order.iter().position(|&i| i == slot))
    }
}

/// What `createmultisig` was asked for, but for the bundles.
#[cfg(feature = "native")]
struct Asked<'a> {
    password: Option<&'a str>,
    birth: u32,
    own_keys: bool,
    dry_run: bool,
    setup_id: Option<&'a str>,
    stand: Order,
    restore: bool,
}

#[cfg(feature = "native")]
impl<'a> Asked<'a> {
    fn read(p: &Params<'a>) -> Result<Self, RpcError> {
        Ok(Self {
            password: p.opt_str(2, "password")?,
            birth: u32::try_from(p.opt_u64(5, "birth_height")?.unwrap_or(0))
                .map_err(|_| RpcError::params("birth_height too large"))?,
            own_keys: p.opt_bool(7, "own_keys")?.unwrap_or(false),
            dry_run: p.opt_bool(8, "dry_run")?.unwrap_or(false),
            setup_id: p.opt_str(9, "setup_id")?,
            stand: match p.opt_bool(10, "by_key_id")? {
                Some(true) => Order::ByKeyId,
                _ => Order::Given,
            },
            restore: p.opt_bool(11, "restore")?.unwrap_or(false),
        })
    }
}

/// `createmultisig` (`threshold`, `cosigners`, `password`?, `mnemonic`? (or `shares`),
/// `passphrase`?, `birth_height`?, `encrypt_db`?, `own_keys`?, `dry_run`?, `setup_id`?,
/// `by_key_id`?, `restore`?): a shared wallet, only where no wallet is loaded. With `own_keys` (and
/// their `password`) this device's cosigner wallet from its waiting keys ([`create_keys`], removed
/// once the wallet holds them); with `mnemonic`, or the sheets of split recovery words (`shares`),
/// and a `password`, that cosigner's wallet; with neither, a coordinator that watches and builds.
/// `by_key_id`: the cosigners in the order of their key ids, not in the order given, so that every
/// device makes the same setup of the same bundles. `restore`: a wallet used before, which hands
/// out no address until its scan is done ([WAL-8]). `setup_id`: refused ([`check_setup_id`]) unless
/// the setup's fingerprint is that one (a setup backup's, or the one the other cosigners read out).
/// `dry_run`: every check, the answer, and nothing written. `from_page` (a browser session): never a
/// coordinator, but for a dry run (`cosigner_keys_needed`); the wallet is written only with the
/// `setup_id` the cosigners compared (`setup_id_needed`): the dry run's, so what is written is the
/// setup the screen showed; words given are a restore's; and a wallet from the device's own new keys
/// keeps the record of words not yet checked, if they were not, so the page may show them again
/// until they are ([`MultisigWords::Own`]).
#[cfg(feature = "native")]
pub(super) fn create(svc: &dyn Host, p: &Params<'_>, from_page: bool) -> R {
    if svc.wallet().is_some() {
        return Err(
            RpcError::new(WALLET_ERROR, "a wallet is already loaded").with_reason("wallet_exists")
        );
    }
    let threshold = p
        .opt_u64(0, "threshold")?
        .ok_or_else(|| RpcError::params("threshold is required"))?;
    let threshold = u8::try_from(threshold).map_err(|_| RpcError::params("threshold too large"))?;
    let bundles = cosigner_bundles(svc, p, 1)?;
    let words = super::sheets::words_or_sheets(p, 3, "mnemonic")?;
    let passphrase = p.opt_str(4, "passphrase")?.unwrap_or("");
    let options = super::create_options(svc, p, 6)?;
    let asked = Asked::read(p)?;
    let mut words = what_words(svc, &asked, words, from_page)?;
    // The setup first: its own checks need no password.
    let network = svc.network();
    let made = Made::new(threshold, bundles, asked.stand, network).map_err(|e| wallet_err(&e))?;
    let ids = made.setup.ids();
    check_setup_id(&ids.setup, asked.setup_id)?;
    let signer = open_signer(svc, asked.own_keys, asked.password, &mut words, passphrase)?;
    let own_slot = match &signer {
        Some((m, pp)) => made
            .own_slot(&m.to_seed(pp), network)
            .map_err(|e| wallet_err(&e))?,
        None => None,
    };
    if asked.dry_run {
        let mut v = setup_json(&made.setup, &ids, own_slot, network);
        set(&mut v, "dry_run", json!(true));
        return Ok(v);
    }
    if from_page && asked.setup_id.is_none() {
        return Err(setup_id_needed());
    }
    let signer_ref = match (&signer, asked.password) {
        (Some((m, pp)), Some(pw)) => Some((pw, m, pp.as_str())),
        (Some(_), None) => return Err(RpcError::params("a cosigner's wallet needs a password")),
        (None, _) => None,
    };
    let creating = super::creation(svc)?;
    let mut w = Wallet::create_multisig_as(
        svc.dir(),
        network,
        threshold,
        &made.bundles,
        signer_ref,
        asked.birth,
        options,
        words.kind,
    )
    .map_err(|e| wallet_err(&e))?;
    let restored = words.kind == MultisigWords::Restored;
    // Made from its setup file: the person has it. Without the note the pages ask for it again.
    if restored
        && asked.setup_id.is_some()
        && let Err(e) = w.record_setup_saved()
    {
        tracing::warn!(error = %e, "the shared wallet is restored, but not noted as having its setup file saved");
    }
    let own_slot = w.own_slot();
    let answer = wallet_setup_json(&w);
    // The wallet holds the waiting keys it was made from.
    w.remove_taken_keys();
    // Last: of a locked wallet with an encrypted database nothing above can be read.
    w.lock();
    svc.install(w);
    drop(creating);
    tracing::info!(?own_slot, restored, "shared wallet created (locked)");
    let mut v = answer.unwrap_or(Value::Null);
    set(&mut v, "birth_height", json!(asked.birth));
    set(&mut v, "restored", json!(restored));
    Ok(v)
}

/// The words given to `createmultisig`, and what they are to the wallet.
#[cfg(feature = "native")]
struct Words {
    given: Option<Mnemonic>,
    kind: MultisigWords,
}

/// Check who asks for what: `own_keys` or words, not both, and never a coordinator from a page.
#[cfg(feature = "native")]
fn what_words(
    svc: &dyn Host,
    asked: &Asked<'_>,
    given: Option<Mnemonic>,
    from_page: bool,
) -> Result<Words, RpcError> {
    if asked.own_keys && given.is_some() {
        return Err(RpcError::params(
            "give own_keys (this device's waiting keys) or mnemonic, not both",
        ));
    }
    if from_page && !asked.dry_run && !asked.own_keys && given.is_none() {
        return Err(RpcError::new(
            INVALID_PARAMETER,
            "the web wallet makes a shared wallet only as one of its cosigners (own_keys or \
             mnemonic): a coordinator that holds no key is made from the command line",
        )
        .with_reason("cosigner_keys_needed"));
    }
    let kind = if asked.own_keys {
        MultisigWords::Own {
            unchecked: from_page
                && ltr_wallet::cosigner::cosigner_keys_state(svc.dir())
                    .is_some_and(|s| s.unchecked),
            // Known once they are opened ([`open_signer`]).
            file: None,
        }
    } else if asked.restore || (from_page && given.is_some()) {
        MultisigWords::Restored
    } else {
        MultisigWords::Given
    };
    Ok(Words { given, kind })
}

/// `importmultisigkeys` (`cosigners`, `dry_run`?, `setup_id`?): later batches, one per cosigner in
/// setup order, to extend the window of addresses. A cosigner's wallet needs to be unlocked (it
/// checks its own keys against its words); for a caller with an unlock of its own (`own`, a browser
/// session) only that unlock, and never a wallet without one, a coordinator's included. The answer
/// is the new setup ([`setup_json`]: its new fingerprint, for the cosigners to compare), `added` and
/// `keys_left`; with `dry_run` the same, and nothing written. `setup_id`: the new setup's
/// fingerprint as it was compared; another one's is refused before anything is written
/// ([`check_setup_id`]). A browser session must give it (`setup_id_needed`), but for a dry run. Any
/// other wallet than a shared one is refused (`not_multisig`). Blocks already scanned are scanned
/// again when the batch adds addresses: another device may have handed one out before.
pub(super) fn import_keys(svc: &dyn Host, p: &Params<'_>, own: Option<&UnlockOrigin>) -> R {
    let bundles = cosigner_bundles(svc, p, 0)?;
    let dry_run = p.opt_bool(1, "dry_run")?.unwrap_or(false);
    let expected = p.opt_str(2, "setup_id")?;
    let w = required(svc)?;
    let mut g = lock(&w);
    // By its kind: a locked wallet with an encrypted database does not show its setup.
    if g.kind() != WalletKind::Multisig {
        return Err(not_multisig());
    }
    refuse_without_unlock(&mut g, own)?;
    if dry_run {
        let before = g.multisig().map_or(0, key_count);
        let setup = g
            .preview_multisig_keys(&bundles)
            .map_err(|e| wallet_err(&e))?;
        let ids = setup.ids();
        check_setup_id(&ids.setup, expected)?;
        let mut v = setup_json(&setup, &ids, g.own_slot(), g.network());
        set(
            &mut v,
            "added",
            json!(key_count(&setup).saturating_sub(before)),
        );
        set(&mut v, "dry_run", json!(true));
        return Ok(v);
    }
    drop(g);
    if own.is_some() && expected.is_none() {
        return Err(setup_id_needed());
    }
    let mut done = Err(RpcError::internal("the keys were not added"));
    svc.change_watched(&w, &mut |g| done = add_keys(g, &bundles, expected, own));
    done
}

/// Add `bundles` to `g`'s setup, if they make the one with the fingerprint `expected`: the answer of
/// [`import_keys`].
fn add_keys(
    g: &mut Wallet,
    bundles: &[Vec<WatchKey>],
    expected: Option<&str>,
    own: Option<&UnlockOrigin>,
) -> R {
    refuse_without_unlock(g, own)?;
    let added = g
        .import_multisig_keys_if(bundles, |ids| check_setup_id(&ids.setup, expected))
        .map_err(|e| wallet_err(&e))??;
    let [receive, change] = g.keys_left();
    let mut v = wallet_setup_json(g).unwrap_or(Value::Null);
    set(&mut v, "added", json!(added));
    set(
        &mut v,
        "keys_left",
        json!({ "receive": receive, "change": change }),
    );
    Ok(v)
}

/// Refuse a caller with an unlock of its own (`own`, a browser session) unless that unlock is the
/// wallet's now.
fn refuse_without_unlock(g: &mut Wallet, own: Option<&UnlockOrigin>) -> Result<(), RpcError> {
    refuse_unlocked_elsewhere(g, own)?;
    if own.is_some() && g.is_locked() {
        return Err(wallet_err(&WalletError::Locked));
    }
    Ok(())
}

fn key_count(s: &MultisigSetup) -> usize {
    s.cosigners.iter().flatten().map(Vec::len).sum()
}

/// `recordsetupsaved`: the person saved the shared wallet's setup file, so `getwalletinfo` says
/// `multisig.setup_saved` until a later batch of keys changes the setup.
pub(super) fn record_setup_saved(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let mut g = lock(&w);
    if g.multisig().is_none() {
        return Err(not_multisig());
    }
    g.record_setup_saved().map_err(|e| wallet_err(&e))?;
    Ok(Value::Null)
}

/// `exportmultisigsetup`: the loaded shared wallet's setup as a backup file (`format`
/// `lataris-multisig-setup`, `version` 1): the network, the threshold, the fingerprint and every
/// cosigner's bundle in setup order, as `createmultisig` takes them (`threshold`, `cosigners`,
/// `setup_id`). Public keys only. With any two cosigners' recovery words it is all a 2-of-3
/// needs again: the keys of the other cosigners cannot be derived from words.
pub(super) fn export_setup(svc: &dyn Host) -> R {
    let w = required(svc)?;
    let g = lock(&w);
    let network = g.network();
    let setup = g.multisig().ok_or_else(not_multisig)?;
    let cosigners: Vec<Value> = (0..setup.n())
        .filter_map(|slot| setup.bundle(slot, network))
        .map(|keys| watch_bundle_json(network, &keys))
        .collect();
    Ok(json!({
        "format": SETUP_BACKUP_FORMAT,
        "version": 1,
        "network": network.name(),
        "threshold": setup.threshold,
        "setup_id": g.multisig_ids().map(|i| i.setup.as_str()),
        "cosigners": cosigners,
    }))
}
