//! A JSON-RPC operator in front of anvil that can lie, so the taker's two operators disagree:
//! it can hide every log, or serve a tip three blocks old.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use ltr_swap::http::{Http, Request, UreqHttp};
use serde_json::{Value, json};

/// Honest.
pub const HONEST: u8 = 0;
/// `eth_getLogs` answers nothing.
pub const HIDE_LOGS: u8 = 1;
/// `latest` is three blocks behind.
pub const LAG_TIP: u8 = 2;

struct Proxy {
    upstream: String,
    http: Arc<UreqHttp>,
    mode: Arc<AtomicU8>,
}

fn forward(p: &Proxy, body: &[u8]) -> Value {
    let r = p
        .http
        .send(&Request::post(&p.upstream, body, "application/json"))
        .expect("upstream");
    serde_json::from_slice(&r.body).expect("upstream JSON")
}

fn handle(p: &Proxy, body: &[u8]) -> Value {
    let req: Value = serde_json::from_slice(body).expect("a JSON-RPC request");
    let method = req["method"].as_str().unwrap_or("");
    let id = req["id"].clone();
    match (p.mode.load(Ordering::SeqCst), method) {
        (HIDE_LOGS, "eth_getLogs") => json!({"jsonrpc":"2.0","id":id,"result":[]}),
        (LAG_TIP, "eth_getBlockByNumber") if req["params"][0] == "latest" => {
            let tip = forward(p, body);
            let n = u64::from_str_radix(
                tip["result"]["number"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let older = json!({"jsonrpc":"2.0","id":id,"method":"eth_getBlockByNumber",
                "params":[format!("{:#x}", n.saturating_sub(3)), false]});
            forward(p, &serde_json::to_vec(&older).unwrap())
        }
        _ => forward(p, body),
    }
}

async fn serve_one(State(p): State<Arc<Proxy>>, body: Bytes) -> axum::Json<Value> {
    let v = tokio::task::spawn_blocking(move || handle(&p, &body))
        .await
        .expect("proxy task");
    axum::Json(v)
}

/// A proxy of `upstream` on loopback: its URL and its mode switch.
pub fn spawn(rt: &tokio::runtime::Runtime, upstream: &str) -> (String, Arc<AtomicU8>) {
    let mode = Arc::new(AtomicU8::new(HONEST));
    let p = Arc::new(Proxy {
        upstream: upstream.to_string(),
        http: UreqHttp::new(true),
        mode: mode.clone(),
    });
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route("/", post(serve_one)).with_state(p);
    rt.spawn(async move { axum::serve(listener, app).await });
    (url, mode)
}
