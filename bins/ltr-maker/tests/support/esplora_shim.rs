//! An Esplora-compatible HTTP server over a `bitcoind` (through the crate's own bitcoind source),
//! so the taker's Esplora client and quorum run against real chain data. A shim can lie (its tip
//! three blocks behind) to show "sources disagree".

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ltr_swap::btc::source::BitcoinSource;
use ltr_swap::btc::tx::{OutPoint, Tx, txid_from_hex, txid_to_hex};
use ltr_swap::net::BtcNetwork;
use serde_json::{Value, json};

struct Shim {
    src: Arc<dyn BitcoinSource>,
    behind: Arc<AtomicU64>,
}

type S = State<Arc<Shim>>;

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

fn fail(e: impl std::fmt::Display) -> Response {
    (StatusCode::BAD_REQUEST, e.to_string()).into_response()
}

async fn run<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("blocking task")
}

async fn tip_hash(State(s): S) -> Response {
    run(move || {
        let tip = match s.src.tip() {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let h = tip.height.saturating_sub(s.behind.load(Ordering::SeqCst));
        match s.src.block_hash(h) {
            Ok(hash) => txid_to_hex(&hash).into_response(),
            Err(e) => fail(e),
        }
    })
    .await
}

async fn block(State(s): S, Path(hash): Path<String>) -> Response {
    run(move || {
        let Ok(h) = txid_from_hex(&hash) else {
            return not_found();
        };
        // The source answers headers; the shim computes height and MTP from the chain.
        let Ok(header) = s.src.header(&h) else {
            return not_found();
        };
        let tip = match s.src.tip() {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        // Walk back from the tip to find the height and the 11 times before it.
        let mut height = tip.height;
        loop {
            match s.src.block_hash(height) {
                Ok(x) if x == h => break,
                Ok(_) if height > 0 => height -= 1,
                _ => return not_found(),
            }
        }
        let mut times = Vec::new();
        for k in 0..11u64 {
            let Some(hh) = height.checked_sub(k) else {
                break;
            };
            let Ok(bh) = s.src.block_hash(hh) else { break };
            let Ok(hd) = s.src.header(&bh) else { break };
            times.push(u64::from(ltr_swap::btc::proof::header_time(&hd)));
        }
        let mtp = ltr_swap::chain::median_time_past(&times).unwrap_or(0);
        Json(json!({
            "id": hash,
            "height": height,
            "timestamp": ltr_swap::btc::proof::header_time(&header),
            "mediantime": mtp,
        }))
        .into_response()
    })
    .await
}

async fn block_header(State(s): S, Path(hash): Path<String>) -> Response {
    run(move || {
        match txid_from_hex(&hash)
            .ok()
            .and_then(|h| s.src.header(&h).ok())
        {
            Some(h) => hex::encode(h).into_response(),
            None => not_found(),
        }
    })
    .await
}

async fn block_height(State(s): S, Path(h): Path<u64>) -> Response {
    run(move || match s.src.block_hash(h) {
        Ok(hash) => txid_to_hex(&hash).into_response(),
        Err(_) => not_found(),
    })
    .await
}

async fn tx_hex(State(s): S, Path(id): Path<String>) -> Response {
    run(
        move || match txid_from_hex(&id).ok().map(|t| s.src.tx(&t)) {
            Some(Ok(Some(tx))) => hex::encode(tx.serialize()).into_response(),
            _ => not_found(),
        },
    )
    .await
}

async fn tx_status(State(s): S, Path(id): Path<String>) -> Response {
    run(
        move || match txid_from_hex(&id).ok().map(|t| s.src.tx_status(&t)) {
            Some(Ok(Some(st))) => Json(json!({
                "confirmed": st.confirmed,
                "block_height": st.block_height,
                "block_hash": st.block_hash.map(|h| txid_to_hex(&h)),
            }))
            .into_response(),
            _ => not_found(),
        },
    )
    .await
}

async fn merkle_proof(State(s): S, Path(id): Path<String>) -> Response {
    run(
        move || match txid_from_hex(&id).ok().map(|t| s.src.merkle_proof(&t)) {
            Some(Ok(Some(p))) => Json(json!({
                "block_height": p.block_height,
                "pos": p.pos,
                "merkle": p.merkle.iter().map(txid_to_hex).collect::<Vec<_>>(),
            }))
            .into_response(),
            _ => (StatusCode::BAD_REQUEST, "unconfirmed").into_response(),
        },
    )
    .await
}

fn script_of(addr: &str) -> Option<Vec<u8>> {
    ltr_swap::btc::address::to_script(addr, BtcNetwork::Regtest).ok()
}

async fn address_utxo(State(s): S, Path(addr): Path<String>) -> Response {
    run(move || {
        let Some(script) = script_of(&addr) else {
            return fail("address");
        };
        // Confirmed (UTXO set) and unconfirmed (from the history) outputs, minus spent ones.
        let mut out: Vec<Value> = Vec::new();
        let Ok(history) = s.src.script_history(&script, 0) else {
            return fail("history");
        };
        for txid in history {
            let Ok(Some(tx)) = s.src.tx(&txid) else {
                continue;
            };
            let st = s.src.tx_status(&txid).ok().flatten();
            for (vout, o) in tx.outputs.iter().enumerate() {
                if o.script_pubkey != script {
                    continue;
                }
                let op = OutPoint {
                    txid,
                    vout: u32::try_from(vout).unwrap(),
                };
                if matches!(s.src.outspend(&op), Ok(Some(_))) {
                    continue;
                }
                out.push(json!({
                    "txid": txid_to_hex(&txid),
                    "vout": vout,
                    "value": o.value,
                    "status": {
                        "confirmed": st.is_some_and(|x| x.confirmed),
                        "block_height": st.and_then(|x| x.block_height),
                    },
                }));
            }
        }
        Json(out).into_response()
    })
    .await
}

async fn address_txs(State(s): S, Path(addr): Path<String>) -> Response {
    run(move || {
        let Some(script) = script_of(&addr) else { return fail("address") };
        match s.src.script_history(&script, 0) {
            Ok(h) => Json(
                h.iter()
                    .map(|t| {
                        let st = s.src.tx_status(t).ok().flatten();
                        json!({"txid": txid_to_hex(t), "status": {"confirmed": st.is_some_and(|x| x.confirmed)}})
                    })
                    .collect::<Vec<_>>(),
            )
            .into_response(),
            Err(e) => fail(e),
        }
    })
    .await
}

async fn outspend(State(s): S, Path((id, vout)): Path<(String, u32)>) -> Response {
    run(move || {
        let Ok(txid) = txid_from_hex(&id) else {
            return fail("txid");
        };
        match s.src.outspend(&OutPoint { txid, vout }) {
            Ok(Some(t)) => {
                Json(json!({"spent": true, "txid": txid_to_hex(&t), "vin": 0})).into_response()
            }
            Ok(None) => Json(json!({"spent": false})).into_response(),
            Err(e) => fail(e),
        }
    })
    .await
}

async fn broadcast(State(s): S, body: String) -> Response {
    run(move || {
        let Ok(bytes) = hex::decode(body.trim()) else {
            return fail("hex");
        };
        let Ok(tx) = Tx::deserialize(&bytes) else {
            return fail("tx");
        };
        match s.src.broadcast(&tx) {
            Ok(t) => txid_to_hex(&t).into_response(),
            Err(e) => fail(format!("sendrawtransaction RPC error: {e}")),
        }
    })
    .await
}

async fn fee_estimates(State(s): S) -> Response {
    run(move || {
        let mut m = serde_json::Map::new();
        for t in [1u16, 2, 6] {
            if let Ok(r) = s.src.fee_estimate(t) {
                m.insert(t.to_string(), json!(r.0 / 1_000));
            }
        }
        Json(Value::Object(m)).into_response()
    })
    .await
}

/// Serve a shim over `src` on a free loopback port: its base URL, and how many blocks behind
/// it reports its tip (0: the truth; set it to make the shim lie).
pub fn spawn(
    rt: &tokio::runtime::Runtime,
    src: Arc<dyn BitcoinSource>,
) -> (String, Arc<AtomicU64>) {
    let behind = Arc::new(AtomicU64::new(0));
    let shim = Arc::new(Shim {
        src,
        behind: behind.clone(),
    });
    let app = Router::new()
        .route("/blocks/tip/hash", get(tip_hash))
        .route("/block/{hash}", get(block))
        .route("/block/{hash}/header", get(block_header))
        .route("/block-height/{h}", get(block_height))
        .route("/tx/{id}/hex", get(tx_hex))
        .route("/tx/{id}/status", get(tx_status))
        .route("/tx/{id}/merkle-proof", get(merkle_proof))
        .route("/tx/{id}/outspend/{vout}", get(outspend))
        .route("/address/{addr}/utxo", get(address_utxo))
        .route("/address/{addr}/txs", get(address_txs))
        .route("/tx", post(broadcast))
        .route("/fee-estimates", get(fee_estimates))
        .with_state(shim);
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(SocketAddr::from((
            [127, 0, 0, 1],
            0,
        ))))
        .unwrap();
    let addr = listener.local_addr().unwrap();
    rt.spawn(async move { axum::serve(listener, app).await });
    (format!("http://{addr}"), behind)
}
