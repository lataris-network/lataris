//! `gettransactionwork`: the chain work on top of a wallet payment (ADR 0014, review finding
//! R-02), what a rewrite of its block would have to redo, and that work as seconds of the
//! network's recent rate. The same definitions as the explorer's `work_behind`
//! (`ltr_wallet::work`).
//!
//! The figures come from the node (`getblockheader`: `chainwork`, `time`, whether the block is in
//! its active chain), not from headers the wallet checked: the wallet keeps only the block
//! hashes it followed. The service checks that the payment's block is the one the wallet
//! recorded at that height and is in the node's active chain, and reads the tip again at the end
//! (three attempts) so a reorganisation while it reads gives no figure rather than a mixed one.
//! A node that lies can still report any chain work and any times, so any figure; it could
//! equally report any confirmations. Use your own node.

use std::sync::Mutex;

use ltr_consensus::pow::U256;
use ltr_primitives::{BlockHash, Txid};
use ltr_rpc::error::{INVALID_ADDRESS_OR_KEY, MISC_ERROR, RpcError};
use ltr_wallet::work::{
    RATE_WINDOW, WorkOnTop, WorkRate, chainwork_hex, rate_base_height, work_on_top,
};
use ltr_wallet::{ChainSource, TxStatus, Wallet};
use serde_json::{Value, json};

use super::{lock, required};
use crate::node::{HeaderInfo, NodeClient};
use crate::service::Service;

/// Attempts to read a consistent view while the node's chain moves.
const ATTEMPTS: u32 = 3;

/// What the work figure means and where it comes from, in every answer.
pub const WORK_NOTE: &str = "an estimate from the node's headers (chainwork and block times): \
     the work a rewrite of the payment's block would have to redo, and how long the whole \
     network takes for that much at its rate over the last 120 blocks. A node that lies can \
     report any figure. Never final";

/// The node's view of the chain, read at one tip.
struct View {
    tip_hash: BlockHash,
    tip: HeaderInfo,
    /// For a payment in a block that the node's active chain holds (the block the wallet
    /// recorded): its parent's chain work. `None` otherwise.
    parent_work: Option<U256>,
    base: Option<HeaderInfo>,
}

fn read_view(node: &NodeClient, block: Option<(u32, BlockHash)>) -> Result<Option<View>, String> {
    for _ in 0..ATTEMPTS {
        let tip_hash = node.best_block_hash()?;
        let tip = node.header(&tip_hash)?;
        let parent_work = match block {
            None => None,
            Some((height, hash)) => {
                let h = node.header(&hash)?;
                let on_chain = h.active
                    && h.height == height
                    && height <= tip.height
                    && node.block_hash(height)? == Some(hash);
                if on_chain {
                    Some(match h.prev {
                        Some(p) => node.header(&p)?.chainwork,
                        None => U256::ZERO,
                    })
                } else {
                    None
                }
            }
        };
        let base = match rate_base_height(tip.height, RATE_WINDOW) {
            Some(b) => match node.block_hash(b)? {
                Some(hash) => Some(node.header(&hash)?),
                None => continue,
            },
            None => None,
        };
        if node.best_block_hash()? != tip_hash {
            continue; // the chain moved while it was read: read again
        }
        return Ok(Some(View {
            tip_hash,
            tip,
            parent_work,
            base,
        }));
    }
    Ok(None)
}

fn rate_json(r: &WorkRate) -> Value {
    json!({
        "blocks": r.blocks,
        "work": r.work.to_string(),
        "seconds": r.seconds,
        "hashes_per_second": r.hashes_per_second(),
    })
}

fn figures(v: &mut Value, w: &WorkOnTop) {
    if let Some(o) = v.as_object_mut() {
        o.insert("blocks_on_top".into(), json!(w.blocks));
        o.insert("work_on_top".into(), json!(chainwork_hex(w.work)));
        o.insert("work_on_top_hashes".into(), json!(w.work.to_string()));
        o.insert("seconds_of_work".into(), json!(w.seconds));
    }
}

/// The work on top of wallet transaction `txid`, without the wallet lock held while the node is
/// asked. `Err` for a transaction the wallet does not have, or a node that cannot answer.
pub(super) fn transaction_work(
    svc: &Service,
    w: &Mutex<Wallet>,
    txid: &Txid,
) -> Result<Value, RpcError> {
    let (status, recorded) = {
        let g = lock(w);
        let rec = g
            .transaction(txid)
            .ok_or_else(|| RpcError::new(INVALID_ADDRESS_OR_KEY, "not a wallet transaction"))?;
        let recorded = match rec.status {
            TxStatus::Confirmed { height, .. } => g.block_hash(height).map(|h| (height, h)),
            _ => None,
        };
        (rec.status, recorded)
    };
    let node_err = |e: String| RpcError::new(MISC_ERROR, format!("node: {e}"));
    let mut v = json!({
        "status": match status {
            TxStatus::Confirmed { .. } => "confirmed",
            TxStatus::Pending => "pending",
            TxStatus::Dropped => "dropped",
        },
        "source": "node",
        "estimate": true,
        "note": WORK_NOTE,
    });
    let Some(view) = read_view(svc.node(), recorded).map_err(node_err)? else {
        return Err(RpcError::new(
            MISC_ERROR,
            "the node's chain kept moving while it was read: ask again",
        ));
    };
    let tip = view.tip.work();
    let rate = view
        .base
        .as_ref()
        .and_then(|b| ltr_wallet::work::work_rate(&tip, &b.work()));
    if let Some(o) = v.as_object_mut() {
        o.insert(
            "tip".into(),
            json!({ "height": tip.height, "hash": view.tip_hash.to_string() }),
        );
        o.insert("rate".into(), rate.as_ref().map_or(Value::Null, rate_json));
    }
    match (status, recorded, view.parent_work) {
        (TxStatus::Confirmed { height, .. }, Some((_, hash)), Some(parent)) => {
            let base = view.base.as_ref().map(HeaderInfo::work);
            match work_on_top(height, parent, &tip, base.as_ref()) {
                Some(w) => {
                    set_available(&mut v, true, None);
                    insert(&mut v, "height", json!(height));
                    insert(&mut v, "block", json!(hash.to_string()));
                    figures(&mut v, &w);
                }
                None => set_available(&mut v, false, Some(NOT_ON_CHAIN)),
            }
        }
        (TxStatus::Confirmed { .. }, _, _) => set_available(&mut v, false, Some(NOT_ON_CHAIN)),
        _ => {
            // Not in a block: nothing is on top of it.
            set_available(&mut v, true, None);
            figures(
                &mut v,
                &WorkOnTop {
                    height: 0,
                    tip_height: tip.height,
                    blocks: 0,
                    work: U256::ZERO,
                    rate,
                    seconds: Some(0),
                },
            );
        }
    }
    Ok(v)
}

const NOT_ON_CHAIN: &str = "the block the wallet recorded for this payment is not in the node's \
     active chain (a reorganisation the wallet has not followed yet): no figure until it has";

fn insert(v: &mut Value, k: &str, x: Value) {
    if let Some(o) = v.as_object_mut() {
        o.insert(k.into(), x);
    }
}

fn set_available(v: &mut Value, available: bool, reason: Option<&str>) {
    insert(v, "available", json!(available));
    if let Some(r) = reason {
        insert(v, "reason", json!(r));
    }
}

/// `gettransactionwork` (`txid`).
pub(super) fn get_transaction_work(svc: &Service, txid: &Txid) -> Result<Value, RpcError> {
    let w = required(svc)?;
    let mut v = transaction_work(svc, &w, txid)?;
    insert(&mut v, "txid", json!(txid.to_string()));
    Ok(v)
}
