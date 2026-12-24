//! A watch-only export as animated-QR frames: how an offline signer (the Android app's offline
//! signer mode, docs/SIGNER.md, "A phone as offline signer") hands its public keys to a watch-only
//! wallet on a computer by camera, with no cable and no network.
//!
//! The keys are those of a [WAL-6] bundle, written compactly (an ML-DSA-65 public key is 1,952
//! bytes, so hex in JSON would double the frames to read):
//!
//! ```text
//! export = "ltrw" 0xFF ‖ version u8 (1) ‖ genesis_hash (32) ‖ count u32 LE
//!        ‖ count × (path as 5 × u32 LE, indexes without the hardened bit ‖ public key (1,952))
//! ```
//!
//! and travel as the frames of [WAL-10] with their own first field, `LTRW` instead of `LTRP`, so
//! a reader never takes one for the other:
//!
//! ```text
//! LTRW/<seq>/<total>/<checksum8>/<payload>
//! ```
//!
//! with every rule of [WAL-10] (sizes, any order, copies, the checksum over the whole export, at most
//! 1 MiB). A reader refuses an export of another network (its genesis hash), another version, no
//! keys, trailing bytes, a path that is not a single-key [WAL-2] path of that network (purpose 204,
//! its coin type, account 0, change 0 or 1, every index below 2^31), and a path or key given twice.
//! It is not in SPEC: the computer turns it into the [WAL-6] keys it holds, and a watch-only wallet
//! made from it is the same as one made from the bundle file.
//!
//! A cosigner's multisig bundle ([WAL-7]) travels the same way ([`multisig_frames`]), with every
//! path in account 1 instead of 0. Each reader takes only its own account: a watch-only reader
//! refuses a multisig bundle, and the multisig reader ([`keys_from_multisig_frames`]) a watch-only
//! export, so neither is ever taken for the other.

use ltr_crypto::mldsa::{PUBLIC_KEY_LEN, PublicKey};
use ltr_primitives::Network;

use crate::derive::{KeyPath, coin_type};
use crate::error::{Result, WalletError};
use crate::frames::{FRAME_PREFIX, MAX_TRANSPORT_BYTES, decode_frames, encode_frames};
use crate::wallet::WatchKey;

/// The first field of every frame of a watch-only export.
pub const WATCH_FRAME_PREFIX: &str = "LTRW";
/// The first bytes of an export.
pub const WATCH_EXPORT_MAGIC: &[u8; 5] = b"ltrw\xff";
/// The export's version.
pub const WATCH_EXPORT_VERSION: u8 = 1;
/// Bytes of one key in an export: its path and its public key.
pub const WATCH_EXPORT_KEY_BYTES: usize = 20 + PUBLIC_KEY_LEN;
/// Bytes before the first key: magic, version, genesis hash, count.
const HEADER_BYTES: usize = 5 + 1 + 32 + 4;
/// The most keys one export carries: what fits in the 1 MiB of [WAL-10].
pub const MAX_WATCH_EXPORT_KEYS: usize =
    (MAX_TRANSPORT_BYTES - HEADER_BYTES) / WATCH_EXPORT_KEY_BYTES;
// The most keys fit in the transport; one more does not.
const _: () =
    assert!(HEADER_BYTES + MAX_WATCH_EXPORT_KEYS * WATCH_EXPORT_KEY_BYTES <= MAX_TRANSPORT_BYTES);
const _: () = assert!(
    HEADER_BYTES + (MAX_WATCH_EXPORT_KEYS + 1) * WATCH_EXPORT_KEY_BYTES > MAX_TRANSPORT_BYTES
);

/// Why an export (or its frames) is refused: `watch_export_invalid`, with the English detail.
fn invalid(m: impl Into<String>) -> WalletError {
    WalletError::reasoned(
        "watch_export_invalid",
        format!("watch-only export: {}", m.into()),
    )
}

/// The export of `keys` for `network` (see the module's documentation). Refused: no keys, more
/// than [`MAX_WATCH_EXPORT_KEYS`], a key without a path or with a path that is not a single-key
/// path of `network`.
pub fn encode_watch_export(network: Network, keys: &[WatchKey]) -> Result<Vec<u8>> {
    encode_export(network, keys, 0)
}

/// [`encode_watch_export`] of keys of `account` (0: a watch-only export; 1: a cosigner's
/// multisig bundle, [WAL-7]).
fn encode_export(network: Network, keys: &[WatchKey], account: u32) -> Result<Vec<u8>> {
    if keys.is_empty() {
        return Err(invalid("no keys"));
    }
    if keys.len() > MAX_WATCH_EXPORT_KEYS {
        return Err(invalid(format!(
            "{} keys is more than the {MAX_WATCH_EXPORT_KEYS} one export carries",
            keys.len()
        )));
    }
    let count = u32::try_from(keys.len()).map_err(|_| invalid("too many keys"))?;
    let mut out = Vec::with_capacity(HEADER_BYTES + keys.len() * WATCH_EXPORT_KEY_BYTES);
    out.extend_from_slice(WATCH_EXPORT_MAGIC);
    out.push(WATCH_EXPORT_VERSION);
    out.extend_from_slice(crate::genesis_hash(network).as_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    for k in keys {
        let path = k.path.ok_or_else(|| invalid("a key without its path"))?;
        check_path(&path, network, account)?;
        for e in path.elements() {
            out.extend_from_slice(&e.to_le_bytes());
        }
        out.extend_from_slice(k.public_key.as_bytes());
    }
    Ok(out)
}

/// A path of `network` in `account`: its coin type, and account 0 (single-key addresses) or 1
/// (multisig keys).
fn check_path(path: &KeyPath, network: Network, account: u32) -> Result<()> {
    if path.coin != coin_type(network) {
        return Err(WalletError::reasoned(
            "watch_export_wrong_network",
            format!("watch-only export: key {path} is for another network"),
        ));
    }
    if path.account != account {
        return Err(invalid(if account == 0 {
            format!("key {path} is not a single-key address")
        } else {
            format!("key {path} is not a multisig key")
        }));
    }
    Ok(())
}

/// The keys of an export for `network` (see the module's documentation for what is refused).
pub fn decode_watch_export(bytes: &[u8], network: Network) -> Result<Vec<WatchKey>> {
    decode_export(bytes, network, 0)
}

/// [`decode_watch_export`] of keys of `account` only.
fn decode_export(bytes: &[u8], network: Network, account: u32) -> Result<Vec<WatchKey>> {
    let (head, rest) = bytes
        .split_at_checked(HEADER_BYTES)
        .ok_or_else(|| invalid("too short"))?;
    let (magic, head) = head.split_at(WATCH_EXPORT_MAGIC.len());
    if magic != WATCH_EXPORT_MAGIC {
        return Err(invalid("not a Lataris watch-only export"));
    }
    let (version, head) = head.split_at(1);
    if version != [WATCH_EXPORT_VERSION] {
        return Err(invalid("an export version this wallet does not read"));
    }
    let (genesis, count) = head.split_at(32);
    if genesis != crate::genesis_hash(network).as_bytes().as_slice() {
        return Err(WalletError::reasoned(
            "watch_export_wrong_network",
            format!(
                "watch-only export: it is for another network, not {}",
                network.name()
            ),
        ));
    }
    let count = usize::try_from(u32::from_le_bytes(
        <[u8; 4]>::try_from(count).map_err(|_| invalid("count"))?,
    ))
    .map_err(|_| invalid("count"))?;
    if count == 0 {
        return Err(invalid("no keys"));
    }
    if count > MAX_WATCH_EXPORT_KEYS || rest.len() != count * WATCH_EXPORT_KEY_BYTES {
        return Err(invalid(
            "its length does not match its count of keys (damaged, or bytes after the last key)",
        ));
    }
    let mut paths = std::collections::BTreeSet::new();
    let mut programs = std::collections::BTreeSet::new();
    let mut keys = Vec::with_capacity(count);
    for chunk in rest.as_chunks::<WATCH_EXPORT_KEY_BYTES>().0 {
        let (raw_path, pk) = chunk.split_at(20);
        let mut e = [0u32; 5];
        for (slot, b) in e.iter_mut().zip(raw_path.as_chunks::<4>().0) {
            *slot = u32::from_le_bytes(*b);
        }
        let path = KeyPath::from_elements(e)
            .ok_or_else(|| invalid("a key path that is not a wallet path"))?;
        check_path(&path, network, account)?;
        let public_key = PublicKey::from_slice(pk).map_err(|_| invalid("a public key"))?;
        if !paths.insert(path) {
            return Err(invalid(format!("key {path} is given twice")));
        }
        if !programs.insert(*ltr_primitives::lock::p2pqh_program(&public_key).as_bytes()) {
            return Err(invalid("one public key is given twice"));
        }
        keys.push(WatchKey {
            path: Some(path),
            public_key,
        });
    }
    Ok(keys)
}

/// The frames of the export of `keys` for `network`, `frame_bytes` bytes each (1 to 2,500).
pub fn watch_frames(
    network: Network,
    keys: &[WatchKey],
    frame_bytes: usize,
) -> Result<Vec<String>> {
    frames_of(network, keys, frame_bytes, 0)
}

/// The frames of a cosigner's multisig bundle ([WAL-7]): the same export and frames as
/// [`watch_frames`], of account-1 keys. A watch-only reader refuses them, and
/// [`keys_from_multisig_frames`] refuses a watch-only export.
pub fn multisig_frames(
    network: Network,
    keys: &[WatchKey],
    frame_bytes: usize,
) -> Result<Vec<String>> {
    frames_of(network, keys, frame_bytes, 1)
}

fn frames_of(
    network: Network,
    keys: &[WatchKey],
    frame_bytes: usize,
    account: u32,
) -> Result<Vec<String>> {
    let bytes = encode_export(network, keys, account)?;
    let frames = encode_frames(&bytes, frame_bytes).map_err(|e| invalid(e.to_string()))?;
    Ok(frames
        .into_iter()
        .map(|f| match f.strip_prefix(FRAME_PREFIX) {
            Some(rest) => format!("{WATCH_FRAME_PREFIX}{rest}"),
            None => f,
        })
        .collect())
}

/// Whether `text` is a frame of a watch-only export (by its first field only).
pub fn is_watch_frame(text: &str) -> bool {
    text.trim_start()
        .starts_with(&format!("{WATCH_FRAME_PREFIX}/"))
}

/// The keys the frames of one export carry, for `network`: every frame, in any order, copies
/// allowed, under the rules of [WAL-10]. A frame that is not `LTRW/…` (a PSLT's `LTRP/…`, say)
/// is refused.
pub fn keys_from_watch_frames<'a>(
    frames: impl IntoIterator<Item = &'a str>,
    network: Network,
) -> Result<Vec<WatchKey>> {
    keys_from_frames(frames, network, 0)
}

/// The keys of a cosigner's multisig bundle read as frames ([`multisig_frames`]).
pub fn keys_from_multisig_frames<'a>(
    frames: impl IntoIterator<Item = &'a str>,
    network: Network,
) -> Result<Vec<WatchKey>> {
    keys_from_frames(frames, network, 1)
}

fn keys_from_frames<'a>(
    frames: impl IntoIterator<Item = &'a str>,
    network: Network,
    account: u32,
) -> Result<Vec<WatchKey>> {
    let mut as_pslt_frames = Vec::new();
    for f in frames {
        let t = f.trim();
        let rest = t
            .strip_prefix(WATCH_FRAME_PREFIX)
            .filter(|r| r.starts_with('/'))
            .ok_or_else(|| invalid("a frame that is not part of a watch-only export (LTRW/)"))?;
        // The same frame rules as a PSLT's ([WAL-10]): read by that reader under its own first field.
        as_pslt_frames.push(format!("{FRAME_PREFIX}{rest}"));
    }
    if as_pslt_frames.is_empty() {
        return Err(invalid("no frame read"));
    }
    let bytes = decode_frames(as_pslt_frames.iter().map(String::as_str)).map_err(|e| {
        invalid(
            e.to_string()
                .replace("PSLT frame: ", "")
                .replace("PSLT", "export"),
        )
    })?;
    decode_export(&bytes, network, account)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::derive::{KeyChain, derive_key};

    fn keys(network: Network, n: u32) -> Vec<WatchKey> {
        let seed = [7u8; 64];
        let mut out = Vec::new();
        for chain in KeyChain::ALL {
            for index in 0..n {
                let path = KeyPath::new(network, chain, index);
                out.push(WatchKey {
                    path: Some(path),
                    public_key: derive_key(&seed, &path).public_key(),
                });
            }
        }
        out
    }

    fn reason(e: &WalletError) -> &'static str {
        match e {
            WalletError::Reasoned { reason, .. } => reason,
            other => panic!("not a reasoned refusal: {other}"),
        }
    }

    #[test]
    fn an_export_goes_through_frames_in_any_order_and_back() {
        let k = keys(Network::Regtest, 3);
        let mut frames = watch_frames(Network::Regtest, &k, 1_000).unwrap();
        assert!(frames.len() > 1);
        assert!(
            frames
                .iter()
                .all(|f| f.starts_with("LTRW/") && is_watch_frame(f))
        );
        // Every character is in the QR alphanumeric set.
        assert!(frames.iter().all(|f| {
            f.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'/')
        }));
        frames.reverse();
        let copy = frames[0].clone();
        frames.push(copy);
        let back =
            keys_from_watch_frames(frames.iter().map(String::as_str), Network::Regtest).unwrap();
        assert_eq!(back, k);
        // The bytes: header, then path and key per key.
        let bytes = encode_watch_export(Network::Regtest, &k).unwrap();
        assert_eq!(bytes.len(), 42 + 6 * WATCH_EXPORT_KEY_BYTES);
        assert_eq!(&bytes[..6], b"ltrw\xff\x01");
        assert_eq!(&bytes[38..42], &6u32.to_le_bytes());
        assert_eq!(&bytes[42..46], &204u32.to_le_bytes());
    }

    #[test]
    fn another_network_is_refused_by_its_genesis_and_by_its_paths() {
        let k = keys(Network::Regtest, 1);
        let bytes = encode_watch_export(Network::Regtest, &k).unwrap();
        // Devnet and regtest share the coin type; the genesis hash tells them apart.
        let e = decode_watch_export(&bytes, Network::Devnet).unwrap_err();
        assert_eq!(reason(&e), "watch_export_wrong_network", "{e}");
        let e = decode_watch_export(&bytes, Network::Main).unwrap_err();
        assert_eq!(reason(&e), "watch_export_wrong_network", "{e}");
        // A main key written into a regtest export.
        let main = keys(Network::Main, 1);
        let e = encode_watch_export(Network::Regtest, &main).unwrap_err();
        assert_eq!(reason(&e), "watch_export_wrong_network", "{e}");
        let mut forged = bytes[..42].to_vec();
        forged.extend_from_slice(&bytes[42..]);
        forged[46..50].copy_from_slice(&0u32.to_le_bytes()); // coin type 0: main's
        let e = decode_watch_export(&forged, Network::Regtest).unwrap_err();
        assert_eq!(reason(&e), "watch_export_wrong_network", "{e}");
    }

    #[test]
    fn damaged_or_odd_exports_are_refused() {
        let k = keys(Network::Regtest, 2);
        let bytes = encode_watch_export(Network::Regtest, &k).unwrap();
        let refuse = |b: &[u8]| reason(&decode_watch_export(b, Network::Regtest).unwrap_err());
        // Trailing bytes, a missing byte, another version, another magic, no keys.
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(refuse(&longer), "watch_export_invalid");
        assert_eq!(refuse(&bytes[..bytes.len() - 1]), "watch_export_invalid");
        let mut v2 = bytes.clone();
        v2[5] = 2;
        assert_eq!(refuse(&v2), "watch_export_invalid");
        let mut magic = bytes.clone();
        magic[0] = b'L';
        assert_eq!(refuse(&magic), "watch_export_invalid");
        let mut none = bytes[..42].to_vec();
        none[38..42].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(refuse(&none), "watch_export_invalid");
        assert_eq!(refuse(b"ltrw"), "watch_export_invalid");
        // A multisig key (account 1), a hardened bit in an index, a purpose other than 204.
        for (at, value) in [(50, 1u32), (58, 1 << 31), (42, 44)] {
            let mut b = bytes.clone();
            b[at..at + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(refuse(&b), "watch_export_invalid", "byte {at}");
        }
        // One path twice: the second key moved to the first key's path.
        let mut twice = bytes.clone();
        let second = 42 + WATCH_EXPORT_KEY_BYTES;
        let first_path = bytes[42..62].to_vec();
        twice[second..second + 20].copy_from_slice(&first_path);
        assert_eq!(refuse(&twice), "watch_export_invalid");
        // One key twice, under two paths.
        let mut same = bytes.clone();
        let first_key = bytes[62..42 + WATCH_EXPORT_KEY_BYTES].to_vec();
        same[second + 20..second + WATCH_EXPORT_KEY_BYTES].copy_from_slice(&first_key);
        assert_eq!(refuse(&same), "watch_export_invalid");
        // Nothing to encode, and a key without its path.
        assert!(encode_watch_export(Network::Regtest, &[]).is_err());
        let pathless = vec![WatchKey {
            path: None,
            ..k[0].clone()
        }];
        assert!(encode_watch_export(Network::Regtest, &pathless).is_err());
    }

    #[test]
    fn frames_follow_the_rules_of_wal_10_under_their_own_prefix() {
        let k = keys(Network::Regtest, 2);
        let frames = watch_frames(Network::Regtest, &k, 2_500).unwrap();
        let read = |list: &[String]| {
            keys_from_watch_frames(list.iter().map(String::as_str), Network::Regtest)
        };
        // A missing frame, a PSLT's frame, a frame of another export, an empty list.
        assert_eq!(
            reason(&read(&frames[1..]).unwrap_err()),
            "watch_export_invalid"
        );
        let pslt_frame = frames[0].replacen("LTRW", "LTRP", 1);
        let mut mixed = frames.clone();
        mixed[0] = pslt_frame;
        assert_eq!(reason(&read(&mixed).unwrap_err()), "watch_export_invalid");
        let other = watch_frames(Network::Regtest, &keys(Network::Regtest, 1), 2_500).unwrap();
        let mut two = frames.clone();
        two.push(other[0].clone());
        assert_eq!(reason(&read(&two).unwrap_err()), "watch_export_invalid");
        assert_eq!(reason(&read(&[]).unwrap_err()), "watch_export_invalid");
        assert!(!is_watch_frame("LTRP/1/1/00000000/AA"));
    }
}
