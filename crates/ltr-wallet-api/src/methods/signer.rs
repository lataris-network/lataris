//! An offline signer and its watch-only wallet (docs/SIGNER.md, "A phone as offline signer"): the
//! signer's public keys as animated-QR frames (`encodewatchframes`), and their reading on the
//! computer (`decodewatchframes`, and `createwatchonly` or `importwatchkeys` given the frames).

use std::collections::BTreeSet;

use ltr_json::error::RpcError;
use ltr_primitives::{Address, Network};
use ltr_wallet::watchframes::{MAX_WATCH_EXPORT_KEYS, keys_from_watch_frames, watch_frames};
use ltr_wallet::{KeyChain, WatchKey, parse_watch_keys};
use serde_json::{Value, json};

use super::{Host, Params, R, lock, required, wallet_err};

/// Keys per chain `encodewatchframes` exports by default.
pub const DEFAULT_SIGNER_EXPORT: u32 = 100;
/// The most keys per chain one export carries: both chains fit in one transport (1 MiB).
#[allow(clippy::cast_possible_truncation)] // 265: checked below
pub const MAX_SIGNER_EXPORT: u32 = (MAX_WATCH_EXPORT_KEYS / 2) as u32;
const _: () = assert!(MAX_SIGNER_EXPORT as usize == MAX_WATCH_EXPORT_KEYS / 2);
/// Export bytes per frame by default: about 1,600 characters, a QR code a computer's camera reads
/// from a phone's screen.
pub const DEFAULT_WATCH_FRAME_BYTES: usize = 1_000;

/// `encodewatchframes` (`count`?, `start`?, `frame_bytes`?): this HD wallet's public keys
/// `start..start + count` on each chain as the frames of a watch-only export. Keys past the key
/// pool need the wallet unlocked.
pub(super) fn encode_watch_frames(svc: &dyn Host, p: &Params<'_>) -> R {
    let count = p
        .opt_u64(0, "count")?
        .unwrap_or(u64::from(DEFAULT_SIGNER_EXPORT));
    let count = u32::try_from(count)
        .ok()
        .filter(|c| (1..=MAX_SIGNER_EXPORT).contains(c))
        .ok_or_else(|| RpcError::params(format!("count must be 1..={MAX_SIGNER_EXPORT}")))?;
    let start = u32::try_from(p.opt_u64(1, "start")?.unwrap_or(0))
        .map_err(|_| RpcError::params("start too large"))?;
    if start.checked_add(count).is_none_or(|end| end > 1 << 31) {
        return Err(RpcError::params("start too large"));
    }
    let frame_bytes = p
        .opt_u64(2, "frame_bytes")?
        .map_or(Ok(DEFAULT_WATCH_FRAME_BYTES), usize::try_from)
        .map_err(|_| RpcError::params("frame_bytes too large"))?;
    let w = required(svc)?;
    let mut g = lock(&w);
    let keys = g
        .export_watch_keys_range(start, count)
        .map_err(|e| wallet_err(&e))?;
    let network = g.network();
    drop(g);
    let frames = watch_frames(network, &keys, frame_bytes).map_err(|e| wallet_err(&e))?;
    let mut v = summary(network, &keys);
    if let Some(o) = v.as_object_mut() {
        o.insert("frames".into(), json!(frames));
    }
    Ok(v)
}

/// `decodewatchframes` (`frames`): what a watch-only export holds, for checking before a
/// watch-only wallet is made from it: its network, how many keys, the index range of each chain
/// and its first receive address.
pub(super) fn decode_watch_frames(svc: &dyn Host, p: &Params<'_>) -> R {
    let list = p
        .get(0, "frames")
        .filter(|v| texts(v).is_some())
        .ok_or_else(|| RpcError::params("frames must be a list of LTRW/… texts"))?;
    let keys = watch_keys_of(list, svc.network())?;
    Ok(summary(svc.network(), &keys))
}

/// The keys of a watch-key parameter: a [WAL-6] bundle (or a bare list of keys), or a list of the
/// `LTRW/` frames of a watch-only export.
pub(super) fn watch_keys_of(v: &Value, network: Network) -> Result<Vec<WatchKey>, RpcError> {
    // A list of texts is frames (a bundle's keys are objects); a text that is not `LTRW/` is
    // refused there.
    let frames = texts(v);
    match frames {
        Some(list) => {
            // Copies are allowed, so a few more texts than frames.
            if list.len() > 2 * ltr_wallet::frames::MAX_FRAMES {
                return Err(RpcError::params("too many frames"));
            }
            keys_from_watch_frames(list.iter().filter_map(Value::as_str), network)
                .map_err(|e| wallet_err(&e))
        }
        None => parse_watch_keys(v, network).map_err(|e| wallet_err(&e)),
    }
}

/// `v` as a list of one or more texts.
fn texts(v: &Value) -> Option<&Vec<Value>> {
    v.as_array()
        .filter(|l| !l.is_empty() && l.iter().all(Value::is_string))
}

/// What `keys` hold, by chain.
fn summary(network: Network, keys: &[WatchKey]) -> Value {
    let chain = |c: KeyChain| {
        let indexes: BTreeSet<u32> = keys
            .iter()
            .filter_map(|k| k.path)
            .filter(|p| p.chain == c)
            .map(|p| p.index)
            .collect();
        match (indexes.first(), indexes.last()) {
            (Some(&from), Some(&to)) => json!({
                "count": indexes.len(),
                "from": from,
                "to": to,
                "contiguous": u64::from(to - from) + 1 == indexes.len() as u64,
            }),
            _ => json!({ "count": 0, "from": null, "to": null, "contiguous": true }),
        }
    };
    let first = keys
        .iter()
        .filter(|k| k.path.is_some_and(|p| p.chain == KeyChain::Receive))
        .min_by_key(|k| k.path.map(|p| p.index))
        .and_then(|k| {
            Address::from_lock(&ltr_primitives::OutputLock::p2pqh(&k.public_key), network)
        })
        .map(|a| a.to_string());
    json!({
        "network": network.name(),
        "keys": keys.len(),
        "receive": chain(KeyChain::Receive),
        "change": chain(KeyChain::Change),
        "first_address": first,
    })
}
